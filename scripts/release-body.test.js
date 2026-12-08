import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./release-body.sh", import.meta.url));
const realNotes = fileURLToPath(new URL("../docs/release-notes.md", import.meta.url));

const run = (args, env = {}) =>
  spawnSync("bash", [script, ...args], { encoding: "utf8", env: { ...process.env, ...env } });

// Every fixture lives under one temp dir, removed when the suite ends.
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "release-body-"));
after(() => fs.rmSync(tmp, { recursive: true, force: true }));

// Writes fixture notes to a fresh dir and returns the file path.
const fixture = text => {
  const dir = fs.mkdtempSync(path.join(tmp, "notes-"));
  const file = path.join(dir, "release-notes.md");
  fs.writeFileSync(file, text);
  return file;
};

const NOTES = [
  "# Release Notes",
  "",
  "## 2.0.0",
  "",
  "Intro text.",
  "",
  "### Downloads ",
  "",
  "| a | b |",
  "",
  "### Features",
  "",
  "- one",
  "",
  "### Known issues",
  "",
  "- two",
  "",
  "## 1.0.0+ci.1",
  "",
  "### Features",
  "",
  "- plus build",
  "",
  "## 1.0.0",
  "",
  "### Downloads",
  "",
  "Only downloads here.",
  "",
].join("\n");

test("notes drops the intro and Downloads, even with a trailing space, and promotes ###", () => {
  const r = run(["notes", "2.0.0", fixture(NOTES)]);
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stdout, "## Features\n\n- one\n\n## Known issues\n\n- two\n");
});

test("notes reports a missing section", () => {
  const r = run(["notes", "9.9.9", fixture(NOTES)]);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /::error::.*has no '## 9\.9\.9' section/);
});

test("notes reports a section with nothing but Downloads as empty, not missing", () => {
  const r = run(["notes", "1.0.0", fixture(NOTES)]);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /::error::'## 1\.0\.0' in .* has no notes/);
  assert.doesNotMatch(r.stderr, /has no '## .*' section/);
});

test("notes matches the version literally, so + and . are not patterns", () => {
  const file = fixture(NOTES);
  const plus = run(["notes", "1.0.0+ci.1", file]);
  assert.equal(plus.status, 0, plus.stderr);
  assert.equal(plus.stdout, "## Features\n\n- plus build\n");
  // "1.0.0" must not pick up the "1.0.0+ci.1" section, and "1x0.0" must not match "1.0.0".
  assert.match(run(["notes", "1.0.0", file]).stderr, /has no notes/);
  assert.match(run(["notes", "1x0x0", file]).stderr, /has no '## 1x0x0' section/);
});

test("notes falls back to the base version for '-' pre-releases unless an exact section exists", () => {
  const file = fixture(NOTES);
  // Pre-release without its own heading falls back to "## 2.0.0".
  const rc = run(["notes", "2.0.0-rc.1", file]);
  assert.equal(rc.status, 0, rc.stderr);
  assert.equal(rc.stdout, "## Features\n\n- one\n\n## Known issues\n\n- two\n");
  // Build metadata with a hyphen is not a pre-release and does not fall back.
  const meta = run(["notes", "2.0.0+build-1", file]);
  assert.notEqual(meta.status, 0);
  assert.match(meta.stderr, /::error::.*has no '## 2\.0\.0\+build-1' section/);
  // Missing both pre-release and base headings names both.
  const missing = run(["notes", "9.9.9-rc.1", file]);
  assert.notEqual(missing.status, 0);
  assert.match(missing.stderr, /::error::.*has no '## 9\.9\.9-rc\.1' or '## 9\.9\.9' section/);
  // An exact pre-release section wins over the base heading.
  const exactFile = fixture(`${NOTES}\n## 2.0.0-rc.1\n\n### RC notes\n\n- rc only\n`);
  const exact = run(["notes", "2.0.0-rc.1", exactFile]);
  assert.equal(exact.status, 0, exact.stderr);
  assert.equal(exact.stdout, "## RC notes\n\n- rc only\n");
  // A version that is all pre-release has no base to fall back to, not even a blank heading.
  const blank = run(["notes", "-rc.1", fixture("## \n\n### Fixes\n\n- x\n")]);
  assert.notEqual(blank.status, 0);
  assert.match(blank.stderr, /::error::.*has no '## -rc\.1' section/);
});

