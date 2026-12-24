//! holdback: keep personal data and secrets out of requests to cloud models.
mod checked_json;
#[cfg(test)]
mod contract;
mod credentials;
mod detect;
mod hooks;
mod models;
mod native;
#[cfg(test)]
mod odd;
mod oversight;
mod pieces;
mod precision;
mod protocols;
mod server;
mod service;
mod setup;
mod student;
mod upgrade;
mod vault;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const USAGE: &str = "holdback: know what your coding agent missed, and keep private data on your computer

usage:
  holdback                                       open the workbench: what each agent session left open, and a reply
  holdback next [--session ID] [--repo DIR] [--json]
                                                 what the newest session left open, as a request for its agent
  holdback board [--session ID]                  open a long session as a board
  holdback board --track NAME --command TEXT --pattern REGEX [--goal N]
                                                 follow a number on the board: the first group of REGEX in what each
                                                 command with TEXT in it prints. --list shows them, --untrack NAME
                                                 drops one
  holdback demo [--port N] [--no-open]           the workbench on a made-up project, with an agent that only pretends
  holdback serve [--port N]                      start the proxy (default 127.0.0.1:8787); status page at /_holdback
  holdback run claude   [--upstream NAME] [args] start the proxy if needed, then Claude Code pointed at it
  holdback run codex    [--upstream NAME] [args] same for Codex, through a \"holdback\" model provider
  holdback run opencode [--port N] [args]        same for OpenCode (standalone, routing anthropic/openai/deepseek)
  holdback run dsh      [--upstream NAME] [args] same for DeepSeek Harness (DEEPSEEK_BASE_URL)
  holdback init [--harness NAME]... [--proxy] [--port N] [--no-service] [--dry-run] [--json]
                                                 register holdback with installed harnesses (claude, codex, opencode,
                                                 dsh, antigravity, generic) and install its background service
  holdback init --undo [--harness NAME]... [--port N] [--no-service] [--dry-run] [--json]
                                                 take out what init wrote; without --harness also remove the service
  holdback setup <harness> [--proxy] [--port N] [--no-service] [--dry-run] [--json]
                                                 configure one harness (alias for `holdback init --harness <harness>`)
  holdback service <install|uninstall|status> [--port N] [--dry-run] [--json]
                                                 manage the background `holdback serve` service (launchd / systemd)
  holdback doctor [--port N] [--json]            check the installation, proxy, service and harness configs
  holdback status [--port N]                     what the running proxy has replaced so far
  holdback review [--port N] [--masked]          each replaced value with its context; prints the real values,
                                                 or with --masked only their shape, which is safe to share
  holdback keep VALUE...                         never replace these values; with no value, show both lists
  holdback replace VALUE...                      always replace these values, such as a name the detector misses
  holdback prune [--port N] [--retired] [--older-than DAYS] [--dry-run]
                                                 drop saved entries that are retired, kept or restore in no session
                                                 (the default, or --retired), or unused for DAYS (--older-than)
  holdback reset [--port N] --force              clear all saved placeholders (breaks restore in older resumed sessions)
  holdback audit [--session PATH] [--repo DIR] [--coverage PATH] [--json] [--all-turns] [--fail-on-issues]
                                                 audit an agent session: semantic units, claim-to-evidence ledger, coverage, locks;
                                                 with --fail-on-issues exit with 1 while something is open
  holdback watch [--port N] [--session PATH] [--repo DIR] [--coverage PATH] [--board] [--background] [--no-open]
                                                 the same as the bare command, with options (default :8788)
  holdback lock [FILE...] [--id NAME] [--note TEXT] [--list] [--unlock ID] [--clear]
                                                 lock verified files/units and detect post-lock agent regressions
  holdback steer [--session PATH] [--repo DIR] [--coverage PATH] [--reject TEXT]...
                                                 export structured lock and verification steering constraints
  holdback hook                                  answer one Claude Code hook event from standard input (hook mode)
  holdback --version

upstreams: anthropic, openai, deepseek, deepseek-anthropic, plus HOLDBACK_UPSTREAMS=\"name=https://host/base,...\"
detector: holdback's distilled model (about 115 MB), downloaded on first start to ~/.cache/holdback;
  HOLDBACK_DETECTOR=privacy-filter runs OpenAI's Privacy Filter instead (about 0.9 GB); HF_ENDPOINT picks a mirror
hook mode: saves its placeholder map to ~/.local/state/holdback; override with HOLDBACK_STATE_DIR
documentation: https://daveyuwang.github.io/holdback/";

/// Where hook mode saves the placeholder map and `holdback serve` the secret of its endpoints.
fn state_dir() -> PathBuf {
    std::env::var("HOLDBACK_STATE_DIR").map(PathBuf::from).unwrap_or_else(|_| default_state_dir())
}

/// `~/.local/state/holdback`. The Claude Code plugin's `session_start.sh` finds the same folder for the log of a proxy
/// that it starts.
fn default_state_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    Path::new(&home).join(".local").join("state").join("holdback")
}

/// Where hook mode saves the placeholder map.
fn store_file() -> PathBuf {
    state_dir().join("values.json")
}

/// The log of a `holdback serve` that holdback starts itself, in the state folder, which only the user can read.
fn server_log() -> PathBuf {
    state_dir().join("holdback.log")
}

/// Where `holdback keep` and `holdback replace` record the user's corrections.
fn lists_file() -> PathBuf {
    let dir = std::env::var("HOLDBACK_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        Path::new(&home).join(".config").join("holdback")
    });
    dir.join("lists.json")
}

/// keep / replace: add values to one list and take them off the other. The running process rereads the file
/// before its next request.
fn correct(list: &str, values: &[String]) -> Result<()> {
    let path = lists_file();
    let file = vault::correct(&path, list, values)?;
    println!("never replaced: {}\nalways replaced: {}\n(edit {} to remove an entry)", file["keep"], file["replace"], path.display());
    Ok(())
}

/// Binds the port, writes this start's secret and only then serves (see `server::listen`).
async fn serve(port: u16, startup_log: bool) -> Result<()> {
    let t0 = Instant::now();
    use std::io::Write;
    check_port(port).await?;
    let mut owner = vault::lock_state(&state_dir())?;
    owner.set_len(0)?;
    write!(owner, "{port}")?;
    if startup_log {
        // Only the owner redirects its own output. A competing launcher cannot replace its log.
        let log = vault::create_private(&server_log())?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
                // SAFETY: log is open for both calls. dup2 installs a separate descriptor for each stream.
                if unsafe { libc::dup2(log.as_raw_fd(), fd) } == -1 {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
        }
    }
    let store = store_file();
    let vault = vault::Vault::open(models::load().await?, lists_file(), &store)?;
    let (listener, secret) = match server::listen(port, &state_dir()).await {
        Ok(bound) => bound,
        Err(e) if in_use(&e) => bail!(port_taken(port).await),
        Err(e) => return Err(e),
    };
    let port = listener.local_addr()?.port();
    eprintln!("Ready on http://127.0.0.1:{port} in {:.1}s (status page: http://127.0.0.1:{port}/_holdback)", t0.elapsed().as_secs_f32());
    #[cfg(unix)]
    tokio::spawn(upgrade::follow(vec!["serve".into(), "--port".into(), port.to_string().into()], upgrade::TIMES));
    server::serve(listener, server::app(vault, store, secret, port)).await?;
    Ok(())
}

