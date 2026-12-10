//! Renderer selection (`MKV_RENDERER=software|opengl`, then the choice 2.0.0-rc.1 saved) and
//! config directory path.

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
            Some(_) => Self::OpenGl,
            // 2.0.0-rc.1 saved its software fallback here. Nothing clears it now: deleting the
            // file, or MKV_RENDERER=opengl for one start, goes back to the GPU.
            None if dirs::config_local_dir().is_some_and(|dir| {
                std::fs::read_to_string(dir.join(crate::diagnostics::IDENTIFIER).join("renderer"))
                    .is_ok_and(|text| text.trim() == "software")
            }) =>
            {
                Self::Software
            }
            None => Self::OpenGl,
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
