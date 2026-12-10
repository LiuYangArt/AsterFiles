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
