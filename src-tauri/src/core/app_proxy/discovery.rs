//! Enumerates executables the user can pick to route through the Core.

use anyhow::Result;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppCandidate {
    /// Executable file name; this is what a ProxyBridge rule matches.
    pub process: String,
    pub label: String,
    pub path: String,
}

/// Lists one candidate per executable currently running in a user session.
///
/// Rules are keyed by process name, so duplicates collapse: picking `chrome.exe` covers every
/// running instance, and the picker must not offer the same choice twice.
#[cfg(windows)]
pub fn list_candidates() -> Result<Vec<AppCandidate>> {
    use std::mem::size_of;

    use anyhow::Context as _;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error()).context("failed to snapshot running processes");
    }

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

    let mut candidates: Vec<AppCandidate> = Vec::new();
    let mut has_entry = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while has_entry {
        if let Some(candidate) = inspect(&entry) {
            let known = candidates
                .iter()
                .any(|existing| existing.process.eq_ignore_ascii_case(&candidate.process));
            if !known && !super::is_reserved(&candidate.process) {
                candidates.push(candidate);
            }
        }
        has_entry = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snapshot) };

    candidates.sort_by_key(|candidate| candidate.label.to_lowercase());
    Ok(candidates)
}

#[cfg(windows)]
fn inspect(entry: &windows_sys::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W) -> Option<AppCandidate> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    let process = wide_to_string(&entry.szExeFile);
    if process.is_empty() {
        return None;
    }

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID) };
    if handle.is_null() {
        return None;
    }
    let mut buffer = vec![0_u16; 1024];
    let mut length = u32::try_from(buffer.len()).ok()?;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }

    let path = wide_to_string(&buffer[..length as usize]);
    if !is_user_program(&path) {
        return None;
    }
    let label = process
        .strip_suffix(".exe")
        .or_else(|| process.strip_suffix(".EXE"))
        .unwrap_or(&process)
        .to_owned();
    Some(AppCandidate { process, label, path })
}

/// System executables cannot be routed and would bury the list in noise.
#[cfg(windows)]
fn is_user_program(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let windows_dir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
    !path.to_lowercase().starts_with(&windows_dir.to_lowercase())
}

#[cfg(windows)]
fn wide_to_string(wide: &[u16]) -> String {
    let end = wide.iter().position(|unit| *unit == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

#[cfg(not(windows))]
pub fn list_candidates() -> Result<Vec<AppCandidate>> {
    anyhow::bail!("per-application proxying is only implemented on Windows")
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_snapshot_offers_user_programs_only() -> Result<()> {
        let candidates = list_candidates()?;
        let windows_dir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
        let windows_dir = windows_dir.to_lowercase();

        assert!(!candidates.is_empty(), "a running desktop has user programs");
        assert!(
            candidates
                .iter()
                .all(|candidate| !candidate.path.to_lowercase().starts_with(&windows_dir)),
            "system executables must not be offered"
        );
        assert!(
            candidates
                .iter()
                .all(|candidate| !candidate.process.eq_ignore_ascii_case("verge-mihomo.exe")),
            "the Core must never be offered as a target"
        );
        Ok(())
    }
}
