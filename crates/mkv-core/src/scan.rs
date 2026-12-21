//! Media asset scanning, MKV chapter/cover classification, typed metadata inspection,
//! and persistent inspection caching.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use regex::bytes::Regex as BytesRegex;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use tracing::warn;

use crate::domain::{
    natural_sort_key, parse_episode, parse_subtitle_episode, AudioTrack, EpisodeInfo, MkvTrack,
    COVER_EXTENSIONS, FONT_EXTENSIONS,
};
use crate::fonts::FONT_DIR_NAMES;
use crate::media_tool::{self, MediaTool, MediaToolRunner, SubprocessRunner};

// ─── MKVMERGE METADATA TYPES ──────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MkvAttachment {
    #[serde(default)]
    pub id: Option<u32>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MkvChapter {
    #[serde(default)]
    pub num_entries: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MkvmergeMetadata {
    #[serde(default)]
    pub tracks: Vec<MkvTrack>,
    #[serde(default)]
    pub attachments: Vec<MkvAttachment>,
    #[serde(default)]
    pub chapters: Vec<MkvChapter>,
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Probes MKV metadata by running `mkvmerge -J` as a Media Tool.
/// The JSON reports RFC 9559 §5.1.4.1.19's default `eng` for omitted language elements,
/// so this fallback cannot distinguish untagged tracks from explicit English.
pub async fn probe_video_mkvmerge(path: &Path) -> Result<MkvmergeMetadata, String> {
    probe_video_mkvmerge_with(&SubprocessRunner, path).await
}

/// [`probe_video_mkvmerge`] through `runner`, so a test can script the `mkvmerge -J` run.
///
/// Exit code 1 (success with warnings) still parses the JSON. `mkvmerge -J` reports its messages
/// in the document, even on exit code 0, not on stderr: `warnings` are logged, and `errors` ride
/// on a rejection's text, or are logged when the file is still accepted.
pub async fn probe_video_mkvmerge_with(
    runner: &dyn MediaToolRunner,
    path: &Path,
) -> Result<MkvmergeMetadata, String> {
    let args = [OsStr::new("-J"), path.as_os_str()];
    let output = media_tool::run(runner, MediaTool::Mkvmerge, &args, PROBE_TIMEOUT, None).await?;

    let val: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Failed to parse mkvmerge JSON: {e}"))?;

    let warnings = json_messages(&val, "warnings");
    if !warnings.is_empty() {
        warn!(
            "mkvmerge -J reported warnings for {}: {}",
            path.display(),
            warnings.join("; ")
        );
    }

    // A rejected file carries mkvmerge's own explanation in the error text, which reaches the
    // Log Channel and the Inspection Manifest.
    let errors = json_messages(&val, "errors").join("; ");
    let with_mkvmerge_errors = |reason: String| {
        if errors.is_empty() {
            reason
        } else {
            format!("{reason} (mkvmerge: {errors})")
        }
    };

    if let Some(false) = val
        .pointer("/container/recognized")
        .and_then(|v| v.as_bool())
    {
        return Err(with_mkvmerge_errors(
            "File is not a recognized Matroska container".to_string(),
        ));
    }

    let metadata = serde_json::from_value(val)
        .map_err(|e| with_mkvmerge_errors(format!("Failed to parse mkvmerge metadata: {e}")))?;
    // An accepted file's errors change nothing the run produces, so they stay a diagnostic.
    if !errors.is_empty() {
        warn!(
            "mkvmerge -J reported errors for {}: {errors}",
            path.display()
        );
    }
    Ok(metadata)
}

/// The non-blank string entries of an `mkvmerge -J` document's `key` array (`warnings` or
/// `errors`), trimmed.
fn json_messages<'a>(document: &'a serde_json::Value, key: &str) -> Vec<&'a str> {
    document
        .get(key)
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .collect()
}

