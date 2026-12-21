//! Wires Slint window callbacks directly to `CoreHandle::dispatch`.

use crate::inspector::{typed_fields, write_form, SUBTITLE_FILTER};
use crate::publisher::SlintPublisher;
use crate::{jobs, settings};
use mkv_anime_batch_ui::{App, Mode};
use mkv_core::pipeline::PipelineMode;
use mkv_desktop_core::actor::{CoreHandle, Intent};
use mkv_desktop_core::queue::Direction;
use slint::{ComponentHandle, Model};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::runtime::Handle;

pub(crate) fn pipeline(mode: Mode) -> PipelineMode {
    match mode {
        Mode::Remux => PipelineMode::Remux,
        Mode::Extract => PipelineMode::Extract,
    }
}

#[derive(Clone)]
pub(crate) struct Intents {
    core: CoreHandle,
    pub(crate) runtime: Handle,
    pub(crate) window: slint::Weak<App>,
}

impl Intents {
    pub(crate) fn new(app: &App, core: CoreHandle, runtime: Handle) -> Self {
        Self {
            core,
            runtime,
            window: app.as_weak(),
        }
    }

    pub(crate) fn send(&self, name: &'static str, intent: Intent) {
        self.send_answered(name, intent, |_| {});
    }

    pub(crate) fn send_answered(
        &self,
        name: &'static str,
        intent: Intent,
        answered: impl FnOnce(Result<bool, String>) + Send + 'static,
    ) {
        let answer = self.core.dispatch(intent);
        self.runtime.spawn(async move {
            let result = answer.await;
            if let Err(error) = &result {
                tracing::warn!("[{name}] refused: {error}");
            }
            answered(result);
        });
    }

    fn send_shown(&self, name: &'static str, make: impl FnOnce(PipelineMode) -> Intent) {
        if let Some(app) = self.window.upgrade() {
            self.send(name, make(pipeline(app.get_mode())));
        }
    }
}

fn assign_subtitle(send: &Intents, app: &App, path: &str) {
    let inspector = app.get_remux_inspector();
    if !inspector.shown || app.get_remux_head().selection_locked {
        write_form(app, &inspector);
        return;
    }
    let id = inspector.id.to_string();
    let mode = PipelineMode::Remux;
    let intent = if path.is_empty() {
        Intent::ClearTrack { mode, id }
    } else {
        let (language, custom_language, title, offset) = typed_fields(app);
        Intent::AssignSubtitle {
            mode,
            id,
            path: path.into(),
            language,
            custom_language,
            title,
            offset,
        }
    };
    // The actor can lock the queue before the corresponding snapshot reaches Slint.
    let window = send.window.clone();
    let episode = inspector.id;
    send.send_answered("subtitle", intent, move |result| {
        if result.is_err() {
            let _ = window.upgrade_in_event_loop(move |app| {
                let current = app.get_remux_inspector();
                if current.id == episode {
                    write_form(&app, &current);
                }
            });
        }
    });
}