/// Fails before the model loads when another process holds `port`, with what holds it and what to do.
async fn check_port(port: u16) -> Result<()> {
    if port == 0 {
        return Ok(());
    }
    match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => bail!(port_taken(port).await),
        Err(e) => Err(e).with_context(|| format!("could not listen on port {port}")),
    }
}

fn in_use(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::AddrInUse))
}

/// What holds `port`, which this holdback serve cannot bind, and one way out: a holdback serve that answers, or
/// another program.
async fn port_taken(port: u16) -> String {
    if let Some(st) = ask(port, "status").await {
        let version = st["version"].as_str().unwrap_or("of another version");
        return format!(
            "holdback {version} is already running on port {port}, so this one cannot start there. `holdback status --port {port}` shows it; to run this binary instead, stop it first (`kill $(lsof -tiTCP:{port} -sTCP:LISTEN)`)"
        );
    }
    let free = free_port_after(port).await;
    format!(
        "port {port} is in use by another program, so holdback serve cannot start there. Stop that program (`lsof -nP -iTCP:{port} -sTCP:LISTEN` names it), or use a free port: `holdback serve --port {free}`, and `holdback init --port {free}` so configured clients follow"
    )
}

/// The first port after `port` that this machine can listen on now, to suggest one.
async fn free_port_after(port: u16) -> u16 {
    for p in port.saturating_add(1)..=port.saturating_add(50) {
        if tokio::net::TcpListener::bind(("127.0.0.1", p)).await.is_ok() {
            return p;
        }
    }
    port.saturating_add(1)
}

/// Whether a program accepts connections on `port`, holdback or not.
pub(crate) async fn listening(port: u16) -> bool {
    matches!(tokio::time::timeout(Duration::from_secs(1), tokio::net::TcpStream::connect(("127.0.0.1", port))).await, Ok(Ok(_)))
}

/// The secret of the `holdback serve` on `port`, and the file it came from: the newest `secret-<port>` in this
/// command's state folder and in that of the background service when it serves `port`. The two differ when only
/// one of them has HOLDBACK_STATE_DIR set, such as a hook that Claude Code runs with its own environment.
fn secret(port: u16) -> Option<(String, PathBuf)> {
    let mut dirs = vec![state_dir()];
    if let Some(service) = service::installed(port) {
        let dir = service.env.get("HOLDBACK_STATE_DIR").map(PathBuf::from).unwrap_or_else(default_state_dir);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let (_, file) = dirs
        .iter()
        .map(|d| server::secret_file(d, port))
        .filter_map(|f| Some((std::fs::metadata(&f).ok()?.modified().ok()?, f)))
        .max()?;
    Some((vault::read_private(&file).ok()?.trim().to_string(), file))
}

/// What to do when `holdback serve` refuses a command's secret.
const REFUSED_FIX: &str = "It runs with another HOLDBACK_STATE_DIR: give this command the same one, or restart holdback serve with this command's";

/// Why the `holdback serve` on `port` refused this command, which sent the secret in `file` or found none.
fn refused(port: u16, file: Option<&Path>) -> String {
    match file {
        Some(file) => format!("holdback serve on port {port} refused the secret in {}", file.display()),
        None => format!("holdback serve on port {port} needs the secret it wrote when it started, and this command found no {}", server::secret_file(&state_dir(), port).display()),
    }
}

/// The client for the local `holdback serve`. It never goes through a proxy, whatever HTTP_PROXY, http_proxy, ALL_PROXY
/// or the system settings name.
fn local_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().expect("http client")
}

/// The public status of the running proxy, or None when no proxy answers.
async fn ask(port: u16, page: &str) -> Option<Value> {
    let r = local_client().get(format!("http://127.0.0.1:{port}/_holdback/{page}")).timeout(Duration::from_secs(1)).send().await.ok()?;
    serde_json::from_slice(&r.bytes().await.ok()?).ok()
}

/// Sends a request to an endpoint of the running proxy that returns or changes user data: a GET without a body, a
/// JSON POST with one. It carries the secret of `holdback serve`, or an empty one when this command found none,
/// because a request without the header is how `holdback serve` tells a hook from before 0.7.0. Returns the answer
/// and the file the secret came from; None when no proxy answers.
async fn send(port: u16, page: &str, body: Option<Value>) -> Option<(reqwest::Response, Option<PathBuf>)> {
    let client = local_client();
    let url = format!("http://127.0.0.1:{port}/_holdback/{page}");
    let req = match &body {
        Some(body) => client.post(&url).header("content-type", "application/json").body(body.to_string()),
        None => client.get(&url),
    };
    let (key, file) = secret(port).unzip();
    let r = req.header(server::SECRET_HEADER, key.unwrap_or_default()).timeout(Duration::from_secs(5)).send().await.ok()?;
    Some((r, file))
}

/// Calls an endpoint of the running proxy that returns or changes user data (see `send`). None when no proxy
/// answers; an error when it refuses or fails.
async fn call(port: u16, page: &str, body: Option<Value>) -> Result<Option<Value>> {
    let Some((r, file)) = send(port, page, body).await else { return Ok(None) };
    match r.status() {
        s if s.is_success() => Ok(Some(serde_json::from_slice(&r.bytes().await?).context("unexpected answer from the proxy")?)),
        reqwest::StatusCode::UNAUTHORIZED => bail!("{}. {REFUSED_FIX}", refused(port, file.as_deref())),
        s => bail!("holdback serve on port {port} answered {s}: {}", r.text().await.unwrap_or_default().trim()),
    }
}

fn parse_days(raw: &str) -> Result<u64> {
    raw.strip_suffix('d').unwrap_or(raw).parse::<u64>().with_context(|| format!("expected a number of days, got {raw:?}"))
}

async fn prune_cmd(args: &[String]) -> Result<()> {
    let (port, _, rest) = take_options(args);
    let (mut older_than, mut retired, mut dry_run) = (None, false, false);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--retired" => retired = true,
            "--dry-run" => dry_run = true,
            "--older-than" => older_than = Some(parse_days(it.next().context("--older-than needs a number of days")?)?),
            _ if a.starts_with("--older-than=") => older_than = Some(parse_days(&a[13..])?),
            other => bail!("unknown prune option {other:?} (use --retired, --older-than DAYS, --dry-run)"),
        }
    }
    if older_than.is_none() {
        retired = true;
    }
    let (removed, remaining) = match call(port, "prune", Some(json!({"older_than_days": older_than, "retired": retired, "dry_run": dry_run}))).await? {
        Some(res) => (res["removed"].as_u64().unwrap_or(0) as usize, res["remaining"].as_u64().unwrap_or(0) as usize),
        None => {
            let _lock = vault::lock_state(&state_dir())?;
            vault::prune_file(&store_file(), &lists_file(), older_than, retired, dry_run)?
        }
    };
    let verb = if dry_run { "would remove" } else { "removed" };
    println!("{verb} {removed} saved values ({remaining} remaining)");
    Ok(())
}

