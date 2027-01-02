//! App-wide language choices, separate from each mode's live settings draft.

use crate::presentation::language_text;
use mkv_core::domain::lang_label;
use mkv_core::language::{canonical, matching_languages, named, LanguagePreferences};

const WARN_STARTUP_CORRUPT: &str = "Saved language preferences could not be read. Using defaults for this session. Saving in Settings will overwrite the file.";
const WARN_STARTUP_READ: &str =
    "Saved language preferences could not be read. Using defaults for this session.";
const WARN_SAVE_FAILED: &str =
    "Could not save language preferences. Changes apply for this session only.";
const WARN_READ_FAILED: &str =
    "Could not read saved language preferences. Changes apply for this session only.";
const WARN_CORRUPT_DISCOVERED: &str = "Saved language preferences are corrupt and were left intact. Changes apply for this session only. Saving again in Settings will overwrite the file.";
const WARN_SETUP_CORRUPT: &str = "Saved language preferences are corrupt and were left intact. Using defaults for this session. Saving in Settings will overwrite the file.";
const WARN_SETUP_READ: &str =
    "Could not read saved language preferences. Using defaults for this session.";
const WARN_SETUP_SAVE_FAILED: &str =
    "Could not save language preferences. Using defaults for this session.";

/// Result of reading the persisted `languages` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LanguageFile {
    /// File does not exist.
    Absent,
    /// Valid three-line canonical preferences.
    Valid(LanguagePreferences),
    /// Readable bytes with invalid UTF-8 or invalid preference data.
    Corrupt,
    /// OS-level read error (never authorizes overwriting the file).
    ReadError(String),
}

/// Failure during a locked language preferences transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LanguageCommitError {
    /// Acquiring the exclusive `languages.lock` failed (timeout or OS error).
    Lock(String),
    /// Replacing the `languages` file failed after reading `read`.
    Write { read: LanguageFile, error: String },
}

/// Runs `plan` while holding the exclusive OS lock on `languages.lock`.
///
/// The host rereads `languages`, passes it to `plan`, and writes the returned preferences
/// atomically if `Some`.
pub type CommitLanguages = Box<
    dyn Fn(
            &mut dyn FnMut(LanguageFile) -> Option<LanguagePreferences>,
        ) -> Result<(), LanguageCommitError>
        + Send
        + Sync,
>;

/// What the host read at startup and how it commits later locked read-merge-write saves.
pub struct LanguageStore {
    pub loaded: LanguageFile,
    pub commit: CommitLanguages,
}

/// User's chosen resolution for a conflicting field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictResolution {
    UseSaved,
    KeepMine,
}

/// Conflict shown for one field (`video`, `audio`, or `subtitle`) in the open dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldConflict {
    /// Saved choice shown to the user when the conflict was detected.
    pub saved: Option<String>,
    /// Preserved resolution across rechecks, if still valid.
    pub resolution: Option<ConflictResolution>,
}

/// Explicit resolution decision submitted for one field on Save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldDecision {
    UseSaved { shown_saved: Option<String> },
    KeepMine { authorized_saved: Option<String> },
}

/// Payload for `Intent::SaveLanguages`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanguageSaveRequest {
    pub chosen: LanguagePreferences,
    pub decisions: [Option<FieldDecision>; 3],
}

