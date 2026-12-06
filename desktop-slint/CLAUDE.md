# desktop-slint/CLAUDE.md

Slint host — a second view over Desktop Core (ADR-0017). See `crates/mkv-desktop-core/CLAUDE.md` for the View State `SlintPublisher` renders, and `PARITY.md` for wired capabilities and Intents.

## Gotchas

- **Slint edition 1.19**: set only in `ui/build.rs` (`with_edition`); there is no `slint-project.json`. Pass `--edition 1.19` to `slint-compiler`/`slint-viewer`. `slint-lsp` (and its live preview) has no `--edition` flag and defaults to 1.18 rules, which can lay out `if`/`for` children differently from the app.
