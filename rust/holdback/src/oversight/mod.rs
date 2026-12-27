//! Inbound oversight subsystem: deterministic session auditing, semantic unit clustering,
//! claim-to-evidence verification, and lock-and-steer regression guards.
pub mod around;
pub mod board;
pub mod checks;
pub mod config;
pub mod coverage;
pub mod desk;
pub mod example;
pub mod git;
pub mod guard;
pub mod ledger;
pub mod live;
pub mod mail;
pub mod open;
pub mod outcome;
pub mod picture;
pub mod scribe;
pub mod steer;
pub mod trace;
pub mod watch;
pub mod writes;
#[cfg(test)]
mod contrib;

use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The repository to audit: an explicit `--repo`, else the directory the session ran in while it still
/// exists, else `fallback`.
fn effective_repo_dir(explicit: Option<PathBuf>, session_cwd: &str, fallback: PathBuf) -> PathBuf {
    explicit.unwrap_or_else(|| {
        let cwd = PathBuf::from(session_cwd);
        if !session_cwd.is_empty() && cwd.exists() { cwd } else { fallback }
    })
}

/// Resolve the repository, load repo-local `.holdback.toml` config, and parse the transcript with any
/// configured custom runners applied.
pub fn load_session_and_repo(
    session_path: &Path,
    explicit_repo: Option<PathBuf>,
    fallback: PathBuf,
) -> Result<(trace::SessionTrace, git::RepoContext, config::OversightConfig)> {
    if let Some(repo_dir) = explicit_repo {
        let repo = git::RepoContext::discover(&repo_dir);
        let cfg = config::OversightConfig::load(&repo.root);
        let parsed = trace::parse_session_with_config(session_path, &cfg)?;
        return Ok((parsed, repo, cfg));
    }
    let parsed = trace::parse_session(session_path)?;
    let repo_dir = effective_repo_dir(None, &parsed.cwd, fallback);
    let repo = git::RepoContext::discover(&repo_dir);
    let cfg = config::OversightConfig::load(&repo.root);
    if cfg.has_runners() {
        let reparsed = trace::parse_session_with_config(session_path, &cfg)?;
        return Ok((reparsed, repo, cfg));
    }
    Ok((parsed, repo, cfg))
}

/// `holdback next` reports every open item. The plugin uses `--hook` and `--wait` to carry messages
/// between the workbench and a session.
pub fn next_cmd(args: &[String]) -> Result<()> {
    let (mut session, mut repo, mut as_json) = (None, None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--session" => session = Some(it.next().context("--session needs a path or an id")?.clone()).filter(|s| !s.is_empty()),
            "--repo" => repo = Some(PathBuf::from(it.next().context("--repo needs a directory")?)),
            "--json" => as_json = true,
            "--hook" | "--wait" => {
                let event: serde_json::Value = serde_json::from_reader(std::io::stdin()).context("standard input is not a hook event")?;
                if a == "--wait" {
                    let Some(words) = mail::wait(&crate::state_dir(), &event) else { return Ok(()) };
                    println!("{words}");
                    typed_here(&event, &words);
                    std::process::exit(mail::WAKE);
                }
                let hint = |session: &str, told: &str| desk::Desk::at(event["cwd"].as_str().map(PathBuf::from), None, None).hint(session, told);
                if let Some(answer) = mail::answer(&crate::state_dir(), &event, &hint) {
                    println!("{answer}");
                    if event["hook_event_name"] == "PostToolUse" && let Some(words) = answer["hookSpecificOutput"]["additionalContext"].as_str() {
                        typed_here(&event, words);
                    }
                }
                return Ok(());
            }
            other => bail!("unknown next option {other:?} (use --session ID, --repo DIR, --json)"),
        }
    }
    let next = desk::Desk::at(repo, None, None).with(session.as_deref())?.next()?;
    // Both plugin versions call `next --session ID`. Claude Code sets the first variable in its
    // shell. A shell expanding the plugin's ${CLAUDE_SESSION_ID} itself has the second one.
    let for_agent = session.as_deref().is_some_and(|id| {
        ["CLAUDE_CODE_SESSION_ID", "CLAUDE_SESSION_ID"].iter().any(|key| std::env::var(key).as_deref() == Ok(id))
    });
    if as_json {
        println!("{}", serde_json::to_string_pretty(&next)?);
    } else if for_agent {
        println!("{}", next["request"].as_str().filter(|r| !r.is_empty()).unwrap_or("No task for the agent."));
    } else {
        println!("{}", open_summary(&next).as_deref().unwrap_or("Nothing is left open."));
    }
    Ok(())
}

