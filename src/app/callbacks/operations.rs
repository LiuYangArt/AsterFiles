use super::*;

pub(super) fn wire_operations(
    ui: &AppWindow,
    state: &WindowSessions,
    workers: &WorkerSenders,
    confirmations: &ConfirmationWindows,
) {
    let operation_sender = workers.operation.clone();
    let clipboard_sender = workers.clipboard.clone();
    let state_for_undo = state.clone();
    let sender_for_undo = operation_sender.clone();
    ui.on_request_undo(move || {
        let origin_tab = state_for_undo
            .lock()
            .ok()
            .map(|app| app.active_window_state().active_tab);
        if let Some(origin_tab) = origin_tab {
            request_undo(&state_for_undo, &sender_for_undo, origin_tab);
        }
    });
    let state_for_redo = state.clone();
    let sender_for_redo = operation_sender.clone();
    ui.on_request_redo(move || {
        let origin_tab = state_for_redo
            .lock()
            .ok()
            .map(|app| app.active_window_state().active_tab);
        if let Some(origin_tab) = origin_tab {
            request_redo(&state_for_redo, &sender_for_redo, origin_tab);
        }
    });

    let state_for_copy = state.clone();
    let clipboard_for_copy = clipboard_sender.clone();
    ui.on_copy_selection(move |cut| {
        request_clipboard_write(&state_for_copy, &clipboard_for_copy, cut);
    });
    let state_for_copy_paths = state.clone();
    let clipboard_for_copy_paths = clipboard_sender.clone();
    ui.on_copy_selected_paths(move || {
        let payload = state_for_copy_paths.lock().ok().and_then(|app| {
            let tab = app.active();
            let mut paths = tab
                .selected
                .iter()
                .filter_map(|id| tab.visible_entry(*id))
                .map(|entry| display_path(&entry.path()))
                .collect::<Vec<_>>();
            if paths.is_empty()
                && let Some(entry) = tab.focused.and_then(|id| tab.visible_entry(id))
            {
                paths.push(display_path(&entry.path()));
            }
            if paths.is_empty()
                && let Some(path) = tab.visible_path()
            {
                paths.push(display_path(path));
            }
            (!paths.is_empty()).then(|| {
                let count = paths.len();
                let notice = Texts::new(app.language).copied_paths(count);
                (std::ffi::OsString::from(paths.join("\r\n")), notice)
            })
        });
        if let Some((text, notice)) = payload {
            let _ = clipboard_for_copy_paths.send(ClipboardRequest::WriteText { text });
            file_operation_coordinator::show_operation_notice(&state_for_copy_paths.shared, notice);
        }
    });
    let weak_for_create = ui.as_weak();
    let state_for_create = state.clone();
    let sender_for_create = operation_sender.clone();
    let directory_for_create = workers.directory.clone();
    ui.on_create_default_folder(move || {
        let remote = state_for_create.lock().ok().and_then(|app| {
            let tab = app.active();
            tab.visible_location()
                .and_then(NavigationLocation::webdav_place)
                .cloned()
                .map(|place| (tab.id, place))
        });
        if let Some((tab_id, place)) = remote {
            webdav_ui::start_create_folder(
                state_for_create.shared.clone(),
                directory_for_create.clone(),
                tab_id,
                place,
            );
            if let Some(ui) = weak_for_create.upgrade() {
                refresh_regions(&ui, &state_for_create, RefreshRegions::STATUS);
            }
        } else {
            let optimistic = create_default_folder(&state_for_create, &sender_for_create);
            if let Some(ui) = weak_for_create.upgrade() {
                if let Some((tab_id, request_id, entry_id)) = optimistic {
                    refresh_regions(
                        &ui,
                        &state_for_create,
                        RefreshRegions::FILES | RefreshRegions::STATUS,
                    );
                    reveal_entry(&ui, &state_for_create.shared, tab_id, request_id, entry_id);
                } else {
                    refresh_regions(&ui, &state_for_create, RefreshRegions::STATUS);
                }
            }
        }
    });
    let state_for_properties = state.clone();
    ui.on_open_selected_properties(move || {
        let target = state_for_properties.lock().ok().and_then(|app| {
            let tab = app.active();
            if webdav_ui::location_is_remote(&app) {
                return None;
            }
            let entry = tab
                .focused
                .and_then(|id| tab.visible_entry(id))
                .or_else(|| tab.selected.first().and_then(|id| tab.visible_entry(*id)));
            if let Some(entry) = entry {
                return (entry.webdav.is_none()).then(|| entry.path());
            }
            tab.visible_path().map(Path::to_path_buf)
        });
        if let Some(path) = target {
            thread::spawn(move || {
                if let Err(error) = platform::open_properties(&path) {
                    eprintln!("unable to open properties: {error}");
                }
            });
        }
    });
    let state_for_paste = state.clone();
    let clipboard_for_paste = clipboard_sender;
    let directory_for_paste = workers.directory.clone();
    ui.on_paste_files(move || {
        request_clipboard_paste(&state_for_paste, &clipboard_for_paste, &directory_for_paste);
    });

    rename_submission::wire(ui, state, &operation_sender, &workers.directory);

    let state_for_dismiss = state.clone();
    ui.on_dismiss_toast(move || {
        file_operation_coordinator::dismiss_toast_notice(&state_for_dismiss.shared);
    });
    let weak_for_toast = ui.as_weak();
    let state_for_toast = state.clone();
    ui.on_trigger_toast_action(move || {
        let action = state_for_toast
            .lock()
            .ok()
            .and_then(|app| app.operation_notice_meta.as_ref().map(|meta| meta.action))
            .unwrap_or(ToastAction::None);
        file_operation_coordinator::dismiss_toast_notice(&state_for_toast.shared);
        if let Some(ui) = weak_for_toast.upgrade() {
            match action {
                ToastAction::Undo => ui.invoke_request_undo(),
                ToastAction::Redo => ui.invoke_request_redo(),
                ToastAction::RestoreTab => ui.invoke_restore_tab(),
                ToastAction::None => {}
            }
        }
    });

    let weak = ui.as_weak();
    let state_for_delete = state.clone();
    let sender_for_delete = operation_sender.clone();
    let delete_weak = confirmations.delete.clone();
    ui.on_request_delete(move |permanent| {
        let remote = state_for_delete
            .lock()
            .ok()
            .is_some_and(|app| webdav_ui::location_is_remote(&app));
        if permanent || remote {
            if let (Some(ui), Some(delete_ui)) = (weak.upgrade(), delete_weak.upgrade()) {
                request_permanent_delete(&state_for_delete, &ui, &delete_ui);
            }
        } else {
            submit_delete(&state_for_delete, &sender_for_delete, false);
        }
    });
}

