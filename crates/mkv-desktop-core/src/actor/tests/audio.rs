use super::*;

const MONO: &str = "Show - 01.mkv";
const STEREO: &str = "Show - 02.mkv";

async fn scan(manifest: InspectionManifest) -> (CoreHandle, FakeInspector, FakeLauncher) {
    let inspector = FakeInspector::default().with("/anime", manifest);
    let launcher = FakeLauncher::default();
    let (core, _) = spawn_core(inspector.clone(), launcher.clone(), FakeSampler::default());
    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            input_dir: Some("/anime".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();
    (core, inspector, launcher)
}

async fn inspect(core: &CoreHandle, id: &str) -> InspectorView {
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some(id.into()),
    })
    .await
    .unwrap();
    let view = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(view.id, id);
    view
}

async fn published(core: &CoreHandle) -> ModeView {
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    core.state().await.unwrap().remux
}

fn assert_preview(row: &Row, expected: &str) {
    assert!(
        row.meta.starts_with(&format!("{expected} · ")),
        "{}",
        row.meta
    );
}

fn episode(id: &str, summary: &str, tracks: Vec<AudioTrack>) -> mkv_core::manifest::ManifestItem {
    let mut item = manifest_item(id, id, ".", None);
    item.metadata.audio_summary = Some(summary.into());
    item.metadata.audio_tracks = tracks;
    item
}

fn flac_episodes() -> InspectionManifest {
    InspectionManifest {
        items: vec![
            episode(MONO, "FLAC 1.0", vec![track(1, "jpn", "A_FLAC", 1)]),
            episode(STEREO, "FLAC 2.0", vec![track(1, "jpn", "A_FLAC", 2)]),
        ],
        ..manifest_of(&[])
    }
}

#[tokio::test(start_paused = true)]
async fn selected_track_and_mono_cap_under_hifi() {
    let mut manifest = flac_episodes();
    manifest.items.extend([
        episode("Show - 03.mkv", "FLAC", vec![track(1, "jpn", "A_FLAC", 0)]),
        episode(
            "Show - 04.mkv",
            "FLAC 2.0 / FLAC 1.0",
            vec![track(1, "eng", "A_FLAC", 2), track(2, "jpn", "A_FLAC", 1)],
        ),
        episode(
            "Show - 05.mkv",
            "FLAC 1.0 / AAC 2.0",
            vec![track(1, "eng", "A_FLAC", 1), track(2, "jpn", "A_AAC", 2)],
        ),
    ]);
    let (core, _, _) = scan(manifest).await;
    core.dispatch(Intent::SetPreset {
        mode: REMUX,
        preset: "hifi".into(),
    })
    .await
    .unwrap();
    let view = published(&core).await;
    assert_eq!(view.draft.bitrate.as_deref(), Some("320k"));
    let previews = [
        "FLAC 1.0 → Opus 256k",
        "FLAC 2.0 → Opus 320k",
        "FLAC → Opus 320k",
        "FLAC 1.0 → Opus 256k",
        "AAC 2.0 · passthrough",
    ];
    assert_eq!(view.rows.len(), previews.len());
    for (row, expected) in view.rows.iter().zip(previews) {
        // The audio language is only in the Inspector.
        assert_eq!(row.meta, format!("{expected} · No subs · 2 fonts"));
        assert_eq!(
            inspect(&core, &row.id).await.audio,
            format!("{expected} · Japanese (jpn)")
        );
    }
}

#[tokio::test(start_paused = true)]
async fn completed_previews_follow_preset_and_manual_edits_without_rescanning() {
    let (core, inspector, launcher) = scan(flac_episodes()).await;
    core.dispatch(Intent::SetPreset {
        mode: REMUX,
        preset: "hifi".into(),
    })
    .await
    .unwrap();
    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    let cap_note = "Opus bitrate 320k is over libopus's limit for 1 channel(s); encoding at 256k.";
    launcher.send_event(batch_start(&[MONO, STEREO]));
    launcher.send_event(item_start(MONO));
    launcher.send_logs(&[LogLine::note(cap_note)]);
    launcher.send_event(item_complete(MONO, 2.0));
    launcher.send_event(item_start(STEREO));
    launcher.send_event(item_complete(STEREO, 2.5));
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);

    let after_run = published(&core).await;
    assert_eq!(after_run.rows[0].status, ItemStatus::Completed);
    assert_preview(&after_run.rows[0], "FLAC 1.0 → Opus 256k");
    assert_eq!(
        after_run.inspector.unwrap().audio,
        "FLAC 1.0 → Opus 256k · Japanese (jpn)"
    );
    let scans = inspector.inspect_calls();

    core.dispatch(Intent::SetPreset {
        mode: REMUX,
        preset: "balanced".into(),
    })
    .await
    .unwrap();
    let balanced = published(&core).await;
    assert_eq!(balanced.draft.bitrate.as_deref(), Some("192k"));
    assert_eq!(balanced.rows[0].status, ItemStatus::Completed);
    assert_preview(&balanced.rows[0], "FLAC 1.0 → Opus 192k");
    assert_preview(&balanced.rows[1], "FLAC 2.0 → Opus 192k");
    assert_eq!(
        balanced.inspector.unwrap().audio,
        "FLAC 1.0 → Opus 192k · Japanese (jpn)"
    );

    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            bitrate: Some("320k".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    let custom = published(&core).await;
    assert_eq!(custom.draft.preset.as_deref(), Some("custom"));
    assert_eq!(custom.draft.bitrate.as_deref(), Some("320k"));
    assert_preview(&custom.rows[0], "FLAC 1.0 → Opus 256k");
    assert_preview(&custom.rows[1], "FLAC 2.0 → Opus 320k");
    assert_eq!(
        custom.inspector.unwrap().audio,
        "FLAC 1.0 → Opus 256k · Japanese (jpn)"
    );
    assert_eq!(
        inspect(&core, STEREO).await.audio,
        "FLAC 2.0 → Opus 320k · Japanese (jpn)"
    );
    assert_eq!(inspector.inspect_calls(), scans);
    let log = core.log(REMUX).await.unwrap();
    assert!(log.lines.iter().any(|line| line.text == cap_note));
}

#[tokio::test(start_paused = true)]
async fn distinguishes_silent_failed_and_missing_inspection() {
    let mut manifest = manifest_of(&["silent", "failed", "uninspected"]);
    manifest.items[0].metadata.selected_audio = AudioSelection::NoAudio;
    manifest.items[0].metadata.fonts_count = Some(0);
    let error = "mkvmerge failed: broken EBML";
    manifest.items[1].inspection_error = Some(error.into());
    let (core, _, launcher) = scan(manifest).await;

    let view = core.state().await.unwrap().remux;
    assert_preview(&view.rows[0], "No audio");
    assert_eq!(view.inspector.unwrap().audio, "No audio");
    assert_eq!(view.rows[1].meta, format!("Inspection failed: {error}"));
    assert_eq!(view.rows[1].meta_tone, crate::presentation::Tone::Err);
    let failed = inspect(&core, "failed").await;
    assert_eq!(failed.audio, "Inspection failed");
    assert_eq!(failed.error.as_deref(), Some(error));
    assert_preview(&view.rows[2], "Unknown");
    assert_eq!(inspect(&core, "uninspected").await.audio, "Unknown");

    // Job-only episodes have no manifest entry at all.
    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    launcher.send_event(batch_start(&["silent", "extra"]));
    launcher.send_event(item_complete("silent", 1.0));
    launcher.send_event(item_complete("extra", 1.0));
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    assert_eq!(inspect(&core, "extra").await.audio, "Unknown");
}
