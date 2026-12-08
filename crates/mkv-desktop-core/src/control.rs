//! Run, stop, shutdown control, session inspect cache, and active Directory Inspection registry.

use crate::actor::ActorSink;
use crate::job::{wait_condvar, DirectoryIdentity, JobConfig, JobSink, JobState};
use mkv_core::pipeline::{CancellationToken, PipelineConfig, PipelineMode};
use mkv_core::request::{BatchRequest, EffectiveSettings};
use mkv_core::scan::PersistentInspectCache;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::OnceCell;

struct ActiveScan {
    id: u64,
    cancel_token: CancellationToken,
    superseded: Arc<AtomicBool>,
}

struct ScanInner {
    accepting_starts: bool,
    active: Option<ActiveScan>,
    pending: HashMap<u64, CancellationToken>,
}

impl Default for ScanInner {
    fn default() -> Self {
        Self {
            accepting_starts: true,
            active: None,
            pending: HashMap::new(),
        }
    }
}

/// Directory Inspection registry: at most one inspection runs at a time, newest wins.
#[derive(Default)]
pub struct ScanState {
    inner: Mutex<ScanInner>,
    changed: Condvar,
}

pub const INSPECTION_CANCELLED: &str = mkv_core::manifest::CANCELLED_ERROR;
pub const INSPECTION_SUPERSEDED: &str = "Inspection cancelled by a newer inspection";

impl ScanState {
    pub fn is_active(&self) -> bool {
        self.inner.lock().is_ok_and(|g| g.active.is_some())
    }

    pub fn ensure_accepting_starts(&self) -> Result<(), String> {
        let guard = self.inner.lock().map_err(|e| e.to_string())?;
        if guard.accepting_starts {
            Ok(())
        } else {
            Err("Application is closing; no new directory inspection can start.".into())
        }
    }

    pub fn schedule(self: &Arc<Self>, id: u64) -> Inspection {
        let cancel_token = CancellationToken::new();
        if let Ok(mut guard) = self.inner.lock() {
            guard.pending.insert(id, cancel_token.clone());
        }
        Inspection {
            state: Arc::clone(self),
            id,
            cancel_token,
            superseded: Arc::default(),
        }
    }

    pub(crate) fn stop_inspection(&self, id: u64, timeout: Duration) -> Result<(), String> {
        if let Some(token) = self
            .inner
            .lock()
            .map_err(|e| e.to_string())?
            .pending
            .get(&id)
        {
            token.cancel();
        }
        wait_condvar(
            &self.inner,
            &self.changed,
            timeout,
            "directory inspection",
            |guard| guard.pending.contains_key(&id),
        )
    }

    fn wait_until_empty(&self, timeout: Duration) -> Result<(), String> {
        wait_condvar(
            &self.inner,
            &self.changed,
            timeout,
            "directory inspection",
            |guard| guard.active.is_some(),
        )
    }
}

#[must_use = "dropping it ends the inspection"]
pub struct Inspection {
    state: Arc<ScanState>,
    id: u64,
    cancel_token: CancellationToken,
    superseded: Arc<AtomicBool>,
}

impl Inspection {
    pub fn begin(&self, dir: &Path) -> Result<CancellationToken, String> {
        // Outside the lock: a stalled network share must not block Close, which takes it.
        let is_dir = dir.is_dir();
        let mut guard = self.state.inner.lock().map_err(|e| e.to_string())?;
        if !guard.accepting_starts {
            return Err("Application is closing; no new directory inspection can start.".into());
        }
        if !is_dir {
            return Err("Directory does not exist or is not a directory".into());
        }
        if self.cancel_token.is_cancelled() {
            return Err(INSPECTION_CANCELLED.into());
        }
        if let Some(scan) = guard.active.as_ref() {
            if scan.id > self.id {
                self.superseded.store(true, Ordering::SeqCst);
                return Err(INSPECTION_CANCELLED.into());
            }
            if !scan.cancel_token.is_cancelled() {
                scan.superseded.store(true, Ordering::SeqCst);
            }
            scan.cancel_token.cancel();
        }
        guard.active = Some(ActiveScan {
            id: self.id,
            cancel_token: self.cancel_token.clone(),
            superseded: Arc::clone(&self.superseded),
        });
        Ok(self.cancel_token.clone())
    }

