use crate::i18n::Language;
use crate::win32::system::to_wide;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, OnceLock};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS,
    ERROR_HOTKEY_ALREADY_REGISTERED, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, SendInput, UnregisterHotKey, HOT_KEY_MODIFIERS, INPUT,
    INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_MENU, VK_NONAME, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, LoadIconW,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    SetWindowsHookExW, TrackPopupMenu, TranslateMessage, UnhookWindowsHookEx, HHOOK,
    IDI_APPLICATION, KBDLLHOOKSTRUCT, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    WH_KEYBOARD_LL, WM_APP, WM_CLIPBOARDUPDATE, WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONUP, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
};

const CLASS_NAME: PCWSTR = w!("SparkClipMsgWindow");
const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_APP_WAKE: u32 = WM_APP + 2;
const WM_APP_HOTKEY_MAIN: u32 = WM_APP + 3;
const WM_APP_HOTKEY_EMOJI: u32 = WM_APP + 4;
const WM_APP_HOTKEY_CMD: u32 = WM_APP + 5;
const WM_APP_UPDATE_TRAY: u32 = WM_APP + 6;
const WM_APP_SHUTDOWN: u32 = WM_APP + 7;
const WM_APP_QUIT_APP: u32 = WM_APP + 8;
const WM_APP_TRAY_BALLOON: u32 = WM_APP + 9;

pub const HOTKEY_ID_MAIN_A: i32 = 1;
pub const HOTKEY_ID_EMOJI: i32 = 2;
pub const HOTKEY_ID_MAIN_B: i32 = 3;

const MENU_OPEN: usize = 1001;
const MENU_PAUSE: usize = 1002;
const MENU_CLEAR: usize = 1003;
const MENU_SETTINGS: usize = 1004;
const MENU_QUIT: usize = 1005;
const MENU_RESUME: usize = 1006;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyErrorKind {
    AlreadyRegistered,
    AccessDenied,
    HookInstallFailed,
    InvalidHotkey,
    Win32Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyError {
    pub kind: HotkeyErrorKind,
    pub win32_code: Option<u32>,
}

impl HotkeyError {
    pub fn invalid() -> Self {
        Self {
            kind: HotkeyErrorKind::InvalidHotkey,
            win32_code: None,
        }
    }

    pub fn from_register_hotkey_code(code: u32) -> Self {
        if code == ERROR_HOTKEY_ALREADY_REGISTERED.0 {
            Self {
                kind: HotkeyErrorKind::AlreadyRegistered,
                win32_code: Some(code),
            }
        } else if code == ERROR_ACCESS_DENIED.0 {
            Self {
                kind: HotkeyErrorKind::AccessDenied,
                win32_code: Some(code),
            }
        } else {
            Self {
                kind: HotkeyErrorKind::Win32Error,
                win32_code: (code != 0).then_some(code),
            }
        }
    }

    pub fn from_hook_error_code(code: u32) -> Self {
        if code == ERROR_ACCESS_DENIED.0 {
            Self {
                kind: HotkeyErrorKind::AccessDenied,
                win32_code: Some(code),
            }
        } else {
            Self {
                kind: HotkeyErrorKind::HookInstallFailed,
                win32_code: (code != 0).then_some(code),
            }
        }
    }
}

fn extract_win32_code(err: &windows::core::Error) -> u32 {
    let hr = err.code().0 as u32;
    if (hr & 0xFFFF_0000) == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        unsafe { GetLastError().0 }
    }
}

#[derive(Debug, Clone)]
pub enum ServiceEvent {
    ClipboardChanged(u64, u64, u64), // (capture_epoch, history_gen, privacy_gen)
    OpenClipboard,
    OpenEmoji,
    ShowSafeModeWarning,
    PausedChanged(bool),
    ClearUnpinned,
    OpenSettings,
    MainHotkeyStaged {
        req_id: u64,
        hotkey: String,
        previous: String,
        result: Result<(), HotkeyError>,
        restore_error: Option<HotkeyError>,
    },
    MainHotkeyAborted {
        req_id: u64,
        previous: String,
        restore_result: Result<(), HotkeyError>,
    },
    StartupHotkeyFailed {
        hotkey: String,
        error: HotkeyError,
    },
    EmojiHookFailed {
        error: HotkeyError,
    },
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainRegistration {
    Slot { slot_id: i32, key: ParsedHotkey },
    Hook { key: ParsedHotkey },
}

impl MainRegistration {
    pub fn key(self) -> ParsedHotkey {
        match self {
            Self::Slot { key, .. } | Self::Hook { key } => key,
        }
    }

    pub fn uses_hook(self) -> bool {
        matches!(self, Self::Hook { .. })
    }
}

pub trait HotkeyBackend {
    fn register_hotkey(&mut self, slot_id: i32, key: ParsedHotkey) -> Result<(), HotkeyError>;
    fn unregister_hotkey(&mut self, slot_id: i32);
    fn ensure_ll_hook(&mut self) -> Result<(), HotkeyError>;
    fn release_ll_hook_if_unused(&mut self, main_needs_hook: bool, emoji_needs_hook: bool);
    fn set_hook_main_key(&mut self, key: Option<ParsedHotkey>);
    fn set_active_main_slot(&mut self, slot_id: i32);
    fn set_hook_emoji_state(&mut self, emoji_key: Option<ParsedHotkey>, replace_win_emoji: bool);
}

#[derive(Debug, Clone)]
pub struct StagedMainHotkey {
    pub req_id: u64,
    pub spec: String,
    pub registration: MainRegistration,
    pub reused_active: bool,
}

/// Manages staged vs active registration slots for the main clipboard hotkey so
/// switching hotkeys never unregisters the working shortcut before the new one succeeds,
/// and `WM_HOTKEY` events from any non-active (staged or obsolete) slot are ignored.
#[derive(Debug, Default)]
pub struct MainHotkeyManager {
    active: Option<(String, MainRegistration)>,
    staged: Option<StagedMainHotkey>,
}

impl MainHotkeyManager {
    pub fn active_slot_id(&self) -> i32 {
        match self.active {
            Some((_, MainRegistration::Slot { slot_id, .. })) => slot_id,
            _ => 0,
        }
    }

    #[cfg(test)]
    pub fn active_spec(&self) -> Option<&str> {
        self.active.as_ref().map(|(s, _)| s.as_str())
    }

    pub fn main_needs_hook(&self) -> bool {
        let active_hook = self
            .active
            .as_ref()
            .is_some_and(|(_, reg)| reg.uses_hook());
        let staged_hook = self
            .staged
            .as_ref()
            .is_some_and(|s| s.registration.uses_hook());
        active_hook || staged_hook
    }

    fn next_free_slot(&self) -> i32 {
        match self.active_slot_id() {
            HOTKEY_ID_MAIN_A => HOTKEY_ID_MAIN_B,
            _ => HOTKEY_ID_MAIN_A,
        }
    }

    fn clear_staged(&mut self, backend: &mut impl HotkeyBackend, emoji_needs_hook: bool) {
        if let Some(staged) = self.staged.take() {
            if !staged.reused_active
                && let MainRegistration::Slot { slot_id, .. } = staged.registration
            {
                backend.unregister_hotkey(slot_id);
            }
            backend.release_ll_hook_if_unused(self.main_needs_hook(), emoji_needs_hook);
        }
    }

