//! Episode Inspector presentation: builds the inspector view for the picked (or first) queue row.

use crate::draft::SettingsDraft;
use crate::presentation::{
    candidate_tier, extract_text, fallback_warning, inspector_crumbs, language_text, path_segments,
    pretty_path, remux_audio_text, row_error, status_tone, subtitle_ladder, Rung, Tier, Tone,
    NOT_IN_BATCH,
};
use crate::queue::Row;
use crate::snapshot::ItemStatus;
use mkv_core::assets::MatchedSubtitles;
use mkv_core::domain::{lang_label, lang_mkv_tag, subtitle_mkv_lang};
use mkv_core::language::{canonical, is_undetermined, LanguagePreferences};
use mkv_core::manifest::{AudioSelection, InspectionMetadata, ManifestItem};
use mkv_core::request::{AssignmentKind, TrackAssignment};
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct InspectorView {
    pub id: String,
    pub number: String,
    pub title: String,
    pub crumbs: Vec<String>,
    pub error: Option<String>,
    pub pill: Pill,
    pub video: String,
    pub audio_label: &'static str,
    pub audio: String,
    pub audio_warning: String,
    pub subtitle_warning: String,
    pub out_crumbs: Option<Vec<String>>,
    pub fonts: String,
    pub ladder: Vec<Rung>,
    pub options: Vec<Choice>,
    pub assignment: Option<TrackAssignment>,
    pub language_choice: &'static str,
    pub custom_language: String,
    pub custom_language_fallback: String,
}

fn language_choice(assignment: Option<&TrackAssignment>) -> (&'static str, String) {
    let tag = assignment.map_or("und", |a| a.language.as_deref().unwrap_or_default());
    match canonical(tag) {
        Some(code) if code == tag => (code, String::new()),
        None if tag == "und" => ("und", String::new()),
        _ => ("custom", tag.into()),
    }
}

/// What Remux will tag the assigned subtitle with when Custom leaves the tag blank.
fn custom_language_fallback(assignment: Option<&TrackAssignment>) -> String {
    let Some(assignment) = assignment.filter(|a| a.language.is_none()) else {
        return String::new();
    };
    let tag = subtitle_mkv_lang(&assignment.asset_path);
    format!("Remux will use {} ({tag}).", lang_label(&tag))
}

/// The language of a newly assigned file: its filename's, else the preferred one.
pub(crate) fn initial_subtitle_language(path: &Path, preferred: Option<&str>) -> String {
    let detected = subtitle_mkv_lang(path);
    if is_undetermined(&detected) {
        preferred.unwrap_or("und").into()
    } else {
        detected
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SubtitleFields<'a> {
    pub language: &'a str,
    pub custom_language: &'a str,
    pub title: &'a str,
    /// Offset in milliseconds.
    pub offset: &'a str,
}

/// The listed picker code for a typed custom tag (`und` included), or `None` when it stays custom.
pub fn listed_language(tag: &str) -> Option<&'static str> {
    let tag = lang_mkv_tag(tag.trim());
    if tag == "und" {
        return Some("und");
    }
    canonical(tag).filter(|&code| code == tag)
}

