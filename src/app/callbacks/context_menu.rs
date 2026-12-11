use super::*;

pub(super) fn wire_open(
    ui: &AppWindow,
    state: &WindowSessions,
    workers: &WorkerSenders,
    quick_menu: &SharedQuickMenu,
    context_anchor: Arc<Mutex<(bool, i32, i32)>>,
) {
    let shell_menu_worker = workers.shell_menu.clone();
    let weak = ui.as_weak();
    let state_for_entry_menu = state.clone();
    let anchor_for_entry = context_anchor.clone();
    let quick_menu_for_entry = quick_menu.clone();
    let shell_menu_for_entry = shell_menu_worker.clone();
    ui.on_show_entry_menu(move |entry_id, x, y| {
        *anchor_for_entry.lock().expect("context anchor mutex") =
            (false, x.round() as i32, y.round() as i32);
        let mut app = state_for_entry_menu
            .lock()
            .expect("app state mutex is not poisoned");
        let tab_id = app.active_window_state().active_tab;
        let mut quick_access_path = None;
        if entry_id >= 0 {
            let id = EntryId(entry_id as u32);
            if let Some(tab) = app.active_window_state_mut().tabs.get_mut(&tab_id)
                && !tab.selected.contains(&id)
            {
                tab.select_entry(id, false, false);
            }
            quick_access_path = app.active().visible_entry(id).map(|entry| entry.path());
        }
        drop(app);
        if let Ok(mut menu) = quick_menu_for_entry.lock() {
            menu.command_palette = false;
            menu.active_quick_access_path = quick_access_path;
        }
        let remote = state_for_entry_menu
            .lock()
            .ok()
            .is_some_and(|app| webdav_ui::location_is_remote(&app));
        if let Some(ui) = weak.upgrade() {
            ui.set_context_menu_anchor_x(x);
            ui.set_context_menu_anchor_y(y);
            if remote {
                project_webdav_context_menu(
                    &ui,
                    &state_for_entry_menu,
                    &quick_menu_for_entry,
                    false,
                );
            } else {
                project_context_menu(&ui, &state_for_entry_menu, &quick_menu_for_entry, false);
                begin_shell_menu_load(
                    &ui,
                    &state_for_entry_menu,
                    &quick_menu_for_entry,
                    &shell_menu_for_entry,
                    false,
                );
            }
        }
    });

    let weak_for_palette = ui.as_weak();
    let state_for_palette = state.clone();
    let quick_menu_for_palette = quick_menu.clone();
    ui.on_open_command_palette(move || {
        let Some(ui) = weak_for_palette.upgrade() else {
            return;
        };
        let (key, language, rows) = {
            let app = state_for_palette
                .lock()
                .expect("app state mutex is not poisoned");
            let tab_id = app.active_window_state().active_tab;
            let navigation_request = app.active().latest_request();
            let can_paste = app.clipboard_has_files
                || app
                    .active()
                    .visible_location()
                    .and_then(NavigationLocation::webdav_place)
                    .is_some_and(|place| webdav_ui::can_paste_into_remote(&app, place));
            (
                QuickMenuKey {
                    window_id: state_for_palette.window_id,
                    tab_id,
                    navigation_request,
                    scope: QuickMenuScope::CommandPalette,
                },
                app.language,
                command_palette_rows(&app, can_paste),
            )
        };
        if let Ok(mut menu) = quick_menu_for_palette.lock() {
            menu.command_palette = true;
            menu.identity = None;
            menu.built_in_key = Some(key);
            menu.active_sidebar_target = None;
            menu.active_network_location = None;
            menu.active_quick_access_path = None;
            menu.language = Some(language);
            menu.built_in_rows = rows.clone();
            menu.all_rows = rows;
            menu.built_in_submenu_rows.clear();
            menu.submenu_rows.clear();
            menu.submenu_history.clear();
            menu.view.search_query.clear();
            menu.view.shell_loading = false;
            menu.view.submenu_open = false;
            menu.view.submenu_loading = false;
        }
        let anchor_x = ((ui.get_layout_width() - 320.0) / 2.0).max(16.0);
        let anchor_y = 64.0;
        ui.set_context_menu_anchor_x(anchor_x);
        ui.set_context_menu_anchor_y(anchor_y);
        project_filtered_context_menu(&ui, &quick_menu_for_palette, "");
        ui.set_context_menu_open(true);
        if let Some(window_id) = window_id_for_ui(&ui) {
            update_root_popup_projection(window_id);
            open_quick_menu_popup(window_id, anchor_x, anchor_y);
        }
    });

    let weak_for_more = ui.as_weak();
    ui.on_open_selection_more_menu(move |x, y| {
        if let Some(ui) = weak_for_more.upgrade() {
            ui.invoke_show_entry_menu(-1, x, y);
        }
    });

    let weak_for_open_loc = ui.as_weak();
    let state_for_open_loc = state.clone();
    let dir_for_open_loc = workers.directory.clone();
    let net_for_open_loc = workers.network_directory.clone();
    ui.on_open_selected_file_location(move || {
        let target = state_for_open_loc.lock().ok().and_then(|app| {
            let tab = app.active();
            let paths = selected_paths_for_tab(tab);
            (paths.len() == 1).then(|| {
                (
                    state_for_open_loc.window_id,
                    tab.id,
                    paths.into_iter().next().unwrap(),
                    app.language,
                )
            })
        });
        let Some((window_id, origin_tab_id, path, language)) = target else {
            return;
        };
        let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        else {
            if let Ok(mut app) = state_for_open_loc.lock()
                && let Some(tab) = app.tab_mut(origin_tab_id)
            {
                tab.error = Some(format!(
                    "reveal_target_missing:{}",
                    Texts::new(language).no_parent_location()
                ));
            }
            if let Some(ui) = weak_for_open_loc.upgrade() {
                refresh_regions(&ui, &state_for_open_loc, RefreshRegions::STATUS);
            }
            return;
        };
        submit_reveal_navigation(
            &dir_for_open_loc,
            &net_for_open_loc,
            &state_for_open_loc,
            window_id,
            origin_tab_id,
            parent.to_path_buf(),
            path,
        );
        if let Some(ui) = weak_for_open_loc.upgrade() {
            refresh_regions(&ui, &state_for_open_loc, RefreshRegions::CONTENT);
        }
    });

    let weak = ui.as_weak();
    let state_for_sidebar_menu = state.clone();
    let quick_menu_for_sidebar = quick_menu.clone();
    let shell_menu_for_sidebar = shell_menu_worker.clone();
    ui.on_show_sidebar_menu(move |group, stable_id, x, y| {
        let Some(ui) = weak.upgrade() else { return };
        let resolved = state_for_sidebar_menu.lock().ok().and_then(|app| {
            sidebar_menu_target(
                &app,
                state_for_sidebar_menu.window_id,
                group,
                stable_id.as_str(),
            )
        });
        let Some(resolved) = resolved else { return };
        let (language, tab_id, navigation_request, quick_access_pending) = state_for_sidebar_menu
            .lock()
            .ok()
            .map(|app| {
                let tab = app.active();
                (
                    app.language,
                    tab.id,
                    tab.latest_request(),
                    resolved
                        .quick_access_path
                        .as_ref()
                        .is_some_and(|path| app.quick_access_pending.contains(path)),
                )
            })
            .unwrap();
        let rows = sidebar_context_rows(&resolved, language, quick_access_pending);
        let key = QuickMenuKey {
            window_id: state_for_sidebar_menu.window_id,
            tab_id,
            navigation_request,
            scope: QuickMenuScope::Sidebar {
                group,
                stable_id: resolved.stable_id.clone(),
                generation: resolved.generation,
                target: resolved.target.clone(),
            },
        };
        let remote_location = matches!(resolved.destination, SidebarDestination::WebDav(_));
        if let Ok(mut menu) = quick_menu_for_sidebar.lock() {
            menu.command_palette = false;
            menu.identity = None;
            menu.active_sidebar_target = Some(resolved.clone());
            menu.active_network_location = resolved.network_location_id;
            menu.active_quick_access_path = resolved.quick_access_path.clone();
            menu.built_in_rows = rows.clone();
            menu.all_rows = if remote_location {
                rows.clone()
            } else {
                compose_quick_menu_rows(
                    &rows,
                    &(0..QUICK_MENU_PLACEHOLDER_ROWS)
                        .map(|_| quick_menu_placeholder())
                        .collect::<Vec<_>>(),
                )
            };
            menu.submenu_rows.clear();
            menu.submenu_history.clear();
            menu.view.search_query.clear();
            menu.view.shell_loading = !remote_location;
            menu.view.submenu_open = false;
            menu.view.submenu_loading = false;
        }
        ui.set_context_menu_anchor_x(x);
        ui.set_context_menu_anchor_y(y);
        project_filtered_context_menu(&ui, &quick_menu_for_sidebar, "");
        ui.set_context_menu_open(true);
        if let Some(window_id) = window_id_for_ui(&ui) {
            open_quick_menu_popup(window_id, x, y);
        }
        if remote_location {
            return;
        }
        begin_shell_menu_load_for(
            &ui,
            &quick_menu_for_sidebar,
            &shell_menu_for_sidebar,
            key,
            platform::windows::context_menu::ShellMenuLoadTarget::Item(resolved.target),
        );
    });
    let weak = ui.as_weak();
    let state_for_sidebar_background = state.clone();
    let quick_menu_for_sidebar_background = quick_menu.clone();
    ui.on_show_sidebar_background_menu(move |x, y| {
        let Some(ui) = weak.upgrade() else { return };
        let (visibility, language, tab_id, navigation_request) = state_for_sidebar_background
            .lock()
            .ok()
            .map(|app| {
                let tab = app.active();
                (
                    app.sidebar_visibility,
                    app.language,
                    tab.id,
                    tab.latest_request(),
                )
            })
            .unwrap();
        let mut rows = sidebar_visibility_rows(visibility, language);
        rows.push(quick_menu_separator());
        rows.push(quick_menu_row(
            webdav_ui::CMD_ADD_WEBDAV_LOCATION,
            0,
            if language == Language::Chinese {
                "添加 WebDAV 位置"
            } else {
                "Add WebDAV location"
            },
            true,
            false,
            false,
        ));
        let key = QuickMenuKey {
            window_id: state_for_sidebar_background.window_id,
            tab_id,
            navigation_request,
            scope: QuickMenuScope::SidebarBackground,
        };
        if let Ok(mut menu) = quick_menu_for_sidebar_background.lock() {
            menu.command_palette = false;
            menu.identity = None;
            menu.built_in_key = Some(key);
            menu.active_sidebar_target = None;
            menu.active_network_location = None;
            menu.active_quick_access_path = None;
            menu.built_in_rows = rows.clone();
            menu.all_rows = rows;
            menu.submenu_rows.clear();
            menu.submenu_history.clear();
            menu.view.search_query.clear();
            menu.view.shell_loading = false;
            menu.view.submenu_open = false;
            menu.view.submenu_loading = false;
        }
        ui.set_context_menu_anchor_x(x);
        ui.set_context_menu_anchor_y(y);
        project_filtered_context_menu(&ui, &quick_menu_for_sidebar_background, "");
        ui.set_context_menu_open(true);
        if let Some(window_id) = window_id_for_ui(&ui) {
            open_quick_menu_popup(window_id, x, y);
        }
    });
    let weak = ui.as_weak();
    let state_for_column_menu = state.clone();
    let quick_menu_for_column = quick_menu.clone();
    let anchor_for_column = context_anchor.clone();
    ui.on_show_column_menu(move |kind, x, y| {
        let Some(ui) = weak.upgrade() else { return };
        if !(0..ColumnKind::COUNT as i32).contains(&kind) {
            return;
        }
        *anchor_for_column.lock().expect("context anchor mutex") =
            (true, x.round() as i32, y.round() as i32);
        let (rows, submenu_rows) = {
            let app = state_for_column_menu
                .lock()
                .expect("app state mutex is not poisoned");
            let language = app.language;
            let layout = app.active_column_layout();
            let zh = |chinese: &'static str, english: &'static str| {
                if language == Language::Chinese {
                    chinese
                } else {
                    english
                }
            };
            let labels = [
                (ColumnKind::Name, "名称", "Name"),
                (ColumnKind::Modified, "修改时间", "Date modified"),
                (ColumnKind::Kind, "类型", "Type"),
                (ColumnKind::Size, "大小", "Size"),
                (ColumnKind::Created, "创建时间", "Date created"),
            ];
            let columns = labels
                .into_iter()
                .map(|(column, chinese, english)| {
                    let code = column.storage_code() as usize;
                    quick_menu_row(
                        CMD_COLUMN_TOGGLE_BASE + code as i32,
                        0,
                        zh(chinese, english),
                        column != ColumnKind::Name,
                        layout.visible[code],
                        false,
                    )
                })
                .collect::<Vec<_>>();
            let rows = vec![
                quick_menu_row(
                    CMD_COLUMN_FIT,
                    0,
                    zh("调整当前列宽以适应内容", "Size column to fit"),
                    true,
                    false,
                    false,
                ),
                quick_menu_row(
                    CMD_COLUMNS_FIT,
                    0,
                    zh("调整所有列宽以适应内容", "Size all columns to fit"),
                    true,
                    false,
                    false,
                ),
                quick_menu_separator(),
                quick_menu_row(-1, NODE_COLUMNS, zh("列", "Columns"), true, false, true),
            ];
            (rows, HashMap::from([(NODE_COLUMNS, columns)]))
        };
        if let Ok(mut menu) = quick_menu_for_column.lock() {
            menu.identity = None;
            menu.active_column = ColumnKind::from_storage_code(kind as u8);
            menu.built_in_rows = rows.clone();
            menu.all_rows = rows;
            menu.built_in_submenu_rows = submenu_rows;
            menu.submenu_rows.clear();
            menu.submenu_history.clear();
            menu.view.search_query.clear();
            menu.view.shell_loading = false;
            menu.view.submenu_open = false;
            menu.view.submenu_loading = false;
        }
        ui.set_context_menu_anchor_x(x);
        ui.set_context_menu_anchor_y(y);
        project_filtered_context_menu(&ui, &quick_menu_for_column, "");
        ui.set_context_menu_open(true);
        if let Some(window_id) = window_id_for_ui(&ui) {
            open_quick_menu_popup(window_id, x, y);
        }
    });
    let weak = ui.as_weak();
    let state_for_background_menu = state.clone();
    let anchor_for_background = context_anchor.clone();
    let quick_menu_for_background = quick_menu.clone();
    let shell_menu_for_background = shell_menu_worker.clone();
    ui.on_show_background_menu(move |x, y| {
        *anchor_for_background.lock().expect("context anchor mutex") =
            (true, x.round() as i32, y.round() as i32);
        if let Ok(mut app) = state_for_background_menu.lock() {
            let tab_id = app.active_window_state().active_tab;
            if let Some(tab) = app.active_window_state_mut().tabs.get_mut(&tab_id) {
                tab.clear_selection();
            }
        }
        let remote = state_for_background_menu
            .lock()
            .ok()
            .is_some_and(|app| webdav_ui::location_is_remote(&app));
        if let Some(ui) = weak.upgrade() {
            ui.set_context_menu_anchor_x(x);
            ui.set_context_menu_anchor_y(y);
            if remote {
                project_webdav_context_menu(
                    &ui,
                    &state_for_background_menu,
                    &quick_menu_for_background,
                    true,
                );
            } else {
                project_context_menu(
                    &ui,
                    &state_for_background_menu,
                    &quick_menu_for_background,
                    true,
                );
                begin_shell_menu_load(
                    &ui,
                    &state_for_background_menu,
                    &quick_menu_for_background,
                    &shell_menu_for_background,
                    true,
                );
            }
        }
    });
}

