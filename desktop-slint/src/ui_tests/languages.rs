use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use slint::platform::PointerEventButton;
use slint::LogicalPosition;
use std::path::Path;

struct Launched {
    rt: tokio::runtime::Runtime,
    app: App,
    core: CoreHandle,
    publisher: SlintPublisher,
}

impl Launched {
    fn new(dir: &Path, inspector: FakeInspector) -> Self {
        let store = preferences::store(Some(dir.into()));
        let (rt, app, core, publisher) = harness_with(inspector, FakeLauncher::default(), store);
        publisher.push_state(&rt.block_on(core.state()).unwrap());
        publisher.flush();
        app.show().unwrap();
        Self {
            rt,
            app,
            core,
            publisher,
        }
    }

    fn press(&self, keys: &[Key]) {
        press(&self.app, keys);
        self.flush();
    }

    fn flush(&self) {
        self.rt.block_on(async {
            for _ in 0..200 {
                let state = self.core.state().await.unwrap();
                if !state.languages.pending {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        self.publisher.flush();
    }

    fn flush_once(&self) {
        self.rt.block_on(self.core.state()).unwrap();
        self.publisher.flush();
    }

    fn ui(&self) -> Languages<'_> {
        self.app.global()
    }

    /// Opens the dialog, replaces its draft choices, and saves.
    fn save(&self, codes: [&str; 3]) {
        self.ui().invoke_open_dialog();
        self.choose(codes);
        self.ui().invoke_commit();
        self.flush();
    }

    fn open(&self) {
        self.ui().invoke_open_dialog();
    }

    fn commit(&self) {
        self.ui().invoke_commit();
        self.flush();
    }

    /// Edits the open dialog's choices without saving them.
    fn choose(&self, codes: [&str; 3]) {
        let ui = self.app.global::<Languages>();
        for (i, code) in codes.into_iter().enumerate() {
            ui.invoke_choose_code(i as i32, code.into());
        }
    }

    fn codes(&self) -> Vec<String> {
        let codes = self.app.global::<Languages>().get_codes();
        codes.iter().map(String::from).collect()
    }

    /// The saved choices, as the Settings row shows them.
    fn summary(&self) -> String {
        self.app.global::<Languages>().get_summary().into()
    }
}

fn launch(dir: &Path) -> Launched {
    Launched::new(dir, FakeInspector::default())
}

const DEFAULTS: &str = "Video Keep original  ·  Audio Automatic  ·  Subtitles Automatic";
const CHOSEN: &str = "Video Japanese  ·  Audio English  ·  Subtitles Finnish";

#[test]
fn setup_opens_once_and_remembers_the_choices_or_the_defaults() {
    i_slint_backend_testing::init_no_event_loop();
    // Focus starts on Use defaults, followed by Save preferences and ×.
    for (keys, expected) in [
        (&[Key::Return][..], DEFAULTS),
        (&[Key::Tab, Key::Return], CHOSEN),
        (&[Key::Tab, Key::Tab, Key::Return], DEFAULTS),
        (&[Key::Escape], DEFAULTS),
    ] {
        let dir = tempfile::tempdir().unwrap();
        // Leaving the window open or closing it saves nothing.
        assert!(launch(dir.path()).app.global::<Languages>().get_open());
        let first = launch(dir.path());
        assert!(first.app.global::<Languages>().get_open());
        first.choose(["jpn", "eng", "fin"]);
        // A snapshot published meanwhile must not undo the unsaved choices.
        first.flush();
        assert_eq!(first.codes(), ["jpn", "eng", "fin"]);
        first.press(keys);
        assert!(!first.app.global::<Languages>().get_open());

        let next = launch(dir.path());
        assert!(!next.app.global::<Languages>().get_open());
        assert_eq!(next.summary(), expected, "{keys:?}");
    }
}

#[test]
fn settings_dialog_searches_stages_and_shares_choices_across_modes() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    launch(dir.path()).press(&[Key::Escape]);
    let test = launch(dir.path());
    let languages = test.app.global::<Languages>();

    // Done has the focus when the sheet opens. The next button is Edit.
    test.app.set_sheet_open(true);
    test.press(&[Key::Tab, Key::Return]);
    assert!(languages.get_open());
    // From Cancel, tab past Save, × and Video to the Audio picker.
    test.press(&[Key::Tab, Key::Tab, Key::Tab, Key::Tab, Key::Return]);
    for key in ["f", "r", "e"] {
        let text = slint::SharedString::from(key);
        test.app
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        test.app
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
    test.press(&[Key::Return]);
    assert_eq!(test.codes(), ["", "fra", ""]);
    // Escape closes the picker, then the dialog, then the sheet.
    test.press(&[Key::Return, Key::Escape]);
    assert!(languages.get_open());
    test.press(&[Key::Escape]);
    assert!(!languages.get_open() && test.app.get_sheet_open());
    assert_eq!(test.summary(), DEFAULTS);
    test.press(&[Key::Escape]);
    assert!(!test.app.get_sheet_open());

    languages.invoke_open_dialog();
    test.choose(["jpn", "eng", "fin"]);
    languages.invoke_commit();
    test.flush();
    test.app.set_mode(Mode::Extract);
    test.app.set_sheet_open(true);
    test.press(&[Key::Tab, Key::Return]);
    assert_eq!(test.codes(), ["jpn", "eng", "fin"]);
    languages.invoke_restore_defaults();
    languages.invoke_commit();
    test.flush();
    assert_eq!(test.summary(), DEFAULTS);
}

#[test]
fn picker_commits_only_a_click_completed_on_the_pressed_row() {
    let left = PointerEventButton::Left;
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let test = launch(dir.path());
    let field = ElementQuery::from_root(&test.app)
        .match_accessible_role(AccessibleRole::Combobox)
        .match_accessible_label("Audio language")
        .find_first()
        .unwrap();
    let rows = || {
        ElementQuery::from_root(&test.app)
            .match_accessible_role(AccessibleRole::ListItem)
            .find_all()
    };

    for scroll in [0., -300.] {
        test.choose(["", "", ""]);
        field.mock_single_click(left);
        let first = rows()[0].accessible_label();
        rows()[0].scroll(0., scroll);
        mock_elapsed_time(Duration::from_secs(1));
        let shown = rows();
        assert_eq!(shown[0].accessible_label() == first, scroll == 0.);
        // The first row is highlighted until the list is scrolled.
        let pressed = &shown[if scroll == 0. { 0 } else { 2 }];
        let other = &shown[3];

        // Positions in the popup are relative to it. It opens right below the field.
        let popup = field.absolute_position();
        let row = other.absolute_position();
        let y = popup.y + field.size().height + row.y + other.size().height / 2.;
        let over_other = LogicalPosition::new(popup.x + row.x + 20., y);
        let outside = LogicalPosition::new(popup.x - 40., y - other.size().height);
        for target in [over_other, outside] {
            pressed.mock_drag(target, left);
            assert_eq!(test.codes(), ["", "", ""]);
            assert!(!rows().is_empty(), "the picker closed");
            // The first row stays highlighted.
            assert_eq!(shown[0].accessible_item_selected(), Some(scroll == 0.));
        }

        // The same point does commit when the press began on that row.
        let label = other.accessible_label().unwrap();
        other.mock_drag(over_other, left);
        let code = &test.codes()[1];
        assert!(label.ends_with(&format!("({code})")), "{label}: {code}");
        assert!(rows().is_empty(), "the picker stayed open");
    }

    // The first row is already highlighted when the picker opens.
    field.mock_single_click(left);
    rows()[0].mock_single_click(left);
    assert_eq!(test.codes(), ["", "", ""]);
    assert!(rows().is_empty(), "the picker stayed open");
}

#[test]
fn unreadable_preferences_warn_until_dismissed_or_replaced() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("languages");
    let corrupt = "video=original\naudio=bad-code\nsubtitle=auto\n";
    std::fs::write(&file, corrupt).unwrap();
    let test = launch(dir.path());
    let languages = test.app.global::<Languages>();
    assert!(!languages.get_open());
    assert_eq!(test.summary(), DEFAULTS);
    assert!(languages.get_warning().contains("could not be read"));
    languages.invoke_open_dialog();
    languages.invoke_cancel();
    languages.invoke_dismiss();
    test.flush();
    assert_eq!(languages.get_warning(), "");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), corrupt);

