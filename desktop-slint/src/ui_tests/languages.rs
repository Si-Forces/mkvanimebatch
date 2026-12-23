use super::*;

#[test]
fn closing_the_window_leaves_setup_for_next_launch_but_escape_remembers_defaults() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    {
        let test = launch(&dir);
        let app = &test.app;
        let scan = Arc::new(crate::ScanState::default());
        crate::wire_close(
            app,
            crate::JobState::new(test.rt.handle().clone()),
            Arc::clone(&scan),
        );
        app.show().unwrap();
        assert!(app.global::<Languages>().get_setup());
        app.window().dispatch_event(WindowEvent::CloseRequested);
        test.flush();
        assert!(scan.ensure_accepting_starts().is_err());
        assert!(app.global::<Languages>().get_setup());
    }
    assert!(!dir.path().join("languages").exists());

    let test = launch(&dir);
    let app = &test.app;
    app.show().unwrap();
    let languages = app.global::<Languages>();
    assert!(languages.get_open());
    languages.invoke_choose(LanguageField::Audio, "eng".into());
    test.flush();
    assert_eq!(languages.get_fields().audio, "eng");
    press(app, &[Key::Escape]);
    test.flush();
    assert!(!languages.get_open());
    let next = launch(&dir);
    assert!(!next.app.global::<Languages>().get_open());
    assert!(next.app.global::<Languages>().get_fields().audio.is_empty());
}

#[test]
fn escape_closes_only_the_picker_before_dismissing_setup_or_settings() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    for setup in [true, false] {
        let test = launch(&dir);
        let app = &test.app;
        let languages = app.global::<Languages>();
        if !setup {
            app.set_sheet_open(true);
            languages.invoke_open_dialog();
            test.flush();
        }
        app.show().unwrap();
        assert_eq!(languages.get_setup(), setup);
        languages.invoke_choose(LanguageField::Subtitle, "fin".into());
        test.flush();
        // Tab from Use defaults / Cancel past Save and × to the video picker.
        press(
            app,
            &[Key::Tab, Key::Tab, Key::Tab, Key::Return, Key::Escape],
        );
        test.flush();
        assert!(languages.get_open());
        assert_eq!(languages.get_fields().subtitle, "fin");
        if setup {
            assert!(!dir.path().join("languages").exists());
        }
        press(app, &[Key::Escape]);
        test.flush();
        assert!(!languages.get_open());
        assert!(languages.get_fields().subtitle.is_empty());
        assert_eq!(app.get_sheet_open(), !setup);
    }
}

#[test]
fn pending_choices_survive_a_delayed_scan_publication() {
    let dir = saved_defaults();
    let test = harness(
        FakeInspector::default().with("/anime", &["Show 01"]),
        LanguageFile(Some(dir.path().to_owned())),
    );
    let app = &test.app;
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    test.flush();
    test.rt
        .block_on(test.core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path: "/anime".into(),
            no_cache: false,
        }))
        .unwrap();
    let scanned = test.rt.block_on(test.core.state()).unwrap();
    languages.invoke_choose(LanguageField::Audio, "eng".into());
    // Deliver the older scan state after the user has edited the first field.
    crate::languages::show(app, &scanned.languages);
    languages.invoke_choose(LanguageField::Subtitle, "fin".into());
    languages.invoke_save();
    test.flush();
    let next = launch(&dir);
    let saved = next.app.global::<Languages>().get_fields();
    assert_eq!(saved.audio, "eng");
    assert_eq!(saved.subtitle, "fin");
}

