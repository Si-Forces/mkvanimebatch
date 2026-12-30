//! The Batch Request, its validation and resolution into a `PipelineConfig`, and Track
//! Assignments.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cpu::{cpu_count, default_workers_for, transcode_governor_threads};
use crate::item_id::ItemId;
use crate::language::LanguagePreferences;
use crate::pipeline::{PipelineConfig, PipelineMode};
use crate::preset::{require_preset, PresetProfile};
use crate::scan::input_dir_error;

/// Accepted explicit `workers` values.
pub const WORKERS_RANGE: RangeInclusive<usize> = 1..=64;
/// Accepted explicit `io_jobs` values; `0` resolves to the worker count.
pub const IO_JOBS_RANGE: RangeInclusive<usize> = 0..=64;
/// Accepted explicit `ffmpeg_threads` values.
pub const FFMPEG_THREADS_RANGE: RangeInclusive<usize> = 1..=32;
/// Accepted explicit Opus `complexity` values.
pub const COMPLEXITY_RANGE: RangeInclusive<u32> = 0..=10;
/// The `io_jobs` value a request that leaves it unset resolves to.
pub const DEFAULT_IO_JOBS: usize = 2;
/// The Preset Profile whose bitrate and complexity apply when a request sets neither a preset
/// nor those values.
pub const DEFAULT_PRESET_ID: &str = "balanced";
/// Extensions of the standalone subtitle files a [`TrackAssignment`] can attach. Media containers
/// are left out even when they hold a subtitle track: muxing one adds its other tracks too.
pub const ASSIGNABLE_SUBTITLE_EXTS: [&str; 7] = ["ass", "ssa", "srt", "vtt", "sub", "idx", "sup"];

/// The kind of track a [`TrackAssignment`] attaches. Only subtitles are supported; the enum keeps
/// the `track_type` wire field typed, so any value other than `"subtitle"` fails deserialization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssignmentKind {
    #[default]
    Subtitle,
}

/// A Track Assignment: a human-chosen subtitle file for one target video.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackAssignment {
    /// Target video path relative to `input_dir` (e.g. "Season 1/Ep01.mkv"), compared as an
    /// Item ID.
    pub target_video: String,
    /// Path to the subtitle file; a relative one is resolved by `resolve_asset_path`.
    pub asset_path: PathBuf,
    /// Track kind; defaults to subtitle when absent.
    #[serde(default)]
    pub track_type: AssignmentKind,
    /// ISO 639-2 or BCP-47 language tag (e.g. "ind", "en-GB").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Track title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Time shift in milliseconds; replaces the request's `default_sub_offset_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_ms: Option<i64>,
}

/// Returns true if a path string begins with a Windows drive prefix (e.g. `C:` or `D:\`).
fn is_drive_prefix(s: &str) -> bool {
    s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic()
}

/// True when a forward-slash-normalized path stays inside the directory it is joined to:
/// no root, no drive prefix, no `..` component.
fn is_contained_relative_path(norm: &str) -> bool {
    let path = Path::new(norm);
    !path.has_root()
        && !is_drive_prefix(norm)
        && !path.components().any(|c| matches!(c, Component::ParentDir))
}

/// True when a raw relative spelling names no file inside the directory it is joined to: empty
/// or all whitespace, nothing but `.` segments, or a root, drive prefix or `..` component.
/// Whitespace is part of a name, so only an empty or all-whitespace spelling is blank.
/// Containment reads the backslash-folded raw spelling, since `ItemId::parse` reshapes a leading
/// root or drive.
fn names_no_contained_path(raw: &str) -> bool {
    let folded = raw.replace('\\', "/");
    folded.trim().is_empty()
        || ItemId::parse(raw).as_str().is_empty()
        || !is_contained_relative_path(&folded)
}

/// Resolves `path` to an absolute path one component at a time, as creating it would walk it:
/// after each name the path so far is canonicalized when it exists, so a `..` after a symlink
/// pops the symlink's target, not its spelling (on Unix; Windows collapses `..` lexically, as
/// Win32 does). A missing name is appended as spelled.
pub(crate) fn resolve_path(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    // An existing path takes one call (one round trip on a network share).
    if let Ok(canonical) = abs.canonicalize() {
        return canonical;
    }
    let mut resolved = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Prefix(_) => resolved.push(component),
            Component::RootDir | Component::Normal(_) => {
                resolved.push(component);
                if let Ok(canonical) = resolved.canonicalize() {
                    resolved = canonical;
                }
            }
        }
    }
    resolved
}

/// Whether `path` is `root` or lies beneath it.
fn is_at_or_under(path: &Path, root: &Path) -> bool {
    resolve_path(path).starts_with(resolve_path(root))
}

fn is_assignable_subtitle(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ASSIGNABLE_SUBTITLE_EXTS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

fn has_mkv_extension(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("mkv"))
}

/// A positive integer with an optional `k`/`K` or `M` suffix, as ffmpeg's `-b:a` reads it.
/// Lowercase `m` is rejected: ffmpeg treats it as milli, so `1m` would silently encode at the
/// encoder's floor instead of failing.
pub fn is_valid_bitrate(raw: &str) -> bool {
    bitrate_bps(raw).is_some_and(|bps| bps > 0)
}

/// `raw` in bits per second, as ffmpeg's `-b:a` reads it (`k`/`K` is 1000, `M` a million);
/// `None` when it is not plain digits with one of those suffixes, or overflows.
pub fn bitrate_bps(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let (digits, scale) = match trimmed.strip_suffix(['k', 'K']) {
        Some(digits) => (digits, 1_000),
        None => trimmed
            .strip_suffix('M')
            .map_or((trimmed, 1), |digits| (digits, 1_000_000)),
    };
    // `u64::from_str` would take a leading `+`.
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()?.checked_mul(scale)
}

