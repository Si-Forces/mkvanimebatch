// Real Git hooks and jj gates, with isolated homes and repositories.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { script, tmp, home, envFor, run, sh, gitRepo, hit, copyScripts, SKIP, hasJj } from "./test-support/home-path.js";

const nestedScript = "scripts/test-support/broken.js";

test("pre-commit checks staged nested script JavaScript syntax", () => {
  const { dir, git, commit } = gitRepo("staged-js-syntax");
  commit("clean\n");
  git("config", "core.hooksPath", path.dirname(script));
  fs.mkdirSync(path.dirname(path.join(dir, nestedScript)), { recursive: true });
  fs.writeFileSync(path.join(dir, nestedScript), "const = ;\n");
  git("add", nestedScript);
  fs.writeFileSync(path.join(dir, nestedScript), "export const checked = true;\n");
  const refused = sh(dir, "git", ["commit", "-q", "-m", "syntax"]);
  assert.equal(refused.status, 1, refused.out);
  assert.ok(refused.out.includes(`node --check failed: ${nestedScript}`), refused.out);
  assert.match(refused.out, /SyntaxError/);
  git("add", nestedScript);
  git("commit", "-q", "-m", "valid module");
});

test("jj checks nested script JavaScript syntax", { skip: !hasJj && "jj is not installed" }, () => {
  const { dir, git, commit } = gitRepo("jj-js-syntax");
  copyScripts(dir, ["scripts/jj-gate.sh", "scripts/hooks/home-path.sh", "scripts/hooks/commit-msg"]);
  const base = commit("clean\n");
  git("update-ref", "refs/remotes/origin/main", base);
  const config = path.join(tmp, "jj-js-syntax.toml");
  fs.writeFileSync(config, '[user]\nname="t"\nemail="t@example.com"\n[revset-aliases]\n"trunk()"="main@origin"\n');
  const initialized = sh(dir, "jj", ["git", "init", "--colocate"], { JJ_CONFIG: config });
  assert.equal(initialized.status, 0, initialized.out);
  const gate = () => sh(dir, "bash", ["scripts/jj-gate.sh", "check"], { JJ_CONFIG: config });
  fs.mkdirSync(path.dirname(path.join(dir, nestedScript)), { recursive: true });
  fs.writeFileSync(path.join(dir, nestedScript), "const = ;\n");
  const refused = gate();
  assert.equal(refused.status, 1, refused.out);
  assert.ok(refused.out.includes(`node --check failed: ${nestedScript}`), refused.out);
  assert.match(refused.out, /SyntaxError/);
  fs.writeFileSync(path.join(dir, nestedScript), "export const checked = true;\n");
  const accepted = gate();
  assert.equal(accepted.status, 0, accepted.out);
});

test("pre-commit refuses a staged leak, and pre-push one in any pushed commit", () => {
  const { dir, git } = gitRepo("hooked", { hostile: true });
  git("config", "core.hooksPath", path.dirname(script));
  sh(dir, "git", ["init", "-q", "--bare", path.join(tmp, "hooked.git")]);
  git("remote", "add", "origin", path.join(tmp, "hooked.git"));
  fs.mkdirSync(path.join(dir, "b"));
  const commit = (content, ...flags) => {
    fs.writeFileSync(path.join(dir, "b", "f.txt"), content);
    git("add", "b/f.txt", ".gitattributes");
    return sh(dir, "git", ["commit", "-q", "-m", "c", ...flags]); // may fail, unlike git()
  };

  assert.equal(commit("clean\n").status, 0);
  const leak = commit(`${home}/secret\n`);
  assert.equal(leak.status, 1, leak.out);
  assert.match(leak.out, /name your home directory[^]*\n {5}b\/f\.txt:1\n/);
  assert.equal(sh(dir, "git", ["push", "-q", "origin", "main"], SKIP).status, 0, "a clean push");

  // Added then removed is still published; the bypasses do not skip the check.
  assert.equal(commit(`${home}/secret\n`, "--no-verify").status, 0);
  assert.equal(commit("clean again\n").status, 0);
  const push = sh(dir, "git", ["push", "-q", "origin", "main"], SKIP);
  assert.notEqual(push.status, 0, push.out);
  assert.match(push.out, /name your home directory/);
});

