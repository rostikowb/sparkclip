use std::path::Path;
use std::sync::OnceLock;
use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::DataExchange::{
    GetClipboardData, GetClipboardOwner, IsClipboardFormatAvailable, RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

struct PrivacyFormats {
    exclude_monitor: u32,
    can_include_history: u32,
    can_upload_cloud: u32,
    viewer_ignore: u32,
    concealed: u32,
}

fn privacy_formats() -> &'static PrivacyFormats {
    static FORMATS: OnceLock<PrivacyFormats> = OnceLock::new();
    FORMATS.get_or_init(|| unsafe {
        PrivacyFormats {
            exclude_monitor: RegisterClipboardFormatW(w!(
                "ExcludeClipboardContentFromMonitorProcessing"
            )),
            can_include_history: RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
            can_upload_cloud: RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")),
            viewer_ignore: RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
            concealed: RegisterClipboardFormatW(w!("org.nspasteboard.ConcealedType")),
        }
    })
}

/// Must be called while the clipboard is open (`OpenClipboard` succeeded).
pub unsafe fn is_open_clipboard_sensitive() -> bool {
    let fmts = privacy_formats();

    if fmts.exclude_monitor != 0 && IsClipboardFormatAvailable(fmts.exclude_monitor).is_ok() {
        return true;
    }
    if fmts.viewer_ignore != 0 && IsClipboardFormatAvailable(fmts.viewer_ignore).is_ok() {
        return true;
    }
    if fmts.concealed != 0 && IsClipboardFormatAvailable(fmts.concealed).is_ok() {
        return true;
    }
    if fmts.can_include_history != 0 && IsClipboardFormatAvailable(fmts.can_include_history).is_ok()
        && let Ok(handle) = GetClipboardData(fmts.can_include_history) {
            let hmem = windows::Win32::Foundation::HGLOBAL(handle.0);
            let sz = GlobalSize(hmem);
            if sz >= 4 {
                let ptr = GlobalLock(hmem) as *const u32;
                if !ptr.is_null() {
                    let allowed = *ptr;
                    let _ = GlobalUnlock(hmem);
                    if allowed == 0 {
                        return true;
                    }
                }
            }
        }
    false
}

/// Marks the currently open clipboard (`OpenClipboard` succeeded) with Windows'
/// standard privacy formats (`ExcludeClipboardContentFromMonitorProcessing`,
/// `CanIncludeInClipboardHistory = 0`, and `CanUploadToCloudClipboard = 0`) so neither
/// Windows Clipboard History / cloud sync nor third-party clipboard monitors record
/// sensitive secrets (e.g. Wi-Fi passwords or `otpauth://` 2FA URIs copied from QR codes).
pub unsafe fn mark_open_clipboard_sensitive() {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::SetClipboardData;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    let fmts = privacy_formats();
    let set_dword = |fmt: u32, val: u32| {
        if fmt == 0 {
            return;
        }
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of::<u32>()) {
            let ptr = GlobalLock(hmem) as *mut u32;
            if !ptr.is_null() {
                *ptr = val;
                let _ = GlobalUnlock(hmem);
                if SetClipboardData(fmt, Some(HANDLE(hmem.0))).is_err() {
                    let _ = GlobalFree(Some(hmem));
                }
            } else {
                let _ = GlobalFree(Some(hmem));
            }
        }
    };
    set_dword(fmts.exclude_monitor, 0);
    set_dword(fmts.can_include_history, 0);
    set_dword(fmts.can_upload_cloud, 0);
}

unsafe fn hwnd_app_info(hwnd: HWND) -> Option<(String, String)> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        return None;
    }
    let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
        return None;
    };
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
    let _ = CloseHandle(proc);
    if !ok || len == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    let exe = Path::new(&full)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if exe.is_empty() {
        return None;
    }
    let friendly = friendly_app_name(&exe);
    Some((exe, friendly))
}

/// Returns `(exe_filename, friendly_display_name)` of the clipboard owner process,
/// falling back to the foreground window if the owner HWND is unset or unavailable.
pub fn clipboard_source_app_info() -> (String, String) {
    unsafe {
        if let Ok(owner) = GetClipboardOwner()
            && let Some(info) = hwnd_app_info(owner)
        {
            return info;
        }
        foreground_app_info()
    }
}

/// Returns `(exe_filename, friendly_display_name)` of the current foreground application.
pub fn foreground_app_info() -> (String, String) {
    unsafe {
        hwnd_app_info(GetForegroundWindow()).unwrap_or_else(|| (String::new(), "Windows".to_string()))
    }
}

pub fn is_app_excluded(exe: &str, excluded: &[String]) -> bool {
    if exe.is_empty() {
        return false;
    }
    excluded.iter().any(|e| e.eq_ignore_ascii_case(exe))
}

pub fn friendly_app_name(exe: &str) -> String {
    match exe.to_ascii_lowercase().as_str() {
        "code.exe" | "code - insiders.exe" => "VS Code".into(),
        "chrome.exe" => "Chrome".into(),
        "msedge.exe" => "Edge".into(),
        "firefox.exe" => "Firefox".into(),
        "brave.exe" => "Brave".into(),
        "opera.exe" => "Opera".into(),
        "vivaldi.exe" => "Vivaldi".into(),
        "windowsterminal.exe" => "Terminal".into(),
        "pwsh.exe" | "powershell.exe" => "PowerShell".into(),
        "cmd.exe" => "Command Prompt".into(),
        "explorer.exe" => "Explorer".into(),
        "telegram.exe" => "Telegram".into(),
        "discord.exe" => "Discord".into(),
        "slack.exe" => "Slack".into(),
        "notion.exe" => "Notion".into(),
        "obsidian.exe" => "Obsidian".into(),
        "figma.exe" => "Figma".into(),
        "notepad.exe" => "Notepad".into(),
        "notepad++.exe" => "Notepad++".into(),
        "snippingtool.exe" | "screenclippinghost.exe" => "Snipping Tool".into(),
        "flameshot.exe" => "Flameshot".into(),
        "onenote.exe" => "OneNote".into(),
        "winword.exe" => "Word".into(),
        "excel.exe" => "Excel".into(),
        "webstorm64.exe" => "WebStorm".into(),
        "idea64.exe" => "IntelliJ IDEA".into(),
        "rustrover64.exe" => "RustRover".into(),
        "cursor.exe" => "Cursor".into(),
        "antigravity.exe" => "Antigravity".into(),
        "" => "Windows".into(),
        other => {
            let stem = other.strip_suffix(".exe").unwrap_or(other);
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Windows".into(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_friendly_names_and_exclusions() {
        assert_eq!(friendly_app_name("Code.exe"), "VS Code");
        assert_eq!(friendly_app_name("WindowsTerminal.exe"), "Terminal");
        assert!(is_app_excluded(
            "keepassxc.exe",
            &["KeePassXC.exe".to_string(), "1Password.exe".to_string()]
        ));
        assert!(!is_app_excluded("chrome.exe", &["KeePassXC.exe".to_string()]));
    }

    #[test]
    fn registers_microsoft_documented_cloud_clipboard_format_name() {
        use windows::Win32::System::DataExchange::GetClipboardFormatNameW;

        let fmt = privacy_formats().can_upload_cloud;
        assert_ne!(fmt, 0, "CanUploadToCloudClipboard format must register");
        let mut buf = [0u16; 128];
        let len = unsafe { GetClipboardFormatNameW(fmt, &mut buf) };
        assert!(len > 0);
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        assert_eq!(name, "CanUploadToCloudClipboard");
    }
}