fn project_webdav_context_menu(
    ui: &AppWindow,
    state: &WindowSessions,
    quick_menu: &SharedQuickMenu,
    background: bool,
) {
    if ui.get_context_menu_open() {
        ui.invoke_dismiss_context_menu();
    }
    let (language, rows) = state
        .lock()
        .ok()
        .map(|app| {
            let tab = app.active();
            let can_paste = tab
                .visible_location()
                .and_then(NavigationLocation::webdav_place)
                .is_some_and(|place| webdav_ui::can_paste_into_remote(&app, place));
            let rows = if background {
                webdav_ui::background_menu_rows(app.language, can_paste)
            } else {
                let directory = tab.selected.iter().any(|id| {
                    tab.visible_entry(*id)
                        .is_some_and(|entry| entry.kind == crate::domain::EntryKind::Directory)
                });
                webdav_ui::entry_menu_rows(app.language, directory, tab.selected.len(), can_paste)
            };
            (app.language, rows)
        })
        .unwrap_or_else(|| (Language::Chinese, Vec::new()));
    if let Ok(mut menu) = quick_menu.lock() {
        menu.command_palette = false;
        menu.identity = None;
        menu.built_in_key = None;
        menu.active_sidebar_target = None;
        menu.active_network_location = None;
        menu.active_quick_access_path = None;
        menu.language = Some(language);
        menu.built_in_rows = rows.clone();
        menu.all_rows = rows;
        menu.built_in_submenu_rows.clear();
        menu.submenu_rows.clear();
        menu.submenu_history.clear();
        menu.view.search_query.clear();
        menu.view.shell_loading = false;
        menu.view.submenu_open = false;
        menu.view.submenu_loading = false;
    }
    project_filtered_context_menu(ui, quick_menu, "");
    ui.set_context_menu_open(true);
    if let Some(window_id) = window_id_for_ui(ui) {
        update_root_popup_projection(window_id);
        open_quick_menu_popup(
            window_id,
            ui.get_context_menu_anchor_x(),
            ui.get_context_menu_anchor_y(),
        );
    }
}

