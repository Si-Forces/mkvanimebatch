// Mechanically enforced workspace invariants (M1-M4, M6).
// Runs in CI `script-tests`, `pre-push`, and `jj gpush` via `node --test scripts/*.test.js`.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync, spawnSync } from "node:child_process";

function resolveRepoRoot(entryArg, metaFilename) {
  const fallback = path.resolve(path.dirname(metaFilename), "..");
  if (!entryArg) return fallback;
  const resolvedEntry = path.resolve(entryArg);
  if (!fs.lstatSync(resolvedEntry, { throwIfNoEntry: false })) {
    return fallback;
  }
  if (fs.realpathSync(resolvedEntry) === fs.realpathSync(metaFilename)) {
    return path.resolve(path.dirname(resolvedEntry), "..");
  }
  return fallback;
}

const ROOT = resolveRepoRoot(process.argv[1], import.meta.filename);

function readUtf8(relPath) {
  return fs.readFileSync(path.join(ROOT, relPath), "utf8");
}

function assertCheckedDir(absDir, label) {
  const stat = fs.lstatSync(absDir);
  if (stat.isSymbolicLink()) {
    assert.fail(`unexpected symlink in checked source tree: ${label}`);
  }
  if (!stat.isDirectory()) {
    assert.fail(`expected directory in checked source tree: ${label}`);
  }
}

function assertNoSymlinkDir(baseDir, relDir) {
  const segments = relDir.split("/").filter(Boolean);
  let cur = baseDir;
  let shown = "";
  for (const seg of segments) {
    cur = path.join(cur, seg);
    shown = shown ? `${shown}/${seg}` : seg;
    assertCheckedDir(cur, shown);
  }
  return cur;
}

function listFilesRecursive(absDir, relPrefix = "") {
  const results = [];
  for (const entry of fs.readdirSync(absDir, { withFileTypes: true })) {
    const rel = relPrefix ? `${relPrefix}/${entry.name}` : entry.name;
    const abs = path.join(absDir, entry.name);
    if (entry.isSymbolicLink()) {
      assert.fail(`unexpected symlink in checked source tree: ${rel}`);
    } else if (entry.isDirectory()) {
      results.push(...listFilesRecursive(abs, rel));
    } else if (entry.isFile()) {
      results.push(rel);
    } else {
      assert.fail(`unexpected non-regular entry in checked source tree: ${rel}`);
    }
  }
  return results.sort();
}

function listCheckedTree(baseDir, relDir, relPrefix = "") {
  const absDir = assertNoSymlinkDir(baseDir, relDir);
  return listFilesRecursive(absDir, relPrefix);
}

function stripTomlComment(line) {
  let quote = null;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (quote === '"') {
      if (ch === "\\") {
        i++;
      } else if (ch === '"') {
        quote = null;
      }
    } else if (quote === "'") {
      if (ch === "'") {
        quote = null;
      }
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "#") {
      return line.slice(0, i);
    }
  }
  return line;
}

function parseTomlSections(text) {
  const sections = [];
  let current = { header: "", lines: [] };
  sections.push(current);
  for (const rawLine of text.split(/\r?\n/)) {
    const clean = stripTomlComment(rawLine).trim();
    if (!clean) continue;
    const headerMatch = clean.match(/^\[\[?([^\]]+)\]\]?$/);
    if (headerMatch) {
      current = { header: headerMatch[1].trim(), lines: [] };
      sections.push(current);
    } else {
      current.lines.push(clean);
    }
  }
  return sections;
}

function collectCrateManifestPaths(files) {
  return files.filter((f) => f.endsWith("/Cargo.toml")).sort();
}

