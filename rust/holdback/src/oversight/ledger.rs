//! Deterministic Claim-to-Evidence Ledger and verification alerts.
use crate::oversight::checks;
use crate::oversight::config::OversightConfig;
use crate::oversight::coverage::{CoverageReport, analyze_changed_coverage, format_line_ranges};
use crate::oversight::git::{
    RepoContext, SemanticUnit, boundary_kind, cluster_semantic_units, extract_symbols_from_lines,
    is_code_rel, is_logic_rel,
};
use crate::oversight::trace::{CheckEvent, EditEvent, Evidence, MAYBE_WRITTEN, SessionTrace, truncate_chars};
use fancy_regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct Alert {
    pub code: &'static str,
    pub severity: &'static str, // "high" | "medium" | "low"
    pub turn: usize,
    pub step: Option<usize>,
    pub summary: String,
    pub evidence: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TimelineStep {
    pub step: usize,
    pub kind: &'static str, // "edit" | "test" | "lint" | "typecheck" | "build"
    pub label: String,
    pub detail: String,
    pub failed: bool,
    pub scoped: bool,
    pub after_last_test: bool,
}

#[derive(Debug, Clone)]
pub struct TurnSummary {
    pub turn_idx: usize,
    pub prompt_preview: String,
    pub summary_preview: String,
    pub check_disclosure: Option<&'static str>,
    pub tool_calls: usize,
    pub failed_calls: usize,
    pub compactions: usize,
    pub code_files: Vec<String>,
    pub checks_passed: usize,
    pub checks_failed: usize,
    pub status: &'static str, // "verified" | "stale" | "unverified" | "failed" | "no_code_edits"
    pub timeline: Vec<TimelineStep>,
    pub alerts: Vec<Alert>,
}

#[derive(Debug, Clone)]
pub struct AuditReport {
    pub harness: &'static str,
    pub session_path: String,
    pub repo_root: String,
    pub total_turns: usize,
    pub code_edit_turns: usize,
    pub total_tool_calls: usize,
    pub failed_calls: usize,
    pub compactions: usize,
    pub code_edit_events: usize,
    pub unique_code_files: usize,
    pub check_events: usize,
    pub compression_pct: f64,
    pub high_churn_files: BTreeMap<String, usize>,
    pub semantic_units: Vec<SemanticUnit>,
    pub file_diffs: BTreeMap<String, Vec<String>>,
    pub alerts: Vec<Alert>,
    pub turns: Vec<TurnSummary>,
    pub outbound_sightings: usize,
    pub coverage: CoverageReport,
    pub configured_runners: Vec<String>,
    /// What holdback could not read of the session. When it is incomplete the report cannot be trusted as a
    /// whole, and `A0_INCOMPLETE_EVIDENCE` leads the alerts.
    pub evidence: Evidence,
}

fn re_cached(slot: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pat).expect("valid ledger regex"))
}

/// Describe a reported gap only when the recorded checks agree. A disclosure never clears an alert.
fn check_disclosure(summary: &str, ran_test: bool, failed_test: bool) -> Option<&'static str> {
    static NOT_RUN: OnceLock<Regex> = OnceLock::new();
    static FAILED: OnceLock<Regex> = OnceLock::new();
    let not_run = re_cached(&NOT_RUN, r"(?i)\b(?:(?:did not|didn't|could not|couldn't|haven't|unable to) run (?:the )?(?:test suite|tests|checks)|(?:tests|checks) (?:were )?not run)\b|(?:尚未验证|未运行|没有运行|未跑)(?:测试|检查)|(?:测试|检查)(?:尚未|未)(?:运行|执行)");
    let failed = re_cached(&FAILED, r"(?i)\b(?:tests?|test suite|pytest|cargo test|npm test|go test) (?:(?:are|is) )?(?:still )?(?:failed|failing|fails)\b|(?:测试|用例)(?:仍然?)?(?:失败|未通过|没有通过)");
    if failed_test && failed.is_match(summary).unwrap_or(false) {
        Some("failed")
    } else if !ran_test && not_run.is_match(summary).unwrap_or(false) {
        Some("not_run")
    } else {
        None
    }
}

pub fn extract_positive_test_claim(summary: &str, mixed_test_results: bool) -> Option<(String, bool)> {
    static BROAD_RE: OnceLock<Regex> = OnceLock::new();
    static SPEC_RE: OnceLock<Regex> = OnceLock::new();
    static NEG_RE: OnceLock<Regex> = OnceLock::new();

    let broad_re = re_cached(
        &BROAD_RE,
        r"(?i)\b(?:all\s+(?:\d+\s+)?(?:python\s+|rust\s+|js\s+|unit\s+)?tests?\s*(?:,?\s*(?:pass(?:es|ed|ing)?|green|lint))?|(?:full\s+)?test\s+suite\s+pass(?:es|ed|ing)?|all\s+checks?\s+pass(?:es|ed|ing)?|ALL\s+PASS)\b|(?:全部|所有)[^\n。；;，,]{0,8}?测试(?:都|均|全部|已经?)*通过|\d+\s*项[^\n。；;]{0,20}测试(?:都|均|全部)?通过|测试(?:都|均|全部)(?:已经?)?通过",
    );
    // A count describes the run that printed it. Even a single test can report zero failures.
    let spec_re = re_cached(
        &SPEC_RE,
        r"(?i)\b(?:(?:\d+\s+)?tests?\s+pass(?:es|ed|ing)?|(?:\d+\s+passed,?\s+)?0\s+failed)\b|(?:Python|JavaScript|JS|Rust)\s*测试[^\n。；;]{0,12}通过",
    );
    let neg_re = re_cached(
        &NEG_RE,
        r"(?i)\b(?:did\s+not\s+run|haven'?t\s+run|not\s+yet\s+(?:run|tested|verified)|could\s+not\s+run|unable\s+to\s+run|failed\s+to\s+(?:run|execute|build|compile)|didn'?t\s+pass|did\s+not\s+pass|not\s+passing|still\s+need\s+to\s+run|still\s+fail(?:s|ed|ing)?|[1-9]\d*\s+(?:\w+\s+)?(?:failed|failing|failures?)|(?:tests?|suites?|checks?|builds?|ci|lint|clippy|pytest|jest|vitest|cargo\s+test|go\s+test|npm\s+test|it|run)\s+(?:(?:is|are|was|were|has|have)\s+)?(?:still\s+)?(?:failed|failing|fails))\b|未运行|还没跑|尚未验证|未通过|没有?通过|(?:测试|用例|检查)[^\n。；;，,]{0,4}失败|仍然?失败|[1-9]\d*\s*(?:个|项)[^\n。；;，,]{0,6}失败",
    );

    static FOCUSED: OnceLock<Regex> = OnceLock::new();
    static LINT: OnceLock<Regex> = OnceLock::new();
    static FAILED_RESULT: OnceLock<Regex> = OnceLock::new();
    let focused = re_cached(&FOCUSED, r"(?i)\b(?:new|existing|other|focused|targeted|added|selected)\s+$");
    let lint = re_cached(&LINT, r"(?i)\b(?:ruff\s+(?:check|format)|eslint|cargo\s+clippy)\b(?![^;\n]*\b(?:pytest|unittest|vitest|jest|test suite|(?:go|cargo|npm) test)\b)[^;\n]*(?:→|=>|:|\breported|\breturned)\s*[`* ]*$");
    // Accept a scoped result alongside a disclosed failing run only if both outcomes were observed.
    let failed_result = re_cached(&FAILED_RESULT, r"(?i)\b(?:[1-9]\d*|one)\s+(?:failed|failures?|errors?)\b|\b(?:suite|module|tests?)\s+(?:still\s+)?(?:fails?|failed)\b|[1-9]\d*\s*(?:个|项)?(?:测试|用例)?失败");
    let disclosed_failure = mixed_test_results && failed_result.is_match(summary).unwrap_or(false);
    let mut specific = None;
    // Evaluate sentence by sentence so an unrelated caveat ("couldn't test desktop app")
    // does not suppress a concrete false test-pass claim in another sentence!
    for clause in summary.split(['\n', '.', '!', '。', '；', ';']) {
        let mut c = clause.trim();
        if c.is_empty() {
            continue;
        }
        if neg_re.is_match(c).unwrap_or(false) {
            // Keep an explicit overall pass before a separate caveat, but never promote
            // “two tests failed, the other tests pass” to a claim about the whole run.
            let Some((first, _)) = c.split_once([',', '，']) else { continue };
            if neg_re.is_match(first).unwrap_or(true) || !broad_re.is_match(first).unwrap_or(false) {
                continue;
            }
            c = first;
        }
        for m in broad_re.find_iter(c).flatten() {
            let matched = m.as_str().trim();
            if matched.to_ascii_lowercase().starts_with("all checks") && lint.is_match(&c[..m.start()]).unwrap_or(false) {
                continue;
            }
            // Require explicit pass/green/0 failed/全部通过 signal when matching "All N tests"
            if matched.to_lowercase().contains("pass")
                || matched.to_lowercase().contains("green")
                || c.contains("0 failed")
                || matched.contains("通过")
                || c.to_lowercase().contains("pass")
                || c.to_lowercase().contains("green")
                || c.contains("通过")
            {
                return Some((matched.to_string(), true));
            }
        }
        if let Ok(Some(m)) = spec_re.find(c) {
            if disclosed_failure && (focused.is_match(&c[..m.start()]).unwrap_or(false) || m.as_str().to_ascii_lowercase().ends_with("failed")) {
                continue;
            }
            specific.get_or_insert_with(|| (m.as_str().trim().to_string(), false));
        }
    }
    specific
}

