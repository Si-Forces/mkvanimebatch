# System Architecture Specification (`mkvanimebatch`)

> **Version**: 2.0.0  
> **Topology**: Rust workspace (engine library + Desktop Core + Slint desktop app + CLI)  
> **Reference Contexts**: [Context Map](./CONTEXT-MAP.md) · [Media Engine](./crates/mkv-core/CONTEXT.md) · [Desktop Application](./desktop-slint/CONTEXT.md)

---

## 1. Executive Summary

**`mkvanimebatch`** batch-processes anime fansub collections: it remuxes Matroska episodes with the best matching subtitle, chapters, cover, fonts, and a single audio track (FLAC transcoded to Opus), or extracts subtitles, chapters, covers, and fonts from them. Releases are often split across season directories, carry external subtitle revisions next to or above the video, repeat the same fonts in every episode, and need subtitle timing offsets.

The system provides:

1. **Hybrid inspection**: a native Rust EBML parser reads track, attachment, and chapter metadata; `mkvmerge -J` is the fallback when native parsing fails.
2. **Fansub heuristics**: episode identity parsing, audio track ranking (Japanese, then undetermined, then stereo; commentary tracks only as a last resort), and subtitle ranking (Indonesian, then undetermined, then English; ASS above other formats).
3. **Transactional font extraction**: fonts are claimed by `(name, size)`, staged, deduplicated by BLAKE2b-512 content hash, then promoted or released (`claim` → stage → `promote`/`release`).
4. **Two concurrency limits**: `workers` bounds concurrently processed items; the `io_jobs` semaphore bounds the muxing (`mkvmerge`) and extraction (`mkvextract`) phases, so Opus transcoding overlaps with muxing.
5. **Atomic outputs**: work is staged in temporary directories inside the destination and moved into place with `promote_file`, which copies only across device boundaries. Scratch directories are removed when dropped, including on error and cancellation.
6. **One engine, two front-ends**: `crates/mkv-core` runs in-process inside the Slint desktop app (`desktop-slint`, via `crates/mkv-desktop-core`) and the terminal CLI (`crates/mkv-cli`).

---

## 2. Context Map & Domain Language

The system has two bounded contexts connected by an in-process integration layer.

```mermaid
flowchart TD
    subgraph DesktopContext["Desktop Application Context (crates/mkv-desktop-core + desktop-slint)"]
        UI["Slint UI\n(desktop-slint/ui/*.slint)"]
        HOST["Slint Host\n(publisher.rs, intents.rs, queue.rs,\ninspector.rs, settings.rs, jobs.rs)"]
        EB["Desktop Core & Engine Bridge\n(crates/mkv-desktop-core)"]
        TS["System Telemetry\n(sysinfo)"]
    end

    subgraph MediaEngineContext["Media Engine Context (crates/mkv-core)"]
        MAN["Inspection Manifest\n(manifest.rs)"]
        BP["Batch Pipeline\n(pipeline.rs)"]
        AR["Asset Resolver\n(assets.rs)"]
        FR["Font Registry\n(fonts.rs)"]
        TSM["Track Selection Model\n(domain.rs)"]
        EBML["EBML Parser & Prober\n(ebml.rs / scan.rs)"]
        PIC["Persistent Inspect Cache\n(inspect_cache.json)"]
        RX["Remux Engine\n(remux.rs)"]
        EX["Extract Engine\n(extract.rs)"]
    end

    subgraph ExternalTools["Host External Binaries"]
        MKVMERGE["mkvmerge"]
        MKVEXTRACT["mkvextract"]
        FFMPEG["ffmpeg (libopus)"]
    end

    subgraph StandaloneCLI["CLI Adapter"]
        CLI["mkv-cli\n(crates/mkv-cli)"]
    end

    UI -->|Callbacks| HOST
    HOST -->|In-process CoreHandle::dispatch (Intents)| EB
    EB -->|Inspection Coordinator| MAN
    EB -->|BatchRequest / CancellationToken| BP
    BP -->|JobEvent mpsc channel| EB
    BP -->|Log line mpsc channel| EB
    EB -->|SlintPublisher: ViewState, LogBatch| HOST
    HOST -->|Slint properties & VecModels| UI
    EB --> TS

    CLI -->|BatchRequest| BP
    CLI -->|plan mode| MAN
    BP -->|JobEvent channel in events mode, PipelineSummary| CLI

    MAN --> EBML
    BP --> AR
    BP --> FR
    BP --> TSM
    BP --> EBML
    EBML --> PIC
    BP --> RX
    BP --> EX

    EBML -.->|Fallback Probe| MKVMERGE
    RX -->|Transcode Audio| FFMPEG
    RX -->|Multiplex Container| MKVMERGE
    EX -->|Extract Tracks/Chapters/Attachments| MKVEXTRACT
```

### Ubiquitous Language & Core Terminology

The vocabulary lives with the context that owns it:

- [Media Engine Context](./crates/mkv-core/CONTEXT.md): release discovery, asset resolution, track scoring, fonts, and the execution model.
- [Desktop Application Context](./desktop-slint/CONTEXT.md): queue projection, the Engine Bridge, and the desktop coordinators.

A term used by both contexts is defined once, by the context that produces it, and linked from the consumer.

---

## 3. Workspace Topology & Module Organization

The Cargo workspace shares one version and edition 2021:

```
mkvanimebatch/
├── Cargo.toml                       # Workspace root manifest (crates/mkv-core, crates/mkv-cli, crates/mkv-desktop-core, desktop-slint, desktop-slint/ui)
├── CONTEXT-MAP.md                   # Context boundaries and relationships
├── AGENTS.md                        # Agent entry point: invariants, commands, workflow gates
├── README.md                        # User guide and CLI/GUI reference
├── docs/
│   ├── adr/                         # Architectural Decision Records (0001 - 0018)
│   └── agents/                      # Domain docs, issue tracker, and triage label conventions
├── crates/
│   ├── mkv-core/                    # Engine library
│   │   ├── Cargo.toml
│   │   ├── CONTEXT.md               # Media Engine bounded context
│   │   ├── src/
│   │   │   ├── lib.rs               # Module declarations
│   │   │   ├── domain.rs            # Episode parsing, natural sort, language detection, track scoring, output naming, promote_file
│   │   │   ├── cpu.rs               # Crate-private: physical core count (/proc/cpuinfo on Linux, capped at available_parallelism) and transcode thread governor
│   │   │   ├── ebml.rs              # Native EBML/Matroska metadata parser
│   │   │   ├── scan.rs              # MKV and asset discovery, mkvmerge -J fallback probe, PersistentInspectCache
│   │   │   ├── assets.rs            # AssetResolver, SubIndex, ChapterIndex, CoverIndex, ReleasePreparer (release preparation)
│   │   │   ├── fonts.rs             # Fonts directory lookup, FontRegistry, FontHashMemo, FontClaimsGuard
│   │   │   ├── inspect.rs           # Crate-private: inspect_videos, the one cancellable bulk probe fan-out behind Inspect and remux planning
│   │   │   ├── item_id.rs           # ItemId, the canonical identity of a discovered video, built only normalized; plus get_item_id, the root-relative path ID of release directories and subtitle candidates
│   │   │   ├── log_line.rs          # Crate-private: LogKind and LogLine (the Log Channel line: its kind and its text), re-exported from pipeline
│   │   │   ├── manifest.rs          # InspectionManifest generation and metadata summaries
│   │   │   ├── media_tool.rs        # Media Tool invocation: MediaToolRunner port, SubprocessRunner adapter, run() with the exit-code policy
│   │   │   ├── preset.rs            # PresetProfile catalog and lookup
│   │   │   ├── request.rs           # BatchRequest, TrackAssignment, request resolution (validation, preset layering, defaults), EffectiveSettings, assignments JSON parsing
│   │   │   ├── remux.rs             # Track selection, ffmpeg/mkvmerge argument building, remux execution
│   │   │   ├── remux_plan.rs        # Crate-private: RemuxPlanner, the Remux Plan decided for each item before execution
│   │   │   ├── extract.rs           # mkvextract invocation for subtitles, chapters, covers, and fonts
│   │   │   └── pipeline.rs          # BatchPipeline, JobEvent and log channels, tokio JoinSet scheduling
│   │   ├── benches/                 # bench_pipeline.rs (BatchRequest::resolve throughput, warm-cache remux/extract dry runs); bench_real_media.rs (cold-cache remux of a real corpus across worker counts at io_jobs = 2, local only; CI runs only its self-check)
│   │   └── tests/                   # Integration suites (test_assets, test_cross_regex, test_domain, test_extract, test_fonts, test_media_tool, test_pipeline, test_pipeline_assignments, test_pipeline_font_memo, test_real_remux, test_remux, test_scan, test_season_matching); common/ holds ScriptedRunner and shared fixtures
│   ├── mkv-cli/                     # CLI binary
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── args.rs              # Argument parsing, executable-name mode default, selected-item normalization, help text
│   │   │   └── main.rs              # --plan, --events, --clear-cache, signal handling, exit codes
│   │   └── tests/                   # test_diagnostics: the stderr diagnostics subscriber
│   └── mkv-desktop-core/            # Desktop Core (ADR-0016): the Engine Bridge, with no UI toolkit dependency
│       ├── Cargo.toml
│       ├── tests/fixtures/          # Golden fixtures (settlement-events.json, the Item Settlement wording)
│       └── src/
│           ├── lib.rs               # Module declarations
│           ├── actor.rs             # Desktop Core actor: one inbox, Intents, each mode's queue, scan, Settings Draft and Run Log, the published Job Snapshot and telemetry, each mode's inspected row, coalesced View State publication (<= ~15 Hz) through the Publisher seam, CoreHandle, ActorSink
│           ├── actor/tests.rs       # The actor's tests and the test helpers its submodules share (RecordingPublisher, FakeInspector, ready)
│           ├── actor/start.rs       # The start of a Run (resolve, forced scan, preflight, launch) and the Stop that cancels it or tears its job down, driven by the actor, with the Run Log lines they write
│           ├── actor/timers.rs      # The telemetry cadence (1 s while busy, 30 s idle, none while the view is hidden, no overlapping samples) and the Presentation Heartbeat (each whole second of the job's clock while the batch clock runs and the view is visible)
│           ├── coordinator.rs       # Job Coordinator: the phases (idle, starting, running, stopping) and the owning mode, and the pure preflight of a Run's captured Queue Selection
│           ├── draft.rs             # Settings Draft per mode: the form as typed, EditDraft, StepDraft (a stepper's next value, within the engine's bounds) and SetPreset rules, the BatchRequest a Run builds from it
│           ├── inspection.rs        # Inspection Coordinator: Inspector port (also clears the session cache), EngineInspector, in-flight registry per (Directory Identity, no_cache), canonicalize_directory
│           ├── queue.rs             # Queue Tracker model per mode: Inspection Manifest, Queue Selection and order, Track Assignments, rows with the Job Snapshot laid over a cached row base (name, release, meta line)
│           ├── presentation.rs      # Presentation values (pure): row labels, tones, hover texts, meta lines and filter buckets, durations, Finder-style paths, the list header, count text, batch clock, progress segments, filter counts, library, subtitle ladder, the job controls and the worker chips
│           ├── inspector.rs         # Episode Inspector (pure): the InspectorView of the picked row, else the first
│           ├── control.rs           # Session inspect cache (InspectCacheState), resolve_canonical, launch, the Launcher port and EngineLauncher (a Run's resolve, launch and stop on the blocking pool), ScanState, job and scan teardown, shutdown
│           ├── log.rs               # Run Log per mode: the newest 2000 lines, generation, error count, LogBatch and LogView, the Finder-style display text
│           ├── job.rs               # JobState (Job Slot, supervisor with its private settlement ledger, two-phase stop, start gate) on the adapter's tokio Handle, JobSink seam, display_canonical_path
│           ├── snapshot.rs          # Job Snapshot: a plain value with the event reducer (apply, or apply_at a given monotonic instant) and Item Settlement
│           └── telemetry.rs         # TelemetryState: sysinfo CPU, RAM, and engine process write-rate sampling; the Sampler port, EngineSampler (on the blocking pool), TelemetryView (texts and 40 samples per series)
└── desktop-slint/                   # Native Slint desktop app (`mkv-anime-batch`, ADR-0017)
    ├── Cargo.toml                   # Host manifest + cargo-deb / cargo-generate-rpm packaging metadata
    ├── CONTEXT.md                   # Desktop Application bounded context
    ├── PARITY.md                    # Capability and parity inventory
    ├── build.rs                     # `slint_debug_info` cfg; Windows exe icon and version resources (`tauri-winres`)
    ├── icons/                       # App icons (`icon.svg` master, PNG sizes, `icon.ico`)
    ├── packaging/                   # `mkv-anime-batch.desktop` launcher entry and `build-appimage.sh`
    ├── benches/
    │   └── queue_scroll.rs          # FrameStats scroll + 15 Hz churn + glass drawer bench
    ├── src/
    │   ├── main.rs                  # Entry point, BackendSelector (Skia GL / software), XDG app id, winit window chrome, close teardown
    │   ├── appearance.rs            # Theme (System / Light / Dark), Reduce transparency & motion, real blur gating, OS preference seeding
    │   ├── diagnostics.rs           # Engine Diagnostics subscriber: log file + stderr + panic hook (ADR-0017 decision 9)
    │   ├── inspector.rs             # Episode Inspector, Library and subtitle ladder mapping + subtitle file picker
    │   ├── intents.rs               # Ordered Intent dispatcher (`CoreHandle::dispatch`), boot state, `rfd` folder/file pickers
    │   ├── jobs.rs                  # Run/Stop/ClearCache wiring, confirm/notice dialog queue, job controls mapping
    │   ├── opaque.rs                # Linux Wayland opaque-region hint while maximized
    │   ├── publisher.rs             # SlintPublisher: coalesced event-loop handoff of ViewState and Run Log batches
    │   ├── queue.rs                 # Per-mode row model (`VecModel<QueueRow>`), in-place diffing (`diff_rows`), filter & reveal
    │   ├── renderer.rs              # Renderer choice persistence, GPU failure watchdog, restart dialog (`zenity`/`kdialog`/`rfd`)
    │   ├── run_log.rs               # Per-mode virtualized Run Log console (`VecModel<LogRow>`), clipboard Copy (`arboard`)
    │   ├── settings.rs              # Settings sheet draft write-back, pending-edit guards, stepper hold-to-repeat, presets
    │   ├── surface_skia_tests.rs    # GPU row-cache unit tests + ignored real-window Skia OpenGL regression test
    │   ├── telemetry.rs             # Telemetry sparkline `Path` geometry and winit window visibility tracker
    │   └── ui_tests.rs              # Headless Slint testing-backend UI, layout, accessibility, tooltip, and WCAG AA contrast tests
    └── ui/                          # Generated UI crate (`mkv-anime-batch-ui`, `unsafe_code = "deny"`, generated-only)
        ├── Cargo.toml               # Exact `skia-bindings` `no-compile` pin + workspace Slint pin
        ├── build.rs                 # `slint-build` with edition 1.19 and fluent style
        ├── src/lib.rs               # `slint::include_modules!();` only
        ├── fonts/                   # Embedded variable TTFs (Onest, Unbounded, JetBrains Mono) + OFL license texts
        └── *.slint                  # `app.slint`, `theme.slint`, `title-bar.slint`, `queue.slint`, `inspector.slint`, `settings.slint`, `jobs.slint`, `log.slint`, `focus.slint`, `font-probe.slint`
```

---

## 4. Media Engine (`crates/mkv-core`)

The `mkv-core` crate holds the domain rules and runs the batch pipelines.

### 4.1 Hybrid EBML Probing & Inspection

```mermaid
flowchart TD
    Start([Probe Video Request]) --> CacheCheck{Inspect Cache Entry?}
    CacheCheck -- Yes --> ValidateSig{FileSignature Match?\nsize & mtime_ns}
    ValidateSig -- Yes --> ReturnCache[Return Cached Metadata]
    ValidateSig -- No --> NativeProbe[Native EBML Probe\nebml::probe_ebml_native]
    CacheCheck -- No --> NativeProbe

    NativeProbe --> CheckSuccess{Native Parsing\nSucceeded?}
    CheckSuccess -- Yes --> StoreCache[Store in PersistentInspectCache]
    CheckSuccess -- No --> Fallback[Fallback Inspector\nmkvmerge -J]

    Fallback --> CheckMKS{Exit 0 and container\nrecognized?}
    CheckMKS -- Yes --> StoreCache
    CheckMKS -- No --> ReturnErr[Return Error]

    StoreCache --> ReturnMeta[Return MkvmergeMetadata]
```

