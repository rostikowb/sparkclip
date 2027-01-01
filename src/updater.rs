use crate::config::Config;
use crate::i18n::{self, Language};
use crate::win32::system::{show_fatal_error_dialog, to_wide};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_INTERNET_SCHEME, WINHTTP_INTERNET_SCHEME_HTTP, WINHTTP_INTERNET_SCHEME_HTTPS,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_API_URL: &str = "https://api.github.com/repos/rostikowb/sparkclip/releases/latest";
const MAX_API_BYTES: usize = 512 * 1024;
const MAX_ASSET_BYTES: usize = 64 * 1024 * 1024;

/// Prevents delayed startup temp cleanup from racing with an update download or spawned
/// installer/helper started within the first 15 seconds of launch.
static UPDATE_TEMP_IN_USE: AtomicBool = AtomicBool::new(false);
static UPDATE_TEMP_LOCK: Mutex<()> = Mutex::new(());

struct UpdateTempGuard {
    disarmed: bool,
}

impl UpdateTempGuard {
    fn acquire() -> Self {
        let _lock = UPDATE_TEMP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        UPDATE_TEMP_IN_USE.store(true, Ordering::SeqCst);
        Self { disarmed: false }
    }

    fn disarm(mut self) {
        self.disarmed = true;
    }
}

impl Drop for UpdateTempGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            let _lock = UPDATE_TEMP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            UPDATE_TEMP_IN_USE.store(false, Ordering::SeqCst);
        }
    }
}

fn sanitize_update_filename_component(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() || trimmed.contains("..") {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub changelog: String,
    pub html_url: String,
    pub msi_url: Option<String>,
    pub msi_name: Option<String>,
    pub installer_url: Option<String>,
    pub installer_name: Option<String>,
    pub portable_url: Option<String>,
    pub portable_name: Option<String>,
    pub checksums_url: Option<String>,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    body: Option<String>,
    html_url: String,
    draft: Option<bool>,
    prerelease: Option<bool>,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

pub fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let clean = s.trim().trim_start_matches(['v', 'V']);
    let core = clean.split('-').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

pub fn clean_changelog(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !lines.last().is_some_and(|l: &String| l.is_empty()) {
                lines.push(String::new());
            }
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches('#')
            .trim_start()
            .replace("**", "")
            .replace('`', "");
        lines.push(cleaned);
    }
    lines.join("\n").trim().to_string()
}

pub fn parse_sha256sums(content: &str, filename: &str) -> Option<String> {
    let target = filename.trim().to_ascii_lowercase();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hex = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if hex.len() == 64 && name.to_ascii_lowercase() == target {
            return Some(hex.to_ascii_lowercase());
        }
    }
    None
}

pub fn is_installed_via_setup() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|dir| dir.join("unins000.exe").exists()))
        .unwrap_or(false)
}

pub fn fetch_latest_release() -> Result<Option<ReleaseInfo>, String> {
    let bytes = winhttp_get_bytes(RELEASES_API_URL, MAX_API_BYTES, true)?;
    let gh: GitHubRelease = serde_json::from_slice(&bytes).map_err(|e| format!("parse release: {e}"))?;
    if gh.draft.unwrap_or(false) || gh.prerelease.unwrap_or(false) {
        return Ok(None);
    }
    let version = gh.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    if !is_newer(&version, CURRENT_VERSION) {
        return Ok(None);
    }

    let mut msi_url = None;
    let mut msi_name = None;
    let mut installer_url = None;
    let mut installer_name = None;
    let mut portable_url = None;
    let mut portable_name = None;
    let mut checksums_url = None;

    for asset in gh.assets {
        let lower = asset.name.to_ascii_lowercase();
        if lower == "sha256sums.txt" {
            checksums_url = Some(asset.browser_download_url);
        } else if lower.starts_with("sparkclip-") && lower.ends_with(".msi") {
            msi_name = Some(asset.name);
            msi_url = Some(asset.browser_download_url);
        } else if lower.starts_with("sparkclip-setup-") && lower.ends_with(".exe") {
            installer_name = Some(asset.name);
            installer_url = Some(asset.browser_download_url);
        } else if lower == "sparkclip.exe" {
            portable_name = Some(asset.name);
            portable_url = Some(asset.browser_download_url);
        }
    }

    let changelog = gh
        .body
        .as_deref()
        .map(clean_changelog)
        .unwrap_or_default();

    Ok(Some(ReleaseInfo {
        version,
        tag: gh.tag_name,
        changelog,
        html_url: gh.html_url,
        msi_url,
        msi_name,
        installer_url,
        installer_name,
        portable_url,
        portable_name,
        checksums_url,
    }))
}

