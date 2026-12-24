//! Subtitle-only language markers shared by episode matching and output tagging.

use super::{parse_episode, EpisodeInfo, OFFSET_TAG_RE};
use crate::language::{canonical, filename_code, named};
use regex::{Captures, Regex};
use std::borrow::Cow;
use std::ops::Range;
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

fn marker_language<'a>(stem: &str, caps: &Captures<'a>) -> Option<Cow<'a, str>> {
    let full = caps.get(0).unwrap();
    let tail = &stem[full.end()..];
    if let Some(bracket) = caps.name("bracket").or_else(|| caps.name("paren")) {
        // Uppercase [CR] marks a release source. A trailing [cr] still means Cree.
        if full.as_str() == "[CR]" {
            return None;
        }
        let tag = without_descriptors(bracket.as_str().trim());
        // A leading [SSA] or [sam] names the release group. Keep common codes like [ENG].
        if full.start() == 0
            && !tag.contains('-')
            && canonical(tag).is_some()
            && !is_bare_language(tag)
        {
            return None;
        }
        if tag.eq_ignore_ascii_case("indo") {
            return Some(Cow::Borrowed("ind"));
        }
        // Square brackets have historically expanded short codes for Automatic ranking.
        if caps.name("bracket").is_some() && !tag.contains('-') {
            if let Some(code) = canonical(tag) {
                return Some(Cow::Borrowed(code));
            }
        }
        return filename_code(tag).or_else(|| named(tag).map(Cow::Borrowed));
    }

    if let Some(suffix) = caps.name("suffix") {
        let tag = without_descriptors(suffix.as_str());
        let rest = tail.trim_start();
        if (tag.contains('-') || is_bare_language(tag))
            && (rest.is_empty() || rest.starts_with(['.', '_', '[', '(']))
        {
            return filename_code(tag);
        }
        return None;
    }

    let raw = caps.name("tag")?.as_str();
    let tag = without_descriptors(raw);
    let track = caps.name("track").is_some() || TRACK_SUFFIX.is_match(tail);
    if track || tag.contains('-') {
        // "Hi-Fi Girl" starts with a valid tag. Require punctuation before the title.
        if !track && full.start() == 0 && !tail.is_empty() && !tail.starts_with(['.', '_']) {
            return None;
        }
        if !tail.is_empty() && !tail.starts_with(['.', '_', ' ', '[', '(']) {
            return None;
        }
        return filename_code(tag);
    }
    if is_bare_language(tag)
        && (tail.is_empty()
            || (raw != tag && tail.starts_with(['.', '_', ' ', '[', '(']))
            || tail
                .strip_prefix(['.', '_'])
                .and_then(|s| s.split(['.', '_']).next())
                .is_some_and(is_descriptor))
    {
        return Some(Cow::Borrowed(tag));
    }
    None
}

fn markers(stem: &str) -> impl Iterator<Item = (Range<usize>, Cow<'_, str>)> {
    MARKERS.captures_iter(stem).filter_map(move |caps| {
        let tag = marker_language(stem, &caps)?;
        Some((caps.get(0).unwrap().range(), tag))
    })
}

fn without_offset(stem: &str) -> &str {
    OFFSET_TAG_RE
        .find(stem)
        .map_or(stem, |m| &stem[..m.start()])
}

/// The rightmost language wins, even when an earlier marker is also a valid tag.
pub fn detect_sub_lang(stem: &str) -> String {
    let tag = markers(without_offset(stem))
        .last()
        .map_or(Cow::Borrowed("und"), |(_, tag)| tag);
    if tag.contains('-') {
        tag.into_owned()
    } else {
        tag.to_ascii_lowercase()
    }
}

/// Strip every marker so no region number (es-419) can become an episode number.
pub(crate) fn parse_subtitle_episode(stem: &str) -> Option<EpisodeInfo> {
    let stem = without_offset(stem);
    let mut cleaned = String::new();
    let mut from = 0;
    for (span, _) in markers(stem) {
        cleaned.push_str(&stem[from..span.start]);
        cleaned.push(' ');
        from = span.end;
    }
    if from == 0 {
        return parse_episode(stem);
    }
    cleaned.push_str(&stem[from..]);
    parse_episode(&cleaned)
}
