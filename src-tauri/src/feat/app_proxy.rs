//! Keeps the Service-owned helper in step with the user's selection.

use std::sync::LazyLock;

use anyhow::Result;
use clash_verge_logging::{Type, logging};
use tokio::sync::Mutex;

use crate::core::app_proxy::{self, AppEntry, AppProxyConfig, AppProxyStatus};

/// Serializes selection writes and the restarts they trigger: two concurrent writes would race the
/// profile the helper is reading.
static SELECTION_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Restarts a running helper after the Core moved to another port.
///
/// A failure is logged rather than returned: the config change that triggered it already
/// succeeded, and failing there would roll back an unrelated setting.
pub async fn restart_if_running() {
    let config = match app_proxy::load_config() {
        Ok(config) => config,
        Err(error) => {
            logging!(error, Type::Service, "读取应用代理配置失败: {error:#}");
            return;
        }
    };
    if !config.enabled || config.apps.is_empty() {
        return;
    }

    let _selection = SELECTION_LOCK.lock().await;
    match app_proxy::start_helper(&config.apps).await {
        Ok(status) => logging!(
            info,
            Type::Service,
            "应用代理 helper 已按新的混合端口重启 (pid {:?})",
            status.pid
        ),
        Err(error) => logging!(error, Type::Service, "应用代理 helper 重启失败: {error:#}"),
    }
}

/// Persists a selection and reconciles the helper with it.
///
/// Persisting first means a failed restart cannot lose what the user chose.
pub async fn apply_selection(enabled: bool, apps: Vec<AppEntry>) -> Result<AppProxyStatus> {
    let _selection = SELECTION_LOCK.lock().await;
    let config = AppProxyConfig {
        enabled,
        apps: app_proxy::normalize(apps),
        ..AppProxyConfig::default()
    };
    app_proxy::save_config(&config)?;

    if !enabled || config.apps.is_empty() {
        app_proxy::stop_helper().await?;
        return app_proxy::status().await;
    }
    app_proxy::start_helper(&config.apps).await
}
