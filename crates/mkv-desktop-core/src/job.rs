//! Active job lifecycle: single Job Slot, supervisor driving a pipeline to one terminal event,
//! and two-phase stop (cooperative cancel, then abort).

use crate::log::error_line;
use crate::snapshot::{BatchStatus, JobSnapshot};
use mkv_core::log_line::LogLine;
use mkv_core::pipeline::{
    CancellationToken, EventReceiver, JobEvent, LogReceiver, PipelineMode, PipelineSummary,
    EVENT_VERSION,
};
use mkv_core::request::EffectiveSettings;
use std::fmt;
use std::future::Future;
use std::ops::Deref;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::task::JoinError;

const LOG_BATCH_MAX_LINES: usize = 25;
const LOG_FLUSH_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Clone)]
pub struct JobDone {
    pub mode: PipelineMode,
    pub job_id: u64,
    /// `0` completed, `-1` cancelled, `1` otherwise.
    pub code: i32,
}

#[derive(Debug, Clone)]
pub struct JobStarted {
    pub job_id: u64,
    pub mode: PipelineMode,
    pub input_dir: DirectoryIdentity,
    pub effective_settings: EffectiveSettings,
}

impl JobStarted {
    pub fn snapshot(&self) -> JobSnapshot {
        JobSnapshot::begin(
            self.job_id,
            self.mode,
            self.input_dir.clone(),
            self.effective_settings.clone(),
        )
    }
}

pub trait JobSink: Send + Sync + 'static {
    fn started(&self, job: &JobStarted);
    fn event(&self, event: &JobEvent);
    fn logs(&self, lines: &[LogLine]);
    fn done(&self, done: &JobDone);
}

pub struct JobConfig {
    pub mode: PipelineMode,
    pub input_dir: DirectoryIdentity,
    pub effective_settings: EffectiveSettings,
    pub cancel_token: CancellationToken,
}

struct JobSlot {
    id: u64,
    cancel_token: CancellationToken,
    pipeline_abort: tokio::task::AbortHandle,
}

struct Inner {
    slot: Mutex<Option<JobSlot>>,
    released: Condvar,
    next_id: AtomicU64,
    accepting_starts: AtomicBool,
    runtime: Handle,
}

#[derive(Clone)]
pub struct JobState(Arc<Inner>);

impl JobState {
    pub fn new(runtime: Handle) -> Self {
        Self(Arc::new(Inner {
            slot: Mutex::new(None),
            released: Condvar::new(),
            next_id: AtomicU64::new(1),
            accepting_starts: AtomicBool::new(true),
            runtime,
        }))
    }

    pub fn start<S, F>(
        &self,
        sink: S,
        config: JobConfig,
        event_rx: EventReceiver,
        log_rx: LogReceiver,
        pipeline_future: F,
    ) -> Result<u64, String>
    where
        S: JobSink,
        F: Future<Output = Result<PipelineSummary, String>> + Send + 'static,
    {
        let JobConfig {
            mode,
            input_dir,
            effective_settings,
            cancel_token,
        } = config;
        let mut lock = self.reserve()?;
        let job_id = self.0.next_id.fetch_add(1, Ordering::SeqCst);
        let started = JobStarted {
            job_id,
            mode,
            input_dir,
            effective_settings,
        };
        let mut ledger = started.snapshot();
        sink.started(&started);

        let pipeline_handle = self.0.runtime.spawn(pipeline_future);
        let pipeline_abort = pipeline_handle.abort_handle();
        let supervisor_cancel = cancel_token.clone();
        let state = self.clone();
        self.0.runtime.spawn(async move {
            struct JobSlotGuard {
                state: JobState,
                job_id: u64,
            }
            impl Drop for JobSlotGuard {
                fn drop(&mut self) {
                    self.state.release_slot(self.job_id);
                }
            }
            let _slot_guard = JobSlotGuard {
                state: state.clone(),
                job_id,
            };

            let (pipeline_result, completion, ()) = tokio::join!(
                pipeline_handle,
                forward_events(&sink, &mut ledger, event_rx),
                forward_logs(&sink, log_rx, LOG_FLUSH_INTERVAL),
            );
            let (terminal, problem) = pipeline_terminal(
                pipeline_result,
                completion,
                supervisor_cancel.is_cancelled(),
                &sink,
            );
            // Send `done` before `_slot_guard` drops so a Stop waiting on slot release always
            // delivers `Done` to the actor before `StopSettled`.
            finish(
                &sink,
                &mut ledger,
                mode,
                job_id,
                terminal,
                problem.as_deref(),
            );
        });

        *lock = Some(JobSlot {
            id: job_id,
            cancel_token,
            pipeline_abort,
        });
        Ok(job_id)
    }

