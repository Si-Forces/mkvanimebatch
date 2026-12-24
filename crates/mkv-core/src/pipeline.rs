//! Batch pipeline execution, event streams, and cancellation coordination.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub use crate::domain::ItemOutcome;
pub use crate::log_line::{LogKind, LogLine};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Semaphore};
pub use tokio_util::sync::CancellationToken;

use crate::assets::{claim_leftover_chapters, ReleasePreparer};
use crate::domain::{relative_to, resolve_output_dir};
use crate::extract::{extract_mkv_file, extract_output_dir};
use crate::fonts::FontRegistry;
use crate::inspect::inspect_videos;
use crate::item_id::ItemId;
use crate::language::LanguagePreferences;
use crate::media_tool::{warning_log_line, MediaToolRunner, SubprocessRunner};
use crate::remux::{execute_remux_job, RemuxOptions};
use crate::remux_plan::{remux_output_file, PreparedDir, RemuxPlan, RemuxPlanner, RemuxWork};
use crate::request::{resolve_path, resolve_selected_items, EffectiveSettings, TrackAssignment};
use crate::scan::{
    get_or_probe_video, is_output_dir_name, scan_mkv_files, InspectedVideo, InspectionResult,
    ParsedFile, PersistentInspectCache,
};

pub const EVENT_VERSION: u64 = 1;

/// `reason` of every item settled by a stop request.
pub const CANCELLED_REASON: &str = "Operation cancelled";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BatchItemInfo {
    pub id: ItemId,
    pub file: String,
}

impl BatchItemInfo {
    /// Identity of a discovered file: its [`ItemId`] under `input_dir` and its scanned
    /// file name. Taking the `ParsedFile` reuses the name discovery already computed, so every
    /// event reports exactly the name the scan produced.
    pub(crate) fn new(file: &ParsedFile, input_dir: &Path) -> Self {
        Self {
            id: ItemId::of(&file.path, input_dir),
            file: file.name.clone(),
        }
    }
}

/// One step of a run, streamed to the CLI and the desktop. Item events carry the item's
/// [`ItemId`]; the desktop snapshot and the JS reducer key items by its string form.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JobEvent {
    BatchStart {
        version: u64,
        total: usize,
        input_dir: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        items: Option<Vec<BatchItemInfo>>,
    },
    ItemStart {
        version: u64,
        id: ItemId,
        file: String,
    },
    ItemProgress {
        version: u64,
        id: ItemId,
        file: String,
        progress: f64,
    },
    ItemComplete {
        version: u64,
        id: ItemId,
        file: String,
        status: ItemOutcome,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        duration_sec: Option<f64>,
    },
    BatchComplete {
        version: u64,
        success: bool,
        cancelled: bool,
    },
}

impl JobEvent {
    pub fn to_ndjson(&self) -> Result<String, serde_json::Error> {
        let json = serde_json::to_string(self)?;
        Ok(format!("@event: {json}"))
    }
}

pub type EventSender = mpsc::Sender<JobEvent>;
pub type EventReceiver = mpsc::Receiver<JobEvent>;

pub fn create_event_channel(buffer_size: usize) -> (EventSender, EventReceiver) {
    mpsc::channel(buffer_size)
}

pub type LogSender = mpsc::Sender<LogLine>;
pub type LogReceiver = mpsc::Receiver<LogLine>;

pub fn create_log_channel(buffer_size: usize) -> (LogSender, LogReceiver) {
    mpsc::channel(buffer_size)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PipelineMode {
    Extract,
    #[default]
    Remux,
}

#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub input_dir: PathBuf,
    pub out_dir: Option<PathBuf>,
    pub fonts_dir: Option<PathBuf>,
    pub assets_dir: Option<PathBuf>,
    pub mode: PipelineMode,
    pub languages: LanguagePreferences,
    pub dry_run: bool,
    pub no_cache: bool,
    pub cache: Option<Arc<PersistentInspectCache>>,
    pub workers: usize,
    pub io_jobs: usize,
    pub bitrate: String,
    pub complexity: u32,
    /// ffmpeg `-threads` per transcode: the FLAC decoder thread cap (ADR-0013).
    pub ffmpeg_threads: usize,
    /// Global subtitle sync offset in milliseconds; a Track Assignment's `offset_ms` replaces it.
    pub default_sub_offset_ms: i64,
    /// Track Assignments for Remux; every target must match exactly one discovered item.
    pub track_assignments: Option<Vec<TrackAssignment>>,
    pub selected_items: Option<Vec<String>>,
}

impl PipelineConfig {
    /// The concurrency and audio transcoding values this config runs with.
    pub fn effective_settings(&self) -> EffectiveSettings {
        EffectiveSettings {
            workers: self.workers,
            io_jobs: self.io_jobs,
            ffmpeg_threads: self.ffmpeg_threads,
            bitrate: self.bitrate.clone(),
            complexity: self.complexity,
        }
    }
}

/// A fixed, deterministic fixture for tests, not the production defaults: those
/// come from `BatchRequest::resolve`.
impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            input_dir: PathBuf::from("."),
            out_dir: None,
            fonts_dir: None,
            assets_dir: None,
            mode: PipelineMode::Remux,
            languages: LanguagePreferences::default(),
            dry_run: false,
            no_cache: false,
            cache: None,
            workers: 4,
            io_jobs: 2,
            bitrate: "192k".to_string(),
            complexity: 5,
            ffmpeg_threads: 2,
            default_sub_offset_ms: 0,
            track_assignments: None,
            selected_items: None,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct PipelineSummary {
    pub total: usize,
    pub completed: usize,
    pub skipped: usize,
    pub errors: usize,
    pub cancelled: bool,
    pub log: Vec<LogLine>,
}

fn cancelled_item(item: BatchItemInfo, duration_sec: Option<f64>) -> JobEvent {
    let BatchItemInfo { id, file } = item;
    JobEvent::ItemComplete {
        version: EVENT_VERSION,
        id,
        file,
        status: ItemOutcome::Cancelled,
        reason: Some(CANCELLED_REASON.into()),
        error: None,
        duration_sec,
    }
}

/// The terminal event of an item that planning skipped.
fn skipped_item(item: BatchItemInfo, reason: String) -> JobEvent {
    let BatchItemInfo { id, file } = item;
    JobEvent::ItemComplete {
        version: EVENT_VERSION,
        id,
        file,
        status: ItemOutcome::Skipped,
        reason: Some(reason),
        error: None,
        duration_sec: None,
    }
}

/// The terminal event of an item that planning failed.
fn errored_item(item: BatchItemInfo, message: String) -> JobEvent {
    let BatchItemInfo { id, file } = item;
    JobEvent::ItemComplete {
        version: EVENT_VERSION,
        id,
        file,
        status: ItemOutcome::Error,
        reason: None,
        error: Some(message),
        duration_sec: None,
    }
}

