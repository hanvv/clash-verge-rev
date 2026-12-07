use crate::{
    cmd::proxybridge::{ProxyBridgeConfig, ProxyBridgeStatus},
    config::{Config, IVerge, ProxyBridgeRule},
    core::{owner_identity::current_owner_credentials, service::active_service_session},
    feat,
    utils::dirs::app_resources_dir,
};
use clash_verge_logging::{Type, logging};
use clash_verge_service_ipc::{OwnerCredentials, OwnerSessionProof, ProxyBridgeStartRequest, ServiceErrorCode};
use serde_json::{Value, json};
use std::{fmt::Display, path::PathBuf, sync::Arc};

const PROFILE_NAME: &str = "clash-verge-rev";
const NOT_INSTALLED: &str = "PROXYBRIDGE_NOT_INSTALLED";
const UNAUTHORIZED: &str = "PROXYBRIDGE_UNAUTHORIZED";
const NOT_READY: &str = "PROXYBRIDGE_NOT_READY";
const IPC: &str = "PROXYBRIDGE_IPC";
const INVALID_RULE: &str = "PROXYBRIDGE_INVALID_RULE";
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

type PbResult<T> = std::result::Result<T, ProxyBridgeError>;

/// What the service reports about its helper, before mixing in the local configuration.
struct HelperState {
    running: bool,
    upstream_port: Option<u16>,
}

pub(crate) async fn probe() -> PbResult<ProxyBridgeStatus> {
    let helper = helper_state().await?;
    let enabled = Config::verge().await.latest_arc().proxybridge_enabled.unwrap_or(false);
    let port = mixed_port().await;
    let reason = if !enabled {
        Some("ProxyBridge is disabled".into())
    } else if !helper.running {
        Some("ProxyBridge engine is not running".into())
    } else {
        None
    };

    Ok(ProxyBridgeStatus {
        available: true,
        running: helper.running,
        active: enabled && helper.running,
        upstream: enabled.then(|| upstream(port)),
        reason,
    })
}

/// Applies `config`: starts or stops the helper and records the selection, so the choice survives
/// restarts.
pub(crate) async fn apply(config: &ProxyBridgeConfig) -> PbResult<ProxyBridgeStatus> {
    validate_rules(&config.rules)?;
    let port = mixed_port().await;
    let status = if config.enabled {
        start(&config.rules, port).await?
    } else {
        stop().await?
    };

    let patch = IVerge {
        proxybridge_enabled: Some(config.enabled),
        proxybridge_rules: Some(config.rules.clone()),
        ..Default::default()
    };
    persist(&patch).await?;

    Ok(ProxyBridgeStatus {
        available: true,
        running: status.running,
        active: config.enabled && status.running,
        upstream: config.enabled.then(|| upstream(port)),
        reason: None,
    })
}

/// Stops the helper and records that it is off.
pub(crate) async fn disable() -> PbResult<ProxyBridgeStatus> {
    let status = stop().await?;

    let patch = IVerge {
        proxybridge_enabled: Some(false),
        ..Default::default()
    };
    persist(&patch).await?;

    Ok(ProxyBridgeStatus {
        available: true,
        running: status.running,
        active: false,
        upstream: None,
        reason: None,
    })
}

/// Returns the helper's own output, which is the only place its failures are explained.
pub(crate) async fn logs() -> PbResult<String> {
    let (credentials, session) = service_context().await?;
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

/// Convergence for core readiness, the enable toggle and mixed-port changes.
///
/// Failures are logged instead of propagated: core readiness and configuration patches must not
/// depend on the helper being startable.
pub(crate) async fn reconcile() {
    if let Err(error) = reconcile_inner().await {
        logging!(debug, Type::Core, "ProxyBridge reconcile skipped: {error}");
    }
}

async fn reconcile_inner() -> PbResult<()> {
    let helper = helper_state().await?;
    let (enabled, rules) = selection().await;
    let wanted = enabled && !rules.is_empty();
    let port = mixed_port().await;

    if !wanted {
        if helper.running {
            stop().await?;
        }
        return Ok(());
    }
    // Running with a different upstream port means the mixed port moved under a live helper.
    if helper.running && helper.upstream_port == Some(port) {
        return Ok(());
    }
    start(&rules, port).await.map(|_| ())
}

/// Rebuilds the helper from the stored selection, without consulting its current state.
///
/// Used after a rule change or a configuration restore, where the running profile is known stale.
pub(crate) async fn reapply() {
    if let Err(error) = reapply_inner().await {
        logging!(debug, Type::Core, "ProxyBridge reapply skipped: {error}");
    }
}

async fn reapply_inner() -> PbResult<()> {
    let (enabled, rules) = selection().await;
    if !enabled || rules.is_empty() {
        let helper = helper_state().await?;
        if helper.running {
            stop().await?;
        }
        return Ok(());
    }
    start(&rules, mixed_port().await).await.map(|_| ())
}

async fn selection() -> (bool, Vec<ProxyBridgeRule>) {
    let verge = Config::verge().await;
    let latest = verge.latest_arc();
    (
        latest.proxybridge_enabled.unwrap_or(false),
        latest.proxybridge_rules.clone().unwrap_or_default(),
    )
}

async fn helper_state() -> PbResult<HelperState> {
    let (credentials, session) = service_context().await?;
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
        upstream_port: status.upstream_port,
    })
}

