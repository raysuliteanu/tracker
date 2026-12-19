//! The relay server. `tracker-server` serves; `tracker-server add-invite`
//! prints a new invite code; `tracker-server help` lists the settings, which
//! come from environment variables; see `docs/self-hosting.md`.

use sha2::{Digest, Sha256};
use std::process::ExitCode;
use tracker_proto::InviteCode;

use tracker_server::{
    Command, Database, PostgresStorage, Settings, SqliteStorage, Storage, USAGE, router, wants_help,
};

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if wants_help(args.first().map(String::as_str)) {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    // Errors print plainly; a usage or settings mistake exits with 2.
    let settings = match Settings::from_env(|name| std::env::var(name).ok(), args.into_iter()) {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    let result = match settings.database.clone() {
        Database::Sqlite(path) => match SqliteStorage::open(path).await {
            Ok(storage) => run(storage, settings).await,
            Err(error) => Err(error.into()),
        },
        Database::Postgres(config) => match PostgresStorage::connect(*config).await {
            Ok(storage) => run(storage, settings).await,
            Err(error) => Err(error.into()),
        },
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run<S: Storage + Clone + 'static>(
    storage: S,
    settings: Settings,
) -> Result<(), Box<dyn std::error::Error>> {
    match settings.command {
        Command::AddInvite => {
            let mut code = [0; 32];
            getrandom::fill(&mut code).map_err(|error| error.to_string())?;
            storage.add_invite(&Sha256::digest(code).into()).await?;
            // Only the digest is stored, so this is the only time it is shown.
            println!("{}", InviteCode::from_bytes(code).to_base64url());
        }
        Command::Serve => {
            let listener = tokio::net::TcpListener::bind(&settings.address).await?;
            eprintln!("tracker-server listening on {}", listener.local_addr()?);
            let app = router(storage, settings.config)
                .into_make_service_with_connect_info::<std::net::SocketAddr>();
            axum::serve(listener, app).await?;
        }
    }
    Ok(())
}
