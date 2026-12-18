# System Architecture — MKV Anime Batch

## 1. Overview

MKV Anime Batch is a Rust workspace for batch remuxing and extracting anime fansub Matroska (`.mkv`) releases on Linux and Windows. It ships as two front ends sharing one in-process media engine:

- **`mkv-anime-batch`** (`desktop-slint`): Native Slint 1.19 desktop application built over the toolkit-agnostic `mkv-desktop-core`.
- **`mkv-cli`** (`crates/mkv-cli`): Headless command-line adapter for scripting and automation.

Video streams are never re-encoded. Native Rust EBML parsing handles fast preflight inspection, while external `mkvmerge`, `mkvextract`, and `ffmpeg` (`libopus`) execute container writes, extraction, fallback probing, and FLAC→Opus audio transcoding.

## 2. Workspace Topology

```
mkvanimebatch/
├── crates/
│   ├── mkv-core/          # Media Engine: EBML probing, episode/asset matching, fonts, remux/extract pipeline
│   ├── mkv-cli/           # Standalone CLI front end (JSON --plan, NDJSON --events, summary)
│   └── mkv-desktop-core/  # Toolkit-agnostic Desktop Core: actor, Engine Bridge, queue/draft/log/telemetry
├── desktop-slint/
│   ├── src/               # Thin native Slint host: Publisher, intent wiring, dialogs, window chrome
│   ├── ui/                # Generated-only Slint UI crate (mkv-anime-batch-ui, edition 1.19, std-widgets)
│   └── packaging/         # Linux .desktop entry and AppImage build script
├── docs/adr/              # Architecture Decision Records
└── scripts/               # jj/git hooks, review gate, release-page generator, Node tests
```

Key workspace boundaries (enforced by tests and CI):
- `mkv-desktop-core` depends on `mkv-core` only — zero GUI toolkit (`slint`, `winit`, `skia`, `tauri`) or IPC serialization (`serde`) dependencies (ADR-0016).
- Every crate enforces `unsafe_code = "forbid"` except `desktop-slint/ui` (`unsafe_code = "deny"`, generated-only `slint::include_modules!();`) because `slint-build`'s vtable macro expands `#[allow(unsafe_code)]` (ADR-0017).
- `[profile.release]` keeps `panic = "unwind"` (compile-checked in `mkv-core`) so worker and pipeline panics are isolated instead of crashing the desktop process (ADR-0007, ADR-0017).

## 3. Media Engine (`crates/mkv-core`)

Owns every decision about what ends up in an output file. See [crates/mkv-core/CONTEXT.md](crates/mkv-core/CONTEXT.md) for domain terms.

- **Probing & Caching (`ebml.rs`, `scan.rs`, `inspect.rs`)**:
  - `scan_mkv_files` fails with the path and OS reason when it cannot open the Input Directory, before any cache prune or `BatchStart`; it skips unreadable subdirectories and entries, and a readable empty directory scans as empty.
  - `probe_video` runs native EBML container parsing on `spawn_blocking` and falls back to async `mkvmerge -J` only on error or panic (ADR-0006, ADR-0013).
  - `inspect::inspect_videos` bounds bulk probes to `(workers * 2).clamp(2, 16)` and shares `PersistentInspectCache` (`inspect_cache.json`, keyed on path, size, and mtime, streamed atomically via `BufWriter`).
- **Episode Parsing & Asset Resolution (`domain.rs`, `assets.rs`)**:
  - `domain.rs` parses season, `EpisodeType` (`Episode`, `Part`, `Ova`, `Special`), and episode numbers (preserving 1–2 digit numeric fractions while rejecting audio-channel layouts like `5.1` / `2.0`).
  - `ReleasePreparer` caches per-directory scans, font directories, and `AssetResolver` indices across shared ancestors.
  - Subtitle source precedence (source beats language): manual `TrackAssignment` → adjacent external → embedded → nearest ancestor external → `--assets-dir` fallback (ADR-0004, ADR-0008). Within one directory, exact season beats open season, then ASS > other formats, then language (`ind` > `und` > `eng` > other), then dialogue keywords.
  - Audio selection prefers Japanese, then `und`, then stereo dialogue tracks; commentary tracks are chosen only when all audio tracks are commentary. FLAC audio is transcoded to Opus; other codecs are copied.
  - Covers (`_cover` > `.cover` > adjacent bare stem > `cover` > `folder`) and chapter XMLs resolve nearest-directory first, exact season before open; unnumbered chapter XMLs are claimed only from the video's own directory when unambiguous across all videos in that directory.
- **Transactional Fonts (`fonts.rs`)**:
  - `FontRegistry` indexes existing destination fonts by byte size without eager hashing, hashes staged fonts with BLAKE2b outside the lock on `promote`, and lazily hashes same-size seeded fonts on first collision (ADR-0003, ADR-0013). RAII `FontClaimsGuard` releases unpromoted claims on failure or cancellation.
