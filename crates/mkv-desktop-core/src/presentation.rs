//! Pure presentation helpers deriving UI texts, tones, progress widths, library entries,
//! controls, and chips from the Desktop Core state.

use crate::actor::{ModeView, Outcome, ScanView};
use crate::control::mode_name;
use crate::queue::Row;
use crate::snapshot::{BatchStatus, ItemStatus, JobSnapshot};
use mkv_core::assets::{MatchedSubtitles, SubtitleMatch};
use mkv_core::domain::lang_label;
use mkv_core::language::canonical;
use mkv_core::manifest::{subtitle_format, AudioSelection, InspectionMetadata, SelectedAudio};
use mkv_core::pipeline::PipelineMode;
use mkv_core::remux::{capped_opus_bitrate, is_flac_audio_codec};
use mkv_core::request::EffectiveSettings;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

pub const DEFAULT_SKIPPED: &str = "Skipped";
pub const DEFAULT_CANCELLED: &str = "Cancelled";
pub const DEFAULT_FAILED: &str = "Failed";
pub const NOT_IN_BATCH: &str = "Not in batch";
pub const CLOSE_FAILED_TITLE: &str = "Could not close safely";

pub fn close_failed_text(error: &str) -> String {
    format!("MKV Anime Batch is still open because process cleanup failed: {error}")
}

/// Measured item duration: `<0.1s`, `4.2s`, `1m 15.4s`.
pub fn format_outcome_duration(seconds: f64) -> String {
    if seconds < 0.1 {
        return "<0.1s".into();
    }
    let rounded = (seconds * 10.0).round() / 10.0;
    if rounded < 60.0 {
        return format!("{rounded:.1}s");
    }
    format!("{}m {:.1}s", (rounded / 60.0) as u64, rounded % 60.0)
}

/// Whole-second elapsed time: `5s`, `1m 15s`.
pub fn format_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Ok,
    Warn,
    Err,
    Mute,
}

pub fn status_tone(status: ItemStatus) -> Tone {
    match status {
        ItemStatus::Processing => Tone::Info,
        ItemStatus::Completed => Tone::Ok,
        ItemStatus::Error => Tone::Err,
        _ => Tone::Mute,
    }
}

pub fn status_label(
    status: ItemStatus,
    progress: Option<f64>,
    elapsed: Option<Duration>,
    duration_sec: Option<f64>,
) -> String {
    match status {
        ItemStatus::Processing => {
            let elapsed = format_elapsed(elapsed.unwrap_or_default());
            match progress {
                Some(progress) => format!("{}% · {elapsed}", progress.clamp(0.0, 100.0).round()),
                None => format!("Processing · {elapsed}"),
            }
        }
        ItemStatus::Completed => match duration_sec {
            Some(duration) => format!("Done in {}", format_outcome_duration(duration)),
            None => "Done".into(),
        },
        ItemStatus::Skipped => DEFAULT_SKIPPED.into(),
        ItemStatus::Cancelled => DEFAULT_CANCELLED.into(),
        ItemStatus::Planned => "Planned".into(),
        ItemStatus::Error => DEFAULT_FAILED.into(),
        ItemStatus::Queued => "Queued".into(),
    }
}

pub fn row_error(status: ItemStatus, error: Option<&str>) -> Option<&str> {
    error
        .filter(|e| !e.is_empty())
        .or((status == ItemStatus::Error).then_some(DEFAULT_FAILED))
}

pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn failed_meta(error: Option<&str>) -> String {
    one_line(&format!(
        "Failed · {}",
        row_error(ItemStatus::Error, error).unwrap_or(DEFAULT_FAILED)
    ))
}

pub fn job_only_meta(
    status: ItemStatus,
    duration_sec: Option<f64>,
    reason: Option<&str>,
    error: Option<&str>,
) -> String {
    let reason = reason.filter(|r| !r.is_empty());
    match status {
        ItemStatus::Completed => match duration_sec {
            Some(duration) => format!("Processed · Done in {}", format_outcome_duration(duration)),
            None => "Processed".into(),
        },
        ItemStatus::Skipped => match reason {
            Some(reason) => one_line(&format!("Skipped · {reason}")),
            None => DEFAULT_SKIPPED.into(),
        },
        ItemStatus::Cancelled => match reason {
            Some(reason) => one_line(&format!("Cancelled · {reason}")),
            None => DEFAULT_CANCELLED.into(),
        },
        ItemStatus::Error => failed_meta(error),
        _ => "Queued".into(),
    }
}

