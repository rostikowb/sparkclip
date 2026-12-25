use crate::config::PauseState;
use crate::i18n::{self, Language};
use crate::win32::system::to_wide;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS,
    ERROR_HOTKEY_ALREADY_REGISTERED, FILETIME, HANDLE, HWND, LPARAM, LRESULT, POINT, SYSTEMTIME,
    WPARAM,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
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
    DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, KillTimer, LoadIconW,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    SetTimer, SetWindowsHookExW, TrackPopupMenu, TranslateMessage, UnhookWindowsHookEx, HHOOK,
    IDI_APPLICATION, KBDLLHOOKSTRUCT, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WH_KEYBOARD_LL,
    WM_APP, WM_CLIPBOARDUPDATE, WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONUP, WM_POWERBROADCAST, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMECHANGE,
    WM_TIMER, WNDCLASSW,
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
const WM_APP_SYNC_PAUSE_TIMER: u32 = WM_APP + 10;

pub const HOTKEY_ID_MAIN_A: i32 = 1;
pub const HOTKEY_ID_EMOJI: i32 = 2;
pub const HOTKEY_ID_MAIN_B: i32 = 3;

const MENU_OPEN: usize = 1001;
const MENU_CLEAR: usize = 1003;
const MENU_SETTINGS: usize = 1004;
const MENU_QUIT: usize = 1005;
const MENU_RESUME: usize = 1006;
const MENU_PAUSE_5M: usize = 1010;
const MENU_PAUSE_15M: usize = 1011;
const MENU_PAUSE_30M: usize = 1012;
const MENU_PAUSE_1H: usize = 1013;
const MENU_PAUSE_INDEF: usize = 1014;
const MENU_PAUSE_STATUS: usize = 1015;

pub const PAUSE_DURATION_5M: i64 = 5 * 60;
pub const PAUSE_DURATION_15M: i64 = 15 * 60;
pub const PAUSE_DURATION_30M: i64 = 30 * 60;
pub const PAUSE_DURATION_1H: i64 = 60 * 60;

