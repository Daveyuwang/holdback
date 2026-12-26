//! Writes made-up Claude Code sessions in Claude Code's own format. `holdback demo` shows them, the pretend agent
//! adds to them, and the tests read them back, so all three go through the reader that real sessions use.
use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

pub struct Scribe {
    pub path: PathBuf,
    cwd: String,
    session: String,
    /// The time of the next record, in seconds since 1970.
    pub now: u64,
    millis: u64,
    /// The seconds between two records.
    pub step: u64,
    calls: usize,
    /// For a subagent, its own name and the call that started it.
    helper: Option<(String, String)>,
}

/// `2026-12-23T08:01:02.000Z`
pub fn iso(at: u64) -> String {
    timestamp(at, 0)
}

fn timestamp(at: u64, millis: u64) -> String {
    let (days, s) = ((at / 86_400) as i64 + 719_468, at % 86_400);
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z", s / 3600, s / 60 % 60, s % 60)
}

impl Scribe {
    /// Starts or continues the session at `path`. `calls` keeps the ids of a continued session apart.
    pub fn new(path: &Path, cwd: &Path, now: u64, calls: usize) -> Self {
        let session = path.file_stem().and_then(|s| s.to_str()).unwrap_or("session").to_string();
        Self { path: path.to_path_buf(), cwd: cwd.display().to_string(), session, now, millis: 0, step: 4, calls, helper: None }
    }

    /// A live command must not take credit for files written earlier in the same second.
    pub fn set_time_ms(&mut self, at: u64) {
        (self.now, self.millis) = (at / 1000, at % 1000);
    }

