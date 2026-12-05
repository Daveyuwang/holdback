//! holdback: keep personal data and secrets out of requests to cloud models.
mod detect;
mod hooks;
mod models;
mod native;
mod oversight;
mod precision;
mod protocols;
mod server;
mod service;
mod setup;
mod student;
mod vault;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const USAGE: &str = "holdback: local privacy proxy and oversight workbench for coding agents

usage:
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
                                                 drop retired or old entries from the saved placeholder map
  holdback reset [--port N] --force              clear all saved placeholders (breaks restore in older resumed sessions)
  holdback audit [--session PATH] [--repo DIR] [--coverage PATH] [--json] [--all-turns]
                                                 audit an agent session: semantic units, claim-to-evidence ledger, coverage, locks
  holdback watch [--port N] [--session PATH] [--repo DIR] [--coverage PATH] [--no-open]
                                                 open the session review workbench in a browser (default :8788)
  holdback lock [FILE...] [--id NAME] [--note TEXT] [--list] [--unlock ID] [--clear]
                                                 lock verified files/units and detect post-lock agent regressions
  holdback steer [--session PATH] [--repo DIR] [--coverage PATH] [--reject TEXT]...
                                                 export structured lock and verification steering constraints
  holdback hook                                  answer one Claude Code hook event from standard input (hook mode)
  holdback --version

upstreams: anthropic, openai, deepseek, deepseek-anthropic, plus HOLDBACK_UPSTREAMS=\"name=https://host/base,...\"
detector: holdback's distilled model (about 115 MB), downloaded on first start to ~/.cache/holdback;
  HOLDBACK_DETECTOR=privacy-filter runs OpenAI's Privacy Filter instead (about 0.9 GB); HF_ENDPOINT picks a mirror
hook mode: saves its placeholder map to ~/.local/state/holdback; override with HOLDBACK_STATE_DIR";

/// Where hook mode saves the placeholder map.
fn store_file() -> PathBuf {
    let dir = std::env::var("HOLDBACK_STATE_DIR").map(PathBuf::from).unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        Path::new(&home).join(".local").join("state").join("holdback")
    });
    dir.join("values.json")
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
    let mut file: Value = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    for key in ["keep", "replace"] {
        let mut items: Vec<String> = file[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).filter(|v| !values.contains(v)).collect();
        if key == list {
            items.extend(values.iter().cloned());
        }
        file[key] = json!(items);
    }
    if !values.is_empty() {
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, serde_json::to_string_pretty(&file)?)?;
    }
    println!("never replaced: {}\nalways replaced: {}\n(edit {} to remove an entry)", file["keep"], file["replace"], path.display());
    Ok(())
}

async fn serve(port: u16) -> Result<()> {
    let t0 = Instant::now();
    let store = store_file();
    let vault = vault::Vault::open(models::load().await?, lists_file(), &store)?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.with_context(|| format!("port {port} is in use"))?;
    eprintln!("Ready on http://127.0.0.1:{port} in {:.1}s (status page: http://127.0.0.1:{port}/_holdback)", t0.elapsed().as_secs_f32());
    axum::serve(listener, server::app(vault, store)).await?;
    Ok(())
}

/// A page of the running proxy's own interface, or None when no proxy answers.
async fn ask(port: u16, page: &str) -> Option<Value> {
    let r = reqwest::Client::new().get(format!("http://127.0.0.1:{port}/_holdback/{page}")).timeout(Duration::from_secs(1)).send().await.ok()?;
    serde_json::from_slice(&r.bytes().await.ok()?).ok()
}

