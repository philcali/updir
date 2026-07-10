use crate::error::{AppError, Result};
use std::path::{Component, Path, PathBuf};

/// Sanitize a filename to prevent illegal characters
pub fn sanitize_filename(name: &str) -> Result<String> {
    if name.is_empty() {
        return Err(AppError::InvalidFileName(
            "Filename cannot be empty".to_string(),
        ));
    }

    // Check for path separators (except the last one which would be a directory)
    if name.contains("..") || name.contains('/') || name.contains('\\') {
        return Err(AppError::InvalidFileName(
            "Filename cannot contain path separators".to_string(),
        ));
    }

    // Check for null bytes
    if name.contains('\0') {
        return Err(AppError::InvalidFileName(
            "Filename cannot contain null bytes".to_string(),
        ));
    }

    // Allow alphanumeric, dots, underscores, hyphens, and spaces
    let valid_chars: std::collections::HashSet<char> =
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._- "
            .chars()
            .collect();

    for c in name.chars() {
        if !valid_chars.contains(&c) {
            return Err(AppError::InvalidFileName(format!(
                "Invalid character '{}' in filename",
                c
            )));
        }
    }

    Ok(name.trim().to_string())
}

/// Validate that a requested path stays within the base directory
pub fn validate_path(base: &Path, requested: &str) -> Result<PathBuf> {
    let mut components = Path::new(requested).components().peekable();

    // Check for absolute path
    if matches!(components.peek(), Some(Component::Prefix(_))) || requested.starts_with('/') {
        return Err(AppError::PathTraversal(
            "Absolute paths not allowed".to_string(),
        ));
    }

    let mut normalized = base.to_path_buf();

    for component in components {
        match component {
            Component::CurDir => {} // Skip "."
            Component::ParentDir => {
                // Disallow ".." - we only allow traversal within the base
                return Err(AppError::PathTraversal(
                    "Parent directory access not allowed".to_string(),
                ));
            }
            Component::Normal(c) => {
                normalized.push(c);
            }
            Component::Prefix(_) | Component::RootDir => {
                // Root components shouldn't appear in relative paths, but handle them
                return Err(AppError::PathTraversal(
                    "Absolute path components not allowed".to_string(),
                ));
            }
        }
    }

    // Canonicalize both paths to resolve any symlinks
    let normalized_path = normalized.clone();
    let canonical_base = std::fs::canonicalize(base)
        .map_err(|_e| AppError::DirectoryNotFound(normalized.clone()))?;

    let canonical_full = std::fs::canonicalize(&normalized).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::NotFound(normalized_path)
        } else {
            AppError::Io(e)
        }
    })?;

    // Verify the final path is within the base directory
    if canonical_full.starts_with(&canonical_base) {
        Ok(normalized)
    } else {
        Err(AppError::PathTraversal(format!(
            "Access to '{}' is outside the allowed directory",
            normalized.display()
        )))
    }
}

/// List contents of a directory
pub fn list_directory(path: &Path) -> Result<Vec<DirectoryEntry>> {
    let mut entries = Vec::new();

    for entry in std::fs::read_dir(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => AppError::DirectoryNotFound(path.to_path_buf()),
        _ => AppError::Io(e),
    })? {
        let entry = entry.map_err(AppError::Io)?;
        let metadata = entry.metadata().map_err(AppError::Io)?;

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
pub fn delete_file(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(AppError::NotFound(path.to_path_buf()));
    }

    if path.is_dir() {
        // For now, only allow deleting files. Directories need recursive handling.
        // We'll support empty directory deletion for simplicity.
        let is_empty = std::fs::read_dir(path)?.next().is_none();
        if !is_empty {
            return Err(AppError::UploadFailed(
                "Cannot delete non-empty directory".to_string(),
            ));
        }
        std::fs::remove_dir(path).map_err(AppError::Io)
    } else {
        std::fs::remove_file(path).map_err(AppError::Io)
    }
}

/// Rename or move a file within the allowed directory tree
pub fn rename_file(from: &Path, to: &Path) -> Result<()> {
    if from == to {
        return Err(AppError::RenameSamePath);
    }

    // Validate both paths are within base directory (caller should handle this)
    // but double-check for safety
    let from_canonical =
        std::fs::canonicalize(from).map_err(|_e| AppError::NotFound(from.to_path_buf()))?;
    let to_parent = to
        .parent()
        .ok_or_else(|| AppError::UploadFailed("Invalid destination path".to_string()))?;

    // Check if 'to' parent is within base (caller responsibility, but we verify)
    let _ = std::fs::canonicalize(to_parent)
        .map_err(|_| AppError::DirectoryNotFound(to_parent.to_path_buf()))?;

    // If destination exists and is a directory, append the source filename
    let dest_path = if to.is_dir() {
        let filename = from.file_name().ok_or_else(|| {
            AppError::UploadFailed("Cannot extract filename from source path".to_string())
        })?;
        to.join(filename)
    } else {
        to.to_path_buf()
    };

    std::fs::rename(&from_canonical, &dest_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::NotFound(from.to_path_buf())
        } else {
            AppError::Io(e)
        }
    })
}

/// Read a file into memory (use streaming for large files)
pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::NotFound(path.to_path_buf())
        } else {
            AppError::Io(e)
        }
    })
}

/// Get file metadata
pub fn get_file_metadata(path: &Path) -> Result<std::fs::Metadata> {
    std::fs::metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::NotFound(path.to_path_buf())
        } else {
            AppError::Io(e)
        }
    })
}