#[test]
fn language_choices_are_searchable_staged_and_shared_across_settings() {
    let dir = saved_defaults();
    let test = launch(&dir);
    let app = &test.app;
    app.set_sheet_open(true);
    app.show().unwrap();
    let languages = app.global::<Languages>();
    // Done has focus when the sheet opens. The next button is Edit Language Preferences.
    press(app, &[Key::Tab, Key::Return]);
    test.flush();
    assert!(!languages.get_setup());
    assert!(languages.get_open());
    let original = languages.get_summary();
    let global = languages.invoke_search(LanguageField::Audio, "".into());
    assert!(!global
        .codes
        .iter()
        .any(|c| matches!(c.as_str(), "und" | "mul" | "mis" | "zxx")));
    for (query, code) in [("pt-BR", "custom"), ("afro-asiatic", "afa")] {
        let hits = languages.invoke_search(LanguageField::Manual, query.into());
        assert_eq!(hits.codes.row_data(0).unwrap(), code, "{query}");
    }
    // Enter should prefer the plain name over matches like Old English or Portuguese-based creoles.
    for (query, code) in [
        ("English", "eng"),
        ("Chinese", "zho"),
        ("French", "fra"),
        ("Greek", "ell"),
        ("portu", "por"),
        ("Turkish", "tur"),
        ("Persian", "fas"),
        ("Norwegian", "nor"),
        ("Romanian", "ron"),
    ] {
        let hits = languages.invoke_search(LanguageField::Audio, query.into());
        assert_eq!(hits.codes.row_data(0).unwrap(), code, "{query}");
    }
    for (field, query, label) in [
        (LanguageField::Video, "Japanese", "Japanese (jpn)"),
        (LanguageField::Audio, "fre", "French (fra)"),
        (LanguageField::Subtitle, "fi", "Finnish (fin)"),
    ] {
        let matches = languages.invoke_search(field, query.into());
        assert_eq!(matches.items.row_data(0).unwrap().text, label);
        languages.invoke_choose(field, matches.codes.row_data(0).unwrap());
    }
    languages.invoke_save();
    test.flush();
    assert!(!languages.get_open());
    assert!(app.get_sheet_open());
    let saved = languages.get_summary();
    assert!(saved.contains("Japanese") && saved.contains("French") && saved.contains("Finnish"));

    app.invoke_close_sheet();
    app.set_mode(Mode::Extract);
    app.set_sheet_open(true);
    press(app, &[Key::Tab, Key::Return]);
    test.flush();
    assert!(languages.get_open());
    assert_eq!(languages.get_fields().subtitle, "fin");
    languages.invoke_restore_defaults();
    languages.invoke_cancel();
    test.flush();
    assert_eq!(languages.get_summary(), saved);
    languages.invoke_open_dialog();
    test.flush();
    languages.invoke_restore_defaults();
    languages.invoke_save();
    test.flush();
    assert_eq!(languages.get_summary(), original);
    assert!(app.get_sheet_open());
}

#[test]
fn setup_buttons_remember_the_saved_choices_or_defaults_on_upgrade() {
    i_slint_backend_testing::init_no_event_loop();
    // Focus starts on Use defaults, followed by Save preferences and ×.
    for (keys, save) in [
        (&[Key::Return][..], false),
        (&[Key::Tab, Key::Return], true),
        (&[Key::Tab, Key::Tab, Key::Return], false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("appearance"), "theme=dark\n").unwrap();
        let test = launch(&dir);
        let app = &test.app;
        app.show().unwrap();
        let languages = app.global::<Languages>();
        assert!(languages.get_setup());
        assert!(app.global::<Theme>().get_dark());
        languages.invoke_choose(LanguageField::Video, "jpn".into());
        languages.invoke_choose(LanguageField::Audio, "eng".into());
        languages.invoke_choose(LanguageField::Subtitle, "ind".into());
        let expected = if save {
            languages.get_fields()
        } else {
            Default::default()
        };
        press(app, keys);
        test.flush();
        assert!(!languages.get_open());
        assert_eq!(languages.get_fields(), expected);
        let next = launch(&dir);
        let restored = next.app.global::<Languages>();
        assert!(!restored.get_open());
        assert!(restored.get_warning().is_empty());
        assert_eq!(restored.get_fields(), expected);
    }
}

