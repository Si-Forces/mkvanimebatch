# desktop-slint/CLAUDE.md

Native Slint desktop host (`mkv-anime-batch` + generated-only `mkv-anime-batch-ui`, ADR-0017). Read `crates/mkv-desktop-core/CLAUDE.md` when touching bridge contracts, `ViewState`, or `Intent`s.

## Host & view contracts

- **Thin view (ADR-0016)**: render published `ViewState` and `LogBatch` snapshots and send `Intent`s directly via `CoreHandle::dispatch` without duplicating queue, log, or formatting logic. Standard controls (`CheckBox`, `Slider`, `LineEdit`, `ComboBox`, `Button`, `ListView`, `StandardListView`, `ScrollView`) come from `std-widgets.slint`.
- **Generated UI crate (`desktop-slint/ui/`)**: holds only `.slint` markup, `build.rs` (Slint edition 1.19), and `src/lib.rs` (`slint::include_modules!();`). It is the sole crate using `unsafe_code = "deny"` because `slint-build` expands `#[allow(unsafe_code)]`; `desktop-slint` keeps workspace `unsafe_code = "forbid"`.
- **Renderer (`src/renderer.rs`)**: Skia OpenGL by default (σ10 blur on glass overlays); `MKV_RENDERER=software` selects Slint's software renderer (faked glass), and with `MKV_RENDERER` unset a `software` choice saved by 2.0.0-rc.1 still does. A failed start shows its error in an `rfd` message box (zenity on Linux).
- **Window rounding (`src/window_rounding.rs`)**: Windows keeps an opaque window and asks DWM for rounded corners/shadow (`with_winit_window_attributes_hook`, #306). On Linux, `rounded` is enabled once at startup on native Wayland (non-WSL) or when a pure-Rust `x11rb` check finds an owner for `_NET_WM_CM_S<screen>`, falling back to square opaque corners when uncomposited or if the probe fails (#313). Leave Slint's default X11 visual untouched (do not set `with_transparent(false)` on X11) so Skia OpenGL's 32-bit EGL config matches cleanly.
- **Linux bundle builds**: after `cargo build --release --locked -p mkv-anime-batch`, build packages with `cargo deb --no-build -p mkv-anime-batch --output <out-dir>`, `cargo generate-rpm -p desktop-slint -o <out-dir>` (requires `rpm`/`rpm-build` for `/usr/lib/rpm/find-requires`), or `desktop-slint/packaging/build-appimage.sh <binary-path> <version> <output-dir>`.

## Gotchas

- **Language picker**: Slint 1.19's `StandardListView` accessibility default action selects a row without sending a pointer event. Press Return to commit the highlighted language and close the built-in `PopupWindow`.
- **Slint edition 1.19**: configured only in `desktop-slint/ui/build.rs` (`with_edition`); pass `--edition 1.19` when running `slint-compiler`/`slint-viewer`.
- **`Surface.epoch` (slint-ui/slint#15205)**: every `Text` whose `text` changes binds `wrap: Surface.epoch >= 0 ? <mode> : <mode>`, and `main.rs` bumps `epoch` after the first frame, so text-sized layouts (filter tab counts, #254) follow their text after Skia clears its text cache. Give new dynamic `Text`s the same binding; drop it all once a Slint release with the upstream fix (slint-ui/slint#15414, not in 1.19.1; expected in Slint 1.20, #301) is pinned.
- **`unstable-winit-030`**: `slint`, `slint-build`, and `i-slint-backend-testing` are exact-pinned (`=1.19.1`) because window minimize/maximize and occlusion handlers use `WinitWindowAccessor`, and Windows' opaque window, rounded corners and shadow are requested through `BackendSelector::with_winit_window_attributes_hook` (#306). Re-check those when upgrading Slint.
