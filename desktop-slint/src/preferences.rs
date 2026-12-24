//! Per-user language preferences stored alongside appearance.

use mkv_core::domain::unique_file_token;
use mkv_core::language::{canonical, LanguagePreferences};
use mkv_desktop_core::language::{LanguageLoad, LanguageStore};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const FILE: &str = "languages";

pub(crate) struct LanguageFile(pub(crate) Option<PathBuf>);

fn parse(text: &str) -> Option<LanguagePreferences> {
    let mut fields = std::collections::HashMap::new();
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        if fields.insert(key.trim(), value.trim()).is_some() {
            return None;
        }
    }
    let read = |key, default| {
        let code = *fields.get(key)?;
        if code == default {
            Some(None)
        } else {
            canonical(code)
                .filter(|&tag| tag == code)
                .map(|tag| Some(tag.to_owned()))
        }
    };
    if fields.len() != 3 {
        return None;
    }
    Some(LanguagePreferences {
        video: read("video", "original")?,
        audio: read("audio", "auto")?,
        subtitle: read("subtitle", "auto")?,
    })
}

fn write(dir: &Path, prefs: &LanguagePreferences) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let text = format!(
        "video={}\naudio={}\nsubtitle={}\n",
        prefs.video.as_deref().unwrap_or("original"),
        prefs.audio.as_deref().unwrap_or("auto"),
        prefs.subtitle.as_deref().unwrap_or("auto"),
    );
    let temp = dir.join(format!("{FILE}.{}.tmp", unique_file_token()));
    let result = fs::write(&temp, text).and_then(|_| fs::rename(&temp, dir.join(FILE)));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

impl LanguageStore for LanguageFile {
    fn load(&self) -> LanguageLoad {
        let Some(dir) = &self.0 else {
            return LanguageLoad::Absent;
        };
        let path = dir.join(FILE);
        match fs::read_to_string(&path) {
            Ok(text) => match parse(&text) {
                Some(prefs) => LanguageLoad::Loaded(prefs),
                None => {
                    tracing::warn!(
                        "Cannot load language preferences from {}: invalid content",
                        path.display()
                    );
                    LanguageLoad::Corrupt
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => LanguageLoad::Absent,
            Err(e) => {
                tracing::warn!(
                    "Cannot load language preferences from {}: {e}",
                    path.display()
                );
                LanguageLoad::Corrupt
            }
        }
    }

    fn save(&self, prefs: &LanguagePreferences) -> Result<(), String> {
        self.0
            .as_deref()
            .ok_or_else(|| "No user configuration directory".to_owned())
            .and_then(|dir| {
                write(dir, prefs).map_err(|e| format!("{}: {e}", dir.join(FILE).display()))
            })
            .inspect_err(|reason| tracing::warn!("Cannot save language preferences: {reason}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rejects_missing_duplicate_extra_and_non_canonical_entries() {
        assert_eq!(
            parse("video=original\naudio=eng\nsubtitle=auto\n"),
            Some(LanguagePreferences {
                video: None,
                audio: Some("eng".into()),
                subtitle: None,
            })
        );
        for corrupt in [
            "video=original\naudio=auto\n",
            "video=original\naudio=eng\naudio=jpn\nsubtitle=auto\n",
            "video=original\naudio=auto\nsubtitle=auto\nextra=jpn\n",
            "video=original\naudio=en\nsubtitle=auto\n",
        ] {
            assert_eq!(parse(corrupt), None, "{corrupt:?}");
        }
    }
}
