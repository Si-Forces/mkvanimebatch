# desktop-tauri/CLAUDE.md

Tauri v2 host and plain-JS webview frontend. Read `crates/mkv-desktop-core/CLAUDE.md` when touching bridge contracts, View State, or Intents.

## Tauri host (`src-tauri/src`)

- `commands.rs` and `process.rs` expose thin Tauri commands over Desktop Core (`dispatch`, `get_state`, `get_log`, `close_window`, …).
- `publisher.rs` / `view_patch.rs` emit the first `view-state` whole and later updates as `{seq, base, ...changed}` patches (`rows` whole on `manifest_rev`, length, or id-order change; otherwise `row_changes`). `get_state` is always whole, so a webview reload restores everything except view-local state.
- **Linux packaging** (`lib.rs`, `init_linux_env`, ADR-0015): the WebKitGTK DMABUF workaround applies to AppImage-on-NVIDIA only; keep deb/rpm free of it.
- Bundle build: `(cd desktop-tauri && cargo tauri build)` (requires `tauri-cli` v2).

## Frontend (`ui/`)

- **Script loading**: ES modules with no bundler, except `theme-init.js` and `os-detect.js` which load as classic scripts (`theme-init.js` runs pre-paint under CSP). Gates syntax-check `theme-init.js` as CommonJS and `os-detect.js` as a module, so keep `os-detect.js` valid under both.
- **Intent ordering** (`app.js`): every Intent runs through one promise chain (`dispatchChain`), waiting for prior chained Intents to answer. `UNCHAINED_INTENTS` (`scan_directory`, `run`, `stop`) send immediately after the preceding dispatch without waiting for its answer so they can reach the core first.
- **Patch resync** (`app.js`, `view-patch.js`): drops non-newer `seq`, merges patches matching the applied `seq`, and otherwise resyncs via one `get_state` at a time.
- **Thin view**: `queue-view.js`, `job-controller.js`, `preset-menu.js`, `settings-chips.js`, and `log-view.js` render published Desktop Core state and send Intents without duplicating queue or log logic. View-local state is limited to UI concerns (filter chip, group heads, drawer, scroll, incremental mount, hold-to-repeat timing, pending Run lock).
- **Draft sync** (`settings-draft.js`): writes published draft values back into unfocused fields; blur on a complexity field or a `false` edit reply restores the core's clamped value.