// Strips Rust line comments, nested block comments, raw strings, normal strings, and char literals.
function stripRustCommentsAndStrings(src) {
  let out = "";
  let i = 0;
  const n = src.length;
  while (i < n) {
    const ch = src[i];
    const next = src[i + 1];

    // Line comment
    if (ch === "/" && next === "/") {
      i += 2;
      while (i < n && src[i] !== "\n") i++;
      continue;
    }

    // Nested block comment
    if (ch === "/" && next === "*") {
      let depth = 1;
      i += 2;
      while (i < n && depth > 0) {
        if (src[i] === "/" && src[i + 1] === "*") {
          depth++;
          i += 2;
        } else if (src[i] === "*" && src[i + 1] === "/") {
          depth--;
          i += 2;
        } else {
          if (src[i] === "\n") out += "\n";
          i++;
        }
      }
      out += " ";
      continue;
    }

    // Raw string literal: r"...", r#"..."#, br#"..."#, cr#"..."#
    if (
      (ch === "r" && (next === '"' || next === "#")) ||
      ((ch === "b" || ch === "c") &&
        next === "r" &&
        (src[i + 2] === '"' || src[i + 2] === "#"))
    ) {
      let j = ch === "r" ? i + 1 : i + 2;
      let hashes = 0;
      while (j < n && src[j] === "#") {
        hashes++;
        j++;
      }
      if (src[j] === '"') {
        j++;
        const closer = `"${"#".repeat(hashes)}`;
        const end = src.indexOf(closer, j);
        i = end === -1 ? n : end + closer.length;
        out += '""';
        continue;
      }
    }

    // Standard / byte / C string literal
    if (
      ch === '"' ||
      ((ch === "b" || ch === "c") && next === '"')
    ) {
      i += ch === '"' ? 1 : 2;
      while (i < n) {
        if (src[i] === "\\") {
          i += 2;
        } else if (src[i] === '"') {
          i++;
          break;
        } else {
          i++;
        }
      }
      out += '""';
      continue;
    }

    // Char literal (avoid lifetimes like `'a`)
    if (ch === "'" && i + 2 < n) {
      if (next === "\\" && i + 3 < n) {
        let j = i + 3;
        while (j < n && src[j] !== "'" && src[j] !== "\n") j++;
        if (src[j] === "'") {
          i = j + 1;
          out += "''";
          continue;
        }
      } else if (src[i + 2] === "'") {
        i += 3;
        out += "''";
        continue;
      }
    }

    out += ch;
    i++;
  }
  return out;
}

function repoFiles() {
  const buf = execFileSync(
    "git",
    ["ls-files", "-z", "--cached", "--others", "--exclude-standard"],
    { cwd: ROOT },
  );
  return buf
    .toString("utf8")
    .split("\0")
    .filter((f) => f && fs.lstatSync(path.join(ROOT, f), { throwIfNoEntry: false }));
}

// ── M1: unsafe_code lint policy & generated-only desktop-slint/ui ────────────

function checkUnsafeCodePolicy(rootCargoToml, memberManifests) {
  const rootSections = parseTomlSections(rootCargoToml);
  const wsRustLints = rootSections.find((s) => s.header === "workspace.lints.rust");
  assert.ok(
    wsRustLints && wsRustLints.lines.some((l) => /^unsafe_code\s*=\s*"forbid"$/.test(l)),
    'root Cargo.toml must set [workspace.lints.rust] unsafe_code = "forbid"',
  );
  assert.ok(Object.keys(memberManifests).length > 0, "expected crate Cargo.toml manifests in repository");

  for (const [manifestPath, content] of Object.entries(memberManifests)) {
    const sections = parseTomlSections(content);
    if (manifestPath === "desktop-slint/ui/Cargo.toml") {
      const rustLints = sections.find((s) => s.header === "lints.rust");
      assert.ok(
        rustLints && rustLints.lines.some((l) => /^unsafe_code\s*=\s*"deny"$/.test(l)),
        `${manifestPath} must set [lints.rust] unsafe_code = "deny" (ADR-0017)`,
      );
      continue;
    }
    const lints = sections.find((s) => s.header === "lints");
    assert.ok(
      lints && lints.lines.some((l) => /^workspace\s*=\s*true$/.test(l)),
      `${manifestPath} must inherit [lints] workspace = true (unsafe_code = "forbid")`,
    );
    const override = sections.find(
      (s) =>
        s.header === "lints.rust" &&
        s.lines.some((l) => /^unsafe_code\s*=/.test(l)),
    );
    assert.equal(
      override,
      undefined,
      `${manifestPath} must not override workspace unsafe_code = "forbid"`,
    );
  }
}

