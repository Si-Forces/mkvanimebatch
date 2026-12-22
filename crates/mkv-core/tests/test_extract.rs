mod common;

use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

use common::{ScriptedRunner, Step};
use mkv_core::domain::{EpisodeInfo, MkvTrack, TrackProperties, SUBPROCESS_TIMEOUT};
use mkv_core::extract::{extract_mkv_file, select_subtitle_for_extraction, ExtractSummary};
use mkv_core::fonts::FontRegistry;
use mkv_core::log_line::LogLine;
use mkv_core::media_tool::MediaTool;
use mkv_core::scan::{InspectedVideo, MkvAttachment, MkvChapter, MkvmergeMetadata};

fn video_track() -> MkvTrack {
    MkvTrack {
        id: Some(0),
        track_type: "video".to_string(),
        codec: None,
        properties: TrackProperties::default(),
    }
}

fn inspected(tracks: Vec<MkvTrack>) -> InspectedVideo {
    InspectedVideo::new(MkvmergeMetadata {
        tracks,
        attachments: vec![],
        chapters: vec![],
    })
}

/// With nothing to extract, mkvextract is never spawned and nothing is written beside the video.
#[tokio::test]
async fn test_extract_mkv_file_no_work() {
    let dir = tempdir().unwrap();
    let mkv_path = dir.path().join("Show - 01.mkv");
    fs::File::create(&mkv_path).unwrap();
    let font_mgr = FontRegistry::new(dir.path().join("fonts"));

    let summary = extract_mkv_file(
        &mkv_path,
        &inspected(vec![video_track()]),
        &font_mgr,
        None,
        None,
        None,
        &ScriptedRunner::new([]),
    )
    .await
    .unwrap();
    assert_eq!(summary.extracted_sub, None);
    assert_eq!(summary.extracted_chapters, None);
    assert_eq!(summary.extracted_cover, None);
    assert_eq!(summary.extracted_fonts, 0);

    let entries: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["Show - 01.mkv"]);
}

fn ass_subtitle_track() -> MkvTrack {
    MkvTrack {
        id: Some(2),
        track_type: "subtitles".to_string(),
        codec: None,
        properties: TrackProperties {
            codec_id: Some("s_text/ass".to_string()),
            language: Some("eng".to_string()),
            ..Default::default()
        },
    }
}

/// mkvextract exits 1 when it finished with warnings: the extraction still succeeds, and the
/// warning reaches the summary log.
#[tokio::test]
async fn test_extract_mkv_file_logs_mkvextract_warnings_on_exit_code_1() {
    let dir = tempdir().unwrap();
    let mkv_path = dir.path().join("Show - 01.mkv");
    fs::File::create(&mkv_path).unwrap();
    let font_mgr = FontRegistry::new(dir.path().join("fonts"));
    let runner = ScriptedRunner::new([Step::exited(
        MediaTool::Mkvextract,
        1,
        "Warning: Cluster out of order\n",
        "",
    )
    .writes_extract_targets(b"[Script Info]\n")]);

    let summary = extract_mkv_file(
        &mkv_path,
        &inspected(vec![video_track(), ass_subtitle_track()]),
        &font_mgr,
        None,
        None,
        None,
        &runner,
    )
    .await
    .unwrap();

    assert!(
        summary
            .log
            .iter()
            .any(|l| l == &LogLine::warning("  Warning: Cluster out of order")),
        "log did not contain the warning: {:?}",
        summary.log
    );
    let extracted = summary.extracted_sub.expect("subtitle was not promoted");
    assert_eq!(fs::read(extracted).unwrap(), b"[Script Info]\n");
    assert!(matches!(
        runner.calls().as_slice(),
        [(MediaTool::Mkvextract, _)]
    ));
    assert_eq!(runner.timeouts(), [SUBPROCESS_TIMEOUT]);
}

