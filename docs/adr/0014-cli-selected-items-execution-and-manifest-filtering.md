# 0014. CLI Selected Items Execution and Manifest Filtering

> **Status**: Accepted (consolidated current state)
> **Date**: 2026-09-22
> **Context**: Media Engine Context & Standalone CLI Adapter
> **Amends**: ADR-0011

## Context

`mkv-cli` previously processed every discovered MKV in `--input-dir` with no way to isolate or order episodes for execution or `--plan` inspection.

## Decision

1. **Dual Selection Flags**:
   - `--selected-item <PATH>` (repeatable, literal — preserves commas in fansub filenames).
   - `--selected-items <LIST>` (repeatable, comma-separated with surrounding whitespace trimmed per entry).
   - Both require `--input-dir` and preserve the caller's execution order.

2. **Path Normalization & `ItemId` Preservation**:
   - Entries may be relative to `--input-dir`, relative to CWD, or absolute; paths resolving outside `--input-dir` fail fast.
   - `ItemId` normalizes backslashes to `/`, drops `.` segments, collapses duplicate separators, and preserves significant filename whitespace.

3. **Unified Manifest Filtering (`--plan`)**:
   - `InspectionManifest::select_items(&self, selected_items: &[String]) -> Result<InspectionManifest, String>` shares `request::resolve_selected_items` with pipeline execution, failing fast on invalid/missing/unmatched items, ordering retained items to match the selection, and pruning `subtitle_candidates` to retained releases.
