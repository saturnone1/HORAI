use sf_web::{config::Config, serve};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    serve(Config::from_env()?).await
}