#[test]
fn corrupt_preferences_warn_until_dismissed_or_explicitly_replaced() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("languages");
    let invalid = "video=original\naudio=bad-code\nsubtitle=auto\n";
    std::fs::write(&path, invalid).unwrap();
    {
        let test = launch(&dir);
        let app = &test.app;
        let languages = app.global::<Languages>();
        assert!(!languages.get_open());
        assert!(languages.get_fields().audio.is_empty());
        assert!(languages.get_warning().contains("defaults"));
        app.set_sheet_open(true);
        languages.invoke_open_dialog();
        languages.invoke_choose(LanguageField::Audio, "eng".into());
        languages.invoke_cancel();
        test.flush();
        assert!(!languages.get_open());
        assert!(languages.get_fields().audio.is_empty());
        assert!(!languages.get_warning().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        languages.invoke_dismiss();
        test.flush();
        assert!(languages.get_warning().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
    for audio in ["", "eng"] {
        std::fs::write(&path, invalid).unwrap();
        let test = launch(&dir);
        let languages = test.app.global::<Languages>();
        assert!(!languages.get_warning().is_empty());
        test.app.set_sheet_open(true);
        languages.invoke_open_dialog();
        if !audio.is_empty() {
            languages.invoke_choose(LanguageField::Audio, audio.into());
        }
        languages.invoke_save();
        test.flush();
        assert!(languages.get_warning().is_empty());
        let next = launch(&dir);
        let restored = next.app.global::<Languages>();
        assert!(!restored.get_open());
        assert!(restored.get_warning().is_empty());
        assert_eq!(restored.get_fields().audio, audio);
    }
}

#[test]
fn unavailable_config_keeps_choices_for_the_session_and_shows_a_dismissible_warning() {
    i_slint_backend_testing::init_no_event_loop();
    let test = harness(FakeInspector::default(), LanguageFile(None));
    let app = &test.app;
    let languages = app.global::<Languages>();
    app.show().unwrap();
    // From Use defaults, tab past Save, × and Video to search Audio by code.
    press(app, &[Key::Tab, Key::Tab, Key::Tab, Key::Tab, Key::Return]);
    for key in ["f", "r", "e"] {
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    press(app, &[Key::Return]);
    assert_eq!(languages.get_fields().audio, "fra");
    // Reopen the same picker. The first option should be Automatic again.
    press(app, &[Key::Return, Key::Return]);
    assert!(languages.get_fields().audio.is_empty());
    languages.invoke_choose(LanguageField::Audio, "fra".into());
    languages.invoke_save();
    test.flush();
    assert!(!languages.get_open());
    assert!(languages.get_summary().contains("French"));
    assert!(languages.get_warning().contains("session only"));
    languages.invoke_dismiss();
    test.flush();
    assert!(languages.get_warning().is_empty());
    assert_eq!(languages.get_fields().audio, "fra");
}

#[cfg(unix)]
#[test]
fn failed_save_keeps_the_previous_preferences_on_disk() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let dir = saved_defaults();
    let file = dir.path().join("languages");
    let saved = fs::read(&file).unwrap();
    let test = launch(&dir);
    let app = &test.app;
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Audio, "fra".into());
    let original = fs::metadata(dir.path()).unwrap().permissions();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
    // Privileged test runners can still write to a read-only directory.
    if tempfile::NamedTempFile::new_in(dir.path()).is_ok() {
        fs::set_permissions(dir.path(), original).unwrap();
        return;
    }
    languages.invoke_save();
    test.flush();
    fs::set_permissions(dir.path(), original).unwrap();
    assert_eq!(languages.get_fields().audio, "fra");
    assert!(languages.get_warning().contains("session only"));
    assert_eq!(fs::read(&file).unwrap(), saved);
    let next = launch(&dir);
    assert!(next.app.global::<Languages>().get_fields().audio.is_empty());
}

#[test]
fn inspector_retags_replacement_files_and_keeps_custom_tags_on_preference_changes() {
    let dir = saved_defaults();
    let inspector = FakeInspector::default().with("/anime", &["Show 01"]);
    inspector
        .manifests
        .lock()
        .unwrap()
        .get_mut("/anime")
        .unwrap()
        .subtitle_candidates
        .insert(
            ".".into(),
            vec!["Show 01.eng.ass".into(), "Show 01.ass".into()],
        );
    let test = harness(inspector, LanguageFile(Some(dir.path().to_owned())));
    let app = &test.app;
    test.rt
        .block_on(test.core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path: "/anime".into(),
            no_cache: false,
        }))
        .unwrap();
    test.flush();
    app.invoke_choose_subtitle(1);
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");
    let languages = app.global::<Languages>();
    let matches = languages.invoke_search(LanguageField::Manual, "Hindi".into());
    app.set_sub_language(matches.codes.row_data(0).unwrap());
    app.invoke_subtitle_options_changed();
    test.flush();
    assert_eq!(app.get_remux_inspector().language, "hin");

    app.invoke_choose_subtitle(2);
    test.flush();
    assert_eq!(app.get_sub_language(), "und");
    app.set_sub_language("custom".into());
    for partial in ["f", "fi", "fil", "fil-", "fil-PH"] {
        app.set_sub_custom(partial.into());
        app.invoke_subtitle_options_changed();
        test.flush();
        assert_eq!(app.get_sub_language(), "custom");
    }
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Subtitle, "ind".into());
    languages.invoke_save();
    test.flush();
    assert_eq!(app.get_remux_inspector().custom_language, "fil-PH");
    assert!(app.get_remux_inspector().subtitle_warning.is_empty());
    for choice in ["eng", "custom"] {
        app.set_sub_language(choice.into());
        app.invoke_subtitle_options_changed();
        test.flush();
    }
    assert!(app.get_sub_custom().is_empty());
    assert!(app.get_remux_inspector().custom_language.is_empty());
    app.invoke_choose_subtitle(1);
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");
    app.invoke_choose_subtitle(2);
    test.flush();
    assert_eq!(app.get_sub_language(), "ind");
}

