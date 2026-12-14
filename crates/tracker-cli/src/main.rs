use tracing::level_filters::LevelFilter;

fn main() -> anyhow::Result<()> {
    init_tracing();
    tracing::debug!("tracker logging initialized");
    Ok(())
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

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    #[test]
    fn error_context_is_readable() {
        let result: Result<(), std::io::Error> =
            Err(std::io::Error::other("configuration is unavailable"));
        let error = result
            .context("load tracker configuration")
            .expect_err("the sample error must exist");

        assert_eq!(
            format!("{error:#}"),
            "load tracker configuration: configuration is unavailable"
        );
    }
}
