//! Background proxy service management (`holdback service install|uninstall|status`).
//!
//! Proxy-routed harnesses (Codex, OpenCode, DeepSeek Harness, and Claude Code with `--proxy`)
//! fail closed if `holdback serve` is not listening. This module manages a per-user background
//! service (LaunchAgent on macOS, systemd user unit on Linux) using only non-secret config vars.
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", test))]
pub const MACOS_LABEL: &str = "io.github.daveyuwang.holdback";
#[cfg(any(target_os = "linux", test))]
pub const LINUX_UNIT: &str = "holdback.service";

/// Non-secret holdback environment variables carried into the background service when set.
const SAFE_ENV_VARS: &[&str] = &[
    "HOLDBACK_DETECTOR",
    "HOLDBACK_UPSTREAMS",
    "HOLDBACK_STUDENT_DIR",
    "HOLDBACK_MODEL_DIR",
    "HOLDBACK_STATE_DIR",
    "HOLDBACK_CONFIG_DIR",
    "HF_ENDPOINT",
    "PATH",
];

#[derive(Debug, Clone)]
pub struct ServiceReport {
    pub platform: &'static str,
    pub status: String,
    pub path: Option<PathBuf>,
    pub port: u16,
    pub installed: bool,
    pub active: bool,
    pub proxy_running: bool,
    pub notes: Vec<String>,
}

impl ServiceReport {
    pub fn to_json(&self) -> Value {
        json!({
            "platform": self.platform,
            "status": self.status,
            "path": self.path.as_ref().map(|p| p.display().to_string()),
            "port": self.port,
            "installed": self.installed,
            "active": self.active,
            "proxy_running": self.proxy_running,
            "notes": self.notes,
        })
    }

    pub fn format_text(&self) -> String {
        let mut lines = vec![format!(
            "service ({}): {}{}",
            self.platform,
            self.status,
            self.path.as_ref().map(|p| format!(" ({})", p.display())).unwrap_or_default()
        )];
        for n in &self.notes {
            lines.push(format!("    {n}"));
        }
        lines.join("\n")
    }
}

fn home() -> PathBuf {
    crate::setup::home_dir()
}

fn no_ctl() -> bool {
    std::env::var("HOLDBACK_NO_SERVICE_CTL").ok().as_deref() == Some("1")
}

fn safe_env() -> Vec<(String, String)> {
    SAFE_ENV_VARS
        .iter()
        .filter_map(|&k| std::env::var(k).ok().filter(|v| !v.is_empty()).map(|v| (k.to_string(), v)))
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(any(target_os = "macos", test))]
pub fn macos_plist_path(home: &Path) -> PathBuf {
    home.join("Library").join("LaunchAgents").join(format!("{MACOS_LABEL}.plist"))
}

#[cfg(any(target_os = "macos", test))]
pub fn render_macos_plist(exe: &Path, port: u16, log: &Path, env: &[(String, String)]) -> String {
    let mut env_block = String::new();
    if !env.is_empty() {
        env_block.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        for (k, v) in env {
            env_block.push_str(&format!("    <key>{}</key>\n    <string>{}</string>\n", xml_escape(k), xml_escape(v)));
        }
        env_block.push_str("  </dict>\n");
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>serve</string>
    <string>--port</string>
    <string>{port}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
{env_block}  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        label = MACOS_LABEL,
        exe = xml_escape(&exe.display().to_string()),
        port = port,
        env_block = env_block,
        log = xml_escape(&log.display().to_string()),
    )
}

#[cfg(any(target_os = "macos", test))]
pub fn parse_plist_port(text: &str) -> Option<u16> {
    let idx = text.find("<string>--port</string>")?;
    let after = &text[idx + "<string>--port</string>".len()..];
    let s = after.find("<string>")? + "<string>".len();
    let e = after[s..].find("</string>")?;
    after[s..s + e].trim().parse().ok()
}

