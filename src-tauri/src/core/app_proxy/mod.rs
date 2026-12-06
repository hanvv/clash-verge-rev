//! Per-application proxying through the Service-owned ProxyBridge helper.
//!
//! The Service runs the helper; this module owns the selection, the profile the helper reads, and
//! the reconcile that keeps both in step with the Core.

mod discovery;
mod service;

use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::utils::dirs;

pub use discovery::{AppCandidate, list_candidates};
pub use service::{AppProxyStatus, HelperRefusal, start_helper, status, stop_helper};

/// The helper name the Service allowlists.
pub const HELPER_NAME: &str = "proxybridge";

/// Process names the helper must never route back into the Core, whatever the user selects.
///
/// The first three carry the Core's own traffic and the helper's control traffic; routing them
/// through the Core would make it proxy itself.
pub const RESERVED_PROCESSES: [&str; 4] = [
    "verge-mihomo.exe",
    "clash-verge.exe",
    "ProxyBridge_CLI.exe",
    "ProxyBridgeSvc.exe",
];

const PROFILE_VERSION: &str = "1.0";
const PROFILE_NAME: &str = "clash-verge";
const CONFIG_VERSION: u32 = 1;
const CONFIG_FILE: &str = "app_proxy.json";
/// Verbosity the helper runs at: enough for connection lines, without per-packet noise.
const HELPER_VERBOSE: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    /// Executable file name. ProxyBridge matches this, not a full path.
    pub process: String,
    /// What the user picked, kept for the UI after the process exits.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppProxyConfig {
    #[serde(default = "config_version")]
    pub version: u32,
    /// Whether the user asked for per-application proxying.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub apps: Vec<AppEntry>,
}

const fn config_version() -> u32 {
    CONFIG_VERSION
}

impl Default for AppProxyConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            enabled: false,
            apps: Vec::new(),
        }
    }
}

pub fn config_path() -> Result<PathBuf> {
    Ok(dirs::app_home_dir()?.join(CONFIG_FILE))
}

/// A missing file is an untouched feature, not a failure.
pub fn load_config() -> Result<AppProxyConfig> {
    let path = config_path()?;
    let mut content = Vec::new();
    match read_private_file(&path) {
        Ok(mut file) => {
            file.read_to_end(&mut content)
                .with_context(|| format!("failed to read {}", path.display()))?;
        }
        Err(error) if is_not_found(&error) => return Ok(AppProxyConfig::default()),
        Err(error) => return Err(error).with_context(|| format!("failed to open {}", path.display())),
    }
    if content.is_empty() {
        return Ok(AppProxyConfig::default());
    }
    serde_json::from_slice(&content).with_context(|| format!("failed to parse {}", path.display()))
}

/// A missing config file is a fresh install, whatever error kind the platform reports.
fn is_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
}

pub fn save_config(config: &AppProxyConfig) -> Result<()> {
    let path = config_path()?;
    write_private_file(&path, &serde_json::to_vec_pretty(config)?)
        .with_context(|| format!("failed to persist {}", path.display()))
}

/// Keeps the first entry per process name and drops what the helper must never route.
pub fn normalize(apps: impl IntoIterator<Item = AppEntry>) -> Vec<AppEntry> {
    let mut kept: Vec<AppEntry> = Vec::new();
    for app in apps {
        let process = app.process.trim();
        if process.is_empty() || is_reserved(process) {
            continue;
        }
        if kept
            .iter()
            .any(|existing| existing.process.eq_ignore_ascii_case(process))
        {
            continue;
        }
        kept.push(AppEntry {
            process: process.to_owned(),
            label: app.label.trim().to_owned(),
            path: app.path.filter(|path| !path.trim().is_empty()),
        });
    }
    kept.sort_by_key(|entry| entry.label.to_lowercase());
    kept
}

fn is_reserved(process: &str) -> bool {
    RESERVED_PROCESSES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(process))
}

