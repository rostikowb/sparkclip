use crate::win32::privacy::{
    clipboard_source_app_info, is_app_excluded, is_open_clipboard_sensitive,
    mark_open_clipboard_sensitive,
};
use crate::win32::service::service_hwnd;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};

/// Serializes ALL SparkClip clipboard writes through `commit_after_close()` so two
/// concurrent SparkClip writes sharing `service_hwnd()` can never interleave.
static CLIPBOARD_WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Tracks SparkClip's own clipboard writes precisely via Windows clipboard sequence number
/// (never suppresses the first user copy after startup or subsequent external copies).
static SELF_WRITE_ACTIVE: AtomicBool = AtomicBool::new(false);
static HAS_SELF_SEQ: AtomicBool = AtomicBool::new(false);
static LAST_SELF_SEQ: AtomicU32 = AtomicU32::new(0);

/// Monotonic boundary sequence set on Clear / Resume so queued Windows `WM_CLIPBOARDUPDATE`
/// messages from BEFORE Clear or BEFORE Resume are dropped cleanly.
static BOUNDARY_LOCK: Mutex<Option<u32>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardWriteOutcome {
    /// Write succeeded and SparkClip still owned the clipboard after `CloseClipboard()`.
    Written(u32),
    /// Write succeeded, but another process took ownership before `commit_after_close()`.
    /// Callers MUST NOT fall back to writing text or synthesize `Ctrl+V`.
    LostOwnership,
    /// Precondition failed (e.g. newer paste generation started or clipboard changed).
    Cancelled,
    /// Opening clipboard, allocating memory, or `SetClipboardData` failed.
    Failed,
}

impl ClipboardWriteOutcome {
    pub fn is_written(self) -> bool {
        matches!(self, Self::Written(_))
    }
}

fn should_suppress_sequence(active: bool, has_seq: bool, last_seq: u32, current_seq: u32) -> bool {
    active || (has_seq && current_seq == last_seq)
}

/// Returns `true` if `current_seq` is at or before `boundary_seq` in modular `u32` space.
fn should_drop_for_boundary(boundary: Option<u32>, current_seq: u32) -> bool {
    let Some(b) = boundary else {
        return false;
    };
    let forward_delta = current_seq.wrapping_sub(b);
    forward_delta == 0 || forward_delta >= 0x8000_0000
}

/// Advances `current` monotonically to `candidate` in wrap-safe `u32` modular space,
/// never regressing a newer boundary back to an older sequence number.
fn advance_boundary(current: Option<u32>, candidate: u32) -> Option<u32> {
    match current {
        Some(prev) if should_drop_for_boundary(Some(prev), candidate) => Some(prev),
        _ => Some(candidate),
    }
}

/// Records the current clipboard sequence as a capture boundary (used on Clear and Resume).
/// Any `WM_CLIPBOARDUPDATE` whose clipboard snapshot has `seq <= boundary` is ignored.
pub fn mark_capture_boundary(seq: u32) {
    let mut guard = BOUNDARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *guard = advance_boundary(*guard, seq);
}

/// Checks if `cur_seq` is blocked by the Clear/Resume boundary. Once a genuinely newer
/// external sequence advances past the boundary, clears the boundary automatically.
pub fn is_seq_blocked_by_boundary(cur_seq: u32) -> bool {
    let mut guard = BOUNDARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if should_drop_for_boundary(*guard, cur_seq) {
        return true;
    }
    if guard.is_some() {
        *guard = None;
    }
    false
}

pub fn is_current_clipboard_blocked_by_boundary() -> bool {
    let cur = current_clipboard_seq();
    let guard = BOUNDARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    should_drop_for_boundary(*guard, cur)
}

pub fn is_self_capture_suppressed() -> bool {
    let cur = unsafe { GetClipboardSequenceNumber() };
    should_suppress_sequence(
        SELF_WRITE_ACTIVE.load(Ordering::SeqCst),
        HAS_SELF_SEQ.load(Ordering::SeqCst),
        LAST_SELF_SEQ.load(Ordering::SeqCst),
        cur,
    )
}

fn is_still_owner(
    expected_owner: Option<isize>,
    actual_owner: Option<isize>,
    pre_close_seq: u32,
    post_close_seq: u32,
) -> bool {
    match expected_owner {
        Some(our_hwnd) => actual_owner == Some(our_hwnd),
        // Without a dedicated owner HWND, fail closed unless owner is still unset AND seq didn't move.
        None => actual_owner.is_none() && post_close_seq == pre_close_seq,
    }
}

