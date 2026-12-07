//! Which applications route through ProxyBridge, and how the selection becomes helper rules.
//!
//! Selection is by executable file name because that is what the engine matches; the stored
//! entries keep the label and path so the picker can still show an app that has since exited.

mod discovery;

use std::{fs, path::PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::utils::dirs;

pub use discovery::{AppCandidate, list_candidates};

pub(crate) const CONFIG_FILE: &str = "app_proxy.json";

/// What the helper must never route: the Core's own traffic, this app, and the helper's.
const RESERVED_PREFIXES: [&str; 3] = ["verge-mihomo", "clash-verge", "proxybridge-"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    /// Executable file name. ProxyBridge matches this, not the full path.
    pub process: String,
    /// What the user picked, kept for the UI after the process exits.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppProxyConfig {
    /// Whether the user asked for per-application proxying.
    pub enabled: bool,
    pub apps: Vec<AppEntry>,
}

pub fn config_path() -> Result<PathBuf> {
    Ok(dirs::app_home_dir()?.join(CONFIG_FILE))
}

/// A missing file is an untouched feature, not a failure.
pub fn load_config() -> Result<AppProxyConfig> {
    let path = config_path()?;
    match fs::read_to_string(&path) {
        Ok(content) => parse_config(&content).with_context(|| format!("failed to parse {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AppProxyConfig::default()),
        Err(error) => Err(error).with_context(|| format!("failed to read {}", path.display())),
    }
}

fn parse_config(content: &str) -> Result<AppProxyConfig> {
    if content.trim().is_empty() {
        return Ok(AppProxyConfig::default());
    }
    serde_json::from_str(content).context("the app proxy selection is not valid JSON")
}

/// Persisted before the helper is touched, so a failed restart cannot lose what the user chose.
pub fn save_config(config: &AppProxyConfig) -> Result<()> {
    let path = config_path()?;
    let content = serde_json::to_vec_pretty(config).context("failed to serialize the app proxy selection")?;
    // Renamed over the target, so a crash cannot leave a half-written selection behind.
    let temporary = path.with_extension(format!("json.tmp-{}", std::process::id()));
    fs::write(&temporary, &content).with_context(|| format!("failed to write {}", temporary.display()))?;
    fs::rename(&temporary, &path).with_context(|| format!("failed to replace {}", path.display()))
}

/// Keeps the first entry per process and drops what the helper must never route.
pub fn normalize(apps: impl IntoIterator<Item = AppEntry>) -> Vec<AppEntry> {
    let mut kept: Vec<AppEntry> = Vec::new();
    for mut app in apps {
        app.process = app.process.trim().to_owned();
        app.label = app.label.trim().to_owned();
        app.path = app.path.take_if(|path| !path.trim().is_empty());
        let duplicated = kept.iter().any(|existing| existing.process == app.process);
        if app.process.is_empty() || duplicated || is_reserved(&app.process) {
            continue;
        }
        kept.push(app);
    }
    kept.sort_by_key(|entry| entry.label.to_lowercase());
    kept
}

/// The executables to route. Checked again here because the stored selection may not have passed
/// through [`normalize`]: a hand-edited file must not route the Core or the helper.
pub(crate) fn processes(apps: &[AppEntry]) -> Vec<String> {
    apps.iter()
        .filter(|app| !is_reserved(&app.process))
        .map(|app| app.process.clone())
        .collect()
}

pub(crate) fn is_reserved(process: &str) -> bool {
    let process = process.to_ascii_lowercase();
    RESERVED_PREFIXES.iter().any(|prefix| process.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(process: &str) -> AppEntry {
        AppEntry {
            process: process.into(),
            label: process.into(),
            path: None,
        }
    }

    #[test]
    fn a_selection_cannot_route_the_core_or_duplicate_a_process() {
        let kept = normalize([
            app("curl"),
            app(" curl "),
            app("  "),
            app("verge-mihomo"),
            app("proxybridge-x86_64-unknown-linux-gnu"),
            AppEntry {
                process: "firefox".into(),
                label: "Firefox".into(),
                path: Some(" ".into()),
            },
        ]);

        assert_eq!(
            kept,
            [
                app("curl"),
                AppEntry {
                    process: "firefox".into(),
                    label: "Firefox".into(),
                    path: None
                }
            ]
        );
    }

    #[test]
    fn a_stored_selection_never_routes_the_core_or_the_helper() {
        let stored = AppProxyConfig {
            enabled: true,
            apps: vec![
                app("curl"),
                app("verge-mihomo"),
                app("proxybridge-x86_64-unknown-linux-gnu"),
            ],
        };

        assert_eq!(processes(&stored.apps), ["curl"]);
    }

    #[test]
    fn an_absent_selection_reads_as_off_and_survives_a_round_trip() {
        assert_eq!(parse_config("").unwrap(), AppProxyConfig::default());
        assert!(parse_config("{broken").is_err());

        let config = AppProxyConfig {
            enabled: true,
            apps: vec![app("curl")],
        };
        let text = String::from_utf8(serde_json::to_vec_pretty(&config).unwrap()).unwrap();
        assert_eq!(parse_config(&text).unwrap(), config);
    }
}
