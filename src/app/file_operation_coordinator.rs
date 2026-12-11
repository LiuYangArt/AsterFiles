//! File task admission/completion coordinates shared state under the existing application lock.
//! Worker messages contain paths and task identities; window presentation stays in app.
use super::file_operation_worker::{
    FileOperationEvent, FileOperationRequest, undo_source_kind, uses_local_recycle_batch,
};
use super::{
    AppState, DeferredOptimisticRename, OptimisticRemovalEntry, RefreshRegions, SharedSessions,
    ToastAction, ToastMeta, ToastTone, WindowId, actions, optimistic_removal_source_paths,
    queue_completed_focus, queue_completed_rename, refresh_all_windows, refresh_operation_badges,
    refresh_tab_window_regions, undo_failure_message,
};
use crate::{
    domain::{
        EntryId, LoadState, PageSource, TabId,
        file_operations::{
            FileOperationKind, ItemState, OperationId, OperationItem, OperationManager,
            OperationResource, OperationResult, OperationState, PermanentDeleteStage,
            UndoBeginError, UndoEntry, UndoHistory, UndoItem,
        },
    },
    i18n::{Language, Texts},
    platform,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, mpsc},
    thread,
    time::Duration,
};

fn drop_staging_roots() -> &'static Mutex<HashMap<OperationId, PathBuf>> {
    static ROOTS: OnceLock<Mutex<HashMap<OperationId, PathBuf>>> = OnceLock::new();
    ROOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_drop_staging(id: OperationId, root: PathBuf) {
    if let Ok(mut roots) = drop_staging_roots().lock() {
        roots.insert(id, root);
    }
}

fn release_drop_staging(id: OperationId) {
    let root = drop_staging_roots()
        .lock()
        .ok()
        .and_then(|mut roots| roots.remove(&id));
    platform::windows::drag_drop::discard_drop_staging(root);
}
fn capture_undo_source_manifests(
    kind: FileOperationKind,
    resource: OperationResource,
    items: &[OperationItem],
) -> Vec<Option<Vec<(PathBuf, crate::domain::file_operations::FileIdentity)>>> {
    if resource != OperationResource::Local
        || !matches!(kind, FileOperationKind::Rename | FileOperationKind::Move)
    {
        return vec![None; items.len()];
    }
    let mut remaining = UndoHistory::MAX_SNAPSHOT_ITEMS;
    items
        .iter()
        .map(|item| {
            let source = item.source.as_deref()?;
            let manifest =
                crate::fs::file_operations::collect_tree_identities(source, remaining).ok()?;
            remaining = remaining.saturating_sub(manifest.len());
            Some(manifest)
        })
        .collect()
}

pub(super) fn fail_operation_dispatch(state: &SharedSessions, first: OperationId) {
    let Ok(mut app) = state.lock() else {
        return;
    };
    let Some(resource) = app.operations.task(first).map(|task| task.resource) else {
        return;
    };
    let mut next = Some(first);
    while let Some(id) = next {
        let mut result = OperationResult {
            succeeded: Vec::new(),
            skipped: Vec::new(),
            failed: Vec::new(),
            affected_directories: Vec::new(),
        };
        if let Some(task) = app.operations.task_mut(id) {
            for item in &mut task.items {
                item.state = ItemState::Failed;
                item.error = Some("queue-unavailable".to_owned());
                if let Some(path) = item.source.clone().or_else(|| item.destination.clone()) {
                    result.failed.push((path, "queue-unavailable".to_owned()));
                }
            }
        }
        // Only the first request reached dispatch; queued followers never registered directories.
        if id == first
            && let Some(task) = app.operations.task(id)
        {
            let kind = task.kind;
            let items = task.items.clone();
            release_operation_directories(&mut app, kind, &items);
        }
        let _ = app.operations.finish(id, OperationState::Failed, result);
        if let Some(submission) = app.submitted_renames.remove(&id) {
            submission.rollback_optimistic_display_name(&mut app);
        }
        if let Some(create) = app.optimistic_creates.remove(&id)
            && let Some(tab) = app.tab_mut(create.tab_id)
            && tab.latest_request() == create.request_id
        {
            tab.remove_loaded_entries_by_path(std::slice::from_ref(&create.path));
        }
        if let Some(removals) = app.optimistic_removals.remove(&id) {
            for removal in removals {
                if let Some(tab) = app.tab_mut(removal.tab_id)
                    && tab.latest_request() == removal.request_id
                {
                    tab.restore_loaded_entries(removal.entries);
                }
            }
        }
        release_drop_staging(id);
        next = app.operations.start_next(resource).ok().flatten();
    }
}

