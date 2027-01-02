use super::*;

use mkv_core::language::LanguagePreferences;

fn prefer(subtitle: Option<&str>) -> Intent {
    Intent::SaveLanguages(
        LanguagePreferences {
            subtitle: subtitle.map(str::to_owned),
            ..Default::default()
        }
        .into(),
    )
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
    core.dispatch(Intent::SaveLanguages(prefs.clone().into()))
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
    core.dispatch(Intent::SaveLanguages(prefs.clone().into()))
        .await
        .unwrap();
    let extract = core.state().await.unwrap().extract;
    assert_eq!(extract.rows[0].meta, "SSA · Japanese (jpn) · 0 fonts");
    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    assert_eq!(launcher.launched()[1].languages, prefs);
    launcher.end_job(0);
}

#[derive(Clone)]
struct SharedDisk {
    state: Arc<Mutex<SharedDiskState>>,
}

struct SharedDiskState {
    file: crate::language::LanguageFile,
    fail_lock: bool,
    fail_write: bool,
}

impl SharedDisk {
    fn new(file: crate::language::LanguageFile) -> Self {
        Self {
            state: Arc::new(Mutex::new(SharedDiskState {
                file,
                fail_lock: false,
                fail_write: false,
            })),
        }
    }

    fn set_file(&self, file: crate::language::LanguageFile) {
        self.state.lock().unwrap().file = file;
    }

    fn file(&self) -> crate::language::LanguageFile {
        self.state.lock().unwrap().file.clone()
    }

    fn set_fail_lock(&self, fail: bool) {
        self.state.lock().unwrap().fail_lock = fail;
    }

    fn set_fail_write(&self, fail: bool) {
        self.state.lock().unwrap().fail_write = fail;
    }

    fn store(&self) -> LanguageStore {
        let loaded = self.file();
        let state = Arc::clone(&self.state);
        LanguageStore {
            loaded,
            commit: Box::new(move |plan| {
                let mut guard = state.lock().unwrap();
                if guard.fail_lock {
                    return Err(crate::language::LanguageCommitError::Lock(
                        "lock held".into(),
                    ));
                }
                let read = guard.file.clone();
                if let Some(next) = plan(read.clone()) {
                    if guard.fail_write {
                        return Err(crate::language::LanguageCommitError::Write {
                            read,
                            error: "write failed".into(),
                        });
                    }
                    guard.file = crate::language::LanguageFile::Valid(next);
                }
                Ok(())
            }),
        }
    }
}

fn prefs(video: Option<&str>, audio: Option<&str>, subtitle: Option<&str>) -> LanguagePreferences {
    LanguagePreferences {
        video: video.map(str::to_owned),
        audio: audio.map(str::to_owned),
        subtitle: subtitle.map(str::to_owned),
    }
}

#[tokio::test]
async fn pending_save_blocks_run_repeat_save_and_setup_dismissal() {
    use std::sync::mpsc;

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let entered = Arc::new(Mutex::new(Some(entered_tx)));
    let release = Arc::new(Mutex::new(Some(release_rx)));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);

    let store = LanguageStore {
        loaded: crate::language::LanguageFile::Absent,
        commit: Box::new(move |plan| {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            if let Some(tx) = entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = release.lock().unwrap().take() {
                let _ = rx.recv();
            }
            let _ = plan(crate::language::LanguageFile::Absent);
            Ok(())
        }),
    };

    let scanner = FakeInspector::default().with("/anime", manifest_of(&["Show 01"]));
    let launcher = FakeLauncher::default();
    let (core, _) =
        spawn_core_with_languages(scanner, launcher.clone(), FakeSampler::default(), store);
    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            input_dir: Some("/anime".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    core.dispatch(scan(REMUX)).await.unwrap();

    let first_save = core.dispatch(Intent::SaveLanguages(prefs(None, Some("eng"), None).into()));
    tokio::task::spawn_blocking(move || entered_rx.recv().unwrap())
        .await
        .unwrap();

    let state = core.state().await.unwrap();
    assert!(state.languages.pending);
    assert!(state.remux.controls.run_disabled);

    // Run, repeat Save, and setup dismissal must not race a pending save.
    assert_eq!(
        core.dispatch(Intent::Run { mode: REMUX }).await,
        Err(RUN_LANGUAGES_SAVING.into())
    );
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(prefs(None, Some("jpn"), None).into()))
            .await,
        Ok(false)
    );
    assert_eq!(core.dispatch(Intent::DismissLanguageSetup).await, Ok(false));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    release_tx.send(()).unwrap();
    assert_eq!(first_save.await, Ok(true));

    let settled = core.state().await.unwrap();
    assert!(!settled.languages.pending);
    assert!(!settled.languages.setup);
    assert!(!settled.remux.controls.run_disabled);
    assert_eq!(settled.languages.active, prefs(None, Some("eng"), None));

    assert_eq!(core.dispatch(Intent::Run { mode: REMUX }).await, Ok(true));
    assert_eq!(
        launcher.launched()[0].languages,
        prefs(None, Some("eng"), None)
    );
    launcher.end_job(0);
}

