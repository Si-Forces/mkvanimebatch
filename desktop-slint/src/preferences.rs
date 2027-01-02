//! Per-user language preferences saved under `<config dir>/com.mkvanimebatch.desktop/languages`,
//! coordinated across instances with an exclusive OS lock on `languages.lock`, plus the file
//! replacement helper shared with the theme preference.

use mkv_core::language::{canonical, LanguagePreferences};
use mkv_desktop_core::language::{LanguageCommitError, LanguageFile, LanguageStore};
use std::fs::{self, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FILE: &str = "languages";
const LOCK_FILE: &str = "languages.lock";
const LOCK_TIMEOUT: Duration = Duration::from_millis(500);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// Reads exactly what `write` writes, so anything else is reported instead of half applied.
fn parse(text: &str) -> Option<LanguagePreferences> {
    let mut lines = text.lines();
    let mut read = |key, default| {
        let code = lines.next()?.strip_prefix(key)?.strip_prefix('=')?;
        if code == default {
            return Some(None);
        }
        (canonical(code) == Some(code)).then(|| Some(code.to_owned()))
    };
    let prefs = LanguagePreferences {
        video: read("video", "original")?,
        audio: read("audio", "auto")?,
        subtitle: read("subtitle", "auto")?,
    };
    lines.next().is_none().then_some(prefs)
}

fn load(dir: &Path) -> LanguageFile {
    match fs::read(dir.join(FILE)) {
        Ok(bytes) => match std::str::from_utf8(&bytes).ok().and_then(parse) {
            Some(prefs) => LanguageFile::Valid(prefs),
            None => LanguageFile::Corrupt,
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => LanguageFile::Absent,
        Err(error) => LanguageFile::ReadError(error.to_string()),
    }
}

/// Takes an exclusive OS lock on persistent `languages.lock`, retrying contention for up to 500 ms.
fn lock_exclusive(dir: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(dir)?;
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))?;
    let deadline = Instant::now() + LOCK_TIMEOUT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "timed out waiting for languages.lock",
                    ));
                };
                std::thread::sleep(remaining.min(LOCK_RETRY_INTERVAL));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// A failed save, or one from another running instance, must leave the previous file whole.
pub(crate) fn replace_file(dir: &Path, name: &str, text: &str) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    fs::write(&temp, text)
        .and_then(|()| fs::rename(&temp, dir.join(name)))
        .inspect_err(|_| drop(fs::remove_file(&temp)))
}

fn write(dir: &Path, prefs: &LanguagePreferences) -> io::Result<()> {
    let text = format!(
        "video={}\naudio={}\nsubtitle={}\n",
        prefs.video.as_deref().unwrap_or("original"),
        prefs.audio.as_deref().unwrap_or("auto"),
        prefs.subtitle.as_deref().unwrap_or("auto"),
    );
    replace_file(dir, FILE, &text)
}

fn commit(
    dir: &Path,
    plan: &mut dyn FnMut(LanguageFile) -> Option<LanguagePreferences>,
) -> Result<(), LanguageCommitError> {
    let lock = lock_exclusive(dir).map_err(|e| LanguageCommitError::Lock(e.to_string()))?;
    let read = load(dir);
    let outcome = match plan(read.clone()) {
        Some(prefs) => write(dir, &prefs).map_err(|error| LanguageCommitError::Write {
            read,
            error: error.to_string(),
        }),
        None => Ok(()),
    };
    let _ = lock.unlock();
    drop(lock);
    outcome
}