fn planned_item(item: BatchItemInfo) -> JobEvent {
    let BatchItemInfo { id, file } = item;
    JobEvent::ItemComplete {
        version: EVENT_VERSION,
        id,
        file,
        status: ItemOutcome::Planned,
        reason: None,
        error: None,
        duration_sec: None,
    }
}

fn fonts_dir_for(
    mkv_dir: &Path,
    input_dir: &Path,
    out_override: Option<&Path>,
    fonts_override: Option<&Path>,
) -> PathBuf {
    if let Some(f) = fonts_override {
        return f.to_path_buf();
    }
    resolve_output_dir(&mkv_dir.join("placeholder.mkv"), input_dir, out_override).join("fonts")
}

/// Mirrors `mkv_dir`'s position under `input_dir` inside `assets`, falling back to the
/// assets root when no mirrored directory exists.
pub(crate) fn release_assets_dir(assets: &Path, mkv_dir: &Path, input_dir: &Path) -> PathBuf {
    if let Some(rel) = relative_to(mkv_dir, input_dir) {
        let candidate = assets.join(rel);
        if candidate.is_dir() {
            return candidate;
        }
    }
    assets.to_path_buf()
}

/// Rejects discovered files that share an [`ItemId`], then narrows the batch to
/// `selected_items` in selection order. Every selection must name a discovered file.
fn apply_selected_items(
    files: Vec<ParsedFile>,
    input_dir: &Path,
    selected_items: Option<&[String]>,
) -> Result<Vec<ParsedFile>, String> {
    let mut index_by_id = HashMap::with_capacity(files.len());
    for (idx, file) in files.iter().enumerate() {
        match index_by_id.entry(ItemId::of(&file.path, input_dir)) {
            Entry::Vacant(entry) => {
                entry.insert(idx);
            }
            Entry::Occupied(entry) => {
                return Err(format!(
                    "Discovered MKV files share canonical ID '{}'",
                    entry.key()
                ));
            }
        }
    }
    let Some(selected) = selected_items else {
        return Ok(files);
    };

    let order = resolve_selected_items(&index_by_id, selected)?;
    let mut slots: Vec<Option<ParsedFile>> = files.into_iter().map(Some).collect();
    Ok(order
        .into_iter()
        .filter_map(|idx| slots[idx].take())
        .collect())
}

fn validate_assignment_targets(
    assignments: &[TrackAssignment],
    files: &[ParsedFile],
    input_dir: &Path,
    selected_items: Option<&[String]>,
) -> Result<(), String> {
    if assignments.is_empty() {
        return Ok(());
    }

    let discovered: HashSet<ItemId> = files
        .iter()
        .map(|file| ItemId::of(&file.path, input_dir))
        .collect();

    let mut unmatched_seen = HashSet::with_capacity(assignments.len());
    let mut unmatched: Vec<String> = Vec::new();
    for assignment in assignments {
        let target = assignment.target_id();
        if !discovered.contains(&target) && unmatched_seen.insert(target.clone()) {
            unmatched.push(target.into());
        }
    }
    if unmatched.is_empty() {
        return Ok(());
    }

    let scope = if selected_items.is_some() {
        "the active batch selection"
    } else {
        "the discovered MKV files"
    };
    Err(format!(
        "Track assignment targets do not match exactly one video in {scope}: {}",
        unmatched.join(", ")
    ))
}

/// Whether a resolved remux destination lies inside `input_dir` outside any skipped `Output` dir.
fn lands_in_input(destination: &Path, input_dir: &Path) -> bool {
    destination.strip_prefix(input_dir).is_ok_and(|relative| {
        !relative.parent().is_some_and(|dirs| {
            dirs.components()
                .any(|dir| dir.as_os_str().to_str().is_some_and(is_output_dir_name))
        })
    })
}

/// Ensures batch destinations are distinct (case-insensitively) and, in remux mode, never land
/// inside the input directory (outside `Output/`) or overwrite a discovered source video.
fn validate_destinations(
    mode: PipelineMode,
    files: &[ParsedFile],
    discovered: &[ParsedFile],
    input_dir: &Path,
    out_dir: Option<&Path>,
) -> Result<(), String> {
    let remux = mode == PipelineMode::Remux;
    let resolved_input = remux.then(|| resolve_path(input_dir));
    let source_keys: HashSet<String> = if remux {
        discovered
            .iter()
            .map(|s| resolve_path(&s.path).to_string_lossy().to_lowercase())
            .collect()
    } else {
        HashSet::new()
    };

    let mut inside = Vec::new();
    let mut replacing = Vec::new();
    let mut group_by_key: HashMap<String, usize> = HashMap::with_capacity(files.len());
    let mut groups: Vec<(PathBuf, Vec<ItemId>)> = Vec::new();

    for file in files {
        let id = ItemId::of(&file.path, input_dir);
        let destination = if remux {
            remux_output_file(file, input_dir, out_dir)
        } else {
            extract_output_dir(file, input_dir, out_dir).join(&file.stem)
        };
        let resolved_dir = resolve_path(destination.parent().unwrap_or(Path::new(".")));
        let resolved = resolved_dir.join(destination.file_name().unwrap_or_default());

        if resolved_input
            .as_deref()
            .is_some_and(|input| lands_in_input(&resolved, input))
        {
            inside.push(format!("'{id}' -> '{}'", destination.display()));
        }
        let key = resolved.to_string_lossy().to_lowercase();
        if source_keys.contains(&key) {
            replacing.push(format!("'{id}' -> '{}'", destination.display()));
        }
        match group_by_key.entry(key) {
            Entry::Occupied(entry) => groups[*entry.get()].1.push(id),
            Entry::Vacant(entry) => {
                entry.insert(groups.len());
                groups.push((destination, vec![id]));
            }
        }
    }

    if !inside.is_empty() {
        return Err(format!(
            "Remux output would land inside the input directory, where it could replace a source or be rediscovered by the next run: {}",
            inside.join("; ")
        ));
    }
    if !replacing.is_empty() {
        return Err(format!(
            "Remux output would replace a source video: {}",
            replacing.join("; ")
        ));
    }

    let collisions: Vec<String> = groups
        .iter()
        .filter(|(_, ids)| ids.len() > 1)
        .map(|(destination, ids)| {
            let ids: Vec<String> = ids.iter().map(|id| format!("'{id}'")).collect();
            format!("{} -> '{}'", ids.join(", "), destination.display())
        })
        .collect();
    if collisions.is_empty() {
        return Ok(());
    }
    let what = if remux {
        "write the same remux output"
    } else {
        "extract files with the same names"
    };
    Err(format!(
        "Multiple items would {what}: {}",
        collisions.join("; ")
    ))
}

