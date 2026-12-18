use anyhow::Context as _;
use clap::Parser as _;
use tracing::level_filters::LevelFilter;
use tracker_cli::{Cli, error::AppError};

fn main() {
    init_tracing();
    tracing::debug!("tracker logging initialized");
    let result = tracker_cli::run(Cli::parse()).context("run tracker command");
    #[cfg(feature = "sync")]
    if let Some(warning) = tracker_cli::sync_warning() {
        eprintln!("{warning}");
    }
    if let Err(error) = result {
        eprintln!("{error:#}");
        std::process::exit(AppError::exit_code(&error));
    }
}

fn init_tracing() {
    let level = match std::env::var("TRACKER_LOG").as_deref() {
        Ok("debug") => LevelFilter::DEBUG,
        _ => LevelFilter::WARN,
    };

    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .without_time()
        .init();
}