test("pre-commit diffs from the HEAD the commit extends, not a replacement", () => {
  const { dir, git } = gitRepo("replaced-head");
  git("config", "core.hooksPath", path.dirname(script));
  const commit = (content, ...flags) => {
    fs.writeFileSync(path.join(dir, "f.txt"), content);
    git("add", "f.txt");
    return sh(dir, "git", ["commit", "-q", "-m", "c", ...flags]);
  };
  assert.equal(commit("clean\n").status, 0);
  // A stand-in for HEAD whose tree already holds the line.
  assert.equal(commit(`${home}/secret\n`, "--no-verify").status, 0);
  const standIn = git("rev-parse", "HEAD");
  git("reset", "-q", "--hard", "HEAD~");
  git("replace", "HEAD", standIn);
  const r = commit(`${home}/secret\n`);
  assert.equal(r.status, 1, r.out);
  assert.match(r.out, /name your home directory/);
});

test("pre-commit picks the staged files against the HEAD the commit extends, not a replacement", () => {
  const { dir, git, commit } = gitRepo("replaced-head-staged-list");
  commit("clean\n");
  git("config", "core.hooksPath", path.dirname(script));
  fs.mkdirSync(path.dirname(path.join(dir, nestedScript)), { recursive: true });
  fs.writeFileSync(path.join(dir, nestedScript), "const = ;\n");
  git("add", nestedScript);
  // A stand-in for HEAD whose tree already holds the broken file, so it drops out of the staged
  // list; the f.txt edit keeps the commit non-empty against the stand-in too.
  const standIn = git("commit-tree", git("write-tree"), "-m", "stand-in");
  git("replace", "HEAD", standIn);
  fs.writeFileSync(path.join(dir, "f.txt"), "edited\n");
  git("add", "f.txt");
  assert.equal(git("diff", "--cached", "--name-only"), "f.txt", "the replace ref no longer hides the staged file");
  const r = sh(dir, "git", ["commit", "-q", "-m", "syntax"]);
  assert.equal(r.status, 1, r.out);
  assert.ok(r.out.includes(`node --check failed: ${nestedScript}`), r.out);
});

test("pre-commit checks a staged script's blob as stored, not a replacement", () => {
  const { dir, git, commit } = gitRepo("replaced-staged-blob");
  commit("clean\n");
  git("config", "core.hooksPath", path.dirname(script));
  fs.mkdirSync(path.dirname(path.join(dir, nestedScript)), { recursive: true });
  fs.writeFileSync(path.join(dir, nestedScript), "const = ;\n");
  git("add", nestedScript);
  // A valid stand-in for the broken staged blob; the commit still stores the broken one.
  const validFile = path.join(tmp, "replaced-staged-blob.js");
  fs.writeFileSync(validFile, "export const checked = true;\n");
  const valid = git("hash-object", "-w", validFile);
  git("replace", git("rev-parse", `:${nestedScript}`), valid);
  assert.equal(git("show", `:${nestedScript}`), "export const checked = true;", "the replace ref no longer hides the broken blob");
  const r = sh(dir, "git", ["commit", "-q", "-m", "syntax"]);
  assert.equal(r.status, 1, r.out);
  assert.ok(r.out.includes(`node --check failed: ${nestedScript}`), r.out);
});

