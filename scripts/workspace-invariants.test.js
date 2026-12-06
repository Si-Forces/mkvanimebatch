// Mechanically enforced workspace invariants (M1-M4, M6).
// Runs in CI `ui-tests`, `pre-push`, and `jj gpush` via `node --test scripts/*.test.js`.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import vm from "node:vm";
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

const FORBIDDEN_BUILD_HOOK_RE =
  /\b(?:node|npm|npx|pnpm|yarn|bun|bunx|vite|webpack|rollup|esbuild|parcel|babel|tsc|py|python|python3|pip|pip3|uv|poetry)\b/i;

const TAURI_CONFIG_RE =
  /^desktop-tauri\/src-tauri\/tauri(?:\.[^/]+)?(?:\.conf\.json5?|\.toml)$/i;
const TAURI_JSON_CONFIG_RE =
  /^desktop-tauri\/src-tauri\/tauri(?:\.[^/]+)?\.conf\.json$/;

function collectTauriConfigPaths(files) {
  return files.filter((f) => TAURI_CONFIG_RE.test(f));
}

const TAURI_BUILD_HOOK_KEYS = [
  "beforeBuildCommand",
  "before-build-command",
  "beforeDevCommand",
  "before-dev-command",
  "beforeBundleCommand",
  "before-bundle-command",
];

function checkTauriBuildConfigs(tauriConfs) {
  assert.ok(
    Object.hasOwn(tauriConfs, "desktop-tauri/src-tauri/tauri.conf.json"),
    "desktop-tauri/src-tauri/tauri.conf.json must be checked for build hooks (ADR-0010)",
  );
  for (const [confPath, tauriConfText] of Object.entries(tauriConfs)) {
    if (!TAURI_JSON_CONFIG_RE.test(confPath)) {
      assert.fail(
        `${confPath} uses an unchecked Tauri config format; keep Tauri configs as JSON (*.conf.json) so ADR-0010 build-hook checks cover them`,
      );
    }
    const conf = JSON.parse(tauriConfText);
    const build = conf.build ?? {};
    for (const hookKey of TAURI_BUILD_HOOK_KEYS) {
      const raw = build[hookKey];
      const cmd = typeof raw === "string" ? raw : typeof raw?.script === "string" ? raw.script : "";
      if (cmd && FORBIDDEN_BUILD_HOOK_RE.test(cmd)) {
        assert.fail(
          `${confPath} build.${hookKey} invokes a forbidden bundler/interpreter/package-manager command (ADR-0010): ${cmd}`,
        );
      }
    }
  }
}

test("M3: repository contains no Python or Node toolchain/bundler files or Tauri build hooks (ADR-0010)", () => {
  const files = repoFiles();
  checkNoPythonOrNodeToolchain(files);
  const tauriConfs = Object.fromEntries(
    collectTauriConfigPaths(files).map((f) => [f, readUtf8(f)]),
  );
  checkTauriBuildConfigs(tauriConfs);
});

// ── M4: Classic vs ES-module script loading, full JS syntax check & hook sync ─