    languages.invoke_open_dialog();
    languages.invoke_commit();
    test.flush();
    assert_eq!(
        launch(dir.path()).app.global::<Languages>().get_warning(),
        ""
    );
}

#[test]
fn failed_save_applies_for_the_session_and_keeps_the_previous_file() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let test = launch(dir.path());
    test.press(&[Key::Escape]);
    // A folder in the way of the temporary file makes the save fail.
    let temp = format!("languages.{}.tmp", std::process::id());
    std::fs::create_dir(dir.path().join(temp)).unwrap();
    let languages = test.app.global::<Languages>();
    languages.invoke_open_dialog();
    test.choose(["jpn", "eng", "fin"]);
    languages.invoke_commit();
    test.flush();
    assert_eq!(test.summary(), CHOSEN);
    assert!(languages.get_warning().contains("for this session only"));
    assert_eq!(launch(dir.path()).summary(), DEFAULTS);

    // Saving back the unchanged saved choices adopts without writing through the blocked path.
    test.save(["", "", ""]);
    assert!(!languages.get_open());
    assert_eq!(languages.get_warning(), "");
    assert_eq!(test.summary(), DEFAULTS);
}

#[test]
fn inspector_retags_files_keeps_custom_input_and_reverts_edits_while_scanning() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let inspector = FakeInspector::default().with("/anime", &["Show 01"]);
    let candidates = vec!["Show 01.eng.ass".into(), "Show 01.ass".into()];
    let mut manifests = inspector.manifests.lock().unwrap();
    let manifest = manifests.get_mut("/anime").unwrap();
    manifest.subtitle_candidates.insert(".".into(), candidates);
    drop(manifests);
    let test = Launched::new(dir.path(), inspector);
    test.press(&[Key::Escape]);
    let scan = Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path: "/anime".into(),
        no_cache: false,
    };
    test.rt.block_on(test.core.dispatch(scan)).unwrap();
    test.publisher.flush();
    let app = &test.app;
    let retag = |language: &str, custom: &str| {
        app.set_sub_language(language.into());
        app.set_sub_custom(custom.into());
        app.invoke_subtitle_options_changed();
        test.flush();
    };

    test.app
        .window()
        .set_size(slint::LogicalSize::new(920.0, 1000.0));
    let tag_field = || {
        mock_elapsed_time(Duration::from_millis(16));
        ElementQuery::from_root(app)
            .match_accessible_role(AccessibleRole::TextInput)
            .match_accessible_label("Language tag")
            .find_first()
            .unwrap()
    };

    app.invoke_choose_subtitle(1);
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");
    assert_eq!(app.get_remux_inspector().custom_language_fallback, "");

    // Switching to Custom with a blank tag shows the filename fallback and exposes it as the
    // field's accessible description without a second accessible text node.
    retag("custom", "");
    let fallback = "Remux will use English (eng).";
    assert_eq!(app.get_remux_inspector().custom_language_fallback, fallback);
    let field = tag_field();
    assert_eq!(field.accessible_label().as_deref(), Some("Language tag"));
    assert_eq!(field.accessible_description().as_deref(), Some(fallback));
    assert!(ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Text)
        .match_accessible_label(fallback)
        .find_first()
        .is_none());

    retag("custom", "pt-BR");
    assert_eq!(app.get_remux_inspector().custom_language_fallback, "");
    assert_eq!(
        tag_field()
            .accessible_description()
            .as_deref()
            .unwrap_or(""),
        ""
    );
    for blank in ["", "   "] {
        retag("custom", blank);
        assert_eq!(app.get_remux_inspector().custom_language_fallback, fallback);
        assert_eq!(
            tag_field().accessible_description().as_deref(),
            Some(fallback)
        );
    }

    app.invoke_choose_subtitle(2);
    test.flush();
    assert_eq!(app.get_sub_language(), "und");
    assert_eq!(app.get_remux_inspector().custom_language_fallback, "");
    retag("hin", "");
    assert_eq!(app.get_remux_inspector().language, "hin");
    // "fil" alone is a listed language, but the user is still typing and the caption stays hidden.
    retag("custom", "");
    assert_eq!(
        app.get_remux_inspector().custom_language_fallback,
        "Remux will use Undetermined (und)."
    );
    tag_field().mock_single_click(PointerEventButton::Left);
    test.flush();
    assert_eq!(
        app.get_remux_inspector().custom_language_fallback,
        "Remux will use Undetermined (und)."
    );
    let type_text = |text: &str| {
        for ch in text.chars() {
            let key = slint::SharedString::from(ch.to_string());
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key });
            test.flush();
        }
    };
    for (chunk, partial) in [("fil", "fil"), ("-", "fil-"), ("PH", "fil-PH")] {
        type_text(chunk);
        assert_eq!(app.get_sub_language(), "custom");
        assert_eq!(app.get_sub_custom(), partial);
        assert_eq!(app.get_remux_inspector().custom_language_fallback, "");
    }
    assert_eq!(app.get_remux_inspector().custom_language, "fil-PH");
    test.press(&[Key::Backspace; 6]);
    assert_eq!(app.get_sub_custom(), "");
    assert_eq!(
        app.get_remux_inspector().custom_language_fallback,
        "Remux will use Undetermined (und)."
    );
    retag("eng", "fil-PH");
    assert_eq!(app.get_sub_custom(), "");
    assert_eq!(app.get_remux_inspector().custom_language_fallback, "");

    let mut head = app.get_remux_head();
    head.selection_locked = true;
    app.set_remux_head(head);
    retag("fra", "");
    assert_eq!(app.get_sub_language(), "eng");

    let mut head = app.get_remux_head();
    head.selection_locked = false;
    app.set_remux_head(head);
    retag("custom", "");
    assert_eq!(
        app.get_remux_inspector().custom_language_fallback,
        "Remux will use Undetermined (und)."
    );
    app.invoke_reset_subtitle();
    test.flush();
    assert!(!app.get_remux_inspector().assigned);
    assert_eq!(app.get_remux_inspector().custom_language_fallback, "");
}

