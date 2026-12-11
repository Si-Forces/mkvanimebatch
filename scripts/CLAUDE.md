# scripts/CLAUDE.md

How the git hooks, `jj gate` / `jj gpush`, review-gate ledger, and home-path check work. Daily workflow rules are in root `AGENTS.md`. Repo scripts use Node 20+.

## Git hooks

Install once per clone with `scripts/install-git-hooks.sh` (sets `core.hooksPath` to `scripts/hooks`, shared across worktrees).

- **`commit-msg`**: runs `home-path.sh --text message` and rejects AI co-author trailers via `git interpret-trailers` (human co-authors pass).
- **`pre-commit`**: runs `home-path.sh --staged`, workspace `cargo fmt --check` + `cargo clippy` when Rust/Cargo/`desktop-slint/ui` files are staged (requiring a clean working tree for those files), and `node --check` on staged `scripts/*.js` files.
- **`pre-push`**: runs `home-path.sh` on pushed refs/commits, `review-gate.sh verify-push` on commits not on `origin/main` (skip: `SKIP_REVIEW_GATE=1`), and `cargo test --workspace` + `node --test scripts/*.test.js` when pushing `HEAD` (skip: `SKIP_SLOW_GATES=1`).

## Review ledger (`scripts/review-gate.sh`)

```bash
scripts/review-gate.sh record-range <base> <head> "Standards+Spec over <base>..<head>, findings fixed"
scripts/review-gate.sh status
```

- Keys commits by `git patch-id` (survives unchanged rebases/amends) and skips commits already on `origin/main`.
- Under jj, record `<base>..HEAD` after committing, with `<base>` = `git merge-base origin/main HEAD`.

## Jujutsu (`jj`)

Colocated repo (`jj git init --colocate`). **jj never runs git hooks**; run `scripts/install-jj-aliases.sh` once per clone to install `jj gate`, `jj gpush`, and `working-copy.eol-conversion = "input"`.

- **`jj gate`**: runs commit-message/AI-trailer check, `home-path.sh --between` from `fork_point(trunk() | @)` to `@`, workspace `cargo fmt --check` + `cargo clippy` for Rust/Cargo/`desktop-slint/ui` changes, and `node --check` for `scripts/*.js`.
- **`jj gpush [args]`**: checks destination refs, commit messages, `home-path.sh --published`, `review-gate.sh verify-push` (`SKIP_REVIEW_GATE=1`), and workspace/script tests (`SKIP_SLOW_GATES=1`) before running `jj --ignore-working-copy git push [args]`.

## Home-path check (`scripts/hooks/home-path.sh`)

Lightweight check scanning diffs, commit messages, and ref names for the local `$HOME` / `$USERPROFILE` path (and Claude Code's dashed `$HOME` form). Reports `file:line` without printing the matched line text. Bypass: `--no-verify` or plain `jj git push`.
