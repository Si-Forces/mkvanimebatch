//! Each mode's queue list (P2): the published rows mapped into the window's `QueueRow`s, the list
//! header into a `QueueHead`, and the diff that keeps the mode's `VecModel` across publications.
//! Pure, and run off the UI thread (in the Publisher, before the hop to the event loop): only the
//! model writes an [`Update`] carries run on it. Every text and rule the list shows that the
//! published `ModeView` does not already carry is here; `queue-view.js` is the reference.

use crate::inspector::{InspectorList, InspectorUpdate};
use mkv_anime_batch_slint_ui::{
    LibraryItem, Mode, QueueCounts, QueueFilter, QueueHead, QueueRow, RowMark, RowTone,
};
use mkv_desktop_core::actor::{ModeView, ScanView};
use mkv_desktop_core::presentation::{Bucket, LibraryEntry, Tone, NOT_IN_BATCH};
use mkv_desktop_core::queue::Row;
use mkv_desktop_core::snapshot::ItemStatus;
use mkv_desktop_core::DirectoryIdentity;
use slint::SharedString;
use std::sync::Arc;

/// The group header of a release the Library does not name.
const DEFAULT_GROUP: &str = "Episodes";
/// The card while the folder is inspected.
const SCANNING_TITLE: &str = "Scanning folder";
const SCANNING_TEXT: &str = "Inspecting MKV files and reading track metadata…";
/// The card after a failed scan.
const FAILED_TITLE: &str = "Scan failed";
const FAILED_TEXT: &str =
    "That folder could not be inspected. Choose another folder and try again.";
const FAILED_ACTION: &str = "Choose another folder…";
/// The empty list's button: it opens the folder picker.
const OPEN_FOLDER: &str = "Open folder…";
/// Between the crumbs of the list header's path.
pub(crate) const CRUMB_SEPARATOR: &str = " › ";

/// The filter chip's bucket; `None` for All, which shows every row.
fn bucket_of(filter: QueueFilter) -> Option<Bucket> {
    match filter {
        QueueFilter::All => None,
        QueueFilter::Todo => Some(Bucket::Todo),
        QueueFilter::Done => Some(Bucket::Done),
        QueueFilter::Failed => Some(Bucket::Failed),
    }
}

/// Whether `filter` shows `row`: an unselected row has no bucket, so only All shows it.
fn shows(row: &Row, filter: QueueFilter) -> bool {
    bucket_of(filter).is_none_or(|bucket| row.bucket == Some(bucket))
}

/// A row's index as a Slint `int`, -1 for none.
fn shown_at(index: Option<usize>) -> i32 {
    index.map_or(-1, to_slint_count)
}

/// A count as a Slint `int`, saturating.
fn to_slint_count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// The published group header of `release`: the input folder's covers `.` and the empty release.
fn group_label<'a>(library: &'a [LibraryEntry], release: &str) -> &'a str {
    let key = if release.is_empty() { "." } else { release };
    library
        .iter()
        .find(|entry| entry.release.as_deref().unwrap_or(".") == key)
        .map_or(DEFAULT_GROUP, |entry| entry.group_label.as_str())
}

/// The status mark beside the label: a ring while processing (spinning until the first progress
/// value), a tick or a cross for an outcome, none for an unselected row.
fn mark(row: &Row) -> RowMark {
    if !row.selected {
        return RowMark::None;
    }
    match row.status {
        ItemStatus::Processing if row.progress.is_some() => RowMark::Ring,
        ItemStatus::Processing => RowMark::Spin,
        ItemStatus::Completed => RowMark::Ok,
        ItemStatus::Error => RowMark::Err,
        _ => RowMark::None,
    }
}

pub(crate) fn tone(tone: Tone) -> RowTone {
    match tone {
        Tone::Info => RowTone::Info,
        Tone::Ok => RowTone::Ok,
        Tone::Err => RowTone::Err,
        Tone::Mute => RowTone::Mute,
    }
}

/// `label` with each ASCII digit read as `0`, Onest's widest digit: what the status column of a
/// processing row measures, so its width holds while the label keeps that shape.
fn label_shape(label: &str) -> String {
    label
        .chars()
        .map(|c| if c.is_ascii_digit() { '0' } else { c })
        .collect()
}

fn reuse_text(text: &str, previous: Option<&SharedString>) -> SharedString {
    previous
        .filter(|old| old.as_str() == text)
        .cloned()
        .unwrap_or_else(|| text.into())
}

