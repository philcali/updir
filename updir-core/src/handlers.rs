use crate::{
    error::{AppError, Result},
    file_manager::{self, DirectoryEntry},
    upload::{self, stream_file_for_download},
};
use axum::{
    body::Bytes as AxumBytes,
    extract::{Json as AxumJson, Path as AxumPath, Query, State},
    routing::{delete, get, post, put},
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Application state shared across handlers
#[derive(Clone, Debug)]
pub struct AppState {
    pub base_path: PathBuf,
    pub max_upload_size: u64,
    /// When true, directory listings are disabled and directories return 404.
    pub no_listings: bool,
}

impl AppState {
    pub fn new(base_path: PathBuf, max_upload_size: u64, no_listings: bool) -> Self {
        Self {
            base_path,
            max_upload_size,
            no_listings,
        }
    }
}

/// Query parameters for rename operations
#[derive(Debug, serde::Deserialize)]
pub struct RenameQuery {
    pub new_name: Option<String>,
    pub new_path: Option<String>,
}

/// GET / - Serve index or directory listing
pub async fn get_index(State(state): State<Arc<AppState>>) -> Result<axum::response::Response> {
    let index_path = state.base_path.join("index.html");

    let is_index_file = tokio::fs::metadata(&index_path)
        .await
        .map(|m| m.is_file())
        .unwrap_or(false);

    if is_index_file {
        stream_file_for_download(&index_path).await
    } else if state.no_listings {
        Err(AppError::NotFound("index".to_string().into()))
    } else {
        serve_directory(&state.base_path, &state.base_path).await
    }
}

/// GET /*path - Serve static file or directory listing
pub async fn get_static_file(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
) -> Result<axum::response::Response> {
    let sanitized_path = crate::file_manager::validate_path(&state.base_path, &path).await?;

    match tokio::fs::metadata(&sanitized_path).await {
        Ok(metadata) if metadata.is_dir() => {
            if state.no_listings {
                return Err(AppError::NotFound(path.into()));
            }
            serve_directory(&state.base_path, &sanitized_path).await
        }
        Ok(metadata) if metadata.is_file() => stream_file_for_download(&sanitized_path).await,
        _ => Err(AppError::NotFound(path.into())),
    }
}

/// Serve a directory as an HTML page.
///
/// `base` is the served root and `dir_path` is the directory being listed
/// (a sub-path of `base`). Both are needed so the generated page can build
/// correct request URLs relative to the served root.
pub async fn serve_directory(base: &Path, dir_path: &Path) -> Result<axum::response::Response> {
    let entries = file_manager::list_directory(dir_path).await?;

    let html = build_directory_html(&entries, base, dir_path);

    // Build response - Response::builder().body() returns Result<Response, Error>
    // We need to map the error or use unwrap_or_else
    axum::response::Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .body(axum::body::Body::from(html))
        .map_err(|e| AppError::Http(e.to_string()))
}

/// Build HTML for directory listing
fn build_directory_html(entries: &[DirectoryEntry], base: &Path, current_dir: &Path) -> String {
    let mut html = String::new();

    html.push_str(r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>Directory listing</title>
    <style>
        body { font-family: system-ui, -apple-system, sans-serif; max-width: 900px; margin: 0 auto; padding: 20px; }
        h1 { margin-bottom: 20px; }
        table { width: 100%; border-collapse: collapse; }
        th, td { padding: 10px; text-align: left; border-bottom: 1px solid #eee; }
        th { position: sticky; top: 0; background: white; }
        a { color: #2563eb; text-decoration: none; }
        a:hover { text-decoration: underline; }
        .dir-name { font-weight: bold; color: #1e40af; }
        .file-size { color: #6b7280; }
        .delete-btn {
            background: #ef4444;
            color: white;
            border: none;
            padding: 5px 10px;
            border-radius: 4px;
            cursor: pointer;
            font-size: 12px;
        }
        .delete-btn:hover { background: #dc2626; }
        .upload-form { margin-top: 20px; padding: 15px; background: #f3f4f6; border-radius: 8px; }
        .upload-form input[type="file"] { display: block; width: 100%; margin: 10px 0; }
        .upload-form button { background: #2563eb; color: white; border: none; padding: 10px 20px; border-radius: 4px; cursor: pointer; }
        .upload-form button:hover { background: #1d4ed8; }
    </style>
</head>
<body>
    <h1>Directory listing</h1>"#);

    // Upload form
    html.push_str(
        r#"
    <div class="upload-form">
        <form id="uploadForm" enctype="multipart/form-data">
            <input type="file" name="file" required>
            <button type="submit">Upload</button>
        </form>
        <p id="uploadStatus" style="margin-top: 10px;"></p>
    </div>"#,
    );

    if !entries.is_empty() {
        html.push_str(
            r#"<table><thead><tr>
            <th>Name</th>
            <th>Type</th>
            <th>Size</th>
            <th>Modified</th>
            <th>Actions</th>
        </tr></thead><tbody>"#,
        );

        for entry in entries {
            // Escape for safe interpolation into HTML attributes and text.
            let safe_name = html_escape(&entry.name);
            let display_name = if entry.is_dir {
                format!("{}/", safe_name)
            } else {
                safe_name.clone()
            };

            let file_size = entry.size.map_or_else(|| "-".to_string(), format_bytes);
            let modified_str = entry.modified.map_or_else(
                || "-".to_string(),
                |t| format_duration(t.elapsed().unwrap_or_default()),
            );

            // The href is a *relative* link (just the entry name), so it
            // resolves correctly against whichever directory page is shown,
            // without needing to know the served root.
            let delete_cell = if entry.is_file {
                // The path is carried in a data attribute (HTML-escaped) and
                // read via the DOM in JS, so quotes/special chars in filenames
                // can neither break the markup nor inject script.
                format!(
                    r#"<button class="delete-btn" data-path="{path}" type="button">Delete</button>"#,
                    path = safe_name
                )
            } else {
                "-".to_string()
            };

            html.push_str(&format!(
                r#"<tr>
                    <td><a href="{name}">{name}</a></td>
                    <td>{type_}</td>
                    <td class="file-size">{size}</td>
                    <td>{modified}</td>
                    <td>
                        {delete_cell}
                    </td>
                </tr>"#,
                name = display_name,
                type_ = if entry.is_dir { "Directory" } else { "File" },
                size = file_size,
                modified = modified_str,
                delete_cell = delete_cell
            ));
        }

        html.push_str("</tbody></table>");
    }

    // JavaScript for file operations.
    //
    // BASE_PATH is the URL-reference prefix for the directory being listed,
    // relative to the served root: "" for the root, "/sub/dir" for a sub
    // directory. This is a *URL*, not a filesystem path.
    let rel = current_dir.strip_prefix(base).unwrap_or(current_dir);
    let rel_str = rel.to_string_lossy().to_string();
    let base_url = if rel_str.is_empty() {
        String::new()
    } else {
        format!("/{}", rel_str)
    };
    // Encode as a JSON string so it is always a valid, safely-escaped JS
    // string literal (handles quotes/backslashes in directory names).
    let base_path_json = serde_json::to_string(&base_url).unwrap_or_else(|_| "\"\"".to_string());

    html.push_str(&format!(
        r#"
    <script>
        const BASE_PATH = {base_path_json};

        document.querySelectorAll('.delete-btn').forEach(function (btn) {{
            btn.addEventListener('click', function () {{
                const path = this.dataset.path;
                if (!confirm("Are you sure you want to delete '" + path + "'?")) return;

                fetch(BASE_PATH + "/" + encodeURIComponent(path), {{ method: 'DELETE' }})
                    .then(function (response) {{
                        if (response.ok) {{
                            alert('File deleted successfully');
                            location.reload();
                        }} else {{
                            alert('Failed to delete file: ' + response.status);
                        }}
                    }})
                    .catch(function (err) {{
                        console.error('Delete error:', err);
                        alert('Error deleting file');
                    }});
            }});
        }});

        document.getElementById('uploadForm').addEventListener('submit', function (e) {{
            e.preventDefault();

            const fileInput = this.querySelector('input[type="file"]');
            const status = document.getElementById('uploadStatus');

            if (!fileInput.files.length) {{
                alert('Please select a file to upload');
                return;
            }}

            // Upload the file into the directory being viewed by POSTing the
            // raw body to "<BASE_PATH>/<filename>". This respects the chosen
            // directory (subdirectories included) instead of always writing to
            // the server root.
            const file = fileInput.files[0];
            status.textContent = 'Uploading...';
            const url = BASE_PATH + "/" + encodeURIComponent(file.name);

            fetch(url, {{ method: 'POST', body: file }})
                .then(function (response) {{
                    if (response.ok) {{
                        status.textContent = 'Upload successful!';
                        setTimeout(function () {{ location.reload(); }}, 1000);
                    }} else {{
                        response.text().then(function (err) {{
                            status.textContent = 'Upload failed: ' + err;
                        }});
                    }}
                }})
                .catch(function (err) {{
                    status.textContent = 'Error: ' + err.message;
                }});
        }});
    </script>
    "#,
        base_path_json = base_path_json
    ));

    html.push_str("</body></html>");
    html
}

/// Escape a string for safe interpolation into HTML text and attribute values.
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Helper to format bytes into human-readable string
fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit_index = 0;

    while size >= 1024.0 && unit_index < UNITS.len() - 1 {
        size /= 1024.0;
        unit_index += 1;
    }

    if unit_index == 0 {
        format!("{} {}", size as u64, UNITS[unit_index])
    } else {
        format!("{:.2} {}", size, UNITS[unit_index])
    }
}

/// Helper to format duration into human-readable string
fn format_duration(duration: std::time::Duration) -> String {
    let secs = duration.as_secs();
    if secs < 60 {
        format!("{}s ago", secs)
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

/// DELETE /*path - Delete a file
pub async fn delete_file(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
) -> Result<AxumJson<Value>> {
    let sanitized_path = crate::file_manager::validate_path(&state.base_path, &path).await?;

    let is_file = tokio::fs::metadata(&sanitized_path)
        .await
        .map(|m| m.is_file())
        .unwrap_or(false);
    if !is_file {
        return Err(crate::error::AppError::NotFound(sanitized_path));
    }

    file_manager::delete_file(&sanitized_path).await?;

    Ok(AxumJson(json!({
        "status": "success",
        "message": format!("File deleted: {}", path),
        "path": path
    })))
}

/// POST /upload - Upload a file via multipart form
pub async fn upload_file(
    State(state): State<Arc<AppState>>,
    multipart: axum::extract::Multipart,
) -> Result<AxumJson<Value>> {
    let config = upload::UploadConfig {
        max_size: state.max_upload_size,
    };
    let uploaded_files =
        upload::handle_multipart_upload(multipart, &state.base_path, &config).await?;

    Ok(AxumJson(json!({
        "status": "success",
        "message": format!("{} file(s) uploaded successfully", uploaded_files.len()),
        "files": uploaded_files.iter().map(|f| json!({
            "name": f.name,
            "size": f.size
        })).collect::<Vec<_>>()
    })))
}

/// POST /*path - Upload to a specific path (raw body)
pub async fn upload_to_path(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
    body: AxumBytes,
) -> Result<AxumJson<Value>> {
    let config = upload::UploadConfig {
        max_size: state.max_upload_size,
    };

    // Resolve the requested path within the base directory. This also works
    // when the target does not exist yet (it is the upload destination) and
    // guarantees it cannot escape the base directory.
    let destination = crate::file_manager::validate_path(&state.base_path, &path).await?;

    let dest_dir = destination
        .parent()
        .unwrap_or_else(|| state.base_path.as_path())
        .to_path_buf();
    let filename = destination
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| "upload.bin".to_string());

    // Create parent directories if they don't exist. Log the underlying error
    // server-side rather than echoing the raw OS error (which may include the
    // full filesystem path) back to the client.
    if let Err(e) = tokio::fs::create_dir_all(&dest_dir).await {
        tracing::error!("Failed to create directory {}: {e}", dest_dir.display());
        return Err(AppError::Io(e));
    }

    // Write into the requested subdirectory, not always the server root.
    upload::handle_raw_upload(body, Some(&filename), &dest_dir, &config).await?;

    Ok(AxumJson(json!({
        "status": "success",
        "message": format!("File uploaded: {}", path),
        "path": path
    })))
}

/// PUT/PATCH /*path - Rename or move a file
pub async fn rename_file(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
    query: Query<RenameQuery>,
) -> Result<AxumJson<Value>> {
    let from_path = crate::file_manager::validate_path(&state.base_path, &path).await?;

    if !tokio::fs::try_exists(&from_path).await.unwrap_or(false) {
        return Err(crate::error::AppError::NotFound(from_path));
    }

    // Determine destination path
    let to_path = if let Some(new_name) = query.new_name.clone() {
        // 'new_name' is a single filename within the source's directory.
        // Sanitize it to reject path separators / traversal, then join with the
        // (already-validated) parent so it stays within the base directory.
        let safe_name = crate::file_manager::sanitize_filename(&new_name)?;
        let parent = from_path.parent().ok_or_else(|| {
            AppError::UploadFailed("Cannot determine parent directory".to_string())
        })?;
        parent.join(safe_name)
    } else if let Some(new_path) = query.new_path.clone() {
        // 'new_path' is relative to the served root; validate it directly.
        crate::file_manager::validate_path(&state.base_path, &new_path).await?
    } else {
        return Err(AppError::UploadFailed(
            "Either 'new_name' or 'new_path' parameter is required".to_string(),
        ));
    };

    file_manager::rename_file(&from_path, &to_path).await?;

    Ok(AxumJson(json!({
        "status": "success",
        "message": format!("File moved from '{}' to '{}'", path, to_path.display()),
        "old_path": path,
        "new_path": to_path.to_string_lossy()
    })))
}

/// Route builder
pub fn build_routes() -> axum::Router<Arc<AppState>> {
    axum::Router::new()
        .route("/", axum::routing::get(get_index))
        .route("/upload", post(upload_file))
        .route("/{*path}", get(get_static_file))
        .route("/{*path}", delete(delete_file))
        .route("/{*path}", put(rename_file))
        .route("/{*path}", post(upload_to_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_path_is_empty_for_root_listing() {
        let base = PathBuf::from("/var/www");
        let html = build_directory_html(&[], &base, &base);
        assert!(
            html.contains(r#"const BASE_PATH = "";"#),
            "expected empty BASE_PATH for the root, got: {}",
            html
        );
    }

    #[test]
    fn base_path_is_url_relative_for_subdir_listing() {
        let base = PathBuf::from("/var/www");
        let sub = base.join("a").join("b");
        let html = build_directory_html(&[], &base, &sub);
        assert!(
            html.contains(r#"const BASE_PATH = "/a/b";"#),
            "expected '/a/b' BASE_PATH for the subdir, got: {}",
            html
        );
    }

    #[test]
    fn entry_names_are_html_escaped() {
        let base = PathBuf::from("/var/www");
        let entries = vec![DirectoryEntry {
            name: "<b onclick=x>evil</b>".to_string(),
            path: base.join("evil"),
            is_dir: false,
            is_file: true,
            size: Some(5),
            modified: None,
        }];
        let html = build_directory_html(&entries, &base, &base);

        // The name must be escaped both in the link and the data attribute so
        // it cannot inject markup or break the delete handler.
        assert!(
            html.contains(r#"data-path="&lt;b onclick=x&gt;evil&lt;/b&gt;""#),
            "name should be HTML-escaped in data-path, got: {}",
            html
        );
        assert!(
            !html.contains("<b onclick=x>"),
            "raw HTML in an entry name would be XSS, got: {}",
            html
        );
    }
}