    pub(crate) fn explain(&self, error: String) -> String {
        if error == INSPECTION_CANCELLED && self.superseded.load(Ordering::SeqCst) {
            INSPECTION_SUPERSEDED.into()
        } else {
            error
        }
    }
}

impl Drop for Inspection {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.inner.lock() {
            if guard.active.as_ref().is_some_and(|scan| scan.id == self.id) {
                guard.active = None;
            }
            guard.pending.remove(&self.id);
            self.state.changed.notify_all();
        }
    }
}

const STOP_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopTarget {
    Job(u64),
    Start { inspection: Option<u64> },
}

pub fn stop_job_inner(
    state: &JobState,
    scan_state: &ScanState,
    target: StopTarget,
) -> Result<(), String> {
    match target {
        StopTarget::Job(job_id) => state.stop(Some(job_id), STOP_TIMEOUT),
        StopTarget::Start {
            inspection: Some(id),
        } => scan_state.stop_inspection(id, STOP_TIMEOUT),
        StopTarget::Start { inspection: None } => Ok(()),
    }
}

pub fn cleanup_owned_processes(job_state: &JobState, scan_state: &ScanState) -> Result<(), String> {
    cleanup_owned_processes_with_timeout(job_state, scan_state, STOP_TIMEOUT)
}

