//! Binary entry point: run the MCP server over stdio or HTTP.

use std::io::{BufRead, Write};

use serde_json::Value;
use tracing_subscriber::EnvFilter;

use rabclip_mcp::config::Settings;
use rabclip_mcp::{http_app, protocol};

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("rabclip_mcp=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

/// Serve MCP over stdio: one JSON-RPC message per line on stdin, responses on
/// stdout, logs on stderr.
async fn run_stdio(settings: Settings) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let reader = stdin.lock();

    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => break,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(body) = serde_json::from_str::<Value>(line) else {
            let error = serde_json::json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": -32700, "message": "Parse error"},
            });
            writeln!(stdout, "{error}")?;
            stdout.flush()?;
            continue;
        };
        if let Some(response) = protocol::handle_body(&settings, None, &body).await {
            writeln!(stdout, "{response}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

async fn run_http(settings: Settings) -> Result<(), Box<dyn std::error::Error>> {
    let host = settings.mcp_host.clone();
    let port = settings.mcp_port;
    let app = http_app::build_app(settings);
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
    tracing::info!("RabClip MCP server listening on http://{host}:{port}");
    axum::serve(listener, app).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_tracing();
    let settings = Settings::from_env();
    if settings.mcp_transport == "stdio" {
        run_stdio(settings).await?;
    } else {
        run_http(settings).await?;
    }
    Ok(())
}
