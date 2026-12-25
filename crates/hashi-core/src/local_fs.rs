use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use directories::UserDirs;

use crate::model::{format_permissions, FileEntry, HashiError, Result};

/// Returns the user's home directory, falling back to `.` if unavailable.
pub fn home_dir() -> PathBuf {
    UserDirs::new()
        .map(|u| u.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Formats a path for display, replacing the home directory prefix with `~`
/// and normalizing separators to forward slashes for consistent UI rendering.
pub fn display_path(path: &Path) -> String {
    let home = home_dir();
    let display = if let Ok(stripped) = path.strip_prefix(&home) {
        if stripped.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", stripped.to_string_lossy().replace('\\', "/"))
        }
    } else {
        path.to_string_lossy().replace('\\', "/")
    };

    if display.len() > 1 && !is_windows_drive_root(&display) {
        display.trim_end_matches('/').to_string()
    } else {
        display
    }
}

/// Expands a leading `~` or `~/` (or `~\`) to the user's home directory.
pub fn expand_path(path: &str) -> PathBuf {
    if path == "~" {
        return home_dir();
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(path)
}

/// Splits a local or remote path into `(label, full_path)` breadcrumb segments.
///
/// Examples:
/// - `~/Projekte/website` -> `[("~", "~"), ("Projekte", "~/Projekte"), ("website", "~/Projekte/website")]`
/// - `/var/www/html` -> `[("/", "/"), ("var", "/var"), ("www", "/var/www"), ("html", "/var/www/html")]`
/// - `C:\Users\dev\docs` -> `[("C:", "C:\\"), ("Users", "C:\\Users"), ("dev", "C:\\Users\\dev"), ("docs", "C:\\Users\\dev\\docs")]`
pub fn breadcrumb_segments(path: &str) -> Vec<(String, String)> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return vec![("/".to_string(), "/".to_string())];
    }

    // Home-relative path: ~ or ~/...
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        let mut segments = vec![("~".to_string(), "~".to_string())];
        let rest = trimmed
            .trim_start_matches('~')
            .trim_start_matches(['/', '\\']);
        let mut current = String::from("~");
        for part in rest.split(['/', '\\']).filter(|p| !p.is_empty()) {
            current.push('/');
            current.push_str(part);
            segments.push((part.to_string(), current.clone()));
        }
        return segments;
    }

    // Windows drive path: C:\... or C:/...
    if has_windows_drive_prefix(trimmed) {
        let drive = &trimmed[..2];
        let sep = if trimmed.contains('\\') { '\\' } else { '/' };
        let root = format!("{drive}{sep}");
        let mut segments = vec![(drive.to_string(), root.clone())];
        let rest = trimmed[2..].trim_start_matches(['/', '\\']);
        let mut current = drive.to_string();
        for part in rest.split(['/', '\\']).filter(|p| !p.is_empty()) {
            current.push(sep);
            current.push_str(part);
            segments.push((part.to_string(), current.clone()));
        }
        return segments;
    }

    // POSIX absolute path: /...
    if trimmed.starts_with('/') {
        let mut segments = vec![("/".to_string(), "/".to_string())];
        let mut current = String::new();
        for part in trimmed.split('/').filter(|p| !p.is_empty()) {
            current.push('/');
            current.push_str(part);
            segments.push((part.to_string(), current.clone()));
        }
        return segments;
    }

    // Fallback relative path
    let mut segments = Vec::new();
    let mut current = String::new();
    for part in trimmed.split(['/', '\\']).filter(|p| !p.is_empty()) {
        if !current.is_empty() {
            current.push('/');
        }
        current.push_str(part);
        segments.push((part.to_string(), current.clone()));
    }
    segments
}

