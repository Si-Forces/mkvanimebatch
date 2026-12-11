---
name: code-review
description: "Review the changes since a fixed point (commit, branch, tag, or merge-base) along two axes: Standards (does the code follow this repo's documented coding standards, including anti-bloat and realistic-guard/test rules?) and Spec (does the code match what the originating issue/spec asked for?). Runs both reviews in parallel sub-agents and reports them side by side. Use when the user wants to review a branch, a PR, work-in-progress changes, or asks to \"review since X\"."
---

Two-axis review of the diff between `HEAD` and a fixed point the user supplies:

- **Standards**: does the code conform to `CODING_STANDARDS.md`, `AGENTS.md`, touched area docs/ADRs, and stay free of slop, bloat, exaggerated guards, and unrealistic tests?
- **Spec**: does the code faithfully implement the originating issue / spec without unrequested scope creep?

Both axes run as **parallel sub-agents** so they don't pollute each other's context, then this skill aggregates their findings.

Issue tracker conventions are in `docs/agents/issue-tracker.md`. If that file is missing, ask the user where issues are tracked.

## Process

### 1. Pin the fixed point

Whatever the user said is the fixed point (a commit SHA, branch name, tag, `main`, `HEAD~5`, etc.). If they didn't specify one, default to the branch's PR target (`origin/<baseRefName>` from `gh pr view <branch-or-number> --json baseRefName`) or, for an unpushed stacked branch, the branch it forked from; else `origin/HEAD`. State the assumption in one line; ask only when none resolves.

Capture the diff command once: `git diff <fixed-point>...HEAD` (three-dot, against merge-base) and commit list `git log <fixed-point>..HEAD --oneline`.

For uncommitted work under review, diff against the merge-base (`git diff $(git merge-base <fixed-point> HEAD)`) and pass untracked files from `git ls-files --others --exclude-standard` to both sub-agents.

Confirm the fixed point resolves (`git rev-parse --verify <fixed-point>^{commit}`), `git merge-base <fixed-point> HEAD` succeeds, and the diff (plus any untracked files) is non-empty before spawning sub-agents.

### 2. Identify the spec source

Look for the originating spec in order:

1. Issue references in commit messages (`#123`, `Closes #45`, etc.), fetched via `docs/agents/issue-tracker.md`.
2. A path the user passed as an argument.
3. A spec file under `docs/` or `.scratch/` matching the branch name or feature.
4. If nothing is found, ask the user where the spec is. If none exists, skip the **Spec** sub-agent and note "no spec available".

### 3. Identify the standards sources

Include `AGENTS.md`, `CODING_STANDARDS.md`, the touched area `CLAUDE.md` file(s), and any ADR in `docs/adr/` directly covering the changed area.

The Standards axis checks two things:

1. **Documented repo standards (hard violations)**: Every rule in `CODING_STANDARDS.md` and `AGENTS.md` — actively flag **exaggerated guards** (checks for impossible in-process states or adversarial local-user setups), **bloat / speculative surface** (custom parsers/caches/widgets when stdlib or `std-widgets` suffices, unused fields/variants/deps, stale comments), **unrealistic edge cases** (contrived synthetic filenames, OS/git corner cases no real user hits), **unrealistic tests** (stdlib/serde tests, trivial getter/format tests, cache-counter tests, pixel/RGBA/micro-geometry UI tests, mutant-killer filler, self-tests of test helpers), and **lost coverage** (a deleted test or guard of a realistic scenario, with neither the place that still enforces it nor a declared behavior change).
2. **Smell baseline (judgement calls)**: Fowler code smells (_Refactoring_, ch. 3) where not overridden by a repo standard:
   - **Speculative Generality**: abstraction, params, or hooks added for needs no current caller has → delete and inline.
   - **Middle Man**: wrapper/type that mostly delegates onward → call the real target directly.
   - **Duplicated Code**: same domain meaning repeated → extract once to the crate that owns the meaning.
   - **Mysterious Name**: unclear identifier → rename honestly.
   - **Feature Envy / Data Clumps / Primitive Obsession / Repeated Switches / Shotgun Surgery / Divergent Change / Message Chains**: flag only when the complexity genuinely hurts clarity.

Skip anything `rustfmt`, `clippy`, or `node --check` already enforces. Do not ask contributors to add guards or tests for unrealistic/impossible states.

### 4. Spawn both sub-agents in parallel

Launch both read-only sub-agents in **one message** (no `cargo` runs). Each prompt is self-contained:

- **Standards sub-agent**: pass the diff command, commit list, untracked file paths, the standards file list from step 3, and the anti-bloat + smell criteria from step 3. Brief: *"Report per file/hunk: (a) hard violations of `CODING_STANDARDS.md`, `AGENTS.md`, or touched ADRs — especially exaggerated guards, bloat/speculative code, unrealistic edge cases, unrealistic/mutant-killer tests, and lost coverage; (b) judgement-call code smells. Never request guards or tests for impossible or unrealistic scenarios. Skip what tooling enforces. Under 400 words."*
- **Spec sub-agent**: pass the diff command, commit list, untracked file paths, and spec contents. Brief: *"Report: (a) requested requirements missing or partial; (b) unrequested behavior or over-engineering (scope creep); (c) requirements implemented incorrectly. Quote the spec for each finding. Under 400 words."*

### 5. Aggregate

Present the two reports under `## Standards` and `## Spec` headings without merging or reranking across axes. End with a one-line summary: total findings per axis and the worst issue within each axis (if any).