function parseHtmlAttrs(attrText) {
  const attrs = new Map();
  const re = /([A-Za-z_:][\w:.-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
  for (const m of attrText.matchAll(re)) {
    const name = m[1].toLowerCase();
    const value = m[2] ?? m[3] ?? m[4] ?? "";
    attrs.set(name, value);
  }
  return attrs;
}

function stripHtmlComments(html) {
  return html.replace(/<!--[\s\S]*?-->/g, "");
}

// A tag's attribute text up to its closing '>', skipping any '>' inside quoted values.
const TAG_ATTRS = String.raw`((?:[^>"']|"[^"]*"|'[^']*')*)`;

function parseUiScriptTags(html) {
  const scripts = [];
  for (const m of html.matchAll(new RegExp(String.raw`<script\b${TAG_ATTRS}>`, "gi"))) {
    const attrs = parseHtmlAttrs(m[1]);
    const src = attrs.get("src");
    if (!src) continue;
    scripts.push({
      attrs,
      index: m.index,
      repoPath: path.posix.normalize(`desktop-tauri/ui/${src}`),
      type: (attrs.get("type") ?? "").trim().toLowerCase(),
    });
  }
  return scripts;
}

function extractClassicUiScripts(indexHtml) {
  return parseUiScriptTags(stripHtmlComments(indexHtml))
    .filter((s) => s.type !== "module")
    .map((s) => s.repoPath)
    .sort();
}

function checkThemeInitPrePaint(indexHtml) {
  const activeHtml = stripHtmlComments(indexHtml);
  const headMatch = activeHtml.match(/<head\b[^>]*>([\s\S]*?)<\/head>/i);
  assert.ok(headMatch, "desktop-tauri/ui/index.html must contain a <head> section");
  const head = headMatch[1];

  const themeScript = parseUiScriptTags(head).find(
    (s) => s.repoPath === "desktop-tauri/ui/theme-init.js",
  );
  assert.ok(
    themeScript,
    "desktop-tauri/ui/index.html <head> must load theme-init.js synchronously before paint",
  );
  assert.ok(
    themeScript.type === "" || themeScript.type === "text/javascript",
    `theme-init.js must load as a classic script before paint, found type="${themeScript.type}"`,
  );
  assert.ok(!themeScript.attrs.has("defer"), "theme-init.js must not use defer (must run before paint)");
  assert.ok(!themeScript.attrs.has("async"), "theme-init.js must not use async (must run before paint)");
  assert.ok(
    !themeScript.attrs.has("nomodule"),
    "theme-init.js must not use nomodule (skipped by modern webviews)",
  );

  let firstStylesheetPos = -1;
  for (const m of head.matchAll(new RegExp(String.raw`<link\b${TAG_ATTRS}>`, "gi"))) {
    const attrs = parseHtmlAttrs(m[1]);
    const rels = (attrs.get("rel") ?? "").toLowerCase().split(/\s+/);
    if (rels.includes("stylesheet")) {
      firstStylesheetPos = m.index;
      break;
    }
  }
  assert.notEqual(
    firstStylesheetPos,
    -1,
    "desktop-tauri/ui/index.html <head> must include a stylesheet <link>",
  );
  assert.ok(
    themeScript.index < firstStylesheetPos,
    "theme-init.js must appear in <head> before the stylesheet so the saved theme applies before first paint",
  );
}

function extractHookClassicPaths(scriptText, scriptName) {
  const m = scriptText.match(/case\s+"\$f"\s+in\s+([^\n)]+)\)\s+input_type=commonjs\s*;;/);
  assert.ok(m, `${scriptName} must classify classic scripts with input_type=commonjs`);
  const patterns = m[1]
    .split("|")
    .map((p) => p.trim())
    .filter(Boolean);
  for (const p of patterns) {
    assert.ok(
      !p.includes("*"),
      `${scriptName} commonjs case must list exact repo-relative paths, not globs: ${p}`,
    );
  }
  return patterns.sort();
}

function syntaxCheckJs(relPath, content, inputType) {
  const res = spawnSync(
    process.execPath,
    ["--check", `--input-type=${inputType}`],
    { input: content, encoding: "utf8" },
  );
  assert.equal(
    res.status,
    0,
    `node --check --input-type=${inputType} failed for ${relPath}:\n${res.stderr}`,
  );
  if (inputType === "commonjs") {
    // node --check --input-type=commonjs wraps sources in a CJS function body, so top-level
    // `return;` would slip past it even though browsers reject it in classic <script> tags.
    new vm.Script(content, { filename: relPath });
  }
}

function checkHookClassicSync(classicScripts, hookTexts) {
  for (const [hookPath, scriptText] of Object.entries(hookTexts)) {
    const hookClassic = extractHookClassicPaths(scriptText, hookPath);
    assert.deepEqual(
      hookClassic,
      classicScripts,
      `${hookPath} commonjs case must match classic <script> paths in desktop-tauri/ui/index.html`,
    );
  }
}

test("M4: all UI and script JS files pass node --check in their actual script mode and hooks match index.html", () => {
  const uiJs = listCheckedTree(ROOT, "desktop-tauri/ui", "desktop-tauri/ui").filter((f) =>
    f.endsWith(".js"),
  );
  const scriptJs = listCheckedTree(ROOT, "scripts", "scripts").filter((f) =>
    f.endsWith(".js"),
  );

  const classicScripts = extractClassicUiScripts(readUtf8("desktop-tauri/ui/index.html"));
  assert.ok(classicScripts.length > 0, "expected classic <script> tags in desktop-tauri/ui/index.html");

  checkHookClassicSync(classicScripts, {
    "scripts/hooks/pre-commit": readUtf8("scripts/hooks/pre-commit"),
    "scripts/jj-gate.sh": readUtf8("scripts/jj-gate.sh"),
  });

  const classicSet = new Set(classicScripts);
  for (const relPath of [...uiJs, ...scriptJs]) {
    const inputType = classicSet.has(relPath) ? "commonjs" : "module";
    syntaxCheckJs(relPath, readUtf8(relPath), inputType);
  }
});