pub(in crate::app) fn filter_context_menu(
    ui: &AppWindow,
    quick_menu: &SharedQuickMenu,
    query: &str,
) {
    if let Some(window_id) = window_id_for_ui(ui) {
        cancel_context_submenu_hover(window_id);
    }
    if let Ok(mut menu) = quick_menu.lock() {
        menu.view.search_query = query.to_owned();
        menu.submenu_rows.clear();
        menu.submenu_history.clear();
        menu.active_submenu_token = None;
        menu.create_submenu_open = false;
        menu.active_submenu_request = menu.active_submenu_request.wrapping_add(1).max(1);
        menu.view.submenu_open = false;
        menu.view.submenu_loading = false;
    }
    project_filtered_context_menu(ui, quick_menu, query);
}

pub(in crate::app) fn move_context_selection(quick_menu: &SharedQuickMenu, direction: i32) -> i32 {
    let Ok(mut menu) = quick_menu.lock() else {
        return -1;
    };
    let next =
        next_enabled_context_index(&menu.view.filtered_rows, menu.view.active_index, direction);
    menu.view.active_index = next;
    next
}

pub(in crate::app) fn open_context_submenu(
    ui: &AppWindow,
    quick_menu: &SharedQuickMenu,
    shell_menu_worker: &platform::windows::context_menu::ShellMenuWorker,
    encoded_index: i32,
) {
    let (row, index) = {
        let Ok(menu) = quick_menu.lock() else {
            return;
        };
        let (rows, index) = if encoded_index < 0 {
            (&menu.submenu_rows, (-encoded_index - 1) as usize)
        } else {
            (&menu.view.filtered_rows, encoded_index as usize)
        };
        (rows.get(index).cloned(), index)
    };
    let Some(row) = row else {
        trace_quick_menu(
            "quick_menu_submenu_open_rejected",
            format!("encoded_index={} reason=row_missing", encoded_index),
        );
        return;
    };
    trace_quick_menu(
        "quick_menu_submenu_open_requested",
        format!(
            "encoded_index={} label={:?} node={} enabled={} submenu={}",
            encoded_index,
            row.label.as_str(),
            row.node_id,
            row.enabled,
            row.submenu,
        ),
    );
    if !row.enabled || !row.submenu || row.node_id <= 0 {
        trace_quick_menu(
            "quick_menu_submenu_open_rejected",
            format!(
                "encoded_index={} node={} reason=invalid_row",
                encoded_index, row.node_id,
            ),
        );
        return;
    }
    if encoded_index >= 0
        && let Ok(mut menu) = quick_menu.lock()
    {
        menu.view.active_index = index as i32;
    }
    if row.node_id != NODE_CREATE
        && let Ok(mut menu) = quick_menu.lock()
    {
        menu.create_submenu_open = false;
    }
    if row.node_id == NODE_CREATE {
        let token_ready = quick_menu.lock().ok().is_some_and(|mut menu| {
            menu.create_submenu_open = true;
            menu.create_submenu_token.is_some()
        });
        if !token_ready {
            if let Ok(mut menu) = quick_menu.lock() {
                let language = menu.language.unwrap_or(Language::English);
                menu.submenu_rows = vec![built_in_folder_row(language)];
                menu.view.submenu_open = true;
                menu.view.submenu_loading = menu.view.shell_loading;
                menu.view.submenu_active_index = 0;
            }
            return;
        }
    }
    let built_in = quick_menu.lock().ok().and_then(|mut menu| {
        let rows = menu.built_in_submenu_rows.get(&row.node_id)?.clone();
        menu.submenu_history.clear();
        menu.view.submenu_open = true;
        menu.view.submenu_loading = false;
        menu.view.submenu_active_index = first_enabled_context_index(&rows);
        menu.submenu_rows = rows;
        Some(())
    });
    if built_in.is_some() {
        return;
    }
    let mut submenu_is_open = false;
    let request = quick_menu.lock().ok().and_then(|mut menu| {
        submenu_is_open = menu.view.submenu_open;
        let identity = menu.identity.clone()?;
        let token = *menu.submenu_tokens.get(&row.node_id)?;
        if submenu_request_is_duplicate(submenu_is_open, menu.active_submenu_token, token) {
            return None;
        }
        if encoded_index < 0 {
            if let Some(token) = menu.active_submenu_token {
                let rows = menu.submenu_rows.clone();
                menu.submenu_history.push((token, rows));
            }
        } else {
            menu.submenu_history.clear();
        }
        menu.active_submenu_request = menu.active_submenu_request.wrapping_add(1).max(1);
        menu.active_submenu_token = Some(token);
        let preloaded = cached_submenu_rows(&menu, token);
        menu.submenu_rows.clear();
        Some((identity, menu.active_submenu_request, token, preloaded))
    });
    let Some((identity, submenu_request_id, token, preloaded)) = request else {
        trace_quick_menu(
            "quick_menu_submenu_request_skipped",
            format!(
                "encoded_index={} node={} submenu_open={} reason=missing_identity_token_or_duplicate",
                encoded_index, row.node_id, submenu_is_open,
            ),
        );
        return;
    };
    trace_quick_menu(
        "quick_menu_submenu_request_started",
        format!(
            "session={} request={} submenu_request={} token={} encoded_index={} cached={}",
            identity.session_id,
            identity.request_id,
            submenu_request_id,
            token,
            encoded_index,
            preloaded.is_some(),
        ),
    );
    if let Ok(mut menu) = quick_menu.lock() {
        menu.view.submenu_open = true;
        if encoded_index < 0 {
            menu.view.submenu_parent_anchor_y = menu.view.submenu_anchor_y;
            menu.view.submenu_anchor_y = 0.0;
        }
    }
    if let Some(rows) = preloaded {
        eprintln!(
            "{{\"event\":\"shell_submenu_cache_hit\",\"session\":{},\"request\":{},\"submenu_request\":{},\"token\":{},\"item_count\":{}}}",
            identity.session_id,
            identity.request_id,
            submenu_request_id,
            token,
            rows.len(),
        );
        if let Ok(mut menu) = quick_menu.lock() {
            menu.submenu_rows = filtered_context_rows(&rows, "");
            menu.view.submenu_loading = false;
        }
        project_context_submenu(ui, quick_menu);
        return;
    }
    eprintln!(
        "{{\"event\":\"shell_submenu_cache_miss\",\"session\":{},\"request\":{},\"submenu_request\":{},\"token\":{}}}",
        identity.session_id, identity.request_id, submenu_request_id, token,
    );
    if let Ok(mut menu) = quick_menu.lock() {
        menu.view.submenu_loading = true;
        if row.node_id == NODE_CREATE {
            let language = menu.language.unwrap_or(Language::English);
            menu.submenu_rows = vec![quick_menu_row(
                1,
                0,
                Texts::new(language).folder(),
                true,
                false,
                false,
            )];
            menu.view.submenu_active_index = 0;
        } else {
            menu.submenu_rows.clear();
        }
    }
    let _ = shell_menu_worker.send(
        platform::windows::context_menu::ShellMenuCommand::LoadSubmenu {
            session_id: identity.session_id,
            request_id: identity.request_id,
            submenu_request_id,
            token,
        },
    );
}

