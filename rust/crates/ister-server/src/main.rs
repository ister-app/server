use ister_config::Config;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Config::load()?;
    ister_server::logging::init(&config);
    if let Err(error) = ister_server::run::run(config).await {
        tracing::error!("The server cannot run: {error:#}");
        return Err(error);
    }
    Ok(())
}