1. **Native parser (`ebml.rs`)**:
   - Requires an EBML Header (`0x1A45DFA3`) followed by a Segment (`0x18538067`).
   - Scans top-level elements up to the first Cluster, reading `Tracks` (`0x1654AE6B`) and `Attachments` (`0x1941A469`) and noting `Chapters` (`0x1043A770`). Elements placed after the clusters are reached through the `SeekHead` (`0x114D9B74`); a file with clusters but no SeekHead before them fails over to `mkvmerge -J`.
   - Reads track `TrackType` (video, audio, subtitles), `CodecID`, `Language` (falling back to the primary subtag of `LanguageIETF`), `Name`, `PixelWidth`/`PixelHeight`, and audio `Channels` (default 1 when absent). `TrackNumber`, `FlagDefault`, and `FlagForced` are only validated; track IDs are assigned sequentially in file order, as mkvmerge numbers them.
   - Reads attachment `FileName`, `FileMimeType`, and `FileData` size. Chapters are recorded only as present or absent.
   - Fails (and so triggers the fallback) only when the probe returns an error: missing EBML header or Segment, a malformed top-level element or `Tracks`/`Attachments` subtree, clusters with no SeekHead before them, or no track found. A malformed SeekHead entry or a truncated tail ends the scan without failing. Inside a `SeekHead`, `Tracks` or `Attachments`, an element that ends past its parent is malformed: its parent's loop would otherwise read the elements after the parent, then read them again, which made overlapping elements quadratic (#181). The parser tracks the stream position in memory and skips inside the `BufReader` buffer with relative seeks, so a skip within the buffer makes no `lseek` call.

2. **Fallback inspector (`scan.rs`)**:
   - Runs `mkvmerge -J` through `SubprocessRunner` and the shared exit-code policy (§4.6) with a 30-second timeout (`PROBE_TIMEOUT`), so exit code 1 (warnings) with valid JSON still probes successfully, and the document's `warnings` array (mkvmerge reports `-J` messages there, even on exit code 0) goes to `tracing::warn!` naming the file. It rejects output whose `container.recognized` is `false`; when the file is rejected (unrecognized or unparsable metadata), a non-empty `errors` array is appended to the error text as ` (mkvmerge: <e1>; <e2>)`; an accepted file's `errors` go to `tracing::warn!` too. `probe_video_mkvmerge_with(runner, path)` takes the runner; `probe_video_mkvmerge(path)` passes `SubprocessRunner`.
   - On Windows every child tool (`mkvmerge`, `mkvextract`, `ffmpeg`) is spawned by `SubprocessRunner` with `CREATE_NO_WINDOW` (`0x08000000`).

