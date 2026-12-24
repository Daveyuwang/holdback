//! Local proxy: /<upstream name>/<provider path> -> upstream base URL + <provider path>.
//! Requests to model endpoints are redacted before they leave; responses and streams are restored before the
//! agent sees them. A few requests without a body pass through as they are, and every other request is refused.
//! If a request cannot be redacted, it is not sent.
use crate::checked_json::{Checked, parse as checked_json};
use crate::protocols::{Kind, StreamRewriter, redact_request, restore_obj};
use crate::vault::{Scope, Vault};
use anyhow::Context;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, FromRequest, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{any, get, post},
    serve::ListenerExt,
};
use futures_util::StreamExt;
use parking_lot::{Mutex, MutexGuard};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const DEFAULT_UPSTREAMS: &[(&str, &str)] = &[
    ("anthropic", "https://api.anthropic.com"),
    ("openai", "https://api.openai.com"),
    ("deepseek", "https://api.deepseek.com"),
    ("deepseek-anthropic", "https://api.deepseek.com/anthropic"),
];
const DROP_REQ: &[&str] = &["host", "content-length", "accept-encoding", "connection", SECRET_HEADER];
/// The header that carries the secret of `holdback serve` to the endpoints that return or change user data, and
/// the token of `holdback watch` to its `/api/` routes.
pub const SECRET_HEADER: &str = "x-holdback-secret";
/// The header that marks a hook answer from this version and later ones, with the server's version. `holdback hook`
/// takes an answer without it for one from an older `holdback serve`.
pub const HOOK_HEADER: &str = "x-holdback-hook";
const DROP_RESP: &[&str] = &["content-length", "content-encoding", "transfer-encoding", "connection"];
/// Words of API paths, and of holdback's own routes, that a path shape shows as they are. Any other segment but a
/// version shows as `*`.
const PATH_WORDS: &[&str] = &[
    "_holdback", "aigc", "anthropic", "api", "assistants", "audio", "batches", "beta", "cancel", "chat", "checkpoints",
    "compact", "compatible-mode", "complete", "completions", "content", "conversations", "count_tokens", "deployments",
    "edits", "embed", "embeddings", "events", "file_batches", "files", "fine_tuning", "generate", "generations", "hello",
    "hook", "images", "input_items", "input_tokens", "items", "jobs", "messages", "models", "moderations", "openai",
    "parts", "prune", "ps", "realtime", "reset", "responses", "results", "review", "runs", "search", "services",
    "sessions", "show", "speech", "status", "steps", "tags", "threads", "transcriptions", "translations", "uploads",
    "variations", "vector_stores", "version",
];
/// Media types of request bodies that the log names; it shows any other as `another content type`.
const CONTENT_TYPES: &[&str] = &["application/json", "application/octet-stream", "application/x-www-form-urlencoded", "multipart/form-data", "text/plain"];
/// The most rows that the status keeps for requests that holdback did not redact.
const UNREDACTED_ROWS: usize = 100;

pub fn upstreams() -> HashMap<String, String> {
    let mut ups: HashMap<String, String> = DEFAULT_UPSTREAMS.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    if let Ok(extra) = std::env::var("HOLDBACK_UPSTREAMS") {
        for item in extra.split(',').filter(|s| !s.trim().is_empty()) {
            if let Some((name, url)) = item.split_once('=') {
                ups.insert(name.trim().to_string(), url.trim().trim_end_matches('/').to_string());
            }
        }
    }
    ups
}

/// Requests and hook events whose texts the detector looks at at the same time. Further ones wait for one of these.
const WORKERS: usize = 4;

struct AppState {
    vault: Arc<Mutex<Vault>>,
    workers: Vec<Mutex<crate::detect::Detector>>,
    turn: AtomicUsize, // the worker that the next one waits for when all are busy
    upstreams: HashMap<String, String>,
    client: Mutex<Upward>,
    usage: Mutex<HashMap<String, usize>>,
    recent: Mutex<VecDeque<Value>>,
    /// Known placeholders that replies held but their requests did not, left as text.
    kept: AtomicUsize,
    /// Requests redacted and sent upstream, and hook events answered, since this start: what `holdback doctor` and
    /// `holdback status` call traffic. A listening port alone shows none.
    redacted_requests: AtomicUsize,
    hook_events: AtomicUsize,
    unredacted: Mutex<Unredacted>,
    dump: Option<String>,
    store: PathBuf,
    /// This start's secret, which the endpoints that return or change user data require.
    secret: String,
    port: u16,
    /// The detector's name, for the public status.
    detector: &'static str,
}

/// The connections to providers, and when they were last asked for: by the clock that stops while the computer sleeps, and
/// by the one that goes on.
struct Upward {
    client: reqwest::Client,
    awake: Instant,
    wall: SystemTime,
}

/// A connection that a change of the network cut off still looks open, and all requests to a provider share one. When
/// nothing came over it for `quiet`, the provider has to answer a ping within `wait`. Otherwise its requests fail, and the
/// client sends them again over a new one instead of waiting for as long as the system does, which can be many minutes.
fn upward(quiet: Duration, wait: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder().connect_timeout(Duration::from_secs(30)).http2_keep_alive_interval(quiet).http2_keep_alive_timeout(wait)
}

impl Upward {
    fn new() -> Self {
        // A ping waits behind what is on its way, which on a slow line can be several pictures.
        let client = upward(Duration::from_secs(20), Duration::from_secs(40)).build().expect("http client");
        Upward { client, awake: Instant::now(), wall: SystemTime::now() }
    }

    /// The client lets go of a connection after 90 s without use, by the clock that stops. After a sleep it would send
    /// the first request over one that the other side has long closed, and wait for an answer, so it starts anew.
    fn connections(&mut self) -> reqwest::Client {
        let slept = self.wall.elapsed().unwrap_or_default().saturating_sub(self.awake.elapsed());
        if slept > Duration::from_secs(30) {
            *self = Upward::new();
        }
        (self.awake, self.wall) = (Instant::now(), SystemTime::now());
        self.client.clone()
    }
}

/// What happened to a request that holdback did not redact.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Outcome {
    Refused,
    Failed,
    Forwarded,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Outcome::Refused => "refused",
            Outcome::Failed => "failed",
            Outcome::Forwarded => "forwarded",
        }
    }
}

/// Requests that holdback did not redact, counted by outcome, method, upstream and path shape, with the time of
/// the last one. A request that would open a row past `UNREDACTED_ROWS` is only counted, in `other`.
#[derive(Default)]
struct Unredacted {
    rows: HashMap<(Outcome, String, String, String), (usize, String)>,
    other: usize,
}

impl Unredacted {
    /// Refused and failed rows first, then the most frequent.
    fn rows(&self) -> Vec<Value> {
        let mut rows: Vec<_> = self.rows.iter().collect();
        rows.sort_by(|(a, (an, _)), (b, (bn, _))| (a.0, std::cmp::Reverse(an), a).cmp(&(b.0, std::cmp::Reverse(bn), b)));
        rows.into_iter()
            .map(|((outcome, method, upstream, path), (count, last))| {
                json!({"outcome": outcome.name(), "method": method, "upstream": upstream, "path": path, "count": count, "last": last})
            })
            .collect()
    }
}

fn error(kind: Option<Kind>, status: StatusCode, message: &str) -> Response {
    let body = if kind == Some(Kind::Anthropic) {
        json!({"type": "error", "error": {"type": "api_error", "message": message}})
    } else {
        json!({"error": {"message": message, "type": "holdback_error"}})
    };
    (status, [("content-type", "application/json")], body.to_string()).into_response()
}

/// Where `holdback serve` on `port` keeps the secret of its current start, in its state folder.
pub fn secret_file(state: &Path, port: u16) -> PathBuf {
    state.join(format!("secret-{port}"))
}

/// A new random secret: 32 bytes as hex.
pub fn new_secret() -> anyhow::Result<String> {
    let mut bytes = [0u8; 32];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| anyhow::anyhow!("no random bytes for the secret"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Whether a request carries `secret`, compared in constant time.
pub fn has_secret(headers: &HeaderMap, secret: &str) -> bool {
    headers.get(SECRET_HEADER).is_some_and(|sent| aws_lc_rs::constant_time::verify_slices_are_equal(sent.as_bytes(), secret.as_bytes()).is_ok())
}

/// Binds the proxy's port, then writes a new secret for the port it got to `secret-<port>` in `state`, readable
/// only by the user. Nothing is served before the secret is in place, a start that cannot bind leaves the secret
/// of the server on that port alone, and the secret of an earlier start stops working.
pub async fn listen(port: u16, state: &Path) -> anyhow::Result<(tokio::net::TcpListener, String)> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.with_context(|| format!("port {port} is in use"))?;
    let secret = new_secret()?;
    crate::vault::write_private(&secret_file(state, listener.local_addr()?.port()), secret.as_bytes())?;
    Ok((listener, secret))
}

/// Serves `app`, and sends each part of an answer at once. On Linux a small part would otherwise wait for up to 40 ms,
/// until the client has confirmed the part before.
pub async fn serve(listener: tokio::net::TcpListener, app: Router) -> std::io::Result<()> {
    let prompt = listener.tap_io(|io| {
        let _ = io.set_nodelay(true);
    });
    axum::serve(prompt, app).await
}

pub fn app(vault: Vault, store: PathBuf, secret: String, port: u16) -> Router {
    app_with(vault, store, upstreams(), secret, port)
}

fn app_with(vault: Vault, store: PathBuf, upstreams: HashMap<String, String>, secret: String, port: u16) -> Router {
    let detector = vault.detector_name();
    let state = Arc::new(AppState {
        workers: (0..WORKERS).filter_map(|_| vault.worker().map(Mutex::new)).collect(),
        turn: AtomicUsize::new(0),
        vault: Arc::new(Mutex::new(vault)),
        upstreams,
        client: Mutex::new(Upward::new()),
        usage: Mutex::new(HashMap::new()),
        recent: Mutex::new(VecDeque::new()),
        kept: AtomicUsize::new(0),
        redacted_requests: AtomicUsize::new(0),
        hook_events: AtomicUsize::new(0),
        unredacted: Mutex::new(Unredacted::default()),
        dump: std::env::var("HOLDBACK_DUMP").ok(),
        store,
        secret,
        port,
        detector,
    });
    // The endpoints that return or change user data need the secret, which only the user can read. Those that
    // change state also take only a JSON body: a page on another site cannot send one without a preflight, and
    // `local_only` refuses the preflight. Without the secret, the status page and the status show only that holdback
    // runs, its version and its detector, and a proxy route gives a caller back only the values of its own request.
    let user_data = Router::new()
        .route("/_holdback/review", get(review))
        .route("/_holdback/prune", post(prune))
        .route("/_holdback/reset", post(reset))
        .route("/_holdback/hook", post(hook))
        .route_layer(middleware::from_fn_with_state(state.clone(), needs_secret));
    Router::new()
        .route("/_holdback", get(page))
        .route("/_holdback/status", get(status))
        .merge(user_data)
        .fallback(any(proxy))
        // axum stops at 2 MB, and a conversation with a few screenshots is larger. The provider has a limit of its own.
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn(local_only))
        .with_state(state)
}

/// The guard on the endpoints that return or change user data: 401 without this start's secret. A hook event that
/// carries no secret at all comes from a `holdback hook` older than this server, which would read a 401 as a server
/// that is not running: it gets the answer for an event that holdback cannot check instead (see `older_hook`).
async fn needs_secret(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if has_secret(req.headers(), &st.secret) {
        return next.run(req).await;
    }
    if req.uri().path() == "/_holdback/hook" && !req.headers().contains_key(SECRET_HEADER) {
        return older_hook(req).await;
    }
    refuse_secret(&st, req.method(), req.uri().path())
}

/// The 401 answer to a request without this start's secret. The log shows the shape of its path.
fn refuse_secret(st: &AppState, method: &Method, path: &str) -> Response {
    eprintln!("refused {method} {}: no secret, or the secret of an earlier start", shape(path));
    let message = format!(
        "holdback refused this request: it lacks the secret that this holdback serve wrote to secret-{} in its state folder when it started. The holdback command sends that secret, but releases before this one do not: update the holdback that sent this request to {}, the version of this holdback serve, and give it the same HOLDBACK_STATE_DIR.\n",
        st.port,
        crate::setup::VERSION
    );
    (StatusCode::UNAUTHORIZED, message).into_response()
}

/// The answer to a hook event from a `holdback hook` older than this server: the tool call is denied or its output
/// withheld, with a reason that says to update every `holdback`. It is made from the event alone, so it reads no
/// value, hands out no placeholder and saves nothing. Like the hook endpoint, it takes only JSON.
async fn older_hook(req: Request) -> Response {
    match Json::<Checked>::from_request(req, &()).await {
        Ok(Json(Checked(event))) => {
            eprintln!("hook {}: sent without a secret by a holdback hook older than this server; answered without checking it", event["hook_event_name"].as_str().unwrap_or(""));
            ([(HOOK_HEADER, crate::setup::VERSION)], Json(crate::hooks::unavailable(&event, crate::hooks::Unanswered::Older))).into_response()
        }
        Err(rejection) => rejection.into_response(),
    }
}

/// The page of the workbench and that of the proxy. They hold no user data.
const PAGES: [&str; 2] = ["/", "/_holdback"];