/// Probes MKV container headers, tracks, attachments, and chapters with the native EBML
/// parser, falling back to `mkvmerge -J` when native parsing fails or its task panics
/// (ADR-0006).
///
/// The native probe runs on the blocking pool so a cold or network read cannot stall a reactor
/// worker (ADR-0013, Amendment 7). Once started it is not cancellable and reads to completion.
pub async fn probe_video(path: &Path) -> Result<MkvmergeMetadata, String> {
    let native_path = path.to_path_buf();
    match tokio::task::spawn_blocking(move || crate::ebml::probe_ebml_native(&native_path)).await {
        Ok(Ok(meta)) => return Ok(meta),
        Ok(Err(_)) => {}
        Err(join_err) => warn!(
            "Native probe task failed for {}: {join_err}",
            path.display()
        ),
    }
    probe_video_mkvmerge(path).await
}

/// Looks up cached inspection metadata or probes the video with [`probe_video`], caching on
/// success.
pub async fn get_or_probe_video(
    path: &Path,
    cache: Option<&PersistentInspectCache>,
) -> Result<MkvmergeMetadata, String> {
    if let Some(cached) = cache.and_then(|c| c.get_path(path)) {
        return Ok(cached);
    }
    let probed = probe_video(path).await?;
    if let Some(c) = cache {
        c.put_path(path, probed.clone());
    }
    Ok(probed)
}

// ─── ATTACHMENT & CHAPTER CLASSIFICATION ──────────────────────────────────────

static CHAPTER_TAG_RE: LazyLock<BytesRegex> =
    LazyLock::new(|| BytesRegex::new(r"(?i)<Chapters[ >]").unwrap());

/// Leading bytes of a file inspected by [`is_chapter_xml`].
const CHAPTER_SNIFF_BYTES: usize = 4096;

const COVER_LIKE_STEMS: &[&str] = &[
    "cover",
    "cover_land",
    "small_cover",
    "small_cover_land",
    "poster",
    "thumbnail",
    "thumb",
    "fanart",
];

/// Whether a file is Matroska chapter XML: its first 4096 bytes contain `<Chapters[ >]`,
/// ignoring case.
pub fn is_chapter_xml(path: &Path) -> bool {
    let mut head = Vec::with_capacity(CHAPTER_SNIFF_BYTES);
    File::open(path)
        .and_then(|file| file.take(CHAPTER_SNIFF_BYTES as u64).read_to_end(&mut head))
        .is_ok_and(|_| CHAPTER_TAG_RE.is_match(&head))
}

