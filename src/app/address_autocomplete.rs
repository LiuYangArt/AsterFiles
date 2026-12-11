use super::*;
use std::path::{Path, PathBuf};

const MAX_COMPLETION_SCAN: usize = 512;
const MAX_COMPLETION_RESULTS: usize = 8;

const COMMON_ENV_VARS: &[&str] = &[
    "%USERPROFILE%",
    "%APPDATA%",
    "%LOCALAPPDATA%",
    "%TEMP%",
    "%PROGRAMFILES%",
    "%SYSTEMROOT%",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AddressAutocompleteCandidate {
    pub label: String,
    pub path_display: String,
}

#[derive(Default)]
pub(crate) struct AddressAutocompleteState {
    pub generation: u64,
    pub tab_id: Option<TabId>,
    pub input: String,
    pub cancel: Option<Arc<AtomicBool>>,
    pub items: Vec<AddressAutocompleteCandidate>,
    pub selected: Option<usize>,
}

impl AddressAutocompleteState {
    pub fn clear(&mut self) -> bool {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        let had_items = !self.items.is_empty() || self.selected.is_some();
        self.generation = self.generation.wrapping_add(1);
        self.tab_id = None;
        self.input.clear();
        self.items.clear();
        self.selected = None;
        had_items
    }

    pub fn move_selection(&mut self, delta: i32) -> i32 {
        let len = self.items.len();
        if len == 0 || delta == 0 {
            self.selected = None;
            return -1;
        }
        let next = match self.selected {
            None => {
                if delta > 0 {
                    0
                } else {
                    len - 1
                }
            }
            Some(current) => (current as isize + delta as isize).rem_euclid(len as isize) as usize,
        };
        self.selected = Some(next);
        next as i32
    }

    pub fn selected_or_first(&self) -> Option<&AddressAutocompleteCandidate> {
        self.selected
            .and_then(|index| self.items.get(index))
            .or_else(|| self.items.first())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompletionQuery {
    EnvPrefix(String),
    Directory {
        parent: PathBuf,
        leaf_prefix: String,
    },
    None,
}

pub(crate) fn parse_completion_query(input: &str) -> CompletionQuery {
    let trimmed = input.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(trimmed);
    if unquoted.is_empty() {
        return CompletionQuery::None;
    }
    // Incomplete %ENV prefix without a closing '%' -> offer common Windows env vars without disk I/O.
    if unquoted.starts_with('%') && !unquoted[1..].contains('%') {
        return CompletionQuery::EnvPrefix(unquoted.to_ascii_uppercase());
    }
    let normalized = platform::windows::address_path::normalize_address_path(unquoted);
    if normalized.as_os_str().is_empty() || is_bare_unc_server(&normalized) {
        return CompletionQuery::None;
    }
    let ends_with_sep = unquoted.ends_with('\\') || unquoted.ends_with('/');
    let exact_shorthand = unquoted == "~"
        || (unquoted.starts_with('%')
            && unquoted.ends_with('%')
            && !normalized.to_string_lossy().contains('%'));
    if ends_with_sep || exact_shorthand {
        if is_bare_unc_server(&normalized) {
            return CompletionQuery::None;
        }
        return CompletionQuery::Directory {
            parent: normalized,
            leaf_prefix: String::new(),
        };
    }
    let Some(parent) = normalized
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    else {
        return CompletionQuery::Directory {
            parent: normalized,
            leaf_prefix: String::new(),
        };
    };
    if is_bare_unc_server(parent) {
        return CompletionQuery::None;
    }
    let leaf_prefix = normalized
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    CompletionQuery::Directory {
        parent: parent.to_path_buf(),
        leaf_prefix,
    }
}

fn is_bare_unc_server(path: &Path) -> bool {
    let text = path.to_string_lossy();
    if !text.starts_with(r"\\") {
        return false;
    }
    let rest = text.trim_start_matches('\\');
    if rest.is_empty() {
        return true;
    }
    let mut parts = rest.split('\\').filter(|part| !part.is_empty());
    let server = parts.next();
    let share = parts.next();
    server.is_some() && share.is_none()
}

pub(crate) fn env_var_completions(prefix_upper: &str) -> Vec<AddressAutocompleteCandidate> {
    COMMON_ENV_VARS
        .iter()
        .filter(|candidate| candidate.starts_with(prefix_upper))
        .filter_map(|candidate| {
            let expanded = platform::windows::address_path::normalize_address_path(candidate);
            let display = display_path(&expanded);
            if display.is_empty() || display.contains('%') {
                return None;
            }
            Some(AddressAutocompleteCandidate {
                label: (*candidate).to_owned(),
                path_display: display,
            })
        })
        .take(MAX_COMPLETION_RESULTS)
        .collect()
}

pub(crate) fn compute_subdirectory_completions(
    parent: &Path,
    leaf_prefix: &str,
    cancel: &AtomicBool,
    limit: usize,
) -> Vec<AddressAutocompleteCandidate> {
    if cancel.load(Ordering::Relaxed) || parent.as_os_str().is_empty() || is_bare_unc_server(parent)
    {
        return Vec::new();
    }
    let Ok(read_dir) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let needle = leaf_prefix.to_lowercase();
    let mut matches: Vec<(bool, String, AddressAutocompleteCandidate)> = Vec::new();
    for (scanned, entry) in read_dir.enumerate() {
        if scanned >= MAX_COMPLETION_SCAN || cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        let lower = name.to_lowercase();
        let is_prefix = needle.is_empty() || lower.starts_with(&needle);
        if !is_prefix && !lower.contains(&needle) {
            continue;
        }
        let path = entry.path();
        let path_display = display_path(&path);
        matches.push((
            !is_prefix,
            lower,
            AddressAutocompleteCandidate {
                label: name,
                path_display,
            },
        ));
    }
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    matches.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    matches
        .into_iter()
        .take(limit)
        .map(|(_, _, candidate)| candidate)
        .collect()
}

pub(crate) fn clear_window_completions(ui: Option<&AppWindow>, state: &WindowSessions) {
    if let Ok(mut app) = state.lock()
        && let Some(entry) = app.address_autocomplete.get_mut(&state.window_id)
    {
        entry.clear();
    }
    if let Some(ui) = ui {
        ui.set_address_completions(ModelRc::new(VecModel::default()));
        ui.set_address_completion_index(-1);
    }
}

pub(crate) fn project_window_completions(ui: &AppWindow, app: &AppState, window_id: WindowId) {
    let Some(entry) = app.address_autocomplete.get(&window_id) else {
        ui.set_address_completions(ModelRc::new(VecModel::default()));
        ui.set_address_completion_index(-1);
        return;
    };
    let rows = entry
        .items
        .iter()
        .map(|item| AddressCompletionRow {
            label: item.label.clone().into(),
            path: item.path_display.clone().into(),
        })
        .collect::<Vec<_>>();
    ui.set_address_completions(ModelRc::new(VecModel::from(rows)));
    ui.set_address_completion_index(entry.selected.map_or(-1, |idx| idx as i32));
}

pub(crate) fn schedule_completion(
    ui: Option<&AppWindow>,
    state: &WindowSessions,
    weak: slint::Weak<AppWindow>,
    tab_id: TabId,
    input: String,
) {
    let query = parse_completion_query(&input);
    match query {
        CompletionQuery::None => {
            clear_window_completions(ui, state);
        }
        CompletionQuery::EnvPrefix(prefix) => {
            let items = env_var_completions(&prefix);
            if let Ok(mut app) = state.lock() {
                let entry = app.address_autocomplete.entry(state.window_id).or_default();
                entry.clear();
                entry.tab_id = Some(tab_id);
                entry.input = input;
                entry.items = items;
                if let Some(ui) = ui {
                    project_window_completions(ui, &app, state.window_id);
                }
            }
        }
        CompletionQuery::Directory {
            parent,
            leaf_prefix,
        } => {
            let (generation, cancel) = {
                let Ok(mut app) = state.lock() else {
                    return;
                };
                let entry = app.address_autocomplete.entry(state.window_id).or_default();
                if let Some(previous) = entry.cancel.take() {
                    previous.store(true, Ordering::Relaxed);
                }
                entry.generation = entry.generation.wrapping_add(1);
                entry.tab_id = Some(tab_id);
                entry.input = input.clone();
                entry.selected = None;
                let cancel = Arc::new(AtomicBool::new(false));
                entry.cancel = Some(cancel.clone());
                (entry.generation, cancel)
            };
            let state_bg = state.clone();
            let expected_input = input;
            let _ = thread::Builder::new()
                .name("address-autocomplete".into())
                .spawn(move || {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let items = compute_subdirectory_completions(
                        &parent,
                        &leaf_prefix,
                        &cancel,
                        MAX_COMPLETION_RESULTS,
                    );
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        let Ok(mut app) = state_bg.lock() else {
                            return;
                        };
                        let still_valid = app.window(state_bg.window_id).is_some_and(|window| {
                            window.active_tab == tab_id
                                && window.tabs.get(&tab_id).is_some_and(|tab| {
                                    tab.address_editing && tab.address_input == expected_input
                                })
                        });
                        if !still_valid {
                            return;
                        }
                        let Some(entry) = app.address_autocomplete.get_mut(&state_bg.window_id)
                        else {
                            return;
                        };
                        if entry.generation != generation {
                            return;
                        }
                        entry.items = items;
                        entry.selected = None;
                        project_window_completions(&ui, &app, state_bg.window_id);
                    });
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_207_subdirectory_completions_filter_sort_and_respect_cancellation() {
        let root = std::env::temp_dir().join(format!(
            "asterfiles-issue-207-complete-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Alpha")).unwrap();
        std::fs::create_dir_all(root.join("alpine")).unwrap();
        std::fs::create_dir_all(root.join("my_alp")).unwrap();
        std::fs::create_dir_all(root.join("Beta")).unwrap();
        std::fs::write(root.join("alpha.txt"), b"not a directory").unwrap();

        let cancel = AtomicBool::new(false);
        let items = compute_subdirectory_completions(&root, "alp", &cancel, 8);
        let labels = items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, vec!["Alpha", "alpine", "my_alp"]);

        // Cancelled completion immediately yields empty results
        cancel.store(true, Ordering::Relaxed);
        let cancelled = compute_subdirectory_completions(&root, "alp", &cancel, 8);
        assert!(cancelled.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn issue_207_env_var_and_unc_completion_queries_behave_safely() {
        assert_eq!(
            parse_completion_query("%ap"),
            CompletionQuery::EnvPrefix("%AP".to_owned())
        );
        let env_items = env_var_completions("%AP");
        assert!(
            env_items.iter().any(|item| item.label == "%APPDATA%"),
            "expected %APPDATA% in env completions: {env_items:?}"
        );
        assert_eq!(parse_completion_query(r"\\server"), CompletionQuery::None);
        assert_eq!(parse_completion_query(r"\\server\"), CompletionQuery::None);
    }
}