pub(in crate::app) fn close_context_submenu(ui: &AppWindow, quick_menu: &SharedQuickMenu) {
    let restored = quick_menu.lock().ok().map(|mut menu| {
        menu.view.submenu_loading = false;
        menu.create_submenu_open = false;
        if let Some((token, rows)) = menu.submenu_history.pop() {
            menu.active_submenu_token = Some(token);
            menu.view.submenu_anchor_y = menu.view.submenu_parent_anchor_y;
            menu.view.submenu_active_index = first_enabled_context_index(&rows);
            menu.submenu_rows = rows;
            true
        } else {
            menu.view.submenu_open = false;
            false
        }
    });
    if restored == Some(true)
        && let Some(window_id) = window_id_for_ui(ui)
    {
        let depth = WINDOW_RUNTIMES.with_borrow(|runtimes| {
            runtimes.get(&window_id).and_then(|runtime| {
                runtime
                    .quick_menu_popup
                    .session
                    .branches()
                    .len()
                    .checked_sub(2)
            })
        });
        if let Some(depth) = depth {
            WINDOW_RUNTIMES.with_borrow_mut(|runtimes| {
                if let Some(runtime) = runtimes.get_mut(&window_id) {
                    hide_quick_submenu_slots_from(&mut runtime.quick_menu_popup, depth);
                }
            });
        }
    }
}

pub(super) fn wire_interaction(
    ui: &AppWindow,
    workers: &WorkerSenders,
    quick_menu: &SharedQuickMenu,
) {
    let quick_menu_for_dismiss = quick_menu.clone();
    let shell_menu_for_dismiss = workers.shell_menu.clone();
    ui.on_dismiss_context_menu(move || {
        let identity = quick_menu_for_dismiss.lock().ok().and_then(|mut menu| {
            menu.active_sidebar_target = None;
            menu.active_network_location = None;
            menu.active_quick_access_path = None;
            menu.built_in_key = None;
            menu.create_submenu_open = false;
            menu.active_submenu_token = None;
            menu.active_submenu_request = menu.active_submenu_request.wrapping_add(1).max(1);
            menu.view.search_query.clear();
            menu.view.submenu_open = false;
            menu.view.submenu_loading = false;
            menu.identity.take()
        });
        if let Some(identity) = identity {
            let _ = shell_menu_for_dismiss.send(
                platform::windows::context_menu::ShellMenuCommand::Close {
                    session_id: identity.session_id,
                    request_id: identity.request_id,
                },
            );
        }
    });
}

