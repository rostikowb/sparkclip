pub mod callbacks;
pub mod controller;
pub mod format;
pub mod runtime_policy;
pub mod workers;

use crate::app::callbacks::register_all_callbacks;
use crate::app::controller::Controller;
use crate::app::runtime_policy::RuntimePolicy;
use crate::app::workers::{
    spawn_search_norm_backfill_worker, start_workers, HotkeyMailbox, OcrMailbox,
    PasteErrorMailbox, PauseMailbox, QrMailbox, TransformMailbox, UiMailboxes, UpdateMailbox,
};
use crate::config::{resolve_startup_pause_state, Config, PauseState, WindowPosition};
use crate::i18n;
use crate::storage::db::Database;
use crate::storage::image_lifecycle::ImageLifecycle;
use crate::win32::service::{now_unix_secs, set_pause_state};
use crate::win32::system::{
    is_autostart_enabled, is_running_elevated, is_windows_clipboard_history_disabled,
    show_fatal_error_dialog,
};
use crate::win32::window::position_and_show_popup;
use crate::AppWindow;

use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub fn run_app(
    start_minimized: bool,
    open_settings_on_start: bool,
) -> Result<(), slint::PlatformError> {
    let load_res = Config::load_checked();
    let safe_mode = load_res.corrupted;
    let mut config = load_res.config;
    config.elevated_mode = is_running_elevated() || config.elevated_mode;
    config.startup = is_autostart_enabled() || config.elevated_mode;
    config.disable_win_clipboard = is_windows_clipboard_history_disabled();

    // Evaluate persisted pause state across restart (Recording / Indefinite / Until(ts)).
    // Safe Mode remains an independent higher-priority protective state via Config::is_safe_mode()
    // and RuntimePolicy::capture_allowed = false.
    let (startup_pause, expired_on_startup) =
        resolve_startup_pause_state(config.persisted_pause_state(), now_unix_secs());
    if expired_on_startup {
        config.set_persisted_pause_state(PauseState::Recording);
        if !safe_mode {
            let _ = config.save_implicit();
        }
    }
    set_pause_state(startup_pause);

    let db_path = Config::db_path();
    let images_dir = Config::images_dir();
    let db = match Database::open(&db_path, &images_dir) {
        Ok(d) => Arc::new(Mutex::new(d)),
        Err(err) => {
            let text = config.lang.text();
            let msg = i18n::format(
                text.database_error,
                &[("path", &db_path.display()), ("error", &err)],
            );
            show_fatal_error_dialog(text.database_error_title, &msg);
            std::process::exit(1);
        }
    };

    let policy = RuntimePolicy::from_config(&config, safe_mode);
    let lifecycle = ImageLifecycle::new();

    // Initial retention prune (atomically gated by RuntimePolicy) + fail-closed orphan PNG cleanup
    if let Ok(d) = db.lock() {
        let ret = policy.retention_snapshot();
        let protected = lifecycle.protected_filenames();
        if ret.pruning_allowed {
            let _ = d.prune_with_protected(ret.history_limit, ret.retention_days, &protected);
        }
        let _ = d.cleanup_orphaned_images_with_protected(&protected);
    }

    // R3-08: Cursor-based background search_norm migration (spawns only if legacy rows exist)
    spawn_search_norm_backfill_worker(Arc::clone(&db));

    let app = AppWindow::new()?;

    let ocr_mailbox: OcrMailbox = Arc::new(Mutex::new(VecDeque::new()));
    let qr_mailbox: QrMailbox = Arc::new(Mutex::new(VecDeque::new()));
    let transform_mailbox: TransformMailbox = Arc::new(Mutex::new(VecDeque::new()));
    let update_mailbox: UpdateMailbox = Arc::new(Mutex::new(None));
    let paste_error_mailbox: PasteErrorMailbox = Arc::new(Mutex::new(VecDeque::new()));
    let hotkey_mailbox: HotkeyMailbox = Arc::new(Mutex::new(VecDeque::new()));
    let pause_mailbox: PauseMailbox = Arc::new(Mutex::new(VecDeque::new()));

    let service = start_workers(
        &config,
        Arc::clone(&db),
        policy.clone(),
        lifecycle.clone(),
        Arc::clone(&hotkey_mailbox),
        Arc::clone(&pause_mailbox),
        app.as_weak(),
    );

    let ctrl = Rc::new(RefCell::new(Controller::new(
        config,
        db,
        service,
        policy,
        lifecycle,
        Arc::clone(&paste_error_mailbox),
        Arc::clone(&qr_mailbox),
    )));

    // Configure HWND immediately (no D3D11 allocation until first visible frame)
    {
        let mut c = ctrl.borrow_mut();
        let h = c.ensure_hwnd(&app);
        c.apply_theme(&app);
        c.render_current_section(&app);
        if open_settings_on_start {
            app.set_page("settings".into());
        }
        if !start_minimized && h != 0 {
            position_and_show_popup(h, 440.0, 580.0, WindowPosition::Center, 0);
            let _ = app.show();
            c.popup_visible = true;
            if open_settings_on_start {
                c.start_focus_watcher(&app, &ctrl);
            } else {
                app.invoke_focus_search();
            }
        }
    }

    let _update_timers = register_all_callbacks(
        &app,
        &ctrl,
        UiMailboxes {
            ocr: ocr_mailbox,
            qr: qr_mailbox,
            transform: transform_mailbox,
            update: update_mailbox,
            paste_error: paste_error_mailbox,
            hotkey: hotkey_mailbox,
            pause: pause_mailbox,
        },
    );

    // Run until explicit Tray -> Quit (never exits when popup is hidden!)
    let res = slint::run_event_loop_until_quit();
    ctrl.borrow().service.shutdown();
    res
}
