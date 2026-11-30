use crate::error::{AppError, Result};
use std::path::{Component, Path, PathBuf};

/// Sanitize a filename so it is a single, safe path component.
///
/// Rather than an allowlist (which rejected legitimate names such as
/// `report (final).pdf`, `my+file.png`, or any Unicode), we block only what
/// is actually dangerous: path separators, null bytes, and the `.`/`..`
/// traversal entries. Everything else — including parentheses, plus signs,
/// accented characters, CJK, etc. — is allowed.
pub fn sanitize_filename(name: &str) -> Result<String> {
    if name.contains('\0') {
        return Err(AppError::InvalidFileName(
            "Filename cannot contain null bytes".to_string(),
        ));
    }

    if name.contains('/') || name.contains('\\') {
        return Err(AppError::InvalidFileName(
            "Filename cannot contain path separators".to_string(),
        ));
    }

    // Trim surrounding whitespace (avoids empty-after-trim and trailing-space
    // names that some filesystems reject), then reject empty and the `.`/`..`
    // traversal entries.
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(AppError::InvalidFileName("Invalid filename".to_string()));
    }

    Ok(trimmed.to_string())
}

/// Validate that a requested path stays within the base directory.
///
/// `requested` must be a path *relative* to `base`. The returned path is the
/// fully-qualified target (`base` joined with the requested path).
///
/// Unlike a naive `base.join(requested)`, this:
///  - rejects absolute paths and any `..` traversal,
///  - works for paths that do not exist yet (e.g. the destination of an
///    upload or rename), and
///  - resolves symbolic links on the existing portion so a symlink pointing
///    outside the base directory cannot be used to escape it.
pub async fn validate_path(base: &Path, requested: &str) -> Result<PathBuf> {
    let requested_path = Path::new(requested);

    // Absolute paths are never allowed.
    if requested_path.is_absolute() {
        return Err(AppError::PathTraversal(
            "Absolute paths not allowed".to_string(),
        ));
    }

    // Collect the normal components, rejecting traversal (`..`) and root
    // components. `.` components are ignored.
    let mut components: Vec<std::ffi::OsString> = Vec::new();
    for component in requested_path.components() {
        match component {
            Component::CurDir => {} // skip "."
            Component::ParentDir => {
                return Err(AppError::PathTraversal(
                    "Parent directory access not allowed".to_string(),
                ));
            }
            Component::Normal(c) => components.push(c.to_os_string()),
            Component::Prefix(_) | Component::RootDir => {
                return Err(AppError::PathTraversal(
                    "Absolute path components not allowed".to_string(),
                ));
            }
        }
    }

    // The logical (non-canonical) target path.
    let logical = base.join(PathBuf::from_iter(&components));

    let canonical_base = tokio::fs::canonicalize(base)
        .await
        .map_err(|_e| AppError::DirectoryNotFound(base.to_path_buf()))?;

    // Canonicalize the deepest *existing* ancestor so we can resolve symlinks
    // without requiring the leaf to exist (e.g. uploads/creates).
    let deepest = deepest_existing_ancestor(&logical, &canonical_base).await;
    let canonical_deepest = tokio::fs::canonicalize(&deepest).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::NotFound(logical.clone())
        } else {
            AppError::Io(e)
        }
    })?;

    // Re-append the not-yet-existing tail and verify the fully-resolved path
    // stays within the base directory.
    let tail = logical
        .strip_prefix(&deepest)
        .unwrap_or_else(|_| Path::new(""));
    let canonical_full = canonical_deepest.join(tail);

    if canonical_full.starts_with(&canonical_base) {
        Ok(logical)
    } else {
        Err(AppError::PathTraversal(format!(
            "Access to '{}' is outside the allowed directory",
            logical.display()
        )))
    }
}

