//! Settings sheet draft mapping, sidebar presets, steppers, and folder Browse dialogs.

use crate::intents::{pipeline, Intents};
use mkv_anime_batch_ui::{App, ChipTexts, DraftForm, Mode, PresetItem, Sheet, SheetLimits};
use mkv_core::pipeline::PipelineMode;
use mkv_core::preset::get_preset_profiles;
use mkv_core::request::COMPLEXITY_RANGE;
use mkv_desktop_core::actor::{Intent, ViewState};
use mkv_desktop_core::draft::{DraftChanges, SettingsDraft, StepField};
use mkv_desktop_core::presentation::Chips;
use mkv_desktop_core::queue::Direction;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(crate) const BITRATES: [&str; 5] = ["128k", "160k", "192k", "256k", "320k"];

pub(crate) fn map_draft(draft: &SettingsDraft) -> DraftForm {
    let text = |v: &Option<String>| SharedString::from(v.as_deref().unwrap_or_default());
    let bitrate = draft
        .bitrate
        .as_deref()
        .and_then(|b| BITRATES.iter().position(|e| *e == b))
        .and_then(|i| i32::try_from(i).ok())
        .unwrap_or(-1);
    DraftForm {
        input_dir: draft.input_dir.as_str().into(),
        out_dir: draft.out_dir.as_str().into(),
        fonts_dir: draft.fonts_dir.as_str().into(),
        assets_dir: text(&draft.assets_dir),
        bitrate,
        complexity: text(&draft.complexity),
        sub_offset: text(&draft.sub_offset),
        workers: draft.workers.as_str().into(),
        io_jobs: draft.io_jobs.as_str().into(),
        ffmpeg_threads: text(&draft.ffmpeg_threads),
        dry_run: draft.dry_run,
        no_cache: draft.no_cache,
    }
}

pub(crate) fn changes(form: &DraftForm, key: &str) -> DraftChanges {
    let mut c = DraftChanges::default();
    let text = |s: &SharedString| Some(s.to_string());
    match key {
        "input_dir" => c.input_dir = text(&form.input_dir),
        "out_dir" => c.out_dir = text(&form.out_dir),
        "fonts_dir" => c.fonts_dir = text(&form.fonts_dir),
        "assets_dir" => c.assets_dir = text(&form.assets_dir),
        "bitrate" => {
            let value = usize::try_from(form.bitrate)
                .ok()
                .and_then(|i| BITRATES.get(i))
                .copied()
                .unwrap_or("");
            c.bitrate = Some(value.into());
        }
        "complexity" => c.complexity = text(&form.complexity),
        "sub_offset" => c.sub_offset = text(&form.sub_offset),
        "workers" => c.workers = text(&form.workers),
        "io_jobs" => c.io_jobs = text(&form.io_jobs),
        "ffmpeg_threads" => c.ffmpeg_threads = text(&form.ffmpeg_threads),
        "dry_run" => c.dry_run = Some(form.dry_run),
        "no_cache" => c.no_cache = Some(form.no_cache),
        _ => {}
    }
    c
}

fn step_field(key: &str) -> Option<StepField> {
    match key {
        "sub_offset" => Some(StepField::SubOffset),
        "workers" => Some(StepField::Workers),
        "io_jobs" => Some(StepField::IoJobs),
        "ffmpeg_threads" => Some(StepField::FfmpegThreads),
        _ => None,
    }
}

pub(crate) fn map_chips(chips: &Chips) -> ChipTexts {
    ChipTexts {
        workers: chips.workers.as_str().into(),
        io_jobs: chips.io_jobs.as_str().into(),
        workers_hint: chips.workers_hint.as_str().into(),
        io_jobs_hint: chips.io_jobs_hint.as_str().into(),
    }
}

pub(crate) fn limits() -> SheetLimits {
    SheetLimits {
        complexity_min: i32::try_from(*COMPLEXITY_RANGE.start()).unwrap_or(0),
        complexity_max: i32::try_from(*COMPLEXITY_RANGE.end()).unwrap_or(10),
    }
}