pub(crate) fn wire(
    app: &App,
    core: CoreHandle,
    runtime: Handle,
    publisher: SlintPublisher,
) -> Intents {
    let intents = Intents::new(app, core, runtime);
    // One native file dialog at a time.
    let dialog_open = Arc::new(AtomicBool::new(false));

    let s = intents.clone();
    app.on_set_selected(move |id, selected| {
        s.send_shown("set_selected", |mode| Intent::SetSelected {
            mode,
            id: id.into(),
            selected,
        });
    });

    let s = intents.clone();
    app.on_set_all_selected(move |selected| {
        s.send_shown("set_all_selected", |mode| Intent::SetAllSelected {
            mode,
            selected,
        });
    });

    let s = intents.clone();
    app.on_reorder(move |id, up| {
        s.send_shown("reorder", |mode| Intent::Reorder {
            mode,
            id: id.into(),
            direction: if up { Direction::Up } else { Direction::Down },
        });
    });

    let s = intents.clone();
    app.on_inspect(move |id| {
        s.send_shown("inspect", |mode| Intent::Inspect {
            mode,
            id: Some(id.into()),
        });
    });

    let (pub_filter, shown) = (publisher.clone(), app.as_weak());
    app.on_set_filter(move |filter| {
        if let Some(app) = shown.upgrade() {
            pub_filter.set_filter(app.get_mode(), filter);
        }
    });

    let (pub_reveal, shown) = (publisher, app.as_weak());
    app.on_reveal_release(move |release, root| {
        let Some(app) = shown.upgrade() else {
            return;
        };
        let mode = app.get_mode();
        if root {
            app.invoke_reveal(mode, 0);
        } else {
            pub_reveal.reveal(mode, release.into());
        }
    });

    let (s, shown, picking) = (intents.clone(), app.as_weak(), Arc::clone(&dialog_open));
    app.on_open_folder(move || {
        let Some(app) = shown.upgrade().filter(|a| !a.get_busy()) else {
            return;
        };
        if picking.swap(true, Ordering::Relaxed) {
            return;
        }
        let mode = app.get_mode();
        let no_cache = match mode {
            Mode::Remux => app.get_remux_form().no_cache,
            Mode::Extract => app.get_extract_form().no_cache,
        };
        let (send, picking) = (s.clone(), Arc::clone(&picking));
        s.runtime.clone().spawn_blocking(move || {
            let picked = rfd::FileDialog::new().pick_folder();
            picking.store(false, Ordering::Relaxed);
            if let Some(path) = picked {
                settings::pick_input_folder(
                    &send,
                    mode,
                    path.to_string_lossy().into_owned(),
                    no_cache,
                );
            }
        });
    });

    let (s, shown, dialog) = (intents.clone(), app.as_weak(), Arc::clone(&dialog_open));
    app.on_choose_subtitle(move |index| {
        let Some(app) = shown.upgrade() else {
            return;
        };
        let value = usize::try_from(index)
            .ok()
            .and_then(|i| app.get_sub_values().row_data(i));
        if let Some(value) = value {
            assign_subtitle(&s, &app, &value);
            return;
        }
        if app.get_remux_head().selection_locked || dialog.swap(true, Ordering::Relaxed) {
            write_form(&app, &app.get_remux_inspector());
            return;
        }
        let (send, picking, window) = (s.clone(), Arc::clone(&dialog), shown.clone());
        // The window stays usable while the picker is open (a rescan or another folder can land):
        // apply only to the folder and episode it was opened for.
        let shown_episode = |app: &App| {
            let head = app.get_remux_head();
            (!head.card_shown).then_some((head.directory, head.inspected))
        };
        let episode = shown_episode(&app);
        s.runtime.clone().spawn_blocking(move || {
            let (name, exts) = SUBTITLE_FILTER;
            let picked = rfd::FileDialog::new().add_filter(name, &exts).pick_file();
            picking.store(false, Ordering::Relaxed);
            let _ = window.upgrade_in_event_loop(move |app| match picked {
                Some(path) if shown_episode(&app) == episode => {
                    assign_subtitle(&send, &app, &path.to_string_lossy())
                }
                _ => write_form(&app, &app.get_remux_inspector()),
            });
        });
    });

    let (s, shown) = (intents.clone(), app.as_weak());
    app.on_reset_subtitle(move || {
        if let Some(app) = shown.upgrade() {
            assign_subtitle(&s, &app, "");
        }
    });

    let (s, shown) = (intents.clone(), app.as_weak());
    app.on_subtitle_options_changed(move || {
        if let Some(app) = shown.upgrade() {
            let insp = app.get_remux_inspector();
            if insp.assigned {
                if app.get_sub_language() != "custom" {
                    app.set_sub_custom(Default::default());
                }
                assign_subtitle(&s, &app, &insp.asset_path);
            }
        }
    });

    settings::wire(app, intents.clone(), dialog_open);
    jobs::wire(app, intents.clone());
    crate::languages::wire(app, intents.clone());
    intents
}