/// Lowercased extension with its leading dot (`".mkv"`), or `""` when there is none.
pub(crate) fn path_ext_lower(path: &Path) -> String {
    path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

fn path_stem_lower(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The canonical spelling of `path`, or `path` itself when it cannot be resolved.
pub(crate) fn canonical_or_self(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Returns true if the file stem is "cover" or "folder" (case-insensitive) and the
/// extension is in `COVER_EXTENSIONS`.
pub fn is_cover_filename(file_name: &str) -> bool {
    let p = Path::new(file_name);
    let ext = path_ext_lower(p);
    if !COVER_EXTENSIONS.contains(&ext.as_str()) {
        return false;
    }
    matches!(path_stem_lower(p).as_str(), "cover" | "folder")
}

/// Returns true if the attachment filename or content-type indicates a cover image.
pub fn is_cover_attachment(file_name: &str, content_type: &str) -> bool {
    if is_cover_filename(file_name) {
        return true;
    }
    if !content_type.to_lowercase().starts_with("image/") {
        return false;
    }
    let stem = path_stem_lower(Path::new(file_name));
    COVER_LIKE_STEMS.contains(&stem.as_str())
}

/// Returns true if the attachment filename extension or content-type indicates a font.
pub fn is_font_attachment(file_name: &str, content_type: &str) -> bool {
    let ext = path_ext_lower(Path::new(file_name));
    if FONT_EXTENSIONS.contains(&ext.as_str()) {
        return true;
    }
    let ct_lower = content_type.to_lowercase();
    ct_lower.contains("font") || ct_lower.contains("truetype") || ct_lower.contains("opentype")
}

/// `(file_name, content_type)` of an attachment; attachments without a file name are never
/// classified.
fn attachment_names(att: &MkvAttachment) -> Option<(&str, &str)> {
    Some((
        att.file_name.as_deref()?,
        att.content_type.as_deref().unwrap_or(""),
    ))
}

// ─── INSPECTED VIDEO ─────────────────────────────────────────────────────────

/// Typed access to the probe metadata of one video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedVideo {
    data: MkvmergeMetadata,
}

impl InspectedVideo {
    pub fn new(data: MkvmergeMetadata) -> Self {
        Self { data }
    }

    pub fn tracks(&self) -> &[MkvTrack] {
        &self.data.tracks
    }

    pub fn video_track(&self) -> Option<&MkvTrack> {
        self.data.tracks.iter().find(|t| t.track_type == "video")
    }

    pub fn video_track_pos(&self) -> i32 {
        self.data
            .tracks
            .iter()
            .position(|t| t.track_type == "video")
            .map(|pos| pos as i32)
            .unwrap_or(-1)
    }

    pub fn audio_tracks(&self) -> Vec<AudioTrack> {
        let mut normalized = Vec::new();
        for (position, track) in self.data.tracks.iter().enumerate() {
            if track.track_type != "audio" {
                continue;
            }
            let id = track.id.unwrap_or(0);
            let pos = position as u32;
            let audio_idx = normalized.len();
            // Automatic ranks an explicit und above stereo, but an absent tag below it.
            let lang = track
                .properties
                .language_tag()
                .unwrap_or_default()
                .to_owned();
            let name = track.properties.track_name.clone().unwrap_or_default();
            let channels = track.properties.audio_channels.unwrap_or(0);
            let codec = track
                .properties
                .codec_id
                .as_deref()
                .unwrap_or("")
                .to_uppercase();

            normalized.push(AudioTrack {
                id,
                pos,
                audio_idx,
                lang,
                commentary: track.properties.flag_commentary,
                visual_impaired: track.properties.flag_visual_impaired,
                channels,
                name,
                codec,
            });
        }
        normalized
    }

    pub fn subtitle_tracks(&self) -> Vec<MkvTrack> {
        self.data
            .tracks
            .iter()
            .filter(|t| t.track_type == "subtitles")
            .cloned()
            .collect()
    }

    pub fn has_chapters(&self) -> bool {
        self.data
            .chapters
            .iter()
            .any(|c| c.num_entries.unwrap_or(0) > 0)
    }

    /// The first attachment classified as cover art.
    pub fn cover_attachment(&self) -> Option<&MkvAttachment> {
        self.data.attachments.iter().find(|att| {
            attachment_names(att).is_some_and(|(name, ct)| is_cover_attachment(name, ct))
        })
    }

    pub fn font_attachments(&self) -> Vec<&MkvAttachment> {
        self.data
            .attachments
            .iter()
            .filter(|att| {
                attachment_names(att).is_some_and(|(name, ct)| is_font_attachment(name, ct))
            })
            .collect()
    }
}

// ─── INSPECTION RESULT ────────────────────────────────────────────────────────

pub type InspectionResult = Result<InspectedVideo, String>;

// ─── PARSED FILE & ASSET SCANNING ─────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedFile {
    pub path: PathBuf,
    pub name: String,
    pub stem: String,
    pub parsed: Option<EpisodeInfo>,
}

pub fn create_parsed_file(path: impl Into<PathBuf>) -> ParsedFile {
    let path = path.into();
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parsed = if is_subtitle_ext(&path_ext_lower(&path)) {
        parse_subtitle_episode(&stem)
    } else {
        parse_episode(&stem)
    };
    ParsedFile {
        path,
        name,
        stem,
        parsed,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScanResults {
    pub subs: Vec<ParsedFile>,
    pub chapters: Vec<ParsedFile>,
    pub covers: Vec<ParsedFile>,
}

/// Run-wide memo of [`scan_assets`] results, keyed by canonical directory.
#[derive(Debug, Default)]
pub struct ScanCache {
    results: HashMap<PathBuf, Arc<ScanResults>>,
}

/// Whether a directory entry is, or is a symlink to, a regular file. On most platforms only a
/// symlink costs a stat.
fn is_file_entry(file_type: std::fs::FileType, path: &Path) -> bool {
    file_type.is_file() || (file_type.is_symlink() && path.is_file())
}

/// The files directly in `dir` (regular files, or symlinks to one) whose name is valid UTF-8,
/// each with its [`path_ext_lower`] extension, in `read_dir` order. An unreadable directory
/// yields nothing, and an unreadable entry is skipped.
fn dir_files(dir: &Path) -> impl Iterator<Item = (PathBuf, String)> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let file_type = entry.file_type().ok()?;
            if !is_file_entry(file_type, &path) || path.file_name()?.to_str().is_none() {
                return None;
            }
            let ext = path_ext_lower(&path);
            Some((path, ext))
        })
}

