//! Drives the Service-owned ProxyBridge helper over the IPC channel.

use crate::{
    core::{
        owner_identity::current_owner_credentials,
        service::{active_service_session, active_service_supports_proxybridge},
    },
    utils::dirs::app_resources_dir,
};
use clash_verge_service_ipc::{OwnerCredentials, OwnerSessionProof, ProxyBridgeStartRequest, ServiceErrorCode};
use serde_json::{Value, json};
use std::{fmt::Display, path::PathBuf, sync::Arc};

const PROFILE_NAME: &str = "clash-verge-rev";
const NOT_INSTALLED: &str = "PROXYBRIDGE_NOT_INSTALLED";
const UNAUTHORIZED: &str = "PROXYBRIDGE_UNAUTHORIZED";
const NOT_READY: &str = "PROXYBRIDGE_NOT_READY";
const IPC: &str = "PROXYBRIDGE_IPC";
const UNTRUSTED_BINARY: &str = "PROXYBRIDGE_UNTRUSTED";
const EXITED: &str = "PROXYBRIDGE_EXITED";

#[cfg(target_arch = "x86_64")]
const BUNDLED_BINARY: &str = "proxybridge-x86_64-unknown-linux-gnu";
#[cfg(target_arch = "aarch64")]
const BUNDLED_BINARY: &str = "proxybridge-aarch64-unknown-linux-gnu";

#[derive(Debug)]
pub(crate) struct ProxyBridgeError {
    pub(crate) code: &'static str,
    pub(crate) detail: String,
}

impl Display for ProxyBridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ProxyBridgeError {}

pub(crate) type PbResult<T> = std::result::Result<T, ProxyBridgeError>;

/// The helper as the Service sees it.
pub(crate) struct HelperState {
    pub(crate) running: bool,
    pub(crate) pid: Option<u32>,
    pub(crate) upstream_port: Option<u16>,
}

/// Reads the helper state without touching it.
pub(crate) async fn status() -> PbResult<HelperState> {
    let (credentials, session) = service_context()?;
    let response = clash_verge_service_ipc::proxybridge_status(&credentials, &session)
        .await
        .map_err(|error| failure(IPC, format!("failed to query ProxyBridge status: {error:#}")))?;
    let status = response_data(
        response.code,
        response.message,
        response.data,
        "query ProxyBridge status",
    )?;
    Ok(HelperState {
        running: status.running,
        pid: status.pid,
        upstream_port: status.upstream_port,
    })
}

/// Writes the profile that routes `processes` and (re)starts the helper on it.
///
/// The engine applies rules to new connections only, so a restart is the only way to change them.
pub(crate) async fn start(processes: &[String], port: u16) -> PbResult<HelperState> {
    let profile = build_profile(processes, port)?;
    let binary_path = bundled_binary_path()?;
    let (credentials, session) = service_context()?;

    let request = ProxyBridgeStartRequest {
        binary_path: binary_path.to_string_lossy().into_owned(),
        profile,
        upstream_port: port,
    };
    let response = clash_verge_service_ipc::start_proxybridge(&credentials, &session, &request)
        .await
        .map_err(|error| failure(IPC, format!("failed to start ProxyBridge: {error:#}")))?;
    let status = response_data(response.code, response.message, response.data, "start ProxyBridge")?;
    if !status.running {
        return Err(failure(
            EXITED,
            "ProxyBridge exited immediately after start; see the helper log",
        ));
    }

    Ok(HelperState {
        running: true,
        pid: status.pid,
        upstream_port: status.upstream_port,
    })
}

pub(crate) async fn stop() -> PbResult<()> {
    let (credentials, session) = service_context()?;
    let response = clash_verge_service_ipc::stop_proxybridge(&credentials, &session)
        .await
        .map_err(|error| failure(IPC, format!("failed to stop ProxyBridge: {error:#}")))?;
    response_data(response.code, response.message, response.data, "stop ProxyBridge").map(|_| ())
}

/// Returns the helper's own output, which is the only place its failures are explained.
pub(crate) async fn logs() -> PbResult<String> {
    let (credentials, session) = service_context()?;
    let response = clash_verge_service_ipc::proxybridge_logs(&credentials, &session)
        .await
        .map_err(|error| failure(IPC, format!("failed to read the ProxyBridge log: {error:#}")))?;
    let encoded = response_data(
        response.code,
        response.message,
        response.data,
        "read the ProxyBridge log",
    )?;
    let content = crate::core::service::decode_hex(&encoded)
        .map_err(|error| failure(IPC, format!("service returned a malformed ProxyBridge log: {error:#}")))?;
    Ok(String::from_utf8_lossy(&content).into_owned())
}