// The release fails on a tag whose version has no notes, so a bump without them fails here first.
test("the real release notes have usable sections for the workspace version and 2.0.0 / rc tags", () => {
  const cargo = fs.readFileSync(new URL("../Cargo.toml", import.meta.url), "utf8");
  const version = cargo.match(/^version = "([^"]+)"/m)?.[1];
  assert.ok(version, "no workspace version in Cargo.toml");
  for (const v of [version, "2.0.0", "2.0.0-rc.1"]) {
    const r = run(["notes", v, realNotes]);
    assert.equal(r.status, 0, `${v}: ${r.stderr}`);
  }
});

const bundles = [
  "mkv-anime-batch_2.0.0_amd64.deb",
  "mkv-anime-batch-2.0.0-1.x86_64.rpm",
  "mkv-anime-batch-2.0.0-x86_64.AppImage",
];
const bundleDir = names => {
  const dir = fs.mkdtempSync(path.join(tmp, "bundles-"));
  for (const n of names) fs.writeFileSync(path.join(dir, n), "");
  return dir;
};

test("page names the version's Slint Linux bundles, library floor and Slint badge without WebKitGTK", () => {
  const r = run(["page", "2.0.0", bundleDir(bundles), fixture(NOTES)]);
  assert.equal(r.status, 0, r.stderr);
  for (const n of bundles) assert.ok(r.stdout.includes(`| \`${n}\` |`), n);
  assert.ok(r.stdout.includes("\n## Features\n"));
  assert.ok(r.stdout.includes("Ubuntu 24.04"));
  assert.ok(r.stdout.includes("`glibc` 2.39+"));
  assert.ok(r.stdout.includes("harfbuzz"));
  assert.ok(r.stdout.includes("https://raw.githubusercontent.com/slint-ui/slint/v1.19.0/logo/MadeWithSlint-logo-whitebg.png"));
  assert.ok(r.stdout.includes("](https://slint.dev)"));
  assert.ok(r.stdout.includes("https://github.com/slint-ui/slint/blob/v1.19.0/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md"));
  assert.ok(!r.stdout.includes("APPIMAGE-RUNTIME.txt"));
  assert.ok(!r.stdout.includes("WebKitGTK"));
  assert.ok(!r.stdout.includes("WebView2"));
  assert.ok(!r.stdout.includes("libwebkit2gtk"));
  assert.ok(!r.stdout.includes("RHEL"));
});

test("page fails when a bundle is missing", () => {
  const r = run(["page", "2.0.0", bundleDir(bundles.slice(0, 2)), fixture(NOTES)]);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /::error::expected bundle .*\.AppImage is missing/);
});

// check runs against a fixture repo: a copy of this script under scripts/, a Cargo.toml at
// `version`, notes for it, and an origin that is the repo itself, so ls-remote sees its tags.
const git = (cwd, ...args) => {
  const r = spawnSync("git", args, {
    cwd,
    encoding: "utf8",
    env: {
      ...process.env,
      GIT_CONFIG_NOSYSTEM: "1",
      GIT_CONFIG_GLOBAL: "/dev/null",
      GIT_AUTHOR_NAME: "t",
      GIT_AUTHOR_EMAIL: "t@example.com",
      GIT_COMMITTER_NAME: "t",
      GIT_COMMITTER_EMAIL: "t@example.com",
    },
  });
  assert.equal(r.status, 0, r.stderr);
  return r.stdout.trim();
};
const repo = (version, notes = `## ${version}\n\n### Fixes\n\n- x\n`) => {
  const dir = fs.mkdtempSync(path.join(tmp, "repo-"));
  fs.mkdirSync(path.join(dir, "scripts"));
  fs.mkdirSync(path.join(dir, "docs"));
  fs.copyFileSync(script, path.join(dir, "scripts", "release-body.sh"));
  fs.writeFileSync(path.join(dir, "Cargo.toml"), `[workspace.package]\nversion = "${version}"\n`);
  fs.writeFileSync(path.join(dir, "docs", "release-notes.md"), notes);
  git(dir, "init", "-q", "-b", "main");
  git(dir, "remote", "add", "origin", dir);
  git(dir, "add", ".");
  git(dir, "commit", "-q", "-m", "a");
  const tagged = git(dir, "rev-parse", "HEAD");
  git(dir, "commit", "-q", "--allow-empty", "-m", "b");
  return { dir, tagged, head: git(dir, "rev-parse", "HEAD") };
};
const check = (dir, tag, sha) =>
  spawnSync("bash", [path.join(dir, "scripts", "release-body.sh"), "check", tag, sha], {
    encoding: "utf8",
  });

