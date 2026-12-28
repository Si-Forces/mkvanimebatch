use super::*;

fn prefer(subtitle: Option<&str>) -> Intent {
    Intent::SaveLanguages(LanguagePreferences {
        subtitle: subtitle.map(str::to_owned),
        ..Default::default()
    })
}

fn scan(mode: PipelineMode) -> Intent {
    Intent::ScanDirectory {
        mode,
        path: "/anime".into(),
        no_cache: true,
    }
}

fn assets_dir(dir: &str) -> Intent {
    Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            assets_dir: Some(dir.into()),
            ..Default::default()
        },
    }
}

async fn inspector(core: &CoreHandle) -> InspectorView {
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    core.state().await.unwrap().remux.inspector.unwrap()
}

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
    let scanner = FakeInspector {
        delay: Duration::from_secs(1),
        ..Default::default()
    }
    .with("/anime", manifest);
    let (core, _) = spawn_core(
        scanner.clone(),
        FakeLauncher::default(),
        FakeSampler::default(),
    );
    let scanned = core.dispatch(scan(REMUX));
    core.dispatch(prefer(Some("eng"))).await.unwrap();
    assert!(scanned.await.unwrap());
    let current = inspector(&core).await;
    assert_eq!(rung(&current, 1), (true, "Auto", "Show 01.eng.srt"));

    // A new file takes its language from its name, then from the preference.
    let assign = |path: &str, language: &str| {
        core.dispatch(Intent::AssignSubtitle {
            mode: REMUX,
            id: "Show 01.mkv".into(),
            path: path.into(),
            language: language.into(),
            custom_language: String::new(),
            title: String::new(),
            offset: String::new(),
        })
    };
    for (path, choice, custom) in [
        ("Show 01.ind.ass", "ind", ""),
        ("Show 01.fre-ca.ass", "custom", "fr-CA"),
        ("Show 01.und-Latn.ass", "eng", ""),
    ] {
        assign(path, "und").await.unwrap();
        let view = inspector(&core).await;
        assert_eq!(view.language_choice, choice, "{path}");
        assert_eq!(view.custom_language, custom, "{path}");
        assert_eq!(view.custom_language_fallback, "", "{path}");
    }
    assign("Show 01.und-Latn.ass", "fra").await.unwrap();
    core.dispatch(prefer(None)).await.unwrap();
    let after = inspector(&core).await;
    assert_eq!(after.language_choice, "fra");
    assert_eq!(rung(&after, 1), (false, "Found", "Show 01.ind.ass"));
    assert_eq!(scanner.inspect_calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn blank_custom_language_shows_filename_fallback_across_edits_and_rescans() {
    let manifest = InspectionManifest {
        items: vec![
            manifest_item("Show 01.mkv", "Show 01.mkv", ".", None),
            manifest_item("Show 02.mkv", "Show 02.mkv", ".", None),
        ],
        ..manifest_of(&[])
    };
    let scanner = FakeInspector::default().with("/anime", manifest);
    let (core, _) = spawn_core(scanner, FakeLauncher::default(), FakeSampler::default());
    core.dispatch(prefer(Some("eng"))).await.unwrap();
    core.dispatch(scan(REMUX)).await.unwrap();

    let assign = |path: &str, language: &str, custom: &str| {
        core.dispatch(Intent::AssignSubtitle {
            mode: REMUX,
            id: "Show 01.mkv".into(),
            path: path.into(),
            language: language.into(),
            custom_language: custom.into(),
            title: String::new(),
            offset: String::new(),
        })
    };

    for (path, caption) in [
        ("Show 01.eng.ass", "Remux will use English (eng)."),
        ("Show 01.en.ass", "Remux will use English (eng)."),
        ("Show 01.fre-ca.ass", "Remux will use French (fr-CA)."),
        (
            "Show 01.und-Latn.ass",
            "Remux will use Undetermined (und-Latn).",
        ),
        ("Show 01.ass", "Remux will use Undetermined (und)."),
    ] {
        assign(path, "und", "").await.unwrap();
        assert_eq!(
            inspector(&core).await.custom_language_fallback,
            "",
            "{path}"
        );
        assign(path, "custom", "").await.unwrap();
        let view = inspector(&core).await;
        assert_eq!(view.language_choice, "custom", "{path}");
        assert_eq!(
            view.assignment.as_ref().and_then(|a| a.language.as_deref()),
            None
        );
        assert_eq!(view.custom_language_fallback, caption, "{path}");
    }

    // Show 01.ass is currently assigned with English preferred: explicit tags hide the caption,
    // including "fil" where view.custom_language is empty; clearing or whitespace restores it.
    for tag in ["pt-BR", "fil", "fil-", "fil-PH"] {
        assign("Show 01.ass", "custom", tag).await.unwrap();
        assert_eq!(inspector(&core).await.custom_language_fallback, "", "{tag}");
    }
    for blank in ["", "   "] {
        assign("Show 01.ass", "custom", blank).await.unwrap();
        assert_eq!(
            inspector(&core).await.custom_language_fallback,
            "Remux will use Undetermined (und).",
            "{blank:?}"
        );
    }

    // Switching episodes, changing saved preferences, and rescanning preserve the fallback.
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show 02.mkv".into()),
    })
    .await
    .unwrap();
    assert_eq!(inspector(&core).await.custom_language_fallback, "");
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show 01.mkv".into()),
    })
    .await
    .unwrap();
    core.dispatch(prefer(Some("jpn"))).await.unwrap();
    core.dispatch(scan(REMUX)).await.unwrap();
    let retained = inspector(&core).await;
    assert_eq!(retained.language_choice, "custom");
    assert_eq!(
        retained.custom_language_fallback,
        "Remux will use Undetermined (und)."
    );

    // Replacing the file uses normal initialization; Reset clears the assignment and caption.
    assign("Show 01.eng.ass", "custom", "").await.unwrap();
    let replaced = inspector(&core).await;
    assert_eq!(replaced.language_choice, "eng");
    assert_eq!(replaced.custom_language_fallback, "");

    assign("Show 01.eng.ass", "custom", "").await.unwrap();
    assert_eq!(
        inspector(&core).await.custom_language_fallback,
        "Remux will use English (eng)."
    );
    core.dispatch(Intent::ClearTrack {
        mode: REMUX,
        id: "Show 01.mkv".into(),
    })
    .await
    .unwrap();
    let cleared = inspector(&core).await;
    assert_eq!(cleared.assignment, None);
    assert_eq!(cleared.custom_language_fallback, "");
}

