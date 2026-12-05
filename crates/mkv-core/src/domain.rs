//! Domain logic for episode identity, track scoring, language mapping, and fansub heuristics.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use serde::{Deserialize, Serialize};

// ─── DOMAIN TYPES ────────────────────────────────────────────────────────────

/// The Episode Type: an episode's place in a release. `as_str` is its identity key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum EpisodeType {
    #[default]
    Episode,
    Part,
    Ova,
    Special,
}

impl EpisodeType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Episode => "E",
            Self::Part => "P",
            Self::Ova => "OVA",
            Self::Special => "SP",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Episode => "EP",
            Self::Part => "Part",
            Self::Ova => "OVA",
            Self::Special => "SP",
        }
    }

    fn is_special_or_ova(&self) -> bool {
        matches!(self, Self::Ova | Self::Special)
    }
}

impl std::fmt::Display for EpisodeType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl From<&str> for EpisodeType {
    fn from(s: &str) -> Self {
        match s {
            "OVA" | "ova" => Self::Ova,
            "SP" | "sp" | "Special" | "special" => Self::Special,
            "P" | "p" | "Part" | "part" => Self::Part,
            _ => Self::Episode,
        }
    }
}

/// Episode Info: the season (empty when unknown), Episode Type, and episode number.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EpisodeInfo {
    pub season: String,
    pub ep_type: EpisodeType,
    pub ep: String,
}