/// Converts a subtitle offset in seconds to the whole milliseconds `default_sub_offset_ms`
/// takes, rounding half away from zero. `None` when `seconds` is not finite or its
/// milliseconds do not fit `i64`.
pub fn seconds_to_ms(seconds: f64) -> Option<i64> {
    let ms = (seconds * 1000.0).round();
    // `as` saturates silently, so check the range first; 2^63 itself does not fit.
    (ms >= i64::MIN as f64 && ms < i64::MAX as f64).then_some(ms as i64)
}

/// Words a range for a validation error, e.g. `between 1 and 64`.
fn between<T: Display>(range: &RangeInclusive<T>) -> String {
    format!("between {} and {}", range.start(), range.end())
}

/// Maps each selection to the index its [`ItemId`] has in `index_by_id`, in selection order
/// with repeats dropped. Fails naming every selection that matches no discovered item.
pub(crate) fn resolve_selected_items(
    index_by_id: &HashMap<ItemId, usize>,
    selected: &[String],
) -> Result<Vec<usize>, String> {
    let mut seen = HashSet::with_capacity(selected.len());
    let mut ordered = Vec::with_capacity(selected.len());
    let mut unmatched = Vec::new();
    for item in selected {
        match index_by_id.get(&ItemId::parse(item)) {
            Some(&idx) => {
                if seen.insert(idx) {
                    ordered.push(idx);
                }
            }
            None => unmatched.push(item.as_str()),
        }
    }
    if unmatched.is_empty() {
        Ok(ordered)
    } else {
        Err(format!(
            "Selected items not found among discovered MKV files: {}",
            unmatched.join(", ")
        ))
    }
}

impl TrackAssignment {
    /// The [`ItemId`] of the video this assignment targets.
    pub(crate) fn target_id(&self) -> ItemId {
        ItemId::parse(&self.target_video)
    }

    /// True if the asset path is relative: no root and no drive prefix.
    fn is_relative_asset(&self) -> bool {
        let s = self.asset_path.to_string_lossy().replace('\\', "/");
        !is_drive_prefix(&s) && !Path::new(&s).has_root()
    }

    /// Resolves a relative asset path against `input_dir`, then `assets_dir`, falling back
    /// to the `input_dir` candidate when neither exists; absolute paths are returned as-is.
    pub fn resolve_asset_path(&self, input_dir: &Path, assets_dir: Option<&Path>) -> PathBuf {
        if !self.is_relative_asset() {
            return self.asset_path.clone();
        }
        let clean_asset = PathBuf::from(self.asset_path.to_string_lossy().replace('\\', "/"));
        let from_input = input_dir.join(&clean_asset);
        if from_input.is_file() {
            return from_input;
        }
        assets_dir
            .map(|assets| assets.join(&clean_asset))
            .filter(|from_assets| from_assets.is_file())
            .unwrap_or(from_input)
    }
}

/// The serializable specification of one Batch Pipeline run, sent across the Engine Bridge or
/// built from CLI arguments. [`BatchRequest::resolve`] turns it into a `PipelineConfig`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BatchRequest {
    /// Pipeline execution mode (Extract or Remux)
    pub mode: PipelineMode,
    /// Track languages for the whole batch. The CLI keeps the Automatic defaults.
    #[serde(default)]
    pub languages: LanguagePreferences,
    /// Root directory containing MKV media files
    pub input_dir: PathBuf,
    /// Optional output directory for remuxed / extracted outputs
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_dir: Option<PathBuf>,
    /// Optional directory containing external fonts
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fonts_dir: Option<PathBuf>,
    /// Optional fallback directory for external assets
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_dir: Option<PathBuf>,
    /// Preset profile identifier (e.g. "balanced", "fast", "hifi", "custom")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Audio transcode bitrate override (e.g. "192k")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<String>,
    /// Opus encoder complexity override (0-10)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complexity: Option<u32>,
    /// Concurrency worker count override
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<usize>,
    /// Concurrency I/O jobs override
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_jobs: Option<usize>,
    /// Per-job FFmpeg `-threads` override. It precedes `-i`, so it caps the FLAC decoder's threads;
    /// libopus is single-threaded (ADR-0013).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffmpeg_threads: Option<usize>,
    /// Global subtitle sync offset in whole milliseconds. `None` and `Some(0)` both mean no
    /// global shift; a Track Assignment's `offset_ms` replaces it (ADR-0012).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_sub_offset_ms: Option<i64>,
    /// Whether to perform a dry run (plan without writing files)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    /// Whether to bypass the persistent inspection cache
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_cache: Option<bool>,
    /// Track Assignments
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignments: Option<Vec<TrackAssignment>>,
    /// Selected Items: relative video paths, compared as Item IDs, that restrict and order the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_items: Option<Vec<String>>,
}

/// The Effective Settings of a Batch Pipeline: the concurrency and audio transcoding values it
/// runs with, after explicit request values are layered over the Preset Profile and the
/// hardware-derived defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveSettings {
    pub workers: usize,
    /// The effective limit: `BatchRequest::resolve` expands an explicit `0` to `workers`, so a
    /// resolved config never holds `0`.
    pub io_jobs: usize,
    pub ffmpeg_threads: usize,
    pub bitrate: String,
    pub complexity: u32,
}

impl EffectiveSettings {
    /// The Effective Settings of a request that leaves every setting unset, on this machine.
    pub fn defaults() -> Self {
        Self::defaults_with_cores(cpu_count())
    }

