//! Maps published queue rows, headers, and filter counts into Slint structs.

use mkv_anime_batch_ui::{
    QueueCounts, QueueFilter, QueueHead, QueueRow, RowCell, RowMark, RowTone,
};
use mkv_desktop_core::actor::{ModeView, ScanView};
use mkv_desktop_core::presentation::{Bucket, LibraryEntry, StripCell, Tone, NOT_IN_BATCH};
use mkv_desktop_core::queue::Row;
use mkv_desktop_core::snapshot::ItemStatus;
use slint::SharedString;
use std::path::Path;

const DEFAULT_GROUP: &str = "Episodes";
const SCANNING_TITLE: &str = "Scanning folder";
const SCANNING_TEXT: &str = "Inspecting MKV files and reading track metadata…";
const FAILED_TITLE: &str = "Scan failed";
const FAILED_TEXT: &str =
    "That folder could not be inspected. Choose another folder and try again.";
const FAILED_ACTION: &str = "Choose another folder…";
const OPEN_FOLDER: &str = "Open folder…";
pub(crate) const CRUMB_SEPARATOR: &str = " › ";

fn bucket_of(filter: QueueFilter) -> Option<Bucket> {
    match filter {
        QueueFilter::All => None,
        QueueFilter::Todo => Some(Bucket::Todo),
        QueueFilter::Done => Some(Bucket::Done),
        QueueFilter::Failed => Some(Bucket::Failed),
    }
}

pub(crate) fn shows(row: &Row, filter: QueueFilter) -> bool {
    bucket_of(filter).is_none_or(|b| row.bucket == Some(b))
}

fn to_slint_count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn group_label<'a>(library: &'a [LibraryEntry], release: &str) -> &'a str {
    let key = if release.is_empty() { "." } else { release };
    library
        .iter()
        .find(|entry| entry.release.as_deref().unwrap_or(".") == key)
        .map_or(DEFAULT_GROUP, |entry| entry.group_label.as_str())
}

fn mark(row: &Row) -> RowMark {
    if !row.selected {
        return RowMark::None;
    }
    match row.status {
        ItemStatus::Processing if row.progress.is_some() => RowMark::Bar,
        ItemStatus::Processing => RowMark::Spin,
        ItemStatus::Completed => RowMark::Ok,
        ItemStatus::Error => RowMark::Err,
        _ => RowMark::None,
    }
}

fn cell(cell: StripCell) -> RowCell {
    match cell {
        StripCell::Off => RowCell::Off,
        StripCell::Queued => RowCell::Queued,
        StripCell::Live => RowCell::Live,
        StripCell::Done => RowCell::Done,
        StripCell::Skipped => RowCell::Skipped,
        StripCell::Failed => RowCell::Failed,
    }
}

pub(crate) fn tone(tone: Tone) -> RowTone {
    match tone {
        Tone::Info => RowTone::Info,
        Tone::Ok => RowTone::Ok,
        Tone::Warn => RowTone::Warn,
        Tone::Err => RowTone::Err,
        Tone::Mute => RowTone::Mute,
    }
}

