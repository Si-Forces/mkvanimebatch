//! Subtitle-only language markers shared by episode matching and output tagging.

use super::{parse_episode, EpisodeInfo, OFFSET_TAG_RE};
use crate::language::{filename_code, named};
use regex::{Captures, Regex};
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
        r"(?i)\[([^\[\]]+)\]|\(([^()]+)\)|",
        r"(?:(?:^|[._\s])(track\d+)[._]|[._]|^)",
        r"([a-z]{2,3}(?:-[a-z0-9]{1,8})*)(_track\d+)?",
    ))
    .unwrap()
});

fn without_descriptor(tag: &str) -> &str {
    if let Some((base, label)) = tag.rsplit_once('-') {
        if ["forced", "signs", "full", "sdh"]
            .iter()
            .any(|s| label.eq_ignore_ascii_case(s))
        {
            return base;
        }
    }
    tag
}

fn marker_language<'a>(stem: &str, caps: &Captures<'a>) -> Option<&'a str> {
    let full = caps.get(0).unwrap();
    if let Some(bracket) = caps.get(1).or_else(|| caps.get(2)) {
        // A leading [CR] marks a Crunchyroll release. A trailing [cr] still means Cree.
        if full.start() == 0 && stem.starts_with("[CR] ") {
            return None;
        }
        let tag = without_descriptor(bracket.as_str().trim());
        if tag.eq_ignore_ascii_case("indo") {
            return Some("ind");
        }
        return match filename_code(tag) {
            Some(_) if tag.contains('-') || caps.get(2).is_some() => Some(tag),
            Some(code) => Some(code),
            None => named(tag),
        };
    }

    let tag = without_descriptor(caps.get(4).unwrap().as_str());
    let track = caps.get(3).is_some() || caps.get(5).is_some();
    let tail = &stem[full.end()..];
    if track || tag.contains('-') {
        if !tail.is_empty() && !tail.starts_with(['.', '_', ' ', '[', '(']) {
            return None;
        }
        if filename_code(tag).is_some() || tag.eq_ignore_ascii_case("und") {
            return Some(tag);
        }
    } else if tail.is_empty() && BARE_LANGS.iter().any(|code| tag.eq_ignore_ascii_case(code)) {
        return Some(tag);
    }
    None
}

fn markers(stem: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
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
        .map_or("und", |(_, tag)| tag);
    if tag.contains('-') {
        tag.to_owned()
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
