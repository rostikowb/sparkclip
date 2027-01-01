use crate::app::controller::{latest_current_paste_feedback, parse_context_clip_id, Controller};
use crate::app::workers::{
    OcrMailbox, OcrUiResult, TransformMailbox, TransformTarget, UiMailboxes, UpdateMailbox,
};
use crate::config::{AccentMode, Config, MaterialMode, PauseState, ThemeMode, WindowPosition};
use crate::diagnostics;
use crate::i18n::Language;
use crate::storage::classifier::{safe_web_url_for_open, ClipKind};
use crate::storage::db::{clamp_custom_title_draft, count_custom_title_chars, Database};
use crate::transform::TransformKind;
use crate::updater::{
    cleanup_stale_update_files, download_and_launch_update, fetch_latest_release,
};
use crate::win32::clipboard::{current_clipboard_seq, write_text};
use crate::win32::ocr::recognize_image_file_with_options;
use crate::win32::save_dialog::save_png_dialog;
use crate::win32::service::{
    now_unix_secs, PAUSE_DURATION_15M, PAUSE_DURATION_1H, PAUSE_DURATION_30M, PAUSE_DURATION_5M,
};
use crate::win32::system::{
    is_elevated_task_enabled, is_registry_autostart_enabled, is_running_elevated,
    launch_elevated_self, open_in_explorer, open_shell_path, remove_elevated_task, set_autostart,
    set_windows_clipboard_history_disabled,
};
use crate::AppWindow;

use slint::{ComponentHandle, Image, SharedString, Timer, TimerMode};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub struct UpdateTimers {
    pub _startup: Timer,
    pub _periodic: Timer,
}

pub fn register_all_callbacks(
    app: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    mailboxes: UiMailboxes,
) -> UpdateTimers {
    register_window_and_section_callbacks(app, ctrl, mailboxes.clone());
    register_list_and_picker_callbacks(app, ctrl);
    register_clip_action_callbacks(app, ctrl);
    register_preview_editor_and_tools_callbacks(app, ctrl, mailboxes.ocr, mailboxes.transform.clone());
    register_context_menu_callbacks(app, ctrl, mailboxes.transform);
    register_settings_callbacks(app, ctrl);
    register_updater_and_diagnostics_callbacks(app, ctrl, mailboxes.update)
}

fn register_window_and_section_callbacks(
    app: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    mailboxes: UiMailboxes,
) {
    let UiMailboxes {
        ocr: ocr_mailbox,
        qr: qr_mailbox,
        transform: transform_mailbox,
        update: update_mailbox,
        paste_error: paste_error_mailbox,
        hotkey: hotkey_mailbox,
        pause: pause_mailbox,
    } = mailboxes;
    // Virtualized viewport scroll handler
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_clips_scrolled(move |scroll_y| {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut().sync_visible_clips(&app, scroll_y, false);
        });
    }

    // Intercept window close (Alt+F4) -> hide instead of quitting
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.window().on_close_requested(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.borrow_mut().hide_popup_window(&app);
            }
            slint::CloseRequestResponse::KeepWindowShown
        });
    }

    // Section changes & internal wakeup commands
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_section_changed(move |sec| {
            let Some(app) = weak.upgrade() else { return };
            let s = sec.as_str();
            match s {
                "__open_history" => {
                    let already_open =
                        ctrl.borrow().popup_visible && ctrl.borrow().section == "history";
                    if already_open {
                        ctrl.borrow_mut().hide_popup_window(&app);
                    } else {
                        ctrl.borrow_mut().open_popup(&app, "history", &ctrl);
                    }
                    return;
                }
                "__open_emoji" => {
                    let already_open =
                        ctrl.borrow().popup_visible && ctrl.borrow().section == "emoji";
                    if already_open {
                        ctrl.borrow_mut().hide_popup_window(&app);
                    } else {
                        ctrl.borrow_mut().open_popup(&app, "emoji", &ctrl);
                    }
                    return;
                }
                "__open_settings" => {
                    let mut c = ctrl.borrow_mut();
                    c.open_popup(&app, "history", &ctrl);
                    c.config.elevated_mode = is_running_elevated() || is_elevated_task_enabled();
                    c.config.startup = is_registry_autostart_enabled() || c.config.elevated_mode;
                    c.sync_settings_props(&app);
                    app.set_page("settings".into());
                    return;
                }
                "__hotkey_event" => {
                    let drained: Vec<_> = hotkey_mailbox
                        .lock()
                        .map(|mut q| q.drain(..).collect())
                        .unwrap_or_default();
                    let mut c = ctrl.borrow_mut();
                    for ev in drained {
                        c.handle_hotkey_ui_event(ev, &app, &ctrl);
                    }
                    return;
                }
                "__open_clear" => {
                    ctrl.borrow_mut().open_popup(&app, "history", &ctrl);
                    if app.get_has_unpinned() {
                        app.set_active_overlay("confirm-clear".into());
                    }
                    return;
                }
                "__clipboard_updated" => {
                    let mut c = ctrl.borrow_mut();
                    if c.popup_visible {
                        if app.get_active_overlay().as_str() == "context" {
                            app.set_active_overlay(SharedString::default());
                        }
                        c.reload_from_db();
                        c.render_current_section(&app);
                    }
                    return;
                }
                "__show_safe_mode_warning" => {
                    ctrl.borrow_mut().show_safe_mode_warning(&app, &ctrl);
                    return;
                }
                "__pause_event" => {
                    let drained: Vec<_> = pause_mailbox
                        .lock()
                        .map(|mut q| q.drain(..).collect())
                        .unwrap_or_default();
                    let mut c = ctrl.borrow_mut();
                    for ev in drained {
                        c.handle_pause_ui_event(ev, &app, &ctrl);
                    }
                    return;
                }
                "__paste_error" => {
                    let drained: Vec<_> = paste_error_mailbox
                        .lock()
                        .map(|mut q| q.drain(..).collect())
                        .unwrap_or_default();
                    let mut c = ctrl.borrow_mut();
                    let cur_seq = c.paste_seq.load(std::sync::atomic::Ordering::SeqCst);
                    let cur_clip_seq = current_clipboard_seq();
                    if let Some(fb) =
                        latest_current_paste_feedback(drained, cur_seq, cur_clip_seq)
                    {
                        let msg = fb.message.text(c.config.lang);
                        let is_error = fb.message.is_error();
                        if c.popup_visible {
                            c.show_notice(&app, msg, is_error, false, app.as_weak(), &ctrl);
                        } else {
                            // Popup is already hidden after async paste: show non-intrusive
                            // Windows tray notification AND queue toast for next reopen.
                            c.service.show_tray_notice("SparkClip", msg, is_error);
                            c.pending_paste_error = Some((fb, std::time::Instant::now()));
                        }
                    }
                    return;
                }
                "__ocr_done" => {
                    let drained: Vec<_> = ocr_mailbox
                        .lock()
                        .map(|mut q| q.drain(..).collect())
                        .unwrap_or_default();
                    let mut c = ctrl.borrow_mut();
                    for res in drained {
                        c.handle_ocr_ui_result(res, &app, &ctrl);
                    }
                    return;
                }
                "__qr_done" => {
                    let drained: Vec<_> = qr_mailbox
                        .lock()
                        .map(|mut q| q.drain(..).collect())
                        .unwrap_or_default();
                    let mut c = ctrl.borrow_mut();
                    for res in drained {
                        c.handle_qr_ui_result(res, &app);
                    }
                    return;
                }
                "__transform_done" => {
                    let drained: Vec<_> = transform_mailbox
                        .lock()
                        .map(|mut q| q.drain(..).collect())
                        .unwrap_or_default();
                    let mut c = ctrl.borrow_mut();
                    for res in drained {
                        c.apply_transform_result(res, &app, &ctrl);
                    }
                    return;
                }
                "__update_done" => {
                    app.set_update_checking(false);
                    let payload = update_mailbox.lock().ok().and_then(|mut g| g.take());
                    let Some((manual, res)) = payload else { return };
                    let mut c = ctrl.borrow_mut();
                    if res.is_ok() {
                        c.config.last_update_check = Database::now_secs();
                        let _ = c.config.save_implicit();
                    }

                    match res {
                        Ok(Some(rel)) => {
                            if !manual && rel.version == c.config.skipped_version {
                                return;
                            }
                            c.latest_release = Some(rel);
                            c.sync_settings_props(&app);
                            if manual {
                                app.set_update_status(SharedString::default());
                                app.set_page("update".into());
                            }
                        }
                        Ok(None) => {
                            if manual {
                                c.latest_release = None;
                                c.sync_settings_props(&app);
                                let msg = c.config.lang.text().update_current;
                                c.show_notice(&app, msg, false, false, app.as_weak(), &ctrl);
                            }
                        }
                        Err(_) => {
                            if manual {
                                let msg = c.config.lang.text().update_check_failed;
                                c.show_notice(&app, msg, true, false, app.as_weak(), &ctrl);
                            }
                        }
                    }
                    return;
                }
                _ => {}
            }

            let mut c = ctrl.borrow_mut();
            if app.get_page().as_str() == "list" {
                let sy = if c.is_picker() {
                    app.get_picker_scroll_y()
                } else {
                    app.get_list_scroll_y()
                };
                c.view_mut().scroll_y = sy;
            }
            c.clear_notice(&app);
            c.clear_editor_ocr_state(&app);
            c.clear_preview_qr(&app);
            c.preview_item = None;
            c.pending_focus_clip_id = None;
            c.cancel_pending_transform(&app);
            c.section = s.to_string();
            app.set_page("list".into());
            c.render_current_section(&app);
            let restore_y = c.view().scroll_y;
            if c.is_picker() {
                app.set_picker_scroll_y(restore_y);
            } else {
                app.set_list_scroll_y(restore_y);
                c.sync_visible_clips(&app, restore_y, true);
            }
            app.invoke_focus_search();
        });
    }
}

