//! `tracker-server [ADDRESS]` serves the relay on ADDRESS, by default
//! 127.0.0.1:8080. Deployment configuration comes with M2-C.9.

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8080".to_owned());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    eprintln!("tracker-server listening on {}", listener.local_addr()?);
    axum::serve(listener, tracker_server::router()).await
}