pub fn download_and_launch_update(info: &ReleaseInfo, lang: Language) -> Result<(), String> {
    // Acquire the RAII temp guard BEFORE downloading so delayed 15s startup cleanup
    // can never race with staging or spawning update files in %TEMP%.
    let temp_guard = UpdateTempGuard::acquire();

    let text = lang.text();
    let download = |url: &str, limit| {
        winhttp_get_bytes(url, limit, false)
            .map_err(|e| i18n::format(text.update_download_failed, &[("error", &e)]))
    };
    let save_error = |e: std::io::Error| i18n::format(text.update_save_failed, &[("error", &e)]);
    let launch_error = |e: std::io::Error| i18n::format(text.update_launch_failed, &[("error", &e)]);
    let use_msi = crate::win32::system::is_installed_via_msi() && info.msi_url.is_some();
    let use_installer = !use_msi && is_installed_via_setup() && info.installer_url.is_some();

    let (asset_url, asset_name) = if use_msi {
        (
            info.msi_url.as_deref().ok_or(text.update_missing_package)?,
            info.msi_name.as_deref().ok_or(text.update_missing_package)?,
        )
    } else if use_installer {
        (
            info.installer_url.as_deref().ok_or(text.update_missing_package)?,
            info.installer_name.as_deref().ok_or(text.update_missing_package)?,
        )
    } else {
        (
            info.portable_url.as_deref().ok_or(text.update_missing_package)?,
            info.portable_name.as_deref().unwrap_or("sparkclip.exe"),
        )
    };

    let sums_url = info
        .checksums_url
        .as_deref()
        .ok_or(text.update_missing_manifest)?;

    let sums_bytes = download(sums_url, MAX_API_BYTES)?;
    let sums_str = String::from_utf8_lossy(&sums_bytes);
    let expected_sha = parse_sha256sums(&sums_str, asset_name)
        .ok_or_else(|| i18n::format(text.update_missing_checksum, &[("file", &asset_name)]))?;

    let binary_bytes = download(asset_url, MAX_ASSET_BYTES)?;
    let actual_sha = format!("{:x}", Sha256::digest(&binary_bytes));
    if actual_sha != expected_sha {
        return Err(text.update_hash_mismatch.into());
    }

    let tmp_dir = std::env::temp_dir();
    let safe_tag = sanitize_update_filename_component(&info.tag, "latest");
    let safe_name = sanitize_update_filename_component(asset_name, "sparkclip.exe");
    let downloaded_path = tmp_dir.join(format!("sparkclip-update-{safe_tag}-{safe_name}"));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&downloaded_path)?;
        f.write_all(&binary_bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&downloaded_path);
        return Err(save_error(err));
    }

    if use_msi {
        if let Err(err) = Command::new("msiexec.exe")
            .args([
                "/i",
                &downloaded_path.to_string_lossy(),
                "/passive",
                "/norestart",
            ])
            .spawn()
        {
            let _ = fs::remove_file(&downloaded_path);
            return Err(launch_error(err));
        }
    } else if use_installer {
        if let Err(err) = Command::new(&downloaded_path)
            .args(["/SILENT", "/CLOSEAPPLICATIONS", "/RESTARTAPPLICATIONS"])
            .spawn()
        {
            let _ = fs::remove_file(&downloaded_path);
            return Err(launch_error(err));
        }
    } else {
        let current_exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(err) => {
                let _ = fs::remove_file(&downloaded_path);
                return Err(launch_error(err));
            }
        };
        let helper_exe = tmp_dir.join("sparkclip-updater.exe");
        if let Err(err) = fs::copy(&current_exe, &helper_exe) {
            let _ = fs::remove_file(&downloaded_path);
            let _ = fs::remove_file(&helper_exe);
            return Err(save_error(err));
        }
        let pid = std::process::id().to_string();
        if let Err(err) = Command::new(&helper_exe)
            .args([
                "--apply-update",
                &current_exe.to_string_lossy(),
                &downloaded_path.to_string_lossy(),
                &pid,
            ])
            .spawn()
        {
            let _ = fs::remove_file(&downloaded_path);
            let _ = fs::remove_file(&helper_exe);
            return Err(launch_error(err));
        }
    }

    // Keep UPDATE_TEMP_IN_USE = true for the remainder of the process lifetime so the
    // spawned MSI/Inno/portable helper owns its %TEMP% files cleanly.
    temp_guard.disarm();
    Ok(())
}

