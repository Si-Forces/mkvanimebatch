//! Subtitle-only language markers shared by episode matching and output tagging.

use super::{lang_mkv_tag, parse_episode, EpisodeInfo, OFFSET_TAG_RE};
use crate::language::{canonical, filename_code, named};
use regex::{Captures, Regex};
use std::path::Path;
use std::sync::LazyLock;

// Bare suffixes also carry release markers such as .hi (hearing impaired) and .fin.
const BARE_LANGS: &[&str] = &[
    "ind", "id", "eng", "en", "jpn", "ja", "und", "zho", "chi", "zh", "kor", "ko", "ara", "ar",
    "por", "pt", "spa", "es", "fra", "fre", "fr", "deu", "ger", "de", "ita", "it", "rus", "ru",
    "tha", "th", "vie", "vi", "msa", "may", "ms", "fi", "hin", "nld", "dut", "nl", "swe", "sv",
    "nor", "no", "dan", "da", "pol", "pl", "heb", "he", "tur", "tr", "ell", "gre", "el", "ces",
    "cze", "cs", "hun", "hu", "ukr", "uk", "ron", "rum", "ro", "fas", "per", "fa", "fil", "tgl",
    "tl", "ben", "bn", "urd", "ur",
];

static MARKERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\[(?<bracket>[^\[\]]+)\]|\((?<paren>[^()]+)\)|",
        r"(?:(?:^|[._\s])(?<track>track\d+)[._]|[._]|^)",
        r"(?<tag>[a-z]{2,3}(?:-[a-z0-9]{1,8})*)|",
        r"\s(?<suffix>[a-z]{2,3}(?:-[a-z0-9]{1,8})+)",
    ))
    .unwrap()
});

// Recognize "tso_track3" without consuming the start of "_track3_hi" in "WEB-DL_track3_hi".
static TRACK_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^_track\d+(?:$|[._ \[(])").unwrap());

fn is_descriptor(label: &str) -> bool {
    ["forced", "signs", "full", "sdh", "cc", "hi"]
        .iter()
        .any(|s| label.eq_ignore_ascii_case(s))
}

fn is_bare_language(tag: &str) -> bool {
    BARE_LANGS.iter().any(|code| tag.eq_ignore_ascii_case(code))
}

fn without_descriptors(mut tag: &str) -> &str {
    while let Some((base, label)) = tag.rsplit_once('-') {
        // CC can be a real region (en-CC) or a caption label (es-419-CC).
        if !is_descriptor(label) || filename_code(tag).is_some() {
            break;
        }
        tag = base;
    }
    tag
}

fn marker_language(stem: &str, caps: &Captures) -> Option<String> {
    let full = caps.get(0)?;
    let tail = &stem[full.end()..];
    if let Some(bracket) = caps.name("bracket").or_else(|| caps.name("paren")) {
        let tag = without_descriptors(bracket.as_str().trim());
        // Uppercase [CR] marks a release source. A leading [SSA] or [sam] names the release
        // group, but common codes like [ENG] stay languages.
        if full.as_str() == "[CR]"
            || (full.start() == 0
                && !tag.contains('-')
                && !is_bare_language(tag)
                && canonical(tag).is_some())
        {
            return None;
        }
        if tag.eq_ignore_ascii_case("indo") {
            return Some("ind".into());
        }
        return filename_code(tag).or_else(|| named(tag).map(str::to_owned));
    }

    let suffix = caps.name("suffix");
    let raw = suffix.or_else(|| caps.name("tag"))?.as_str();
    let tag = without_descriptors(raw);
    let track = caps.name("track").is_some() || TRACK_SUFFIX.is_match(tail);
    let ended = tail.is_empty() || tail.starts_with(['.', '_', ' ', '[', '(']);
    let accepted = if suffix.is_some() {
        let rest = tail.trim_start();
        (tag.contains('-') || is_bare_language(tag))
            && (rest.is_empty() || rest.starts_with(['.', '_', '[', '(']))
    } else if track || tag.contains('-') {
        // "Hi-Fi Girl" starts with a valid tag. Require punctuation before the title.
        ended && (track || full.start() > 0 || !tail.starts_with([' ', '[', '(']))
    } else {
        let next = tail.split(['.', '_']).nth(1).unwrap_or_default();
        is_bare_language(tag)
            && (tail.is_empty()
                || (raw != tag && ended)
                || (tail.starts_with(['.', '_']) && is_descriptor(next)))
    };
    accepted.then(|| filename_code(tag)).flatten()
}

/// The rightmost language wins, even when an earlier marker is also a valid tag.
pub fn detect_sub_lang(stem: &str) -> String {
    let stem = OFFSET_TAG_RE.replace(stem, "");
    MARKERS
        .captures_iter(&stem)
        .filter_map(|caps| marker_language(&stem, &caps))
        .last()
        .unwrap_or_else(|| "und".into())
}

/// The Matroska language tag Remux writes for a subtitle path when no explicit language is set.
pub fn subtitle_mkv_lang(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    lang_mkv_tag(&detect_sub_lang(&stem)).to_owned()
}

/// Strips every marker so no region number (es-419) can become an episode number.
pub(crate) fn parse_subtitle_episode(stem: &str) -> Option<EpisodeInfo> {
    let stem = OFFSET_TAG_RE.replace(stem, "");
    parse_episode(&MARKERS.replace_all(&stem, |caps: &Captures| {
        match marker_language(&stem, caps) {
            Some(_) => " ".to_owned(),
            None => caps[0].to_owned(),
        }
    }))
}
