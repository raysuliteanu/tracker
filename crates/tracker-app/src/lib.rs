//! The application layer that Tracker's front ends share (ADR 0012): the write
//! path, name and project lookup, and configuration. It returns data and
//! errors; printing and terminal handling belong to each front end.

pub mod config;
pub mod context;
pub mod error;
pub mod ids;

pub use context::{AfterWrite, Context, Writer, find_project, now_ms, set_after_write};
pub use error::AppError;
