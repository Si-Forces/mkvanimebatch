use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tempfile::tempdir;

use mkv_core::assets::SubIndex;
use mkv_core::extract::selected_subtitle;
use mkv_core::language::{canonical, LanguagePreferences};
use mkv_core::manifest::{generate_inspection_manifest, AudioSelection};
use mkv_core::media_tool::{Invocation, MediaTool, MediaToolRunner, RawOutcome, SubprocessRunner};
use mkv_core::pipeline::{BatchPipeline, CancellationToken, PipelineConfig, PipelineMode};
use mkv_core::request::{AssignmentKind, BatchRequest, TrackAssignment};
use mkv_core::scan::probe_video_mkvmerge;

fn media_command(command: &mut Command) {
    let output = command.output().expect("media tool must be installed");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn media_tools_available() -> bool {
    tools_available(&["ffmpeg", "mkvmerge", "mkvextract"])
}

/// Returns `false` when a Media Tool is missing and the real-media tests may skip.
///
/// CI and the release gate set `MKV_REQUIRE_MEDIA_TOOLS=1`, which turns a missing tool into a
/// failure, so a release cannot ship with these tests silently skipped. Without the variable,
/// a missing tool skips them.
fn tools_available(tools: &[&str]) -> bool {
    let missing: Vec<&str> = tools
        .iter()
        .copied()
        .filter(|binary| Command::new(binary).arg("--version").output().is_err())
        .collect();
    if missing.is_empty() {
        return true;
    }
    assert_ne!(
        env::var("MKV_REQUIRE_MEDIA_TOOLS").as_deref(),
        Ok("1"),
        "required media tools are unavailable: {}",
        missing.join(", ")
    );
    eprintln!(
        "Skipping real-media regression: install {} to run it",
        missing.join(", ")
    );
    false
}

async fn run_media(request: BatchRequest) {
    let config = BatchRequest {
        no_cache: Some(true),
        ..request
    }
    .resolve()
    .unwrap();
    let summary = BatchPipeline::new(config, None, CancellationToken::new())
        .run()
        .await
        .unwrap();
    assert_eq!(summary.completed, summary.total, "{:?}", summary.log);
}

fn sample_video(path: &Path) {
    media_command(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=s=16x16:r=1:d=1",
                "-c:v",
                "mpeg4",
            ])
            .arg(path),
    );
}

#[tokio::test]
async fn remux_uses_language_tags_without_title_words_or_subtitle_descriptors() {
    if !media_tools_available() {
        return;
    }
    let input = tempdir().unwrap();
    let output = tempdir().unwrap();
    let template = output.path().join("template.mkv");
    sample_video(&template);
    let cases = [
        ("To-Love-Ru - 01", ".eng", "en"),
        ("Show - 02", ".en-forced", "en"),
        ("Show - 03", ".en-US-forced", "en-US"),
        ("Show - 04", ".pt-full", "pt"),
        ("Show - 05", " track3_tso", "ts"),
        ("Hi-Fi Girl - 06", "", "und"),
        ("Show 07", " es-419-SDH-forced", "es-419"),
        ("Show 08", " WEB-DL_track3_hi", "hi"),
        ("Show 09", ".und-Latn", "und-Latn"),
    ];
    for (stem, tag, _) in cases {
        fs::copy(&template, input.path().join(format!("{stem}.mkv"))).unwrap();
        fs::write(
            input.path().join(format!("{stem}{tag}.srt")),
            b"1\n00:00:00,000 --> 00:00:00,900\nDIALOGUE\n",
        )
        .unwrap();
    }
    run_media(BatchRequest {
        input_dir: input.path().into(),
        out_dir: Some(output.path().into()),
        ..Default::default()
    })
    .await;
    for (stem, _, expected) in cases {
        let mkv = output.path().join(format!("{stem}.mkv"));
        let metadata = probe_video_mkvmerge(&mkv).await.unwrap();
        assert_eq!(metadata.tracks[1].properties.language(), expected, "{stem}");
    }
}

