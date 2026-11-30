use crate::error::{AppError, Result};
use axum::extract::Multipart;
use std::path::{Path, PathBuf};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

/// Maximum upload size: 100MB by default
pub const MAX_UPLOAD_SIZE: u64 = 100 * 1024 * 1024;

/// Configuration for file uploads
#[derive(Clone, Debug)]
pub struct UploadConfig {
    pub max_size: u64,
}

impl Default for UploadConfig {
    fn default() -> Self {
        Self {
            max_size: MAX_UPLOAD_SIZE,
        }
    }
}

/// Handle a multipart form upload with streaming
pub async fn handle_multipart_upload(
    mut multipart: Multipart,
    base_path: &Path,
    config: &UploadConfig,
) -> Result<Vec<UploadedFile>> {
    let mut uploaded_files = Vec::new();

    while let Some(field) = multipart.next_field().await? {
        let filename = field.file_name().map(|f| f.to_string());

        // Only process if we have a filename (actual file upload)
        if let Some(filename) = filename {
            let sanitized_filename = crate::file_manager::sanitize_filename(&filename)?;

            let destination = base_path.join(&sanitized_filename);

            // Open file for writing
            let mut file = File::create(&destination).await?;

            // Stream chunks directly from the request stream to the file
            // This avoids buffering the entire file in memory
            let mut field_stream = field;
            let mut total_bytes: u64 = 0;

            while let Some(chunk) = field_stream.chunk().await? {
                let chunk_len = chunk.len() as u64;

                // Check size limit before writing
                if total_bytes + chunk_len > config.max_size {
                    drop(file);
                    let _ = tokio::fs::remove_file(&destination).await;
                    return Err(AppError::UploadFailed(format!(
                        "File exceeds maximum size of {} MB",
                        config.max_size / (1024 * 1024)
                    )));
                }

                file.write_all(&chunk).await?;
                total_bytes += chunk_len;
            }

            file.flush().await?;

            uploaded_files.push(UploadedFile {
                name: sanitized_filename,
                path: destination,
                size: total_bytes,
            });
        }
    }

    Ok(uploaded_files)
}

/// Handle raw body upload (for API clients sending binary data directly).
///
/// `dest_dir` is the fully-resolved directory the file should be written into;
/// the caller is responsible for having validated it stays within the served
/// root.
pub async fn handle_raw_upload(
    body: axum::body::Bytes,
    filename: Option<&str>,
    dest_dir: &Path,
    config: &UploadConfig,
) -> Result<UploadedFile> {
    use tokio::io::BufWriter;
    let filename = filename
        .map(|s| s.to_string())
        .or_else(|| {
            // Generate a UUID-based filename if none provided
            Some(format!("upload_{}.bin", uuid::Uuid::new_v4()))
        })
        .ok_or_else(|| AppError::UploadFailed("No filename provided".to_string()))?;

    let sanitized_filename = crate::file_manager::sanitize_filename(&filename)?;

    let destination = dest_dir.join(&sanitized_filename);

    if body.len() > config.max_size as usize {
        return Err(AppError::UploadFailed(format!(
            "File exceeds maximum size of {} MB",
            config.max_size / (1024 * 1024)
        )));
    }

    let mut file = BufWriter::new(File::create(&destination).await?);
    file.write_all(&body).await?;
    file.flush().await?;

    Ok(UploadedFile {
        name: sanitized_filename,
        path: destination,
        size: body.len() as u64,
    })
}

/// Stream a large file for download
pub async fn stream_file_for_download(path: &Path) -> Result<axum::response::Response> {
    use tokio::fs::File;
    use tokio_util::io::ReaderStream;

    let metadata = crate::file_manager::get_file_metadata(path).await?;
    let file = File::open(path).await?;

    let stream = ReaderStream::new(file);
    let body = axum::body::Body::from_stream(stream);

    // Suggested download name (still offered when the browser downloads).
    let filename = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());

    // Build response without ? since ResponseBuilder::body returns a different error type
    axum::response::Response::builder()
        .header("Content-Type", get_content_type(path))
        .header("Content-Length", metadata.len().to_string())
        .header(
            "Content-Disposition",
            // "inline" (not "attachment") so renderable content such as
            // index.html, images, and text is displayed by the browser instead
            // of always being downloaded.
            format!(
                "inline; filename=\"{}\"",
                content_disposition_filename(&filename)
            ),
        )
        .body(body)
        .map_err(|e| AppError::Http(e.to_string()))
}

/// Return a filename that is safe to embed in a `Content-Disposition` header
/// value (a bare token between quotes). Strips the quote and backslash
/// characters that would otherwise terminate or corrupt the header value.
fn content_disposition_filename(name: &str) -> String {
    name.replace(['\\', '"'], "")
}

/// Get MIME type based on file extension
pub fn get_content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "application/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("txt") => "text/plain; charset=utf-8",
        Some("md") => "text/markdown; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("webm") => "video/webm",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("tar") => "application/x-tar",
        Some("gz") => "application/gzip",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[derive(Debug)]
pub struct UploadedFile {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_manager::sanitize_filename;

    #[test]
    fn test_sanitize_filename() {
        assert!(sanitize_filename("file.txt").is_ok());
        assert!(sanitize_filename("my file.pdf").is_ok());
        assert!(sanitize_filename("../etc/passwd").is_err());
        assert!(sanitize_filename("/etc/passwd").is_err());
        assert!(sanitize_filename("").is_err());
    }

    #[test]
    fn test_get_content_type() {
        assert_eq!(
            get_content_type(Path::new("file.html")),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            get_content_type(Path::new("file.txt")),
            "text/plain; charset=utf-8"
        );
        assert_eq!(get_content_type(Path::new("file.pdf")), "application/pdf");
    }

    #[test]
    fn content_disposition_filename_strips_quotes_and_backslashes() {
        assert_eq!(content_disposition_filename("my file.txt"), "my file.txt");
        assert_eq!(content_disposition_filename("a\"b"), "ab");
        assert_eq!(content_disposition_filename("a\\b"), "ab");
    }

    #[tokio::test]
    async fn serves_content_inline_not_attachment() {
        let dir = std::env::temp_dir().join(format!("updir_inline_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("index.html");
        std::fs::write(&file, "<html></html>").unwrap();

        let response = stream_file_for_download(&file).await.unwrap();
        let disposition = response
            .headers()
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap();

        assert!(
            disposition.starts_with("inline"),
            "expected inline disposition, got: {disposition}"
        );
        assert!(disposition.contains("filename=\"index.html\""));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