/// Selects the items of a `mode` batch from `discovered` as a run does, and refuses them as the
/// run would for their destinations ([`validate_destinations`]), without probing anything.
/// `--plan` calls it on the list it then inspects, so a plan fails where its run would and checks
/// exactly the files it lists.
///
/// # Errors
///
/// The run's error for discovered files sharing an Item ID, for an unmatched selection, for
/// colliding destinations, for a remux destination inside the input or onto a source, or for a
/// source or destination that cannot be resolved.
pub fn check_destinations(
    mode: PipelineMode,
    discovered: &[ParsedFile],
    input_dir: &Path,
    out_dir: Option<&Path>,
    selected_items: Option<&[String]>,
) -> Result<(), String> {
    let files = apply_selected_items(discovered.to_vec(), input_dir, selected_items)?;
    validate_destinations(mode, &files, discovered, input_dir, out_dir)
}

/// Orders planning outcomes by batch position, settling every item without one as cancelled.
fn settle_cancelled_planning_items(
    files: &[ParsedFile],
    input_dir: &Path,
    outcomes: Vec<JobEvent>,
) -> Vec<JobEvent> {
    let mut outcomes_by_id = HashMap::with_capacity(outcomes.len());
    for outcome in outcomes {
        let id = match &outcome {
            JobEvent::ItemComplete { id, .. } => id.clone(),
            _ => unreachable!("planning outcomes are item completions"),
        };
        outcomes_by_id.insert(id, outcome);
    }

    files
        .iter()
        .map(|file| {
            let item = BatchItemInfo::new(file, input_dir);
            outcomes_by_id
                .remove(&item.id)
                .unwrap_or_else(|| cancelled_item(item, None))
        })
        .collect()
}

/// Runs the Asset Resolver and font scan over each Release Directory; the leftover chapter
/// claims are left to [`claim_release_chapters`]. The pass is synchronous file I/O with no
/// `.await`, so `cancel_token` is checked before each directory; returns `None` once it is
/// cancelled.
pub(crate) fn prepare_release_dirs<'a>(
    videos_by_dir: &BTreeMap<&'a Path, Vec<ParsedFile>>,
    config: &PipelineConfig,
    cancel_token: &CancellationToken,
) -> Option<HashMap<&'a Path, PreparedDir>> {
    let mut preparer = ReleasePreparer::default();
    let mut prepared_dirs = HashMap::with_capacity(videos_by_dir.len());
    for &mkv_dir in videos_by_dir.keys() {
        if cancel_token.is_cancelled() {
            return None;
        }
        let resolved_assets_dir = config
            .assets_dir
            .as_deref()
            .map(|assets| release_assets_dir(assets, mkv_dir, &config.input_dir));
        let mut prepared = preparer.prepare(
            mkv_dir,
            &config.input_dir,
            config.fonts_dir.as_deref(),
            resolved_assets_dir.as_deref(),
        );
        prepared.resolver.preferred_subtitle = config.languages.subtitle.clone();
        let font_info = preparer.fonts(&prepared.fonts_dir);

        prepared_dirs.insert(
            mkv_dir,
            PreparedDir {
                resolver: prepared.resolver,
                font_info: Arc::new(font_info),
                chapter_claims: HashMap::new(),
            },
        );
    }
    Some(prepared_dirs)
}

/// The unselected videos of `videos_by_dir` that a leftover chapter claim needs probed: the
/// parsed ones of each Release Directory holding exactly one chapter file of its own with no
/// episode number, the only directories where a claim is possible. An unparsed video is never
/// a candidate. `files` are the batch's videos.
fn leftover_claim_siblings(
    videos_by_dir: &BTreeMap<&Path, Vec<ParsedFile>>,
    prepared_dirs: &HashMap<&Path, PreparedDir>,
    files: &[ParsedFile],
) -> Vec<ParsedFile> {
    let selected: HashSet<&Path> = files.iter().map(|file| file.path.as_path()).collect();
    videos_by_dir
        .iter()
        .filter(|(dir, _)| {
            prepared_dirs.get(*dir).is_some_and(|prepared| {
                prepared
                    .resolver
                    .chap_index
                    .sole_unmatched_in(dir)
                    .is_some()
            })
        })
        .flat_map(|(_, videos)| videos)
        .filter(|video| video.parsed.is_some() && !selected.contains(video.path.as_path()))
        .cloned()
        .collect()
}

/// Claims each Release Directory's leftover chapter file, judging every video of it in
/// `videos_by_dir` by `inspections` (`claim_leftover_chapters`).
pub(crate) fn claim_release_chapters(
    prepared_dirs: &mut HashMap<&Path, PreparedDir>,
    videos_by_dir: &BTreeMap<&Path, Vec<ParsedFile>>,
    inspections: &HashMap<PathBuf, InspectionResult>,
) {
    for (dir, prepared) in prepared_dirs {
        if let Some(videos) = videos_by_dir.get(dir) {
            prepared.chapter_claims =
                claim_leftover_chapters(videos, inspections, &prepared.resolver);
        }
    }
}

/// A batch whose `BatchStart` has been emitted.
struct StartedBatch {
    /// The batch's items, in batch order.
    files: Vec<ParsedFile>,
    /// Every discovered file, selected or not.
    discovered: Vec<ParsedFile>,
    summary: PipelineSummary,
}

/// Why a spawned batch item did not complete.
enum ItemFailure {
    Cancelled,
    /// Item failed; `logs` carries any lines produced before the error (for example,
    /// chapters, cover, or Extracted Fonts promoted when an extract item's subtitle
    /// promotion failed).
    Failed {
        error: String,
        logs: Vec<LogLine>,
    },
}

impl ItemFailure {
    fn failed(error: impl Into<String>) -> Self {
        Self::Failed {
            error: error.into(),
            logs: Vec::new(),
        }
    }
}

/// Best-effort progress reporting for one item; a full event channel drops the update.
struct ProgressSink {
    tx: Option<EventSender>,
    item: BatchItemInfo,
}

impl ProgressSink {
    fn report(&self, progress: f64) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(JobEvent::ItemProgress {
                version: EVENT_VERSION,
                id: self.item.id.clone(),
                file: self.item.file.clone(),
                progress,
            });
        }
    }
}

pub struct BatchPipeline {
    config: PipelineConfig,
    event_sender: Option<EventSender>,
    log_sender: Option<LogSender>,
    media_tool_runner: Arc<dyn MediaToolRunner>,
    cancel_token: CancellationToken,
}

impl BatchPipeline {
    pub fn new(
        config: PipelineConfig,
        event_sender: Option<EventSender>,
        cancel_token: CancellationToken,
    ) -> Self {
        Self {
            config,
            event_sender,
            log_sender: None,
            media_tool_runner: Arc::new(SubprocessRunner),
            cancel_token,
        }
    }

    pub fn with_log_sender(mut self, log_sender: LogSender) -> Self {
        self.log_sender = Some(log_sender);
        self
    }

    /// Runs the `ffmpeg`, `mkvmerge`, and `mkvextract` invocations of remux and extract items
    /// through `runner` instead of spawning child processes. The Fallback Inspector's
    /// `mkvmerge -J` is not routed through it, so a run that must not spawn a tool needs an
    /// inspection cache that already holds every video.
    pub fn with_media_tool_runner(mut self, runner: Arc<dyn MediaToolRunner>) -> Self {
        self.media_tool_runner = runner;
        self
    }

