//! Operator account: first-run setup, sign-in, sign-out (`Auth/AuthRoutes.swift`).
//! Plain routes with no session guard inside; the setup/login checks live here as the Swift code has them.

use crate::http::guards::{self, remote_ip};
use crate::http::{json_response, ApiFailure};
use crate::state::{AppState, Services};
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use ms_core::strict_object::InputError;
use ms_core::StrictObject;
use regex::Regex;
use root_core::{Cookies, PasswordHash};
use serde_json::json;
use std::collections::HashMap;

pub const ATTEMPTS_BEFORE_LOCKOUT: usize = 10;
pub const LOCKOUT_SECS: f64 = 300.0;
pub const SETUP_PER_MINUTE: usize = 10;
const SETUP_WINDOW_SECS: f64 = 60.0;
const USERNAME_PATTERN: &str = r"^[A-Za-z0-9._-]{3,32}$";
const USERNAME_MIN: usize = 3;
const USERNAME_MAX: usize = 32;
const SETUP_TOKEN_MAX: usize = 200;
const DECOY_SALT_BYTE: u8 = 7;
const SAME_SITE: &str = "Strict";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/auth/status", get(status))
        .route("/api/auth/setup", post(setup))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/session", get(session))
}

async fn session(State(services): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = guards::operator_read(&services, request.headers())?;
    json_response(&json!({"username": caller.name, "csrf_token": caller.csrf_token}), StatusCode::OK)
}

struct Credentials {
    username: String,
    password: String,
    setup_token: Option<String>,
}

fn parse_credentials(body: &[u8], needs_confirm: bool, minimum: usize) -> Result<Credentials, InputError> {
    let allowed: &[&str] = if needs_confirm {
        &["username", "password", "confirm", "setup_token"]
    } else {
        &["username", "password"]
    };
    let object = StrictObject::from_slice(body, allowed)?;
    let setup_token = if needs_confirm {
        Some(object.string("setup_token", None, SETUP_TOKEN_MAX, 1)?)
    } else {
        None
    };
    let pattern = Regex::new(USERNAME_PATTERN).map_err(|_| InputError::new("bad pattern"))?;
    let username = object.string("username", Some(&pattern), USERNAME_MAX, USERNAME_MIN)?;
    let password_min = if needs_confirm { minimum } else { 1 };
    let password = object.string("password", None, PasswordHash::MAX_LENGTH, password_min)?;
    if needs_confirm {
        let again = object.string("confirm", None, PasswordHash::MAX_LENGTH, 0)?;
        if again != password {
            return Err(InputError::new("the two passwords are different"));
        }
    }
    Ok(Credentials { username, password, setup_token })
}

fn minimum_password(services: &Services) -> usize {
    PasswordHash::minimum_length(services.config.cookies_are_secure())
}

async fn status(State(services): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    guards::require_host(&services, request.headers())?;
    let signed_in = guards::operator_read(&services, request.headers()).is_ok();
    json_response(
        &json!({
            "configured": services.admin.is_configured(),
            "signed_in": signed_in,
            "setup_token_required": services.setup_gate.is_open(),
            "min_password_length": minimum_password(&services),
        }),
        StatusCode::OK,
    )
}

fn audit(services: &Services, actor: &str, action: &str, from: Option<&str>) -> Result<(), ApiFailure> {
    let mut detail = HashMap::new();
    if let Some(from) = from {
        detail.insert("from".to_string(), from.to_string());
    }
    services.audit.record(actor, action, None, &detail, services.now())?;
    Ok(())
}

