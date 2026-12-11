# CODING_STANDARDS.md

Judgement-call rules for contributors and reviewers (enforced by `.agents/skills/code-review/SKILL.md`). Mechanical rules belong in `jj gate` and CI, not here.

## Guards and scope

- **Realistic boundaries.** Guard failure modes real users and real media tools actually hit (missing files, invalid user input, tool failures, symlink loops during directory scans, overwriting a source file). Trust Rust's type system, stdlib, and in-process workspace crates — skip defensive checks for impossible in-process states (version mismatches between workspace crates, closed channels/semaphores nobody closes, `NaN`/`Infinity` from bounded producers, or adversarial local-developer tampering in repo scripts).
- **Plain implementations.** Prefer stdlib primitives (`fs::rename`, `to_lowercase`, `trim().parse()`, `Condvar`), flat collections, and built-in Slint `std-widgets` over custom parsers, caches, or hand-rolled widgets unless a measured user-visible bug or bottleneck requires more. Add or keep a crate dependency only when a current feature genuinely needs it.
- **Scoped surface.** Ship only parameters, fields, config keys, enum variants, and error arms a current caller uses. Delete superseded shims, unused wire formats, and retired-host comments in the same change that replaces them. Extract shared logic on the second occurrence with the same domain meaning; keep look-alike code separate when it evolves for different reasons.
- **Readable control flow.** Keep functions shallow with early returns and named helpers where clarity improves, not by splitting trivial code to appease a nesting counter.

## Tests

- **Proportional, realistic tests.** Test user-visible behavior, real anime fansub naming, and real regressions — one clear test per behavior. Every test setup must be something a real user or real media tool can produce: skip tests for stdlib or `serde` behavior, trivial getters/formatters, internal cache counters, self-tests of test helpers, synthetic adversarial filesystem/git states, or single-line guards added solely to kill hypothetical mutants.
- **Deleted coverage is accounted for.** When a change deletes the test or guard covering a realistic scenario, name where that scenario is still enforced, or declare the behavior change in the PR body.
- **Behavioral UI tests.** Keep desktop UI tests to behavioral smoke checks (rendering, actions, state flow). Avoid pixel-coordinate assertions, RGBA scans, font binary parsing, and focus/tooltip micro-geometry tests.
- **Expected paths join per component.** Build expected paths in tests with one `Path::join` per component (`tmp.join("Specials").join("chapters.xml")`) so assertions stay green on Windows CI.

## Docs and spec

- **Concise, current docs.** Update existing ADRs in place or mark superseded ones briefly instead of appending amendment diaries. Keep `architecture.md` at system level (module boundaries and invariants, not regex micro-specs or verbatim error strings).
- **Deferred constraints are tracked.** File an issue for any spec constraint left unmet instead of leaving speculative scaffolding in the tree.