pub(crate) fn map_rows(
    rows: &[Row],
    library: &[LibraryEntry],
    filter: QueueFilter,
) -> Vec<QueueRow> {
    let grouped = rows
        .first()
        .is_some_and(|first| rows.iter().any(|row| row.release != first.release));
    let shown: Vec<usize> = (0..rows.len())
        .filter(|&i| shows(&rows[i], filter))
        .collect();
    let mut heads = vec![None; rows.len()];
    if grouped {
        for run in shown.chunk_by(|&a, &b| rows[a].release == rows[b].release) {
            let label: SharedString = group_label(library, &rows[run[0]].release).into();
            for (n, &i) in run.iter().enumerate() {
                heads[i] = Some((label.clone(), run.len(), n == 0));
            }
        }
    }
    let mut neighbors = vec![(-1, -1); rows.len()];
    for (pos, &row_idx) in shown.iter().enumerate() {
        let prev = pos.checked_sub(1).map_or(-1, |p| to_slint_count(shown[p]));
        let next = shown.get(pos + 1).map_or(-1, |&n| to_slint_count(n));
        neighbors[row_idx] = (prev, next);
    }
    rows.iter()
        .zip(heads)
        .zip(neighbors)
        .enumerate()
        .map(|(index, ((row, head), (prev, next)))| {
            let label = if row.selected {
                row.label.as_str()
            } else {
                NOT_IN_BATCH
            };
            QueueRow {
                id: row.id.as_str().into(),
                num: format!("{:02}", index + 1).into(),
                name: row.name.as_str().into(),
                meta: row.meta.as_str().into(),
                meta_tone: tone(row.meta_tone),
                label: label.into(),
                tone: if row.selected {
                    tone(row.tone)
                } else {
                    RowTone::Mute
                },
                mark: mark(row),
                cell: cell(row.cell),
                progress: row.progress.unwrap_or_default() as f32,
                selected: row.selected,
                shown: shows(row, filter),
                head: head.as_ref().map(|(l, ..)| l.clone()).unwrap_or_default(),
                head_count: head.as_ref().map_or(0, |&(_, n, _)| to_slint_count(n)),
                opens: head.is_some_and(|(.., opens)| opens),
                prev_shown: prev,
                next_shown: next,
            }
        })
        .collect()
}

pub(crate) fn map_head(view: &ModeView, filter: QueueFilter) -> QueueHead {
    let card = match &view.scan {
        ScanView::Scanning { .. } => {
            view.scan_covers_queue
                .then_some((SCANNING_TITLE, SCANNING_TEXT, "", true))
        }
        ScanView::Failed { .. } => Some((FAILED_TITLE, FAILED_TEXT, FAILED_ACTION, false)),
        ScanView::Idle => view
            .empty
            .as_ref()
            .map(|e| (e.title, e.description, OPEN_FOLDER, false)),
    };
    let card_shown = card.is_some();
    let (card_title, card_text, card_action, card_spinner) = card.unwrap_or_default();
    let none_match = match filter {
        QueueFilter::All => false,
        QueueFilter::Todo => view.filters.todo == 0,
        QueueFilter::Done => view.filters.done == 0,
        QueueFilter::Failed => view.filters.failed == 0,
    };
    let mut shown = view
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| shows(row, filter))
        .map(|(index, _)| to_slint_count(index));
    let first_shown = shown.next().unwrap_or(-1);
    let last_shown = shown.next_back().unwrap_or(first_shown);
    QueueHead {
        title: view.title.as_str().into(),
        // A covering scan can have the same folder name as the previous Library root.
        title_in_library: !view.library.is_empty()
            && match &view.scan {
                ScanView::Scanning { directory } | ScanView::Failed { directory }
                    if view.scan_covers_queue =>
                {
                    view.directory.as_deref().map(Path::new) == Some(Path::new(directory))
                }
                _ => true,
            },
        crumbs: if view.crumbs.len() > 1 {
            view.crumbs.join(CRUMB_SEPARATOR).into()
        } else {
            SharedString::default()
        },
        directory: view.directory.as_deref().unwrap_or_default().into(),
        filter,
        filter_empty: !card_shown && none_match && !view.rows.is_empty(),
        card_shown,
        card_title: card_title.into(),
        card_text: card_text.into(),
        card_action: card_action.into(),
        card_spinner,
        selection_locked: view.controls.selection_locked,
        inspected: view.inspector.as_ref().map_or("", |i| i.id.as_str()).into(),
        first_shown,
        last_shown,
    }
}

pub(crate) fn map_counts(view: &ModeView) -> QueueCounts {
    QueueCounts {
        all: to_slint_count(view.filters.all),
        todo: to_slint_count(view.filters.todo),
        done: to_slint_count(view.filters.done),
        failed: to_slint_count(view.filters.failed),
    }
}
