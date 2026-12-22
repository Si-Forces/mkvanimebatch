mod common;

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use common::{ScriptedRunner, Step};
use mkv_core::domain::{select_audio_track, AudioTrack, MkvTrack, TrackProperties};
use mkv_core::manifest::generate_inspection_manifest;
use mkv_core::media_tool::MediaTool;
use mkv_core::pipeline::CancellationToken;
use mkv_core::scan::{
    get_or_probe_video, is_chapter_xml, is_cover_attachment, is_cover_filename, is_font_attachment,
    probe_video_mkvmerge_with, scan_assets, scan_mkv_files, FileSignature, InspectedVideo,
    MkvAttachment, MkvChapter, MkvmergeMetadata, PersistentInspectCache,
};
use tempfile::tempdir;

/// Minimal EBML header followed by a Segment ID; the Segment size VINT comes next.
const EBML_HEADER_AND_SEGMENT_ID: [u8; 9] = [0x1A, 0x45, 0xDF, 0xA3, 0x80, 0x18, 0x53, 0x80, 0x67];

fn track(id: u32, track_type: &str) -> MkvTrack {
    MkvTrack {
        id: Some(id),
        track_type: track_type.to_string(),
        codec: None,
        properties: TrackProperties::default(),
    }
}

#[test]
fn test_is_cover_filename() {
    assert!(is_cover_filename("cover.jpg"));
    assert!(is_cover_filename("COVER.PNG"));
    assert!(is_cover_filename("Cover.webp"));
    assert!(is_cover_filename("folder.jpg"));
    assert!(!is_cover_filename("other.jpg"));
    assert!(!is_cover_filename("cover.txt"));
}

#[test]
fn test_is_cover_attachment() {
    assert!(is_cover_attachment("cover.jpg", "image/jpeg"));
    assert!(is_cover_attachment("poster.png", "image/png"));
    assert!(is_cover_attachment("thumbnail.webp", "image/webp"));
    assert!(!is_cover_attachment(
        "font.ttf",
        "application/x-truetype-font"
    ));
    assert!(!is_cover_attachment("poster.png", "text/plain"));
}

#[test]
fn test_is_font_attachment() {
    assert!(is_font_attachment(
        "arial.ttf",
        "application/x-truetype-font"
    ));
    assert!(is_font_attachment(
        "font.otf",
        "application/vnd.ms-opentype"
    ));
    assert!(is_font_attachment(
        "unknown_ext",
        "application/x-font-truetype"
    ));
    assert!(!is_font_attachment("image.png", "image/png"));
}

#[test]
fn test_is_chapter_xml_samples() {
    let tmp = tempdir().unwrap();
    for (i, (sample, expected)) in [
        (
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Chapters>\n  <EditionEntry>\n",
            true,
        ),
        ("<chapters>", true),
        ("<Chapters >", true),
        ("<CHAPTERS>", true),
        ("<Chapters xmlns=\"http://www.matroska.org\">", true),
        ("<ChapterAtom>", false),
        ("<other xml>", false),
        ("no xml at all", false),
        ("", false),
    ]
    .into_iter()
    .enumerate()
    {
        let path = tmp.path().join(format!("sample_{i}.xml"));
        fs::write(&path, sample).unwrap();
        assert_eq!(is_chapter_xml(&path), expected, "sample: {sample:?}");
    }
}

