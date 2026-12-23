//! Line-coverage mapping onto changed diff hunks (LCOV, coverage.py JSON, cargo llvm-cov JSON, Go coverprofile).
use crate::oversight::config::OversightConfig;
use crate::oversight::git::{RepoContext, is_logic_rel};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

const DEFAULT_COVERAGE_PATHS: &[&str] = &[
    "lcov.info",
    "coverage/lcov.info",
    "target/llvm-cov/lcov.info",
    "coverage.json",
    "coverage/coverage.json",
    "llvm-cov.json",
    "coverage.out",
];

#[derive(Debug, Clone, Default)]
pub struct FileCoverage {
    pub covered: Vec<usize>,
    pub uncovered: Vec<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct CoverageReport {
    pub sources: Vec<String>,
    pub stale_sources: Vec<String>,
    pub files: BTreeMap<String, FileCoverage>,
    pub covered_changed_lines: usize,
    pub uncovered_changed_lines: usize,
    /// Changed logic files the coverage report has no data for. Their lines are unmeasured, not uncovered.
    pub missing_files: Vec<String>,
}

impl CoverageReport {
    pub fn available(&self) -> bool {
        !self.sources.is_empty()
    }

    pub fn coverage_pct(&self) -> Option<f64> {
        let total = self.covered_changed_lines + self.uncovered_changed_lines;
        if total == 0 {
            None
        } else {
            Some(((self.covered_changed_lines as f64 / total as f64) * 1000.0).round() / 10.0)
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "status": if self.available() { "available" } else { "unavailable" },
            "sources": self.sources,
            "stale_sources": self.stale_sources,
            "covered_changed_lines": self.covered_changed_lines,
            "uncovered_changed_lines": self.uncovered_changed_lines,
            "coverage_pct": self.coverage_pct(),
            "missing_files": self.missing_files,
            "files": self.files.iter().map(|(k, fc)| (k.clone(), json!({
                "covered": fc.covered,
                "uncovered": fc.uncovered,
            }))).collect::<serde_json::Map<String, Value>>(),
        })
    }
}

/// Format sorted line numbers compactly, e.g. `[4, 5, 6, 12]` -> `"4-6, 12"`.
pub fn format_line_ranges(lines: &[usize]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    let mut start = lines[0];
    let mut prev = lines[0];
    for &n in &lines[1..] {
        if n == prev + 1 {
            prev = n;
        } else {
            if start == prev {
                parts.push(start.to_string());
            } else {
                parts.push(format!("{start}-{prev}"));
            }
            start = n;
            prev = n;
        }
    }
    if start == prev {
        parts.push(start.to_string());
    } else {
        parts.push(format!("{start}-{prev}"));
    }
    parts.join(", ")
}