pub(super) fn build_command_invoker(
    ui: &AppWindow,
    state: &WindowSessions,
    workers: &WorkerSenders,
    confirmations: &ConfirmationWindows,
    quick_menu: &SharedQuickMenu,
    context_anchor: Arc<Mutex<(bool, i32, i32)>>,
) -> Rc<dyn Fn(i32)> {
    let network_location_rename_ui = workers.network_location_rename.clone();
    let webdav_location_ui = workers.webdav_location.clone();
    let sender = workers.directory.clone();
    let network_sender = workers.network_directory.clone();
    let operation_sender = workers.operation.clone();
    let clipboard_sender = workers.clipboard.clone();
    let everything_sender = workers.everything.clone();
    let thumbnail_scheduler = workers.thumbnail.clone();
    let shell_menu_worker = workers.shell_menu.clone();
    let weak = ui.as_weak();
    let state_for_context_command = state.clone();
    let sender_for_context_command = operation_sender.clone();
    let delete_weak_for_context = confirmations.delete.clone();
    let clipboard_for_context = clipboard_sender.clone();
    let webdav_location_ui = webdav_location_ui.clone();
    let quick_menu_for_command = quick_menu.clone();
    let shell_menu_for_command = shell_menu_worker.clone();
    let everything_for_context_command = everything_sender.clone();
    Rc::new(move |command| {
        let mut regions = RefreshRegions::STATUS | RefreshRegions::COLUMNS;
        match command {
            1 => {
                let current = quick_menu_for_command
                    .lock()
                    .ok()
                    .and_then(|menu| menu.built_in_key.clone())
                    .is_some_and(|key| {
                        quick_menu_key_is_current(&state_for_context_command.shared, &key)
                    });
                if current
                    && let Some((tab_id, request_id, entry_id)) = create_default_folder(
                        &state_for_context_command,
                        &sender_for_context_command,
                    )
                    && let Some(ui) = weak.upgrade()
                {
                    refresh_regions(
                        &ui,
                        &state_for_context_command,
                        RefreshRegions::FILES | RefreshRegions::STATUS,
                    );
                    reveal_entry(
                        &ui,
                        &state_for_context_command.shared,
                        tab_id,
                        request_id,
                        entry_id,
                    );
                }
            }
            2 => request_clipboard_write(&state_for_context_command, &clipboard_for_context, false),
            3 => request_clipboard_write(&state_for_context_command, &clipboard_for_context, true),
            4 => {
                request_clipboard_paste(&state_for_context_command, &clipboard_for_context, &sender)
            }
            5 => begin_rename_ui(&weak, &state_for_context_command),
            6 => {
                if context_delete_request(6, platform::windows::shift_key_down()) == Some(true) {
                    if let (Some(ui), Some(delete_ui)) =
                        (weak.upgrade(), delete_weak_for_context.upgrade())
                    {
                        request_permanent_delete(&state_for_context_command, &ui, &delete_ui);
                    }
                } else {
                    submit_delete(
                        &state_for_context_command,
                        &sender_for_context_command,
                        false,
                    );
                }
            }
            CMD_REFRESH => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_refresh();
                }
            }
            CMD_OPEN_FILE_LOCATION => {
                regions = regions | RefreshRegions::CONTENT;
                let target = quick_menu_for_command
                    .lock()
                    .ok()
                    .and_then(|menu| menu.built_in_key.clone())
                    .filter(|key| quick_menu_key_is_current(&state_for_context_command.shared, key))
                    .and_then(|key| match key.scope {
                        QuickMenuScope::Content { paths, .. } if paths.len() == 1 => {
                            Some((key.window_id, key.tab_id, paths.into_iter().next()?))
                        }
                        QuickMenuScope::CommandPalette => {
                            state_for_context_command.lock().ok().and_then(|app| {
                                let tab = app.tab(key.tab_id)?;
                                let paths = selected_paths_for_tab(tab);
                                (paths.len() == 1).then(|| {
                                    (key.window_id, key.tab_id, paths.into_iter().next().unwrap())
                                })
                            })
                        }
                        _ => None,
                    });
                if let Some((window_id, origin_tab_id, path)) = target {
                    let language = state_for_context_command
                        .lock()
                        .map(|app| app.language)
                        .unwrap_or(Language::Chinese);
                    let Some(parent) = path
                        .parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                    else {
                        if let Ok(mut app) = state_for_context_command.lock()
                            && let Some(tab) = app.tab_mut(origin_tab_id)
                        {
                            tab.error = Some(format!(
                                "reveal_target_missing:{}",
                                Texts::new(language).no_parent_location()
                            ));
                        }
                        if let Some(ui) = weak.upgrade() {
                            refresh_regions(
                                &ui,
                                &state_for_context_command,
                                RefreshRegions::STATUS,
                            );
                        }
                        return;
                    };
                    submit_reveal_navigation(
                        &sender,
                        &network_sender,
                        &state_for_context_command,
                        window_id,
                        origin_tab_id,
                        parent.to_path_buf(),
                        path,
                    );
                }
            }
            command
                if (CMD_SIDEBAR_VISIBILITY_BASE..CMD_SIDEBAR_VISIBILITY_BASE + 5)
                    .contains(&command) =>
            {
                let is_sidebar_background =
                    quick_menu_for_command.lock().ok().is_some_and(|menu| {
                        menu.built_in_key.as_ref().is_some_and(|key| {
                            matches!(key.scope, QuickMenuScope::SidebarBackground)
                                && quick_menu_key_is_current(&state_for_context_command.shared, key)
                        })
                    });
                if is_sidebar_background && let Ok(mut app) = state_for_context_command.lock() {
                    toggle_sidebar_visibility(&mut app.sidebar_visibility, command);
                }
                refresh_all_windows(
                    &state_for_context_command.shared,
                    RefreshRegions::SIDEBAR | RefreshRegions::HOME,
                );
            }
            CMD_QUICK_ACCESS_PIN | CMD_QUICK_ACCESS_UNPIN => {
                let path = current_sidebar_menu_target(
                    &state_for_context_command,
                    &quick_menu_for_command,
                )
                .and_then(|target| target.quick_access_path);
                if let Some(path) = path {
                    submit_quick_access_change(
                        state_for_context_command.shared.clone(),
                        path,
                        command == CMD_QUICK_ACCESS_PIN,
                    );
                }
            }
            webdav_ui::CMD_ADD_WEBDAV_LOCATION => {
                let Some(window) = webdav_location_ui.upgrade() else {
                    return;
                };
                let Some(owner) = weak.upgrade() else { return };
                if let Ok(app) = state_for_context_command.lock() {
                    webdav_ui::show_new_dialog(&window, &owner, &app);
                }
            }
            webdav_ui::CMD_EDIT_WEBDAV_LOCATION => {
                let Some(id) = quick_menu_for_command
                    .lock()
                    .ok()
                    .and_then(|menu| menu.active_network_location)
                else {
                    return;
                };
                let Some(window) = webdav_location_ui.upgrade() else {
                    return;
                };
                let Some(owner) = weak.upgrade() else { return };
                if let Ok(app) = state_for_context_command.lock() {
                    webdav_ui::show_edit_dialog(&window, &owner, &app, id);
                }
            }
            webdav_ui::CMD_WEBDAV_DOWNLOAD | webdav_ui::CMD_WEBDAV_OPEN => {
                let opened = state_for_context_command.lock().ok().and_then(|app| {
                    let entries = webdav_ui::selected_remote_entries(&app)?;
                    (command == webdav_ui::CMD_WEBDAV_OPEN
                        && entries.len() == 1
                        && entries[0].kind == crate::domain::EntryKind::Directory)
                        .then(|| (app.active_window_state().active_tab, entries))
                });
                if let Some((tab_id, entries)) = opened {
                    regions = regions | RefreshRegions::CONTENT;
                    webdav_ui::open_entry(&state_for_context_command, &sender, tab_id, &entries[0]);
                } else if let Some(entries) = state_for_context_command
                    .lock()
                    .ok()
                    .and_then(|app| webdav_ui::selected_remote_entries(&app))
                {
                    webdav_ui::start_download(
                        state_for_context_command.shared.clone(),
                        entries,
                        command == webdav_ui::CMD_WEBDAV_OPEN,
                    );
                }
            }
            webdav_ui::CMD_WEBDAV_NEW_FOLDER => {
                let target = state_for_context_command.lock().ok().and_then(|app| {
                    let tab = app.active();
                    let place = tab
                        .visible_location()
                        .and_then(NavigationLocation::webdav_place)
                        .cloned()?;
                    Some((tab.id, place))
                });
                if let Some((tab_id, place)) = target {
                    webdav_ui::start_create_folder(
                        state_for_context_command.shared.clone(),
                        sender.clone(),
                        tab_id,
                        place,
                    );
                }
            }
            webdav_ui::CMD_WEBDAV_UPLOAD_FILES | webdav_ui::CMD_WEBDAV_UPLOAD_FOLDER => {
                let target = state_for_context_command.lock().ok().and_then(|app| {
                    let tab = app.active();
                    let place = tab
                        .visible_location()
                        .and_then(NavigationLocation::webdav_place)
                        .cloned()?;
                    Some((tab.id, place))
                });
                if let Some((tab_id, place)) = target {
                    let owner_hwnd = weak
                        .upgrade()
                        .map(|ui| native_window_handle(&ui))
                        .unwrap_or(0);
                    let shared = state_for_context_command.shared.clone();
                    let sender_for_upload = sender.clone();
                    let pick_folder = command == webdav_ui::CMD_WEBDAV_UPLOAD_FOLDER;
                    thread::spawn(move || {
                        let picked = if pick_folder {
                            platform::windows::everything_file_picker::pick_upload_folder(
                                owner_hwnd,
                            )
                            .map(|path| path.map(|p| vec![p]))
                        } else {
                            platform::windows::everything_file_picker::pick_upload_files(owner_hwnd)
                        };
                        match picked {
                            Ok(Some(paths)) if !paths.is_empty() => {
                                let _ = slint::invoke_from_event_loop(move || {
                                    webdav_ui::start_upload_paths(
                                        shared,
                                        sender_for_upload,
                                        tab_id,
                                        place,
                                        paths,
                                        None,
                                    );
                                });
                            }
                            Ok(_) => {}
                            Err(error) => {
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Ok(mut app) = shared.lock() {
                                        app.operation_errors.push(error.to_string());
                                    }
                                });
                            }
                        }
                    });
                }
            }
            webdav_ui::CMD_WEBDAV_COPY => {
                request_clipboard_write(&state_for_context_command, &clipboard_for_context, false);
            }
            webdav_ui::CMD_WEBDAV_CUT => {
                request_clipboard_write(&state_for_context_command, &clipboard_for_context, true);
            }
            webdav_ui::CMD_WEBDAV_PASTE => {
                request_clipboard_paste(
                    &state_for_context_command,
                    &clipboard_for_context,
                    &sender,
                );
            }
            webdav_ui::CMD_WEBDAV_RENAME => {
                begin_rename_ui(&weak, &state_for_context_command);
            }
            webdav_ui::CMD_WEBDAV_DELETE => {
                if let (Some(ui), Some(delete_ui)) =
                    (weak.upgrade(), delete_weak_for_context.upgrade())
                {
                    request_permanent_delete(&state_for_context_command, &ui, &delete_ui);
                }
            }
            CMD_ADD_NETWORK_LOCATION => {
                if let Ok(mut app) = state_for_context_command.lock()
                    && let Some(path) = app.active().visible_path().map(Path::to_path_buf)
                {
                    let name = network_location_default_name(&path);
                    let mut catalog = NetworkLocationCatalog::new(app.network_locations.clone());
                    match catalog.add_unc(path, name) {
                        Ok(_) => {
                            app.network_locations = catalog.locations().to_vec();
                            app.network_location_generation =
                                app.network_location_generation.wrapping_add(1).max(1);
                        }
                        Err(crate::network::NetworkLocationCatalogError::DuplicateTarget) => {}
                        Err(error) => app
                            .operation_errors
                            .push(format!("Failed to add network location: {error:?}")),
                    }
                }
                refresh_all_windows(
                    &state_for_context_command,
                    RefreshRegions::SIDEBAR | RefreshRegions::HOME,
                );
            }
            CMD_NETWORK_LOCATION_OPEN => {
                regions = regions | RefreshRegions::CONTENT;
                let sidebar = current_sidebar_menu_target(
                    &state_for_context_command,
                    &quick_menu_for_command,
                );
                if let Some(sidebar) = sidebar {
                    match sidebar.destination {
                        SidebarDestination::Directory(path) => {
                            let tab_id = state_for_context_command
                                .lock()
                                .ok()
                                .map(|app| app.active_window_state().active_tab);
                            if let Some(tab_id) = tab_id {
                                submit_path_navigation(
                                    &sender,
                                    &network_sender,
                                    &state_for_context_command,
                                    tab_id,
                                    path,
                                    NavigationKind::Normal,
                                );
                            }
                        }
                        SidebarDestination::Library(library) => {
                            let tab_id = state_for_context_command
                                .lock()
                                .ok()
                                .map(|app| app.active_window_state().active_tab);
                            if let Some(tab_id) = tab_id {
                                submit_library_navigation(
                                    &sender,
                                    &state_for_context_command,
                                    tab_id,
                                    library,
                                    NavigationKind::Normal,
                                );
                            }
                        }
                        SidebarDestination::External(identity) => {
                            thread::spawn(move || {
                                let _ = platform::open_path(&identity);
                            });
                        }
                        SidebarDestination::WebDav(place) => {
                            let tab_id = state_for_context_command
                                .lock()
                                .ok()
                                .map(|app| app.active_window_state().active_tab);
                            if let Some(tab_id) = tab_id {
                                submit_webdav_navigation(
                                    &sender,
                                    &state_for_context_command,
                                    tab_id,
                                    place,
                                    NavigationKind::Normal,
                                );
                            }
                        }
                    }
                    if let Some(ui) = weak.upgrade() {
                        refresh_regions(&ui, &state_for_context_command, regions);
                    }
                    return;
                }
                let target = selected_network_location_target(
                    &state_for_context_command,
                    &quick_menu_for_command,
                );
                match target {
                    Some(NetworkTarget::WindowsPath(path)) => {
                        let tab_id = state_for_context_command
                            .lock()
                            .ok()
                            .map(|app| app.active_window_state().active_tab);
                        if let Some(tab_id) = tab_id {
                            submit_path_navigation(
                                &sender,
                                &network_sender,
                                &state_for_context_command,
                                tab_id,
                                path,
                                NavigationKind::Normal,
                            );
                        }
                    }
                    Some(NetworkTarget::WebDav(connection)) => {
                        let tab_id = state_for_context_command
                            .lock()
                            .ok()
                            .map(|app| app.active_window_state().active_tab);
                        if let Some(tab_id) = tab_id {
                            submit_webdav_navigation(
                                &sender,
                                &state_for_context_command,
                                tab_id,
                                crate::domain::WebDavPlace {
                                    connection_id: connection.connection_id,
                                    revision: connection.revision,
                                    root: connection.root.clone(),
                                    path: connection.root,
                                },
                                NavigationKind::Normal,
                            );
                        }
                    }
                    Some(NetworkTarget::ShellItemId(identity)) => {
                        thread::spawn(move || {
                            if let Err(error) = platform::open_path(&identity) {
                                eprintln!("unable to open Windows network location: {error}");
                            }
                        });
                    }
                    None => {}
                }
            }
            CMD_NETWORK_LOCATION_OPEN_NEW_TAB => {
                regions = regions | RefreshRegions::CONTENT;
                let sidebar = current_sidebar_menu_target(
                    &state_for_context_command,
                    &quick_menu_for_command,
                );
                if let Some(sidebar) = sidebar {
                    match sidebar.destination {
                        SidebarDestination::Directory(path) => {
                            let tab_id = state_for_context_command.lock().ok().map(|mut app| {
                                app.create_tab(NavigationLocation::Directory(path.clone()))
                            });
                            if let Some(tab_id) = tab_id {
                                submit_path_navigation(
                                    &sender,
                                    &network_sender,
                                    &state_for_context_command,
                                    tab_id,
                                    path,
                                    NavigationKind::Refresh,
                                );
                            }
                        }
                        SidebarDestination::Library(library) => {
                            let tab_id = state_for_context_command.lock().ok().map(|mut app| {
                                app.create_tab(NavigationLocation::Library(library.clone()))
                            });
                            if let Some(tab_id) = tab_id {
                                submit_library_navigation(
                                    &sender,
                                    &state_for_context_command,
                                    tab_id,
                                    library,
                                    NavigationKind::Refresh,
                                );
                            }
                        }
                        SidebarDestination::WebDav(place) => {
                            let tab_id = state_for_context_command.lock().ok().map(|mut app| {
                                app.create_tab(NavigationLocation::WebDav(place.clone()))
                            });
                            if let Some(tab_id) = tab_id {
                                submit_webdav_navigation(
                                    &sender,
                                    &state_for_context_command,
                                    tab_id,
                                    place,
                                    NavigationKind::Refresh,
                                );
                            }
                        }
                        SidebarDestination::External(_) => {}
                    }
                    if let Some(ui) = weak.upgrade() {
                        refresh_regions(&ui, &state_for_context_command, regions);
                    }
                    return;
                }
                let path = selected_network_location_path(
                    &state_for_context_command,
                    &quick_menu_for_command,
                );
                if let Some(path) = path {
                    let tab_id = state_for_context_command
                        .lock()
                        .ok()
                        .map(|mut app| app.create_tab(NavigationLocation::Directory(path.clone())));
                    if let Some(tab_id) = tab_id {
                        submit_path_navigation(
                            &sender,
                            &network_sender,
                            &state_for_context_command,
                            tab_id,
                            path,
                            NavigationKind::Refresh,
                        );
                    }
                }
            }
            CMD_NETWORK_LOCATION_MANAGE_CREDENTIALS => {
                if let Err(error) = platform::open_windows_credentials()
                    && let Ok(mut app) = state_for_context_command.lock()
                {
                    app.operation_errors
                        .push(format!("Failed to open Windows credentials: {error}"));
                }
            }
            CMD_NETWORK_LOCATION_RENAME => {
                let selected =
                    selected_network_location(&state_for_context_command, &quick_menu_for_command)
                        .and_then(|location| {
                            state_for_context_command
                                .lock()
                                .ok()
                                .map(|app| (location, app.language, app.dark_theme()))
                        });
                if let (Some((location, language, dark_theme)), Some(window), Some(ui)) = (
                    selected,
                    network_location_rename_ui.upgrade(),
                    weak.upgrade(),
                ) {
                    configure_network_location_rename_window(
                        &window,
                        location.id,
                        &location.display_name,
                        language,
                        dark_theme,
                        location.source,
                    );
                    show_centered_dialog(&ui, &window);
                }
            }
            CMD_NETWORK_LOCATION_COPY_ADDRESS => {
                let sidebar_path = current_sidebar_menu_target(
                    &state_for_context_command,
                    &quick_menu_for_command,
                )
                .and_then(|target| match target.destination {
                    SidebarDestination::Directory(path) | SidebarDestination::External(path) => {
                        Some(path)
                    }
                    SidebarDestination::Library(_) | SidebarDestination::WebDav(_) => None,
                });
                if let Some(path) = sidebar_path.or_else(|| {
                    selected_network_location_path(
                        &state_for_context_command,
                        &quick_menu_for_command,
                    )
                }) {
                    let result = platform::windows::clipboard::write_text(path.as_os_str());
                    if let Err(error) = result
                        && let Ok(mut app) = state_for_context_command.lock()
                    {
                        app.operation_errors
                            .push(format!("Failed to copy network address: {error}"));
                    }
                }
            }
            CMD_NETWORK_LOCATION_REMOVE
                if selected_network_location(
                    &state_for_context_command,
                    &quick_menu_for_command,
                )
                .is_some_and(|location| {
                    location.source == NetworkLocationSource::WindowsImported
                        && location.shell_path.is_some()
                }) =>
            {
                let selected =
                    selected_network_location(&state_for_context_command, &quick_menu_for_command);
                if let Some(location) = selected
                    && let Some(delete_ui) = delete_weak_for_context.upgrade()
                {
                    let language = state_for_context_command
                        .lock()
                        .map(|app| app.language)
                        .unwrap_or(Language::Chinese);
                    delete_ui.set_kind(0);
                    delete_ui.set_title_text(
                        match language {
                            Language::Chinese => "移除此网络位置？",
                            Language::English => "Remove this network location?",
                        }
                        .into(),
                    );
                    delete_ui.set_detail_text(explorer_network_location_warning(language).into());
                    delete_ui.set_primary_text(
                        match language {
                            Language::Chinese => "移除",
                            Language::English => "Remove",
                        }
                        .into(),
                    );
                    if let Ok(mut app) = state_for_context_command.lock() {
                        app.pending_permanent_delete = None;
                        app.pending_imported_network_location_remove = Some(location);
                    }
                    if let Some(ui) = weak.upgrade() {
                        show_confirmation_window(&ui, None, &delete_ui);
                    }
                }
            }
            CMD_NETWORK_LOCATION_REMOVE
            | CMD_NETWORK_LOCATION_MOVE_UP
            | CMD_NETWORK_LOCATION_MOVE_DOWN => {
                let id = quick_menu_for_command
                    .lock()
                    .ok()
                    .and_then(|menu| menu.active_network_location);
                if let Some(id) = id
                    && let Ok(mut app) = state_for_context_command.lock()
                {
                    let mut catalog = NetworkLocationCatalog::new(app.network_locations.clone());
                    let result = match command {
                        CMD_NETWORK_LOCATION_REMOVE => catalog.remove(id).map(|_| ()),
                        CMD_NETWORK_LOCATION_MOVE_UP | CMD_NETWORK_LOCATION_MOVE_DOWN => {
                            let positions = catalog
                                .locations()
                                .iter()
                                .position(|location| location.id == id);
                            positions
                                .map(|position| {
                                    let next = if command == CMD_NETWORK_LOCATION_MOVE_UP {
                                        position.saturating_sub(1)
                                    } else {
                                        position
                                            .saturating_add(1)
                                            .min(catalog.locations().len().saturating_sub(1))
                                    };
                                    catalog.move_to(id, next)
                                })
                                .unwrap_or(Err(
                                    crate::network::NetworkLocationCatalogError::NotFound,
                                ))
                        }
                        _ => unreachable!(),
                    };
                    match result {
                        Ok(_) => {
                            app.network_locations = catalog.locations().to_vec();
                            app.network_location_generation =
                                app.network_location_generation.wrapping_add(1).max(1);
                        }
                        Err(error) => app
                            .operation_errors
                            .push(format!("Failed to manage network location: {error:?}")),
                    }
                }
                refresh_all_windows(
                    &state_for_context_command.shared,
                    RefreshRegions::SIDEBAR | RefreshRegions::HOME,
                );
            }
            command if (CMD_VIEW_BASE..CMD_VIEW_BASE + 8).contains(&command) => {
                if let Some(mode) = ViewMode::from_storage_code((command - CMD_VIEW_BASE) as u8) {
                    let anchor = weak
                        .upgrade()
                        .and_then(|ui| capture_view_mode_anchor(&ui, &state_for_context_command));
                    set_view_mode(&state_for_context_command, mode);
                    refresh_view_windows(&state_for_context_command, weak.upgrade().as_ref());
                    if let Some(ui) = weak.upgrade() {
                        restore_view_mode_focus(&ui, &state_for_context_command, anchor);
                        request_visible_file_images(
                            &ui,
                            &state_for_context_command.shared,
                            state_for_context_command.window_id,
                            &thumbnail_scheduler,
                        );
                    }
                }
            }
            command if (CMD_SORT_BASE..CMD_SORT_BASE + 5).contains(&command) => {
                if let Some(field) = SortField::from_storage_code((command - CMD_SORT_BASE) as u8) {
                    set_sort_field(&state_for_context_command, field);
                    let search = state_for_context_command.lock().ok().and_then(|app| {
                        let tab = app.active();
                        (tab.page_source == PageSource::Search)
                            .then(|| (tab.id, tab.search_query.clone()))
                    });
                    if let Some((tab_id, query)) = search {
                        submit_search(
                            &everything_for_context_command,
                            &state_for_context_command.shared,
                            weak.upgrade().as_ref(),
                            tab_id,
                            query,
                        );
                    }
                    refresh_view_windows(&state_for_context_command, weak.upgrade().as_ref());
                }
            }
            CMD_SORT_ASC | CMD_SORT_DESC => {
                set_sort_direction(
                    &state_for_context_command,
                    if command == CMD_SORT_ASC {
                        SortDirection::Ascending
                    } else {
                        SortDirection::Descending
                    },
                );
                let search = state_for_context_command.lock().ok().and_then(|app| {
                    let tab = app.active();
                    (tab.page_source == PageSource::Search)
                        .then(|| (tab.id, tab.search_query.clone()))
                });
                if let Some((tab_id, query)) = search {
                    submit_search(
                        &everything_for_context_command,
                        &state_for_context_command.shared,
                        weak.upgrade().as_ref(),
                        tab_id,
                        query,
                    );
                }
                refresh_view_windows(&state_for_context_command, weak.upgrade().as_ref());
            }
            command
                if ((CMD_GROUP_BASE..CMD_GROUP_BASE + 6).contains(&command)
                    || matches!(command, CMD_GROUP_ASC | CMD_GROUP_DESC))
                    && apply_group_command(&state_for_context_command, command) =>
            {
                refresh_view_windows(&state_for_context_command, weak.upgrade().as_ref());
            }
            CMD_COLUMN_FIT | CMD_COLUMNS_FIT => {
                if let Ok(mut app) = state_for_context_command.lock() {
                    let current = quick_menu_for_command
                        .lock()
                        .ok()
                        .and_then(|menu| menu.active_column)
                        .unwrap_or(ColumnKind::Name);
                    let widths = std::array::from_fn(|index| {
                        fitted_column_width(
                            &app,
                            ColumnKind::from_storage_code(index as u8).unwrap(),
                        )
                    });
                    if command == CMD_COLUMNS_FIT {
                        app.update_active_column_layout(|layout| layout.widths = widths);
                    } else {
                        app.update_active_column_layout(|layout| {
                            layout.widths[current.storage_code() as usize] =
                                widths[current.storage_code() as usize]
                        });
                    }
                }
            }
            command
                if (CMD_COLUMN_TOGGLE_BASE..CMD_COLUMN_TOGGLE_BASE + ColumnKind::COUNT as i32)
                    .contains(&command) =>
            {
                if let Some(kind) =
                    ColumnKind::from_storage_code((command - CMD_COLUMN_TOGGLE_BASE) as u8)
                    && kind != ColumnKind::Name
                {
                    let index = kind.storage_code() as usize;
                    if let Ok(mut app) = state_for_context_command.lock() {
                        app.update_active_column_layout(|layout| {
                            layout.visible[index] = !layout.visible[index]
                        });
                    }
                }
            }
            CMD_PALETTE_NEW_TAB => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_new_tab();
                }
            }
            CMD_PALETTE_CLOSE_TAB => {
                if let Some(ui) = weak.upgrade() {
                    let active_tab = state_for_context_command
                        .lock()
                        .ok()
                        .map(|app| app.active_window_state().active_tab.0 as i32);
                    if let Some(tab_id) = active_tab {
                        ui.invoke_close_tab(tab_id);
                    }
                }
            }
            CMD_PALETTE_RESTORE_TAB => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_restore_tab();
                }
            }
            CMD_PALETTE_GO_HOME => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_navigate_sidebar(-1);
                }
            }
            CMD_PALETTE_NAVIGATE_UP => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_navigate_up();
                }
            }
            CMD_PALETTE_NAVIGATE_BACK => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_navigate_back();
                }
            }
            CMD_PALETTE_NAVIGATE_FORWARD => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_navigate_forward();
                }
            }
            CMD_PALETTE_FOCUS_SEARCH => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_begin_search();
                }
            }
            CMD_PALETTE_EXIT_SEARCH => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_exit_search();
                }
            }
            CMD_PALETTE_IN_PAGE_FILTER => {
                if let Ok(mut app) = state_for_context_command.lock() {
                    let tab_id = app.active_window_state().active_tab;
                    if let Some(tab) = app.active_window_state_mut().tabs.get_mut(&tab_id)
                        && tab.page_source == PageSource::Directory
                    {
                        tab.in_page_filter_open = true;
                    }
                }
                if let Some(ui) = weak.upgrade() {
                    refresh_ui(&ui, &state_for_context_command);
                    ui.invoke_focus_in_page_filter();
                }
            }
            CMD_PALETTE_OPEN_SETTINGS => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_open_settings();
                }
            }
            CMD_PALETTE_TOGGLE_HIDDEN => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_toggle_hidden_files();
                }
            }
            CMD_PALETTE_TOGGLE_SELECTION_BAR => {
                let next_enabled = state_for_context_command
                    .lock()
                    .ok()
                    .map(|app| !app.selection_action_bar_enabled)
                    .unwrap_or(true);
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_change_selection_action_bar_enabled(next_enabled);
                }
            }
            CMD_PALETTE_THEME_SYSTEM | CMD_PALETTE_THEME_LIGHT | CMD_PALETTE_THEME_DARK => {
                let mode = match command {
                    CMD_PALETTE_THEME_LIGHT => 1,
                    CMD_PALETTE_THEME_DARK => 2,
                    _ => 0,
                };
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_change_theme(mode);
                }
            }
            CMD_PALETTE_TOGGLE_LANGUAGE => {
                let next_language = state_for_context_command
                    .lock()
                    .ok()
                    .map(|app| {
                        if app.language == Language::Chinese {
                            1
                        } else {
                            0
                        }
                    })
                    .unwrap_or(0);
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_change_language(next_language);
                }
            }
            CMD_PALETTE_OPEN_OPERATIONS => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_open_operation_window();
                }
            }
            CMD_PALETTE_UNDO | CMD_CONTEXT_UNDO => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_request_undo();
                }
            }
            CMD_PALETTE_REDO | CMD_CONTEXT_REDO => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_request_redo();
                }
            }
            CMD_PALETTE_OPEN_CLIPBOARD_PATH => {
                let target_path = state_for_context_command
                    .lock()
                    .ok()
                    .and_then(|app| app.clipboard_path_target.clone());
                if let Some(path) = target_path
                    && let Some(ui) = weak.upgrade()
                {
                    let display = display_path(&path);
                    ui.invoke_navigate_path(display.into());
                }
            }
            CMD_PALETTE_COPY_PATH => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_copy_selected_paths();
                }
            }
            CMD_PALETTE_PERMANENT_DELETE => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_request_delete(true);
                }
            }
            CMD_PALETTE_PROPERTIES => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_open_selected_properties();
                }
            }
            command if command >= SHELL_CONTEXT_COMMAND_BASE => {
                let Some(identity) = quick_menu_for_command
                    .lock()
                    .ok()
                    .and_then(|menu| menu.identity.clone())
                    .filter(|identity| identity.ready)
                else {
                    return;
                };
                let command_id = (command - SHELL_CONTEXT_COMMAND_BASE) as u32;
                let shell_delete_permanent =
                    quick_menu_for_command.lock().ok().is_some_and(|menu| {
                        menu.all_rows.iter().any(|row| {
                            row.id == command
                                && row.search_text.as_str().eq_ignore_ascii_case("delete")
                        })
                    }) && platform::windows::shift_key_down();
                if let Ok(mut menu) = quick_menu_for_command.lock() {
                    menu.pending_shell_delete_permanent = shell_delete_permanent;
                }
                let creates_item = quick_menu_for_command.lock().ok().is_some_and(|menu| {
                    menu.active_submenu_token
                        .is_some_and(|token| menu.create_submenu_token == Some(token))
                });
                if !quick_menu_key_is_current(&state_for_context_command.shared, &identity.key) {
                    if let Ok(mut app) = state_for_context_command.lock() {
                        app.operation_errors
                            .push("Discarded stale Shell menu invocation".to_owned());
                    }
                    return;
                }
                let (_, x, y) = *context_anchor.lock().expect("context anchor mutex");
                if let Some(ui) = weak.upgrade() {
                    let scale = ui.window().scale_factor();
                    let client = crate::quick_menu_popup::PhysicalPoint::new(
                        (x as f32 * scale).round() as i32,
                        (y as f32 * scale).round() as i32,
                    );
                    let Ok(screen) = platform::windows::quick_menu_window::client_point_to_screen(
                        native_window_handle(&ui),
                        client,
                    ) else {
                        return;
                    };
                    if creates_item
                        && let QuickMenuScope::Content { paths, location: Some(platform::windows::context_menu::ShellMenuBackgroundTarget::FileSystem(folder)) } = identity.key.scope.clone()
                        && paths.is_empty()
                        && let Ok(mut app) = state_for_context_command.lock()
                        && let Some(baseline) =
                            app.tab(identity.key.tab_id).map(directory_path_snapshot)
                    {
                        app.pending_shell_creates.insert(
                            identity.key.window_id,
                            PendingShellCreate {
                                window_id: identity.key.window_id,
                                tab_id: identity.key.tab_id,
                                directory: folder,
                                baseline,
                                started_at: Instant::now(),
                            },
                        );
                    }
                    if shell_menu_for_command
                        .send(platform::windows::context_menu::ShellMenuCommand::Invoke {
                            session_id: identity.session_id,
                            request_id: identity.request_id,
                            command_id,
                            owner_window: native_window_handle(&ui),
                            screen_x: screen.x,
                            screen_y: screen.y,
                        })
                        .is_err()
                        && let Ok(mut app) = state_for_context_command.lock()
                    {
                        app.pending_shell_creates.remove(&identity.key.window_id);
                    }
                }
            }
            _ => {}
        }
        if let Some(ui) = weak.upgrade() {
            refresh_regions(&ui, &state_for_context_command, regions);
        }
    })
}