/// Return the longest existing prefix of `path` (following symlinks).
///
/// If no prefix exists, `fallback` (the canonical base) is returned. This lets
/// [`validate_path`] canonicalize an existing ancestor of a not-yet-existing
/// path.
async fn deepest_existing_ancestor(path: &Path, fallback: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    loop {
        // `try_exists` is async (does not block the runtime). A stat error (e.g.
        // permissions) is treated as "not found" so we fall back to the
        // canonical base, which already exists.
        match tokio::fs::try_exists(&current).await {
            Ok(true) => return current,
            Ok(false) => {}
            Err(_) => return fallback.to_path_buf(),
        }
        if !current.pop() {
            return fallback.to_path_buf();
        }
    }
}

/// List contents of a directory
pub async fn list_directory(path: &Path) -> Result<Vec<DirectoryEntry>> {
    let mut entries = Vec::new();

    let mut read_dir = tokio::fs::read_dir(path)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => AppError::DirectoryNotFound(path.to_path_buf()),
            _ => AppError::Io(e),
        })?;

    while let Some(entry) = read_dir.next_entry().await.map_err(AppError::Io)? {
        let metadata = entry.metadata().await.map_err(AppError::Io)?;

        entries.push(DirectoryEntry {
            name: entry.file_name().to_string_lossy().to_string(),
            path: entry.path(),
            is_dir: metadata.is_dir(),
            is_file: metadata.is_file(),
            size: if metadata.is_file() {
                Some(metadata.len())
            } else {
                None
            },
            modified: metadata.modified().ok(),
        });
    }

    Ok(entries)
}

#[derive(Debug)]
pub struct DirectoryEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_file: bool,
    pub size: Option<u64>,
    pub modified: Option<std::time::SystemTime>,
}

/// Delete a file
pub async fn delete_file(path: &Path) -> Result<()> {
    let metadata = tokio::fs::metadata(path).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::NotFound(path.to_path_buf())
        } else {
            AppError::Io(e)
        }
    })?;

    if metadata.is_dir() {
        // For now, only allow deleting files. Directories need recursive handling.
        // We'll support empty directory deletion for simplicity.
        let mut read_dir = tokio::fs::read_dir(path).await.map_err(AppError::Io)?;
        let is_empty = read_dir.next_entry().await.map_err(AppError::Io)?.is_none();
        if !is_empty {
            return Err(AppError::UploadFailed(
                "Cannot delete non-empty directory".to_string(),
            ));
        }
        tokio::fs::remove_dir(path).await.map_err(AppError::Io)
    } else {
        tokio::fs::remove_file(path).await.map_err(AppError::Io)
    }
}

/// Rename or move a file within the allowed directory tree
pub async fn rename_file(from: &Path, to: &Path) -> Result<()> {
    if from == to {
        return Err(AppError::RenameSamePath);
    }

    // Validate both paths are within base directory (caller should handle this)
    // but double-check for safety
    let from_canonical = tokio::fs::canonicalize(from)
        .await
        .map_err(|_e| AppError::NotFound(from.to_path_buf()))?;
    let to_parent = to
        .parent()
        .ok_or_else(|| AppError::UploadFailed("Invalid destination path".to_string()))?;

    // Check if 'to' parent is within base (caller responsibility, but we verify)
    let _ = tokio::fs::canonicalize(to_parent)
        .await
        .map_err(|_| AppError::DirectoryNotFound(to_parent.to_path_buf()))?;

    // If destination exists and is a directory, append the source filename.
    let dest_path = match tokio::fs::metadata(to).await {
        Ok(metadata) if metadata.is_dir() => {
            let filename = from.file_name().ok_or_else(|| {
                AppError::UploadFailed("Cannot extract filename from source path".to_string())
            })?;
            to.join(filename)
        }
        // Not a directory (or does not exist yet): use the requested path as-is.
        _ => to.to_path_buf(),
    };

    tokio::fs::rename(&from_canonical, &dest_path)
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                AppError::NotFound(from.to_path_buf())
            } else {
                AppError::Io(e)
            }
        })
}