    /// [`Self::defaults`] for `cores` CPUs, through the same layering as a resolved
    /// request.
    fn defaults_with_cores(cores: usize) -> Self {
        let request = BatchRequest::default();
        let preset = request
            .preset_profile()
            .expect("the default preset is built in");
        request.layer_effective_settings(preset, cores)
    }
}

impl BatchRequest {
    /// Validates the request, then converts it into the `PipelineConfig` a `BatchPipeline` runs:
    /// explicit values layered over the Preset Profile and the hardware-derived defaults, the
    /// Effective Settings. The first failure wins.
    ///
    /// This is the only production path from a request to a config. It is synchronous so a
    /// caller can reject a bad request before it reserves a job slot or starts any task.
    pub fn resolve(self) -> Result<PipelineConfig, String> {
        self.resolve_with_cores(cpu_count())
    }

    /// [`Self::resolve`] on a machine with `cores` CPUs, so tests can fix the
    /// hardware-derived defaults.
    fn resolve_with_cores(self, cores: usize) -> Result<PipelineConfig, String> {
        let preset = self.validate()?;
        let EffectiveSettings {
            workers,
            io_jobs,
            ffmpeg_threads,
            bitrate,
            complexity,
        } = self.layer_effective_settings(preset, cores);

        Ok(PipelineConfig {
            mode: self.mode,
            languages: self.languages,
            input_dir: self.input_dir,
            out_dir: self.out_dir,
            fonts_dir: self.fonts_dir,
            assets_dir: self.assets_dir,
            bitrate,
            complexity,
            workers,
            io_jobs,
            ffmpeg_threads,
            default_sub_offset_ms: self.default_sub_offset_ms.unwrap_or_default(),
            dry_run: self.dry_run.unwrap_or_default(),
            no_cache: self.no_cache.unwrap_or_default(),
            cache: None,
            track_assignments: self.assignments,
            selected_items: self.selected_items,
        })
    }

    /// The Preset Profile the request names, else the `DEFAULT_PRESET_ID` one.
    fn preset_profile(&self) -> Result<PresetProfile, String> {
        let id = self.preset.as_deref().unwrap_or(DEFAULT_PRESET_ID);
        require_preset(id)
    }

    /// Layers the explicit settings over `preset` and the defaults for a machine with `cores`
    /// CPUs. Together with `preset_profile`, which picks the default preset, it holds
    /// every default rule. Ranges are checked by `validate`, not here.
    fn layer_effective_settings(&self, preset: PresetProfile, cores: usize) -> EffectiveSettings {
        let workers = self.workers.unwrap_or_else(|| default_workers_for(cores));
        let io_jobs = match self.io_jobs {
            None => DEFAULT_IO_JOBS,
            Some(0) => workers,
            Some(io_jobs) => io_jobs,
        };
        EffectiveSettings {
            workers,
            io_jobs,
            ffmpeg_threads: self
                .ffmpeg_threads
                .unwrap_or_else(|| transcode_governor_threads(cores, workers)),
            bitrate: self
                .bitrate
                .as_deref()
                .map_or(preset.bitrate, |b| b.trim().to_owned()),
            complexity: self.complexity.unwrap_or(preset.complexity),
        }
    }

    fn require_input_video(&self, id: &ItemId, label: &str) -> Result<(), String> {
        let path = self.input_dir.join(id.as_str());
        if path.is_file() {
            return Ok(());
        }

        // A folder the user cannot open hides its videos from is_file(); name the folder instead.
        if let Err(err) = std::fs::read_dir(&self.input_dir) {
            return Err(input_dir_error(&self.input_dir, err));
        }
        Err(format!("{label} does not exist: '{}'", path.display()))
    }

