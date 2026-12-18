//! `tracker-server [ADDRESS]` serves the relay on ADDRESS, by default
//! 127.0.0.1:8080. Until deployment configuration (M2-C.9), it reads:
//!
//! - `TRACKER_SERVER_ORIGIN`: the public HTTPS origin, which proofs are bound to.
//! - `TRACKER_SERVER_SQLITE`: the database path, by default `tracker-server.sqlite3`.
//! - `TRACKER_SERVER_INVITE_REQUIRED=1`: require an invite code to create an account.

use tracker_server::{Config, SqliteStorage, router};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let origin = std::env::var("TRACKER_SERVER_ORIGIN")
        .map_err(|_| "set TRACKER_SERVER_ORIGIN to the relay's public HTTPS origin")?
        .parse()?;
    let config = Config {
        invite_required: std::env::var("TRACKER_SERVER_INVITE_REQUIRED").as_deref() == Ok("1"),
        ..Config::new(origin)
    };
    let database = std::env::var("TRACKER_SERVER_SQLITE")
        .unwrap_or_else(|_| "tracker-server.sqlite3".to_owned());
    let storage = SqliteStorage::open(&database).await?;
    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8080".to_owned());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    eprintln!("tracker-server listening on {}", listener.local_addr()?);
    let app = router(storage, config).into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app).await?;
    Ok(())
}