#[test]
fn inspector_switches_custom_language_when_finished() {
    let left = PointerEventButton::Left;
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let inspector = FakeInspector::default().with("/anime", &["Show 01"]);
    inspector
        .manifests
        .lock()
        .unwrap()
        .get_mut("/anime")
        .unwrap()
        .subtitle_candidates
        .insert(".".into(), vec!["Show 01.ass".into()]);
    let test = Launched::new(dir.path(), inspector);
    test.press(&[Key::Escape]);
    test.rt
        .block_on(test.core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path: "/anime".into(),
            no_cache: false,
        }))
        .unwrap();
    test.publisher.flush();
    let app = &test.app;
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1000.0));
    app.invoke_choose_subtitle(1);
    test.flush();

    let find = |role, label| {
        mock_elapsed_time(Duration::from_millis(16));
        ElementQuery::from_root(app)
            .match_accessible_role(role)
            .match_accessible_label(label)
            .find_first()
            .unwrap()
    };
    let send_text = |text: &str| {
        for ch in text.chars() {
            let key = slint::SharedString::from(ch.to_string());
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key });
        }
    };
    let type_text = |text: &str| {
        for ch in text.chars() {
            send_text(&ch.to_string());
            test.flush();
        }
    };
    let enter_custom = || {
        app.set_sub_language("custom".into());
        app.set_sub_custom(Default::default());
        app.invoke_subtitle_options_changed();
        test.flush();
        find(AccessibleRole::TextInput, "Language tag").mock_single_click(left);
        mock_elapsed_time(Duration::from_millis(16));
    };

    // eng + Return shows English, clears the tag, and moves focus to the Language picker.
    app.set_sub_title("Keep".into());
    app.set_sub_offset("150".into());
    app.invoke_subtitle_options_changed();
    test.flush();
    enter_custom();
    type_text("eng");
    assert_eq!(app.get_sub_language(), "custom");
    test.press(&[Key::Return]);
    mock_elapsed_time(Duration::from_millis(16));
    assert_eq!(app.get_sub_language(), "eng");
    assert_eq!(app.get_sub_custom(), "");
    assert_eq!(app.get_sub_title(), "Keep");
    assert_eq!(app.get_sub_offset(), "150");
    let picker = find(AccessibleRole::Combobox, "Language");
    assert_eq!(picker.accessible_value().as_deref(), Some("English (eng)"));
    // Return on the focused Language picker opens its popup; Escape closes it again.
    test.press(&[Key::Return]);
    assert_eq!(picker.accessible_expanded(), Some(true));
    test.press(&[Key::Escape]);
    assert_eq!(picker.accessible_expanded(), Some(false));

    // fil-PH survives every keystroke and stays under Custom with focus in the field after Return.
    enter_custom();
    let mut partial = String::new();
    for ch in "fil-PH".chars() {
        partial.push(ch);
        type_text(&ch.to_string());
        assert_eq!(app.get_sub_language(), "custom");
        assert_eq!(app.get_sub_custom(), partial);
    }
    test.press(&[Key::Return]);
    mock_elapsed_time(Duration::from_millis(16));
    assert_eq!(app.get_sub_language(), "custom");
    assert_eq!(app.get_sub_custom(), "fil-PH");
    test.press(&[Key::Backspace]);
    assert_eq!(app.get_sub_custom(), "fil-P");

    // en + Tab shows English, and the next typing goes into Track title.
    app.set_sub_title(Default::default());
    app.invoke_subtitle_options_changed();
    test.flush();
    enter_custom();
    type_text("en");
    test.press(&[Key::Tab]);
    mock_elapsed_time(Duration::from_millis(16));
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");
    assert_eq!(app.get_sub_custom(), "");
    type_text("Signs");
    assert_eq!(app.get_sub_title(), "Signs");

    // Clicking Track title with eng typed shows English, and the next typing goes into Track title.
    app.set_sub_title(Default::default());
    app.invoke_subtitle_options_changed();
    test.flush();
    enter_custom();
    type_text("eng");
    find(AccessibleRole::TextInput, "Track title").mock_single_click(left);
    mock_elapsed_time(Duration::from_millis(16));
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");
    assert_eq!(app.get_sub_custom(), "");
    type_text("Dialogue");
    assert_eq!(app.get_sub_title(), "Dialogue");

    // Clicking the Language picker with eng typed shows English.
    enter_custom();
    type_text("eng");
    let picker = find(AccessibleRole::Combobox, "Language");
    picker.mock_single_click(left);
    mock_elapsed_time(Duration::from_millis(16));
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");
    assert_eq!(app.get_sub_custom(), "");
    assert_eq!(picker.accessible_value().as_deref(), Some("English (eng)"));
    test.press(&[Key::Escape]);

    // Window losing and regaining focus leaves Custom in place so -PH can still be added.
    enter_custom();
    type_text("fil");
    app.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(false));
    mock_elapsed_time(Duration::from_millis(16));
    app.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    mock_elapsed_time(Duration::from_millis(16));
    test.flush();
    assert_eq!(app.get_sub_language(), "custom");
    assert_eq!(app.get_sub_custom(), "fil");
    type_text("-PH");
    assert_eq!(app.get_sub_language(), "custom");
    assert_eq!(app.get_sub_custom(), "fil-PH");

    // Without Desktop Core updates between keystrokes, eng + Return switches immediately and
    // eng-GB + Return stays under Custom.
    enter_custom();
    send_text("eng");
    press(app, &[Key::Return]);
    assert_eq!(app.get_sub_language(), "eng");
    assert_eq!(app.get_sub_custom(), "");
    test.flush();
    assert_eq!(app.get_sub_language(), "eng");
    assert_eq!(app.get_remux_inspector().language, "eng");

    enter_custom();
    send_text("eng-GB");
    press(app, &[Key::Return]);
    assert_eq!(app.get_sub_language(), "custom");
    assert_eq!(app.get_sub_custom(), "eng-GB");
    test.flush();
    assert_eq!(app.get_sub_language(), "custom");
    assert_eq!(app.get_sub_custom(), "eng-GB");
    assert_eq!(app.get_remux_inspector().custom_language, "eng-GB");

    // Pasting fil from the right-click menu while Track title has the focus stays under Custom, and
    // the next typing goes into Language tag.
    app.set_sub_title("fil".into());
    app.set_sub_language("custom".into());
    app.set_sub_custom(Default::default());
    app.invoke_subtitle_options_changed();
    test.flush();
    find(AccessibleRole::TextInput, "Track title").mock_single_click(left);
    let control = slint::SharedString::from(Key::Control);
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: control.clone(),
    });
    send_text("ac");
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: control });
    find(AccessibleRole::TextInput, "Language tag").mock_single_click(PointerEventButton::Right);
    mock_elapsed_time(Duration::from_millis(16));
    // Undo, Redo, separator, Cut, Copy, Paste.
    ElementQuery::from_root(app)
        .match_inherits("MenuItem")
        .find_all()[5]
        .mock_single_click(left);
    mock_elapsed_time(Duration::from_millis(16));
    test.flush();
    assert_eq!(app.get_sub_language(), "custom");
    assert_eq!(app.get_sub_custom(), "fil");
    type_text("-PH");
    assert_eq!(app.get_sub_language(), "custom");
    assert_eq!(app.get_sub_custom(), "fil-PH");
    assert_eq!(app.get_sub_title(), "fil");
}