    pub(crate) fn stop(&self, expected_id: Option<u64>, timeout: Duration) -> Result<(), String> {
        let target = {
            let lock = self.0.slot.lock().map_err(|e| e.to_string())?;
            match lock.as_ref() {
                Some(slot) if expected_id.is_some_and(|id| id != slot.id) => return Ok(()),
                Some(slot) => {
                    slot.cancel_token.cancel();
                    Some(slot.id)
                }
                None => None,
            }
        };

        let Some(target_id) = target else {
            return Ok(());
        };

        if self.wait_until_released(target_id, timeout).is_err() {
            let lock = self.0.slot.lock().map_err(|e| e.to_string())?;
            if let Some(slot) = lock.as_ref().filter(|slot| slot.id == target_id) {
                slot.pipeline_abort.abort();
            }
            drop(lock);
            return self.wait_until_released(target_id, Duration::from_secs(1));
        }
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        self.0.slot.lock().is_ok_and(|slot| slot.is_some())
    }

    pub(crate) fn close_starts(&self) {
        self.0.accepting_starts.store(false, Ordering::SeqCst);
    }

    pub(crate) fn open_starts(&self) {
        self.0.accepting_starts.store(true, Ordering::SeqCst);
    }

    pub(crate) fn ensure_accepting_starts(&self) -> Result<(), String> {
        if self.0.accepting_starts.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err("Application is closing; no new job can start.".into())
        }
    }

    pub(crate) fn cancel_current(&self) {
        if let Ok(lock) = self.0.slot.lock() {
            if let Some(slot) = lock.as_ref() {
                slot.cancel_token.cancel();
            }
        }
    }

    pub(crate) fn wait_until_released(
        &self,
        target_id: u64,
        timeout: Duration,
    ) -> Result<(), String> {
        wait_condvar(&self.0.slot, &self.0.released, timeout, "job", |slot| {
            slot.as_ref().is_some_and(|s| s.id == target_id)
        })
    }

    pub(crate) fn wait_until_empty(&self, timeout: Duration) -> Result<(), String> {
        wait_condvar(&self.0.slot, &self.0.released, timeout, "job", |slot| {
            slot.is_some()
        })
    }

    fn reserve(&self) -> Result<MutexGuard<'_, Option<JobSlot>>, String> {
        let lock = self.0.slot.lock().map_err(|e| e.to_string())?;
        self.ensure_accepting_starts()?;
        if lock.is_some() {
            return Err("A job is already running or stopping. Wait for it to finish.".into());
        }
        Ok(lock)
    }

    fn release_slot(&self, job_id: u64) {
        if let Ok(mut lock) = self.0.slot.lock() {
            if lock.as_ref().is_some_and(|slot| slot.id == job_id) {
                *lock = None;
                self.0.released.notify_all();
            }
        }
    }
}

pub(crate) fn wait_condvar<T>(
    mutex: &Mutex<T>,
    condvar: &Condvar,
    timeout: Duration,
    operation: &str,
    mut still_waiting: impl FnMut(&T) -> bool,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut guard = mutex.lock().map_err(|e| e.to_string())?;
    while still_waiting(&guard) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "Timed out waiting for {operation} cleanup to finish."
            ));
        }
        let (next, wait_res) = condvar
            .wait_timeout(guard, remaining)
            .map_err(|e| e.to_string())?;
        guard = next;
        if wait_res.timed_out() && still_waiting(&guard) {
            return Err(format!(
                "Timed out waiting for {operation} cleanup to finish."
            ));
        }
    }
    Ok(())
}

