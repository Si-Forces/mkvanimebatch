//! Per-mode Run Log model sync and clipboard Copy handler.

use crate::publisher::SlintPublisher;
use mkv_anime_batch_ui::{App, LogBadge, LogFollow, LogRow, LogTone, Mode};
use mkv_core::log_line::LogKind;
use mkv_core::pipeline::PipelineMode;
use mkv_desktop_core::log::{LogBatch, ShownLine};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

const COPY_LABEL_FOR: Duration = Duration::from_millis(1500);

fn tone(kind: LogKind) -> LogTone {
    match kind {
        LogKind::Error => LogTone::Err,
        LogKind::Warning => LogTone::Warn,
        LogKind::Skipped => LogTone::Skip,
        LogKind::Succeeded => LogTone::Ok,
        LogKind::Step => LogTone::Info,
        LogKind::Cache => LogTone::Done,
        LogKind::Note => LogTone::Plain,
    }
}

fn map_line(line: &ShownLine) -> LogRow {
    LogRow {
        text: line.display.as_deref().unwrap_or(&line.text).into(),
        tone: tone(line.kind),
    }
}

fn badge(errors: usize) -> LogBadge {
    match errors {
        0 => LogBadge::default(),
        1 => LogBadge {
            count: "1".into(),
            description: "1 error".into(),
        },
        n => LogBadge {
            count: n.to_string().into(),
            description: format!("{n} errors").into(),
        },
    }
}

#[derive(Debug, Default)]
pub(crate) struct LogPatch {
    clear: bool,
    drop: usize,
    rows: Vec<LogRow>,
    badge: Option<LogBadge>,
}

#[derive(Debug, Default)]
pub(crate) struct LogBuffer {
    generation: u64,
    first: u64,
    texts: VecDeque<String>,
    patch: LogPatch,
}

impl LogBuffer {
    pub(crate) fn apply(&mut self, batch: &LogBatch) {
        if batch.generation < self.generation {
            return;
        }
        let newer = batch.generation > self.generation;
        if newer {
            self.generation = batch.generation;
            self.first = batch.first;
            self.texts.clear();
            self.patch = LogPatch {
                clear: true,
                ..LogPatch::default()
            };
        }
        for line in &batch.lines {
            self.texts.push_back(line.text.clone());
            self.patch.rows.push(map_line(line));
        }
        let drop = usize::try_from(batch.keep_from.saturating_sub(self.first))
            .unwrap_or(usize::MAX)
            .min(self.texts.len());
        if drop > 0 {
            let shown = self.texts.len() - self.patch.rows.len();
            let from_model = drop.min(shown);
            self.patch.drop += from_model;
            self.patch.rows.drain(..drop - from_model);
            self.texts.drain(..drop);
            self.first += drop as u64;
        }
        if newer || !batch.lines.is_empty() {
            self.patch.badge = Some(badge(batch.errors));
        }
    }

    pub(crate) fn text(&self) -> String {
        let lines: Vec<&str> = self.texts.iter().map(String::as_str).collect();
        lines.join("\n")
    }

    pub(crate) fn take_patch(&mut self) -> LogPatch {
        std::mem::take(&mut self.patch)
    }
}

pub(crate) fn slot(mode: PipelineMode) -> usize {
    match mode {
        PipelineMode::Remux => 0,
        PipelineMode::Extract => 1,
    }
}

pub(crate) fn apply(app: &App, mode: Mode, patch: LogPatch) {
    let lines = match mode {
        Mode::Remux => app.get_remux_log(),
        Mode::Extract => app.get_extract_log(),
    };
    let Some(model) = lines.as_any().downcast_ref::<VecModel<LogRow>>() else {
        return;
    };
    let wrote = patch.clear || !patch.rows.is_empty();
    let follow = app.global::<LogFollow>();
    if patch.clear {
        // A new Run is followed, even if the old log was scrolled up.
        match mode {
            Mode::Remux => follow.set_remux(true),
            Mode::Extract => follow.set_extract(true),
        }
        let rows = patch.rows.into_iter().chain([LogRow::default()]);
        model.set_vec(rows.collect::<Vec<_>>());
    } else {
        for _ in 0..patch.drop.min(model.row_count() - 1) {
            model.remove(0);
        }
        if !patch.rows.is_empty() {
            let following = match mode {
                Mode::Remux => follow.get_remux(),
                Mode::Extract => follow.get_extract(),
            };
            if following {
                // While the drawer follows the newest line, replace the rows: Slint 1.19's ListView
                // misjudges the height of added ones and stops short (#340, drop with #301). `take`
                // leaves out the old end row.
                let lines = model.row_count() - 1;
                let rows = model
                    .iter()
                    .take(lines)
                    .chain(patch.rows)
                    .chain([LogRow::default()]);
                model.set_vec(rows.collect::<Vec<_>>());
            } else {
                // Insert before the end row so the lines being read stay where they are.
                for row in patch.rows {
                    model.insert(model.row_count() - 1, row);
                }
            }
        }
    }
    if wrote {
        match mode {
            Mode::Remux => app.set_remux_log_version(app.get_remux_log_version().wrapping_add(1)),
            Mode::Extract => {
                app.set_extract_log_version(app.get_extract_log_version().wrapping_add(1))
            }
        }
    }
    if let Some(badge) = patch.badge {
        match mode {
            Mode::Remux => app.set_remux_log_badge(badge),
            Mode::Extract => app.set_extract_log_badge(badge),
        }
    }
}

pub(crate) type Clipboard = Box<dyn FnMut(&str) -> Result<(), String>>;

pub(crate) fn system_clipboard() -> Clipboard {
    let mut board: Option<arboard::Clipboard> = None;
    Box::new(move |text| {
        let open = match &mut board {
            Some(open) => open,
            None => board.insert(arboard::Clipboard::new().map_err(|e| e.to_string())?),
        };
        let written = open.set_text(text).map_err(|e| e.to_string());
        if written.is_err() {
            board = None;
        }
        written
    })
}

// Each model keeps one trailing empty end row so `LogConsole` can scroll past a tall last line
// to show its end (#360).
pub(crate) fn install_models(app: &App) {
    app.set_remux_log(Rc::new(VecModel::from(vec![LogRow::default()])).into());
    app.set_extract_log(Rc::new(VecModel::from(vec![LogRow::default()])).into());
}

pub(crate) fn wire(app: &App, publisher: &SlintPublisher, mut clipboard: Clipboard) {
    let (publisher, shown) = (publisher.clone(), app.as_weak());
    let reset = Rc::new(Timer::default());
    app.on_copy_log(move || {
        let Some(app) = shown.upgrade() else {
            return;
        };
        let text = publisher.log_text(crate::intents::pipeline(app.get_mode()));
        let label = match clipboard(&text) {
            Ok(()) => "Copied",
            Err(error) => {
                tracing::error!("[log] copy failed: {error}");
                "Copy failed"
            }
        };
        app.set_log_copy_label(label.into());
        let window = shown.clone();
        reset.start(TimerMode::SingleShot, COPY_LABEL_FOR, move || {
            if let Some(app) = window.upgrade() {
                app.set_log_copy_label("Copy".into());
            }
        });
    });
}
