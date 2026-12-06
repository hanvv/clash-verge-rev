//! Drives the Service-owned helper over the IPC channel.

use anyhow::{Context as _, Result};
use clash_verge_service_ipc::HelperStartRequest;

use super::{AppEntry, HELPER_NAME, HELPER_VERBOSE, render_profile};
use crate::{
    config::MixedPort,
    core::{
        owner_identity::current_owner_credentials,
        service::{active_service_session, active_service_supports_helper_exec},
    },
};

/// What the UI shows about the helper.
#[derive(Debug, Clone, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppProxyStatus {
    /// False when this Service session cannot run helpers at all, which is not a failure.
    pub supported: bool,
    pub running: bool,
    pub pid: Option<u32>,
    /// The helper's own exit code, when it stopped on its own.
    pub last_exit_code: Option<i32>,
    pub last_exit_detail: Option<String>,
}

impl AppProxyStatus {
    const fn unsupported() -> Self {
        Self {
            supported: false,
            running: false,
            pid: None,
            last_exit_code: None,
            last_exit_detail: None,
        }
    }
}

/// A refusal the Service made on purpose, carrying the code the UI classifies on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperRefusal {
    pub code: u16,
    pub message: String,
}

impl std::fmt::Display for HelperRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for HelperRefusal {}

fn ensure_supported() -> Result<()> {
    if active_service_supports_helper_exec() {
        return Ok(());
    }
    anyhow::bail!(
        "当前运行模式无法运行应用代理 helper：需要支持 helper 的 Clash Verge Service（当前为 Sidecar 或旧版本服务）"
    )
}

/// The crate gates its response envelope behind a feature the client build may not enable, so the
/// parts are taken directly rather than naming the type.
fn classify<T>(code: u16, message: String, data: Option<T>) -> Result<T> {
    if code > 0 {
        return Err(anyhow::Error::new(HelperRefusal { code, message }));
    }
    data.context("Clash Verge Service 未返回 helper 结果")
}

fn status_of(status: clash_verge_service_ipc::HelperStatus) -> AppProxyStatus {
    AppProxyStatus {
        supported: true,
        running: status.running,
        pid: status.pid,
        last_exit_code: status.last_exit.as_ref().and_then(|exit| exit.code),
        last_exit_detail: status
            .last_exit
            .map(|exit| exit.detail)
            .filter(|detail| !detail.is_empty()),
    }
}

/// Writes the profile for the current selection and (re)starts the helper on it.
///
/// ProxyBridge applies rules to new connections only, so a restart is the only way to change them.
pub async fn start_helper(apps: &[AppEntry]) -> Result<AppProxyStatus> {
    ensure_supported()?;
    let payload = render_profile(MixedPort::desired().await, apps)?;
    let request = HelperStartRequest {
        name: HELPER_NAME.to_owned(),
        payload,
        verbose: HELPER_VERBOSE,
    };
    let session = active_service_session()?;
    let credentials = current_owner_credentials()?;
    let response = clash_verge_service_ipc::start_helper(&credentials, &session, &request)
        .await
        .context("无法连接到Clash Verge Service")?;
    classify(response.code, response.message, response.data).map(status_of)
}

pub async fn stop_helper() -> Result<()> {
    // Nothing can be running when this session cannot start helpers at all.
    if !active_service_supports_helper_exec() {
        return Ok(());
    }
    let session = active_service_session()?;
    let credentials = current_owner_credentials()?;
    let response = clash_verge_service_ipc::stop_helper(&credentials, &session)
        .await
        .context("无法连接到Clash Verge Service")?;
    // A stop succeeds with no payload (ok_empty), so only the refusal code matters here;
    // classify would reject the missing data as a failed call.
    if response.code > 0 {
        return Err(anyhow::Error::new(HelperRefusal {
            code: response.code,
            message: response.message,
        }));
    }
    Ok(())
}

/// Reads the helper state without touching it.
pub async fn status() -> Result<AppProxyStatus> {
    if !active_service_supports_helper_exec() {
        return Ok(AppProxyStatus::unsupported());
    }
    let session = active_service_session()?;
    let credentials = current_owner_credentials()?;
    let response = clash_verge_service_ipc::get_helper_status(&credentials, &session)
        .await
        .context("无法连接到Clash Verge Service")?;
    classify(response.code, response.message, response.data).map(status_of)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_refusal_keeps_its_code_for_the_ui() -> Result<()> {
        let error = classify::<()>(1014, "helper rejected".to_owned(), None)
            .err()
            .context("a positive code is a refusal")?;

        let refusal = error
            .downcast_ref::<HelperRefusal>()
            .context("the refusal must stay downcastable")?;
        assert_eq!(refusal.code, 1014);
        assert_eq!(refusal.message, "helper rejected");
        Ok(())
    }

    #[test]
    fn an_unsupported_session_is_reported_rather_than_faked() {
        let status = AppProxyStatus::unsupported();
        assert!(!status.supported);
        assert!(!status.running);
        assert_eq!(status.pid, None);
    }
}