#[tokio::test]
async fn manual_subtitle_defaults_to_its_assigned_language_or_filename() {
    if !media_tools_available() {
        return;
    }
    let input = tempdir().unwrap();
    let output = tempdir().unwrap();
    let template = output.path().join("template.mkv");
    sample_video(&template);
    let assignment = |episode: &str, file: &str, language: Option<&str>| {
        let target_video = format!("Show - {episode}.mkv");
        fs::copy(&template, input.path().join(&target_video)).unwrap();
        fs::write(
            input.path().join(file),
            b"1\n00:00:00,000 --> 00:00:00,900\nMANUAL\n",
        )
        .unwrap();
        TrackAssignment {
            target_video,
            asset_path: file.into(),
            language: language.map(str::to_owned),
            track_type: AssignmentKind::Subtitle,
            title: None,
            offset_ms: None,
        }
    };
    run_media(BatchRequest {
        input_dir: input.path().into(),
        out_dir: Some(output.path().into()),
        languages: LanguagePreferences {
            subtitle: Some("ind".into()),
            ..Default::default()
        },
        assignments: Some(vec![
            assignment("01", "first.srt", Some("eng")),
            assignment("02", "second.pt-BR.srt", None),
            assignment("03", "third.srt", None),
            assignment("04", "fourth.jpn.srt", Some("")),
        ]),
        ..Default::default()
    })
    .await;
    for (ep, tag, title) in [
        ("01", "en", "English"),
        ("02", "pt-BR", "Portuguese"),
        ("03", "und", "Undetermined"),
        ("04", "ja", "Japanese"),
    ] {
        let mkv = output.path().join(format!("Show - {ep}.mkv"));
        let metadata = probe_video_mkvmerge(&mkv).await.unwrap();
        let sub = &metadata.tracks[1].properties;
        assert_eq!(sub.language(), tag);
        assert_eq!(sub.track_name.as_deref(), Some(title));
    }
}

#[tokio::test]
async fn remux_does_not_turn_omitted_audio_or_subtitle_languages_into_english() {
    if !media_tools_available() {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    let output = tmp.path().join("output");
    fs::create_dir(&input).unwrap();
    let raw = tmp.path().join("raw.mkv");
    media_command(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=s=16x16:r=1:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=d=1",
                "-c:v",
                "mpeg4",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&raw),
    );
    let raw_flac = tmp.path().join("raw-flac.mkv");
    media_command(
        Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&raw)
            .args(["-c:v", "copy", "-c:a", "flac"])
            .arg(&raw_flac),
    );
    let sub = tmp.path().join("embedded.srt");
    fs::write(&sub, b"1\n00:00:00,000 --> 00:00:00,900\nDIALOGUE\n").unwrap();
    // With IETF disabled on the fixture, mkvmerge omits both elements for default English.
    for (episode, source) in [("01", &raw), ("03", &raw_flac)] {
        media_command(
            Command::new("mkvmerge")
                .arg("-o")
                .arg(input.join(format!("Show - {episode}.mkv")))
                .args([
                    "--disable-language-ietf",
                    "--language",
                    "0:eng",
                    "--language",
                    "1:eng",
                ])
                .arg(source)
                .args(["--language", "0:eng"])
                .arg(&sub),
        );
    }
    // Explicit und on video stays und under Keep original, unlike omitted video language.
    media_command(
        Command::new("mkvmerge")
            .arg("-o")
            .arg(input.join("Show - 02.mkv"))
            .args(["--language", "0:und", "--language", "1:und"])
            .arg(&raw)
            .args(["--language", "0:und"])
            .arg(&sub),
    );
    let manifest = generate_inspection_manifest(&input, None, None)
        .await
        .unwrap();
    assert_eq!(
        manifest.items[0].metadata.video_language.as_deref(),
        Some("eng")
    );
    assert_eq!(
        manifest.items[1].metadata.video_language.as_deref(),
        Some("und")
    );

    run_media(BatchRequest {
        input_dir: input,
        out_dir: Some(output.clone()),
        languages: LanguagePreferences {
            audio: Some("eng".into()),
            ..Default::default()
        },
        ..Default::default()
    })
    .await;
    for (episode, codec) in [("01", "A_PCM/INT/LIT"), ("03", "A_OPUS")] {
        let result = probe_video_mkvmerge(&output.join(format!("Show - {episode}.mkv")))
            .await
            .unwrap();
        let track = |kind: &str| {
            &result
                .tracks
                .iter()
                .find(|t| t.track_type == kind)
                .unwrap()
                .properties
        };
        assert_eq!(canonical(track("video").language()), Some("eng"));
        assert_eq!(track("audio").codec_id.as_deref(), Some(codec));
        assert_eq!(track("audio").language(), "und");
        assert_eq!(track("subtitles").language(), "und");
    }

    let explicit = probe_video_mkvmerge(&output.join("Show - 02.mkv"))
        .await
        .unwrap();
    assert_eq!(explicit.tracks[0].properties.language(), "und");
}

