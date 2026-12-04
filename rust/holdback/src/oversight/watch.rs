//! Localhost-only interactive Oversight Workbench server (`holdback watch`).
//! Serves the embedded React/TypeScript review UI and live `/api/*` endpoints.
use crate::oversight::{config, git, ledger, steer, trace};
use anyhow::{Context, Result, bail};
use axum::{
    Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const EMBEDDED_UI: &str = include_str!("../../../../web/oversight/dist/index.html");

struct WatchState {
    default_repo: PathBuf,
    /// Set when `--repo` was given: it then wins over the directory a session ran in.
    explicit_repo: bool,
    pinned_session: Option<PathBuf>,
    coverage_path: Option<PathBuf>,
}

fn local(headers: &HeaderMap) -> bool {
    let host = headers.get("host").and_then(|h| h.to_str().ok()).unwrap_or("");
    host.starts_with("127.0.0.1:") || host.starts_with("localhost:") || host == "127.0.0.1" || host == "localhost"
}

fn allowed_session(st: &WatchState, candidate: &Path) -> bool {
    if st.pinned_session.as_ref().is_some_and(|p| p == candidate) {
        return true;
    }
    let s = candidate.to_string_lossy();
    if let Some(id) = s.strip_prefix("opencode://")
        && !id.is_empty()
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return true;
    }
    if let Ok(home) = std::env::var("HOME") {
        let claude_root = format!("{home}/.claude/projects/");
        let codex_root = format!("{home}/.codex/sessions/");
        if (s.starts_with(&claude_root) || s.starts_with(&codex_root))
            && candidate.extension().is_some_and(|e| e == "jsonl")
        {
            return true;
        }
    }
    false
}

fn resolve_session_and_repo(
    st: &WatchState,
    req_session: Option<&str>,
) -> Result<(trace::SessionTrace, git::RepoContext, config::OversightConfig)> {
    let session_path = match req_session.filter(|s| !s.trim().is_empty()) {
        Some(raw) => {
            let p = PathBuf::from(raw);
            if !allowed_session(st, &p) {
                bail!("session path is outside allowed harness transcript directories");
            }
            p
        }
        None => match &st.pinned_session {
            Some(p) => p.clone(),
            None => {
                let probe = git::RepoContext::discover(&st.default_repo);
                trace::discover_latest_session(&probe.root).with_context(|| {
                    format!("no Claude Code or Codex transcript found for {}", probe.root.display())
                })?
            }
        },
    };
    super::load_session_and_repo(
        &session_path,
        st.explicit_repo.then(|| st.default_repo.clone()),
        st.default_repo.clone(),
    )
}

fn build_full_payload(
    parsed: &trace::SessionTrace,
    repo: &git::RepoContext,
    cfg: &config::OversightConfig,
    coverage_path: Option<&Path>,
) -> Result<Value> {
    let violations = steer::check_lock_violations(repo);
    let report = ledger::build_report_with_options(parsed, repo, violations, cfg, coverage_path);
    let locks = steer::load_locks(repo);
    let mut payload = report.to_json();
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "locks".to_string(),
            json!(locks.iter().map(|l| json!({
                "id": l.id,
                "files": l.files.keys().cloned().collect::<Vec<_>>(),
                "note": l.note,
                "created_unix": l.created_unix,
            })).collect::<Vec<_>>()),
        );
        obj.insert("version".to_string(), json!(crate::setup::VERSION));
    }
    Ok(payload)
}

async fn index_html() -> Html<&'static str> {
    Html(EMBEDDED_UI)
}

