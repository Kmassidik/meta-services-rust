//! The bell: signed-in operator reads and marks their own notifications (`Jobs/NotificationRoutes.swift`).

use crate::http::{json_response, limit, operator_read, operator_write, read_body, remote_ip, ApiFailure};
use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use root_core::{NotificationMark, NotificationQuery, NotificationQueryRefused};
use root_store::NotificationRow;
use serde::Serialize;

pub const READS_PER_MINUTE: usize = 120;
pub const WRITES_PER_MINUTE: usize = 60;
const WINDOW_SECS: f64 = 60.0;

#[derive(Serialize)]
struct PageReply {
    notifications: Vec<NotificationRow>,
    total: i64,
    unread_count: i64,
    page: i64,
    page_size: i64,
}

#[derive(Serialize)]
struct MarkedReply {
    marked: usize,
    unread_count: i64,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/notifications", get(list))
        .route("/api/notifications/read", post(mark_read))
}

fn map_refused(err: NotificationQueryRefused) -> ApiFailure {
    ApiFailure::invalid(err.message)
}

fn query_pairs(uri: &axum::http::Uri) -> Vec<(String, String)> {
    let Some(raw) = uri.query() else {
        return Vec::new();
    };
    url::form_urlencoded::parse(raw.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

async fn list(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_read(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "notifications-read", &ip, READS_PER_MINUTE, WINDOW_SECS)?;
    let pairs = query_pairs(request.uri());
    let query = NotificationQuery::read(&pairs).map_err(map_refused)?;
    let page = state.notifications.page(&caller.name, query.page, query.page_size, query.unread_only)?;
    let reply = PageReply {
        notifications: page.rows,
        total: page.total,
        unread_count: page.unread_count,
        page: query.page,
        page_size: query.page_size,
    };
    json_response(&reply, StatusCode::OK)
}

async fn mark_read(State(state): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = operator_write(&state, request.headers())?;
    let ip = remote_ip(&request);
    limit(&state, "notifications-write", &ip, WRITES_PER_MINUTE, WINDOW_SECS)?;
    let (parts, body) = request.into_parts();
    let bytes = read_body(&parts.headers, body).await?;
    let mark = NotificationMark::parse(&bytes).map_err(map_refused)?;
    let now = state.now();
    let marked = match mark {
        NotificationMark::All => state.notifications.mark_all_read(&caller.name, now)?,
        NotificationMark::Ids(ids) => state.notifications.mark_read(&caller.name, &ids, now)?,
    };
    let unread_count = state.notifications.unread_count(&caller.name)?;
    json_response(&MarkedReply { marked, unread_count }, StatusCode::OK)
}