test("M4: theme-init.js loads synchronously in <head> before the stylesheet so the saved theme applies before first paint", () => {
  checkThemeInitPrePaint(readUtf8("desktop-tauri/ui/index.html"));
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
      "desktop-tauri/.cargo/config.toml",
      "desktop-tauri/.cargo/config",
      "README.md",
    ]),
    [
      "Cargo.toml",
      "crates/mkv-core/Cargo.toml",
      ".cargo/config.toml",
      ".cargo/config",
      "desktop-tauri/.cargo/config.toml",
      "desktop-tauri/.cargo/config",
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

test("self-check: M3 guard rejects Python/Node toolchain files and Tauri build hooks", () => {
  // M3: every Python & Node toolchain filename/pattern branch + Tauri build hooks
  for (const bad of [
    "scripts/helper.py",
    "desktop-tauri/ui/package.json",
    "vite.config.js",
    "pyproject.toml",
    "requirements-dev.txt",
    ".babelrc.json",
    "esbuild.config.mjs",
  ]) {
    assert.throws(() => checkNoPythonOrNodeToolchain([bad]), bad);
  }
  const cleanTauriConf = JSON.stringify({ build: { frontendDist: "../ui" } });
  assert.throws(
    () => checkTauriBuildConfigs({ "desktop-tauri/src-tauri/tauri.linux.conf.json": cleanTauriConf }),
    /tauri\.conf\.json must be checked/,
  );
  for (const [confPath, badConf] of [
    ["desktop-tauri/src-tauri/tauri.conf.json", { build: { beforeBuildCommand: "npx esbuild ui/app.js" } }],
    ["desktop-tauri/src-tauri/tauri.conf.json", { build: { "before-build-command": "npm run build" } }],
    ["desktop-tauri/src-tauri/tauri.conf.json", { build: { beforeDevCommand: { script: "npm run dev" } } }],
    ["desktop-tauri/src-tauri/tauri.conf.json", { build: { "before-dev-command": { script: "npm run dev" } } }],
    ["desktop-tauri/src-tauri/tauri.conf.json", { build: { beforeBundleCommand: "yarn bundle" } }],
    ["desktop-tauri/src-tauri/tauri.conf.json", { build: { "before-bundle-command": "yarn bundle" } }],
    ["desktop-tauri/src-tauri/tauri.conf.json", { build: { beforeBuildCommand: "node scripts/prepare-ui.js" } }],
    ["desktop-tauri/src-tauri/tauri.linux.conf.json", { build: { beforeBuildCommand: "py -3 build.py" } }],
  ]) {
    const confs = { "desktop-tauri/src-tauri/tauri.conf.json": cleanTauriConf, [confPath]: JSON.stringify(badConf) };
    assert.throws(
      () => checkTauriBuildConfigs(confs),
      /forbidden bundler\/interpreter\/package-manager command/,
    );
  }
  for (const unchecked of [
    "desktop-tauri/src-tauri/tauri.windows.conf.json5",
    "desktop-tauri/src-tauri/Tauri.toml",
    "desktop-tauri/src-tauri/Tauri.windows.toml",
  ]) {
    assert.deepEqual(
      collectTauriConfigPaths(["desktop-tauri/src-tauri/tauri.conf.json", "desktop-tauri/src-tauri/Cargo.toml", unchecked]),
      ["desktop-tauri/src-tauri/tauri.conf.json", unchecked],
      unchecked,
    );
    assert.throws(
      () =>
        checkTauriBuildConfigs({
          "desktop-tauri/src-tauri/tauri.conf.json": cleanTauriConf,
          [unchecked]: cleanTauriConf,
        }),
      /unchecked Tauri config format/,
    );
  }
});

test("self-check: M4 guard rejects syntax errors, theme-init.js placement, and hook drift", () => {
  // M4: syntax error (incl. browser-invalid top-level return), spaced HTML attrs, HTML comments, pre-paint theme-init, exact hook paths
  assert.throws(() => syntaxCheckJs("bad.js", "export const x = 1;\n", "commonjs"));
  assert.throws(() => syntaxCheckJs("bad.js", "return;\n", "commonjs"));
  assert.throws(() => syntaxCheckJs("bad.js", "const = ;\n", "module"));
  assert.deepEqual(
    extractClassicUiScripts(
      '<!--<script src="./commented.js"></script>--><script>inline()</script><script src = "./a.js"></script><script type = "module" src = "b.js"></script>',
    ),
    ["desktop-tauri/ui/a.js"],
  );
  assert.doesNotThrow(() =>
    checkThemeInitPrePaint(
      '<head><link rel="icon" href="icon.png" /><script type="text/javascript" src="./theme-init.js"></script><link rel="stylesheet" href="style.css" /></head>',
    ),
  );
  // rel is a token list: a token that merely contains "stylesheet" is not a stylesheet.
  assert.doesNotThrow(() =>
    checkThemeInitPrePaint(
      '<head><link rel="x-stylesheet-preview" href="p.css" /><script src="./theme-init.js"></script><link rel="stylesheet" href="style.css" /></head>',
    ),
  );
  for (const [label, badHtml, expectedErr] of [
    [
      "missing head",
      '<body><script src="./theme-init.js"></script><link rel="stylesheet" href="style.css" /></body>',
      /must contain a <head>/,
    ],
    [
      "missing stylesheet",
      '<head><script src="./theme-init.js"></script></head>',
      /must include a stylesheet <link>/,
    ],
    [
      "commented out",
      '<head><!-- <script src="./theme-init.js"></script> --><link rel="stylesheet" href="style.css" /></head>',
      /must load theme-init\.js synchronously/,
    ],
    [
      "defer attribute",
      '<head><script defer src="./theme-init.js"></script><link rel="stylesheet" href="style.css" /></head>',
      /must not use defer/,
    ],
    [
      "async attribute",
      '<head><script async src="./theme-init.js"></script><link rel="stylesheet" href="style.css" /></head>',
      /must not use async/,
    ],
    [
      "async after a quoted '>'",
      '<head><script src="./theme-init.js" data-label=">" async></script><link rel="stylesheet" href="style.css" /></head>',
      /must not use async/,
    ],
    [
      "stylesheet rel after a quoted '>'",
      "<head><link href='a>b.css' rel=\"stylesheet\" /><script src=\"./theme-init.js\"></script></head>",
      /before the stylesheet/,
    ],
    [
      "other head script only",
      '<head><script src="./os-detect.js"></script><link rel="stylesheet" href="style.css" /></head>',
      /must load theme-init\.js synchronously/,
    ],
    [
      "nomodule attribute",
      '<head><script nomodule src="./theme-init.js"></script><link rel="stylesheet" href="style.css" /></head>',
      /must not use nomodule/,
    ],
    [
      "module type",
      '<head><script type="module" src="./theme-init.js"></script><link rel="stylesheet" href="style.css" /></head>',
      /must load as a classic script/,
    ],
    [
      "non-js type",
      '<head><script type="application/json" src="./theme-init.js"></script><link rel="stylesheet" href="style.css" /></head>',
      /must load as a classic script/,
    ],
    [
      "after stylesheet",
      '<head><link rel="stylesheet" href="style.css" /><script src="./theme-init.js"></script><link rel="stylesheet" href="extra.css" /></head>',
      /before the stylesheet/,
    ],
    [
      "after padded, mixed-case stylesheet rel",
      '<head><link rel=" Stylesheet" href="style.css" /><script src="./theme-init.js"></script><link rel="stylesheet" href="extra.css" /></head>',
      /before the stylesheet/,
    ],
    [
      "outside head",
      '<head><link rel="stylesheet" href="style.css" /></head><body><script src="./theme-init.js"></script></body>',
      /must load theme-init\.js synchronously/,
    ],
  ]) {
    assert.throws(() => checkThemeInitPrePaint(badHtml), expectedErr, label);
  }
  assert.deepEqual(
    extractHookClassicPaths(
      'case "$f" in desktop-tauri/ui/a.js | desktop-tauri/ui/b.js) input_type=commonjs ;;',
      "hook",
    ),
    ["desktop-tauri/ui/a.js", "desktop-tauri/ui/b.js"],
  );
  assert.throws(() => extractHookClassicPaths('case "$f" in */a.js) input_type=commonjs ;;', "hook"));
  assert.throws(() => extractHookClassicPaths("echo no-case-here\n", "hook"));
  assert.throws(() =>
    checkHookClassicSync(["desktop-tauri/ui/a.js", "desktop-tauri/ui/b.js"], {
      hook: 'case "$f" in desktop-tauri/ui/a.js) input_type=commonjs ;;',
    }),
  );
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
