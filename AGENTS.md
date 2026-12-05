# AGENTS.md

Cargo workspace for MKV Anime Batch: media engine (`crates/mkv-core`), thin CLI (`crates/mkv-cli`), toolkit-agnostic Desktop Core (`crates/mkv-desktop-core`), Tauri v2 desktop app (`desktop-tauri`), and Slint desktop port (`desktop-slint`). Full system spec: `architecture.md`.

## Where to look

Read the relevant area doc when working in that subsystem:

- `crates/mkv-core/CLAUDE.md` — batch pipeline, probing, assets, concurrency, `mkv-core` invariants, `mkv-cli`
- `crates/mkv-desktop-core/CLAUDE.md` — Engine Bridge, actor, View State, telemetry, directory identities
- `desktop-tauri/CLAUDE.md` — Tauri host, webview UI, Intent ordering, Linux packaging
- `desktop-slint/CLAUDE.md` — Slint host (`PARITY.md`), debug-only UI tests, edition 1.19
- `scripts/CLAUDE.md` — git hooks, `jj gate` / `jj gpush`, review-gate ledger, home-path guard

Consult as needed:

- Domain terms & decisions: `CONTEXT-MAP.md` (`crates/mkv-core/CONTEXT.md`, `desktop-tauri/CONTEXT.md`), `docs/adr/`, and `docs/agents/domain.md`. Use glossary terms; if a change contradicts an ADR, state so explicitly.
- GitHub issues, PR publishing & triage: `docs/agents/issue-tracker.md`, `docs/agents/triage-labels.md`.

## Workspace invariants

- **In-process core**: desktop hosts run `mkv-core` in-process through `mkv-desktop-core` (no sidecar, ADR-0007). Keep `mkv-desktop-core` free of GUI toolkit deps (`tauri`, `slint`, `winit`, `skia` — checked by CI `cargo tree`, ADR-0016).
- **Safety & panics**: `unsafe_code = "forbid"` workspace-wide, except generated `desktop-slint/ui` (`deny`; no hand-written code there, ADR-0017). Keep `panic = "unwind"` so item panics stay isolated.
- **No Node toolchain / no Python**: `desktop-tauri/ui` is plain JS (no `package.json`/bundler); repo scripts use Node 20+ (CI uses 22), not Python (ADR-0010).

## Commands & testing

This repo is developed on a 4-core, 8 GB laptop, and workspace-wide cargo builds compile Slint and Skia. Iterate with targeted tests, run one cargo process at a time across the main checkout and all worktrees (in multi-agent work, give cargo to one agent), and let `jj gpush` (or one final `cargo test --workspace` for local-only commits) be the full run.

```bash
# Targeted Rust tests
cargo test -p mkv-core --test test_assets
cargo test -p mkv-core --lib remux_plan::
cargo test -p mkv-desktop-core
cargo test -p mkv-cli
cargo test -p mkv-anime-batch                                  # desktop-tauri/src-tauri
cargo test -p mkv-anime-batch-slint -p mkv-anime-batch-slint-ui # desktop-slint, desktop-slint/ui

# Real ffmpeg/MKVToolNix regression (without env var, skips if tools are missing)
MKV_REQUIRE_MEDIA_TOOLS=1 cargo test -p mkv-core --test test_real_remux

# Frontend & repo scripts
node --check desktop-tauri/ui/app.js
node --test desktop-tauri/ui/*.test.js scripts/*.test.js

# Format & lint (enforced by jj gate / pre-commit)
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
```

- **Optional mutation check**: for non-trivial Rust test guards, you can run `scripts/mutants-diff.sh <merge-base> -p <crate>` (one `-p` per changed crate) on committed work. Use `git merge-base origin/main HEAD` as `<merge-base>`. It builds in a copy, so treat it as a heavy build and run it when the extra signal is worth it.

## Workflow & gates

- **VCS (`jj`)**: colocated jj repo — commit with `jj`, not `git commit`. Run `jj gate` before committing or after amending (runs fmt/clippy or JS syntax checks, home-path check, and bans AI co-author trailers) and `jj gpush` to push (adds review-ledger and workspace test gates). Keep `working-copy.eol-conversion = "input"`, scope `jj restore` to paths, and omit AI co-author trailers. See `scripts/CLAUDE.md` for clone setup, bypass env vars (emergencies only, never to skip work), and edge cases.
- **Review ledger**: `jj gpush` and `pre-push` require a recorded review for commits not on `origin/main`. Commit, run `.agents/skills/code-review/SKILL.md` (Standards + Spec in parallel sub-agents, no cargo runs) on `<base>..HEAD`, and record the review once clean. If fixes change the committed diff, re-review the updated diff before recording it (`record-range` keys on the current patch ID):
  ```bash
  scripts/review-gate.sh record-range <base> HEAD "Standards+Spec over <base>..HEAD, findings fixed"
  scripts/review-gate.sh status
  ```
  Use the branch's merge-base (not `@`, since `review-gate.sh` is plain git).
- **PR descriptions**: publish and update PR bodies through `node scripts/pr-publish.js create|edit`, which checks the prepared body for home paths before invoking `gh` (flags in `docs/agents/issue-tracker.md`).
- **Agent personas & skills**: `.claude/agents/code-reviewer.md` and `.codex/agents/code-reviewer.toml` share identical text from `# Senior Code Reviewer` to `## Composition` (`scripts/agent-personas.test.js` enforces this; edit the `.md`, then copy that span to the `.toml`); that persona is extra and does not replace the Standards + Spec review. When editing `.agents/skills/code-review/`, sync the copy at `~/.claude/skills/code-review/` if present.