fn is_subtitle_ext(ext: &str) -> bool {
    ext == ".ass" || ext == ".srt"
}

/// The subtitle files (`.ass`, `.srt`) directly in `dir`, sorted with the same key as
/// [`scan_assets`]' `subs`. Unlike `scan_assets`, it opens no file, classifies no chapter XML
/// or cover, and parses no episode.
pub(crate) fn list_subtitle_files(dir: &Path) -> Vec<PathBuf> {
    let mut subs: Vec<PathBuf> = dir_files(dir)
        .filter(|(_, ext)| is_subtitle_ext(ext))
        .map(|(path, _)| path)
        .collect();
    // The same key as `scan_assets`' sort: `ParsedFile::name` is the lossy file name.
    subs.sort_by_cached_key(|path| {
        natural_sort_key(&path.file_name().unwrap_or_default().to_string_lossy())
    });
    subs
}

/// Scans directory entries, grouping files into subs (.ass, .srt), chapters (.xml verified
/// via `is_chapter_xml`), and cover images applicable to the directory's videos (.mkv).
pub fn scan_assets(dir: &Path, cache: Option<&mut ScanCache>) -> Arc<ScanResults> {
    let canonical = if let Some(c) = cache.as_deref() {
        let key = canonical_or_self(dir);
        if let Some(hit) = c.results.get(&key) {
            return Arc::clone(hit);
        }
        Some(key)
    } else {
        None
    };

    // Videos only decide which bare-stem images are Episode Covers, so only their stems are kept.
    let mut video_stems = HashSet::new();
    let mut subs = Vec::new();
    let mut chapters = Vec::new();
    let mut covers = Vec::new();
    let mut cover_candidates = Vec::new();

    for (path, ext) in dir_files(dir) {
        if ext == ".mkv" {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                video_stems.insert(stem.to_owned());
            }
        } else if is_subtitle_ext(&ext) {
            subs.push(create_parsed_file(&path));
        } else if ext == ".xml" && is_chapter_xml(&path) {
            chapters.push(create_parsed_file(&path));
        } else if COVER_EXTENSIONS.contains(&ext.as_str()) {
            cover_candidates.push(path);
        }
    }
    for path in cover_candidates {
        let Some(stem) = path.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let lower = stem.to_lowercase();
        if video_stems.contains(stem)
            || matches!(lower.as_str(), "cover" | "folder")
            || lower
                .strip_suffix("_cover")
                .or_else(|| lower.strip_suffix(".cover"))
                .is_some_and(|episode| parse_episode(episode).is_some())
        {
            covers.push(create_parsed_file(path));
        }
    }

    subs.sort_by_cached_key(|a| natural_sort_key(&a.name));
    chapters.sort_by_cached_key(|a| natural_sort_key(&a.name));
    covers.sort_by_cached_key(|a| natural_sort_key(&a.name));

    let result = Arc::new(ScanResults {
        subs,
        chapters,
        covers,
    });

    if let (Some(c), Some(canonical)) = (cache, canonical) {
        c.results.insert(canonical, Arc::clone(&result));
    }

    result
}

/// Whether discovery skips a directory of this name as an output directory: `Output`, in any
/// ASCII case.
pub(crate) fn is_output_dir_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("output")
}

pub(crate) fn input_dir_error(path: &Path, err: std::io::Error) -> String {
    format!("Cannot read input directory '{}': {err}", path.display())
}

