//! The relay server. `tracker-server` serves; `tracker-server add-invite`
//! prints a new invite code. Settings come from environment variables; see
//! `docs/self-hosting.md`.

use sha2::{Digest, Sha256};
use tracker_proto::InviteCode;
use tracker_server::{
    Command, Database, PostgresStorage, Settings, SqliteStorage, Storage, router,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env(|name| std::env::var(name).ok(), std::env::args().skip(1))?;
    match settings.database.clone() {
        Database::Sqlite(path) => run(SqliteStorage::open(path).await?, settings).await,
        Database::Postgres(config) => run(PostgresStorage::connect(*config).await?, settings).await,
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
