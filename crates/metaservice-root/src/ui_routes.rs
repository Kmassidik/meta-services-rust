//! Serves the built panel UI: GET only, only files inside the UI folder, strict page policy (`Http/UIRoutes.swift`).

use crate::http::ApiFailure;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use root_core::StaticPath;
use std::path::PathBuf;

pub const PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
pub const ASSET_CACHE: &str = "public, max-age=31536000, immutable";
pub const PAGE_CACHE: &str = "no-cache, no-transform";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(serve))
        .route("/assets/*rest", get(serve))
        .route("/fonts/*rest", get(serve))
        .route("/favicon.svg", get(serve))
}

fn header_value(text: &'static str) -> HeaderValue {
    HeaderValue::from_static(text)
}

async fn serve(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let file = StaticPath::clean(request.uri().path()).ok_or_else(ApiFailure::not_found)?;
    let content_type = StaticPath::content_type(&file).ok_or_else(ApiFailure::not_found)?;
    let root = std::fs::canonicalize(&state.config.ui_directory).map_err(|_| ApiFailure::not_found())?;
    let path = std::fs::canonicalize(root.join(&file)).map_err(|_| ApiFailure::not_found())?;
    if !contained(&root, &path) {
        return Err(ApiFailure::not_found());
    }
    let data = tokio::fs::read(&path).await.map_err(|_| ApiFailure::not_found())?;
    let cache = if StaticPath::is_hashed_asset(&file) { ASSET_CACHE } else { PAGE_CACHE };
    let mut response = Response::new(Body::from(data));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, header_value(content_type));
    headers.insert(header::CACHE_CONTROL, header_value(cache));
    headers.insert(HeaderName::from_static("content-security-policy"), header_value(PAGE_POLICY));
    Ok(response)
}

fn contained(root: &PathBuf, path: &PathBuf) -> bool {
    path.starts_with(root) && path != root
}