#[test]
fn rescan_locks_manual_language_but_applies_global_preferences_saved_mid_scan() {
    let dir = saved_defaults();
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut inspector = FakeInspector::default().with("/anime", &["Show 01"]);
    inspector.scan_gate = Some(gate.clone());
    inspector
        .manifests
        .lock()
        .unwrap()
        .get_mut("/anime")
        .unwrap()
        .subtitle_candidates
        .insert(
            ".".into(),
            vec!["Show 01.eng.ass".into(), "Show 01.ind.ass".into()],
        );
    let test = harness(inspector, LanguageFile(Some(dir.path().to_owned())));
    let app = &test.app;
    let scan = || {
        test.core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path: "/anime".into(),
            no_cache: false,
        })
    };
    gate.notify_one();
    test.rt.block_on(scan()).unwrap();
    test.publisher.flush();
    app.invoke_choose_subtitle(1);
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");

    let rescan = scan();
    test.rt
        .block_on(test.core.dispatch(Intent::Inspect {
            mode: PipelineMode::Remux,
            id: Some("Show 01".into()),
        }))
        .unwrap();
    test.publisher.flush();
    assert!(app.get_remux_head().selection_locked);
    // A picker opened just before the lock can still deliver its selection.
    app.set_sub_language("fra".into());
    app.invoke_subtitle_options_changed();
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    test.flush();
    languages.invoke_choose(LanguageField::Subtitle, "eng".into());
    languages.invoke_save();
    test.flush();
    gate.notify_one();
    test.rt.block_on(rescan).unwrap();
    test.publisher.flush();
    assert_eq!(app.get_sub_language(), "eng");
    assert!(app.get_remux_inspector().assigned);
    app.invoke_reset_subtitle();
    test.flush();
    let automatic = app.get_sub_ladder().row_data(1).unwrap();
    assert!(automatic.chosen && automatic.detail.contains("Show 01.eng.ass"));
}

#[test]
fn inspector_and_queue_show_the_selected_tracks_and_format_specific_fallbacks() {
    use mkv_core::domain::{AudioTrack, MkvTrack, TrackProperties};
    let dir = saved_defaults();
    let inspector = FakeInspector::default().with("/anime", &["Show 01", "Show 02", "Show 03"]);
    let sub = |id, codec: &str, language: Option<&str>| MkvTrack {
        id: Some(id),
        track_type: "subtitles".into(),
        codec: None,
        properties: TrackProperties {
            codec_id: Some(codec.into()),
            language: language.map(String::from),
            ..Default::default()
        },
    };
    let mut manifests = inspector.manifests.lock().unwrap();
    let items = &mut manifests.get_mut("/anime").unwrap().items;
    items[0].metadata = InspectionMetadata {
        video_tag: Some("1080p HEVC".into()),
        video_language: Some("en-GB".into()),
        audio_tracks: vec![AudioTrack {
            id: 1,
            pos: 1,
            audio_idx: 0,
            lang: "und-Latn".into(),
            commentary: false,
            visual_impaired: false,
            channels: 2,
            name: String::new(),
            codec: "A_AAC".into(),
        }],
        subtitle_tracks: vec![
            sub(2, "S_TEXT/UTF8", Some("eng")),
            sub(3, "S_TEXT/ASS", Some("ind")),
        ],
        ..Default::default()
    };
    items[1]
        .metadata
        .subtitle_tracks
        .push(sub(2, "S_TEXT/ASS", None));
    items[2].inspection_error = Some("Failed to probe video".into());
    drop(manifests);
    let test = harness(inspector, LanguageFile(Some(dir.path().to_owned())));
    let app = &test.app;
    for mode in [PipelineMode::Remux, PipelineMode::Extract] {
        test.rt
            .block_on(test.core.dispatch(Intent::ScanDirectory {
                mode,
                path: "/anime".into(),
                no_cache: false,
            }))
            .unwrap();
    }
    test.publisher.flush();
    assert!(app.get_remux_inspector().video.contains("en-GB"));
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Video, "jpn".into());
    languages.invoke_choose(LanguageField::Audio, "eng".into());
    languages.invoke_choose(LanguageField::Subtitle, "eng".into());
    languages.invoke_save();
    test.flush();
    let remux = app.get_remux_inspector();
    assert!(remux.video.contains("Japanese"));
    assert_eq!(
        remux.audio_warning,
        "English audio unavailable. Using Undetermined."
    );
    assert!(remux.subtitle_warning.is_empty());
    let extract = app.get_extract_inspector();
    assert!(extract.audio.contains("ASS") && extract.audio.contains("Indonesian"));
    let row = app.get_extract_rows().row_data(0).unwrap();
    assert_eq!(row.meta_tone, mkv_anime_batch_ui::RowTone::Warn);
    assert!(row.meta.contains("ASS · Indonesian"));
    assert!(row.meta.contains(extract.subtitle_warning.as_str()));
    assert_eq!(
        extract.subtitle_warning,
        "No English ASS/SSA subtitle. Using Indonesian."
    );
    app.set_mode(Mode::Extract);
    app.invoke_inspect("Show 02".into());
    test.flush();
    assert_eq!(
        app.get_extract_inspector().subtitle_warning,
        "No English ASS/SSA subtitle. Using Undetermined."
    );
    app.invoke_inspect("Show 03".into());
    test.flush();
    assert_eq!(app.get_extract_inspector().audio, "Inspection failed");
}

