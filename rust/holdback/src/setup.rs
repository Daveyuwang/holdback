//! Multi-harness setup (`holdback init`, `holdback setup`) and diagnostics (`holdback doctor`).
//!
//! Each harness adapter preserves existing user configuration safely: it resolves symlinks, saves a
//! timestamped backup before editing, writes atomically with original file permissions (or 0600 for
//! Codex), never writes API keys, and refuses to overwrite a non-holdback custom gateway URL.
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The oldest Claude Code plugin whose hooks this binary answers.
const MIN_PLUGIN: &str = "0.3.0";
/// The oldest plugin that carries messages from the workbench to a session.
const MESSAGE_PLUGIN: &str = "1.1.0";
/// In hook mode an older plugin does not show holdback whole requests, and one from before 1.1.11 refuses most built-in tools.
const HOOK_PLUGIN: &str = "1.2.0";
/// The first Claude Code that shows the plugin the requests that it sends, whatever its settings. `SHOWS_REQUESTS` in
/// `bench/check_hook_tools.py` says the same.
pub const SHOWS_REQUESTS: &str = "2.1.328";
const UPDATE_PLUGIN: &str = "claude plugin marketplace update holdback && claude plugin update holdback@holdback";
/// Where Claude Code finds the plugin. HOLDBACK_MARKETPLACE overrides it, for a local checkout.
const MARKETPLACE: &str = "Daveyuwang/holdback";

pub const HARNESSES: &[&str] = &["claude", "codex", "opencode", "dsh", "antigravity", "generic"];

const CODEX_APP_BINS: &[&str] = &[
    "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex",
    "/Applications/Codex.app/Contents/Resources/codex",
];

/// The variable Codex reads the upstream key from when `init` makes holdback its model provider.
pub const CODEX_KEY_ENV: &str = "OPENAI_API_KEY";

const CLAUDE_EXTRA_BINS: &[&str] = &["/opt/homebrew/bin/claude"];

pub(crate) fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

