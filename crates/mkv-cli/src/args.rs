//! Command-line argument parsing for mkv-cli: flags into a `BatchRequest`, `--selected-item`
//! normalization against `--input-dir`, and the help text.

use std::fmt::Display;
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use mkv_core::item_id::ItemId;
use mkv_core::pipeline::PipelineMode;
use mkv_core::preset::lookup_preset;
use mkv_core::request::{
    parse_assignments_json, seconds_to_ms, BatchRequest, COMPLEXITY_RANGE, DEFAULT_IO_JOBS,
    DEFAULT_PRESET_ID, FFMPEG_THREADS_RANGE, IO_JOBS_RANGE, WORKERS_RANGE,
};

#[derive(Debug)]
pub(crate) struct CliArgs {
    pub(crate) request: BatchRequest,
    pub(crate) plan: bool,
    pub(crate) events: bool,
    pub(crate) clear_cache: bool,
    pub(crate) help: bool,
    pub(crate) has_input_dir: bool,
}

fn is_mkv_extract_exe(exe: &str) -> bool {
    let file_name = exe.rsplit(['/', '\\']).next().unwrap_or(exe);
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    stem == "mkv-extract"
}

pub(crate) fn parse_args() -> Result<CliArgs, String> {
    let mut env_args = std::env::args();
    let exe = env_args.next();
    parse_args_with_exe(exe.as_deref(), env_args)
}

fn next_value<T: AsRef<str>>(
    args: &mut impl Iterator<Item = T>,
    flag: &str,
) -> Result<String, String> {
    args.next()
        .map(|value| value.as_ref().to_owned())
        .ok_or_else(|| format!("Missing value for {flag}"))
}

/// Parses `raw` as `N`; the error names `kind`, the expected value ("integer", "number").
fn parse_number<N: FromStr>(raw: &str, flag: &str, kind: &str) -> Result<N, String> {
    raw.parse()
        .map_err(|_| format!("Invalid {kind} for {flag}"))
}

/// Takes the next argument as the value of `flag` and parses it as `kind` with `parse_number`.
fn next_number<T: AsRef<str>, N: FromStr>(
    args: &mut impl Iterator<Item = T>,
    flag: &str,
    kind: &str,
) -> Result<N, String> {
    parse_number(&next_value(args, flag)?, flag, kind)
}

/// Converts `--sub-offset` seconds to the engine's whole milliseconds with `seconds_to_ms`.
/// The range error quotes `raw` as typed, since the parsed `f64` may already be rounded.
fn parse_seconds_as_ms(flag: &str, raw: &str) -> Result<i64, String> {
    seconds_to_ms(parse_number(raw, flag, "number")?).ok_or_else(|| {
        format!(
            "Invalid {flag}: {raw} seconds is not a finite offset that fits in whole milliseconds"
        )
    })
}

