//! Maps published Library and Episode Inspector views into Slint structs and subtitle form fields.

use crate::queue::{tone, CRUMB_SEPARATOR};
use mkv_anime_batch_ui::{App, Inspector, LibraryItem, Mode, Rung};
use mkv_desktop_core::inspector::InspectorView;
use mkv_desktop_core::presentation::LibraryEntry;
use slint::SharedString;

pub(crate) const CHOOSE_FILE: &str = "Choose a file…";

pub(crate) const LANGUAGES: [(&str, &str); 4] = [
    ("ind", "Indonesian (ind)"),
    ("eng", "English (eng)"),
    ("jpn", "Japanese (jpn)"),
    ("custom", "Custom tag…"),
];

pub(crate) const SUBTITLE_FILTER: (&str, [&str; 5]) =
    ("Subtitle Files", ["ass", "ssa", "srt", "vtt", "sub"]);

fn default_out(mode: Mode) -> &'static str {
    match mode {
        Mode::Remux => "Output folder next to the input",
        Mode::Extract => "Same folder as the input",
    }
}

fn to_int(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

pub(crate) fn map_library(library: &[LibraryEntry]) -> Vec<LibraryItem> {
    library
        .iter()
        .map(|entry| LibraryItem {
            release: entry.release.as_deref().unwrap_or_default().into(),
            root: entry.release.is_none(),
            label: entry.label.as_str().into(),
            count: to_int(entry.count),
        })
        .collect()
}

pub(crate) fn map_inspector(view: Option<&InspectorView>, mode: Mode) -> Inspector {
    let Some(view) = view else {
        return Inspector::default();
    };
    let out_path = match &view.out_crumbs {
        Some(out) => out.join(CRUMB_SEPARATOR),
        None => default_out(mode).to_string(),
    };
    let assignment = view.assignment.as_ref();
    let asset_path =
        assignment.map_or_else(String::new, |a| a.asset_path.to_string_lossy().into_owned());
    Inspector {
        shown: true,
        id: view.id.as_str().into(),
        number: view.number.as_str().into(),
        title: view.title.as_str().into(),
        path: view.crumbs.join(CRUMB_SEPARATOR).into(),
        error: view.error.as_deref().unwrap_or_default().into(),
        pill_label: view.pill.label.as_str().into(),
        pill_tone: tone(view.pill.tone),
        video: view.video.as_str().into(),
        audio_label: view.audio_label.into(),
        audio: view.audio.as_str().into(),
        out_path: out_path.into(),
        fonts_head: view.fonts_head.to_uppercase().into(),
        fonts: view.fonts.as_str().into(),
        subtitles: mode == Mode::Remux,
        assigned: assignment.is_some(),
        choice: view
            .options
            .iter()
            .position(|c| c.value == asset_path)
            .map_or(-1, to_int),
        language: LANGUAGES
            .iter()
            .position(|(value, _)| *value == view.language_choice)
            .map_or(-1, to_int),
        asset_path: asset_path.into(),
        custom_language: view.custom_language.as_str().into(),
        track_title: assignment
            .and_then(|a| a.title.as_deref())
            .unwrap_or_default()
            .into(),
        offset: assignment
            .and_then(|a| a.offset_ms)
            .map_or_else(String::new, |ms| ms.to_string())
            .into(),
    }
}

pub(crate) struct Subtitles {
    pub(crate) ladder: Vec<Rung>,
    pub(crate) options: Vec<SharedString>,
    pub(crate) values: Vec<SharedString>,
}

pub(crate) fn map_subtitles(view: &InspectorView) -> Subtitles {
    let ladder = view
        .ladder
        .iter()
        .enumerate()
        .map(|(at, rung)| Rung {
            num: (at + 1).to_string().into(),
            label: rung.label.into(),
            detail: rung.detail.as_str().into(),
            tag: rung.tag.into(),
            found: rung.found,
            chosen: rung.chosen,
        })
        .collect();
    let options = view
        .options
        .iter()
        .map(|c| c.label.as_str())
        .chain([CHOOSE_FILE])
        .map(SharedString::from)
        .collect();
    let values = view
        .options
        .iter()
        .map(|c| SharedString::from(c.value.as_str()))
        .collect();
    Subtitles {
        ladder,
        options,
        values,
    }
}

pub(crate) fn write_form(app: &App, insp: &Inspector) {
    app.set_sub_choice(insp.choice);
    app.set_sub_language(insp.language);
    app.set_sub_custom(insp.custom_language.clone());
    app.set_sub_title(insp.track_title.clone());
    app.set_sub_offset(insp.offset.clone());
}

pub(crate) fn typed_fields(app: &App) -> (String, String, String, String) {
    let language = usize::try_from(app.get_sub_language())
        .ok()
        .and_then(|i| LANGUAGES.get(i))
        .map(|&(code, _)| code)
        .unwrap_or("ind")
        .to_string();
    (
        language,
        app.get_sub_custom().to_string(),
        app.get_sub_title().to_string(),
        app.get_sub_offset().to_string(),
    )
}
