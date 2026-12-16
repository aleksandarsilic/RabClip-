//! Standalone local render worker.
//!
//! Polls the database for queued tasks and runs the local Rust engine. Useful
//! when the API is deployed without `RUN_WORKER` so rendering happens on a
//! separate machine that shares the database, Redis and clip storage.

use rabclip_backend::api::connect_pool;
use rabclip_backend::config::Config;
use rabclip_backend::migrations;
use rabclip_backend::worker;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("rabclip_backend=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = Config::from_env();
    let Some(pool) = connect_pool(&config) else {
        tracing::error!("Could not build a database pool; check DATABASE_URL");
        std::process::exit(1);
    };

    match sqlx::query("SELECT 1").execute(&pool).await {
        Ok(_) => tracing::info!("RabClip local worker connected to the database"),
        Err(error) => {
            tracing::error!(%error, "Could not reach the database");
            std::process::exit(1);
        }
    }

    match migrations::run_migrations(&pool).await {
        Ok(0) => tracing::debug!("Database schema is up to date"),
        Ok(count) => tracing::info!(count, "Applied database migrations"),
        Err(error) => {
            tracing::error!(%error, "Database migrations failed; refusing to start");
            std::process::exit(1);
        }
    }

    tracing::info!(
        clips_dir = %config.clips_dir_path().display(),
        poll_seconds = config.worker_poll_seconds,
        "RabClip local render worker watching for queued tasks"
    );
    worker::run(pool, config).await;
    Ok(())
}
