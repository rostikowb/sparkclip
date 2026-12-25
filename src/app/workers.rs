use crate::app::runtime_policy::{RetentionPolicy, RuntimePolicy};
use crate::config::{Config, PauseState};
use crate::i18n::Language;
use crate::qr::DecodedQr;
use crate::storage::db::Database;
use crate::storage::image_lifecycle::ImageLifecycle;
use crate::storage::images::{
    compute_image_hash, dib_to_rgba, image_paths_for_hash, save_rgba_image_with_hash,
};
use crate::transform::TransformError;
use crate::updater::ReleaseInfo;
use crate::win32::clipboard::{read_clipboard, ClipboardPayload};
use crate::win32::ocr::OcrRunOutput;
use crate::win32::service::{
    current_capture_epoch, current_history_gen, current_privacy_gen, is_recording_paused,
    start_background_service, HotkeyError, PauseChangeSource, ServiceEvent, ServiceHandle,
};
use crate::AppWindow;
use image::RgbaImage;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteMessage {
    Copied,
    DecodeFailed,
    CopyFailed,
}

impl PasteMessage {
    pub fn text(self, lang: Language) -> &'static str {
        match self {
            Self::Copied => lang.text().paste_copied,
            Self::DecodeFailed => lang.text().paste_decode_failed,
            Self::CopyFailed => lang.text().paste_image_copy_failed,
        }
    }

    pub fn is_error(self) -> bool {
        !matches!(self, Self::Copied)
    }
}

#[derive(Debug, Clone)]
pub struct PasteFeedback {
    pub paste_seq: u64,
    pub expected_clip_seq: u32,
    pub message: PasteMessage,
}