#[test]
fn test_inspected_video_properties() {
    let meta = MkvmergeMetadata {
        tracks: vec![
            track(0, "video"),
            MkvTrack {
                id: Some(1),
                track_type: "audio".to_string(),
                codec: None,
                properties: TrackProperties {
                    language: Some("jpn".to_string()),
                    track_name: Some("Main Audio".to_string()),
                    audio_channels: Some(2),
                    codec_id: Some("A_AAC".to_string()),
                    ..Default::default()
                },
            },
            MkvTrack {
                id: Some(2),
                track_type: "subtitles".to_string(),
                codec: None,
                properties: TrackProperties {
                    language: Some("ind".to_string()),
                    track_name: Some("Full Dialogue".to_string()),
                    codec_id: Some("S_TEXT/ASS".to_string()),
                    ..Default::default()
                },
            },
        ],
        attachments: vec![
            MkvAttachment {
                id: Some(1),
                file_name: Some("cover.jpg".to_string()),
                content_type: Some("image/jpeg".to_string()),
                size: Some(1234),
            },
            MkvAttachment {
                id: Some(2),
                file_name: Some("font.ttf".to_string()),
                content_type: Some("application/x-truetype-font".to_string()),
                size: Some(5678),
            },
        ],
        chapters: vec![MkvChapter {
            num_entries: Some(5),
        }],
    };

    let inspected = InspectedVideo::new(meta);
    assert_eq!(inspected.video_track_pos(), 0);
    assert!(inspected.video_track().is_some());

    let audios = inspected.audio_tracks();
    assert_eq!(audios.len(), 1);
    assert_eq!(
        audios[0],
        AudioTrack {
            id: 1,
            pos: 1,
            audio_idx: 0,
            lang: "jpn".to_string(),
            channels: 2,
            name: "Main Audio".to_string(),
            commentary: false,
            visual_impaired: false,
            codec: "A_AAC".to_string(),
        }
    );

    let subs = inspected.subtitle_tracks();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].id, Some(2));

    assert!(inspected.has_chapters());

    assert_eq!(
        inspected
            .cover_attachment()
            .and_then(|c| c.file_name.as_deref()),
        Some("cover.jpg")
    );

    let fonts = inspected.font_attachments();
    assert_eq!(fonts.len(), 1);
    assert_eq!(fonts[0].file_name.as_deref(), Some("font.ttf"));
}

#[tokio::test]
async fn upgrade_reprobes_a_cached_track_with_no_language_or_flags() {
    let tmp = tempdir().unwrap();
    let cache_file = tmp.path().join("inspect_cache.json");
    let path = tmp.path().join("Show - 01.mkv");
    fs::write(&path, mkv_with_tracks_payload(&VALID_VIDEO_TRACK_ENTRY)).unwrap();
    let sig = FileSignature::of(&path).unwrap();
    let key = path.canonicalize().unwrap().to_string_lossy().into_owned();
    let old_cache = serde_json::json!({
        key.trim_start_matches(r"\\?\"): {
            "size": sig.size,
            "mtime_ns": sig.mtime_ns,
            "json_data": {"tracks":[{"id":0, "type":"video", "properties":{"language":"eng"}}]}
        }
    });
    fs::write(&cache_file, old_cache.to_string()).unwrap();

    let cache = PersistentInspectCache::new(Some(cache_file.clone()), true);
    let probed = get_or_probe_video(&path, Some(&cache)).await.unwrap();
    assert_eq!(probed.tracks[0].properties.language, None);
    cache.save();
    let reloaded = PersistentInspectCache::new(Some(cache_file), true);
    assert_eq!(reloaded.get_path(&path), Some(probed));
}

#[tokio::test]
async fn empty_scan_replaces_an_unversioned_cache() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("inspect_cache.json");
    fs::write(&file, r#"{"old.mkv":{"size":123}}"#).unwrap();
    let cache = Arc::new(PersistentInspectCache::new(Some(file.clone()), true));
    generate_inspection_manifest(dir.path(), Some(cache), None)
        .await
        .unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert!(saved["version"].is_number());
    assert_eq!(saved["entries"], serde_json::json!({}));
}

#[test]
fn test_persistent_inspect_cache_save_shared_debouncing_and_direct_save() {
    let tmp = tempdir().unwrap();
    let cache_file = tmp.path().join("inspect_cache.json");
    let video_path1 = tmp.path().join("test_video1.mkv");
    let video_path2 = tmp.path().join("test_video2.mkv");
    fs::write(&video_path1, b"dummy content 1").unwrap();
    fs::write(&video_path2, b"dummy content 2").unwrap();

    let meta1 = MkvmergeMetadata {
        tracks: vec![track(0, "video")],
        ..Default::default()
    };
    let meta2 = MkvmergeMetadata {
        tracks: vec![track(1, "audio")],
        ..Default::default()
    };

    let cache = PersistentInspectCache::new(Some(cache_file.clone()), true);

    // 1. First save_shared() writes to disk (no prior last_save_ts).
    cache.put_path(&video_path1, meta1.clone());
    cache.save_shared();

    let disk_content = fs::read_to_string(&cache_file).unwrap();
    assert!(disk_content.contains("test_video1.mkv"));
    assert!(!disk_content.contains("test_video2.mkv"));

    // 2. Intermediate save_shared() within 500ms debounces and does NOT flush to disk.
    cache.put_path(&video_path2, meta2.clone());
    cache.save_shared();

    let disk_content_after_debounce = fs::read_to_string(&cache_file).unwrap();
    assert!(!disk_content_after_debounce.contains("test_video2.mkv"));

    // 3. Direct save() immediately flushes regardless of the debounce interval.
    cache.save();

    let disk_content_after_save = fs::read_to_string(&cache_file).unwrap();
    assert!(disk_content_after_save.contains("test_video1.mkv"));
    assert!(disk_content_after_save.contains("test_video2.mkv"));

    // 4. Data persists correctly to disk and reloads on startup.
    let reloaded_cache = PersistentInspectCache::new(Some(cache_file), true);
    assert_eq!(reloaded_cache.get_path(&video_path1), Some(meta1));
    assert_eq!(reloaded_cache.get_path(&video_path2), Some(meta2));
}

