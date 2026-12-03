mod api;
mod assets;
mod config;
mod fleet;
mod icon;
mod images;
mod wake_fleet;

use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::fleet::{DemoFleet, Fleet};
use crate::wake_fleet::{WakeFleet, WakeFleetOptions};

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
        let ssh = config.ssh_config();
        tracing::debug!(?ssh, "ssh settings");
        Arc::new(WakeFleet::new(WakeFleetOptions {
            instance: instance.clone(),
            ssh,
            wake_wait: Duration::from_secs(config.wake_wait),
        }))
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