fn map_presets(draft: &SettingsDraft) -> Vec<PresetItem> {
    let active = draft.preset.as_deref().unwrap_or_default();
    let bitrate = draft.bitrate.as_deref().unwrap_or_default();
    let complexity = draft.complexity.as_deref().unwrap_or_default();
    get_preset_profiles()
        .into_iter()
        .map(|p| {
            let sub = if p.id == "custom" {
                format!("Opus {bitrate} · C{complexity}")
            } else {
                format!("Opus {} · C{}", p.bitrate, p.complexity)
            };
            PresetItem {
                active: p.id == active,
                id: p.id.into(),
                name: p.name.into(),
                sub: sub.into(),
            }
        })
        .collect()
}

fn merge_published(current: &DraftForm, published: &DraftForm, focused: &str) -> DraftForm {
    let mut next = published.clone();
    match focused {
        "input_dir" => next.input_dir = current.input_dir.clone(),
        "out_dir" => next.out_dir = current.out_dir.clone(),
        "fonts_dir" => next.fonts_dir = current.fonts_dir.clone(),
        "assets_dir" => next.assets_dir = current.assets_dir.clone(),
        "complexity" => next.complexity = current.complexity.clone(),
        "sub_offset" => next.sub_offset = current.sub_offset.clone(),
        "workers" => next.workers = current.workers.clone(),
        "io_jobs" => next.io_jobs = current.io_jobs.clone(),
        "ffmpeg_threads" => next.ffmpeg_threads = current.ffmpeg_threads.clone(),
        _ => {}
    }
    next
}

pub(crate) fn show(app: &App, state: &ViewState) {
    app.set_chips(map_chips(&state.chips));
    let next_presets = map_presets(&state.remux.draft);
    let prev_presets = app.get_presets();
    let presets_same = prev_presets.row_count() == next_presets.len()
        && next_presets
            .iter()
            .enumerate()
            .all(|(i, item)| prev_presets.row_data(i).as_ref() == Some(item));
    if !presets_same {
        app.set_presets(ModelRc::new(VecModel::from(next_presets)));
    }
    app.set_remux_invalid(state.remux.draft.invalid.unwrap_or_default().into());
    app.set_extract_invalid(state.extract.draft.invalid.unwrap_or_default().into());

    let focused = if app.get_sheet_open() {
        app.global::<Sheet>().get_focused_key()
    } else {
        SharedString::default()
    };
    let active_mode = app.get_mode();

    let remux = map_draft(&state.remux.draft);
    if app.get_remux_draft() != remux {
        app.set_remux_draft(remux.clone());
        let focused_key = if active_mode == Mode::Remux {
            focused.as_str()
        } else {
            ""
        };
        app.set_remux_form(merge_published(&app.get_remux_form(), &remux, focused_key));
    }
    let extract = map_draft(&state.extract.draft);
    if app.get_extract_draft() != extract {
        app.set_extract_draft(extract.clone());
        let focused_key = if active_mode == Mode::Extract {
            focused.as_str()
        } else {
            ""
        };
        app.set_extract_form(merge_published(
            &app.get_extract_form(),
            &extract,
            focused_key,
        ));
    }
}

fn form_for(app: &App, mode: Mode) -> DraftForm {
    match mode {
        Mode::Remux => app.get_remux_form(),
        Mode::Extract => app.get_extract_form(),
    }
}

pub(crate) fn pick_input_folder(send: &Intents, mode: Mode, path: String, no_cache: bool) {
    let pmode = pipeline(mode);
    send.send(
        "edit_draft",
        Intent::EditDraft {
            mode: pmode,
            changes: DraftChanges {
                input_dir: Some(path.clone()),
                ..DraftChanges::default()
            },
        },
    );
    send.send(
        "scan_directory",
        Intent::ScanDirectory {
            mode: pmode,
            path,
            no_cache,
        },
    );
}

