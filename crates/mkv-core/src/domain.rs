//! Domain logic for episode identity, track scoring, language mapping, and fansub heuristics.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::language::{self, canonical};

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
    pub language_ietf: Option<String>,
    #[serde(default)]
    pub flag_commentary: bool,
    #[serde(default)]
    pub flag_visual_impaired: bool,
    #[serde(default)]
    pub track_name: Option<String>,
    #[serde(default)]
    pub audio_channels: Option<u32>,
    #[serde(default)]
    pub pixel_dimensions: Option<String>,
}

impl TrackProperties {
    /// RFC 9559 gives LanguageIETF precedence. Keep untagged fansub tracks unknown.
    pub(crate) fn language_tag(&self) -> Option<&str> {
        self.language_ietf
            .as_deref()
            .or(self.language.as_deref())
            .filter(|tag| !tag.is_empty())
    }

    pub fn language(&self) -> &str {
        self.language_tag().unwrap_or("und")
    }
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
    pub commentary: bool,
    pub visual_impaired: bool,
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
    if code.is_empty() || code.eq_ignore_ascii_case("und") {
        "Undetermined"
    } else {
        language::label(code).unwrap_or(code)
    }
}

pub fn lang_mkv_tag(code: &str) -> &str {
    if code.contains('-') {
        code
    } else {
        canonical(code).unwrap_or(code)
    }
}

// ─── SUBTITLE SCORING TABLES ─────────────────────────────────────────────────

pub fn score_subtitle_category(language: &str, is_ass: bool) -> i32 {
    let primary = language.split('-').next().unwrap().to_ascii_lowercase();
    let rank = match primary.as_str() {
        "ind" => 6,
        "id" => 5,
        "und" => 4,
        "eng" => 3,
        "en" => 2,
        _ => 1,
    };
    if is_ass {
        rank + 6
    } else {
        rank
    }
}

// ─── NAMING & PATH HELPERS ───────────────────────────────────────────────────

/// Names Windows refuses whatever the extension. Font and subtitle names come from downloaded MKVs.
const WINDOWS_DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub fn safe_filename(name: &str) -> String {
    let file_name = Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let sanitized = file_name.replace(['/', ':', '*', '?', '"', '<', '>', '|', '\\'], "_");
    if sanitized.trim().is_empty() || sanitized == "." || sanitized == ".." {
        return "unnamed".to_string();
    }
    let stem = sanitized.split('.').next().unwrap_or_default();
    if WINDOWS_DEVICES
        .iter()
        .any(|device| device.eq_ignore_ascii_case(stem))
    {
        format!("_{sanitized}")
    } else {
        sanitized
    }
}

/// Upper bound on any single mkvmerge/mkvextract/ffmpeg invocation.
pub const SUBPROCESS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1800);

pub fn output_stem(base: &str, ep_type: &EpisodeType, ep: &str) -> String {
    if ep_type.is_special_or_ova() {
        format!("{}{ep}_{base}", ep_type.as_str())
    } else {
        base.to_string()
    }
}

/// `path` relative to `root`, compared lexically first and then by canonical form.
pub(crate) fn relative_to(path: &Path, root: &Path) -> Option<PathBuf> {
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

// Bare suffixes also carry release markers such as .hi (hearing impaired) and .fin.
const BARE_LANGS: &[&str] = &[
    "ind", "id", "eng", "en", "jpn", "ja", "und", "zho", "chi", "zh", "kor", "ko", "ara", "ar",
    "por", "pt", "spa", "es", "fra", "fre", "fr", "deu", "ger", "de", "ita", "it", "rus", "ru",
    "tha", "th", "vie", "vi", "msa", "may", "ms", "fi", "hin", "nld", "dut", "nl", "swe", "sv",
    "nor", "no", "dan", "da", "pol", "pl", "heb", "he", "tur", "tr", "ell", "gre", "el", "ces",
    "cze", "cs", "hun", "hu", "ukr", "uk", "ron", "rum", "ro", "fas", "per", "fa", "fil", "tgl",
    "tl", "ben", "bn", "urd", "ur",
];

static LANG_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[._])(?:(track\d+)[._])?([a-z]{2,3}(?:-[a-z0-9]{1,8})*)(_track\d+)?")
        .unwrap()
});

