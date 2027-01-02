# 0016. Toolkit-Agnostic Desktop Core Owns UI State

> **Status**: Accepted (consolidated current state; amended by ADR-0017, ADR-0019)
> **Date**: 2026-10-15
> **Context**: Desktop Application Context
> **Amends**: ADR-0001, ADR-0007, ADR-0008, ADR-0009, ADR-0011, ADR-0013

## Context

Duplicating queue reduction, preflight logic, settings parsing, and presentation formatting inside GUI code couples business rules to a toolkit and causes state divergence.

## Decision

`crates/mkv-desktop-core` owns all desktop application state and behavior except toolkit rendering, theme and language persistence, native dialogs, and window chrome. It depends on `mkv-core` and has **zero GUI toolkit or IPC wire-serialization dependencies** (no `slint`, `winit`, `skia`, `tauri`, `serde`, or `serde_json`).

1. **Single Actor & Whole-State Publication**:
   - `Core` runs on one Tokio task with an unbounded inbox for `Intent`s, `JobEvent`s, `LogBatch`es, and timers.
   - `Publisher` receives whole `ViewState` snapshots in-process (coalesced at a 66 ms cap, flushing immediately before non-draft `dispatch` replies) and appended `LogBatch` updates.
   - `ViewState` holds per-mode `ModeView` (queue rows, `SettingsDraft`, scan state, outcome, Episode Inspector, job controls, progress, library, empty state), `chips`, `busy`, and `telemetry`. `EffectiveSettings::defaults()` is computed synchronously at startup.

2. **Owned State & Presentation Derivation**:
   - **Queue & Inspector (`queue.rs`, `inspector.rs`, `presentation.rs`)**: per-mode manifest, selection, ordering, and 1:1 Track Assignments. `Queue::rows` lays the active `JobSnapshot` over the manifest order; `presentation.rs` and `inspector.rs` derive every display label, typed `PillTone`, single-line `meta` (`one_line`), status bucket, episode strip cell, elapsed/batch clock, filter counts, and unified `Rung` subtitle ladder. When a scan of another folder or a failed scan covers the queue, `ModeView` publishes an empty clock and progress.
   - **Language Preferences** are global to both modes. Desktop Core owns the active choices, comparison baseline, three-way merge rules, conflict decisions, retry state, first-launch setup, warnings, pending save lock, and batch lock (ADR-0019). The open dialog keeps its uncommitted **Language Preferences Draft** in the Slint view, separate from each mode's live `SettingsDraft`. The Slint host loads and runs locked read-merge-write saves off the UI thread through the storage port. A missing file opens setup. Corrupt file content (readable bytes with invalid UTF-8 or invalid preference data) warns, skips setup, and stays intact until an explicit Settings Save replaces it; OS read errors warn without promising replacement and never authorize overwrite.
   - Saving adopts the merged result and recomputes previews from the accepted manifests without changing selection, order, manual assignments or job snapshots. Incoming scans use the latest choices. A separate Inspector query for assets subtitles runs outside `ScanState` and discards stale results.
   - **Settings Drafts (`draft.rs`)**: per-mode user-typed strings plus dry-run/no-cache toggles (not persisted across launches); `step_draft` and complexity clamping live in the core, and `BatchRequest` construction + validation run exclusively here.
   - **Run Log (`log.rs`)**: per-mode 2000-line ring of typed `LogLine`s (`LogKind` set at the source in `mkv-core` and core, with no `[ERR]` prefix). Run clears its mode's log once its request resolves.
   - **Job & Inspection Lifecycle (`coordinator.rs`, `job.rs`, `control.rs`, `inspection.rs`)**: single global `JobSlot` with two-phase stop (`Condvar`-backed wait, 2 s cooperative cancel then abort), independent supervisor `JobSnapshot` for Item Settlement (ADR-0008), single-mutex `ScanState` (`Mutex<ScanInner>` + `Condvar`), and `DirectoryIdentity` canonical-path comparisons.
   - **Telemetry & Heartbeat (`telemetry.rs`, `actor/timers.rs`)**: polls CPU/RAM/process disk write rate every 1 s while busy (also advancing row elapsed labels and the batch clock on that tick) and every 30 s while idle; paused when `ViewVisible(false)`.

3. **Thin Host Boundary**:
   - The native host calls `CoreHandle::dispatch(Intent)` directly in-process and renders `ViewState` / `LogBatch`. Views keep only UI-local state (active filter tab, open drawers/sheets/dialogs, theme).
