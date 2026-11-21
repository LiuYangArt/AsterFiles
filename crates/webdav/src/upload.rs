//! Directory uploads create one level at a time, skip symlink loops, and commit files via temp PUT + MOVE.
use std::{
    collections::VecDeque,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use asterfiles_domain::{
    file_operations::ConflictAction, folder_size_scheduler::is_internal_cleanup_path,
};

use crate::{
    http::{self, Endpoint, Failure, UploadFinish},
    path::ResourcePath,
};

const VISITED_DIRECTORIES: usize = 100_000;

pub struct UploadProgress {
    pub bytes: u64,
    pub total_bytes: Option<u64>,
    pub current: String,
    pub files_completed: usize,
    pub skipped: usize,
}

#[allow(clippy::too_many_arguments)]
pub fn upload_tree(
    endpoint: &Endpoint,
    password: &str,
    local_source: &Path,
    destination_parent: &ResourcePath,
    cancel: &Arc<AtomicBool>,
    resolve_conflict: &mut dyn FnMut(&Path, &ResourcePath, bool) -> ConflictAction,
    on_temp_created: &mut dyn FnMut(&ResourcePath),
    on_progress: &mut dyn FnMut(UploadProgress),
) -> Result<UploadFinish, Failure> {
    let source_meta = std::fs::symlink_metadata(local_source).map_err(local_io_failure)?;
    if !source_meta.is_dir() || source_meta.file_type().is_symlink() {
        return Err(Failure::Protocol("not_a_directory"));
    }
    let name = local_source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(Failure::InvalidName)?;
    validate_upload_name(name)?;
    let requested_dest = destination_parent
        .join_child(name)
        .map_err(|_| Failure::InvalidName)?;
    let root_dest = match http::probe_exists(endpoint, password, &requested_dest, true, cancel)? {
        Some(existing) => match resolve_conflict(local_source, &requested_dest, true) {
            ConflictAction::Skip => {
                return Ok(UploadFinish {
                    path: requested_dest,
                    bytes: 0,
                });
            }
            ConflictAction::Replace => {
                if !existing.is_directory {
                    return Err(Failure::Conflict);
                }
                requested_dest
            }
            ConflictAction::KeepBoth => {
                let unique =
                    http::find_keep_both_remote(endpoint, password, &requested_dest, true, cancel)?;
                http::create_directory(endpoint, password, &unique, cancel)?;
                unique
            }
        },
        None => {
            http::create_directory(endpoint, password, &requested_dest, cancel)?;
            requested_dest
        }
    };

    let mut pending = VecDeque::from([(local_source.to_path_buf(), root_dest.clone())]);
    let mut visited = 1_usize;
    let mut uploaded_bytes = 0_u64;
    let mut files_completed = 0_usize;
    let mut skipped = 0_usize;
    let mut partial = Vec::new();

    while let Some((local_dir, remote_dir)) = pending.pop_front() {
        if cancel.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        let entries = match std::fs::read_dir(&local_dir) {
            Ok(entries) => entries,
            Err(error) => {
                partial.push(format!(
                    "{}:{}",
                    local_dir.display(),
                    local_io_failure(error).code()
                ));
                continue;
            }
        };
        for entry in entries {
            if cancel.load(Ordering::Acquire) {
                return Err(Failure::Cancelled);
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    partial.push(format!("read_dir:{}", local_io_failure(error).code()));
                    continue;
                }
            };
            let child_path = entry.path();
            if is_internal_cleanup_path(&child_path) {
                continue;
            }
            let child_meta = match std::fs::symlink_metadata(&child_path) {
                Ok(meta) => meta,
                Err(error) => {
                    partial.push(format!(
                        "{}:{}",
                        child_path.display(),
                        local_io_failure(error).code()
                    ));
                    continue;
                }
            };
            if child_meta.file_type().is_symlink() {
                continue;
            }
            let Some(child_name) = entry.file_name().to_str().map(str::to_owned) else {
                partial.push(format!("{}:invalid_name", child_path.display()));
                continue;
            };
            if validate_upload_name(&child_name).is_err() {
                partial.push(format!("{child_name}:invalid_name"));
                continue;
            }
            let Ok(child_remote) = remote_dir.join_child(&child_name) else {
                partial.push(format!("{child_name}:invalid_name"));
                continue;
            };
            if child_meta.is_dir() {
                if visited >= VISITED_DIRECTORIES {
                    return Err(Failure::Protocol("directory_limit"));
                }
                visited += 1;
                match ensure_remote_directory(
                    endpoint,
                    password,
                    &child_path,
                    &child_remote,
                    cancel,
                    resolve_conflict,
                ) {
                    Ok(Some(target_remote)) => {
                        pending.push_back((child_path, target_remote));
                    }
                    Ok(None) => {
                        skipped += 1;
                    }
                    Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                    Err(error) => {
                        partial.push(format!("{child_name}:{}", error.code()));
                    }
                }
                continue;
            }
            if !child_meta.is_file() {
                continue;
            }
            let before = uploaded_bytes;
            let upload_result = upload_single_with_conflict(
                endpoint,
                password,
                &child_path,
                &child_remote,
                cancel,
                resolve_conflict,
                on_temp_created,
                &mut |sent, _total| {
                    on_progress(UploadProgress {
                        bytes: before.saturating_add(sent),
                        total_bytes: None,
                        current: child_name.clone(),
                        files_completed,
                        skipped,
                    });
                },
            );
            match upload_result {
                Ok(Some(finish)) => {
                    uploaded_bytes = before.saturating_add(finish.bytes);
                    files_completed += 1;
                    on_progress(UploadProgress {
                        bytes: uploaded_bytes,
                        total_bytes: None,
                        current: child_name,
                        files_completed,
                        skipped,
                    });
                }
                Ok(None) => {
                    skipped += 1;
                    on_progress(UploadProgress {
                        bytes: uploaded_bytes,
                        total_bytes: None,
                        current: child_name,
                        files_completed,
                        skipped,
                    });
                }
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                Err(temp_error @ Failure::TempLeftover { .. }) => return Err(temp_error),
                Err(error) => {
                    partial.push(format!("{child_name}:{}", error.code()));
                }
            }
        }
    }

    if !partial.is_empty() {
        return Err(Failure::Incomplete(partial.join(";")));
    }
    Ok(UploadFinish {
        path: root_dest,
        bytes: uploaded_bytes,
    })
}