#[test]
fn committing_an_assets_directory_refreshes_the_subtitle_preview() {
    let dir = saved_defaults();
    let assets = dir.path().join("assets");
    let parent = assets.join("Show");
    let mirrored = parent.join("Season 1");
    std::fs::create_dir_all(&mirrored).unwrap();
    std::fs::write(parent.join("Show 01.eng.ass"), "[Script Info]").unwrap();
    std::fs::write(mirrored.join("Show 02.eng.ass"), "[Script Info]").unwrap();
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut inspector = FakeInspector::default().with("/anime", &["Show 01", "Show 02", "Show 03"]);
    inspector.missing_assets = Some(gate.clone());
    {
        let mut manifests = inspector.manifests.lock().unwrap();
        let manifest = manifests.get_mut("/anime").unwrap();
        for item in &mut manifest.items {
            item.release = "Show/Season 1".into();
        }
        // The saved English preference must beat this adjacent Japanese file.
        manifest.subtitle_candidates.insert(
            "Show/Season 1".into(),
            vec!["Show/Season 1/Show 02.jpn.ass".into()],
        );
    }
    let test = harness(inspector, LanguageFile(Some(dir.path().to_owned())));
    let app = &test.app;
    test.rt
        .block_on(test.core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path: "/anime".into(),
            no_cache: false,
        }))
        .unwrap();
    test.publisher.flush();
    app.show().unwrap();
    let commit = |path: &std::path::Path| {
        app.set_sheet_open(true);
        let mut form = app.get_remux_form();
        form.assets_dir = path.to_string_lossy().as_ref().into();
        app.set_remux_form(form);
        app.global::<Sheet>().set_dirty_key("assets_dir".into());
        press(app, &[Key::Escape]);
        assert!(!app.get_sheet_open());
    };
    let wait_for_preview = |source: &str| {
        test.rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while !test.core.state().await.unwrap().remux.rows[0]
                    .meta
                    .contains(source)
                {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("assets preview did not settle");
        });
        test.publisher.flush();
    };
    commit(&dir.path().join("missing"));
    app.invoke_inspect("Show 01".into());
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Subtitle, "eng".into());
    languages.invoke_save();
    test.flush();
    assert_eq!(app.get_sub_ladder().row_data(4).unwrap().tag, "Pending");
    gate.notify_one();
    wait_for_preview("No subs");
    assert_eq!(app.get_sub_ladder().row_data(4).unwrap().tag, "None");

    commit(&assets);
    wait_for_preview("Assets dir fallback");
    assert!(app.get_sub_ladder().row_data(4).unwrap().chosen);
    app.invoke_inspect("Show 02".into());
    test.flush();
    let mirrored = app.get_sub_ladder().row_data(4).unwrap();
    assert!(mirrored.chosen && mirrored.detail.contains("Season 1"));
    app.invoke_inspect("Show 03".into());
    test.flush();
    let missing = app.get_sub_ladder().row_data(4).unwrap();
    assert!(!missing.found);
    assert_eq!(missing.tag, "None");
}
