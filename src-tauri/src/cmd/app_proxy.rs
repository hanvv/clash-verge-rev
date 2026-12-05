//! Commands for per-application proxying.

use super::{CmdResult, CommandFailure, StringifyErr as _};
use crate::{
    core::app_proxy::{self, AppCandidate, AppEntry, AppProxyStatus},
    feat,
};

/// The wire contract for the per-application proxy page.
#[derive(Debug, Clone, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppProxyState {
    /// False when the running Service cannot execute helpers at all.
    pub supported: bool,
    pub enabled: bool,
    pub running: bool,
    pub pid: Option<u32>,
    pub last_exit_code: Option<i32>,
    pub last_exit_detail: Option<String>,
    pub apps: Vec<AppEntry>,
}

impl AppProxyState {
    fn of(config: app_proxy::AppProxyConfig, status: AppProxyStatus) -> Self {
        Self {
            supported: status.supported,
            enabled: config.enabled,
            running: status.running,
            pid: status.pid,
            last_exit_code: status.last_exit_code,
            last_exit_detail: status.last_exit_detail,
            apps: config.apps,
        }
    }
}

/// A Service refusal is classified so the UI can name the cause instead of printing raw text.
fn helper_failure(error: anyhow::Error) -> CommandFailure {
    match error.downcast_ref::<app_proxy::HelperRefusal>() {
        Some(refusal) => CommandFailure::coded(helper_code(refusal.code), refusal.message.clone()),
        None => CommandFailure::plain(format_args!("{error:#}")),
    }
}

const fn helper_code(code: u16) -> &'static str {
    match code {
        1013 => "APP_PROXY_HELPER_UNAVAILABLE",
        1014 => "APP_PROXY_HELPER_REJECTED",
        1015 => "APP_PROXY_HELPER_FAILED",
        _ => "APP_PROXY_FAILED",
    }
}

async fn current_state() -> CmdResult<AppProxyState> {
    let config = app_proxy::load_config().stringify_err()?;
    let status = app_proxy::status().await.stringify_err()?;
    Ok(AppProxyState::of(config, status))
}

#[tauri::command]
#[specta::specta]
pub async fn get_app_proxy_state() -> CmdResult<AppProxyState> {
    current_state().await
}

/// Lists what the user can pick. Selection is by process name, so this is deduplicated.
#[tauri::command]
#[specta::specta]
pub async fn list_local_apps() -> CmdResult<Vec<AppCandidate>> {
    app_proxy::list_candidates().stringify_err()
}

/// Persists the selection and brings the helper in line with it.
#[tauri::command]
#[specta::specta]
pub async fn update_app_proxy_apps(enabled: bool, apps: Vec<AppEntry>) -> CmdResult<AppProxyState> {
    if let Err(error) = feat::app_proxy::apply_selection(enabled, apps).await {
        return Err(helper_failure(error));
    }
    current_state().await
}
