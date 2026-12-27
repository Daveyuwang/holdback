//! Multi-harness session trace discovery and parsing (Claude Code and Codex).
//! Reads native local JSONL transcripts without requiring proxy mode.
use crate::oversight::checks::{CheckHit, MaybeCheck, Sep, classify_checks_in_cmd_with_custom, covers_file, covers_path, read_command, split_shell, strip_heredocs, tests_ran};
use crate::oversight::writes::{self, SHELL_PATCH, Stash, Writes};
pub use crate::oversight::writes::MAYBE_WRITTEN;
use crate::oversight::config::OversightConfig;
use crate::oversight::git::{RepoContext, Stamp, is_logic_rel, stamp};
use crate::oversight::outcome::{self, End, Output, looks_like_test_pass_output, never_started, runner_failure_summary};
use anyhow::{Context, Result};
use fancy_regex::Regex;
use memchr::memmem;
use parking_lot::Mutex;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone)]
pub struct EditEvent {
    pub step: usize,
    pub path: String,
    pub source: &'static str,
    pub removed: Vec<String>,
    pub added: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CheckEvent {
    pub step: usize,
    pub runner: &'static str,
    pub kind: &'static str, // "test" | "lint" | "typecheck" | "build"
    pub cmd: String,
    /// The command in a few words, and the same without what selects part of the suite.
    pub label: String,
    pub suite: String,
    /// The folder the command moved to, as written. Empty when it stayed in the session's folder.
    pub dir: String,
    /// Selectors as recorded, then package directories after local_checks resolves them.
    pub workspaces: Vec<String>,
    pub filtered: bool,
    pub exit_code: Option<i64>,
    pub failed: bool,
    /// See `outcome::Ended::quiet`.
    pub quiet: Option<&'static str>,
    /// A reference build reproduced its recorded failures. Keep the run in the audit timeline.
    pub comparison: bool,
    /// How many tests the runner said it ran.
    pub tests: Option<usize>,
    /// The file that its output went to, for as long as the file holds it.
    pub into: Option<String>,
}

impl CheckEvent {
    /// A package selection is a subset of the project even when it runs every test in that package.
    pub fn scoped(&self) -> bool {
        self.filtered || self.kind == "test" && !self.workspaces.is_empty()
    }

    pub fn folders(&self) -> &[String] {
        if self.workspaces.is_empty() { std::slice::from_ref(&self.dir) } else { &self.workspaces }
    }

    pub fn covers(&self, rel: &str) -> bool {
        if self.workspaces.is_empty() {
            covers_path(self.runner, &self.dir, rel)
        } else {
            covers_file(self.runner, rel) && self.workspaces.iter().any(|dir| Path::new(rel).starts_with(dir))
        }
    }

    /// A rerun must include every package that could have failed. A test filter also needs matching targets.
    pub fn follows(&self, failed: &Self) -> bool {
        if self.step <= failed.step {
            return false;
        }
        if self.filtered {
            return self.folders() == failed.folders();
        }
        failed.folders().iter().all(|dir| self.folders().iter().any(|root| Path::new(dir).starts_with(root)))
    }

    /// An exit status of zero can also mean that the runner found no tests.
    pub fn empty_suite(&self) -> bool {
        self.kind == "test" && self.tests == Some(0)
    }
}

/// A command that sounds like a check, with how it ended when that is known.
#[derive(Debug, Clone)]
pub struct MaybeRun {
    pub step: usize,
    pub label: String,
    pub dir: String,
    pub failed: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct Turn {
    pub turn_idx: usize,
    pub user_prompt: String,
    pub tool_calls: usize,
    pub failed_calls: usize,
    pub compactions: usize,
    pub edits: Vec<EditEvent>,
    pub checks: Vec<CheckEvent>,
    pub assistant_texts: Vec<String>,
    /// The last step before this turn, and when the turn began.
    pub after_step: usize,
    pub at: Option<u64>,
    /// Checks that ran and whose result is not in the record.
    pub unknown: Vec<CheckEvent>,
    pub maybe: Vec<MaybeRun>,
    /// A module tried by hand, without a test runner. Never evidence that a suite passed.
    pub tried: Vec<(usize, String)>,
    /// `git commit` calls that did not fail: step and message.
    pub commits: Vec<(usize, String)>,
    /// Files that git put back: step and path. `.` stands for every file.
    pub reverts: Vec<(usize, String)>,
    pub stashes: Vec<(usize, Stash)>,
    /// What the user added while the agent was working.
    pub notes: Vec<(usize, String)>,
    /// Values of the numbers the board follows: step, which number, value.
    pub numbers: Vec<(usize, usize, f64)>,
    /// What the user typed. None when the harness wrote the message.
    pub said: Option<String>,
    /// Each time the agent was done: the last step before, and which text it closed with. A hook, and so a message from
    /// the workbench, makes it go on in the same turn.
    pub closed: Vec<(usize, usize)>,
}

/// The tool behind a script of `package.json` that runs nothing else: `npm run lint` and `npx eslint .` are one check.
fn behind(repo: &RepoContext, dir: &str, check: &CheckEvent) -> Option<&'static str> {
    let mut words = check.suite.split_whitespace();
    words.next().filter(|w| matches!(*w, "npm" | "pnpm" | "yarn" | "bun"))?;
    let package = std::fs::read_to_string(repo.root.join(dir).join("package.json")).ok()?;
    let package: serde_json::Value = serde_json::from_str(&package).ok()?;
    let line = package["scripts"][words.next_back()?].as_str()?;
    match &classify_checks_in_cmd_with_custom(line, &[])[..] {
        [only] if only.kind == check.kind && !only.scoped() && split_shell(line).len() == 1 => Some(only.runner),
        _ => None,
    }
}

impl Turn {
    /// Resolve folders and simple package scripts once the repository is known. The flag says whether the
    /// result is known. Only the actual tool named in package.json can turn silence into a pass.
    pub fn local_checks(&self, repo: &RepoContext, trace: &SessionTrace) -> impl Iterator<Item = (CheckEvent, bool)> {
        let runs = self.checks.iter().map(|c| (c, true)).chain(self.unknown.iter().map(|c| (c, false)));
        runs.filter_map(move |(c, known)| {
            if trace.comparing(c.step, &c.dir, c.runner) {
                return None;
            }
            let mut dir = repo.dir_of(&c.dir)?;
            let mut workspaces: Vec<_> = c.workspaces.iter().map(|w| repo.workspace(&dir, w)).collect::<Option<_>>()?;
            workspaces.sort_unstable();
            workspaces.dedup();
            if workspaces.len() == 1 {
                dir.clone_from(&workspaces[0]);
            }
            let runner = if c.runner == "script" && workspaces.len() <= 1 { behind(repo, &dir, c).unwrap_or(c.runner) } else { c.runner };
            Some((CheckEvent { dir, runner, workspaces, ..c.clone() }, known || c.quiet == Some(runner)))
        })
    }

    /// What the agent told the user each time that it was done, with the last step before.
    pub fn told(&self) -> impl DoubleEndedIterator<Item = (usize, &str)> {
        let last = self.assistant_texts.len().checked_sub(1);
        let closed = self.closed.iter().copied().filter(move |(_, i)| Some(*i) != last);
        closed.chain(last.map(|i| (usize::MAX, i))).filter_map(|(step, i)| Some((step, self.assistant_texts.get(i)?.as_str())))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanStep {
    pub text: String,
    /// `pending`, `in_progress` or `completed`.
    pub state: &'static str,
}

/// What the picture draws beyond the turns.
#[derive(Debug, Clone, Default)]
pub struct Marks {
    /// A Codex subagent takes instructions from its parent, not from the workbench.
    pub spawned: bool,
    /// When each step began, in seconds since 1970, in step order.
    pub times: Vec<(usize, u64)>,
    /// When each whole suite that passed was started, in the same order.
    pub suites: Vec<u64>,
    /// Steps between putting edits aside and bringing them back.
    pub comparisons: Vec<(usize, usize, Vec<String>)>,
    /// The commands that may have changed files they do not name: the step, and when they began and ended, in
    /// milliseconds since 1970.
    pub spans: Vec<(usize, u64, u64)>,
    pub started: Option<u64>,
    pub ended: Option<u64>,
    /// The plan the agent keeps, after each change to it.
    pub plans: Vec<(usize, Vec<PlanStep>)>,
    /// The step after which a record could not be read, once per record.
    pub gaps: Vec<usize>,
    /// The record stops in the middle of the agent's work: it is running, or it was cut off.
    pub unfinished: bool,
    /// A tool call has no result yet.
    pub waiting: bool,
    /// The agent waits for an answer that only the user can give.
    pub asking: bool,
    /// The one call without a result, in a few words: a command, a file or a question. This is what a client asks the
    /// user about.
    pub wants: Option<String>,
    /// The user broke the last turn off.
    pub halted: bool,
    /// Each time that a hook woke the agent, which is how a message from the workbench reaches one that had stopped:
    /// the step before, when, and what the hook said.
    pub wakes: Vec<(usize, Option<u64>, String)>,
    /// Values that hook mode kept from the agent: where each first appears, what it came from, and what stands in
    /// for it.
    pub kept: Vec<(usize, String, String)>,
    /// The command the agent has started and not finished.
    pub busy: Option<String>,
    /// The subagents, in the order they began. What they changed and checked is among the turns.
    pub agents: Vec<Subagent>,
}

/// A subagent as the picture draws it.
#[derive(Debug, Clone, Default)]
pub struct Subagent {
    /// What it was started for, in the words of the agent that started it.
    pub what: String,
    /// The last step before it began, and the last before it ended.
    pub from: usize,
    pub to: usize,
    pub began: u64,
    pub ended: u64,
    /// Nothing says that it has ended.
    pub unfinished: bool,
    /// It waits for a command.
    pub waiting: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SessionTrace {
    pub path: PathBuf,
    pub harness: &'static str,
    pub cwd: String,
    pub turns: Vec<Turn>,
    /// What holdback could not read. A review of a session with any issue cannot be trusted as complete.
    pub evidence: Evidence,
    pub marks: Marks,
}

impl SessionTrace {
    /// The session when a bug in holdback stopped at it: nothing that it holds can be told.
    pub fn stopped(path: &Path, cwd: String, ended: Option<u64>) -> Self {
        let mut trace = Self { path: path.to_path_buf(), harness: harness_of(path), cwd, ..Self::default() };
        trace.marks.ended = ended;
        trace.evidence.flag(STOPPED, STOPPED_AT.into());
        trace
    }

    /// The whole suites that passed, with when each was started.
    pub fn suites(&self) -> impl Iterator<Item = (u64, &CheckEvent)> {
        let began = |step| self.marks.times.partition_point(|(s, _)| *s <= step).checked_sub(1).map(|i| self.marks.times[i].1);
        self.turns.iter().flat_map(|t| &t.checks).filter(|c| !c.failed && !c.empty_suite() && !c.scoped() && !self.comparing(c.step, &c.dir, c.runner)).filter_map(move |c| Some((began(c.step)?, c)))
    }

    /// A check on the original tree says nothing about the restored edits.
    pub fn comparing(&self, step: usize, dir: &str, runner: &str) -> bool {
        self.marks.comparisons.iter().any(|(start, end, paths)| {
            *start < step && step < *end && paths.iter().any(|p| {
                let path = Path::new(p);
                p == "." || (path.starts_with(dir) && (path.extension().is_none() || is_logic_rel(p) && covers_file(runner, p)))
            })
        })
    }

    /// Match stashes after interleaving the agents. Only changes left in a stash count as reverted.
    fn match_stashes(&mut self) {
        let mut actions: Vec<_> = self.turns.iter_mut().enumerate().flat_map(|(i, t)| t.stashes.drain(..).map(move |(s, a)| (s, i, a))).collect();
        actions.sort_by_key(|a| a.0);
        let mut saved = Vec::new();
        let mut stack = Vec::new();
        for (step, turn, action) in actions {
            match action {
                Stash::Save(mut paths) => {
                    if paths.is_empty() {
                        paths.push(".".to_string());
                    }
                    stack.push(saved.len());
                    saved.push((step, turn, paths));
                }
                Stash::Pop | Stash::Apply => {
                    // Apply keeps the entry on the stack, but the edits are already back.
                    let index = if matches!(action, Stash::Pop) { stack.pop() } else { stack.last().copied() };
                    if let Some(i) = index {
                        let (start, _, paths) = &mut saved[i];
                        if !paths.is_empty() {
                            self.marks.comparisons.push((*start, step, std::mem::take(paths)));
                        }
                    }
                }
                Stash::Drop => {
                    stack.pop();
                }
                Stash::Clear => stack.clear(),
            }
        }
        for (step, turn, paths) in saved {
            self.turns[turn].reverts.extend(paths.into_iter().map(|p| (step, p)));
        }
    }

    /// Notes what other sessions ask about this one again and again.
    fn noted(mut self) -> Self {
        self.match_stashes();
        self.marks.suites = self.suites().map(|(at, _)| at).collect();
        self.marks.suites.sort_unstable();
        self
    }

    /// The error of a session at which a bug stopped.
    pub fn check(&self) -> Result<()> {
        if self.evidence.issues.iter().any(|i| i.code == STOPPED) { Err(UnreadableSession::error(STOPPED, STOPPED_AT.into())) } else { Ok(()) }
    }
}

const STOPPED: &str = "stopped";
const STOPPED_AT: &str = "a bug in holdback stopped at this session, and the output of `holdback` says where";

/// The records of a session holdback could not read, or could not read unambiguously.
#[derive(Debug, Clone, Default)]
pub struct Evidence {
    pub issues: Vec<EvidenceIssue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceIssue {
    /// A stable name, such as `orphan_part`.
    pub code: &'static str,
    /// Counts and positions only, never the text of a record.
    pub detail: String,
}

/// What to do when a session cannot be judged.
pub const INCOMPLETE_RECOVERY: &str = "Do not rely on this review: run the project's checks on the current code and read `git diff` before accepting the change.";

impl Evidence {
    pub fn is_complete(&self) -> bool {
        self.issues.is_empty()
    }

    /// `complete` or `incomplete`. A session holdback cannot read at all is an error, `UnreadableSession`.
    pub fn status(&self) -> &'static str {
        if self.is_complete() { "complete" } else { "incomplete" }
    }

    pub fn recovery(&self) -> Option<&'static str> {
        (!self.is_complete()).then_some(INCOMPLETE_RECOVERY)
    }

    fn flag(&mut self, code: &'static str, detail: String) {
        self.issues.push(EvidenceIssue { code, detail });
    }

    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "status": self.status(),
            "issues": self.issues.iter().map(|i| serde_json::json!({"code": i.code, "detail": i.detail})).collect::<Vec<_>>(),
            "recovery": self.recovery(),
        })
    }
}

/// A session holdback cannot read at all: a missing transcript or database, an unknown session, or a
/// database sqlite3 cannot open. The audit then fails instead of showing a report.
#[derive(Debug)]
pub struct UnreadableSession {
    pub code: &'static str,
    /// Paths, ids and counts only, never the text of a record.
    pub detail: String,
}

impl UnreadableSession {
    fn error(code: &'static str, detail: String) -> anyhow::Error {
        anyhow::Error::new(Self { code, detail })
    }

    pub fn recovery(&self) -> &'static str {
        match self.code {
            "missing_database" => "Pass --session DB#SESSION_ID with an existing OpenCode database, or pick a session that `holdback watch` lists.",
            "session_not_found" => "Pick a session that `holdback watch` lists, or check the session id after `#`.",
            "missing_transcript" => "Pass --session with an existing transcript, or pick a session that `holdback watch` lists.",
            STOPPED => "Run the project's checks and read `git diff` yourself.",
            _ => "Check that sqlite3 is installed and the database opens, then run `holdback audit` again. Until then, run the project's checks and read `git diff` yourself.",
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "status": "unreadable",
            "issues": [{"code": self.code, "detail": self.detail}],
            "recovery": self.recovery(),
        })
    }
}

impl std::fmt::Display for UnreadableSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}; this session cannot be judged. {}", self.detail, self.recovery())
    }
}

impl std::error::Error for UnreadableSession {}

/// The fields of a record that are read, and those of theirs. The rest is skipped, which is most of a record: the
/// clients keep copies of whole files in it.
struct Fields(&'static [(&'static str, Option<&'static Fields>)]);

static RECORD: Fields = Fields(&[
    ("type", None),
    ("timestamp", None),
    ("cwd", None),
    ("isSidechain", None),
    ("isMeta", None),
    ("operation", None),
    ("content", None),
    ("attachment", None),
    ("message", Some(&Fields(&[("content", Some(&BLOCK)), ("stop_reason", None)]))),
    ("toolUseResult", Some(&Fields(&[("backgroundTaskId", None), ("status", None), ("runId", None)]))),
    ("payload", Some(&PAYLOAD)),
]);
/// What Claude Code says or a tool answers. An answer holds blocks as well.
static BLOCK: Fields = Fields(&[("type", None), ("text", None), ("id", None), ("name", None), ("input", None), ("tool_use_id", None), ("is_error", None), ("content", Some(&BLOCK))]);
/// Codex puts everything in here.
static PAYLOAD: Fields = Fields(&[
    ("type", None),
    ("cwd", None),
    ("thread_source", None),
    ("source", Some(&Fields(&[("subagent", Some(&Fields(&[])))]))),
    ("role", None),
    ("name", None),
    ("call_id", None),
    ("input", None),
    ("arguments", None),
    ("action", None),
    ("last_agent_message", None),
    ("content", Some(&BLOCK)),
    ("output", Some(&BLOCK)),
]);

impl Fields {
    fn read(&'static self, text: &[u8]) -> serde_json::Result<Value> {
        let mut from = serde_json::Deserializer::from_slice(text);
        let record = self.deserialize(&mut from)?;
        from.end().map(|()| record)
    }
}

impl<'de> DeserializeSeed<'de> for &'static Fields {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Value, D::Error> {
        from.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for &'static Fields {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a record")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut from: A) -> Result<Value, A::Error> {
        let mut list = Vec::new();
        while let Some(v) = from.next_element_seed(self)? {
            list.push(v);
        }
        Ok(list.into())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut from: A) -> Result<Value, A::Error> {
        let mut read = serde_json::Map::new();
        while let Some(field) = from.next_key_seed(Field(self))? {
            let (name, v) = match field {
                Some((name, Some(fields))) => (name, from.next_value_seed(*fields)?),
                Some((name, None)) => (name, from.next_value()?),
                None => {
                    from.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            read.insert(name.to_string(), v);
        }
        Ok(read.into())
    }
}

/// The name of a field, looked up among those that are read.
struct Field(&'static Fields);

impl<'de> DeserializeSeed<'de> for Field {
    type Value = Option<&'static (&'static str, Option<&'static Fields>)>;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
        from.deserialize_str(self)
    }
}

impl Visitor<'_> for Field {
    type Value = Option<&'static (&'static str, Option<&'static Fields>)>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the name of a field")
    }

    fn visit_str<E>(self, name: &str) -> Result<Self::Value, E> {
        Ok(self.0.0.iter().find(|(known, _)| *known == name))
    }
}

/// A transcript is read in pieces of about this many bytes.
const BATCH: u64 = 1 << 18;

/// The calls of a subagent that change or check something, or start another one.
const WORK: [&str; 7] = ["Edit", "Write", "MultiEdit", "Bash", "Agent", "Task", "Workflow"];

/// Finds the lines that matter in a subagent's record: its calls, and the results of `WORK`. An agent reads far more
/// than it does, so these are a small part of the record, and only they are read as JSON.
#[derive(Debug, Clone, Default)]
struct Sieve {
    /// Hook mode covers the session, so any result may show what it kept.
    all: bool,
    /// The agent works in a folder of its own, so nothing that it does matters here.
    none: bool,
    /// The calls whose results matter.
    calls: HashSet<String>,
    /// The first line has been seen.
    begun: bool,
}

impl Sieve {
    fn wants(&self, line: &[u8]) -> bool {
        static TOOL: LazyLock<memmem::Finder> = LazyLock::new(|| memmem::Finder::new(b"\"tool_use"));
        static NOTE: LazyLock<memmem::Finder> = LazyLock::new(|| memmem::Finder::new(b"<task-notification>"));
        if self.none {
            return false;
        }
        if !(line.starts_with(b"{") && line.ends_with(b"}")) {
            // A broken line has to be counted.
            return true;
        }
        let mut tool = false;
        for at in TOOL.find_iter(line) {
            tool = true;
            // `"tool_use"` is a call, `"tool_use_id":"…"` the result of one.
            let rest = &line[at + 9..];
            let id = rest.strip_prefix(b"_id\"").and_then(|r| r.trim_ascii_start().strip_prefix(b":")).and_then(|r| r.trim_ascii_start().strip_prefix(b"\""));
            let wanted = match id {
                Some(id) => self.all || id.split(|b| *b == b'"').next().and_then(|id| std::str::from_utf8(id).ok()).is_some_and(|id| self.calls.contains(id)),
                None => rest.starts_with(b"\""),
            };
            if wanted {
                return true;
            }
        }
        !tool && NOTE.find(line).is_some()
    }

    /// Notes the calls in a record.
    fn note(&mut self, record: &Value) {
        for b in record.get("message").and_then(|m| m.get("content")).and_then(Value::as_array).into_iter().flatten() {
            if let (Some(id), Some(name)) = (b.get("id").and_then(Value::as_str), b.get("name").and_then(Value::as_str))
                && WORK.contains(&name)
            {
                self.calls.insert(id.to_string());
            }
        }
    }
}

/// When a line was written, in milliseconds since 1970.
fn written(line: &[u8]) -> Option<u64> {
    static TIME: Fields = Fields(&[("timestamp", None)]);
    TIME.read(line).ok()?.get("timestamp").and_then(Value::as_str).and_then(epoch_ms)
}

/// The records of a transcript from where its reader stands, a batch at a time.
struct Batches {
    reader: BufReader<File>,
    line: Vec<u8>,
    over: bool,
    /// For a subagent's record, with the line before.
    sieve: Option<Sieve>,
    before: Vec<u8>,
}

/// Some records, `null` for one that is not JSON, and how far they go.
#[derive(Default)]
struct Batch {
    records: Vec<Value>,
    bytes: u64,
    tail: Vec<u8>,
    malformed: usize,
    failed: bool,
    /// When the first and the last line of a subagent's record were written, and whether the last one ends its turn.
    first: Option<u64>,
    last: Option<u64>,
    done: bool,
}

impl Batches {
    fn new(file: File, sieve: Option<Sieve>) -> Self {
        Self { reader: BufReader::with_capacity(1 << 18, file), line: Vec::new(), over: false, sieve, before: Vec::new() }
    }
}

impl Iterator for Batches {
    type Item = Batch;