pub(crate) fn which(name: &str, extras: &[&str]) -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let cand = dir.join(name);
            if is_executable(&cand) {
                return Some(cand);
            }
        }
    }
    for &extra in extras {
        let cand = PathBuf::from(extra);
        if is_executable(&cand) {
            return Some(cand);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn find_codex_bin() -> Option<PathBuf> {
    which("codex", CODEX_APP_BINS)
}

/// Write `content` to `path` atomically, creating a timestamped backup if the target exists and
/// differs. Follows symlinks so dotfile links stay intact, and keeps existing permissions (or uses
/// `default_mode` for new files). Returns `Ok(true)` if the file changed.
pub(crate) fn safe_write(path: &Path, content: &str, default_mode: u32) -> Result<bool> {
    if path.exists() && std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(false);
    }
    let target = resolve_symlink_target(path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existed = target.exists();
    if existed {
        backup(path, &target)?;
    }
    let tmp_name = format!(
        ".{}.holdback-tmp-{}",
        target.file_name().and_then(|n| n.to_str()).unwrap_or("config"),
        std::process::id()
    );
    let tmp = target.with_file_name(tmp_name);
    // owner-only until it has the target's permissions, since a client file can hold a key
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(&tmp)?, content.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = if existed {
            std::fs::metadata(&target)?.permissions()
        } else {
            std::fs::Permissions::from_mode(default_mode)
        };
        std::fs::set_permissions(&tmp, perms)?;
    }
    #[cfg(not(unix))]
    let _ = default_mode;
    std::fs::rename(&tmp, &target)?;
    Ok(true)
}

/// Copies `target`, the file behind `path`, to `<path>.before-holdback-<seconds>` beside `path`, with its
/// permissions. A second write in the same second gets its own name, so the first copy, which may be the only one
/// of the user's original, stays.
fn backup(path: &Path, target: &Path) -> Result<PathBuf> {
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("config");
    for n in 0..100 {
        let suffix = if n == 0 { String::new() } else { format!("-{n}") };
        let backup = path.with_file_name(format!("{name}.before-holdback-{ts}{suffix}"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&backup) {
            Ok(_) => {
                std::fs::copy(target, &backup)?;
                return Ok(backup);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("could not find a free backup name for {}", path.display())
}

fn resolve_symlink_target(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    for _ in 0..16 {
        match std::fs::read_link(&cur) {
            Ok(link) => {
                cur = if link.is_absolute() {
                    link
                } else {
                    cur.parent().unwrap_or_else(|| Path::new(".")).join(link)
                };
            }
            Err(_) => break,
        }
    }
    cur
}

/// Environment paths for harness detection and config reading. Parameterized so tests never touch
/// the user's real home directory or mutate global process env vars.
#[derive(Debug, Clone)]
pub struct Env {
    pub cwd: PathBuf,
    pub claude_dir: PathBuf,
    pub codex_dir: PathBuf,
    pub opencode_dir: PathBuf,
    pub dsh_dir: PathBuf,
    pub claude_bin: Option<PathBuf>,
    pub codex_bin: Option<PathBuf>,
    pub opencode_bin: Option<PathBuf>,
    pub dsh_bin: Option<PathBuf>,
    pub antigravity_present: bool,
    /// Names of the environment variables that hold a value, never the values, so a check can see whether a key
    /// is set without reading it.
    pub set_vars: BTreeSet<String>,
}

impl Env {
    pub fn from_system() -> Result<Self> {
        let home = home_dir();
        let cwd = std::env::current_dir()?;
        let claude_dir = env_path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude"));
        let codex_dir = env_path("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
        let opencode_dir = env_path("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("opencode");
        let dsh_dir = env_path("DSH_HOME").unwrap_or_else(|| home.join(".dsh"));
        let local_claude = home.join(".local/bin/claude");
        let local_claude_str = local_claude.to_string_lossy().into_owned();
        let mut claude_extras: Vec<&str> = CLAUDE_EXTRA_BINS.to_vec();
        claude_extras.push(&local_claude_str);
        let claude_bin = which("claude", &claude_extras);
        let codex_bin = find_codex_bin();
        let opencode_bin = which("opencode", &[]);
        let dsh_bin = which("dsh", &[]);
        let antigravity_present = Path::new("/Applications/Antigravity.app").exists()
            || which("agy", &[]).is_some()
            || home.join(".gemini/antigravity").is_dir()
            || home.join(".gemini/config").is_dir();
        let set_vars = std::env::vars_os()
            .filter(|(_, v)| !v.is_empty())
            .filter_map(|(k, _)| k.into_string().ok())
            .collect();
        Ok(Self {
            cwd,
            claude_dir,
            codex_dir,
            opencode_dir,
            dsh_dir,
            claude_bin,
            codex_bin,
            opencode_bin,
            dsh_bin,
            antigravity_present,
            set_vars,
        })
    }

    pub fn detected(&self) -> Vec<&'static str> {
        let mut out = vec![];
        if self.claude_bin.is_some() || self.claude_dir.is_dir() {
            out.push("claude");
        }
        if self.codex_bin.is_some() || self.codex_dir.is_dir() {
            out.push("codex");
        }
        if self.opencode_bin.is_some() || self.opencode_dir.is_dir() {
            out.push("opencode");
        }
        if self.dsh_bin.is_some() || self.dsh_dir.is_dir() {
            out.push("dsh");
        }
        if self.antigravity_present {
            out.push("antigravity");
        }
        out
    }
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var(key).ok().filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn read_json(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

/// If `url` points at a local holdback proxy (`http://127.0.0.1:<port>/...` or
/// `http://localhost:<port>/...`), return `(port, rest_path)` where `rest_path` starts with `/`.
fn parse_holdback_url(url: &str) -> Option<(u16, &str)> {
    let rest = url
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| url.strip_prefix("http://localhost:"))?;
    let (port_str, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let port: u16 = port_str.parse().ok()?;
    Some((port, tail.trim_end_matches('/')))
}

fn is_holdback_suffix(url: &str, suffix: &str) -> Option<u16> {
    let (port, tail) = parse_holdback_url(url)?;
    (tail == suffix.trim_end_matches('/')).then_some(port)
}

/// The scheme and host of a URL the user set, without credentials, path or query: enough to name it in output.
fn origin(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    if scheme.is_empty() { host.to_string() } else { format!("{scheme}://{host}") }
}

/// How to put holdback in front of a gateway of the user's own, which init leaves alone.
fn opt_in(port: u16) -> String {
    format!(
        "to put holdback in front of it, start the proxy with it as an upstream (`HOLDBACK_UPSTREAMS=\"gateway=<your gateway URL>\" holdback service install --port {port}`) and point the client at http://127.0.0.1:{port}/gateway"
    )
}

/// What a Codex user without an API key can do. Review reads a finished transcript; it protects no request.
const REVIEW_ONLY: &str = "With ChatGPT sign-in, use `holdback watch` to review a session; review reads the transcript afterwards and does not protect requests.";

/// Why Codex cannot go through holdback without `key`, and what is left.
pub fn codex_needs_key(key: &str) -> String {
    format!("Codex needs an API key for proxy mode: set {key}. {REVIEW_ONLY}")
}

/// What holdback does not cover for the clients in `harnesses`, shown where the user chooses a setup.
pub fn limits(harnesses: &[&str]) -> Vec<String> {
    let mut out = vec![];
    if harnesses.contains(&"claude") {
        out.push("Claude Code hook mode, the only mode in the desktop app, checks whole requests only in Claude Code 2.1.328 or later and not with a Team or Enterprise account. Otherwise it checks what tools return. In a terminal, `holdback run claude` uses proxy mode.".to_string());
    }
    if harnesses.contains(&"codex") {
        out.push("Codex with ChatGPT sign-in supports session review only (`holdback watch`); proxy mode needs an API key.".to_string());
    }
    if harnesses.contains(&"dsh") {
        out.push("dsh goes through holdback with an API key (deepseek-official) only; a deepseek-account sign-in does not.".to_string());
    }
    out.push("Images and PDFs pass through unchanged; holdback replaces values in text only.".to_string());
    out
}

#[derive(Debug, Clone)]
pub struct HarnessPlan {
    pub harness: String,
    pub status: String,
    pub changed: Vec<String>,
    pub notes: Vec<String>,
    pub needs_proxy: bool,
}

impl HarnessPlan {
    fn new(harness: &str) -> Self {
        Self {
            harness: harness.into(),
            status: "already".into(),
            changed: vec![],
            notes: vec![],
            needs_proxy: false,
        }
    }

    fn to_json(&self, dry_run: bool) -> Value {
        let status = if dry_run {
            match self.status.as_str() {
                "added" => "would add",
                "updated" => "would update",
                "removed" => "would remove",
                other => other,
            }
        } else {
            self.status.as_str()
        };
        json!({
            "harness": self.harness,
            "status": status,
            "changed": self.changed,
            "notes": self.notes,
        })
    }

    /// Leave the rest to the user: say what to change by hand, and whether the harness still uses the proxy.
    fn manual(mut self, routed: bool, note: String) -> Self {
        self.status = "manual".into();
        self.needs_proxy = routed;
        self.notes.push(note);
        self
    }
}

/// Run `claude <args>` and return stdout on success.
fn run_claude(bin: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new(bin).args(args).env_remove("CLAUDECODE").output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn claude_plugins(bin: &Path) -> Vec<Value> {
    let listed: Value = run_claude(bin, &["plugin", "list", "--json"])
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    listed
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["id"].as_str().is_some_and(|id| id.starts_with("holdback@")))
        .cloned()
        .collect()
}

/// The version of the `claude` command, such as 2.1.355.
fn claude_version(bin: &Path) -> Option<String> {
    run_claude(bin, &["--version"])?.split_whitespace().next().filter(|v| v.starts_with(|c: char| c.is_ascii_digit())).map(str::to_string)
}

pub fn older(version: &str, than: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|n| n.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    parts(version) < parts(than)
}

fn init_claude(env: &Env, port: u16, proxy: bool, dry_run: bool) -> Result<HarnessPlan> {
    let mut p = HarnessPlan::new("claude");
    let mut changed_any = false;
    let mut added_any = false;

    if let Some(bin) = &env.claude_bin {
        let installed = claude_plugins(bin);
        if !installed.iter().any(|pl| pl["scope"] == "user") {
            p.changed.push("claude plugin install holdback@holdback".into());
            added_any = true;
            if !dry_run {
                let source = std::env::var("HOLDBACK_MARKETPLACE").unwrap_or_else(|_| MARKETPLACE.into());
                let _ = run_claude(bin, &["plugin", "marketplace", "add", &source]);
                if run_claude(bin, &["plugin", "install", "holdback@holdback"]).is_none() {
                    p.status = "failed".into();
                    p.notes.push("`claude plugin install holdback@holdback` failed; run it yourself to see why".into());
                    return Ok(p);
                }
            }
            changed_any = true;
        }
    } else {
        p.notes.push("the claude command was not found on PATH; install the plugin inside Claude Code with `/plugin marketplace add Daveyuwang/holdback` and `/plugin install holdback@holdback`".into());
    }

    let path = env.claude_dir.join("settings.json");
    let mut settings = if path.exists() {
        let raw = std::fs::read_to_string(&path)?;
        match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(m)) => Value::Object(m),
            _ => {
                p.status = "manual".into();
                p.notes.push(format!("{} is not a JSON object; fix it and run `holdback init --harness claude` again", path.display()));
                return Ok(p);
            }
        }
    } else {
        json!({})
    };

    let mut file_dirty = false;
    let env_obj = settings
        .as_object_mut()
        .unwrap()
        .entry("env")
        .or_insert_with(|| json!({}));
    if !env_obj.is_object() {
        p.status = "manual".into();
        p.notes.push(format!("env in {} is not a JSON object; add HOLDBACK_HOOKS=1 by hand", path.display()));
        return Ok(p);
    }
    let env_map = env_obj.as_object_mut().unwrap();
    if env_map.get("HOLDBACK_HOOKS").and_then(Value::as_str) != Some("1") {
        env_map.insert("HOLDBACK_HOOKS".into(), json!("1"));
        file_dirty = true;
        added_any = true;
    }

    let expected_url = format!("http://127.0.0.1:{port}/anthropic");
    if proxy {
        let cur_url = env_map.get("ANTHROPIC_BASE_URL").and_then(Value::as_str).map(String::from);
        match cur_url.as_deref() {
            None | Some("") => {
                env_map.insert("ANTHROPIC_BASE_URL".into(), json!(expected_url));
                file_dirty = true;
                added_any = true;
                p.needs_proxy = true;
            }
            Some(cur) if cur == expected_url => {
                p.needs_proxy = true;
            }
            Some(cur) if is_holdback_suffix(cur, "/anthropic").is_some() => {
                env_map.insert("ANTHROPIC_BASE_URL".into(), json!(expected_url));
                file_dirty = true;
                p.needs_proxy = true;
                p.notes.push(format!("updated ANTHROPIC_BASE_URL from {cur} to {expected_url}"));
            }
            Some(cur) if parse_holdback_url(cur).is_some_and(|(pt, _)| pt == port) => {
                p.needs_proxy = true;
                p.notes.push(format!("kept existing holdback ANTHROPIC_BASE_URL ({cur})"));
            }
            Some(cur) => {
                p.notes.push(format!("kept your ANTHROPIC_BASE_URL ({}), so terminal sessions do not go through holdback; {}", origin(cur), opt_in(port)));
            }
        }
    } else if env_map
        .get("ANTHROPIC_BASE_URL")
        .and_then(Value::as_str)
        .is_some_and(|u| parse_holdback_url(u).is_some())
    {
        p.needs_proxy = true;
    }

    if file_dirty {
        p.changed.push(path.display().to_string());
        if !dry_run {
            safe_write(&path, &(serde_json::to_string_pretty(&settings)? + "\n"), 0o644)?;
        }
        changed_any = true;
    }

    if changed_any {
        p.status = if added_any { "added" } else { "updated" }.into();
    } else if env.claude_bin.is_none() {
        p.status = "manual".into();
    } else {
        p.status = "already".into();
    }

    if p.status != "manual" {
        p.notes.push(format!(
            "new Claude Code sessions use hook mode{}; `holdback run claude` always uses proxy mode",
            if proxy { " (desktop) and proxy mode (terminal)" } else { " (pass --proxy to also route terminal sessions through the proxy)" }
        ));
    }
    Ok(p)
}

/// Find the byte span `[start, end)` of a TOML table header line through the next table header.
fn toml_section_span(text: &str, header: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    let mut start = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(s) = start {
            if trimmed.starts_with('[') {
                return Some((s, offset));
            }
        } else if trimmed == header {
            start = Some(offset);
        }
        offset += line.len();
    }
    start.map(|s| (s, text.len()))
}

/// Insert a top-level TOML key/value before the first `[table]` header so it remains root-scoped.
fn insert_toml_top_level(text: &str, line: &str) -> String {
    let mut offset = 0;
    for ln in text.split_inclusive('\n') {
        if ln.trim_start().starts_with('[') {
            let mut out = String::with_capacity(text.len() + line.len() + 2);
            out.push_str(&text[..offset]);
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(line);
            out.push('\n');
            if !out.ends_with("\n\n") && offset > 0 {
                out.push('\n');
            }
            out.push_str(&text[offset..]);
            return out;
        }
        offset += ln.len();
    }
    if text.is_empty() {
        format!("{line}\n")
    } else if text.ends_with('\n') {
        format!("{text}{line}\n")
    } else {
        format!("{text}\n{line}\n")
    }
}

// A missing model_provider and an explicit "openai" route behave alike in Codex. Record
// that distinction on the line we change so undo can restore the user's original setting.
const RESTORE_OPENAI: &str = " # holdback: restore openai";

/// Change a simple quoted value in place. Preserve spacing, quoting and user comments.
/// Complex TOML forms are left for a manual edit instead of guessing at their boundaries.
fn replace_toml_string(text: &str, key: &str, old: &str, new: &str, marker: &str) -> Option<String> {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') && offset > 0 {
            break;
        }
        if let Some((lhs, rhs)) = line.split_once('=') && lhs.trim() == key {
            let value = rhs.trim_start();
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let start = offset + line.len() - value.len();
            let tail = value.strip_prefix(&format!("{quote}{old}{quote}"))?;
            if !tail.trim().is_empty() && !tail.trim_start().starts_with('#') {
                return None;
            }
            let end = offset + line.len() - tail.len();
            return Some(format!("{}{quote}{new}{quote}{marker}{}", &text[..start], &text[end..]));
        }
        offset += line.len();
    }
    None
}

fn init_codex(env: &Env, port: u16, dry_run: bool) -> Result<HarnessPlan> {
    let mut p = HarnessPlan::new("codex");
    let path = env.codex_dir.join("config.toml");
    let text = if path.exists() { std::fs::read_to_string(&path)? } else { String::new() };
    let parsed: toml::Table = match toml::from_str(&text) {
        Ok(t) => t,
        Err(_) => {
            p.status = "manual".into();
            p.notes.push(format!("{} is not valid TOML; configure [model_providers.holdback] by hand", path.display()));
            return Ok(p);
        }
    };

    let expected_url = format!("http://127.0.0.1:{port}/openai/v1");
    let existing_provider = parsed.get("model_provider").and_then(toml::Value::as_str);
    let existing_hb = parsed
        .get("model_providers")
        .and_then(toml::Value::as_table)
        .and_then(|m| m.get("holdback"))
        .and_then(toml::Value::as_table);

    let block = format!(
        "\n[model_providers.holdback]\nname = \"holdback\"\nbase_url = \"{expected_url}\"\nenv_key = \"{CODEX_KEY_ENV}\"\nwire_api = \"responses\"\n"
    );

    // If user explicitly configured a non-holdback, non-openai custom provider, do not overwrite it.
    if let Some(other) = existing_provider
        && other != "holdback"
        && other != "openai"
    {
        p.status = "manual".into();
        p.notes.push(format!(
            "{} sets model_provider = \"{other}\"; holdback left it unchanged, so Codex does not go through holdback. To route \"{other}\" through holdback, add it to HOLDBACK_UPSTREAMS and run `holdback run codex --upstream <name>`",
            path.display()
        ));
        return Ok(p);
    }

    // Codex takes a custom provider's key only from its environment variable, never from a ChatGPT sign-in, so
    // making holdback the default without that variable would leave Codex unable to start a session.
    if existing_provider != Some("holdback") && !env.set_vars.contains(CODEX_KEY_ENV) {
        p.status = "manual".into();
        p.notes.push(format!(
            "{CODEX_KEY_ENV} is not set, so init left Codex on its own sign-in, which does not go through holdback (a ChatGPT sign-in cannot use a custom model provider). {} Then run `holdback init --harness codex` again, or start one session with `holdback run codex`.",
            codex_needs_key(CODEX_KEY_ENV)
        ));
        return Ok(p);
    }

    let mut new_text = text.clone();
    let mut dirty = false;
    let mut added = false;

    // The top-level key goes in before the table is appended, so that undo, which takes them out in the other order,
    // gives back the same bytes.
    match existing_provider {
        Some("holdback") => {}
        Some("openai") => {
            if let Some(replaced) = replace_toml_string(&new_text, "model_provider", "openai", "holdback", RESTORE_OPENAI) {
                new_text = replaced;
                dirty = true;
            } else {
                p.status = "manual".into();
                p.notes.push(format!("set model_provider = \"holdback\" at top level in {}", path.display()));
                return Ok(p);
            }
        }
        None => {
            new_text = insert_toml_top_level(&new_text, "model_provider = \"holdback\"");
            dirty = true;
            added = true;
        }
        Some(_) => unreachable!(),
    }

    if let Some(hb) = existing_hb {
        let cur_url = hb.get("base_url").and_then(toml::Value::as_str).unwrap_or("");
        if cur_url == expected_url {
            // already pointing at expected URL
        } else if is_holdback_suffix(cur_url, "/openai/v1").is_some() {
            let Some((a, b)) = toml_section_span(&new_text, "[model_providers.holdback]") else {
                p.status = "manual".into();
                p.notes.push(format!("update base_url to \"{expected_url}\" under [model_providers.holdback] in {}", path.display()));
                return Ok(p);
            };
            let Some(updated_sec) = replace_toml_string(&new_text[a..b], "base_url", cur_url, &expected_url, "") else {
                p.status = "manual".into();
                p.notes.push(format!("update base_url to \"{expected_url}\" under [model_providers.holdback] in {}", path.display()));
                return Ok(p);
            };
            new_text = format!("{}{}{}", &new_text[..a], updated_sec, &new_text[b..]);
            dirty = true;
            p.notes.push(format!("updated [model_providers.holdback].base_url from {cur_url} to {expected_url}"));
        } else if parse_holdback_url(cur_url).is_some_and(|(pt, _)| pt == port) {
            p.notes.push(format!("kept existing holdback upstream ({cur_url})"));
        } else {
            p.status = "manual".into();
            p.notes.push(format!(
                "[model_providers.holdback] in {} already sets a custom base_url ({}); left unchanged",
                path.display(),
                origin(cur_url)
            ));
            return Ok(p);
        }
    } else {
        if !new_text.is_empty() && !new_text.ends_with('\n') {
            new_text.push('\n');
        }
        new_text.push_str(&block);
        dirty = true;
        added = true;
    }

    if dirty {
        let verified: toml::Table = match toml::from_str(&new_text) {
            Ok(t) => t,
            Err(_) => {
                p.status = "manual".into();
                p.notes.push(format!(
                    "{} sets model_providers inline or uses syntax init cannot extend automatically; add model_provider = \"holdback\" and:{block}",
                    path.display()
                ));
                return Ok(p);
            }
        };
        let ok_prov = verified.get("model_provider").and_then(toml::Value::as_str) == Some("holdback");
        let ok_url = verified
            .get("model_providers")
            .and_then(toml::Value::as_table)
            .and_then(|m| m.get("holdback"))
            .and_then(toml::Value::as_table)
            .and_then(|h| h.get("base_url"))
            .and_then(toml::Value::as_str)
            .is_some_and(|u| parse_holdback_url(u).is_some_and(|(pt, _)| pt == port));
        if !ok_prov || !ok_url {
            p.status = "manual".into();
            p.notes.push(format!("could not verify TOML rewrite for {}; add [model_providers.holdback] by hand:{block}", path.display()));
            return Ok(p);
        }
        p.changed.push(path.display().to_string());
        if !dry_run {
            safe_write(&path, &new_text, 0o600)?;
        }
        p.status = if added { "added" } else { "updated" }.into();
    } else {
        p.status = "already".into();
    }

    p.needs_proxy = true;
    p.notes.push(format!("new Codex sessions route Responses API calls through holdback using {CODEX_KEY_ENV} (custom model_providers do not wrap ChatGPT OAuth subscription login; Codex hooks do not support tool-output redaction)"));
    if !env.set_vars.contains(CODEX_KEY_ENV) {
        p.notes.push(format!("{CODEX_KEY_ENV} is not set in this shell, and Codex refuses to start a session through holdback without it"));
    }
    Ok(p)
}

const OPENCODE_PROVIDERS: &[(&str, &str)] = &[
    ("anthropic", "/anthropic/v1"),
    ("openai", "/openai/v1"),
    ("deepseek", "/deepseek/v1"),
];

fn init_opencode(env: &Env, port: u16, dry_run: bool) -> Result<HarnessPlan> {
    let mut p = HarnessPlan::new("opencode");
    let path = env.opencode_dir.join("opencode.json");
    let jsonc = env.opencode_dir.join("opencode.jsonc");
    let snippet = json!({
        "providers": {
            "anthropic": {"settings": {"baseURL": format!("http://127.0.0.1:{port}/anthropic/v1")}},
            "openai": {"settings": {"baseURL": format!("http://127.0.0.1:{port}/openai/v1")}},
            "deepseek": {"settings": {"baseURL": format!("http://127.0.0.1:{port}/deepseek/v1")}},
        }
    });

    if !path.exists() && jsonc.exists() {
        p.status = "manual".into();
        p.notes.push(format!(
            "{} may hold comments, which init does not rewrite; add: {}",
            jsonc.display(),
            snippet
        ));
        return Ok(p);
    }

    let mut cfg = if path.exists() {
        let raw = std::fs::read_to_string(&path)?;
        if raw.trim().is_empty() {
            json!({})
        } else {
            match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Object(m)) => Value::Object(m),
                _ => {
                    p.status = "manual".into();
                    p.notes.push(format!("{} is not plain JSON; add: {}", path.display(), snippet));
                    return Ok(p);
                }
            }
        }
    } else {
        json!({})
    };

    let v1_style = cfg.get("provider").is_some_and(Value::is_object) && cfg.get("providers").is_none();
    let root_key = if v1_style { "provider" } else { "providers" };
    let sub_key = if v1_style { "options" } else { "settings" };

    let root = cfg
        .as_object_mut()
        .unwrap()
        .entry(root_key)
        .or_insert_with(|| json!({}));
    if !root.is_object() {
        p.status = "manual".into();
        p.notes.push(format!("{root_key} in {} is not a JSON object; add: {}", path.display(), snippet));
        return Ok(p);
    }
    let root_map = root.as_object_mut().unwrap();

    let mut added = false;
    let mut updated = false;
    let mut protected_any = false;

    for &(prov, suffix) in OPENCODE_PROVIDERS {
        let target = format!("http://127.0.0.1:{port}{suffix}");
        let cur = root_map
            .get(prov)
            .and_then(|v| v.get(sub_key))
            .and_then(|v| v.get("baseURL"))
            .and_then(Value::as_str)
            .map(String::from);
        match cur.as_deref() {
            None | Some("") => {
                let entry = root_map.entry(prov).or_insert_with(|| json!({}));
                if !entry.is_object() {
                    p.notes.push(format!("skipped {prov}: existing entry is not a JSON object"));
                    continue;
                }
                let sub = entry.as_object_mut().unwrap().entry(sub_key).or_insert_with(|| json!({}));
                if !sub.is_object() {
                    p.notes.push(format!("skipped {prov}.{sub_key}: existing entry is not a JSON object"));
                    continue;
                }
                sub.as_object_mut().unwrap().insert("baseURL".into(), json!(target));
                added = true;
                protected_any = true;
            }
            Some(existing) if existing == target => {
                protected_any = true;
            }
            Some(existing) if is_holdback_suffix(existing, suffix).is_some() => {
                root_map[prov][sub_key]["baseURL"] = json!(target);
                updated = true;
                protected_any = true;
                p.notes.push(format!("updated {prov} baseURL from {existing} to {target}"));
            }
            Some(existing) if parse_holdback_url(existing).is_some_and(|(pt, _)| pt == port) => {
                protected_any = true;
                p.notes.push(format!("kept existing holdback baseURL for {prov} ({existing})"));
            }
            Some(existing) => {
                p.notes.push(format!("kept your baseURL for {prov} ({}), which does not go through holdback; {}", origin(existing), opt_in(port)));
            }
        }
    }

    if added || updated {
        p.changed.push(path.display().to_string());
        if !dry_run {
            safe_write(&path, &(serde_json::to_string_pretty(&cfg)? + "\n"), 0o644)?;
        }
        p.status = if added { "added" } else { "updated" }.into();
    } else if protected_any {
        p.status = "already".into();
    } else {
        p.status = "manual".into();
    }

    p.needs_proxy = protected_any;
    if protected_any {
        p.notes.push("if OpenCode's background service is already running, restart it (`opencode service restart`) or run `holdback run opencode` (`--standalone`)".into());
    }
    Ok(p)
}

fn yaml_unquote(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\''))) {
        if s.starts_with('"')
            && let Ok(parsed) = serde_json::from_str::<String>(s)
        {
            return parsed;
        }
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

/// Find the byte span `[start, end)` of the top-level YAML list item with `id: llm-deepseek`.
fn dsh_deepseek_block(text: &str) -> Option<(usize, usize)> {
    let mut starts = vec![];
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with("- ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    for (idx, &start) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).copied().unwrap_or(text.len());
        let block = &text[start..end];
        let is_target = block.lines().any(|ln| {
            let indent = ln.len() - ln.trim_start().len();
            if indent > 2 {
                return false;
            }
            let trimmed = ln.trim().trim_start_matches("- ").trim();
            trimmed
                .strip_prefix("id:")
                .is_some_and(|rhs| yaml_unquote(rhs.split('#').next().unwrap_or("")) == "llm-deepseek")
        });
        if is_target {
            return Some((start, end));
        }
    }
    None
}

fn dsh_parse_base_url(block: &str) -> Option<String> {
    for ln in block.lines() {
        let trimmed = ln.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some(rhs) = trimmed.strip_prefix("baseURL:") {
            let val = rhs.split('#').next().unwrap_or("").trim();
            if !val.is_empty() {
                return Some(yaml_unquote(val));
            }
        }
    }
    None
}

fn dsh_replace_base_url(block: &str, new_url: &str) -> Option<String> {
    let mut out = String::with_capacity(block.len() + new_url.len());
    let mut replaced = false;
    for ln in block.split_inclusive('\n') {
        let indent = ln.len() - ln.trim_start().len();
        let trimmed = ln[indent..].trim();
        if !replaced && !trimmed.starts_with('#') && trimmed.starts_with("baseURL:") {
            out.push_str(&ln[..indent]);
            out.push_str(&format!("baseURL: {}\n", json!(new_url)));
            replaced = true;
        } else {
            out.push_str(ln);
        }
    }
    replaced.then_some(out)
}

fn init_dsh(env: &Env, port: u16, dry_run: bool) -> Result<HarnessPlan> {
    let mut p = HarnessPlan::new("dsh");
    let path = env.dsh_dir.join("cordis.patch.yml");
    let text = if path.exists() { std::fs::read_to_string(&path)? } else { String::new() };
    let expected = format!("http://127.0.0.1:{port}/deepseek-anthropic");
    let entry = format!("- id: llm-deepseek\n  config:\n    baseURL: {}\n", json!(expected));

    if let Some((a, b)) = dsh_deepseek_block(&text) {
        let block = &text[a..b];
        match dsh_parse_base_url(block).as_deref() {
            Some(cur) if cur == expected => {
                p.status = "already".into();
                p.needs_proxy = true;
            }
            Some(cur) if is_holdback_suffix(cur, "/deepseek-anthropic").is_some() => {
                if let Some(rep) = dsh_replace_base_url(block, &expected) {
                    let new_text = format!("{}{}{}", &text[..a], rep, &text[b..]);
                    p.changed.push(path.display().to_string());
                    if !dry_run {
                        safe_write(&path, &new_text, 0o644)?;
                    }
                    p.status = "updated".into();
                    p.needs_proxy = true;
                    p.notes.push(format!("updated llm-deepseek baseURL from {cur} to {expected}"));
                } else {
                    p.status = "manual".into();
                    p.notes.push(format!("set baseURL: {expected} under id: llm-deepseek in {}", path.display()));
                }
            }
            Some(cur) if parse_holdback_url(cur).is_some_and(|(pt, _)| pt == port) => {
                p.status = "already".into();
                p.needs_proxy = true;
                p.notes.push(format!("kept existing holdback baseURL ({cur})"));
            }
            Some(cur) => {
                p.status = "manual".into();
                p.notes.push(format!(
                    "id: llm-deepseek in {} already sets your baseURL ({}); left unchanged, so dsh does not go through holdback; {}",
                    path.display(),
                    origin(cur),
                    opt_in(port)
                ));
                return Ok(p);
            }
            None => {
                p.status = "manual".into();
                p.notes.push(format!(
                    "id: llm-deepseek already exists in {} without a baseURL field; add `baseURL: {}` under its config",
                    path.display(),
                    json!(expected)
                ));
                return Ok(p);
            }
        }
    } else {
        let body: Vec<&str> = text
            .lines()
            .filter(|ln| !ln.trim().is_empty() && !ln.trim_start().starts_with('#'))
            .collect();
        let new_text = if body.is_empty() || (body.len() == 1 && body[0].trim() == "[]") {
            let comments: String = text
                .lines()
                .filter(|ln| ln.trim_start().starts_with('#'))
                .map(|ln| format!("{ln}\n"))
                .collect();
            format!("{comments}{entry}")
        } else if body[0].starts_with("- ") {
            if text.ends_with('\n') {
                format!("{text}{entry}")
            } else {
                format!("{text}\n{entry}")
            }
        } else {
            p.status = "manual".into();
            p.notes.push(format!("{} is not a YAML block list init can append to; add by hand:\n{entry}", path.display()));
            return Ok(p);
        };
        p.changed.push(path.display().to_string());
        if !dry_run {
            safe_write(&path, &new_text, 0o644)?;
        }
        p.status = "added".into();
        p.needs_proxy = true;
    }

    p.notes.push("every dsh profile (tui, web, headless, desktop) routes deepseek-official (API key) through holdback; deepseek-account OAuth login refuses non-official origins".into());
    Ok(p)
}

fn init_antigravity() -> HarnessPlan {
    let mut p = HarnessPlan::new("antigravity");
    p.status = "unsupported".into();
    p.notes.push("Antigravity cannot route LLM requests through a custom base URL proxy and its PostToolUse hook cannot rewrite tool output; holdback cannot redact Antigravity sessions yet".into());
    p
}

fn init_generic(port: u16) -> HarnessPlan {
    let mut p = HarnessPlan::new("generic");
    p.status = "manual".into();
    p.notes.push(format!(
        "point any Anthropic Messages, OpenAI Chat Completions, or OpenAI Responses client at http://127.0.0.1:{port}/<upstream> (anthropic, openai, deepseek, deepseek-anthropic; add custom upstreams with HOLDBACK_UPSTREAMS=\"name=https://host/base\")"
    ));
    p
}

/// Whether `url` is one `init` writes (holdback's path, on any port) or anything else on the holdback port.
fn holdback_url(url: &str, suffix: &str, port: u16) -> bool {
    is_holdback_suffix(url, suffix).is_some() || parse_holdback_url(url).is_some_and(|(pt, _)| pt == port)
}

fn off(harness: &str) -> HarnessPlan {
    let mut p = HarnessPlan::new(harness);
    p.status = "off".into();
    p
}

/// Take out what `init_claude` adds: hook mode, proxy routing and the user-scope plugin.
fn undo_claude(env: &Env, port: u16, dry_run: bool) -> Result<HarnessPlan> {
    let mut p = off("claude");
    let path = env.claude_dir.join("settings.json");
    if path.exists() {
        let mut settings = match serde_json::from_str::<Value>(&std::fs::read_to_string(&path)?) {
            Ok(v @ Value::Object(_)) => v,
            _ => {
                let note = format!("{} is not a JSON object; remove HOLDBACK_HOOKS and a holdback ANTHROPIC_BASE_URL from its env by hand", path.display());
                return Ok(p.manual(true, note));
            }
        };
        let obj = settings.as_object_mut().unwrap();
        let mut removed = false;
        if let Some(vars) = obj.get_mut("env").and_then(Value::as_object_mut) {
            removed = vars.remove("HOLDBACK_HOOKS").is_some();
            if vars.get("ANTHROPIC_BASE_URL").and_then(Value::as_str).is_some_and(|u| holdback_url(u, "/anthropic", port)) {
                vars.remove("ANTHROPIC_BASE_URL");
                removed = true;
            }
            if removed && vars.is_empty() {
                obj.remove("env");
            }
        }
        if removed {
            p.changed.push(path.display().to_string());
            if !dry_run {
                safe_write(&path, &(serde_json::to_string_pretty(&settings)? + "\n"), 0o644)?;
            }
        }
    }
    if let Some(bin) = &env.claude_bin {
        for plugin in claude_plugins(bin) {
            let id = plugin["id"].as_str().unwrap_or("holdback@holdback");
            let scope = plugin["scope"].as_str().unwrap_or("user");
            if scope != "user" {
                p.notes.push(format!("kept {id} in {scope} scope; in that folder run `claude plugin uninstall {id} --scope {scope}`"));
                continue;
            }
            p.changed.push(format!("claude plugin uninstall {id}"));
            if !dry_run && run_claude(bin, &["plugin", "uninstall", id]).is_none() {
                return Ok(p.manual(false, format!("`claude plugin uninstall {id}` failed; run it yourself to see why")));
            }
        }
    }
    if !p.changed.is_empty() {
        p.status = "removed".into();
    }
    Ok(p)
}

/// Remove the top-level `key = ...` line, with the blank line `insert_toml_top_level` puts after it.
fn remove_toml_top_level(text: &str, key: &str) -> Option<String> {
    let mut offset = 0;
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(ln) = lines.next() {
        let trimmed = ln.trim_start();
        if trimmed.starts_with('[') {
            return None;
        }
        if !trimmed.starts_with('#') && trimmed.split_once('=').is_some_and(|(lhs, _)| lhs.trim() == key) {
            if let Some((before, after)) = ln.split_once(RESTORE_OPENAI)
                && (before.ends_with("\"holdback\"") || before.ends_with("'holdback'"))
            {
                let line = replace_toml_string(&format!("{before}{after}"), key, "holdback", "openai", "")?;
                return Some(format!("{}{line}{}", &text[..offset], &text[offset + ln.len()..]));
            }
            let mut end = offset + ln.len();
            if offset > 0
                && let Some(next) = lines.peek()
                && next.trim().is_empty()
            {
                end += next.len();
            }
            let comment = ln.find('#').map_or("", |i| &ln[i..]);
            return Some(format!("{}{comment}{}", &text[..offset], &text[end..]));
        }
        offset += ln.len();
    }
    None
}

/// The table's byte span includes comments up to the next header, even comments added
/// later for a different section. Preserve those when removing the generated fields.
fn remove_toml_span(text: &str, a: usize, b: usize) -> String {
    let start = if text[..a].ends_with("\n\n") { a - 1 } else { a };
    let mut out = text[..start].to_string();
    for line in text[a..b].split_inclusive('\n') {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            out.push_str(line);
        } else if let Some(comment) = line.find('#') {
            out.push_str(&line[comment..]);
        }
    }
    out.push_str(&text[b..]);
    out
}