struct SelfWriteGuard {
    committed: bool,
}

pub fn current_clipboard_seq() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

impl SelfWriteGuard {
    fn begin() -> Self {
        SELF_WRITE_ACTIVE.store(true, Ordering::SeqCst);
        Self { committed: false }
    }

    /// Finalizes a completed clipboard write AFTER `CloseClipboard()` so any Windows
    /// synthesized formats (e.g. `CF_TEXT` / `CF_OEMTEXT` added during `CloseClipboard`)
    /// are reflected in the final sequence number, while verifying via `GetClipboardOwner()`
    /// (serialized by `CLIPBOARD_WRITE_LOCK`) that no external process replaced our entry.
    fn commit_after_close(mut self, owner: Option<HWND>, pre_close_seq: u32) -> ClipboardWriteOutcome {
        let post_seq = unsafe { GetClipboardSequenceNumber() };
        let expected_raw = owner.filter(|h| !h.0.is_null()).map(|h| h.0 as isize);
        let actual_raw = unsafe {
            GetClipboardOwner()
                .ok()
                .filter(|h| !h.0.is_null())
                .map(|h| h.0 as isize)
        };
        if is_still_owner(expected_raw, actual_raw, pre_close_seq, post_seq) {
            LAST_SELF_SEQ.store(post_seq, Ordering::SeqCst);
            HAS_SELF_SEQ.store(true, Ordering::SeqCst);
            self.committed = true;
            SELF_WRITE_ACTIVE.store(false, Ordering::SeqCst);
            ClipboardWriteOutcome::Written(post_seq)
        } else {
            SELF_WRITE_ACTIVE.store(false, Ordering::SeqCst);
            ClipboardWriteOutcome::LostOwnership
        }
    }

    fn cancel(self) {
        SELF_WRITE_ACTIVE.store(false, Ordering::SeqCst);
    }
}