fn finish(
    sink: &impl JobSink,
    ledger: &mut JobSnapshot,
    mode: PipelineMode,
    job_id: u64,
    terminal: JobEvent,
    problem: Option<&str>,
) {
    for event in ledger.settlement_events(&terminal, problem) {
        ledger.apply(&event);
        sink.event(&event);
    }
    ledger.apply(&terminal);
    let code = match ledger.status {
        BatchStatus::Completed => 0,
        BatchStatus::Cancelled => -1,
        _ => 1,
    };
    sink.event(&terminal);
    sink.done(&JobDone { mode, job_id, code });
}

fn pipeline_terminal(
    pipeline_result: Result<Result<PipelineSummary, String>, JoinError>,
    completion: Option<JobEvent>,
    cancelled: bool,
    sink: &impl JobSink,
) -> (JobEvent, Option<String>) {
    match pipeline_result {
        Ok(Ok(summary)) => match completion {
            Some(event) => (event, None),
            None if summary.cancelled => (bridge_terminal(true), None),
            None => (
                bridge_terminal(false),
                Some("Pipeline ended without a batch completion event".to_string()),
            ),
        },
        Ok(Err(error)) => {
            sink.logs(&[error_line(format_args!("Pipeline failed: {error}"))]);
            if cancelled {
                (bridge_terminal(true), None)
            } else {
                (bridge_terminal(false), Some(error))
            }
        }
        Err(join_error) if join_error.is_cancelled() && cancelled => (bridge_terminal(true), None),
        Err(join_error) if join_error.is_panic() => {
            let payload = join_error.into_panic();
            let message = payload
                .downcast_ref::<&str>()
                .map(|v| (*v).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "Unknown pipeline panic".to_string());
            sink.logs(&[error_line(format_args!("Pipeline panicked: {message}"))]);
            (bridge_terminal(false), Some(message))
        }
        Err(_) => (
            bridge_terminal(false),
            Some("Pipeline task cancelled unexpectedly".to_string()),
        ),
    }
}

async fn forward_events(
    sink: &impl JobSink,
    ledger: &mut JobSnapshot,
    mut event_rx: EventReceiver,
) -> Option<JobEvent> {
    let mut completion = None;
    while let Some(event) = event_rx.recv().await {
        if matches!(event, JobEvent::BatchComplete { .. }) {
            if completion.is_none() {
                completion = Some(event);
            }
            continue;
        }
        if completion.is_none() {
            ledger.apply(&event);
            sink.event(&event);
        }
    }
    completion
}

async fn forward_logs(sink: &impl JobSink, mut log_rx: LogReceiver, flush_every: Duration) {
    let flush = |batch: &mut Vec<LogLine>| {
        if !batch.is_empty() {
            sink.logs(batch);
            batch.clear();
        }
    };
    let mut batch = Vec::with_capacity(LOG_BATCH_MAX_LINES);
    let mut interval =
        tokio::time::interval_at(tokio::time::Instant::now() + flush_every, flush_every);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            line = log_rx.recv() => match line {
                Some(line) => {
                    batch.push(line);
                    if batch.len() >= LOG_BATCH_MAX_LINES {
                        flush(&mut batch);
                    }
                }
                None => {
                    flush(&mut batch);
                    break;
                }
            },
            _ = interval.tick() => flush(&mut batch),
        }
    }
}

/// Display form of a canonical directory path, with Windows verbatim prefixes stripped.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DirectoryIdentity(String);

impl DirectoryIdentity {
    pub fn from_canonical_path(path: &Path) -> Self {
        Self(display_canonical_path(&path.to_string_lossy()))
    }

