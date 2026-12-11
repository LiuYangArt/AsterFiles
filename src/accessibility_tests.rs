use crate::app::{AppWindow, FileRow, GridRow, PopupCommandRow, QuickMenuWindow, TabRow};
use i_slint_backend_testing::{ElementHandle, ElementRoot};
use slint::{ComponentHandle, ModelRc, VecModel};

fn by_id(root: &impl ElementRoot, id: &str) -> ElementHandle {
    let identity = id.to_owned();
    root.root_element()
        .query_descendants()
        .match_predicate(move |element| {
            element.accessible_id().as_deref() == Some(identity.as_str())
        })
        .find_first()
        .unwrap_or_else(|| panic!("semantic identity {id} exists in the in-memory component"))
}

#[test]
fn issue_111_toolbar_tabs_and_files_expose_stable_semantics() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    ui.set_accessibility_window_id("window/7".into());
    ui.set_accessibility_context("window/7/tab/11/request/3".into());
    ui.set_can_refresh(false);
    let refresh = by_id(&ui, "navigation-refresh");
    assert_eq!(refresh.accessible_enabled(), Some(false));
    ui.set_can_refresh(true);
    assert_eq!(refresh.accessible_enabled(), Some(true));
    ui.set_tabs(ModelRc::new(VecModel::from(vec![TabRow {
        id: 11,
        title: "中文目录".into(),
        active: true,
        ..Default::default()
    }])));
    let tab = by_id(&ui, "window/7/tab/11");
    assert_eq!(tab.accessible_item_selected(), Some(true));
    assert_eq!(tab.accessible_label().as_deref(), Some("中文目录"));
    let entry = FileRow {
        id: 4,
        loaded: true,
        selected: true,
        name: "同名文件.txt".into(),
        ..Default::default()
    };
    ui.set_page_state(2);
    ui.set_files(ModelRc::new(VecModel::from(vec![entry.clone()])));
    let id = "window/7/tab/11/request/3/entry/4";
    let list_entry = by_id(&ui, id);
    assert_eq!(list_entry.accessible_item_selected(), Some(true));
    assert_eq!(
        list_entry.accessible_label().as_deref(),
        Some("同名文件.txt")
    );
    ui.set_view_mode(2);
    ui.set_grid_rows(ModelRc::new(VecModel::from(vec![GridRow {
        entries: ModelRc::new(VecModel::from(vec![entry])),
        ..Default::default()
    }])));
    let grid_entry = by_id(&ui, id);
    assert_eq!(grid_entry.accessible_item_selected(), Some(true));
    assert_eq!(grid_entry.accessible_label(), list_entry.accessible_label());
}

#[test]
fn issue_111_menu_placeholders_are_not_actions() {
    i_slint_backend_testing::init_no_event_loop();
    let menu = QuickMenuWindow::new().unwrap();
    menu.set_content_height(80.0);
    menu.set_rows(ModelRc::new(VecModel::from(vec![
        PopupCommandRow {
            stable_id: "app-command/rename".into(),
            label: "重命名".into(),
            enabled: false,
            ..Default::default()
        },
        PopupCommandRow {
            stable_id: "app-command/view".into(),
            label: "视图".into(),
            enabled: true,
            checkable: true,
            checked: true,
            submenu: true,
            expanded: true,
            ..Default::default()
        },
        PopupCommandRow {
            stable_id: "separator".into(),
            separator: true,
            ..Default::default()
        },
        PopupCommandRow {
            stable_id: "placeholder".into(),
            loading: true,
            placeholder: true,
            ..Default::default()
        },
    ])));
    let action = by_id(&menu, "app-command/rename");
    assert_eq!(action.accessible_enabled(), Some(false));
    let view = by_id(&menu, "app-command/view");
    assert_eq!(view.accessible_checkable(), Some(true));
    assert_eq!(view.accessible_checked(), Some(true));
    assert_eq!(view.accessible_expandable(), Some(true));
    assert_eq!(view.accessible_expanded(), Some(true));
    for id in ["separator", "placeholder"] {
        assert!(
            menu.root_element()
                .query_descendants()
                .match_predicate(move |element| element.accessible_id().as_deref() == Some(id))
                .find_all()
                .is_empty()
        );
    }
}