#[test]
fn test_persistent_inspect_cache_save_shared_flushes_after_interval() {
    let tmp = tempdir().unwrap();
    let cache_file = tmp.path().join("inspect_cache.json");
    let video_path1 = tmp.path().join("video1.mkv");
    let video_path2 = tmp.path().join("video2.mkv");
    fs::write(&video_path1, b"v1").unwrap();
    fs::write(&video_path2, b"v2").unwrap();

    let meta = MkvmergeMetadata::default();
    let cache = PersistentInspectCache::new(Some(cache_file.clone()), true);

    cache.put_path(&video_path1, meta.clone());
    cache.save_shared();
    assert!(fs::read_to_string(&cache_file)
        .unwrap()
        .contains("video1.mkv"));

    cache.put_path(&video_path2, meta);
    // Sleep to exceed the 500ms debounce interval
    std::thread::sleep(std::time::Duration::from_millis(520));
    cache.save_shared();

    let disk_content = fs::read_to_string(&cache_file).unwrap();
    assert!(disk_content.contains("video1.mkv"));
    assert!(disk_content.contains("video2.mkv"));
}

/// The file names keyed in a saved cache file.
fn cached_file_names(cache_file: &Path) -> HashSet<String> {
    let on_disk: serde_json::Value =
        serde_json::from_slice(&fs::read(cache_file).unwrap()).unwrap();
    on_disk["entries"]
        .as_object()
        .unwrap()
        .keys()
        .map(|key| {
            Path::new(key)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn test_persistent_inspect_cache_save_after_clear_keeps_only_new_entries() {
    let tmp = tempdir().unwrap();
    let cache_file = tmp.path().join("inspect_cache.json");
    let before = tmp.path().join("before.mkv");
    let after = tmp.path().join("after.mkv");
    fs::write(&before, b"v1").unwrap();
    fs::write(&after, b"v2").unwrap();

    let cache = PersistentInspectCache::new(Some(cache_file.clone()), true);
    cache.put_path(&before, MkvmergeMetadata::default());
    cache.save();
    cache.clear();
    assert!(!cache_file.exists());
    assert_eq!(cache.get_path(&before), None);

    cache.put_path(&after, MkvmergeMetadata::default());
    cache.save();
    assert_eq!(
        cached_file_names(&cache_file),
        HashSet::from(["after.mkv".to_string()])
    );
}

/// A cache saved to `root/inspect_cache.json` holding `kept.mkv` and `deleted.mkv` under
/// `root/input`, and `outside.mkv` under the sibling `root/input-extra`, whose name extends the
/// input directory's. `deleted.mkv` is then removed from disk.
fn cache_with_a_deleted_input_file(root: &Path) -> Arc<PersistentInspectCache> {
    let input = root.join("input");
    let sibling = root.join("input-extra");
    fs::create_dir_all(&input).unwrap();
    fs::create_dir_all(&sibling).unwrap();
    let files = [
        input.join("kept.mkv"),
        input.join("deleted.mkv"),
        sibling.join("outside.mkv"),
    ];
    let cache = Arc::new(PersistentInspectCache::new(
        Some(root.join("inspect_cache.json")),
        true,
    ));
    for file in &files {
        fs::write(file, b"video").unwrap();
        cache.put_path(file, MkvmergeMetadata::default());
    }
    cache.save();
    fs::remove_file(&files[1]).unwrap();
    cache
}

async fn assert_completed_inspection_prunes_deleted_files(input_spelling: &Path, root: &Path) {
    let cache = cache_with_a_deleted_input_file(root);
    generate_inspection_manifest(input_spelling, Some(Arc::clone(&cache)), None)
        .await
        .unwrap();

    assert_eq!(
        cached_file_names(&root.join("inspect_cache.json")),
        HashSet::from(["kept.mkv".to_string(), "outside.mkv".to_string()])
    );
}

#[tokio::test]
async fn test_completed_inspection_prunes_deleted_files_under_input_dir() {
    let tmp = tempdir().unwrap();
    assert_completed_inspection_prunes_deleted_files(&tmp.path().join("input"), tmp.path()).await;
}

/// Cache keys are canonical, so an input directory inspected through a symlink still prunes.
#[cfg(unix)]
#[tokio::test]
async fn test_completed_inspection_prunes_through_symlinked_input_dir() {
    let tmp = tempdir().unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(tmp.path().join("input"), &link).unwrap();
    assert_completed_inspection_prunes_deleted_files(&link, tmp.path()).await;
}

#[tokio::test]
async fn test_completed_inspection_of_an_emptied_input_dir_prunes_its_entries() {
    let tmp = tempdir().unwrap();
    let cache = cache_with_a_deleted_input_file(tmp.path());
    fs::remove_file(tmp.path().join("input/kept.mkv")).unwrap();
    let manifest = generate_inspection_manifest(&tmp.path().join("input"), Some(cache), None)
        .await
        .unwrap();

    assert!(manifest.items.is_empty());
    assert_eq!(
        cached_file_names(&tmp.path().join("inspect_cache.json")),
        HashSet::from(["outside.mkv".to_string()])
    );
}

#[tokio::test]
async fn test_cancelled_inspection_prunes_nothing() {
    let tmp = tempdir().unwrap();
    let cache = cache_with_a_deleted_input_file(tmp.path());
    let token = CancellationToken::new();
    token.cancel();
    generate_inspection_manifest(
        &tmp.path().join("input"),
        Some(Arc::clone(&cache)),
        Some(&token),
    )
    .await
    .unwrap_err();

    // A pruned entry would make the cache dirty, and this save would drop it from disk.
    cache.save();
    assert_eq!(
        cached_file_names(&tmp.path().join("inspect_cache.json")),
        HashSet::from([
            "kept.mkv".to_string(),
            "deleted.mkv".to_string(),
            "outside.mkv".to_string()
        ])
    );
}

#[tokio::test]
async fn test_inspection_preserves_cache_when_input_directory_disappears() {
    let tmp = tempdir().unwrap();
    let cache = cache_with_a_deleted_input_file(tmp.path());
    let cache_file = tmp.path().join("inspect_cache.json");
    let before = cached_file_names(&cache_file);
    let input = tmp.path().join("input");
    fs::remove_dir_all(&input).unwrap();

    let err = generate_inspection_manifest(&input, Some(Arc::clone(&cache)), None)
        .await
        .unwrap_err();
    assert!(err.contains(&input.display().to_string()), "{err}");
    cache.save();
    assert_eq!(cached_file_names(&cache_file), before);
}

#[test]
fn numeric_subtitle_regions_are_not_episode_numbers() {
    let tmp = tempdir().unwrap();
    let names = [
        "Show 01.es-419.srt",
        "Show 01.ar-001.ass",
        "Show 01.en-150.srt",
        "Show 01_es-419_track5.ass",
        "Show 01_track3.es-419.[+5s].ass",
        "Show 01 [es-419] [Signs].ass",
        "Show 01.es-419.forced.srt",
        "Show 01.es-419.v2.srt",
        "Show 01 [es-419] [1080p].ass",
        "[es-419] Show 01.ass",
        "Show 01 [es-419] [Spanish].ass",
        "[es-419] Show 01 [English].ass",
        "Show 01 [es-419].spa.srt",
        "Show 01.es-419.en-150.srt",
        "Show 01 [es-419-forced].srt",
        "Show 01.es-419-SDH.srt",
        "Show 01 es-419.srt",
        "Show 01 es-419_track3.ass",
        "Show 01.es-419_track3_hi.srt",
        "Show 01.es-419-SDH-forced.srt",
        "Show 01.es-419-HI.srt",
        "Show 01.es-419-HI-forced.srt",
        "Show 01.es-419-CC.srt",
        "es-419.Show 01.srt",
    ];
    for name in names {
        fs::write(tmp.path().join(name), b"subtitle").unwrap();
    }
    let scan = scan_assets(tmp.path(), None);
    assert_eq!(scan.subs.len(), names.len());
    for sub in &scan.subs {
        assert_eq!(sub.parsed.as_ref().unwrap().ep, "01", "{}", sub.name);
    }
}

#[test]
fn test_scan_assets_grouping() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("release");
    fs::create_dir_all(&dir).unwrap();

    fs::write(dir.join("Show - 01.mkv"), b"video").unwrap();
    fs::write(dir.join("Show - 01.ass"), b"sub").unwrap();
    fs::write(
        dir.join("Show - 01_chapters.xml"),
        b"<?xml version='1.0'?><Chapters><EditionEntry></EditionEntry></Chapters>",
    )
    .unwrap();
    fs::write(dir.join("cover.jpg"), b"cover").unwrap();
    fs::write(dir.join("Show - 01.png"), b"episode cover").unwrap();
    fs::write(dir.join("ignored.txt"), b"ignored").unwrap();

    let scan = scan_assets(&dir, None);

    assert_eq!(scan.subs.len(), 1);
    assert_eq!(scan.subs[0].name, "Show - 01.ass");

    assert_eq!(scan.chapters.len(), 1);
    assert_eq!(scan.chapters[0].name, "Show - 01_chapters.xml");

    // Videos are not reported, but the video's stem makes its bare-stem image an Episode Cover.
    assert_eq!(scan.covers.len(), 2);
    assert_eq!(scan.covers[0].name, "cover.jpg");
    assert_eq!(scan.covers[1].name, "Show - 01.png");
}

/// A directory reached through a second spelling gets the first spelling's results back, so
/// asset paths keep that spelling.
#[cfg(unix)]
#[test]
fn test_scan_assets_cache_keeps_first_spelling() {
    use mkv_core::scan::ScanCache;
    use std::os::unix::fs::symlink;

    let tmp = tempdir().unwrap();
    let real = tmp.path().join("assets");
    fs::create_dir_all(&real).unwrap();
    fs::write(real.join("Show - 01.ass"), b"sub").unwrap();
    let link = tmp.path().join("assets_link");
    symlink(&real, &link).unwrap();

    let mut cache = ScanCache::default();
    let first = scan_assets(&real, Some(&mut cache));
    let second = scan_assets(&link, Some(&mut cache));

    assert_eq!(first.subs[0].path, real.join("Show - 01.ass"));
    assert_eq!(second.subs[0].path, real.join("Show - 01.ass"));
}

#[test]
fn test_scan_assets_cover_names_require_applicable_video() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    for name in [
        "Show - 01.mkv",
        "unknown.MKV",
        "cover.jpg",
        "folder.PNG",
        "Show - 01_cover.jpg",
        "Show - 01.cover.webp",
        "Show - 01.jpeg",
        "unknown.png",
        "other.jpeg",
        "logo_cover.jpg",
        "poster.png",
        "Show - 02.cover.jpg",
        "Show - 01_cover.txt",
    ] {
        fs::write(dir.join(name), b"sample").unwrap();
    }
    let scan = scan_assets(dir, None);
    let names: HashSet<&str> = scan
        .covers
        .iter()
        .map(|cover| cover.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "cover.jpg",
            "folder.PNG",
            "Show - 01_cover.jpg",
            "Show - 01.cover.webp",
            "Show - 01.jpeg",
            "unknown.png",
            "Show - 02.cover.jpg"
        ]
        .into_iter()
        .collect()
    );
}

