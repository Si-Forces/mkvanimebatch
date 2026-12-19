use super::*;

#[tokio::test(start_paused = true)]
async fn language_save_during_scan_updates_previews_and_keeps_manual_tag() {
    let mut manifest = InspectionManifest {
        items: vec![manifest_item("Show 01.mkv", "Show 01.mkv", ".", None)],
        ..manifest_of(&[])
    };
    manifest.subtitle_candidates.insert(
        ".".into(),
        vec!["Show 01.ind.ass".into(), "Show 01.eng.srt".into()],
    );
    let inspector = FakeInspector {
        delay: Duration::from_secs(1),
        ..Default::default()
    }
    .with("/anime", manifest);
    let (core, _) = spawn_core(
        inspector.clone(),
        FakeLauncher::default(),
        FakeSampler::default(),
    );
    let scan = core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: true,
    });
    core.dispatch(Intent::OpenLanguages).await.unwrap();
    core.dispatch(Intent::EditLanguages(LanguagePreferences {
        subtitle: Some("eng".into()),
        ..Default::default()
    }))
    .await
    .unwrap();
    core.dispatch(Intent::SaveLanguages).await.unwrap();
    assert!(scan.await.unwrap());
    let current = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(rung(&current, 1), (true, "Auto", "Show 01.eng.srt"));

    let assign = |path: &str| {
        core.dispatch(Intent::AssignSubtitle {
            mode: REMUX,
            id: "Show 01.mkv".into(),
            path: path.into(),
            language: "und".into(),
            custom_language: String::new(),
            title: "Dialogue".into(),
            offset: "-100".into(),
        })
    };
    assign("Show 01.ind.ass").await.unwrap();
    let assigned = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(assigned.language_choice, "ind");
    assign("alternate.ass").await.unwrap();
    let before = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(before.language_choice, "eng");
    core.dispatch(Intent::OpenLanguages).await.unwrap();
    core.dispatch(Intent::EditLanguages(LanguagePreferences::default()))
        .await
        .unwrap();
    core.dispatch(Intent::SaveLanguages).await.unwrap();
    let after = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(after.assignment, before.assignment);
    assert_eq!(rung(&after, 1), (false, "Found", "Show 01.ind.ass"));
    assert_eq!(inspector.inspect_calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn assets_results_follow_committed_folder_and_ignore_late_lookups() {
    let inspector = FakeInspector::default().with("/anime", manifest_of(&["Show 01"]));
    let (core, _) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());
    let edit = |dir: &str| {
        core.dispatch(Intent::EditDraft {
            mode: REMUX,
            changes: DraftChanges {
                assets_dir: Some(dir.into()),
                ..Default::default()
            },
        })
    };
    edit("/slow").await.unwrap();
    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: true,
    })
    .await
    .unwrap();
    edit("/current").await.unwrap();
    core.dispatch(Intent::RefreshAssets).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let current = core.state().await.unwrap().remux.inspector.unwrap();
    assert!(current.ladder[4].chosen);
    assert!(current.ladder[4].detail.contains("current"));
    edit("/slow").await.unwrap();
    core.dispatch(Intent::RefreshAssets).await.unwrap();
    edit("").await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let cleared = core.state().await.unwrap().remux;
    assert!(cleared.rows[0].meta.contains("No subs"));
    assert!(!cleared.inspector.unwrap().ladder[4].found);
}

#[tokio::test(start_paused = true)]
async fn saving_refreshes_both_queues_in_place_after_a_batch() {
    let mut manifest = manifest_of(&["Show 01", "Show 02"]);
    for item in &mut manifest.items {
        item.metadata.video_tag = Some("1080p HEVC".into());
        item.metadata.video_language = Some("en-GB".into());
        item.metadata.audio_tracks =
            vec![track(1, "jpn", "A_FLAC", 2), track(2, "fra", "A_AAC", 2)];
        item.metadata.subtitle_tracks = vec![subtitle(3, "ASS", "ind"), subtitle(4, "SSA", "eng")];
    }
    let inspector = FakeInspector::default().with("/anime", manifest);
    let launcher = FakeLauncher::default();
    let (core, _) = spawn_core(inspector.clone(), launcher.clone(), FakeSampler::default());
    for mode in [REMUX, EXTRACT] {
        core.dispatch(Intent::EditDraft {
            mode,
            changes: DraftChanges {
                input_dir: Some("/anime".into()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
        core.dispatch(Intent::ScanDirectory {
            mode,
            path: "/anime".into(),
            no_cache: true,
        })
        .await
        .unwrap();
        core.dispatch(Intent::Reorder {
            mode,
            id: "Show 02".into(),
            direction: Direction::Up,
        })
        .await
        .unwrap();
        core.dispatch(Intent::SetSelected {
            mode,
            id: "Show 01".into(),
            selected: false,
        })
        .await
        .unwrap();
    }
    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    launcher.send_event(batch_start(&["Show 02"]));
    launcher.send_event(item_start("Show 02"));
    launcher.send_event(item_complete("Show 02", 1.0));
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);
    let scans = inspector.inspect_calls();
    let before = core.state().await.unwrap();
    assert!(before.extract.rows[0].meta.contains("Indonesian"));
    let initial = before.remux.inspector.unwrap();
    assert!(initial.video.contains("en-GB"));
    assert!(initial.audio.contains("Japanese"));

    let prefs = LanguagePreferences {
        video: Some("jpn".into()),
        audio: Some("fra".into()),
        subtitle: Some("eng".into()),
    };
    core.dispatch(Intent::OpenLanguages).await.unwrap();
    core.dispatch(Intent::EditLanguages(prefs.clone()))
        .await
        .unwrap();
    core.dispatch(Intent::SaveLanguages).await.unwrap();
    let state = core.state().await.unwrap();
    assert_eq!(inspector.inspect_calls(), scans);
    for view in [&state.remux, &state.extract] {
        assert_eq!(view.rows[0].id, "Show 02");
        assert!(view.rows[0].selected);
        assert!(!view.rows[1].selected);
    }
    assert_eq!(state.remux.rows[0].status, ItemStatus::Completed);
    let remux = state.remux.inspector.unwrap();
    assert!(remux.video.contains("Japanese"));
    assert!(remux.audio.contains("French"));
    assert_eq!(remux.ladder[2].detail, "SSA · English (eng)");
    assert!(state.extract.rows[0].meta.contains("SSA · English (eng)"));
    assert_eq!(
        state.extract.inspector.unwrap().audio,
        "SSA · English (eng)"
    );

    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    assert_eq!(launcher.launched()[1].languages, prefs);
    launcher.end_job(0);
    core.dispatch(Intent::Run { mode: EXTRACT }).await.unwrap();
    assert_eq!(
        launcher.launched()[2].languages,
        LanguagePreferences {
            subtitle: Some("eng".into()),
            ..Default::default()
        }
    );
    launcher.end_job(0);
}