#[test]
fn issue_146_every_layout_has_exactly_one_rename_editor() {
    use crate::app::{ColumnRow, PositionedGridRow};

    i_slint_backend_testing::init_no_event_loop();
    for mode in 0..8 {
        for grouped in [false, true] {
            let ui = AppWindow::new().unwrap();
            ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
            ui.set_page_state(2);
            ui.set_accessibility_context("rename-test".into());
            ui.set_view_mode(mode);
            ui.set_grouped_grid_enabled(grouped);
            ui.set_layout_row_height(160.0);
            ui.set_layout_card_width(200.0);
            ui.set_layout_icon_size(64.0);
            ui.set_columns(ModelRc::new(VecModel::from(vec![ColumnRow {
                kind: 0,
                visible: true,
                ..Default::default()
            }])));
            let entry = FileRow {
                id: 4,
                loaded: true,
                selected: true,
                name: "报告.txt".into(),
                ..Default::default()
            };
            ui.set_files(ModelRc::new(VecModel::from(vec![entry.clone()])));
            let row = GridRow {
                entries: ModelRc::new(VecModel::from(vec![entry])),
                ..Default::default()
            };
            ui.set_grid_rows(ModelRc::new(VecModel::from(vec![row.clone()])));
            ui.set_grouped_grid_visible_rows(ModelRc::new(VecModel::from(vec![
                PositionedGridRow {
                    row,
                    offset: 0.0,
                    extent: 160.0,
                },
            ])));
            ui.set_rename_entry_id(4);
            ui.set_rename_input("报告.txt".into());
            ui.set_rename_selection_end(6);
            ui.set_rename_editing(true);
            let editors = ui
                .root_element()
                .query_descendants()
                .match_predicate(|element| {
                    element.accessible_id().as_deref() == Some("rename-test/entry/4/rename")
                })
                .find_all();
            assert_eq!(editors.len(), 1, "mode {mode}, grouped {grouped}");
            assert_eq!(editors[0].accessible_label().as_deref(), Some("报告.txt"));
            assert_eq!(editors[0].accessible_enabled(), Some(true));
            ui.set_rename_submitting(true);
            assert_eq!(editors[0].accessible_enabled(), Some(false));
            ui.set_rename_editing(false);
            assert!(
                ui.root_element()
                    .query_descendants()
                    .match_predicate(|element| {
                        element.accessible_id().as_deref() == Some("rename-test/entry/4/rename")
                    })
                    .find_all()
                    .is_empty()
            );
        }
    }
}

fn issue_154_grid_editor(grouped: bool, name: &str) -> AppWindow {
    use crate::app::PositionedGridRow;
    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    ui.set_page_state(2);
    ui.set_accessibility_context("window/1/tab/1/request/1".into());
    ui.set_view_mode(2);
    ui.set_grouped_grid_enabled(grouped);
    ui.set_layout_row_height(140.0);
    ui.set_layout_card_width(150.0);
    ui.set_layout_icon_size(64.0);
    let entry = FileRow {
        id: 4,
        loaded: true,
        selected: true,
        name: name.into(),
        ..Default::default()
    };
    ui.set_files(ModelRc::new(VecModel::from(vec![entry.clone()])));
    let row = GridRow {
        entries: ModelRc::new(VecModel::from(vec![entry])),
        ..Default::default()
    };
    ui.set_grid_rows(ModelRc::new(VecModel::from(vec![row.clone()])));
    ui.set_grouped_grid_visible_rows(ModelRc::new(VecModel::from(vec![PositionedGridRow {
        row,
        offset: 0.0,
        extent: 140.0,
    }])));
    ui.set_rename_entry_id(4);
    ui.set_rename_input(name.into());
    ui.set_rename_selection_end(name.len() as i32);
    ui.set_rename_editing(true);
    ui
}

#[test]
fn issue_154_grid_editor_wraps_without_widening_and_keeps_full_name() {
    i_slint_backend_testing::init_no_event_loop();
    for grouped in [false, true] {
        let ui = issue_154_grid_editor(grouped, "short.png");
        let id = "window/1/tab/1/request/1/entry/4/rename";
        let editor = by_id(&ui, id);
        let short_size = editor.size();
        let long_name =
            "T_HoverTank_DecalText_very_long_filename_with_no_spaces_".repeat(4) + ".png";
        ui.set_rename_input(long_name.clone().into());
        let size = editor.size();
        assert!(
            size.height > short_size.height,
            "grouped {grouped}: {short_size:?} -> {size:?}"
        );
        assert_eq!(size.width, short_size.width);
        assert_eq!(
            editor.accessible_value().as_deref(),
            Some(long_name.as_str())
        );
        let position = editor.absolute_position();
        assert!(position.x >= 0.0 && position.x + size.width <= 1180.0);
        assert!(position.y >= ui.get_file_list_top());
        assert!(position.y + size.height <= 760.0 - 28.0);
        ui.set_rename_editing(false);
        assert!(
            ui.root_element()
                .query_descendants()
                .match_predicate(move |element| { element.accessible_id().as_deref() == Some(id) })
                .find_all()
                .is_empty()
        );
    }
}

