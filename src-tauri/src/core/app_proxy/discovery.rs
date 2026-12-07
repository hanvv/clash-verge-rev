//! Enumerates executables the user can pick to route through the Core.

use std::{fs, path::Path};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use super::is_reserved;

/// One executable offered by the picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppCandidate {
    pub process: String,
    pub label: String,
    pub path: String,
}

/// The kernel appends this once the binary was replaced or removed; the engine still names the
/// process after the original file, so the picker has to as well.
const DELETED_SUFFIX: &str = " (deleted)";

/// Lists one candidate per executable running as the current user.
///
/// Rules are keyed by executable name, so duplicates collapse: picking `firefox` covers every
/// running instance, and the picker must not offer the same choice twice.
#[cfg(target_os = "linux")]
pub fn list_candidates() -> Result<Vec<AppCandidate>> {
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let mut candidates: Vec<AppCandidate> = Vec::new();
    for entry in fs::read_dir("/proc").context("failed to list running processes")? {
        // A process that exits mid-enumeration is a race, not a failure.
        let Ok(entry) = entry else { continue };
        let Some(candidate) = inspect(&entry.path(), uid) else {
            continue;
        };
        if candidates.iter().any(|known| known.process == candidate.process) {
            continue;
        }
        candidates.push(candidate);
    }
    candidates.sort_by_key(|candidate| candidate.label.to_lowercase());
    Ok(candidates)
}

#[cfg(not(target_os = "linux"))]
pub fn list_candidates() -> Result<Vec<AppCandidate>> {
    anyhow::bail!("per-application proxying is only implemented on Linux")
}

/// Offers the executable behind `/proc/<pid>/exe` only when it runs as `uid`.
#[cfg(target_os = "linux")]
fn inspect(process: &Path, uid: u32) -> Option<AppCandidate> {
    let status = fs::read_to_string(process.join("status")).ok()?;
    if effective_uid(&status) != Some(uid) {
        return None;
    }
    describe(fs::read_link(process.join("exe")).ok()?.to_str()?)
}

/// The process name the engine matches, and the path shown next to it.
#[cfg(any(target_os = "linux", test))]
fn describe(executable: &str) -> Option<AppCandidate> {
    let path = executable.strip_suffix(DELETED_SUFFIX).unwrap_or(executable);
    let process = Path::new(path).file_name()?.to_str()?;
    if is_reserved(process) {
        return None;
    }
    Some(AppCandidate {
        process: process.to_owned(),
        label: process.to_owned(),
        path: path.to_owned(),
    })
}

/// Parses the effective uid out of `/proc/<pid>/status`, the second of the four `Uid` columns.
#[cfg(any(target_os = "linux", test))]
fn effective_uid(status: &str) -> Option<u32> {
    let columns: Vec<&str> = status
        .lines()
        .find(|line| line.starts_with("Uid:"))?
        .split_whitespace()
        .collect();
    columns.get(2)?.parse().ok()
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::expect_used, reason = "tests assert by panicking")]
mod tests {
    use super::*;

    #[test]
    fn the_picker_offers_each_user_executable_once_and_never_the_core() {
        let candidates = list_candidates().expect("running processes");
        assert!(!candidates.is_empty(), "the test process itself must be listed");

        let mut names: Vec<&str> = candidates.iter().map(|candidate| candidate.process.as_str()).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total, "candidates must be deduplicated by process name");
        assert!(
            candidates.iter().all(|candidate| !is_reserved(&candidate.process)),
            "the Core, the app and the helper must never be offered"
        );
    }

    #[test]
    fn a_replaced_binary_keeps_the_name_the_engine_matches() {
        let candidate = describe("/opt/long-gone-name (deleted)").expect("candidate");

        assert_eq!(candidate.process, "long-gone-name");
        assert_eq!(candidate.path, "/opt/long-gone-name");
        assert!(describe("/usr/bin/verge-mihomo").is_none());
        assert!(describe("/usr/lib/Clash Verge/resources/proxybridge-x86_64-unknown-linux-gnu").is_none());
    }

    #[test]
    fn the_effective_uid_decides_who_owns_a_process() {
        let status = "Name:\tsudo\nUid:\t1000\t0\t1000\t1000\n";

        assert_eq!(effective_uid(status), Some(0));
        assert_eq!(effective_uid("Name:\tzombie\n"), None);
    }
}