#[test]
fn two_instances_merge_independently_and_adopt_on_unedited_save() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    // Seed saved defaults via setup dismissal.
    launch(dir.path()).press(&[Key::Escape]);

    let a = launch(dir.path());
    let b = launch(dir.path());
    assert!(!a.ui().get_open());
    assert!(!b.ui().get_open());

    // A saves English audio.
    a.save(["", "eng", ""]);
    assert!(!a.ui().get_open());
    assert_eq!(
        a.summary(),
        "Video Keep original  ·  Audio English  ·  Subtitles Automatic"
    );

    // B saves Finnish subtitles without editing audio -> B and relaunch get both.
    b.save(["", "", "fin"]);
    assert!(!b.ui().get_open());
    let both = "Video Keep original  ·  Audio English  ·  Subtitles Finnish";
    assert_eq!(b.summary(), both);
    assert_eq!(launch(dir.path()).summary(), both);

    // A remains unchanged until an unedited Save adopts both.
    assert_eq!(
        a.summary(),
        "Video Keep original  ·  Audio English  ·  Subtitles Automatic"
    );
    a.open();
    a.commit();
    assert_eq!(a.summary(), both);
}

#[test]
fn conflict_dialog_resolves_edits_restore_defaults_and_cancellation() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    launch(dir.path()).press(&[Key::Escape]);

    let a = launch(dir.path());
    let b = launch(dir.path());
    let ui_b = b.ui();
    let tick = || mock_elapsed_time(Duration::from_millis(16));
    let radio = |field: &str, label: &str| {
        ElementQuery::from_root(&b.app)
            .match_accessible_role(AccessibleRole::RadioGroup)
            .match_accessible_label(format!("Resolve {field}"))
            .find_first()
            .unwrap()
            .query_descendants()
            .match_accessible_role(AccessibleRole::RadioButton)
            .match_accessible_label(label)
            .find_first()
            .unwrap()
    };
    let checked = |label: &str| radio("Audio language", label).accessible_checked();

    // Matching edits accept silently.
    a.save(["", "eng", ""]);
    b.save(["", "eng", ""]);
    assert!(!ui_b.get_open());
    assert_eq!(
        b.summary(),
        "Video Keep original  ·  Audio English  ·  Subtitles Automatic"
    );

    // Edit-and-revert and Restore defaults before conflict: only the final value matters.
    a.save(["", "jpn", ""]);
    b.open();
    b.choose(["", "fra", ""]);
    b.choose(["", "eng", ""]); // reverted back to baseline (eng)
    b.commit();
    assert!(!ui_b.get_open());
    assert_eq!(
        b.summary(),
        "Video Keep original  ·  Audio Japanese  ·  Subtitles Automatic"
    );

    // Mixed draft: conflict on audio + independent edit on subtitle.
    a.save(["", "deu", ""]);
    b.open();
    b.choose(["", "fra", "fin"]);
    b.commit();
    assert!(ui_b.get_open(), "conflict must keep dialog open");
    assert!(ui_b.get_has_conflicts());
    assert!(
        !ui_b.get_can_save(),
        "Save disabled until conflict resolved"
    );
    assert_eq!(b.codes(), ["", "fra", "fin"], "independent edit preserved");
    assert_eq!(
        launch(dir.path()).summary(),
        "Video Keep original  ·  Audio German  ·  Subtitles Automatic",
        "no partial save on disk"
    );

    // A real radio click resolves the field; editing the picker clears the selection visibly and
    // disables Save, and picking the same action again still records the resolution.
    tick();
    radio("Audio language", "Keep mine").mock_single_click(PointerEventButton::Left);
    tick();
    assert!(ui_b.get_can_save());
    ui_b.invoke_choose_code(1, "spa".into());
    tick();
    assert!(!ui_b.get_can_save());
    assert_eq!(checked("Keep mine"), Some(false));
    radio("Audio language", "Keep mine").mock_single_click(PointerEventButton::Left);
    tick();
    assert!(ui_b.get_can_save());
    assert_eq!(checked("Keep mine"), Some(true));

    // Choosing the displayed saved value accepts it and enables Save.
    ui_b.invoke_choose_code(1, "deu".into());
    assert!(ui_b.get_can_save());

    // Returning to baseline via Restore defaults requires a fresh decision.
    ui_b.invoke_restore_defaults();
    assert_eq!(b.codes(), ["", "", ""]);
    assert!(!ui_b.get_can_save());

    // Cancel discards draft and leaves session and disk untouched.
    b.press(&[Key::Escape]);
    assert!(!ui_b.get_open());
    assert_eq!(
        b.summary(),
        "Video Keep original  ·  Audio Japanese  ·  Subtitles Automatic"
    );

    // Reopen, trigger conflict, return to baseline via picker and Keep mine to restore baseline.
    b.open();
    b.choose(["", "fra", "fin"]);
    b.commit();
    tick();
    assert!(ui_b.get_open());
    ui_b.invoke_choose_code(1, "jpn".into()); // return to baseline (jpn)
    assert!(!ui_b.get_can_save());
    radio("Audio language", "Keep mine").mock_single_click(PointerEventButton::Left);
    tick();
    assert!(ui_b.get_can_save());

    // Further change on disk before confirmation must ask again on Keep mine.
    a.save(["", "por", ""]);

    b.commit();
    assert!(ui_b.get_open(), "recheck must ask again after disk changed");
    assert!(!ui_b.get_can_save());
    assert_eq!(ui_b.get_conflicts().row_data(1).unwrap().saved_code, "por");
    tick();
    assert_eq!(checked("Keep mine"), Some(false));

    // Now Keep mine against por restores baseline jpn and saves independent edit fin.
    ui_b.invoke_choose_resolution(1, ConflictChoice::KeepMine);
    b.commit();
    assert!(!ui_b.get_open());
    let restored = "Video Keep original  ·  Audio Japanese  ·  Subtitles Finnish";
    assert_eq!(b.summary(), restored);
    assert_eq!(launch(dir.path()).summary(), restored);

    // Exercise Use saved in the dialog: drops the local edit and takes the latest saved even if
    // another instance changes it again before confirmation.
    let c = launch(dir.path());
    c.save(["", "eng", "fin"]);

    b.open();
    b.choose(["jpn", "fra", "fin"]);
    b.commit();
    assert!(ui_b.get_open());
    ui_b.invoke_choose_resolution(1, ConflictChoice::UseSaved);
    assert!(ui_b.get_can_save());

    // Another instance updates audio again to deu before confirmation; Use saved accepts deu.
    c.save(["", "deu", "fin"]);

    b.commit();
    assert!(!ui_b.get_open());
    let used_saved = "Video Japanese  ·  Audio German  ·  Subtitles Finnish";
    assert_eq!(b.summary(), used_saved);
    assert_eq!(launch(dir.path()).summary(), used_saved);

    // Three conflicts plus the long warning stay within the minimum window, with the scrolled
    // fields and footer reachable by keyboard and pointer.
    std::fs::write(dir.path().join("languages"), "broken\n").unwrap();
    b.save(["zza", "ast", "nno"]);
    assert!(b.ui().get_warning().contains("corrupt"));
    let d = launch(dir.path());
    d.save(["nds", "him", "rup"]);
    b.app
        .window()
        .set_size(slint::LogicalSize::new(760.0, 480.0));
    b.open();
    b.commit();
    tick();
    assert!(b.ui().get_open() && b.ui().get_has_conflicts());

    let find = |role: AccessibleRole, label: &str| {
        ElementQuery::from_root(&b.app)
            .match_accessible_role(role)
            .match_accessible_label(label)
            .find_first()
            .unwrap()
    };
    let pane = find(AccessibleRole::Groupbox, "Language Preferences");
    let warning = ElementHandle::find_by_accessible_label(&b.app, &b.ui().get_warning())
        .next()
        .unwrap();
    let top = pane.absolute_position();
    assert!(
        top.y >= warning.absolute_position().y + warning.size().height
            && top.y + pane.size().height <= b.app.window().size().height as f32
    );

    find(AccessibleRole::Combobox, "Audio language").scroll(0., -400.);
    tick();
    let keep = radio("Subtitle language", "Keep mine");
    keep.mock_single_click(PointerEventButton::Left);
    tick();
    assert_eq!(keep.accessible_checked(), Some(true));
    find(AccessibleRole::Button, "Cancel").mock_single_click(PointerEventButton::Left);
    tick();
    assert!(!b.ui().get_open());
}

