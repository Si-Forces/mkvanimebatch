//! The toolkit-agnostic Desktop Core (ADR-0016): the Engine Bridge that runs `mkv-core` jobs for
//! a desktop UI, with no dependency on any UI toolkit.

pub mod actor;
pub mod control;
pub mod coordinator;
pub mod draft;
pub mod inspection;
pub mod inspector;
pub mod job;
pub mod language;
pub mod log;
pub mod presentation;
pub mod queue;
pub mod snapshot;
pub mod telemetry;

pub use job::DirectoryIdentity;
