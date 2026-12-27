use sf_web::{app, config::Config, Api};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let config = Config::from_env()?;
    let listener = tokio::net::TcpListener::bind(config.address).await?;
    let address = listener.local_addr()?;
    println!("HORAI http://{address}");
    println!("API token: {}", config.token_note);
    axum::serve(
        listener,
        app(address, config.token, Api::new(config.scenarios)),
    )
    .await
}