impl EpisodeInfo {
    pub fn new(
        season: impl Into<String>,
        ep_type: impl Into<EpisodeType>,
        ep: impl Into<String>,
    ) -> Self {
        Self {
            season: season.into(),
            ep_type: ep_type.into(),
            ep: ep.into(),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemOutcome {
    Completed,
    Skipped,
    Error,
    Cancelled,
    Planned,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackProperties {
    #[serde(default)]
    pub codec_id: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub track_name: Option<String>,
    #[serde(default)]
    pub audio_channels: Option<u32>,
    #[serde(default)]
    pub pixel_dimensions: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MkvTrack {
    #[serde(default)]
    pub id: Option<u32>,
    #[serde(rename = "type")]
    pub track_type: String,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub properties: TrackProperties,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub id: u32,
    pub pos: u32,
    pub audio_idx: usize,
    pub lang: String,
    pub channels: u32,
    pub name: String,
    pub codec: String,
}

// ─── NATURAL SORTING ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum NaturalSortToken {
    Num(u64),
    Str(String),
}

static NATURAL_SORT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)").unwrap());

/// Key function for sorting paths naturally (e.g. EP2 before EP10).
pub fn natural_sort_key(text: &str) -> Vec<NaturalSortToken> {
    let mut tokens = Vec::new();
    let mut last_idx = 0;

    for mat in NATURAL_SORT_RE.find_iter(text) {
        if mat.start() > last_idx {
            let part = &text[last_idx..mat.start()];
            tokens.push(NaturalSortToken::Str(part.to_lowercase()));
        }
        if let Ok(num) = mat.as_str().parse::<u64>() {
            tokens.push(NaturalSortToken::Num(num));
        } else {
            tokens.push(NaturalSortToken::Str(mat.as_str().to_lowercase()));
        }
        last_idx = mat.end();
    }

    if last_idx < text.len() {
        tokens.push(NaturalSortToken::Str(text[last_idx..].to_lowercase()));
    }

    tokens
}

// ─── LANGUAGE AND MIME CONFIG ────────────────────────────────────────────────

const DIALOGUE_KEYWORDS: &[&str] = &[
    "full",
    "dialogue",
    "dialog",
    "main",
    "complete",
    "indo",
    "indonesia",
    "indonesian",
];

const KNOWN_LANG_TOKENS: &[&str] = &[
    "ind", "id", "eng", "en", "jpn", "ja", "und", "zho", "zh", "kor", "ko", "ara", "ar", "por",
    "pt", "spa", "es", "fra", "fr", "deu", "de", "ita", "it", "rus", "ru", "tha", "th", "vie",
    "vi", "msa", "ms",
];

pub const COVER_EXTENSIONS: &[&str] = &[".jpg", ".jpeg", ".png", ".webp", ".gif", ".avif"];
pub const FONT_EXTENSIONS: &[&str] = &[".ttf", ".ttc", ".otf", ".woff", ".woff2", ".eot"];

pub fn cover_mime(ext: &str) -> Option<&'static str> {
    match ext.to_lowercase().as_str() {
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".png" => Some("image/png"),
        ".webp" => Some("image/webp"),
        ".gif" => Some("image/gif"),
        ".avif" => Some("image/avif"),
        _ => None,
    }
}

pub fn font_mime(ext: &str) -> Option<&'static str> {
    match ext.to_lowercase().as_str() {
        ".ttf" | ".ttc" => Some("application/x-truetype-font"),
        ".otf" => Some("application/vnd.ms-opentype"),
        ".woff" => Some("application/font-woff"),
        ".woff2" => Some("font/woff2"),
        ".eot" => Some("application/vnd.ms-fontobject"),
        _ => None,
    }
}

pub fn lang_label(code: &str) -> &str {
    match code {
        "ind" | "id" => "Indonesian",
        "und" => "Undetermined",
        "eng" | "en" => "English",
        "jpn" | "ja" => "Japanese",
        _ => code,
    }
}

pub fn lang_mkv_tag(code: &str) -> &str {
    match code {
        "id" => "ind",
        "en" => "eng",
        "ja" => "jpn",
        _ => code,
    }
}

// ─── SUBTITLE SCORING TABLES ─────────────────────────────────────────────────

pub fn score_subtitle_category(language: &str, is_ass: bool) -> i32 {
    if is_ass {
        match language {
            "ind" => 12,
            "id" => 11,
            "und" => 10,
            "eng" => 9,
            "en" => 8,
            _ => 7,
        }
    } else {
        match language {
            "ind" => 6,
            "id" => 5,
            "und" => 4,
            "eng" => 3,
            "en" => 2,
            _ => 1,
        }
    }
}

// ─── NAMING & PATH HELPERS ───────────────────────────────────────────────────

static UNSAFE_FN_CHARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[/:*?"<>|\\]"#).unwrap());

const WINDOWS_RESERVED_DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_windows_reserved_device(stem: &str) -> bool {
    WINDOWS_RESERVED_DEVICES
        .iter()
        .any(|device| device.eq_ignore_ascii_case(stem))
}

pub fn safe_filename(name: &str) -> String {
    let file_name = Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let sanitized = UNSAFE_FN_CHARS.replace_all(&file_name, "_").into_owned();
    let base_name = if sanitized.trim().is_empty() || sanitized == "." || sanitized == ".." {
        "unnamed".to_string()
    } else {
        sanitized
    };

    let check_stem = base_name.split('.').next().unwrap_or(&base_name);
    if is_windows_reserved_device(check_stem) {
        format!("_{base_name}")
    } else {
        base_name
    }
}

/// Upper bound on any single mkvmerge/mkvextract/ffmpeg invocation.
pub const SUBPROCESS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1800);

/// Item error when the ADR-0011 I/O semaphore is closed: the item fails rather than
/// running without the disk-write limit.
pub(crate) const IO_GOVERNOR_CLOSED: &str =
    "I/O governor closed; refusing to run without the disk-write limit";

pub fn output_stem(base: &str, ep_type: &EpisodeType, ep: &str) -> String {
    if ep_type.is_special_or_ova() {
        format!("{}{ep}_{base}", ep_type.as_str())
    } else {
        base.to_string()
    }
}

/// `path` relative to `root`, compared lexically first and then by canonical form.
fn relative_to(path: &Path, root: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(root) {
        return Some(rel.to_path_buf());
    }
    let path = path.canonicalize().ok()?;
    let root = root.canonicalize().ok()?;
    path.strip_prefix(&root).ok().map(Path::to_path_buf)
}

pub fn resolve_output_dir(
    mkv_path: &Path,
    input_dir: &Path,
    out_override: Option<&Path>,
) -> PathBuf {
    let parent = mkv_path.parent().unwrap_or_else(|| Path::new("."));
    let Some(out_override) = out_override else {
        return parent.to_path_buf();
    };
    match relative_to(parent, input_dir) {
        Some(rel) => out_override.join(rel),
        None => out_override.to_path_buf(),
    }
}

pub fn seasons_match(mkv_season: &str, sub_season: &str) -> bool {
    if mkv_season.is_empty() || sub_season.is_empty() {
        true
    } else {
        mkv_season == sub_season
    }
}

/// Both seasons are known and equal: the closer kind of `seasons_match`. An unknown season on
/// either side only matches openly.
pub fn season_is_exact(mkv_season: &str, sub_season: &str) -> bool {
    !mkv_season.is_empty() && mkv_season == sub_season
}

pub fn ancestor_dirs(mkv_dir: &Path, root_input_dir: &Path) -> Vec<PathBuf> {
    let Some(rel) = relative_to(mkv_dir, root_input_dir) else {
        return vec![mkv_dir.to_path_buf()];
    };

    let mut result = vec![root_input_dir.to_path_buf()];
    let mut current = root_input_dir.to_path_buf();
    for component in rel.components() {
        current.push(component);
        result.push(current.clone());
    }
    result
}

// ─── SUBTITLE LANGUAGE DETECTION ─────────────────────────────────────────────

static OFFSET_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.\[[-+]?\d+(?:\.\d+)?s\]$").unwrap());

static BRACKET_LANG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\[(?:(ID|Ind|Indonesian|Indo)|(EN|ENG|English)|(JA|JPN|Japanese))\]").unwrap()
});

static LANG_BEFORE_TRACK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[_.]([a-zA-Z]{2,3})_track\d+").unwrap());

static LANG_AFTER_TRACK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"track\d+[_.]([a-zA-Z]{2,3})(?:$|[^a-zA-Z])").unwrap());

static LANG_PAREN_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(([a-zA-Z]{2,3})\)$").unwrap());

static LANG_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[._]([a-zA-Z]{2,3})$").unwrap());

