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
use std::path::PathBuf;
use std::sync::Arc;

/// Application state shared across handlers
#[derive(Clone, Debug)]
pub struct AppState {
    pub base_path: PathBuf,
    pub max_upload_size: u64,
}

impl AppState {
    pub fn new(base_path: PathBuf, max_upload_size: u64) -> Self {
        Self {
            base_path,
            max_upload_size,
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

    if index_path.exists() && index_path.is_file() {
        stream_file_for_download(&index_path).await
    } else {
        serve_directory(state.base_path.clone()).await
    }
}

/// GET /*path - Serve static file or directory listing
pub async fn get_static_file(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
) -> Result<axum::response::Response> {
    let sanitized_path = crate::file_manager::validate_path(&state.base_path, &path)?;

    if sanitized_path.is_dir() {
        serve_directory(sanitized_path).await
    } else if sanitized_path.is_file() {
        stream_file_for_download(&sanitized_path).await
    } else {
        Err(crate::error::AppError::NotFound(path.into()))
    }
}

/// Serve a directory as an HTML page
pub async fn serve_directory(dir_path: PathBuf) -> Result<axum::response::Response> {
    let entries = file_manager::list_directory(&dir_path)?;

    let html = build_directory_html(&entries, &dir_path);

    // Build response - Response::builder().body() returns Result<Response, Error>
    // We need to map the error or use unwrap_or_else
    axum::response::Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .body(axum::body::Body::from(html))
        .map_err(|e| AppError::Http(e.to_string()))
}

/// Build HTML for directory listing
fn build_directory_html(entries: &[DirectoryEntry], current_dir: &PathBuf) -> String {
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
            let display_name = if entry.is_dir {
                format!("{}/", entry.name)
            } else {
                entry.name.clone()
            };

            let file_size = entry
                .size
                .map_or_else(|| "-".to_string(), |s| format_bytes(s));
            let modified_str = entry.modified.map_or_else(
                || "-".to_string(),
                |t| format_duration(t.elapsed().unwrap_or_default()),
            );

            html.push_str(&format!(
                r#"<tr>
                    <td><a href="{path}">{name}</a></td>
                    <td>{type_}</td>
                    <td class="file-size">{size}</td>
                    <td>{modified}</td>
                    <td>
                        {delete_btn}
                    </td>
                </tr>"#,
                path = entry.name,
                name = display_name,
                type_ = if entry.is_dir { "Directory" } else { "File" },
                size = file_size,
                modified = modified_str,
                delete_btn = if entry.is_file {
                    format!(
                        r#"<button class="delete-btn" onclick="deleteFile('{}')">Delete</button>"#,
                        entry.name
                    )
                } else {
                    "-".to_string()
                }
            ));
        }

        html.push_str("</tbody></table>");
    }

    // JavaScript for file operations
    let base_path_display = current_dir
        .strip_prefix(&std::env::current_dir().unwrap_or_default())
        .unwrap_or(current_dir)
        .to_string_lossy();
    html.push_str(&format!(r#"
    <script>
        const BASE_PATH = "{base_path}";

        async function deleteFile(path) {{
            if (!confirm("Are you sure you want to delete '" + path + "'?")) return;

            try {{
                const response = await fetch(BASE_PATH + "/" + path, {{ method: 'DELETE' }});
                if (response.ok) {{
                    alert('File deleted successfully');
                    location.reload();
                }} else {{
                    alert('Failed to delete file: ' + response.statusText);
                }}
            }} catch (err) {{
                console.error('Delete error:', err);
                alert('Error deleting file');
            }}
        }}

        document.getElementById('uploadForm').addEventListener('submit', async function(e) {{
            e.preventDefault();

            const fileInput = this.querySelector('input[type="file"]');
            const status = document.getElementById('uploadStatus');

            if (!fileInput.files.length) {{
                alert('Please select a file to upload');
                return;
            }}

            const formData = new FormData(this);
            status.textContent = 'Uploading...';

            try {{
                const response = await fetch(BASE_PATH + '/upload', {{ method: 'POST', body: formData }});
                if (response.ok) {{
                    status.textContent = 'Upload successful!';
                    setTimeout(() => location.reload(), 1000);
                }} else {{
                    const error = await response.text();
                    status.textContent = 'Upload failed: ' + error;
                }}
            }} catch (err) {{
                status.textContent = 'Error: ' + err.message;
            }}
        }});
    </script>
    "#, base_path = base_path_display));

    html.push_str("</body></html>");
    html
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
    let sanitized_path = crate::file_manager::validate_path(&state.base_path, &path)?;

    if !sanitized_path.is_file() {
        return Err(crate::error::AppError::NotFound(sanitized_path));
    }

    file_manager::delete_file(&sanitized_path)?;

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
        allowed_extensions: None,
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
    let filename = path.split('/').last().unwrap_or("upload.bin");
    let config = upload::UploadConfig {
        max_size: state.max_upload_size,
        allowed_extensions: None,
    };

    // For raw body uploads, we need to handle the directory structure
    let sanitized_path = crate::file_manager::validate_path(&state.base_path, &path)?;

    // Create parent directories if they don't exist
    if let Some(parent) = sanitized_path.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| {
            crate::error::AppError::UploadFailed(format!("Failed to create directories: {}", e))
        })?;
    }

    upload::handle_raw_upload(body, Some(filename), &state.base_path, &config).await?;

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
    let from_path = crate::file_manager::validate_path(&state.base_path, &path)?;

    if !from_path.exists() {
        return Err(crate::error::AppError::NotFound(from_path));
    }

    // Determine destination path
    let to_path = if let Some(new_name) = query.new_name.clone() {
        let parent = from_path.parent().ok_or_else(|| {
            crate::error::AppError::UploadFailed("Cannot determine parent directory".to_string())
        })?;
        parent.join(new_name)
    } else if let Some(new_path) = query.new_path.clone() {
        let new_full_path = state.base_path.join(&new_path);
        crate::file_manager::validate_path(&state.base_path, &new_full_path.to_string_lossy())?
    } else {
        return Err(crate::error::AppError::UploadFailed(
            "Either 'new_name' or 'new_path' parameter is required".to_string(),
        ));
    };

    file_manager::rename_file(&from_path, &to_path)?;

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
