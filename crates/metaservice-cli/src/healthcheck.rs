//! `metaservice-cli healthcheck <url>`: exits 0 on HTTP 200, non-zero otherwise.
use std::time::Duration;

const HEALTHCHECK_TIMEOUT_SECS: u64 = 5;

pub async fn run_healthcheck(url: &str) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(HEALTHCHECK_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("http client error: {e}"))?;
    let resp = client.get(url).send().await.map_err(|e| format!("request failed: {e}"))?;
    if resp.status() == reqwest::StatusCode::OK {
        return Ok(());
    }
    Err(format!("healthcheck failed: HTTP {}", resp.status().as_u16()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use tokio::net::TcpListener;

    async fn spawn_mock(status: StatusCode) -> String {
        let app = Router::new().route("/health", get(move || async move { status }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}/health")
    }

    #[tokio::test]
    async fn succeeds_on_http_200() {
        let url = spawn_mock(StatusCode::OK).await;
        assert!(run_healthcheck(&url).await.is_ok());
    }

    #[tokio::test]
    async fn fails_on_non_200() {
        let url = spawn_mock(StatusCode::SERVICE_UNAVAILABLE).await;
        let err = run_healthcheck(&url).await.unwrap_err();
        assert!(err.contains("503"));
    }
}