pub fn detect_sub_lang(sub_stem: &str) -> String {
    let cleaned = OFFSET_TAG_RE.replace(sub_stem, "");

    if let Some(caps) = BRACKET_LANG_RE.captures(&cleaned) {
        if caps.get(1).is_some() {
            return "ind".to_string();
        }
        if caps.get(2).is_some() {
            return "eng".to_string();
        }
        if caps.get(3).is_some() {
            return "jpn".to_string();
        }
    }

    for (re, require_known) in [
        (&*LANG_BEFORE_TRACK_RE, false),
        (&*LANG_AFTER_TRACK_RE, false),
        (&*LANG_PAREN_SUFFIX_RE, false),
        (&*LANG_SUFFIX_RE, true),
    ] {
        if let Some(caps) = re.captures(&cleaned) {
            if let Some(mat) = caps.get(1) {
                let token = mat.as_str().to_lowercase();
                if !require_known || KNOWN_LANG_TOKENS.contains(&token.as_str()) {
                    return token;
                }
            }
        }
    }

    "und".to_string()
}

// ─── EPISODE PARSER ──────────────────────────────────────────────────────────

// The lone-digit season lookbehinds in SEASON_PATTERNS repeat the words of OVA_PATTERN,
// SPECIAL_PATTERN and the EP marker in EP_NUM_MARKER_RE; change them together.
static OVA_PATTERN: LazyLock<FancyRegex> =
    LazyLock::new(|| FancyRegex::new(r"(?i)(?<!\w)(OVA|OAD|ONA)(?=\d|\W|$)").unwrap());

static SPECIAL_PATTERN: LazyLock<FancyRegex> =
    LazyLock::new(|| FancyRegex::new(r"(?i)(?<!\w)(Specials?|SP)(?=\d|\W|$)").unwrap());

static SXXEXX_PATTERN: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(
        r"[Ss](\d{1,2})[Ee](\d{1,4}(?:\.\d{1,2}(?![0-9pib]))?)(?:-[Ee]?\d{1,4})?(?:[vV]\d+)?",
    )
    .unwrap()
});

static SXXPXX_PATTERN: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(
        r"[Ss](\d{1,2})[Pp](\d{1,4}(?:\.\d{1,2}(?![0-9pib]))?)(?:-[Pp]?\d{1,4})?(?:[vV]\d+)?",
    )
    .unwrap()
});

const YEAR_GUARD: &str = r"(?!(?:19|20)\d{2}(?!\d))";

// A revision suffix ("v2", "v10"), consumed whole before a marker's trailing boundary check.
// SXXEXX_PATTERN and SXXPXX_PATTERN spell it out, since they are not built with `format!`.
const REVISION_SUFFIX: &str = r"(?:[vV]\d+)?";

// Audio-channel layouts (1.0, 2.0, 2.1, 4.0, 4.1, 5.0, 5.1, 6.0, 6.1, 7.0, 7.1) that appear in
// standalone brackets ("[5.1]") or codec tags ("[AAC 2.0]", "[FLAC 5.1]").
const AUDIO_CHANNEL_GUARD: &str = r"(?!(?:1\.0|[24567]\.[01])(?![0-9]))";

// The 第 marker rejects a counter (期 季 部 巻 卷) right after its number, or after a space unless
// a kanji or kana other than 第 or の follows ("第07 季節のはじまり" and "第07 巻き戻し" are
// titles). TECH_NUM_RE repeats the counters without that title exception, which is harmless
// because this marker is searched first; change the counters together.
static EP_NUM_MARKER_RE: LazyLock<FancyRegex> = LazyLock::new(|| {
    let pattern = format!(
        r"(?i)(?<!\w)[-\u2013]\s*{YEAR_GUARD}(\d{{1,4}}(?:\.\d{{1,2}})?)(?:-\d{{1,4}})?(?:\s*(?:end|fin|final))?{REVISION_SUFFIX}(?![0-9a-zA-Z])|[\[(]{AUDIO_CHANNEL_GUARD}(\d{{1,3}}(?:\.\d{{1,2}})?)[\])]{REVISION_SUFFIX}|\b[Ee][Pp](?:isode)?\.?\s*(\d{{1,4}}(?:\.\d{{1,2}}(?![0-9pib]))?){REVISION_SUFFIX}\b|第\s*((?>\d{{1,4}}(?:\.\d{{1,2}}(?!\d))?))(?![0-9]|[期季部巻卷]|\s+[期季部巻卷](?:[第の]|(?![\p{{Han}}\p{{Hiragana}}\p{{Katakana}}])))"
    );
    FancyRegex::new(&pattern).unwrap()
});

static EP_NUM_FALLBACK_RE: LazyLock<FancyRegex> = LazyLock::new(|| {
    let pattern = format!(
        r"(?i)(?:^|[\s\])]){AUDIO_CHANNEL_GUARD}(\d{{1,3}}(?:\.\d{{1,2}})?)(?:\s*(?:end|fin|final))?{REVISION_SUFFIX}(?!\w)"
    );
    FancyRegex::new(&pattern).unwrap()
});