    async fn log(&self, line: LogLine) {
        if let Some(tx) = &self.log_sender {
            let _ = tx.send(line).await;
        }
    }

    async fn log_batch(&self, lines: &[LogLine]) {
        if let Some(tx) = &self.log_sender {
            for line in lines {
                let _ = tx.send(line.clone()).await;
            }
        }
    }

    async fn emit(&self, event: JobEvent) {
        if let Some(tx) = &self.event_sender {
            let _ = tx.send(event).await;
        }
    }

    async fn emit_batch_complete(&self, success: bool, cancelled: bool) {
        self.emit(JobEvent::BatchComplete {
            version: EVENT_VERSION,
            success,
            cancelled,
        })
        .await;
    }

    /// Emits the terminal event for a batch that ran to its end or observed a stop.
    async fn finish(&self, summary: PipelineSummary) -> PipelineSummary {
        self.emit_batch_complete(summary.errors == 0 && !summary.cancelled, summary.cancelled)
            .await;
        summary
    }

    fn inspect_cache(&self) -> Arc<PersistentInspectCache> {
        self.config
            .cache
            .clone()
            .unwrap_or_else(|| Arc::new(PersistentInspectCache::new(None, !self.config.no_cache)))
    }

    fn max_workers(&self) -> usize {
        self.config.workers.max(1)
    }

    /// Bounds concurrent disk-heavy work to `io_jobs`. `BatchRequest::resolve` has already turned
    /// a requested `0` into the worker count; the `max(1)` keeps a hand-built config's `0` from
    /// creating a semaphore nothing can acquire.
    fn io_semaphore(&self) -> Arc<Semaphore> {
        Arc::new(Semaphore::new(self.config.io_jobs.max(1)))
    }

    pub async fn run(&self) -> Result<PipelineSummary, String> {
        match self.config.mode {
            PipelineMode::Extract => self.run_extract().await,
            PipelineMode::Remux => self.run_remux().await,
        }
    }

    async fn prepare_batch_and_emit_start(&self) -> Result<StartedBatch, String> {
        let mut summary = PipelineSummary::default();
        let discovered = scan_mkv_files(&self.config.input_dir, true, None)?;
        let files = apply_selected_items(
            discovered.clone(),
            &self.config.input_dir,
            self.config.selected_items.as_deref(),
        )?;

        // Fail closed before any batch or media work: a supplied assignment that no discovered
        // item can consume aborts a remux instead of falling back to automatic resolution, and a
        // destination shared by two items, or a remux one inside the input or onto a source,
        // aborts the run instead of overwriting either.
        if self.config.mode == PipelineMode::Remux {
            validate_assignment_targets(
                self.config.track_assignments.as_deref().unwrap_or_default(),
                &files,
                &self.config.input_dir,
                self.config.selected_items.as_deref(),
            )?;
        }
        validate_destinations(
            self.config.mode,
            &files,
            &discovered,
            &self.config.input_dir,
            self.config.out_dir.as_deref(),
        )?;
        summary.total = files.len();

        let items: Vec<BatchItemInfo> = files
            .iter()
            .map(|f| BatchItemInfo::new(f, &self.config.input_dir))
            .collect();
        self.emit(JobEvent::BatchStart {
            version: EVENT_VERSION,
            total: summary.total,
            input_dir: self.config.input_dir.to_string_lossy().into_owned(),
            items: Some(items),
        })
        .await;

        if files.is_empty() {
            let msg = LogLine::note(format!(
                "No MKV files found in '{}'",
                self.config.input_dir.display()
            ));
            self.log(msg.clone()).await;
            summary.log.push(msg);
            self.emit_batch_complete(true, false).await;
        }

        Ok(StartedBatch {
            files,
            discovered,
            summary,
        })
    }

    /// Runs `items` as `(item, payload)` on at most `max_workers` concurrent tasks,
    /// emitting each item's start and terminal events.
    ///
    /// `start` builds an item's work future, which observes `cancel_token` itself. Once a stop
    /// is observed, in-flight tasks are aborted and every item still in flight or unstarted is
    /// settled as cancelled.
    async fn run_items<T, F>(
        &self,
        summary: &mut PipelineSummary,
        // A Vec rather than `impl Iterator`: a borrowing `map` adapter held across the awaits
        // below makes the batch future fail the `Send` check callers spawn it under.
        items: Vec<(BatchItemInfo, T)>,
        mut start: impl FnMut(T, ProgressSink) -> F,
        failure_label: &str,
    ) where
        F: Future<Output = Result<Vec<LogLine>, ItemFailure>> + Send + 'static,
    {
        let max_workers = self.max_workers();
        let mut pending = items.into_iter().peekable();
        let mut join_set = tokio::task::JoinSet::new();
        // Keyed by task id so a panicked task, whose output is lost, still resolves to its item.
        let mut in_flight: HashMap<tokio::task::Id, (BatchItemInfo, Instant)> = HashMap::new();

        while pending.peek().is_some() || !join_set.is_empty() {
            if self.cancel_token.is_cancelled() {
                summary.cancelled = true;
                break;
            }

            while join_set.len() < max_workers && pending.peek().is_some() {
                if self.cancel_token.is_cancelled() {
                    summary.cancelled = true;
                    break;
                }
                let Some((item, payload)) = pending.next() else {
                    break;
                };

                let work = start(
                    payload,
                    ProgressSink {
                        tx: self.event_sender.clone(),
                        item: item.clone(),
                    },
                );
                let started = Instant::now();
                self.emit(JobEvent::ItemStart {
                    version: EVENT_VERSION,
                    id: item.id.clone(),
                    file: item.file.clone(),
                })
                .await;

                let cancel_token = self.cancel_token.clone();
                let task = join_set.spawn(async move {
                    let outcome = if cancel_token.is_cancelled() {
                        Err(ItemFailure::Cancelled)
                    } else {
                        work.await
                    };
                    (outcome, started.elapsed().as_secs_f64())
                });
                in_flight.insert(task.id(), (item, started));
            }

            let Some(joined) = join_set.join_next_with_id().await else {
                continue;
            };
            let (task_id, joined) = match joined {
                Ok((task_id, result)) => (task_id, Ok(result)),
                Err(join_err) => (join_err.id(), Err(join_err)),
            };
            let Some((item, started)) = in_flight.remove(&task_id) else {
                continue;
            };
            let (outcome, duration) = joined.unwrap_or_else(|join_err| {
                let failure = if join_err.is_panic() {
                    ItemFailure::failed(format!("worker panicked: {join_err}"))
                } else {
                    ItemFailure::Cancelled
                };
                (Err(failure), started.elapsed().as_secs_f64())
            });
            match outcome {
                Ok(logs) => {
                    summary.completed += 1;
                    self.log_batch(&logs).await;
                    summary.log.extend(logs);
                    let BatchItemInfo { id, file } = item;
                    self.emit(JobEvent::ItemComplete {
                        version: EVENT_VERSION,
                        id,
                        file,
                        status: ItemOutcome::Completed,
                        reason: None,
                        error: None,
                        duration_sec: Some(duration),
                    })
                    .await;
                }
                Err(ItemFailure::Cancelled) => {
                    summary.cancelled = true;
                    self.emit(cancelled_item(item, Some(duration))).await;
                }
                Err(ItemFailure::Failed { error, logs }) => {
                    summary.errors += 1;
                    self.log_batch(&logs).await;
                    summary.log.extend(logs);
                    let BatchItemInfo { id, file } = item;
                    let msg = LogLine::error(format!(
                        "  ERROR: {failure_label} failed for '{file}': {error}"
                    ));
                    self.log(msg.clone()).await;
                    summary.log.push(msg);
                    self.emit(JobEvent::ItemComplete {
                        version: EVENT_VERSION,
                        id,
                        file,
                        status: ItemOutcome::Error,
                        reason: None,
                        error: Some(error),
                        duration_sec: Some(duration),
                    })
                    .await;
                }
            }
        }

        if summary.cancelled {
            join_set.abort_all();
            while join_set.join_next().await.is_some() {}
            for (_, (item, started)) in in_flight.drain() {
                self.emit(cancelled_item(item, Some(started.elapsed().as_secs_f64())))
                    .await;
            }
            for (item, _) in pending {
                self.emit(cancelled_item(item, None)).await;
            }
        }
    }