/// The rows `filter` shows, each run of one release under a header naming it in upper case
/// (style.css) and counting the rows of the run the filter shows, when the queue spans more than
/// one release. Every row of a run carries its header, which the list pins at its top while the
/// run scrolls under it; the run's first row `opens` it. A row the filter hides stays in the
/// list, not shown, so each index is the core's and a filter change rewrites rows in place.
/// Reuse unchanged strings from the last mapping to keep progress updates cheap.
pub(crate) fn map_rows(
    rows: &[Row],
    library: &[LibraryEntry],
    filter: QueueFilter,
    previous: &[QueueRow],
) -> Vec<QueueRow> {
    let grouped = rows
        .first()
        .is_some_and(|first| rows.iter().any(|row| row.release != first.release));
    let shown: Vec<usize> = (0..rows.len())
        .filter(|&i| shows(&rows[i], filter))
        .collect();
    // Each shown row of a run of one release among the shown rows: its header and count, and
    // whether it starts the run.
    let mut heads = vec![None; rows.len()];
    if grouped {
        for run in shown.chunk_by(|&a, &b| rows[a].release == rows[b].release) {
            let release = rows[run[0]].release.as_str();
            let label: SharedString = group_label(library, release).to_uppercase().into();
            for (n, &i) in run.iter().enumerate() {
                heads[i] = Some((label.clone(), run.len(), n == 0));
            }
        }
    }
    // Each shown row's neighbours among the shown rows, which Tab and Shift+Tab go to.
    let mut neighbours = vec![(-1, -1); rows.len()];
    for (n, &i) in shown.iter().enumerate() {
        let prev = n.checked_sub(1).map(|p| shown[p]);
        neighbours[i] = (shown_at(prev), shown_at(shown.get(n + 1).copied()));
    }
    rows.iter()
        .zip(heads)
        .zip(neighbours)
        .enumerate()
        .map(|(index, ((row, head), (prev, next)))| {
            let old = previous.get(index);
            let label = if row.selected {
                row.label.as_str()
            } else {
                NOT_IN_BATCH
            };
            let shown_label = reuse_text(label, old.map(|row| &row.label));
            let row_mark = mark(row);
            // A ring or spinner ticks; a static status measures its label as shown.
            let live = |m: RowMark| matches!(m, RowMark::Ring | RowMark::Spin);
            QueueRow {
                id: reuse_text(&row.id, old.map(|row| &row.id)),
                // The number belongs to the position, even after a reorder.
                num: old.map_or_else(|| format!("{:02}", index + 1).into(), |row| row.num.clone()),
                name: reuse_text(&row.name, old.map(|row| &row.name)),
                meta: reuse_text(&row.meta, old.map(|row| &row.meta)),
                meta_error: row.meta_error,
                label_shape: match old {
                    Some(old) if old.label == shown_label && live(old.mark) == live(row_mark) => {
                        old.label_shape.clone()
                    }
                    _ if live(row_mark) => label_shape(label).into(),
                    _ => shown_label.clone(),
                },
                label: shown_label,
                tone: if row.selected {
                    tone(row.tone)
                } else {
                    RowTone::Mute
                },
                mark: row_mark,
                // Percent; a display value, so f32 is plenty.
                progress: row.progress.unwrap_or_default() as f32,
                title: reuse_text(&row.title, old.map(|row| &row.title)),
                selected: row.selected,
                shown: shows(row, filter),
                head: head
                    .as_ref()
                    .map(|(label, ..)| label.clone())
                    .unwrap_or_default(),
                head_count: head.as_ref().map_or(0, |&(_, n, _)| to_slint_count(n)),
                opens: head.is_some_and(|(.., opens)| opens),
                prev,
                next,
            }
        })
        .collect()
}

/// The list header's path: every crumb but the last, each followed by the separator, then the
/// last, which the header draws bold.
fn crumbs(crumbs: &[String]) -> (String, String) {
    match crumbs.split_last() {
        Some((end, lead)) => (
            lead.iter()
                .map(|crumb| format!("{crumb}{CRUMB_SEPARATOR}"))
                .collect(),
            end.clone(),
        ),
        None => (String::new(), String::new()),
    }
}

/// The card shown in place of the rows; its action is empty for none.
#[derive(Default)]
struct Card<'a> {
    title: &'a str,
    text: &'a str,
    action: &'a str,
    spinner: bool,
}

/// The card shown in place of the rows, or `None` for the rows. A rescan of the folder whose rows
/// are on screen (every Run forces one) keeps them there; after a card, it shows its own
/// (queue-view.js `showScanning`).
fn card(view: &ModeView, rows_shown: bool) -> Option<Card<'_>> {
    let card = |title, text, action, spinner| {
        Some(Card {
            title,
            text,
            action,
            spinner,
        })
    };
    match &view.scan {
        ScanView::Scanning { directory }
            if rows_shown
                && !view.rows.is_empty()
                && view.directory.as_ref() == Some(directory) =>
        {
            None
        }
        ScanView::Scanning { .. } => card(SCANNING_TITLE, SCANNING_TEXT, "", true),
        ScanView::Failed => card(FAILED_TITLE, FAILED_TEXT, FAILED_ACTION, false),
        ScanView::Idle => view
            .empty
            .as_ref()
            .and_then(|empty| card(empty.title, empty.description, OPEN_FOLDER, false)),
    }
}