pub(crate) fn wire(app: &App, send: Intents, dialog_open: Arc<AtomicBool>) {
    let sheet = app.global::<Sheet>();

    let (s, shown) = (send.clone(), app.as_weak());
    sheet.on_edited(move |key| {
        let Some(app) = shown.upgrade() else {
            return;
        };
        let mode = app.get_mode();
        let form = form_for(&app, mode);
        let window = shown.clone();
        s.send_answered(
            "edit_draft",
            Intent::EditDraft {
                mode: pipeline(mode),
                changes: changes(&form, &key),
            },
            move |result| {
                if result.is_err() {
                    let _ = window.upgrade_in_event_loop(move |app| match mode {
                        Mode::Remux => app.set_remux_form(app.get_remux_draft()),
                        Mode::Extract => app.set_extract_form(app.get_extract_draft()),
                    });
                }
            },
        );
    });

    let shown = app.as_weak();
    sheet.on_blurred(move |_| {
        if let Some(app) = shown.upgrade() {
            match app.get_mode() {
                Mode::Remux => app.set_remux_form(app.get_remux_draft()),
                Mode::Extract => app.set_extract_form(app.get_extract_draft()),
            }
        }
    });

    let (s, shown) = (send.clone(), app.as_weak());
    sheet.on_committed(move |key| {
        let Some(app) = shown.upgrade() else {
            return;
        };
        let mode = app.get_mode();
        let form = form_for(&app, mode);
        let pmode = pipeline(mode);
        s.send(
            "edit_draft",
            Intent::EditDraft {
                mode: pmode,
                changes: changes(&form, &key),
            },
        );
        if key == "assets_dir" {
            s.send("refresh_assets", Intent::RefreshAssets);
        }
        if key == "input_dir" {
            s.send(
                "scan_directory",
                Intent::ScanDirectory {
                    mode: pmode,
                    path: form.input_dir.into(),
                    no_cache: form.no_cache,
                },
            );
        }
    });

    let (s, shown) = (send.clone(), app.as_weak());
    sheet.on_step(move |key, up| {
        let Some(app) = shown.upgrade() else {
            return;
        };
        let Some(field) = step_field(&key) else {
            return;
        };
        s.send(
            "step_draft",
            Intent::StepDraft {
                mode: pipeline(app.get_mode()),
                field,
                direction: if up { Direction::Up } else { Direction::Down },
            },
        );
    });

    let s = send.clone();
    sheet.on_pick_preset(move |id| {
        s.send(
            "set_preset",
            Intent::SetPreset {
                mode: PipelineMode::Remux,
                preset: id.into(),
            },
        );
    });

    let (s, shown) = (send, app.as_weak());
    sheet.on_browse(move |key| {
        let Some(app) = shown.upgrade().filter(|a| !a.get_busy()) else {
            return;
        };
        if dialog_open.swap(true, Ordering::Relaxed) {
            return;
        }
        let mode = app.get_mode();
        let no_cache = form_for(&app, mode).no_cache;
        let key_str = key.to_string();
        let (send, picking) = (s.clone(), Arc::clone(&dialog_open));
        s.runtime.clone().spawn_blocking(move || {
            let picked = rfd::FileDialog::new().pick_folder();
            picking.store(false, Ordering::Relaxed);
            let Some(path) = picked else {
                return;
            };
            let path = path.to_string_lossy().into_owned();
            if key_str == "input_dir" {
                pick_input_folder(&send, mode, path, no_cache);
            } else {
                let mut c = DraftChanges::default();
                match key_str.as_str() {
                    "out_dir" => c.out_dir = Some(path),
                    "fonts_dir" => c.fonts_dir = Some(path),
                    "assets_dir" => c.assets_dir = Some(path),
                    _ => return,
                }
                send.send(
                    "edit_draft",
                    Intent::EditDraft {
                        mode: pipeline(mode),
                        changes: c,
                    },
                );
                if key_str == "assets_dir" {
                    send.send("refresh_assets", Intent::RefreshAssets);
                }
            }
        });
    });
}
