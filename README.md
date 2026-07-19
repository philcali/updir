# updir

A static file server with upload and management capabilities. Built with Rust, Axum, and Tokio.

## Features

- Static file serving from a directory
- File uploads via multipart forms
- Configurable port and host
- CORS support
- Maximum upload size limits
- Directory listing (configurable)
- Structured logging with `tracing`

## Installation

### Prerequisites

- Rust 1.70+ (edition 2021)
- Cargo (comes with Rust)

### Build from Source

```bash
# Clone the repository
git clone <repository-url>
cd updir

# Build in release mode
cargo build --release

# Run tests
cargo test
```

## Usage

```
updir [OPTIONS]

Options:
  -d, --dir <DIR>           Directory to serve files from [default: .]
  -p, --port <PORT>         Port to listen on [default: 8080]
      --host <HOST>         Host to bind to [default: 0.0.0.0]
      --no-listings         Disable directory listing (return 404 for directories)
      --cors                Enable CORS headers
      --max-upload-size <MB> Maximum upload size in MB [default: 100]
  -h, --help                Print help information
  -V, --version             Print version information
```

### Examples

Start the server on the default port (8080) serving the current directory:

```bash
cargo run --release
```

Serve files from `/var/www` on port 3000:

```bash
cargo run --release -- --dir /var/www --port 3000
```

Enable CORS and disable directory listings:

```bash
cargo run --release -- --cors --no-listings
```

Set a custom upload limit (50 MB):

```bash
cargo run --release -- --max-upload-size 50
```

## Project Structure

- `updir/` - Main binary package with CLI and server setup
- `updir-core/` - Core library with handlers, file manager, and error types
- `src/main.rs` - Entry point with Axum routes and CLI parsing
- `src/handlers.rs` - HTTP request/response handlers
- `src/file_manager.rs` - File system operations abstraction

## Dependencies

- `axum` - Web framework with multipart support
- `tokio` - Async runtime
- `tower` & `tower-http` - Middleware stack (CORS, compression, tracing)
- `clap` - CLI argument parsing
- `tracing` - Structured logging

## License

MIT
