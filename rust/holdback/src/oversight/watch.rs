//! The workbench: a page on this computer that shows what each agent session left open, and takes the user's answer
//! back to the session. `/api/*` needs this start's token.
use crate::oversight::desk::{Delivery, Desk, Eye, Unsent};
use crate::oversight::example::{self, Example};
use crate::oversight::trace;
use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    extract::{Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("../../../../web/oversight/dist/index.html");
/// The page is one file. It loads nothing, talks to this server only, and nothing may frame it.
const POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const PORT: u16 = 8788;
/// An answer says in this header which state it shows, so that the page can ask for what came after.
const MARK: &str = "x-holdback-mark";
/// How long a request waits for news, how soon it looks again at first, and how soon when nothing has happened for long.
const PATIENCE: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_millis(250);
const SLOW: Duration = Duration::from_secs(1);
/// The same two for a page that is out of sight. It only waits for what calls the user.
const AWAY: (Duration, Duration) = (Duration::from_secs(120), Duration::from_secs(4));
/// A workbench in the background ends when no page asked for anything for this many seconds.
const IDLE: u64 = 30 * 60;

struct Bench {
    desk: Desk,
    /// This start's token, which the link that `holdback watch` opens carries.
    token: String,
    /// Made-up projects for those who ask for one, each in a language of the page.
    examples: Mutex<Vec<Arc<Example>>>,
    pace: Duration,
}

impl Bench {
    /// Runs `f` at the desk that `name`, a repository or a session, belongs to.
    fn at<T>(&self, name: &str, f: impl FnOnce(&Desk) -> T) -> T {
        let example = self.examples.lock().iter().find(|e| e.holds(name)).cloned();
        f(example.as_ref().map_or(&self.desk, |e| &e.desk))
    }

    /// The made-up project, which is made when someone asks for it first.
    fn example(&self, zh: bool) -> Result<Value> {
        let mut made = self.examples.lock();
        if let Some(e) = made.iter().find(|e| e.zh == zh) {
            return Ok(e.show());
        }
        let e = Example::new(self.desk.state(), zh, self.pace)?;
        let shown = e.show();
        made.push(Arc::new(e));
        Ok(shown)
    }
}

/// Runs a request of the page off the async threads, since it reads files and asks git.
async fn answer(st: Arc<Bench>, f: impl FnOnce(&Bench) -> Result<Value> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(move || f(&st)).await {
        Ok(Ok(mut v)) => {
            // The text stays the same as long as it says the same, whatever the mark is.
            let mark = v.as_object_mut().and_then(|o| o.remove("mark"));
            ([(MARK, mark.as_ref().and_then(Value::as_str).unwrap_or_default().to_string())], Json(v)).into_response()
        }
        Ok(Err(e)) => {
            let mut body = json!({"error": e.to_string()});
            // A session that cannot be read says so, so that the page can tell it from a refused request.
            if let Some(unreadable) = e.downcast_ref::<trace::UnreadableSession>() {
                body["evidence"] = unreadable.to_json();
            }
            (StatusCode::BAD_REQUEST, Json(body)).into_response()
        }
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "holdback could not read this session"}))).into_response(),
    }
}

type Asked = Query<HashMap<String, String>>;

async fn sessions(State(st): State<Arc<Bench>>, Query(q): Asked) -> Response {
    let repo = q.get("repo").cloned();
    answer(st, move |b| Ok(b.at(repo.as_deref().unwrap_or(""), |d| d.sessions(repo.as_deref())))).await
}

async fn session(State(st): State<Arc<Bench>>, Query(q): Asked) -> Response {
    answer(st, move |b| {
        let (id, far) = (q.get("session").context("no session")?, q.get("view").map(|v| v == "board"));
        b.at(id, |d| d.session(id, far, q.get("part").and_then(|p| p.parse().ok())))
    })
    .await
}

/// The projects of this computer, and the sessions that call for the user.
async fn projects(State(st): State<Arc<Bench>>, Query(q): Asked) -> Response {
    let repo = q.get("repo").cloned();
    answer(st, move |b| Ok(b.at(repo.as_deref().unwrap_or(""), |d| d.around(repo.as_deref()).0))).await
}