impl From<LanguagePreferences> for LanguageSaveRequest {
    fn from(chosen: LanguagePreferences) -> Self {
        Self {
            chosen,
            decisions: [None, None, None],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LanguageView {
    pub active: LanguagePreferences,
    /// No choices have been saved yet.
    pub setup: bool,
    /// First-launch setup has revealed saved preferences from another instance.
    pub setup_has_saved: bool,
    /// A save or setup dismissal is currently running off-thread.
    pub pending: bool,
    /// Monotonic counter bumped each time a save or setup dismissal settles.
    pub settled_seq: u64,
    /// Whether the latest settled operation closed the dialog.
    pub close_dialog: bool,
    /// Active conflicts for `[video, audio, subtitle]`.
    pub conflicts: [Option<FieldConflict>; 3],
    pub warning: Option<String>,
}

impl LanguageView {
    pub fn summary(&self) -> String {
        let name =
            |code: &Option<String>, default| code.as_deref().map_or(default, lang_label).to_owned();
        format!(
            "Video {}  ·  Audio {}  ·  Subtitles {}",
            name(&self.active.video, "Keep original"),
            name(&self.active.audio, "Automatic"),
            name(&self.active.subtitle, "Automatic"),
        )
    }
}

/// Per-field retry state kept across session-only failures until the user edits that field or
/// adoption succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RetryField {
    FollowSaved {
        shown: Option<String>,
    },
    KeepMine {
        authorized_saved: Option<String>,
        local: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum LanguageOp {
    Save(LanguageSaveRequest),
    DismissSetup,
}

/// Desktop Core's internal language-preference state machine (ADR-0019).
#[derive(Clone, Debug)]
pub(crate) struct LanguageState {
    view: LanguageView,
    baseline: LanguagePreferences,
    retry: [Option<RetryField>; 3],
    allow_corrupt_replace: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct LanguageSnapshot {
    baseline: LanguagePreferences,
    conflicts: [Option<FieldConflict>; 3],
    retry: [Option<RetryField>; 3],
    setup: bool,
    allow_corrupt_replace: bool,
}

#[derive(Debug)]
pub(crate) enum LanguageSettled {
    Adopted(LanguagePreferences),
    Conflict {
        conflicts: [Option<FieldConflict>; 3],
        setup_has_saved: bool,
    },
    SessionOnly {
        active: LanguagePreferences,
        retry: [Option<RetryField>; 3],
        warning: &'static str,
        allow_corrupt_replace: bool,
    },
    DismissFailed {
        warning: &'static str,
        allow_corrupt_replace: bool,
    },
}

pub(crate) struct SettleResult {
    pub(crate) saved_or_adopted: bool,
    pub(crate) refresh_previews: bool,
}

enum FieldMerge {
    Merged {
        value: Option<String>,
        preserved: Option<FieldConflict>,
    },
    Conflict(FieldConflict),
}

impl LanguageState {
    pub(crate) fn load(store: &LanguageStore) -> Self {
        let (active, setup, allow_corrupt_replace, warning) = match &store.loaded {
            LanguageFile::Absent => (LanguagePreferences::default(), true, false, None),
            LanguageFile::Valid(prefs) => (prefs.clone(), false, false, None),
            LanguageFile::Corrupt => (
                LanguagePreferences::default(),
                false,
                true,
                Some(WARN_STARTUP_CORRUPT.into()),
            ),
            LanguageFile::ReadError(_) => (
                LanguagePreferences::default(),
                false,
                false,
                Some(WARN_STARTUP_READ.into()),
            ),
        };
        Self {
            baseline: active.clone(),
            view: LanguageView {
                active,
                setup,
                warning,
                ..LanguageView::default()
            },
            retry: [None, None, None],
            allow_corrupt_replace,
        }
    }

    pub(crate) fn view(&self) -> &LanguageView {
        &self.view
    }

    pub(crate) fn active(&self) -> &LanguagePreferences {
        &self.view.active
    }

    pub(crate) fn pending(&self) -> bool {
        self.view.pending
    }

    pub(crate) fn begin(&mut self) -> LanguageSnapshot {
        self.view.pending = true;
        LanguageSnapshot {
            baseline: self.baseline.clone(),
            conflicts: self.view.conflicts.clone(),
            retry: self.retry.clone(),
            setup: self.view.setup,
            allow_corrupt_replace: self.allow_corrupt_replace,
        }
    }

    pub(crate) fn dismiss_warning(&mut self) -> bool {
        self.view.warning.take().is_some()
    }

    pub(crate) fn clear_conflicts(&mut self) -> bool {
        let had = self.view.conflicts.iter().any(Option::is_some);
        self.view.conflicts = [None, None, None];
        had
    }

    pub(crate) fn apply(&mut self, settled: LanguageSettled) -> SettleResult {
        self.view.pending = false;
        self.view.settled_seq += 1;
        match settled {
            LanguageSettled::Adopted(prefs) => {
                self.view.active = prefs.clone();
                self.baseline = prefs;
                self.retry = [None, None, None];
                self.view.conflicts = [None, None, None];
                self.view.setup = false;
                self.view.setup_has_saved = false;
                self.view.warning = None;
                self.view.close_dialog = true;
                self.allow_corrupt_replace = false;
                SettleResult {
                    saved_or_adopted: true,
                    refresh_previews: true,
                }
            }
            LanguageSettled::Conflict {
                conflicts,
                setup_has_saved,
            } => {
                self.view.conflicts = conflicts;
                self.view.setup_has_saved |= setup_has_saved;
                self.view.close_dialog = false;
                self.allow_corrupt_replace = false;
                SettleResult {
                    saved_or_adopted: false,
                    refresh_previews: false,
                }
            }
            LanguageSettled::SessionOnly {
                active,
                retry,
                warning,
                allow_corrupt_replace,
            } => {
                self.view.active = active;
                self.retry = retry;
                self.view.conflicts = [None, None, None];
                self.view.setup = false;
                self.view.setup_has_saved = false;
                self.view.warning = Some(warning.into());
                self.view.close_dialog = true;
                self.allow_corrupt_replace = allow_corrupt_replace;
                SettleResult {
                    saved_or_adopted: false,
                    refresh_previews: true,
                }
            }
            LanguageSettled::DismissFailed {
                warning,
                allow_corrupt_replace,
            } => {
                self.view.active = LanguagePreferences::default();
                self.baseline = LanguagePreferences::default();
                self.retry = [None, None, None];
                self.view.conflicts = [None, None, None];
                self.view.setup = false;
                self.view.setup_has_saved = false;
                self.view.warning = Some(warning.into());
                self.view.close_dialog = true;
                self.allow_corrupt_replace = allow_corrupt_replace;
                SettleResult {
                    saved_or_adopted: false,
                    refresh_previews: true,
                }
            }
        }
    }
}

impl LanguageSnapshot {
    pub(crate) fn commit(self, op: LanguageOp, store: &LanguageStore) -> LanguageSettled {
        let mut planned = None;
        let result = (store.commit)(&mut |file| {
            let (outcome, to_write) = self.plan(&op, file);
            planned = Some(outcome);
            to_write
        });
        match result {
            Ok(()) => planned.unwrap_or_else(|| self.on_failure(&op, None)),
            Err(LanguageCommitError::Lock(_)) => self.on_failure(&op, None),
            Err(LanguageCommitError::Write { read, .. }) => self.on_failure(&op, Some(read)),
        }
    }

    fn plan(
        &self,
        op: &LanguageOp,
        file: LanguageFile,
    ) -> (LanguageSettled, Option<LanguagePreferences>) {
        match op {
            LanguageOp::DismissSetup => self.plan_dismiss(file),
            LanguageOp::Save(req) => self.plan_save(req, file),
        }
    }

    fn plan_dismiss(&self, file: LanguageFile) -> (LanguageSettled, Option<LanguagePreferences>) {
        match file {
            LanguageFile::Absent => {
                let defaults = LanguagePreferences::default();
                (LanguageSettled::Adopted(defaults.clone()), Some(defaults))
            }
            LanguageFile::Valid(saved) => (LanguageSettled::Adopted(saved), None),
            LanguageFile::Corrupt => (
                LanguageSettled::DismissFailed {
                    warning: WARN_SETUP_CORRUPT,
                    allow_corrupt_replace: true,
                },
                None,
            ),
            LanguageFile::ReadError(_) => (
                LanguageSettled::DismissFailed {
                    warning: WARN_SETUP_READ,
                    allow_corrupt_replace: self.allow_corrupt_replace,
                },
                None,
            ),
        }
    }

    fn plan_save(
        &self,
        req: &LanguageSaveRequest,
        file: LanguageFile,
    ) -> (LanguageSettled, Option<LanguagePreferences>) {
        match file {
            LanguageFile::Valid(saved) => self.merge_valid(req, &saved),
            LanguageFile::Absent => {
                let recreated = self.submitted_without_file(req);
                (LanguageSettled::Adopted(recreated.clone()), Some(recreated))
            }
            LanguageFile::Corrupt if self.allow_corrupt_replace => {
                let repaired = self.submitted_without_file(req);
                (LanguageSettled::Adopted(repaired.clone()), Some(repaired))
            }
            LanguageFile::Corrupt => (
                self.session_only(req, None, WARN_CORRUPT_DISCOVERED, true),
                None,
            ),
            LanguageFile::ReadError(_) => (
                self.session_only(req, None, WARN_READ_FAILED, self.allow_corrupt_replace),
                None,
            ),
        }
    }

    fn merge_valid(
        &self,
        req: &LanguageSaveRequest,
        saved: &LanguagePreferences,
    ) -> (LanguageSettled, Option<LanguagePreferences>) {
        let local = to_array(&req.chosen);
        let base = to_array(&self.baseline);
        let disk = to_array(saved);

        let outcomes = std::array::from_fn(|i| {
            self.merge_field(i, &local[i], &base[i], &disk[i], req.decisions[i].as_ref())
        });
        if outcomes
            .iter()
            .any(|outcome| matches!(outcome, FieldMerge::Conflict(_)))
        {
            let conflicts = outcomes.map(|outcome| match outcome {
                FieldMerge::Conflict(conflict) => Some(conflict),
                FieldMerge::Merged { preserved, .. } => preserved,
            });
            return (
                LanguageSettled::Conflict {
                    conflicts,
                    setup_has_saved: self.setup,
                },
                None,
            );
        }

        let merged = from_array(outcomes.map(|outcome| match outcome {
            FieldMerge::Merged { value, .. } => value,
            FieldMerge::Conflict(_) => unreachable!(),
        }));
        (LanguageSettled::Adopted(merged.clone()), Some(merged))
    }

    fn merge_field(
        &self,
        index: usize,
        local: &Option<String>,
        base: &Option<String>,
        disk: &Option<String>,
        decision: Option<&FieldDecision>,
    ) -> FieldMerge {
        if let Some(decision) = decision {
            return match decision {
                FieldDecision::UseSaved { .. } => FieldMerge::Merged {
                    value: disk.clone(),
                    preserved: Some(FieldConflict {
                        saved: disk.clone(),
                        resolution: Some(ConflictResolution::UseSaved),
                    }),
                },
                FieldDecision::KeepMine { authorized_saved } => {
                    revalidate_keep_mine(local, disk, authorized_saved)
                }
            };
        }

        if let Some(existing) = &self.conflicts[index] {
            if local == &existing.saved {
                let resolution = (disk != local).then_some(ConflictResolution::UseSaved);
                return FieldMerge::Merged {
                    value: disk.clone(),
                    preserved: Some(FieldConflict {
                        saved: disk.clone(),
                        resolution,
                    }),
                };
            }
            return FieldMerge::Conflict(FieldConflict {
                saved: disk.clone(),
                resolution: None,
            });
        }

        match &self.retry[index] {
            Some(RetryField::FollowSaved { shown }) if local == shown => FieldMerge::Merged {
                value: disk.clone(),
                preserved: None,
            },
            Some(RetryField::KeepMine {
                authorized_saved,
                local: prev_local,
            }) if local == prev_local => revalidate_keep_mine(local, disk, authorized_saved),
            _ => ordinary_merge(local, base, disk),
        }
    }

    fn submitted_without_file(&self, req: &LanguageSaveRequest) -> LanguagePreferences {
        let local = to_array(&req.chosen);
        let values = std::array::from_fn(|i| match &req.decisions[i] {
            Some(FieldDecision::UseSaved { shown_saved }) => shown_saved.clone(),
            _ => local[i].clone(),
        });
        from_array(values)
    }

    fn on_failure(&self, op: &LanguageOp, read: Option<LanguageFile>) -> LanguageSettled {
        match op {
            LanguageOp::DismissSetup => LanguageSettled::DismissFailed {
                warning: WARN_SETUP_SAVE_FAILED,
                allow_corrupt_replace: self.allow_corrupt_replace,
            },
            LanguageOp::Save(req) => {
                let fresh = match &read {
                    Some(LanguageFile::Valid(prefs)) => Some(prefs),
                    _ => None,
                };
                let allow_corrupt_replace = if fresh.is_some() {
                    false
                } else {
                    self.allow_corrupt_replace
                };
                self.session_only(req, fresh, WARN_SAVE_FAILED, allow_corrupt_replace)
            }
        }
    }

    fn session_only(
        &self,
        req: &LanguageSaveRequest,
        fresh_saved: Option<&LanguagePreferences>,
        warning: &'static str,
        allow_corrupt_replace: bool,
    ) -> LanguageSettled {
        let local = to_array(&req.chosen);
        let fresh = fresh_saved.map(to_array);
        let mut active = [None, None, None];
        let mut retry = [None, None, None];

        for i in 0..3 {
            let fresh_field = fresh.as_ref().map(|arr| &arr[i]);
            let (value, next_retry) =
                self.session_field(i, &local[i], req.decisions[i].as_ref(), fresh_field);
            active[i] = value;
            retry[i] = next_retry;
        }

        LanguageSettled::SessionOnly {
            active: from_array(active),
            retry,
            warning,
            allow_corrupt_replace,
        }
    }

    fn session_field(
        &self,
        index: usize,
        local: &Option<String>,
        decision: Option<&FieldDecision>,
        fresh_field: Option<&Option<String>>,
    ) -> (Option<String>, Option<RetryField>) {
        if let Some(decision) = decision {
            return match decision {
                FieldDecision::UseSaved { shown_saved } => {
                    follow_saved_retry(fresh_field.unwrap_or(shown_saved))
                }
                FieldDecision::KeepMine { authorized_saved } => {
                    keep_mine_retry(authorized_saved, local)
                }
            };
        }

        if let Some(existing) = &self.conflicts[index] {
            if local == &existing.saved {
                return follow_saved_retry(fresh_field.unwrap_or(&existing.saved));
            }
        }

        match &self.retry[index] {
            Some(RetryField::FollowSaved { shown }) if local == shown => {
                follow_saved_retry(fresh_field.unwrap_or(shown))
            }
            Some(RetryField::KeepMine {
                authorized_saved,
                local: prev_local,
            }) if local == prev_local => keep_mine_retry(authorized_saved, local),
            _ => (local.clone(), None),
        }
    }
}

fn follow_saved_retry(value: &Option<String>) -> (Option<String>, Option<RetryField>) {
    (
        value.clone(),
        Some(RetryField::FollowSaved {
            shown: value.clone(),
        }),
    )
}

fn keep_mine_retry(
    authorized_saved: &Option<String>,
    local: &Option<String>,
) -> (Option<String>, Option<RetryField>) {
    (
        local.clone(),
        Some(RetryField::KeepMine {
            authorized_saved: authorized_saved.clone(),
            local: local.clone(),
        }),
    )
}

fn revalidate_keep_mine(
    local: &Option<String>,
    disk: &Option<String>,
    authorized_saved: &Option<String>,
) -> FieldMerge {
    if disk == local {
        FieldMerge::Merged {
            value: local.clone(),
            preserved: None,
        }
    } else if disk == authorized_saved {
        FieldMerge::Merged {
            value: local.clone(),
            preserved: Some(FieldConflict {
                saved: disk.clone(),
                resolution: Some(ConflictResolution::KeepMine),
            }),
        }
    } else {
        FieldMerge::Conflict(FieldConflict {
            saved: disk.clone(),
            resolution: None,
        })
    }
}

fn ordinary_merge(
    local: &Option<String>,
    base: &Option<String>,
    disk: &Option<String>,
) -> FieldMerge {
    if local == base {
        FieldMerge::Merged {
            value: disk.clone(),
            preserved: None,
        }
    } else if disk == base || disk == local {
        FieldMerge::Merged {
            value: local.clone(),
            preserved: None,
        }
    } else {
        FieldMerge::Conflict(FieldConflict {
            saved: disk.clone(),
            resolution: None,
        })
    }
}

fn to_array(prefs: &LanguagePreferences) -> [Option<String>; 3] {
    [
        prefs.video.clone(),
        prefs.audio.clone(),
        prefs.subtitle.clone(),
    ]
}

fn from_array([video, audio, subtitle]: [Option<String>; 3]) -> LanguagePreferences {
    LanguagePreferences {
        video,
        audio,
        subtitle,
    }
}

/// Short display label for a Language Preferences field (`0` video, `1` audio, `2` subtitle).
pub fn choice_label(field: usize, code: Option<&str>) -> String {
    let default = if field == 0 {
        "Keep original"
    } else {
        "Automatic"
    };
    match code {
        None | Some("") => default.into(),
        Some(code) => language_text(code),
    }
}

/// A picker's text for `code`. `automatic` names its empty choice; the manual picker has none.
pub fn label(automatic: &str, code: &str) -> String {
    match code {
        "" => automatic.into(),
        "custom" => "Custom".into(),
        _ => language_text(code),
    }
}

/// The options matching `query`, best first because Enter takes the first one.
pub fn search(automatic: &str, query: &str) -> Vec<(&'static str, String)> {
    let query = query.trim().to_lowercase();
    let mut codes: Vec<_> = matching_languages(&query).collect();
    let extras: &[&str] = match automatic {
        "" => &["und", "custom"],
        _ => &[""],
    };
    // A regional tag such as pt-BR needs Custom.
    let regional = automatic.is_empty() && query.contains('-') && codes.is_empty();
    // A short code like "fi" also occurs in names.
    let exact = canonical(&query).or_else(|| named(&query));
    if let Some(code) = exact.filter(|code| !codes.contains(code)) {
        codes.push(code);
    }
    let starts = |text: &str| text.to_lowercase().starts_with(&query);
    let mut options: Vec<_> = extras
        .iter()
        .filter(|&&code| starts(&label(automatic, code)) || (regional && code == "custom"))
        .chain(&codes)
        .map(|&code| (code, label(automatic, code)))
        .collect();
    options.sort_by_key(|(code, text)| {
        let custom = regional && *code == "custom";
        (!custom, Some(*code) != exact, !starts(text))
    });
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ranks_exact_and_plain_names_first() {
        for (query, expected) in [
            ("", ""),
            ("English", "eng"),
            ("Chinese", "zho"),
            ("Greek", "ell"),
            ("portu", "por"),
            ("Persian", "fas"),
            ("Norwegian", "nor"),
            ("fre", "fra"),
            ("fi", "fin"),
        ] {
            assert_eq!(search("Automatic", query)[0].0, expected, "{query}");
        }
        for (query, expected) in [("pt-BR", "custom"), ("afro-asiatic", "afa"), ("", "und")] {
            assert_eq!(search("", query)[0].0, expected, "{query}");
        }
    }
}