#[tokio::test(start_paused = true)]
async fn two_instances_merge_independently_and_unedited_save_adopts_preserving_assignments() {
    let mut manifest = manifest_of(&["Show 01", "Show 02"]);
    for item in &mut manifest.items {
        item.metadata.audio_tracks =
            vec![track(1, "jpn", "A_FLAC", 2), track(2, "eng", "A_AAC", 2)];
        item.metadata.subtitle_tracks = vec![subtitle(3, "ASS", "ind"), subtitle(4, "ASS", "fin")];
    }
    let disk = SharedDisk::new(crate::language::LanguageFile::Valid(Default::default()));
    let (core_a, _) = spawn_core_with_languages(
        FakeInspector::default().with("/anime", manifest.clone()),
        FakeLauncher::default(),
        FakeSampler::default(),
        disk.store(),
    );
    let (core_b, _) = spawn_core_with_languages(
        FakeInspector::default().with("/anime", manifest),
        FakeLauncher::default(),
        FakeSampler::default(),
        disk.store(),
    );

    for core in [&core_a, &core_b] {
        for mode in [REMUX, EXTRACT] {
            core.dispatch(scan(mode)).await.unwrap();
            core.dispatch(Intent::Reorder {
                mode,
                id: "Show 02".into(),
                direction: Direction::Up,
            })
            .await
            .unwrap();
        }
        core.dispatch(Intent::AssignSubtitle {
            mode: REMUX,
            id: "Show 02".into(),
            path: "custom.ass".into(),
            language: "fra".into(),
            custom_language: String::new(),
            title: "Manual".into(),
            offset: String::new(),
        })
        .await
        .unwrap();
    }

    // A saves English audio, B saves Finnish subtitles without changing audio.
    assert_eq!(
        core_a
            .dispatch(Intent::SaveLanguages(prefs(None, Some("eng"), None).into()))
            .await,
        Ok(true)
    );
    assert_eq!(
        core_b
            .dispatch(Intent::SaveLanguages(prefs(None, None, Some("fin")).into()))
            .await,
        Ok(true)
    );

    let merged = prefs(None, Some("eng"), Some("fin"));
    assert_eq!(
        disk.file(),
        crate::language::LanguageFile::Valid(merged.clone())
    );

    let state_b = core_b.state().await.unwrap();
    assert_eq!(state_b.languages.active, merged);
    assert_eq!(state_b.remux.rows[0].id, "Show 02");
    assert_eq!(
        state_b
            .remux
            .inspector
            .as_ref()
            .unwrap()
            .assignment
            .as_ref()
            .unwrap()
            .asset_path,
        std::path::Path::new("custom.ass")
    );
    assert!(state_b
        .remux
        .inspector
        .as_ref()
        .unwrap()
        .audio
        .contains("English"));
    assert!(state_b.extract.rows[0].meta.contains("Finnish"));

    // A stays unchanged until an unedited Save adopts both.
    let before_a = core_a.state().await.unwrap();
    assert_eq!(before_a.languages.active, prefs(None, Some("eng"), None));
    assert!(before_a.extract.rows[0].meta.contains("Indonesian"));

    assert_eq!(
        core_a
            .dispatch(Intent::SaveLanguages(before_a.languages.active.into()))
            .await,
        Ok(true)
    );
    let after_a = core_a.state().await.unwrap();
    assert_eq!(after_a.languages.active, merged);
    assert_eq!(after_a.remux.rows[0].id, "Show 02");
    assert_eq!(
        after_a
            .remux
            .inspector
            .as_ref()
            .unwrap()
            .assignment
            .as_ref()
            .unwrap()
            .asset_path,
        std::path::Path::new("custom.ass")
    );
    assert!(after_a.extract.rows[0].meta.contains("Finnish"));
}