fn register_list_and_picker_callbacks(app: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    // Search changed
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_search_changed(move |query| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let prev_q = c.view().query.clone();
            let new_q = query.to_string();
            if prev_q != new_q {
                if app.get_active_overlay().as_str() == "context" {
                    app.set_active_overlay(SharedString::default());
                }
                c.view_mut().query = new_q;
                c.view_mut().selected_index = 0;
                c.view_mut().scroll_y = 0.0;
                app.set_list_scroll_y(0.0);
                app.set_picker_scroll_y(0.0);
            }
            c.render_current_section(&app);
        });
    }

    // Type filter changed
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_filter_changed(move |f| {
            let Some(app) = weak.upgrade() else { return };
            if app.get_active_overlay().as_str() == "context" {
                app.set_active_overlay(SharedString::default());
            }
            let mut c = ctrl.borrow_mut();
            c.view_mut().filter = f.to_string();
            c.view_mut().selected_index = 0;
            c.view_mut().scroll_y = 0.0;
            app.set_list_scroll_y(0.0);
            c.render_current_section(&app);
        });
    }

    // Direct selection
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_select_index(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let max_len = if c.is_picker() {
                c.shown_glyphs.len()
            } else {
                c.shown_clips.len()
            };
            if max_len == 0 {
                return;
            }
            let clamped = (idx.max(0) as usize).min(max_len - 1);
            c.view_mut().selected_index = clamped;
            app.set_selected_index(clamped as i32);
            if c.is_picker() {
                c.sync_selected_glyph_footer(&app);
            } else {
                c.sync_selected_clip_meta(&app);
            }
        });
    }

    // Keyboard linear selection move
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_move_selection(move |delta| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let max_len = if c.is_picker() {
                c.shown_glyphs.len()
            } else {
                c.shown_clips.len()
            };
            if max_len == 0 {
                return;
            }
            let cur = c.view().selected_index as isize;
            let next = if delta <= -1000 {
                0
            } else if delta >= 1000 {
                (max_len - 1) as isize
            } else {
                (cur + delta as isize).clamp(0, (max_len - 1) as isize)
            } as usize;

            c.view_mut().selected_index = next;
            app.set_selected_index(next as i32);
            if c.is_picker() {
                c.sync_selected_glyph_footer(&app);
            } else {
                c.sync_selected_clip_meta(&app);
                c.scroll_selected_clip_visible(&app);
            }
        });
    }

    // Keyboard vertical grid navigation in Emoji/Symbols picker
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_move_picker_vertical(move |dir| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            if c.shown_glyphs.is_empty() {
                return;
            }
            let cur = c.view().selected_index;
            let Some(cur_entry) = c.shown_glyphs.get(cur) else { return };
            let cur_row = cur_entry.row_index as isize;
            let target_row = cur_row + dir as isize;
            if target_row < 0 {
                return;
            }
            let cur_x_frac = if cur_entry.is_kaomoji_row {
                (cur_entry.col_index as f32 + 0.5) / 3.0
            } else {
                (cur_entry.col_index as f32 + 0.5) / 8.0
            };

            let mut best: Option<(usize, f32)> = None;
            for (i, e) in c.shown_glyphs.iter().enumerate() {
                if e.row_index as isize == target_row {
                    let xf = if e.is_kaomoji_row {
                        (e.col_index as f32 + 0.5) / 3.0
                    } else {
                        (e.col_index as f32 + 0.5) / 8.0
                    };
                    let dist = (xf - cur_x_frac).abs();
                    if best.map(|(_, d)| dist < d).unwrap_or(true) {
                        best = Some((i, dist));
                    }
                }
            }
            if let Some((next_idx, _)) = best {
                c.view_mut().selected_index = next_idx;
                app.set_selected_index(next_idx as i32);
                c.sync_selected_glyph_footer(&app);
            }
        });
    }

    // Picker category jump
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_picker_category_clicked(move |gi| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let g = gi.max(0) as usize;
            if let Some(first_idx) = c.shown_glyphs.iter().position(|e| e.group_index == g) {
                c.view_mut().selected_index = first_idx;
                app.set_selected_index(first_idx as i32);
                c.sync_selected_glyph_footer(&app);
            }
            if let Some(&y) = c.picker_group_offsets.get(g) {
                app.invoke_scroll_picker_to(y);
            }
            app.invoke_focus_search();
        });
    }
}