/// Names the substitute when `selected` is not in the `requested` language, else empty.
pub(crate) fn fallback_warning(
    requested: Option<&str>,
    selected: Option<&str>,
    reason: impl FnOnce(&str) -> String,
) -> String {
    match requested.zip(selected) {
        Some((requested, selected)) if canonical(selected) != canonical(requested) => format!(
            "{}. Using {}.",
            reason(lang_label(requested)),
            lang_label(selected)
        ),
        _ => String::new(),
    }
}

/// The track Extract keeps, and a warning when it is not in the preferred language. The actor
/// leaves only the tracks Extract supports, whose best match comes first.
pub(crate) fn extract_text(
    meta: &InspectionMetadata,
    subs: &MatchedSubtitles,
    preferred: Option<&str>,
) -> (String, String) {
    let Some(best) = subs.candidates.first() else {
        return ("None".into(), String::new());
    };
    let warning = fallback_warning(preferred, Some(&best.language), |lang| {
        format!("No {lang} ASS/SSA subtitle")
    });
    (embedded_text(meta, best), warning)
}

pub(crate) fn inspected_meta(
    remux: bool,
    meta: &InspectionMetadata,
    subs: &MatchedSubtitles,
    assigned: bool,
    bitrate: &str,
    preferred_subtitle: Option<&str>,
) -> (String, Tone) {
    let fonts = meta.fonts_count.unwrap_or(0);
    if remux {
        let audio = match &meta.selected_audio {
            AudioSelection::Track(audio) => remux_codec_text(audio, bitrate),
            _ => remux_audio_text(Some(meta), bitrate),
        };
        let source = subtitle_source_text(subs, assigned);
        let tone = if subs.unnumbered && !assigned {
            Tone::Warn
        } else {
            Tone::Mute
        };
        return (format!("{audio} · {source} · {fonts} fonts"), tone);
    }
    match extract_text(meta, subs, preferred_subtitle) {
        (text, warning) if warning.is_empty() => (format!("{text} · {fonts} fonts"), Tone::Mute),
        (text, warning) => (format!("{text} · {warning} · {fonts} fonts"), Tone::Warn),
    }
}

pub(crate) fn language_text(code: &str) -> String {
    let label = lang_label(code);
    if label == code || label == "Undetermined" {
        label.to_owned()
    } else {
        format!("{label} ({code})")
    }
}

fn embedded_text(meta: &InspectionMetadata, found: &SubtitleMatch) -> String {
    let mut tracks = meta.subtitle_tracks.iter();
    let format = tracks
        .find(|track| track.id == found.track_id)
        .map_or("Subtitles", subtitle_format);
    format!("{format} · {}", language_text(&found.language))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    Todo,
    Done,
    Failed,
}