impl Drop for SelfWriteGuard {
    fn drop(&mut self) {
        SELF_WRITE_ACTIVE.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Text { text: String, source_app: String },
    Dib { bytes: Vec<u8>, source_app: String },
    Files { paths: Vec<String>, source_app: String },
}

fn open_clipboard_with_retry(owner: Option<HWND>) -> bool {
    for _ in 0..8 {
        unsafe {
            if OpenClipboard(owner).is_ok() {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    false
}

pub fn read_clipboard(ignore_passwords: bool, excluded_apps: &[String]) -> Option<ClipboardPayload> {
    if is_self_capture_suppressed() || is_current_clipboard_blocked_by_boundary() {
        return None;
    }

    if !open_clipboard_with_retry(service_hwnd()) {
        return None;
    }

    // Re-check suppression, Clear/Resume boundary, and clipboard owner WHILE holding the
    // clipboard lock so owner + privacy markers + payload all belong to the exact same snapshot.
    let result = unsafe {
        let cur_seq = GetClipboardSequenceNumber();
        if is_self_capture_suppressed() || is_seq_blocked_by_boundary(cur_seq) {
            None
        } else {
            let (exe, friendly_app) = clipboard_source_app_info();
            if exe.eq_ignore_ascii_case("sparkclip.exe")
                || is_app_excluded(&exe, excluded_apps)
                || (ignore_passwords && is_open_clipboard_sensitive())
            {
                None
            } else if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
                read_hdrop().map(|paths| ClipboardPayload::Files {
                    paths,
                    source_app: friendly_app.clone(),
                })
            } else if IsClipboardFormatAvailable(CF_DIBV5.0 as u32).is_ok() {
                read_global_bytes(CF_DIBV5.0 as u32).map(|bytes| ClipboardPayload::Dib {
                    bytes,
                    source_app: friendly_app.clone(),
                })
            } else if IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok() {
                read_global_bytes(CF_DIB.0 as u32).map(|bytes| ClipboardPayload::Dib {
                    bytes,
                    source_app: friendly_app.clone(),
                })
            } else if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
                read_unicode_text().and_then(|text| {
                    if text.trim().is_empty() {
                        None
                    } else {
                        Some(ClipboardPayload::Text {
                            text,
                            source_app: friendly_app,
                        })
                    }
                })
            } else {
                None
            }
        }
    };

    unsafe {
        let _ = CloseClipboard();
    }
    result
}

pub fn read_text_simple() -> Option<String> {
    if !open_clipboard_with_retry(None) {
        return None;
    }
    let out = unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
            read_unicode_text()
        } else {
            None
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    out
}

const MAX_CLIPBOARD_DIB_BYTES: usize = 64 * 1024 * 1024;

unsafe fn read_global_bytes(format: u32) -> Option<Vec<u8>> {
    let handle = GetClipboardData(format).ok()?;
    let hmem = HGLOBAL(handle.0);
    let size = GlobalSize(hmem);
    if size == 0 || size > MAX_CLIPBOARD_DIB_BYTES {
        return None;
    }
    let ptr = GlobalLock(hmem) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr, size);
    let bytes = slice.to_vec();
    let _ = GlobalUnlock(hmem);
    Some(bytes)
}

unsafe fn read_unicode_text() -> Option<String> {
    let handle = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
    let hmem = HGLOBAL(handle.0);
    let size = GlobalSize(hmem);
    if size < 2 {
        return None;
    }
    let ptr = GlobalLock(hmem) as *const u16;
    if ptr.is_null() {
        return None;
    }
    let max_u16 = size / 2;
    let slice = std::slice::from_raw_parts(ptr, max_u16);
    let len = slice.iter().position(|&c| c == 0).unwrap_or(max_u16);
    let text = String::from_utf16_lossy(&slice[..len]);
    let _ = GlobalUnlock(hmem);
    Some(text)
}

unsafe fn read_hdrop() -> Option<Vec<String>> {
    let handle = GetClipboardData(CF_HDROP.0 as u32).ok()?;
    let hdrop = HDROP(handle.0);
    let count = DragQueryFileW(hdrop, u32::MAX, None);
    if count == 0 {
        return None;
    }
    let mut paths = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let len = DragQueryFileW(hdrop, idx, None);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        DragQueryFileW(hdrop, idx, Some(&mut buf));
        paths.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

#[inline]
pub(crate) fn guarded_write_still_valid(
    is_still_current: bool,
    expected_seq: Option<u32>,
    actual_seq: u32,
) -> bool {
    is_still_current && expected_seq.is_none_or(|exp| actual_seq == exp)
}

pub fn write_text(text: &str) -> ClipboardWriteOutcome {
    write_text_inner(text, None, false, || true)
}

/// Writes sensitive text (such as a Wi-Fi password or `otpauth://` 2FA URI) to the clipboard,
/// attaching Windows' `ExcludeClipboardContentFromMonitorProcessing` & `CanIncludeInClipboardHistory=0`
/// markers and advancing SparkClip's capture boundary so secrets are never silently recorded.
pub fn write_sensitive_text(text: &str) -> ClipboardWriteOutcome {
    let outcome = write_text_inner(text, None, true, || true);
    if let ClipboardWriteOutcome::Written(seq) = outcome {
        mark_capture_boundary(seq);
    }
    outcome
}

/// Writes text ONLY if `is_still_current()` remains true AND the clipboard sequence
/// still matches `expected_seq` inside both `CLIPBOARD_WRITE_LOCK` and `OpenClipboard()`.
pub fn write_text_if_ready(
    text: &str,
    expected_seq: u32,
    is_still_current: impl Fn() -> bool,
) -> ClipboardWriteOutcome {
    write_text_inner(text, Some(expected_seq), false, is_still_current)
}

fn write_text_inner(
    text: &str,
    expected_seq: Option<u32>,
    sensitive: bool,
    is_still_current: impl Fn() -> bool,
) -> ClipboardWriteOutcome {
    let _write_lock = CLIPBOARD_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !is_still_current() {
        return ClipboardWriteOutcome::Cancelled;
    }
    let owner = service_hwnd();
    if !open_clipboard_with_retry(owner) {
        return ClipboardWriteOutcome::Failed;
    }
    if !guarded_write_still_valid(
        is_still_current(),
        expected_seq,
        unsafe { GetClipboardSequenceNumber() },
    ) {
        unsafe {
            let _ = CloseClipboard();
        }
        return ClipboardWriteOutcome::Cancelled;
    }
    let guard = SelfWriteGuard::begin();
    let pre_seq = unsafe {
        if EmptyClipboard().is_err() {
            None
        } else {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let byte_len = wide.len() * std::mem::size_of::<u16>();
            match GlobalAlloc(GMEM_MOVEABLE, byte_len) {
                Ok(hmem) => {
                    let ptr = GlobalLock(hmem) as *mut u16;
                    if !ptr.is_null() {
                        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                        let _ = GlobalUnlock(hmem);
                        if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hmem.0))).is_ok() {
                            if sensitive {
                                mark_open_clipboard_sensitive();
                            }
                            Some(GetClipboardSequenceNumber())
                        } else {
                            let _ = GlobalFree(Some(hmem));
                            None
                        }
                    } else {
                        let _ = GlobalFree(Some(hmem));
                        None
                    }
                }
                Err(_) => None,
            }
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    match pre_seq {
        Some(seq) => guard.commit_after_close(owner, seq),
        None => {
            guard.cancel();
            ClipboardWriteOutcome::Failed
        }
    }
}

pub fn write_dib(dib: &[u8]) -> ClipboardWriteOutcome {
    write_dib_inner(dib, None, || true)
}

/// Writes a DIB image ONLY if `is_still_current()` remains true AND the clipboard sequence
/// still matches `expected_seq` inside both `CLIPBOARD_WRITE_LOCK` and `OpenClipboard()`.
pub fn write_dib_if_ready(
    dib: &[u8],
    expected_seq: u32,
    is_still_current: impl Fn() -> bool,
) -> ClipboardWriteOutcome {
    write_dib_inner(dib, Some(expected_seq), is_still_current)
}

fn write_dib_inner(
    dib: &[u8],
    expected_seq: Option<u32>,
    is_still_current: impl Fn() -> bool,
) -> ClipboardWriteOutcome {
    let _write_lock = CLIPBOARD_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !is_still_current() {
        return ClipboardWriteOutcome::Cancelled;
    }
    let owner = service_hwnd();
    if !open_clipboard_with_retry(owner) {
        return ClipboardWriteOutcome::Failed;
    }
    if !guarded_write_still_valid(
        is_still_current(),
        expected_seq,
        unsafe { GetClipboardSequenceNumber() },
    ) {
        unsafe {
            let _ = CloseClipboard();
        }
        return ClipboardWriteOutcome::Cancelled;
    }
    let guard = SelfWriteGuard::begin();
    let pre_seq = unsafe {
        if EmptyClipboard().is_err() {
            None
        } else {
            match GlobalAlloc(GMEM_MOVEABLE, dib.len()) {
                Ok(hmem) => {
                    let ptr = GlobalLock(hmem) as *mut u8;
                    if !ptr.is_null() {
                        std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, dib.len());
                        let _ = GlobalUnlock(hmem);
                        if SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(hmem.0))).is_ok() {
                            Some(GetClipboardSequenceNumber())
                        } else {
                            let _ = GlobalFree(Some(hmem));
                            None
                        }
                    } else {
                        let _ = GlobalFree(Some(hmem));
                        None
                    }
                }
                Err(_) => None,
            }
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    match pre_seq {
        Some(seq) => guard.commit_after_close(owner, seq),
        None => {
            guard.cancel();
            ClipboardWriteOutcome::Failed
        }
    }
}

