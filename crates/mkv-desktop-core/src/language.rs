//! App-wide language choices, separate from each mode's live settings draft.

use crate::presentation::language_text;
use mkv_core::domain::lang_label;
use mkv_core::language::{canonical, matching_languages, named, LanguagePreferences};
use std::sync::Arc;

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
    /// Saved choice shown to the user (the value **Keep mine** authorizes overwriting).
    pub saved: Option<String>,
    /// Preserved resolution across rechecks.
    pub resolution: Option<ConflictResolution>,
}

/// Payload for `Intent::SaveLanguages`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanguageSaveRequest {
    pub chosen: LanguagePreferences,
    /// Chosen resolution for fields with an active conflict.
    pub resolutions: [Option<ConflictResolution>; 3],
}

impl From<LanguagePreferences> for LanguageSaveRequest {
    fn from(chosen: LanguagePreferences) -> Self {
        Self {
            chosen,
            resolutions: [None; 3],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LanguageView {
    pub active: LanguagePreferences,
    /// No choices have been saved yet.
    pub setup: bool,
    /// A save or setup dismissal is currently running off-thread.
    pub pending: bool,
    /// Monotonic counter bumped each time a save or setup dismissal settles.
    pub settled_seq: u64,
    /// Active conflicts for `[video, audio, subtitle]`.
    pub conflicts: [Option<FieldConflict>; 3],
    pub warning: Option<String>,
}

impl LanguageView {
    pub fn has_conflicts(&self) -> bool {
        self.conflicts.iter().any(Option::is_some)
    }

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

/// What a session-only failure remembers for one field until adoption or the next save.
#[derive(Clone)]
pub(crate) enum Retry {
    /// Keep following the latest saved value; the active choice is the last shown value.
    FollowSaved,
    /// Keep the active local choice, authorized against `authorized_saved`.
    KeepMine { authorized_saved: Option<String> },
    /// Edited after a failed save: ask again unless saved now matches the draft.
    Edited,
}

/// How one field resolves on this save.
enum FieldIntent {
    FollowSaved { shown: Option<String> },
    KeepMine { authorized_saved: Option<String> },
    Edited,
}

impl FieldIntent {
    fn merge(self, local: &Option<String>, disk: &Option<String>) -> FieldMerge {
        match self {
            Self::FollowSaved { .. } => FieldMerge::Merged {
                value: disk.clone(),
                preserved: Some(FieldConflict {
                    saved: disk.clone(),
                    resolution: Some(ConflictResolution::UseSaved),
                }),
            },
            Self::KeepMine { authorized_saved } => {
                if disk == local || disk == &authorized_saved {
                    FieldMerge::Merged {
                        value: local.clone(),
                        preserved: Some(FieldConflict {
                            saved: authorized_saved,
                            resolution: Some(ConflictResolution::KeepMine),
                        }),
                    }
                } else {
                    conflict(disk)
                }
            }
            Self::Edited => {
                if disk == local {
                    FieldMerge::Merged {
                        value: local.clone(),
                        preserved: None,
                    }
                } else {
                    conflict(disk)
                }
            }
        }
    }

    fn retry(
        self,
        local: &Option<String>,
        fresh: Option<&Option<String>>,
    ) -> (Option<String>, Retry) {
        match self {
            Self::FollowSaved { shown } => (fresh.cloned().unwrap_or(shown), Retry::FollowSaved),
            Self::KeepMine { authorized_saved } => {
                (local.clone(), Retry::KeepMine { authorized_saved })
            }
            Self::Edited => (local.clone(), Retry::Edited),
        }
    }
}

pub(crate) enum LanguageOp {
    Save(LanguageSaveRequest),
    DismissSetup,
}

/// Desktop Core's internal language-preference state machine (ADR-0019).
#[derive(Clone)]
pub(crate) struct LanguageState {
    view: LanguageView,
    baseline: LanguagePreferences,
    retry: [Option<Retry>; 3],
    allow_corrupt_replace: bool,
    store: Arc<LanguageStore>,
}

pub(crate) enum LanguageSettled {
    Adopted(LanguagePreferences),
    Conflict {
        conflicts: [Option<FieldConflict>; 3],
    },
    Failed {
        active: LanguagePreferences,
        /// Reset the comparison baseline (setup dismissal error); `None` keeps it for retry.
        baseline: Option<LanguagePreferences>,
        retry: [Option<Retry>; 3],
        warning: &'static str,
        allow_corrupt_replace: bool,
    },
}

impl LanguageSettled {
    fn setup_failed(warning: &'static str, allow_corrupt_replace: bool) -> Self {
        Self::Failed {
            active: LanguagePreferences::default(),
            baseline: Some(LanguagePreferences::default()),
            retry: [None, None, None],
            warning,
            allow_corrupt_replace,
        }
    }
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
    pub(crate) fn load(store: Arc<LanguageStore>) -> Self {
        let (active, setup, allow_corrupt_replace, warning) = match &store.loaded {
            LanguageFile::Absent => (None, true, false, None),
            LanguageFile::Valid(prefs) => (Some(prefs.clone()), false, false, None),
            LanguageFile::Corrupt => (None, false, true, Some(WARN_STARTUP_CORRUPT.into())),
            LanguageFile::ReadError(_) => (None, false, false, Some(WARN_STARTUP_READ.into())),
        };
        let active = active.unwrap_or_default();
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
            store,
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

    /// Snapshots the state for a save or setup dismissal running off-thread.
    pub(crate) fn begin(&mut self) -> Self {
        self.view.pending = true;
        self.clone()
    }

    pub(crate) fn dismiss_warning(&mut self) -> bool {
        self.view.warning.take().is_some()
    }

    pub(crate) fn clear_conflicts(&mut self) -> bool {
        let had = self.view.has_conflicts();
        self.view.conflicts = [None, None, None];
        had
    }

    pub(crate) fn apply(&mut self, settled: LanguageSettled) -> SettleResult {
        self.view.pending = false;
        self.view.settled_seq += 1;
        match settled {
            LanguageSettled::Adopted(prefs) => {
                self.close();
                self.view.active = prefs.clone();
                self.baseline = prefs;
                self.view.warning = None;
                self.allow_corrupt_replace = false;
                SettleResult {
                    saved_or_adopted: true,
                    refresh_previews: true,
                }
            }
            LanguageSettled::Conflict { conflicts } => {
                self.view.conflicts = conflicts;
                self.allow_corrupt_replace = false;
                SettleResult {
                    saved_or_adopted: false,
                    refresh_previews: false,
                }
            }
            LanguageSettled::Failed {
                active,
                baseline,
                retry,
                warning,
                allow_corrupt_replace,
            } => {
                self.close();
                self.view.active = active;
                if let Some(baseline) = baseline {
                    self.baseline = baseline;
                }
                self.retry = retry;
                self.view.warning = Some(warning.into());
                self.allow_corrupt_replace = allow_corrupt_replace;
                SettleResult {
                    saved_or_adopted: false,
                    refresh_previews: true,
                }
            }
        }
    }

    fn close(&mut self) {
        self.retry = [None, None, None];
        self.view.conflicts = [None, None, None];
        self.view.setup = false;
    }

    pub(crate) fn commit(self, op: LanguageOp) -> LanguageSettled {
        let mut planned = None;
        let result = (self.store.commit)(&mut |file| {
            let (outcome, to_write) = match &op {
                LanguageOp::DismissSetup => self.plan_dismiss(file),
                LanguageOp::Save(req) => self.plan_save(req, file),
            };
            planned = Some(outcome);
            to_write
        });
        match result {
            Ok(()) => planned.unwrap_or_else(|| self.on_failure(&op, None)),
            Err(LanguageCommitError::Lock(_)) => self.on_failure(&op, None),
            Err(LanguageCommitError::Write { read, .. }) => self.on_failure(&op, Some(read)),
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
                LanguageSettled::setup_failed(WARN_SETUP_CORRUPT, true),
                None,
            ),
            LanguageFile::ReadError(_) => (
                LanguageSettled::setup_failed(WARN_SETUP_READ, self.allow_corrupt_replace),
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
            LanguageFile::Absent => self.adopt(req),
            LanguageFile::Corrupt if self.allow_corrupt_replace => self.adopt(req),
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

    fn adopt(&self, req: &LanguageSaveRequest) -> (LanguageSettled, Option<LanguagePreferences>) {
        let prefs = self.submitted_without_file(req);
        (LanguageSettled::Adopted(prefs.clone()), Some(prefs))
    }

    fn merge_valid(
        &self,
        req: &LanguageSaveRequest,
        saved: &LanguagePreferences,
    ) -> (LanguageSettled, Option<LanguagePreferences>) {
        let local = to_array(&req.chosen);
        let base = to_array(&self.baseline);
        let disk = to_array(saved);
        let active = to_array(&self.view.active);
        let mut merged = [None, None, None];
        let mut conflicts = [None, None, None];
        let mut has_conflict = false;
        for i in 0..3 {
            let field = match self.field_intent(i, &local[i], &active[i], req.resolutions[i]) {
                Some(intent) => intent.merge(&local[i], &disk[i]),
                None => ordinary_merge(&local[i], &base[i], &disk[i]),
            };
            match field {
                FieldMerge::Merged { value, preserved } => {
                    merged[i] = value;
                    conflicts[i] = preserved;
                }
                FieldMerge::Conflict(conflict) => {
                    conflicts[i] = Some(conflict);
                    has_conflict = true;
                }
            }
        }
        if has_conflict {
            return (LanguageSettled::Conflict { conflicts }, None);
        }
        let merged = from_array(merged);
        (LanguageSettled::Adopted(merged.clone()), Some(merged))
    }

    /// Resolve one field from an explicit resolution, an open conflict, or retry state.
    fn field_intent(
        &self,
        index: usize,
        local: &Option<String>,
        active: &Option<String>,
        resolution: Option<ConflictResolution>,
    ) -> Option<FieldIntent> {
        if let Some(conflict) = &self.view.conflicts[index] {
            if let Some(resolution) = resolution {
                return Some(match resolution {
                    ConflictResolution::UseSaved => FieldIntent::FollowSaved {
                        shown: conflict.saved.clone(),
                    },
                    ConflictResolution::KeepMine => FieldIntent::KeepMine {
                        authorized_saved: conflict.saved.clone(),
                    },
                });
            }
            return Some(if local == &conflict.saved {
                FieldIntent::FollowSaved {
                    shown: conflict.saved.clone(),
                }
            } else {
                FieldIntent::Edited
            });
        }
        match &self.retry[index] {
            Some(Retry::FollowSaved) if local == active => Some(FieldIntent::FollowSaved {
                shown: active.clone(),
            }),
            Some(Retry::FollowSaved) => Some(FieldIntent::KeepMine {
                authorized_saved: active.clone(),
            }),
            Some(Retry::KeepMine { authorized_saved }) if local == active => {
                Some(FieldIntent::KeepMine {
                    authorized_saved: authorized_saved.clone(),
                })
            }
            Some(Retry::KeepMine { .. }) | Some(Retry::Edited) => Some(FieldIntent::Edited),
            None => None,
        }
    }

    fn submitted_without_file(&self, req: &LanguageSaveRequest) -> LanguagePreferences {
        let local = to_array(&req.chosen);
        let values = std::array::from_fn(|i| match (&self.view.conflicts[i], req.resolutions[i]) {
            (Some(conflict), Some(ConflictResolution::UseSaved)) => conflict.saved.clone(),
            _ => local[i].clone(),
        });
        from_array(values)
    }

    fn on_failure(&self, op: &LanguageOp, read: Option<LanguageFile>) -> LanguageSettled {
        match op {
            LanguageOp::DismissSetup => {
                LanguageSettled::setup_failed(WARN_SETUP_SAVE_FAILED, self.allow_corrupt_replace)
            }
            LanguageOp::Save(req) => {
                let fresh = match &read {
                    Some(LanguageFile::Valid(prefs)) => Some(prefs),
                    _ => None,
                };
                let allow_corrupt_replace = fresh.is_none() && self.allow_corrupt_replace;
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
        let active = to_array(&self.view.active);
        let fresh = fresh_saved.map(to_array);
        let mut next_active = [None, None, None];
        let mut retry = [None, None, None];

        for i in 0..3 {
            let fresh_field = fresh.as_ref().map(|prefs| &prefs[i]);
            let (value, next_retry) =
                match self.field_intent(i, &local[i], &active[i], req.resolutions[i]) {
                    Some(intent) => {
                        let (value, next) = intent.retry(&local[i], fresh_field);
                        (value, Some(next))
                    }
                    None => (local[i].clone(), None),
                };
            next_active[i] = value;
            retry[i] = next_retry;
        }

        LanguageSettled::Failed {
            active: from_array(next_active),
            baseline: None,
            retry,
            warning,
            allow_corrupt_replace,
        }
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
        conflict(disk)
    }
}

fn conflict(saved: &Option<String>) -> FieldMerge {
    FieldMerge::Conflict(FieldConflict {
        saved: saved.clone(),
        resolution: None,
    })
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
pub(crate) mod test_support {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    pub(crate) struct SharedDisk {
        state: Arc<Mutex<DiskState>>,
    }

    struct DiskState {
        file: LanguageFile,
        fail_lock: bool,
        fail_write: bool,
    }

    impl SharedDisk {
        pub(crate) fn new(file: LanguageFile) -> Self {
            Self {
                state: Arc::new(Mutex::new(DiskState {
                    file,
                    fail_lock: false,
                    fail_write: false,
                })),
            }
        }

        pub(crate) fn set_file(&self, file: LanguageFile) {
            self.state.lock().unwrap().file = file;
        }

        pub(crate) fn set_valid(&self, prefs: LanguagePreferences) {
            self.set_file(LanguageFile::Valid(prefs));
        }

        pub(crate) fn file(&self) -> LanguageFile {
            self.state.lock().unwrap().file.clone()
        }

        pub(crate) fn set_fail_lock(&self, fail: bool) {
            self.state.lock().unwrap().fail_lock = fail;
        }

        pub(crate) fn set_fail_write(&self, fail: bool) {
            self.state.lock().unwrap().fail_write = fail;
        }

        pub(crate) fn store(&self) -> LanguageStore {
            let loaded = self.file();
            let state = Arc::clone(&self.state);
            LanguageStore {
                loaded,
                commit: Box::new(move |plan| {
                    let mut guard = state.lock().unwrap();
                    if guard.fail_lock {
                        return Err(LanguageCommitError::Lock("lock held".into()));
                    }
                    let read = guard.file.clone();
                    if let Some(next) = plan(read.clone()) {
                        if guard.fail_write {
                            return Err(LanguageCommitError::Write {
                                read,
                                error: "write failed".into(),
                            });
                        }
                        guard.file = LanguageFile::Valid(next);
                    }
                    Ok(())
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::SharedDisk;
    use super::*;
    use std::sync::Arc;

    fn prefs(
        video: Option<&str>,
        audio: Option<&str>,
        subtitle: Option<&str>,
    ) -> LanguagePreferences {
        LanguagePreferences {
            video: video.map(str::to_owned),
            audio: audio.map(str::to_owned),
            subtitle: subtitle.map(str::to_owned),
        }
    }

    fn audio(code: &str) -> LanguagePreferences {
        LanguagePreferences {
            audio: Some(code.to_owned()),
            ..Default::default()
        }
    }

    fn audio_resolution(resolution: ConflictResolution) -> [Option<ConflictResolution>; 3] {
        [None, Some(resolution), None]
    }

    fn conflict_at(
        view: &LanguageView,
        field: usize,
    ) -> Option<(Option<&str>, Option<ConflictResolution>)> {
        view.conflicts[field]
            .as_ref()
            .map(|conflict| (conflict.saved.as_deref(), conflict.resolution))
    }

    struct Session {
        state: LanguageState,
    }

    impl Session {
        fn new(disk: &SharedDisk) -> Self {
            Self {
                state: LanguageState::load(Arc::new(disk.store())),
            }
        }

        fn save(
            &mut self,
            chosen: LanguagePreferences,
            resolutions: [Option<ConflictResolution>; 3],
        ) -> bool {
            let snapshot = self.state.begin();
            let settled = snapshot.commit(LanguageOp::Save(LanguageSaveRequest {
                chosen,
                resolutions,
            }));
            self.state.apply(settled).saved_or_adopted
        }

        fn view(&self) -> &LanguageView {
            self.state.view()
        }
    }

    /// Baseline eng, saved fra, draft jpn; fail the save with `resolution`.
    fn failed_resolution(disk: &SharedDisk, resolution: ConflictResolution) -> Session {
        let mut session = Session::new(disk);
        disk.set_valid(audio("fra"));
        assert!(!session.save(audio("jpn"), [None; 3]));
        disk.set_fail_lock(true);
        assert!(!session.save(audio("jpn"), audio_resolution(resolution)));
        session
    }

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

    #[test]
    fn conflict_resolution_retry_and_revalidation_rules() {
        let disk = SharedDisk::new(LanguageFile::Valid(Default::default()));
        let mut session = Session::new(&disk);

        // Another instance saves audio=eng; local edits audio=jpn and subtitle=fin -> conflict on audio.
        disk.set_valid(prefs(None, Some("eng"), None));
        assert!(!session.save(prefs(None, Some("jpn"), Some("fin")), [None; 3]));
        assert_eq!(conflict_at(session.view(), 1), Some((Some("eng"), None)));
        assert!(session.view().conflicts[2].is_none());
        assert_eq!(session.view().active, LanguagePreferences::default());

        // Resolve audio with Use saved, force a lock failure, then change saved audio elsewhere to fra.
        disk.set_fail_lock(true);
        assert!(!session.save(
            prefs(None, Some("jpn"), Some("fin")),
            audio_resolution(ConflictResolution::UseSaved),
        ));
        assert!(!session.view().has_conflicts());
        assert!(session
            .view()
            .warning
            .as_deref()
            .unwrap()
            .contains("for this session only"));
        // Fallback shown saved value applied for audio, local edit applied for subtitle.
        assert_eq!(session.view().active, prefs(None, Some("eng"), Some("fin")));

        // Another instance changes audio to fra, lock clears, and user retries without editing audio.
        disk.set_fail_lock(false);
        disk.set_valid(prefs(None, Some("fra"), None));
        assert!(session.save(prefs(None, Some("eng"), Some("fin")), [None; 3]));
        assert_eq!(session.view().active, prefs(None, Some("fra"), Some("fin")));
        assert_eq!(
            disk.file(),
            LanguageFile::Valid(prefs(None, Some("fra"), Some("fin")))
        );

        // Keep mine, failed save, then another instance restores baseline -> must ask again.
        disk.set_valid(prefs(None, Some("deu"), Some("fin")));
        assert!(!session.save(prefs(None, Some("spa"), Some("fin")), [None; 3]));
        disk.set_fail_write(true);
        assert!(!session.save(
            prefs(None, Some("spa"), Some("fin")),
            audio_resolution(ConflictResolution::KeepMine),
        ));
        assert_eq!(session.view().active, prefs(None, Some("spa"), Some("fin")));

        // Other instance restores baseline (fra); retry must re-conflict even though disk == baseline.
        disk.set_fail_write(false);
        disk.set_valid(prefs(None, Some("fra"), Some("fin")));
        assert!(!session.save(prefs(None, Some("spa"), Some("fin")), [None; 3]));
        assert_eq!(conflict_at(session.view(), 1), Some((Some("fra"), None)));

        // Still-valid Keep mine on audio is preserved if subtitle hits a new conflict on Save.
        disk.set_valid(prefs(None, Some("fra"), Some("jpn")));
        assert!(!session.save(
            prefs(None, Some("spa"), Some("eng")),
            audio_resolution(ConflictResolution::KeepMine),
        ));
        assert_eq!(
            conflict_at(session.view(), 1),
            Some((Some("fra"), Some(ConflictResolution::KeepMine)))
        );
        assert_eq!(conflict_at(session.view(), 2), Some((Some("jpn"), None)));
    }

    #[test]
    fn edited_retry_fields_revalidate_against_the_shown_saved_value() {
        // Edited Use saved: the shown saved value authorizes the edit while it is still on disk.
        let disk = SharedDisk::new(LanguageFile::Valid(audio("eng")));
        let mut session = failed_resolution(&disk, ConflictResolution::UseSaved);
        assert_eq!(session.view().active, audio("fra"));
        // A second failed save keeps the shown value as the authorization.
        assert!(!session.save(audio("eng"), [None; 3]));
        assert_eq!(session.view().active, audio("eng"));
        disk.set_fail_lock(false);
        assert!(session.save(audio("eng"), [None; 3]));
        assert_eq!(disk.file(), LanguageFile::Valid(audio("eng")));

        // If the saved value changed instead, ask again.
        let disk = SharedDisk::new(LanguageFile::Valid(audio("eng")));
        let mut session = failed_resolution(&disk, ConflictResolution::UseSaved);
        disk.set_fail_lock(false);
        disk.set_valid(audio("spa"));
        assert!(!session.save(audio("eng"), [None; 3]));
        assert_eq!(conflict_at(session.view(), 1), Some((Some("spa"), None)));

        // Edited Keep mine: ask again unless saved matches the new draft.
        let disk = SharedDisk::new(LanguageFile::Valid(audio("eng")));
        let mut session = failed_resolution(&disk, ConflictResolution::KeepMine);
        assert_eq!(session.view().active, audio("jpn"));
        // A second failed save keeps the edited context.
        assert!(!session.save(audio("eng"), [None; 3]));
        assert_eq!(session.view().active, audio("eng"));
        disk.set_fail_lock(false);
        disk.set_valid(audio("eng"));
        assert!(session.save(audio("eng"), [None; 3]));
        assert_eq!(disk.file(), LanguageFile::Valid(audio("eng")));

        let disk = SharedDisk::new(LanguageFile::Valid(audio("eng")));
        let mut session = failed_resolution(&disk, ConflictResolution::KeepMine);
        assert!(!session.save(audio("eng"), [None; 3]));
        disk.set_fail_lock(false);
        assert!(!session.save(audio("eng"), [None; 3]));
        assert_eq!(conflict_at(session.view(), 1), Some((Some("fra"), None)));
    }

    #[test]
    fn preserved_use_saved_survives_rechecks_while_another_field_conflicts() {
        // A temporary match with the draft must not forget an explicit Use saved resolution.
        for next_audio in ["spa", "eng"] {
            let disk = SharedDisk::new(LanguageFile::Valid(audio("eng")));
            let mut session = Session::new(&disk);
            disk.set_valid(audio("fra"));
            assert!(!session.save(prefs(None, Some("jpn"), Some("fin")), [None; 3]));
            disk.set_valid(prefs(None, Some("jpn"), Some("deu")));
            assert!(!session.save(
                prefs(None, Some("jpn"), Some("fin")),
                audio_resolution(ConflictResolution::UseSaved),
            ));
            assert_eq!(
                conflict_at(session.view(), 1),
                Some((Some("jpn"), Some(ConflictResolution::UseSaved)))
            );
            assert_eq!(conflict_at(session.view(), 2), Some((Some("deu"), None)));
            disk.set_valid(prefs(None, Some(next_audio), Some("deu")));
            let use_saved = [
                None,
                Some(ConflictResolution::UseSaved),
                Some(ConflictResolution::UseSaved),
            ];
            assert!(session.save(prefs(None, Some("jpn"), Some("fin")), use_saved));
            assert_eq!(
                disk.file(),
                LanguageFile::Valid(prefs(None, Some(next_audio), Some("deu")))
            );
        }

        // Choosing the displayed saved value via the picker also stays preserved.
        let disk = SharedDisk::new(LanguageFile::Valid(audio("eng")));
        let mut session = Session::new(&disk);
        disk.set_valid(audio("fra"));
        assert!(!session.save(prefs(None, Some("jpn"), Some("fin")), [None; 3]));
        disk.set_valid(prefs(None, Some("fra"), Some("deu")));
        assert!(!session.save(prefs(None, Some("fra"), Some("fin")), [None; 3]));
        assert_eq!(
            conflict_at(session.view(), 1),
            Some((Some("fra"), Some(ConflictResolution::UseSaved)))
        );
        disk.set_valid(prefs(None, Some("spa"), Some("deu")));
        assert!(session.save(
            prefs(None, Some("fra"), Some("fin")),
            [
                None,
                Some(ConflictResolution::UseSaved),
                Some(ConflictResolution::UseSaved),
            ],
        ));
        assert_eq!(
            disk.file(),
            LanguageFile::Valid(prefs(None, Some("spa"), Some("deu")))
        );
    }

    #[test]
    fn preserved_keep_mine_survives_rechecks_while_another_field_conflicts() {
        for (next_audio, accepted) in [("spa", false), ("fra", true)] {
            // Baseline jpn; Keep mine restores it over fra, then saved temporarily matches it.
            let disk = SharedDisk::new(LanguageFile::Valid(audio("jpn")));
            let mut session = Session::new(&disk);
            disk.set_valid(audio("fra"));
            assert!(!session.save(prefs(None, Some("spa"), Some("fin")), [None; 3]));
            let keep_mine = audio_resolution(ConflictResolution::KeepMine);
            disk.set_valid(prefs(None, Some("jpn"), Some("deu")));
            assert!(!session.save(prefs(None, Some("jpn"), Some("fin")), keep_mine));
            assert_eq!(
                conflict_at(session.view(), 1),
                Some((Some("fra"), Some(ConflictResolution::KeepMine)))
            );
            assert_eq!(conflict_at(session.view(), 2), Some((Some("deu"), None)));
            disk.set_valid(prefs(None, Some(next_audio), Some("deu")));
            let resolved = [
                None,
                Some(ConflictResolution::KeepMine),
                Some(ConflictResolution::UseSaved),
            ];
            assert_eq!(
                session.save(prefs(None, Some("jpn"), Some("fin")), resolved),
                accepted
            );
            if accepted {
                assert_eq!(
                    disk.file(),
                    LanguageFile::Valid(prefs(None, Some("jpn"), Some("deu")))
                );
            } else {
                assert_eq!(conflict_at(session.view(), 1), Some((Some("spa"), None)));
            }
        }
    }

    #[test]
    fn recovery_covers_corruption_repair_read_error_and_deletion() {
        // 1. Startup corruption + another instance repairs before retry -> merges from defaults.
        let disk = SharedDisk::new(LanguageFile::Corrupt);
        let mut session = Session::new(&disk);
        assert!(!session.view().setup);
        assert!(session
            .view()
            .warning
            .as_deref()
            .unwrap()
            .contains("overwrite"));
        disk.set_valid(prefs(None, Some("eng"), None));
        assert!(session.save(prefs(None, None, Some("fin")), [None; 3]));
        assert_eq!(
            disk.file(),
            LanguageFile::Valid(prefs(None, Some("eng"), Some("fin")))
        );

        // 2. Mid-session corruption preserves file on first save, allows repair on next save, or
        // merges from the last good baseline if repaired externally.
        disk.set_file(LanguageFile::Corrupt);
        assert!(!session.save(prefs(None, Some("eng"), Some("jpn")), [None; 3]));
        assert_eq!(disk.file(), LanguageFile::Corrupt);
        assert!(session
            .view()
            .warning
            .as_deref()
            .unwrap()
            .contains("overwrite"));
        // Dismissing warning must not revoke repair permission.
        assert!(session.state.dismiss_warning());
        // Another instance repairs audio=deu (leaving subtitle=fin); untouched audio follows repair.
        disk.set_valid(prefs(None, Some("deu"), Some("fin")));
        assert!(session.save(prefs(None, Some("eng"), Some("jpn")), [None; 3]));
        assert_eq!(
            disk.file(),
            LanguageFile::Valid(prefs(None, Some("deu"), Some("jpn")))
        );

        // Corrupt again and repair without external fix: first save warns, second replaces.
        disk.set_file(LanguageFile::Corrupt);
        let both = prefs(Some("jpn"), Some("deu"), Some("jpn"));
        assert!(!session.save(both.clone(), [None; 3]));
        assert_eq!(disk.file(), LanguageFile::Corrupt);
        assert!(session.save(both.clone(), [None; 3]));
        assert_eq!(disk.file(), LanguageFile::Valid(both));

        // 3. OS read error warns without promising overwrite and never authorizes replacement.
        let read_err_disk = SharedDisk::new(LanguageFile::ReadError("permission denied".into()));
        let mut read_session = Session::new(&read_err_disk);
        assert!(!read_session.view().setup);
        assert!(!read_session
            .view()
            .warning
            .as_deref()
            .unwrap()
            .contains("overwrite"));
        assert!(!read_session.save(prefs(None, Some("eng"), None), [None; 3]));
        assert!(matches!(read_err_disk.file(), LanguageFile::ReadError(_)));
        assert!(!read_session
            .view()
            .warning
            .as_deref()
            .unwrap()
            .contains("overwrite"));

        // 4. Deleted after load recreates from full submitted choices, using shown saved for dropped edit.
        disk.set_valid(prefs(Some("jpn"), Some("eng"), Some("jpn")));
        let dropped = prefs(Some("jpn"), Some("spa"), Some("jpn"));
        assert!(!session.save(dropped.clone(), [None; 3]));
        disk.set_file(LanguageFile::Absent);
        assert!(session.save(dropped, [None, Some(ConflictResolution::UseSaved), None]));
        assert_eq!(
            disk.file(),
            LanguageFile::Valid(prefs(Some("jpn"), Some("eng"), Some("jpn")))
        );
    }
}