/// Discover coverage artifacts and intersect executed/missing line counts with changed logic diff lines.
pub fn analyze_changed_coverage(
    repo: &RepoContext,
    config: &OversightConfig,
    explicit_coverage: Option<&Path>,
    edited_files: &[String],
) -> CoverageReport {
    let changed_lines = repo.current_diff_added_lines();
    let mut candidate_paths: Vec<(PathBuf, bool)> = Vec::new();
    if let Some(p) = explicit_coverage {
        let abs = if p.is_absolute() { p.to_path_buf() } else { repo.root.join(p) };
        if abs.exists() {
            candidate_paths.push((abs, true));
        }
    } else {
        let mut seen = BTreeSet::new();
        let search_list: Vec<&str> = if !config.coverage_paths.is_empty() {
            config.coverage_paths.iter().map(String::as_str).collect()
        } else {
            DEFAULT_COVERAGE_PATHS.to_vec()
        };
        for rel in search_list {
            let abs = repo.root.join(rel);
            if abs.is_file() && seen.insert(abs.clone()) {
                candidate_paths.push((abs, false));
            }
        }
    }

    if candidate_paths.is_empty() {
        return CoverageReport::default();
    }

    // Latest mtime of any edited or diff-changed logic file on disk.
    let mut latest_code_mtime: Option<SystemTime> = None;
    let mut all_logic_files: BTreeSet<&str> = BTreeSet::new();
    for f in edited_files {
        if is_logic_rel(f) {
            all_logic_files.insert(f.as_str());
        }
    }
    for f in changed_lines.keys() {
        if is_logic_rel(f) {
            all_logic_files.insert(f.as_str());
        }
    }
    for rel in &all_logic_files {
        if let Ok(mt) = repo.root.join(rel).metadata().and_then(|m| m.modified()) {
            latest_code_mtime = Some(match latest_code_mtime {
                Some(prev) if prev > mt => prev,
                _ => mt,
            });
        }
    }

    let mut line_hits: BTreeMap<String, BTreeMap<usize, u64>> = BTreeMap::new();
    let mut report = CoverageReport::default();

    for (abs, is_explicit) in candidate_paths {
        let label = abs
            .strip_prefix(&repo.root)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| abs.display().to_string());

        // Reject stale auto-discovered coverage files so edits made after coverage do not look covered.
        if !is_explicit
            && let (Some(code_mt), Ok(cov_mt)) = (latest_code_mtime, abs.metadata().and_then(|m| m.modified()))
            && code_mt > cov_mt + Duration::from_secs(2)
        {
            report.stale_sources.push(label);
            continue;
        }

        let Ok(raw) = std::fs::read_to_string(&abs) else { continue };
        let before_entries: usize = line_hits.values().map(BTreeMap::len).sum();
        parse_coverage_text(&raw, repo, &mut line_hits);
        let after_entries: usize = line_hits.values().map(BTreeMap::len).sum();
        if after_entries > before_entries || !line_hits.is_empty() {
            report.sources.push(label);
        }
    }

    if report.sources.is_empty() {
        return report;
    }

    for (rel, added) in &changed_lines {
        if !is_logic_rel(rel) {
            continue;
        }
        let Some(hits_map) = line_hits.get(rel) else {
            report.missing_files.push(rel.clone());
            continue;
        };
        let mut covered = Vec::new();
        let mut uncovered = Vec::new();
        for &ln in added {
            if let Some(&hits) = hits_map.get(&ln) {
                if hits > 0 {
                    covered.push(ln);
                } else {
                    uncovered.push(ln);
                }
            }
        }
        if !covered.is_empty() || !uncovered.is_empty() {
            report.covered_changed_lines += covered.len();
            report.uncovered_changed_lines += uncovered.len();
            report.files.insert(rel.clone(), FileCoverage { covered, uncovered });
        }
    }

    report
}

/// Where the coverage reports of a repository may be.
pub fn reports(repo: &RepoContext, config: &OversightConfig, explicit: Option<&Path>) -> Vec<PathBuf> {
    let listed: Vec<PathBuf> = match explicit {
        Some(p) => vec![p.to_path_buf()],
        None if config.coverage_paths.is_empty() => DEFAULT_COVERAGE_PATHS.iter().map(PathBuf::from).collect(),
        None => config.coverage_paths.iter().map(PathBuf::from).collect(),
    };
    listed.iter().map(|p| repo.root.join(p)).collect()
}

/// What the coverage reports say about `files`: whether each line ran. A report older than a file says nothing about
/// it. Also returns whether any report could be read at all.
pub fn lines_run(repo: &RepoContext, config: &OversightConfig, explicit: Option<&Path>, files: &[String]) -> (BTreeMap<String, BTreeMap<usize, bool>>, bool) {
    type Lines = BTreeMap<String, BTreeMap<usize, u64>>;
    static READ: Mutex<BTreeMap<PathBuf, (SystemTime, Arc<Lines>)>> = Mutex::new(BTreeMap::new());
    let changed = |p: &Path| p.metadata().and_then(|m| m.modified()).ok();
    let (mut out, mut any) = (BTreeMap::new(), false);
    for path in reports(repo, config, explicit) {
        let Some(written) = changed(&path) else { continue };
        let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
        let known = read.get(&path).filter(|(at, _)| *at == written).map(|(_, l)| l.clone());
        let lines = known.unwrap_or_else(|| {
            let mut lines = Lines::new();
            parse_coverage_text(&std::fs::read_to_string(&path).unwrap_or_default(), repo, &mut lines);
            let lines = Arc::new(lines);
            read.insert(path.clone(), (written, lines.clone()));
            lines
        });
        drop(read);
        any |= !lines.is_empty();
        for rel in files {
            if let Some(hits) = lines.get(rel)
                && changed(&repo.root.join(rel)).is_some_and(|at| at <= written + Duration::from_secs(2))
            {
                let entry: &mut BTreeMap<usize, bool> = out.entry(rel.clone()).or_default();
                for (n, count) in hits {
                    *entry.entry(*n).or_default() |= *count > 0;
                }
            }
        }
    }
    (out, any)
}

