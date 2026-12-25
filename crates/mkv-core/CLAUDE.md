# crates/mkv-core/CLAUDE.md

## Ordering & invariants

- **Pre-probe checks** (`pipeline.rs`): selected-items filter, assignment-target validation (remux), and `validate_destinations` run before `BatchStart` and probing (no colliding outputs; remux forbids output inside input outside `Output/` and overwriting a discovered source after following symlinks).
- **Asset/chapter ordering** (`assets.rs`): remux prepares per-directory asset resolution before probing so unselected videos needed by leftover chapter claims get probed before `claim_release_chapters`.
- **Concurrency** (ADR-0011, ADR-0013): `workers` caps in-flight items (`default_workers()` uses `available_parallelism().clamp(1, 16)`); `io_jobs` gates only `mkvmerge`/`mkvextract` and promotion so FLAC→Opus transcoding overlaps with other items' muxing.
- **External tools** (`media_tool.rs`): route external tools through `MediaToolRunner` with `kill_on_drop(true)`; `SubprocessRunner` lowers child priority (`nice` 10 on Linux, or the app's own value if higher; `BELOW_NORMAL_PRIORITY_CLASS` on Windows, best-effort). Exit code 1 from MKVToolNix is success with warnings; exit code 1 from `ffmpeg` is a failure.
- **Subtitle precedence** (ADR-0004, ADR-0008): manual always wins. Automatic ranks adjacent external > embedded > nearest-ancestor external > `--assets-dir` before language. An explicit desktop language match outranks all four automatic tiers.
- **Staging & fonts**: stage outputs in `TempDir`s inside the destination and move with `promote_file`. `FontRegistry` hashes existing fonts lazily by size; `FontClaimsGuard` (`fonts.rs`) releases unpromoted BLAKE2b-deduped claims on drop.

## CLI & regression tests

- `crates/mkv-cli` is a thin adapter; a binary named `mkv-extract` defaults to extract mode. CI's smoke test expects `mkv-cli --plan --no-cache --input-dir <empty-dir>` to print `"version": 2` and `"items": []`.
- Real ffmpeg/MKVToolNix regression (skips without env var if tools are missing): `MKV_REQUIRE_MEDIA_TOOLS=1 cargo test -p mkv-core --test test_real_remux`.
