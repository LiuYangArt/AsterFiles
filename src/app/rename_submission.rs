use super::*;

#[derive(Debug)]
pub(super) struct Submission {
    target: actions::EntryTarget,
    input: String,
    selection_end: i32,
    previous_display_name: String,
    eligible_for_restore: bool,
}

impl Submission {
    pub(super) fn new(
        target: actions::EntryTarget,
        input: String,
        selection_end: i32,
        previous_display_name: String,
    ) -> Self {
        Self {
            target,
            input,
            selection_end,
            previous_display_name,
            eligible_for_restore: false,
        }
    }

    pub(super) fn rollback_optimistic_display_name(&self, app: &mut AppState) -> bool {
        let target = self.target;
        app.tab_mut(target.tab.tab_id)
            .filter(|tab| tab.latest_request() == target.tab.request_id)
            .and_then(|tab| {
                tab.set_entry_display_name(target.entry_id, self.previous_display_name.clone())
            })
            .is_some()
    }
}

pub(super) fn wire(
    ui: &AppWindow,
    state: &WindowSessions,
    sender: &mpsc::Sender<FileOperationRequest>,
    directory_sender: &mpsc::Sender<DirectoryRequest>,
) {
    let weak = ui.as_weak();
    let state_for_rename = state.clone();
    ui.on_begin_rename(move || {
        begin_rename_ui(&weak, &state_for_rename);
    });
    let weak = ui.as_weak();
    let state_for_commit_rename = state.clone();
    let sender_for_rename = sender.clone();
    let directory_for_rename = directory_sender.clone();
    ui.on_commit_rename(move |name| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let deferred_create = state_for_commit_rename.lock().ok().and_then(|mut app| {
            let target = app
                .rename_targets
                .get(&state_for_commit_rename.window_id)
                .copied()?;
            let create_id = app.optimistic_creates.iter().find_map(|(op_id, create)| {
                (create.tab_id == target.tab.tab_id
                    && create.request_id == target.tab.request_id
                    && create.entry_id == target.entry_id)
                    .then_some(*op_id)
            })?;
            if let Err(error) =
                crate::domain::name_validation::validate_name(std::ffi::OsStr::new(name.as_str()))
            {
                let message = rename_validation_message(app.language, error);
                app.operation_errors.push(message);
                return Some(Err(()));
            }
            let unchanged = app
                .tab(target.tab.tab_id)
                .and_then(|tab| tab.visible_entry(target.entry_id))
                .is_some_and(|entry| entry.original_name == std::ffi::OsStr::new(name.as_str()));
            app.rename_targets
                .remove(&state_for_commit_rename.window_id);
            let mut optimistic_row = None;
            if !unchanged {
                if let Some(create) = app.optimistic_creates.get_mut(&create_id) {
                    create.deferred_rename =
                        Some((name.to_string(), ui.get_rename_selection_end()));
                }
                if let Some(tab) = app.tab_mut(target.tab.tab_id)
                    && tab.latest_request() == target.tab.request_id
                    && tab
                        .set_entry_display_name(target.entry_id, name.to_string())
                        .is_some()
                {
                    optimistic_row = Some((target.tab.tab_id, target.entry_id));
                }
            }
            Some(Ok(optimistic_row))
        });
        if let Some(handled) = deferred_create {
            match handled {
                Ok(optimistic_row) => {
                    ui.set_rename_editing(false);
                    ui.set_rename_submitting(false);
                    if let Some((tab_id, entry_id)) = optimistic_row {
                        let mut changed = HashSet::new();
                        changed.insert(entry_id);
                        update_file_rows(&ui, &state_for_commit_rename.shared, tab_id, &changed);
                    }
                }
                Err(()) => {
                    ui.set_rename_submitting(false);
                    ui.set_rename_submit_generation(ui.get_rename_submit_generation() + 1);
                    refresh_regions(&ui, &state_for_commit_rename, RefreshRegions::STATUS);
                }
            }
            return;
        }
        let result = submit_rename(
            &state_for_commit_rename,
            &sender_for_rename,
            &directory_for_rename,
            name.as_str(),
        );
        match result {
            Ok(operation) => {
                let mut optimistic_row = None;
                if let Ok(mut app) = state_for_commit_rename.lock()
                    && let Some(target) = app
                        .rename_targets
                        .remove(&state_for_commit_rename.window_id)
                    && let Some(id) = operation
                {
                    let previous_display_name = app
                        .tab_mut(target.tab.tab_id)
                        .filter(|tab| tab.latest_request() == target.tab.request_id)
                        .and_then(|tab| {
                            tab.set_entry_display_name(target.entry_id, name.to_string())
                        });
                    if let Some(previous_display_name) = previous_display_name {
                        optimistic_row = Some((target.tab.tab_id, target.entry_id));
                        app.submitted_renames.insert(
                            id,
                            Submission::new(
                                target,
                                name.to_string(),
                                ui.get_rename_selection_end(),
                                previous_display_name,
                            ),
                        );
                    } else {
                        let fallback_name = app
                            .tab(target.tab.tab_id)
                            .and_then(|tab| tab.visible_entry(target.entry_id))
                            .map(|entry| entry.display_name.clone())
                            .unwrap_or_default();
                        app.submitted_renames.insert(
                            id,
                            Submission::new(
                                target,
                                name.to_string(),
                                ui.get_rename_selection_end(),
                                fallback_name,
                            ),
                        );
                    }
                }
                // Accepted work owns its snapshot; the editor must not wait for preparation or I/O.
                ui.set_rename_editing(false);
                ui.set_rename_submitting(false);
                if let Some((tab_id, entry_id)) = optimistic_row {
                    let mut changed = HashSet::new();
                    changed.insert(entry_id);
                    update_file_rows(&ui, &state_for_commit_rename.shared, tab_id, &changed);
                }
            }
            Err(message) => {
                if let Ok(mut app) = state_for_commit_rename.lock() {
                    app.operation_errors.push(message);
                }
                ui.set_rename_submitting(false);
                ui.set_rename_submit_generation(ui.get_rename_submit_generation() + 1);
                refresh_regions(&ui, &state_for_commit_rename, RefreshRegions::STATUS);
            }
        }
    });
    let weak = ui.as_weak();
    let state_for_cancel_rename = state.clone();
    ui.on_cancel_rename(move || {
        if let Ok(mut app) = state_for_cancel_rename.lock() {
            app.rename_targets
                .remove(&state_for_cancel_rename.window_id);
        }
        if let Some(ui) = weak.upgrade() {
            ui.set_rename_submitting(false);
            ui.set_rename_editing(false);
            refresh_regions(&ui, &state_for_cancel_rename, RefreshRegions::STATUS);
        }
    });
}