/// Take out what `init_codex` adds: `model_provider = "holdback"` and `[model_providers.holdback]`.
fn undo_codex(env: &Env, port: u16, dry_run: bool) -> Result<HarnessPlan> {
    let mut p = off("codex");
    let path = env.codex_dir.join("config.toml");
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(p) };
    let by_hand = format!("remove model_provider = \"holdback\" and [model_providers.holdback] from {} by hand", path.display());
    let Ok(parsed) = toml::from_str::<toml::Table>(&text) else {
        return Ok(p.manual(true, format!("{} is not valid TOML; {by_hand}", path.display())));
    };
    let routed = parsed.get("model_provider").and_then(toml::Value::as_str) == Some("holdback");
    let hb = parsed.get("model_providers").and_then(toml::Value::as_table).and_then(|m| m.get("holdback"));
    if let Some(u) = hb.and_then(toml::Value::as_table).and_then(|h| h.get("base_url")).and_then(toml::Value::as_str)
        && !holdback_url(u, "/openai/v1", port)
    {
        p.notes.push(format!("kept [model_providers.holdback] in {}: it points to {}, not to holdback", path.display(), origin(u)));
        return Ok(p);
    }
    let mut new_text = text.clone();
    // Extra provider options belong to the user. Disconnect the route but retain the
    // customized table so undo cannot discard settings or nested tables it did not add.
    let custom = hb.is_some_and(|value| value.as_table().is_none_or(|table| {
        table.iter().any(|(k, v)| match k.as_str() {
            "name" => v.as_str() != Some("holdback"),
            "base_url" => v.as_str().is_none(),
            "env_key" => v.as_str() != Some(CODEX_KEY_ENV),
            "wire_api" => v.as_str() != Some("responses"),
            _ => true,
        })
    }));
    if custom {
        p.notes.push("kept [model_providers.holdback] because it contains custom settings".into());
    } else if hb.is_some() {
        let Some((a, b)) = toml_section_span(&new_text, "[model_providers.holdback]") else {
            return Ok(p.manual(routed, by_hand));
        };
        new_text = remove_toml_span(&new_text, a, b);
    }
    if routed {
        let Some(t) = remove_toml_top_level(&new_text, "model_provider") else {
            return Ok(p.manual(routed, by_hand));
        };
        new_text = t;
    }
    if new_text == text {
        return Ok(p);
    }
    let clean = toml::from_str::<toml::Table>(&new_text).is_ok_and(|t| {
        t.get("model_provider").and_then(toml::Value::as_str) != Some("holdback")
            && t.get("model_providers").and_then(toml::Value::as_table).and_then(|m| m.get("holdback")) == hb.filter(|_| custom)
    });
    if !clean {
        return Ok(p.manual(routed, by_hand));
    }
    if new_text.trim().is_empty() {
        new_text.clear();
    }
    p.changed.push(path.display().to_string());
    if !dry_run {
        safe_write(&path, &new_text, 0o600)?;
    }
    p.status = "removed".into();
    Ok(p)
}

/// Take out the holdback `baseURL`s `init_opencode` sets, and the objects they leave empty.
fn undo_opencode(env: &Env, port: u16, dry_run: bool) -> Result<HarnessPlan> {
    let mut p = off("opencode");
    let path = env.opencode_dir.join("opencode.json");
    let jsonc = env.opencode_dir.join("opencode.jsonc");
    let mark = format!("127.0.0.1:{port}");
    if !path.exists() {
        if std::fs::read_to_string(&jsonc).is_ok_and(|t| t.contains(&mark)) {
            return Ok(p.manual(true, format!("{} mentions {mark}; remove holdback's baseURL entries by hand", jsonc.display())));
        }
        return Ok(p);
    }
    let raw = std::fs::read_to_string(&path)?;
    let mut cfg = match serde_json::from_str::<Value>(&raw) {
        Ok(v @ Value::Object(_)) => v,
        _ if raw.trim().is_empty() => return Ok(p),
        _ => {
            let note = format!("{} is not plain JSON; remove holdback's baseURL entries by hand", path.display());
            return Ok(p.manual(raw.contains(&mark), note));
        }
    };
    let mut removed = false;
    for (root_key, sub_key) in [("providers", "settings"), ("provider", "options")] {
        let Some(root) = cfg.get_mut(root_key).and_then(Value::as_object_mut) else { continue };
        let mut emptied = false;
        for &(prov, suffix) in OPENCODE_PROVIDERS {
            let Some(entry) = root.get_mut(prov).and_then(Value::as_object_mut) else { continue };
            let Some(sub) = entry.get_mut(sub_key).and_then(Value::as_object_mut) else { continue };
            if !sub.get("baseURL").and_then(Value::as_str).is_some_and(|u| holdback_url(u, suffix, port)) {
                continue;
            }
            sub.remove("baseURL");
            removed = true;
            if sub.is_empty() {
                entry.remove(sub_key);
            }
            if entry.is_empty() {
                root.remove(prov);
                emptied = true;
            }
        }
        if emptied && root.is_empty() {
            cfg.as_object_mut().unwrap().remove(root_key);
        }
    }
    if removed {
        p.changed.push(path.display().to_string());
        if !dry_run {
            safe_write(&path, &(serde_json::to_string_pretty(&cfg)? + "\n"), 0o644)?;
        }
        p.status = "removed".into();
    }
    Ok(p)
}

/// Take out the `llm-deepseek` entry `init_dsh` appends. dsh refuses a patch file that is not a YAML list, so a
/// file left without entries becomes `[]`.
fn undo_dsh(env: &Env, port: u16, dry_run: bool) -> Result<HarnessPlan> {
    let mut p = off("dsh");
    let path = env.dsh_dir.join("cordis.patch.yml");
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(p) };
    let Some((a, b)) = dsh_deepseek_block(&text) else { return Ok(p) };
    let block = &text[a..b];
    if !dsh_parse_base_url(block).is_some_and(|u| holdback_url(&u, "/deepseek-anthropic", port)) {
        return Ok(p);
    }
    let is_note = |ln: &str| {
        let t = ln.trim();
        t.is_empty() || t.starts_with('#')
    };
    let lines: Vec<&str> = block.lines().filter(|ln| !is_note(ln)).map(str::trim).collect();
    if !(lines.len() == 3 && lines[1] == "config:" && lines[2].starts_with("baseURL:")) {
        let note = format!("id: llm-deepseek in {} holds more than holdback's baseURL; remove that baseURL line by hand", path.display());
        return Ok(p.manual(true, note));
    }
    let kept: String = block.split_inclusive('\n').filter(|ln| is_note(ln)).collect();
    let mut new_text = format!("{}{kept}{}", &text[..a], &text[b..]);
    if new_text.lines().all(is_note) {
        if !new_text.is_empty() && !new_text.ends_with('\n') {
            new_text.push('\n');
        }
        new_text.push_str("[]\n");
    }
    p.changed.push(path.display().to_string());
    if !dry_run {
        safe_write(&path, &new_text, 0o644)?;
    }
    p.status = "removed".into();
    Ok(p)
}

pub struct InitOptions {
    pub harnesses: Vec<String>,
    pub port: u16,
    pub proxy: bool,
    pub install_service: bool,
    pub dry_run: bool,
    pub as_json: bool,
    /// Take out what `init` wrote instead of writing it.
    pub undo: bool,
}

pub async fn init(opts: InitOptions) -> Result<()> {
    let env = Env::from_system()?;
    let report = run_init(&env, &opts).await?;
    if opts.as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", format_init_report(&report));
    }
    let failed = report["harnesses"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|h| h["status"].as_str() == Some("failed")));
    if failed {
        bail!("one or more harness integrations failed");
    }
    Ok(())
}

pub async fn run_init(env: &Env, opts: &InitOptions) -> Result<Value> {
    let names: Vec<String> = if opts.harnesses.is_empty() {
        let found: Vec<String> = env.detected().into_iter().map(String::from).collect();
        if found.is_empty() { vec!["generic".into()] } else { found }
    } else {
        let mut seen = BTreeSet::new();
        let mut out = vec![];
        for h in &opts.harnesses {
            if !HARNESSES.contains(&h.as_str()) {
                bail!("unknown harness {h:?}; expected one of: {}", HARNESSES.join(", "));
            }
            if seen.insert(h.clone()) {
                out.push(h.clone());
            }
        }
        out
    };
    if opts.undo {
        return run_undo(env, opts, &names).await;
    }

    let mut plans = vec![];
    for name in &names {
        let plan = match name.as_str() {
            "claude" => init_claude(env, opts.port, opts.proxy, opts.dry_run)?,
            "codex" => init_codex(env, opts.port, opts.dry_run)?,
            "opencode" => init_opencode(env, opts.port, opts.dry_run)?,
            "dsh" => init_dsh(env, opts.port, opts.dry_run)?,
            "antigravity" => init_antigravity(),
            "generic" => init_generic(opts.port),
            _ => unreachable!(),
        };
        plans.push(plan);
    }

    let needs_proxy = plans.iter().any(|p| p.needs_proxy);
    let service = if needs_proxy && opts.install_service {
        Some(crate::service::install(opts.port, opts.dry_run).await?.to_json())
    } else if needs_proxy {
        Some(json!({
            "platform": "skipped",
            "status": "skipped (--no-service)",
            "port": opts.port,
            "notes": [format!("start the proxy before using proxy-routed harnesses (`holdback serve --port {}` or `holdback service install`)", opts.port)]
        }))
    } else {
        None
    };

    let chosen: Vec<&str> = names.iter().map(String::as_str).collect();
    let next = if opts.dry_run {
        "nothing was changed; run the same command without --dry-run to apply it"
    } else {
        "run `holdback doctor` to verify the setup; restart harnesses that read config per session"
    };
    Ok(json!({
        "version": VERSION,
        "port": opts.port,
        "dry_run": opts.dry_run,
        "harnesses": plans.iter().map(|p| p.to_json(opts.dry_run)).collect::<Vec<_>>(),
        "service": service,
        "limits": limits(&chosen),
        "next": next,
    }))
}

/// `init --undo`: take out what `init` wrote for each harness, then remove the background service once no harness
/// sends requests to the proxy. With `--harness`, other clients may still use the proxy, so the service stays.
async fn run_undo(env: &Env, opts: &InitOptions, names: &[String]) -> Result<Value> {
    let mut plans = vec![];
    for name in names {
        plans.push(match name.as_str() {
            "claude" => undo_claude(env, opts.port, opts.dry_run)?,
            "codex" => undo_codex(env, opts.port, opts.dry_run)?,
            "opencode" => undo_opencode(env, opts.port, opts.dry_run)?,
            "dsh" => undo_dsh(env, opts.port, opts.dry_run)?,
            other => off(other),
        });
    }

    let routed: Vec<&str> = plans.iter().filter(|p| p.needs_proxy).map(|p| p.harness.as_str()).collect();
    let service = if !opts.install_service {
        None
    } else if opts.harnesses.is_empty() && routed.is_empty() {
        Some(crate::service::uninstall(opts.port, opts.dry_run).await?.to_json())
    } else {
        let svc = crate::service::status(opts.port).await;
        svc.installed.then(|| {
            let why = if routed.is_empty() {
                "other clients may still use the proxy".to_string()
            } else {
                format!("{} still send requests to the proxy", routed.join(", "))
            };
            let mut j = svc.to_json();
            j["status"] = json!("kept");
            j["notes"] = json!([format!("{why}; `holdback service uninstall` removes the service")]);
            j
        })
    };

    Ok(json!({
        "version": VERSION,
        "port": opts.port,
        "dry_run": opts.dry_run,
        "undo": true,
        "harnesses": plans.iter().map(|p| p.to_json(opts.dry_run)).collect::<Vec<_>>(),
        "service": service,
        "next": if opts.dry_run { "nothing was changed; run the same command without --dry-run to apply it" } else { "restart harnesses that read config per session; `holdback doctor` shows anything left" },
    }))
}