/// A failed mkvextract run fails the item with no log lines, releases font claims, and promotes
/// no Sidecar or Extracted Font.
#[tokio::test]
async fn test_extract_mkv_file_fails_on_mkvextract_exit_code_2() {
    let dir = tempdir().unwrap();
    let mkv_path = dir.path().join("Show - 01.mkv");
    fs::File::create(&mkv_path).unwrap();
    let font_mgr = FontRegistry::new(dir.path().join("fonts"));
    let runner = ScriptedRunner::new([Step::exited(
        MediaTool::Mkvextract,
        2,
        "",
        "Error: cannot open file\n",
    )]);
    let inspected = InspectedVideo::new(MkvmergeMetadata {
        tracks: vec![video_track(), ass_subtitle_track()],
        attachments: vec![font_attachment(11, "Main.ttf")],
        chapters: vec![MkvChapter {
            num_entries: Some(3),
        }],
    });

    let err = extract_mkv_file(&mkv_path, &inspected, &font_mgr, None, None, None, &runner)
        .await
        .unwrap_err();

    assert_eq!(
        err.message,
        "mkvextract failed (exit code 2): Error: cannot open file"
    );
    assert_eq!(err.to_string(), err.message);
    assert!(err.log.is_empty());
    // Only the video and the font claim's staging directory (`fonts/.font_staging`, emptied by
    // the claim release) remain: no Sidecar, staging `TempDir`, or Extracted Font.
    let mut entries: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, ["Show - 01.mkv", "fonts"]);
    let fonts_entries: Vec<_> = fs::read_dir(dir.path().join("fonts"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(fonts_entries, [".font_staging"]);
    assert_eq!(
        fs::read_dir(dir.path().join("fonts").join(".font_staging"))
            .unwrap()
            .count(),
        0
    );
    // Dropping FontClaimsGuard released the claim so another episode can extract the font.
    assert!(font_mgr.claim("Main.ttf", 10).is_some());
}

/// A destination that cannot be created fails the item before mkvextract runs, with no log lines.
#[tokio::test]
async fn test_extract_mkv_file_fails_when_destination_cannot_be_created() {
    let dir = tempdir().unwrap();
    let mkv_path = dir.path().join("Show - 01.mkv");
    fs::File::create(&mkv_path).unwrap();
    let not_a_dir = dir.path().join("taken");
    fs::write(&not_a_dir, b"").unwrap();
    let font_mgr = FontRegistry::new(dir.path().join("fonts"));
    let runner = ScriptedRunner::new([]);
    let inspected = inspected(vec![video_track(), ass_subtitle_track()]);

    let err = extract_mkv_file(
        &mkv_path,
        &inspected,
        &font_mgr,
        Some(&not_a_dir),
        None,
        None,
        &runner,
    )
    .await
    .unwrap_err();

    assert!(
        err.message.starts_with(&format!(
            "Failed to create destination directory '{}': ",
            not_a_dir.display()
        )),
        "{}",
        err.message
    );
    assert!(err.log.is_empty());
    assert!(runner.calls().is_empty());
}

#[test]
fn test_subtitle_extraction_filename_format() {
    let inspected = inspected(vec![video_track(), ass_subtitle_track()]);
    let out = std::path::Path::new("/out");

    let parsed = EpisodeInfo::new("1", "E", "01");
    let (tid, path) =
        select_subtitle_for_extraction(&inspected, "Show - 01", out, Some(&parsed), None).unwrap();
    assert_eq!(tid, 2);
    assert_eq!(path, out.join("Show - 01_EP01_eng_track2.ass"));

    let (tid, path) =
        select_subtitle_for_extraction(&inspected, "Extras", out, None, None).unwrap();
    assert_eq!(tid, 2);
    assert_eq!(path, out.join("Extras_eng_track2.ass"));
}

#[test]
fn preferred_extract_ignores_srt_and_keeps_the_matching_ssa_region() {
    let subtitle = |id, codec: &str, lang: &str| MkvTrack {
        id: Some(id),
        properties: TrackProperties {
            codec_id: Some(codec.into()),
            language_ietf: Some(lang.into()),
            ..Default::default()
        },
        ..ass_subtitle_track()
    };
    let inspected = inspected(vec![
        video_track(),
        subtitle(1, "S_TEXT/UTF8", "en"),
        subtitle(2, "S_TEXT/ASS", "id"),
        subtitle(3, "S_TEXT/SSA", "en-GB"),
    ]);
    let out = Path::new("/out");
    let selected = select_subtitle_for_extraction(&inspected, "Show - 01", out, None, Some("eng"));
    assert_eq!(selected, Some((3, out.join("Show - 01_en-GB_track3.ass"))));
}

fn font_attachment(id: u32, name: &str) -> MkvAttachment {
    MkvAttachment {
        id: Some(id),
        file_name: Some(name.to_string()),
        content_type: Some("application/x-truetype-font".to_string()),
        size: Some(10),
    }
}

/// Extracts `fonts` from a video whose mkvextract run writes `content` to every attachment
/// target, and returns the summary.
async fn extract_fonts(fonts: &[MkvAttachment], content: &'static [u8]) -> ExtractSummary {
    let dir = tempdir().unwrap();
    let mkv_path = dir.path().join("Show - 01.mkv");
    fs::File::create(&mkv_path).unwrap();
    let font_mgr = FontRegistry::new(dir.path().join("fonts"));
    let runner = ScriptedRunner::new([
        Step::exited(MediaTool::Mkvextract, 0, "", "").writes_extract_targets(content)
    ]);
    let inspected = InspectedVideo::new(MkvmergeMetadata {
        tracks: vec![video_track()],
        attachments: fonts.to_vec(),
        chapters: vec![],
    });
    extract_mkv_file(&mkv_path, &inspected, &font_mgr, None, None, None, &runner)
        .await
        .unwrap()
}

/// A font mkvextract left empty is reported on the item's log; the item still completes and the
/// font count stays at zero.
#[tokio::test]
async fn test_extract_mkv_file_logs_a_font_that_was_not_saved() {
    let summary = extract_fonts(&[font_attachment(1, "Broken.ttf")], b"").await;

    assert_eq!(summary.extracted_fonts, 0);
    assert!(
        summary.log.iter().any(|l| l
            == &LogLine::warning(
                "   -> WARNING: Font 'Broken.ttf' was not saved: the extracted file is empty"
            )),
        "{:?}",
        summary.log
    );
    assert!(!summary.log.iter().any(|l| l.text.contains("new font(s)")));
}

/// A content duplicate is dedup working as designed: counted once and not warned about.
#[tokio::test]
async fn test_extract_mkv_file_does_not_warn_about_a_duplicate_font() {
    let fonts = [font_attachment(1, "A.ttf"), font_attachment(2, "B.ttf")];
    let summary = extract_fonts(&fonts, b"same font bytes").await;

    assert_eq!(summary.extracted_fonts, 1);
    assert!(
        !summary.log.iter().any(|l| l.text.contains("WARNING")),
        "{:?}",
        summary.log
    );
}

const CHAPTER_BYTES: &[u8] = b"<Chapters/>";
const TARGET_BYTES: &[u8] = b"extracted payload";

fn cover_attachment(id: u32, name: &str) -> MkvAttachment {
    MkvAttachment {
        id: Some(id),
        file_name: Some(name.to_string()),
        content_type: Some("image/jpeg".to_string()),
        size: Some(12),
    }
}

/// Blocks `promote_file` for the subtitle target of `Show - 01.mkv` while keeping `dest_dir`
/// writable for chapters, cover, and fonts. Returns the blocking subtitle target path.
fn block_subtitle_promotion(dest_dir: &Path) -> PathBuf {
    let sub_path = dest_dir.join("Show - 01_EP01_eng_track2.ass");
    fs::create_dir(&sub_path).unwrap();
    sub_path
}

/// Stages every mkvextract target (`<id>:<path>` and `chapters <path>`), optionally leaving
/// specified attachment/track IDs empty.
fn stage_extract_outputs(args: &[String], empty_ids: &[u32]) {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "chapters" {
            if let Some(path) = args.get(i + 1) {
                fs::write(path, CHAPTER_BYTES).unwrap();
            }
            i += 2;
            continue;
        }
        if let Some((id_str, path)) = args[i].split_once(':') {
            if let Ok(id) = id_str.parse::<u32>() {
                let bytes = if empty_ids.contains(&id) {
                    &[][..]
                } else {
                    TARGET_BYTES
                };
                fs::write(path, bytes).unwrap();
            }
        }
        i += 1;
    }
}