    async fn run_extract(&self) -> Result<PipelineSummary, String> {
        let StartedBatch {
            files, mut summary, ..
        } = self.prepare_batch_and_emit_start().await?;
        if files.is_empty() {
            return Ok(summary);
        }

        let cache = self.inspect_cache();

        if self.config.dry_run {
            for (idx, file) in files.iter().enumerate() {
                if self.cancel_token.is_cancelled() {
                    summary.cancelled = true;
                    for rem in &files[idx..] {
                        let item = BatchItemInfo::new(rem, &self.config.input_dir);
                        self.emit(cancelled_item(item, None)).await;
                    }
                    break;
                }

                let msg = LogLine::note(format!(
                    "[DRY-RUN] Would extract assets from: {}",
                    file.path.display()
                ));
                self.log(msg.clone()).await;
                summary.log.push(msg);
                self.emit(planned_item(BatchItemInfo::new(
                    file,
                    &self.config.input_dir,
                )))
                .await;
                summary.completed += 1;
            }

            if !self.config.no_cache {
                cache.save();
            }
            return Ok(self.finish(summary).await);
        }

        let io_semaphore = self.io_semaphore();
        let mut font_registries: HashMap<PathBuf, Arc<FontRegistry>> = HashMap::new();

        let items: Vec<_> = files
            .iter()
            .map(|file| (BatchItemInfo::new(file, &self.config.input_dir), file))
            .collect();
        self.run_items(
            &mut summary,
            items,
            |file, progress| {
                let mkv_dir = file.path.parent().unwrap_or(Path::new("."));
                let fonts_dir = fonts_dir_for(
                    mkv_dir,
                    &self.config.input_dir,
                    self.config.out_dir.as_deref(),
                    self.config.fonts_dir.as_deref(),
                );
                let font_registry = font_registries
                    .entry(fonts_dir.clone())
                    .or_insert_with(|| Arc::new(FontRegistry::new(fonts_dir)))
                    .clone();
                let target_out_dir = extract_output_dir(
                    file,
                    &self.config.input_dir,
                    self.config.out_dir.as_deref(),
                );
                let file_path = file.path.clone();
                let cancel_token = self.cancel_token.clone();
                let io_semaphore = Arc::clone(&io_semaphore);
                let runner = Arc::clone(&self.media_tool_runner);
                let cache = Arc::clone(&cache);
                let no_cache = self.config.no_cache;
                let preferred = self.config.languages.subtitle.clone();

                async move {
                    let cache = if no_cache { None } else { Some(&*cache) };
                    let inspected = match get_or_probe_video(&file_path, cache).await {
                        Ok(meta) => InspectedVideo::new(meta),
                        Err(err) => return Err(ItemFailure::failed(err)),
                    };

                    let _io_permit = tokio::select! {
                        biased;
                        _ = cancel_token.cancelled() => return Err(ItemFailure::Cancelled),
                        permit = io_semaphore.acquire() => permit
                            .map_err(|_| ItemFailure::failed("I/O semaphore closed"))?,
                    };

                    let on_progress = |pct: f64| progress.report(pct);
                    tokio::select! {
                        biased;
                        _ = cancel_token.cancelled() => Err(ItemFailure::Cancelled),
                        res = extract_mkv_file(
                            &file_path,
                            &inspected,
                            &font_registry,
                            Some(&target_out_dir),
                            preferred.as_deref(),
                            Some(&on_progress),
                            &*runner,
                        ) => match res {
                            Ok(extracted) => Ok(extracted.log),
                            Err(err) => Err(ItemFailure::Failed {
                                error: err.message,
                                logs: err.log,
                            }),
                        },
                    }
                }
            },
            "Extraction",
        )
        .await;

        for registry in font_registries.values() {
            registry.cleanup_staging();
        }
        if !self.config.no_cache {
            cache.save();
        }

        Ok(self.finish(summary).await)
    }

    async fn settle_planning_failure(
        &self,
        files: &[ParsedFile],
        failed_idx: usize,
        err: String,
        mut abort_log: Vec<LogLine>,
    ) -> PipelineSummary {
        abort_log.push(LogLine::error(format!(
            "  ERROR: Remux planning failed for '{}': {err}",
            files[failed_idx].name
        )));
        self.log_batch(&abort_log).await;

        let aborted = format!(
            "Batch planning aborted because '{}': {err}",
            files[failed_idx].name
        );

        let summary = PipelineSummary {
            total: files.len(),
            errors: files.len(),
            cancelled: false,
            log: abort_log,
            ..Default::default()
        };
        for (idx, file) in files.iter().enumerate() {
            let item = BatchItemInfo::new(file, &self.config.input_dir);
            let message = if idx == failed_idx {
                err.clone()
            } else {
                aborted.clone()
            };
            self.emit(errored_item(item, message)).await;
        }
        self.emit_batch_complete(false, false).await;
        summary
    }

    /// Settles every item as cancelled after a stop that lands before planning.
    async fn cancel_before_planning(
        &self,
        files: &[ParsedFile],
        mut summary: PipelineSummary,
    ) -> PipelineSummary {
        summary.cancelled = true;
        for file in files {
            let item = BatchItemInfo::new(file, &self.config.input_dir);
            self.emit(cancelled_item(item, None)).await;
        }
        self.emit_batch_complete(false, true).await;
        summary
    }