test("pre-commit compares the working tree with staged Rust blobs as stored, not a replacement", () => {
  const { dir, git, commit } = gitRepo("replaced-staged-rust");
  commit("clean\n");
  git("config", "core.hooksPath", path.dirname(script));
  fs.writeFileSync(path.join(dir, "a.rs"), "fn a( {\n");
  git("add", "a.rs");
  // The working tree and a stand-in for the staged blob hold valid code; the commit stores the
  // broken blob, so cargo would check the wrong file.
  fs.writeFileSync(path.join(dir, "a.rs"), "fn a() {}\n");
  git("replace", git("rev-parse", ":a.rs"), git("hash-object", "-w", "a.rs"));
  assert.equal(git("diff", "--name-only"), "", "the replace ref no longer hides the unstaged edit");
  const r = sh(dir, "git", ["commit", "-q", "-m", "rust"]);
  assert.equal(r.status, 1, r.out);
  assert.match(r.out, /Rust\/Cargo files differ from the index/);
});

// clippy.toml sets which lints clippy enforces: a change to it alone must run clippy, and a
// commit must not be linted against a clippy.toml other than the staged one.
const cargoStub = name => {
  const bin = path.join(tmp, `${name}-bin`);
  const log = path.join(tmp, `${name}-cargo`);
  fs.mkdirSync(bin);
  fs.writeFileSync(path.join(bin, "cargo"), '#!/usr/bin/env bash\nprintf "cargo %s\\n" "$*" >> "$CARGO_LOG"\n');
  fs.chmodSync(path.join(bin, "cargo"), 0o755);
  const calls = () => fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : [];
  return { env: { PATH: bin + path.delimiter + process.env.PATH, CARGO_LOG: log }, calls };
};

test("pre-commit runs clippy for a clippy.toml-only change", () => {
  const { dir, git, commit } = gitRepo("clippy-config-only");
  commit("clean\n");
  git("config", "core.hooksPath", path.dirname(script));
  fs.writeFileSync(path.join(dir, "clippy.toml"), "excessive-nesting-threshold = 6\n");
  git("add", "clippy.toml");
  const cargo = cargoStub("clippy-config-only");
  const r = sh(dir, "git", ["commit", "-q", "-m", "config"], cargo.env);
  assert.equal(r.status, 0, r.out);
  assert.ok(cargo.calls().some(call => call.startsWith("cargo clippy")), r.out);
});

test("pre-commit refuses a staged Rust change while clippy.toml differs from the index", () => {
  for (const kind of ["unstaged", "untracked", "hidden"]) {
    const { dir, git, commit } = gitRepo(`clippy-config-${kind}`);
    if (kind === "untracked") commit("clean\n");
    else commit("excessive-nesting-threshold = 6\n", "clippy.toml");
    git("config", "core.hooksPath", path.dirname(script));
    if (kind === "hidden") git("update-index", "--skip-worktree", "clippy.toml");
    fs.writeFileSync(path.join(dir, "clippy.toml"), "excessive-nesting-threshold = 7\n");
    fs.writeFileSync(path.join(dir, "a.rs"), "fn a() {}\n");
    git("add", "a.rs");
    const cargo = cargoStub(`clippy-config-${kind}`);
    const r = sh(dir, "git", ["commit", "-q", "-m", "rust"], cargo.env);
    assert.equal(r.status, 1, `${kind}: ${r.out}`);
    assert.match(r.out, /Rust\/Cargo files differ from the index/);
    assert.deepEqual(cargo.calls(), [], kind);
  }
});