#[cfg(any(target_os = "macos", test))]
fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// The program a LaunchAgent starts: the first of its `ProgramArguments`.
#[cfg(any(target_os = "macos", test))]
fn plist_exe(text: &str) -> Option<PathBuf> {
    let (_, after) = text.split_once("<key>ProgramArguments</key>")?;
    let (_, after) = after.split_once("<string>")?;
    let (exe, _) = after.split_once("</string>")?;
    Some(PathBuf::from(xml_unescape(exe)))
}

/// The variables in a LaunchAgent's `EnvironmentVariables`.
#[cfg(any(target_os = "macos", test))]
fn plist_env(text: &str) -> HashMap<String, String> {
    let mut env = HashMap::new();
    let Some((_, after)) = text.split_once("<key>EnvironmentVariables</key>") else { return env };
    let Some((mut rest, _)) = after.split_once("</dict>") else { return env };
    while let Some((_, after)) = rest.split_once("<key>") {
        let Some((key, after)) = after.split_once("</key>") else { break };
        let Some((_, after)) = after.split_once("<string>") else { break };
        let Some((value, after)) = after.split_once("</string>") else { break };
        env.insert(xml_unescape(key), xml_unescape(value));
        rest = after;
    }
    env
}

/// The variables in a systemd unit's `Environment=` lines.
#[cfg(any(target_os = "linux", test))]
fn unit_env(text: &str) -> HashMap<String, String> {
    let unquote = |s: &str| {
        let Some(inner) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else { return s.replace("%%", "%") };
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            out.push(if c == '\\' { chars.next().unwrap_or('\\') } else { c });
        }
        out.replace("%%", "%")
    };
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("Environment="))
        .filter_map(|item| unquote(item).split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect()
}

/// The program a systemd unit starts: the first word of its `ExecStart=`, quoted as `render_linux_unit` quotes it.
#[cfg(any(target_os = "linux", test))]
fn unit_exe(text: &str) -> Option<PathBuf> {
    let rest = text.lines().find_map(|line| line.trim().strip_prefix("ExecStart="))?;
    let exe = match rest.strip_prefix('"') {
        Some(quoted) => {
            let (mut exe, mut chars) = (String::new(), quoted.chars());
            loop {
                match chars.next()? {
                    '"' => break exe,
                    '\\' => exe.push(chars.next()?),
                    c => exe.push(c),
                }
            }
        }
        None => rest.split_whitespace().next()?.to_string(),
    };
    Some(PathBuf::from(exe.replace("%%", "%")))
}

/// What the installed background service runs, as `holdback service install` wrote it.
pub struct Installed {
    /// The `holdback` binary it starts.
    pub exe: Option<PathBuf>,
    /// The variables it sets. Clients read its `HOLDBACK_STATE_DIR` to find the secret of the server it runs.
    pub env: HashMap<String, String>,
}

/// The installed background service when it serves `port`, or None when no service serves that port.
pub fn installed(port: u16) -> Option<Installed> {
    #[cfg(target_os = "macos")]
    {
        let text = std::fs::read_to_string(macos_plist_path(&home())).ok()?;
        (parse_plist_port(&text)? == port).then(|| Installed { exe: plist_exe(&text), env: plist_env(&text) })
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string(linux_unit_path(&home())).ok()?;
        (parse_unit_port(&text)? == port).then(|| Installed { exe: unit_exe(&text), env: unit_env(&text) })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = port;
        None
    }
}

#[cfg(any(target_os = "linux", test))]
fn systemd_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%");
    format!("\"{escaped}\"")
}

#[cfg(any(target_os = "linux", test))]
pub fn linux_unit_path(home: &Path) -> PathBuf {
    let cfg = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    cfg.join("systemd").join("user").join(LINUX_UNIT)
}

