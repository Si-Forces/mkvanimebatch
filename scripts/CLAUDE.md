# scripts/CLAUDE.md

How the git hooks, review-gate ledger, jj gates, and home-path guard work. Daily workflow rules are in root `AGENTS.md`. Repo scripts use Node 20+.

## Git hooks

Install once per clone with `scripts/install-git-hooks.sh` (sets `core.hooksPath` to `scripts/hooks`, shared across worktrees). Hooks execute directly from the working tree.

- **`commit-msg`**: runs the home-path check on the raw proposed message first (so later diagnostics cannot echo rejected text), then bans AI co-author trailers via `git interpret-trailers` (human co-authors pass).
- **`pre-commit`**: runs the home-path check, then workspace fmt + clippy when Rust, Cargo, `clippy.toml`, or `desktop-slint/ui` files are staged, and `node --check` on staged `scripts/` JS files (`scripts/*.js` also matches nested files, since a bash `case` pattern lets `*` match `/`; pinned by `scripts/home-path-wiring.test.js`). Refuses cargo if any Rust, Cargo, `clippy.toml`, or `desktop-slint/ui` file (tracked, untracked, or hidden-change) differs from the index.
- **`pre-push`**: runs the home-path check on published commits and destination refs, then the review-gate ledger check on commits not on `origin/main` (skip: `SKIP_REVIEW_GATE=1`). When `HEAD` is a pushed tip, it refuses if the working tree differs from `HEAD` (including untracked Rust, Cargo, `desktop-slint/ui`, or `scripts/` files) and runs `cargo test` and `node --test scripts/*.test.js` (skip: `SKIP_SLOW_GATES=1`). Other pushed tips get a warning only.

## Review ledger (`scripts/review-gate.sh`)

```bash
scripts/review-gate.sh record-range <base> <head> "Standards+Spec over <base>..<head>, findings fixed"
scripts/review-gate.sh status
```

- Keys commits by `git patch-id` (survives unchanged rebases/amends) and ignores local replace refs and grafts.
- The push check (`pre-push` / `jj gpush`) skips commits already on `origin/main` (squash merges change patch-ids).
- Under jj, record `<base>..HEAD` after committing, with `<base>` = `git merge-base origin/main HEAD` (`review-gate.sh` is plain git and cannot resolve `@-`).

## Jujutsu (`jj`)

Colocated repo (`jj git init --colocate`). **jj never runs git hooks**, so `jj commit` and `jj git push` bypass them. Run `scripts/install-jj-aliases.sh` once per clone (and `jj config set --repo 'revset-aliases."trunk()"' 'main@origin'` if `trunk()` is unknown).

- **`jj gate`**: checks `trunk()..@` — AI trailer ban and home-path scan on each stored commit message/header, home-path check on the net file diff since fork point, workspace fmt + clippy for Rust/Cargo/`clippy.toml`/`desktop-slint/ui` changes, and `node --check` for `scripts/` JS changes.
- **`jj gpush [args]`**: reads `jj git push --dry-run [args]` and resolves IDs strictly as commit IDs. For every new or updated ref (even when `@` is not pushed), it checks destination ref names, runs the trailer ban (`trunk()..<new tip>`), runs the `--published` home-path check, and verifies the review-gate ledger (skip ledger: `SKIP_REVIEW_GATE=1`). Separately, the test suites (`cargo test --workspace` + `node --test scripts/*.test.js`, skip: `SKIP_SLOW_GATES=1`) run only when `@` (or its sole parent with `@` empty) is a pushed tip; pushing a parent without covering it refuses (an empty merge covers neither—run `jj new 'commit_id(<full-id>)'` first), while other tips get a warning only. Pushes with `--ignore-working-copy` and refuses if the plan changed while gates ran. Neither `SKIP_*` variable skips the home-path check.
- Keep `working-copy.eol-conversion = "input"` (matches `.gitattributes` LF normalization; `input-output` writes CRLF and breaks shell shebangs). Scope `jj restore` to paths so new files in `@` are preserved.
- `MKV_REQUIRE_JJ=1` makes missing `jj` fail the test suite instead of skipping (set in CI `script-tests`).

## Home-path guard & mutation audit

`scripts/hooks/home-path.sh` prevents accidental publication of the checking environment's home identities across diffs, filenames, commit/tag messages and headers, ref names, and prepared PR bodies (`node scripts/pr-publish.js`; see `docs/agents/issue-tracker.md`). Terms are in `scripts/GLOSSARY.md`.

- **Detailed contract**: read [`scripts/home-path-contract.md`](home-path-contract.md) before changing `scripts/hooks/home-path.sh`, `scripts/home-path-input.js`, `scripts/pr-publish.js`, or dirty-tree checks (covers identities, matching, redaction, binary merges, ref/tag rules, limits, and sparse-checkout behavior).
- **Mutation audit**: when changing `home-path.sh` or its gate wiring, update matching cases in `scripts/test-support/home-path-mutations.json` and run `node scripts/home-path-mutations.js [case-substring]`.
- **Optional Rust diff mutation check**: for non-trivial Rust test guards, you can run `scripts/mutants-diff.sh <merge-base> -p <crate>` (one `-p` per changed crate; use `git merge-base origin/main HEAD` as `<merge-base>`) on committed work — builds in a copy, so treat as a heavy build and run when the extra signal is worth it.
- **Manual benchmark** (not a CI gate): `node scripts/bench-home-path.js > memory.json` (needs GNU `time` and `awk --version`).
