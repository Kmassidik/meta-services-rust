//! One-time enrolment: trades a one-time enrollment token with the parent (`POST /v1/agents/enroll`)
//! for this machine's two permanent tokens (`agent.token`, `command.token`) and stores `agent.json`.
use crate::files::{read_secret, write_private};
use crate::validate::is_id;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const MIN_ENROLLMENT_TOKEN_LEN: usize = 16;
const ENROLL_TIMEOUT_SECS: u64 = 15;
const ENROLL_PATH: &str = "/v1/agents/enroll";

/// A Root address: http(s), a host, no credentials, no query.
pub fn valid_root(text: &str) -> Result<String, String> {
    let rest = text
        .strip_prefix("http://")
        .or_else(|| text.strip_prefix("https://"))
        .ok_or("--root must be an http(s) address such as http://10.77.0.1:9102")?;
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || host.contains('@') || text.contains('?') || text.contains('#') {
        return Err("--root must be an http(s) address with a host, no credentials and no query".into());
    }
    Ok(text.trim_end_matches('/').to_string())
}

/// `token_file` is the file the join wrote with the one-time enrolment token; it is read once.
pub fn run(root: &str, name: &str, token_file: Option<&str>, state_dir: &Path) -> Result<(), String> {
    if !is_id(name) {
        return Err("--name must use lowercase letters, numbers and dashes".into());
    }
    let base = valid_root(root)?;
    let token = read_enrollment_token(token_file, state_dir)?;
    if token.len() < MIN_ENROLLMENT_TOKEN_LEN {
        return Err("the enrollment token is too short; run the join command again".into());
    }
    let url = format!("{base}{ENROLL_PATH}");
    let payload = json!({ "enrollment_token": token, "name": name }).to_string();
    let reply = ureq::post(&url)
        .timeout(Duration::from_secs(ENROLL_TIMEOUT_SECS))
        .set("Content-Type", "application/json")
        .send_string(&payload)
        .map_err(|_| "the Root refused the enrollment (wrong, used or expired token, or wrong address)".to_string())?;
    let body: Value = serde_json::from_reader(reply.into_reader())
        .map_err(|_| "the Root's answer was not understood".to_string())?;
    let machine = body["machine_token"].as_str();
    let command = body["command_token"].as_str();
    let (Some(machine), Some(command)) = (machine, command) else {
        return Err("the Root's answer had no tokens".into());
    };
    save(state_dir, machine, command, &base, name)?;
    println!("enrolled as {name}; tokens saved in {}", state_dir.display());
    Ok(())
}

fn read_enrollment_token(token_file: Option<&str>, state_dir: &Path) -> Result<String, String> {
    if let Some(path) = token_file {
        return read_secret(Path::new(path));
    }
    let default_path = state_dir.join("enrollment.token");
    if default_path.is_file() {
        return read_secret(&default_path);
    }
    std::env::var("MS_ENROLLMENT_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "give the enrollment token with --enrollment-token-file, state/enrollment.token, or MS_ENROLLMENT_TOKEN".to_string())
}

fn save(state_dir: &Path, machine: &str, command: &str, root: &str, name: &str) -> Result<(), String> {
    std::fs::create_dir_all(state_dir).map_err(|e| format!("cannot create {}: {e}", state_dir.display()))?;
    write_private(&state_dir.join("agent.token"), machine.as_bytes()).map_err(|e| format!("cannot write agent.token: {e}"))?;
    write_private(&state_dir.join("command.token"), command.as_bytes()).map_err(|e| format!("cannot write command.token: {e}"))?;
    let agent = json!({ "name": name, "root": root }).to_string();
    write_private(&state_dir.join("agent.json"), agent.as_bytes()).map_err(|e| format!("cannot write agent.json: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_root_addresses() {
        assert_eq!(valid_root("http://10.77.0.1:9102/").unwrap(), "http://10.77.0.1:9102");
        for bad in ["ftp://x", "192.168.1.1", "http://", "http://user:pw@host", "http://host?x=1", "http://host#f", ""] {
            assert!(valid_root(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn enroll_posts_and_persists_tokens_and_agent_json() {
        use axum::{routing::post, Json, Router};
        use tokio::net::TcpListener;

        let app = Router::new().route(
            "/v1/agents/enroll",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["enrollment_token"], "enroll-secret-token-1234");
                assert_eq!(body["name"], "win-box-1");
                Json(json!({ "machine_token": "mach-tok-aaa", "command_token": "cmd-tok-bbb" }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = std::env::temp_dir().join(format!("ms-win-enroll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tok_file = dir.join("enrollment.token");
        std::fs::write(&tok_file, "enroll-secret-token-1234\n").unwrap();

        let dir_clone = dir.clone();
        let tok_str = tok_file.to_str().unwrap().to_string();
        let root_url = format!("http://{addr}");
        let root_clone = root_url.clone();
        tokio::task::spawn_blocking(move || {
            run(&root_clone, "win-box-1", Some(&tok_str), &dir_clone).unwrap();
        })
        .await
        .unwrap();

        assert_eq!(std::fs::read_to_string(dir.join("agent.token")).unwrap(), "mach-tok-aaa");
        assert_eq!(std::fs::read_to_string(dir.join("command.token")).unwrap(), "cmd-tok-bbb");
        let agent: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("agent.json")).unwrap()).unwrap();
        assert_eq!(agent["name"], "win-box-1");
        assert_eq!(agent["root"], root_url);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