    /// Stages `spec` on the non-active slot (or installs `WH_KEYBOARD_LL` for `Win+` hotkeys)
    /// WITHOUT deactivating or unregistering the current active shortcut.
    pub fn stage(
        &mut self,
        backend: &mut impl HotkeyBackend,
        req_id: u64,
        spec: &str,
        emoji_needs_hook: bool,
    ) -> Result<(), HotkeyError> {
        // Any superseded staged transaction is cleaned up first so rapid switches never leak slots.
        self.clear_staged(backend, emoji_needs_hook);

        let parsed = ParsedHotkey::parse(spec).ok_or_else(HotkeyError::invalid)?;

        if let Some((_, reg)) = self.active
            && reg.key() == parsed
        {
            self.staged = Some(StagedMainHotkey {
                req_id,
                spec: spec.to_string(),
                registration: reg,
                reused_active: true,
            });
            return Ok(());
        }

        if parsed.win {
            backend.ensure_ll_hook()?;
            self.staged = Some(StagedMainHotkey {
                req_id,
                spec: spec.to_string(),
                registration: MainRegistration::Hook { key: parsed },
                reused_active: false,
            });
            Ok(())
        } else {
            let slot_id = self.next_free_slot();
            backend.register_hotkey(slot_id, parsed)?;
            // Slot is staged only; active slot remains unchanged until commit().
            self.staged = Some(StagedMainHotkey {
                req_id,
                spec: spec.to_string(),
                registration: MainRegistration::Slot {
                    slot_id,
                    key: parsed,
                },
                reused_active: false,
            });
            Ok(())
        }
    }

    /// Promotes the staged shortcut matching `req_id` to active and tears down the previous one.
    pub fn commit(
        &mut self,
        backend: &mut impl HotkeyBackend,
        req_id: u64,
        emoji_needs_hook: bool,
    ) -> bool {
        if self.staged.as_ref().map(|s| s.req_id) != Some(req_id) {
            return false;
        }
        let staged = self.staged.take().unwrap();
        if staged.reused_active {
            if let Some((ref mut spec, _)) = self.active {
                *spec = staged.spec;
            }
            return true;
        }

        let old = self.active.take();
        match staged.registration {
            MainRegistration::Slot { slot_id, .. } => {
                backend.set_hook_main_key(None);
                backend.set_active_main_slot(slot_id);
            }
            MainRegistration::Hook { key } => {
                backend.set_active_main_slot(0);
                backend.set_hook_main_key(Some(key));
            }
        }
        self.active = Some((staged.spec, staged.registration));

        if let Some((_, MainRegistration::Slot { slot_id: old_slot, .. })) = old {
            backend.unregister_hotkey(old_slot);
        }
        backend.release_ll_hook_if_unused(self.main_needs_hook(), emoji_needs_hook);
        true
    }

    /// Ensures `expected_spec` is currently active. If it is already active (normal staged-slot
    /// path), returns `Ok(())` without re-registering. Otherwise attempts to re-register it and
    /// returns `Err(restore_err)` honestly if restoration fails.
    pub fn ensure_previous_active(
        &mut self,
        backend: &mut impl HotkeyBackend,
        req_id: u64,
        previous_spec: &str,
        emoji_needs_hook: bool,
    ) -> Result<(), HotkeyError> {
        if let Some(prev_parsed) = ParsedHotkey::parse(previous_spec)
            && self
                .active
                .as_ref()
                .is_some_and(|(_, reg)| reg.key() == prev_parsed)
        {
            return Ok(());
        }
        let restore_req = req_id.wrapping_add(0x8000_0000_0000_0000);
        self.stage(backend, restore_req, previous_spec, emoji_needs_hook)?;
        self.commit(backend, restore_req, emoji_needs_hook);
        Ok(())
    }

    /// Aborts a staged transaction (e.g. after `config.toml` write failure) and verifies that
    /// `previous_spec` is active. If `previous_spec` is not currently active, attempts to
    /// restore it and returns `Err(restore_err)` honestly if restoration also fails.
    pub fn abort_and_restore(
        &mut self,
        backend: &mut impl HotkeyBackend,
        req_id: u64,
        previous_spec: &str,
        emoji_needs_hook: bool,
    ) -> Result<(), HotkeyError> {
        if self.staged.as_ref().map(|s| s.req_id) == Some(req_id) {
            self.clear_staged(backend, emoji_needs_hook);
        }
        self.ensure_previous_active(backend, req_id, previous_spec, emoji_needs_hook)
    }

    /// Initial registration at Win32 service startup.
    pub fn register_initial(
        &mut self,
        backend: &mut impl HotkeyBackend,
        spec: &str,
        emoji_needs_hook: bool,
    ) -> Result<(), HotkeyError> {
        self.stage(backend, 0, spec, emoji_needs_hook)?;
        self.commit(backend, 0, emoji_needs_hook);
        Ok(())
    }
}

/// Applies ONLY emoji shortcut settings without touching the active main hotkey registration.
/// Returns `Ok(emoji_needs_hook)` or `Err(error)` if `SetWindowsHookExW` fails.
pub fn apply_emoji_hotkeys(
    backend: &mut impl HotkeyBackend,
    emoji_spec: &str,
    replace_win_emoji: bool,
    main_needs_hook: bool,
) -> Result<bool, HotkeyError> {
    backend.unregister_hotkey(HOTKEY_ID_EMOJI);
    backend.set_hook_emoji_state(None, false);

    let mut emoji_hook_key: Option<ParsedHotkey> = None;
    let mut emoji_needs_hook = replace_win_emoji;

    if let Some(hk) = ParsedHotkey::parse(emoji_spec) {
        if hk.win {
            emoji_hook_key = Some(hk);
            emoji_needs_hook = true;
        } else {
            let _ = backend.register_hotkey(HOTKEY_ID_EMOJI, hk);
        }
    }

    if emoji_needs_hook {
        if let Err(err) = backend.ensure_ll_hook() {
            backend.set_hook_emoji_state(None, false);
            backend.release_ll_hook_if_unused(main_needs_hook, false);
            return Err(err);
        }
        backend.set_hook_emoji_state(emoji_hook_key, replace_win_emoji);
    } else {
        backend.release_ll_hook_if_unused(main_needs_hook, false);
    }

    Ok(emoji_needs_hook)
}

/// Returns `true` ONLY when `WM_HOTKEY`'s `wparam` matches the currently active main slot.
/// Non-active (staged or obsolete) main slots are strictly ignored.
pub fn should_dispatch_main_wm_hotkey(active_main_slot: i32, incoming_id: i32) -> bool {
    active_main_slot != 0 && incoming_id == active_main_slot
}

#[derive(Debug, Clone)]
enum HotkeyCommand {
    StageMain {
        req_id: u64,
        spec: String,
        previous_spec: String,
    },
    CommitMain {
        req_id: u64,
    },
    AbortMain {
        req_id: u64,
        previous_spec: String,
    },
    ReloadEmoji {
        emoji_spec: String,
        replace_win_emoji: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
}

impl ParsedHotkey {
    pub fn parse(spec: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut win = false;
        let mut vk: Option<u32> = None;

        for raw in spec.split('+') {
            let token = raw.trim();
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                "win" | "meta" | "super" => win = true,
                "period" | "." => vk = Some(0xBE), // VK_OEM_PERIOD
                "semicolon" | ";" => vk = Some(0xBA), // VK_OEM_1
                "comma" | "," => vk = Some(0xBC),  // VK_OEM_COMMA
                "`" | "~" | "backquote" | "grave" | "tilde" => vk = Some(0xC0), // VK_OEM_3
                "space" => vk = Some(0x20),
                other => {
                    if other.len() == 1 {
                        let ch = other.chars().next().unwrap().to_ascii_uppercase();
                        if ch.is_ascii_alphanumeric() {
                            vk = Some(ch as u32);
                        }
                    } else if let Some(num) = other.strip_prefix('f')
                        && let Ok(n) = num.parse::<u32>()
                            && (1..=12).contains(&n) {
                                vk = Some(0x6F + n); // VK_F1 = 0x70
                            }
                }
            }
        }