#[tokio::test]
async fn automatic_remux_and_extract_prefer_ietf_dialogue_over_legacy_signs() {
    if !media_tools_available() || !tools_available(&["mkvpropedit"]) {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    let remux_out = tmp.path().join("remux");
    let extract_out = tmp.path().join("extract");
    fs::create_dir(&input).unwrap();
    let raw = tmp.path().join("video.mkv");
    sample_video(&raw);
    let signs = tmp.path().join("signs.ass");
    let dialogue = tmp.path().join("dialogue.ass");
    for (path, text) in [(&signs, "SIGNS"), (&dialogue, "DIALOGUE")] {
        fs::write(
            path,
            format!(
                "[Script Info]\nScriptType: v4.00+\n[Events]\n\
                Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
                Dialogue: 0,0:00:00.00,0:00:00.90,Default,,0,0,0,,{text}\n"
            ),
        )
        .unwrap();
    }
    let video = input.join("Show - 01.mkv");
    media_command(
        Command::new("mkvmerge")
            .arg("-o")
            .arg(&video)
            .arg(&raw)
            .args(["--language", "0:ind", "--track-name", "0:Signs"])
            .arg(&signs)
            .args(["--language", "0:id-ID", "--track-name", "0:Dialogue"])
            .arg(&dialogue),
    );
    // Keep the Signs track legacy-only beside the IETF-tagged Dialogue track.
    media_command(Command::new("mkvpropedit").arg(&video).args([
        "--edit",
        "track:s1",
        "--delete",
        "language-ietf",
    ]));

    run_media(BatchRequest {
        input_dir: input.clone(),
        out_dir: Some(remux_out.clone()),
        ..Default::default()
    })
    .await;
    let remuxed = probe_video_mkvmerge(&remux_out.join("Show - 01.mkv"))
        .await
        .unwrap();
    assert_eq!(remuxed.tracks[1].properties.language(), "id-ID");
    assert_eq!(
        remuxed.tracks[1].properties.track_name.as_deref(),
        Some("Dialogue")
    );

    run_media(BatchRequest {
        input_dir: input,
        out_dir: Some(extract_out.clone()),
        mode: PipelineMode::Extract,
        ..Default::default()
    })
    .await;
    let extracted = fs::read_to_string(extract_out.join("Show - 01_EP01_id-ID_track2.ass"))
        .expect("Automatic Extract should pick the Dialogue track");
    assert!(extracted.contains("DIALOGUE"));
    assert!(!extracted.contains("SIGNS"));
}

#[tokio::test]
async fn hearing_impaired_numeric_region_subtitles_route_to_matching_episode() {
    if !media_tools_available() {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    let output = tmp.path().join("output");
    fs::create_dir(&input).unwrap();
    let template = tmp.path().join("template.mkv");
    sample_video(&template);
    for video in ["Show 01.mkv", "Show 02.mkv", "Show 419.mkv"] {
        fs::copy(&template, input.join(video)).unwrap();
    }
    for sub in ["Show 01.es-419-HI.srt", "Show 02.es-419-HI-forced.srt"] {
        fs::write(
            input.join(sub),
            b"1\n00:00:00,000 --> 00:00:00,900\nSPANISH\n",
        )
        .unwrap();
    }
    let config = BatchRequest {
        input_dir: input,
        out_dir: Some(output.clone()),
        no_cache: Some(true),
        ..Default::default()
    }
    .resolve()
    .unwrap();
    let summary = BatchPipeline::new(config, None, CancellationToken::new())
        .run()
        .await
        .unwrap();
    assert_eq!(
        (summary.completed, summary.skipped, summary.errors),
        (2, 1, 0),
        "{:?}",
        summary.log
    );
    for video in ["Show 01.mkv", "Show 02.mkv"] {
        let metadata = probe_video_mkvmerge(&output.join(video)).await.unwrap();
        assert_eq!(
            metadata.tracks[1].properties.language(),
            "es-419",
            "{video}"
        );
    }
    assert!(!output.join("Show 419.mkv").exists());
}

#[tokio::test]
async fn remux_preferences_match_preview_and_preserve_regional_audio() {
    if !media_tools_available() || !tools_available(&["mkvpropedit"]) {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("release");
    fs::create_dir(&input).unwrap();
    let video = input.join("Show - 01.mkv");
    let raw = tmp.path().join("raw.mkv");
    media_command(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=s=16x16:r=1:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=d=1",
                "-map",
                "0:v",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "1:a",
                "-map",
                "1:a",
                "-map",
                "1:a",
                "-map",
                "1:a",
                "-c:v",
                "mpeg4",
                "-c:a",
                "pcm_s16le",
                "-c:a:4",
                "flac",
            ])
            .arg(&raw),
    );
    let embedded = tmp.path().join("embedded.srt");
    fs::write(&embedded, b"1\n00:00:00,000 --> 00:00:00,900\nINDONESIAN\n").unwrap();
    fs::write(
        input.join("Show - 01.eng.srt"),
        b"1\n00:00:00,000 --> 00:00:00,900\nENGLISH\n",
    )
    .unwrap();
    media_command(
        Command::new("mkvmerge")
            .arg("-o")
            .arg(&video)
            .args([
                "--language",
                "0:en-GB",
                "--track-name",
                "0:First",
                "--language",
                "1:deu",
                "--language",
                "2:ja-JP",
                "--language",
                "3:en-US",
                "--commentary-flag",
                "3:yes",
                "--language",
                "4:en-AU",
                "--visual-impaired-flag",
                "4:yes",
                "--language",
                "5:und",
                "--language",
                "6:en-GB",
            ])
            .arg(&raw)
            .args(["--language", "0:ind"])
            .arg(&embedded),
    );

    // Change only the FLAC track's legacy tag, leaving LanguageIETF=en-GB authoritative.
    media_command(Command::new("mkvpropedit").arg(&video).args([
        "--disable-language-ietf",
        "--edit",
        "track:a5",
        "--set",
        "language=und",
    ]));
    let source = fs::read(&video).unwrap();

    let manifest = generate_inspection_manifest(&input, None, None)
        .await
        .unwrap();
    let item = &manifest.items[0];
    let subs = SubIndex::from_candidates(&manifest.subtitle_candidates[&item.release]);
    let preferred = LanguagePreferences {
        video: Some("jpn".into()),
        audio: Some("eng".into()),
        subtitle: Some("ind".into()),
    };
    for (name, languages, video_tag, audio_tag, sub_tag) in [
        (
            "automatic",
            LanguagePreferences::default(),
            "en-GB",
            "ja-JP",
            "en",
        ),
        ("explicit", preferred, "ja", "en-GB", "id"),
    ] {
        let AudioSelection::Track(audio) = item.metadata.select_audio(languages.audio.as_deref())
        else {
            panic!("missing audio preview")
        };
        let preview = subs.match_episode(
            &item.name,
            &item.release,
            &item.metadata.subtitle_tracks,
            None,
            languages.subtitle.as_deref(),
        );
        let output = tmp.path().join(name);
        run_media(BatchRequest {
            input_dir: input.clone(),
            out_dir: Some(output.clone()),
            languages,
            ..Default::default()
        })
        .await;
        let result = probe_video_mkvmerge(&output.join(&item.name))
            .await
            .unwrap();
        assert_eq!(result.tracks.len(), 3);
        let track = |kind: &str| {
            &result
                .tracks
                .iter()
                .find(|t| t.track_type == kind)
                .unwrap()
                .properties
        };
        assert_eq!(track("video").track_name.as_deref(), Some("First"));
        assert_eq!(track("video").language(), video_tag);
        assert_eq!(track("audio").language(), audio_tag);
        assert_eq!(track("audio").language(), audio.language);
        assert_eq!(track("subtitles").language(), sub_tag);
        assert_eq!(
            canonical(track("subtitles").language()),
            canonical(&preview.selected().unwrap().language)
        );
        if name == "explicit" {
            assert_eq!(track("video").language.as_deref(), Some("jpn"));
            assert_eq!(track("audio").codec_id.as_deref(), Some("A_OPUS"));
        }
    }
    assert_eq!(fs::read(&video).unwrap(), source);
}

#[tokio::test]
async fn extract_matches_english_ssa_before_ass_but_ignores_english_srt() {
    if !media_tools_available() {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    let output = tmp.path().join("output");
    fs::create_dir(&input).unwrap();
    let raw = tmp.path().join("video.mkv");
    sample_video(&raw);
    let ass = tmp.path().join("indonesian.ass");
    let ssa = tmp.path().join("english.ssa");
    let srt = tmp.path().join("english.srt");
    fs::write(
        &ass,
        "[Script Info]\nScriptType: v4.00+\n[Events]\n\
        Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
        Dialogue: 0,0:00:00.00,0:00:00.90,Default,,0,0,0,,INDONESIAN ASS\n",
    )
    .unwrap();
    fs::write(
        &ssa,
        "[Script Info]\nScriptType: v4.00\n[Events]\n\
        Format: Marked, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
        Dialogue: Marked=0,0:00:00.00,0:00:00.90,Default,,0,0,0,,ENGLISH SSA\n",
    )
    .unwrap();
    fs::write(&srt, b"1\n00:00:00,000 --> 00:00:00,900\nENGLISH SRT\n").unwrap();
    let first = input.join("Show - 01.mkv");
    media_command(
        Command::new("mkvmerge")
            .arg("-o")
            .arg(&first)
            .arg(&raw)
            .args(["--language", "0:ind"])
            .arg(&ass)
            .args(["--language", "0:eng"])
            .arg(&ssa)
            .args(["--language", "0:eng"])
            .arg(&srt),
    );
    media_command(
        Command::new("mkvmerge")
            .arg("-o")
            .arg(input.join("Show - 02.mkv"))
            .args(["--subtitle-tracks", "1,3"])
            .arg(&first),
    );

    let manifest = generate_inspection_manifest(&input, None, None)
        .await
        .unwrap();
    run_media(BatchRequest {
        input_dir: input,
        out_dir: Some(output.clone()),
        mode: PipelineMode::Extract,
        languages: LanguagePreferences {
            subtitle: Some("eng".into()),
            ..Default::default()
        },
        ..Default::default()
    })
    .await;
    for (idx, ep, tag, text) in [
        (0, "01", "eng", "ENGLISH SSA"),
        (1, "02", "ind", "INDONESIAN ASS"),
    ] {
        let tracks = &manifest.items[idx].metadata.subtitle_tracks;
        let (id, language) = selected_subtitle(tracks, Some("eng")).unwrap();
        assert_eq!(canonical(&language), Some(tag));
        let sidecar = output.join(format!("Show - {ep}_EP{ep}_{tag}_track{id}.ass"));
        assert!(fs::read_to_string(sidecar).unwrap().contains(text));
    }
}

async fn remux_media_case(input: &Path, assets: &Path, output: &Path) -> (String, String, Vec<u8>) {
    let pipeline = BatchPipeline::new(
        PipelineConfig {
            mode: PipelineMode::Remux,
            input_dir: input.to_path_buf(),
            out_dir: Some(output.to_path_buf()),
            assets_dir: Some(assets.to_path_buf()),
            no_cache: true,
            ..Default::default()
        },
        None,
        CancellationToken::new(),
    );
    let summary = pipeline.run().await.unwrap();
    assert_eq!(
        (summary.completed, summary.errors),
        (1, 0),
        "{:?}",
        summary.log
    );
    let mkv = output.join("Season 01/Show - 01.mkv");
    let metadata = mkv_core::scan::probe_video_mkvmerge(&mkv).await.unwrap();
    let subtitle = metadata
        .tracks
        .iter()
        .find(|track| track.track_type == "subtitles")
        .unwrap();
    let subtitle_id = subtitle.id.unwrap();
    let subtitle_path = output.join("selected.srt");
    media_command(
        Command::new("mkvextract")
            .arg("tracks")
            .arg(&mkv)
            .arg(format!("{subtitle_id}:{}", subtitle_path.display())),
    );
    let cover = metadata
        .attachments
        .iter()
        .find(|attachment| {
            attachment
                .file_name
                .as_deref()
                .is_some_and(|name| name.starts_with("cover."))
        })
        .unwrap();
    let extracted = output.join("selected-cover");
    media_command(
        Command::new("mkvextract")
            .arg("attachments")
            .arg(&mkv)
            .arg(format!("{}:{}", cover.id.unwrap(), extracted.display())),
    );
    (
        subtitle.properties.language.clone().unwrap(),
        fs::read_to_string(subtitle_path).unwrap(),
        fs::read(extracted).unwrap(),
    )
}

#[tokio::test]
async fn test_real_remux_subtitle_ladder_and_advertised_cover_names() {
    if !media_tools_available() {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    let season = input.join("Season 01");
    let assets = tmp.path().join("assets");
    fs::create_dir_all(&season).unwrap();
    fs::create_dir_all(&assets).unwrap();
    let video = season.join("Show - 01.mkv");
    let embedded = tmp.path().join("embedded.srt");
    fs::write(
        &embedded,
        b"1\n00:00:00,000 --> 00:00:00,900\nEMBEDDED INDONESIAN\n",
    )
    .unwrap();
    let raw = tmp.path().join("raw.mkv");
    media_command(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:r=1:d=1",
                "-i",
            ])
            .arg(&embedded)
            .args([
                "-map",
                "0:v",
                "-map",
                "1:s",
                "-c:v",
                "mpeg4",
                "-c:s",
                "srt",
                "-metadata:s:s:0",
                "language=ind",
                "-y",
            ])
            .arg(&raw),
    );
    let source_art = tmp.path().join("source.png");
    fs::write(&source_art, b"SOURCE COVER").unwrap();
    let source_font = tmp.path().join("source.ttf");
    fs::write(&source_font, b"SOURCE FONT").unwrap();
    media_command(
        Command::new("mkvmerge")
            .arg("-o")
            .arg(&video)
            .args([
                "--attachment-name",
                "cover.png",
                "--attachment-mime-type",
                "image/png",
                "--attach-file",
            ])
            .arg(&source_art)
            .args([
                "--attachment-name",
                "Test.ttf",
                "--attachment-mime-type",
                "application/x-truetype-font",
                "--attach-file",
            ])
            .arg(&source_font)
            .arg(&raw),
    );

    let local = season.join("Show - 01.eng.srt");
    let parent = input.join("Show - 01.eng.srt");
    fs::write(&local, b"1\n00:00:00,000 --> 00:00:00,900\nLOCAL ENGLISH\n").unwrap();
    fs::write(
        &parent,
        b"1\n00:00:00,000 --> 00:00:00,900\nPARENT ENGLISH\n",
    )
    .unwrap();
    fs::write(assets.join("cover.jpg"), b"FALLBACK COVER").unwrap();
    fs::write(
        assets.join("Show - 01.eng.srt"),
        b"1\n00:00:00,000 --> 00:00:00,900\nFALLBACK ENGLISH\n",
    )
    .unwrap();

    for (idx, name) in [
        "cover.jpg",
        "folder.jpg",
        "Show - 01_cover.jpg",
        "Show - 01.cover.jpg",
        "Show - 01.jpg",
    ]
    .iter()
    .enumerate()
    {
        let cover = season.join(name);
        let expected = format!("LOCAL COVER {idx}");
        fs::write(&cover, expected.as_bytes()).unwrap();
        let output = tmp.path().join(format!("out-{idx}"));
        let (language, subtitle, attachment) = remux_media_case(&input, &assets, &output).await;
        assert_eq!(language, "eng");
        assert!(subtitle.contains("LOCAL ENGLISH"));
        assert_eq!(attachment, expected.as_bytes());
        if idx == 0 {
            let metadata =
                mkv_core::scan::probe_video_mkvmerge(&output.join("Season 01/Show - 01.mkv"))
                    .await
                    .unwrap();
            assert!(metadata
                .attachments
                .iter()
                .any(|att| att.file_name.as_deref() == Some("Test.ttf")));
        }
        fs::remove_file(cover).unwrap();
    }

    let extract_out = tmp.path().join("extracted");
    let font_out = extract_out.join("Season 01/fonts");
    fs::create_dir_all(&font_out).unwrap();
    let user_font = font_out.join("User.ttf");
    fs::write(&user_font, b"USER FONT").unwrap();
    let extract = BatchPipeline::new(
        PipelineConfig {
            mode: PipelineMode::Extract,
            input_dir: input.clone(),
            out_dir: Some(extract_out),
            no_cache: true,
            ..Default::default()
        },
        None,
        CancellationToken::new(),
    );
    let extracted = extract.run().await.unwrap();
    assert_eq!(
        (extracted.completed, extracted.errors),
        (1, 0),
        "{:?}",
        extracted.log
    );
    assert_eq!(fs::read(font_out.join("Test.ttf")).unwrap(), b"SOURCE FONT");
    assert_eq!(fs::read(user_font).unwrap(), b"USER FONT");

    fs::remove_file(&local).unwrap();
    let ancestor_cover = input.join("folder.jpg");
    fs::write(&ancestor_cover, b"ANCESTOR COVER").unwrap();
    let (language, subtitle, attachment) =
        remux_media_case(&input, &assets, &tmp.path().join("ancestor")).await;
    assert_eq!(language, "ind");
    assert!(subtitle.contains("EMBEDDED INDONESIAN"));
    assert_eq!(attachment, b"ANCESTOR COVER");

    fs::remove_file(ancestor_cover).unwrap();
    let (language, subtitle, attachment) =
        remux_media_case(&input, &assets, &tmp.path().join("embedded")).await;
    assert_eq!(language, "ind");
    assert!(subtitle.contains("EMBEDDED INDONESIAN"));
    assert_eq!(attachment, b"SOURCE COVER");

    let no_embedded = tmp.path().join("no-embedded.mkv");
    media_command(
        Command::new("mkvmerge")
            .arg("-o")
            .arg(&no_embedded)
            .args(["--no-subtitles", "--no-attachments"])
            .arg(&video),
    );
    fs::copy(no_embedded, &video).unwrap();
    let (language, subtitle, attachment) =
        remux_media_case(&input, &assets, &tmp.path().join("fallback")).await;
    assert_eq!(language, "eng");
    assert!(subtitle.contains("PARENT ENGLISH"));
    assert_eq!(attachment, b"FALLBACK COVER");
}

/// ffmpeg copies the source chapters into the temporary Opus file. If mkvmerge reads them
/// from both inputs, every chapter appears twice in the output.
#[tokio::test]
async fn test_real_remux_transcoded_flac_keeps_chapters_once() {
    if !media_tools_available() {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    fs::create_dir_all(&input).unwrap();
    let chapters = tmp.path().join("chapters.txt");
    fs::write(
        &chapters,
        ";FFMETADATA1\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=Opening\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1000\ntitle=Part A\n",
    )
    .unwrap();
    media_command(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:r=1:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=d=1",
                "-i",
            ])
            .arg(&chapters)
            .args([
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map_chapters",
                "2",
                "-c:v",
                "mpeg4",
                "-c:a",
                "flac",
                "-y",
            ])
            .arg(input.join("Show - 01.mkv")),
    );
    // Remux skips a video with no subtitle to add.
    fs::write(
        input.join("Show - 01.eng.srt"),
        b"1\n00:00:00,000 --> 00:00:00,900\nENGLISH\n",
    )
    .unwrap();

    let output = tmp.path().join("out");
    let summary = BatchPipeline::new(
        PipelineConfig {
            mode: PipelineMode::Remux,
            input_dir: input,
            out_dir: Some(output.clone()),
            no_cache: true,
            ..Default::default()
        },
        None,
        CancellationToken::new(),
    )
    .run()
    .await
    .unwrap();
    assert_eq!(
        (summary.completed, summary.errors),
        (1, 0),
        "{:?}",
        summary.log
    );

    let metadata = mkv_core::scan::probe_video_mkvmerge(&output.join("Show - 01.mkv"))
        .await
        .unwrap();
    assert!(metadata
        .tracks
        .iter()
        .any(|track| track.properties.codec_id.as_deref() == Some("A_OPUS")));
    let entries: u32 = metadata
        .chapters
        .iter()
        .filter_map(|chapter| chapter.num_entries)
        .sum();
    assert_eq!(entries, 2, "{:?}", summary.log);
    // The Opus track is the output's only audio, marked default (#177).
    let audio_defaults: Vec<bool> = track_default_flags(&output.join("Show - 01.mkv"))
        .into_iter()
        .filter(|(kind, ..)| kind == "audio")
        .map(|(.., default)| default)
        .collect();
    assert_eq!(audio_defaults, [true], "{:?}", summary.log);
}