fn format_init_report(r: &Value) -> String {
    let mut lines = vec![format!(
        "holdback {} init{}{} (port {})",
        r["version"].as_str().unwrap_or(VERSION),
        if r["undo"] == true { " --undo" } else { "" },
        if r["dry_run"] == true { " --dry-run" } else { "" },
        r["port"].as_u64().unwrap_or(8787)
    )];
    if let Some(arr) = r["harnesses"].as_array() {
        for h in arr {
            let changed: Vec<&str> = h["changed"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let suffix = if changed.is_empty() { String::new() } else { format!(" ({})", changed.join(", ")) };
            lines.push(format!("- {}: {}{suffix}", h["harness"].as_str().unwrap_or("?"), h["status"].as_str().unwrap_or("?")));
            for n in h["notes"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                lines.push(format!("    {n}"));
            }
        }
    }
    if let Some(svc) = r["service"].as_object() {
        let path_part = svc
            .get("path")
            .and_then(Value::as_str)
            .map(|p| format!(" ({p})"))
            .unwrap_or_default();
        lines.push(format!(
            "- service ({}): {}{path_part}",
            svc.get("platform").and_then(Value::as_str).unwrap_or("?"),
            svc.get("status").and_then(Value::as_str).unwrap_or("?")
        ));
        for n in svc.get("notes").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            lines.push(format!("    {n}"));
        }
    }
    let limits: Vec<&str> = r["limits"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !limits.is_empty() {
        lines.push("limits:".into());
        lines.extend(limits.iter().map(|l| format!("    {l}")));
    }
    if let Some(next) = r["next"].as_str() {
        lines.push(next.into());
    }
    lines.join("\n")
}

#[derive(Debug, Clone)]
pub struct Check {
    pub name: String,
    /// `Some(true)` = ok, `Some(false)` = FIX/FAIL, `None` = note/warn.
    pub ok: Option<bool>,
    pub detail: String,
    pub fix: String,
}

impl Check {
    fn new(name: impl Into<String>, ok: Option<bool>, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ok,
            detail: detail.into(),
            fix: fix.into(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "ok": self.ok,
            "detail": self.detail,
            "fix": self.fix,
        })
    }
}

/// What the harness configs say about the proxy on one port.
#[derive(Debug, Default)]
struct Clients {
    /// Harnesses whose requests go to the proxy on this port.
    routed: Vec<&'static str>,
    /// Harnesses in Claude Code hook mode.
    hooked: Vec<&'static str>,
    /// A routed harness whose API key variable is unset: the harness and the variable.
    missing_key: Option<(&'static str, String)>,
    /// Gateways of the user's own that holdback is not in front of, as "harness: setting origin".
    custom: Vec<String>,
}

/// Check every detected harness's config and say which ones use the proxy on `port`.
fn inspect_harnesses(env: &Env, port: u16, claude_env: &serde_json::Map<String, Value>) -> (Vec<Check>, Clients) {
    let mut checks = vec![];
    let mut clients = Clients::default();

    for harness in env.detected() {
        match harness {
            "claude" => {
                let hooks_env = claude_env.get("HOLDBACK_HOOKS").and_then(Value::as_str) == Some("1");
                let base_url = claude_env.get("ANTHROPIC_BASE_URL").and_then(Value::as_str).filter(|u| !u.is_empty());
                let routed = base_url.is_some_and(|u| parse_holdback_url(u).is_some_and(|(pt, _)| pt == port));
                let routed_wrong_port = base_url.and_then(parse_holdback_url).filter(|(pt, _)| *pt != port);
                if routed {
                    clients.routed.push("claude");
                }
                if let Some(u) = base_url.filter(|u| parse_holdback_url(u).is_none()) {
                    clients.custom.push(format!("claude: ANTHROPIC_BASE_URL {}", origin(u)));
                }
                let Some(bin) = &env.claude_bin else {
                    checks.push(Check::new(
                        "harness claude",
                        None,
                        format!("{} exists, but the `claude` command is not on PATH, so its plugin cannot be checked", env.claude_dir.display()),
                        "",
                    ));
                    // the plugin cannot be checked, so the settings are taken at their word
                    if hooks_env {
                        clients.hooked.push("claude");
                    }
                    continue;
                };
                let installed = claude_plugins(bin);
                let active: Vec<&Value> = installed
                    .iter()
                    .filter(|p| p["enabled"] == true && (p["scope"] == "user" || p["projectPath"].as_str().is_some_and(|d| Path::new(d) == env.cwd)))
                    .collect();
                // HOLDBACK_HOOKS=1 does nothing without the plugin that reads it
                if hooks_env && !active.is_empty() {
                    clients.hooked.push("claude");
                }
                let check = match active.first() {
                    None if installed.is_empty() && !hooks_env && !routed => Check::new("harness claude", None, "installed, holdback not configured", "holdback init --harness claude"),
                    None if installed.is_empty() => Check::new(
                        "harness claude",
                        Some(false),
                        "Claude Code settings reference holdback, but the plugin is not installed",
                        "holdback init --harness claude",
                    ),
                    None => Check::new("harness claude", None, "the Claude Code plugin is installed for other folders, not for this one", "holdback init --harness claude"),
                    Some(p) if older(p["version"].as_str().unwrap_or("0"), MIN_PLUGIN) => Check::new(
                        "harness claude",
                        Some(false),
                        format!("the Claude Code plugin is {}, older than {MIN_PLUGIN}", p["version"]),
                        UPDATE_PLUGIN,
                    ),
                    Some(p) => {
                        let ver = p["version"].as_str().unwrap_or("?");
                        let scope = p["scope"].as_str().unwrap_or("?");
                        if let Some((other_port, _)) = routed_wrong_port {
                            Check::new(
                                "harness claude",
                                Some(false),
                                format!("plugin {ver} ({scope} scope), but ANTHROPIC_BASE_URL points to port {other_port} instead of {port}"),
                                format!("holdback init --harness claude --proxy --port {port}"),
                            )
                        } else if !hooks_env && !routed {
                            Check::new(
                                "harness claude",
                                Some(false),
                                format!("plugin {ver} ({scope} scope) is installed, but neither HOLDBACK_HOOKS=1 nor proxy mode is switched on"),
                                "holdback init --harness claude",
                            )
                        } else {
                            let mode = match (hooks_env, routed) {
                                (true, true) => "hook mode (desktop) and proxy mode (terminal)",
                                (true, false) => "hook mode (desktop and terminal; `holdback run claude` uses proxy mode)",
                                _ => "proxy mode (terminal only; desktop app needs HOLDBACK_HOOKS=1)",
                            };
                            let mut detail = format!("plugin {ver} ({scope} scope), {mode}");
                            if older(ver, MESSAGE_PLUGIN) {
                                detail += &format!(". The workbench sends messages through plugin {MESSAGE_PLUGIN} or later: {UPDATE_PLUGIN}");
                            } else if hooks_env && older(ver, HOOK_PLUGIN) {
                                detail += &format!(". Hook mode checks whole requests with plugin {HOOK_PLUGIN} or later: {UPDATE_PLUGIN}");
                            } else if hooks_env && !routed && let Some(client) = claude_version(bin).filter(|v| older(v, SHOWS_REQUESTS)) {
                                detail += &format!(". Claude Code {client} does not show holdback whole requests: update it to {SHOWS_REQUESTS} or later");
                            }
                            Check::new("harness claude", Some(true), detail, "")
                        }
                    }
                };
                checks.push(check);
            }
            "codex" => {
                let path = env.codex_dir.join("config.toml");
                let raw = std::fs::read_to_string(&path).unwrap_or_default();
                let Ok(tbl) = toml::from_str::<toml::Table>(&raw) else {
                    checks.push(Check::new("harness codex", Some(false), format!("{} is not valid TOML", path.display()), format!("fix TOML syntax in {}", path.display())));
                    continue;
                };
                let prov = tbl.get("model_provider").and_then(toml::Value::as_str);
                let providers = tbl.get("model_providers").and_then(toml::Value::as_table);
                let hb = providers.and_then(|m| m.get("holdback")).and_then(toml::Value::as_table);
                let hb_url = hb.and_then(|h| h.get("base_url")).and_then(toml::Value::as_str);
                let key = hb.and_then(|h| h.get("env_key")).and_then(toml::Value::as_str).unwrap_or(CODEX_KEY_ENV);
                let not_configured = || {
                    if env.set_vars.contains(CODEX_KEY_ENV) {
                        Check::new("harness codex", None, "installed, holdback not configured", format!("holdback init --harness codex --port {port}"))
                    } else {
                        Check::new("harness codex", None, format!("installed, not routed through holdback: {CODEX_KEY_ENV} is not set"), codex_needs_key(CODEX_KEY_ENV))
                    }
                };
                let check = match (prov, hb_url) {
                    (Some("holdback"), Some(u)) if parse_holdback_url(u).is_some_and(|(pt, _)| pt == port) => {
                        clients.routed.push("codex");
                        if env.set_vars.contains(key) {
                            Check::new("harness codex", Some(true), format!("model_provider = \"holdback\" -> {u}"), "")
                        } else {
                            clients.missing_key = Some(("codex", key.to_string()));
                            Check::new(
                                "harness codex",
                                Some(false),
                                format!("model_provider = \"holdback\" -> {u}, but {key} is not set, so Codex refuses to start a session"),
                                format!("set {key}, or switch Codex back with `holdback init --undo --harness codex`"),
                            )
                        }
                    }
                    (Some("holdback"), Some(u)) => Check::new(
                        "harness codex",
                        Some(false),
                        format!("model_provider = \"holdback\" points to {}, not port {port}", origin(u)),
                        format!("holdback init --harness codex --port {port}"),
                    ),
                    (Some("holdback"), None) => Check::new(
                        "harness codex",
                        Some(false),
                        "model_provider = \"holdback\" is set, but [model_providers.holdback].base_url is missing",
                        format!("holdback init --harness codex --port {port}"),
                    ),
                    (Some(other), _) if other != "openai" => {
                        let url = providers.and_then(|m| m.get(other)).and_then(|p| p.get("base_url")).and_then(toml::Value::as_str);
                        clients.custom.push(format!("codex: model_provider \"{other}\"{}", url.map(|u| format!(" {}", origin(u))).unwrap_or_default()));
                        Check::new("harness codex", None, format!("uses your model_provider = \"{other}\", which does not go through holdback"), opt_in(port))
                    }
                    _ => not_configured(),
                };
                checks.push(check);
            }
            "opencode" => {
                let path = env.opencode_dir.join("opencode.json");
                let jsonc = env.opencode_dir.join("opencode.jsonc");
                if !path.exists() {
                    let detail = if jsonc.exists() { format!("uses {} (manual config required)", jsonc.display()) } else { "installed, holdback not configured".into() };
                    checks.push(Check::new("harness opencode", None, detail, format!("holdback init --harness opencode --port {port}")));
                    continue;
                }
                let raw = std::fs::read_to_string(&path).unwrap_or_default();
                let Ok(cfg) = serde_json::from_str::<Value>(&raw) else {
                    checks.push(Check::new("harness opencode", Some(false), format!("{} is not valid JSON", path.display()), format!("fix JSON syntax in {}", path.display())));
                    continue;
                };
                let v1 = cfg.get("provider").is_some_and(Value::is_object) && cfg.get("providers").is_none();
                let (root_k, sub_k) = if v1 { ("provider", "options") } else { ("providers", "settings") };
                let mut ok_provs = vec![];
                let mut wrong_port = vec![];
                for &(prov, _) in OPENCODE_PROVIDERS {
                    let Some(u) = cfg[root_k][prov][sub_k]["baseURL"].as_str().filter(|u| !u.is_empty()) else { continue };
                    match parse_holdback_url(u) {
                        Some((pt, _)) if pt == port => ok_provs.push(prov),
                        Some((pt, _)) => wrong_port.push(format!("{prov}:{pt}")),
                        None => clients.custom.push(format!("opencode: {prov} baseURL {}", origin(u))),
                    }
                }
                if !wrong_port.is_empty() {
                    checks.push(Check::new(
                        "harness opencode",
                        Some(false),
                        format!("holdback baseURL points to another port ({}), expected {port}", wrong_port.join(", ")),
                        format!("holdback init --harness opencode --port {port}"),
                    ));
                } else if !ok_provs.is_empty() {
                    clients.routed.push("opencode");
                    checks.push(Check::new("harness opencode", Some(true), format!("proxy mode configured for {}", ok_provs.join(", ")), ""));
                } else {
                    checks.push(Check::new("harness opencode", None, "installed, holdback not configured", format!("holdback init --harness opencode --port {port}")));
                }
            }
            "dsh" => {
                let path = env.dsh_dir.join("cordis.patch.yml");
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let check = match dsh_deepseek_block(&text).and_then(|(a, b)| dsh_parse_base_url(&text[a..b])) {
                    Some(u) if parse_holdback_url(&u).is_some_and(|(pt, _)| pt == port) => {
                        clients.routed.push("dsh");
                        Check::new("harness dsh", Some(true), format!("llm-deepseek -> {u} (deepseek-official API key)"), "")
                    }
                    Some(u) if parse_holdback_url(&u).is_some() => Check::new(
                        "harness dsh",
                        Some(false),
                        format!("llm-deepseek baseURL points to {u}, not port {port}"),
                        format!("holdback init --harness dsh --port {port}"),
                    ),
                    Some(u) => {
                        clients.custom.push(format!("dsh: llm-deepseek baseURL {}", origin(&u)));
                        Check::new("harness dsh", None, format!("llm-deepseek uses your baseURL ({}), which does not go through holdback", origin(&u)), opt_in(port))
                    }
                    None => Check::new("harness dsh", None, "installed, holdback not configured", format!("holdback init --harness dsh --port {port}")),
                };
                checks.push(check);
            }
            "antigravity" => {
                checks.push(Check::new(
                    "harness antigravity",
                    None,
                    "unsupported (no custom LLM proxy base URL and PostToolUse cannot rewrite tool outputs)",
                    "",
                ));
            }
            _ => {}
        }
    }

    (checks, clients)
}

/// Claude Code's settings under `key`: user, then project, then local, each over the one before.
fn claude_settings(env: &Env, key: &str) -> serde_json::Map<String, Value> {
    let mut vars = serde_json::Map::new();
    for file in [
        env.claude_dir.join("settings.json"),
        env.cwd.join(".claude/settings.json"),
        env.cwd.join(".claude/settings.local.json"),
    ] {
        vars.extend(read_json(&file)[key].as_object().cloned().unwrap_or_default());
    }
    vars
}

/// The clients found here and whether holdback covers each on `port`, as their settings say. Runs nothing.
pub fn covered(env: &Env, port: u16) -> Vec<(&'static str, bool)> {
    let vars = claude_settings(env, "env");
    let plugin = claude_settings(env, "enabledPlugins").iter().any(|(id, on)| id.starts_with("holdback@") && on == true);
    // without the `claude` command, `inspect_harnesses` asks nobody about the plugin
    let (_, clients) = inspect_harnesses(&Env { claude_bin: None, ..env.clone() }, port, &vars);
    let on = |name| clients.routed.contains(&name) || (plugin && clients.hooked.contains(&name));
    env.detected().into_iter().filter(|name| *name != "antigravity").map(|name| (name, on(name))).collect()
}

/// The file that `init` changes for a client.
pub fn settings_file(env: &Env, harness: &str) -> PathBuf {
    match harness {
        "codex" => env.codex_dir.join("config.toml"),
        "opencode" => env.opencode_dir.join("opencode.json"),
        "dsh" => env.dsh_dir.join("cordis.patch.yml"),
        _ => env.claude_dir.join("settings.json"),
    }
}

/// Whether a configured harness still sends its requests to the proxy on `port`.
pub fn harnesses_need_proxy(port: u16) -> bool {
    Env::from_system().is_ok_and(|env| !inspect_harnesses(&env, port, &claude_settings(&env, "env")).1.routed.is_empty())
}

pub async fn doctor(port: u16, as_json: bool) -> Result<()> {
    let env = Env::from_system()?;
    let report = run_doctor(&env, port).await?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", format_doctor_report(&report));
    }
    if report["ok"] != true {
        bail!("doctor found something to fix; next: {}", report["next"].as_str().unwrap_or("see the lines above"));
    }
    Ok(())
}

