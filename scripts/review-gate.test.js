import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./review-gate.sh", import.meta.url));
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "review-gate-test-"));
after(() => fs.rmSync(tmp, { recursive: true, force: true }));

function makeRepo(name) {
  const dir = path.join(tmp, name);
  fs.mkdirSync(dir);
  const env = {
    ...process.env,
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_AUTHOR_NAME: "t",
    GIT_AUTHOR_EMAIL: "t@example.com",
    GIT_COMMITTER_NAME: "t",
    GIT_COMMITTER_EMAIL: "t@example.com",
  };
  const git = (...args) => {
    const r = spawnSync("git", args, { cwd: dir, encoding: "utf8", env });
    assert.equal(r.status, 0, `git ${args.join(" ")}: ${r.stderr}`);
    return r.stdout.trim();
  };
  const gate = (...args) =>
    spawnSync("bash", [script, ...args], { cwd: dir, encoding: "utf8", env });

  git("init", "-q", "-b", "main");
  fs.writeFileSync(path.join(dir, "base.txt"), "base\n");
  git("add", "base.txt");
  git("commit", "-q", "-m", "base");
  const base = git("rev-parse", "HEAD");
  git("update-ref", "refs/remotes/origin/main", base);
  return { dir, git, gate, base };
}

test("verify-push refuses unreviewed commits and accepts after record-range", () => {
  const { dir, git, gate, base } = makeRepo("basic");
  fs.writeFileSync(path.join(dir, "a.txt"), "one\n");
  git("add", "a.txt");
  git("commit", "-q", "-m", "feat: one");
  fs.writeFileSync(path.join(dir, "b.txt"), "two\n");
  git("add", "b.txt");
  git("commit", "-q", "-m", "feat: two");
  const head = git("rev-parse", "HEAD");

  const refused = gate("verify-push", "0".repeat(40), head);
  assert.equal(refused.status, 1);
  assert.match(refused.stderr, /has no recorded review/);

  const beforeStatus = gate("status");
  assert.equal(beforeStatus.status, 0);
  assert.match(beforeStatus.stdout, /2 commit\(s\) unreviewed/);

  const recorded = gate("record-range", base, head, "Standards+Spec clean");
  assert.equal(recorded.status, 0, recorded.stderr);
  assert.match(recorded.stdout, /recorded review for 2 commit\(s\)/);

  const ok = gate("verify-push", "0".repeat(40), head);
  assert.equal(ok.status, 0, ok.stderr);
  assert.match(ok.stdout, /all 2 pushed commit\(s\) reviewed/);
});

test("review survives an unchanged amend (patch-id) and empty commits pass", () => {
  const { dir, git, gate } = makeRepo("amend");
  fs.writeFileSync(path.join(dir, "a.txt"), "change\n");
  git("add", "a.txt");
  git("commit", "-q", "-m", "initial msg");

  assert.equal(gate("record", "reviewed").status, 0);
  git("commit", "-q", "--amend", "-m", "reworded msg");
  const amended = git("rev-parse", "HEAD");
  assert.equal(gate("verify-push", "0".repeat(40), amended).status, 0);

  git("commit", "-q", "--allow-empty", "-m", "empty");
  const emptyHead = git("rev-parse", "HEAD");
  assert.equal(gate("verify-push", amended, emptyHead).status, 0);
});
