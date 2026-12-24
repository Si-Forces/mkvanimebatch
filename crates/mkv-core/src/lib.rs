//! Core domain and batch pipeline for anime fansub collections.

#[cfg(panic = "abort")]
compile_error!(
    "keep panic = \"unwind\" so engine workers and the desktop bridge isolate item panics as JoinErrors"
);

pub mod assets;
mod cpu;
pub mod domain;
pub mod ebml;
pub mod extract;
pub mod fonts;
mod inspect;
pub mod item_id;
pub mod language;
pub mod log_line;
pub mod manifest;
pub mod media_tool;
pub mod pipeline;
pub mod preset;
pub mod remux;
mod remux_plan;
pub mod request;
pub mod scan;