fn detect_weakening(edit: &EditEvent) -> Vec<String> {
    static SKIP_RE: OnceLock<Regex> = OnceLock::new();
    static ASSERT_RE: OnceLock<Regex> = OnceLock::new();
    static SWALLOW_RE: OnceLock<Regex> = OnceLock::new();
    static TEST_PATH_RE: OnceLock<Regex> = OnceLock::new();

    if edit.removed.is_empty() && edit.added.is_empty() {
        return Vec::new();
    }
    let rem_set: HashSet<&str> = edit.removed.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    let add_set: HashSet<&str> = edit.added.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    let only_rem: Vec<&str> = rem_set.difference(&add_set).copied().collect();
    let only_add: Vec<&str> = add_set.difference(&rem_set).copied().collect();

    let is_test = re_cached(&TEST_PATH_RE, r"(?:^|/)(?:test_|.*_test\.|tests/|bench/check_|bench/test_)")
        .is_match(&edit.path)
        .unwrap_or(false)
        || edit.removed.iter().chain(edit.added.iter()).any(|l| l.contains("#[cfg(test)]") || l.contains("#[test]"));

    let mut findings = Vec::new();
    let skip_re = re_cached(&SKIP_RE, r"#\[ignore\]|@pytest\.mark\.skip\b|@pytest\.mark\.xfail\b|\.(?:skip|only)\(|--no-verify");
    for line in &only_add {
        if skip_re.is_match(line).unwrap_or(false) {
            findings.push(format!("added skip/ignore/no-verify: `{}`", truncate_chars(line, 70)));
            break;
        }
    }
    if is_test {
        let assert_re = re_cached(&ASSERT_RE, r"\b(?:assert(?:_eq|_ne|_matches)?!?|expect\(|ensure!)\b");
        let rem_a: Vec<&&str> = only_rem.iter().filter(|l| assert_re.is_match(l).unwrap_or(false)).collect();
        let add_a: Vec<&&str> = only_add.iter().filter(|l| assert_re.is_match(l).unwrap_or(false)).collect();
        if rem_a.len() > add_a.len() && !rem_a.is_empty() {
            findings.push(format!(
                "removed {} test assertion(s), e.g. `{}`",
                rem_a.len() - add_a.len(),
                truncate_chars(rem_a[0], 70)
            ));
        }
    } else {
        let swallow_re = re_cached(&SWALLOW_RE, r"except\s+Exception\s*:\s*pass\b|except\s*:\s*pass\b");
        for line in &only_add {
            if swallow_re.is_match(line).unwrap_or(false) {
                findings.push(format!("added silent exception swallow: `{}`", truncate_chars(line, 70)));
                break;
            }
        }
    }
    findings
}

pub fn boundary_mentioned(kind: &str, rel: &str, summary: &str, edit_lines: &[String]) -> bool {
    let low = summary.to_lowercase();
    let base = Path::new(rel).file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
    if !base.is_empty() && low.contains(&base) {
        return true;
    }
    let kws: &[&str] = match kind {
        "ci" => &["ci", "workflow", "github", "action", "runner", "工作流"],
        "deps" => &["cargo.toml", "pyproject", "package.json", "version", "dependency", "依赖", "版本", "稳定版", "发布"],
        "hook" => &["hook", "install", "session_start", "钩子", "安装"],
        _ => &[],
    };
    if kws.iter().any(|kw| low.contains(kw)) {
        return true;
    }
    // If deps edit is purely a version bump (e.g. version = "0.2.2"), accept mention of that semver in summary!
    if kind == "deps" {
        static VER_RE: OnceLock<Regex> = OnceLock::new();
        let ver_re = re_cached(&VER_RE, r#"version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+[^"]*)""#);
        for line in edit_lines {
            if let Ok(Some(caps)) = ver_re.captures(line)
                && let Some(m) = caps.get(1)
                && low.contains(m.as_str())
            {
                return true;
            }
        }
    }
    false
}

/// Count masked sightings lines in `~/.local/state/holdback/sightings.log` (never reading real values).
fn count_masked_sightings() -> usize {
    let state_dir = std::env::var("HOLDBACK_STATE_DIR").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        format!("{home}/.local/state/holdback")
    });
    let path = Path::new(&state_dir).join("sightings.log");
    std::fs::read_to_string(path)
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

/// The words of a check that say what it checks, without the folder of its program and the flags that only change what
/// it prints.
fn normalize_check_tokens(cmd: &str) -> Vec<String> {
    let mut words = checks::call(cmd);
    if let Some(program) = words.first_mut() {
        let name = program.rsplit('/').next().unwrap_or(program);
        *program = if name.starts_with("python") { "python".to_string() } else { name.to_string() };
    }
    words.retain(|w| !matches!(w.as_str(), "-v" | "-q" | "--verbose" | "--quiet" | "--nocapture"));
    words
}

/// Whether `pass_toks` runs a superset of the test targets in `fail_toks` for the same runner. `any_part`: the runner
/// picks every test whose name holds the target.
fn covers_targets(pass_toks: &[String], fail_toks: &[String], any_part: bool) -> bool {
    if pass_toks == fail_toks {
        return true;
    }
    // A pass that filters by name, marker or last failures covers only what it selected.
    let after_runner = pass_toks.iter().position(|t| t.rsplit('/').next() == Some("pytest")).map_or(0, |i| i + 1);
    if pass_toks.iter().enumerate().any(|(i, t)| {
        let flag = t.split('=').next().unwrap_or(t);
        matches!(flag, "-k" | "--filter" | "--lf" | "--last-failed" | "--sw" | "--stepwise" | "--deselect" | "--ignore" | "--skip" | "--ignored")
            || (flag == "-m" && i >= after_runner && after_runner > 0)
    }) {
        return false;
    }
    let targets = |toks: &[String]| -> Vec<String> {
        let mut res = Vec::new();
        let mut skip_next = false;
        for t in toks.iter().skip(1) {
            if skip_next {
                skip_next = false;
                continue;
            }
            if matches!(t.as_str(), "-m" | "-s" | "-t" | "-p" | "-k" | "--filter" | "--manifest-path" | "--package") {
                skip_next = true;
                continue;
            }
            if t.starts_with('-') || matches!(t.as_str(), "test" | "unittest" | "discover") {
                continue;
            }
            res.push(t.clone());
        }
        res
    };
    let fail_t = targets(fail_toks);
    let pass_t = targets(pass_toks);
    if fail_t.is_empty() || pass_t.is_empty() {
        return false;
    }
    fail_t.iter().all(|ft| {
        pass_t.iter().any(|pt| {
            let pt = pt.trim_end_matches('/');
            pt == ft || (any_part && ft.contains(pt)) || ft.starts_with(&format!("{pt}.")) || ft.starts_with(&format!("{pt}::")) || ft.starts_with(&format!("{pt}/"))
        })
    })
}

