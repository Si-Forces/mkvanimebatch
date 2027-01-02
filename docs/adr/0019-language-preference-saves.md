# 0019. Coordinated Multi-Instance Language Preference Saves

> **Status**: Accepted
> **Date**: 2027-01-02
> **Context**: Desktop Application Context
> **Amends**: ADR-0016, ADR-0017

## Context

Replacing `languages` atomically through a temporary file keeps the file readable, but two running desktop instances can load the same Language Preferences and save independent or conflicting edits, letting the later save silently overwrite the earlier one. Each running session should keep its active choices until Save or relaunch so another window cannot change previews in the background.

## Decision

1. **Boundaries and Locking**:
   - **Desktop Core** owns the comparison baseline, three-way merge rules, conflict decisions, and session-only retry state (ADR-0016).
   - The **Slint view** holds the uncommitted **Language Preferences Draft** and per-field conflict resolution selections.
   - The **Slint host** executes every language save and setup dismissal off the UI thread through the language storage port: it acquires a stdlib exclusive OS lock (`File::try_lock`) on a persistent `languages.lock` file (retrying contention for up to 500 ms before failing as a session-only save), rereads `languages`, runs Desktop Core's merge rules, atomically replaces `languages` via `replace_file` when writing, and releases the lock before returning (leaving `languages.lock` in place). Never write without holding the lock.
   - Keep the existing three-line `languages` format. Theme persistence (`appearance`) and `mkv-cli` remain independent.

2. **Three-Way Merge and Conflict Resolution**:
   - The comparison baseline is the last set successfully loaded, adopted, or saved (defaults when no valid set was available at startup). Compare video tag, audio, and subtitles independently, treating Automatic and Keep original as distinct from explicit languages. Before a conflict is shown, only the final draft value matters (including after **Restore defaults** or edit-and-revert).
   - Unchanged local fields take the latest saved value; local-only edits and matching edits are accepted silently; diverging edits on the same field produce a **Language Preference Conflict**, releasing the lock without writing, leaving saved and active choices untouched, and keeping the entire draft open.
   - The open dialog highlights each conflicting field, shows both saved and local choices, offers unselected **Use saved** and **Keep mine** actions, keeps pickers available, and enables Save only after every conflict is resolved.
   - **Use saved** drops the local edit and accepts the latest saved choice on recheck. **Keep mine** authorizes replacing only the exact saved value shown; if the saved value changed again (even back to baseline), ask again, unless it now matches the draft (accept silently). Changing a conflicting picker clears its resolution: choosing the displayed saved value accepts it, while any other choice (including returning to baseline via picker or **Restore defaults**) requires a fresh decision so **Keep mine** can explicitly restore the baseline. Still-valid decisions on other fields are preserved across rechecks (even if the saved value temporarily matches the draft), keeping the exact saved value **Keep mine** authorized.

3. **Pending Saves, Session-Only Failures, and Recovery**:
   - Respect the existing batch lock. While a save or setup dismissal is pending, keep the dialog open, disable editing, ignore repeat submissions and dismissal (including Escape), and block starting a batch until the operation settles. Close the dialog on success or session-only failure.
   - On success, adopt the full merged result as both active choices and baseline (even on an unedited Save) and refresh both modes' previews in memory without altering order, selection, job status, or manual Track Assignments.
   - On lock, read, or write failure, leave `languages` intact, apply the submitted choices for this session with a dismissible warning, keep the previous baseline and unsaved edits for retry, revalidate **Keep mine** against its authorized value, and continue following the saved choice for **Use saved** (applying the latest valid saved choice or falling back to the shown value). Editing a retried field keeps that context through further failures: an edited **Use saved** field keeps the shown saved value as its authorization (save if it is still on disk, ask again if it changed), while an edited **Keep mine** field requires a fresh conflict unless saved now matches the new draft.
   - **First-launch setup (absent file)**: Save merges from defaults. Dismissal (**Use defaults**, Escape, `×`) discards staged edits, writes defaults only if still absent, adopts valid saved preferences, relabels dismissal to **Use saved preferences** once setup reveals saved choices, and on error exits setup with defaults and a warning. Closing the window without answering setup writes nothing.
   - **Corrupt content vs OS read error**: Readable bytes with invalid UTF-8 or invalid preference data count as corrupt; startup uses defaults, warns, skips setup, and lets the first explicit Settings Save replace still-corrupt content. Mid-session corruption discovered during Save or setup dismissal preserves the file, warns, and allows repair on the next explicit Settings Save. Dismissing a warning never revokes recovery; rereading valid preferences clears overwrite permission and merges normally (from defaults after startup corruption, or from the last good baseline after mid-session corruption). OS read errors warn without promising replacement, skip setup at startup, and never authorize overwrite.
   - **Deleted after load**: Explicit Save recreates `languages` from the full submitted choices, using the shown saved choice for any dropped edit.