#[tokio::test(start_paused = true)]
async fn conflict_resolution_retry_and_revalidation_rules() {
    use crate::language::{ConflictResolution, FieldDecision, LanguageSaveRequest};

    let disk = SharedDisk::new(crate::language::LanguageFile::Valid(Default::default()));
    let (core, _) = spawn_core_with_languages(
        FakeInspector::default(),
        FakeLauncher::default(),
        FakeSampler::default(),
        disk.store(),
    );

    // Another instance saves audio=eng; local edits audio=jpn and subtitle=fin -> conflict on audio.
    disk.set_file(crate::language::LanguageFile::Valid(prefs(
        None,
        Some("eng"),
        None,
    )));
    let mixed = LanguageSaveRequest::from(prefs(None, Some("jpn"), Some("fin")));
    assert_eq!(core.dispatch(Intent::SaveLanguages(mixed)).await, Ok(false));
    let conflict = core.state().await.unwrap().languages;
    assert!(!conflict.close_dialog);
    assert_eq!(conflict.active, prefs(None, None, None));
    assert_eq!(
        conflict.conflicts[1]
            .as_ref()
            .and_then(|c| c.saved.as_deref()),
        Some("eng")
    );
    assert!(conflict.conflicts[2].is_none());

    // Resolve audio with UseSaved, force a lock failure, then change saved audio elsewhere to fra.
    disk.set_fail_lock(true);
    let use_saved = LanguageSaveRequest {
        chosen: prefs(None, Some("jpn"), Some("fin")),
        decisions: [
            None,
            Some(FieldDecision::UseSaved {
                shown_saved: Some("eng".into()),
            }),
            None,
        ],
    };
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(use_saved)).await,
        Ok(false)
    );
    let failed = core.state().await.unwrap().languages;
    assert!(failed.close_dialog);
    assert!(failed
        .warning
        .as_deref()
        .unwrap()
        .contains("for this session only"));
    // Fallback shown saved value applied for audio, local edit applied for subtitle.
    assert_eq!(failed.active, prefs(None, Some("eng"), Some("fin")));

    // Another instance changes audio to fra, lock clears, and user retries without editing audio.
    disk.set_fail_lock(false);
    disk.set_file(crate::language::LanguageFile::Valid(prefs(
        None,
        Some("fra"),
        None,
    )));
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(failed.active.into()))
            .await,
        Ok(true)
    );
    let retried = core.state().await.unwrap().languages;
    assert_eq!(retried.active, prefs(None, Some("fra"), Some("fin")));
    assert_eq!(
        disk.file(),
        crate::language::LanguageFile::Valid(prefs(None, Some("fra"), Some("fin")))
    );

    // Now test KeepMine + failed save + other instance restores baseline -> must ask again.
    disk.set_file(crate::language::LanguageFile::Valid(prefs(
        None,
        Some("deu"),
        Some("fin"),
    )));
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(
            prefs(None, Some("spa"), Some("fin")).into()
        ))
        .await,
        Ok(false)
    );
    disk.set_fail_write(true);
    let keep_mine = LanguageSaveRequest {
        chosen: prefs(None, Some("spa"), Some("fin")),
        decisions: [
            None,
            Some(FieldDecision::KeepMine {
                authorized_saved: Some("deu".into()),
            }),
            None,
        ],
    };
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(keep_mine)).await,
        Ok(false)
    );
    let keep_failed = core.state().await.unwrap().languages;
    assert_eq!(keep_failed.active, prefs(None, Some("spa"), Some("fin")));

    // Other instance restores baseline (fra); retry must re-conflict even though disk == baseline.
    disk.set_fail_write(false);
    disk.set_file(crate::language::LanguageFile::Valid(prefs(
        None,
        Some("fra"),
        Some("fin"),
    )));
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(keep_failed.active.into()))
            .await,
        Ok(false)
    );
    let reconflicted = core.state().await.unwrap().languages;
    assert!(!reconflicted.close_dialog);
    assert_eq!(
        reconflicted.conflicts[1]
            .as_ref()
            .and_then(|c| c.saved.as_deref()),
        Some("fra")
    );

    // Still-valid KeepMine on audio is preserved if subtitle hits a new conflict on Save.
    disk.set_file(crate::language::LanguageFile::Valid(prefs(
        None,
        Some("fra"),
        Some("jpn"),
    )));
    let partial_conflict = LanguageSaveRequest {
        chosen: prefs(None, Some("spa"), Some("eng")),
        decisions: [
            None,
            Some(FieldDecision::KeepMine {
                authorized_saved: Some("fra".into()),
            }),
            None,
        ],
    };
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(partial_conflict)).await,
        Ok(false)
    );
    let preserved = core.state().await.unwrap().languages;
    assert_eq!(
        preserved.conflicts[1].as_ref().and_then(|c| c.resolution),
        Some(ConflictResolution::KeepMine)
    );
    assert_eq!(
        preserved.conflicts[2]
            .as_ref()
            .and_then(|c| c.saved.as_deref()),
        Some("jpn")
    );
    assert_eq!(
        preserved.conflicts[2].as_ref().and_then(|c| c.resolution),
        None
    );
}

