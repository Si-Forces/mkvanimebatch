//! Per-mode Run Log: retains the newest lines up to `RUN_LOG_CAP` and formats path separators
//! for console display.

use mkv_core::log_line::{LogKind, LogLine};
use mkv_core::pipeline::PipelineMode;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt::Display;

/// How many lines each Run Log keeps (oldest evicted first).
pub const RUN_LOG_CAP: usize = 2000;

/// A line as the console shows it; `display` is `None` when it matches `text`. Copy uses `text`.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownLine {
    pub kind: LogKind,
    pub text: String,
    pub display: Option<String>,
}

impl From<&LogLine> for ShownLine {
    fn from(line: &LogLine) -> Self {
        let display = log_display_text(&line.text);
        Self {
            kind: line.kind,
            display: (display != line.text).then(|| display.into_owned()),
            text: line.text.clone(),
        }
    }
}

/// An error line written by the Desktop Core (`ERROR: {msg}`).
pub fn error_line(msg: impl Display) -> LogLine {
    LogLine::error(format!("ERROR: {msg}"))
}

/// Incremental log push or clear event for a mode's console.
#[derive(Debug, Clone, PartialEq)]
pub struct LogBatch {
    pub mode: PipelineMode,
    pub generation: u64,
    pub first: u64,
    pub keep_from: u64,
    pub errors: usize,
    pub lines: Vec<ShownLine>,
}

/// Snapshot of a mode's entire retained Run Log.
#[derive(Debug, Clone, PartialEq)]
pub struct LogView {
    pub mode: PipelineMode,
    pub generation: u64,
    pub first: u64,
    pub errors: usize,
    pub lines: Vec<ShownLine>,
}

#[derive(Debug)]
pub struct RunLog {
    mode: PipelineMode,
    lines: VecDeque<ShownLine>,
    first: u64,
    generation: u64,
    errors: usize,
    cap: usize,
}

impl RunLog {
    pub fn new(mode: PipelineMode) -> Self {
        Self::with_cap(mode, RUN_LOG_CAP)
    }

    pub fn with_cap(mode: PipelineMode, cap: usize) -> Self {
        Self {
            mode,
            lines: VecDeque::new(),
            first: 0,
            generation: 0,
            errors: 0,
            cap,
        }
    }

    pub fn push(&mut self, lines: &[LogLine]) -> LogBatch {
        let end = self.first + self.lines.len() as u64;
        for line in lines {
            self.errors += usize::from(line.kind == LogKind::Error);
            self.lines.push_back(line.into());
        }
        while self.lines.len() > self.cap {
            if let Some(evicted) = self.lines.pop_front() {
                self.errors -= usize::from(evicted.kind == LogKind::Error);
            }
            self.first += 1;
        }
        let first = end.max(self.first);
        let skip = (first - self.first) as usize;
        self.batch(first, self.lines.range(skip..).cloned().collect())
    }

    pub fn clear(&mut self) -> LogBatch {
        self.lines.clear();
        self.first = 0;
        self.errors = 0;
        self.generation += 1;
        self.batch(0, Vec::new())
    }

    pub fn view(&self) -> LogView {
        LogView {
            mode: self.mode,
            generation: self.generation,
            first: self.first,
            errors: self.errors,
            lines: self.lines.iter().cloned().collect(),
        }
    }

    fn batch(&self, first: u64, lines: Vec<ShownLine>) -> LogBatch {
        LogBatch {
            mode: self.mode,
            generation: self.generation,
            first,
            keep_from: self.first,
            errors: self.errors,
            lines,
        }
    }
}

fn is_separator(c: char) -> bool {
    c == '/' || c == '\\'
}

/// Formats path separators as ` › ` for console readability while keeping numeric fractions (`3/12`).
pub fn log_display_text(text: &str) -> Cow<'_, str> {
    if !text.contains(is_separator) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut prev: Option<char> = None;
    let mut iter = text.char_indices().peekable();
    while let Some((start, c)) = iter.next() {
        if !is_separator(c) {
            out.push(c);
            prev = Some(c);
            continue;
        }
        let mut end = start + c.len_utf8();
        while let Some(&(next_i, next_c)) = iter.peek() {
            if !is_separator(next_c) {
                break;
            }
            end = next_i + next_c.len_utf8();
            iter.next();
        }
        let next = iter.peek().map(|&(_, ch)| ch);
        let leading =
            prev.is_none_or(char::is_whitespace) && next.is_some_and(|ch| !ch.is_whitespace());
        if leading {
            // Drop leading path separator(s).
        } else if prev.is_some_and(|ch| ch.is_ascii_digit())
            && next.is_some_and(|ch| ch.is_ascii_digit())
        {
            out.push_str(&text[start..end]);
        } else {
            out.push_str(" › ");
        }
        prev = Some('/');
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REMUX: PipelineMode = PipelineMode::Remux;

    fn texts(lines: &[ShownLine]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    fn notes(texts: &[&str]) -> Vec<LogLine> {
        texts.iter().map(|text| LogLine::note(*text)).collect()
    }

    #[test]
    fn test_run_log_caps_evictions_and_error_counts() {
        let mut log = RunLog::with_cap(REMUX, 3);
        let batch = log.push(&[LogLine::error("ERROR: one"), LogLine::note("two")]);
        assert_eq!((batch.first, batch.keep_from, batch.errors), (0, 0, 1));

        // Pushing past the cap evicts the oldest error.
        let batch = log.push(&[LogLine::warning("warn"), LogLine::note("four")]);
        assert_eq!((batch.first, batch.keep_from, batch.errors), (2, 1, 0));
        assert_eq!(texts(&log.view().lines), ["two", "warn", "four"]);

        // Batch larger than cap keeps only its newest lines.
        let batch = log.push(&notes(&["a", "b", "c", "d"]));
        assert_eq!(texts(&batch.lines), ["b", "c", "d"]);
        assert_eq!((batch.first, batch.keep_from), (5, 5));

        let cleared = log.clear();
        assert_eq!(
            (cleared.generation, cleared.first, cleared.errors),
            (1, 0, 0)
        );
        assert!(log.view().lines.is_empty());
    }

    #[test]
    fn test_log_display_text_rewrites_paths_and_keeps_fractions() {
        assert_eq!(
            log_display_text("Remuxed: /media/anime/Season 1/Show - 01.mkv (3/12)"),
            "Remuxed: media › anime › Season 1 › Show - 01.mkv (3/12)"
        );
        assert_eq!(
            log_display_text("C:\\Anime\\Show.mkv"),
            "C: › Anime › Show.mkv"
        );
        assert!(matches!(
            log_display_text("no paths here"),
            Cow::Borrowed("no paths here")
        ));
        assert_eq!(log_display_text("16/9 and 2//1"), "16/9 and 2//1");
    }
}
