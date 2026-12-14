use anyhow::Context as _;

use crate::cli::{AdminCommand, Cli, Command, ConfigCommand};

pub fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        None => Ok(()),
        Some(Command::Admin(AdminCommand::Rebuild)) => {
            let mut store = tracker_store::Store::open_default().context("open Tracker store")?;
            store.rebuild().context("rebuild Tracker view")?;
            println!("rebuilt {}", store.path().display());
            Ok(())
        }
        Some(Command::Config(ConfigCommand::Path)) => {
            let paths = tracker_store::StorePaths::discover().context("discover Tracker paths")?;
            println!("config: {}", paths.config().display());
            println!("database: {}", paths.database().display());
            Ok(())
        }
        Some(_) => anyhow::bail!("command is not implemented yet"),
    }
}