async fn reset_cmd(args: &[String]) -> Result<()> {
    let (port, _, rest) = take_options(args);
    if !rest.iter().any(|a| a == "--force") {
        bail!("pass --force to clear all saved placeholders (resumed older hook sessions will no longer restore them)");
    }
    let removed = match call(port, "reset", Some(json!({}))).await? {
        Some(res) => res["removed"].as_u64().unwrap_or(0) as usize,
        None => {
            let _lock = vault::lock_state(&state_dir())?;
            vault::reset_file(&store_file())?
        }
    };
    println!("cleared {removed} saved values");
    Ok(())
}

/// `holdback status`: what the running proxy has replaced and what traffic reached it. Facts go to standard
/// output, hints to standard error.
async fn status_cmd(port: u16) -> Result<()> {
    let Some(st) = call(port, "status", None).await? else {
        if listening(port).await {
            bail!(port_taken(port).await);
        }
        bail!("no proxy on port {port}; start one with `holdback serve --port {port}`, or run `holdback doctor` to see what is set up");
    };
    let (facts, hints) = status_lines(&st, port);
    for line in facts {
        println!("{line}");
    }
    for line in hints {
        eprintln!("{line}");
    }
    Ok(())
}

/// The lines of `holdback status` for the status `st` of the proxy on `port`: facts, then hints.
fn status_lines(st: &Value, port: u16) -> (Vec<String>, Vec<String>) {
    let version = st["version"].as_str().unwrap_or("older than 0.1.0");
    let mut facts = vec![format!("holdback {version} on port {port} with the {} detector", st["detector"].as_str().unwrap_or("?"))];
    let mut hints = vec![];
    if version != setup::VERSION {
        hints.push(format!(
            "this command is holdback {}, the proxy on port {port} is {version}: restart the proxy so both match (`holdback doctor` names the fix)",
            setup::VERSION
        ));
    }
    if let Some(reason) = st["lists_error"].as_str() {
        facts.push(reason.to_string());
    }
    facts.push(format!("{} private values kept locally; replaced: {}", st["distinct_values"], st["replaced_by_type"]));
    let through: Vec<&str> = st["kinds_let_through"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !through.is_empty() {
        facts.push(format!("let through as you set it: {}", through.join(", ")));
    }
    let rows = st["unredacted"].as_array().cloned().unwrap_or_default();
    for (outcome, label) in [("refused", "refused"), ("failed", "could not redact"), ("forwarded", "forwarded as is")] {
        let items: Vec<String> = rows
            .iter()
            .filter(|r| r["outcome"] == outcome)
            .map(|r| format!("{} {} {} ({})", r["method"].as_str().unwrap_or(""), r["upstream"].as_str().unwrap_or(""), r["path"].as_str().unwrap_or(""), r["count"]))
            .collect();
        if !items.is_empty() {
            facts.push(format!("{label}: {}", items.join(", ")));
        }
    }
    if let Some(n) = st["unredacted_other"].as_u64().filter(|&n| n > 0) {
        facts.push(format!("not redacted, in rows not shown: {n}"));
    }
    if let Some(n) = st["kept_placeholders"].as_u64().filter(|&n| n > 0) {
        facts.push(format!("left as text in replies: {n} placeholders that their requests did not hold"));
    }
    let traffic = &st["traffic"];
    match (traffic["redacted_requests"].as_u64(), traffic["hook_events"].as_u64()) {
        (Some(0), Some(0)) => {
            facts.push("traffic: no request or hook event since the proxy started".into());
            hints.push("A listening proxy protects only the clients that send their requests to it. `holdback doctor` shows which clients are set up.".into());
        }
        (Some(requests), Some(events)) => facts.push(format!("traffic: {requests} requests redacted and sent, {events} hook events answered since the proxy started")),
        _ => facts.push(format!("traffic: not reported by holdback {version}")),
    }
    (facts, hints)
}

async fn running(port: u16) -> Option<Value> {
    ask(port, "status").await
}

/// Prints every replaced value so wrong replacements can be found. The values are real unless `masked`, which
/// shows their shape (see vault::shape).
async fn review(port: u16, masked: bool) -> Result<()> {
    let Some(rows) = call(port, "review", None).await? else { bail!("no proxy on port {port}; start one with `holdback serve`") };
    let rows = rows.as_array().context("unexpected answer from the proxy")?;
    let text = |r: &Value, key: &str| -> String {
        let s = r[key].as_str().unwrap_or("").replace(char::is_control, " ");
        if masked && key != "placeholder" { vault::shape(&s) } else { s }
    };
    let width = |key: &str| rows.iter().map(|r| text(r, key).chars().count()).max().unwrap_or(0).max(key.len());
    let (wp, wv) = (width("placeholder"), width("value"));
    let note = if masked { "Values are masked to their shape." } else { "These are the real values: keep this output away from models and logs." };
    println!("{} values replaced since the proxy started. {note}", rows.len());
    println!("\n{:>8}  {:>7}  {:wp$}  {:wv$}  first seen in", "detected", "matched", "placeholder", "value");
    for r in rows {
        println!("{:>8}  {:>7}  {:wp$}  {:wv$}  {}", r["detected"].as_u64().unwrap_or(0), r["matched"].as_u64().unwrap_or(0), text(r, "placeholder"), text(r, "value"), text(r, "context"));
    }
    Ok(())
}

/// Where the proxy runs when a command names no port.
fn proxy_port() -> u16 {
    std::env::var("HOLDBACK_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8787)
}

/// Pull our own options (--port, --upstream) out of the arguments; the rest belongs to the agent.
fn take_options(args: &[String]) -> (u16, Option<String>, Vec<String>) {
    let mut port = proxy_port();
    let (mut upstream, mut rest) = (None, vec![]);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => port = it.next().and_then(|p| p.parse().ok()).unwrap_or(port),
            "--upstream" => upstream = it.next().cloned(),
            _ if a.starts_with("--port=") => port = a[7..].parse().unwrap_or(port),
            _ if a.starts_with("--upstream=") => upstream = Some(a[11..].to_string()),
            _ => rest.push(a.clone()),
        }
    }
    if rest.first().map(String::as_str) == Some("--") {
        rest.remove(0);
    }
    (port, upstream, rest)
}