#[derive(Debug, Clone)]
pub enum HotkeyUiEvent {
    MainStaged {
        req_id: u64,
        hotkey: String,
        previous: String,
        result: Result<(), HotkeyError>,
        restore_error: Option<HotkeyError>,
    },
    MainCommitted {
        req_id: u64,
        hotkey: String,
        committed: bool,
        active_hotkey: Option<String>,
    },
    MainAborted {
        req_id: u64,
        previous: String,
        restore_result: Result<(), HotkeyError>,
    },
    StartupFailed {
        hotkey: String,
        error: HotkeyError,
    },
    EmojiApplied {
        req_id: u64,
        replace_win_emoji: bool,
        result: Result<(), HotkeyError>,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct PauseUiEvent {
    pub state: PauseState,
    pub seq: u64,
    pub source: PauseChangeSource,
}

#[derive(Debug, Clone)]
pub enum TransformTarget {
    PreviewToEditor {
        original_text: String,
        clip_id: i64,
    },
    EditorChain,
    ContextPaste {
        paste_seq: u64,
        expected_clip_seq: u32,
    },
}

#[derive(Debug, Clone)]
pub struct TransformUiResult {
    pub req_seq: u64,
    pub target: TransformTarget,
    pub output: Result<String, TransformError>,
}

#[derive(Debug, Clone)]
pub struct OcrUiResult {
    pub req_seq: u64,
    pub clip_id: i64,
    pub image_path: PathBuf,
    pub src_app: String,
    pub requested_lang: String,
    pub is_rerun: bool,
    pub output: OcrRunOutput,
    pub qr_fallback: Option<DecodedQr>,
}

#[derive(Debug, Clone)]
pub struct QrUiResult {
    pub req_seq: u64,
    pub clip_id: i64,
    pub decoded: Option<DecodedQr>,
}

#[derive(Debug, Clone)]
pub struct QrJob {
    pub req_seq: u64,
    pub clip_id: i64,
    pub img_path: PathBuf,
}

#[derive(Debug, Default)]
pub struct QrWorkerState {
    pub pending: Option<QrJob>,
    pub running: bool,
}

pub type QrWorkerHandle = Arc<Mutex<QrWorkerState>>;

/// Coalesces rapid Quick Preview image switches into a single short-lived background
/// worker thread (0 idle threads, 0 idle RAM, 0 idle CPU, at most 1 image decoded in
/// memory at any time). Stale jobs whose `req_seq != current_seq` are skipped before
/// touching disk or decoding PNG pixels.
pub fn enqueue_qr_scan_with<F, N>(
    worker: &QrWorkerHandle,
    qr_seq: Arc<std::sync::atomic::AtomicU64>,
    mailbox: QrMailbox,
    job: QrJob,
    decode: F,
    notify: N,
) where
    F: Fn(&Path) -> Option<DecodedQr> + Send + 'static,
    N: Fn() + Send + 'static,
{
    let should_spawn = {
        let mut st = worker.lock().unwrap_or_else(|e| e.into_inner());
        st.pending = Some(job);
        if st.running {
            false
        } else {
            st.running = true;
            true
        }
    };
    if !should_spawn {
        return;
    }

    let worker_bg = Arc::clone(worker);
    if std::thread::Builder::new()
        .name("sparkclip-qr".into())
        .spawn(move || loop {
            let next_job = {
                let mut st = worker_bg.lock().unwrap_or_else(|e| e.into_inner());
                match st.pending.take() {
                    Some(j) => j,
                    None => {
                        st.running = false;
                        return;
                    }
                }
            };
            if qr_seq.load(std::sync::atomic::Ordering::SeqCst) != next_job.req_seq {
                continue;
            }
            let decoded = decode(&next_job.img_path);
            if qr_seq.load(std::sync::atomic::Ordering::SeqCst) != next_job.req_seq {
                continue;
            }
            if let Ok(mut q) = mailbox.lock() {
                q.push_back(QrUiResult {
                    req_seq: next_job.req_seq,
                    clip_id: next_job.clip_id,
                    decoded,
                });
            }
            notify();
        })
        .is_err()
    {
        let mut st = worker.lock().unwrap_or_else(|e| e.into_inner());
        st.running = false;
        st.pending = None;
    }
}

pub type OcrMailbox = Arc<Mutex<VecDeque<OcrUiResult>>>;
pub type QrMailbox = Arc<Mutex<VecDeque<QrUiResult>>>;
pub type TransformMailbox = Arc<Mutex<VecDeque<TransformUiResult>>>;
pub type UpdateMailbox = Arc<Mutex<Option<(bool, Result<Option<ReleaseInfo>, String>)>>>;
pub type PasteErrorMailbox = Arc<Mutex<VecDeque<PasteFeedback>>>;
pub type HotkeyMailbox = Arc<Mutex<VecDeque<HotkeyUiEvent>>>;
pub type PauseMailbox = Arc<Mutex<VecDeque<PauseUiEvent>>>;

#[derive(Clone)]
pub struct UiMailboxes {
    pub ocr: OcrMailbox,
    pub qr: QrMailbox,
    pub transform: TransformMailbox,
    pub update: UpdateMailbox,
    pub paste_error: PasteErrorMailbox,
    pub hotkey: HotkeyMailbox,
    pub pause: PauseMailbox,
}

struct ImageJob {
    dib_bytes: Vec<u8>,
    source_app: String,
    job_gen: u64,
    job_epoch: u64,
    job_privacy_gen: u64,
    job_policy_gen: u64,
}

/// Synchronizes `ImageLifecycle::begin_in_flight` registration with the `Database` lock
/// BEFORE encoding PNGs outside the lock, eliminating the concurrent cleanup race where
/// `save_rgba_image_with_hash` could skip writing an existing file that a cleanup thread
/// was about to unlink from an older `protected_filenames()` snapshot (R4-02).
fn save_and_insert_image_rgba(
    db: &Arc<Mutex<Database>>,
    policy: &RuntimePolicy,
    lifecycle: &ImageLifecycle,
    images_dir: &Path,
    rgba: &RgbaImage,
    source_app: &str,
    mut is_cancelled: impl FnMut(&RetentionPolicy) -> bool,
) -> bool {
    // Hash ONCE outside DB lock, then acquire DB lock briefly ONLY to serialize
    // `begin_in_flight()` against concurrent DB cleanup (`prune`, `clear_unpinned`,
    // Undo expiration, and orphan cleanup). PNG encoding remains outside the DB lock.
    let hash_hex = compute_image_hash(rgba);
    let (full_path, thumb_path) = image_paths_for_hash(images_dir, &hash_hex);
    let full_str = full_path.to_string_lossy().to_string();
    let thumb_str = thumb_path.to_string_lossy().to_string();

    let guard = {
        let Ok(_d) = db.lock() else {
            return false;
        };
        let ret = policy.retention_snapshot();
        if is_cancelled(&ret) {
            return false;
        }
        lifecycle.begin_in_flight(&full_path, &thumb_path)
    };

    match save_rgba_image_with_hash(rgba, images_dir, hash_hex) {
        Ok(saved) => {
            if let Ok(d) = db.lock() {
                // Re-read retention/safe-mode/privacy policy atomically INSIDE the DB lock (R3-02, R4-03).
                let ret = policy.retention_snapshot();
                if is_cancelled(&ret) {
                    let remaining_protected = guard.release_and_snapshot_protected();
                    d.delete_image_pair_if_unreferenced(
                        Some(&full_str),
                        Some(&thumb_str),
                        &remaining_protected,
                    );
                    false
                } else {
                    let ok = d
                        .insert_image(
                            &saved.content_hash,
                            &saved.full_path,
                            &saved.thumb_path,
                            saved.width,
                            saved.height,
                            saved.byte_size,
                            source_app,
                        )
                        .is_ok();
                    let remaining_protected = guard.release_and_snapshot_protected();
                    if !ok {
                        // DB insert failed: clean up newly written unreferenced files immediately.
                        d.delete_image_pair_if_unreferenced(
                            Some(&full_str),
                            Some(&thumb_str),
                            &remaining_protected,
                        );
                        false
                    } else {
                        if ret.pruning_allowed {
                            let _ = d.prune_with_protected(
                                ret.history_limit,
                                ret.retention_days,
                                &remaining_protected,
                            );
                        }
                        true
                    }
                }
            } else {
                drop(guard);
                false
            }
        }
        Err(_) => {
            // Partial write (e.g. full PNG saved, thumb failed): remove unreferenced files safely.
            if let Ok(d) = db.lock() {
                let remaining_protected = guard.release_and_snapshot_protected();
                d.delete_image_pair_if_unreferenced(
                    Some(&full_str),
                    Some(&thumb_str),
                    &remaining_protected,
                );
            } else {
                drop(guard);
            }
            false
        }
    }
}

/// Spawns the bounded off-thread image encoder so rapid 4K screenshots never stall UI or blow up RAM.
/// Computes SHA-256 ONCE per screenshot and coordinates PNG ownership centrally via `ImageLifecycle`.
fn spawn_image_worker(
    db: Arc<Mutex<Database>>,
    policy: RuntimePolicy,
    lifecycle: ImageLifecycle,
    images_dir: PathBuf,
    weak_app: slint::Weak<AppWindow>,
) -> mpsc::SyncSender<ImageJob> {
    let (img_tx, img_rx) = mpsc::sync_channel::<ImageJob>(8);

    std::thread::Builder::new()
        .name("sparkclip-img".into())
        .spawn(move || {
            while let Ok(job) = img_rx.recv() {
                let snap = policy.privacy_snapshot();
                if is_recording_paused()
                    || current_capture_epoch() != job.job_epoch
                    || current_history_gen() != job.job_gen
                    || current_privacy_gen() != job.job_privacy_gen
                    || !snap.capture_allowed
                    || snap.privacy_gen != job.job_policy_gen
                {
                    continue;
                }
                let Some(rgba) = dib_to_rgba(&job.dib_bytes) else {
                    continue;
                };

                let inserted = save_and_insert_image_rgba(
                    &db,
                    &policy,
                    &lifecycle,
                    &images_dir,
                    &rgba,
                    &job.source_app,
                    |ret| {
                        !ret.capture_allowed
                            || ret.privacy_gen != job.job_policy_gen
                            || is_recording_paused()
                            || current_capture_epoch() != job.job_epoch
                            || current_history_gen() != job.job_gen
                            || current_privacy_gen() != job.job_privacy_gen
                    },
                );

                if inserted {
                    let weak = weak_app.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(app) = weak.upgrade() {
                            app.invoke_section_changed("__clipboard_updated".into());
                        }
                    });
                }
            }
        })
        .expect("spawn image worker");