- **Request Resolution & Pipeline (`request.rs`, `preset.rs`, `remux_plan.rs`, `remux.rs`, `extract.rs`, `pipeline.rs`, `media_tool.rs`)**:
  - `BatchRequest::resolve` is the single validation and defaulting path producing `PipelineConfig` and `EffectiveSettings`. Presets (`balanced`, `fast`, `hifi`, `custom`) set bitrate and complexity only; `workers` defaults to `available_parallelism().clamp(1, 16)`, `io_jobs` defaults to `2`, and `auto` `ffmpeg_threads` caps FLAC decoding threads to `(cores / workers).clamp(1, 4)` (ADR-0008, ADR-0013).
  - Pre-probe checks validate `selected_items`, `TrackAssignment` targets, and output destination collisions (remux forbids outputs inside `--input-dir` outside `Output/` and overwriting discovered sources).
  - Global `tokio::task::JoinSet` bounded by `workers`; `io_semaphore` (`io_jobs`) gates only `mkvmerge`/`mkvextract` and atomic file promotion so FLAC→Opus transcoding overlaps with other episodes' muxing (ADR-0011).
  - External tools execute exclusively through `MediaToolRunner` with `kill_on_drop(true)`. Exit code 1 from MKVToolNix is treated as success with warnings; any non-zero `ffmpeg` exit is an error.
  - Three output streams: typed `JobEvent`s (carrying monotonic `duration_sec`), typed `LogLine`s (`LogKind`), and `tracing` Engine Diagnostics (`warn` default, `RUST_LOG` override).

## 4. Desktop Core (`crates/mkv-desktop-core`)

Toolkit-agnostic actor managing all desktop state and presentation values (ADR-0016). See [desktop-slint/CONTEXT.md](desktop-slint/CONTEXT.md).

