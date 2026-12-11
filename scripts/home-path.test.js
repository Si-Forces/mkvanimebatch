import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./hooks/home-path.sh", import.meta.url));
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "home-path-test-"));
after(() => fs.rmSync(tmp, { recursive: true, force: true }));

const fakeHome = path.join(tmp, "alice-home");
fs.mkdirSync(fakeHome);

function run(cwd, args, { env = {}, input } = {}) {
  return spawnSync("bash", [script, ...args], {
    cwd,
    input,
    encoding: "utf8",
    env: {
      ...process.env,
      HOME: fakeHome,
      USERPROFILE: "",
      ...env,
    },
  });
}

function makeRepo(name) {
  const dir = path.join(tmp, name);
  fs.mkdirSync(dir);
  const git = (...args) => {
    const r = spawnSync("git", args, {
      cwd: dir,
      encoding: "utf8",
      env: {
        ...process.env,
        HOME: fakeHome,
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_CONFIG_GLOBAL: "/dev/null",
        GIT_AUTHOR_NAME: "t",
        GIT_AUTHOR_EMAIL: "t@example.com",
        GIT_COMMITTER_NAME: "t",
        GIT_COMMITTER_EMAIL: "t@example.com",
      },
    });
    assert.equal(r.status, 0, `git ${args.join(" ")}: ${r.stderr}`);
    return r.stdout.trim();
  };
  git("init", "-q", "-b", "main");
  return { dir, git };
}

test("--staged blocks added home path and dashed spelling, passes clean changes", () => {
  const { dir, git } = makeRepo("staged");
  fs.writeFileSync(path.join(dir, "notes.txt"), "hello world\n");
  git("add", "notes.txt");
  assert.equal(run(dir, ["--staged"]).status, 0);
  git("commit", "-q", "-m", "init");

  fs.writeFileSync(path.join(dir, "notes.txt"), `hello\npath=${fakeHome}/secret\n`);
  git("add", "notes.txt");
  const hit = run(dir, ["--staged"]);
  assert.equal(hit.status, 1);
  assert.match(hit.stderr, /notes\.txt:2/);
  assert.ok(!hit.stderr.includes("secret"), "must not echo matched line text");

  const dashed = fakeHome.replace(/[^A-Za-z0-9]/g, "-");
  fs.writeFileSync(path.join(dir, "notes.txt"), `claude project ${dashed}\n`);
  git("add", "notes.txt");
  assert.equal(run(dir, ["--staged"]).status, 1);

  // User diff config and non-ASCII names do not hide a hit.
  git("config", "diff.noprefix", "true");
  fs.writeFileSync(path.join(dir, "ü.txt"), `${fakeHome}\n`);
  git("add", "ü.txt");
  const config = run(dir, ["--staged"]);
  assert.equal(config.status, 1);
  assert.match(config.stderr, /ü\.txt:1/);
});

test("--between and --published detect leaks in commit diffs and commit messages", () => {
  const { dir, git } = makeRepo("published");
  fs.writeFileSync(path.join(dir, "a.txt"), "base\n");
  git("add", "a.txt");
  git("commit", "-q", "-m", "base");
  const base = git("rev-parse", "HEAD");
  git("update-ref", "refs/remotes/origin/main", base);

  fs.writeFileSync(path.join(dir, "a.txt"), `${fakeHome}/leak\n`);
  git("add", "a.txt");
  git("commit", "-q", "-m", "add leak");
  const leakSha = git("rev-parse", "HEAD");

  fs.writeFileSync(path.join(dir, "a.txt"), "clean again\n");
  git("add", "a.txt");
  git("commit", "-q", "-m", "clean up");
  const tip = git("rev-parse", "HEAD");

  // Net diff is clean, but published history still contains leakSha.
  assert.equal(run(dir, ["--between", base, tip]).status, 0);
  const pub = run(dir, ["--published", "0".repeat(40), tip, "origin"]);
  assert.equal(pub.status, 1);
  assert.match(pub.stderr, new RegExp(`${leakSha.slice(0, 12)} a\\.txt:1`));

  // Commit message leak is caught too.
  fs.writeFileSync(path.join(dir, "b.txt"), "ok\n");
  git("add", "b.txt");
  git("commit", "-q", "-m", `from ${fakeHome}`);
  const msgTip = git("rev-parse", "HEAD");
  const msgHit = run(dir, ["--published", tip, msgTip, "origin"]);
  assert.equal(msgHit.status, 1);
  assert.match(msgHit.stderr, /message:1/);
});

test("--text, --ref, USERPROFILE, and single-segment HOME", () => {
  const r1 = run(tmp, ["--text", "message"], { input: `see ${fakeHome}/file\n` });
  assert.equal(r1.status, 1);
  assert.match(r1.stderr, /message:1/);

  const r2 = run(tmp, ["--ref"], { input: `refs/heads/${fakeHome.slice(1)}\n` });
  assert.equal(r2.status, 1);
  assert.match(r2.stderr, /ref:1/);

  const win = run(tmp, ["--text", "message"], {
    input: "C:/Users/Alice/repo\n",
    env: { HOME: "/root", USERPROFILE: "C:\\Users\\Alice" },
  });
  assert.equal(win.status, 1);

  const json = run(tmp, ["--text", "settings.json"], {
    input: '{"folder": "C:\\\\Users\\\\Alice\\\\Videos"}\n',
    env: { HOME: "/root", USERPROFILE: "C:\\Users\\Alice" },
  });
  assert.equal(json.status, 1);

  const rootOnly = run(tmp, ["--text", "message"], {
    input: "/root/project\n",
    env: { HOME: "/root", USERPROFILE: "" },
  });
  assert.equal(rootOnly.status, 0);
});