const PAUSE_TIMER_ID_BASE: usize = 0x5000;
const PAUSE_TIMER_ID_SPAN: usize = 0x4000;
const MAX_WIN32_TIMER_MS: u32 = 0x7FFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseChangeSource {
    Tray,
    TimerAutoResume,
    ClockSync,
    TimerArmFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseSnapshot {
    pub state: PauseState,
    pub seq: u64,
    pub active_timer_id: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseTransitionEffect {
    pub state: PauseState,
    pub seq: u64,
    pub kill_timer_id: Option<usize>,
    pub arm_timer: Option<(usize, u32)>,
    pub transitioned_to_recording: bool,
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerFireOutcome {
    Ignored,
    Rearm {
        kill_timer_id: Option<usize>,
        new_timer_id: usize,
        delay_ms: u32,
    },
    AutoResumed {
        effect: PauseTransitionEffect,
    },
}

/// Pure, unified pause state machine governing all transitions (startup, UI, tray,
/// `WM_TIMER`, Sleep/Hibernate wake, and clock changes).
#[derive(Debug, Default)]
pub struct PauseStateMachine {
    state: PauseState,
    seq: u64,
    timer_gen: usize,
    active_timer_id: usize,
}

impl PauseStateMachine {
    pub fn snapshot(&self) -> PauseSnapshot {
        PauseSnapshot {
            state: self.state,
            seq: self.seq,
            active_timer_id: self.active_timer_id,
        }
    }

    fn next_timer_id(&mut self) -> usize {
        self.timer_gen = self.timer_gen.wrapping_add(1);
        PAUSE_TIMER_ID_BASE + (self.timer_gen % PAUSE_TIMER_ID_SPAN)
    }

    pub fn compute_delay_ms(until_secs: i64, now_secs: i64) -> Option<u32> {
        let remaining_secs = until_secs.checked_sub(now_secs)?;
        if remaining_secs <= 0 {
            return None;
        }
        let ms = (remaining_secs as u128).saturating_mul(1000);
        Some(ms.min(MAX_WIN32_TIMER_MS as u128).max(1000) as u32)
    }

    pub fn apply_transition(
        &mut self,
        target: PauseState,
        now_secs: i64,
    ) -> PauseTransitionEffect {
        let effective_target = match target {
            PauseState::Until(until) if until <= now_secs => PauseState::Recording,
            other => other,
        };

        let prev = self.state;
        let was_paused = prev.is_paused();
        let now_paused = effective_target.is_paused();
        let changed = prev != effective_target;

        let kill_timer_id = if self.active_timer_id != 0
            && (changed || matches!(effective_target, PauseState::Until(_)))
        {
            let old = self.active_timer_id;
            self.active_timer_id = 0;
            Some(old)
        } else {
            None
        };

        let arm_timer = match effective_target {
            PauseState::Until(until) => {
                if let Some(delay_ms) = Self::compute_delay_ms(until, now_secs) {
                    let id = self.next_timer_id();
                    self.active_timer_id = id;
                    Some((id, delay_ms))
                } else {
                    None
                }
            }
            PauseState::Recording | PauseState::Indefinite => None,
        };

        self.state = effective_target;
        if changed || kill_timer_id.is_some() || arm_timer.is_some() {
            self.seq = self.seq.wrapping_add(1);
        }

        PauseTransitionEffect {
            state: effective_target,
            seq: self.seq,
            kill_timer_id,
            arm_timer,
            transitioned_to_recording: was_paused && !now_paused,
            changed,
        }
    }

    /// Validates ALL FOUR invariants before auto-resume on `WM_TIMER`:
    /// (a) timed pause is still active,
    /// (b) `event_id` matches the currently armed timer,
    /// (c) wall-clock `pause_until` has been reached,
    /// (d) Safe Mode is not active.
    pub fn handle_timer_fired(
        &mut self,
        event_id: usize,
        now_secs: i64,
        safe_mode: bool,
    ) -> TimerFireOutcome {
        let PauseState::Until(until) = self.state else {
            return TimerFireOutcome::Ignored;
        };
        if self.active_timer_id == 0 || event_id != self.active_timer_id {
            return TimerFireOutcome::Ignored;
        }
        if safe_mode {
            self.active_timer_id = 0;
            return TimerFireOutcome::Ignored;
        }
        if let Some(delay_ms) = Self::compute_delay_ms(until, now_secs) {
            let old = self.active_timer_id;
            let new_id = self.next_timer_id();
            self.active_timer_id = new_id;
            return TimerFireOutcome::Rearm {
                kill_timer_id: Some(old),
                new_timer_id: new_id,
                delay_ms,
            };
        }
        let effect = self.apply_transition(PauseState::Recording, now_secs);
        TimerFireOutcome::AutoResumed { effect }
    }

    /// Reconciles timed pause after Sleep/Hibernate (`WM_POWERBROADCAST`) or wall-clock change (`WM_TIMECHANGE`).
    pub fn reconcile_wall_clock(&mut self, now_secs: i64, safe_mode: bool) -> TimerFireOutcome {
        let PauseState::Until(until) = self.state else {
            return TimerFireOutcome::Ignored;
        };
        if let Some(delay_ms) = Self::compute_delay_ms(until, now_secs) {
            let kill_timer_id = if self.active_timer_id != 0 {
                Some(self.active_timer_id)
            } else {
                None
            };
            let new_id = self.next_timer_id();
            self.active_timer_id = new_id;
            TimerFireOutcome::Rearm {
                kill_timer_id,
                new_timer_id: new_id,
                delay_ms,
            }
        } else if safe_mode {
            self.active_timer_id = 0;
            TimerFireOutcome::Ignored
        } else {
            let effect = self.apply_transition(PauseState::Recording, now_secs);
            TimerFireOutcome::AutoResumed { effect }
        }
    }

    /// Fallback transition when Win32 `SetTimer` fails to arm an active timed-pause timer:
    /// if `self.state` is still `PauseState::Until(_)` and `self.active_timer_id == failed_timer_id`,
    /// unambiguously degrades to `PauseState::Indefinite` (clearing `active_timer_id` and bumping `seq`)
    /// so neither tray UI, RAM state, wake/clock reconciliation, nor `config.toml` can stay in a
    /// broken half-armed `Until` state that might unexpectedly auto-resume later.
    pub fn handle_timer_arm_failed(
        &mut self,
        failed_timer_id: usize,
        now_secs: i64,
    ) -> Option<PauseTransitionEffect> {
        if !matches!(self.state, PauseState::Until(_))
            || self.active_timer_id == 0
            || self.active_timer_id != failed_timer_id
        {
            return None;
        }
        Some(self.apply_transition(PauseState::Indefinite, now_secs))
    }

    /// Reconciles pause state immediately upon exiting Safe Mode:
    /// - If an independent timed pause expired while Safe Mode was active, transitions to `Recording`.
    /// - If an independent timed pause is still in the future but had its timer cleared during Safe Mode,
    ///   re-arms a fresh timer so it is never stuck paused forever.
    /// - Leaves `Recording` and `Indefinite` intact.
    pub fn reconcile_after_safe_mode_exit(&mut self, now_secs: i64) -> PauseTransitionEffect {
        match self.state {
            PauseState::Until(until) => {
                if until <= now_secs {
                    self.apply_transition(PauseState::Recording, now_secs)
                } else if self.active_timer_id == 0 {
                    self.apply_transition(PauseState::Until(until), now_secs)
                } else {
                    PauseTransitionEffect {
                        state: self.state,
                        seq: self.seq,
                        kill_timer_id: None,
                        arm_timer: None,
                        transitioned_to_recording: false,
                        changed: false,
                    }
                }
            }
            PauseState::Recording | PauseState::Indefinite => PauseTransitionEffect {
                state: self.state,
                seq: self.seq,
                kill_timer_id: None,
                arm_timer: None,
                transitioned_to_recording: false,
                changed: false,
            },
        }
    }
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Formats a UTC Unix timestamp as local wall-clock `HH:MM` (e.g. `14:35`) using Win32
/// timezone conversion (`SystemTimeToTzSpecificLocalTime`, DST-aware, zero external crates).
pub fn format_local_hhmm(unix_secs: i64) -> String {
    const WINDOWS_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;
    const TICKS_PER_SEC: u64 = 10_000_000;
    let Some(win_secs) = unix_secs
        .checked_add(WINDOWS_EPOCH_OFFSET_SECS)
        .and_then(|s| u64::try_from(s).ok())
    else {
        return String::new();
    };
    let ticks = win_secs.saturating_mul(TICKS_PER_SEC);
    let ft = FILETIME {
        dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc_st = SYSTEMTIME::default();
    let mut local_st = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc_st).is_err() {
            return String::new();
        }
        if SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut local_st).is_err() {
            return format!("{:02}:{:02}", utc_st.wHour, utc_st.wMinute);
        }
    }
    format!("{:02}:{:02}", local_st.wHour, local_st.wMinute)
}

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
    PauseStateChanged {
        state: PauseState,
        seq: u64,
        source: PauseChangeSource,
    },
    ClearUnpinned,
    OpenSettings,
    MainHotkeyStaged {
        req_id: u64,
        hotkey: String,
        previous: String,
        result: Result<(), HotkeyError>,
        restore_error: Option<HotkeyError>,
    },
    MainHotkeyCommitted {
        req_id: u64,
        hotkey: String,
        committed: bool,
        active_hotkey: Option<String>,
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
    EmojiHotkeysApplied {
        req_id: u64,
        replace_win_emoji: bool,
        result: Result<(), HotkeyError>,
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

    /// Aborts a staged transaction matching `req_id` (e.g. after `config.toml` write failure)
    /// and verifies that `previous_spec` is active.
    /// Strictly ignores mismatched/stale `req_id` aborts (returning `None`) so a late `AbortMain`
    /// after a timeout can NEVER tear down a newer staged registration or revert a committed hotkey.
    pub fn abort_and_restore(
        &mut self,
        backend: &mut impl HotkeyBackend,
        req_id: u64,
        previous_spec: &str,
        emoji_needs_hook: bool,
    ) -> Option<Result<(), HotkeyError>> {
        if self.staged.as_ref().map(|s| s.req_id) != Some(req_id) {
            return None;
        }
        self.clear_staged(backend, emoji_needs_hook);
        Some(self.ensure_previous_active(backend, req_id, previous_spec, emoji_needs_hook))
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
        hotkey: String,
    },
    AbortMain {
        req_id: u64,
        previous_spec: String,
    },
    ReloadEmoji {
        req_id: u64,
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

static PAUSE_MACHINE: std::sync::Mutex<PauseStateMachine> =
    std::sync::Mutex::new(PauseStateMachine {
        state: PauseState::Recording,
        seq: 0,
        timer_gen: 0,
        active_timer_id: 0,
    });
static WIN32_ARMED_TIMER_ID: AtomicUsize = AtomicUsize::new(0);

fn apply_effect_to_atomics(effect: &PauseTransitionEffect) {
    if effect.transitioned_to_recording {
        // Snapshot clipboard sequence BEFORE unpausing so any queued WM_CLIPBOARDUPDATE
        // from before Resume is dropped (R3-07).
        let seq = crate::win32::clipboard::current_clipboard_seq();
        crate::win32::clipboard::mark_capture_boundary(seq);
    }
    TRAY_PAUSED.store(effect.state.is_paused(), Ordering::SeqCst);
    if effect.changed {
        CAPTURE_EPOCH.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn current_pause_snapshot() -> PauseSnapshot {
    PAUSE_MACHINE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot()
}

pub fn current_pause_state() -> PauseState {
    current_pause_snapshot().state
}

/// Unified entry point for all pause transitions (Startup, UI, Tray).
/// Atomically updates the pause state machine, clipboard sequence boundary, `TRAY_PAUSED`,
/// and `CAPTURE_EPOCH`.
pub fn set_pause_state(target: PauseState) -> PauseTransitionEffect {
    let mut machine = PAUSE_MACHINE.lock().unwrap_or_else(|e| e.into_inner());
    let effect = machine.apply_transition(target, now_unix_secs());
    apply_effect_to_atomics(&effect);
    effect
}

/// Marks the current clipboard sequence as a capture boundary, advances `CAPTURE_EPOCH`,
/// and reconciles any independent timed pause whose expiry passed or whose timer was cleared
/// while Safe Mode was active.
pub fn reconcile_pause_after_safe_mode_exit() -> PauseTransitionEffect {
    let mut machine = PAUSE_MACHINE.lock().unwrap_or_else(|e| e.into_inner());
    let seq = crate::win32::clipboard::current_clipboard_seq();
    crate::win32::clipboard::mark_capture_boundary(seq);
    CAPTURE_EPOCH.fetch_add(1, Ordering::SeqCst);
    let effect = machine.reconcile_after_safe_mode_exit(now_unix_secs());
    apply_effect_to_atomics(&effect);
    effect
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
    #[cfg(test)]
    pub fn noop() -> Self {
        Self { hwnd: 0 }
    }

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

    pub fn commit_main_hotkey(&self, req_id: u64, hotkey: &str) {
        self.post_hotkey_cmd(HotkeyCommand::CommitMain {
            req_id,
            hotkey: hotkey.to_string(),
        });
    }

    pub fn abort_main_hotkey(&self, req_id: u64, previous_key: &str) {
        self.post_hotkey_cmd(HotkeyCommand::AbortMain {
            req_id,
            previous_spec: previous_key.to_string(),
        });
    }

    pub fn reload_emoji_hotkeys(&self, req_id: u64, emoji_key: &str, replace_win_emoji: bool) {
        self.post_hotkey_cmd(HotkeyCommand::ReloadEmoji {
            req_id,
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

    pub fn sync_pause_timer(&self) {
        let hwnd = HWND(self.hwnd as *mut c_void);
        if !hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_SYNC_PAUSE_TIMER, WPARAM(0), LPARAM(0));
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
    sync_win32_pause_timer(hwnd);

    let mut backend = Win32HotkeyBackend {
        hwnd,
        ll_hook: None,
    };
    let mut main_mgr = MainHotkeyManager::default();
    let (init_main, init_emoji, init_replace_win_emoji) = INITIAL_KEYS
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| (String::new(), String::new(), false));

    let emoji_needs_hook = match apply_emoji_hotkeys(
        &mut backend,
        &init_emoji,
        init_replace_win_emoji,
        false,
    ) {
        Ok(needs) => needs,
        Err(error) => {
            emit(ServiceEvent::EmojiHotkeysApplied {
                req_id: 0,
                replace_win_emoji: init_replace_win_emoji,
                result: Err(error),
            });
            false
        }
    };

    if let Err(error) = main_mgr.register_initial(&mut backend, &init_main, emoji_needs_hook) {
        emit(ServiceEvent::StartupHotkeyFailed {
            hotkey: init_main,
            error,
        });
    }

    WIN32_HOTKEY_STATE.with(|slot| {
        *slot.borrow_mut() = Some(Win32HotkeyState {
            backend,
            main_mgr,
            emoji_needs_hook,
        });
    });
    // Drain any commands posted between window creation and hotkey initialization.
    process_pending_hotkey_commands();

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    let armed = WIN32_ARMED_TIMER_ID.swap(0, Ordering::SeqCst);
    if armed != 0 {
        let _ = KillTimer(Some(hwnd), armed);
    }
    WIN32_HOTKEY_STATE.with(|slot| {
        if let Some(mut st) = slot.borrow_mut().take()
            && let Some(h) = st.backend.ll_hook.take()
        {
            let _ = UnhookWindowsHookEx(h);
        }
    });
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

struct Win32HotkeyState {
    backend: Win32HotkeyBackend,
    main_mgr: MainHotkeyManager,
    emoji_needs_hook: bool,
}

thread_local! {
    static WIN32_HOTKEY_STATE: RefCell<Option<Win32HotkeyState>> = const { RefCell::new(None) };
}

/// Processes queued `HotkeyCommand`s inside `wnd_proc` (including while Win32's modal
/// `TrackPopupMenu` loop is open) so tray context menu sessions never drop or stall hotkey switches.
fn process_pending_hotkey_commands() {
    WIN32_HOTKEY_STATE.with(|slot| {
        let Ok(mut guard) = slot.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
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
                        st.main_mgr
                            .stage(&mut st.backend, req_id, &spec, st.emoji_needs_hook);
                    let restore_error = if result.is_err() {
                        st.main_mgr
                            .ensure_previous_active(
                                &mut st.backend,
                                req_id,
                                &previous_spec,
                                st.emoji_needs_hook,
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
                HotkeyCommand::CommitMain { req_id, hotkey } => {
                    let committed =
                        st.main_mgr
                            .commit(&mut st.backend, req_id, st.emoji_needs_hook);
                    let active_hotkey = st.main_mgr.active_spec().map(str::to_string);
                    emit(ServiceEvent::MainHotkeyCommitted {
                        req_id,
                        hotkey,
                        committed,
                        active_hotkey,
                    });
                }
                HotkeyCommand::AbortMain {
                    req_id,
                    previous_spec,
                } => {
                    if let Some(restore_result) = st.main_mgr.abort_and_restore(
                        &mut st.backend,
                        req_id,
                        &previous_spec,
                        st.emoji_needs_hook,
                    ) {
                        emit(ServiceEvent::MainHotkeyAborted {
                            req_id,
                            previous: previous_spec,
                            restore_result,
                        });
                    }
                }
                HotkeyCommand::ReloadEmoji {
                    req_id,
                    emoji_spec,
                    replace_win_emoji,
                } => {
                    match apply_emoji_hotkeys(
                        &mut st.backend,
                        &emoji_spec,
                        replace_win_emoji,
                        st.main_mgr.main_needs_hook(),
                    ) {
                        Ok(needs) => {
                            st.emoji_needs_hook = needs;
                            if req_id != 0 {
                                emit(ServiceEvent::EmojiHotkeysApplied {
                                    req_id,
                                    replace_win_emoji,
                                    result: Ok(()),
                                });
                            }
                        }
                        Err(error) => {
                            st.emoji_needs_hook = false;
                            emit(ServiceEvent::EmojiHotkeysApplied {
                                req_id,
                                replace_win_emoji,
                                result: Err(error),
                            });
                        }
                    }
                }
            }
        }
    });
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

    let safe_mode = crate::config::Config::is_safe_mode();
    let pause_state = current_pause_state();
    let text = tray_language().text();
    let tip_owned: String;
    let tip = if safe_mode {
        text.tray_tip_paused
    } else {
        match pause_state {
            PauseState::Recording => text.tray_tip,
            PauseState::Indefinite => text.tray_tip_paused,
            PauseState::Until(until) => {
                let hhmm = format_local_hhmm(until);
                tip_owned = i18n::format(text.tray_tip_paused_until, &[("time", &hhmm)]);
                &tip_owned
            }
        }
    };
    write_tray_text(&mut nid.szTip, tip);
    nid
}

pub fn try_arm_pause_timer(
    armed_slot: &AtomicUsize,
    timer_id: usize,
    delay_ms: u32,
    set_timer: impl FnOnce(usize, u32) -> usize,
) -> bool {
    if set_timer(timer_id, delay_ms) != 0 {
        armed_slot.store(timer_id, Ordering::SeqCst);
        true
    } else {
        armed_slot.store(0, Ordering::SeqCst);
        false
    }
}

unsafe fn arm_win32_pause_timer(hwnd: HWND, timer_id: usize, delay_ms: u32) {
    let armed = try_arm_pause_timer(&WIN32_ARMED_TIMER_ID, timer_id, delay_ms, |id, ms| {
        SetTimer(Some(hwnd), id, ms, None)
    });
    if !armed {
        let fallback = {
            let mut machine = PAUSE_MACHINE.lock().unwrap_or_else(|e| e.into_inner());
            let eff = machine.handle_timer_arm_failed(timer_id, now_unix_secs());
            if let Some(ref e) = eff {
                apply_effect_to_atomics(e);
            }
            eff
        };
        if let Some(effect) = fallback {
            modify_tray_icon(hwnd);
            emit(ServiceEvent::PauseStateChanged {
                state: effect.state,
                seq: effect.seq,
                source: PauseChangeSource::TimerArmFailed,
            });
        }
    }
}

unsafe fn sync_win32_pause_timer(hwnd: HWND) {
    let snap = current_pause_snapshot();
    let desired_id = snap.active_timer_id;
    let prev_id = WIN32_ARMED_TIMER_ID.load(Ordering::SeqCst);
    if prev_id != desired_id {
        if prev_id != 0 {
            let _ = KillTimer(Some(hwnd), prev_id);
            WIN32_ARMED_TIMER_ID.store(0, Ordering::SeqCst);
        }
        if desired_id != 0
            && let PauseState::Until(until) = snap.state
        {
            let delay_ms = PauseStateMachine::compute_delay_ms(until, now_unix_secs()).unwrap_or(1000);
            arm_win32_pause_timer(hwnd, desired_id, delay_ms);
        }
    }
    modify_tray_icon(hwnd);
}

unsafe fn apply_tray_pause_choice(hwnd: HWND, target: PauseState) {
    let effect = set_pause_state(target);
    emit(ServiceEvent::PauseStateChanged {
        state: effect.state,
        seq: effect.seq,
        source: PauseChangeSource::Tray,
    });
    sync_win32_pause_timer(hwnd);
}

unsafe fn handle_win32_pause_timer_fired(hwnd: HWND, event_id: usize) {
    // Explicitly stop periodic Win32 SetTimer immediately, even for stale events.
    let _ = KillTimer(Some(hwnd), event_id);
    if WIN32_ARMED_TIMER_ID.load(Ordering::SeqCst) == event_id {
        WIN32_ARMED_TIMER_ID.store(0, Ordering::SeqCst);
    }

    let outcome = {
        let mut machine = PAUSE_MACHINE.lock().unwrap_or_else(|e| e.into_inner());
        let out = machine.handle_timer_fired(
            event_id,
            now_unix_secs(),
            crate::config::Config::is_safe_mode(),
        );
        if let TimerFireOutcome::AutoResumed { ref effect } = out {
            apply_effect_to_atomics(effect);
        }
        out
    };

    match outcome {
        TimerFireOutcome::Ignored => {}
        TimerFireOutcome::Rearm {
            kill_timer_id,
            new_timer_id,
            delay_ms,
        } => {
            if let Some(old) = kill_timer_id {
                let _ = KillTimer(Some(hwnd), old);
            }
            arm_win32_pause_timer(hwnd, new_timer_id, delay_ms);
        }
        TimerFireOutcome::AutoResumed { effect } => {
            modify_tray_icon(hwnd);
            emit(ServiceEvent::PauseStateChanged {
                state: effect.state,
                seq: effect.seq,
                source: PauseChangeSource::TimerAutoResume,
            });
        }
    }
}

unsafe fn reconcile_win32_pause_after_clock_event(hwnd: HWND) {
    let outcome = {
        let mut machine = PAUSE_MACHINE.lock().unwrap_or_else(|e| e.into_inner());
        let out =
            machine.reconcile_wall_clock(now_unix_secs(), crate::config::Config::is_safe_mode());
        if let TimerFireOutcome::AutoResumed { ref effect } = out {
            apply_effect_to_atomics(effect);
        }
        out
    };

    match outcome {
        TimerFireOutcome::Ignored => {
            if current_pause_snapshot().active_timer_id == 0 {
                let prev = WIN32_ARMED_TIMER_ID.swap(0, Ordering::SeqCst);
                if prev != 0 {
                    let _ = KillTimer(Some(hwnd), prev);
                }
            }
        }
        TimerFireOutcome::Rearm {
            kill_timer_id,
            new_timer_id,
            delay_ms,
        } => {
            let prev = WIN32_ARMED_TIMER_ID.swap(0, Ordering::SeqCst);
            if prev != 0 {
                let _ = KillTimer(Some(hwnd), prev);
            }
            if let Some(old) = kill_timer_id
                && old != prev
            {
                let _ = KillTimer(Some(hwnd), old);
            }
            modify_tray_icon(hwnd);
            let snap = current_pause_snapshot();
            emit(ServiceEvent::PauseStateChanged {
                state: snap.state,
                seq: snap.seq,
                source: PauseChangeSource::ClockSync,
            });
            arm_win32_pause_timer(hwnd, new_timer_id, delay_ms);
        }
        TimerFireOutcome::AutoResumed { effect } => {
            let prev = WIN32_ARMED_TIMER_ID.swap(0, Ordering::SeqCst);
            if prev != 0 {
                let _ = KillTimer(Some(hwnd), prev);
            }
            modify_tray_icon(hwnd);
            emit(ServiceEvent::PauseStateChanged {
                state: effect.state,
                seq: effect.seq,
                source: PauseChangeSource::TimerAutoResume,
            });
        }
    }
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
    let safe_mode = crate::config::Config::is_safe_mode();
    let pause_state = current_pause_state();

    let open_lbl = to_wide(text.tray_open);
    let resume_lbl = to_wide(text.tray_resume);
    let pause_lbl = to_wide(text.tray_pause);
    let clear_lbl = to_wide(text.tray_clear_unpinned);
    let settings_lbl = to_wide(text.tray_settings);
    let quit_lbl = to_wide(text.tray_quit);

    let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, PCWSTR(open_lbl.as_ptr()));

    if safe_mode {
        let _ = AppendMenuW(menu, MF_STRING, MENU_RESUME, PCWSTR(resume_lbl.as_ptr()));
    } else {
        if pause_state.is_paused() {
            let _ = AppendMenuW(menu, MF_STRING, MENU_RESUME, PCWSTR(resume_lbl.as_ptr()));
            if let PauseState::Until(until) = pause_state {
                let hhmm = format_local_hhmm(until);
                let until_text = i18n::format(text.tray_paused_until, &[("time", &hhmm)]);
                let until_lbl = to_wide(&until_text);
                let _ = AppendMenuW(
                    menu,
                    MF_STRING | MF_GRAYED,
                    MENU_PAUSE_STATUS,
                    PCWSTR(until_lbl.as_ptr()),
                );
            }
        }
        if let Ok(pause_sub) = CreatePopupMenu() {
            let p5 = to_wide(text.tray_pause_5m);
            let p15 = to_wide(text.tray_pause_15m);
            let p30 = to_wide(text.tray_pause_30m);
            let p1h = to_wide(text.tray_pause_1h);
            let pindef = to_wide(text.tray_pause_indefinite);
            let _ = AppendMenuW(pause_sub, MF_STRING, MENU_PAUSE_5M, PCWSTR(p5.as_ptr()));
            let _ = AppendMenuW(pause_sub, MF_STRING, MENU_PAUSE_15M, PCWSTR(p15.as_ptr()));
            let _ = AppendMenuW(pause_sub, MF_STRING, MENU_PAUSE_30M, PCWSTR(p30.as_ptr()));
            let _ = AppendMenuW(pause_sub, MF_STRING, MENU_PAUSE_1H, PCWSTR(p1h.as_ptr()));
            let _ = AppendMenuW(pause_sub, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                pause_sub,
                MF_STRING,
                MENU_PAUSE_INDEF,
                PCWSTR(pindef.as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_POPUP,
                pause_sub.0 as usize,
                PCWSTR(pause_lbl.as_ptr()),
            );
        }
    }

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
        WM_APP_HOTKEY_CMD => {
            process_pending_hotkey_commands();
            LRESULT(0)
        }
        WM_APP_UPDATE_TRAY => {
            modify_tray_icon(hwnd);
            LRESULT(0)
        }
        WM_APP_SYNC_PAUSE_TIMER => {
            sync_win32_pause_timer(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            let event_id = wparam.0;
            if (PAUSE_TIMER_ID_BASE..PAUSE_TIMER_ID_BASE + PAUSE_TIMER_ID_SPAN).contains(&event_id)
            {
                handle_win32_pause_timer_fired(hwnd, event_id);
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            let ev = wparam.0 as u32;
            if ev == PBT_APMRESUMEAUTOMATIC || ev == PBT_APMRESUMESUSPEND {
                reconcile_win32_pause_after_clock_event(hwnd);
            }
            LRESULT(1)
        }
        WM_TIMECHANGE => {
            reconcile_win32_pause_after_clock_event(hwnd);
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
                MENU_PAUSE_5M => {
                    apply_tray_pause_choice(hwnd, PauseState::Until(now_unix_secs() + PAUSE_DURATION_5M));
                }
                MENU_PAUSE_15M => {
                    apply_tray_pause_choice(hwnd, PauseState::Until(now_unix_secs() + PAUSE_DURATION_15M));
                }
                MENU_PAUSE_30M => {
                    apply_tray_pause_choice(hwnd, PauseState::Until(now_unix_secs() + PAUSE_DURATION_30M));
                }
                MENU_PAUSE_1H => {
                    apply_tray_pause_choice(hwnd, PauseState::Until(now_unix_secs() + PAUSE_DURATION_1H));
                }
                MENU_PAUSE_INDEF => {
                    apply_tray_pause_choice(hwnd, PauseState::Indefinite);
                }
                MENU_RESUME => {
                    if crate::config::Config::is_safe_mode() {
                        // Do not silently unpause capture in corrupted-config Safe Mode,
                        // and NEVER toggle-hide an already-open popup: always surface the
                        // Safe Mode warning banner & toast (R4-01).
                        emit(ServiceEvent::ShowSafeModeWarning);
                    } else {
                        apply_tray_pause_choice(hwnd, PauseState::Recording);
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

    static PAUSE_GLOBAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn explicit_pause_is_idempotent_and_privacy_gen_advances() {
        let _lock = PAUSE_GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        set_pause_state(PauseState::Recording);
        let e0 = current_capture_epoch();
        set_pause_state(PauseState::Indefinite);
        let e1 = current_capture_epoch();
        assert!(e1 > e0);
        assert!(is_recording_paused());

        // Calling Pause again when already paused indefinitely MUST stay paused
        // and NOT accidentally toggle back to unpaused (R4-05).
        let repeat = set_pause_state(PauseState::Indefinite);
        assert!(repeat.state.is_paused());
        assert!(!repeat.changed);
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

        set_pause_state(PauseState::Recording);
        let e2 = current_capture_epoch();
        assert!(e2 > e1);
        assert!(!is_recording_paused());
    }

    #[test]
    fn timed_pause_timer_checks_all_four_invariants_and_handles_stale_events() {
        let mut sm = PauseStateMachine::default();

        // 1. Arm a 5-minute timed pause at t=1000 -> until=1300
        let e1 = sm.apply_transition(PauseState::Until(1300), 1000);
        assert_eq!(e1.state, PauseState::Until(1300));
        assert!(e1.changed);
        let (timer1, delay1) = e1.arm_timer.expect("timer armed");
        assert_eq!(delay1, 300_000);

        // 2. Check (b): Stale/wrong event ID is ignored
        assert_eq!(
            sm.handle_timer_fired(timer1 + 1, 1300, false),
            TimerFireOutcome::Ignored
        );
        assert_eq!(sm.snapshot().state, PauseState::Until(1300));

        // 3. Check (c): Early timer firing (wall-clock not reached yet) re-arms for remaining ms
        let early = sm.handle_timer_fired(timer1, 1250, false);
        let timer2 = match early {
            TimerFireOutcome::Rearm {
                kill_timer_id,
                new_timer_id,
                delay_ms,
            } => {
                assert_eq!(kill_timer_id, Some(timer1));
                assert_ne!(new_timer_id, timer1);
                assert_eq!(delay_ms, 50_000);
                new_timer_id
            }
            other => panic!("expected Rearm, got {other:?}"),
        };
        // Old timer1 is now stale even after wall-clock reaches 1300
        assert_eq!(
            sm.handle_timer_fired(timer1, 1305, false),
            TimerFireOutcome::Ignored
        );

        // 4. Check (d): Safe Mode active -> timer NEVER auto-resumes or exits Safe Mode
        assert_eq!(
            sm.handle_timer_fired(timer2, 1305, true),
            TimerFireOutcome::Ignored
        );
        assert_eq!(sm.snapshot().state, PauseState::Until(1300));

        // 5. Re-arm new timed pause (change duration to 30m at t=1100 -> until=2900)
        let e2 = sm.apply_transition(PauseState::Until(2900), 1100);
        let (timer3, delay3) = e2.arm_timer.expect("new timer");
        assert_eq!(delay3, 1_800_000);
        assert_ne!(timer3, timer2);

        // Old timer2 arriving after duration change is ignored
        assert_eq!(
            sm.handle_timer_fired(timer2, 3000, false),
            TimerFireOutcome::Ignored
        );

        // 6. All 4 checks pass at t=2900 -> auto-resumes via unified transition with transitioned_to_recording=true
        match sm.handle_timer_fired(timer3, 2900, false) {
            TimerFireOutcome::AutoResumed { effect } => {
                assert_eq!(effect.state, PauseState::Recording);
                assert!(effect.transitioned_to_recording);
                assert!(effect.changed);
            }
            other => panic!("expected AutoResumed, got {other:?}"),
        }
        assert_eq!(sm.snapshot().state, PauseState::Recording);
        assert_eq!(sm.snapshot().active_timer_id, 0);

        // 7. Duplicate queued WM_TIMER after auto-resume fails check (a) and is ignored
        assert_eq!(
            sm.handle_timer_fired(timer3, 2901, false),
            TimerFireOutcome::Ignored
        );
    }

    #[test]
    fn manual_indefinite_pause_cancels_timer_and_sleep_wake_reconciles_wall_clock() {
        let mut sm = PauseStateMachine::default();

        // Timed pause -> manual indefinite pause cancels timer
        let e1 = sm.apply_transition(PauseState::Until(2000), 1000);
        let (t1, _) = e1.arm_timer.expect("armed");

        let e2 = sm.apply_transition(PauseState::Indefinite, 1100);
        assert_eq!(e2.state, PauseState::Indefinite);
        assert_eq!(e2.kill_timer_id, Some(t1));
        assert!(e2.arm_timer.is_none());
        assert!(!e2.transitioned_to_recording);

        // Queued stale WM_TIMER from old timed pause MUST NOT cancel manual indefinite pause
        assert_eq!(
            sm.handle_timer_fired(t1, 2500, false),
            TimerFireOutcome::Ignored
        );
        assert_eq!(sm.snapshot().state, PauseState::Indefinite);

        // Wake from Sleep while Indefinite stays Indefinite
        assert_eq!(
            sm.reconcile_wall_clock(5000, false),
            TimerFireOutcome::Ignored
        );
        assert_eq!(sm.snapshot().state, PauseState::Indefinite);

        // Timed pause across Sleep/Hibernate:
        // Case A: wakes BEFORE expiry -> re-arms for remaining wall-clock duration
        let e3 = sm.apply_transition(PauseState::Until(6000), 5000);
        let (t3, _) = e3.arm_timer.expect("armed");
        match sm.reconcile_wall_clock(5700, false) {
            TimerFireOutcome::Rearm {
                kill_timer_id,
                new_timer_id,
                delay_ms,
            } => {
                assert_eq!(kill_timer_id, Some(t3));
                assert_ne!(new_timer_id, t3);
                assert_eq!(delay_ms, 300_000);
            }
            other => panic!("expected Rearm after partial sleep, got {other:?}"),
        }

        // Case B: wakes AFTER expiry while Safe Mode is active -> does NOT resume!
        assert_eq!(
            sm.reconcile_wall_clock(6100, true),
            TimerFireOutcome::Ignored
        );
        assert_eq!(sm.snapshot().state, PauseState::Until(6000));

        // Case C: wakes AFTER expiry without Safe Mode -> auto-resumes with boundary flag!
        match sm.reconcile_wall_clock(6100, false) {
            TimerFireOutcome::AutoResumed { effect } => {
                assert_eq!(effect.state, PauseState::Recording);
                assert!(effect.transitioned_to_recording);
            }
            other => panic!("expected AutoResumed after expired sleep, got {other:?}"),
        }
        assert_eq!(sm.snapshot().state, PauseState::Recording);
    }

    #[test]
    fn format_local_hhmm_produces_valid_five_char_clock_time() {
        let s = format_local_hhmm(1_700_000_000);
        assert_eq!(s.len(), 5, "got {s:?}");
        assert_eq!(&s[2..3], ":");
        let hh: u32 = s[0..2].parse().unwrap();
        let mm: u32 = s[3..5].parse().unwrap();
        assert!(hh < 24 && mm < 60);
    }

    #[test]
    fn auto_resume_preserves_capture_epoch_and_clipboard_boundary_and_never_exits_safe_mode() {
        let _lock = PAUSE_GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        set_pause_state(PauseState::Recording);
        let e0 = current_capture_epoch();

        // Pause timed until now + 60s
        let future = now_unix_secs() + 60;
        let eff_pause = set_pause_state(PauseState::Until(future));
        assert!(eff_pause.state.is_paused());
        assert!(is_recording_paused());
        let e1 = current_capture_epoch();
        assert!(e1 > e0);

        // Simulate timer firing at expiry -> apply_effect_to_atomics advances CAPTURE_EPOCH
        // and marks current clipboard sequence boundary before unpausing.
        let outcome = {
            let mut m = PAUSE_MACHINE.lock().unwrap_or_else(|e| e.into_inner());
            let tid = m.snapshot().active_timer_id;
            let out = m.handle_timer_fired(tid, future, false);
            if let TimerFireOutcome::AutoResumed { ref effect } = out {
                apply_effect_to_atomics(effect);
            }
            out
        };
        assert!(matches!(outcome, TimerFireOutcome::AutoResumed { .. }));
        assert!(!is_recording_paused());
        assert!(current_capture_epoch() > e1);
        assert!(
            crate::win32::clipboard::is_current_clipboard_blocked_by_boundary(),
            "Auto-resume must mark the current clipboard sequence as blocked so items copied during pause are never recorded"
        );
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
        assert_eq!(restore_res, Some(Ok(())));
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
            .expect("matching req_id abort must return Some")
            .unwrap_err();
        assert_eq!(restore_err.kind, HotkeyErrorKind::AlreadyRegistered);
        assert!(backend2.registered_slots.is_empty());
        assert_eq!(backend2.active_main_slot, 0);
    }

    #[test]
    fn late_abort_after_timeout_never_cancels_newer_staged_hotkey() {
        // Exact regression sequence:
        // failed startup -> Stage 1 -> Abort 1 -> Stage 2 -> late Abort 1 -> Commit 2
        let mut backend = MockHotkeyBackend::default();
        let mut mgr = MainHotkeyManager::default();

        let alt_v = ParsedHotkey::parse("Alt+V").unwrap();
        backend.fail_register_key = Some((alt_v, HotkeyError::from_register_hotkey_code(1409)));

        // 1. Failed startup (Alt+V already in use -> active = None)
        assert!(mgr.register_initial(&mut backend, "Alt+V", false).is_err());
        assert_eq!(mgr.active_spec(), None);
        assert_eq!(backend.active_main_slot, 0);

        // 2. Stage 1 (Ctrl+Shift+V)
        mgr.stage(&mut backend, 1, "Ctrl+Shift+V", false).unwrap();

        // 3. Abort 1 (matching req_id = 1; restore of Alt+V also fails)
        let abort1 = mgr
            .abort_and_restore(&mut backend, 1, "Alt+V", false)
            .expect("matching Abort 1 must run");
        assert_eq!(abort1.unwrap_err().kind, HotkeyErrorKind::AlreadyRegistered);
        assert_eq!(mgr.active_spec(), None);
        assert!(backend.registered_slots.is_empty());

        // 4. Stage 2 (Ctrl+`)
        mgr.stage(&mut backend, 2, "Ctrl+`", false).unwrap();
        assert!(backend.registered_slots.contains_key(&HOTKEY_ID_MAIN_A));

        // 5. Late Abort 1 arrives while Stage 2 is staged -> MUST BE IGNORED!
        assert_eq!(
            mgr.abort_and_restore(&mut backend, 1, "Alt+V", false),
            None,
            "Late Abort 1 with mismatched req_id must be completely ignored"
        );
        // Stage 2 registration MUST remain intact
        assert_eq!(
            backend.registered_slots.get(&HOTKEY_ID_MAIN_A),
            ParsedHotkey::parse("Ctrl+`").as_ref()
        );

        // 6. Commit 2 succeeds and activates Ctrl+`
        assert!(
            mgr.commit(&mut backend, 2, false),
            "Commit 2 must succeed after late Abort 1 was ignored"
        );
        assert_eq!(mgr.active_spec(), Some("Ctrl+`"));
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);

        // Bonus: another late Abort 2 after Commit 2 is also ignored and never reverts Ctrl+`
        assert_eq!(mgr.abort_and_restore(&mut backend, 2, "Alt+V", false), None);
        assert_eq!(mgr.active_spec(), Some("Ctrl+`"));
        assert_eq!(backend.active_main_slot, HOTKEY_ID_MAIN_A);
    }

    #[test]
    fn try_arm_pause_timer_reports_set_timer_failure_and_tracks_armed_id() {
        let slot = AtomicUsize::new(0);
        // Win32 SetTimer returns 0 on failure -> must report false and keep slot 0
        assert!(!try_arm_pause_timer(&slot, 0x5001, 60_000, |_id, _ms| 0));
        assert_eq!(slot.load(Ordering::SeqCst), 0);

        // Win32 SetTimer returns non-zero on success -> stores timer ID
        assert!(try_arm_pause_timer(&slot, 0x5002, 60_000, |id, _ms| id));
        assert_eq!(slot.load(Ordering::SeqCst), 0x5002);

        // Subsequent SetTimer failure resets armed slot to 0
        assert!(!try_arm_pause_timer(&slot, 0x5003, 60_000, |_id, _ms| 0));
        assert_eq!(slot.load(Ordering::SeqCst), 0);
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

    #[test]
    fn safe_mode_exit_rearms_unexpired_timed_pause_and_resumes_expired_timed_pause() {
        let mut sm = PauseStateMachine::default();

        // Case A: Unexpired timed pause whose timer fired early while Safe Mode was active
        let e1 = sm.apply_transition(PauseState::Until(2000), 1000);
        let (t1, _) = e1.arm_timer.expect("armed");
        assert_eq!(
            sm.handle_timer_fired(t1, 1500, true),
            TimerFireOutcome::Ignored
        );
        assert_eq!(sm.snapshot().state, PauseState::Until(2000));
        assert_eq!(sm.snapshot().active_timer_id, 0);

        // Exiting Safe Mode at t=1600 MUST re-arm a fresh timer for the remaining 400s
        let exit_unexpired = sm.reconcile_after_safe_mode_exit(1600);
        assert_eq!(exit_unexpired.state, PauseState::Until(2000));
        assert!(!exit_unexpired.transitioned_to_recording);
        let (t2, delay2) = exit_unexpired
            .arm_timer
            .expect("must re-arm timer on Safe Mode exit so pause is not stuck forever");
        assert_ne!(t2, t1);
        assert_eq!(delay2, 400_000);
        assert_eq!(sm.snapshot().active_timer_id, t2);

        // Once t=2000 arrives with Safe Mode off, timer t2 auto-resumes cleanly
        match sm.handle_timer_fired(t2, 2000, false) {
            TimerFireOutcome::AutoResumed { effect } => {
                assert_eq!(effect.state, PauseState::Recording);
                assert!(effect.transitioned_to_recording);
            }
            other => panic!("expected AutoResumed after Safe Mode exit re-arm, got {other:?}"),
        }

        // Case B: Timed pause that expired while Safe Mode was active -> resumes on Safe Mode exit
        let e2 = sm.apply_transition(PauseState::Until(3000), 2500);
        let (t3, _) = e2.arm_timer.expect("armed");
        assert_eq!(
            sm.handle_timer_fired(t3, 3005, true),
            TimerFireOutcome::Ignored
        );
        assert_eq!(sm.snapshot().state, PauseState::Until(3000));
        let exit_expired = sm.reconcile_after_safe_mode_exit(3010);
        assert_eq!(exit_expired.state, PauseState::Recording);
        assert!(exit_expired.transitioned_to_recording);
        assert!(exit_expired.arm_timer.is_none());

        // Case C: Independent indefinite pause stays Indefinite across Safe Mode exit
        sm.apply_transition(PauseState::Indefinite, 3100);
        let exit_indef = sm.reconcile_after_safe_mode_exit(3200);
        assert_eq!(exit_indef.state, PauseState::Indefinite);
        assert!(!exit_indef.transitioned_to_recording);
        assert!(exit_indef.arm_timer.is_none());
    }

    #[test]
    fn global_safe_mode_exit_preserves_boundary_and_rearms_cleared_timer() {
        let _lock = PAUSE_GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        set_pause_state(PauseState::Recording);

        let future = now_unix_secs() + 120;
        let eff = set_pause_state(PauseState::Until(future));
        let (t1, _) = eff.arm_timer.expect("armed");

        // Simulate early timer fire during Safe Mode clearing active_timer_id
        {
            let mut m = PAUSE_MACHINE.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                m.handle_timer_fired(t1, now_unix_secs(), true),
                TimerFireOutcome::Ignored
            );
            assert_eq!(m.snapshot().active_timer_id, 0);
        }

        let e_before = current_capture_epoch();
        let reconciled = reconcile_pause_after_safe_mode_exit();
        assert_eq!(reconciled.state, PauseState::Until(future));
        assert!(reconciled.arm_timer.is_some());
        assert_ne!(current_pause_snapshot().active_timer_id, 0);
        assert!(is_recording_paused());
        assert!(current_capture_epoch() > e_before);
        assert!(crate::win32::clipboard::is_current_clipboard_blocked_by_boundary());

        // Clean up global pause state for subsequent tests
        set_pause_state(PauseState::Recording);
    }

    #[test]
    fn set_timer_failure_degrades_timed_pause_to_indefinite_and_blocks_future_auto_resume() {
        let mut sm = PauseStateMachine::default();
        let e1 = sm.apply_transition(PauseState::Until(2000), 1000);
        let (timer_id, _delay) = e1.arm_timer.expect("armed timer id");
        let armed_slot = AtomicUsize::new(timer_id);

        // Simulated SetTimer == 0 failure clears armed slot and degrades PauseStateMachine -> Indefinite
        assert!(!try_arm_pause_timer(&armed_slot, timer_id, 60_000, |_, _| 0));
        assert_eq!(armed_slot.load(Ordering::SeqCst), 0);

        // Stale timer id failure is ignored and does not disturb active timed pause
        assert!(sm.handle_timer_arm_failed(timer_id + 1, 1000).is_none());
        assert_eq!(sm.snapshot().state, PauseState::Until(2000));

        // Matching timer id failure transitions unambiguously to Indefinite and bumps seq
        let degraded = sm
            .handle_timer_arm_failed(timer_id, 1000)
            .expect("must degrade active timed pause to Indefinite");
        assert_eq!(degraded.state, PauseState::Indefinite);
        assert!(degraded.seq > e1.seq);
        assert!(!degraded.transitioned_to_recording);
        assert!(degraded.arm_timer.is_none());
        assert_eq!(sm.snapshot().state, PauseState::Indefinite);
        assert_eq!(sm.snapshot().active_timer_id, 0);

        // Duplicate failure call is a no-op
        assert!(sm.handle_timer_arm_failed(timer_id, 1001).is_none());

        // Subsequent wake / clock change past original `until` MUST NOT unexpectedly auto-resume
        assert_eq!(sm.reconcile_wall_clock(5000, false), TimerFireOutcome::Ignored);
        assert_eq!(sm.snapshot().state, PauseState::Indefinite);
    }
}