pub fn cleanup_owned_processes_with_timeout(
    job_state: &JobState,
    scan_state: &ScanState,
    timeout: Duration,
) -> Result<(), String> {
    let scan_stop = scan_state
        .inner
        .lock()
        .map_err(|e| e.to_string())
        .map(|guard| {
            if let Some(scan) = guard.active.as_ref() {
                scan.cancel_token.cancel();
            }
        });
    let job_stop = job_state.stop(None, timeout);
    let scan_error = scan_stop
        .and_then(|()| scan_state.wait_until_empty(timeout))
        .err();
    let job_error = job_stop
        .and_then(|()| {
            if job_state.is_active() {
                job_state.wait_until_empty(Duration::from_millis(50))
            } else {
                Ok(())
            }
        })
        .err();

    let errors: Vec<String> = [
        scan_error.map(|e| format!("Directory inspection cleanup failed: {e}")),
        job_error.map(|e| format!("Job cleanup failed: {e}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" "))
    }
}

pub fn begin_shutdown(job_state: &JobState, scan_state: &ScanState) -> bool {
    job_state.close_starts();
    job_state.cancel_current();
    let scan_active = if let Ok(mut guard) = scan_state.inner.lock() {
        guard.accepting_starts = false;
        if let Some(scan) = guard.active.as_ref() {
            scan.cancel_token.cancel();
        }
        for token in guard.pending.values() {
            token.cancel();
        }
        guard.active.is_some()
    } else {
        false
    };
    scan_active || job_state.is_active()
}

pub fn cancel_shutdown(job_state: &JobState, scan_state: &ScanState) {
    job_state.open_starts();
    if let Ok(mut guard) = scan_state.inner.lock() {
        guard.accepting_starts = true;
    }
}

/// Session inspect cache shared by every Inspect and Run, loaded lazily on the blocking pool.
#[derive(Clone, Default)]
pub struct InspectCacheState {
    cell: Arc<OnceCell<Arc<PersistentInspectCache>>>,
    cache_file: Option<PathBuf>,
}

async fn load_cache(
    cache_file: Option<PathBuf>,
    delete_first: bool,
) -> Result<Arc<PersistentInspectCache>, String> {
    tokio::task::spawn_blocking(move || {
        if delete_first {
            PersistentInspectCache::new(cache_file.clone(), false).clear();
        }
        Arc::new(PersistentInspectCache::new(cache_file, true))
    })
    .await
    .map_err(|e| format!("Async runtime error: {e}"))
}

impl InspectCacheState {
    pub async fn shared(&self) -> Result<Arc<PersistentInspectCache>, String> {
        self.cell
            .get_or_try_init(|| load_cache(self.cache_file.clone(), false))
            .await
            .cloned()
    }

    pub async fn clear(&self) -> Result<(), String> {
        let mut loaded = true;
        let cache = self
            .cell
            .get_or_try_init(|| {
                loaded = false;
                load_cache(self.cache_file.clone(), true)
            })
            .await?;
        if loaded {
            let cache = Arc::clone(cache);
            tokio::task::spawn_blocking(move || cache.clear())
                .await
                .map_err(|e| format!("Async runtime error: {e}"))?;
        }
        Ok(())
    }
}

pub fn resolve_canonical(mut request: BatchRequest) -> Result<PipelineConfig, String> {
    request.input_dir =
        std::fs::canonicalize(&request.input_dir).unwrap_or_else(|_| request.input_dir.clone());
    request.resolve()
}

pub(crate) fn mode_name(mode: PipelineMode) -> &'static str {
    match mode {
        PipelineMode::Extract => "extract",
        PipelineMode::Remux => "remux",
    }
}

pub fn launch(
    job: &JobState,
    sink: impl JobSink,
    cache_state: &InspectCacheState,
    request: BatchRequest,
) -> Result<u64, String> {
    let mut pipeline_config = resolve_canonical(request)?;
    let input_dir = DirectoryIdentity::from_canonical_path(&pipeline_config.input_dir);
    let cancel_token = CancellationToken::new();
    let (event_tx, event_rx) = mkv_core::pipeline::create_event_channel(64);
    let (log_tx, log_rx) = mkv_core::pipeline::create_log_channel(128);
    let session_cache = (!pipeline_config.no_cache).then(|| cache_state.clone());
    let pipeline_cancel = cancel_token.clone();

    let config = JobConfig {
        mode: pipeline_config.mode,
        input_dir,
        effective_settings: pipeline_config.effective_settings(),
        cancel_token,
    };
    job.start(sink, config, event_rx, log_rx, async move {
        if let Some(session_cache) = session_cache {
            pipeline_config.cache = Some(session_cache.shared().await?);
        }
        mkv_core::pipeline::BatchPipeline::new(pipeline_config, Some(event_tx), pipeline_cancel)
            .with_log_sender(log_tx)
            .run()
            .await
    })
}

pub trait Launcher: Send + Sync + 'static {
    fn resolve(
        &self,
        request: BatchRequest,
    ) -> impl Future<Output = Result<EffectiveSettings, String>> + Send;

    fn launch(
        &self,
        request: BatchRequest,
        sink: ActorSink,
    ) -> impl Future<Output = Result<u64, String>> + Send;

    fn stop(&self, target: StopTarget) -> impl Future<Output = Result<(), String>> + Send;
}

pub struct EngineLauncher {
    pub job: JobState,
    pub scan: Arc<ScanState>,
    pub cache: InspectCacheState,
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| format!("Async runtime error: {e}"))?
}

impl Launcher for EngineLauncher {
    async fn resolve(&self, request: BatchRequest) -> Result<EffectiveSettings, String> {
        blocking(move || resolve_canonical(request).map(|config| config.effective_settings())).await
    }

    async fn launch(&self, request: BatchRequest, sink: ActorSink) -> Result<u64, String> {
        let (job, cache) = (self.job.clone(), self.cache.clone());
        blocking(move || launch(&job, sink, &cache, request)).await
    }

