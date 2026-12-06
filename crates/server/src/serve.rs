//! The `serve` command: startup, listeners and graceful shutdown.

use crate::certs::ensure_certs;
use crate::db::ensure_sqlite_parent;
use anyhow::{Context, Result};
use axum_server::tls_rustls::RustlsConfig;
use messenger_features::{AppState, Settings};
use messenger_store::Store;
use std::net::SocketAddr;
use std::time::Duration;

#[derive(clap::Args, Default)]
pub struct ServeArgs {
    #[arg(long)]
    pub host: Option<String>,
    #[arg(long)]
    pub port: Option<u16>,
}

pub async fn run_serve(args: ServeArgs) -> Result<()> {
    let mut settings = Settings::from_env().map_err(anyhow::Error::msg)?;
    if let Some(host) = args.host {
        settings.host = host;
    }
    if let Some(port) = args.port {
        settings.port = port;
    }
    if !settings.tls && !is_loopback(&settings.host) {
        tracing::warn!(
            "TLS is disabled and HOST is not loopback; traffic will be sent unencrypted"
        );
    }
    if !is_loopback(&settings.host) && settings.trusted_proxies.is_empty() {
        tracing::warn!(
            "TRUSTED_PROXIES is empty but HOST is not loopback; behind a reverse proxy every \
             client will share the proxy's IP, collapsing per-IP rate limits into one bucket"
        );
    }
    if !settings.trusted_proxies.is_empty() {
        tracing::info!(
            trusted_proxies = ?settings.trusted_proxies,
            "honouring X-Forwarded-For from the configured proxies"
        );
    }

    tokio::fs::create_dir_all(&settings.upload_dir)
        .await
        .with_context(|| format!("cannot create {}", settings.upload_dir.display()))?;
    tokio::fs::create_dir_all(&settings.cert_dir)
        .await
        .with_context(|| format!("cannot create {}", settings.cert_dir.display()))?;
    crate::permissions::restrict(&settings.upload_dir, 0o700);
    crate::permissions::restrict(&settings.cert_dir, 0o700);
    ensure_sqlite_parent(&settings.database_url)?;

    let store = Store::connect(&settings.database_url, settings.db_max_connections)
        .await
        .context("cannot connect to the database")?;
    store.migrate().await.context("database migration failed")?;
    store.ping().await.context("database is not responding")?;
    crate::db::restrict_sqlite_files(&settings.database_url);
    let backend = store.backend();

    let state = AppState::new(store, settings.clone());
    messenger_features::bootstrap_admin(&state)
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;

    // Periodic retention for sealed messages and long-deleted message
    // envelopes. Aborted when the listener stops, before the store is closed.
    let retention = tokio::spawn(retention_loop(
        state.clone(),
        settings.sealed_message_retention_secs,
        settings.deleted_message_retention_secs,
    ));

    let address: SocketAddr = format!("{}:{}", settings.host, settings.port)
        .parse()
        .with_context(|| {
            format!(
                "invalid HOST/PORT combination: {}:{}",
                settings.host, settings.port
            )
        })?;

    let app = messenger_features::build(state.clone());
    tracing::info!(
        %address,
        backend = ?backend,
        tls = settings.tls,
        uploads = %settings.upload_dir.display(),
        "messenger server listening"
    );

    if settings.tls {
        let (certificate, key) = ensure_certs(&settings.cert_dir, &settings.host)?;
        let config = RustlsConfig::from_pem_file(&certificate, &key)
            .await
            .context("cannot load TLS certificate")?;
        let handle = axum_server::Handle::new();
        let shutdown_handle = handle.clone();
        let shutdown_state = state.clone();
        tokio::spawn(async move {
            shutdown_signal().await;
            // Deliver a best-effort Close frame while the store is still open.
            shutdown_state.hub.close_all(1001, "server shutting down");
            tokio::time::sleep(Duration::from_millis(150)).await;
            shutdown_handle.graceful_shutdown(Some(Duration::from_secs(10)));
        });
        axum_server::bind_rustls(address, config)
            .handle(handle)
            .serve(app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .context("server error")?;
    } else {
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .with_context(|| format!("cannot bind {address}"))?;
        let shutdown_state = state.clone();
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            shutdown_state.hub.close_all(1001, "server shutting down");
            tokio::time::sleep(Duration::from_millis(150)).await;
        })
        .await
        .context("server error")?;
    }

    // The listener has stopped; give the WebSocket writers a moment to flush
    // any queued Close frames before the database goes away.
    retention.abort();
    state.hub.close_all(1001, "server shutting down");
    tokio::time::sleep(Duration::from_millis(100)).await;
    state.store.close().await;
    tracing::info!("messenger stopped");
    Ok(())
}

fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// Background retention: once an hour, purge delivered/expired sealed messages
/// and the envelope copies of messages that were deleted long ago. A TTL of `0`
/// disables that category.
async fn retention_loop(state: AppState, sealed_ttl_secs: i64, deleted_ttl_secs: i64) {
    if sealed_ttl_secs <= 0 && deleted_ttl_secs <= 0 {
        return;
    }
    let mut ticker = tokio::time::interval(Duration::from_secs(3600));
    loop {
        ticker.tick().await;
        let now = messenger_domain::now_ms();
        if sealed_ttl_secs > 0 {
            let cutoff = now.saturating_sub(sealed_ttl_secs.saturating_mul(1000));
            match state.store.purge_sealed_messages(cutoff).await {
                Ok(removed) if removed > 0 => {
                    tracing::info!(removed, "purged expired sealed messages");
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "sealed message purge failed"),
            }
        }
        if deleted_ttl_secs > 0 {
            let cutoff = now.saturating_sub(deleted_ttl_secs.saturating_mul(1000));
            match state
                .store
                .purge_envelopes_for_deleted_messages(cutoff)
                .await
            {
                Ok(removed) if removed > 0 => {
                    tracing::info!(removed, "purged envelopes of deleted messages");
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "envelope purge failed"),
            }
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