// A dash glued to the word before it ("Show-01", "One Piece-1089"). It ranks below every
// EP_NUM_MARKER_RE marker, so a title hyphen ("X-2") loses to a spaced dash ("X-2 - 05").
static COMPACT_DASH_RE: LazyLock<FancyRegex> = LazyLock::new(|| {
    let pattern = format!(
        r"(?i)(?<=\w)[-\u2013]\s*{YEAR_GUARD}{AUDIO_CHANNEL_GUARD}(\d{{1,4}}(?:\.\d{{1,2}})?)(?:\s*(?:end|fin|final))?{REVISION_SUFFIX}(?![0-9a-zA-Z])"
    );
    FancyRegex::new(&pattern).unwrap()
});

// Numbers that are never the episode: codec numbers after a space or hyphen ("H.264" normalizes
// to "H 264", "MPEG-4", "E-AC-3"), bit depths ("10-bit"), frame rates ("24fps", "23.976fps"),
// sample rates ("48 kHz", "44.1kHz", "48.0 kHz"), bitrates ("192 kbps", "1.5 Mbps", "12.5 Mbps",
// "[HEVC 12.5Mbps]"), resolutions ("720 x 480"), aspect ratios ("16:9", "2.39:1") and a season
// or volume counter ("第 2 期"). The bare-number fallback searches text with these blanked out;
// a spaced or compact dash ("- 01", "Show-01") and a qualifier's glued number reject a
// candidate that starts inside one and drop a fractional tail when a token starts right after
// "." ("Show-01.23.976fps" -> "01"). A fraction counts only as a standard rate, a
// one-nonzero-digit bitrate, a bitrate with a spaced unit, a bracketed/parenthesized bitrate
// (`is_tech_token_in_context` detects the bitrate branch by its `bps` suffix) or an aspect ratio,
// so in "01.24fps", "01.48kHz" or "Show.12.5Mbps" the episode stays. Keep its single-digit codec
// words (AC, EAC, MPEG, MP) and "bit" in sync with the lone-digit season guards in
// SEASON_PATTERNS, and its counters in sync with the 第 marker in EP_NUM_MARKER_RE.
static TECH_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:h[\s-]+26[45]|mpeg[\s-]+[24]|e?ac[\s-]+3|mp[\s-]+[34]|(?:8|10|12|16|24|32)[\s-]?bits?|(?:23\.976|29\.970?|47\.952|59\.940?|119\.88|\d{1,3})\s*fps|(?:22\.05|44\.1|88\.2|176\.4|\d{1,3}(?:\.0)?)\s*k?hz|\d{1,5}(?:\.\d{1,2})?\s*[km]bps|\d{3,4}\s*[x×]\s*\d{3,4}|\d{1,2}(?:\.\d{1,2})?:\d{1,2})\b|第\s*\d{1,4}\s*[期季部巻卷]",
    )
    .unwrap()
});

static SEASON_PATTERNS: LazyLock<Vec<FancyRegex>> = LazyLock::new(|| {
    vec![
        FancyRegex::new(r"(?i)[Ss]eason\s*(\d{1,2})").unwrap(),
        FancyRegex::new(r"\bS(\d{1,2})\b(?![EePp])").unwrap(),
        // A lone digit between two words, unless the word before it is one of the parser's own
        // marker words ("Ep 5", "OVA 3", "Special 2") or a dot-split codec ("AC.3", "EAC.3",
        // "MPEG.2", "MP.4"), or the digit is a bit depth ("FLAC 8 bit"). Keep marker words in
        // sync with OVA_PATTERN, SPECIAL_PATTERN and EP_NUM_MARKER_RE, and codec words and the
        // bit-depth guard with TECH_NUM_RE.
        FancyRegex::new(concat!(
            r"(?i)(?<=[a-z])(?<!\bep)(?<!\bepisode)(?<!\bova)(?<!\boad)(?<!\bona)",
            r"(?<!\bspecial)(?<!\bspecials)(?<!\bsp)(?<!\bac)(?<!\beac)(?<!\bmpeg)(?<!\bmp)",
            r"\s+(\d{1})\s+(?=[a-z])(?!bits?\b)",
        ))
        .unwrap(),
    ]
});

static TYPED_EP_GLUED: LazyLock<FancyRegex> = LazyLock::new(|| {
    let pattern = format!(
        r"(?i)^\s*{YEAR_GUARD}{AUDIO_CHANNEL_GUARD}(\d{{1,4}}(?:\.\d{{1,2}})?){REVISION_SUFFIX}(?![0-9a-zA-Z])"
    );
    FancyRegex::new(&pattern).unwrap()
});

fn format_ep(val: &str) -> String {
    if let Some((int_part, frac_part)) = val.split_once('.') {
        let int_val: u32 = int_part.parse().unwrap_or(0);
        format!("{:02}.{}", int_val, frac_part)
    } else {
        let int_val: u32 = val.parse().unwrap_or(0);
        format!("{:02}", int_val)
    }
}

