//! Inbound oversight subsystem: deterministic session auditing, semantic unit clustering,
//! claim-to-evidence verification, and lock-and-steer regression guards.
pub mod git;
pub mod ledger;
pub mod steer;
pub mod trace;
pub mod watch;

use anyhow::{Context, Result, bail};
use std::path::PathBuf;

/// The repository to audit: an explicit `--repo`, else the directory the session ran in while it still
/// exists, else `fallback`.
fn effective_repo_dir(explicit: Option<PathBuf>, session_cwd: &str, fallback: PathBuf) -> PathBuf {
    explicit.unwrap_or_else(|| {
        let cwd = PathBuf::from(session_cwd);
        if !session_cwd.is_empty() && cwd.exists() { cwd } else { fallback }
    })
}

pub fn audit_cmd(args: &[String]) -> Result<()> {
    let mut session: Option<PathBuf> = None;
    let mut repo_dir: Option<PathBuf> = None;
    let mut as_json = false;
    let mut all_turns = false;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--session" => session = Some(PathBuf::from(it.next().context("--session needs a path")?)),
            _ if a.starts_with("--session=") => session = Some(PathBuf::from(&a[10..])),
            "--repo" => repo_dir = Some(PathBuf::from(it.next().context("--repo needs a directory")?)),
            _ if a.starts_with("--repo=") => repo_dir = Some(PathBuf::from(&a[7..])),
            "--json" => as_json = true,
            "--all-turns" => all_turns = true,
            other => bail!("unknown audit option {other:?} (use --session PATH, --repo DIR, --json, --all-turns)"),
        }
    }

    let base_dir = repo_dir.clone().unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let session_path = match session {
        Some(p) => p,
        None => {
            let repo_probe = git::RepoContext::discover(&base_dir);
            trace::discover_latest_session(&repo_probe.root).with_context(|| {
                format!(
                    "no Claude Code or Codex transcript found for {} (pass --session PATH to analyze a specific transcript)",
                    repo_probe.root.display()
                )
            })?
        }
    };

    let parsed = trace::parse_session(&session_path)?;
    let repo = git::RepoContext::discover(&effective_repo_dir(repo_dir, &parsed.cwd, base_dir));
    let violations = steer::check_lock_violations(&repo);
    let report = ledger::build_report(&parsed, &repo, violations);

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report.to_json())?);
        return Ok(());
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
    if report.outbound_sightings > 0 {
        println!("  outbound privacy:  {} masked redaction sightings logged locally", report.outbound_sightings);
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

    Ok(())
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
    let mut rejections: Vec<String> = Vec::new();

    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--session" => session = Some(PathBuf::from(it.next().context("--session needs a path")?)),
            _ if a.starts_with("--session=") => session = Some(PathBuf::from(&a[10..])),
            "--repo" => repo_dir = Some(PathBuf::from(it.next().context("--repo needs a directory")?)),
            _ if a.starts_with("--repo=") => repo_dir = Some(PathBuf::from(&a[7..])),
            "--reject" => rejections.push(it.next().context("--reject needs text")?.clone()),
            other => bail!("unknown steer option {other:?} (use --session PATH, --repo DIR, --reject TEXT)"),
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
    let parsed = trace::parse_session(&session_path)?;
    let repo = git::RepoContext::discover(&effective_repo_dir(repo_dir, &parsed.cwd, base_dir));
    let violations = steer::check_lock_violations(&repo);
    let report = ledger::build_report(&parsed, &repo, violations);
    print!("{}", steer::build_steering_packet(&repo, &report, &rejections));
    Ok(())
}
