//! Commands for the per-application proxy page.

use super::{CmdResult, CommandFailure};
use crate::core::app_proxy::{self, AppCandidate, AppEntry, AppProxyConfig};
#[cfg(target_os = "linux")]
use crate::{
    core::{
        app_proxy::list_candidates,
        proxybridge::{self, HelperState},
        service::active_service_supports_proxybridge,
    },
    feat,
};

/// The wire contract for the per-application proxy page.
#[derive(Debug, Clone, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppProxyState {
    /// False when the running mode cannot start the helper at all, which is not a failure.
    pub supported: bool,
    pub enabled: bool,
    pub running: bool,
    pub pid: Option<u32>,
    pub apps: Vec<AppEntry>,
}

impl AppProxyState {
    /// Nothing can be running where the helper cannot be started.
    fn unsupported(config: AppProxyConfig) -> Self {
        Self {
            supported: false,
            enabled: config.enabled,
            running: false,
            pid: None,
            apps: config.apps,
        }
    }

    #[cfg(target_os = "linux")]
    fn supported(config: AppProxyConfig, helper: HelperState) -> Self {
        Self {
            supported: true,
            enabled: config.enabled,
            running: helper.running,
            pid: helper.pid,
            apps: config.apps,
        }
    }
}

async fn current_state() -> CmdResult<AppProxyState> {
    let config = app_proxy::load_config().map_err(|error| CommandFailure::plain(format_args!("{error:#}")))?;
    #[cfg(not(target_os = "linux"))]
    {
        Ok(AppProxyState::unsupported(config))
    }
    #[cfg(target_os = "linux")]
    {
        if !active_service_supports_proxybridge() {
            return Ok(AppProxyState::unsupported(config));
        }
        let helper = proxybridge::status().await.map_err(failure)?;
        Ok(AppProxyState::supported(config, helper))
    }
}

#[tauri::command]
#[specta::specta]
pub async fn get_app_proxy_state() -> CmdResult<AppProxyState> {
    current_state().await
}

/// Lists what the user can pick. Selection is by executable name, so this is deduplicated.
#[tauri::command]
#[specta::specta]
pub async fn list_local_apps() -> CmdResult<Vec<AppCandidate>> {
    list_candidates().map_err(|error| CommandFailure::plain(format_args!("{error:#}")))
}

#[tauri::command]
#[specta::specta]
pub async fn update_app_proxy_apps(enabled: bool, apps: Vec<AppEntry>) -> CmdResult<AppProxyState> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (enabled, apps);
        Err(CommandFailure::coded(
            "APP_PROXY_UNSUPPORTED",
            "per-application proxying is only available on Linux",
        ))
    }
    #[cfg(target_os = "linux")]
    {
        feat::app_proxy::apply_selection(enabled, apps).await.map_err(failure)?;
        current_state().await
    }
}

/// Returns the helper's own output, which is the only place its failures are explained.
#[tauri::command]
#[specta::specta]
pub async fn get_app_proxy_logs() -> CmdResult<String> {
    #[cfg(not(target_os = "linux"))]
    {
        Err(CommandFailure::coded(
            "APP_PROXY_UNSUPPORTED",
            "per-application proxying is only available on Linux",
        ))
    }
    #[cfg(target_os = "linux")]
    {
        proxybridge::logs().await.map_err(failure)
    }
}

#[cfg(target_os = "linux")]
fn failure(error: proxybridge::ProxyBridgeError) -> CommandFailure {
    CommandFailure::coded(error.code, error.detail)
}