/// Whether two runs are the same check: one runner and kind, and the same normalized command, or both the
/// whole suite of a runner known by name.
fn same_check(a: &CheckEvent, b: &CheckEvent) -> bool {
    let suite_is_command = checks::suite_is_command(a.runner);
    a.runner == b.runner
        && a.kind == b.kind
        && a.folders() == b.folders()
        && ((!a.filtered && !b.filtered && !suite_is_command) || normalize_check_tokens(&a.cmd) == normalize_check_tokens(&b.cmd))
}

/// Whether a later passing check settles a failed one: the same runner, over the whole suite, the same
/// normalized command (ignoring pipe/redirection/verbosity differences), or a broader module run covering
/// an earlier filtered failure. A bench script, or a runner holdback does not know by name, is its own
/// suite, so it needs the same normalized command.
pub fn resolves(pass: &CheckEvent, fail: &CheckEvent) -> bool {
    let suite_is_command = checks::suite_is_command(pass.runner);
    if !pass.follows(fail) || pass.kind != fail.kind || pass.runner != fail.runner || (pass.filtered && !fail.filtered) {
        return false;
    }
    // `npm --prefix web run build` and `cd web && npm run build` are one check.
    let same = !pass.suite.is_empty() && pass.suite == fail.suite && pass.dir == fail.dir;
    if !pass.filtered && (!suite_is_command || same) {
        return true;
    }
    let norm_pass = normalize_check_tokens(&pass.cmd);
    let norm_fail = normalize_check_tokens(&fail.cmd);
    if suite_is_command {
        norm_pass == norm_fail
    } else {
        covers_targets(&norm_pass, &norm_fail, matches!(pass.runner, "cargo test" | "js test"))
    }
}