fn enqueue_rename_preparation(
    state: &SharedSessions,
    sender: &mpsc::Sender<FileOperationRequest>,
    origin_tab: TabId,
    mut items: Vec<OperationItem>,
) -> Option<OperationId> {
    if items.iter().any(|item| {
        item.source
            .as_deref()
            .is_some_and(crate::domain::folder_size_scheduler::is_internal_cleanup_path)
            || item
                .destination
                .as_deref()
                .is_some_and(crate::domain::folder_size_scheduler::is_internal_cleanup_path)
    }) {
        return None;
    }
    let id = {
        let mut app = state.lock().ok()?;
        app.tab(origin_tab)?;
        app.operations.submit_preparing(origin_tab, items.clone())
    };
    let state = state.clone();
    let sender = sender.clone();
    thread::spawn(move || {
        for item in &mut items {
            if let Some(source) = item.source.take() {
                item.source = Some(
                    platform::windows::network::network_drive_to_unc(&source).unwrap_or(source),
                );
            }
            if let Some(destination) = item.destination.take() {
                item.destination = Some(
                    platform::windows::network::network_drive_to_unc(&destination)
                        .unwrap_or(destination),
                );
            }
        }
        let resource = operation_resource(&items);
        let manifests = capture_undo_source_manifests(FileOperationKind::Rename, resource, &items);
        let request = {
            let Ok(mut app) = state.lock() else {
                return;
            };
            if !app
                .operations
                .complete_preparation(id, resource, items, manifests)
            {
                return;
            }
            app.operations
                .start_next(resource)
                .ok()
                .flatten()
                .and_then(|next| {
                    mark_operation_running_if_ready(&mut app.operations, next);
                    let task = app.operations.task(next)?;
                    let request = FileOperationRequest {
                        id: next,
                        kind: task.kind,
                        resource: task.resource,
                        items: task.items.clone(),
                        undo_items: task.undo_items.clone(),
                        undo_source_manifests: task.undo_source_manifests.clone(),
                        cancellation: task.cancellation.clone(),
                    };
                    register_operation_directories(&mut app, request.kind, &request.items);
                    Some(request)
                })
        };
        if let Some(request) = request {
            let request_id = request.id;
            if sender.send(request).is_err() {
                fail_operation_dispatch(&state, request_id);
            }
        }
        refresh_operation_badges(&state);
    });
    Some(id)
}