/// Questions for the user stay out of the message to the agent, but still count as open.
fn open_summary(next: &serde_json::Value) -> Option<String> {
    let items = next["open"].as_array().filter(|items| !items.is_empty())?;
    let mut lines = Vec::new();
    if let Some(request) = next["request"].as_str().filter(|s| !s.is_empty()) {
        lines.push(request.to_string());
    }
    for item in items.iter().filter(|i| i["say"] == "") {
        lines.push(format!("{}  {}", item["name"].as_str().unwrap_or_default(), item["why"].as_str().unwrap_or_default()));
    }
    Some(lines.join("\n"))
}

/// Tells hook mode what the user typed in the workbench, through the hook that Claude Code runs for what they type in the
/// session itself. That one also knows whether the session is in hook mode. `words` are those of `mail::from_user`, with the
/// user's own after the first empty line.
fn typed_here(event: &serde_json::Value, words: &str) {
    let (Some((_, text)), Some(plugin)) = (words.split_once("\n\n"), std::env::var_os("CLAUDE_PLUGIN_ROOT")) else { return };
    let said = serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": event["session_id"], "prompt": text, "typed": true});
    let hook = Command::new(PathBuf::from(plugin).join("hooks/hook.sh")).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let Ok(mut hook) = hook else { return };
    let _ = hook.stdin.take().map(|mut to| to.write_all(said.to_string().as_bytes()));
    // Claude Code waits 15 seconds for the message, and it has to arrive also when holdback does not answer.
    for _ in 0..60 {
        if !matches!(hook.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = hook.kill();
}

/// `holdback board`: opens the board of the newest session, or adds a number to it.
pub async fn board_cmd(args: &[String]) -> Result<()> {
    let mut track = config::Track::default();
    let (mut session, mut drop, mut list) = (None, None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |what: &str| it.next().cloned().with_context(|| format!("{a} needs {what}"));
        match a.as_str() {
            "--track" => track.label = value("a name for the number")?,
            "--command" => track.command = value("part of the command that prints it")?,
            "--pattern" => track.pattern = value("a regular expression with the number in its first group")?,
            "--goal" => track.goal = Some(value("a number")?.parse().context("--goal needs a number")?),
            "--untrack" => drop = Some(value("the name of the number")?),
            "--list" => list = true,
            "--session" => session = Some(value("a path or an id")?).filter(|s| !s.is_empty()),
            other => bail!("unknown board option {other:?} (use --track NAME --command TEXT --pattern REGEX [--goal N], --untrack NAME, --list, --session ID)"),
        }
    }
    let desk = desk::Desk::at(None, None, None);
    if let Some(name) = drop {
        return desk.track(&name, None);
    }
    if list {
        for t in desk.tracked() {
            println!("{}: {:?} in {:?}{}", t.label, t.pattern, t.command, t.goal.map_or(String::new(), |g| format!(", goal {g}")));
        }
        return Ok(());
    }
    if !track.label.is_empty() {
        if track.command.is_empty() || track.pattern.is_empty() {
            bail!("--track needs --command, a part of the command that prints the number, and --pattern, a regular expression with the number in its first group");
        }
        fancy_regex::Regex::new(&track.pattern).context("--pattern is not a valid regular expression")?;
        let label = track.label.clone();
        desk.track(&label, Some(track))?;
        // So that whoever added it sees at once whether the pattern finds anything.
        let found = desk.with(session.as_deref())?.values_of(&label).unwrap_or_default();
        println!("{label}: {}", found.last().map_or_else(|| "on the board. The number appears after the next run of the command".to_string(), |last| format!("on the board. {} so far, the last one is {last}", if found.len() == 1 { "1 value".into() } else { format!("{} values", found.len()) })));
        return Ok(());
    }
    let session = match session {
        Some(s) => s,
        None => desk.newest()?,
    };
    watch::watch_cmd(&["--background".into(), "--board".into(), "--session".into(), session]).await?;
    println!("The board is open in the browser.");
    Ok(())
}

pub fn audit_cmd(args: &[String]) -> Result<()> {
    let mut session: Option<PathBuf> = None;
    let mut repo_dir: Option<PathBuf> = None;
    let mut coverage_path: Option<PathBuf> = None;
    let mut as_json = false;
    let mut all_turns = false;
    let mut strict = false;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--session" => session = Some(PathBuf::from(it.next().context("--session needs a path")?)),
            _ if a.starts_with("--session=") => session = Some(PathBuf::from(&a[10..])),
            "--repo" => repo_dir = Some(PathBuf::from(it.next().context("--repo needs a directory")?)),
            _ if a.starts_with("--repo=") => repo_dir = Some(PathBuf::from(&a[7..])),
            "--coverage" => coverage_path = Some(PathBuf::from(it.next().context("--coverage needs a path")?)),
            _ if a.starts_with("--coverage=") => coverage_path = Some(PathBuf::from(&a[11..])),
            "--json" => as_json = true,
            "--all-turns" => all_turns = true,
            "--fail-on-issues" => strict = true,
            other => bail!("unknown audit option {other:?} (use --session PATH, --repo DIR, --coverage PATH, --json, --all-turns, --fail-on-issues)"),
        }
    }

    let base_dir = repo_dir.clone().unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let session_path = match session {
        Some(p) => p,
        None => {
            let repo_probe = git::RepoContext::discover(&base_dir);
            trace::discover_latest_session(&repo_probe.root).with_context(|| {
                format!(
                    "no agent transcript found for {} (pass --session PATH to analyze a specific transcript)",
                    repo_probe.root.display()
                )
            })?
        }
    };

    let desk = desk::Desk::at(repo_dir.clone(), Some(session_path.clone()), coverage_path.clone());
    let (parsed, repo, cfg) = match load_session_and_repo(&session_path, repo_dir, base_dir) {
        Ok(loaded) => loaded,
        Err(e) => {
            // A session that cannot be read still answers in JSON, so a script does not take silence for a pass.
            if as_json && let Some(unreadable) = e.downcast_ref::<trace::UnreadableSession>() {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"error": unreadable.to_string(), "evidence": unreadable.to_json()}))?);
            }
            return Err(e);
        }
    };
    let violations = steer::check_lock_violations(&repo);
    let report = ledger::build_report_with_options(&parsed, &repo, violations, &cfg, coverage_path.as_deref());

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report.to_json())?);
        return if strict { settled(&desk, &report) } else { Ok(()) };
    }

    println!(
        "holdback audit [{}] {} ({} turns, {} with code edits)",
        report.harness,
        repo.root.file_name().and_then(|n| n.to_str()).unwrap_or("repo"),
        report.total_turns,
        report.code_edit_turns
    );
    println!(
        "  noise compression: {} tool calls -> {} unique code files ({:.1}% collapsed) | checks: {} | compactions: {}",
        report.total_tool_calls,
        report.unique_code_files,
        report.compression_pct,
        report.check_events,
        report.compactions
    );
    if !report.evidence.is_complete() {
        println!("  evidence:          INCOMPLETE, this session cannot be judged");
        for issue in &report.evidence.issues {
            println!("                     - {}: {}", issue.code, issue.detail);
        }
        if let Some(step) = report.evidence.recovery() {
            println!("  next step:         {step}");
        }
    }
    if report.outbound_sightings > 0 {
        println!("  outbound privacy:  {} masked redaction sightings logged locally", report.outbound_sightings);
    }
    if report.coverage.available() {
        let total = report.coverage.covered_changed_lines + report.coverage.uncovered_changed_lines;
        let pct = report.coverage.coverage_pct().map_or_else(|| "-".into(), |p| format!("{p:.1}%"));
        println!(
            "  diff coverage:     {}/{total} changed lines hit ({pct}) from {}",
            report.coverage.covered_changed_lines,
            report.coverage.sources.join(", ")
        );
        if !report.coverage.missing_files.is_empty() {
            println!("  no coverage data:  {} (unmeasured, not uncovered)", report.coverage.missing_files.join(", "));
        }
    } else if !report.coverage.stale_sources.is_empty() {
        println!("  diff coverage:     ignored stale report(s): {}", report.coverage.stale_sources.join(", "));
    }

    if !report.semantic_units.is_empty() {
        println!("\nSemantic Change Units (ordered by risk):");
        for u in &report.semantic_units {
            let syms = if u.symbols.is_empty() {
                String::new()
            } else {
                format!(" | symbols: {}", u.symbols.iter().take(5).cloned().collect::<Vec<_>>().join(", "))
            };
            let rel = if u.related_units.is_empty() {
                String::new()
            } else {
                format!(" | linked: {}", u.related_units.join(", "))
            };
            println!(
                "  [{:6}] {} ({}, {} edit(s), hash {}){}{}",
                u.risk.to_uppercase(),
                u.title,
                u.id,
                u.edit_count,
                u.fingerprint,
                syms,
                rel
            );
            for f in &u.files {
                println!("           - {f}");
            }
        }
    }

    if report.alerts.is_empty() {
        println!("\nVerification Ledger: clean (0 alerts)");
    } else {
        println!("\nVerification Ledger ({} alert(s)):", report.alerts.len());
        for a in &report.alerts {
            let step_s = a.step.map_or_else(|| "-".into(), |s| format!("S{s}"));
            println!("  [{:4}] T{:02} {:>4} {:28} {}", a.severity.to_uppercase(), a.turn, step_s, a.code, a.summary);
            if !a.evidence.is_empty() {
                println!("         evidence: {}", a.evidence);
            }
        }
    }

    if all_turns && !report.turns.is_empty() {
        println!("\nPer-turn summary:");
        for t in &report.turns {
            println!(
                "  T{:02} [{:10}] tools={:3} files={:2} checks={}/{} comp={} | {}",
                t.turn_idx,
                t.status,
                t.tool_calls,
                t.code_files.len(),
                t.checks_passed,
                t.checks_passed + t.checks_failed,
                t.compactions,
                t.prompt_preview
            );
        }
    }

    if strict { settled(&desk, &report) } else { Ok(()) }
}