    img_tx
}

/// Spawns a one-shot background cursor-based migration worker for legacy `search_norm` rows
/// ONLY when unmigrated rows actually exist (zero idle threads on already-migrated databases).
pub fn spawn_search_norm_backfill_worker(db: Arc<Mutex<Database>>) {
    let needs_backfill = db
        .lock()
        .ok()
        .and_then(|d| d.has_pending_search_norm_backfill().ok())
        .unwrap_or(false);
    if !needs_backfill {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("sparkclip-migrate".into())
        .spawn(move || {
            let mut cursor = 0i64;
            loop {
                let next = {
                    let Ok(d) = db.lock() else { break };
                    d.backfill_search_norm_batch(cursor, 25)
                };
                match next {
                    Ok(Some(last_id)) if last_id > cursor => {
                        cursor = last_id;
                        // Release DB lock and yield briefly so UI/clipboard writes never stall
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    _ => break,
                }
            }
        });
}

/// Starts the Win32 clipboard/hotkey/tray service, image worker, and UI event bridge.
pub fn start_workers(
    config: &Config,
    db: Arc<Mutex<Database>>,
    policy: RuntimePolicy,
    lifecycle: ImageLifecycle,
    hotkey_mailbox: HotkeyMailbox,
    pause_mailbox: PauseMailbox,
    weak_app: slint::Weak<AppWindow>,
) -> ServiceHandle {
    let img_tx = spawn_image_worker(
        Arc::clone(&db),
        policy.clone(),
        lifecycle.clone(),
        Config::images_dir(),
        weak_app.clone(),
    );

    let (ui_ev_tx, ui_ev_rx) = mpsc::channel::<ServiceEvent>();
    let db_for_clip = Arc::clone(&db);
    let policy_for_clip = policy.clone();
    let lifecycle_for_clip = lifecycle.clone();
    let ui_ev_tx_clone = ui_ev_tx.clone();

    let service = start_background_service(
        config.hotkey.clone(),
        config.emoji_hotkey.clone(),
        config.replace_win_emoji,
        config.lang,
        move |ev| match ev {
            ServiceEvent::ClipboardChanged(ev_epoch, ev_gen, ev_pgen) => {
                let privacy = policy_for_clip.privacy_snapshot();
                let job_policy_gen = privacy.privacy_gen;
                if !privacy.capture_allowed
                    || is_recording_paused()
                    || current_capture_epoch() != ev_epoch
                    || current_history_gen() != ev_gen
                    || current_privacy_gen() != ev_pgen
                {
                    return;
                }
                if let Some(payload) =
                    read_clipboard(privacy.ignore_passwords, &privacy.excluded_apps)
                {
                    if is_recording_paused()
                        || current_capture_epoch() != ev_epoch
                        || current_history_gen() != ev_gen
                        || current_privacy_gen() != ev_pgen
                    {
                        return;
                    }
                    match payload {
                        ClipboardPayload::Text { text, source_app } => {
                            let mut wrote = false;
                            if let Ok(d) = db_for_clip.lock() {
                                // Atomically verify active retention, safe-mode, and privacy gen INSIDE DB lock (R3-02, R4-03).
                                let ret = policy_for_clip.retention_snapshot();
                                if ret.capture_allowed
                                    && ret.privacy_gen == job_policy_gen
                                    && !is_recording_paused()
                                    && current_capture_epoch() == ev_epoch
                                    && current_history_gen() == ev_gen
                                    && current_privacy_gen() == ev_pgen
                                {
                                    wrote = d.insert_text(&text, &source_app).is_ok();
                                    if wrote && ret.pruning_allowed {
                                        let protected = lifecycle_for_clip.protected_filenames();
                                        let _ = d.prune_with_protected(
                                            ret.history_limit,
                                            ret.retention_days,
                                            &protected,
                                        );
                                    }
                                }
                            }
                            if wrote {
                                let _ = ui_ev_tx_clone.send(ServiceEvent::ClipboardChanged(
                                    ev_epoch, ev_gen, ev_pgen,
                                ));
                            }
                        }
                        ClipboardPayload::Files { paths, source_app } => {
                            let mut wrote = false;
                            if let Ok(d) = db_for_clip.lock() {
                                let ret = policy_for_clip.retention_snapshot();
                                if ret.capture_allowed
                                    && ret.privacy_gen == job_policy_gen
                                    && !is_recording_paused()
                                    && current_capture_epoch() == ev_epoch
                                    && current_history_gen() == ev_gen
                                    && current_privacy_gen() == ev_pgen
                                {
                                    wrote = d.insert_files(&paths, &source_app).is_ok();
                                    if wrote && ret.pruning_allowed {
                                        let protected = lifecycle_for_clip.protected_filenames();
                                        let _ = d.prune_with_protected(
                                            ret.history_limit,
                                            ret.retention_days,
                                            &protected,
                                        );
                                    }
                                }
                            }
                            if wrote {
                                let _ = ui_ev_tx_clone.send(ServiceEvent::ClipboardChanged(
                                    ev_epoch, ev_gen, ev_pgen,
                                ));
                            }
                        }
                        ClipboardPayload::Dib { bytes, source_app } => {
                            let _ = img_tx.try_send(ImageJob {
                                dib_bytes: bytes,
                                source_app,
                                job_gen: ev_gen,
                                job_epoch: ev_epoch,
                                job_privacy_gen: ev_pgen,
                                job_policy_gen,
                            });
                        }
                    }
                }
            }
            other => {
                let _ = ui_ev_tx_clone.send(other);
            }
        },
    );

    spawn_ui_bridge(ui_ev_rx, hotkey_mailbox, pause_mailbox, weak_app);
    service
}

fn spawn_ui_bridge(
    ui_ev_rx: mpsc::Receiver<ServiceEvent>,
    hotkey_mailbox: HotkeyMailbox,
    pause_mailbox: PauseMailbox,
    weak_app: slint::Weak<AppWindow>,
) {
    std::thread::Builder::new()
        .name("sparkclip-ui-bridge".into())
        .spawn(move || {
            while let Ok(ev) = ui_ev_rx.recv() {
                let weak = weak_app.clone();
                let hk_box = Arc::clone(&hotkey_mailbox);
                let pause_box = Arc::clone(&pause_mailbox);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = weak.upgrade() {
                        match ev {
                            ServiceEvent::ClipboardChanged(_, _, _) => {
                                app.invoke_section_changed("__clipboard_updated".into());
                            }
                            ServiceEvent::OpenClipboard => {
                                app.invoke_section_changed("__open_history".into());
                            }
                            ServiceEvent::OpenEmoji => {
                                app.invoke_section_changed("__open_emoji".into());
                            }
                            ServiceEvent::ShowSafeModeWarning => {
                                app.invoke_section_changed("__show_safe_mode_warning".into());
                            }
                            ServiceEvent::PauseStateChanged { state, seq, source } => {
                                if let Ok(mut q) = pause_box.lock() {
                                    q.push_back(PauseUiEvent { state, seq, source });
                                }
                                app.invoke_section_changed("__pause_event".into());
                            }
                            ServiceEvent::ClearUnpinned => {
                                app.invoke_section_changed("__open_clear".into());
                            }
                            ServiceEvent::OpenSettings => {
                                app.invoke_section_changed("__open_settings".into());
                            }
                            ServiceEvent::MainHotkeyStaged {
                                req_id,
                                hotkey,
                                previous,
                                result,
                                restore_error,
                            } => {
                                if let Ok(mut q) = hk_box.lock() {
                                    q.push_back(HotkeyUiEvent::MainStaged {
                                        req_id,
                                        hotkey,
                                        previous,
                                        result,
                                        restore_error,
                                    });
                                }
                                app.invoke_section_changed("__hotkey_event".into());
                            }
                            ServiceEvent::MainHotkeyCommitted {
                                req_id,
                                hotkey,
                                committed,
                                active_hotkey,
                            } => {
                                if let Ok(mut q) = hk_box.lock() {
                                    q.push_back(HotkeyUiEvent::MainCommitted {
                                        req_id,
                                        hotkey,
                                        committed,
                                        active_hotkey,
                                    });
                                }
                                app.invoke_section_changed("__hotkey_event".into());
                            }
                            ServiceEvent::MainHotkeyAborted {
                                req_id,
                                previous,
                                restore_result,
                            } => {
                                if let Ok(mut q) = hk_box.lock() {
                                    q.push_back(HotkeyUiEvent::MainAborted {
                                        req_id,
                                        previous,
                                        restore_result,
                                    });
                                }
                                app.invoke_section_changed("__hotkey_event".into());
                            }
                            ServiceEvent::StartupHotkeyFailed { hotkey, error } => {
                                if let Ok(mut q) = hk_box.lock() {
                                    q.push_back(HotkeyUiEvent::StartupFailed { hotkey, error });
                                }
                                app.invoke_section_changed("__hotkey_event".into());
                            }
                            ServiceEvent::EmojiHotkeysApplied {
                                req_id,
                                replace_win_emoji,
                                result,
                            } => {
                                if let Ok(mut q) = hk_box.lock() {
                                    q.push_back(HotkeyUiEvent::EmojiApplied {
                                        req_id,
                                        replace_win_emoji,
                                        result,
                                    });
                                }
                                app.invoke_section_changed("__hotkey_event".into());
                            }
                            ServiceEvent::Quit => {
                                let _ = slint::quit_event_loop();
                            }
                        }
                    }
                });
            }
        })
        .expect("spawn ui bridge");
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Barrier;

    fn sample_rgba(seed: u8) -> RgbaImage {
        let mut img = RgbaImage::new(8, 8);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgba([
                seed.wrapping_add(x as u8),
                seed.wrapping_mul(3).wrapping_add(y as u8),
                120,
                255,
            ]);
        }
        img
    }

    /// Deterministic two-thread regression test for R4-02:
    /// Thread 1 (Undo expiration / cleanup) acquires the DB lock, takes a `protected_filenames()`
    /// snapshot BEFORE the worker registers `begin_in_flight`, and waits briefly before deleting
    /// the old PNG files on disk. Thread 2 (image worker) runs `save_and_insert_image_rgba`
    /// concurrently for the exact same image hash.
    ///
    /// Because `begin_in_flight()` is synchronized with `db.lock()`, Thread 2 blocks until
    /// Thread 1 finishes unlinking the old PNG and releases `db.lock()`, then sees the files are
    /// absent, rewrites fresh PNGs, and inserts a live row pointing to existing files on disk.
    #[test]
    fn concurrent_recopy_and_undo_expiration_never_leaves_dangling_png() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");
        let db = Arc::new(Mutex::new(
            Database::open(&dir.path().join("h.db"), &img_dir).unwrap(),
        ));
        let cfg = Config::default();
        let policy = RuntimePolicy::from_config(&cfg, false);
        let lifecycle = ImageLifecycle::new();

        let rgba = sample_rgba(77);
        let hash = compute_image_hash(&rgba);
        let saved = save_rgba_image_with_hash(&rgba, &img_dir, hash.clone()).unwrap();
        assert!(saved.full_path.exists() && saved.thumb_path.exists());

        // Seed DB row, then delete it into pending_undo so Undo expiration is ready to run
        let deleted = {
            let d = db.lock().unwrap();
            let id = d
                .insert_image(
                    &saved.content_hash,
                    &saved.full_path,
                    &saved.thumb_path,
                    saved.width,
                    saved.height,
                    saved.byte_size,
                    "SnippingTool.exe",
                )
                .unwrap();
            let rec = d.delete_by_id(id).unwrap().expect("deleted");
            lifecycle.set_pending_undo(Some(&rec));
            rec
        };

        let barrier = Arc::new(Barrier::new(2));

        // Thread 1: Undo expiration holds DB lock, takes snapshot (NOT containing worker's claim),
        // releases barrier so worker races straight into `begin_in_flight`, pauses while holding DB
        // lock so worker is guaranteed to hit the DB lock, then unlinks the PNG files.
        let db1 = Arc::clone(&db);
        let lc1 = lifecycle.clone();
        let b1 = Arc::clone(&barrier);
        let t_cleanup = std::thread::spawn(move || {
            let d = db1.lock().unwrap();
            lc1.set_pending_undo(None);
            let stale_snapshot = lc1.protected_filenames();
            assert!(!stale_snapshot.contains(&format!("{hash}.png")));
            b1.wait();
            // Give Thread 2 plenty of time to reach `db.lock()` inside `save_and_insert_image_rgba`
            std::thread::sleep(Duration::from_millis(40));
            d.cleanup_image_files_if_unreferenced_with_protected(&deleted, &stale_snapshot);
        });

        // Thread 2: Image worker re-copies the exact same screenshot concurrently
        let db2 = Arc::clone(&db);
        let pol2 = policy.clone();
        let lc2 = lifecycle.clone();
        let img_dir2 = img_dir.clone();
        let rgba2 = rgba.clone();
        let b2 = Arc::clone(&barrier);
        let t_worker = std::thread::spawn(move || {
            b2.wait();
            save_and_insert_image_rgba(
                &db2,
                &pol2,
                &lc2,
                &img_dir2,
                &rgba2,
                "SnippingTool.exe",
                |ret| !ret.capture_allowed,
            )
        });

        t_cleanup.join().unwrap();
        let inserted = t_worker.join().unwrap();

        assert!(inserted, "Worker must succeed in saving and inserting re-copied image");
        let rows = db.lock().unwrap().list_all().unwrap();
        assert_eq!(rows.len(), 1, "DB must contain the re-copied image row");
        assert!(
            saved.full_path.exists(),
            "Full PNG must exist on disk after concurrent cleanup + re-copy (R4-02)"
        );
        assert!(
            saved.thumb_path.exists(),
            "Thumb PNG must exist on disk after concurrent cleanup + re-copy (R4-02)"
        );
    }

    /// Regression test for R4-03: changing `excluded_apps` or `ignore_passwords` while an
    /// image capture is in-flight cancels insertion before DB write and removes unreferenced PNGs.
    #[test]
    fn privacy_change_mid_flight_cancels_image_insert_and_cleans_up_png() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");
        let db = Arc::new(Mutex::new(
            Database::open(&dir.path().join("h.db"), &img_dir).unwrap(),
        ));
        let mut cfg = Config::default();
        let policy = RuntimePolicy::from_config(&cfg, false);
        let lifecycle = ImageLifecycle::new();

        let rgba = sample_rgba(19);
        let hash = compute_image_hash(&rgba);
        let (full_path, thumb_path) = image_paths_for_hash(&img_dir, &hash);

        let captured_policy_gen = policy.privacy_snapshot().privacy_gen;
        let mutated_once = AtomicBool::new(false);

        // Simulate privacy rule changing AFTER `begin_in_flight` succeeded (first check passes,
        // then user adds an excluded app while PNG is encoding, so second check sees new privacy_gen).
        let inserted = save_and_insert_image_rgba(
            &db,
            &policy,
            &lifecycle,
            &img_dir,
            &rgba,
            "SecretApp.exe",
            |ret| {
                if !mutated_once.swap(true, Ordering::SeqCst) {
                    // First call (before encoding): still matches captured_policy_gen;
                    // now trigger privacy rule update while encoding runs.
                    cfg.excluded_apps.push("SecretApp.exe".into());
                    policy.publish_from_config(&cfg, false);
                    return ret.privacy_gen != captured_policy_gen;
                }
                !ret.capture_allowed || ret.privacy_gen != captured_policy_gen
            },
        );

        assert!(!inserted, "In-flight capture must be cancelled when privacy_gen changes");
        assert!(db.lock().unwrap().list_all().unwrap().is_empty());
        assert!(!full_path.exists(), "Cancelled capture must clean up unreferenced full PNG");
        assert!(!thumb_path.exists(), "Cancelled capture must clean up unreferenced thumb PNG");
    }

    #[test]
    fn qr_worker_coalesces_rapid_previews_and_skips_stale_disk_decodes() {
        use std::sync::atomic::{AtomicU64, AtomicUsize};

        let worker: QrWorkerHandle = Arc::new(Mutex::new(QrWorkerState::default()));
        let qr_seq = Arc::new(AtomicU64::new(1));
        let mailbox: QrMailbox = Arc::new(Mutex::new(VecDeque::new()));
        let decode_calls = Arc::new(AtomicUsize::new(0));
        let notify_calls = Arc::new(AtomicUsize::new(0));
        let started_first = Arc::new(Barrier::new(2));
        let release_first = Arc::new(Barrier::new(2));

        let dc1 = Arc::clone(&decode_calls);
        let sf1 = Arc::clone(&started_first);
        let rf1 = Arc::clone(&release_first);
        let nc1 = Arc::clone(&notify_calls);
        enqueue_qr_scan_with(
            &worker,
            Arc::clone(&qr_seq),
            Arc::clone(&mailbox),
            QrJob {
                req_seq: 1,
                clip_id: 101,
                img_path: PathBuf::from("img1.png"),
            },
            move |p| {
                dc1.fetch_add(1, Ordering::SeqCst);
                if p == Path::new("img1.png") {
                    sf1.wait();
                    rf1.wait();
                }
                DecodedQr::parse(&format!("decoded:{}", p.display()))
            },
            move || {
                nc1.fetch_add(1, Ordering::SeqCst);
            },
        );

        // Wait until job 1 is mid-decode
        started_first.wait();

        // Rapidly switch previews: job 2 -> job 3 -> job 4 while job 1 is still decoding
        for (seq, cid, name) in [(2, 102, "img2.png"), (3, 103, "img3.png"), (4, 104, "img4.png")] {
            qr_seq.store(seq, Ordering::SeqCst);
            enqueue_qr_scan_with(
                &worker,
                Arc::clone(&qr_seq),
                Arc::clone(&mailbox),
                QrJob {
                    req_seq: seq,
                    clip_id: cid,
                    img_path: PathBuf::from(name),
                },
                |_| unreachable!("worker is already running and coalesces via pending slot"),
                || {},
            );
        }

        // Release job 1; worker discards job 1 (stale), skips jobs 2 & 3 (coalesced), decodes ONLY job 4!
        release_first.wait();

        // Wait for worker thread to exit cleanly (running == false)
        for _ in 0..200 {
            if !worker.lock().unwrap().running {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !worker.lock().unwrap().running,
            "QR worker thread must exit immediately when idle"
        );
        assert_eq!(
            decode_calls.load(Ordering::SeqCst),
            2,
            "Only job 1 (already started) and final job 4 should ever be decoded"
        );
        let results: Vec<_> = mailbox.lock().unwrap().drain(..).collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].req_seq, 4);
        assert_eq!(results[0].clip_id, 104);
        assert_eq!(
            results[0].decoded.as_ref().map(|d| d.raw_text.as_str()),
            Some("decoded:img4.png")
        );
        assert_eq!(notify_calls.load(Ordering::SeqCst), 1);
    }
}