for (const kind of ["lightweight", "annotated"]) {
  test(`check passes only at the commit an existing ${kind} tag peels to`, () => {
    const { dir, tagged, head } = repo("2.0.0");
    git(dir, "tag", ...(kind === "annotated" ? ["-a", "-m", "v2.0.0"] : []), "v2.0.0", tagged);
    const ok = check(dir, "v2.0.0", tagged);
    assert.equal(ok.status, 0, ok.stderr);
    assert.equal(ok.stdout, "prerelease=false\n");
    const bad = check(dir, "v2.0.0", head);
    assert.notEqual(bad.status, 0);
    assert.match(bad.stderr, new RegExp(`::error::tag v2\\.0\\.0 points at ${tagged}, not at the built commit ${head}`));
  });
}

test("check passes when the tag does not exist yet", () => {
  const { dir, head } = repo("2.0.0");
  const r = check(dir, "v2.0.0", head);
  assert.equal(r.status, 0, r.stderr);
});

test("check derives prerelease from a '-' in the version", () => {
  for (const [version, pre] of [["1.2.0", false], ["1.2.0-rc.1", true]]) {
    const { dir, head } = repo(version);
    const r = check(dir, `v${version}`, head);
    assert.equal(r.status, 0, r.stderr);
    assert.equal(r.stdout, `prerelease=${pre}\n`, version);
  }
});

test("check refuses a malformed tag before reading anything", () => {
  const { dir, head } = repo("2.0.0");
  for (const tag of ["2.0.0", "v2.0.0\n::warning::x", "v"]) {
    const r = check(dir, tag, head);
    assert.notEqual(r.status, 0);
    assert.equal(r.stderr, "::error::the release tag is not of the form v<version>\n");
  }
});

test("check refuses a tag that differs from the workspace version", () => {
  const { dir, head } = repo("2.0.0");
  fs.appendFileSync(path.join(dir, "docs", "release-notes.md"), "\n## 2.0.1\n\n### Fixes\n\n- y\n");
  const r = check(dir, "v2.0.1", head);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /::error::tag v2\.0\.1 does not match the workspace version 2\.0\.0/);
});

// The notes check is what stops a release with no page before either build starts.
for (const [what, notes, error] of [
  ["no section", "## 1.9.0\n\n### Fixes\n\n- x\n", /::error::docs\/release-notes\.md has no '## 2\.0\.0' section/],
  ["only Downloads", "## 2.0.0\n\nIntro.\n\n### Downloads\n\n| a |\n", /::error::'## 2\.0\.0' in docs\/release-notes\.md has no notes/],
]) {
  test(`check refuses a version whose notes have ${what}`, () => {
    const { dir, head } = repo("2.0.0", notes);
    const r = check(dir, "v2.0.0", head);
    assert.notEqual(r.status, 0);
    assert.match(r.stderr, error);
  });
}

test("page and check accept a pre-release tag using the base version section", () => {
  const rcBundles = [
    "mkv-anime-batch_2.0.0-rc.1_amd64.deb",
    "mkv-anime-batch-2.0.0-rc.1-1.x86_64.rpm",
    "mkv-anime-batch-2.0.0-rc.1-x86_64.AppImage",
  ];
  const p = run(["page", "2.0.0-rc.1", bundleDir(rcBundles), fixture(NOTES)]);
  assert.equal(p.status, 0, p.stderr);
  for (const n of rcBundles) assert.ok(p.stdout.includes(`| \`${n}\` |`), n);
  assert.ok(p.stdout.includes("\n## Features\n"));

  const { dir, head } = repo("2.0.0-rc.1", "## 2.0.0\n\n### Features\n\n- x\n");
  const c = check(dir, "v2.0.0-rc.1", head);
  assert.equal(c.status, 0, c.stderr);
  assert.equal(c.stdout, "prerelease=true\n");
});

test("check passes an rc tag and its release tag on one commit at the release version", () => {
  const { dir, tagged } = repo("2.0.0", "## 2.0.0\n\n### Fixes\n\n- x\n\n## 2.0.1\n\n### Fixes\n\n- y\n");
  git(dir, "tag", "v2.0.0-rc.1", tagged);
  git(dir, "tag", "v2.0.0", tagged);
  assert.equal(check(dir, "v2.0.0-rc.1", tagged).stdout, "prerelease=true\n");
  assert.equal(check(dir, "v2.0.0", tagged).stdout, "prerelease=false\n");
  const other = check(dir, "v2.0.1-rc.1", tagged);
  assert.notEqual(other.status, 0);
  assert.match(other.stderr, /::error::tag v2\.0\.1-rc\.1 does not match the workspace version 2\.0\.0/);
});