        let vk = vk?;
        if !(ctrl || alt || win) {
            return None;
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            win,
            vk,
        })
    }

    fn to_register_mods(self) -> HOT_KEY_MODIFIERS {
        let mut m = MOD_NOREPEAT;
        if self.ctrl {
            m |= MOD_CONTROL;
        }
        if self.alt {
            m |= MOD_ALT;
        }
        if self.shift {
            m |= MOD_SHIFT;
        }
        if self.win {
            m |= MOD_WIN;
        }
        m
    }

    fn pack_u32(self) -> u32 {
        let mut bits = self.vk & 0xFFFF;
        if self.ctrl {
            bits |= 1 << 16;
        }
        if self.alt {
            bits |= 1 << 17;
        }
        if self.shift {
            bits |= 1 << 18;
        }
        if self.win {
            bits |= 1 << 19;
        }
        bits
    }

    fn unpack_u32(bits: u32) -> Option<Self> {
        let vk = bits & 0xFFFF;
        if vk == 0 {
            return None;
        }
        Some(Self {
            ctrl: (bits & (1 << 16)) != 0,
            alt: (bits & (1 << 17)) != 0,
            shift: (bits & (1 << 18)) != 0,
            win: (bits & (1 << 19)) != 0,
            vk,
        })
    }
}

static MSG_HWND: AtomicIsize = AtomicIsize::new(0);
static ACTIVE_MAIN_SLOT: AtomicI32 = AtomicI32::new(0);
static HOOK_MAIN_KEY: AtomicU32 = AtomicU32::new(0);
static HOOK_EMOJI_KEY: AtomicU32 = AtomicU32::new(0);
static HOOK_WIN_EMOJI: AtomicBool = AtomicBool::new(false);
static TRAY_LANG: AtomicUsize = AtomicUsize::new(0);
static TRAY_PAUSED: AtomicBool = AtomicBool::new(false);
static EVENT_TX: OnceLock<mpsc::Sender<ServiceEvent>> = OnceLock::new();
static INITIAL_KEYS: std::sync::Mutex<(String, String, bool)> =
    std::sync::Mutex::new((String::new(), String::new(), true));
static HOTKEY_COMMANDS: std::sync::Mutex<VecDeque<HotkeyCommand>> =
    std::sync::Mutex::new(VecDeque::new());
static PENDING_BALLOON: std::sync::Mutex<Option<(String, String, bool)>> =
    std::sync::Mutex::new(None);

static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static CAPTURE_EPOCH: AtomicU64 = AtomicU64::new(0);
static HISTORY_GEN: AtomicU64 = AtomicU64::new(0);
static PRIVACY_GEN: AtomicU64 = AtomicU64::new(0);
static HOOK_MAIN_HELD: AtomicBool = AtomicBool::new(false);
static HOOK_EMOJI_CUSTOM_HELD: AtomicBool = AtomicBool::new(false);
static HOOK_WIN_DOT_HELD: AtomicBool = AtomicBool::new(false);
static HOOK_WIN_SEMI_HELD: AtomicBool = AtomicBool::new(false);

pub fn service_hwnd() -> Option<HWND> {
    let raw = MSG_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        None
    } else {
        Some(HWND(raw as *mut c_void))
    }
}

pub fn is_recording_paused() -> bool {
    TRAY_PAUSED.load(Ordering::SeqCst)
}

pub fn current_capture_epoch() -> u64 {
    CAPTURE_EPOCH.load(Ordering::SeqCst)
}

pub fn current_history_gen() -> u64 {
    HISTORY_GEN.load(Ordering::SeqCst)
}

pub fn bump_history_gen() -> u64 {
    HISTORY_GEN.fetch_add(1, Ordering::SeqCst) + 1
}

pub fn current_privacy_gen() -> u64 {
    PRIVACY_GEN.load(Ordering::SeqCst)
}

pub fn bump_privacy_gen() -> u64 {
    PRIVACY_GEN.fetch_add(1, Ordering::SeqCst) + 1
}

static PAUSE_MUTATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Sets recording pause state explicitly (idempotent; avoids blind toggle races between
/// tray and UI — R4-05).
pub fn set_recording_paused(paused: bool) -> bool {
    let _guard = PAUSE_MUTATION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = TRAY_PAUSED.load(Ordering::SeqCst);
    if prev != paused {
        if !paused {
            // Snapshot clipboard sequence BEFORE unpausing so any queued WM_CLIPBOARDUPDATE
            // from before Resume is dropped (R3-07).
            let seq = crate::win32::clipboard::current_clipboard_seq();
            crate::win32::clipboard::mark_capture_boundary(seq);
        }
        TRAY_PAUSED.store(paused, Ordering::SeqCst);
        CAPTURE_EPOCH.fetch_add(1, Ordering::SeqCst);
    }
    paused
}

pub struct SingleInstanceGuard {
    handle: isize,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.handle as *mut c_void));
            }
            self.handle = 0;
        }
    }
}

/// Ensures only one SparkClip instance runs. If another is already running, wakes it and returns None.
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    unsafe {
        if std::env::var_os("SPARKCLIP_DATA_DIR").is_some_and(|v| !v.is_empty()) {
            let name = format!("Local\\SparkClip_Bench_{}", std::process::id());
            let wname = to_wide(&name);
            let handle = CreateMutexW(None, true, PCWSTR(wname.as_ptr())).ok()?;
            return Some(SingleInstanceGuard {
                handle: handle.0 as isize,
            });
        }
        let handle = CreateMutexW(None, true, w!("Local\\SparkClip_SingleInstance_V1")).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            if let Ok(existing) = FindWindowW(CLASS_NAME, PCWSTR::null())
                && !existing.0.is_null() {
                    let _ = PostMessageW(Some(existing), WM_APP_WAKE, WPARAM(0), LPARAM(0));
                }
            return None;
        }
        Some(SingleInstanceGuard {
            handle: handle.0 as isize,
        })
    }
}

fn try_acquire_single_instance_raw() -> Result<SingleInstanceGuard, bool> {
    unsafe {
        let handle = CreateMutexW(None, true, w!("Local\\SparkClip_SingleInstance_V1"))
            .map_err(|_| false)?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return Err(true);
        }
        Ok(SingleInstanceGuard {
            handle: handle.0 as isize,
        })
    }
}

