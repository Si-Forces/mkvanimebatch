# desktop-tauri/CLAUDE.md

Tauri v2 host and plain-JS webview frontend. Read `crates/mkv-desktop-core/CLAUDE.md` when touching bridge contracts, View State, or Intents.

## Tauri host (`src-tauri/src`)

- `commands.rs` and `process.rs` expose thin Tauri commands over Desktop Core (`dispatch`, `get_state`, `get_log`, `close_window`, …).
- `publisher.rs` / `view_patch.rs` emit the first `view-state` whole and later updates as `{seq, base, ...changed}` patches (`rows` whole on `manifest_rev`, length, or id-order change; otherwise `row_changes`). `get_state` is always whole; a webview reload restores View State with `get_state` and each mode's Run Log with `get_log`, losing only view-local state.
- **Linux packaging** (`lib.rs`, `init_linux_env`, ADR-0015): the WebKitGTK DMABUF workaround applies to AppImage-on-NVIDIA only; keep deb/rpm free of it.
- Bundle build: `(cd desktop-tauri && cargo tauri build)` (requires `tauri-cli` v2).

## Frontend (`ui/`)

- **Script loading**: ES modules with no bundler, except `theme-init.js` and `os-detect.js` which load as classic scripts (`theme-init.js` runs pre-paint under CSP). Gates syntax-check `theme-init.js` as CommonJS and `os-detect.js` as a module, so keep `os-detect.js` valid under both.
- **Intent ordering** (`app.js`): every Intent waits on one promise chain (`dispatchChain`) until all preceding chained Intents have answered. `UNCHAINED_INTENTS` (`scan_directory`, `run`, `stop`) still wait for prior chained Intents before sending, but do not extend the chain—so a following Intent can proceed while their reply is pending (e.g., `stop` does not wait on `run`).
- **Patch resync** (`app.js`, `view-patch.js`): drops updates whose incoming `seq` is not newer than the applied `seq`, applies whole states directly, merges patches only when `base` matches the applied `seq`, and otherwise resyncs via one `get_state` at a time.
- **Thin view**: `queue-view.js`, `job-controller.js`, `preset-menu.js`, `settings-chips.js`, and `log-view.js` render published Desktop Core state and send Intents without duplicating queue or log logic; the Episode Inspector sends `assign_subtitle` with its fields as typed (the core builds the Track Assignment) and `clear_track`. View-local state is limited to UI concerns (filter chip, group heads, drawer, scroll, incremental mount, hold-to-repeat timing, pending Run lock). Every displayed value comes from the core (ADR-0016 S4c): the webview writes texts of its own only of the kinds ADR-0016 allows (S4c, replaced by its 2026-12-05 amendment), and a new format of a published value goes to the core; `presentation.js` holds only `sparkPoints`.
- **Draft sync** (`settings-draft.js`): writes published draft values back into unfocused fields; a refused edit force-restores any key (even if focused), while blur or a `false` (no-op) reply on a normalized key (`complexity`) restores the core's clamped value when unfocused.
