//! Engine Diagnostics reach stderr, filtered by `RUST_LOG`, while stdout stays the `--plan` JSON;
//! a refused `--plan` exits 1 with its error on stderr.

use std::path::Path;
use std::process::{Command, Output};

/// Runs `mkv-cli --plan` with the inspect cache redirected into `home`.
///
/// `get_default_cache_dir` honors `LOCALAPPDATA` first and `HOME` second; the cache file sits in
/// `$LOCALAPPDATA/mkvanimebatch`, so setting it points the cache at `home` on every platform.
/// `HOME` is set too so that no fallback can reach the real user cache.
fn run_plan(input: &Path, home: &Path, rust_log: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mkv-cli"));
    command
        .args(["--plan", "--input-dir"])
        .arg(input)
        .env("HOME", home)
        .env("LOCALAPPDATA", home)
        .env_remove("RUST_LOG");
    if let Some(filter) = rust_log {
        command.env("RUST_LOG", filter);
    }
    command.output().expect("mkv-cli runs")
}

/// A release directory with one junk `.mkv` (the probe may fail; `--plan` still lists it) and a
/// home directory whose inspect cache is not valid JSON.
fn fixture() -> (tempfile::TempDir, tempfile::TempDir) {
    let input = tempfile::tempdir().unwrap();
    std::fs::write(input.path().join("ep01.mkv"), b"not a matroska file").unwrap();

    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mkvanimebatch");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("inspect_cache.json"), b"{ corrupt").unwrap();
    (input, home)
}

#[test]
fn test_corrupt_inspect_cache_warns_on_stderr_and_keeps_stdout_json() {
    let (input, home) = fixture();
    let output = run_plan(input.path(), home.path(), None);

    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("WARN"), "{stderr}");
    assert!(stderr.contains("Failed to parse inspect cache"), "{stderr}");
    let manifest: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is the manifest JSON only");
    assert_eq!(manifest["version"], 2);
}

#[test]
fn test_rust_log_error_hides_the_warning() {
    let (input, home) = fixture();
    let output = run_plan(input.path(), home.path(), Some("error"));

    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("Failed to parse inspect cache"),
        "{stderr}"
    );
    serde_json::from_slice::<serde_json::Value>(&output.stdout).expect("stdout is JSON");
}

#[test]
fn test_refused_plan_exits_1_with_the_error_on_stderr() {
    let input = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mkv-cli"))
        .args(["--plan", "--input-dir"])
        .arg(input.path())
        .args(["--selected-item", "ghost.mkv"])
        .env("HOME", home.path())
        .env("LOCALAPPDATA", home.path())
        .output()
        .expect("mkv-cli runs");

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with("Error: Selected item does not exist:"),
        "{stderr}"
    );
    assert!(output.stdout.is_empty(), "{output:?}");
}

#[cfg(unix)]
#[test]
fn test_unreadable_folder_is_skipped_as_a_child_but_fails_as_input() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let library = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let season = library.path().join("Season 01");
    fs::create_dir(&season).unwrap();
    fs::write(season.join("Show - 01.mkv"), b"video").unwrap();
    let original = fs::metadata(&season).unwrap().permissions();
    fs::set_permissions(&season, fs::Permissions::from_mode(0o000)).unwrap();
    let Err(reason) = fs::read_dir(&season) else {
        // Privileged runners can still list the folder.
        fs::set_permissions(&season, original).unwrap();
        return;
    };

    let parent = run_plan(library.path(), home.path(), None);
    let outputs = [
        &["--plan"][..],
        &["--remux"],
        &["--extract"],
        &["--plan", "--selected-item", "Show - 01.mkv"],
    ]
    .map(|args| {
        Command::new(env!("CARGO_BIN_EXE_mkv-cli"))
            .args(args)
            .args(["--no-cache", "--input-dir"])
            .arg(&season)
            .output()
    });
    fs::set_permissions(&season, original).unwrap();

    assert!(parent.status.success(), "{parent:?}");
    let manifest: serde_json::Value = serde_json::from_slice(&parent.stdout).unwrap();
    assert_eq!(manifest["items"], serde_json::json!([]));
    let expected = format!(
        "Cannot read input directory '{}': {reason}",
        season.display()
    );
    for output in outputs {
        let output = output.unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(&expected), "{stderr}");
    }
}
