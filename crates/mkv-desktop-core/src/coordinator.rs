//! Job phase and preflight check turning a captured queue selection into a launchable batch.

use crate::job::DirectoryIdentity;
use crate::queue::Queue;
use mkv_core::pipeline::PipelineMode;
use mkv_core::request::TrackAssignment;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Starting,
    Running,
    Stopping,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Captured {
    pub directory: Option<DirectoryIdentity>,
    pub selected: Vec<String>,
    pub assignments: BTreeMap<String, TrackAssignment>,
}

impl Captured {
    pub fn of(queue: &Queue) -> Self {
        Self {
            directory: queue.directory().cloned(),
            selected: queue
                .selected_ids()
                .into_iter()
                .map(str::to_string)
                .collect(),
            assignments: queue.assignments().clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub selected_items: Vec<String>,
    pub assignments: Option<Vec<TrackAssignment>>,
}

/// Checks `captured` (taken before the forced scan) against `queue` (after it).
/// Same directory runs the captured selection and refuses if any selected item disappeared;
/// a different directory runs everything the scan found.
pub fn preflight(mode: PipelineMode, captured: &Captured, queue: &Queue) -> Result<Batch, String> {
    let same = captured.directory.is_some() && captured.directory.as_ref() == queue.directory();
    let selected: Vec<String> = if same {
        captured.selected.clone()
    } else {
        queue
            .selected_ids()
            .into_iter()
            .map(str::to_string)
            .collect()
    };
    if selected.is_empty() {
        return Err("No episodes selected in queue.".into());
    }
    if same {
        let missing: Vec<&str> = selected
            .iter()
            .map(String::as_str)
            .filter(|id| !queue.contains(id))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "Selected episodes disappeared from the input directory: {}. Change the queue selection to continue; job was not started.",
                missing.join(", ")
            ));
        }
    }
    let assignments = (mode == PipelineMode::Remux)
        .then(|| {
            let source = if same {
                &captured.assignments
            } else {
                queue.assignments()
            };
            let selected: HashSet<&str> = selected.iter().map(String::as_str).collect();
            source
                .values()
                .filter(|a| {
                    queue.contains(&a.target_video) && selected.contains(a.target_video.as_str())
                })
                .cloned()
                .collect::<Vec<_>>()
        })
        .filter(|assignments| !assignments.is_empty());
    Ok(Batch {
        selected_items: selected,
        assignments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::test_support::manifest_of;

    fn subtitle(id: &str) -> TrackAssignment {
        TrackAssignment {
            target_video: id.into(),
            asset_path: format!("/subs/{id}.ass").into(),
            track_type: Default::default(),
            language: None,
            title: None,
            offset_ms: None,
        }
    }

    fn scanned(directory: &str, ids: &[&str]) -> Queue {
        let mut queue = Queue::default();
        queue.accept(
            manifest_of(ids),
            DirectoryIdentity::from_display_canonical(directory),
        );
        queue
    }

    #[test]
    fn test_preflight_same_directory_vs_new_directory_and_missing_item() {
        let mut queue = scanned("/anime", &["ep1", "ep2", "ep3"]);
        queue.set_selected("ep3", false);
        queue.assign(subtitle("ep1"));
        queue.assign(subtitle("ep3"));
        let captured = Captured::of(&queue);

        let batch = preflight(PipelineMode::Remux, &captured, &queue).unwrap();
        assert_eq!(batch.selected_items, ["ep1", "ep2"]);
        assert_eq!(batch.assignments, Some(vec![subtitle("ep1")]));
        assert_eq!(
            preflight(PipelineMode::Extract, &captured, &queue)
                .unwrap()
                .assignments,
            None
        );

        // Different directory runs all newly discovered items without old assignments.
        let other = scanned("/other", &["ep9"]);
        let batch = preflight(PipelineMode::Remux, &captured, &other).unwrap();
        assert_eq!(batch.selected_items, ["ep9"]);
        assert_eq!(batch.assignments, None);

        // Disappearing selected item refuses the run.
        let mut shrunk = scanned("/anime", &["ep1", "ep2"]);
        let cap = Captured::of(&shrunk);
        shrunk.accept(
            manifest_of(&["ep1"]),
            DirectoryIdentity::from_display_canonical("/anime"),
        );
        let err = preflight(PipelineMode::Remux, &cap, &shrunk).unwrap_err();
        assert!(err.contains("ep2"), "{err}");

        // Empty selection refuses the run.
        let mut empty = scanned("/anime", &["ep1"]);
        empty.set_all_selected(false);
        assert_eq!(
            preflight(PipelineMode::Remux, &Captured::of(&empty), &empty),
            Err("No episodes selected in queue.".into())
        );
    }
}
