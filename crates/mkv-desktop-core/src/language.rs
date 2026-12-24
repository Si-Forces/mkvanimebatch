//! App-wide language choices, separate from each mode's live settings draft.

use crate::presentation::language_text;
use mkv_core::domain::lang_label;
use mkv_core::language::{canonical, matching_languages, named, LanguagePreferences};

type SaveLanguages = Box<dyn Fn(&LanguagePreferences) -> Result<(), String> + Send>;

/// What the host read at startup (`None` on first launch) and how it saves later choices.
pub struct LanguageStore {
    pub loaded: Result<Option<LanguagePreferences>, String>,
    pub save: SaveLanguages,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LanguageView {
    pub active: LanguagePreferences,
    /// No choices have been saved yet.
    pub setup: bool,
    pub warning: Option<String>,
}

impl LanguageView {
    pub(crate) fn load(store: &LanguageStore) -> Self {
        Self {
            active: store.loaded.clone().ok().flatten().unwrap_or_default(),
            setup: matches!(store.loaded, Ok(None)),
            warning: store.loaded.is_err().then(|| {
                "Saved language preferences could not be read. Using defaults for this session. Saving in Settings will overwrite the file.".into()
            }),
        }
    }

    pub(crate) fn save(&mut self, active: LanguagePreferences, store: &LanguageStore) {
        self.warning = (store.save)(&active).err().map(|_| {
            "Could not save language preferences. Changes apply for this session only.".into()
        });
        self.setup = false;
        self.active = active;
    }

    pub fn summary(&self) -> String {
        let name =
            |code: &Option<String>, default| code.as_deref().map_or(default, lang_label).to_owned();
        format!(
            "Video {}  ·  Audio {}  ·  Subtitles {}",
            name(&self.active.video, "Keep original"),
            name(&self.active.audio, "Automatic"),
            name(&self.active.subtitle, "Automatic"),
        )
    }
}

/// A picker's text for `code`. `automatic` names its empty choice; the manual picker has none.
pub fn label(automatic: &str, code: &str) -> String {
    match code {
        "" => automatic.into(),
        "custom" => "Custom".into(),
        _ => language_text(code),
    }
}

/// The options matching `query`, best first because Enter takes the first one.
pub fn search(automatic: &str, query: &str) -> Vec<(&'static str, String)> {
    let query = query.trim().to_lowercase();
    let mut codes: Vec<_> = matching_languages(&query).collect();
    let extras: &[&str] = match automatic {
        "" => &["und", "custom"],
        _ => &[""],
    };
    // A regional tag such as pt-BR needs Custom.
    let regional = automatic.is_empty() && query.contains('-') && codes.is_empty();
    // A short code like "fi" also occurs in names.
    let exact = canonical(&query).or_else(|| named(&query));
    if let Some(code) = exact.filter(|code| !codes.contains(code)) {
        codes.push(code);
    }
    let starts = |text: &str| text.to_lowercase().starts_with(&query);
    let mut options: Vec<_> = extras
        .iter()
        .filter(|&&code| starts(&label(automatic, code)) || (regional && code == "custom"))
        .chain(&codes)
        .map(|&code| (code, label(automatic, code)))
        .collect();
    options.sort_by_key(|(code, text)| {
        let custom = regional && *code == "custom";
        (!custom, Some(*code) != exact, !starts(text))
    });
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ranks_exact_and_plain_names_first() {
        for (query, expected) in [
            ("", ""),
            ("English", "eng"),
            ("Chinese", "zho"),
            ("Greek", "ell"),
            ("portu", "por"),
            ("Persian", "fas"),
            ("Norwegian", "nor"),
            ("fre", "fra"),
            ("fi", "fin"),
        ] {
            assert_eq!(search("Automatic", query)[0].0, expected, "{query}");
        }
        for (query, expected) in [("pt-BR", "custom"), ("afro-asiatic", "afa"), ("", "und")] {
            assert_eq!(search("", query)[0].0, expected, "{query}");
        }
    }
}
