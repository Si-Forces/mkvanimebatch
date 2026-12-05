# crates/mkv-desktop-core/CLAUDE.md

Toolkit-agnostic Desktop Core side of the Engine Bridge (ADR-0016). For host adapters, see `desktop-tauri/CLAUDE.md` and `desktop-slint/CLAUDE.md`.

## Runtime & job lifecycle

- Tasks run on the tokio `Handle` the host passes to `JobState::new` and `Core::spawn`.
- Only one job runs at a time. Stopping is two-phase: a 2 s cooperative cancel, then an abort of the pipeline task.
- The engine streams `JobEvent`s and log lines over two tokio mpsc channels forwarded through `JobSink` (`ActorSink` in prod, recording sink in tests).
- **Independent settlement**: the supervisor reduces events into its own private `JobSnapshot` to settle the job and emit `job-done`, so teardown never depends on the actor. The actor reduces the same stream via `JobSnapshot::apply_at` (on tokio's clock so paused-time tests advance it) into the published snapshot.

## Actor, View State & cadence

- The actor owns each mode's queue, scan, Settings Draft, Run Log and outcome, plus the one Job Coordinator shared by both modes. It applies `dispatch` Intents and publishes whole View State snapshots (no diffs — native views read in-process).
- **Publication cap**: at most every 66 ms, flushing immediately before `dispatch` replies except `edit_draft`, `step_draft`, `set_preset`, and `view_visible` (which coalesce under the cap), and before `job-done`. Rebuilds only the `ModeView` of a mode that changed, laying status over each row's cached base.
- **Run/Stop locking**: a Run replies once start settles (resolve, forced scan, preflight, launch), and Stop once teardown finishes. While a start or job holds the batch, both queues and drafts are locked; user scans are refused in both modes while a start is pre-launch, and only in the job's own mode once running.
- **Run Log**: retains the newest 2000 lines per mode. Each append or clear emits immediately as a `job-log` `LogBatch`; a Run clears its mode's log once its request resolves.
- **Telemetry & Presentation Heartbeat**: samples via `Sampler` every 1 s busy / 30 s idle, paused while `view_visible` is false. Heartbeat ticks on each whole second of the active batch clock while visible, marking only the job's mode changed.

## Directory identities (strict invariant)

Every directory identity crossing the bridge must use `display_canonical_path` (canonical path with any `\\?\` prefix stripped): `ScanDirectory` resolution (`inspection::canonicalize_directory`), `canonical_dir`, `ModeView.directory`, `JobSnapshot.input_dir`, and `BatchStart.input_dir`. Queue and Run preflight compare directories byte-for-byte with no normalization, so a mismatch silently breaks selection and ordering.
