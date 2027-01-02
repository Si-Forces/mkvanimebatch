//! Language Preferences dialog, conflict resolution wiring, warning, and pickers' search.

use crate::intents::Intents;
use mkv_anime_batch_ui::{App, ConflictChoice, LanguageConflict, LanguageOptions, Languages};
use mkv_core::language::LanguagePreferences;
use mkv_desktop_core::actor::Intent;
use mkv_desktop_core::inspector::listed_language;
use mkv_desktop_core::language::{
    choice_label, label, search, ConflictResolution, FieldConflict, LanguageSaveRequest,
    LanguageView,
};
use slint::{ComponentHandle, Model, SharedString, StandardListViewItem};

fn map_conflicts(conflicts: &[Option<FieldConflict>; 3]) -> [LanguageConflict; 3] {
    std::array::from_fn(|i| match &conflicts[i] {
        Some(conflict) => LanguageConflict {
            active: true,
            saved_code: conflict.saved.as_deref().unwrap_or_default().into(),
            resolution: match conflict.resolution {
                Some(ConflictResolution::UseSaved) => ConflictChoice::UseSaved,
                Some(ConflictResolution::KeepMine) => ConflictChoice::KeepMine,
                None => ConflictChoice::None,
            },
        },
        None => LanguageConflict::default(),
    })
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

    let seq = view.settled_seq as i32;
    if seq != ui.get_settled_seq() {
        ui.set_settled_seq(seq);
        ui.set_submitting(false);
        if view.has_conflicts() {
            let conflicts = map_conflicts(&view.conflicts);
            ui.set_conflicts(conflicts.into());
        } else {
            ui.invoke_close_settled();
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
    ui.on_save(move |codes, conflicts| {
        let code = |row| {
            let code = codes.row_data(row).unwrap_or_default();
            (!code.is_empty()).then(|| code.to_string())
        };
        let chosen = LanguagePreferences {
            video: code(0),
            audio: code(1),
            subtitle: code(2),
        };
        let resolutions = std::array::from_fn(|i| {
            let conflict = conflicts.row_data(i)?;
            if !conflict.active {
                return None;
            }
            match conflict.resolution {
                ConflictChoice::UseSaved => Some(ConflictResolution::UseSaved),
                ConflictChoice::KeepMine => Some(ConflictResolution::KeepMine),
                ConflictChoice::None => None,
            }
        });
        let window = s.window.clone();
        s.send_answered(
            "save_languages",
            Intent::SaveLanguages(LanguageSaveRequest {
                chosen,
                resolutions,
            }),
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