#[test]
fn setup_dismissal_adopts_saved_and_updates_dismiss_label_on_conflict() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let a = launch(dir.path());
    let b = launch(dir.path());
    let c = launch(dir.path());

    // A saves English audio from first-launch setup.
    a.save(["", "eng", ""]);
    assert!(!a.ui().get_open());

    // B dismisses setup with Escape (discarding staged edit) -> adopts A's save, no false conflict later.
    b.choose(["", "fra", ""]);
    b.press(&[Key::Escape]);
    assert!(!b.ui().get_open());
    let expected = "Video Keep original  ·  Audio English  ·  Subtitles Automatic";
    assert_eq!(b.summary(), expected);
    b.open();
    b.commit();
    assert!(!b.ui().get_open());
    assert_eq!(b.summary(), expected);

    // C stages conflicting audio in setup and saves -> conflict reveals saved choices and relabels dismissal.
    let ui_c = c.ui();
    assert!(!ui_c.get_has_conflicts());
    c.choose(["", "jpn", ""]);
    ui_c.invoke_commit();
    c.flush();
    assert!(ui_c.get_open());
    assert!(ui_c.get_has_conflicts());
    assert!(ElementQuery::from_root(&c.app)
        .match_accessible_role(AccessibleRole::Button)
        .match_accessible_label("Use saved preferences")
        .find_first()
        .is_some());
    ui_c.invoke_cancel();
    c.flush();
    assert!(!ui_c.get_open());
    assert_eq!(c.summary(), expected);

    // Setup dismissal encountering corruption exits setup with defaults and warning, leaving file intact.
    let corrupt_dir = tempfile::tempdir().unwrap();
    let d = launch(corrupt_dir.path());
    let corrupt = "broken\n";
    std::fs::write(corrupt_dir.path().join("languages"), corrupt).unwrap();
    d.press(&[Key::Escape]);
    assert!(!d.ui().get_open());
    assert_eq!(d.summary(), DEFAULTS);
    assert!(d.ui().get_warning().contains("corrupt"));
    assert_eq!(
        std::fs::read_to_string(corrupt_dir.path().join("languages")).unwrap(),
        corrupt
    );
}

