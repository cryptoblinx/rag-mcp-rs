//! `rag-mcp`: the RAG server over streamable HTTP on :8080/mcp, stateless and with JSON responses.
//! Required: DATABASE_URL, GATEWAY_URL and RAG_PERFIL (deployment profile YAML). Optional: GATEWAY_API_KEY,
//! RAG_TECHO (ceiling YAML), RAG_DIRECCION (0.0.0.0), RAG_PUERTO (8080) and RAG_HOSTS (accepted Host headers).

use std::{path::Path, sync::Arc};

use anyhow::{Context, bail};
use rag_mcp::{Config, Perfil, Rag, Servidor, cargar_techo};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use tokio_util::sync::CancellationToken;

/// Host headers accepted when RAG_HOSTS is not set. Add your container names in RAG_HOSTS.
const HOSTS_POR_DEFECTO: &str = "localhost,127.0.0.1";

fn variable(nombre: &str) -> anyhow::Result<String> {
    match std::env::var(nombre) {
        Ok(valor) if !valor.is_empty() => Ok(valor),
        _ => bail!("falta la variable {nombre}"),
    }
}

async fn apagado(token: CancellationToken) {
    let ctrl_c = async { tokio::signal::ctrl_c().await.ok() };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut senal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            senal.recv().await;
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
    let perfil = Perfil::cargar(Path::new(&variable("RAG_PERFIL")?))?;
    let techo = match std::env::var("RAG_TECHO") {
        Ok(ruta) if !ruta.is_empty() => Some(cargar_techo(&perfil, Path::new(&ruta))?),
        _ => None,
    };
    let rag = Arc::new(Rag::nuevo(Config {
        perfil,
        gateway_url: variable("GATEWAY_URL")?,
        llave: std::env::var("GATEWAY_API_KEY").unwrap_or_default(),
        database_url: variable("DATABASE_URL")?,
        techo,
    })?);
    let puerto: u16 = std::env::var("RAG_PUERTO")
        .ok()
        .map_or(Ok(8080), |p| p.parse())
        .context("RAG_PUERTO")?;
    let hosts = std::env::var("RAG_HOSTS").unwrap_or_else(|_| HOSTS_POR_DEFECTO.into());
    let nombre = rag.nombre().to_string();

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
    let servicio = StreamableHttpService::new(
        move || Ok(Servidor(rag.clone())),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    let rutas = axum::Router::new().route_service("/mcp", servicio);
    let direccion = std::env::var("RAG_DIRECCION").unwrap_or_else(|_| "0.0.0.0".into());
    let escucha = tokio::net::TcpListener::bind((direccion.as_str(), puerto)).await?;
    tracing::info!(nombre, puerto, "rag-mcp escuchando en /mcp");
    axum::serve(escucha, rutas)
        .with_graceful_shutdown(apagado(token))
        .await?;
    Ok(())
}