/// When subtitle Sidecar promotion fails after `mkvextract` succeeds, chapters, cover, and
/// Extracted Fonts are still promoted and logged in `ExtractError::log`, while the item
/// returns the subtitle promotion error and removes its `.tmp_extract_*` staging directory.
#[tokio::test]
async fn test_extract_mkv_file_promotes_chapters_cover_and_fonts_when_subtitle_promotion_fails() {
    let dir = tempdir().unwrap();
    let mkv_path = dir.path().join("Show - 01.mkv");
    fs::File::create(&mkv_path).unwrap();
    let fonts_dir = dir.path().join("fonts");
    let font_mgr = FontRegistry::new(fonts_dir.clone());

    let sub_path = block_subtitle_promotion(dir.path());
    let inspected = InspectedVideo::new(MkvmergeMetadata {
        tracks: vec![video_track(), ass_subtitle_track()],
        attachments: vec![
            cover_attachment(10, "cover.jpg"),
            font_attachment(11, "Main.ttf"),
            font_attachment(12, "Broken.ttf"),
        ],
        chapters: vec![MkvChapter {
            num_entries: Some(4),
        }],
    });
    let runner = ScriptedRunner::new([Step::exited(
        MediaTool::Mkvextract,
        1,
        "Warning: Cluster out of order\n",
        "",
    )
    .side_effect(|args| stage_extract_outputs(args, &[12]))]);

    let err = extract_mkv_file(&mkv_path, &inspected, &font_mgr, None, None, None, &runner)
        .await
        .unwrap_err();

    let expected_prefix = format!("Failed to promote subtitle to '{}': ", sub_path.display());
    assert!(
        err.message.starts_with(&expected_prefix),
        "unexpected error: {}",
        err.message
    );

    let expected_chapters = dir.path().join("Show - 01_EP01_chapters.xml");
    let expected_cover = dir.path().join("Show - 01_cover.jpg");
    let expected_font = fonts_dir.join("Main.ttf");

    assert_eq!(fs::read(&expected_chapters).unwrap(), CHAPTER_BYTES);
    assert_eq!(fs::read(&expected_cover).unwrap(), TARGET_BYTES);
    assert_eq!(fs::read(&expected_font).unwrap(), TARGET_BYTES);

    assert_eq!(
        err.log,
        vec![
            LogLine::step(format!("Processing: {}", mkv_path.display())),
            LogLine::warning("  Warning: Cluster out of order"),
            LogLine::note(format!("   -> Chapters: {}", expected_chapters.display())),
            LogLine::note(format!("   -> Cover: {}", expected_cover.display())),
            LogLine::warning(
                "   -> WARNING: Font 'Broken.ttf' was not saved: the extracted file is empty"
            ),
            LogLine::note("   -> Extracted 1 new font(s)."),
        ]
    );
    assert!(font_mgr.claim("Main.ttf", 10).is_none());
    assert!(font_mgr.claim("Broken.ttf", 10).is_some());
}
