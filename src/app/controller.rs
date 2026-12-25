use crate::app::format::{
    format_clip_meta, format_file_title, format_size, format_summary_meta, format_summary_title,
    summary_row_height,
};
use crate::app::runtime_policy::RuntimePolicy;
use crate::app::workers::{
    enqueue_qr_scan_with, HotkeyUiEvent, OcrUiResult, PasteErrorMailbox, PasteFeedback,
    PasteMessage, PauseUiEvent, QrJob, QrMailbox, QrUiResult, QrWorkerHandle, QrWorkerState,
    TransformMailbox, TransformTarget, TransformUiResult,
};
use crate::config::{
    detect_system_locale_tag, resolve_startup_pause_state, AccentMode, Config, PauseState,
    ThemeMode,
};
use crate::diagnostics;
use crate::i18n::Language;
use crate::qr::{decode_qr_from_image_path, DecodedQr, QrKind};
use crate::search::catalog::{find_glyph, GlyphGroup, GlyphItem, EMOJI_GROUPS, SYMBOL_GROUPS};
use crate::search::fuzzy::{match_score, normalize};
use crate::search::query::parse_search_query;
use crate::storage::classifier::{parse_css_color, ClipKind};
use crate::storage::db::{clamp_custom_title_draft, ClipRecord, ClipSummary, Database};
use crate::storage::image_lifecycle::ImageLifecycle;
use crate::storage::images::load_png_as_dib;
use crate::transform::{
    apply_transform_checked, is_valid_json, TransformError, TransformKind,
    MAX_JSON_PRETTY_OUTPUT_BYTES,
};
use crate::updater::{ReleaseInfo, CURRENT_VERSION};
use crate::win32::clipboard::{
    current_clipboard_seq, mark_capture_boundary, write_dib, write_dib_if_ready, write_files,
    write_sensitive_text, write_text, write_text_if_ready, ClipboardWriteOutcome,
};
use crate::win32::dcomp_backend;
use crate::win32::ocr::OcrLanguageInfo;
use crate::win32::paste::{capture_foreground_window, paste_into_window};
use crate::win32::privacy::friendly_app_name;
use crate::win32::service::{
    bump_history_gen, bump_privacy_gen, current_capture_epoch, current_pause_snapshot,
    current_pause_state, format_local_hhmm, is_recording_paused, now_unix_secs,
    reconcile_pause_after_safe_mode_exit, set_pause_state, HotkeyError, HotkeyErrorKind,
    PauseChangeSource, ServiceHandle,
};
use crate::win32::system::{
    is_running_elevated, is_window_elevated, read_reduce_motion, read_system_accent,
    read_system_dark_mode,
};
use crate::win32::window::{
    apply_dwm_appearance, configure_popup_window, hide_popup, position_and_show_popup,
};
use crate::{
    AppWindow, CategoryTabData, ClipRowData, GlyphCellData, GlyphRowData, OcrLanguageOption,
    PreviewData, Theme,
};

use slint::{Color, ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct SectionState {
    pub query: String,
    pub filter: String,
    pub selected_index: usize,
    pub scroll_y: f32,
}

impl SectionState {
    pub fn fresh() -> Self {
        Self {
            query: String::new(),
            filter: "all".to_string(),
            selected_index: 0,
            scroll_y: 0.0,
        }
    }
}

pub struct PickerEntry {
    pub glyph: &'static GlyphItem,
    pub group_index: usize,
    pub row_index: usize,
    pub col_index: usize,
    pub is_kaomoji_row: bool,
}

pub struct LruThumbCache {
    order: VecDeque<String>,
    map: HashMap<String, Image>,
    cap: usize,
}

impl LruThumbCache {
    pub fn new(cap: usize) -> Self {
        Self {
            order: VecDeque::with_capacity(cap),
            map: HashMap::with_capacity(cap),
            cap: cap.max(1),
        }
    }

    pub fn get_or_load(&mut self, path: &str) -> Option<Image> {
        if let Some(img) = self.map.get(path).cloned() {
            if let Some(pos) = self.order.iter().position(|k| k == path) {
                self.order.remove(pos);
            }
            self.order.push_back(path.to_string());
            return Some(img);
        }
        let img = Image::load_from_path(Path::new(path)).ok()?;
        if self.map.len() >= self.cap
            && let Some(oldest) = self.order.pop_front()
        {
            self.map.remove(&oldest);
        }
        let key = path.to_string();
        self.order.push_back(key.clone());
        self.map.insert(key, img.clone());
        Some(img)
    }

    pub fn trim_to(&mut self, max_keep: usize) {
        while self.map.len() > max_keep {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.map.clear();
    }
}

/// Strictly parses a 64-bit SQLite clip ID from the Slint UI without narrowing to `i32`
/// and without falling back to `selected_index` (R3-03).
pub fn parse_context_clip_id(raw: &str) -> Option<i64> {
    raw.trim().parse::<i64>().ok().filter(|&id| id > 0)
}

/// Filters queued async paste notifications so stale PNG/paste feedback from an earlier
/// paste generation or an earlier external clipboard sequence is discarded after any newer
/// in-app copy/paste or external copy (R4-07).
pub fn latest_current_paste_feedback(
    drained: Vec<PasteFeedback>,
    current_paste_seq: u64,
    current_clip_seq: u32,
) -> Option<PasteFeedback> {
    drained.into_iter().rfind(|fb| {
        fb.paste_seq == current_paste_seq && fb.expected_clip_seq == current_clip_seq
    })
}

/// Two-phase commit for settings backed by Windows OS/registry state (R4-08):
/// 1. Saves `config.toml` FIRST so a disk write failure NEVER mutates Windows registry.
/// 2. Applies the OS/registry mutation; if that fails, rolls back `config.toml` to `prev`.
pub fn apply_config_then_os_effect<T>(
    persist: impl Fn(&T) -> std::io::Result<()>,
    apply_os: impl FnOnce() -> bool,
    prev: &T,
    next: &T,
) -> Result<(), bool> {
    if persist(next).is_err() {
        return Err(false); // config save failed; OS untouched
    }
    if apply_os() {
        return Ok(());
    }
    let _ = persist(prev);
    Err(true) // OS mutation failed; config rolled back
}

/// Core Undo restore transition shared with unit tests (R3-05, R4-06).
/// Restores `pending_undo` into SQLite BEFORE clearing `ImageLifecycle` protection inside
/// one DB lock; on failure, preserves BOTH `pending_undo` and PNG protection so the user
/// can retry Undo without losing the record or its image files.
fn restore_pending_undo_inner(
    pending_undo: &mut Option<ClipRecord>,
    db: &Mutex<Database>,
    lifecycle: &ImageLifecycle,
) -> Option<Result<i64, String>> {
    let rec = pending_undo.as_ref()?.clone();
    match db.lock() {
        Ok(d) => match d.restore_record(&rec) {
            Ok(restored_id) => {
                lifecycle.set_pending_undo(None);
                *pending_undo = None;
                Some(Ok(restored_id))
            }
            Err(err) => Some(Err(err.to_string())),
        },
        Err(_) => Some(Err("database lock poisoned".to_string())),
    }
}

fn push_paste_feedback_if_current(
    mailbox: &PasteErrorMailbox,
    paste_seq_ref: &AtomicU64,
    feedback: PasteFeedback,
    weak: slint::Weak<AppWindow>,
) {
    if paste_seq_ref.load(Ordering::SeqCst) != feedback.paste_seq
        || current_clipboard_seq() != feedback.expected_clip_seq
    {
        return;
    }
    if let Ok(mut q) = mailbox.lock() {
        q.push_back(feedback);
    }
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = weak.upgrade() {
            app.invoke_section_changed("__paste_error".into());
        }
    });
}

/// Applies `state` to `cfg` in RAM unconditionally, then attempts atomic persistence.
/// If saving to disk fails, keeps `state` applied in RAM and returns `false` so the caller
/// can warn the user that the pause state may not persist across restart.
pub fn persist_pause_state_to_config(
    cfg: &mut Config,
    state: PauseState,
    safe_mode: bool,
    persist: impl FnOnce(&Config) -> std::io::Result<()>,
) -> bool {
    cfg.set_persisted_pause_state(state);
    let mut candidate = cfg.clone();
    if safe_mode {
        candidate.needs_privacy_confirmation = true;
    }
    persist(&candidate).is_ok()
}

/// Filters and ranks `all_records` using structured search operators (`app:`, `type:`,
/// `is:pinned`, `is:json`), the UI type dropdown filter, and optional SQLite Deep Search.
/// Structured filters apply to Deep Search results as well, and `deep_search` is skipped
/// completely when free text is empty (filter-only queries).
pub fn filter_clip_summaries(
    all_records: &[ClipSummary],
    only_pinned: bool,
    ui_type_filter: &str,
    raw_query: &str,
    mut deep_search: impl FnMut(&str) -> std::collections::HashSet<i64>,
) -> Vec<ClipSummary> {
    let parsed = parse_search_query(raw_query);
    let deep_hits = if parsed.should_run_deep_search(ui_type_filter) {
        deep_search(&parsed.free_text)
    } else {
        std::collections::HashSet::new()
    };

    let mut matches: Vec<(usize, usize, ClipSummary)> = all_records
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            (!only_pinned || r.pinned)
                && (ui_type_filter == "all" || r.kind.as_str() == ui_type_filter)
                && parsed.matches_summary(r)
        })
        .filter_map(|(order, r)| {
            if !parsed.has_free_text() {
                return Some((0, order, r.clone()));
            }
            let hay = match r.kind {
                ClipKind::Image => format!(
                    "{} {} {}x{}",
                    crate::i18n::IMAGE_TERMS,
                    r.source_app, r.image_width, r.image_height
                ),
                _ => format!(
                    "{} {} {}",
                    r.plain_preview(),
                    r.source_app,
                    r.language.as_deref().unwrap_or("")
                ),
            };
            let visible_title = r.visible_custom_title();
            let title_score = visible_title.and_then(|t| match_score(t, &parsed.free_text));
            let content_score = match_score(&hay, &parsed.free_text);
            let combined_score = if title_score.is_none() && content_score.is_none() {
                visible_title.and_then(|t| {
                    let combined = format!("{t} {hay}");
                    match_score(&combined, &parsed.free_text)
                })
            } else {
                None
            };
            let best_score = title_score
                .into_iter()
                .chain(content_score)
                .chain(combined_score)
                .min();
            if let Some(score) = best_score {
                Some((score, order, r.clone()))
            } else if deep_hits.contains(&r.id) {
                Some((2, order, r.clone()))
            } else {
                None
            }
        })
        .collect();

    if parsed.has_free_text() {
        matches.sort_by_key(|(score, order, _)| (*score, *order));
    }

    matches.into_iter().map(|(_, _, r)| r).collect()
}

pub const MAIN_HOTKEY_PRESETS: [&str; 4] = ["Win+V", "Alt+V", "Ctrl+Shift+V", "Ctrl+`"];

pub fn is_valid_hotkey_preset(spec: &str) -> bool {
    MAIN_HOTKEY_PRESETS.contains(&spec)
}

pub fn format_hotkey_error(lang: Language, hotkey: &str, err: &HotkeyError) -> String {
    let text = lang.text();
    let code = err
        .win32_code
        .map_or_else(|| "?".to_string(), |c| c.to_string());
    match err.kind {
        HotkeyErrorKind::AlreadyRegistered => {
            crate::i18n::format(text.hotkey_in_use, &[("hotkey", &hotkey)])
        }
        HotkeyErrorKind::AccessDenied => crate::i18n::format(
            text.hotkey_access_denied,
            &[("hotkey", &hotkey), ("code", &code)],
        ),
        HotkeyErrorKind::HookInstallFailed => crate::i18n::format(
            text.hotkey_hook_failed,
            &[("hotkey", &hotkey), ("code", &code)],
        ),
        HotkeyErrorKind::InvalidHotkey => {
            crate::i18n::format(text.hotkey_invalid, &[("hotkey", &hotkey)])
        }
        HotkeyErrorKind::Win32Error => crate::i18n::format(
            text.hotkey_register_failed,
            &[("hotkey", &hotkey), ("code", &code)],
        ),
    }
}

pub fn safe_mode_confirm_notice(lang: Language, state: PauseState) -> String {
    match state {
        PauseState::Recording => lang.text().settings_confirmed.to_string(),
        PauseState::Indefinite => lang.text().recording_paused.to_string(),
        PauseState::Until(until) => {
            let hhmm = format_local_hhmm(until);
            crate::i18n::format(lang.text().recording_paused_until, &[("time", &hhmm)])
        }
    }
}

pub fn pause_persist_failed_message(lang: Language, state: PauseState) -> &'static str {
    if state.is_paused() {
        lang.text().pause_persist_failed
    } else {
        lang.text().resume_persist_failed
    }
}