fn resolve_cov_path(raw_path: &str, repo: &RepoContext) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rel) = repo.repo_relative(trimmed) {
        return Some(rel);
    }
    // Go coverprofiles prefix files with module path (e.g. github.com/org/repo/pkg/a.go).
    let norm = trimmed.replace('\\', "/");
    let mut slice = norm.as_str();
    while let Some((_, rest)) = slice.split_once('/') {
        if repo.tracked_files.contains(rest) || repo.dirty_files.contains(rest) || repo.root.join(rest).exists() {
            return Some(rest.to_string());
        }
        slice = rest;
    }
    None
}

fn record_hit(map: &mut BTreeMap<String, BTreeMap<usize, u64>>, rel: &str, line: usize, hits: u64) {
    if line == 0 {
        return;
    }
    let entry = map.entry(rel.to_string()).or_default().entry(line).or_insert(0);
    if hits > *entry {
        *entry = hits;
    }
}

pub fn parse_coverage_text(raw: &str, repo: &RepoContext, map: &mut BTreeMap<String, BTreeMap<usize, u64>>) {
    let trimmed = raw.trim_start();
    if trimmed.starts_with('{') {
        parse_json_coverage(trimmed, repo, map);
    } else if trimmed.starts_with("mode:") {
        parse_go_coverprofile(trimmed, repo, map);
    } else if trimmed.contains("SF:") && trimmed.contains("DA:") {
        parse_lcov(trimmed, repo, map);
    }
}

fn parse_lcov(raw: &str, repo: &RepoContext, map: &mut BTreeMap<String, BTreeMap<usize, u64>>) {
    let mut cur_rel: Option<String> = None;
    for line in raw.lines() {
        let l = line.trim();
        if let Some(sf) = l.strip_prefix("SF:") {
            cur_rel = resolve_cov_path(sf, repo);
        } else if let Some(da) = l.strip_prefix("DA:") {
            if let Some(rel) = cur_rel.as_deref() {
                let mut parts = da.split(',');
                if let (Some(ln_s), Some(hits_s)) = (parts.next(), parts.next())
                    && let (Ok(ln), Ok(hits)) = (ln_s.trim().parse::<usize>(), hits_s.trim().parse::<u64>())
                {
                    record_hit(map, rel, ln, hits);
                }
            }
        } else if l == "end_of_record" {
            cur_rel = None;
        }
    }
}

fn parse_go_coverprofile(raw: &str, repo: &RepoContext, map: &mut BTreeMap<String, BTreeMap<usize, u64>>) {
    for line in raw.lines().skip(1) {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        // Format: path/to/file.go:10.2,14.5 3 1
        let mut ws = l.split_whitespace();
        let (Some(loc), Some(_stmts), Some(cnt_s)) = (ws.next(), ws.next(), ws.next()) else { continue };
        let Ok(hits) = cnt_s.parse::<u64>() else { continue };
        let Some((path_part, span_part)) = loc.rsplit_once(':') else { continue };
        let Some((start_pos, end_pos)) = span_part.split_once(',') else { continue };
        let Ok(start_ln) = start_pos.split('.').next().unwrap_or("").parse::<usize>() else { continue };
        let Ok(end_ln) = end_pos.split('.').next().unwrap_or("").parse::<usize>() else { continue };
        let Some(rel) = resolve_cov_path(path_part, repo) else { continue };
        for ln in start_ln..=end_ln.max(start_ln) {
            record_hit(map, &rel, ln, hits);
        }
    }
}