/// Finds the `.mkv` files under `dir_path`, descending into subdirectories when `recursive`,
/// except `Output`, fonts directories, and anything under `ignore_paths`. A file reached by
/// two spellings is listed once. The result is naturally sorted by path.
///
/// Returns an error if `dir_path` itself cannot be opened; unreadable subdirectories and
/// per-entry errors are skipped.
pub fn scan_mkv_files(
    dir_path: &Path,
    recursive: bool,
    ignore_paths: Option<&HashSet<PathBuf>>,
) -> Result<Vec<ParsedFile>, String> {
    let mut results = Vec::new();
    // Reported paths keep the spelling of `dir_path`, so they compare equal to the asset
    // directories derived from the same input. Dedup keys and `ignore_paths` matching use
    // canonical paths instead: each stack entry carries its directory's canonical spelling when
    // it is known, so entries beneath it need no `realpath`. Anything reached through a
    // symlink, or beneath a directory that failed to resolve, is resolved per entry.
    let root_canonical = dir_path.canonicalize().ok();
    let mut visited_dirs = HashSet::new();
    visited_dirs.insert(
        root_canonical
            .clone()
            .unwrap_or_else(|| dir_path.to_path_buf()),
    );
    let mut stack = vec![(dir_path.to_path_buf(), root_canonical)];
    let mut visited_files = HashSet::new();
    let resolved_ignores: HashSet<PathBuf> = ignore_paths
        .map(|set| set.iter().map(|p| canonical_or_self(p)).collect())
        .unwrap_or_default();
    let is_ignored = |p: &Path| -> bool { resolved_ignores.iter().any(|ig| p.starts_with(ig)) };

    while let Some((current_dir, current_canonical)) = stack.pop() {
        let entries = match std::fs::read_dir(&current_dir) {
            Ok(entries) => entries,
            Err(err) if current_dir == dir_path => return Err(input_dir_error(dir_path, err)),
            Err(_) => continue,
        };

        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };

            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };

            // A symlink names its target through a second spelling, so its canonical path is
            // never the parent's canonical path joined with its name.
            let derived_canonical = || {
                current_canonical
                    .as_ref()
                    .filter(|_| !file_type.is_symlink())
                    .map(|dir| dir.join(name))
            };

            let is_file = is_file_entry(file_type, &path);
            let is_dir = file_type.is_dir() || (file_type.is_symlink() && path.is_dir());

            if is_file {
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("mkv"))
                {
                    let key = derived_canonical().unwrap_or_else(|| canonical_or_self(&path));
                    if !is_ignored(&key) && visited_files.insert(key) {
                        results.push(create_parsed_file(&path));
                    }
                }
            } else if is_dir && recursive {
                if is_output_dir_name(name)
                    || FONT_DIR_NAMES.iter().any(|d| name.eq_ignore_ascii_case(d))
                {
                    continue;
                }
                let canonical = derived_canonical().or_else(|| path.canonicalize().ok());
                let key = canonical.clone().unwrap_or_else(|| path.clone());
                if is_ignored(&key) || !visited_dirs.insert(key) {
                    continue;
                }
                stack.push((path, canonical));
            }
        }
    }

    results.sort_by_cached_key(|a| natural_sort_key(&a.path.to_string_lossy()));
    Ok(results)
}

// ─── PERSISTENT INSPECT CACHE ────────────────────────────────────────────────

// Unversioned caches predate LanguageIETF and Matroska accessibility flags.
const CACHE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct CacheFile<T> {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    entries: T,
}

/// On-disk cache record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct InspectCacheEntry {
    size: u64,
    #[serde(default)]
    mtime_ns: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    json_data: Option<MkvmergeMetadata>,
}

#[derive(Debug, Default)]
struct CacheState {
    data: Arc<HashMap<String, InspectCacheEntry>>,
    dirty: bool,
    revision: u64,
    /// Bumped by `clear`, so a save that snapshotted before it skips the write.
    clears: u64,
    last_save_ts: Option<Instant>,
}