    fn next(&mut self) -> Option<Batch> {
        let mut b = Batch::default();
        while !self.over && b.bytes < BATCH {
            self.line.clear();
            let Ok(n) = self.reader.read_until(b'\n', &mut self.line) else {
                (b.failed, self.over) = (true, true);
                break;
            };
            self.over = n == 0;
            let whole = self.line.ends_with(b"\n");
            match self.line.trim_ascii() {
                [] => {}
                text if self.sieve.as_ref().is_some_and(|s| !s.wants(text)) => {
                    // Nobody reads this line, so only its end can tell that it is whole.
                    if !whole {
                        self.over = true;
                        break;
                    }
                }
                text => match RECORD.read(text) {
                    Ok(v) => {
                        if let Some(s) = &mut self.sieve {
                            s.note(&v);
                        }
                        b.records.push(v);
                    }
                    Err(_) if whole => {
                        b.malformed += 1;
                        b.records.push(Value::Null);
                    }
                    // The agent is still writing its last line.
                    Err(_) => {
                        self.over = true;
                        break;
                    }
                },
            }
            if n > 0 {
                b.tail.clear();
                b.tail.extend_from_slice(&self.line[n.saturating_sub(4096)..]);
            }
            b.bytes += n as u64;
            if let Some(s) = self.sieve.as_mut().filter(|_| n > 1) {
                if !std::mem::replace(&mut s.begun, true) {
                    b.first = written(&self.line);
                }
                std::mem::swap(&mut self.line, &mut self.before);
            }
        }
        if self.over && !self.before.is_empty() {
            b.last = written(&self.before);
            b.done = memmem::find(&self.before, b"\"end_turn\"").is_some();
            self.before.clear();
        }
        (b.bytes > 0 || b.failed || b.last.is_some()).then_some(b)
    }
}

/// A JSONL transcript as far as it was read. An agent writes on at the end of its record, so the next look reads only
/// what came since.
#[derive(Debug, Clone)]
struct Record {
    path: PathBuf,
    /// The file that was read, up to which byte, and the last bytes before that.
    file: u64,
    at: u64,
    tail: Vec<u8>,
    malformed: usize,
    read_failed: bool,
    so_far: SoFar,
}

#[derive(Debug, Clone)]
enum SoFar {
    Claude(Box<Claude>),
    Codex(Box<Codex>),
}

impl Record {
    fn new(path: PathBuf, so_far: SoFar) -> Self {
        Self { path, file: 0, at: 0, tail: Vec::new(), malformed: 0, read_failed: false, so_far }
    }

    /// The file, from where it was read to. None when it is not the one that was read before.
    fn open(&mut self) -> std::io::Result<Option<File>> {
        let mut file = File::open(&self.path)?;
        let id = file.metadata().map_or(0, |m| std::os::unix::fs::MetadataExt::ino(&m));
        if self.at > 0 {
            let mut tail = vec![0; self.tail.len()];
            let same = id == self.file && file.seek(SeekFrom::Start(self.at - tail.len() as u64)).is_ok() && file.read_exact(&mut tail).is_ok();
            if !same || tail != self.tail {
                return Ok(None);
            }
        }
        (self.file, self.read_failed) = (id, false);
        Ok(Some(file))
    }

    fn take(&mut self, b: Batch, cfg: &OversightConfig) {
        for v in &b.records {
            match &mut self.so_far {
                SoFar::Claude(s) => s.read(v, cfg),
                SoFar::Codex(s) => s.read(v, cfg),
            }
        }
        if b.bytes > 0 {
            self.at += b.bytes;
            self.tail = b.tail;
        }
        self.malformed += b.malformed;
        self.read_failed |= b.failed;
    }
}

/// A session as far as it was read: its own record, and those of its subagents.
#[derive(Debug, Clone)]
pub struct Reading {
    own: Record,
    helpers: Vec<Helper>,
}

impl Reading {
    /// Reads the transcript at `path`. OpenCode keeps no transcript.
    pub fn of(path: &Path, cfg: &OversightConfig) -> Result<Option<Self>> {
        let so_far = match harness_of(path) {
            "claude" => SoFar::Claude(Box::new(Claude { stopped: true, ..Claude::default() })),
            "codex" => SoFar::Codex(Box::default()),
            _ => return Ok(None),
        };
        #[cfg(test)]
        crate::odd::trap("the reader", &std::fs::read_to_string(path).unwrap_or_default());
        let mut new = Self { own: Record::new(path.to_path_buf(), so_far), helpers: Vec::new() };
        new.go_on(cfg)?;
        Ok(Some(new))
    }

    /// Reads what was written since. False when this is not the file that was read before.
    pub fn go_on(&mut self, cfg: &OversightConfig) -> Result<bool> {
        let own = &mut self.own;
        let file = own.open().map_err(|e| {
            let what = if e.kind() == std::io::ErrorKind::NotFound { "does not exist" } else { "cannot be opened" };
            UnreadableSession::error("missing_transcript", format!("transcript {} {what}", own.path.display()))
        })?;
        let Some(file) = file else { return Ok(false) };
        let ahead = file.metadata().map_or(0, |m| m.len().saturating_sub(own.at));
        let rows = Batches::new(file, None);
        if ahead < 16 * BATCH {
            rows.for_each(|b| own.take(b, cfg));
        } else {
            // One thread reads a long record while this one makes sense of it, which halves the wait.
            std::thread::scope(|s| {
                let (give, get) = std::sync::mpsc::sync_channel(1);
                s.spawn(move || rows.map(|b| give.send(b)).all(|sent| sent.is_ok()));
                get.iter().for_each(|b| own.take(b, cfg));
            });
        }
        if let SoFar::Claude(s) = &own.so_far {
            Helper::go_on_all(&mut self.helpers, &own.path, s.guarded, cfg);
        }
        Ok(true)
    }

    /// What the session's records say so far.
    pub fn trace(&self, cfg: &OversightConfig) -> SessionTrace {
        self.clone().done(cfg)
    }

    pub fn done(self, cfg: &OversightConfig) -> SessionTrace {
        let Self { own, helpers } = self;
        let malformed = own.malformed + helpers.iter().map(|h| h.record.malformed).sum::<usize>();
        let read_failed = own.read_failed || helpers.iter().any(|h| h.record.read_failed);
        let (harness, cwd, turns, marks) = match own.so_far {
            SoFar::Claude(mut s) => {
                s.end();
                let cwd = std::mem::take(&mut s.cwd);
                let (turns, marks) = weave(*s, helpers);
                ("claude", cwd, turns, marks)
            }
            SoFar::Codex(mut s) => {
                s.end(cfg);
                ("codex", s.cwd, s.turns, s.marks)
            }
        };
        let mut evidence = Evidence::default();
        if malformed > 0 {
            evidence.flag("malformed_record", format!("{malformed} transcript line(s) are not valid JSON"));
        }
        if read_failed {
            evidence.flag("read_error", "reading the transcript stopped with an I/O error".into());
        }
        check_turns_read(&turns, &mut evidence);
        SessionTrace { path: own.path, harness, cwd, turns, evidence, marks }.noted()
    }
}

/// A subagent of a Claude Code session. It keeps a record of its own beside the session's.
#[derive(Debug, Clone)]
struct Helper {
    record: Record,
    sieve: Sieve,
    /// What it was started for, by which call, or by which workflow.
    what: String,
    call: String,
    run: String,
}

/// The records of the subagents of the session at `path`, each with the workflow that it belongs to.
fn helpers_of(path: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    if harness_of(path) != "claude" {
        return found;
    }
    let dir = path.with_extension("").join("subagents");
    let inside = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let name = |p: &Path| p.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string());
    let mut look = |dir: &Path, run: String| found.extend(inside(dir).into_iter().filter(|p| name(p).starts_with("agent-") && name(p).ends_with(".jsonl")).map(|p| (p, run.clone())));
    look(&dir, String::new());
    for run in inside(&dir.join("workflows")) {
        look(&run, name(&run));
    }
    found.sort();
    found
}

impl Helper {
    fn new(path: PathBuf, run: String, all: bool) -> Self {
        let mut new = Self { record: Record::new(path, SoFar::Codex(Box::default())), sieve: Sieve { all, ..Sieve::default() }, what: String::new(), call: String::new(), run };
        new.record.so_far = SoFar::Claude(Box::new(Claude { helper: true, guarded: all, ..Claude::default() }));
        new.meet();
        new
    }

    /// Reads what Claude Code notes about the agent beside its record.
    fn meet(&mut self) {
        let about = std::fs::read(self.record.path.with_extension("meta.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or_default();
        let said = |key: &str| about.get(key).and_then(Value::as_str).unwrap_or("").trim();
        self.what = one_line([said("description"), said("agentType")].into_iter().find(|s| !s.is_empty()).unwrap_or(""), 80);
        self.call = said("toolUseId").to_string();
        self.sieve.none = !said("worktreePath").is_empty();
    }

    /// Finds the agents of the session at `path`, and reads what they wrote since. `all` tells that hook mode is on.
    fn go_on_all(helpers: &mut Vec<Self>, path: &Path, all: bool, cfg: &OversightConfig) {
        let mut known: HashMap<PathBuf, Self> = helpers.drain(..).filter(|h| h.sieve.all == all).map(|h| (h.record.path.clone(), h)).collect();
        helpers.extend(helpers_of(path).into_iter().map(|(path, run)| known.remove(&path).unwrap_or_else(|| Self::new(path, run, all))));
        let ahead = |h: &Self| h.record.path.metadata().map_or(0, |m| m.len().abs_diff(h.record.at));
        let new: Vec<(u64, Mutex<&mut Self>)> = helpers.iter_mut().map(|h| (ahead(h), Mutex::new(h))).filter(|(n, _)| *n > 0).collect();
        let next = AtomicUsize::new(0);
        let read = || while let Some((_, h)) = new.get(next.fetch_add(1, Ordering::Relaxed)) {
            h.lock().go_on(cfg);
        };
        if new.iter().map(|(n, _)| n).sum::<u64>() < 16 * BATCH {
            read();
        } else {
            // Not rayon's threads: one that waits here would take up another session, and may need this one's lock.
            std::thread::scope(|s| (0..3).for_each(|_| drop(s.spawn(read))));
        }
    }

    fn go_on(&mut self, cfg: &OversightConfig) {
        if self.what.is_empty() {
            self.meet();
        }
        let file = match self.record.open() {
            Ok(Some(file)) => file,
            Ok(None) => {
                *self = Self::new(std::mem::take(&mut self.record.path), std::mem::take(&mut self.run), self.sieve.all);
                return self.go_on(cfg);
            }
            Err(_) => {
                self.record.read_failed = true;
                return;
            }
        };
        let mut rows = Batches::new(file, Some(std::mem::take(&mut self.sieve)));
        for b in rows.by_ref() {
            let (first, last, done) = (b.first, b.last, b.done);
            self.tick(first);
            self.record.take(b, cfg);
            self.tick(last);
            if let (true, SoFar::Claude(s)) = (done, &mut self.record.so_far) {
                s.answered = s.clock;
            }
        }
        self.sieve = rows.sieve.take().unwrap_or_default();
    }

    fn tick(&mut self, at: Option<u64>) {
        if let (Some(at), SoFar::Claude(s)) = (at, &mut self.record.so_far) {
            s.tick(at);
        }
    }
}

/// Every number of a step in a record.
fn each_step(turns: &mut [Turn], marks: &mut Marks, mut to: impl FnMut(&mut usize)) {
    for t in turns {
        to(&mut t.after_step);
        t.edits.iter_mut().for_each(|e| to(&mut e.step));
        t.checks.iter_mut().chain(&mut t.unknown).for_each(|c| to(&mut c.step));
        t.maybe.iter_mut().for_each(|m| to(&mut m.step));
        t.commits.iter_mut().chain(&mut t.reverts).chain(&mut t.notes).chain(&mut t.tried).for_each(|(s, _)| to(s));
        t.stashes.iter_mut().for_each(|(s, _)| to(s));
        t.numbers.iter_mut().for_each(|(s, ..)| to(s));
        t.closed.iter_mut().for_each(|(s, _)| to(s));
    }
    marks.plans.iter_mut().for_each(|(s, _)| to(s));
    marks.gaps.iter_mut().for_each(&mut to);
    marks.wakes.iter_mut().for_each(|(s, ..)| to(s));
    marks.kept.iter_mut().for_each(|(s, ..)| to(s));
    marks.spans.iter_mut().for_each(|(s, ..)| to(s));
}

/// Puts the steps of a session and of its subagents in the order of time. What an agent did counts to the turn that it
/// fell in, as if the session had done it itself.
fn weave(own: Claude, helpers: Vec<Helper>) -> (Vec<Turn>, Marks) {
    let Claude { mut turns, mut marks, moments, mut ends, runs, .. } = own;
    let mut agents: Vec<(Claude, Subagent, [String; 2])> = Vec::new();
    for h in helpers {
        let SoFar::Claude(mut s) = h.record.so_far else { continue };
        s.end();
        // Where it ended, which is a place between two steps too.
        s.next(false);
        ends.extend(s.ends.drain());
        let name = h.record.path.file_stem().map_or(String::new(), |n| n.to_string_lossy().trim_start_matches("agent-").to_string());
        let call = runs.get(&h.run).cloned().unwrap_or(h.call);
        agents.push((*s, Subagent { what: h.what, ..Subagent::default() }, [call, name]));
    }

    let all: Vec<&[(u64, bool)]> = [moments.as_slice()].into_iter().chain(agents.iter().map(|a| a.0.moments.as_slice())).collect();
    let mut order: Vec<(u64, usize, usize)> = Vec::new();
    for (who, moments) in all.iter().enumerate() {
        // The lines of a record are in order, also where its clock went back.
        let mut last = 0;
        order.extend(moments.iter().enumerate().map(|(i, (at, _))| {
            last = last.max(*at);
            (last, who, i)
        }));
    }
    order.sort();
    let mut place: Vec<Vec<usize>> = all.iter().map(|m| vec![0; m.len()]).collect();
    let mut step = 0;
    for (at, who, i) in order {
        if all[who][i].1 {
            step += 1;
            marks.times.extend((at > 0).then_some((step, at / 1000)));
        }
        place[who][i] = step;
    }

    each_step(&mut turns, &mut marks, |s| *s = place[0][*s - 1]);
    if agents.is_empty() || turns.is_empty() {
        return (turns, marks);
    }
    let starts: Vec<usize> = turns.iter().map(|t| t.after_step).collect();
    let turn_at = |step: usize| starts.partition_point(|s| *s < step).saturating_sub(1);
    for ((mut s, mut agent, names), place) in agents.into_iter().zip(&place[1..]) {
        each_step(&mut s.turns, &mut s.marks, |s| *s = place[*s - 1]);
        for t in s.turns {
            let into = &mut turns[turn_at(t.after_step + 1)];
            into.tool_calls += t.tool_calls;
            into.failed_calls += t.failed_calls;
            t.edits.into_iter().for_each(|e| turns[turn_at(e.step)].edits.push(e));
            t.checks.into_iter().for_each(|c| turns[turn_at(c.step)].checks.push(c));
            t.unknown.into_iter().for_each(|c| turns[turn_at(c.step)].unknown.push(c));
            t.maybe.into_iter().for_each(|m| turns[turn_at(m.step)].maybe.push(m));
            t.tried.into_iter().for_each(|m| turns[turn_at(m.0)].tried.push(m));
            t.commits.into_iter().for_each(|c| turns[turn_at(c.0)].commits.push(c));
            t.reverts.into_iter().for_each(|r| turns[turn_at(r.0)].reverts.push(r));
            t.stashes.into_iter().for_each(|r| turns[turn_at(r.0)].stashes.push(r));
            t.numbers.into_iter().for_each(|n| turns[turn_at(n.0)].numbers.push(n));
        }
        marks.gaps.append(&mut s.marks.gaps);
        marks.kept.append(&mut s.marks.kept);
        marks.spans.append(&mut s.marks.spans);
        marks.ended = marks.ended.max(s.marks.ended);
        (agent.from, agent.to) = (place[0], place[place.len() - 1]);
        (agent.began, agent.ended) = (s.marks.started.unwrap_or(0), s.marks.ended.unwrap_or(0));
        // Its own record or that of who started it says when it ended. It may have been told to go on since.
        agent.unfinished = !names.iter().filter_map(|n| ends.get(n)).chain([&s.answered]).any(|at| at + 5_000 >= s.clock);
        agent.waiting = s.marks.waiting;
        if agent.unfinished && marks.busy.is_none() {
            marks.busy = s.marks.busy;
        }
        marks.agents.push(agent);
    }
    for t in &mut turns {
        t.edits.sort_by_key(|e| e.step);
        t.checks.sort_by_key(|c| c.step);
        t.unknown.sort_by_key(|c| c.step);
        t.maybe.sort_by_key(|m| m.step);
        t.commits.sort_by_key(|c| c.0);
        t.reverts.sort_by_key(|r| r.0);
        t.numbers.sort_by_key(|n| n.0);
    }
    marks.gaps.sort();
    marks.spans.sort();
    marks.agents.sort_by_key(|a| (a.began, a.from));
    let mut seen = HashSet::new();
    marks.kept.sort_by_key(|k| k.0);
    marks.kept.retain(|k| seen.insert(k.2.clone()));
    (turns, marks)
}

/// Issues every harness shares: a session from which no turn was read cannot show that nothing happened.
fn check_turns_read(turns: &[Turn], evidence: &mut Evidence) {
    if turns.is_empty() {
        evidence.flag("empty_session", "no user prompt or agent message was read from this session".into());
    }
}

fn re_cached(slot: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pat).expect("valid regex"))
}

/// Record the checks a command ran, each at its own step within the command (see `Command::offsets`), and leave out those
/// that the shell never started. `dir` is the folder the command started in. Returns how many runners it named.
fn push_checks(turn: &mut Turn, step: usize, command: &Command, exit: Option<i64>, output: Output, dir: &str, cfg: &OversightConfig) {
    let (cmd, hits) = (command.text.as_str(), &command.checks);
    let plain;
    let (output, seen) = match output {
        Output::Unknown => (output, ""),
        Output::Part(text) => {
            plain = outcome::plain(text);
            (Output::Part(&plain), &*plain)
        }
        Output::Whole(text) => {
            plain = outcome::plain(text);
            (Output::Whole(&plain), &*plain)
        }
    };
    // A later `git diff` may exit successfully even when apply_patch did not run. Keep other
    // writes, including patches when several ran and the error cannot be attributed to one.
    let mut patches = command.writes.files.iter().filter(|w| w.source == SHELL_PATCH);
    if let Some(first) = patches.next()
        && patches.all(|w| w.seg == first.seg)
        && patch_rejected(seen)
    {
        let at = step + command.at(first.seg);
        turn.edits.retain(|e| e.step != at || e.source != SHELL_PATCH);
    }
    let never = never_started(exit, seen);
    if exit == Some(0) && !never {
        turn.tried.extend(command.writes.tried.iter().map(|(seg, path)| (step + command.at(*seg), resolve_path(dir, path))));
    }
    // A command that was stopped has no result of its own.
    let stopped = exit.is_some_and(outcome::stopped);
    // One that failed may have done so because of its number, as a load test below its goal does.
    if !stopped && !never {
        turn.numbers.extend(cfg.tracks.iter().enumerate().filter_map(|(i, t)| Some((step, i, t.read(cmd, seen)?))));
    }
    if hits.is_empty() && !never {
        let mut maybe = command.maybe.clone();
        let own = |m: &MaybeCheck| exit.filter(|_| m.exit_reliable && !stopped).map(|e| e != 0);
        // The output says that tests ran, so there is nothing to ask about.
        if !maybe.is_empty()
            && !outcome::shows_more(cmd)
            && let Some(failed) = outcome::tests_said(seen)
            && let Some(m) = maybe.iter().rposition(|m| m.named).or(maybe.len().checked_sub(1)).map(|i| maybe.swap_remove(i))
        {
            in_order(&mut turn.checks, CheckEvent {
                step,
                runner: "custom",
                kind: "test",
                cmd: truncate_chars(&one_line(&strip_heredocs(cmd), 180), 180),
                suite: m.label.clone(),
                dir: resolve_path(dir, &m.dir),
                workspaces: Vec::new(),
                filtered: false,
                exit_code: exit.filter(|_| m.exit_reliable && !stopped),
                failed: failed || own(&m) == Some(true),
                quiet: None,
                comparison: failed && exit == Some(0) && outcome::matched_baseline(cmd, &m.label, seen),
                tests: tests_ran(seen),
                into: None,
                label: m.label,
            });
            return;
        }
        for m in maybe.into_iter().filter(|m| m.named) {
            turn.maybe.push(MaybeRun { step, dir: resolve_path(dir, &m.dir), failed: own(&m).or_else(|| outcome::script_said(seen)), label: m.label });
        }
    }
    for (hit, ended) in hits.iter().zip(outcome::ended(cmd, hits, exit, output)) {
        let run = CheckEvent {
            step: step + command.at(hit.seg),
            runner: hit.runner,
            kind: hit.kind,
            cmd: hit.cmd.clone(),
            label: hit.label.clone(),
            suite: hit.suite.clone(),
            dir: resolve_path(dir, &hit.dir),
            workspaces: hit.workspaces.clone(),
            filtered: hit.filtered,
            exit_code: exit.filter(|_| hit.exit_reliable && !stopped),
            failed: ended.end == End::Failed,
            quiet: ended.quiet,
            comparison: false,
            tests: ended.tests,
            into: ended.into,
        };
        match ended.end {
            End::NeverRan => {}
            End::Unknown => in_order(&mut turn.unknown, run),
            End::Passed | End::Failed => in_order(&mut turn.checks, run),
        }
    }
}

/// Adds a run behind those before it. A process in the background can report later than a run that began after it.
fn in_order(runs: &mut Vec<CheckEvent>, run: CheckEvent) {
    let at = runs.partition_point(|c| c.step <= run.step);
    runs.insert(at, run);
}

/// Takes back what a command was read to have done when it turns out that it never ran. Words that tell how a check
/// ended prove that it did.
fn take_back(turn: &mut Turn, step: usize, cmd: &Command) {
    let own = step..=step + cmd.last();
    turn.unknown.retain(|c| !own.contains(&c.step));
    turn.maybe.retain(|m| m.failed.is_some() || !own.contains(&m.step));
    if !turn.checks.iter().any(|c| own.contains(&c.step)) {
        turn.edits.retain(|e| !own.contains(&e.step));
        turn.commits.retain(|(at, _)| !own.contains(at));
        turn.reverts.retain(|(at, _)| !own.contains(at));
        turn.stashes.retain(|(at, _)| !own.contains(at));
    }
}

/// Attribute the lines read from a log to the original check until the file is overwritten.
fn look_back<'a>(turns: &mut [Turn], mut look: impl FnMut(&CheckEvent, &str) -> (Option<&'a str>, bool)) {
    let mut settle = |run: &mut CheckEvent| {
        let Some(file) = run.into.as_deref() else { return false };
        let (content, stays) = look(run, file);
        run.into.take_if(|_| !stays);
        let Some(content) = content else { return false };
        let (failed, tests) = outcome::read_file(run.runner, run.kind, content);
        run.tests = run.tests.max(tests);
        run.failed = failed.unwrap_or(run.failed);
        failed.is_some()
    };
    for turn in turns {
        for run in &mut turn.checks {
            settle(run);
        }
        let known: Vec<CheckEvent> = turn.unknown.extract_if(.., |run| settle(run)).collect();
        for run in known {
            let at = turn.checks.partition_point(|c| c.step <= run.step);
            turn.checks.insert(at, run);
        }
    }
}

/// A client's own tool has shown a file.
fn read_output(turns: &mut [Turn], path: &str, content: &str) {
    look_back(turns, |_, file| (path.ends_with(file).then_some(content), true));
}

/// What a finished command shows, or does to, the files that hold the output of earlier checks.
fn look_at_files(turns: &mut [Turn], cmd: &str, output: &str, cfg: &OversightConfig) {
    let mut own = None;
    let plain = std::cell::OnceCell::new();
    look_back(turns, |run, file| {
        if !cmd.contains(file.rsplit('/').next().unwrap_or(file)) {
            return (None, true);
        }
        let hits = own.get_or_insert_with(|| classify_checks_in_cmd_with_custom(cmd, &cfg.custom_runners));
        (outcome::seen_later(run.runner, file, cmd, hits, plain.get_or_init(|| outcome::plain(output))), !outcome::writes(cmd, file))
    });
}

