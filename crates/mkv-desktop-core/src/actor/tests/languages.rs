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
    assign("Show 01.fre-ca.ass").await.unwrap();
    let regional = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(regional.language_choice, "custom");
    assert_eq!(regional.custom_language, "fr-CA");
    assign("Show 01.und-Latn.ass").await.unwrap();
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
    assign("alternate.und-Latn.ass").await.unwrap();
    assert_eq!(
        core.state()
            .await
            .unwrap()
            .remux
            .inspector
            .unwrap()
            .language_choice,
        "und"
    );
}

#[tokio::test(start_paused = true)]
async fn assets_results_follow_committed_folder_and_ignore_late_lookups() {
    let mut manifest = manifest_of(&["Show 01", "Show 02"]);
    manifest.items[0].metadata.subtitle_tracks = vec![subtitle(1, "ASS", "jpn")];
    let inspector = FakeInspector::default().with("/anime", manifest);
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
    core.dispatch(Intent::OpenLanguages).await.unwrap();
    core.dispatch(Intent::EditLanguages(LanguagePreferences {
        subtitle: Some("eng".into()),
        ..Default::default()
    }))
    .await
    .unwrap();
    core.dispatch(Intent::SaveLanguages).await.unwrap();
    edit("/initial").await.unwrap();
    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: true,
    })
    .await
    .unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    let from_scan = core.state().await.unwrap().remux.inspector.unwrap();
    assert!(from_scan.ladder[4].chosen);
    assert!(from_scan.ladder[4].detail.contains("initial"));
    edit("/slow").await.unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    let pending = core.state().await.unwrap().remux;
    assert!(pending.rows[0].meta.contains("Checking assets"));
    let preview = pending.inspector.unwrap();
    assert_eq!(preview.ladder[4].tag, "Pending");
    assert!(!preview.ladder[2].chosen);
    assert!(preview.subtitle_warning.is_empty());
    edit("/current").await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let current = core.state().await.unwrap().remux.inspector.unwrap();
    assert!(current.ladder[4].chosen);
    assert!(current.ladder[4].detail.contains("current"));
    edit("/slow").await.unwrap();
    edit("").await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let cleared = core.state().await.unwrap().remux;
    assert!(cleared.rows[1].meta.contains("No subs"));
    let preview = cleared.inspector.unwrap();
    assert!(!preview.ladder[4].found);
    assert_eq!(
        preview.subtitle_warning,
        "English subtitle unavailable. Using Japanese."
    );

    // Enter on the same folder must leave the chosen subtitle visible.
    edit("/slow").await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let settled = core.state().await.unwrap().remux.inspector.unwrap();
    assert!(settled.ladder[4].chosen);
    for same_dir in ["/slow", " /slow "] {
        edit(same_dir).await.unwrap();
        tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
        assert_eq!(
            core.state().await.unwrap().remux.inspector.unwrap(),
            settled
        );
    }

    // Clearing the scanned directory cancels an in-flight assets lookup.
    edit("").await.unwrap();
    edit("/slow").await.unwrap();
    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: String::new(),
        no_cache: false,
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let reset = core.state().await.unwrap().remux;
    assert!(reset.rows.is_empty());
    assert!(reset.inspector.is_none());
}

