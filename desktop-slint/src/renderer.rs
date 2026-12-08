//! Renderer selection (`MKV_RENDERER=software|opengl`) and config directory path.

use std::path::PathBuf;

pub const RENDERER_ENV: &str = "MKV_RENDERER";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    OpenGl,
    Software,
}

impl Renderer {
    pub fn from_env() -> Self {
        match std::env::var(RENDERER_ENV)
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("software") => Self::Software,
            _ => Self::OpenGl,
        }
    }

    pub fn slint_name(self) -> &'static str {
        match self {
            Self::OpenGl => "skia-opengl",
            Self::Software => "software",
        }
    }
}

pub fn config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(crate::diagnostics::IDENTIFIER))
}