/// Renders the profile the helper reads. Rules are first-match, so the exclusions lead.
pub fn render_profile(mixed_port: u16, apps: &[AppEntry]) -> Result<String> {
    if mixed_port == 0 {
        bail!("the Core has no mixed port to route into");
    }
    let apps = normalize(apps.to_vec());

    let mut rules: Vec<ProxyRule> = RESERVED_PROCESSES
        .iter()
        .map(|process| ProxyRule::new(format!("exclude {process}"), (*process).to_owned(), RuleAction::Direct))
        .collect();
    rules.extend(
        apps.iter()
            .map(|app| ProxyRule::new(format!("route {}", app.process), app.process.clone(), RuleAction::Proxy)),
    );

    let profile = Profile {
        version: PROFILE_VERSION,
        name: PROFILE_NAME,
        proxy_configs: vec![ProxyConfig::new(mixed_port)],
        proxy_rules: rules,
    };
    serde_json::to_string_pretty(&profile).context("failed to render the helper profile")
}

/// The Windows profile schema is capitalized and shares no keys with the macOS one, so every
/// field is spelled out instead of relying on serde defaults.
#[derive(Serialize)]
struct Profile<'a> {
    #[serde(rename = "Version")]
    version: &'a str,
    #[serde(rename = "Name")]
    name: &'a str,
    #[serde(rename = "ProxyConfigs")]
    proxy_configs: Vec<ProxyConfig>,
    #[serde(rename = "ProxyRules")]
    proxy_rules: Vec<ProxyRule>,
}

#[derive(Serialize)]
struct ProxyConfig {
    #[serde(rename = "Id")]
    id: u32,
    #[serde(rename = "Name")]
    name: &'static str,
    #[serde(rename = "Type")]
    proxy_type: &'static str,
    #[serde(rename = "Host")]
    host: &'static str,
    /// ProxyBridge reads the port as a string: a JSON number makes it drop the whole entry, which
    /// leaves every PROXY rule pointing at proxy config 0 and silently sends nothing to the Core.
    #[serde(rename = "Port")]
    port: String,
    #[serde(rename = "Username")]
    username: &'static str,
    #[serde(rename = "Password")]
    password: &'static str,
    /// ProxyBridge resolves names locally; the Core only ever sees addresses (measured, see #8838),
    /// so promising domain matching here would be a lie.
    #[serde(rename = "SendDomainToProxy")]
    send_domain_to_proxy: bool,
}

impl ProxyConfig {
    fn new(port: u16) -> Self {
        Self {
            id: PROXY_ID,
            name: PROXY_NAME,
            proxy_type: "SOCKS5",
            host: "127.0.0.1",
            port: port.to_string(),
            username: "",
            password: "",
            send_domain_to_proxy: false,
        }
    }
}

const PROXY_ID: u32 = 1;
const PROXY_NAME: &str = "clash-verge";

#[derive(Serialize)]
struct ProxyRule {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "ProcessName")]
    process_name: String,
    #[serde(rename = "TargetHosts")]
    target_hosts: &'static str,
    #[serde(rename = "TargetDomains")]
    target_domains: &'static str,
    #[serde(rename = "TargetPorts")]
    target_ports: &'static str,
    #[serde(rename = "Protocol")]
    protocol: &'static str,
    #[serde(rename = "Action")]
    action: &'static str,
    #[serde(rename = "IsEnabled")]
    is_enabled: bool,
    #[serde(rename = "LocalhostViaProxy")]
    localhost_via_proxy: bool,
    #[serde(rename = "ProxyConfigId")]
    proxy_config_id: u32,
}

impl ProxyRule {
    const fn new(name: String, process_name: String, action: RuleAction) -> Self {
        Self {
            name,
            process_name,
            target_hosts: "*",
            target_domains: "*",
            target_ports: "*",
            protocol: "BOTH",
            action: action.as_str(),
            is_enabled: true,
            localhost_via_proxy: false,
            proxy_config_id: PROXY_ID,
        }
    }
}

enum RuleAction {
    Proxy,
    Direct,
}

impl RuleAction {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Proxy => "PROXY",
            Self::Direct => "DIRECT",
        }
    }
}