/// Whether byte span `start..end` lies inside a matched `[...]` or `(...)` pair in `text`.
fn in_brackets(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    [(b'[', b']'), (b'(', b')')]
        .into_iter()
        .any(|(open, close)| {
            let mut depth = 0usize;
            for &b in &bytes[..start] {
                if b == open {
                    depth += 1;
                } else if b == close {
                    depth = depth.saturating_sub(1);
                }
            }
            if depth == 0 {
                return false;
            }
            let mut nested = 0usize;
            for &b in &bytes[end..] {
                if b == open {
                    nested += 1;
                } else if b == close {
                    if nested == 0 {
                        return true;
                    }
                    nested -= 1;
                }
            }
            false
        })
}

/// Whether a `TECH_NUM_RE` match `m` (at `offset + m.start()..offset + m.end()` in `full`)
/// counts as a technical token. Outside `[...]`/`(...)`, an unspaced decimal bitrate whose whole
/// part is not a single nonzero digit (`Show.12.5Mbps`, `Show.01.5Mbps`) is not consumed whole so
/// the leading number stays the episode; inside brackets/parens (`Show 07 [HEVC 12.5Mbps]`) or
/// with a spaced unit (`Show 12.5 Mbps`), the whole bitrate counts.
fn is_tech_token_in_context(full: &str, offset: usize, m: regex::Match<'_>) -> bool {
    let s = m.as_str();
    let bytes = s.as_bytes();
    if bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b"bps") {
        if let Some((int_part, rest)) = s.split_once('.') {
            let has_space = rest.chars().any(char::is_whitespace);
            let single_nonzero =
                int_part.len() == 1 && matches!(int_part.as_bytes()[0], b'1'..=b'9');
            if !has_space && !single_nonzero {
                return in_brackets(full, offset + m.start(), offset + m.end());
            }
        }
    }
    true
}

/// Checks `num` (captured in `&full[offset..]`) against technical tokens there without blanking,
/// so the character before a dash keeps its meaning (`Show H.264-05`) and removing a token never
/// moves a number next to a qualifier (`Special H.264 02`). Returns `None` when `num` starts
/// inside a token (`SP10-bit`, `Show-10-bit`, `AC-3`), strips the fractional tail when a token
/// starts right after `.` (`Show-01.23.976fps`, `Show OVA01.23.976fps` -> `"01"`), and otherwise
/// returns `num` as captured (`Show-12.5` -> `"12.5"`).
fn strip_tech_overlap<'a>(
    full: &'a str,
    offset: usize,
    num: fancy_regex::Match<'a>,
) -> Option<&'a str> {
    let slice = &full[offset..];
    let start = num.start();
    let end = num.end();
    for t in TECH_NUM_RE.find_iter(slice) {
        if t.end() <= start {
            continue;
        }
        if t.start() >= end {
            break;
        }
        if !is_tech_token_in_context(full, offset, t) {
            continue;
        }
        if t.start() <= start {
            return None;
        }
        return slice[start..t.start()].strip_suffix('.');
    }
    Some(num.as_str())
}

/// The first episode marker in `text` at or after byte `from`, else the first compact dash number
/// there, formatted as an episode number; a spaced or compact dash number must lie outside a
/// technical token. The text before `from` still counts as left context, so the `-` in "OVA-5.1" is a compact dash, not a spaced one.
fn marker_ep(text: &str, from: usize) -> Option<String> {
    let mut pos = from;
    while let Ok(Some(caps)) = EP_NUM_MARKER_RE.captures_from_pos(text, pos) {
        let num = (1..caps.len()).find_map(|i| caps.get(i))?;
        // Only the spaced dash (group 1) is checked against technical tokens ("Show-01 - 10-bit"):
        // a bracket or `EP` marker names its number outright, and TECH_NUM_RE lacks the 第
        // marker's title exception ("第07 季節のはじまり").
        if caps.get(1).is_none() {
            return Some(format_ep(num.as_str()));
        }
        if let Some(ep) = strip_tech_overlap(text, 0, num) {
            return Some(format_ep(ep));
        }
        pos = caps.get(0)?.end();
    }
    let mut pos = from;
    while let Ok(Some(caps)) = COMPACT_DASH_RE.captures_from_pos(text, pos) {
        let num = caps.get(1)?;
        if let Some(ep) = strip_tech_overlap(text, 0, num) {
            return Some(format_ep(ep));
        }
        pos = caps.get(0)?.end();
    }
    None
}

/// The last bare number in `&full[from..]` outside a technical token, formatted as an episode
/// number. Bare numbers are whole words, so the tokens are blanked out first: "01.44.1kHz" reads
/// as "01", while `full` preserves bracket context for unspaced decimal bitrates.
fn last_fallback_ep(full: &str, from: usize) -> Option<String> {
    let slice = &full[from..];
    let blanked = TECH_NUM_RE.replace_all(slice, |caps: &regex::Captures<'_>| {
        let m = caps.get(0).unwrap();
        if is_tech_token_in_context(full, from, m) {
            " "
        } else {
            &slice[m.start()..m.end()]
        }
    });
    EP_NUM_FALLBACK_RE
        .captures_iter(blanked.as_ref())
        .flatten()
        .filter_map(|m| m.get(1).map(|v| v.as_str()))
        .last()
        .map(format_ep)
}

