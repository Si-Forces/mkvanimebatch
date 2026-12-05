# desktop-tauri/CLAUDE.md

Tauri v2 host and plain-JS webview frontend. Read `crates/mkv-desktop-core/CLAUDE.md` when touching bridge contracts, View State, or Intents.

## Host & view contracts

- **Thin view (ADR-0016 S4c & 2026-12-05 amendment)**: render published Desktop Core state and send Intents without duplicating queue, log, or formatting logic; the Episode Inspector sends `assign_subtitle` as typed (core builds the Track Assignment) and `clear_track`. View-local state is strictly UI-only (filter chip, group heads, drawer, scroll, incremental mount, hold-to-repeat, pending Run lock). Every displayed value comes from the core; webview texts are limited to the kinds ADR-0016 allows, and any new format of a published value goes to the core.
- **Intent ordering** (`ui/app.js`): `dispatchChain` serializes chained Intents. `UNCHAINED_INTENTS` (`scan_directory`, `run`, `stop`) wait for prior chained Intents before sending, but do not extend the chain (so `stop` does not wait on `run`).
- **Patch resync** (`src-tauri/src/publisher.rs`, `view_patch.rs`, `ui/view-patch.js`): first `view-state` is whole; later updates are `{seq, base, ...changed}` patches (`rows` whole on `manifest_rev`, length, or id-order change). Drop stale `seq`, merge only when `base == applied seq`, else resync with one `get_state` at a time. Reload restores via `get_state` + `get_log`.
- **Draft sync** (`ui/settings-draft.js`): writes published draft values to unfocused fields; a refused edit force-restores even focused inputs, while blur or a `false` no-op on normalized keys (`complexity`) restores the clamped value when unfocused.
- **Linux packaging** (`init_linux_env`, ADR-0015): the WebKitGTK DMABUF workaround applies to AppImage-on-NVIDIA only; keep deb/rpm free of it. Bundle build: `(cd desktop-tauri && cargo tauri build)`.