/// Starts `holdback serve`, with its output in `server_log()`, and waits until it answers. `detached` puts it in its
/// own process group, so it outlives the hook or session that started it.
async fn start_proxy(port: u16, detached: bool) -> Result<Option<std::process::Child>> {
    let dir = state_dir();
    let mut child = None;
    if !vault::state_serves(&dir, port) {
        let mut cmd = Command::new(upgrade::program()?);
        cmd.args(["serve", "--port", &port.to_string(), "--startup-log"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(unix)]
        if detached {
            std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        }
        child = Some(cmd.spawn()?);
    }
    let deadline = Instant::now() + Duration::from_secs(1800);
    while running(port).await.is_none() {
        if let Some(ours) = &mut child && ours.try_wait()?.is_some() {
            child = None;
        }
        if child.is_none() && !vault::state_serves(&dir, port) {
            if listening(port).await && running(port).await.is_none() {
                bail!(port_taken(port).await);
            }
            bail!("the proxy did not start on port {port}; see {}", server_log().display());
        }
        if Instant::now() > deadline {
            bail!("the proxy did not start; see {}", server_log().display());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(child)
}

/// hook: one Claude Code hook event on standard input, the hook's answer on standard output. Starts the local
/// process when it is not running. If that does not answer in time, refuses this hook's secret or is older than this
/// hook, the tool call is denied or its output withheld (see hooks::unavailable). Input that is not a hook event gets
/// no answer and exit status 2: the plugin's `hook.sh` then denies a PreToolUse call, as Claude Code does for a hook
/// that exits with 2.
async fn hook(port: u16) -> Result<()> {
    let raw = std::io::read_to_string(std::io::stdin())?;
    let Some(mut event) = hook_event(&raw) else {
        eprintln!("holdback hook: standard input is not a Claude Code hook event, so holdback cannot answer it");
        std::process::exit(2);
    };
    let mut raw = raw;
    if event["hook_event_name"] == "SessionStart" && let Ok(client) = std::env::var("HOLDBACK_CLIENT") {
        event["client"] = json!(client);
        raw = event.to_string();
    }
    if event["hook_event_name"] == "UserPromptSubmit" {
        // Where a person types. With `claude -p` and in programs that use Claude Code the prompt can hold a whole file.
        event["typed"] = json!(std::env::var("CLAUDE_CODE_ENTRYPOINT").is_ok_and(|entry| matches!(&*entry, "cli" | "claude-desktop" | "claude-vscode")));
        raw = event.to_string();
    }
    let deadline = hook_deadline(event["hook_event_name"].as_str().unwrap_or(""));
    println!("{}", hook_answer(port, &raw, &event, deadline).await);
    Ok(())
}

/// The event in `raw`: a JSON object with a `hook_event_name`.
fn hook_event(raw: &str) -> Option<Value> {
    serde_json::from_str::<Value>(raw).ok().filter(|event| event["hook_event_name"].is_string())
}

/// How long `holdback hook` may take for an event: less than the timeout that the plugin's `hooks.json` gives it, so
/// that holdback's own answer decides the event.
fn hook_deadline(event: &str) -> Duration {
    Duration::from_secs(match event {
        "PostToolUse" | "Request" => 270,
        "MessageDisplay" | "UserPromptSubmit" => 25,
        _ => 100,
    })
}

/// The answer to `event`, whose text is `raw`, from the `holdback serve` on `port`, or the fail-closed answer when
/// none comes within `deadline`. A server that this hook started keeps starting.
async fn hook_answer(port: u16, raw: &str, event: &Value, deadline: Duration) -> String {
    let answer = tokio::time::timeout(deadline, ask_hook(port, raw)).await.unwrap_or(Err(hooks::Unanswered::Late));
    let answer = match answer {
        Ok(text) if event["hook_event_name"] == "SessionStart" => Ok(with_note(text, running(port).await)),
        other => other,
    };
    answer.unwrap_or_else(|why| {
        // An invalid policy can prevent the server from starting at all.
        let why = if matches!(why, hooks::Unanswered::NotRunning | hooks::Unanswered::Late | hooks::Unanswered::Failed) && vault::read_lists(&lists_file()).is_err() {
            hooks::Unanswered::Lists
        } else {
            why
        };
        hooks::unavailable(event, why).to_string()
    })
}

/// The answer to the start of a session, with a word about a proxy of another version that stays until somebody restarts
/// it. `session_start.sh` says the same for a session that sends its requests through the proxy.
fn with_note(text: String, proxy: Option<Value>) -> String {
    // one from before 1.2.0 does not check whole requests
    let runs = proxy.and_then(|st| st["version"].as_str().map(str::to_string)).filter(|v| upgrade::stays(v) || setup::older(v, "1.2.0"));
    let (Some(runs), Ok(mut answer)) = (runs, serde_json::from_str::<Value>(&text)) else { return text };
    let said = answer["systemMessage"].as_str().unwrap_or("").to_string();
    answer["systemMessage"] = json!(format!("{said} The proxy still runs holdback {runs}: `holdback doctor` says how to restart it.").trim());
    answer.to_string()
}

/// Sends the hook event `raw` to the `holdback serve` on `port`, and starts one first when none runs.
async fn ask_hook(port: u16, raw: &str) -> Result<String, hooks::Unanswered> {
    let ask = || async {
        let mut req = local_client().post(format!("http://127.0.0.1:{port}/_holdback/hook")).header("content-type", "application/json").body(raw.to_string());
        // read for each call: a proxy that this hook starts writes a new secret. Without one the header goes empty:
        // an event with no header at all is answered as one from a hook older than the server
        req = req.header(server::SECRET_HEADER, secret(port).map(|(s, _)| s).unwrap_or_default());
        match req.send().await {
            Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => Err(hooks::Unanswered::Refused),
            // a holdback serve from before 0.7.0 answers without the mark, and restores by its older rules
            Ok(r) if r.status().is_success() && !r.headers().contains_key(server::HOOK_HEADER) => Err(hooks::Unanswered::OlderServer),
            Ok(r) if r.status().is_success() => r.text().await.map_err(|_| hooks::Unanswered::NotRunning),
            Ok(_) => Err(hooks::Unanswered::Failed),
            Err(_) => Err(hooks::Unanswered::NotRunning),
        }
    };
    let answer = ask().await;
    if matches!(answer, Err(hooks::Unanswered::NotRunning)) && running(port).await.is_none() {
        start_proxy(port, true).await.map_err(|_| hooks::Unanswered::NotRunning)?;
        return ask().await;
    }
    answer
}

/// hook failed: no hook can change what a failed Bash command printed. Claude Code reads that from a file when the command
/// has ended, and the file is still the standard output of what the command's shell runs last. The plugin has each shell
/// run this last when its command failed (see `session_start.sh`), so the output is checked in place. Without such a file
/// there is nothing to do, and in Claude Code's sandbox nothing can be done, because no command there reaches the proxy.
async fn hook_failed(port: u16) -> Result<()> {
    if std::env::var_os("SANDBOX_RUNTIME").is_some() {
        return Ok(());
    }
    let session = std::env::var("CLAUDE_CODE_SESSION_ID").unwrap_or_default();
    let Some((path, mut file)) = claude_output(&session) else { return Ok(()) };
    let printed = std::fs::read(path)?;
    // The model gets no more than the first characters of a long output, 30,000 unless the user wants another number.
    let shown = std::env::var("BASH_MAX_OUTPUT_LENGTH").ok().and_then(|n| n.parse().ok()).unwrap_or(0).max(30_000);
    let (mut checked, mut characters, mut at) = (Vec::new(), 0, 0);
    while at < printed.len() && characters < shown {
        let end = piece_end(&printed, at);
        let piece = String::from_utf8_lossy(&printed[at..end]);
        let event = json!({"hook_event_name": "PostToolUse", "session_id": session, "tool_name": "Bash", "tool_input": {},
            "tool_response": {"stdout": piece, "stderr": "", "interrupted": false}});
        let Ok(Ok(answer)) = tokio::time::timeout(Duration::from_secs(60), ask_hook(port, &event.to_string())).await else {
            checked = b"[withheld: holdback could not check what this command printed]\n".to_vec();
            at = printed.len();
            break;
        };
        let answer: Value = serde_json::from_str(&answer)?;
        let changed = answer.pointer("/hookSpecificOutput/updatedToolOutput/stdout").and_then(Value::as_str);
        checked.extend(changed.map_or(&printed[at..end], str::as_bytes));
        characters += changed.unwrap_or(&piece).chars().count();
        at = end;
    }
    if checked != printed[..at] {
        checked.extend(&printed[at..]);
        file.set_len(0)?;
        std::io::Seek::rewind(&mut file)?;
        std::io::Write::write_all(&mut file, &checked)?;
    }
    Ok(())
}

/// Where a piece of about 32 KB that begins at `at` ends: after a line, or else between two characters.
fn piece_end(text: &[u8], at: usize) -> usize {
    let far = (at + 32_768).min(text.len());
    if far == text.len() {
        return far;
    }
    let line = text[at..far].iter().rposition(|&b| b == b'\n').map(|n| at + n + 1);
    line.unwrap_or_else(|| (at + 1..=far).rev().find(|&i| text[i] & 0xC0 != 0x80).unwrap_or(far))
}

/// The file from which Claude Code reads what a Bash command of `session` printed, when it is the standard output here. A
/// command can send its output to a file of the user, which nobody but the command may change.
#[cfg(unix)]
fn claude_output(session: &str) -> Option<(PathBuf, std::fs::File)> {
    let file = std::fs::File::from(std::os::fd::AsFd::as_fd(&std::io::stdout()).try_clone_to_owned().ok()?);
    let path = path_of(&file)?;
    let of_claude = path.extension()? == "output" && path.parent()?.ends_with(Path::new(session).join("tasks"));
    (!session.is_empty() && of_claude && file.metadata().ok()?.is_file()).then_some((path, file))
}

#[cfg(not(unix))]
fn claude_output(_: &str) -> Option<(PathBuf, std::fs::File)> {
    None
}

#[cfg(target_os = "macos")]
fn path_of(file: &std::fs::File) -> Option<PathBuf> {
    let mut path = [0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes a path of at most PATH_MAX bytes, with a zero at its end, for a descriptor that is open.
    let done = unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(file), libc::F_GETPATH, path.as_mut_ptr()) };
    let path = std::ffi::CStr::from_bytes_until_nul(&path).ok()?;
    let path: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(path.to_bytes());
    (done == 0).then(|| path.into())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn path_of(file: &std::fs::File) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(file))).ok()
}

