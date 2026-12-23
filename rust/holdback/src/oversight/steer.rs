//! Lock-and-Steer state store and structured steering packet generator.
//! Stores locked verified files/units in `<git-dir>/holdback-locks.json` so the working tree stays clean.
use crate::oversight::git::RepoContext;
use crate::oversight::ledger::{Alert, AuditReport};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct LockEntry {
    pub id: String,
    pub files: BTreeMap<String, String>, // repo-relative path -> sha256 at lock time
    pub note: String,
    pub created_unix: u64,
}

pub fn locks_path(repo: &RepoContext) -> PathBuf {
    match &repo.git_dir {
        Some(gd) => gd.join("holdback-locks.json"),
        None => repo.root.join(".holdback-locks.json"),
    }
}

pub fn load_locks(repo: &RepoContext) -> Vec<LockEntry> {
    let p = locks_path(repo);
    let Ok(raw) = std::fs::read_to_string(&p) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return Vec::new() };
    let mut out = Vec::new();
    for item in v["locks"].as_array().into_iter().flatten() {
        let id = item["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        let mut files = BTreeMap::new();
        if let Some(obj) = item["files"].as_object() {
            for (k, hv) in obj {
                if let Some(h) = hv.as_str() {
                    files.insert(k.clone(), h.to_string());
                }
            }
        }
        out.push(LockEntry {
            id,
            files,
            note: item["note"].as_str().unwrap_or("").to_string(),
            created_unix: item["created_unix"].as_u64().unwrap_or(0),
        });
    }
    out
}

pub fn save_locks(repo: &RepoContext, locks: &[LockEntry]) -> Result<()> {
    let p = locks_path(repo);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = json!({
        "version": 1,
        "locks": locks.iter().map(|l| json!({
            "id": l.id,
            "files": l.files,
            "note": l.note,
            "created_unix": l.created_unix,
        })).collect::<Vec<_>>(),
    });
    std::fs::write(&p, serde_json::to_string_pretty(&body)?)
        .with_context(|| format!("write {}", p.display()))?;
    Ok(())
}

pub fn lock_files(repo: &RepoContext, id: &str, rel_files: &[String], note: &str) -> Result<LockEntry> {
    if rel_files.is_empty() {
        bail!("no repo files specified to lock");
    }
    let mut hashes = BTreeMap::new();
    for f in rel_files {
        let rel = repo.repo_relative(f).unwrap_or_else(|| f.clone());
        let hash = repo
            .file_sha256(&rel)
            .with_context(|| format!("cannot read `{rel}` in {} to compute lock hash", repo.root.display()))?;
        hashes.insert(rel, hash);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let entry = LockEntry {
        id: id.to_string(),
        files: hashes,
        note: note.to_string(),
        created_unix: now,
    };
    let mut locks = load_locks(repo);
    locks.retain(|l| l.id != id);
    locks.push(entry.clone());
    save_locks(repo, &locks)?;
    Ok(entry)
}

pub fn unlock(repo: &RepoContext, id: &str) -> Result<bool> {
    let mut locks = load_locks(repo);
    let before = locks.len();
    locks.retain(|l| l.id != id);
    save_locks(repo, &locks)?;
    Ok(locks.len() < before)
}

pub fn clear_locks(repo: &RepoContext) -> Result<usize> {
    let locks = load_locks(repo);
    let n = locks.len();
    save_locks(repo, &[])?;
    Ok(n)
}

/// Every lock with the files that are no longer as they were when they were locked.
pub fn broken_locks(repo: &RepoContext) -> Vec<(LockEntry, Vec<String>)> {
    let changed = |lock: &LockEntry| lock.files.iter().filter(|(rel, hash)| repo.file_sha256(rel).as_ref() != Some(*hash)).map(|(rel, _)| rel.clone()).collect::<Vec<_>>();
    load_locks(repo).into_iter().map(|lock| (changed(&lock), lock)).filter(|(files, _)| !files.is_empty()).map(|(files, lock)| (lock, files)).collect()
}

/// Compare every locked file's current SHA-256 on disk against its locked snapshot.
pub fn check_lock_violations(repo: &RepoContext) -> Vec<Alert> {
    broken_locks(repo)
        .into_iter()
        .map(|(lock, changed)| {
            let note = if lock.note.is_empty() { String::new() } else { format!(" [note: {}]", lock.note) };
            let how = |rel: &String| format!("{rel} ({})", if repo.root.join(rel).exists() { "modified" } else { "deleted" });
            Alert {
                code: "A6_LOCK_VIOLATION",
                severity: "high",
                turn: 0,
                step: None,
                summary: format!("Locked unit `{}` was modified{note}", lock.id),
                evidence: changed.iter().map(how).collect::<Vec<_>>().join(", "),
                files: lock.files.keys().cloned().collect(),
            }
        })
        .collect()
}

/// Build a concise, structured steering packet to paste or inject into Claude Code / Codex / OpenCode / T3 Code / Orca.
pub fn build_steering_packet(repo: &RepoContext, report: &AuditReport, rejections: &[String]) -> String {
    let locks = load_locks(repo);
    let mut out = String::new();
    out.push_str("# Steering Constraints (from holdback audit)\n\n");

    if !locks.is_empty() {
        out.push_str("## Locked file groups (DO NOT MODIFY)\n");
        for l in &locks {
            let files: Vec<&str> = l.files.keys().map(String::as_str).collect();
            let note = if l.note.is_empty() { String::new() } else { format!(" ({})", l.note) };
            out.push_str(&format!("- `{}`: {}{note}\n", l.id, files.join(", ")));
        }
        out.push('\n');
    }

    if !rejections.is_empty() {
        out.push_str("## Rejected assumptions / requested changes\n");
        for r in rejections {
            out.push_str(&format!("- {r}\n"));
        }
        out.push('\n');
    }

    let action_alerts: Vec<&Alert> = report
        .alerts
        .iter()
        .filter(|a| matches!(a.severity, "high" | "medium"))
        .collect();
    if !action_alerts.is_empty() {
        out.push_str("## Verification gaps to resolve before finishing\n");
        for a in action_alerts.iter().take(12) {
            out.push_str(&format!("- [{}] (Turn {}) {} ({})\n", a.code, a.turn, a.summary, a.evidence));
        }
        out.push('\n');
    }

    out.push_str("Re-run the relevant unit tests after any final code edit, leave locked files untouched, and report exact command results.\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn lock_detects_post_lock_modification() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("hb-lock-test-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("lib.rs"), "fn ok() -> i32 { 1 }\n").unwrap();
        let repo = RepoContext {
            root: root.clone(),
            canon_root: root.canonicalize().ok(),
            git_dir: Some(root.join(".git")),
            tracked_files: HashSet::from(["lib.rs".to_string()]),
            dirty_files: HashSet::new(),
        };

        lock_files(&repo, "core:lib", &["lib.rs".into()], "verified unit").unwrap();
        assert!(check_lock_violations(&repo).is_empty());

        std::fs::write(root.join("lib.rs"), "fn ok() -> i32 { 2 }\n").unwrap();
        let v = check_lock_violations(&repo);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].code, "A6_LOCK_VIOLATION");

        let _ = std::fs::remove_dir_all(&root);
    }
}