test("jj gate runs clippy for a clippy.toml-only change", { skip: !hasJj && "jj is not installed" }, () => {
  const { dir, git, commit } = gitRepo("jj-clippy-config");
  copyScripts(dir, ["scripts/jj-gate.sh", "scripts/hooks/home-path.sh", "scripts/hooks/commit-msg"]);
  const base = commit("clean\n");
  git("update-ref", "refs/remotes/origin/main", base);
  const config = path.join(tmp, "jj-clippy-config.toml");
  fs.writeFileSync(config, '[user]\nname="t"\nemail="t@example.com"\n[revset-aliases]\n"trunk()"="main@origin"\n');
  const initialized = sh(dir, "jj", ["git", "init", "--colocate"], { JJ_CONFIG: config });
  assert.equal(initialized.status, 0, initialized.out);
  fs.writeFileSync(path.join(dir, "clippy.toml"), "excessive-nesting-threshold = 6\n");
  const cargo = cargoStub("jj-clippy-config");
  const r = sh(dir, "bash", ["scripts/jj-gate.sh", "check"], { JJ_CONFIG: config, ...cargo.env });
  assert.equal(r.status, 0, r.out);
  assert.ok(cargo.calls().some(call => call.startsWith("cargo clippy")), r.out);
});

test("pre-commit checks a staged leak before a dirty Rust tree stops it", () => {
  const { dir, git } = gitRepo("dirty");
  git("config", "core.hooksPath", path.dirname(script));
  fs.writeFileSync(path.join(dir, "a.rs"), "fn a() {}\n");
  git("add", "a.rs");
  git("commit", "-q", "--no-verify", "-m", "base"); // no cargo workspace to check here
  fs.writeFileSync(path.join(dir, "b.rs"), `// ${home}/b.rs\n`);
  git("add", "b.rs");
  fs.writeFileSync(path.join(dir, "a.rs"), "fn a() { }\n"); // unstaged, so the hook stops before cargo
  const r = sh(dir, "git", ["commit", "-q", "-m", "c"]);
  assert.equal(r.status, 1, r.out);
  assert.match(r.out, /name your home directory/);
  assert.doesNotMatch(r.out, /Rust\/Cargo files differ from the index/);
});

test("pre-push checks every ref and forwards its destination", () => {
  const { dir, git, commit } = gitRepo("two-refs");
  const base = commit("base\n");
  git("update-ref", "refs/remotes/origin/main", base);
  const clean = commit("clean\n");
  git("checkout", "-q", "-b", "topic", base);
  const leak = commit(`${home}/secret\n`);
  // The lines git writes to the hook, one per pushed ref.
  const refs = (...shas) => shas.map((sha, i) => `refs/heads/b${i} ${sha} refs/heads/b${i} ${"0".repeat(40)}\n`).join("");
  const prePush = (stdin) => {
    const r = spawnSync("bash", [path.join(path.dirname(script), "pre-push"), "origin", "url"], { input: stdin, cwd: dir, encoding: "utf8", env: envFor(SKIP) });
    return { status: r.status, stderr: r.stderr };
  };
  assert.equal(prePush(refs(clean)).status, 0, "a clean ref");
  hit(prePush(refs(clean, leak)), "the second ref");
  git("remote", "add", "origin", path.join(tmp, "two-refs.git"));
  git("update-ref", "refs/remotes/origin/main", leak);
  const afterAccepted = commit("clean after accepted history\n");
  assert.deepEqual(prePush(refs(afterAccepted)), { status: 0, stderr: "" }, "a new ref trusts the destination's main");
});

test("real pre-push uses each destination and its old tip instead of origin or unrelated refs", () => {
  const { dir, git, commit } = gitRepo("destination-wiring");
  const base = commit("clean base\n");
  for (const remote of ["origin", "private"]) {
    const target = path.join(tmp, `destination-${remote}.git`);
    git("init", "-q", "--bare", "-b", "main", target);
    git("remote", "add", remote, target);
  }
  git("push", "-q", "private", `${base}:refs/heads/main`);
  const leak = commit(`${home}/secret\n`);
  const accepted = commit("clean again\n");
  git("push", "-q", "origin", `${accepted}:refs/heads/main`);
  git("push", "-q", "private", `${accepted}:refs/heads/already`);
  git("remote", "add", "public-alias", path.join(tmp, "destination-origin.git"));
  git("fetch", "-q", "public-alias");
  const tip = commit("clean new commit\n");
  git("config", "core.hooksPath", path.dirname(script));
  for (const destination of ["private", path.join(tmp, "destination-private.git")]) {
    const pushed = sh(dir, "git", ["push", "-q", destination, `${tip}:refs/heads/topic`], SKIP);
    assert.equal(pushed.status, 1, pushed.out);
    assert.match(pushed.out, new RegExp(`${leak.slice(0, 12)} f\\.txt:1\\n`));
  }
  for (const [destination, ref] of [["public-alias", "topic"], ["private", "already"]]) {
    const pushed = sh(dir, "git", ["push", "-q", destination, `${tip}:refs/heads/${ref}`], SKIP);
    assert.equal(pushed.status, 0, pushed.out);
  }
});