#[cfg(any(target_os = "linux", test))]
pub fn render_linux_unit(exe: &Path, port: u16, env: &[(String, String)]) -> String {
    let mut env_lines = String::new();
    for (k, v) in env {
        env_lines.push_str(&format!("Environment={}\n", systemd_quote(&format!("{k}={v}"))));
    }
    format!(
        "[Unit]\nDescription=holdback local privacy proxy\nAfter=network.target\n\n\
         [Service]\nType=simple\nExecStart={} serve --port {port}\n{env_lines}Restart=on-failure\nRestartSec=2\n\n\
         [Install]\nWantedBy=default.target\n",
        systemd_quote(&exe.display().to_string()),
    )
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_unit_port(text: &str) -> Option<u16> {
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("ExecStart=") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            for win in parts.windows(2) {
                if win[0] == "--port" {
                    return win[1].trim_matches('"').parse().ok();
                }
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn gui_domain() -> Result<String> {
    let out = Command::new("id").arg("-u").output()?;
    if !out.status.success() {
        bail!("`id -u` failed");
    }
    Ok(format!("gui/{}", String::from_utf8_lossy(&out.stdout).trim()))
}

#[cfg(target_os = "macos")]
fn launchd_loaded(domain: &str) -> bool {
    Command::new("launchctl")
        .args(["print", &format!("{domain}/{MACOS_LABEL}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(target_os = "linux")]
fn systemd_active() -> bool {
    Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", LINUX_UNIT])
        .status()
        .is_ok_and(|s| s.success())
}

async fn wait_for_proxy(port: u16, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if crate::running(port).await.is_some() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    crate::running(port).await.is_some()
}

/// What to say of a service whose program is no longer there. Releases before 1.1.9 wrote the folder of one version,
/// which Homebrew removes at the next upgrade.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn gone(exe: PathBuf) -> String {
    format!("it starts {}, which is gone, so no proxy will run after the next login", exe.display())
}

pub async fn status(port: u16) -> ServiceReport {
    let proxy_running = crate::running(port).await.is_some();
    #[cfg(target_os = "macos")]
    {
        let path = macos_plist_path(&home());
        let installed = path.is_file();
        let active = !no_ctl() && gui_domain().is_ok_and(|d| launchd_loaded(&d));
        let mut notes = vec![];
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(p) = parse_plist_port(&text)
            && p != port
        {
            notes.push(format!("LaunchAgent is configured for port {p}, not {port}"));
        }
        notes.extend(plist_exe(&text).filter(|exe| !exe.is_file()).map(gone));
        let status = match (installed, active) {
            (true, true) => "running",
            (true, false) => "installed (not loaded)",
            (false, _) => "not installed",
        };
        ServiceReport {
            platform: "launchd",
            status: status.into(),
            path: Some(path),
            port,
            installed,
            active,
            proxy_running,
            notes,
        }
    }
    #[cfg(target_os = "linux")]
    {
        let path = linux_unit_path(&home());
        let installed = path.is_file();
        let active = !no_ctl() && systemd_active();
        let mut notes = vec![];
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(p) = parse_unit_port(&text)
            && p != port
        {
            notes.push(format!("systemd unit is configured for port {p}, not {port}"));
        }
        notes.extend(unit_exe(&text).filter(|exe| !exe.is_file()).map(gone));
        let status = match (installed, active) {
            (true, true) => "running",
            (true, false) => "installed (not active)",
            (false, _) => "not installed",
        };
        ServiceReport {
            platform: "systemd",
            status: status.into(),
            path: Some(path),
            port,
            installed,
            active,
            proxy_running,
            notes,
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        ServiceReport {
            platform: "unsupported",
            status: "unsupported".into(),
            path: None,
            port,
            installed: false,
            active: false,
            proxy_running,
            notes: vec!["automatic background service is supported on macOS and Linux; run `holdback serve` manually".into()],
        }
    }
}

pub async fn install(port: u16, dry_run: bool) -> Result<ServiceReport> {
    let exe = crate::upgrade::program()?;
    // A service that runs already goes on with the program it started, which an upgrade may have replaced.
    let running = crate::running(port).await;
    let same = running.as_ref().is_none_or(|st| st["version"] == crate::setup::VERSION);
    let env = safe_env();

    #[cfg(target_os = "macos")]
    {
        let h = home();
        let path = macos_plist_path(&h);
        let log = h.join("Library").join("Logs").join("holdback.log");
        let content = render_macos_plist(&exe, port, &log, &env);
        let existed = path.is_file();
        let unchanged = existed && std::fs::read_to_string(&path).ok().as_deref() == Some(content.as_str());
        let domain = gui_domain().ok();
        let already_loaded = !no_ctl() && domain.as_deref().is_some_and(launchd_loaded);

        if dry_run {
            let st = if unchanged && already_loaded && same {
                "already"
            } else if existed {
                "would update"
            } else {
                "would install"
            };
            return Ok(ServiceReport {
                platform: "launchd",
                status: st.into(),
                path: Some(path),
                port,
                installed: existed,
                active: already_loaded,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec![format!("starts `{} serve --port {port}` on login (log: {})", exe.display(), log.display())],
            });
        }

        if let Some(parent) = log.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let changed = crate::setup::safe_write(&path, &content, 0o644)?;
        if unchanged && already_loaded && same {
            return Ok(ServiceReport {
                platform: "launchd",
                status: "already".into(),
                path: Some(path),
                port,
                installed: true,
                active: true,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec![format!("LaunchAgent already running on port {port}")],
            });
        }

        if no_ctl() {
            return Ok(ServiceReport {
                platform: "launchd",
                status: if existed { if changed { "updated" } else { "already" } } else { "installed" }.into(),
                path: Some(path),
                port,
                installed: true,
                active: false,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec!["skipped launchctl because HOLDBACK_NO_SERVICE_CTL=1".into()],
            });
        }

        // Avoid a launchd crash loop if a manual `holdback serve` already holds this port.
        if !already_loaded && crate::running(port).await.is_some() {
            return Ok(ServiceReport {
                platform: "launchd",
                status: "manual".into(),
                path: Some(path),
                port,
                installed: true,
                active: false,
                proxy_running: true,
                notes: vec![format!(
                    "wrote LaunchAgent plist, but a process is already running on port {port}; stop it (`pkill -f \"holdback serve\"`) then run `holdback service install` so launchd manages it"
                )],
            });
        }

        let Some(domain) = domain else {
            return Ok(ServiceReport {
                platform: "launchd",
                status: "manual".into(),
                path: Some(path),
                port,
                installed: true,
                active: false,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec!["could not determine launchctl GUI domain; load the plist manually with `launchctl bootstrap`".into()],
            });
        };

        let target = format!("{domain}/{MACOS_LABEL}");
        let launchctl = |args: &[&str]| Command::new("launchctl").args(args).output();
        // the same service with another program needs only a restart
        let mut boot = if unchanged && already_loaded { launchctl(&["kickstart", "-k", &target]).ok() } else { None };
        if !boot.as_ref().is_some_and(|o| o.status.success()) {
            let _ = launchctl(&["bootout", &target]);
            boot = Some(launchctl(&["bootstrap", &domain, &path.display().to_string()])?);
        }
        if let Some(boot) = boot.filter(|o| !o.status.success()) {
            let err = String::from_utf8_lossy(&boot.stderr).trim().to_string();
            return Ok(ServiceReport {
                platform: "launchd",
                status: "manual".into(),
                path: Some(path),
                port,
                installed: true,
                active: false,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec![format!("launchctl bootstrap failed ({err}); run `holdback serve --port {port}` manually")],
            });
        }

        let up = wait_for_proxy(port, Duration::from_secs(5)).await;
        let mut notes = vec![format!("log: {}", log.display())];
        if !up {
            notes.push(format!(
                "service loaded; the proxy may still be downloading its 115 MB detector on first start (check {})",
                log.display()
            ));
        }
        Ok(ServiceReport {
            platform: "launchd",
            status: if existed { "updated" } else { "installed" }.into(),
            path: Some(path),
            port,
            installed: true,
            active: launchd_loaded(&domain),
            proxy_running: up,
            notes,
        })
    }

    #[cfg(target_os = "linux")]
    {
        let h = home();
        let path = linux_unit_path(&h);
        let content = render_linux_unit(&exe, port, &env);
        let existed = path.is_file();
        let unchanged = existed && std::fs::read_to_string(&path).ok().as_deref() == Some(content.as_str());
        let already_active = !no_ctl() && systemd_active();

        if dry_run {
            let st = if unchanged && already_active && same {
                "already"
            } else if existed {
                "would update"
            } else {
                "would install"
            };
            return Ok(ServiceReport {
                platform: "systemd",
                status: st.into(),
                path: Some(path),
                port,
                installed: existed,
                active: already_active,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec![format!("starts `{} serve --port {port}` via systemd --user", exe.display())],
            });
        }

        let changed = crate::setup::safe_write(&path, &content, 0o644)?;
        if unchanged && already_active && same {
            return Ok(ServiceReport {
                platform: "systemd",
                status: "already".into(),
                path: Some(path),
                port,
                installed: true,
                active: true,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec![format!("systemd user service already running on port {port}")],
            });
        }

        if no_ctl() {
            return Ok(ServiceReport {
                platform: "systemd",
                status: if existed { if changed { "updated" } else { "already" } } else { "installed" }.into(),
                path: Some(path),
                port,
                installed: true,
                active: false,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec!["skipped systemctl because HOLDBACK_NO_SERVICE_CTL=1".into()],
            });
        }

        if !already_active && crate::running(port).await.is_some() {
            return Ok(ServiceReport {
                platform: "systemd",
                status: "manual".into(),
                path: Some(path),
                port,
                installed: true,
                active: false,
                proxy_running: true,
                notes: vec![format!(
                    "wrote systemd unit, but a process is already running on port {port}; stop it then run `systemctl --user enable --now {LINUX_UNIT}`"
                )],
            });
        }

        let reload = Command::new("systemctl").args(["--user", "daemon-reload"]).output();
        let enable = Command::new("systemctl").args(["--user", "enable", "--now", LINUX_UNIT]).output();
        let restart = if (changed || !same) && already_active {
            Some(Command::new("systemctl").args(["--user", "restart", LINUX_UNIT]).output())
        } else {
            None
        };
        let ok = reload.is_ok_and(|o| o.status.success())
            && enable.as_ref().is_ok_and(|o| o.status.success())
            && restart.as_ref().is_none_or(|r| r.as_ref().is_ok_and(|o| o.status.success()));
        if !ok {
            let err = enable
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "systemd --user is not available in this session".into());
            return Ok(ServiceReport {
                platform: "systemd",
                status: "manual".into(),
                path: Some(path),
                port,
                installed: true,
                active: false,
                proxy_running: crate::running(port).await.is_some(),
                notes: vec![format!("{err}; start manually with `holdback serve --port {port}`")],
            });
        }
        let up = wait_for_proxy(port, Duration::from_secs(5)).await;
        Ok(ServiceReport {
            platform: "systemd",
            status: if existed { "updated" } else { "installed" }.into(),
            path: Some(path),
            port,
            installed: true,
            active: systemd_active(),
            proxy_running: up,
            notes: vec![format!("check logs with `journalctl --user -u {LINUX_UNIT}`")],
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (exe, env, dry_run);
        Ok(status(port).await)
    }
}

pub async fn uninstall(port: u16, dry_run: bool) -> Result<ServiceReport> {
    #[cfg(target_os = "macos")]
    {
        let path = macos_plist_path(&home());
        let existed = path.is_file();
        if dry_run {
            return Ok(ServiceReport {
                platform: "launchd",
                status: if existed { "would remove" } else { "not installed" }.into(),
                path: Some(path),
                port,
                installed: existed,
                active: !no_ctl() && gui_domain().is_ok_and(|d| launchd_loaded(&d)),
                proxy_running: crate::running(port).await.is_some(),
                notes: vec![],
            });
        }
        if !no_ctl()
            && let Ok(domain) = gui_domain()
        {
            let _ = Command::new("launchctl").args(["bootout", &format!("{domain}/{MACOS_LABEL}")]).output();
        }
        if existed {
            std::fs::remove_file(&path)?;
        }
        Ok(ServiceReport {
            platform: "launchd",
            status: if existed { "removed" } else { "not installed" }.into(),
            path: Some(path),
            port,
            installed: false,
            active: false,
            proxy_running: crate::running(port).await.is_some(),
            notes: vec![],
        })
    }

    #[cfg(target_os = "linux")]
    {
        let path = linux_unit_path(&home());
        let existed = path.is_file();
        if dry_run {
            return Ok(ServiceReport {
                platform: "systemd",
                status: if existed { "would remove" } else { "not installed" }.into(),
                path: Some(path),
                port,
                installed: existed,
                active: !no_ctl() && systemd_active(),
                proxy_running: crate::running(port).await.is_some(),
                notes: vec![],
            });
        }
        if !no_ctl() {
            let _ = Command::new("systemctl").args(["--user", "disable", "--now", LINUX_UNIT]).output();
            let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).output();
        }
        if existed {
            std::fs::remove_file(&path)?;
        }
        Ok(ServiceReport {
            platform: "systemd",
            status: if existed { "removed" } else { "not installed" }.into(),
            path: Some(path),
            port,
            installed: false,
            active: false,
            proxy_running: crate::running(port).await.is_some(),
            notes: vec![],
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = dry_run;
        Ok(status(port).await)
    }
}

pub async fn cmd(args: &[String]) -> Result<()> {
    let (port, _, rest) = crate::take_options(args);
    let dry_run = rest.iter().any(|a| a == "--dry-run");
    let as_json = rest.iter().any(|a| a == "--json");
    let action = rest.iter().find(|a| !a.starts_with('-')).map(String::as_str);
    let report = match action {
        Some("install") => install(port, dry_run).await?,
        Some("uninstall") => {
            let mut report = uninstall(port, dry_run).await?;
            if crate::setup::harnesses_need_proxy(port) {
                report.notes.push(format!(
                    "configured clients still send requests to port {port} and fail closed without the proxy; `holdback doctor` names them, and `holdback init --undo` takes out what init wrote"
                ));
            }
            report
        }
        Some("status") => status(port).await,
        other => bail!("usage: holdback service <install|uninstall|status> [--port N] [--dry-run] [--json] (got {other:?})"),
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report.to_json())?);
    } else {
        println!("{}", report.format_text());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_renders_escapes_and_roundtrips_port() {
        let home = Path::new("/Users/test");
        assert!(macos_plist_path(home).ends_with(format!("{MACOS_LABEL}.plist")));
        let exe = Path::new("/Users/test/.local/bin/holdback");
        let log = Path::new("/Users/test/Library/Logs/holdback.log");
        let env = vec![
            ("HOLDBACK_UPSTREAMS".into(), "a=http://127.0.0.1:9000?x=1&y=2".into()),
            ("HOLDBACK_DETECTOR".into(), "distilled".into()),
            ("HOLDBACK_STATE_DIR".into(), "/var/hb <a> \"b\" 'c' &amp;".into()),
        ];
        let xml = render_macos_plist(exe, 18787, log, &env);
        assert!(xml.contains("<string>/Users/test/.local/bin/holdback</string>"));
        assert!(xml.contains("http://127.0.0.1:9000?x=1&amp;y=2"));
        assert_eq!(parse_plist_port(&xml), Some(18787));
        assert_eq!(plist_env(&xml), env.into_iter().collect(), "a client reads the service's variables back");
        assert_eq!(plist_exe(&xml).as_deref(), Some(exe), "doctor reads the service's binary back");
        let odd = Path::new("/opt/hb & co/\"x\" <y>/holdback");
        assert_eq!(plist_exe(&render_macos_plist(odd, 18787, log, &[])).as_deref(), Some(odd));
    }

    #[test]
    fn systemd_unit_renders_and_roundtrips_port() {
        let home = Path::new("/home/test");
        assert!(linux_unit_path(home).ends_with(LINUX_UNIT));
        let exe = Path::new("/home/test/.local/bin/holdback");
        let env = vec![("HOLDBACK_DETECTOR".into(), "distilled".into()), ("HOLDBACK_STATE_DIR".into(), r#"/var/hb 100% "b" \c"#.into())];
        let unit = render_linux_unit(exe, 18787, &env);
        assert!(unit.contains("ExecStart=\"/home/test/.local/bin/holdback\" serve --port 18787"));
        assert!(unit.contains("Environment=\"HOLDBACK_DETECTOR=distilled\""));
        assert_eq!(parse_unit_port(&unit), Some(18787));
        assert_eq!(unit_env(&unit), env.into_iter().collect(), "a client reads the service's variables back");
        assert_eq!(unit_exe(&unit).as_deref(), Some(exe), "doctor reads the service's binary back");
        let odd = Path::new(r#"/opt/hb co/"x" 100% \y/holdback"#);
        assert_eq!(unit_exe(&render_linux_unit(odd, 18787, &[])).as_deref(), Some(odd));
    }

    /// Homebrew removes the folder of the version that a service names. The service then says so, and `holdback doctor`
    /// with it.
    #[test]
    fn a_service_whose_program_is_gone_says_so() {
        crate::tests::run_child_in("service::tests::child_a_program_that_is_gone", &std::env::temp_dir().join(format!("hb-service-gone-{}", std::process::id())), &[("HOLDBACK_NO_SERVICE_CTL", "1")]);
    }

    #[tokio::test]
    #[ignore = "run by a_service_whose_program_is_gone_says_so"]
    async fn child_a_program_that_is_gone() {
        crate::tests::in_child();
        let write = |exe: &Path| {
            #[cfg(target_os = "macos")]
            let (path, text) = (macos_plist_path(&home()), render_macos_plist(exe, 18993, Path::new("/tmp/holdback.log"), &[]));
            #[cfg(target_os = "linux")]
            let (path, text) = (linux_unit_path(&home()), render_linux_unit(exe, 18993, &[]));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(&std::env::current_exe().unwrap());
        assert!(status(18993).await.notes.is_empty());
        write(Path::new("/opt/homebrew/Cellar/holdback/1.0.0/bin/holdback"));
        let notes = status(18993).await.notes;
        assert!(notes.len() == 1 && notes[0].contains("Cellar/holdback/1.0.0/bin/holdback, which is gone"), "{notes:?}");
        // Installing it again names this program.
        let done = install(18993, false).await.unwrap();
        assert!(done.status == "updated" && status(18993).await.notes.is_empty(), "{done:?}");
    }

    /// `holdback service install` is what holdback names to bring a running proxy to the installed version. The service's
    /// file is the same then, and the service runs, so only the proxy's version tells that it needs a restart.
    #[test]
    fn installing_the_service_again_restarts_another_version() {
        crate::tests::run_child_in("service::tests::child_installs_again", &std::env::temp_dir().join(format!("hb-service-again-{}", std::process::id())), &[]);
    }

    #[tokio::test]
    #[ignore = "run by installing_the_service_again_restarts_another_version"]
    async fn child_installs_again() {
        use std::os::unix::fs::PermissionsExt;
        crate::tests::in_child();
        // stand-ins for the service managers, which write down what they are asked and say yes
        let (bin, log) = (home().join("bin"), home().join("asked"));
        std::fs::create_dir_all(&bin).unwrap();
        for name in ["launchctl", "systemctl"] {
            std::fs::write(bin.join(name), format!("#!/bin/sh\necho \"$*\" >> '{}'\n", log.display())).unwrap();
            std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // SAFETY: this process runs this one test, and nothing else reads its environment now.
        unsafe { std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display())) };
        let asked = || std::fs::read_to_string(&log).unwrap_or_default();
        for (runs, again) in [(crate::setup::VERSION, false), ("1.1.4", true)] {
            let port = crate::tests::proxy_of(runs).await;
            install(port, false).await.unwrap();
            let _ = std::fs::remove_file(&log);
            let done = install(port, false).await.unwrap();
            let restarts = asked().lines().filter(|l| l.contains("kickstart -k") || l.contains("restart")).count();
            assert_eq!((done.status.as_str(), restarts), if again { ("updated", 1) } else { ("already", 0) }, "{runs}");
        }
    }
}
