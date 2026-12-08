//! In-memory projection of one running or finished job, reduced from its `JobEvent` stream.

use crate::job::DirectoryIdentity;
use mkv_core::item_id::ItemId;
use mkv_core::pipeline::{ItemOutcome, JobEvent, PipelineMode, CANCELLED_REASON, EVENT_VERSION};
use mkv_core::request::EffectiveSettings;
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStatus {
    Running,
    Completed,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemStatus {
    Queued,
    Processing,
    Completed,
    Skipped,
    Error,
    Cancelled,
    Planned,
}

impl ItemStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            ItemStatus::Completed
                | ItemStatus::Skipped
                | ItemStatus::Error
                | ItemStatus::Cancelled
                | ItemStatus::Planned
        )
    }
}

impl From<ItemOutcome> for ItemStatus {
    fn from(outcome: ItemOutcome) -> Self {
        match outcome {
            ItemOutcome::Completed => ItemStatus::Completed,
            ItemOutcome::Skipped => ItemStatus::Skipped,
            ItemOutcome::Error => ItemStatus::Error,
            ItemOutcome::Cancelled => ItemStatus::Cancelled,
            ItemOutcome::Planned => ItemStatus::Planned,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ItemSnapshot {
    pub id: String,
    pub file: String,
    pub status: ItemStatus,
    pub progress: Option<f64>,
    pub duration_sec: Option<f64>,
    pub reason: Option<String>,
    pub error: Option<String>,
    started_at: Option<Instant>,
}

impl ItemSnapshot {
    pub(crate) fn started_at(&self) -> Option<Instant> {
        self.started_at
    }
}

#[derive(Debug, Clone)]
pub struct JobSnapshot {
    pub job_id: u64,
    pub mode: PipelineMode,
    pub status: BatchStatus,
    pub input_dir: DirectoryIdentity,
    pub effective_settings: EffectiveSettings,
    pub ordered_item_ids: Vec<String>,
    pub items: HashMap<String, ItemSnapshot>,
}

impl JobSnapshot {
    pub fn begin(
        job_id: u64,
        mode: PipelineMode,
        input_dir: DirectoryIdentity,
        effective_settings: EffectiveSettings,
    ) -> Self {
        Self {
            job_id,
            mode,
            status: BatchStatus::Running,
            input_dir,
            effective_settings,
            ordered_item_ids: Vec::new(),
            items: HashMap::new(),
        }
    }

    pub fn apply(&mut self, event: &JobEvent) {
        self.apply_at(event, Instant::now());
    }

    pub fn apply_at(&mut self, event: &JobEvent, now: Instant) {
        if !matches!(event, JobEvent::BatchStart { .. }) && self.status != BatchStatus::Running {
            return;
        }
        match event {
            JobEvent::BatchStart { items, .. } => {
                self.status = BatchStatus::Running;
                self.ordered_item_ids.clear();
                self.items.clear();
                for item in items.iter().flatten() {
                    let id = item.id.to_string();
                    if self.items.contains_key(&id) {
                        continue;
                    }
                    self.ordered_item_ids.push(id.clone());
                    self.items.insert(
                        id.clone(),
                        ItemSnapshot {
                            id,
                            file: item.file.clone(),
                            status: ItemStatus::Queued,
                            progress: None,
                            duration_sec: None,
                            reason: None,
                            error: None,
                            started_at: None,
                        },
                    );
                }
            }
            JobEvent::ItemStart { id, file, .. } => {
                if let Some(item) = self.items.get_mut(id.as_str()) {
                    if !item.status.is_terminal() {
                        item.file = file.clone();
                        item.status = ItemStatus::Processing;
                        item.started_at.get_or_insert(now);
                    }
                }
            }
            JobEvent::ItemProgress { id, progress, .. } => {
                if let Some(item) = self.items.get_mut(id.as_str()) {
                    if item.status == ItemStatus::Processing && progress.is_finite() {
                        item.progress = Some(progress.clamp(0.0, 100.0));
                    }
                }
            }
            JobEvent::ItemComplete {
                id,
                file,
                status,
                reason,
                error,
                duration_sec,
                ..
            } => {
                if let Some(item) = self
                    .items
                    .get_mut(id.as_str())
                    .filter(|item| !item.status.is_terminal())
                {
                    item.file = file.clone();
                    item.status = (*status).into();
                    item.duration_sec = duration_sec.or_else(|| {
                        item.started_at.map(|started_at| {
                            now.saturating_duration_since(started_at).as_secs_f64()
                        })
                    });
                    item.reason = reason.clone();
                    item.error = error.clone();
                }
            }
            JobEvent::BatchComplete {
                success, cancelled, ..
            } => {
                let has_failed_items = self
                    .items
                    .values()
                    .any(|item| item.status == ItemStatus::Error || !item.status.is_terminal());
                self.status = terminal_status(*success, *cancelled, has_failed_items);
            }
        }
    }

    const BATCH_FAILED_ERROR: &'static str = "Batch failed";

    /// Synthesizes `ItemComplete` events for every item still queued or processing when `terminal`
    /// ends the job.
    pub fn settlement_events(&self, terminal: &JobEvent, problem: Option<&str>) -> Vec<JobEvent> {
        let JobEvent::BatchComplete {
            success, cancelled, ..
        } = terminal
        else {
            return Vec::new();
        };
        if self.status != BatchStatus::Running {
            return Vec::new();
        }
        let message = if *success {
            "Protocol error: missing completion event"
        } else {
            problem.unwrap_or(Self::BATCH_FAILED_ERROR)
        };
        let (status, reason, error) = if *cancelled {
            (
                ItemOutcome::Cancelled,
                Some(CANCELLED_REASON.to_string()),
                None,
            )
        } else {
            (ItemOutcome::Error, None, Some(message.to_string()))
        };
        self.ordered_item_ids
            .iter()
            .filter_map(|id| self.items.get(id))
            .filter(|item| !item.status.is_terminal())
            .map(|item| JobEvent::ItemComplete {
                version: EVENT_VERSION,
                id: ItemId::parse(&item.id),
                file: item.file.clone(),
                status,
                reason: reason.clone(),
                error: error.clone(),
                duration_sec: item
                    .started_at
                    .map(|started_at| started_at.elapsed().as_secs_f64()),
            })
            .collect()
    }
}

fn terminal_status(success: bool, cancelled: bool, has_failed_items: bool) -> BatchStatus {
    if cancelled {
        BatchStatus::Cancelled
    } else if success && !has_failed_items {
        BatchStatus::Completed
    } else {
        BatchStatus::Error
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::JobSnapshot;
    use crate::job::DirectoryIdentity;
    use mkv_core::item_id::ItemId;
    use mkv_core::pipeline::{BatchItemInfo, ItemOutcome, JobEvent, PipelineMode};
    use mkv_core::request::EffectiveSettings;

    pub fn effective_settings() -> EffectiveSettings {
        EffectiveSettings {
            workers: 3,
            io_jobs: 5,
            ffmpeg_threads: 2,
            bitrate: "256k".into(),
            complexity: 8,
        }
    }

    pub fn begun(job_id: u64) -> JobSnapshot {
        JobSnapshot::begin(
            job_id,
            PipelineMode::Remux,
            DirectoryIdentity::from_display_canonical("/anime"),
            effective_settings(),
        )
    }

    pub fn batch_start(ids: &[&str]) -> JobEvent {
        JobEvent::BatchStart {
            version: 1,
            total: ids.len(),
            input_dir: "/anime".into(),
            items: Some(
                ids.iter()
                    .map(|id| BatchItemInfo {
                        id: ItemId::parse(id),
                        file: format!("{id}.mkv"),
                    })
                    .collect(),
            ),
        }
    }

    pub fn item_start(id: &str) -> JobEvent {
        JobEvent::ItemStart {
            version: 1,
            id: ItemId::parse(id),
            file: format!("{id}.mkv"),
        }
    }

    pub fn item_progress(id: &str, progress: f64) -> JobEvent {
        JobEvent::ItemProgress {
            version: 1,
            id: ItemId::parse(id),
            file: format!("{id}.mkv"),
            progress,
        }
    }

    pub fn item_complete(id: &str, duration_sec: f64) -> JobEvent {
        JobEvent::ItemComplete {
            version: 1,
            id: ItemId::parse(id),
            file: format!("{id}.mkv"),
            status: ItemOutcome::Completed,
            reason: None,
            error: None,
            duration_sec: Some(duration_sec),
        }
    }

    pub fn batch_complete(success: bool, cancelled: bool) -> JobEvent {
        JobEvent::BatchComplete {
            version: 1,
            success,
            cancelled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn test_snapshot_lifecycle_and_duplicate_completion_guard() {
        let mut snap = begun(10);
        snap.apply(&batch_start(&["ep1"]));
        assert_eq!(snap.status, BatchStatus::Running);
        assert_eq!(snap.ordered_item_ids, ["ep1"]);

        snap.apply(&item_start("ep1"));
        snap.apply(&item_progress("ep1", 50.0));
        assert_eq!(snap.items["ep1"].status, ItemStatus::Processing);
        assert_eq!(snap.items["ep1"].progress, Some(50.0));

        snap.apply(&item_complete("ep1", 42.5));
        assert_eq!(snap.items["ep1"].status, ItemStatus::Completed);
        assert_eq!(snap.items["ep1"].duration_sec, Some(42.5));

        // Duplicate or late events after terminal do not overwrite item state.
        snap.apply(&item_start("ep1"));
        assert_eq!(snap.items["ep1"].status, ItemStatus::Completed);

        snap.apply(&batch_complete(true, false));
        assert_eq!(snap.status, BatchStatus::Completed);
    }

    #[test]
    fn test_settlement_closes_open_items_for_cancel_and_error() {
        let mut snap = begun(1);
        snap.apply(&batch_start(&["ep1", "ep2", "ep3"]));
        snap.apply(&item_start("ep1"));
        snap.apply(&item_complete("ep1", 2.0));
        snap.apply(&item_start("ep2"));

        let cancel_events = snap.settlement_events(&batch_complete(false, true), None);
        assert_eq!(cancel_events.len(), 2);
        for event in &cancel_events {
            snap.apply(event);
        }
        snap.apply(&batch_complete(false, true));
        assert_eq!(snap.status, BatchStatus::Cancelled);
        assert_eq!(snap.items["ep2"].status, ItemStatus::Cancelled);
        assert_eq!(snap.items["ep3"].status, ItemStatus::Cancelled);
        assert!(snap.items["ep2"].duration_sec.is_some());
        assert!(snap.items["ep3"].duration_sec.is_none());

        // Error settlement carries the problem text and fails a batch even if terminal said success.
        let mut snap = begun(2);
        snap.apply(&batch_start(&["ep1"]));
        let err_events = snap.settlement_events(&batch_complete(false, false), Some("disk full"));
        assert_eq!(err_events.len(), 1);
        snap.apply(&err_events[0]);
        snap.apply(&batch_complete(false, false));
        assert_eq!(snap.status, BatchStatus::Error);
        assert_eq!(snap.items["ep1"].error.as_deref(), Some("disk full"));
    }
}
