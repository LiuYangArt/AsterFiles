use super::*;
use crate::domain::{DirectoryViewPreference, EntryKind, LibraryLocationId, WebDavPlace};
use crate::network::{NetworkLocation, NetworkLocationSource, NetworkTarget, WebDavConnection};
use crate::platform::{KnownLocation, KnownLocationKind};

fn file_entry(id: u32, name: &str, size_bytes: Option<u64>, is_dir: bool) -> FileEntry {
    FileEntry {
        id: EntryId(id),
        original_name: name.into(),
        display_name: name.to_owned(),
        name_highlights: Vec::new(),
        path: PathBuf::from(r"C:\work").join(name).into(),
        kind: if is_dir {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
        open_target: None,
        library_source_index: None,
        icon_requires_path: false,
        parent_display: String::new(),
        size_bytes,
        folder_size: FolderSizeState::Unknown,
        modified: None,
        created: None,
        webdav: None,
    }
}

fn commit_location(tab: &mut TabSession, location: NavigationLocation) {
    let (request, _) = tab.begin_navigation(location.clone(), NavigationKind::Normal);
    let preference = DirectoryViewPreference::default();
    assert!(tab.accept_directory_batch(request, Vec::new(), preference));
    assert!(tab.finish_directory_navigation(request, location, preference, None));
}

#[test]
fn issue_201_active_sidebar_id_resolves_home_quick_access_drive_library_webdav_and_settings() {
    let mut app = AppState::new_for_test(vec![PathBuf::from(r"C:\work")], 0, [0, 1, 2, 3]);
    let window_id = app.active_window;
    app.sidebar = vec![
        KnownLocation {
            label: "Desktop".to_owned(),
            path: PathBuf::from(r"C:\Users\Dev\Desktop"),
            kind: KnownLocationKind::Pinned,
            drive_root: None,
        },
        KnownLocation {
            label: "Local Disk (C:)".to_owned(),
            path: PathBuf::from(r"C:\"),
            kind: KnownLocationKind::Drive,
            drive_root: Some(PathBuf::from(r"C:\")),
        },
    ];
    app.network_locations.push(NetworkLocation {
        id: 42,
        display_name: "NAS".to_owned(),
        target: NetworkTarget::WebDav(WebDavConnection {
            connection_id: 7,
            revision: 1,
            https: true,
            host: "nas.local".to_owned(),
            port: 443,
            root: "/".to_owned(),
            username: "user".to_owned(),
        }),
        source: NetworkLocationSource::AsterOwned,
        sort_order: 0,
        shell_path: None,
    });

    let tab_id = app.active_window_state().active_tab;
    app.tab_mut(tab_id)
        .unwrap()
        .navigate_home(NavigationKind::Normal);
    assert_eq!(
        ui_refresh::active_sidebar_id(&app, app.active(), window_id),
        "home"
    );

    commit_location(
        app.tab_mut(tab_id).unwrap(),
        NavigationLocation::Directory(PathBuf::from(r"c:\users\dev\desktop\")),
    );
    assert_eq!(
        ui_refresh::active_sidebar_id(&app, app.active(), window_id),
        "location:0"
    );

    commit_location(
        app.tab_mut(tab_id).unwrap(),
        NavigationLocation::Directory(PathBuf::from(r"C:\Users\Dev\Projects\AsterFiles")),
    );
    assert_eq!(
        ui_refresh::active_sidebar_id(&app, app.active(), window_id),
        "location:1"
    );

    let library_target = LibraryLocationId {
        identity: std::ffi::OsString::from("docs-lib"),
        display_name: "Documents".to_owned(),
    };
    commit_location(
        app.tab_mut(tab_id).unwrap(),
        NavigationLocation::Library(library_target.clone()),
    );
    assert_eq!(
        ui_refresh::active_sidebar_id(&app, app.active(), window_id),
        library_stable_id(library_target.identity.as_os_str())
    );

    commit_location(
        app.tab_mut(tab_id).unwrap(),
        NavigationLocation::WebDav(WebDavPlace {
            connection_id: 7,
            revision: 1,
            root: "/".to_owned(),
            path: "/photos".to_owned(),
        }),
    );
    assert_eq!(
        ui_refresh::active_sidebar_id(&app, app.active(), window_id),
        "network-location:42"
    );

    app.tab_mut(tab_id).unwrap().kind = TabKind::Settings;
    assert_eq!(
        ui_refresh::active_sidebar_id(&app, app.active(), window_id),
        ""
    );
}

#[test]
fn issue_201_status_text_shows_selection_total_size_only_when_fast_and_complete() {
    let mut tab = TabSession::new(TabId(1));
    tab.load_state = LoadState::Complete;
    tab.replace_entries(vec![
        file_entry(1, "a.bin", Some(1024), false),
        file_entry(2, "b.bin", Some(2048), false),
        file_entry(3, "folder", None, true),
    ]);
    tab.selected.insert(EntryId(1));
    tab.selected.insert(EntryId(2));
    assert_eq!(
        status_text(&tab, Texts::new(Language::Chinese)),
        "已选择 2 项 · 3.0 KB"
    );
    assert_eq!(
        status_text(&tab, Texts::new(Language::English)),
        "2 selected · 3.0 KB"
    );

    tab.selected.insert(EntryId(3));
    assert_eq!(
        status_text(&tab, Texts::new(Language::Chinese)),
        "已选择 3 项"
    );
}

#[test]
fn issue_201_error_page_projection_shows_retry_and_back_except_permission_denied() {
    i_slint_backend_testing::init_no_event_loop();
    let mut app = AppState::new_for_test(vec![PathBuf::from(r"C:\work")], 0, [0, 1, 2, 3]);
    let window_id = app.active_window;
    let tab_id = app.active_window_state().active_tab;
    let (req, _) = app
        .tab_mut(tab_id)
        .unwrap()
        .begin_directory_navigation(PathBuf::from(r"C:\missing"), NavigationKind::Normal);
    app.tab_mut(tab_id).unwrap().fail_directory_navigation(
        req,
        LoadState::NotFound,
        "missing".to_owned(),
    );
    let state = WindowSessions::new(Arc::new(Mutex::new(app)), window_id);
    let ui = AppWindow::new().unwrap();
    refresh_ui(&ui, &state);
    assert!(ui.get_show_error_retry());
    assert!(ui.get_show_error_back());

    {
        let mut app = state.lock().unwrap();
        let (req, _) = app
            .tab_mut(tab_id)
            .unwrap()
            .begin_directory_navigation(PathBuf::from(r"C:\denied"), NavigationKind::Normal);
        app.tab_mut(tab_id).unwrap().fail_directory_navigation(
            req,
            LoadState::PermissionDenied,
            "denied".to_owned(),
        );
    }
    refresh_ui(&ui, &state);
    assert!(!ui.get_show_error_retry());
    assert!(!ui.get_show_error_back());
    assert!(ui.get_show_request_access());
}

#[test]
fn issue_202_focus_only_and_tab_navigation_and_quick_menu_hints_work() {
    let mut tab = TabSession::new(TabId(1));
    tab.load_state = LoadState::Complete;
    tab.replace_entries(vec![
        file_entry(1, "a.txt", Some(10), false),
        file_entry(2, "b.txt", Some(20), false),
        file_entry(3, "c.txt", Some(30), false),
        file_entry(4, "d.txt", Some(40), false),
    ]);
    tab.move_focus(0, false);
    assert_eq!(tab.focused, Some(EntryId(1)));
    assert_eq!(tab.selected.as_ref(), &[EntryId(1)]);

    tab.move_focus_only(2);
    assert_eq!(tab.focused, Some(EntryId(3)));
    assert_eq!(tab.selected.as_ref(), &[EntryId(1)]);
    tab.toggle_focused();
    assert_eq!(tab.selected.as_ref(), &[EntryId(1), EntryId(3)]);

    tab.focus_boundary_only(true);
    assert_eq!(tab.focused, Some(EntryId(4)));
    assert_eq!(tab.selected.as_ref(), &[EntryId(1), EntryId(3)]);

    let order = [TabId(10), TabId(20), TabId(30)];
    assert_eq!(relative_tab_target(&order, TabId(10), 1), Some(TabId(20)));
    assert_eq!(relative_tab_target(&order, TabId(10), -1), Some(TabId(30)));
    assert_eq!(relative_tab_target(&order, TabId(30), 1), Some(TabId(10)));
    assert_eq!(slot_tab_target(&order, TabId(10), 2), Some(TabId(20)));
    assert_eq!(slot_tab_target(&order, TabId(10), 9), Some(TabId(30)));
    assert_eq!(slot_tab_target(&order, TabId(10), 1), None);

    assert_eq!(grid_focus_columns(0, 5), 1);
    assert_eq!(grid_focus_columns(4, 5), 5);
    assert_eq!(page_focus_step(400.0, 40.0, 3), 30);

    assert_eq!(Texts::new(Language::Chinese).copied_paths(1), "已复制路径");
    assert_eq!(
        Texts::new(Language::Chinese).copied_paths(3),
        "已复制 3 个路径"
    );
    assert_eq!(Texts::new(Language::English).copied_paths(1), "Copied path");
    assert_eq!(
        Texts::new(Language::English).copied_paths(2),
        "Copied 2 paths"
    );

    let app = AppState::new_for_test(vec![PathBuf::from(r"C:\work")], 0, [0, 1, 2, 3]);
    let (bg_rows, _) = built_in_context_rows(&app, true, true);
    assert!(
        bg_rows
            .iter()
            .any(|row| row.id == CMD_REFRESH && row.hint.as_str() == "F5")
    );
    assert!(
        bg_rows
            .iter()
            .any(|row| row.id == 4 && row.hint.as_str() == "Ctrl+V")
    );
    assert_eq!(
        built_in_folder_row(Language::Chinese).hint.as_str(),
        "Ctrl+Shift+N"
    );

    let (entry_rows, _) = built_in_context_rows(&app, true, false);
    for (id, expected) in [(2, "Ctrl+C"), (3, "Ctrl+X"), (5, "F2"), (6, "Del")] {
        assert!(
            entry_rows
                .iter()
                .any(|row| row.id == id && row.hint.as_str() == expected),
            "expected hint {expected} for command {id}"
        );
    }
}

#[test]
fn issue_203_toast_projection_and_exit_confirmation_verbs_work() {
    i_slint_backend_testing::init_no_event_loop();
    let app = AppState::new_for_test(vec![PathBuf::from(r"C:\work")], 0, [0, 1, 2, 3]);
    let window_id = app.active_window;
    let state = WindowSessions::new(Arc::new(Mutex::new(app)), window_id);
    let ui = AppWindow::new().unwrap();

    file_operation_coordinator::show_toast_notice(
        &state.shared,
        "已移入回收站（2 项）".to_owned(),
        ToastTone::Success,
        ToastAction::Undo,
        "撤销 (Ctrl+Z)".to_owned(),
        Duration::from_secs(6),
    );
    refresh_ui(&ui, &state);
    assert!(ui.get_toast_visible());
    assert_eq!(ui.get_toast_message().as_str(), "已移入回收站（2 项）");
    assert_eq!(ui.get_toast_action_label().as_str(), "撤销 (Ctrl+Z)");
    assert_eq!(ui.get_toast_tone(), ToastTone::Success as i32);
    assert_eq!(ui.get_operation_error().as_str(), "已移入回收站（2 项）");

    file_operation_coordinator::dismiss_toast_notice(&state.shared);
    refresh_ui(&ui, &state);
    assert!(!ui.get_toast_visible());
    assert_eq!(ui.get_toast_message().as_str(), "");

    let exit_ui = ConfirmationWindow::new().unwrap();
    exit_ui.set_kind(2);
    prepare_exit_confirmation(&state.shared, &exit_ui);
    assert_eq!(exit_ui.get_primary_text().as_str(), "取消任务并退出");
}

#[test]
fn issue_204_departing_anchor_and_silent_missing_anchor_work() {
    assert_eq!(
        departing_anchor_in_directory(Path::new(r"C:\work"), Some(Path::new(r"C:\work\sub"))),
        Some(PathBuf::from(r"C:\work\sub"))
    );
    assert_eq!(
        departing_anchor_in_directory(
            Path::new(r"C:\work"),
            Some(Path::new(r"c:\WORK\sub\deep\leaf"))
        ),
        Some(PathBuf::from(r"C:\work\sub"))
    );
    assert_eq!(
        departing_anchor_in_directory(Path::new(r"C:\work"), Some(Path::new(r"C:\work"))),
        None
    );
    assert_eq!(
        departing_anchor_in_directory(Path::new(r"C:\work"), Some(Path::new(r"D:\other\sub"))),
        None
    );

    let parent = PathBuf::from(r"C:\work");
    let child = parent.join("sub");
    let mut app = AppState::new_for_test(vec![child.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    let window_id = app.active_window;
    let request_id = app
        .tab_mut(tab_id)
        .unwrap()
        .begin_directory_navigation(parent.clone(), NavigationKind::Normal)
        .0;
    queue_navigation_focus(
        &mut app,
        tab_id,
        parent.clone(),
        request_id,
        PendingNavigationFocus::Anchor(child.clone()),
    );
    let state = Arc::new(Mutex::new(app));
    let (ack, _) = mpsc::channel();
    apply_event(
        &state,
        DirectoryEvent::Batch {
            tab_id,
            request_id,
            entries: vec![
                FileEntry {
                    id: EntryId(1),
                    display_name: "alpha".to_owned(),
                    original_name: "alpha".into(),
                    name_highlights: Vec::new(),
                    path: parent.join("alpha").into(),
                    kind: crate::domain::EntryKind::Directory,
                    open_target: None,
                    library_source_index: None,
                    icon_requires_path: false,
                    parent_display: String::new(),
                    size_bytes: None,
                    folder_size: FolderSizeState::Unknown,
                    modified: None,
                    created: None,
                    webdav: None,
                },
                FileEntry {
                    id: EntryId(2),
                    display_name: "sub".to_owned(),
                    original_name: "sub".into(),
                    name_highlights: Vec::new(),
                    path: child.clone().into(),
                    kind: crate::domain::EntryKind::Directory,
                    open_target: None,
                    library_source_index: None,
                    icon_requires_path: false,
                    parent_display: String::new(),
                    size_bytes: None,
                    folder_size: FolderSizeState::Unknown,
                    modified: None,
                    created: None,
                    webdav: None,
                },
            ],
            acknowledgement: ack,
        },
    );
    apply_event(
        &state,
        DirectoryEvent::Finished {
            tab_id,
            request_id,
            path: parent.clone(),
            skipped: 0,
            source_failures: 0,
            library: None,
        },
    );
    {
        let app = state.lock().unwrap();
        let tab = app.tab(tab_id).unwrap();
        assert_eq!(tab.focused, Some(EntryId(2)));
        assert_eq!(tab.selected.as_ref(), &[EntryId(2)]);
        assert!(tab.error.is_none());
        assert!(!app.focus_after_refresh.contains_key(&tab_id));
    }

    // Missing anchor target must stay silent (no reveal_target_missing error).
    let missing_request = {
        let mut app = state.lock().unwrap();
        let request_id = app
            .tab_mut(tab_id)
            .unwrap()
            .begin_directory_navigation(parent.clone(), NavigationKind::Back)
            .0;
        app.focus_after_refresh.insert(
            tab_id,
            PendingFocus {
                directory: parent.clone(),
                request_id: Some(request_id),
                paths: vec![parent.join("deleted-child")],
                action: PendingFocusAction::Anchor { window_id },
            },
        );
        request_id
    };
    apply_event(
        &state,
        DirectoryEvent::Finished {
            tab_id,
            request_id: missing_request,
            path: parent,
            skipped: 0,
            source_failures: 0,
            library: None,
        },
    );
    let app = state.lock().unwrap();
    assert!(app.tab(tab_id).unwrap().error.is_none());
}

#[test]
fn issue_204_view_mode_switch_keeps_focused_entry_visible() {
    i_slint_backend_testing::init_no_event_loop();
    let root = PathBuf::from(r"C:\issue-204-view");
    let mut app = AppState::new_for_test(vec![root.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    let window_id = app.active_window;
    {
        let tab = app.tab_mut(tab_id).unwrap();
        tab.load_state = LoadState::Complete;
        tab.replace_entries(
            (1..=120)
                .map(|index| {
                    let name = format!("item-{index:03}.txt");
                    FileEntry {
                        id: EntryId(index),
                        display_name: name.clone(),
                        original_name: name.clone().into(),
                        name_highlights: Vec::new(),
                        path: root.join(name).into(),
                        kind: crate::domain::EntryKind::File,
                        open_target: None,
                        library_source_index: None,
                        icon_requires_path: false,
                        parent_display: String::new(),
                        size_bytes: Some(12),
                        folder_size: FolderSizeState::NotIndexed,
                        modified: None,
                        created: None,
                        webdav: None,
                    }
                })
                .collect(),
        );
        tab.focused = Some(EntryId(95));
        tab.selected = vec![EntryId(95)].into();
    }
    let state = WindowSessions::new(Arc::new(Mutex::new(app)), window_id);
    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    refresh_ui(&ui, &state);
    ui.set_file_viewport_y(0.0);

    let anchor = capture_view_mode_anchor(&ui, &state);
    set_view_mode(&state, ViewMode::LargeIcons);
    refresh_view_windows(&state, Some(&ui));
    restore_view_mode_focus(&ui, &state, anchor);
    let top = projected_entry_top(&ui, 95).expect("focused entry exists in LargeIcons");
    let row_top = top + ui.get_file_viewport_y();
    let row_height = file_layout_geometry(ViewMode::LargeIcons).row_height;
    assert!(
        row_top >= -1.0 && row_top + row_height <= ui.get_file_viewport_height() + 1.0,
        "focused item drifted out of viewport in LargeIcons: row_top={row_top}"
    );

    let anchor_back = capture_view_mode_anchor(&ui, &state);
    set_view_mode(&state, ViewMode::Details);
    refresh_view_windows(&state, Some(&ui));
    restore_view_mode_focus(&ui, &state, anchor_back);
    let details_top = projected_entry_top(&ui, 95).expect("focused entry exists in Details");
    let details_row_top = details_top + ui.get_file_viewport_y();
    let details_height = file_layout_geometry(ViewMode::Details).row_height;
    assert!(
        details_row_top >= -1.0
            && details_row_top + details_height <= ui.get_file_viewport_height() + 1.0,
        "focused item drifted out of viewport in Details: row_top={details_row_top}"
    );
}

#[test]
fn issue_204_optimistic_rename_displays_immediately_and_rolls_back_on_failure() {
    i_slint_backend_testing::init_no_event_loop();
    let root = PathBuf::from(r"C:\issue-204-rename");
    let mut app = AppState::new_for_test(vec![root.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    let window_id = app.active_window;
    {
        let tab = app.tab_mut(tab_id).unwrap();
        tab.load_state = LoadState::Complete;
        tab.replace_entries(vec![FileEntry {
            id: EntryId(1),
            display_name: "old.txt".to_owned(),
            original_name: "old.txt".into(),
            name_highlights: Vec::new(),
            path: root.join("old.txt").into(),
            kind: crate::domain::EntryKind::File,
            open_target: None,
            library_source_index: None,
            icon_requires_path: false,
            parent_display: String::new(),
            size_bytes: Some(8),
            folder_size: FolderSizeState::NotIndexed,
            modified: None,
            created: None,
            webdav: None,
        }]);
        tab.focused = Some(EntryId(1));
        tab.selected = vec![EntryId(1)].into();
    }
    let state = WindowSessions::new(Arc::new(Mutex::new(app)), window_id);
    let ui = AppWindow::new().unwrap();
    let (op_tx, _op_rx) = mpsc::channel();
    let (dir_tx, _dir_rx) = mpsc::channel();
    rename_submission::wire(&ui, &state, &op_tx, &dir_tx);
    refresh_ui(&ui, &state);
    ui.invoke_begin_rename();
    ui.invoke_commit_rename("new.txt".into());

    let op_id = {
        let app = state.lock().unwrap();
        let entry = app.tab(tab_id).unwrap().visible_entry(EntryId(1)).unwrap();
        assert_eq!(entry.display_name, "new.txt");
        assert_eq!(entry.original_name, std::ffi::OsStr::new("old.txt"));
        assert_eq!(entry.path(), root.join("old.txt"));
        *app.submitted_renames.keys().next().unwrap()
    };

    let (submission, error) =
        rename_submission::finish_with_error(&state.shared, op_id, Some("denied".to_owned()))
            .unwrap();
    rename_submission::present_completion(&ui, &state.shared, submission, error);
    let app = state.lock().unwrap();
    let entry = app.tab(tab_id).unwrap().visible_entry(EntryId(1)).unwrap();
    assert_eq!(entry.display_name, "old.txt");
    assert!(ui.get_rename_editing());
    assert_eq!(ui.get_rename_input().as_str(), "new.txt");
}

#[test]
fn issue_204_optimistic_create_folder_and_failure_rollback_work() {
    let root = PathBuf::from(r"C:\issue-204-create");
    let mut app = AppState::new_for_test(vec![root.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    let window_id = app.active_window;
    {
        let tab = app.tab_mut(tab_id).unwrap();
        tab.load_state = LoadState::Complete;
        tab.replace_entries(vec![FileEntry {
            id: EntryId(1),
            display_name: "新建文件夹".to_owned(),
            original_name: "新建文件夹".into(),
            name_highlights: Vec::new(),
            path: root.join("新建文件夹").into(),
            kind: crate::domain::EntryKind::Directory,
            open_target: None,
            library_source_index: None,
            icon_requires_path: false,
            parent_display: String::new(),
            size_bytes: None,
            folder_size: FolderSizeState::Unknown,
            modified: None,
            created: None,
            webdav: None,
        }]);
    }
    let state = WindowSessions::new(Arc::new(Mutex::new(app)), window_id);
    let (op_tx, op_rx) = mpsc::channel();
    let inserted = create_default_folder(&state, &op_tx).expect("optimistic folder inserted");
    let request = op_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(
        request.items[0].destination,
        Some(root.join("新建文件夹 (2)"))
    );
    {
        let app = state.lock().unwrap();
        let tab = app.tab(tab_id).unwrap();
        let created = tab
            .visible_entry(inserted.2)
            .expect("optimistic row exists");
        assert_eq!(created.display_name, "新建文件夹 (2)");
        assert!(app.pending_rename_ui.contains_key(&window_id));
        assert!(app.optimistic_creates.contains_key(&request.id));
    }

    let completion = finish_file_operation(
        &state.shared,
        FileOperationEvent::Finished {
            id: request.id,
            result: crate::domain::file_operations::OperationResult {
                succeeded: vec![],
                skipped: vec![],
                failed: vec![(root.join("新建文件夹 (2)"), "disk full".to_owned())],
                affected_directories: vec![],
            },
            item_states: vec![(0, ItemState::Failed, Some("disk full".to_owned()))],
            completed_targets: vec![],
            undo_items: None,
            failed_undo_items: vec![],
        },
    )
    .unwrap();
    assert!(completion.optimistic_refresh_tabs.contains(&tab_id));
    let app = state.lock().unwrap();
    assert!(app.tab(tab_id).unwrap().visible_entry(inserted.2).is_none());
}

#[test]
fn issue_204_optimistic_recycle_and_same_volume_move_rollback_work() {
    assert!(paths_share_volume(
        Path::new(r"C:\a\file.txt"),
        Path::new(r"c:\b\file.txt")
    ));
    assert!(!paths_share_volume(
        Path::new(r"C:\a\file.txt"),
        Path::new(r"D:\b\file.txt")
    ));
    assert!(paths_share_volume(
        Path::new(r"\\nas\share\a\file.txt"),
        Path::new(r"\\NAS\SHARE\b\file.txt")
    ));
    assert!(!paths_share_volume(
        Path::new(r"\\nas\share1\a.txt"),
        Path::new(r"\\nas\share2\a.txt")
    ));

    let root = PathBuf::from(r"C:\issue-204-ops");
    let mut app = AppState::new_for_test(vec![root.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    {
        let tab = app.tab_mut(tab_id).unwrap();
        tab.load_state = LoadState::Complete;
        tab.replace_entries(vec![
            FileEntry {
                id: EntryId(1),
                display_name: "a.txt".to_owned(),
                original_name: "a.txt".into(),
                name_highlights: Vec::new(),
                path: root.join("a.txt").into(),
                kind: crate::domain::EntryKind::File,
                open_target: None,
                library_source_index: None,
                icon_requires_path: false,
                parent_display: String::new(),
                size_bytes: Some(1),
                folder_size: FolderSizeState::NotIndexed,
                modified: None,
                created: None,
                webdav: None,
            },
            FileEntry {
                id: EntryId(2),
                display_name: "b.txt".to_owned(),
                original_name: "b.txt".into(),
                name_highlights: Vec::new(),
                path: root.join("b.txt").into(),
                kind: crate::domain::EntryKind::File,
                open_target: None,
                library_source_index: None,
                icon_requires_path: false,
                parent_display: String::new(),
                size_bytes: Some(2),
                folder_size: FolderSizeState::NotIndexed,
                modified: None,
                created: None,
                webdav: None,
            },
        ]);
        tab.focused = Some(EntryId(1));
        tab.selected = vec![EntryId(1)].into();
    }
    let shared = Arc::new(Mutex::new(app));
    let (op_tx, op_rx) = mpsc::channel();

    // Cross-volume move must NOT optimistically remove entries.
    let cross_id = enqueue_operation(
        &shared,
        &op_tx,
        tab_id,
        FileOperationKind::Move,
        vec![OperationItem::pending(
            Some(root.join("a.txt")),
            Some(PathBuf::from(r"D:\dest\a.txt")),
        )],
        None,
    )
    .unwrap();
    let _ = op_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(shared.lock().unwrap().tab(tab_id).unwrap().entries.len(), 2);
    let _ = finish_file_operation(
        &shared,
        FileOperationEvent::Finished {
            id: cross_id,
            result: crate::domain::file_operations::OperationResult {
                succeeded: vec![],
                skipped: vec![],
                failed: vec![],
                affected_directories: vec![],
            },
            item_states: vec![(0, ItemState::Cancelled, None)],
            completed_targets: vec![],
            undo_items: None,
            failed_undo_items: vec![],
        },
    );

    // RecycleDelete must optimistically remove a.txt and advance focus to b.txt; failure restores a.txt.
    let recycle_id = enqueue_operation(
        &shared,
        &op_tx,
        tab_id,
        FileOperationKind::RecycleDelete,
        vec![OperationItem::pending(Some(root.join("a.txt")), None)],
        None,
    )
    .unwrap();
    let _ = op_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    {
        let app = shared.lock().unwrap();
        let tab = app.tab(tab_id).unwrap();
        assert_eq!(tab.entries.len(), 1);
        assert_eq!(tab.entries[0].display_name, "b.txt");
        assert_eq!(tab.focused, Some(EntryId(2)));
    }
    let completion = finish_file_operation(
        &shared,
        FileOperationEvent::Finished {
            id: recycle_id,
            result: crate::domain::file_operations::OperationResult {
                succeeded: vec![],
                skipped: vec![],
                failed: vec![(root.join("a.txt"), "locked".to_owned())],
                affected_directories: vec![],
            },
            item_states: vec![(0, ItemState::Failed, Some("locked".to_owned()))],
            completed_targets: vec![],
            undo_items: None,
            failed_undo_items: vec![],
        },
    )
    .unwrap();
    assert!(completion.optimistic_refresh_tabs.contains(&tab_id));
    let app = shared.lock().unwrap();
    let tab = app.tab(tab_id).unwrap();
    assert_eq!(tab.entries.len(), 2);
    assert!(
        tab.entries
            .iter()
            .any(|entry| entry.display_name == "a.txt")
    );
}

#[test]
fn issue_204_optimistic_quick_access_pin_unpin_and_rollback_work() {
    let mut app = AppState::new_for_test(vec![PathBuf::from(r"C:\work")], 0, [0, 1, 2, 3]);
    app.sidebar = vec![
        KnownLocation {
            label: "Docs".to_owned(),
            path: PathBuf::from(r"C:\Users\me\Documents"),
            kind: KnownLocationKind::Pinned,
            drive_root: None,
        },
        KnownLocation {
            label: "C:".to_owned(),
            path: PathBuf::from(r"C:\"),
            kind: KnownLocationKind::Drive,
            drive_root: Some(PathBuf::from(r"C:\")),
        },
    ];
    let target = PathBuf::from(r"C:\Projects");
    app.quick_access_pending.insert(target.clone());
    let (generation, previous) = apply_optimistic_quick_access(&mut app, &target, true);
    assert_eq!(app.sidebar.len(), 3);
    assert_eq!(app.sidebar[1].path, target);
    assert_eq!(app.sidebar[1].kind, KnownLocationKind::Pinned);

    // Backend failure rolls back cleanly without losing existing pinned items or drives.
    reconcile_quick_access_change(
        &mut app,
        generation,
        &target,
        previous,
        Err("shell error".to_owned()),
        None,
    );
    assert!(!app.quick_access_pending.contains(&target));
    assert_eq!(app.sidebar.len(), 2);
    assert!(!app.sidebar.iter().any(|loc| loc.path == target));
    assert_eq!(app.operation_errors.len(), 1);
}

#[test]
fn issue_205_command_palette_builds_filters_and_covers_categories() {
    let root = PathBuf::from(r"C:\issue-205-palette");
    let mut app = AppState::new_for_test(vec![root.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    {
        let tab = app.tab_mut(tab_id).unwrap();
        tab.load_state = LoadState::Complete;
        tab.replace_entries(vec![file_entry(1, "report.pdf", Some(42), false)]);
        tab.selected = vec![EntryId(1)].into();
        tab.focused = Some(EntryId(1));
    }

    let rows = command_palette_rows(&app, true);
    for expected_id in [
        1,
        2,
        3,
        4,
        5,
        6,
        CMD_REFRESH,
        CMD_VIEW_BASE + i32::from(ViewMode::Details.storage_code()),
        CMD_SORT_BASE + i32::from(SortField::Name.storage_code()),
        CMD_GROUP_BASE + i32::from(GroupField::Kind.storage_code()),
        CMD_PALETTE_NEW_TAB,
        CMD_PALETTE_OPEN_SETTINGS,
        CMD_PALETTE_TOGGLE_HIDDEN,
    ] {
        assert!(
            rows.iter().any(|row| row.id == expected_id && row.enabled),
            "expected enabled command {expected_id} in command palette"
        );
    }

    // Pinyin, English, and Chinese fuzzy filtering all hit expected commands.
    let settings_hits = filtered_context_rows(&rows, "shezhi");
    assert!(
        settings_hits
            .iter()
            .any(|row| row.id == CMD_PALETTE_OPEN_SETTINGS)
    );
    let details_hits = filtered_context_rows(&rows, "details");
    assert!(
        details_hits
            .iter()
            .any(|row| row.id == CMD_VIEW_BASE + i32::from(ViewMode::Details.storage_code()))
    );
    let group_hits = filtered_context_rows(&rows, "分组");
    assert!(
        group_hits
            .iter()
            .any(|row| row.id == CMD_GROUP_BASE + i32::from(GroupField::Kind.storage_code()))
    );

    // In search results mode with single selection, "Open file location" is pinned at index 0.
    {
        let tab = app.tab_mut(tab_id).unwrap();
        tab.begin_search(SearchScope::Directory(root.clone()), "report".to_owned());
        tab.replace_entries(vec![file_entry(1, "report.pdf", Some(42), false)]);
        tab.selected = vec![EntryId(1)].into();
        tab.focused = Some(EntryId(1));
    }
    let search_rows = command_palette_rows(&app, false);
    assert_eq!(search_rows[0].id, CMD_OPEN_FILE_LOCATION);
    assert!(search_rows[0].default);
    assert!(
        search_rows
            .iter()
            .any(|row| row.id == CMD_PALETTE_EXIT_SEARCH)
    );
}

#[test]
fn issue_205_context_badges_and_selection_action_bar_projection_work() {
    i_slint_backend_testing::init_no_event_loop();
    let local = PathBuf::from(r"C:\issue-205-ctx");
    let app = AppState::new_for_test(vec![local.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    let window_id = app.active_window;
    let state = WindowSessions::new(Arc::new(Mutex::new(app)), window_id);
    let ui = AppWindow::new().unwrap();

    // Local directory context
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_location_context_kind(), 1);
    assert_eq!(ui.get_location_context_label().as_str(), "本地");
    assert_eq!(ui.get_search_scope_badge_text().as_str(), "");
    assert_eq!(ui.get_selected_count(), 0);
    assert_eq!(ui.get_selected_count_label().as_str(), "");

    // Single selection projects short selection label
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        tab.load_state = LoadState::Complete;
        tab.replace_entries(vec![file_entry(1, "doc.txt", Some(10), false)]);
        tab.selected = vec![EntryId(1)].into();
        tab.focused = Some(EntryId(1));
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_selected_count(), 1);
    assert_eq!(ui.get_selected_count_label().as_str(), "已选 1 项");

    // SMB UNC context
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        let (req, _) =
            tab.begin_directory_navigation(PathBuf::from(r"\\nas\media"), NavigationKind::Normal);
        tab.finish_directory_navigation(
            req,
            NavigationLocation::Directory(PathBuf::from(r"\\nas\media")),
            DirectoryViewPreference::default(),
            None,
        );
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_location_context_kind(), 2);
    assert_eq!(ui.get_location_context_label().as_str(), "SMB");

    // WebDAV context
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        let place = crate::domain::WebDavPlace {
            connection_id: 7,
            revision: 1,
            root: "/".to_owned(),
            path: "/docs".to_owned(),
        };
        let (req, _) = tab.begin_navigation(
            NavigationLocation::WebDav(place.clone()),
            NavigationKind::Normal,
        );
        tab.finish_directory_navigation(
            req,
            NavigationLocation::WebDav(place),
            DirectoryViewPreference::default(),
            None,
        );
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_location_context_kind(), 3);
    assert_eq!(ui.get_location_context_label().as_str(), "WebDAV");

    // Library context
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        let lib = crate::domain::LibraryLocationId {
            identity: "lib-docs".into(),
            display_name: "文档".to_owned(),
        };
        let (req, _) = tab.begin_navigation(
            NavigationLocation::Library(lib.clone()),
            NavigationKind::Normal,
        );
        tab.finish_directory_navigation(
            req,
            NavigationLocation::Library(lib),
            DirectoryViewPreference::default(),
            None,
        );
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_location_context_kind(), 4);
    assert_eq!(ui.get_location_context_label().as_str(), "库");

    // Search results context + scope badge + exit search clears badge
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        tab.begin_search(SearchScope::Directory(local.clone()), "doc".to_owned());
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_location_context_kind(), 5);
    assert_eq!(ui.get_location_context_label().as_str(), "搜索");
    assert_eq!(
        ui.get_search_scope_badge_text().as_str(),
        "范围：issue-205-ctx · 含子目录"
    );

    {
        let mut app = state.lock().unwrap();
        app.tab_mut(tab_id).unwrap().cancel_address_edit();
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_search_scope_badge_text().as_str(), "");
    assert_eq!(ui.get_location_context_kind(), 4);

    // Selection action bar setting defaults to enabled, projects to UI, and persists across session_store.
    assert!(ui.get_selection_action_bar_enabled());
    state.lock().unwrap().selection_action_bar_enabled = false;
    refresh_regions(&ui, &state, RefreshRegions::SETTINGS);
    assert!(!ui.get_selection_action_bar_enabled());

    let dir = std::env::temp_dir().join(format!(
        "asterfiles-issue-205-session-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let session_file = dir.join("session.bin");
    let session = session_store::SessionState::new(
        session_store::WindowPlacement {
            x: 100,
            y: 100,
            width: 1180,
            height: 760,
        },
        0,
        vec![NavigationLocation::Home],
    )
    .unwrap()
    .with_selection_action_bar(false);
    session_store::save(&session_file, &session).unwrap();
    let loaded = session_store::load(&session_file).unwrap();
    assert!(!loaded.selection_action_bar_enabled);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn issue_206_empty_states_search_scope_and_cancel_loading_project_correctly() {
    i_slint_backend_testing::init_no_event_loop();
    let local = PathBuf::from(r"C:\issue-206-empty");
    let mut app = AppState::new_for_test(vec![local.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    let window_id = app.active_window;
    app.tab_mut(tab_id).unwrap().load_state = LoadState::Complete;

    let state = WindowSessions::new(Arc::new(Mutex::new(app)), window_id);
    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    refresh_ui(&ui, &state);

    // Local writable empty folder without clipboard
    assert!(ui.get_can_write_directory());
    assert!(!ui.get_can_paste_directory());
    assert!(!ui.get_search_can_switch_global());

    // Clipboard present enables empty-folder paste button
    state.lock().unwrap().clipboard_has_files = true;
    refresh_ui(&ui, &state);
    assert!(ui.get_can_paste_directory());

    // Directory search allows switching to global search; global search hides that button
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        tab.search_depth = SearchDepth::CurrentFolder;
        tab.begin_search(SearchScope::Directory(local.clone()), "missing".to_owned());
    }
    refresh_ui(&ui, &state);
    assert!(!ui.get_can_write_directory());
    assert!(!ui.get_can_paste_directory());
    assert!(ui.get_search_can_switch_global());
    assert!(!ui.get_search_recursive());

    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        tab.search_depth = SearchDepth::Recursive;
        tab.begin_search(SearchScope::Global, "missing".to_owned());
    }
    refresh_ui(&ui, &state);
    assert!(!ui.get_search_can_switch_global());
    assert!(ui.get_search_recursive());
}

#[test]
fn issue_207_in_page_filter_and_address_intent_project_cleanly() {
    i_slint_backend_testing::init_no_event_loop();
    let root = PathBuf::from(r"C:\issue-207-filter");
    let mut app = AppState::new_for_test(vec![root.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;
    let window_id = app.active_window;
    {
        let tab = app.tab_mut(tab_id).unwrap();
        tab.load_state = LoadState::Complete;
        tab.replace_entries(
            ["Alpha.txt", "BetaReport.pdf", "Gamma.png"]
                .into_iter()
                .enumerate()
                .map(|(idx, name)| FileEntry {
                    id: EntryId((idx + 1) as u32),
                    display_name: name.to_owned(),
                    original_name: name.into(),
                    name_highlights: Vec::new(),
                    path: root.join(name).into(),
                    kind: crate::domain::EntryKind::File,
                    open_target: None,
                    library_source_index: None,
                    icon_requires_path: false,
                    parent_display: String::new(),
                    size_bytes: Some(12),
                    folder_size: FolderSizeState::NotIndexed,
                    modified: None,
                    created: None,
                    webdav: None,
                })
                .collect(),
        );
        // Empty filter keeps zero-allocation Arc sharing
        let snapshot = tab.filtered_entries_snapshot();
        assert!(Arc::ptr_eq(&tab.entries, &snapshot));
    }
    let state = WindowSessions::new(Arc::new(Mutex::new(app)), window_id);
    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    refresh_ui(&ui, &state);
    assert!(!ui.get_in_page_filter_active());
    assert_eq!(ui.get_files().row_count(), 3);

    // Filter to matching subset
    state
        .lock()
        .unwrap()
        .tab_mut(tab_id)
        .unwrap()
        .set_in_page_filter("beta".to_owned());
    refresh_ui(&ui, &state);
    assert!(ui.get_in_page_filter_active());
    assert_eq!(ui.get_in_page_filter_count().as_str(), "1 / 3");
    assert_eq!(ui.get_files().row_count(), 1);
    assert_eq!(ui.get_page_state(), 4);

    // Zero matches transitions page_state to 3 while keeping filter bar active
    state
        .lock()
        .unwrap()
        .tab_mut(tab_id)
        .unwrap()
        .set_in_page_filter("no-such-file".to_owned());
    refresh_ui(&ui, &state);
    assert!(ui.get_in_page_filter_active());
    assert_eq!(ui.get_in_page_filter_count().as_str(), "0 / 3");
    assert_eq!(ui.get_page_state(), 3);

    // Clear restores all entries
    state
        .lock()
        .unwrap()
        .tab_mut(tab_id)
        .unwrap()
        .clear_in_page_filter();
    refresh_ui(&ui, &state);
    assert!(!ui.get_in_page_filter_active());
    assert_eq!(ui.get_files().row_count(), 3);

    // Navigation clears active filter automatically
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        tab.set_in_page_filter("alpha".to_owned());
        tab.begin_navigation(
            NavigationLocation::Directory(root.join("sub")),
            NavigationKind::Normal,
        );
        assert!(!tab.in_page_filter_open);
        assert!(tab.in_page_filter.is_empty());
    }

    // Address intent pill projects NavigatePath / SearchDirectory / SearchGlobal
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        tab.begin_smart_address_edit();
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_address_intent_kind(), 1);
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        tab.update_address_input(format!(r"{}\sub report", root.display()));
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_address_intent_kind(), 2);
    {
        let mut app = state.lock().unwrap();
        let tab = app.tab_mut(tab_id).unwrap();
        tab.update_address_input("global-keyword".to_owned());
    }
    refresh_ui(&ui, &state);
    assert_eq!(ui.get_address_intent_kind(), 3);
}

#[test]
fn issue_208_operation_origin_drop_intent_and_dynamic_undo_redo_palette_work() {
    let root = PathBuf::from(r"C:\issue-208-origin");
    let mut app = AppState::new_for_test(vec![root.clone()], 0, [0, 1, 2, 3]);
    let tab_id = app.active_window_state().active_tab;

    // Single-window task shows tab title; multi-window adds window number
    let op_id = app.operations.submit(
        OperationResource::Local,
        FileOperationKind::Copy,
        Some(tab_id),
        vec![OperationItem::pending(
            Some(root.join("a.txt")),
            Some(root.join("b.txt")),
        )],
    );
    let _ = app.operations.mark_running(op_id);
    let rows = operation_rows(&app);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].origin.as_str(), "issue-208-origin");

    // Multi-window origin includes window index
    let second_window = WindowId(2);
    let second_tab = TabId(99);
    let win2 = WindowState {
        tabs: HashMap::from([(
            second_tab,
            TabSession::new_at(
                second_tab,
                NavigationLocation::Directory(PathBuf::from(r"D:\Logs")),
            ),
        )]),
        tab_order: vec![second_tab],
        active_tab: second_tab,
        closed_tabs: VecDeque::new(),
        placement: session_store::WindowPlacement {
            x: 100,
            y: 100,
            width: 1180,
            height: 760,
        },
    };
    app.windows.insert(second_window, win2);
    let rows = operation_rows(&app);
    assert_eq!(rows[0].origin.as_str(), "窗口 1 · issue-208-origin");

    // Dynamic undo/redo + clipboard path jump appear in command palette
    let rename_undo = UndoEntry {
        source_kind: UndoSourceKind::Rename,
        items: vec![UndoItem::MoveBack {
            current: root.join("after.txt"),
            original: root.join("before.txt"),
            manifest: Vec::new(),
            manifest_complete: true,
        }],
    };
    app.undo_history.push(rename_undo);
    app.clipboard_path_target = Some(root.clone());
    app.language = Language::Chinese;
    let palette = command_palette_rows(&app, true);
    let undo_row = palette
        .iter()
        .find(|row| row.id == CMD_PALETTE_UNDO)
        .unwrap();
    assert!(undo_row.enabled);
    assert_eq!(undo_row.label.as_str(), "撤销重命名");
    let jump_row = palette
        .iter()
        .find(|row| row.id == CMD_PALETTE_OPEN_CLIPBOARD_PATH)
        .unwrap();
    assert!(jump_row.enabled);

    // Drag hover intent formats move/copy/link cleanly
    let drag = platform::windows::drag_drop::DragDropState {
        lifecycle: platform::windows::drag_drop::DragDropLifecycle::Dragging,
        negotiated_effect: "copy",
        target: Some(r"C:\work\Photos".to_owned()),
        ..Default::default()
    };
    let (kind, label) = format_drag_hover_intent(Language::Chinese, &drag);
    assert_eq!(kind, 2);
    assert_eq!(label, "复制至 Photos");
}