test("jj-gate.sh check and push (jj gate, jj gpush) refuse a leak", { skip: !hasJj && "jj is not installed" }, () => {
  const { dir, git } = gitRepo("jj");
  copyScripts(dir, ["scripts/jj-gate.sh", "scripts/hooks/home-path.sh", "scripts/hooks/commit-msg", "scripts/review-gate.sh"]);
  // An old leak already on main, which trunk removes after the stack below forks: the check
  // diffs from the fork point, so the stack does not count it as re-added.
  fs.writeFileSync(path.join(dir, "old.txt"), `${home}/old\n`);
  git("add", "-A");
  git("commit", "-q", "-m", "base");
  sh(dir, "git", ["init", "-q", "--bare", path.join(tmp, "jj.git")]);
  git("remote", "add", "origin", path.join(tmp, "jj.git"));
  git("rm", "-q", "old.txt");
  git("commit", "-q", "-m", "trunk drops the old leak");
  git("push", "-q", "origin", "main");
  git("reset", "-q", "--hard", "HEAD~"); // the stack below starts from the fork point, not trunk
  const config = path.join(tmp, "jj.toml");
  fs.writeFileSync(config, '[user]\nname = "t"\nemail = "t@example.com"\n[revset-aliases]\n"trunk()" = "main@origin"\n');
  const jj = (...a) => sh(dir, "jj", a, { JJ_CONFIG: config });
  const gate = (...a) => sh(dir, "bash", ["scripts/jj-gate.sh", ...a], { JJ_CONFIG: config, ...SKIP });
  assert.equal(jj("git", "init", "--colocate").status, 0);

  fs.writeFileSync(path.join(dir, "f.txt"), `${home}/secret\n`);
  fs.writeFileSync(path.join(dir, "scripts/broken.js"), "const = ;\n");
  const check = gate("check");
  assert.equal(check.status, 1, check.out);
  // The refusals name only the stack's own leak: old.txt is trunk's, and gone from it.
  assert.match(check.out, /name your home directory[^]*\n {5}f\.txt:1\n/);
  assert.doesNotMatch(check.out, /old\.txt/);
  assert.doesNotMatch(check.out, /node --check failed/);
  fs.unlinkSync(path.join(dir, "scripts/broken.js"));
  // All parsed jj output must ignore forced colour, including ids and push plans.
  const colour = path.join(tmp, "jj-colour.toml");
  fs.writeFileSync(colour, `${fs.readFileSync(config, "utf8")}[ui]\ncolor = "always"\n`);
  const coloured = sh(dir, "bash", ["scripts/jj-gate.sh", "check"], { JJ_CONFIG: colour, ...SKIP });
  assert.match(coloured.out, /name your home directory[^]*\n {5}f\.txt:1\n/);
  fs.writeFileSync(path.join(dir, "f.txt"), "clean\n");
  assert.equal(gate("check").status, 0, "a clean stack");
  const cleanColoured = sh(dir, "bash", ["scripts/jj-gate.sh", "check"], { JJ_CONFIG: colour, ...SKIP });
  assert.equal(cleanColoured.status, 0, cleanColoured.out);

  fs.writeFileSync(path.join(dir, "f.txt"), `${home}/secret\n`);
  assert.equal(jj("commit", "-m", "leak").status, 0);
  const leak = jj("log", "--no-graph", "-r", "@-", "-T", "commit_id").out.trim();
  fs.writeFileSync(path.join(dir, "f.txt"), "clean\n");
  assert.equal(jj("commit", "-m", "fix").status, 0);
  assert.equal(jj("bookmark", "create", "topic", "-r", "@-").status, 0);
  // Fetching the branch to origin/fetched-topic must not hide it from a later publication scan.
  const tip = jj("log", "--no-graph", "-r", "@-", "-T", "commit_id").out.trim();
  git("update-ref", "refs/remotes/origin/fetched-topic", tip);
  const push = sh(dir, "bash", ["scripts/jj-gate.sh", "push", "-b", "topic"], { JJ_CONFIG: colour, ...SKIP });
  assert.equal(push.status, 1, push.out);
  // Per commit: the leak's own commit, though the pushed tip removes it again.
  assert.match(push.out, new RegExp(`name your home directory[^]*\\n {5}${leak.slice(0, 12)} f\\.txt:1\\n`));
  assert.doesNotMatch(push.out, /old\.txt/);

  const privateRepo = path.join(tmp, "jj-private.git");
  assert.equal(sh(dir, "git", ["init", "-q", "--bare", privateRepo]).status, 0);
  git("remote", "add", "private", privateRepo);
  git("push", "-q", "private", `${tip}:refs/heads/main`);
  git("remote", "add", "before-origin", privateRepo);
  git("fetch", "-q", "before-origin");
  for (const [remotes, deletionOnly] of [
    [["origin", "private"], false],
    [["before-origin", "origin"], false],
    [["origin", "private"], true],
  ]) {
    if (deletionOnly) {
      git("push", "-q", "private", `${tip}:refs/heads/topic`, `${tip}:refs/heads/delete-me`);
      assert.equal(jj("bookmark", "track", "topic", "--remote", "private").status, 0);
      assert.equal(jj("bookmark", "track", "topic", "--remote", "origin").status, 0);
      assert.equal(jj("bookmark", "set", "delete-me", "-r", tip).status, 0);
      assert.equal(jj("bookmark", "track", "delete-me", "--remote", "private").status, 0);
      assert.equal(jj("bookmark", "delete", "delete-me").status, 0);
    }
    const args = [...remotes.flatMap(remote => ["--remote", remote]), "-b", "topic"];
    if (deletionOnly) args.push("-b", "delete-me");
    const plan = jj("git", "push", "--dry-run", ...args);
    assert.equal(plan.status, 0, plan.out);
    for (const remote of remotes) assert.ok(plan.out.includes(`Changes to push to ${remote}:`), plan.out);
    if (deletionOnly) assert.match(plan.out, /Changes to push to private:\n  bookmark: delete-me \[delete from [^\n]+\]\nDry-run/);
    const multi = gate("push", ...args);
    assert.equal(multi.status, 1, multi.out);
    assert.match(multi.out, new RegExp(`name your home directory[^]*\\n {5}${leak.slice(0, 12)} f\\.txt:1\\n`));
  }
  assert.equal(jj("bookmark", "create", "clean", "-r", "main@origin").status, 0);
  const cleanPush = gate("push", "--remote", "origin", "--remote", "private", "-b", "clean");
  assert.equal(cleanPush.status, 0, cleanPush.out);
  const existingRepo = path.join(tmp, "jj-existing.git");
  assert.equal(sh(dir, "git", ["init", "-q", "--bare", "-b", "main", existingRepo]).status, 0);
  git("remote", "add", "existing", existingRepo);
  git("push", "-q", "existing", `${git("rev-parse", "refs/remotes/origin/main")}:refs/heads/main`, `${leak}:refs/heads/topic`);
  assert.equal(jj("bookmark", "track", "topic", "--remote", "existing").status, 0);
  const existingPush = gate("push", "--remote", "existing", "-b", "topic");
  assert.equal(existingPush.status, 0, existingPush.out);
  assert.equal(git("--git-dir", existingRepo, "rev-parse", "refs/heads/topic"), tip);
});

