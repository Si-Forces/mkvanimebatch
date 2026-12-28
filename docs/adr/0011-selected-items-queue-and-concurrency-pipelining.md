# 0011. Selected Items Execution Queue, Concurrency Pipelining, and Enriched Track Assignment

> **Status**: Accepted (consolidated current state; amended by ADR-0012, ADR-0013, ADR-0014, ADR-0016)
> **Date**: 2026-08-01
> **Context**: Media Engine Context & Desktop Application Bridge
> **Amends**: ADR-0008

## Context

Directory-at-a-time processing starved workers across multi-folder releases (`Season 1/`, `Specials/`), and users needed episode subset selection, custom execution ordering, and full per-episode subtitle overrides.

## Decision

1. **`selected_items` Queue Specification**:
   - `BatchRequest.selected_items: Option<Vec<String>>` restricts and orders execution by canonical `ItemId` (`None` runs all discovered files in natural directory order).
   - Preflight validation fails fast on invalid/traversal paths, missing or non-MKV files, empty lists, duplicates, or assignments targeting unselected items.

2. **Global Pipelined Concurrency**:
   - **Concurrent probing**: `inspect::inspect_videos` bounds bulk probes with `(workers * 2).clamp(2, 16)` using `PersistentInspectCache`.
   - **Unified global queue**: planned jobs across all release directories run in one `tokio::task::JoinSet` bounded by `workers`.
   - **Dual-governor I/O guard**: CPU-bound FLAC→Opus transcoding (`ffmpeg`) runs under the `workers` slot, while disk-heavy `mkvmerge`/`mkvextract` and file promotion acquire `io_semaphore` permits (`io_jobs`), overlapping transcoding with muxing without disk thrash.

3. **Inline 1:1 Track Assignment & Queue Controls**:
   - The desktop queue provides per-row selection checkboxes, bulk Select/Deselect All, and `▲`/`▼` reordering.
   - The Episode Inspector's subtitle section exposes candidate picks, arbitrary subtitle browsing (`rfd`), listed languages or a Custom Language Tag, track titles, and millisecond offsets (`offset_ms`) while maintaining 1:1 subtitle override semantics.