/// ffmpeg's libopus refuses more than 256k for a mono track, so a 320k request (the Hi-Fi
/// preset's) is capped to 256k and the item completes.
#[tokio::test]
async fn test_real_remux_caps_the_opus_bitrate_of_a_mono_flac() {
    if !media_tools_available() {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    fs::create_dir_all(&input).unwrap();
    // lavfi's sine source is mono.
    media_command(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:r=1:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=d=1",
                "-c:v",
                "mpeg4",
                "-c:a",
                "flac",
                "-y",
            ])
            .arg(input.join("Show - 01.mkv")),
    );
    fs::write(
        input.join("Show - 01.eng.srt"),
        b"1\n00:00:00,000 --> 00:00:00,900\nENGLISH\n",
    )
    .unwrap();

    let summary = BatchPipeline::new(
        PipelineConfig {
            mode: PipelineMode::Remux,
            input_dir: input,
            out_dir: Some(tmp.path().join("out")),
            no_cache: true,
            bitrate: "320k".to_string(),
            ..Default::default()
        },
        None,
        CancellationToken::new(),
    )
    .run()
    .await
    .unwrap();
    assert_eq!(
        (summary.completed, summary.errors),
        (1, 0),
        "{:?}",
        summary.log
    );
    // The 320k request reached the transcode and was capped there.
    assert!(
        summary
            .log
            .iter()
            .any(|line| line.text.contains("Opus bitrate 320k")
                && line.text.contains("encoding at 256k")),
        "{:?}",
        summary.log
    );
}