/// Matches `pattern` in `name` and extracts its episode number. When `has_marker` is true, the
/// qualifier only counts if a glued episode number (`OVA 01`) or another marker (`OVA - 01`,
/// `OVA[03]`) follows one of its matches; otherwise it is episode-title text (`Show - 07 - Special
/// Service`). A glued number on any match wins over a marker after an earlier one, and a number
/// inside a technical token is never a glued number (`Special 10-bit`, `SP10-bit`).
fn parse_typed_ep(name: &str, pattern: &FancyRegex, has_marker: bool) -> Option<String> {
    let ends: Vec<usize> = pattern.find_iter(name).flatten().map(|m| m.end()).collect();
    let first_end = *ends.first()?;

    for &end in &ends {
        // Tokens are searched from the qualifier's end, so "SP10-bit" still sees "10-bit".
        let remainder = &name[end..];
        if let Ok(Some(caps)) = TYPED_EP_GLUED.captures(remainder) {
            if let Some(val) = caps.get(1) {
                if let Some(ep) = strip_tech_overlap(name, end, val) {
                    return Some(format_ep(ep));
                }
            }
        }
    }

    // The first match's markers include every later match's.
    if let Some(ep) = marker_ep(name, first_end) {
        return Some(ep);
    }

    if has_marker {
        return None;
    }

    Some(last_fallback_ep(name, first_end).unwrap_or_else(|| "00".to_string()))
}

pub fn parse_episode(name: &str) -> Option<EpisodeInfo> {
    let without_offset = OFFSET_TAG_RE.replace(name, "");
    let normalized = without_offset.replace('_', " ");

    // A '.' that is not a decimal point becomes a space.
    let mut norm_bytes = normalized.into_bytes();
    for i in 0..norm_bytes.len() {
        if norm_bytes[i] == b'.' {
            let prev_digit = i > 0 && norm_bytes[i - 1].is_ascii_digit();
            let next_digit = i + 1 < norm_bytes.len() && norm_bytes[i + 1].is_ascii_digit();
            if !(prev_digit && next_digit) {
                norm_bytes[i] = b' ';
            }
        }
    }
    let mut normalized = String::from_utf8(norm_bytes).unwrap_or_default();

    let mut season = String::new();
    for pat in SEASON_PATTERNS.iter() {
        if let Ok(Some(caps)) = pat.captures(&normalized) {
            if let Some(m) = caps.get(1) {
                if let Ok(s_num) = m.as_str().parse::<u32>() {
                    season = s_num.to_string();
                    let match_range = caps.get(0).unwrap().range();
                    // A space, not nothing, so the neighbours are never glued together.
                    normalized = format!(
                        "{} {}",
                        &normalized[..match_range.start],
                        &normalized[match_range.end..]
                    );
                    break;
                }
            }
        }
    }

    // An explicit SxxExx/SxxPxx wins over the OVA/Special type qualifiers, which can match an
    // ordinary word in the episode title ("S01E07 - Special Service").
    if let Ok(Some(caps)) = SXXEXX_PATTERN.captures(&normalized) {
        let s_num: u32 = caps.get(1).unwrap().as_str().parse().unwrap_or(0);
        let ep = format_ep(caps.get(2).unwrap().as_str());
        return Some(EpisodeInfo::new(
            s_num.to_string(),
            EpisodeType::Episode,
            ep,
        ));
    }

    if let Ok(Some(caps)) = SXXPXX_PATTERN.captures(&normalized) {
        let s_num: u32 = caps.get(1).unwrap().as_str().parse().unwrap_or(0);
        let ep = format_ep(caps.get(2).unwrap().as_str());
        return Some(EpisodeInfo::new(s_num.to_string(), EpisodeType::Part, ep));
    }

    // A type qualifier counts when there is no episode marker, or when a glued episode number
    // ("OVA 01") or another marker ("OVA - 01", "OVA[03]", "OVA-01") follows it; a bare fallback
    // number later in the remainder is not a marker.
    let marker = marker_ep(&normalized, 0);
    let has_marker = marker.is_some();

    if let Some(ep) = parse_typed_ep(&normalized, &OVA_PATTERN, has_marker) {
        return Some(EpisodeInfo::new(season, EpisodeType::Ova, ep));
    }

    if let Some(ep) = parse_typed_ep(&normalized, &SPECIAL_PATTERN, has_marker) {
        return Some(EpisodeInfo::new(season, EpisodeType::Special, ep));
    }

    if let Some(ep) = marker {
        return Some(EpisodeInfo::new(season, EpisodeType::Episode, ep));
    }

    if let Some(ep) = last_fallback_ep(&normalized, 0) {
        return Some(EpisodeInfo::new(season, EpisodeType::Episode, ep));
    }

    None
}

// ─── TRACK SELECTION & HEURISTICS ────────────────────────────────────────────

static SPLIT_WORDS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s\-_]+").unwrap());

pub fn is_dialogue_track(name: &str) -> bool {
    let lower = name.to_lowercase();
    SPLIT_WORDS_RE
        .split(&lower)
        .any(|token| DIALOGUE_KEYWORDS.contains(&token))
}