fn ensure_remote_directory(
    endpoint: &Endpoint,
    password: &str,
    local_dir: &Path,
    remote_dir: &ResourcePath,
    cancel: &Arc<AtomicBool>,
    resolve_conflict: &mut dyn FnMut(&Path, &ResourcePath, bool) -> ConflictAction,
) -> Result<Option<ResourcePath>, Failure> {
    match http::create_directory(endpoint, password, remote_dir, cancel) {
        Ok(()) => Ok(Some(remote_dir.clone())),
        Err(Failure::Conflict) => {
            let existing = http::probe_exists(endpoint, password, remote_dir, true, cancel)?;
            match resolve_conflict(local_dir, remote_dir, true) {
                ConflictAction::Skip => Ok(None),
                ConflictAction::Replace => {
                    if existing.is_some_and(|item| item.is_directory) {
                        Ok(Some(remote_dir.clone()))
                    } else {
                        Err(Failure::Conflict)
                    }
                }
                ConflictAction::KeepBoth => {
                    let unique =
                        http::find_keep_both_remote(endpoint, password, remote_dir, true, cancel)?;
                    http::create_directory(endpoint, password, &unique, cancel)?;
                    Ok(Some(unique))
                }
            }
        }
        Err(error) => Err(error),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn upload_single_with_conflict(
    endpoint: &Endpoint,
    password: &str,
    local_file: &Path,
    destination: &ResourcePath,
    cancel: &Arc<AtomicBool>,
    resolve_conflict: &mut dyn FnMut(&Path, &ResourcePath, bool) -> ConflictAction,
    on_temp_created: &mut dyn FnMut(&ResourcePath),
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<Option<UploadFinish>, Failure> {
    match http::upload_file(
        endpoint,
        password,
        local_file,
        destination,
        false,
        cancel,
        on_temp_created,
        on_progress,
    ) {
        Ok(finish) => Ok(Some(finish)),
        Err(Failure::Conflict) => match resolve_conflict(local_file, destination, false) {
            ConflictAction::Skip => Ok(None),
            ConflictAction::Replace => http::upload_file(
                endpoint,
                password,
                local_file,
                destination,
                true,
                cancel,
                on_temp_created,
                on_progress,
            )
            .map(Some),
            ConflictAction::KeepBoth => {
                let unique =
                    http::find_keep_both_remote(endpoint, password, destination, false, cancel)?;
                http::upload_file(
                    endpoint,
                    password,
                    local_file,
                    &unique,
                    false,
                    cancel,
                    on_temp_created,
                    on_progress,
                )
                .map(Some)
            }
        },
        Err(error) => Err(error),
    }
}

fn validate_upload_name(name: &str) -> Result<(), Failure> {
    asterfiles_domain::name_validation::validate_name(std::ffi::OsStr::new(name))
        .map_err(|_| Failure::InvalidName)
}

fn local_io_failure(error: std::io::Error) -> Failure {
    if error.kind() == std::io::ErrorKind::NotFound {
        Failure::NotFound
    } else if error.kind() == std::io::ErrorKind::PermissionDenied {
        Failure::Forbidden
    } else {
        Failure::Network
    }
}