async fn run(agent: &str, args: &[String]) -> Result<i32> {
    let (port, upstream, rest) = take_options(args);
    let base = format!("http://127.0.0.1:{port}");
    let key_env = std::env::var("HOLDBACK_KEY_ENV").unwrap_or_else(|_| "OPENAI_API_KEY".into());
    if agent == "codex" && std::env::var_os(&key_env).is_none_or(|v| v.is_empty()) {
        // Codex takes a custom provider's key only from this variable, never from a ChatGPT sign-in.
        bail!("{}", setup::codex_needs_key(&key_env));
    }
    let mut started = None;
    if running(port).await.is_none() {
        eprintln!("holdback: starting the proxy (log: {})", server_log().display());
        started = start_proxy(port, false).await?;
    }
    let (cmd, env): (Vec<String>, Vec<(String, String)>) = match agent {
        "claude" => {
            let up = upstream.unwrap_or_else(|| "anthropic".into());
            (std::iter::once("claude".to_string()).chain(rest).collect(), vec![("ANTHROPIC_BASE_URL".into(), format!("{base}/{up}"))])
        }
        "codex" => {
            let up = upstream.unwrap_or_else(|| "openai".into());
            let provider = format!("model_providers.holdback={{name=\"holdback\",base_url=\"{base}/{up}/v1\",env_key=\"{key_env}\",wire_api=\"responses\"}}");
            let bin = setup::find_codex_bin()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "codex".into());
            let mut cmd = vec![bin, "-c".into(), "model_provider=holdback".into(), "-c".into(), provider];
            cmd.extend(rest);
            (cmd, vec![])
        }
        "opencode" => {
            let mut cfg = std::env::var("OPENCODE_CONFIG_CONTENT")
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            let providers = cfg
                .as_object_mut()
                .unwrap()
                .entry("providers")
                .or_insert_with(|| json!({}));
            if let Some(map) = providers.as_object_mut() {
                for (prov, suffix) in [("anthropic", "/anthropic/v1"), ("openai", "/openai/v1"), ("deepseek", "/deepseek/v1")] {
                    let entry = map.entry(prov).or_insert_with(|| json!({}));
                    if let Some(obj) = entry.as_object_mut() {
                        let settings = obj.entry("settings").or_insert_with(|| json!({}));
                        if let Some(sobj) = settings.as_object_mut() {
                            sobj.insert("baseURL".into(), json!(format!("{base}{suffix}")));
                        }
                    }
                }
            }
            let has_server_flag = rest.iter().any(|a| a == "--standalone" || a == "--server" || a.starts_with("--server="));
            let mut cmd = vec!["opencode".to_string()];
            if !has_server_flag {
                cmd.push("--standalone".into());
            }
            cmd.extend(rest);
            (cmd, vec![("OPENCODE_CONFIG_CONTENT".into(), cfg.to_string())])
        }
        "dsh" => {
            let up = upstream.unwrap_or_else(|| "deepseek-anthropic".into());
            (std::iter::once("dsh".to_string()).chain(rest).collect(), vec![("DEEPSEEK_BASE_URL".into(), format!("{base}/{up}"))])
        }
        other => bail!("unknown agent '{other}' (expected: claude, codex, opencode, or dsh)"),
    };
    eprintln!("holdback: {agent} -> {base} (status: {base}/_holdback)");
    let status = Command::new(&cmd[0]).args(&cmd[1..]).envs(env).status().with_context(|| format!("`{}` is not on PATH", cmd[0]))?;
    if let Some(mut child) = started {
        let _ = child.kill();
    }
    Ok(status.code().unwrap_or(1))
}