static BRACKET_LANG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\[\]]+)\]|\(([^()]+)\)").unwrap());

// Only accept tag-shaped filename tokens, not release labels like [Hi-Res] or [CR-WEB].
static FILENAME_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^[a-z]{2,3}(?:-[a-z]{4})?(?:-[a-z]{2}|-[0-9]{3})?",
        r"(?:-[a-z0-9]{5,8}|-[0-9][a-z0-9]{3})*(?:-[a-z0-9](?:-[a-z0-9]{2,8})+)*$",
    ))
    .unwrap()
});

fn filename_code(tag: &str) -> Option<&'static str> {
    if FILENAME_TAG_RE.is_match(tag) {
        canonical(tag)
    } else {
        None
    }
}

/// Share the same language boundaries between indexing and detection so numeric regions
/// like es-419 cannot become the episode number.
pub(crate) fn subtitle_parts(stem: &str) -> (Cow<'_, str>, &str) {
    let stem = OFFSET_TAG_RE
        .find(stem)
        .map_or(stem, |m| &stem[..m.start()]);
    let without_tag = |full: regex::Match<'_>| {
        let before = &stem[..full.start()];
        let after = &stem[full.end()..];
        if after.is_empty() {
            Cow::Borrowed(before)
        } else {
            Cow::Owned(format!("{before} {after}"))
        }
    };
    for caps in LANG_SUFFIX_RE.captures_iter(stem) {
        let full = caps.get(0).unwrap();
        let tag = caps.get(2).unwrap().as_str();
        let structured = caps.get(1).is_some() || caps.get(3).is_some() || tag.contains('-');
        let tail = &stem[full.end()..];
        if !(tail.is_empty() || structured && tail.starts_with(['.', '_', ' '])) {
            continue;
        }
        let recognized = if structured {
            filename_code(tag).is_some() || tag.eq_ignore_ascii_case("und")
        } else {
            BARE_LANGS.iter().any(|code| tag.eq_ignore_ascii_case(code))
        };
        if recognized {
            return (without_tag(full), tag);
        }
    }
    let mut result = (Cow::Borrowed(stem), "und");
    for caps in BRACKET_LANG_RE.captures_iter(stem) {
        let full = caps.get(0).unwrap();
        // A leading [CR] marks a Crunchyroll release. A trailing [cr] still means Cree.
        if full.start() == 0 && stem.starts_with("[CR] ") {
            continue;
        }
        let tag = caps.get(1).or_else(|| caps.get(2)).unwrap().as_str().trim();
        let language = if let Some(code) = filename_code(tag) {
            if tag.contains('-') || caps.get(2).is_some() {
                tag
            } else {
                code
            }
        } else if tag.eq_ignore_ascii_case("indo") {
            "ind"
        } else if let Some(code) = language::named(tag) {
            code
        } else {
            continue;
        };
        result = (without_tag(full), language);
    }
    result
}

pub fn detect_sub_lang(sub_stem: &str) -> String {
    let (_, tag) = subtitle_parts(sub_stem);
    if tag.contains('-') {
        tag.to_string()
    } else {
        tag.to_ascii_lowercase()
    }
}

// ─── EPISODE PARSER ──────────────────────────────────────────────────────────

static OVA_PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(OVA|OAD|ONA)").unwrap());

static SPECIAL_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(Specials?|SP)").unwrap());

static SXXEXX_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)S(\d{1,2})E(\d{1,4})(?:\.(\d+))?(?:-[Ee]?\d{1,4})?(?:[vV]\d+)?").unwrap()
});

static SXXPXX_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)S(\d{1,2})P(\d{1,4})(?:\.(\d+))?(?:-[Pp]?\d{1,4})?(?:[vV]\d+)?").unwrap()
});