/// Parses CLI arguments (excluding the executable). An `exe` named `mkv-extract`
/// defaults the mode to Extract. Only the syntax of a value is checked here, including that
/// `--sub-offset` converts to whole milliseconds; ranges, the preset, the bitrate and paths are
/// left to `BatchRequest::resolve`.
fn parse_args_with_exe<I, T>(exe: Option<&str>, iter: I) -> Result<CliArgs, String>
where
    I: IntoIterator<Item = T>,
    T: AsRef<str>,
{
    let mut request = BatchRequest::default();
    if exe.is_some_and(is_mkv_extract_exe) {
        request.mode = PipelineMode::Extract;
    }

    let mut plan = false;
    let mut events = false;
    let mut clear_cache = false;
    let mut help = false;
    let mut has_input_dir = false;
    let mut assignments_path: Option<PathBuf> = None;
    let mut raw_selected_items: Vec<String> = Vec::new();

    let mut it = iter.into_iter();
    while let Some(arg) = it.next() {
        let flag = arg.as_ref();
        match flag {
            "--plan" => plan = true,
            "--events" => events = true,
            "--clear-cache" => clear_cache = true,
            "-h" | "--help" => help = true,
            "--input-dir" => {
                request.input_dir = PathBuf::from(next_value(&mut it, flag)?);
                has_input_dir = true;
            }
            "--selected-item" => {
                let val = next_value(&mut it, flag)?;
                if val.trim().is_empty() {
                    return Err("Cannot specify empty --selected-item".to_string());
                }
                raw_selected_items.push(val);
            }
            "--selected-items" => {
                let val = next_value(&mut it, flag)?;
                let segments: Vec<&str> = val
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if segments.is_empty() {
                    return Err("Cannot specify empty --selected-items".to_string());
                }
                raw_selected_items.extend(segments.into_iter().map(str::to_owned));
            }
            "--out-dir" => request.out_dir = Some(PathBuf::from(next_value(&mut it, flag)?)),
            "--fonts-dir" => request.fonts_dir = Some(PathBuf::from(next_value(&mut it, flag)?)),
            "--assets-dir" => {
                request.assets_dir = Some(PathBuf::from(next_value(&mut it, flag)?));
            }
            "--preset" => request.preset = Some(next_value(&mut it, flag)?),
            "--assignments" => assignments_path = Some(PathBuf::from(next_value(&mut it, flag)?)),
            "--extract" => request.mode = PipelineMode::Extract,
            "--remux" => request.mode = PipelineMode::Remux,
            "--dry-run" => request.dry_run = Some(true),
            "--no-cache" => request.no_cache = Some(true),
            "--sub-offset" => {
                let raw = next_value(&mut it, flag)?;
                request.default_sub_offset_ms = Some(parse_seconds_as_ms(flag, &raw)?);
            }
            "--workers" => request.workers = Some(next_number(&mut it, flag, "integer")?),
            "--io-jobs" => request.io_jobs = Some(next_number(&mut it, flag, "integer")?),
            "--complexity" => request.complexity = Some(next_number(&mut it, flag, "integer")?),
            "--ffmpeg-threads" => {
                let val = next_value(&mut it, flag)?;
                request.ffmpeg_threads = if val.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(parse_number(&val, flag, "integer")?)
                };
            }
            "--bitrate" => request.bitrate = Some(next_value(&mut it, flag)?),
            other => return Err(format!("Unknown argument: {other}")),
        }
    }

    if let Some(path) = assignments_path {
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read assignments file '{}': {e}", path.display()))?;
        request.assignments = Some(parse_assignments_json(&content)?);
    }
    if !raw_selected_items.is_empty() {
        if !has_input_dir {
            return Err(
                "Cannot specify --selected-item or --selected-items without --input-dir"
                    .to_string(),
            );
        }
        let items = raw_selected_items
            .iter()
            .map(|raw| normalize_selected_item(raw, &request.input_dir))
            .collect::<Result<Vec<_>, _>>()?;
        request.selected_items = Some(items);
    }

    Ok(CliArgs {
        request,
        plan,
        events,
        clear_cache,
        help,
        has_input_dir,
    })
}

/// Normalizes a `--selected-item` argument to an `ItemId` relative to `input_dir`.
///
/// A relative spelling names an item under `input_dir` unless only the working directory has it;
/// a full or cwd-relative path has `input_dir` stripped, comparing canonical spellings so `..`,
/// symlinks and Windows case differences match. Existence is validated by `BatchRequest::resolve`.
fn normalize_selected_item(raw: &str, input_dir: &Path) -> Result<String, String> {
    let path = Path::new(raw);
    let id = |rel: &Path| ItemId::parse(&rel.to_string_lossy()).to_string();
    // A `..` resolves through the file system, never by its spelling.
    let dotted = path.components().any(|c| c == Component::ParentDir);
    if let Some(rel) = path.strip_prefix(input_dir).ok().filter(|_| !dotted) {
        return Ok(id(rel));
    }
    if path.is_relative() && (input_dir.join(path).exists() || !path.exists()) {
        if !dotted {
            return Ok(ItemId::parse(raw).to_string());
        }
        // `season/../ep01.mkv`: the file system resolves the `..` under `input_dir`.
        let target = input_dir.join(path).canonicalize();
        if let (Ok(target), Ok(canon_input)) = (target, input_dir.canonicalize()) {
            if let Ok(rel) = target.strip_prefix(&canon_input) {
                return Ok(id(rel));
            }
        }
    }
    if let (Ok(canon_path), Ok(canon_input)) = (path.canonicalize(), input_dir.canonicalize()) {
        if let Ok(rel) = canon_path.strip_prefix(&canon_input) {
            return Ok(id(rel));
        }
    }
    // A missing file under `input_dir`, so `BatchRequest::resolve` reports it as missing.
    let abs_input = std::path::absolute(input_dir).unwrap_or_else(|_| input_dir.to_path_buf());
    let abs_path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(rel) = abs_path.strip_prefix(&abs_input) {
        return Ok(id(rel));
    }
    Err(format!(
        "Selected item '{raw}' is outside input directory '{}'",
        input_dir.display()
    ))
}

