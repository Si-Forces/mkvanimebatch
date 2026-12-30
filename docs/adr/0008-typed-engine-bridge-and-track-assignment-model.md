# 0008. Typed Engine Bridge, Preset Profiles, and Track Assignment Domain

> **Status**: Accepted (consolidated current state; extended by ADR-0011, ADR-0012, ADR-0016)
> **Date**: 2026-05-15
> **Context**: Media Engine Context & Desktop Application Bridge
> **Amends**: ADR-0004

## Context

String-based CLI argument passing, duplicated frontend presets, and silent fallback on stale manual subtitle assignments risked parameter drift and unintended remux outputs.

## Decision

1. **Canonical `BatchRequest` & single resolution path**:
   - `BatchRequest` in `mkv-core::request` is the sole execution contract shared by `mkv-cli` and `mkv-desktop-core`.
   - `BatchRequest::resolve` is the single public path from request to `PipelineConfig`: it validates all inputs (directories, ranges, bitrate, preset, selected items, assignments) using shared constants (`WORKERS_RANGE`, `IO_JOBS_RANGE`, `FFMPEG_THREADS_RANGE`, `COMPLEXITY_RANGE`, `DEFAULT_IO_JOBS`), layers explicit overrides onto the selected `PresetProfile`, and resolves hardware/default concurrency.
   - `PipelineConfig::effective_settings()` and `EffectiveSettings::defaults()` expose the exact resolved values so CLI and desktop share one source of truth.

2. **Domain-driven `PresetProfile`**:
   - Presets (`balanced`, `fast`, `hifi`, `custom`) live in `mkv-core::preset` (`id`, `name`, `bitrate`, `complexity`), strictly decoupled from hardware concurrency (`workers`, `io_jobs`, `ffmpeg_threads`).

3. **Fail-fast 1:1 `TrackAssignment`**:
   - Manual subtitle overrides are modeled as `TrackAssignment` entities keyed by canonical `ItemId`.
   - Fail closed at two points (amending ADR-0004):
     - **Before `BatchStart` (validation)**: missing/invalid targets, duplicates, unselected targets, or an assigned file that is missing or not a standalone subtitle file (`ASSIGNABLE_SUBTITLE_EXTS`; media containers are refused even with a subtitle track inside) fail the run outright with no per-item outcomes; if a job has already started, the bridge supervisor settles it once as failed.
     - **After `BatchStart` (planning/resolution)**: an assigned subtitle disappearing between validation and resolution aborts the batch, settling the affected and remaining items as `error` followed by one failed `BatchComplete`. Neither path ever falls back to automatic subtitle matching.

4. **`JobSnapshot` & Item Settlement**:
   - `mkv-desktop-core::snapshot::JobSnapshot` reduces `JobEvent`s for participating items only and carries `effective_settings`.
   - When a job ends, the bridge supervisor authors an `ItemComplete` (Item Settlement) for every participant left open (`cancelled` with `Operation cancelled` on stop; `error` with the run's failure text otherwise, or `Protocol error: missing completion event` if the engine reported success with open items), measuring elapsed monotonic duration for started items before emitting the terminal `BatchComplete`.