/// Removes stale update installers (`sparkclip-update-*`) and portable helper copies
/// (`sparkclip-updater.exe`) left in `%TEMP%` after completed or aborted updates.
/// Never deletes directories, symlinks, foreign files, active update files, or the
/// currently running executable. Never blocks the UI thread if an update holds the lock.
pub fn cleanup_stale_update_files() {
    let Ok(_lock) = UPDATE_TEMP_LOCK.try_lock() else {
        return;
    };
    let current_exe = std::env::current_exe().ok();
    let _ = cleanup_stale_update_files_if_idle(
        UPDATE_TEMP_IN_USE.load(Ordering::SeqCst),
        &std::env::temp_dir(),
        current_exe.as_deref(),
    );
}

fn cleanup_stale_update_files_if_idle(
    update_in_use: bool,
    dir: &Path,
    current_exe: Option<&Path>,
) -> usize {
    if update_in_use {
        return 0;
    }
    cleanup_stale_update_files_in(dir, current_exe)
}

fn is_stale_update_temp_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "sparkclip-updater.exe" || lower.starts_with("sparkclip-update-")
}

fn cleanup_stale_update_files_in(dir: &Path, current_exe: Option<&Path>) -> usize {
    let current_norm = current_exe.map(|p| {
        p.canonicalize()
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_ascii_lowercase()
    });
    let mut removed = 0usize;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_stale_update_temp_name(name) {
            continue;
        }
        if let Some(ref cur) = current_norm {
            let cand = path
                .canonicalize()
                .unwrap_or_else(|_| path.clone())
                .to_string_lossy()
                .to_ascii_lowercase();
            if cand == *cur {
                continue;
            }
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn apply_portable_update_with<FSpawn, FErr>(
    target: &Path,
    source: &Path,
    max_retries: usize,
    retry_delay: Duration,
    mut spawn_target: FSpawn,
    mut on_error: FErr,
) -> i32
where
    FSpawn: FnMut(&Path) -> Result<(), String>,
    FErr: FnMut(&str),
{
    let backup = PathBuf::from(format!("{}.bak", target.display()));
    let staged = PathBuf::from(format!("{}.new.tmp", target.display()));
    let _ = fs::remove_file(&backup);
    let _ = fs::remove_file(&staged);

    if !source.is_file() {
        if target.is_file() {
            let _ = spawn_target(target);
        }
        on_error("Downloaded update file is missing");
        return 1;
    }

    // Stage the downloaded binary into target's directory BEFORE moving target so disk-full
    // or read-only-directory failures never leave the existing binary moved or partially overwritten,
    // and the final swap is a same-volume atomic rename.
    let stage_res = (|| -> std::io::Result<()> {
        let mut src = fs::File::open(source)?;
        let mut dst = fs::File::create(&staged)?;
        std::io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        Ok(())
    })();
    if let Err(err) = stage_res {
        let _ = fs::remove_file(&staged);
        let _ = fs::remove_file(source);
        if target.is_file() {
            let _ = spawn_target(target);
        }
        on_error(&format!("stage update failed: {err}"));
        return 1;
    }

    // Retry briefly in case antivirus holds the newly closed exe
    let mut swapped = false;
    let mut backup_created = false;
    let mut last_error = String::from("Could not replace executable");
    let attempts = max_retries.max(1);
    for attempt in 0..attempts {
        if !backup_created {
            match fs::rename(target, &backup) {
                Ok(()) => backup_created = true,
                Err(err) => {
                    last_error = format!("rename target failed: {err}");
                    if attempt + 1 < attempts && !retry_delay.is_zero() {
                        std::thread::sleep(retry_delay);
                    }
                    continue;
                }
            }
        }
        match fs::rename(&staged, target) {
            Ok(()) => {
                swapped = true;
                break;
            }
            Err(err) => {
                last_error = format!("promote staged update failed: {err}");
                if fs::rename(&backup, target).is_ok() {
                    backup_created = false;
                }
            }
        }
        if attempt + 1 < attempts && !retry_delay.is_zero() {
            std::thread::sleep(retry_delay);
        }
    }

    let _ = fs::remove_file(&staged);
    let _ = fs::remove_file(source);

    if !swapped {
        if backup_created && !target.is_file() {
            let _ = fs::rename(&backup, target);
        }
        if target.is_file() {
            let _ = spawn_target(target);
        }
        on_error(&last_error);
        return 1;
    }

    match spawn_target(target) {
        Ok(()) => {
            let _ = fs::remove_file(&backup);
            0
        }
        Err(err) => {
            // Roll back to previous working executable if the new binary fails to start
            let _ = fs::remove_file(target);
            if fs::rename(&backup, target).is_ok() {
                let _ = spawn_target(target);
            }
            on_error(&err);
            1
        }
    }
}

/// Runs in the temporary helper process when launched with `--apply-update <target> <source> <pid>`.
pub fn handle_cli_apply_update() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) != Some("--apply-update") {
        return None;
    }
    if args.len() < 5 {
        return Some(1);
    }
    let target = Path::new(&args[2]);
    let source = Path::new(&args[3]);
    let pid: u32 = args[4].parse().unwrap_or(0);

    if pid != 0 {
        unsafe {
            if let Ok(proc) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                let _ = WaitForSingleObject(proc, 10_000);
                let _ = CloseHandle(proc);
            }
        }
    } else {
        std::thread::sleep(Duration::from_millis(800));
    }

    let code = apply_portable_update_with(
        target,
        source,
        10,
        Duration::from_millis(200),
        |exe| {
            Command::new(exe)
                .arg("--minimized")
                .spawn()
                .map(|_| ())
                .map_err(|e| e.to_string())
        },
        |err| {
            let text = Config::load_checked().config.lang.text();
            let msg = i18n::format(text.update_save_failed, &[("error", &err)]);
            show_fatal_error_dialog("SparkClip", &msg);
        },
    );
    Some(code)
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn resolve_scheme_and_port(
    scheme: WINHTTP_INTERNET_SCHEME,
    port: u16,
) -> Result<(u16, WINHTTP_OPEN_REQUEST_FLAGS), String> {
    let is_https = if scheme == WINHTTP_INTERNET_SCHEME_HTTPS {
        true
    } else if scheme == WINHTTP_INTERNET_SCHEME_HTTP {
        false
    } else {
        return Err(format!("Unsupported URL scheme ({})", scheme.0));
    };
    let resolved_port = if port != 0 {
        port
    } else if is_https {
        443
    } else {
        80
    };
    let flags = if is_https {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    Ok((resolved_port, flags))
}

fn validate_http_status(status_code: u32) -> Result<(), String> {
    if !(200..300).contains(&status_code) {
        return Err(format!("HTTP {status_code}"));
    }
    Ok(())
}

fn winhttp_get_bytes(url: &str, max_bytes: usize, is_api: bool) -> Result<Vec<u8>, String> {
    let wide_url = to_wide(url);
    let mut host_buf = [0u16; 256];
    let mut path_buf = [0u16; 2048];
    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: windows::core::PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: windows::core::PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        ..Default::default()
    };

    unsafe {
        WinHttpCrackUrl(&wide_url[..wide_url.len() - 1], 0, &mut comps)
            .map_err(|e| format!("crack url: {e}"))?;

        let (port, flags) = resolve_scheme_and_port(comps.nScheme, comps.nPort)?;

        let host = String::from_utf16_lossy(&host_buf[..comps.dwHostNameLength as usize]);
        let path = String::from_utf16_lossy(&path_buf[..comps.dwUrlPathLength as usize]);
        let wide_host = to_wide(&host);
        let wide_path = to_wide(&path);

        let ua = to_wide(&format!("SparkClip/{CURRENT_VERSION}"));
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let session = WinHttpHandle(session);

        let conn = WinHttpConnect(session.0, PCWSTR(wide_host.as_ptr()), port, 0);
        if conn.is_null() {
            return Err("WinHttpConnect failed".into());
        }
        let conn = WinHttpHandle(conn);

        let req = WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            PCWSTR(wide_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            return Err("WinHttpOpenRequest failed".into());
        }
        let req = WinHttpHandle(req);

        let headers = if is_api {
            to_wide("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n")
        } else {
            to_wide("Accept: */*\r\n")
        };

        let sent = WinHttpSendRequest(
            req.0,
            Some(&headers[..headers.len() - 1]),
            None,
            0,
            0,
            0,
        )
        .is_ok();

        if !sent || WinHttpReceiveResponse(req.0, std::ptr::null_mut()).is_err() {
            return Err("HTTP request failed (offline or blocked)".into());
        }

        let mut status_code: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders failed: {e}"))?;
        validate_http_status(status_code)?;

        let mut content_length: u64 = 0;
        let mut content_length_size: u32 = std::mem::size_of::<u64>() as u32;
        let expected_len = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
            PCWSTR::null(),
            Some(&mut content_length as *mut u64 as *mut c_void),
            &mut content_length_size,
            std::ptr::null_mut(),
        )
        .ok()
        .map(|()| content_length);
        if let Some(expected) = expected_len
            && expected > max_bytes as u64
        {
            return Err("Response exceeded maximum allowed size".into());
        }

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(req.0, &mut avail)
                .map_err(|e| format!("HTTP read failed: {e}"))?;
            if avail == 0 {
                break;
            }
            if out.len().saturating_add(avail as usize) > max_bytes {
                return Err("Response exceeded maximum allowed size".into());
            }
            let chunk_len = (avail as usize).min(65536);
            let mut buf = vec![0u8; chunk_len];
            let mut read: u32 = 0;
            WinHttpReadData(
                req.0,
                buf.as_mut_ptr() as *mut c_void,
                chunk_len as u32,
                &mut read,
            )
            .map_err(|e| format!("HTTP read failed: {e}"))?;
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
        }

        if let Some(expected) = expected_len
            && (out.len() as u64) < expected
        {
            return Err("HTTP read failed: truncated response".into());
        }

        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn parses_sha256_manifest() {
        let manifest = "\
a53818bbb4cb1f05cbc9328c37fef4257a1cbaa903abc221c4ec37a31ca29311  SparkClip-v0.2.0-x64.msi
e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  SparkClip-Setup-v0.2.0.exe
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  sparkclip.exe
";
        assert_eq!(
            parse_sha256sums(manifest, "SparkClip-v0.2.0-x64.msi").as_deref(),
            Some("a53818bbb4cb1f05cbc9328c37fef4257a1cbaa903abc221c4ec37a31ca29311")
        );
        assert_eq!(
            parse_sha256sums(manifest, "SparkClip-Setup-v0.2.0.exe").as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert_eq!(
            parse_sha256sums(manifest, "SPARKCLIP.EXE").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert!(parse_sha256sums(manifest, "missing.zip").is_none());
    }

    #[test]
    fn cleans_markdown_changelog() {
        let raw = "### Highlights\n- **Added** `Win+V` OCR\n\n- Fixed bug";
        assert_eq!(clean_changelog(raw), "Highlights\n- Added Win+V OCR\n\n- Fixed bug");
    }

    #[test]
    fn selects_tls_by_scheme_not_port_and_validates_http_status() {
        // HTTPS on custom port 8443 MUST set WINHTTP_FLAG_SECURE
        assert_eq!(
            resolve_scheme_and_port(WINHTTP_INTERNET_SCHEME_HTTPS, 8443).unwrap(),
            (8443, WINHTTP_FLAG_SECURE)
        );
        // HTTPS with port 0 defaults to 443 + secure
        assert_eq!(
            resolve_scheme_and_port(WINHTTP_INTERNET_SCHEME_HTTPS, 0).unwrap(),
            (443, WINHTTP_FLAG_SECURE)
        );
        // HTTP even on port 443 MUST NOT set WINHTTP_FLAG_SECURE
        assert_eq!(
            resolve_scheme_and_port(WINHTTP_INTERNET_SCHEME_HTTP, 443).unwrap(),
            (443, WINHTTP_OPEN_REQUEST_FLAGS(0))
        );
        // HTTP with port 0 defaults to 80 + non-secure
        assert_eq!(
            resolve_scheme_and_port(WINHTTP_INTERNET_SCHEME_HTTP, 0).unwrap(),
            (80, WINHTTP_OPEN_REQUEST_FLAGS(0))
        );
        // Unknown scheme rejected
        assert!(resolve_scheme_and_port(WINHTTP_INTERNET_SCHEME(99), 80).is_err());

        // Only 2xx statuses are accepted
        assert!(validate_http_status(200).is_ok());
        assert!(validate_http_status(206).is_ok());
        assert!(validate_http_status(299).is_ok());
        for bad in [0, 100, 199, 301, 302, 304, 400, 404, 500, 503] {
            assert!(
                validate_http_status(bad).is_err(),
                "status {bad} must be rejected"
            );
        }
    }

    #[test]
    fn cleans_only_stale_sparkclip_update_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let msi = dir.path().join("sparkclip-update-v0.2.0-SparkClip-v0.2.0-x64.msi");
        let setup = dir.path().join("SPARKCLIP-UPDATE-v0.2.0-Setup.exe");
        let helper = dir.path().join("sparkclip-updater.exe");
        let unrelated = dir.path().join("other-app-update.tmp");
        let subdir = dir.path().join("sparkclip-update-dir");

        fs::write(&msi, b"msi").unwrap();
        fs::write(&setup, b"setup").unwrap();
        fs::write(&helper, b"helper").unwrap();
        fs::write(&unrelated, b"keep").unwrap();
        fs::create_dir(&subdir).unwrap();

        // When current_exe points to helper, helper is NOT deleted while running
        let other_exe = dir.path().join("sparkclip.exe");
        let removed_while_helper = cleanup_stale_update_files_in(dir.path(), Some(&helper));
        assert_eq!(removed_while_helper, 2);
        assert!(!msi.exists());
        assert!(!setup.exists());
        assert!(helper.exists(), "running helper exe must be preserved");
        assert!(unrelated.exists(), "unrelated temp file must be preserved");
        assert!(subdir.exists(), "directories must never be deleted");

        assert_eq!(
            sanitize_update_filename_component("v0.2.1", "latest"),
            "v0.2.1"
        );
        assert_eq!(
            sanitize_update_filename_component("..\\evil/../../cmd.exe", "fallback"),
            "fallback"
        );
        assert_eq!(
            sanitize_update_filename_component("SparkClip-v0.2.1-x64.msi", "fallback"),
            "SparkClip-v0.2.1-x64.msi"
        );

        // When an update is actively in progress/launched, cleanup must be a no-op
        assert_eq!(
            cleanup_stale_update_files_if_idle(true, dir.path(), Some(&other_exe)),
            0
        );
        assert!(helper.exists(), "active update helper must not be deleted while in use");

        // On normal startup (current_exe is elsewhere), stale helper IS deleted
        let removed_on_startup =
            cleanup_stale_update_files_if_idle(false, dir.path(), Some(&other_exe));
        assert_eq!(removed_on_startup, 1);
        assert!(!helper.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn portable_update_handles_success_swap_failure_and_launch_rollback() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Happy path: swaps target, removes source and .bak, launches new binary, no error
        let target1 = dir.path().join("app1.exe");
        let source1 = dir.path().join("sparkclip-update-v0.2.1-sparkclip.exe");
        fs::write(&target1, b"old-v1").unwrap();
        fs::write(&source1, b"new-v2").unwrap();
        let mut launched1 = Vec::new();
        let mut errors1 = Vec::new();
        let code1 = apply_portable_update_with(
            &target1,
            &source1,
            3,
            Duration::ZERO,
            |p| {
                launched1.push(p.to_path_buf());
                Ok(())
            },
            |e| errors1.push(e.to_string()),
        );
        assert_eq!(code1, 0);
        assert_eq!(fs::read(&target1).unwrap(), b"new-v2");
        assert!(!source1.exists());
        assert!(!PathBuf::from(format!("{}.bak", target1.display())).exists());
        assert_eq!(launched1, vec![target1.clone()]);
        assert!(errors1.is_empty());

        // 2. Swap failure (target locked/missing or source missing): preserves existing target,
        //    cleans source, relaunches existing binary, and surfaces error
        let target2 = dir.path().join("app2.exe");
        let missing_source = dir.path().join("sparkclip-update-missing.exe");
        fs::write(&target2, b"old-v1").unwrap();
        let mut launched2 = Vec::new();
        let mut errors2 = Vec::new();
        let code2 = apply_portable_update_with(
            &target2,
            &missing_source,
            2,
            Duration::ZERO,
            |p| {
                launched2.push(p.to_path_buf());
                Ok(())
            },
            |e| errors2.push(e.to_string()),
        );
        assert_eq!(code2, 1);
        assert_eq!(fs::read(&target2).unwrap(), b"old-v1");
        assert_eq!(launched2, vec![target2.clone()]);
        assert!(!errors2.is_empty());

        // 3. Rename failure (e.g. target path is a missing file while source exists):
        //    source is cleaned up and error is surfaced
        let missing_target = dir.path().join("nonexistent.exe");
        let source3 = dir.path().join("sparkclip-update-v0.2.1.exe");
        fs::write(&source3, b"new-v2").unwrap();
        let mut errors3 = Vec::new();
        let code3 = apply_portable_update_with(
            &missing_target,
            &source3,
            2,
            Duration::ZERO,
            |_| Ok(()),
            |e| errors3.push(e.to_string()),
        );
        assert_eq!(code3, 1);
        assert!(!source3.exists(), "source temp file must be removed even on rename failure");
        assert!(
            !PathBuf::from(format!("{}.new.tmp", missing_target.display())).exists(),
            "staged temp file must be cleaned up on failure"
        );
        assert!(!errors3.is_empty());

        // 4. New binary fails to start -> rolls back to previous binary, relaunches old, surfaces error
        let target4 = dir.path().join("app4.exe");
        let source4 = dir.path().join("sparkclip-update-bad.exe");
        fs::write(&target4, b"old-working").unwrap();
        fs::write(&source4, b"broken-new").unwrap();
        let mut spawn_calls = 0usize;
        let mut errors4 = Vec::new();
        let code4 = apply_portable_update_with(
            &target4,
            &source4,
            2,
            Duration::ZERO,
            |p| {
                spawn_calls += 1;
                if spawn_calls == 1 {
                    assert_eq!(fs::read(p).unwrap(), b"broken-new");
                    Err("Access is denied".into())
                } else {
                    assert_eq!(fs::read(p).unwrap(), b"old-working");
                    Ok(())
                }
            },
            |e| errors4.push(e.to_string()),
        );
        assert_eq!(code4, 1);
        assert_eq!(spawn_calls, 2);
        assert_eq!(fs::read(&target4).unwrap(), b"old-working");
        assert!(!source4.exists());
        assert!(!PathBuf::from(format!("{}.bak", target4.display())).exists());
        assert!(!errors4.is_empty());
    }

    #[test]
    fn winhttp_get_bytes_handles_200_and_rejects_non_2xx_and_truncated_stream() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 1024];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                if first_line.contains("GET /ok ") {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello world",
                    );
                } else if first_line.contains("GET /not-modified ") {
                    let _ = stream.write_all(
                        b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n",
                    );
                } else if first_line.contains("GET /oversized ") {
                    let body = vec![b'x'; 256];
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&body);
                } else if first_line.contains("GET /oversized-chunked ") {
                    // Chunked response with no Content-Length exceeding max_bytes
                    let chunk = "a".repeat(80);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{chunk}\r\n0\r\n\r\n",
                        chunk.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else if first_line.contains("GET /truncated-chunked ") {
                    // Send incomplete chunked body then drop socket abruptly
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n100\r\npartial",
                    );
                    let _ = stream.flush();
                } else if first_line.contains("GET /truncated-len ") {
                    // Send fewer bytes than declared Content-Length then close cleanly
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\nConnection: close\r\n\r\npartial",
                    );
                    let _ = stream.flush();
                }
            }
        });

        let base = format!("http://127.0.0.1:{}", addr.port());
        let ok_bytes = winhttp_get_bytes(&format!("{base}/ok"), 1024, false).unwrap();
        assert_eq!(ok_bytes, b"hello world");

        let err_304 = winhttp_get_bytes(&format!("{base}/not-modified"), 1024, false).unwrap_err();
        assert!(err_304.contains("304"), "expected HTTP 304 error, got: {err_304}");

        let err_big = winhttp_get_bytes(&format!("{base}/oversized"), 64, false).unwrap_err();
        assert!(
            err_big.contains("maximum allowed size"),
            "expected size limit error, got: {err_big}"
        );

        let err_big_chunked =
            winhttp_get_bytes(&format!("{base}/oversized-chunked"), 64, false).unwrap_err();
        assert!(
            err_big_chunked.contains("maximum allowed size"),
            "expected chunked size limit error, got: {err_big_chunked}"
        );

        let err_trunc =
            winhttp_get_bytes(&format!("{base}/truncated-chunked"), 1024, false).unwrap_err();
        assert!(
            err_trunc.contains("HTTP read failed"),
            "expected chunked truncated read error, got: {err_trunc}"
        );

        let err_trunc_len =
            winhttp_get_bytes(&format!("{base}/truncated-len"), 1024, false).unwrap_err();
        assert!(
            err_trunc_len.contains("HTTP read failed"),
            "expected Content-Length truncated read error, got: {err_trunc_len}"
        );

        server.join().unwrap();
    }

    #[test]
    fn update_temp_guard_resets_on_drop_and_preserves_flag_when_disarmed() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("sparkclip-update-v0.2.0.msi");
        fs::write(&stale, b"installer").unwrap();

        {
            let _guard = UpdateTempGuard::acquire();
            assert!(UPDATE_TEMP_IN_USE.load(Ordering::SeqCst));
            // While guard is held, cleanup must be a no-op
            assert_eq!(
                cleanup_stale_update_files_if_idle(
                    UPDATE_TEMP_IN_USE.load(Ordering::SeqCst),
                    dir.path(),
                    None,
                ),
                0
            );
            assert!(stale.exists());
        }
        // Dropped without disarm -> flag resets and cleanup can proceed
        assert!(!UPDATE_TEMP_IN_USE.load(Ordering::SeqCst));
        assert_eq!(
            cleanup_stale_update_files_if_idle(
                UPDATE_TEMP_IN_USE.load(Ordering::SeqCst),
                dir.path(),
                None,
            ),
            1
        );
        assert!(!stale.exists());

        // Disarming keeps UPDATE_TEMP_IN_USE = true (then manually reset for test isolation)
        let guard = UpdateTempGuard::acquire();
        guard.disarm();
        assert!(UPDATE_TEMP_IN_USE.load(Ordering::SeqCst));
        UPDATE_TEMP_IN_USE.store(false, Ordering::SeqCst);
    }
}