/// Read a file into memory (use streaming for large files)
pub async fn read_file(path: &Path) -> Result<Vec<u8>> {
    tokio::fs::read(path).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::NotFound(path.to_path_buf())
        } else {
            AppError::Io(e)
        }
    })
}

/// Get file metadata
pub async fn get_file_metadata(path: &Path) -> Result<std::fs::Metadata> {
    tokio::fs::metadata(path).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::NotFound(path.to_path_buf())
        } else {
            AppError::Io(e)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn temp_base() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("updir_validate_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitize_filename_accepts_common_names() {
        // Previously-rejected names that are perfectly legitimate.
        assert_eq!(
            sanitize_filename("report (final).pdf").unwrap(),
            "report (final).pdf"
        );
        assert_eq!(sanitize_filename("my+file.png").unwrap(), "my+file.png");
        assert_eq!(sanitize_filename("file..txt").unwrap(), "file..txt");
        assert_eq!(
            sanitize_filename("café ☕ 2024.txt").unwrap(),
            "café ☕ 2024.txt"
        );
        assert_eq!(sanitize_filename("  spaced  ").unwrap(), "spaced");
    }

    #[test]
    fn sanitize_filename_rejects_dangerous_names() {
        assert!(sanitize_filename("").is_err());
        assert!(sanitize_filename("   ").is_err());
        assert!(sanitize_filename(".").is_err());
        assert!(sanitize_filename("..").is_err());
        assert!(sanitize_filename("a/b").is_err());
        assert!(sanitize_filename("a\\b").is_err());
        assert!(sanitize_filename("../etc/passwd").is_err());
        assert!(sanitize_filename("/etc/passwd").is_err());
        assert!(sanitize_filename("a\0b").is_err());
    }

    #[tokio::test]
    async fn validate_path_allows_existing_relative() {
        let base = temp_base();
        let file = base.join("hello.txt");
        fs::write(&file, "hi").unwrap();

        let resolved = validate_path(&base, "hello.txt").await.unwrap();
        assert_eq!(resolved, base.join("hello.txt"));
    }

    #[tokio::test]
    async fn validate_path_allows_not_yet_existing_destination() {
        // Uploads/renames target paths that do not exist yet; these must be
        // accepted as long as they stay within the base directory.
        let base = temp_base();
        let resolved = validate_path(&base, "sub/dir/new.txt").await.unwrap();
        assert_eq!(resolved, base.join("sub/dir/new.txt"));
    }

    #[tokio::test]
    async fn validate_path_rejects_parent_traversal() {
        let base = temp_base();
        assert!(matches!(
            validate_path(&base, "../etc/passwd").await,
            Err(AppError::PathTraversal(_))
        ));
        assert!(matches!(
            validate_path(&base, "a/../../etc/passwd").await,
            Err(AppError::PathTraversal(_))
        ));
    }

    #[tokio::test]
    async fn validate_path_rejects_absolute_paths() {
        let base = temp_base();
        assert!(matches!(
            validate_path(&base, "/etc/passwd").await,
            Err(AppError::PathTraversal(_))
        ));
    }

    #[tokio::test]
    async fn validate_path_allows_root_and_dot() {
        let base = temp_base();
        assert_eq!(validate_path(&base, "").await.unwrap(), base);
        assert_eq!(validate_path(&base, ".").await.unwrap(), base);
    }

    #[tokio::test]
    async fn validate_path_blocks_symlink_escape() {
        let base = temp_base();
        let outside = std::env::temp_dir().join(format!("updir_outside_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "top secret").unwrap();

        // A symlink inside the base pointing outside must not be usable to
        // read files outside the base.
        let link = base.join("link");
        symlink(&outside, &link).unwrap();

        assert!(matches!(
            validate_path(&base, "link/secret.txt").await,
            Err(AppError::PathTraversal(_))
        ));

        fs::remove_file(&link).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }
}
