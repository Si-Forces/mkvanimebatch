# crates/mkv-desktop-core/CLAUDE.md

Toolkit-agnostic Desktop Core (ADR-0016). Depends on `mkv-core` only — no GUI toolkit or wire-serialization (`serde`) dependencies. For the Slint host, see `desktop-slint/CLAUDE.md`.

## Lifecycle & actor invariants

- **Single job & stop**: one job at a time; stopping is two-phase (2 s cooperative cancel, then pipeline abort, synchronized via `Condvar`).
- **Independent settlement**: the supervisor reduces events into its own private `JobSnapshot` to settle open items and report `JobSink::done`, so teardown never depends on the actor. The actor reduces the same stream via `JobSnapshot::apply_at` into whole published `ViewState` snapshots.
- **Publication cap**: at most every 66 ms, flushing immediately before `dispatch` replies except `edit_draft`, `step_draft`, `set_preset`, and `view_visible` (coalesced). Rebuilds only the changed mode's `ModeView`.
- **Run/Stop locking**: Run replies once start settles (resolve, forced scan, preflight, launch); Stop replies once teardown finishes. Both queues and drafts lock while a start or job holds the batch; user scans are refused in both modes pre-launch and in the job's own mode while running.
- **Run Log & telemetry**: retains 2000 typed lines/mode (`Publisher::logs`); Run clears its mode's log once its request resolves. Telemetry samples 1 s busy (also advancing elapsed row labels and the batch clock) / 30 s idle, paused when `!view_visible`.
- **Directory identities**: construct `DirectoryIdentity` only from `canonicalize` output (`from_canonical_path`); Queue and Run preflight compare identities byte for byte. Each mode's remembered scan path text only decides what stays on screen during a scan.
