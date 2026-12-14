//! Localhost-only interactive Oversight Workbench server (`holdback watch`).
//! Serves the embedded React/TypeScript review UI and live `/api/*` endpoints.
use crate::oversight::{config, git, ledger, steer, trace};
use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    extract::{Query, Request, State},
    http::StatusCode,
    middleware::{self, Next},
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
    /// This start's token, which the link that `holdback watch` opens carries and `/api/*` requires.
    token: String,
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

/// Link a recorded addition to an uncovered line only when the exact line is
/// unique in both the recording and the current file. Send positions, never file contents.
fn uncovered_rows(diff: &[String], source: &str, uncovered: &[usize]) -> HashMap<usize, usize> {
    struct Addition {
        row: usize,
        line: Option<usize>,
        ambiguous: bool,
    }
    let mut additions = HashMap::new();
    for (index, row) in diff.iter().enumerate() {
        if let Some(text) = row.strip_prefix('+')
            && !text.trim().is_empty()
        {
            additions
                .entry(text)
                .and_modify(|a: &mut Addition| a.ambiguous = true)
                .or_insert(Addition { row: index, line: None, ambiguous: false });
        }
    }
    for (index, line) in source.lines().enumerate() {
        if let Some(a) = additions.get_mut(line)
            && a.line.replace(index + 1).is_some()
        {
            a.ambiguous = true;
        }
    }
    additions
        .into_values()
        .filter(|a| !a.ambiguous)
        .filter_map(|a| Some((a.row, a.line?)))
        .filter(|(_, line)| uncovered.binary_search(line).is_ok())
        .collect()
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
        let mut positions = serde_json::Map::new();
        for (file, coverage) in &report.coverage.files {
            if coverage.uncovered.is_empty() {
                continue;
            }
            if let Some(diff) = report.file_diffs.get(file)
                && let Some(root) = &repo.canon_root
                && let Ok(path) = repo.root.join(file).canonicalize()
                && path == root.join(file)
                && path.starts_with(root)
                && path.metadata().is_ok_and(|m| m.is_file() && m.len() <= 2_000_000)
                && let Ok(source) = std::fs::read_to_string(path)
            {
                let rows = uncovered_rows(diff, &source, &coverage.uncovered);
                if !rows.is_empty() {
                    positions.insert(file.clone(), json!(rows));
                }
            }
        }
        obj.insert("uncovered_rows".into(), Value::Object(positions));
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

/// A failed request's answer. A session that cannot be read also says so as evidence, so the page can tell it
/// from a refused request.
fn error_response(e: &anyhow::Error) -> Response {
    let mut body = json!({"error": e.to_string()});
    if let Some(unreadable) = e.downcast_ref::<trace::UnreadableSession>() {
        body["evidence"] = unreadable.to_json();
    }
    (StatusCode::BAD_REQUEST, axum::Json(body)).into_response()
}

async fn index_html() -> Html<&'static str> {
    Html(EMBEDDED_UI)
}

async fn api_sessions(State(st): State<Arc<WatchState>>) -> Response {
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
            let harness = trace::harness_of(pinned);
            let label = match p_str.rsplit_once('#') {
                Some((_, sid)) if harness == "opencode" => sid,
                _ => p_str.strip_prefix("opencode://").unwrap_or_else(|| pinned.file_stem().and_then(|s| s.to_str()).unwrap_or("session")),
            };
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

async fn api_audit(State(st): State<Arc<WatchState>>, Query(q): Query<HashMap<String, String>>) -> Response {
    let req_session = q.get("session").map(String::as_str);
    match resolve_session_and_repo(&st, req_session)
        .and_then(|(parsed, repo, cfg)| build_full_payload(&parsed, &repo, &cfg, st.coverage_path.as_deref()))
    {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => error_response(&e),
    }
}

async fn api_lock(State(st): State<Arc<WatchState>>, Json(req): Json<Value>) -> Response {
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
        Err(e) => error_response(&e),
    }
}

async fn api_unlock(State(st): State<Arc<WatchState>>, Json(req): Json<Value>) -> Response {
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
        Err(e) => error_response(&e),
    }
}