test("check accepts an rc.N tag on the release version", () => {
  const { dir, head } = repo("2.0.0");
  for (const tag of ["v2.0.0-rc.0", "v2.0.0-rc.12"]) {
    const r = check(dir, tag, head);
    assert.equal(r.status, 0, `${tag}: ${r.stderr}`);
    assert.equal(r.stdout, "prerelease=true\n", tag);
  }
});

test("check refuses a workspace pre-release version with a '-' inside its pre-release", () => {
  const exact = repo("2.1.0-beta-1");
  const r = check(exact.dir, "v2.1.0-beta-1", exact.head);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /::error::tag v2\.1\.0-beta-1 has a '-' inside its pre-release/);
  // A dotted one passes on its own version.
  const dotted = repo("2.1.0-beta.1");
  assert.equal(check(dotted.dir, "v2.1.0-beta.1", dotted.head).stdout, "prerelease=true\n");
});

test("check refuses build metadata, as GitHub renames a '+' in asset names", () => {
  for (const version of ["2.0.0+build", "2.0.0-rc.1+build.7"]) {
    const { dir, head } = repo(version);
    const r = check(dir, `v${version}`, head);
    assert.notEqual(r.status, 0, version);
    assert.match(r.stderr, /::error::tag v\S+ has build metadata \('\+'\)/, version);
  }
});

test("check reads the workspace version's dots literally", () => {
  const { dir, head } = repo("2.0.0", "## 2.0.0\n\n### Fixes\n\n- x\n\n## 2x0x0\n\n### Fixes\n\n- y\n");
  const r = check(dir, "v2x0x0-rc.1", head);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /does not match the workspace version 2\.0\.0/);
});

test("check reads the workspace version whole, so a longer version does not end in it", () => {
  const { dir, head } = repo("2.0.0", "## 2.0.0\n\n### Fixes\n\n- x\n\n## 12.0.0\n\n### Fixes\n\n- y\n");
  const r = check(dir, "v12.0.0-rc.1", head);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /tag v12\.0\.0-rc\.1 does not match the workspace version 2\.0\.0/);
});

test("check gives a pre-release fallback only to a plain release workspace version", () => {
  for (const [version, tag] of [["2.0.0-rc.1", "v2.0.0-rc.1-rc.2"]]) {
    const notes = `## ${version}\n\n### Fixes\n\n- x\n\n## ${tag.slice(1)}\n\n### Fixes\n\n- y\n`;
    const { dir, head } = repo(version, notes);
    const r = check(dir, tag, head);
    assert.notEqual(r.status, 0, `${tag} on ${version}`);
    assert.match(r.stderr, /does not match the workspace version/, tag);
  }
});

test("check fails closed when Cargo.toml has no workspace version", () => {
  const { dir, head } = repo("2.0.0");
  fs.writeFileSync(path.join(dir, "Cargo.toml"), "[workspace]\n");
  const r = check(dir, "v2.0.0", head);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /::error::could not read the workspace version from Cargo\.toml/);
});

test("check refuses any tag on the release version but rc.N, as rpm would confuse other spellings", () => {
  const { dir, head } = repo("2.0.0", "## 2.0.0\n\n### Fixes\n\n- x\n\n## 2.0.0+build.7\n\n### Fixes\n\n- y\n");
  for (const tag of ["v2.0.0-", "v2.0.0-rc.01", "v2.0.0-rc..1",
    "v2.0.0-rc1", "v2.0.0-rc-1", "v2.0.0-rc.1.alpha2", "v2.0.0-01a", "v2.0.0-beta.1"]) {
    const r = check(dir, tag, head);
    assert.notEqual(r.status, 0, tag);
    assert.match(r.stderr, /does not match the workspace version 2\.0\.0/, tag);
  }
});

test("check fails closed when origin cannot be listed", () => {
  const { dir, head } = repo("2.0.0");
  git(dir, "remote", "set-url", "origin", path.join(dir, "missing"));
  const r = check(dir, "v2.0.0", head);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /::error::could not list tag v2\.0\.0 on origin/);
});