fn format_doctor_report(r: &Value) -> String {
    let mut lines = vec![];
    for c in r["checks"].as_array().into_iter().flatten() {
        let mark = match c["ok"] {
            Value::Bool(true) => "ok",
            Value::Bool(false) => "FIX",
            _ => "note",
        };
        let (name, detail, fix) = (c["name"].as_str().unwrap_or(""), c["detail"].as_str().unwrap_or(""), c["fix"].as_str().unwrap_or(""));
        if fix.is_empty() || c["ok"] == true {
            lines.push(format!("{mark:4} {name}: {detail}"));
        } else {
            lines.push(format!("{mark:4} {name}: {detail} ({fix})"));
        }
    }
    let rd = &r["readiness"];
    let yes = |b: &Value| match b {
        Value::Bool(true) => "yes",
        Value::Bool(false) => "no",
        _ => "unknown",
    };
    let model = match rd["model"]["detector"].as_str() {
        Some(name) => format!("{} ({name} detector)", yes(&rd["model"]["ready"])),
        None => yes(&rd["model"]["ready"]).to_string(),
    };
    let proxy = &rd["proxy"];
    let proxy = match (proxy["listening"].as_bool(), proxy["version"].as_str()) {
        (Some(true), Some(v)) => format!("yes (holdback {v} on port {})", r["port"]),
        (Some(true), None) => format!("yes, but not holdback (port {})", r["port"]),
        _ => format!("no (port {})", r["port"]),
    };
    let names = |key: &str| rd["client"][key].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
    let configured: Vec<String> = names("routed").iter().map(|h| format!("{h}, proxy")).chain(names("hook_mode").iter().map(|h| format!("{h}, hook mode"))).collect();
    let client = if configured.is_empty() { "no".to_string() } else { format!("yes ({})", configured.join("; ")) };
    let t = &rd["traffic"];
    let traffic = match t["observed"] {
        Value::Bool(_) => format!("{} ({} requests redacted, {} hook events since the proxy started)", yes(&t["observed"]), t["redacted_requests"], t["hook_events"]),
        _ => "unknown (no running holdback of this version reported it)".to_string(),
    };
    lines.push(String::new());
    lines.push(format!("model ready        {model}"));
    lines.push(format!("proxy listening    {proxy}"));
    lines.push(format!("client configured  {client}"));
    lines.push(format!("traffic observed   {traffic}"));
    let limits: Vec<&str> = r["limits"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !limits.is_empty() {
        lines.push("limits:".into());
        lines.extend(limits.iter().map(|l| format!("    {l}")));
    }
    lines.push(format!("next: {}", r["next"].as_str().unwrap_or("")));
    lines.join("\n")
}

/// The model the proxy would run: whether it is ready, without downloading anything, and how to fetch it when it is
/// not downloaded yet.
struct ModelState {
    check: Check,
    name: Option<&'static str>,
    ready: bool,
    fetch: Option<String>,
}

fn model_state(var: impl Fn(&str) -> Option<String>, port: u16) -> ModelState {
    let model = match crate::models::named(&var("HOLDBACK_DETECTOR").unwrap_or_default()) {
        Ok(model) => model,
        Err(e) => {
            let check = Check::new("detector", Some(false), e.to_string(), "set HOLDBACK_DETECTOR=distilled or privacy-filter");
            return ModelState { check, name: None, ready: false, fetch: None };
        }
    };
    let state = |check, ready, fetch| ModelState { check, name: Some(model.name), ready, fetch };
    let cache = model.cache_dir();
    let fetch = format!(
        "`holdback serve --port {port}` downloads it once ({}) to {}; set HF_ENDPOINT to download from a Hugging Face mirror",
        model.size,
        cache.display()
    );
    match var(model.dir_var) {
        Some(dir) => match model.absent(Path::new(&dir)) {
            absent if !absent.is_empty() => state(
                Check::new(
                    "detector",
                    Some(false),
                    format!("{} is {dir}, missing {}", model.dir_var, absent.join(", ")),
                    format!("point {} at a complete copy, or unset it to use the download", model.dir_var),
                ),
                false,
                None,
            ),
            _ if model.pinned(Path::new(&dir)) => {
                state(Check::new("detector", Some(true), format!("the {} detector is in {dir} (from {}), pinned files verified", model.name, model.dir_var), ""), true, None)
            }
            _ => state(
                Check::new(
                    "detector",
                    None,
                    format!("{} is {dir}, which holds another version of the {} detector than this holdback pins", model.dir_var, model.name),
                    format!("unset {} to use the pinned model", model.dir_var),
                ),
                true,
                None,
            ),
        },
        None if model.cached() && model.pinned(&cache) => {
            state(Check::new("detector", Some(true), format!("the {} detector is in {}, pinned files verified", model.name, cache.display()), ""), true, None)
        }
        None if model.cached() => state(
            Check::new(
                "detector",
                Some(false),
                format!("the files in {} do not match the SHA-256 sums this holdback pins", cache.display()),
                format!("delete {} and download it again: {fetch}", cache.display()),
            ),
            false,
            None,
        ),
        None => state(Check::new("detector", None, format!("the {} detector is not downloaded yet", model.name), fetch.clone()), false, Some(fetch)),
    }
}

/// What answers on the proxy's port.
enum Proxy {
    Down,
    /// Another program, or one that does not answer as holdback: what holds the port and what to do.
    Foreign(String),
    /// A holdback serve of this version or another.
    Holdback(String),
}

/// "a", "a and b", "a, b and c" (or with "or").
fn spoken(items: &[&str], conj: &str) -> String {
    match items {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} {conj} {last}", rest.join(", ")),
    }
}

/// The facts behind the one next step that doctor names.
struct Facts<'a> {
    port: u16,
    model: &'a ModelState,
    proxy: &'a Proxy,
    service_installed: bool,
    clients: &'a Clients,
    /// The fix of the first other line that needs one.
    first_fix: Option<&'a str>,
    /// Requests redacted and hook events answered since the proxy started, from its status with the secret.
    traffic: Option<u64>,
}

/// The setup's state and one safe next command or action, the first that applies of: port in use, stale binary,
/// missing model, missing key, proxy down, another fix, custom gateway, nothing configured, ready.
fn next_step(f: &Facts) -> (&'static str, String) {
    let port = f.port;
    let c = f.clients;
    let configured: Vec<&str> = c.routed.iter().chain(c.hooked.iter()).copied().fold(vec![], |mut v, h| {
        if !v.contains(&h) {
            v.push(h);
        }
        v
    });
    let listening = matches!(f.proxy, Proxy::Holdback(v) if v == VERSION);
    if let Proxy::Foreign(why) = f.proxy {
        return ("port_in_use", why.clone());
    }
    if let Proxy::Holdback(v) = f.proxy
        && v != VERSION
    {
        let next = if older(VERSION, v) {
            format!("holdback serve on port {port} runs {v}, newer than this binary ({VERSION}): update this holdback, or run the newer one's `holdback doctor`")
        } else {
            let wait = if crate::upgrade::stays(v) { "" } else { "wait until no request has come for an hour, or " };
            let now = if f.service_installed {
                format!("restart the background service with this binary: `holdback service install --port {port}`")
            } else {
                format!("stop it (`kill $(lsof -tiTCP:{port} -sTCP:LISTEN)`), then start this one: `holdback serve --port {port}`")
            };
            format!("holdback serve on port {port} runs {v}, this binary is {VERSION}: {wait}{now}")
        };
        return ("stale_binary", next);
    }
    if matches!(f.proxy, Proxy::Down)
        && !configured.is_empty()
        && let Some(fetch) = &f.model.fetch
    {
        return ("missing_model", format!("The {} detector is not downloaded yet, and the proxy for {} needs it: {fetch}.", f.model.name.unwrap_or("selected"), spoken(&configured, "and")));
    }
    if let Some((harness, key)) = &c.missing_key {
        let running = if listening { "Proxy running. " } else { "" };
        return (
            "missing_key",
            format!("{running}{} needs an API key for proxy mode: set {key}, or switch it back with `holdback init --undo --harness {harness}`. {REVIEW_ONLY}", if *harness == "codex" { "Codex" } else { harness }),
        );
    }
    if matches!(f.proxy, Proxy::Down) && !c.routed.is_empty() {
        let start = if f.service_installed {
            format!("`holdback service install --port {port}` starts the background service again")
        } else {
            format!("start it with `holdback serve --port {port}` and keep it open, or with `holdback service install --port {port}` to start it at login")
        };
        return ("proxy_down", format!("{} send requests to port {port}, where no proxy runs, so they fail closed: {start}", spoken(&c.routed, "and")));
    }
    if let Some(fix) = f.first_fix {
        return ("needs_fix", fix.to_string());
    }
    if configured.is_empty() {
        if !c.custom.is_empty() {
            return ("custom_gateway", format!("holdback kept your own gateway ({}) and is not in front of it; {}", c.custom.join("; "), opt_in(port)));
        }
        return ("not_configured", "No client sends its requests through holdback yet. Preview the changes with `holdback init --dry-run`, then run `holdback init`".into());
    }
    let next = match f.traffic {
        None if matches!(f.proxy, Proxy::Down) => format!("Start a new session in {}; its first hook event starts the proxy.", spoken(&configured, "or")),
        None | Some(0) => format!("Start a new session in {}; `holdback status` then counts its requests. A session that was already open keeps its old settings.", spoken(&configured, "or")),
        Some(_) => "`holdback status` shows what was replaced; `holdback review --masked` lists the values by shape".into(),
    };
    ("ready", next)
}

pub async fn run_doctor(env: &Env, port: u16) -> Result<Value> {
    let mut checks = vec![];
    let exe = std::env::current_exe()?;
    checks.push(Check::new("binary", Some(true), format!("holdback {VERSION} at {}", exe.display()), ""));

    let on_path = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("holdback").is_file()));
    checks.push(if on_path {
        Check::new("path", Some(true), "the holdback command is on PATH", "")
    } else {
        Check::new("path", Some(false), "the holdback command is not on PATH", format!("add {} to PATH in your shell profile", exe.parent().unwrap().display()))
    });

    // Claude Code settings env over this shell's env.
    let claude_env = claude_settings(env, "env");
    let var = |k: &str| claude_env.get(k).and_then(Value::as_str).map(String::from).or_else(|| std::env::var(k).ok()).filter(|v| !v.is_empty());
    let model = model_state(var, port);
    checks.push(model.check.clone());
    if var("HOLDBACK_DETECTOR").is_none() && var(crate::models::PRIVACY_FILTER.dir_var).is_some() {
        checks.push(Check::new(
            "detector override",
            None,
            "HOLDBACK_MODEL_DIR is set, but the default detector is distilled",
            "set HOLDBACK_DETECTOR=privacy-filter to run the Privacy Filter",
        ));
    }

    let (harness_checks, clients) = inspect_harnesses(env, port, &claude_env);
    let proxy_required = !clients.routed.is_empty();
    let svc = crate::service::status(port).await;

    let status = crate::ask(port, "status").await;
    let proxy = match &status {
        Some(st) => Proxy::Holdback(st["version"].as_str().unwrap_or("older than 0.1.0").to_string()),
        None if crate::listening(port).await => Proxy::Foreign(crate::port_taken(port).await),
        None => Proxy::Down,
    };
    match &proxy {
        Proxy::Holdback(v) if v == VERSION => checks.push(Check::new(
            "proxy",
            Some(true),
            format!("running on port {port} with the {} detector", status.as_ref().and_then(|st| st["detector"].as_str()).unwrap_or("?")),
            "",
        )),
        Proxy::Holdback(v) => checks.push(Check::new(
            "proxy",
            Some(false),
            format!("running on port {port} as version {v}, this binary is {VERSION}"),
            if svc.installed { format!("holdback service install --port {port}") } else { format!("kill $(lsof -tiTCP:{port} -sTCP:LISTEN); holdback serve --port {port}") },
        )),
        Proxy::Foreign(why) => checks.push(Check::new("proxy", Some(false), format!("port {port} is in use by a program that does not answer as holdback"), why.clone())),
        Proxy::Down if proxy_required => checks.push(Check::new(
            "proxy",
            Some(false),
            format!("no proxy on port {port}, but one or more configured harnesses route through it and will fail closed"),
            format!("holdback service install --port {port}   (or: holdback serve --port {port})"),
        )),
        Proxy::Down => checks.push(Check::new("proxy", None, format!("no local proxy on port {port}; a session or `holdback run` starts it"), "")),
    }

    // Whether the server takes this holdback's secret, from the status with the secret, which also holds the counts
    // that the vault and traffic lines show. A server of another version is left alone: the line above says to
    // restart it.
    let mut counts = None;
    if matches!(&proxy, Proxy::Holdback(v) if v == VERSION) {
        match crate::send(port, "status", None).await {
            Some((r, Some(file))) if r.status().is_success() => {
                counts = r.bytes().await.ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                checks.push(Check::new("secret", Some(true), format!("holdback serve on port {port} takes the secret in {}", file.display()), ""))
            }
            Some((r, file)) if r.status() == reqwest::StatusCode::UNAUTHORIZED => {
                checks.push(Check::new("secret", Some(false), crate::refused(port, file.as_deref()), crate::REFUSED_FIX))
            }
            Some((r, _)) => checks.push(Check::new("secret", None, format!("holdback serve on port {port} answered the status with the secret with {}", r.status()), "")),
            None => {}
        }
    }
    let traffic = counts.as_ref().and_then(|st| Some((st["traffic"]["redacted_requests"].as_u64()?, st["traffic"]["hook_events"].as_u64()?)));

    if svc.installed || proxy_required {
        let svc_ok = if svc.active && svc.notes.is_empty() {
            Some(true)
        } else if !svc.notes.is_empty() {
            Some(false)
        } else {
            None
        };
        let detail = if svc.notes.is_empty() { format!("{} ({})", svc.status, svc.platform) } else { format!("{} ({}): {}", svc.status, svc.platform, svc.notes.join("; ")) };
        let fix = if svc_ok == Some(true) { String::new() } else { format!("holdback service install --port {port}") };
        checks.push(Check::new("service", svc_ok, detail, fix));
    }

    // Every holdback that can answer for this machine, against the version of the running server: a hook older
    // than the server has its tool calls denied.
    let server = status.as_ref().and_then(|st| st["version"].as_str());
    let found = installed_binaries(std::env::var_os("PATH").as_deref(), &hook_fallbacks(&home_dir()), env.detected().contains(&"claude"), crate::service::installed(port).and_then(|s| s.exe));
    checks.extend(binary_checks(found, server.unwrap_or(VERSION), server.map(|_| port)).await);

    checks.extend(harness_checks);

    let saved = |path: PathBuf| crate::vault::read_private(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    checks.extend(vault_checks(&saved(crate::store_file()), &saved(crate::lists_file()), counts.as_ref()));

    let ok = checks.iter().all(|c| c.ok != Some(false));
    let next_actions: Vec<String> = checks.iter().filter(|c| c.ok != Some(true) && !c.fix.is_empty()).map(|c| c.fix.clone()).collect();
    let (state, next) = next_step(&Facts {
        port,
        model: &model,
        proxy: &proxy,
        service_installed: svc.installed,
        clients: &clients,
        first_fix: checks.iter().find(|c| c.ok == Some(false) && !c.fix.is_empty()).map(|c| c.fix.as_str()),
        traffic: traffic.map(|(r, h)| r + h),
    });
    let (version, listening) = match &proxy {
        Proxy::Holdback(v) => (Some(v.as_str()), true),
        Proxy::Foreign(_) => (None, true),
        Proxy::Down => (None, false),
    };
    let readiness = json!({
        "model": {"ready": model.ready, "detector": model.name},
        "proxy": {"listening": listening, "holdback": version.is_some(), "version": version, "current": version == Some(VERSION)},
        "client": {"configured": !clients.routed.is_empty() || !clients.hooked.is_empty(), "routed": clients.routed, "hook_mode": clients.hooked, "custom_gateway": clients.custom},
        "traffic": {"observed": traffic.map(|(r, h)| r + h > 0), "redacted_requests": traffic.map(|t| t.0), "hook_events": traffic.map(|t| t.1)},
    });

    Ok(json!({
        "ok": ok,
        "version": VERSION,
        "binary": exe.display().to_string(),
        "port": port,
        "state": state,
        "next": next,
        "readiness": readiness,
        "checks": checks.iter().map(Check::to_json).collect::<Vec<_>>(),
        "next_actions": next_actions,
        "limits": limits(&env.detected()),
    }))
}

/// The `vault` line, and a note for a saved map that holdback 0.6 wrote or that holds values that restore in no
/// session. Counts only: those of the running server come from its status with the secret.
fn vault_checks(saved: &Value, lists: &Value, status: Option<&Value>) -> Vec<Check> {
    let counts = crate::vault::saved_counts(saved);
    let count = |key: &str| lists[key].as_array().map_or(0, |a| a.len());
    let detail = match status.and_then(|st| Some((st["active_values"].as_u64()?, st["retired_values"].as_u64()?))) {
        Some((active, retired)) => format!(" ({active} active for spreading, {retired} retired under today's rules)"),
        None => String::new(),
    };
    let kinds = crate::vault::kinds_kept(lists);
    let through = if kinds.is_empty() { String::new() } else { format!("; let through as you set it: {}", kinds.join(", ")) };
    let mut checks = vec![Check::new(
        "vault",
        Some(true),
        format!("hook mode saved {} values for {} sessions{detail}; keep {}, always replace {}{through}", counts.values, counts.sessions, count("keep"), count("replace")),
        "",
    )];
    let up = &counts.upgrade;
    if up.any() {
        checks.push(Check::new(
            "vault",
            None,
            format!(
                "values.json is from holdback 0.6. The next start of holdback serve removes the values that proxy requests added ({}), keeps each value that names a hook session for that session ({}), and keeps the values that name no session ({}), which restore in no session",
                up.removed, up.scoped, up.unscoped
            ),
            "",
        ));
    } else if counts.nowhere > 0 {
        checks.push(Check::new("vault", None, format!("saved values that restore in no session: {}", counts.nowhere), "holdback prune"));
    }
    checks
}

