//! The shared modal is staged separately from each live Settings sheet.

use crate::intents::Intents;
use mkv_anime_batch_ui::{App, LanguageField, LanguageFields, LanguageOptions, Languages};
use mkv_core::language::LanguagePreferences;
use mkv_desktop_core::actor::{Intent, LanguageView};
use mkv_desktop_core::language::LanguageField as Field;
use slint::{ComponentHandle, ModelRc, SharedString, StandardListViewItem, VecModel};

fn field(value: LanguageField) -> Field {
    match value {
        LanguageField::Video => Field::Video,
        LanguageField::Audio => Field::Audio,
        LanguageField::Subtitle => Field::Subtitle,
        LanguageField::Manual => Field::Manual,
    }
}

fn search(value: LanguageField, query: &str) -> LanguageOptions {
    let (codes, items): (Vec<SharedString>, Vec<StandardListViewItem>) = field(value)
        .search(query)
        .into_iter()
        .map(|(code, label)| (code.into(), SharedString::from(label).into()))
        .unzip();
    LanguageOptions {
        codes: ModelRc::new(VecModel::from(codes)),
        items: ModelRc::new(VecModel::from(items)),
    }
}

pub(crate) fn show(app: &App, view: &LanguageView) {
    let ui = app.global::<Languages>();
    ui.set_summary(view.summary().into());
    // Only the open dialog edits these fields. Scan and telemetry snapshots can lag a keystroke.
    if !ui.get_open() || view.pending.is_none() || app.get_busy() {
        let prefs = view.pending.as_ref().unwrap_or(&view.active);
        ui.set_fields(LanguageFields {
            video: prefs.video.as_deref().unwrap_or_default().into(),
            audio: prefs.audio.as_deref().unwrap_or_default().into(),
            subtitle: prefs.subtitle.as_deref().unwrap_or_default().into(),
        });
    }
    ui.set_setup(view.setup);
    ui.set_open(view.pending.is_some());
    ui.set_warning(view.warning.as_deref().unwrap_or_default().into());
}

pub(crate) fn wire(app: &App, send: Intents) {
    let ui = app.global::<Languages>();
    ui.on_label(|value, code| field(value).label(&code).into());
    ui.on_search(|field, query| search(field, &query));
    let s = send.clone();
    ui.on_edit(move |fields| {
        let code = |value: slint::SharedString| (!value.is_empty()).then(|| value.to_string());
        s.send(
            "edit_languages",
            Intent::EditLanguages(LanguagePreferences {
                video: code(fields.video),
                audio: code(fields.audio),
                subtitle: code(fields.subtitle),
            }),
        );
    });
    let s = send.clone();
    ui.on_save(move || s.send("save_languages", Intent::SaveLanguages));
    let s = send.clone();
    ui.on_cancel(move || s.send("cancel_languages", Intent::CancelLanguages));
    let s = send.clone();
    ui.on_dismiss(move || s.send("dismiss_language_warning", Intent::DismissLanguageWarning));
    ui.on_open_dialog(move || send.send("open_languages", Intent::OpenLanguages));
}
