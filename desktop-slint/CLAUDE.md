# desktop-slint/CLAUDE.md

Native Slint desktop host (`mkv-anime-batch` + generated `mkv-anime-batch-ui`, ADR-0017). Read `crates/mkv-desktop-core/CLAUDE.md` when touching bridge contracts, View State, or Intents; see `desktop-slint/CONTEXT.md` for Desktop Application glossary terms and `PARITY.md` for capabilities and release gates.

## Host & view contracts

- **Thin view (ADR-0016 S4c & 2026-12-05 amendment)**: render published Desktop Core state and send Intents without duplicating queue, log, or formatting logic; the Episode Inspector sends `AssignSubtitle` as typed (core builds the Track Assignment) and `ClearTrack`. View-local state is strictly UI-only (filter chip, drawer, scroll, hold-to-repeat, pending Run lock, focus restoration). Every displayed value comes from the core; host texts are limited to the kinds ADR-0016 allows, and any new format of a published value goes to the core.
- **Intent ordering** (`src/intents.rs`): window callbacks call `CoreHandle::dispatch` directly on the UI thread so Intents arrive in user order while responses await on the Tokio runtime; `ClearCache` holds subsequent Intents until answered so they do not race ahead.
- **Draft sync** (`src/settings.rs`, `PendingEdits`, `settle`, `restore`): publications never overwrite a focused field or a key with an in-flight edit (`pass_over` sets `moved` when a skipped publication changes the key from its pre-edit value). Once the last pending edit for a key finishes, a refusal (`Err`) force-restores the published value even into a focused field, while a `false` no-op on normalized keys (`complexity`) or any `Ok` with `moved` set restores it unless focused (or newly pending); leaving (`on_left`) `complexity` also restores it unless focused or pending.
- **Linux bundle builds**: after `cargo build --release --locked -p mkv-anime-batch`, run `cargo deb --no-build -p mkv-anime-batch --output <out-dir>` (add `--deb-version <pkg-version>` for pre-releases), `cargo generate-rpm -p desktop-slint -o <out-dir>` (add `-s 'version = "<pkg-version>"'` for pre-releases), or `desktop-slint/packaging/build-appimage.sh <binary-path> <version> <output-dir>` (downloads SHA-pinned `appimagetool` and the type-2 runtime itself; see `.github/workflows/release.yml`).

## Gotchas

- **Slint edition 1.19**: set only in `ui/build.rs` (`with_edition`); there is no `slint-project.json`. Pass `--edition 1.19` to `slint-compiler`/`slint-viewer`. `slint-lsp` (and its live preview) has no `--edition` flag and defaults to 1.18 rules, which can lay out `if`/`for` children differently from the app.