#[test]
fn issue_154_grid_editor_rejects_stale_context_and_cancels_before_scroll() {
    use std::{cell::Cell, rc::Rc};
    i_slint_backend_testing::init_no_event_loop();
    for grouped in [false, true] {
        let ui = issue_154_grid_editor(grouped, "same-entry-id.png");
        let _editor = by_id(&ui, "window/1/tab/1/request/1/entry/4/rename");
        ui.set_accessibility_context("window/1/tab/2/request/9".into());
        assert!(
            ui.root_element()
                .query_descendants()
                .match_predicate(|element| {
                    element
                        .accessible_id()
                        .is_some_and(|id| id.ends_with("/rename"))
                })
                .find_all()
                .is_empty()
        );
        ui.set_rename_editing(false);
        assert!(
            ui.root_element()
                .query_descendants()
                .match_predicate(|element| {
                    element
                        .accessible_id()
                        .is_some_and(|id| id.ends_with("/rename"))
                })
                .find_all()
                .is_empty()
        );
        slint::platform::update_timers_and_animations();
        ui.set_rename_editing(true);
        let _editor = by_id(&ui, "window/1/tab/2/request/9/entry/4/rename");
        let cancelled = Rc::new(Cell::new(0));
        let count = cancelled.clone();
        let weak = ui.as_weak();
        ui.on_cancel_rename(move || {
            count.set(count.get() + 1);
            weak.unwrap().set_rename_editing(false);
        });
        ui.set_file_viewport_y(-80.0);
        slint::platform::update_timers_and_animations();
        assert_eq!(cancelled.get(), 1);
        assert!(!ui.get_rename_editing());
    }
}
#[test]
fn issue_154_rename_enter_commits_without_newline_and_escape_cancels() {
    use slint::platform::{Key, WindowEvent};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    i_slint_backend_testing::init_no_event_loop();
    for grouped in [false, true] {
        for key in [Key::Return, Key::Escape] {
            let name = "T_HoverTank_DecalText_long_filename_without_spaces.png";
            let ui = issue_154_grid_editor(grouped, name);

            let committed = Rc::new(RefCell::new(Vec::<String>::new()));
            let committed_result = committed.clone();
            ui.on_commit_rename(move |name| committed_result.borrow_mut().push(name.to_string()));
            let cancelled = Rc::new(Cell::new(0));
            let cancelled_result = cancelled.clone();
            ui.on_cancel_rename(move || cancelled_result.set(cancelled_result.get() + 1));
            let _editor = by_id(&ui, "window/1/tab/1/request/1/entry/4/rename");
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
            assert!(
                committed.borrow().is_empty(),
                "mounting the editor must not submit"
            );
            assert_eq!(cancelled.get(), 0);
            let text: slint::SharedString = key.into();
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
            assert_eq!(ui.get_rename_input().as_str(), name);
            if key == Key::Return {
                assert_eq!(committed.borrow().as_slice(), [name]);
                assert_eq!(cancelled.get(), 0);
            } else {
                assert!(committed.borrow().is_empty());
                assert_eq!(cancelled.get(), 1);
            }
        }
    }
}