/// What a finished shell command did to the repository's history: commits it made and files it put back.
fn push_git(turn: &mut Turn, step: usize, command: &Command, exit: Option<i64>, output: &str, cwd: &str) {
    let cmd = &command.text;
    if !cmd.contains("git") {
        return;
    }
    let failed = exit.is_some_and(|e| e != 0);
    if failed && command.writes.stashes.is_empty() {
        return;
    }
    let segments = split_shell(&strip_heredocs(cmd));
    for (seg, action) in &command.writes.stashes {
        // In `git stash pop && pytest` the test itself can account for a nonzero exit.
        if failed && !(matches!(command.checks.as_slice(), [c] if c.seg > *seg && c.kind == "test"
            && segments.get(*seg..c.seg).is_some_and(|chain| chain.iter().all(|s| s.sep_after == Some(Sep::And))))
            && runner_failure_summary(output)) {
            continue;
        }
        let mut action = action.clone();
        if let Stash::Save(paths) = &mut action {
            for p in paths.iter_mut().filter(|p| *p != ".") {
                *p = resolve_path(cwd, p);
            }
        }
        turn.stashes.push((step + command.at(*seg), action));
    }
    if failed {
        return;
    }
    for (seg, path) in &command.writes.reverts {
        let path = if path == "." { path.clone() } else { resolve_path(cwd, path) };
        turn.reverts.push((step + command.at(*seg), path));
    }
    for seg in segments {
        let words: Vec<(&str, &str)> = seg.masked.split_whitespace().zip(seg.text.split_whitespace()).collect();
        // A quoted message holds spaces, so the words of `text` and `masked` can fall out of step after it.
        let Some(at) = words.iter().position(|(m, _)| *m == "git").filter(|at| *at <= 1) else { continue };
        let mut rest = &words[at + 1..];
        while let Some((flag, _)) = rest.first().filter(|(m, _)| m.starts_with('-')) {
            rest = rest.get(if matches!(*flag, "-C" | "-c") { 2 } else { 1 }..).unwrap_or(&[]);
        }
        let Some((verb, _)) = rest.first() else { continue };
        let args = &rest[1..];
        if *verb == "commit" && !args.iter().any(|(m, _)| *m == "--dry-run") {
            turn.commits.push((step, commit_message(&seg.text)));
        }
    }
}

/// The first line of the message given with `-m`.
fn commit_message(cmd: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = re_cached(&RE, r#"\s-(?:a?m|-message)[= ]?\s*(?:"([^"\n]*)|'([^'\n]*)|(\S+))"#);
    let text = re.captures(cmd).ok().flatten().and_then(|c| (1..=3).find_map(|i| c.get(i))).map_or("", |m| m.as_str());
    if text.starts_with("$(") { String::new() } else { truncate_chars(text.trim(), 80) }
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

/// A shell command as it was read.
#[derive(Debug, Clone, Default)]
struct Command {
    text: String,
    /// Codex exposed the test invocation but saved its selectors or runner in a helper.
    hidden_unittest: bool,
    checks: Vec<CheckHit>,
    maybe: Vec<MaybeCheck>,
    writes: Writes,
    /// How many steps after the first each simple command runs, so that a check covers only what was written before it.
    /// A write after a check, a check after a check, and a check after a write that followed a check each take the
    /// next step: `pytest; sed -i ... src/app.py; pytest` checks at +0, writes at +1 and checks again at +2, and its last
    /// run can settle its first. Writes before the first check share its step, which counts as before it.
    offsets: Vec<usize>,
}

impl Command {
    fn read(text: &str, cfg: &OversightConfig) -> Self {
        let (checks, maybe) = read_command(text, &cfg.custom_runners);
        let mut writes = writes::read(text);
        // What a check prints into a file is no work on the code.
        writes.files.retain(|w| !checks.iter().any(|c| c.seg == w.seg));
        // Keep a restore between the edits and checks on either side of it, even in one shell call.
        if let Some(last) = writes.reverts.last().map(|(seg, _)| *seg).max(writes.stashes.last().map(|(seg, _)| *seg)) {
            let last = checks.iter().map(|c| c.seg).chain(writes.files.iter().map(|w| w.seg)).fold(last, usize::max);
            return Self { text: text.to_string(), checks, maybe, writes, offsets: (0..=last).collect(), hidden_unittest: false };
        }
        let wrote = |seg: usize| writes.others == Some(seg) || writes.files.iter().any(|w| w.seg == seg);
        let last = checks.iter().map(|c| c.seg).chain(writes.files.iter().map(|w| w.seg)).chain(writes.others).chain(writes.tried.iter().map(|m| m.0)).max();
        let (mut offset, mut any, mut checked, mut seen) = (0usize, false, false, false);
        let offsets = (0..last.map_or(0, |l| l + 1)).map(|seg| {
            let check = checks.iter().any(|c| c.seg == seg) || writes.tried.iter().any(|m| m.0 == seg);
            if check || wrote(seg) {
                offset += usize::from(any && (checked || (check && seen)));
                any = true;
                checked = check;
                seen |= check;
            }
            offset
        });
        let offsets = offsets.collect();
        Self { text: text.to_string(), checks, maybe, writes, offsets, hidden_unittest: false }
    }

    fn at(&self, seg: usize) -> usize {
        self.offsets.get(seg).copied().unwrap_or(0)
    }

    /// How many steps past its first the command reaches.
    fn last(&self) -> usize {
        self.offsets.last().copied().unwrap_or(0)
    }

    /// The files that it changes when it starts in `dir` as the step `step`.
    fn edits(&self, step: usize, dir: &str) -> impl Iterator<Item = EditEvent> {
        self.writes.files.iter().map(move |w| EditEvent {
            step: step + self.at(w.seg),
            path: resolve_path(dir, &w.path),
            source: w.source,
            removed: vec![],
            added: vec![],
        })
    }
}

#[derive(Debug, Clone)]
enum CodexSubCall {
    ApplyPatch(String),
    ExecCommand { cmd: String, workdir: String },
    TestHelper { workdir: String },
    WriteStdin { session_id: Option<i64>, helper: bool },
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
                let workdir = extract_js_object_field(arg_body, "workdir").unwrap_or_default();
                let value = js_field_value(arg_body, "cmd").unwrap_or("");
                let literal = parse_js_literal_at(value, 0);
                if literal.as_ref().is_some_and(|(s, end)| s.contains("-m unittest") && value[*end..].trim_start().starts_with('+')) {
                    // The prefix alone would be mistaken for a whole suite.
                    calls.push(CodexSubCall::TestHelper { workdir });
                } else {
                    let cmd = literal.map(|(s, _)| s).or_else(|| unittest_suffix(arg_body)).unwrap_or_default();
                    calls.push(CodexSubCall::ExecCommand { cmd, workdir });
                }
            }
            "write_stdin" => calls.push(CodexSubCall::WriteStdin {
                session_id: extract_js_number_field(arg_body, "session_id"),
                helper: false,
            }),
            _ => calls.push(CodexSubCall::Other),
        }
        i = close + 1;
    }

    if calls.is_empty() && js.contains("*** Begin Patch") {
        calls.push(CodexSubCall::ApplyPatch(js.to_string()));
    }
    // A saved helper can start a test or poll a process after a patch. Only bind a
    // literal selector or process number, never evaluate the saved JavaScript.
    if js[i..].contains("eval(load(") && !calls.iter().any(|c| matches!(c, CodexSubCall::ExecCommand { .. } | CodexSubCall::TestHelper { .. })) {
        static HELPER: OnceLock<Regex> = OnceLock::new();
        let helper = re_cached(&HELPER, r#"eval\(load\(['"][\w.-]+['"]\)\)\(\s*(?:(\d+)\s*[,)]|(?:['"][\w.-]+['"]\s*,\s*)?['"]tests\.|load\(['"]tests['"]\))"#);
        for args in helper.captures_iter(&js[i..]).flatten() {
            if let Some(id) = args.get(1) {
                calls.push(CodexSubCall::WriteStdin { session_id: id.as_str().parse().ok(), helper: true });
            } else {
                calls.push(CodexSubCall::TestHelper { workdir: String::new() });
            }
        }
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

/// A literal module run after a saved shell prefix can settle failures by name.
/// Keep display filters for the normal pipeline parser. Never infer a full
/// suite or a write from a partial expression.
fn unittest_suffix(body: &str) -> Option<String> {
    let mut value = js_field_value(body, "cmd")?;
    while value.starts_with("load(") {
        let end = find_matching_paren(value, 4)?;
        value = value[end + 1..].trim_start().strip_prefix('+')?.trim_start();
    }
    let (literal, end) = parse_js_literal_at(value, 0)?;
    if !value[end..].trim_start().starts_with([',', '}']) {
        return None;
    }
    let cmd = literal.rsplit(';').next()?.trim();
    static MODULE: OnceLock<Regex> = OnceLock::new();
    let module = re_cached(&MODULE, r"^(?:[\w./-]+/)?python[0-9.]* -m unittest(?: -[vq])*(?: tests\.\w[\w.]*)+(?: 2>&1)?(?:\s*\|\s*(?:head|tail|cut)\b[ \w.-]*)*$");
    module.is_match(cmd).unwrap_or(false).then(|| cmd.to_string())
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
    // The end stays as it is: a process that is still running may go on in the same line.
    let s = out.trim_start();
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
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix("opencode://") {
        let db = default_opencode_db().ok_or_else(|| {
            UnreadableSession::error("missing_database", "OpenCode database ~/.local/share/opencode/opencode.db does not exist".into())
        })?;
        return parse_opencode_session(&db, rest, config);
    }
    if let Some((db_str, sid)) = s.rsplit_once('#')
        && db_str.ends_with(".db")
    {
        return parse_opencode_session(Path::new(db_str), sid, config);
    }
    Ok(Reading::of(path, config)?.context("not a transcript")?.done(config))
}

/// The client that wrote the session at `path`: `opencode` for `opencode://ID` and `DB.db#ID`, `codex` for a Codex
/// rollout, otherwise `claude`.
pub fn harness_of(path: &Path) -> &'static str {
    let s = path.to_string_lossy();
    if s.starts_with("opencode://") || s.rsplit_once('#').is_some_and(|(db, _)| db.ends_with(".db")) {
        "opencode"
    } else if s.contains("/.codex/") || path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("rollout-")) {
        "codex"
    } else {
        "claude"
    }
}

pub fn default_opencode_db() -> Option<PathBuf> {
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
        // sqlite3 names the problem on its first line; later lines can quote the statement.
        let err = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("sqlite3 failed: {}", truncate_chars(err.lines().next().unwrap_or("").trim(), 160));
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

/// One OpenCode message and the content parts stored for it in `session_part`, in ordinal order.
struct OpencodeMessage {
    mtype: String,
    /// None when the stored data is not JSON.
    data: Option<Value>,
    parts: Vec<OpencodePart>,
}

/// A `session_part` row. Its data is a whole content block, type included; `call_id` mirrors a tool block's id.
struct OpencodePart {
    call_id: Option<String>,
    data: Option<Value>,
}

/// What the OpenCode reader could not place or parse, counted while reading.
#[derive(Default)]
struct OpencodeIssues {
    malformed_messages: usize,
    malformed_parts: usize,
    unknown_shape: usize,
    orphan_parts: usize,
    conflicting_calls: usize,
    unexpected_parts: usize,
}

impl OpencodeIssues {
    fn into_evidence(self, evidence: &mut Evidence) {
        if self.malformed_messages + self.malformed_parts > 0 {
            evidence.flag(
                "malformed_record",
                format!("{} message record(s) and {} part record(s) are not valid JSON", self.malformed_messages, self.malformed_parts),
            );
        }
        if self.unknown_shape > 0 {
            evidence.flag("unknown_shape", format!("{} content block(s) have a shape holdback cannot read", self.unknown_shape));
        }
        if self.orphan_parts > 0 {
            evidence.flag("orphan_part", format!("{} part record(s) belong to no message of this session", self.orphan_parts));
        }
        if self.conflicting_calls > 0 {
            evidence.flag("conflicting_call", format!("{} tool call record(s) disagree with another copy of the same call", self.conflicting_calls));
        }
        if self.unexpected_parts > 0 {
            evidence.flag("unexpected_part", format!("{} part record(s) belong to a message that is not the agent's", self.unexpected_parts));
        }
    }
}

/// Run a query on an OpenCode database; a failure means the session cannot be read.
fn opencode_query(db: &Path, sql: &str) -> Result<Vec<Value>> {
    sqlite_json(db, sql).map_err(|e| UnreadableSession::error("unreadable_database", format!("cannot read OpenCode database {}: {e}", db.display())))
}

/// Read an OpenCode session from its SQLite database. OpenCode 2.x keeps each assistant content block as a row
/// of `session_part`; older databases keep them inline in the message's `data.content`, and a database from
/// before the split has no `session_part` table. Both are read in one query, in message `seq` and part
/// `ordinal` order.
fn parse_opencode_session(db: &Path, session_id: &str, cfg: &OversightConfig) -> Result<SessionTrace> {
    if !valid_session_id(session_id) {
        anyhow::bail!("invalid OpenCode session id {session_id:?}");
    }
    if !db.is_file() {
        return Err(UnreadableSession::error("missing_database", format!("OpenCode database {} does not exist", db.display())));
    }
    let meta = opencode_query(
        db,
        &format!(
            "SELECT (SELECT directory FROM session_v2 WHERE id = '{session_id}' LIMIT 1) AS directory, \
             EXISTS (SELECT 1 FROM session_v2 WHERE id = '{session_id}') AS found, \
             EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'session_part') AS has_parts;"
        ),
    )?;
    let meta = meta.first().cloned().unwrap_or(Value::Null);
    if meta.get("found").and_then(Value::as_i64) != Some(1) {
        return Err(UnreadableSession::error("session_not_found", format!("OpenCode session {session_id} is not in {}", db.display())));
    }
    let cwd = meta.get("directory").and_then(Value::as_str).unwrap_or("").to_string();
    let sql = if meta.get("has_parts").and_then(Value::as_i64) == Some(1) {
        // A part whose message is not in this session has no seq; it sorts first and is counted as an orphan.
        format!(
            "SELECT 'm' AS k, m.seq AS seq, m.id AS mid, m.type AS type, NULL AS ord, NULL AS call_id, m.data AS data \
               FROM session_message m WHERE m.session_id = '{session_id}' \
             UNION ALL \
             SELECT 'p', m.seq, p.message_id, NULL, p.ordinal, p.call_id, p.data \
               FROM session_part p LEFT JOIN session_message m ON m.id = p.message_id AND m.session_id = p.session_id \
               WHERE p.session_id = '{session_id}' \
             ORDER BY seq, mid, k, ord;"
        )
    } else {
        format!(
            "SELECT 'm' AS k, seq, NULL AS mid, type, NULL AS ord, NULL AS call_id, data \
               FROM session_message WHERE session_id = '{session_id}' ORDER BY seq;"
        )
    };
    let rows = opencode_query(db, &sql)?;

    let mut issues = OpencodeIssues::default();
    let mut messages: Vec<(Option<String>, OpencodeMessage)> = Vec::new();
    for row in rows {
        let text = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_string);
        let data = row.get("data").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok());
        if row.get("k").and_then(Value::as_str) == Some("m") {
            if data.is_none() {
                issues.malformed_messages += 1;
            }
            messages.push((text("mid"), OpencodeMessage { mtype: text("type").unwrap_or_default(), data, parts: Vec::new() }));
            continue;
        }
        let mid = text("mid");
        match messages.last_mut() {
            Some((Some(owner), msg)) if row.get("seq").is_some_and(|s| !s.is_null()) && mid.as_ref() == Some(owner) => {
                msg.parts.push(OpencodePart { call_id: text("call_id"), data });
            }
            _ => issues.orphan_parts += 1,
        }
    }

    let mut turns: Vec<Turn> = Vec::new();
    let mut step = 0usize;
    let mut marks = Marks::default();
    let (mut assistant_messages, mut unreadable_messages) = (0usize, 0usize);
    for (_, mut msg) in messages {
        let mtype = std::mem::take(&mut msg.mtype);
        let time = |key: &str| msg.data.as_ref().and_then(|d| d.get("time")).and_then(|t| t.get(key)).and_then(Value::as_u64).map(|ms| ms / 1000);
        let clock = time("created");
        if msg.data.is_none() {
            marks.gaps.push(step);
        }
        if let Some(t) = time("completed").or(clock) {
            marks.started.get_or_insert(clock.unwrap_or(t));
            marks.ended = marks.ended.max(Some(t));
        }
        if mtype == "user" || mtype == "assistant" {
            // Old databases keep no times, and then nothing says that the agent is still at work.
            marks.unfinished = clock.is_some() && (mtype == "user" || time("completed").is_none());
        }
        let field = |key: &str| msg.data.as_ref().and_then(|d| d.get(key)).and_then(Value::as_str).unwrap_or("").trim().to_string();
        match mtype.as_str() {
            "user" => {
                issues.unexpected_parts += msg.parts.len();
                let txt = field("text");
                if !txt.is_empty() {
                    turns.push(new_turn(turns.len() + 1, truncate_chars(&txt, 400), step, clock));
                }
            }
            "synthetic" => {
                issues.unexpected_parts += msg.parts.len();
                if field("description").to_lowercase().contains("compact")
                    && let Some(cur) = turns.last_mut()
                {
                    cur.compactions += 1;
                }
            }
            "assistant" => {
                assistant_messages += 1;
                if turns.is_empty() {
                    turns.push(new_turn(1, String::new(), step, clock));
                }
                let mut readable = false;
                for b in opencode_content(msg, &mut issues) {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let txt = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                            if !txt.is_empty() {
                                readable = true;
                                turns.last_mut().expect("a turn exists").assistant_texts.push(txt.to_string());
                            }
                        }
                        Some("tool") => {
                            readable = true;
                            opencode_tool(&mut turns, &mut marks.spans, &mut step, &cwd, &b, cfg);
                            let at = |key: &str| b.get("time").and_then(|t| t.get(key)).and_then(Value::as_u64).map(|ms| ms / 1000);
                            marks.times.extend(at("created").or(clock).map(|t| (step, t)));
                            // The message itself has no end while it is being written.
                            marks.ended = marks.ended.max(at("completed"));
                            let input = b.get("state").and_then(|s| s.get("input")).unwrap_or(&Value::Null);
                            if let Some(plan) = plan_after(b.get("name").and_then(Value::as_str).unwrap_or(""), input, marks.plans.last().map(|(_, p)| p)) {
                                marks.plans.push((step, plan));
                            }
                        }
                        _ => {}
                    }
                }
                unreadable_messages += usize::from(!readable);
            }
            _ => issues.unexpected_parts += msg.parts.len(),
        }
    }

    let mut evidence = Evidence::default();
    issues.into_evidence(&mut evidence);
    let tool_calls: usize = turns.iter().map(|t| t.tool_calls).sum();
    if tool_calls == 0 && unreadable_messages > 0 {
        evidence.flag(
            "no_readable_content",
            format!("{unreadable_messages} of {assistant_messages} assistant message(s) had no readable text or tool content, and no tool call was read"),
        );
    }
    check_turns_read(&turns, &mut evidence);
    let path = PathBuf::from(format!("{}#{session_id}", db.display()));
    Ok(SessionTrace { path, harness: "opencode", cwd, turns, evidence, marks }.noted())
}

fn new_turn(idx: usize, prompt: String, after_step: usize, at: Option<u64>) -> Turn {
    Turn { turn_idx: idx, said: typed_message(&prompt), user_prompt: prompt, after_step, at, ..Default::default() }
}

/// The words a person typed in a message, or None for one that the harness wrote.
fn typed_message(text: &str) -> Option<String> {
    static COMMAND: OnceLock<Regex> = OnceLock::new();
    static ARGS: OnceLock<Regex> = OnceLock::new();
    static PASTE: OnceLock<Regex> = OnceLock::new();
    let text = text.trim();
    let part = |re: &Regex| re.captures(text).ok().flatten().and_then(|c| c.get(1)).map_or(String::new(), |m| m.as_str().trim().to_string());
    if text.starts_with("<command-") {
        let name = part(re_cached(&COMMAND, r"<command-name>\s*([^<]*)"));
        let args = part(re_cached(&ARGS, r"<command-args>\s*([^<]*)"));
        return (!name.is_empty()).then(|| one_line(format!("{name} {args}").trim(), 200));
    }
    let paste = re_cached(&PASTE, r"</?pasted_content[^>]*>");
    let bare = if text.contains("pasted_content") { paste.replace_all(text, " ").trim().to_string() } else { text.to_string() };
    let made = bare.is_empty() || bare.starts_with('<') || bare.starts_with("[Request interrupted") || bare.starts_with("# AGENTS.md instructions") || bare.starts_with("Caveat: ");
    (!made).then(|| one_line(&bare, 200))
}

/// Seconds since 1970 of an ISO 8601 time such as `2026-12-23T08:01:02.345Z`.
fn epoch(iso: &str) -> Option<u64> {
    let digits = |a: usize, b: usize| iso.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let (h, min, s) = (digits(11, 13)?, digits(14, 16)?, digits(17, 19)?);
    // Days from 1970-01-01, counting years from March so that leap days come last.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    let offset = match iso.get(19..).and_then(|rest| rest.find(['+', '-']).map(|i| &rest[i..])) {
        Some(z) => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            sign * (z.get(1..3)?.parse::<i64>().ok()? * 3600 + z.get(z.len() - 2..)?.parse::<i64>().ok()? * 60)
        }
        None => 0,
    };
    u64::try_from(days * 86_400 + h * 3600 + min * 60 + s - offset).ok()
}

/// The same in milliseconds.
fn epoch_ms(iso: &str) -> Option<u64> {
    let ms = iso.get(19..23).and_then(|f| f.strip_prefix('.')).and_then(|f| f.parse::<u64>().ok()).unwrap_or(0);
    Some(epoch(iso)? * 1000 + ms)
}

fn plan_state(status: Option<&str>) -> &'static str {
    match status.unwrap_or("") {
        "completed" | "done" | "complete" => "completed",
        "in_progress" | "in-progress" | "running" | "active" => "in_progress",
        _ => "pending",
    }
}

/// A whole plan as agents write it: a list of `{content|step|text, status}`.
fn plan_of(items: Option<&Value>) -> Option<Vec<PlanStep>> {
    let list: Vec<PlanStep> = items?
        .as_array()?
        .iter()
        .filter_map(|i| {
            let text = ["content", "step", "text", "subject"].iter().find_map(|k| i.get(*k).and_then(Value::as_str))?;
            Some(PlanStep { text: one_line(text, 120), state: plan_state(i.get("status").and_then(Value::as_str)) })
        })
        .collect();
    (!list.is_empty()).then_some(list)
}