    /// Checks the directories, numeric ranges, bitrate format, preset, track assignments and
    /// selected items, in that order, and returns the Preset Profile it checked.
    fn validate(&self) -> Result<PresetProfile, String> {
        if !self.input_dir.is_dir() {
            return Err(format!(
                "Input directory does not exist or is not a directory: '{}'",
                self.input_dir.display()
            ));
        }

        if let Some(d) = &self.out_dir {
            if d.is_file() {
                return Err(format!(
                    "Output directory path points to an existing file: '{}'",
                    d.display()
                ));
            }
            if self.mode == PipelineMode::Remux && is_at_or_under(d, &self.input_dir) {
                return Err(format!(
                    "Output directory must be outside the input directory in remux mode: '{}' is within '{}'",
                    d.display(),
                    self.input_dir.display()
                ));
            }
        }

        if let Some(d) = &self.fonts_dir {
            if !d.is_dir() {
                return Err(format!(
                    "Fonts directory does not exist or is not a directory: '{}'",
                    d.display()
                ));
            }
        }

        if let Some(d) = &self.assets_dir {
            if !d.is_dir() {
                return Err(format!(
                    "Assets directory does not exist or is not a directory: '{}'",
                    d.display()
                ));
            }
        }

        if let Some(w) = self.workers {
            if !WORKERS_RANGE.contains(&w) {
                return Err(format!(
                    "Worker thread count must be {}",
                    between(&WORKERS_RANGE)
                ));
            }
        }

        if let Some(io) = self.io_jobs {
            if !IO_JOBS_RANGE.contains(&io) {
                return Err(format!("I/O job count must be {}", between(&IO_JOBS_RANGE)));
            }
        }

        if let Some(t) = self.ffmpeg_threads {
            if !FFMPEG_THREADS_RANGE.contains(&t) {
                return Err(format!(
                    "FFmpeg thread count must be {}",
                    between(&FFMPEG_THREADS_RANGE)
                ));
            }
        }

        if let Some(b) = self.bitrate.as_deref().filter(|b| !is_valid_bitrate(b)) {
            return Err(format!(
                "Invalid bitrate format: '{b}'. Must be a positive integer with an optional k/K/M suffix, like 128k or 192k."
            ));
        }

        if let Some(c) = self.complexity {
            if !COMPLEXITY_RANGE.contains(&c) {
                return Err(format!(
                    "Encoder complexity must be {}, got {c}",
                    between(&COMPLEXITY_RANGE)
                ));
            }
        }

        let preset = self.preset_profile()?;

        if let Some(assignments) = &self.assignments {
            let mut seen_videos: HashSet<ItemId> = HashSet::new();

            for assignment in assignments {
                let target_id = assignment.target_id();
                if names_no_contained_path(&assignment.target_video) {
                    return Err(format!(
                        "Invalid relative target video path: '{}'",
                        assignment.target_video
                    ));
                }

                if !has_mkv_extension(target_id.as_str()) {
                    return Err(format!(
                        "Assigned target video is not an MKV file: '{target_id}'"
                    ));
                }

                if !seen_videos.insert(target_id.clone()) {
                    return Err(format!(
                        "Multiple track assignments for target video '{target_id}' are not supported; multi-track muxing is deferred"
                    ));
                }

                self.require_input_video(&target_id, "Assigned target video file")?;

                // Fail-fast preflight per ADR-0008: the assigned asset must be a subtitle file
                // that exists on disk.
                let asset =
                    assignment.resolve_asset_path(&self.input_dir, self.assets_dir.as_deref());
                if !asset.is_file() {
                    return Err(format!(
                        "Assigned asset file does not exist: '{}'",
                        asset.display()
                    ));
                }
                if !is_assignable_subtitle(&asset) {
                    return Err(format!(
                        "Assigned asset for '{target_id}' is not a supported subtitle file: '{}' (expected .{})",
                        asset.display(),
                        ASSIGNABLE_SUBTITLE_EXTS.join(", .")
                    ));
                }
            }
        }

        if let Some(items) = &self.selected_items {
            if items.is_empty() {
                return Err("selected_items cannot be empty when specified".into());
            }

            let mut seen_items: HashSet<ItemId> = HashSet::new();
            for item in items {
                if names_no_contained_path(item) {
                    return Err(format!("Invalid relative path in selected_items: '{item}'"));
                }

                let item_id = ItemId::parse(item);
                if !seen_items.insert(item_id.clone()) {
                    return Err(format!("Duplicate entry in selected_items: '{item_id}'"));
                }
                if !has_mkv_extension(item_id.as_str()) {
                    return Err(format!("Selected item is not an MKV file: '{item_id}'"));
                }
                self.require_input_video(&item_id, "Selected item")?;
            }

            if let Some(assignments) = &self.assignments {
                for assignment in assignments {
                    let target_id = assignment.target_id();
                    if !seen_items.contains(&target_id) {
                        return Err(format!(
                            "Track assignment targets video '{target_id}' which is not in selected_items"
                        ));
                    }
                }
            }
        }

        Ok(preset)
    }
}

/// Parses track assignments from JSON: a `Vec<TrackAssignment>` array, an object whose
/// `assignments` key holds such an array or a map, or a legacy flat
/// `{ "video.mkv": "sub.ass" }` map of subtitle assignments.
pub fn parse_assignments_json(json_str: &str) -> Result<Vec<TrackAssignment>, String> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let value: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("Invalid assignments JSON: {e}"))?;

    match value {
        Value::Array(_) => assignment_array(value),
        Value::Object(obj) => match obj.get("assignments") {
            Some(Value::Object(inner)) => legacy_assignment_map(inner),
            Some(inner @ Value::Array(_)) => assignment_array(inner.clone()),
            _ => legacy_assignment_map(&obj),
        },
        _ => Err("Unrecognized assignments JSON schema".into()),
    }
}

/// Deserializes a `Vec<TrackAssignment>` array, reporting serde's reason on failure.
fn assignment_array(value: Value) -> Result<Vec<TrackAssignment>, String> {
    serde_json::from_value(value).map_err(|e| format!("Invalid track assignment: {e}"))
}