async fn start(rules: &[ProxyBridgeRule], port: u16) -> PbResult<ProxyBridgeStatus> {
    validate_rules(rules)?;
    let profile = build_profile(rules, port)?;
    let binary_path = bundled_binary_path()?;
    let (credentials, session) = service_context().await?;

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
            "ProxyBridge exited immediately after start; see the service log",
        ));
    }

    Ok(ProxyBridgeStatus {
        available: true,
        running: true,
        active: true,
        upstream: Some(upstream(port)),
        reason: None,
    })
}

async fn stop() -> PbResult<ProxyBridgeStatus> {
    let (credentials, session) = service_context().await?;
    let response = clash_verge_service_ipc::stop_proxybridge(&credentials, &session)
        .await
        .map_err(|error| failure(IPC, format!("failed to stop ProxyBridge: {error:#}")))?;
    let status = response_data(response.code, response.message, response.data, "stop ProxyBridge")?;

    Ok(ProxyBridgeStatus {
        available: true,
        running: status.running,
        active: false,
        upstream: None,
        reason: None,
    })
}

/// Service mode is a precondition, not a capability we can degrade: the helper must run as root.
async fn service_context() -> PbResult<(OwnerCredentials, Arc<OwnerSessionProof>)> {
    ensure_service_mode().await?;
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

/// The helper protocol only exists from the revision that accepts it, so an older service must be
/// rejected up front instead of failing on an unknown route or a missing field.
async fn ensure_service_mode() -> PbResult<()> {
    let response = clash_verge_service_ipc::get_version()
        .await
        .map_err(|error| failure(NOT_READY, format!("Clash Verge service mode is required: {error:#}")))?;
    let info = response.data.ok_or_else(|| {
        failure(
            NOT_READY,
            "Clash Verge service mode is required: service protocol information is unavailable",
        )
    })?;
    if response.code != 0 || !info.supports_proxybridge() {
        return Err(failure(
            NOT_READY,
            "Clash Verge service mode is required: the installed service does not support ProxyBridge",
        ));
    }
    Ok(())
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

async fn persist(patch: &IVerge) -> PbResult<()> {
    feat::patch_verge(patch, false)
        .await
        .map_err(|error| failure(IPC, format!("failed to persist ProxyBridge configuration: {error:#}")))
}

fn validate_rules(rules: &[ProxyBridgeRule]) -> PbResult<()> {
    for rule in rules {
        for (field, value) in [
            ("processName", &rule.process_name),
            ("targetHosts", &rule.target_hosts),
            ("targetPorts", &rule.target_ports),
        ] {
            if value.trim().is_empty() {
                return Err(failure(
                    INVALID_RULE,
                    format!("invalid rule: {field} must not be empty"),
                ));
            }
        }
        if !matches!(rule.protocol.as_str(), "TCP" | "UDP" | "BOTH") {
            return Err(failure(
                INVALID_RULE,
                format!("invalid rule protocol: {}", rule.protocol),
            ));
        }
        if rule.action != "PROXY" {
            return Err(failure(INVALID_RULE, format!("invalid rule action: {}", rule.action)));
        }
    }
    Ok(())
}

fn build_profile(rules: &[ProxyBridgeRule], port: u16) -> PbResult<String> {
    let proxy_rules: Vec<Value> = rules
        .iter()
        .map(|rule| {
            json!({
                "ProcessName": rule.process_name,
                "TargetHosts": rule.target_hosts,
                "TargetPorts": rule.target_ports,
                "Protocol": rule.protocol,
                "Action": rule.action,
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

async fn mixed_port() -> u16 {
    Config::verge()
        .await
        .latest_arc()
        .verge_mixed_port
        .filter(|port| *port != 0)
        .unwrap_or(7890)
}

fn upstream(port: u16) -> String {
    format!("socks5://127.0.0.1:{port}")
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

    fn rule(process_name: &str, protocol: &str) -> ProxyBridgeRule {
        ProxyBridgeRule {
            process_name: process_name.into(),
            target_hosts: "*".into(),
            target_ports: "443".into(),
            protocol: protocol.into(),
            action: "PROXY".into(),
        }
    }

    #[test]
    fn profile_points_rules_at_the_mixed_port() {
        let profile = build_profile(&[rule("curl", "TCP")], 7897).expect("profile");
        let value: Value = serde_json::from_str(&profile).expect("json");
        assert_eq!(value["ProxyConfigs"][0]["Port"], "7897");
        assert_eq!(value["ProxyConfigs"][0]["Type"], "SOCKS5");
        assert_eq!(value["ProxyRules"][0]["ProxyConfigId"], 1);
        assert_eq!(value["ProxyRules"][0]["ProcessName"], "curl");
    }

    #[test]
    fn empty_selection_is_rejected_for_explicit_apply() {
        assert!(validate_rules(&[]).is_ok());
        assert!(validate_rules(&[rule("", "TCP")]).is_err());
        assert!(validate_rules(&[rule("curl", "ICMP")]).is_err());
    }
}