/// Each track of `mkv` as (type, language, default flag), read from `mkvmerge -J`, since
/// `MkvTrack` does not carry the default flag.
fn track_default_flags(mkv: &Path) -> Vec<(String, String, bool)> {
    let identify = Command::new("mkvmerge")
        .arg("-J")
        .arg(mkv)
        .output()
        .expect("mkvmerge must be installed");
    assert!(identify.status.success());
    let json: serde_json::Value = serde_json::from_slice(&identify.stdout).unwrap();
    json["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| {
            let properties = &track["properties"];
            (
                track["type"].as_str().unwrap().to_owned(),
                properties["language"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                properties["default_track"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// The selector keeps the Indonesian subtitle and the Japanese audio over the English tracks the
/// source marked default; the output must mark the kept tracks default, or players may not play
/// or show them (#177).
#[tokio::test]
async fn test_real_remux_marks_the_kept_tracks_default() {
    if !media_tools_available() {
        return;
    }
    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    fs::create_dir_all(&input).unwrap();
    let english = tmp.path().join("english.srt");
    fs::write(&english, b"1\n00:00:00,000 --> 00:00:00,900\nENGLISH\n").unwrap();
    let indonesian = tmp.path().join("indonesian.srt");
    fs::write(
        &indonesian,
        b"1\n00:00:00,000 --> 00:00:00,900\nINDONESIAN\n",
    )
    .unwrap();
    let raw = tmp.path().join("raw.mkv");
    // Track ids: 0 video, 1 English audio, 2 Japanese audio, 3 English and 4 Indonesian
    // subtitles.
    media_command(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:r=1:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=d=1",
                "-i",
            ])
            .arg(&english)
            .arg("-i")
            .arg(&indonesian)
            .args([
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "1:a",
                "-map",
                "2:s",
                "-map",
                "3:s",
                "-c:v",
                "mpeg4",
                "-c:a",
                "pcm_s16le",
                "-c:s",
                "srt",
                "-metadata:s:a:0",
                "language=eng",
                "-metadata:s:a:1",
                "language=jpn",
                "-metadata:s:s:0",
                "language=eng",
                "-metadata:s:s:1",
                "language=ind",
                "-y",
            ])
            .arg(&raw),
    );
    media_command(
        Command::new("mkvmerge")
            .arg("-o")
            .arg(input.join("Show - 01.mkv"))
            .args([
                "--default-track-flag",
                "1:yes",
                "--default-track-flag",
                "2:no",
                "--default-track-flag",
                "3:yes",
                "--default-track-flag",
                "4:no",
            ])
            .arg(&raw),
    );

    let output = tmp.path().join("out");
    let summary = BatchPipeline::new(
        PipelineConfig {
            mode: PipelineMode::Remux,
            input_dir: input,
            out_dir: Some(output.clone()),
            no_cache: true,
            ..Default::default()
        },
        None,
        CancellationToken::new(),
    )
    .run()
    .await
    .unwrap();
    assert_eq!(
        (summary.completed, summary.errors),
        (1, 0),
        "{:?}",
        summary.log
    );

    let flags = track_default_flags(&output.join("Show - 01.mkv"));
    let kept: Vec<(&str, &str, bool)> = flags
        .iter()
        .filter(|(kind, ..)| kind != "video")
        .map(|(kind, language, default)| (kind.as_str(), language.as_str(), *default))
        .collect();
    assert_eq!(
        kept,
        [("audio", "jpn", true), ("subtitles", "ind", true)],
        "{flags:?}"
    );
}

/// ffmpeg arguments that keep it running in real time for an hour (`-re` stops it rendering
/// the silence at once), tagged with `marker` so a test can find the process by its command
/// line.
fn long_running_ffmpeg_args(marker: &str) -> Vec<OsString> {
    [
        "-hide_banner",
        "-re",
        "-f",
        "lavfi",
        "-i",
        "anullsrc",
        "-t",
        // Long enough to outlive every test that waits on it, short enough that a kill that
        // failed would not leave the tool running for long.
        "120",
        "-metadata",
        &format!("comment={marker}"),
        "-f",
        "null",
        "-",
    ]
    .map(OsString::from)
    .to_vec()
}

/// Whether a live process has `marker` in its command line. A zombie has an empty command
/// line, so a killed but unreaped child does not count.
#[cfg(target_os = "linux")]
fn process_with_marker_exists(marker: &str) -> bool {
    fs::read_dir("/proc")
        .unwrap()
        .flatten()
        // A process may exit between the listing and the read.
        .filter_map(|entry| fs::read(entry.path().join("cmdline")).ok())
        .any(|cmdline| String::from_utf8_lossy(&cmdline).contains(marker))
}

/// How long a process may take to appear after spawning, or to go after being killed.
#[cfg(target_os = "linux")]
const MARKER_DEADLINE: Duration = Duration::from_secs(5);

/// Polls until `process_with_marker_exists(marker) == expected`, failing after
/// `MARKER_DEADLINE`.
#[cfg(target_os = "linux")]
async fn wait_for_marker(marker: &str, expected: bool) {
    use std::time::Instant;

    let deadline = Instant::now() + MARKER_DEADLINE;
    while process_with_marker_exists(marker) != expected {
        assert!(
            Instant::now() < deadline,
            "process with marker {marker} {} within {MARKER_DEADLINE:?}",
            if expected {
                "never appeared"
            } else {
                "survived"
            }
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The timeout branch of `SubprocessRunner`: a tool still running when it elapses is killed and
/// reported as `TimedOut`.
#[tokio::test]
async fn test_real_subprocess_runner_times_out_and_kills_the_tool() {
    if !media_tools_available() {
        return;
    }
    let marker = format!("timeout-test-{}", std::process::id());
    let args = long_running_ffmpeg_args(&marker);

    let task = tokio::spawn(async move {
        SubprocessRunner
            .run(Invocation {
                tool: MediaTool::Ffmpeg,
                args: &args,
                timeout: Duration::from_secs(2),
                on_stdout_line: None,
            })
            .await
    });
    // The tool must be seen running, so its absence below proves the timeout killed it.
    #[cfg(target_os = "linux")]
    wait_for_marker(&marker, true).await;

    assert_eq!(task.await.unwrap(), RawOutcome::TimedOut);
    #[cfg(target_os = "linux")]
    wait_for_marker(&marker, false).await;
}

/// ADR-0006: dropping the runner future, as a stop does, kills the tool.
#[tokio::test]
async fn test_real_subprocess_runner_kills_the_tool_when_the_future_is_dropped() {
    if !media_tools_available() {
        return;
    }
    let marker = format!("drop-test-{}", std::process::id());
    let args = long_running_ffmpeg_args(&marker);

    let task = tokio::spawn(async move {
        SubprocessRunner
            .run(Invocation {
                tool: MediaTool::Ffmpeg,
                args: &args,
                timeout: Duration::from_secs(60),
                on_stdout_line: None,
            })
            .await
    });
    // Without /proc the drop below still runs, but nothing observes the process, so this
    // test only checks that dropping the future does not hang or panic there.
    #[cfg(target_os = "linux")]
    wait_for_marker(&marker, true).await;

    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    #[cfg(target_os = "linux")]
    wait_for_marker(&marker, false).await;
}