/// spans <json>: {"texts": [...]} -> for each text, the detector's spans and the refined spans, as
/// [start, end, label] in character offsets. The benchmark scripts in bench/ read this output.
/// With "sequence": true the texts go through one placeholder map in order, as the requests of one session
/// do, and the output is what gets replaced under each setting of the known-values pass: "all" and "twice".
async fn spans(path: &str) -> Result<()> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    if v["sequence"] == true {
        let mut out = vec![json!({}); v["texts"].as_array().context("texts")?.len()];
        for (key, spread) in [("all", vault::Spread::All), ("twice", vault::Spread::Twice)] {
            let mut vault = vault::Vault::new(models::load().await?);
            vault.spread = spread;
            for (t, row) in v["texts"].as_array().unwrap().iter().zip(out.iter_mut()) {
                let text = t.as_str().context("text")?;
                let chars = |b: usize| text[..b].chars().count();
                row[key] = vault.replacements(text)?.iter().map(|(s, e, ph)| json!([chars(*s), chars(*e), vault::placeholder_label(ph)])).collect();
            }
        }
        println!("{}", serde_json::to_string(&out)?);
        return Ok(());
    }
    let texts: Vec<&str> = v["texts"].as_array().context("texts")?.iter().map(|t| t.as_str().context("text")).collect::<Result<_>>()?;
    let mut out = vec![];
    for (text, detected) in texts.iter().zip(models::load().await?.detect_all(&texts)?) {
        let chars = |b: usize| text[..b].chars().count();
        let as_json = |spans: &[detect::Span]| spans.iter().map(|s| json!([chars(s.start), chars(s.end), s.label])).collect::<Vec<_>>();
        out.push(json!({"detected": as_json(&detected), "refined": as_json(&precision::refine(text, &detected))}));
    }
    println!("{}", serde_json::to_string(&out)?);
    Ok(())
}

