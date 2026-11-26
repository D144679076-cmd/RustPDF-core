//! `pdf-server` — REST API server for the Recto library.
//!
//! Listens on `0.0.0.0:<PORT>` (default 3000) and exposes all PDF operations
//! over HTTP. Requires an Enterprise license (passed via `RECTOPDF_LICENSE`
//! env var or per-request `Authorization: Bearer` / `X-API-Key` header).
//!
//! Usage:
//! ```bash
//! RECTOPDF_LICENSE=<enterprise_key> cargo run --features server --bin pdf-server
//! ```
//!
//! Dump OpenAPI spec and exit:
//! ```bash
//! cargo run --features server --bin pdf-server -- --dump-openapi > openapi.yaml
//! ```

#[tokio::main]
async fn main() {
    // --dump-openapi: print the OpenAPI JSON spec to stdout and exit.
    if std::env::args().any(|a| a == "--dump-openapi") {
        print!("{}", rectopdf::server::openapi_json());
        return;
    }

    env_logger::init();

    // Pre-activate license from environment variable if provided.
    if let Ok(key) = std::env::var("RECTOPDF_LICENSE") {
        match rectopdf::license::validate_license_key(key.trim()) {
            Ok(lic) => {
                log::info!(
                    "License activated: tier={:?}, licensee={}",
                    lic.tier,
                    lic.licensee
                );
                let _ = rectopdf::license::activate(lic);
            }
            Err(e) => {
                log::warn!("RECTOPDF_LICENSE is set but invalid: {e}");
            }
        }
    }

    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".to_owned());
    let addr = format!("0.0.0.0:{port}");

    let router = rectopdf::server::build_router();
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| {
            log::error!("Failed to bind to {addr}: {e}");
            std::process::exit(1);
        });

    log::info!("pdf-server listening on {addr}");
    axum::serve(listener, router).await.unwrap_or_else(|e| {
        log::error!("Server error: {e}");
        std::process::exit(1);
    });
}