#[tokio::test(start_paused = true)]
async fn pending_assets_keep_confirmed_winners_and_failed_inspections_skip_fallback_warnings() {
    let mut failed = manifest_item("Show 03.mkv", "Show 03.mkv", ".", None);
    failed.metadata = Default::default();
    failed.inspection_error = Some("Failed to probe video".into());
    let mut manifest = InspectionManifest {
        items: vec![
            manifest_item("Show 01.mkv", "Show 01.mkv", ".", None),
            manifest_item("Show 02.mkv", "Show 02.mkv", ".", None),
            failed,
        ],
        ..manifest_of(&[])
    };
    manifest.subtitle_candidates.insert(
        ".".into(),
        vec![
            "Show 01.ind.ass".into(),
            "Show 02.eng.ass".into(),
            "Show 03.ind.ass".into(),
        ],
    );
    let inspector = FakeInspector::default().with("/anime", manifest);
    let (core, _) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());
    let edit_assets = |dir: &str| {
        core.dispatch(Intent::EditDraft {
            mode: REMUX,
            changes: DraftChanges {
                assets_dir: Some(dir.into()),
                ..Default::default()
            },
        })
    };
    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: true,
    })
    .await
    .unwrap();

    // Automatic: an adjacent match already beats --assets-dir, so keep it confirmed while pending.
    edit_assets("/slow").await.unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    let auto_pending = core.state().await.unwrap().remux;
    assert!(auto_pending.rows[0]
        .meta
        .contains("Same folder subs · Indonesian (ind)"));
    let insp = auto_pending.inspector.unwrap();
    assert_eq!(rung(&insp, 1), (true, "Auto", "Show 01.ind.ass"));
    assert_eq!(insp.ladder[4].tag, "Pending");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let auto_done = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(rung(&auto_done, 1), (true, "Auto", "Show 01.ind.ass"));
    assert_eq!(auto_done.ladder[4].tag, "Fallback");

    // Explicit English: pending lookup withholds Show 01 (Indonesian), but keeps Show 02 (English).
    core.dispatch(Intent::OpenLanguages).await.unwrap();
    core.dispatch(Intent::EditLanguages(LanguagePreferences {
        subtitle: Some("eng".into()),
        ..Default::default()
    }))
    .await
    .unwrap();
    core.dispatch(Intent::SaveLanguages).await.unwrap();
    edit_assets("").await.unwrap();
    edit_assets("/slow").await.unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    let pref_pending = core.state().await.unwrap().remux;
    assert!(pref_pending.rows[0].meta.contains("Checking assets"));
    assert!(pref_pending.rows[1]
        .meta
        .contains("Same folder subs · English (eng)"));
    let insp1 = pref_pending.inspector.unwrap();
    assert_eq!(rung(&insp1, 1), (false, "Found", "Show 01.ind.ass"));
    assert_eq!(insp1.ladder[4].tag, "Pending");
    assert!(insp1.subtitle_warning.is_empty());

    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show 02.mkv".into()),
    })
    .await
    .unwrap();
    let insp2 = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(rung(&insp2, 1), (true, "Auto", "Show 02.eng.ass"));
    assert_eq!(insp2.ladder[4].tag, "Pending");
    assert!(insp2.subtitle_warning.is_empty());

    // Clearing assets settles Show 01 onto its confirmed Indonesian fallback with a warning.
    edit_assets("").await.unwrap();
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show 01.mkv".into()),
    })
    .await
    .unwrap();
    let fallback = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(rung(&fallback, 1), (true, "Auto", "Show 01.ind.ass"));
    assert_eq!(
        fallback.subtitle_warning,
        "English subtitle unavailable. Using Indonesian."
    );

    // Failed inspection: keep discoverable external files for manual use without claiming fallback.
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show 03.mkv".into()),
    })
    .await
    .unwrap();
    let failed_view = core.state().await.unwrap().remux;
    assert_eq!(
        failed_view.rows[2].meta,
        "Inspection failed: Failed to probe video"
    );
    let insp3 = failed_view.inspector.unwrap();
    assert_eq!(insp3.audio, "Inspection failed");
    assert!(insp3.audio_warning.is_empty());
    assert!(insp3.subtitle_warning.is_empty());
    assert_eq!(rung(&insp3, 1), (false, "Found", "Show 03.ind.ass"));
    assert!(insp3
        .options
        .iter()
        .any(|choice| choice.value == "Show 03.ind.ass"));

    core.dispatch(Intent::AssignSubtitle {
        mode: REMUX,
        id: "Show 03.mkv".into(),
        path: "Show 03.ind.ass".into(),
        language: String::new(),
        custom_language: String::new(),
        title: String::new(),
        offset: String::new(),
    })
    .await
    .unwrap();
    let assigned = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(rung(&assigned, 0), (true, "Used", "Show 03.ind.ass"));
    assert!(assigned.subtitle_warning.is_empty());
}

#[tokio::test(start_paused = true)]
async fn saving_refreshes_both_queues_in_place_after_a_batch() {
    let mut manifest = manifest_of(&["Show 01", "Show 02"]);
    for item in &mut manifest.items {
        item.metadata.video_tag = Some("1080p HEVC".into());
        item.metadata.video_language = Some("en-GB".into());
        item.metadata.audio_tracks =
            vec![track(1, "jpn", "A_FLAC", 2), track(2, "en-GB", "A_AAC", 2)];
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
        audio: Some("eng".into()),
        subtitle: Some("eng".into()),
    };
    core.dispatch(Intent::OpenLanguages).await.unwrap();
    core.dispatch(Intent::EditLanguages(prefs.clone()))
        .await
        .unwrap();
    core.dispatch(Intent::CancelLanguages).await.unwrap();
    let cancelled = core.state().await.unwrap();
    assert_eq!(cancelled.remux.inspector.unwrap(), initial);
    assert_eq!(cancelled.extract.rows, before.extract.rows);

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
    assert!(remux.audio.contains("en-GB"));
    assert!(remux.audio_warning.is_empty());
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

#[tokio::test(start_paused = true)]
async fn commentary_cannot_displace_dialogue_and_remux_names_both_fallbacks() {
    let mut episode = manifest_item("Show 01.mkv", "Show 01.mkv", ".", None);
    let mut commentary = track(1, "eng", "A_AAC", 2);
    commentary.commentary = true;
    let mut description = track(2, "en-US", "A_AAC", 2);
    description.visual_impaired = true;
    episode.metadata.audio_tracks = vec![commentary, description, track(3, "jpn", "A_FLAC", 2)];
    episode.metadata.subtitle_tracks = vec![subtitle(4, "ASS", "ind")];
    let manifest = InspectionManifest {
        items: vec![episode],
        ..manifest_of(&[])
    };
    let inspector = FakeInspector::default().with("/anime", manifest);
    let (core, _) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());
    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();
    core.dispatch(Intent::OpenLanguages).await.unwrap();
    core.dispatch(Intent::EditLanguages(LanguagePreferences {
        audio: Some("eng".into()),
        subtitle: Some("eng".into()),
        ..Default::default()
    }))
    .await
    .unwrap();
    core.dispatch(Intent::SaveLanguages).await.unwrap();
    let selected = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(
        selected.audio_warning,
        "English audio unavailable. Using Japanese."
    );
    assert_eq!(
        selected.subtitle_warning,
        "English subtitle unavailable. Using Indonesian."
    );
}