async fn api_steer(State(st): State<Arc<WatchState>>, Json(req): Json<Value>) -> Response {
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
        Err(e) => error_response(&e),
    }
}

/// The guard on `/api/*`, which returns transcripts and changes locks: 401 without this start's token.
async fn needs_token(State(st): State<Arc<WatchState>>, req: Request, next: Next) -> Response {
    if crate::server::has_secret(req.headers(), &st.token) {
        return next.run(req).await;
    }
    let error = "This page lacks the key of this holdback watch. Open the link that holdback watch printed when it started.";
    (StatusCode::UNAUTHORIZED, axum::Json(json!({"error": error}))).into_response()
}

pub fn router(
    default_repo: PathBuf,
    explicit_repo: bool,
    pinned_session: Option<PathBuf>,
    coverage_path: Option<PathBuf>,
    token: String,
) -> Router {
    let state = Arc::new(WatchState {
        default_repo,
        explicit_repo,
        pinned_session,
        coverage_path,
        token,
    });
    // The page holds no user data. The API needs the token, which only the user's own link carries.
    let api = Router::new()
        .route("/api/sessions", get(api_sessions))
        .route("/api/audit", get(api_audit))
        .route("/api/lock", post(api_lock))
        .route("/api/unlock", post(api_unlock))
        .route("/api/steer", post(api_steer))
        .route_layer(middleware::from_fn_with_state(state.clone(), needs_token));
    Router::new()
        .route("/", get(index_html))
        .merge(api)
        .layer(middleware::from_fn(crate::server::local_only))
        .with_state(state)
}