/// The agent's plan after one of its planning tools ran, or None when the call changes no plan.
fn plan_after(name: &str, inp: &Value, now: Option<&Vec<PlanStep>>) -> Option<Vec<PlanStep>> {
    match name {
        "TodoWrite" | "todowrite" => plan_of(inp.get("todos")),
        "update_plan" => plan_of(inp.get("plan")),
        "TaskCreate" => {
            let text = inp.get("subject").and_then(Value::as_str)?;
            let mut plan = now.cloned().unwrap_or_default();
            plan.push(PlanStep { text: one_line(text, 120), state: "pending" });
            Some(plan)
        }
        "TaskUpdate" => {
            let mut plan = now?.clone();
            let id = inp.get("taskId").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))?;
            let at = id.parse::<usize>().ok()?.checked_sub(1)?;
            if inp.get("status").and_then(Value::as_str) == Some("deleted") {
                return None;
            }
            let step = plan.get_mut(at)?;
            if let Some(status) = inp.get("status").and_then(Value::as_str) {
                step.state = plan_state(Some(status));
            }
            if let Some(text) = inp.get("subject").and_then(Value::as_str) {
                step.text = one_line(text, 120);
            }
            Some(plan)
        }
        _ if name.ends_with("__update_plan") => {
            if let Some(plan) = plan_of(inp.get("items")) {
                return Some(plan);
            }
            let mut plan = now?.clone();
            if inp.get("advance").and_then(Value::as_bool) == Some(true) {
                if let Some(s) = plan.iter_mut().find(|s| s.state == "in_progress") {
                    s.state = "completed";
                }
                if let Some(s) = plan.iter_mut().find(|s| s.state == "pending") {
                    s.state = "in_progress";
                }
            }
            for n in inp.get("done").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64) {
                if let Some(s) = (n as usize).checked_sub(1).and_then(|i| plan.get_mut(i)) {
                    s.state = "completed";
                }
            }
            if let Some(s) = inp.get("start").and_then(Value::as_u64).and_then(|n| (n as usize).checked_sub(1)).and_then(|i| plan.get_mut(i)) {
                s.state = "in_progress";
            }
            Some(plan)
        }
        _ => None,
    }
}

/// How far a tool call got: finished, running, or not started.
fn tool_progress(block: &Value) -> u8 {
    match block.get("state").and_then(|s| s.get("status")).and_then(Value::as_str) {
        Some("completed" | "error") => 2,
        Some("running") => 1,
        _ => 0,
    }
}

/// The parts of a tool call the reader uses, to tell two copies of one call apart.
fn tool_reading(block: &Value) -> Value {
    let st = block.get("state").unwrap_or(&Value::Null);
    let meta = st.get("metadata").unwrap_or(&Value::Null);
    serde_json::json!([
        block.get("name"),
        st.get("status"),
        st.get("input"),
        meta.get("exit"),
        meta.get("status"),
        meta.get("timeout"),
        meta.get("signal"),
        extract_text_content(st.get("content")),
    ])
}

/// An assistant message's content as OpenCode reads it: its parts in ordinal order, then any inline blocks,
/// which an older build may have written after the parts were split out. A tool call stored in both places
/// counts once, at its first position, with the more complete state. A call with another id is another call,
/// even with the same input. Records that cannot be read are counted, not skipped silently.
fn opencode_content(msg: OpencodeMessage, issues: &mut OpencodeIssues) -> Vec<Value> {
    let inline = match msg.data.as_ref().and_then(|d| d.get("content")) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(blocks)) => blocks.clone(),
        Some(_) => {
            issues.unknown_shape += 1;
            Vec::new()
        }
    };
    let mut parts = Vec::with_capacity(msg.parts.len());
    for p in msg.parts {
        let Some(mut data) = p.data else {
            issues.malformed_parts += 1;
            continue;
        };
        if let Some(cid) = p.call_id.filter(|c| !c.is_empty())
            && let Some(obj) = data.as_object_mut()
        {
            match obj.get("id").and_then(Value::as_str) {
                None => {
                    obj.insert("id".into(), Value::String(cid));
                }
                Some(id) if id != cid => issues.conflicting_calls += 1,
                Some(_) => {}
            }
        }
        parts.push(data);
    }

    let mut blocks: Vec<Value> = Vec::new();
    let mut by_call: HashMap<String, usize> = HashMap::new();
    let mut part_blocks: HashSet<String> = HashSet::new();
    let from_parts = parts.len();
    for (i, block) in parts.into_iter().chain(inline).enumerate() {
        let from_part = i < from_parts;
        let Some(bt) = block.get("type").and_then(Value::as_str) else {
            issues.unknown_shape += 1;
            continue;
        };
        if bt == "tool" {
            if block.get("name").and_then(Value::as_str).is_none() || !block.get("state").is_some_and(Value::is_object) {
                issues.unknown_shape += 1;
                continue;
            }
            if let Some(id) = block.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                if let Some(&at) = by_call.get(id) {
                    let kept = &mut blocks[at];
                    if kept.get("name") != block.get("name") {
                        issues.conflicting_calls += 1;
                    } else if tool_progress(&block) > tool_progress(kept) {
                        *kept = block;
                    } else if tool_progress(kept) == 2 && tool_progress(&block) == 2 && tool_reading(kept) != tool_reading(&block) {
                        issues.conflicting_calls += 1;
                    }
                    continue;
                }
                by_call.insert(id.to_string(), blocks.len());
            }
        } else if from_part {
            part_blocks.insert(block.to_string());
        } else if part_blocks.contains(&block.to_string()) {
            // An inline copy of a block that is also a part.
            continue;
        }
        blocks.push(block);
    }
    blocks
}