#[tokio::test(start_paused = true)]
async fn assets_results_follow_the_committed_folder_and_ignore_late_lookups() {
    let mut manifest = manifest_of(&["Show 01"]);
    manifest.items[0].metadata.subtitle_tracks = vec![subtitle(1, "ASS", "jpn")];
    let scanner = FakeInspector::default().with("/anime", manifest);
    let (core, _) = spawn_core(scanner, FakeLauncher::default(), FakeSampler::default());
    core.dispatch(assets_dir("/initial")).await.unwrap();
    core.dispatch(scan(REMUX)).await.unwrap();

    // Automatic and Japanese already have a winner that assets cannot beat. English does not.
    core.dispatch(assets_dir("/slow")).await.unwrap();
    for settled in [None, Some("jpn")] {
        core.dispatch(prefer(settled)).await.unwrap();
        let view = inspector(&core).await;
        assert!(view.ladder[2].chosen, "{settled:?}");
        assert_eq!(view.ladder[4].tag, "Pending");
    }
    core.dispatch(prefer(Some("eng"))).await.unwrap();
    let pending = inspector(&core).await;
    assert!(!pending.ladder[2].chosen);
    assert_eq!(pending.subtitle_warning, "");
    let row = &core.state().await.unwrap().remux.rows[0];
    assert!(row.meta.contains("Checking assets…"), "{}", row.meta);

    core.dispatch(assets_dir("/current")).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let current = inspector(&core).await;
    assert_eq!(
        rung(&current, 4),
        (true, "Auto", "current › Show 01.eng.ass")
    );
    core.dispatch(assets_dir(" /current ")).await.unwrap();
    assert_eq!(inspector(&core).await, current);

    core.dispatch(assets_dir("/slow")).await.unwrap();
    core.dispatch(assets_dir("")).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let cleared = inspector(&core).await;
    assert_eq!(rung(&cleared, 4), (false, "None", ""));
    assert_eq!(
        cleared.subtitle_warning,
        "English subtitle unavailable. Using Japanese."
    );
}