async fn ask_post(port: u16, page: &str, body: Value) -> Option<Value> {
    let r = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/_holdback/{page}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    r.status().is_success().then_some(serde_json::from_slice(&r.bytes().await.ok()?).ok()?)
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
    let (removed, remaining) = match ask_post(port, "prune", json!({"older_than_days": older_than, "retired": retired, "dry_run": dry_run})).await {
        Some(res) => (res["removed"].as_u64().unwrap_or(0) as usize, res["remaining"].as_u64().unwrap_or(0) as usize),
        None => vault::prune_file(&store_file(), &lists_file(), older_than, retired, dry_run)?,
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
    let removed = match ask_post(port, "reset", json!({})).await {
        Some(res) => res["removed"].as_u64().unwrap_or(0) as usize,
        None => vault::reset_file(&store_file())?,
    };
    println!("cleared {removed} saved values");
    Ok(())
}

async fn running(port: u16) -> Option<Value> {
    ask(port, "status").await
}

/// Prints every replaced value so wrong replacements can be found. The values are real unless `masked`, which
/// shows their shape (see vault::shape).
async fn review(port: u16, masked: bool) -> Result<()> {
    let Some(rows) = ask(port, "review").await else { bail!("no proxy on port {port}; start one with `holdback serve`") };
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

/// Pull our own options (--port, --upstream) out of the arguments; the rest belongs to the agent.
fn take_options(args: &[String]) -> (u16, Option<String>, Vec<String>) {
    let mut port: u16 = std::env::var("HOLDBACK_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8787);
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

/// Starts `holdback serve` and waits until it answers. `detached` puts it in its own process group, so it
/// outlives the hook or session that started it.
async fn start_proxy(port: u16, detached: bool) -> Result<std::process::Child> {
    let log = std::env::temp_dir().join("holdback.log");
    let file = std::fs::File::create(&log)?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["serve", "--port", &port.to_string()]).stdin(Stdio::null()).stdout(file.try_clone()?).stderr(file);
    #[cfg(unix)]
    if detached {
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    }
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(1800);
    while running(port).await.is_none() {
        if let Some(status) = child.try_wait().ok().flatten() {
            bail!("the proxy exited ({status}); see {}", log.display());
        }
        if Instant::now() > deadline {
            bail!("the proxy did not start; see {}", log.display());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(child)
}

/// hook: one Claude Code hook event on standard input, the hook's answer on standard output. Starts the local
/// process when it is not running. If it cannot be reached, tool output is withheld (see hooks::unavailable).
async fn hook(port: u16) -> Result<()> {
    let event = std::io::read_to_string(std::io::stdin())?;
    let ask = || async {
        let r = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/_holdback/hook"))
            .header("content-type", "application/json")
            .body(event.clone())
            .send()
            .await
            .ok()?;
        r.status().is_success().then_some(r.text().await.ok()?)
    };
    let mut answer = ask().await;
    if answer.is_none() && running(port).await.is_none() && start_proxy(port, true).await.is_ok() {
        answer = ask().await;
    }
    println!("{}", answer.unwrap_or_else(|| hooks::unavailable(&serde_json::from_str(&event).unwrap_or(Value::Null)).to_string()));
    Ok(())
}

async fn run(agent: &str, args: &[String]) -> Result<i32> {
    let (port, upstream, rest) = take_options(args);
    let base = format!("http://127.0.0.1:{port}");
    let mut started = None;
    if running(port).await.is_none() {
        eprintln!("holdback: starting the proxy (log: {})", std::env::temp_dir().join("holdback.log").display());
        started = Some(start_proxy(port, false).await?);
    }
    let (cmd, env): (Vec<String>, Vec<(String, String)>) = match agent {
        "claude" => {
            let up = upstream.unwrap_or_else(|| "anthropic".into());
            (std::iter::once("claude".to_string()).chain(rest).collect(), vec![("ANTHROPIC_BASE_URL".into(), format!("{base}/{up}"))])
        }
        "codex" => {
            let up = upstream.unwrap_or_else(|| "openai".into());
            let key_env = std::env::var("HOLDBACK_KEY_ENV").unwrap_or_else(|_| "OPENAI_API_KEY".into());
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
    let mut detector = models::load().await?;
    let mut out = vec![];
    for t in v["texts"].as_array().context("texts")? {
        let text = t.as_str().context("text")?;
        let chars = |b: usize| text[..b].chars().count();
        let as_json = |spans: &[detect::Span]| spans.iter().map(|s| json!([chars(s.start), chars(s.end), s.label])).collect::<Vec<_>>();
        let detected = detector.detect(text)?;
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("serve") => serve(take_options(&args[1..]).0).await,
        Some("run") if args.len() >= 2 => std::process::exit(run(&args[1], &args[2..]).await?),
        Some("status") => {
            let port = take_options(&args[1..]).0;
            let Some(st) = running(port).await else { bail!("no proxy on port {port}; start one with `holdback serve`") };
            println!("{} private values kept locally; replaced: {}", st["distinct_values"], st["replaced_by_type"]);
            println!("details: http://127.0.0.1:{port}/_holdback");
            Ok(())
        }
        Some("review") => {
            let (port, _, rest) = take_options(&args[1..]);
            review(port, rest.iter().any(|a| a == "--masked")).await
        }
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
        Some("audit") => oversight::audit_cmd(&args[1..]),
        Some("watch") => oversight::watch::watch_cmd(&args[1..]).await,
        Some("lock") => oversight::lock_cmd(&args[1..]),
        Some("steer") => oversight::steer_cmd(&args[1..]),
        Some("spans") if args.len() == 2 => spans(&args[1]).await,
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}