/// Picks the embedded subtitle track to use, returning its track ID and language.
pub fn select_best_subtitle_track(
    tracks: &[MkvTrack],
    codec_filter: Option<&HashSet<String>>,
) -> Option<(u32, String)> {
    tracks
        .iter()
        .filter(|t| t.track_type == "subtitles")
        .filter_map(|t| {
            let tid = t.id?;
            let codec_id = t
                .properties
                .codec_id
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            if codec_filter.is_some_and(|filter| !filter.contains(&codec_id)) {
                return None;
            }
            let language = t.properties.language.as_deref().unwrap_or("und");
            let is_dialogue = is_dialogue_track(t.properties.track_name.as_deref().unwrap_or(""));
            let score = score_subtitle_category(language, codec_id == "s_text/ass");
            Some(((score, is_dialogue, Reverse(tid)), tid, language))
        })
        .max_by_key(|(key, ..)| *key)
        .map(|(_, tid, language)| (tid, language.to_string()))
}

static COMMENTARY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(comment(?:s|ary|aries)?|audio\s+description|ad|extension)\b").unwrap()
});

/// Ranks an audio track for `select_audio_track`; higher is better.
fn audio_score(track: &AudioTrack, video_pos: u32) -> i32 {
    let is_ja = track.lang.starts_with("ja") || track.lang.starts_with("jpn");
    let is_und = track.lang == "und";
    let is_stereo = track.channels == 2;
    let is_dialogue = is_dialogue_track(&track.name);

    if is_ja && is_stereo && is_dialogue {
        10
    } else if is_ja && is_stereo {
        9
    } else if is_ja {
        8
    } else if is_und && is_stereo && is_dialogue {
        7
    } else if is_und && is_stereo {
        6
    } else if is_und {
        5
    } else if is_stereo {
        4
    } else if track.pos > video_pos {
        3
    } else {
        1
    }
}

/// Picks the audio track to keep, preferring Japanese, then undetermined, then stereo.
///
/// Commentary tracks are considered only when every track looks like commentary.
pub fn select_audio_track(audio_tracks: &[AudioTrack], video_pos: u32) -> Option<AudioTrack> {
    let is_primary = |t: &AudioTrack| !COMMENTARY_RE.is_match(&t.name);
    let is_fallback_pool = !audio_tracks.iter().any(is_primary);

    audio_tracks
        .iter()
        .filter(|&t| is_fallback_pool || is_primary(t))
        .max_by_key(|t| (audio_score(t, video_pos), Reverse(t.pos)))
        .cloned()
}

/// Builds the error returned when a promotion's rollback rename fails, naming both paths
/// so the orphaned backup can be located by hand.
fn rollback_error(
    final_path: &Path,
    backup_path: &Path,
    rb_err: &std::io::Error,
) -> std::io::Error {
    std::io::Error::other(format!(
        "Failed to replace destination '{}' and rollback failed ({rb_err}); backup preserved at '{}'",
        final_path.display(),
        backup_path.display()
    ))
}

/// Process-unique token for naming temporary and backup files.
pub fn unique_file_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{pid}.{nanos}.{seq}")
}

/// True when a failed `rename` means the two paths sit on different devices, which is the
/// main condition under which a copy can succeed where the rename did not.
///
/// Recognizes `ErrorKind::CrossesDevices` plus the raw code for `EXDEV` (18, Linux/BSD) and
/// `ERROR_NOT_SAME_DEVICE` (17, Windows), which not every platform surfaces as a typed
/// kind. The codes are platform-scoped: 18 is `ERROR_NO_MORE_FILES` on Windows, and 17 is
/// not a device error off it.
///
/// This classifies the error; it does not prove a copy would help. A copy could still rescue
/// some source-side failures that this rejects (see `promote_file`).
fn is_cross_device_rename(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::CrossesDevices
        || (cfg!(not(windows)) && err.raw_os_error() == Some(18))
        || (cfg!(windows) && err.raw_os_error() == Some(17))
}

/// True when `meta` (from `symlink_metadata`) represents a directory entry that must not be
/// moved aside or removed as a file: a directory on every platform, plus a Windows directory
/// symlink or NTFS junction, which `symlink_metadata` reports as `is_symlink_dir` and
/// `remove_file` cannot remove.
fn is_directory_entry(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        meta.is_dir() || meta.file_type().is_symlink_dir()
    }
    #[cfg(not(windows))]
    {
        meta.is_dir()
    }
}

/// Replaces an existing non-directory `final_path` with same-filesystem `src` by moving
/// `final_path` to a sibling `.bak.<token>` first and rolling it back if the second rename fails.
///
/// Leaves directories untouched and returns `rename_err` whenever replacement does not succeed
/// (except when rollback itself fails, which returns `rollback_error`).
fn replace_with_backup(
    src: &Path,
    final_path: &Path,
    rename_err: std::io::Error,
) -> Result<(), std::io::Error> {
    if final_path
        .symlink_metadata()
        .is_ok_and(|m| !is_directory_entry(&m))
    {
        let backup_path = final_path.with_extension(format!("bak.{}", unique_file_token()));
        if std::fs::rename(final_path, &backup_path).is_ok() {
            if std::fs::rename(src, final_path).is_ok() {
                let _ = std::fs::remove_file(&backup_path);
                return Ok(());
            } else if let Err(rb_err) = std::fs::rename(&backup_path, final_path) {
                return Err(rollback_error(final_path, &backup_path, &rb_err));
            }
        }
    }
    Err(rename_err)
}

