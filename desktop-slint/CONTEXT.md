# Desktop Application Context

Native desktop GUI over `mkv-core`: presents the episode queue, drives preflight inspection, and orchestrates single-batch execution. Owns presentation and user configuration, never media-output rules.

## Domain Glossary

| Term | Definition |
| :--- | :--- |
| **Desktop Core** | Toolkit-agnostic `crates/mkv-desktop-core` actor owning per-mode queue, `SettingsDraft`, `RunLog`, `JobSnapshot`, job/scan coordination, telemetry cadence, and all derived display values (ADR-0016). |
| **Intent** | Typed input sent by the Slint host via `CoreHandle::dispatch` (scan, selection, reorder, inspect, assign/clear track, edit/step draft, preset, save language preferences, dismiss language setup, cancel language dialog, dismiss language warning, run, stop, clear cache, view visibility). |
| **Engine Bridge** | In-process integration layer (`job.rs`, `control.rs`, `inspection.rs`) connecting Desktop Core to `mkv-core` with panic isolation, dual event/log channels, and two-phase cancellation. |
| **Job Slot** | Single global reservation for the one active batch across Remux and Extract; Stop cancels cooperatively (2 s) then aborts. |
| **Directory Identity** | Canonicalized directory path produced by the Engine Bridge and compared byte-for-byte by Queue and Run preflight. |
| **Job Snapshot & Item Settlement** | In-memory projection of participating batch items; on termination, the bridge supervisor authors `ItemComplete` for every item left open (`cancelled` on stop, `error` otherwise). |
| **Queue & Selection** | Per-mode manifest items with user-marked subset, execution order, and 1:1 Track Assignments; rows overlay the active `JobSnapshot`. |
| **Folder Title** | The folder name above the queue. When a scan or failure message replaces the episodes, the title names the folder being scanned or the one whose scan failed, even if the Library still lists the previous folder. |
| **Release Heading** | The folder label and episode count above a group of consecutive episodes from the same Release Directory in the filtered queue. A release can have several headings if its episodes are separated by episodes from other releases. |
| **Focused Episode** | The episode whose row contains the control with keyboard focus. Moving focus between episodes leaves both the Selection and the episode shown in the Episode Inspector unchanged. |
| **Rescan** | A scan of the folder whose episodes are already in the queue, started by the user or by Run. It keeps the episodes on screen while it runs, and keeps order, selection and Track Assignments for the episodes it finds again. |
| **Library & Episode Inspector** | Sidebar release list (scroll navigation) and right-hand episode detail pane showing output path, effective Remux video tag, audio and subtitle choices, Track Assignment controls, Extract Subtitle Preview, fonts and Language Fallback warnings. |
| **Remux Audio Preview** | The queue row and Episode Inspector’s description of the Selected Audio Track under the current Settings Draft. It shows passthrough for copied audio or the Effective Opus Bitrate for FLAC. |
| **Language Preferences** | App-wide choices (`video`, `audio`, `subtitle`) distinguishing **active** in-memory choices (owned by Desktop Core for the current session's previews and Runs) from **saved** per-user choices persisted in `languages` under `languages.lock` (ADR-0019). Separate from each mode’s live **Settings Draft**. |
| **Language Preferences Draft** | Uncommitted edits staged in the open Language Preferences dialog (held by the Slint view, separate from each mode's live **Settings Draft**) until Save merges them against the session baseline and the latest saved preferences, or Cancel discards them. |
| **Language Preference Conflict** | Per-field divergence detected under `languages.lock` when both the current session and another instance changed the same field differently since the baseline. Leaves saved and active choices untouched and keeps the Language Preferences Draft open until the user resolves each conflict (**Use saved** or **Keep mine**) or cancels. |
| **Custom Language Tag** | A BCP-47 tag typed for a Track Assignment instead of choosing a listed language, such as `pt-BR`. |
| **Extract Subtitle Preview** | The queue and Episode Inspector show the winning embedded ASS or SSA track and its language, or None. |
| **Settings Draft** | Per-mode user-typed form values (not persisted across launches); parsed and converted into a `BatchRequest` solely by Desktop Core. |
| **Run Log** | Per-mode 2000-line ring of typed `LogLine`s cleared when a Run's request resolves. |
| **Log Following** | The Log drawer keeps the end of the newest Run Log line in view, including through a window resize. Any upward scroll stops it for that mode. Scrolling back to the end, reopening the drawer or starting a Run in that mode resumes it. |
| **System Telemetry Provider** | Samples host CPU/RAM and app+child disk write rate (1 s busy — also advancing row elapsed times and the batch clock — / 30 s idle; paused while the window is occluded, which only X11 reports). |

Engine terms (**Inspection Manifest**, **Selected Audio Track**, **Selected Subtitle Track**, **Language Fallback**, **Preset Profile**, **Effective Settings**, **Effective Opus Bitrate**, **Batch Request**, **Track Assignment**, **Unnumbered Video**, **Item Outcome**, **Job Event**) are owned by the [Media Engine context](../crates/mkv-core/CONTEXT.md).