pub(super) fn wire_close(
    ui: &AppWindow,
    state: &WindowSessions,
    confirmations: &ConfirmationWindows,
) {
    let weak = ui.as_weak();
    let state_for_close = state.clone();
    let exit_weak = confirmations.exit.clone();
    ui.on_request_close(move || {
        let mut action = state_for_close
            .lock()
            .map(|app| app.request_window_close(state_for_close.window_id))
            .unwrap_or(WindowCloseAction::Ignore);
        if action == WindowCloseAction::ExitApplication && webdav_ui::has_active_transfer() {
            action = WindowCloseAction::ConfirmApplicationExit;
        }
        match action {
            WindowCloseAction::ConfirmApplicationExit => {
                if let (Some(ui), Some(exit_ui)) = (weak.upgrade(), exit_weak.upgrade()) {
                    prepare_exit_confirmation(&state_for_close.shared, &exit_ui);
                    show_confirmation_window(&ui, None, &exit_ui);
                }
            }
            WindowCloseAction::CloseWindow => {
                if let Ok(mut app) = state_for_close.lock() {
                    app.cancel_tab_drag_for_window(state_for_close.window_id);
                    let _ = app.close_window(state_for_close.window_id);
                }
                if let Some(ui) = weak.upgrade() {
                    let _ = ui.hide();
                }
                remove_window_runtime(state_for_close.window_id);
            }
            WindowCloseAction::ExitApplication => {
                platform::windows::network::record_runtime_event("event_loop_exit_requested");
                platform::windows::drag_drop::begin_shutdown_current();
                if let Some(ui) = weak.upgrade() {
                    let _ = ui.hide();
                }
            }
            WindowCloseAction::Ignore => {}
        }
    });
}