/// The list header, the filter chips, the card and the row the Episode Inspector shows.
/// `rows_shown`: whether the last head showed the rows rather than a card.
pub(crate) fn map_head(view: &ModeView, filter: QueueFilter, rows_shown: bool) -> QueueHead {
    let (crumbs_lead, crumbs_end) = crumbs(&view.crumbs);
    let card = card(view, rows_shown);
    let card_shown = card.is_some();
    let card = card.unwrap_or_default();
    // From the chips' counts, so the message agrees with the chip.
    let none_match = match filter {
        QueueFilter::All => false,
        QueueFilter::Todo => view.filters.todo == 0,
        QueueFilter::Done => view.filters.done == 0,
        QueueFilter::Failed => view.filters.failed == 0,
    };
    QueueHead {
        title: view.title.as_str().into(),
        crumbs_lead: crumbs_lead.into(),
        crumbs_end: crumbs_end.into(),
        filter,
        // Only beside rows: a card replaces them (queue-view.js hides it with no row mounted).
        filter_empty: !card_shown && none_match && !view.rows.is_empty(),
        card_shown,
        card_title: card.title.into(),
        card_text: card.text.into(),
        card_action: card.action.into(),
        card_spinner: card.spinner,
        selection_locked: view.controls.selection_locked,
        inspected: view
            .inspector
            .as_ref()
            .map_or("", |inspector| inspector.id.as_str())
            .into(),
        first: shown_at(view.rows.iter().position(|row| shows(row, filter))),
        last: shown_at(view.rows.iter().rposition(|row| shows(row, filter))),
    }
}

/// The filter chip counts change independently of the header data the row controls read.
pub(crate) fn map_counts(view: &ModeView) -> QueueCounts {
    QueueCounts {
        all: to_slint_count(view.filters.all),
        todo: to_slint_count(view.filters.todo),
        done: to_slint_count(view.filters.done),
        failed: to_slint_count(view.filters.failed),
    }
}

/// A mode's mapped rows and their Directory Identity.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Rows {
    pub(crate) directory: Option<DirectoryIdentity>,
    pub(crate) rows: Arc<Vec<QueueRow>>,
}

/// What a mode's `VecModel` must do to go from one [`Rows`] to the next.
#[derive(Debug, PartialEq)]
pub(crate) enum RowPatch {
    /// Another directory, row count or row at an index: replace every row.
    Reset(Vec<QueueRow>),
    /// The rows that changed, by index; none for a publication that changed no row.
    Rows(Vec<(usize, QueueRow)>),
}

/// Keep the laid-out rows through a rescan of the same directory with the same ids in order.
/// Recreating them would reshape every visible filename in one frame. Unlike the webview's
/// `sameDirectory`, two missing directories compare equal: rows always come with a directory, and
/// an empty queue has no rows to keep.
pub(crate) fn diff_rows(old: &Rows, new: &Rows) -> RowPatch {
    let replaced = old.directory != new.directory
        || old.rows.len() != new.rows.len()
        || old
            .rows
            .iter()
            .zip(new.rows.iter())
            .any(|(a, b)| a.id != b.id);
    if replaced {
        return RowPatch::Reset(new.rows.as_ref().clone());
    }
    RowPatch::Rows(
        old.rows
            .iter()
            .zip(new.rows.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(index, (_, row))| (index, row.clone()))
            .collect(),
    )
}

/// What the event loop writes into one mode's window state.
#[derive(Debug, Default)]
pub(crate) struct Update {
    pub(crate) head: Option<QueueHead>,
    pub(crate) rows: Option<RowPatch>,
    /// Whether a card replaced the rows, or another folder's view came, since the last take, so
    /// the list starts at the top again, even when a later head replaced that one before the take.
    pub(crate) to_top: bool,
    pub(crate) library: Option<Vec<LibraryItem>>,
    pub(crate) inspector: Option<InspectorUpdate>,
    /// The row to scroll the list to, once `rows` are applied: a revealed release's first.
    pub(crate) reveal: Option<usize>,
}

/// One mode's list between the Publisher and the window: its filter, the newest view, what the
/// model holds once every taken update is applied, and the update not yet taken. An update is
/// always against the applied rows, so a publication that replaces one not yet taken still
/// patches the model correctly.
pub(crate) struct ModeList {
    mode: Mode,
    filter: QueueFilter,
    pub(crate) view: Option<ModeView>,
    applied: Rows,
    pending: Option<Rows>,
    patch: Option<RowPatch>,
    head: Option<QueueHead>,
    /// Whether the newest head shows the rows rather than a card.
    rows_shown: bool,
    /// Whether a card replaced the rows, or another folder's view came, since the last take.
    to_top: bool,
    /// The Library and the Episode Inspector.
    inspector: InspectorList,
    /// A release the Library revealed, until rows mapped with every row shown are staged.
    reveal: Option<String>,
    /// Its first row's index, with those rows.
    reveal_row: Option<usize>,
}

