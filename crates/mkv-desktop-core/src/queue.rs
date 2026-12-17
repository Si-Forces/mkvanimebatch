//! Per-mode queue model: accepted inspection manifest, selection, order, and track assignments.

use crate::job::DirectoryIdentity;
use crate::presentation::{
    bucket, failed_meta, inspected_meta, job_only_meta, one_line, status_label, status_tone,
    Bucket, Tone,
};
use crate::snapshot::{ItemSnapshot, ItemStatus, JobSnapshot};
use mkv_core::assets::{MatchedSubtitles, SubIndex};
use mkv_core::manifest::{InspectionManifest, ManifestItem};
use mkv_core::request::TrackAssignment;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub release: String,
    pub in_manifest: bool,
    pub selected: bool,
    pub status: ItemStatus,
    pub progress: Option<f64>,
    pub participant: bool,
    pub label: String,
    pub tone: Tone,
    pub meta: String,
    pub meta_error: bool,
    pub bucket: Option<Bucket>,
}

#[cfg(test)]
impl Row {
    pub(crate) fn test(id: &str) -> Self {
        Row {
            id: id.into(),
            name: id.into(),
            release: ".".into(),
            in_manifest: true,
            selected: true,
            status: ItemStatus::Queued,
            progress: None,
            participant: false,
            label: "Queued".into(),
            tone: Tone::Mute,
            meta: String::new(),
            meta_error: false,
            bucket: Some(Bucket::Todo),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetaInputs {
    pub remux: bool,
    pub bitrate: String,
    pub assets_dir: String,
}

#[derive(Debug, Default)]
pub struct Queue {
    manifest: Option<InspectionManifest>,
    directory: Option<DirectoryIdentity>,
    index: HashMap<String, usize>,
    matched_subs: Vec<MatchedSubtitles>,
    selected: HashSet<String>,
    order: Vec<String>,
    assignments: BTreeMap<String, TrackAssignment>,
}

impl Queue {
    pub fn directory(&self) -> Option<&DirectoryIdentity> {
        self.directory.as_ref()
    }

    pub fn assignments(&self) -> &BTreeMap<String, TrackAssignment> {
        &self.assignments
    }

    pub fn release_candidates(&self, release: &str) -> &[String] {
        let Some(manifest) = self.manifest.as_ref() else {
            return &[];
        };
        if manifest.items.is_empty() || release.is_empty() {
            return &[];
        }
        manifest
            .subtitle_candidates
            .get(release)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn entry(&self, id: &str) -> Option<&ManifestItem> {
        let at = *self.index.get(id)?;
        self.manifest.as_ref()?.items.get(at)
    }

    pub fn matched_subtitles(&self, id: &str) -> Option<&MatchedSubtitles> {
        let at = *self.index.get(id)?;
        self.matched_subs.get(at)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.index.contains_key(id)
    }

    pub fn selected_ids(&self) -> Vec<&str> {
        self.order
            .iter()
            .filter(|id| self.selected.contains(*id))
            .map(String::as_str)
            .collect()
    }

    /// Accepts `manifest` for `directory`. A rescan of the same directory preserves order,
    /// selection, and track assignments for surviving items and appends new items unselected.
    pub fn accept(&mut self, manifest: InspectionManifest, directory: DirectoryIdentity) {
        let preserve = self.directory.as_ref() == Some(&directory);
        let mut index = HashMap::with_capacity(manifest.items.len());
        let mut found = Vec::with_capacity(manifest.items.len());
        for (position, item) in manifest.items.iter().enumerate() {
            let id = item.id.to_string();
            if index.insert(id.clone(), position).is_none() {
                found.push(id);
            }
        }
        if preserve {
            let mut order: Vec<String> = self
                .order
                .iter()
                .filter(|id| index.contains_key(*id))
                .cloned()
                .collect();
            let kept: HashSet<&str> = order.iter().map(String::as_str).collect();
            let new_items: Vec<String> = found
                .into_iter()
                .filter(|id| !kept.contains(id.as_str()))
                .collect();
            order.extend(new_items);
            self.selected.retain(|id| index.contains_key(id));
            self.assignments.retain(|id, _| index.contains_key(id));
            self.order = order;
            self.index = index;
        } else {
            self.selected = found.iter().cloned().collect();
            self.order = found;
            self.index = index;
            self.assignments.clear();
        }
        let sub_indices: HashMap<&str, SubIndex> = manifest
            .subtitle_candidates
            .iter()
            .filter(|(release, candidates)| !release.is_empty() && !candidates.is_empty())
            .map(|(release, candidates)| (release.as_str(), SubIndex::from_candidates(candidates)))
            .collect();
        self.matched_subs = manifest
            .items
            .iter()
            .map(|item| {
                sub_indices
                    .get(item.release.as_str())
                    .map(|idx| idx.match_episode(&item.name, &item.release))
                    .unwrap_or_default()
            })
            .collect();
        drop(sub_indices);
        self.manifest = Some(manifest);
        self.directory = Some(directory);
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn set_selected(&mut self, id: &str, selected: bool) -> bool {
        if !self.index.contains_key(id) {
            return false;
        }
        if selected {
            self.selected.insert(id.to_string())
        } else {
            self.selected.remove(id)
        }
    }

    pub fn set_all_selected(&mut self, selected: bool) -> bool {
        let next: HashSet<String> = if selected {
            self.order.iter().cloned().collect()
        } else {
            HashSet::new()
        };
        let changed = next != self.selected;
        self.selected = next;
        changed
    }

    pub fn reorder(&mut self, id: &str, direction: Direction) -> bool {
        let Some(at) = self.order.iter().position(|candidate| candidate == id) else {
            return false;
        };
        let target = match direction {
            Direction::Up => at.checked_sub(1),
            Direction::Down => Some(at + 1).filter(|&t| t < self.order.len()),
        };
        let Some(target) = target else {
            return false;
        };
        self.order.swap(at, target);
        true
    }

    pub fn assign(&mut self, assignment: TrackAssignment) -> bool {
        if !self.index.contains_key(&assignment.target_video) {
            return false;
        }
        self.assignments
            .insert(assignment.target_video.clone(), assignment);
        true
    }

    pub fn clear_assignment(&mut self, id: &str) -> bool {
        self.assignments.remove(id).is_some()
    }

    /// Builds presented rows in queue order, overlaying `job`'s progress and appending any
    /// job-only participants not present in the manifest.
    pub fn rows(&self, job: Option<&JobSnapshot>, inputs: &MetaInputs, now: Instant) -> Vec<Row> {
        let no_subs = MatchedSubtitles::default();
        let job_item = |id: &str| job.and_then(|job| job.items.get(id));
        let mut rows: Vec<Row> = self
            .order
            .iter()
            .map(|id| {
                let at = self.index.get(id).copied();
                let entry = at.and_then(|at| self.manifest.as_ref()?.items.get(at));
                let selected = self.selected.contains(id);
                let base = entry.map(|entry| {
                    let (meta, meta_error) = match entry.inspection_error.as_deref() {
                        Some(error) if !error.is_empty() => {
                            (format!("Inspection failed: {error}"), true)
                        }
                        _ => {
                            let subs = at
                                .and_then(|at| self.matched_subs.get(at))
                                .unwrap_or(&no_subs);
                            let assignment = self
                                .assignments
                                .get(id)
                                .map(|a| a.asset_path.to_string_lossy());
                            let meta = inspected_meta(
                                inputs.remux,
                                &entry.metadata,
                                subs,
                                assignment.as_deref(),
                                &inputs.bitrate,
                                &inputs.assets_dir,
                            );
                            (meta, false)
                        }
                    };
                    (
                        entry.name.as_str(),
                        entry.release.as_str(),
                        meta,
                        meta_error,
                    )
                });
                present(id, true, selected, base, job_item(id), now)
            })
            .collect();

        if let Some(job) = job {
            for id in &job.ordered_item_ids {
                if !self.index.contains_key(id) {
                    rows.push(present(id, false, true, None, job_item(id), now));
                }
            }
        }
        rows
    }
}

fn present(
    id: &str,
    in_manifest: bool,
    selected: bool,
    base: Option<(&str, &str, String, bool)>,
    item: Option<&ItemSnapshot>,
    now: Instant,
) -> Row {
    let status = item.map_or(ItemStatus::Queued, |i| i.status);
    let progress = item
        .filter(|_| status == ItemStatus::Processing)
        .and_then(|i| i.progress);
    let elapsed = item
        .and_then(ItemSnapshot::started_at)
        .map(|started| now.saturating_duration_since(started));
    let duration_sec = item.and_then(|i| i.duration_sec);
    let reason = item.and_then(|i| i.reason.as_deref());
    let error = item.and_then(|i| i.error.as_deref());
    let (name, release, base_meta, base_error) = match base {
        Some((name, release, meta, meta_error)) => (name, release, Some(meta), meta_error),
        None => (item.map_or(id, |i| i.file.as_str()), "", None, false),
    };
    let (meta, meta_error) = match base_meta {
        Some(_) if status == ItemStatus::Error => (failed_meta(error), true),
        Some(meta) => (one_line(&meta), base_error),
        None => (
            job_only_meta(status, duration_sec, reason, error),
            status == ItemStatus::Error,
        ),
    };
    Row {
        id: id.into(),
        name: name.into(),
        release: release.into(),
        in_manifest,
        selected,
        status,
        progress,
        participant: item.is_some(),
        label: status_label(status, progress, elapsed, duration_sec),
        tone: status_tone(status),
        meta,
        meta_error,
        bucket: bucket(status, selected),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use mkv_core::item_id::ItemId;
    use mkv_core::manifest::{InspectionManifest, InspectionMetadata, ManifestItem};
    use std::collections::BTreeMap;

    pub fn manifest_of(ids: &[&str]) -> InspectionManifest {
        InspectionManifest {
            version: 2,
            items: ids
                .iter()
                .map(|id| ManifestItem {
                    id: ItemId::parse(id),
                    name: format!("{id}.mkv"),
                    release: ".".into(),
                    metadata: InspectionMetadata::default(),
                    inspection_error: None,
                })
                .collect(),
            subtitle_candidates: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::manifest_of;
    use super::*;
    use crate::snapshot::test_support::{batch_start, begun, item_start};

    fn dir(path: &str) -> DirectoryIdentity {
        DirectoryIdentity::from_display_canonical(path)
    }

    fn sub(id: &str) -> TrackAssignment {
        TrackAssignment {
            target_video: id.into(),
            asset_path: format!("/subs/{id}.ass").into(),
            track_type: Default::default(),
            language: None,
            title: None,
            offset_ms: None,
        }
    }

    #[test]
    fn test_accept_rescan_preserves_order_selection_and_assignments() {
        let mut queue = Queue::default();
        queue.accept(manifest_of(&["ep1", "ep2", "ep3"]), dir("/anime"));
        assert!(queue.reorder("ep3", Direction::Up));
        assert!(queue.set_selected("ep2", false));
        assert!(queue.assign(sub("ep1")));
        assert!(queue.assign(sub("ep2")));

        // Same directory rescan drops ep2, keeps ep1/ep3 order & selection, appends ep4 unselected.
        queue.accept(manifest_of(&["ep1", "ep3", "ep4"]), dir("/anime"));
        assert_eq!(queue.selected_ids(), ["ep1", "ep3"]);
        assert_eq!(queue.order, ["ep1", "ep3", "ep4"]);
        assert!(queue.assignments().contains_key("ep1"));
        assert!(!queue.assignments().contains_key("ep2"));

        // Different directory resets everything and selects all.
        queue.accept(manifest_of(&["ep9"]), dir("/other"));
        assert_eq!(queue.selected_ids(), ["ep9"]);
        assert!(queue.assignments().is_empty());
    }

    #[test]
    fn test_rows_overlay_job_snapshot_and_append_job_only_items() {
        let mut queue = Queue::default();
        queue.accept(manifest_of(&["ep1", "ep2"]), dir("/anime"));
        let mut snap = begun(1);
        snap.apply(&batch_start(&["ep1", "extra"]));
        snap.apply(&item_start("ep1"));

        let rows = queue.rows(Some(&snap), &MetaInputs::default(), Instant::now());
        assert_eq!(rows.len(), 3);
        assert_eq!(
            (rows[0].id.as_str(), rows[0].status, rows[0].participant),
            ("ep1", ItemStatus::Processing, true)
        );
        assert_eq!(
            (rows[1].id.as_str(), rows[1].status, rows[1].participant),
            ("ep2", ItemStatus::Queued, false)
        );
        assert_eq!(
            (
                rows[2].id.as_str(),
                rows[2].in_manifest,
                rows[2].participant
            ),
            ("extra", false, true)
        );
    }
}