static SEASON_WORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)season\s*(\d{1,2})").unwrap());

static SEASON_SHORT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bS(\d{1,2})\b").unwrap());

static LONE_DIGIT_SEASON_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b([\p{L}0-9]*\p{L})\s+(\d)\s+([a-z]+)\b").unwrap());

// Episode markers in priority order (leftmost match wins):
// 1: spaced dash (`- 01`), 2: bracketed (`[01]`/`(01)`), 3(+4): `EP01`, 5: CJK `第01`.
static EP_NUM_MARKER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)[-\u2013]\s*(\d{1,4}(?:\.\d{1,2})?)(?:-\d{1,4})?(?:\s*(?:end|fin|final)(?:[vV]\d+)?\b)?(?:[vV]\d+)?",
        r"|[\[(](\d{1,3}(?:\.\d{1,2})?)[\])](?:[vV]\d+)?",
        r"|\bep(?:isode)?\.?\s*(\d{1,4})(?:\.(\d{1,2}))?(?:[vV]\d+)?\b",
        r"|第\s*(\d{1,4}(?:\.\d{1,2})?)",
    ))
    .unwrap()
});

// A season/volume counter after a `第` number, glued or spaced. A spaced counter that starts a
// title word ("第07 季節のはじまり") is not one: it is followed by kanji or kana other than 第/の.
static CJK_COUNTER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[期季部巻卷]|\s+[期季部巻卷](?:[第の]|$|[^\p{Han}\p{Hiragana}\p{Katakana}]))")
        .unwrap()
});

// Compact dash glued to the word before it ("Show-01"); ranks below spaced markers.
static COMPACT_DASH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[-\u2013]\s*(\d{1,4}(?:\.\d{1,2})?)(?:\s*(?:end|fin|final)(?:[vV]\d+)?\b)?(?:[vV]\d+)?")
        .unwrap()
});

static EP_NUM_FALLBACK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s\])])(\d{1,3}(?:\.\d{1,2})?)(?:\s*(?:end|fin|final)(?:[vV]\d+)?\b)?(?:[vV]\d+)?")
        .unwrap()
});

static TYPED_EP_GLUED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(\d{1,4}(?:\.\d{1,2})?)(?:[vV]\d+)?").unwrap());

// Technical numbers (codecs, bit depths, frame/sample rates, bitrates, resolutions, ratios, CJK season counters).
static TECH_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:h[\s-]+26[45]|mpeg[\s-]+[24]|e?ac[\s-]+3|mp[\s-]+[34]|(?:8|10|12|16|24|32)[\s-]?bits?|(?:23\.976|29\.970?|47\.952|59\.940?|119\.88|\d{1,3})\s*fps|(?:22\.05|44\.1|88\.2|176\.4|\d{1,3}(?:\.0)?)\s*k?hz|\d{1,5}(?:\.\d{1,2})?\s*[km]bps|\d{3,4}\s*[x×]\s*\d{3,4}|\d{1,2}(?:\.\d{1,2})?:\d{1,2})\b|第\s*\d{1,4}\s*[期季部巻卷]",
    )
    .unwrap()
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

fn is_year(num: &str) -> bool {
    let int = num.split('.').next().unwrap_or(num);
    int.len() == 4 && matches!(int.parse::<u32>(), Ok(1900..=2099))
}