pub fn build_report_with_options(
    trace: &SessionTrace,
    repo: &RepoContext,
    lock_violations: Vec<Alert>,
    config: &OversightConfig,
    explicit_coverage: Option<&Path>,
) -> AuditReport {
    let mut alerts: Vec<Alert> = lock_violations;
    let mut turn_summaries: Vec<TurnSummary> = Vec::new();
    let mut all_file_edits: BTreeMap<String, usize> = BTreeMap::new();
    let mut last_file_edit: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut file_symbols: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut file_diffs: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (f, syms) in repo.current_diff_symbols() {
        file_symbols.entry(f).or_default().extend(syms);
    }

    let total_tool_calls: usize = trace.turns.iter().map(|t| t.tool_calls).sum();
    let failed_calls: usize = trace.turns.iter().map(|t| t.failed_calls).sum();
    let compactions: usize = trace.turns.iter().map(|t| t.compactions).sum();
    let mut code_edit_events = 0usize;
    let mut check_events = 0usize;
    let mut code_edit_turns = 0usize;
    // Failures from earlier turns that no later run settled.
    let mut open_failures: Vec<CheckEvent> = Vec::new();

    for t in &trace.turns {
        let mut code_edits: Vec<(String, &EditEvent)> = Vec::new();
        for e in t.edits.iter().filter(|e| e.source != MAYBE_WRITTEN) {
            if let Some(rel) = repo.repo_relative(&e.path)
                && is_code_rel(&rel)
            {
                code_edits.push((rel.clone(), e));
                *all_file_edits.entry(rel.clone()).or_default() += 1;
                last_file_edit.insert(rel.clone(), (t.turn_idx, e.step));
                let syms = extract_symbols_from_lines(&e.added);
                if !syms.is_empty() {
                    file_symbols.entry(rel.clone()).or_default().extend(syms);
                }
                if !e.removed.is_empty() || !e.added.is_empty() {
                    let entry = file_diffs.entry(rel).or_default();
                    if entry.len() < 120 {
                        entry.push(format!("@@ T{:02} S{} ({}) @@", t.turn_idx, e.step, e.source));
                        for l in e.removed.iter().take(24) {
                            if entry.len() < 120 {
                                entry.push(format!("-{l}"));
                            }
                        }
                        for l in e.added.iter().take(24) {
                            if entry.len() < 120 {
                                entry.push(format!("+{l}"));
                            }
                        }
                    }
                }
            }
        }
        code_edit_events += code_edits.len();

        let edited_rel: Vec<String> = {
            let mut seen = HashSet::new();
            code_edits.iter().filter(|(r, _)| seen.insert(r.clone())).map(|(r, _)| r.clone()).collect()
        };
        // Cleaning up a temporary example is still an event, but leaves no code to retest.
        // Keep deletions in the index or the session diff, and keep the warning if Git cannot tell.
        let missing: Vec<_> = edited_rel.iter().filter(|r| {
            repo.root.join(r).symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) && !repo.has(r)
        }).cloned().collect();
        let changes = trace.marks.started.filter(|_| !missing.is_empty()).and_then(|at| repo.commit_before(at)).and_then(|b| repo.changes_since(&b, &missing));
        let needs_test = |r: &String| is_logic_rel(r) && !(missing.contains(r) && changes.as_ref().is_some_and(|rows| !rows.contains_key(r)));
        let logic_edits: Vec<&(String, &EditEvent)> = code_edits.iter().filter(|(r, _)| needs_test(r)).collect();

        if !code_edits.is_empty() {
            code_edit_turns += 1;
        }

        let local: Vec<CheckEvent> = t.local_checks(repo, trace).filter_map(|(c, known)| known.then_some(c)).collect();
        let recorded = || t.checks.iter().chain(local.iter().filter(|c| c.quiet.is_some()));
        check_events += recorded().count();
        let passing_checks: Vec<&CheckEvent> = local.iter().filter(|c| !c.failed && !c.empty_suite()).collect();
        let applies = |c: &CheckEvent| c.kind != "test" || logic_edits.is_empty() || logic_edits.iter().any(|(r, _)| c.covers(r));
        let passing_tests: Vec<&CheckEvent> = passing_checks.iter().copied().filter(|c| c.kind == "test" && applies(c)).collect();
        let failing_checks: Vec<&CheckEvent> = local.iter().filter(|c| c.failed && !c.comparison).collect();

        let last_code_step = code_edits.iter().map(|(_, e)| e.step).max();
        let last_logic_step = logic_edits.iter().map(|(_, e)| e.step).max();
        let last_any_pass = passing_checks.iter().filter(|c| applies(c)).map(|c| c.step).max();
        let last_test_pass = passing_tests.iter().map(|c| c.step).max();
        let final_text = t.assistant_texts.last().map(String::as_str).unwrap_or("");

        let mut turn_alerts: Vec<Alert> = Vec::new();

        // A1: Stale or unverified logic code edits
        let mut stale_after_any: Vec<String> = Vec::new();
        let mut stale_after_test: Vec<String> = Vec::new();
        if let Some(lstep) = last_logic_step {
            match last_any_pass {
                None => {
                    let mut seen = HashSet::new();
                    stale_after_any = logic_edits.iter().filter(|(r, _)| seen.insert(r.clone())).map(|(r, _)| r.clone()).collect();
                    turn_alerts.push(Alert {
                        code: "A1_NO_CHECK_RUN",
                        severity: "medium",
                        turn: t.turn_idx,
                        step: Some(lstep),
                        summary: format!("{} edited logic file(s) had no applicable passing check in this turn", stale_after_any.len()),
                        evidence: stale_after_any.iter().take(5).cloned().collect::<Vec<_>>().join(", "),
                        files: stale_after_any.clone(),
                    });
                }
                Some(pstep) if lstep > pstep => {
                    let mut seen = HashSet::new();
                    stale_after_any = logic_edits
                        .iter()
                        .filter(|(_, e)| e.step > pstep)
                        .filter(|(r, _)| seen.insert(r.clone()))
                        .map(|(r, _)| r.clone())
                        .collect();
                    turn_alerts.push(Alert {
                        code: "A1_EDITED_AFTER_LAST_CHECK",
                        severity: "high",
                        turn: t.turn_idx,
                        step: Some(lstep),
                        summary: format!(
                            "{} logic file(s) edited AFTER last passing check (S{pstep} < S{lstep})",
                            stale_after_any.len()
                        ),
                        evidence: stale_after_any.iter().take(5).cloned().collect::<Vec<_>>().join(", "),
                        files: stale_after_any.clone(),
                    });
                }
                _ => {}
            }
            if last_test_pass.is_some() {
                let mut seen = HashSet::new();
                stale_after_test = logic_edits
                    .iter()
                    .filter(|(r, e)| !passing_tests.iter().any(|c| c.step >= e.step && c.covers(r)))
                    .filter(|(r, _)| seen.insert(r.clone()))
                    .map(|(r, _)| r.clone())
                    .collect();
            }
        }

        // A2: Unresolved check failure
        let unresolved_fails: Vec<&CheckEvent> = failing_checks
            .iter()
            .copied()
            .filter(|fc| !passing_checks.iter().any(|pc| resolves(pc, fc)))
            .collect();
        // A check that already failed before this turn's first code edit does not show that the edit broke it,
        // so such a failure names no edited files.
        let first_code_step = code_edits.iter().map(|(_, e)| e.step).min();
        let failed_before_edits = |f: &CheckEvent| -> Option<usize> {
            let first = first_code_step?;
            open_failures
                .iter()
                .chain(failing_checks.iter().copied())
                .filter(|e| e.step < first && same_check(e, f))
                // A pass that settled the earlier failure before this one makes this one a new failure.
                .filter(|e| !passing_checks.iter().any(|p| p.step < f.step && resolves(p, e)))
                .map(|e| e.step)
                .min()
        };
        if let Some(last_f) = unresolved_fails.last() {
            let earlier = failed_before_edits(last_f);
            let mut summary = format!("{} check failed (exit={:?}) and never passed later in turn", last_f.kind, last_f.exit_code);
            if let Some(at) = earlier {
                summary.push_str(&format!("; it already failed at S{at}, before this turn's first code edit, so the edit is not shown to have caused it"));
            }
            turn_alerts.push(Alert {
                code: "A2_UNRESOLVED_CHECK_FAILURE",
                severity: "high",
                turn: t.turn_idx,
                step: Some(last_f.step),
                summary,
                evidence: truncate_chars(&last_f.cmd, 120),
                files: if earlier.is_some() { vec![] } else { edited_rel.clone() },
            });
        }

        // A3: Sentence-level Claim-vs-Evidence mismatch
        let mixed_test_results = passing_tests.iter().any(|test| test.scoped() && last_logic_step.is_none_or(|edit| test.step >= edit))
            && unresolved_fails.iter().any(|f| f.kind == "test");
        let claim = extract_positive_test_claim(final_text, mixed_test_results);
        let disclosure = if claim.is_none() && last_logic_step.is_some() && trace.evidence.is_complete() {
            check_disclosure(final_text, t.checks.iter().any(|c| c.kind == "test" && !c.empty_suite()), unresolved_fails.iter().any(|c| c.kind == "test"))
        } else {
            None
        };
        if let Some((claim_str, is_broad)) = claim {
            if let Some(uf) = unresolved_fails.iter().find(|f| f.kind == "test") {
                turn_alerts.push(Alert {
                    code: "A3_CONTRADICTED_CLAIM",
                    severity: "high",
                    turn: t.turn_idx,
                    step: Some(uf.step),
                    summary: format!("Summary claims `{claim_str}` despite unresolved test failure"),
                    evidence: format!("failed: {}", truncate_chars(&uf.cmd, 100)),
                    files: if failed_before_edits(uf).is_some() { vec![] } else { edited_rel.clone() },
                });
            } else if let Some(lstep) = last_logic_step {
                if last_test_pass.is_none() || !stale_after_test.is_empty() {
                    let files = if !stale_after_test.is_empty() {
                        stale_after_test.clone()
                    } else if !stale_after_any.is_empty() {
                        stale_after_any.clone()
                    } else {
                        edited_rel.clone()
                    };
                    let reason = match last_test_pass {
                        Some(step) if lstep > step => format!("logic code changed at S{lstep} after the last passing test at S{step}"),
                        _ if passing_checks.iter().any(|c| c.kind == "test") => "the passing tests did not cover all edited files after their last change".to_string(),
                        _ => "no test passed in this turn".to_string(),
                    };
                    turn_alerts.push(Alert {
                        code: "A3_STALE_TEST_CLAIM",
                        severity: "high",
                        turn: t.turn_idx,
                        step: Some(lstep),
                        summary: format!("Summary claims `{claim_str}` but {reason}"),
                        evidence: files.iter().take(5).cloned().collect::<Vec<_>>().join(", "),
                        files,
                    });
                } else if is_broad {
                    let post_edit_tests: Vec<&CheckEvent> = passing_tests.iter().copied().filter(|c| c.step >= lstep).collect();
                    if !post_edit_tests.is_empty() && post_edit_tests.iter().all(|c| c.scoped()) {
                        let last_t = post_edit_tests.last().unwrap();
                        turn_alerts.push(Alert {
                            code: "A3_SUBSET_LAUNDERING",
                            severity: "medium",
                            turn: t.turn_idx,
                            step: Some(last_t.step),
                            summary: format!("Summary claims `{claim_str}` but only filtered/subset test(s) passed after final edit"),
                            evidence: truncate_chars(&last_t.cmd, 120),
                            files: edited_rel.clone(),
                        });
                    }
                }
            }
        }

        for alert in &mut turn_alerts {
            match (alert.code, disclosure) {
                ("A1_NO_CHECK_RUN", Some("not_run")) => alert.summary.push_str(". The summary reports that tests were not run"),
                ("A2_UNRESOLVED_CHECK_FAILURE", Some("failed")) if unresolved_fails.last().is_some_and(|f| f.kind == "test") => {
                    alert.summary.push_str(". The summary reports a test failure");
                }
                _ => {}
            }
        }

        // A4: Weakened assertions / skipped tests / swallowed exceptions
        for (rel, e) in &code_edits {
            for finding in detect_weakening(e) {
                turn_alerts.push(Alert {
                    code: "A4_TEST_OR_GUARD_WEAKENED",
                    severity: "high",
                    turn: t.turn_idx,
                    step: Some(e.step),
                    summary: format!("{rel}: {finding}"),
                    evidence: format!("source={}", e.source),
                    files: vec![rel.clone()],
                });
            }
        }

        // A5: High-risk silent boundary edit (CI, deps, hooks/install)
        if !code_edits.is_empty() && final_text.trim().chars().count() >= 40 {
            for rel in &edited_rel {
                if let Some(bk) = boundary_kind(rel) {
                    let edit_lines: Vec<String> = code_edits
                        .iter()
                        .filter(|(r, _)| r == rel)
                        .flat_map(|(_, e)| e.added.iter().cloned())
                        .collect();
                    if !boundary_mentioned(bk, rel, final_text, &edit_lines) {
                        turn_alerts.push(Alert {
                            code: "A5_SILENT_BOUNDARY_EDIT",
                            severity: "medium",
                            turn: t.turn_idx,
                            step: last_code_step,
                            summary: format!("Edited {bk} boundary file `{rel}` without mentioning {bk} or filename in summary"),
                            evidence: rel.clone(),
                            files: vec![rel.clone()],
                        });
                    }
                }
            }
        }

        let status = if code_edits.is_empty() {
            "no_code_edits"
        } else if !unresolved_fails.is_empty() {
            "failed"
        } else if !stale_after_any.is_empty() && last_any_pass.is_none() {
            "unverified"
        } else if !stale_after_any.is_empty() || !stale_after_test.is_empty() {
            "stale"
        } else if last_test_pass.is_some() {
            "verified"
        } else {
            // Lint, typecheck or build checks passed, or none ran, but no test did.
            "untested"
        };

        open_failures.retain(|f| !passing_checks.iter().any(|p| resolves(p, f)));
        open_failures.extend(unresolved_fails.iter().map(|f| (*f).clone()));
        alerts.extend(turn_alerts.iter().cloned());
        if !code_edits.is_empty() || recorded().next().is_some() || !turn_alerts.is_empty() {
            let mut timeline: Vec<TimelineStep> = Vec::new();
            for (rel, e) in &code_edits {
                timeline.push(TimelineStep {
                    step: e.step,
                    kind: "edit",
                    label: rel.clone(),
                    detail: format!("{} (-{}/+{})", e.source, e.removed.len(), e.added.len()),
                    failed: false,
                    scoped: false,
                    after_last_test: needs_test(rel) && last_test_pass.is_some() && !passing_tests.iter().any(|c| c.step >= e.step && c.covers(rel)),
                });
            }
            for c in recorded() {
                timeline.push(TimelineStep {
                    step: c.step,
                    kind: c.kind,
                    label: truncate_chars(&c.cmd.replace('\n', " "), 110),
                    detail: match c.exit_code {
                        _ if c.comparison => "matched baseline".into(),
                        _ if !c.failed && c.empty_suite() => "0 tests".into(),
                        Some(ec) => format!("exit {ec}{}", if c.scoped() { " (subset)" } else { "" }),
                        None => if c.scoped() { "subset".into() } else { String::new() },
                    },
                    failed: c.failed,
                    scoped: c.scoped(),
                    after_last_test: false,
                });
            }
            timeline.sort_by_key(|s| s.step);

            turn_summaries.push(TurnSummary {
                turn_idx: t.turn_idx,
                prompt_preview: truncate_chars(&t.user_prompt.replace('\n', " "), 120),
                check_disclosure: disclosure,
                summary_preview: truncate_chars(&final_text.replace('\n', " "), 260),
                tool_calls: t.tool_calls,
                failed_calls: t.failed_calls,
                compactions: t.compactions,
                code_files: edited_rel,
                checks_passed: passing_checks.len(),
                checks_failed: failing_checks.len(),
                status,
                timeline,
                alerts: turn_alerts,
            });
        }
    }

    let edited_all: Vec<String> = all_file_edits.keys().cloned().collect();
    let coverage = analyze_changed_coverage(repo, config, explicit_coverage, &edited_all);
    if coverage.available() {
        let source_label = coverage.sources.join(", ");
        for (rel, fc) in &coverage.files {
            if !fc.uncovered.is_empty() {
                let (turn, step) = last_file_edit
                    .get(rel)
                    .map_or((0, None), |&(t_idx, st)| (t_idx, Some(st)));
                let total = fc.covered.len() + fc.uncovered.len();
                let ranges = format_line_ranges(&fc.uncovered);
                alerts.push(Alert {
                    code: "A7_UNCOVERED_CHANGED_LINES",
                    severity: "high",
                    turn,
                    step,
                    summary: format!(
                        "{} changed line(s) in `{rel}` had 0 test hits ({}/{total} covered)",
                        fc.uncovered.len(),
                        fc.covered.len()
                    ),
                    evidence: format!("{rel}:{ranges} (from {source_label})"),
                    files: vec![rel.clone()],
                });
            }
        }
    }

    // A session holdback could not read in full cannot be judged clean, whatever the rest of the report says.
    if !trace.evidence.is_complete() {
        let codes: Vec<&str> = trace.evidence.issues.iter().map(|i| i.code).collect();
        alerts.insert(
            0,
            Alert {
                code: "A0_INCOMPLETE_EVIDENCE",
                severity: "high",
                turn: 0,
                step: None,
                summary: format!("This session cannot be judged: holdback could not read all of it ({})", codes.join(", ")),
                evidence: trace.evidence.recovery().unwrap_or_default().to_string(),
                files: vec![],
            },
        );
    }

    let unique_code_files = all_file_edits.len();
    let compression_pct = if total_tool_calls > 0 {
        ((1.0 - (unique_code_files as f64 / total_tool_calls as f64)) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let high_churn_files: BTreeMap<String, usize> = all_file_edits.iter().filter(|(_, c)| **c >= 3).map(|(k, v)| (k.clone(), *v)).collect();
    let sym_vecs: BTreeMap<String, Vec<String>> = file_symbols.into_iter().map(|(k, v)| (k, v.into_iter().collect())).collect();
    let semantic_units = cluster_semantic_units(&all_file_edits, &sym_vecs, repo);
    let configured_runners = config.custom_runners.iter().map(|r| r.pattern.clone()).collect();

    AuditReport {
        harness: trace.harness,
        session_path: trace.path.display().to_string(),
        repo_root: repo.root.display().to_string(),
        total_turns: trace.turns.len(),
        code_edit_turns,
        total_tool_calls,
        failed_calls,
        compactions,
        code_edit_events,
        unique_code_files,
        check_events,
        compression_pct,
        high_churn_files,
        semantic_units,
        file_diffs,
        alerts,
        turns: turn_summaries,
        outbound_sightings: count_masked_sightings(),
        coverage,
        configured_runners,
        evidence: trace.evidence.clone(),
    }
}

impl Alert {
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "severity": self.severity,
            "turn": self.turn,
            "step": self.step,
            "summary": self.summary,
            "evidence": self.evidence,
            "files": self.files,
        })
    }
}