    async fn run_remux(&self) -> Result<PipelineSummary, String> {
        let StartedBatch {
            files,
            discovered,
            mut summary,
        } = self.prepare_batch_and_emit_start().await?;
        if files.is_empty() {
            return Ok(summary);
        }

        // Each batch video's Release Directory with every video discovered in it, selected or
        // not, so a leftover chapter claim is judged against the whole release.
        let mut videos_by_dir: BTreeMap<&Path, Vec<ParsedFile>> = files
            .iter()
            .map(|file| (file.path.parent().unwrap_or(Path::new(".")), Vec::new()))
            .collect();
        for file in discovered {
            if let Some(dir_videos) =
                videos_by_dir.get_mut(file.path.parent().unwrap_or(Path::new(".")))
            {
                dir_videos.push(file);
            }
        }

        let Some(mut prepared_dirs) =
            prepare_release_dirs(&videos_by_dir, &self.config, &self.cancel_token)
        else {
            return Ok(self.cancel_before_planning(&files, summary).await);
        };

        // Probe every batch video concurrently, across release directories, before planning,
        // with the unselected videos a leftover chapter claim needs, so a subset run claims as
        // the full run does. Those are probed only: they never become items.
        let probed: Vec<ParsedFile> = files
            .iter()
            .cloned()
            .chain(leftover_claim_siblings(
                &videos_by_dir,
                &prepared_dirs,
                &files,
            ))
            .collect();
        let cache = self.inspect_cache();
        let Some(inspections) = inspect_videos(
            &probed,
            (!self.config.no_cache).then_some(&cache),
            self.max_workers(),
            &self.cancel_token,
        )
        .await
        else {
            return Ok(self.cancel_before_planning(&files, summary).await);
        };
        let all_inspections: HashMap<PathBuf, InspectionResult> = probed
            .into_iter()
            .map(|file| file.path)
            .zip(inspections)
            .collect();
        claim_release_chapters(&mut prepared_dirs, &videos_by_dir, &all_inspections);

        let mut remux_work: Vec<(BatchItemInfo, RemuxWork)> = Vec::new();
        let mut planning_outcomes = Vec::new();
        let mut planning_error: Option<(usize, String)> = None;
        let mut abort_log: Vec<LogLine> = Vec::new();

        let planner = RemuxPlanner::new(
            &self.config.input_dir,
            self.config.out_dir.as_deref(),
            self.config.assets_dir.as_deref(),
            self.config.track_assignments.as_deref().unwrap_or_default(),
            &self.config.languages,
            &prepared_dirs,
            &all_inspections,
        );

        // Planning follows batch order (selection order when selected), not directory order.
        for (file_idx, video_file) in files.iter().enumerate() {
            if self.cancel_token.is_cancelled() {
                summary.cancelled = true;
                break;
            }

            let item = BatchItemInfo::new(video_file, &self.config.input_dir);
            match planner.plan(video_file) {
                RemuxPlan::Abort { message } => {
                    planning_error = Some((file_idx, message));
                    break;
                }
                RemuxPlan::Skip { reason } => {
                    summary.skipped += 1;
                    let line = LogLine::new(
                        LogKind::Skipped,
                        format!("Skipping '{}': {reason}", video_file.name),
                    );
                    abort_log.push(line.clone());
                    summary.log.push(line);
                    planning_outcomes.push(skipped_item(item, reason));
                }
                RemuxPlan::ProbeFailed { message } => {
                    summary.errors += 1;
                    let line = LogLine::error(format!(
                        "  ERROR: Failed to probe '{}': {message}",
                        video_file.path.display()
                    ));
                    abort_log.push(line.clone());
                    summary.log.push(line);
                    planning_outcomes.push(errored_item(item, message));
                }
                RemuxPlan::Planned(work) if self.config.dry_run => {
                    summary.log.push(LogLine::note(format!(
                        "[DRY-RUN] Would remux '{}' -> '{}'",
                        video_file.name,
                        work.job.output_file.display()
                    )));
                    summary
                        .log
                        .extend(work.job.chapter_warning.as_deref().map(warning_log_line));
                    planning_outcomes.push(planned_item(item));
                    summary.completed += 1;
                }
                RemuxPlan::Planned(work) => remux_work.push((item, *work)),
            }
        }

        if let Some((failed_idx, err)) = planning_error {
            return Ok(self
                .settle_planning_failure(&files, failed_idx, err, abort_log)
                .await);
        }

        if summary.cancelled {
            planning_outcomes =
                settle_cancelled_planning_items(&files, &self.config.input_dir, planning_outcomes);
        }

        self.log_batch(&summary.log).await;
        for outcome in planning_outcomes {
            self.emit(outcome).await;
        }

        if !summary.cancelled && !remux_work.is_empty() {
            let io_semaphore = self.io_semaphore();
            let bitrate: Arc<str> = Arc::from(self.config.bitrate.as_str());
            let complexity = self.config.complexity;
            let ffmpeg_threads = self.config.ffmpeg_threads;
            let default_sub_offset_ms = self.config.default_sub_offset_ms;

            self.run_items(
                &mut summary,
                remux_work,
                |work, progress| {
                    let cancel_token = self.cancel_token.clone();
                    let io_semaphore = Arc::clone(&io_semaphore);
                    let runner = Arc::clone(&self.media_tool_runner);
                    let bitrate = Arc::clone(&bitrate);

                    async move {
                        let options = RemuxOptions {
                            opus_bitrate: &bitrate,
                            complexity,
                            ffmpeg_threads,
                            default_sub_offset_ms,
                        };
                        let on_progress = |pct: f64| progress.report(pct);
                        tokio::select! {
                            biased;
                            _ = cancel_token.cancelled() => Err(ItemFailure::Cancelled),
                            res = execute_remux_job(
                                &work.job,
                                &work.selection,
                                &work.font_info,
                                &options,
                                Some(&on_progress),
                                &io_semaphore,
                                &*runner,
                            ) => res.map_err(ItemFailure::failed),
                        }
                    }
                },
                "Remux",
            )
            .await;
        }

        if !self.config.no_cache {
            cache.save();
        }

        Ok(self.finish(summary).await)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::scan::create_parsed_file;

    fn parsed_file(name: &str) -> ParsedFile {
        let path = Path::new("/anime").join(name);
        ParsedFile {
            stem: path.file_stem().unwrap().to_string_lossy().into_owned(),
            name: name.into(),
            path,
            parsed: None,
        }
    }

    fn check_remux_destinations(
        input: &Path,
        rels: &[&str],
        out_dir: Option<&Path>,
    ) -> Result<(), String> {
        let files: Vec<ParsedFile> = rels
            .iter()
            .map(|rel| create_parsed_file(input.join(rel)))
            .collect();
        validate_destinations(PipelineMode::Remux, &files, &files, input, out_dir)
    }

    #[test]
    fn test_remux_destinations_accept_equal_names_in_different_releases() {
        let tmp = tempfile::tempdir().unwrap();
        let input = tmp.path().join("input");
        let rels = ["Show A/Show - 01.mkv", "Show B/Show - 01.mkv"];
        for out_dir in [None, Some(tmp.path().join("out"))] {
            assert_eq!(
                check_remux_destinations(&input, &rels, out_dir.as_deref()),
                Ok(()),
                "{out_dir:?}"
            );
        }
    }

    #[test]
    fn test_remux_destinations_refuse_landing_inside_the_input() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("a");
        let input = parent.join("in");
        for dir in ["in", "Season 1"] {
            std::fs::create_dir_all(input.join(dir)).unwrap();
        }
        let err = check_remux_destinations(
            &input,
            &["in/Show - 01.mkv", "Season 1/Show - 03.mkv"],
            Some(&parent),
        )
        .unwrap_err();
        assert!(
            err.starts_with("Remux output would land inside the input directory"),
            "{err}"
        );
        assert_eq!(
            check_remux_destinations(&input, &["Season 1/Show - 03.mkv"], Some(&parent)),
            Ok(())
        );
        assert_eq!(
            check_remux_destinations(&input, &["in/Show - 01.mkv", "Show - 02.mkv"], None),
            Ok(())
        );
    }