fn register_clip_action_callbacks(app: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    // Paste clip (Enter / Shift+Enter / click / 1..9)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_paste_clip(move |idx, plain| {
            let Some(app) = weak.upgrade() else { return };
            let rec_opt = {
                let c = ctrl.borrow();
                if app.get_page().as_str() == "preview" {
                    c.preview_item.clone()
                } else {
                    c.shown_clips
                        .get(idx.max(0) as usize)
                        .and_then(|s| c.load_full_record(s.id))
                }
            };
            if let Some(rec) = rec_opt {
                ctrl.borrow_mut().paste_clip_record(&app, rec, plain, &ctrl);
            }
        });
    }

    // Paste glyph (click)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_paste_glyph(move |glyph| {
            let Some(app) = weak.upgrade() else { return };
            let g = glyph.to_string();
            let mut c = ctrl.borrow_mut();
            if c.section == "emoji" {
                c.config.push_recent_emoji(&g);
            } else {
                c.config.push_recent_symbol(&g);
            }
            let _ = c.config.save_implicit();
            c.paste_text_and_hide(&app, &g, &ctrl);
        });
    }

    // Paste currently selected glyph (Enter)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_paste_current_glyph(move || {
            let Some(app) = weak.upgrade() else { return };
            let glyph_opt = {
                let c = ctrl.borrow();
                c.shown_glyphs
                    .get(c.view().selected_index)
                    .map(|e| e.glyph.glyph.to_string())
            };
            if let Some(g) = glyph_opt {
                let mut c = ctrl.borrow_mut();
                if c.section == "emoji" {
                    c.config.push_recent_emoji(&g);
                } else {
                    c.config.push_recent_symbol(&g);
                }
                let _ = c.config.save_implicit();
                c.paste_text_and_hide(&app, &g, &ctrl);
            }
        });
    }

    // Copy selected without hiding (Ctrl+C)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_copy_selected(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let ok = if c.is_picker() {
                c.cancel_pending_transform(&app);
                let _ = c.next_paste_seq();
                c.shown_glyphs
                    .get(c.view().selected_index)
                    .map(|e| write_text(e.glyph.glyph).is_written())
                    .unwrap_or(false)
            } else {
                let from_preview = app.get_page().as_str() == "preview";
                let rec = if from_preview {
                    c.preview_item.clone()
                } else {
                    c.shown_clips
                        .get(c.view().selected_index)
                        .and_then(|s| c.load_full_record(s.id))
                };
                rec.map(|r| c.copy_clip_record(&app, &r, from_preview))
                    .unwrap_or(false)
            };
            let msg = if ok {
                c.config.lang.text().copied
            } else {
                c.config.lang.text().copy_failed
            };
            c.show_notice(&app, msg, !ok, false, app.as_weak(), &ctrl);
        });
    }

    // Pin / Unpin (Ctrl+P / button)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_toggle_pin_clip(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let id_opt = if app.get_page().as_str() == "preview" {
                c.preview_item.as_ref().map(|r| r.id)
            } else {
                c.shown_clips.get(idx.max(0) as usize).map(|r| r.id)
            };
            let Some(id) = id_opt else { return };
            let Some(pinned_now) = c
                .db
                .lock()
                .ok()
                .and_then(|d| d.toggle_pin(id).ok())
            else {
                return;
            };
            c.reload_from_db();
            if app.get_page().as_str() == "preview" {
                let lang = c.config.lang;
                let mut pd = app.get_preview_data();
                if let Some(ref mut p) = c.preview_item {
                    p.pinned = pinned_now;
                    pd.title = Controller::preview_display_title(p, lang);
                }
                pd.pinned = pinned_now;
                app.set_preview_data(pd);
            } else {
                c.render_current_section(&app);
            }
            let msg = if pinned_now {
                c.config.lang.text().item_pinned
            } else {
                c.config.lang.text().item_unpinned
            };
            c.show_notice(&app, msg, false, false, app.as_weak(), &ctrl);
            app.invoke_focus_search();
        });
    }

    // Delete with 5s Undo
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_delete_clip(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let id_opt = if app.get_page().as_str() == "preview" {
                c.preview_item.as_ref().map(|r| r.id)
            } else {
                c.shown_clips.get(idx.max(0) as usize).map(|r| r.id)
            };
            let Some(id) = id_opt else { return };
            if c.delete_clip_for_undo(id).is_some() {
                c.cancel_pending_transform(&app);
                c.reload_from_db();
                if app.get_page().as_str() == "preview" {
                    c.clear_editor_ocr_state(&app);
                    c.clear_preview_qr(&app);
                    c.preview_item = None;
                    c.pending_focus_clip_id = None;
                    app.set_page("list".into());
                }
                c.render_current_section(&app);
                let msg = c.config.lang.text().item_deleted;
                c.show_notice(&app, msg, false, true, app.as_weak(), &ctrl);
                app.invoke_focus_search();
            }
        });
    }

    // Undo Delete
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_undo_delete(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            match c.restore_pending_undo() {
                Some(Ok(restored_id)) => {
                    c.notice_timer.stop();
                    app.set_notice_visible(false);
                    app.set_notice_has_undo(false);
                    c.reload_from_db();
                    c.render_current_section(&app);
                    if let Some(pos) = c.shown_clips.iter().position(|r| r.id == restored_id) {
                        c.view_mut().selected_index = pos;
                        app.set_selected_index(pos as i32);
                        c.sync_selected_clip_meta(&app);
                        c.scroll_selected_clip_visible(&app);
                    }
                    app.invoke_focus_search();
                }
                Some(Err(_)) => {
                    let msg = c.config.lang.text().restore_failed;
                    c.show_notice(&app, msg, true, true, app.as_weak(), &ctrl);
                }
                None => {}
            }
        });
    }

    // Explicit Pause duration / Indefinite / Resume (never confirms Safe Mode — R4-01, R4-05)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_pause_for(move |minutes| {
            let Some(app) = weak.upgrade() else { return };
            let target = match minutes {
                5 => PauseState::Until(now_unix_secs() + PAUSE_DURATION_5M),
                15 => PauseState::Until(now_unix_secs() + PAUSE_DURATION_15M),
                30 => PauseState::Until(now_unix_secs() + PAUSE_DURATION_30M),
                60 => PauseState::Until(now_unix_secs() + PAUSE_DURATION_1H),
                -1 => PauseState::Indefinite,
                _ => return,
            };
            ctrl.borrow_mut()
                .apply_user_pause_state(target, &app, &ctrl);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_resume_recording(move || {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut()
                .apply_user_pause_state(PauseState::Recording, &app, &ctrl);
        });
    }

    // Explicit Safe Mode confirmation (wired ONLY to the visible warning banner — R4-01)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_confirm_safe_mode(move || {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut().confirm_safe_mode_recording(&app, &ctrl);
        });
    }

    // Confirm clear unpinned
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_confirm_clear_unpinned(move || {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut().clear_unpinned_items(&app, &ctrl);
        });
    }
}