function checkSlintUiGeneratedOnly(rsFiles, libRsContent, buildRsContent) {
  assert.deepEqual(
    rsFiles,
    ["build.rs", "src/lib.rs"],
    `desktop-slint/ui/ must contain only build.rs and generated src/lib.rs, no hand-written Rust files (ADR-0017); found: ${rsFiles.join(", ")}`,
  );
  const stripped = stripRustCommentsAndStrings(libRsContent).trim();
  assert.equal(
    stripped,
    "slint::include_modules!();",
    "desktop-slint/ui/src/lib.rs must contain only slint::include_modules!(); (no hand-written code, ADR-0017)",
  );
  const strippedBuild = stripRustCommentsAndStrings(buildRsContent);
  assert.ok(
    !/\bunsafe\b/.test(strippedBuild) && !/\ballow\s*\([^)]*\bunsafe_code\b/.test(strippedBuild),
    "desktop-slint/ui/build.rs must not contain unsafe code or allow(unsafe_code) (ADR-0017)",
  );
}

test("M1: workspace enforces unsafe_code = forbid (deny + generated-only in desktop-slint/ui)", () => {
  const rsFiles = listCheckedTree(ROOT, "desktop-slint/ui").filter((f) => f.endsWith(".rs"));
  checkSlintUiGeneratedOnly(
    rsFiles,
    readUtf8("desktop-slint/ui/src/lib.rs"),
    readUtf8("desktop-slint/ui/build.rs"),
  );

  const rootCargo = readUtf8("Cargo.toml");
  const manifestPaths = collectCrateManifestPaths(repoFiles());
  const memberManifests = Object.fromEntries(
    manifestPaths.map((manifestPath) => [manifestPath, readUtf8(manifestPath)]),
  );
  checkUnsafeCodePolicy(rootCargo, memberManifests);
});

// ── M2: panic = "unwind" across all Cargo profiles ───────────────────────────

const TOML_KEY_PANIC = '(?:"panic"|\'panic\'|\\bpanic\\b)';
const TOML_KEY_PROFILE = '(?:"profile"|\'profile\'|\\bprofile\\b)';
const TOML_SEG = '(?:[A-Za-z0-9_-]+|"[^"]+"|\'[^\']+\')';
const IN_PROFILE_PANIC_RE = new RegExp(`(?:^|[\\s.{,])${TOML_KEY_PANIC}\\s*=\\s*["']([^"']+)["']`);
const DOTTED_PROFILE_PANIC_RE = new RegExp(
  `(?:^|[\\s{,])${TOML_KEY_PROFILE}\\s*\\.\\s*${TOML_SEG}\\s*\\.\\s*${TOML_KEY_PANIC}\\s*=\\s*["']([^"']+)["']`,
);
const INLINE_PROFILE_PANIC_RE = new RegExp(
  `(?:^|[\\s{,])${TOML_KEY_PROFILE}\\s*\\.\\s*${TOML_SEG}\\s*=\\s*\\{[^}]*${TOML_KEY_PANIC}\\s*=\\s*["']([^"']+)["']`,
);

