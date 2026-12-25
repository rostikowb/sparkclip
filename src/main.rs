#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod diagnostics;
mod i18n;
mod qr;
mod search;
mod storage;
mod transform;
mod updater;
mod win32;

use crate::config::Config;
use crate::updater::handle_cli_apply_update;
use crate::win32::dcomp_backend;
use crate::win32::service::{
    acquire_single_instance, acquire_single_instance_with_wait, request_existing_instance_quit,
};
use crate::win32::system::{
    install_elevated_task, remove_elevated_task, set_autostart, show_fatal_error_dialog,
};
use std::time::Duration;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    diagnostics::install_panic_hook();

    // Handle self-update helper mode before single-instance mutex
    if let Some(code) = handle_cli_apply_update() {
        std::process::exit(code);
    }

    let install_elevated_arg = std::env::args().any(|a| a == "--install-elevated-task");
    let remove_elevated_arg = std::env::args().any(|a| a == "--remove-elevated-task");
    let relaunch_arg = std::env::args().any(|a| a == "--relaunch");
    let mut open_settings_on_start = false;

    if install_elevated_arg {
        let ok = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| install_elevated_task(&exe))
            .is_ok();
        if ok {
            let loaded = Config::load_checked();
            if !loaded.corrupted {
                let mut cfg = loaded.config;
                cfg.elevated_mode = true;
                cfg.startup = true;
                let _ = cfg.save_explicit();
            }
        }
        if !relaunch_arg {
            std::process::exit(if ok { 0 } else { 1 });
        }
        let _ = request_existing_instance_quit();
        open_settings_on_start = true;
    } else if remove_elevated_arg {
        let ok = remove_elevated_task().is_ok();
        if ok {
            let loaded = Config::load_checked();
            if !loaded.corrupted {
                let mut cfg = loaded.config;
                cfg.elevated_mode = false;
                if cfg.startup {
                    let _ = set_autostart(true);
                }
                let _ = cfg.save_explicit();
            }
        }
        std::process::exit(if ok { 0 } else { 1 });
    }

    // Ensure only a single SparkClip instance runs
    let Some(_instance_guard) = (if relaunch_arg {
        acquire_single_instance_with_wait(Duration::from_secs(3))
    } else {
        acquire_single_instance()
    }) else {
        return Ok(());
    };

    let start_minimized = std::env::args().any(|a| a == "--minimized" || a == "-m");

    if let Err(err) = dcomp_backend::install() {
        let text = Config::load_checked().config.lang.text();
        show_fatal_error_dialog(
            text.startup_error_title,
            &i18n::format(text.startup_error, &[("error", &err)]),
        );
        return Err(err);
    }

    app::run_app(start_minimized, open_settings_on_start)
}