pub(crate) fn store(config: Option<PathBuf>) -> LanguageStore {
    let loaded = config.as_deref().map_or(LanguageFile::Absent, load);
    match &loaded {
        LanguageFile::Corrupt => {
            tracing::warn!("Cannot load language preferences: invalid content");
        }
        LanguageFile::ReadError(error) => {
            tracing::warn!("Cannot load language preferences: {error}");
        }
        LanguageFile::Absent | LanguageFile::Valid(_) => {}
    }
    LanguageStore {
        loaded,
        commit: Box::new(move |plan| {
            let result = match config.as_deref() {
                Some(dir) => commit(dir, plan),
                None => Err(LanguageCommitError::Lock(
                    "no user configuration directory".into(),
                )),
            };
            if let Err(error) = &result {
                match error {
                    LanguageCommitError::Lock(msg) => {
                        tracing::warn!("Cannot lock language preferences: {msg}");
                    }
                    LanguageCommitError::Write { error, .. } => {
                        tracing::warn!("Cannot save language preferences: {error}");
                    }
                }
            }
            result
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rejects_missing_and_non_canonical_entries() {
        let saved = parse("video=original\naudio=eng\nsubtitle=auto\n").unwrap();
        assert_eq!(saved.audio.as_deref(), Some("eng"));
        assert_eq!((saved.video, saved.subtitle), (None, None));
        for corrupt in [
            "video=original\naudio=auto\n",
            "video=original\naudio=en\nsubtitle=auto\n",
        ] {
            assert_eq!(parse(corrupt), None, "{corrupt:?}");
        }
    }

    #[test]
    fn load_distinguishes_invalid_utf8_from_os_read_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), LanguageFile::Absent);

        fs::write(dir.path().join(FILE), [0xff, 0xfe]).unwrap();
        assert_eq!(load(dir.path()), LanguageFile::Corrupt);

        fs::remove_file(dir.path().join(FILE)).unwrap();
        fs::create_dir(dir.path().join(FILE)).unwrap();
        assert!(matches!(load(dir.path()), LanguageFile::ReadError(_)));
    }

    #[test]
    fn two_process_worker() {
        let Some(mode) = std::env::var_os("MKV_TEST_LANG_WORKER") else {
            return;
        };
        let dir = PathBuf::from(std::env::var_os("MKV_TEST_LANG_DIR").unwrap());
        let ready = PathBuf::from(std::env::var_os("MKV_TEST_LANG_READY").unwrap());
        let go = PathBuf::from(std::env::var_os("MKV_TEST_LANG_GO").unwrap());

        if mode == "lock" {
            let lock = lock_exclusive(&dir).unwrap();
            fs::write(&ready, "ready").unwrap();
            while !go.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = lock.unlock();
            return;
        }

        let result_path = PathBuf::from(std::env::var_os("MKV_TEST_LANG_RESULT").unwrap());
        let audio = std::env::var("MKV_TEST_LANG_AUDIO")
            .ok()
            .filter(|s| !s.is_empty());
        let subtitle = std::env::var("MKV_TEST_LANG_SUBTITLE")
            .ok()
            .filter(|s| !s.is_empty());

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        struct NoopPub;
        impl mkv_desktop_core::actor::Publisher for NoopPub {
            fn state(&self, _: &mkv_desktop_core::actor::ViewState) {}
            fn logs(&self, _: &mkv_desktop_core::log::LogBatch) {}
        }
        #[derive(Clone, Default)]
        struct NoopInspector;
        impl mkv_desktop_core::inspection::Inspector for NoopInspector {
            fn inspect(
                &self,
                _: u64,
                _: String,
                _: bool,
            ) -> impl std::future::Future<
                Output = Result<
                    (
                        mkv_core::manifest::InspectionManifest,
                        mkv_desktop_core::DirectoryIdentity,
                    ),
                    String,
                >,
            > + Send
                   + use<> {
                async { Err("unused".into()) }
            }
            async fn clear_cache(&self) -> Result<(), String> {
                Ok(())
            }
        }
        #[derive(Clone, Default)]
        struct NoopLauncher;
        impl mkv_desktop_core::control::Launcher for NoopLauncher {
            async fn resolve(
                &self,
                _: mkv_core::request::BatchRequest,
            ) -> Result<mkv_core::request::EffectiveSettings, String> {
                Err("unused".into())
            }
            async fn launch(
                &self,
                _: mkv_core::request::BatchRequest,
                _: mkv_desktop_core::actor::ActorSink,
            ) -> Result<u64, String> {
                Err("unused".into())
            }
            async fn stop(&self, _: mkv_desktop_core::control::StopTarget) -> Result<(), String> {
                Ok(())
            }
        }
        #[derive(Clone, Default)]
        struct NoopSampler;
        impl mkv_desktop_core::telemetry::Sampler for NoopSampler {
            async fn sample(&self) -> Result<mkv_desktop_core::telemetry::TelemetryData, String> {
                Err("unused".into())
            }
        }

        let core = mkv_desktop_core::actor::Core::spawn(
            rt.handle().clone(),
            NoopPub,
            mkv_desktop_core::actor::Ports {
                inspector: NoopInspector,
                launcher: NoopLauncher,
                sampler: NoopSampler,
                languages: store(Some(dir)),
            },
        );
        let _ = rt.block_on(core.state()).unwrap();
        fs::write(&ready, "ready").unwrap();
        while !go.exists() {
            std::thread::sleep(Duration::from_millis(2));
        }

        let saved = rt
            .block_on(
                core.dispatch(mkv_desktop_core::actor::Intent::SaveLanguages(
                    LanguagePreferences {
                        video: None,
                        audio,
                        subtitle,
                    }
                    .into(),
                )),
            )
            .unwrap();
        let state = rt.block_on(core.state()).unwrap().languages;
        let has_conflict = state.conflicts.iter().any(Option::is_some);
        fs::write(
            result_path,
            format!(
                "saved={saved}\nconflict={has_conflict}\naudio={}\nsubtitle={}\n",
                state.active.audio.as_deref().unwrap_or(""),
                state.active.subtitle.as_deref().unwrap_or(""),
            ),
        )
        .unwrap();
    }

    fn wait_for(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !path.exists() {
            assert!(Instant::now() < deadline, "timed out waiting for {path:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn spawn_worker(
        dir: &Path,
        mode: &str,
        ready: &Path,
        go: &Path,
        result: Option<&Path>,
        audio: &str,
        subtitle: &str,
    ) -> std::process::Child {
        let exe = std::env::current_exe().unwrap();
        let mut cmd = std::process::Command::new(exe);
        cmd.args(["--exact", "preferences::tests::two_process_worker"])
            .stdout(std::process::Stdio::null())
            .env("MKV_TEST_LANG_WORKER", mode)
            .env("MKV_TEST_LANG_DIR", dir)
            .env("MKV_TEST_LANG_READY", ready)
            .env("MKV_TEST_LANG_GO", go)
            .env("MKV_TEST_LANG_AUDIO", audio)
            .env("MKV_TEST_LANG_SUBTITLE", subtitle);
        if let Some(result) = result {
            cmd.env("MKV_TEST_LANG_RESULT", result);
        }
        cmd.spawn().unwrap()
    }

    #[test]
    fn overlapping_saves_and_lock_timeout_across_processes() {
        // 1. Overlapping independent edits in two separate processes both survive.
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &LanguagePreferences::default()).unwrap();
        let sync = tempfile::tempdir().unwrap();
        let ready_a = sync.path().join("ready_a");
        let ready_b = sync.path().join("ready_b");
        let go = sync.path().join("go");
        let res_a = sync.path().join("res_a");
        let res_b = sync.path().join("res_b");

        let mut a = spawn_worker(dir.path(), "save", &ready_a, &go, Some(&res_a), "eng", "");
        let mut b = spawn_worker(dir.path(), "save", &ready_b, &go, Some(&res_b), "", "fin");
        wait_for(&ready_a);
        wait_for(&ready_b);
        fs::write(&go, "go").unwrap();
        assert!(a.wait().unwrap().success());
        assert!(b.wait().unwrap().success());
        assert!(fs::read_to_string(&res_a).unwrap().contains("saved=true"));
        assert!(fs::read_to_string(&res_b).unwrap().contains("saved=true"));
        assert_eq!(
            load(dir.path()),
            LanguageFile::Valid(LanguagePreferences {
                video: None,
                audio: Some("eng".into()),
                subtitle: Some("fin".into()),
            })
        );

        // 2. Overlapping conflicting edits: one wins, the other conflicts and leaves disk intact.
        let dir2 = tempfile::tempdir().unwrap();
        write(dir2.path(), &LanguagePreferences::default()).unwrap();
        let sync2 = tempfile::tempdir().unwrap();
        let ready_a = sync2.path().join("ready_a");
        let ready_b = sync2.path().join("ready_b");
        let go = sync2.path().join("go");
        let res_a = sync2.path().join("res_a");
        let res_b = sync2.path().join("res_b");

        let mut a = spawn_worker(dir2.path(), "save", &ready_a, &go, Some(&res_a), "eng", "");
        let mut b = spawn_worker(dir2.path(), "save", &ready_b, &go, Some(&res_b), "jpn", "");
        wait_for(&ready_a);
        wait_for(&ready_b);
        fs::write(&go, "go").unwrap();
        assert!(a.wait().unwrap().success());
        assert!(b.wait().unwrap().success());
        let out_a = fs::read_to_string(&res_a).unwrap();
        let out_b = fs::read_to_string(&res_b).unwrap();
        let a_won = out_a.contains("saved=true");
        let b_won = out_b.contains("saved=true");
        assert_ne!(
            a_won, b_won,
            "exactly one must win: A={out_a:?}, B={out_b:?}"
        );
        let (winner_audio, loser_out) = if a_won {
            ("eng", out_b)
        } else {
            ("jpn", out_a)
        };
        assert!(loser_out.contains("conflict=true"), "{loser_out}");
        assert!(
            loser_out.contains("audio=\n"),
            "loser active unchanged: {loser_out}"
        );
        assert_eq!(
            load(dir2.path()),
            LanguageFile::Valid(LanguagePreferences {
                video: None,
                audio: Some(winner_audio.into()),
                subtitle: None,
            })
        );

        // 3. Separate process holding languages.lock causes timeout and unchanged disk contents.
        let dir3 = tempfile::tempdir().unwrap();
        write(dir3.path(), &LanguagePreferences::default()).unwrap();
        let sync3 = tempfile::tempdir().unwrap();
        let ready_lock = sync3.path().join("ready_lock");
        let go_lock = sync3.path().join("go_lock");
        let mut holder = spawn_worker(dir3.path(), "lock", &ready_lock, &go_lock, None, "", "");
        wait_for(&ready_lock);

        let err = commit(dir3.path(), &mut |_| {
            Some(LanguagePreferences {
                video: None,
                audio: Some("eng".into()),
                subtitle: None,
            })
        })
        .unwrap_err();
        assert!(matches!(err, LanguageCommitError::Lock(_)), "{err:?}");
        assert_eq!(
            load(dir3.path()),
            LanguageFile::Valid(LanguagePreferences::default())
        );

        fs::write(&go_lock, "release").unwrap();
        assert!(holder.wait().unwrap().success());
        assert!(dir3.path().join(LOCK_FILE).exists());
        assert!(commit(dir3.path(), &mut |_| {
            Some(LanguagePreferences {
                video: None,
                audio: Some("eng".into()),
                subtitle: None,
            })
        })
        .is_ok());
        assert_eq!(
            load(dir3.path()),
            LanguageFile::Valid(LanguagePreferences {
                video: None,
                audio: Some("eng".into()),
                subtitle: None,
            })
        );
    }
}
