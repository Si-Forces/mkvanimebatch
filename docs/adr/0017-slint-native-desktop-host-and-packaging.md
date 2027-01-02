# 0017. Slint Native Desktop Host and Packaging

> **Status**: Accepted (consolidated current state; amended by ADR-0019)
> **Date**: 2026-10-22
> **Context**: Desktop Application Context
> **Supersedes**: ADR-0007, ADR-0015
> **Amends**: ADR-0016

## Context

Replacing the WebKitGTK/Tauri host eliminates WebKitGTK rendering workarounds, removes the ~82 MB bundled-WebKit AppImage overhead, and enables smooth real `backdrop-blur` glass and AccessKit accessibility on low-end GPUs (tested on Intel HD 4000 / Mesa / KWin Wayland).

## Decision

1. **Slint 1.19 Native Host & Crate Split**:
   - `desktop-slint` (`mkv-anime-batch`) is a thin native host over `mkv-desktop-core`, keeping workspace `unsafe_code = "forbid"`.
   - `desktop-slint/ui` (`mkv-anime-batch-ui`) holds only `.slint` files, `build.rs` (Slint edition 1.19), and `src/lib.rs` (`slint::include_modules!();`). It is the single crate in the workspace using `unsafe_code = "deny"` because `slint-build`'s generated vtable macro emits `#[allow(unsafe_code)]`.
   - Standard controls (`CheckBox`, `Slider`, `LineEdit`, `ComboBox`, `Button`, `ListView`, `StandardListView`, `ScrollView`) come from `std-widgets.slint`. Custom markup covers layout, glass panes (`backdrop-blur: 10px` on OpenGL), status rings and bars, the episode strip, sparklines, and the searchable language picker. The picker combines a standard `LineEdit` and `StandardListView` in a `PopupWindow` because `ComboBox` lacks search.
   - `slint`, `slint-build`, and `i-slint-backend-testing` are exact-pinned (`=1.19.1`) because of `unstable-winit-030`.

2. **Renderer Selection (`renderer.rs`)**:
   - Defaults to Skia on OpenGL (`renderer-skia-opengl`) with real σ10 blur on glass overlays.
   - Setting `MKV_RENDERER=software` selects Slint's software renderer (`renderer-software`, faked glass without blur). With `MKV_RENDERER` unset, a `software` choice saved by 2.0.0-rc.1 (`<local config dir>/com.mkvanimebatch.desktop/renderer`) is still read; nothing writes or clears it now.
   - No automatic relaunch/watchdog or hand-written dialog probe (`zenity`/`kdialog`). A failed start is logged with the `MKV_RENDERER=software` hint and shown in an `rfd` message box (on Linux through `zenity`, when installed). The `.deb`/`.rpm` launcher has a **Start in software mode** action.

3. **Window Chrome, Theme & Dialogs**:
   - Frameless window (`no-frame`, `WindowMoveArea`) preferring native Wayland; `unstable-winit-030` handles minimize/maximize edge cases on Wayland and X11.
   - Window corner rounding is composited-only: Windows keeps an opaque window and requests DWM rounded corners and shadow via `with_winit_window_attributes_hook` (`rounded = false`); Linux enables Slint's transparent `rounded` corners on native Wayland (outside WSL) and on X11 only when a startup pure-Rust `x11rb` query finds an owner for EWMH `_NET_WM_CM_S<screen>` (falling back to square, opaque corners on uncomposited X11 or probe error). Slint's default X11 window visual is left untouched (no `with_transparent(false)` on X11) so Skia OpenGL's 32-bit EGL config selection continues to match cleanly.
   - Follows Slint's `Palette.color-scheme` with a user light/dark toggle persisted under `dirs::config_dir()/com.mkvanimebatch.desktop/appearance` (no `zbus`/`winreg` dependencies). Language Preferences are saved in `languages` beside it. Both files are replaced through a temporary file so a failed save keeps the previous choice; language saves and setup dismissals additionally coordinate across instances with stdlib exclusive OS locks on a persistent `languages.lock` file (ADR-0019), while theme persistence remains independent and unlocked.
   - Native folder/subtitle pickers run off the UI thread via `rfd` (XDG portal on Linux) and return results as `Intent`s.

4. **Engine Bridge Rules (carried over from ADR-0007)**:
   - `mkv-core` runs in-process with the session's shared inspect cache; `mkv-cli` remains a standalone CLI.
   - Three output streams: `JobEvent`s, typed `LogLine`s, and `tracing` Engine Diagnostics (`warn` default, `RUST_LOG` override; desktop writes to `<data_local_dir>/com.mkvanimebatch.desktop/logs/mkv-anime-batch.log`, truncated at startup if > 1 MB, plus stderr).
   - Two-layer panic isolation requires `panic = "unwind"` in `[profile.release]`.
   - Two-phase stop/close teardown (2 s cooperative cancel, then abort) runs off the UI and Tokio worker threads; close calls `begin_shutdown` first.

5. **Licence & Packaging**:
   - Repo stays MIT; Slint Royalty-free 2.0 attribution is satisfied via the Slint badge in `README.md` and generated release pages (`scripts/release-body.sh`).
   - Linux builds ship `.deb` (`cargo-deb`), `.rpm` (`cargo-generate-rpm`), and `.AppImage` (`desktop-slint/packaging/build-appimage.sh`, unbundled shared libs, Ubuntu 24.04 glibc/libstdc++ floor). Both `.deb` and `.rpm` explicitly declare runtime `dlopen` graphics/windowing libs (`libEGL`, `libGL`, Wayland, X11, `xkbcommon`).
   - Windows ships standalone `mkv-anime-batch.exe` and `MKV_Anime_Batch_Portable_win64.zip`.
