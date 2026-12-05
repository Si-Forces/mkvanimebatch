# crates/mkv-core/CLAUDE.md

## Engine flow

`BatchRequest` (`request.rs`, resolved to `PipelineConfig` via `BatchRequest::resolve`) → `BatchPipeline` (`pipeline.rs`):

1. **Discovery** (`scan.rs`).
2. **Filtering & destination checks** (before `BatchStart` and probing): selected-items filter, assignment-target validation (remux only), and `validate_destinations` (no colliding remux outputs or extract output dir + file stem; in remux, also no output inside input outside `Output/` and none overwriting a discovered source after following symlinks).
3. **Probing** (`inspect.rs`): native EBML parser (`ebml.rs`) first, falling back to `mkvmerge -J`. Cached in `PersistentInspectCache` by path + size + mtime. Bulk probing uses `inspect_videos` (cancellable, cache-backed fan-out).
4. **Per-directory asset resolution** (`assets.rs`): remux prepares it before probing so unselected videos needed by leftover chapter claims get probed, then claims (`claim_release_chapters`).
5. **Planning**: remux runs `RemuxPlanner` (`remux_plan.rs`) per item; `pipeline.rs` reports each plan.
6. **Execution**: tokio `JoinSet` drawing planned jobs from one global queue (`remux.rs` / `extract.rs`).

## Concurrency, tool boundary & invariants

- **Concurrency**: `workers` caps in-flight items; the `io_jobs` semaphore gates only `mkvmerge`/`mkvextract` and promotion, letting FLAC→Opus transcoding overlap with other items' muxing (ADR-0011).
- **External tools** (`media_tool.rs`): route tool execution through `MediaToolRunner` (`SubprocessRunner` in prod, `ScriptedRunner` in tests). Exit code 1 from MKVToolNix is success with warnings; exit code 1 from `ffmpeg` is a failure.
- **Subtitle precedence**: manual > same-directory external > embedded > nearest-ancestor external > `--assets-dir`; source tier beats language (ADR-0004/0008).
- **Staging & cancellation**: stage outputs in `TempDir`s inside the destination and move with `promote_file`. Child processes use `kill_on_drop(true)` so dropping cleans up on cancel.
- **Font registry** (`fonts.rs`): claim → stage → BLAKE2b dedup → promote/release; `FontClaimsGuard` releases unpromoted claims on drop.

## CLI & benches

- `crates/mkv-cli` is a thin adapter (`args.rs`, `main.rs`); a binary named `mkv-extract` defaults to extract mode. CI's CLI smoke test expects `mkv-cli --plan --no-cache --input-dir <empty-dir>` to print `"version": 2` and `"items": []`.
- Run `cargo test -p mkv-core --bench bench_real_media` only when touching `benches/` (skips cells unless `MKV_BENCH_CORPUS` is set).