fn read_private_file(path: &Path) -> Result<fs::File> {
    #[cfg(windows)]
    {
        crate::core::owner_identity::open_private_current_user_file(path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        Ok(fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?)
    }
}

/// Written through a sibling temporary file so a crash cannot leave a half-written selection.
fn write_private_file(path: &Path, content: &[u8]) -> Result<()> {
    let parent = path.parent().context("app proxy config has no parent directory")?;
    fs::create_dir_all(parent)?;
    let temporary = path.with_extension(format!("json.tmp-{}", std::process::id()));
    let mut file = create_private_file(&temporary)?;
    file.write_all(content)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path).context("failed to replace the app proxy config")?;
    Ok(())
}

fn create_private_file(path: &Path) -> Result<fs::File> {
    #[cfg(windows)]
    {
        crate::core::owner_identity::create_private_current_user_file(path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        Ok(fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(process: &str) -> AppEntry {
        AppEntry {
            process: process.to_owned(),
            label: process.to_owned(),
            path: None,
        }
    }

    fn parse(profile: &str) -> Result<serde_json::Value> {
        serde_json::from_str(profile).context("the profile must be valid JSON")
    }

    fn rules(value: &serde_json::Value) -> Result<&Vec<serde_json::Value>> {
        value["ProxyRules"].as_array().context("ProxyRules must be an array")
    }

    #[test]
    fn exclusions_lead_and_route_nothing_into_the_core() -> Result<()> {
        let value = parse(&render_profile(7890, &[app("chrome.exe")])?)?;
        let rules = rules(&value)?;

        for (index, reserved) in RESERVED_PROCESSES.iter().enumerate() {
            assert_eq!(rules[index]["ProcessName"], *reserved);
            assert_eq!(rules[index]["Action"], "DIRECT");
        }
        assert_eq!(rules[RESERVED_PROCESSES.len()]["ProcessName"], "chrome.exe");
        assert_eq!(rules[RESERVED_PROCESSES.len()]["Action"], "PROXY");
        Ok(())
    }

    #[test]
    fn the_proxy_points_at_the_mixed_port_without_credentials() -> Result<()> {
        let value = parse(&render_profile(7891, &[app("chrome.exe")])?)?;
        let proxy = &value["ProxyConfigs"][0];

        assert_eq!(value["Version"], PROFILE_VERSION);
        assert_eq!(proxy["Type"], "SOCKS5");
        assert_eq!(proxy["Host"], "127.0.0.1");
        assert_eq!(
            proxy["Port"], "7891",
            "ProxyBridge drops a proxy config whose port is a number"
        );
        assert_eq!(proxy["Username"], "");
        assert_eq!(proxy["Password"], "");
        assert_eq!(
            proxy["SendDomainToProxy"], false,
            "the Core only sees addresses, so this must stay off"
        );
        assert_eq!(value["ProxyRules"][0]["ProxyConfigId"], proxy["Id"]);
        Ok(())
    }

    #[test]
    fn a_rule_covers_every_protocol_and_leaves_localhost_direct() -> Result<()> {
        let value = parse(&render_profile(7890, &[app("chrome.exe")])?)?;
        let rule = &value["ProxyRules"][RESERVED_PROCESSES.len()];

        assert_eq!(rule["Protocol"], "BOTH");
        assert_eq!(rule["TargetHosts"], "*");
        assert_eq!(rule["TargetDomains"], "*");
        assert_eq!(rule["TargetPorts"], "*");
        assert_eq!(rule["IsEnabled"], true);
        assert_eq!(rule["LocalhostViaProxy"], false);
        Ok(())
    }

    #[test]
    fn a_selection_cannot_route_the_core_or_duplicate_a_process() {
        let kept = normalize(vec![
            app("chrome.exe"),
            app("CHROME.EXE"),
            app("  "),
            app("verge-mihomo.exe"),
            app("ProxyBridge_CLI.exe"),
        ]);

        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].process, "chrome.exe");
    }

    #[test]
    fn a_core_without_a_mixed_port_is_not_a_profile() {
        assert!(render_profile(0, &[app("chrome.exe")]).is_err());
    }
}
