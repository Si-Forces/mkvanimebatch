//! Bridges `mkv-desktop-core`'s `Publisher` onto Slint's event loop with simple coalescing.

use crate::inspector::{map_inspector, map_library, map_subtitles, write_form, LANGUAGES};
use crate::jobs;
use crate::queue::{map_counts, map_head, map_rows};
use crate::run_log::{self, LogBuffer, LogPatch};
use crate::settings::{self, BITRATES};
use crate::telemetry;
use mkv_anime_batch_ui::{App, Mode, QueueFilter, QueueRow};
use mkv_core::pipeline::PipelineMode;
use mkv_desktop_core::actor::{ModeView, Publisher, ViewState};
use mkv_desktop_core::log::LogBatch;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

struct Pending {
    state: Option<ViewState>,
    last_state: Option<ViewState>,
    filters: [QueueFilter; 2],
    filter_dirty: [bool; 2],
    reveals: [Option<String>; 2],
    logs: [LogBuffer; 2],
    scheduled: bool,
}

impl Default for Pending {
    fn default() -> Self {
        Self {
            state: None,
            last_state: None,
            filters: [QueueFilter::All, QueueFilter::All],
            filter_dirty: [false, false],
            reveals: [None, None],
            logs: Default::default(),
            scheduled: false,
        }
    }
}

fn slot(mode: Mode) -> usize {
    match mode {
        Mode::Remux => 0,
        Mode::Extract => 1,
    }
}

struct Taken {
    state: Option<ViewState>,
    last_state: Option<ViewState>,
    filters: [QueueFilter; 2],
    filter_dirty: [bool; 2],
    reveals: [Option<String>; 2],
    logs: [LogPatch; 2],
}

#[derive(Default)]
struct Coalescer(Mutex<Pending>);

impl Coalescer {
    fn lock(&self) -> std::sync::MutexGuard<'_, Pending> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push_state(&self, state: &ViewState) -> bool {
        let mut p = self.lock();
        if p.last_state.as_ref().is_some_and(|s| s.seq > state.seq) {
            return false;
        }
        p.state = Some(state.clone());
        p.last_state = Some(state.clone());
        !std::mem::replace(&mut p.scheduled, true)
    }

    fn set_filter(&self, mode: Mode, filter: QueueFilter) -> bool {
        let mut p = self.lock();
        let i = slot(mode);
        p.filters[i] = filter;
        p.filter_dirty[i] = true;
        !std::mem::replace(&mut p.scheduled, true)
    }

    fn reveal(&self, mode: Mode, release: String) -> bool {
        let mut p = self.lock();
        let i = slot(mode);
        p.filters[i] = QueueFilter::All;
        p.filter_dirty[i] = true;
        p.reveals[i] = Some(release);
        !std::mem::replace(&mut p.scheduled, true)
    }

    fn push_log(&self, batch: &LogBatch) -> bool {
        let mut p = self.lock();
        p.logs[run_log::slot(batch.mode)].apply(batch);
        !std::mem::replace(&mut p.scheduled, true)
    }

    fn log_text(&self, mode: PipelineMode) -> String {
        self.lock().logs[run_log::slot(mode)].text()
    }

    fn unschedule(&self) {
        self.lock().scheduled = false;
    }

    fn take(&self) -> Taken {
        let mut p = self.lock();
        p.scheduled = false;
        Taken {
            state: p.state.take(),
            last_state: p.last_state.clone(),
            filters: p.filters,
            filter_dirty: std::mem::take(&mut p.filter_dirty),
            reveals: std::mem::take(&mut p.reveals),
            logs: p.logs.each_mut().map(LogBuffer::take_patch),
        }
    }
}

#[derive(Clone)]
pub(crate) struct SlintPublisher {
    window: slint::Weak<App>,
    pending: Arc<Coalescer>,
}

pub(crate) fn install_models(app: &App) {
    app.set_remux_rows(ModelRc::from(Rc::new(VecModel::<QueueRow>::default())));
    app.set_extract_rows(ModelRc::from(Rc::new(VecModel::<QueueRow>::default())));
    let languages: Vec<slint::SharedString> = LANGUAGES.iter().map(|(_, l)| (*l).into()).collect();
    app.set_sub_languages(ModelRc::from(Rc::new(VecModel::from(languages))));
    let bitrates: Vec<slint::SharedString> = BITRATES.iter().map(|&b| b.into()).collect();
    app.set_bitrates(ModelRc::from(Rc::new(VecModel::from(bitrates))));
    app.set_sheet_limits(settings::limits());
    run_log::install_models(app);
}

impl SlintPublisher {
    pub(crate) fn new(app: &App) -> Self {
        Self {
            window: app.as_weak(),
            pending: Arc::default(),
        }
    }

    fn schedule(&self) {
        let pending = Arc::clone(&self.pending);
        let window = self.window.clone();
        if slint::invoke_from_event_loop(move || hop(&pending, &window)).is_err() {
            self.pending.unschedule();
        }
    }

