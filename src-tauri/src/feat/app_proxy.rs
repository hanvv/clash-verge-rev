//! Keeps the Service-owned ProxyBridge helper in step with the user's selection.

use std::sync::LazyLock;

use clash_verge_logging::{Type, logging};
use tokio::sync::Mutex;

use crate::{
    config::MixedPort,
    core::{
        app_proxy::{self, AppEntry, AppProxyConfig},
        proxybridge::{self, ProxyBridgeError},
        service::active_service_supports_proxybridge,
    },
};

const CONFIG_ERROR: &str = "APP_PROXY_CONFIG";

/// Serializes selection writes and the restarts they trigger: two concurrent writes would race the
/// profile the helper is reading.
static SELECTION_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Which running helper may stay up.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Running {
    /// The Service stops the helper together with the Core, so one that is up is already current.
    Any,
    /// Only a helper that still points at the Core's port.
    OnCurrentPort,
    /// None: the stored selection changed underneath it.
    None,
}

/// Restores the saved selection wherever the Service stopped the helper.
///
/// The Service stops the helper on every core stop, so each path that brings a core back up lands
/// here. A helper that already carries the selection is left alone: restarting it would drop its
/// connections for no gain.
pub async fn restore() {
    converge(Running::Any).await;
}

/// Realigns the helper after the Core moved to another port.
///
/// A failure is logged rather than returned: the port change that triggered it already succeeded,
/// and failing there would roll back an unrelated setting.
pub async fn restart_if_running() {
    converge(Running::OnCurrentPort).await;
}

/// Rebuilds the helper from the stored selection, which a configuration restore replaced.
pub async fn reapply() {
    converge(Running::None).await;
}

async fn converge(running: Running) {
    if !active_service_supports_proxybridge() {
        return;
    }
    let config = match app_proxy::load_config() {
        Ok(config) => config,
        Err(error) => {
            return logging!(
                error,
                Type::Service,
                "Failed to read the app proxy selection: {error:#}"
            );
        }
    };

    let _selection = SELECTION_LOCK.lock().await;
    if !config.enabled || config.apps.is_empty() {
        stop_if_running().await;
        return;
    }
    if running == Running::None || !is_current(running).await {
        start_saved(&config).await;
    }
}

/// Persists a selection and brings the helper in line with it.
///
/// Persisting first means a failed restart cannot lose what the user chose.
pub async fn apply_selection(enabled: bool, apps: Vec<AppEntry>) -> Result<(), ProxyBridgeError> {
    let _selection = SELECTION_LOCK.lock().await;
    let config = AppProxyConfig {
        enabled,
        apps: app_proxy::normalize(apps),
    };
    app_proxy::save_config(&config).map_err(|error| config_failure("save", error))?;

    if !active_service_supports_proxybridge() {
        return Ok(());
    }
    if !enabled || config.apps.is_empty() {
        return proxybridge::stop().await;
    }
    let port = MixedPort::desired().await;
    proxybridge::start(&app_proxy::processes(&config.apps), port)
        .await
        .map(|_| ())
}

/// False when the helper is down, or is the kind of stale helper `running` replaces.
async fn is_current(running: Running) -> bool {
    match proxybridge::status().await {
        Ok(state) => {
            state.running && (running == Running::Any || state.upstream_port == Some(MixedPort::desired().await))
        }
        Err(error) => {
            logging!(
                debug,
                Type::Service,
                "Failed to read the app proxy helper state: {error:#}"
            );
            false
        }
    }
}

async fn start_saved(config: &AppProxyConfig) {
    let processes = app_proxy::processes(&config.apps);
    let port = MixedPort::desired().await;
    match proxybridge::start(&processes, port).await {
        Ok(helper) => logging!(info, Type::Service, "App proxy helper started (pid {:?})", helper.pid),
        Err(error) => logging!(error, Type::Service, "App proxy helper failed to start: {error}"),
    }
}

/// Stops the helper only when it is running, so a stale helper cannot outlive its selection.
async fn stop_if_running() {
    let running = match proxybridge::status().await {
        Ok(state) => state.running,
        Err(error) => {
            return logging!(
                debug,
                Type::Service,
                "Failed to read the app proxy helper state: {error:#}"
            );
        }
    };
    if !running {
        return;
    }
    if let Err(error) = proxybridge::stop().await {
        logging!(error, Type::Service, "App proxy helper failed to stop: {error}");
    }
}

fn config_failure(operation: &str, error: anyhow::Error) -> ProxyBridgeError {
    ProxyBridgeError {
        code: CONFIG_ERROR,
        detail: format!("failed to {operation} the app proxy selection: {error:#}"),
    }
}
