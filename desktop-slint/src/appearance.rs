//! Light/dark theme preference saved under `<config dir>/com.mkvanimebatch.desktop/appearance`.

use mkv_anime_batch_ui::{App, Theme};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};

const FILE: &str = "appearance";

pub(crate) fn load_dark(dir: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(dir.join(FILE)).ok()?;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "theme" {
                return match v.trim() {
                    "dark" => Some(true),
                    "light" => Some(false),
                    _ => None,
                };
            }
        }
    }
    None
}

fn save_dark(dir: &Path, dark: bool) {
    let _ = std::fs::create_dir_all(dir);
    let value = if dark {
        "theme=dark\n"
    } else {
        "theme=light\n"
    };
    if let Err(error) = std::fs::write(dir.join(FILE), value) {
        tracing::warn!("Cannot save theme preference in {}: {error}", dir.display());
    }
}

pub(crate) fn wire(app: &App, config: Option<PathBuf>) {
    if let Some(dark) = config.as_deref().and_then(load_dark) {
        app.global::<Theme>().invoke_set_dark(dark);
    }
    let window = app.as_weak();
    app.global::<Theme>().on_toggle(move || {
        if let Some(app) = window.upgrade() {
            let theme = app.global::<Theme>();
            let next = !theme.get_dark();
            theme.invoke_set_dark(next);
            if let Some(dir) = config.as_deref() {
                save_dark(dir, next);
            }
        }
    });
}