pub fn request_existing_instance_quit() -> bool {
    unsafe {
        if let Ok(existing) = FindWindowW(CLASS_NAME, PCWSTR::null())
            && !existing.0.is_null() {
                let _ = PostMessageW(Some(existing), WM_APP_QUIT_APP, WPARAM(0), LPARAM(0));
                return true;
            }
    }
    false
}

pub fn acquire_single_instance_with_wait(max_wait: std::time::Duration) -> Option<SingleInstanceGuard> {
    let deadline = std::time::Instant::now() + max_wait;
    loop {
        match try_acquire_single_instance_raw() {
            Ok(guard) => return Some(guard),
            Err(true) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
}

pub struct ServiceHandle {
    hwnd: isize,
}

impl ServiceHandle {
    fn post_hotkey_cmd(&self, cmd: HotkeyCommand) {
        if let Ok(mut q) = HOTKEY_COMMANDS.lock() {
            q.push_back(cmd);
        }
        let hwnd = HWND(self.hwnd as *mut c_void);
        if !hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_HOTKEY_CMD, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn stage_main_hotkey(&self, req_id: u64, main_key: &str, previous_key: &str) {
        self.post_hotkey_cmd(HotkeyCommand::StageMain {
            req_id,
            spec: main_key.to_string(),
            previous_spec: previous_key.to_string(),
        });
    }

    pub fn commit_main_hotkey(&self, req_id: u64) {
        self.post_hotkey_cmd(HotkeyCommand::CommitMain { req_id });
    }

    pub fn abort_main_hotkey(&self, req_id: u64, previous_key: &str) {
        self.post_hotkey_cmd(HotkeyCommand::AbortMain {
            req_id,
            previous_spec: previous_key.to_string(),
        });
    }

    pub fn reload_emoji_hotkeys(&self, emoji_key: &str, replace_win_emoji: bool) {
        self.post_hotkey_cmd(HotkeyCommand::ReloadEmoji {
            emoji_spec: emoji_key.to_string(),
            replace_win_emoji,
        });
    }

    /// Updates ONLY the tray language and triggers a tooltip/menu refresh.
    /// Intentionally never mutates `TRAY_PAUSED` (R3-06).
    pub fn update_tray_language(&self, lang: Language) {
        TRAY_LANG.store(lang.index(), Ordering::SeqCst);
        self.refresh_tray();
    }

    pub fn refresh_tray(&self) {
        let hwnd = HWND(self.hwnd as *mut c_void);
        if !hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_UPDATE_TRAY, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Shows a non-intrusive Windows tray notification without stealing window focus
    /// (used when an async background operation such as PNG paste or Ctrl+V injection
    /// fails while the popup is hidden).
    pub fn show_tray_notice(&self, title: &str, message: &str, is_error: bool) {
        if let Ok(mut g) = PENDING_BALLOON.lock() {
            *g = Some((title.to_string(), message.to_string(), is_error));
        }
        let hwnd = HWND(self.hwnd as *mut c_void);
        if !hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_TRAY_BALLOON, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn shutdown(&self) {
        let hwnd = HWND(self.hwnd as *mut c_void);
        if !hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub fn start_background_service(
    main_hotkey: String,
    emoji_hotkey: String,
    replace_win_emoji: bool,
    lang: Language,
    on_event: impl Fn(ServiceEvent) + Send + 'static,
) -> ServiceHandle {
    TRAY_LANG.store(lang.index(), Ordering::SeqCst);
    if let Ok(mut g) = INITIAL_KEYS.lock() {
        *g = (main_hotkey, emoji_hotkey, replace_win_emoji);
    }

    let (tx, rx) = mpsc::channel::<ServiceEvent>();
    let _ = EVENT_TX.set(tx);

    // Event dispatcher thread so Win32 message loop never stalls on DB/UI callbacks
    std::thread::Builder::new()
        .name("sparkclip-events".into())
        .spawn(move || {
            while let Ok(ev) = rx.recv() {
                on_event(ev);
            }
        })
        .expect("spawn event thread");

    let (ready_tx, ready_rx) = mpsc::channel::<isize>();

    std::thread::Builder::new()
        .name("sparkclip-win32".into())
        .spawn(move || unsafe {
            run_win32_loop(ready_tx);
        })
        .expect("spawn win32 thread");

    let hwnd = ready_rx.recv().unwrap_or(0);
    ServiceHandle { hwnd }
}

unsafe fn run_win32_loop(ready_tx: mpsc::Sender<isize>) {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    RegisterClassW(&wc);

    let hwnd = CreateWindowExW(
        Default::default(),
        CLASS_NAME,
        w!("SparkClip"),
        Default::default(),
        0,
        0,
        0,
        0,
        None,
        None,
        Some(hinst.into()),
        None,
    )
    .unwrap_or_default();

    MSG_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    let _ = ready_tx.send(hwnd.0 as isize);

    if hwnd.0.is_null() {
        return;
    }

    WM_TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::SeqCst);
    let _ = AddClipboardFormatListener(hwnd);
    add_tray_icon(hwnd);

    let mut backend = Win32HotkeyBackend {
        hwnd,
        ll_hook: None,
    };
    let mut main_mgr = MainHotkeyManager::default();
    let (init_main, init_emoji, init_replace_win_emoji) = INITIAL_KEYS
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| (String::new(), String::new(), false));

    let mut emoji_needs_hook = match apply_emoji_hotkeys(
        &mut backend,
        &init_emoji,
        init_replace_win_emoji,
        false,
    ) {
        Ok(needs) => needs,
        Err(error) => {
            emit(ServiceEvent::EmojiHookFailed { error });
            false
        }
    };

    if let Err(error) = main_mgr.register_initial(&mut backend, &init_main, emoji_needs_hook) {
        emit(ServiceEvent::StartupHotkeyFailed {
            hotkey: init_main,
            error,
        });
    }

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        if msg.message == WM_APP_HOTKEY_CMD {
            let pending: Vec<HotkeyCommand> = HOTKEY_COMMANDS
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            for cmd in pending {
                match cmd {
                    HotkeyCommand::StageMain {
                        req_id,
                        spec,
                        previous_spec,
                    } => {
                        let result =
                            main_mgr.stage(&mut backend, req_id, &spec, emoji_needs_hook);
                        let restore_error = if result.is_err() {
                            main_mgr
                                .ensure_previous_active(
                                    &mut backend,
                                    req_id,
                                    &previous_spec,
                                    emoji_needs_hook,
                                )
                                .err()
                        } else {
                            None
                        };
                        emit(ServiceEvent::MainHotkeyStaged {
                            req_id,
                            hotkey: spec,
                            previous: previous_spec,
                            result,
                            restore_error,
                        });
                    }
                    HotkeyCommand::CommitMain { req_id } => {
                        main_mgr.commit(&mut backend, req_id, emoji_needs_hook);
                    }
                    HotkeyCommand::AbortMain {
                        req_id,
                        previous_spec,
                    } => {
                        let restore_result = main_mgr.abort_and_restore(
                            &mut backend,
                            req_id,
                            &previous_spec,
                            emoji_needs_hook,
                        );
                        emit(ServiceEvent::MainHotkeyAborted {
                            req_id,
                            previous: previous_spec,
                            restore_result,
                        });
                    }
                    HotkeyCommand::ReloadEmoji {
                        emoji_spec,
                        replace_win_emoji,
                    } => {
                        match apply_emoji_hotkeys(
                            &mut backend,
                            &emoji_spec,
                            replace_win_emoji,
                            main_mgr.main_needs_hook(),
                        ) {
                            Ok(needs) => emoji_needs_hook = needs,
                            Err(error) => {
                                emoji_needs_hook = false;
                                emit(ServiceEvent::EmojiHookFailed { error });
                            }
                        }
                    }
                }
            }
            continue;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    if let Some(h) = backend.ll_hook.take() {
        let _ = UnhookWindowsHookEx(h);
    }
    ACTIVE_MAIN_SLOT.store(0, Ordering::SeqCst);
    HOOK_MAIN_KEY.store(0, Ordering::SeqCst);
    HOOK_EMOJI_KEY.store(0, Ordering::SeqCst);
    HOOK_WIN_EMOJI.store(false, Ordering::SeqCst);
    let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID_MAIN_A);
    let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID_MAIN_B);
    let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID_EMOJI);
    let _ = RemoveClipboardFormatListener(hwnd);
    remove_tray_icon(hwnd);
}

struct Win32HotkeyBackend {
    hwnd: HWND,
    ll_hook: Option<HHOOK>,
}

impl HotkeyBackend for Win32HotkeyBackend {
    fn register_hotkey(&mut self, slot_id: i32, key: ParsedHotkey) -> Result<(), HotkeyError> {
        unsafe {
            RegisterHotKey(Some(self.hwnd), slot_id, key.to_register_mods(), key.vk).map_err(
                |err| HotkeyError::from_register_hotkey_code(extract_win32_code(&err)),
            )
        }
    }

    fn unregister_hotkey(&mut self, slot_id: i32) {
        unsafe {
            let _ = UnregisterHotKey(Some(self.hwnd), slot_id);
        }
    }

    fn ensure_ll_hook(&mut self) -> Result<(), HotkeyError> {
        if self.ll_hook.is_some() {
            return Ok(());
        }
        unsafe {
            match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) {
                Ok(h) if !h.is_invalid() => {
                    self.ll_hook = Some(h);
                    Ok(())
                }
                Ok(_) => Err(HotkeyError::from_hook_error_code(GetLastError().0)),
                Err(err) => Err(HotkeyError::from_hook_error_code(extract_win32_code(&err))),
            }
        }
    }

    fn release_ll_hook_if_unused(&mut self, main_needs_hook: bool, emoji_needs_hook: bool) {
        if !main_needs_hook
            && !emoji_needs_hook
            && let Some(h) = self.ll_hook.take()
        {
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
    }

    fn set_hook_main_key(&mut self, key: Option<ParsedHotkey>) {
        HOOK_MAIN_KEY.store(key.map_or(0, ParsedHotkey::pack_u32), Ordering::SeqCst);
        HOOK_MAIN_HELD.store(false, Ordering::SeqCst);
    }

    fn set_active_main_slot(&mut self, slot_id: i32) {
        ACTIVE_MAIN_SLOT.store(slot_id, Ordering::SeqCst);
    }

    fn set_hook_emoji_state(&mut self, emoji_key: Option<ParsedHotkey>, replace_win_emoji: bool) {
        HOOK_EMOJI_KEY.store(emoji_key.map_or(0, ParsedHotkey::pack_u32), Ordering::SeqCst);
        HOOK_WIN_EMOJI.store(replace_win_emoji, Ordering::SeqCst);
        HOOK_EMOJI_CUSTOM_HELD.store(false, Ordering::SeqCst);
        HOOK_WIN_DOT_HELD.store(false, Ordering::SeqCst);
        HOOK_WIN_SEMI_HELD.store(false, Ordering::SeqCst);
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        let msg = wparam.0 as u32;

        if msg == WM_KEYUP || msg == WM_SYSKEYUP {
            let main_bits = HOOK_MAIN_KEY.load(Ordering::Relaxed);
            if let Some(hk) = ParsedHotkey::unpack_u32(main_bits) && vk == hk.vk {
                HOOK_MAIN_HELD.store(false, Ordering::Relaxed);
            }
            let emoji_bits = HOOK_EMOJI_KEY.load(Ordering::Relaxed);
            if let Some(hk) = ParsedHotkey::unpack_u32(emoji_bits) && vk == hk.vk {
                HOOK_EMOJI_CUSTOM_HELD.store(false, Ordering::Relaxed);
            }
            if vk == 0xBE {
                HOOK_WIN_DOT_HELD.store(false, Ordering::Relaxed);
            } else if vk == 0xBA {
                HOOK_WIN_SEMI_HELD.store(false, Ordering::Relaxed);
            }
        } else if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let main_bits = HOOK_MAIN_KEY.load(Ordering::Relaxed);
            if let Some(hk) = ParsedHotkey::unpack_u32(main_bits)
                && vk == hk.vk
                && modifiers_match(hk)
            {
                if !HOOK_MAIN_HELD.swap(true, Ordering::Relaxed) {
                    suppress_win_start_menu();
                    let hwnd = HWND(MSG_HWND.load(Ordering::Relaxed) as *mut c_void);
                    let _ = PostMessageW(Some(hwnd), WM_APP_HOTKEY_MAIN, WPARAM(0), LPARAM(0));
                }
                return LRESULT(1);
            }

            let emoji_bits = HOOK_EMOJI_KEY.load(Ordering::Relaxed);
            if let Some(hk) = ParsedHotkey::unpack_u32(emoji_bits)
                && vk == hk.vk
                && modifiers_match(hk)
            {
                if !HOOK_EMOJI_CUSTOM_HELD.swap(true, Ordering::Relaxed) {
                    suppress_win_start_menu();
                    let hwnd = HWND(MSG_HWND.load(Ordering::Relaxed) as *mut c_void);
                    let _ = PostMessageW(Some(hwnd), WM_APP_HOTKEY_EMOJI, WPARAM(0), LPARAM(0));
                }
                return LRESULT(1);
            }

            if HOOK_WIN_EMOJI.load(Ordering::Relaxed)
                && is_win_emoji_vk(vk)
                && modifiers_match(ParsedHotkey {
                    ctrl: false,
                    alt: false,
                    shift: false,
                    win: true,
                    vk,
                })
            {
                let held = if vk == 0xBE {
                    &HOOK_WIN_DOT_HELD
                } else {
                    &HOOK_WIN_SEMI_HELD
                };
                if !held.swap(true, Ordering::Relaxed) {
                    suppress_win_start_menu();
                    let hwnd = HWND(MSG_HWND.load(Ordering::Relaxed) as *mut c_void);
                    let _ = PostMessageW(Some(hwnd), WM_APP_HOTKEY_EMOJI, WPARAM(0), LPARAM(0));
                }
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn is_win_emoji_vk(vk: u32) -> bool {
    // VK_OEM_PERIOD (Win+.) and VK_OEM_1 (Win+;) both open Windows 11 Emoji panel
    vk == 0xBE || vk == 0xBA
}

unsafe fn key_down(vk: VIRTUAL_KEY) -> bool {
    (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0
}

unsafe fn modifiers_match(hk: ParsedHotkey) -> bool {
    let win = key_down(VK_LWIN) || key_down(VK_RWIN);
    let ctrl = key_down(VK_CONTROL) || key_down(VK_LCONTROL) || key_down(VK_RCONTROL);
    let alt = key_down(VK_MENU) || key_down(VK_LMENU) || key_down(VK_RMENU);
    let shift = key_down(VK_SHIFT) || key_down(VK_LSHIFT) || key_down(VK_RSHIFT);
    win == hk.win && ctrl == hk.ctrl && alt == hk.alt && shift == hk.shift
}

unsafe fn suppress_win_start_menu() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_NONAME,
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_NONAME,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        },
    ];
    let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
}

fn tray_language() -> Language {
    Language::from_index(TRAY_LANG.load(Ordering::Relaxed))
}

fn write_tray_text(buf: &mut [u16], text: &str) {
    let mut used = 0;
    for ch in text.chars() {
        // Reserve the terminator and never truncate inside a surrogate pair.
        if ch == '\0' || used + ch.len_utf16() >= buf.len() {
            break;
        }
        used += ch.encode_utf16(&mut buf[used..]).len();
    }
    buf[used] = 0;
}

unsafe fn make_tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    // MAKEINTRESOURCEW(1): winresource embeds the app icon at ordinal 1 (must NOT use dangling::<u16>() which is 2!)
    let icon = LoadIconW(
        Some(hinst.into()),
        PCWSTR(std::ptr::without_provenance::<u16>(1)),
    )
    .or_else(|_| LoadIconW(None, IDI_APPLICATION))
    .unwrap_or_default();

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: icon,
        ..Default::default()
    };

    let paused = TRAY_PAUSED.load(Ordering::Relaxed);
    let text = tray_language().text();
    let tip = if paused {
        text.tray_tip_paused
    } else {
        text.tray_tip
    };
    write_tray_text(&mut nid.szTip, tip);
    nid
}

unsafe fn add_tray_icon(hwnd: HWND) {
    let nid = make_tray_data(hwnd);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn modify_tray_icon(hwnd: HWND) {
    let nid = make_tray_data(hwnd);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn show_tray_balloon(hwnd: HWND, title: &str, message: &str, is_error: bool) {
    let mut nid = make_tray_data(hwnd);
    nid.uFlags |= NIF_INFO;
    nid.dwInfoFlags = if is_error { NIIF_ERROR } else { NIIF_INFO };

    write_tray_text(&mut nid.szInfoTitle, title);
    write_tray_text(&mut nid.szInfo, message);

    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let text = tray_language().text();
    let paused = TRAY_PAUSED.load(Ordering::Relaxed);

    let open_lbl = to_wide(text.tray_open);
    let pause_lbl = to_wide(if paused {
        text.tray_resume
    } else {
        text.tray_pause
    });
    let clear_lbl = to_wide(text.tray_clear_unpinned);
    let settings_lbl = to_wide(text.tray_settings);
    let quit_lbl = to_wide(text.tray_quit);

    let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, PCWSTR(open_lbl.as_ptr()));
    let pause_cmd = if paused { MENU_RESUME } else { MENU_PAUSE };
    let _ = AppendMenuW(menu, MF_STRING, pause_cmd, PCWSTR(pause_lbl.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, MENU_CLEAR, PCWSTR(clear_lbl.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, MENU_SETTINGS, PCWSTR(settings_lbl.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(quit_lbl.as_ptr()));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        Some(0),
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
}

fn emit(ev: ServiceEvent) {
    if let Some(tx) = EVENT_TX.get() {
        let _ = tx.send(ev);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            if !TRAY_PAUSED.load(Ordering::SeqCst)
                && !crate::config::Config::is_safe_mode()
                && !crate::win32::clipboard::is_current_clipboard_blocked_by_boundary()
            {
                let epoch = CAPTURE_EPOCH.load(Ordering::SeqCst);
                let hgen = HISTORY_GEN.load(Ordering::SeqCst);
                let pgen = PRIVACY_GEN.load(Ordering::SeqCst);
                emit(ServiceEvent::ClipboardChanged(epoch, hgen, pgen));
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            let incoming = wparam.0 as i32;
            if should_dispatch_main_wm_hotkey(ACTIVE_MAIN_SLOT.load(Ordering::SeqCst), incoming) {
                emit(ServiceEvent::OpenClipboard);
            } else if incoming == HOTKEY_ID_EMOJI {
                emit(ServiceEvent::OpenEmoji);
            }
            LRESULT(0)
        }
        WM_APP_HOTKEY_MAIN | WM_APP_WAKE => {
            emit(ServiceEvent::OpenClipboard);
            LRESULT(0)
        }
        WM_APP_HOTKEY_EMOJI => {
            emit(ServiceEvent::OpenEmoji);
            LRESULT(0)
        }
        WM_APP_UPDATE_TRAY => {
            modify_tray_icon(hwnd);
            LRESULT(0)
        }
        WM_APP_TRAY_BALLOON => {
            if let Some((title, message, is_error)) =
                PENDING_BALLOON.lock().ok().and_then(|mut g| g.take())
            {
                show_tray_balloon(hwnd, &title, &message, is_error);
            }
            LRESULT(0)
        }
        WM_APP_SHUTDOWN => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_APP_QUIT_APP => {
            emit(ServiceEvent::Quit);
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP {
                emit(ServiceEvent::OpenClipboard);
            } else if ev == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                MENU_OPEN => emit(ServiceEvent::OpenClipboard),
                MENU_PAUSE => {
                    // Explicit Pause (idempotent): never resumes if already paused (R4-05).
                    let next = set_recording_paused(true);
                    modify_tray_icon(hwnd);
                    emit(ServiceEvent::PausedChanged(next));
                }
                MENU_RESUME => {
                    if crate::config::Config::is_safe_mode() {
                        // Do not silently unpause capture in corrupted-config Safe Mode,
                        // and NEVER toggle-hide an already-open popup: always surface the
                        // Safe Mode warning banner & toast (R4-01).
                        emit(ServiceEvent::ShowSafeModeWarning);
                    } else {
                        let next = set_recording_paused(false);
                        modify_tray_icon(hwnd);
                        emit(ServiceEvent::PausedChanged(next));
                    }
                }
                MENU_CLEAR => emit(ServiceEvent::ClearUnpinned),
                MENU_SETTINGS => emit(ServiceEvent::OpenSettings),
                MENU_QUIT => emit(ServiceEvent::Quit),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => {
            let tb = WM_TASKBAR_CREATED.load(Ordering::Relaxed);
            if tb != 0 && msg == tb {
                add_tray_icon(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hotkeys_cleanly() {
        let win_v = ParsedHotkey::parse("Win+V").unwrap();
        assert!(win_v.win && !win_v.alt && win_v.vk == 'V' as u32);

        let alt_dot = ParsedHotkey::parse("Alt+Period").unwrap();
        assert!(alt_dot.alt && alt_dot.vk == 0xBE);

        let win_semi = ParsedHotkey::parse("Win+;").unwrap();
        assert!(win_semi.win && win_semi.vk == 0xBA);
        assert!(is_win_emoji_vk(0xBE));
        assert!(is_win_emoji_vk(0xBA));
        assert!(!is_win_emoji_vk('V' as u32));

        let cs_v = ParsedHotkey::parse("Ctrl+Shift+V").unwrap();
        assert!(cs_v.ctrl && cs_v.shift && cs_v.vk == 'V' as u32);

        let ctrl_grave = ParsedHotkey::parse("Ctrl+`").unwrap();
        assert!(
            ctrl_grave.ctrl
                && !ctrl_grave.alt
                && !ctrl_grave.shift
                && !ctrl_grave.win
                && ctrl_grave.vk == 0xC0
        );
        for alias in ["Ctrl+~", "Ctrl+Backquote", "Ctrl+Grave", "Ctrl+Tilde"] {
            assert_eq!(ParsedHotkey::parse(alias), Some(ctrl_grave));
        }

        assert!(ParsedHotkey::parse("V").is_none());
        assert!(ParsedHotkey::parse("`").is_none());
    }

    #[test]
    fn tray_icon_ordinal_is_strictly_one() {
        assert_eq!(std::ptr::without_provenance::<u16>(1) as usize, 1);
    }

    #[test]
    fn tray_text_reserves_a_nul_and_preserves_whole_utf16_characters() {
        let mut buf = [1; 4];
        write_tray_text(&mut buf, "abcd");
        assert_eq!(String::from_utf16(&buf).unwrap(), "abc\0");
        write_tray_text(&mut buf, "a\u{20000}b");
        assert_eq!(String::from_utf16(&buf).unwrap(), "a\u{20000}\0");
        write_tray_text(&mut buf, "ab\u{20000}");
        assert_eq!(String::from_utf16(&buf[..3]).unwrap(), "ab\0");
    }

    #[test]
    fn explicit_pause_is_idempotent_and_privacy_gen_advances() {
        set_recording_paused(false);
        let e0 = current_capture_epoch();
        set_recording_paused(true);
        let e1 = current_capture_epoch();
        assert!(e1 > e0);
        assert!(is_recording_paused());

        // Calling Pause again when already paused (e.g. tray paused while UI showed "Pause")
        // MUST stay paused and NOT accidentally toggle back to unpaused (R4-05).
        assert!(set_recording_paused(true));
        assert!(is_recording_paused());
        assert_eq!(current_capture_epoch(), e1);

        // Updating tray language must NEVER clobber TRAY_PAUSED (R3-06)
        let dummy_handle = ServiceHandle { hwnd: 0 };
        let original = tray_language();
        for lang in Language::all() {
            dummy_handle.update_tray_language(lang);
            assert_eq!(tray_language(), lang);
            assert!(is_recording_paused());
        }
        dummy_handle.update_tray_language(original);

        // Privacy generation monotonically advances
        let p0 = current_privacy_gen();
        let p1 = bump_privacy_gen();
        assert!(p1 > p0);
        assert_eq!(current_privacy_gen(), p1);

        set_recording_paused(false);
        let e2 = current_capture_epoch();
        assert!(e2 > e1);
        assert!(!is_recording_paused());
    }

    #[derive(Default)]
    struct MockHotkeyBackend {
        registered_slots: std::collections::HashMap<i32, ParsedHotkey>,
        register_calls: Vec<(i32, ParsedHotkey)>,
        unregister_calls: Vec<i32>,
        fail_register_key: Option<(ParsedHotkey, HotkeyError)>,
        fail_hook: Option<HotkeyError>,
        hook_installed: bool,
        hook_install_attempts: usize,
        hook_main_key: Option<ParsedHotkey>,
        active_main_slot: i32,
        hook_emoji_key: Option<ParsedHotkey>,
        replace_win_emoji: bool,
    }

    impl HotkeyBackend for MockHotkeyBackend {
        fn register_hotkey(&mut self, slot_id: i32, key: ParsedHotkey) -> Result<(), HotkeyError> {
            self.register_calls.push((slot_id, key));
            if let Some((fail_key, ref err)) = self.fail_register_key
                && fail_key == key
            {
                return Err(err.clone());
            }
            self.registered_slots.insert(slot_id, key);
            Ok(())
        }

        fn unregister_hotkey(&mut self, slot_id: i32) {
            self.unregister_calls.push(slot_id);
            self.registered_slots.remove(&slot_id);
        }

        fn ensure_ll_hook(&mut self) -> Result<(), HotkeyError> {
            if self.hook_installed {
                return Ok(());
            }
            self.hook_install_attempts += 1;
            if let Some(ref err) = self.fail_hook {
                return Err(err.clone());
            }
            self.hook_installed = true;
            Ok(())
        }

        fn release_ll_hook_if_unused(&mut self, main_needs_hook: bool, emoji_needs_hook: bool) {
            if !main_needs_hook && !emoji_needs_hook {
                self.hook_installed = false;
            }
        }

        fn set_hook_main_key(&mut self, key: Option<ParsedHotkey>) {
            self.hook_main_key = key;
        }

        fn set_active_main_slot(&mut self, slot_id: i32) {
            self.active_main_slot = slot_id;
        }

        fn set_hook_emoji_state(&mut self, emoji_key: Option<ParsedHotkey>, replace_win_emoji: bool) {
            self.hook_emoji_key = emoji_key;
            self.replace_win_emoji = replace_win_emoji;
        }
    }

    #[test]
    fn staged_slot_is_ignored_by_wm_hotkey_until_commit_and_old_slot_is_ignored_after() {
        let mut backend = MockHotkeyBackend::default();
        let mut mgr = MainHotkeyManager::default();

        // Start on Alt+V -> active on slot A
        mgr.register_initial(&mut backend, "Alt+V", false).unwrap();
        assert_eq!(mgr.active_slot_id(), HOTKEY_ID_MAIN_A);
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);
        assert!(should_dispatch_main_wm_hotkey(backend.active_main_slot, HOTKEY_ID_MAIN_A));
        assert!(!should_dispatch_main_wm_hotkey(backend.active_main_slot, HOTKEY_ID_MAIN_B));

        // Stage Ctrl+Shift+V -> registered on slot B, while slot A remains the ONLY active slot
        mgr.stage(&mut backend, 1, "Ctrl+Shift+V", false).unwrap();
        assert!(backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_A));
        assert!(backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_B));
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);
        assert!(should_dispatch_main_wm_hotkey(backend.active_main_slot, HOTKEY_ID_MAIN_A));
        assert!(
            !should_dispatch_main_wm_hotkey(backend.active_main_slot, HOTKEY_ID_MAIN_B),
            "WM_HOTKEY from staged non-active slot B MUST be ignored"
        );

        // Commit req 1 -> slot B becomes active, slot A is unregistered and ignored
        assert!(mgr.commit(&mut backend, 1, false));
        assert_eq!(mgr.active_slot_id(), HOTKEY_ID_MAIN_B);
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_B);
        assert!(!backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_A));
        assert!(backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_B));
        assert!(!should_dispatch_main_wm_hotkey(backend.active_main_slot, HOTKEY_ID_MAIN_A));
        assert!(should_dispatch_main_wm_hotkey(backend.active_main_slot, HOTKEY_ID_MAIN_B));
        assert!(!should_dispatch_main_wm_hotkey(0, HOTKEY_ID_MAIN_A));
    }

    #[test]
    fn register_or_hook_failure_preserves_previous_active_shortcut_and_classifies_errors() {
        let mut backend = MockHotkeyBackend::default();
        let mut mgr = MainHotkeyManager::default();

        mgr.register_initial(&mut backend, "Alt+V", false).unwrap();
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);

        // 1. RegisterHotKey conflict (ERROR_HOTKEY_ALREADY_REGISTERED = 1409)
        let cs_v = ParsedHotkey::parse("Ctrl+Shift+V").unwrap();
        backend.fail_register_key = Some((cs_v, HotkeyError::from_register_hotkey_code(1409)));
        let err = mgr.stage(&mut backend, 2, "Ctrl+Shift+V", false).unwrap_err();
        assert_eq!(err.kind, HotkeyErrorKind::AlreadyRegistered);
        assert_eq!(err.win32_code, Some(1409));
        assert_eq!(mgr.active_spec(), Some("Alt+V"));
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);
        assert!(backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_A));

        // 2. RegisterHotKey access denied (ERROR_ACCESS_DENIED = 5)
        let ctrl_grave = ParsedHotkey::parse("Ctrl+`").unwrap();
        backend.fail_register_key = Some((ctrl_grave, HotkeyError::from_register_hotkey_code(5)));
        let err = mgr.stage(&mut backend, 3, "Ctrl+`", false).unwrap_err();
        assert_eq!(err.kind, HotkeyErrorKind::AccessDenied);
        assert_eq!(err.win32_code, Some(5));
        assert_eq!(mgr.active_spec(), Some("Alt+V"));

        // 3. SetWindowsHookExW failure when switching to Win+V
        backend.fail_hook = Some(HotkeyError::from_hook_error_code(1428));
        let err = mgr.stage(&mut backend, 4, "Win+V", false).unwrap_err();
        assert_eq!(err.kind, HotkeyErrorKind::HookInstallFailed);
        assert_eq!(err.win32_code, Some(1428));
        assert!(!backend.hook_installed);
        assert_eq!(mgr.active_spec(), Some("Alt+V"));
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);
    }

    #[test]
    fn abort_after_config_save_failure_unregisters_staged_and_reports_honest_restore_failure() {
        let mut backend = MockHotkeyBackend::default();
        let mut mgr = MainHotkeyManager::default();

        // Normal case: active Alt+V, stage Ctrl+Shift+V, then config.toml save fails -> abort
        mgr.register_initial(&mut backend, "Alt+V", false).unwrap();
        mgr.stage(&mut backend, 10, "Ctrl+Shift+V", false).unwrap();
        assert!(backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_B));

        let restore_res = mgr.abort_and_restore(&mut backend, 10, "Alt+V", false);
        assert!(restore_res.is_ok());
        assert!(!backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_B));
        assert!(backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_A));
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);
        assert_eq!(mgr.active_spec(), Some("Alt+V"));

        // Edge case: previous shortcut was NOT active (e.g. failed at startup) and restore ALSO fails
        let mut backend2 = MockHotkeyBackend::default();
        let mut mgr2 = MainHotkeyManager::default();
        let alt_v = ParsedHotkey::parse("Alt+V").unwrap();
        backend2.fail_register_key = Some((alt_v, HotkeyError::from_register_hotkey_code(1409)));
        assert!(mgr2.register_initial(&mut backend2, "Alt+V", false).is_err());

        mgr2.stage(&mut backend2, 11, "Ctrl+Shift+V", false).unwrap();
        let restore_err = mgr2
            .abort_and_restore(&mut backend2, 11, "Alt+V", false)
            .unwrap_err();
        assert_eq!(restore_err.kind, HotkeyErrorKind::AlreadyRegistered);
        assert!(backend2.registered_slots.is_empty());
        assert_eq!(backend2.active_main_slot, 0);
    }

    #[test]
    fn rapid_switching_cleans_up_superseded_staged_slots_and_ignores_stale_commits() {
        let mut backend = MockHotkeyBackend::default();
        let mut mgr = MainHotkeyManager::default();

        mgr.register_initial(&mut backend, "Win+V", false).unwrap();
        assert!(backend.hook_installed);
        assert!(backend.hook_main_key.is_some());

        // Rapid stage 1 (Alt+V) then stage 2 (Ctrl+Shift+V) before commit
        mgr.stage(&mut backend, 1, "Alt+V", false).unwrap();
        assert!(backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_A));
        mgr.stage(&mut backend, 2, "Ctrl+Shift+V", false).unwrap();
        assert_eq!(
            backend.registered_slots.get(&HOTKEY_ID_MAIN_A),
            ParsedHotkey::parse("Ctrl+Shift+V").as_ref()
        );
        // Stale commit for req 1 must be ignored
        assert!(!mgr.commit(&mut backend, 1, false));
        assert_eq!(mgr.active_spec(), Some("Win+V"));
        // Valid commit for req 2 succeeds and releases unused hook
        assert!(mgr.commit(&mut backend, 2, false));
        assert_eq!(mgr.active_spec(), Some("Ctrl+Shift+V"));
        assert!(!backend.hook_installed);
        assert!(backend.hook_main_key.is_none());
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);
    }

    #[test]
    fn emoji_hotkey_reload_does_not_touch_main_hotkey_and_checks_hook_errors() {
        let mut backend = MockHotkeyBackend::default();
        let mut mgr = MainHotkeyManager::default();

        // Main is Alt+V (slot A), emoji initially off
        mgr.register_initial(&mut backend, "Alt+V", false).unwrap();
        let main_regs_before = backend
            .register_calls
            .iter()
            .filter(|(id, _)| *id == HOTKEY_ID_MAIN_A || *id == HOTKEY_ID_MAIN_B)
            .count();
        let main_unregs_before = backend
            .unregister_calls
            .iter()
            .filter(|id| **id == HOTKEY_ID_MAIN_A || **id == HOTKEY_ID_MAIN_B)
            .count();

        // Enable replace_win_emoji (Win+. & Win+;)
        let needs_hook =
            apply_emoji_hotkeys(&mut backend, "Alt+Period", true, mgr.main_needs_hook()).unwrap();
        assert!(needs_hook);
        assert!(backend.hook_installed);
        assert!(backend.replace_win_emoji);

        // Disable replace_win_emoji -> releases hook because main is Alt+V
        let needs_hook =
            apply_emoji_hotkeys(&mut backend, "Alt+Period", false, mgr.main_needs_hook()).unwrap();
        assert!(!needs_hook);
        assert!(!backend.hook_installed);
        assert!(!backend.replace_win_emoji);

        // Main hotkey MUST NOT have been unregistered or re-registered!
        let main_regs_after = backend
            .register_calls
            .iter()
            .filter(|(id, _)| *id == HOTKEY_ID_MAIN_A || *id == HOTKEY_ID_MAIN_B)
            .count();
        let main_unregs_after = backend
            .unregister_calls
            .iter()
            .filter(|id| **id == HOTKEY_ID_MAIN_A || **id == HOTKEY_ID_MAIN_B)
            .count();
        assert_eq!(main_regs_before, main_regs_after);
        assert_eq!(main_unregs_before, main_unregs_after);
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);

        // If SetWindowsHookExW fails when enabling Win+. & Win+;, report error cleanly
        backend.fail_hook = Some(HotkeyError::from_hook_error_code(5));
        let err =
            apply_emoji_hotkeys(&mut backend, "Alt+Period", true, mgr.main_needs_hook()).unwrap_err();
        assert_eq!(err.kind, HotkeyErrorKind::AccessDenied);
        assert!(!backend.replace_win_emoji);
        assert!(!backend.hook_installed);
    }
}
