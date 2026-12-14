use anyhow::Context as _;
use clap::Parser as _;
use tracing::level_filters::LevelFilter;
use tracker_cli::Cli;

fn main() -> anyhow::Result<()> {
    init_tracing();
    tracing::debug!("tracker logging initialized");
    tracker_cli::run(Cli::parse()).context("run tracker command")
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