/// Fails while the session has something open, by the same list that the workbench shows.
fn settled(desk: &desk::Desk, report: &ledger::AuditReport) -> Result<()> {
    if !report.evidence.is_complete() {
        bail!("this session cannot be judged: its record is incomplete");
    }
    match open_summary(&desk.next()?) {
        None => Ok(()),
        Some(request) => bail!("still open: {request}"),
    }
}

pub fn lock_cmd(args: &[String]) -> Result<()> {
    let mut repo_dir: Option<PathBuf> = None;
    let mut unit_id: Option<String> = None;
    let mut files: Vec<String> = Vec::new();
    let mut note = String::new();
    let mut list = false;
    let mut clear = false;
    let mut unlock_id: Option<String> = None;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--repo" => repo_dir = Some(PathBuf::from(it.next().context("--repo needs a directory")?)),
            "--id" | "--unit" => unit_id = Some(it.next().context("--id needs a unit name")?.clone()),
            "--file" => files.push(it.next().context("--file needs a path")?.clone()),
            "--note" => note = it.next().context("--note needs text")?.clone(),
            "--list" => list = true,
            "--clear" => clear = true,
            "--unlock" => unlock_id = Some(it.next().context("--unlock needs a lock id")?.clone()),
            other if !other.starts_with('-') => files.push(other.to_string()),
            other => bail!("unknown lock option {other:?} (use --file PATH..., --id NAME, --note TEXT, --list, --unlock ID, --clear)"),
        }
    }

    let base_dir = repo_dir.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let repo = git::RepoContext::discover(&base_dir);

    if clear {
        let n = steer::clear_locks(&repo)?;
        println!("cleared {n} lock(s)");
        return Ok(());
    }
    if let Some(id) = unlock_id {
        if steer::unlock(&repo, &id)? {
            println!("unlocked `{id}`");
        } else {
            println!("no lock named `{id}`");
        }
        return Ok(());
    }
    if list || files.is_empty() {
        let locks = steer::load_locks(&repo);
        if locks.is_empty() {
            println!("no locked units in {}", repo.root.display());
            return Ok(());
        }
        let violations = steer::check_lock_violations(&repo);
        for l in &locks {
            let f_list: Vec<&str> = l.files.keys().map(String::as_str).collect();
            println!("  {} -> {} {}", l.id, f_list.join(", "), if l.note.is_empty() { String::new() } else { format!("({})", l.note) });
        }
        if !violations.is_empty() {
            println!("\nLock violations detected:");
            for v in &violations {
                println!("  ! {}: {}", v.summary, v.evidence);
            }
        }
        return Ok(());
    }

    let id = unit_id.unwrap_or_else(|| format!("lock:{}", files[0]));
    let entry = steer::lock_files(&repo, &id, &files, &note)?;
    println!("locked `{}` ({} file(s))", entry.id, entry.files.len());
    Ok(())
}

