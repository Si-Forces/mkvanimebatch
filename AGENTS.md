# AGENTS.md

## Where to look

Read the area doc before editing that subsystem:

- `crates/mkv-core/CLAUDE.md` — batch pipeline, probing, assets, concurrency, `mkv-core` invariants, `mkv-cli`
- `crates/mkv-desktop-core/CLAUDE.md` — Engine Bridge, actor, View State, telemetry
- `desktop-tauri/CLAUDE.md` — Tauri host, webview UI, Intent ordering, Linux packaging
- `desktop-slint/CLAUDE.md` — Slint host (`PARITY.md`), edition 1.19
- `scripts/CLAUDE.md` — git hooks, `jj gate` / `jj gpush`, review-gate ledger, home-path guard, mutation checks

Consult as needed:

- Coding & test standards: `CODING_STANDARDS.md` (judgement-call rules for filesystem paths, tests, slop, scope and currency, and spec tracking).
- Architecture & domain: `architecture.md`, `CONTEXT-MAP.md` (`crates/mkv-core/CONTEXT.md`, `desktop-tauri/CONTEXT.md`), `docs/adr/`, `docs/agents/domain.md`. Use glossary terms; if a change contradicts an ADR, state so explicitly.
- Issues, PRs & triage: `docs/agents/issue-tracker.md`, `docs/agents/triage-labels.md`.

## Guardrails

- **In-process core**: desktop hosts run `mkv-core` in-process through `mkv-desktop-core` (no sidecar, ADR-0007). Keep `mkv-desktop-core` free of GUI toolkit deps (`tauri`, `slint`, `winit`, `skia`, ADR-0016).
- **Hardware & targeted testing**: 4-core, 8 GB laptop — workspace-wide cargo builds compile Slint and Skia. Iterate with targeted tests (`cargo test -p <crate>`; the hosts are `mkv-anime-batch` (Tauri) and `mkv-anime-batch-slint`; `node --test desktop-tauri/ui/*.test.js scripts/*.test.js`), run one cargo process at a time across the main checkout and all worktrees (in multi-agent work, give cargo to one agent), and let `jj gpush` (or one final `cargo test --workspace` for local-only commits) be the full run.
- **VCS (`jj`)**: colocated jj repo — commit with `jj`, not `git commit`. Run `jj gate` before committing or after amending and `jj gpush` to push. Keep `working-copy.eol-conversion = "input"`, scope `jj restore` to paths, and omit AI co-author trailers. See `scripts/CLAUDE.md` for setup, bypass env vars (emergencies only, never to skip work), and edge cases.
- **Review ledger**: `jj gpush` and `pre-push` require a recorded review for commits not on `origin/main`. Commit, run `.agents/skills/code-review/SKILL.md` (Standards + Spec in parallel sub-agents, no cargo runs) on `<base>..HEAD`, and record with `scripts/review-gate.sh` (see `scripts/CLAUDE.md`); re-review if fixes change the committed diff.
- **PR descriptions**: publish and update PR bodies through `node scripts/pr-publish.js create|edit` (checks for home paths before invoking `gh`; flags in `docs/agents/issue-tracker.md`).