pub fn next_emoji_toggle_target(persisted: bool, pending: Option<(u64, bool)>) -> bool {
    let current = pending.map_or(persisted, |(_, target)| target);
    !current
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTimeoutAction {
    Hide,
    RestoreUndoToast,
}

pub fn resolve_notice_timeout(has_pending_undo: bool) -> NoticeTimeoutAction {
    if has_pending_undo {
        NoticeTimeoutAction::RestoreUndoToast
    } else {
        NoticeTimeoutAction::Hide
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyTxPhase {
    Staging,
    Committing,
    Aborting,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingHotkeyTx {
    pub req_id: u64,
    pub target: String,
    pub previous: String,
    pub phase: HotkeyTxPhase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MainCommitResolution {
    Ignored,
    ConfirmedActive,
    FailedCommit {
        hotkey: String,
        rollback_to: Option<String>,
        active_hotkey: Option<String>,
        was_pending: bool,
    },
}

/// Pure transition for `HotkeyUiEvent::MainCommitted` so commit confirmation, commit
/// failure (with rollback target + true Win32 active hotkey), stale `req_id` filtering,
/// and late commit arrivals after timeout are deterministically verified.
#[allow(clippy::too_many_arguments)]
pub fn apply_main_commit_event(
    pending_tx: &mut Option<PendingHotkeyTx>,
    main_hotkey_active: &mut bool,
    configured_hotkey: &str,
    latest_req_id: u64,
    req_id: u64,
    hotkey: &str,
    committed: bool,
    active_hotkey: Option<&str>,
) -> MainCommitResolution {
    if pending_tx
        .as_ref()
        .is_some_and(|tx| tx.req_id == req_id && tx.phase == HotkeyTxPhase::Committing)
    {
        let tx = pending_tx.take().unwrap();
        if committed {
            *main_hotkey_active = true;
            MainCommitResolution::ConfirmedActive
        } else {
            *main_hotkey_active = active_hotkey == Some(tx.previous.as_str());
            MainCommitResolution::FailedCommit {
                hotkey: hotkey.to_string(),
                rollback_to: Some(tx.previous),
                active_hotkey: active_hotkey.map(str::to_string),
                was_pending: true,
            }
        }
    } else if pending_tx.is_none() && req_id == latest_req_id && configured_hotkey == hotkey {
        if committed {
            *main_hotkey_active = true;
            MainCommitResolution::ConfirmedActive
        } else if *main_hotkey_active {
            *main_hotkey_active = active_hotkey == Some(configured_hotkey);
            MainCommitResolution::FailedCommit {
                hotkey: hotkey.to_string(),
                rollback_to: None,
                active_hotkey: active_hotkey.map(str::to_string),
                was_pending: false,
            }
        } else {
            MainCommitResolution::Ignored
        }
    } else {
        MainCommitResolution::Ignored
    }
}

/// Late `MainAborted` notifications after a timeout are only applied if no newer hotkey
/// transaction has superseded `req_id`.
pub fn should_apply_late_main_abort(
    pending_tx_is_none: bool,
    req_id: u64,
    latest_req_id: u64,
    restore_failed: bool,
) -> bool {
    pending_tx_is_none && req_id == latest_req_id && restore_failed
}

pub struct Controller {
    pub config: Config,
    pub db: Arc<Mutex<Database>>,
    pub service: ServiceHandle,
    pub policy: RuntimePolicy,
    pub lifecycle: ImageLifecycle,
    pub paste_error_mailbox: PasteErrorMailbox,
    pub qr_mailbox: QrMailbox,
    pub qr_worker: QrWorkerHandle,

    pub hwnd: isize,
    pub prev_hwnd: isize,
    pub popup_visible: bool,
    pub paused: bool,

    pub section: String,
    pub views: HashMap<String, SectionState>,
    pub all_records: Vec<ClipSummary>,
    pub shown_clips: Vec<ClipSummary>,
    pub clip_y_offsets: Vec<f32>,
    pub clips_total_h: f32,
    pub virt_start: usize,
    pub virt_end: usize,
    pub shown_glyphs: Vec<PickerEntry>,
    pub picker_group_offsets: Vec<f32>,
    pub preview_item: Option<ClipRecord>,
    pub preview_qr: Option<(i64, DecodedQr)>,
    pub editor_original_text: String,
    pub editor_user_edited: bool,
    pub editor_ocr_clip_id: Option<i64>,
    pub editor_ocr_image_path: Option<std::path::PathBuf>,
    pub editor_ocr_lang_tag: String,
    pub editor_ocr_installed: Vec<OcrLanguageInfo>,
    pub pending_focus_clip_id: Option<i64>,

    pub pending_undo: Option<ClipRecord>,
    pub pending_paste_error: Option<(PasteFeedback, Instant)>,
    pub thumb_cache: LruThumbCache,
    pub latest_release: Option<ReleaseInfo>,
    pub draft_limit: Option<usize>,
    pub draft_days: Option<u32>,
    pub ocr_seq: u64,
    pub qr_seq: Arc<AtomicU64>,
    pub transform_seq: u64,
    pub paste_seq: Arc<AtomicU64>,
    pub hotkey_tx_seq: u64,
    pub pending_hotkey_tx: Option<PendingHotkeyTx>,
    pub main_hotkey_active: bool,
    pub emoji_tx_seq: u64,
    pub pending_emoji_tx: Option<(u64, bool)>,

    pub notice_timer: Timer,
    pub undo_timer: Timer,
    pub focus_timer: Timer,
    pub trim_timer: Timer,
    pub hotkey_timeout_timer: Timer,
}

impl Controller {
    pub fn new(
        config: Config,
        db: Arc<Mutex<Database>>,
        service: ServiceHandle,
        policy: RuntimePolicy,
        lifecycle: ImageLifecycle,
        paste_error_mailbox: PasteErrorMailbox,
        qr_mailbox: QrMailbox,
    ) -> Self {
        let mut views = HashMap::new();
        for s in ["history", "pinned", "emoji", "symbols"] {
            views.insert(s.to_string(), SectionState::fresh());
        }
        let all_records = db
            .lock()
            .ok()
            .and_then(|d| d.list_summaries().ok())
            .unwrap_or_default();

        Self {
            config,
            db,
            service,
            policy,
            lifecycle,
            paste_error_mailbox,
            qr_mailbox,
            qr_worker: Arc::new(Mutex::new(QrWorkerState::default())),
            hwnd: 0,
            prev_hwnd: 0,
            popup_visible: false,
            paused: is_recording_paused(),
            section: "history".to_string(),
            views,
            all_records,
            shown_clips: Vec::new(),
            clip_y_offsets: Vec::new(),
            clips_total_h: 0.0,
            virt_start: 0,
            virt_end: 0,
            shown_glyphs: Vec::new(),
            picker_group_offsets: Vec::new(),
            preview_item: None,
            preview_qr: None,
            editor_original_text: String::new(),
            editor_user_edited: false,
            editor_ocr_clip_id: None,
            editor_ocr_image_path: None,
            editor_ocr_lang_tag: String::new(),
            editor_ocr_installed: Vec::new(),
            pending_focus_clip_id: None,
            pending_undo: None,
            pending_paste_error: None,
            thumb_cache: LruThumbCache::new(64),
            latest_release: None,
            draft_limit: None,
            draft_days: None,
            ocr_seq: 0,
            qr_seq: Arc::new(AtomicU64::new(0)),
            transform_seq: 0,
            paste_seq: Arc::new(AtomicU64::new(0)),
            hotkey_tx_seq: 0,
            pending_hotkey_tx: None,
            main_hotkey_active: true,
            emoji_tx_seq: 0,
            pending_emoji_tx: None,
            notice_timer: Timer::default(),
            undo_timer: Timer::default(),
            focus_timer: Timer::default(),
            trim_timer: Timer::default(),
            hotkey_timeout_timer: Timer::default(),
        }
    }

    /// Atomically expires any existing Undo record, deletes `id` from SQLite, and
    /// registers the deleted record as protected in `ImageLifecycle` inside ONE DB lock
    /// so no concurrent worker can unlink its PNG in the handoff window (R3-05).
    pub fn delete_clip_for_undo(&mut self, id: i64) -> Option<ClipRecord> {
        let prev_undo = self.pending_undo.take();
        let deleted = if let Ok(d) = self.db.lock() {
            if let Some(old) = prev_undo {
                self.lifecycle.set_pending_undo(None);
                let protected = self.lifecycle.protected_filenames();
                d.cleanup_image_files_if_unreferenced_with_protected(&old, &protected);
            }
            let rec = d.delete_by_id(id).ok().flatten();
            if let Some(ref r) = rec {
                self.lifecycle.set_pending_undo(Some(r));
            }
            rec
        } else {
            self.pending_undo = prev_undo;
            return None;
        };
        self.pending_undo = deleted.clone();
        if deleted.is_some() && self.pending_focus_clip_id == Some(id) {
            self.pending_focus_clip_id = None;
        }
        deleted
    }

    /// Atomically restores `pending_undo` back into SQLite BEFORE clearing its
    /// `ImageLifecycle` protection inside ONE DB lock (R3-05).
    /// On failure, preserves BOTH `self.pending_undo` and `ImageLifecycle` protection so
    /// the deleted record and its PNG are not lost and the user can retry Undo (R4-06).
    pub fn restore_pending_undo(&mut self) -> Option<Result<i64, String>> {
        let res = restore_pending_undo_inner(&mut self.pending_undo, &self.db, &self.lifecycle);
        if matches!(res, Some(Ok(_))) {
            self.undo_timer.stop();
        }
        res
    }

    /// Atomically clears `pending_undo` protection and deletes its PNG files if
    /// unreferenced by SQLite and other active workers inside ONE DB lock (R3-05).
    pub fn expire_pending_undo(&mut self) {
        self.undo_timer.stop();
        if let Some(old) = self.pending_undo.take() {
            if let Ok(d) = self.db.lock() {
                self.lifecycle.set_pending_undo(None);
                let protected = self.lifecycle.protected_filenames();
                d.cleanup_image_files_if_unreferenced_with_protected(&old, &protected);
            } else {
                self.lifecycle.set_pending_undo(None);
            }
        }
    }

    pub fn is_picker(&self) -> bool {
        self.section == "emoji" || self.section == "symbols"
    }

    pub fn view(&self) -> &SectionState {
        self.views.get(&self.section).expect("valid section state")
    }

    pub fn view_mut(&mut self) -> &mut SectionState {
        self.views
            .entry(self.section.clone())
            .or_insert_with(SectionState::fresh)
    }

    pub fn resolved_dark(&self) -> bool {
        match self.config.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => read_system_dark_mode(),
        }
    }

    pub fn apply_theme(&self, app: &AppWindow) {
        let dark = self.resolved_dark();
        let theme = app.global::<Theme>();
        theme.set_dark(dark);
        theme.set_reduce_motion(read_reduce_motion());

        let accent = match self.config.accent {
            AccentMode::Blue => theme.get_accent_blue(),
            AccentMode::Iris => theme.get_accent_iris(),
            AccentMode::Mint => theme.get_accent_mint(),
            AccentMode::Rose => theme.get_accent_rose(),
            AccentMode::Auto => {
                if let Some((r, g, b)) = read_system_accent(dark) {
                    Color::from_rgb_u8(r, g, b)
                } else {
                    theme.get_accent_blue()
                }
            }
        };
        theme.set_accent(accent);
        theme.set_on_accent(if dark {
            Color::from_rgb_u8(0x0f, 0x20, 0x33)
        } else {
            Color::from_rgb_u8(0xff, 0xff, 0xff)
        });

        crate::i18n::apply(app, self.config.lang);
        app.set_material(self.config.material.as_str().into());

        if self.hwnd != 0 {
            apply_dwm_appearance(self.hwnd, dark, self.config.material);
        }
    }

    fn publish_policy_locked(&self, safe_mode: bool) {
        if self.policy.publish_from_config(&self.config, safe_mode) {
            bump_privacy_gen();
        }
    }

    pub fn next_paste_seq(&mut self) -> u64 {
        self.pending_paste_error = None;
        self.paste_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Atomically persists an explicit user setting via `Config::save_explicit()`.
    /// Never claims success or mutates `self.config` when the disk write fails (R3-01).
    /// While in Safe Mode, preserves `needs_privacy_confirmation = true` so the user's
    /// explicit edits (e.g. adding `notepad.exe` to exclusions) persist across restart
    /// while clipboard capture stays paused until explicit confirmation.
    pub fn commit_config_change(
        &mut self,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
        mutate: impl FnOnce(&mut Config),
    ) -> bool {
        let mut candidate = self.config.clone();
        mutate(&mut candidate);
        if Config::is_safe_mode() {
            candidate.needs_privacy_confirmation = true;
        }
        if candidate.save_explicit().is_err() {
            self.sync_settings_props_light(app);
            let msg = self.config.lang.text().settings_save_failed;
            self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            return false;
        }
        self.config = candidate;
        let safe_mode = Config::is_safe_mode();
        if let Ok(_db_guard) = self.db.lock() {
            self.publish_policy_locked(safe_mode);
        } else {
            self.publish_policy_locked(safe_mode);
        }
        app.set_safe_mode(safe_mode);
        true
    }

    /// Persists `config.toml` FIRST before mutating Windows registry/OS state; if the OS
    /// mutation fails, rolls back `config.toml` so UI and Windows never diverge (R4-08).
    pub fn commit_config_with_os_effect(
        &mut self,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
        mutate: impl FnOnce(&mut Config),
        apply_os: impl FnOnce() -> bool,
        os_err: fn(&crate::i18n::Text) -> &'static str,
    ) -> bool {
        let mut prev = self.config.clone();
        let mut next = prev.clone();
        mutate(&mut next);
        if Config::is_safe_mode() {
            prev.needs_privacy_confirmation = true;
            next.needs_privacy_confirmation = true;
        }

        match apply_config_then_os_effect(|cfg| cfg.save_explicit(), apply_os, &prev, &next) {
            Ok(()) => {
                self.config = next;
                let safe_mode = Config::is_safe_mode();
                if let Ok(_db_guard) = self.db.lock() {
                    self.publish_policy_locked(safe_mode);
                } else {
                    self.publish_policy_locked(safe_mode);
                }
                app.set_safe_mode(safe_mode);
                true
            }
            Err(os_failed) => {
                self.sync_settings_props_light(app);
                let msg = if os_failed {
                    os_err(self.config.lang.text())
                } else {
                    self.config.lang.text().settings_save_failed
                };
                self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
                false
            }
        }
    }

    fn arm_hotkey_tx_timeout(
        &self,
        req_id: u64,
        weak: slint::Weak<AppWindow>,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.hotkey_timeout_timer.stop();
        let ctrl_weak = Rc::downgrade(ctrl_rc);
        self.hotkey_timeout_timer
            .start(TimerMode::SingleShot, Duration::from_secs(5), move || {
                if let (Some(app), Some(rc)) = (weak.upgrade(), ctrl_weak.upgrade()) {
                    let mut c = rc.borrow_mut();
                    if c.pending_hotkey_tx
                        .as_ref()
                        .is_some_and(|tx| tx.req_id == req_id)
                    {
                        let tx = c.pending_hotkey_tx.take().unwrap();
                        app.set_hotkey_busy(false);
                        match tx.phase {
                            HotkeyTxPhase::Staging => {
                                c.service.abort_main_hotkey(req_id, &tx.previous);
                            }
                            HotkeyTxPhase::Committing => {
                                c.main_hotkey_active = false;
                            }
                            HotkeyTxPhase::Aborting => {}
                        }
                        c.sync_settings_props_light(&app);
                        let msg = if tx.phase == HotkeyTxPhase::Aborting {
                            c.config.lang.text().settings_save_failed.to_string()
                        } else {
                            format_hotkey_error(
                                c.config.lang,
                                &tx.target,
                                &HotkeyError {
                                    kind: HotkeyErrorKind::Win32Error,
                                    win32_code: None,
                                },
                            )
                        };
                        c.show_notice(&app, &msg, true, false, app.as_weak(), &rc);
                    }
                }
            });
    }

    pub fn start_main_hotkey_switch(
        &mut self,
        target: &str,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        if self.pending_hotkey_tx.is_some() {
            return;
        }
        if !is_valid_hotkey_preset(target)
            || (target == self.config.hotkey && self.main_hotkey_active)
        {
            return;
        }
        let req_id = self.hotkey_tx_seq.wrapping_add(1).max(1);
        self.hotkey_tx_seq = req_id;
        let previous = self.config.hotkey.clone();
        self.pending_hotkey_tx = Some(PendingHotkeyTx {
            req_id,
            target: target.to_string(),
            previous: previous.clone(),
            phase: HotkeyTxPhase::Staging,
        });
        app.set_hotkey_busy(true);
        self.arm_hotkey_tx_timeout(req_id, app.as_weak(), ctrl_rc);
        self.service.stage_main_hotkey(req_id, target, &previous);
    }

    pub fn start_emoji_hotkey_toggle(&mut self, app: &AppWindow) {
        let next = next_emoji_toggle_target(self.config.replace_win_emoji, self.pending_emoji_tx);
        let req_id = self.emoji_tx_seq.wrapping_add(1).max(1);
        self.emoji_tx_seq = req_id;
        self.pending_emoji_tx = Some((req_id, next));
        app.set_pref_replace_win_emoji(next);
        self.service
            .reload_emoji_hotkeys(req_id, &self.config.emoji_hotkey, next);
    }

    pub fn handle_hotkey_ui_event(
        &mut self,
        ev: HotkeyUiEvent,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        match ev {
            HotkeyUiEvent::MainStaged {
                req_id,
                hotkey,
                previous,
                result,
                restore_error,
            } => {
                let matches = self.pending_hotkey_tx.as_ref().is_some_and(|tx| {
                    tx.req_id == req_id
                        && tx.target == hotkey
                        && tx.phase == HotkeyTxPhase::Staging
                });
                if !matches {
                    if result.is_ok() {
                        let current = self.config.hotkey.clone();
                        self.service.abort_main_hotkey(req_id, &current);
                    }
                    return;
                }
                self.hotkey_timeout_timer.stop();
                match result {
                    Err(err) => {
                        self.pending_hotkey_tx = None;
                        self.main_hotkey_active = restore_error.is_none();
                        app.set_hotkey_busy(false);
                        self.sync_settings_props_light(app);
                        let msg = if restore_error.is_some() {
                            crate::i18n::format(
                                self.config.lang.text().hotkey_restore_failed,
                                &[("hotkey", &hotkey), ("previous", &previous)],
                            )
                        } else {
                            format_hotkey_error(self.config.lang, &hotkey, &err)
                        };
                        self.show_notice(app, &msg, true, false, app.as_weak(), ctrl_rc);
                    }
                    Ok(()) => {
                        let mut candidate = self.config.clone();
                        candidate.hotkey = hotkey.clone();
                        if Config::is_safe_mode() {
                            candidate.needs_privacy_confirmation = true;
                        }
                        if candidate.save_explicit().is_ok() {
                            self.config = candidate;
                            if let Some(ref mut tx) = self.pending_hotkey_tx {
                                tx.phase = HotkeyTxPhase::Committing;
                            }
                            self.arm_hotkey_tx_timeout(req_id, app.as_weak(), ctrl_rc);
                            self.service.commit_main_hotkey(req_id, &hotkey);
                            self.sync_settings_props_light(app);
                        } else {
                            if let Some(ref mut tx) = self.pending_hotkey_tx {
                                tx.phase = HotkeyTxPhase::Aborting;
                            }
                            self.arm_hotkey_tx_timeout(req_id, app.as_weak(), ctrl_rc);
                            self.service.abort_main_hotkey(req_id, &previous);
                        }
                    }
                }
            }
            HotkeyUiEvent::MainCommitted {
                req_id,
                hotkey,
                committed,
                active_hotkey,
            } => {
                let resolution = apply_main_commit_event(
                    &mut self.pending_hotkey_tx,
                    &mut self.main_hotkey_active,
                    &self.config.hotkey,
                    self.hotkey_tx_seq,
                    req_id,
                    &hotkey,
                    committed,
                    active_hotkey.as_deref(),
                );
                match resolution {
                    MainCommitResolution::Ignored => {}
                    MainCommitResolution::ConfirmedActive => {
                        self.hotkey_timeout_timer.stop();
                        app.set_hotkey_busy(false);
                        self.sync_settings_props_light(app);
                    }
                    MainCommitResolution::FailedCommit {
                        hotkey,
                        rollback_to,
                        active_hotkey,
                        was_pending,
                    } => {
                        if was_pending {
                            self.hotkey_timeout_timer.stop();
                            app.set_hotkey_busy(false);
                        }
                        if let Some(prev) = rollback_to
                            && self.config.hotkey != prev
                        {
                            let mut rolled = self.config.clone();
                            rolled.hotkey = prev;
                            if Config::is_safe_mode() {
                                rolled.needs_privacy_confirmation = true;
                            }
                            if rolled.save_explicit().is_ok() {
                                self.config = rolled;
                            }
                        }
                        self.main_hotkey_active =
                            active_hotkey.as_deref() == Some(self.config.hotkey.as_str());
                        self.sync_settings_props_light(app);
                        let msg = format_hotkey_error(
                            self.config.lang,
                            &hotkey,
                            &HotkeyError {
                                kind: HotkeyErrorKind::Win32Error,
                                win32_code: None,
                            },
                        );
                        if self.popup_visible {
                            self.show_notice(app, &msg, true, false, app.as_weak(), ctrl_rc);
                        } else {
                            self.service.show_tray_notice("SparkClip", &msg, true);
                        }
                    }
                }
            }
            HotkeyUiEvent::MainAborted {
                req_id,
                previous,
                restore_result,
            } => {
                if self
                    .pending_hotkey_tx
                    .as_ref()
                    .is_some_and(|tx| tx.req_id == req_id)
                {
                    self.hotkey_timeout_timer.stop();
                    self.pending_hotkey_tx = None;
                    self.main_hotkey_active = restore_result.is_ok();
                    app.set_hotkey_busy(false);
                    self.sync_settings_props_light(app);
                    let msg = match restore_result {
                        Ok(()) => self.config.lang.text().settings_save_failed.to_string(),
                        Err(_) => crate::i18n::format(
                            self.config.lang.text().hotkey_save_restore_failed,
                            &[("previous", &previous)],
                        ),
                    };
                    self.show_notice(app, &msg, true, false, app.as_weak(), ctrl_rc);
                } else if should_apply_late_main_abort(
                    self.pending_hotkey_tx.is_none(),
                    req_id,
                    self.hotkey_tx_seq,
                    restore_result.is_err(),
                ) {
                    // Never silently drop a late restore failure for the latest timed-out tx,
                    // while strictly ignoring stale aborts superseded by a newer transaction.
                    self.main_hotkey_active = false;
                    let msg = crate::i18n::format(
                        self.config.lang.text().hotkey_save_restore_failed,
                        &[("previous", &previous)],
                    );
                    if self.popup_visible {
                        self.show_notice(app, &msg, true, false, app.as_weak(), ctrl_rc);
                    } else {
                        self.service.show_tray_notice("SparkClip", &msg, true);
                    }
                }
            }
            HotkeyUiEvent::StartupFailed { hotkey, error } => {
                self.main_hotkey_active = false;
                let msg = format_hotkey_error(self.config.lang, &hotkey, &error);
                if self.popup_visible {
                    self.show_notice(app, &msg, true, false, app.as_weak(), ctrl_rc);
                } else {
                    self.service.show_tray_notice("SparkClip", &msg, true);
                }
            }
            HotkeyUiEvent::EmojiApplied {
                req_id,
                replace_win_emoji,
                result,
            } => {
                if req_id == 0 {
                    if let Err(error) = result {
                        let code = error
                            .win32_code
                            .map_or_else(|| "?".to_string(), |c| c.to_string());
                        let msg = crate::i18n::format(
                            self.config.lang.text().emoji_hook_failed,
                            &[("code", &code)],
                        );
                        if self.popup_visible {
                            self.show_notice(app, &msg, true, false, app.as_weak(), ctrl_rc);
                        } else {
                            self.service.show_tray_notice("SparkClip", &msg, true);
                        }
                    }
                    return;
                }
                if self.pending_emoji_tx != Some((req_id, replace_win_emoji)) {
                    return;
                }
                self.pending_emoji_tx = None;
                match result {
                    Ok(()) => {
                        if self.commit_config_change(app, ctrl_rc, |cfg| {
                            cfg.replace_win_emoji = replace_win_emoji;
                        }) {
                            let msg = if replace_win_emoji {
                                self.config.lang.text().emoji_hotkeys_enabled
                            } else {
                                self.config.lang.text().emoji_hotkeys_restored
                            };
                            self.show_notice(app, msg, false, false, app.as_weak(), ctrl_rc);
                            self.sync_settings_props_light(app);
                        } else {
                            // Config save failed: roll back Win32 emoji registration to persisted value.
                            self.service.reload_emoji_hotkeys(
                                0,
                                &self.config.emoji_hotkey,
                                self.config.replace_win_emoji,
                            );
                        }
                    }
                    Err(error) => {
                        self.sync_settings_props_light(app);
                        let code = error
                            .win32_code
                            .map_or_else(|| "?".to_string(), |c| c.to_string());
                        let msg = crate::i18n::format(
                            self.config.lang.text().emoji_hook_failed,
                            &[("code", &code)],
                        );
                        self.show_notice(app, &msg, true, false, app.as_weak(), ctrl_rc);
                    }
                }
            }
        }
    }

    pub fn sync_settings_props(&self, app: &AppWindow) {
        self.sync_settings_props_inner(app, true);
    }

    pub fn sync_settings_props_light(&self, app: &AppWindow) {
        self.sync_settings_props_inner(app, false);
    }

    fn sync_settings_props_inner(&self, app: &AppWindow, include_disk_size: bool) {
        app.set_pref_hotkey(self.config.hotkey.clone().into());
        app.set_hotkey_busy(self.pending_hotkey_tx.is_some());
        app.set_pref_position(self.config.position.as_str().into());
        app.set_pref_startup(self.config.startup);
        app.set_pref_elevated_mode(self.config.elevated_mode);
        app.set_pref_disable_win_clip(self.config.disable_win_clipboard);
        app.set_pref_replace_win_emoji(
            self.pending_emoji_tx
                .map_or(self.config.replace_win_emoji, |(_, next)| next),
        );
        app.set_pref_theme(self.config.theme.as_str().into());
        app.set_pref_material(self.config.material.as_str().into());
        app.set_pref_accent(self.config.accent.as_str().into());
        app.set_pref_limit(self.draft_limit.unwrap_or(self.config.history_limit) as i32);
        app.set_pref_days(self.draft_days.unwrap_or(self.config.retention_days) as i32);
        app.set_pref_move_to_top(self.config.move_to_top_on_use.as_str().into());
        app.set_pref_passwords(self.config.ignore_passwords);
        app.set_pref_check_updates(self.config.check_updates);
        app.set_current_version(CURRENT_VERSION.into());
        app.set_has_crash_log(diagnostics::has_crash_log());
        app.set_safe_mode(Config::is_safe_mode());
        if let Some(ref rel) = self.latest_release {
            app.set_update_available(true);
            app.set_latest_version(rel.version.clone().into());
            let notes = if rel.changelog.is_empty() {
                self.config.lang.text().update_default_notes
            } else {
                &rel.changelog
            };
            app.set_update_changelog(notes.into());
        } else {
            app.set_update_available(false);
            app.set_latest_version(SharedString::default());
        }

        let excl: Vec<SharedString> = self
            .config
            .excluded_apps
            .iter()
            .map(|s| SharedString::from(s.as_str()))
            .collect();
        app.set_excluded_apps(ModelRc::new(VecModel::from(excl)));

        let unpinned = self.all_records.iter().filter(|r| !r.pinned).count();
        app.set_has_unpinned(unpinned > 0);
        app.set_unpinned_count(unpinned as i32);

        if include_disk_size {
            let bytes = self.db.lock().map(|d| d.storage_bytes()).unwrap_or(0);
            let size_str = format_size(bytes, self.config.lang);
            let count_str = self.config.lang.counts().items.format(self.all_records.len());
            app.set_db_summary(format!("{size_str} · {count_str}").into());
        }
    }

    pub fn sync_selected_clip_meta(&self, app: &AppWindow) {
        if let Some(rec) = self.shown_clips.get(self.view().selected_index) {
            app.set_selected_clip_id(rec.id.to_string().into());
            app.set_selected_clip_kind(rec.kind.as_str().into());
            app.set_selected_clip_is_json(rec.is_json);
            app.set_selected_clip_pinned(rec.pinned);
        } else {
            app.set_selected_clip_id(SharedString::default());
            app.set_selected_clip_kind(SharedString::default());
            app.set_selected_clip_is_json(false);
            app.set_selected_clip_pinned(false);
        }
    }

    pub fn apply_pending_retention_prune(
        &mut self,
        app: &AppWindow,
        ctrl_rc: Option<&Rc<RefCell<Controller>>>,
    ) {
        let next_limit = self.draft_limit.take();
        let next_days = self.draft_days.take();
        if next_limit.is_none() && next_days.is_none() {
            return;
        }
        let mut candidate = self.config.clone();
        if let Some(l) = next_limit {
            candidate.history_limit = l;
        }
        if let Some(d) = next_days {
            candidate.retention_days = d;
        }
        if Config::is_safe_mode() {
            candidate.needs_privacy_confirmation = true;
        }
        // Only apply destructive pruning if persisting the new config atomically succeeds!
        if candidate.save_explicit().is_err() {
            self.sync_settings_props_light(app);
            if let Some(rc) = ctrl_rc {
                let msg = self.config.lang.text().settings_save_failed;
                self.show_notice(app, msg, true, false, app.as_weak(), rc);
            }
            return;
        }
        self.config = candidate;
        let safe_mode = Config::is_safe_mode();
        app.set_safe_mode(safe_mode);
        if let Ok(d) = self.db.lock() {
            // Publish updated limits & safe-mode state atomically INSIDE the DB lock (R3-02).
            self.publish_policy_locked(safe_mode);
            if !safe_mode {
                let protected = self.lifecycle.protected_filenames();
                let _ = d.prune_with_protected(
                    self.config.history_limit,
                    self.config.retention_days,
                    &protected,
                );
            }
        }
        self.reload_from_db();
        self.sync_settings_props(app);
    }

    pub fn sync_pause_ui(&mut self, app: &AppWindow) {
        let state = current_pause_state();
        self.paused = state.is_paused();
        app.set_paused(self.paused);
        app.set_safe_mode(Config::is_safe_mode());
        let (banner, menu_label) = match state {
            PauseState::Until(until) => {
                let hhmm = format_local_hhmm(until);
                let text = self.config.lang.text();
                (
                    crate::i18n::format(text.recording_paused_until, &[("time", &hhmm)]),
                    crate::i18n::format(text.tray_paused_until, &[("time", &hhmm)]),
                )
            }
            PauseState::Recording | PauseState::Indefinite => (String::new(), String::new()),
        };
        app.set_pause_banner_text(banner.into());
        app.set_pause_until_label(menu_label.into());
    }

    /// Surfaces the Safe Mode warning banner & toast without ever hiding an open popup
    /// or confirming Safe Mode (used by both tray `MENU_RESUME` and UI Resume — R4-01).
    pub fn show_safe_mode_warning(
        &mut self,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        if !self.popup_visible {
            self.open_popup(app, "history", ctrl_rc);
        } else {
            app.set_active_overlay(SharedString::default());
            if app.get_page().as_str() != "list" {
                app.set_page("list".into());
                self.render_current_section(app);
            }
        }
        self.sync_pause_ui(app);
        let msg = self.config.lang.text().safe_mode_review;
        self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
    }

    /// Unified UI entry point for setting timed pause, indefinite pause, or resuming.
    /// Never confirms Safe Mode: attempting normal Resume while in Safe Mode shows the warning
    /// banner instead so the user must explicitly confirm privacy settings (R4-01).
    /// If saving to disk fails, keeps the pause applied in RAM and warns the user.
    pub fn apply_user_pause_state(
        &mut self,
        target: PauseState,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        if !target.is_paused() && Config::is_safe_mode() {
            self.show_safe_mode_warning(app, ctrl_rc);
            return;
        }

        let prev = current_pause_state();
        let effect = set_pause_state(target);
        self.service.sync_pause_timer();
        self.sync_pause_ui(app);

        let saved = persist_pause_state_to_config(
            &mut self.config,
            effect.state,
            Config::is_safe_mode(),
            |cfg| cfg.save_explicit(),
        );

        if !saved {
            let msg = pause_persist_failed_message(self.config.lang, effect.state);
            self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            return;
        }

        if self.is_picker() || !effect.state.is_paused() || prev == effect.state {
            let msg = match effect.state {
                PauseState::Recording => self.config.lang.text().recording_resumed.to_string(),
                PauseState::Indefinite => self.config.lang.text().recording_paused.to_string(),
                PauseState::Until(until) => {
                    let hhmm = format_local_hhmm(until);
                    crate::i18n::format(
                        self.config.lang.text().recording_paused_until,
                        &[("time", &hhmm)],
                    )
                }
            };
            self.show_notice(app, &msg, false, false, app.as_weak(), ctrl_rc);
        }
    }

    /// Handles pause transitions originating from the Win32 service (tray menu or auto-resume timer).
    pub fn handle_pause_ui_event(
        &mut self,
        ev: PauseUiEvent,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        let current = current_pause_snapshot();
        self.sync_pause_ui(app);
        if ev.seq != current.seq {
            return;
        }
        match ev.source {
            PauseChangeSource::ClockSync => {
                // Local wall-clock / timezone changed: sync_pause_ui above already refreshed HH:MM.
            }
            PauseChangeSource::TimerAutoResume => {
                // Auto-resume quietly: persist without intrusive notification or Safe Mode overwrite.
                self.config.set_persisted_pause_state(ev.state);
                let _ = self.config.save_implicit();
            }
            PauseChangeSource::Tray => {
                let saved = persist_pause_state_to_config(
                    &mut self.config,
                    ev.state,
                    Config::is_safe_mode(),
                    |cfg| cfg.save_explicit(),
                );
                if !saved {
                    let msg = pause_persist_failed_message(self.config.lang, ev.state);
                    if self.popup_visible {
                        self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
                    } else {
                        self.service.show_tray_notice("SparkClip", msg, true);
                    }
                }
            }
            PauseChangeSource::TimerArmFailed => {
                // Persist degraded PauseState::Indefinite so restart/wake can never
                // unexpectedly auto-resume from a stale `Until` timestamp on disk.
                let _ = persist_pause_state_to_config(
                    &mut self.config,
                    ev.state,
                    Config::is_safe_mode(),
                    |cfg| cfg.save_explicit(),
                );
                let msg = self.config.lang.text().pause_timer_failed;
                if self.popup_visible {
                    self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
                } else {
                    self.service.show_tray_notice("SparkClip", msg, true);
                }
            }
        }
    }

    /// Explicit Safe Mode confirmation — wired ONLY to the visible Safe Mode warning banner
    /// so it can never be triggered accidentally from a normal Resume menu item (R4-01).
    pub fn confirm_safe_mode_recording(
        &mut self,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        if !Config::is_safe_mode() {
            return;
        }
        // Build an atomic candidate so failed disk writes NEVER mutate self.config or drop drafts.
        let mut candidate = self.config.clone();
        if let Some(l) = self.draft_limit {
            candidate.history_limit = l;
        }
        if let Some(d) = self.draft_days {
            candidate.retention_days = d;
        }
        let (_, expired_while_safe) =
            resolve_startup_pause_state(current_pause_state(), now_unix_secs());
        if expired_while_safe {
            candidate.set_persisted_pause_state(PauseState::Recording);
        }
        if candidate.confirm_safe_mode().is_err() {
            let msg = self.config.lang.text().settings_save_failed;
            self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            return;
        }
        self.config = candidate;
        self.draft_limit = None;
        self.draft_days = None;

        // Preserve privacy boundary for anything copied while Safe Mode was active,
        // resolve any timed pause that expired during Safe Mode, and re-arm any still-future
        // timed pause whose timer was cleared while Safe Mode was active.
        let pause_effect = reconcile_pause_after_safe_mode_exit();

        let mut pruned = false;
        if let Ok(d) = self.db.lock() {
            self.publish_policy_locked(false);
            if self.config.history_limit > 0 || self.config.retention_days > 0 {
                let protected = self.lifecycle.protected_filenames();
                pruned = d
                    .prune_with_protected(
                        self.config.history_limit,
                        self.config.retention_days,
                        &protected,
                    )
                    .map(|n| n > 0)
                    .unwrap_or(false);
            }
        } else {
            self.publish_policy_locked(false);
        }
        self.service.sync_pause_timer();
        self.sync_pause_ui(app);
        if pruned {
            self.reload_from_db();
            self.render_current_section(app);
            self.sync_settings_props(app);
        } else {
            self.sync_settings_props_light(app);
        }
        let msg = safe_mode_confirm_notice(self.config.lang, pause_effect.state);
        self.show_notice(app, &msg, false, false, app.as_weak(), ctrl_rc);
    }

    pub fn clear_unpinned_items(
        &mut self,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.cancel_pending_transform(app);
        let removed = self
            .db
            .lock()
            .ok()
            .and_then(|d| {
                // Snapshot clipboard sequence boundary & bump generation INSIDE the DB lock (R3-05, R3-07).
                mark_capture_boundary(current_clipboard_seq());
                bump_history_gen();
                let protected = self.lifecycle.protected_filenames();
                d.clear_unpinned_with_protected(&protected).ok()
            })
            .unwrap_or(0);
        self.thumb_cache.clear();
        self.reload_from_db();
        self.view_mut().selected_index = 0;
        self.view_mut().scroll_y = 0.0;
        app.set_list_scroll_y(0.0);
        self.render_current_section(app);
        self.sync_settings_props(app);
        let msg = crate::i18n::format(
            self.config.lang.text().items_removed,
            &[("count", &removed)],
        );
        self.show_notice(app, &msg, false, false, app.as_weak(), ctrl_rc);
        app.invoke_focus_search();
    }

    pub fn reload_from_db(&mut self) {
        if let Ok(db) = self.db.lock()
            && let Ok(rows) = db.list_summaries()
        {
            self.all_records = rows;
        }
    }

    pub fn load_full_record(&self, id: i64) -> Option<ClipRecord> {
        self.db
            .lock()
            .ok()
            .and_then(|d| d.get_by_id(id).ok())
            .flatten()
    }

    fn load_thumb(&mut self, path: &str) -> Option<Image> {
        self.thumb_cache.get_or_load(path)
    }

    pub fn render_current_section(&mut self, app: &AppWindow) {
        app.set_section(self.section.clone().into());
        self.sync_pause_ui(app);

        let query_raw = self.view().query.clone();
        let filter = self.view().filter.clone();
        app.set_search_query(query_raw.clone().into());
        app.set_type_filter(filter.clone().into());

        let lang = self.config.lang;

        if self.is_picker() {
            let q = normalize(query_raw.trim());
            self.render_picker(app, &q, lang);
        } else {
            self.render_clips(app, &query_raw, &filter);
        }

        self.sync_settings_props_light(app);
    }

    fn render_clips(&mut self, app: &AppWindow, raw_query: &str, filter: &str) {
        let only_pinned = self.section == "pinned";
        let db = Arc::clone(&self.db);
        self.shown_clips = filter_clip_summaries(
            &self.all_records,
            only_pinned,
            filter,
            raw_query,
            |free_text| {
                db.lock()
                    .ok()
                    .and_then(|d| d.search_deep_ids(free_text).ok())
                    .unwrap_or_default()
            },
        );
        let count = self.shown_clips.len();

        let sel = if count == 0 {
            0
        } else {
            self.view().selected_index.min(count - 1)
        };
        self.view_mut().selected_index = sel;

        let mut offsets = Vec::with_capacity(count);
        let mut y = 8.0f32;
        for rec in &self.shown_clips {
            offsets.push(y);
            y += summary_row_height(rec);
        }
        self.clip_y_offsets = offsets;
        self.clips_total_h = if count == 0 { 0.0 } else { y + 8.0 };
        self.virt_start = 0;
        self.virt_end = 0;

        app.set_clips_total_count(count as i32);
        app.set_clips_virtual_height(self.clips_total_h);
        app.set_selected_index(sel as i32);
        self.sync_selected_clip_meta(app);
        self.sync_visible_clips(app, app.get_list_scroll_y(), true);
    }

    pub fn sync_visible_clips(&mut self, app: &AppWindow, raw_scroll_y: f32, force: bool) {
        let len = self.shown_clips.len();
        if len == 0 {
            if force || self.virt_end != 0 {
                self.virt_start = 0;
                self.virt_end = 0;
                app.set_clips_virtual_offset_y(0.0);
                app.set_clips(ModelRc::new(VecModel::<ClipRowData>::default()));
            }
            return;
        }

        const VIEW_H: f32 = 480.0;
        const BUFFER_PX: f32 = 420.0;
        const RELOAD_MARGIN_PX: f32 = 160.0;

        let max_scroll = (self.clips_total_h - VIEW_H).max(0.0);
        let top_y = (-raw_scroll_y).clamp(0.0, max_scroll);
        let bot_y = top_y + VIEW_H;

        if !force && self.virt_end > self.virt_start && self.virt_end <= len {
            let buf_top_y = self.clip_y_offsets[self.virt_start];
            let last_idx = self.virt_end - 1;
            let buf_bot_y =
                self.clip_y_offsets[last_idx] + summary_row_height(&self.shown_clips[last_idx]);
            let top_ok = self.virt_start == 0 || top_y >= buf_top_y + RELOAD_MARGIN_PX;
            let bot_ok = self.virt_end == len || bot_y <= buf_bot_y - RELOAD_MARGIN_PX;
            if top_ok && bot_ok {
                return;
            }
        }

        let win_top = (top_y - BUFFER_PX).max(0.0);
        let win_bot = bot_y + BUFFER_PX;

        let start = self
            .clip_y_offsets
            .partition_point(|&y| y < win_top)
            .saturating_sub(1)
            .min(len - 1);
        let end = self
            .clip_y_offsets
            .partition_point(|&y| y <= win_bot)
            .max(start + 1)
            .min(len);

        if !force && start == self.virt_start && end == self.virt_end {
            return;
        }

        self.virt_start = start;
        self.virt_end = end;

        let lang = self.config.lang;
        let now = Database::now_secs();
        let mut rows = Vec::with_capacity(end - start);
        for idx in start..end {
            let rec = self.shown_clips[idx].clone();
            let (title, url_path) = format_summary_title(&rec, lang);
            let meta = format_summary_meta(&rec, now, lang);
            let swatch = if rec.kind == ClipKind::Color {
                parse_css_color(rec.preview_text.trim())
                    .map(|(r, g, b, a)| Color::from_argb_u8(a, r, g, b))
                    .unwrap_or_default()
            } else {
                Color::default()
            };

            let (thumbnail, has_thumbnail) = if rec.kind == ClipKind::Image {
                if let Some(ref tp) = rec.thumb_path {
                    match self.load_thumb(tp) {
                        Some(img) => (img, true),
                        None => (Image::default(), false),
                    }
                } else {
                    (Image::default(), false)
                }
            } else {
                (Image::default(), false)
            };

            rows.push(ClipRowData {
                clip_id: rec.id.to_string().into(),
                real_index: idx as i32,
                kind: rec.kind.as_str().into(),
                custom_title: rec.visible_custom_title().unwrap_or("").into(),
                title: title.into(),
                url_path: url_path.into(),
                meta: meta.into(),
                pinned: rec.pinned,
                is_json: rec.is_json,
                swatch_color: swatch,
                thumbnail,
                has_thumbnail,
                multi_file: rec.files.len() > 1,
                shortcut: if idx < 9 {
                    (idx + 1).to_string().into()
                } else {
                    SharedString::default()
                },
                row_height: summary_row_height(&rec),
            });
        }

        let offset_y = self.clip_y_offsets[start];
        app.set_clips_virtual_offset_y(offset_y);
        app.set_clips(ModelRc::new(VecModel::from(rows)));
    }

    fn render_picker(&mut self, app: &AppWindow, q: &str, lang: Language) {
        let is_emoji = self.section == "emoji";
        let catalog: &'static [GlyphGroup] = if is_emoji {
            EMOJI_GROUPS
        } else {
            SYMBOL_GROUPS
        };
        let recent_list = if is_emoji {
            &self.config.recent_emoji
        } else {
            &self.config.recent_symbols
        };

        let mut built_groups: Vec<(&'static str, String, Vec<&'static GlyphItem>)> = Vec::new();

        if q.is_empty() {
            let recent_items: Vec<&'static GlyphItem> = recent_list
                .iter()
                .filter_map(|g| find_glyph(catalog, g))
                .collect();
            if !recent_items.is_empty() {
                built_groups.push((
                    "clock",
                    lang.text().picker_recent.into(),
                    recent_items,
                ));
            }
            for grp in catalog {
                built_groups.push((
                    grp.icon,
                    grp.title(lang).to_string(),
                    grp.items.iter().collect(),
                ));
            }
        } else {
            for grp in catalog {
                let hits: Vec<&'static GlyphItem> = grp
                    .items
                    .iter()
                    .filter(|it| it.matches(q, grp))
                    .collect();
                if !hits.is_empty() {
                    built_groups.push((grp.icon, grp.title(lang).to_string(), hits));
                }
            }
        }

        let cat_tabs: Vec<CategoryTabData> = built_groups
            .iter()
            .enumerate()
            .map(|(gi, (icon, title, _))| CategoryTabData {
                group_index: gi as i32,
                icon_name: (*icon).into(),
                title: title.clone().into(),
            })
            .collect();
        app.set_picker_categories(ModelRc::new(VecModel::from(cat_tabs)));

        self.shown_glyphs.clear();
        self.picker_group_offsets.clear();
        let mut slint_rows: Vec<GlyphRowData> = Vec::new();
        let mut y_cursor: f32 = 0.0;
        let mut row_idx = 0usize;

        for (gi, (icon, title, items)) in built_groups.into_iter().enumerate() {
            self.picker_group_offsets.push(y_cursor);
            slint_rows.push(GlyphRowData {
                is_header: true,
                header_title: title.into(),
                group_index: gi as i32,
                is_kaomoji: false,
                cells: ModelRc::default(),
            });
            y_cursor += 34.0;

            let is_kaomoji_group = icon == "kaomoji";
            let cols = if is_kaomoji_group { 3 } else { 8 };

            for chunk in items.chunks(cols) {
                let mut cells = Vec::with_capacity(chunk.len());
                for (ci, item) in chunk.iter().enumerate() {
                    let flat_idx = self.shown_glyphs.len();
                    let code = item.unicode_label(lang);
                    self.shown_glyphs.push(PickerEntry {
                        glyph: item,
                        group_index: gi,
                        row_index: row_idx,
                        col_index: ci,
                        is_kaomoji_row: is_kaomoji_group,
                    });
                    cells.push(GlyphCellData {
                        index: flat_idx as i32,
                        glyph: item.glyph.into(),
                        name: item.name(lang).into(),
                        code_label: code.into(),
                        is_kaomoji: item.is_kaomoji(),
                        flag_iso: item.flag_iso.unwrap_or("").into(),
                    });
                }
                slint_rows.push(GlyphRowData {
                    is_header: false,
                    header_title: SharedString::default(),
                    group_index: gi as i32,
                    is_kaomoji: is_kaomoji_group,
                    cells: ModelRc::new(VecModel::from(cells)),
                });
                row_idx += 1;
                y_cursor += 50.0;
            }
        }

        let total = self.shown_glyphs.len();
        let sel = if total == 0 {
            0
        } else {
            self.view().selected_index.min(total - 1)
        };
        self.view_mut().selected_index = sel;

        app.set_picker_rows(ModelRc::new(VecModel::from(slint_rows)));
        app.set_picker_total_count(total as i32);
        app.set_selected_index(sel as i32);
        self.sync_selected_glyph_footer(app);
    }

    pub fn sync_selected_glyph_footer(&self, app: &AppWindow) {
        if let Some(entry) = self.shown_glyphs.get(self.view().selected_index) {
            app.set_selected_glyph_name(entry.glyph.name(self.config.lang).into());
            app.set_selected_glyph_code(entry.glyph.unicode_label(self.config.lang).into());
            app.set_active_picker_category(entry.group_index as i32);
        } else {
            app.set_selected_glyph_name(SharedString::default());
            app.set_selected_glyph_code(SharedString::default());
        }
    }

    pub fn scroll_selected_clip_visible(&mut self, app: &AppWindow) {
        let idx = self.view().selected_index;
        let len = self.shown_clips.len();
        if idx >= len || idx >= self.clip_y_offsets.len() {
            return;
        }
        let y = if idx == 0 {
            0.0
        } else {
            self.clip_y_offsets[idx]
        };
        let mut h = summary_row_height(&self.shown_clips[idx]);
        if idx + 1 == len {
            h += 8.0;
        }
        app.invoke_scroll_clip_into_view(y, h);
        self.sync_visible_clips(app, app.get_list_scroll_y(), false);
    }

    pub fn show_notice(
        &mut self,
        app: &AppWindow,
        text: &str,
        is_error: bool,
        has_undo: bool,
        weak: slint::Weak<AppWindow>,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.notice_timer.stop();
        let show_undo = has_undo || self.pending_undo.is_some();
        app.set_notice_text(text.into());
        app.set_notice_error(is_error);
        app.set_notice_has_undo(show_undo);
        app.set_notice_visible(true);

        let ctrl_weak = Rc::downgrade(ctrl_rc);
        if has_undo {
            self.undo_timer.stop();
            self.undo_timer
                .start(TimerMode::SingleShot, Duration::from_millis(5000), move || {
                    let mut should_hide = true;
                    if let Some(rc) = ctrl_weak.upgrade() {
                        let mut c = rc.borrow_mut();
                        c.expire_pending_undo();
                        should_hide = !c.notice_timer.running();
                    }
                    if let Some(app) = weak.upgrade() {
                        app.set_notice_has_undo(false);
                        if should_hide {
                            app.set_notice_visible(false);
                        }
                    }
                });
            return;
        }

        let duration = if is_error {
            Duration::from_millis(2600)
        } else {
            Duration::from_millis(1600)
        };
        self.notice_timer
            .start(TimerMode::SingleShot, duration, move || {
                let (action, deleted_msg) = if let Some(rc) = ctrl_weak.upgrade() {
                    let c = rc.borrow();
                    (
                        resolve_notice_timeout(c.pending_undo.is_some()),
                        c.config.lang.text().item_deleted,
                    )
                } else {
                    (NoticeTimeoutAction::Hide, "")
                };
                if let Some(app) = weak.upgrade() {
                    match action {
                        NoticeTimeoutAction::RestoreUndoToast => {
                            app.set_notice_text(deleted_msg.into());
                            app.set_notice_error(false);
                            app.set_notice_has_undo(true);
                            app.set_notice_visible(true);
                        }
                        NoticeTimeoutAction::Hide => {
                            app.set_notice_visible(false);
                            app.set_notice_has_undo(false);
                        }
                    }
                }
            });
    }

    pub fn clear_notice(&mut self, app: &AppWindow) {
        self.notice_timer.stop();
        self.undo_timer.stop();
        app.set_notice_visible(false);
        app.set_notice_has_undo(false);
        self.expire_pending_undo();
    }

    pub fn ensure_hwnd(&mut self, _app: &AppWindow) -> isize {
        if self.hwnd == 0 {
            let h = dcomp_backend::current_hwnd();
            if h != 0 {
                self.hwnd = h;
                configure_popup_window(h, self.resolved_dark(), self.config.material);
            }
        }
        self.hwnd
    }

    pub fn open_popup(
        &mut self,
        app: &AppWindow,
        target_section: &str,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        let t0 = Instant::now();
        self.trim_timer.stop();
        let _ = self.ensure_hwnd(app);
        let fg = capture_foreground_window();
        if fg != 0 && fg != self.hwnd {
            self.prev_hwnd = fg;
        }

        for st in self.views.values_mut() {
            *st = SectionState::fresh();
        }
        self.section = target_section.to_string();
        self.preview_item = None;
        self.clear_editor_ocr_state(app);
        self.clear_preview_qr(app);
        self.pending_focus_clip_id = None;
        self.cancel_pending_transform(app);
        self.clear_notice(app);
        self.reload_from_db();
        self.apply_theme(app);

        app.set_page("list".into());
        app.set_active_overlay(SharedString::default());
        app.set_list_scroll_y(0.0);
        app.set_picker_scroll_y(0.0);
        app.set_pointer_active(true);

        if !self.config.elevated_mode
            && !self.config.dismissed_admin_tip
            && !is_running_elevated()
            && self.prev_hwnd != 0
            && is_window_elevated(self.prev_hwnd)
        {
            app.set_show_admin_tip(true);
        }

        self.render_current_section(app);
        if let Some((fb, at)) = self.pending_paste_error.take()
            && fb.paste_seq == self.paste_seq.load(Ordering::SeqCst)
            && fb.expected_clip_seq == current_clipboard_seq()
            && at.elapsed() < Duration::from_secs(30)
        {
            let msg = fb.message.text(self.config.lang);
            self.show_notice(app, msg, fb.message.is_error(), false, app.as_weak(), ctrl_rc);
        }
        position_and_show_popup(
            self.hwnd,
            440.0,
            580.0,
            self.config.position,
            self.prev_hwnd,
        );
        let _ = app.show();
        self.popup_visible = true;
        app.invoke_focus_search();

        self.start_focus_watcher(app, ctrl_rc);

        let _elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        #[cfg(debug_assertions)]
        eprintln!("[SparkClip] warm open: {_elapsed_ms:.2} ms");
    }

    pub fn hide_popup_window(&mut self, app: &AppWindow) {
        self.apply_pending_retention_prune(app, None);
        self.clear_editor_ocr_state(app);
        self.clear_preview_qr(app);
        self.cancel_pending_transform(app);
        self.focus_timer.stop();
        self.trim_timer.stop();
        self.popup_visible = false;
        self.pending_focus_clip_id = None;
        dcomp_backend::mark_adapter_hidden();
        let h = self.ensure_hwnd(app);
        if h != 0 {
            hide_popup(h);
        }
        app.set_active_overlay(SharedString::default());
        app.set_rename_clip_id(SharedString::default());
        app.set_rename_draft(SharedString::default());
        let mut p = app.get_preview_data();
        p.full_image = Image::default();
        app.set_preview_data(p);
        let _ = app.hide();
        self.thumb_cache.trim_to(16);
        self.trim_timer
            .start(TimerMode::SingleShot, Duration::from_millis(80), || {
                dcomp_backend::trim_gpu_if_hidden();
            });
    }

    fn promote_clip_in_db(&self, id: i64, pinned: bool) -> Option<i64> {
        if !self.config.move_to_top_on_use.should_promote(pinned) {
            return None;
        }
        self.db.lock().ok().and_then(|d| d.touch_updated_at(id).ok())
    }

    pub fn focus_clip_by_id(&mut self, app: &AppWindow, clip_id: i64) -> bool {
        let Some(pos) = self.shown_clips.iter().position(|r| r.id == clip_id) else {
            return false;
        };
        self.view_mut().selected_index = pos;
        app.set_selected_index(pos as i32);
        self.sync_selected_clip_meta(app);
        if pos == 0 {
            self.view_mut().scroll_y = 0.0;
            app.set_list_scroll_y(0.0);
            self.sync_visible_clips(app, 0.0, false);
        } else {
            self.scroll_selected_clip_visible(app);
            self.view_mut().scroll_y = app.get_list_scroll_y();
        }
        true
    }

    pub fn copy_clip_record(
        &mut self,
        app: &AppWindow,
        rec: &ClipRecord,
        from_preview: bool,
    ) -> bool {
        self.cancel_pending_transform(app);
        let written = self.write_clip_to_clipboard(rec, false).is_written();
        if written && let Some(new_ts) = self.promote_clip_in_db(rec.id, rec.pinned) {
            self.reload_from_db();
            if from_preview {
                if let Some(ref mut item) = self.preview_item
                    && item.id == rec.id
                {
                    item.updated_at = new_ts;
                    let meta = format_clip_meta(item, new_ts, self.config.lang);
                    let mut pd = app.get_preview_data();
                    pd.meta = meta.into();
                    app.set_preview_data(pd);
                }
                self.pending_focus_clip_id = Some(rec.id);
            } else {
                self.render_current_section(app);
                self.focus_clip_by_id(app, rec.id);
            }
        }
        written
    }

    pub fn write_clip_to_clipboard(&mut self, rec: &ClipRecord, plain: bool) -> ClipboardWriteOutcome {
        let _ = self.next_paste_seq();
        self.write_clip_to_clipboard_raw(rec, plain)
    }

    fn write_clip_to_clipboard_raw(&self, rec: &ClipRecord, plain: bool) -> ClipboardWriteOutcome {
        if plain {
            return write_text(&rec.plain_text());
        }
        match rec.kind {
            ClipKind::Image => {
                if let Some(ref path) = rec.image_path
                    && let Some(dib) = load_png_as_dib(Path::new(path))
                {
                    return write_dib(&dib);
                }
                ClipboardWriteOutcome::Failed
            }
            ClipKind::File => {
                let full_paths = rec.full_file_paths();
                if !full_paths.is_empty() {
                    // Only fall back to plain text on actual write failure, NEVER after LostOwnership (R3-04).
                    match write_files(&full_paths) {
                        ClipboardWriteOutcome::Failed => {}
                        outcome => return outcome,
                    }
                }
                write_text(&rec.plain_text())
            }
            _ => write_text(&rec.text_content),
        }
    }

    fn spawn_paste_into_window(
        &self,
        prev: isize,
        written_seq: u32,
        my_paste_seq: u64,
        weak: slint::Weak<AppWindow>,
    ) {
        let paste_seq_ref = Arc::clone(&self.paste_seq);
        let err_mailbox = Arc::clone(&self.paste_error_mailbox);
        std::thread::spawn(move || {
            if !paste_into_window(prev, written_seq) && current_clipboard_seq() == written_seq {
                push_paste_feedback_if_current(
                    &err_mailbox,
                    &paste_seq_ref,
                    PasteFeedback {
                        paste_seq: my_paste_seq,
                        expected_clip_seq: written_seq,
                        message: PasteMessage::Copied,
                    },
                    weak,
                );
            }
        });
    }

    pub fn paste_clip_record(
        &mut self,
        app: &AppWindow,
        rec: ClipRecord,
        plain: bool,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.cancel_pending_transform(app);
        if plain && rec.kind == ClipKind::Image {
            let msg = self.config.lang.text().image_no_text_version;
            self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            return;
        }
        let prev = self.prev_hwnd;
        let my_paste_seq = self.next_paste_seq();
        if !plain && rec.kind == ClipKind::Image {
            let Some(path) = rec.image_path.clone().filter(|p| Path::new(p).is_file()) else {
                let msg = self.config.lang.text().image_file_missing;
                self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
                return;
            };
            let paste_seq_ref = Arc::clone(&self.paste_seq);
            let initial_clip_seq = current_clipboard_seq();
            let err_mailbox = Arc::clone(&self.paste_error_mailbox);
            let db_ref = Arc::clone(&self.db);
            let should_promote = self.config.move_to_top_on_use.should_promote(rec.pinned);
            let clip_id = rec.id;
            let weak_err = app.as_weak();
            self.hide_popup_window(app);
            std::thread::spawn(move || {
                let Some(dib) = load_png_as_dib(Path::new(&path)) else {
                    push_paste_feedback_if_current(
                        &err_mailbox,
                        &paste_seq_ref,
                        PasteFeedback {
                            paste_seq: my_paste_seq,
                            expected_clip_seq: initial_clip_seq,
                            message: PasteMessage::DecodeFailed,
                        },
                        weak_err,
                    );
                    return;
                };

                // Re-verify paste generation & clipboard seq INSIDE CLIPBOARD_WRITE_LOCK + OpenClipboard (R3-04).
                match write_dib_if_ready(&dib, initial_clip_seq, || {
                    paste_seq_ref.load(Ordering::SeqCst) == my_paste_seq
                }) {
                    ClipboardWriteOutcome::Written(written_seq) => {
                        if should_promote && let Ok(d) = db_ref.lock() {
                            let _ = d.touch_updated_at(clip_id);
                        }
                        if !paste_into_window(prev, written_seq)
                            && current_clipboard_seq() == written_seq
                        {
                            push_paste_feedback_if_current(
                                &err_mailbox,
                                &paste_seq_ref,
                                PasteFeedback {
                                    paste_seq: my_paste_seq,
                                    expected_clip_seq: written_seq,
                                    message: PasteMessage::Copied,
                                },
                                weak_err,
                            );
                        }
                    }
                    ClipboardWriteOutcome::Failed => {
                        push_paste_feedback_if_current(
                            &err_mailbox,
                            &paste_seq_ref,
                            PasteFeedback {
                                paste_seq: my_paste_seq,
                                expected_clip_seq: initial_clip_seq,
                                message: PasteMessage::CopyFailed,
                            },
                            weak_err,
                        );
                    }
                    ClipboardWriteOutcome::LostOwnership | ClipboardWriteOutcome::Cancelled => {}
                }
            });
            return;
        }

        match self.write_clip_to_clipboard_raw(&rec, plain) {
            ClipboardWriteOutcome::Written(seq) => {
                let _ = self.promote_clip_in_db(rec.id, rec.pinned);
                self.hide_popup_window(app);
                self.spawn_paste_into_window(prev, seq, my_paste_seq, app.as_weak());
            }
            ClipboardWriteOutcome::Failed => {
                let msg = self.config.lang.text().clipboard_copy_failed;
                self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            }
            ClipboardWriteOutcome::LostOwnership | ClipboardWriteOutcome::Cancelled => {
                self.hide_popup_window(app);
            }
        }
    }

    pub fn paste_text_and_hide(
        &mut self,
        app: &AppWindow,
        text: &str,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.paste_text_and_hide_inner(app, text, None, ctrl_rc);
    }

    pub fn paste_text_if_ready_and_hide(
        &mut self,
        app: &AppWindow,
        text: &str,
        expected_clip_seq: u32,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.paste_text_and_hide_inner(app, text, Some(expected_clip_seq), ctrl_rc);
    }

    pub fn copy_editor_text(
        &mut self,
        app: &AppWindow,
        text: &str,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.cancel_pending_transform(app);
        let _ = self.next_paste_seq();
        let ok = write_text(text).is_written();
        let msg = if ok {
            self.config.lang.text().copied
        } else {
            self.config.lang.text().copy_failed
        };
        self.show_notice(app, msg, !ok, false, app.as_weak(), ctrl_rc);
    }

    pub fn paste_editor_text(
        &mut self,
        app: &AppWindow,
        text: &str,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.paste_text_and_hide_inner(app, text, None, ctrl_rc);
    }

    fn paste_text_and_hide_inner(
        &mut self,
        app: &AppWindow,
        text: &str,
        expected_clip_seq: Option<u32>,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        self.cancel_pending_transform(app);
        let my_paste_seq = self.next_paste_seq();
        let prev = self.prev_hwnd;
        let outcome = match expected_clip_seq {
            Some(exp) => write_text_if_ready(text, exp, || true),
            None => write_text(text),
        };
        match outcome {
            ClipboardWriteOutcome::Written(seq) => {
                self.hide_popup_window(app);
                self.spawn_paste_into_window(prev, seq, my_paste_seq, app.as_weak());
            }
            ClipboardWriteOutcome::Failed => {
                let msg = self.config.lang.text().clipboard_copy_failed;
                self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            }
            ClipboardWriteOutcome::Cancelled => {
                // External clipboard write changed sequence before EmptyClipboard:
                // abort cleanly without hiding popup or pasting over the user's newer copy.
            }
            ClipboardWriteOutcome::LostOwnership => {
                self.hide_popup_window(app);
            }
        }
    }

    /// Editor/Preview JSON transform capability limit, separated from the 512 KiB
    /// `clips.is_json` DB indexing limit so pretty-printed JSON that expands past 512 KiB
    /// remains valid JSON in the Editor and can still be minified back.
    pub const EDITOR_JSON_MAX_BYTES: usize = MAX_JSON_PRETTY_OUTPUT_BYTES;

    pub fn is_text_valid_json(text: &str) -> bool {
        text.len() <= Self::EDITOR_JSON_MAX_BYTES && is_valid_json(text)
    }

    pub fn cancel_pending_transform(&mut self, app: &AppWindow) {
        self.transform_seq = self.transform_seq.wrapping_add(1);
        app.set_transform_busy(false);
    }

    pub fn open_editor_with_working_copy(
        &mut self,
        app: &AppWindow,
        original: String,
        current: String,
    ) {
        self.cancel_pending_transform(app);
        let can_reset = current != original;
        let json_ok = Self::is_text_valid_json(&current);
        self.editor_original_text = original;
        self.editor_user_edited = false;
        app.set_editor_text(current.into());
        app.set_editor_can_reset(can_reset);
        app.set_editor_is_json(json_ok);
        app.set_page("editor".into());
    }

    pub fn reset_editor_to_original(&mut self, app: &AppWindow) {
        self.cancel_pending_transform(app);
        let original = self.editor_original_text.clone();
        let json_ok = Self::is_text_valid_json(&original);
        self.editor_user_edited = false;
        app.set_editor_text(original.into());
        app.set_editor_can_reset(false);
        app.set_editor_is_json(json_ok);
    }

    pub fn start_transform(
        &mut self,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
        transform_mailbox: &TransformMailbox,
        src_text: String,
        kind: TransformKind,
        target: TransformTarget,
    ) {
        self.transform_seq = self.transform_seq.wrapping_add(1);
        let req_seq = self.transform_seq;
        if !kind.is_heavy_for(src_text.len()) {
            app.set_transform_busy(false);
            let output = apply_transform_checked(&src_text, kind);
            self.apply_transform_result(
                TransformUiResult {
                    req_seq,
                    target,
                    output,
                },
                app,
                ctrl_rc,
            );
            return;
        }

        app.set_transform_busy(true);
        let mailbox = Arc::clone(transform_mailbox);
        let weak_done = app.as_weak();
        std::thread::spawn(move || {
            let output = apply_transform_checked(&src_text, kind);
            if let Ok(mut q) = mailbox.lock() {
                q.push_back(TransformUiResult {
                    req_seq,
                    target,
                    output,
                });
            }
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = weak_done.upgrade() {
                    app.invoke_section_changed("__transform_done".into());
                }
            });
        });
    }

    fn transform_error_message(&self, err: TransformError) -> &'static str {
        match err {
            TransformError::OutputTooLarge => self.config.lang.text().transform_json_too_large,
            TransformError::InvalidInput => self.config.lang.text().transform_failed,
        }
    }

    /// Pure stale-result check for async text transforms so stale background results
    /// are discarded whenever a newer transform starts, the popup hides, the page changes,
    /// a different clip is previewed, a newer copy/paste ran (`paste_seq`), an external
    /// clipboard write occurred (`current_clip_seq`), or the Rename dialog is currently open.
    #[allow(clippy::too_many_arguments)]
    pub fn is_transform_result_current(
        res_seq: u64,
        current_seq: u64,
        popup_visible: bool,
        page: &str,
        preview_clip_id: Option<i64>,
        current_paste_seq: u64,
        current_clip_seq: u32,
        rename_open: bool,
        target: &TransformTarget,
    ) -> bool {
        if res_seq != current_seq || !popup_visible || rename_open {
            return false;
        }
        match target {
            TransformTarget::PreviewToEditor { clip_id, .. } => {
                page == "preview" && preview_clip_id == Some(*clip_id)
            }
            TransformTarget::EditorChain => page == "editor",
            TransformTarget::ContextPaste {
                paste_seq,
                expected_clip_seq,
            } => {
                page == "list"
                    && *paste_seq == current_paste_seq
                    && *expected_clip_seq == current_clip_seq
            }
        }
    }

    pub fn apply_transform_result(
        &mut self,
        res: TransformUiResult,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        let page = app.get_page().to_string();
        let preview_id = self.preview_item.as_ref().map(|r| r.id);
        let current_paste_seq = self.paste_seq.load(Ordering::SeqCst);
        let current_clip_seq = current_clipboard_seq();
        let rename_open = app.get_active_overlay().as_str() == "rename";
        if !Self::is_transform_result_current(
            res.req_seq,
            self.transform_seq,
            self.popup_visible,
            &page,
            preview_id,
            current_paste_seq,
            current_clip_seq,
            rename_open,
            &res.target,
        ) {
            if res.req_seq == self.transform_seq {
                app.set_transform_busy(false);
            }
            return;
        }
        app.set_transform_busy(false);
        match res.target {
            TransformTarget::PreviewToEditor {
                original_text,
                clip_id: _,
            } => {
                match res.output {
                    Ok(transformed) => {
                        self.open_editor_with_working_copy(app, original_text, transformed);
                        let msg = self.config.lang.text().transform_applied;
                        self.show_notice(app, msg, false, false, app.as_weak(), ctrl_rc);
                    }
                    Err(err) => {
                        let msg = self.transform_error_message(err);
                        self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
                    }
                }
            }
            TransformTarget::EditorChain => {
                match res.output {
                    Ok(transformed) => {
                        let can_reset = transformed != self.editor_original_text;
                        let json_ok = Self::is_text_valid_json(&transformed);
                        app.set_editor_text(transformed.into());
                        app.set_editor_can_reset(can_reset);
                        app.set_editor_is_json(json_ok);
                    }
                    Err(err) => {
                        let msg = self.transform_error_message(err);
                        self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
                    }
                }
            }
            TransformTarget::ContextPaste {
                expected_clip_seq, ..
            } => {
                match res.output {
                    Ok(transformed) => {
                        self.paste_text_if_ready_and_hide(
                            app,
                            &transformed,
                            expected_clip_seq,
                            ctrl_rc,
                        );
                    }
                    Err(err) => {
                        let msg = self.transform_error_message(err);
                        self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
                    }
                }
            }
        }
    }

    pub fn cancel_pending_ocr(&mut self, app: &AppWindow) {
        self.ocr_seq = self.ocr_seq.wrapping_add(1);
        app.set_ocr_busy(false);
    }

    pub fn current_qr_seq(&self) -> u64 {
        self.qr_seq.load(Ordering::SeqCst)
    }

    pub fn clear_preview_qr(&mut self, app: &AppWindow) {
        self.qr_seq.fetch_add(1, Ordering::SeqCst);
        self.preview_qr = None;
        app.set_qr_detected(false);
        app.set_qr_kind(SharedString::default());
        app.set_qr_badge(SharedString::default());
        app.set_qr_preview(SharedString::default());
    }

    pub fn should_accept_qr_result(
        res_seq: u64,
        current_seq: u64,
        popup_visible: bool,
        page: &str,
        res_clip_id: i64,
        preview_clip_id: Option<i64>,
    ) -> bool {
        res_seq == current_seq
            && popup_visible
            && page == "preview"
            && preview_clip_id == Some(res_clip_id)
    }

    pub fn qr_badge_label(decoded: &DecodedQr, lang: Language) -> &'static str {
        let t = lang.text();
        match &decoded.kind {
            QrKind::Url(_) => t.qr_badge_url,
            QrKind::Wifi(_) => t.qr_badge_wifi,
            QrKind::OtpAuth { .. } => t.qr_badge_otp,
            QrKind::Text => t.qr_badge_text,
        }
    }

    /// Applies an async QR scan result for the currently previewed image.
    /// Strictly read-only: NEVER inserts decoded QR content into SQLite `history.db`.
    pub fn handle_qr_ui_result(&mut self, res: QrUiResult, app: &AppWindow) {
        let page = app.get_page().to_string();
        let preview_clip_id = self.preview_item.as_ref().map(|r| r.id);
        if !Self::should_accept_qr_result(
            res.req_seq,
            self.current_qr_seq(),
            self.popup_visible,
            &page,
            res.clip_id,
            preview_clip_id,
        ) {
            return;
        }
        match res.decoded {
            Some(decoded) => {
                app.set_qr_kind(decoded.ui_kind().into());
                app.set_qr_badge(Self::qr_badge_label(&decoded, self.config.lang).into());
                app.set_qr_preview(decoded.preview_text().into());
                app.set_qr_detected(true);
                self.preview_qr = Some((res.clip_id, decoded));
            }
            None => {
                self.preview_qr = None;
                app.set_qr_detected(false);
                app.set_qr_kind(SharedString::default());
                app.set_qr_badge(SharedString::default());
                app.set_qr_preview(SharedString::default());
            }
        }
    }

    pub fn current_preview_qr(&self) -> Option<&DecodedQr> {
        let preview_id = self.preview_item.as_ref()?.id;
        let (clip_id, qr) = self.preview_qr.as_ref()?;
        (*clip_id == preview_id).then_some(qr)
    }

    /// Writes a QR payload to the clipboard while marking the capture boundary (and
    /// Windows sensitive-clipboard markers for Wi-Fi passwords / `otpauth://` URIs) so
    /// QR secrets are never silently recorded back into SQLite clipboard history.
    fn write_qr_payload_to_clipboard(&mut self, payload: &str, sensitive: bool) -> ClipboardWriteOutcome {
        let _ = self.next_paste_seq();
        if sensitive {
            write_sensitive_text(payload)
        } else {
            let out = write_text(payload);
            if let ClipboardWriteOutcome::Written(seq) = out {
                mark_capture_boundary(seq);
            }
            out
        }
    }

    fn copy_preview_qr_with<F>(
        &mut self,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
        write_fn: F,
    ) where
        F: FnOnce(&mut Self, &str, bool) -> ClipboardWriteOutcome,
    {
        let Some((payload, sensitive, is_wifi_pass)) = self.current_preview_qr().map(|qr| {
            (
                qr.copy_payload().to_string(),
                qr.is_sensitive(),
                matches!(&qr.kind, QrKind::Wifi(w) if w.password.is_some()),
            )
        }) else {
            return;
        };
        // Cancel any in-flight OCR so a stale OCR completion cannot overwrite the
        // freshly copied QR payload or hijack the view into the Editor.
        self.cancel_pending_ocr(app);
        self.cancel_pending_transform(app);
        let ok = write_fn(self, &payload, sensitive).is_written();
        let t = self.config.lang.text();
        let msg = if ok {
            if is_wifi_pass {
                t.qr_password_copied
            } else {
                t.qr_copied
            }
        } else {
            t.copy_failed
        };
        self.show_notice(app, msg, !ok, false, app.as_weak(), ctrl_rc);
    }

    pub fn copy_preview_qr(&mut self, app: &AppWindow, ctrl_rc: &Rc<RefCell<Controller>>) {
        self.copy_preview_qr_with(app, ctrl_rc, |ctrl, payload, sensitive| {
            ctrl.write_qr_payload_to_clipboard(payload, sensitive)
        });
    }

    pub fn paste_preview_qr(&mut self, app: &AppWindow, ctrl_rc: &Rc<RefCell<Controller>>) {
        let Some((payload, sensitive)) = self
            .current_preview_qr()
            .map(|qr| (qr.copy_payload().to_string(), qr.is_sensitive()))
        else {
            return;
        };
        self.cancel_pending_ocr(app);
        self.cancel_pending_transform(app);
        let prev = self.prev_hwnd;
        let outcome = self.write_qr_payload_to_clipboard(&payload, sensitive);
        let my_paste_seq = self.paste_seq.load(Ordering::SeqCst);
        match outcome {
            ClipboardWriteOutcome::Written(seq) => {
                self.hide_popup_window(app);
                self.spawn_paste_into_window(prev, seq, my_paste_seq, app.as_weak());
            }
            ClipboardWriteOutcome::Failed => {
                let msg = self.config.lang.text().clipboard_copy_failed;
                self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            }
            ClipboardWriteOutcome::LostOwnership | ClipboardWriteOutcome::Cancelled => {
                self.hide_popup_window(app);
            }
        }
    }

    /// Resolves initial OCR output with an optional non-sensitive QR fallback when Windows OCR
    /// finds `no_text`. Sensitive QR payloads (Wi-Fi passwords, `otpauth://` URIs) are NEVER
    /// returned as an OCR fallback into the Editor because Quick Preview already provides
    /// dedicated privacy-marked Copy/Paste actions while Slint's Editor `Ctrl+C`/`Ctrl+X`
    /// writes through `Platform::set_clipboard_text`.
    /// Returns `Ok((text, from_qr))` or `Err(original_err)`.
    pub fn resolve_ocr_text_with_qr_fallback(
        ocr_result: Result<String, String>,
        qr_fallback: Option<DecodedQr>,
    ) -> Result<(String, bool), String> {
        match ocr_result {
            Ok(text) => Ok((text, false)),
            Err(err) => {
                if err == "no_text"
                    && let Some(qr) = qr_fallback
                    && !qr.is_sensitive()
                {
                    return Ok((qr.raw_text, true));
                }
                Err(err)
            }
        }
    }

    pub fn clear_editor_ocr_state(&mut self, app: &AppWindow) {
        self.cancel_pending_ocr(app);
        self.editor_ocr_clip_id = None;
        self.editor_ocr_image_path = None;
        self.editor_ocr_lang_tag.clear();
        app.set_editor_ocr_active(false);
        app.set_editor_ocr_lang_tag(SharedString::default());
        app.set_editor_ocr_lang_label(SharedString::default());
        app.set_ocr_languages(ModelRc::new(VecModel::<OcrLanguageOption>::default()));
    }

    pub fn sync_ocr_language_options(&mut self, app: &AppWindow) {
        let auto_label = self.config.lang.text().ocr_auto_label;
        let mut opts = Vec::with_capacity(self.editor_ocr_installed.len() + 1);
        opts.push(OcrLanguageOption {
            tag: SharedString::default(),
            label: auto_label.into(),
        });
        let mut matched = false;
        let mut current_label = auto_label.to_string();
        for info in &self.editor_ocr_installed {
            if !self.editor_ocr_lang_tag.is_empty()
                && info.tag.eq_ignore_ascii_case(&self.editor_ocr_lang_tag)
            {
                current_label = info.display_name.clone();
                matched = true;
            }
            opts.push(OcrLanguageOption {
                tag: info.tag.clone().into(),
                label: info.display_name.clone().into(),
            });
        }
        if !self.editor_ocr_lang_tag.is_empty() && !matched {
            // Selected language pack is no longer installed: keep state aligned with "Automatic".
            self.editor_ocr_lang_tag.clear();
        }
        app.set_ocr_languages(ModelRc::new(VecModel::from(opts)));
        app.set_editor_ocr_lang_tag(self.editor_ocr_lang_tag.clone().into());
        app.set_editor_ocr_lang_label(current_label.into());
    }

    /// Checks whether a clip's stored `source_app` (friendly display name or exe name)
    /// matches any entry in `excluded_apps` so OCR never bypasses privacy exclusions.
    pub fn is_source_app_excluded(source_app: &str, excluded_apps: &[String]) -> bool {
        let trimmed = source_app.trim();
        if trimmed.is_empty() {
            return false;
        }
        excluded_apps.iter().any(|excl| {
            let e = excl.trim();
            !e.is_empty()
                && (e.eq_ignore_ascii_case(trimmed)
                    || friendly_app_name(e).eq_ignore_ascii_case(trimmed))
        })
    }

    /// Pure guard verifying whether an incoming background OCR result is still valid
    /// for the current popup, page, image clip, selected language, edit state, and Rename dialog.
    #[allow(clippy::too_many_arguments)]
    pub fn should_accept_ocr_result(
        req_seq: u64,
        current_seq: u64,
        popup_visible: bool,
        page: &str,
        is_rerun: bool,
        res_clip_id: i64,
        preview_clip_id: Option<i64>,
        editor_ocr_clip_id: Option<i64>,
        requested_lang: &str,
        current_editor_lang: &str,
        editor_user_edited: bool,
        rename_open: bool,
    ) -> bool {
        if req_seq != current_seq || !popup_visible || rename_open {
            return false;
        }
        if is_rerun {
            page == "editor"
                && editor_ocr_clip_id == Some(res_clip_id)
                && current_editor_lang.eq_ignore_ascii_case(requested_lang)
                && !editor_user_edited
        } else {
            page == "preview" && preview_clip_id == Some(res_clip_id)
        }
    }

    /// Pure privacy & pause-boundary guard for direct DB insertion of initial OCR text:
    /// refuses insertion if recording was paused before copy, is paused now, crossed a
    /// `CAPTURE_EPOCH` boundary (e.g. timed pause auto-resumed before acquiring `db.lock()`),
    /// is blocked by Safe Mode, or originated from an excluded app.
    pub fn should_insert_initial_ocr_result(
        was_paused_before_copy: bool,
        capture_epoch_before_copy: u64,
        paused_now: bool,
        capture_epoch_now: u64,
        capture_allowed: bool,
        src_app: &str,
        excluded_apps: &[String],
    ) -> bool {
        !was_paused_before_copy
            && !paused_now
            && capture_epoch_now == capture_epoch_before_copy
            && capture_allowed
            && !Self::is_source_app_excluded(src_app, excluded_apps)
    }

    /// Returns true if the Editor working copy has user edits or chained transforms
    /// that must be confirmed before a manual OCR re-run replaces the text.
    pub fn editor_needs_ocr_overwrite_confirm(
        editor_user_edited: bool,
        current_text: &str,
        original_text: &str,
    ) -> bool {
        editor_user_edited || current_text != original_text
    }

    pub fn windows_ocr_locale_tag() -> String {
        detect_system_locale_tag()
    }

    pub fn handle_ocr_ui_result(
        &mut self,
        res: OcrUiResult,
        app: &AppWindow,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        let page = app.get_page().to_string();
        let preview_clip_id = self.preview_item.as_ref().map(|r| r.id);
        let rename_open = app.get_active_overlay().as_str() == "rename";
        if !Self::should_accept_ocr_result(
            res.req_seq,
            self.ocr_seq,
            self.popup_visible,
            &page,
            res.is_rerun,
            res.clip_id,
            preview_clip_id,
            self.editor_ocr_clip_id,
            &res.requested_lang,
            &self.editor_ocr_lang_tag,
            self.editor_user_edited,
            rename_open,
        ) {
            if res.req_seq == self.ocr_seq {
                app.set_ocr_busy(false);
            }
            return;
        }

        app.set_ocr_busy(false);
        self.editor_ocr_installed = res.output.installed_languages;

        if res.is_rerun {
            // Re-run updates the Editor working copy ONLY:
            // - Never writes to system clipboard
            // - Never inserts into history DB
            // - Never mutates ClipRecord
            self.sync_ocr_language_options(app);
            match res.output.result {
                Ok(text) => {
                    self.open_editor_with_working_copy(app, text.clone(), text);
                    let msg = self.config.lang.text().ocr_updated;
                    self.show_notice(app, msg, false, false, app.as_weak(), ctrl_rc);
                }
                Err(err) => {
                    let msg = self.ocr_error_message(&err);
                    self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
                }
            }
            return;
        }

        let cached_qr = self
            .preview_qr
            .as_ref()
            .filter(|(cid, _)| *cid == res.clip_id)
            .map(|(_, qr)| qr.clone());
        let resolved =
            Self::resolve_ocr_text_with_qr_fallback(res.output.result, res.qr_fallback.or(cached_qr));

        match resolved {
            Ok((text, from_qr)) => {
                // Capture pause state & CAPTURE_EPOCH BEFORE copying so an auto-resume
                // arriving before db.lock() can never insert text copied during pause.
                let was_paused_before_copy = is_recording_paused();
                let capture_epoch_before_copy = current_capture_epoch();
                let _ = self.next_paste_seq();
                let out = write_text(&text);
                if from_qr && let ClipboardWriteOutcome::Written(seq) = out {
                    mark_capture_boundary(seq);
                }
                let copied = out.is_written();
                // Acquire Database lock BEFORE RuntimePolicy lock (R3-02) and enforce
                // pause, CAPTURE_EPOCH, Safe Mode, and excluded_apps rules.
                let inserted = if let Ok(d) = self.db.lock() {
                    let priv_snap = self.policy.privacy_snapshot();
                    if Self::should_insert_initial_ocr_result(
                        was_paused_before_copy,
                        capture_epoch_before_copy,
                        is_recording_paused(),
                        current_capture_epoch(),
                        priv_snap.capture_allowed,
                        &res.src_app,
                        &priv_snap.excluded_apps,
                    ) {
                        d.insert_text(&text, &res.src_app).is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                };
                if inserted {
                    self.reload_from_db();
                }
                self.editor_ocr_clip_id = Some(res.clip_id);
                self.editor_ocr_image_path = Some(res.image_path);
                self.editor_ocr_lang_tag.clear();
                app.set_editor_ocr_active(true);
                self.sync_ocr_language_options(app);
                self.open_editor_with_working_copy(app, text.clone(), text);
                let msg = if copied {
                    if from_qr {
                        self.config.lang.text().qr_copied
                    } else {
                        self.config.lang.text().ocr_copied
                    }
                } else {
                    self.config.lang.text().ocr_copy_failed
                };
                self.show_notice(app, msg, !copied, false, app.as_weak(), ctrl_rc);
            }
            Err(err) => {
                if err == "no_text"
                    && res.output.had_untested_languages
                    && !self.editor_ocr_installed.is_empty()
                {
                    // Automatic mode reached its bounded attempt budget without finding text,
                    // but additional installed packs exist: open Editor so the user can pick one.
                    self.editor_ocr_clip_id = Some(res.clip_id);
                    self.editor_ocr_image_path = Some(res.image_path);
                    self.editor_ocr_lang_tag.clear();
                    app.set_editor_ocr_active(true);
                    self.sync_ocr_language_options(app);
                    self.open_editor_with_working_copy(app, String::new(), String::new());
                }
                let msg = self.ocr_error_message(&err);
                self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            }
        }
    }

    fn ocr_error_message(&self, err: &str) -> &'static str {
        if err == "no_text" {
            self.config.lang.text().ocr_no_text
        } else if err == "no_language_pack" {
            self.config.lang.text().ocr_missing_language_pack
        } else {
            self.config.lang.text().ocr_failed
        }
    }

    pub fn preview_display_title(rec: &ClipRecord, lang: Language) -> SharedString {
        if let Some(custom) = rec.visible_custom_title() {
            return custom.into();
        }
        match rec.kind {
            ClipKind::Image => lang.text().screenshot.into(),
            ClipKind::Text => lang.text().preview_text.into(),
            ClipKind::Code => lang.text().preview_code.into(),
            ClipKind::Url => lang.text().preview_link.into(),
            ClipKind::Color => lang.text().preview_color.into(),
            ClipKind::File => format_file_title(rec, lang).into(),
        }
    }

    pub fn open_rename_dialog_for_id(&mut self, app: &AppWindow, id: i64) {
        let Some(rec) = self.load_full_record(id) else {
            return;
        };
        if !rec.pinned {
            return;
        }
        // Cancel any in-flight OCR or background transform so its completion cannot
        // switch pages, close the active Rename dialog, or wipe the user's draft.
        self.cancel_pending_ocr(app);
        self.cancel_pending_transform(app);
        app.set_rename_clip_id(rec.id.to_string().into());
        app.set_rename_draft(
            rec.custom_title
                .as_deref()
                .map(clamp_custom_title_draft)
                .unwrap_or_default()
                .into(),
        );
        app.set_active_overlay("rename".into());
        app.invoke_focus_rename_input();
    }

    pub fn save_rename_for_id(
        &mut self,
        app: &AppWindow,
        id: i64,
        draft: &str,
        ctrl_rc: &Rc<RefCell<Controller>>,
    ) {
        let Some(existing) = self.load_full_record(id) else {
            app.set_active_overlay(SharedString::default());
            app.set_rename_clip_id(SharedString::default());
            app.set_rename_draft(SharedString::default());
            app.invoke_focus_search();
            return;
        };
        if !existing.pinned {
            app.set_active_overlay(SharedString::default());
            app.set_rename_clip_id(SharedString::default());
            app.set_rename_draft(SharedString::default());
            app.invoke_focus_search();
            return;
        }
        let had_title = existing.custom_title.is_some();
        let save_res = self
            .db
            .lock()
            .map_err(|_| rusqlite::Error::InvalidQuery)
            .and_then(|d| d.set_custom_title(id, Some(draft)));

        match save_res {
            Ok(Some(saved_title)) => {
                app.set_active_overlay(SharedString::default());
                app.set_rename_clip_id(SharedString::default());
                app.set_rename_draft(SharedString::default());
                self.reload_from_db();
                if app.get_page().as_str() == "preview" {
                    if let Some(ref mut item) = self.preview_item
                        && item.id == id
                    {
                        item.custom_title = saved_title.clone();
                        let title = Self::preview_display_title(item, self.config.lang);
                        let mut pd = app.get_preview_data();
                        pd.title = title;
                        app.set_preview_data(pd);
                    }
                    // Preserve selection by clip ID when returning from Preview to List
                    // even if the new custom title changes search result ordering.
                    self.pending_focus_clip_id = Some(id);
                } else {
                    self.render_current_section(app);
                    self.focus_clip_by_id(app, id);
                }
                if saved_title.is_some() {
                    let msg = self.config.lang.text().snippet_renamed;
                    self.show_notice(app, msg, false, false, app.as_weak(), ctrl_rc);
                } else if had_title {
                    let msg = self.config.lang.text().snippet_title_cleared;
                    self.show_notice(app, msg, false, false, app.as_weak(), ctrl_rc);
                }
                app.invoke_focus_search();
            }
            Ok(None) => {
                app.set_active_overlay(SharedString::default());
                app.set_rename_clip_id(SharedString::default());
                app.set_rename_draft(SharedString::default());
                self.reload_from_db();
                if app.get_page().as_str() == "list" {
                    self.render_current_section(app);
                }
                app.invoke_focus_search();
            }
            Err(_) => {
                let msg = self.config.lang.text().rename_failed;
                self.show_notice(app, msg, true, false, app.as_weak(), ctrl_rc);
            }
        }
    }

    pub fn open_preview_for(&mut self, app: &AppWindow, rec: ClipRecord) {
        self.clear_editor_ocr_state(app);
        self.clear_preview_qr(app);
        self.cancel_pending_transform(app);
        self.pending_focus_clip_id = None;
        self.view_mut().scroll_y = app.get_list_scroll_y();
        let lang = self.config.lang;
        let now = Database::now_secs();
        let meta = format_clip_meta(&rec, now, lang);
        let title = Self::preview_display_title(&rec, lang);

        let swatch = if rec.kind == ClipKind::Color {
            parse_css_color(rec.text_content.trim())
                .map(|(r, g, b, a)| Color::from_argb_u8(a, r, g, b))
                .unwrap_or_default()
        } else {
            Color::default()
        };

        let full_image = if rec.kind == ClipKind::Image {
            rec.image_path
                .as_deref()
                .and_then(|p| Image::load_from_path(Path::new(p)).ok())
                .unwrap_or_default()
        } else {
            Image::default()
        };

        let files: Vec<SharedString> = rec
            .files
            .iter()
            .map(|f| SharedString::from(f.as_str()))
            .collect();

        app.set_preview_data(PreviewData {
            id: rec.id as i32,
            clip_id: rec.id.to_string().into(),
            kind: rec.kind.as_str().into(),
            title,
            meta: meta.into(),
            body: rec.text_content.clone().into(),
            pinned: rec.pinned,
            swatch_color: swatch,
            full_image,
            image_width: rec.image_width as i32,
            image_height: rec.image_height as i32,
            file_dir: rec.file_dir.clone().unwrap_or_default().into(),
            files: ModelRc::new(VecModel::from(files)),
        });
        app.set_preview_is_json(
            matches!(rec.kind, ClipKind::Text | ClipKind::Code)
                && Self::is_text_valid_json(&rec.text_content),
        );
        app.set_ocr_busy(false);
        app.set_preview_image_fit(true);
        app.set_preview_image_zoom(1.0);
        let qr_job = if rec.kind == ClipKind::Image {
            rec.image_path
                .as_deref()
                .map(|p| QrJob {
                    req_seq: self.current_qr_seq(),
                    clip_id: rec.id,
                    img_path: std::path::PathBuf::from(p),
                })
        } else {
            None
        };
        self.preview_item = Some(rec);
        app.set_page("preview".into());
        app.invoke_focus_search();

        // Silent background offline QR scan ONLY when opening an image clip in Quick Preview,
        // coalesced onto a single short-lived worker thread (0 idle threads, max 1 decode in RAM).
        if let Some(job) = qr_job {
            let mailbox = Arc::clone(&self.qr_mailbox);
            let qr_seq = Arc::clone(&self.qr_seq);
            let weak_done = app.as_weak();
            enqueue_qr_scan_with(
                &self.qr_worker,
                qr_seq,
                mailbox,
                job,
                decode_qr_from_image_path,
                move || {
                    let weak = weak_done.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(app) = weak.upgrade() {
                            app.invoke_section_changed("__qr_done".into());
                        }
                    });
                },
            );
        }
    }

    pub fn start_focus_watcher(&self, app: &AppWindow, ctrl_rc: &Rc<RefCell<Controller>>) {
        let our_hwnd = self.hwnd;
        let weak = app.as_weak();
        let ctrl_weak = Rc::downgrade(ctrl_rc);
        self.focus_timer
            .start(TimerMode::Repeated, Duration::from_millis(120), move || {
                let fg_now = capture_foreground_window();
                if fg_now != 0
                    && fg_now != our_hwnd
                    && let (Some(app), Some(rc)) = (weak.upgrade(), ctrl_weak.upgrade())
                {
                    let mut c = rc.borrow_mut();
                    if c.popup_visible {
                        c.hide_popup_window(&app);
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_clip_id_parser_preserves_full_i64_and_rejects_invalid() {
        assert_eq!(parse_context_clip_id("42"), Some(42));
        // Value above i32::MAX (would overflow i32 narrowing!)
        let big = (i32::MAX as i64) + 123_456;
        assert_eq!(parse_context_clip_id(&big.to_string()), Some(big));
        assert_eq!(parse_context_clip_id(""), None);
        assert_eq!(parse_context_clip_id("-1"), None);
        assert_eq!(parse_context_clip_id("0"), None);
        assert_eq!(parse_context_clip_id("abc"), None);
    }

    #[test]
    fn stale_paste_feedback_is_filtered_out_after_newer_paste_generation_or_external_copy() {
        let stale_gen = PasteFeedback {
            paste_seq: 1,
            expected_clip_seq: 50,
            message: PasteMessage::DecodeFailed,
        };
        let stale_clip = PasteFeedback {
            paste_seq: 2,
            expected_clip_seq: 50,
            message: PasteMessage::CopyFailed,
        };
        let current = PasteFeedback {
            paste_seq: 2,
            expected_clip_seq: 51,
            message: PasteMessage::Copied,
        };
        assert!(latest_current_paste_feedback(vec![stale_gen.clone()], 2, 50).is_none());
        assert!(latest_current_paste_feedback(vec![stale_clip.clone()], 2, 51).is_none());
        let picked =
            latest_current_paste_feedback(vec![stale_gen, stale_clip, current], 2, 51)
                .expect("current");
        assert_eq!(picked.paste_seq, 2);
        assert_eq!(picked.expected_clip_seq, 51);
        assert!(!picked.message.is_error());
        assert_eq!(picked.message, PasteMessage::Copied);
    }

    #[test]
    fn config_then_os_effect_never_mutates_os_on_save_error_and_rolls_back_on_os_error() {
        use std::cell::Cell;

        // 1. Config save fails -> OS mutation must NEVER be called
        let os_called = Cell::new(false);
        let res1 = apply_config_then_os_effect(
            |_v: &bool| Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "ro")),
            || {
                os_called.set(true);
                true
            },
            &false,
            &true,
        );
        assert_eq!(res1, Err(false));
        assert!(!os_called.get(), "OS/registry must not be mutated if config save fails");

        // 2. Config save succeeds, OS mutation fails -> config is rolled back to prev
        let saved = Cell::new(false);
        let res2 = apply_config_then_os_effect(
            |v: &bool| {
                saved.set(*v);
                Ok(())
            },
            || false,
            &false,
            &true,
        );
        assert_eq!(res2, Err(true));
        assert!(!saved.get(), "Config must roll back to previous value if OS mutation fails");

        // 3. Both succeed
        let res3 = apply_config_then_os_effect(
            |v: &bool| {
                saved.set(*v);
                Ok(())
            },
            || true,
            &false,
            &true,
        );
        assert_eq!(res3, Ok(()));
        assert!(saved.get());
    }

    #[test]
    fn failed_undo_preserves_pending_record_and_png_protection_until_retry_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");
        let db = Mutex::new(Database::open(&dir.path().join("h.db"), &img_dir).unwrap());
        let lifecycle = ImageLifecycle::new();

        let full = img_dir.join("img_undo_fail.png");
        let thumb = img_dir.join("img_undo_fail_thumb.png");
        std::fs::write(&full, b"png").unwrap();
        std::fs::write(&thumb, b"thumb").unwrap();

        let deleted = {
            let d = db.lock().unwrap();
            let id = d
                .insert_image("img_undo_fail", &full, &thumb, 100, 100, 3, "App")
                .unwrap();
            let rec = d.delete_by_id(id).unwrap().expect("deleted");
            lifecycle.set_pending_undo(Some(&rec));
            // Simulate a read-only / transient DB write failure during Undo
            d.set_query_only(true).unwrap();
            rec
        };
        let orig_id = deleted.id;
        let mut pending = Some(deleted);

        // First Undo attempt fails -> MUST preserve pending_undo AND ImageLifecycle protection (R4-06)
        let first = restore_pending_undo_inner(&mut pending, &db, &lifecycle);
        assert!(matches!(first, Some(Err(_))), "Expected Err on read-only DB");
        assert!(pending.is_some(), "pending_undo must NOT be lost on failed restore");
        let prot = lifecycle.protected_filenames();
        assert!(prot.contains("img_undo_fail.png"));
        assert!(prot.contains("img_undo_fail_thumb.png"));

        // Make DB writable again and retry Undo -> succeeds and clears protection
        db.lock().unwrap().set_query_only(false).unwrap();
        let retry = restore_pending_undo_inner(&mut pending, &db, &lifecycle);
        assert_eq!(retry, Some(Ok(orig_id)));
        assert!(pending.is_none());
        assert!(lifecycle.protected_filenames().is_empty());
        assert_eq!(db.lock().unwrap().list_all().unwrap().len(), 1);
    }

    #[test]
    fn hotkey_preset_validation_and_error_formatting_cover_all_causes() {
        for preset in ["Win+V", "Alt+V", "Ctrl+Shift+V", "Ctrl+`"] {
            assert!(is_valid_hotkey_preset(preset));
        }
        assert!(!is_valid_hotkey_preset("Ctrl+Alt+X"));
        assert!(!is_valid_hotkey_preset(""));

        let in_use = format_hotkey_error(
            Language::EN,
            "Alt+V",
            &HotkeyError::from_register_hotkey_code(1409),
        );
        assert!(in_use.contains("Alt+V"));

        let denied = format_hotkey_error(
            Language::EN,
            "Ctrl+Shift+V",
            &HotkeyError::from_register_hotkey_code(5),
        );
        assert!(denied.contains("Ctrl+Shift+V") && denied.contains('5'));

        let hook_err = format_hotkey_error(
            Language::EN,
            "Win+V",
            &HotkeyError::from_hook_error_code(1428),
        );
        assert!(hook_err.contains("Win+V") && hook_err.contains("1428"));

        let other = format_hotkey_error(
            Language::EN,
            "Ctrl+`",
            &HotkeyError::from_register_hotkey_code(87),
        );
        assert!(other.contains("Ctrl+`") && other.contains("87"));

        let invalid = format_hotkey_error(Language::EN, "BadKey", &HotkeyError::invalid());
        assert!(invalid.contains("BadKey"));
    }

    #[test]
    fn pause_disk_save_failure_still_applies_pause_in_ram() {
        let mut cfg = Config::default();
        assert_eq!(cfg.persisted_pause_state(), PauseState::Recording);

        // Simulated disk write failure -> returns false (so caller warns user),
        // but RAM config MUST reflect the pause anyway!
        let saved = persist_pause_state_to_config(
            &mut cfg,
            PauseState::Until(1_800_000_000),
            false,
            |_c| Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "ro")),
        );
        assert!(!saved);
        assert_eq!(cfg.persisted_pause_state(), PauseState::Until(1_800_000_000));

        // Indefinite pause in Safe Mode preserves needs_privacy_confirmation in candidate
        let mut saw_safe_flag = false;
        let saved_safe = persist_pause_state_to_config(
            &mut cfg,
            PauseState::Indefinite,
            true,
            |c| {
                saw_safe_flag = c.needs_privacy_confirmation;
                Ok(())
            },
        );
        assert!(saved_safe);
        assert!(saw_safe_flag);
        assert_eq!(cfg.persisted_pause_state(), PauseState::Indefinite);
    }

    #[test]
    fn safe_mode_confirm_notice_matches_remaining_pause_state() {
        let resumed = safe_mode_confirm_notice(Language::EN, PauseState::Recording);
        assert_eq!(resumed, Language::EN.text().settings_confirmed);

        let indef = safe_mode_confirm_notice(Language::EN, PauseState::Indefinite);
        assert_eq!(indef, Language::EN.text().recording_paused);
        assert_ne!(indef, Language::EN.text().settings_confirmed);

        let until_ts = 1_700_000_000;
        let expected_hhmm = format_local_hhmm(until_ts);
        let timed = safe_mode_confirm_notice(Language::EN, PauseState::Until(until_ts));
        assert!(timed.contains(&expected_hhmm), "got {timed:?}");
        assert_ne!(timed, Language::EN.text().settings_confirmed);
    }

    #[test]
    fn async_transform_discards_stale_seq_hidden_popup_page_and_clip_mismatch() {
        let preview_target = TransformTarget::PreviewToEditor {
            original_text: "orig".into(),
            clip_id: 42,
        };
        assert!(Controller::is_transform_result_current(
            5,
            5,
            true,
            "preview",
            Some(42),
            10,
            77,
            false,
            &preview_target
        ));
        assert!(!Controller::is_transform_result_current(
            4,
            5,
            true,
            "preview",
            Some(42),
            10,
            77,
            false,
            &preview_target
        ));
        assert!(!Controller::is_transform_result_current(
            5,
            5,
            false,
            "preview",
            Some(42),
            10,
            77,
            false,
            &preview_target
        ));
        assert!(!Controller::is_transform_result_current(
            5,
            5,
            true,
            "list",
            Some(42),
            10,
            77,
            false,
            &preview_target
        ));
        assert!(!Controller::is_transform_result_current(
            5,
            5,
            true,
            "preview",
            Some(99),
            10,
            77,
            false,
            &preview_target
        ));
        // Background transform must not interrupt an active Rename dialog (UI-1)
        assert!(!Controller::is_transform_result_current(
            5,
            5,
            true,
            "preview",
            Some(42),
            10,
            77,
            true,
            &preview_target
        ));

        let editor_target = TransformTarget::EditorChain;
        assert!(Controller::is_transform_result_current(
            7,
            7,
            true,
            "editor",
            Some(42),
            10,
            77,
            false,
            &editor_target
        ));
        assert!(!Controller::is_transform_result_current(
            7,
            7,
            true,
            "preview",
            Some(42),
            10,
            77,
            false,
            &editor_target
        ));

        let ctx_target = TransformTarget::ContextPaste {
            paste_seq: 10,
            expected_clip_seq: 77,
        };
        assert!(Controller::is_transform_result_current(
            9,
            9,
            true,
            "list",
            None,
            10,
            77,
            false,
            &ctx_target
        ));
        // External clipboard write or search-box Ctrl+C changes clipboard sequence -> MUST discard!
        assert!(!Controller::is_transform_result_current(
            9,
            9,
            true,
            "list",
            None,
            10,
            78,
            false,
            &ctx_target
        ));
        // Newer Ctrl+C / paste increments paste_seq -> stale ContextPaste MUST be discarded (P1-3)
        assert!(!Controller::is_transform_result_current(
            9,
            9,
            true,
            "list",
            None,
            11,
            77,
            false,
            &ctx_target
        ));
        // Active Rename dialog blocks ContextPaste completion (UI-1)
        assert!(!Controller::is_transform_result_current(
            9,
            9,
            true,
            "list",
            None,
            10,
            77,
            true,
            &ctx_target
        ));
        assert!(!Controller::is_transform_result_current(
            9,
            9,
            true,
            "settings",
            None,
            10,
            77,
            false,
            &ctx_target
        ));
    }

    #[test]
    fn structured_search_filters_deep_search_and_skips_db_for_filter_only_queries() {
        use std::sync::atomic::AtomicUsize;

        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("h.db"), &dir.path().join("img")).unwrap();

        let long_pad = "x".repeat(700);
        let vscode_deep_code =
            format!("pub fn main() -> i32 {{ /* {long_pad} */ let mut secret = \"NEEDLE_SQL\"; 0 }}");
        let chrome_deep_text = format!("Article intro {long_pad} mentions NEEDLE_SQL at end");
        let json_pinned = r#"{"env": "prod", "version": 2}"#;
        let oversized_json = format!(r#"{{"blob":"{}"}}"#, "a".repeat(520 * 1024));
        let chrome_url = "https://example.com:8080/docs?at=14:35";
        let literal_op_text = "Tip: type is:pinned to filter pinned clips";

        let id_vscode = db.insert_text(&vscode_deep_code, "Visual Studio Code").unwrap();
        let id_chrome_deep = db.insert_text(&chrome_deep_text, "Google Chrome").unwrap();
        let id_json_pin = db.insert_text(json_pinned, "Postman").unwrap();
        db.toggle_pin(id_json_pin).unwrap();
        let _id_big_json = db.insert_text(&oversized_json, "Postman").unwrap();
        let id_url = db.insert_text(chrome_url, "Google Chrome").unwrap();
        let id_literal = db.insert_text(literal_op_text, "Notepad").unwrap();

        let summaries = db.list_summaries().unwrap();
        let deep_calls = AtomicUsize::new(0);
        let run = |q: &str| {
            filter_clip_summaries(&summaries, false, "all", q, |free| {
                deep_calls.fetch_add(1, Ordering::SeqCst);
                db.search_deep_ids(free).unwrap()
            })
        };

        // 1. Filter-only queries MUST skip SQLite Deep Search completely
        let pinned_json = run("is:pinned is:json");
        assert_eq!(deep_calls.load(Ordering::SeqCst), 0);
        assert_eq!(pinned_json.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_json_pin]);

        // is:json excludes >512 KiB JSON (not recognized as is_json by SparkClip)
        let all_json = run("is:json");
        assert_eq!(deep_calls.load(Ordering::SeqCst), 0);
        assert_eq!(all_json.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_json_pin]);

        let chrome_urls = run("app:chrome type:url");
        assert_eq!(deep_calls.load(Ordering::SeqCst), 0);
        assert_eq!(chrome_urls.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_url]);

        let vscode_only = run(r#"app:"Visual Studio Code""#);
        assert_eq!(deep_calls.load(Ordering::SeqCst), 0);
        assert_eq!(vscode_only.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_vscode]);

        // 2. Structured filters MUST apply to Deep Search results too
        let deep_filtered = run(r#"app:"Visual Studio Code" type:code NEEDLE_SQL"#);
        assert_eq!(deep_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            deep_filtered.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![id_vscode],
            "Chrome deep-search hit must be excluded by app/type filters"
        );

        let deep_all = run("NEEDLE_SQL");
        let deep_ids: Vec<i64> = deep_all.iter().map(|r| r.id).collect();
        assert!(deep_ids.contains(&id_vscode) && deep_ids.contains(&id_chrome_deep));

        // 3. Normal colon search & quoted literal operator text
        let colon_res = run("https://example.com:8080 14:35");
        assert_eq!(colon_res.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_url]);

        let literal_res = run(r#""is:pinned""#);
        assert_eq!(literal_res.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_literal]);
    }

    #[test]
    fn ocr_result_guard_discards_stale_image_language_page_popup_and_user_edits() {
        // Initial OCR from Preview
        assert!(Controller::should_accept_ocr_result(
            3, 3, true, "preview", false, 10, Some(10), None, "", "", false, false
        ));
        // Background OCR completion must NOT close an active Rename dialog (UI-1)
        assert!(!Controller::should_accept_ocr_result(
            3, 3, true, "preview", false, 10, Some(10), None, "", "", false, true
        ));
        assert!(!Controller::should_accept_ocr_result(
            2, 3, true, "preview", false, 10, Some(10), None, "", "", false, false
        ));
        assert!(!Controller::should_accept_ocr_result(
            3, 3, false, "preview", false, 10, Some(10), None, "", "", false, false
        ));
        assert!(!Controller::should_accept_ocr_result(
            3, 3, true, "list", false, 10, Some(10), None, "", "", false, false
        ));
        assert!(!Controller::should_accept_ocr_result(
            3, 3, true, "preview", false, 10, Some(11), None, "", "", false, false
        ));

        // Manual re-run in Editor
        assert!(Controller::should_accept_ocr_result(
            5, 5, true, "editor", true, 10, Some(10), Some(10), "ja-JP", "ja-jp", false, false
        ));
        // Language changed before result arrived -> discard
        assert!(!Controller::should_accept_ocr_result(
            5, 5, true, "editor", true, 10, Some(10), Some(10), "ja-JP", "uk-UA", false, false
        ));
        // User edited text while re-run was in flight -> discard
        assert!(!Controller::should_accept_ocr_result(
            5, 5, true, "editor", true, 10, Some(10), Some(10), "ja-JP", "ja-JP", true, false
        ));
        // Different image clip -> discard
        assert!(!Controller::should_accept_ocr_result(
            5, 5, true, "editor", true, 10, Some(10), Some(99), "ja-JP", "ja-JP", false, false
        ));
        // Navigated back to Preview -> discard
        assert!(!Controller::should_accept_ocr_result(
            5, 5, true, "preview", true, 10, Some(10), Some(10), "ja-JP", "ja-JP", false, false
        ));

        // Overwrite protection check for both manual typing and chained transforms
        assert!(!Controller::editor_needs_ocr_overwrite_confirm(false, "hello", "hello"));
        assert!(Controller::editor_needs_ocr_overwrite_confirm(true, "hello", "hello"));
        assert!(Controller::editor_needs_ocr_overwrite_confirm(false, "HELLO", "hello"));

        // Privacy exclusion check matches both raw exe names and friendly display names
        let excluded = vec!["KeePassXC.exe".to_string(), "code.exe".to_string(), "notepad.exe".to_string()];
        assert!(Controller::is_source_app_excluded("KeePassXC.exe", &excluded));
        assert!(Controller::is_source_app_excluded("KeePassXC", &excluded));
        assert!(Controller::is_source_app_excluded("VS Code", &excluded));
        assert!(Controller::is_source_app_excluded("Notepad", &excluded));
        assert!(!Controller::is_source_app_excluded("Chrome", &excluded));
        assert!(!Controller::is_source_app_excluded("", &excluded));
    }

    #[test]
    fn custom_title_search_matches_pinned_only_with_filters_and_unicode_normalization() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");
        let db = Database::open(&dir.path().join("h.db"), &img_dir).unwrap();

        let id_json = db
            .insert_text(r#"{"region":"eu-central-1","replicas":3}"#, "Visual Studio Code")
            .unwrap();
        db.toggle_pin(id_json).unwrap();
        db.set_custom_title(id_json, Some("🚀 Полум’я İnek Prod Config")).unwrap();

        let id_unpinned = db
            .insert_text("echo hello world", "WindowsTerminal")
            .unwrap();
        db.toggle_pin(id_unpinned).unwrap();
        db.set_custom_title(id_unpinned, Some("SecretHiddenAlias")).unwrap();
        // Unpin after renaming -> title stays in DB, MUST NOT match search while unpinned
        db.toggle_pin(id_unpinned).unwrap();

        let full = img_dir.join("img_arch.png");
        let thumb = img_dir.join("img_arch_thumb.png");
        std::fs::write(&full, b"png").unwrap();
        std::fs::write(&thumb, b"thumb").unwrap();
        let id_img = db
            .insert_image("img_arch_hash", &full, &thumb, 1920, 1080, 2048, "SnippingTool")
            .unwrap();
        db.toggle_pin(id_img).unwrap();
        db.set_custom_title(id_img, Some("Network Topology")).unwrap();

        let summaries = db.list_summaries().unwrap();
        let run = |only_pinned: bool, ui_filter: &str, q: &str| {
            filter_clip_summaries(&summaries, only_pinned, ui_filter, q, |free| {
                db.search_deep_ids(free).unwrap()
            })
        };

        // 1. Matches pinned item by Unicode-normalized custom title (apostrophe + Turkish İ + emoji)
        let res_unicode = run(false, "all", "полум'я inek");
        assert_eq!(res_unicode.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_json]);

        let res_emoji = run(true, "all", "🚀 prod");
        assert_eq!(res_emoji.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_json]);

        // 2. Matches both custom title AND content in a combined query
        let res_combined = run(false, "all", "prod eu-central-1");
        assert_eq!(res_combined.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_json]);

        // 3. Compatible with Stage 2 structured filters (app:, type:, is:pinned, is:json)
        let res_filtered = run(false, "all", r#"app:"Visual Studio Code" is:pinned is:json config"#);
        assert_eq!(res_filtered.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_json]);

        let res_img = run(false, "all", "type:image topology");
        assert_eq!(res_img.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_img]);

        // 4. Unpinned item NEVER matches its hidden custom_title in History search
        let res_hidden = run(false, "all", "SecretHiddenAlias");
        assert!(
            res_hidden.is_empty(),
            "Unpinned item must never match its hidden custom_title"
        );
        // Unpinned item still matches its normal content
        let res_content = run(false, "all", "echo hello");
        assert_eq!(res_content.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_unpinned]);

        // 5. Re-pinning restores custom_title searchability without retyping
        db.toggle_pin(id_unpinned).unwrap();
        let summaries_repin = db.list_summaries().unwrap();
        let res_restored = filter_clip_summaries(&summaries_repin, false, "all", "secrethiddenalias", |free| {
            db.search_deep_ids(free).unwrap()
        });
        assert_eq!(res_restored.iter().map(|r| r.id).collect::<Vec<_>>(), vec![id_unpinned]);

        // 6. Cross-field deep search: custom_title + tail text past char 512 matches ONLY while pinned
        let long_body = format!("{} tail_eu_central_99", "boilerplate ".repeat(60));
        assert!(long_body.len() > 512);
        let id_long = db.insert_text(&long_body, "PowerShell").unwrap();
        db.toggle_pin(id_long).unwrap();
        db.set_custom_title(id_long, Some("İnek Deploy Runbook")).unwrap();

        let summaries_long = db.list_summaries().unwrap();
        let res_cross_deep = filter_clip_summaries(
            &summaries_long,
            false,
            "all",
            "is:pinned inek tail_eu_central_99",
            |free| db.search_deep_ids(free).unwrap(),
        );
        assert_eq!(
            res_cross_deep.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![id_long],
            "Cross-field deep search must match pinned custom_title + body >512 chars"
        );

        // Unpinning the long clip immediately hides its custom_title from cross-field deep search
        db.toggle_pin(id_long).unwrap();
        let summaries_long_unpinned = db.list_summaries().unwrap();
        let res_cross_hidden = filter_clip_summaries(
            &summaries_long_unpinned,
            false,
            "all",
            "inek tail_eu_central_99",
            |free| db.search_deep_ids(free).unwrap(),
        );
        assert!(
            res_cross_hidden.is_empty(),
            "Unpinned long clip must never match hidden custom_title in deep search"
        );
    }

    #[test]
    fn pause_vs_resume_persist_failure_messages_match_runtime_state_in_all_locales() {
        for lang in Language::all() {
            let pause_msg = pause_persist_failed_message(lang, PauseState::Indefinite);
            let timed_msg = pause_persist_failed_message(lang, PauseState::Until(1_800_000_000));
            let resume_msg = pause_persist_failed_message(lang, PauseState::Recording);
            assert_eq!(pause_msg, lang.text().pause_persist_failed);
            assert_eq!(timed_msg, lang.text().pause_persist_failed);
            assert_eq!(resume_msg, lang.text().resume_persist_failed);
            assert_ne!(
                pause_msg,
                resume_msg,
                "Locale {} must distinguish Pause vs Resume disk-save failure notices",
                lang.as_str()
            );
            assert!(!lang.text().pause_timer_failed.trim().is_empty());
            assert!(!lang.text().transform_json_too_large.trim().is_empty());
        }
    }

    #[test]
    fn main_commit_event_tracks_win32_confirmation_failures_and_late_arrivals() {
        // 1. Happy path: Committing -> ConfirmedActive
        let mut pending = Some(PendingHotkeyTx {
            req_id: 4,
            target: "Alt+V".into(),
            previous: "Win+V".into(),
            phase: HotkeyTxPhase::Committing,
        });
        let mut active = false;
        let res = apply_main_commit_event(
            &mut pending,
            &mut active,
            "Alt+V",
            4,
            4,
            "Alt+V",
            true,
            Some("Alt+V"),
        );
        assert_eq!(res, MainCommitResolution::ConfirmedActive);
        assert!(pending.is_none());
        assert!(active);

        // 2. Win32 commit returns false while previous is still active -> requests rollback to
        //    previous and preserves true active status for previous
        let mut pending2 = Some(PendingHotkeyTx {
            req_id: 5,
            target: "Ctrl+`".into(),
            previous: "Alt+V".into(),
            phase: HotkeyTxPhase::Committing,
        });
        let mut active2 = true;
        let res2 = apply_main_commit_event(
            &mut pending2,
            &mut active2,
            "Ctrl+`",
            5,
            5,
            "Ctrl+`",
            false,
            Some("Alt+V"),
        );
        assert_eq!(
            res2,
            MainCommitResolution::FailedCommit {
                hotkey: "Ctrl+`".into(),
                rollback_to: Some("Alt+V".into()),
                active_hotkey: Some("Alt+V".into()),
                was_pending: true,
            }
        );
        assert!(pending2.is_none());
        assert!(active2);

        // 2b. Win32 commit returns false with no active hotkey on Win32 -> active becomes false
        let mut pending2b = Some(PendingHotkeyTx {
            req_id: 6,
            target: "Ctrl+`".into(),
            previous: "Alt+V".into(),
            phase: HotkeyTxPhase::Committing,
        });
        let mut active2b = true;
        let res2b = apply_main_commit_event(
            &mut pending2b,
            &mut active2b,
            "Ctrl+`",
            6,
            6,
            "Ctrl+`",
            false,
            None,
        );
        assert_eq!(
            res2b,
            MainCommitResolution::FailedCommit {
                hotkey: "Ctrl+`".into(),
                rollback_to: Some("Alt+V".into()),
                active_hotkey: None,
                was_pending: true,
            }
        );
        assert!(!active2b);

        // 3. Mismatched req_id while another tx is pending -> ignored
        let mut pending3 = Some(PendingHotkeyTx {
            req_id: 9,
            target: "Alt+V".into(),
            previous: "Win+V".into(),
            phase: HotkeyTxPhase::Staging,
        });
        let mut active3 = true;
        assert_eq!(
            apply_main_commit_event(
                &mut pending3,
                &mut active3,
                "Win+V",
                9,
                5,
                "Ctrl+`",
                false,
                Some("Win+V"),
            ),
            MainCommitResolution::Ignored
        );
        assert!(pending3.is_some());
        assert!(active3);

        // 4. Late commit arriving after timeout for the LATEST req_id updates active honestly
        let mut pending4 = None;
        let mut active4 = false;
        assert_eq!(
            apply_main_commit_event(
                &mut pending4,
                &mut active4,
                "Ctrl+`",
                5,
                5,
                "Ctrl+`",
                true,
                Some("Ctrl+`"),
            ),
            MainCommitResolution::ConfirmedActive
        );
        assert!(active4);

        // 5. Stale req_id=5 MainCommitted(false) arriving AFTER newer req_id=6 already succeeded
        //    MUST be ignored and never clobber active=true!
        let mut pending5 = None;
        let mut active5 = true;
        assert_eq!(
            apply_main_commit_event(
                &mut pending5,
                &mut active5,
                "Ctrl+`",
                6,
                5,
                "Ctrl+`",
                false,
                Some("Alt+V"),
            ),
            MainCommitResolution::Ignored
        );
        assert!(active5);

        // 6. Late MainAborted after timeout only applies when no newer tx superseded req_id
        assert!(should_apply_late_main_abort(true, 5, 5, true));
        assert!(!should_apply_late_main_abort(true, 5, 6, true));
        assert!(!should_apply_late_main_abort(false, 6, 6, true));
        assert!(!should_apply_late_main_abort(true, 5, 5, false));
    }

    #[test]
    fn initial_ocr_insert_guard_rejects_pause_boundary_crossing_and_privacy_exclusions() {
        let excl = vec!["KeePassXC.exe".to_string()];

        // Normal recording without epoch change -> allowed
        assert!(Controller::should_insert_initial_ocr_result(
            false, 10, false, 10, true, "Snipping Tool", &excl
        ));

        // Copied while paused, timer auto-resumed before db.lock() -> MUST NOT insert (P1-4)
        assert!(!Controller::should_insert_initial_ocr_result(
            true, 10, false, 11, true, "Snipping Tool", &excl
        ));

        // Copied while paused, still paused -> MUST NOT insert
        assert!(!Controller::should_insert_initial_ocr_result(
            true, 10, true, 10, true, "Snipping Tool", &excl
        ));

        // Pause/resume happened between copy and db.lock() (CAPTURE_EPOCH advanced) -> MUST NOT insert
        assert!(!Controller::should_insert_initial_ocr_result(
            false, 10, false, 12, true, "Snipping Tool", &excl
        ));

        // Safe Mode blocks insertion
        assert!(!Controller::should_insert_initial_ocr_result(
            false, 10, false, 10, false, "Snipping Tool", &excl
        ));

        // Excluded app blocks insertion
        assert!(!Controller::should_insert_initial_ocr_result(
            false, 10, false, 10, true, "KeePassXC", &excl
        ));
    }

    #[test]
    fn editor_json_capability_preserves_pretty_to_minify_roundtrip_past_512kib() {
        // Build ~320 KiB minified JSON (<= 512 KiB DB limit) that pretty-prints past 512 KiB
        let mut minified = String::from("[");
        for i in 0..22_000 {
            if i > 0 {
                minified.push(',');
            }
            minified.push_str(&format!("{{\"id\":{i}}}"));
        }
        minified.push(']');
        assert!(minified.len() <= crate::storage::db::DB_JSON_INDEX_MAX_BYTES);
        assert!(Controller::is_text_valid_json(&minified));

        let pretty = apply_transform_checked(&minified, TransformKind::JsonPretty).unwrap();
        assert!(
            pretty.len() > 512 * 1024,
            "Pretty output ({} bytes) should exceed 512 KiB DB indexing limit",
            pretty.len()
        );
        // Editor MUST still recognize the >512 KiB formatted JSON so JSON Minify stays available (P2-5)
        assert!(Controller::is_text_valid_json(&pretty));
        let reminified = apply_transform_checked(&pretty, TransformKind::JsonMinify).unwrap();
        assert_eq!(reminified, minified);
    }

    #[test]
    fn rapid_emoji_double_toggle_computes_next_from_in_flight_target() {
        // Persisted true -> first click targets false
        let first = next_emoji_toggle_target(true, None);
        assert!(!first);
        // Second click before Win32 reply (pending = Some((1, false))) -> targets true!
        let second = next_emoji_toggle_target(true, Some((1, first)));
        assert!(second);
        // Third click before Win32 reply (pending = Some((2, true))) -> targets false!
        let third = next_emoji_toggle_target(true, Some((2, second)));
        assert!(!third);
        // After completion (pending = None) with persisted false -> targets true
        assert!(next_emoji_toggle_target(false, None));
    }

    #[test]
    fn renaming_changes_search_rank_and_id_lookup_preserves_selection_and_undo_survives_notice() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("h.db"), &dir.path().join("img")).unwrap();

        let id_top = db.insert_text("deploy checklist alpha", "VS Code").unwrap();
        let id_target = db.insert_text("body mentioning deploy later", "VS Code").unwrap();
        db.toggle_pin(id_target).unwrap();

        let summaries_before = db.list_summaries().unwrap();
        let list_before = filter_clip_summaries(&summaries_before, false, "all", "deploy", |q| {
            db.search_deep_ids(q).unwrap()
        });
        let pos_before = list_before.iter().position(|r| r.id == id_target).unwrap();

        // Rename clip from Preview so its title matches "deploy" as an exact prefix -> moves to index 0
        db.set_custom_title(id_target, Some("deploy")).unwrap();
        let summaries_after = db.list_summaries().unwrap();
        let list_after = filter_clip_summaries(&summaries_after, false, "all", "deploy", |q| {
            db.search_deep_ids(q).unwrap()
        });
        let pos_after = list_after.iter().position(|r| r.id == id_target).unwrap();
        assert_ne!(pos_before, pos_after, "Rename should reorder search results");
        assert_eq!(list_after[pos_after].id, id_target);
        assert!(list_after.iter().any(|r| r.id == id_top));

        // UI-5: Notice timeout must restore Undo toast while pending_undo is active, and hide only after expiry
        assert_eq!(resolve_notice_timeout(true), NoticeTimeoutAction::RestoreUndoToast);
        assert_eq!(resolve_notice_timeout(false), NoticeTimeoutAction::Hide);

        // CHANGELOG What's New dialog check: clean_changelog preserves "Ctrl + Backtick" cleanly
        let changelog = include_str!("../../CHANGELOG.md");
        let cleaned = crate::updater::clean_changelog(changelog);
        assert!(
            cleaned.contains("Ctrl + Backtick"),
            "Cleaned CHANGELOG must preserve readable Ctrl + Backtick shortcut"
        );
        assert!(
            !cleaned.contains("Ctrl+ in Settings"),
            "Cleaned CHANGELOG must not have stripped backtick leaving broken 'Ctrl+'"
        );
    }

    #[test]
    fn slint_ui_keyboard_guards_block_enter_repeat_and_modal_textedit_leak() {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
        use slint::{LogicalPosition, PhysicalSize, PlatformError};
        use std::cell::Cell;

        struct HeadlessPlatform {
            window: Rc<MinimalSoftwareWindow>,
        }

        impl Platform for HeadlessPlatform {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
                Ok(self.window.clone())
            }
        }

        let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        win.set_size(PhysicalSize::new(440, 580));
        slint::platform::set_platform(Box::new(HeadlessPlatform {
            window: win.clone(),
        }))
        .expect("install headless Slint platform");

        let app = AppWindow::new().expect("instantiate real AppWindow");
        app.show().expect("show headless AppWindow");
        app.set_clips(ModelRc::new(VecModel::from(vec![ClipRowData {
            clip_id: "1".into(),
            real_index: 0,
            kind: "text".into(),
            custom_title: "Old Title".into(),
            title: "original body".into(),
            meta: "VS Code".into(),
            pinned: true,
            row_height: 60.0,
            ..Default::default()
        }])));
        app.set_clips_total_count(1);
        app.set_selected_index(0);

        let save_count = Rc::new(Cell::new(0usize));
        let paste_count = Rc::new(Cell::new(0usize));
        let paste_edited_count = Rc::new(Cell::new(0usize));
        {
            let weak = app.as_weak();
            let saves = Rc::clone(&save_count);
            app.on_save_rename(move |_id, _draft| {
                saves.set(saves.get() + 1);
                if let Some(a) = weak.upgrade() {
                    a.set_active_overlay(SharedString::default());
                    a.set_rename_clip_id(SharedString::default());
                    a.set_rename_draft(SharedString::default());
                    a.invoke_focus_search();
                }
            });
        }
        {
            let pastes = Rc::clone(&paste_count);
            app.on_paste_clip(move |_idx, _plain| {
                pastes.set(pastes.get() + 1);
            });
        }
        {
            let pe = Rc::clone(&paste_edited_count);
            app.on_paste_edited(move |_text| {
                pe.set(pe.get() + 1);
            });
        }

        // === UI #3: Holding Enter after Rename save MUST NOT paste on List or Preview ===
        for page in ["list", "preview"] {
            save_count.set(0);
            paste_count.set(0);
            app.set_page(page.into());
            slint::platform::update_timers_and_animations();
            app.invoke_focus_search();
            win.draw_if_needed(|_| {});
            app.set_rename_clip_id("1".into());
            app.set_rename_draft("Updated Title".into());
            app.set_active_overlay("rename".into());
            app.invoke_focus_rename_input();
            win.draw_if_needed(|_| {});

            // Initial Enter saves rename and closes overlay
            win.dispatch_event(WindowEvent::KeyPressed {
                text: Key::Return.into(),
            });
            assert_eq!(save_count.get(), 1, "Initial Enter must save rename on {page}");
            assert_eq!(app.get_active_overlay().as_str(), "");
            assert_eq!(paste_count.get(), 0, "Initial Enter must not paste on {page}");

            // Auto-repeated Enter while still holding the key MUST NOT trigger paste
            for _ in 0..3 {
                win.dispatch_event(WindowEvent::KeyPressRepeated {
                    text: Key::Return.into(),
                });
            }
            assert_eq!(
                paste_count.get(),
                0,
                "Key auto-repeat after Rename save must NEVER paste on {page}"
            );
            win.dispatch_event(WindowEvent::KeyReleased {
                text: Key::Return.into(),
            });

            // A subsequent deliberate Enter press MUST paste normally
            win.dispatch_event(WindowEvent::KeyPressed {
                text: Key::Return.into(),
            });
            win.dispatch_event(WindowEvent::KeyReleased {
                text: Key::Return.into(),
            });
            assert_eq!(
                paste_count.get(),
                1,
                "Fresh Enter press after release must paste normally on {page}"
            );
        }

        // === UI #4: Modal OCR overwrite confirmation MUST NOT leak keyboard input to TextEdit ===
        app.set_page("editor".into());
        slint::platform::update_timers_and_animations();
        app.set_editor_ocr_active(true);
        app.set_editor_text("Edited OCR text".into());
        app.set_active_overlay(SharedString::default());
        win.draw_if_needed(|_| {});

        // Click inside Editor TextEdit and type "!" to prove TextEdit genuinely has focus
        let editor_pos = LogicalPosition::new(150.0, 220.0);
        win.dispatch_event(WindowEvent::PointerPressed {
            position: editor_pos,
            button: PointerEventButton::Left,
        });
        win.dispatch_event(WindowEvent::PointerReleased {
            position: editor_pos,
            button: PointerEventButton::Left,
        });
        win.dispatch_event(WindowEvent::KeyPressed { text: "!".into() });
        win.dispatch_event(WindowEvent::KeyReleased { text: "!".into() });
        let before_modal = app.get_editor_text().to_string();
        assert!(
            before_modal.contains('!'),
            "Sanity check: Editor TextEdit must accept typing when no modal is open (got {before_modal:?})"
        );

        // Open confirm-ocr-overwrite modal (even BEFORE calling focus_search, test leak protection!)
        app.set_active_overlay("confirm-ocr-overwrite".into());
        win.draw_if_needed(|_| {});

        for key in [
            SharedString::from(Key::Delete),
            SharedString::from(Key::Backspace),
            SharedString::from("x"),
            SharedString::from("y"),
            SharedString::from(Key::Return),
            SharedString::from(Key::F10),
        ] {
            win.dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
            win.dispatch_event(WindowEvent::KeyReleased { text: key });
        }
        assert_eq!(
            app.get_editor_text().as_str(),
            before_modal,
            "Delete/Backspace/typing/Enter/F10 while confirm-ocr-overwrite is open MUST NOT leak into TextEdit"
        );
        assert_eq!(
            app.get_active_overlay().as_str(),
            "confirm-ocr-overwrite",
            "F10 and other keys MUST NOT dismiss confirm-ocr-overwrite"
        );

        // Escape dismisses modal without modifying TextEdit
        win.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        win.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        assert_eq!(app.get_active_overlay().as_str(), "");
        assert_eq!(app.get_editor_text().as_str(), before_modal);

        // Ctrl+Enter auto-repeat or busy MUST NOT paste again or leak a newline into TextEdit
        win.dispatch_event(WindowEvent::PointerPressed {
            position: editor_pos,
            button: PointerEventButton::Left,
        });
        win.dispatch_event(WindowEvent::PointerReleased {
            position: editor_pos,
            button: PointerEventButton::Left,
        });
        app.set_transform_busy(false);
        app.set_ocr_busy(false);
        win.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Control.into(),
        });
        win.dispatch_event(WindowEvent::KeyPressRepeated {
            text: Key::Return.into(),
        });
        win.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        win.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Control.into(),
        });
        assert_eq!(paste_edited_count.get(), 0);
        assert_eq!(
            app.get_editor_text().as_str(),
            before_modal,
            "Repeated Ctrl+Enter must never leak a newline into Editor TextEdit"
        );

        // === Real Controller regressions for P1/P2 fixes ===
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Mutex::new(
            Database::open(&dir.path().join("h.db"), &dir.path().join("img")).unwrap(),
        ));
        let (id_a, id_b) = {
            let d = db.lock().unwrap();
            let a = d.insert_text("clip alpha", "Notepad").unwrap();
            d.toggle_pin(a).unwrap();
            let b = d.insert_text("clip beta", "Notepad").unwrap();
            (a, b)
        };
        let cfg = Config::default();
        let policy = RuntimePolicy::from_config(&cfg, false);
        let lifecycle = ImageLifecycle::new();
        let paste_err_box: PasteErrorMailbox = Arc::new(Mutex::new(VecDeque::new()));
        let qr_box: QrMailbox = Arc::new(Mutex::new(VecDeque::new()));
        let ctrl_rc = Rc::new(RefCell::new(Controller::new(
            cfg,
            Arc::clone(&db),
            ServiceHandle::noop(),
            policy,
            lifecycle,
            paste_err_box,
            qr_box,
        )));

        // 1. P2: pending_focus_clip_id cleared on delete_clip_for_undo AND on open_preview_for
        {
            let mut c = ctrl_rc.borrow_mut();
            let rec_a = c.load_full_record(id_a).expect("rec a");
            let rec_b = c.load_full_record(id_b).expect("rec b");
            c.open_preview_for(&app, rec_a);
            c.pending_focus_clip_id = Some(id_a);
            // Opening a new preview must clear stale pending_focus_clip_id
            c.open_preview_for(&app, rec_b);
            assert_eq!(c.pending_focus_clip_id, None);

            // Rename -> Delete -> Undo: deleting clip must clear its pending_focus_clip_id
            c.pending_focus_clip_id = Some(id_a);
            assert!(c.delete_clip_for_undo(id_a).is_some());
            assert_eq!(c.pending_focus_clip_id, None);
            assert!(matches!(c.restore_pending_undo(), Some(Ok(_))));
        }

        // 2. P1: clear_unpinned_items and open_popup cancel pending background transforms
        {
            let mut c = ctrl_rc.borrow_mut();
            let seq_before = c.transform_seq;
            app.set_transform_busy(true);
            c.clear_unpinned_items(&app, &ctrl_rc);
            assert_ne!(c.transform_seq, seq_before);
            assert!(!app.get_transform_busy());

            let seq_before_open = c.transform_seq;
            app.set_transform_busy(true);
            c.open_popup(&app, "history", &ctrl_rc);
            assert_ne!(c.transform_seq, seq_before_open);
            assert!(!app.get_transform_busy());
            c.focus_timer.stop();
        }

        // 3. P2: TimerArmFailed persists PauseState::Indefinite over stale Until on disk
        {
            let cfg_path = dir.path().join("config.toml");
            let mut cfg_disk = Config::default();
            cfg_disk.set_persisted_pause_state(PauseState::Until(2_000));
            cfg_disk.save_to(&cfg_path).unwrap();

            let saved = persist_pause_state_to_config(
                &mut cfg_disk,
                PauseState::Indefinite,
                false,
                |c| c.save_to(&cfg_path),
            );
            assert!(saved);
            assert_eq!(cfg_disk.persisted_pause_state(), PauseState::Indefinite);

            let reloaded = Config::load_checked_from(&cfg_path, None).config;
            assert_eq!(reloaded.persisted_pause_state(), PauseState::Indefinite);
            // Restarting well past the old `Until(2_000)` timestamp stays Indefinite (never auto-resumes)
            let (startup_state, expired) =
                resolve_startup_pause_state(reloaded.persisted_pause_state(), 9_999);
            assert_eq!(startup_state, PauseState::Indefinite);
            assert!(!expired);
        }

        // 4. Offline QR preview lifecycle: stale discard, UI state, zero DB writes
        {
            let id_qr_b = db
                .lock()
                .unwrap()
                .insert_text("clip gamma", "Notepad")
                .unwrap();
            let mut c = ctrl_rc.borrow_mut();
            let db_count_before = c.db.lock().unwrap().list_all().unwrap().len();
            let rec_a = c.load_full_record(id_a).expect("rec a");
            let rec_b = c.load_full_record(id_qr_b).expect("rec b");

            c.popup_visible = true;
            c.open_preview_for(&app, rec_a);
            let seq_a = c.current_qr_seq();
            assert!(!app.get_qr_detected());

            let url_qr = DecodedQr::parse("https://sparkclip.app").unwrap();

            // Stale seq must be discarded
            c.handle_qr_ui_result(
                QrUiResult {
                    req_seq: seq_a.wrapping_sub(1),
                    clip_id: id_a,
                    decoded: Some(url_qr.clone()),
                },
                &app,
            );
            assert!(!app.get_qr_detected());

            // Wrong clip_id must be discarded
            c.handle_qr_ui_result(
                QrUiResult {
                    req_seq: seq_a,
                    clip_id: id_qr_b,
                    decoded: Some(url_qr.clone()),
                },
                &app,
            );
            assert!(!app.get_qr_detected());

            // Valid matching result updates Preview QR bar WITHOUT inserting into history.db
            c.handle_qr_ui_result(
                QrUiResult {
                    req_seq: seq_a,
                    clip_id: id_a,
                    decoded: Some(url_qr.clone()),
                },
                &app,
            );
            assert!(app.get_qr_detected());
            assert_eq!(app.get_qr_kind().as_str(), "url");
            assert_eq!(app.get_qr_preview().as_str(), "https://sparkclip.app");
            assert_eq!(
                c.db.lock().unwrap().list_all().unwrap().len(),
                db_count_before,
                "Decoding QR in Preview MUST NEVER insert into SQLite history.db"
            );

            // Switching to another clip clears QR state & invalidates old req_seq
            c.open_preview_for(&app, rec_b);
            assert!(!app.get_qr_detected());
            assert_eq!(c.current_preview_qr(), None);
            c.handle_qr_ui_result(
                QrUiResult {
                    req_seq: seq_a,
                    clip_id: id_a,
                    decoded: Some(url_qr.clone()),
                },
                &app,
            );
            assert!(!app.get_qr_detected());

            // Hidden popup discards late QR results
            let seq_b = c.current_qr_seq();
            c.popup_visible = false;
            c.handle_qr_ui_result(
                QrUiResult {
                    req_seq: seq_b,
                    clip_id: id_qr_b,
                    decoded: Some(url_qr),
                },
                &app,
            );
            assert!(!app.get_qr_detected());

            // P2: QR Copy must cancel any in-flight OCR so a stale OCR completion
            // cannot overwrite a freshly copied QR secret or switch to Editor.
            let rec_qr = c.load_full_record(id_a).expect("rec a for qr copy");
            c.popup_visible = true;
            c.open_preview_for(&app, rec_qr);
            let seq_wifi = c.current_qr_seq();
            let wifi_qr =
                DecodedQr::parse("\u{FEFF}WIFI:T:WPA;S:Київ_5G;P:секрет123;;").unwrap();
            c.handle_qr_ui_result(
                QrUiResult {
                    req_seq: seq_wifi,
                    clip_id: id_a,
                    decoded: Some(wifi_qr.clone()),
                },
                &app,
            );
            assert!(app.get_qr_detected());

            app.set_editor_text(SharedString::default());
            c.ocr_seq = c.ocr_seq.wrapping_add(1);
            let stale_ocr_seq = c.ocr_seq;
            app.set_ocr_busy(true);

            let mut captured_copy: Option<(String, bool)> = None;
            c.copy_preview_qr_with(&app, &ctrl_rc, |_, payload, sensitive| {
                captured_copy = Some((payload.to_string(), sensitive));
                ClipboardWriteOutcome::Written(777)
            });
            assert_eq!(captured_copy, Some(("секрет123".to_string(), true)));
            assert_ne!(
                c.ocr_seq, stale_ocr_seq,
                "QR Copy must bump ocr_seq to cancel in-flight OCR"
            );
            assert!(!app.get_ocr_busy(), "QR Copy must clear ocr_busy");
            c.notice_timer.stop();

            // Deliver stale OCR completion with old seq: must be ignored completely
            let db_before_stale = c.db.lock().unwrap().list_all().unwrap().len();
            c.handle_ocr_ui_result(
                OcrUiResult {
                    req_seq: stale_ocr_seq,
                    clip_id: id_a,
                    image_path: std::path::PathBuf::from("dummy.png"),
                    src_app: "Snipping Tool".into(),
                    requested_lang: String::new(),
                    is_rerun: false,
                    output: crate::win32::ocr::OcrRunOutput {
                        result: Ok("Stale OCR text".into()),
                        installed_languages: Vec::new(),
                        had_untested_languages: false,
                    },
                    qr_fallback: None,
                },
                &app,
                &ctrl_rc,
            );
            assert_eq!(
                app.get_page().as_str(),
                "preview",
                "Stale OCR result after QR Copy must not open Editor"
            );
            assert!(app.get_editor_text().is_empty());
            assert_eq!(
                c.db.lock().unwrap().list_all().unwrap().len(),
                db_before_stale
            );

            // P1: Sensitive QR (Wi-Fi with password / otpauth://) must NEVER be opened
            // in Editor or inserted into SQLite via OCR fallback, even when matching seq
            // and even when passed via qr_fallback or cached preview_qr.
            for (label, sensitive_qr) in [
                ("wifi", wifi_qr),
                (
                    "otp",
                    DecodedQr::parse(
                        "\u{FEFF}otpauth://totp/Дія:u@example.ua?secret=JBSWY3DPEHPK3PXP&issuer=Дія",
                    )
                    .unwrap(),
                ),
            ] {
                let rec_s = c.load_full_record(id_a).expect("rec a");
                c.popup_visible = true;
                c.open_preview_for(&app, rec_s);
                let seq_s = c.current_qr_seq();
                c.handle_qr_ui_result(
                    QrUiResult {
                        req_seq: seq_s,
                        clip_id: id_a,
                        decoded: Some(sensitive_qr.clone()),
                    },
                    &app,
                );
                for (case_label, qr_fallback_opt) in [
                    ("direct-fallback", Some(sensitive_qr.clone())),
                    ("cached-preview-qr", None),
                ] {
                    app.set_editor_text(SharedString::default());
                    c.ocr_seq = c.ocr_seq.wrapping_add(1);
                    let cur_ocr_seq = c.ocr_seq;
                    let db_before = c.db.lock().unwrap().list_all().unwrap().len();

                    c.handle_ocr_ui_result(
                        OcrUiResult {
                            req_seq: cur_ocr_seq,
                            clip_id: id_a,
                            image_path: std::path::PathBuf::from("dummy.png"),
                            src_app: "Snipping Tool".into(),
                            requested_lang: String::new(),
                            is_rerun: false,
                            output: crate::win32::ocr::OcrRunOutput {
                                result: Err("no_text".into()),
                                installed_languages: Vec::new(),
                                had_untested_languages: false,
                            },
                            qr_fallback: qr_fallback_opt,
                        },
                        &app,
                        &ctrl_rc,
                    );
                    assert_eq!(
                        app.get_page().as_str(),
                        "preview",
                        "Sensitive QR ({label}/{case_label}) must NEVER open Editor via OCR fallback"
                    );
                    assert!(
                        app.get_editor_text().is_empty(),
                        "Sensitive QR ({label}/{case_label}) payload must NEVER enter Editor"
                    );
                    assert_eq!(
                        c.db.lock().unwrap().list_all().unwrap().len(),
                        db_before,
                        "Sensitive QR ({label}/{case_label}) must NEVER enter SQLite via OCR fallback"
                    );
                    c.notice_timer.stop();
                }
            }
        }
    }

    #[test]
    fn qr_stale_result_and_ocr_fallback_privacy_rules() {
        assert!(Controller::should_accept_qr_result(5, 5, true, "preview", 42, Some(42)));
        assert!(!Controller::should_accept_qr_result(4, 5, true, "preview", 42, Some(42)));
        assert!(!Controller::should_accept_qr_result(5, 5, false, "preview", 42, Some(42)));
        assert!(!Controller::should_accept_qr_result(5, 5, true, "list", 42, Some(42)));
        assert!(!Controller::should_accept_qr_result(5, 5, true, "editor", 42, Some(42)));
        assert!(!Controller::should_accept_qr_result(5, 5, true, "preview", 42, Some(99)));
        assert!(!Controller::should_accept_qr_result(5, 5, true, "preview", 42, None));

        // OCR succeeded -> keeps OCR text, ignores QR fallback
        let url_qr = DecodedQr::parse("https://example.com").unwrap();
        assert_eq!(
            Controller::resolve_ocr_text_with_qr_fallback(
                Ok("Hello OCR".into()),
                Some(url_qr.clone())
            ),
            Ok(("Hello OCR".into(), false))
        );

        // OCR returned `no_text` with non-sensitive QR -> falls back cleanly to QR text
        assert_eq!(
            Controller::resolve_ocr_text_with_qr_fallback(
                Err("no_text".into()),
                Some(url_qr)
            ),
            Ok(("https://example.com".into(), true))
        );

        let open_wifi = DecodedQr::parse("WIFI:S:Airport Free WiFi;T:nopass;;").unwrap();
        assert_eq!(
            Controller::resolve_ocr_text_with_qr_fallback(
                Err("no_text".into()),
                Some(open_wifi)
            ),
            Ok(("WIFI:S:Airport Free WiFi;T:nopass;;".into(), true))
        );

        let plain_ws_qr = DecodedQr::parse("  code line\n").unwrap();
        assert_eq!(
            Controller::resolve_ocr_text_with_qr_fallback(
                Err("no_text".into()),
                Some(plain_ws_qr)
            ),
            Ok(("  code line\n".into(), true))
        );

        // OCR returned `no_text` with sensitive Wi-Fi / otpauth QR (with or without BOM)
        // -> NEVER returned as OCR fallback into Editor; preserves `Err("no_text")`.
        for raw_sensitive in [
            "WIFI:T:WPA;S:Home;P:secret123;;",
            "\u{FEFF}WIFI:T:WPA;S:Київ_5G;P:пароль123;;",
            "otpauth://totp/Acme:u@e.com?secret=ABCDEF",
            "\u{FEFF}otpauth://totp/Дія:u@example.ua?secret=JBSWY3DPEHPK3PXP&issuer=Дія",
            "\u{FEFF}otpauth-migration://offline?data=SECRET_BLOB",
        ] {
            let qr = DecodedQr::parse(raw_sensitive).unwrap();
            assert!(qr.is_sensitive(), "expected sensitive QR: {raw_sensitive}");
            assert_eq!(
                Controller::resolve_ocr_text_with_qr_fallback(Err("no_text".into()), Some(qr)),
                Err("no_text".into()),
                "sensitive QR must NEVER fall back into Editor: {raw_sensitive}"
            );
        }

        // OCR returned `no_text` with no QR -> preserves `no_text`
        assert_eq!(
            Controller::resolve_ocr_text_with_qr_fallback(Err("no_text".into()), None),
            Err("no_text".into())
        );

        // Non-`no_text` OCR error (e.g. `no_language_pack`) does NOT mask the error
        let plain_qr = DecodedQr::parse("hello").unwrap();
        assert_eq!(
            Controller::resolve_ocr_text_with_qr_fallback(
                Err("no_language_pack".into()),
                Some(plain_qr)
            ),
            Err("no_language_pack".into())
        );
    }
}