3. **Persistent inspection cache (`PersistentInspectCache`)**:
   - Keyed on the canonical file path (Windows `\\?\` prefix stripped) and valid while `FileSignature { size: u64, mtime_ns: u128 }` matches.
   - State is guarded by a `parking_lot::Mutex`.
   - Stored at `inspect_cache.json` under `$LOCALAPPDATA/mkvanimebatch` when `LOCALAPPDATA` is set, else `$HOME/.cache/mkvanimebatch`, else `./.cache/mkvanimebatch`. Writes go to a `NamedTempFile` that is persisted over the cache file. `save()` writes immediately; `save_shared()` skips the write if the previous one was under 500 ms ago.
   - Loaded with one `fs::read` and `serde_json::from_slice` when an enabled instance is built; never re-read after that.
   - **Lifetime**: the desktop app keeps one instance per app session (`InspectCacheState` in `mkv-desktop-core`'s `control.rs`, a `tokio::sync::OnceCell`). The first Inspect or Run that wants a cache loads it on the blocking pool, and every later Inspect and Run shares it (`launch` sets it as `PipelineConfig.cache`), so the file is read once per session. A `noCache` request never loads it. The CLI builds one only for `--plan` without `--no-cache`; a batch run's pipeline builds its own unless `no_cache` is set. The path memo (canonical key per spelling) lives as long as the instance; a retargeted symlink can leave a stale memo entry. The size/mtime check turns it into a re-probe, unless the new target's file has the same size and mtime as the old one, in which case the old target's metadata is served.
   - **External writers**: an instance does not see entries written by another process after it loaded (the CLI, a second app instance), and its next save overwrites them. The cost is a re-probe.
   - **Pruning**: after a completed preflight inspection, `generate_inspection_manifest` drops the entries keyed under the canonical input directory whose file the scan did not discover (`prune_undiscovered`), then saves. Entries outside the input directory are untouched. A cancelled inspection prunes nothing, and the pipeline never prunes: its file list is filtered by `selected_items`. Output and font directories are never discovered, so inspecting their parent prunes their entries. Pruning trusts the scan: anything the scan skips (an unreadable directory, the input directory included, an entry it cannot stat, or a non-UTF-8 name) counts as not discovered, so its entries are dropped. Desktop Runs are covered by their forced Inspect; the CLI prunes on `--plan`.
   - **Clearing**: `clear()` empties the instance and deletes the file, and discards a save in flight so it cannot restore the cleared entries. The desktop `clear_cache` clears the session instance when it is loaded; otherwise it deletes the file unparsed and starts the session from an empty instance. It is allowed during a running job; later puts persist. `--clear-cache` deletes the file without parsing it.

4. **Bulk inspection (`inspect.rs`)**:
   - `inspect_videos(files, cache, workers, cancel_token)` is the one place a file set is probed concurrently; preflight inspection (`generate_inspection_manifest`) and remux planning (`run_remux`) both call it (ADR-0013 Amendment 13). `run_remux` adds the unselected videos a leftover chapter claim needs (§4.2 item 5); only the batch videos become items. It spawns one task per file, bounded by a semaphore of `cpu::probe_concurrency(workers)` permits (`workers` is `cpu::default_workers()` for preflight and the Effective Settings' worker count, `max_workers()`, for a run), and each task goes through `get_or_probe_video`, so the cache lookup and store overlap with probing and are aborted with it.
   - It returns one `InspectionResult` per file in input order, so callers have no missing case, or `None` once the token fires, after aborting the outstanding tasks. A probe task that panics becomes `Probe task failed: <reason>` for its own file and is logged once.
   - It calls `save_shared` on every exit, cancelled or not. It never prunes: only the completed preflight scan does (see Pruning above).

---

### 4.2 Asset Resolution & Fansub Heuristics

A release's search directories are the input root and every directory down to the video's directory. External subtitles, XML chapters, and covers are indexed from those directories and, when `--assets-dir` is given, from the assets directory (the subdirectory mirroring the release's position when it exists, else the assets root) and its parent as fallback indices. A chapter file with no episode number is the exception to that search: only one in the video's own Release Directory can be claimed (see item 5 below).

```mermaid
flowchart TD
    Video[Target MKV Video] --> HumanAssign{TrackAssignment\nfor this video?}
    HumanAssign -- Yes & Exists --> UseAssigned[Use Assigned Subtitle\nTrackAssignment.asset_path]
    HumanAssign -- Yes & Missing --> FailFast[Fail-Fast Error\nADR-0008]
    HumanAssign -- No --> LocalSearch{Matching External Subtitle\nin the Video's Directory?}
    LocalSearch -- Yes --> MatchLocal[Match Same-Directory Subtitle\nvia SubIndex Lookup]
    LocalSearch -- No --> EmbeddedSearch{Embedded Subtitle Track\nin Source Video?}

    EmbeddedSearch -- Yes --> MatchEmbedded[Select Best Embedded Track\nselect_best_subtitle_track]
    EmbeddedSearch -- No --> AncestorSearch{Matching External Subtitle\nin an Ancestor Directory?}

    AncestorSearch -- Yes --> MatchAncestor[Match Nearest Ancestor Subtitle\nvia SubIndex Lookup]
    AncestorSearch -- No --> FallbackSearch{Matching Subtitle\nin --assets-dir?}

    FallbackSearch -- Yes --> MatchFallback[Match Fallback Subtitle\nfrom --assets-dir]
    FallbackSearch -- No --> NoSub[No Subtitle Matched\nItem Skipped]
```

1. **Resolution precedence (ADR-0004, ADR-0008)**:
   - **Tier 1 (Manual Assignment)**: the user's `TrackAssignment`. A missing target video or asset fails `BatchRequest::resolve`; an asset that disappears before planning fails the batch (see §8.1).
   - **Tier 2 (Same-Directory External)**: an external subtitle in the video's own directory with the same episode identity.
   - **Tier 3 (Embedded Track)**: the best embedded subtitle track.
   - **Tier 4 (Nearest Ancestor External)**: an external subtitle in the nearest ancestor directory that has a match.
   - **Tier 5 (Assets Fallback)**: an external subtitle from the `--assets-dir` indices, assets directory before its parent.
   - Source tier beats language score: an adjacent English subtitle beats an embedded Indonesian track, and an embedded Indonesian track beats a parent-directory English subtitle. Within a tier, external candidates rank by nearest directory, exact season before unknown season, category score, dialogue keyword, shorter file name, then index order. An external subtitle matches when its episode type and number are equal and the seasons are equal or either is unknown; an equal known season is the closer match.
   - A video with no match is skipped. A video whose name has no episode number is skipped unless it has a manual assignment.

2. **Episode identity parsing (`parse_episode`)**:
   - Recognizes `S01E02`/`S1E2`, `S01P02` parts, season markers (`Season 1`, standalone `S1`, and a lone digit between two words as in `Show 2 Part - 01`, except after the marker words `Ep`, `Episode`, `OVA`, `OAD`, `ONA`, `Special(s)`, `SP` or codec prefixes `AC`, `EAC`, `MPEG`, `MP`, or before `bit`/`bits`, so `Show Ep 5 Title` is episode 05 and `Show.01.AC.3.mkv` and `Show 05 [FLAC 8 bit]` have no season), type qualifiers (`OVA`, `OAD`, `ONA`, `Special`, `SP`), and episode markers (`- 02`, `[02]`, `(02)`, `EP02`, `Episode 2`, `第02話`), with a bare-number fallback that takes the last non-technical bare number at the start, after a space or after a closing bracket or paren (`Show [BD]05` is episode 05, `[Group] Show [BD 05] [AAC 2.0]` and `[Group] Mob Psycho 100 [BD 05]` are episode 05; `[FLAC 5.1]` and `Show [FLAC 5.1]` have no episode). Dash markers require no word character right before `-`, and no letter or digit after the number and its range, `end`/`fin`/`final` and `vN` suffixes (blocking `- 2nd`, `- 08th`, `- 60fps`); a compact dash, glued to the word before it (`Show-01`, `Show- 01`, `Show-12END`, `One Piece-1089`, `Mob Psycho 100-05`) is a marker only when no other marker is found, so `Final Fantasy X-2 - 05` is episode 05. Bracket/paren markers, the compact dash and the fallback reject audio-channel layouts (`1.0`, plus `2`/`4`/`5`/`6`/`7` with `.0` or `.1`), spaced and compact dash markers and the fallback also skip codec numbers split off by a dot, space or hyphen (`H.264`, `H-265`, `MPEG-2`, `MPEG.4`, `AC-3`, `E-AC-3`, `EAC-3`, `MP.3`, `MP.4`), bit depths (`10-bit`), frame rates (`24fps`, `23.976fps`), sample rates (`48 kHz`, `44.1kHz`, `48.0 kHz`), bitrates (`192 kbps`, `1.5 Mbps`, `12.5 Mbps`, `[HEVC 12.5Mbps]`), resolutions (`720 x 480`), aspect ratios (`16:9`, `2.39:1`) and a rejected `第` counter (`Show 05 第 2 期` is episode 05), counting only whole values, the standard fractional rates and fractional bitrates with one nonzero digit, a spaced unit, or inside `[...]`/`(...)`, and fractional aspect ratios, so `Show.01.24fps`, `Show.01.48kHz` and `Show.12.5Mbps` are episode 01, 01 and 12 while `Show 07 [HEVC 12.5Mbps]` is episode 07 and `Show 12.5 Mbps` has none; a spaced or compact dash or a type qualifier's glued number checks its full captured span in the name as written, rejecting a candidate that starts inside a technical token and dropping a fractional tail when a token starts right after `.` (`Show-01 - 10-bit` and `Show - 01.10-bit` are episode 01, `Show - 07 - Special 10-bit`, `Show - 07 - SP10-bit` and `Show - 07 - Special H.264 02` are episode 07, `Show-01.23.976fps` is episode 01, `Show OVA01.23.976fps` is OVA 01, while `Show-12.5` is episode 12.5); a compact dash keeps the character before it as written (`Show H.264-05` is episode 05); and a glued number after any qualifier wins over a marker after an earlier one (`Show (2) Special Edition SP 01` and `Show Special Edition (2) SP 01` are SP 01). A marker after a qualifier keeps the qualifier's left context, so `Show OVA-5.1 - 03` is OVA 03. The CJK `第` marker rejects a season or volume counter right after the number, `期`, `季`, `部`, `巻`/`卷`, or the same counter after a space unless a kanji or kana other than `第` or `の` follows it (blocking `第2期`, `第 2 期`, `第 2 期の…` and `第 2 季第 5 話`, while `第07 季節のはじまり` and `第07 巻き戻し` are episode 07) while accepting `第02話`, `第02话`, `第02集`, a bare `第02` and a dot-separated tag after the number (`第12.5.1080p` is 12.5). `.[±N.Ns]` offset tags are ignored.
   - A type qualifier counts when there is no episode marker, or when an immediate episode number (`OVA 01`, guarded against years, ordinals, units and audio channels) or an episode marker (`OVA - 01`, `OVA[03]`) follows it; when every marker comes before a bare qualifier, it is just a word in the episode title (`Show - 07 - Special Service` is episode 07, `Show - 07 - Special 1080p` is episode 07), while `Show (2) OVA 01` is OVA 01. The bare-number fallback is not a marker (`Show 07 Special Service` is SP 00). An explicit `SxxExx`/`SxxPxx` beats a type qualifier wherever it stands (`S01E07 - Special Service` is an episode).
   - Keeps fractional episode numbers (`01.5`, `02.5`) without truncation (ADR-0004), except that (ADR-0004 amendment 2026-12-02) a bracketed, fallback or qualifier number shaped like an audio-channel layout is not an episode (`Show [4.1]` and `Show 5.1` have none, `Show OVA 2.1` is OVA 00); a spaced dash marker or a leading zero keeps it (`Show - 5.1`, `Show [04.1]` and `Show-05.1` are episode 05.1, 04.1 and 05.1), and a compact dash does not (`Show-5.1` has none).

3. **Subtitle scoring (`score_subtitle_category`)**:
   - Format: only ASS counts as ASS: codec `S_TEXT/ASS` for embedded tracks, the `.ass` extension for external files. Everything else (including SSA and SRT) gets the lower non-ASS score.
   - Language (from the track's `Language`, or for external files detected from the file name):
     - Indonesian (`ind` / `id`) ASS: **12 / 11** | non-ASS: **6 / 5**
     - Undetermined (`und`) ASS: **10** | non-ASS: **4**
     - English (`eng` / `en`) ASS: **9 / 8** | non-ASS: **3 / 2**
     - Other languages ASS: **7** | non-ASS: **1**
   - Dialogue: a track name or file stem containing one of the words `full`, `dialogue`, `dialog`, `main`, `complete`, `indo`, `indonesia`, `indonesian` breaks score ties. Embedded ties then go to the lower track ID.

4. **Audio selection (`select_audio_track`)**:
   - Tracks whose name matches `\b(comment(?:s|ary|aries)?|audio\s+description|ad|extension)\b` (case-insensitive) are excluded, plural forms such as `Comments` and `Commentaries` included. Only when every track matches is the whole set ranked instead.
   - Scores:
     - **10**: Japanese (`ja`/`jpn` prefix), stereo, dialogue name
     - **9**: Japanese, stereo
     - **8**: Japanese, any other channel count
     - **7**: Undetermined (`und`), stereo, dialogue name
     - **6**: Undetermined, stereo
     - **5**: Undetermined, any other channel count
     - **4**: Any other stereo track
     - **3**: Any other track positioned after the video track
     - **1**: Anything else
   - Ties go to the earlier track in the container (`Reverse(track.pos)`).
   - Only a FLAC (`A_FLAC`) selection is transcoded; any other codec is copied.

5. **Chapter & cover conventions (ADR-0004)**:
   - Chapters: any `.xml` file whose first 4 KiB contain `<Chapters` followed by a space or `>` (case-insensitive) is a chapter file. It matches a video when its file stem parses to the same episode, with a compatible season (equal, or either unknown); no `_chapters` suffix is required. Among compatible files the nearest directory wins, then an exact season over an unknown one, then index order; the `--assets-dir` chapter index lists the assets directory before its parent (scan order, not ancestor distance). A chapter file with no episode number is claimed only when it is the only such file in the Release Directory itself and exactly one parsed video of that directory has neither a matching chapter file nor embedded chapters (`claim_leftover_chapters`); otherwise it stays unclaimed. One in an ancestor directory or in `--assets-dir` is never claimed. The candidates are every parsed discovered video of the directory, selected or not. In a Release Directory with exactly one unnumbered chapter file of its own, `run_remux` probes the unselected parsed videos too, in the same `inspect_videos` call as the batch, so a subset run claims exactly as the full run does; those videos get no item events, summary counts, Log Channel lines or outputs, and one whose probe fails counts as a candidate (ADR-0004 amendment 2026-11-05). Claimed and `--assets-dir` chapters apply only to videos without embedded chapters. When the chosen file's directory holds other chapter files that are compatible with the item's season but were not chosen, the item that uses it logs `  Warning: More than one chapter file for this episode in '<dir>': using '<kept>', ignoring '<a>', '<b>'` (after `Processing:` in a run, after its `[DRY-RUN]` line in a dry run), naming them in index order. A file of another known season is never named, and a duplicate in another directory gets no warning.
   - Covers: directory covers are `cover.<ext>` and `folder.<ext>`. Episode covers are `<name>_cover.<ext>` and `<name>.cover.<ext>` where `<name>` parses to the video's episode, plus an adjacent `<video-stem>.<ext>`. A `*_cover` file whose name does not parse to an episode is never a directory cover. The nearest applicable directory wins before cover kind. Within a directory, an episode cover with an exact season (both known and equal) beats one with an unknown season, and a directory cover and every non-episode kind (the bare stem, including a `*_cover` file whose name does not parse) count as open; then ranking is episode `_cover` > `.cover` > adjacent bare stem > directory `cover` > `folder`. The bare-stem form requires the identical parent directory, so a root bare cover never attaches to a nested same-stem video. Because the fallback index ranks by the assets directory's own layout rather than the video's ancestors, a bare-stem cover inside `--assets-dir` only matches a video in that same directory; use `cover.<ext>`/`folder.<ext>` or the `_cover`/`.cover` forms for cross-directory `--assets-dir` covers. Equal-tier candidates break ties by natural file-name order, then full path. Release-tree covers supersede embedded artwork; `--assets-dir` covers apply only when the source has no cover attachment.

---

### 4.3 Transactional Font Registry & Deduplication (`fonts.rs`)

Episodes of a series usually embed the same fonts. In extract mode, `FontRegistry` makes sure each font is written to the fonts directory once.

```mermaid
sequenceDiagram
    participant Worker as Extract Item Task
    participant FR as FontRegistry
    participant Staging as fonts_dir/.font_staging/
    participant Target as fonts_dir

    Worker->>FR: claim(file_name, size)
    alt (name, size) already claimed, promoted, or present in fonts_dir
        FR-->>Worker: None (not extracted)
    else New (name, size)
        FR-->>Worker: FontClaim { staging_path, ... }
        Worker->>Staging: mkvextract writes the attachment
        Worker->>FR: promote(claim)
        FR->>FR: hash_file(staging_path) [BLAKE2b-512]
        alt Staged file missing, not a regular file, empty, or unreadable
            FR->>Staging: Delete staged file, release claim
            FR-->>Worker: Failed(reason)
        else Hash already in claimed_hashes
            FR->>Staging: Delete staged duplicate
            FR-->>Worker: Duplicate
        else Fonts dir not creatable, or promote_file fails
            FR->>Staging: Delete staged file, release claim
            FR-->>Worker: Failed(reason)
        else New content
            FR->>Target: promote_file to a vacant name
            FR-->>Worker: Promoted(final_path)
        end
    end
    Note over Worker,FR: FontClaimsGuard releases every claim not taken out with pop() when it drops
```

1. **Claim**: a claim reserves the sanitized file name and attachment size. Creating a registry seeds the reservations of the regular font files already in the fonts directory, so existing fonts are not extracted again. Seeding reads metadata only (`read_dir` plus a stat) and hashes nothing; it files the existing fonts by size for the hash step.
2. **Stage**: `mkvextract` writes claimed fonts to `.tmp_<token>_<name>` files in `<fonts_dir>/.font_staging/`.
3. **Hash**: `promote` computes a BLAKE2b-512 hash of the staged file. A staged file that is missing, not a regular file, empty, or unreadable releases the claim and `promote` returns `Failed(reason)`. Identical content implies identical size, so `promote` then hashes the existing fonts of the staged file's size that are not hashed yet, without the registry lock held, and adds them to `claimed_hashes`. Each size is hashed once: a concurrent promote of the same size waits for that hashing (ADR-0013 Amendment 9). A hash already in `claimed_hashes` drops the staged file but keeps the `(name, size)` reservation, so later episodes skip that attachment. `FontHashMemo` (`font_hash_memo.json` in the cache directory, or `PipelineConfig::font_hash_memo`; disabled by `no_cache`) caches the hashes of existing and promoted fonts by path and `FileSignature`, so an unchanged existing font is not rehashed on later runs.
4. **Promote**: `promote_file` moves the staged font to `<fonts_dir>/<name>`, or to `<stem>_<hash8><ext>` (plus a counter if needed) when that name is taken.
5. **Release on drop**: `FontClaimsGuard` holds the claims of one extraction. Claims taken out with `pop()` are promoted; any still held when the guard drops (error, cancellation, or panic) are released and their staging files deleted. After the batch each registry removes its staging directory if empty (`cleanup_staging`).
6. **Mode split**: extraction (`extract.rs`) writes new fonts to the fonts directory (`--fonts-dir`, else `fonts` under the resolved output directory). Remux (`remux.rs`) does not extract fonts: it attaches every font file in the release's fonts directory, sorted naturally, and keeps the source's own font attachments only when that directory has none. The remux fonts directory is `--fonts-dir`, else the nearest directory from the video up to the input root whose `fonts` directory (or `font`/`attachments`, ASCII case-insensitive) contains fonts, else the assets directory's, else `<video dir>/fonts`.
7. **Extraction outputs**: each extraction runs one `mkvextract` call into a `.tmp_extract_*` directory, then promotes into the video's directory (or its mirror under `--out-dir`): the best ASS/SSA subtitle as `{stem}_{EpLabel}{ep}_{lang}_track{id}.ass`, chapters as `{stem}_{EpLabel}{ep}_chapters.xml`, and the cover as `{stem}_cover{ext}` (skipped when that file already exists). `{EpLabel}{ep}` is omitted when the file name has no parsable episode. Because every Sidecar is named from the file stem, a batch in which two items share an output directory and a file stem (`Show - 01.mkv` and `Show - 01.MKV`, or `Season 1/` and `season 1/` mirrored under `--out-dir`) is refused before `BatchStart` (`validate_destinations`, §4.5). A font that is not saved (`Failed`: empty or unreadable, fonts directory not creatable, move failed) adds `   -> WARNING: Font '<name>' was not saved: <reason>` to the item's log, and the item still completes; a content `Duplicate` is silent. A failure before `mkvextract` succeeds (creating the destination or staging directory, or `mkvextract` exiting with a code other than 0 or 1, failing to spawn, or timing out) promotes nothing: dropping the `TempDir` and `FontClaimsGuard` releases the item's font claims, and the Log Channel gets only the item error. Once `mkvextract` succeeds, every staged artifact is attempted. A failed chapters, cover, or font promotion is a warning and the item completes. A failed subtitle promotion still promotes the chapters, cover, and fonts and logs them, then ends the item as `ItemOutcome::Error` with the subtitle error (#182).

---

### 4.4 Remux & Transcode Orchestration (`remux.rs`)

1. **Audio transcoding (FLAC to Opus)**:
   - When the selected audio track is `A_FLAC`, `ffmpeg` encodes it to `audio.opus` in the item's scratch directory: `-y -analyzeduration 0 -probesize 1M -v warning -threads <n> -i <video> -map 0:a:<index> -c:a libopus -b:a <bitrate> -vbr on -compression_level <complexity> -application audio <output>` (`-threads` is an input option, so it precedes `-i`).
     - Bitrate: preset or `--bitrate` (default `192k`), capped at libopus's ceiling of 256k per channel of the selected track (`capped_opus_bitrate`), so the Hi-Fi preset's 320k encodes a mono track at 256k and logs a note; an unknown channel count is left uncapped.
     - Complexity: `0-10` (default `5`; `10` in the Hi-Fi preset).
     - Threads: `-threads` caps the FLAC decoder's threads; libopus is single-threaded, so each transcode encodes on about one core whatever the value, and `workers` is the only lever on encode CPU use. Without `--ffmpeg-threads`, the governor default is `(physical_cores / workers).clamp(1, 4)`, which keeps ffmpeg from sizing decoder threads to all cores in every process (ADR-0013).
     - Timeout: 30 minutes (`SUBPROCESS_TIMEOUT`), which also applies to `mkvmerge` and `mkvextract` (§4.6).
2. **Subtitle synchronization**:
   - External subtitle: `--sync 0:<ms>`, where `<ms>` is the assignment's `offset_ms` when it has one (an explicit `0` means unshifted), else the global `default_sub_offset_ms`. A zero offset emits no `--sync`.
   - Embedded subtitle: `--sync <track_id>:<ms>` from the global `default_sub_offset_ms` only.
   - Negative and positive offsets are passed to mkvmerge unchanged.
3. **mkvmerge arguments (`build_mkvmerge_args`)**, writing to a temporary file in the scratch directory:
   - Source file: `--video-tracks <id>`; `--audio-tracks <id> --default-track-flag <id>:yes` when the audio is copied, `--no-audio` when it is transcoded; `--subtitle-tracks <id> --default-track-flag <id>:yes` for an embedded subtitle, else `--no-subtitles`; `--no-chapters` when an external chapter file is used; `--attachments <ids>` keeps the source cover (when no external cover is used) and the source fonts (when the release has none), else `--no-attachments`.
   - Transcoded audio: the Opus file as a second input with `--no-chapters` (ffmpeg copies the source chapters into it) and the source track's `--language` and `--track-name`, plus `--default-track-flag 0:yes`.
   - External subtitle: `--language` (assignment language, else the detected language), `--track-name` (assignment title, else the language label), `--default-track-flag 0:yes`.
   - `--chapters <file>` for an external chapter file.
   - External cover: `--attachment-name cover<ext> --attachment-mime-type <mime> --attach-file <cover>`.
   - Fonts: `--attachment-mime-type <mime> --attach-file <font>` for each font in the fonts directory.
4. **Completion**: exit code 1 (warnings) counts as success, and the warning is logged (§4.6). The output must exist and be non-empty; it is then moved to its final path with `promote_file`. By default the output goes to `Output/<stem>.mkv` beside the source; with `--out-dir` it goes to the mirrored directory under the output root. OVA and special episodes get an `OVA<ep>_` / `SP<ep>_` prefix.

---

### 4.5 Batch Pipeline Concurrency & Execution (`pipeline.rs`)

`BatchPipeline` runs one batch across a whole release tree. Remux mode:

```mermaid
flowchart TD
    Req["BatchRequest"] --> Config["BatchRequest::resolve\nvalidation, preset layering, defaults\n(called by the CLI and the desktop before they build the pipeline)"]
    Config --> Discover["scan_mkv_files (recursive, natural order,\nskips Output and fonts/font/attachments dirs)"]
    Discover --> Select["apply_selected_items\nselection order, unmatched selection fails"]
    Select --> Targets["validate_assignment_targets\neach target matches exactly one video"]
    Targets --> Dests["validate_destinations\nno output inside the input,\nnone onto a source, none shared"]
    Dests --> Start["Emit JobEvent::BatchStart"]
    Start --> Prep["Per release directory:\nReleasePreparer::prepare and ::fonts"]
    Prep --> Probe["inspect_videos: probe all batch videos concurrently,\nplus the unselected parsed ones of a directory with one\nunnumbered chapter file of its own\n(workers * 2).clamp(2, 16) semaphore"]
    Probe --> Claim["Per release directory:\nclaim_leftover_chapters over every\ndiscovered video of the directory"]
    Claim --> Plan["Plan in batch order:\nRemuxPlanner decides one Remux Plan per item,\nrun_remux emits skipped / error / planned outcomes\nand collects the planned jobs"]
    Plan --> Schedule["run_items: tokio JoinSet\nat most `workers` tasks in flight"]

    subgraph ItemTask["Per-item task"]
        direction TB
        StartTimer["Instant::now, emit JobEvent::ItemStart"] --> Transcode["ffmpeg Opus transcode\nwhen audio is A_FLAC"]
        Transcode --> AcquireIO["Acquire I/O permit\nio_semaphore.acquire"]
        AcquireIO --> Mux["mkvmerge remux\nprogress → ItemProgress"]
        Mux --> Promote["promote_file to the final path"]
        Promote --> ReleaseIO["Drop I/O permit"]
        ReleaseIO --> EmitDone["Emit JobEvent::ItemComplete\nwith duration_sec"]
    end

    Schedule --> ItemTask
    ItemTask --> BatchDone["Emit JobEvent::BatchComplete"]
```

A video's identity is an `ItemId` (`item_id.rs`): its path relative to the input directory, `/`-separated, with no `.` segments. Both constructors normalize (`ItemId::of` for a discovered file, `ItemId::parse` for a user-supplied spelling), so there is no un-normalized form to compare by mistake. `BatchItemInfo.id`, `ManifestItem.id`, the `id` of the item `JobEvent`s, `apply_selected_items`, `validate_assignment_targets`, `RemuxPlanner` and `InspectionManifest::select_items` all compare by type, as `ItemId`s. `selected_items` and a `TrackAssignment`'s `target_video` stay the caller's raw `String`, so validation errors can quote what was typed. On the wire an `ItemId` is a plain JSON string, and deserializing one normalizes it. An `ItemId` keeps surrounding whitespace, so two files that differ only by leading whitespace are two items. A run still rejects discovered files that share one `ItemId` (`apply_selected_items` fails with `Discovered MKV files share canonical ID ...`), for a genuine collision such as `Show\S1.mkv` (a literal backslash in the name) beside `Show/S1.mkv` on Unix.

Release Directory preparation is one `ReleasePreparer` per batch (`assets.rs`). `prepare` resolves a directory's fonts directory (the `--fonts-dir` override, else the nearest ancestor whose fonts directory holds fonts, else the one in `--assets-dir`, else `<dir>/fonts`) and builds its `AssetResolver`; `fonts` scans a fonts directory into the attachment arguments. The preparer owns the asset-scan, fonts-directory and font caches and one asset index per directory, so Release Directories that share ancestors do not repeat that file I/O, and every `AssetResolver` that searches a directory (including the `--assets-dir` fallback) shares its one index instead of holding a copy. The caches are transparent: they only skip repeated scans and indexing work, and a result equals a fresh preparer's up to the path spelling of each directory's first scan (`ScanCache`).

Planning decides and the pipeline reports. `RemuxPlanner` (`remux_plan.rs`) takes one discovered video and returns a Remux Plan: `Skip` with a reason, `ProbeFailed` or `Internal` for that item, `Abort` for the whole batch, or `Planned` with the `PlannedJob`, its `TrackSelection`, and the release's shared `FontInfo`. A video whose Release Directory was not prepared is an `Internal` item error, logged as such rather than as a probe failure. Otherwise the planner works in this order:

1. An assigned subtitle that no longer exists aborts the batch. This is the only place that check runs; `AssetResolver::resolve_for` takes the assigned subtitle as given.
2. A video with no parsed episode number and no assignment is skipped.
3. A video whose probe failed is a `ProbeFailed` item error carrying the probe message.
4. `resolve_for` picks the assets; a video with no matching subtitle is skipped with the resolver's reason.
5. Otherwise the job is planned. Its output path is `Output/<stem>.mkv` beside the source, or the mirrored directory under `--out-dir` (`remux_output_file`). A Track Assignment's language, title, and offset apply only when the resolver chose the assigned subtitle, and `select_tracks` fills in the tracks.

Before `BatchStart`, after `selected_items` filtering and before any probe, `validate_destinations` computes every batch item's output path with the same `remux_output_file` and resolves its directory as Batch Request validation resolves `out_dir` (the shared `resolve_spelling`: symlinks followed, absent names appended lexically, a dangling symlink refused, since creating its target, for this item or another, would move where the path leads). It first refuses the batch when a resolved output lies at or inside the resolved input directory unless its path below the input passes through a directory discovery skips as an output directory (`is_output_dir_name`, the `Output` rule of `scan_mkv_files`; only components below the input count, so an input itself named `Output` gets no exemption), naming every offender: `Remux output would land inside the input directory, where it could replace a source or be rediscovered by the next run: '<id>' -> '<path>'`, joined by `; `. This catches an `--out-dir` above the input whose mirrored path re-enters it (input `/a/in`, `--out-dir /a`, `in/x.mkv` -> `/a/in/x.mkv`, which would replace an unselected source), and a symlink inside the output root that leads into the input; the default `<release>/Output/` layout, and an ancestor `--out-dir` whose mirrored paths stay outside the input, pass. It also resolves every discovered source, selected or not, through its file name (`canonicalize`, or `resolve_spelling` for a source gone since discovery), and next refuses the batch when a resolved output is a resolved source, naming every offender: `Remux output would replace a source video: '<id>' -> '<path>'`, joined by `; `. This catches a symlink inside the input that leads out of it, a directory (`in/Show` -> `out/Show`) or a file (`in/x.mkv` -> `out/x.mkv`), which discovery follows and `remux_output_file` mirrors under `--out-dir` onto the real file; a source that cannot be resolved (any error but an absent name, a dangling symlink included) refuses the batch: `Cannot determine whether a remux output would replace the source '<id>': <error>`. It then refuses the batch when two or more resolved outputs coincide, as `Show - 01.mkv` and `Show - 01.MKV` do (discovery reads the extension case-insensitively), naming each group: `Multiple items would write the same remux output: '<id>', '<id>' -> '<path>'`, groups joined by `; `. Paths compare in their Unicode canonical caseless form (`caseless_key`: NFD, full case folding, NFD again), since the output may sit on a file system that folds case or normalizes names (ext4 casefold, APFS, NTFS, exFAT), so `Season 1/` and `season 1/` mirrored under `--out-dir` collide too, as do `σ`/`ς`, `ß`/`ss`, and a precomposed `é` against `e` + U+0301; a false positive is an error the user clears by deselecting an item, a false negative a silent overwrite. The error shows the planned path. Comparing resolved paths catches two output directories aliasing one through symlinks, and an output onto a source reached through one, but a path is not a file identity: bind mounts, hard links and alternate Windows roots (`\\?\`, a `subst` drive) are not detected. A directory that cannot be resolved (any error but an absent name, a dangling symlink in its path included: `'<path>' is a symlink whose target does not exist`) refuses the batch: `Cannot determine whether the remux output of '<id>', '<path>', is outside the input directory: <error>`, or for the input directory itself `Cannot determine whether remux outputs are outside the input directory '<input>': <error>`. It runs for dry runs too, and checks items planning may still skip. Selecting one item of a group runs it. Extract mode runs the same check with only the collision rule, since it writes its Sidecars beside the sources by design: an item's destination is its output directory (`resolve_output_dir`, resolved the same way) joined with its file stem, which names every Sidecar it writes, so two items sharing one would replace each other's subtitle and chapters. Track ids, and whether an item writes a subtitle, chapters or cover at all, are only known after probing, so the stem alone is the key. Distinct stems can still collide through nonstandard track metadata, which the check does not catch: a subtitle language `eng_eng` on `Show.mkv` and `eng` on `Show_eng.mkv`, both track 2, both write `Show_eng_eng_track2.ass`. It refuses the batch naming each group, `Multiple items would extract files with the same names: '<id>', '<id>' -> '<dir>/<stem>'`, groups joined by `; `, and an output directory that cannot be resolved with `Cannot determine the extract destination of '<id>', '<dir>/<stem>': <error>`. A `--plan` in either mode runs the same selection and check through `check_destinations` before it probes anything, so it fails with the same error; it scans the input once and passes that list to `generate_inspection_manifest_for`, so the manifest lists exactly the files it checked.

The planner never sees `dry_run` or the cancellation token. `run_remux` walks the files in batch order, checks the token before each, turns every plan into its events, summary counts, and log lines, and settles an `Abort` through the planning-failure path (§8.1). In a dry run a `Planned` plan ends as a `planned` outcome instead of executing.

Extract mode skips bulk probing and planning up front: each item task probes its own video, outside `inspect.rs`, acquires an I/O permit, and runs one `mkvextract` call plus promotions while holding it. §4.3 item 7 gives the item outcome when a step fails.

1. **Two concurrency limits (ADR-0011)**:
   - **`workers`**: `run_items` keeps at most `workers` item tasks in its `JoinSet`. The default is the physical core count (capped at the available parallelism, ADR-0013 Amendment 8) clamped to 1–16. The desktop's worker inputs start empty and send `workers: null`, so this default applies; they show it as `auto (N)` from the View State's `defaults` (ADR-0013 Amendment 11, ADR-0016 2026-10-16 S3 amendment).
   - **`io_jobs`**: a semaphore bounds the item phases that write heavily to disk: `mkvmerge` plus promotion in remux, the whole `mkvextract` run plus promotions in extract. Transcoding runs before the permit is requested, so it overlaps with other items' muxing. `BatchRequest::resolve` stores the effective limit in `PipelineConfig.io_jobs`: unset becomes 2 and `0` becomes the worker count, so it is never 0 after resolution. The desktop's Disk I/O inputs start empty and send `io_jobs: null`, so this default applies; they show it as `auto (N)` from the View State's `defaults`.
2. **Global work queue (ADR-0011)**:
   - Planned jobs from every release directory form one queue in batch order, so workers do not idle at directory boundaries. Asset resolution stays per directory.
3. **Cooperative cancellation (`CancellationToken`)**:
   - Checked before each Release Directory's asset pass, while probing, before planning each item, and before each task launch. Preflight inspection also checks it before each directory of its subtitle pass. A directory's pass already under way runs to completion. Each item's work future races the token in a `tokio::select!`, so a stop drops the in-flight work at its next await point.
   - Child processes are spawned by `SubprocessRunner` (§4.6) with `kill_on_drop(true)`, and scratch directories are `TempDir`s, so dropping the work kills the tools and removes staged files. After a stop, `run_items` aborts the remaining tasks and settles every in-flight and unstarted item as `cancelled`.
4. **Item duration (ADR-0009)**:
   - The engine takes `Instant::now()` when it starts an item and puts `elapsed().as_secs_f64()` in `JobEvent::ItemComplete { duration_sec: Some(..) }` for every started item, whether it completed, failed, or was cancelled.
5. **Panicking items**: a task that panics settles its item as `error` (`worker panicked: ...`); the rest of the batch continues.

---

### 4.6 Media Tool Invocation (`media_tool.rs`)

Every Media Tool run goes through one port and one policy, so remux, extract, and the fallback probe do not each hand-roll spawning, timeouts, and exit-code handling. This is a single tool invocation, not the runner loop ADR-0002 rejected: that was a `BatchRunner` over the remux and extract pipelines, which stay separate.

1. **Port (`MediaToolRunner`)**: one method takes an `Invocation` (Media Tool, arguments, timeout, optional stdout-line sink) and returns the raw result, a `RawOutcome`: the tool exited (exit code, or none when a signal ended it, with its stdout and stderr bytes), failed to run (the I/O error text), or timed out. It classifies nothing.
2. **Adapter (`SubprocessRunner`)**: the production runner. It spawns the tool with `tokio::process::Command` (`CREATE_NO_WINDOW`, `0x08000000`, on Windows), `kill_on_drop(true)`, stdin closed, and piped stdout and stderr; drains stderr in a task that is aborted on timeout; and streams stdout to the sink split on `\r` and `\n` while collecting its bytes. Dropping the future kills the child, which is how a stop (§4.5) ends a running tool.
3. **Policy (`media_tool::run`)**: applied above the port, per tool family:

   | Exit | MKVToolNix (`mkvmerge`, `mkvextract`) | `ffmpeg` |
   | :--- | :--- | :--- |
   | 0 | success | success |
   | 1 | success with warnings (trimmed stderr and stdout, joined) | failure |
   | 2 or more, or a signal | failure | failure |

4. **Errors and progress**: failures read `Failed to run <tool>: <io error>`, `<tool> timed out after <N> seconds`, and `<tool> failed (exit code N | terminated by signal): <stderr and stdout>`, where a tool that printed nothing gives just `<tool> failed (exit code N | terminated by signal)`. Callers may prefix context, as the transcode does with `Audio transcode: `. `Progress: N%` stdout lines feed the caller's `on_progress`.
5. **Callers**: `execute_remux_job` and `extract_mkv_file` take a `&dyn MediaToolRunner`, which `BatchPipeline` supplies (`SubprocessRunner` unless `with_media_tool_runner` replaces it). Both log a warning as a `LogKind::Warning` line: `  <text>` when it starts with "warning", else `  Warning: <text>`. The fallback probe (`probe_video_mkvmerge`) passes `SubprocessRunner` to `probe_video_mkvmerge_with` and logs the JSON document's `warnings` array with `warn!`, naming the file, since `-J` reports its messages in the document, not on stderr; its `errors` array goes into a rejection's error text, and to `warn!` when the file is accepted. Timeouts are constants passed per invocation: `SUBPROCESS_TIMEOUT` (30 minutes) and `PROBE_TIMEOUT` (30 seconds).
6. **Testing**: `tests/common` holds `ScriptedRunner`, which records each invocation and answers with scripted outcomes, so the policy and the callers run on every platform without a tool on `PATH`. `ScriptedRunner` also binds each step to the tool it answers and records every invocation's timeout, so the tests pin which tool ran with which timeout. `SubprocessRunner` itself is covered by the real-tool tests in `test_real_remux.rs`: the remux cases, a timeout test that expects `TimedOut`, and a kill-on-drop test that aborts the task running it. They run where the tools are installed (Linux CI sets `MKV_REQUIRE_MEDIA_TOOLS=1`), and the check that the killed process is gone reads `/proc`, so it is Linux-only. The Windows leg of the CI matrix installs no Media Tools, so the real-tool tests skip there and `SubprocessRunner` has no coverage on Windows. Unit tests in `media_tool.rs` cover its stdout line splitting. `BatchPipeline::with_media_tool_runner` routes only the remux and extract invocations: the pipeline's fallback probe still spawns `mkvmerge`, so a test that must not spawn seeds the inspection cache. A test that drives the probe itself calls `probe_video_mkvmerge_with` with a `ScriptedRunner`.

---

## 5. Desktop Application Architecture (`desktop-slint`)

The desktop app pairs the toolkit-agnostic Desktop Core (`crates/mkv-desktop-core`, ADR-0016) with a native Slint host (`desktop-slint`, ADR-0017) built on Skia OpenGL with Slint's software renderer as fallback.

```mermaid
flowchart LR
    subgraph SlintUI["Slint UI (desktop-slint/ui)"]
        UIApp["app.slint\nWindow Shell, Layout"]
        UITitle["title-bar.slint\nChrome, Appearance Menu"]
        UIQueue["queue.slint\nVirtualized ListView, Rows"]
        UIInsp["inspector.slint\nLibrary, Episode Inspector"]
        UISet["settings.slint\nSettings Sheet, Presets"]
        UIJobs["jobs.slint\nBottom Bar, Telemetry, Dialogs"]
        UILog["log.slint\nRun Log Drawer"]
    end

    subgraph SlintHost["Slint Host (desktop-slint/src)"]
        Main["main.rs / renderer.rs\nBackendSelector, winit Chrome, Teardown"]
        Pub["publisher.rs\nSlintPublisher, Coalescer"]
        Int["intents.rs\nOrdered Intent Dispatch, rfd Pickers"]
        QMap["queue.rs / inspector.rs\nRow Diffing, Library, Inspector"]
        SMap["settings.rs / jobs.rs\nDraft Guard, Repeater, Dialog Queue"]
        LMap["run_log.rs / telemetry.rs / appearance.rs\nConsole Models, Sparklines, Theme"]
    end

    subgraph DesktopCore["Desktop Core (crates/mkv-desktop-core/src)"]
        Ctrl["control.rs\nEngineLauncher, launch, ScanState, Stop & Shutdown"]
        Actor["actor.rs\nDesktop Core Actor, Intents"]
        Start["actor/start.rs\nRun and Stop"]
        Timers["actor/timers.rs\nTelemetry Cadence, Presentation Heartbeat"]
        Pres["presentation.rs\nPresentation Values, Controls"]
        InspView["inspector.rs\nEpisode Inspector"]
        RunLog["log.rs\nRun Log per mode"]
        Coord["coordinator.rs\nJob Coordinator, Preflight"]
        Queue["queue.rs\nQueue per mode"]
        Draft["draft.rs\nSettings Draft per mode"]
        Insp["inspection.rs\nInspection Coordinator"]
        Job["job.rs\nJobState, Job Supervisor, JobSink"]
        Snap["snapshot.rs\nJob Snapshot"]
        Telem["telemetry.rs\nsysinfo Sampling"]
    end

    subgraph CoreEngine["Media Engine (crates/mkv-core)"]
        CorePipe["pipeline::BatchPipeline"]
        CoreScan["manifest::generate_inspection_manifest"]
    end

    UIApp --> UITitle
    UIApp --> UIQueue
    UIApp --> UIInsp
    UIApp --> UISet
    UIApp --> UIJobs
    UIApp --> UILog
    SlintUI -->|Callbacks| Int
    SlintUI -->|Window & Appearance Callbacks| Main
    Int -->|CoreHandle::dispatch| Actor
    Main -->|Close Teardown| Ctrl
    Ctrl --> Job
    Job --> Snap
    Actor --> Snap
    Actor --> Coord
    Actor --> Start
    Actor --> Timers
    Timers -->|Sampler: EngineSampler| Telem
    Actor --> RunLog
    Actor --> Pres
    Actor --> InspView
    Start --> Coord
    Start -->|Launcher: resolve, launch, stop| Ctrl
    Actor --> Queue
    Actor --> Draft
    Actor --> Insp
    Insp -->|session cache, clear| Ctrl
    Insp -->|spawned task| CoreScan
    Job -->|tokio Handle::spawn| CorePipe

    CorePipe -->|JobEvent mpsc| Job
    CorePipe -->|Log line mpsc| Job
    Job -->|JobSink: ActorSink| Actor
    Actor -->|Publisher| Pub
    Pub -->|invoke_from_event_loop| QMap
    Pub -->|invoke_from_event_loop| SMap
    Pub -->|invoke_from_event_loop| LMap
    QMap --> SlintUI
    SMap --> SlintUI
    LMap --> SlintUI
```

### 5.1 In-Process Engine Bridge (`mkv-desktop-core`, `desktop-slint/src`)

The engine runs inside the desktop process (ADR-0008, ADR-0016, ADR-0017 decision 9). The bridge itself lives in `crates/mkv-desktop-core`, which depends on no UI toolkit (ADR-0016); `desktop-slint` is a thin native host that calls `CoreHandle` directly in-process, implements `Publisher` via `SlintPublisher` (`publisher.rs`), and owns native dialogs (`rfd`), window chrome, renderer selection, and Engine Diagnostics (`diagnostics.rs`). In the core, `job.rs` is the active-job module: `JobState` owns the Job Slot, the supervisor, the two-phase stop of the job, and the gate that refuses starts once shutdown begins; its tasks run on the host's multi-threaded Tokio runtime handle (`tokio::runtime::Handle`). `snapshot.rs` owns the Job Snapshot, a plain value with its reducer. `actor.rs` is the Desktop Core actor: one task, spawned by the host at setup (`Core::spawn`) on the same runtime, that owns each mode's queue (`queue.rs`), scan, Settings Draft (`draft.rs`) and outcome, the Job Coordinator (`coordinator.rs`, item 10; the start of a Run and its Stop are in `actor/start.rs`), the published Job Snapshot and the scans in flight, and reads one inbox, so a job's start, events, log batches and completion arrive in the supervisor's send order and an Intent sees every change sent before it. The inbox is unbounded on purpose (ADR-0016, 2026-10-16 amendment). `inspection.rs` is the Inspection Coordinator (item 7). `control.rs` owns `launch`, the `Launcher` port's engine adapter (`EngineLauncher`, item 10), the session inspect cache, the directory-scan registry, and the teardowns: a Stop's, of a job or of a start and its own inspection, and Close's, of every job and scan. The supervisor reports through a `JobSink` seam (`started`, `event`, `logs`, `done`): in the app it is the actor's `ActorSink` (`CoreHandle::job_sink`), and a test records them, so a job runs headless without a GUI window. The actor applies each event to its published snapshot and publishes the whole `ViewState` (`{seq, job, run, busy, defaults, chips, presets, remux, extract, telemetry}`, `seq` growing by one per publication) through a `Publisher` seam at most once per 66 ms: a change after an idle interval publishes at once, later ones coalesce into the next due publication. Each publication rebuilds only the `ModeView` of a mode whose queue, scan or laid-over Job Snapshot changed, or a Presentation Heartbeat beat of its job (§5.3, item 4), and of remux when the draft's bitrate or assets dir changed, since a row's meta line names them; the other is published as last built. A rebuild presents the elapsed times and the batch clock as of the publication (`presentation.rs`). Every publication copies in both Settings Drafts, so any other keystroke rebuilds no rows, and lays the job controls, the worker chips and each mode's Episode Inspector over the published views, since they follow the draft, the inspected row and who holds the batch. It publishes at once before it answers an Intent, except the draft Intents (`edit_draft`, `step_draft`, `set_preset`) and `view_visible`, which answer at once and are published with the next coalesced publication (ADR-0016, S3 and S4 amendments). It appends each log batch to its mode's Run Log and forwards the batch at once (item 11), and on `done` publishes first, then forwards `done`. `SlintPublisher` maps rows off the UI thread and outside its coalescer lock, taking the lock only to diff them against the models and stage the result, keeps only the newest `seq` while the event loop is busy, and hops onto the event loop via `slint::invoke_from_event_loop` (not `upgrade_in_event_loop`, which drops the hop once the window is gone and would leave it scheduled for good), so the actor thread never touches Slint properties.

1. **In-memory channels**: the engine sends `JobEvent`s and log lines over Tokio mpsc channels. A log line is a `LogLine`: its `LogKind` (`error`, `warning`, `skipped`, `succeeded`, `step`, `cache` or `note`, the plain default), chosen where the line is written and deciding how the line is shown, and its text, which rendering leaves unchanged. Error lines say `ERROR:` in their own text. The supervisor forwards log lines to the sink in batches of up to 25 lines or every 25 ms, and writes its own `error` line when the pipeline task fails (`ERROR: Pipeline failed: …`) or panics (`ERROR: Pipeline panicked: …`).
2. **Job slot & panic isolation**:
   - `JobState` holds the Job Slot, which holds at most one job; `launch` fails while a job is running or stopping, and after shutdown has begun. Only the job's supervisor releases the slot, after `JobSink::done`.
   - A Run's resolve (`Launcher::resolve`) runs the same `resolve_canonical` and returns the request's Effective Settings, or its first validation error, without touching the slot, before the forced scan, while `selected_items` and `assignments` are still unset.
   - `launch` resolves the request (`resolve_canonical`: canonicalize `input_dir`, then `BatchRequest::resolve`), then hands the pipeline future to `JobState::start`, which reserves the slot, reports the start to the sink (`JobSink::started`), begins the supervisor's settlement ledger, and spawns the pipeline and a supervisor task on the `JobState`'s tokio runtime. The supervisor holds back the engine's `BatchComplete` until the pipeline future returns, then settles the items the pipeline left open (below), sends one terminal event to the sink, then `JobSink::done`, and releases the slot. A pipeline error or panic caught at the `JoinHandle` becomes a failed terminal event (with `error` or `panic`) instead of crashing the app. This depends on the release profile unwinding on panic; the root `Cargo.toml` must never set `panic = "abort"`.
   - **Item Settlement ([ADR-0008](./docs/adr/0008-typed-engine-bridge-and-track-assignment-model.md#amendment--2026-10-07-item-settlement))**: before it applies the terminal, the supervisor asks its settlement ledger (`JobSnapshot::settlement_events`) for one `ItemComplete` per item that is still queued or processing, in batch order. Each is applied to the ledger (`JobSnapshot::apply`) and sent to the sink with the `mode` and `job_id` of every other event, so the published snapshot applies the same events. A stop settles them as `cancelled` with the reason `Operation cancelled`; otherwise they are `error`s carrying the terminal's `error`, else its `panic` text, else `Batch failed`, or `Protocol error: missing completion event` when the engine reported success with items open. An item that had started reports a `duration_sec` measured from the monotonic `Instant` recorded on its `ItemStart` (not serialized); one that never started has none. The terminal is then applied and sent as before, and `JobSink::done` keeps its codes; a success terminal that needed settling leaves the ledger `error`, so its code is `1`.
3. **Two-phase stop (ADR-0017 decision 9)** (`JobState::stop` for the job; the `stop` Intent through `EngineLauncher::stop`, and the host's close request / event-loop exit in `main.rs` through `control.rs` for every owned job and scan):
   - **Phase 1 (cooperative)**: cancels the job's `CancellationToken` and waits up to 2 seconds (`STOP_TIMEOUT`) for the supervisor to release the slot.
   - **Phase 2 (abort)**: if the slot is still held, aborts only the pipeline task (`slot.pipeline_abort.abort()`) and waits up to 1 more second. The supervisor survives to publish the cancelled terminal event and `JobSink::done`, then releases the slot.
   - **What a Stop tears down** (`StopTarget`): a launched job's Stop (`Job(job_id)`) stops that job alone, two-phase, and touches no Directory Inspection, so a scan the other mode runs meanwhile goes on. A Stop before the launch (`Start { inspection }`) has no job to stop: it cancels only the start's own preflight inspection, whether registered or still canonicalizing, and waits up to `STOP_TIMEOUT` for that inspection to end; a timeout answers the Stop its error, and the start still ends cancelled. Either way the start's forced scan settles first, so its mode no longer shows "Scanning" when the Stop answers. It never cancels a scan the user began (a `ScanDirectory` Intent).
   - Closing the window (`main.rs` `start_close`) returns `KeepWindowShown`, stops new jobs and scans from starting (`begin_shutdown`), and hands `cleanup_owned_processes` to its own thread. If cleanup fails or panics, starts are allowed again (`cancel_shutdown`) and an OK-only notice dialog is shown (`close-failed`). A Close while a Stop is pending is allowed: both cancel the same token and wait on the same slot, and a second abort is a no-op.
   - The waits are synchronous and never run on the UI thread or a Tokio worker. `EngineLauncher::stop` runs on Tokio's blocking pool; Close runs on its own thread. The window keeps painting and taking input while it waits. Close calls the teardown directly, never through the actor, so a stuck actor cannot block exit (Q32 in ADR-0016's S3 amendment).
4. **`JobSnapshot` projection (ADR-0008, ADR-0009)**:
   - One reducer, `JobSnapshot::apply`, builds two copies of the snapshot from the same events, the settlement `ItemComplete`s included. The supervisor keeps a private one per job, its settlement ledger, from which it settles the job and computes the `JobSink::done` code, so teardown (Stop, Close, exit) never depends on the actor. The Desktop Core actor holds the published one, begun on `JobSink::started` and applied to each event the `ActorSink` forwards; an event of another job is dropped. The ledger applies with `JobSnapshot::apply` (`Instant::now()`), the actor with `apply_at` and its own monotonic clock (Tokio's, so a paused-time test moves it), and the actor records the job's start on its `JobStarted`, which the batch clock and the heartbeat's beats count from. Each copy stamps an item's start time when it applies that item's `ItemStart`, so the published one can trail the ledger's slightly. A `JobSnapshot` holds the status, input directory, Effective Settings, item order, per-item status, progress, reason, error, and Item Duration. The reducer drops an event whose `version` is not 1, and any but a `BatchStart` once the batch has ended; a `BatchStart` replaces the batch but keeps the job's input directory and settings; it applies progress only to a processing item, finite and clamped to 0–100, lets `ItemStart` rename the item's file, and stores only the reason an event carries. An `ItemComplete` without `duration_sec` falls back to the time since the item's monotonic start; one that never started has none. `completed_items` is derived from the items' terminal statuses, not counted. `BatchComplete` writes no item outcome: no item is open by then, and a success terminal that still finds one open (or an error item) leaves the snapshot `error`.
   - The snapshot also holds the job's Effective Settings (`effective_settings`). `JobState::start` sets them once, from the config `launch` resolved, in the `JobStarted` it reports and the ledger it begins; no event changes them.
   - The View State carries the published snapshot as its Job View and lays its items over the rows of its own mode (item 8). The actor clears the snapshot only on an accepted scan, an Inspection Reuse or a reset of the snapshot's own mode, and never while a job is active (from its start until its `done`, or until its sink is dropped without one).
5. **Directory Identity** (the canonical form of a directory):
   - Every Directory Identity crossing the bridge into the Queue Tracker is the **display form** of the canonical path: a Windows verbatim (`\\?\`) prefix is stripped and `\\?\UNC\` is rewritten to `\\` (`job.rs`, `display_canonical_path`).
   - This applies to the identity a `ScanDirectory` Intent resolves the typed path to, the Inspection Manifest's `canonical_dir`, a ModeView's `directory`, the Job Snapshot's `input_dir`, and `JobEvent::BatchStart.input_dir`. The engine still receives and uses the real `PathBuf` for filesystem work; only the projected form is normalized, in the bridge. Resolving and inspecting share one helper (`inspection::canonicalize_directory`), so they cannot disagree.
   - A scan resolves the typed path to its identity before it compares or inspects anything; a path with no identity is inspected as typed, and the inspection fails. Nothing normalizes a path afterwards: the core's queue compares identities byte for byte (`queue::is_same_directory`), and so does a Run's preflight (`coordinator::preflight`, item 10).
   - These must agree because that comparison is byte for byte. A mismatch, for example a raw verbatim `BatchStart.input_dir` against a stripped `canonical_dir`, silently drops Queue Selection and Active Batch ordering on the next same-directory rescan.
6. **Renderer selection and GPU fallback (`renderer.rs`, `main.rs`, ADR-0017)**:
   - The host explicitly selects the `winit` backend and pins the renderer via `slint::BackendSelector` to `skia-opengl` (default) or `software` (Slint's software renderer), ignoring `SLINT_BACKEND` and bypassing Skia's internal surface fallback chain. On Linux, it calls `slint::set_xdg_app_id("mkv-anime-batch")` after platform selection and before window creation.
   - On OpenGL, a first-frame rendering notifier plus a 2 s watchdog timer detect a startup GPU failure (error before the first frame, or no window at the deadline). On failure, the host offers a restart in software mode (`zenity`/`kdialog` on Linux, `rfd::MessageDialog` on Windows); on yes it re-launches itself (under `$APPIMAGE` when running from an AppImage) with `MKV_RENDERER=software`, `MKV_RENDERER_RELAUNCHED=1`, and `MKV_RENDERER_SAVE=1`, and the child persists `software` to `<local config>/com.mkvanimebatch.desktop/renderer` only after its first frame draws.
   - `MKV_RENDERER=software` forces software mode (faked glass, one warning logged); `MKV_RENDERER=opengl` forces OpenGL over a saved choice and removes the saved choice once a frame draws.
7. **Inspection Coordinator (`inspection.rs`)**: a `ScanDirectory` Intent resolves its path to the Directory Identity, then reuses the manifest the mode already holds for it unless `force`, else inspects it. Resolving and inspecting run off the actor in spawned tasks behind the `Inspector` port (`EngineInspector` in the app, a fake in tests), and post their result back to the inbox, so the actor never waits on them. Concurrent scans of the same (identity, `no_cache`) share one in-flight inspection; a forced scan always starts a fresh one, which later scans of that key share. One Directory Inspection runs at a time across both modes, and the one started last wins. The actor numbers each inspection in the order it starts it (the in-flight registry's ID), and its call to `Inspector::inspect`, on the actor, schedules the inspection in `ScanState` under that number (`ScanState::schedule`); the future it returns runs off the actor. An inspection stays pending, with its own cancel token, from then until it ends, so a Stop that names it cancels it and waits on it whether it is still canonicalizing or already running, and its cancellation lasts exactly as long as its work. `Inspection::begin` registers it once its directory is canonicalized. It cancels an older running inspection, so a scan of another directory fails one still inspecting, and refuses an inspection older than the registered one, or one a Stop already cancelled, so an earlier one that registers late never displaces a newer one. A refused inspection fails like a cancelled one. A Stop cancels only its start's own inspection (item 3); Close and exit cancel every inspection, registered or still canonicalizing, and wait until none is registered: one that has not registered yet owns no child process, and `begin` refuses it as cancelled, even when the close is then called off. A scan of a mode refused after its path resolved (a start began meanwhile), or a start's scan whose start ended, also ends a "Scanning" an overtaken scan of that mode left. A scan answers once it settles: `true` when the queue took the inspection or reused its own, `false` when a newer scan of the mode overtook it, it failed (no identity, an inspect error, or a manifest whose `version` is not 2), or an empty path reset the queue. A failed scan keeps the previous rows and inspects the directory again next time.
8. **Queue model (`queue.rs`) and the ModeView**: each mode's `Queue` holds the accepted Inspection Manifest, the Queue Selection and its order (plus the order of vanished IDs, so one that reappears takes its old place), the selected IDs a rescan no longer found, and the Track Assignments. A rescan of the directory shown keeps the surviving selection, order and assignments and appends new IDs unselected; another directory starts over with every item selected. The queue Intents (`set_selected`, `set_all_selected`, `reorder`, and `assign_subtitle` and `clear_track`, which extract refuses; `assign_subtitle` is the Episode Inspector's, below) answer `true` when applied and `false` for a no-op (an unknown ID, or a value already set), and are refused while the batch is busy (item 10) or the mode scans. `intents.rs` dispatches selection, reorder, inspect, and Track Assignment Intents from the Slint UI callbacks. A `ScanDirectory` of either mode is refused while a start is before its launch, and one of the running job's own mode while it runs, so neither a scan nor an empty path can replace the queue the job runs; a scan of the other mode is not. The published ModeView is `{directory, scan: {state: idle | scanning (with directory) | failed}, manifest_rev, rows, vanished_selected_ids, assignments, draft, outcome, title, crumbs, count_text, clock, progress, filters, selected_count, total_count, library, empty, inspector, controls}`, `outcome` being how the mode's last start or job ended (`done`, `cancelled`, `failed`, or `null` before the first and from a Run's begin, item 10), and `empty` the empty list's text (`presentation::empty_list`): `null` unless the mode has no rows and its scan is idle, then `{title, description}`, "No MKV files found" with a directory and "No episodes yet" without.
   - **Rows**: each row is `{id, name, release, in_manifest, selected, status, progress, participant, label, tone, title, meta, meta_error, bucket}` in queue order, with the Job Snapshot's items laid over the rows of its own mode only. A participant the manifest does not list follows the manifest rows, named by its file, with `in_manifest` false; only rows with `in_manifest` make up the Queue Selection. `status` and `progress` are what the status ring draws. The rest are presentation values (`presentation.rs`, ADR-0016 S4c): `label` is the status text (`Queued`, `Processing · 12s` or `42% · 12s`, `Done in 4.2s`, `Skipped`, `Failed`, …), whose elapsed time advances with the Presentation Heartbeat; `tone` is `info`, `ok`, `err` or `mute`; `title` is the hover text, the engine's error, else its reason, else the default label (`Skipped`, `Cancelled`, `Failed`), since the snapshot stores only what the engine sent (ADR-0016 decision 2); `meta` is the line under the name (for remux what a run writes: the audio at the draft's bitrate, the subtitle's source and the font count; for extract the item's subtitles and font count; for a failed row why it failed), with `meta_error` when it reports a failure, each run of whitespace folded to one space so it stays one line (ADR-0016's 2026-12-08 amendment); and `bucket` is the filter chip it counts under (`todo`, `done`, `failed`, or `null` when unselected, which only All shows). The part of a manifest row that depends only on the manifest, the Track Assignments and, for remux, the draft's bitrate and assets dir (the name, the release and the meta line) is cached per manifest item and rebuilt only when one of those changes, so a publication lays only the status over it.
   - **The list and the bottom bar**: `title` and `crumbs` are the list header (the folder's name, or `No folder open`, and its path segments); `count_text` is `Scanning…`, `Scan failed`, `Ready`, `N / M Selected`, or over a batch `S of T · D done` with each other outcome that occurred; `clock` is `Not started`, `Ns elapsed` (from the job's start), `Stopped`, `Finished` or `Finished with errors`; `progress` is `{done, skipped, failed, live}`, the stacked bar's widths in percent of the batch's participants, else of the Queue Selection, which the view formats; `filters` is `{all, todo, done, failed}`, the chips' counts; `selected_count` and `total_count` count the rows; and `library` lists the input folder, then each other Release Directory in queue order, as `{release (null for the folder), label, tooltip, count, group_label}`, `group_label` being the list's group header over that release's rows.
   - **The Episode Inspector**: `{type: "inspect", mode, id}` picks the row it shows (`null` for none, which shows the first row); it is not refused while busy, answers after a publication, `true` when the pick changed and `false` when it is the same or names a row the queue does not hold. A pick a rescan no longer finds is kept: the first row is shown until a rescan brings it back. `inspector` is `null` with no rows, else `{id, number, title, crumbs, error, pill: {tone, label}, video, audio_label, audio, out_crumbs, fonts_head, fonts, ladder: [{key, label, detail, chosen, found, tag}], options: [{value, label}], assignment, language_choice, custom_language}` (`inspector.rs`): `out_crumbs` `null` (the folder is unset) means the view shows its output-folder placeholder, `ladder` is the subtitle precedence ladder (§5.3, item 5), `options` are the subtitle choices with their labels; the view adds its own `Choose a file…` entry, which opens the file picker. `language_choice` is the language select's value, `ind`, `eng`, `jpn` (`PRESET_SUBTITLE_LANGUAGES`) or `custom`, and `custom_language` the custom tag field's text: no assignment gives `ind`, an assigned language outside the presets, or none (a tag not typed yet), gives `custom`. `{type: "assign_subtitle", mode, id, path, language, custom_language, title, offset}` sets item `id`'s Track Assignment to the subtitle `path`, every field a required string, the inspector's values as typed; the core builds it (`inspector::subtitle_assignment`): an empty `language` is `ind` and `custom` takes `custom_language` trimmed (none when empty); `title` trimmed, none when empty; `offset` trimmed, none when empty, else JS's `Math.trunc(Number(raw))`, none when not a safe integer.
   - **The job controls**: `controls` is `{run_label, run_title, run_disabled, owns, stop_label, stop_disabled, selection_locked, status: {class, label}}`, from the Job Coordinator and who holds the batch (§5.3, item 9).
9. **Settings Draft (`draft.rs`)**: each mode's settings form, held as typed and not persisted (ADR-0016, 2026-10-16 S3 amendment). The published `draft` is `{input_dir, out_dir, fonts_dir, workers, io_jobs, dry_run, no_cache, invalid}`, every field a string but the two booleans and `invalid`, and for remux also `assets_dir`, `preset`, `bitrate`, `complexity`, `sub_offset` (seconds) and `ffmpeg_threads`; extract's draft has none of those keys. It starts empty and unchecked, with the remux encode on the `balanced` profile (`192k`, complexity `5`) and a `0` offset. `{type: "edit_draft", mode, changes}` sets any of the fields in `changes` (each optional; `preset` and an unknown key are rejected) and answers whether one changed; a `complexity` is stored clamped: read as JS `parseInt` reads it (leading whitespace, a sign, the leading digits) and clamped to `COMPLEXITY_RANGE`, no digits giving the range minimum, so it is always a whole number in range; a changed `bitrate` or `complexity` sets `preset` to `custom`, and a key the mode does not have is refused. `{type: "set_preset", mode, preset}` applies a catalog profile's bitrate and complexity, or for `custom` only the label, under the profile's canonical id (`lookup_preset`, so an alias or another case is accepted as a request accepts it), and is refused for an unknown id or on extract. `{type: "step_draft", mode, field, direction}` is a stepper click (`field` one of `sub_offset`, `workers`, `io_jobs`, `ffmpeg_threads`; `direction` `up` or `down`), applied as an `edit_draft` of that field (`SettingsDraft::step`): the field's number, else for the workers and Disk I/O the published default its `auto (N)` hint names, else 0, plus or minus one (half a second for the sub-offset), clamped to `WORKERS_RANGE`, `IO_JOBS_RANGE` or `FFMPEG_THREADS_RANGE` (the sub-offset is unbounded) and rounded to 10 significant digits, which drops float noise (`-1.066` steps up to `-0.566`, not `-0.5660000000000001`); a field the mode lacks is refused as `edit_draft` refuses it. A busy batch refuses all three (item 10); the host then writes the published value back into the field. All three answer before their change is published, which the 66 ms cap coalesces, so a burst of keystrokes publishes about 15 View States a second, not one each. Nothing is parsed until a Run builds its request from the draft (`SettingsDraft::request`), in this order: `input_dir` (trimmed; empty is `Input directory is required.`), `sub_offset` (seconds through `mkv_core::request::seconds_to_ms`, empty is none; a bad value is `Invalid sub-offset value '{raw}': must be a number of seconds within range.`), then `complexity` (a whole number in range already through `edit_draft`, so its error is reached only by a direct write to the field), `workers`, `io_jobs` and `ffmpeg_threads` as whole numbers (empty is none, `0` is kept; a bad value is `Invalid {label} value '{raw}': must be a whole number.`, with the labels `encoder complexity`, `workers`, `Disk I/O` and `FFmpeg threads`); `{raw}` is the trimmed value. Every other text is trimmed and empty is none. The remux preset comes from the draft; an extract request sends none. A draft that builds no request sets `invalid` to the field's wire name, answers the Run with the text and changes no phase or outcome; the next edit of that field (or `set_preset`, for `complexity`) or the next Run clears it. The host marks that field and opens the settings sheet on it.
10. **Job Coordinator and preflight (`coordinator.rs`, `actor.rs`, `actor/start.rs`, ADR-0016 S3)**: the one job the app runs at a time, across both modes. `JobCoordinator` holds the phase (`idle`, `starting`, `running`, `stopping`) and the owning mode, moved only by named transitions (`begin`, `launched`, `request_stop`, `stop_failed`, and `finish`, idempotent); the published `run` is `{phase, mode, settings}`, `settings` being the start's Effective Settings from its resolve until the start or the job ends. The batch is **busy** while the phase is not idle or a job is active: that locks both queues (`A batch is running; the queue is locked until it ends.`) and both drafts (`A batch is running; the settings are locked until it ends.`).
    - `{type: "run", mode}` is refused while busy (`A job is already running or stopping. Wait for it to finish.`) or while the mode scans (`The folder is being scanned; a batch can start once the scan ends.`). It builds the request (item 9), `begin`s, resets the mode's outcome, and captures the queue's directory, ordered selected IDs, vanished selected IDs and Track Assignments. The `Launcher` port's `resolve` runs off the actor; its Effective Settings are published at once as `run.settings`, then the actor runs a forced scan of the request's `input_dir` itself, which no scan refusal applies to and which shows as the mode's `scanning`. Every user scan, in both modes, is refused while a start is before its launch (`A batch is starting; no folder can be scanned until it has started.`).
    - The scan settled, the pure `preflight` checks the capture against the queue: the same directory is the captured one equal byte for byte to the scanned one; the selection is the captured one then, else the scanned queue's. An empty one is `No episodes selected in queue.`. In the same directory, the missing IDs are the captured selection the scan did not find, then the queue's vanished IDs, then the captured vanished ones, deduplicated: `Queue selection changed during inspection; previously missing selected episodes reappeared: {ids}. Review the queue and press Run again; job was not started.` when a captured vanished ID was found again, else `Selected episodes disappeared from the input directory: {ids}. Change the queue selection to continue; job was not started.`. A failed scan is `Input inspection failed; job was not started.`. Remux sends the assignments (captured in the same directory, else the queue's) of found and selected items only, or none. `Launcher::launch` then runs off the actor; the `JobStarted` it causes records the job ID, and its return moves the phase to `running` and answers the Run `true`. A resolve or launch error answers it verbatim. Every start failure sets the outcome `failed`.
    - `{type: "stop", mode}` answers once the teardown is over: `true` when the job stopped or the start was cancelled, `false` when the mode owns nothing, the teardown's error when it failed, which puts the phase back to `running` unless the job's `Done` already came. A Stop while resolving or scanning calls `Launcher::stop(StopTarget::Start { inspection })`, `inspection` being `None` until the actor has scheduled the forced scan's inspection; it tears down only that inspection (item 3, "What a Stop tears down"), then ends the start as `cancelled` (its Run answers `false`); while launching it waits for the launch, then stops the job (or the start ends `failed` if the launch failed); while running it stops the job. A second Stop waits on the same teardown. The supervisor sends `done` before its Job Slot guard releases the slot, so the job's `Done` is in the inbox before the teardown's result: `CoreHandle::state` after Stop's answer shows the job ended.
    - The job's `Done` sets the outcome from its code (`0` `done`, `-1` `cancelled`, else `failed`) and finishes the coordinator; a `Done` that comes before the launch returned answers the Run itself, and the late return is dropped. A sink closed without a `Done` ends the job `failed`. Every message of a start carries its attempt number, so one of an ended start is dropped.
    - `EngineLauncher { job, scan, cache }` runs `resolve_canonical`, `launch` and `stop_job_inner` on the blocking pool, so the synchronous canonicalize and the teardown waits leave the actor's thread. `begin_shutdown` closes the start gate, so a Run still in preflight fails at its launch (`Application is closing; no new job can start.`).

11. **Run Log (`log.rs`, `actor.rs`, `actor/start.rs`, ADR-0016 S4)**: each mode keeps its own log in the core, the newest 2000 lines (`RunLog`).
    - `ActorSink` records the job's mode at `started`, so every batch of the job, the supervisor's own `ERROR: Pipeline …` lines included, goes to that mode's Run Log, in inbox order.
    - Each push or clear returns a `LogBatch` delivered to `SlintPublisher::logs`: `first` is the absolute index of its first line, `keep_from` that of the oldest line still kept (the host drops every line below it), `errors` how many kept lines are `error` lines (the Log badge), and `display` the line with its paths Finder-style (`›`, no leading `/`), left out when it is the text unchanged. The display is a heuristic over the whole line, so a non-path with a slash, such as `S_TEXT/ASS`, also shows a chevron.
    - A clear bumps `generation`, restarts the indices at 0 and sends an empty batch, which tells the host to clear its console. A Run clears its mode's log when its request resolves, before `run.settings` is published, so a Run refused before that is logged under the earlier lines; the other mode's log is untouched.
    - The core writes these lines itself, into the Intent's mode: `ERROR: ` and the error for every Run answered with an error (a refusal, a draft that built no request, a failed start); for every scan that enters `failed`, one line per mode it fails in: for a cancelled scan, `ERROR: Scan cancelled because another scan started.` when a newer Directory Inspection cancelled or refused it as it registered (`Inspection::begin` marks it), else `ERROR: Scan cancelled.` (a Stop or a Close); for a manifest of another version, `ERROR: Scan failed: unsupported inspection manifest version {v} (expected 2).`; otherwise `ERROR: Scan failed: ` and the error (published before the `failed` View State and before the scan answers, including a Run's forced scan before its `Input inspection failed; job was not started.` line; a scan overtaken by a newer scan of its own mode, a Stop-cancelled preflight scan, and a refused scan write none); `Stop requested; waiting for shutdown.` (`note`) for a Stop while the mode owns the batch and the phase is `running` (a Stop during the launch step writes none); `ERROR: ` and the error once per failed teardown; and for `{type: "clear_cache", mode}`, which clears the session inspect cache off the actor through the `Inspector` port, `Persistent inspection cache cleared.` (`cache`) or `ERROR: ` and its error.
    - `CoreHandle::log(mode)` returns the mode's whole `LogView` (`{mode, generation, first, errors, lines}`), loaded once at boot.

---

### 5.1.1 Engine Diagnostics (`desktop-slint/src/diagnostics.rs`)

The desktop installs its own `tracing` subscriber at startup in `main.rs`, plus a panic hook that writes panics to the log file (ADR-0017 decision 9). It has two layers behind one `EnvFilter` (`RUST_LOG`, default `warn`): `mkv-anime-batch.log` under `dirs::data_local_dir()/com.mkvanimebatch.desktop/logs` (`$XDG_DATA_HOME` on Linux, `%LOCALAPPDATA%` on Windows; append mode, UTC timestamp, level and module, no ANSI; emptied at startup when over 1 MB, with no rotation), and stderr in the CLI's short format. If the directory or file cannot be created or opened, it logs a warning and uses stderr only; startup never fails. A packaged Windows build has no console (`windows_subsystem = "windows"` in release builds), so there the log file is the only output and the Windows host shows one in-window notice naming the file that could not be opened. `build_dispatch` returns the `Dispatch` without installing it globally so tests scope it with `tracing::dispatcher::with_default`. An outcome that changes what a run produces goes on the Log Channel, never only here.

### 5.2 System Telemetry (`mkv-desktop-core` `telemetry.rs`, `actor/timers.rs`)

The Desktop Core samples the System Telemetry Provider on its own cadence (ADR-0016, S4 amendment) and publishes the result as the View State's `telemetry`; the Slint host renders it (`desktop-slint/src/telemetry.rs`).

1. **Cadence (`actor/timers.rs`)**: a sample every second while the batch is busy (`run.phase` not `idle`, or the Job View active) and every 30 seconds otherwise. An immediate sample is taken when the actor starts, when busy changes, and when the view becomes visible again; a poll that falls due while a sample is in flight is skipped, so samples never overlap. While the view is hidden nothing is polled: the host sends `{type: "view_visible", visible}` from winit events (`Occluded` on X11, zero size on Windows, and 1 s `is_minimized` poll; on Wayland winit reports none of these so the window counts as visible), and the core starts visible. The Intent answers `true` when the value changed and forces no publication. With the window hidden and nothing in flight, no timer of the core runs.
2. **The published value (`TelemetryView`)**: `{cpu, ram, disk, samples: {cpu, ram, disk}}`. The texts are `N%` (the CPU percentage rounded half up), the RAM used in GB with two decimals, and the write rate in MB/s with one decimal, or `Idle` when it is zero. Each series keeps its newest 40 samples for the sparklines, oldest first (the CPU and RAM percentages, the write rate). A sample marks the state dirty and goes out with the next coalesced publication; a failed sample keeps the last values, and the next poll retries. `desktop-slint/src/telemetry.rs` builds the sparkline SVG `Path` commands in the 64×20 box, with the disk line scaled to at least 50 MB/s.
3. **Per-poll sampling** (`sysinfo::System`): overall CPU percentage, RAM used/total, and `io_mb_s`, the bytes written since the previous poll by the app process and its direct child `mkvmerge`, `mkvextract`, and `ffmpeg` processes (`is_engine_process`), divided by the time between polls.
4. **One refresh per poll**: every poll refreshes all processes, requesting only disk usage (name and parent are always populated), and removes dead ones. An exited child therefore leaves the map once reaped instead of having its last write delta counted on every later poll. With no job running there are no children, so only the app's own writes are counted.
5. **Off the actor**: the actor samples through its `Sampler` port (`Ports { inspector, launcher, sampler }` in `Core::spawn`); `EngineSampler` runs `TelemetryState::sample` on Tokio's blocking pool. The `System` is built with CPU and memory only; the process map fills on the first poll.
6. **The Presentation Heartbeat (`actor/timers.rs`)**: the same module runs the core's other timer, a beat on each whole second of the job's clock while the batch clock runs and the view is visible. Hiding the view pauses it and showing it again refreshes the labels at once; a beat only marks the job's mode changed (§5.3, item 4).

---

### 5.3 Presentation & Native Slint UI (`desktop-slint/src/`, `desktop-slint/ui/`)

The UI is declarative Slint markup (edition 1.19, compiled in the generated-only `mkv-anime-batch-ui` crate, ADR-0017) driven by thin Rust host modules (`desktop-slint/src/`). The Desktop Core owns every queue, scan, Settings Draft, Job Coordinator, Run Log, Episode Inspector, presentation value, and telemetry cadence (ADR-0016). The Slint host keeps only toolkit geometry and view-local state: the status ring's arc and spin, sparkline `Path` commands, per-mode filter chip, pending inspect highlight, modal sheet/dialog/drawer open state, scroll position, focus restoration, and appearance (theme + reduced effects).

1. **View State & Intents (`publisher.rs`, `intents.rs`)**:
   - `SlintPublisher` receives whole `ViewState` snapshots on the actor's task, maps rows off the UI thread and outside its coalescer lock (taking it only to diff and stage them), keeps only the newest `seq` when the event loop is busy, and hops onto the event loop once to apply properties and patch `VecModel`s in place.
   - `intents::Intents` calls `CoreHandle::dispatch` directly in-process in call order, holding subsequent Intents only while a `ClearCache` is unanswered. Native folder and subtitle file pickers run via `rfd` (XDG portal on Linux) on the runtime's blocking pool and deliver picked paths back as Intents.
   - `settings.rs` guards per-key pending `EditDraft` / `StepDraft` Intents so publications never overwrite focused or in-flight fields, restores refused edits or clamped complexity values, and drives hold-to-repeat steppers (400 ms delay, 80 ms repeat).
2. **Layout, Virtualized Rows & Liquid Glass (`queue.rs`, `ui/theme.slint`, `ui/queue.slint`)**:
   - Library + Inspector layout: frameless custom title bar (`no-frame`, `WindowMoveArea`, `resize-border-width`, traffic lights, theme toggle, Appearance menu), sidebar (Remux/Extract tabs with status pills and gears, Library tree, remux Preset menu), virtualized `ListView` of episode rows with sticky release group headers, Episode Inspector pane, bottom bar (Run/Stop, count, clock, progress stack, worker/I/O chips, telemetry sparklines, Log toggle), and floating Log drawer, Settings sheet, and confirmation/notice dialogs.
   - `queue::diff_rows` resets a mode's `VecModel<QueueRow>` only when its Directory Identity, row count, or ordered episode ids change; same-directory rescans (including a Run's forced scan) patch changed rows in place (ADR-0017, 2026-11-30 amendment).
   - On Skia OpenGL (unless Reduce transparency is on), `GlassPane` draws real `backdrop-blur` at σ10 (`Theme.glass-blur: 10px`, `Appearance::glass`, ADR-0017 2026-12-07 amendment) with a cached static chrome layer and cached wallpaper/row layers; on the software renderer and under Reduce transparency, panes draw the faked/solid fills.
   - Run Log consoles (`run_log.rs`, `ui/log.slint`) keep one virtualized `ListView` per mode, trim by `keep_from`, follow new lines within 32 px of the bottom, and copy raw log text to the clipboard via `arboard` (with `wayland-data-control` on Linux).
3. **Card progress (ADR-0009)**:
   - **Indeterminate**: a spinning ring from `ItemStart` until the item reports numeric progress (probing, transcoding), paused under Reduce motion.
   - **Determinate**: the ring fills from `ItemProgress.progress`, parsed from `mkvmerge`/`mkvextract` `Progress: N%` output.
   - **Terminal state**: `ItemComplete` replaces the ring with the outcome: green tick for completed, red cross for error, muted for skipped, cancelled, and planned.
4. **Presentation Heartbeat (ADR-0009, ADR-0016 S4c)**: the Desktop Core's (`actor/timers.rs`). Beats on whole seconds of the job's monotonic clock while the batch clock runs and the window is visible, marking the job's mode changed so processing row labels and the batch clock refresh within the 66 ms cap.
5. **Subtitle assignment in the inspector (`inspector.rs`, ADR-0011, ADR-0012)**:
   - Displays the core's precedence ladder (manual > same folder > embedded > parent folder > assets dir), candidate choices plus "Choose a file…" (`rfd`), language selector (`ind`, `eng`, `jpn`, or custom 3-char tag), title, and millisecond offset, dispatching `AssignSubtitle` or `ClearTrack`.
6. **Worker inputs, chips & presets (`settings.rs`)**: renders the core's `chips` (`auto (N)` placeholders and active-batch overrides) and `presets` catalog without duplicating engine rules.
7. **Appearance (`appearance.rs`, `ui/title-bar.slint`)**: persists theme (`system`/`light`/`dark`) and reduced effects (`reduce-transparency`, `reduce-motion`) in `<config dir>/com.mkvanimebatch.desktop/appearance`. Follows the OS color scheme live when set to `system`, seeds unset effects once from OS preferences (Windows registry / `SPI_GETCLIENTAREAANIMATION`, Linux XDG Settings portal via `zbus`), and toggles theme via the title-bar button, Appearance menu, or Ctrl+T / Cmd+T.
8. **Job controls & accessibility (`jobs.rs`, `ui/focus.slint`)**: renders published `controls` with a local `run-pending` lock until `Run` answers; opens the settings sheet on a flagged `draft.invalid` field after a validation refusal; exposes AccessKit roles, labels, descriptions, modal inertness, and keyboard navigation (the `FocusRing` outline, shown on keyboard focus (`Focus.keyboard`) and on any focused text field, Tab/Shift+Tab across virtualized rows).

---

## 6. CLI Adapter (`crates/mkv-cli`)

`mkv-cli` runs the same engine from a terminal.

1. **Executable-name mode default**:
   - When the executable is named `mkv-extract` (case-insensitive, optional `.exe`), the default mode is `PipelineMode::Extract`; otherwise `PipelineMode::Remux`. `--extract` / `--remux` override it (the last one wins). Cargo builds only `mkv-cli`; the `mkv-extract` name comes from renaming or linking the binary.
2. **Execution modes**:
   - **Run**: executes the batch, then prints the summary log lines (each line's text) and a totals line (`Finished. Processed N file(s) ...`).
   - **Preflight planning (`--plan`)**: prints the pretty-printed `InspectionManifest` JSON and exits without writing media. It scans the input once. It first refuses, before any probe, a selection the run would refuse for its destinations (`check_destinations`, §4.5): in remux mode a destination inside the input, onto a source, or shared by two items, in extract mode two items whose Sidecars would share names (the same file stem in one output directory). It exits 1 with the run's error (`Error: Multiple items would write the same remux output: …`, `Error: Multiple items would extract files with the same names: …`); the manifest schema is unchanged.
   - **NDJSON stream (`--events`)**: prints each `JobEvent` as `@event: <json>` on stdout and suppresses the summary output.
   - **`--clear-cache`**: deletes the inspection cache file, without parsing it, and exits.
3. **Arguments**:
   - `args.rs` maps flags to `BatchRequest`: `--input-dir`, `--out-dir`, `--fonts-dir`, `--assets-dir`, `--preset`, `--bitrate`, `--complexity`, `--sub-offset` (seconds, converted to `default_sub_offset_ms`), `--workers` (default: physical cores, capped at the available parallelism, clamped 1–16), `--io-jobs`, `--ffmpeg-threads` (FLAC decoder thread cap; `auto` = governor default), `--assignments`, `--selected-item`, `--selected-items`, `--dry-run`, `--no-cache`, plus `--plan`, `--events`, `--clear-cache`, `--extract` / `--remux`, `-h`/`--help`. Any other argument fails with `Unknown argument: <arg>`.
   - `--assignments <FILE>` is read with `parse_assignments_json`: a `TrackAssignment` array, `{"assignments": [...] | {video: asset}}`, or a flat `{video: asset}` map (maps become subtitle assignments).
   - Selection: `--selected-item <PATH>` (repeatable, literal, commas kept) and `--selected-items <LIST>` (repeatable, comma-separated, whitespace trimmed, empty segments dropped); both require `--input-dir`. Paths are normalized relative to `input_dir`, with a working-directory fallback, and anything resolving outside `input_dir` is rejected. Each is normalized with `ItemId::parse`. In `--plan` mode a selection naming no discovered MKV fails with `Selected items not found …` through `check_destinations`, before any probe; `InspectionManifest::select_items` then keeps the selected items in selection order.
   - Validation: numeric syntax is checked while parsing, as is `--sub-offset`, whose seconds must be finite and round (half away from zero) to whole milliseconds that fit `i64` (`mkv_core::request::seconds_to_ms`). `main.rs` then calls `BatchRequest::resolve()` once, before anything runs, `--plan` included, and a run keeps the resolved `PipelineConfig`. `resolve` checks `--preset`, `--bitrate` (positive integer with an optional `k`/`K` or `M` suffix; lowercase `m` is rejected because ffmpeg reads it as milli), the ranges (`workers` 1–64, `io_jobs` 0–64, `ffmpeg_threads` 1–32, `complexity` 0–10) and the paths. The `--help` ranges and the `--io-jobs` default are built from the same constants.
4. **Engine Diagnostics**: `main.rs` installs a `tracing` subscriber before anything runs. It writes to stderr, so stdout stays reserved for the `--plan` JSON, the `--events` NDJSON and the summary. `RUST_LOG` sets the filter (default `warn`). A line is the level and the message, with no timestamp or module path, and is colored only when stderr is a terminal. A failed install (a subscriber already set) is ignored.
5. **Exit codes**: `0` on success; `1` on argument or validation errors, when any item failed, or on a fatal pipeline error; `130` when cancelled by SIGINT (or SIGTERM on Unix).

---

## 7. End-to-End Execution Lifecycles

### 7.1 Preflight Inspection & Manifest Generation

```mermaid
sequenceDiagram
    autonumber
    actor User
    participant UI as Slint Host (intents.rs, publisher.rs)
    participant Cmd as Desktop Core actor
    participant Insp as Inspection Coordinator (spawned task)
    participant Scan as ScanState
    participant Core as manifest::generate_inspection_manifest
    participant EBML as ebml::probe_ebml_native
    participant Cache as PersistentInspectCache

    User->>UI: Selects Release Directory (rfd)
    UI->>Cmd: dispatch(ScanDirectory {mode, path, force, no_cache})
    Cmd->>Insp: Resolve the path to its Directory Identity (off the actor)
    Insp-->>Cmd: Identity (inbox)
    Cmd->>Cmd: Reuse the held manifest unless forced, else publish Scanning and join or start the in-flight inspection of (identity, no_cache)
    Cmd->>Insp: inspect(id, identity, no_cache)
    Insp->>Scan: Lock start_lock, refuse if older or cancelled, else cancel an older scan, register ActiveScan
    Insp->>Cache: Session cache, loaded on first use (none with no_cache)
    Insp->>Core: generate_inspection_manifest(dir, cache, cancel_token).await
    Core->>Core: scan_mkv_files(recursive)
    Core->>Core: List subtitle candidates per release (release dir and ancestors)
    loop Each MKV, concurrently (inspect_videos, bounded semaphore)
        Core->>Cache: get_path (size, mtime_ns)
        opt Cache miss
            Core->>EBML: probe_ebml_native(file)
            alt Native probe OK
                EBML-->>Core: MkvmergeMetadata
            else Native probe failed
                Core->>Core: mkvmerge -J fallback
            end
            Core->>Cache: put_path on success
        end
    end
    Core->>Core: Summarize metadata per item
    Core->>Cache: prune_undiscovered(dir, discovered files), save()
    Core-->>Insp: InspectionManifest { version, subtitle_candidates, items }
    Insp-->>Cmd: Manifest with canonical_dir (inbox)
    Cmd->>Cmd: Each waiting scan still current accepts it (or fails); clear the mode's own Job Snapshot unless a job is active
    Cmd-->>UI: SlintPublisher::state (ViewState), then reply (true / false)
    UI->>UI: queue::diff_rows patches VecModel in place or resets on new directory
```

---

### 7.2 Batch Remux Execution

```mermaid
sequenceDiagram
    autonumber
    actor User
    participant UI as Slint Host (jobs.rs, publisher.rs)
    participant Cmd as Desktop Core actor / Launcher / job supervisor
    participant Proc as JobState / settlement ledger
    participant Pipe as pipeline::BatchPipeline
    participant RX as remux::execute_remux_job
    participant FF as ffmpeg (libopus)
    participant MKV as mkvmerge

    User->>UI: Clicks Run
    UI->>Cmd: dispatch(run {mode})
    Cmd->>Cmd: Build the BatchRequest from the Settings Draft (a bad field: draft.invalid, the reply is the error), begin (starting), capture the Queue Selection
    Cmd->>Cmd: Launcher::resolve on the blocking pool (fail fast: validation, preset layering, defaults)
    Cmd-->>UI: SlintPublisher::logs (the mode's Run Log cleared), then SlintPublisher::state (run.settings: the chips show them)
    Cmd->>Cmd: Forced scan of input_dir (§7.1), then preflight (selected_items, assignments)
    Cmd->>Proc: Launcher::launch: JobState::start reserves the Job Slot, reports JobStarted (with the Effective Settings), begins the settlement ledger
    Cmd->>Pipe: set the session cache on the config, spawn pipeline + supervisor
    Cmd-->>UI: SlintPublisher::state (run.phase running), then the Run reply (true)
    Pipe-->>Cmd: JobEvent::BatchStart
    Cmd-->>UI: SlintPublisher::state (BatchStart: the participant rows; the batch clock runs)
    Note over Cmd,UI: Presentation Heartbeat: each whole second of the job's clock, while the batch clock runs and the view is visible, SlintPublisher::state (the processing rows' labels and the clock)

    Note over Pipe: Prepare release directories, probe (batch plus leftover-claim siblings), claim leftover chapters, plan
    Pipe-->>Cmd: ItemComplete for skipped / failed-probe items
    Cmd-->>UI: SlintPublisher::state (settled rows)

    loop Each planned item (at most `workers` concurrently)
        Pipe-->>Cmd: JobEvent::ItemStart
        Cmd-->>UI: SlintPublisher::state (ItemStart → spinning ring, Processing · 0s)

        alt Selected audio is A_FLAC
            Pipe->>RX: execute_remux_job
            RX->>FF: Spawn ffmpeg (Opus VBR)
            FF-->>RX: audio.opus in .tmp_remux_*/
        end

        RX->>RX: Acquire io_semaphore permit
        RX->>MKV: Spawn mkvmerge (read stdout)
        loop Progress lines
            MKV-->>RX: Progress: N%
            RX-->>Pipe: on_progress callback
            Pipe-->>Cmd: JobEvent::ItemProgress
            Cmd-->>UI: SlintPublisher::state (ItemProgress → determinate ring, coalesced to ≤ ~15 Hz)
        end
        MKV-->>RX: Exit 0 or 1
        RX->>RX: promote_file (rename, or copy across devices)
        RX-->>Pipe: Log lines (permit released on return)

        Pipe-->>Cmd: JobEvent::ItemComplete { duration_sec }
        Cmd-->>UI: SlintPublisher::state (ItemComplete → settled row, Done in 4.2s)
    end

    Pipe-->>Cmd: JobEvent::BatchComplete (held until the pipeline returns)
    opt Items still queued or processing (stop, error, panic)
        Cmd->>Proc: settlement_events(terminal), apply(ItemComplete) per open item
        Cmd-->>UI: SlintPublisher::state (ItemComplete → settled row), before the terminal
    end
    Cmd->>Proc: apply(terminal)
    Cmd-->>UI: SlintPublisher::state (BatchComplete: the final labels and clock, the mode's outcome, run idle; flushed), then SlintPublisher::done {mode, job_id, code}
    Cmd->>Proc: release_slot()
```

---

## 8. Cross-Cutting Concerns

### 8.1 Safety, Reliability & Error Recovery

1. **Atomic file promotion (`promote_file`)**:
   - Outputs are staged in temporary directories created inside the destination: `.tmp_remux_*` and `.tmp_extract_*` (via `tempdir_in`) and `<fonts_dir>/.font_staging/`.
   - Promotion is a filesystem rename (`fs::rename`).
   - A directory entry at the destination (checked via `symlink_metadata`: a directory, or on Windows a junction or directory symlink) is refused with `IsADirectory` before any rename, because Windows `rename` was seen replacing a junction and a cross-device rename would copy the payload first. A Unix symlink to a directory is replaced, not followed.
   - If the rename fails and the destination is an existing non-directory entry (re-checked just before the backup), promotion attempts a backup: the destination is moved to a backup beside it whose extension is replaced by `bak.<token>` — `Path::with_extension` drops the original, so `Ep01.mkv` becomes `Ep01.bak.<token>`. The staged file is then renamed into place and the backup is removed; if that rename fails, the backup is renamed back. Neither directory check guards against another process swapping a directory in afterwards.
   - If the rename crosses devices (a typed `CrossesDevices` kind, `EXDEV`/18 off Windows, `ERROR_NOT_SAME_DEVICE`/17 on Windows), the file is copied to a temporary sibling in the destination directory and then renamed over the target (using the same non-directory backup-and-rollback helper if needed).
   - **That copy is reached only for a device boundary** ([ADR-0013 amendment 2](./docs/adr/0013-asynchronous-probing-and-transcode-governance-performance-overhaul.md#amendment-2--2026-09-28-spawn_blocking-scope)). Any other rename failure (missing source, locked destination, permissions) returns the rename error rather than duplicating a multi-gigabyte payload to fail the same way. `promote_file` is synchronous throughout; promotion is not offloaded to Tokio's blocking pool, which would let a cancelled item detach a still-running copy.
2. **Fail-fast request resolution (`BatchRequest::resolve`)**:
   - `resolve` is the only production path from a `BatchRequest` to a `PipelineConfig`: it validates, then layers explicit values over the Preset Profile (the request's, else `balanced`) and the hardware-derived defaults. It is synchronous, so the desktop host and the CLI reject a bad request before reserving the job slot or starting any task; the first failure wins.
   - The ranges and defaults are named constants in `request.rs` (`WORKERS_RANGE`, `IO_JOBS_RANGE`, `FFMPEG_THREADS_RANGE`, `COMPLEXITY_RANGE`, `DEFAULT_IO_JOBS`, `DEFAULT_PRESET_ID`). Default bitrate and complexity come from the `balanced` Preset Profile, not from `PipelineConfig::default`, which is a fixed fixture for tests.
   - The values a run uses are the Effective Settings (`PipelineConfig::effective_settings`); `EffectiveSettings::defaults()` gives those of a request that sets nothing, through the same code as `resolve`.
   - Checks that the input, fonts, and assets directories exist and that the output path is not a file. In remux mode it also refuses an output directory equal to the input directory or beneath it (`Output directory must be outside the input directory in remux mode: '<out>' is within '<input>'`): the next run would remux previous outputs again, and an output directory equal to the input mirrors each output onto its own source. The rule is deliberately simple: it also refuses a root under a directory discovery skips (`<input>/Output`, a font directory), where earlier outputs were never rediscovered. Containment compares components after resolving both spellings one component at a time, as creating the directory would walk them: after each name the path so far is canonicalized again when it exists (so a symlinked alias of the input is caught, even one reached after a missing `missing/..`), and a `..` pops the last component, which is canonical or not yet created and so no symlink (on Windows the path is first made absolute as Windows does it, `std::path::absolute`, which collapses `..` lexically even after a junction, since that is where Windows writes); `/a/input-out` is not inside `/a/input`, and an ancestor of the input is accepted here (the destination check above refuses one whose mirrored outputs re-enter the input). Resolution fails closed: a current directory that cannot be read or canonicalized, an existing component that fails to canonicalize with anything but `NotFound`, a component that is a dangling symlink (`NotFound` too, but its target is not created yet, so where the path leads is unknown: `'<path>' is a symlink whose target does not exist`), or a Windows `std::path::absolute` failure refuses the request with `Cannot determine whether the output directory '<out>' is outside the input directory '<input>': <error>`. Comparing paths is not file identity: bind mounts, hard links and alternate Windows roots (`\\?\`, a `subst` drive) are not recognized. Extract mode writes no `.mkv`, so it keeps accepting an output directory inside the input; the default layout (`Output/` beside each video) is unaffected.
   - Rejects assignment targets and `selected_items` that are absolute, drive-prefixed, contain `..`, are not `.mkv`, or do not exist; rejects relative asset paths containing `..`, duplicate targets or selections, missing assets, and assignments whose target is not selected.
   - Non-subtitle assignments never reach `resolve`: `TrackAssignment.track_type` is an `AssignmentKind` enum whose only variant is `Subtitle`, so any other value fails deserialization (CLI `--assignments` parsing); the desktop `assign_subtitle` Intent builds only subtitle ones.
   - Checks `workers`, `io_jobs`, `ffmpeg_threads`, `complexity`, bitrate format, and preset.
   - **Two distinct failure points** ([ADR-0008](./docs/adr/0008-typed-engine-bridge-and-track-assignment-model.md#amendment--2026-09-26)). A validation failure raised **before** `BatchStart` (a selection or an assignment target that matches no discovered item, a remux item whose destination lands inside the input, replaces a source, or is shared with another item, or an extract item with the same file stem as another in one output directory, whose Sidecars would share names) settles **no** items and emits **no** `BatchComplete`: the run returns an error, writes no media, and the Engine Bridge supervisor settles the job exactly once as failed with an empty snapshot. There are no items to settle, so the queue stays as it was ([ADR-0008](./docs/adr/0008-typed-engine-bridge-and-track-assignment-model.md#amendment--2026-10-07-item-settlement)). A planning failure raised **after** `BatchStart` (an assignment whose asset disappeared between validation and resolution) settles the affected item and every remaining queued item as `error` with distinct reasons, followed by exactly one failed `BatchComplete`. Both fail closed; only the second produces per-item outcomes.
3. **Panic containment**:
   - A panic inside an item task settles that item as `error` and the batch continues (§4.5). A panic in the pipeline future itself is caught by the desktop supervisor at the `JoinHandle` (§5.1). Both need unwinding panics: the release profile in the root `Cargo.toml` must never set `panic = "abort"`.

### 8.2 Performance Design

| Concern | Mechanism |
| :--- | :--- |
| **Media probing** | Native EBML parser that stops at the first Cluster and spawns no process; `mkvmerge -J` only when it fails. ADR-0013 measured 0.091 ms per warm native probe. |
| **Inspection caching** | Persistent cache keyed on canonical path and validated by size + `mtime_ns`; unchanged files are not probed again. |
| **Font extraction** | `(name, size)` claims skip re-extraction; BLAKE2b-512 hashes drop content duplicates. Seeding hashes nothing: an existing font is hashed only when a staged font of its size is promoted, through `FontHashMemo` when the cache is on (ADR-0013 Amendment 9). |
| **Disk contention** | `io_semaphore` bounds concurrent `mkvmerge`/`mkvextract` phases (`io_jobs`, default 2). |
| **Transcode oversubscription** | Default FLAC decoder threads per job `(physical_cores / workers).clamp(1, 4)`, so a batch does not start `workers × cores` mostly idle decoder threads (encoding is single-threaded; `workers` is the lever on encode CPU); default complexity 5 (ADR-0013 reports ~40% less transcode CPU than 10). |
| **UI responsiveness** | In-process channels; host log batching (25 lines / 25 ms); virtualized Slint `ListView` with off-thread row diffing and in-place patching; Skia GPU layer caching for wallpaper, static pane chrome, and row content; real σ10 backdrop blur on Skia OpenGL; one 1 Hz Presentation Heartbeat in the core instead of per-row timers. |

---

## 9. Architectural Decision Records (ADR) Traceability Matrix

| ADR | Title | Core Architectural Impact | Primary Code Location |
| :---: | :--- | :--- | :--- |
| [**0001**](docs/adr/0001-sidecar-contract-and-structured-planning.md) | Sidecar Contract and Structured Planning | Established the manifest v2 schema and structured lifecycle events. Implemented. The 2026-10-08 amendment pins that `subtitle_candidates` never list a subtitle outside the input directory; the 2026-11-09 amendment has the Desktop Core build the assignment choices, so the ModeView carries no candidates. | `manifest.rs`, `pipeline.rs` |
| [**0002**](docs/adr/0002-unified-asset-resolver-and-batch-runner.md) | Asset Resolver and Runner Architecture | Consolidated asset discovery into `AssetResolver`; separated remux and extract runners. Implemented. | `assets.rs`, `remux.rs`, `extract.rs` |
| [**0003**](docs/adr/0003-transactional-font-extraction.md) | Transactional Font Extraction | Two-phase claim/promote font management with BLAKE2b deduplication. Implemented. | `fonts.rs` |
| [**0004**](docs/adr/0004-resolution-precedence-and-conventions.md) | Resolution Precedence and Conventions | Subtitle precedence ladder (Manual → Same-Directory → Embedded → Ancestor → Fallback), cover ranking rules, fractional episode passthrough. Includes the [2026-09-24 amendment](docs/adr/0004-resolution-precedence-and-conventions.md#amendment--2026-09-24) (embedded-before-ancestor subtitle ordering, cover ranking). | `assets.rs`, `domain.rs` |
| [**0005**](docs/adr/0005-rust-engine-migration-and-workspace-topology.md) | Rust Media Engine Migration | Root workspace topology split into Media Engine and Desktop contexts. Implemented. | `Cargo.toml`, `CONTEXT-MAP.md` |
| [**0006**](docs/adr/0006-hybrid-ebml-probing-and-channel-streaming.md) | Hybrid EBML Probing & Channel Streaming | Native EBML parser with `mkvmerge -J` fallback; Tokio mpsc event channels. Implemented. | `ebml.rs`, `scan.rs`, `pipeline.rs` |
| [**0007**](docs/adr/0007-in-process-engine-bridge.md) | In-Process Engine Bridge | Retired subprocess sidecars; in-process `mkv-core` execution with panic isolation and two-phase stop. Superseded by ADR-0017, which restates its engine-bridge rules in decision 9. | `actor.rs`, `job.rs`, `control.rs` |
| [**0008**](docs/adr/0008-typed-engine-bridge-and-track-assignment-model.md) | Typed Engine Bridge & Track Assignments | Typed `BatchRequest`, fail-fast preflight validation, and `JobSnapshot` projection. Its amendments add fail-closed resolution and the two preflight failure points, remove `keep_fonts`, replace `validate` with `BatchRequest::resolve` and Effective Settings, put the Effective Settings in the Job Snapshot, add `resolve_batch_request` (a Run's resolve in the core since ADR-0016's S3 amendment), take the preset catalog only from the engine (`get_preset_profiles`, the View State's `presets` since ADR-0016's S3 amendment), define [Item Settlement](docs/adr/0008-typed-engine-bridge-and-track-assignment-model.md#amendment--2026-10-07-item-settlement), and drop the job-level `duration_sec` and `PresetProfile.icon`. Implemented. | `request.rs`, `preset.rs`, `job.rs`, `snapshot.rs` |
| [**0009**](docs/adr/0009-streaming-card-progress-and-item-duration-model.md) | Streaming Card Progress & Item Duration | Engine-owned `duration_sec`, indeterminate-to-determinate card progress, 1 Hz presentation heartbeat. The 2026-10-11 amendment draws Card Progress as a status ring on each episode row and has the heartbeat also redraw the batch clock. Implemented; the heartbeat and the duration formatting are the Desktop Core's since ADR-0016 S4c. | `pipeline.rs`, `snapshot.rs`, `actor/timers.rs`, `presentation.rs` |
| [**0010**](docs/adr/0010-mainline-rust-cutover-and-python-decommissioning.md) | Mainline Rust Engine Cutover | Removed the Python codebase; unified 1.0.0 versioning and CI/release status gates. Implemented. | Root `Cargo.toml`, `.github/workflows/ci.yml`, `.github/workflows/release.yml` |
| [**0011**](docs/adr/0011-selected-items-queue-and-concurrency-pipelining.md) | Selected Items Queue & Concurrency Pipelining | Global Tokio JoinSet, I/O semaphore, parallel probing, per-item Track Assignment (the modal became the inspector's subtitle controls in the 2026-10-11 amendment). Implemented. | `pipeline.rs`, `request.rs`, `desktop-slint/src/inspector.rs` |
| [**0012**](docs/adr/0012-track-assignment-override-execution-and-seam-unification.md) | Track Assignment Override Execution and Seam Unification | Full `TrackAssignment` (offset, language, title) applied to mkvmerge arguments; `sub_assignments` flattening removed. Includes the [2026-09-26 amendment](docs/adr/0012-track-assignment-override-execution-and-seam-unification.md#amendment--2026-09-26) (offset overrides rather than adds, explicit zero means unshifted, milliseconds throughout). The [2026-10-05 amendment](docs/adr/0012-track-assignment-override-execution-and-seam-unification.md#amendment--2026-10-05) records the global offset as `default_sub_offset_ms: i64`, with the CLI flag and GUI input kept in seconds and converted at the boundary, and the GUI sending an explicit `0`. Implemented. | `pipeline.rs`, `remux.rs`, `mkv-cli` |
| [**0013**](docs/adr/0013-asynchronous-probing-and-transcode-governance-performance-overhaul.md) | Asynchronous Probing and Transcode Governance Performance Overhaul | Asynchronous mkvmerge fallback probing, transcode thread governor, default complexity 5, font seeding outside the registry lock, and cache serialization without intermediate copies. [Amendments 1–14](docs/adr/0013-asynchronous-probing-and-transcode-governance-performance-overhaul.md#amendment-1--2026-09-28-memo-persistence) persist the font hash memo, limit `promote_file`'s copy fallback to device boundaries, keep the caller's path spelling in scans, run the native probe on the blocking pool, cap physical cores at the available parallelism, hash seeded fonts lazily by size, have the desktop send `workers: null` and read defaults from the engine (`get_default_settings`, the View State's `defaults` since ADR-0016's S3 amendment), inject a scripted Media Tool runner in tests, route bulk probing through `inspect.rs`, and name the Release Preparer. Implemented. | `scan.rs`, `request.rs`, `fonts.rs`, `pipeline.rs`, `domain.rs`, `inspect.rs` |
| [**0014**](docs/adr/0014-cli-selected-items-execution-and-manifest-filtering.md) | CLI Selected Items Execution and Manifest Filtering | `--selected-item` and `--selected-items`, path normalization with working-directory fallback, and `--plan` manifest selection (`InspectionManifest::select_items`). Implemented. | `mkv-cli`, `manifest.rs`, `pipeline.rs` |
| [**0015**](docs/adr/0015-per-package-webkitgtk-dmabuf-renderer-scoping.md) | Per-Package WebKitGTK DMABUF Renderer Scoping | Scoped WebKitGTK's DMABUF workaround to Tauri AppImages. Superseded by ADR-0017 (Tauri/WebKitGTK host, `init_linux_env()`, and `APPIMAGE-RUNTIME.txt` removed). | — (retired) |
| [**0016**](docs/adr/0016-toolkit-agnostic-desktop-core.md) | Toolkit-Agnostic Desktop Core Owns UI State | Moved all desktop UI state and logic except the theme into toolkit-agnostic `crates/mkv-desktop-core`: one actor-owned reducer, coalesced whole-state publication, typed Log Channel. Implemented; amended by ADR-0017 (Slint host calls Desktop Core directly in-process). | `crates/mkv-desktop-core`, `actor.rs`, `coordinator.rs`, `draft.rs`, `queue.rs`, `presentation.rs`, `inspector.rs`, `inspection.rs`, `job.rs`, `snapshot.rs`, `pipeline.rs` |
| [**0017**](docs/adr/0017-slint-native-desktop-host-and-packaging.md) | Slint Native Desktop Host and Packaging | Native Slint desktop host (`desktop-slint`, Skia OpenGL with σ10 real backdrop blur and software fallback) replacing Tauri and WebKitGTK; Slint 1.19.0 crates.io pin; `cargo-deb`, `cargo-generate-rpm`, and `appimagetool` for Linux; standalone exe and portable zip for Windows. Supersedes ADR-0007 (carrying over its engine-bridge rules in decision 9) and ADR-0015; amends ADR-0016. Accepted and switched. | `desktop-slint`, `crates/mkv-desktop-core`, `.github/workflows/release.yml` |
| [**0018**](docs/adr/0018-home-path-publication-checks.md) | Home-Path Publication Checks | Blocks accidental publication of local home identities across diffs, filenames, commit/tag messages, refs, and PR bodies via Git hooks, `jj gate` / `jj gpush`, and `scripts/pr-publish.js`. Implemented. | `scripts/hooks/home-path.sh`, `scripts/jj-gate.sh`, `scripts/pr-publish.js` |

---

## 10. Verification & Quality Gates

Local work and GitHub Actions run the same checks:

```bash
# 1. Rust formatting & lint
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# 2. Rust unit and integration tests (mkv-core, mkv-cli, mkv-desktop-core, mkv-anime-batch)
cargo test --workspace

# 3. Script and workspace invariant node:test suites
node --test scripts/*.test.js
```

CI (`.github/workflows/ci.yml`) runs the Rust checks on Ubuntu 24.04 and Windows (the Ubuntu leg also checks `gpu-allocator`/`wgpu-hal` `windows` crate consistency and the `skia-bindings` `no-compile` pin), the script and invariant tests (`script-tests`), actionlint on the workflows, and `cargo audit`. The `mkv-core` integration suite `test_real_remux` drives real FFmpeg/MKVToolNix binaries. Developer-local `cargo test` runs skip it when the tools are absent; CI and release verification set `MKV_REQUIRE_MEDIA_TOOLS=1` on the Ubuntu runner, which makes a missing `ffmpeg`, `mkvmerge`, or `mkvextract` a hard failure.

Releases (`.github/workflows/release.yml`) build only after two jobs pass. `verify` runs the whole CI workflow (`ci.yml`, called as a reusable workflow, whose Windows jobs run on `windows-2025` like `build-windows`), including the non-skipping real-media regression, the script tests, and `cargo audit`. `release-notes` fails when `docs/release-notes.md` has no usable `## <version>` section (one with notes besides its intro and `### Downloads`; a pre-release tag falls back to its base `## <MAJOR.MINOR.PATCH>` section), when the tag is neither the workspace version in `Cargo.toml` nor, for a plain `MAJOR.MINOR.PATCH` workspace version, a release candidate of it spelt `rc.N` (`v2.0.0-rc.1` on `2.0.0`; rpm reads `rc1` as `rc.1`), when the tag has `+` build metadata (GitHub renames a `+` in uploaded asset names), when the workspace version's own pre-release holds a second `-` (an RPM version holds none beyond the one `~` replaces), or when the tag already exists on `origin` and does not peel to the commit the run builds (`scripts/release-body.sh check`, run again by `publish` just before it publishes). On `workflow_dispatch` the checkout is the selected ref, so a dispatch from `main` cannot overwrite a published release, even before the version is bumped; to republish one, dispatch from the tag itself. A tag that does not exist yet passes, and `publish` creates it at the built commit. `build-windows` builds `mkv-cli` and `mkv-anime-batch.exe` and packages the portable zip with `LICENSE` and the OFL font texts; `build-linux` builds `mkv-cli` and `mkv-anime-batch` plus `.deb` (`cargo-deb`), `.rpm` (`cargo-generate-rpm`), and `.AppImage` (`desktop-slint/packaging/build-appimage.sh`) and verifies each package (`dpkg`/Ubuntu 24.04, `dnf`/`fedora:latest`, and AppImage extraction). Both build jobs upload their files as workflow artifacts. `publish`, the one job that writes the release, waits for both, so a failed build publishes nothing; it publishes every uploaded file once, marked as a pre-release when the version has a `-`, using `scripts/release-body.sh page` to generate the release body with the Slint attribution badge. Runs for the same tag share one concurrency group, whatever ref they start from.
