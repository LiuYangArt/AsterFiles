use super::*;
use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TextPasteIntent {
    PathCandidate(PathBuf),
    PlainText,
}

pub(crate) fn classify_pasted_text(text: &str) -> TextPasteIntent {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.contains('\n') || trimmed.contains('\r')
    {
        return TextPasteIntent::PlainText;
    }
    if address_intent::looks_like_filesystem_path(trimmed) {
        let normalized = platform::windows::address_path::normalize_address_path(trimmed);
        if !normalized.as_os_str().is_empty() {
            return TextPasteIntent::PathCandidate(normalized);
        }
    }
    TextPasteIntent::PlainText
}

pub(crate) fn resolve_existing_directory(candidate: &Path) -> Option<PathBuf> {
    if candidate.is_dir() {
        return Some(candidate.to_path_buf());
    }
    if candidate.is_file() {
        return candidate
            .parent()
            .filter(|parent| parent.is_dir())
            .map(Path::to_path_buf);
    }
    None
}

pub(crate) fn unique_file_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for index in 2..=9_999 {
        let candidate = dir.join(format!("{stem} ({index}).{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}.{}", std::process::id(), ext))
}

pub(crate) fn write_pasted_file(
    dir: &Path,
    stem: &str,
    ext: &str,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    for attempt in 0..64 {
        let candidate = if attempt == 0 {
            unique_file_path(dir, stem, ext)
        } else {
            dir.join(format!("{stem} ({}).{ext}", attempt + 1))
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.flush()?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to allocate unique pasted file name",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_208_classifies_single_line_paths_vs_plain_text() {
        assert_eq!(
            classify_pasted_text(r"C:\Users\Demo"),
            TextPasteIntent::PathCandidate(PathBuf::from(r"C:\Users\Demo"))
        );
        assert_eq!(
            classify_pasted_text("  ~/Documents  "),
            TextPasteIntent::PathCandidate(
                platform::windows::address_path::normalize_address_path("~/Documents")
            )
        );
        assert_eq!(
            classify_pasted_text("hello world"),
            TextPasteIntent::PlainText
        );
        assert_eq!(
            classify_pasted_text("C:\\first\nC:\\second"),
            TextPasteIntent::PlainText
        );
    }

    #[test]
    fn issue_208_writes_unique_pasted_files_without_overwriting() {
        let root =
            std::env::temp_dir().join(format!("asterfiles-issue-208-paste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let first = write_pasted_file(&root, "Pasted text", "txt", b"one").unwrap();
        let second = write_pasted_file(&root, "Pasted text", "txt", b"two").unwrap();
        assert_eq!(first.file_name().unwrap(), "Pasted text.txt");
        assert_eq!(second.file_name().unwrap(), "Pasted text (2).txt");
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        assert_eq!(resolve_existing_directory(&root), Some(root.clone()));
        assert_eq!(resolve_existing_directory(&first), Some(root.clone()));

        let _ = std::fs::remove_dir_all(&root);
    }
}