pub fn get_default_cache_dir() -> PathBuf {
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        if !local_app_data.is_empty() {
            return PathBuf::from(local_app_data).join("mkvanimebatch");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".cache").join("mkvanimebatch");
        }
    }
    PathBuf::from(".cache").join("mkvanimebatch")
}

fn get_default_cache_file() -> PathBuf {
    get_default_cache_dir().join("inspect_cache.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileSignature {
    pub size: u64,
    pub mtime_ns: u128,
}

impl FileSignature {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = path.metadata().ok()?;
        Some(Self::from_metadata(&meta))
    }

    /// Signature from already-fetched metadata.
    pub fn from_metadata(meta: &std::fs::Metadata) -> Self {
        let size = meta.len();
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Self { size, mtime_ns }
    }
}

/// Thread-safe persistent JSON cache of probe metadata, keyed by canonical path and valid while
/// the file's size and mtime match.
#[derive(Debug)]
pub struct PersistentInspectCache {
    cache_file: PathBuf,
    enabled: bool,
    state: Mutex<CacheState>,
}

impl PersistentInspectCache {
    pub fn new(cache_file: Option<PathBuf>, enabled: bool) -> Self {
        let cache_file = cache_file.unwrap_or_else(get_default_cache_file);
        let cache = Self {
            cache_file,
            enabled,
            state: Mutex::new(CacheState::default()),
        };
        if enabled {
            cache.load();
        }
        cache
    }

    fn cache_key(path: &Path) -> String {
        let resolved = canonical_or_self(path).to_string_lossy().into_owned();
        #[cfg(windows)]
        let resolved = resolved
            .strip_prefix(r"\\?\")
            .unwrap_or(&resolved)
            .to_string();
        resolved
    }

    fn load(&self) {
        // One read plus `from_slice` parses faster than `from_reader` over a `BufReader`.
        let Ok(bytes) = std::fs::read(&self.cache_file) else {
            return;
        };
        match serde_json::from_slice::<CacheFile<HashMap<String, InspectCacheEntry>>>(&bytes) {
            Ok(loaded) if loaded.version == CACHE_VERSION => {
                self.state.lock().data = Arc::new(loaded.entries);
            }
            Ok(_) => self.state.lock().dirty = true,
            Err(e) => {
                warn!(
                    "Failed to parse inspect cache from {}: {e}",
                    self.cache_file.display()
                );
            }
        }
    }

    /// Cached metadata for `path`, if its current size and mtime match the cached entry.
    pub fn get_path(&self, path: &Path) -> Option<MkvmergeMetadata> {
        if !self.enabled {
            return None;
        }
        let sig = FileSignature::of(path)?;
        let key = Self::cache_key(path);
        let state = self.state.lock();
        let entry = state.data.get(&key)?;
        if entry.size == sig.size && entry.mtime_ns == sig.mtime_ns {
            entry.json_data.clone()
        } else {
            None
        }
    }

    /// Records `data` for `path` under its current size and mtime.
    pub fn put_path(&self, path: &Path, data: MkvmergeMetadata) {
        if !self.enabled {
            return;
        }
        let Some(sig) = FileSignature::of(path) else {
            return;
        };
        let key = Self::cache_key(path);
        let entry = InspectCacheEntry {
            size: sig.size,
            mtime_ns: sig.mtime_ns,
            json_data: Some(data),
        };
        let mut state = self.state.lock();
        if state.data.get(&key) != Some(&entry) {
            Arc::make_mut(&mut state.data).insert(key, entry);
            state.dirty = true;
            state.revision += 1;
        }
    }

    /// Drops the entries for files under `root` that are not in `discovered`, which must be
    /// every file a completed scan of `root` found. Entries outside `root` are untouched.
    pub(crate) fn prune_undiscovered<'a>(
        &self,
        root: &Path,
        discovered: impl IntoIterator<Item = &'a Path>,
    ) {
        if !self.enabled {
            return;
        }
        let root = PathBuf::from(Self::cache_key(root));
        let keep: HashSet<String> = discovered.into_iter().map(Self::cache_key).collect();
        let mut state = self.state.lock();
        let stale: Vec<String> = state
            .data
            .keys()
            .filter(|key| Path::new(key.as_str()).starts_with(&root) && !keep.contains(*key))
            .cloned()
            .collect();
        if stale.is_empty() {
            return;
        }
        let data = Arc::make_mut(&mut state.data);
        for key in &stale {
            data.remove(key);
        }
        state.dirty = true;
        state.revision += 1;
    }