/// Opens `url` in the browser through a page that forwards to it, which only the user can read, so that the token
/// in `url` does not appear on a command line, which other users of the machine can list.
fn open_in_browser(url: &str, port: u16) -> Result<()> {
    let page = crate::state_dir().join(format!("watch-{port}.html"));
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0;url={url}\"><title>holdback watch</title><a href=\"{url}\">Open holdback watch</a>\n"
    );
    crate::vault::write_private(&page, html.as_bytes())?;
    #[cfg(target_os = "macos")]
    std::process::Command::new("open").arg(&page).spawn()?;
    #[cfg(target_os = "linux")]
    std::process::Command::new("xdg-open").arg(&page).spawn()?;
    Ok(())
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
    // bind first, so that the token and the page that carries it belong to the port this process holds
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("port {port} is in use; pass --port N"))?;
    let port = listener.local_addr()?.port();
    let token = crate::server::new_secret()?;
    let url = format!("http://127.0.0.1:{port}/#token={token}");
    eprintln!("holdback watch ready at {url} (Ctrl-C to stop)");
    if open_browser && let Err(e) = open_in_browser(&url, port) {
        eprintln!("holdback watch could not open a browser ({e}); open the link above");
    }
    axum::serve(listener, router(base_dir, explicit_repo, session, coverage_path, token)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn uncovered_links_require_unambiguous_current_additions() {
        let diff = ["@@ T01 S1 (Edit) @@", "-removed", "+  added", "+again", "+again", "+twice", "+already tested", "+ "].map(String::from);
        let source = "removed\n  added\nagain\ntwice\nalready tested\ntwice\n \n";
        assert_eq!(uncovered_rows(&diff, source, &[1, 2, 3, 4, 7]), HashMap::from([(2, 2)]));
        assert!(uncovered_rows(&diff, "added\n", &[1]).is_empty());
    }

    /// A repository with one source file and a Claude Code transcript that edits it, in a folder of its own: tests
    /// run in parallel, and the clock alone can give two of them the same name. Returns the root and the transcript.
    fn fixture() -> (PathBuf, PathBuf) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("hb-watch-test-{}-{nanos}-{n}", std::process::id()));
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
        (root, trace_path)
    }

    /// The workbench for `fixture()` on a free port; returns its address and its token.
    async fn serve(root: PathBuf, trace_path: PathBuf) -> (std::net::SocketAddr, String) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let token = crate::server::new_secret().unwrap();
        let app = router(root, true, Some(trace_path), None, token.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, token)
    }

    /// G11: every `/api/` route answers 401 without this start's token, or with another one, shows no transcript
    /// and changes no lock. The page itself holds no user data and stays open, and with the token the API serves it.
    #[tokio::test]
    async fn api_requires_the_secret() {
        let (root, trace_path) = fixture();
        let (addr, token) = serve(root.clone(), trace_path).await;
        let client = reqwest::Client::new();
        let routes = [("GET", "/api/sessions"), ("GET", "/api/audit"), ("POST", "/api/lock"), ("POST", "/api/unlock"), ("POST", "/api/steer")];
        let body = json!({"id": "core:src", "files": ["src/app.py"], "rejections": ["Re-run pytest"]}).to_string();
        let send = |method: &str, path: &str, key: Option<&str>| {
            let mut req = client.request(method.parse().unwrap(), format!("http://{addr}{path}")).header("content-type", "application/json").body(body.clone());
            if let Some(key) = key {
                req = req.header(crate::server::SECRET_HEADER, key);
            }
            req.send()
        };
        let other = crate::server::new_secret().unwrap();
        for (method, path) in routes {
            for key in [None, Some(other.as_str())] {
                let resp = send(method, path, key).await.unwrap();
                assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{method} {path} with {key:?}");
                let text = resp.text().await.unwrap();
                assert!(!text.contains("Fix run()") && !text.contains("app.py"), "{method} {path}: {text}");
            }
        }
        assert!(lock_ids(&root).is_empty(), "a refused request added a lock");

        assert_eq!(client.get(format!("http://{addr}/")).send().await.unwrap().status(), StatusCode::OK);
        for (method, path) in routes {
            assert_eq!(send(method, path, Some(&token)).await.unwrap().status(), StatusCode::OK, "{method} {path}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn every_route_refuses_what_a_web_page_can_send() {
        let (root, trace_path) = fixture();
        let (addr, token) = serve(root.clone(), trace_path).await;
        let client = reqwest::Client::new();
        let routes = [("GET", "/"), ("GET", "/api/sessions"), ("GET", "/api/audit"), ("POST", "/api/lock"), ("POST", "/api/unlock"), ("POST", "/api/steer")];
        let foreign = [
            ("host", "evil.example:9"),
            ("origin", "https://evil.example"),
            ("origin", "null"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "same-site"),
        ];
        for (method, path) in routes {
            for (name, value) in foreign {
                let resp = client
                    .request(method.parse().unwrap(), format!("http://{addr}{path}"))
                    .header(name, value)
                    .header("content-type", "application/json")
                    .body(json!({"id": "core:src", "files": ["src/app.py"], "rejections": ["x"]}).to_string())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {path} with {name}: {value}");
            }
        }
        let own = client
            .get(format!("http://{addr}/api/sessions"))
            .header("origin", format!("http://{addr}"))
            .header("sec-fetch-site", "same-origin")
            .header(crate::server::SECRET_HEADER, &token)
            .send()
            .await
            .unwrap();
        assert_eq!(own.status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A POST that any web page can send with a form or `fetch`: from another origin, with a simple content type.
    async fn cross_site_post(addr: std::net::SocketAddr, path: &str, body: Value) -> StatusCode {
        reqwest::Client::new()
            .post(format!("http://{addr}{path}"))
            .header("origin", "https://evil.example")
            .header("sec-fetch-site", "cross-site")
            .header("content-type", "text/plain")
            .body(body.to_string())
            .send()
            .await
            .unwrap()
            .status()
    }

    fn lock_ids(root: &Path) -> Vec<String> {
        steer::load_locks(&git::RepoContext::discover(root)).into_iter().map(|l| l.id).collect()
    }

    #[tokio::test]
    async fn cross_site_lock_adds_no_lock() {
        let (root, trace_path) = fixture();
        let (addr, _) = serve(root.clone(), trace_path).await;
        let status = cross_site_post(addr, "/api/lock", json!({"id": "core:src", "files": ["src/app.py"]})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(lock_ids(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn cross_site_unlock_keeps_the_lock() {
        let (root, trace_path) = fixture();
        steer::lock_files(&git::RepoContext::discover(&root), "core:src", &["src/app.py".to_string()], "checked").unwrap();
        let (addr, _) = serve(root.clone(), trace_path).await;
        let status = cross_site_post(addr, "/api/unlock", json!({"id": "core:src"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(lock_ids(&root), ["core:src"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn cross_site_steer_is_refused() {
        let (root, trace_path) = fixture();
        let (addr, _) = serve(root.clone(), trace_path).await;
        let status = cross_site_post(addr, "/api/steer", json!({"rejections": ["Re-run pytest"]})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn watch_api_serves_audit_lock_and_steer() {
        let (root, trace_path) = fixture();
        let (addr, token) = serve(root.clone(), trace_path).await;

        let client = reqwest::Client::new();
        let key = crate::server::SECRET_HEADER;
        let raw = client.get(format!("http://{addr}/api/audit")).header(key, &token).send().await.unwrap().bytes().await.unwrap();
        let audit: Value = serde_json::from_slice(&raw).unwrap();
        assert!(audit["alerts"].as_array().unwrap().iter().any(|a| a["code"] == "A3_STALE_TEST_CLAIM"));

        let raw_lock = client
            .post(format!("http://{addr}/api/lock"))
            .header("content-type", "application/json")
            .header(key, &token)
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
            .header(key, &token)
            .body(json!({"rejections": ["Re-run pytest after editing app.py"]}).to_string())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let steered: Value = serde_json::from_slice(&raw_steer).unwrap();
        let pkt = steered["packet"].as_str().unwrap();
        assert!(pkt.contains("Locked file groups"));
        assert!(pkt.contains("A3_STALE_TEST_CLAIM"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A pinned session is named by the client that wrote it, also for an OpenCode database and session id.
    #[test]
    fn watch_api_names_a_pinned_session_by_its_client() {
        for (path, harness) in [("/tmp/x/opencode.db#ses_a1", "opencode"), ("opencode://ses_a1", "opencode"), ("/tmp/.codex/sessions/rollout-1.jsonl", "codex"), ("/tmp/p/abc.jsonl", "claude")] {
            assert_eq!(trace::harness_of(std::path::Path::new(path)), harness, "{path}");
        }
    }

    /// A session the workbench cannot read in full says so: as incomplete evidence with an alert in front, or,
    /// when nothing can be read, as an error that carries the evidence status and a next step.
    #[tokio::test]
    async fn watch_api_reports_missing_evidence() {
        use crate::oversight::trace::fixtures::*;
        let (root, _) = fixture();
        let dir = root.display().to_string();
        let mut sql = reference_sql(Layout::Split, &dir);
        sql += &part("ses_chat", "msg_gone", 0, &json!({"type": "text", "text": "SYNTHETIC-RECORD-TEXT"}));
        let db = build_db(&sql);
        let client = reqwest::Client::new();
        let key = crate::server::SECRET_HEADER;

        let (addr, token) = serve(root.clone(), session_path(&db, "ses_chat")).await;
        let resp = client.get(format!("http://{addr}/api/audit")).header(key, &token).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let audit: Value = serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap();
        assert_eq!(audit["evidence"]["status"], "incomplete");
        assert_eq!(audit["evidence"]["issues"][0]["code"], "orphan_part");
        assert_eq!(audit["alerts"][0]["code"], "A0_INCOMPLETE_EVIDENCE");
        assert!(!audit.to_string().contains("SYNTHETIC-RECORD-TEXT"));

        let missing = root.join("gone.db");
        let (addr, token) = serve(root.clone(), session_path(&missing, "ses_chat")).await;
        let resp = client.get(format!("http://{addr}/api/audit")).header(key, &token).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body: Value = serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap();
        assert_eq!(body["evidence"]["status"], "unreadable");
        assert_eq!(body["evidence"]["issues"][0]["code"], "missing_database");
        assert!(body["evidence"]["recovery"].as_str().is_some_and(|r| !r.is_empty()));
        assert!(body["error"].as_str().is_some_and(|e| e.contains("cannot be judged")));
        let _ = std::fs::remove_file(&db);
        let _ = std::fs::remove_dir_all(&root);
    }
}
