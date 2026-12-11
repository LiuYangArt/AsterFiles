use super::*;

pub(super) fn wire_path(ui: &AppWindow, state: &WindowSessions, workers: &WorkerSenders) {
    let everything_sender = workers.everything.clone();
    let action_workers = actions::ActionWorkers {
        directory: workers.directory.clone(),
        network_directory: workers.network_directory.clone(),
        operation: workers.operation.clone(),
    };
    let weak = ui.as_weak();
    let state_for_path = state.clone();
    let everything_for_accept = everything_sender.clone();
    let path_workers = action_workers.clone();
    ui.on_navigate_path(move |path| {
        let Ok(action_target) = actions::target(&state_for_path) else {
            return;
        };
        let remote = state_for_path.lock().ok().is_some_and(|app| {
            matches!(
                app.active().visible_location(),
                Some(NavigationLocation::WebDav(_))
            )
        });
        if remote {
            return;
        }
        let input = {
            let mut app = state_for_path
                .lock()
                .expect("app state mutex is not poisoned");
            let chosen = app
                .address_autocomplete
                .get(&state_for_path.window_id)
                .and_then(|ac| ac.selected.and_then(|idx| ac.items.get(idx)))
                .map(|item| item.path_display.clone());
            if let Some(ac) = app.address_autocomplete.get_mut(&state_for_path.window_id) {
                ac.clear();
            }
            chosen.unwrap_or_else(|| path.to_string())
        };
        if let Some(ui) = weak.upgrade() {
            ui.set_address_completions(ModelRc::new(VecModel::default()));
            ui.set_address_completion_index(-1);
        }
        let (tab_id, mode) = {
            let app = state_for_path
                .lock()
                .expect("app state mutex is not poisoned");
            (
                app.active_window_state().active_tab,
                app.active().address_mode,
            )
        };
        let query = if mode == AddressMode::Smart {
            let mut app = state_for_path
                .lock()
                .expect("app state mutex is not poisoned");
            app.active_window_state_mut()
                .tabs
                .get_mut(&tab_id)
                .map(|tab| {
                    tab.update_address_input(input.clone());
                    tab.search_query.clone()
                })
                .unwrap_or_else(|| input.clone())
        } else {
            input.clone()
        };
        let target = platform::windows::address_path::normalize_address_path(&input);
        let state_for_validation = state_for_path.clone();
        let workers_for_validation = path_workers.clone();
        let everything_for_validation = everything_for_accept.clone();
        let weak = weak.clone();
        thread::spawn(move || {
            let target =
                platform::windows::network::network_drive_to_unc(&target).unwrap_or(target);
            // background-thread: spawned worker validates candidate path off UI thread
            let directory =
                (crate::network::is_unc_path(&target) || target.is_dir()).then_some(target);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                address_edit::finish_validation(
                    &ui,
                    &state_for_validation,
                    &workers_for_validation,
                    &everything_for_validation,
                    action_target,
                    directory,
                    query,
                );
            });
        });
    });
}

