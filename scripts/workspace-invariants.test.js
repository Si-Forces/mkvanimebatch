// Mechanically enforced workspace invariants (M1, M3, M4, M6).
// M2 (panic = "unwind") is compile-checked in crates/mkv-core/src/lib.rs.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { execFileSync, spawnSync } from "node:child_process";

const ROOT = path.resolve(path.dirname(import.meta.filename), "..");
const readUtf8 = (rel) => fs.readFileSync(path.join(ROOT, rel), "utf8");

function repoFiles() {
  return execFileSync("git", ["ls-files", "-z", "--cached", "--others", "--exclude-standard"], {
    cwd: ROOT,
  })
    .toString("utf8")
    .split("\0")
    .filter((f) => f && fs.existsSync(path.join(ROOT, f)));
}

test("M1: workspace enforces unsafe_code = forbid (deny + generated-only in desktop-slint/ui)", () => {
  const rootCargo = readUtf8("Cargo.toml");
  assert.match(rootCargo, /\[workspace\.lints\.rust\][\s\S]*?unsafe_code\s*=\s*"forbid"/);

  for (const manifest of repoFiles().filter((f) => f.endsWith("/Cargo.toml"))) {
    const text = readUtf8(manifest);
    if (manifest === "desktop-slint/ui/Cargo.toml") {
      assert.match(text, /\[lints\.rust\][\s\S]*?unsafe_code\s*=\s*"deny"/, manifest);
    } else {
      assert.match(text, /\[lints\][\s\S]*?workspace\s*=\s*true/, manifest);
      assert.doesNotMatch(text, /^\s*unsafe_code\s*=/m, manifest);
    }
  }

  const uiRs = repoFiles()
    .filter((f) => f.startsWith("desktop-slint/ui/") && f.endsWith(".rs"))
    .sort();
  assert.deepEqual(uiRs, ["desktop-slint/ui/build.rs", "desktop-slint/ui/src/lib.rs"]);
  assert.equal(
    readUtf8("desktop-slint/ui/src/lib.rs").replace(/\/\/.*$/gm, "").trim(),
    "slint::include_modules!();",
  );
  assert.doesNotMatch(
    readUtf8("desktop-slint/ui/build.rs").replace(/\/\/.*$/gm, ""),
    /\bunsafe\b/,
  );
});

test("M3: repository contains no Python or Node toolchain/bundler files (ADR-0010)", () => {
  const forbidden = new Set([
    "package.json",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "tsconfig.json",
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "poetry.lock",
    "uv.lock",
  ]);
  const bad = repoFiles().filter((f) => {
    const base = path.basename(f).toLowerCase();
    return (
      forbidden.has(base) ||
      /\.pyi?$/.test(base) ||
      /^(vite|webpack|rollup|esbuild)\.config\./.test(base)
    );
  });
  assert.deepEqual(bad, []);
});

test("M4: all script JS files pass node --check as ES modules", () => {
  const jsFiles = repoFiles().filter((f) => f.startsWith("scripts/") && f.endsWith(".js"));
  assert.ok(jsFiles.length > 0);
  for (const rel of jsFiles) {
    const res = spawnSync(process.execPath, ["--check", "--input-type=module"], {
      input: readUtf8(rel),
      encoding: "utf8",
    });
    assert.equal(res.status, 0, `${rel}:\n${res.stderr}`);
  }
});

test("M6: crates/mkv-core/src spawns external tools only via MediaToolRunner with kill_on_drop(true)", () => {
  const coreRs = repoFiles().filter(
    (f) => f.startsWith("crates/mkv-core/src/") && f.endsWith(".rs"),
  );
  assert.ok(coreRs.includes("crates/mkv-core/src/media_tool.rs"));

  const mediaTool = readUtf8("crates/mkv-core/src/media_tool.rs");
  assert.match(mediaTool, /kill_on_drop\s*\(\s*true\s*\)/);

  for (const rel of coreRs) {
    if (rel === "crates/mkv-core/src/media_tool.rs") continue;
    const prod = readUtf8(rel)
      .split(/#\[cfg\(test\)\]/)[0]
      .replace(/\/\/.*$/gm, "");
    assert.doesNotMatch(
      prod,
      /\b(?:std::process::Command|tokio::process::Command|Command::new)\b/,
      `direct Command spawn in ${rel}`,
    );
  }
});