    /// Appends one record as it is. The file is as old as its last record.
    pub fn raw(&mut self, line: &str) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "{line}");
            let _ = f.set_modified(UNIX_EPOCH + Duration::from_secs(self.now) + Duration::from_millis(self.millis));
        }
    }

    pub fn row(&mut self, kind: &str, mut row: Value) {
        row["type"] = json!(kind);
        row["cwd"] = json!(self.cwd);
        row["sessionId"] = json!(self.session);
        if let Some((name, _)) = &self.helper {
            row["isSidechain"] = json!(true);
            row["agentId"] = json!(name);
        }
        row["timestamp"] = json!(timestamp(self.now, self.millis));
        self.raw(&row.to_string());
        self.now += self.step;
    }

    pub fn user(&mut self, text: &str) {
        self.row("user", json!({"message": {"role": "user", "content": text}}));
    }

    /// What the user typed while the agent worked.
    pub fn note(&mut self, text: &str) {
        self.row("attachment", json!({"attachment": {"type": "queued_command", "prompt": text, "commandMode": "prompt"}}));
    }

    /// The agent's words at the end of its turn.
    pub fn says(&mut self, text: &str) {
        self.row("assistant", json!({"message": {"role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}}));
    }

    /// The agent's words while it goes on working.
    pub fn remark(&mut self, text: &str) {
        self.row("assistant", json!({"message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "text", "text": text}]}}));
    }

    /// A message that a hook handed to an agent that had stopped.
    pub fn woken(&mut self, text: &str) {
        let note = format!("<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command \"Stop\": {text}\n</system-reminder>");
        self.row("queue-operation", json!({"operation": "enqueue", "content": note}));
        self.row("user", json!({"message": {"role": "user", "content": note}}));
    }

    /// The end of a turn that a hook stopped.
    pub fn halted(&mut self) {
        self.row("attachment", json!({"attachment": {"type": "hook_stopped_continuation", "hookEvent": "PostToolUse", "message": "Stopped from the holdback workbench"}}));
    }

    pub fn call(&mut self, name: &str, input: Value) -> String {
        self.calls += 1;
        let id = format!("toolu_{}", self.calls);
        self.row("assistant", json!({"message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}}));
        id
    }

    pub fn result(&mut self, id: &str, text: &str, failed: bool) {
        self.row("user", json!({"message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": text, "is_error": failed}]}}));
    }

    pub fn start(&mut self, cmd: &str) -> String {
        self.call("Bash", json!({"command": cmd, "description": ""}))
    }

    pub fn finish(&mut self, id: &str, exit: i64, out: &str) {
        let text = if exit == 0 { out.to_string() } else { format!("Exit code {exit}\n{out}") };
        self.result(id, &text, exit != 0);
    }

    /// Starts a subagent in the background. It writes to a record of its own.
    pub fn agent(&mut self, what: &str) -> Self {
        let call = self.call("Agent", json!({"description": what, "prompt": what, "run_in_background": true}));
        self.launched(&call, json!({"status": "async_launched"}));
        // The agents of an agent stand beside it.
        let dir = if self.helper.is_some() { self.path.with_file_name("") } else { self.path.with_extension("").join("subagents") };
        self.helper(&dir, json!({"agentType": "general-purpose", "description": what, "toolUseId": call}), call, what)
    }

    fn launched(&mut self, call: &str, how: Value) {
        self.row("user", json!({"message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "content": "Launched."}]}, "toolUseResult": how}));
    }

    fn helper(&self, dir: &Path, about: Value, call: String, told: &str) -> Self {
        let name = format!("a{}", self.calls);
        let path = dir.join(format!("agent-{name}.jsonl"));
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(path.with_extension("meta.json"), about.to_string());
        let mut helper = Self::new(&path, Path::new(&self.cwd), self.now, self.calls * 1000);
        helper.millis = self.millis;
        (helper.session, helper.step, helper.helper) = (self.session.clone(), self.step, Some((name, call)));
        helper.user(told);
        helper
    }

    /// The note that a subagent has ended.
    pub fn agent_ended(&mut self, helper: &Self) {
        let Some((name, call)) = &helper.helper else { return };
        self.now = self.now.max(helper.now - helper.step);
        let note = format!("<task-notification>\n<task-id>{name}</task-id>\n<tool-use-id>{call}</tool-use-id>\n<status>completed</status>\n<summary>Agent completed</summary>\n</task-notification>");
        self.row("queue-operation", json!({"operation": "enqueue", "content": note}));
    }

    /// The agent's plan: `done`, `now` or `later` before each step.
    pub fn plan(&mut self, steps: &[(&str, &str)]) {
        let todos: Vec<Value> = steps
            .iter()
            .map(|(state, text)| json!({"content": text, "activeForm": text, "status": match *state { "done" => "completed", "now" => "in_progress", _ => "pending" }}))
            .collect();
        let id = self.call("TodoWrite", json!({"todos": todos}));
        self.result(&id, "Todos have been modified.", false);
    }
}

/// Whole steps in one call, for the tests.
#[cfg(test)]
impl Scribe {
    pub fn edit(&mut self, rel: &str, old: &str, new: &str) {
        let file = format!("{}/{rel}", self.cwd);
        let id = self.call("Edit", json!({"file_path": file, "old_string": old, "new_string": new}));
        self.result(&id, "The file has been updated.", false);
    }

    pub fn write(&mut self, rel: &str, content: &str) {
        let file = format!("{}/{rel}", self.cwd);
        let id = self.call("Write", json!({"file_path": file, "content": content}));
        self.result(&id, "The file has been created.", false);
    }

    /// Starts a workflow with one agent.
    pub fn workflow(&mut self, what: &str) -> Self {
        let call = self.call("Workflow", json!({"script": what}));
        let run = format!("wf_{}", self.calls);
        self.launched(&call, json!({"status": "async_launched", "runId": run}));
        self.helper(&self.path.with_extension("").join("subagents/workflows").join(run), json!({"agentType": "workflow-subagent"}), call, what)
    }

    pub fn run(&mut self, cmd: &str, exit: i64, out: &str) {
        let id = self.start(cmd);
        self.finish(&id, exit, out);
    }

    /// Starts a command in the background. How it went comes with `ended`.
    pub fn behind(&mut self, cmd: &str) -> String {
        let id = self.call("Bash", json!({"command": cmd, "description": "", "run_in_background": true}));
        self.result(&id, &format!("Command running in background with ID: b{}", self.calls), false);
        id
    }

    /// The note that a background command has ended: `completed (exit code 0)`, `failed (exit code 1)`.
    pub fn ended(&mut self, id: &str, how: &str) {
        let note = format!("<task-notification>\n<tool-use-id>{id}</tool-use-id>\n<summary>Background command \"{id}\" {how}</summary>\n</task-notification>");
        self.row("queue-operation", json!({"operation": "enqueue", "content": note}));
    }
}
