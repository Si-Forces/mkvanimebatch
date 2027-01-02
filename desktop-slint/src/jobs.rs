//! Maps job controls, progress, and wires Run, Stop, and confirm/notice dialogs.

use crate::intents::{pipeline, Intents};
use mkv_anime_batch_ui::{App, DialogTexts, JobControls, JobProgress, Mode, Sheet, StatusTone};
use mkv_desktop_core::actor::{
    Intent, ModeView, ViewState, RUN_BUSY, RUN_LANGUAGES_SAVING, RUN_SCANNING,
};
use mkv_desktop_core::presentation::{close_failed_text, PillTone, CLOSE_FAILED_TITLE};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

fn tone(tone: PillTone) -> StatusTone {
    match tone {
        PillTone::Idle => StatusTone::Idle,
        PillTone::Running => StatusTone::Running,
        PillTone::Success => StatusTone::Success,
        PillTone::Error => StatusTone::Error,
        PillTone::Cancelled => StatusTone::Cancelled,
    }
}

pub(crate) fn map_job(view: &ModeView) -> (JobControls, JobProgress) {
    let c = &view.controls;
    (
        JobControls {
            run_label: c.run_label.as_str().into(),
            run_disabled: c.run_disabled,
            owns: c.owns,
            stop_label: c.stop_label.into(),
            stop_disabled: c.stop_disabled,
            tone: tone(c.status.tone),
            status: c.status.label.into(),
        },
        JobProgress {
            count_text: view.count_text.as_str().into(),
            clock: view.clock.as_str().into(),
            done: view.progress.done as f32,
            skipped: view.progress.skipped as f32,
            failed: view.progress.failed as f32,
            live: view.progress.live as f32,
        },
    )
}

pub(crate) fn show(app: &App, state: &ViewState) {
    let (controls, progress) = map_job(&state.remux);
    app.set_remux_controls(controls);
    app.set_remux_progress(progress);
    let (controls, progress) = map_job(&state.extract);
    app.set_extract_controls(controls);
    app.set_extract_progress(progress);
}

type DialogAction = Rc<RefCell<Option<Box<dyn FnOnce(bool)>>>>;

fn show_dialog(
    app: &App,
    slot: &DialogAction,
    texts: DialogTexts,
    on_answer: impl FnOnce(bool) + 'static,
) {
    *slot.borrow_mut() = Some(Box::new(on_answer));
    app.set_dialog(texts);
    app.set_dialog_open(true);
}

pub(crate) fn wire(app: &App, send: Intents) {
    let (s, shown) = (send.clone(), app.as_weak());
    app.on_run(move || {
        let Some(app) = shown.upgrade() else {
            return;
        };
        let mode = app.get_mode();
        let window = s.window.clone();
        s.send_answered(
            "run",
            Intent::Run {
                mode: pipeline(mode),
            },
            move |answer| {
                if let Err(error) = answer {
                    if error != RUN_BUSY && error != RUN_SCANNING && error != RUN_LANGUAGES_SAVING {
                        let _ = window.upgrade_in_event_loop(move |app| {
                            let flagged = match mode {
                                Mode::Remux => !app.get_remux_invalid().is_empty(),
                                Mode::Extract => !app.get_extract_invalid().is_empty(),
                            };
                            if flagged {
                                app.set_mode(mode);
                                app.set_sheet_open(true);
                            }
                        });
                    }
                }
            },
        );
    });

    let (s, shown) = (send.clone(), app.as_weak());
    app.on_stop(move || {
        if let Some(app) = shown.upgrade() {
            s.send(
                "stop",
                Intent::Stop {
                    mode: pipeline(app.get_mode()),
                },
            );
        }
    });

    let active_dialog: DialogAction = Rc::default();
    let (slot, shown) = (Rc::clone(&active_dialog), app.as_weak());
    app.global::<Sheet>().on_clear_cache(move || {
        let Some(app) = shown.upgrade().filter(|app| !app.get_busy()) else {
            return;
        };
        let (mode, s) = (app.get_mode(), send.clone());
        let texts = DialogTexts {
            title: "Clear inspection cache".into(),
            text: "Are you sure you want to clear the persistent inspection cache?".into(),
            confirm: "Clear cache".into(),
            notice: false,
        };
        show_dialog(&app, &slot, texts, move |confirmed| {
            if confirmed {
                s.send(
                    "clear_cache",
                    Intent::ClearCache {
                        mode: pipeline(mode),
                    },
                );
            }
        });
    });

    let (slot, shown) = (Rc::clone(&active_dialog), app.as_weak());
    app.on_close_failed(move |error| {
        if let Some(app) = shown.upgrade() {
            let texts = DialogTexts {
                title: CLOSE_FAILED_TITLE.into(),
                text: close_failed_text(&error).into(),
                confirm: "OK".into(),
                notice: true,
            };
            show_dialog(&app, &slot, texts, |_| {});
        }
    });

    let (slot, shown) = (Rc::clone(&active_dialog), app.as_weak());
    app.on_notice(move |title, text| {
        if let Some(app) = shown.upgrade() {
            let texts = DialogTexts {
                title,
                text,
                confirm: "OK".into(),
                notice: true,
            };
            show_dialog(&app, &slot, texts, |_| {});
        }
    });

    let shown = app.as_weak();
    app.on_dialog_answered(move |confirmed| {
        if let Some(app) = shown.upgrade() {
            app.set_dialog_open(false);
        }
        if let Some(cb) = active_dialog.borrow_mut().take() {
            cb(confirmed);
        }
    });
}