fn register_preview_editor_and_tools_callbacks(
    app: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    ocr_mailbox: OcrMailbox,
    transform_mailbox: TransformMailbox,
) {
    // Open Quick Preview (Space)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_preview(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let rec_opt = {
                let c = ctrl.borrow();
                c.shown_clips
                    .get(idx.max(0) as usize)
                    .and_then(|s| c.load_full_record(s.id))
            };
            if let Some(rec) = rec_opt {
                ctrl.borrow_mut().open_preview_for(&app, rec);
            }
        });
    }

    // Open Inline Editor
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_editor(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            c.clear_editor_ocr_state(&app);
            let text = c
                .preview_item
                .as_ref()
                .map(|r| r.text_content.clone())
                .unwrap_or_default();
            c.open_editor_with_working_copy(&app, text.clone(), text);
        });
    }

    // Track manual edits in working-copy editor
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_editor_text_edited(move |text| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            c.cancel_pending_transform(&app);
            if app.get_ocr_busy() {
                // Cancel any in-flight OCR re-run so it never overwrites active typing
                c.cancel_pending_ocr(&app);
            }
            let s = text.as_str();
            let modified = s != c.editor_original_text;
            c.editor_user_edited = modified;
            app.set_editor_can_reset(modified);
            app.set_editor_is_json(Controller::is_text_valid_json(s));
        });
    }

    // Chain transforms sequentially on current Editor working copy (never mutates ClipRecord or clipboard)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        let tf_box = Arc::clone(&transform_mailbox);
        app.on_transform_editor(move |kind_s| {
            let Some(app) = weak.upgrade() else { return };
            let Some(kind) = TransformKind::from_str(kind_s.as_str()) else {
                return;
            };
            let current = app.get_editor_text().to_string();
            ctrl.borrow_mut().start_transform(
                &app,
                &ctrl,
                &tf_box,
                current,
                kind,
                TransformTarget::EditorChain,
            );
        });
    }

    // Reset Editor working copy back to original text
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_reset_editor(move || {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut().reset_editor_to_original(&app);
        });
    }

    // Open External (Explorer for files / Default viewer for images)
    {
        let ctrl = Rc::clone(ctrl);
        app.on_open_external_preview(move || {
            let c = ctrl.borrow();
            if let Some(ref rec) = c.preview_item {
                match rec.kind {
                    ClipKind::File => {
                        if let Some(ref dir) = rec.file_dir {
                            open_in_explorer(dir, rec.files.first().map(|s| s.as_str()));
                        }
                    }
                    ClipKind::Image => {
                        if let Some(ref p) = rec.image_path {
                            open_shell_path(p);
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    // Paste / Copy from working-copy editor
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_paste_edited(move |text| {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut()
                .paste_editor_text(&app, text.as_str(), &ctrl);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_copy_edited(move |text| {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut()
                .copy_editor_text(&app, text.as_str(), &ctrl);
        });
    }

    // Navigation: Settings, Shortcuts, Excluded, Back, Dismiss
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_settings(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            c.cancel_pending_transform(&app);
            if app.get_page().as_str() == "list" {
                c.view_mut().scroll_y = app.get_list_scroll_y();
            }
            c.config.elevated_mode = is_running_elevated() || is_elevated_task_enabled();
            c.config.startup = is_registry_autostart_enabled() || c.config.elevated_mode;
            c.sync_settings_props(&app);
            app.set_page("settings".into());
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_shortcuts(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.borrow_mut().cancel_pending_transform(&app);
                app.set_page("keys".into());
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_excluded(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.borrow().sync_settings_props(&app);
                app.set_page("excluded".into());
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_go_back(move || {
            let Some(app) = weak.upgrade() else { return };
            let cur = app.get_page().to_string();
            match cur.as_str() {
                "editor" => {
                    let mut c = ctrl.borrow_mut();
                    c.cancel_pending_transform(&app);
                    c.clear_editor_ocr_state(&app);
                    app.set_page("preview".into());
                    app.invoke_focus_search();
                }
                "excluded" | "update" => {
                    ctrl.borrow().sync_settings_props(&app);
                    app.set_page("settings".into());
                }
                _ => {
                    let mut c = ctrl.borrow_mut();
                    if cur == "settings" {
                        c.apply_pending_retention_prune(&app, Some(&ctrl));
                    }
                    let pending_focus = if cur == "preview" {
                        c.ocr_seq = c.ocr_seq.wrapping_add(1);
                        app.set_ocr_busy(false);
                        c.cancel_pending_transform(&app);
                        c.pending_focus_clip_id.take()
                    } else {
                        None
                    };
                    c.clear_preview_qr(&app);
                    c.preview_item = None;
                    let mut pd = app.get_preview_data();
                    pd.full_image = Image::default();
                    app.set_preview_data(pd);
                    app.set_page("list".into());
                    c.render_current_section(&app);
                    if let Some(focus_id) = pending_focus && c.focus_clip_by_id(&app, focus_id) {
                        // Focused and scrolled to the promoted item.
                    } else {
                        let sy = c.view().scroll_y;
                        if c.is_picker() {
                            app.set_picker_scroll_y(sy);
                        } else {
                            app.set_list_scroll_y(sy);
                        }
                    }
                    app.invoke_focus_search();
                }
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_dismiss_popup(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.borrow_mut().hide_popup_window(&app);
            }
        });
    }

    // Offline Windows OCR ("Extract text" from Preview)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        let ocr_box = Arc::clone(&ocr_mailbox);
        app.on_run_ocr(move || {
            let Some(app) = weak.upgrade() else { return };
            if app.get_ocr_busy() {
                return;
            }
            let (req_seq, clip_id, img_path, src_app, ui_lang, cached_qr) = {
                let mut c = ctrl.borrow_mut();
                c.ocr_seq = c.ocr_seq.wrapping_add(1);
                let seq = c.ocr_seq;
                let ui_lang = c.config.lang.as_str().to_string();
                let cached_qr = c.current_preview_qr().cloned();
                let Some(ref rec) = c.preview_item else { return };
                let Some(ref p) = rec.image_path else { return };
                (
                    seq,
                    rec.id,
                    std::path::PathBuf::from(p),
                    rec.source_app.clone(),
                    ui_lang,
                    cached_qr,
                )
            };
            let windows_lang = Controller::windows_ocr_locale_tag();
            app.set_ocr_busy(true);
            let weak_done = app.as_weak();
            let mailbox = Arc::clone(&ocr_box);

            std::thread::spawn(move || {
                let output = recognize_image_file_with_options(
                    &img_path,
                    &ui_lang,
                    &windows_lang,
                    None,
                );
                let qr_fallback = if output.result.as_ref().is_err_and(|e| e == "no_text") {
                    cached_qr
                        .or_else(|| crate::qr::decode_qr_from_image_path(&img_path))
                        .filter(|qr| !qr.is_sensitive())
                } else {
                    None
                };
                if let Ok(mut q) = mailbox.lock() {
                    q.push_back(OcrUiResult {
                        req_seq,
                        clip_id,
                        image_path: img_path,
                        src_app,
                        requested_lang: String::new(),
                        is_rerun: false,
                        output,
                        qr_fallback,
                    });
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = weak_done.upgrade() {
                        app.invoke_section_changed("__ocr_done".into());
                    }
                });
            });
        });
    }

    // Contextual QR code actions in Quick Preview (safe URL open / privacy-safe copy & paste)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_qr_open(move || {
            let Some(app) = weak.upgrade() else { return };
            let url_opt = ctrl
                .borrow()
                .current_preview_qr()
                .and_then(|qr| qr.safe_open_url())
                .map(str::to_string);
            if let Some(url) = url_opt {
                ctrl.borrow_mut().hide_popup_window(&app);
                open_shell_path(&url);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_qr_copy(move || {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut().copy_preview_qr(&app, &ctrl);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_qr_paste(move || {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut().paste_preview_qr(&app, &ctrl);
        });
    }

    // Select OCR language in Editor dropdown ("Automatic" or an installed Windows pack)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_select_ocr_lang(move |tag| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let req = tag.as_str().trim();
            let valid = req.is_empty()
                || c.editor_ocr_installed
                    .iter()
                    .any(|info| info.tag.eq_ignore_ascii_case(req));
            if !valid {
                return;
            }
            c.cancel_pending_ocr(&app);
            c.editor_ocr_lang_tag = req.to_string();
            c.sync_ocr_language_options(&app);
        });
    }

    // Manual OCR re-run in Editor (updates Editor working copy ONLY; protects manual edits)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        let ocr_box = Arc::clone(&ocr_mailbox);
        app.on_rerun_ocr(move |force_overwrite| {
            let Some(app) = weak.upgrade() else { return };
            if app.get_page().as_str() != "editor" {
                return;
            }
            let (req_seq, clip_id, img_path, ui_lang, requested_lang) = {
                let mut c = ctrl.borrow_mut();
                if !force_overwrite
                    && Controller::editor_needs_ocr_overwrite_confirm(
                        c.editor_user_edited,
                        app.get_editor_text().as_str(),
                        &c.editor_original_text,
                    )
                {
                    app.set_active_overlay("confirm-ocr-overwrite".into());
                    app.invoke_focus_search();
                    return;
                }
                let Some(clip_id) = c.editor_ocr_clip_id else {
                    return;
                };
                let Some(img_path) = c.editor_ocr_image_path.clone() else {
                    return;
                };
                c.cancel_pending_transform(&app);
                c.editor_user_edited = false;
                c.ocr_seq = c.ocr_seq.wrapping_add(1);
                let seq = c.ocr_seq;
                (
                    seq,
                    clip_id,
                    img_path,
                    c.config.lang.as_str().to_string(),
                    c.editor_ocr_lang_tag.clone(),
                )
            };
            let windows_lang = Controller::windows_ocr_locale_tag();
            app.set_ocr_busy(true);
            let weak_done = app.as_weak();
            let mailbox = Arc::clone(&ocr_box);

            std::thread::spawn(move || {
                let manual = if requested_lang.is_empty() {
                    None
                } else {
                    Some(requested_lang.as_str())
                };
                let output = recognize_image_file_with_options(
                    &img_path,
                    &ui_lang,
                    &windows_lang,
                    manual,
                );
                if let Ok(mut q) = mailbox.lock() {
                    q.push_back(OcrUiResult {
                        req_seq,
                        clip_id,
                        image_path: img_path,
                        src_app: String::new(),
                        requested_lang,
                        is_rerun: true,
                        output,
                        qr_fallback: None,
                    });
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = weak_done.upgrade() {
                        app.invoke_section_changed("__ocr_done".into());
                    }
                });
            });
        });
    }

    // Save Image as PNG (Ctrl+S or button)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_save_image(move || {
            let Some(app) = weak.upgrade() else { return };
            let (hwnd, lang, path_opt) = {
                let c = ctrl.borrow();
                (
                    c.hwnd,
                    c.config.lang,
                    c.preview_item
                        .as_ref()
                        .and_then(|r| r.image_path.clone())
                        .map(std::path::PathBuf::from),
                )
            };
            let Some(src_path) = path_opt else { return };
            ctrl.borrow().focus_timer.stop();
            let res = save_png_dialog(hwnd, &src_path, lang);
            {
                let mut c = ctrl.borrow_mut();
                if c.popup_visible {
                    c.start_focus_watcher(&app, &ctrl);
                }
                match res {
                    Ok(Some(_dest)) => {
                        let msg = c.config.lang.text().image_saved;
                        c.show_notice(&app, msg, false, false, app.as_weak(), &ctrl);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        let msg = c.config.lang.text().png_save_failed;
                        c.show_notice(&app, msg, true, false, app.as_weak(), &ctrl);
                    }
                }
            }
        });
    }

    // Open URL in default browser
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_item_url(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let url_opt = {
                let c = ctrl.borrow();
                let rec = if idx < 0 {
                    c.preview_item.clone()
                } else {
                    c.shown_clips
                        .get(idx as usize)
                        .and_then(|s| c.load_full_record(s.id))
                };
                rec.filter(|r| r.kind == ClipKind::Url)
                    .and_then(|r| safe_web_url_for_open(&r.text_content).map(str::to_string))
            };
            if let Some(url) = url_opt {
                ctrl.borrow_mut().hide_popup_window(&app);
                open_shell_path(&url);
            }
        });
    }

    // Quick Text Transforms (Preview -> Editor working copy, or direct paste)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        let tf_box = Arc::clone(&transform_mailbox);
        app.on_transform_clip(move |idx, kind_s, paste_directly| {
            let Some(app) = weak.upgrade() else { return };
            let Some(kind) = TransformKind::from_str(kind_s.as_str()) else {
                return;
            };
            let (clip_id, src_text, paste_seq, expected_clip_seq) = {
                let c = ctrl.borrow();
                let found = if idx < 0 {
                    c.preview_item
                        .as_ref()
                        .map(|r| (r.id, r.text_content.clone()))
                } else {
                    c.shown_clips
                        .get(idx as usize)
                        .and_then(|s| c.load_full_record(s.id))
                        .map(|r| (r.id, r.text_content))
                };
                let Some((clip_id, src_text)) = found else {
                    return;
                };
                (
                    clip_id,
                    src_text,
                    c.paste_seq.load(std::sync::atomic::Ordering::SeqCst),
                    current_clipboard_seq(),
                )
            };
            let target = if paste_directly {
                TransformTarget::ContextPaste {
                    paste_seq,
                    expected_clip_seq,
                }
            } else {
                TransformTarget::PreviewToEditor {
                    original_text: src_text.clone(),
                    clip_id,
                }
            };
            ctrl.borrow_mut()
                .start_transform(&app, &ctrl, &tf_box, src_text, kind, target);
        });
    }
}

