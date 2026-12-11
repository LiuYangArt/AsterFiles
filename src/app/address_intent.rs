use crate::domain::{AddressMode, SearchScope, TabSession};
use crate::i18n::Texts;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddressIntent {
    None,
    NavigatePath,
    SearchDirectory,
    SearchGlobal,
}

pub(crate) fn looks_like_filesystem_path(input: &str) -> bool {
    let trimmed = input.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(trimmed);
    if unquoted.is_empty() {
        return false;
    }
    if unquoted == "~" || unquoted.starts_with("~/") || unquoted.starts_with("~\\") {
        return true;
    }
    if unquoted.starts_with("\\\\") || unquoted.starts_with("//") {
        return true;
    }
    if unquoted.starts_with('%') {
        return true;
    }
    let bytes = unquoted.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || matches!(bytes[2], b'\\' | b'/'))
}

pub(crate) fn classify_address_intent(tab: &TabSession) -> AddressIntent {
    if !tab.address_editing || tab.address_input.trim().is_empty() {
        return AddressIntent::None;
    }
    match tab.address_mode {
        AddressMode::Smart => match &tab.search_scope {
            SearchScope::Directory(_) | SearchScope::Library { .. } => {
                if !tab.search_query.trim().is_empty() {
                    AddressIntent::SearchDirectory
                } else {
                    AddressIntent::NavigatePath
                }
            }
            SearchScope::Global => {
                if looks_like_filesystem_path(&tab.address_input) {
                    AddressIntent::NavigatePath
                } else {
                    AddressIntent::SearchGlobal
                }
            }
        },
        AddressMode::Normal => {
            if looks_like_filesystem_path(&tab.address_input) {
                AddressIntent::NavigatePath
            } else if matches!(tab.search_scope, SearchScope::Global) {
                AddressIntent::SearchGlobal
            } else {
                AddressIntent::SearchDirectory
            }
        }
    }
}

pub(crate) fn intent_kind_and_label(intent: AddressIntent, texts: Texts) -> (i32, &'static str) {
    match intent {
        AddressIntent::None => (0, ""),
        AddressIntent::NavigatePath => (1, texts.text_intent_navigate()),
        AddressIntent::SearchDirectory => (2, texts.text_intent_search_directory()),
        AddressIntent::SearchGlobal => (3, texts.text_intent_search_global()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::TabId;
    use std::path::PathBuf;

    #[test]
    fn issue_207_looks_like_filesystem_path_recognizes_drives_unc_tilde_and_env_vars() {
        for path in [
            "C:",
            r"C:\",
            "d:/Projects",
            r"\\server\share",
            "//server/share/docs",
            "~",
            "~/Documents",
            r"~\Downloads",
            "%APPDATA%",
            r"%USERPROFILE%\Desktop",
            "%AP",
            r#""C:\Program Files""#,
        ] {
            assert!(
                looks_like_filesystem_path(path),
                "expected filesystem path for {path:?}"
            );
        }
        for query in ["", "   ", "report", "*.png", "~other", "foo:bar", "a/b"] {
            assert!(
                !looks_like_filesystem_path(query),
                "expected non-path search query for {query:?}"
            );
        }
    }

    #[test]
    fn issue_207_classifies_navigate_directory_search_and_global_search_intents() {
        let mut tab = TabSession::new_at(
            TabId(1),
            crate::domain::NavigationLocation::Directory(PathBuf::from(r"C:\work")),
        );
        assert_eq!(classify_address_intent(&tab), AddressIntent::None);

        // Smart edit starts with current directory prefix + empty query -> NavigatePath
        tab.begin_smart_address_edit();
        assert_eq!(classify_address_intent(&tab), AddressIntent::NavigatePath);

        // Typing a query after current directory prefix -> SearchDirectory
        tab.update_address_input(r"C:\work report".to_owned());
        assert_eq!(
            classify_address_intent(&tab),
            AddressIntent::SearchDirectory
        );

        // Clearing prefix and typing a plain keyword -> SearchGlobal
        tab.update_address_input("invoice".to_owned());
        assert_eq!(classify_address_intent(&tab), AddressIntent::SearchGlobal);

        // Typing a path, ~, or %APPDATA% -> NavigatePath
        for candidate in [r"D:\Assets", "~/Documents", "%APPDATA%"] {
            tab.update_address_input(candidate.to_owned());
            assert_eq!(
                classify_address_intent(&tab),
                AddressIntent::NavigatePath,
                "expected NavigatePath for {candidate:?}"
            );
        }
    }
}
