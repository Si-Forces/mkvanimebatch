# 0007. In-Process Engine Bridge and Sidecar Retirement

> **Status**: Superseded by ADR-0016 and ADR-0017
> **Date**: 2026-05-01

## Summary

The Tauri desktop host and its `#[tauri::command]` Engine Bridge have been retired and replaced by the toolkit-agnostic `mkv-desktop-core` (ADR-0016) and the native Slint desktop host (ADR-0017).

The engine-bridge invariants introduced here remain active in ADR-0016 and ADR-0017:
- `mkv-core` runs in-process with no sidecar subprocess (`mkv-cli` remains a standalone CLI).
- Three output streams: typed `JobEvent`s, typed `LogLine`s on the Log Channel, and `tracing` Engine Diagnostics.
- Two-layer panic isolation (per-worker `JoinSet` catch + bridge supervisor catch), requiring `panic = "unwind"` in release builds.
- Two-phase cooperative cancellation (2 s grace period, then task abort) running off the UI thread and Tokio workers.