    pub fn from_display_canonical(path: impl AsRef<str>) -> Self {
        Self(display_canonical_path(path.as_ref()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl Deref for DirectoryIdentity {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for DirectoryIdentity {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DirectoryIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn display_canonical_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
    }
}

fn bridge_terminal(cancelled: bool) -> JobEvent {
    JobEvent::BatchComplete {
        version: EVENT_VERSION,
        success: false,
        cancelled,
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::sync::OnceLock;

    pub fn runtime() -> Handle {
        static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        RUNTIME
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .unwrap()
            })
            .handle()
            .clone()
    }

    pub fn job_state() -> JobState {
        JobState::new(runtime())
    }

    impl JobState {
        pub fn occupy(&self, id: u64) {
            *self.0.slot.lock().unwrap() = Some(JobSlot {
                id,
                cancel_token: CancellationToken::new(),
                pipeline_abort: self.0.runtime.spawn(async {}).abort_handle(),
            });
        }

        pub fn vacate(&self) {
            self.0.slot.lock().unwrap().take();
            self.0.released.notify_all();
        }

        pub fn current_cancelled(&self) -> bool {
            self.0
                .slot
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|slot| slot.cancel_token.is_cancelled())
        }
    }

    #[derive(Default)]
    pub struct Recorded {
        pub events: Vec<JobEvent>,
        pub logs: Vec<Vec<LogLine>>,
        pub dones: Vec<JobDone>,
        pub snapshot: Option<JobSnapshot>,
    }

    #[derive(Clone, Default)]
    pub struct RecordingSink {
        inner: Arc<(Mutex<Recorded>, Condvar)>,
    }

    impl RecordingSink {
        pub fn wait_for_done(&self, timeout: Duration) -> Recorded {
            let (lock, condvar) = &*self.inner;
            let guard = lock.lock().unwrap();
            let (mut guard, result) = condvar
                .wait_timeout_while(guard, timeout, |recorded| recorded.dones.is_empty())
                .unwrap();
            assert!(!result.timed_out(), "job did not finish within {timeout:?}");
            std::mem::take(&mut *guard)
        }
    }

    impl JobSink for RecordingSink {
        fn started(&self, job: &JobStarted) {
            self.inner.0.lock().unwrap().snapshot = Some(job.snapshot());
        }

        fn event(&self, event: &JobEvent) {
            let mut recorded = self.inner.0.lock().unwrap();
            if let Some(snapshot) = recorded.snapshot.as_mut() {
                snapshot.apply(event);
            }
            recorded.events.push(event.clone());
        }

        fn logs(&self, lines: &[LogLine]) {
            self.inner.0.lock().unwrap().logs.push(lines.to_vec());
        }

        fn done(&self, done: &JobDone) {
            let (lock, condvar) = &*self.inner;
            lock.lock().unwrap().dones.push(done.clone());
            condvar.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::snapshot::test_support::{
        batch_complete, batch_start, effective_settings, item_complete, item_start,
    };
    use crate::snapshot::ItemStatus;

    fn config(cancel_token: CancellationToken) -> JobConfig {
        JobConfig {
            mode: PipelineMode::Remux,
            input_dir: DirectoryIdentity::from_display_canonical("/anime"),
            effective_settings: effective_settings(),
            cancel_token,
        }
    }

    #[test]
    fn test_job_completes_and_forwards_events_and_logs() {
        let state = job_state();
        let sink = RecordingSink::default();
        let (event_tx, event_rx) = mkv_core::pipeline::create_event_channel(16);
        let (log_tx, log_rx) = mkv_core::pipeline::create_log_channel(16);

        let id = state
            .start(
                sink.clone(),
                config(CancellationToken::new()),
                event_rx,
                log_rx,
                async move {
                    let _ = event_tx.send(batch_start(&["ep1"])).await;
                    let _ = event_tx.send(item_start("ep1")).await;
                    let _ = log_tx.send(LogLine::step("Remuxing ep1")).await;
                    let _ = event_tx.send(item_complete("ep1", 1.2)).await;
                    let _ = event_tx.send(batch_complete(true, false)).await;
                    Ok(PipelineSummary {
                        total: 1,
                        completed: 1,
                        ..Default::default()
                    })
                },
            )
            .unwrap();
        assert_eq!(id, 1);

        let recorded = sink.wait_for_done(Duration::from_secs(2));
        state.wait_until_empty(Duration::from_secs(1)).unwrap();
        assert_eq!(recorded.dones[0].code, 0);
        assert_eq!(recorded.snapshot.unwrap().status, BatchStatus::Completed);
        assert_eq!(recorded.logs[0][0].text, "Remuxing ep1");
        assert!(!state.is_active());
    }

    #[test]
    fn test_two_phase_stop_aborts_unresponsive_pipeline_and_settles_cancelled() {
        let state = job_state();
        let sink = RecordingSink::default();
        let (event_tx, event_rx) = mkv_core::pipeline::create_event_channel(16);
        let (log_tx, log_rx) = mkv_core::pipeline::create_log_channel(16);
        let started = Arc::new(tokio::sync::Notify::new());
        let started_flag = Arc::clone(&started);

        let id = state
            .start(
                sink.clone(),
                config(CancellationToken::new()),
                event_rx,
                log_rx,
                async move {
                    let _log_tx = log_tx;
                    let _ = event_tx.send(batch_start(&["ep1"])).await;
                    let _ = event_tx.send(item_start("ep1")).await;
                    started_flag.notify_one();
                    std::future::pending::<Result<PipelineSummary, String>>().await
                },
            )
            .unwrap();
        runtime().block_on(started.notified());

        state.stop(Some(id), Duration::from_millis(50)).unwrap();
        let recorded = sink.wait_for_done(Duration::from_secs(2));
        assert_eq!(recorded.dones[0].code, -1);
        let snap = recorded.snapshot.unwrap();
        assert_eq!(snap.status, BatchStatus::Cancelled);
        assert_eq!(snap.items["ep1"].status, ItemStatus::Cancelled);
        assert!(!state.is_active());
    }

    #[test]
    fn test_pipeline_error_and_panic_settle_open_items_and_release_slot() {
        for panic_case in [false, true] {
            let state = job_state();
            let sink = RecordingSink::default();
            let (event_tx, event_rx) = mkv_core::pipeline::create_event_channel(16);
            let (log_tx, log_rx) = mkv_core::pipeline::create_log_channel(16);

            state
                .start(
                    sink.clone(),
                    config(CancellationToken::new()),
                    event_rx,
                    log_rx,
                    async move {
                        let _log_tx = log_tx;
                        let _ = event_tx.send(batch_start(&["ep1"])).await;
                        if panic_case {
                            panic!("boom");
                        }
                        Err("disk full".into())
                    },
                )
                .unwrap();

            let recorded = sink.wait_for_done(Duration::from_secs(2));
            state.wait_until_empty(Duration::from_secs(1)).unwrap();
            assert_eq!(recorded.dones[0].code, 1);
            let snap = recorded.snapshot.unwrap();
            assert_eq!(snap.status, BatchStatus::Error);
            assert_eq!(snap.items["ep1"].status, ItemStatus::Error);
            assert!(!state.is_active());
        }
    }

    #[test]
    fn test_slot_allows_only_one_job_and_blocks_starts_on_shutdown() {
        let state = job_state();
        state.occupy(1);
        let (_etx, erx) = mkv_core::pipeline::create_event_channel(1);
        let (_ltx, lrx) = mkv_core::pipeline::create_log_channel(1);
        assert!(state
            .start(
                RecordingSink::default(),
                config(CancellationToken::new()),
                erx,
                lrx,
                async { Ok(PipelineSummary::default()) },
            )
            .is_err());

        state.vacate();
        state.close_starts();
        assert!(state.ensure_accepting_starts().is_err());
        state.open_starts();
        assert!(state.ensure_accepting_starts().is_ok());
    }

    #[test]
    fn test_display_canonical_path_strips_windows_verbatim_prefixes() {
        assert_eq!(display_canonical_path(r"\\?\C:\Anime"), r"C:\Anime");
        assert_eq!(
            display_canonical_path(r"\\?\UNC\nas\share\Anime"),
            r"\\nas\share\Anime"
        );
        assert_eq!(display_canonical_path("/media/anime"), "/media/anime");
    }
}