pub(super) fn enqueue_operation(
    state: &SharedSessions,
    sender: &mpsc::Sender<FileOperationRequest>,
    origin_tab: TabId,
    kind: FileOperationKind,
    mut items: Vec<OperationItem>,
    staging_root: Option<PathBuf>,
) -> Option<OperationId> {
    if items.is_empty() {
        platform::windows::drag_drop::discard_drop_staging(staging_root);
        return None;
    }
    if kind == FileOperationKind::Rename {
        platform::windows::drag_drop::discard_drop_staging(staging_root);
        return enqueue_rename_preparation(state, sender, origin_tab, items);
    }
    for item in &mut items {
        if let Some(source) = item.source.take() {
            item.source =
                Some(platform::windows::network::network_drive_to_unc(&source).unwrap_or(source));
        }
        if let Some(destination) = item.destination.take() {
            item.destination = Some(
                platform::windows::network::network_drive_to_unc(&destination)
                    .unwrap_or(destination),
            );
        }
    }
    if items.iter().any(|item| {
        item.source
            .as_deref()
            .is_some_and(crate::domain::folder_size_scheduler::is_internal_cleanup_path)
            || item
                .destination
                .as_deref()
                .is_some_and(crate::domain::folder_size_scheduler::is_internal_cleanup_path)
    }) {
        platform::windows::drag_drop::discard_drop_staging(staging_root);
        return None;
    }
    let resource = operation_resource(&items);
    let optimistic_sources = optimistic_removal_source_paths(kind, &items);
    let (operation_id, request, optimistic_tabs) = {
        let mut app = state.lock().expect("app state mutex is not poisoned");
        if app.tab(origin_tab).is_none() {
            drop(app);
            platform::windows::drag_drop::discard_drop_staging(staging_root);
            return None;
        }
        let undo_source_manifests = capture_undo_source_manifests(kind, resource, &items);
        crate::operation_audit::record(
            "operation_enqueued",
            format!("tab={origin_tab:?} kind={kind:?} items={items:?}"),
        );
        let operation_id = app
            .operations
            .submit(resource, kind, Some(origin_tab), items);
        if let Some(root) = staging_root {
            remember_drop_staging(operation_id, root);
        }
        app.operations
            .set_undo_source_manifests(operation_id, undo_source_manifests);
        let mut optimistic_tabs = Vec::new();
        if !optimistic_sources.is_empty() {
            let mut removals = Vec::new();
            let candidate_tabs = app
                .windows
                .values()
                .flat_map(|window| window.tabs.values())
                .filter_map(|tab| {
                    (tab.page_source == PageSource::Directory
                        && tab.load_state == LoadState::Complete)
                        .then(|| {
                            tab.visible_path()
                                .map(|dir| (tab.id, tab.latest_request(), dir.to_path_buf()))
                        })
                        .flatten()
                })
                .collect::<Vec<_>>();
            for (tab_id, request_id, dir) in candidate_tabs {
                let matching = optimistic_sources
                    .iter()
                    .filter(|src| {
                        src.parent().is_some_and(|parent| {
                            parent
                                .to_string_lossy()
                                .eq_ignore_ascii_case(&dir.to_string_lossy())
                        })
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                if matching.is_empty() {
                    continue;
                }
                if let Some(tab) = app.tab_mut(tab_id) {
                    let removed = tab.remove_loaded_entries_by_path(&matching);
                    if !removed.is_empty() {
                        optimistic_tabs.push(tab_id);
                        removals.push(OptimisticRemovalEntry {
                            tab_id,
                            request_id,
                            entries: removed,
                        });
                    }
                }
            }
            if !removals.is_empty() {
                app.optimistic_removals.insert(operation_id, removals);
            }
        }
        if app.operations.active_id(resource).is_some() {
            drop(app);
            for tab_id in optimistic_tabs {
                refresh_tab_window_regions(
                    state,
                    tab_id,
                    RefreshRegions::FILES | RefreshRegions::STATUS,
                );
            }
            return Some(operation_id);
        }
        let request = app
            .operations
            .start_next(resource)
            .ok()
            .flatten()
            .and_then(|id| {
                mark_operation_running_if_ready(&mut app.operations, id);
                let task = app.operations.task(id)?;
                let request = FileOperationRequest {
                    id,
                    kind: task.kind,
                    resource: task.resource,
                    items: task.items.clone(),
                    undo_items: task.undo_items.clone(),
                    undo_source_manifests: task.undo_source_manifests.clone(),
                    cancellation: task.cancellation.clone(),
                };
                register_operation_directories(&mut app, request.kind, &request.items);
                Some(request)
            });
        (operation_id, request, optimistic_tabs)
    };
    for tab_id in optimistic_tabs {
        refresh_tab_window_regions(
            state,
            tab_id,
            RefreshRegions::FILES | RefreshRegions::STATUS,
        );
    }
    refresh_operation_badges(state);
    if let Some(request) = request
        && sender.send(request).is_err()
    {
        fail_operation_dispatch(state, operation_id);
        return None;
    }
    Some(operation_id)
}

fn schedule_operation_notice_clear(state: SharedSessions, generation: u64, duration: Duration) {
    thread::spawn(move || {
        thread::sleep(duration);
        let _ = slint::invoke_from_event_loop(move || {
            if let Ok(mut app) = state.lock()
                && app
                    .operation_notice
                    .as_ref()
                    .is_some_and(|(current, _)| *current == generation)
            {
                app.operation_notice = None;
                app.operation_notice_meta = None;
            }
            refresh_all_windows(&state, RefreshRegions::STATUS);
        });
    });
}
pub(super) fn show_toast_notice(
    state: &SharedSessions,
    message: String,
    tone: ToastTone,
    action: ToastAction,
    action_label: String,
    duration: Duration,
) {
    let generation = {
        let mut app = state.lock().expect("app state mutex is not poisoned");
        app.operation_notice_generation = app.operation_notice_generation.wrapping_add(1).max(1);
        let generation = app.operation_notice_generation;
        app.operation_notice = Some((generation, message));
        app.operation_notice_meta = Some(ToastMeta {
            action,
            action_label,
            tone,
        });
        generation
    };
    refresh_all_windows(state, RefreshRegions::STATUS);
    schedule_operation_notice_clear(state.clone(), generation, duration);
}
pub(super) fn dismiss_toast_notice(state: &SharedSessions) {
    if let Ok(mut app) = state.lock() {
        app.operation_notice = None;
        app.operation_notice_meta = None;
    }
    refresh_all_windows(state, RefreshRegions::STATUS);
}
pub(super) fn show_operation_notice(state: &SharedSessions, message: String) {
    show_toast_notice(
        state,
        message,
        ToastTone::Info,
        ToastAction::None,
        String::new(),
        Duration::from_secs(4),
    );
}
pub(super) fn request_redo(
    state: &SharedSessions,
    sender: &mpsc::Sender<FileOperationRequest>,
    origin_tab: TabId,
) {
    let request = {
        let mut app = state.lock().expect("app state mutex is not poisoned");
        let busy = app
            .operations
            .iter()
            .any(|task| task.resource == OperationResource::Local && task.state.is_active());
        let redo = match app.undo_history.begin_redo(busy) {
            Ok(entry) => entry,
            Err(UndoBeginError::Empty) => {
                let message = Texts::new(app.language).redo_empty().to_owned();
                drop(app);
                show_operation_notice(state, message);
                return;
            }
            Err(UndoBeginError::Busy) => {
                let message = Texts::new(app.language).redo_busy().to_owned();
                drop(app);
                show_toast_notice(
                    state,
                    message,
                    ToastTone::Danger,
                    ToastAction::None,
                    String::new(),
                    Duration::from_secs(4),
                );
                return;
            }
        };
        let resource = operation_resource(&redo.items);
        let submitted_id = app
            .operations
            .submit(resource, redo.kind, Some(origin_tab), redo.items);
        let Some(id) = app.operations.start_next(resource).ok().flatten() else {
            let message = Texts::new(app.language).redo_unavailable().to_owned();
            app.operations.abort_before_dispatch(submitted_id);
            app.undo_history
                .finish_redo(false, None, Some(message.clone()));
            drop(app);
            show_operation_notice(state, message);
            return;
        };
        let _ = app.operations.mark_running(id);
        app.active_redo_operation = Some(id);
        let task = app.operations.task(id).expect("started redo task exists");
        FileOperationRequest {
            id,
            kind: task.kind,
            resource: task.resource,
            items: task.items.clone(),
            undo_items: Vec::new(),
            undo_source_manifests: vec![None; task.items.len()],
            cancellation: task.cancellation.clone(),
        }
    };
    refresh_operation_badges(state);
    let operation_id = request.id;
    if sender.send(request).is_err()
        && let Ok(mut app) = state.lock()
    {
        let message = Texts::new(app.language).redo_unavailable().to_owned();
        if app.active_redo_operation == Some(operation_id) {
            app.active_redo_operation = None;
        }
        app.operations.abort_before_dispatch(operation_id);
        app.undo_history
            .finish_redo(false, None, Some(message.clone()));
        drop(app);
        show_operation_notice(state, message);
    }
}

pub(super) fn request_undo(
    state: &SharedSessions,
    sender: &mpsc::Sender<FileOperationRequest>,
    origin_tab: TabId,
) {
    let request = {
        let mut app = state.lock().expect("app state mutex is not poisoned");
        let busy = app
            .operations
            .iter()
            .any(|task| task.resource == OperationResource::Local && task.state.is_active());
        let entry = match app.undo_history.begin(busy) {
            Ok(entry) => entry,
            Err(UndoBeginError::Empty) => {
                let message = Texts::new(app.language).undo_empty().to_owned();
                drop(app);
                show_operation_notice(state, message);
                return;
            }
            Err(UndoBeginError::Busy) => {
                let message = Texts::new(app.language).undo_busy().to_owned();
                drop(app);
                show_toast_notice(
                    state,
                    message,
                    ToastTone::Danger,
                    ToastAction::None,
                    String::new(),
                    Duration::from_secs(4),
                );
                return;
            }
        };
        let source_kind = entry.source_kind;
        let undo_items = entry.items;
        let submitted_id =
            app.operations
                .submit_undo(Some(origin_tab), source_kind, undo_items.clone());
        let Some(id) = app
            .operations
            .start_next(OperationResource::Local)
            .ok()
            .flatten()
        else {
            let message = Texts::new(app.language).undo_unavailable().to_owned();
            app.operations.abort_before_dispatch(submitted_id);
            app.undo_history.finish(undo_items, Some(message.clone()));
            drop(app);
            show_operation_notice(state, message);
            return;
        };
        let _ = app.operations.mark_running(id);
        let task = app.operations.task(id).expect("started undo task exists");
        FileOperationRequest {
            id,
            kind: task.kind,
            resource: task.resource,
            items: task.items.clone(),
            undo_items: task.undo_items.clone(),
            undo_source_manifests: vec![None; task.items.len()],
            cancellation: task.cancellation.clone(),
        }
    };
    refresh_operation_badges(state);
    let operation_id = request.id;
    let undo_items = request.undo_items.clone();
    if sender.send(request).is_err()
        && let Ok(mut app) = state.lock()
    {
        let message = Texts::new(app.language).undo_unavailable().to_owned();
        app.operations.abort_before_dispatch(operation_id);
        app.undo_history.finish(undo_items, Some(message.clone()));
        drop(app);
        show_operation_notice(state, message);
    }
}

fn operation_resource(items: &[OperationItem]) -> OperationResource {
    if items.iter().any(|item| {
        item.source
            .as_deref()
            .is_some_and(crate::network::is_unc_path)
            || item
                .destination
                .as_deref()
                .is_some_and(crate::network::is_unc_path)
    }) {
        OperationResource::Network
    } else {
        OperationResource::Local
    }
}

fn operation_directories(kind: FileOperationKind, items: &[OperationItem]) -> HashSet<PathBuf> {
    items
        .iter()
        .flat_map(|item| match kind {
            FileOperationKind::CreateFolder => item
                .destination
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .into_iter()
                .collect::<Vec<_>>(),
            FileOperationKind::Rename => [
                item.source.as_deref().and_then(Path::parent),
                item.destination.as_deref().and_then(Path::parent),
            ]
            .into_iter()
            .flatten()
            .map(Path::to_path_buf)
            .collect(),
            FileOperationKind::Copy | FileOperationKind::Move => item
                .destination
                .as_ref()
                .into_iter()
                .flat_map(|destination| {
                    [
                        Some(destination.clone()),
                        destination.parent().map(Path::to_path_buf),
                    ]
                })
                .flatten()
                .chain(
                    (kind == FileOperationKind::Move)
                        .then(|| item.source.as_deref().and_then(Path::parent))
                        .flatten()
                        .map(Path::to_path_buf),
                )
                .collect(),
            FileOperationKind::RecycleDelete
            | FileOperationKind::PermanentDelete
            | FileOperationKind::FastRemove => item
                .source
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .into_iter()
                .collect(),
            FileOperationKind::Undo => [item.source.as_deref(), item.destination.as_deref()]
                .into_iter()
                .flatten()
                .filter_map(Path::parent)
                .map(Path::to_path_buf)
                .collect(),
        })
        .collect()
}

fn running_operation_directories(
    kind: FileOperationKind,
    items: &[OperationItem],
) -> HashSet<PathBuf> {
    operation_directories(kind, items)
        .into_iter()
        .filter(|path| !crate::network::is_unc_path(path))
        .collect()
}

pub(super) fn register_operation_directories(
    app: &mut AppState,
    kind: FileOperationKind,
    items: &[OperationItem],
) {
    for directory in running_operation_directories(kind, items) {
        *app.active_operation_directories
            .entry(directory)
            .or_insert(0) += 1;
    }
}

pub(super) fn release_operation_directories(
    app: &mut AppState,
    kind: FileOperationKind,
    items: &[OperationItem],
) -> HashSet<PathBuf> {
    let directories = running_operation_directories(kind, items);
    for directory in &directories {
        let remove = app
            .active_operation_directories
            .get_mut(directory)
            .is_some_and(|count| {
                *count = count.saturating_sub(1);
                *count == 0
            });
        if remove {
            app.active_operation_directories.remove(directory);
        }
    }
    directories
}

pub(super) struct OperationCompletion {
    pub(super) affected: Vec<PathBuf>,
    pub(super) rename_update: super::rename_updates::RenameUpdate,
    pub(super) next: Option<FileOperationRequest>,
    pub(super) clear_completed_cut: Vec<PathBuf>,
    pub(super) undo_failure: Option<String>,
    pub(super) containment_notice: Option<(WindowId, Language, &'static str)>,
    pub(super) optimistic_refresh_tabs: Vec<TabId>,
    pub(super) skip_reload_tabs: Vec<TabId>,
    pub(super) cancel_optimistic_rename_windows: Vec<(WindowId, EntryId)>,
    pub(super) deferred_rename_to_enqueue: Option<DeferredOptimisticRename>,
}

pub(super) fn self_containment_notice(
    app: &AppState,
    id: OperationId,
    result: &OperationResult,
) -> Option<(WindowId, Language, &'static str)> {
    let task = app.operations.task(id)?;
    if !matches!(task.kind, FileOperationKind::Copy | FileOperationKind::Move)
        || !result
            .failed
            .iter()
            .any(|(_, error)| error == super::file_operation_worker::SELF_CONTAINMENT_ERROR)
    {
        return None;
    }
    // Follow the originating tab after a detach; never show in an unrelated active window.
    let window = app.window_for_tab(task.origin_tab?)?;
    Some((
        window,
        app.language,
        Texts::new(app.language).self_containment_message(),
    ))
}

fn file_operation_terminal_state(
    cancelled: bool,
    result: &OperationResult,
    has_retained_source: bool,
) -> OperationState {
    if has_retained_source {
        OperationState::PartiallyCompleted
    } else if cancelled && result.succeeded.is_empty() && result.failed.is_empty() {
        OperationState::Cancelled
    } else if cancelled || (!result.failed.is_empty() && !result.succeeded.is_empty()) {
        OperationState::PartiallyCompleted
    } else if result.failed.is_empty() {
        OperationState::Completed
    } else {
        OperationState::Failed
    }
}

pub(super) fn finish_file_operation(
    state: &SharedSessions,
    event: FileOperationEvent,
) -> Option<OperationCompletion> {
    let id = match &event {
        FileOperationEvent::Finished { id, .. } => *id,
        _ => return None,
    };
    release_drop_staging(id);
    let FileOperationEvent::Finished {
        id,
        result,
        item_states,
        completed_targets,
        undo_items,
        failed_undo_items,
    } = event
    else {
        return None;
    };
    crate::operation_audit::record(
        "operation_finished",
        format!("id={id:?} result={result:?} items={item_states:?}"),
    );
    let completion = {
        let mut app = state.lock().expect("app state mutex is not poisoned");
        if let Some(task) = app.operations.task_mut(id) {
            for (index, status, error) in item_states {
                if let Some(item) = task.items.get_mut(index) {
                    item.state = status;
                    item.error = error;
                }
            }
        }
        let cancelled = app
            .operations
            .task(id)
            .is_some_and(|task| task.cancellation.is_cancelled());
        let has_retained_source = app.operations.task(id).is_some_and(|task| {
            task.items
                .iter()
                .any(|item| item.state == ItemState::Succeeded && item.error.is_some())
        });
        let terminal = file_operation_terminal_state(cancelled, &result, has_retained_source);
        let (resource, kind, origin_tab, task_items, undo_cut_paths, undo_task_source_kind) = app
            .operations
            .task(id)
            .map(|task| {
                (
                    task.resource,
                    task.kind,
                    task.origin_tab,
                    task.items.clone(),
                    task.undo_items
                        .iter()
                        .zip(task.items.iter())
                        .filter_map(|(item, task_item)| match item {
                            UndoItem::MoveBack { original, .. }
                                if task_item.state == ItemState::Succeeded =>
                            {
                                Some(original.clone())
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>(),
                    task.undo_source_kind,
                )
            })
            .unwrap_or((
                OperationResource::Local,
                FileOperationKind::Copy,
                None,
                Vec::new(),
                Vec::new(),
                None,
            ));
        let local_rename = kind == FileOperationKind::Rename
            && terminal == OperationState::Completed
            && task_items.iter().all(|item| {
                item.state == ItemState::Succeeded
                    && item.error.is_none()
                    && item.source.is_some()
                    && item.destination.is_some()
            });
        let mut rename_update = super::rename_updates::RenameUpdate::default();
        if local_rename {
            for item in &task_items {
                let update = super::rename_updates::apply_completed(
                    &mut app,
                    item.source.as_deref().unwrap(),
                    item.destination.as_deref().unwrap(),
                );
                rename_update.updated_tabs.extend(update.updated_tabs);
                rename_update.reload_tabs.extend(update.reload_tabs);
                rename_update.search_tabs.extend(update.search_tabs);
            }
        }
        let mut affected = if local_rename {
            Vec::new()
        } else {
            result.affected_directories.clone()
        };
        let registered = if resource == OperationResource::Cleanup {
            HashSet::new()
        } else {
            release_operation_directories(&mut app, kind, &task_items)
        };
        if !local_rename {
            affected.extend(registered.iter().cloned());
        }
        let deferred = app
            .deferred_watch_directories
            .iter()
            .filter(|path| registered.contains(*path))
            .cloned()
            .collect::<Vec<_>>();
        for path in deferred {
            app.deferred_watch_directories.remove(&path);
            affected.push(path);
        }
        affected.sort();
        affected.dedup();
        app.conflict_responses.remove(&id);
        let mut optimistic_refresh_tabs = Vec::new();
        let mut skip_reload_tabs = Vec::new();
        let mut cancel_optimistic_rename_windows = Vec::new();
        let mut deferred_rename_to_enqueue = None;
        if kind == FileOperationKind::CreateFolder {
            if let Some(create) = app.optimistic_creates.remove(&id) {
                if let Some(actual_target) = completed_targets.first().cloned() {
                    let still_present = app.tab(create.tab_id).is_some_and(|tab| {
                        tab.latest_request() == create.request_id
                            && tab.visible_entry(create.entry_id).is_some()
                    });
                    if still_present {
                        if actual_target != create.path
                            && let Some(tab) = app.tab_mut(create.tab_id)
                        {
                            let _ = tab.rename_loaded_entry(&create.path, &actual_target);
                            optimistic_refresh_tabs.push(create.tab_id);
                        }
                        skip_reload_tabs.push(create.tab_id);
                        if let Some((new_name, selection_end)) = create.deferred_rename {
                            let actual_name = actual_target
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            if new_name != actual_name {
                                if let Some(tab) = app.tab_mut(create.tab_id) {
                                    let _ = tab
                                        .set_entry_display_name(create.entry_id, new_name.clone());
                                }
                                deferred_rename_to_enqueue = Some(DeferredOptimisticRename {
                                    target: actions::EntryTarget {
                                        tab: actions::ActionTarget {
                                            window_id: create.window_id,
                                            tab_id: create.tab_id,
                                            request_id: create.request_id,
                                        },
                                        entry_id: create.entry_id,
                                    },
                                    source_path: actual_target,
                                    new_name,
                                    selection_end,
                                    previous_display_name: actual_name,
                                });
                            }
                        }
                    } else if let Some(origin_tab) = origin_tab {
                        queue_completed_rename(&mut app, origin_tab, actual_target);
                    }
                } else {
                    if let Some(tab) = app.tab_mut(create.tab_id)
                        && tab.latest_request() == create.request_id
                    {
                        let removed =
                            tab.remove_loaded_entries_by_path(std::slice::from_ref(&create.path));
                        if !removed.is_empty() {
                            optimistic_refresh_tabs.push(create.tab_id);
                        }
                    }
                    if app.rename_targets.get(&create.window_id).is_some_and(|t| {
                        t.tab.tab_id == create.tab_id && t.entry_id == create.entry_id
                    }) {
                        app.rename_targets.remove(&create.window_id);
                        cancel_optimistic_rename_windows.push((create.window_id, create.entry_id));
                    }
                }
            } else if let (Some(origin_tab), Some(target)) =
                (origin_tab, completed_targets.first().cloned())
            {
                queue_completed_rename(&mut app, origin_tab, target);
            }
        } else if !local_rename {
            queue_completed_focus(&mut app, &completed_targets);
        }
        if let Some(removals) = app.optimistic_removals.remove(&id) {
            let unremoved_sources = task_items
                .iter()
                .filter(|item| item.state != ItemState::Succeeded || item.error.is_some())
                .filter_map(|item| item.source.as_ref())
                .collect::<Vec<_>>();
            if !unremoved_sources.is_empty() {
                for removal in removals {
                    let to_restore = removal
                        .entries
                        .into_iter()
                        .filter(|entry| {
                            unremoved_sources
                                .iter()
                                .any(|source| entry.path.matches(source))
                        })
                        .collect::<Vec<_>>();
                    if to_restore.is_empty() {
                        continue;
                    }
                    if let Some(tab) = app.tab_mut(removal.tab_id)
                        && tab.latest_request() == removal.request_id
                        && !tab.restore_loaded_entries(to_restore).is_empty()
                    {
                        optimistic_refresh_tabs.push(removal.tab_id);
                    }
                }
            }
        }
        let is_redo_op = app.active_redo_operation == Some(id);
        if is_redo_op {
            app.active_redo_operation = None;
        }
        if kind == FileOperationKind::Undo {
            let failure = failed_undo_items
                .first()
                .map(|_| Texts::new(app.language).undo_partial().to_owned());
            let notice = failure.clone();
            app.undo_history.finish(failed_undo_items, failure);
            if let Some(message) = notice {
                let texts = Texts::new(app.language);
                app.operation_notice_generation =
                    app.operation_notice_generation.wrapping_add(1).max(1);
                let generation = app.operation_notice_generation;
                app.operation_notice = Some((generation, message));
                app.operation_notice_meta = Some(ToastMeta {
                    action: ToastAction::Undo,
                    action_label: texts.undo_action_label().to_owned(),
                    tone: ToastTone::Danger,
                });
                schedule_operation_notice_clear(state.clone(), generation, Duration::from_secs(6));
            } else if app.undo_history.can_redo() {
                let texts = Texts::new(app.language);
                app.operation_notice_generation =
                    app.operation_notice_generation.wrapping_add(1).max(1);
                let generation = app.operation_notice_generation;
                app.operation_notice = Some((
                    generation,
                    texts.undo_operation_name(undo_task_source_kind).to_owned(),
                ));
                app.operation_notice_meta = Some(ToastMeta {
                    action: ToastAction::Redo,
                    action_label: texts.redo_action_button().to_owned(),
                    tone: ToastTone::Info,
                });
                schedule_operation_notice_clear(state.clone(), generation, Duration::from_secs(5));
            }
        } else if is_redo_op {
            let succeeded = terminal == OperationState::Completed
                && result.failed.is_empty()
                && result.skipped.is_empty()
                && task_items
                    .iter()
                    .all(|item| item.state == ItemState::Succeeded && item.error.is_none());
            let redo_entry = undo_source_kind(kind).map(|source_kind| {
                crate::domain::file_operations::RedoEntry {
                    source_kind,
                    kind,
                    items: task_items
                        .iter()
                        .map(|item| {
                            OperationItem::pending(item.source.clone(), item.destination.clone())
                        })
                        .collect(),
                }
            });
            let undo_pair = if succeeded
                && let (Some(source_kind), Some(items)) = (undo_source_kind(kind), undo_items)
                && !items.is_empty()
            {
                Some((UndoEntry { source_kind, items }, redo_entry))
            } else {
                None
            };
            let failure =
                (!succeeded).then(|| Texts::new(app.language).redo_unavailable().to_owned());
            app.undo_history.finish_redo(succeeded, undo_pair, failure);
        } else if terminal == OperationState::Completed
            && result.failed.is_empty()
            && result.skipped.is_empty()
            && task_items
                .iter()
                .all(|item| item.state == ItemState::Succeeded && item.error.is_none())
            && let (Some(source_kind), Some(items)) = (undo_source_kind(kind), undo_items)
            && !items.is_empty()
        {
            let count = task_items.len().max(1);
            let redo_entry = Some(crate::domain::file_operations::RedoEntry {
                source_kind,
                kind,
                items: task_items
                    .iter()
                    .map(|item| {
                        OperationItem::pending(item.source.clone(), item.destination.clone())
                    })
                    .collect(),
            });
            app.undo_history
                .push_with_redo(UndoEntry { source_kind, items }, redo_entry);
            let texts = Texts::new(app.language);
            app.operation_notice_generation =
                app.operation_notice_generation.wrapping_add(1).max(1);
            let generation = app.operation_notice_generation;
            app.operation_notice = Some((
                generation,
                texts.undoable_operation_completed(source_kind, count),
            ));
            app.operation_notice_meta = Some(ToastMeta {
                action: ToastAction::Undo,
                action_label: texts.undo_action_label().to_owned(),
                tone: ToastTone::Success,
            });
            schedule_operation_notice_clear(state.clone(), generation, Duration::from_secs(6));
        }
        let undo_failure = if kind == FileOperationKind::Undo && !result.failed.is_empty() {
            Some(undo_failure_message(
                app.language,
                undo_task_source_kind,
                &result.failed[0].1,
            ))
        } else {
            None
        };
        let containment_notice = self_containment_notice(&app, id, &result);
        let _ = app.operations.finish(id, terminal, result);
        let next = app
            .operations
            .start_next(resource)
            .ok()
            .flatten()
            .and_then(|next_id| {
                mark_operation_running_if_ready(&mut app.operations, next_id);
                app.operations.task(next_id).cloned().map(|task| {
                    let request = FileOperationRequest {
                        id: next_id,
                        kind: task.kind,
                        resource: task.resource,
                        items: task.items.clone(),
                        undo_items: task.undo_items.clone(),
                        undo_source_manifests: task.undo_source_manifests.clone(),
                        cancellation: task.cancellation.clone(),
                    };
                    if request.resource != OperationResource::Cleanup {
                        register_operation_directories(&mut app, request.kind, &request.items);
                    }
                    request
                })
            });
        let clear_completed_cut = if kind == FileOperationKind::Undo {
            undo_cut_paths
        } else {
            Vec::new()
        };

        OperationCompletion {
            affected,
            next,
            clear_completed_cut,
            undo_failure,
            containment_notice,
            rename_update,
            optimistic_refresh_tabs,
            skip_reload_tabs,
            cancel_optimistic_rename_windows,
            deferred_rename_to_enqueue,
        }
    };
    Some(completion)
}

pub(super) fn prepare_retry(
    state: &SharedSessions,
    id: OperationId,
) -> Option<FileOperationRequest> {
    let mut app = state.lock().ok()?;
    let resource = app.operations.task(id)?.resource;
    if !app.operations.retry(id) {
        return None;
    }
    let started = app.operations.start_next(resource).ok().flatten()?;
    mark_operation_running_if_ready(&mut app.operations, started);
    let task = app.operations.task(started)?;
    let request = FileOperationRequest {
        id: started,
        kind: task.kind,
        resource: task.resource,
        items: task.items.clone(),
        undo_items: task.undo_items.clone(),
        undo_source_manifests: vec![None; task.items.len()],
        cancellation: task.cancellation.clone(),
    };
    if request.resource != OperationResource::Cleanup {
        register_operation_directories(&mut app, request.kind, &request.items);
    }
    Some(request)
}

pub(super) fn mark_operation_running_if_ready(operations: &mut OperationManager, id: OperationId) {
    let Some((kind, resource)) = operations.task(id).map(|task| (task.kind, task.resource)) else {
        return;
    };
    if resource == OperationResource::Cleanup
        && let Some(task) = operations.task_mut(id)
    {
        task.set_permanent_delete_stage(PermanentDeleteStage::ReleasingSpace);
    }
    if !uses_local_recycle_batch(kind, resource) {
        let _ = operations.mark_running(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_101_source_retained_is_partial_and_not_an_undoable_completion() {
        let result = OperationResult {
            succeeded: vec![PathBuf::from("committed-target")],
            skipped: Vec::new(),
            failed: Vec::new(),
            affected_directories: Vec::new(),
        };
        for cancelled in [false, true] {
            assert_eq!(
                file_operation_terminal_state(cancelled, &result, true),
                OperationState::PartiallyCompleted,
            );
        }
        assert_eq!(
            file_operation_terminal_state(false, &result, false),
            OperationState::Completed,
        );
    }

    #[test]
    fn file_operations_use_network_resource_when_either_endpoint_is_unc() {
        let local = OperationItem::pending(
            Some(PathBuf::from(r"C:\source.txt")),
            Some(PathBuf::from(r"D:\target.txt")),
        );
        let to_network = OperationItem::pending(
            Some(PathBuf::from(r"C:\source.txt")),
            Some(PathBuf::from(r"\\server\share\target.txt")),
        );
        let from_network = OperationItem::pending(
            Some(PathBuf::from(r"\\server\share\source.txt")),
            Some(PathBuf::from(r"C:\target.txt")),
        );

        assert_eq!(operation_resource(&[local]), OperationResource::Local);
        assert_eq!(
            operation_resource(&[to_network]),
            OperationResource::Network
        );
        assert_eq!(
            operation_resource(&[from_network]),
            OperationResource::Network
        );
    }
    #[test]
    fn file_operation_directories_cover_delete_and_create_parents() {
        let deleted = OperationItem::pending(Some(PathBuf::from(r"C:\source\old.txt")), None);
        let created = OperationItem::pending(None, Some(PathBuf::from(r"C:\target\New folder")));
        assert_eq!(
            operation_directories(FileOperationKind::RecycleDelete, &[deleted]),
            HashSet::from([PathBuf::from(r"C:\source")])
        );
        assert_eq!(
            operation_directories(FileOperationKind::CreateFolder, &[created]),
            HashSet::from([PathBuf::from(r"C:\target")])
        );
    }
    #[test]
    fn network_operations_do_not_wait_for_local_directory_watchers() {
        let item = OperationItem::pending(Some(PathBuf::from(r"\\server\share\old.txt")), None);
        assert!(
            running_operation_directories(FileOperationKind::PermanentDelete, &[item]).is_empty()
        );
    }
}