/// Parses a flat legacy map (`{ "video.mkv": "sub.ass" }`) into subtitle assignments.
fn legacy_assignment_map(
    map: &serde_json::Map<String, Value>,
) -> Result<Vec<TrackAssignment>, String> {
    map.iter()
        .map(|(target_video, asset)| match asset {
            Value::String(asset_path) => Ok(TrackAssignment {
                target_video: target_video.clone(),
                asset_path: PathBuf::from(asset_path),
                track_type: AssignmentKind::Subtitle,
                language: None,
                title: None,
                offset_ms: None,
            }),
            other => Err(format!(
                "Expected string asset path for '{target_video}', got {other}"
            )),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::lookup_preset;
    use tempfile::tempdir;

    fn minimal_request(dir: &Path) -> BatchRequest {
        BatchRequest {
            input_dir: dir.to_path_buf(),
            ..Default::default()
        }
    }

    fn subtitle(target_video: &str, asset_path: impl Into<PathBuf>) -> TrackAssignment {
        TrackAssignment {
            target_video: target_video.into(),
            asset_path: asset_path.into(),
            track_type: AssignmentKind::Subtitle,
            language: None,
            title: None,
            offset_ms: None,
        }
    }

    /// Creates an empty file at `rel` under `dir`, including parent directories.
    fn touch(dir: &Path, rel: &str) -> PathBuf {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
        path
    }

    /// CPUs of the machine `resolved` pretends to run on.
    const CORES: usize = 4;

    /// Resolves a copy of `req` as on a machine with `CORES` CPUs.
    fn resolved(req: &BatchRequest) -> Result<PipelineConfig, String> {
        req.clone().resolve_with_cores(CORES)
    }

    fn resolve_with_assignments(
        dir: &Path,
        assignments: Vec<TrackAssignment>,
    ) -> Result<(), String> {
        let mut req = minimal_request(dir);
        req.assignments = Some(assignments);
        resolved(&req).map(drop)
    }

    #[test]
    fn test_batch_request_validation_success() {
        let dir = tempdir().unwrap();
        touch(dir.path(), "ep01.mkv");
        let sub_path = touch(dir.path(), "ep01.ass");

        let mut req = minimal_request(dir.path());
        req.preset = Some("balanced".into());
        req.bitrate = Some("256k".into());
        req.complexity = Some(8);
        req.workers = Some(4);
        req.io_jobs = Some(2);
        req.assignments = Some(vec![TrackAssignment {
            language: Some("ind".into()),
            ..subtitle("ep01.mkv", sub_path)
        }]);
        let config = resolved(&req).unwrap();
        assert_eq!(config.bitrate, "256k");
        assert_eq!(config.complexity, 8);
        assert_eq!(config.workers, 4);
        assert_eq!(config.io_jobs, 2);
        assert_eq!(config.track_assignments.map(|a| a.len()), Some(1));
    }

    #[test]
    fn test_resolve_layers_overrides_over_preset() {
        let dir = tempdir().unwrap();
        let mut req = minimal_request(dir.path());
        req.preset = Some("hifi".into());
        let config = resolved(&req).unwrap();
        assert!(!config.dry_run);
        assert_eq!(config.bitrate, "320k");
        assert_eq!(config.complexity, 10);

        req.bitrate = Some("256k".into());
        req.dry_run = Some(true);
        let config = resolved(&req).unwrap();
        assert_eq!(config.bitrate, "256k");
        assert_eq!(config.complexity, 10);
        assert!(config.dry_run);

        req.complexity = Some(3);
        assert_eq!(resolved(&req).unwrap().complexity, 3);
    }

    #[test]
    fn test_resolve_forwards_trimmed_bitrate() {
        let dir = tempdir().unwrap();
        let mut req = minimal_request(dir.path());
        req.bitrate = Some(" 320K ".into());
        assert_eq!(resolved(&req).unwrap().bitrate, "320K");
    }

    #[test]
    fn test_resolve_defaults_follow_the_core_count() {
        let dir = tempdir().unwrap();
        // (cores, default workers, default ffmpeg_threads)
        for (cores, workers, ffmpeg_threads) in [(1, 1, 1), (4, 4, 1), (32, 16, 2)] {
            let config = minimal_request(dir.path())
                .resolve_with_cores(cores)
                .unwrap();
            assert_eq!(config.workers, workers, "cores {cores}");
            assert_eq!(config.ffmpeg_threads, ffmpeg_threads, "cores {cores}");
            assert_eq!(config.io_jobs, DEFAULT_IO_JOBS, "cores {cores}");

            // The governor follows an explicit worker count, not the default one.
            let req = BatchRequest {
                workers: Some(2),
                ..minimal_request(dir.path())
            };
            let config = req.resolve_with_cores(cores).unwrap();
            assert_eq!(config.workers, 2, "cores {cores}");
            assert_eq!(
                config.ffmpeg_threads,
                (cores / 2).clamp(1, 4),
                "cores {cores}"
            );

            let req = BatchRequest {
                ffmpeg_threads: Some(7),
                ..minimal_request(dir.path())
            };
            assert_eq!(req.resolve_with_cores(cores).unwrap().ffmpeg_threads, 7);
        }
    }

    #[test]
    fn test_resolve_io_jobs_is_the_effective_limit() {
        let dir = tempdir().unwrap();
        for cores in [1, 4, 32] {
            let io_jobs = |io_jobs: Option<usize>, workers: Option<usize>| {
                let req = BatchRequest {
                    io_jobs,
                    workers,
                    ..minimal_request(dir.path())
                };
                req.resolve_with_cores(cores).unwrap().io_jobs
            };
            let default_workers = default_workers_for(cores);
            assert_eq!(io_jobs(None, None), 2, "cores {cores}");
            assert_eq!(io_jobs(Some(0), None), default_workers, "cores {cores}");
            assert_eq!(io_jobs(Some(0), Some(6)), 6, "cores {cores}");
            assert_eq!(io_jobs(Some(3), None), 3, "cores {cores}");
            assert_eq!(io_jobs(Some(64), Some(6)), 64, "cores {cores}");
        }
    }

    #[test]
    fn test_resolve_defaults_equal_the_balanced_preset() {
        let dir = tempdir().unwrap();
        let balanced = lookup_preset(DEFAULT_PRESET_ID).unwrap();
        let config = resolved(&minimal_request(dir.path())).unwrap();
        assert_eq!(config.bitrate, balanced.bitrate);
        assert_eq!(config.complexity, balanced.complexity);

        let mut req = minimal_request(dir.path());
        req.preset = Some(DEFAULT_PRESET_ID.into());
        assert_eq!(
            resolved(&req).unwrap().effective_settings(),
            config.effective_settings()
        );
    }

    #[test]
    fn test_effective_settings_defaults_match_a_resolved_minimal_request() {
        let dir = tempdir().unwrap();
        for cores in [1, 4, 32] {
            let config = minimal_request(dir.path())
                .resolve_with_cores(cores)
                .unwrap();
            assert_eq!(
                EffectiveSettings::defaults_with_cores(cores),
                config.effective_settings(),
                "cores {cores}"
            );
        }
        assert_eq!(
            EffectiveSettings::defaults(),
            minimal_request(dir.path())
                .resolve()
                .unwrap()
                .effective_settings()
        );
    }

    #[test]
    fn test_batch_request_validation_numeric_ranges() {
        let dir = tempdir().unwrap();

        let mut req = minimal_request(dir.path());
        req.workers = Some(0);
        assert!(resolved(&req).unwrap_err().contains("Worker thread count"));
        req.workers = Some(65);
        assert!(resolved(&req).unwrap_err().contains("Worker thread count"));
        req.workers = Some(64);
        assert!(resolved(&req).is_ok());

        let mut req = minimal_request(dir.path());
        req.io_jobs = Some(0);
        assert!(resolved(&req).is_ok());
        req.io_jobs = Some(65);
        assert!(resolved(&req).unwrap_err().contains("I/O job count"));

        let mut req = minimal_request(dir.path());
        req.ffmpeg_threads = Some(0);
        assert!(resolved(&req).unwrap_err().contains("FFmpeg thread count"));
        req.ffmpeg_threads = Some(33);
        assert!(resolved(&req).unwrap_err().contains("FFmpeg thread count"));

        let mut req = minimal_request(dir.path());
        req.complexity = Some(10);
        assert!(resolved(&req).is_ok());
        req.complexity = Some(11);
        assert!(resolved(&req).unwrap_err().contains("Encoder complexity"));
    }

    #[test]
    fn test_seconds_to_ms_rounds_half_away_from_zero_within_i64() {
        for (sec, expected) in [
            (0.5, 500),
            (-1.5, -1500),
            (0.0, 0),
            (0.0005, 1),
            (-0.0005, -1),
            (1.2344, 1234),
        ] {
            assert_eq!(seconds_to_ms(sec), Some(expected), "{sec}");
        }
        for bad in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 1e300] {
            assert_eq!(seconds_to_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn test_batch_request_validation_bitrate() {
        let dir = tempdir().unwrap();
        let mut req = minimal_request(dir.path());
        for ok in ["192k", " 320K ", "1M", "96000"] {
            req.bitrate = Some(ok.into());
            assert!(resolved(&req).is_ok(), "bitrate {ok:?} should be valid");
        }
        for bad in ["", "k", "0k", "12.5k", "-192k", "+192k", "192kb", "1m"] {
            req.bitrate = Some(bad.into());
            assert!(resolved(&req)
                .unwrap_err()
                .contains("Invalid bitrate format"));
        }
    }

    #[test]
    fn test_validate_assignment_rejects_existing_non_mkv_target() {
        let dir = tempdir().unwrap();
        touch(dir.path(), "notes.txt");
        touch(dir.path(), "ep1.ass");

        assert_eq!(
            resolve_with_assignments(dir.path(), vec![subtitle("notes.txt", "ep1.ass")])
                .unwrap_err(),
            "Assigned target video is not an MKV file: 'notes.txt'"
        );

        touch(dir.path(), "EP2.MKV");
        assert!(resolve_with_assignments(dir.path(), vec![subtitle("EP2.MKV", "ep1.ass")]).is_ok());
    }

    #[test]
    fn test_batch_request_fail_fast_missing_target_and_asset() {
        let dir = tempdir().unwrap();
        let sub_path = touch(dir.path(), "ep01.ass");
        let err = resolve_with_assignments(dir.path(), vec![subtitle("ghost.mkv", &sub_path)])
            .unwrap_err();
        assert!(
            err.contains("Assigned target video file does not exist"),
            "{err}"
        );

        touch(dir.path(), "ep01.mkv");
        let missing = dir.path().join("missing_sub.ass");
        let err =
            resolve_with_assignments(dir.path(), vec![subtitle("ep01.mkv", missing)]).unwrap_err();
        assert!(err.contains("Assigned asset file does not exist"), "{err}");
    }

    #[test]
    fn test_assigned_asset_must_be_a_subtitle_file() {
        let dir = tempdir().unwrap();
        touch(dir.path(), "Show 01.mkv");
        let episode = touch(dir.path(), "Show 02.mkv");
        assert_eq!(
            resolve_with_assignments(dir.path(), vec![subtitle("Show 01.mkv", "Show 02.mkv")])
                .unwrap_err(),
            format!(
                "Assigned asset for 'Show 01.mkv' is not a supported subtitle file: '{}' (expected .ass, .ssa, .srt, .vtt, .sub, .idx, .sup)",
                episode.display()
            )
        );

        touch(dir.path(), "Show 01.ASS");
        assert!(
            resolve_with_assignments(dir.path(), vec![subtitle("Show 01.mkv", "Show 01.ASS")])
                .is_ok()
        );
    }

    #[test]
    fn test_batch_request_asset_in_assets_dir() {
        let dir = tempdir().unwrap();
        let assets_dir = tempdir().unwrap();
        touch(dir.path(), "ep01.mkv");
        touch(assets_dir.path(), "ep01.ass");

        let mut req = minimal_request(dir.path());
        req.assets_dir = Some(assets_dir.path().to_path_buf());
        req.assignments = Some(vec![subtitle("ep01.mkv", "ep01.ass")]);
        assert!(resolved(&req).is_ok());
    }

    #[test]
    fn test_batch_request_duplicate_assignment_after_normalization() {
        let dir = tempdir().unwrap();
        touch(dir.path(), "ep01.mkv");
        touch(dir.path(), "ep02.mkv");
        touch(dir.path(), "Season 1/ep01.mkv");
        let sub_path = touch(dir.path(), "ep01.ass");

        // Leading `./` and `.\` are accepted.
        assert!(resolve_with_assignments(
            dir.path(),
            vec![
                subtitle("./ep01.mkv", &sub_path),
                subtitle(r".\ep02.mkv", &sub_path),
            ],
        )
        .is_ok());

        for (first, second, expected) in [
            ("ep01.mkv", "ep01.mkv", "ep01.mkv"),
            ("./ep01.mkv", "ep01.mkv", "ep01.mkv"),
            ("./ep01.mkv", r".\ep01.mkv", "ep01.mkv"),
            (
                "Season 1/ep01.mkv",
                "Season 1/./ep01.mkv",
                "Season 1/ep01.mkv",
            ),
        ] {
            let err = resolve_with_assignments(
                dir.path(),
                vec![subtitle(first, &sub_path), subtitle(second, &sub_path)],
            )
            .unwrap_err();
            assert_eq!(
                err,
                format!(
                    "Multiple track assignments for target video '{expected}' are not supported; multi-track muxing is deferred"
                )
            );
        }
    }

    #[test]
    fn test_track_assignment_asset_path_resolution() {
        let dir = tempdir().unwrap();
        let assets_dir = tempdir().unwrap();
        touch(dir.path(), "ep01.ass");
        touch(assets_dir.path(), "subs/ep08.ass");

        for relative in ["ep01.ass", r"subs\ep08.ass", "missing.ass"] {
            assert!(
                subtitle("v.mkv", relative).is_relative_asset(),
                "{relative}"
            );
        }
        for absolute in [
            "/abs/ep03.ass",
            "C:/ep04.ass",
            r"D:\subs\ep05.ass",
            r"\abs\ep06.ass",
            r"\\server\share\ep07.ass",
        ] {
            let assignment = subtitle("v.mkv", absolute);
            assert!(!assignment.is_relative_asset(), "{absolute}");
            assert_eq!(
                assignment.resolve_asset_path(dir.path(), Some(assets_dir.path())),
                PathBuf::from(absolute)
            );
        }

        let resolve = |asset: &str| {
            subtitle("v.mkv", asset).resolve_asset_path(dir.path(), Some(assets_dir.path()))
        };
        assert_eq!(resolve("ep01.ass"), dir.path().join("ep01.ass"));
        assert_eq!(
            resolve(r"subs\ep08.ass"),
            assets_dir.path().join("subs/ep08.ass")
        );
        // Neither location has it: report the input_dir candidate.
        assert_eq!(resolve("missing.ass"), dir.path().join("missing.ass"));
    }

    #[test]
    fn test_parse_assignments_json_formats() {
        assert!(parse_assignments_json("  ").unwrap().is_empty());

        let array =
            r#"[{"target_video": "ep01.mkv", "asset_path": "/tmp/ep01.ass", "offset_ms": 250}]"#;
        let parsed = parse_assignments_json(array).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].target_video, "ep01.mkv");
        assert_eq!(parsed[0].offset_ms, Some(250));
        assert_eq!(parsed[0].track_type, AssignmentKind::Subtitle);

        let wrapped_array = format!(r#"{{"assignments": {array}}}"#);
        assert_eq!(parse_assignments_json(&wrapped_array).unwrap(), parsed);

        let legacy = vec![subtitle("ep02.mkv", "/tmp/ep02.ass")];
        assert_eq!(
            parse_assignments_json(r#"{"ep02.mkv": "/tmp/ep02.ass"}"#).unwrap(),
            legacy
        );
        assert_eq!(
            parse_assignments_json(r#"{"assignments": {"ep02.mkv": "/tmp/ep02.ass"}}"#).unwrap(),
            legacy
        );
        assert_eq!(
            parse_assignments_json("42").unwrap_err(),
            "Unrecognized assignments JSON schema"
        );
        assert!(parse_assignments_json(r#"[{"asset_path": "x.ass"}]"#)
            .unwrap_err()
            .starts_with("Invalid track assignment:"));
        assert!(parse_assignments_json("{")
            .unwrap_err()
            .starts_with("Invalid assignments JSON:"));
    }

    #[test]
    fn test_parse_assignments_json_reject_non_string() {
        for (json, expected) in [
            (
                r#"{"assignments": {"ep01.mkv": 123}}"#,
                "Expected string asset path for 'ep01.mkv', got 123",
            ),
            (
                r#"{"assignments": {"ep02.mkv": false}}"#,
                "Expected string asset path for 'ep02.mkv', got false",
            ),
            (
                r#"{"ep01.mkv": 456}"#,
                "Expected string asset path for 'ep01.mkv', got 456",
            ),
            (
                r#"{"ep01.mkv": {"sub": "ep01.ass"}}"#,
                r#"Expected string asset path for 'ep01.mkv', got {"sub":"ep01.ass"}"#,
            ),
        ] {
            assert_eq!(parse_assignments_json(json).unwrap_err(), expected);
        }
    }

    #[test]
    fn test_batch_request_preset_validation() {
        let dir = tempdir().unwrap();
        let mut req = minimal_request(dir.path());
        req.preset = Some("balanced".into());
        assert!(resolved(&req).is_ok());

        req.preset = Some("non_existent_preset".into());
        assert_eq!(
            resolved(&req).unwrap_err(),
            "Unknown preset profile: 'non_existent_preset'"
        );

        // The preset is checked after the numeric settings and before the assignments and
        // selected items.
        req.assignments = Some(vec![subtitle("ghost.mkv", "ghost.ass")]);
        req.selected_items = Some(vec![]);
        assert_eq!(
            resolved(&req).unwrap_err(),
            "Unknown preset profile: 'non_existent_preset'"
        );
        req.complexity = Some(11);
        assert!(resolved(&req)
            .unwrap_err()
            .starts_with("Encoder complexity must be"));
    }

    #[test]
    fn test_batch_request_auxiliary_directory_validation() {
        let dir = tempdir().unwrap();
        let file_path = touch(dir.path(), "dummy.txt");

        let mut req = minimal_request(dir.path());
        req.fonts_dir = Some(dir.path().join("non_existent_fonts"));
        let err_fonts = resolved(&req).unwrap_err();
        assert!(err_fonts.contains("Fonts directory does not exist or is not a directory"));

        req.fonts_dir = None;
        req.assets_dir = Some(dir.path().join("non_existent_assets"));
        let err_assets = resolved(&req).unwrap_err();
        assert!(err_assets.contains("Assets directory does not exist or is not a directory"));

        req.assets_dir = None;
        req.out_dir = Some(file_path);
        let err_out = resolved(&req).unwrap_err();
        assert!(err_out.contains("Output directory path points to an existing file"));
    }

    #[test]
    fn test_validate_refuses_a_remux_out_dir_at_or_under_the_input() {
        let tmp = tempdir().unwrap();
        let input = tmp.path().join("input");
        std::fs::create_dir(&input).unwrap();
        let with_out_dir = |mode: PipelineMode, out_dir: PathBuf| {
            resolved(&BatchRequest {
                mode,
                out_dir: Some(out_dir),
                ..minimal_request(&input)
            })
        };

        let refused = [
            input.clone(),
            input.join("Remuxed"),
            input.join("Remuxed/Season 1"),
            // Discovery skips `Output`, but the rule stays simple.
            input.join("Output"),
            tmp.path().join("input/../input/Remuxed"),
            // Missing components are resolved lexically.
            input.join("missing/../Remuxed"),
        ];
        for out_dir in refused {
            let err = with_out_dir(PipelineMode::Remux, out_dir.clone()).unwrap_err();
            assert_eq!(
                err,
                format!(
                    "Output directory must be outside the input directory in remux mode: '{}' is within '{}'",
                    out_dir.display(),
                    input.display()
                )
            );
            assert!(with_out_dir(PipelineMode::Extract, out_dir).is_ok());
        }

        for out_dir in [
            tmp.path().join("input-out"),
            tmp.path().to_path_buf(),
            tmp.path().join("out/Remuxed"),
            input.join("missing/../../Remuxed"),
        ] {
            assert!(
                with_out_dir(PipelineMode::Remux, out_dir.clone()).is_ok(),
                "{}",
                out_dir.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_validate_follows_a_symlink_before_its_parent_dir() {
        let tmp = tempdir().unwrap();
        let media = tmp.path().join("media");
        let input = media.join("input");
        let work = tmp.path().join("work");
        for dir in [&input, &media.join("staging"), &work] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::os::unix::fs::symlink(media.join("staging"), work.join("link")).unwrap();
        // `work/link/..` is `media`, not `work`, so these are the input and a folder under it,
        // whether the out_dir exists yet or not.
        for out_dir in ["link/../input", "link/../input/Remuxed"] {
            let err = resolved(&BatchRequest {
                mode: PipelineMode::Remux,
                out_dir: Some(work.join(out_dir)),
                ..minimal_request(&input)
            })
            .unwrap_err();
            assert!(
                err.starts_with("Output directory must be outside the input directory"),
                "{err}"
            );
        }
    }

    #[test]
    fn test_validate_selected_items() {
        let dir = tempdir().unwrap();
        for name in ["ep1.mkv", "ep2.mkv", "EP3.MKV", "notes.txt"] {
            touch(dir.path(), name);
        }
        let mut req = minimal_request(dir.path());

        req.selected_items = Some(vec!["ep2.mkv".into(), "ep1.mkv".into(), "EP3.MKV".into()]);
        assert!(resolved(&req).is_ok());

        let cases: [(&[&str], &str); 7] = [
            (&[], "selected_items cannot be empty when specified"),
            (
                &["ep1.mkv", "./ep1.mkv"],
                "Duplicate entry in selected_items: 'ep1.mkv'",
            ),
            (
                &["../secret.mkv"],
                "Invalid relative path in selected_items: '../secret.mkv'",
            ),
            (
                &["ep1.mkv", "notes.txt"],
                "Selected item is not an MKV file: 'notes.txt'",
            ),
            (&["ghost.mkv"], "Selected item does not exist:"),
            (&[""], "Invalid relative path in selected_items: ''"),
            (&["."], "Invalid relative path in selected_items: '.'"),
        ];
        for (items, expected) in cases {
            req.selected_items = Some(items.iter().map(|s| s.to_string()).collect());
            let err = resolved(&req).unwrap_err();
            assert!(err.starts_with(expected), "{items:?}: {err}");
        }
    }

    #[test]
    fn test_validate_assignment_not_in_selected_items_fails() {
        let dir = tempdir().unwrap();
        for name in ["ep1.mkv", "ep2.mkv", "ep1.ass", "ep2.ass"] {
            touch(dir.path(), name);
        }

        let mut req = minimal_request(dir.path());
        req.selected_items = Some(vec!["ep1.mkv".into()]);
        req.assignments = Some(vec![
            subtitle("ep1.mkv", "ep1.ass"),
            subtitle("ep2.mkv", "ep2.ass"),
        ]);
        assert_eq!(
            resolved(&req).unwrap_err(),
            "Track assignment targets video 'ep2.mkv' which is not in selected_items"
        );
    }
}