    pub(crate) fn push_state(&self, state: &ViewState) {
        if self.pending.push_state(state) {
            self.schedule();
        }
    }

    pub(crate) fn set_filter(&self, mode: Mode, filter: QueueFilter) {
        if self.pending.set_filter(mode, filter) {
            self.schedule();
        }
    }

    pub(crate) fn reveal(&self, mode: Mode, release: String) {
        if self.pending.reveal(mode, release) {
            self.schedule();
        }
    }

    pub(crate) fn log_text(&self, mode: PipelineMode) -> String {
        self.pending.log_text(mode)
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        hop(&self.pending, &self.window);
    }
}

impl Publisher for SlintPublisher {
    fn state(&self, state: &ViewState) {
        self.push_state(state);
    }

    fn logs(&self, batch: &LogBatch) {
        if self.pending.push_log(batch) {
            self.schedule();
        }
    }
}

fn hop(pending: &Coalescer, window: &slint::Weak<App>) {
    let Taken {
        state,
        last_state,
        filters,
        filter_dirty,
        reveals: [remux_reveal, extract_reveal],
        logs: [remux_log, extract_log],
    } = pending.take();
    let Some(app) = window.upgrade() else {
        return;
    };
    if let Some(state) = &state {
        app.set_busy(state.busy);
        app.set_remux_counts(map_counts(&state.remux));
        app.set_extract_counts(map_counts(&state.extract));
        jobs::show(&app, state);
        settings::show(&app, state);
        telemetry::show(&app, state.telemetry.as_ref());
        apply_mode(&app, Mode::Remux, &state.remux, filters[0], remux_reveal);
        apply_mode(
            &app,
            Mode::Extract,
            &state.extract,
            filters[1],
            extract_reveal,
        );
    } else if let Some(last) = &last_state {
        if filter_dirty[0] || remux_reveal.is_some() {
            apply_mode(&app, Mode::Remux, &last.remux, filters[0], remux_reveal);
        }
        if filter_dirty[1] || extract_reveal.is_some() {
            apply_mode(
                &app,
                Mode::Extract,
                &last.extract,
                filters[1],
                extract_reveal,
            );
        }
    }
    run_log::apply(&app, Mode::Remux, remux_log);
    run_log::apply(&app, Mode::Extract, extract_log);
}

fn same_model<T: PartialEq + Clone + 'static>(model: &ModelRc<T>, next: &[T]) -> bool {
    model.row_count() == next.len()
        && next
            .iter()
            .enumerate()
            .all(|(i, item)| model.row_data(i).as_ref() == Some(item))
}

/// Shows `rows` in the `VecModel` behind `model`, row by row while the count holds, so a progress
/// update repaints one row instead of resetting the list.
fn update_rows<T: PartialEq + Clone + 'static>(model: &ModelRc<T>, rows: Vec<T>) {
    let Some(model) = model.as_any().downcast_ref::<VecModel<T>>() else {
        return;
    };
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (index, row) in rows.into_iter().enumerate() {
        if model.row_data(index).as_ref() != Some(&row) {
            model.set_row_data(index, row);
        }
    }
}

fn apply_mode(app: &App, mode: Mode, view: &ModeView, filter: QueueFilter, reveal: Option<String>) {
    let head = map_head(view, filter);
    let rows = map_rows(&view.rows, &view.library, filter);
    let lib = map_library(&view.library);
    let insp = map_inspector(view.inspector.as_ref(), mode);

    match mode {
        Mode::Remux => {
            app.set_remux_head(head);
            update_rows(&app.get_remux_rows(), rows);
            if !same_model(&app.get_remux_library(), &lib) {
                app.set_remux_library(ModelRc::new(VecModel::from(lib)));
            }
            let prev = app.get_remux_inspector();
            if let Some(iv) = view.inspector.as_ref() {
                let subs = map_subtitles(iv);
                if !same_model(&app.get_sub_ladder(), &subs.ladder) {
                    app.set_sub_ladder(ModelRc::new(VecModel::from(subs.ladder)));
                }
                if !same_model(&app.get_sub_options(), &subs.options) {
                    app.set_sub_options(ModelRc::new(VecModel::from(subs.options)));
                }
                if !same_model(&app.get_sub_values(), &subs.values) {
                    app.set_sub_values(ModelRc::new(VecModel::from(subs.values)));
                }
            }
            let form_changed = prev.id != insp.id
                || prev.choice != insp.choice
                || prev.language != insp.language
                || prev.asset_path != insp.asset_path;
            if form_changed {
                write_form(app, &insp);
            }
            app.set_remux_inspector(insp);
        }
        Mode::Extract => {
            app.set_extract_head(head);
            update_rows(&app.get_extract_rows(), rows);
            if !same_model(&app.get_extract_library(), &lib) {
                app.set_extract_library(ModelRc::new(VecModel::from(lib)));
            }
            app.set_extract_inspector(insp);
        }
    }

    if let Some(release) = reveal {
        let row_idx = view
            .rows
            .iter()
            .position(|r| r.release == release)
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(0);
        app.invoke_reveal(mode, row_idx);
    }
}
