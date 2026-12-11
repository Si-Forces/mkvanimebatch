# 0012. Track Assignment Override Execution and Seam Unification

> **Status**: Accepted (consolidated current state)
> **Date**: 2026-09-20
> **Context**: Media Engine Context & Desktop Application Bridge
> **Amends**: ADR-0008, ADR-0011

## Context

Flattening `TrackAssignment` entries into `HashMap<String, PathBuf>` discarded custom language tags, track titles, and subtitle sync offsets before `mkvmerge`, and splitting units (seconds globally vs. milliseconds per assignment) invited boundary errors.

## Decision

1. **End-to-end `TrackAssignment` propagation**:
   - `PipelineConfig.track_assignments: Option<Vec<TrackAssignment>>` passes complete overrides into `PlannedJob` (`custom_offset_ms`, `custom_language`, `custom_title`) and `build_mkvmerge_args()`.
   - Custom language and title override automatic track defaults; `custom_offset_ms` replaces (never adds to) the batch-wide `default_sub_offset_ms`.

2. **Milliseconds internally, seconds at human inputs, explicit-zero guard**:
   - The engine uses `i64` milliseconds everywhere (`default_sub_offset_ms`, `offset_ms`). CLI `--sub-offset <SEC>` and the desktop remux sheet accept seconds and convert via `mkv_core::request::seconds_to_ms` (round half away from zero).
   - `offset_ms = Some(0)` explicitly suppresses the global offset and emits no `--sync` flag (`if ms != 0` in `format_sync_args` is deliberate).

3. **Single CLI assignment flag**:
   - `mkv-cli` exposes `--assignments <FILE>` only (`--sub-assignments` was removed). `parse_assignments_json` accepts `Vec<TrackAssignment>`, `{"assignments": ...}`, and legacy flat `{video: subtitle}` maps.
