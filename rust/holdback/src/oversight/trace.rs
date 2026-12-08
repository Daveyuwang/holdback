//! Multi-harness session trace discovery and parsing (Claude Code and Codex).
//! Reads native local JSONL transcripts without requiring proxy mode.
use crate::oversight::config::{CustomRunner, OversightConfig};
use anyhow::{Context, Result};
use fancy_regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct EditEvent {
    pub step: usize,
    pub path: String,
    pub source: &'static str,
    pub removed: Vec<String>,
    pub added: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CheckEvent {
    pub step: usize,
    pub runner: &'static str,
    pub kind: &'static str, // "test" | "lint" | "typecheck" | "build"
    pub cmd: String,
    pub scoped: bool,
    pub exit_code: Option<i64>,
    pub failed: bool,
}

#[derive(Debug, Clone)]
pub struct Turn {
    pub turn_idx: usize,
    pub user_prompt: String,
    pub tool_calls: usize,
    pub failed_calls: usize,
    pub compactions: usize,
    pub edits: Vec<EditEvent>,
    pub checks: Vec<CheckEvent>,
    pub assistant_texts: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SessionTrace {
    pub path: PathBuf,
    pub harness: &'static str,
    pub cwd: String,
    pub turns: Vec<Turn>,
}

struct CheckRule {
    kind: &'static str,
    runner: &'static str,
    re: Regex,
}

fn check_rules() -> &'static [CheckRule] {
    static RULES: OnceLock<Vec<CheckRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        [
            ("test", "cargo test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?cargo\s+test\b"),
            ("test", "pytest", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:uv\s+run\s+(?:--[^\s]+\s+)*)?(?:(?:\S*/)?python3?\s+-m\s+)?pytest\b"),
            ("test", "unittest", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?python3?\s+-m\s+unittest\b"),
            ("test", "node --test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*node\s+--test\b"),
            ("test", "js test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:npm|pnpm|yarn|bun)\s+(?:run\s+)?(?:test|vitest|jest)\b"),
            ("test", "go test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*go\s+test\b"),
            ("test", "bench", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:uv\s+run\s+(?:--[^\s]+\s+)*)?(?:\S*/)?python3?\s+bench/(?:check_|test_|detect_eval|public_eval|dev_eval|real_eval)"),
            ("lint", "cargo clippy", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?cargo\s+clippy\b"),
            ("lint", "ruff", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:uvx\s+|uv\s+run\s+)?ruff\s+check\b"),
            ("lint", "eslint", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:uvx\s+|uv\s+run\s+)?eslint\b"),
            ("lint", "flake8", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:uvx\s+|uv\s+run\s+)?flake8\b"),
            ("lint", "node --check", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*node\s+--check\b"),
            ("typecheck", "tsc", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*tsc\b[^\n]*--noEmit\b"),
            ("typecheck", "mypy", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*mypy\b"),
            ("typecheck", "pyright", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*pyright\b"),
            ("build", "cargo build", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?cargo\s+(?:build|check)\b"),
            ("build", "compileall", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?python3?\s+-m\s+compileall\b"),
        ]
        .into_iter()
        .map(|(kind, runner, pat)| CheckRule {
            kind,
            runner,
            re: Regex::new(pat).expect("valid check regex"),
        })
        .collect()
    })
}

fn re_cached(slot: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pat).expect("valid regex"))
}

pub fn strip_heredocs(cmd: &str) -> String {
    static HEREDOC_RE: OnceLock<Regex> = OnceLock::new();
    let re = re_cached(&HEREDOC_RE, r"<<-?\s*['\x22]?([A-Za-z0-9_]+)['\x22]?");
    let mut out = Vec::new();
    let mut end_marker: Option<String> = None;
    for line in cmd.lines() {
        if let Some(ref marker) = end_marker {
            if line.trim() == marker {
                end_marker = None;
            }
            continue;
        }
        out.push(line);
        if let Ok(Some(caps)) = re.captures(line)
            && let Some(m) = caps.get(1)
        {
            end_marker = Some(m.as_str().to_string());
        }
    }
    out.join("\n")
}

/// A check runner found in a shell command.
#[derive(Debug, Clone)]
pub struct CheckHit {
    pub kind: &'static str,
    /// The program that ran it, such as `cargo test` or `pytest`.
    pub runner: &'static str,
    pub scoped: bool,
    pub cmd: String,
    /// Whether the command's exit status is the runner's own. It is not when the runner's output is piped on,
    /// it runs in the background, or a later `;`, newline or `||` can replace its status.
    pub exit_reliable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sep {
    And,
    Or,
    Seq,
}

struct ShellSegment {
    text: String,
    /// `text` with quoted strings blanked out byte for byte, so a runner named inside a commit message, an
    /// echo string or a grep pattern is not taken for a run.
    masked: String,
    /// Byte offsets of the segment's unquoted pipes.
    pipes: Vec<usize>,
    background: bool,
    sep_after: Option<Sep>,
}

/// Split a shell command into the simple commands between `;`, newlines, `&&`, `||` and `&`, ignoring
/// separators inside quotes and comments.
fn split_shell(cmd: &str) -> Vec<ShellSegment> {
    fn mask(masked: &mut String, c: char) {
        masked.extend(std::iter::repeat_n('x', c.len_utf8()));
    }
    fn flush(segs: &mut Vec<ShellSegment>, text: &mut String, masked: &mut String, pipes: &mut Vec<usize>, background: bool, sep: Option<Sep>) {
        segs.push(ShellSegment {
            text: std::mem::take(text),
            masked: std::mem::take(masked),
            pipes: std::mem::take(pipes),
            background,
            sep_after: sep,
        });
    }
    let chars: Vec<char> = cmd.chars().collect();
    let mut segs = Vec::new();
    let (mut text, mut masked, mut pipes) = (String::new(), String::new(), Vec::new());
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(q) = quote {
            text.push(c);
            if c == q {
                quote = None;
                masked.push(c);
            } else if c == '\\' && q == '"' && let Some(n) = next {
                mask(&mut masked, c);
                text.push(n);
                mask(&mut masked, n);
                i += 1;
            } else {
                mask(&mut masked, c);
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                text.push(c);
                masked.push(c);
            }
            '\\' if next == Some('\n') => {
                text.push(' ');
                masked.push(' ');
                i += 1;
            }
            '\\' => {
                text.push(c);
                masked.push(c);
                if let Some(n) = next {
                    text.push(n);
                    mask(&mut masked, n);
                    i += 1;
                }
            }
            '#' if text.is_empty() || text.ends_with(char::is_whitespace) => {
                while i + 1 < chars.len() && chars[i + 1] != '\n' {
                    i += 1;
                }
            }
            // A newline right after `&&` or `||` continues the list.
            '\n' if text.trim().is_empty() && segs.last().is_some_and(|s: &ShellSegment| matches!(s.sep_after, Some(Sep::And | Sep::Or))) => {}
            '\n' | ';' => flush(&mut segs, &mut text, &mut masked, &mut pipes, false, Some(Sep::Seq)),
            '&' if next == Some('&') => {
                flush(&mut segs, &mut text, &mut masked, &mut pipes, false, Some(Sep::And));
                i += 1;
            }
            '&' if text.ends_with(['>', '<', '|']) || next == Some('>') => {
                text.push(c);
                masked.push(c);
            }
            '&' => flush(&mut segs, &mut text, &mut masked, &mut pipes, true, Some(Sep::Seq)),
            '|' if next == Some('|') => {
                flush(&mut segs, &mut text, &mut masked, &mut pipes, false, Some(Sep::Or));
                i += 1;
            }
            '|' => {
                if !text.ends_with('>') {
                    pipes.push(text.len());
                }
                text.push(c);
                masked.push(c);
            }
            _ => {
                text.push(c);
                masked.push(c);
            }
        }
        i += 1;
    }
    flush(&mut segs, &mut text, &mut masked, &mut pipes, false, None);
    segs
}

/// Match a configured custom runner pattern inside unquoted command text with word/path boundaries.
fn find_custom_pattern(masked: &str, pat: &str) -> Option<(usize, usize)> {
    let mut off = 0usize;
    while let Some(rel) = masked[off..].find(pat) {
        let s = off + rel;
        let e = s + pat.len();
        let left_ok = s == 0 || matches!(masked[..s].chars().next_back(), Some(c) if c.is_whitespace() || matches!(c, '/' | '\'' | '"' | '=' | '('));
        let right_ok = e == masked.len() || matches!(masked[e..].chars().next(), Some(c) if c.is_whitespace() || matches!(c, '\'' | '"' | '|' | ';' | '&' | ')'));
        if left_ok && right_ok {
            return Some((s, e));
        }
        off = s + 1;
    }
    None
}

#[cfg(test)]
pub fn classify_checks_in_cmd(cmd: &str) -> Vec<CheckHit> {
    classify_checks_in_cmd_with_custom(cmd, &[])
}

pub fn classify_checks_in_cmd_with_custom(cmd: &str, custom: &[CustomRunner]) -> Vec<CheckHit> {
    static PY_INLINE: OnceLock<Regex> = OnceLock::new();
    static SET_ERREXIT: OnceLock<Regex> = OnceLock::new();
    static SCOPED_PYTEST: OnceLock<Regex> = OnceLock::new();
    static SCOPED_UNITTEST: OnceLock<Regex> = OnceLock::new();
    static SCOPED_CARGO: OnceLock<Regex> = OnceLock::new();
    static SCOPED_JS: OnceLock<Regex> = OnceLock::new();
    static SCOPED_GO: OnceLock<Regex> = OnceLock::new();

    let py_inline = re_cached(&PY_INLINE, r"^(?:\S*/)?python3?\s+-c\b");
    let set_errexit = re_cached(&SET_ERREXIT, r"^set\s+(?:([-+])[a-zA-Z]*e[a-zA-Z]*\b|([-+])o\s+errexit\b)");
    let s_pytest = re_cached(&SCOPED_PYTEST, r"\bpytest\b[^\n]*(?:-k\s|\S+\.py(?:::\S+)?)");
    let s_unittest = re_cached(&SCOPED_UNITTEST, r"\bunittest\b(?!\s+discover\b)\s+(?:tests\.\S+|\S+\.py)");
    let s_cargo = re_cached(
        &SCOPED_CARGO,
        r"\bcargo\s+test\b[^\n]*\s+(?:[a-zA-Z0-9_]+::[a-zA-Z0-9_:]+|--test\s+\S+|[a-z0-9_]+_[a-z0-9_]+)",
    );
    let s_js = re_cached(&SCOPED_JS, r"\b(?:vitest|jest)\b[^\n]*(?:-t\s|\S+\.(?:test|spec)\.[tj]sx?)");
    let s_go = re_cached(&SCOPED_GO, r"\bgo\s+test\b[^\n]*-run\s+");

    let cleaned = strip_heredocs(cmd);
    let pipefail = cleaned.contains("pipefail");
    let segs = split_shell(&cleaned);
    // Whether `set -e` is in force when each segment runs.
    let mut errexit_at = Vec::with_capacity(segs.len());
    let mut errexit = false;
    for seg in &segs {
        errexit_at.push(errexit);
        if let Ok(Some(c)) = set_errexit.captures(seg.text.trim()) {
            errexit = c.get(1).or_else(|| c.get(2)).is_some_and(|m| m.as_str() == "-");
        }
    }
    let mut found = Vec::new();
    let mut seen: HashSet<(&'static str, String)> = HashSet::new();
    for (idx, seg) in segs.iter().enumerate() {
        let start = seg.text.len() - seg.text.trim_start_matches(|c: char| c.is_whitespace() || c == '(').len();
        let text = seg.text[start..].trim_end();
        let masked = &seg.masked[start..start + text.len()];
        if text.is_empty() || py_inline.is_match(masked).unwrap_or(false) {
            continue;
        }
        // The separator into this command, across empty commands.
        let mut link_before: Option<Sep> = None;
        for (n, prev) in segs[..idx].iter().rev().enumerate() {
            link_before = if n == 0 { prev.sep_after } else { weakest_link(link_before, prev.sep_after) };
            if !prev.text.trim().is_empty() {
                break;
            }
        }
        let mut matched_builtin = false;
        for rule in check_rules() {
            let Ok(Some(m)) = rule.re.find(masked) else { continue };
            matched_builtin = true;
            // A missing pytest installation can make a version or help probe exit 1.
            if rule.runner == "pytest"
                && masked[m.end()..].split_whitespace().next().is_some_and(|arg| matches!(arg, "--version" | "-V" | "--help" | "-h"))
            {
                break;
            }
            let piped = !pipefail && seg.pipes.iter().any(|&p| p >= start + m.end());
            // After `||` the runner may not have run at all.
            let mut exit_reliable = !seg.background && !piped && !matches!(link_before, Some(Sep::Or));
            // Each later command must run only if this one succeeded, so the final status is still its own.
            // Under `set -e` a failure ends the script, except inside an `&&` or `||` list.
            let mut in_list = matches!(link_before, Some(Sep::And | Sep::Or));
            let mut link = seg.sep_after;
            for later in &segs[idx + 1..] {
                if !exit_reliable {
                    break;
                }
                if later.text.trim().is_empty() {
                    link = weakest_link(link, later.sep_after);
                    continue;
                }
                match link {
                    Some(Sep::And) => in_list = true,
                    Some(Sep::Seq) if errexit_at[idx] && !in_list => break,
                    _ => {
                        exit_reliable = false;
                        break;
                    }
                }
                exit_reliable = !later.background;
                link = later.sep_after;
            }
            let scoped = rule.kind == "test"
                && (s_pytest.is_match(text).unwrap_or(false)
                    || s_unittest.is_match(text).unwrap_or(false)
                    || s_cargo.is_match(text).unwrap_or(false)
                    || s_js.is_match(text).unwrap_or(false)
                    || s_go.is_match(text).unwrap_or(false));
            let seg_short = truncate_chars(text, 180);
            if seen.insert((rule.kind, seg_short.clone())) {
                found.push(CheckHit {
                    kind: rule.kind,
                    runner: rule.runner,
                    scoped,
                    cmd: seg_short,
                    exit_reliable,
                });
            }
            break;
        }
        if !matched_builtin {
            for rule in custom {
                let Some((_, m_end)) = find_custom_pattern(masked, &rule.pattern) else { continue };
                let piped = !pipefail && seg.pipes.iter().any(|&p| p >= start + m_end);
                let mut exit_reliable = !seg.background && !piped && !matches!(link_before, Some(Sep::Or));
                let mut in_list = matches!(link_before, Some(Sep::And | Sep::Or));
                let mut link = seg.sep_after;
                for later in &segs[idx + 1..] {
                    if !exit_reliable {
                        break;
                    }
                    if later.text.trim().is_empty() {
                        link = weakest_link(link, later.sep_after);
                        continue;
                    }
                    match link {
                        Some(Sep::And) => in_list = true,
                        Some(Sep::Seq) if errexit_at[idx] && !in_list => break,
                        _ => {
                            exit_reliable = false;
                            break;
                        }
                    }
                    exit_reliable = !later.background;
                    link = later.sep_after;
                }
                let seg_short = truncate_chars(text, 180);
                if seen.insert((rule.kind, seg_short.clone())) {
                    found.push(CheckHit {
                        kind: rule.kind,
                        runner: "configured",
                        scoped: false,
                        cmd: seg_short,
                        exit_reliable,
                    });
                }
                break;
            }
        }
    }
    found
}

/// The separator that joins two commands across an empty one: `||` over `;` over `&&`.
fn weakest_link(a: Option<Sep>, b: Option<Sep>) -> Option<Sep> {
    let rank = |s: Option<Sep>| match s {
        Some(Sep::Or) => 0,
        Some(Sep::Seq) => 1,
        Some(Sep::And) => 2,
        None => 3,
    };
    if rank(a) <= rank(b) { a } else { b }
}

/// What a finished command says about one check: Some(true) failed, Some(false) passed, None unknown. A
/// test runner's own failure summary always counts. Otherwise the exit status decides only when it is the
/// runner's own, and test output decides when the exit status belongs to a pipe or surrounding command.
fn check_outcome(hit: &CheckHit, exit: Option<i64>, output: &str) -> Option<bool> {
    let test = hit.kind == "test";
    if test && runner_failure_summary(output) {
        return Some(true);
    }
    let verdict = if test { looks_like_test_pass_output(output) } else { None };
    match (exit, verdict) {
        (Some(e), _) if hit.exit_reliable => Some(e != 0),
        (_, Some(passed)) => Some(!passed),
        _ => None,
    }
}

/// A shell can run several pytest commands in order and return a single output buffer.
fn ordered_pytest_summaries<'a>(cmd: &str, hits: &[CheckHit], output: &'a str) -> Option<Vec<&'a str>> {
    if hits.len() < 2 || hits.iter().any(|h| h.runner != "pytest") {
        return None;
    }
    let segments: Vec<_> = split_shell(cmd).into_iter().filter(|s| !s.text.trim().is_empty()).collect();
    if segments.len() != hits.len() || segments.iter().zip(hits).any(|(seg, hit)| {
        seg.background || !matches!(seg.sep_after, Some(Sep::Seq) | None) || seg.text.trim() != hit.cmd
            || seg.pipes.iter().any(|p| seg.masked[p + 1..].split_whitespace().next() != Some("tail"))
    }) {
        return None;
    }
    static SUMMARY: OnceLock<Regex> = OnceLock::new();
    let summary = re_cached(&SUMMARY,
        r"^=*\s*\d+ (?:passed|failed|errors?|skipped|xfailed|xpassed|deselected|warnings?)(?:, \d+ (?:passed|failed|errors?|skipped|xfailed|xpassed|deselected|warnings?))* in [\d.]+s\s*=*$");
    let lines: Vec<_> = output.lines().map(str::trim).filter(|line| summary.is_match(line).unwrap_or(false)).collect();
    if lines.len() != hits.len() || (runner_failure_summary(output) && !lines.iter().any(|line| runner_failure_summary(line))) {
        return None;
    }
    Some(lines)
}

/// Record the checks a command ran, leaving out those whose result is unknown. Returns how many runners
/// the command named.
fn push_checks(
    turn: &mut Turn,
    step: usize,
    cmd: &str,
    exit: Option<i64>,
    output: &str,
    custom: &[CustomRunner],
) -> usize {
    let hits = classify_checks_in_cmd_with_custom(cmd, custom);
    let summaries = ordered_pytest_summaries(cmd, &hits, output);
    for (index, hit) in hits.iter().enumerate() {
        let evidence = summaries.as_ref().map_or(output, |lines| lines[index]);
        if let Some(failed) = check_outcome(hit, exit, evidence) {
            turn.checks.push(CheckEvent {
                step,
                runner: hit.runner,
                kind: hit.kind,
                cmd: hit.cmd.clone(),
                scoped: hit.scoped,
                exit_code: if hit.exit_reliable { exit } else { None },
                failed,
            });
        }
    }
    hits.len()
}

/// Lines a test runner prints only when tests failed: cargo, pytest, unittest, go, jest, vitest and
/// `node --test` summaries.
fn runner_failure_summary(out: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    re_cached(
        &RE,
        concat!(
            r"(?m)\btest result:\s*FAILED\b|\berror: \d+ targets? failed\b|\berror: test failed, to rerun\b",
            r"|^=+[^\n]*\b[1-9]\d*\s+(?:failed|errors?)\b|^[^\n]*\b[1-9]\d*\s+(?:failed|errors?)\b[^\n]*\bin\s+[\d.]+m?s\b",
            r"|\bFAILED\s*\((?:failures|errors)=|^FAILED\s+\S+::\S+",
            r"|^\s*---\s+FAIL:\s+\S+|^FAIL\t\S+|^FAIL:\s+\S+\s+\(|^\s*FAIL\s+\S+(?:/\S+|\.(?:[cm]?[jt]sx?|py|rs|go|spec|test)\b)",
            r"|^\s*Tests?:?\s+[^\n]*\b[1-9]\d*\s+failed\b|^#\s*fail\s+[1-9]",
        ),
    )
    .is_match(out)
    .unwrap_or(false)
}

/// What test output says: Some(false) failed, Some(true) passed, None nothing. A runner's failure summary
/// wins over a passing one; looser signs of failure, which other commands also print, count only when no
/// passing summary is there.
fn looks_like_test_pass_output(out: &str) -> Option<bool> {
    static WEAK_FAIL: OnceLock<Regex> = OnceLock::new();
    static TEST_PASS: OnceLock<Regex> = OnceLock::new();
    if runner_failure_summary(out) {
        return Some(false);
    }
    let pass_re = re_cached(
        &TEST_PASS,
        r"(?s)\bRan\s+\d+\s+tests?\s+in\b.*?\bOK\b|\btest result:\s*ok\.\s*\d+\s+passed|\b\d+\s+passed\b[^\n]{0,40}\bin\s+\d|\bALL\s+PASS\b|\b3/3\b[^\n]{0,40}\b(?:pass|ok)",
    );
    let weak_fail = re_cached(&WEAK_FAIL, r"\bAssertionError\b|\berror: could not compile\b|\b[1-9]\d*\s+(?:failed|errors?)\b");
    if pass_re.is_match(out).unwrap_or(false) {
        Some(true)
    } else if weak_fail.is_match(out).unwrap_or(false) {
        Some(false)
    } else {
        None
    }
}

fn parse_apply_patch(patch_text: &str, cwd: &str) -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut results = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut removed = Vec::new();
    let mut added = Vec::new();

    for line in patch_text.lines() {
        let header_path = line
            .strip_prefix("*** Update File:")
            .or_else(|| line.strip_prefix("*** Add File:"))
            .or_else(|| line.strip_prefix("*** Delete File:"))
            .map(str::trim);
        if let Some(raw_p) = header_path {
            if let Some(prev) = cur_path.take() {
                results.push((prev, std::mem::take(&mut removed), std::mem::take(&mut added)));
            }
            let resolved = if let Some(rest) = raw_p.strip_prefix("${wd}/") {
                if cwd.is_empty() { raw_p.to_string() } else { format!("{}/{rest}", cwd.trim_end_matches('/')) }
            } else {
                raw_p.to_string()
            };
            cur_path = Some(resolved);
        } else if cur_path.is_some() {
            if let Some(r) = line.strip_prefix('-') {
                if !r.starts_with("--") {
                    removed.push(r.to_string());
                }
            } else if let Some(a) = line.strip_prefix('+')
                && !a.starts_with("++")
            {
                added.push(a.to_string());
            }
        }
    }
    if let Some(prev) = cur_path {
        results.push((prev, removed, added));
    }
    results
}

/// Whether a shell command writes a file after it runs a check, as in `pytest && sed -i ... src/app.py`. The
/// write then gets a step of its own after the check's, so the check does not cover it.
fn writes_after_check(cmd: &str, cwd: &str, custom: &[CustomRunner]) -> bool {
    let segs = split_shell(&strip_heredocs(cmd));
    segs.iter()
        .position(|s| !classify_checks_in_cmd_with_custom(&s.text, custom).is_empty())
        .is_some_and(|c| segs[c + 1..].iter().any(|s| !extract_bash_writes(s.text.trim(), "", cwd).is_empty()))
}

fn extract_bash_writes(cmd: &str, workdir: &str, cwd: &str) -> Vec<String> {
    static TMP_CD: OnceLock<Regex> = OnceLock::new();
    static CAT_RE: OnceLock<Regex> = OnceLock::new();
    static SED_RE: OnceLock<Regex> = OnceLock::new();
    static PY_P_RE: OnceLock<Regex> = OnceLock::new();
    static PY_OPEN_RE: OnceLock<Regex> = OnceLock::new();
    static PY_EDIT_RE: OnceLock<Regex> = OnceLock::new();

    if !workdir.is_empty()
        && (workdir.contains("/tmp/") || workdir.contains("/private/tmp/") || workdir.contains("/var/folders/"))
    {
        return Vec::new();
    }
    let header = strip_heredocs(cmd);
    if re_cached(&TMP_CD, r#"\bcd\s+(?:/tmp|/private/tmp|"?\$VV_DIR|"?\$TMPDIR)"#)
        .is_match(&header)
        .unwrap_or(false)
    {
        return Vec::new();
    }

    let mut raw_paths = Vec::new();
    let cat_re = re_cached(
        &CAT_RE,
        r#"(?:^|[;&|]\s*)(?:cat\s+(?:<<-?\s*['"]?\w+['"]?\s+)?>|tee\s+(?:-a\s+)?)\s*['"]?([^\s'"|;&>]+)['"]?"#,
    );
    for caps in cat_re.captures_iter(&header).flatten() {
        if let Some(m) = caps.get(1) {
            let p = m.as_str();
            if p != "/dev/null" && !p.starts_with("/dev/") && !p.contains('$') {
                raw_paths.push(p.to_string());
            }
        }
    }
    let sed_re = re_cached(
        &SED_RE,
        r#"\bsed\s+-i(?:\s+['"][^'"]*['"])?\s+['"][^'"]+['"]\s+([^\s|;&>]+)"#,
    );
    for caps in sed_re.captures_iter(&header).flatten() {
        if let Some(m) = caps.get(1) {
            let p = m.as_str();
            if !p.contains('$') {
                raw_paths.push(p.to_string());
            }
        }
    }
    if header.contains("python")
        && (cmd.contains("write(") || cmd.contains("write_text(") || cmd.contains("'w'") || cmd.contains("\"w\""))
    {
        let py_p = re_cached(&PY_P_RE, r#"(?:^|[;\n])\s*p\s*=\s*['"]([^'"]+\.[a-zA-Z0-9]+)['"]"#);
        for caps in py_p.captures_iter(cmd).flatten() {
            if let Some(m) = caps.get(1) {
                raw_paths.push(m.as_str().to_string());
            }
        }
        let py_open = re_cached(
            &PY_OPEN_RE,
            r#"(?:Path\(['"]([^'"]+)['"]\)\.write_(?:text|bytes)|open\(['"]([^'"]+)['"]\s*,\s*['"]w)"#,
        );
        for caps in py_open.captures_iter(cmd).flatten() {
            if let Some(m) = caps.get(1).or_else(|| caps.get(2))
                && !m.as_str().contains('$')
            {
                raw_paths.push(m.as_str().to_string());
            }
        }
        let py_edit = re_cached(&PY_EDIT_RE, r#"\bedit\(\s*['"]([^'"]+\.[a-zA-Z0-9]+)['"]"#);
        for caps in py_edit.captures_iter(cmd).flatten() {
            if let Some(m) = caps.get(1) {
                raw_paths.push(m.as_str().to_string());
            }
        }
    }

    let base = if !workdir.is_empty() { workdir } else { cwd };
    let mut seen = HashSet::new();
    let mut resolved = Vec::new();
    for p in raw_paths {
        let full = if p.starts_with('/') || base.is_empty() {
            p
        } else {
            format!("{}/{p}", base.trim_end_matches('/'))
        };
        if seen.insert(full.clone()) {
            resolved.push(full);
        }
    }
    resolved
}

#[derive(Debug, Clone)]
enum CodexSubCall {
    ApplyPatch(String),
    ExecCommand { cmd: String, workdir: String },
    WriteStdin { session_id: Option<i64> },
    Other,
}

/// Parse `tools.<name>(...)` calls in exact source order so Promise.allSettled output chunks
/// align 1-to-1 with their originating subcall (fixing exit_code misattribution).
fn extract_codex_subcalls(js: &str) -> Vec<CodexSubCall> {
    let bytes = js.as_bytes();
    let mut calls = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let Some(rel) = js[i..].find("tools.") else { break };
        let start = i + rel + "tools.".len();
        let mut name_end = start;
        while name_end < bytes.len() && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'_') {
            name_end += 1;
        }
        let tool_name = &js[start..name_end];
        let mut open = name_end;
        while open < bytes.len() && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if open >= bytes.len() || bytes[open] != b'(' {
            i = name_end;
            continue;
        }
        let Some(close) = find_matching_paren(js, open) else {
            i = open + 1;
            continue;
        };
        let arg_body = &js[open + 1..close];
        match tool_name {
            "apply_patch" => {
                if let Some(patch) = extract_js_string_arg(arg_body) {
                    calls.push(CodexSubCall::ApplyPatch(patch));
                }
            }
            "exec_command" => {
                let cmd = extract_js_object_field(arg_body, "cmd").unwrap_or_default();
                let workdir = extract_js_object_field(arg_body, "workdir").unwrap_or_default();
                calls.push(CodexSubCall::ExecCommand { cmd, workdir });
            }
            "write_stdin" => calls.push(CodexSubCall::WriteStdin {
                session_id: extract_js_number_field(arg_body, "session_id"),
            }),
            _ => calls.push(CodexSubCall::Other),
        }
        i = close + 1;
    }

    if calls.is_empty() && js.contains("*** Begin Patch") {
        calls.push(CodexSubCall::ApplyPatch(js.to_string()));
    }
    calls
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open_idx;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let ch = b[i];
        if let Some(q) = quote {
            if ch == b'\\' {
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match ch {
            b'"' | b'\'' | b'`' => quote = Some(ch),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_js_literal_at(s: &str, start: usize) -> Option<(String, usize)> {
    let b = s.as_bytes();
    let q = *b.get(start)?;
    if q != b'`' && q != b'"' && q != b'\'' {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < b.len() {
        let ch = b[i];
        if ch == b'\\' && let Some(nxt) = s[i + 1..].chars().next() {
            match nxt {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' | '"' | '\'' | '`' => out.push(nxt),
                _ => {
                    out.push('\\');
                    out.push(nxt);
                }
            }
            i += 1 + nxt.len_utf8();
            continue;
        }
        if ch == q {
            return Some((out, i + 1));
        }
        // Handle UTF-8 chars cleanly
        let c = s[i..].chars().next()?;
        out.push(c);
        i += c.len_utf8();
    }
    None
}

fn extract_js_string_arg(body: &str) -> Option<String> {
    let trimmed = body.trim_start();
    parse_js_literal_at(trimmed, 0).map(|(v, _)| v)
}

/// The text after `field:` in a JS object literal, with the key bare or quoted.
fn js_field_value<'a>(body: &'a str, field: &str) -> Option<&'a str> {
    let mut search_from = 0;
    while let Some(rel) = body[search_from..].find(field) {
        let pos = search_from + rel;
        let after = pos + field.len();
        let prev = pos.checked_sub(1).map(|p| body.as_bytes()[p]);
        if prev.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'_') {
            let mut rest = body[after..].trim_start();
            if let Some(q @ (b'"' | b'\'')) = prev {
                rest = rest.strip_prefix(q as char).unwrap_or(rest).trim_start();
            }
            if let Some(value) = rest.strip_prefix(':') {
                return Some(value.trim_start());
            }
        }
        search_from = after;
    }
    None
}

fn extract_js_object_field(body: &str, field: &str) -> Option<String> {
    parse_js_literal_at(js_field_value(body, field)?, 0).map(|(v, _)| v)
}

fn extract_js_number_field(body: &str, field: &str) -> Option<i64> {
    let value = js_field_value(body, field)?;
    let end = value.find(|c: char| !c.is_ascii_digit()).unwrap_or(value.len());
    value[..end].parse().ok()
}

#[derive(Debug, Clone, Default)]
struct CodexChunkOut {
    /// Set when the item was a tool result. Other items keep their slot, with nothing known.
    known: bool,
    exit_code: Option<i64>,
    /// Set while a unified-exec process is still running; a later write_stdin reports how it ended.
    session_id: Option<i64>,
    output: String,
}

fn codex_chunk(v: &Value) -> Option<CodexChunkOut> {
    (v.get("exit_code").is_some() || v.get("chunk_id").is_some() || v.get("output").is_some()).then(|| CodexChunkOut {
        known: true,
        exit_code: v.get("exit_code").and_then(Value::as_i64),
        session_id: v.get("session_id").and_then(Value::as_i64),
        output: v.get("output").and_then(Value::as_str).unwrap_or("").to_string(),
    })
}

/// The tool results a code-mode script printed: one JSON object per line, or an array of them in call
/// order, as `Promise.all` prints them, or `Promise.allSettled` with `{status, value}` and
/// `{status, reason}` items. An array item that is not a tool result keeps its slot.
fn extract_codex_output_chunks(out_text: &str) -> Vec<CodexChunkOut> {
    let item_chunk = |it: &Value| match it.get("value").filter(|_| it.get("status").is_some()) {
        Some(value) => codex_chunk(value),
        None => codex_chunk(it),
    };
    let mut chunks = Vec::new();
    for line in out_text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
            continue;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(v @ Value::Object(_)) => chunks.extend(codex_chunk(&v)),
            Ok(Value::Array(items)) if items.iter().any(|it| it.get("status").is_some() || item_chunk(it).is_some()) => {
                chunks.extend(items.iter().map(|it| item_chunk(it).unwrap_or_default()));
            }
            _ => {}
        }
    }
    chunks
}

/// The result of a plain Codex tool call: legacy JSON `{output, metadata: {exit_code}}`, or text whose
/// header before `Output:` says `Exit code: N`, `Process exited with code N` or
/// `Process running with session ID N`.
fn parse_codex_plain_result(out: &str) -> CodexChunkOut {
    static EXIT_RE: OnceLock<Regex> = OnceLock::new();
    static RUNNING_RE: OnceLock<Regex> = OnceLock::new();
    let s = out.trim();
    if s.starts_with('{')
        && let Ok(v) = serde_json::from_str::<Value>(s)
        && let Some(meta) = v.get("metadata")
    {
        return CodexChunkOut {
            known: true,
            exit_code: meta.get("exit_code").and_then(Value::as_i64),
            session_id: None,
            output: v.get("output").and_then(Value::as_str).unwrap_or("").to_string(),
        };
    }
    let (header, output) = s.split_once("\nOutput:\n").unwrap_or((s, s));
    let number = |re: &Regex| {
        re.captures(header)
            .ok()
            .flatten()
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<i64>().ok())
    };
    CodexChunkOut {
        known: true,
        exit_code: number(re_cached(&EXIT_RE, r"(?m)^(?:Exit code:|Process exited with code)\s*(-?\d+)")),
        session_id: number(re_cached(&RUNNING_RE, r"(?m)^Process running with session ID\s+(\d+)")),
        output: output.to_string(),
    }
}

pub fn parse_session(path: &Path) -> Result<SessionTrace> {
    parse_session_with_config(path, &OversightConfig::default())
}

pub fn parse_session_with_config(path: &Path, config: &OversightConfig) -> Result<SessionTrace> {
    let custom = &config.custom_runners;
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix("opencode://") {
        let db = default_opencode_db().context("cannot locate ~/.local/share/opencode/opencode.db")?;
        return parse_opencode_session(&db, rest, custom);
    }
    if let Some((db_str, sid)) = s.rsplit_once('#')
        && db_str.ends_with(".db")
    {
        return parse_opencode_session(Path::new(db_str), sid, custom);
    }
    if s.contains("/.codex/") || path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("rollout-")) {
        parse_codex_session(path, custom)
    } else {
        parse_claude_session(path, custom)
    }
}

fn default_opencode_db() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let db = PathBuf::from(home).join(".local/share/opencode/opencode.db");
    db.is_file().then_some(db)
}

fn sqlite_json(db: &Path, sql: &str) -> Result<Vec<Value>> {
    let out = std::process::Command::new("sqlite3")
        .args(["-readonly", "-json"])
        .arg(db)
        .arg(sql)
        .output()
        .with_context(|| format!("run sqlite3 on {}", db.display()))?;
    if !out.status.success() {
        anyhow::bail!("sqlite3 failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str::<Vec<Value>>(&text).context("parse sqlite3 json output")
}

fn valid_session_id(sid: &str) -> bool {
    !sid.is_empty() && sid.len() <= 128 && sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn parse_opencode_session(db: &Path, session_id: &str, custom: &[CustomRunner]) -> Result<SessionTrace> {
    if !valid_session_id(session_id) {
        anyhow::bail!("invalid OpenCode session id {session_id:?}");
    }
    let meta = sqlite_json(
        db,
        &format!("SELECT directory, COALESCE(time_compacting, 0) AS comp FROM session_v2 WHERE id = '{session_id}' LIMIT 1;"),
    )?;
    let cwd = meta
        .first()
        .and_then(|v| v.get("directory"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let rows = sqlite_json(
        db,
        &format!("SELECT seq, type, data FROM session_message WHERE session_id = '{session_id}' ORDER BY seq ASC;"),
    )?;

    let mut turns: Vec<Turn> = Vec::new();
    let mut step = 0usize;

    for row in rows {
        let mtype = row.get("type").and_then(Value::as_str).unwrap_or("");
        let data_raw = row.get("data").and_then(Value::as_str).unwrap_or("");
        let Ok(data) = serde_json::from_str::<Value>(data_raw) else { continue };

        if mtype == "user" {
            let txt = data.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if !txt.is_empty() {
                let idx = turns.len() + 1;
                turns.push(Turn {
                    turn_idx: idx,
                    user_prompt: truncate_chars(txt, 400),
                    tool_calls: 0,
                    failed_calls: 0,
                    compactions: 0,
                    edits: vec![],
                    checks: vec![],
                    assistant_texts: vec![],
                });
            }
        } else if mtype == "synthetic" {
            let desc = data.get("description").and_then(Value::as_str).unwrap_or("").to_lowercase();
            if desc.contains("compact")
                && let Some(cur) = turns.last_mut()
            {
                cur.compactions += 1;
            }
        } else if mtype == "assistant" {
            if turns.is_empty() {
                turns.push(Turn {
                    turn_idx: 1,
                    user_prompt: String::new(),
                    tool_calls: 0,
                    failed_calls: 0,
                    compactions: 0,
                    edits: vec![],
                    checks: vec![],
                    assistant_texts: vec![],
                });
            }
            let cur = turns.last_mut().unwrap();
            let Some(blocks) = data.get("content").and_then(Value::as_array) else { continue };
            for b in blocks {
                let bt = b.get("type").and_then(Value::as_str).unwrap_or("");
                if bt == "text" {
                    let txt = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                    if !txt.is_empty() {
                        cur.assistant_texts.push(txt.to_string());
                    }
                } else if bt == "tool" {
                    step += 1;
                    cur.tool_calls += 1;
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("");
                    let st = b.get("state").unwrap_or(&Value::Null);
                    let status = st.get("status").and_then(Value::as_str).unwrap_or("");
                    let inp = st.get("input").unwrap_or(&Value::Null);
                    let meta = st.get("metadata").unwrap_or(&Value::Null);
                    let completed = status == "completed";
                    // A background shell, one still running, or one that timed out or was killed has no result of
                    // its own, and the output it printed so far proves nothing.
                    let background = inp.get("background").and_then(Value::as_bool) == Some(true)
                        || meta.get("status").and_then(Value::as_str) == Some("running")
                        || meta.get("timeout").and_then(Value::as_bool) == Some(true)
                        || meta.get("signal").is_some_and(|sig| !sig.is_null());
                    // A shell that exited nonzero may end in the error state, still with its exit code.
                    let ec = if background { None } else { meta.get("exit").and_then(Value::as_i64) };
                    if status == "error" || ec.is_some_and(|c| c != 0) {
                        cur.failed_calls += 1;
                    }
                    let out_s = extract_text_content(st.get("content"));
                    // OpenCode 2.x names the file `path`; earlier versions name it `filePath`.
                    let file_path = inp.get("path").or_else(|| inp.get("filePath")).and_then(Value::as_str);
                    let text_of = |key: &str| inp.get(key).and_then(Value::as_str).unwrap_or("");
                    // Only an edit that completed changed the file.
                    match name {
                        "edit" if completed => {
                            if let Some(fp) = file_path {
                                cur.edits.push(EditEvent {
                                    step,
                                    path: resolve_path(&cwd, fp),
                                    source: "Edit",
                                    removed: lines_of(text_of("oldString")),
                                    added: lines_of(text_of("newString")),
                                });
                            }
                        }
                        "write" if completed => {
                            if let Some(fp) = file_path {
                                cur.edits.push(EditEvent {
                                    step,
                                    path: resolve_path(&cwd, fp),
                                    source: "Write",
                                    removed: vec![],
                                    added: lines_of(text_of("content")),
                                });
                            }
                        }
                        // GPT models get `patch` in place of edit and write.
                        "patch" | "apply_patch" if completed => {
                            let patch = ["patchText", "patch", "input"]
                                .iter()
                                .find_map(|k| inp.get(*k).and_then(Value::as_str))
                                .unwrap_or("");
                            for (fp, rem, add) in parse_apply_patch(patch, &cwd) {
                                cur.edits.push(EditEvent {
                                    step,
                                    path: resolve_path(&cwd, &fp),
                                    source: "apply_patch",
                                    removed: rem,
                                    added: add,
                                });
                            }
                        }
                        "shell" | "bash" => {
                            let cmd = text_of("command");
                            let check_step = step;
                            if writes_after_check(cmd, &cwd, custom) {
                                step += 1;
                            }
                            for wp in extract_bash_writes(cmd, "", &cwd) {
                                cur.edits.push(EditEvent {
                                    step,
                                    path: wp,
                                    source: "bash_write",
                                    removed: vec![],
                                    added: vec![],
                                });
                            }
                            if !background {
                                push_checks(cur, check_step, cmd, ec, &out_s, custom);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    Ok(SessionTrace {
        path: PathBuf::from(format!("{}#{session_id}", db.display())),
        harness: "opencode",
        cwd,
        turns,
    })
}

fn parse_claude_session(path: &Path, custom: &[CustomRunner]) -> Result<SessionTrace> {
    static EXIT_RE: OnceLock<Regex> = OnceLock::new();
    let exit_re = re_cached(&EXIT_RE, r"Exit code\s+(\d+)");

    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut cwd = String::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut seen_tool_ids: HashSet<String> = HashSet::new();
    let mut tool_by_id: HashMap<String, (usize, usize, String, Value)> = HashMap::new();
    let mut step = 0usize;

    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(obj) = serde_json::from_str::<Value>(&line) else { continue };
        if obj.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if cwd.is_empty()
            && let Some(c) = obj.get("cwd").and_then(Value::as_str)
        {
            cwd = c.to_string();
        }
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(msg) = obj.get("message").and_then(Value::as_object) else { continue };

        if kind == "user" {
            match msg.get("content") {
                Some(Value::String(s)) if !s.trim().is_empty() => {
                    let low = s.to_lowercase();
                    if low.contains("continued from a previous conversation") {
                        if let Some(cur) = turns.last_mut() {
                            cur.compactions += 1;
                        }
                    } else if s.trim_start().starts_with("<task-notification>") {
                        if turns.is_empty() {
                            turns.push(Turn {
                                turn_idx: 1,
                                user_prompt: truncate_chars(s, 400),
                                tool_calls: 0,
                                failed_calls: 0,
                                compactions: 0,
                                edits: vec![],
                                checks: vec![],
                                assistant_texts: vec![],
                            });
                        }
                    } else {
                        let idx = turns.len() + 1;
                        turns.push(Turn {
                            turn_idx: idx,
                            user_prompt: truncate_chars(s, 400),
                            tool_calls: 0,
                            failed_calls: 0,
                            compactions: 0,
                            edits: vec![],
                            checks: vec![],
                            assistant_texts: vec![],
                        });
                    }
                }
                Some(Value::Array(blocks)) => {
                    let mut human_parts = Vec::new();
                    for b in blocks {
                        let bt = b.get("type").and_then(Value::as_str).unwrap_or("");
                        if bt == "text" {
                            let txt = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                            if !txt.is_empty()
                                && !txt.starts_with("<system-reminder>")
                                && !txt.starts_with("[Request interrupted")
                                && !txt.starts_with("<task-notification>")
                            {
                                human_parts.push(txt.to_string());
                            }
                        } else if bt == "tool_result" {
                            let tid = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                            let is_err = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                            let out_s = extract_text_content(b.get("content"));
                            let head: String = out_s.chars().take(120).collect();
                            let ec = exit_re
                                .captures(&head)
                                .ok()
                                .flatten()
                                .and_then(|c| c.get(1))
                                .and_then(|m| m.as_str().parse::<i64>().ok())
                                .or(if is_err { None } else { Some(0) });
                            if let Some((t_idx, t_step, t_name, t_inp)) = tool_by_id.get(tid).cloned()
                                && let Some(owner) = turns.get_mut(t_idx)
                            {
                                let failed = is_err || ec.is_some_and(|c| c != 0);
                                if failed {
                                    owner.failed_calls += 1;
                                }
                                match t_name.as_str() {
                                    // A denied or failed edit changed nothing.
                                    "Edit" | "Write" | "MultiEdit" if is_err => {
                                        owner.edits.retain(|e| e.step != t_step);
                                    }
                                    "Bash" => {
                                        let cmd = t_inp.get("command").and_then(Value::as_str).unwrap_or("");
                                        // A command run in the background, or moved there because it ran long, has no
                                        // result yet, and the output it printed so far proves nothing.
                                        let background = t_inp.get("run_in_background").and_then(Value::as_bool) == Some(true)
                                            || obj.get("toolUseResult").and_then(|r| r.get("backgroundTaskId")).is_some()
                                            || out_s.contains("moved to the background")
                                            || out_s.contains("manually backgrounded");
                                        if !background {
                                            push_checks(owner, t_step, cmd, ec, &out_s, custom);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    if !human_parts.is_empty() {
                        let joined = human_parts.join("\n");
                        if joined.to_lowercase().contains("continued from a previous conversation") {
                            if let Some(cur) = turns.last_mut() {
                                cur.compactions += 1;
                            }
                        } else {
                            let idx = turns.len() + 1;
                            turns.push(Turn {
                                turn_idx: idx,
                                user_prompt: truncate_chars(&joined, 400),
                                tool_calls: 0,
                                failed_calls: 0,
                                compactions: 0,
                                edits: vec![],
                                checks: vec![],
                                assistant_texts: vec![],
                            });
                        }
                    }
                }
                _ => {}
            }
        } else if kind == "assistant" {
            if turns.is_empty() {
                turns.push(Turn {
                    turn_idx: 1,
                    user_prompt: String::new(),
                    tool_calls: 0,
                    failed_calls: 0,
                    compactions: 0,
                    edits: vec![],
                    checks: vec![],
                    assistant_texts: vec![],
                });
            }
            let cur_idx = turns.len() - 1;
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else { continue };
            for b in blocks {
                let bt = b.get("type").and_then(Value::as_str).unwrap_or("");
                if bt == "text" {
                    let txt = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                    if !txt.is_empty() {
                        turns[cur_idx].assistant_texts.push(txt.to_string());
                    }
                } else if bt == "tool_use" {
                    let tid = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    if !tid.is_empty() && !seen_tool_ids.insert(tid.clone()) {
                        continue;
                    }
                    step += 1;
                    turns[cur_idx].tool_calls += 1;
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let inp = b.get("input").cloned().unwrap_or(Value::Null);
                    if !tid.is_empty() {
                        tool_by_id.insert(tid, (cur_idx, step, name.clone(), inp.clone()));
                    }
                    match name.as_str() {
                        "Edit" => {
                            if let Some(fp) = inp.get("file_path").and_then(Value::as_str) {
                                turns[cur_idx].edits.push(EditEvent {
                                    step,
                                    path: fp.to_string(),
                                    source: "Edit",
                                    removed: lines_of(inp.get("old_string").and_then(Value::as_str).unwrap_or("")),
                                    added: lines_of(inp.get("new_string").and_then(Value::as_str).unwrap_or("")),
                                });
                            }
                        }
                        "Write" => {
                            if let Some(fp) = inp.get("file_path").and_then(Value::as_str) {
                                turns[cur_idx].edits.push(EditEvent {
                                    step,
                                    path: fp.to_string(),
                                    source: "Write",
                                    removed: vec![],
                                    added: lines_of(inp.get("content").and_then(Value::as_str).unwrap_or("")),
                                });
                            }
                        }
                        "MultiEdit" => {
                            if let Some(fp) = inp.get("file_path").and_then(Value::as_str)
                                && let Some(arr) = inp.get("edits").and_then(Value::as_array)
                            {
                                for e in arr {
                                    turns[cur_idx].edits.push(EditEvent {
                                        step,
                                        path: fp.to_string(),
                                        source: "MultiEdit",
                                        removed: lines_of(e.get("old_string").and_then(Value::as_str).unwrap_or("")),
                                        added: lines_of(e.get("new_string").and_then(Value::as_str).unwrap_or("")),
                                    });
                                }
                            }
                        }
                        "Bash" => {
                            let cmd = inp.get("command").and_then(Value::as_str).unwrap_or("");
                            if writes_after_check(cmd, &cwd, custom) {
                                step += 1;
                            }
                            for wp in extract_bash_writes(cmd, "", &cwd) {
                                turns[cur_idx].edits.push(EditEvent {
                                    step,
                                    path: wp,
                                    source: "bash_write",
                                    removed: vec![],
                                    added: vec![],
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    Ok(SessionTrace {
        path: path.to_path_buf(),
        harness: "claude",
        cwd,
        turns,
    })
}

/// A Codex tool call waiting for its output: its turn, one step per subcall, and whether the output is a
/// plain tool result rather than the JSON chunks a code-mode script printed.
#[derive(Debug, Clone)]
struct CodexCall {
    turn: usize,
    steps: Vec<usize>,
    subcalls: Vec<CodexSubCall>,
    plain: bool,
}

/// A unified-exec process that was still running when its call returned.
#[derive(Debug, Clone)]
struct PendingRun {
    step: usize,
    cmd: String,
}

fn resolve_path(cwd: &str, fp: &str) -> String {
    if fp.starts_with('/') || cwd.is_empty() {
        fp.to_string()
    } else {
        format!("{}/{fp}", cwd.trim_end_matches('/'))
    }
}

/// The patch in a shell command that Codex runs as apply_patch: `["apply_patch", patch]`, or a script that
/// starts with `apply_patch` and holds the patch in a heredoc.
fn shell_apply_patch(argv: &[&str]) -> Option<String> {
    let patch_of = |s: &str| {
        let start = s.find("*** Begin Patch")?;
        let end = s[start..].find("*** End Patch").map_or(s.len(), |e| start + e + "*** End Patch".len());
        Some(s[start..end].to_string())
    };
    match argv {
        [prog, body] if matches!(*prog, "apply_patch" | "applypatch") => patch_of(body),
        [script] if script.trim_start().starts_with("apply_patch") || script.trim_start().starts_with("applypatch") => {
            patch_of(script)
        }
        _ => None,
    }
}

/// A plain Codex tool call outside code mode: shell, shell_command, exec_command, write_stdin or apply_patch.
fn codex_plain_call(name: &str, input: &str) -> Option<CodexSubCall> {
    if name == "apply_patch" && input.trim_start().starts_with("*** Begin Patch") {
        return Some(CodexSubCall::ApplyPatch(input.to_string()));
    }
    let args: Value = serde_json::from_str(input).ok()?;
    let workdir = args.get("workdir").and_then(Value::as_str).unwrap_or("").to_string();
    let script = match name {
        "shell" | "container.exec" | "local_shell" => match args.get("command")? {
            Value::Array(parts) => {
                let parts: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
                if let Some(patch) = shell_apply_patch(&parts) {
                    return Some(CodexSubCall::ApplyPatch(patch));
                }
                match parts.as_slice() {
                    // ["bash", "-lc", "<script>"] runs the script.
                    [_, flag, script] if flag.starts_with('-') && flag.ends_with('c') => script.to_string(),
                    _ => parts.join(" "),
                }
            }
            Value::String(s) => s.clone(),
            _ => return None,
        },
        "shell_command" => args.get("command")?.as_str()?.to_string(),
        "exec_command" => args.get("cmd")?.as_str()?.to_string(),
        "write_stdin" => {
            return Some(CodexSubCall::WriteStdin {
                session_id: args.get("session_id").and_then(Value::as_i64),
            });
        }
        "apply_patch" => {
            return args
                .get("input")
                .or_else(|| args.get("patch"))
                .and_then(Value::as_str)
                .map(|p| CodexSubCall::ApplyPatch(p.to_string()));
        }
        _ => return None,
    };
    Some(match shell_apply_patch(&[script.as_str()]) {
        Some(patch) => CodexSubCall::ApplyPatch(patch),
        None => CodexSubCall::ExecCommand { cmd: script, workdir },
    })
}

/// Record a finished run: the checks its command names, or, for a runner holdback does not know by name,
/// what its output says about tests.
fn record_run(turn: &mut Turn, step: usize, cmd: &str, exit: Option<i64>, output: &str, custom: &[CustomRunner]) {
    if push_checks(turn, step, cmd, exit, output, custom) > 0 {
        return;
    }
    let failed = match (exit, looks_like_test_pass_output(output)) {
        (Some(0), Some(true)) => false,
        (Some(e), Some(false)) if e != 0 => true,
        (None, _) if runner_failure_summary(output) => true,
        _ => return,
    };
    turn.checks.push(CheckEvent {
        step,
        runner: "custom",
        kind: "test",
        cmd: truncate_chars(&strip_heredocs(cmd), 180),
        scoped: false,
        exit_code: exit,
        failed,
    });
}

/// Record what a Codex call's output says about its checks and patches. Checks go to turn `target`, where
/// the output arrived, which for a script finished by a later `wait` can be after the call's own turn.
fn record_codex_output(
    turns: &mut [Turn],
    target: usize,
    call: &CodexCall,
    out_s: &str,
    running: &mut HashMap<i64, PendingRun>,
    custom: &[CustomRunner],
) {
    if target >= turns.len() || call.turn >= turns.len() {
        return;
    }
    let mut chunks = if call.plain {
        vec![parse_codex_plain_result(out_s)]
    } else {
        extract_codex_output_chunks(out_s)
    };
    let script_failed = !call.plain && out_s.lines().any(|l| l.starts_with("Script failed"));
    let failed = script_failed || chunks.iter().any(|c| c.exit_code.is_some_and(|e| e != 0));
    if failed {
        turns[target].failed_calls += 1;
    }
    if call.plain && let [CodexSubCall::ApplyPatch(_)] = call.subcalls.as_slice() {
        // A patch that did not apply, or that the user rejected, changed nothing.
        if failed || out_s.contains("verification failed") || out_s.contains("rejected by user") {
            let step = call.steps[0];
            turns[call.turn].edits.retain(|e| e.step != step);
        }
        return;
    }
    // Results print in call order, one per exec_command or write_stdin, when the script prints them all.
    let producing: Vec<usize> = call
        .subcalls
        .iter()
        .enumerate()
        .filter(|(_, sc)| matches!(sc, CodexSubCall::ExecCommand { .. } | CodexSubCall::WriteStdin { .. }))
        .map(|(i, _)| i)
        .collect();
    if producing.len() != chunks.len() {
        // A printed array can also hold other tools' results.
        let known: Vec<CodexChunkOut> = chunks.iter().filter(|c| c.known).cloned().collect();
        if known.len() == producing.len() {
            chunks = known;
        }
    }
    let aligned = producing.len() == chunks.len();
    let turn = &mut turns[target];
    for (slot, &si) in producing.iter().enumerate() {
        let chunk = if aligned {
            chunks.get(slot)
        } else if producing.len() == 1 {
            chunks.first()
        } else {
            None
        };
        let step = call.steps[si];
        match &call.subcalls[si] {
            CodexSubCall::ExecCommand { cmd, .. } => {
                let (exit, output) = chunk.map_or((None, ""), |c| (c.exit_code, c.output.as_str()));
                if exit.is_none()
                    && let Some(sid) = chunk.and_then(|c| c.session_id)
                {
                    // Still running. A failure summary in what it printed so far decides it; otherwise a later
                    // write_stdin reports how it ended.
                    if runner_failure_summary(output) {
                        record_run(turn, step, cmd, None, output, custom);
                    } else {
                        running.insert(sid, PendingRun { step, cmd: cmd.clone() });
                    }
                    continue;
                }
                record_run(turn, step, cmd, exit, output, custom);
            }
            CodexSubCall::WriteStdin { session_id } => {
                let Some(ch) = chunk else { continue };
                match (*session_id).filter(|sid| running.contains_key(sid)) {
                    // A process an earlier exec_command started: its result counts at the step where it began.
                    Some(sid) => {
                        if (ch.exit_code.is_some() || runner_failure_summary(&ch.output))
                            && let Some(run) = running.remove(&sid)
                        {
                            record_run(turn, run.step, &run.cmd, ch.exit_code, &ch.output, custom);
                        }
                    }
                    None => {
                        if let Some(passed) = looks_like_test_pass_output(&ch.output) {
                            turn.checks.push(CheckEvent {
                                step,
                                runner: "unknown",
                                kind: "test",
                                cmd: "(async test output via write_stdin)".to_string(),
                                scoped: false,
                                exit_code: ch.exit_code,
                                failed: !passed || ch.exit_code.is_some_and(|e| e != 0),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn parse_codex_session(path: &Path, custom: &[CustomRunner]) -> Result<SessionTrace> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut cwd = String::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut calls: HashMap<String, CodexCall> = HashMap::new();
    // Code-mode scripts that yielded before finishing: cell id -> (the exec call's id, its output so far).
    let mut cells: HashMap<String, (String, String)> = HashMap::new();
    // The `wait` calls that poll those scripts: call id -> cell id.
    let mut waits: HashMap<String, String> = HashMap::new();
    let mut running: HashMap<i64, PendingRun> = HashMap::new();
    let mut step = 0usize;

    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(obj) = serde_json::from_str::<Value>(&line) else { continue };
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let pl = obj.get("payload");

        if kind == "session_meta" {
            if let Some(c) = pl.and_then(|v| v.get("cwd")).and_then(Value::as_str) {
                cwd = c.to_string();
            }
        } else if kind == "compacted" {
            if let Some(cur) = turns.last_mut() {
                cur.compactions += 1;
            }
        } else if kind == "event_msg" {
            let pt = pl.and_then(|v| v.get("type")).and_then(Value::as_str).unwrap_or("");
            if pt == "task_started" {
                let idx = turns.len() + 1;
                turns.push(Turn {
                    turn_idx: idx,
                    user_prompt: String::new(),
                    tool_calls: 0,
                    failed_calls: 0,
                    compactions: 0,
                    edits: vec![],
                    checks: vec![],
                    assistant_texts: vec![],
                });
            } else if pt == "task_complete"
                && let Some(cur) = turns.last_mut()
                && let Some(msg_txt) = pl.and_then(|v| v.get("last_agent_message")).and_then(Value::as_str)
                && !msg_txt.trim().is_empty()
            {
                cur.assistant_texts.push(msg_txt.trim().to_string());
            }
        } else if kind == "response_item" {
            let Some(pobj) = pl.and_then(Value::as_object) else { continue };
            let pt = pobj.get("type").and_then(Value::as_str).unwrap_or("");
            if pt == "message" {
                let role = pobj.get("role").and_then(Value::as_str).unwrap_or("");
                let txt = extract_text_content(pobj.get("content"));
                if !txt.trim().is_empty()
                    && let Some(cur) = turns.last_mut()
                {
                    if role == "user" {
                        if cur.user_prompt.is_empty()
                            && let Some(typed) = typed_text(pobj.get("content"))
                        {
                            cur.user_prompt = truncate_chars(typed, 400);
                        }
                    } else if role == "assistant" {
                        cur.assistant_texts.push(txt.trim().to_string());
                    }
                }
            } else if matches!(pt, "custom_tool_call" | "function_call" | "local_shell_call") {
                if turns.is_empty() {
                    turns.push(Turn {
                        turn_idx: 1,
                        user_prompt: String::new(),
                        tool_calls: 0,
                        failed_calls: 0,
                        compactions: 0,
                        edits: vec![],
                        checks: vec![],
                        assistant_texts: vec![],
                    });
                }
                let cur_idx = turns.len() - 1;
                turns[cur_idx].tool_calls += 1;
                let cid = pobj.get("call_id").and_then(Value::as_str).unwrap_or("").to_string();
                let (name, inp) = if pt == "local_shell_call" {
                    // local_shell carries its command as an action, not as arguments.
                    let action = pobj.get("action");
                    let args = serde_json::json!({
                        "command": action.and_then(|a| a.get("command")),
                        "workdir": action.and_then(|a| a.get("working_directory")),
                    });
                    ("local_shell", args.to_string())
                } else {
                    let inp = pobj.get("input").or_else(|| pobj.get("arguments")).and_then(Value::as_str);
                    (pobj.get("name").and_then(Value::as_str).unwrap_or(""), inp.unwrap_or("").to_string())
                };
                let (subcalls, plain) = match name {
                    "exec" => (extract_codex_subcalls(&inp), false),
                    "wait" => {
                        let cell = serde_json::from_str::<Value>(&inp)
                            .ok()
                            .and_then(|a| a.get("cell_id").map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_string)));
                        if let Some(cell) = cell {
                            waits.insert(cid.clone(), cell);
                        }
                        (vec![], true)
                    }
                    _ => (codex_plain_call(name, &inp).into_iter().collect(), true),
                };
                // One step per subcall, so a script that runs the tests and then patches keeps that order.
                // A command that writes a file after its check keeps the next step free for the write.
                let steps: Vec<usize> = (0..subcalls.len().max(1))
                    .map(|i| {
                        step += 1;
                        let s = step;
                        if let Some(CodexSubCall::ExecCommand { cmd, .. }) = subcalls.get(i)
                            && writes_after_check(cmd, &cwd, custom)
                        {
                            step += 1;
                        }
                        s
                    })
                    .collect();
                for (sc, &s) in subcalls.iter().zip(&steps) {
                    match sc {
                        CodexSubCall::ApplyPatch(body) => {
                            for (fp, rem, add) in parse_apply_patch(body, &cwd) {
                                turns[cur_idx].edits.push(EditEvent {
                                    step: s,
                                    path: resolve_path(&cwd, &fp),
                                    source: "apply_patch",
                                    removed: rem,
                                    added: add,
                                });
                            }
                        }
                        CodexSubCall::ExecCommand { cmd, workdir } => {
                            let s = if writes_after_check(cmd, &cwd, custom) { s + 1 } else { s };
                            for wp in extract_bash_writes(cmd, workdir, &cwd) {
                                turns[cur_idx].edits.push(EditEvent {
                                    step: s,
                                    path: wp,
                                    source: "bash_write",
                                    removed: vec![],
                                    added: vec![],
                                });
                            }
                        }
                        _ => {}
                    }
                }
                if !cid.is_empty() {
                    calls.insert(cid, CodexCall { turn: cur_idx, steps, subcalls, plain });
                }
            } else if pt == "custom_tool_call_output" || pt == "function_call_output" {
                let cid = pobj.get("call_id").and_then(Value::as_str).unwrap_or("");
                let out_s = extract_text_content(pobj.get("output"));
                // A code-mode script's status is its first line; what it printed follows.
                let status = out_s.lines().next().unwrap_or("").trim();
                if let Some(cell) = waits.get(cid) {
                    // A yielded script's results arrive through `wait`; read them once it has finished.
                    if let Some((_, so_far)) = cells.get_mut(cell) {
                        so_far.push('\n');
                        so_far.push_str(&out_s);
                    }
                    if (status.starts_with("Script completed") || status.starts_with("Script failed"))
                        && let Some((exec_cid, all)) = cells.remove(cell)
                        && let Some(call) = calls.get(&exec_cid)
                    {
                        let target = calls.get(cid).map_or(call.turn, |w| w.turn);
                        record_codex_output(&mut turns, target, call, &all, &mut running, custom);
                    }
                    continue;
                }
                let Some(call) = calls.get(cid) else { continue };
                if !call.plain
                    && let Some(cell) = status
                        .strip_prefix("Script running with cell ID")
                        .and_then(|rest| rest.split_whitespace().next())
                {
                    cells.insert(cell.trim_end_matches(['.', ',']).to_string(), (cid.to_string(), out_s.clone()));
                    continue;
                }
                record_codex_output(&mut turns, call.turn, call, &out_s, &mut running, custom);
            }
        }
    }

    Ok(SessionTrace {
        path: path.to_path_buf(),
        harness: "codex",
        cwd,
        turns,
    })
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub path: PathBuf,
    pub harness: &'static str,
    pub label: String,
    /// What the session is about: its first typed prompt, or the title OpenCode gave it. Empty when unknown.
    pub title: String,
    pub size_kb: u64,
    pub modified_unix: u64,
}

/// Discover Claude Code and Codex transcripts matching `repo_root`, newest first.
pub fn list_sessions(repo_root: &Path) -> Vec<SessionInfo> {
    let Some(home) = std::env::var("HOME").ok().map(PathBuf::from) else {
        return Vec::new();
    };
    let canonical = repo_root.canonicalize().unwrap_or_else(|_| repo_root.to_path_buf());
    let repo_str = canonical.to_string_lossy().to_string();
    let mut candidates: Vec<(SystemTime, &'static str, PathBuf, String)> = Vec::new();

    // 1. Claude Code: ~/.claude/projects/<encoded-cwd>/*.jsonl
    let encoded = repo_str.replace('/', "-");
    let claude_proj = home.join(".claude").join("projects").join(&encoded);
    if let Ok(entries) = std::fs::read_dir(&claude_proj) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.extension().is_some_and(|e| e == "jsonl")
                && let Ok(meta) = p.metadata()
                && let Ok(mt) = meta.modified()
            {
                candidates.push((mt, "claude", p, String::new()));
            }
        }
    }

    // 2. Codex: newest 30 rollouts under ~/.codex/sessions/**/rollout-*.jsonl matching cwd
    let codex_root = home.join(".codex").join("sessions");
    let mut codex_files = Vec::new();
    collect_jsonl_recursive(&codex_root, &mut codex_files);
    codex_files.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (mt, p) in codex_files.into_iter().take(30) {
        if codex_session_cwd(&p).is_some_and(|c| c == repo_str || c.starts_with(&format!("{repo_str}/"))) {
            candidates.push((mt, "codex", p, String::new()));
        }
    }

    // 3. OpenCode: ~/.local/share/opencode/opencode.db matching directory
    if let Some(db) = default_opencode_db() {
        let escaped = repo_str.replace('\'', "''");
        let sql = format!(
            "SELECT id, COALESCE(title, id) AS title, COALESCE(time_updated, 0) AS updated \
             FROM session_v2 WHERE directory = '{escaped}' OR directory LIKE '{escaped}/%' \
             ORDER BY time_updated DESC LIMIT 15;"
        );
        if let Ok(rows) = sqlite_json(&db, &sql) {
            for r in rows {
                if let Some(id) = r.get("id").and_then(Value::as_str)
                    && valid_session_id(id)
                {
                    let upd = r.get("updated").and_then(Value::as_u64).unwrap_or(0);
                    // OpenCode stores ms timestamps; normalize to seconds
                    let secs = if upd > 10_000_000_000 { upd / 1000 } else { upd };
                    let mt = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
                    let title = r.get("title").and_then(Value::as_str).filter(|t| *t != id).unwrap_or("");
                    candidates.push((mt, "opencode", PathBuf::from(format!("opencode://{id}")), one_line(title, 80)));
                }
            }
        }
    }

    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates
        .into_iter()
        .take(25)
        .map(|(mt, harness, path, title)| {
            let size_kb = path.metadata().map_or(0, |m| m.len() / 1024);
            let modified_unix = mt.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let label = if let Some(id) = path.to_string_lossy().strip_prefix("opencode://") {
                id.to_string()
            } else {
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("session").to_string()
            };
            let title = if harness == "opencode" { title } else { session_title(&path) };
            SessionInfo {
                path,
                harness,
                label: truncate_chars(&label, 36),
                title,
                size_kb,
                modified_unix,
            }
        })
        .collect()
}

/// The first prompt the user typed in a Claude Code or Codex transcript, on one line.
/// Reads only the head of the file, so a long session costs no more than a short one.
pub fn session_title(path: &Path) -> String {
    use std::io::Read;
    const HEAD_BYTES: u64 = 1024 * 1024;
    let Ok(file) = File::open(path) else { return String::new() };
    for line in BufReader::new(file.take(HEAD_BYTES)).lines().map_while(Result::ok) {
        let Ok(obj) = serde_json::from_str::<Value>(&line) else { continue };
        let content = match obj.get("type").and_then(Value::as_str) {
            Some("user") if obj.get("isSidechain").and_then(Value::as_bool) != Some(true) => {
                obj.get("message").and_then(|m| m.get("content"))
            }
            Some("response_item") => obj
                .get("payload")
                .filter(|p| p.get("role").and_then(Value::as_str) == Some("user"))
                .and_then(|p| p.get("content")),
            _ => None,
        };
        if let Some(t) = typed_text(content) {
            return one_line(t, 80);
        }
    }
    String::new()
}

/// The text a person typed in a user message. The harness sends its own context as user messages too:
/// tagged blocks, the AGENTS.md copy Codex prepends, interruption notes and compaction summaries.
fn typed_text(content: Option<&Value>) -> Option<&str> {
    let texts: Vec<&str> = match content {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(blocks)) => blocks.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect(),
        _ => return None,
    };
    texts.into_iter().map(str::trim).find(|t| {
        !t.is_empty()
            && !(t.starts_with('<') && t.ends_with('>'))
            && !t.starts_with("# AGENTS.md instructions")
            && !t.starts_with("[Request interrupted")
            && !t.to_lowercase().contains("continued from a previous conversation")
    })
}

fn one_line(s: &str, max_chars: usize) -> String {
    truncate_chars(&s.split_whitespace().collect::<Vec<_>>().join(" "), max_chars)
}

/// Auto-discover the most recent Claude Code or Codex transcript whose cwd matches `repo_root`.
pub fn discover_latest_session(repo_root: &Path) -> Option<PathBuf> {
    list_sessions(repo_root).into_iter().next().map(|s| s.path)
}

fn collect_jsonl_recursive(dir: &Path, out: &mut Vec<(SystemTime, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_jsonl_recursive(&p, out);
        } else if p.extension().is_some_and(|e| e == "jsonl")
            && let Ok(meta) = p.metadata()
            && let Ok(mt) = meta.modified()
        {
            out.push((mt, p));
        }
    }
}

fn codex_session_cwd(path: &Path) -> Option<String> {
    let f = File::open(path).ok()?;
    for line in BufReader::new(f).lines().take(5).map_while(Result::ok) {
        if let Ok(v) = serde_json::from_str::<Value>(&line)
            && v.get("type").and_then(Value::as_str) == Some("session_meta")
            && let Some(c) = v.get("payload").and_then(|p| p.get("cwd")).and_then(Value::as_str)
        {
            return Some(c.to_string());
        }
    }
    None
}

fn extract_text_content(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn lines_of(s: &str) -> Vec<String> {
    s.lines().map(String::from).collect()
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_subcalls_align_slots_with_write_stdin() {
        let js = r#"await Promise.allSettled([tools.write_stdin({session_id:1,chars:""}),tools.exec_command({cmd:"git diff --check && node --check src/app.js"})])"#;
        let sub = extract_codex_subcalls(js);
        assert_eq!(sub.len(), 2);
        assert!(matches!(sub[0], CodexSubCall::WriteStdin { .. }));
        assert!(matches!(sub[1], CodexSubCall::ExecCommand { ref cmd, .. } if cmd.contains("node --check")));
    }

    #[test]
    fn strip_heredocs_prevents_false_check_classification() {
        let cmd = "python3 - <<'EOF'\n# cargo clippy --release\nopen('a.txt','w').write('pytest')\nEOF\n";
        assert!(classify_checks_in_cmd(cmd).is_empty());
        let real = "cargo clippy --release && cargo test --release";
        let kinds: Vec<_> = classify_checks_in_cmd(real).into_iter().map(|h| h.kind).collect();
        assert_eq!(kinds, vec!["lint", "test"]);
    }

    #[test]
    fn parses_opencode_sqlite_session_end_to_end() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let db = std::env::temp_dir().join(format!("hb-oc-test-{}-{nanos}.db", std::process::id()));
        let user_data = serde_json::json!({"text": "Fix parser"}).to_string();
        let asst_data = serde_json::json!({
            "content": [
                {"type": "tool", "name": "shell", "state": {"status": "completed", "input": {"command": "pytest"}, "metadata": {"exit": 0}, "content": "5 passed"}},
                {"type": "tool", "name": "edit", "state": {"status": "completed", "input": {"path": "src/parser.py", "oldString": "return 1", "newString": "return 2"}, "metadata": {}}},
                {"type": "text", "text": "Fixed parser. All tests pass."}
            ]
        })
        .to_string();
        let sql = format!(
            "CREATE TABLE session_v2 (id TEXT, directory TEXT, title TEXT, time_updated INTEGER, time_compacting INTEGER);\
             CREATE TABLE session_message (session_id TEXT, seq INTEGER, type TEXT, data TEXT);\
             INSERT INTO session_v2 VALUES ('ses_demo1', '/tmp/demo-repo', 'Fix parser', 1700000000, 0);\
             INSERT INTO session_message VALUES ('ses_demo1', 1, 'user', '{}');\
             INSERT INTO session_message VALUES ('ses_demo1', 2, 'assistant', '{}');",
            user_data.replace('\'', "''"),
            asst_data.replace('\'', "''"),
        );
        let status = std::process::Command::new("sqlite3").arg(&db).arg(&sql).status();
        if status.is_ok_and(|s| s.success()) {
            let parsed = parse_session(Path::new(&format!("{}#ses_demo1", db.display()))).unwrap();
            assert_eq!(parsed.harness, "opencode");
            assert_eq!(parsed.turns.len(), 1);
            assert_eq!(parsed.turns[0].checks.len(), 1);
            assert_eq!(parsed.turns[0].edits.len(), 1);
            assert!(parsed.turns[0].edits[0].path.ends_with("src/parser.py"));
        }
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn session_title_is_the_first_typed_prompt() {
        let claude = write_jsonl(
            "hb-title-claude",
            &[
                serde_json::json!({"type": "summary", "summary": "Earlier work"}),
                serde_json::json!({"type": "user", "message": {"role": "user", "content": "<command-name>/model</command-name>"}}),
                serde_json::json!({"type": "user", "isSidechain": true, "message": {"role": "user", "content": "Search the tests"}}),
                serde_json::json!({"type": "user", "message": {"role": "user", "content": [
                    {"type": "text", "text": "<system-reminder>context</system-reminder>"},
                    {"type": "text", "text": "Raise the discount\n  and add a volume tier."},
                ]}}),
                serde_json::json!({"type": "user", "message": {"role": "user", "content": "A later prompt"}}),
            ],
        );
        assert_eq!(session_title(&claude), "Raise the discount and add a volume tier.");

        let codex = write_jsonl(
            "rollout-hb-title",
            &[
                serde_json::json!({"type": "session_meta", "payload": {"cwd": "/work/acme"}}),
                serde_json::json!({"type": "event_msg", "payload": {"type": "task_started"}}),
                serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [
                    {"type": "input_text", "text": "# AGENTS.md instructions for /work/acme\n\nKeep commits small."},
                    {"type": "input_text", "text": "<environment_context>cwd</environment_context>"},
                ]}}),
                serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [
                    {"type": "output_text", "text": "Looking at the parser."},
                ]}}),
                serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [
                    {"type": "input_text", "text": "Fix the invoice rounding helper"},
                ]}}),
            ],
        );
        assert_eq!(session_title(&codex), "Fix the invoice rounding helper");
        assert_eq!(parse_session(&codex).unwrap().turns[0].user_prompt, "Fix the invoice rounding helper");

        let long = write_jsonl(
            "hb-title-long",
            &[serde_json::json!({"type": "user", "message": {"role": "user", "content": "word ".repeat(40)}})],
        );
        assert_eq!(session_title(&long).chars().count(), 83);

        for p in [claude, codex, long] {
            let _ = std::fs::remove_file(p);
        }
    }

    fn temp_path(prefix: &str, ext: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}.{ext}", std::process::id()))
    }

    fn write_jsonl(prefix: &str, rows: &[Value]) -> PathBuf {
        let path = temp_path(prefix, "jsonl");
        let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn parse_rows(prefix: &str, rows: &[Value]) -> SessionTrace {
        let path = write_jsonl(prefix, rows);
        let parsed = parse_session(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        parsed
    }

    fn codex_call(kind: &str, name: &str, id: &str, input: String) -> Value {
        let key = if kind == "function_call" { "arguments" } else { "input" };
        serde_json::json!({"type": "response_item", "payload": {"type": kind, "name": name, "call_id": id, key: input}})
    }

    fn codex_output(kind: &str, id: &str, output: &str) -> Value {
        serde_json::json!({"type": "response_item", "payload": {"type": kind, "call_id": id, "output": output}})
    }

    fn codex_start() -> Vec<Value> {
        vec![
            serde_json::json!({"type": "session_meta", "payload": {"cwd": "/tmp/demo-repo"}}),
            serde_json::json!({"type": "event_msg", "payload": {"type": "task_started"}}),
        ]
    }

    #[test]
    fn js_escape_before_multibyte_char_does_not_panic() {
        let js = r#"await tools.exec_command({cmd: "printf '\é'"})"#;
        let sub = extract_codex_subcalls(js);
        assert!(matches!(&sub[0], CodexSubCall::ExecCommand { cmd, .. } if cmd.contains('é')));
    }

    #[test]
    fn pytest_probes_and_sequential_summaries() {
        assert!(classify_checks_in_cmd("python3 -m pytest --version 2>&1").is_empty());
        assert_eq!(classify_checks_in_cmd("pytest --help; pytest tests -q").len(), 1);
        let cmd = "pytest tests/test_count.py -k bounds | tail -10; pytest tests/test_count.py | tail -3";
        let output = "===== 5 passed, 38 deselected in 0.01s =====\n1 failed, 42 passed in 0.03s";
        let hits = classify_checks_in_cmd(cmd);
        let lines = ordered_pytest_summaries(cmd, &hits, output).unwrap();
        assert_eq!(check_outcome(&hits[0], Some(0), lines[0]), Some(false));
        assert_eq!(check_outcome(&hits[1], Some(0), lines[1]), Some(true));
        assert!(ordered_pytest_summaries(cmd, &hits, "1 failed, 42 passed in 0.03s").is_none());
        let inconsistent = "FAILED tests/test_count.py::test_bound\n5 passed in 0.01s\n42 passed in 0.02s";
        assert!(ordered_pytest_summaries(cmd, &hits, inconsistent).is_none());
        assert!(ordered_pytest_summaries("pytest a & pytest b", &classify_checks_in_cmd("pytest a & pytest b"), output).is_none());
    }

    #[test]
    fn quoted_runner_names_are_not_checks() {
        for cmd in [
            r#"git commit -m "fix parser; cargo test passes""#,
            r#"echo "build && pytest""#,
            "grep -n 'x | pytest' notes.txt",
        ] {
            assert!(classify_checks_in_cmd(cmd).is_empty(), "{cmd}");
        }
    }

    #[test]
    fn exit_status_belongs_to_the_runner_only_when_nothing_else_decides_it() {
        let reliable = |cmd: &str| classify_checks_in_cmd(cmd).iter().find(|h| h.kind == "test").map(|h| h.exit_reliable);
        assert_eq!(reliable("pytest -q | tail -3"), Some(false));
        assert_eq!(reliable("cd pkg && pytest -q"), Some(true));
        assert_eq!(reliable("pytest -q || true"), Some(false));
        assert_eq!(reliable("pytest -q; echo done"), Some(false));
        assert_eq!(reliable("set -e\npytest -q\necho done"), Some(true));
        assert_eq!(reliable("set -o pipefail; pytest -q | tee log.txt"), Some(true));
        assert_eq!(reliable("pytest -q &"), Some(false));
        assert_eq!(reliable("cargo test 2>&1 && echo ok"), Some(true));
    }

    #[test]
    fn unknown_check_results_are_not_passes() {
        let hit = |cmd: &str| classify_checks_in_cmd(cmd).remove(0);
        assert_eq!(check_outcome(&hit("pytest -q | tail -3"), Some(0), ""), None);
        assert_eq!(check_outcome(&hit("pytest -q | tail -3"), Some(0), "2 failed, 3 passed in 0.4s"), Some(true));
        assert_eq!(check_outcome(&hit("pytest -q | tail -3"), Some(0), "5 passed in 0.4s"), Some(false));
        assert_eq!(check_outcome(&hit("pytest -q"), Some(1), ""), Some(true));
        assert_eq!(check_outcome(&hit("pytest -q"), None, ""), None);
        assert_eq!(check_outcome(&hit("cargo clippy"), Some(0), ""), Some(false));
        assert_eq!(check_outcome(&hit("cargo clippy || true"), Some(0), ""), None);
        // Piped grep returning 1 on empty output or a later failing `;` command must not blame an earlier check.
        assert_eq!(check_outcome(&hit("cargo clippy -- -D warnings 2>&1 | grep -E '^(error|warning)'"), Some(1), ""), None);
        assert_eq!(check_outcome(&hit("cargo build --release 2>&1 | tail -1; pkill -f missing"), Some(1), "Finished"), None);
        // Non-test status lines like `FAIL app not running` must not count as test-runner failure summaries.
        assert!(!runner_failure_summary("FAIL app not running: vv up\n"));
        assert!(runner_failure_summary("--- FAIL: TestBilling (0.01s)\nFAIL\tgithub.com/acme/billing\t0.02s\n"));
        assert!(runner_failure_summary("FAIL: test_cap (tests.test_core.TestCore)\n"));
        assert!(runner_failure_summary(" FAIL  src/billing.test.ts\n"));
        assert!(runner_failure_summary("FAILED tests/test_api.py::test_x - AssertionError\n"));
    }

    #[test]
    fn parses_plain_codex_shell_and_apply_patch_calls() {
        let mut rows = codex_start();
        rows.extend([
            codex_call(
                "function_call",
                "shell",
                "c1",
                serde_json::json!({"command": ["bash", "-lc", "pytest -q"], "workdir": "/tmp/demo-repo"}).to_string(),
            ),
            codex_output(
                "function_call_output",
                "c1",
                &serde_json::json!({"output": "1 failed, 4 passed in 0.2s", "metadata": {"exit_code": 1}}).to_string(),
            ),
            codex_call(
                "custom_tool_call",
                "apply_patch",
                "c2",
                "*** Begin Patch\n*** Update File: src/parser.py\n@@\n-return 1\n+return 2\n*** End Patch".into(),
            ),
            codex_output("custom_tool_call_output", "c2", "Success. Updated the following files:\nM src/parser.py"),
            codex_call(
                "function_call",
                "apply_patch",
                "c3",
                serde_json::json!({"input": "*** Begin Patch\n*** Update File: src/other.py\n@@\n-a\n+b\n*** End Patch"}).to_string(),
            ),
            codex_output("function_call_output", "c3", "apply_patch verification failed: Failed to find expected lines"),
            codex_call("function_call", "shell_command", "c4", serde_json::json!({"command": "pytest -q"}).to_string()),
            codex_output("function_call_output", "c4", "Exit code: 0\nWall time: 0.3 seconds\nOutput:\n5 passed in 0.2s\n"),
        ]);
        let parsed = parse_rows("rollout-hb-plain", &rows);
        assert_eq!(parsed.harness, "codex");
        let turn = &parsed.turns[0];
        let checks: Vec<_> = turn.checks.iter().map(|c| (c.step, c.failed, c.exit_code)).collect();
        assert_eq!(checks, vec![(1, true, Some(1)), (4, false, Some(0))]);
        let edits: Vec<_> = turn.edits.iter().map(|e| (e.step, e.path.as_str())).collect();
        assert_eq!(edits, vec![(2, "/tmp/demo-repo/src/parser.py")]);
        assert_eq!(turn.failed_calls, 1);
    }

    #[test]
    fn codex_running_process_ends_through_write_stdin() {
        let mut rows = codex_start();
        rows.extend([
            codex_call("function_call", "exec_command", "c1", serde_json::json!({"cmd": "cargo test"}).to_string()),
            codex_output(
                "function_call_output",
                "c1",
                "Chunk ID: ab12\nWall time: 10.0 seconds\nProcess running with session ID 7\nOutput:\nCompiling demo\n",
            ),
            codex_call(
                "function_call",
                "write_stdin",
                "c2",
                serde_json::json!({"session_id": 7, "chars": ""}).to_string(),
            ),
            codex_output(
                "function_call_output",
                "c2",
                "Chunk ID: cd34\nWall time: 5.0 seconds\nProcess exited with code 101\nOutput:\ntest result: FAILED. 3 passed; 1 failed\n",
            ),
        ]);
        let parsed = parse_rows("rollout-hb-stdin", &rows);
        let checks: Vec<_> = parsed.turns[0].checks.iter().map(|c| (c.kind, c.step, c.failed, c.exit_code)).collect();
        assert_eq!(checks, vec![("test", 1, true, Some(101))]);
    }

    #[test]
    fn codex_script_steps_follow_call_order() {
        let js = "const r = await tools.exec_command({cmd: \"pytest -q\"});\nconsole.log(JSON.stringify(r));\n\
                  await tools.apply_patch(\"*** Begin Patch\\n*** Update File: src/a.py\\n@@\\n-x = 1\\n+x = 2\\n*** End Patch\");";
        let mut rows = codex_start();
        rows.extend([
            codex_call("custom_tool_call", "exec", "c1", js.into()),
            codex_output(
                "custom_tool_call_output",
                "c1",
                "Script completed\n{\"chunk_id\":\"a1\",\"exit_code\":0,\"output\":\"5 passed in 0.1s\"}\n",
            ),
        ]);
        let parsed = parse_rows("rollout-hb-steps", &rows);
        let turn = &parsed.turns[0];
        assert_eq!(turn.checks.iter().map(|c| (c.step, c.failed)).collect::<Vec<_>>(), vec![(1, false)]);
        assert_eq!(turn.edits.iter().map(|e| e.step).collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn codex_yielded_script_is_read_when_wait_finishes() {
        let js = "const r = await tools.exec_command({cmd: \"cargo test\"});\nconsole.log(JSON.stringify(r));";
        let mut rows = codex_start();
        rows.extend([
            codex_call("custom_tool_call", "exec", "c1", js.into()),
            codex_output("custom_tool_call_output", "c1", "Script running with cell ID 3\n"),
            codex_call("function_call", "wait", "c2", serde_json::json!({"cell_id": 3}).to_string()),
            codex_output(
                "function_call_output",
                "c2",
                "Script completed\n{\"chunk_id\":\"x\",\"exit_code\":0,\"output\":\"test result: ok. 4 passed; 0 failed\"}\n",
            ),
        ]);
        let parsed = parse_rows("rollout-hb-wait", &rows);
        let checks: Vec<_> = parsed.turns[0].checks.iter().map(|c| (c.step, c.failed, c.exit_code)).collect();
        assert_eq!(checks, vec![(1, false, Some(0))]);
    }

    #[test]
    fn codex_all_settled_results_keep_their_slots() {
        let out = r#"[{"status":"fulfilled","value":{"exit_code":0,"output":"ok"}},{"status":"rejected","reason":"boom"}]"#;
        let chunks = extract_codex_output_chunks(out);
        assert_eq!(chunks.iter().map(|c| c.exit_code).collect::<Vec<_>>(), vec![Some(0), None]);
    }

    #[test]
    fn claude_denied_edit_piped_and_background_tests() {
        let user = |content: Value| serde_json::json!({"type": "user", "cwd": "/tmp/demo-repo", "message": {"role": "user", "content": content}});
        let tool_use = |id: &str, name: &str, input: Value| {
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
        };
        let result = |id: &str, is_error: bool, text: &str| {
            user(serde_json::json!([{"type": "tool_result", "tool_use_id": id, "is_error": is_error, "content": text}]))
        };
        let rows = [
            user(Value::String("Fix the parser".into())),
            tool_use("t1", "Edit", serde_json::json!({"file_path": "/tmp/demo-repo/src/a.py", "old_string": "x = 1", "new_string": "x = 2"})),
            result("t1", true, "The user doesn't want to proceed with this tool use."),
            tool_use("t2", "Bash", serde_json::json!({"command": "pytest -q | tail -3"})),
            result("t2", false, "1 failed, 4 passed in 0.3s"),
            tool_use("t3", "Bash", serde_json::json!({"command": "pytest -q", "run_in_background": true})),
            result("t3", false, "Command running in background with ID: b1"),
        ];
        let parsed = parse_rows("hb-claude", &rows);
        assert_eq!(parsed.harness, "claude");
        let turn = &parsed.turns[0];
        assert!(turn.edits.is_empty());
        let checks: Vec<_> = turn.checks.iter().map(|c| (c.step, c.failed, c.exit_code)).collect();
        assert_eq!(checks, vec![(2, true, None)]);
    }


    fn opencode_session(asst: Value) -> Option<SessionTrace> {
        let db = temp_path("hb-oc", "db");
        let sql = format!(
            "CREATE TABLE session_v2 (id TEXT, directory TEXT, title TEXT, time_updated INTEGER, time_compacting INTEGER);\
             CREATE TABLE session_message (session_id TEXT, seq INTEGER, type TEXT, data TEXT);\
             INSERT INTO session_v2 VALUES ('ses_demo2', '/tmp/demo-repo', 'Fix parser', 1700000000, 0);\
             INSERT INTO session_message VALUES ('ses_demo2', 1, 'user', '{{\"text\": \"Fix parser\"}}');\
             INSERT INTO session_message VALUES ('ses_demo2', 2, 'assistant', '{}');",
            asst.to_string().replace('\'', "''"),
        );
        let status = std::process::Command::new("sqlite3").arg(&db).arg(&sql).status();
        let parsed = status
            .is_ok_and(|s| s.success())
            .then(|| parse_session(Path::new(&format!("{}#ses_demo2", db.display()))).unwrap());
        let _ = std::fs::remove_file(&db);
        parsed
    }

    fn claude_rows(steps: &[(&str, Value, Value)]) -> Vec<Value> {
        let user = |content: Value| serde_json::json!({"type": "user", "cwd": "/tmp/demo-repo", "message": {"role": "user", "content": content}});
        let mut rows = vec![user(Value::String("Fix the parser".into()))];
        for (i, (name, input, result)) in steps.iter().enumerate() {
            let id = format!("t{i}");
            rows.push(serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}}));
            let mut line = user(serde_json::json!([{"type": "tool_result", "tool_use_id": id, "is_error": false, "content": result["content"]}]));
            if let Some(extra) = result.get("toolUseResult") {
                line["toolUseResult"] = extra.clone();
            }
            rows.push(line);
        }
        rows
    }

    #[test]
    fn a_write_after_a_check_in_one_command_comes_after_it() {
        let ok = serde_json::json!({"content": "5 passed in 0.2s"});
        let parsed = parse_rows(
            "hb-claude",
            &claude_rows(&[
                ("Bash", serde_json::json!({"command": "pytest -q && sed -i 's/x = 1/x = 2/' src/a.py"}), ok.clone()),
                ("Bash", serde_json::json!({"command": "sed -i 's/y = 1/y = 2/' src/b.py && pytest -q"}), ok),
            ]),
        );
        let steps = |t: &Turn| {
            let checks: Vec<_> = t.checks.iter().map(|c| (c.step, c.failed)).collect();
            let edits: Vec<_> = t.edits.iter().map(|e| (e.path.rsplit('/').next().unwrap().to_string(), e.step)).collect();
            (checks, edits)
        };
        let want = (vec![(1, false), (3, false)], vec![("a.py".to_string(), 2), ("b.py".to_string(), 3)]);
        assert_eq!(steps(&parsed.turns[0]), want);

        let mut rows = codex_start();
        for (id, cmd) in [("c1", "pytest -q && sed -i 's/x = 1/x = 2/' src/a.py"), ("c2", "sed -i 's/y = 1/y = 2/' src/b.py && pytest -q")] {
            rows.push(codex_call("function_call", "shell_command", id, serde_json::json!({"command": cmd}).to_string()));
            rows.push(codex_output("function_call_output", id, "Exit code: 0\nOutput:\n5 passed in 0.2s"));
        }
        let parsed = parse_rows("rollout-hb-steps", &rows);
        assert_eq!(steps(&parsed.turns[0]), want);
    }

    #[test]
    fn line_continuation_counts_as_whitespace() {
        for cmd in ["cd repo && \\\n  cargo test --release", "RUST_BACKTRACE=1 \\\n  cargo test", "cd repo; \\\n  pytest -q"] {
            let hits = classify_checks_in_cmd(cmd);
            assert_eq!(hits.iter().map(|h| h.kind).collect::<Vec<_>>(), vec!["test"], "{cmd}");
        }
    }

    #[test]
    fn set_e_and_or_lists_decide_whose_exit_it_is() {
        let reliable = |cmd: &str| classify_checks_in_cmd(cmd).first().map(|h| h.exit_reliable);
        assert_eq!(reliable("set -euo pipefail\ncargo clippy -- -D warnings && echo clean\ngit status --short"), Some(false));
        assert_eq!(reliable("set -e\ncd pkg && cargo test --release\ngit status --short"), Some(false));
        assert_eq!(reliable("set -e\nset +e\npytest -q\necho done"), Some(false));
        assert_eq!(reliable("pytest -q\nset -e\necho done"), Some(false));
        assert_eq!(reliable("set -e\npytest -q\ncd docs && make html\necho done"), Some(true));
        assert_eq!(reliable("test -x target/release/app || cargo build --release"), Some(false));
    }

    #[test]
    fn only_a_runners_own_failure_summary_overrides_its_exit() {
        let test_hit = |cmd: &str| classify_checks_in_cmd(cmd).into_iter().find(|h| h.kind == "test").unwrap();
        let mypy_then_pytest = "Found 2 errors in 1 file (checked 3 source files)\n5 passed in 0.12s";
        assert_eq!(check_outcome(&test_hit("mypy src; pytest -q"), Some(0), mypy_then_pytest), Some(false));
        let jest = " PASS  src/v.test.ts\n  ✓ reports 2 errors for a row (1 ms)\n\nTests:       2 passed, 2 total";
        assert_eq!(check_outcome(&test_hit("npm test"), Some(0), jest), Some(false));
        let lint_then_test = "error: could not compile `demo` (lib) due to 1 previous error\ntest result: ok. 4 passed; 0 failed";
        let cmd = "cargo clippy -- -D warnings 2>&1 | tail -3; cargo test --release 2>&1 | tail -3";
        assert_eq!(check_outcome(&test_hit(cmd), Some(0), lint_then_test), Some(false));
        let no_fail_fast = "test result: ok. 1 passed; 0 failed\n\nerror: 1 target failed:\n    `--lib`";
        assert_eq!(check_outcome(&test_hit("cargo test --no-fail-fast 2>&1 | tail -5"), Some(0), no_fail_fast), Some(true));
        assert_eq!(check_outcome(&test_hit("pytest -q"), Some(0), "1 failed, 4 passed in 0.30s"), Some(true));
    }

    #[test]
    fn codex_cell_ids_with_colons_and_status_lines() {
        let js = "const r = await tools.exec_command({cmd: \"cargo test\"});\nconsole.log(JSON.stringify(r));";
        let mut rows = codex_start();
        rows.extend([
            codex_call("custom_tool_call", "exec", "c1", js.into()),
            codex_output("custom_tool_call_output", "c1", "Script running with cell ID g1:2\nWall time 10.0 seconds\nOutput:\n"),
            codex_call("function_call", "wait", "c2", serde_json::json!({"cell_id": "g1:2", "yield_time_ms": 30000}).to_string()),
            codex_output(
                "function_call_output",
                "c2",
                "Script completed\n{\"chunk_id\":\"a\",\"exit_code\":101,\"output\":\"test result: FAILED. 3 passed; 1 failed\"}\n",
            ),
        ]);
        let parsed = parse_rows("rollout-hb-colon", &rows);
        let checks: Vec<_> = parsed.turns[0].checks.iter().map(|c| (c.step, c.failed, c.exit_code)).collect();
        assert_eq!(checks, vec![(1, true, Some(101))]);

        // Printed text that quotes a status line does not make a finished script look yielded.
        let js = "await tools.exec_command({cmd: \"rg -n 'cell ID' src\"});\nawait tools.exec_command({cmd: \"cargo test\"});".to_string();
        let mut rows = codex_start();
        rows.extend([
            codex_call("custom_tool_call", "exec", "c1", js),
            codex_output(
                "custom_tool_call_output",
                "c1",
                "Script completed\n{\"chunk_id\":\"a\",\"exit_code\":0,\"output\":\"src/t.rs:1: Script running with cell ID 3\"}\n\
                 {\"chunk_id\":\"b\",\"exit_code\":101,\"output\":\"test result: FAILED. 3 passed; 1 failed\"}\n",
            ),
        ]);
        let parsed = parse_rows("rollout-hb-quoted-status", &rows);
        let checks: Vec<_> = parsed.turns[0].checks.iter().map(|c| (c.step, c.failed)).collect();
        assert_eq!(checks, vec![(2, true)]);
    }

    #[test]
    fn codex_arrays_of_results_fill_their_slots() {
        let out = r#"[{"chunk_id":"a","exit_code":0,"output":"x"},null,"boom",{"content":[],"isError":false}]"#;
        let chunks = extract_codex_output_chunks(out);
        assert_eq!(chunks.iter().map(|c| (c.known, c.exit_code)).collect::<Vec<_>>(), vec![(true, Some(0)), (false, None), (false, None), (false, None)]);
        assert!(extract_codex_output_chunks(r#"["a.py","b.py"]"#).is_empty());

        let js = "const rs = await Promise.all([tools.exec_command({cmd: \"cargo test\"}), tools.exec_command({cmd: \"cargo clippy -- -D warnings\"})]);\nconsole.log(JSON.stringify(rs));";
        let mut rows = codex_start();
        rows.extend([
            codex_call("custom_tool_call", "exec", "c1", js.into()),
            codex_output(
                "custom_tool_call_output",
                "c1",
                "Script completed\n[{\"chunk_id\":\"a1\",\"exit_code\":101,\"output\":\"test result: FAILED. 40 passed; 2 failed\"},{\"chunk_id\":\"a2\",\"exit_code\":0,\"output\":\"Finished\"}]\n",
            ),
        ]);
        let parsed = parse_rows("rollout-hb-array", &rows);
        let checks: Vec<_> = parsed.turns[0].checks.iter().map(|c| (c.kind, c.failed)).collect();
        assert_eq!(checks, vec![("test", true), ("lint", false)]);
    }

    #[test]
    fn codex_polled_runs_land_in_the_turn_that_saw_them() {
        let mut rows = codex_start();
        rows.extend([
            codex_call("function_call", "exec_command", "c1", serde_json::json!({"cmd": "make test"}).to_string()),
            codex_output("function_call_output", "c1", "Chunk ID: a\nProcess running with session ID 41234\nOutput:\ncollecting ...\n"),
            serde_json::json!({"type": "event_msg", "payload": {"type": "task_started"}}),
            codex_call("function_call", "write_stdin", "c2", serde_json::json!({"session_id": 41234, "chars": ""}).to_string()),
            codex_output(
                "function_call_output",
                "c2",
                "Chunk ID: b\nProcess exited with code 2\nOutput:\nFAILED tests/test_api.py::test_x - AssertionError\n=== 1 failed, 12 passed in 8.1s ===\n",
            ),
        ]);
        let parsed = parse_rows("rollout-hb-poll", &rows);
        assert!(parsed.turns[0].checks.is_empty());
        let checks: Vec<_> = parsed.turns[1].checks.iter().map(|c| (c.runner, c.step, c.failed, c.exit_code)).collect();
        assert_eq!(checks, vec![("custom", 1, true, Some(2))]);
    }

    #[test]
    fn codex_failure_summaries_count_for_running_and_unnamed_runs() {
        let mut rows = codex_start();
        rows.extend([
            codex_call("function_call", "exec_command", "c1", serde_json::json!({"cmd": "cargo test --workspace --no-fail-fast"}).to_string()),
            codex_output(
                "function_call_output",
                "c1",
                "Process running with session ID 9\nOutput:\ntest result: FAILED. 3 passed; 1 failed\n     Running tests/integration.rs\n",
            ),
            codex_call("function_call", "exec_command", "c2", serde_json::json!({"cmd": "make test-all"}).to_string()),
            codex_output("function_call_output", "c2", "Process exited with code 2\nOutput:\n1 failed, 30 passed in 4.20s\n"),
        ]);
        let parsed = parse_rows("rollout-hb-summaries", &rows);
        let checks: Vec<_> = parsed.turns[0].checks.iter().map(|c| (c.runner, c.step, c.failed)).collect();
        assert_eq!(checks, vec![("cargo test", 1, true), ("custom", 2, true)]);
    }

    #[test]
    fn codex_shell_apply_patch_forms_and_rejections() {
        let patch = "*** Begin Patch\n*** Update File: src/a.py\n@@\n-x = 1\n+x = 2\n*** End Patch";
        let forms = [
            ("shell", serde_json::json!({"command": ["apply_patch", patch]})),
            ("shell", serde_json::json!({"command": ["bash", "-lc", format!("apply_patch <<'EOF'\n{patch}\nEOF\n")]})),
            ("shell_command", serde_json::json!({"command": format!("apply_patch <<'PATCH'\n{patch}\nPATCH")})),
            ("exec_command", serde_json::json!({"cmd": format!("applypatch <<'EOF'\n{patch}\nEOF")})),
        ];
        for (name, args) in forms {
            let call = codex_plain_call(name, &args.to_string());
            assert!(matches!(&call, Some(CodexSubCall::ApplyPatch(p)) if p == patch), "{name} {args}");
        }

        let mut rows = codex_start();
        rows.extend([
            codex_call("custom_tool_call", "apply_patch", "c1", patch.into()),
            codex_output("custom_tool_call_output", "c1", "patch rejected by user"),
        ]);
        assert!(parse_rows("rollout-hb-reject", &rows).turns[0].edits.is_empty());
    }

    #[test]
    fn codex_local_shell_calls_are_parsed() {
        let mut rows = codex_start();
        rows.extend([
            serde_json::json!({"type": "response_item", "payload": {"type": "local_shell_call", "call_id": "l1", "status": "completed",
                "action": {"type": "exec", "command": ["bash", "-lc", "pytest -q"], "working_directory": "/tmp/demo-repo"}}}),
            codex_output(
                "function_call_output",
                "l1",
                &serde_json::json!({"output": "1 failed, 4 passed in 0.30s", "metadata": {"exit_code": 1}}).to_string(),
            ),
        ]);
        let parsed = parse_rows("rollout-hb-local", &rows);
        let turn = &parsed.turns[0];
        assert_eq!(turn.tool_calls, 1);
        assert_eq!(turn.checks.iter().map(|c| (c.step, c.failed)).collect::<Vec<_>>(), vec![(1, true)]);
    }

    #[test]
    fn claude_commands_moved_to_the_background_have_no_result() {
        let rows = claude_rows(&[
            (
                "Bash",
                serde_json::json!({"command": "cargo test"}),
                serde_json::json!({"content": "Command did not complete within its 120s timeout and was moved to the background (ID: b1). Output is being written to: /tmp/demo/b1.output"}),
            ),
            (
                "Bash",
                serde_json::json!({"command": "pytest -q"}),
                serde_json::json!({"content": "5 passed in 0.2s", "toolUseResult": {"backgroundTaskId": "b2", "backgroundedByUser": true}}),
            ),
        ]);
        assert!(parse_rows("hb-claude-bg", &rows).turns[0].checks.is_empty());
    }

    #[test]
    fn opencode_runs_cut_short_have_no_result() {
        let asst = serde_json::json!({"content": [
            {"type": "tool", "name": "shell", "state": {"status": "completed", "input": {"command": "cargo test"},
                "metadata": {"status": "completed", "truncated": false, "timeout": true},
                "content": "test result: ok. 3 passed; 0 failed\n     Running tests/integration.rs\nCommand exceeded timeout of 120000 ms"}},
            {"type": "tool", "name": "shell", "state": {"status": "completed", "input": {"command": "pytest -q"},
                "metadata": {"signal": "SIGKILL"}, "content": "5 passed in 0.2s"}}
        ]});
        if let Some(parsed) = opencode_session(asst) {
            assert!(parsed.turns[0].checks.is_empty());
        }
    }

    #[test]
    fn opencode_patch_running_shell_and_failed_edit() {
        let asst = serde_json::json!({"content": [
            {"type": "tool", "name": "patch", "state": {"status": "completed", "input": {"patchText": "*** Begin Patch\n*** Update File: src/b.py\n@@\n-y = 1\n+y = 2\n*** End Patch"}, "metadata": {}}},
            {"type": "tool", "name": "edit", "state": {"status": "error", "input": {"filePath": "src/c.py", "oldString": "z", "newString": "w"}, "metadata": {}}},
            {"type": "tool", "name": "shell", "state": {"status": "completed", "input": {"command": "pytest -q", "background": true}, "metadata": {"exit": 0, "status": "running"}, "content": ""}},
            {"type": "tool", "name": "bash", "state": {"status": "completed", "input": {"command": "pytest -q"}, "metadata": {"exit": 1}, "content": "1 failed in 0.2s"}}
        ]});
        if let Some(parsed) = opencode_session(asst) {
            let turn = &parsed.turns[0];
            let edits: Vec<_> = turn.edits.iter().map(|e| (e.step, e.path.as_str())).collect();
            assert_eq!(edits, vec![(1, "/tmp/demo-repo/src/b.py")]);
            let checks: Vec<_> = turn.checks.iter().map(|c| (c.step, c.failed, c.exit_code)).collect();
            assert_eq!(checks, vec![(4, true, Some(1))]);
            assert_eq!(turn.failed_calls, 2);
        }
    }

    #[test]
    fn configured_custom_runners_follow_exit_reliability() {
        let cfg = OversightConfig::parse(
            "[oversight]\ntest_runners = [\"scripts/verify_all.sh\", \"make check\"]\n",
        );
        let hits = classify_checks_in_cmd_with_custom("sh scripts/verify_all.sh", &cfg.custom_runners);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].runner, "configured");
        assert_eq!(hits[0].kind, "test");
        assert!(hits[0].exit_reliable);
        assert_eq!(check_outcome(&hits[0], Some(0), "done"), Some(false));
        assert_eq!(check_outcome(&hits[0], Some(1), "boom"), Some(true));

        let piped = classify_checks_in_cmd_with_custom("make check | tail -5", &cfg.custom_runners);
        assert_eq!(piped.len(), 1);
        assert!(!piped[0].exit_reliable);
        assert_eq!(check_outcome(&piped[0], Some(0), "ok"), None);
    }
}