pub(super) fn wire_search(ui: &AppWindow, state: &WindowSessions, workers: &WorkerSenders) {
    let everything_sender = workers.everything.clone();
    let thumbnail_scheduler = workers.thumbnail.clone();
    let weak = ui.as_weak();
    let state_for_search_edit = state.clone();
    ui.on_begin_search(move || {
        let mut app = state_for_search_edit
            .lock()
            .expect("app state mutex is not poisoned");
        let tab_id = app.active_window_state().active_tab;
        if let Some(tab) = app.active_window_state_mut().tabs.get_mut(&tab_id) {
            tab.begin_smart_address_edit();
        }
        drop(app);
        if let Some(ui) = weak.upgrade() {
            refresh_regions(&ui, &state_for_search_edit, RefreshRegions::NAVIGATION);
            ui.invoke_focus_address_editor();
        }
    });

    let state_for_changed = state.clone();
    let everything_for_changed = everything_sender.clone();
    let weak_for_changed = ui.as_weak();
    ui.on_address_input_changed(move |value| {
        let input = value.to_string();
        let (tab_id, is_search, intent, language) = {
            let mut app = state_for_changed
                .lock()
                .expect("app state mutex is not poisoned");
            let language = app.language;
            let tab_id = app.active_window_state().active_tab;
            let tab = app
                .active_window_state_mut()
                .tabs
                .get_mut(&tab_id)
                .expect("active tab exists");
            tab.update_address_input(input.clone());
            let intent = address_intent::classify_address_intent(tab);
            (
                tab_id,
                tab.address_mode == AddressMode::Smart,
                intent,
                language,
            )
        };
        let ui_now = weak_for_changed.upgrade();
        if let Some(ui) = ui_now.as_ref() {
            let (kind, label) = address_intent::intent_kind_and_label(intent, Texts::new(language));
            ui.set_address_intent_kind(kind);
            ui.set_address_intent_label(label.into());
        }
        if intent == address_intent::AddressIntent::NavigatePath {
            address_autocomplete::schedule_completion(
                ui_now.as_ref(),
                &state_for_changed,
                weak_for_changed.clone(),
                tab_id,
                input,
            );
        } else {
            address_autocomplete::clear_window_completions(ui_now.as_ref(), &state_for_changed);
            if is_search {
                schedule_search(
                    everything_for_changed.clone(),
                    state_for_changed.clone(),
                    weak_for_changed.clone(),
                    tab_id,
                    input,
                );
            }
        }
    });

    let state_for_move = state.clone();
    let weak_for_move = ui.as_weak();
    ui.on_address_completion_move(move |delta| {
        let next_index = state_for_move
            .lock()
            .ok()
            .and_then(|mut app| {
                app.address_autocomplete
                    .get_mut(&state_for_move.window_id)
                    .map(|ac| ac.move_selection(delta))
            })
            .unwrap_or(-1);
        if let Some(ui) = weak_for_move.upgrade() {
            ui.set_address_completion_index(next_index);
        }
    });

    let state_for_complete = state.clone();
    let weak_for_complete = ui.as_weak();
    ui.on_address_completion_complete(move || {
        let completed = state_for_complete.lock().ok().and_then(|mut app| {
            let path = app
                .address_autocomplete
                .get(&state_for_complete.window_id)
                .and_then(address_autocomplete::AddressAutocompleteState::selected_or_first)
                .map(|item| item.path_display.clone())?;
            let next_input = format!("{}\\", path.trim_end_matches('\\'));
            let tab_id = app.active_window_state().active_tab;
            if let Some(tab) = app.active_window_state_mut().tabs.get_mut(&tab_id) {
                tab.update_address_input(next_input.clone());
            }
            Some((tab_id, next_input))
        });
        if let Some((tab_id, next_input)) = completed
            && let Some(ui) = weak_for_complete.upgrade()
        {
            ui.set_address_input(next_input.clone().into());
            ui.invoke_focus_address_editor();
            address_autocomplete::schedule_completion(
                Some(&ui),
                &state_for_complete,
                weak_for_complete.clone(),
                tab_id,
                next_input,
            );
        }
    });

    let state_for_pick = state.clone();
    let weak_for_pick = ui.as_weak();
    ui.on_pick_address_completion(move |index| {
        let chosen = state_for_pick.lock().ok().and_then(|mut app| {
            let ac = app
                .address_autocomplete
                .get_mut(&state_for_pick.window_id)?;
            let path = ac
                .items
                .get(index as usize)
                .map(|item| item.path_display.clone());
            ac.clear();
            path
        });
        if let Some(path) = chosen
            && let Some(ui) = weak_for_pick.upgrade()
        {
            ui.set_address_completions(ModelRc::new(VecModel::default()));
            ui.set_address_completion_index(-1);
            ui.set_address_input(path.clone().into());
            ui.invoke_navigate_path(path.into());
        }
    });

    let state_for_filter_changed = state.clone();
    let weak_for_filter_changed = ui.as_weak();
    ui.on_in_page_filter_changed(move |value| {
        let query = value.to_string();
        if let Ok(mut app) = state_for_filter_changed.lock() {
            let tab_id = app.active_window_state().active_tab;
            if let Some(tab) = app.active_window_state_mut().tabs.get_mut(&tab_id) {
                tab.set_in_page_filter(query);
                let filtered = tab.filtered_entries_snapshot();
                if let Some(first) = filtered.first()
                    && tab
                        .focused
                        .is_none_or(|id| filtered.iter().all(|entry| entry.id != id))
                {
                    tab.select_entry(first.id, false, false);
                }
            }
        }
        if let Some(ui) = weak_for_filter_changed.upgrade() {
            refresh_ui(&ui, &state_for_filter_changed);
        }
    });

    let state_for_filter_clear = state.clone();
    let weak_for_filter_clear = ui.as_weak();
    ui.on_clear_in_page_filter(move || {
        let cleared = state_for_filter_clear
            .lock()
            .ok()
            .and_then(|mut app| {
                let tab_id = app.active_window_state().active_tab;
                app.active_window_state_mut()
                    .tabs
                    .get_mut(&tab_id)
                    .map(TabSession::clear_in_page_filter)
            })
            .unwrap_or(false);
        if let Some(ui) = weak_for_filter_clear.upgrade() {
            if cleared {
                refresh_ui(&ui, &state_for_filter_clear);
            }
            ui.invoke_focus_shortcut_handler();
        }
    });

    let state_for_filter_sub = state.clone();
    let everything_for_filter_sub = everything_sender.clone();
    let weak_for_filter_sub = ui.as_weak();
    ui.on_escalate_in_page_filter_subfolders(move || {
        let target = state_for_filter_sub.lock().ok().and_then(|mut app| {
            let tab_id = app.active_window_state().active_tab;
            let tab = app.active_window_state_mut().tabs.get_mut(&tab_id)?;
            let query = tab.in_page_filter.trim().to_owned();
            tab.clear_in_page_filter();
            if query.is_empty() {
                return None;
            }
            let scope = match tab.visible_location() {
                Some(NavigationLocation::Directory(path)) => SearchScope::Directory(path.clone()),
                Some(NavigationLocation::Library(lib)) => SearchScope::Library {
                    display_name: lib.display_name.clone(),
                    sources: Vec::new(),
                },
                _ => SearchScope::Global,
            };
            tab.address_mode = AddressMode::Smart;
            tab.search_scope = scope;
            tab.search_depth = SearchDepth::Recursive;
            tab.search_query = query.clone();
            Some((tab_id, query))
        });
        if let Some((tab_id, query)) = target {
            submit_search(
                &everything_for_filter_sub,
                &state_for_filter_sub,
                weak_for_filter_sub.upgrade().as_ref(),
                tab_id,
                query,
            );
            if let Some(ui) = weak_for_filter_sub.upgrade() {
                refresh_ui(&ui, &state_for_filter_sub);
            }
        }
    });

    let state_for_filter_global = state.clone();
    let everything_for_filter_global = everything_sender.clone();
    let weak_for_filter_global = ui.as_weak();
    ui.on_escalate_in_page_filter_global(move || {
        let target = state_for_filter_global.lock().ok().and_then(|mut app| {
            let tab_id = app.active_window_state().active_tab;
            let tab = app.active_window_state_mut().tabs.get_mut(&tab_id)?;
            let query = tab.in_page_filter.trim().to_owned();
            tab.clear_in_page_filter();
            if query.is_empty() {
                return None;
            }
            tab.address_mode = AddressMode::Smart;
            tab.search_scope = SearchScope::Global;
            tab.search_depth = SearchDepth::Recursive;
            tab.search_query = query.clone();
            Some((tab_id, query))
        });
        if let Some((tab_id, query)) = target {
            submit_search(
                &everything_for_filter_global,
                &state_for_filter_global,
                weak_for_filter_global.upgrade().as_ref(),
                tab_id,
                query,
            );
            if let Some(ui) = weak_for_filter_global.upgrade() {
                refresh_ui(&ui, &state_for_filter_global);
            }
        }
    });

    let weak_for_focus_list = ui.as_weak();
    ui.on_focus_file_list_from_filter(move || {
        if let Some(ui) = weak_for_focus_list.upgrade() {
            ui.invoke_focus_shortcut_handler();
        }
    });

    let state_for_search_depth = state.clone();
    let everything_for_search_depth = everything_sender.clone();
    let weak_for_search_depth = ui.as_weak();
    ui.on_toggle_search_depth(move || {
        let (tab_id, query, changed) = {
            let mut app = state_for_search_depth
                .lock()
                .expect("app state mutex is not poisoned");
            let tab_id = app.active_window_state().active_tab;
            let tab = app
                .active_window_state_mut()
                .tabs
                .get_mut(&tab_id)
                .expect("active tab exists");
            let changed = tab.address_mode == AddressMode::Smart && tab.toggle_search_depth();
            (tab_id, tab.search_query.clone(), changed)
        };
        if changed {
            submit_search(
                &everything_for_search_depth,
                &state_for_search_depth,
                weak_for_search_depth.upgrade().as_ref(),
                tab_id,
                query,
            );
            if let Some(ui) = weak_for_search_depth.upgrade() {
                ui.invoke_focus_address_editor();
            }
        }
    });

    let weak = ui.as_weak();
    let state_for_cancel_edit = state.clone();
    ui.on_cancel_address_edit(move || {
        let mut app = state_for_cancel_edit
            .lock()
            .expect("app state mutex is not poisoned");
        let tab_id = app.active_window_state().active_tab;
        if let Some(tab) = app.active_window_state_mut().tabs.get_mut(&tab_id) {
            tab.cancel_address_edit();
        }
        if let Some(ac) = app
            .address_autocomplete
            .get_mut(&state_for_cancel_edit.window_id)
        {
            ac.clear();
        }
        drop(app);
        if let Some(ui) = weak.upgrade() {
            address_autocomplete::clear_window_completions(Some(&ui), &state_for_cancel_edit);
            refresh_ui(&ui, &state_for_cancel_edit);
        }
    });

    let weak_for_exit = ui.as_weak();
    let state_for_exit = state.clone();
    ui.on_exit_search(move || {
        let mut app = state_for_exit
            .lock()
            .expect("app state mutex is not poisoned");
        let tab_id = app.active_window_state().active_tab;
        if let Some(tab) = app.active_window_state_mut().tabs.get_mut(&tab_id) {
            tab.cancel_address_edit();
        }
        drop(app);
        if let Some(ui) = weak_for_exit.upgrade() {
            refresh_ui(&ui, &state_for_exit);
        }
    });

    let weak_for_expand = ui.as_weak();
    let state_for_expand = state.clone();
    let everything_for_expand = everything_sender.clone();
    ui.on_expand_search_subfolders(move || {
        let target = state_for_expand.lock().ok().and_then(|mut app| {
            let tab_id = app.active_window_state().active_tab;
            let tab = app.active_window_state_mut().tabs.get_mut(&tab_id)?;
            if tab.page_source != PageSource::Search
                || !matches!(tab.search_scope, SearchScope::Directory(_))
                || tab.search_depth == SearchDepth::Recursive
            {
                return None;
            }
            tab.search_depth = SearchDepth::Recursive;
            Some((tab_id, tab.search_query.clone()))
        });
        if let Some((tab_id, query)) = target {
            submit_search(
                &everything_for_expand,
                &state_for_expand,
                weak_for_expand.upgrade().as_ref(),
                tab_id,
                query,
            );
            if let Some(ui) = weak_for_expand.upgrade() {
                refresh_ui(&ui, &state_for_expand);
            }
        }
    });

    let weak_for_global = ui.as_weak();
    let state_for_global = state.clone();
    let everything_for_global = everything_sender.clone();
    ui.on_switch_search_global(move || {
        let target = state_for_global.lock().ok().and_then(|mut app| {
            let tab_id = app.active_window_state().active_tab;
            let tab = app.active_window_state_mut().tabs.get_mut(&tab_id)?;
            if tab.page_source != PageSource::Search
                || matches!(tab.search_scope, SearchScope::Global)
            {
                return None;
            }
            tab.search_scope = SearchScope::Global;
            Some((tab_id, tab.search_query.clone()))
        });
        if let Some((tab_id, query)) = target {
            submit_search(
                &everything_for_global,
                &state_for_global,
                weak_for_global.upgrade().as_ref(),
                tab_id,
                query,
            );
            if let Some(ui) = weak_for_global.upgrade() {
                refresh_ui(&ui, &state_for_global);
            }
        }
    });

    let weak = ui.as_weak();
    let state_for_next_search_page = state.clone();
    let everything_for_next_search_page = everything_sender.clone();
    let images_for_next_search_page = thumbnail_scheduler.clone();
    ui.on_request_search_position(move |requested_scroll| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let (tab_id, total, view_mode) = {
            let app = state_for_next_search_page
                .lock()
                .expect("app state mutex is not poisoned");
            let tab = app.active();
            let mode = app.active_view_mode();
            (
                app.active_window_state().active_tab,
                tab.search_total.unwrap_or(0),
                mode,
            )
        };
        let columns = ui.get_grid_column_count().max(1) as usize;
        let maximum =
            search_logical_maximum(total, view_mode, columns, ui.get_file_viewport_height());
        let scroll = requested_scroll.clamp(-maximum, 0.0);
        ui.set_search_scroll_y(scroll);
        let index = search_result_index_at_scroll(scroll, total, view_mode, columns);
        let window = search_window_for_index(index, total, columns);
        ui.set_file_viewport_y(search_window_viewport_y(scroll, window, view_mode, columns));
        submit_search_page(
            &everything_for_next_search_page,
            &state_for_next_search_page,
            tab_id,
            index,
        );
        refresh_tab_window(&state_for_next_search_page.shared, tab_id);
        request_visible_file_images(
            &ui,
            &state_for_next_search_page.shared,
            state_for_next_search_page.window_id,
            &images_for_next_search_page,
        );
    });
}