fn register_context_menu_callbacks(
    app: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    transform_mailbox: TransformMailbox,
) {
    // Strictly ID-bound context menu actions: never narrow i64, never fall back to selected_index (R3-03).
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_context_action(move |clip_id_raw, action| {
        let Some(app) = weak.upgrade() else { return };
        let Some(id) = parse_context_clip_id(clip_id_raw.as_str()) else {
            return;
        };
        let act = action.as_str();

        if act == "paste" || act == "paste-plain" {
            let rec = ctrl.borrow().load_full_record(id);
            if let Some(rec) = rec {
                ctrl.borrow_mut()
                    .paste_clip_record(&app, rec, act == "paste-plain", &ctrl);
            }
        } else if act == "preview" {
            let rec = ctrl.borrow().load_full_record(id);
            if let Some(rec) = rec {
                ctrl.borrow_mut().open_preview_for(&app, rec);
            }
        } else if act == "open-url" {
            let url_opt = ctrl
                .borrow()
                .load_full_record(id)
                .filter(|r| r.kind == ClipKind::Url)
                .and_then(|r| safe_web_url_for_open(&r.text_content).map(str::to_string));
            if let Some(url) = url_opt {
                ctrl.borrow_mut().hide_popup_window(&app);
                open_shell_path(&url);
            }
        } else if act == "copy" {
            let mut c = ctrl.borrow_mut();
            let ok = c
                .load_full_record(id)
                .map(|r| c.copy_clip_record(&app, &r, false))
                .unwrap_or(false);
            let msg = if ok {
                c.config.lang.text().copied
            } else {
                c.config.lang.text().copy_failed
            };
            c.show_notice(&app, msg, !ok, false, app.as_weak(), &ctrl);
        } else if act == "toggle-pin" {
            let mut c = ctrl.borrow_mut();
            let Some(pinned_now) = c.db.lock().ok().and_then(|d| d.toggle_pin(id).ok()) else {
                return;
            };
            c.reload_from_db();
            c.render_current_section(&app);
            let msg = if pinned_now {
                c.config.lang.text().item_pinned
            } else {
                c.config.lang.text().item_unpinned
            };
            c.show_notice(&app, msg, false, false, app.as_weak(), &ctrl);
            app.invoke_focus_search();
        } else if act == "rename" {
            ctrl.borrow_mut().open_rename_dialog_for_id(&app, id);
        } else if act == "delete" {
            let mut c = ctrl.borrow_mut();
            if c.delete_clip_for_undo(id).is_some() {
                c.cancel_pending_transform(&app);
                c.reload_from_db();
                c.render_current_section(&app);
                let msg = c.config.lang.text().item_deleted;
                c.show_notice(&app, msg, false, true, app.as_weak(), &ctrl);
                app.invoke_focus_search();
            }
        } else if let Some(kind_s) = act.strip_prefix("transform:")
            && let Some(kind) = TransformKind::from_str(kind_s)
        {
            let src = {
                let c = ctrl.borrow();
                c.load_full_record(id).map(|r| {
                    (
                        r.text_content,
                        c.paste_seq.load(std::sync::atomic::Ordering::SeqCst),
                        current_clipboard_seq(),
                    )
                })
            };
            if let Some((text, paste_seq, expected_clip_seq)) = src {
                ctrl.borrow_mut().start_transform(
                    &app,
                    &ctrl,
                    &transform_mailbox,
                    text,
                    kind,
                    TransformTarget::ContextPaste {
                        paste_seq,
                        expected_clip_seq,
                    },
                );
            }
        }
        });
    }

    // Shared Unicode character counter for the Rename dialog (exact same rule as Rust clamping)
    app.on_count_rename_chars(|draft| count_custom_title_chars(draft.as_str()) as i32);

    // Open Rename dialog via F2 (strictly ID-bound & pinned-only)
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_rename_dialog(move |clip_id_raw| {
            let Some(app) = weak.upgrade() else { return };
            let Some(id) = parse_context_clip_id(clip_id_raw.as_str()) else {
                return;
            };
            ctrl.borrow_mut().open_rename_dialog_for_id(&app, id);
        });
    }

    // Live 64-character Unicode clamping while typing/pasting in RenameSnippetOverlay
    {
        let weak = app.as_weak();
        app.on_rename_draft_edited(move |raw| {
            let Some(app) = weak.upgrade() else { return };
            let clamped = clamp_custom_title_draft(raw.as_str());
            if clamped != raw.as_str() {
                app.set_rename_draft(clamped.into());
            }
        });
    }

    // Save or clear custom title from RenameSnippetOverlay
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_save_rename(move |clip_id_raw, draft| {
            let Some(app) = weak.upgrade() else { return };
            let Some(id) = parse_context_clip_id(clip_id_raw.as_str()) else {
                app.set_active_overlay(SharedString::default());
                app.set_rename_clip_id(SharedString::default());
                app.invoke_focus_search();
                return;
            };
            ctrl.borrow_mut()
                .save_rename_for_id(&app, id, draft.as_str(), &ctrl);
        });
    }
}