#[test]
fn test_scan_mkv_files_recursive_skips_output_and_font_dirs() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("root");
    let season1 = root.join("Season 01");
    let output_dir = root.join("output");
    let fonts_dir = root.join("fonts");

    fs::create_dir_all(&season1).unwrap();
    fs::create_dir_all(&output_dir).unwrap();
    fs::create_dir_all(&fonts_dir).unwrap();

    fs::write(root.join("root_video.mkv"), b"vid").unwrap();
    fs::write(season1.join("s01_video.mkv"), b"vid").unwrap();
    fs::write(output_dir.join("ignored_output.mkv"), b"vid").unwrap();
    fs::write(fonts_dir.join("ignored_font.mkv"), b"vid").unwrap();

    let non_rec = scan_mkv_files(&root, false, None).unwrap();
    assert_eq!(non_rec.len(), 1);
    assert_eq!(non_rec[0].name, "root_video.mkv");

    let rec = scan_mkv_files(&root, true, None).unwrap();
    let names: HashSet<&str> = rec.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, HashSet::from(["root_video.mkv", "s01_video.mkv"]));
}

#[tokio::test]
async fn test_probe_video_rejects_non_matroska_file() {
    let tmp = tempdir().unwrap();
    let corrupt_mkv = tmp.path().join("corrupt.mkv");
    fs::write(&corrupt_mkv, b"not a real ebml file").unwrap();
    assert!(mkv_core::scan::probe_video(&corrupt_mkv).await.is_err());
}