#[test]
fn pending_save_locks_dialog_and_timeout_recovers_on_retry() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    launch(dir.path()).press(&[Key::Escape]);

    let test = launch(dir.path());
    let ui = test.ui();
    ui.invoke_open_dialog();
    test.choose(["jpn", "eng", "fin"]);

    // Hold languages.lock externally so the save stays pending and then times out after 500 ms.
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.path().join("languages.lock"))
        .unwrap();
    lock_file.try_lock().unwrap();

    ui.invoke_commit();
    // Dialog locks synchronously on submit before any Desktop Core snapshot arrives.
    assert!(ui.get_pending());
    assert!(ui.get_open());
    ui.invoke_cancel();
    assert!(ui.get_open());
    test.flush_once();
    assert!(ui.get_pending());
    assert!(ui.get_open());
    // Editing, repeat Save, and Escape are ignored while pending.
    ui.invoke_choose_code(1, "fra".into());
    assert_eq!(test.codes(), ["jpn", "eng", "fin"]);
    press(&test.app, &[Key::Escape]);
    assert!(ui.get_open());

    // Wait for 500 ms timeout settlement.
    test.flush();
    assert!(!ui.get_pending());
    assert!(!ui.get_open());
    assert_eq!(test.summary(), CHOSEN);
    assert!(ui.get_warning().contains("for this session only"));
    assert_eq!(launch(dir.path()).summary(), DEFAULTS);

    // Release the lock and retry -> persists cleanly and clears warning.
    lock_file.unlock().unwrap();
    drop(lock_file);
    ui.invoke_open_dialog();
    ui.invoke_commit();
    test.flush();
    assert_eq!(ui.get_warning(), "");
    assert_eq!(launch(dir.path()).summary(), CHOSEN);
}