pub fn steer_cmd(args: &[String]) -> Result<()> {
    let mut session: Option<PathBuf> = None;
    let mut repo_dir: Option<PathBuf> = None;
    let mut coverage_path: Option<PathBuf> = None;
    let mut rejections: Vec<String> = Vec::new();

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--session" => session = Some(PathBuf::from(it.next().context("--session needs a path")?)),
            _ if a.starts_with("--session=") => session = Some(PathBuf::from(&a[10..])),
            "--repo" => repo_dir = Some(PathBuf::from(it.next().context("--repo needs a directory")?)),
            _ if a.starts_with("--repo=") => repo_dir = Some(PathBuf::from(&a[7..])),
            "--coverage" => coverage_path = Some(PathBuf::from(it.next().context("--coverage needs a path")?)),
            _ if a.starts_with("--coverage=") => coverage_path = Some(PathBuf::from(&a[11..])),
            "--reject" => rejections.push(it.next().context("--reject needs text")?.clone()),
            other => bail!("unknown steer option {other:?} (use --session PATH, --repo DIR, --coverage PATH, --reject TEXT)"),
        }
    }

    let base_dir = repo_dir.clone().unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let session_path = match session {
        Some(p) => p,
        None => {
            let repo_probe = git::RepoContext::discover(&base_dir);
            trace::discover_latest_session(&repo_probe.root)
                .with_context(|| format!("no transcript found for {}", repo_probe.root.display()))?
        }
    };
    let (parsed, repo, cfg) = load_session_and_repo(&session_path, repo_dir, base_dir)?;
    let violations = steer::check_lock_violations(&repo);
    let report = ledger::build_report_with_options(&parsed, &repo, violations, &cfg, coverage_path.as_deref());
    print!("{}", steer::build_steering_packet(&repo, &report, &rejections));
    Ok(())
}