    /// Writes pending changes to disk immediately.
    pub fn save(&self) {
        self.save_internal(Duration::ZERO);
    }

    /// Writes pending changes unless the previous write was under 500 ms ago.
    pub fn save_shared(&self) {
        self.save_internal(Duration::from_millis(500));
    }

    fn save_internal(&self, min_interval: Duration) {
        if !self.enabled {
            return;
        }

        let (data_snapshot, saved_revision, saved_clears) = {
            let state = self.state.lock();
            if !state.dirty {
                return;
            }
            if !min_interval.is_zero()
                && state
                    .last_save_ts
                    .is_some_and(|last| last.elapsed() < min_interval)
            {
                return;
            }
            (Arc::clone(&state.data), state.revision, state.clears)
        };

        let parent = match self.cache_file.parent() {
            Some(p) if !p.as_os_str().is_empty() => {
                let _ = std::fs::create_dir_all(p);
                p
            }
            _ => Path::new("."),
        };

        let mut temp_file = match NamedTempFile::new_in(parent) {
            Ok(f) => f,
            Err(e) => {
                warn!(
                    "Failed to create tempfile for inspect cache save in {}: {e}",
                    parent.display()
                );
                return;
            }
        };
        let mut writer = std::io::BufWriter::new(&mut temp_file);
        let cache = CacheFile {
            version: CACHE_VERSION,
            entries: &*data_snapshot,
        };
        if let Err(e) = serde_json::to_writer(&mut writer, &cache) {
            warn!(
                "Failed to stream serialize inspect cache to {}: {e}",
                parent.display()
            );
            return;
        }
        if let Err(e) = writer.flush() {
            warn!(
                "Failed to flush inspect cache stream in {}: {e}",
                parent.display()
            );
            return;
        }
        drop(writer);
        let mut state = self.state.lock();
        // A clear since the snapshot must not be undone by writing the snapshot back.
        if state.clears != saved_clears {
            return;
        }
        if let Err(e) = temp_file.persist(&self.cache_file) {
            warn!(
                "Failed to atomically replace inspect cache at {}: {e}",
                self.cache_file.display()
            );
            return;
        }

        if state.revision == saved_revision {
            state.dirty = false;
        }
        state.last_save_ts = Some(Instant::now());
    }

    /// Empties the cache and deletes its file.
    pub fn clear(&self) {
        let mut state = self.state.lock();
        state.data = Arc::default();
        state.dirty = false;
        state.revision = 0;
        state.clears += 1;
        state.last_save_ts = None;
        let _ = std::fs::remove_file(&self.cache_file);
    }
}

impl Default for PersistentInspectCache {
    fn default() -> Self {
        Self::new(None, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_list_subtitle_files_matches_scan_assets_subs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in [
            "ep10.ass",
            "ep2.ass",
            "Ep3.ASS",
            "ep1.srt",
            "ep1.ass",
            "ep1.mkv",
            "cover.jpg",
            "notes.txt",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::write(dir.join("chapters.xml"), b"<?xml?><Chapters>").unwrap();
        std::fs::create_dir(dir.join("sub.ass")).unwrap();

        let scanned = scan_assets(dir, None);
        assert_eq!(scanned.chapters.len(), 1);
        assert_eq!(scanned.covers.len(), 1);
        let expected: Vec<PathBuf> = scanned.subs.iter().map(|s| s.path.clone()).collect();

        let listed = list_subtitle_files(dir);
        assert_eq!(listed, expected);
        // The equality above is circular (both use `dir_files` and `is_subtitle_ext`), so the
        // names are pinned too. No two tie in the sort, so the order does not hang on `read_dir`.
        let names: Vec<_> = listed
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            ["ep1.ass", "ep1.srt", "ep2.ass", "Ep3.ASS", "ep10.ass"]
        );
    }
}