/// A `mkvmerge -J` document for a recognized file with one video track.
const MKVMERGE_J_ONE_VIDEO_TRACK: &str = r#"{
    "container": {"recognized": true, "supported": true, "type": "Matroska"},
    "tracks": [{
        "id": 0,
        "type": "video",
        "codec": "HEVC/H.265/MPEG-H",
        "properties": {"codec_id": "V_MPEGH/ISO/HEVC"}
    }]
}"#;

const SCRIPTED_VIDEO: &str = "/anime/Show - 01.mkv";

/// Runs the `mkvmerge -J` fallback probe against a runner scripted with `step`, and checks the
/// runner was asked for `mkvmerge -J <video>`.
async fn scripted_fallback_probe(step: Step) -> Result<MkvmergeMetadata, String> {
    let runner = ScriptedRunner::new([step]);
    let result = probe_video_mkvmerge_with(&runner, Path::new(SCRIPTED_VIDEO)).await;
    assert_eq!(
        runner.calls(),
        [(
            MediaTool::Mkvmerge,
            vec!["-J".to_string(), SCRIPTED_VIDEO.to_string()]
        )]
    );
    result
}

/// MKVToolNix exits 1 for success with warnings, so the probe still parses its JSON.
#[tokio::test]
async fn test_fallback_probe_parses_the_json_of_an_exit_1_run() {
    let step = Step::exited(
        MediaTool::Mkvmerge,
        1,
        MKVMERGE_J_ONE_VIDEO_TRACK,
        "Warning: unknown element skipped\n",
    );

    let metadata = scripted_fallback_probe(step).await.unwrap();

    assert_eq!(metadata.tracks.len(), 1);
    assert_eq!(metadata.tracks[0].track_type, "video");
    assert_eq!(
        metadata.tracks[0].properties.codec_id.as_deref(),
        Some("V_MPEGH/ISO/HEVC")
    );
}