    /// A re-download whose extension differs only in case would write the same output.
    #[test]
    fn test_destinations_refuse_two_items_writing_one_output() {
        let input = Path::new("/anime");
        let files =
            ["Show - 01.mkv", "Show - 01.MKV"].map(|name| create_parsed_file(input.join(name)));
        for (mode, what) in [
            (PipelineMode::Remux, "write the same remux output"),
            (PipelineMode::Extract, "extract files with the same names"),
        ] {
            let err = validate_destinations(mode, &files, &files, input, None).unwrap_err();
            assert!(
                err.starts_with(&format!("Multiple items would {what}: ")),
                "{err}"
            );
        }
    }

    /// A folder symlinked into the input leads out to the output root, so an output would
    /// replace a source video.
    #[cfg(unix)]
    #[test]
    fn test_remux_destinations_refuse_replacing_a_source_through_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let input = tmp.path().join("input");
        let library = tmp.path().join("library");
        for dir in [&input, &library] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(input.join("Show - 01.mkv"), b"video").unwrap();
        fs::write(library.join("Show - 01.mkv"), b"video").unwrap();
        std::os::unix::fs::symlink(&library, input.join("library")).unwrap();
        let err = check_remux_destinations(
            &input,
            &["Show - 01.mkv", "library/Show - 01.mkv"],
            Some(&library),
        )
        .unwrap_err();
        assert!(
            err.starts_with("Remux output would replace a source video"),
            "{err}"
        );
    }

    #[test]
    fn test_fonts_dir_for() {
        let input_dir = Path::new("/anime");
        let mkv_dir = Path::new("/anime/Season 1");
        let out_dir = Path::new("/output");
        let fonts_override = Path::new("/custom/fonts");

        assert_eq!(
            fonts_dir_for(mkv_dir, input_dir, Some(out_dir), Some(fonts_override)),
            fonts_override
        );
        assert_eq!(
            fonts_dir_for(mkv_dir, input_dir, Some(out_dir), None),
            PathBuf::from("/output/Season 1/fonts")
        );
        assert_eq!(
            fonts_dir_for(mkv_dir, input_dir, None, None),
            PathBuf::from("/anime/Season 1/fonts")
        );
    }

    #[test]
    fn leftover_claim_siblings_come_only_from_directories_with_one_own_leftover() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let two = root.join("Two");
        let specials = root.join("Specials");
        for dir in [&two, &specials] {
            fs::create_dir_all(dir).unwrap();
        }
        let xml = b"<?xml version='1.0'?><Chapters><EditionEntry></EditionEntry></Chapters>";
        for chapters in [
            root.join("chapters.xml"),
            two.join("chapters_a.xml"),
            two.join("chapters_b.xml"),
        ] {
            fs::write(chapters, xml).unwrap();
        }
        let video = |dir: &Path, name: &str| create_parsed_file(dir.join(name));
        let files = [
            video(root, "Show - 01.mkv"),
            video(&two, "Show - 01.mkv"),
            video(&specials, "Show - SP01.mkv"),
        ];
        let unparsed = video(root, "Show - NCOP.mkv");
        assert!(unparsed.parsed.is_none());
        let videos_by_dir = BTreeMap::from([
            (
                root,
                vec![
                    files[0].clone(),
                    video(root, "Show - 02.mkv"),
                    unparsed.clone(),
                ],
            ),
            (
                two.as_path(),
                vec![files[1].clone(), video(&two, "Show - 02.mkv")],
            ),
            (
                specials.as_path(),
                vec![files[2].clone(), video(&specials, "Show - SP02.mkv")],
            ),
        ]);
        let config = PipelineConfig {
            input_dir: root.to_path_buf(),
            ..Default::default()
        };
        let prepared =
            prepare_release_dirs(&videos_by_dir, &config, &CancellationToken::new()).unwrap();

        let siblings = leftover_claim_siblings(&videos_by_dir, &prepared, &files);
        let paths: Vec<&Path> = siblings.iter().map(|file| file.path.as_path()).collect();
        assert_eq!(paths, [root.join("Show - 02.mkv")]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn panicking_worker_settles_its_item_as_error() {
        let (event_sender, mut event_receiver) = create_event_channel(8);
        let pipeline = BatchPipeline::new(
            PipelineConfig::default(),
            Some(event_sender),
            CancellationToken::new(),
        );
        let input_dir = Path::new("/anime");
        let items = vec![
            (BatchItemInfo::new(&parsed_file("one.mkv"), input_dir), true),
            (
                BatchItemInfo::new(&parsed_file("two.mkv"), input_dir),
                false,
            ),
        ];
        let mut summary = PipelineSummary::default();
        pipeline
            .run_items(
                &mut summary,
                items,
                |panics, _| async move {
                    assert!(!panics, "boom");
                    Ok(Vec::new())
                },
                "Remux",
            )
            .await;

        let mut outcomes = Vec::new();
        while let Ok(event) = event_receiver.try_recv() {
            if let JobEvent::ItemComplete {
                id,
                status,
                error,
                duration_sec,
                ..
            } = event
            {
                assert!(duration_sec.is_some());
                outcomes.push((
                    id.to_string(),
                    status,
                    error.is_some_and(|e| e.contains("boom")),
                ));
            }
        }
        outcomes.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            outcomes,
            [
                ("one.mkv".to_string(), ItemOutcome::Error, true),
                ("two.mkv".to_string(), ItemOutcome::Completed, false),
            ]
        );
        assert_eq!((summary.completed, summary.errors), (1, 1));
        assert!(summary.log[0].text.contains("worker panicked"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn planning_failure_errors_pair_each_nested_id_with_its_file_name() {
        let input_dir = Path::new("/anime");
        let (event_sender, mut event_receiver) = create_event_channel(8);
        let pipeline = BatchPipeline::new(
            PipelineConfig {
                input_dir: input_dir.to_path_buf(),
                ..Default::default()
            },
            Some(event_sender),
            CancellationToken::new(),
        );
        let files = ["Season 1/one.mkv", "Season 2/two.mkv"]
            .map(|rel| create_parsed_file(input_dir.join(rel)));
        pipeline
            .settle_planning_failure(&files, 0, "assignment disappeared".into(), Vec::new())
            .await;

        let mut outcomes = Vec::new();
        while let Ok(event) = event_receiver.try_recv() {
            if let JobEvent::ItemComplete {
                id, file, status, ..
            } = event
            {
                outcomes.push((id.to_string(), file, status));
            }
        }
        assert_eq!(
            outcomes,
            [
                (
                    "Season 1/one.mkv".to_string(),
                    "one.mkv".to_string(),
                    ItemOutcome::Error
                ),
                (
                    "Season 2/two.mkv".to_string(),
                    "two.mkv".to_string(),
                    ItemOutcome::Error
                ),
            ]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn planning_failure_sends_the_collected_lines_before_the_abort_line() {
        let (log_sender, mut log_receiver) = create_log_channel(8);
        let pipeline = BatchPipeline::new(
            PipelineConfig {
                input_dir: PathBuf::from("/anime"),
                ..Default::default()
            },
            None,
            CancellationToken::new(),
        )
        .with_log_sender(log_sender);
        let files = [parsed_file("one.mkv"), parsed_file("two.mkv")];
        let collected = vec![
            LogLine::new(LogKind::Skipped, "Skipping 'a.mkv': no episode"),
            LogLine::error("  ERROR: Failed to probe '/anime/b.mkv': bad header"),
            LogLine::error("  ERROR: '/anime/c.mkv': no prepared Release Directory"),
        ];
        let summary = pipeline
            .settle_planning_failure(
                &files,
                1,
                "assignment disappeared".into(),
                collected.clone(),
            )
            .await;

        let mut expected = collected;
        expected.push(LogLine::error(
            "  ERROR: Remux planning failed for 'two.mkv': assignment disappeared",
        ));
        let mut sent = Vec::new();
        while let Ok(line) = log_receiver.try_recv() {
            sent.push(line);
        }
        assert_eq!(sent, expected);
        assert_eq!(summary.log, expected);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn item_events_pair_each_item_id_with_its_file_name() {
        let input_dir = Path::new("/anime");
        let items: Vec<(BatchItemInfo, usize)> = [
            "Season 1/Show - 01.mkv",
            "Season 1/Show - 02.mkv",
            "Season 2/Show - 03.mkv",
        ]
        .into_iter()
        .enumerate()
        .map(|(idx, rel)| {
            let file = create_parsed_file(input_dir.join(rel));
            (BatchItemInfo::new(&file, input_dir), idx)
        })
        .collect();
        // Nested IDs never equal their file names, so a swapped pair misses this map.
        let expected: HashMap<ItemId, String> = items
            .iter()
            .map(|(item, _)| (item.id.clone(), item.file.clone()))
            .collect();

        let (event_sender, mut event_receiver) = create_event_channel(64);
        let pipeline = BatchPipeline::new(
            PipelineConfig::default(),
            Some(event_sender),
            CancellationToken::new(),
        );
        let mut summary = PipelineSummary::default();
        pipeline
            .run_items(
                &mut summary,
                items,
                |idx, progress| async move {
                    progress.report(50.0);
                    match idx {
                        0 => Ok(Vec::new()),
                        1 => Err(ItemFailure::failed("bad")),
                        _ => Err(ItemFailure::Cancelled),
                    }
                },
                "Remux",
            )
            .await;

        let mut seen = Vec::new();
        while let Ok(event) = event_receiver.try_recv() {
            let (kind, id, file) = match event {
                JobEvent::ItemStart { id, file, .. } => ("start", id, file),
                JobEvent::ItemProgress { id, file, .. } => ("progress", id, file),
                JobEvent::ItemComplete {
                    id, file, status, ..
                } => {
                    let kind = match status {
                        ItemOutcome::Completed => "completed",
                        ItemOutcome::Error => "error",
                        ItemOutcome::Cancelled => "cancelled",
                        other => panic!("unexpected outcome {other:?}"),
                    };
                    (kind, id, file)
                }
                other => panic!("unexpected event {other:?}"),
            };
            assert_eq!(expected.get(&id), Some(&file), "{kind} event for '{id}'");
            seen.push((id.to_string(), kind));
        }
        seen.sort();
        let seen: Vec<(&str, &str)> = seen.iter().map(|(id, k)| (id.as_str(), *k)).collect();
        assert_eq!(
            seen,
            [
                ("Season 1/Show - 01.mkv", "completed"),
                ("Season 1/Show - 01.mkv", "progress"),
                ("Season 1/Show - 01.mkv", "start"),
                ("Season 1/Show - 02.mkv", "error"),
                ("Season 1/Show - 02.mkv", "progress"),
                ("Season 1/Show - 02.mkv", "start"),
                ("Season 2/Show - 03.mkv", "cancelled"),
                ("Season 2/Show - 03.mkv", "progress"),
                ("Season 2/Show - 03.mkv", "start"),
            ]
        );
        assert!(summary.log[0].text.contains("failed for 'Show - 02.mkv'"));
    }

    #[test]
    fn cancellation_settles_unplanned_items_and_preserves_prior_outcomes() {
        let files = [
            parsed_file("one.mkv"),
            parsed_file("two.mkv"),
            parsed_file("three.mkv"),
        ];
        let resolved = JobEvent::ItemComplete {
            version: EVENT_VERSION,
            id: ItemId::parse("two.mkv"),
            file: "two.mkv".into(),
            status: ItemOutcome::Skipped,
            reason: Some("No subtitle match".into()),
            error: None,
            duration_sec: None,
        };

        let events = settle_cancelled_planning_items(&files, Path::new("/anime"), vec![resolved]);
        let outcomes: Vec<(&str, ItemOutcome)> = events
            .iter()
            .filter_map(|event| match event {
                JobEvent::ItemComplete { id, status, .. } => Some((id.as_str(), *status)),
                _ => None,
            })
            .collect();
        assert_eq!(
            outcomes,
            [
                ("one.mkv", ItemOutcome::Cancelled),
                ("two.mkv", ItemOutcome::Skipped),
                ("three.mkv", ItemOutcome::Cancelled)
            ]
        );
    }

    #[test]
    fn selection_orders_batch_and_ignores_repeated_selections() {
        let files = vec![
            parsed_file("one.mkv"),
            parsed_file("two.mkv"),
            parsed_file("three.mkv"),
        ];
        let selected = ["three.mkv", "./one.mkv", "three.mkv"].map(String::from);
        let ordered: Vec<String> =
            apply_selected_items(files, Path::new("/anime"), Some(&selected))
                .unwrap()
                .into_iter()
                .map(|file| file.name)
                .collect();
        assert_eq!(ordered, ["three.mkv", "one.mkv"]);
    }
}
