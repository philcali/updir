use axum::extract::multipart::MultipartError;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Json},
    BoxError,
};
use serde_json::json;
use std::path::PathBuf;

#[derive(thiserror::Error, Debug)]
pub enum AppError {
    #[error("Path traversal detected: {0}")]
    PathTraversal(String),

    #[error("File not found: {0}")]
    NotFound(PathBuf),

    #[error("Directory not found: {0}")]
    DirectoryNotFound(PathBuf),

    #[error("Invalid filename: {0}")]
    InvalidFileName(String),

    #[error("Upload failed: {0}")]
    UploadFailed(String),

    #[error("Rename failed: source and destination are the same")]
    RenameSamePath,

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("HTTP error: {0}")]
    Http(String),

    #[error("Multipart error: {0}")]
    Multipart(#[from] MultipartError),
}

impl From<BoxError> for AppError {
    fn from(e: BoxError) -> Self {
        AppError::Http(e.to_string())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> axum::response::Response {
        // The client only ever sees a safe, generic message. Raw OS / HTTP /
        // multipart error strings can leak filesystem paths, library versions,
        // or other internals, so the real detail is logged server-side instead
        // of being echoed back.
        let (status, message) = match &self {
            AppError::PathTraversal(_) => (
                StatusCode::BAD_REQUEST,
                "Path traversal detected - access denied".to_string(),
            ),
            AppError::NotFound(_) => (StatusCode::NOT_FOUND, "File not found".to_string()),
            AppError::DirectoryNotFound(_) => {
                (StatusCode::NOT_FOUND, "Directory not found".to_string())
            }
            AppError::InvalidFileName(_) => (
                StatusCode::BAD_REQUEST,
                "Invalid filename - contains illegal characters".to_string(),
            ),
            AppError::UploadFailed(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            AppError::RenameSamePath => (
                StatusCode::BAD_REQUEST,
                "Source and destination are same".to_string(),
            ),
            AppError::Io(e) => {
                tracing::error!("I/O error: {e}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error".to_string(),
                )
            }
            AppError::Http(msg) => {
                tracing::error!("HTTP error: {msg}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error".to_string(),
                )
            }
            AppError::Multipart(e) => {
                tracing::error!("Multipart error: {e}");
                (StatusCode::BAD_REQUEST, "Malformed request".to_string())
            }
        };

        (
            status,
            Json(json!({
                "error": message,
                "status_code": status.as_u16() as u32
            })),
        )
            .into_response()
    }
}

pub type Result<T> = std::result::Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    #[tokio::test]
    async fn io_error_does_not_leak_details_to_client() {
        let err = AppError::Io(std::io::Error::other("secret detail: /etc/passwd"));
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("Internal server error"));
        assert!(!text.contains("secret detail"), "leaked: {text}");
        assert!(!text.contains("/etc/passwd"), "leaked: {text}");
    }
}