fn parse_json_coverage(raw: &str, repo: &RepoContext, map: &mut BTreeMap<String, BTreeMap<usize, u64>>) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else { return };

    // Format A: Python coverage.py JSON (`{"files": {"src/a.py": {"executed_lines": [...], "missing_lines": [...]}}}`)
    if let Some(files) = val.get("files").and_then(|v| v.as_object()) {
        for (path, info) in files {
            let Some(rel) = resolve_cov_path(path, repo) else { continue };
            for ln in info["missing_lines"].as_array().into_iter().flatten().filter_map(|v| v.as_u64()) {
                record_hit(map, &rel, ln as usize, 0);
            }
            for ln in info["executed_lines"].as_array().into_iter().flatten().filter_map(|v| v.as_u64()) {
                record_hit(map, &rel, ln as usize, 1);
            }
        }
        return;
    }

    // Format B: cargo llvm-cov --json (`{"data": [{"files": [{"filename": "...", "segments": [[line, col, count, has_count, ...]]}]}]}`)
    if let Some(data) = val.get("data").and_then(|v| v.as_array()) {
        for item in data {
            for f in item["files"].as_array().into_iter().flatten() {
                let Some(fname) = f["filename"].as_str() else { continue };
                let Some(rel) = resolve_cov_path(fname, repo) else { continue };
                for seg in f["segments"].as_array().into_iter().flatten() {
                    let Some(arr) = seg.as_array() else { continue };
                    if arr.len() < 4 {
                        continue;
                    }
                    let has_count = arr[3].as_bool().unwrap_or_else(|| arr[3].as_u64().unwrap_or(0) != 0);
                    if !has_count {
                        continue;
                    }
                    if let (Some(ln), Some(cnt)) = (arr[0].as_u64(), arr[2].as_u64()) {
                        record_hit(map, &rel, ln as usize, cnt);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn fake_repo(root: &Path, files: &[&str]) -> RepoContext {
        RepoContext {
            root: root.to_path_buf(),
            canon_root: root.canonicalize().ok(),
            git_dir: None,
            tracked_files: files.iter().map(|s| s.to_string()).collect(),
            dirty_files: HashSet::new(),
        }
    }

    #[test]
    fn parses_lcov_coverage_py_llvm_cov_and_go_coverprofile() {
        let root = std::env::temp_dir().join("hb-cov-unit");
        let repo = fake_repo(&root, &["src/tax.py", "src/auth.rs", "pkg/pay.go"]);

        let mut map = BTreeMap::new();
        parse_coverage_text(
            "TN:\nSF:src/tax.py\nDA:1,2\nDA:2,0\nDA:3,0\nend_of_record\n",
            &repo,
            &mut map,
        );
        assert_eq!(map["src/tax.py"][&1], 2);
        assert_eq!(map["src/tax.py"][&2], 0);

        let mut py_map = BTreeMap::new();
        parse_coverage_text(
            r#"{"files": {"src/tax.py": {"executed_lines": [1, 4], "missing_lines": [2, 3]}}}"#,
            &repo,
            &mut py_map,
        );
        assert_eq!(py_map["src/tax.py"][&1], 1);
        assert_eq!(py_map["src/tax.py"][&3], 0);

        let mut rust_map = BTreeMap::new();
        parse_coverage_text(
            r#"{"data": [{"files": [{"filename": "src/auth.rs", "segments": [[5, 1, 3, true, true], [8, 1, 0, true, true], [9, 1, 0, false, false]]}]}]}"#,
            &repo,
            &mut rust_map,
        );
        assert_eq!(rust_map["src/auth.rs"][&5], 3);
        assert_eq!(rust_map["src/auth.rs"][&8], 0);
        assert!(!rust_map["src/auth.rs"].contains_key(&9));

        let mut go_map = BTreeMap::new();
        parse_coverage_text(
            "mode: set\ngithub.com/acme/app/pkg/pay.go:10.2,12.5 2 0\ngithub.com/acme/app/pkg/pay.go:14.2,14.9 1 4\n",
            &repo,
            &mut go_map,
        );
        assert_eq!(go_map["pkg/pay.go"][&10], 0);
        assert_eq!(go_map["pkg/pay.go"][&12], 0);
        assert_eq!(go_map["pkg/pay.go"][&14], 4);
    }

    #[test]
    fn formats_compact_line_ranges() {
        assert_eq!(format_line_ranges(&[4, 5, 6, 12, 14, 15]), "4-6, 12, 14-15");
        assert_eq!(format_line_ranges(&[7]), "7");
        assert_eq!(format_line_ranges(&[]), "");
    }
}