pub(super) fn finish(
    state: &SharedSessions,
    id: OperationId,
) -> Option<(Submission, Option<String>)> {
    let app = state.lock().expect("app state mutex is not poisoned");
    let task = app.operations.task(id)?;
    if !task.state.is_terminal() {
        return None;
    }
    let error = task.items.iter().find_map(|item| item.error.clone());
    drop(app);
    finish_with_error(state, id, error)
}

pub(super) fn finish_with_error(
    state: &SharedSessions,
    id: OperationId,
    error: Option<String>,
) -> Option<(Submission, Option<String>)> {
    let mut app = state.lock().expect("app state mutex is not poisoned");
    let mut submission = app.submitted_renames.remove(&id)?;
    let Some(window_id) = app.window_for_tab(submission.target.tab.tab_id) else {
        if let Some(message) = error {
            app.operation_errors.push(message);
        }
        return None;
    };
    submission.target.tab.window_id = window_id;
    let target = submission.target;
    if error.is_some() {
        submission.rollback_optimistic_display_name(&mut app);
    }
    submission.eligible_for_restore = !app.rename_targets.contains_key(&window_id)
        && app.tab(target.tab.tab_id).is_some_and(|tab| {
            tab.latest_request() == target.tab.request_id
                && tab.visible_entry(target.entry_id).is_some()
        });
    Some((submission, error))
}

impl Submission {
    pub(super) fn window_id(&self) -> WindowId {
        self.target.tab.window_id
    }
}

pub(super) fn present_completion(
    ui: &AppWindow,
    state: &SharedSessions,
    submission: Submission,
    error: Option<String>,
) {
    let Some(message) = error else {
        return;
    };
    let mut target = submission.target;
    let restore = {
        let mut app = state.lock().expect("app state mutex is not poisoned");
        app.operation_errors.push(message);
        // A late failure must not replace a newer editor or reopen a different directory.
        // Eligibility was captured before this completion's own background refresh.
        let current = submission.eligible_for_restore
            && !app.rename_targets.contains_key(&target.tab.window_id)
            && app.window(target.tab.window_id).is_some_and(|window| {
                window.active_tab == target.tab.tab_id
                    && window
                        .tabs
                        .get(&target.tab.tab_id)
                        .is_some_and(|tab| tab.visible_entry(target.entry_id).is_some())
            });
        if current {
            target.tab.request_id = app.tab(target.tab.tab_id).unwrap().latest_request();
            app.rename_targets.insert(target.tab.window_id, target);
        }
        current
    };
    let mut changed = HashSet::new();
    changed.insert(target.entry_id);
    update_file_rows(ui, state, target.tab.tab_id, &changed);
    if restore {
        ui.set_rename_entry_id(target.entry_id.0 as i32);
        ui.set_rename_input(submission.input.into());
        ui.set_rename_selection_end(submission.selection_end);
        ui.set_rename_submitting(false);
        ui.set_rename_editing(true);
        ui.set_rename_submit_generation(ui.get_rename_submit_generation() + 1);
    }
    refresh_regions(
        ui,
        &WindowSessions::new(state.clone(), target.tab.window_id),
        RefreshRegions::STATUS,
    );
}
