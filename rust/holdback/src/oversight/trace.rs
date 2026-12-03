//! Multi-harness session trace discovery and parsing (Claude Code and Codex).
//! Reads native local JSONL transcripts without requiring proxy mode.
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
    re: Regex,
}

fn check_rules() -> &'static [CheckRule] {
    static RULES: OnceLock<Vec<CheckRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        [
            ("test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?cargo\s+test\b"),
            ("test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:uv\s+run\s+(?:--[^\s]+\s+)*)?(?:(?:\S*/)?python3?\s+-m\s+)?pytest\b"),
            ("test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?python3?\s+-m\s+unittest\b"),
            ("test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*node\s+--test\b"),
            ("test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:npm|pnpm|yarn|bun)\s+(?:run\s+)?(?:test|vitest|jest)\b"),
            ("test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*go\s+test\b"),
            ("test", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:uv\s+run\s+(?:--[^\s]+\s+)*)?(?:\S*/)?python3?\s+bench/(?:check_|test_|detect_eval|public_eval|dev_eval|real_eval)"),
            ("lint", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?cargo\s+clippy\b"),
            ("lint", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:uvx\s+|uv\s+run\s+)?(?:ruff\s+check|eslint|flake8)\b"),
            ("lint", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*node\s+--check\b"),
            ("typecheck", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:tsc\b[^\n]*--noEmit|mypy|pyright)\b"),
            ("build", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?cargo\s+(?:build|check)\b"),
            ("build", r"(?:^|[;&|]\s*)(?:[A-Z0-9_]+=\S+\s+)*(?:\S*/)?python3?\s+-m\s+compileall\b"),
        ]
        .into_iter()
        .map(|(kind, pat)| CheckRule {
            kind,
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

pub fn classify_checks_in_cmd(cmd: &str) -> Vec<(&'static str, bool, String)> {
    static PY_INLINE: OnceLock<Regex> = OnceLock::new();
    static SCOPED_PYTEST: OnceLock<Regex> = OnceLock::new();
    static SCOPED_UNITTEST: OnceLock<Regex> = OnceLock::new();
    static SCOPED_CARGO: OnceLock<Regex> = OnceLock::new();
    static SCOPED_JS: OnceLock<Regex> = OnceLock::new();
    static SCOPED_GO: OnceLock<Regex> = OnceLock::new();

    let py_inline = re_cached(&PY_INLINE, r"^(?:\S*/)?python3?\s+-c\b");
    let s_pytest = re_cached(&SCOPED_PYTEST, r"\bpytest\b[^\n]*(?:-k\s|\S+\.py(?:::\S+)?)");
    let s_unittest = re_cached(&SCOPED_UNITTEST, r"\bunittest\b(?!\s+discover\b)\s+(?:tests\.\S+|\S+\.py)");
    let s_cargo = re_cached(
        &SCOPED_CARGO,
        r"\bcargo\s+test\b[^\n]*\s+(?:[a-zA-Z0-9_]+::[a-zA-Z0-9_:]+|--test\s+\S+|[a-z0-9_]+_[a-z0-9_]+)",
    );
    let s_js = re_cached(&SCOPED_JS, r"\b(?:vitest|jest)\b[^\n]*(?:-t\s|\S+\.(?:test|spec)\.[tj]sx?)");
    let s_go = re_cached(&SCOPED_GO, r"\bgo\s+test\b[^\n]*-run\s+");

    let cleaned = strip_heredocs(cmd);
    let mut found = Vec::new();
    let mut seen: HashSet<(&'static str, String)> = HashSet::new();
    for raw_seg in cleaned.split(['\n', ';']).flat_map(|s| s.split("&&")).flat_map(|s| s.split("||")) {
        let seg = raw_seg.trim().trim_start_matches('(').trim();
        if seg.is_empty() || py_inline.is_match(seg).unwrap_or(false) {
            continue;
        }
        for rule in check_rules() {
            if rule.re.is_match(seg).unwrap_or(false) {
                let scoped = rule.kind == "test"
                    && (s_pytest.is_match(seg).unwrap_or(false)
                        || s_unittest.is_match(seg).unwrap_or(false)
                        || s_cargo.is_match(seg).unwrap_or(false)
                        || s_js.is_match(seg).unwrap_or(false)
                        || s_go.is_match(seg).unwrap_or(false));
                let seg_short = truncate_chars(seg, 180);
                if seen.insert((rule.kind, seg_short.clone())) {
                    found.push((rule.kind, scoped, seg_short));
                }
                break;
            }
        }
    }
    found
}

fn looks_like_test_pass_output(out: &str) -> Option<bool> {
    static TEST_FAIL: OnceLock<Regex> = OnceLock::new();
    static TEST_PASS: OnceLock<Regex> = OnceLock::new();
    let fail_re = re_cached(
        &TEST_FAIL,
        r"\btest result:\s*FAILED\b|===+\s*\d+\s+failed|\bFAILED\s*\((?:failures|errors)=|\bAssertionError\b",
    );
    let pass_re = re_cached(
        &TEST_PASS,
        r"(?s)\bRan\s+\d+\s+tests?\s+in\b.*?\bOK\b|\btest result:\s*ok\.\s*\d+\s+passed|\b\d+\s+passed\b[^\n]{0,40}\bin\s+\d|\bALL\s+PASS\b|\b3/3\b[^\n]{0,40}\b(?:pass|ok)",
    );
    if fail_re.is_match(out).unwrap_or(false) {
        Some(false)
    } else if pass_re.is_match(out).unwrap_or(false) {
        Some(true)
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
    WriteStdin,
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
            "write_stdin" => calls.push(CodexSubCall::WriteStdin),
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
        if ch == b'\\' && i + 1 < b.len() {
            let nxt = b[i + 1];
            match nxt {
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'\\' => out.push('\\'),
                b'"' => out.push('"'),
                b'\'' => out.push('\''),
                b'`' => out.push('`'),
                _ => {
                    out.push('\\');
                    out.push(nxt as char);
                }
            }
            i += 2;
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

fn extract_js_object_field(body: &str, field: &str) -> Option<String> {
    let mut search_from = 0;
    while let Some(rel) = body[search_from..].find(field) {
        let pos = search_from + rel;
        let prev_ok = pos == 0 || !body.as_bytes()[pos - 1].is_ascii_alphanumeric() && body.as_bytes()[pos - 1] != b'_';
        let after = pos + field.len();
        if prev_ok {
            let rest = body[after..].trim_start();
            if let Some(after_colon) = rest.strip_prefix(':') {
                let val_str = after_colon.trim_start();
                if let Some((v, _)) = parse_js_literal_at(val_str, 0) {
                    return Some(v);
                }
            }
        }
        search_from = after;
    }
    None
}

#[derive(Debug, Clone)]
struct CodexChunkOut {
    exit_code: Option<i64>,
    output: String,
}

fn extract_codex_output_chunks(out_text: &str) -> Vec<CodexChunkOut> {
    let mut chunks = Vec::new();
    for line in out_text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('{') && trimmed.ends_with('}')
            && let Ok(v) = serde_json::from_str::<Value>(trimmed)
            && (v.get("exit_code").is_some() || v.get("chunk_id").is_some() || v.get("output").is_some())
        {
            chunks.push(CodexChunkOut {
                exit_code: v.get("exit_code").and_then(Value::as_i64),
                output: v.get("output").and_then(Value::as_str).unwrap_or("").to_string(),
            });
        }
    }
    chunks
}

pub fn parse_session(path: &Path) -> Result<SessionTrace> {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix("opencode://") {
        let db = default_opencode_db().context("cannot locate ~/.local/share/opencode/opencode.db")?;
        return parse_opencode_session(&db, rest);
    }
    if let Some((db_str, sid)) = s.rsplit_once('#')
        && db_str.ends_with(".db")
    {
        return parse_opencode_session(Path::new(db_str), sid);
    }
    if s.contains("/.codex/") || path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("rollout-")) {
        parse_codex_session(path)
    } else {
        parse_claude_session(path)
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

fn parse_opencode_session(db: &Path, session_id: &str) -> Result<SessionTrace> {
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
                    let state = b.get("state").unwrap_or(&Value::Null);
                    let status = state.get("status").and_then(Value::as_str).unwrap_or("");
                    let inp = state.get("input").unwrap_or(&Value::Null);
                    let meta = state.get("metadata").unwrap_or(&Value::Null);
                    let ec = meta.get("exit").and_then(Value::as_i64);
                    let failed = status == "error" || ec.is_some_and(|c| c != 0);
                    if failed {
                        cur.failed_calls += 1;
                    }
                    let out_s = extract_text_content(state.get("content"));
                    match name {
                        "edit" => {
                            if let Some(fp) = inp.get("path").and_then(Value::as_str) {
                                let full = if fp.starts_with('/') || cwd.is_empty() {
                                    fp.to_string()
                                } else {
                                    format!("{}/{fp}", cwd.trim_end_matches('/'))
                                };
                                cur.edits.push(EditEvent {
                                    step,
                                    path: full,
                                    source: "Edit",
                                    removed: lines_of(inp.get("oldString").and_then(Value::as_str).unwrap_or("")),
                                    added: lines_of(inp.get("newString").and_then(Value::as_str).unwrap_or("")),
                                });
                            }
                        }
                        "write" => {
                            if let Some(fp) = inp.get("path").and_then(Value::as_str) {
                                let full = if fp.starts_with('/') || cwd.is_empty() {
                                    fp.to_string()
                                } else {
                                    format!("{}/{fp}", cwd.trim_end_matches('/'))
                                };
                                cur.edits.push(EditEvent {
                                    step,
                                    path: full,
                                    source: "Write",
                                    removed: vec![],
                                    added: lines_of(inp.get("content").and_then(Value::as_str).unwrap_or("")),
                                });
                            }
                        }
                        "shell" | "bash" => {
                            let cmd = inp.get("command").and_then(Value::as_str).unwrap_or("");
                            for wp in extract_bash_writes(cmd, "", &cwd) {
                                cur.edits.push(EditEvent {
                                    step,
                                    path: wp,
                                    source: "bash_write",
                                    removed: vec![],
                                    added: vec![],
                                });
                            }
                            for (ckind, scoped, seg_cmd) in classify_checks_in_cmd(cmd) {
                                let mut cfail = failed;
                                if !cfail && ckind == "test" && looks_like_test_pass_output(&out_s) == Some(false) {
                                    cfail = true;
                                }
                                cur.checks.push(CheckEvent {
                                    step,
                                    kind: ckind,
                                    cmd: seg_cmd,
                                    scoped,
                                    exit_code: ec,
                                    failed: cfail,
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
        path: PathBuf::from(format!("{}#{session_id}", db.display())),
        harness: "opencode",
        cwd,
        turns,
    })
}

fn parse_claude_session(path: &Path) -> Result<SessionTrace> {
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
                                if t_name == "Bash" {
                                    let cmd = t_inp.get("command").and_then(Value::as_str).unwrap_or("");
                                    let checks = classify_checks_in_cmd(cmd);
                                    for (ckind, scoped, seg_cmd) in checks {
                                        let mut cfail = failed;
                                        if !cfail && ckind == "test" && looks_like_test_pass_output(&out_s) == Some(false) {
                                            cfail = true;
                                        }
                                        owner.checks.push(CheckEvent {
                                            step: t_step,
                                            kind: ckind,
                                            cmd: seg_cmd,
                                            scoped,
                                            exit_code: ec,
                                            failed: cfail,
                                        });
                                    }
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

fn parse_codex_session(path: &Path) -> Result<SessionTrace> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut cwd = String::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut calls_by_id: HashMap<String, (usize, usize, Vec<CodexSubCall>)> = HashMap::new();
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
                    if role == "user" && cur.user_prompt.is_empty() {
                        cur.user_prompt = truncate_chars(&txt, 400);
                    } else if role == "assistant" {
                        cur.assistant_texts.push(txt.trim().to_string());
                    }
                }
            } else if pt == "custom_tool_call" || pt == "function_call" {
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
                step += 1;
                turns[cur_idx].tool_calls += 1;
                let cid = pobj.get("call_id").and_then(Value::as_str).unwrap_or("").to_string();
                let name = pobj.get("name").and_then(Value::as_str).unwrap_or("");
                let inp = pobj
                    .get("input")
                    .or_else(|| pobj.get("arguments"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let subcalls = if name == "exec" {
                    extract_codex_subcalls(inp)
                } else {
                    vec![]
                };
                for sc in &subcalls {
                    match sc {
                        CodexSubCall::ApplyPatch(body) => {
                            for (fp, rem, add) in parse_apply_patch(body, &cwd) {
                                let full = if fp.starts_with('/') || cwd.is_empty() {
                                    fp
                                } else {
                                    format!("{}/{fp}", cwd.trim_end_matches('/'))
                                };
                                turns[cur_idx].edits.push(EditEvent {
                                    step,
                                    path: full,
                                    source: "apply_patch",
                                    removed: rem,
                                    added: add,
                                });
                            }
                        }
                        CodexSubCall::ExecCommand { cmd, workdir } => {
                            for wp in extract_bash_writes(cmd, workdir, &cwd) {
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
                if !cid.is_empty() {
                    calls_by_id.insert(cid, (cur_idx, step, subcalls));
                }
            } else if pt == "custom_tool_call_output" || pt == "function_call_output" {
                let cid = pobj.get("call_id").and_then(Value::as_str).unwrap_or("");
                let out_s = extract_text_content(pobj.get("output"));
                if let Some((t_idx, t_step, subcalls)) = calls_by_id.get(cid).cloned()
                    && let Some(owner) = turns.get_mut(t_idx)
                {
                    let script_failed = out_s.trim_start().starts_with("Script failed");
                    let chunks = extract_codex_output_chunks(&out_s);
                    let any_nz = script_failed || chunks.iter().any(|c| c.exit_code.is_some_and(|e| e != 0));
                    if any_nz {
                        owner.failed_calls += 1;
                    }
                    // Align exec_command & write_stdin slots 1-to-1 with JSON output chunks!
                    let chunk_producing: Vec<&CodexSubCall> = subcalls
                        .iter()
                        .filter(|sc| matches!(sc, CodexSubCall::ExecCommand { .. } | CodexSubCall::WriteStdin))
                        .collect();
                    let aligned = chunk_producing.len() == chunks.len();

                    for (slot_idx, sc) in chunk_producing.iter().enumerate() {
                        let chunk = if aligned {
                            chunks.get(slot_idx)
                        } else if chunk_producing.len() == 1 {
                            chunks.first()
                        } else {
                            None
                        };
                        match sc {
                            CodexSubCall::ExecCommand { cmd, .. } => {
                                let checks = classify_checks_in_cmd(cmd);
                                if !checks.is_empty() {
                                    let ec = chunk.and_then(|c| c.exit_code).or(if script_failed { Some(1) } else { None });
                                    let mut failed = script_failed || ec.is_some_and(|e| e != 0);
                                    if !failed
                                        && let Some(ch) = chunk
                                        && looks_like_test_pass_output(&ch.output) == Some(false)
                                    {
                                        failed = true;
                                    }
                                    for (ckind, scoped, seg_cmd) in checks {
                                        owner.checks.push(CheckEvent {
                                            step: t_step,
                                            kind: ckind,
                                            cmd: seg_cmd,
                                            scoped,
                                            exit_code: ec,
                                            failed,
                                        });
                                    }
                                } else if let Some(ch) = chunk
                                    && ch.exit_code == Some(0)
                                    && looks_like_test_pass_output(&ch.output) == Some(true)
                                {
                                    owner.checks.push(CheckEvent {
                                        step: t_step,
                                        kind: "test",
                                        cmd: truncate_chars(&strip_heredocs(cmd), 180),
                                        scoped: false,
                                        exit_code: Some(0),
                                        failed: false,
                                    });
                                }
                            }
                            CodexSubCall::WriteStdin => {
                                // Recognize async test completion streamed back through write_stdin
                                if let Some(ch) = chunk
                                    && let Some(passed) = looks_like_test_pass_output(&ch.output)
                                {
                                    let failed = !passed || ch.exit_code.is_some_and(|e| e != 0);
                                    owner.checks.push(CheckEvent {
                                        step: t_step,
                                        kind: "test",
                                        cmd: "(async test output via write_stdin)".to_string(),
                                        scoped: false,
                                        exit_code: ch.exit_code,
                                        failed,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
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
    let mut candidates: Vec<(SystemTime, &'static str, PathBuf)> = Vec::new();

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
                candidates.push((mt, "claude", p));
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
            candidates.push((mt, "codex", p));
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
                    candidates.push((mt, "opencode", PathBuf::from(format!("opencode://{id}"))));
                }
            }
        }
    }

    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates
        .into_iter()
        .take(25)
        .map(|(mt, harness, path)| {
            let size_kb = path.metadata().map_or(0, |m| m.len() / 1024);
            let modified_unix = mt.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let label = if let Some(id) = path.to_string_lossy().strip_prefix("opencode://") {
                id.to_string()
            } else {
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("session").to_string()
            };
            SessionInfo {
                path,
                harness,
                label: truncate_chars(&label, 36),
                size_kb,
                modified_unix,
            }
        })
        .collect()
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
        assert!(matches!(sub[0], CodexSubCall::WriteStdin));
        assert!(matches!(sub[1], CodexSubCall::ExecCommand { ref cmd, .. } if cmd.contains("node --check")));
    }

    #[test]
    fn strip_heredocs_prevents_false_check_classification() {
        let cmd = "python3 - <<'EOF'\n# cargo clippy --release\nopen('a.txt','w').write('pytest')\nEOF\n";
        assert!(classify_checks_in_cmd(cmd).is_empty());
        let real = "cargo clippy --release && cargo test --release";
        let kinds: Vec<_> = classify_checks_in_cmd(real).into_iter().map(|(k, _, _)| k).collect();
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
}
