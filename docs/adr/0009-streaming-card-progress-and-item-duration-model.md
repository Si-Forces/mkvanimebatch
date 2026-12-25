# 0009. Streaming Card Progress, Centralized Heartbeat, and Authoritative Item Duration Model

> **Status**: Accepted (consolidated current state; amended by ADR-0016)
> **Date**: 2026-06-01
> **Context**: Desktop Application Context

## Context

Queue rows needed accurate streaming progress, live elapsed timers without per-row timer thrashing, and authoritative monotonic execution durations that do not drift across suspend/resume.

## Decision

1. **Hybrid Status Progress**:
   - Active items start with an indeterminate spinning ring while probing or transcoding.
   - On the first finite `JobEvent::ItemProgress`, a determinate bar under the row text replaces the ring, driven by stream progress.
   - On `JobEvent::ItemComplete`, the row settles to the terminal outcome (green tick done, red cross failed, muted skipped/cancelled/planned).

2. **Centralized 1 Hz Tick in Desktop Core**:
   - `mkv-desktop-core` advances live elapsed row labels and the bottom-bar batch clock on its 1 Hz busy timer while the window is visible (pausing when hidden or idle), avoiding per-row UI timers and synthetic engine IPC ticks.

3. **Monotonic Item Duration**:
   - `mkv-core` measures each worker item on a monotonic `Instant` and emits `duration_sec: Option<f64>` on `JobEvent::ItemComplete` (`None` for planned/skipped items; `JobEvent` is serialize-only with `skip_serializing_if = "Option::is_none"`).
   - For items settled by the Engine Bridge (ADR-0008) or lacking `duration_sec`, `JobSnapshot::apply_at` falls back to its own monotonic start `Instant`.

4. **Adaptive Humanized Duration Formatting** (`mkv-desktop-core::presentation`):
   - `<0.1s` for sub-decisecond runs, `Xs` / `X.Xs` under 60s, and `Xm Ys` / `Xm Y.Ys` at or above 60s.