pub fn subtitle_assignment(id: &str, path: &str, fields: SubtitleFields<'_>) -> TrackAssignment {
    let trimmed = |text: &str| {
        let t = text.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    let language = match fields.language {
        "" => Some("und".into()),
        "custom" => match fields.custom_language.trim() {
            "" => None,
            tag => Some(lang_mkv_tag(tag).into()),
        },
        language => Some(language.into()),
    };
    TrackAssignment {
        target_video: id.into(),
        asset_path: path.into(),
        track_type: AssignmentKind::Subtitle,
        language,
        title: trimmed(fields.title),
        offset_ms: trimmed(fields.offset).and_then(|raw| offset_ms(&raw)),
    }
}

fn offset_ms(raw: &str) -> Option<i64> {
    let ms = raw.parse::<f64>().ok().filter(|v| v.is_finite())?.trunc();
    (ms >= i64::MIN as f64 && ms <= i64::MAX as f64).then_some(ms as i64)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pill {
    pub tone: Tone,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

pub fn inspected_row<'a>(rows: &'a [Row], pick: Option<&str>) -> Option<(usize, &'a Row)> {
    pick.and_then(|id| rows.iter().position(|row| row.id == id))
        .or((!rows.is_empty()).then_some(0))
        .map(|at| (at, &rows[at]))
}

#[expect(
    clippy::too_many_arguments,
    reason = "each parameter is one source the inspector reads from actor state"
)]
pub fn inspector_view(
    remux: bool,
    draft: &SettingsDraft,
    at: usize,
    row: &Row,
    entry: Option<&ManifestItem>,
    job_error: Option<&str>,
    assignment: Option<TrackAssignment>,
    matched_subs: &MatchedSubtitles,
    candidates: &[String],
    languages: &LanguagePreferences,
) -> InspectorView {
    let meta = entry.map(|entry| &entry.metadata);
    let inspection_error = entry
        .and_then(|entry| entry.inspection_error.as_deref())
        .filter(|error| !error.is_empty());
    let error = if row.status == ItemStatus::Error {
        row_error(row.status, job_error)
    } else {
        inspection_error
    };
    let video_tag = meta
        .and_then(|meta| meta.video_tag.as_deref())
        .filter(|tag| !tag.is_empty());
    let mut video = match video_tag {
        Some(tag) if remux => format!("{tag} · copied"),
        Some(tag) => tag.to_string(),
        None if inspection_error.is_some() => "Inspection failed".into(),
        None => "Unknown".into(),
    };
    let preferred_subtitle = languages.subtitle.as_deref();
    let (mut audio_warning, mut subtitle_warning) = Default::default();
    let audio = match meta {
        _ if inspection_error.is_some() => "Inspection failed".into(),
        Some(meta) if !remux => {
            let (text, warning) = extract_text(meta, matched_subs, preferred_subtitle);
            subtitle_warning = warning;
            text
        }
        Some(meta) => {
            if let Some(source) = &meta.video_language {
                let tag = languages.video.as_ref().unwrap_or(source);
                video = format!("{video} · {}", language_text(tag));
            }
            if let AudioSelection::Track(audio) = &meta.selected_audio {
                audio_warning =
                    fallback_warning(languages.audio.as_deref(), Some(&audio.language), |lang| {
                        format!("{lang} audio unavailable")
                    });
            }
            let selected = matched_subs.selected().filter(|_| assignment.is_none());
            subtitle_warning = fallback_warning(
                preferred_subtitle,
                selected.map(|best| best.language.as_str()),
                |lang| format!("{lang} subtitle unavailable"),
            );
            let bitrate = draft.bitrate.as_deref().unwrap_or_default();
            remux_audio_text(Some(meta), bitrate.trim())
        }
        None => "Unknown".into(),
    };
    let fonts_count = meta.and_then(|meta| meta.fonts_count);
    let fonts_dir = draft.fonts_dir.trim();
    let fonts = match fonts_count {
        None => "Not inspected".into(),
        Some(count) => format!(
            "{count} attached {} · folder: {}",
            if count == 1 { "font" } else { "fonts" },
            if fonts_dir.is_empty() {
                "auto".into()
            } else {
                pretty_path(fonts_dir)
            }
        ),
    };
    let (ladder, options) = if remux {
        subtitle_section(
            draft,
            row,
            meta,
            assignment.as_ref(),
            matched_subs,
            candidates,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let (language_choice, custom_language) = language_choice(assignment.as_ref());
    let custom_language_fallback = custom_language_fallback(assignment.as_ref());
    let strings = |segments: Vec<&str>| segments.into_iter().map(str::to_string).collect();
    InspectorView {
        id: row.id.clone(),
        number: format!("{:02}", at + 1),
        title: row.name.clone(),
        crumbs: strings(inspector_crumbs(&row.id)),
        error: error.map(str::to_string),
        pill: if row.selected {
            Pill {
                tone: status_tone(row.status),
                label: row.label.clone(),
            }
        } else {
            Pill {
                tone: Tone::Mute,
                label: NOT_IN_BATCH.into(),
            }
        },
        video,
        audio_label: if remux { "Audio" } else { "Subtitles" },
        audio,
        audio_warning,
        subtitle_warning,
        out_crumbs: Some(draft.out_dir.trim())
            .filter(|out_dir| !out_dir.is_empty())
            .map(|out_dir| strings(path_segments(out_dir))),
        fonts,
        ladder,
        options,
        assignment,
        language_choice,
        custom_language,
        custom_language_fallback,
    }
}

fn subtitle_section(
    draft: &SettingsDraft,
    row: &Row,
    meta: Option<&InspectionMetadata>,
    assignment: Option<&TrackAssignment>,
    matched_subs: &MatchedSubtitles,
    candidates: &[String],
) -> (Vec<Rung>, Vec<Choice>) {
    let assigned = assignment.map(|assignment| assignment.asset_path.to_string_lossy());
    let assets_dir = draft.assets_dir.as_deref().unwrap_or_default().trim();
    let ladder = subtitle_ladder(matched_subs, meta, assigned.as_deref(), assets_dir)
        .into_iter()
        .map(|mut rung| {
            if rung.key != "embedded" {
                rung.detail = pretty_path(&rung.detail);
            }
            rung
        })
        .collect();

    let choice = |value: &str, label: String| Choice {
        value: value.into(),
        label,
    };
    let automatic = if matched_subs.unnumbered {
        "Automatic (skipped — no episode #)"
    } else {
        "Automatic (follow the ladder)"
    };
    let mut options = vec![choice("", automatic.into())];
    for path in candidates {
        let tier = match candidate_tier(path, &row.release) {
            Tier::Same => "Same folder",
            Tier::Ancestor => "Parent folder",
        };
        options.push(choice(path, format!("{} ({tier})", pretty_path(path))));
    }
    if let Some(path) =
        assigned.filter(|path| !path.is_empty() && !candidates.iter().any(|c| c == path.as_ref()))
    {
        options.push(choice(
            &path,
            format!("{} (Custom file)", pretty_path(&path)),
        ));
    }
    (ladder, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::test_support::manifest_of;
    use mkv_core::assets::SubIndex;
    use mkv_core::domain::{MkvTrack, TrackProperties};
    use mkv_core::manifest::SelectedAudio;
    use mkv_core::pipeline::PipelineMode;

    #[test]
    fn test_inspector_view_remux_and_extract_details() {
        let mut draft = SettingsDraft::new(PipelineMode::Remux);
        draft.out_dir = "/out/Show".into();
        draft.fonts_dir = "/fonts".into();

        let mut entry = manifest_of(&["Season 1/ep1.mkv"]).items.remove(0);
        entry.release = "Season 1".into();
        entry.metadata.video_tag = Some("HEVC 1080p".into());
        entry.metadata.audio_summary = Some("FLAC 2.0".into());
        entry.metadata.has_flac = Some(true);
        entry.metadata.selected_audio = AudioSelection::Track(SelectedAudio {
            label: "FLAC 2.0".into(),
            codec: "A_FLAC".into(),
            language: "und".into(),
            channels: Some(2),
        });
        entry.metadata.video_language = Some("en-GB".into());
        entry.metadata.subtitle_tracks = vec![MkvTrack {
            id: Some(2),
            track_type: "subtitles".into(),
            codec: None,
            properties: TrackProperties {
                codec_id: Some("S_TEXT/ASS".into()),
                language: Some("ind".into()),
                ..Default::default()
            },
        }];
        entry.metadata.fonts_count = Some(2);

        let row = Row {
            release: "Season 1".into(),
            name: "ep1.mkv".into(),
            ..Row::test("Season 1/ep1.mkv")
        };
        let candidates = vec!["Season 1/Show - 01.ass".into(), "Show - 01.ass".into()];
        let languages = LanguagePreferences {
            video: Some("jpn".into()),
            audio: Some("eng".into()),
            subtitle: Some("eng".into()),
        };
        let tracks = &entry.metadata.subtitle_tracks;
        let matched = SubIndex::from_candidates(&candidates).match_episode(
            "Show - 01.mkv",
            "Season 1",
            tracks,
            None,
            Some("eng"),
        );
        let view = inspector_view(
            true,
            &draft,
            2,
            &row,
            Some(&entry),
            None,
            None,
            &matched,
            &candidates,
            &languages,
        );
        assert_eq!(view.number, "03");
        assert_eq!(view.crumbs, ["Season 1"]);
        assert_eq!(view.video, "HEVC 1080p · copied · Japanese (jpn)");
        assert_eq!(view.audio, "FLAC 2.0 → Opus 192k · Undetermined");
        assert_eq!(
            view.audio_warning,
            "English audio unavailable. Using Undetermined."
        );
        assert_eq!(
            view.subtitle_warning,
            "English subtitle unavailable. Using Undetermined."
        );
        assert_eq!(view.out_crumbs, Some(vec!["out".into(), "Show".into()]));
        assert_eq!(view.fonts, "2 attached fonts · folder: fonts");
        assert_eq!(view.options.len(), 3);
        assert_eq!(view.ladder[1].detail, "Season 1 › Show - 01.ass");
        assert_eq!(view.ladder[2].detail, "ASS · Indonesian (ind)");
        assert_eq!(view.ladder[3].detail, "Show - 01.ass");

        // Extract inspector omits ladder/options and shows its track under Subtitles.
        let extract_draft = SettingsDraft::new(PipelineMode::Extract);
        let embedded = SubIndex::new().match_episode("ep1.mkv", ".", tracks, None, Some("eng"));
        let ext = inspector_view(
            false,
            &extract_draft,
            0,
            &row,
            Some(&entry),
            None,
            None,
            &embedded,
            &[],
            &languages,
        );
        assert_eq!(
            (ext.audio_label, ext.audio.as_str()),
            ("Subtitles", "ASS · Indonesian (ind)")
        );
        assert_eq!(
            ext.subtitle_warning,
            "No English ASS/SSA subtitle. Using Indonesian."
        );
        assert!(ext.ladder.is_empty() && ext.options.is_empty());
    }

    #[test]
    fn test_subtitle_assignment_and_language_choice() {
        let a = subtitle_assignment(
            "ep1",
            "/subs/ep1.ass",
            SubtitleFields {
                language: "custom",
                custom_language: " pt-BR ",
                title: " Signs ",
                offset: " -250.9 ",
            },
        );
        assert_eq!(a.language.as_deref(), Some("pt-BR"));
        assert_eq!(a.title.as_deref(), Some("Signs"));
        assert_eq!(a.offset_ms, Some(-250));
        assert_eq!(language_choice(Some(&a)), ("custom", "pt-BR".into()));
        assert_eq!(custom_language_fallback(Some(&a)), "");
        assert_eq!(language_choice(None), ("und", String::new()));
        assert_eq!(custom_language_fallback(None), "");

        for (typed, saved, listed) in [
            ("eng", Some("eng"), Some("eng")),
            ("en", Some("eng"), Some("eng")),
            ("ENG", Some("eng"), Some("eng")),
            (" eng ", Some("eng"), Some("eng")),
            ("id", Some("ind"), Some("ind")),
            ("bh", Some("bih"), Some("bih")),
            ("und", Some("und"), Some("und")),
            ("UND", Some("UND"), None),
            ("pt-BR", Some("pt-BR"), None),
            ("fil-PH", Some("fil-PH"), None),
            ("en-GB", Some("en-GB"), None),
            ("xyz", Some("xyz"), None),
            ("", None, None),
            ("   ", None, None),
        ] {
            let assigned = subtitle_assignment(
                "ep1",
                "Show 01.eng.ass",
                SubtitleFields {
                    language: "custom",
                    custom_language: typed,
                    title: "",
                    offset: "",
                },
            );
            assert_eq!(assigned.language.as_deref(), saved, "{typed:?}");
            assert_eq!(listed_language(typed), listed, "{typed:?}");
            assert_eq!(
                language_choice(Some(&assigned)).0,
                listed.unwrap_or("custom"),
                "{typed:?}"
            );
            if saved.is_some() {
                assert_eq!(custom_language_fallback(Some(&assigned)), "", "{typed:?}");
            }
        }

        for (file, custom, expected) in [
            ("Show 01.eng.ass", "", "Remux will use English (eng)."),
            ("Show 01.en.ass", "   ", "Remux will use English (eng)."),
            ("Show 01.fre-ca.ass", "", "Remux will use French (fr-CA)."),
            ("Show 01.ass", "", "Remux will use Undetermined (und)."),
            (
                "Show 01.und-Latn.ass",
                "\t",
                "Remux will use Undetermined (und-Latn).",
            ),
        ] {
            let blank = subtitle_assignment(
                "ep1",
                file,
                SubtitleFields {
                    language: "custom",
                    custom_language: custom,
                    title: "",
                    offset: "",
                },
            );
            assert_eq!(blank.language, None, "{file}");
            assert_eq!(language_choice(Some(&blank)), ("custom", String::new()));
            assert_eq!(custom_language_fallback(Some(&blank)), expected, "{file}");
        }

        let bad = subtitle_assignment(
            "ep1",
            "/subs/ep1.ass",
            SubtitleFields {
                language: "",
                custom_language: "",
                title: "  ",
                offset: "abc",
            },
        );
        assert_eq!(bad.language.as_deref(), Some("und"));
        assert_eq!(custom_language_fallback(Some(&bad)), "");
        assert_eq!(bad.title, None);
        assert_eq!(bad.offset_ms, None);
    }
}
