//! The application layer that Tracker's front ends share (ADR 0012): the write
//! path, name and project lookup, and configuration. It returns data and
//! errors; printing and terminal handling belong to each front end.

pub mod activity;
pub mod config;
pub mod context;
pub mod dates;
pub mod devices;
pub mod doctor;
pub mod error;
pub mod export;
pub mod ids;
pub mod import;
pub mod notes;
pub mod people;
pub mod projects;
pub mod recurrence;
pub mod tasks;
pub mod text;
pub mod theme;

pub use context::{AfterWrite, Context, Writer, find_project, now_ms, set_after_write};
pub use dates::{date_format, format_date, format_timestamp, parse_due};
pub use error::AppError;
pub use recurrence::parse_recurrence;