/// Returns the parent path string for a local or remote path, or `None` if already at root.
pub fn parent_path(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "/" || trimmed == "~" {
        return None;
    }

    // Home-relative path
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        let rest = rest.trim_end_matches(['/', '\\']);
        if rest.is_empty() {
            return None;
        }
        return match rest.rfind(['/', '\\']) {
            Some(idx) => Some(format!("~/{}", rest[..idx].replace('\\', "/"))),
            None => Some("~".to_string()),
        };
    }

    // Windows drive path
    if has_windows_drive_prefix(trimmed) {
        let sep = if trimmed.contains('\\') { '\\' } else { '/' };
        let drive = &trimmed[..2];
        let rest = trimmed[2..].trim_matches(['/', '\\']);
        if rest.is_empty() {
            return None;
        }
        return match rest.rfind(['/', '\\']) {
            Some(idx) => Some(format!("{drive}{sep}{}", &rest[..idx])),
            None => Some(format!("{drive}{sep}")),
        };
    }

    // POSIX absolute path
    if trimmed.starts_with('/') {
        let stripped = trimmed.trim_end_matches('/');
        if stripped.is_empty() {
            return None;
        }
        return match stripped.rfind('/') {
            Some(0) => Some("/".to_string()),
            Some(idx) => Some(stripped[..idx].to_string()),
            None => None,
        };
    }

    let stripped = trimmed.trim_end_matches(['/', '\\']);
    stripped.rfind(['/', '\\']).map(|idx| stripped[..idx].to_string())
}

/// Whether a file name reported by a server is a single, ordinary path component.
///
/// Names come from the other side of the connection, so `../../.bashrc` or `/etc/passwd` must
/// never reach a local path join.
pub fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

/// Joins a server-supplied `name` to `dir`, refusing anything that would leave `dir`.
pub fn safe_join(dir: &Path, name: &str) -> Result<PathBuf> {
    let mut components = Path::new(name).components();
    let single = matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(part)), None) if part == name
    );
    // `:` starts a drive prefix or an alternate data stream on Windows.
    let platform_ok = !cfg!(windows) || !name.contains(['\\', ':']);
    if !is_plain_name(name) || !single || !platform_ok {
        return Err(HashiError::Protocol(format!("Unzulässiger Dateiname: {name:?}")));
    }
    Ok(dir.join(name))
}

/// Lists directory contents on the local filesystem.
pub fn list_dir(path: &Path) -> Result<Vec<FileEntry>> {
    let read_dir = std::fs::read_dir(path)?;
    let mut entries = Vec::new();

    for item in read_dir {
        let dir_entry = match item {
            Ok(e) => e,
            Err(_) => continue,
        };

        let name = dir_entry.file_name().to_string_lossy().to_string();
        let entry_path = dir_entry.path();
        let sym_meta = std::fs::symlink_metadata(&entry_path);
        let is_symlink = sym_meta
            .as_ref()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);

        // Follow symlinks when possible to know whether target is a directory / get its size.
        let meta = std::fs::metadata(&entry_path).or(sym_meta);
        let Ok(meta) = meta else {
            continue;
        };

        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let modified = meta.modified().ok().map(DateTime::<Utc>::from);

        let (mode, permissions) = extract_permissions(&meta, is_dir);

        entries.push(FileEntry {
            name,
            path: entry_path.to_string_lossy().to_string(),
            is_dir,
            is_symlink,
            size,
            modified,
            permissions,
            mode,
        });
    }

    Ok(entries)
}

/// Creates a directory (including any missing parent directories).
pub fn create_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path)?;
    Ok(())
}

/// Renames or moves a local file or directory.
pub fn rename(from: &Path, to: &Path) -> Result<()> {
    std::fs::rename(from, to)?;
    Ok(())
}

