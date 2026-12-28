//! Language Preferences dialog, warning, and the pickers' search.

use crate::intents::Intents;
use mkv_anime_batch_ui::{App, LanguageOptions, Languages};
use mkv_core::language::LanguagePreferences;
use mkv_desktop_core::actor::Intent;
use mkv_desktop_core::inspector::listed_language;
use mkv_desktop_core::language::{label, search, LanguageView};
use slint::{ComponentHandle, Model, SharedString, StandardListViewItem};

pub(crate) fn show(app: &App, view: &LanguageView) {
    let ui = app.global::<Languages>();
    ui.set_summary(view.summary().into());
    ui.set_warning(view.warning.as_deref().unwrap_or_default().into());
    let active = &view.active;
    let codes = [&active.video, &active.audio, &active.subtitle];
    ui.set_active(
        codes
            .map(|code| SharedString::from(code.as_deref().unwrap_or_default()))
            .into(),
    );
    // The open dialog keeps its own choices, so a later snapshot cannot undo an edit.
    if view.setup && !ui.get_setup() {
        ui.invoke_open_dialog();
    }
    ui.set_setup(view.setup);
}

pub(crate) fn wire(app: &App, send: Intents) {
    let ui = app.global::<Languages>();
    ui.on_label(|automatic, code| label(&automatic, &code).into());
    ui.on_listed(|tag| listed_language(&tag).unwrap_or_default().into());
    ui.on_search(|automatic, query| {
        let (codes, items): (Vec<SharedString>, Vec<StandardListViewItem>) =
            search(&automatic, &query)
                .into_iter()
                .map(|(code, text)| (code.into(), SharedString::from(text).into()))
                .unzip();
        LanguageOptions {
            codes: codes.as_slice().into(),
            items: items.as_slice().into(),
        }
    });
    let s = send.clone();
    ui.on_save(move |codes| {
        let code = |row| {
            let code = codes.row_data(row).unwrap_or_default();
            (!code.is_empty()).then(|| code.to_string())
        };
        let chosen = LanguagePreferences {
            video: code(0),
            audio: code(1),
            subtitle: code(2),
        };
        s.send("save_languages", Intent::SaveLanguages(chosen));
    });
    ui.on_dismiss(move || {
        send.send("dismiss_language_warning", Intent::DismissLanguageWarning);
    });
}
