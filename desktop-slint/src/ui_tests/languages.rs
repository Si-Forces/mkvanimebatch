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
        self.rt.block_on(self.core.state()).unwrap();
        self.publisher.flush();
    }

    /// Edits the open dialog's choices without saving them.
    fn choose(&self, codes: [&str; 3]) {
        let codes = codes.map(slint::SharedString::from);
        self.app.global::<Languages>().set_codes(codes.into());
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