#[test]
fn issue_154_single_line_cursor_scrolls_to_end_and_returns_home() {
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    for grouped in [false, true] {
        let name = "T_HoverTank_DecalText_very_long_filename_with_no_spaces.png";
        let ui = issue_154_grid_editor(grouped, name);
        ui.set_view_mode(3);
        let editor = by_id(&ui, "window/1/tab/1/request/1/entry/4/rename");
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
        let send_key = |key: Key| {
            let text: slint::SharedString = key.into();
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        send_key(Key::Home);
        let home = editor.absolute_position();
        let width = editor.size().width;
        send_key(Key::End);
        let end = editor.absolute_position();
        assert!(
            end.x < home.x,
            "long filename must scroll left to reveal its end: {home:?} -> {end:?}"
        );
        assert!(
            end.x + width <= home.x + 150.0,
            "text end must remain inside the edit frame"
        );
        send_key(Key::Home);
        assert_eq!(editor.absolute_position().x, home.x);
        assert_eq!(ui.get_rename_input().as_str(), name);
    }
}

#[test]
fn issue_132_conflict_apply_all_is_a_standard_checkbox() {
    use crate::app::ConfirmationWindow;
    use std::cell::Cell;
    use std::rc::Rc;

    i_slint_backend_testing::init_no_event_loop();
    let ui = ConfirmationWindow::new().unwrap();
    ui.set_kind(1);
    ui.set_apply_all_text("对这类冲突全部应用".into());
    ui.set_source_text(r"C:\示例\源文件.txt".into());
    ui.set_destination_text(r"D:\目标\源文件.txt".into());
    let actions = Rc::new(Cell::new(0));
    for register in [
        ConfirmationWindow::on_primary_action,
        ConfirmationWindow::on_secondary_action,
        ConfirmationWindow::on_tertiary_action,
        ConfirmationWindow::on_safe_cancel,
    ] {
        let actions = actions.clone();
        register(&ui, move || actions.set(actions.get() + 1));
    }

    let apply_all = by_id(&ui, "confirmation-apply-all");
    assert_eq!(apply_all.accessible_checkable(), Some(true));
    assert_eq!(apply_all.accessible_checked(), Some(false));
    let label = apply_all.accessible_label().unwrap_or_default();
    assert!(!label.contains('☐') && !label.contains('☑'), "{label}");
    apply_all.invoke_accessible_default_action();
    assert!(ui.get_apply_all());
    assert_eq!(apply_all.accessible_checked(), Some(true));
    apply_all.invoke_accessible_default_action();
    assert!(!ui.get_apply_all());
    assert_eq!(actions.get(), 0, "toggling must not resolve the conflict");
}

#[test]
fn issue_132_delete_and_exit_dialogs_keep_their_controls() {
    use crate::app::ConfirmationWindow;

    i_slint_backend_testing::init_no_event_loop();
    for kind in [0, 2] {
        let ui = ConfirmationWindow::new().unwrap();
        ui.set_kind(kind);
        by_id(&ui, "confirmation-primary");
        for id in [
            "confirmation-apply-all",
            "confirmation-source",
            "confirmation-destination",
            "confirmation-tertiary",
        ] {
            assert!(
                ui.root_element()
                    .query_descendants()
                    .match_predicate(move |element| element.accessible_id().as_deref() == Some(id))
                    .find_all()
                    .is_empty(),
                "kind {kind} must not show {id}"
            );
        }
    }
}

#[test]
fn issue_132_conflict_shows_full_paths_without_interaction() {
    use crate::app::ConfirmationWindow;

    i_slint_backend_testing::init_no_event_loop();
    let ui = ConfirmationWindow::new().unwrap();
    ui.set_kind(1);
    let long = r"\server\share\很长的目录\更深一层\非常非常长的文件名称.tar.gz";
    ui.set_source_text(long.into());
    let source = by_id(&ui, "confirmation-source");
    assert_eq!(source.accessible_label().as_deref(), Some(long));
    assert_ne!(source.accessible_expandable(), Some(true));
}

#[test]
fn issue_201_conflict_metadata_and_error_page_actions_are_accessible() {
    use crate::app::{AppWindow, ConfirmationWindow, SidebarRow, UiTexts};
    use crate::i18n::{Language, Texts};
    use slint::{ModelRc, VecModel};

    i_slint_backend_testing::init_no_event_loop();

    let conflict = ConfirmationWindow::new().unwrap();
    conflict.set_kind(1);
    conflict.set_source_text(r"C:\src\file.txt".into());
    conflict.set_destination_text(r"D:\dst\file.txt".into());
    conflict.set_source_meta_text("2.4 MB · 5 分钟前".into());
    conflict.set_destination_meta_text("1.8 MB · 2 天前".into());
    conflict.set_source_badge_text("较新 · 较大".into());
    assert_eq!(
        by_id(&conflict, "confirmation-source-meta")
            .accessible_label()
            .as_deref(),
        Some("2.4 MB · 5 分钟前")
    );
    assert_eq!(
        by_id(&conflict, "confirmation-destination-meta")
            .accessible_label()
            .as_deref(),
        Some("1.8 MB · 2 天前")
    );

    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    ui.set_window_width(1180.0);
    ui.global::<UiTexts>()
        .set_values(Texts::new(Language::English).ui_texts());
    ui.set_page_state(6);
    ui.set_show_error_retry(true);
    ui.set_show_error_back(true);
    assert_eq!(
        by_id(&ui, "error-page-retry").accessible_label().as_deref(),
        Some("Retry")
    );
    assert_eq!(
        by_id(&ui, "error-page-back").accessible_label().as_deref(),
        Some("Back")
    );

    ui.set_view_mode(4);
    assert_eq!(
        by_id(&ui, "status-view-mode-2").accessible_checked(),
        Some(true)
    );
    assert_eq!(
        by_id(&ui, "status-view-mode-0").accessible_checked(),
        Some(false)
    );

    ui.set_sidebar_items(ModelRc::new(VecModel::from(vec![
        SidebarRow {
            index: -1,
            stable_id: "".into(),
            label: "Home".into(),
            group_kind: 0,
            ..Default::default()
        },
        SidebarRow {
            index: 0,
            stable_id: "location:0".into(),
            label: "Local Disk (C:)".into(),
            group_kind: 1,
            is_drive: true,
            ..Default::default()
        },
    ])));
    ui.set_active_sidebar_id("location:0".into());
    assert_eq!(
        by_id(&ui, "sidebar/1/location:0").accessible_item_selected(),
        Some(true)
    );
    assert_eq!(
        by_id(&ui, "sidebar/0/").accessible_item_selected(),
        Some(false)
    );
}

#[test]
fn issue_202_standalone_dialogs_support_escape_and_default_safe_focus() {
    use crate::app::{
        ConfirmationWindow, NetworkLocationRenameWindow, NetworkLoginWindow, WebDavLocationWindow,
    };
    use slint::platform::{Key, WindowEvent};
    use std::cell::Cell;
    use std::rc::Rc;

    i_slint_backend_testing::init_no_event_loop();

    let send_escape = |window: &slint::Window| {
        let text: slint::SharedString = Key::Escape.into();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    };

    for kind in [0, 1, 2] {
        let dialog = ConfirmationWindow::new().unwrap();
        dialog.set_kind(kind);
        let cancelled = Rc::new(Cell::new(0));
        let flag = cancelled.clone();
        dialog.on_safe_cancel(move || flag.set(flag.get() + 1));
        dialog.invoke_focus_default();
        send_escape(dialog.window());
        assert_eq!(
            cancelled.get(),
            1,
            "ConfirmationWindow kind={kind} must cancel on Escape"
        );
    }

    let login = NetworkLoginWindow::new().unwrap();
    let cancelled = Rc::new(Cell::new(0));
    let flag = cancelled.clone();
    login.on_safe_cancel(move || flag.set(flag.get() + 1));
    send_escape(login.window());
    assert_eq!(cancelled.get(), 1);

    let webdav = WebDavLocationWindow::new().unwrap();
    let cancelled = Rc::new(Cell::new(0));
    let flag = cancelled.clone();
    webdav.on_safe_cancel(move || flag.set(flag.get() + 1));
    send_escape(webdav.window());
    assert_eq!(cancelled.get(), 1);

    let rename = NetworkLocationRenameWindow::new().unwrap();
    let cancelled = Rc::new(Cell::new(0));
    let flag = cancelled.clone();
    rename.on_safe_cancel(move || flag.set(flag.get() + 1));
    send_escape(rename.window());
    assert_eq!(cancelled.get(), 1);
}

#[test]
fn issue_203_toast_banner_action_and_dismiss_are_accessible() {
    use crate::app::{AppWindow, UiTexts};
    use crate::i18n::{Language, Texts};
    use std::cell::Cell;
    use std::rc::Rc;

    i_slint_backend_testing::init_no_event_loop();

    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    ui.set_window_width(1180.0);
    ui.global::<UiTexts>()
        .set_values(Texts::new(Language::English).ui_texts());
    ui.set_toast_visible(true);
    ui.set_toast_message("Moved 3 items to Recycle Bin".into());
    ui.set_toast_action_label("Undo (Ctrl+Z)".into());
    ui.set_toast_tone(1);

    let triggered = Rc::new(Cell::new(0));
    let triggered_flag = triggered.clone();
    ui.on_trigger_toast_action(move || triggered_flag.set(triggered_flag.get() + 1));

    let dismissed = Rc::new(Cell::new(0));
    let dismissed_flag = dismissed.clone();
    ui.on_dismiss_toast(move || dismissed_flag.set(dismissed_flag.get() + 1));

    assert_eq!(
        by_id(&ui, "toast-message").accessible_label().as_deref(),
        Some("Moved 3 items to Recycle Bin")
    );
    let action = by_id(&ui, "toast-action");
    assert_eq!(action.accessible_label().as_deref(), Some("Undo (Ctrl+Z)"));
    action.invoke_accessible_default_action();
    assert_eq!(triggered.get(), 1);

    let dismiss = by_id(&ui, "toast-dismiss");
    assert_eq!(
        dismiss.accessible_label().as_deref(),
        Some("Dismiss notification")
    );
    dismiss.invoke_accessible_default_action();
    assert_eq!(dismissed.get(), 1);
}

#[test]
fn issue_205_context_badge_search_exit_and_selection_action_bar_are_accessible() {
    use crate::app::{AppWindow, UiTexts};
    use crate::i18n::{Language, Texts};
    use std::cell::Cell;
    use std::rc::Rc;

    i_slint_backend_testing::init_no_event_loop();

    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    ui.set_window_width(1180.0);
    ui.global::<UiTexts>()
        .set_values(Texts::new(Language::English).ui_texts());
    ui.set_active_is_home(false);
    ui.set_active_is_settings(false);
    ui.set_location_context_kind(5);
    ui.set_location_context_label("Search".into());
    ui.set_search_results_mode(true);
    ui.set_search_scope_badge_text("Scope: work · Recursive".into());
    ui.set_selected_count(1);
    ui.set_selected_count_label("1 selected".into());

    let exited = Rc::new(Cell::new(0));
    let exited_flag = exited.clone();
    ui.on_exit_search(move || exited_flag.set(exited_flag.get() + 1));

    let opened_loc = Rc::new(Cell::new(0));
    let opened_loc_flag = opened_loc.clone();
    ui.on_open_selected_file_location(move || opened_loc_flag.set(opened_loc_flag.get() + 1));

    let renamed = Rc::new(Cell::new(0));
    let renamed_flag = renamed.clone();
    ui.on_begin_rename(move || renamed_flag.set(renamed_flag.get() + 1));

    let badge = by_id(&ui, "address-context-badge");
    assert_eq!(badge.accessible_label().as_deref(), Some("Search"));
    assert!(
        badge.size().width > 0.0 && badge.size().width < 200.0,
        "address context badge should wrap its text, got width {}",
        badge.size().width
    );
    by_id(&ui, "search-scope-exit").invoke_accessible_default_action();
    assert_eq!(exited.get(), 1);
    by_id(&ui, "action-bar-open-location").invoke_accessible_default_action();
    assert_eq!(opened_loc.get(), 1);
    by_id(&ui, "action-bar-rename").invoke_accessible_default_action();
    assert_eq!(renamed.get(), 1);
    assert_eq!(
        by_id(&ui, "action-bar-copy").accessible_label().as_deref(),
        Some("Copy")
    );
    assert_eq!(
        by_id(&ui, "action-bar-cut").accessible_label().as_deref(),
        Some("Cut")
    );
    assert_eq!(
        by_id(&ui, "action-bar-delete")
            .accessible_label()
            .as_deref(),
        Some("Delete")
    );
    assert_eq!(
        by_id(&ui, "action-bar-more").accessible_label().as_deref(),
        Some("More")
    );

    ui.set_selection_action_bar_enabled(false);
    assert!(
        ui.root_element()
            .query_descendants()
            .find_all()
            .into_iter()
            .all(|element| element.accessible_id().as_deref() != Some("action-bar-copy")),
        "selection action bar must hide when disabled in settings"
    );
}

#[test]
fn issue_206_empty_actions_address_hint_operation_details_sidebar_retry_and_settings_collapse_are_accessible()
 {
    use crate::app::{AppWindow, OperationRow, OperationWindow, UiTexts};
    use crate::i18n::{Language, Texts};
    use slint::{ModelRc, VecModel};
    use std::cell::Cell;
    use std::rc::Rc;

    i_slint_backend_testing::init_no_event_loop();

    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    ui.set_window_width(1180.0);
    ui.global::<UiTexts>()
        .set_values(Texts::new(Language::English).ui_texts());
    ui.set_active_is_home(false);
    ui.set_active_is_settings(false);
    ui.set_address_editing(false);
    ui.set_can_write_directory(true);
    ui.set_can_paste_directory(true);

    // 1. Address bar Ctrl+L hint pill wraps its content and never stretches full-width
    let hint = by_id(&ui, "address-search-hint");
    assert_eq!(hint.accessible_label().as_deref(), Some("Search"));
    assert!(
        hint.size().width > 0.0 && hint.size().width < 200.0,
        "address search hint pill should wrap its text, got width {}",
        hint.size().width
    );

    // 2. Empty folder actions
    ui.set_page_state(3);
    let created = Rc::new(Cell::new(0));
    let created_flag = created.clone();
    ui.on_create_default_folder(move || created_flag.set(created_flag.get() + 1));
    let pasted = Rc::new(Cell::new(0));
    let pasted_flag = pasted.clone();
    ui.on_paste_files(move || pasted_flag.set(pasted_flag.get() + 1));

    by_id(&ui, "empty-create-folder").invoke_accessible_default_action();
    by_id(&ui, "empty-paste").invoke_accessible_default_action();
    assert_eq!(created.get(), 1);
    assert_eq!(pasted.get(), 1);

    // 3. No search results actions
    ui.set_search_results_mode(true);
    ui.set_search_depth_enabled(true);
    ui.set_search_recursive(false);
    ui.set_search_can_switch_global(true);

    let expanded = Rc::new(Cell::new(0));
    let expanded_flag = expanded.clone();
    ui.on_expand_search_subfolders(move || expanded_flag.set(expanded_flag.get() + 1));
    let switched_global = Rc::new(Cell::new(0));
    let switched_global_flag = switched_global.clone();
    ui.on_switch_search_global(move || switched_global_flag.set(switched_global_flag.get() + 1));
    let cleared = Rc::new(Cell::new(0));
    let cleared_flag = cleared.clone();
    ui.on_exit_search(move || cleared_flag.set(cleared_flag.get() + 1));

    by_id(&ui, "empty-expand-subfolders").invoke_accessible_default_action();
    by_id(&ui, "empty-switch-global-search").invoke_accessible_default_action();
    by_id(&ui, "empty-clear-search").invoke_accessible_default_action();
    assert_eq!(expanded.get(), 1);
    assert_eq!(switched_global.get(), 1);
    assert_eq!(cleared.get(), 1);

    // 4. Loading timeout cancel button
    ui.set_page_state(1);
    ui.set_loading_hint_visible(true);
    ui.set_loading_cancel_visible(true);
    let cancelled = Rc::new(Cell::new(0));
    let cancelled_flag = cancelled.clone();
    ui.on_cancel_loading(move || cancelled_flag.set(cancelled_flag.get() + 1));

    by_id(&ui, "loading-cancel-button").invoke_accessible_default_action();
    assert_eq!(cancelled.get(), 1);

    // 5. Sidebar network discovery retry button
    ui.set_network_visible(true);
    ui.set_network_expanded(true);
    ui.set_network_discovery_loading(false);
    ui.set_network_discovery_error("Network discovery failed".into());
    let retried_net = Rc::new(Cell::new(0));
    let retried_net_flag = retried_net.clone();
    ui.on_refresh_network(move || retried_net_flag.set(retried_net_flag.get() + 1));

    let retry_btn = by_id(&ui, "sidebar-network-retry");
    assert!(
        retry_btn.size().width > 0.0 && retry_btn.size().width < 120.0,
        "sidebar network retry button should wrap its label, got width {}",
        retry_btn.size().width
    );
    retry_btn.invoke_accessible_default_action();
    assert_eq!(retried_net.get(), 1);

    // 6. Settings progressive disclosure toggles
    ui.set_active_is_settings(true);
    let win_e_toggle = by_id(&ui, "settings-win-e-toggle");
    assert_eq!(
        win_e_toggle.accessible_label().as_deref(),
        Some("Show details")
    );
    win_e_toggle.invoke_accessible_default_action();
    assert_eq!(
        by_id(&ui, "settings-win-e-toggle")
            .accessible_label()
            .as_deref(),
        Some("Hide details")
    );

    by_id(&ui, "settings-nav/2").invoke_accessible_default_action();
    let everything_toggle = by_id(&ui, "settings-everything-help-toggle");
    assert_eq!(
        everything_toggle.accessible_label().as_deref(),
        Some("Show details")
    );
    everything_toggle.invoke_accessible_default_action();
    assert_eq!(
        by_id(&ui, "settings-everything-help-toggle")
            .accessible_label()
            .as_deref(),
        Some("Hide details")
    );

    // 7. Compact OperationWindow card toggles details cleanly
    let op_ui = OperationWindow::new().unwrap();
    op_ui
        .window()
        .set_size(slint::LogicalSize::new(580.0, 278.0));
    op_ui.set_text_show_details("Show details".into());
    op_ui.set_text_hide_details("Hide details".into());
    op_ui.set_operations(ModelRc::new(VecModel::from(vec![OperationRow {
        id: 1,
        title: "Copy 3 items".into(),
        status: "Running".into(),
        queue: "1 / 1".into(),
        origin: "Window 1 · src".into(),
        failure_summary: "".into(),
        accessible_label: "Copy 3 items Running".into(),
        source_line: r"C:\src\video.mp4".into(),
        destination_line: r"D:\dst\video.mp4".into(),
        current_item_line: "video.mp4".into(),
        percent: "45%".into(),
        file_progress: "1 / 3".into(),
        transferred: "120 MB / 260 MB".into(),
        speed: "40 MB/s".into(),
        eta: "3s left".into(),
        progress: 0.45,
        progress_known: true,
        state: 2,
        paused: false,
        pause_pending: false,
        cancel_pending: false,
        can_pause: true,
        can_cancel: true,
        can_retry: false,
    }])));
    let details_btn = by_id(&op_ui, "operation/1/details");
    assert_eq!(
        details_btn.accessible_label().as_deref(),
        Some("Show details")
    );
    details_btn.invoke_accessible_default_action();
    assert_eq!(
        by_id(&op_ui, "operation/1/details")
            .accessible_label()
            .as_deref(),
        Some("Hide details")
    );
}

#[test]
fn issue_207_address_intent_completions_and_in_page_filter_bar_are_accessible() {
    use crate::app::{AddressCompletionRow, AppWindow, UiTexts};
    use crate::i18n::{Language, Texts};
    use slint::{ModelRc, VecModel};
    use std::cell::Cell;
    use std::rc::Rc;

    i_slint_backend_testing::init_no_event_loop();

    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    ui.set_window_width(1180.0);
    ui.global::<UiTexts>()
        .set_values(Texts::new(Language::English).ui_texts());
    ui.set_active_is_home(false);
    ui.set_active_is_settings(false);
    ui.set_address_editing(true);
    ui.set_address_intent_kind(1);
    ui.set_address_intent_label("Go to folder".into());
    ui.set_address_completions(ModelRc::new(VecModel::from(vec![AddressCompletionRow {
        label: "Documents".into(),
        path: r"C:\Users\Demo\Documents".into(),
    }])));
    ui.set_address_completion_index(0);

    let intent_pill = by_id(&ui, "address-intent-pill");
    assert_eq!(
        intent_pill.accessible_label().as_deref(),
        Some("Go to folder")
    );
    assert!(
        intent_pill.size().width > 0.0 && intent_pill.size().width < 200.0,
        "address intent pill should wrap its text, got width {}",
        intent_pill.size().width
    );

    let picked = Rc::new(Cell::new(-1));
    let picked_flag = picked.clone();
    ui.on_pick_address_completion(move |index| picked_flag.set(index));
    by_id(&ui, "address-completion/0").invoke_accessible_default_action();
    assert_eq!(picked.get(), 0);

    // In-page filter bar & empty filter state actions
    ui.set_address_editing(false);
    ui.set_address_completions(ModelRc::new(VecModel::default()));
    ui.set_in_page_filter_active(true);
    ui.set_in_page_filter_text("doc".into());
    ui.set_in_page_filter_count("0 / 12".into());
    ui.set_in_page_filter_can_subfolders(true);
    ui.set_page_state(3);

    let escalated_sub = Rc::new(Cell::new(0));
    let escalated_sub_flag = escalated_sub.clone();
    ui.on_escalate_in_page_filter_subfolders(move || {
        escalated_sub_flag.set(escalated_sub_flag.get() + 1)
    });
    let escalated_global = Rc::new(Cell::new(0));
    let escalated_global_flag = escalated_global.clone();
    ui.on_escalate_in_page_filter_global(move || {
        escalated_global_flag.set(escalated_global_flag.get() + 1)
    });
    let cleared = Rc::new(Cell::new(0));
    let cleared_flag = cleared.clone();
    ui.on_clear_in_page_filter(move || cleared_flag.set(cleared_flag.get() + 1));

    assert_eq!(
        by_id(&ui, "in-page-filter-count")
            .accessible_label()
            .as_deref(),
        Some("0 / 12")
    );
    by_id(&ui, "in-page-filter-subfolders").invoke_accessible_default_action();
    by_id(&ui, "in-page-filter-global").invoke_accessible_default_action();
    by_id(&ui, "in-page-filter-clear").invoke_accessible_default_action();
    by_id(&ui, "filter-empty-subfolders").invoke_accessible_default_action();
    by_id(&ui, "filter-empty-global").invoke_accessible_default_action();
    by_id(&ui, "filter-empty-clear").invoke_accessible_default_action();
    assert_eq!(escalated_sub.get(), 2);
    assert_eq!(escalated_global.get(), 2);
    assert_eq!(cleared.get(), 2);
}

#[test]
fn issue_208_drop_intent_badge_wraps_content_and_is_accessible() {
    use crate::app::{AppWindow, UiTexts};
    use crate::i18n::{Language, Texts};

    i_slint_backend_testing::init_no_event_loop();

    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    ui.set_window_width(1180.0);
    ui.global::<UiTexts>()
        .set_values(Texts::new(Language::English).ui_texts());
    ui.set_drop_intent_kind(2);
    ui.set_drop_intent_label("Copy to Photos".into());

    let badge = by_id(&ui, "drop-intent-badge");
    assert_eq!(badge.accessible_label().as_deref(), Some("Copy to Photos"));
    assert!(
        badge.size().width > 0.0 && badge.size().width < 320.0,
        "drop intent badge should wrap its text, got width {}",
        badge.size().width
    );
}