/// Service mode is a precondition, not a capability we can degrade: the helper must run as root.
fn service_context() -> PbResult<(OwnerCredentials, Arc<OwnerSessionProof>)> {
    if !active_service_supports_proxybridge() {
        return Err(failure(
            NOT_READY,
            "Clash Verge service mode is required: the running mode cannot start ProxyBridge",
        ));
    }
    let credentials = current_owner_credentials().map_err(|error| {
        failure(
            NOT_READY,
            format!("Clash Verge service mode is required: cannot obtain owner credentials: {error:#}"),
        )
    })?;
    let session = active_service_session().map_err(|error| {
        failure(
            NOT_READY,
            format!("Clash Verge service mode is required: no active service session: {error:#}"),
        )
    })?;
    Ok((credentials, session))
}

fn response_data<T>(code: u16, message: String, data: Option<T>, operation: &str) -> PbResult<T> {
    if code == 0 {
        return data.ok_or_else(|| failure(IPC, format!("service returned no result for {operation}")));
    }

    let auth_codes = [
        ServiceErrorCode::UnauthorizedOwner as u16,
        ServiceErrorCode::NotActive as u16,
        ServiceErrorCode::StaleOwnerSession as u16,
    ];
    let error_code = if auth_codes.contains(&code) {
        UNAUTHORIZED
    } else if code == ServiceErrorCode::InvalidInstallLocation as u16 {
        UNTRUSTED_BINARY
    } else {
        IPC
    };
    let detail = if message.is_empty() {
        format!("service rejected {operation} with code {code}")
    } else {
        format!("service rejected {operation} ({code}): {message}")
    };
    Err(failure(error_code, detail))
}

/// A picked app is proxied whole: every host, port and protocol, with no way into localhost.
fn build_profile(processes: &[String], port: u16) -> PbResult<String> {
    let proxy_rules: Vec<Value> = processes
        .iter()
        .map(|process| {
            json!({
                "ProcessName": process,
                "TargetHosts": "*",
                "TargetPorts": "*",
                "Protocol": "BOTH",
                "Action": "PROXY",
                "ProxyConfigId": 1,
                "LocalhostViaProxy": false,
                "IsEnabled": true,
            })
        })
        .collect();
    serde_json::to_string(&json!({
        "Version": "1.0",
        "Name": PROFILE_NAME,
        "DnsViaProxy": false,
        "DefaultProxyId": 1,
        "ProxyConfigs": [{
            "Id": 1,
            "Name": "clash-verge",
            "Type": "SOCKS5",
            "Host": "127.0.0.1",
            "Port": port.to_string(),
            "Username": "",
            "Password": "",
            "SendDomainToProxy": true,
        }],
        "ProxyRules": proxy_rules,
    }))
    .map_err(|error| failure(IPC, format!("failed to build ProxyBridge profile: {error}")))
}

fn bundled_binary_path() -> PbResult<PathBuf> {
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    return Err(failure(
        NOT_INSTALLED,
        "ProxyBridge binary is unavailable for this CPU architecture",
    ));

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    {
        let resources = app_resources_dir()
            .map_err(|error| failure(NOT_INSTALLED, format!("unable to locate app resources: {error:#}")))?;
        let path = resources.join(BUNDLED_BINARY);
        if path.is_file() {
            Ok(path)
        } else {
            Err(failure(
                NOT_INSTALLED,
                format!("ProxyBridge binary is missing: {}", path.display()),
            ))
        }
    }
}

fn failure(code: &'static str, detail: impl Display) -> ProxyBridgeError {
    ProxyBridgeError {
        code,
        detail: detail.to_string(),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, reason = "tests assert by panicking")]
mod tests {
    use super::*;

    #[test]
    fn profile_proxies_each_process_whole_through_the_mixed_port() {
        let profile = build_profile(&["curl".to_owned(), "firefox".to_owned()], 7897).expect("profile");
        let value: Value = serde_json::from_str(&profile).expect("json");

        let proxy = &value["ProxyConfigs"][0];
        assert_eq!(proxy["Type"], "SOCKS5");
        assert_eq!(proxy["Host"], "127.0.0.1");
        assert_eq!(proxy["Port"], "7897");
        assert_eq!(value["ProxyRules"].as_array().map(Vec::len), Some(2));
        for (rule, process) in value["ProxyRules"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(["curl", "firefox"])
        {
            assert_eq!(rule["ProcessName"], process);
            assert_eq!(rule["TargetHosts"], "*");
            assert_eq!(rule["TargetPorts"], "*");
            assert_eq!(rule["Protocol"], "BOTH");
            assert_eq!(rule["Action"], "PROXY");
            assert_eq!(rule["ProxyConfigId"], proxy["Id"]);
        }
    }
}