#[tokio::test]
async fn fallback_probe_respects_ietf_and_excludes_non_program_audio() {
    let json = r#"{"tracks":[
        {"id":1, "type":"audio", "properties":{"language":"eng","flag_commentary":true}},
        {"id":2, "type":"audio", "properties":{"language":"eng","flag_visual_impaired":true}},
        {"id":3, "type":"audio", "properties":{"language":"jpn","language_ietf":"ja-JP"}}
    ]}"#;
    let metadata = scripted_fallback_probe(Step::exited(MediaTool::Mkvmerge, 0, json, ""))
        .await
        .unwrap();
    let tracks = InspectedVideo::new(metadata).audio_tracks();
    let selected = select_audio_track(&tracks, 0, Some("eng")).unwrap();
    assert_eq!(selected.id, 3);
    assert_eq!(selected.lang, "ja-JP");
}

#[tokio::test]
async fn test_fallback_probe_fails_with_the_output_of_an_exit_2_run() {
    let step = Step::exited(
        MediaTool::Mkvmerge,
        2,
        "",
        "Error: could not open the file\n",
    );

    let err = scripted_fallback_probe(step).await.unwrap_err();

    assert!(err.starts_with("mkvmerge failed (exit code 2): "), "{err}");
    assert!(err.contains("Error: could not open the file"), "{err}");
}

#[tokio::test]
async fn test_fallback_probe_rejects_an_unrecognized_container() {
    let step = Step::exited(
        MediaTool::Mkvmerge,
        0,
        r#"{"container": {"recognized": false}, "tracks": []}"#,
        "",
    );

    let err = scripted_fallback_probe(step).await.unwrap_err();

    assert_eq!(err, "File is not a recognized Matroska container");
}

/// A rejection carries mkvmerge's own `errors` in its text, so the Log Channel and the
/// Inspection Manifest say why.
#[tokio::test]
async fn test_fallback_probe_appends_mkvmerge_errors_to_an_unrecognized_container() {
    let step = Step::exited(
        MediaTool::Mkvmerge,
        0,
        r#"{"container": {"recognized": false}, "errors": ["e1", " e2 "], "tracks": []}"#,
        "",
    );

    let err = scripted_fallback_probe(step).await.unwrap_err();

    assert_eq!(
        err,
        "File is not a recognized Matroska container (mkvmerge: e1; e2)"
    );
}

