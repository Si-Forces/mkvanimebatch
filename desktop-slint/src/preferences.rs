//! Per-user language preferences saved under `<config dir>/com.mkvanimebatch.desktop/languages`,
//! and the file replacement shared with the theme preference.

use mkv_core::language::{canonical, LanguagePreferences};
use mkv_desktop_core::language::LanguageStore;
use std::path::{Path, PathBuf};
use std::{fs, io};

const FILE: &str = "languages";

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

fn load(dir: &Path) -> Result<Option<LanguagePreferences>, String> {
    match fs::read_to_string(dir.join(FILE)) {
        Ok(text) => parse(&text).map(Some).ok_or("invalid content".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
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

pub(crate) fn store(config: Option<PathBuf>) -> LanguageStore {
    let loaded = config.as_deref().map_or(Ok(None), load);
    LanguageStore {
        loaded: loaded.inspect_err(|e| tracing::warn!("Cannot load language preferences: {e}")),
        save: Box::new(move |prefs| {
            config
                .as_deref()
                .ok_or("no user configuration directory".into())
                .and_then(|dir| write(dir, prefs).map_err(|e| e.to_string()))
                .inspect_err(|e| tracing::warn!("Cannot save language preferences: {e}"))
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
}