fn parse_init_options(args: &[String], preset_harness: Option<&str>) -> Result<setup::InitOptions> {
    let (port, _, rest) = take_options(args);
    let mut harnesses = vec![];
    if let Some(h) = preset_harness {
        harnesses.push(h.to_string());
    }
    let (mut proxy, mut install_service, mut dry_run, mut as_json, mut undo) = (false, true, false, false, false);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--proxy" => proxy = true,
            "--no-service" => install_service = false,
            "--dry-run" => dry_run = true,
            "--json" => as_json = true,
            "--undo" => undo = true,
            "--harness" => {
                let raw = it.next().context("--harness needs a name (claude, codex, opencode, dsh, antigravity, generic)")?;
                harnesses.extend(raw.split(',').filter(|s| !s.is_empty()).map(String::from));
            }
            _ if a.starts_with("--harness=") => {
                harnesses.extend(a[10..].split(',').filter(|s| !s.is_empty()).map(String::from));
            }
            other => bail!("unknown init option {other:?} (use --harness NAME, --proxy, --port N, --no-service, --dry-run, --json, --undo)"),
        }
    }
    Ok(setup::InitOptions {
        harnesses,
        port,
        proxy,
        install_service,
        dry_run,
        as_json,
        undo,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    // What a bug stops at can hold the text at hand, and that must not reach a log.
    std::panic::set_hook(Box::new(|bug| {
        let at = bug.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        eprintln!("holdback {} has a bug at {at}. Please report it at https://github.com/Daveyuwang/holdback/issues", setup::VERSION);
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    // After `run` and the name of an agent, the question is for that agent.
    if args.get(1).is_some_and(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    match args.first().map(String::as_str) {
        Some("serve") => serve(take_options(&args[1..]).0, args[1..].iter().any(|a| a == "--startup-log")).await,
        Some("run") if args.len() >= 2 => std::process::exit(run(&args[1], &args[2..]).await?),
        Some("status") => status_cmd(take_options(&args[1..]).0).await,
        Some("review") => {
            let (port, _, rest) = take_options(&args[1..]);
            review(port, rest.iter().any(|a| a == "--masked")).await
        }
        Some("hook") if args.get(1).is_some_and(|a| a == "failed") => hook_failed(take_options(&args[2..]).0).await,
        Some("hook") => hook(take_options(&args[1..]).0).await,
        Some("doctor") => {
            let (port, _, rest) = take_options(&args[1..]);
            setup::doctor(port, rest.iter().any(|a| a == "--json")).await
        }
        Some("init") => setup::init(parse_init_options(&args[1..], None)?).await,
        Some("service") => service::cmd(&args[1..]).await,
        Some("setup") => match args.get(1).map(String::as_str) {
            Some(harness) if !harness.starts_with('-') => setup::init(parse_init_options(&args[2..], Some(harness))?).await,
            _ => setup::init(parse_init_options(&args[1..], None)?).await,
        },
        Some("--version" | "-V") => {
            println!("holdback {}", setup::VERSION);
            Ok(())
        }
        Some(list @ ("keep" | "replace")) => correct(list, &args[1..]),
        Some("prune") => prune_cmd(&args[1..]).await,
        Some("reset") => reset_cmd(&args[1..]).await,
        Some("next") => oversight::next_cmd(&args[1..]),
        Some("board") => oversight::board_cmd(&args[1..]).await,
        Some("demo") => oversight::watch::demo_cmd(&args[1..]).await,
        Some("audit") => oversight::audit_cmd(&args[1..]),
        Some("watch") => oversight::watch::watch_cmd(&args[1..]).await,
        Some("lock") => oversight::lock_cmd(&args[1..]),
        Some("steer") => oversight::steer_cmd(&args[1..]),
        Some("spans") if args.len() == 2 => spans(&args[1]).await,
        // Typed in a terminal, the bare command opens the page.
        None if std::io::IsTerminal::is_terminal(&std::io::stdout()) => oversight::watch::watch_cmd(&[]).await,
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Set in the child process that `run_child` starts.
    const CHILD: &str = "HOLDBACK_TEST_CHILD";

    /// Variables that would point a child at the user's own clients, models, keys or holdback settings.
    const USER_VARS: &[&str] = &[
        "HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy",
        "HOLDBACK_PORT", "HOLDBACK_DETECTOR", "HOLDBACK_STUDENT_DIR", "HOLDBACK_MODEL_DIR", "HOLDBACK_UPSTREAMS", "HOLDBACK_KEY_ENV",
        "HOLDBACK_HOOKS", "HOLDBACK_DUMP", "HOLDBACK_MARKETPLACE", "OPENAI_API_KEY", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "DSH_HOME",
        "XDG_CONFIG_HOME", "CARGO_HOME", "HF_ENDPOINT",
    ];

    /// Runs the ignored test `name` of this binary in a child process: with HOME, HOLDBACK_STATE_DIR and
    /// HOLDBACK_CONFIG_DIR in a scratch folder, so that it reads no file of the user's holdback, and with none of
    /// `USER_VARS` but those in `vars`. Asserts that it ran and passed.
    fn run_child(name: &str, vars: &[(&str, &str)]) {
        let home = std::env::temp_dir().join(format!("hb-main-test-{}-{}", std::process::id(), name.rsplit(':').next().unwrap()));
        run_child_in(name, &home, vars);
    }

    /// `run_child` with HOME at `home`, which the caller may have filled, and which is removed afterwards.
    pub(crate) fn run_child_in(name: &str, home: &Path, vars: &[(&str, &str)]) {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([name, "--exact", "--ignored", "--test-threads=1"]);
        for var in USER_VARS {
            cmd.env_remove(var);
        }
        cmd.env("HOME", home).env("HOLDBACK_STATE_DIR", home.join("state")).env("HOLDBACK_CONFIG_DIR", home.join("config")).env(CHILD, "1");
        let out = cmd.envs(vars.iter().copied()).output().unwrap();
        let _ = std::fs::remove_dir_all(home);
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{name} with {vars:?}:\n{text}");
    }

    pub(crate) fn in_child() {
        assert!(std::env::var_os(CHILD).is_some(), "run through its parent test, which isolates it");
    }

    /// A stand-in `holdback serve` on a free port. Its hook answers carry the mark of this version when `marked`;
    /// those of a holdback serve from before 0.7.0 do not.
    async fn stand_in(marked: bool) -> u16 {
        use axum::response::IntoResponse;
        let hook = move || async move {
            let mut resp = r#"{"answer":1}"#.into_response();
            if marked {
                resp.headers_mut().insert(server::HOOK_HEADER, axum::http::HeaderValue::from_static(setup::VERSION));
            }
            resp
        };
        let app = axum::Router::new()
            .route("/_holdback/status", axum::routing::get(|| async { axum::Json(json!({"version": setup::VERSION, "detector": "distilled"})) }))
            .route("/_holdback/review", axum::routing::get(|| async { axum::Json(json!([])) }))
            .route("/_holdback/hook", axum::routing::post(hook));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        port
    }

    /// Puts a copy of the program `from` at `path`, a new file as an installer makes one. Another process writes it: a
    /// child that some other test starts just then inherits what this one has open, and Linux does not start a file that
    /// anybody can still write to.
    #[cfg(unix)]
    pub(crate) fn place(from: &Path, path: &Path) {
        let _ = std::fs::remove_file(path);
        assert!(Command::new("cp").arg(from).arg(path).status().unwrap().success(), "{}", path.display());
    }

    /// Puts a shell script at `path` as a program.
    #[cfg(unix)]
    pub(crate) fn script(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        let source = path.with_extension("sh");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&source, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();
        place(&source, path);
        std::fs::remove_file(source).unwrap();
    }

    /// The port of a stand-in proxy that says it is of `version`.
    pub(crate) async fn proxy_of(version: &'static str) -> u16 {
        let app = axum::Router::new().route("/_holdback/status", axum::routing::get(move || async move { axum::Json(json!({"version": version, "detector": "distilled"})) }));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        port
    }

    fn pre_tool_use() -> Value {
        json!({"hook_event_name": "PreToolUse", "session_id": "sess-1", "tool_name": "Bash", "tool_input": {"command": "make"}})
    }

    fn post_tool_use() -> Value {
        json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "Bash", "tool_input": {"command": "make"},
            "tool_response": {"stdout": "Build finished.", "stderr": "", "interrupted": false}})
    }

    /// The answer of `holdback hook` to `event` from the server on `port`.
    async fn answer(port: u16, event: &Value, deadline: Duration) -> Value {
        serde_json::from_str(&hook_answer(port, &event.to_string(), event, deadline).await).unwrap()
    }

    /// M3-2: with HTTP_PROXY, http_proxy or ALL_PROXY set, the status, `holdback review` and `holdback hook` still
    /// reach the local holdback serve directly, and the proxy that the variable names gets no connection.
    #[test]
    fn local_requests_ignore_proxy_variables() {
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let url = format!("http://{}", proxy.local_addr().unwrap());
        for var in ["HTTP_PROXY", "http_proxy", "ALL_PROXY"] {
            run_child("tests::child_local_requests_reach_the_server", &[(var, &url)]);
            let connection = proxy.accept();
            assert!(connection.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock), "{var}: the proxy got {connection:?}");
        }
    }

    #[tokio::test]
    #[ignore = "run by local_requests_ignore_proxy_variables"]
    async fn child_local_requests_reach_the_server() {
        in_child();
        let port = stand_in(true).await;
        assert_eq!(ask(port, "status").await.unwrap()["version"], setup::VERSION);
        assert_eq!(call(port, "review", None).await.unwrap(), Some(json!([])));
        assert!(matches!(ask_hook(port, &pre_tool_use().to_string()).await, Ok(body) if body == r#"{"answer":1}"#));

        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/claude-code/hooks/session_start.sh");
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg(plugin).env("HOLDBACK_PORT", port.to_string()).env("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{port}/anthropic"));
        let out = tokio::time::timeout(Duration::from_secs(5), cmd.kill_on_drop(true).output()).await.unwrap().unwrap();
        let message: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success() && message["systemMessage"].as_str().unwrap().starts_with("holdback: on."));
    }

    /// A proxy that would stay at its version after an upgrade is named when a session starts, in both modes.
    #[test]
    fn a_session_says_when_the_proxy_is_an_old_one() {
        run_child("tests::child_an_old_proxy", &[]);
    }

    #[tokio::test]
    #[ignore = "run by a_session_says_when_the_proxy_is_an_old_one"]
    async fn child_an_old_proxy() {
        in_child();
        let bin = setup::home_dir().join("bin");
        script(&bin.join("holdback"), &format!("echo holdback {}", setup::VERSION));
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        for (version, named) in [("1.1.4", true), (setup::VERSION, false)] {
            let port = proxy_of(version).await;
            let said = |answer: &str| serde_json::from_str::<Value>(answer).unwrap()["systemMessage"].as_str().unwrap().to_string();
            let old = format!("The proxy still runs holdback {version}: `holdback doctor` says how to restart it.");

            let hook = said(&with_note(json!({"systemMessage": "holdback: on."}).to_string(), running(port).await));
            assert_eq!(hook, if named { format!("holdback: on. {old}") } else { "holdback: on.".into() });

            let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/claude-code/hooks/session_start.sh");
            let mut cmd = tokio::process::Command::new("sh");
            cmd.arg(plugin).env("PATH", &path).env("HOLDBACK_PORT", port.to_string()).env("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{port}/anthropic"));
            let out = cmd.output().await.unwrap();
            let script = said(&String::from_utf8_lossy(&out.stdout));
            assert!(script.starts_with("holdback: on.") && script.contains(&old) == named, "{script}");
        }
    }

    /// M3-7: `holdback hook` gives up on each event at least 5 s before the timeout that the plugin's hooks.json
    /// gives the hook, so its own answer decides the event.
    #[test]
    fn hook_deadlines_end_before_the_plugin_timeouts() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/claude-code/hooks/hooks.json");
        let config: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let events = config["hooks"].as_object().unwrap();
        assert!(events.contains_key("PreToolUse") && events.contains_key("PostToolUse"));
        // next.sh brings messages from the workbench and answers for nothing.
        let answers = |hook: &&Value| !hook["command"].as_str().unwrap().contains("/next.sh");
        for (event, groups) in events {
            for hook in groups.as_array().unwrap().iter().flat_map(|g| g["hooks"].as_array().unwrap()).filter(answers) {
                let timeout = Duration::from_secs(hook["timeout"].as_u64().unwrap());
                assert!(hook_deadline(event) + Duration::from_secs(5) <= timeout, "{event}: {:?} against {timeout:?}", hook_deadline(event));
            }
        }
    }

    /// M3-7: a holdback serve that takes connections and does not answer gets a denied PreToolUse call and withheld
    /// PostToolUse output once the deadline passes, with a reason that says it may still be starting.
    #[test]
    fn a_server_that_does_not_answer_gets_a_fail_closed_answer() {
        run_child("tests::child_a_server_that_does_not_answer", &[]);
    }

    #[tokio::test]
    #[ignore = "run by a_server_that_does_not_answer_gets_a_fail_closed_answer"]
    async fn child_a_server_that_does_not_answer() {
        in_child();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || listener.incoming().collect::<Vec<_>>());
        let t0 = Instant::now();
        let pre = answer(port, &pre_tool_use(), Duration::from_secs(2)).await;
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
        assert_eq!(pre["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(pre["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("has not answered yet"), "{pre}");
        let post = answer(port, &post_tool_use(), Duration::from_secs(2)).await;
        let output = &post["hookSpecificOutput"]["updatedToolOutput"];
        assert!(output["stdout"].as_str().unwrap().starts_with("[withheld: ") && output["stdout"].as_str().unwrap().contains("has not answered yet"), "{post}");
    }

    /// M3-8: a holdback serve that answers hook events without the mark of 0.7.0 and later gets a denied
    /// PreToolUse call and withheld PostToolUse output, with a reason that says to restart it. A marked answer is
    /// passed on as it came.
    #[test]
    fn an_older_server_gets_a_fail_closed_answer() {
        run_child("tests::child_an_older_server", &[]);
    }

    #[tokio::test]
    #[ignore = "run by an_older_server_gets_a_fail_closed_answer"]
    async fn child_an_older_server() {
        in_child();
        let (older, current) = (stand_in(false).await, stand_in(true).await);
        let pre = answer(older, &pre_tool_use(), Duration::from_secs(10)).await;
        assert_eq!(pre["hookSpecificOutput"]["permissionDecision"], "deny");
        let reason = pre["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.contains("older than this hook") && reason.contains("Restart holdback serve"), "{reason}");
        let post = answer(older, &post_tool_use(), Duration::from_secs(10)).await;
        assert!(post["hookSpecificOutput"]["updatedToolOutput"]["stdout"].as_str().unwrap().starts_with("[withheld: "), "{post}");
        let event = pre_tool_use();
        assert_eq!(hook_answer(current, &event.to_string(), &event, Duration::from_secs(10)).await, r#"{"answer":1}"#);
    }

    /// A holdback serve that refuses this hook's secret, or fails on the event, gets a denied PreToolUse call and
    /// withheld PostToolUse output.
    #[test]
    fn a_refused_or_failed_hook_answer_fails_closed() {
        run_child("tests::child_a_refused_or_failed_hook_answer", &[]);
    }

    #[tokio::test]
    #[ignore = "run by a_refused_or_failed_hook_answer_fails_closed"]
    async fn child_a_refused_or_failed_hook_answer() {
        in_child();
        for (code, reason) in [(401, "refused this hook's secret"), (500, "failed to check it")] {
            let status = axum::http::StatusCode::from_u16(code).unwrap();
            let app = axum::Router::new()
                .route("/_holdback/status", axum::routing::get(|| async { axum::Json(json!({"version": setup::VERSION, "detector": "distilled"})) }))
                .route("/_holdback/hook", axum::routing::post(move || async move { (status, "no answer") }));
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let pre = answer(port, &pre_tool_use(), Duration::from_secs(10)).await;
            assert_eq!(pre["hookSpecificOutput"]["permissionDecision"], "deny", "{code}");
            assert!(pre["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains(reason), "{code}: {pre}");
            let post = answer(port, &post_tool_use(), Duration::from_secs(10)).await;
            assert!(post["hookSpecificOutput"]["updatedToolOutput"]["stdout"].as_str().unwrap().starts_with("[withheld: "), "{code}: {post}");
        }
    }

    /// A long output is checked in pieces, which end after a line or else between two characters and leave nothing out.
    #[test]
    fn pieces_of_an_output_cut_no_character() {
        for text in ["one line\n".repeat(9_000), "把".repeat(30_000), format!("{}\n{}", "a".repeat(40_000), "é".repeat(20_000)), String::new()] {
            let (bytes, mut at) = (text.as_bytes(), 0);
            while at < bytes.len() {
                let end = piece_end(bytes, at);
                assert!(end > at && end - at <= 32_768 && std::str::from_utf8(&bytes[at..end]).is_ok(), "{at} to {end}");
                at = end;
            }
            assert_eq!(at, bytes.len());
        }
    }

    /// M3-13: only a JSON object with a `hook_event_name` is a hook event; `holdback hook` answers nothing else.
    #[test]
    fn hook_event_takes_only_hook_events() {
        for raw in ["", "not json", r#"{"hook_event_name": "PreToolUse""#, "[]", r#"{"session_id": "sess-1"}"#, r#"{"hook_event_name": 7}"#] {
            assert!(hook_event(raw).is_none(), "{raw}");
        }
        assert_eq!(hook_event(&pre_tool_use().to_string()), Some(pre_tool_use()));
    }

    /// `holdback status` reports traffic as its own fact, says when none arrived, and flags a proxy of another
    /// version.
    #[test]
    fn status_reports_traffic_and_a_stale_proxy() {
        let st = |version: &str, traffic: Value| json!({"version": version, "detector": "distilled", "distinct_values": 0, "replaced_by_type": {}, "traffic": traffic});
        let (facts, hints) = status_lines(&st(setup::VERSION, json!({"redacted_requests": 3, "hook_events": 2})), 18787);
        assert_eq!(facts[0], format!("holdback {} on port 18787 with the distilled detector", setup::VERSION));
        assert_eq!(facts.last().unwrap(), "traffic: 3 requests redacted and sent, 2 hook events answered since the proxy started");
        assert!(hints.is_empty(), "{hints:?}");
        let mut some = st(setup::VERSION, Value::Null);
        some["kinds_let_through"] = json!(["private_person"]);
        assert_eq!(status_lines(&some, 18787).0[2], "let through as you set it: private_person");
        let (facts, hints) = status_lines(&st(setup::VERSION, json!({"redacted_requests": 0, "hook_events": 0})), 18787);
        assert_eq!(facts.last().unwrap(), "traffic: no request or hook event since the proxy started");
        assert!(hints[0].contains("protects only the clients that send their requests to it") && hints[0].contains("holdback doctor"), "{hints:?}");
        let (facts, hints) = status_lines(&st("0.6.2", Value::Null), 18787);
        assert_eq!(facts.last().unwrap(), "traffic: not reported by holdback 0.6.2");
        assert!(hints[0].contains("the proxy on port 18787 is 0.6.2: restart the proxy"), "{hints:?}");
    }
}