#[tokio::test]
async fn test_fallback_probe_appends_mkvmerge_errors_to_a_metadata_parse_failure() {
    let step = Step::exited(
        MediaTool::Mkvmerge,
        0,
        r#"{"container": {"recognized": true}, "errors": ["e1"], "tracks": "not a list"}"#,
        "",
    );

    let err = scripted_fallback_probe(step).await.unwrap_err();

    assert!(
        err.starts_with("Failed to parse mkvmerge metadata: ") && err.ends_with(" (mkvmerge: e1)"),
        "{err}"
    );
}

/// Warnings never change the outcome of a probe that succeeds, and an empty `errors` array
/// leaves a rejection's text as it was.
#[tokio::test]
async fn test_fallback_probe_leaves_the_message_alone_without_errors() {
    let step = Step::exited(
        MediaTool::Mkvmerge,
        0,
        r#"{"container": {"recognized": false}, "errors": [], "warnings": ["w1"], "tracks": []}"#,
        "",
    );

    let err = scripted_fallback_probe(step).await.unwrap_err();

    assert_eq!(err, "File is not a recognized Matroska container");
}

#[test]
fn test_probe_ebml_8byte_vint_segment_size() {
    let tmp = tempdir().unwrap();
    let test_mkv = tmp.path().join("eight_byte_vint.mkv");
    let mut data = EBML_HEADER_AND_SEGMENT_ID.to_vec();
    data.extend([0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10]); // 8-byte VINT: 16 bytes
    data.extend([0u8; 16]);
    fs::write(&test_mkv, &data).unwrap();
    // The segment holds no tracks; decoding the 8-byte length must not overflow a shift.
    assert!(mkv_core::ebml::probe_ebml_native(&test_mkv).is_err());
}

#[test]
fn test_unknown_size_vint_is_rejected_by_native_probe() {
    let tmp = tempdir().unwrap();

    // RFC 8794 §5.1.1: a VINT whose data bits are all 1 encodes an unknown size.
    let unknown_size_vints: [&[u8]; 2] =
        [&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], &[0xFF]];
    for (i, vint) in unknown_size_vints.into_iter().enumerate() {
        let test_mkv = tmp.path().join(format!("unknown_vint_{i}.mkv"));
        let mut data = EBML_HEADER_AND_SEGMENT_ID.to_vec();
        data.extend_from_slice(vint);
        data.extend([0u8; 32]);
        fs::write(&test_mkv, &data).unwrap();

        let ebml_res = mkv_core::ebml::probe_ebml_native(&test_mkv);
        assert!(
            ebml_res
                .as_ref()
                .is_err_and(|e| e.contains("Unknown EBML element length")),
            "Expected unknown length error for {vint:02X?}, got: {ebml_res:?}"
        );
    }
}

/// Wraps `tracks_payload` in a Tracks element inside a Segment.
fn mkv_with_tracks_payload(tracks_payload: &[u8]) -> Vec<u8> {
    let mut tracks_elem = vec![0x16, 0x54, 0xAE, 0x6B]; // Tracks ID
    tracks_elem.push(0x80 | (tracks_payload.len() as u8));
    tracks_elem.extend_from_slice(tracks_payload);

    let mut data = EBML_HEADER_AND_SEGMENT_ID.to_vec();
    data.push(0x80 | (tracks_elem.len() as u8));
    data.extend_from_slice(&tracks_elem);
    data
}

/// TrackEntry (length 6) with TrackNumber = 1 and TrackType = 1 (video).
const VALID_VIDEO_TRACK_ENTRY: [u8; 8] = [0xAE, 0x86, 0xD7, 0x81, 0x01, 0x83, 0x81, 0x01];

#[test]
fn test_corrupted_track_entry_fails_native_probe() {
    let tmp = tempdir().unwrap();
    let corrupt_tracks_mkv = tmp.path().join("corrupt_tracks.mkv");

    let mut tracks_payload = VALID_VIDEO_TRACK_ENTRY.to_vec();
    // TrackEntry (length 4) whose only child has an invalid zero EBML ID.
    tracks_payload.extend([0xAE, 0x84, 0x00, 0x00, 0x00, 0x00]);
    fs::write(
        &corrupt_tracks_mkv,
        mkv_with_tracks_payload(&tracks_payload),
    )
    .unwrap();

    // Partial tracks must not be returned; failing hands the file to mkvmerge instead.
    let ebml_res = mkv_core::ebml::probe_ebml_native(&corrupt_tracks_mkv);
    assert!(
        ebml_res.is_err(),
        "Native probe should have failed on corrupted track entry, but returned: {ebml_res:?}"
    );
}