/// Words a range for the help text, e.g. `1-64`.
fn range_text<T: Display>(range: &RangeInclusive<T>) -> String {
    format!("{}-{}", range.start(), range.end())
}

/// The `--help` text; its ranges, the `--io-jobs` default and the bitrate and complexity
/// fallbacks come from the core constants and the default Preset Profile that
/// `BatchRequest::resolve` applies.
fn help_text() -> String {
    let default_preset = lookup_preset(DEFAULT_PRESET_ID).expect("the default preset is built in");
    let default_bitrate = default_preset.bitrate;
    let default_complexity = default_preset.complexity;
    let complexity = range_text(&COMPLEXITY_RANGE);
    let workers = range_text(&WORKERS_RANGE);
    let io_jobs = range_text(&IO_JOBS_RANGE);
    let ffmpeg_threads = range_text(&FFMPEG_THREADS_RANGE);
    format!(
        r#"mkv-cli - Batch MKV remux and extraction for anime releases

USAGE:
    mkv-cli --input-dir <DIR> [OPTIONS]

OPTIONS:
    --input-dir <DIR>          Source directory containing anime video releases
    --out-dir <DIR>            Destination output directory for processed files
    --preset <PROFILE>         Preset profile (balanced, fast, hifi, custom; also default, high_quality/high-quality)
    --selected-item <PATH>     Include a single release item (repeatable, preserves commas)
    --selected-items <LIST>    Include comma-separated release items (repeatable)
    --assignments <FILE>       Path to JSON file of subtitle Track Assignments for target videos
    --fonts-dir <DIR>          Explicit fonts directory override
    --assets-dir <DIR>         Fallback asset directory
    --plan                     Print the Inspection Manifest (JSON) and exit
    --events                   Emit machine-readable NDJSON events prefixed with '@event: '
    --remux                    Process batch in remux mode (default for mkv-cli)
    --extract                  Extract best-match subtitles, fonts, chapters, and covers
    --dry-run                  Simulate batch processing without executing remux or extract commands
    --bitrate <RATE>           Opus audio transcoding bitrate with optional k/K/M suffix (default: preset bitrate, else {default_bitrate})
    --complexity <{complexity}>        Opus compression complexity level, {complexity} (default: preset complexity, else {default_complexity})
    --workers <N>              Number of concurrent worker tasks, {workers} (default: available CPUs clamped 1-16)
    --io-jobs <N>              Disk I/O jobs concurrency limit, {io_jobs} (0 uses the worker count) (default: {DEFAULT_IO_JOBS})
    --ffmpeg-threads <N|auto>  FLAC decoder threads per audio transcode job, {ffmpeg_threads} (default: auto; Opus encoding is single-threaded)
    --sub-offset <SEC>         Subtitle timestamp offset in seconds, rounded half away from zero to whole milliseconds (default: 0)
    --no-cache                 Bypass persistent inspect cache
    --clear-cache              Clear persistent inspection cache and exit
    -h, --help                 Show this help message
"#
    )
}

pub(crate) fn print_help() {
    println!("{}", help_text());
}

/// Test helpers shared by this module's tests and `main.rs`'s plan-manifest tests.
#[cfg(test)]
pub(crate) mod test_support {
    use super::{parse_args_with_exe, CliArgs};
    use std::path::Path;

