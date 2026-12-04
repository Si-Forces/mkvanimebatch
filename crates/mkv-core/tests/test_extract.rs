mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::tempdir;

use common::{seeded_cache, ScriptedRunner, Step};
use mkv_core::domain::{EpisodeInfo, ItemOutcome, MkvTrack, TrackProperties, SUBPROCESS_TIMEOUT};
use mkv_core::extract::{extract_mkv_file, select_subtitle_for_extraction, ExtractSummary};
use mkv_core::fonts::{FontHashMemo, FontRegistry};
use mkv_core::log_line::{LogKind, LogLine};
use mkv_core::media_tool::MediaTool;
use mkv_core::pipeline::{
    create_event_channel, create_log_channel, BatchPipeline, CancellationToken, JobEvent,
    PipelineConfig, PipelineMode, PipelineSummary,
};
use mkv_core::scan::{
    InspectedVideo, MkvAttachment, MkvChapter, MkvmergeMetadata, PersistentInspectCache,
};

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
    let font_mgr = FontRegistry::new(dir.path().join("fonts"), None);

    let summary = extract_mkv_file(
        &mkv_path,
        &inspected(vec![video_track()]),
        &font_mgr,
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
    ass_subtitle_track_with_lang("eng")
}

fn ass_subtitle_track_with_lang(lang: impl Into<String>) -> MkvTrack {
    MkvTrack {
        id: Some(2),
        track_type: "subtitles".to_string(),
        codec: None,
        properties: TrackProperties {
            codec_id: Some("s_text/ass".to_string()),
            language: Some(lang.into()),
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
    let font_mgr = FontRegistry::new(dir.path().join("fonts"), None);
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
    let font_mgr = FontRegistry::new(dir.path().join("fonts"), None);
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

    let err = extract_mkv_file(&mkv_path, &inspected, &font_mgr, None, None, &runner)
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
    let font_mgr = FontRegistry::new(dir.path().join("fonts"), None);
    let runner = ScriptedRunner::new([]);
    let inspected = inspected(vec![video_track(), ass_subtitle_track()]);

    let err = extract_mkv_file(
        &mkv_path,
        &inspected,
        &font_mgr,
        Some(&not_a_dir),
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
        select_subtitle_for_extraction(&inspected, "Show - 01", out, Some(&parsed)).unwrap();
    assert_eq!(tid, 2);
    assert_eq!(path, out.join("Show - 01_EP01_eng_track2.ass"));

    let (tid, path) = select_subtitle_for_extraction(&inspected, "Extras", out, None).unwrap();
    assert_eq!(tid, 2);
    assert_eq!(path, out.join("Extras_eng_track2.ass"));
}

#[test]
fn test_select_subtitle_for_extraction_sanitizes_path_traversal() {
    let dir = tempdir().unwrap();
    let test_payloads = [
        "../../evil/escape",
        "/abs/x/traversal",
        "..\\windows\\escape",
        "CON",
        "",
        "   ",
        "..",
    ];

    for payload in test_payloads {
        let subtitle = MkvTrack {
            id: Some(1),
            track_type: "subtitles".to_string(),
            codec: Some("S_TEXT/ASS".to_string()),
            properties: TrackProperties {
                language: Some(payload.to_string()),
                codec_id: Some("S_TEXT/ASS".to_string()),
                ..Default::default()
            },
        };
        let selected = select_subtitle_for_extraction(
            &inspected(vec![video_track(), subtitle]),
            "Episode_01",
            dir.path(),
            None,
        );
        let (track_id, sub_path) =
            selected.unwrap_or_else(|| panic!("Failed for payload: {payload:?}"));
        assert_eq!(track_id, 1);
        assert!(
            !sub_path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
            "Sub path contains ParentDir traversal component for {payload:?}: {sub_path:?}"
        );
        assert_eq!(
            sub_path.parent(),
            Some(dir.path()),
            "Sub path is not an immediate child of target dir for {payload:?}: {sub_path:?}"
        );
    }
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
    let font_mgr = FontRegistry::new(dir.path().join("fonts"), None);
    let runner = ScriptedRunner::new([
        Step::exited(MediaTool::Mkvextract, 0, "", "").writes_extract_targets(content)
    ]);
    let inspected = InspectedVideo::new(MkvmergeMetadata {
        tracks: vec![video_track()],
        attachments: fonts.to_vec(),
        chapters: vec![],
    });
    extract_mkv_file(&mkv_path, &inspected, &font_mgr, None, None, &runner)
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
/// writable for chapters, cover, and fonts. Returns `(subtitle_lang, sub_path, guard)`.
#[cfg(not(windows))]
fn block_subtitle_promotion(dest_dir: &Path) -> (String, PathBuf, Option<fs::File>) {
    // 241 bytes fits under POSIX NAME_MAX (255), so staging and creating the blocking directory
    // succeed, while `promote_file`'s `.bak.<pid>.<nanos>.<seq>` backup exceeds 255 bytes,
    // making both renames fail deterministically (even as root). This depends on the backup
    // naming in `domain::promote_file` / `unique_file_token` and on a 255-byte NAME_MAX
    // (eCryptfs's 143 fails the `create_dir` below): a shorter backup name lets `promote_file`
    // move the directory aside, and `unwrap_err()` in the callers then fails.
    let lang = "a".repeat(215);
    let sub_path = dest_dir.join(format!("Show - 01_EP01_{lang}_track2.ass"));
    fs::create_dir(&sub_path).unwrap();
    (lang, sub_path, None)
}

#[cfg(windows)]
fn block_subtitle_promotion(dest_dir: &Path) -> (String, PathBuf, Option<fs::File>) {
    use std::os::windows::fs::OpenOptionsExt;

    let lang = "eng".to_string();
    let sub_path = dest_dir.join("Show - 01_EP01_eng_track2.ass");
    // share_mode(0) (no FILE_SHARE_DELETE) blocks both rename and backup-rename on Windows,
    // matching a subtitle file held open by an editor.
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(0)
        .open(&sub_path)
        .unwrap();
    (lang, sub_path, Some(lock))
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

/// Runs an extract `BatchPipeline` to completion and returns its summary, emitted events, and
/// live Log Channel lines.
async fn run_extract_pipeline(
    cache_dir: &Path,
    input_dir: PathBuf,
    cache: Arc<PersistentInspectCache>,
    runner: Arc<ScriptedRunner>,
) -> (PipelineSummary, Vec<JobEvent>, Vec<LogLine>) {
    let config = PipelineConfig {
        input_dir,
        mode: PipelineMode::Extract,
        cache: Some(cache),
        // Keeps the run off the user's default font hash memo.
        font_hash_memo: Some(Arc::new(parking_lot::Mutex::new(FontHashMemo::new(
            cache_dir.join("font_hash_memo.json"),
        )))),
        ..Default::default()
    };
    let (event_tx, mut event_rx) = create_event_channel(64);
    let (log_tx, mut log_rx) = create_log_channel(64);
    let task = tokio::spawn(async move {
        BatchPipeline::new(config, Some(event_tx), CancellationToken::new())
            .with_log_sender(log_tx)
            .with_media_tool_runner(runner)
            .run()
            .await
    });

    // Drain both channels together: draining one to closure first would block the pipeline once
    // the other's 64 slots fill.
    let (events, live_logs) = tokio::join!(
        async {
            let mut events = Vec::new();
            while let Some(event) = event_rx.recv().await {
                events.push(event);
            }
            events
        },
        async {
            let mut lines = Vec::new();
            while let Some(line) = log_rx.recv().await {
                lines.push(line);
            }
            lines
        },
    );
    let summary = task.await.unwrap().unwrap();
    (summary, events, live_logs)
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
    let font_mgr = FontRegistry::new(fonts_dir.clone(), None);

    let (lang, sub_path, _lock_guard) = block_subtitle_promotion(dir.path());
    let inspected = InspectedVideo::new(MkvmergeMetadata {
        tracks: vec![video_track(), ass_subtitle_track_with_lang(lang)],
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

    let err = extract_mkv_file(&mkv_path, &inspected, &font_mgr, None, None, &runner)
        .await
        .unwrap_err();

    let expected_prefix = format!("Failed to promote subtitle to '{}': ", sub_path.display());
    assert!(
        err.message.starts_with(&expected_prefix),
        "unexpected error: {}",
        err.message
    );
    assert_eq!(err.to_string(), err.message);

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

    let leftover_tmp: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".tmp_extract_"))
        .collect();
    assert!(
        leftover_tmp.is_empty(),
        "staging dir leaked: {leftover_tmp:?}"
    );
    // The promoted font keeps its claim; the failed one was released for another episode.
    assert!(font_mgr.claim("Main.ttf", 10).is_none());
    assert!(font_mgr.claim("Broken.ttf", 10).is_some());
}

/// Through `BatchPipeline`, a subtitle promotion failure marks the item `Error` and emits the
/// partial log lines (Processing, mkvextract warning, saved chapters/cover/fonts) on the Log
/// Channel and `PipelineSummary.log` immediately before `ERROR: Extraction failed ...`.
#[tokio::test]
async fn test_pipeline_extract_logs_partial_outputs_before_subtitle_promotion_error() {
    let dir = tempdir().unwrap();
    let input_dir = dir.path().join("input");
    fs::create_dir(&input_dir).unwrap();
    let mkv_path = input_dir.join("Show - 01.mkv");
    fs::File::create(&mkv_path).unwrap();

    let (lang, sub_path, _lock_guard) = block_subtitle_promotion(&input_dir);
    let metadata = MkvmergeMetadata {
        tracks: vec![video_track(), ass_subtitle_track_with_lang(lang)],
        attachments: vec![
            cover_attachment(10, "cover.jpg"),
            font_attachment(11, "Main.ttf"),
        ],
        chapters: vec![MkvChapter {
            num_entries: Some(2),
        }],
    };
    let cache = seeded_cache(dir.path(), &[mkv_path.as_path()], &metadata);
    let runner = Arc::new(ScriptedRunner::new([Step::exited(
        MediaTool::Mkvextract,
        1,
        "Warning: Cluster out of order\n",
        "",
    )
    .side_effect(|args| stage_extract_outputs(args, &[]))]));

    let (summary, events, live_logs) =
        run_extract_pipeline(dir.path(), input_dir.clone(), cache, runner).await;

    assert_eq!(summary.completed, 0);
    assert_eq!(summary.errors, 1);

    let expected_chapters = input_dir.join("Show - 01_EP01_chapters.xml");
    let expected_cover = input_dir.join("Show - 01_cover.jpg");
    let expected_font = input_dir.join("fonts").join("Main.ttf");
    assert_eq!(fs::read(&expected_chapters).unwrap(), CHAPTER_BYTES);
    assert_eq!(fs::read(&expected_cover).unwrap(), TARGET_BYTES);
    assert_eq!(fs::read(&expected_font).unwrap(), TARGET_BYTES);

    let expected_err_prefix = format!("Failed to promote subtitle to '{}': ", sub_path.display());
    assert!(events.iter().any(|e| matches!(
        e,
        JobEvent::ItemComplete {
            status: ItemOutcome::Error,
            error: Some(err),
            ..
        } if err.starts_with(&expected_err_prefix)
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        JobEvent::BatchComplete {
            success: false,
            cancelled: false,
            ..
        }
    )));

    assert_eq!(live_logs, summary.log);
    assert_eq!(summary.log.len(), 6, "{:?}", summary.log);
    assert_eq!(
        summary.log[..5],
        [
            LogLine::step(format!("Processing: {}", mkv_path.display())),
            LogLine::warning("  Warning: Cluster out of order"),
            LogLine::note(format!("   -> Chapters: {}", expected_chapters.display())),
            LogLine::note(format!("   -> Cover: {}", expected_cover.display())),
            LogLine::note("   -> Extracted 1 new font(s)."),
        ]
    );
    assert_eq!(summary.log[5].kind, LogKind::Error);
    assert!(
        summary.log[5].text.starts_with(&format!(
            "  ERROR: Extraction failed for 'Show - 01.mkv': {expected_err_prefix}"
        )),
        "{:?}",
        summary.log[5]
    );
}

/// A pre-promotion extract failure (`mkvextract` exit 2) promotes no outputs and emits only the
/// single `ERROR:` line on the Log Channel and `PipelineSummary.log` (no partial log lines).
#[tokio::test]
async fn test_pipeline_extract_pre_promotion_failure_emits_only_error_line() {
    let dir = tempdir().unwrap();
    let input_dir = dir.path().join("input");
    fs::create_dir(&input_dir).unwrap();
    let mkv_path = input_dir.join("Show - 01.mkv");
    fs::File::create(&mkv_path).unwrap();

    let metadata = MkvmergeMetadata {
        tracks: vec![video_track(), ass_subtitle_track()],
        attachments: vec![font_attachment(11, "Main.ttf")],
        chapters: vec![MkvChapter {
            num_entries: Some(2),
        }],
    };
    let cache = seeded_cache(dir.path(), &[mkv_path.as_path()], &metadata);
    let runner = Arc::new(ScriptedRunner::new([Step::exited(
        MediaTool::Mkvextract,
        2,
        "",
        "Error: cannot open file\n",
    )]));

    let (summary, _events, live_logs) =
        run_extract_pipeline(dir.path(), input_dir.clone(), cache, runner).await;

    assert_eq!(summary.completed, 0);
    assert_eq!(summary.errors, 1);
    let expected = vec![LogLine::error(
        "  ERROR: Extraction failed for 'Show - 01.mkv': mkvextract failed (exit code 2): Error: cannot open file",
    )];
    assert_eq!(live_logs, expected);
    assert_eq!(summary.log, expected);
    assert!(!input_dir.join("fonts").join("Main.ttf").exists());
    assert!(!input_dir.join("Show - 01_EP01_chapters.xml").exists());
    assert!(!input_dir.join("Show - 01_EP01_eng_track2.ass").exists());
}