pub fn write_files(paths: &[String]) -> ClipboardWriteOutcome {
    if paths.is_empty() {
        return ClipboardWriteOutcome::Failed;
    }
    let _write_lock = CLIPBOARD_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let owner = service_hwnd();
    if !open_clipboard_with_retry(owner) {
        return ClipboardWriteOutcome::Failed;
    }
    let guard = SelfWriteGuard::begin();
    let pre_seq = unsafe {
        if EmptyClipboard().is_err() {
            None
        } else {
            let mut wide_list: Vec<u16> = Vec::new();
            for p in paths {
                wide_list.extend(p.encode_utf16());
                wide_list.push(0);
            }
            wide_list.push(0); // double-null terminator

            let header_size = std::mem::size_of::<DROPFILES>();
            let total_bytes = header_size + wide_list.len() * std::mem::size_of::<u16>();

            match GlobalAlloc(GMEM_MOVEABLE, total_bytes) {
                Ok(hmem) => {
                    let ptr = GlobalLock(hmem) as *mut u8;
                    if !ptr.is_null() {
                        let drop = DROPFILES {
                            pFiles: header_size as u32,
                            fWide: windows::core::BOOL(1),
                            ..Default::default()
                        };
                        std::ptr::copy_nonoverlapping(
                            &drop as *const DROPFILES as *const u8,
                            ptr,
                            header_size,
                        );
                        std::ptr::copy_nonoverlapping(
                            wide_list.as_ptr() as *const u8,
                            ptr.add(header_size) as *mut c_void as *mut u8,
                            wide_list.len() * std::mem::size_of::<u16>(),
                        );
                        let _ = GlobalUnlock(hmem);
                        if SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hmem.0))).is_ok() {
                            Some(GetClipboardSequenceNumber())
                        } else {
                            let _ = GlobalFree(Some(hmem));
                            None
                        }
                    } else {
                        let _ = GlobalFree(Some(hmem));
                        None
                    }
                }
                Err(_) => None,
            }
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    match pre_seq {
        Some(seq) => guard.commit_after_close(owner, seq),
        None => {
            guard.cancel();
            ClipboardWriteOutcome::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_suppression_never_drops_first_copy_or_external_copies() {
        assert!(!should_suppress_sequence(false, false, 0, 0));
        assert!(should_suppress_sequence(true, false, 0, 12));
        assert!(should_suppress_sequence(false, true, 42, 42));
        assert!(!should_suppress_sequence(false, true, 42, 43));
    }

    #[test]
    fn ownership_verification_rejects_external_takeover_and_avoids_seq_heuristic() {
        // Same service HWND even when CloseClipboard synthesized formats (post_seq > pre_seq)
        assert!(is_still_owner(Some(100), Some(100), 10, 12));
        // Another app took clipboard ownership
        assert!(!is_still_owner(Some(100), Some(200), 10, 11));
        assert!(!is_still_owner(Some(100), None, 10, 10));
        // Without owner HWND: fail closed on ANY sequence change (no <= 3 heuristic!)
        assert!(is_still_owner(None, None, 10, 10));
        assert!(!is_still_owner(None, None, 10, 11));
        assert!(!is_still_owner(None, Some(200), 10, 10));
    }

    #[test]
    fn capture_boundary_blocks_queued_messages_including_u32_wraparound() {
        assert!(!should_drop_for_boundary(None, 50));
        // Equal or earlier sequence -> blocked
        assert!(should_drop_for_boundary(Some(50), 50));
        assert!(should_drop_for_boundary(Some(50), 49));
        // Strictly newer sequence -> allowed
        assert!(!should_drop_for_boundary(Some(50), 51));
        // u32::MAX wrap-around
        assert!(should_drop_for_boundary(Some(u32::MAX), u32::MAX));
        assert!(should_drop_for_boundary(Some(u32::MAX), u32::MAX - 1));
        assert!(!should_drop_for_boundary(Some(u32::MAX), 0));
        assert!(!should_drop_for_boundary(Some(u32::MAX), 1));

        // Boundary advances monotonically and never regresses on out-of-order snapshots
        assert_eq!(advance_boundary(None, 100), Some(100));
        assert_eq!(advance_boundary(Some(100), 101), Some(101));
        assert_eq!(advance_boundary(Some(101), 100), Some(101));
        assert_eq!(advance_boundary(Some(u32::MAX), 0), Some(0));
        assert_eq!(advance_boundary(Some(0), u32::MAX), Some(0));
    }

    #[test]
    fn guarded_text_write_cancels_on_stale_sequence_or_cancelled_predicate() {
        assert!(guarded_write_still_valid(true, None, 42));
        assert!(guarded_write_still_valid(true, Some(42), 42));
        assert!(!guarded_write_still_valid(true, Some(42), 43));
        assert!(!guarded_write_still_valid(false, Some(42), 42));
        assert!(!guarded_write_still_valid(false, None, 42));

        // Predicate false -> cancels before even opening the OS clipboard.
        assert_eq!(
            write_text_if_ready("stale", 0, || false),
            ClipboardWriteOutcome::Cancelled
        );

        // Stale sequence -> cancels inside OpenClipboard without modifying clipboard seq.
        let seq_before = current_clipboard_seq();
        let stale_seq = seq_before.wrapping_add(12_345);
        assert_eq!(
            write_text_if_ready("stale-seq-payload", stale_seq, || true),
            ClipboardWriteOutcome::Cancelled
        );
        assert_eq!(current_clipboard_seq(), seq_before);
    }
}