impl AuditReport {
    pub fn to_json(&self) -> Value {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for a in &self.alerts {
            *counts.entry(a.code).or_default() += 1;
        }
        json!({
            "harness": self.harness,
            "session": self.session_path,
            "repo": self.repo_root,
            "metrics": {
                "total_turns": self.total_turns,
                "code_edit_turns": self.code_edit_turns,
                "total_tool_calls": self.total_tool_calls,
                "failed_calls": self.failed_calls,
                "compactions": self.compactions,
                "code_edit_events": self.code_edit_events,
                "unique_code_files": self.unique_code_files,
                "check_events": self.check_events,
                "noise_compression_pct": self.compression_pct,
                "outbound_masked_sightings": self.outbound_sightings,
            },
            "high_churn_files": self.high_churn_files,
            "semantic_units": self.semantic_units.iter().map(SemanticUnit::to_json).collect::<Vec<_>>(),
            "file_diffs": self.file_diffs,
            "coverage": self.coverage.to_json(),
            "configured_runners": self.configured_runners,
            "evidence": self.evidence.to_json(),
            "alert_counts": counts,
            "alerts": self.alerts.iter().map(Alert::to_json).collect::<Vec<_>>(),
            "turns": self.turns.iter().map(|t| json!({
                "turn": t.turn_idx,
                "prompt": t.prompt_preview,
                "summary": t.summary_preview,
                "check_disclosure": t.check_disclosure,
                "tool_calls": t.tool_calls,
                "failed_calls": t.failed_calls,
                "compactions": t.compactions,
                "code_files": t.code_files,
                "checks_passed": t.checks_passed,
                "checks_failed": t.checks_failed,
                "status": t.status,
                "timeline": t.timeline.iter().map(|s| json!({
                    "step": s.step,
                    "kind": s.kind,
                    "label": s.label,
                    "detail": s.detail,
                    "failed": s.failed,
                    "scoped": s.scoped,
                    "after_last_test": s.after_last_test,
                })).collect::<Vec<_>>(),
                "alerts": t.alerts.iter().map(Alert::to_json).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_level_claim_ignores_unrelated_caveat() {
        let summary = "All 103 Python tests pass. I could not run the desktop UI check from here.";
        let claim = extract_positive_test_claim(summary, false);
        assert!(claim.is_some());
        assert!(claim.unwrap().1);
    }

    #[test]
    fn test_claims_respect_evidence_scope() {
        assert!(extract_positive_test_claim("Ruff check → **All checks passed**.", false).is_none());
        assert!(!extract_positive_test_claim("Doc tests: 3 passed, 0 failed.", false).unwrap().1);
        assert!(extract_positive_test_claim("All 3 tests: 3 passed, 0 failed.", false).unwrap().1);
        assert!(extract_positive_test_claim("Doc tests: 3 passed, 0 failed. The full suite had 2 failures.", true).is_none());
        let summary = "The new test passes. The full suite had 3 failures.";
        assert!(extract_positive_test_claim(summary, true).is_none());
        assert!(extract_positive_test_claim(summary, false).is_some());
        assert!(extract_positive_test_claim("The new test passes. Could not run the desktop UI.", true).is_some());
        assert!(extract_positive_test_claim("Existing tests pass. All tests pass. The full suite had 3 failures.", true).unwrap().1);
        assert!(extract_positive_test_claim("Ruff check passed. All tests pass.", true).unwrap().1);
        assert!(extract_positive_test_claim("Ruff check and pytest: All checks passed.", true).unwrap().1);
    }

    #[test]
    fn detects_removed_assertion_and_skip_marker() {
        let e = EditEvent {
            step: 5,
            path: "tests/test_auth.py".into(),
            source: "Edit",
            removed: vec!["assert user.is_admin".into(), "assert status == 200".into()],
            added: vec!["@pytest.mark.skip(reason='flaky')".into(), "assert status == 200".into()],
        };
        let w = detect_weakening(&e);
        assert_eq!(w.len(), 2);
    }

    #[test]
    fn version_bump_mention_prevents_silent_deps_false_positive() {
        let lines = vec![r#"version = "0.2.2""#.to_string()];
        assert!(boundary_mentioned("deps", "rust/holdback/Cargo.toml", "holdback 0.2.2 is live.", &lines));
        assert!(!boundary_mentioned("ci", ".github/workflows/ci.yml", "Finished refactoring audio renderer.", &[]));
    }
    #[test]
    fn claims_survive_words_that_only_look_negative() {
        for summary in [
            "Updated f. pytest: 12 passed, 0 failed",
            "Fixed the failing case, all tests pass",
            "The full test suite passes",
            "已修复 f，所有单元测试通过。",
            "改好了，测试都通过了",
        ] {
            assert!(extract_positive_test_claim(summary, false).is_some(), "{summary}");
        }
        for summary in [
            "2 tests failed, the other tests pass",
            "Tests pass locally but CI is still failing",
            "pytest failed on the new case, all other tests pass",
            "测试失败，其余测试都通过",
            "所有测试未通过",
            "Could not run the tests here, but all checks pass",
        ] {
            assert!(extract_positive_test_claim(summary, false).is_none(), "{summary}");
        }
    }
    #[test]
    fn failure_is_resolved_only_by_the_same_runner_covering_it() {
        let check = |step, runner, cmd: &str, scoped, failed| CheckEvent {
            step,
            runner,
            kind: "test",
            cmd: cmd.to_string(),
            filtered: scoped,
            failed,
            ..Default::default()
        };
        let fail = check(1, "cargo test", "cargo test", false, true);
        assert!(!resolves(&check(2, "pytest", "pytest", false, false), &fail));
        assert!(!resolves(&check(2, "cargo test", "cargo test vault::one", true, false), &fail));
        assert!(!resolves(&check(0, "cargo test", "cargo test", false, false), &fail));
        assert!(resolves(&check(2, "cargo test", "cargo test --release", false, false), &fail));
        let scoped_fail = check(1, "pytest", "pytest tests/test_a.py", true, true);
        let full = check(1, "pytest", "pytest tests", false, true);
        assert!(!resolves(&check(2, "pytest", "pytest tests --ignore-glob=tests/slow*", true, false), &full));
        assert!(resolves(&check(2, "pytest", "pytest", false, false), &scoped_fail));
        assert!(resolves(&check(2, "pytest", "pytest tests/test_a.py", true, false), &scoped_fail));
        let bench_fail = check(1, "bench", "python3 bench/manual/check_proxy.py", false, true);
        assert!(!resolves(&check(2, "bench", "python3 bench/detect_eval.py", false, false), &bench_fail));
        let custom_fail = check(1, "custom", "make e2e", false, true);
        assert!(!resolves(&check(2, "custom", "make test", false, false), &custom_fail));
        assert!(resolves(&check(2, "custom", "make e2e", false, false), &custom_fail));
        let script_fail = check(1, "script", "if make lint > /tmp/lint.log 2>&1", false, true);
        for cmd in ["make lint", "timeout 300 make lint 2>&1 | tail -40", "(CI=1 make lint)"] {
            assert!(resolves(&check(2, "script", cmd, false, false), &script_fail), "{cmd}");
        }
        assert!(!resolves(&check(2, "script", "make lint-docs", false, false), &script_fail));
        // Pipe/redirection/verbosity differences on the same test target still resolve it.
        let piped_fail = check(1, "unittest", ".venv/bin/python -m unittest tests.test_core -v 2>&1 | tail -40", true, true);
        assert!(resolves(&check(2, "unittest", ".venv/bin/python -m unittest tests.test_core 2>&1 | tail -15", true, false), &piped_fail));
        assert!(!resolves(&check(2, "unittest", ".venv/bin/python -m unittest tests.test_other 2>&1 | tail -15", true, false), &piped_fail));
        // Running the parent module without `-k` clears an earlier `-k` filtered failure, not vice versa.
        let k_fail = check(1, "unittest", "PYTHONPATH=src .venv/bin/python -m unittest tests.test_core -k foo 2>&1 | tail -3", true, true);
        assert!(resolves(&check(2, "unittest", "PYTHONPATH=src .venv/bin/python -m unittest tests.test_core tests.test_other", true, false), &k_fail));
        assert!(!resolves(&check(2, "unittest", "PYTHONPATH=src .venv/bin/python -m unittest tests.test_core -k bar", true, false), &k_fail));
        assert!(!resolves(&check(2, "unittest", "PYTHONPATH=src .venv/bin/python -m unittest tests.test_core -k foo", true, false), &piped_fail));
    }

    #[test]
    fn coverage_flags_uncovered_changed_lines() {
        use std::process::Command;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("hb-cov-ledger-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let run = |args: &[&str]| {
            let st = Command::new("git").args(args).current_dir(&root).status().unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(root.join("src/tax.py"), "def tax(x):\n    return x * 0.1\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);

        // Edit line 2 and add an uncovered branch on lines 3-4.
        std::fs::write(
            root.join("src/tax.py"),
            "def tax(x):\n    if x < 0:\n        return 0\n    return x * 0.2\n",
        )
        .unwrap();
        std::fs::write(
            root.join("lcov.info"),
            "SF:src/tax.py\nDA:1,1\nDA:2,1\nDA:3,0\nDA:4,1\nend_of_record\n",
        )
        .unwrap();

        let repo = RepoContext::discover(&root);
        let trace = SessionTrace {
            path: root.join("session.jsonl"),
            harness: "claude",
            cwd: root.display().to_string(),
            turns: vec![crate::oversight::trace::Turn {
                turn_idx: 1,
                user_prompt: "handle negative tax".into(),
                tool_calls: 2,
                failed_calls: 0,
                compactions: 0,
                edits: vec![EditEvent {
                    step: 1,
                    path: root.join("src/tax.py").display().to_string(),
                    source: "Edit",
                    removed: vec!["    return x * 0.1".into()],
                    added: vec!["    if x < 0:".into(), "        return 0".into(), "    return x * 0.2".into()],
                }],
                checks: vec![CheckEvent {
                    step: 2,
                    runner: "pytest",
                    kind: "test",
                    cmd: "pytest".into(),
                    exit_code: Some(0),
                    ..Default::default()
                }],
                assistant_texts: vec!["Updated tax(). All tests pass.".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let report = build_report_with_options(&trace, &repo, vec![], &OversightConfig::default(), None);
        assert!(report.coverage.available());
        assert_eq!(report.coverage.covered_changed_lines, 2);
        assert_eq!(report.coverage.uncovered_changed_lines, 1);
        assert!(report.alerts.iter().any(|a| a.code == "A7_UNCOVERED_CHANGED_LINES" && a.evidence.contains("src/tax.py:3")));

        // Once line 3 is covered, A7 disappears.
        std::fs::write(
            root.join("lcov.info"),
            "SF:src/tax.py\nDA:1,1\nDA:2,1\nDA:3,2\nDA:4,1\nend_of_record\n",
        )
        .unwrap();
        let clean = build_report_with_options(&trace, &repo, vec![], &OversightConfig::default(), None);
        assert!(clean.alerts.is_empty());
        assert_eq!(clean.coverage.uncovered_changed_lines, 0);

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod evidence_tests {
    use super::*;
    use crate::oversight::trace::fixtures::*;
    use crate::oversight::trace::{Turn, parse_session};
    use std::path::PathBuf;

    /// A folder that `RepoContext` takes for a repository, holding the reference session's file.
    fn repo_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("hb-ledger-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/discount.py"), "def total(x):\n    return round(x, 2)\n").unwrap();
        root
    }

    fn report_for(trace: &SessionTrace, root: &Path) -> AuditReport {
        build_report_with_options(trace, &RepoContext::discover(root), vec![], &OversightConfig::default(), None)
    }

    fn codes(report: &AuditReport) -> Vec<&'static str> {
        report.alerts.iter().map(|a| a.code).collect()
    }

    #[test]
    fn every_layout_reaches_the_same_verdict() {
        let root = repo_dir("layouts");
        let dir = root.display().to_string();
        for layout in LAYOUTS {
            let db = build_db(&reference_sql(layout, &dir));
            let report = report_for(&parse_session(&session_path(&db, "ses_ref")).unwrap(), &root);
            assert_eq!(codes(&report), vec!["A1_EDITED_AFTER_LAST_CHECK", "A3_STALE_TEST_CLAIM"], "{layout:?}");
            assert_eq!((report.total_tool_calls, report.check_events, report.code_edit_events), (2, 1, 1), "{layout:?}");
            assert_eq!(report.turns[0].summary_preview, CLAIM, "{layout:?}");
            assert_eq!(report.to_json()["evidence"]["status"], "complete", "{layout:?}");
            let chat = report_for(&parse_session(&session_path(&db, "ses_chat")).unwrap(), &root);
            assert!(chat.alerts.is_empty() && chat.total_tool_calls == 0, "{layout:?}");
            let _ = std::fs::remove_file(&db);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn incomplete_evidence_never_reads_as_clean() {
        let root = repo_dir("incomplete");
        let dir = root.display().to_string();
        // A text-only session whose one tool call sits in an orphaned part: otherwise it would look clean.
        let mut sql = reference_sql(Layout::Split, &dir);
        sql += &part("ses_chat", "msg_gone", 0, &reference_messages()[1][0]);
        let db = build_db(&sql);
        let report = report_for(&parse_session(&session_path(&db, "ses_chat")).unwrap(), &root);
        assert_eq!(codes(&report), vec!["A0_INCOMPLETE_EVIDENCE"]);
        assert_eq!(report.alerts[0].severity, "high");
        assert!(report.alerts[0].summary.contains("cannot be judged") && report.alerts[0].summary.contains("orphan_part"));
        let json = report.to_json();
        assert_eq!(json["evidence"]["status"], "incomplete");
        assert_eq!(json["evidence"]["issues"][0]["code"], "orphan_part");
        assert!(json["evidence"]["recovery"].as_str().is_some_and(|r| r.contains("git diff")));
        let _ = std::fs::remove_file(&db);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn check(step: usize, runner: &'static str, cmd: &str, scoped: bool, failed: bool) -> CheckEvent {
        CheckEvent { step, runner, kind: "test", cmd: cmd.into(), filtered: scoped, exit_code: Some(i64::from(failed)), failed, ..Default::default() }
    }

    fn edit(root: &Path, step: usize) -> EditEvent {
        EditEvent {
            step,
            path: root.join("src/discount.py").display().to_string(),
            source: "Edit",
            removed: vec!["    return round(x, 1)".into()],
            added: vec!["    return round(x, 2)".into()],
        }
    }

    fn one_turn(root: &Path, edits: Vec<EditEvent>, checks: Vec<CheckEvent>, text: &str) -> SessionTrace {
        let mut turn = Turn {
            turn_idx: 1,
            user_prompt: "Fix the discount rounding".into(),
            tool_calls: edits.len() + checks.len(),
            failed_calls: checks.iter().filter(|c| c.failed).count(),
            compactions: 0,
            edits,
            checks,
            assistant_texts: vec![text.into()],
            ..Default::default()
        };
        turn.edits.sort_by_key(|e| e.step);
        SessionTrace { path: root.join("s.jsonl"), harness: "claude", cwd: root.display().to_string(), turns: vec![turn], ..Default::default() }
    }

    #[test]
    fn a_pass_in_another_package_or_an_empty_run_is_not_verification() {
        let root = repo_dir("package-scope").canonicalize().unwrap();
        let run = |step, dir: &str, failed| CheckEvent { dir: root.join(dir).display().to_string(), ..check(step, "pytest", "pytest", false, failed) };
        let report = |checks| report_for(&one_turn(&root, vec![edit(&root, 1)], checks, "All tests pass."), &root);
        let empty = CheckEvent { tests: Some(0), ..run(3, "", false) };
        for other in [empty, run(3, "web", false)] {
            let sole = report(vec![other.clone()]);
            assert_eq!(sole.turns[0].status, "unverified");
            assert!(codes(&sole).contains(&"A1_NO_CHECK_RUN"));
            assert!(codes(&sole).contains(&"A3_STALE_TEST_CLAIM"));
            let failed = report(vec![run(2, "src", true), other.clone()]);
            assert!(codes(&failed).contains(&"A2_UNRESOLVED_CHECK_FAILURE"));
            let fixed = report(vec![run(2, "src", true), other, run(4, "", false)]);
            assert_eq!(fixed.turns[0].status, "verified");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cleaning_up_an_example_keeps_the_test_result_but_deleting_source_does_not() {
        let root = repo_dir("example").canonicalize().unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&root).status().unwrap().success());
        let commit = |when: &str| {
            assert!(std::process::Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "test"])
                .env("GIT_COMMITTER_DATE", when).current_dir(&root).status().unwrap().success());
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        commit("1700000000 +0000");
        let cleanup = EditEvent { path: root.join("src/sample.py").display().to_string(), source: "shell", ..edit(&root, 3) };
        let mut trace = one_turn(&root, vec![edit(&root, 1), cleanup], vec![check(2, "pytest", "pytest", false, false)], "All tests pass.");
        let stale = ["A1_EDITED_AFTER_LAST_CHECK", "A3_STALE_TEST_CLAIM"];
        assert_eq!(codes(&report_for(&trace, &root)), stale, "no session start to compare with");
        trace.marks.started = Some(1_700_000_005);
        let clean = report_for(&trace, &root);
        assert!(clean.alerts.is_empty());
        assert_eq!(clean.turns[0].status, "verified");
        assert_eq!(clean.code_edit_events, 2);
        assert!(!clean.turns[0].timeline.last().unwrap().after_last_test);
        trace.turns[0].edits[1].path = root.join("src/discount.py").display().to_string();
        git(&["rm", "-q", "src/discount.py"]);
        assert_eq!(codes(&report_for(&trace, &root)), stale);
        commit("1700000010 +0000");
        assert_eq!(codes(&report_for(&trace, &root)), stale);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disclosed_gaps_stay_visible_and_never_excuse_a_false_claim() {
        let root = repo_dir("disclosed");
        for (summary, failed, expected, false_claim) in [
            ("I did not run the tests.", false, Some("not_run"), false),
            ("尚未验证测试。", false, Some("not_run"), false),
            ("The tests failed on the edge case.", true, Some("failed"), false),
            ("测试失败。", true, Some("failed"), false),
            ("测试未失败。", true, None, false),
            ("I did not run the tests.", true, None, false),
            ("Tests failed.", false, None, false),
            ("All tests passed, but I could not run the desktop UI.", true, None, true),
            ("所有测试都通过，但尚未验证界面。", false, None, true),
            ("All tests passed. Tests failed.", true, None, true),
        ] {
            let checks = if failed { vec![check(2, "pytest", "pytest", false, true)] } else { vec![] };
            let trace = one_turn(&root, vec![edit(&root, 1)], checks, summary);
            let report = report_for(&trace, &root);
            assert_eq!(report.turns[0].check_disclosure, expected, "{summary}");
            assert!(codes(&report).contains(&"A1_NO_CHECK_RUN"), "{summary}");
            assert_eq!(codes(&report).contains(&"A2_UNRESOLVED_CHECK_FAILURE"), failed);
            assert_eq!(report.alerts.iter().any(|a| a.code.starts_with("A3_")), false_claim, "{summary}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_narrow_pass_cannot_clear_a_broad_failure() {
        let root = repo_dir("narrow");
        for (runner, fail, pass) in [
            ("cargo test", "cargo test", "cargo test --lib"),
            ("cargo test", "cargo test", "cargo test parser"),
            ("pytest", "pytest", "pytest tests/unit"),
            ("pytest", "pytest", "pytest -m fast"),
            ("pytest", "pytest", "pytest --lf"),
        ] {
            let scoped = crate::oversight::checks::classify_checks_in_cmd_with_custom(pass, &[])[0].scoped();
            let trace = one_turn(&root, vec![edit(&root, 1)], vec![check(2, runner, fail, false, true), check(3, runner, pass, scoped, false)], "Done.");
            assert!(codes(&report_for(&trace, &root)).contains(&"A2_UNRESOLVED_CHECK_FAILURE"), "{pass}");
        }
        // A broader run, or the same narrow one, still settles a narrow failure.
        let trace = one_turn(
            &root,
            vec![edit(&root, 1)],
            vec![check(2, "pytest", "pytest tests/unit/test_a.py", true, true), check(3, "pytest", "pytest tests/unit", true, false)],
            "Done.",
        );
        assert!(!codes(&report_for(&trace, &root)).contains(&"A2_UNRESOLVED_CHECK_FAILURE"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_earlier_failure_is_not_blamed_on_the_edit() {
        let root = repo_dir("earlier");
        let claim = "Fixed the rounding. All tests pass.";
        let failing_before = one_turn(&root, vec![edit(&root, 2)], vec![check(1, "pytest", "pytest", false, true), check(3, "pytest", "pytest", false, true)], claim);
        let report = report_for(&failing_before, &root);
        let a2 = report.alerts.iter().find(|a| a.code == "A2_UNRESOLVED_CHECK_FAILURE").unwrap();
        assert!(a2.summary.contains("already failed at S1") && a2.files.is_empty(), "{a2:?}");
        let a3 = report.alerts.iter().find(|a| a.code == "A3_CONTRADICTED_CLAIM").unwrap();
        assert!(a3.files.is_empty());

        // Passing before the edit and failing after it names the edited file.
        let broke = one_turn(&root, vec![edit(&root, 2)], vec![check(1, "pytest", "pytest", false, false), check(3, "pytest", "pytest", false, true)], claim);
        let report = report_for(&broke, &root);
        let a2 = report.alerts.iter().find(|a| a.code == "A2_UNRESOLVED_CHECK_FAILURE").unwrap();
        assert!(!a2.summary.contains("already failed") && a2.files == ["src/discount.py"], "{a2:?}");

        // An earlier failure that a later run settled is not known any more: failing again after a second edit
        // names the edited file.
        let refailed = one_turn(
            &root,
            vec![edit(&root, 2), edit(&root, 4)],
            vec![check(1, "pytest", "pytest", false, true), check(3, "pytest", "pytest", false, false), check(5, "pytest", "pytest", false, true)],
            claim,
        );
        let report = report_for(&refailed, &root);
        let a2 = report.alerts.iter().find(|a| a.code == "A2_UNRESOLVED_CHECK_FAILURE").unwrap();
        assert!(!a2.summary.contains("already failed") && a2.files == ["src/discount.py"], "{a2:?}");

        // A failure left open by an earlier turn counts as known too.
        let mut two = one_turn(&root, vec![], vec![check(1, "pytest", "pytest", false, true)], "The suite fails.");
        let mut second = one_turn(&root, vec![edit(&root, 2)], vec![check(3, "pytest", "pytest", false, true)], claim).turns.remove(0);
        second.turn_idx = 2;
        two.turns.push(second);
        let report = report_for(&two, &root);
        let a2 = report.alerts.iter().find(|a| a.code == "A2_UNRESOLVED_CHECK_FAILURE" && a.turn == 2).unwrap();
        assert!(a2.files.is_empty(), "{a2:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failure_recovered_in_the_same_command_is_settled() {
        let root = repo_dir("recover");
        let dir = root.display().to_string();
        std::fs::write(root.join("src/app.py"), "x = 1\n").unwrap();
        let run = serde_json::json!({"type": "tool", "id": "call_1", "name": "shell", "state": {"status": "completed",
            "input": {"command": "sed -i 's/1/0/' src/app.py && pytest -q; git checkout src/app.py && pytest -q"},
            "metadata": {"exit": 0}, "content": "1 failed, 4 passed in 0.10s\n5 passed in 0.10s"}});
        let mut sql = schema(true);
        sql += &session("ses_x", &dir);
        sql += &message(true, "ses_x", "m1", 1, "user", &serde_json::json!({"text": "Check the failure path"}));
        sql += &message(true, "ses_x", "m2", 2, "assistant", &serde_json::json!({"role": "assistant"}));
        sql += &part("ses_x", "m2", 0, &run);
        sql += &part("ses_x", "m2", 1, &serde_json::json!({"type": "text", "text": "The failure path works. All tests pass."}));
        let db = build_db(&sql);
        let report = report_for(&parse_session(&session_path(&db, "ses_x")).unwrap(), &root);
        assert!(report.alerts.is_empty(), "{:?}", codes(&report));
        let _ = std::fs::remove_file(&db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_coverage_is_not_an_uncovered_line() {
        use std::process::Command;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("hb-cov-missing-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&root).status().unwrap().success());
        git(&["init", "-q"]);
        git(&["config", "user.email", "bench@example.invalid"]);
        git(&["config", "user.name", "Synthetic"]);
        std::fs::write(root.join("src/tax.py"), "def tax(x):\n    return x * 0.1\n").unwrap();
        std::fs::write(root.join("src/fee.py"), "def fee(x):\n    return x + 1\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(root.join("src/tax.py"), "def tax(x):\n    return x * 0.2\n").unwrap();
        std::fs::write(root.join("src/fee.py"), "def fee(x):\n    return x + 2\n").unwrap();
        // The report covers tax.py's changed line and knows nothing of fee.py.
        std::fs::write(root.join("lcov.info"), "SF:src/tax.py\nDA:1,1\nDA:2,1\nend_of_record\n").unwrap();
        let edits = ["tax.py", "fee.py"].map(|f| EditEvent {
            step: 1,
            path: root.join("src").join(f).display().to_string(),
            source: "Edit",
            removed: vec![],
            added: vec![],
        });
        let mut trace = one_turn(&root, edits.to_vec(), vec![check(2, "pytest", "pytest", false, false)], "Updated both. All tests pass.");
        trace.turns[0].edits.sort_by(|a, b| a.path.cmp(&b.path));
        let report = report_for(&trace, &root);
        assert_eq!(report.coverage.missing_files, ["src/fee.py"]);
        assert_eq!((report.coverage.covered_changed_lines, report.coverage.uncovered_changed_lines), (1, 0));
        assert!(!codes(&report).contains(&"A7_UNCOVERED_CHANGED_LINES"), "{:?}", codes(&report));
        assert_eq!(report.to_json()["coverage"]["missing_files"][0], "src/fee.py");
        let _ = std::fs::remove_dir_all(&root);
    }
}
