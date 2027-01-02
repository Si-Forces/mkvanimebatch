//! Language Preferences dialog, conflict resolution wiring, warning, and pickers' search.

use crate::intents::Intents;
use mkv_anime_batch_ui::{App, ConflictChoice, LanguageConflict, LanguageOptions, Languages};
use mkv_core::language::LanguagePreferences;
use mkv_desktop_core::actor::Intent;
use mkv_desktop_core::inspector::listed_language;
use mkv_desktop_core::language::{
    choice_label, label, search, ConflictResolution, FieldConflict, FieldDecision,
    LanguageSaveRequest, LanguageView,
};
use slint::{ComponentHandle, Model, SharedString, StandardListViewItem};

fn map_conflicts(
    conflicts: &[Option<FieldConflict>; 3],
) -> ([LanguageConflict; 3], [ConflictChoice; 3]) {
    let ui_conflicts = std::array::from_fn(|i| match &conflicts[i] {
        Some(conflict) => LanguageConflict {
            active: true,
            saved_code: conflict.saved.as_deref().unwrap_or_default().into(),
            saved_label: choice_label(i, conflict.saved.as_deref()).into(),
        },
        None => LanguageConflict::default(),
    });
    let resolutions =
        std::array::from_fn(|i| match conflicts[i].as_ref().and_then(|c| c.resolution) {
            Some(ConflictResolution::UseSaved) => ConflictChoice::UseSaved,
            Some(ConflictResolution::KeepMine) => ConflictChoice::KeepMine,
            None => ConflictChoice::None,
        });
    (ui_conflicts, resolutions)
}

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
    ui.set_core_pending(view.pending);
    ui.set_setup_has_saved(view.setup_has_saved);

    let seq = view.settled_seq as i32;
    if seq != ui.get_settled_seq() {
        ui.set_settled_seq(seq);
        ui.set_submitting(false);
        if view.close_dialog {
            ui.invoke_close_settled();
        } else {
            let (conflicts, resolutions) = map_conflicts(&view.conflicts);
            ui.set_conflicts(conflicts.into());
            ui.set_resolutions(resolutions.into());
        }
    }

    // The open dialog keeps its own choices, so a later snapshot cannot undo an edit.
    if view.setup && !ui.get_setup() {
        ui.invoke_open_dialog();
    }
    ui.set_setup(view.setup);
}

fn clear_submitting_on_refusal(window: slint::Weak<App>, result: Result<bool, String>) {
    if result.is_err() {
        let _ = window.upgrade_in_event_loop(|app| {
            app.global::<Languages>().set_submitting(false);
        });
    }
}

pub(crate) fn wire(app: &App, send: Intents) {
    let ui = app.global::<Languages>();
    ui.on_label(|automatic, code| label(&automatic, &code).into());
    ui.on_choice_label(|field, code| {
        let index = usize::try_from(field).unwrap_or(0);
        let code = (!code.is_empty()).then_some(code.as_str());
        choice_label(index, code).into()
    });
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
    ui.on_save(move |codes, resolutions, conflicts| {
        let code = |row| {
            let code = codes.row_data(row).unwrap_or_default();
            (!code.is_empty()).then(|| code.to_string())
        };
        let chosen = LanguagePreferences {
            video: code(0),
            audio: code(1),
            subtitle: code(2),
        };
        let decisions = std::array::from_fn(|i| {
            let conflict = conflicts.row_data(i)?;
            if !conflict.active {
                return None;
            }
            let shown_saved =
                (!conflict.saved_code.is_empty()).then(|| conflict.saved_code.to_string());
            match resolutions.row_data(i).unwrap_or(ConflictChoice::None) {
                ConflictChoice::UseSaved => Some(FieldDecision::UseSaved { shown_saved }),
                ConflictChoice::KeepMine => Some(FieldDecision::KeepMine {
                    authorized_saved: shown_saved,
                }),
                ConflictChoice::None => None,
            }
        });
        let window = s.window.clone();
        s.send_answered(
            "save_languages",
            Intent::SaveLanguages(LanguageSaveRequest { chosen, decisions }),
            move |result| clear_submitting_on_refusal(window, result),
        );
    });

    let s = send.clone();
    ui.on_dismiss_setup(move || {
        let window = s.window.clone();
        s.send_answered(
            "dismiss_language_setup",
            Intent::DismissLanguageSetup,
            move |result| clear_submitting_on_refusal(window, result),
        );
    });

    let s = send.clone();
    ui.on_cancel_dialog(move || {
        s.send("cancel_language_dialog", Intent::CancelLanguageDialog);
    });

    ui.on_dismiss(move || {
        send.send("dismiss_language_warning", Intent::DismissLanguageWarning);
    });
}