fn register_settings_callbacks(app: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_set_hotkey(move |preset| {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow_mut()
                .start_main_hotkey_switch(preset.as_str(), &app, &ctrl);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_cycle_position(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.position = match cfg.position {
                    WindowPosition::Cursor => WindowPosition::Caret,
                    WindowPosition::Caret => WindowPosition::Center,
                    WindowPosition::Center => WindowPosition::Corner,
                    WindowPosition::Corner => WindowPosition::Cursor,
                };
            }) {
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_set_lang(move |lang| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let Some(parsed) = Language::lookup(lang.as_str()) else { return };
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.lang = parsed;
            }) {
                // Only updates tray language; NEVER overwrites TRAY_PAUSED (R3-06).
                c.service.update_tray_language(c.config.lang);
                c.apply_theme(&app);
                c.sync_settings_props(&app);
                c.render_current_section(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_set_startup_toggle(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let next = !c.config.startup;
            if !next && c.config.elevated_mode {
                if is_running_elevated() {
                    // Already elevated (no UAC prompt): persist config.toml FIRST so disk save
                    // failure never removes SparkClipElevated or mutates HKCU Run (R4-08).
                    let _ = c.commit_config_with_os_effect(
                        &app,
                        &ctrl,
                        |cfg| {
                            cfg.elevated_mode = false;
                            cfg.startup = false;
                        },
                        || remove_elevated_task().is_ok() && set_autostart(false),
                        |text| text.startup_update_failed,
                    );
                } else {
                    c.focus_timer.stop();
                    let launched = launch_elevated_self("--remove-elevated-task");
                    if c.popup_visible {
                        c.start_focus_watcher(&app, &ctrl);
                    }
                    if launched {
                        if c.commit_config_change(&app, &ctrl, |cfg| {
                            cfg.elevated_mode = false;
                            cfg.startup = false;
                        }) {
                            let _ = set_autostart(false);
                        }
                    } else {
                        let msg = c.config.lang.text().uac_cancelled;
                        c.show_notice(&app, msg, true, false, app.as_weak(), &ctrl);
                    }
                }
            } else {
                // Save config.toml FIRST so a disk write failure never mutates HKCU Run (R4-08).
                let _ = c.commit_config_with_os_effect(
                    &app,
                    &ctrl,
                    |cfg| {
                        cfg.startup = next;
                    },
                    || set_autostart(next),
                    |text| text.startup_update_failed,
                );
            }
            c.sync_settings_props(&app);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_toggle_elevated_mode(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            if !c.config.elevated_mode {
                c.focus_timer.stop();
                let launched = launch_elevated_self("--install-elevated-task --relaunch");
                if !launched {
                    if c.popup_visible {
                        c.start_focus_watcher(&app, &ctrl);
                    }
                    let msg = c.config.lang.text().uac_cancelled;
                    c.show_notice(&app, msg, true, false, app.as_weak(), &ctrl);
                }
            } else if is_running_elevated() {
                let restore_hkcu_startup = c.config.startup;
                if c.commit_config_with_os_effect(
                    &app,
                    &ctrl,
                    |cfg| {
                        cfg.elevated_mode = false;
                    },
                    || {
                        remove_elevated_task().is_ok()
                            && (!restore_hkcu_startup || set_autostart(true))
                    },
                    |text| text.admin_disable_failed,
                ) {
                    let msg = c.config.lang.text().admin_restart_required;
                    c.show_notice(&app, msg, false, false, app.as_weak(), &ctrl);
                }
                c.sync_settings_props(&app);
            } else {
                c.focus_timer.stop();
                let launched = launch_elevated_self("--remove-elevated-task");
                if c.popup_visible {
                    c.start_focus_watcher(&app, &ctrl);
                }
                if launched {
                    if c.commit_config_change(&app, &ctrl, |cfg| {
                        cfg.elevated_mode = false;
                    }) {
                        if c.config.startup {
                            let _ = set_autostart(true);
                        }
                        let msg = c.config.lang.text().admin_disabled;
                        c.show_notice(&app, msg, false, false, app.as_weak(), &ctrl);
                    }
                } else {
                    let msg = c.config.lang.text().uac_cancelled;
                    c.show_notice(&app, msg, true, false, app.as_weak(), &ctrl);
                }
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_toggle_disable_win_clip(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let next = !c.config.disable_win_clipboard;
            // Save config.toml FIRST so a disk write failure never mutates Windows registry (R4-08).
            if c.commit_config_with_os_effect(
                &app,
                &ctrl,
                |cfg| {
                    cfg.disable_win_clipboard = next;
                },
                || set_windows_clipboard_history_disabled(next),
                |text| text.registry_update_failed,
            ) {
                let msg = if next {
                    c.config.lang.text().win_clipboard_disabled
                } else {
                    c.config.lang.text().win_clipboard_restored
                };
                c.show_notice(&app, msg, false, false, app.as_weak(), &ctrl);
            }
            c.sync_settings_props(&app);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_toggle_replace_win_emoji(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.borrow_mut().start_emoji_hotkey_toggle(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_admin_tip_settings(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            c.config.dismissed_admin_tip = true;
            let _ = c.config.save_implicit();
            app.set_show_admin_tip(false);
            c.config.elevated_mode = is_running_elevated() || is_elevated_task_enabled();
            c.config.startup = is_registry_autostart_enabled() || c.config.elevated_mode;
            c.sync_settings_props(&app);
            app.set_page("settings".into());
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_dismiss_admin_tip(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            c.config.dismissed_admin_tip = true;
            let _ = c.config.save_implicit();
            app.set_show_admin_tip(false);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_set_theme(move |th| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let mode = ThemeMode::from_str_lossy(th.as_str());
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.theme = mode;
            }) {
                c.apply_theme(&app);
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_set_material(move |mat| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let mode = MaterialMode::from_str_lossy(mat.as_str());
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.material = mode;
            }) {
                c.apply_theme(&app);
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_set_accent(move |acc| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let mode = AccentMode::from_str_lossy(acc.as_str());
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.accent = mode;
            }) {
                c.apply_theme(&app);
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_cycle_limit(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let cur = c.draft_limit.unwrap_or(c.config.history_limit);
            let next = match cur {
                100 => 250,
                250 => 500,
                500 => 1000,
                1000 => 0,
                _ => 100,
            };
            // Keep intermediate value strictly in draft (never save or push to workers!)
            c.draft_limit = Some(next);
            c.sync_settings_props_light(&app);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_cycle_days(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let cur = c.draft_days.unwrap_or(c.config.retention_days);
            let next = match cur {
                1 => 7,
                7 => 30,
                30 => 90,
                90 => 0,
                _ => 1,
            };
            // Keep intermediate value strictly in draft (never save or push to workers!)
            c.draft_days = Some(next);
            c.sync_settings_props_light(&app);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_cycle_move_to_top(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.move_to_top_on_use = cfg.move_to_top_on_use.cycle();
            }) {
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_toggle_passwords(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.ignore_passwords = !cfg.ignore_passwords;
            }) {
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_add_excluded_app(move |raw| {
            let Some(app) = weak.upgrade() else { return };
            let exe = raw.trim();
            let mut c = ctrl.borrow_mut();
            if !exe.to_ascii_lowercase().ends_with(".exe")
                || exe.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            {
                let msg = c.config.lang.text().invalid_exe;
                c.show_notice(&app, msg, true, false, app.as_weak(), &ctrl);
                return;
            }
            if c.config
                .excluded_apps
                .iter()
                .any(|e| e.eq_ignore_ascii_case(exe))
            {
                let msg = c.config.lang.text().already_excluded;
                c.show_notice(&app, msg, true, false, app.as_weak(), &ctrl);
                return;
            }
            let owned = exe.to_string();
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.excluded_apps.push(owned);
            }) {
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_remove_excluded_app(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            let i = idx.max(0) as usize;
            if i < c.config.excluded_apps.len()
                && c.commit_config_change(&app, &ctrl, |cfg| {
                    cfg.excluded_apps.remove(i);
                })
            {
                c.sync_settings_props(&app);
            }
        });
    }
}

fn register_updater_and_diagnostics_callbacks(
    app: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    update_mailbox: UpdateMailbox,
) -> UpdateTimers {
    let spawn_update_check = {
        let weak = app.as_weak();
        let mailbox_src = Arc::clone(&update_mailbox);
        move |manual: bool| {
            if manual
                && let Some(app) = weak.upgrade()
            {
                app.set_update_checking(true);
            }
            let weak_cb = weak.clone();
            let mailbox = Arc::clone(&mailbox_src);
            std::thread::spawn(move || {
                let res = fetch_latest_release();
                if let Ok(mut g) = mailbox.lock() {
                    *g = Some((manual, res));
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = weak_cb.upgrade() {
                        app.invoke_section_changed("__update_done".into());
                    }
                });
            });
        }
    };

    let startup_update_timer = Timer::default();
    let periodic_update_timer = Timer::default();
    {
        let ctrl_u = Rc::clone(ctrl);
        let do_check = spawn_update_check.clone();
        startup_update_timer.start(TimerMode::SingleShot, Duration::from_secs(15), move || {
            // Re-run temp cleanup after 15s in case sparkclip-updater.exe was still exiting at launch.
            cleanup_stale_update_files();
            let should = {
                let c = ctrl_u.borrow();
                let now = Database::now_secs();
                c.config.check_updates && (now - c.config.last_update_check >= 86_400)
            };
            if should {
                do_check(false);
            }
        });
    }
    {
        let ctrl_u = Rc::clone(ctrl);
        let do_check = spawn_update_check.clone();
        periodic_update_timer.start(
            TimerMode::Repeated,
            Duration::from_secs(6 * 3_600),
            move || {
                let should = {
                    let c = ctrl_u.borrow();
                    let now = Database::now_secs();
                    c.config.check_updates && (now - c.config.last_update_check >= 86_400)
                };
                if should {
                    do_check(false);
                }
            },
        );
    }

    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_toggle_check_updates(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            if c.commit_config_change(&app, &ctrl, |cfg| {
                cfg.check_updates = !cfg.check_updates;
            }) {
                c.sync_settings_props(&app);
            }
        });
    }
    {
        let do_check = spawn_update_check.clone();
        app.on_check_updates_now(move || {
            do_check(true);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_update_view(move || {
            let Some(app) = weak.upgrade() else { return };
            ctrl.borrow().sync_settings_props(&app);
            app.set_update_status(SharedString::default());
            app.set_page("update".into());
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_skip_update(move || {
            let Some(app) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            if let Some(rel) = c.latest_release.clone()
                && c.commit_config_change(&app, &ctrl, |cfg| {
                    cfg.skipped_version = rel.version;
                })
            {
                c.latest_release = None;
                c.sync_settings_props(&app);
                app.set_page("settings".into());
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        app.on_open_release_page(move || {
            if let Some(ref rel) = ctrl.borrow().latest_release
                && let Some(url) = safe_web_url_for_open(&rel.html_url)
            {
                open_shell_path(url);
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_report_bug(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.borrow_mut().hide_popup_window(&app);
            }
            let url = diagnostics::build_bug_report_url(true);
            open_shell_path(&url);
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_open_crash_log(move || {
            if let Some(app) = weak.upgrade() {
                ctrl.borrow_mut().hide_popup_window(&app);
            }
            let path = Config::crash_log_path();
            if let Some(dir) = path.parent() {
                open_in_explorer(&dir.to_string_lossy(), Some("crash.log"));
            }
        });
    }
    {
        let ctrl = Rc::clone(ctrl);
        let weak = app.as_weak();
        app.on_install_update(move || {
            let Some(app) = weak.upgrade() else { return };
            let Some(rel) = ctrl.borrow().latest_release.clone() else {
                return;
            };
            app.set_update_downloading(true);
            let lang = ctrl.borrow().config.lang;
            app.set_update_status(lang.text().update_downloading.into());

            let weak_cb = app.as_weak();
            std::thread::spawn(move || {
                let res = download_and_launch_update(&rel, lang);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = weak_cb.upgrade() {
                        match res {
                            Ok(()) => {
                                let _ = slint::quit_event_loop();
                            }
                            Err(err) => {
                                app.set_update_downloading(false);
                                app.set_update_status(err.into());
                            }
                        }
                    }
                });
            });
        });
    }

    UpdateTimers {
        _startup: startup_update_timer,
        _periodic: periodic_update_timer,
    }
}