/// Atomically moves `staged` onto `final_path`, creating the parent directory. An existing
/// non-directory destination is replaced via a backup-and-rollback rename when the native
/// `rename` cannot replace it; directories are never moved aside or replaced and return an
/// error. Windows junctions and directory symlinks are never moved aside either, though
/// `std::fs::rename` itself replaces a junction (never its target), as it replaces a Unix
/// symlink. The directory check runs just before the backup rename, so it does not guard
/// against another process swapping a directory in between.
///
/// Only a device-boundary failure (see `is_cross_device_rename`) falls back to copying into
/// a temporary sibling of `final_path` and renaming it into place; a directory at `final_path`
/// is rejected before copying with `IsADirectory`. Other rename failures — a missing source, a
/// directory destination, or a destination locked by an antivirus or indexer — return the
/// rename error rather than duplicating a multi-gigabyte payload to fail the same way.
///
/// Consequence: `rename(2)` needs write permission on *both* parents, so a staged file in a
/// read-only directory is refused even though a copy could have read it. Callers stage
/// inside directories this process creates: `extract` and `remux` use
/// `tempdir_in(<destination>)`, font promotion `<fonts_dir>/.font_staging` (ADR-0013,
/// Amendment 2).
pub fn promote_file(staged: &Path, final_path: &Path) -> Result<(), std::io::Error> {
    let parent = final_path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;

    let rename_err = match std::fs::rename(staged, final_path) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };

    if !is_cross_device_rename(&rename_err) {
        // The destination may exist and not have been replaced: try moving a non-directory
        // aside, put `staged` in its place, and roll back if that fails.
        // Not a device boundary: a copy would usually fail the same way, so report the
        // rename error.
        return replace_with_backup(staged, final_path, rename_err);
    }

    // Linux `rename(2)` reports `EXDEV` before `EISDIR`, so reject a directory target before
    // copying a potentially multi-gigabyte payload across filesystems.
    if final_path
        .symlink_metadata()
        .is_ok_and(|m| is_directory_entry(&m))
    {
        return Err(std::io::Error::from(std::io::ErrorKind::IsADirectory));
    }

    // Fallback across filesystem boundaries: copy to a temporary sibling file in final_path's
    // parent directory first, then rename over final_path to guarantee atomic replacement.
    let temp_sibling = parent.join(format!(".tmp_promote_{}", unique_file_token()));
    if let Err(e) = std::fs::copy(staged, &temp_sibling) {
        let _ = std::fs::remove_file(&temp_sibling);
        return Err(e);
    }

    let rename_result = match std::fs::rename(&temp_sibling, final_path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let res = replace_with_backup(&temp_sibling, final_path, err);
            if res.is_err() {
                let _ = std::fs::remove_file(&temp_sibling);
            }
            res
        }
    };

    if rename_result.is_ok() {
        let _ = std::fs::remove_file(staged);
    }
    rename_result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins which rename failures are eligible for the copy fallback.
    ///
    /// The control flow that consults this is not observable from an integration test (see
    /// `test_promote_file_cross_device_copy`), so this is where a widening or narrowing of
    /// the rule would surface: an unrelated `ErrorKind` admitted here would send every
    /// such failure to a whole-payload copy.
    #[test]
    fn test_is_cross_device_rename_classifies_only_device_boundaries() {
        let raw = std::io::Error::from_raw_os_error;

        // Device boundaries, each raw code scoped to the platform that defines it: 18 is
        // EXDEV on Linux/BSD but ERROR_NO_MORE_FILES on Windows, and 17 is
        // ERROR_NOT_SAME_DEVICE on Windows but unrelated elsewhere.
        if cfg!(windows) {
            assert!(is_cross_device_rename(&raw(17)));
            assert!(
                !is_cross_device_rename(&raw(18)),
                "ERROR_NO_MORE_FILES must not trigger a whole-payload copy"
            );
        } else {
            assert!(is_cross_device_rename(&raw(18)));
            assert!(
                !is_cross_device_rename(&raw(17)),
                "ERROR_NOT_SAME_DEVICE must not count off Windows"
            );
        }
        assert!(is_cross_device_rename(&std::io::Error::from(
            std::io::ErrorKind::CrossesDevices,
        )));

        // Failures a copy generally cannot rescue, by raw code and by kind. ENOENT and
        // ENOTDIR are source-side, and `fs::copy` opens the source first. EACCES and EPERM
        // are the locked-destination case that motivated the gate.
        for code in [2, 20, 13, 1] {
            assert!(
                !is_cross_device_rename(&raw(code)),
                "raw OS error {code} must not reach the copy fallback"
            );
        }
        for kind in [
            std::io::ErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::AlreadyExists,
            std::io::ErrorKind::InvalidInput,
        ] {
            assert!(
                !is_cross_device_rename(&std::io::Error::from(kind)),
                "{kind:?} must not reach the copy fallback"
            );
        }
    }
}
