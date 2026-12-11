# AGENTS.md

## Where to look

Read the area doc before editing that subsystem:

- `crates/mkv-core/CLAUDE.md` — batch pipeline, probing, assets, concurrency, `mkv-core` invariants, `mkv-cli`
- `crates/mkv-desktop-core/CLAUDE.md` — Engine Bridge, actor, View State, telemetry
- `desktop-slint/CLAUDE.md` — Slint desktop host (`mkv-anime-batch` + `mkv-anime-batch-ui`), edition 1.19
- `scripts/CLAUDE.md` — git hooks, `jj gate` / `jj gpush`, review-gate ledger, home-path check

Consult as needed:

- Coding, guard & test standards: `CODING_STANDARDS.md` (realistic boundaries, plain implementations, proportional tests, anti-bloat rules — read before adding guards, abstractions, or tests).
- Architecture & domain: `architecture.md`, `CONTEXT-MAP.md`, `docs/adr/`. If a change contradicts an ADR, state so explicitly and update the ADR in place.
- Issues & PRs: `docs/agents/issue-tracker.md`.

## Guardrails

- **In-process core**: the desktop host runs `mkv-core` in-process through `mkv-desktop-core` (no sidecar, ADR-0017). Keep `mkv-desktop-core` free of GUI toolkit deps (`slint`, `winit`, `skia`, `tauri`, ADR-0016).
- **Proportional code and tests**: apply `CODING_STANDARDS.md` strictly — write guards and tests only for realistic user/tool scenarios, prefer stdlib and built-in Slint `std-widgets`, and delete superseded code in the same change.
- **Hardware & targeted testing**: 4-core, 8 GB laptop — workspace-wide cargo builds compile Slint and Skia. Iterate with targeted tests (`cargo test -p <crate>`; the desktop host is `mkv-anime-batch`; `node --test scripts/*.test.js`), run one cargo process at a time across the main checkout and all worktrees, and let `jj gpush` (or one final `cargo test --workspace` for local-only commits) be the full run.
- **VCS (`jj`)**: colocated jj repo — commit with `jj`, not `git commit`. Run `jj gate` before committing or after amending and `jj gpush` to push. Keep `working-copy.eol-conversion = "input"`, scope `jj restore` to paths, and omit AI co-author trailers. See `scripts/CLAUDE.md`.
- **Review ledger**: `jj gpush` and `pre-push` require a recorded review for commits not on `origin/main`. Commit, run `.agents/skills/code-review/SKILL.md` (Standards + Spec in parallel sub-agents, no cargo runs) on `<base>..HEAD`, and record with `scripts/review-gate.sh` (see `scripts/CLAUDE.md`); re-review if fixes change the committed diff.
- **GitHub text**: check PR bodies, issues and comments with `scripts/hooks/home-path.sh --text pr-body < body.md` before `gh` sends them; no hook sees text sent to GitHub.