    async fn stop(&self, target: StopTarget) -> Result<(), String> {
        let (job, scan) = (self.job.clone(), Arc::clone(&self.scan));
        blocking(move || stop_job_inner(&job, &scan, target)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::test_support::{job_state, runtime, RecordingSink};
    use crate::snapshot::BatchStatus;

    fn begun(state: &Arc<ScanState>, id: u64, dir: &Path) -> (Inspection, CancellationToken) {
        let inspection = state.schedule(id);
        let token = inspection.begin(dir).unwrap();
        (inspection, token)
    }

    #[test]
    fn test_newer_inspection_supersedes_older_and_late_older_is_refused() {
        let scan_state = Arc::new(ScanState::default());
        let tmp = tempfile::tempdir().unwrap();
        let (older, older_token) = begun(&scan_state, 1, tmp.path());
        let (newer, newer_token) = begun(&scan_state, 2, tmp.path());

        assert!(older_token.is_cancelled());
        assert_eq!(
            older.explain(INSPECTION_CANCELLED.into()),
            INSPECTION_SUPERSEDED
        );
        assert!(!newer_token.is_cancelled());
        drop(older);
        assert!(scan_state.is_active());

        let late = scan_state.schedule(1);
        assert_eq!(
            late.begin(tmp.path()).err().as_deref(),
            Some(INSPECTION_CANCELLED)
        );
        assert_eq!(
            late.explain(INSPECTION_CANCELLED.into()),
            INSPECTION_SUPERSEDED
        );
        drop(newer);
        assert!(!scan_state.is_active());
    }

    #[test]
    fn test_stop_targets_only_named_job_or_start_inspection() {
        let job = job_state();
        let scan_state = Arc::new(ScanState::default());
        let tmp = tempfile::tempdir().unwrap();
        let (_user_scan, user_token) = begun(&scan_state, 1, tmp.path());
        let start_scan = scan_state.schedule(2);
        let start_token = start_scan.cancel_token.clone();

        std::thread::scope(|scope| {
            scope.spawn(move || {
                while !start_token.is_cancelled() {
                    std::thread::yield_now();
                }
                drop(start_scan);
            });
            assert_eq!(
                stop_job_inner(
                    &job,
                    &scan_state,
                    StopTarget::Start {
                        inspection: Some(2)
                    }
                ),
                Ok(())
            );
        });
        assert!(!user_token.is_cancelled());
        assert!(scan_state.is_active());
    }

    #[test]
    fn test_shutdown_cancels_active_scans_and_blocks_new_starts() {
        let (job, scan_state) = (job_state(), Arc::new(ScanState::default()));
        let tmp = tempfile::tempdir().unwrap();
        let (scan, token) = begun(&scan_state, 1, tmp.path());
        let pending = scan_state.schedule(2);

        assert!(begin_shutdown(&job, &scan_state));
        assert!(token.is_cancelled());
        assert!(pending.cancel_token.is_cancelled());
        assert!(scan_state.ensure_accepting_starts().is_err());
        assert!(job.ensure_accepting_starts().is_err());

        drop(scan);
        assert_eq!(cleanup_owned_processes(&job, &scan_state), Ok(()));
        cancel_shutdown(&job, &scan_state);
        assert!(scan_state.ensure_accepting_starts().is_ok());
        assert!(job.ensure_accepting_starts().is_ok());
    }

    #[test]
    fn test_inspect_cache_state_clears_and_reuses_session_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_file = tmp.path().join("inspect.json");
        std::fs::write(&cache_file, r#"{"version":1,"entries":{}}"#).unwrap();
        let state = InspectCacheState {
            cell: Arc::default(),
            cache_file: Some(cache_file.clone()),
        };

        runtime().block_on(state.clear()).unwrap();
        assert!(!cache_file.exists());
        let first = runtime().block_on(state.shared()).unwrap();
        let second = runtime().block_on(state.shared()).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn test_launch_runs_pipeline_and_reports_to_sink() {
        let tmp = tempfile::tempdir().unwrap();
        let job = job_state();
        let cache = InspectCacheState::default();
        let sink = RecordingSink::default();
        let request = BatchRequest {
            mode: PipelineMode::Remux,
            input_dir: tmp.path().to_path_buf(),
            no_cache: Some(true),
            ..BatchRequest::default()
        };

        let id = launch(&job, sink.clone(), &cache, request).unwrap();
        assert_eq!(id, 1);
        let recorded = sink.wait_for_done(Duration::from_secs(5));
        assert_eq!(recorded.dones[0].code, 0);
        assert_eq!(recorded.snapshot.unwrap().status, BatchStatus::Completed);
    }
}