#[tokio::test(start_paused = true)]
async fn failed_inspection_offers_external_files_without_claiming_a_winner() {
    let mut manifest = manifest_of(&["Show 03"]);
    manifest.items[0].inspection_error = Some("Failed to probe video".into());
    let candidates = vec!["Show 03.ind.ass".into()];
    manifest.subtitle_candidates.insert(".".into(), candidates);
    let scanner = FakeInspector::default().with("/anime", manifest);
    let (core, _) = spawn_core(scanner, FakeLauncher::default(), FakeSampler::default());
    core.dispatch(prefer(Some("eng"))).await.unwrap();
    core.dispatch(scan(REMUX)).await.unwrap();
    let view = inspector(&core).await;
    assert_eq!(view.audio, "Inspection failed");
    assert_eq!(view.subtitle_warning, "");
    assert_eq!(rung(&view, 1), (false, "Found", "Show 03.ind.ass"));
    assert_eq!(view.options[1].value, "Show 03.ind.ass");
}

#[tokio::test(start_paused = true)]
async fn saving_refreshes_both_queues_in_place_after_a_batch() {
    let mut manifest = manifest_of(&["Show 01", "Show 02"]);
    for item in &mut manifest.items {
        item.metadata.video_language = Some("en-GB".into());
        item.metadata.audio_tracks =
            vec![track(1, "jpn", "A_FLAC", 2), track(2, "en-GB", "A_AAC", 2)];
        item.metadata.subtitle_tracks = vec![
            subtitle(3, "ASS", "ind"),
            subtitle(4, "UTF8", "eng"),
            subtitle(5, "SSA", "jpn"),
        ];
    }
    let scanner = FakeInspector::default().with("/anime", manifest);
    let launcher = FakeLauncher::default();
    let (core, _) = spawn_core(scanner.clone(), launcher.clone(), FakeSampler::default());
    for mode in [REMUX, EXTRACT] {
        let changes = DraftChanges {
            input_dir: Some("/anime".into()),
            ..Default::default()
        };
        for intent in [
            Intent::EditDraft { mode, changes },
            scan(mode),
            Intent::Reorder {
                mode,
                id: "Show 02".into(),
                direction: Direction::Up,
            },
            Intent::SetSelected {
                mode,
                id: "Show 01".into(),
                selected: false,
            },
        ] {
            core.dispatch(intent).await.unwrap();
        }
    }
    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    launcher.send_event(batch_start(&["Show 02"]));
    launcher.send_event(item_start("Show 02"));
    launcher.send_event(item_complete("Show 02", 1.0));
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);
    let scans = scanner.inspect_calls();
    let mut prefs = LanguagePreferences {
        video: Some("jpn".into()),
        audio: Some("eng".into()),
        subtitle: Some("eng".into()),
    };
    core.dispatch(Intent::SaveLanguages(prefs.clone()))
        .await
        .unwrap();
    let state = core.state().await.unwrap();
    assert_eq!(scanner.inspect_calls(), scans);
    for view in [&state.remux, &state.extract] {
        assert_eq!(view.rows[0].id, "Show 02");
        assert!(view.rows[0].selected && !view.rows[1].selected);
    }
    assert_eq!(state.remux.rows[0].status, ItemStatus::Completed);
    let remux = state.remux.inspector.unwrap();
    assert_eq!(remux.video, "Unknown · Japanese (jpn)");
    assert_eq!(remux.audio, "AAC 2.0 · passthrough · English (en-GB)");
    assert_eq!(rung(&remux, 2), (true, "Auto", "SRT · English (eng)"));
    // Extract cannot keep the English SRT.
    let row = &state.extract.rows[0];
    assert_eq!(row.meta_tone, crate::presentation::Tone::Warn);
    assert_eq!(
        row.meta,
        "ASS · Indonesian (ind) · No English ASS/SSA subtitle. Using Indonesian. · 0 fonts"
    );

    prefs.subtitle = Some("jpn".into());
    core.dispatch(Intent::SaveLanguages(prefs.clone()))
        .await
        .unwrap();
    let extract = core.state().await.unwrap().extract;
    assert_eq!(extract.rows[0].meta, "SSA · Japanese (jpn) · 0 fonts");
    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    assert_eq!(launcher.launched()[1].languages, prefs);
    launcher.end_job(0);
}