/// Answers with the marks of what the page has, the `list` of a repository, `one` session and what is `around`, as soon
/// as one of them is not the one that the page brought. A page that asked again and again instead would show news later
/// and keep the computer busy.
async fn news(State(st): State<Arc<Bench>>, Query(q): Asked) -> Response {
    let q = Arc::new(q);
    let away = q.contains_key("away");
    let (patience, tick) = if away { AWAY } else { (PATIENCE, TICK) };
    let until = Instant::now() + patience;
    let (mut eye, mut rest) = (Eye::default(), tick);
    loop {
        let (b, asked) = (st.clone(), q.clone());
        let looked = tokio::task::spawn_blocking(move || {
            let of = |k: &str| asked.get(k).map(String::as_str);
            let (mut answer, mut stale) = (json!({}), false);
            b.at(of("session").or(of("repo")).unwrap_or(""), |d| {
                if of("list").or(of("one")).is_some() {
                    let (list, one) = d.news(of("repo"), of("session"), &mut eye);
                    (answer["list"], answer["one"]) = (json!(list.to_string()), json!(one.to_string()));
                }
                if of("around").is_some() {
                    let (mark, behind) = d.news_around(of("repo"), &mut eye);
                    (answer["around"], stale) = (json!(mark.to_string()), behind);
                }
            });
            let same = ["list", "one", "around"].iter().all(|k| of(k).is_none_or(|had| answer[k] == had));
            (eye, answer, same, stale)
        });
        let Ok((seen, answer, same, stale)) = looked.await else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
        eye = seen;
        if stale {
            let (b, repo) = (st.clone(), q.get("repo").cloned());
            tokio::task::spawn_blocking(move || b.at(repo.as_deref().unwrap_or(""), |d| d.catch_up(repo.as_deref())));
        }
        if !same || Instant::now() > until {
            return Json(answer).into_response();
        }
        tokio::time::sleep(rest).await;
        rest = if away { tick } else { (rest * 6 / 5).min(SLOW) };
    }
}

async fn file(State(st): State<Arc<Bench>>, Query(q): Asked) -> Response {
    answer(st, move |b| {
        let (id, path) = (q.get("session").context("no session")?, q.get("path").context("no file")?);
        b.at(id, |d| d.file(id, path))
    })
    .await
}

/// What the proxy holds in its memory for a session of a real client.
async fn held(st: &Bench, session: Option<&String>) -> Option<Value> {
    let port = st.at(session?, |d| d.guard.port())?;
    crate::call(port, "review", None).await.ok().flatten()
}

async fn kept(State(st): State<Arc<Bench>>, Query(q): Asked) -> Response {
    let held = held(&st, q.get("session")).await;
    answer(st, move |b| {
        let of = |k: &str| q.get(k).map(String::as_str);
        b.at(of("session").or(of("repo")).unwrap_or(""), |d| d.kept(of("repo"), of("session"), held.as_ref()))
    })
    .await
}

/// One real value, while the user looks at it.
async fn value(State(st): State<Arc<Bench>>, Query(q): Asked) -> Response {
    let held = held(&st, q.get("session")).await;
    answer(st, move |b| {
        let (id, item) = (q.get("session").context("no session")?, q.get("item").context("no item")?);
        b.at(id, |d| Ok(json!({"value": d.value(id, item, held.as_ref())?})))
    })
    .await
}

/// What became of a message: its name, or why it was not sent.
fn sent(result: std::result::Result<Delivery, Unsent>) -> Value {
    match result {
        Ok(Delivery::Waiting(id)) => json!({"id": id}),
        Ok(Delivery::Queued) => json!({"queued": true}),
        Ok(Delivery::Unconfirmed) => json!({"unconfirmed": true}),
        Err(why) => json!({"unsent": match why { Unsent::Secret => "secret", Unsent::Away => "away", Unsent::Empty => "empty" }}),
    }
}