async fn setup(State(services): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let ip = remote_ip(&request);
    let (parts, body) = request.into_parts();
    guards::require_host(&services, &parts.headers)?;
    guards::require_origin(&services, &parts.headers)?;
    guards::limit(&services, "setup", &ip, SETUP_PER_MINUTE, SETUP_WINDOW_SECS)?;
    let lock_key = format!("setup-token:{ip}");
    if services.throttle.is_full(&lock_key, ATTEMPTS_BEFORE_LOCKOUT) {
        return Err(ApiFailure::too_many());
    }
    let bytes = guards::read_body(&parts.headers, body).await?;
    let credentials = parse_credentials(&bytes, true, minimum_password(&services))?;
    let already = || ApiFailure::conflict("already_set_up", "the admin login already exists");
    if services.admin.is_configured() {
        return Err(already());
    }
    if !services.setup_gate.accepts(credentials.setup_token.as_deref().unwrap_or("")) {
        services.throttle.allow(&lock_key, ATTEMPTS_BEFORE_LOCKOUT, LOCKOUT_SECS);
        audit(&services, "unknown", "auth.setup_denied", Some(&ip))?;
        return Err(ApiFailure::forbidden("setup is locked: ask the operator for the setup token"));
    }
    if !services.admin.create(&credentials.username, &credentials.password)? {
        return Err(already());
    }
    services.setup_gate.close();
    audit(&services, &credentials.username, "auth.setup", None)?;
    sign_in(&services, &credentials.username, StatusCode::CREATED)
}

fn verified(services: &Services, credentials: &Credentials) -> Result<bool, ApiFailure> {
    let Some(admin) = services.admin.get()? else {
        let decoy = [DECOY_SALT_BYTE; PasswordHash::SALT_BYTES];
        let _ = PasswordHash::matches(&credentials.password, &decoy, PasswordHash::ITERATIONS, &[0u8; 32]);
        return Ok(false);
    };
    let password_right =
        PasswordHash::matches(&credentials.password, &admin.salt, admin.iterations, &admin.hash);
    let name_right = ms_core::Tokens::constant_time_eq(&credentials.username, &admin.username);
    Ok(password_right && name_right)
}

async fn login(State(services): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let ip = remote_ip(&request);
    let (parts, body) = request.into_parts();
    guards::require_host(&services, &parts.headers)?;
    guards::require_origin(&services, &parts.headers)?;
    let lock_key = format!("login:{ip}");
    if services.throttle.is_full(&lock_key, ATTEMPTS_BEFORE_LOCKOUT) {
        return Err(ApiFailure::too_many());
    }
    let bytes = guards::read_body(&parts.headers, body).await?;
    let credentials = parse_credentials(&bytes, false, minimum_password(&services))?;
    if !verified(&services, &credentials)? {
        services.throttle.allow(&lock_key, ATTEMPTS_BEFORE_LOCKOUT, LOCKOUT_SECS);
        audit(&services, "unknown", "auth.login_denied", Some(&ip))?;
        return Err(ApiFailure::unauthorized("wrong username or password"));
    }
    audit(&services, &credentials.username, "auth.login", None)?;
    sign_in(&services, &credentials.username, StatusCode::OK)
}

async fn logout(State(services): State<AppState>, request: Request) -> Result<Response, ApiFailure> {
    let caller = guards::operator_write(&services, request.headers())?;
    let cookie_header = request.headers().get(header::COOKIE).and_then(|v| v.to_str().ok());
    if let Some(token) = Cookies::value(services.config.session_cookie_name(), cookie_header) {
        services.sessions.delete(&token)?;
    }
    audit(&services, &caller.name, "auth.logout", None)?;
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::NO_CONTENT;
    attach_cookie(&services, &mut response, "", 0)?;
    Ok(response)
}

fn attach_cookie(services: &Services, response: &mut Response, value: &str, max_age: i64) -> Result<(), ApiFailure> {
    let line = Cookies::set(
        services.config.session_cookie_name(),
        value,
        max_age,
        services.config.cookies_are_secure(),
        SAME_SITE,
    );
    let header_value = HeaderValue::from_str(&line).map_err(|_| ApiFailure::internal())?;
    response.headers_mut().append(header::SET_COOKIE, header_value);
    Ok(())
}

fn sign_in(services: &Services, username: &str, status: StatusCode) -> Result<Response, ApiFailure> {
    let (token, csrf) = services.sessions.create(username, services.now())?;
    let mut response = json_response(&json!({"username": username, "csrf_token": csrf}), status)?;
    attach_cookie(services, &mut response, &token, root_store::SessionStore::LIFETIME_SECS)?;
    Ok(response)
}
