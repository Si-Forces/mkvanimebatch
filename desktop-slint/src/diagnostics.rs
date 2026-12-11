//! Tracing diagnostics to `<local data>/com.mkvanimebatch.desktop/logs/mkv-anime-batch.log` and stderr.

use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::Dispatch;
use tracing_subscriber::filter::{filter_fn, EnvFilter, LevelFilter};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{fmt, Layer};

const LOG_FILE_NAME: &str = "mkv-anime-batch.log";
const PANIC_TARGET: &str = "panic";
pub(crate) const IDENTIFIER: &str = "com.mkvanimebatch.desktop";
const MAX_LOG_BYTES: u64 = 1_048_576;

pub const LOG_FAILED_TITLE: &str = "Could not save Engine Diagnostics";

pub fn log_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join(IDENTIFIER).join("logs"))
}

fn open_log_file(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let path = dir.join(LOG_FILE_NAME);
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        File::create(&path)?;
    }
    OpenOptions::new().create(true).append(true).open(path)
}

pub fn init(log_dir: Option<&Path>) -> Option<String> {
    let (file_layer, failed) = match log_dir {
        Some(dir) => match open_log_file(dir) {
            Ok(file) => (
                Some(
                    fmt::layer()
                        .with_writer(Mutex::new(file))
                        .with_ansi(false)
                        .boxed(),
                ),
                None,
            ),
            Err(error) => (
                None,
                Some(format!(
                    "{} could not be opened ({error}). Engine Diagnostics are not saved until the next start.",
                    dir.join(LOG_FILE_NAME).display()
                )),
            ),
        },
        None => (
            None,
            Some(
                "The log directory could not be determined. Engine Diagnostics are not saved this session."
                    .to_owned(),
            ),
        ),
    };

    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::WARN.into())
        .from_env_lossy()
        .add_directive(
            format!("{PANIC_TARGET}=error")
                .parse()
                .expect("valid directive"),
        );

    let stderr_layer = fmt::layer()
        .with_writer(io::stderr)
        .with_ansi(io::stderr().is_terminal())
        .without_time()
        .with_target(false)
        .with_filter(filter_fn(|meta| meta.target() != PANIC_TARGET));

    let dispatch = Dispatch::new(
        tracing_subscriber::registry()
            .with(filter)
            .with(file_layer)
            .with(stderr_layer),
    );
    if tracing::dispatcher::set_global_default(dispatch).is_ok() {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            tracing::error!(target: PANIC_TARGET, "{info}");
            prev(info);
        }));
    }
    if let Some(msg) = &failed {
        tracing::warn!("{msg}");
    }
    failed
}