impl ModeList {
    /// `mode`'s list, showing every row, before its first view.
    pub(crate) fn new(mode: Mode) -> Self {
        Self {
            mode,
            filter: QueueFilter::All,
            view: None,
            applied: Rows::default(),
            pending: None,
            patch: None,
            head: None,
            rows_shown: false,
            to_top: false,
            inspector: InspectorList::default(),
            reveal: None,
            reveal_row: None,
        }
    }

    pub(crate) fn filter(&self) -> QueueFilter {
        self.filter
    }

    /// The newest mapping's strings can be reused without keeping the coalescer locked.
    pub(crate) fn mapped_rows(&self) -> &Arc<Vec<QueueRow>> {
        &self.pending.as_ref().unwrap_or(&self.applied).rows
    }

    /// Shows the rows `filter` matches once they are mapped again; a later click than a reveal
    /// not shown yet, so it cancels it.
    pub(crate) fn set_filter(&mut self, filter: QueueFilter) {
        self.filter = filter;
        self.cancel_reveal();
    }

    /// Drops a reveal not shown yet.
    pub(crate) fn cancel_reveal(&mut self) {
        self.reveal = None;
        self.reveal_row = None;
    }

    /// The filter to map `view`'s rows with, or `None` when they are the rows last mapped. The
    /// actor shares the rows of a mode it did not rebuild, so that is most publications.
    pub(crate) fn wants_rows(&self, view: &ModeView) -> Option<QueueFilter> {
        let same = self.view.as_ref().is_some_and(|last| {
            Arc::ptr_eq(&last.rows, &view.rows)
                && last.directory == view.directory
                && last.library == view.library
        });
        (!same).then_some(self.filter)
    }

    /// Takes `view`, with its rows mapped by [`wants_rows`](Self::wants_rows)'s filter. Rows
    /// mapped with a filter that changed meanwhile are mapped again.
    pub(crate) fn put(&mut self, view: ModeView, mapped: Option<(QueueFilter, Vec<QueueRow>)>) {
        // Another folder's rows: a release revealed in the last one is not this one's, and they
        // start at the top, even with no scanning card published between (a cached folder).
        if self
            .view
            .as_ref()
            .is_some_and(|last| last.directory != view.directory)
        {
            self.cancel_reveal();
            self.to_top = true;
        }
        let rows = match mapped {
            Some((filter, rows)) if filter == self.filter => Some(rows),
            Some(_) => Some(map_rows(
                &view.rows,
                &view.library,
                self.filter,
                self.mapped_rows(),
            )),
            None => None,
        };
        if let Some(rows) = rows {
            self.stage(Rows {
                directory: view.directory.clone(),
                rows: Arc::new(rows),
            });
            self.resolve_reveal(&view);
        }
        self.set_head(map_head(&view, self.filter, self.rows_shown));
        self.inspector.put(&view, self.mode);
        self.view = Some(view);
    }

    /// Shows every row again and, once they are staged, scrolls the list to `release`'s first
    /// row (queue-view.js `revealRelease`). The caller maps the rows again (`Coalescer::remap`).
    pub(crate) fn reveal(&mut self, release: String) {
        self.filter = QueueFilter::All;
        self.reveal = Some(release);
    }

    /// The pending reveal's row in `view`, whose rows were just staged with the newest filter.
    fn resolve_reveal(&mut self, view: &ModeView) {
        if let Some(release) = self.reveal.take() {
            self.reveal_row = view.rows.iter().position(|row| row.release == release);
        }
    }

    /// Takes `rows`, `view`'s rows mapped with `filter`, unless the filter or the rows changed
    /// since. Returns whether it took them.
    pub(crate) fn put_filtered(
        &mut self,
        view: &ModeView,
        filter: QueueFilter,
        rows: Vec<QueueRow>,
    ) -> bool {
        if filter != self.filter || self.wants_rows(view).is_some() {
            return false;
        }
        let Some(newest) = &self.view else {
            return false;
        };
        let head = map_head(newest, filter, self.rows_shown);
        let directory = newest.directory.clone();
        self.set_head(head);
        self.stage(Rows {
            directory,
            rows: Arc::new(rows),
        });
        self.resolve_reveal(view);
        true
    }

    /// Stages `head`; a card that replaces the rows puts the list back at the top, once. A card
    /// drops a reveal not shown yet: the rows it would scroll to are not shown.
    fn set_head(&mut self, head: QueueHead) {
        if head.card_shown {
            self.cancel_reveal();
        }
        self.to_top |= head.card_shown && self.rows_shown;
        self.rows_shown = !head.card_shown;
        self.head = Some(head);
    }

    fn stage(&mut self, rows: Rows) {
        self.patch = Some(diff_rows(&self.applied, &rows));
        self.pending = Some(rows);
    }