/// Deletes a local file or directory (recursively for directories).
pub fn delete_path(path: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(path).map_err(HashiError::Io)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        std::fs::remove_dir_all(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// Returns `(entry_count, total_file_bytes)` for a list of entries.
pub fn summarize_entries(entries: &[FileEntry]) -> (usize, u64) {
    let total_bytes = entries
        .iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.size)
        .sum();
    (entries.len(), total_bytes)
}

#[cfg(unix)]
fn extract_permissions(meta: &std::fs::Metadata, is_dir: bool) -> (Option<u32>, Option<String>) {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode() & 0o777;
    (Some(mode), Some(format_permissions(mode, is_dir)))
}

#[cfg(not(unix))]
fn extract_permissions(_meta: &std::fs::Metadata, _is_dir: bool) -> (Option<u32>, Option<String>) {
    let _ = format_permissions;
    (None, None)
}

fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_windows_drive_root(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() == 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_join_rejects_names_that_leave_the_directory() {
        let dir = Path::new("/home/user/downloads");
        assert_eq!(safe_join(dir, "a b.txt").unwrap(), dir.join("a b.txt"));
        assert_eq!(safe_join(dir, "..hidden").unwrap(), dir.join("..hidden"));
        for bad in ["", ".", "..", "../x", "../../.bashrc", "/etc/passwd", "a/b", "a/", "x\0y"] {
            assert!(safe_join(dir, bad).is_err(), "{bad:?} was accepted");
        }
    }
    use tempfile::TempDir;

    #[test]
    fn expand_and_display_home() {
        let home = home_dir();
        assert_eq!(expand_path("~"), home);
        assert_eq!(expand_path("~/Projekte/website"), home.join("Projekte/website"));
        assert_eq!(display_path(&home), "~");
        assert_eq!(
            display_path(&home.join("Projekte").join("website")),
            "~/Projekte/website"
        );
    }

    #[test]
    fn breadcrumbs_home_remote_and_windows() {
        assert_eq!(
            breadcrumb_segments("~/Projekte/website"),
            vec![
                ("~".into(), "~".into()),
                ("Projekte".into(), "~/Projekte".into()),
                ("website".into(), "~/Projekte/website".into()),
            ]
        );
        assert_eq!(
            breadcrumb_segments("/var/www/html"),
            vec![
                ("/".into(), "/".into()),
                ("var".into(), "/var".into()),
                ("www".into(), "/var/www".into()),
                ("html".into(), "/var/www/html".into()),
            ]
        );
        assert_eq!(
            breadcrumb_segments(r"C:\Users\dev\docs"),
            vec![
                ("C:".into(), r"C:\".into()),
                ("Users".into(), r"C:\Users".into()),
                ("dev".into(), r"C:\Users\dev".into()),
                ("docs".into(), r"C:\Users\dev\docs".into()),
            ]
        );
    }

    #[test]
    fn parent_paths() {
        assert_eq!(parent_path("/var/www/html"), Some("/var/www".into()));
        assert_eq!(parent_path("/var"), Some("/".into()));
        assert_eq!(parent_path("/"), None);
        assert_eq!(parent_path("~/Projekte/website"), Some("~/Projekte".into()));
        assert_eq!(parent_path("~/Projekte"), Some("~".into()));
        assert_eq!(parent_path("~"), None);
        assert_eq!(parent_path(r"C:\Users\dev"), Some(r"C:\Users".into()));
        assert_eq!(parent_path(r"C:\Users"), Some(r"C:\".into()));
        assert_eq!(parent_path(r"C:\"), None);
    }

    #[test]
    fn crud_and_list_dir() {
        let tmp = TempDir::new().unwrap();
        let sub = tmp.path().join("alpha");
        create_dir(&sub).unwrap();
        assert!(sub.is_dir());

        let file_a = tmp.path().join("hello.txt");
        std::fs::write(&file_a, b"hello world").unwrap();
        let file_b = tmp.path().join("renamed.txt");
        rename(&file_a, &file_b).unwrap();
        assert!(!file_a.exists());
        assert!(file_b.exists());

        let entries = list_dir(tmp.path()).unwrap();
        assert_eq!(entries.len(), 2);
        let (count, bytes) = summarize_entries(&entries);
        assert_eq!(count, 2);
        assert_eq!(bytes, 11);

        #[cfg(unix)]
        {
            let file_entry = entries.iter().find(|e| e.name == "renamed.txt").unwrap();
            assert!(file_entry.mode.is_some());
            assert!(file_entry.permissions.as_deref().unwrap().starts_with('-'));
        }

        delete_path(&sub).unwrap();
        delete_path(&file_b).unwrap();
        assert!(list_dir(tmp.path()).unwrap().is_empty());
    }
}
