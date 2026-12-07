use crate::core::auth::AuthenticatedOwner;
use crate::core::paths::service_paths;
use crate::{ProxyBridgeStartRequest, ProxyBridgeStatus};
use anyhow::Result;
#[cfg(not(target_os = "linux"))]
use anyhow::bail;
#[cfg(target_os = "linux")]
use anyhow::{Context as _, ensure};
#[cfg(target_os = "linux")]
use once_cell::sync::Lazy;
#[cfg(target_os = "linux")]
use std::{
    io::ErrorKind,
    os::fd::AsRawFd as _,
    path::{Path, PathBuf},
    process::Stdio,
};
#[cfg(target_os = "linux")]
use tokio::{
    fs::{self, OpenOptions},
    io::AsyncWriteExt as _,
    process::{Child, Command},
    sync::Mutex,
};

/// The helper slot is service-wide, so it records the owner that started it: a second account must
/// not be able to stop or take over another owner's helper.
#[cfg(target_os = "linux")]
struct RunningHelper {
    owner_key: String,
    upstream_port: u16,
    child: Child,
}

#[cfg(target_os = "linux")]
static CHILD: Lazy<Mutex<Option<RunningHelper>>> = Lazy::new(|| Mutex::new(None));

#[cfg(target_os = "linux")]
pub(crate) const HELPER_LOG_FILE: &str = "proxybridge.log";
/// Rotated once, so the helper can never grow its log without bound.
#[cfg(target_os = "linux")]
const HELPER_LOG_LIMIT_BYTES: u64 = 1 << 20;

#[cfg(not(target_os = "linux"))]
pub(crate) async fn start(_owner: &AuthenticatedOwner, _body: &ProxyBridgeStartRequest) -> Result<ProxyBridgeStatus> {
    bail!("ProxyBridge is Linux-only")
}

#[cfg(not(target_os = "linux"))]
pub(crate) async fn stop_all() -> Result<()> {
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub(crate) async fn stop(_owner: &AuthenticatedOwner) -> Result<ProxyBridgeStatus> {
    bail!("ProxyBridge is Linux-only")
}

#[cfg(not(target_os = "linux"))]
pub(crate) async fn status(_owner: &AuthenticatedOwner) -> Result<ProxyBridgeStatus> {
    bail!("ProxyBridge is Linux-only")
}

#[cfg(target_os = "linux")]
pub(crate) async fn start(owner: &AuthenticatedOwner, body: &ProxyBridgeStartRequest) -> Result<ProxyBridgeStatus> {
    // Owner authentication only proves who asked; it says nothing about what they may execute as
    // root, so the binary has to live in a root-owned, non-writable-by-others location.
    let binary = trusted_binary(Path::new(&body.binary_path))?;
    let paths = service_paths()?;
    let runtime_dir = paths.for_owner(&owner.identity).runtime_dir();
    let profile_path = runtime_dir.join("proxybridge.pbprofile");

    let mut guard = CHILD.lock().await;
    if let Some(running) = guard.as_ref()
        && running.owner_key != owner.key
    {
        return Err(crate::core::trusted_core_location::untrusted(
            "ProxyBridge is already running for another account",
        )
        .into());
    }
    fs::create_dir_all(&runtime_dir)
        .await
        .with_context(|| format!("failed to create ProxyBridge runtime directory {runtime_dir:?}"))?;
    crate::core::unix_security::ensure_private_service_directory(&runtime_dir)
        .with_context(|| format!("failed to secure ProxyBridge runtime directory {runtime_dir:?}"))?;
    write_profile(&profile_path, &body.profile).await?;
    let logs_dir = paths.for_owner(&owner.identity).logs_dir();
    crate::core::unix_security::ensure_private_service_directory(&logs_dir)
        .with_context(|| format!("failed to secure ProxyBridge log directory {logs_dir:?}"))?;
    let log = open_helper_log(&logs_dir).await?;

    if let Some(running) = guard.take() {
        terminate(running.child).await?;
    }

    // The helper's own output is the only place its failures are visible, so it goes to a rotated
    // file instead of /dev/null.
    let mut child = Command::new(&binary)
        .arg("--profile")
        .arg(&profile_path)
        .arg("--verbose")
        .arg("3")
        .stdout(Stdio::from(
            log.try_clone()
                .context("failed to duplicate the ProxyBridge log handle")?,
        ))
        .stderr(Stdio::from(log))
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("failed to spawn ProxyBridge from {binary:?}"))?;
    let mut status = observe(&mut child).await?;
    status.upstream_port = status.running.then_some(body.upstream_port);
    *guard = Some(RunningHelper {
        owner_key: owner.key.clone(),
        upstream_port: body.upstream_port,
        child,
    });
    Ok(status)
}