    /// The update to apply now; from here on the model holds its rows.
    pub(crate) fn take(&mut self) -> Update {
        if let Some(rows) = self.pending.take() {
            self.applied = rows;
        }
        let (library, inspector) = self.inspector.take();
        Update {
            head: self.head.take(),
            rows: self.patch.take(),
            to_top: std::mem::take(&mut self.to_top),
            library,
            inspector,
            reveal: self.reveal_row.take(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mkv_desktop_core::actor::ViewState;

    fn row(id: &str, release: &str, bucket: Option<Bucket>) -> Row {
        Row {
            id: id.into(),
            name: id.into(),
            release: release.into(),
            in_manifest: true,
            selected: bucket.is_some(),
            status: ItemStatus::Queued,
            progress: None,
            participant: false,
            label: "Queued".into(),
            tone: Tone::Mute,
            title: String::new(),
            meta: String::new(),
            meta_error: false,
            bucket,
        }
    }

    fn rows(directory: &str, ids: &[&str]) -> Rows {
        Rows {
            directory: Some(DirectoryIdentity::from_display_canonical(directory)),
            rows: Arc::new(map_rows(
                &ids.iter()
                    .map(|id| row(id, ".", Some(Bucket::Todo)))
                    .collect::<Vec<_>>(),
                &[],
                QueueFilter::All,
                &[],
            )),
        }
    }

    #[test]
    fn counts_map_each_filter_and_saturate() {
        let mut view = ViewState::new(None).remux;
        view.filters.all = 7;
        view.filters.todo = 4;
        view.filters.done = 2;
        view.filters.failed = usize::MAX;
        let counts = map_counts(&view);
        assert_eq!(
            (counts.all, counts.todo, counts.done, counts.failed),
            (7, 4, 2, i32::MAX)
        );
    }

    #[test]
    fn a_new_directory_count_or_id_resets_the_rows() {
        let old = rows("/one", &["a", "b"]);
        for new in [
            rows("/two", &["a", "b"]),
            rows("/one", &["a"]),
            rows("/one", &["a", "c"]),
            rows("/one", &["b", "a"]),
        ] {
            assert_eq!(
                diff_rows(&old, &new),
                RowPatch::Reset(new.rows.as_ref().clone())
            );
        }
    }

    #[test]
    fn a_changed_row_alone_is_patched_and_an_unchanged_publication_writes_nothing() {
        let old = rows("/one", &["a", "b", "c"]);
        assert_eq!(diff_rows(&old, &old.clone()), RowPatch::Rows(vec![]));
        let mut new = old.clone();
        Arc::make_mut(&mut new.rows)[1].label = "40% · 3s".into();
        assert_eq!(
            diff_rows(&old, &new),
            RowPatch::Rows(vec![(1, new.rows[1].clone())])
        );
    }

    #[test]
    fn rows_map_their_status_selection_and_number() {
        let mut processing = row("Show - 01.mkv", ".", Some(Bucket::Todo));
        processing.status = ItemStatus::Processing;
        processing.progress = Some(40.0);
        processing.label = "40% · 3s".into();
        processing.tone = Tone::Info;
        let mut spinning = processing.clone();
        spinning.progress = None;
        let mut failed = row("b", ".", Some(Bucket::Failed));
        failed.status = ItemStatus::Error;
        failed.tone = Tone::Err;
        let mut dropped = failed.clone();
        dropped.selected = false;
        dropped.bucket = None;
        let mapped = map_rows(
            &[processing, spinning, failed, dropped],
            &[],
            QueueFilter::All,
            &[],
        );
        let marks: Vec<_> = mapped
            .iter()
            .map(|row| (row.num.as_str(), row.mark, row.tone))
            .collect();
        assert_eq!(
            marks,
            [
                ("01", RowMark::Ring, RowTone::Info),
                ("02", RowMark::Spin, RowTone::Info),
                ("03", RowMark::Err, RowTone::Err),
                ("04", RowMark::None, RowTone::Mute),
            ]
        );
        assert_eq!(mapped[0].progress, 40.0);
        assert_eq!(mapped[0].label_shape, "00% · 0s");
        assert_eq!(mapped[3].label, NOT_IN_BATCH);
        assert_eq!(mapped[3].label_shape, NOT_IN_BATCH);
    }

    #[test]
    fn reusing_mapped_strings_keeps_equal_text_and_updates_changed_text() {
        let mut rows = vec![
            row("Show - 01.mkv", ".", Some(Bucket::Todo)),
            row("Show - 02.mkv", ".", Some(Bucket::Todo)),
        ];
        let previous = map_rows(&rows, &[], QueueFilter::All, &[]);
        rows[0].name = "New title.mkv".into();
        rows[0].meta = "Opus 128k".into();
        rows[0].status = ItemStatus::Completed;
        rows[0].label = "Done in 4.2s".into();
        rows[0].bucket = Some(Bucket::Done);
        rows[0].title = "Completed".into();
        rows.swap(0, 1);
        rows.push(row("Show - 03.mkv", ".", Some(Bucket::Todo)));
        let mapped = map_rows(&rows, &[], QueueFilter::Done, &previous);
        assert_eq!(mapped, map_rows(&rows, &[], QueueFilter::Done, &[]));
        // A static status doesn't tick: its label is measured as shown.
        assert_eq!(mapped[1].label_shape, "Done in 4.2s");
        assert_eq!(
            mapped[0].num.as_str().as_ptr(),
            previous[0].num.as_str().as_ptr()
        );
        // An unchanged label keeps its shape without measuring it again.
        assert_eq!(
            mapped[0].label_shape.as_str().as_ptr(),
            previous[0].label_shape.as_str().as_ptr()
        );

        let changed = &mut rows[0];
        changed.status = ItemStatus::Processing;
        changed.progress = Some(40.0);
        changed.label = "40%".into();
        let next = map_rows(&rows, &[], QueueFilter::Done, &mapped);
        assert_eq!(
            next[0].name.as_str().as_ptr(),
            mapped[0].name.as_str().as_ptr()
        );
        assert_eq!(next[0].label, "40%");
        assert_eq!(next[0].label_shape, "00%");
    }

    /// Tab's way through the list: each shown row names the shown rows beside it, past the
    /// hidden ones, and the head the first and the last shown.
    #[test]
    fn rows_name_their_shown_neighbours_and_the_head_the_ends() {
        let queue = [
            row("a", ".", Some(Bucket::Done)),
            row("b", ".", Some(Bucket::Todo)),
            row("c", ".", Some(Bucket::Done)),
            row("d", ".", Some(Bucket::Done)),
            row("e", ".", Some(Bucket::Todo)),
            row("f", ".", Some(Bucket::Done)),
        ];
        let links = |filter| {
            map_rows(&queue, &[], filter, &[])
                .iter()
                .map(|row| (row.prev, row.next))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            links(QueueFilter::All),
            [(-1, 1), (0, 2), (1, 3), (2, 4), (3, 5), (4, -1)]
        );
        assert_eq!(
            links(QueueFilter::Todo),
            [(-1, -1), (-1, 4), (-1, -1), (-1, -1), (1, -1), (-1, -1)]
        );
        let mut view = ViewState::new(None).remux;
        view.rows = Arc::new(queue.to_vec());
        let ends = |filter| {
            let head = map_head(&view, filter, true);
            (head.first, head.last)
        };
        assert_eq!(ends(QueueFilter::All), (0, 5));
        assert_eq!(ends(QueueFilter::Todo), (1, 4));
        assert_eq!(ends(QueueFilter::Failed), (-1, -1));
    }

    #[test]
    fn release_headers_count_the_rows_the_filter_shows() {
        let entry = |release: Option<&str>, group_label: &str| LibraryEntry {
            release: release.map(Into::into),
            label: group_label.into(),
            tooltip: String::new(),
            count: 0,
            group_label: group_label.into(),
        };
        let library = [entry(None, "Show"), entry(Some("S2"), "Season 2")];
        let queue = [
            row("a", ".", Some(Bucket::Todo)),
            row("b", "", Some(Bucket::Done)),
            row("c", "S2", Some(Bucket::Todo)),
            row("d", "S2", None),
            row("e", "S3", Some(Bucket::Todo)),
        ];
        let heads = |filter| {
            map_rows(&queue, &library, filter, &[])
                .iter()
                .map(|row| (row.shown, row.head.to_string(), row.head_count, row.opens))
                .collect::<Vec<_>>()
        };
        let head = |label: &str, n| (true, label.to_string(), n, true);
        let under = |label: &str, n| (true, label.to_string(), n, false);
        let hidden = (false, String::new(), 0, false);
        // "." and "" are one group to the Library but two runs here, as in queue-view.js.
        assert_eq!(
            heads(QueueFilter::All),
            [
                head("SHOW", 1),
                head("SHOW", 1),
                head("SEASON 2", 2),
                under("SEASON 2", 2),
                head("EPISODES", 1)
            ]
        );
        assert_eq!(
            heads(QueueFilter::Todo),
            [
                head("SHOW", 1),
                hidden.clone(),
                head("SEASON 2", 1),
                hidden,
                head("EPISODES", 1)
            ]
        );
        // One release: no headers.
        assert!(map_rows(&queue[2..4], &library, QueueFilter::All, &[])
            .iter()
            .all(|row| row.head.is_empty()));
    }

    #[test]
    fn the_head_says_what_the_list_shows_instead_of_rows() {
        let mut view = ViewState::new(None).remux;
        view.crumbs = vec!["media".into(), "anime".into(), "Show".into()];
        let head = map_head(&view, QueueFilter::All, false);
        assert_eq!(
            (head.crumbs_lead.as_str(), head.crumbs_end.as_str()),
            ("media › anime › ", "Show")
        );
        // An empty queue with no scan: the published empty card and the folder picker.
        assert!(head.card_shown && !head.card_spinner);
        assert_eq!(
            (head.card_title.as_str(), head.card_action.as_str()),
            ("No episodes yet", OPEN_FOLDER)
        );

        view.empty = None;
        view.scan = ScanView::Scanning {
            directory: DirectoryIdentity::from_display_canonical("/media/Show"),
        };
        let head = map_head(&view, QueueFilter::All, false);
        assert!(head.card_shown && head.card_spinner);
        assert_eq!(head.card_title, SCANNING_TITLE);
        // A rescan of the folder whose rows are shown keeps them; after a card, it shows its own.
        view.rows = Arc::new(vec![row("a", ".", Some(Bucket::Todo))]);
        view.filters.all = 1;
        view.filters.todo = 1;
        view.directory = Some(DirectoryIdentity::from_display_canonical("/media/Show"));
        assert!(!map_head(&view, QueueFilter::All, true).card_shown);
        assert!(map_head(&view, QueueFilter::All, false).card_shown);

        view.scan = ScanView::Failed;
        let head = map_head(&view, QueueFilter::Failed, true);
        assert_eq!(
            (head.card_title.as_str(), head.card_action.as_str()),
            (FAILED_TITLE, FAILED_ACTION)
        );
        // The filter shows none of the kept rows, but the card replaces them, so it says nothing.
        assert!(!head.filter_empty);
        view.scan = ScanView::Scanning {
            directory: DirectoryIdentity::from_display_canonical("/media/Other"),
        };
        assert!(!map_head(&view, QueueFilter::Failed, true).filter_empty);
        // With the rows shown, it says so.
        view.scan = ScanView::Idle;
        assert!(map_head(&view, QueueFilter::Failed, true).filter_empty);
        assert!(!map_head(&view, QueueFilter::Todo, true).filter_empty);
    }

    /// queue-view.js keeps the rows through a rescan only when they were on screen: after a failed
    /// scan, a retry of the same folder shows the scanning card.
    #[test]
    fn a_retry_after_a_failed_scan_shows_the_scanning_card() {
        let mut view = ViewState::new(None).remux;
        view.rows = Arc::new(vec![row("a", ".", Some(Bucket::Todo))]);
        view.directory = Some(DirectoryIdentity::from_display_canonical("/media/Show"));
        view.empty = None;
        let mut list = ModeList::new(Mode::Remux);
        let mut shown = |scan| {
            view.scan = scan;
            list.put(view.clone(), None);
            list.take().head.map(|head| head.card_shown)
        };
        let rescan = || ScanView::Scanning {
            directory: DirectoryIdentity::from_display_canonical("/media/Show"),
        };
        assert_eq!(shown(ScanView::Idle), Some(false));
        assert_eq!(shown(rescan()), Some(false));
        assert_eq!(shown(ScanView::Failed), Some(true));
        assert_eq!(shown(rescan()), Some(true));
    }

    #[test]
    fn a_mode_list_patches_against_what_the_model_holds() {
        let mut view = ViewState::new(None).remux;
        view.directory = Some(DirectoryIdentity::from_display_canonical("/media/Show"));
        view.rows = Arc::new(vec![
            row("a", ".", Some(Bucket::Todo)),
            row("b", ".", Some(Bucket::Done)),
        ]);
        view.manifest_rev = 1;
        let mut list = ModeList::new(Mode::Remux);
        let map = |list: &ModeList, view: &ModeView| {
            list.wants_rows(view).map(|filter| {
                (
                    filter,
                    map_rows(&view.rows, &view.library, filter, list.mapped_rows()),
                )
            })
        };
        let mapped = map(&list, &view);
        list.put(view.clone(), mapped);
        assert!(matches!(list.take().rows, Some(RowPatch::Reset(rows)) if rows.len() == 2));

        // The same rows again map nothing, and update only the head; so does a new revision that
        // shares the rows (the actor rebuilds the rows' `Arc` for each scan).
        assert_eq!(list.wants_rows(&view), None);
        let revised = ModeView {
            manifest_rev: view.manifest_rev + 1,
            ..view.clone()
        };
        assert_eq!(list.wants_rows(&revised), None);
        list.put(view.clone(), None);
        let update = list.take();
        assert!(update.head.is_some() && update.rows.is_none());

        // Two publications before a take: the second patches against the model, not the first.
        // A rescan with a new revision keeps the rows with the same ids in this directory.
        let mut first = (*view.rows).clone();
        first[0].label = "Done".into();
        view.rows = Arc::new(first);
        let mapped = map(&list, &view);
        list.put(view.clone(), mapped);
        assert_eq!(list.mapped_rows()[0].label, "Done");
        let mut second = (*view.rows).clone();
        second[0].label = "Queued".into();
        second[1].label = "Failed".into();
        view.manifest_rev += 1;
        view.rows = Arc::new(second);
        let mapped = map(&list, &view);
        list.put(view.clone(), mapped);
        assert!(
            matches!(list.take().rows, Some(RowPatch::Rows(rows)) if rows.iter().map(|(i, _)| *i).collect::<Vec<_>>() == [1])
        );

        // A filter change patches the rows it hides, and the shown neighbours' links (Tab's way),
        // and the filter a mapping raced with is redone.
        list.filter = QueueFilter::Done;
        let remapped = map_rows(
            &view.rows,
            &view.library,
            QueueFilter::Done,
            list.mapped_rows(),
        );
        // Mapped with a filter that changed since: dropped, the newer remap stages its own.
        assert!(!list.put_filtered(&view, QueueFilter::All, remapped.clone()));
        assert!(list.put_filtered(&view, QueueFilter::Done, remapped));
        let update = list.take();
        assert_eq!(update.head.map(|head| head.filter), Some(QueueFilter::Done));
        assert!(
            matches!(update.rows, Some(RowPatch::Rows(rows)) if rows.iter().map(|(i, r)| (*i, r.shown, r.prev)).collect::<Vec<_>>() == [(0, false, -1), (1, true, -1)])
        );
        view.rows = Arc::new((*view.rows).clone());
        list.put(
            view.clone(),
            Some((
                QueueFilter::All,
                map_rows(
                    &view.rows,
                    &view.library,
                    QueueFilter::All,
                    list.mapped_rows(),
                ),
            )),
        );
        assert!(matches!(list.take().rows, Some(RowPatch::Rows(rows)) if rows.is_empty()));

        // A remap of a view whose rows a newer publication replaced is stale: it stages nothing,
        // or the old rows would stay under the new head.
        let old = view.clone();
        view.rows = Arc::new(vec![row("c", ".", Some(Bucket::Todo))]);
        let mapped = map(&list, &view);
        list.put(view.clone(), mapped);
        list.take();
        let filter = list.filter();
        let stale = map_rows(&old.rows, &old.library, filter, list.mapped_rows());
        assert!(!list.put_filtered(&old, filter, stale));
        assert!(list.take().rows.is_none());

        // The same row ids in another directory still replace the model.
        let old = view.clone();
        view.directory = Some(DirectoryIdentity::from_display_canonical("/media/Other"));
        let mapped = map(&list, &view);
        assert!(mapped.is_some());
        list.put(view, mapped);
        let stale = map_rows(&old.rows, &old.library, filter, list.mapped_rows());
        assert!(!list.put_filtered(&old, filter, stale));
        let update = list.take();
        assert!(update.to_top);
        assert!(matches!(update.rows, Some(RowPatch::Reset(_))));
    }

    /// A card that replaces the rows puts the list at the top once, not again on every
    /// publication while it shows.
    #[test]
    fn a_card_scrolls_to_the_top_once() {
        let mut view = ViewState::new(None).remux;
        view.rows = Arc::new(vec![row("a", ".", Some(Bucket::Todo))]);
        view.directory = Some(DirectoryIdentity::from_display_canonical("/a"));
        view.empty = None;
        let mut list = ModeList::new(Mode::Remux);
        list.put(view.clone(), None);
        list.take();
        let mut to_top = |scan| {
            view.scan = scan;
            list.put(view.clone(), None);
            list.take().to_top
        };
        assert!(!to_top(ScanView::Idle));
        assert!(to_top(ScanView::Failed));
        assert!(!to_top(ScanView::Failed));
    }

    /// A Library reveal scrolls once its rows are staged, unless a filter click, the folder's own
    /// entry, a card or another folder came after it.
    #[test]
    fn a_later_filter_root_click_or_folder_cancels_a_reveal() {
        let mut view = ViewState::new(None).remux;
        view.rows = Arc::new(vec![
            row("a", ".", Some(Bucket::Todo)),
            row("b", "S2", Some(Bucket::Todo)),
        ]);
        view.directory = Some(DirectoryIdentity::from_display_canonical("/a"));
        view.empty = None;
        let mut list = ModeList::new(Mode::Remux);
        list.put(view.clone(), None);
        list.take();
        let mut revealed = |cancel: &dyn Fn(&mut ModeList, &ModeView)| {
            list.reveal("S2".into());
            cancel(&mut list, &view);
            let filter = list.filter();
            let rows = map_rows(&view.rows, &[], filter, list.mapped_rows());
            list.put_filtered(&view, filter, rows);
            list.take().reveal
        };
        assert_eq!(revealed(&|_, _| {}), Some(1));
        assert_eq!(
            revealed(&|list, _| list.set_filter(QueueFilter::Done)),
            None
        );
        assert_eq!(revealed(&|list, _| list.cancel_reveal()), None);
        // A card of another folder, scanning, while the view still names this one.
        let scanning = |list: &mut ModeList, view: &ModeView| {
            let mut card = view.clone();
            card.scan = ScanView::Scanning {
                directory: DirectoryIdentity::from_display_canonical("/c"),
            };
            list.put(card, None);
        };
        assert_eq!(revealed(&scanning), None);
        let other_folder = |list: &mut ModeList, view: &ModeView| {
            let mut other = view.clone();
            other.directory = Some(DirectoryIdentity::from_display_canonical("/b"));
            let rows = map_rows(&other.rows, &[], QueueFilter::All, list.mapped_rows());
            list.put(other, Some((QueueFilter::All, rows)));
        };
        assert_eq!(revealed(&other_folder), None);
    }
}