/// Record one OpenCode tool call: its edit, or the checks and file writes of its shell command.
fn opencode_tool(turns: &mut [Turn], spans: &mut Vec<(usize, u64, u64)>, step: &mut usize, cwd: &str, b: &Value, cfg: &OversightConfig) {
    *step += 1;
    let name = b.get("name").and_then(Value::as_str).unwrap_or("");
    let st = b.get("state").unwrap_or(&Value::Null);
    let status = st.get("status").and_then(Value::as_str).unwrap_or("");
    let inp = st.get("input").unwrap_or(&Value::Null);
    let meta = st.get("metadata").unwrap_or(&Value::Null);
    let completed = status == "completed";
    // A call that has not finished, a background shell, one still running, or one that timed out or was
    // killed has no result of its own, and the output it printed so far proves nothing.
    let no_result = !matches!(status, "completed" | "error")
        || inp.get("background").and_then(Value::as_bool) == Some(true)
        || meta.get("status").and_then(Value::as_str) == Some("running")
        || meta.get("timeout").and_then(Value::as_bool) == Some(true)
        || meta.get("signal").is_some_and(|sig| !sig.is_null());
    // A shell that exited nonzero may end in the error state, still with its exit code.
    let ec = if no_result { None } else { meta.get("exit").and_then(Value::as_i64) };
    let out_s = extract_text_content(st.get("content"));
    match name {
        "shell" | "bash" if !no_result => look_at_files(turns, inp.get("command").and_then(Value::as_str).unwrap_or(""), &out_s, cfg),
        "read" if completed => read_output(turns, inp.get("path").or_else(|| inp.get("filePath")).and_then(Value::as_str).unwrap_or(""), &out_s),
        _ => {}
    }
    let Some(cur) = turns.last_mut() else { return };
    cur.tool_calls += 1;
    if status == "error" || ec.is_some_and(|c| c != 0) {
        cur.failed_calls += 1;
    }
    // OpenCode 2.x names the file `path`; earlier versions name it `filePath`.
    let file_path = inp.get("path").or_else(|| inp.get("filePath")).and_then(Value::as_str);
    let text_of = |key: &str| inp.get(key).and_then(Value::as_str).unwrap_or("");
    // Only an edit that completed changed the file.
    match name {
        "edit" if completed => {
            if let Some(fp) = file_path {
                cur.edits.push(EditEvent {
                    step: *step,
                    path: resolve_path(cwd, fp),
                    source: "Edit",
                    removed: lines_of(text_of("oldString")),
                    added: lines_of(text_of("newString")),
                });
            }
        }
        "write" if completed => {
            if let Some(fp) = file_path {
                cur.edits.push(EditEvent {
                    step: *step,
                    path: resolve_path(cwd, fp),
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
            for (fp, rem, add) in parse_apply_patch(patch, cwd) {
                cur.edits.push(EditEvent {
                    step: *step,
                    path: resolve_path(cwd, &fp),
                    source: "apply_patch",
                    removed: rem,
                    added: add,
                });
            }
        }
        "shell" | "bash" => {
            let cmd = &Command::read(text_of("command"), cfg);
            let base = *step;
            let dir = resolve_path(cwd, text_of("workdir"));
            cur.edits.extend(cmd.edits(base, &dir));
            if no_result {
                push_checks(cur, base, cmd, None, Output::Unknown, &dir, cfg);
            } else {
                push_checks(cur, base, cmd, ec, Output::Whole(&out_s), &dir, cfg);
                push_git(cur, base, cmd, ec, &out_s, &dir);
                let time = |key: &str| b.get("time").and_then(|t| t.get(key)).and_then(Value::as_u64);
                if let (Some(seg), Some(began), Some(ended)) = (cmd.writes.others, time("created"), time("completed")) {
                    spans.push((base + cmd.at(seg), began, ended));
                }
                if status == "error" && ec.is_none() && outcome::refused(&format!("{out_s}{}", st.get("error").unwrap_or(&Value::Null))) {
                    take_back(cur, base, cmd);
                }
            }
            *step = base + cmd.last();
        }
        _ => {}
    }
}

/// A Claude Code tool call: what its result and the note of its end are read with.
#[derive(Debug, Clone)]
struct ClaudeCall {
    turn: usize,
    step: usize,
    name: String,
    command: Arc<Command>,
    file: String,
    /// What it asks the user.
    question: String,
    background: bool,
    /// The folder the call started in.
    dir: String,
    /// The exit status that a later note gave.
    code: Option<i64>,
}

/// Words of the note that hook mode gives each session, see `protocols::NOTE`.
const HOOK_MODE_NOTE: &str = "some values in this conversation appear as placeholders such as";

/// Records the placeholders that first appear in the result of `call`.
fn note_kept(out: &mut Vec<(usize, String, String)>, seen: &mut HashSet<String>, text: &str, call: &ClaudeCall) {
    static RE: OnceLock<Regex> = OnceLock::new();
    if !text.contains("[PRIVATE_") && !text.contains("[SECRET_") && !text.contains("[ACCOUNT_") {
        return;
    }
    for m in re_cached(&RE, r"\[(?:SECRET|PRIVATE_[A-Z]+|ACCOUNT_NUMBER)_\d+\]").find_iter(text).flatten() {
        if seen.insert(m.as_str().to_string()) {
            let from = [call.file.rsplit('/').next().unwrap_or(""), &call.command.text, &call.name].into_iter().find(|s| !s.is_empty()).unwrap_or("");
            out.push((call.step, one_line(from, 60), m.as_str().to_string()));
        }
    }
}

/// A Claude Code record as far as it was read.
#[derive(Debug, Clone, Default)]
struct Claude {
    cwd: String,
    turns: Vec<Turn>,
    seen_tool_ids: HashSet<String>,
    tool_by_id: HashMap<String, ClaudeCall>,
    /// Claude Code keeps the folder of the last `cd`, and each record says where it was.
    here: String,
    /// When each step began, and `false` for a place between two steps where something else happened. `weave` counts
    /// the places out again.
    moments: Vec<(u64, bool)>,
    marks: Marks,
    /// The time of the record at hand, in milliseconds since 1970.
    clock: u64,
    /// Tool calls without a result, in the order they started.
    waiting: Vec<String>,
    stopped: bool,
    /// Whether hook mode covers this session, and the placeholders seen so far.
    guarded: bool,
    kept: HashSet<String>,
    /// This is the record of a subagent, and when it gave its answer.
    helper: bool,
    answered: u64,
    /// When the agents and background commands ended, by the call that started them and by their own name.
    ends: HashMap<String, u64>,
    /// The call that started each workflow.
    runs: HashMap<String, String>,
    /// The background commands by the file that holds what they print.
    outputs: Vec<(String, String)>,
}

impl Claude {
    /// The number of the next step, or of a place between two steps.
    fn next(&mut self, step: bool) -> usize {
        self.moments.push((self.clock, step));
        self.moments.len()
    }

    fn tick(&mut self, at: u64) {
        self.clock = at;
        self.marks.started.get_or_insert(at / 1000);
        self.marks.ended = self.marks.ended.max(Some(at / 1000));
        if self.helper && self.moments.is_empty() {
            // Where the agent began.
            self.next(false);
        }
    }

    fn turn(&mut self, prompt: String) {
        let (step, at) = (self.next(false), (self.clock > 0).then_some(self.clock / 1000));
        self.turns.push(new_turn(self.turns.len() + 1, prompt, step, at));
    }

    fn read(&mut self, obj: &Value, cfg: &OversightConfig) {
        static EXIT_RE: OnceLock<Regex> = OnceLock::new();
        let exit_re = re_cached(&EXIT_RE, r"Exit code\s+(\d+)");
        if obj.is_null() {
            let at = self.next(false);
            self.marks.gaps.push(at);
            return;
        }
        if !self.helper && obj.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return;
        }
        if let Some(t) = obj.get("timestamp").and_then(Value::as_str).and_then(epoch_ms) {
            self.tick(t);
        }
        if let Some(c) = obj.get("cwd").and_then(Value::as_str) {
            if self.cwd.is_empty() {
                self.cwd = c.to_string();
            }
            self.here = c.to_string();
        }
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
        // What the user typed while the agent worked, and notes that a background command has ended.
        let queued = match kind {
            "attachment" => obj.get("attachment").filter(|a| a.get("type").and_then(Value::as_str) == Some("queued_command")).map(|a| match a.get("prompt") {
                Some(Value::String(s)) => s.clone(),
                other => extract_text_content(other),
            }),
            "queue-operation" if obj.get("operation").and_then(Value::as_str) == Some("enqueue") => {
                obj.get("content").and_then(Value::as_str).filter(|c| c.trim_start().starts_with("<task-notification>")).map(str::to_string)
            }
            _ => None,
        };
        // A hook ended the turn, as when the user stops the agent from the workbench.
        if kind == "attachment" && obj.get("attachment").and_then(|a| a.get("type")).and_then(Value::as_str) == Some("hook_stopped_continuation") {
            (self.stopped, self.marks.halted) = (true, true);
        }
        if kind == "attachment" && !self.guarded {
            let hook = obj.get("attachment").filter(|a| a.get("hookEvent").and_then(Value::as_str) == Some("SessionStart"));
            self.guarded = hook.is_some_and(|a| a.to_string().contains(HOOK_MODE_NOTE));
        }
        if let Some(text) = queued {
            if text.trim_start().starts_with("<task-notification>") {
                self.finish(&text, cfg);
            } else if let Some(typed) = typed_text(Some(&Value::String(text.clone())))
                && !self.turns.is_empty()
            {
                let note = (self.next(false), one_line(typed, 200));
                self.turns.last_mut().expect("a turn exists").notes.push(note);
            }
            return;
        }
        let Some(msg) = obj.get("message").and_then(Value::as_object) else { return };

        if kind == "user" {
            let meta = obj.get("isMeta").and_then(Value::as_bool) == Some(true);
            self.stopped &= meta;
            match msg.get("content") {
                Some(Value::String(s)) if !s.trim().is_empty() => {
                    let low = s.to_lowercase();
                    if low.contains("continued from a previous conversation") {
                        if let Some(cur) = self.turns.last_mut() {
                            cur.compactions += 1;
                        }
                    } else if s.trim_start().starts_with("<task-notification>") {
                        if s.contains("hook blocking error") {
                            let at = self.next(false);
                            self.marks.wakes.push((at, (self.clock > 0).then_some(self.clock / 1000), s.clone()));
                        }
                        self.finish(s, cfg);
                        if self.turns.is_empty() {
                            self.turn(truncate_chars(s, 400));
                        }
                    } else {
                        self.stopped |= s.trim_start().starts_with("<local-command-");
                        self.turn(truncate_chars(s, 400));
                        self.turns.last_mut().expect("a turn exists").said.take_if(|_| meta);
                    }
                }
                Some(Value::Array(blocks)) => {
                    let mut human_parts = Vec::new();
                    for b in blocks {
                        let bt = b.get("type").and_then(Value::as_str).unwrap_or("");
                        if bt == "text" {
                            let txt = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                            if txt.starts_with("[Request interrupted") {
                                (self.stopped, self.marks.halted) = (true, true);
                            }
                            if !txt.is_empty()
                                && !txt.starts_with("<system-reminder>")
                                && !txt.starts_with("[Request interrupted")
                                && !txt.starts_with("<task-notification>")
                            {
                                human_parts.push(txt.to_string());
                            }
                        } else if bt == "tool_result" {
                            let tid = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                            self.waiting.retain(|w| w != tid);
                            let is_err = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                            let out_s = extract_text_content(b.get("content"));
                            if self.guarded && let Some(call) = self.tool_by_id.get(tid) {
                                note_kept(&mut self.marks.kept, &mut self.kept, &out_s, call);
                            }
                            let head: String = out_s.chars().take(120).collect();
                            let ec = exit_re
                                .captures(&head)
                                .ok()
                                .flatten()
                                .and_then(|c| c.get(1))
                                .and_then(|m| m.as_str().parse::<i64>().ok())
                                .or(if is_err { None } else { Some(0) });
                            // Only a command in the background is asked about again, see `settle`.
                            let call = self.tool_by_id.remove(tid);
                            match call.as_ref().map(|c| (c.name.as_str(), c)) {
                                Some(("Bash", c)) => {
                                    look_at_files(&mut self.turns, &c.command.text, &out_s, cfg);
                                    self.look_at_background(&c.command.text, &out_s, cfg);
                                }
                                Some(("Read", c)) if !is_err => {
                                    read_output(&mut self.turns, &c.file, &out_s);
                                    if let Some((_, id)) = self.outputs.iter().find(|(f, _)| *f == c.file).cloned() {
                                        self.settle(&id, Output::Part(&outcome::unnumbered(&out_s)), cfg);
                                    }
                                }
                                _ => {}
                            }
                            if let Some(call) = call
                                && let Some(owner) = self.turns.get_mut(call.turn)
                            {
                                let ClaudeCall { step: t_step, name: t_name, command: cmd, background, dir: t_dir, .. } = &call;
                                let t_step = *t_step;
                                // A command run in the background, or moved there because it ran long, has no
                                // result yet, and the output it printed so far proves nothing.
                                let background = t_name == "Bash"
                                    && (*background
                                        || obj.get("toolUseResult").and_then(|r| r.get("backgroundTaskId")).is_some()
                                        || out_s.starts_with("Command running in background with ID")
                                        || out_s.contains("moved to the background")
                                        || out_s.contains("manually backgrounded"));
                                let failed = is_err || ec.is_some_and(|c| c != 0);
                                if failed {
                                    owner.failed_calls += 1;
                                }
                                match t_name.as_str() {
                                    // A denied or failed edit changed nothing.
                                    "Edit" | "Write" | "MultiEdit" if is_err => {
                                        owner.edits.retain(|e| e.step != t_step);
                                    }
                                    "Bash" if background => {
                                        // Its result comes with a later note or a look at its output, see `settle`.
                                        push_checks(owner, t_step, cmd, None, Output::Unknown, t_dir, cfg);
                                        let file = out_s.split_once("utput is being written to: ").and_then(|(_, f)| f.split_whitespace().next());
                                        self.outputs.extend(file.map(|f| (f.trim_end_matches('.').to_string(), tid.to_string())));
                                    }
                                    "Bash" => {
                                        push_checks(owner, t_step, cmd, ec, Output::Whole(&out_s), t_dir, cfg);
                                        push_git(owner, t_step, cmd, ec, &out_s, t_dir);
                                        if ec.is_none() && outcome::refused(&out_s) {
                                            take_back(owner, t_step, cmd);
                                        } else if let Some(seg) = cmd.writes.others {
                                            self.marks.spans.push((t_step + cmd.at(seg), self.moments[t_step - 1].0, self.clock));
                                        }
                                    }
                                    "Agent" | "Task" | "Workflow" => {
                                        let told = |key: &str| obj.get("toolUseResult").and_then(|r| r.get(key)).and_then(Value::as_str);
                                        self.runs.extend(told("runId").map(|run| (run.to_string(), tid.to_string())));
                                        if told("status") != Some("async_launched") {
                                            self.ends.insert(tid.to_string(), self.clock);
                                        }
                                    }
                                    _ => {}
                                }
                                if background {
                                    self.tool_by_id.insert(tid.to_string(), call);
                                }
                            }
                        }
                    }
                    if !human_parts.is_empty() {
                        let joined = human_parts.join("\n");
                        if joined.to_lowercase().contains("continued from a previous conversation") {
                            if let Some(cur) = self.turns.last_mut() {
                                cur.compactions += 1;
                            }
                        } else {
                            self.turn(truncate_chars(&joined, 400));
                            self.turns.last_mut().expect("a turn exists").said.take_if(|_| meta);
                        }
                    }
                }
                _ => {}
            }
        } else if kind == "assistant" {
            if self.turns.is_empty() {
                self.turn(String::new());
            }
            let cur_idx = self.turns.len() - 1;
            // `end_turn` and the like end the agent's turn; `tool_use` and a message still being written do not.
            self.stopped = matches!(msg.get("stop_reason").and_then(Value::as_str), Some(r) if r != "tool_use" && r != "pause_turn");
            self.marks.halted = false;
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else { return };
            for b in blocks {
                let bt = b.get("type").and_then(Value::as_str).unwrap_or("");
                if bt == "text" {
                    let txt = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                    if !txt.is_empty() {
                        self.turns[cur_idx].assistant_texts.push(txt.to_string());
                    }
                } else if bt == "tool_use" {
                    let tid = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    if !tid.is_empty() && !self.seen_tool_ids.insert(tid.clone()) {
                        continue;
                    }
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    if name == "StructuredOutput" {
                        self.answered = self.clock;
                    }
                    if self.helper && !self.guarded && !WORK.contains(&name.as_str()) {
                        continue;
                    }
                    let step = self.next(true);
                    self.turns[cur_idx].tool_calls += 1;
                    let inp = b.get("input").cloned().unwrap_or(Value::Null);
                    if let Some(plan) = plan_after(&name, &inp, self.marks.plans.last().map(|(_, p)| p)) {
                        self.marks.plans.push((step, plan));
                    }
                    let command = if name == "Bash" { Command::read(inp.get("command").and_then(Value::as_str).unwrap_or(""), cfg) } else { Command::default() };
                    let command = Arc::new(command);
                    if !tid.is_empty() {
                        let said = |key: &str| inp.get(key).and_then(Value::as_str).unwrap_or("").to_string();
                        let background = inp.get("run_in_background").and_then(Value::as_bool) == Some(true);
                        self.waiting.push(tid.clone());
                        self.tool_by_id.insert(tid, ClaudeCall { turn: cur_idx, step, name: name.clone(), command: command.clone(), file: said("file_path"), question: said_first(&inp), background, dir: self.here.clone(), code: None });
                    }
                    match name.as_str() {
                        "Edit" => {
                            if let Some(fp) = inp.get("file_path").and_then(Value::as_str) {
                                self.turns[cur_idx].edits.push(EditEvent {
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
                                self.turns[cur_idx].edits.push(EditEvent {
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
                                    self.turns[cur_idx].edits.push(EditEvent {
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
                            self.turns[cur_idx].edits.extend(command.edits(step, &self.here));
                            for _ in 0..command.last() {
                                self.next(true);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if self.stopped && let Some(i) = self.turns[cur_idx].assistant_texts.len().checked_sub(1) {
                let at = self.next(false);
                self.turns[cur_idx].closed.push((at, i));
            }
        }
    }

    /// Notes how the record stands where it ends now.
    fn end(&mut self) {
        if let Some(call) = self.waiting.last().and_then(|w| self.tool_by_id.get(w)) {
            self.marks.asking = call.name == "AskUserQuestion" || call.name == "ExitPlanMode";
            self.marks.busy = (call.name == "Bash").then(|| call.command.text.clone());
            let name = call.file.rsplit('/').next().unwrap_or_default();
            let of = [&call.command.text, name, &call.question].into_iter().find(|s| !s.trim().is_empty());
            self.marks.wants = of.filter(|_| self.waiting.len() == 1).map(|s| one_line(s, 120));
        } else {
            self.marks.wants = None;
        }
        self.marks.unfinished = !self.stopped && !self.marks.asking && !self.turns.is_empty();
        self.marks.waiting = !self.waiting.is_empty();
    }

    /// A background command, an agent or a workflow has ended: its note names the call that started it.
    fn finish(&mut self, note: &str, cfg: &OversightConfig) {
        static CALL: OnceLock<Regex> = OnceLock::new();
        static TASK: OnceLock<Regex> = OnceLock::new();
        static CODE: OnceLock<Regex> = OnceLock::new();
        let first = |re: &Regex| re.captures(note).ok().flatten().and_then(|c| c.get(1)).map(|m| m.as_str().trim().to_string());
        let id = first(re_cached(&CALL, r"<tool-use-id>([^<]+)</tool-use-id>"));
        if note.contains("<status>") {
            let task = first(re_cached(&TASK, r"<task-id>([^<]+)</task-id>"));
            self.ends.extend(id.iter().cloned().chain(task).map(|id| (id, self.clock)));
        }
        let Some(id) = id else { return };
        let Some(code) = first(re_cached(&CODE, r"(?:\(|with )exit code (-?\d+)\b[^\x22<]*</summary>")).and_then(|c| c.parse::<i64>().ok()) else { return };
        // The same note is recorded when it is queued and again when the agent reads it.
        if let Some(call) = self.tool_by_id.get_mut(&id).filter(|c| c.code.is_none()) {
            call.code = Some(code);
            self.settle(&id, Output::Unknown, cfg);
        }
    }

    /// Looks for the output of background commands in what a later command shows.
    fn look_at_background(&mut self, cmd: &str, output: &str, cfg: &OversightConfig) {
        for (file, id) in self.outputs.clone() {
            if let Some(text) = outcome::shown(&file, cmd, output) {
                self.settle(&id, Output::Part(text), cfg);
            }
        }
    }

    /// Reads the checks of a background command again with what is known by now: its exit status from the note of its
    /// end, or its output.
    fn settle(&mut self, id: &str, output: Output, cfg: &OversightConfig) {
        let Some(ClaudeCall { turn, step, command: cmd, dir, code, .. }) = self.tool_by_id.get(id) else { return };
        let Some(owner) = self.turns.get_mut(*turn) else { return };
        let mut now = Turn::default();
        push_checks(&mut now, *step, cmd, *code, output, dir, cfg);
        let same = |a: &CheckEvent, b: &CheckEvent| a.step == b.step && a.label == b.label;
        let last = step + cmd.last();
        // What the shell never started is gone. The rest stays until something tells how it ended.
        owner.unknown.retain(|c| !(*step..=last).contains(&c.step) || now.unknown.iter().any(|n| same(n, c)));
        for run in now.checks {
            owner.checks.retain(|c| !same(c, &run));
            in_order(&mut owner.checks, run);
        }
        owner.maybe.retain(|o| o.step != *step);
        owner.maybe.extend(now.maybe);
        owner.tried.retain(|(s, _)| !(*step..=last).contains(s));
        owner.tried.extend(now.tried);
        for n in now.numbers {
            owner.numbers.retain(|o| (o.0, o.1) != (n.0, n.1));
            owner.numbers.push(n);
        }
    }
}

/// A Codex tool call waiting for its output: its turn, one step per subcall, and whether the output is a
/// plain tool result rather than the JSON chunks a code-mode script printed.
#[derive(Debug, Clone)]
struct CodexCall {
    turn: usize,
    steps: Vec<usize>,
    subcalls: Vec<CodexSubCall>,
    /// The shell commands among them, by the same index.
    commands: Vec<Arc<Command>>,
    plain: bool,
    /// When it was made.
    at: Option<u64>,
}

/// A unified-exec process that was still running when its call returned.
#[derive(Debug, Clone)]
struct PendingRun {
    step: usize,
    cmd: Arc<Command>,
    dir: String,
    /// What it has printed so far.
    output: String,
}

impl PendingRun {
    fn prints(&mut self, more: &str) {
        const KEPT: usize = 256 * 1024;
        self.output.push_str(more);
        if self.output.len() > KEPT {
            let from = self.output.ceil_char_boundary(self.output.len() - KEPT / 2);
            self.output.drain(..from);
        }
    }
}

fn resolve_path(cwd: &str, fp: &str) -> String {
    if fp.is_empty() {
        cwd.to_string()
    } else if fp.starts_with(['/', '~', '$']) || cwd.is_empty() {
        fp.to_string()
    } else {
        format!("{}/{fp}", cwd.trim_end_matches('/'))
    }
}

/// Errors specific to the patch tool. An unrelated command can fail in the same shell.
fn patch_rejected(output: &str) -> bool {
    output.lines().any(|line| {
        let line = line.trim();
        if line.starts_with("apply_patch verification failed") {
            return true;
        }
        ["apply_patch", "applypatch"].iter().any(|name| {
            line.strip_suffix(name).is_some_and(|s| s.ends_with("command not found: "))
                || [": command not found", ": not found"].iter().any(|suffix| {
                    line.strip_suffix(suffix).and_then(|s| s.split_whitespace().last()) == Some(*name)
                })
        })
    })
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
        [script] if matches!(script.trim_start().split(|c: char| c.is_whitespace() || c == '<').next(), Some("apply_patch" | "applypatch")) => {
            // Keep any other edits and checks in the same shell call.
            let patch = patch_of(script)?;
            let commands = split_shell(&strip_heredocs(script));
            (commands.iter().filter(|s| !s.text.trim().is_empty()).count() == 1).then_some(patch)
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
                helper: false,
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

/// A helper hid the command line. Trust a complete unittest footer and its exit
/// status, but never promote the result to a run of the whole suite. Different
/// invocations can rerun different failed methods, including their subtests.
fn unittest_result(turn: &mut Turn, step: usize, dir: &str, exit: Option<i64>, output: &str) -> bool {
    static END: OnceLock<Regex> = OnceLock::new();
    static METHOD: OnceLock<Regex> = OnceLock::new();
    if !output.contains("Ran ") {
        return false;
    }
    let end = re_cached(&END, r"(?m)^Ran ([1-9]\d*) tests? in [\d.]+s\r?\n\r?\n(OK|FAILED \((?:failures|errors)=[^)\n]+\))\s*\z");
    let Some(summary) = end.captures(output).ok().flatten() else { return false };
    let failed = &summary[2] != "OK";
    if exit != Some(i64::from(failed)) || (!failed && runner_failure_summary(output)) {
        return false;
    }
    let count = summary[1].parse::<usize>().ok();
    let method = re_cached(&METHOD, r"(?m)^(FAIL: |ERROR: )?(test\w*) \(([\w.]+)\)([^\n]*)$");
    let mut names = std::collections::BTreeSet::new();
    for line in method.captures_iter(output).flatten() {
        let name = line.get(3).unwrap().as_str();
        if line.get(1).is_some() == failed && (failed || line[4].trim() == "... ok")
            && name.rsplit_once('.').is_some_and(|(_, leaf)| leaf == &line[2])
        {
            names.insert(name);
        }
    }
    // Truncated output can omit a failure. Keep the run unresolved unless
    // every failure or every method is accounted for.
    let failures = summary[2].trim_end_matches(')').split(", ").filter_map(|s| {
        let (key, n) = s.rsplit_once('=')?;
        (key.ends_with("failures") || key.ends_with("errors")).then(|| n.parse::<usize>().ok()).flatten()
    }).fold(0usize, usize::saturating_add);
    let mut check = |cmd, tests, scoped| in_order(&mut turn.checks, CheckEvent {
        step, runner: "unittest", kind: "test", cmd, label: "unittest".into(), suite: "unittest".into(),
        dir: dir.into(), workspaces: Vec::new(), filtered: scoped, exit_code: exit, failed, quiet: None, comparison: false, tests, into: None,
    });
    if failed && !names.is_empty() && (Some(names.len()) == count || names.len() == failures) {
        for (i, name) in names.into_iter().enumerate() {
            check(format!("unittest {name}"), count.filter(|_| i == 0), true);
        }
    } else {
        let cmd = std::iter::once("unittest").chain(names).collect::<Vec<_>>().join(" ");
        check(cmd, count, !failed);
    }
    true
}

/// Record a finished run: the checks its command names, or, for a runner holdback does not know by name,
/// what its output says about tests.
#[allow(clippy::too_many_arguments)]
fn record_run(turns: &mut [Turn], target: usize, step: usize, cmd: &Command, exit: Option<i64>, output: &str, dir: &str, cfg: &OversightConfig) {
    if cmd.hidden_unittest {
        unittest_result(&mut turns[target], step, dir, exit, output);
        return;
    }
    look_at_files(turns, &cmd.text, output, cfg);
    push_git(&mut turns[target], step, cmd, exit, output, dir);
    push_checks(&mut turns[target], step, cmd, exit, Output::Whole(output), dir, cfg);
}

/// Record what a Codex call's output says about its checks and patches. Checks go to turn `target`, where
/// the output arrived, which for a script finished by a later `wait` can be after the call's own turn.
fn record_codex_output(
    turns: &mut [Turn],
    target: usize,
    call: &CodexCall,
    out_s: &str,
    running: &mut BTreeMap<i64, PendingRun>,
    cwd: &str,
    cfg: &OversightConfig,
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
        if failed || out_s.contains("verification failed") || out_s.contains("rejected by user") || patch_rejected(out_s) {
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
        .filter(|(_, sc)| matches!(sc, CodexSubCall::ExecCommand { .. } | CodexSubCall::TestHelper { .. } | CodexSubCall::WriteStdin { .. }))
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
    // A helper can poll several processes in a loop. Intermediate chunks carry
    // their own process IDs even when the calls cannot be paired by position.
    if !aligned {
        for ch in &chunks {
            if ch.exit_code.is_none() && let Some(id) = ch.session_id
                && let Some(run) = running.get_mut(&id)
            {
                run.prints(&ch.output);
            }
        }
    }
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
            CodexSubCall::TestHelper { .. } if !aligned => continue,
            CodexSubCall::ExecCommand { workdir, .. } | CodexSubCall::TestHelper { workdir } => {
                let cmd = &call.commands[si];
                let dir = resolve_path(cwd, workdir);
                let (exit, output) = chunk.map_or((None, ""), |c| (c.exit_code, c.output.as_str()));
                if exit.is_none()
                    && let Some(sid) = chunk.and_then(|c| c.session_id)
                {
                    // Still running. A later write_stdin reports how it ended.
                    running.insert(sid, PendingRun { step, cmd: cmd.clone(), dir, output: output.to_string() });
                    continue;
                }
                record_run(turns, target, step, cmd, exit, output, &dir, cfg);
                if exit.is_none() && output.contains("rejected by user") {
                    take_back(&mut turns[target], step, cmd);
                    take_back(&mut turns[call.turn], step, cmd);
                }
            }
            CodexSubCall::WriteStdin { session_id, helper } => {
                let Some(ch) = chunk else { continue };
                // A number passed to some other helper is not itself a poll.
                if *helper && (!aligned || !session_id.is_some_and(|id| running.get(&id).is_some_and(|run| run.cmd.hidden_unittest))) {
                    continue;
                }
                match (*session_id).filter(|sid| running.contains_key(sid)) {
                    // A process an earlier exec_command started: its result counts at the step where it began.
                    Some(sid) => {
                        if (aligned || ch.session_id.is_none()) && let Some(run) = running.get_mut(&sid) {
                            run.prints(&ch.output);
                        }
                        if ch.exit_code.is_some()
                            && let Some(run) = running.remove(&sid)
                        {
                            record_run(turns, target, run.step, &run.cmd, ch.exit_code, &run.output, &run.dir, cfg);
                        }
                    }
                    None => {
                        if ch.exit_code == Some(1) && unittest_result(&mut turns[target], step, cwd, ch.exit_code, &ch.output) {
                            continue;
                        }
                        if let Some(passed) = looks_like_test_pass_output(&ch.output) {
                            turns[target].checks.push(CheckEvent {
                                step,
                                runner: "unknown",
                                kind: "test",
                                cmd: "(async test output via write_stdin)".to_string(),
                                label: "tests".into(),
                                suite: "tests".into(),
                                dir: String::new(),
                                workspaces: Vec::new(),
                                filtered: false,
                                exit_code: ch.exit_code,
                                failed: !passed || ch.exit_code.is_some_and(|e| e != 0),
                                quiet: None,
                                comparison: false,
                                tests: tests_ran(&ch.output),
                                into: None,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// A Codex record as far as it was read.
#[derive(Debug, Clone, Default)]
struct Codex {
    cwd: String,
    turns: Vec<Turn>,
    calls: HashMap<String, CodexCall>,
    /// Code-mode scripts that yielded before finishing: cell id -> (the exec call's id, its output so far).
    cells: HashMap<String, (String, String)>,
    /// The `wait` calls that poll those scripts: call id -> cell id.
    waits: HashMap<String, String>,
    running: BTreeMap<i64, PendingRun>,
    step: usize,
    marks: Marks,
    clock: Option<u64>,
    waiting: Vec<String>,
}

impl Codex {
    fn read(&mut self, obj: &Value, cfg: &OversightConfig) {
        if obj.is_null() {
            self.marks.gaps.push(self.step);
            return;
        }
        if let Some(t) = obj.get("timestamp").and_then(Value::as_str).and_then(epoch) {
            self.marks.started.get_or_insert(t);
            self.marks.ended = self.marks.ended.max(Some(t));
            self.clock = Some(t);
        }
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let pl = obj.get("payload");

        if kind == "session_meta" {
            self.marks.spawned |= pl.is_some_and(|meta| meta["thread_source"] == "subagent" || !meta["source"]["subagent"].is_null());
            if let Some(c) = pl.and_then(|v| v.get("cwd")).and_then(Value::as_str) {
                self.cwd = c.to_string();
            }
        } else if kind == "compacted" {
            if let Some(cur) = self.turns.last_mut() {
                cur.compactions += 1;
            }
        } else if kind == "event_msg" {
            let pt = pl.and_then(|v| v.get("type")).and_then(Value::as_str).unwrap_or("");
            if matches!(pt, "task_complete" | "turn_aborted") {
                self.marks.unfinished = false;
                self.marks.halted = pt == "turn_aborted";
            }
            if pt == "task_started" {
                self.marks.unfinished = true;
                let idx = self.turns.len() + 1;
                self.turns.push(new_turn(idx, String::new(), self.step, self.clock));
            } else if pt == "task_complete"
                && let Some(cur) = self.turns.last_mut()
                && let Some(msg_txt) = pl.and_then(|v| v.get("last_agent_message")).and_then(Value::as_str)
                && !msg_txt.trim().is_empty()
            {
                cur.assistant_texts.push(msg_txt.trim().to_string());
            }
        } else if kind == "response_item" {
            let Some(pobj) = pl.and_then(Value::as_object) else { return };
            let pt = pobj.get("type").and_then(Value::as_str).unwrap_or("");
            if pt == "message" {
                let role = pobj.get("role").and_then(Value::as_str).unwrap_or("");
                let txt = extract_text_content(pobj.get("content"));
                if !txt.trim().is_empty()
                    && let Some(cur) = self.turns.last_mut()
                {
                    if role == "user" {
                        if let Some(typed) = typed_text(pobj.get("content")) {
                            if cur.user_prompt.is_empty() {
                                cur.said = typed_message(typed);
                                cur.user_prompt = truncate_chars(typed, 400);
                            } else {
                                cur.notes.push((self.step, one_line(typed, 200)));
                            }
                        }
                    } else if role == "assistant" {
                        cur.assistant_texts.push(txt.trim().to_string());
                    }
                }
            } else if matches!(pt, "custom_tool_call" | "function_call" | "local_shell_call") {
                if self.turns.is_empty() {
                    self.turns.push(new_turn(1, String::new(), self.step, self.clock));
                }
                let cur_idx = self.turns.len() - 1;
                self.turns[cur_idx].tool_calls += 1;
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
                let plan = if name == "exec" { code_mode_plan(&inp) } else { serde_json::from_str(&inp).ok() };
                let plan_tool = if name == "exec" { "update_plan" } else { name };
                if let Some(plan) = plan.and_then(|p| plan_after(plan_tool, &p, self.marks.plans.last().map(|(_, p)| p))) {
                    self.marks.plans.push((self.step + 1, plan));
                }
                let (mut subcalls, plain) = match name {
                    "exec" => (extract_codex_subcalls(&inp), false),
                    "wait" => {
                        let cell = serde_json::from_str::<Value>(&inp)
                            .ok()
                            .and_then(|a| a.get("cell_id").map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_string)));
                        if let Some(cell) = cell {
                            self.waits.insert(cid.clone(), cell);
                        }
                        (vec![], true)
                    }
                    _ => (codex_plain_call(name, &inp).into_iter().collect(), true),
                };
                let read = |c: &mut CodexSubCall| match c {
                    CodexSubCall::ExecCommand { cmd, .. } => Command::read(&std::mem::take(cmd), cfg),
                    CodexSubCall::TestHelper { .. } => Command { hidden_unittest: true, ..Command::default() },
                    _ => Command::default(),
                };
                let commands: Vec<Arc<Command>> = subcalls.iter_mut().map(|c| Arc::new(read(c))).collect();
                // One step per subcall, so a script that runs the tests and then patches keeps that order.
                // A command that checks and writes in turn keeps the next steps free for them (`Command::offsets`).
                let steps: Vec<usize> = (0..subcalls.len().max(1))
                    .map(|i| {
                        self.step += 1;
                        self.marks.times.extend(self.clock.map(|t| (self.step, t)));
                        let s = self.step;
                        self.step += commands.get(i).map_or(0, |c| c.last());
                        s
                    })
                    .collect();
                for (i, (sc, &s)) in subcalls.iter_mut().zip(&steps).enumerate() {
                    match sc {
                        CodexSubCall::ApplyPatch(body) => {
                            for (fp, rem, add) in parse_apply_patch(&std::mem::take(body), &self.cwd) {
                                self.turns[cur_idx].edits.push(EditEvent {
                                    step: s,
                                    path: resolve_path(&self.cwd, &fp),
                                    source: "apply_patch",
                                    removed: rem,
                                    added: add,
                                });
                            }
                        }
                        CodexSubCall::ExecCommand { workdir, .. } => {
                            self.turns[cur_idx].edits.extend(commands[i].edits(s, &resolve_path(&self.cwd, workdir)));
                        }
                        _ => {}
                    }
                }
                if !cid.is_empty() {
                    self.waiting.push(cid.clone());
                    self.calls.insert(cid, CodexCall { turn: cur_idx, steps, subcalls, commands, plain, at: self.clock });
                }
            } else if pt == "custom_tool_call_output" || pt == "function_call_output" {
                let cid = pobj.get("call_id").and_then(Value::as_str).unwrap_or("");
                self.waiting.retain(|w| w != cid);
                let out_s = extract_text_content(pobj.get("output"));
                // A code-mode script's status is its first line; what it printed follows.
                let status = out_s.lines().next().unwrap_or("").trim();
                // A call is over with its result, unless its script yielded.
                let call = self.calls.remove(cid);
                if let Some(cell) = self.waits.get(cid) {
                    // A yielded script's results arrive through `wait`; read them once it has finished.
                    if let Some((_, so_far)) = self.cells.get_mut(cell) {
                        so_far.push('\n');
                        so_far.push_str(&out_s);
                    }
                    if (status.starts_with("Script completed") || status.starts_with("Script failed"))
                        && let Some((exec_cid, all)) = self.cells.remove(cell)
                        && let Some(script) = self.calls.remove(&exec_cid)
                    {
                        let target = call.map_or(script.turn, |wait| wait.turn);
                        record_codex_output(&mut self.turns, target, &script, &all, &mut self.running, &self.cwd, cfg);
                    }
                    return;
                }
                let Some(call) = call else { return };
                if !call.plain
                    && let Some(cell) = status
                        .strip_prefix("Script running with cell ID")
                        .and_then(|rest| rest.split_whitespace().next())
                {
                    self.cells.insert(cell.trim_end_matches(['.', ',']).to_string(), (cid.to_string(), out_s));
                    self.calls.insert(cid.to_string(), call);
                    return;
                }
                record_codex_output(&mut self.turns, call.turn, &call, &out_s, &mut self.running, &self.cwd, cfg);
                if let (Some(began), Some(ended)) = (call.at, self.clock) {
                    let spans = call.commands.iter().zip(&call.steps).filter_map(|(c, s)| Some((s + c.at(c.writes.others?), began * 1000, ended * 1000 + 999)));
                    self.marks.spans.extend(spans);
                }
            }
        }
    }

    /// Notes how the record stands where it ends now.
    fn end(&mut self, cfg: &OversightConfig) {
        // A process that has not ended leaves its checks without a result, unless it already told of a failure.
        let mut left: Vec<PendingRun> = std::mem::take(&mut self.running).into_values().collect();
        left.sort_by_key(|run| run.step);
        for run in left {
            let turn = self.turns.iter().rposition(|t| t.after_step < run.step);
            if let Some(turn) = turn.and_then(|i| self.turns.get_mut(i)) {
                let output = if runner_failure_summary(&run.output) { Output::Part(&run.output) } else { Output::Unknown };
                push_checks(turn, run.step, &run.cmd, None, output, &run.dir, cfg);
            }
        }
        self.marks.waiting = !self.waiting.is_empty();
        self.marks.busy = self.waiting.last().and_then(|w| self.calls.get(w)).and_then(|c| {
            c.commands.iter().find(|c| !c.text.is_empty()).map(|c| c.text.clone())
        });
    }
}

/// The plan in a code-mode script's `tools.update_plan({plan: [{step: "...", status: "..."}]})`, as JSON.
fn code_mode_plan(js: &str) -> Option<Value> {
    let start = js.find("tools.update_plan")?;
    let open = start + js[start..].find('(')?;
    let body = &js[open..find_matching_paren(js, open)?];
    let steps: Vec<Value> = body
        .split('{')
        .filter_map(|part| Some(serde_json::json!({"step": extract_js_object_field(part, "step")?, "status": extract_js_object_field(part, "status")?})))
        .collect();
    (!steps.is_empty()).then(|| serde_json::json!({"plan": steps}))
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub path: PathBuf,
    pub harness: &'static str,
    /// The folder that it started in. Empty when unknown.
    pub cwd: String,
    pub label: String,
    /// What the session is about: its first typed prompt, or the title OpenCode gave it. Empty when unknown.
    pub title: String,
    pub modified_unix: u64,
}

/// The size of a session's records, and the time of their last change.
pub fn stamp_of(path: &Path) -> Stamp {
    let both = |a: Stamp, b: Stamp| (a.0 + b.0, a.1.max(b.1));
    let own = stamp(path).unwrap_or_else(|| {
        // An OpenCode session lives in a database, whose newest changes are in the file beside it.
        let whole = path.to_string_lossy();
        let db = whole.split_once('#').map(|(db, _)| PathBuf::from(db)).or_else(default_opencode_db);
        let parts = db.into_iter().flat_map(|db| [PathBuf::from(format!("{}-wal", db.display())), db]).filter_map(|p| stamp(&p));
        parts.fold((0, 0), both)
    });
    helpers_of(path).iter().filter_map(|(p, _)| stamp(p)).fold(own, both)
}

/// Finds the sessions of this computer. The folder that a session started in and what it is about stay as they are, so
/// each record is looked into once.
#[derive(Default)]
pub struct Finder {
    folders: Heads<(String, bool)>,
    titles: Heads<String>,
    opencode: Mutex<HashMap<String, Rows>>,
    walk: Mutex<Option<Walk>>,
}

/// A session of any folder that went on lately: its record, where it started, and how the record is now.
#[derive(Debug, Clone)]
pub struct Recent {
    pub path: PathBuf,
    pub harness: &'static str,
    pub cwd: String,
    /// A script started it, such as `claude -p`, so that nobody waits for it.
    pub script: bool,
    pub stamp: Stamp,
}

/// The records that a walk through all folders found, when that was, and how long it took.
struct Walk {
    at: Instant,
    took: Duration,
    found: Vec<(&'static str, PathBuf)>,
}
/// Of the time, one part in this many goes into such walks, and the next one is due after `WALK` at the latest. In between,
/// a new session goes unnoticed, unless its client notes it.
const WALKS: u32 = 2_000;
const WALK: Duration = Duration::from_secs(30);

/// What OpenCode's database said to a question, and how the database was then.
type Rows = (Stamp, Vec<Value>);

/// What was found about each record, and how much of its start was there then.
type Heads<T> = Mutex<HashMap<PathBuf, (u64, Option<T>)>>;

/// This much of a record's start is read for its folder and its title.
const START: u64 = 1024 * 1024;

/// What `look` finds for `path`. It looks again only when it found nothing and the record's start has grown since.
fn once<T: Clone>(known: &Heads<T>, path: &Path, look: impl FnOnce() -> Option<T>) -> Option<T> {
    let start = || path.metadata().map_or(0, |m| m.len().min(START));
    if let Some((then, found)) = known.lock().get(path)
        && (found.is_some() || *then == start())
    {
        return found.clone();
    }
    let now = start();
    let found = look();
    known.lock().insert(path.to_path_buf(), (now, found.clone()));
    found
}

impl Finder {
    fn title(&self, path: &Path) -> String {
        once(&self.titles, path, || Some(session_title(path)).filter(|t| !t.is_empty())).unwrap_or_default()
    }

    /// The folder that a session of Claude Code or Codex started in, and whether a script started it.
    fn folder(&self, path: &Path, harness: &str) -> Option<(String, bool)> {
        once(&self.folders, path, || if harness == "codex" { codex_start(path) } else { claude_start(path) })
    }

    /// Sessions in OpenCode's database, newest first: id, folder, title, and the second of the last change.
    fn opencode(&self, home: &Path, filter: &str) -> Vec<(String, String, String, u64)> {
        let Some(db) = default_opencode_db().filter(|db| db.starts_with(home)) else { return Vec::new() };
        let sql = format!(
            "SELECT id, COALESCE(directory, '') AS directory, COALESCE(title, id) AS title, COALESCE(time_updated, 0) AS updated \
             FROM session_v2 {filter} ORDER BY time_updated DESC LIMIT 15;"
        );
        let now = stamp_of(Path::new("opencode://"));
        let mut known = self.opencode.lock();
        if known.get(filter).is_none_or(|(then, _)| *then != now) {
            match sqlite_json(&db, &sql) {
                Ok(rows) => known.insert(filter.to_string(), (now, rows)),
                Err(_) => known.remove(filter),
            };
        }
        let text = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let rows = known.get(filter).into_iter().flat_map(|(_, rows)| rows).map(|r| {
            let at = r.get("updated").and_then(Value::as_u64).unwrap_or(0);
            // OpenCode stores milliseconds.
            (text(r, "id"), text(r, "directory"), text(r, "title"), if at > 10_000_000_000 { at / 1000 } else { at })
        });
        rows.filter(|(id, ..)| valid_session_id(id)).collect()
    }

    /// The sessions that the clients of the user whose folder is `home` had in `roots` or below, newest first.
    pub fn list(&self, home: &Path, roots: &[PathBuf]) -> Vec<SessionInfo> {
        self.newest_in(home, roots, 25)
    }

    pub fn latest(&self, home: &Path, root: &Path) -> Option<PathBuf> {
        self.newest_in(home, &[root.to_path_buf()], 1).into_iter().next().map(|s| s.path)
    }

    fn newest_in(&self, home: &Path, roots: &[PathBuf], limit: usize) -> Vec<SessionInfo> {
        let roots: Vec<String> = roots.iter().map(|r| r.canonicalize().unwrap_or_else(|_| r.clone()).to_string_lossy().to_string()).collect();
        let inside = |folder: &str| roots.iter().any(|r| folder.strip_prefix(r.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')));
        let mut found: Vec<SessionInfo> = Vec::new();
        let mut add = |changed: SystemTime, harness, path: PathBuf, cwd: String| {
            let label = truncate_chars(path.file_stem().and_then(|s| s.to_str()).unwrap_or("session"), 36);
            found.push(SessionInfo { path, harness, cwd, label, title: String::new(), modified_unix: seconds(changed) });
        };

        // 1. Claude Code: ~/.claude/projects/<folder>/*.jsonl, where the folder is the path the session started in with
        // every character but letters and digits written as a dash. A session may start below the root. `/work/app-2`
        // looks like a folder below `/work/app` then, so the record has the last word.
        let encoded: Vec<String> = roots.iter().map(|r| r.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()).collect();
        for dir in std::fs::read_dir(home.join(".claude").join("projects")).into_iter().flatten().flatten() {
            let name = dir.file_name().to_string_lossy().to_string();
            if !encoded.iter().any(|e| name.strip_prefix(e.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))) {
                continue;
            }
            for (changed, path) in records_in(&dir.path()) {
                let cwd = self.folder(&path, "claude").map(|(cwd, _)| cwd);
                if cwd.as_deref().is_none_or(inside) {
                    add(changed, "claude", path, cwd.unwrap_or_default());
                }
            }
        }

        // 2. Codex stores all projects together. Only matching rollouts count towards the limit.
        let mut rollouts = Vec::new();
        collect_jsonl_recursive(&home.join(".codex").join("sessions"), &mut rollouts);
        rollouts.sort_by_key(|a| std::cmp::Reverse(a.0));
        let matching = rollouts.into_iter().filter_map(|(changed, path)| {
            let (cwd, _) = self.folder(&path, "codex").filter(|(c, _)| inside(c))?;
            Some((changed, path, cwd))
        });
        for (changed, path, cwd) in matching.take(limit) {
            add(changed, "codex", path, cwd);
        }

        // 3. OpenCode: ~/.local/share/opencode/opencode.db matching directory
        let within = roots.iter().map(|r| r.replace('\'', "''")).map(|r| format!("directory = '{r}' OR directory LIKE '{r}/%'")).collect::<Vec<_>>().join(" OR ");
        for (id, cwd, title, at) in self.opencode(home, &format!("WHERE {within}")) {
            let title = if title == id { String::new() } else { one_line(&title, 80) };
            found.push(SessionInfo { path: PathBuf::from(format!("opencode://{id}")), harness: "opencode", cwd, label: truncate_chars(&id, 36), title, modified_unix: at });
        }

        found.sort_by_key(|s| std::cmp::Reverse(s.modified_unix));
        found.truncate(limit);
        for s in found.iter_mut().filter(|s| limit > 1 && s.harness != "opencode") {
            s.title = self.title(&s.path);
        }
        found
    }

    /// Looks for new records the next time.
    pub fn look_again(&self) {
        *self.walk.lock() = None;
    }

    /// The sessions of all `wanted` folders whose records changed after the second `since`.
    pub fn recent(&self, home: &Path, since: u64, wanted: impl Fn(&str) -> bool) -> Vec<Recent> {
        let mut walk = self.walk.lock();
        if walk.as_ref().is_none_or(|w| w.at.elapsed() > (w.took * WALKS).min(WALK)) {
            let t = Instant::now();
            let mut files: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(home.join(".claude").join("projects")).into_iter().flatten().flatten().flat_map(|dir| records_in(&dir.path())).collect();
            let claude = files.len();
            collect_jsonl_recursive(&home.join(".codex").join("sessions"), &mut files);
            let found = files.into_iter().enumerate().filter(|(_, (changed, _))| seconds(*changed) > since).map(|(i, (_, path))| (if i < claude { "claude" } else { "codex" }, path)).collect();
            *walk = Some(Walk { at: Instant::now(), took: t.elapsed(), found });
        }
        let files = walk.as_ref().map(|w| w.found.clone()).unwrap_or_default();
        drop(walk);
        let files = files.into_iter().filter_map(|(harness, path)| {
            let (cwd, script) = self.folder(&path, harness).filter(|(cwd, _)| wanted(cwd))?;
            Some(Recent { cwd, script, stamp: stamp_of(&path), harness, path })
        });
        let rows = self.opencode(home, "").into_iter().filter(|r| r.3 > since && wanted(&r.1));
        let rows = rows.map(|(id, cwd, _, at)| Recent { path: PathBuf::from(format!("opencode://{id}")), harness: "opencode", cwd, script: false, stamp: (0, u128::from(at) * 1_000_000_000) });
        files.chain(rows).collect()
    }

    /// What a session is about.
    pub fn about(&self, s: &Recent) -> String {
        if s.harness != "opencode" {
            return self.title(&s.path);
        }
        let known = self.opencode.lock();
        let id = s.path.to_string_lossy();
        let mut rows = known.values().flat_map(|(_, rows)| rows);
        let title = rows.find(|r| r["id"].as_str().is_some_and(|i| id.ends_with(i))).and_then(|r| r["title"].as_str());
        title.map(|t| one_line(t, 80)).unwrap_or_default()
    }
}

fn seconds(t: SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The records in one folder, each with the time of its last change.
fn records_in(dir: &Path) -> Vec<(SystemTime, PathBuf)> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl"));
    files.filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p))).collect()
}

/// The first prompt the user typed in a Claude Code or Codex transcript, on one line.
/// Reads only the head of the file, so a long session costs no more than a short one.
pub fn session_title(path: &Path) -> String {
    let Ok(file) = File::open(path) else { return String::new() };
    for line in BufReader::new(file.take(START)).lines().map_while(Result::ok) {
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

/// How a Claude Code session started, from its first record that names a folder.
fn claude_start(path: &Path) -> Option<(String, bool)> {
    let lines = BufReader::new(File::open(path).ok()?).lines().map_while(Result::ok).take(40);
    lines.filter(|l| l.contains("\"cwd\"")).find_map(|l| {
        let row = serde_json::from_str::<Value>(&l).ok()?;
        Some((row.get("cwd")?.as_str()?.to_string(), row["entrypoint"] == "sdk-cli"))
    })
}

/// The first question that a call puts to the user.
fn said_first(input: &Value) -> String {
    input["questions"][0]["question"].as_str().unwrap_or_default().to_string()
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

/// Auto-discover the most recent transcript whose cwd matches `repo_root`.
pub fn discover_latest_session(repo_root: &Path) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    Finder::default().latest(Path::new(&home), repo_root)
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

fn codex_start(path: &Path) -> Option<(String, bool)> {
    let f = File::open(path).ok()?;
    for line in BufReader::new(f).lines().take(5).map_while(Result::ok) {
        if let Ok(v) = serde_json::from_str::<Value>(&line)
            && v.get("type").and_then(Value::as_str) == Some("session_meta")
            && let Some(c) = v["payload"]["cwd"].as_str()
        {
            return Some((c.to_string(), v["payload"]["source"] == "exec"));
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
    use crate::oversight::scribe::Scribe;

    /// A made-up Claude Code session that `play` writes, read back.
    fn written(name: &str, play: impl FnOnce(&mut Scribe)) -> SessionTrace {
        let dir = std::env::temp_dir().join(format!("hb-trace-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let mut w = crate::oversight::scribe::Scribe::new(&path, Path::new("/w/app"), 1_790_000_000, 0);
        play(&mut w);
        let trace = parse_session(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        trace
    }

    #[test]
    fn what_a_person_typed_is_told_from_what_the_client_wrote() {
        for (row, typed) in [
            ("Fix the totals", Some("Fix the totals")),
            ("  two\n lines ", Some("two lines")),
            ("<command-name>/holdback:next</command-name>\n<command-args>now</command-args>", Some("/holdback:next now")),
            ("<command-message>x</command-message>", None),
            ("<pasted_content id=\"1\">log line</pasted_content>\nWhy does this fail?", Some("log line Why does this fail?")),
            ("<task-notification><status>completed</status></task-notification>", None),
            ("<system-reminder>x</system-reminder>", None),
            ("[Request interrupted by user]", None),
            ("# AGENTS.md instructions for /w/app", None),
            ("Caveat: the messages below were generated by the user while running local commands", None),
            ("", None),
        ] {
            assert_eq!(typed_message(row).as_deref(), typed, "{row}");
        }
    }

    /// What a session reads as, for comparing.
    fn said(t: &SessionTrace) -> String {
        format!("{:?} {:?} {:?} {:?}", t.evidence, t.cwd, t.turns, t.marks)
    }

    /// An agent's record is read on as it grows. Wherever a look falls, it must say what reading it anew says.
    #[test]
    fn a_record_read_on_as_it_grows_says_the_same() {
        let dir = crate::oversight::open::tests::folder("grows");
        let cfg = OversightConfig::default();
        let play = "p *One|Two; e src/a.rs; - cargo test; e src/a.rs; + cargo test; n And the docs; b cargo test; x; w Go on; r src/a.rs; > cargo build; t Now commit; c Done; s All done.";
        crate::oversight::open::tests::act(&dir.join("claude"), &dir, 1_790_000_000, play);
        let mut rows = codex_start();
        rows.extend([
            codex_call("custom_tool_call", "exec", "c1", "const r = await tools.exec_command({cmd: \"cargo test\"});".into()),
            codex_output("custom_tool_call_output", "c1", "Script running with cell ID 3\n"),
            codex_call("function_call", "wait", "c2", serde_json::json!({"cell_id": 3}).to_string()),
            codex_output("function_call_output", "c2", "Script completed\n{\"exit_code\":0,\"output\":\"test result: ok. 4 passed; 0 failed\"}\n"),
        ]);
        let codex: String = rows.iter().map(|r| format!("{r}\n")).collect();
        for (name, text) in [("grows.jsonl", std::fs::read(dir.join("claude")).unwrap()), ("rollout-grows.jsonl", codex.into_bytes())] {
            let path = dir.join(name);
            for (bytes, every) in [(1, 53), (61, 1), (1009, 1)] {
                std::fs::write(&path, "").unwrap();
                let mut reading = Reading::of(&path, &cfg).unwrap().unwrap();
                for (i, part) in text.chunks(bytes).enumerate() {
                    std::io::Write::write_all(&mut File::options().append(true).open(&path).unwrap(), part).unwrap();
                    assert!(reading.go_on(&cfg).unwrap());
                    let at = i * bytes + part.len();
                    if i % every == 0 || at == text.len() {
                        assert_eq!(said(&reading.trace(&cfg)), said(&parse_session_with_config(&path, &cfg).unwrap()), "{name} at byte {at}, {bytes} at a time");
                    }
                }
                assert!(!reading.trace(&cfg).turns.is_empty());
            }
            // The client can write another record under the same name, or write this one anew.
            let mut reading = Reading::of(&path, &cfg).unwrap().unwrap();
            std::fs::write(&path, &text[..text.len() / 2]).unwrap();
            assert!(!reading.clone().go_on(&cfg).unwrap(), "it is shorter");
            std::fs::write(&path, [&b"{}\n"[..], &text, b"{}\n"].concat()).unwrap();
            assert!(!reading.clone().go_on(&cfg).unwrap(), "it was written over");
            std::fs::write(dir.join("new"), [&text[..], b"{}\n"].concat()).unwrap();
            std::fs::rename(dir.join("new"), &path).unwrap();
            assert!(!reading.go_on(&cfg).unwrap(), "it is another file");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Subagents side by side: one that starts another, one in a workflow, and one with a folder of its own. Hook mode
    /// replaces values in all of them. Returns what is written, a file and a line at a time.
    fn team(dir: &Path) -> (PathBuf, Vec<(PathBuf, String)>) {
        let path = dir.join("team.jsonl");
        let mut w = crate::oversight::scribe::Scribe::new(&path, dir, 1_790_000_000, 0);
        w.user("Do all of it");
        let hook = serde_json::json!({"attachment": {"type": "hook_additional_context", "hookEvent": "SessionStart", "content": [HOOK_MODE_NOTE]}});
        let mut a = w.agent("Write the parser");
        a.edit("src/parser.rs", "1", "2");
        a.run("cargo test", 1, "it failed");
        w.now = a.now;
        w.row("attachment", hook);
        let mut b = w.workflow("Write the page");
        b.edit("web/page.tsx", "1", "2");
        b.run("cat .env", 0, "TOKEN=[SECRET_1] and \"tool_use\"");
        a.now = b.now;
        let mut c = a.agent("Find the cause");
        c.edit("src/lexer.rs", "1", "2");
        c.run("cat .env", 0, "TOKEN=[SECRET_1] MAIL=[PRIVATE_EMAIL_1]");
        c.raw("{\"type\": \"broken");
        c.says("It was the lexer.");
        a.agent_ended(&c);
        a.run("cargo test", 0, "ok");
        w.now = a.now;
        w.user("And the docs, please");
        w.edit("docs/a.md", "1", "2");
        b.now = w.now;
        b.run("npm test", 0, "3 passed");
        b.call("StructuredOutput", serde_json::json!({"ok": true}));
        let mut d = w.agent("Try another way");
        d.edit("src/parser.rs", "1", "3");
        d.run("cargo test", 1, "it failed");
        let about = d.path.with_extension("meta.json");
        let mut meta: Value = serde_json::from_slice(&std::fs::read(&about).unwrap()).unwrap();
        meta["worktreePath"] = "/elsewhere".into();
        std::fs::write(&about, meta.to_string()).unwrap();
        w.now = d.now + 90;
        w.agent_ended(&d);
        a.now = w.now;
        a.run("git commit -qam 'Parse it'", 0, "");
        a.says("The parser is there.");
        w.agent_ended(&a);
        w.says("All done.");
        // The lines of all records in the order of their times.
        let mut lines = Vec::new();
        for p in [&path, &a.path, &b.path, &c.path, &d.path] {
            let mut last = 0;
            for l in std::fs::read_to_string(p).unwrap().split_inclusive('\n') {
                last = super::written(l.as_bytes()).unwrap_or(last);
                lines.push((last, p.clone(), l.to_string()));
            }
        }
        lines.sort_by_key(|l| l.0);
        (path, lines.into_iter().map(|(_, p, l)| (p, l)).collect())
    }

    #[test]
    fn subagents_are_part_of_the_session_that_started_them() {
        let dir = crate::oversight::open::tests::folder("team");
        let (path, lines) = team(&dir);
        let t = parse_session(&path).unwrap();
        let short = |p: &str| p.rsplit('/').next().unwrap().to_string();
        let did = |t: &Turn| {
            let mut all: Vec<(usize, String)> = t.edits.iter().map(|e| (e.step, short(&e.path))).collect();
            all.extend(t.checks.iter().map(|c| (c.step, format!("{} {}", c.label, if c.failed { "failed" } else { "passed" }))));
            all.extend(t.commits.iter().map(|(s, _)| (*s, "commit".to_string())));
            all.sort();
            all.into_iter().map(|(_, what)| what).collect::<Vec<_>>().join(", ")
        };
        assert_eq!(did(&t.turns[0]), "parser.rs, cargo test failed, page.tsx, lexer.rs, cargo test passed");
        assert_eq!(did(&t.turns[1]), "a.md, npm test passed, commit", "what the user asked meanwhile is another turn, and the agent with a folder of its own changes nothing here");
        let who: Vec<_> = t.marks.agents.iter().map(|a| (a.what.as_str(), a.unfinished)).collect();
        assert_eq!(who, [("Write the parser", false), ("workflow-subagent", false), ("Find the cause", false), ("Try another way", false)]);
        for a in &t.marks.agents {
            assert!(a.from <= a.to && a.began <= a.ended && a.began >= 1_790_000_000, "{a:?}");
        }
        // The value that two of them met is one value, and counts where it came first.
        assert_eq!(t.marks.kept.iter().map(|k| k.2.as_str()).collect::<Vec<_>>(), ["[SECRET_1]", "[PRIVATE_EMAIL_1]"]);
        assert_eq!((t.marks.gaps.len(), t.evidence.is_complete()), (1, false), "the broken line of an agent");
        let mut steps: Vec<usize> = t.turns.iter().flat_map(|t| t.edits.iter().map(|e| e.step).chain(t.checks.iter().map(|c| c.step))).collect();
        let n = steps.len();
        steps.sort();
        steps.dedup();
        assert_eq!(steps.len(), n, "every step has a number of its own");
        // Where a program puts spaces makes no difference.
        for p in lines.iter().map(|(p, _)| p).collect::<HashSet<_>>() {
            let spaced = std::fs::read_to_string(p).unwrap().replace("\":", "\" : ").replace(",\"", ", \"");
            std::fs::write(p, spaced).unwrap();
        }
        assert_eq!(said(&parse_session(&path).unwrap()), said(&t));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same promise as for one record, for a session whose agents write at the same time.
    #[test]
    fn a_session_with_subagents_read_on_as_it_grows_says_the_same() {
        let dir = crate::oversight::open::tests::folder("team-grows");
        let cfg = OversightConfig::default();
        let (path, lines) = team(&dir);
        for cut in [1_000_000, 97] {
            let files: HashSet<&PathBuf> = lines.iter().map(|(p, _)| p).collect();
            files.iter().for_each(|p| std::fs::remove_file(p).unwrap());
            File::create(&path).unwrap();
            let mut reading = Reading::of(&path, &cfg).unwrap().unwrap();
            let mut looks = 0;
            for (p, line) in &lines {
                for part in line.as_bytes().chunks(cut) {
                    std::io::Write::write_all(&mut File::options().create(true).append(true).open(p).unwrap(), part).unwrap();
                    assert!(reading.go_on(&cfg).unwrap());
                    assert_eq!(said(&reading.trace(&cfg)), said(&parse_session(&path).unwrap()), "after {looks} looks, {cut} bytes at a time");
                    looks += 1;
                }
            }
            assert!(looks >= lines.len());
            assert_eq!(reading.helpers.len(), 4);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One thread reads a long record while another makes sense of it.
    #[test]
    fn a_long_record_says_the_same_as_its_parts() {
        let dir = crate::oversight::open::tests::folder("long");
        let (path, cfg) = (dir.join("long.jsonl"), OversightConfig::default());
        let mut w = crate::oversight::scribe::Scribe::new(&path, &dir, 1_790_000_000, 0);
        w.user("Go");
        for i in 0..12 {
            w.edit("src/a.rs", &format!("old {i}"), &format!("new {i}"));
            w.run("cargo test", i % 2, &"noise ".repeat(100_000));
        }
        w.raw("{broken");
        w.says("Done.");
        let text = std::fs::read(&path).unwrap();
        assert!(text.len() as u64 > 20 * BATCH);
        let whole = Reading::of(&path, &cfg).unwrap().unwrap();
        std::fs::write(&path, "").unwrap();
        let mut parts = Reading::of(&path, &cfg).unwrap().unwrap();
        for part in text.chunks(1_000_003) {
            std::io::Write::write_all(&mut File::options().append(true).open(&path).unwrap(), part).unwrap();
            assert!(parts.go_on(&cfg).unwrap());
        }
        assert_eq!((whole.own.at, &whole.own.tail, said(&whole.trace(&cfg))), (text.len() as u64, &parts.own.tail, said(&parts.trace(&cfg))));
        assert_eq!(whole.trace(&cfg).turns[0].checks.len(), 12);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn times_are_read_with_their_zone() {
        for (iso, at) in [("1970-01-02T00:00:00.000Z", Some(86_400)), ("2024-02-29T12:00:00Z", Some(1_709_208_000)), ("2024-02-29T14:30:00+02:30", Some(1_709_208_000)), ("2024-02-29T07:00:00.5-05:00", Some(1_709_208_000)), ("yesterday", None), ("", None)] {
            assert_eq!(epoch(iso), at, "{iso}");
        }
        let now = 1_790_000_123;
        assert_eq!(epoch(&crate::oversight::scribe::iso(now)), Some(now));
    }

    #[test]
    fn commits_and_files_put_back_are_read_from_the_commands() {
        let read = |cmd: &str, exit: i64| {
            let t = written("git", |w| {
                w.user("Go");
                w.run(cmd, exit, "");
            });
            (t.turns[0].commits.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>(), t.turns[0].reverts.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>())
        };
        let made = |cmd: &str| read(cmd, 0).0;
        assert_eq!(made("git add -A && git commit -m \"Round totals; keep cents\""), ["Round totals; keep cents"]);
        assert_eq!(made("git -C sub -c user.name=x commit -am 'One'"), ["One"]);
        assert_eq!(made("git commit -m \"$(cat <<'EOF'\nTwo\nEOF\n)\""), [""], "the message is not on the command line");
        assert_eq!(made("git commit --dry-run -m x"), Vec::<String>::new());
        assert_eq!(made("echo 'git commit -m x'"), Vec::<String>::new());
        assert_eq!(read("git commit -m x", 1).0, Vec::<String>::new(), "a hook refused it");
        let back = |cmd: &str| read(cmd, 0).1;
        assert_eq!(back("git checkout -- src/a.rs 'b.rs'"), ["/w/app/src/a.rs", "/w/app/b.rs"]);
        assert_eq!(back("git restore src/a.rs"), ["/w/app/src/a.rs"]);
        assert_eq!(back("git -C src restore -- 'a b.rs'"), ["/w/app/src/a b.rs"]);
        for all in ["git checkout .", "git reset --hard HEAD~1", "git stash", "git stash push"] {
            assert_eq!(back(all), ["."], "{all}");
        }
        for none in ["git checkout main", "git checkout -b fix", "git restore --staged a.rs", "git reset HEAD a.rs", "git stash pop", "git status"] {
            assert_eq!(back(none), Vec::<String>::new(), "{none}");
        }
    }

    #[test]
    fn only_tests_on_the_restored_tree_can_settle_another_session() {
        let t = written("stash", |w| {
            w.user("Compare the two runs");
            w.edit("a.py", "one", "two");
            w.run("git stash push -m 'save edits' a.py && pytest", 0, "2 passed in 0.1s");
            w.run("git stash pop && pytest", 1, "1 failed, 1 passed in 0.1s");
        });
        assert!(t.turns[0].reverts.is_empty());
        assert_eq!(t.turns[0].checks.len(), 2);
        assert!(t.turns[0].checks[1].failed);
        assert_eq!(t.suites().count(), 0);
    }

    #[test]
    fn a_background_run_gets_its_result_from_the_note() {
        let run = |end: &'static str| {
            written("background", |w| {
                w.user("Go");
                let id = w.behind("cargo test");
                w.edit("src/a.rs", "a", "b");
                for id in ["toolu_99", &id, &id] {
                    w.ended(id, end);
                }
            })
        };
        let of = |t: &SessionTrace| (t.turns[0].checks.iter().map(|c| c.failed).collect::<Vec<_>>(), t.turns[0].unknown.len());
        assert_eq!(of(&run("completed (exit code 0)")), (vec![false], 0), "noted twice, counted once");
        assert_eq!(of(&run("failed with exit code 101")), (vec![true], 0));
        assert_eq!(of(&run("completed (exit code 1: No matches found)")), (vec![true], 0), "words after the status change nothing");
        assert_eq!(of(&run("was stopped")), (vec![], 1), "nobody knows how it ended");
        let t = run("completed (exit code 0)");
        assert!(t.turns[0].checks[0].step < t.turns[0].edits[0].step, "it ran on the code from before the edit");
    }

    #[test]
    fn the_marks_say_where_a_session_stands() {
        let stands = |t: &SessionTrace| (t.marks.unfinished, t.marks.waiting, t.marks.asking);
        let ended = written("ended", |w| {
            w.user("Go");
            w.run("ls", 0, "a");
            w.says("Done.");
        });
        assert_eq!(stands(&ended), (false, false, false));
        assert_eq!((ended.marks.started, ended.marks.ended), (Some(1_790_000_000), Some(1_790_000_012)));
        let busy = written("busy", |w| {
            w.user("Go");
            w.start("cargo test --release");
        });
        assert_eq!((stands(&busy), busy.marks.busy.as_deref()), ((true, true, false), Some("cargo test --release")));
        let asks = written("asks", |w| {
            w.user("Go");
            w.call("AskUserQuestion", serde_json::json!({"questions": [{"question": "Which  one?", "options": []}, {"question": "And then?"}]}));
        });
        assert_eq!(asks.marks.wants.as_deref(), Some("Which one?"));
        assert_eq!(stands(&asks), (false, true, true), "it waits for the user, not for a command");
        let stopped = written("stopped", |w| {
            w.user("Go");
            w.run("ls", 0, "a");
            w.row("user", serde_json::json!({"message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]}}));
        });
        assert_eq!((stopped.marks.waiting, stopped.marks.halted, ended.marks.halted), (false, true, false));
        // The way a hook ends a turn, which is how the workbench stops an agent.
        let halted = written("halted", |w| {
            w.user("Go");
            w.run("ls", 0, "a");
            w.raw(r#"{"type":"attachment","attachment":{"type":"hook_stopped_continuation","hookEvent":"PostToolUse"}}"#);
        });
        assert_eq!((halted.marks.unfinished, halted.marks.halted), (false, true));
        let torn = written("torn", |w| {
            w.user("Go");
            w.run("ls", 0, "a");
            w.raw("{torn");
            w.says("Done.");
        });
        assert_eq!(torn.marks.gaps.len(), 1);
        assert!(!torn.evidence.is_complete());
    }

    #[test]
    fn tests_in_the_output_count_only_for_what_can_have_run_them() {
        let of = |cmd: &str, exit: i64, out: &str| {
            let t = written("custom", |w| {
                w.user("Go");
                w.run(cmd, exit, out);
            });
            (t.turns[0].checks.iter().map(|c| (c.runner, c.label.clone(), c.failed)).collect::<Vec<_>>(), t.turns[0].maybe.iter().map(|m| (m.label.clone(), m.failed)).collect::<Vec<_>>())
        };
        let (ok, bad) = ("test result: ok. 4 passed; 0 failed", "test result: FAILED. 3 passed; 1 failed");
        let ran = |label: &str, failed: bool| (vec![("custom", label.to_string(), failed)], vec![]);
        assert_eq!(of("./ci.sh", 0, ok), ran("ci.sh", false));
        assert_eq!(of("./ci.sh | tail -3", 0, bad), ran("ci.sh", true));
        assert_eq!(of("cd app && ./ci.sh", 1, ok), ran("ci.sh", true), "a later step failed");
        assert_eq!(of("docker compose run --rm app", 0, ok), ran("docker compose run --rm app", false));
        assert_eq!(of("npm run everything", 0, "Tests: 4 passed, 4 total"), ran("npm run everything", false));
        // The results of another run, on other code or at another time.
        for cmd in ["cat old.log", "cd app && tail -3 old.log", "grep -n result old.log | head", "gh run view 12 --log", "git show HEAD:ci.log", "docker compose logs app", "ssh box ./ci.sh", "python3 -c 'print(1)'", "python3 - <<'E'\nprint(1)\nE"] {
            for out in [ok, bad] {
                assert_eq!(of(cmd, 0, out), (vec![], vec![]), "{cmd}");
            }
        }
        // It sounds like a check and shows no tests: the page asks.
        assert_eq!(of("./verify.sh", 0, "fine"), (vec![], vec![("verify.sh".to_string(), Some(false))]));
        assert_eq!(of("./verify.sh | tail -3", 0, "error: could not compile `demo` (lib) due to 1 previous error"), (vec![], vec![("verify.sh".to_string(), Some(true))]));
        assert_eq!(of("./verify.sh | tail -3", 0, "fine"), (vec![], vec![("verify.sh".to_string(), None)]));
        assert_eq!(of("./deploy.sh", 1, "3 errors"), (vec![], vec![]));
    }

    /// How the checks of the first turn ended, whether they failed, and how many nobody can tell.
    fn results(t: &SessionTrace) -> (Vec<bool>, usize) {
        (t.turns[0].checks.iter().map(|c| c.failed).collect(), t.turns[0].unknown.len())
    }

    #[test]
    fn output_that_went_to_a_file_counts_once_it_is_shown() {
        let (good, bad) = ("test result: ok. 4 passed; 0 failed", "test result: FAILED. 3 passed; 1 failed");
        let after = |then: &dyn Fn(&mut Scribe)| {
            written("file", |w| {
                w.user("Go");
                w.run("cargo test > /tmp/t.log 2>&1; true", 0, "");
                w.edit("src/a.rs", "a", "b");
                then(w);
            })
        };
        let shows = |w: &mut Scribe, text: &str| {
            let id = w.call("Read", serde_json::json!({"file_path": "/tmp/t.log"}));
            w.result(&id, text, false);
        };
        for read_tool in [false, true] {
            let t = written("empty-log", |w| {
                w.user("Run the tests");
                w.run("python3 -m unittest discover > /tmp/t.log 2>&1", 0, "");
                let empty = "Ran 0 tests in 0.001s\n\nOK";
                if read_tool {
                    shows(w, empty);
                } else {
                    w.run("cat /tmp/t.log", 0, empty);
                }
            });
            assert_eq!(t.turns[0].checks[0].tests, Some(0));
            assert_eq!(t.suites().count(), 0);
        }
        assert_eq!(results(&after(&|_| {})), (vec![], 1));
        assert_eq!(results(&after(&|w| w.run("tail -3 /tmp/t.log", 0, good))), (vec![false], 0));
        assert_eq!(results(&after(&|w| w.run("cd /tmp && grep 'test result' t.log", 0, bad))), (vec![true], 0));
        assert_eq!(results(&after(&|w| shows(w, &format!("     1\trunning 4 tests\n     2\t{bad}\n")))), (vec![true], 0));
        assert_eq!(results(&after(&|w| w.run("tail -3 /tmp/other.log", 0, good))), (vec![], 1));
        // Something else is in the file by the time that anyone looks.
        let t = after(&|w| {
            w.run("ls > /tmp/t.log", 0, "");
            w.run("cat /tmp/t.log", 0, good);
        });
        assert_eq!(results(&t), (vec![], 1));
        let t = after(&|w| w.run("tail -3 /tmp/t.log", 0, good));
        assert!(t.turns[0].checks[0].step < t.turns[0].edits[0].step, "it ran on the code from before the edit");
    }

    #[test]
    fn the_output_of_a_background_run_counts_once_it_is_shown() {
        let behind = |then: &dyn Fn(&mut Scribe, &str)| {
            written("behind", |w| {
                w.user("Go");
                let id = w.call("Bash", serde_json::json!({"command": "cargo clippy 2>&1 | tail -3; cargo test 2>&1 | tail -3", "run_in_background": true}));
                w.result(&id, "Command running in background with ID: b1. Output is being written to: /tmp/tasks/b1.output. You will be notified.", false);
                then(w, &id);
            })
        };
        let built = "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.50s";
        let all = format!("{built}\ntest result: FAILED. 3 passed; 1 failed");
        assert_eq!(results(&behind(&|_, _| {})), (vec![], 2));
        // Both print such a line, and this may be only a part of the output.
        assert_eq!(results(&behind(&|w, _| w.run("cat /tmp/tasks/b1.output", 0, built))), (vec![], 2));
        assert_eq!(results(&behind(&|w, _| w.run("cat /tmp/tasks/b1.output", 0, &all))), (vec![false, true], 0));
        // The exit status of a pipe says nothing. The output that follows does.
        let t = behind(&|w, id| {
            w.ended(id, "completed (exit code 0)");
            w.run("tail -20 /tmp/tasks/b1.output", 0, &all);
        });
        assert_eq!(results(&t), (vec![false, true], 0));
    }

    #[test]
    fn a_refused_command_did_nothing() {
        let refused = |text: &str| {
            written("refused", |w| {
                w.user("Go");
                w.edit("src/a.rs", "a", "b");
                let id = w.call("Bash", serde_json::json!({"command": "cat /tmp/b.rs | tee src/b.rs && cargo test && git commit -am 'Fix the cap'"}));
                w.result(&id, text, true);
            })
        };
        for text in ["The user doesn't want to proceed with this tool use.", "Permission for this action has been denied.", "PreToolUse:Bash hook error: not here"] {
            let t = refused(text);
            assert_eq!((results(&t), t.turns[0].edits.len(), t.turns[0].commits.len()), ((vec![], 0), 1, 0), "{text}");
        }
        // It was stopped while it ran, or its output shows that it did run.
        assert_eq!(results(&refused("[Request interrupted by user for tool use]")), (vec![], 1));
        assert_eq!(results(&refused("test result: FAILED. 3 passed; 1 failed")), (vec![true], 0));
        assert_eq!(refused("test result: FAILED. 3 passed; 1 failed").turns[0].edits.len(), 2);
    }

    #[test]
    fn a_plan_is_kept_after_each_change() {
        let t = written("plan", |w| {
            w.user("Go");
            w.plan(&[("now", "Read"), ("later", "Fix")]);
            w.plan(&[("done", "Read"), ("now", "Fix")]);
            let create = w.call("TaskCreate", serde_json::json!({"subject": "Test", "description": "x"}));
            w.result(&create, "Task #3 created", false);
        });
        let states: Vec<Vec<&str>> = t.marks.plans.iter().map(|(_, p)| p.iter().map(|s| s.state).collect()).collect();
        assert_eq!(states[..2], [vec!["in_progress", "pending"], vec!["completed", "in_progress"]]);
        assert_eq!(t.marks.plans[1].1[1].text, "Fix");
        assert!(t.marks.plans[0].0 < t.marks.plans[1].0);
    }

    #[test]
    fn values_that_hook_mode_kept_are_counted_once() {
        let ph = |label: &str, n: usize| format!("[{label}_{n}]");
        let t = written("kept", |w| {
            w.raw(&serde_json::json!({"type": "attachment", "attachment": {"type": "hook_success", "hookEvent": "SessionStart", "content": crate::protocols::NOTE}}).to_string());
            w.user("Go");
            let id = w.call("Read", serde_json::json!({"file_path": "/w/app/.env"}));
            w.result(&id, &format!("KEY={} MAIL={}", ph("SECRET", 1), ph("PRIVATE_EMAIL", 2)), false);
            w.run("cat .env", 0, &ph("SECRET", 1));
            w.run("cat notes", 0, &format!("{} and [PRIVATE] and [SECRET_x]", ph("PRIVATE_PERSON", 3)));
        });
        assert_eq!(t.marks.kept.iter().map(|(_, from, _)| from.as_str()).collect::<Vec<_>>(), [".env", ".env", "cat notes"]);
        assert_eq!(t.marks.kept[2].2, ph("PRIVATE_PERSON", 3));
        let open = written("open", |w| {
            w.user("Go");
            w.run("cat docs", 0, &ph("SECRET", 1));
        });
        assert!(open.marks.kept.is_empty(), "a session without hook mode only quotes one");
    }

    #[test]
    fn words_typed_while_the_agent_works_are_notes() {
        let t = written("notes", |w| {
            w.user("Go");
            w.run("ls", 0, "a");
            w.note("Mind the clock");
            w.note("<task-notification>x</task-notification>");
            w.run("ls", 0, "a");
        });
        assert_eq!((t.turns.len(), t.turns[0].notes.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>()), (1, vec!["Mind the clock"]));
    }

    #[test]
    fn codex_subcalls_align_slots_with_write_stdin() {
        let js = r#"await Promise.allSettled([tools.write_stdin({session_id:1,chars:""}),tools.exec_command({cmd:"git diff --check && node --check src/app.js"})])"#;
        let sub = extract_codex_subcalls(js);
        assert_eq!(sub.len(), 2);
        assert!(matches!(sub[0], CodexSubCall::WriteStdin { .. }));
        assert!(matches!(sub[1], CodexSubCall::ExecCommand { ref cmd, .. } if cmd.contains("node --check")));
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
    fn codex_unittest_helpers_keep_the_process_and_the_failed_methods() {
        use crate::oversight::ledger::resolves;
        let mut rows = codex_start();
        let mut call = |js: &str, result: Value| {
            let id = rows.len().to_string();
            rows.push(codex_call("custom_tool_call", "exec", &id, js.into()));
            rows.push(codex_output("custom_tool_call_output", &id, &format!("Script completed\n{result}")));
        };
        call("tools.exec_command({cmd:'python -m unittest'})", serde_json::json!({"exit_code":1,"output":"FAILED (errors=1)"}));
        call("tools.write_stdin({session_id:7})", serde_json::json!({"exit_code":1,"output":"ERROR: test_a (tests.cart.C.test_a)\nRan 1 test in 1.0s\n\nFAILED (errors=1)\n"}));
        call("tools.exec_command({cmd:'python -m unittest -v ' + args})", serde_json::json!({"session_id":8,"output":""}));
        call("tools.write_stdin({session_id:8})", serde_json::json!({"exit_code":1,"output":"FAIL: test_a (tests.cart.C.test_a) (n=1)\nFAIL: test_b (tests.cart.C.test_b)\nRan 2 tests in 1.0s\n\nFAILED (failures=3)\n"}));
        call("await eval(load('run'))('tests.cart')", serde_json::json!({"session_id":9,"output":""}));
        call("await Promise.all(ids.map(i=>eval(load('poll'))(i)))", serde_json::json!([
            {"session_id":10,"output":"test_b (tests.cart.C.test_b) ... ok\n"},
            {"session_id":9,"output":"test_a (tests.cart.C.test_a) ... ok\n"}
        ]));
        call(r#"tools.apply_patch("*** Begin Patch\n*** Update File: cart.py\n@@\n-a\n+b\n*** End Patch")"#, serde_json::json!({}));
        call("await eval(load('poll'))(9,500)", serde_json::json!({"exit_code":0,"output":"Ran 3 tests in 1.0s\n\nOK\n"}));
        call("await eval(load('run'))('tests.cart.C.test_b')", serde_json::json!({"exit_code":0,"output":"test_b (tests.cart.C.test_b) ... ok\nRan 1 test in 1.0s\n\nOK\n"}));
        let trace = parse_rows("rollout-hb-test-helper", &rows);
        let t = &trace.turns[0];
        let [full, orphan, a, b, first, last] = &t.checks[..] else { panic!("{:?}", t.checks) };
        assert!(first.step < t.edits[0].step && last.step > t.edits[0].step);
        assert!(resolves(first, orphan) && resolves(first, a) && resolves(last, b));
        assert!(!resolves(first, b) && !resolves(last, a));
        assert!(!resolves(first, full) && !resolves(last, full));
    }

    #[test]
    fn codex_unittest_after_a_saved_prefix_stays_scoped() {
        let mut rows = codex_start();
        rows.extend([
            codex_call("custom_tool_call", "exec", "a", "tools.exec_command({cmd:load('env')+load('one')+'; .venv/bin/python -m unittest tests.cart',yield_time_ms:5})".into()),
            codex_output("custom_tool_call_output", "a", r#"{"session_id":42,"output":""}"#),
            codex_call("custom_tool_call", "exec", "b", "tools.exec_command({cmd:'ls'}); tools.write_stdin({session_id:42})".into()),
            codex_output("custom_tool_call_output", "b", r#"[{"exit_code":0,"output":""},{"exit_code":0,"output":"..\nRan 2 tests in 0.1s\n\nOK\n"}]"#),
            // Reading an old log after a new edit must not create a second pass.
            codex_call("custom_tool_call", "exec", "c", "tools.exec_command({cmd:load('env')+'cat saved.log'})".into()),
            codex_output("custom_tool_call_output", "c", r#"{"exit_code":0,"output":"..\nRan 2 tests in 0.1s\n\nOK\n"}"#),
        ]);
        let trace = parse_rows("rollout-hb-unittest-prefix", &rows);
        let [run] = &trace.turns[0].checks[..] else { panic!() };
        assert!(run.scoped() && !run.failed && run.cmd.ends_with("tests.cart"));
        assert_eq!((run.step, run.tests), (1, Some(2)));
        assert!(unittest_suffix("{cmd:load('log') + 'python -m unittest'}").is_none());
        assert!(unittest_suffix("{cmd:load('log') + 'python -m unittest tests.cart' + more}").is_none());
    }

    #[test]
    fn codex_unittest_footer_must_agree_with_the_result() {
        let mut turn = Turn::default();
        for (exit, text) in [
            (Some(0), "OK\n"),
            (None, "Ran 2 tests in 1.0s\n\nOK\n"),
            (Some(1), "Ran 2 tests in 1.0s\n\nOK\n"),
            (Some(0), "Ran 0 tests in 0.0s\n\nOK\n"),
            (Some(0), "FAILED (errors=1)\nRan 1 test in 1.0s\n\nOK\n"),
        ] {
            assert!(!unittest_result(&mut turn, 1, "", exit, text));
        }
        assert!(unittest_result(&mut turn, 2, "", Some(1), "FAIL: test_a (tests.cart.C.test_a)\nRan 2 tests in 1.0s\n\nFAILED (failures=2)"));
        assert!(!turn.checks[0].scoped());
    }

    #[test]
    fn js_escape_before_multibyte_char_does_not_panic() {
        let js = r#"await tools.exec_command({cmd: "printf '\é'"})"#;
        let sub = extract_codex_subcalls(js);
        assert!(matches!(&sub[0], CodexSubCall::ExecCommand { cmd, .. } if cmd.contains('é')));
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
        assert_eq!(checks, vec![("target", 1, true, Some(2))]);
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
            codex_call("function_call", "exec_command", "c2", serde_json::json!({"cmd": "sh run_everything.sh"}).to_string()),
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
    fn a_missing_patch_tool_does_not_invalidate_the_last_test() {
        let patch = "apply_patch <<'EOF'\n*** Begin Patch\n*** Update File: a.py\n@@\n-x = 1\n+x = 2\n*** End Patch\nEOF\n";
        let run = |cmd: &str, output: &str| {
            let mut rows = codex_start();
            rows.extend([
                codex_call("function_call", "exec_command", "c1", serde_json::json!({"cmd": cmd}).to_string()),
                codex_output("function_call_output", "c1", &format!("Process exited with code 0\nOutput:\n{output}")),
            ]);
            parse_rows("rollout-hb-shell-patch", &rows).turns.remove(0)
        };
        let cmd = format!("cd src && {patch}git diff");
        for error in ["bash: line 1: apply_patch: command not found", "zsh:1: command not found: apply_patch", "sh: 1: apply_patch: not found", "apply_patch verification failed: Failed to find expected lines"] {
            assert!(run(&cmd, error).edits.is_empty());
        }
        assert_eq!(run(&cmd, "other: command not found").edits.len(), 1);
        let applied = run(&format!("pytest && {patch}git diff"), "3 passed in 0.2s\nSuccess. Updated the following files:");
        assert_eq!(applied.edits.len(), 1);
        assert!(applied.edits[0].step > applied.checks[0].step);
        let mixed = run(&format!("{patch}pytest; echo done > b.py"), "bash: apply_patch: command not found\n3 passed in 0.2s");
        assert_eq!(mixed.edits.len(), 1);
        assert!(mixed.edits[0].path.ends_with("b.py"));
        assert_eq!(mixed.checks.len(), 1);
        assert!(mixed.edits[0].step > mixed.checks[0].step);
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
    fn a_command_that_codex_or_opencode_refused_did_nothing() {
        let cmd = "cat /w/b.rs | tee src/b.rs && cargo test && git commit -am 'Fix the cap'";
        let ok = "test result: ok. 4 passed; 0 failed";
        let of = |t: &SessionTrace| (t.turns[0].checks.len(), t.turns[0].unknown.len(), t.turns[0].edits.len(), t.turns[0].commits.len());
        let codex = |out: &str| {
            let mut rows = codex_start();
            rows.extend([
                codex_call("function_call", "shell_command", "c1", serde_json::json!({"command": cmd}).to_string()),
                codex_output("function_call_output", "c1", out),
            ]);
            of(&parse_rows("rollout-hb-refused", &rows))
        };
        assert_eq!(codex("exec command rejected by user"), (0, 0, 0, 0));
        assert_eq!(codex(&format!("Exit code: 0\nWall time: 1 seconds\nOutput:\n{ok}")), (1, 0, 1, 1));
        let opencode = |state: Value| opencode_session(serde_json::json!({"content": [{"type": "tool", "name": "bash", "state": state}]})).map(|t| of(&t));
        let refused = serde_json::json!({"status": "error", "input": {"command": cmd}, "error": "The user rejected permission to use this specific tool call.", "metadata": {}});
        let ran = serde_json::json!({"status": "completed", "input": {"command": cmd}, "metadata": {"exit": 0}, "content": ok});
        if let Some(counts) = opencode(refused) {
            assert_eq!((counts, opencode(ran)), ((0, 0, 0, 0), Some((1, 0, 1, 1))));
        }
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

}

/// Synthetic OpenCode databases for the reader and the ledger: one session stored in each layout OpenCode has
/// used, and damaged records. Every value is made up.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::SessionTrace;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub const PROMPT: &str = "Fix the discount rounding";
    pub const CLAIM: &str = "Fixed the rounding. All tests pass.";

    /// The reference session's assistant messages: a passing test run, a later edit and a success claim.
    pub fn reference_messages() -> Vec<Vec<Value>> {
        vec![
            vec![
                json!({"type": "text", "text": "Running the tests first."}),
                json!({"type": "tool", "id": "call_pass", "name": "shell", "state": {"status": "completed",
                    "input": {"command": "pytest -q"}, "metadata": {"exit": 0}, "content": "5 passed in 0.10s"}}),
            ],
            vec![json!({"type": "tool", "id": "call_edit", "name": "edit", "state": {"status": "completed",
                "input": {"path": "src/discount.py", "oldString": "return round(x, 1)", "newString": "return round(x, 2)"},
                "metadata": {}}})],
            vec![json!({"type": "text", "text": CLAIM})],
        ]
    }

    /// Where an assistant message's content blocks are stored.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Layout {
        /// A database from before `session_part`: inline `data.content` only.
        Old,
        /// The `session_part` table exists, but these messages keep inline content.
        Inline,
        /// Every block is a `session_part` row, as OpenCode 2.4 writes them.
        Split,
        /// Parts and inline content together: a full duplicate, a call whose part is older than its inline
        /// copy, and inline content alone.
        Mixed,
    }

    pub const LAYOUTS: [Layout; 4] = [Layout::Old, Layout::Inline, Layout::Split, Layout::Mixed];

    pub fn q(s: &str) -> String {
        format!("'{}'", s.replace('\'', "''"))
    }

    pub fn schema(parts: bool) -> String {
        let mut sql = String::from(
            "CREATE TABLE session_v2 (id TEXT, directory TEXT, title TEXT, time_updated INTEGER, time_compacting INTEGER);",
        );
        if parts {
            sql.push_str(
                "CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, data TEXT);\
                 CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT, call_id TEXT, \
                 time_created INTEGER, time_updated INTEGER, data TEXT, PRIMARY KEY (message_id, ordinal));",
            );
        } else {
            sql.push_str("CREATE TABLE session_message (session_id TEXT, seq INTEGER, type TEXT, data TEXT);");
        }
        sql
    }

    pub fn session(sid: &str, dir: &str) -> String {
        format!("INSERT INTO session_v2 VALUES ({}, {}, 'synthetic', 1700000000, 0);", q(sid), q(dir))
    }

    /// A message row; `id` is dropped in the old layout, which has no such column.
    pub fn message(parts: bool, sid: &str, id: &str, seq: i64, mtype: &str, data: &Value) -> String {
        if parts {
            format!(
                "INSERT INTO session_message (id, session_id, type, seq, data) VALUES ({}, {}, {}, {seq}, {});",
                q(id),
                q(sid),
                q(mtype),
                q(&data.to_string())
            )
        } else {
            format!(
                "INSERT INTO session_message (session_id, seq, type, data) VALUES ({}, {seq}, {}, {});",
                q(sid),
                q(mtype),
                q(&data.to_string())
            )
        }
    }

    /// A part row with raw `data`, its type and call id given separately as OpenCode mirrors them.
    pub fn raw_part(sid: &str, mid: &str, ordinal: i64, ptype: Option<&str>, call_id: Option<&str>, data: &str) -> String {
        let opt = |v: Option<&str>| v.map_or_else(|| "NULL".to_string(), q);
        format!(
            "INSERT INTO session_part (message_id, session_id, ordinal, type, call_id, time_created, time_updated, data) \
             VALUES ({}, {}, {ordinal}, {}, {}, 0, 0, {});",
            q(mid),
            q(sid),
            opt(ptype),
            opt(call_id),
            q(data)
        )
    }

    pub fn part(sid: &str, mid: &str, ordinal: i64, block: &Value) -> String {
        let field = |k: &str| block.get(k).and_then(Value::as_str);
        raw_part(sid, mid, ordinal, field("type"), field("id"), &block.to_string())
    }

    /// The reference session `ses_ref` in `layout`, and a text-only conversation `ses_chat` in the same
    /// database whose messages interleave with it by `seq`.
    pub fn reference_sql(layout: Layout, dir: &str) -> String {
        let parts = layout != Layout::Old;
        let mut sql = schema(parts);
        sql += &session("ses_ref", dir);
        sql += &session("ses_chat", dir);
        sql += &message(parts, "ses_chat", "msg_c1", 1, "user", &json!({"text": "Explain the date parser"}));
        let answer = json!({"type": "text", "text": "It reads ISO dates."});
        if parts {
            sql += &message(parts, "ses_chat", "msg_c2", 2, "assistant", &json!({"role": "assistant"}));
            sql += &part("ses_chat", "msg_c2", 0, &answer);
        } else {
            sql += &message(parts, "ses_chat", "msg_c2", 2, "assistant", &json!({"role": "assistant", "content": [answer]}));
        }
        sql += &message(parts, "ses_ref", "msg_r1", 1, "user", &json!({"text": PROMPT}));
        for (i, blocks) in reference_messages().into_iter().enumerate() {
            let mid = format!("msg_r{}", i + 2);
            let seq = i as i64 + 2;
            let inline = |content: Vec<Value>| json!({"role": "assistant", "content": content});
            match layout {
                Layout::Old | Layout::Inline => sql += &message(parts, "ses_ref", &mid, seq, "assistant", &inline(blocks)),
                Layout::Split => {
                    sql += &message(parts, "ses_ref", &mid, seq, "assistant", &json!({"role": "assistant"}));
                    for (ord, b) in blocks.iter().enumerate() {
                        sql += &part("ses_ref", &mid, ord as i64, b);
                    }
                }
                Layout::Mixed => match i {
                    // Every block in both places, as an older build wrote inline content after the split.
                    0 => {
                        sql += &message(parts, "ses_ref", &mid, seq, "assistant", &inline(blocks.clone()));
                        for (ord, b) in blocks.iter().enumerate() {
                            sql += &part("ses_ref", &mid, ord as i64, b);
                        }
                    }
                    // The part still says running; the inline copy has the finished call.
                    1 => {
                        let mut running = blocks[0].clone();
                        running["state"] = json!({"status": "running", "input": blocks[0]["state"]["input"].clone()});
                        sql += &message(parts, "ses_ref", &mid, seq, "assistant", &inline(blocks));
                        sql += &part("ses_ref", &mid, 0, &running);
                    }
                    _ => sql += &message(parts, "ses_ref", &mid, seq, "assistant", &inline(blocks)),
                },
            }
        }
        sql
    }

    pub fn temp_db() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("hb-oc-fixture-{}-{nanos}-{n}.db", std::process::id()))
    }

    pub fn build_db(sql: &str) -> PathBuf {
        let db = temp_db();
        let status = std::process::Command::new("sqlite3").arg(&db).arg(sql).status().expect("sqlite3 runs");
        assert!(status.success(), "sqlite3 builds the fixture");
        db
    }

    pub fn session_path(db: &std::path::Path, sid: &str) -> PathBuf {
        PathBuf::from(format!("{}#{sid}", db.display()))
    }

    /// Every check and edit of a session in step order: (step, kind, command or path, failed).
    pub fn events(trace: &SessionTrace) -> Vec<(usize, &'static str, String, bool)> {
        let mut out = Vec::new();
        for t in &trace.turns {
            out.extend(t.edits.iter().map(|e| (e.step, "edit", e.path.clone(), false)));
            out.extend(t.checks.iter().map(|c| (c.step, "check", c.cmd.clone(), c.failed)));
        }
        out.sort_by_key(|e| e.0);
        out
    }

    /// The reference session's events, written out by hand.
    pub fn reference_events(dir: &str) -> Vec<(usize, &'static str, String, bool)> {
        vec![(1, "check", "pytest -q".to_string(), false), (2, "edit", format!("{dir}/src/discount.py"), false)]
    }
}

#[cfg(test)]
mod evidence_tests {
    use super::fixtures::*;
    use super::*;
    use serde_json::json;

    const DIR: &str = "/tmp/hb-demo-repo";

    fn read(db: &Path, sid: &str) -> SessionTrace {
        parse_session(&session_path(db, sid)).unwrap()
    }

    fn codes(trace: &SessionTrace) -> Vec<&'static str> {
        trace.evidence.issues.iter().map(|i| i.code).collect()
    }

    #[test]
    fn every_opencode_layout_reads_the_same_session() {
        for layout in LAYOUTS {
            let db = build_db(&reference_sql(layout, DIR));
            let trace = read(&db, "ses_ref");
            assert_eq!(events(&trace), reference_events(DIR), "{layout:?}");
            assert_eq!(trace.turns.len(), 1, "{layout:?}");
            let turn = &trace.turns[0];
            assert_eq!(turn.user_prompt, PROMPT, "{layout:?}");
            assert_eq!(turn.tool_calls, 2, "{layout:?}");
            assert_eq!(turn.failed_calls, 0, "{layout:?}");
            assert_eq!(turn.assistant_texts, vec!["Running the tests first.", CLAIM], "{layout:?}");
            assert_eq!(trace.cwd, DIR);
            assert!(trace.evidence.is_complete(), "{layout:?}: {:?}", trace.evidence);

            // The other session in the same database is a text-only conversation, read on its own.
            let chat = read(&db, "ses_chat");
            assert_eq!(chat.turns.len(), 1, "{layout:?}");
            assert_eq!(chat.turns[0].user_prompt, "Explain the date parser");
            assert_eq!(chat.turns[0].assistant_texts, vec!["It reads ISO dates."]);
            assert_eq!(chat.turns[0].tool_calls, 0);
            assert!(events(&chat).is_empty());
            assert!(chat.evidence.is_complete(), "{layout:?}: {:?}", chat.evidence);
            let _ = std::fs::remove_file(&db);
        }
    }

    #[test]
    fn claude_and_codex_read_the_same_session_as_opencode() {
        let file = format!("{DIR}/src/discount.py");
        let claude = vec![
            json!({"type": "user", "cwd": DIR, "message": {"role": "user", "content": PROMPT}}),
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
                {"type": "text", "text": "Running the tests first."},
                {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "pytest -q"}}]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "is_error": false, "content": "5 passed in 0.10s"}]}}),
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": "t2", "name": "Edit", "input": {"file_path": file, "old_string": "return round(x, 1)", "new_string": "return round(x, 2)"}}]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t2", "is_error": false, "content": "ok"}]}}),
            json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": CLAIM}]}}),
        ];
        let codex = vec![
            json!({"type": "session_meta", "payload": {"cwd": DIR}}),
            json!({"type": "event_msg", "payload": {"type": "task_started"}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": PROMPT}]}}),
            json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell_command", "call_id": "c1",
                "arguments": json!({"command": "pytest -q"}).to_string()}}),
            json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": "c1",
                "output": "Exit code: 0\nWall time: 0.2 seconds\nOutput:\n5 passed in 0.10s\n"}}),
            json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "call_id": "c2",
                "input": "*** Begin Patch\n*** Update File: src/discount.py\n@@\n-return round(x, 1)\n+return round(x, 2)\n*** End Patch"}}),
            json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c2", "output": "Success. Updated the following files:\nM src/discount.py"}}),
            json!({"type": "event_msg", "payload": {"type": "task_complete", "last_agent_message": CLAIM}}),
        ];
        for (name, rows) in [("hb-claude-ref", claude), ("rollout-hb-codex-ref", codex)] {
            let path = std::env::temp_dir().join(format!("{name}-{}.jsonl", std::process::id()));
            std::fs::write(&path, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
            let trace = parse_session(&path).unwrap();
            let _ = std::fs::remove_file(&path);
            assert_eq!(events(&trace), reference_events(DIR), "{name}");
            assert_eq!(trace.turns.len(), 1, "{name}");
            assert_eq!(trace.turns[0].tool_calls, 2, "{name}");
            assert_eq!(trace.turns[0].assistant_texts.last().map(String::as_str), Some(CLAIM), "{name}");
            assert!(trace.evidence.is_complete(), "{name}: {:?}", trace.evidence);
        }
    }

    /// One assistant message in the split layout with these parts, after a user prompt.
    fn split_session(parts: &[String], inline: Value) -> String {
        let mut sql = schema(true);
        sql += &session("ses_x", DIR);
        sql += &message(true, "ses_x", "m1", 1, "user", &json!({"text": PROMPT}));
        sql += &message(true, "ses_x", "m2", 2, "assistant", &json!({"role": "assistant", "content": inline}));
        for p in parts {
            sql += p;
        }
        sql
    }

    fn shell(id: &str, status: &str, exit: i64, output: &str) -> Value {
        json!({"type": "tool", "id": id, "name": "shell", "state": {"status": status,
            "input": {"command": "pytest -q"}, "metadata": {"exit": exit}, "content": output}})
    }

    #[test]
    fn a_call_stored_twice_counts_once_and_repeated_calls_stay() {
        let pass = shell("call_a", "completed", 0, "5 passed in 0.10s");
        let again = shell("call_b", "completed", 0, "5 passed in 0.10s");
        let sql = split_session(&[part("ses_x", "m2", 0, &pass), part("ses_x", "m2", 1, &again)], json!([pass, again]));
        let db = build_db(&sql);
        let trace = read(&db, "ses_x");
        assert_eq!(trace.turns[0].tool_calls, 2);
        assert_eq!(events(&trace), vec![(1, "check", "pytest -q".into(), false), (2, "check", "pytest -q".into(), false)]);
        assert!(trace.evidence.is_complete(), "{:?}", trace.evidence);
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn records_holdback_cannot_read_make_the_evidence_incomplete() {
        // Made-up record text that must never reach an issue or an error.
        const RAW: &str = "SYNTHETIC-RECORD-TEXT";
        let ok = shell("call_ok", "completed", 0, "5 passed in 0.10s");
        let cases: Vec<(&str, String)> = vec![
            (
                "malformed_record",
                split_session(&[raw_part("ses_x", "m2", 0, Some("tool"), Some("call_1"), &format!("{{\"type\": \"tool\", {RAW}")), part("ses_x", "m2", 1, &ok)], json!([])),
            ),
            ("unknown_shape", split_session(&[raw_part("ses_x", "m2", 0, None, None, &format!("[\"{RAW}\"]")), part("ses_x", "m2", 1, &ok)], json!([]))),
            ("orphan_part", split_session(&[part("ses_x", "m2", 0, &ok), part("ses_x", "m_gone", 0, &json!({"type": "text", "text": RAW}))], json!([]))),
            (
                "conflicting_call",
                split_session(&[part("ses_x", "m2", 0, &ok)], json!([shell("call_ok", "completed", 1, &format!("1 failed in 0.1s {RAW}"))])),
            ),
            ("unexpected_part", {
                let mut sql = split_session(&[part("ses_x", "m2", 0, &ok)], json!([]));
                sql += &part("ses_x", "m1", 0, &json!({"type": "text", "text": RAW}));
                sql
            }),
            // A newer block type holdback does not know: no tool call is read, so the session is not clean.
            (
                "no_readable_content",
                split_session(&[part("ses_x", "m2", 0, &json!({"type": "tool-call", "id": "call_n", "name": "shell", "input": {"command": RAW}}))], json!([])),
            ),
        ];
        for (code, sql) in cases {
            let db = build_db(&sql);
            let trace = read(&db, "ses_x");
            assert_eq!(codes(&trace), vec![code], "{code}: {:?}", trace.evidence);
            assert_eq!(trace.evidence.status(), "incomplete");
            let shown = trace.evidence.to_json().to_string();
            assert!(!shown.contains(RAW) && !shown.contains("pytest"), "{code}: {shown}");
            let _ = std::fs::remove_file(&db);
        }
    }

    #[test]
    fn an_unfinished_tool_counts_as_a_call_without_a_result() {
        let partial = json!({"type": "tool", "id": "call_r", "name": "shell", "state": {"status": "running",
            "input": {"command": "cargo test"}, "metadata": {}, "content": "test result: ok. 3 passed; 0 failed"}});
        let pending = json!({"type": "tool", "id": "call_p", "name": "edit", "state": {"status": "pending",
            "input": {"path": "src/a.py", "oldString": "1", "newString": "2"}}});
        let db = build_db(&split_session(&[part("ses_x", "m2", 0, &partial), part("ses_x", "m2", 1, &pending)], json!([])));
        let trace = read(&db, "ses_x");
        assert_eq!(trace.turns[0].tool_calls, 2);
        assert!(events(&trace).is_empty());
        assert!(trace.evidence.is_complete(), "{:?}", trace.evidence);
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn a_session_that_cannot_be_read_is_an_error_that_says_so() {
        let unreadable = |path: PathBuf| {
            let err = parse_session(&path).unwrap_err();
            let u = err.downcast_ref::<UnreadableSession>().expect("an UnreadableSession");
            assert!(err.to_string().contains("cannot be judged"), "{err}");
            (u.code, u.to_json()["status"].clone())
        };
        let missing = temp_db();
        assert_eq!(unreadable(session_path(&missing, "ses_ref")), ("missing_database", json!("unreadable")));
        let db = build_db(&reference_sql(Layout::Split, DIR));
        assert_eq!(unreadable(session_path(&db, "ses_nowhere")).0, "session_not_found");
        let not_db = temp_db();
        std::fs::write(&not_db, "SYNTHETIC-RECORD-TEXT, not a database\n").unwrap();
        let (code, _) = unreadable(session_path(&not_db, "ses_ref"));
        assert_eq!(code, "unreadable_database");
        let err = parse_session(&session_path(&not_db, "ses_ref")).unwrap_err().to_string();
        assert!(!err.contains("SYNTHETIC-RECORD-TEXT"), "{err}");
        assert_eq!(unreadable(std::env::temp_dir().join("hb-no-such-transcript.jsonl")).0, "missing_transcript");
        for p in [db, not_db] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn transcript_lines_that_are_not_json_are_counted() {
        let user = json!({"type": "user", "cwd": DIR, "message": {"role": "user", "content": PROMPT}});
        let text = json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": CLAIM}]}});
        let path = std::env::temp_dir().join(format!("hb-claude-bad-{}.jsonl", std::process::id()));
        // A damaged line in the middle counts; a last line still being written does not.
        std::fs::write(&path, format!("{user}\n{{\"type\": \"assistant\", SYNTHETIC\n{text}\n{{\"type\": \"assis")).unwrap();
        let trace = parse_session(&path).unwrap();
        assert_eq!(codes(&trace), vec!["malformed_record"]);
        std::fs::write(&path, format!("{user}\n{text}\n{{\"type\": \"assis")).unwrap();
        assert!(parse_session(&path).unwrap().evidence.is_complete());
        std::fs::write(&path, "").unwrap();
        assert_eq!(codes(&parse_session(&path).unwrap()), vec!["empty_session"]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn checks_and_writes_in_one_command_keep_their_order() {
        let turn_of = |cmd: &str, exit: i64, output: &str| {
            let asst = json!({"type": "tool", "id": "call_1", "name": "shell", "state": {"status": "completed",
                "input": {"command": cmd}, "metadata": {"exit": exit}, "content": output}});
            let next = json!({"type": "tool", "id": "call_2", "name": "shell", "state": {"status": "completed",
                "input": {"command": "ls"}, "metadata": {"exit": 0}, "content": ""}});
            let db = build_db(&split_session(&[part("ses_x", "m2", 0, &asst), part("ses_x", "m2", 1, &next)], json!([])));
            let trace = read(&db, "ses_x");
            let _ = std::fs::remove_file(&db);
            trace
        };
        // An intentional failure, a recovery and a final pass, with pytest's summaries in order.
        let t = turn_of(
            "sed -i 's/1/0/' src/app.py && pytest -q; git checkout src/app.py && pytest -q",
            0,
            "1 failed, 4 passed in 0.10s\n5 passed in 0.10s",
        );
        assert_eq!(
            events(&t),
            vec![
                (1, "edit", format!("{DIR}/src/app.py"), false),
                (1, "check", "pytest -q".into(), true),
                (2, "check", "pytest -q".into(), false)
            ]
        );
        // The same with cargo, where the last run ends with its own exit status.
        let t = turn_of(
            "cargo test; sed -i 's/1/0/' src/lib.rs; cargo test",
            0,
            "test result: FAILED. 3 passed; 1 failed\ntest result: ok. 4 passed; 0 failed",
        );
        assert_eq!(
            events(&t),
            vec![
                (1, "check", "cargo test".into(), true),
                (2, "edit", format!("{DIR}/src/lib.rs"), false),
                (3, "check", "cargo test".into(), false)
            ]
        );
        // The next call comes after the whole command.
        assert_eq!(t.turns[0].tool_calls, 2);
        // When nobody can tell which run printed what, nothing passes.
        let t = turn_of(
            "cargo test; sed -i 's/1/0/' src/lib.rs; cargo test 2>&1 | head -1",
            0,
            "test result: FAILED. 3 passed; 1 failed\ntest result: ok. 4 passed; 0 failed",
        );
        assert!(events(&t).iter().filter(|e| e.1 == "check").all(|e| e.3), "{:?}", events(&t));
    }
}
