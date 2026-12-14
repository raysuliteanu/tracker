use anyhow::Context as _;
use tracing::level_filters::LevelFilter;

fn main() -> anyhow::Result<()> {
    init_tracing();
    tracing::debug!("tracker logging initialized");
    run().context("run tracker command")
}

fn run() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [admin, rebuild] if admin == "admin" && rebuild == "rebuild" => {
            let mut store = tracker_store::Store::open_default().context("open Tracker store")?;
            store.rebuild().context("rebuild Tracker view")?;
            println!("rebuilt {}", store.path().display());
            Ok(())
        }
        [config, path] if config == "config" && path == "path" => {
            let paths = tracker_store::StorePaths::discover().context("discover Tracker paths")?;
            println!("config: {}", paths.config().display());
            println!("database: {}", paths.database().display());
            Ok(())
        }
        _ => Ok(()),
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