/// True for a request that a web page cannot send: addressed to this machine by its local name and, when a
/// browser sent it, from the server's own page. A page in the user's browser can reach 127.0.0.1, and one that
/// points its own domain there shares the proxy's origin unless the `Host` check stops it. A link elsewhere may open
/// one of `PAGES` in a tab, because an app whose terminal shows holdback's own link is another site to the browser.
fn is_local(req: &Request) -> bool {
    let headers = req.headers();
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    let local_name = (name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost"))
        && port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let own_origin = headers.get(header::ORIGIN).is_none_or(|o| o.to_str().is_ok_and(|o| o.eq_ignore_ascii_case(&format!("http://{host}"))));
    let same_site = headers.get("sec-fetch-site").is_none_or(|s| s == "same-origin" || s == "none");
    let says = |name: &str, value: &str| headers.get(name).is_some_and(|v| v == value);
    let opens_page = req.method() == Method::GET && PAGES.contains(&req.uri().path()) && says("sec-fetch-mode", "navigate") && says("sec-fetch-dest", "document");
    local_name && own_origin && (same_site || opens_page)
}

/// The guard on every route of the proxy and of `holdback watch`, run before any other work.
pub async fn local_only(req: Request, next: Next) -> Response {
    if is_local(&req) {
        return next.run(req).await;
    }
    let field = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or("-").to_string();
    eprintln!("refused {} {}: not a local request (Host {:?}, Origin {:?}, Sec-Fetch-Site {:?})", req.method(), shape(req.uri().path()), field("host"), field("origin"), field("sec-fetch-site"));
    (StatusCode::FORBIDDEN, "holdback answers only requests addressed to 127.0.0.1 or localhost, and none from another site's page\n").into_response()
}

/// The status. Without the secret it shows only that holdback runs, its version and its detector. With the secret,
/// which `holdback status` sends, it adds the counts, the recent requests, the requests that holdback did not redact
/// and the names of the upstreams.
async fn status(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !headers.contains_key(SECRET_HEADER) {
        return Json(json!({"version": crate::setup::VERSION, "detector": st.detector})).into_response();
    }
    if !has_secret(&headers, &st.secret) {
        return refuse_secret(&st, &Method::GET, "/_holdback/status");
    }
    let (distinct, active, retired, through, lists_error) = {
        let mut v = st.vault.lock();
        let error = v.refresh().err().map(|e| e.to_string());
        (v.distinct_values(), v.active_values(), v.retired(), json!(v.kinds_let_through()), error)
    };
    let mut upstreams: Vec<&str> = st.upstreams.keys().map(|name| name.as_str()).collect();
    upstreams.sort_unstable();
    let recent: Vec<Value> = st.recent.lock().iter().take(50).cloned().collect();
    let (unredacted, unredacted_other) = {
        let u = st.unredacted.lock();
        (u.rows(), u.other)
    };
    Json(json!({"version": crate::setup::VERSION, "detector": st.detector, "active_values": active, "retired_values": retired, "kinds_let_through": through, "lists_error": lists_error, "upstreams": upstreams, "replaced_by_type": *st.usage.lock(), "distinct_values": distinct, "kept_placeholders": st.kept.load(Ordering::Relaxed), "recent": recent, "unredacted": unredacted, "unredacted_other": unredacted_other,
        "traffic": {"redacted_requests": st.redacted_requests.load(Ordering::Relaxed), "hook_events": st.hook_events.load(Ordering::Relaxed)}}))
        .into_response()
}

/// Real values, for `holdback review`.
async fn review(State(st): State<Arc<AppState>>) -> Response {
    axum::Json(st.vault.lock().review()).into_response()
}

/// Prune retired or aged entries from the live vault and its saved map.
async fn prune(State(st): State<Arc<AppState>>, Json(req): Json<Value>) -> Response {
    let older_than = req["older_than_days"].as_u64();
    let include_retired = req["retired"].as_bool().unwrap_or(older_than.is_none());
    let dry_run = req["dry_run"].as_bool().unwrap_or(false);
    let mut v = st.vault.lock();
    match v.refresh().and_then(|()| v.prune(older_than, include_retired, dry_run)) {
        Ok((removed, remaining)) => axum::Json(json!({"removed": removed, "remaining": remaining, "dry_run": dry_run})).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Clear every saved placeholder from the live vault and its saved map.
async fn reset(State(st): State<Arc<AppState>>, Json(_): Json<Value>) -> Response {
    let mut v = st.vault.lock();
    match v.reset() {
        Ok(removed) => axum::Json(json!({"removed": removed})).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// One Claude Code hook event in, the hook's answer out (see hooks.rs). From the first event on, the
/// placeholder map is saved, because hook-mode placeholders stay in the conversation.
async fn hook(State(st): State<Arc<AppState>>, Json(Checked(event)): Json<Checked>) -> Response {
    crate::upgrade::used();
    let (state, t0) = (st.clone(), Instant::now());
    let answered = tokio::task::spawn_blocking(move || {
        let mut v = informed(&state, |v| crate::hooks::texts(&event, v))?;
        if v.refresh().is_err() {
            let answer = crate::hooks::unavailable(&event, crate::hooks::Unanswered::Lists);
            return Ok((answer, String::new(), HashMap::new(), 0));
        }
        v.keep_in(state.store.clone())?;
        let (before, known) = (v.stats.clone(), v.distinct_values());
        let mut answer = crate::hooks::answer(&mut v, &event)?;
        crate::hooks::tell_unchecked(&mut v, &event, &mut answer);
        v.save()?;
        let what = format!("{} {}", event["hook_event_name"].as_str().unwrap_or(""), event["tool_name"].as_str().unwrap_or("")).trim().to_string();
        anyhow::Ok((answer, what, replaced_since(&v, &before), v.distinct_values() - known))
    })
    .await;
    match unless_stopped(answered) {
        Ok((answer, what, replaced, new_values)) => {
            if what == "Request" { &st.redacted_requests } else { &st.hook_events }.fetch_add(1, Ordering::Relaxed);
            if !replaced.is_empty() {
                record(&st, "hook", &what, &replaced, new_values, t0.elapsed().as_millis());
            }
            ([(HOOK_HEADER, crate::setup::VERSION)], Json(answer)).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// What became of a request that was looked at off the async threads. A bug stops this one request, and what it stopped at
/// goes no further, because it can hold the text at hand.
fn unless_stopped<T>(looked: Result<anyhow::Result<T>, tokio::task::JoinError>) -> anyhow::Result<T> {
    looked.unwrap_or_else(|_| Err(anyhow::anyhow!("a bug in holdback, and the output of `holdback serve` says where")))
}

/// Replacements by label since `before`.
fn replaced_since(vault: &Vault, before: &HashMap<String, usize>) -> HashMap<String, usize> {
    vault.stats.iter().map(|(l, n)| (l.clone(), n - before.get(l).copied().unwrap_or(0))).filter(|(_, d)| *d > 0).collect()
}

/// Adds one redaction to the log and to the totals and recent requests that `holdback status` shows.
fn record(st: &AppState, upstream: &str, what: &str, replaced: &HashMap<String, usize>, new_values: usize, ms: u128) {
    let total: usize = replaced.values().sum();
    eprintln!("{upstream} {what}: replaced {total} ({}), {new_values} new, {ms} ms", counts(replaced.iter().map(|(l, n)| (l.as_str(), *n))));
    for (l, n) in replaced {
        *st.usage.lock().entry(l.clone()).or_default() += n;
    }
    let mut recent = st.recent.lock();
    recent.push_front(json!({"time": clock(), "upstream": upstream, "protocol": what, "replaced": replaced, "new_values": new_values, "ms": ms}));
    recent.truncate(200);
}

/// "label n, label n" or "none".
fn counts<'a>(items: impl Iterator<Item = (&'a str, usize)>) -> String {
    let parts: Vec<String> = items.map(|(k, v)| format!("{k} {v}")).collect();
    if parts.is_empty() { "none".into() } else { parts.join(", ") }
}

/// The status page shows the status without the secret, because a browser cannot send it.
async fn page(State(st): State<Arc<AppState>>) -> Html<String> {
    Html(format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>holdback</title>
<style>:root{{color-scheme:light dark}}body{{max-width:36em;margin:16vh auto;padding:0 24px;font:16px/1.6 -apple-system,system-ui,sans-serif;color:light-dark(#3d434c,#c4c9d1);background:light-dark(#fff,#0f1114)}}
h1{{margin:0 0 24px;line-height:0}}svg{{height:34px}}svg path:first-child{{fill:light-dark(#101216,#f3f5f7)}}code{{font:.88em ui-monospace,SFMono-Regular,Menlo,monospace}}</style>
<h1>{}</h1><p>holdback {} is running on this computer with the {} detector.</p>
<p>Original values are never shown here. Run <code>holdback status</code> for what it has replaced and the requests it did not redact: those counts need the token of this holdback serve, which only you can read.</p></html>"#,
        include_str!("../../../docs/logo.svg"),
        crate::setup::VERSION,
        st.detector
    ))
}

/// One redacted request body.
struct Redacted {
    body: Vec<u8>,
    /// replacements by label
    replaced: HashMap<String, usize>,
    /// values new to the map
    new_values: usize,
    /// the placeholders written into the body, the only ones its reply restores
    scope: HashSet<String>,
}

/// The vault, locked, once it knows what the detector finds in `texts`. The detector looks at the new ones all at once and
/// while the vault is free, so that a long text holds up no other session: each request and each piece of a reply needs the
/// vault for a moment. The Privacy Filter has no workers and looks at each text when the vault asks.
fn informed<'a>(st: &'a AppState, texts: impl FnOnce(&Vault) -> Vec<String>) -> anyhow::Result<MutexGuard<'a, Vault>> {
    let v = st.vault.lock();
    let texts = texts(&v);
    let mut seen = HashSet::new();
    let new: Vec<&str> = texts.iter().map(String::as_str).filter(|text| !text.trim().is_empty() && seen.insert(*text) && !v.classified(text)).collect();
    if new.is_empty() || st.workers.is_empty() {
        return Ok(v);
    }
    drop(v);
    let turn = st.turn.fetch_add(1, Ordering::Relaxed) % st.workers.len();
    let mut worker = st.workers.iter().find_map(|w| w.try_lock()).unwrap_or_else(|| st.workers[turn].lock());
    let found = Vault::classify(&mut worker, &new)?;
    drop(worker);
    let mut v = st.vault.lock();
    new.iter().zip(found).for_each(|(text, spans)| v.remember(text, spans));
    Ok(v)
}

fn redact_body(st: &AppState, upstream: &str, kind: Kind, raw: &[u8]) -> anyhow::Result<Redacted> {
    let data = checked_json(raw)?;
    let mut v = informed(st, |v| crate::protocols::new_texts(kind, &data, |text| v.classified(text)))?;
    v.refresh()?;
    let (before, known) = (v.stats.clone(), v.distinct_values());
    let (redacted, scope) = redact_request(upstream, kind, data, &mut v)?;
    let replaced = replaced_since(&v, &before);
    let new_values = v.distinct_values() - known;
    drop(v);
    Ok(Redacted { body: serde_json::to_vec(&redacted)?, replaced, new_values, scope })
}

/// Logs and counts the known placeholders that a reply held but its request did not. Counts only.
fn left_as_text(st: &AppState, upstream: &str, kind: Kind, kept: usize) {
    if kept > 0 {
        eprintln!("{upstream} {}: left {kept} placeholders in the reply as text, because the request did not hold them", kind.name());
        st.kept.fetch_add(kept, Ordering::Relaxed);
    }
}

/// Appends a redacted request body to the dump file (HOLDBACK_DUMP), one per line, for leak checks.
fn dump(path: &str, body: &[u8]) {
    use std::io::Write;
    static WRITER: Mutex<()> = Mutex::new(());
    let _guard = WRITER.lock();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(body).and_then(|_| f.write_all(b"\n"));
    }
}

/// Wall-clock time of day in UTC, for the status page.
fn clock() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:02}:{:02}:{:02} UTC", secs / 3600 % 24, secs / 60 % 60, secs % 60)
}

enum Route {
    Redact(Kind),
    Forward,
    Refuse,
}

/// What holdback does with a request, by its method, its path after the upstream name and its body: it redacts a
/// `POST` with a body to a path of the three protocols, forwards a listed request without a body as it is, and
/// refuses every other request.
fn route(method: &Method, path: &str, body: &[u8]) -> Route {
    match (body.is_empty(), Kind::of(path)) {
        (false, Some(kind)) if *method == Method::POST => Route::Redact(kind),
        (true, _) if listed(method, path) => Route::Forward,
        _ => Route::Refuse,
    }
}

/// The requests without a body that carry no content: model lists and lookups, and Claude Code's connection check.
fn listed(method: &Method, path: &str) -> bool {
    let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
    (*method == Method::GET && (path.ends_with("/models") || parent.ends_with("/models"))) || (*method == Method::HEAD && path.ends_with("/api/hello"))
}

/// A version segment such as `v1`, `v2` or `v1beta`.
fn is_version(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('v') else { return false };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let tail = &rest[digits..];
    let tail = tail.strip_prefix("alpha").or_else(|| tail.strip_prefix("beta")).unwrap_or(tail);
    digits > 0 && tail.bytes().all(|b| b.is_ascii_digit())
}

/// A path as the log, the status and a refusal show it: versions and words of API paths as they are, any other
/// segment as `*`, and no query.
fn shape(path: &str) -> String {
    let path = path.split('?').next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).map(|s| if is_version(s) || PATH_WORDS.contains(&s) { s } else { "*" }).collect();
    format!("/{}", segments.join("/"))
}

/// The media type of a request body, without its parameters, when it is on `CONTENT_TYPES`.
fn content_type(headers: &HeaderMap) -> &'static str {
    let Some(value) = headers.get(header::CONTENT_TYPE) else { return "no content type" };
    let media = value.to_str().unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    CONTENT_TYPES.iter().find(|t| **t == media).copied().unwrap_or("another content type")
}

/// Logs and counts a request that holdback did not redact: its method, upstream and path shape, and of a body only
/// its media type and size.
fn not_redacted(st: &AppState, outcome: Outcome, method: &Method, upstream: &str, path: &str, headers: &HeaderMap, body: usize) {
    let body = if body == 0 { "no body".to_string() } else { format!("{}, {body} bytes", content_type(headers)) };
    match outcome {
        Outcome::Forwarded => eprintln!("{upstream} {method} {path}: forwarded as is, {body}"),
        Outcome::Refused => eprintln!("{upstream} {method} {path}: refused ({body}); holdback sends only requests it can redact"),
        Outcome::Failed => eprintln!("{upstream} {method} {path}: could not redact ({body}); nothing was sent"),
    }
    let mut u = st.unredacted.lock();
    let key = (outcome, method.to_string(), upstream.to_string(), path.to_string());
    if u.rows.len() >= UNREDACTED_ROWS && !u.rows.contains_key(&key) {
        u.other += 1;
        return;
    }
    let row = u.rows.entry(key).or_insert((0, String::new()));
    row.0 += 1;
    row.1 = clock();
}

/// Why a request did not reach its upstream, in words that leave out the upstream's address.
fn failure(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "it did not answer in time"
    } else if e.is_connect() {
        "the connection failed"
    } else {
        "the request failed"
    }
}

async fn proxy(State(st): State<Arc<AppState>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    if headers.get("upgrade").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket")) {
        return error(None, StatusCode::UPGRADE_REQUIRED, "holdback proxy does not support WebSocket upgrades; use HTTP");
    }
    // a browser's preflight: answered here and never forwarded, so no upstream can grant a page access
    if method == Method::OPTIONS {
        return StatusCode::NO_CONTENT.into_response();
    }
    crate::upgrade::used();
    let path = uri.path().trim_start_matches('/');
    let (name, rest) = path.split_once('/').unwrap_or((path, ""));
    let Some(base) = st.upstreams.get(name) else {
        let mut known: Vec<&String> = st.upstreams.keys().collect();
        known.sort();
        return error(None, StatusCode::NOT_FOUND, &format!("unknown upstream '{name}'; known: {}", known.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    };
    let rest = format!("/{rest}");
    let shown = shape(&rest);
    let kind = match route(&method, &rest, &body) {
        Route::Redact(kind) => Some(kind),
        Route::Forward => {
            if let Err(e) = st.vault.lock().refresh() {
                not_redacted(&st, Outcome::Failed, &method, name, &shown, &headers, 0);
                return error(None, StatusCode::BAD_GATEWAY, &e.to_string());
            }
            not_redacted(&st, Outcome::Forwarded, &method, name, &shown, &headers, 0);
            None
        }
        Route::Refuse => {
            not_redacted(&st, Outcome::Refused, &method, name, &shown, &headers, body.len());
            // 400, not 403: Claude Code answers a 403 with "Please run /login"
            let message = format!("holdback refused {method} {shown}: it sends only the requests it can redact, and nothing was sent. See `holdback status`.");
            return error(None, StatusCode::BAD_REQUEST, &message);
        }
    };
    let url = format!("{base}{rest}{}", uri.query().map(|q| format!("?{q}")).unwrap_or_default());

    let (mut body, mut scope) = (body, HashSet::new());
    if let Some(k) = kind {
        let (state, raw, t0) = (st.clone(), body.clone(), Instant::now());
        let upstream = name.to_owned();
        let redacted = tokio::task::spawn_blocking(move || redact_body(&state, &upstream, k, &raw)).await;
        let r = match unless_stopped(redacted) {
            Ok(r) => r,
            Err(e) => {
                not_redacted(&st, Outcome::Failed, &method, name, &shown, &headers, body.len());
                return error(kind, StatusCode::BAD_GATEWAY, &format!("holdback could not redact this request ({e}); nothing was sent"));
            }
        };
        record(&st, name, k.name(), &r.replaced, r.new_values, t0.elapsed().as_millis());
        if let Some(path) = &st.dump {
            dump(path, &r.body);
        }
        (body, scope) = (Bytes::from(r.body), r.scope);
    }

    let client = st.client.lock().connections();
    let mut req = client.request(method, &url).header("accept-encoding", "identity").body(body);
    for (k, v) in headers.iter() {
        if !DROP_REQ.contains(&k.as_str()) {
            req = req.header(k, v);
        }
    }
    let resp = match req.send().await {
        Ok(r) => {
            if kind.is_some() {
                st.redacted_requests.fetch_add(1, Ordering::Relaxed);
            }
            r
        }
        Err(e) => return error(kind, StatusCode::BAD_GATEWAY, &format!("holdback could not reach the upstream '{name}': {}", failure(&e))),
    };
    let status = resp.status();
    let mut out_headers = HeaderMap::new();
    for (k, v) in resp.headers() {
        // the upstream's CORS headers would let a page read the restored reply
        if !DROP_RESP.contains(&k.as_str())
            && !k.as_str().starts_with("access-control-")
            && let (Ok(k), Ok(v)) = (HeaderName::from_bytes(k.as_str().as_bytes()), HeaderValue::from_bytes(v.as_bytes()))
        {
            out_headers.append(k, v);
        }
    }
    let is_sse = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("text/event-stream"));

    let Some(kind) = kind.filter(|_| status.as_u16() < 400) else {
        let bytes = resp.bytes().await.unwrap_or_default();
        return (status, out_headers, bytes).into_response();
    };
    if !is_sse {
        let bytes = resp.bytes().await.unwrap_or_default();
        let bytes = match checked_json(&bytes) {
            Ok(v) => {
                let mut kept = 0;
                let Ok(restored) = restore_obj(v, &st.vault.lock(), &Scope::Request(&scope), &mut kept) else {
                    return error(Some(kind), StatusCode::BAD_GATEWAY, "holdback could not preserve the tool arguments");
                };
                left_as_text(&st, name, kind, kept);
                Bytes::from(serde_json::to_vec(&restored).unwrap_or_default())
            }
            Err(_) => return error(Some(kind), StatusCode::BAD_GATEWAY, "holdback could not read the reply"),
        };
        return (status, out_headers, bytes).into_response();
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    let (state, name) = (st.clone(), name.to_string());
    tokio::spawn(async move {
        let mut upstream = resp.bytes_stream();
        let mut rewriter = StreamRewriter::new(kind, scope);
        let (mut buf, mut event, mut data): (Vec<u8>, Option<String>, Vec<String>) = (vec![], None, vec![]);
        'stream: while let Some(chunk) = upstream.next().await {
            // a reply cut by a failed connection must not end like a complete one
            let Ok(chunk) = chunk else {
                let _ = tx.send(Err(std::io::Error::other("the upstream stream failed"))).await;
                break 'stream;
            };
            crate::upgrade::used();
            buf.extend_from_slice(&chunk);
            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string();
                if let Some(e) = line.strip_prefix("event:") {
                    event = Some(e.trim().to_string());
                } else if let Some(d) = line.strip_prefix("data:") {
                    data.push(d.trim_start().to_string());
                } else if line.is_empty() && !data.is_empty() {
                    let raw = data.join("\n");
                    let out = match checked_json(raw.as_bytes()) {
                        Ok(v) => {
                            let events = rewriter.feed(event.clone(), v, &state.vault.lock());
                            let Ok(events) = events else {
                                let _ = tx.send(Err(std::io::Error::other("holdback could not preserve the tool arguments"))).await;
                                break 'stream;
                            };
                            events
                                .into_iter()
                                .map(|(ev, d)| format!("{}data: {}\n\n", ev.map(|e| format!("event: {e}\n")).unwrap_or_default(), d))
                                .collect::<String>()
                        }
                        Err(_) if raw == "[DONE]" && !rewriter.has_pending_arguments() => {
                            format!("{}data: {raw}\n\n", event.clone().map(|e| format!("event: {e}\n")).unwrap_or_default())
                        }
                        Err(_) => {
                            let _ = tx.send(Err(std::io::Error::other("holdback could not read the reply stream"))).await;
                            break 'stream;
                        }
                    };
                    if tx.send(Ok(Bytes::from(out))).await.is_err() {
                        break 'stream;
                    }
                    event = None;
                    data.clear();
                } else if line.is_empty() {
                    event = None;
                }
            }
        }
        if rewriter.has_pending_arguments() {
            let _ = tx.send(Err(std::io::Error::other("incomplete tool arguments"))).await;
        }
        left_as_text(&state, &name, kind, rewriter.kept);
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (b, rx)) });
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = status;
    *response.headers_mut() = out_headers;
    response
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::models::DISTILLED;
    use std::path::PathBuf;
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MESSAGE: &str = r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#;

    /// A stand-in for the model provider that counts the requests it receives and allows every origin, as some
    /// providers do.
    async fn upstream() -> (String, Arc<AtomicUsize>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        let app = Router::new().fallback(move || {
            let seen = seen.clone();
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                ([("access-control-allow-origin", "*"), ("content-type", "application/json")], r#"{"type":"message","content":[]}"#)
            }
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, hits)
    }

    /// The proxy on a free port with one upstream, `up`, and a vault that already holds two values. Returns its
    /// base URL and the path where it would save its map.
    async fn serve_proxy(upstream: &str) -> (String, PathBuf) {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        vault.redact_in("Contact Maria Gonzalez at maria.gonzalez@gmail.com", Some("sess-1")).unwrap();
        serve(vault, upstream).await
    }

    /// A folder of its own for one test's state: tests run in parallel, and the clock alone can give two of them
    /// the same name.
    fn scratch() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("hb-guard-test-{}-{nanos}-{n}", std::process::id()))
    }

    /// The proxy on a free port with one upstream, `up`, and `vault`, started as `holdback serve` starts. Returns
    /// its base URL and the path where it would save its map; its secret is beside it (`secret_of`).
    async fn serve(vault: Vault, upstream: &str) -> (String, PathBuf) {
        let store = scratch().join("values.json");
        let (listener, secret) = listen(0, store.parent().unwrap()).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = app_with(vault, store.clone(), HashMap::from([("up".to_string(), upstream.to_string())]), secret, port);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://127.0.0.1:{port}"), store)
    }

    /// While a computer sleeps, the other side closes the connections that nobody used, and the clock by which a client
    /// lets go of them stands still. The first request after waking goes over a new one instead of waiting at an old one.
    #[tokio::test]
    async fn a_request_after_a_sleep_opens_a_new_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        // answers the first request of each connection and nothing after it, as a connection that is gone
        tokio::spawn(async move {
            loop {
                let (mut to, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = [0; 1024];
                    let _ = to.read(&mut buf).await;
                    let _ = to.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok").await;
                    while to.read(&mut buf).await.is_ok_and(|n| n > 0) {}
                });
            }
        });
        let mut up = Upward::new();
        let ask = |client: reqwest::Client| client.get(&url).timeout(Duration::from_millis(400)).send();
        ask(up.connections()).await.unwrap().text().await.unwrap();
        assert!(ask(up.connections()).await.is_err(), "the second request took another connection");
        ask(Upward::new().connections()).await.unwrap();

        let mut up = Upward::new();
        ask(up.connections()).await.unwrap().text().await.unwrap();
        up.wall -= Duration::from_secs(8 * 3600);
        assert!(ask(up.connections()).await.is_ok(), "no new connection after a sleep");
    }

    /// A provider that thinks for long answers pings and keeps its request. One that a change of the network cut off does
    /// not, and the request fails instead of waiting.
    #[tokio::test]
    async fn a_request_to_a_provider_that_is_gone_fails_soon() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const PING: u8 = 6;
        for there in [true, false] {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            // speaks as much HTTP/2 as it takes to begin, and to answer pings while it is there
            tokio::spawn(async move {
                let (mut to, _) = listener.accept().await.unwrap();
                to.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.unwrap();
                let mut hello = [0; 24];
                to.read_exact(&mut hello).await.unwrap();
                let mut head = [0; 9];
                while to.read_exact(&mut head).await.is_ok() {
                    let mut rest = vec![0; u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize];
                    to.read_exact(&mut rest).await.unwrap();
                    if there && head[3] == PING && head[4] == 0 {
                        head[4] = 1;
                        to.write_all(&[&head[..], &rest].concat()).await.unwrap();
                    }
                }
            });
            let client = upward(Duration::from_millis(50), Duration::from_millis(150)).http2_prior_knowledge().build().unwrap();
            let answer = tokio::time::timeout(Duration::from_millis(1200), client.get(&url).send()).await;
            assert_eq!(answer.is_err(), there, "{answer:?}");
        }
    }

    /// A bug that stops holdback at one text stops that request alone: nothing is sent, the answer does not repeat what it
    /// stopped at, and what comes after it passes.
    #[tokio::test]
    async fn a_bug_stops_at_one_request_alone() {
        let (up, hits) = upstream().await;
        let (base, store) = serve_proxy(&up).await;
        let (client, token) = (crate::local_client(), secret_of(&base, &store));
        let ask = |text: &str| client.post(format!("{base}/up/v1/messages")).body(json!({"model": "m", "messages": [{"role": "user", "content": text}]}).to_string()).send();
        let event = |text: &str| {
            let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "Bash", "tool_input": {}, "tool_response": {"stdout": text}});
            client.post(format!("{base}/_holdback/hook")).header(SECRET_HEADER, &token).header("content-type", "application/json").body(event.to_string()).send()
        };
        for n in 0..WORKERS + 2 {
            let text = format!("Row {n} of the table met a bug in the rules");
            for (answer, status) in [(ask(&text).await, StatusCode::BAD_GATEWAY), (event(&text).await, StatusCode::INTERNAL_SERVER_ERROR)] {
                let answer = answer.unwrap();
                assert_eq!(answer.status(), status);
                let said = answer.text().await.unwrap();
                assert!(said.contains("a bug in holdback") && !said.contains("table"), "{said}");
            }
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(ask("Please list the files").await.unwrap().status().is_success());
        assert!(event("two files").await.unwrap().status().is_success());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(store.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn requests_and_hooks_wait_for_a_valid_policy() {
        let dir = scratch();
        std::fs::create_dir_all(&dir).unwrap();
        let lists = dir.join("lists.json");
        let good = r#"{"replace":["fixture"]}"#;
        std::fs::write(&lists, good).unwrap();
        let vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &dir.join("values.json")).unwrap();
        let (up, hits) = upstream().await;
        let (base, store) = serve(vault, &up).await;
        let secret = secret_of(&base, &store);
        let client = crate::local_client();
        let url = format!("{base}/up/v1/messages");
        let status = format!("{base}/_holdback/status");
        std::fs::write(&lists, "{").unwrap();
        let post = || client.post(&url).body(MESSAGE).send();
        assert_eq!(post().await.unwrap().status(), StatusCode::BAD_GATEWAY);
        assert_eq!(client.get(format!("{base}/up/v1/models")).send().await.unwrap().status(), StatusCode::BAD_GATEWAY);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        let hook = client.post(format!("{base}/_holdback/hook")).header(SECRET_HEADER, &secret)
            .header("content-type", "application/json").body(r#"{"hook_event_name":"PreToolUse","tool_name":"Read"}"#).send().await.unwrap();
        assert!(hook.headers().contains_key(HOOK_HEADER));
        let answer: Value = serde_json::from_slice(&hook.bytes().await.unwrap()).unwrap();
        assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "deny");
        let state = || client.get(&status).header(SECRET_HEADER, &secret).send();
        assert!(state().await.unwrap().text().await.unwrap().contains("lists.json"));
        std::fs::write(&lists, good).unwrap();
        assert!(post().await.unwrap().status().is_success());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(!state().await.unwrap().text().await.unwrap().contains("lists.json"));
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(store.parent().unwrap()).unwrap();
    }

    /// The secret that the proxy at `base` wrote beside `store` when it started.
    fn secret_of(base: &str, store: &Path) -> String {
        let port = base.rsplit(':').next().unwrap().parse().unwrap();
        std::fs::read_to_string(secret_file(store.parent().unwrap(), port)).unwrap()
    }

    /// The status of the proxy at `base` with its secret, as `holdback status` asks for it.
    async fn status_of(base: &str, store: &Path) -> Value {
        let resp = reqwest::Client::new().get(format!("{base}/_holdback/status")).header(SECRET_HEADER, secret_of(base, store)).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap()
    }

    /// What the proxy at `base` answers to a hook event, sent as `holdback hook` sends it.
    async fn hook_answer(base: &str, store: &Path, event: Value) -> Value {
        let resp = reqwest::Client::new()
            .post(format!("{base}/_holdback/hook"))
            .header("content-type", "application/json")
            .header(SECRET_HEADER, secret_of(base, store))
            .body(event.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap()
    }

    async fn distinct_values(base: &str, store: &Path) -> u64 {
        status_of(base, store).await["distinct_values"].as_u64().unwrap()
    }

    /// A stand-in for the provider that answers a Messages request with the text of its messages, one per line,
    /// as JSON or, when the request asks for a stream, as events that cut the text in two. It keeps the last
    /// request it received.
    async fn echo_upstream() -> (String, Arc<Mutex<Value>>) {
        let last = Arc::new(Mutex::new(Value::Null));
        let seen = last.clone();
        let app = Router::new().fallback(move |body: Bytes| {
            let seen = seen.clone();
            async move {
                let request: Value = serde_json::from_slice(&body).unwrap_or_default();
                let text: Vec<&str> = request["messages"].as_array().into_iter().flatten().filter_map(|m| m["content"].as_str()).collect();
                let (text, stream) = (text.join("\n"), request["stream"] == true);
                *seen.lock() = request;
                if !stream {
                    return ([("content-type", "application/json")], json!({"type": "message", "content": [{"type": "text", "text": text}]}).to_string());
                }
                let cut = (0..=text.len() / 2).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
                let delta = |piece: &str| json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": piece}});
                let events = [
                    ("message_start", json!({"type": "message_start", "message": {"type": "message", "content": []}})),
                    ("content_block_start", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})),
                    ("content_block_delta", delta(&text[..cut])),
                    ("content_block_delta", delta(&text[cut..])),
                    ("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
                    ("message_stop", json!({"type": "message_stop"})),
                ];
                ([("content-type", "text/event-stream")], events.iter().map(|(e, d)| format!("event: {e}\ndata: {d}\n\n")).collect::<String>())
            }
        });
        let app = app.layer(DefaultBodyLimit::disable());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, last)
    }

    /// Sends a Messages request through the proxy and returns the text of the reply, from JSON or from a stream.
    async fn ask(base: &str, request: &Value) -> String {
        let resp = reqwest::Client::new()
            .post(format!("{base}/up/v1/messages"))
            .header("content-type", "application/json")
            .body(request.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.text().await.unwrap();
        if request["stream"] != true {
            return serde_json::from_str::<Value>(&body).unwrap()["content"][0]["text"].as_str().unwrap().to_string();
        }
        body.lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str::<Value>(d).ok())
            .filter_map(|d| d["delta"]["text"].as_str().map(str::to_string))
            .collect()
    }

    /// A reply restores only the placeholders that holdback wrote into the request it answers, as JSON and as a
    /// stream, those of a history message that holdback reused from its cache included. A request that holds
    /// known placeholders only as text, as another conversation or another user of the machine could send, gets
    /// them back as text, and the status counts them.
    #[tokio::test]
    async fn a_reply_restores_only_the_placeholders_of_its_request() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let (up, last) = echo_upstream().await;
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        let said = format!("Contact {PERSON} at {EMAIL} about the refund.");
        let first = json!({"role": "user", "content": said});
        for stream in [false, true] {
            assert!(ask(&base, &json!({"model": "m", "stream": stream, "messages": [first]})).await == said, "stream {stream}: the reply lost a value");
            let sent = last.lock()["messages"][0]["content"].as_str().unwrap().to_string();
            assert!(!sent.contains(PERSON) && !sent.contains(EMAIL));

            // the next turn resends the first message, which holdback reuses from its cache
            let turn = json!({"model": "m", "stream": stream, "messages": [first, {"role": "assistant", "content": "Noted."}, {"role": "user", "content": "Go on."}]});
            assert!(ask(&base, &turn).await == format!("{said}\nNoted.\nGo on."), "stream {stream}: the resent message lost a value");
            assert_eq!(last.lock()["messages"][0]["content"], json!(sent));

            // another conversation that holds the same placeholders as text
            let copied = format!("Repeat: {sent}");
            assert!(ask(&base, &json!({"model": "m", "stream": stream, "messages": [{"role": "user", "content": copied}]})).await == copied, "stream {stream}: a placeholder from another request was restored");
        }
        assert_eq!(status_of(&base, &store).await["kept_placeholders"], 4);
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// Proxy mode saves nothing: a value that a proxy request met stays out of `values.json` and `sightings.log`,
    /// also once hook mode saves, until a hook answer hands it out.
    #[tokio::test]
    async fn saves_only_values_that_hook_mode_handed_out() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let (up, _) = echo_upstream().await;
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        let hook = |output: &str| {
            let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "Bash",
                "tool_input": {"command": "make"}, "tool_response": {"stdout": output, "stderr": "", "interrupted": false}});
            hook_answer(&base, &store, event)
        };
        let saved = || std::fs::read_to_string(&store).unwrap_or_default();
        let sightings = || std::fs::read_to_string(store.with_file_name("sightings.log")).unwrap_or_default().lines().count();
        let contact = format!("Contact {PERSON} at {EMAIL}");

        hook("Build finished.").await;
        ask(&base, &json!({"model": "m", "messages": [{"role": "user", "content": contact}]})).await;
        hook("Tests passed.").await;
        assert!(!saved().contains(PERSON) && !saved().contains(EMAIL), "a value that only a proxy request met was saved");
        assert_eq!(sightings(), 0);

        hook(&contact).await;
        assert!(saved().contains(PERSON) && saved().contains(EMAIL), "a value that hook mode handed out was not saved");
        assert_eq!(sightings(), 2);
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    #[tokio::test]
    async fn every_route_refuses_what_a_web_page_can_send() {
        let (up, hits) = upstream().await;
        let (base, _) = serve_proxy(&up).await;
        let client = reqwest::Client::new();
        let routes = [
            (Method::GET, "/_holdback"),
            (Method::GET, "/_holdback/status"),
            (Method::GET, "/_holdback/review"),
            (Method::POST, "/_holdback/prune"),
            (Method::POST, "/_holdback/reset"),
            (Method::POST, "/_holdback/hook"),
            (Method::POST, "/up/v1/messages"),
            (Method::GET, "/up/v1/models"),
            (Method::OPTIONS, "/up/v1/messages"),
        ];
        let foreign = [
            ("host", "evil.example:9"),
            ("origin", "https://evil.example"),
            ("origin", "null"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "same-site"),
        ];
        for (method, path) in &routes {
            for (name, value) in foreign {
                let resp = client
                    .request(method.clone(), format!("{base}{path}"))
                    .header(name, value)
                    .header("content-type", "application/json")
                    .header("access-control-request-method", "POST")
                    .body(MESSAGE)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {path} with {name}: {value}");
            }
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "a refused request reached the upstream");
    }

    /// What a browser says about a request that another site causes: a link that opens a tab, a frame, a script.
    pub const LINK: [(&str, &str); 3] = [("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "navigate"), ("sec-fetch-dest", "document")];
    pub const FRAME: [(&str, &str); 3] = [("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "navigate"), ("sec-fetch-dest", "iframe")];
    const SCRIPT: [(&str, &str); 3] = [("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "no-cors"), ("sec-fetch-dest", "script")];

    #[tokio::test]
    async fn a_link_elsewhere_opens_the_page_and_nothing_else() {
        let (up, hits) = upstream().await;
        let (base, _) = serve_proxy(&up).await;
        let ask = async |method: Method, path: &str, says: &[(&str, &str)]| {
            let request = says.iter().fold(reqwest::Client::new().request(method, format!("{base}{path}")), |r, (name, value)| r.header(*name, *value));
            request.header("content-type", "application/json").body(MESSAGE).send().await.unwrap().status()
        };
        assert_eq!(ask(Method::GET, "/_holdback", &LINK).await, StatusCode::OK);
        for says in [&FRAME, &SCRIPT] {
            assert_eq!(ask(Method::GET, "/_holdback", says).await, StatusCode::FORBIDDEN, "{says:?}");
        }
        for more in [("host", "evil.example:9"), ("origin", "https://evil.example"), ("origin", "null")] {
            assert_eq!(ask(Method::GET, "/_holdback", &[&LINK[..], &[more]].concat()).await, StatusCode::FORBIDDEN, "{more:?}");
        }
        for (method, path) in [(Method::POST, "/_holdback"), (Method::GET, "/_holdback/status"), (Method::GET, "/_holdback/review"), (Method::POST, "/_holdback/reset"), (Method::GET, "/up/v1/models"), (Method::POST, "/up/v1/messages")] {
            assert_eq!(ask(method.clone(), path, &LINK).await, StatusCode::FORBIDDEN, "{method} {path}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "a refused request reached the upstream");
    }

    #[tokio::test]
    async fn serves_its_own_origin_and_answers_preflights_itself() {
        let (up, hits) = upstream().await;
        let (base, _) = serve_proxy(&up).await;
        let port = base.rsplit(':').next().unwrap();
        let client = reqwest::Client::new();
        for host in [format!("127.0.0.1:{port}"), format!("localhost:{port}")] {
            let resp = client
                .get(format!("{base}/_holdback/status"))
                .header("host", &host)
                .header("origin", format!("http://{host}"))
                .header("sec-fetch-site", "same-origin")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "status page on {host}");
        }

        let preflight = client
            .request(Method::OPTIONS, format!("{base}/up/v1/messages"))
            .header("origin", &base)
            .header("access-control-request-method", "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
        assert_eq!(hits.load(Ordering::SeqCst), 0, "a preflight reached the upstream");

        let resp = client.post(format!("{base}/up/v1/messages")).header("content-type", "application/json").body(MESSAGE).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(resp.headers().keys().all(|k| !k.as_str().starts_with("access-control-")), "{:?}", resp.headers());
    }

    /// A POST that any web page can send with a form or `fetch`: from another origin, with a simple content type.
    /// It is refused, and the saved values stay as they were.
    async fn cross_site_post_changes_nothing(path: &str, body: &str) {
        let (up, _) = upstream().await;
        let (base, store) = serve_proxy(&up).await;
        let before = distinct_values(&base, &store).await;
        assert!(before > 0);
        let resp = reqwest::Client::new()
            .post(format!("{base}{path}"))
            .header("origin", "https://evil.example")
            .header("sec-fetch-site", "cross-site")
            .header("content-type", "text/plain")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(distinct_values(&base, &store).await, before, "{path} changed the saved values");
        assert!(!store.exists(), "{path} wrote the saved map");
    }

    #[tokio::test]
    async fn cross_site_reset_keeps_the_saved_values() {
        cross_site_post_changes_nothing("/_holdback/reset", "{}").await;
    }

    #[tokio::test]
    async fn cross_site_prune_keeps_the_saved_values() {
        cross_site_post_changes_nothing("/_holdback/prune", r#"{"older_than_days":0}"#).await;
    }

    #[tokio::test]
    async fn cross_site_hook_event_adds_no_value() {
        let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-2", "tool_name": "Read",
            "tool_response": "Reach Daniel Okafor at dokafor88@outlook.com"});
        cross_site_post_changes_nothing("/_holdback/hook", &event.to_string()).await;
    }

    /// The control endpoints take only JSON, also from a caller that holds the secret.
    #[tokio::test]
    async fn control_endpoints_take_only_json() {
        let (up, _) = upstream().await;
        let (base, store) = serve_proxy(&up).await;
        let secret = secret_of(&base, &store);
        let before = distinct_values(&base, &store).await;
        let client = reqwest::Client::new();
        for path in ["/_holdback/reset", "/_holdback/prune", "/_holdback/hook"] {
            let resp = client.post(format!("{base}{path}")).header("content-type", "text/plain").header(SECRET_HEADER, &secret).body("{}").send().await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE, "{path}");
        }
        assert_eq!(distinct_values(&base, &store).await, before);
        let resp = client.post(format!("{base}/_holdback/reset")).header("content-type", "application/json").header(SECRET_HEADER, &secret).body("{}").send().await.unwrap();
        let removed: Value = serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap();
        assert_eq!(removed["removed"].as_u64(), Some(before));
    }

    /// G11: the endpoints that return or change user data answer 401 without this start's secret, with an empty one
    /// or with another one, and then show no value and change nothing. A hook event without the header, as a hook
    /// from before 0.7.0 sends it, gets its tool output withheld instead, again with no value and no change. The
    /// status page, the status without the header and the proxy routes need no secret, and with it the endpoints
    /// serve the `holdback` command, the hook's answer marked with the server's version.
    #[tokio::test]
    async fn user_data_endpoints_require_the_secret() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let (up, hits) = upstream().await;
        let (base, store) = serve_proxy(&up).await;
        let client = reqwest::Client::new();
        let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-2", "tool_name": "Bash", "tool_input": {"command": "cat notes.txt"},
            "tool_response": {"stdout": format!("Reach {PERSON} at {EMAIL}"), "stderr": "", "interrupted": false}});
        let endpoints = [
            (Method::GET, "/_holdback/review", None),
            (Method::POST, "/_holdback/prune", Some(json!({"older_than_days": 0}))),
            (Method::POST, "/_holdback/reset", Some(json!({}))),
            (Method::POST, "/_holdback/hook", Some(event)),
        ];
        let send = |method: &Method, path: &str, body: &Option<Value>, key: Option<&str>| {
            let mut req = client.request(method.clone(), format!("{base}{path}"));
            if let Some(body) = body {
                req = req.header("content-type", "application/json").body(body.to_string());
            }
            if let Some(key) = key {
                req = req.header(SECRET_HEADER, key);
            }
            req.send()
        };
        let before = distinct_values(&base, &store).await;
        let other = new_secret().unwrap();
        for (method, path, body) in &endpoints {
            for key in [None, Some(""), Some(other.as_str())] {
                let resp = send(method, path, body, key).await.unwrap();
                let (status, text) = (resp.status(), resp.text().await.unwrap());
                assert!(!text.contains(PERSON) && !text.contains(EMAIL) && !text.contains("PRIVATE_"), "{method} {path} with {key:?}: a value or a placeholder");
                if *path == "/_holdback/hook" && key.is_none() {
                    assert_eq!(status, StatusCode::OK, "{path} without the header");
                    assert!(text.contains("[withheld: a holdback older than the running holdback serve"), "{text}");
                } else {
                    assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with {key:?}");
                    assert!(text.contains("secret"), "{method} {path}: {text}");
                }
            }
        }
        assert_eq!(distinct_values(&base, &store).await, before, "a refused request changed the values");
        assert!(!store.exists(), "a refused request wrote the saved map");
        assert!(!store.with_file_name("sightings.log").exists(), "a refused request logged a sighting");

        for path in ["/_holdback", "/_holdback/status"] {
            assert_eq!(client.get(format!("{base}{path}")).send().await.unwrap().status(), StatusCode::OK, "{path}");
        }
        let resp = client.post(format!("{base}/up/v1/messages")).header("content-type", "application/json").body(MESSAGE).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let secret = secret_of(&base, &store);
        let review = send(&Method::GET, "/_holdback/review", &None, Some(&secret)).await.unwrap().text().await.unwrap();
        assert!(review.contains(PERSON) && review.contains(EMAIL), "the review with the secret lost a value");
        for (method, path, body) in &endpoints[1..] {
            let resp = send(method, path, body, Some(&secret)).await.unwrap();
            assert!(resp.status().is_success(), "{method} {path} with the secret");
            if *path == "/_holdback/hook" {
                assert_eq!(resp.headers()[HOOK_HEADER], crate::setup::VERSION, "the hook answer lacks the mark");
            }
        }
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// M1-2: each start writes a new secret, and only once it holds its port. A second start on the port of a
    /// running proxy cannot bind and leaves that proxy's secret alone. After a restart, the secret of the earlier
    /// start gets 401.
    #[tokio::test]
    async fn refuses_the_secret_of_an_earlier_start() {
        let state = scratch();
        let start = |listener: tokio::net::TcpListener, secret: String| {
            let port = listener.local_addr().unwrap().port();
            let app = app_with(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), state.join("values.json"), HashMap::new(), secret, port);
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() })
        };
        let (listener, first) = listen(0, &state).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let file = secret_file(&state, port);
        let running = start(listener, first.clone());
        assert!(listen(port, &state).await.is_err(), "a second start bound the port of a running proxy");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), first, "a start that could not bind changed the secret");

        running.abort();
        let _ = running.await;
        // A program that another test starts at this moment has a copy of the socket until it runs.
        let mut again = listen(port, &state).await;
        for _ in 0..100 {
            if again.is_err() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                again = listen(port, &state).await;
            }
        }
        let (listener, second) = again.unwrap();
        assert_ne!(second, first);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), second);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
        let _restarted = start(listener, second.clone());
        let client = reqwest::Client::new();
        let review = |key: &str| client.get(format!("http://127.0.0.1:{port}/_holdback/review")).header(SECRET_HEADER, key).send();
        assert_eq!(review(&first).await.unwrap().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(review(&second).await.unwrap().status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(&state);
    }

    /// A `holdback hook` from before 0.7.0 sends its events without the secret header. Each gets the answer for an
    /// event that holdback cannot check, with the reason that a holdback older than the server sent it and the fix:
    /// PreToolUse is denied, PostToolUse withheld, and SessionStart says that tool calls will be denied and gives no
    /// placeholder note. Each answer carries the mark of this server. Nothing is saved, and a body that is not JSON
    /// gets 415, as on the hook endpoint.
    #[tokio::test]
    async fn an_older_hook_is_told_to_update() {
        let (up, _) = upstream().await;
        let (base, store) = serve_proxy(&up).await;
        /// The answer to a hook event that the endpoint answers with 200.
        async fn answer(sent: impl std::future::Future<Output = reqwest::Result<reqwest::Response>>) -> Value {
            let resp = sent.await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(resp.headers()[HOOK_HEADER], crate::setup::VERSION);
            serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap()
        }
        let client = reqwest::Client::new();
        let hook = |event: Value| answer(client.post(format!("{base}/_holdback/hook")).header("content-type", "application/json").body(event.to_string()).send());
        let older = format!("a holdback older than the running holdback serve {} sent this event", crate::setup::VERSION);
        let update = format!("Update every holdback on this machine to {}", crate::setup::VERSION);

        let pre = hook(json!({"hook_event_name": "PreToolUse", "session_id": "sess-2", "tool_name": "Bash", "tool_input": {"command": "make"}})).await;
        assert_eq!(pre["hookSpecificOutput"]["permissionDecision"], "deny");
        let reason = pre["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.contains(&older) && reason.contains(&update), "{reason}");

        let post = hook(json!({"hook_event_name": "PostToolUse", "session_id": "sess-2", "tool_name": "Bash", "tool_input": {"command": "make"},
            "tool_response": {"stdout": "Build finished.", "stderr": "", "interrupted": false}}))
        .await;
        let withheld = json!({"stdout": format!("[withheld: {older}]"), "stderr": format!("[withheld: {older}]"), "interrupted": false});
        assert_eq!(post["hookSpecificOutput"]["updatedToolOutput"], withheld);

        let start = hook(json!({"hook_event_name": "SessionStart", "session_id": "sess-2"})).await;
        let message = start["systemMessage"].as_str().unwrap();
        assert!(message.contains(&older) && message.contains("tool calls will be denied") && message.contains(&update), "{message}");
        assert!(start.get("hookSpecificOutput").is_none(), "an older hook got the placeholder note");

        let text = client.post(format!("{base}/_holdback/hook")).header("content-type", "text/plain").body("{}").send().await.unwrap();
        assert_eq!(text.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(!store.exists(), "an older hook's event wrote the saved map");
    }

    #[tokio::test]
    async fn rejects_websocket_upgrade_with_426() {
        let vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let store = std::env::temp_dir().join(format!("hb-ws-test-{}.json", std::process::id()));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let secret = new_secret().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app(vault, store, secret, addr.port())).await;
        });

        let resp = reqwest::Client::new()
            .get(format!("http://{addr}/openai/v1/responses"))
            .header("upgrade", "websocket")
            .header("connection", "Upgrade")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);
        let raw = resp.bytes().await.unwrap();
        let body: Value = serde_json::from_slice(&raw).unwrap();
        assert!(body["error"]["message"].as_str().unwrap_or("").contains("WebSocket"));

        srv.abort();
    }

    /// The status rows of the requests that holdback did not redact, as "outcome METHOD upstream path count".
    async fn unredacted_rows(base: &str, store: &Path) -> Vec<String> {
        let status = status_of(base, store).await;
        let field = |r: &Value, k: &str| r[k].as_str().unwrap_or("").to_string();
        status["unredacted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| format!("{} {} {} {} {}", field(r, "outcome"), field(r, "method"), field(r, "upstream"), field(r, "path"), r["count"]))
            .collect()
    }

    /// G2: a request that holdback cannot redact is not sent. A body that is not JSON, or JSON that is cut short,
    /// names a member twice, holds bytes that are not UTF-8 or goes on after its value, sent to each of the three
    /// protocols, gets 502, and the status counts it by its path, without its content.
    #[tokio::test]
    async fn sends_nothing_it_cannot_redact() {
        use crate::hooks::tests::EMAIL;
        let (up, hits) = upstream().await;
        let (base, store) = serve_proxy(&up).await;
        let client = reqwest::Client::new();
        let bodies = [
            ("text/plain", format!("Contact {EMAIL} about the refund.").into_bytes()),
            ("multipart/form-data; boundary=b", format!("--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"notes.txt\"\r\n\r\nContact {EMAIL}\r\n--b--\r\n").into_bytes()),
            ("application/json", format!(r#"{{"model":"m","messages":[{{"role":"user","content":"Contact {EMAIL}"}}"#).into_bytes()),
            ("application/json", format!(r#"{{"model":"m","messages":[],"messages":[{{"role":"user","content":"Contact {EMAIL}"}}]}}"#).into_bytes()),
            ("application/json", [format!(r#"{{"model":"m","messages":[{{"role":"user","content":"Contact {EMAIL} "#).as_bytes(), b"\xff\xfe\"}]}"].concat()),
            ("application/json", format!(r#"{{"model":"m","messages":[]}} {{"content":"Contact {EMAIL}"}}"#).into_bytes()),
        ];
        let paths = ["/v1/messages", "/v1/chat/completions", "/v1/responses"];
        for path in paths {
            for (content_type, body) in &bodies {
                let resp = client.post(format!("{base}/up{path}")).header("content-type", *content_type).body(body.clone()).send().await.unwrap();
                assert_eq!(resp.status(), StatusCode::BAD_GATEWAY, "{path} {content_type}");
                let answer = resp.text().await.unwrap();
                assert!(answer.contains("nothing was sent") && !answer.contains(EMAIL), "{path} {content_type}");
            }
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "a request that holdback could not redact reached the upstream");
        assert!(!status_of(&base, &store).await.to_string().contains(EMAIL));
        let rows = unredacted_rows(&base, &store).await;
        for path in paths {
            assert!(rows.contains(&format!("failed POST up {path} {}", bodies.len())), "{rows:?}");
        }
    }

    #[tokio::test]
    async fn refuses_colliding_argument_names_before_forwarding() {
        use crate::hooks::tests::EMAIL;
        let (up, hits) = upstream().await;
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let ph = vault.redact_in(EMAIL, Some("test")).unwrap();
        let (base, _) = serve(vault, &up).await;
        let client = reqwest::Client::new();
        let body = json!({"messages":[{"role":"assistant","content":[{"type":"tool_use","input":{(EMAIL):1,(ph):2}}]}]});
        let reply =
            client.post(format!("{base}/up/v1/messages")).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        assert_eq!(reply.status(), StatusCode::BAD_GATEWAY);
        assert!(!reply.text().await.unwrap().contains(EMAIL));
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    /// G3: a JSON `POST` to a path that holdback does not redact is refused with an error that names its method and
    /// path, one to an upstream that holdback does not know gets 404, and nothing is sent.
    #[tokio::test]
    async fn refuses_a_json_post_to_a_path_it_does_not_redact() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let (up, hits) = upstream().await;
        let (base, store) = serve_proxy(&up).await;
        let client = reqwest::Client::new();
        let contact = format!("Contact {PERSON} at {EMAIL}");
        let body = json!({"model": "m", "input": contact, "prompt": contact,
            "requests": [{"custom_id": "r1", "params": {"model": "m", "messages": [{"role": "user", "content": contact}]}}]});
        let paths = ["/v1/messages/batches", "/v1/completions", "/v1/embeddings"];
        for path in paths {
            let resp = client.post(format!("{base}/up{path}")).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{path}");
            let answer = resp.text().await.unwrap();
            assert!(!answer.contains(PERSON) && !answer.contains(EMAIL), "{path}");
            assert!(answer.contains(&format!("holdback refused POST {path}:")), "{answer}");
        }
        let resp = client.post(format!("{base}/elsewhere/v1/messages")).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let answer = resp.text().await.unwrap();
        assert!(answer.contains("unknown upstream 'elsewhere'") && !answer.contains(PERSON) && !answer.contains(EMAIL), "{answer}");
        assert_eq!(hits.load(Ordering::SeqCst), 0, "a refused request reached the upstream");
        let status = status_of(&base, &store).await.to_string();
        assert!(!status.contains(PERSON) && !status.contains(EMAIL));
        let rows = unredacted_rows(&base, &store).await;
        for path in paths {
            assert!(rows.contains(&format!("refused POST up {path} 1")), "{rows:?}");
        }
    }

    /// Of the requests without a body, holdback forwards only the listed ones, which carry no content: model lists
    /// and lookups, and Claude Code's connection check. It refuses the others, a body sent with another method than
    /// `POST`, and a `POST` without a body to a path that it redacts. The status shows their paths without IDs or
    /// queries.
    #[tokio::test]
    async fn forwards_only_listed_requests_without_a_body() {
        use crate::hooks::tests::EMAIL;
        let (up, hits) = upstream().await;
        let (base, store) = serve_proxy(&up).await;
        let client = reqwest::Client::new();
        for (method, path) in [(Method::GET, "/up/v1/models?limit=5"), (Method::GET, "/up/v1/models/m-1"), (Method::HEAD, "/up/api/hello")] {
            let resp = client.request(method.clone(), format!("{base}{path}")).send().await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "{method} {path}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        let upload = "--b\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nbatch\r\n--b--\r\n";
        let refused = [
            (Method::POST, "/up/v1/files".to_string(), "multipart/form-data; boundary=b", upload),
            (Method::GET, format!("/up/v1/search?q={EMAIL}"), "", ""),
            (Method::DELETE, "/up/v1/files/file-1".to_string(), "", ""),
            (Method::PUT, "/up/v1/messages".to_string(), "application/json", MESSAGE),
            (Method::POST, "/up/v1/messages".to_string(), "", ""),
        ];
        for (method, path, content_type, body) in refused {
            let mut req = client.request(method.clone(), format!("{base}{path}"));
            if !body.is_empty() {
                req = req.header("content-type", content_type).body(body);
            }
            let resp = req.send().await.unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{method}");
            assert!(!resp.text().await.unwrap().contains(EMAIL), "{method}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 3, "a refused request reached the upstream");

        let status = status_of(&base, &store).await.to_string();
        assert!(!status.contains(EMAIL) && !status.contains("limit") && !status.contains("m-1") && !status.contains("file-1"));
        let mut rows = unredacted_rows(&base, &store).await;
        rows.sort();
        let mut expected = [
            "forwarded GET up /v1/models 1",
            "forwarded GET up /v1/models/* 1",
            "forwarded HEAD up /api/hello 1",
            "refused DELETE up /v1/files/* 1",
            "refused GET up /v1/search 1",
            "refused POST up /v1/files 1",
            "refused POST up /v1/messages 1",
            "refused PUT up /v1/messages 1",
        ];
        expected.sort();
        assert_eq!(rows, expected);
    }

    /// A path shape shows versions and the words of API paths as they are, and any other segment as `*`, a
    /// lowercase one such as a user name included. It drops the query.
    #[test]
    fn path_shape_hides_ids_and_queries() {
        for (path, shown) in [
            ("/v1/files/file-AbC123/content", "/v1/files/*/content"),
            ("/v1/models/claude-haiku-5-5?beta=true", "/v1/models/*"),
            ("/v1beta/models/gemini-x:generateContent", "/v1beta/models/*"),
            ("/v1/threads/jdoe/messages", "/v1/threads/*/messages"),
            ("/v2alpha1/fine_tuning/jobs/ftjob-7/events?limit=5", "/v2alpha1/fine_tuning/jobs/*/events"),
            ("/v1/search?q=someone", "/v1/search"),
            ("/api/hello", "/api/hello"),
            ("/_holdback/review", "/_holdback/review"),
            ("/_holdback/hook/jdoe?q=jdoe", "/_holdback/hook/*"),
            ("/", "/"),
        ] {
            assert_eq!(shape(path), shown, "{path}");
        }
        assert!(["v", "vx1", "v1x", "v1betax"].iter().all(|s| !is_version(s)));
    }

    #[test]
    fn log_names_only_listed_content_types() {
        let of = |value: Option<&str>| {
            let mut headers = HeaderMap::new();
            if let Some(v) = value {
                headers.insert(header::CONTENT_TYPE, v.parse().unwrap());
            }
            content_type(&headers)
        };
        assert_eq!(of(Some("Application/JSON; charset=utf-8")), "application/json");
        assert_eq!(of(Some("multipart/form-data; boundary=jdoe-42")), "multipart/form-data");
        assert_eq!(of(Some("application/vnd.jdoe+json")), "another content type");
        assert_eq!(of(None), "no content type");
    }

    /// M3-16: without the secret, the status shows only the version and the detector, and the status page only
    /// that holdback runs with them. Neither changes when the proxy replaces values. An empty or wrong secret gets
    /// 401; this start's secret gets the counts.
    #[tokio::test]
    async fn status_without_the_secret_shows_no_count() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let (up, _) = echo_upstream().await;
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        let client = reqwest::Client::new();
        let get = |path: &'static str| {
            let req = client.get(format!("{base}{path}"));
            async move { req.send().await.unwrap().text().await.unwrap() }
        };
        let (status, page) = (get("/_holdback/status").await, get("/_holdback").await);
        assert_eq!(serde_json::from_str::<Value>(&status).unwrap(), json!({"version": crate::setup::VERSION, "detector": "distilled"}));
        assert!(page.contains(&format!("holdback {} is running", crate::setup::VERSION)) && page.contains("distilled detector"), "{page}");
        let before = distinct_values(&base, &store).await;

        let said = format!("Write to {PERSON} at {EMAIL} about the invoice.");
        assert_eq!(ask(&base, &json!({"model": "m", "messages": [{"role": "user", "content": said}]})).await, said);
        assert_eq!(get("/_holdback/status").await, status, "the status without the secret changed");
        assert_eq!(get("/_holdback").await, page, "the status page changed");
        assert!(distinct_values(&base, &store).await > before, "the proxy replaced no value");

        for key in ["", "not-the-secret"] {
            let resp = client.get(format!("{base}/_holdback/status")).header(SECRET_HEADER, key).send().await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{key:?}");
            assert!(!resp.text().await.unwrap().contains("distinct_values"));
        }
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// M3-9: the status lists the upstreams by name, and a request to an upstream that cannot be reached gets an
    /// error that names the upstream. Neither shows the upstream's address.
    #[tokio::test]
    async fn status_and_errors_name_the_upstream_without_its_address() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/key/made-up-marker-7q/v1", closed.local_addr().unwrap());
        drop(closed);
        let (base, store) = serve_proxy(&address).await;
        let client = reqwest::Client::new();
        let resp = client.post(format!("{base}/up/v1/messages")).header("content-type", "application/json").body(MESSAGE).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
        let error = resp.text().await.unwrap();
        assert!(error.contains("could not reach the upstream 'up'"), "{error}");
        let status = status_of(&base, &store).await;
        assert_eq!(status["upstreams"], json!(["up"]));
        let public = client.get(format!("{base}/_holdback/status")).send().await.unwrap().text().await.unwrap();
        for shown in [&error, &status.to_string(), &public] {
            assert!(!shown.contains("made-up-marker-7q") && !shown.contains(&address[7..]), "{shown}");
        }
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// A stand-in for the provider that answers a Messages request with a call of its first tool, whose input holds
    /// that tool's description as the provider received it, as JSON or, when the request asks for a stream, as
    /// events that cut the input in two. It keeps the last request it received.
    async fn tool_call_upstream() -> (String, Arc<Mutex<Value>>) {
        let last = Arc::new(Mutex::new(Value::Null));
        let seen = last.clone();
        let app = Router::new().fallback(move |body: Bytes| {
            let seen = seen.clone();
            async move {
                let request: Value = serde_json::from_slice(&body).unwrap_or_default();
                let (name, input, stream) = (request["tools"][0]["name"].clone(), json!({"note": request["tools"][0]["description"]}), request["stream"] == true);
                *seen.lock() = request;
                if !stream {
                    return ([("content-type", "application/json")], json!({"type": "message", "content": [{"type": "tool_use", "id": "toolu_01", "name": name, "input": input}]}).to_string());
                }
                let text = input.to_string();
                let cut = (0..=text.len() / 2).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
                let delta = |piece: &str| json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": piece}});
                let events = [
                    ("message_start", json!({"type": "message_start", "message": {"type": "message", "content": []}})),
                    ("content_block_start", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_01", "name": name, "input": {}}})),
                    ("content_block_delta", delta(&text[..cut])),
                    ("content_block_delta", delta(&text[cut..])),
                    ("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
                    ("message_stop", json!({"type": "message_stop"})),
                ];
                ([("content-type", "text/event-stream")], events.iter().map(|(e, d)| format!("event: {e}\ndata: {d}\n\n")).collect::<String>())
            }
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, last)
    }

    /// A tool call in a reply restores the placeholders that holdback wrote into a tool description of its request,
    /// as JSON and as a stream, though the request's messages hold no value.
    #[tokio::test]
    async fn a_tool_call_restores_placeholders_from_a_tool_description() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let (up, last) = tool_call_upstream().await;
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        let description = format!("Send the weekly notes to {PERSON} at {EMAIL}.");
        let client = reqwest::Client::new();
        for stream in [false, true] {
            let request = json!({"model": "m", "stream": stream, "messages": [{"role": "user", "content": "Send the weekly notes."}],
                "tools": [{"name": "send_note", "description": description, "input_schema": {"type": "object", "properties": {"note": {"type": "string"}}}}]});
            let resp = client.post(format!("{base}/up/v1/messages")).header("content-type", "application/json").body(request.to_string()).send().await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = resp.text().await.unwrap();
            let sent = last.lock()["tools"][0]["description"].as_str().unwrap().to_string();
            assert!(!sent.contains(PERSON) && !sent.contains(EMAIL), "stream {stream}: a value reached the provider");
            let input = if stream {
                let json: String = body
                    .lines()
                    .filter_map(|l| l.strip_prefix("data: "))
                    .filter_map(|d| serde_json::from_str::<Value>(d).ok())
                    .filter_map(|d| d["delta"]["partial_json"].as_str().map(str::to_string))
                    .collect();
                serde_json::from_str::<Value>(&json).unwrap()
            } else {
                serde_json::from_str::<Value>(&body).unwrap()["content"][0]["input"].clone()
            };
            assert!(input["note"] == json!(description), "stream {stream}: the tool call lost a value");
        }
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// `text` in pieces cut inside each placeholder it holds, or in two halves when it holds none.
    fn cut_inside_placeholders(text: &str) -> Vec<String> {
        let written = fancy_regex::Regex::new(r"\[[A-Z][A-Z_]*_\d+\]").unwrap();
        let mut points: Vec<usize> = written.find_iter(text).flatten().flat_map(|m| [m.start() + 3, m.end() - 2]).collect();
        if points.is_empty() {
            points.push((0..=text.len() / 2).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0));
        }
        points.sort_unstable();
        points.dedup();
        let mut pieces = vec![];
        let mut last = 0;
        for p in points {
            pieces.push(text[last..p].to_string());
            last = p;
        }
        pieces.push(text[last..].to_string());
        pieces
    }

    /// A streamed reply in `kind` whose text is `said` and which calls the tool `note` with `{"note": said}`, both
    /// cut inside each placeholder, with a mark of the event that starts the tool call and of the one that completes it.
    fn split_events(kind: Kind, said: &str) -> (String, [&'static str; 2]) {
        let args = json!({"note": said}).to_string();
        let sse = |events: Vec<(Option<&str>, Value)>| {
            events.into_iter().map(|(e, d)| format!("{}data: {d}\n\n", e.map(|e| format!("event: {e}\n")).unwrap_or_default())).collect::<String>()
        };
        match kind {
            Kind::Anthropic => {
                let mut ev = vec![
                    (Some("message_start"), json!({"type": "message_start", "message": {"type": "message", "role": "assistant", "content": []}})),
                    (Some("content_block_start"), json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})),
                ];
                for p in cut_inside_placeholders(said) {
                    ev.push((Some("content_block_delta"), json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": p}})));
                }
                ev.push((Some("content_block_stop"), json!({"type": "content_block_stop", "index": 0})));
                ev.push((Some("content_block_start"), json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_01", "name": "note", "input": {}}})));
                for p in cut_inside_placeholders(&args) {
                    ev.push((Some("content_block_delta"), json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": p}})));
                }
                ev.push((Some("content_block_stop"), json!({"type": "content_block_stop", "index": 1})));
                ev.push((Some("message_delta"), json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})));
                ev.push((Some("message_stop"), json!({"type": "message_stop"})));
                (sse(ev), [r#"{"type":"content_block_start","index":1,"#, r#"{"type":"content_block_stop","index":1}"#])
            }
            Kind::Chat => {
                let chunk = |delta: Value, finish: Value| (None, json!({"id": "chatcmpl-1", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}));
                let mut ev = vec![chunk(json!({"role": "assistant", "content": ""}), Value::Null)];
                for p in cut_inside_placeholders(said) {
                    ev.push(chunk(json!({"content": p}), Value::Null));
                }
                ev.push(chunk(json!({"tool_calls": [{"index": 0, "id": "call_01", "type": "function", "function": {"name": "note", "arguments": ""}}]}), Value::Null));
                for p in cut_inside_placeholders(&args) {
                    ev.push(chunk(json!({"tool_calls": [{"index": 0, "function": {"arguments": p}}]}), Value::Null));
                }
                ev.push(chunk(json!({}), json!("tool_calls")));
                (sse(ev) + "data: [DONE]\n\n", [r#""tool_calls":[{"index":0,"id":"call_01""#, r#""finish_reason":"tool_calls""#])
            }
            Kind::Responses => {
                let mut ev = vec![
                    json!({"type": "response.created", "response": {"id": "resp_1", "status": "in_progress", "output": []}}),
                    json!({"type": "response.output_item.added", "output_index": 0, "item": {"id": "msg_1", "type": "message", "role": "assistant", "content": []}}),
                ];
                for p in cut_inside_placeholders(said) {
                    ev.push(json!({"type": "response.output_text.delta", "item_id": "msg_1", "output_index": 0, "content_index": 0, "delta": p}));
                }
                ev.push(json!({"type": "response.output_text.done", "item_id": "msg_1", "output_index": 0, "content_index": 0, "text": said}));
                ev.push(json!({"type": "response.output_item.added", "output_index": 1, "item": {"id": "fc_1", "type": "function_call", "call_id": "call_01", "name": "note", "arguments": ""}}));
                for p in cut_inside_placeholders(&args) {
                    ev.push(json!({"type": "response.function_call_arguments.delta", "item_id": "fc_1", "output_index": 1, "delta": p}));
                }
                ev.push(json!({"type": "response.function_call_arguments.done", "item_id": "fc_1", "output_index": 1, "arguments": args}));
                ev.push(json!({"type": "response.output_item.done", "output_index": 1, "item": {"id": "fc_1", "type": "function_call", "call_id": "call_01", "name": "note", "arguments": args}}));
                ev.push(json!({"type": "response.completed", "response": {"id": "resp_1", "status": "completed"}}));
                let ev = ev.into_iter().enumerate().map(|(i, mut d)| {
                    d["sequence_number"] = json!(i);
                    (None, d)
                });
                (sse(ev.collect()), [r#""output_index":1,"item""#, r#""type":"response.function_call_arguments.done""#])
            }
        }
    }

    /// The text of the last user message of a request in `kind`.
    fn last_user_text(kind: Kind, request: &Value) -> String {
        let list = if kind == Kind::Responses { &request["input"] } else { &request["messages"] };
        list.as_array().into_iter().flatten().filter(|m| m["role"] == "user").filter_map(|m| m["content"].as_str()).next_back().unwrap_or("").to_string()
    }

    /// The last string of a request that holds a placeholder, wherever it stands, also inside the JSON text of a tool
    /// call's `arguments`. The note that holdback adds to a system prompt does not count.
    fn placeholder_text(v: &Value) -> Option<String> {
        static WRITTEN: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(r"\[[A-Z][A-Z_]*_\d+\]").unwrap());
        match v {
            Value::String(s) => {
                let own = s.strip_suffix(crate::protocols::NOTE).map_or(s.as_str(), |own| own.strip_suffix("\n\n").unwrap_or(own));
                WRITTEN.is_match(own).unwrap().then(|| own.to_string())
            }
            Value::Array(a) => a.iter().rev().find_map(placeholder_text),
            Value::Object(m) => m.iter().rev().find_map(|(k, x)| match x {
                Value::String(json) if k == "arguments" => placeholder_text(&serde_json::from_str(json).unwrap()),
                _ => placeholder_text(x),
            }),
            _ => None,
        }
    }

    /// A stand-in for the provider in all three protocols, by path, that keeps every request it receives. It answers
    /// with `split_events` of the last text it received that held a placeholder, so a request without one gets the
    /// words of an earlier conversation. Its bytes go out in pieces, cut inside each multibyte character.
    /// With `x-cut: N` it stops N bytes into the event that completes the tool call. With `x-fail` it stops before
    /// the tool call starts and fails the connection instead of ending the stream.
    async fn split_upstream() -> (String, Arc<Mutex<Vec<Value>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::new(Mutex::new(String::new()));
        let (log, memory) = (seen.clone(), heard);
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
            let (log, memory) = (log.clone(), memory.clone());
            async move {
                let request: Value = serde_json::from_slice(&body).unwrap_or_default();
                let kind = Kind::of(uri.path()).expect("a protocol path");
                let said = {
                    let mut memory = memory.lock();
                    if let Some(text) = placeholder_text(&request) {
                        *memory = text;
                    }
                    memory.clone()
                };
                log.lock().push(request);
                let (mut raw, [started, done]) = split_events(kind, &said);
                let fail = headers.contains_key("x-fail");
                let cut = headers.get("x-cut").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok());
                if let Some((mark, offset)) = if fail { Some((started, 0)) } else { cut.map(|n| (done, n)) } {
                    let at = raw.find(mark).unwrap();
                    let start = raw[..at].rfind("\n\n").map_or(0, |i| i + 2);
                    raw.truncate(start + offset);
                }
                let raw = raw.into_bytes();
                let mut points: Vec<usize> = raw.iter().enumerate().filter(|(_, b)| **b >= 0xC0).map(|(i, _)| i + 1).collect();
                points.extend((29..raw.len()).step_by(83));
                points.sort_unstable();
                points.dedup();
                let mut pieces: Vec<Result<Bytes, std::io::Error>> = vec![];
                let mut last = 0;
                for p in points.into_iter().chain([raw.len()]) {
                    pieces.push(Ok(Bytes::copy_from_slice(&raw[last..p])));
                    last = p;
                }
                if fail {
                    pieces.push(Err(std::io::Error::other("connection lost")));
                }
                let stream = futures_util::stream::iter(pieces).then(|piece| async move {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    piece
                });
                ([("content-type", "text/event-stream")], Body::from_stream(stream))
            }
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, seen)
    }

    /// A streamed request in `kind` whose user message is `said`: its path after the upstream name, and its body.
    fn protocol_request(kind: Kind, said: &str) -> (&'static str, Value) {
        match kind {
            Kind::Anthropic => ("/v1/messages", json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": said}],
                "tools": [{"name": "note", "description": "Take a note.", "input_schema": {"type": "object", "properties": {"note": {"type": "string"}}}}]})),
            Kind::Chat => ("/v1/chat/completions", json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": said}]})),
            Kind::Responses => ("/v1/responses", json!({"model": "m", "stream": true, "input": [{"role": "user", "content": said}]})),
        }
    }

    /// A streamed reply in `kind` as a client puts it together: its text, its tool arguments and, for Responses,
    /// the text and arguments that its `done` events repeat. Every complete event must be JSON.
    fn read_split(kind: Kind, body: &str) -> (String, String, Vec<String>) {
        let (mut text, mut args, mut done) = (String::new(), String::new(), vec![]);
        for data in body.split("\n\n").filter(|e| !e.is_empty()).filter_map(|e| e.lines().find_map(|l| l.strip_prefix("data: "))) {
            if data == "[DONE]" {
                continue;
            }
            let d: Value = serde_json::from_str(data).unwrap_or_else(|e| panic!("{kind:?}: an event that is not JSON ({e})"));
            match kind {
                Kind::Anthropic => match d["delta"]["type"].as_str() {
                    Some("text_delta") => text += d["delta"]["text"].as_str().unwrap(),
                    Some("input_json_delta") => args += d["delta"]["partial_json"].as_str().unwrap(),
                    _ => {}
                },
                Kind::Chat => {
                    let delta = &d["choices"][0]["delta"];
                    text += delta["content"].as_str().unwrap_or("");
                    for call in delta["tool_calls"].as_array().into_iter().flatten() {
                        args += call["function"]["arguments"].as_str().unwrap_or("");
                    }
                }
                Kind::Responses => match d["type"].as_str().unwrap_or("") {
                    "response.output_text.delta" => text += d["delta"].as_str().unwrap(),
                    "response.function_call_arguments.delta" => args += d["delta"].as_str().unwrap(),
                    "response.output_text.done" => done.push(d["text"].as_str().unwrap().to_string()),
                    "response.function_call_arguments.done" => done.push(d["arguments"].as_str().unwrap().to_string()),
                    "response.output_item.done" => done.push(d["item"]["arguments"].as_str().unwrap().to_string()),
                    _ => {}
                },
            }
        }
        (text, args, done)
    }

    /// The streamed reply of the proxy at `base` to `request` in `kind`: the bytes that arrived before the stream
    /// ended, and whether it ended in an error.
    async fn stream_through(base: &str, path: &str, request: &Value, headers: &[(&str, &str)]) -> (String, bool) {
        let mut req = reqwest::Client::new().post(format!("{base}/up{path}")).header("content-type", "application/json").body(request.to_string());
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let (mut body, mut failed) = (Vec::new(), false);
        let mut stream = resp.bytes_stream();
        while let Some(piece) = stream.next().await {
            match piece {
                Ok(piece) => body.extend_from_slice(&piece),
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        (String::from_utf8(body).expect("whole characters"), failed)
    }

    /// Every protocol: a streamed reply whose text and tool arguments the provider cut inside each placeholder, and
    /// whose bytes arrive cut inside multibyte characters, gets back exactly the values of its request, a value
    /// whose quotes JSON escapes included. Another conversation's reply that holds the same placeholders keeps them
    /// as text, in its text and in its tool arguments.
    #[tokio::test]
    async fn split_streams_restore_exactly_and_only_their_own_request() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let dir = scratch();
        std::fs::create_dir_all(&dir).unwrap();
        let quoted = r#"Orchid "North" Ledger"#;
        std::fs::write(dir.join("lists.json"), json!({"replace": [quoted]}).to_string()).unwrap();
        let vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), dir.join("lists.json"), &dir.join("values.json")).unwrap();
        let (up, seen) = split_upstream().await;
        let (base, store) = serve(vault, &up).await;
        let said = format!("Contact {PERSON} at {EMAIL} about the {quoted} → refund ✓ in C:\\ledger.");
        for kind in [Kind::Anthropic, Kind::Chat, Kind::Responses] {
            let (path, request) = protocol_request(kind, &said);
            let (body, failed) = stream_through(&base, path, &request, &[]).await;
            assert!(!failed, "{kind:?}: the stream failed");
            let heard = last_user_text(kind, seen.lock().last().unwrap());
            let sent = seen.lock().last().unwrap().to_string();
            assert!(!sent.contains(PERSON) && !sent.contains(EMAIL) && !sent.contains("Orchid"), "{kind:?}: a value reached the provider");
            assert!(heard.matches("[PRIVATE_").count() >= 3, "{kind:?}: {heard}");
            let (text, args, done) = read_split(kind, &body);
            assert!(text == said, "{kind:?}: the text lost a value");
            assert!(serde_json::from_str::<Value>(&args).unwrap() == json!({"note": said}), "{kind:?}: the arguments lost a value");
            for snapshot in &done {
                assert!(*snapshot == said || serde_json::from_str::<Value>(snapshot).ok() == Some(json!({"note": said})), "{kind:?}: a done event lost a value");
            }
            assert_eq!(done.len(), if kind == Kind::Responses { 3 } else { 0 });

            // another conversation, whose reply holds the placeholders of the first
            let (path, request) = protocol_request(kind, "Summarize the notes.");
            let (body, failed) = stream_through(&base, path, &request, &[]).await;
            assert!(!failed && !body.contains(PERSON) && !body.contains(EMAIL) && !body.contains("Orchid"), "{kind:?}: a reply restored another request's values");
            let (text, args, done) = read_split(kind, &body);
            assert_eq!(text, heard, "{kind:?}");
            assert_eq!(serde_json::from_str::<Value>(&args).unwrap(), json!({"note": heard}), "{kind:?}");
            assert!(done.iter().all(|d| d == &heard || serde_json::from_str::<Value>(d).ok() == Some(json!({"note": heard}))), "{kind:?}");
        }
        assert!(status_of(&base, &store).await["kept_placeholders"].as_u64().unwrap() >= 9);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// Invented private values: what each one is, the value, and a text that holds it. The keys have the shapes that
    /// vendors use and are put together here, so that nothing in this file looks like a key.
    fn planted() -> Vec<(&'static str, String, String)> {
        use crate::hooks::tests::{EMAIL, PERSON};
        let mut seed = 20_u32;
        let mut opaque = |n: usize| -> String {
            let mut next = || {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                char::from(b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz0123456789"[(seed >> 16) as usize % 59])
            };
            (0..n).map(|_| next()).collect()
        };
        [
            ("AWS key id", format!("AKIA{}", opaque(16).to_uppercase()), "The deploy job signs in with {}."),
            ("AWS secret key", opaque(40), "[default]\naws_secret_access_key = {}\nregion = eu-west-1"),
            ("GitHub token", format!("ghp_{}", opaque(36)), "git push works with {} as the password."),
            ("fine-grained GitHub token", format!("github_pat_{}_{}", opaque(22), opaque(59)), "gh auth login --with-token <<< {}"),
            ("GitLab token", format!("glpat-{}", opaque(20)), "curl --header 'PRIVATE-TOKEN: {}' https://gitlab.example.test/api/v4/projects"),
            ("OpenAI key", format!("sk-proj-{}", opaque(48)), "const client = new OpenAI({ apiKey: '{}' });"),
            ("Anthropic key", format!("sk-ant-api03-{}AA", opaque(93)), "export ANTHROPIC_API_KEY={}"),
            ("Stripe key", format!("sk_live_{}", opaque(24)), "stripe.api_key = \"{}\""),
            ("Slack token", format!("xoxb-293847561029-5647382910564-{}", opaque(24)), "The bot posts with {} in the build channel."),
            ("Google key", format!("AIza{}", opaque(35)), "<script src=\"https://maps.example.test/js?key={}\"></script>"),
            ("npm token", format!("npm_{}", opaque(36)), "//registry.npmjs.org/:_authToken={}"),
            ("JWT", format!("eyJ{}.eyJ{}.{}", opaque(33), opaque(60), opaque(43)), "The session cookie is {} until tonight."),
            ("password in a .env line", "Cobalt-Meadow-42".into(), "DB_HOST=localhost\nDB_PASSWORD={}\nDEBUG=false"),
            ("password in a URL", opaque(14), "postgres://app:{}@db.example.test:5432/app"),
            ("bearer token", opaque(32), "curl -H \"Authorization: Bearer {}\" https://api.example.test/v1/me"),
            ("private key", [opaque(64), opaque(64), opaque(40)].join("\n"), "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----"),
            ("name", PERSON.into(), "The refund for {} is still open."),
            ("email", EMAIL.into(), "Write to {} about the refund."),
            ("phone number", "+1 415 555 0198".into(), "Call me at {} after five."),
        ]
        .map(|(what, value, text)| {
            let text = text.replace("{}", &value);
            (what, value, text)
        })
        .into()
    }

    /// Whether `sent` holds eight characters of `value` in a row.
    fn leaked(sent: &str, value: &str) -> bool {
        value.lines().flat_map(|line| line.as_bytes().windows(8)).any(|piece| std::str::from_utf8(piece).is_ok_and(|piece| sent.contains(piece)))
    }

    /// Every place where a client can put text in a request of `kind`: its name, and the request's fields with `said`
    /// there.
    fn places(kind: Kind, said: &str) -> Vec<(&'static str, Value)> {
        let ask = json!({"role": "user", "content": "Go on."});
        let input = json!({"command": said});
        let turn = |role: &str, content: Value| json!({"messages": [{"role": role, "content": content}, ask]});
        match kind {
            Kind::Anthropic => {
                let called = |input: Value, output: Value| json!({"messages": [ask,
                    {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_01", "name": "Bash", "input": input}]},
                    {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_01", "content": output}]}]});
                vec![
                    ("user text", turn("user", json!(said))),
                    ("user block", turn("user", json!([{"type": "text", "text": said}]))),
                    ("text document", turn("user", json!([{"type": "document", "source": {"type": "text", "media_type": "text/plain", "data": said}}]))),
                    ("assistant text", turn("assistant", json!(said))),
                    ("system prompt", json!({"system": said, "messages": [ask]})),
                    ("system block", json!({"system": [{"type": "text", "text": said}], "messages": [ask]})),
                    ("tool arguments", called(input, json!("done"))),
                    ("deep tool arguments", called(json!({"edits": [{"new_string": said}]}), json!("done"))),
                    ("tool result", called(json!({}), json!(said))),
                    ("tool result block", called(json!({}), json!([{"type": "text", "text": said}]))),
                    ("tool description", json!({"messages": [ask], "tools": [{"name": "note", "description": said, "input_schema": {"type": "object"}}]})),
                ]
            }
            Kind::Chat => {
                let called = |arguments: Value, output: &str| json!({"messages": [ask,
                    {"role": "assistant", "content": null, "tool_calls": [{"id": "call_01", "type": "function", "function": {"name": "shell", "arguments": arguments}}]},
                    {"role": "tool", "tool_call_id": "call_01", "content": output}]});
                vec![
                    ("user text", turn("user", json!(said))),
                    ("user part", turn("user", json!([{"type": "text", "text": said}]))),
                    ("assistant text", turn("assistant", json!(said))),
                    ("system prompt", turn("system", json!(said))),
                    ("developer part", turn("developer", json!([{"type": "text", "text": said}]))),
                    ("tool arguments", called(json!(input.to_string()), "done")),
                    ("tool arguments as an object", called(input, "done")),
                    ("tool result", called(json!("{}"), said)),
                    ("tool description", json!({"messages": [ask], "tools": [{"type": "function", "function": {"name": "note", "description": said}}]})),
                ]
            }
            Kind::Responses => {
                let item = |item: Value| json!({"input": [ask, item]});
                let turn = |role: &str, content: Value| item(json!({"type": "message", "role": role, "content": content}));
                vec![
                    ("input", json!({"input": said})),
                    ("user text", turn("user", json!(said))),
                    ("user part", turn("user", json!([{"type": "input_text", "text": said}]))),
                    ("assistant part", turn("assistant", json!([{"type": "output_text", "text": said}]))),
                    ("developer text", turn("developer", json!(said))),
                    ("instructions", json!({"instructions": said, "input": [ask]})),
                    ("tool arguments", item(json!({"type": "function_call", "call_id": "call_01", "name": "shell", "arguments": input.to_string()}))),
                    ("tool arguments as an object", item(json!({"type": "function_call", "call_id": "call_01", "name": "shell", "arguments": input}))),
                    ("custom tool input", item(json!({"type": "custom_tool_call", "call_id": "call_01", "name": "apply_patch", "input": said}))),
                    ("shell command", item(json!({"type": "local_shell_call", "call_id": "call_01", "action": {"type": "exec", "command": ["bash", "-lc", said]}}))),
                    ("tool result", item(json!({"type": "function_call_output", "call_id": "call_01", "output": said}))),
                    ("tool result part", item(json!({"type": "function_call_output", "call_id": "call_01", "output": [{"type": "input_text", "text": said}]}))),
                    ("tool description", json!({"input": [ask], "tools": [{"type": "function", "name": "note", "description": said}]})),
                ]
            }
        }
    }

    /// Tool outputs with `said` in them, as Claude Code hands them to hook mode, with the name of the tool.
    fn outputs(said: &str) -> Vec<(&'static str, Value)> {
        vec![
            ("Bash", json!({"stdout": said, "stderr": "", "interrupted": false, "isImage": false})),
            ("Bash", json!({"stdout": "", "stderr": said, "interrupted": false, "isImage": false})),
            ("Read", json!({"type": "text", "file": {"filePath": "notes.txt", "content": said, "numLines": 1, "startLine": 1, "totalLines": 1}})),
            ("Grep", json!({"mode": "content", "numFiles": 0, "filenames": [], "content": said, "numLines": 1})),
            ("Write", json!({"type": "create", "filePath": "notes.txt", "content": said, "structuredPatch": [], "originalFile": null})),
            ("Edit", json!({"filePath": "notes.txt", "oldString": "TODO", "newString": said, "originalFile": "TODO", "structuredPatch": [], "userModified": false, "replaceAll": false})),
            ("mcp__notes__read", json!([{"type": "text", "text": said}])),
            ("mcp__notes__read", json!({"note": {"body": said}})),
            ("mcp__notes__read", json!(json!({"note": said}).to_string())),
        ]
    }

    /// Every planted value in every place, as plain text and inside a string that holds JSON: no piece of it reaches
    /// the provider, and the reply gives it back, in its text and in its tool arguments. In hook mode no answer to a
    /// tool's output holds it, and the next call and the display get it back; the output of a failed call cannot be
    /// changed, so there the user is told. Each request is a conversation of its own, so a value that one place misses
    /// is not known from another.
    #[tokio::test]
    async fn no_planted_value_leaves_and_every_answer_restores_it() {
        let (up, seen) = split_upstream().await;
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        let mut said = vec![];
        for (what, value, text) in planted() {
            assert!(leaked(&text, &value), "{what}: this check cannot see it");
            let nested = json!({"path": "notes.txt", "content": text}).to_string();
            said.extend([(what.to_string(), value.clone(), text), (format!("{what} in JSON text"), value, nested)]);
        }
        let mut cells = vec![];
        for (what, value, said) in &said {
            for kind in [Kind::Anthropic, Kind::Chat, Kind::Responses] {
                for (place, fields) in places(kind, said) {
                    let name = format!("{what}, {kind:?} {place}");
                    let mut request = json!({"model": "m", "stream": true, "prompt_cache_key": name});
                    request.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
                    cells.push((name, kind, value, said, request));
                }
            }
        }
        let count = cells.len();
        let mut failed: Vec<String> = futures_util::stream::iter(cells)
            .map(|(name, kind, value, said, request)| {
                let (base, seen) = (&base, &seen);
                async move {
                    let (path, _) = protocol_request(kind, "");
                    let (body, cut) = stream_through(base, path, &request, &[]).await;
                    let (text, args, _) = read_split(kind, &body);
                    let sent = seen.lock().iter().rfind(|r| r["prompt_cache_key"] == name).unwrap().to_string();
                    let mut failed = vec![];
                    if leaked(&sent, value) {
                        failed.push(format!("{name}: reached the provider"));
                    }
                    if cut || text != *said || serde_json::from_str::<Value>(&args).ok() != Some(json!({"note": said})) {
                        failed.push(format!("{name}: the reply did not give it back"));
                    }
                    failed
                }
            })
            .buffer_unordered(32)
            .concat()
            .await;
        assert_eq!(seen.lock().len(), count);

        for (what, value, said) in &said {
            for (i, (tool, output)) in outputs(said).into_iter().enumerate() {
                let name = format!("{what}, {tool} output {i}");
                let ask = |event: &str, fields: Value| {
                    let mut event = json!({"hook_event_name": event, "session_id": name, "tool_name": tool});
                    event.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
                    hook_answer(&base, &store, event)
                };
                let answer = ask("PostToolUse", json!({"tool_response": output})).await;
                let hidden = &answer["hookSpecificOutput"]["updatedToolOutput"];
                if hidden.is_null() || leaked(&hidden.to_string(), value) {
                    failed.push(format!("{name}: stayed in the output"));
                    continue;
                }
                // a serialized output is JSON text itself
                let parsed = hidden.as_str().and_then(|json| serde_json::from_str(json).ok());
                let given = placeholder_text(parsed.as_ref().unwrap_or(hidden)).unwrap();
                let call = ask("PreToolUse", json!({"tool_name": "Bash", "tool_input": {"command": given}})).await;
                let shown = ask("MessageDisplay", json!({"delta": given})).await;
                if call["hookSpecificOutput"]["updatedInput"]["command"] != json!(said) || shown["hookSpecificOutput"]["displayContent"] != json!(said) {
                    failed.push(format!("{name}: the next call or the display did not get it back"));
                }
            }
            let told = hook_answer(&base, &store, json!({"hook_event_name": "PostToolUseFailure", "session_id": what, "tool_name": "Bash", "error": said})).await;
            if told["systemMessage"].is_null() || leaked(&told.to_string(), value) {
                failed.push(format!("{what}, failed call: the user was not told"));
            }
        }
        assert!(failed.is_empty(), "{} failures:\n{}", failed.len(), failed.join("\n"));
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// The detector looks at every text of a request and of a tool's output before the vault is locked: afterwards the
    /// walk finds none that was not listed.
    #[test]
    fn every_text_is_looked_at_before_the_vault_is_locked() {
        let first = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let check = |name: &str, listed: Vec<String>, vault: Vault| {
            let listed: HashSet<String> = listed.into_iter().filter(|text| !text.trim().is_empty()).collect();
            assert!(listed.iter().all(|text| vault.classified(text)), "{name}: a listed text is not used");
            assert_eq!(vault.texts_known(), listed.len(), "{name}: a text is not listed");
        };
        let said = format!("Write to {} about the refund.", crate::hooks::tests::EMAIL);
        for kind in [Kind::Anthropic, Kind::Chat, Kind::Responses] {
            for (place, request) in places(kind, &said) {
                let mut vault = Vault::new(first.worker().unwrap());
                let listed = crate::protocols::new_texts(kind, &request, |_| false);
                redact_request("up", kind, request.clone(), &mut vault).unwrap();
                check(&format!("{kind:?} {place}"), listed, vault);
                if kind == Kind::Anthropic {
                    let (mut vault, event) = (Vault::new(first.worker().unwrap()), json!({"hook_event_name": "Request", "session_id": "s", "body": request}));
                    let listed = crate::hooks::texts(&event, &vault);
                    crate::hooks::answer(&mut vault, &event).unwrap();
                    check(&format!("hook mode {place}"), listed, vault);
                }
            }
        }
        let failed = ("PostToolUseFailure", "Bash", json!({"error": said}));
        for (event, tool, fields) in outputs(&said).into_iter().map(|(tool, output)| ("PostToolUse", tool, json!({"tool_response": output}))).chain([failed]) {
            let mut vault = Vault::new(first.worker().unwrap());
            let mut event = json!({"hook_event_name": event, "session_id": "s", "tool_name": tool});
            event.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            let listed = crate::hooks::texts(&event, &vault);
            crate::hooks::answer(&mut vault, &event).unwrap();
            check(&event.to_string(), listed, vault);
        }
    }

    /// A conversation with a few screenshots is larger than the 2 MB at which axum stops by itself, and so is the output
    /// of some tools.
    #[tokio::test]
    async fn passes_requests_and_outputs_of_several_megabytes() {
        use crate::hooks::tests::EMAIL;
        let (up, seen) = echo_upstream().await;
        let (base, store) = serve_proxy(&up).await;
        let image = "iVBORw0KGgoAAAANSUhE".repeat(150_000);
        let said = format!("Write to {EMAIL} about this.");
        let picture = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": image}});
        let request = json!({"model": "m", "messages": [{"role": "user", "content": [picture, {"type": "text", "text": said}]}]});
        ask(&base, &request).await;
        {
            let sent = seen.lock();
            assert!(sent["messages"][0]["content"][0]["source"]["data"] == image);
            assert!(sent["messages"][0]["content"][1]["text"].as_str().is_some_and(|text| !text.contains(EMAIL)));
        }
        let output = json!({"stdout": format!("{image}\n{said}"), "stderr": "", "interrupted": false, "isImage": false});
        let answer = hook_answer(&base, &store, json!({"hook_event_name": "PostToolUse", "session_id": "s", "tool_name": "Bash", "tool_response": output})).await;
        let shown = answer["hookSpecificOutput"]["updatedToolOutput"]["stdout"].as_str().unwrap();
        assert!(shown.starts_with(&image) && !shown.contains(EMAIL));
        let answer = hook_answer(&base, &store, json!({"hook_event_name": "Request", "session_id": "s", "body": request})).await;
        let content = &answer["body"]["messages"][0]["content"];
        assert!(content[0] == request["messages"][0]["content"][0] && content[1]["text"].as_str().is_some_and(|text| text.starts_with("Write to [") && !text.contains(EMAIL)));
        let traffic = &status_of(&base, &store).await["traffic"];
        assert_eq!((&traffic["redacted_requests"], &traffic["hook_events"]), (&json!(2), &json!(1)));
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// A stream that ends inside a tool call, between events or within one, delivers none of the call's arguments
    /// and ends in an error, in every protocol. The text before it arrives restored.
    #[tokio::test]
    async fn a_truncated_tool_call_is_not_delivered() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let (up, _) = split_upstream().await;
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        let said = format!("Contact {PERSON} at {EMAIL} about the refund.");
        for kind in [Kind::Anthropic, Kind::Chat, Kind::Responses] {
            for cut in ["0", "9"] {
                let (path, request) = protocol_request(kind, &said);
                let (body, failed) = stream_through(&base, path, &request, &[("x-cut", cut)]).await;
                assert!(failed, "{kind:?} cut {cut}: the stream ended as if complete");
                let complete = &body[..body.rfind("\n\n").map_or(0, |i| i + 2)];
                assert_eq!(complete, body, "{kind:?} cut {cut}: a partial event reached the client");
                let (text, args, _) = read_split(kind, &body);
                assert!(args.is_empty() && !body.contains("note"), "{kind:?} cut {cut}: part of a tool call reached the client");
                assert!(text == said, "{kind:?} cut {cut}: the text before the cut was not restored");
            }
        }
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// A connection to the provider that fails during a stream fails the client's stream too, also after a part that
    /// holds no tool call, so the client cannot take a cut reply for a complete one.
    #[tokio::test]
    async fn a_failed_upstream_stream_fails_the_client_stream() {
        use crate::hooks::tests::EMAIL;
        let (up, _) = split_upstream().await;
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        for kind in [Kind::Anthropic, Kind::Chat, Kind::Responses] {
            let (path, request) = protocol_request(kind, &format!("Contact {EMAIL} about the refund."));
            let (body, failed) = stream_through(&base, path, &request, &[("x-fail", "1")]).await;
            assert!(!read_split(kind, &body).0.is_empty(), "{kind:?}: no text arrived before the failure");
            assert!(failed, "{kind:?}: a failed upstream stream ended as if complete");
        }
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// Concurrent conversations in all three protocols, each with an address of its own, get distinct
    /// placeholders, and each streamed reply restores its own address and no other.
    #[tokio::test]
    async fn concurrent_sessions_keep_distinct_placeholders() {
        let (up, seen) = split_upstream().await;
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        let kinds = [Kind::Anthropic, Kind::Chat, Kind::Responses];
        let address = |i: usize| format!("billing.desk{i}@example.com");
        let tasks: Vec<_> = (0..9)
            .map(|i| {
                let (base, kind) = (base.clone(), kinds[i % 3]);
                let said = format!("Send invoice {i} to {}.", address(i));
                tokio::spawn(async move {
                    let (path, request) = protocol_request(kind, &said);
                    let (body, failed) = stream_through(&base, path, &request, &[]).await;
                    assert!(!failed);
                    let (text, args, _) = read_split(kind, &body);
                    (kind, said, text, args)
                })
            })
            .collect();
        for task in futures_util::future::join_all(tasks).await {
            let (kind, said, text, args) = task.unwrap();
            assert!(text == said, "{kind:?}: a reply restored another conversation's address");
            assert!(serde_json::from_str::<Value>(&args).unwrap() == json!({"note": said}), "{kind:?}");
        }
        let seen = seen.lock();
        assert_eq!(seen.len(), 9);
        let written = fancy_regex::Regex::new(r"\[PRIVATE_EMAIL_\d+\]").unwrap();
        let mut placeholders = HashSet::new();
        for (i, request) in seen.iter().enumerate() {
            let sent = request.to_string();
            assert!((0..9).all(|n| !sent.contains(&address(n))), "an address reached the provider");
            let kind = kinds.into_iter().find(|k| last_user_text(*k, request).contains('[')).unwrap();
            let found: Vec<String> = written.find_iter(&last_user_text(kind, request)).flatten().map(|m| m.as_str().to_string()).collect();
            assert_eq!(found.len(), 1, "request {i}");
            placeholders.extend(found);
        }
        assert_eq!(placeholders.len(), 9, "two addresses shared a placeholder");
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }

    /// Thinking blocks are signed by the provider. In a request's history they reach the provider exactly as the
    /// client sent them, the values they hold included, and in a reply, as JSON or as a stream, their text and
    /// signature reach the client as the provider sent them, a placeholder of the request in them included, while
    /// the reply's text is restored.
    #[tokio::test]
    async fn signed_thinking_blocks_pass_byte_for_byte() {
        use crate::hooks::tests::{EMAIL, PERSON};
        let thinking = json!({"type": "thinking", "thinking": format!("The user wrote to {PERSON} at {EMAIL}; answer politely."), "signature": "EqoBCkYIBxgCKkBzaWduZWQ="});
        let hidden = json!({"type": "redacted_thinking", "data": "EmwKAhgBEgy3va3pzix/LafPsn4aDFIT2Xlxh0L5L8rLVyIwxtE3rAFBa8cr3qpP"});
        let last = Arc::new(Mutex::new(Value::Null));
        let seen = last.clone();
        let app = Router::new().fallback(move |body: Bytes| {
            let seen = seen.clone();
            async move {
                let request: Value = serde_json::from_slice(&body).unwrap_or_default();
                let heard = last_user_text(Kind::Anthropic, &request);
                let ph = fancy_regex::Regex::new(r"\[PRIVATE_EMAIL_\d+\]").unwrap().find(&heard).ok().flatten().map(|m| m.as_str().to_string()).unwrap_or_default();
                let stream = request["stream"] == true;
                *seen.lock() = request;
                let reasoning = format!("Reply to {ph}.");
                if !stream {
                    let content = json!([{"type": "thinking", "thinking": reasoning, "signature": "c2lnbmVk"}, {"type": "text", "text": format!("Mail {ph}.")}]);
                    return ([("content-type", "application/json")], json!({"type": "message", "content": content}).to_string());
                }
                let events = [
                    json!({"type": "message_start", "message": {"type": "message", "content": []}}),
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": reasoning}}),
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "c2lnbmVk"}}),
                    json!({"type": "content_block_stop", "index": 0}),
                    json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
                    json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": format!("Mail {ph}.")}}),
                    json!({"type": "content_block_stop", "index": 1}),
                    json!({"type": "message_stop"}),
                ];
                ([("content-type", "text/event-stream")], events.iter().map(|d| format!("event: {}\ndata: {d}\n\n", d["type"].as_str().unwrap())).collect::<String>())
            }
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let up = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (base, store) = serve(Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), &up).await;
        let client = reqwest::Client::new();
        for stream in [false, true] {
            let request = json!({"model": "m", "stream": stream, "messages": [
                {"role": "user", "content": "Draft the reply."},
                {"role": "assistant", "content": [thinking, hidden, {"type": "text", "text": "Drafting."}]},
                {"role": "user", "content": format!("Write to {EMAIL} now.")},
            ]});
            let resp = client.post(format!("{base}/up/v1/messages")).header("content-type", "application/json").body(request.to_string()).send().await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = resp.text().await.unwrap();
            let sent = last.lock().clone();
            assert_eq!(sent["messages"][1]["content"][0].to_string(), thinking.to_string(), "stream {stream}: a thinking block changed");
            assert_eq!(sent["messages"][1]["content"][1].to_string(), hidden.to_string(), "stream {stream}: a redacted thinking block changed");
            let ph = fancy_regex::Regex::new(r"\[PRIVATE_EMAIL_\d+\]").unwrap().find(sent["messages"][2]["content"].as_str().unwrap()).unwrap().unwrap().as_str().to_string();
            let (reasoning, signature, text) = if stream {
                let events: Vec<Value> = body.lines().filter_map(|l| l.strip_prefix("data: ")).map(|d| serde_json::from_str(d).unwrap()).collect();
                let delta = |kind: &str, field: &str| events.iter().filter(|e| e["delta"]["type"] == kind).map(|e| e["delta"][field].as_str().unwrap()).collect::<String>();
                (delta("thinking_delta", "thinking"), delta("signature_delta", "signature"), delta("text_delta", "text"))
            } else {
                let reply: Value = serde_json::from_str(&body).unwrap();
                let block = |i: usize, field: &str| reply["content"][i][field].as_str().unwrap().to_string();
                (block(0, "thinking"), block(0, "signature"), block(1, "text"))
            };
            assert_eq!((reasoning, signature), (format!("Reply to {ph}."), "c2lnbmVk".to_string()), "stream {stream}: a thinking block changed");
            assert!(text == format!("Mail {EMAIL}."), "stream {stream}: the text was not restored");
        }
        let _ = std::fs::remove_dir_all(store.parent().unwrap());
    }
}
