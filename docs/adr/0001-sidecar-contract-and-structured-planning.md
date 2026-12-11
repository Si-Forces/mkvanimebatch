# 0001. Sidecar Contract and Structured Planning

> **Status**: Superseded by ADR-0007, ADR-0008, ADR-0010, ADR-0016, ADR-0017
> **Date**: 2026-03-01

## Summary

The original Python subprocess sidecar contract (`mkv-remux --plan`, NDJSON stdout parsing in Tauri, and frontend `queue-state.js` reducer) has been superseded by the pure-Rust in-process `mkv-core` + `mkv-desktop-core` + Slint architecture (ADR-0010, ADR-0016, ADR-0017).

Two contracts introduced here remain live in `mkv-core` and `mkv-cli`:
- **Inspection Manifest v2**: `mkv-cli --plan` emits `{"version": 2, "subtitle_candidates": {<release>: [...]}, "items": [...]}` with normalized release-level candidates limited to the input-root ancestor chain (subtitles in an external `--assets-dir` are resolved automatically at runtime but never listed in `subtitle_candidates`).
- **CLI Event Stream**: `mkv-cli --events` emits version-1 `@event: <json>` NDJSON lines for `BatchStart`, `ItemStart`, `ItemProgress`, `ItemComplete`, and `BatchComplete`.