test("MKV_REQUIRE_JJ=1 fails when jj is missing instead of silently skipping", () => {
  const emptyBin = path.join(tmp, "no-jj-bin");
  fs.mkdirSync(emptyBin);
  const r = sh(tmp, process.execPath, ["--input-type=module", "-e",
    `import ${JSON.stringify(new URL("./test-support/home-path.js", import.meta.url).href)};`], {
    PATH: emptyBin, MKV_REQUIRE_JJ: "1",
  });
  assert.notEqual(r.status, 0);
  assert.match(r.out, /MKV_REQUIRE_JJ=1 requires jj to be installed/);
});

test("pre-commit and pre-push dirty-tree diagnostics never echo untracked home-bearing filenames", () => {
  const { dir, git, commit } = gitRepo("safe-dirty-diagnostics");
  commit("clean\n");
  const remote = path.join(tmp, "safe-dirty-diagnostics.git");
  git("init", "-q", "--bare", remote);
  git("remote", "add", "origin", remote);
  git("push", "-q", "origin", "main");
  git("config", "core.hooksPath", path.dirname(script));

  fs.writeFileSync(path.join(dir, "clean.rs"), "fn main() {}\n");
  git("add", "clean.rs");
  const dirtyRs = path.join(dir, "x" + home.slice(1), "a.rs");
  fs.mkdirSync(path.dirname(dirtyRs), { recursive: true });
  fs.writeFileSync(dirtyRs, "fn secret() {}\n");
  const preCommit = sh(dir, "git", ["commit", "-q", "-m", "clean staged"]);
  assert.equal(preCommit.status, 1, preCommit.out);
  assert.match(preCommit.out, /Rust\/Cargo files differ from the index/);
  assert.match(preCommit.out, /1 unstaged\/untracked file\(s\)/);
  assert.ok(!preCommit.out.includes(home), preCommit.out);
  assert.ok(!preCommit.out.includes(path.basename(home)), preCommit.out);

  fs.rmSync(path.join(dir, "x" + home.slice(1).split("/")[0]), { recursive: true, force: true });
  git("commit", "--no-verify", "-q", "-m", "clean staged");
  const dirtyScript = path.join(dir, "scripts", home.slice(1), "a.rs");
  fs.mkdirSync(path.dirname(dirtyScript), { recursive: true });
  fs.writeFileSync(dirtyScript, "fn secret() {}\n");
  const prePush = sh(dir, "git", ["push", "-q", "origin", "main"], { SKIP_REVIEW_GATE: "1" });
  assert.equal(prePush.status, 1, prePush.out);
  assert.match(prePush.out, /the working tree differs from HEAD/);
  assert.match(prePush.out, /1 modified\/untracked file\(s\)/);
  assert.ok(!prePush.out.includes(home), prePush.out);
  assert.ok(!prePush.out.includes(path.basename(home)), prePush.out);

  fs.rmSync(path.join(dir, "scripts"), { recursive: true, force: true });
  const hiddenRel = path.join("x" + home.slice(1), "hidden.rs").split(path.sep).join("/");
  const hiddenAbs = path.join(dir, hiddenRel);
  fs.mkdirSync(path.dirname(hiddenAbs), { recursive: true });
  fs.writeFileSync(hiddenAbs, "fn a() {}\n");
  git("add", hiddenRel);
  git("commit", "--no-verify", "-q", "-m", "tracked hidden");
  git("update-index", "--assume-unchanged", hiddenRel);
  fs.writeFileSync(path.join(dir, "clean.rs"), "fn main() { /* v2 */ }\n");
  git("add", "clean.rs");
  fs.writeFileSync(hiddenAbs, "fn a() { /* modified */ }\n");
  const hiddenChanged = sh(dir, "git", ["commit", "-q", "-m", "hidden edit"]);
  assert.equal(hiddenChanged.status, 1, hiddenChanged.out);
  assert.match(hiddenChanged.out, /1 file\(s\) differ from the index/);
  assert.match(hiddenChanged.out, /List flagged files with: git ls-files -v \| grep -E '\^\(\[a-z\]\|S\) '/);
  assert.ok(!hiddenChanged.out.includes(home), hiddenChanged.out);
  assert.ok(!hiddenChanged.out.includes(path.basename(home)), hiddenChanged.out);

  fs.unlinkSync(hiddenAbs);
  const hiddenMissing = sh(dir, "git", ["commit", "-q", "-m", "hidden missing"]);
  assert.equal(hiddenMissing.status, 1, hiddenMissing.out);
  assert.match(hiddenMissing.out, /1 flagged file\(s\) are missing from the working tree/);
  assert.match(hiddenMissing.out, /List flagged files with: git ls-files -v \| grep -E '\^\(\[a-z\]\|S\) '/);
  assert.ok(!hiddenMissing.out.includes(home), hiddenMissing.out);
  assert.ok(!hiddenMissing.out.includes(path.basename(home)), hiddenMissing.out);

  // A newline inside a flagged filename counts as 1 file, not 2.
  git("update-index", "--no-assume-unchanged", hiddenRel);
  fs.writeFileSync(hiddenAbs, "fn a() {}\n");
  const newlineRel = path.join("x" + home.slice(1), "line1\nline2.rs").split(path.sep).join("/");
  const newlineAbs = path.join(dir, newlineRel);
  fs.writeFileSync(newlineAbs, "fn nl() {}\n");
  git("add", newlineRel);
  git("commit", "--no-verify", "-q", "-m", "newline filename");
  git("update-index", "--assume-unchanged", newlineRel);
  fs.writeFileSync(path.join(dir, "clean.rs"), "fn main() { /* v2b */ }\n");
  git("add", "clean.rs");
  fs.writeFileSync(newlineAbs, "fn nl() { /* modified */ }\n");
  const newlineChanged = sh(dir, "git", ["commit", "-q", "-m", "newline hidden edit"]);
  assert.equal(newlineChanged.status, 1, newlineChanged.out);
  assert.match(newlineChanged.out, /1 file\(s\) differ from the index/);
  assert.ok(!newlineChanged.out.includes(home), newlineChanged.out);

  // A failing git hash-object (e.g. failing required clean filter) fails closed without echoing paths.
  git("update-index", "--no-assume-unchanged", newlineRel);
  fs.writeFileSync(newlineAbs, "fn nl() {}\n");
  fs.writeFileSync(path.join(dir, ".gitattributes"), "hidden.rs filter=badclean\n");
  git("add", ".gitattributes");
  git("commit", "--no-verify", "-q", "-m", "clean filter");
  git("update-index", "--assume-unchanged", hiddenRel);
  fs.writeFileSync(path.join(dir, "clean.rs"), "fn main() { /* v3 */ }\n");
  git("add", "clean.rs");
  git("config", "filter.badclean.clean", `sh -c 'echo "${home}/filter-stderr" >&2; exit 1'`);
  git("config", "filter.badclean.required", "true");
  const filterFailed = sh(dir, "git", ["commit", "-q", "-m", "filter error"]);
  assert.equal(filterFailed.status, 1, filterFailed.out);
  assert.match(filterFailed.out, /cannot inspect an assume-unchanged or skip-worktree file/);
  assert.ok(!filterFailed.out.includes(home), filterFailed.out);
  assert.ok(!filterFailed.out.includes(path.basename(home)), filterFailed.out);
});
