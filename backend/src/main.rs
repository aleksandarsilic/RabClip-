use rabclip_backend::api::{create_app, AppState};
use rabclip_backend::config::Config;
use rabclip_backend::migrations;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("rabclip_backend=info,tower_http=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = Config::from_env();
    let host = config.host.clone();
    let port = config.port;
    let self_host = config.self_host;
    let run_worker = config.run_worker;

    let state = AppState::new(config.clone());
    if let Some(pool) = state.db.clone() {
        match migrations::run_migrations(&pool).await {
            Ok(0) => tracing::debug!("Database schema is up to date"),
            Ok(count) => tracing::info!(count, "Applied database migrations"),
            Err(error) => {
                tracing::error!(%error, "Database migrations failed; refusing to start");
                std::process::exit(1);
            }
        }
    } else {
        tracing::warn!("No database pool is available; skipping migrations");
    }

    if run_worker {
        if let Some(pool) = state.db.clone() {
            tracing::info!("Starting embedded local render worker");
            rabclip_backend::worker::spawn(pool, (*state.config).clone());
        } else {
            tracing::warn!("RUN_WORKER is enabled but no database pool is available");
        }
    }

    let app = create_app(state);

    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
    tracing::info!(
        host = %host,
        port = port,
        self_host = self_host,
        "RabClip Rust API listening"
    );
    axum::serve(listener, app).await
}