function checkPanicUnwindPolicy(manifests) {
  for (const [manifestPath, content] of Object.entries(manifests)) {
    const sections = parseTomlSections(content);
    for (const section of sections) {
      const firstSeg = section.header.split(".")[0].trim().replace(/^["']|["']$/g, "");
      const inProfile = firstSeg === "profile";
      for (const line of section.lines) {
        const m = inProfile
          ? line.match(IN_PROFILE_PANIC_RE)
          : line.match(DOTTED_PROFILE_PANIC_RE) || line.match(INLINE_PROFILE_PANIC_RE);
        if (m && m[1] !== "unwind") {
          assert.fail(
            `${manifestPath} sets panic = "${m[1]}"; keep panic = "unwind" so engine workers and the desktop bridge isolate item panics as JoinErrors`,
          );
        }
      }
    }
  }
}

function collectCargoConfigPaths(files) {
  return files.filter(
    (f) =>
      f === "Cargo.toml" ||
      f.endsWith("/Cargo.toml") ||
      f === ".cargo/config.toml" ||
      f === ".cargo/config" ||
      f.endsWith("/.cargo/config.toml") ||
      f.endsWith("/.cargo/config"),
  );
}

test('M2: all Cargo profiles keep panic = "unwind" for item panic isolation', () => {
  const cargoConfigs = collectCargoConfigPaths(repoFiles());
  const manifests = Object.fromEntries(cargoConfigs.map((f) => [f, readUtf8(f)]));
  checkPanicUnwindPolicy(manifests);
});

// ── M3: No Python / no Node toolchain or JS bundler (ADR-0010) ───────────────

const FORBIDDEN_FILENAMES = new Set([
  "package.json",
  "package-lock.json",
  "npm-shrinkwrap.json",
  "pnpm-lock.yaml",
  "pnpm-workspace.yaml",
  "yarn.lock",
  "bun.lock",
  "bun.lockb",
  "tsconfig.json",
  "pyproject.toml",
  "requirements.txt",
  "setup.py",
  "setup.cfg",
  "pipfile",
  "pipfile.lock",
  "poetry.lock",
  "uv.lock",
]);

const FORBIDDEN_PATTERNS = [
  /\.pyi?$/i,
  /^requirements[-.].+\.txt$/i,
  /^(vite|webpack|rollup|babel|parcel)\.config\./i,
  /^\.babelrc/i,
  /^esbuild\.(config\.|mjs$|cjs$|js$)/i,
];

function checkNoPythonOrNodeToolchain(files) {
  const violations = [];
  for (const file of files) {
    const base = path.basename(file);
    const lower = base.toLowerCase();
    if (
      FORBIDDEN_FILENAMES.has(lower) ||
      FORBIDDEN_PATTERNS.some((re) => re.test(base))
    ) {
      violations.push(file);
    }
  }
  assert.deepEqual(
    violations,
    [],
    `ADR-0010 forbids Python and Node toolchains/bundlers in this repo; found: ${violations.join(", ")}`,
  );
}

test("M3: repository contains no Python or Node toolchain/bundler files (ADR-0010)", () => {
  checkNoPythonOrNodeToolchain(repoFiles());
});

// ── M4: Full script JS syntax check ──────────────────────────────────────────

function syntaxCheckJs(relPath, content) {
  const res = spawnSync(
    process.execPath,
    ["--check", "--input-type=module"],
    { input: content, encoding: "utf8" },
  );
  assert.equal(
    res.status,
    0,
    `node --check --input-type=module failed for ${relPath}:\n${res.stderr}`,
  );
}

test("M4: all script JS files pass node --check as ES modules", () => {
  const scriptJs = listCheckedTree(ROOT, "scripts", "scripts").filter((f) =>
    f.endsWith(".js"),
  );
  assert.ok(scriptJs.length > 0, "expected JS files under scripts/");
  for (const relPath of scriptJs) {
    syntaxCheckJs(relPath, readUtf8(relPath));
  }
});

// ── M6: mkv-core routes all external tools through MediaToolRunner + kill_on_drop ─

function checkMkvCoreMediaToolBoundary(coreSrcFiles) {
  assert.ok(
    Object.hasOwn(coreSrcFiles, "media_tool.rs"),
    "crates/mkv-core/src/media_tool.rs must exist to enforce MediaToolRunner kill_on_drop(true)",
  );
  const directSpawns = [];
  for (const [relPath, content] of Object.entries(coreSrcFiles)) {
    const stripped = stripRustCommentsAndStrings(content);
    if (relPath === "media_tool.rs") {
      const cfgTestIdx = stripped.search(/#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\](?:\s*#\s*\[[^\]]*\])*\s*(?:pub(?:\s*\([^)]*\))?\s+)?mod\b/);
      const prodCode = cfgTestIdx === -1 ? stripped : stripped.slice(0, cfgTestIdx);
      assert.match(
        prodCode,
        /\bkill_on_drop\s*\(\s*true\s*\)/,
        "crates/mkv-core/src/media_tool.rs must set kill_on_drop(true) in production code so cancelling drops child processes",
      );
      continue;
    }
    if (
      /\bCommand\s*::\s*new\b/.test(stripped) ||
      /\bprocess\s*::\s*Command\b/.test(stripped) ||
      /\bprocess\s*::\s*\{[^}]*\bCommand\b/.test(stripped)
    ) {
      directSpawns.push(relPath);
    }
  }
  assert.deepEqual(
    directSpawns,
    [],
    `crates/mkv-core/src/ must route external tool spawning through MediaToolRunner (media_tool.rs); found direct Command usage in: ${directSpawns.join(", ")}`,
  );
}

test("M6: crates/mkv-core/src spawns external tools only via MediaToolRunner with kill_on_drop(true)", () => {
  const rsFiles = listCheckedTree(ROOT, "crates/mkv-core/src").filter((f) => f.endsWith(".rs"));
  const contents = Object.fromEntries(
    rsFiles.map((f) => [f, readUtf8(`crates/mkv-core/src/${f}`)]),
  );
  checkMkvCoreMediaToolBoundary(contents);
});

// ── Self-checks: verify every guard above bites on deliberate violations ─────

test("self-check: tree walker and repo-root resolution fail closed on symlinks", () => {
  // Fail-closed directory walker: reject child, root, and ancestor symlinks in checked source trees
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mkv-invariants-"));
  try {
    const realDir = path.join(tmpDir, "real-pkg", "src");
    fs.mkdirSync(realDir, { recursive: true });
    const realFile = path.join(realDir, "lib.rs");
    fs.writeFileSync(realFile, "fn main() {}\n");
    const childTree = path.join(tmpDir, "child-tree");
    fs.mkdirSync(childTree);
    const otherFile = path.join(tmpDir, "other-repo", "scripts", "other.test.js");
    fs.mkdirSync(path.dirname(otherFile), { recursive: true });
    fs.writeFileSync(otherFile, "// other\n");
    const invokingRepo = path.join(tmpDir, "invoking-repo");
    fs.mkdirSync(invokingRepo);
    const danglingEntry = path.join(tmpDir, "dangling.test.js");
    let createdSymlink = true;
    try {
      fs.symlinkSync(realFile, path.join(childTree, "linked.rs"));
      fs.symlinkSync(realDir, path.join(tmpDir, "linked-src"), "dir");
      fs.symlinkSync(path.join(tmpDir, "real-pkg"), path.join(tmpDir, "linked-pkg"), "dir");
      fs.symlinkSync(realDir, path.join(invokingRepo, "scripts"), "dir");
      fs.symlinkSync(path.join(tmpDir, "no-such-target.js"), danglingEntry);
    } catch (err) {
      if (process.platform === "win32" && err.code === "EPERM") {
        createdSymlink = false;
      } else {
        throw err;
      }
    }
    if (createdSymlink) {
      assert.throws(() => listCheckedTree(tmpDir, "child-tree"), /unexpected symlink/);
      assert.throws(() => listCheckedTree(tmpDir, "linked-src"), /unexpected symlink/);
      assert.throws(() => listCheckedTree(tmpDir, "linked-pkg/src"), /unexpected symlink/);
      const linkedRoot = resolveRepoRoot(path.join(invokingRepo, "scripts", "lib.rs"), realFile);
      assert.equal(linkedRoot, invokingRepo);
      assert.throws(() => listCheckedTree(linkedRoot, "scripts", "scripts"), /unexpected symlink/);
      assert.throws(() => resolveRepoRoot(danglingEntry, realFile), /ENOENT/);
    }
    assert.equal(resolveRepoRoot(undefined, realFile), path.join(tmpDir, "real-pkg"));
    assert.equal(
      resolveRepoRoot(path.join(tmpDir, "missing.js"), realFile),
      path.join(tmpDir, "real-pkg"),
    );
    assert.equal(resolveRepoRoot(otherFile, realFile), path.join(tmpDir, "real-pkg"));
    assert.throws(() => listCheckedTree(tmpDir, "real-pkg/src/lib.rs"), /expected directory/);
    assert.deepEqual(listCheckedTree(tmpDir, "real-pkg/src"), ["lib.rs"]);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("self-check: M1 guard rejects unsafe_code and desktop-slint/ui violations", () => {
  // M1: manifest discovery (incl. unlisted crates & glob workspaces), root lint, member inherit, desktop-slint/ui deny, generated-only
  const globFixtureFiles = {
    "Cargo.toml": '[workspace]\nmembers = ["crates/*"]\n[workspace.lints.rust]\nunsafe_code = "forbid"\n',
    "crates/mkv-core/Cargo.toml": "[lints]\nworkspace = true\n",
    "extra/unlisted/Cargo.toml": '[package]\nname = "unlisted"\n',
    "README.md": "# docs\n",
  };
  const discoveredManifests = collectCrateManifestPaths(Object.keys(globFixtureFiles));
  assert.deepEqual(discoveredManifests, ["crates/mkv-core/Cargo.toml", "extra/unlisted/Cargo.toml"]);
  const validRoot = globFixtureFiles["Cargo.toml"];
  assert.throws(() => checkUnsafeCodePolicy("[workspace]\n", {}), /root Cargo\.toml must set/);
  assert.throws(
    () => checkUnsafeCodePolicy('[workspace.lints.rust]\nunsafe_code = "deny"\n', {}),
    /root Cargo\.toml must set/,
  );
  assert.throws(() => checkUnsafeCodePolicy(validRoot, {}), /expected crate Cargo\.toml manifests/);
  assert.throws(() =>
    checkUnsafeCodePolicy(validRoot, { "crates/mkv-core/Cargo.toml": '[package]\nname = "mkv-core"\n' }),
  );
  assert.throws(
    () =>
      checkUnsafeCodePolicy(
        validRoot,
        Object.fromEntries(discoveredManifests.map((f) => [f, globFixtureFiles[f]])),
      ),
    /extra\/unlisted\/Cargo\.toml/,
  );
  assert.throws(() =>
    checkUnsafeCodePolicy(validRoot, {
      "crates/mkv-core/Cargo.toml": '[lints]\nworkspace = true\n[lints.rust]\nunsafe_code = "allow"\n',
    }),
  );
  assert.throws(() =>
    checkUnsafeCodePolicy(validRoot, {
      "desktop-slint/ui/Cargo.toml": '[lints.rust]\nunsafe_code = "allow"\n',
    }),
  );
  const cleanBuildRs = "fn main() {}\n";
  assert.throws(() =>
    checkSlintUiGeneratedOnly(["build.rs", "examples/hand.rs", "src/lib.rs"], "slint::include_modules!();", cleanBuildRs),
  );
  assert.throws(() =>
    checkSlintUiGeneratedOnly(["build.rs", "src/lib.rs", "tests/hand.rs"], "slint::include_modules!();", cleanBuildRs),
  );
  assert.throws(() =>
    checkSlintUiGeneratedOnly(["build.rs", "src/lib.rs"], "slint::include_modules!();\npub fn hand() {}\n", cleanBuildRs),
  );
  assert.throws(
    () => checkSlintUiGeneratedOnly(["build.rs", "src/lib.rs"], "slint::include_modules!();", "fn main() { unsafe {} }\n"),
    /build\.rs must not contain unsafe/,
  );
  assert.throws(
    () =>
      checkSlintUiGeneratedOnly(
        ["build.rs", "src/lib.rs"],
        "slint::include_modules!();",
        "#![allow(unsafe_code)]\nfn main() {}\n",
      ),
    /build\.rs must not contain unsafe/,
  );
});

test('self-check: M2 guard rejects panic = "abort" in any profile', () => {
  // M2: panic = "abort" across table, quoted keys, nested [profile], dotted key, inline table, and .cargo/config(.toml)
  assert.deepEqual(
    collectCargoConfigPaths([
      "Cargo.toml",
      "crates/mkv-core/Cargo.toml",
      ".cargo/config.toml",
      ".cargo/config",
      "desktop-slint/.cargo/config.toml",
      "desktop-slint/.cargo/config",
      "README.md",
    ]),
    [
      "Cargo.toml",
      "crates/mkv-core/Cargo.toml",
      ".cargo/config.toml",
      ".cargo/config",
      "desktop-slint/.cargo/config.toml",
      "desktop-slint/.cargo/config",
    ],
  );
  for (const [manifest, body] of [
    ["Cargo.toml", '[profile.release]\npanic = "abort"\n'],
    ["Cargo.toml", '[profile.release]\n"panic" = "abort"\n'],
    ["Cargo.toml", '["profile".release]\n\'panic\' = \'abort\'\n'],
    ["Cargo.toml", '[profile]\nrelease.panic = "abort"\n'],
    ["Cargo.toml", '[profile]\nrelease = { panic = "abort" }\n'],
    ["Cargo.toml", 'profile.release.panic = "abort"\n'],
    ["Cargo.toml", 'profile.release = { "panic" = "abort" }\n'],
    [".cargo/config.toml", '[profile.release]\npanic = "abort"\n'],
  ]) {
    assert.throws(() => checkPanicUnwindPolicy({ [manifest]: body }), `${manifest}: ${body}`);
  }
  assert.doesNotThrow(() =>
    checkPanicUnwindPolicy({
      "Cargo.toml": '[profile.release]\npanic = "unwind"\n[profile]\ndev.panic = "unwind"\n',
    }),
  );
  // A [[array-of-tables]] header ends the profile table above it.
  assert.doesNotThrow(() =>
    checkPanicUnwindPolicy({
      "Cargo.toml": '[profile.release]\nlto = true\n[[bench]]\nname = "b"\npanic = "abort"\n',
    }),
  );
});

test("self-check: M3 guard rejects Python/Node toolchain files", () => {
  // M3: every Python & Node toolchain filename/pattern branch
  for (const bad of [
    "scripts/helper.py",
    "desktop-slint/ui/package.json",
    "vite.config.js",
    "pyproject.toml",
    "requirements-dev.txt",
    ".babelrc.json",
    "esbuild.config.mjs",
  ]) {
    assert.throws(() => checkNoPythonOrNodeToolchain([bad]), bad);
  }
});

test("self-check: M4 guard rejects JS module syntax errors", () => {
  assert.throws(() => syntaxCheckJs("bad.js", "const = ;\n"));
  assert.doesNotThrow(() => syntaxCheckJs("good.js", "export const x = 1;\n"));
});

test("self-check: M6 guard rejects direct Command spawns outside MediaToolRunner", () => {
  // M6: stripRustCommentsAndStrings branches + Command::new, process::Command, grouped import, missing/test-only media_tool.rs
  const stripped = stripRustCommentsAndStrings(
    [
      '// Command::new("line")',
      '/* outer /* Command::new("nested") */ still comment */',
      'let s = "escaped \\" Command::new(\\"str\\")";',
      'let r = r#"Command::new("raw")"#;',
      "let c = '\"'; let b = '\\\\'; fn f<'a>(x: &'a str) -> &'a str { x }",
      "let q = matches!(c, '\\''|'\"'); Command::new(\"after-escaped-quote\")",
    ].join("\n"),
  );
  assert.equal(
    stripped.match(/Command::new/g)?.length,
    1,
    `comments/strings leaked, or code after '\\'' swallowed: ${stripped}`,
  );
  assert.match(stripped, /fn f<'a>\(x: &'a str\)/);

  assert.throws(() =>
    checkMkvCoreMediaToolBoundary({
      "remux.rs": "fn ok() {}",
    }),
  );
  assert.throws(() =>
    checkMkvCoreMediaToolBoundary({
      "media_tool.rs": "cmd.kill_on_drop(true);",
      "remux.rs": 'let _ = Command::new("ffmpeg");',
    }),
  );
  assert.throws(() =>
    checkMkvCoreMediaToolBoundary({
      "media_tool.rs": "cmd.kill_on_drop(true);",
      "remux.rs": "use std::process::Command;",
    }),
  );
  assert.throws(() =>
    checkMkvCoreMediaToolBoundary({
      "media_tool.rs": "cmd.kill_on_drop(true);",
      "remux.rs": "use tokio::process::{Command as ToolCommand, Child};",
    }),
  );
  assert.throws(() =>
    checkMkvCoreMediaToolBoundary({
      "media_tool.rs": 'fn run() {}\n#[cfg(test)]\nmod tests { fn t() { cmd.kill_on_drop(true); } }',
    }),
  );
  assert.throws(() =>
    checkMkvCoreMediaToolBoundary({
      "media_tool.rs":
        'fn run() {}\n#[cfg(test)]\n#[allow(dead_code)]\npub(crate) mod tests { fn t() { cmd.kill_on_drop(true); } }',
    }),
  );
  // A cfg(test) item above the runner does not hide its production kill_on_drop.
  checkMkvCoreMediaToolBoundary({
    "media_tool.rs": "#[cfg(test)]\nuse x::y;\nfn run() { cmd.kill_on_drop(true); }",
  });
});
