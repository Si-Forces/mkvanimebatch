# 0013. Asynchronous Probing and Transcode Governance Performance Overhaul

> **Status**: Accepted (consolidated current state)
> **Date**: 2026-09-21
> **Context**: Media Engine Context
> **Amends**: ADR-0006, ADR-0008, ADR-0011

## Context

Profiling `mkv-core` identified four bottlenecks: blocking `mkvmerge -J` fallback probes stalling Tokio workers, default Opus complexity 10 doubling transcode time alongside uncapped FLAC decoder threads, eager BLAKE2b hashing of every existing font under a lock during seeding, and full-string heap allocation when saving the inspect cache.

## Decision

1. **Unified Async Container Probing (`inspect.rs`)**:
   - `probe_video` runs native EBML parsing on `spawn_blocking` and falls back to async `tokio::process::Command` (`mkvmerge -J`) only on error or panic.
   - Preflight manifest generation and remux planning share `inspect::inspect_videos`, bounding concurrent probes to `probe_concurrency(workers) = (workers * 2).clamp(2, 16)`, checking cancellation cooperatively, isolating per-task panics, and persisting the shared cache on exit.

2. **Transcode Governance & Concurrency Defaults (`cpu.rs`, `request.rs`)**:
   - Default Opus complexity is `5` (Balanced preset; ~40% faster than 10 with negligible quality difference).
   - `cpu::default_workers()` uses `std::thread::available_parallelism()` clamped to `1..=16` (falling back to 4).
   - `auto` `ffmpeg_threads = (cores / workers).clamp(1, 4)` caps FLAC decoder threads (`-threads N` before `-i`), preventing `workers × cores` idle decoder threads (`libopus` itself encodes single-threaded per worker, so `workers` controls encode CPU usage).
   - `EffectiveSettings::defaults()` exposes these exact resolved defaults to CLI and desktop.

3. **Lazy Size-Indexed Font Seeding (`fonts.rs`)**:
   - `FontRegistry::seed_existing` records `(name, size, path)` metadata only and indexes existing fonts by byte size.
   - During `promote`, the staged font is hashed with BLAKE2b outside the lock, and seeded fonts of that exact byte size are hashed lazily on first collision (no separate persistent font-hash memo file).

4. **Streaming Cache Persistence & `MediaToolRunner`**:
   - `PersistentInspectCache` streams directly to a `BufWriter` temp file and atomically promotes it.
   - External tools (`mkvmerge`, `mkvextract`, `ffmpeg`) execute through `MediaToolRunner` with `kill_on_drop(true)`, allowing deterministic test doubles without mutating `PATH`.
   - `SubprocessRunner` lowers child tool priority (`nice` 10 on Linux, or the app's own value if higher; `BELOW_NORMAL_PRIORITY_CLASS` on Windows) so concurrent encoders do not starve the desktop UI during a batch.
