//! App-wide language choices, separate from each mode's live settings draft.

use crate::presentation::language_text;
use mkv_core::domain::lang_label;
use mkv_core::language::{canonical, matching_languages, named, LanguagePreferences};

pub trait LanguageStore: Send + 'static {
    fn load(&self) -> LanguageLoad;
    fn save(&self, prefs: &LanguagePreferences) -> Result<(), String>;
}

pub enum LanguageLoad {
    Loaded(LanguagePreferences),
    Absent,
    Corrupt(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LanguageView {
    pub active: LanguagePreferences,
    pub pending: Option<LanguagePreferences>,
    pub setup: bool,
    pub warning: Option<String>,
}

impl LanguageView {
    pub fn summary(&self) -> String {
        format!(
            "Video {}  ·  Audio {}  ·  Subtitles {}",
            self.active
                .video
                .as_deref()
                .map_or("Keep original", lang_label),
            self.active.audio.as_deref().map_or("Automatic", lang_label),
            self.active
                .subtitle
                .as_deref()
                .map_or("Automatic", lang_label),
        )
    }

    pub(crate) fn load(store: &dyn LanguageStore) -> Self {
        let mut view = Self::default();
        match store.load() {
            LanguageLoad::Loaded(prefs) => view.active = prefs,
            LanguageLoad::Absent => {
                view.setup = true;
                view.pending = Some(LanguagePreferences::default());
            }
            LanguageLoad::Corrupt(_) => {
                view.warning = Some(
                    "Saved language preferences could not be read. Using defaults for this session. Saving in Settings will overwrite the file.".into(),
                );
            }
        }
        view
    }

    /// Persist even unchanged choices on Save or first launch. Return whether previews changed.
    pub(crate) fn close(
        &mut self,
        pending: LanguagePreferences,
        save: bool,
        store: &dyn LanguageStore,
    ) -> bool {
        if !save && !self.setup {
            return false;
        }
        self.setup = false;
        let next = if save {
            pending
        } else {
            LanguagePreferences::default()
        };
        let changed = self.active != next;
        self.active = next;
        self.warning = store.save(&self.active).err().map(|_| {
            "Could not save language preferences. Changes apply for this session only.".into()
        });
        changed
    }
}

#[derive(Clone, Copy)]
pub enum LanguageField {
    Video,
    Audio,
    Subtitle,
    Manual,
}

impl LanguageField {
    pub fn label(self, code: &str) -> String {
        match (self, code) {
            (Self::Video, "") => "Keep original".into(),
            (Self::Audio, "") => "Automatic (prefers Japanese)".into(),
            (Self::Subtitle, "") => "Automatic (prefers Indonesian)".into(),
            (Self::Manual, "custom") => "Custom".into(),
            _ => language_text(code),
        }
    }

    pub fn search(self, query: &str) -> Vec<(&'static str, String)> {
        let query = query.trim().to_lowercase();
        let mut options = Vec::new();
        // A short code like "fi" also occurs in names. Put the exact match first for Enter.
        let exact = canonical(&query).or_else(|| named(&query));
        // Prefer Custom for regional tags, but keep hyphenated catalog matches first.
        let mut matches = matching_languages(&query).peekable();
        if matches!(self, Self::Manual) && query.contains('-') && matches.peek().is_none() {
            options.push(("custom", self.label("custom")));
        }
        if let Some(code) = exact {
            options.push((code, self.label(code)));
        }
        let extras: &[&str] = match self {
            Self::Manual => &["und", "custom"],
            _ => &[""],
        };
        for &code in extras {
            let text = self.label(code);
            if text.to_lowercase().starts_with(&query) {
                options.push((code, text));
            }
        }
        let start = options.len();
        for lang in matches.filter(|l| Some(l.code) != exact) {
            options.push((lang.code, format!("{} ({})", lang.name, lang.code)));
        }
        if !query.is_empty() {
            options[start..].sort_by_key(|(_, label)| !label.to_lowercase().starts_with(&query));
        }
        options
    }
}