/// What the user does on the page. `do` names it, `session` the session it is about.
async fn act(State(st): State<Arc<Bench>>, Json(q): Json<Value>) -> Response {
    let held = if q["do"] == "let" { held(&st, q["session"].as_str().map(str::to_string).as_ref()).await } else { None };
    answer(st, move |b| {
        let text = |k: &str| q[k].as_str().with_context(|| format!("no {k}"));
        let on = || q["on"].as_bool().context("no on");
        if q["do"] == "example" {
            return b.example(text("lang")? == "zh");
        }
        if q["do"] == "switch" || q["do"] == "kind" {
            let repo = text("repo")?;
            return b.at(repo, |d| {
                if q["do"] == "kind" {
                    return d.guard.keep_kind(text("kind")?, on()?).map(|()| json!({}));
                }
                let note = tokio::runtime::Handle::current().block_on(d.guard.switch(&d.root(Some(repo)), text("client")?, on()?))?;
                Ok(json!({"note": note}))
            });
        }
        let id = text("session")?;
        b.at(id, |d| match text("do")? {
            "let" => d.guard.let_through(&d.value(id, text("item")?, held.as_ref())?, on()?).map(|()| json!({})),
            "send" => {
                let items: Vec<String> = q["items"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
                Ok(sent(d.send(id, text("text")?, &items)?))
            }
            "stop" => Ok(sent(d.stop(id)?)),
            "withdraw" => Ok(json!({"back": d.withdraw(id, text("message")?)?})),
            "accept" => d.off(id, text("item")?, true).map(|()| json!({})),
            "reopen" => d.off(id, text("item")?, false).map(|()| json!({})),
            "answer" => d.answer(id, text("command")?, q["test"].as_bool().context("no test")?).map(|()| json!({})),
            "unanswer" => d.unanswer().map(|()| json!({})),
            "look" => d.look(id).map(|()| json!({})),
            other => bail!("cannot do {other:?}"),
        })
    })
    .await
}

async fn needs_token(State(st): State<Arc<Bench>>, req: Request, next: Next) -> Response {
    if crate::server::has_secret(req.headers(), &st.token) {
        return next.run(req).await;
    }
    (StatusCode::UNAUTHORIZED, Json(json!({"error": "This page lacks the key of this holdback. Run holdback again to open a new one."}))).into_response()
}

async fn guarded(req: Request, next: Next) -> Response {
    let mut answer = next.run(req).await;
    let headers = answer.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    answer
}

#[cfg(test)]
pub fn router(desk: Desk, token: String) -> Router {
    router_noting(desk, token, example::PACE, Arc::default())
}

/// The workbench, which notes in `asked` when a page last asked for something.
fn router_noting(desk: Desk, token: String, pace: Duration, asked: Arc<AtomicU64>) -> Router {
    let state = Arc::new(Bench { desk, token, examples: Mutex::default(), pace });
    let note = move |req: Request, next: Next| {
        asked.store(crate::oversight::mail::now_ms(), Ordering::Relaxed);
        next.run(req)
    };
    // The page holds no user data. The API needs the token, which only the user's own link carries.
    let api = Router::new()
        .route("/api/sessions", get(sessions))
        .route("/api/session", get(session))
        .route("/api/news", get(news))
        .route("/api/projects", get(projects))
        .route("/api/file", get(file))
        .route("/api/kept", get(kept))
        .route("/api/value", get(value))
        .route("/api/do", post(act))
        .route("/api/version", get(|| async { Json(json!({"version": crate::setup::VERSION})) }))
        .layer(middleware::from_fn(note))
        .route_layer(middleware::from_fn_with_state(state.clone(), needs_token));
    Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .merge(api)
        .layer(middleware::from_fn(crate::server::local_only))
        .layer(middleware::from_fn(guarded))
        .with_state(state)
}

/// Opens `url` in the browser through a page that forwards to it, which only the user can read, so that the token
/// in `url` does not appear on a command line, which other users of the machine can list.
fn open_in_browser(url: &str, port: u16) -> Result<()> {
    let page = crate::state_dir().join(format!("watch-{port}.html"));
    let link = url.replace('&', "&amp;").replace('"', "&quot;");
    let html = format!("<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0;url={link}\"><title>holdback</title><a href=\"{link}\">Open holdback</a>\n");
    crate::vault::write_private(&page, html.as_bytes())?;
    // The tests must not open windows on the computer they run on.
    if std::env::var_os("HOLDBACK_NO_BROWSER").is_some() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    std::process::Command::new("open").arg(&page).spawn()?;
    #[cfg(target_os = "linux")]
    std::process::Command::new("xdg-open").arg(&page).spawn()?;
    Ok(())
}

/// The address of the page, with what it should show: `more` is `&board` or `&example`, or nothing.
fn link(port: u16, token: &str, repo: &Path, session: Option<&str>, more: &str) -> String {
    let code = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_./~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    let mut url = format!("http://127.0.0.1:{port}/#token={token}&repo={}", code(&repo.display().to_string()));
    if let Some(s) = session {
        url += &format!("&session={}", code(s));
    }
    url + more
}

/// The token of the workbench that this user already runs on `port`, when it is of this version.
async fn running(port: u16) -> Option<String> {
    let note = crate::vault::read_private(&crate::state_dir().join(format!("watch-{port}.token"))).ok()?;
    let token = note.trim().to_string();
    let ask = crate::local_client().get(format!("http://127.0.0.1:{port}/api/version")).header(crate::server::SECRET_HEADER, &token);
    let answer: Value = serde_json::from_slice(&ask.timeout(Duration::from_secs(2)).send().await.ok()?.error_for_status().ok()?.bytes().await.ok()?).ok()?;
    (answer["version"] == crate::setup::VERSION).then_some(token)
}

#[derive(Default)]
struct Options {
    port: Option<u16>,
    session: Option<String>,
    repo: Option<PathBuf>,
    report: Option<PathBuf>,
    quiet: bool,
    /// Run on after this command has ended, until no page asks for anything any more.
    background: bool,
    /// The server that `background` started.
    until_idle: bool,
    /// What the page opens with, as the end of its link.
    more: &'static str,
    /// The time that the pretend agent takes for a step.
    pace: Option<Duration>,
}

fn options(args: &[String]) -> Result<Options> {
    let mut o = Options::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = a.split_once('=').map_or((a.as_str(), None), |(f, v)| (f, Some(v.to_string())));
        let mut value = |what: &str| inline.clone().or_else(|| it.next().cloned()).with_context(|| format!("{flag} needs {what}"));
        match flag {
            "--port" => o.port = Some(value("a port number")?.parse().context("invalid port number")?),
            "--session" => o.session = Some(value("a path or an id")?).filter(|s| !s.is_empty()),
            "--repo" => o.repo = Some(PathBuf::from(value("a directory")?)),
            "--coverage" => o.report = Some(PathBuf::from(value("a path")?)),
            "--no-open" => o.quiet = true,
            "--background" => o.background = true,
            "--until-idle" => o.until_idle = true,
            "--board" => o.more = "&board",
            "--example" => o.more = "&example",
            "--pace" => o.pace = Some(Duration::from_millis(value("a number of milliseconds")?.parse().context("--pace needs milliseconds")?)),
            _ => bail!("unknown watch option {a:?} (use --port N, --session PATH, --repo DIR, --coverage PATH, --board, --background, --no-open)"),
        }
    }
    Ok(o)
}