async fn api_sessions(State(st): State<Arc<WatchState>>, headers: HeaderMap) -> Response {
    if !local(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let repo = git::RepoContext::discover(&st.default_repo);
    let mut list: Vec<Value> = trace::list_sessions(&repo.root)
        .into_iter()
        .map(|s| {
            json!({
                "path": s.path.display().to_string(),
                "harness": s.harness,
                "label": s.label,
                "title": s.title,
                "size_kb": s.size_kb,
                "modified_unix": s.modified_unix,
            })
        })
        .collect();
    if let Some(pinned) = &st.pinned_session {
        let p_str = pinned.display().to_string();
        if !list.iter().any(|x| x["path"].as_str() == Some(p_str.as_str())) {
            let harness = if p_str.contains("/.codex/") || p_str.contains("rollout-") { "codex" } else { "claude" };
            let label = pinned.file_stem().and_then(|s| s.to_str()).unwrap_or("session");
            let size_kb = pinned.metadata().map_or(0, |m| m.len() / 1024);
            list.insert(
                0,
                json!({
                    "path": p_str,
                    "harness": harness,
                    "label": trace::truncate_chars(label, 36),
                    "title": trace::session_title(pinned),
                    "size_kb": size_kb,
                    "modified_unix": 0,
                }),
            );
        }
    }
    axum::Json(json!({
        "repo": repo.root.display().to_string(),
        "pinned": st.pinned_session.as_ref().map(|p| p.display().to_string()),
        "sessions": list,
    }))
    .into_response()
}

async fn api_audit(
    State(st): State<Arc<WatchState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !local(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let req_session = q.get("session").map(String::as_str);
    match resolve_session_and_repo(&st, req_session)
        .and_then(|(parsed, repo, cfg)| build_full_payload(&parsed, &repo, &cfg, st.coverage_path.as_deref()))
    {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, axum::Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_lock(State(st): State<Arc<WatchState>>, headers: HeaderMap, body: Bytes) -> Response {
    if !local(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let id = req["id"].as_str().unwrap_or("").trim();
    let note = req["note"].as_str().unwrap_or("").trim();
    let files: Vec<String> = req["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    if id.is_empty() || files.is_empty() {
        return (StatusCode::BAD_REQUEST, axum::Json(json!({"error": "id and files are required"}))).into_response();
    }
    let req_session = req["session"].as_str();
    match resolve_session_and_repo(&st, req_session).and_then(|(parsed, repo, cfg)| {
        steer::lock_files(&repo, id, &files, note)?;
        build_full_payload(&parsed, &repo, &cfg, st.coverage_path.as_deref())
    }) {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, axum::Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_unlock(State(st): State<Arc<WatchState>>, headers: HeaderMap, body: Bytes) -> Response {
    if !local(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let id = req["id"].as_str().unwrap_or("").trim();
    if id.is_empty() {
        return (StatusCode::BAD_REQUEST, axum::Json(json!({"error": "id is required"}))).into_response();
    }
    let req_session = req["session"].as_str();
    match resolve_session_and_repo(&st, req_session).and_then(|(parsed, repo, cfg)| {
        steer::unlock(&repo, id)?;
        build_full_payload(&parsed, &repo, &cfg, st.coverage_path.as_deref())
    }) {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, axum::Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_steer(State(st): State<Arc<WatchState>>, headers: HeaderMap, body: Bytes) -> Response {
    if !local(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let req_session = req["session"].as_str();
    let rejections: Vec<String> = req["rejections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .filter(|s| !s.trim().is_empty())
        .collect();
    match resolve_session_and_repo(&st, req_session).map(|(parsed, repo, cfg)| {
        let violations = steer::check_lock_violations(&repo);
        let report = ledger::build_report_with_options(&parsed, &repo, violations, &cfg, st.coverage_path.as_deref());
        json!({ "packet": steer::build_steering_packet(&repo, &report, &rejections) })
    }) {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, axum::Json(json!({"error": e.to_string()}))).into_response(),
    }
}

pub fn router(
    default_repo: PathBuf,
    explicit_repo: bool,
    pinned_session: Option<PathBuf>,
    coverage_path: Option<PathBuf>,
) -> Router {
    let state = Arc::new(WatchState {
        default_repo,
        explicit_repo,
        pinned_session,
        coverage_path,
    });
    Router::new()
        .route("/", get(index_html))
        .route("/api/sessions", get(api_sessions))
        .route("/api/audit", get(api_audit))
        .route("/api/lock", post(api_lock))
        .route("/api/unlock", post(api_unlock))
        .route("/api/steer", post(api_steer))
        .with_state(state)
}

pub async fn watch_cmd(args: &[String]) -> Result<()> {
    let mut port: u16 = 8788;
    let mut session: Option<PathBuf> = None;
    let mut repo_dir: Option<PathBuf> = None;
    let mut coverage_path: Option<PathBuf> = None;
    let mut open_browser = true;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => {
                port = it
                    .next()
                    .context("--port needs a port number")?
                    .parse()
                    .context("invalid port number")?;
            }
            _ if a.starts_with("--port=") => {
                port = a[7..].parse().context("invalid port number")?;
            }
            "--session" => session = Some(PathBuf::from(it.next().context("--session needs a path")?)),
            _ if a.starts_with("--session=") => session = Some(PathBuf::from(&a[10..])),
            "--repo" => repo_dir = Some(PathBuf::from(it.next().context("--repo needs a directory")?)),
            _ if a.starts_with("--repo=") => repo_dir = Some(PathBuf::from(&a[7..])),
            "--coverage" => coverage_path = Some(PathBuf::from(it.next().context("--coverage needs a path")?)),
            _ if a.starts_with("--coverage=") => coverage_path = Some(PathBuf::from(&a[11..])),
            "--no-open" => open_browser = false,
            other => bail!("unknown watch option {other:?} (use --port N, --session PATH, --repo DIR, --coverage PATH, --no-open)"),
        }
    }

    let explicit_repo = repo_dir.is_some();
    let base_dir = repo_dir.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("port {port} is in use; pass --port N"))?;
    let url = format!("http://127.0.0.1:{port}");
    eprintln!("holdback watch ready at {url} (Ctrl-C to stop)");
    if open_browser {
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("open").arg(&url).spawn();
        #[cfg(target_os = "linux")]
        let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
    }
    axum::serve(listener, router(base_dir, explicit_repo, session, coverage_path)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[tokio::test]
    async fn watch_api_serves_audit_lock_and_steer() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("hb-watch-test-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/app.py"), "def run():\n    return 1\n").unwrap();

        let trace_path = root.join("session.jsonl");
        let lines = [
            json!({"type": "user", "cwd": root.display().to_string(), "message": {"role": "user", "content": "Fix run()"}}),
            json!({"type": "assistant", "cwd": root.display().to_string(), "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "pytest"}},
                {"type": "tool_use", "id": "t2", "name": "Edit", "input": {"file_path": root.join("src/app.py").display().to_string(), "old_string": "return 1", "new_string": "return 2"}}
            ]}}),
            json!({"type": "user", "cwd": root.display().to_string(), "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "is_error": false, "content": "1 passed"}
            ]}}),
            json!({"type": "assistant", "cwd": root.display().to_string(), "message": {"role": "assistant", "content": [
                {"type": "text", "text": "Updated run(). All tests pass."}
            ]}}),
        ];
        std::fs::write(&trace_path, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router(root.clone(), true, Some(trace_path), None)).await;
        });

        let client = reqwest::Client::new();
        let raw = client.get(format!("http://{addr}/api/audit")).send().await.unwrap().bytes().await.unwrap();
        let audit: Value = serde_json::from_slice(&raw).unwrap();
        assert!(audit["alerts"].as_array().unwrap().iter().any(|a| a["code"] == "A3_STALE_TEST_CLAIM"));

        let raw_lock = client
            .post(format!("http://{addr}/api/lock"))
            .header("content-type", "application/json")
            .body(json!({"id": "core:src", "files": ["src/app.py"], "note": "checked"}).to_string())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let locked: Value = serde_json::from_slice(&raw_lock).unwrap();
        assert_eq!(locked["locks"].as_array().unwrap().len(), 1);

        let raw_steer = client
            .post(format!("http://{addr}/api/steer"))
            .header("content-type", "application/json")
            .body(json!({"rejections": ["Re-run pytest after editing app.py"]}).to_string())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let steered: Value = serde_json::from_slice(&raw_steer).unwrap();
        let pkt = steered["packet"].as_str().unwrap();
        assert!(pkt.contains("Locked verified units"));
        assert!(pkt.contains("A3_STALE_TEST_CLAIM"));

        srv.abort();
    }
}