pub(super) fn wire_breadcrumb(ui: &AppWindow, state: &WindowSessions, workers: &WorkerSenders) {
    let sender = workers.directory.clone();
    let network_sender = workers.network_directory.clone();
    let weak = ui.as_weak();
    let sender_for_breadcrumb = sender.clone();
    let network_sender_for_breadcrumb = network_sender.clone();
    let state_for_breadcrumb = state.clone();
    ui.on_navigate_breadcrumb(move |index, generation| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if generation != ui.get_breadcrumb_generation() {
            return;
        }
        let target = {
            let app = state_for_breadcrumb
                .lock()
                .expect("app state mutex is not poisoned");
            breadcrumb::resolve_target(&ui, app.active(), index, generation)
                .map(|path| (app.active_window_state().active_tab, path))
        };
        if let Some((tab_id, location)) = target {
            if location
                .directory_path()
                .is_some_and(crate::network::is_unc_server_root)
            {
                platform::windows::network::record_runtime_event(
                    "network_device_navigation_submitted",
                );
            }
            submit_location_navigation(
                &sender_for_breadcrumb,
                &network_sender_for_breadcrumb,
                &state_for_breadcrumb,
                tab_id,
                location,
                NavigationKind::Normal,
            );
            refresh_ui(&ui, &state_for_breadcrumb);
        }
    });
}
