# crates/mkv-desktop-core/CLAUDE.md

Toolkit-agnostic Desktop Core (ADR-0016). For the desktop host adapter, see `desktop-slint/CLAUDE.md`.

## Lifecycle & actor invariants

- **Single job & stop**: one job at a time; stopping is two-phase (2 s cooperative cancel, then pipeline abort).
- **Independent settlement**: the supervisor reduces events into its own private `JobSnapshot` to settle the job and report `JobSink::done`, so teardown never depends on the actor. The actor reduces the same stream via `JobSnapshot::apply_at` (on tokio's clock so paused-time tests advance it) into whole published `ViewState` snapshots (no diffs — native views read in-process).
- **Publication cap**: at most every 66 ms, flushing immediately before `dispatch` replies except `edit_draft`, `step_draft`, `set_preset`, and `view_visible` (coalesced), and before forwarding a job's `done` (`Publisher::done`). Rebuilds only the changed mode's `ModeView`.
- **Run/Stop locking**: Run replies once start settles (resolve, forced scan, preflight, launch), Stop once teardown finishes. Both queues and drafts lock while a start or job holds the batch; user scans are refused in both modes pre-launch and in the job's own mode while running.
- **Run Log & cadence**: retains 2000 lines/mode, forwarding each batch at once (`Publisher::logs`) (Run clears its mode's log once its request resolves). Telemetry samples 1 s busy / 30 s idle, paused when `!view_visible`. Presentation Heartbeat ticks on each whole second of the active batch clock while visible, marking only the job's mode changed.
- **Directory identities**: build a `DirectoryIdentity` only from `canonicalize` output (`from_canonical_path`) or a manifest's `canonical_dir`; the type strips `\\?\` but cannot check that a string is canonical, and Queue and Run preflight compare identities byte for byte.
