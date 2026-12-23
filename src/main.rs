//! `rag-mcp`: the RAG server over streamable HTTP on :8080/mcp, stateless and with JSON responses.
//! Required: DATABASE_URL, GATEWAY_URL and RAG_PROFILE (deployment profile YAML). Optional: GATEWAY_API_KEY,
//! RAG_CEILING (ceiling YAML), RAG_BIND (0.0.0.0), RAG_PORT (8080) and RAG_HOSTS (accepted Host headers).
//! The 0.1 names (RAG_PERFIL, RAG_TECHO, RAG_DIRECCION, RAG_PUERTO) are still read when the new one is not set.

use std::{path::Path, sync::Arc};

use anyhow::{Context, anyhow};
use rag_mcp::{Ceiling, Config, Profile, Rag, Server};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use tokio_util::sync::CancellationToken;

/// Host headers accepted when RAG_HOSTS is not set. Add your container names in RAG_HOSTS.
const DEFAULT_HOSTS: &str = "localhost,127.0.0.1";

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn required(name: &str) -> anyhow::Result<String> {
    variable(name).ok_or_else(|| anyhow!("missing variable {name}"))
}

/// The new name, or the 0.1 one.
fn renamed(name: &str, old: &str) -> Option<String> {
    variable(name).or_else(|| variable(old))
}

async fn shutdown(token: CancellationToken) {
    let ctrl_c = async { tokio::signal::ctrl_c().await.ok() };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    token.cancel();
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    // Read once at startup; a broken profile or ceiling stops the server.
    let profile = renamed("RAG_PROFILE", "RAG_PERFIL")
        .ok_or_else(|| anyhow!("missing variable RAG_PROFILE"))?;
    let profile = Profile::load(Path::new(&profile))?;
    let ceiling = renamed("RAG_CEILING", "RAG_TECHO")
        .map(|path| Ceiling::load(&profile, Path::new(&path)))
        .transpose()?;
    let rag = Arc::new(Rag::new(Config {
        profile,
        gateway_url: required("GATEWAY_URL")?,
        key: std::env::var("GATEWAY_API_KEY").unwrap_or_default(),
        database_url: required("DATABASE_URL")?,
        ceiling,
    })?);
    let port: u16 = renamed("RAG_PORT", "RAG_PUERTO")
        .map_or(Ok(8080), |p| p.parse())
        .context("RAG_PORT")?;
    let hosts = std::env::var("RAG_HOSTS").unwrap_or_else(|_| DEFAULT_HOSTS.into());
    let name = rag.name().to_string();

    let token = CancellationToken::new();
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_allowed_hosts(
            hosts
                .split(',')
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(String::from),
        )
        .with_cancellation_token(token.child_token());
    let service = StreamableHttpService::new(
        move || Ok(Server(rag.clone())),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    let routes = axum::Router::new().route_service("/mcp", service);
    let bind = renamed("RAG_BIND", "RAG_DIRECCION").unwrap_or_else(|| "0.0.0.0".into());
    let listener = tokio::net::TcpListener::bind((bind.as_str(), port)).await?;
    tracing::info!(name, port, "rag-mcp listening on /mcp");
    axum::serve(listener, routes)
        .with_graceful_shutdown(shutdown(token))
        .await?;
    Ok(())
}
