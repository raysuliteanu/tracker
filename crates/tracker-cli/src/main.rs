use clap::Parser as _;
use tracing::level_filters::LevelFilter;
use tracker_cli::{Cli, error::AppError};

fn main() {
    init_tracing();
    tracing::debug!("tracker logging initialized");
    let result = tracker_cli::run(Cli::parse());
    #[cfg(feature = "sync")]
    if let Some(warning) = tracker_cli::sync_warning() {
        eprintln!("{warning}");
    }
    if let Err(error) = result {
        let code = AppError::exit_code(&error);
        if code == 1 {
            // A fault in Tracker or its environment: keep the context chain.
            eprintln!("{:#}", error.context("run tracker command"));
        } else {
            // A problem with what the user asked for, shown as clap shows its
            // own errors, with the command's usage when the input was invalid.
            match tracker_cli::usage_error(&format!("{error:#}")).filter(|_| code == 2) {
                Some(rendered) => eprint!("{rendered}"),
                None => eprintln!("error: {error:#}"),
            }
        }
        std::process::exit(code);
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