/// Where the Claude Code plugin's hook scripts look for `holdback` when it is not on the hook's PATH, in their order.
fn hook_fallbacks(home: &Path) -> [PathBuf; 2] {
    let cargo = std::env::var_os("CARGO_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".cargo"));
    [home.join(".local/bin/holdback"), cargo.join("bin/holdback")]
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// Each `holdback` binary that can run on this machine, once, with what runs it: those on `path` in order, the one
/// that the Claude Code plugin's hooks run with this PATH and the one they run where holdback is not on PATH (when
/// `hooks`), and the one that the background service runs.
fn installed_binaries(path: Option<&std::ffi::OsStr>, fallbacks: &[PathBuf], hooks: bool, service: Option<PathBuf>) -> Vec<(PathBuf, Vec<&'static str>)> {
    let mut on_path: Vec<PathBuf> = vec![];
    for file in path.into_iter().flat_map(std::env::split_paths).map(|dir| dir.join("holdback")) {
        if is_executable(&file) && !on_path.iter().any(|f| same_file(f, &file)) {
            on_path.push(file);
        }
    }
    let mut found: Vec<(PathBuf, Vec<&'static str>)> = vec![];
    let mut add = |file: &Path, role: &'static str| match found.iter_mut().find(|(f, _)| same_file(f, file)) {
        Some((_, roles)) => roles.push(role),
        None => found.push((file.to_path_buf(), vec![role])),
    };
    for (i, file) in on_path.iter().enumerate() {
        add(file, if i == 0 { "first on PATH" } else { "also on PATH" });
    }
    if hooks {
        let fallback = fallbacks.iter().find(|f| is_executable(f));
        match (on_path.first(), fallback) {
            (Some(first), Some(other)) if !same_file(first, other) => {
                add(first, "run by the Claude Code plugin's hooks");
                add(other, "run by the Claude Code plugin's hooks where holdback is not on PATH");
            }
            (Some(file), _) | (None, Some(file)) => add(file, "run by the Claude Code plugin's hooks"),
            (None, None) => {}
        }
    }
    if let Some(file) = service {
        add(&file, "run by the background service");
    }
    found
}

/// The version that `holdback --version` prints for `file`; this binary's own without running it.
async fn version_of(file: &Path) -> Option<String> {
    if std::env::current_exe().is_ok_and(|exe| same_file(&exe, file)) {
        return Some(VERSION.to_string());
    }
    let run = tokio::process::Command::new(file).arg("--version").stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true).output();
    let out = tokio::time::timeout(std::time::Duration::from_secs(5), run).await.ok()?.ok()?;
    String::from_utf8_lossy(&out.stdout).trim().strip_prefix("holdback ").map(str::to_string)
}

/// One line per binary from `installed_binaries`: its version and what runs it. A binary whose version differs from
/// `reference`, that of the `holdback serve` on `server` or, with none running, of this binary, needs a fix.
async fn binary_checks(found: Vec<(PathBuf, Vec<&'static str>)>, reference: &str, server: Option<u16>) -> Vec<Check> {
    let against = server.map_or("this holdback".to_string(), |port| format!("holdback serve on port {port}"));
    let mut checks = vec![];
    for (path, roles) in found {
        let (file, roles) = (path.display(), roles.join(", "));
        checks.push(match version_of(&path).await {
            None => Check::new("installed", None, format!("{file}: {roles}; it printed no holdback version"), ""),
            Some(v) if v == reference => Check::new("installed", Some(true), format!("holdback {v} at {file}: {roles}"), ""),
            Some(v) => {
                let fix = match server {
                    _ if older(&v, reference) => format!("update it to {reference}, or remove it"),
                    Some(_) => format!("restart holdback serve so that it runs {v}"),
                    None => format!("update this holdback to {v}"),
                };
                Check::new("installed", Some(false), format!("holdback {v} at {file}: {roles}; {against} is {reference}"), fix)
            }
        });
    }
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Doctor finds each holdback once: those on PATH in order, the one the plugin's hooks run with this PATH and
    /// where holdback is not on PATH, and the service's, with their versions. It flags each one whose version
    /// differs from the running server's and names no fix for the others.
    #[cfg(unix)]
    #[tokio::test]
    async fn doctor_flags_every_holdback_of_another_version() {
        let (root, _) = temp_env("binaries");
        let fake = |dir: &str, version: &str| {
            let file = root.join(dir).join("holdback");
            crate::tests::script(&file, &format!("echo holdback {version}"));
            file
        };
        let (cargo, brew, local) = (fake("cargo/bin", "0.6.2"), fake("brew/bin", "0.7.0"), fake("local/bin", "0.7.0"));
        std::fs::create_dir_all(root.join("link")).unwrap();
        std::os::unix::fs::symlink(&local, root.join("link/holdback")).unwrap();
        let path = std::env::join_paths(["cargo/bin", "empty", "brew/bin", "cargo/bin", "link"].map(|d| root.join(d))).unwrap();

        let found = installed_binaries(Some(&path), &[local.clone(), cargo.clone()], true, Some(local.clone()));
        let roles: Vec<(&Path, Vec<&str>)> = found.iter().map(|(f, r)| (f.as_path(), r.clone())).collect();
        assert_eq!(roles, [
            (cargo.as_path(), vec!["first on PATH", "run by the Claude Code plugin's hooks"]),
            (brew.as_path(), vec!["also on PATH"]),
            (root.join("link/holdback").as_path(), vec!["also on PATH", "run by the Claude Code plugin's hooks where holdback is not on PATH", "run by the background service"]),
        ]);

        let checks = binary_checks(found, "0.7.0", Some(18787)).await;
        let lines: Vec<(Option<bool>, &str)> = checks.iter().map(|c| (c.ok, c.fix.as_str())).collect();
        assert_eq!(lines, [(Some(false), "update it to 0.7.0, or remove it"), (Some(true), ""), (Some(true), "")]);
        assert!(checks[0].detail.starts_with("holdback 0.6.2 at ") && checks[0].detail.ends_with("; holdback serve on port 18787 is 0.7.0"), "{}", checks[0].detail);

        // with no holdback on PATH, the hooks run the first fallback that exists
        let found = installed_binaries(None, &[root.join("none/holdback"), cargo.clone()], true, None);
        assert_eq!(found, [(cargo.clone(), vec!["run by the Claude Code plugin's hooks"])]);
        let checks = binary_checks(found, "0.6.2", None).await;
        assert_eq!((checks[0].ok, checks[0].detail.ends_with("plugin's hooks")), (Some(true), true), "{}", checks[0].detail);
        std::fs::remove_dir_all(root).ok();
    }

    /// The doctor counts the saved values and the sessions they restore in, explains a map from holdback 0.6, and
    /// suggests `holdback prune` for values that restore in no session. It names no value.
    #[test]
    fn doctor_reports_saved_values_that_restore_nowhere() {
        let ph = |n: u32| format!("[SECRET_{n}]");
        let current = json!({"values": {(ph(601)): "HookOrchidMarker", (ph(602)): "PlainOrchidMarker", (ph(603)): "OtherOrchidMarker"},
            "meta": {(ph(601)): {"sessions": ["sess-a", "sess-b"]}, (ph(602)): {"sessions": []}, (ph(603)): {"sessions": ["sess-b"]}}});
        let checks = vault_checks(&current, &json!({"keep": ["x"], "replace": []}), None);
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[0].detail, "hook mode saved 3 values for 2 sessions; keep 1, always replace 0");
        let lists = json!({"keep_kinds": ["private_person", "private_address"]});
        assert_eq!(vault_checks(&Value::Null, &lists, None)[0].detail, "hook mode saved 0 values for 0 sessions; keep 0, always replace 0; let through as you set it: private_person, private_address");
        assert_eq!((checks[1].ok, checks[1].detail.as_str(), checks[1].fix.as_str()), (None, "saved values that restore in no session: 1", "holdback prune"));

        let old = json!({"values": {(ph(601)): "HookOrchidMarker", (ph(602)): "ProxyOrchidMarker", (ph(603)): "PlainOrchidMarker"},
            "meta": {(ph(601)): {"session": "sess-a"}, (ph(602)): {"session": "proxy:anthropic:0a1b"}}});
        let checks = vault_checks(&old, &Value::Null, None);
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[0].detail, "hook mode saved 2 values for 1 sessions; keep 0, always replace 0");
        assert_eq!(checks[1].ok, None);
        assert!(checks[1].detail.contains("proxy requests added (1), keeps each value that names a hook session for that session (1), and keeps the values that name no session (1)"), "{}", checks[1].detail);
        assert!(checks.iter().all(|c| !c.detail.contains("OrchidMarker") && !c.detail.contains("SECRET_")));

        let none = vault_checks(&Value::Null, &Value::Null, None);
        assert_eq!(none.len(), 1);
        assert_eq!(none[0].detail, "hook mode saved 0 values for 0 sessions; keep 0, always replace 0");
    }

    /// M3-16: the vault line shows the running server's counts from its status with the secret, and none from the
    /// status without it.
    #[test]
    fn doctor_reads_counts_from_the_status_with_the_secret() {
        let public = json!({"version": VERSION, "detector": "distilled"});
        let full = json!({"version": VERSION, "detector": "distilled", "active_values": 3, "retired_values": 1});
        assert_eq!(vault_checks(&Value::Null, &Value::Null, Some(&public))[0].detail, "hook mode saved 0 values for 0 sessions; keep 0, always replace 0");
        assert_eq!(
            vault_checks(&Value::Null, &Value::Null, Some(&full))[0].detail,
            "hook mode saved 0 values for 0 sessions (3 active for spreading, 1 retired under today's rules); keep 0, always replace 0"
        );
    }

    fn temp_env(label: &str) -> (PathBuf, Env) {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("hb-setup-test-{label}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let env = Env {
            cwd: root.clone(),
            claude_dir: root.join(".claude"),
            codex_dir: root.join(".codex"),
            opencode_dir: root.join(".config/opencode"),
            dsh_dir: root.join(".dsh"),
            claude_bin: None,
            codex_bin: None,
            opencode_bin: None,
            dsh_bin: None,
            antigravity_present: false,
            set_vars: BTreeSet::new(),
        };
        (root, env)
    }

    #[test]
    fn codex_init_preserves_top_level_and_0600_and_handles_port_update() {
        let (root, mut env) = temp_env("codex");
        env.set_vars.insert(CODEX_KEY_ENV.into());
        std::fs::create_dir_all(&env.codex_dir).unwrap();
        let cfg_path = env.codex_dir.join("config.toml");
        std::fs::write(&cfg_path, "# user comment\n[mcp_servers.demo]\ncommand = \"demo\"\n").unwrap();

        let p1 = init_codex(&env, 18787, false).unwrap();
        assert_eq!(p1.status, "added");
        assert!(p1.needs_proxy);
        let text = std::fs::read_to_string(&cfg_path).unwrap();
        let parsed: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(parsed["model_provider"].as_str(), Some("holdback"));
        assert_eq!(
            parsed["model_providers"]["holdback"]["base_url"].as_str(),
            Some("http://127.0.0.1:18787/openai/v1")
        );
        assert!(text.contains("# user comment"));

        // Idempotent second run
        let p2 = init_codex(&env, 18787, false).unwrap();
        assert_eq!(p2.status, "already");

        // Port update rewrites holdback URL without clobbering comments
        let p3 = init_codex(&env, 19787, false).unwrap();
        assert_eq!(p3.status, "updated");
        let parsed3: toml::Table = toml::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(
            parsed3["model_providers"]["holdback"]["base_url"].as_str(),
            Some("http://127.0.0.1:19787/openai/v1")
        );

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn codex_init_creates_0600_and_does_not_clobber_custom_or_inline_toml() {
        let (root, mut env) = temp_env("codex-safe");
        env.set_vars.insert(CODEX_KEY_ENV.into());
        let p = init_codex(&env, 18787, false).unwrap();
        assert_eq!(p.status, "added");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(env.codex_dir.join("config.toml")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Custom model_provider is preserved
        std::fs::write(env.codex_dir.join("config.toml"), "model_provider = \"bailian\"\n").unwrap();
        let p_custom = init_codex(&env, 18787, false).unwrap();
        assert_eq!(p_custom.status, "manual");
        assert!(std::fs::read_to_string(env.codex_dir.join("config.toml")).unwrap().contains("bailian"));

        // Inline model_providers table falls back to manual without corrupting file
        std::fs::write(env.codex_dir.join("config.toml"), "model_providers = { other = { base_url = \"https://example.com\" } }\n").unwrap();
        let p_inline = init_codex(&env, 18787, false).unwrap();
        assert_eq!(p_inline.status, "manual");

        // TOML diagnostics can include the entire offending line, even in a dry run.
        let invalid = "api_key = 'synthetic-invalid-setting\n";
        std::fs::write(env.codex_dir.join("config.toml"), invalid).unwrap();
        let plan = init_codex(&env, 18787, true).unwrap();
        assert_eq!(plan.status, "manual");
        assert!(!plan.to_json(true).to_string().contains("synthetic-invalid-setting"));
        assert_eq!(std::fs::read_to_string(env.codex_dir.join("config.toml")).unwrap(), invalid);

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn codex_without_key_is_left_alone_and_doctor_flags_a_routed_one() {
        let (root, mut env) = temp_env("codex-nokey");
        std::fs::create_dir_all(&env.codex_dir).unwrap();
        let cfg_path = env.codex_dir.join("config.toml");
        let original = "model = \"gpt-5\"\n";
        std::fs::write(&cfg_path, original).unwrap();

        // A ChatGPT sign-in cannot go through holdback, so without the key init changes nothing.
        let p = init_codex(&env, 18787, false).unwrap();
        assert_eq!(p.status, "manual");
        assert!(!p.needs_proxy);
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), original);

        // Routed while the key was set, then the key went away: Codex cannot start, and doctor says so.
        env.set_vars.insert(CODEX_KEY_ENV.into());
        assert_eq!(init_codex(&env, 18787, false).unwrap().status, "added");
        env.set_vars.clear();
        let (checks, clients) = inspect_harnesses(&env, 18787, &serde_json::Map::new());
        assert!(!clients.routed.is_empty());
        assert!(checks.iter().any(|c| c.name == "harness codex" && c.ok == Some(false) && c.detail.contains(CODEX_KEY_ENV)));

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn opencode_init_handles_v2_v1_jsonc_and_custom_gateway() {
        let (root, env) = temp_env("opencode");
        // Fresh v2 layout
        let p1 = init_opencode(&env, 18787, false).unwrap();
        assert_eq!(p1.status, "added");
        assert!(p1.needs_proxy);
        let cfg: Value = serde_json::from_str(&std::fs::read_to_string(env.opencode_dir.join("opencode.json")).unwrap()).unwrap();
        assert_eq!(cfg["providers"]["anthropic"]["settings"]["baseURL"], "http://127.0.0.1:18787/anthropic/v1");
        assert_eq!(cfg["providers"]["openai"]["settings"]["baseURL"], "http://127.0.0.1:18787/openai/v1");
        assert_eq!(cfg["providers"]["deepseek"]["settings"]["baseURL"], "http://127.0.0.1:18787/deepseek/v1");

        // Idempotent
        assert_eq!(init_opencode(&env, 18787, false).unwrap().status, "already");

        // Custom baseURL for openai is kept while others update port
        let mut custom = cfg.clone();
        custom["providers"]["openai"]["settings"]["baseURL"] = json!("https://corp-gateway.example/v1");
        std::fs::write(env.opencode_dir.join("opencode.json"), serde_json::to_string_pretty(&custom).unwrap()).unwrap();
        let p2 = init_opencode(&env, 19787, false).unwrap();
        assert_eq!(p2.status, "updated");
        let after: Value = serde_json::from_str(&std::fs::read_to_string(env.opencode_dir.join("opencode.json")).unwrap()).unwrap();
        assert_eq!(after["providers"]["openai"]["settings"]["baseURL"], "https://corp-gateway.example/v1");
        assert_eq!(after["providers"]["anthropic"]["settings"]["baseURL"], "http://127.0.0.1:19787/anthropic/v1");

        // jsonc only -> manual
        std::fs::remove_file(env.opencode_dir.join("opencode.json")).unwrap();
        std::fs::write(env.opencode_dir.join("opencode.jsonc"), "// keep comment\n{}\n").unwrap();
        assert_eq!(init_opencode(&env, 18787, false).unwrap().status, "manual");

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn dsh_init_appends_updates_and_respects_custom_url() {
        let (root, env) = temp_env("dsh");
        std::fs::create_dir_all(&env.dsh_dir).unwrap();
        let patch = env.dsh_dir.join("cordis.patch.yml");
        std::fs::write(&patch, "- insert:\n    - id: mcp-vidx\n      name: '@deepseek-ai/dsh-mcp-client'\n").unwrap();

        let p1 = init_dsh(&env, 18787, false).unwrap();
        assert_eq!(p1.status, "added");
        assert!(p1.needs_proxy);
        let text = std::fs::read_to_string(&patch).unwrap();
        assert!(text.contains("id: mcp-vidx"));
        assert!(text.contains("id: llm-deepseek"));
        assert!(text.contains("http://127.0.0.1:18787/deepseek-anthropic"));

        // Idempotent
        assert_eq!(init_dsh(&env, 18787, false).unwrap().status, "already");

        // Port update
        let p2 = init_dsh(&env, 19787, false).unwrap();
        assert_eq!(p2.status, "updated");
        assert!(std::fs::read_to_string(&patch).unwrap().contains("http://127.0.0.1:19787/deepseek-anthropic"));

        // Custom URL untouched
        std::fs::write(&patch, "- id: llm-deepseek\n  config:\n    baseURL: \"https://custom.example/anthropic\"\n").unwrap();
        let p3 = init_dsh(&env, 18787, false).unwrap();
        assert_eq!(p3.status, "manual");
        assert!(std::fs::read_to_string(&patch).unwrap().contains("https://custom.example/anthropic"));

        std::fs::remove_dir_all(root).ok();
    }

    fn read_value(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn claude_undo_takes_out_hook_mode_and_holdback_routing_only() {
        let (root, env) = temp_env("claude-undo");
        std::fs::create_dir_all(&env.claude_dir).unwrap();
        let path = env.claude_dir.join("settings.json");
        let original = json!({"model": "opus", "env": {"FOO": "1"}});
        std::fs::write(&path, serde_json::to_string_pretty(&original).unwrap()).unwrap();
        init_claude(&env, 18787, true, false).unwrap();
        assert_eq!(read_value(&path)["env"]["HOLDBACK_HOOKS"], "1");

        assert_eq!(undo_claude(&env, 18787, false).unwrap().status, "removed");
        assert_eq!(read_value(&path), original);
        assert_eq!(undo_claude(&env, 18787, false).unwrap().status, "off");

        // A gateway the user set is not holdback's to remove; an env left empty goes away.
        std::fs::write(&path, r#"{"env": {"HOLDBACK_HOOKS": "1", "ANTHROPIC_BASE_URL": "https://gateway.example"}}"#).unwrap();
        undo_claude(&env, 18787, false).unwrap();
        assert_eq!(read_value(&path), json!({"env": {"ANTHROPIC_BASE_URL": "https://gateway.example"}}));
        std::fs::write(&path, r#"{"env": {"HOLDBACK_HOOKS": "1"}}"#).unwrap();
        undo_claude(&env, 18787, false).unwrap();
        assert_eq!(read_value(&path), json!({}));

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn codex_undo_restores_the_file_init_found() {
        let (root, mut env) = temp_env("codex-undo");
        env.set_vars.insert(CODEX_KEY_ENV.into());
        std::fs::create_dir_all(&env.codex_dir).unwrap();
        let cfg_path = env.codex_dir.join("config.toml");
        let original = "# user comment\n[mcp_servers.demo]\ncommand = \"demo\"\n";
        std::fs::write(&cfg_path, original).unwrap();
        assert_eq!(init_codex(&env, 18787, false).unwrap().status, "added");

        let dry = undo_codex(&env, 18787, true).unwrap();
        assert_eq!(dry.to_json(true)["status"], "would remove");
        assert_ne!(std::fs::read_to_string(&cfg_path).unwrap(), original);

        let p = undo_codex(&env, 18787, false).unwrap();
        assert_eq!(p.status, "removed");
        assert!(!p.needs_proxy);
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), original);
        assert_eq!(undo_codex(&env, 18787, false).unwrap().status, "off");

        // top-level keys only, with and without a blank line at the end; a file without a final line break gets one
        for (original, restored) in [("# mine\nmodel = \"gpt-5\"\n", None), ("model = \"gpt-5\"\n\n", None), ("model = \"gpt-5\"", Some("model = \"gpt-5\"\n"))] {
            std::fs::write(&cfg_path, original).unwrap();
            assert_eq!(init_codex(&env, 18787, false).unwrap().status, "added");
            assert_eq!(undo_codex(&env, 18787, false).unwrap().status, "removed");
            assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), restored.unwrap_or(original), "{original:?}");
        }

        // A file init created is empty again; a custom provider is not holdback's to remove.
        std::fs::remove_file(&cfg_path).unwrap();
        init_codex(&env, 18787, false).unwrap();
        undo_codex(&env, 18787, false).unwrap();
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), "");
        std::fs::write(&cfg_path, "model_provider = \"bailian\"\n").unwrap();
        assert_eq!(undo_codex(&env, 18787, false).unwrap().status, "off");
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), "model_provider = \"bailian\"\n");

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn codex_undo_preserves_explicit_defaults_and_later_edits() {
        let (root, mut env) = temp_env("codex-later-edits");
        env.set_vars.insert(CODEX_KEY_ENV.into());
        std::fs::create_dir_all(&env.codex_dir).unwrap();
        let path = env.codex_dir.join("config.toml");
        let original = "model_provider  = 'openai'  # my default\nmodel = \"fixture\"\n";
        std::fs::write(&path, original).unwrap();
        init_codex(&env, 18787, false).unwrap();
        let mut text = std::fs::read_to_string(&path).unwrap().replace("/openai/v1\"\n", "/openai/v1\"  # keep this\n");
        let extra = "# comment for the next table\n[mcp_servers.demo]\ncommand = 'fixture'\n";
        text.push_str(extra);
        std::fs::write(&path, text).unwrap();
        init_codex(&env, 18788, false).unwrap();
        assert_eq!(undo_codex(&env, 18788, false).unwrap().status, "removed");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{original}# keep this\n{extra}"));

        init_codex(&env, 18787, false).unwrap();
        let edited = std::fs::read_to_string(&path).unwrap()
            + "request_max_retries = 3\n[model_providers.holdback.http_headers]\nX-Test = 'fixture'\n";
        std::fs::write(&path, &edited).unwrap();
        undo_codex(&env, 18787, true).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        assert_eq!(undo_codex(&env, 18787, false).unwrap().status, "removed");
        let parsed: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed["model_provider"].as_str(), Some("openai"));
        assert_eq!(parsed["model_providers"]["holdback"]["request_max_retries"].as_integer(), Some(3));
        assert_eq!(parsed["model_providers"]["holdback"]["http_headers"]["X-Test"].as_str(), Some("fixture"));
        assert_eq!(undo_codex(&env, 18787, false).unwrap().status, "off");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opencode_undo_removes_only_holdback_urls() {
        let (root, env) = temp_env("opencode-undo");
        std::fs::create_dir_all(&env.opencode_dir).unwrap();
        let path = env.opencode_dir.join("opencode.json");
        let original = json!({
            "$schema": "https://opencode.ai/config.json",
            "providers": {"openai": {"settings": {"baseURL": "https://corp-gateway.example/v1"}}}
        });
        std::fs::write(&path, serde_json::to_string_pretty(&original).unwrap()).unwrap();
        assert_eq!(init_opencode(&env, 18787, false).unwrap().status, "added");

        assert_eq!(undo_opencode(&env, 18787, false).unwrap().status, "removed");
        assert_eq!(read_value(&path), original);
        assert_eq!(undo_opencode(&env, 18787, false).unwrap().status, "off");

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn dsh_undo_restores_the_list_and_leaves_an_extended_entry_alone() {
        let (root, env) = temp_env("dsh-undo");
        std::fs::create_dir_all(&env.dsh_dir).unwrap();
        let patch = env.dsh_dir.join("cordis.patch.yml");
        // dsh refuses a patch file that is not a list, so `[]` must come back as `[]`.
        for original in ["- insert:\n    - id: mcp-vidx\n      name: '@deepseek-ai/dsh-mcp-client'\n", "[]\n"] {
            std::fs::write(&patch, original).unwrap();
            assert_eq!(init_dsh(&env, 18787, false).unwrap().status, "added");
            assert_eq!(undo_dsh(&env, 18787, false).unwrap().status, "removed");
            assert_eq!(std::fs::read_to_string(&patch).unwrap(), original);
        }

        let extended = "- id: llm-deepseek\n  config:\n    baseURL: \"http://127.0.0.1:18787/deepseek-anthropic\"\n    model: deepseek-chat\n";
        std::fs::write(&patch, extended).unwrap();
        let p = undo_dsh(&env, 18787, false).unwrap();
        assert_eq!(p.status, "manual");
        assert!(p.needs_proxy);
        assert_eq!(std::fs::read_to_string(&patch).unwrap(), extended);

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn safe_write_preserves_symlinks_and_creates_backup() {
        let (root, _) = temp_env("symlink");
        let real = root.join("dotfiles/opencode.json");
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, "{}\n").unwrap();
        let link = root.join("opencode.json");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let changed = safe_write(&link, "{\"ok\":true}\n", 0o644).unwrap();
        assert!(changed);
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "{\"ok\":true}\n");
        let has_backup = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().starts_with("opencode.json.before-holdback-"));
        assert!(has_backup);

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn antigravity_is_honestly_unsupported_and_doctor_fails_when_proxy_harness_has_no_proxy() {
        let (root, mut env) = temp_env("ag-doc");
        env.antigravity_present = true;
        let ag = init_antigravity();
        assert_eq!(ag.status, "unsupported");
        assert!(!ag.needs_proxy);

        // Configure dsh to point to dead port 19999 -> inspect_harnesses must require proxy
        let _ = init_dsh(&env, 19999, false).unwrap();
        let (checks, clients) = inspect_harnesses(&env, 19999, &serde_json::Map::new());
        assert!(!clients.routed.is_empty());
        assert!(checks.iter().any(|c| c.name == "harness dsh" && c.ok == Some(true)));
        assert!(checks.iter().any(|c| c.name == "harness antigravity" && c.ok.is_none()));

        std::fs::remove_dir_all(root).ok();
    }

    // ---- Setup states, each in a child process with a scratch HOME (see `run_setup_child`) ----

    /// Runs the ignored child test `name` with HOME in a fresh scratch folder whose `bin`, the only folder on PATH,
    /// holds a stand-in `holdback` of this version, HOLDBACK_NO_SERVICE_CTL=1 so the service manager is left alone,
    /// and HF_ENDPOINT at a closed local port so that a download, which none of these tests may start, fails at once.
    fn run_setup_child(name: &str) {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let home = std::env::temp_dir().join(format!("hb-setup-child-{}-{nanos}", std::process::id()));
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("holdback");
        std::fs::write(&fake, format!("#!/bin/sh\necho holdback {VERSION}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cache = crate::models::DISTILLED.cache_dir();
        let vars = [
            ("PATH", bin.to_str().unwrap()),
            ("HOLDBACK_NO_SERVICE_CTL", "1"),
            ("HF_ENDPOINT", "http://127.0.0.1:9"),
            ("HOLDBACK_TEST_CACHE", cache.to_str().unwrap()),
        ];
        crate::tests::run_child_in(name, &home, &vars);
    }

    /// The child's Env: every client folder under its scratch HOME, no client binary, no key.
    fn child_env() -> (PathBuf, Env) {
        crate::tests::in_child();
        let home = home_dir();
        assert!(home.starts_with(std::env::temp_dir()), "{}", home.display());
        let env = Env {
            cwd: home.clone(),
            claude_dir: home.join(".claude"),
            codex_dir: home.join(".codex"),
            opencode_dir: home.join(".config/opencode"),
            dsh_dir: home.join(".dsh"),
            claude_bin: None,
            codex_bin: None,
            opencode_bin: None,
            dsh_bin: None,
            antigravity_present: false,
            set_vars: BTreeSet::new(),
        };
        (home, env)
    }

    /// Makes the pinned distilled model visible in the child's cache, read-only, by a link to the parent's.
    fn link_model(home: &Path) {
        let cache = PathBuf::from(std::env::var("HOLDBACK_TEST_CACHE").unwrap());
        assert!(crate::models::DISTILLED.pinned(&cache), "the tests need the pinned distilled model in {}", cache.display());
        let dir = home.join(".cache/holdback");
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&cache, dir.join("holdback-student")).unwrap();
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    /// A stand-in `holdback serve` of `version` on a free port, whose status with the secret reports `traffic`. The
    /// secret file it would have written is in the child's state folder.
    async fn stand_in(version: &'static str, traffic: Value) -> u16 {
        let status = move |headers: axum::http::HeaderMap| {
            let traffic = traffic.clone();
            async move {
                axum::Json(if headers.contains_key(crate::server::SECRET_HEADER) {
                    json!({"version": version, "detector": "distilled", "active_values": 0, "retired_values": 0, "traffic": traffic})
                } else {
                    json!({"version": version, "detector": "distilled"})
                })
            }
        };
        let app = axum::Router::new().route("/_holdback/status", axum::routing::get(status));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        crate::vault::write_private(&crate::server::secret_file(&crate::state_dir(), port), b"synthetic-secret-for-a-stand-in").unwrap();
        port
    }

    /// A program that is not holdback on a free port: it takes each connection and closes it.
    fn foreign_program() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                drop(conn);
            }
        });
        port
    }

    fn route_opencode(env: &Env, port: u16) {
        assert_eq!(init_opencode(env, port, false).unwrap().status, "added");
    }

    fn state_and_next(report: &Value) -> (&str, &str) {
        (report["state"].as_str().unwrap(), report["next"].as_str().unwrap())
    }

    /// Each of the six setup states gets its own next step from doctor; serve names an occupied port.
    #[test]
    fn doctor_names_one_next_step_for_each_setup_state() {
        for name in ["success", "missing_key", "occupied_port", "stale_binary", "missing_model", "custom_gateway"] {
            run_setup_child(&format!("setup::tests::child_state_{name}"));
        }
    }

    /// Ready: the pinned model verified, this version of holdback on the port, a client routed to it. Traffic is a
    /// separate fact: a listening proxy with no request is ready but has observed nothing.
    #[tokio::test]
    #[ignore = "run by doctor_names_one_next_step_for_each_setup_state"]
    async fn child_state_success() {
        let (home, env) = child_env();
        link_model(&home);
        for (traffic, observed) in [(json!({"redacted_requests": 2, "hook_events": 1}), true), (json!({"redacted_requests": 0, "hook_events": 0}), false)] {
            let port = stand_in(VERSION, traffic).await;
            route_opencode(&env, port);
            let r = run_doctor(&env, port).await.unwrap();
            assert_eq!(r["ok"], true, "{r:#}");
            let rd = &r["readiness"];
            assert_eq!(rd["model"], json!({"ready": true, "detector": "distilled"}));
            assert_eq!(rd["proxy"], json!({"listening": true, "holdback": true, "version": VERSION, "current": true}));
            assert_eq!(rd["client"]["configured"], true);
            assert_eq!(rd["client"]["routed"], json!(["opencode"]));
            assert_eq!(rd["traffic"]["observed"], observed);
            let (state, next) = state_and_next(&r);
            assert_eq!(state, "ready");
            if observed {
                assert!(next.contains("`holdback status`"), "{next}");
            } else {
                assert!(next.starts_with("Start a new session in opencode"), "{next}");
            }
            let text = format_doctor_report(&r);
            for line in ["model ready        yes (distilled detector)", "proxy listening    yes (holdback", "client configured  yes (opencode, proxy)", "traffic observed   "] {
                assert!(text.contains(line), "{line}\n{text}");
            }
            assert!(text.ends_with(&format!("next: {next}")), "{text}");
            std::fs::remove_dir_all(&env.opencode_dir).unwrap();
        }
    }

    /// Codex routed through a running proxy without its key: doctor says the proxy runs, that Codex needs the key,
    /// and that a ChatGPT sign-in gets review only, which protects no request. Init leaves Codex alone without it.
    #[tokio::test]
    #[ignore = "run by doctor_names_one_next_step_for_each_setup_state"]
    async fn child_state_missing_key() {
        let (_, mut env) = child_env();
        std::fs::create_dir_all(&env.codex_dir).unwrap();
        let config = env.codex_dir.join("config.toml");
        std::fs::write(&config, "model = \"gpt-5\"\n").unwrap();
        let p = init_codex(&env, free_port(), false).unwrap();
        assert_eq!(p.status, "manual");
        assert!(p.notes[0].contains(&codex_needs_key(CODEX_KEY_ENV)), "{:?}", p.notes);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "model = \"gpt-5\"\n");
        let r = run_doctor(&env, free_port()).await.unwrap();
        assert!(r["checks"].as_array().unwrap().iter().any(|c| c["name"] == "harness codex" && c["fix"].as_str().unwrap().contains("holdback watch")), "{r:#}");

        let port = stand_in(VERSION, json!({"redacted_requests": 0, "hook_events": 0})).await;
        env.set_vars.insert(CODEX_KEY_ENV.into());
        assert_eq!(init_codex(&env, port, false).unwrap().status, "added");
        env.set_vars.clear();
        let r = run_doctor(&env, port).await.unwrap();
        let (state, next) = state_and_next(&r);
        assert_eq!(state, "missing_key");
        assert!(next.starts_with("Proxy running. Codex needs an API key for proxy mode: set OPENAI_API_KEY"), "{next}");
        assert!(next.contains("`holdback init --undo --harness codex`") && next.contains("use `holdback watch` to review a session"), "{next}");
        assert!(next.contains("does not protect requests"), "{next}");
        assert_eq!(r["readiness"]["client"]["routed"], json!(["codex"]));
    }

    /// Another program on the port: serve stops before it loads the model, names the port, the program's finder and
    /// a free port; doctor reports the port as listening but not holdback. A holdback already there is named as such.
    #[tokio::test]
    #[ignore = "run by doctor_names_one_next_step_for_each_setup_state"]
    async fn child_state_occupied_port() {
        let (home, env) = child_env();
        let port = foreign_program();
        let err = crate::serve(port, false).await.unwrap_err().to_string();
        assert!(err.starts_with(&format!("port {port} is in use by another program")), "{err}");
        assert!(err.contains(&format!("lsof -nP -iTCP:{port} -sTCP:LISTEN")) && err.contains("`holdback serve --port ") && err.contains("`holdback init --port "), "{err}");
        assert!(!home.join(".cache").exists(), "serve began to load the model");

        route_opencode(&env, port);
        let r = run_doctor(&env, port).await.unwrap();
        assert_eq!(r["ok"], false);
        let (state, next) = state_and_next(&r);
        assert_eq!(state, "port_in_use");
        assert!(next.starts_with(&format!("port {port} is in use by another program")), "{next}");
        assert_eq!(r["readiness"]["proxy"], json!({"listening": true, "holdback": false, "version": null, "current": false}));
        assert_eq!(r["readiness"]["traffic"]["observed"], Value::Null);

        let running = stand_in(VERSION, json!({"redacted_requests": 0, "hook_events": 0})).await;
        let err = crate::serve(running, false).await.unwrap_err().to_string();
        assert!(err.starts_with(&format!("holdback {VERSION} is already running on port {running}")), "{err}");
    }

    /// A running proxy of another version than this binary: restart it, by the service when one is installed.
    #[tokio::test]
    #[ignore = "run by doctor_names_one_next_step_for_each_setup_state"]
    async fn child_state_stale_binary() {
        let (_, env) = child_env();
        let port = stand_in("0.6.2", json!(null)).await;
        route_opencode(&env, port);
        let r = run_doctor(&env, port).await.unwrap();
        let (state, next) = state_and_next(&r);
        assert_eq!(state, "stale_binary");
        assert!(next.contains(&format!("holdback serve on port {port} runs 0.6.2, this binary is {VERSION}")) && next.ends_with(&format!("`holdback serve --port {port}`")), "{next}");
        assert_eq!(r["readiness"]["proxy"]["current"], false);

        crate::service::install(port, false).await.unwrap();
        let r = run_doctor(&env, port).await.unwrap();
        assert!(state_and_next(&r).1.ends_with(&format!("`holdback service install --port {port}`")), "{r:#}");
        crate::service::uninstall(port, false).await.unwrap();
    }

    /// No model in the cache, a client configured and no proxy: say how the first start fetches it and that
    /// HF_ENDPOINT picks a mirror. Doctor downloads nothing.
    #[tokio::test]
    #[ignore = "run by doctor_names_one_next_step_for_each_setup_state"]
    async fn child_state_missing_model() {
        let (home, env) = child_env();
        let port = free_port();
        route_opencode(&env, port);
        let r = run_doctor(&env, port).await.unwrap();
        let (state, next) = state_and_next(&r);
        assert_eq!(state, "missing_model");
        assert!(next.starts_with("The distilled detector is not downloaded yet, and the proxy for opencode needs it: "), "{next}");
        assert!(next.contains(&format!("`holdback serve --port {port}` downloads it once (about 115 MB)")) && next.contains("HF_ENDPOINT"), "{next}");
        assert_eq!(r["readiness"]["model"]["ready"], false);
        assert!(!home.join(".cache").exists(), "doctor wrote to the model cache");
    }

    /// The user's own gateways stay as they are, holdback is not configured over them, and doctor says how to opt in.
    /// Output names a gateway by its origin, without credentials, path or query.
    #[tokio::test]
    #[ignore = "run by doctor_names_one_next_step_for_each_setup_state"]
    async fn child_state_custom_gateway() {
        let (_, mut env) = child_env();
        env.set_vars.insert(CODEX_KEY_ENV.into());
        let port = free_port();
        std::fs::create_dir_all(&env.codex_dir).unwrap();
        std::fs::create_dir_all(&env.dsh_dir).unwrap();
        let codex = "model_provider = \"corp\"\n\n[model_providers.corp]\nbase_url = \"https://gw.example.test/v1?token=synthetic\"\n";
        let dsh = "- id: llm-deepseek\n  config:\n    baseURL: \"https://user:synthetic-pass@gw.example.test/anthropic\"\n";
        std::fs::write(env.codex_dir.join("config.toml"), codex).unwrap();
        std::fs::write(env.dsh_dir.join("cordis.patch.yml"), dsh).unwrap();
        let opts = InitOptions { harnesses: vec!["codex".into(), "dsh".into()], port, proxy: false, install_service: true, dry_run: false, as_json: true, undo: false };
        let report = run_init(&env, &opts).await.unwrap();
        assert!(report["harnesses"].as_array().unwrap().iter().all(|h| h["status"] == "manual"), "{report:#}");
        assert_eq!(report["service"], Value::Null);
        assert_eq!(std::fs::read_to_string(env.codex_dir.join("config.toml")).unwrap(), codex);
        assert_eq!(std::fs::read_to_string(env.dsh_dir.join("cordis.patch.yml")).unwrap(), dsh);

        let r = run_doctor(&env, port).await.unwrap();
        let (state, next) = state_and_next(&r);
        assert_eq!(state, "custom_gateway");
        assert!(next.contains("codex: model_provider \"corp\" https://gw.example.test") && next.contains("dsh: llm-deepseek baseURL https://gw.example.test"), "{next}");
        assert!(next.contains("HOLDBACK_UPSTREAMS=\"gateway=<your gateway URL>\" holdback service install"), "{next}");
        assert!(next.contains(&format!("http://127.0.0.1:{port}/gateway")), "{next}");
        let all = r.to_string() + &report.to_string();
        assert!(!all.contains("synthetic-pass") && !all.contains("token=synthetic"), "a gateway's credentials reached the output");
    }

    /// Every file under `root` except the model cache, with its bytes and permissions.
    fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, (Vec<u8>, u32)> {
        let mut out = std::collections::BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if path.ends_with(".cache") {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else {
                    #[cfg(unix)]
                    let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777;
                    #[cfg(not(unix))]
                    let mode = 0;
                    out.insert(path.strip_prefix(root).unwrap().to_path_buf(), (std::fs::read(&path).unwrap(), mode));
                }
            }
        }
        out
    }

    fn write_mode(path: &Path, text: &str, mode: u32) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = mode;
    }

    /// Preview, apply twice, doctor and undo, against dummy files of all four clients: a preview leaves every file
    /// byte-identical, a second apply changes nothing, doctor sees the routed clients and the stopped proxy, and undo
    /// restores each file's bytes and permissions. A credential, a user's own URL and later unrelated edits survive.
    #[test]
    fn init_preview_apply_twice_doctor_and_undo_are_safe() {
        run_setup_child("setup::tests::child_init_cycle");
    }

    #[tokio::test]
    #[ignore = "run by init_preview_apply_twice_doctor_and_undo_are_safe"]
    async fn child_init_cycle() {
        let (home, mut env) = child_env();
        link_model(&home);
        env.set_vars.insert(CODEX_KEY_ENV.into());
        let port = free_port();
        let claude = env.claude_dir.join("settings.json");
        let codex = env.codex_dir.join("config.toml");
        let auth = env.codex_dir.join("auth.json");
        let opencode = env.opencode_dir.join("opencode.json");
        let dsh = env.dsh_dir.join("cordis.patch.yml");
        let claude_text = serde_json::to_string_pretty(&json!({"model": "opus", "env": {"ANTHROPIC_AUTH_TOKEN": "synthetic-token-not-real"}})).unwrap() + "\n";
        let codex_text = "# user comment\nmodel = \"gpt-5\"\n\n[mcp_servers.demo]\ncommand = \"demo\"\n";
        let opencode_text = serde_json::to_string_pretty(&json!({
            "$schema": "https://opencode.ai/config.json",
            "providers": {"openai": {"settings": {"baseURL": "https://corp-gateway.example.test/v1"}}}
        }))
        .unwrap()
            + "\n";
        let dsh_text = "# my patches\n- insert:\n    - id: mcp-vidx\n      name: demo-client\n";
        write_mode(&claude, &claude_text, 0o600);
        write_mode(&codex, codex_text, 0o600);
        write_mode(&auth, "{\"OPENAI_API_KEY\": \"synthetic-not-a-key\"}\n", 0o600);
        write_mode(&opencode, &opencode_text, 0o640);
        write_mode(&dsh, dsh_text, 0o644);
        let original = snapshot(&home);
        let opts = |dry_run: bool, undo: bool| InitOptions {
            harnesses: if undo { vec![] } else { ["claude", "codex", "opencode", "dsh"].map(String::from).to_vec() },
            port,
            proxy: true,
            install_service: true,
            dry_run,
            as_json: true,
            undo,
        };
        let statuses = |r: &Value| r["harnesses"].as_array().unwrap().iter().map(|h| h["status"].as_str().unwrap().to_string()).collect::<Vec<_>>();

        // preview
        let r = run_init(&env, &opts(true, false)).await.unwrap();
        assert_eq!(statuses(&r), ["would add"; 4]);
        assert_eq!(r["service"]["status"], "would install");
        assert_eq!(snapshot(&home), original, "a preview changed a file");
        let limits = r["limits"].as_array().unwrap();
        assert_eq!(limits.len(), 4, "{limits:?}");

        // apply twice
        let r = run_init(&env, &opts(false, false)).await.unwrap();
        assert_eq!(statuses(&r), ["added"; 4]);
        assert_eq!(r["service"]["status"], "installed");
        let applied = snapshot(&home);
        let r = run_init(&env, &opts(false, false)).await.unwrap();
        // without the claude command, init cannot see the plugin and leaves that step to the user
        assert_eq!(statuses(&r), ["manual", "already", "already", "already"]);
        assert_eq!(r["service"]["status"], "already");
        assert_eq!(snapshot(&home), applied, "a second apply changed a file");
        for (file, mode) in [(&claude, 0o600), (&codex, 0o600), (&opencode, 0o640), (&dsh, 0o644)] {
            assert_eq!(applied[file.strip_prefix(&home).unwrap()].1, mode, "{}", file.display());
        }
        assert_eq!(read_value(&claude)["env"]["ANTHROPIC_AUTH_TOKEN"], "synthetic-token-not-real");
        assert_eq!(read_value(&opencode)["providers"]["openai"]["settings"]["baseURL"], "https://corp-gateway.example.test/v1");

        // doctor, with no proxy running
        let d = run_doctor(&env, port).await.unwrap();
        assert_eq!(state_and_next(&d).0, "proxy_down", "{d:#}");
        assert_eq!(d["readiness"]["client"]["routed"], json!(["claude", "codex", "opencode", "dsh"]));
        assert_eq!(d["readiness"]["client"]["hook_mode"], json!(["claude"]));
        assert_eq!(d["readiness"]["client"]["custom_gateway"], json!(["opencode: openai baseURL https://corp-gateway.example.test"]));
        assert_eq!((&d["readiness"]["proxy"]["listening"], &d["readiness"]["traffic"]["observed"]), (&json!(false), &Value::Null));

        // undo: a preview first, then the real one
        let r = run_init(&env, &opts(true, true)).await.unwrap();
        assert_eq!(statuses(&r), ["would remove"; 4]);
        assert_eq!(snapshot(&home), applied, "an undo preview changed a file");
        let r = run_init(&env, &opts(false, true)).await.unwrap();
        assert_eq!(statuses(&r), ["removed"; 4]);
        assert_eq!(r["service"]["status"], "removed");
        let undone = snapshot(&home);
        for (path, before) in &original {
            assert_eq!(undone.get(path), Some(before), "{} is not restored", path.display());
        }
        // what is left are the backups init and undo made, each owner-only or as the file was
        for (path, (_, mode)) in undone.iter().filter(|(p, _)| !original.contains_key(*p)) {
            let name = path.file_name().unwrap().to_string_lossy();
            assert!(name.contains(".before-holdback-") || path.starts_with("Library") || path.starts_with(".config/systemd"), "{}", path.display());
            if let Some((source, _)) = name.split_once(".before-holdback-") {
                let file = path.with_file_name(source);
                assert_eq!(*mode, original[&file].1, "{}", path.display());
            }
        }
        for file in [&claude, &codex, &opencode, &dsh] {
            let rel = file.strip_prefix(&home).unwrap();
            let kept = undone.iter().any(|(p, (b, _))| p.parent() == rel.parent() && p.to_string_lossy().contains(".before-holdback-") && *b == original[rel].0);
            assert!(kept, "no backup of the original {}", rel.display());
        }

        // apply, then edits of the user's own, then undo: the edits stay
        run_init(&env, &opts(false, false)).await.unwrap();
        let mut cfg = read_value(&opencode);
        cfg["theme"] = json!("dark");
        std::fs::write(&opencode, serde_json::to_string_pretty(&cfg).unwrap() + "\n").unwrap();
        let mut text = std::fs::read_to_string(&codex).unwrap();
        text.push_str("\n[profiles.fast]\nmodel = \"o3\"\n");
        std::fs::write(&codex, text).unwrap();
        let mut settings = read_value(&claude);
        settings["model"] = json!("sonnet");
        std::fs::write(&claude, serde_json::to_string_pretty(&settings).unwrap() + "\n").unwrap();
        let r = run_init(&env, &opts(false, true)).await.unwrap();
        assert_eq!(statuses(&r), ["removed"; 4]);
        let mut want = serde_json::from_str::<Value>(&opencode_text).unwrap();
        want["theme"] = json!("dark");
        assert_eq!(read_value(&opencode), want);
        let toml: toml::Table = toml::from_str(&std::fs::read_to_string(&codex).unwrap()).unwrap();
        assert_eq!(toml["profiles"]["fast"]["model"].as_str(), Some("o3"));
        assert_eq!(toml["model"].as_str(), Some("gpt-5"));
        assert!(toml.get("model_provider").is_none() && toml["mcp_servers"]["demo"]["command"].as_str() == Some("demo"));
        assert!(!toml.get("model_providers").is_some_and(|m| m.get("holdback").is_some()));
        assert_eq!(read_value(&claude), json!({"model": "sonnet", "env": {"ANTHROPIC_AUTH_TOKEN": "synthetic-token-not-real"}}));
        assert_eq!(std::fs::read(&auth).unwrap(), original[auth.strip_prefix(&home).unwrap()].0);
        assert_eq!(std::fs::read_to_string(&dsh).unwrap(), dsh_text);
    }

    /// Two writes to one file in the same second keep two backups, so the copy of the user's original survives.
    #[test]
    fn backups_of_one_second_keep_the_first() {
        let (root, _) = temp_env("backups");
        let path = root.join("settings.json");
        std::fs::write(&path, "original\n").unwrap();
        safe_write(&path, "first\n", 0o644).unwrap();
        safe_write(&path, "second\n", 0o644).unwrap();
        let mut backups: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".before-holdback-"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect();
        backups.sort();
        assert_eq!(backups, ["first\n", "original\n"]);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn origin_drops_credentials_path_and_query() {
        assert_eq!(origin("https://user:synthetic-pass@gw.example.test:8443/v1?token=x"), "https://gw.example.test:8443");
        assert_eq!(origin("gw.example.test/anthropic"), "gw.example.test");
    }

    /// Hook mode starts the proxy itself, so Claude Code in hook mode with the model ready and no proxy running is
    /// ready; the same with the model missing is not.
    #[test]
    fn hook_mode_alone_is_ready_without_a_running_proxy() {
        let model = |ready: bool| ModelState {
            check: Check::new("detector", None, "", ""),
            name: Some("distilled"),
            ready,
            fetch: (!ready).then(|| "`holdback serve --port 18787` downloads it once".to_string()),
        };
        let clients = Clients { hooked: vec!["claude"], ..Default::default() };
        let facts = |model| Facts { port: 18787, model, proxy: &Proxy::Down, service_installed: false, clients: &clients, first_fix: None, traffic: None };
        let (ready, missing) = (model(true), model(false));
        assert_eq!(next_step(&facts(&ready)), ("ready", "Start a new session in claude; its first hook event starts the proxy.".to_string()));
        assert_eq!(next_step(&facts(&missing)).0, "missing_model");
        assert_eq!(spoken(&["codex", "opencode", "dsh"], "or"), "codex, opencode or dsh");
    }

    /// HOLDBACK_HOOKS=1 counts as hook mode only when the plugin that reads it is enabled here. An old plugin still
    /// protects, and doctor says how to update it for the workbench.
    #[cfg(unix)]
    #[test]
    fn hook_mode_needs_the_plugin() {
        let (root, mut env) = temp_env("hooked");
        std::fs::create_dir_all(&env.claude_dir).unwrap();
        let bin = root.join("claude");
        let settings = serde_json::Map::from_iter([("HOLDBACK_HOOKS".to_string(), json!("1"))]);
        let plugin = |version: &str| format!(r#"[{{"id":"holdback@holdback","enabled":true,"scope":"user","version":"{version}"}}]"#);
        for (listed, hooked, old) in [("[]".into(), false, false), (plugin("0.4.4"), true, true), (plugin("9.0.0"), true, false)] {
            crate::tests::script(&bin, &format!("echo '{listed}'"));
            env.claude_bin = Some(bin.clone());
            let (checks, clients) = inspect_harnesses(&env, 18787, &settings);
            assert_eq!(clients.hooked == ["claude"], hooked, "{listed}: {clients:?}");
            let check = checks.iter().find(|c| c.name == "harness claude").unwrap();
            assert_eq!(check.ok, Some(hooked), "{listed}");
            assert_eq!(check.detail.contains(UPDATE_PLUGIN), old, "{}", check.detail);
        }
        // An old Claude Code in the terminal is no matter when the terminal goes through the proxy.
        crate::tests::script(&bin, &format!("[ \"$1\" = --version ] && echo '2.1.311 (Claude Code)' || echo '{}'", plugin("9.0.0")));
        for routed in [false, true] {
            let mut settings = settings.clone();
            if routed {
                settings.insert("ANTHROPIC_BASE_URL".into(), json!("http://127.0.0.1:18787/anthropic"));
            }
            let check = inspect_harnesses(&env, 18787, &settings).0.into_iter().find(|c| c.name == "harness claude").unwrap();
            assert_eq!(check.detail.contains("Claude Code 2.1.311 does not show holdback whole requests"), !routed, "{}", check.detail);
        }
        std::fs::remove_dir_all(root).ok();
    }
}
