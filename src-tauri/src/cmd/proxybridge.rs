use super::{CmdResult, CommandFailure};
use crate::config::ProxyBridgeRule;
#[cfg(target_os = "linux")]
use crate::core::proxybridge;

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProxyBridgeConfig {
    pub enabled: bool,
    pub rules: Vec<ProxyBridgeRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProxyBridgeStatus {
    pub available: bool,
    pub running: bool,
    pub active: bool,
    pub upstream: Option<String>,
    pub reason: Option<String>,
}

#[tauri::command]
#[specta::specta]
pub async fn proxybridge_probe() -> CmdResult<ProxyBridgeStatus> {
    #[cfg(not(target_os = "linux"))]
    {
        Err(unsupported())
    }
    #[cfg(target_os = "linux")]
    {
        proxybridge::probe().await.map_err(failure)
    }
}

#[tauri::command]
#[specta::specta]
pub async fn proxybridge_apply(payload: ProxyBridgeConfig) -> CmdResult<ProxyBridgeStatus> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = payload;
        Err(unsupported())
    }
    #[cfg(target_os = "linux")]
    {
        proxybridge::apply(&payload).await.map_err(failure)
    }
}

#[tauri::command]
#[specta::specta]
pub async fn proxybridge_disable() -> CmdResult<ProxyBridgeStatus> {
    #[cfg(not(target_os = "linux"))]
    {
        Err(unsupported())
    }
    #[cfg(target_os = "linux")]
    {
        proxybridge::disable().await.map_err(failure)
    }
}

#[tauri::command]
#[specta::specta]
pub async fn proxybridge_logs() -> CmdResult<String> {
    #[cfg(not(target_os = "linux"))]
    {
        Err(unsupported())
    }
    #[cfg(target_os = "linux")]
    {
        proxybridge::logs().await.map_err(failure)
    }
}

#[cfg(not(target_os = "linux"))]
fn unsupported() -> CommandFailure {
    CommandFailure::coded("PROXYBRIDGE_UNSUPPORTED", "ProxyBridge is only supported on Linux")
}

#[cfg(target_os = "linux")]
fn failure(error: proxybridge::ProxyBridgeError) -> CommandFailure {
    CommandFailure::coded(error.code, error.detail)
}
