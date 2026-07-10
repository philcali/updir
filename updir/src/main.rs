use axum::extract::DefaultBodyLimit;
use clap::Parser;
use std::path::PathBuf;
use std::sync::Arc;
use tower_http::limit::RequestBodyLimitLayer;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use updir_core::{build_routes, AppState};

#[derive(Parser, Debug)]
#[command(name = "updir")]
#[command(about = "A static file server with upload and management capabilities", long_about = None)]
struct Args {
    /// Directory to serve files from
    #[arg(short, long, default_value = ".")]
    dir: String,

    /// Port to listen on
    #[arg(short, long, default_value_t = 8080)]
    port: u16,

    /// Host to bind to
    #[arg(long, default_value = "0.0.0.0")]
    host: String,

    /// Disable directory listing (return 404 for directories)
    #[arg(long)]
    no_listings: bool,

    /// Enable CORS headers
    #[arg(long)]
    cors: bool,

    /// Maximum upload size in MB
    #[arg(long, default_value_t = 100)]
    max_upload_size: u64,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    // Setup logging
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let base_path = PathBuf::from(&args.dir);

    // Validate base path exists
    if !base_path.exists() {
        return Err(format!("Directory '{}' does not exist", args.dir).into());
    }

    if !base_path.is_dir() {
        return Err(format!("'{}' is not a directory", args.dir).into());
    }

    let base_path = std::fs::canonicalize(&base_path)?;

    info!("Serving directory: {}", base_path.display());
    info!(
        "Listening on {}:{}, max upload: {} MB",
        args.host, args.port, args.max_upload_size
    );

    // Create application state with upload size limit from CLI
    let max_upload_bytes = (args.max_upload_size * 1024 * 1024) as u64;
    let app_state = Arc::new(AppState::new(base_path, max_upload_bytes));

    // Build the router with middleware
    let max_upload_bytes = (args.max_upload_size * 1024 * 1024) as usize;

    let app = build_routes()
        .with_state(app_state)
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .layer(tower_http::compression::CompressionLayer::new())
        // Disable axum's default 2MB body limit (multipart uses with_limited_body which respects this)
        .layer(DefaultBodyLimit::disable())
        // Set body limit based on CLI flag via tower-http's RequestBodyLimitLayer
        .layer(RequestBodyLimitLayer::new(max_upload_bytes));

    let app = if args.cors {
        warn!("CORS is enabled - this may have security implications");
        app.layer(tower_http::cors::CorsLayer::permissive())
    } else {
        app
    };

    // Start the server
    let listener = tokio::net::TcpListener::bind(format!("{}:{}", args.host, args.port)).await?;

    axum::serve(listener, app).await?;

    Ok(())
}