- **Actor (`actor.rs`, `actor/start.rs`, `actor/timers.rs`)**: single Tokio task with an unbounded inbox for `Intent`s, `JobEvent`s, `LogBatch`es, and timers. Publishes whole `ViewState` snapshots in-process via `Publisher` (66 ms coalescing cap; immediate flush before non-draft replies).
- **Queue, Drafts, Logs & Presentation (`queue.rs`, `draft.rs`, `log.rs`, `presentation.rs`, `inspector.rs`)**:
  - Per-mode `Queue` (manifest, selection, reorder, 1:1 Track Assignments), `SettingsDraft` (in-memory only, validated exclusively by Desktop Core), and 2000-line `RunLog` ring (cleared when a Run's request resolves).
  - Derives every displayed label, typed `PillTone`, single-line `meta`, filter counts, progress segments, batch clock, and Episode Inspector `Rung` ladder.
- **Engine Bridge & Coordination (`job.rs`, `snapshot.rs`, `control.rs`, `coordinator.rs`, `inspection.rs`)**:
  - Single global `JobSlot` across Remux and Extract; two-phase stop (2 s cooperative cancel, then task abort, synchronized via `Condvar`) running off the UI and Tokio worker threads.
  - Supervisor maintains a private `JobSnapshot` to perform Item Settlement (authoring `ItemComplete` for any participant left open when a job ends) independent of the actor (ADR-0008).
  - `ScanState` serializes directory scans behind one `Mutex<ScanInner>` + `Condvar`; `DirectoryIdentity` canonical paths are compared byte-for-byte.
- **Telemetry (`telemetry.rs`)**: polls host CPU/RAM and app+child process disk write rate every 1 s while busy (also advancing row elapsed labels and the batch clock) and every 30 s while idle; paused while the window is occluded, which only X11 reports.

### Planned Remux audio preview ([#296](https://github.com/Si-Forces/mkvanimebatch/issues/296))

During in-process inspection, the engine will reuse Remux track selection and supply the selected track’s label, codec and channel count. CLI `--plan` v2 will keep its existing JSON and all-track summary. A JSON round trip therefore loses the selection.

The queue row and Episode Inspector will show only the selected track. For FLAC, Desktop Core will apply `mkv_core::remux::capped_opus_bitrate` to the current draft. An unknown channel count leaves the requested bitrate unchanged and omits the layout.

| Source audio | Preview with a 320k request |
| --- | --- |
| Japanese mono FLAC and English stereo FLAC | `FLAC 1.0 → Opus 256k` |
| Stereo FLAC | `FLAC 2.0 → Opus 320k` |
| FLAC with unknown channel count | `FLAC → Opus 320k` |
| Japanese stereo AAC and English mono FLAC | `AAC 2.0 · passthrough` |

Settings and presets retain the requested bitrate. Draft changes refresh both previews without rescanning, even for completed episodes. The Run Log continues to report when the engine caps a track’s bitrate during execution.

The inspector shows `No audio` only after successful inspection finds no audio tracks. It shows `Inspection failed` when inspection fails and `Unknown` when inspection data is unavailable. The queue row retains the detailed inspection error.

## 5. Native Slint Host (`desktop-slint`) & CLI (`crates/mkv-cli`)

- **Slint Host (`desktop-slint`, ADR-0017)**:
  - Renders `ViewState` and `LogBatch` into Slint models (`publisher.rs`, `queue.rs`, `inspector.rs`, `settings.rs`, `jobs.rs`, `run_log.rs`, `telemetry.rs`) using `std-widgets.slint` plus frameless glass panes (`backdrop-blur: 10px` on Skia OpenGL).
  - `renderer.rs` defaults to Skia OpenGL and honors `MKV_RENDERER=software`, or a software choice saved by 2.0.0-rc.1, for software rendering (faked glass).
  - `intents.rs` dispatches `Intent`s directly to `CoreHandle::dispatch`; `rfd` folder/file dialogs run on `spawn_blocking`.
  - `appearance.rs` follows `Palette.color-scheme` and persists user light/dark overrides under `<config_dir>/com.mkvanimebatch.desktop/appearance`.
  - `diagnostics.rs` writes Engine Diagnostics to `<data_local_dir>/com.mkvanimebatch.desktop/logs/mkv-anime-batch.log` (truncated at startup if > 1 MB) and stderr.
- **CLI (`crates/mkv-cli`, ADR-0014)**:
  - Thin argument parser supporting `--plan` (Manifest v2 JSON), `--events` (v1 `@event:` NDJSON), `--dry-run`, `--selected-item` / `--selected-items`, `--assignments`, `--clear-cache`, and executable-name default (`mkv-extract`).
  - Exit codes: `0` success, `1` invalid arguments / item error / fatal error, `130` batch cancelled via Ctrl-C or SIGTERM.

## 6. Architecture Decision Records

| ADR | Summary | Status |
| :--- | :--- | :--- |
| [0001](docs/adr/0001-sidecar-contract-and-structured-planning.md) | Sidecar contract (Manifest v2 & CLI `--events` still active) | Superseded |
| [0002](docs/adr/0002-unified-asset-resolver-and-batch-runner.md) | Unified `AssetResolver` & decoupled mode pipelines | Accepted |
| [0003](docs/adr/0003-transactional-font-extraction.md) | Two-phase transactional font extraction & BLAKE2b dedup | Accepted |
| [0004](docs/adr/0004-resolution-precedence-and-conventions.md) | Subtitle, cover, chapter, font, and episode numbering precedence | Accepted |
| [0005](docs/adr/0005-rust-engine-migration-and-workspace-topology.md) | Rust media engine & Cargo workspace layout | Accepted |
| [0006](docs/adr/0006-hybrid-ebml-probing-and-channel-streaming.md) | Hybrid EBML/fallback probing & Tokio channel streaming | Accepted |
| [0007](docs/adr/0007-in-process-engine-bridge.md) | In-process Engine Bridge (rules carried into ADR-0016/0017) | Superseded |
| [0008](docs/adr/0008-typed-engine-bridge-and-track-assignment-model.md) | `BatchRequest::resolve`, `PresetProfile`, fail-fast `TrackAssignment`, Item Settlement | Accepted |
| [0009](docs/adr/0009-streaming-card-progress-and-item-duration-model.md) | Ring progress, centralized heartbeat, monotonic `Item Duration` | Accepted |
| [0010](docs/adr/0010-mainline-rust-cutover-and-python-decommissioning.md) | Pure-Rust mainline cutover & Python removal | Accepted |
| [0011](docs/adr/0011-selected-items-queue-and-concurrency-pipelining.md) | `selected_items`, global `JoinSet`, dual-governor `io_jobs` | Accepted |
| [0012](docs/adr/0012-track-assignment-override-execution-and-seam-unification.md) | End-to-end `TrackAssignment` overrides, ms units & explicit-zero sync guard | Accepted |
| [0013](docs/adr/0013-asynchronous-probing-and-transcode-governance-performance-overhaul.md) | Async probing, complexity 5, decoder thread cap, lazy font seeding | Accepted |
| [0014](docs/adr/0014-cli-selected-items-execution-and-manifest-filtering.md) | CLI `--selected-item`/`--selected-items` & manifest filtering | Accepted |
| [0015](docs/adr/0015-per-package-webkitgtk-dmabuf-renderer-scoping.md) | Per-package WebKitGTK DMABUF renderer scoping (Tauri host removed) | Superseded |
| [0016](docs/adr/0016-toolkit-agnostic-desktop-core.md) | Toolkit-agnostic `mkv-desktop-core` actor & presentation derivation | Accepted |
| [0017](docs/adr/0017-slint-native-desktop-host-and-packaging.md) | Native Slint 1.19 desktop host, renderer selection, and Linux/Windows packaging | Accepted |
| [0018](docs/adr/0018-home-path-publication-checks.md) | Home-path checks before publishing (PR publishing command removed) | Superseded |
