//! Keeps the Service-owned helper in step with the user's selection.

use std::sync::LazyLock;

use anyhow::Result;
use clash_verge_logging::{Type, logging};
use tokio::sync::Mutex;

use crate::core::app_proxy::{self, AppEntry, AppProxyConfig, AppProxyStatus};

/// Serializes selection writes and the restarts they trigger: two concurrent writes would race the
/// profile the helper is reading.
static SELECTION_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Restores the saved selection wherever the Service stopped the helper.
///
/// The Service stops the helper on every core stop, so each path that brings a core back up
/// lands here. A helper that already carries this selection is left alone: restarting it would
/// drop its connections for no gain.
pub async fn restore() {
    apply_saved(true).await;
}

/// Applies the saved selection whatever the helper is doing.
///
/// Used when the saved selection changed underneath a running helper: the profile on disk now
/// describes different apps, so leaving the helper alone would keep routing the old set.
pub async fn reapply() {
    apply_saved(false).await;
}

async fn apply_saved(keep_running: bool) {
    let config = match app_proxy::load_config() {
        Ok(config) => config,
        Err(error) => {
            logging!(error, Type::Service, "读取应用代理配置失败: {error:#}");
            return;
        }
    };

    let _selection = SELECTION_LOCK.lock().await;
    if !config.enabled || config.apps.is_empty() {
        stop_if_running().await;
        return;
    }

    if keep_running {
        match app_proxy::status().await {
            Ok(status) if status.running => return,
            Ok(_) => {}
            Err(error) => logging!(debug, Type::Service, "读取应用代理 helper 状态失败: {error:#}"),
        }
    }

    match app_proxy::start_helper(&config.apps).await {
        Ok(status) => logging!(info, Type::Service, "应用代理 helper 已恢复 (pid {:?})", status.pid),
        Err(error) => logging!(error, Type::Service, "应用代理 helper 恢复失败: {error:#}"),
    }
}

/// Stops the helper only when it is running, so a stale helper cannot outlive its selection.
async fn stop_if_running() {
    match app_proxy::status().await {
        Ok(status) if status.running => {
            if let Err(error) = app_proxy::stop_helper().await {
                logging!(error, Type::Service, "应用代理 helper 停止失败: {error:#}");
            }
        }
        Ok(_) => {}
        Err(error) => logging!(debug, Type::Service, "读取应用代理 helper 状态失败: {error:#}"),
    }
}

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