/// `holdback demo`: the workbench, which shows a made-up project first.
pub async fn demo_cmd(args: &[String]) -> Result<()> {
    watch_cmd(&[args, &["--example".to_string()]].concat()).await
}

pub async fn watch_cmd(args: &[String]) -> Result<()> {
    // Each thread that reads sessions keeps memory for every pattern it met, and more than three are hardly faster.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(3));
    let _ = rayon::ThreadPoolBuilder::new().num_threads(threads).build_global();
    let o = options(args)?;
    let desk = Desk::at(o.repo.clone(), None, o.report.clone());
    let session = o.session.as_deref().map(|s| desk.find(s)).transpose()?;
    let root = crate::oversight::git::RepoContext::discover(desk.start()).root;
    let ports: Vec<u16> = o.port.map_or_else(|| (PORT..PORT + 10).collect(), |p| vec![p]);
    let show = |url: &str, port: u16| {
        if !o.quiet && let Err(e) = open_in_browser(url, port) {
            eprintln!("holdback could not open a browser ({e})");
        }
    };
    // One that runs already shows any repository, but only sessions where the agents keep them.
    let plain = o.report.is_none() && session.as_deref().is_none_or(|s| desk.known(s));
    if plain && !o.until_idle {
        for port in &ports {
            if let Some(token) = running(*port).await {
                let url = link(*port, &token, &root, session.as_deref(), o.more);
                show(&url, *port);
                eprintln!("holdback is open on port {port}{}", if o.quiet { format!(": {url}") } else { String::new() });
                return Ok(());
            }
        }
    }
    if o.background {
        return start_behind(args, &ports, |port, token| show(&link(port, token, &root, session.as_deref(), o.more), port)).await;
    }
    // bind first, so that the token and the page that carries it belong to the port this process holds
    let mut bound = None;
    for port in &ports {
        if let Ok(l) = tokio::net::TcpListener::bind(("127.0.0.1", *port)).await {
            bound = Some(l);
            break;
        }
    }
    let listener = bound.with_context(|| format!("port {} is in use; pass --port N", ports[0]))?;
    let port = listener.local_addr()?.port();
    let token = crate::server::new_secret()?;
    crate::vault::write_private(&crate::state_dir().join(format!("watch-{port}.token")), token.as_bytes())?;
    let url = link(port, &token, &root, session.as_deref(), o.more);
    eprintln!("holdback watch ready at {url} (Ctrl-C to stop)");
    show(&url, port);
    let pinned = session.map(PathBuf::from).filter(|_| !plain);
    let foreign = pinned.is_some();
    let mut desk = Desk::at(o.repo, pinned, o.report);
    // The folder says where to look first. Only a record from elsewhere is judged by it.
    desk.explicit &= foreign;
    let asked = Arc::new(AtomicU64::new(crate::oversight::mail::now_ms()));
    let app = router_noting(desk, token, o.pace.unwrap_or(example::PACE), asked.clone());
    let idle = async move {
        while !o.until_idle || crate::oversight::mail::now_ms() - asked.load(Ordering::Relaxed) < IDLE * 1000 {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    };
    // Ctrl-C ends here too, so that the example takes its folder with it.
    tokio::select! {
        served = async { crate::server::serve(listener, app).await } => served?,
        () = idle => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    Ok(())
}

/// Starts a workbench that outlives this command, and hands its port and token to `show` once it answers.
async fn start_behind(args: &[String], ports: &[u16], show: impl Fn(u16, &str)) -> Result<()> {
    let free = ports.iter().find(|p| std::net::TcpListener::bind(("127.0.0.1", **p)).is_ok()).with_context(|| format!("port {} is in use; pass --port N", ports[0]))?;
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    let rest = args.iter().filter(|a| !matches!(a.as_str(), "--background" | "--no-open"));
    cmd.arg("watch").args(rest).args(["--no-open", "--until-idle", "--port", &free.to_string()]);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd.spawn()?;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(token) = running(*free).await {
            show(*free, &token);
            return Ok(());
        }
    }
    bail!("the workbench did not start; run holdback watch to see why")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oversight::mail::Mailbox;
    use crate::oversight::open::tests::{act, folder};
    use crate::oversight::scribe::Scribe;
    use std::net::SocketAddr;

    /// A value that hook mode kept from the agent in the session of `serve`.
    const VALUE: &str = "made-up-password-41";

    struct Served {
        dir: PathBuf,
        id: String,
        /// What stands in for the one value that this session met.
        item: String,
        addr: SocketAddr,
        token: String,
    }

    /// The workbench on a free port, over one session that left something open.
    async fn serve(name: &str) -> Served {
        let dir = folder(name);
        let path = dir.join("one.jsonl");
        let start = crate::oversight::mail::now_ms() / 1000 - 9000;
        let item = format!("[{}_{}]", "SECRET", 301);
        let mut w = Scribe::new(&path, &dir, start - 60, 900);
        w.raw(&json!({"type": "attachment", "attachment": {"type": "hook_success", "hookEvent": "SessionStart", "content": crate::protocols::NOTE}}).to_string());
        let call = w.call("Read", json!({"file_path": dir.join(".env")}));
        w.result(&call, &format!("KEY={item}"), false);
        act(&path, &dir, start, "e src/app.py; + pytest; e src/app.py; s All tests pass.");
        let saved = json!({"counter": 301, "values": {&item: VALUE}, "meta": {&item: {"sessions": ["one"]}}});
        crate::vault::write_private(&dir.join("state/values.json"), saved.to_string().as_bytes()).unwrap();
        let desk = Desk::new(dir.clone(), true, Some(path.clone()), None, dir.clone(), dir.join("state"));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let token = crate::server::new_secret().unwrap();
        let app = router(desk, token.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Served { dir, id: path.display().to_string(), item, addr, token }
    }

    impl Served {
        fn ask(&self, method: &str, path: &str) -> reqwest::RequestBuilder {
            let req = reqwest::Client::new().request(method.parse().unwrap(), format!("http://{}{path}", self.addr));
            if method == "POST" { req.header("content-type", "application/json").body(json!({"do": "accept", "session": self.id, "item": "x"}).to_string()) } else { req }
        }

        async fn act(&self, body: Value) -> Value {
            let r = reqwest::Client::new().post(format!("http://{}/api/do", self.addr)).header(crate::server::SECRET_HEADER, &self.token).header("content-type", "application/json").body(body.to_string());
            serde_json::from_slice(&r.send().await.unwrap().bytes().await.unwrap()).unwrap()
        }

        async fn get(&self, path: &str) -> Value {
            let r = self.ask("GET", path).header(crate::server::SECRET_HEADER, &self.token).send().await.unwrap();
            serde_json::from_slice(&r.bytes().await.unwrap()).unwrap()
        }

        fn routes(&self) -> Vec<(&'static str, String)> {
            let id = &self.id;
            vec![("GET", "/api/sessions".into()), ("GET", format!("/api/session?session={id}")), ("GET", format!("/api/news?session={id}&one=0")), ("GET", format!("/api/file?session={id}&path=src/app.py")), ("GET", format!("/api/kept?session={id}")), ("GET", format!("/api/value?session={id}&item={}", self.item)), ("GET", "/api/version".into()), ("POST", "/api/do".into())]
        }
    }

    impl Drop for Served {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Every `/api/` route answers 401 without this start's token, or with another one, shows nothing of a session
    /// and changes nothing. The page itself holds no user data and stays open.
    #[tokio::test]
    async fn the_api_needs_the_token_of_this_start() {
        let s = serve("watch-token").await;
        let other = crate::server::new_secret().unwrap();
        for (method, path) in s.routes() {
            for key in [None, Some(other.as_str())] {
                let req = s.ask(method, &path);
                let r = if let Some(k) = key { req.header(crate::server::SECRET_HEADER, k) } else { req }.send().await.unwrap();
                assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{method} {path} with {key:?}");
                let text = r.text().await.unwrap();
                assert!(!text.contains("app.py") && !text.contains("Please do") && !text.contains(VALUE), "{method} {path}: {text}");
            }
        }
        assert_eq!(std::fs::read_dir(s.dir.join("state")).unwrap().count(), 1, "a refused request changed something");
        for (method, path) in s.routes() {
            let r = s.ask(method, &path).header(crate::server::SECRET_HEADER, &s.token).send().await.unwrap();
            assert_eq!(r.status(), StatusCode::OK, "{method} {path}: {}", r.text().await.unwrap());
        }
    }

    /// Whatever a page of another site can make a browser send is refused, with or without the token, and so is an action
    /// that is not JSON, which is all that a form can send.
    #[tokio::test]
    async fn no_other_site_can_ask_or_act() {
        let s = serve("watch-site").await;
        let mut routes = s.routes();
        routes.push(("GET", "/".into()));
        let preflights: Vec<_> = routes.iter().map(|(_, path)| ("OPTIONS", path.clone())).collect();
        routes.extend(preflights);
        for (method, path) in routes {
            for (name, value) in [("host", "evil.example.com:9"), ("origin", "https://evil.example.com"), ("origin", "null"), ("sec-fetch-site", "cross-site"), ("sec-fetch-site", "same-site")] {
                let r = s.ask(method, &path).header(name, value).header(crate::server::SECRET_HEADER, &s.token).send().await.unwrap();
                assert_eq!(r.status(), StatusCode::FORBIDDEN, "{method} {path} with {name}: {value}");
            }
        }
        // A link elsewhere opens the page, which shows nothing without the token. A frame does not, and neither opens the API.
        use crate::server::tests::{FRAME, LINK};
        let from = async |says: [(&str, &str); 3], method: &'static str, path: &str| {
            says.iter().fold(s.ask(method, path), |r, (name, value)| r.header(*name, *value)).header(crate::server::SECRET_HEADER, &s.token).send().await.unwrap().status()
        };
        assert_eq!((from(LINK, "GET", "/").await, from(FRAME, "GET", "/").await, from(LINK, "POST", "/").await), (StatusCode::OK, StatusCode::FORBIDDEN, StatusCode::FORBIDDEN));
        for (method, path) in s.routes() {
            assert_eq!(from(LINK, method, &path).await, StatusCode::FORBIDDEN, "{method} {path} by a link");
        }
        let plain = reqwest::Client::new().post(format!("http://{}/api/do", s.addr)).header(crate::server::SECRET_HEADER, &s.token).header("content-type", "text/plain");
        assert_eq!(plain.body("{}").send().await.unwrap().status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(std::fs::read_dir(s.dir.join("state")).unwrap().count(), 1);
    }

    /// A page waits at `/api/news`. It hears nothing while nothing happens, and soon when something does.
    #[tokio::test]
    async fn a_waiting_page_hears_of_what_changed_and_of_nothing_else() {
        let s = serve("news").await;
        let mark = async |path: String| {
            let r = s.ask("GET", &path).header(crate::server::SECRET_HEADER, &s.token).send().await.unwrap();
            r.headers()[MARK].to_str().unwrap().to_string()
        };
        let session = format!("/api/session?session={}", s.id);
        let (list, one) = (mark("/api/sessions".into()).await, mark(session.clone()).await);
        let news = |list: &str, one: &str| format!("/api/news?session={}&list={list}&one={one}", s.id);
        let within = async |ms: u64, path: String| tokio::time::timeout(Duration::from_millis(ms), s.get(&path)).await.ok();
        assert_eq!(within(1500, news(&list, &one)).await, None, "nothing happened");
        assert_eq!(within(1500, news(&list, "1")).await, Some(json!({"list": list, "one": one})), "the page shows something else");
        let (heard, ()) = tokio::join!(within(3000, news(&list, &one)), async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            Scribe::new(Path::new(&s.id), &s.dir, crate::oversight::mail::now_ms() / 1000, 2000).user("Go on");
        });
        let heard = heard.expect("the page hears that the session went on");
        assert!(heard["list"] != list.as_str() && heard["one"] != one.as_str(), "{heard}");
        assert_eq!((heard["list"].as_str().unwrap(), heard["one"].as_str().unwrap()), (mark("/api/sessions".into()).await.as_str(), mark(session.clone()).await.as_str()));
        // A subagent writes to a record of its own.
        let mut helper = Scribe::new(Path::new(&s.id), &s.dir, crate::oversight::mail::now_ms() / 1000, 3000).agent("Look around");
        let (list, one) = (mark("/api/sessions".into()).await, mark(session.clone()).await);
        let (heard, ()) = tokio::join!(within(3000, news(&list, &one)), async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            helper.edit("src/a.rs", "1", "2");
        });
        let heard = heard.expect("the page hears of what the subagent did");
        assert!(heard["one"] != one.as_str(), "{heard}");
        std::fs::remove_file(&s.id).unwrap();
        assert_eq!(within(3000, news("1", heard["one"].as_str().unwrap())).await.unwrap()["one"], "0", "the record is gone");
    }

    /// What an agent wrote is shown as text. Should any of it get into the page as code, it finds nothing to load,
    /// nowhere to send to, and no frame around it.
    #[tokio::test]
    async fn the_page_may_load_and_send_nothing_elsewhere() {
        let s = serve("watch-policy").await;
        let r = s.ask("GET", "/").send().await.unwrap();
        let policy = r.headers()["content-security-policy"].to_str().unwrap().to_string();
        for rule in ["default-src 'none'", "connect-src 'self'", "frame-ancestors 'none'", "form-action 'none'", "base-uri 'none'"] {
            assert!(policy.contains(rule), "{rule}");
        }
        assert!(!policy.contains("http") && !policy.contains('*'), "{policy}");
        assert_eq!((r.headers()["cache-control"].to_str().unwrap(), r.headers()["x-content-type-options"].to_str().unwrap()), ("no-store", "nosniff"));
        let page = r.text().await.unwrap();
        assert!(!page.contains("src=\"http") && !page.contains("href=\"http"), "the page is one file");
    }

    #[tokio::test]
    async fn the_page_can_send_accept_and_take_back() {
        let s = serve("watch-act").await;
        let open = |j: &Value| j["open"].as_array().unwrap().iter().filter(|i| i["off"] == false).count();
        let path = format!("/api/session?session={}", s.id);
        let j = s.get(&path).await;
        assert_eq!(open(&j), 1);
        let item = j["open"][0]["id"].clone();
        s.act(json!({"do": "accept", "session": s.id, "item": item})).await;
        assert_eq!(open(&s.get(&path).await), 0);
        s.act(json!({"do": "reopen", "session": s.id, "item": item})).await;
        assert_eq!(open(&s.get(&path).await), 1);
        assert_eq!(s.act(json!({"do": "send", "session": s.id, "text": "Go on"})).await["unsent"], "away");
        let mail = Mailbox::of(&s.dir.join("state"), &s.id);
        let mine = mail.sit();
        let sent = s.act(json!({"do": "send", "session": s.id, "text": "Rerun pytest", "items": [j["open"][0]["key"]]})).await;
        assert_eq!(s.get(&path).await["waiting"], json!([sent["id"]]));
        assert_eq!(mail.hear(&mine, Duration::from_millis(5), &mut || false).as_deref(), Some("Rerun pytest"));
        assert_eq!(s.act(json!({"do": "withdraw", "session": s.id, "message": sent["id"]})).await["back"], false);
        let busy = s.get(&path).await;
        assert_eq!((&busy["running"], &busy["open"][0]["busy"]), (&json!(true), &json!(true)));
        assert!(s.act(json!({"do": "dance", "session": s.id})).await["error"].is_string());
        assert!(s.act(json!({"do": "send", "session": "/etc/hosts", "text": "x"})).await["error"].is_string());
    }

    /// Only the one request that names a value answers with it. Everything else about it works without.
    #[tokio::test]
    async fn a_real_value_leaves_only_when_it_is_asked_for() {
        let s = serve("watch-value").await;
        let kept = format!("/api/kept?session={}", s.id);
        for (method, path) in s.routes().into_iter().filter(|(_, p)| !p.starts_with("/api/value")) {
            let text = s.ask(method, &path).header(crate::server::SECRET_HEADER, &s.token).send().await.unwrap().text().await.unwrap();
            assert!(!text.contains(VALUE), "{method} {path}");
        }
        assert_eq!(s.get(&kept).await["values"][0], json!({"id": s.item, "kind": "secret", "from": ".env", "size": 19, "through": false, "listed": false}));
        assert_eq!(s.get(&format!("/api/value?session={}&item={}", s.id, s.item)).await, json!({"value": VALUE}));
        assert!(s.get(&format!("/api/value?session={}&item=x", s.id)).await["error"].is_string());

        s.act(json!({"do": "let", "session": s.id, "item": s.item, "on": true})).await;
        assert_eq!(s.get(&kept).await["values"][0]["through"], true);
        s.act(json!({"do": "let", "session": s.id, "item": s.item, "on": false})).await;
        assert_eq!(s.get(&kept).await["values"][0]["through"], false);

        let repo = s.dir.display().to_string();
        assert_eq!(s.act(json!({"do": "kind", "repo": repo, "kind": "names", "on": false})).await, json!({}));
        assert_eq!(s.act(json!({"do": "switch", "repo": repo, "client": "claude", "on": false})).await["note"], Value::Null);
        let now = s.get(&format!("/api/kept?repo={repo}")).await;
        assert_eq!((&now["kinds"], &now["clients"][0]["on"], &now["values"]), (&json!({"contact": true, "names": false}), &json!(false), &Value::Null));
        assert!(s.act(json!({"do": "switch", "repo": repo, "client": "claude"})).await["error"].is_string(), "a switch without a side");
    }

    /// A session that cannot be read in full says so, and one that cannot be read at all is an error with a way out.
    #[tokio::test]
    async fn missing_evidence_is_told() {
        use crate::oversight::trace::fixtures::*;
        let dir = folder("watch-evidence");
        let mut sql = reference_sql(Layout::Split, &dir.display().to_string());
        sql += &part("ses_chat", "msg_gone", 0, &json!({"type": "text", "text": "SYNTHETIC-RECORD-TEXT"}));
        let db = build_db(&sql);
        for (path, status) in [(session_path(&db, "ses_chat"), 200), (session_path(&dir.join("gone.db"), "ses_chat"), 400)] {
            let desk = Desk::new(dir.clone(), true, Some(path.clone()), None, dir.clone(), dir.join("state"));
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let app = router(desk, "t".repeat(40));
            tokio::spawn(async move { axum::serve(listener, app).await });
            let url = format!("http://{addr}/api/session?session={}", path.display().to_string().replace('#', "%23"));
            let r = reqwest::Client::new().get(url).header(crate::server::SECRET_HEADER, "t".repeat(40)).send().await.unwrap();
            assert_eq!(r.status().as_u16(), status);
            let body: Value = serde_json::from_slice(&r.bytes().await.unwrap()).unwrap();
            assert!(!body.to_string().contains("SYNTHETIC-RECORD-TEXT"));
            if status == 200 {
                assert_eq!(body["partial"], true);
            } else {
                assert_eq!(body["evidence"]["issues"][0]["code"], "missing_database");
                assert!(body["evidence"]["recovery"].as_str().is_some_and(|r| !r.is_empty()));
            }
        }
        let _ = std::fs::remove_file(&db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_link_carries_what_to_show() {
        let url = link(8788, "abc", Path::new("/w/my app"), Some("/h/.claude/projects/-w/1.jsonl"), "&board");
        assert_eq!(url, "http://127.0.0.1:8788/#token=abc&repo=/w/my%20app&session=/h/.claude/projects/-w/1.jsonl&board");
        let o = options(&["--port=9".into(), "--session".into(), String::new(), "--board".into()]).unwrap();
        assert_eq!((o.port, o.session, o.more), (Some(9), None, "&board"));
        assert!(options(&["--what".into()]).is_err() && options(&["--port".into()]).is_err());
    }
}