fn is_audio_channel(num: &str) -> bool {
    matches!(
        num,
        "1.0" | "2.0" | "2.1" | "4.0" | "4.1" | "5.0" | "5.1" | "6.0" | "6.1" | "7.0" | "7.1"
    )
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn next_char_is_alnum(text: &str, byte_idx: usize) -> bool {
    text[byte_idx..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
}

fn next_char_is_word(text: &str, byte_idx: usize) -> bool {
    text[byte_idx..].chars().next().is_some_and(is_word_char)
}

/// Joins integer and optional decimal parts for `SxxExx`/`SxxPxx`/`EP`, rejecting fractional
/// tails that belong to resolutions or bit depths (e.g. `S01E01.1080p`, `S01E01.10bit`).
fn format_dotted_ep(int_part: &str, frac: Option<regex::Match<'_>>, text: &str) -> String {
    if let Some(frac) = frac {
        let followed_by_tech = text[frac.end()..]
            .chars()
            .next()
            .is_some_and(|c| matches!(c.to_ascii_lowercase(), 'p' | 'i' | 'b'));
        if frac.as_str().len() <= 2 && !followed_by_tech {
            return format_ep(&format!("{int_part}.{}", frac.as_str()));
        }
    }
    format_ep(int_part)
}

/// Rejects a candidate number span that starts inside a technical token, or trims a fractional
/// tail that starts a technical token right after `.` (`Show-01.23.976fps` -> `"01"`).
fn strip_tech_overlap(slice: &str, start: usize, end: usize) -> Option<&str> {
    for t in TECH_NUM_RE.find_iter(slice) {
        if t.end() <= start {
            continue;
        }
        if t.start() >= end {
            break;
        }
        if t.start() <= start {
            return None;
        }
        return slice[start..t.start()].strip_suffix('.');
    }
    Some(&slice[start..end])
}

/// Extracts a season number (if present) and blanks its span out of `normalized`.
fn extract_season(normalized: &mut String) -> String {
    for re in [&*SEASON_WORD_RE, &*SEASON_SHORT_RE] {
        if let Some(caps) = re.captures(normalized) {
            if let Ok(s_num) = caps[1].parse::<u32>() {
                let range = caps.get(0).unwrap().range();
                *normalized = format!(
                    "{} {}",
                    &normalized[..range.start],
                    &normalized[range.end..]
                );
                return s_num.to_string();
            }
        }
    }

    let mut pos = 0;
    while let Some(caps) = LONE_DIGIT_SEASON_RE.captures_at(normalized, pos) {
        let prev = caps[1].to_ascii_lowercase();
        let next = caps[3].to_ascii_lowercase();
        let digit = caps.get(2).unwrap();
        let is_excluded_prev = matches!(
            prev.as_str(),
            "ep" | "episode"
                | "ova"
                | "oad"
                | "ona"
                | "special"
                | "specials"
                | "sp"
                | "ac"
                | "eac"
                | "mpeg"
                | "mp"
        );
        if !is_excluded_prev && !matches!(next.as_str(), "bit" | "bits") {
            let s = digit.as_str().to_string();
            let range = digit.range();
            *normalized = format!(
                "{} {}",
                &normalized[..range.start],
                &normalized[range.end..]
            );
            return s;
        }
        pos = digit.end();
    }

    String::new()
}

/// The first episode marker in `text` at or after `from`, else the first compact dash number.
fn marker_ep(text: &str, from: usize) -> Option<String> {
    let mut pos = from;
    while let Some(caps) = EP_NUM_MARKER_RE.captures_at(text, pos) {
        let full = caps.get(0).unwrap();
        if let Some(num) = caps.get(1) {
            let prev_is_word = text[..full.start()]
                .chars()
                .next_back()
                .is_some_and(is_word_char);
            if !prev_is_word && !is_year(num.as_str()) && !next_char_is_alnum(text, full.end()) {
                if let Some(ep) = strip_tech_overlap(text, num.start(), num.end()) {
                    return Some(format_ep(ep));
                }
            }
        } else if let Some(num) = caps.get(2) {
            if !is_audio_channel(num.as_str()) {
                return Some(format_ep(num.as_str()));
            }
        } else if let Some(int_m) = caps.get(3) {
            let num_end = caps.get(4).map_or(int_m.end(), |f| f.end());
            if let Some(ep) = strip_tech_overlap(text, int_m.start(), num_end) {
                let (int_part, frac_opt) = match ep.split_once('.') {
                    Some(_) => (int_m.as_str(), caps.get(4)),
                    None => (ep, None),
                };
                return Some(format_dotted_ep(int_part, frac_opt, text));
            }
        } else if let Some(num) = caps.get(5) {
            let after = &text[full.end()..];
            let next_is_digit = after.chars().next().is_some_and(|c| c.is_ascii_digit());
            if !next_is_digit && !CJK_COUNTER_RE.is_match(after) {
                return Some(format_ep(num.as_str()));
            }
        }
        pos = full.end();
    }

    let mut pos = from;
    while let Some(caps) = COMPACT_DASH_RE.captures_at(text, pos) {
        let full = caps.get(0).unwrap();
        let num = caps.get(1).unwrap();
        let prev_is_word = text[..full.start()]
            .chars()
            .next_back()
            .is_some_and(is_word_char);
        if prev_is_word
            && !is_year(num.as_str())
            && !is_audio_channel(num.as_str())
            && !next_char_is_alnum(text, full.end())
        {
            if let Some(ep) = strip_tech_overlap(text, num.start(), num.end()) {
                return Some(format_ep(ep));
            }
        }
        pos = full.end();
    }
    None
}

/// The last bare number in `&full[from..]` outside a technical token, formatted as an episode.
fn last_fallback_ep(full: &str, from: usize) -> Option<String> {
    let blanked = TECH_NUM_RE.replace_all(&full[from..], " ");
    let mut last = None;
    let mut pos = 0;
    while let Some(caps) = EP_NUM_FALLBACK_RE.captures_at(&blanked, pos) {
        let full_m = caps.get(0).unwrap();
        let num = caps.get(1).unwrap().as_str();
        if !is_audio_channel(num) && !next_char_is_word(&blanked, full_m.end()) {
            last = Some(format_ep(num));
        }
        pos = full_m.end();
    }
    last
}

/// Matches an OVA/Special qualifier in `name` and extracts its episode number.
fn parse_typed_ep(name: &str, pattern: &Regex, has_marker: bool) -> Option<String> {
    let ends: Vec<usize> = pattern
        .find_iter(name)
        .filter(|m| {
            name[m.end()..]
                .chars()
                .next()
                .is_none_or(|c| c.is_ascii_digit() || !is_word_char(c))
        })
        .map(|m| m.end())
        .collect();
    let first_end = *ends.first()?;

    for &end in &ends {
        let remainder = &name[end..];
        if let Some(caps) = TYPED_EP_GLUED.captures(remainder) {
            let full = caps.get(0).unwrap();
            let val = caps.get(1).unwrap();
            if !is_year(val.as_str())
                && !is_audio_channel(val.as_str())
                && !next_char_is_alnum(remainder, full.end())
            {
                if let Some(ep) = strip_tech_overlap(remainder, val.start(), val.end()) {
                    return Some(format_ep(ep));
                }
            }
        }
    }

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

    // A '.' that is not a decimal point (or precedes a resolution like `.1080p`) becomes a space.
    let bytes = normalized.as_bytes();
    let mut norm_bytes = bytes.to_vec();
    for i in 0..bytes.len() {
        if bytes[i] == b'.' {
            let prev_digit = i > 0 && bytes[i - 1].is_ascii_digit();
            let next_digits = bytes[i + 1..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            let after_digits = bytes.get(i + 1 + next_digits).map(u8::to_ascii_lowercase);
            let is_res =
                (3..=4).contains(&next_digits) && matches!(after_digits, Some(b'p' | b'i'));
            if !(prev_digit && next_digits > 0) || is_res {
                norm_bytes[i] = b' ';
            }
        }
    }
    let mut normalized = String::from_utf8(norm_bytes).unwrap_or_default();
    let season = extract_season(&mut normalized);

    // An explicit SxxExx/SxxPxx wins over OVA/Special qualifiers that can appear in titles.
    if let Some(caps) = SXXEXX_PATTERN.captures(&normalized) {
        let s_num: u32 = caps[1].parse().unwrap_or(0);
        let ep = format_dotted_ep(&caps[2], caps.get(3), &normalized);
        return Some(EpisodeInfo::new(
            s_num.to_string(),
            EpisodeType::Episode,
            ep,
        ));
    }

    if let Some(caps) = SXXPXX_PATTERN.captures(&normalized) {
        let s_num: u32 = caps[1].parse().unwrap_or(0);
        let ep = format_dotted_ep(&caps[2], caps.get(3), &normalized);
        return Some(EpisodeInfo::new(s_num.to_string(), EpisodeType::Part, ep));
    }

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
    codec_filter: Option<&[&str]>,
    preferred: Option<&str>,
) -> Option<(u32, String)> {
    let preferred = preferred.and_then(canonical);
    tracks
        .iter()
        .filter(|t| t.track_type == "subtitles")
        .filter_map(|t| {
            let tid = t.id?;
            let codec_id = t.properties.codec_id.as_deref().unwrap_or_default();
            if codec_filter
                .is_some_and(|filter| !filter.iter().any(|c| c.eq_ignore_ascii_case(codec_id)))
            {
                return None;
            }
            let language = t.properties.language();
            let matched = preferred.filter(|&code| canonical(language) == Some(code));
            let is_dialogue = is_dialogue_track(t.properties.track_name.as_deref().unwrap_or(""));
            let score = score_subtitle_category(
                matched.unwrap_or(language),
                codec_id.eq_ignore_ascii_case("S_TEXT/ASS"),
            );
            Some((
                (matched.is_some(), score, is_dialogue, Reverse(tid)),
                tid,
                language,
            ))
        })
        .max_by_key(|(key, ..)| *key)
        .map(|(_, tid, language)| (tid, language.to_string()))
}

static COMMENTARY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(comment(?:s|ary|aries)?|audio\s+description|ad|extension)\b").unwrap()
});

/// Prefer the requested language, then the automatic Japanese, undetermined and stereo order.
/// Commentary and audio description participate only if no regular audio exists.
pub fn select_audio_track(
    audio_tracks: &[AudioTrack],
    video_pos: u32,
    preferred: Option<&str>,
) -> Option<AudioTrack> {
    let preferred = preferred.and_then(canonical);
    let mut selected = audio_tracks
        .iter()
        .max_by_key(|track| {
            let regular =
                !track.commentary && !track.visual_impaired && !COMMENTARY_RE.is_match(&track.name);
            let priority = match canonical(&track.lang) {
                Some(code) if Some(code) == preferred => 3,
                Some("jpn") => 2,
                _ if track.lang.eq_ignore_ascii_case("und") => 1,
                _ => 0,
            };
            let stereo = track.channels == 2;
            let tiebreak = if priority > 0 {
                stereo && is_dialogue_track(&track.name)
            } else {
                !stereo && track.pos > video_pos
            };
            (regular, priority, stereo, tiebreak, Reverse(track.pos))
        })
        .cloned()?;
    if selected.lang.is_empty() {
        selected.lang = "und".into();
    }
    Some(selected)
}

/// Process-unique token for naming temporary files.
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

/// Moves `staged` onto `final_path`, creating the parent directory and falling back to a
/// sibling copy-and-rename across filesystem boundaries. Refuses to replace a directory.
pub fn promote_file(staged: &Path, final_path: &Path) -> Result<(), std::io::Error> {
    let parent = final_path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;

    if final_path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(std::io::Error::from(std::io::ErrorKind::IsADirectory));
    }

    match std::fs::rename(staged, final_path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::CrossesDevices => {
            let temp_sibling = parent.join(format!(".tmp_promote_{}", unique_file_token()));
            if let Err(e) = std::fs::copy(staged, &temp_sibling) {
                let _ = std::fs::remove_file(&temp_sibling);
                return Err(e);
            }
            if let Err(e) = std::fs::rename(&temp_sibling, final_path) {
                let _ = std::fs::remove_file(&temp_sibling);
                return Err(e);
            }
            let _ = std::fs::remove_file(staged);
            Ok(())
        }
        Err(err) => Err(err),
    }
}