pub fn bucket(status: ItemStatus, selected: bool) -> Option<Bucket> {
    if !selected {
        return None;
    }
    Some(match status {
        ItemStatus::Queued | ItemStatus::Processing | ItemStatus::Cancelled => Bucket::Todo,
        ItemStatus::Completed | ItemStatus::Skipped | ItemStatus::Planned => Bucket::Done,
        ItemStatus::Error => Bucket::Failed,
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filters {
    pub all: usize,
    pub todo: usize,
    pub done: usize,
    pub failed: usize,
}

pub fn filter_counts(rows: &[Row]) -> Filters {
    let mut counts = Filters {
        all: rows.len(),
        ..Filters::default()
    };
    for row in rows {
        match row.bucket {
            Some(Bucket::Todo) => counts.todo += 1,
            Some(Bucket::Done) => counts.done += 1,
            Some(Bucket::Failed) => counts.failed += 1,
            None => {}
        }
    }
    counts
}

/// Path segments for display only (drops empty, `.`, and `..` segments).
pub fn path_segments(path: &str) -> Vec<&str> {
    path.split(['/', '\\'])
        .filter(|segment| !matches!(*segment, "" | "." | ".."))
        .collect()
}

pub fn pretty_path(path: &str) -> String {
    path_segments(path).join(" › ")
}

pub fn inspector_crumbs(id: &str) -> Vec<&str> {
    let mut segments = path_segments(id);
    segments.pop();
    segments
}

pub fn remux_audio_text(meta: Option<&InspectionMetadata>, bitrate: &str) -> String {
    let Some(meta) = meta else {
        return "Unknown".into();
    };
    match &meta.selected_audio {
        AudioSelection::Unknown => "Unknown".into(),
        AudioSelection::NoAudio => "No audio".into(),
        AudioSelection::Track(sel) => format!(
            "{} · {}",
            remux_codec_text(sel, bitrate),
            language_text(&sel.language)
        ),
    }
}

/// What Remux does with the selected audio track, without its language.
fn remux_codec_text(audio: &SelectedAudio, bitrate: &str) -> String {
    if !is_flac_audio_codec(&audio.codec) {
        return format!("{} · passthrough", audio.label);
    }
    let bitrate = bitrate.trim();
    if bitrate.is_empty() {
        return format!("{} → Opus", audio.label);
    }
    let capped = capped_opus_bitrate(bitrate, audio.channels.unwrap_or(0));
    let target = capped.as_deref().unwrap_or(bitrate);
    format!("{} → Opus {target}", audio.label)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Same,
    Ancestor,
}

pub fn candidate_tier(path: &str, release: &str) -> Tier {
    let dir = path.rfind('/').map_or(".", |at| &path[..at]);
    if dir == release {
        Tier::Same
    } else {
        Tier::Ancestor
    }
}

/// One rung of the subtitle precedence ladder.
#[derive(Debug, Clone, PartialEq)]
pub struct Rung {
    pub key: &'static str,
    pub label: &'static str,
    pub detail: String,
    pub chosen: bool,
    pub found: bool,
    pub tag: &'static str,
}

/// Manual, then `SubtitleTier` in order.
const RUNGS: [(&str, &str, &str); 5] = [
    ("manual", "Manual assignment", "Manual subs"),
    ("same", "Same folder", "Same folder subs"),
    ("embedded", "Embedded track", "Embedded subs"),
    ("ancestor", "Parent folder", "Parent folder subs"),
    ("assets", "Assets directory", "Assets dir fallback"),
];

fn rung_of(found: &SubtitleMatch) -> usize {
    found.tier as usize + 1
}

/// Subtitle precedence ladder: manual > same folder > embedded > parent folder > assets dir.
/// A preferred language can choose a lower rung.
pub fn subtitle_ladder(
    subs: &MatchedSubtitles,
    meta: Option<&InspectionMetadata>,
    assignment: Option<&str>,
    assets_dir: &str,
) -> Vec<Rung> {
    let mut details = [const { String::new() }; RUNGS.len()];
    details[0] = assignment.unwrap_or_default().into();
    for found in &subs.candidates {
        details[rung_of(found)] = match meta.filter(|_| found.track_id.is_some()) {
            Some(meta) => embedded_text(meta, found),
            None => found.path.to_string_lossy().into_owned(),
        };
    }
    if subs.unnumbered {
        details[4] = assets_dir.into();
    }
    let winner = match assignment {
        Some(_) => Some(0),
        None => subs.selected().map(rung_of),
    };
    RUNGS
        .iter()
        .zip(details)
        .enumerate()
        .map(|(at, (&(key, label, _), detail))| {
            let chosen = winner == Some(at);
            let found = !detail.is_empty();
            let tag = match (chosen, key) {
                (true, "manual") => "Used",
                (true, _) => "Auto",
                _ if subs.unnumbered && found => "Skipped",
                (_, "assets") if subs.pending && !subs.unnumbered => "Pending",
                _ if !found => "None",
                (_, "assets") => "Fallback",
                _ => "Found",
            };
            Rung {
                key,
                label,
                detail,
                chosen,
                found,
                tag,
            }
        })
        .collect()
}

fn subtitle_source_text(subs: &MatchedSubtitles, assigned: bool) -> String {
    match subs.selected() {
        _ if assigned => RUNGS[0].2.into(),
        _ if subs.unnumbered => "Needs assignment".into(),
        _ if subs.withheld => "Checking assets…".into(),
        None => "No subs".into(),
        Some(best) => format!("{}, {}", RUNGS[rung_of(best)].2, lang_label(&best.language)),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Batch {
    pub status: BatchStatus,
    pub elapsed: Duration,
}

pub fn batch(job: &JobSnapshot, started_at: Instant, now: Instant) -> Option<Batch> {
    job.has_batch().then(|| Batch {
        status: job.status,
        elapsed: now.saturating_duration_since(started_at),
    })
}

pub fn count_text(scan: &ScanView, rows: &[Row], batch: Option<&Batch>) -> String {
    match scan {
        ScanView::Scanning { .. } => return "Scanning…".into(),
        ScanView::Failed { .. } => return "Scan failed".into(),
        ScanView::Idle => {}
    }
    if batch.is_none() {
        if rows.is_empty() {
            return "Ready".into();
        }
        let selected = rows.iter().filter(|row| row.selected).count();
        return format!("{selected} / {} Selected", rows.len());
    }
    let (mut total, mut done, mut skipped, mut cancelled, mut failed) = (0, 0, 0, 0, 0);
    for row in rows.iter().filter(|row| row.participant) {
        total += 1;
        match row.status {
            ItemStatus::Completed | ItemStatus::Planned => done += 1,
            ItemStatus::Skipped => skipped += 1,
            ItemStatus::Cancelled => cancelled += 1,
            ItemStatus::Error => failed += 1,
            _ => {}
        }
    }
    let mut parts = vec![format!("{done} done")];
    for (count, word) in [
        (skipped, "skipped"),
        (cancelled, "cancelled"),
        (failed, "failed"),
    ] {
        if count > 0 {
            parts.push(format!("{count} {word}"));
        }
    }
    let settled = done + skipped + cancelled + failed;
    format!("{settled} of {total} · {}", parts.join(" · "))
}

pub fn batch_clock(batch: Option<&Batch>) -> String {
    match batch {
        None => "Not started".into(),
        Some(batch) => match batch.status {
            BatchStatus::Running => format!("{} elapsed", format_elapsed(batch.elapsed)),
            BatchStatus::Cancelled => "Stopped".into(),
            BatchStatus::Completed => "Finished".into(),
            BatchStatus::Error => "Finished with errors".into(),
        },
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Progress {
    pub done: f64,
    pub skipped: f64,
    pub failed: f64,
    pub live: f64,
}

/// An episode's cell in the bottom bar's strip. `Off` episodes are not counted in the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripCell {
    Off,
    Queued,
    Live,
    Done,
    Skipped,
    Failed,
}

pub(crate) fn strip_cell(status: ItemStatus, counted: bool) -> StripCell {
    if !counted {
        return StripCell::Off;
    }
    match status {
        ItemStatus::Queued => StripCell::Queued,
        ItemStatus::Processing => StripCell::Live,
        ItemStatus::Completed | ItemStatus::Planned => StripCell::Done,
        ItemStatus::Skipped | ItemStatus::Cancelled => StripCell::Skipped,
        ItemStatus::Error => StripCell::Failed,
    }
}

pub fn progress_segments(rows: &[Row]) -> Progress {
    let mut parts = Progress::default();
    let mut total = 0usize;
    for row in rows.iter().filter(|row| row.cell != StripCell::Off) {
        total += 1;
        match row.cell {
            StripCell::Done => parts.done += 1.0,
            StripCell::Skipped => parts.skipped += 1.0,
            StripCell::Failed => parts.failed += 1.0,
            StripCell::Live => {
                parts.live += row.progress.map_or(0.05, |p| p.clamp(0.0, 100.0) / 100.0);
            }
            StripCell::Queued | StripCell::Off => {}
        }
    }
    let total = total.max(1) as f64;
    for part in [
        &mut parts.done,
        &mut parts.skipped,
        &mut parts.failed,
        &mut parts.live,
    ] {
        *part = (*part / total * 100.0).min(100.0);
    }
    parts
}

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryEntry {
    pub release: Option<String>,
    pub label: String,
    pub count: usize,
    pub group_label: String,
}

pub fn library(directory: Option<&str>, rows: &[Row]) -> Vec<LibraryEntry> {
    let Some(dir) = directory.filter(|dir| !dir.is_empty()) else {
        return Vec::new();
    };
    let shown_dir = pretty_path(dir);
    let group_label = |release: &str| {
        [pretty_path(release), shown_dir.clone()]
            .into_iter()
            .find(|label| !label.is_empty())
            .unwrap_or_else(|| "Episodes".into())
    };
    let mut entries = vec![LibraryEntry {
        release: None,
        label: path_segments(dir).last().unwrap_or(&dir).to_string(),
        count: rows.len(),
        group_label: group_label("."),
    }];
    let mut at = HashMap::new();
    for row in rows {
        let release = if row.release.is_empty() {
            "."
        } else {
            row.release.as_str()
        };
        if release == "." {
            continue;
        }
        let index = *at.entry(release).or_insert_with(|| {
            entries.push(LibraryEntry {
                release: Some(release.to_string()),
                label: pretty_path(release),
                count: 0,
                group_label: group_label(release),
            });
            entries.len() - 1
        });
        entries[index].count += 1;
    }
    entries
}

pub fn list_crumbs(directory: Option<&str>) -> Vec<String> {
    path_segments(directory.unwrap_or_default())
        .into_iter()
        .map(str::to_string)
        .collect()
}

pub fn list_title(directory: Option<&str>) -> String {
    path_segments(directory.unwrap_or_default())
        .last()
        .map_or_else(String::new, |name| name.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmptyList {
    pub title: &'static str,
    pub description: &'static str,
}

/// `scanned_as` is the path text whose scan produced the queue. It can differ from the canonical
/// `directory` (a symlink, a mapped drive) and only decides what stays on screen.
pub fn scan_covers_queue(
    directory: Option<&str>,
    scanned_as: Option<&str>,
    scan: &ScanView,
    rows: &[Row],
) -> bool {
    match scan {
        ScanView::Idle => false,
        // A rescan of the folder on screen (every Run forces one) keeps its rows.
        ScanView::Scanning { directory: scanned } => {
            let rescan = [directory, scanned_as]
                .into_iter()
                .flatten()
                .any(|known| Path::new(known) == Path::new(scanned));
            rows.is_empty() || !rescan
        }
        ScanView::Failed { .. } => true,
    }
}

pub fn empty_list(directory: Option<&str>, scan: &ScanView, rows: &[Row]) -> Option<EmptyList> {
    if !rows.is_empty() || *scan != ScanView::Idle {
        return None;
    }
    Some(if directory.is_some_and(|dir| !dir.is_empty()) {
        EmptyList {
            title: "No MKV files found",
            description:
                "This folder holds no MKV episodes. Open another release folder to continue.",
        }
    } else {
        EmptyList {
            title: "No episodes yet",
            description: "Open a release folder to scan its MKV episodes into this batch.",
        }
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Hold {
    pub owner: Option<PipelineMode>,
    pub stopping: bool,
    pub busy: bool,
    pub language_saving: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PillTone {
    #[default]
    Idle,
    Running,
    Success,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusPill {
    pub tone: PillTone,
    pub label: &'static str,
}

impl StatusPill {
    const IDLE: Self = Self {
        tone: PillTone::Idle,
        label: "Idle",
    };

    const fn new(tone: PillTone, label: &'static str) -> Self {
        Self { tone, label }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Controls {
    pub run_label: String,
    pub run_disabled: bool,
    pub owns: bool,
    pub stop_label: &'static str,
    pub stop_disabled: bool,
    pub selection_locked: bool,
    pub status: StatusPill,
}

pub fn controls(mode: PipelineMode, view: &ModeView, hold: &Hold) -> Controls {
    let name = mode_name(mode);
    let scanning = matches!(view.scan, ScanView::Scanning { .. });
    let has_items = view.total_count > 0;
    let unticked = has_items && view.selected_count == 0;
    let verb = if view.draft.dry_run { "Plan" } else { "Run" };
    let owns = hold.owner == Some(mode);
    let status = match (owns, view.outcome) {
        (true, _) if hold.stopping => StatusPill::new(PillTone::Running, "Stopping"),
        (true, _) => StatusPill::new(PillTone::Running, "Running"),
        (false, Some(Outcome::Done)) => StatusPill::new(PillTone::Success, "Done"),
        (false, Some(Outcome::Cancelled)) => StatusPill::new(PillTone::Cancelled, "Cancelled"),
        (false, Some(Outcome::Failed)) => StatusPill::new(PillTone::Error, "Failed"),
        (false, None) => StatusPill::IDLE,
    };
    Controls {
        run_label: if has_items && view.scan == ScanView::Idle {
            format!("{verb} {name} · {}", view.selected_count)
        } else {
            format!("{verb} {name}")
        },
        run_disabled: hold.busy || hold.language_saving || view.scan != ScanView::Idle || unticked,
        owns,
        stop_label: if owns && hold.stopping {
            "Stopping…"
        } else {
            "Stop"
        },
        stop_disabled: !owns || hold.stopping,
        selection_locked: hold.busy || scanning,
        status,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chips {
    pub workers: String,
    pub io_jobs: String,
    pub workers_hint: String,
    pub io_jobs_hint: String,
}

pub fn chips(busy: bool, batch: Option<&EffectiveSettings>, defaults: &EffectiveSettings) -> Chips {
    let shown = if busy { batch } else { Some(defaults) };
    let chip = |idle: &str, count: Option<usize>, noun: &str| match (busy, count) {
        (true, Some(n)) => format!("{n} {noun} Active"),
        (true, None) => format!("{noun} Active"),
        (false, Some(n)) => format!("{idle} ({n} {noun})"),
        (false, None) => idle.into(),
    };
    Chips {
        workers: chip("Standby", shown.map(|s| s.workers), "Workers"),
        io_jobs: chip("Idle", shown.map(|s| s.io_jobs), "IO Jobs"),
        workers_hint: format!("auto ({})", defaults.workers),
        io_jobs_hint: format!("auto ({})", defaults.io_jobs),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actor::ViewState;

    fn row(id: &str, status: ItemStatus, participant: bool, selected: bool) -> Row {
        Row {
            participant,
            status,
            selected,
            bucket: bucket(status, selected),
            cell: strip_cell(status, participant),
            ..Row::test(id)
        }
    }

    #[test]
    fn test_subtitle_ladder_precedence_and_source_text() {
        use mkv_core::assets::SubIndex;

        let index = SubIndex::from_candidates(["Season 1/Show - 01.ass", "Show - 01.ass"]);
        let assets = SubIndex::from_candidates(["/assets/Show - 01.eng.ass"]);
        let matched = |preferred| {
            index.match_episode("Show - 01.mkv", "Season 1", &[], Some(&assets), preferred)
        };

        // Manual beats everything.
        let subs = matched(None);
        let ladder = subtitle_ladder(&subs, None, Some("/custom.ass"), "/assets");
        assert_eq!(subtitle_source_text(&subs, true), "Manual subs");
        assert_eq!((ladder[0].chosen, ladder[0].tag), (true, "Used"));
        assert_eq!(ladder[1].tag, "Found");
        assert_eq!(ladder[3].tag, "Found");

        // Same-folder wins by default, but a preferred language can choose a lower rung.
        let ladder = subtitle_ladder(&subs, None, None, "/assets");
        assert!(subtitle_source_text(&subs, false).starts_with("Same folder subs"));
        assert_eq!((ladder[1].chosen, ladder[1].tag), (true, "Auto"));
        assert_eq!(ladder[4].tag, "Fallback");

        let subs = matched(Some("eng"));
        assert_eq!(
            subtitle_source_text(&subs, false),
            "Assets dir fallback, English"
        );
        let ladder = subtitle_ladder(&subs, None, None, "/assets");
        assert!(ladder[4].chosen);
        assert_eq!(ladder[4].detail, "/assets/Show - 01.eng.ass");
        assert_eq!(subtitle_source_text(&Default::default(), false), "No subs");
    }

    #[test]
    fn test_counts_progress_and_library_group_releases() {
        let mut r1 = row("Season 1/ep1.mkv", ItemStatus::Completed, true, true);
        r1.release = "Season 1".into();
        let mut r2 = row("Season 1/ep2.mkv", ItemStatus::Processing, true, true);
        r2.release = "Season 1".into();
        r2.progress = Some(50.0);
        let mut r3 = row("ep0.mkv", ItemStatus::Error, true, true);
        r3.release = ".".into();
        let rows = [r1, r2, r3];

        let active = Batch {
            status: BatchStatus::Running,
            elapsed: Duration::from_secs(75),
        };
        assert_eq!(
            count_text(&ScanView::Idle, &rows, Some(&active)),
            "2 of 3 · 1 done · 1 failed"
        );
        assert_eq!(batch_clock(Some(&active)), "1m 15s elapsed");

        let segs = progress_segments(&rows);
        assert!((segs.done - 100.0 / 3.0).abs() < 0.01);
        assert!((segs.live - 50.0 / 3.0).abs() < 0.01);
        assert!((segs.failed - 100.0 / 3.0).abs() < 0.01);
        // A dry run ends on planned episodes, which fill the strip too.
        assert_eq!(strip_cell(ItemStatus::Planned, true), StripCell::Done);
        assert_eq!(strip_cell(ItemStatus::Skipped, true), StripCell::Skipped);
        assert_eq!(strip_cell(ItemStatus::Cancelled, true), StripCell::Skipped);

        let lib = library(Some("/media/Show"), &rows);
        assert_eq!(lib.len(), 2);
        assert_eq!((lib[0].label.as_str(), lib[0].count), ("Show", 3));
        assert_eq!((lib[1].label.as_str(), lib[1].count), ("Season 1", 2));
    }

    #[test]
    fn test_scan_covers_queue() {
        let rows = [row("ep1.mkv", ItemStatus::Queued, false, true)];
        let rescan = ScanView::Scanning {
            directory: "/anime".into(),
        };
        let trailing_slash = ScanView::Scanning {
            directory: "/anime/".into(),
        };
        let symlink = ScanView::Scanning {
            directory: "/anime-link".into(),
        };
        let other = ScanView::Scanning {
            directory: "/other".into(),
        };
        let failed = ScanView::Failed {
            directory: "/anime".into(),
        };

        assert!(!scan_covers_queue(
            Some("/anime"),
            None,
            &ScanView::Idle,
            &rows
        ));
        assert!(!scan_covers_queue(Some("/anime"), None, &rescan, &rows));
        assert!(!scan_covers_queue(
            Some("/anime"),
            None,
            &trailing_slash,
            &rows
        ));
        assert!(!scan_covers_queue(
            Some("/media/Season 1"),
            Some("/anime-link"),
            &symlink,
            &rows
        ));
        assert!(scan_covers_queue(Some("/anime"), None, &rescan, &[]));
        assert!(scan_covers_queue(Some("/anime"), None, &other, &rows));
        assert!(scan_covers_queue(Some("/anime"), None, &failed, &rows));
    }

    #[test]
    fn test_controls_and_chips_reflect_batch_hold() {
        let defaults = EffectiveSettings {
            workers: 4,
            io_jobs: 2,
            ffmpeg_threads: 0,
            bitrate: "192k".into(),
            complexity: 5,
        };
        let mut view = ViewState::new(defaults.clone()).remux;
        view.total_count = 3;
        view.selected_count = 2;

        let idle = controls(PipelineMode::Remux, &view, &Hold::default());
        assert_eq!(idle.run_label, "Run remux · 2");
        assert!(!idle.run_disabled);
        assert_eq!(idle.status, StatusPill::IDLE);

        let busy_other = Hold {
            owner: Some(PipelineMode::Extract),
            stopping: false,
            busy: true,
            ..Hold::default()
        };
        let locked = controls(PipelineMode::Remux, &view, &busy_other);
        assert!(locked.run_disabled && locked.selection_locked);

        let c = chips(true, None, &defaults);
        assert_eq!(c.workers, "Workers Active");
        assert_eq!(c.workers_hint, "auto (4)");
    }
}