#[test]
fn test_child_overrunning_parent_fails_native_probe() {
    let tmp = tempdir().unwrap();
    let mkv = tmp.path().join("overrun.mkv");
    // TrackEntry declaring length 20 inside a 10-byte Tracks element.
    let mut payload = vec![0xAE, 0x94, 0x83, 0x81, 0x01];
    payload.extend([0u8; 5]);
    fs::write(&mkv, mkv_with_tracks_payload(&payload)).unwrap();

    let res = mkv_core::ebml::probe_ebml_native(&mkv);
    assert!(
        res.as_ref()
            .is_err_and(|e| e.contains("overruns its parent")),
        "expected overrun error, got: {res:?}"
    );
}

#[test]
fn test_truncated_tracks_block_fails_native_probe() {
    let tmp = tempdir().unwrap();
    let truncated_mkv = tmp.path().join("truncated_tracks.mkv");

    let mut tracks_payload = VALID_VIDEO_TRACK_ENTRY.to_vec();
    // A trailing element ID with no size: the Tracks element ends mid-element.
    tracks_payload.push(0xAE);
    fs::write(&truncated_mkv, mkv_with_tracks_payload(&tracks_payload)).unwrap();

    let ebml_res = mkv_core::ebml::probe_ebml_native(&truncated_mkv);
    assert!(
        ebml_res.is_err(),
        "Native probe should have failed on truncated track entry, but returned: {ebml_res:?}"
    );
}

#[cfg(unix)]
#[test]
fn test_scan_mkv_files_symlink_cycle() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir().unwrap();
    let season = tmp.path().join("Season 1");
    fs::create_dir(&season).unwrap();

    let mkv = season.join("ep01.mkv");
    fs::write(&mkv, b"dummy").unwrap();

    let extras = season.join("extras");
    fs::create_dir(&extras).unwrap();
    let extra_mkv = extras.join("extra.mkv");
    fs::write(&extra_mkv, b"dummy").unwrap();

    // Season 1/cycle -> Season 1
    symlink(&season, season.join("cycle")).unwrap();
    // Season 1/link_extras -> Season 1/extras
    symlink(&extras, season.join("link_extras")).unwrap();

    // The walk must terminate and must not double-count extra.mkv.
    let results = scan_mkv_files(tmp.path(), true, None).unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].name, "ep01.mkv");
    assert_eq!(results[1].name, "extra.mkv");
}

#[cfg(unix)]
#[test]
fn test_scan_mkv_files_symlink_file_duplicate() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir().unwrap();
    let mkv = tmp.path().join("ep01.mkv");
    fs::write(&mkv, b"dummy").unwrap();
    symlink(&mkv, tmp.path().join("ep01_link.mkv")).unwrap();

    let results = scan_mkv_files(tmp.path(), false, None).unwrap();
    assert_eq!(results.len(), 1);
    assert!(
        results[0].name == "ep01.mkv" || results[0].name == "ep01_link.mkv",
        "Unexpected name: {}",
        results[0].name
    );
}

#[test]
fn test_scan_mkv_files_honors_ignore_paths() {
    let base = tempdir().unwrap();
    let keep = base.path().join("keep");
    let skip = base.path().join("skip");
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&skip).unwrap();
    let file1 = keep.join("ep01.mkv");
    let file2 = keep.join("ep02.mkv");
    fs::write(&file1, b"dummy1").unwrap();
    fs::write(&file2, b"dummy2").unwrap();
    fs::write(skip.join("skip.mkv"), b"dummy3").unwrap();

    let ignore = HashSet::from([skip, file2]);
    let results = scan_mkv_files(base.path(), true, Some(&ignore)).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].name, "ep01.mkv");
}

#[cfg(unix)]
#[test]
fn test_scan_mkv_files_keeps_caller_spelling_under_non_canonical_root() {
    let base = tempdir().unwrap();
    let real = base.path().join("real");
    fs::create_dir_all(&real).unwrap();
    fs::write(real.join("ep01.mkv"), b"dummy").unwrap();
    let aliased = base.path().join("aliased_root");
    std::os::unix::fs::symlink(&real, &aliased).unwrap();

    let results = scan_mkv_files(&aliased, true, None).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].path, aliased.join("ep01.mkv"));
}