#[cfg(target_os = "linux")]
pub(crate) async fn stop(owner: &AuthenticatedOwner) -> Result<ProxyBridgeStatus> {
    let mut guard = CHILD.lock().await;
    if let Some(running) = guard.as_ref()
        && running.owner_key != owner.key
    {
        return Err(crate::core::trusted_core_location::untrusted("ProxyBridge is running for another account").into());
    }
    if let Some(running) = guard.take() {
        terminate(running.child).await?;
    }
    Ok(stopped_status())
}

/// Cascade stop for core shutdown, owner handover and service shutdown.
#[cfg(target_os = "linux")]
pub(crate) async fn stop_all() -> Result<()> {
    let mut guard = CHILD.lock().await;
    match guard.take() {
        Some(running) => terminate(running.child).await,
        None => Ok(()),
    }
}

#[cfg(target_os = "linux")]
pub(crate) async fn status(owner: &AuthenticatedOwner) -> Result<ProxyBridgeStatus> {
    let mut guard = CHILD.lock().await;
    let Some(running) = guard.as_mut() else {
        return Ok(stopped_status());
    };
    if running.owner_key != owner.key {
        return Ok(stopped_status());
    }
    if running
        .child
        .try_wait()
        .context("failed to inspect ProxyBridge")?
        .is_some()
    {
        *guard = None;
        return Ok(stopped_status());
    }
    Ok(running.child.id().map_or_else(stopped_status, |pid| ProxyBridgeStatus {
        running: true,
        pid: Some(pid),
        upstream_port: Some(running.upstream_port),
    }))
}

/// Canonicalizes the requested binary and rejects anything the requesting account could have written.
#[cfg(target_os = "linux")]
fn trusted_binary(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "ProxyBridge binary path must be absolute");
    let canonical =
        std::fs::canonicalize(path).with_context(|| format!("failed to canonicalize ProxyBridge binary {path:?}"))?;
    let metadata =
        std::fs::metadata(&canonical).with_context(|| format!("failed to inspect ProxyBridge binary {canonical:?}"))?;
    ensure!(metadata.is_file(), "ProxyBridge binary path must be a regular file");
    crate::core::trusted_core_location::require_trusted_core_location(&canonical).map_err(anyhow::Error::new)?;
    Ok(canonical)
}

/// Opens the helper log for appending, rotating it once it outgrows the limit.
#[cfg(target_os = "linux")]
async fn open_helper_log(directory: &Path) -> Result<std::fs::File> {
    let path = directory.join(HELPER_LOG_FILE);
    if let Ok(metadata) = fs::metadata(&path).await
        && metadata.len() > HELPER_LOG_LIMIT_BYTES
    {
        let rotated = directory.join(format!("{HELPER_LOG_FILE}.1"));
        let _ = fs::remove_file(&rotated).await;
        fs::rename(&path, &rotated)
            .await
            .with_context(|| format!("failed to rotate ProxyBridge log {path:?}"))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(platform_lib::O_NOFOLLOW | platform_lib::O_CLOEXEC)
        .open(&path)
        .await
        .with_context(|| format!("failed to open ProxyBridge log {path:?}"))?
        .into_std()
        .await;
    Ok(file)
}

#[cfg(target_os = "linux")]
async fn write_profile(path: &Path, profile: &str) -> Result<()> {
    // O_NOFOLLOW keeps a swapped profile path from redirecting a service-owned write.
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(platform_lib::O_NOFOLLOW | platform_lib::O_CLOEXEC)
        .open(path)
        .await
        .with_context(|| format!("failed to open ProxyBridge profile {path:?}"))?;
    if unsafe { platform_lib::fchmod(file.as_raw_fd(), 0o600 as platform_lib::mode_t) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("failed to secure ProxyBridge profile {path:?}"));
    }
    file.write_all(profile.as_bytes())
        .await
        .with_context(|| format!("failed to write ProxyBridge profile {path:?}"))?;
    Ok(())
}

#[cfg(target_os = "linux")]
async fn terminate(mut child: Child) -> Result<()> {
    if child.try_wait().context("failed to inspect ProxyBridge")?.is_some() {
        return Ok(());
    }
    match child.start_kill() {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::InvalidInput => {}
        Err(error) => return Err(error).context("failed to kill ProxyBridge"),
    }
    child.wait().await.context("failed to reap ProxyBridge")?;
    Ok(())
}

#[cfg(target_os = "linux")]
async fn observe(child: &mut Child) -> Result<ProxyBridgeStatus> {
    if child.try_wait().context("failed to inspect ProxyBridge")?.is_some() {
        return Ok(stopped_status());
    }
    Ok(child.id().map_or_else(stopped_status, |pid| ProxyBridgeStatus {
        running: true,
        pid: Some(pid),
        upstream_port: None,
    }))
}

#[cfg(target_os = "linux")]
fn stopped_status() -> ProxyBridgeStatus {
    ProxyBridgeStatus {
        running: false,
        pid: None,
        upstream_port: None,
    }
}