#[tokio::test(start_paused = true)]
async fn recovery_covers_corruption_repair_read_error_and_deletion() {
    use crate::language::{FieldDecision, LanguageFile, LanguageSaveRequest};

    // 1. Startup corruption + another instance repairs before retry -> merges from defaults.
    let disk = SharedDisk::new(LanguageFile::Corrupt);
    let (core, _) = spawn_core_with_languages(
        FakeInspector::default(),
        FakeLauncher::default(),
        FakeSampler::default(),
        disk.store(),
    );
    let startup = core.state().await.unwrap().languages;
    assert!(!startup.setup);
    assert!(startup.warning.as_deref().unwrap().contains("overwrite"));

    disk.set_file(LanguageFile::Valid(prefs(None, Some("eng"), None)));
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(prefs(None, None, Some("fin")).into()))
            .await,
        Ok(true)
    );
    assert_eq!(
        disk.file(),
        LanguageFile::Valid(prefs(None, Some("eng"), Some("fin")))
    );

    // 2. Mid-session corruption preserves file on first save, allows repair on next save, or merges
    // from last good baseline if repaired externally.
    disk.set_file(LanguageFile::Corrupt);
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(
            prefs(None, Some("eng"), Some("jpn")).into()
        ))
        .await,
        Ok(false)
    );
    assert_eq!(disk.file(), LanguageFile::Corrupt);
    let mid_corrupt = core.state().await.unwrap().languages;
    assert!(mid_corrupt
        .warning
        .as_deref()
        .unwrap()
        .contains("overwrite"));

    // Dismissing warning must not revoke repair permission.
    core.dispatch(Intent::DismissLanguageWarning).await.unwrap();
    // Another instance repairs audio=deu (leaving subtitle=fin); untouched audio follows repair.
    disk.set_file(LanguageFile::Valid(prefs(None, Some("deu"), Some("fin"))));
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(mid_corrupt.active.into()))
            .await,
        Ok(true)
    );
    assert_eq!(
        disk.file(),
        LanguageFile::Valid(prefs(None, Some("deu"), Some("jpn")))
    );

    // Corrupt again and repair without external fix: first save warns, second replaces.
    disk.set_file(LanguageFile::Corrupt);
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(
            prefs(Some("jpn"), Some("deu"), Some("jpn")).into()
        ))
        .await,
        Ok(false)
    );
    assert_eq!(disk.file(), LanguageFile::Corrupt);
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(
            prefs(Some("jpn"), Some("deu"), Some("jpn")).into()
        ))
        .await,
        Ok(true)
    );
    assert_eq!(
        disk.file(),
        LanguageFile::Valid(prefs(Some("jpn"), Some("deu"), Some("jpn")))
    );

    // 3. OS read error warns without promising overwrite and never authorizes replacement.
    let read_err_disk = SharedDisk::new(LanguageFile::ReadError("permission denied".into()));
    let (read_core, _) = spawn_core_with_languages(
        FakeInspector::default(),
        FakeLauncher::default(),
        FakeSampler::default(),
        read_err_disk.store(),
    );
    let err_start = read_core.state().await.unwrap().languages;
    assert!(!err_start.setup);
    assert!(!err_start.warning.as_deref().unwrap().contains("overwrite"));
    assert_eq!(
        read_core
            .dispatch(Intent::SaveLanguages(prefs(None, Some("eng"), None).into()))
            .await,
        Ok(false)
    );
    assert!(matches!(read_err_disk.file(), LanguageFile::ReadError(_)));
    let err_after = read_core.state().await.unwrap().languages;
    assert!(!err_after.warning.as_deref().unwrap().contains("overwrite"));

    // 4. Deleted after load recreates from full submitted choices, using shown saved for dropped edit.
    disk.set_file(LanguageFile::Absent);
    let dropped_recreate = LanguageSaveRequest {
        chosen: prefs(Some("jpn"), Some("spa"), Some("jpn")),
        decisions: [
            None,
            Some(FieldDecision::UseSaved {
                shown_saved: Some("eng".into()),
            }),
            None,
        ],
    };
    assert_eq!(
        core.dispatch(Intent::SaveLanguages(dropped_recreate)).await,
        Ok(true)
    );
    assert_eq!(
        disk.file(),
        LanguageFile::Valid(prefs(Some("jpn"), Some("eng"), Some("jpn")))
    );
}
