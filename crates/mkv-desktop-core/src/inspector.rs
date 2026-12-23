//! Episode Inspector presentation: builds the inspector view for the picked (or first) queue row.

use crate::draft::SettingsDraft;
use crate::presentation::{
    candidate_tier, extract_subtitle_text, extract_warning, fallback_warning, inspector_crumbs,
    language_text, path_segments, pretty_path, remux_audio_text, row_error, status_tone,
    subtitle_ladder, Rung, Tier, Tone, NOT_IN_BATCH,
};
use crate::queue::Row;
use crate::snapshot::ItemStatus;
use mkv_core::assets::MatchedSubtitles;
use mkv_core::domain::{detect_sub_lang, lang_mkv_tag};
use mkv_core::language::{canonical, is_undetermined, LanguagePreferences};
use mkv_core::manifest::{AudioSelection, ManifestItem};
use mkv_core::request::{AssignmentKind, TrackAssignment};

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
    pub fonts_head: String,
    pub fonts: String,
    pub ladder: Vec<Rung>,
    pub options: Vec<Choice>,
    pub assignment: Option<TrackAssignment>,
    pub language_choice: &'static str,
    pub custom_language: String,
}

fn language_choice(assignment: Option<&TrackAssignment>) -> (&'static str, String) {
    let Some(assignment) = assignment else {
        return ("und", String::new());
    };
    let tag = assignment.language.as_deref().unwrap_or_default();
    if tag == "und" {
        return ("und", String::new());
    }
    match canonical(tag) {
        Some(code) if code == tag => (code, String::new()),
        _ => ("custom", tag.into()),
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

pub(crate) fn initial_subtitle_language(
    path: &std::path::Path,
    preferred: Option<String>,
) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let detected = detect_sub_lang(&stem);
    if is_undetermined(&detected) {
        preferred.unwrap_or_else(|| "und".into())
    } else {
        lang_mkv_tag(&detected).to_owned()
    }
}

pub fn subtitle_assignment(id: &str, path: &str, fields: SubtitleFields<'_>) -> TrackAssignment {
    let trimmed = |text: &str| {
        let t = text.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    let language = match fields.language {
        "" => Some("und".into()),
        "custom" => trimmed(fields.custom_language),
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
    assets_pending: bool,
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
    let mut audio_warning = String::new();
    let audio = if inspection_error.is_some() {
        "Inspection failed".into()
    } else if remux {
        let source_language = meta.and_then(|m| m.video_language.as_deref());
        if video_tag.is_some() || source_language.is_some() {
            if let Some(tag) = languages.video.as_deref().or(source_language) {
                video.push_str(" · ");
                video.push_str(&language_text(tag));
            }
        }
        if let Some(AudioSelection::Track(audio)) = meta.map(|m| &m.selected_audio) {
            audio_warning =
                fallback_warning(languages.audio.as_deref(), Some(&audio.language), |lang| {
                    format!("{lang} audio unavailable")
                });
        }
        remux_audio_text(meta, draft.preview_bitrate())
    } else {
        meta.map(extract_subtitle_text)
            .unwrap_or_else(|| "Unknown".into())
    };
    let awaiting = assets_pending
        && assignment.is_none()
        && matched_subs.awaits_assets(languages.subtitle.as_deref());
    let subtitle_warning = if inspection_error.is_some() {
        String::new()
    } else if remux {
        let selected = matched_subs
            .selected()
            .filter(|_| assignment.is_none() && !awaiting);
        fallback_warning(
            languages.subtitle.as_deref(),
            selected.map(|m| m.language.as_str()),
            |lang| format!("{lang} subtitle unavailable"),
        )
    } else {
        meta.map(|m| extract_warning(m, languages.subtitle.as_deref()))
            .unwrap_or_default()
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
        let assigned = assignment
            .as_ref()
            .map(|assignment| assignment.asset_path.to_string_lossy());
        let mut ladder = subtitle_ladder(
            matched_subs,
            meta,
            assigned.as_deref(),
            draft.preview_assets_dir(),
            assets_pending,
            inspection_error.is_some() || awaiting,
        );
        for rung in &mut ladder {
            if rung.key != "embedded" {
                rung.detail = pretty_path(&rung.detail);
            }
        }
        let options = subtitle_options(
            &row.release,
            matched_subs.unnumbered,
            assigned.as_deref(),
            candidates,
        );
        (ladder, options)
    } else {
        (Vec::new(), Vec::new())
    };
    let (language_choice, custom_language) = language_choice(assignment.as_ref());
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
        fonts_head: fonts_count.map_or_else(|| "Fonts".into(), |count| format!("Fonts · {count}")),
        fonts,
        ladder,
        options,
        assignment,
        language_choice,
        custom_language,
    }
}

fn subtitle_options(
    release: &str,
    unnumbered: bool,
    assigned: Option<&str>,
    candidates: &[String],
) -> Vec<Choice> {
    let choice = |value: &str, label: String| Choice {
        value: value.into(),
        label,
    };
    let automatic = if unnumbered {
        "Automatic (skipped — no episode #)"
    } else {
        "Automatic (follow the ladder)"
    };
    let mut options = vec![choice("", automatic.into())];
    for path in candidates {
        let tier = match candidate_tier(path, release) {
            Tier::Same => "Same folder",
            Tier::Ancestor => "Parent folder",
        };
        options.push(choice(path, format!("{} ({tier})", pretty_path(path))));
    }
    if let Some(path) =
        assigned.filter(|path| !path.is_empty() && !candidates.iter().any(|c| c == path))
    {
        options.push(choice(path, format!("{} (Custom file)", pretty_path(path))));
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::DirectoryIdentity;
    use crate::queue::test_support::manifest_of;
    use crate::queue::Queue;
    use mkv_core::domain::{AudioTrack, MkvTrack, TrackProperties};
    use mkv_core::pipeline::PipelineMode;
    use std::time::Instant;

    #[test]
    fn test_inspector_view_remux_and_extract_details() {
        let mut draft = SettingsDraft::new(PipelineMode::Remux);
        draft.out_dir = "/out/Show".into();
        draft.fonts_dir = "/fonts".into();

        let mut manifest = manifest_of(&["Season 1/ep1.mkv"]);
        let entry = &mut manifest.items[0];
        entry.name = "Show - 01.mkv".into();
        entry.release = "Season 1".into();
        entry.metadata.video_tag = Some("HEVC 1080p".into());
        entry.metadata.audio_summary = Some("FLAC 2.0".into());
        entry.metadata.has_flac = Some(true);
        entry.metadata.audio_tracks.push(AudioTrack {
            id: 1,
            pos: 1,
            audio_idx: 0,
            codec: "A_FLAC".into(),
            lang: "und".into(),
            channels: 2,
            name: String::new(),
            commentary: false,
            visual_impaired: false,
        });
        entry.metadata.video_language = Some("en-GB".into());
        let subtitle = |id, codec: &str, language: &str| MkvTrack {
            id: Some(id),
            track_type: "subtitles".into(),
            codec: None,
            properties: TrackProperties {
                codec_id: Some(codec.into()),
                language: Some(language.into()),
                ..Default::default()
            },
        };
        entry.metadata.subtitle_tracks = vec![
            subtitle(2, "S_TEXT/ASS", "ind"),
            subtitle(3, "S_TEXT/UTF8", "eng"),
        ];
        entry.metadata.fonts_count = Some(2);

        let candidates = vec!["Season 1/Show - 01.ass".into(), "Show - 01.ass".into()];
        manifest
            .subtitle_candidates
            .insert("Season 1".into(), candidates.clone());
        let dir = DirectoryIdentity::from_display_canonical("/anime");
        let mut extract = Queue::new(PipelineMode::Extract);
        extract.accept(manifest.clone(), dir.clone());
        let mut queue = Queue::new(PipelineMode::Remux);
        queue.accept(manifest, dir);
        let languages = LanguagePreferences {
            video: Some("jpn".into()),
            audio: Some("eng".into()),
            subtitle: Some("eng".into()),
        };
        queue.set_languages(&languages);
        extract.set_languages(&languages);
        let row = &extract.rows(None, "", Instant::now())[0];
        assert_eq!(row.meta_tone, Tone::Warn);
        assert_eq!(
            row.meta,
            "ASS · Indonesian (ind) · No English ASS/SSA subtitle. Using Indonesian. · 2 fonts"
        );
        let remux_row = &queue.rows(None, draft.preview_bitrate(), Instant::now())[0];
        let (entry, matched) = queue.entry_with_subtitles(&remux_row.id).unwrap();
        let view = inspector_view(
            true,
            &draft,
            2,
            remux_row,
            Some(entry),
            None,
            None,
            matched,
            false,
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
        assert!(view.ladder[2].chosen);
        assert_eq!(view.ladder[2].detail, "SRT · English (eng)");
        assert!(view.subtitle_warning.is_empty());
        assert_eq!(view.out_crumbs, Some(vec!["out".into(), "Show".into()]));
        assert_eq!(view.fonts, "2 attached fonts · folder: fonts");
        assert_eq!(view.options.len(), 3);
        assert_eq!(view.ladder[1].detail, "Season 1 › Show - 01.ass");
        assert_eq!(view.ladder[3].detail, "Show - 01.ass");

        // English SRT is ineligible for Extract. The remaining ASS track still gets extracted.
        let extract_draft = SettingsDraft::new(PipelineMode::Extract);
        let (entry, no_subs) = extract.entry_with_subtitles(&row.id).unwrap();
        let ext = inspector_view(
            false,
            &extract_draft,
            0,
            row,
            Some(entry),
            None,
            None,
            no_subs,
            false,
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
        assert!(ext.audio_warning.is_empty());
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
        assert_eq!(language_choice(None), ("und", String::new()));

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
        assert_eq!(bad.title, None);
        assert_eq!(bad.offset_ms, None);
    }

    #[test]
    fn test_inspector_video_language_without_resolution_and_without_video_track() {
        let draft = SettingsDraft::new(PipelineMode::Remux);
        let row = Row::test("ep1.mkv");
        let no_subs = MatchedSubtitles::default();
        let mut entry = manifest_of(&["ep1.mkv"]).items.remove(0);
        let video_line = |entry: &ManifestItem, languages: &LanguagePreferences| {
            inspector_view(
                true,
                &draft,
                0,
                &row,
                Some(entry),
                None,
                None,
                &no_subs,
                false,
                &[],
                languages,
            )
            .video
        };

        // Video track with unknown resolution still displays its effective language.
        entry.metadata.video_language = Some("eng".into());
        assert_eq!(
            video_line(&entry, &LanguagePreferences::default()),
            "Unknown · English (eng)"
        );

        let override_jpn = LanguagePreferences {
            video: Some("jpn".into()),
            ..Default::default()
        };
        assert_eq!(
            video_line(&entry, &override_jpn),
            "Unknown · Japanese (jpn)"
        );

        // No video track at all omits any video language suffix even with an override.
        entry.metadata.video_language = None;
        assert_eq!(video_line(&entry, &override_jpn), "Unknown");
    }
}