    pub(crate) fn parse_args_from<I, T>(iter: I) -> Result<CliArgs, String>
    where
        I: IntoIterator<Item = T>,
        T: AsRef<str>,
    {
        parse_args_with_exe(None, iter)
    }

    pub(crate) fn path_arg(path: &Path) -> &str {
        path.to_str().expect("test paths are UTF-8")
    }

    /// Creates each file (and its parent directories) under `dir`, with its name as content.
    pub(crate) fn write_files(dir: &Path, names: &[&str]) {
        for name in names {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, name.as_bytes()).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use tempfile::tempdir;

    fn write_assignments(dir: &Path, file_name: &str, json: &str) -> PathBuf {
        let path = dir.join(file_name);
        std::fs::write(&path, json).unwrap();
        path
    }

    fn selected_items_for(input_dir: &str, items: &[&str]) -> Result<Vec<String>, String> {
        let mut args = vec!["--input-dir", input_dir];
        for item in items {
            args.extend(["--selected-item", *item]);
        }
        Ok(parse_args_from(args)?
            .request
            .selected_items
            .expect("selected_items should be set"))
    }

    #[test]
    fn test_value_flags_require_value() {
        for flag in [
            "--input-dir",
            "--selected-item",
            "--selected-items",
            "--out-dir",
            "--fonts-dir",
            "--assets-dir",
            "--preset",
            "--assignments",
            "--sub-offset",
            "--workers",
            "--io-jobs",
            "--ffmpeg-threads",
            "--bitrate",
            "--complexity",
        ] {
            assert_eq!(
                parse_args_from([flag]).unwrap_err(),
                format!("Missing value for {flag}")
            );
        }
    }

    #[test]
    fn test_numeric_flags_and_errors() {
        for flag in [
            "--complexity",
            "--workers",
            "--io-jobs",
            "--ffmpeg-threads",
            "--sub-offset",
        ] {
            assert!(parse_args_from([flag, "invalid"]).is_err(), "{flag}");
        }
        for sec in ["inf", "NaN"] {
            assert!(parse_args_from(["--sub-offset", sec]).is_err());
        }

        let parsed = parse_args_from([
            "--complexity",
            "11",
            "--workers",
            "0",
            "--io-jobs",
            "65",
            "--ffmpeg-threads",
            "4",
            "--ffmpeg-threads",
            "AUTO",
            "--sub-offset",
            "-1.5",
        ])
        .unwrap()
        .request;
        assert_eq!(parsed.complexity, Some(11));
        assert_eq!(parsed.workers, Some(0));
        assert_eq!(parsed.io_jobs, Some(65));
        assert_eq!(parsed.ffmpeg_threads, None);
        assert_eq!(parsed.default_sub_offset_ms, Some(-1500));
    }

    #[test]
    fn test_cli_flags_help_and_unknown() {
        let parsed = parse_args_from([
            "--input-dir",
            "/tmp/anime",
            "--plan",
            "--events",
            "--clear-cache",
            "--extract",
            "--dry-run",
            "--no-cache",
            "--preset",
            "fast",
        ])
        .unwrap();

        assert!(parsed.has_input_dir);
        assert_eq!(parsed.request.input_dir, PathBuf::from("/tmp/anime"));
        assert!(parsed.plan && parsed.events && parsed.clear_cache);
        assert_eq!(parsed.request.mode, PipelineMode::Extract);
        assert_eq!(parsed.request.dry_run, Some(true));
        assert_eq!(parsed.request.no_cache, Some(true));
        assert_eq!(parsed.request.preset.as_deref(), Some("fast"));

        assert!(parse_args_from(["-h"]).unwrap().help);
        assert!(parse_args_from(["--help"]).unwrap().help);
        assert!(parse_args_from(["--unknown-flag"]).is_err());
    }

    #[test]
    fn test_assignments_file_loading() {
        let dir = tempdir().unwrap();
        let assign_file = write_assignments(
            dir.path(),
            "assignments.json",
            r#"[{"target_video": "ep01.mkv", "asset_path": "ep01.ass"}]"#,
        );

        let parsed = parse_args_from([
            "--input-dir",
            path_arg(dir.path()),
            "--assignments",
            path_arg(&assign_file),
        ])
        .unwrap();

        let assignments = parsed.request.assignments.expect("should have assignments");
        assert_eq!(assignments.len(), 1);
        assert_eq!(assignments[0].target_video, "ep01.mkv");
        assert_eq!(assignments[0].asset_path, PathBuf::from("ep01.ass"));
    }

    #[test]
    fn test_selected_item_normalization() {
        let dir = tempdir().unwrap();
        let filename = "[Group] Show - 01 [1080p, AAC].mkv";
        write_files(dir.path(), &[filename, "ep01.mkv", "ep02.mkv"]);

        // Literal comma preserved by --selected-item; comma list split by --selected-items.
        assert_eq!(
            selected_items_for(path_arg(dir.path()), &[filename]).unwrap(),
            vec![filename]
        );
        let list = parse_args_from([
            "--input-dir",
            path_arg(dir.path()),
            "--selected-items",
            "ep01.mkv,  ep02.mkv ",
        ])
        .unwrap()
        .request
        .selected_items
        .unwrap();
        assert_eq!(list, vec!["ep01.mkv", "ep02.mkv"]);

        // Relative input-dir prefix and absolute paths under input-dir are stripped.
        assert_eq!(
            selected_items_for("media/anime", &["media/anime/Season 1/S01E01.mkv"]).unwrap(),
            vec!["Season 1/S01E01.mkv"]
        );
        // A canonical match covers an input-dir spelled with `..` (or through a symlink).
        std::fs::create_dir(dir.path().join("Season 1")).unwrap();
        let dotted = dir.path().join("Season 1").join("..");
        assert_eq!(
            selected_items_for(path_arg(&dotted), &[path_arg(&dir.path().join("ep01.mkv"))])
                .unwrap(),
            vec!["ep01.mkv"]
        );
        assert_eq!(
            selected_items_for(path_arg(dir.path()), &["Season 1/../ep01.mkv"]).unwrap(),
            vec!["ep01.mkv"]
        );
        let full = dir.path().join("Season 1").join("..").join("ep01.mkv");
        assert_eq!(
            selected_items_for(path_arg(dir.path()), &[path_arg(&full)]).unwrap(),
            vec!["ep01.mkv"]
        );
        let ghost = dir.path().join("ghost.mkv");
        assert_eq!(
            selected_items_for(path_arg(dir.path()), &[path_arg(&ghost)]).unwrap(),
            vec!["ghost.mkv"]
        );

        // Missing --input-dir, empty flag, or absolute path outside input-dir fail.
        assert!(parse_args_from(["--selected-item", "ep01.mkv"]).is_err());
        assert!(parse_args_from(["--input-dir", ".", "--selected-item", ""]).is_err());
        assert!(parse_args_from(["--input-dir", ".", "--selected-items", " , "]).is_err());

        let other = tempdir().unwrap();
        let outside = other.path().join("secret.mkv");
        assert!(selected_items_for(path_arg(dir.path()), &[path_arg(&outside)]).is_err());
    }

    #[test]
    fn test_exe_name_mode_default_and_overrides() {
        assert!(is_mkv_extract_exe("mkv-extract"));
        assert!(is_mkv_extract_exe("/usr/bin/mkv-extract"));
        assert!(is_mkv_extract_exe(r"C:\tools\MKV-EXTRACT.EXE"));
        assert!(!is_mkv_extract_exe("mkv-cli"));
        assert!(!is_mkv_extract_exe("other-mkv-extract.exe"));

        let mode = |exe: &str, args: &[&str]| {
            let request = parse_args_with_exe(Some(exe), args.iter()).unwrap().request;
            assert_eq!(request.languages, Default::default());
            request.mode
        };
        assert_eq!(mode("mkv-cli", &["--input-dir", "."]), PipelineMode::Remux);
        assert_eq!(
            mode("mkv-cli", &["--input-dir", ".", "--extract"]),
            PipelineMode::Extract
        );
        assert_eq!(
            mode("mkv-extract", &["--input-dir", "."]),
            PipelineMode::Extract
        );
        assert_eq!(
            mode("mkv-extract", &["--input-dir", ".", "--remux"]),
            PipelineMode::Remux
        );
    }
}
