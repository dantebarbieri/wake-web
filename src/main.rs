mod api;
mod assets;
mod config;
mod fleet;
mod icon;

use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::fleet::{DemoFleet, Fleet};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::parse();
    let instance = config.instance_name();
    let fleet: Arc<dyn Fleet> = if config.demo {
        Arc::new(DemoFleet::new(&instance, Duration::from_secs(3)))
    } else {
        // The wake library adapter lands with wake's first library release.
        tracing::debug!(ssh = %config.ssh, identity = ?config.ssh_identity, "ssh settings");
        return Err(
            "this build has no wake library backend yet; run with --demo (WAKE_WEB_DEMO=true)"
                .into(),
        );
    };

    let state = Arc::new(api::AppState::new(&config, fleet));
    let app = api::router(state);
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    tracing::info!(
        instance,
        listen = %config.listen,
        allowed_origins = ?config.normalized_origins(),
        fallback = ?config.fallback_url,
        require_remote_user = config.require_remote_user,
        "wake-web {} serving",
        env!("CARGO_PKG_VERSION")
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
