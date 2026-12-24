//! Hook mode: Claude Code hook events in, hook answers out.
//!
//! For a session that cannot be routed through the proxy, such as one in the Claude desktop app. A PostToolUse
//! hook replaces private values in what a tool returned before the model sees it and hands the placeholders it
//! wrote to the event's session. A PreToolUse hook puts the session's values back into what a tool that acts on
//! local files and processes is about to receive, and denies the call if its input holds a known placeholder that
//! holdback did not give the session and that no tool output in the session held as text. A MessageDisplay hook
//! puts the session's values back into the text shown to the user. Not covered: the system prompt, what the user
//! types, and the output of a failed tool call, which a hook cannot rewrite.
use crate::checked_json::parse as checked_json;
use crate::protocols::{NOTE, is_media_object};
use crate::vault::{HookDelivery, Scope, Vault};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Verified local tools that receive restored arguments. Other verified tools receive placeholders.
const RESTORES: &[&str] = &[
    "Bash",
    "Read",
    "Write",
    "Edit",
    "Glob",
    "Grep",
    "AskUserQuestion",
    "NotebookEdit",
];

/// Keys left alone in what a tool returned: Claude Code's own binary file payloads and media types. Binary data
/// under `data` or `file_data` is skipped by `is_media_object`.
const OUTPUT_SKIP: &[&str] = &["base64", "media_type", "mimeType"];

/// Apply a hook rewrite in member order. Path segments exclude array indices, as the tool schemas do.
fn map_strings(
    v: &mut Value,
    path: &mut Vec<String>,
    skip: &[&str],
    rewrite: &mut impl FnMut(&[String], &str, bool) -> Result<String>,
) -> Result<bool> {
    let mut changed = false;
    match v {
        Value::String(s) => {
            let new = rewrite(path, s, false)?;
            changed = new != *s;
            *s = new;
        }
        Value::Array(a) => {
            for x in a {
                changed |= map_strings(x, path, skip, rewrite)?;
            }
        }
        Value::Object(m) => {
            let media = is_media_object(m);
            for (k, mut x) in std::mem::take(m) {
                let name = rewrite(path, &k, true)?;
                changed |= name != k;
                ensure!(!m.contains_key(&name), "tool member names collide");
                let skipped = x.is_string() && (skip.contains(&k.as_str()) || media && matches!(k.as_str(), "data" | "file_data"));
                if !skipped {
                    path.push(k);
                    changed |= map_strings(&mut x, path, skip, rewrite)?;
                    path.pop();
                }
                m.insert(name, x);
            }
        }
        _ => {}
    }
    Ok(changed)
}

/// The members of a built-in tool's output whose values Claude Code 2.1.311's output schemas fix to a literal or an
/// enum, as paths from the output's root that pass over arrays. Claude Code checks a PostToolUse replacement of a
/// built-in tool's output against the tool's schema and sends the original output when it does not fit, so hook mode
/// leaves these values as they are. MCP tools' outputs are not checked.
const FORMAT_FIELDS: &[(&str, &[&str])] = &[
    ("Agent", &["status", "handback", "content/type"]),
    ("AskUserQuestion", &["questions/kind"]),
    ("Bash", &["gitOperation/commit/kind", "gitOperation/branch/action", "gitOperation/pr/action"]),
    ("DesignSync", &["method"]),
    ("Edit", &["gitDiff/status"]),
    ("ExitWorktree", &["action"]),
    ("GetTask", &["status", "result/content/type"]),
    ("Grep", &["mode"]),
    ("LSP", &["operation"]),
    ("NotebookEdit", &["cell_type"]),
    ("OfferChromeSetup", &["outcome"]),
    ("Projects", &["method"]),
    ("PublishPlugin", &["state"]),
    ("PushNotification", &["disabledReason"]),
    ("Read", &["type", "source", "file/type", "pages/mediaType"]),
    ("ReportFindings", &["level", "findings/verdict", "findings/outcome"]),
    ("SendUserFile", &["display"]),
    ("ShareOnboardingGuide", &["status"]),
    ("Skill", &["status"]),
    ("SuggestPluginInstall", &["trigger"]),
    ("SuggestSkills", &["trigger"]),
    ("TaskGet", &["task/status"]),
    ("TaskList", &["tasks/status"]),
    ("TodoWrite", &["oldTodos/status", "newTodos/status"]),
    ("Workflow", &["status", "taskType"]),
    ("Write", &["type", "gitDiff/status"]),
    ("memory_list", &["outcome", "store_kind"]),
    ("memory_read", &["outcome", "store_kind"]),
    ("memory_write", &["outcome", "store_kind", "op"]),
];

/// Schema paths are compared by segment so an actual data key containing a slash is still a single key.
fn schema_path(tool: &str, path: &[String], key: Option<&str>) -> bool {
    let paths = FORMAT_FIELDS.iter().find(|(name, _)| *name == tool).map_or(&[][..], |(_, fields)| *fields);
    paths.iter().any(|p| {
        let mut segments = p.split('/');
        path.iter().all(|part| segments.next() == Some(part.as_str()))
            && match key {
                Some(k) => segments.next() == Some(k),
                None => segments.next().is_none(),
            }
    })
}

fn fixed_output_key(tool: &str, path: &[String], key: &str) -> bool {
    if schema_path(tool, path, Some(key)) {
        return true;
    }
    match (tool, path) {
        ("Read", []) => matches!(key, "type" | "file"),
        ("Read", [p]) if p == "file" => matches!(key, "filePath" | "content" | "base64" | "type" | "numLines" | "startLine" | "totalLines"),
        ("Bash", []) => matches!(key, "stdout" | "stderr" | "interrupted" | "isImage"),
        ("Write", []) => matches!(key, "filePath" | "content" | "structuredPatch" | "originalFile" | "userModified" | "staged"),
        ("Edit", []) => matches!(key, "filePath" | "oldString" | "newString" | "originalFile" | "structuredPatch" | "userModified" | "replaceAll"),
        ("Write" | "Edit", [p]) if p == "structuredPatch" => matches!(key, "oldStart" | "oldLines" | "newStart" | "newLines" | "lines"),
        ("NotebookEdit", []) => matches!(key, "new_source" | "old_source" | "cell_id" | "cell_type" | "language" | "edit_mode" | "error" | "notebook_path" | "original_file" | "updated_file"),
        ("Glob", []) => matches!(key, "durationMs" | "numFiles" | "filenames" | "truncated" | "totalMatches" | "countIsComplete"),
        ("Grep", []) => matches!(key, "mode" | "numFiles" | "filenames" | "content" | "numLines" | "numMatches"),
        ("AskUserQuestion", []) => matches!(key, "questions" | "answers" | "annotations"),
        ("AskUserQuestion", [p]) if p == "questions" => matches!(key, "question" | "header" | "options" | "multiSelect" | "kind"),
        ("AskUserQuestion", [p, q]) if p == "questions" && q == "options" => matches!(key, "label" | "description" | "preview"),
        ("TodoWrite", [p]) if p == "oldTodos" || p == "newTodos" => matches!(key, "content" | "activeForm" | "status"),
        _ => false,
    }
}

fn mcp_tool(event: &Value) -> bool {
    event["tool_name"].as_str().is_some_and(|tool| tool.starts_with("mcp__"))
}

// The plugin reads the same complete, value-free replacements if the binary disappears after PreToolUse.
const WITHHELD: &str = include_str!("../../../plugins/claude-code/hooks/withheld.tsv");

fn withheld_template(event: &Value) -> Option<&'static str> {
    let name = event["tool_name"].as_str()?;
    if name == "MCP" {
        return None;
    }
    let tool = if mcp_tool(event) { "MCP" } else { name };
    WITHHELD.lines().filter_map(|line| line.split_once('\t')).find_map(|(key, raw)| (key == tool).then_some(raw))
}

fn withhold(event: &Value, reason: &str) -> Value {
    let marker = format!("[withheld: {reason}]");
    let Some(template) = withheld_template(event) else {
        // A standalone PostToolUse event from an older client can still arrive without our PreToolUse guard.
        return json!({"continue":false,"stopReason":"holdback could not check the result. Start a new session before continuing."});
    };
    let raw = template.replace(r#""[withheld]""#, &json!(marker).to_string());
    let mut answer = specific("PostToolUse", "updatedToolOutput", serde_json::from_str(&raw).expect("bundled tool output"));
    answer["systemMessage"] = json!(marker);
    answer
}

fn specific(event: &str, field: &str, value: Value) -> Value {
    json!({"hookSpecificOutput": {"hookEventName": event, field: value}})
}

/// The answer that stops a call whose input holds `n` placeholders that holdback did not give the session, such as
/// from another session or a brief. Neither message names a value or a placeholder.
fn denied(tool: &str, n: usize) -> Value {
    let (what, values) = if n == 1 { ("a placeholder".to_string(), "its value") } else { (format!("{n} placeholders"), "their values") };
    eprintln!("hook PreToolUse {tool}: denied, {n} placeholders from outside the session");
    let mut out = specific("PreToolUse", "permissionDecision", json!("deny"));
    out["hookSpecificOutput"]["permissionDecisionReason"] = json!(format!(
        "holdback did not run this call: it holds {what} that holdback did not give to this session, so holdback cannot put {values} in. \
If this session can see a value again, for example by reading the file or running the command that showed it, use the placeholder that comes back. \
Otherwise tell the user that this step needs a value this session does not have."
    ));
    out["systemMessage"] = json!(format!("holdback denied this {tool} call: it held {what} from outside this session, such as from another session, a file or a web page."));
    out
}

/// Whether holdback rewrites what the event's tool returned. ToolSearch returns tool definitions that Claude Code loads by
/// reference; a rewritten result loses them.
fn rewritten(event: &Value) -> bool {
    event["hook_event_name"] == "PostToolUse" && event["tool_name"] != "ToolSearch"
}

/// What a tool returned, with each of its texts as `rewrite` gives it, and whether that changed any.
fn rewrite_output(event: &Value, mut rewrite: impl FnMut(&str) -> Result<String>) -> Result<(Value, bool)> {
    let (tool, mut out) = (event["tool_name"].as_str().unwrap_or(""), event["tool_response"].clone());
    let mcp = mcp_tool(event);
    // Claude Code also delivers structured MCP output serialized as a string.
    let serialized =
        mcp && out.as_str().is_some_and(|s| s.trim_start().starts_with(['{', '[']) && serde_json::from_str::<Value>(s).is_ok());
    if serialized {
        out = checked_json(out.as_str().unwrap().as_bytes())?;
    }
    let mcp_blocks = mcp && !serialized && out.as_array().is_some_and(|blocks| blocks.iter().all(|block|
        matches!(block["type"].as_str(), Some("text" | "image" | "audio" | "resource" | "resource_link"))));
    let changed = map_strings(&mut out, &mut Vec::new(), OUTPUT_SKIP, &mut |path, s, key| {
        if mcp_blocks && (key && path.is_empty() && matches!(s, "type" | "text" | "data" | "mimeType" | "resource" | "uri" | "name")
            || !key && matches!(path, [p] if p == "type")) {
            return Ok(s.to_owned());
        }
        if !mcp && (key && fixed_output_key(tool, path, s) || !key && schema_path(tool, path, None)) {
            return Ok(s.to_owned());
        }
        let redacted = rewrite(s)?;
        if key && redacted != s && !mcp {
            // A client may discard a replacement with an unknown schema key and send the original.
            let data_map = tool == "AskUserQuestion" && matches!(path, [p] if p == "answers" || p == "annotations");
            ensure!(data_map, "unrecognized output schema field");
        }
        Ok(redacted)
    })?;
    if changed && serialized {
        out = Value::String(serde_json::to_string(&out)?);
    }
    Ok((out, changed))
}

/// The texts of an event that `answer` looks at, so that the detector can take them all at once and before the vault is
/// locked.
pub fn texts(event: &Value) -> Vec<String> {
    let mut texts = vec![];
    if rewritten(event) {
        let _ = rewrite_output(event, |s| {
            texts.push(s.to_owned());
            Ok(s.to_owned())
        });
    } else if event["hook_event_name"] == "PostToolUseFailure" {
        texts.extend(event["error"].as_str().map(str::to_owned));
    }
    texts
}

/// The answer to one hook event. An empty object leaves the event as it is.
pub fn answer(vault: &mut Vault, event: &Value) -> Result<Value> {
    let name = event["hook_event_name"].as_str().unwrap_or("");
    let session = event["session_id"].as_str().filter(|s| !s.is_empty());
    Ok(match name {
        "PostToolUse" if rewritten(event) => {
            let mut delivery = HookDelivery::default();
            match rewrite_output(event, |s| vault.redact_hook(s, session, &mut delivery)) {
                Err(_) => withhold(event, "holdback could not preserve the tool output"),
                Ok((out, changed)) => {
                    vault.deliver(session, delivery)?;
                    if changed { specific(name, "updatedToolOutput", out) } else { json!({}) }
                }
            }
        }
        "PreToolUse" if withheld_template(event).is_none() => {
            json!({"hookSpecificOutput":{"hookEventName":name,"permissionDecision":"deny",
                "permissionDecisionReason":"holdback has no verified replacement for this tool in hook mode. Use proxy mode to run this tool."}})
        }
        "PreToolUse" if RESTORES.contains(&event["tool_name"].as_str().unwrap_or("")) => {
            let (mut input, mut foreign, scope) = (event["tool_input"].clone(), HashSet::new(), Scope::Session(session));
            let changed = map_strings(&mut input, &mut Vec::new(), &[], &mut |_, s, _| {
                foreign.extend(vault.foreign(s, session));
                Ok(vault.restore(s, false, &scope).0)
            });
            if changed.is_err() {
                json!({"hookSpecificOutput":{"hookEventName":name,"permissionDecision":"deny","permissionDecisionReason":"holdback could not preserve all tool arguments"}})
            } else if !foreign.is_empty() {
                denied(event["tool_name"].as_str().unwrap_or(""), foreign.len())
            } else if matches!(changed, Ok(true)) {
                specific(name, "updatedInput", input)
            } else {
                json!({})
            }
        }
        "MessageDisplay" => {
            let delta = event["delta"].as_str().unwrap_or("");
            let (shown, _) = vault.restore(delta, false, &Scope::Session(session));
            if shown != delta { specific(name, "displayContent", json!(shown)) } else { json!({}) }
        }
        // hook mode cannot rewrite what the user typed before it leaves, so block only high-confidence structural secrets
        "UserPromptSubmit" => match vault.count_high_confidence_secrets(event["prompt"].as_str().unwrap_or("")) {
            0 => json!({}),
            found => {
                eprintln!("hook UserPromptSubmit: blocked prompt containing {found} high-confidence secret(s)");
                json!({
                    "decision": "block",
                    "reason": format!("holdback blocked this prompt because it contains {found} secret(s) that hook mode cannot redact before sending. Put the secret in a file so hook mode redacts it on read, switch to proxy mode (`holdback run claude`), or run `holdback keep` if this is a false positive.")
                })
            }
        },
        // a hook cannot change the output of a failed call; the most it can do is say what was sent
        "PostToolUseFailure" => match vault.count(event["error"].as_str().unwrap_or(""))? {
            0 => json!({}),
            sent => {
                let tool = event["tool_name"].as_str().unwrap_or("tool");
                eprintln!("hook PostToolUseFailure {tool}: {sent} private values sent as is");
                json!({"systemMessage": format!("holdback: the output of a failed {tool} call held {sent} private values and was sent as is. Claude Code does not let a hook change the output of a failed call.")})
            }
        },
        "SessionStart" => {
            let mut out = specific(name, "additionalContext", json!(NOTE));
            out["systemMessage"] = json!("holdback: on, in hook mode. Private values that tools return are replaced before the model sees them. What you type (beyond terminal prompt-secret blocking) and the system prompt are sent as is.");
            out
        }
        _ => json!({}),
    })
}

/// Why the local process does not check an event.
pub enum Unanswered {
    /// The configured keep/replace policy cannot be read.
    Lists,
    /// It is not running and could not be started.
    NotRunning,
    /// It answered with an error instead of a decision.
    Failed,
    /// It refused the hook's secret: it runs with another `HOLDBACK_STATE_DIR`.
    Refused,
    /// A `holdback hook` older than the running `holdback serve` sent the event without a secret, as releases before
    /// 0.7.0 do. `holdback serve` gives this answer itself.
    Older,
    /// It did not answer before the hook's deadline: it is still starting, which the first time includes the download
    /// of the detector, or it is busy.
    Late,
    /// It is a `holdback serve` from before 0.7.0, which answers without the mark of later ones and restores by older
    /// rules.
    OlderServer,
}

/// The answer to an event that the local process does not check: no tool runs, because its output could not be
/// checked. If a tool has already run, its output is withheld. The response keeps its shape, because Claude Code
/// drops a replacement that does not fit the tool's own output format and would send the original. It is made from
/// the event alone and holds no value.
pub fn unavailable(event: &Value, why: Unanswered) -> Value {
    let name = event["hook_event_name"].as_str().unwrap_or("");
    // what went wrong, as the deny reason and the session message say it and as the withheld output says it
    let local = |state: &str| (format!("its local process {state}"), format!("holdback's local process {state}"));
    let ((cause, withheld), fix) = match why {
        Unanswered::Lists => (local("could not read lists.json"), "Fix its contents or permissions".to_string()),
        Unanswered::NotRunning => (local("is not running"), "Run `holdback serve` to see why".to_string()),
        Unanswered::Failed => (local("failed to check it"), "Run `holdback status` and read the output of `holdback serve` to see why".to_string()),
        Unanswered::Refused => (
            local("refused this hook's secret"),
            "It runs with another HOLDBACK_STATE_DIR than this session: set the same one in Claude Code's settings env, or restart holdback serve".to_string(),
        ),
        Unanswered::Older => {
            let version = crate::setup::VERSION;
            let older = format!("a holdback older than the running holdback serve {version} sent this event");
            ((older.clone(), older), format!("Update every holdback on this machine to {version} (`which -a holdback` lists those on PATH)"))
        }
        Unanswered::Late => (
            local("has not answered yet"),
            "It may still be starting, which the first time includes downloading the detector: try again in a minute".to_string(),
        ),
        Unanswered::OlderServer => (
            local("is a holdback serve older than this hook"),
            format!("Restart holdback serve, or its background service, so that it runs {} (`holdback doctor` names the one that runs)", crate::setup::VERSION),
        ),
    };
    match name {
        "PreToolUse" => json!({"hookSpecificOutput": {
            "hookEventName": name,
            "permissionDecision": "deny",
            "permissionDecisionReason": format!("holdback hook mode is switched on but {cause}, so tool output cannot be checked. {fix}, or switch hook mode off."),
        }}),
        "UserPromptSubmit" if matches!(why, Unanswered::Lists) => json!({"decision": "block", "reason": format!("holdback blocked the prompt because {cause}. {fix}.")}),
        "PostToolUse" => withhold(event, &withheld),
        "SessionStart" => json!({"systemMessage": format!("holdback: hook mode is switched on but {cause}, so tool calls will be denied. {fix}.")}),
        _ => json!({}),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{RESTORES, Unanswered, answer, unavailable};
    use crate::models::DISTILLED;
    use crate::vault::Vault;
    use serde_json::{Value, json};

    pub(crate) const PERSON: &str ="Maria Gonzalez";
    pub(crate) const EMAIL: &str ="maria.gonzalez@gmail.com";

    /// A vault in which session `sess-A` read the person and the email, with the placeholders the email and the
    /// person got there.
    fn session_a() -> (Vault, String, String) {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let read = json!({"hook_event_name": "PostToolUse", "session_id": "sess-A", "tool_name": "Read",
            "tool_response": {"data": format!("Contact {PERSON} at {EMAIL}")}});
        let out = answer(&mut vault, &read).unwrap().to_string();
        let find = |label: &str| {
            let at = out.find(label).unwrap_or_else(|| panic!("no {label} placeholder"));
            out[at..=at + out[at..].find(']').unwrap()].to_string()
        };
        let (email, person) = (find("[PRIVATE_EMAIL_"), find("[PRIVATE_PERSON_"));
        (vault, email, person)
    }

    /// The PreToolUse event of `session`, or of no session, for `tool`, whose input holds `ph`.
    fn call(session: Option<&str>, tool: &str, ph: &str) -> Value {
        let mut event = json!({"hook_event_name": "PreToolUse", "tool_name": tool,
            "tool_input": {"prompt": format!("Write to {ph} about the refund"), "command": format!("echo {ph}")}});
        if let Some(sid) = session {
            event["session_id"] = json!(sid);
        }
        event
    }

    /// The answer to PreToolUse in `sess-A` for `tool`, whose input holds the placeholder the email got there, and
    /// that placeholder.
    fn pre_tool_use(tool: &str) -> (Value, String) {
        let (mut vault, ph, _) = session_a();
        (answer(&mut vault, &call(Some("sess-A"), tool, &ph)).unwrap(), ph)
    }

    fn denies(answer: &Value) -> bool {
        answer["hookSpecificOutput"]["permissionDecision"] == "deny"
    }

    /// One test per name in `RESTORES`: the tool receives the value in place of the session's placeholder.
    macro_rules! gets_values {
        ($($test:ident: $tool:literal,)*) => {
            const TESTED: &[&str] = &[$($tool),*];
            $(
                #[test]
                fn $test() {
                    let (answer, ph) = pre_tool_use($tool);
                    let input = answer["hookSpecificOutput"]["updatedInput"].to_string();
                    assert!(input.contains(EMAIL) && !input.contains(&ph), "{} did not get the value", $tool);
                }
            )*
        };
    }

    gets_values! {
        bash_gets_values: "Bash",
        read_gets_values: "Read",
        write_gets_values: "Write",
        edit_gets_values: "Edit",
        glob_gets_values: "Glob",
        grep_gets_values: "Grep",
        ask_user_question_gets_values: "AskUserQuestion",
        notebook_edit_gets_values: "NotebookEdit",
    }

    #[test]
    fn every_restoring_tool_has_a_test() {
        assert_eq!(RESTORES, TESTED);
    }

    /// Tools that pass their input on to a model, such as a subagent's prompt, a message to another agent, a web
    /// search or a scheduled prompt, receive the placeholder. One test per tool.
    macro_rules! keeps_placeholders {
        ($($test:ident: $tool:literal,)*) => {
            $(
                #[test]
                fn $test() {
                    let (answer, _) = pre_tool_use($tool);
                    assert!(answer == json!({}) || denies(&answer), "{} would get the value", $tool);
                }
            )*
        };
    }

    keeps_placeholders! {
        agent_keeps_placeholders: "Agent",
        task_keeps_placeholders: "Task",
        send_message_keeps_placeholders: "SendMessage",
        workflow_keeps_placeholders: "Workflow",
        skill_keeps_placeholders: "Skill",
        task_create_keeps_placeholders: "TaskCreate",
        task_update_keeps_placeholders: "TaskUpdate",
        todo_write_keeps_placeholders: "TodoWrite",
        web_search_keeps_placeholders: "WebSearch",
        web_fetch_keeps_placeholders: "WebFetch",
        cron_create_keeps_placeholders: "CronCreate",
        schedule_wakeup_keeps_placeholders: "ScheduleWakeup",
        remote_trigger_keeps_placeholders: "RemoteTrigger",
    }

    /// MCP tools, the desktop app's session tools, tools left out on purpose and tools that no list names receive
    /// the placeholder.
    #[test]
    fn mcp_and_other_tools_keep_placeholders() {
        let session_tools = ["mcp__ccd_session__start_session", "mcp__ccd_session__hand_off_to_session", "mcp__ccd_session_mgmt__send_message"];
        let built_in = ["ListAgents", "ReportFindings", "ToolSearch", "Monitor", "TaskStop", "PushNotification", "PowerShell", "SendUserFile", "ExitPlanMode"];
        for tool in session_tools.into_iter().chain(built_in).chain(["mcp__contacts__update", "FutureTool"]) {
            let (answer, _) = pre_tool_use(tool);
            assert!(answer == json!({}) || denies(&answer), "{tool} would get the value");
        }
    }

    /// A placeholder that PostToolUse handed to `sess-A` restores in `sess-A`, also in a subagent's event, which
    /// carries the session's id. The same call in another session or without a session id is denied, and
    /// MessageDisplay there leaves the placeholder as text. Placeholder text that holdback never issued passes.
    #[test]
    fn restores_only_placeholders_given_to_the_session() {
        let (mut vault, ph, _) = session_a();
        let mut subagent = call(Some("sess-A"), "Bash", &ph);
        subagent["agent_id"] = json!("agent-1");
        subagent["agent_type"] = json!("general-purpose");
        for event in [call(Some("sess-A"), "Bash", &ph), subagent] {
            let input = answer(&mut vault, &event).unwrap()["hookSpecificOutput"]["updatedInput"].to_string();
            assert!(input.contains(EMAIL) && !input.contains(&ph));
        }
        for session in [Some("sess-B"), None] {
            let out = answer(&mut vault, &call(session, "Bash", &ph)).unwrap();
            assert!(denies(&out) && out.get("hookSpecificOutput").and_then(|o| o.get("updatedInput")).is_none(), "{session:?}");
        }

        let shown = |sid: &str| json!({"hook_event_name": "MessageDisplay", "session_id": sid, "delta": format!("Mail {ph} today")});
        assert_eq!(answer(&mut vault, &shown("sess-B")).unwrap(), json!({}));
        let in_a = answer(&mut vault, &shown("sess-A")).unwrap();
        assert!(in_a["hookSpecificOutput"]["displayContent"].as_str().unwrap().contains(EMAIL));

        // numbers below 100 are never issued
        let unknown = format!("[PRIVATE_EMAIL_{}]", 2);
        assert_eq!(answer(&mut vault, &call(Some("sess-B"), "Write", &unknown)).unwrap(), json!({}));
    }

    /// `sess-B` reads a file that holds the placeholder of `sess-A` as text. A Write that copies that text then runs,
    /// with the placeholder left as text, as it is in the file. Another session is still denied.
    #[test]
    fn placeholder_text_from_a_tool_output_passes_unchanged() {
        let (mut vault, ph, _) = session_a();
        let write = call(Some("sess-B"), "Write", &ph);
        assert!(denies(&answer(&mut vault, &write).unwrap()));
        let read = json!({"hook_event_name": "PostToolUse", "session_id": "sess-B", "tool_name": "Read",
            "tool_response": {"type": "text", "file": {"filePath": "notes.md", "content": format!("Mail {ph} later.")}}});
        answer(&mut vault, &read).unwrap();
        assert_eq!(answer(&mut vault, &write).unwrap(), json!({}));
        assert!(denies(&answer(&mut vault, &call(Some("sess-C"), "Write", &ph)).unwrap()));
    }

    /// The denial tells the model and the user how many placeholders came from outside the session, and names
    /// neither a value nor a placeholder.
    #[test]
    fn a_denial_names_no_value() {
        let (mut vault, email, person) = session_a();
        let one = answer(&mut vault, &call(Some("sess-B"), "Bash", &email)).unwrap();
        let mut both = call(Some("sess-B"), "Edit", &email);
        both["tool_input"]["new_string"] = json!(format!("Owner: {person}"));
        let both = answer(&mut vault, &both).unwrap();
        for (out, count, tool) in [(&one, "a placeholder", "Bash"), (&both, "2 placeholders", "Edit")] {
            assert!(denies(out));
            let (reason, message) = (out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap(), out["systemMessage"].as_str().unwrap());
            assert!(reason.contains(count) && message.contains(count) && message.contains(tool), "{reason} / {message}");
            let text = out.to_string();
            assert!(!text.contains(EMAIL) && !text.contains(PERSON) && !text.contains("PRIVATE_"), "a value or a placeholder in the denial");
        }
    }

    #[test]
    fn redacts_tool_output_under_keys_that_hold_signed_or_binary_data_elsewhere() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        for key in ["signature", "encrypted_content", "file_data"] {
            let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "mcp__mail__read",
                "tool_response": {"subject": "Refund", key: format!("Contact {PERSON} at {EMAIL}")}});
            let out = answer(&mut vault, &event).unwrap();
            let text = out["hookSpecificOutput"]["updatedToolOutput"][key].as_str().unwrap_or("");
            assert!(text.contains("[PRIVATE_EMAIL_") && !text.contains(EMAIL) && !text.contains(PERSON), "{key}: {out}");
        }
        // Claude Code's Read returns an image's bytes under `base64`; they stay as they are
        let image = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "Read",
            "tool_response": {"type": "image", "file": {"base64": format!("Contact {PERSON} at {EMAIL}"), "type": "image/png"}}});
        assert_eq!(answer(&mut vault, &image).unwrap(), json!({}));
    }

    #[test]
    fn skips_media_data_redacts_text_data_and_guards_prompts() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        // image payload with `data` field stays untouched
        let img = json!({
            "hook_event_name": "PostToolUse",
            "session_id": "sess-1",
            "tool_name": "Read",
            "tool_response": {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="}
        });
        assert_eq!(answer(&mut vault, &img).unwrap(), json!({}));

        // ordinary JSON tool response with `data` field still gets redacted
        let text_data = json!({
            "hook_event_name": "PostToolUse",
            "session_id": "sess-1",
            "tool_name": "mcp_query",
            "tool_response": {"data": "Contact Maria Gonzalez at maria.gonzalez@gmail.com"}
        });
        let out = answer(&mut vault, &text_data).unwrap();
        let rewritten = out["hookSpecificOutput"]["updatedToolOutput"]["data"].as_str().unwrap();
        assert!(!rewritten.contains("maria.gonzalez@gmail.com"));
        assert!(rewritten.contains("[PRIVATE_EMAIL_"));

        // UserPromptSubmit passes normal prompts and blocks high-confidence secrets without echoing them
        let ok_prompt = json!({"hook_event_name": "UserPromptSubmit", "session_id": "sess-1", "prompt": "Set max_tokens=4096 and email Maria Gonzalez."});
        assert_eq!(answer(&mut vault, &ok_prompt).unwrap(), json!({}));

        let secret = concat!("sk_", "live_51HxQ2bEXAMPLEq7Wm3Tn8Vy");
        let bad_prompt = json!({"hook_event_name": "UserPromptSubmit", "session_id": "sess-1", "prompt": format!("Use {secret} to test billing")});
        let blocked = answer(&mut vault, &bad_prompt).unwrap();
        assert_eq!(blocked["decision"], "block");
        assert!(!blocked.to_string().contains(secret));
    }

    /// A value that a built-in tool's output schema fixes, such as the `type` of what Read returns or the `status` of
    /// a TodoWrite item, stays as it is when it equals a value on the replace list. The same word elsewhere in the
    /// output is replaced.
    #[test]
    fn keeps_format_fields_of_built_in_tools() {
        let lists = std::env::temp_dir().join(format!("holdback-format-fields-{}.json", std::process::id()));
        std::fs::write(&lists, r#"{"replace": ["text", "pending", "file", "content"]}"#).unwrap();
        let vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &lists.with_extension("values.json"));
        std::fs::remove_file(lists).unwrap();
        let mut vault = vault.unwrap();
        let read = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "Read", "tool_response": {"type": "text",
            "file": {"filePath": "notes.md", "content": format!("Mail {EMAIL} the text."), "numLines": 1, "startLine": 1, "totalLines": 1}}});
        let todo = json!({"content": "Answer the pending mail", "status": "pending", "activeForm": "Answering the pending mail"});
        let todos = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "TodoWrite",
            "tool_response": {"oldTodos": [], "newTodos": [todo]}});
        let (read, todos) = (answer(&mut vault, &read).unwrap(), answer(&mut vault, &todos).unwrap());
        let (read, todo) = (&read["hookSpecificOutput"]["updatedToolOutput"], &todos["hookSpecificOutput"]["updatedToolOutput"]["newTodos"][0]);
        assert_eq!(read["type"], "text");
        assert_eq!(todo["status"], "pending");
        let content = read["file"]["content"].as_str().unwrap();
        assert!(content.contains("[PRIVATE_VALUE_") && !content.contains(EMAIL), "{content}");
        assert!(todo["content"].as_str().unwrap().contains("[PRIVATE_VALUE_"), "{todo}");
    }

    #[test]
    fn plugin_checks_verified_tools_before_execution() {
        let plugin: Value = serde_json::from_str(include_str!("../../../plugins/claude-code/hooks/hooks.json")).unwrap();
        let rules: Vec<_> = plugin["hooks"]["PreToolUse"].as_array().unwrap().iter().map(|entry| {
            (fancy_regex::Regex::new(entry["matcher"].as_str().unwrap()).unwrap(), entry["hooks"][0]["command"].as_str().unwrap())
        }).collect();
        let supported = super::WITHHELD.lines().map(|line| {
            let (name, _) = line.split_once('\t').unwrap();
            (if name == "MCP" { "mcp__demo__lookup" } else { name }, " PreToolUse")
        });
        for (name, suffix) in supported.chain(["Agent", "ReadExtra", "MCP", "FutureTool"].map(|n| (n, " PreToolUse unsupported"))) {
            let mut matches = rules.iter().filter(|(matcher, _)| matcher.is_match(name).unwrap());
            assert!(matches.next().is_some_and(|(_, command)| command.ends_with(suffix)), "{name}");
            assert!(matches.next().is_none(), "{name}");
        }
    }

    #[test]
    fn plugin_and_hook_support_the_same_withheld_outputs() {
        let plugin: Value = serde_json::from_str(include_str!("../../../plugins/claude-code/hooks/hooks.json")).unwrap();
        // next.sh brings messages from the workbench and has no part in this.
        let checks = |e: &&Value| e["hooks"][0]["command"].as_str().unwrap().contains("/hook.sh ");
        let entries: Vec<&Value> = plugin["hooks"]["PostToolUse"].as_array().unwrap().iter().filter(checks).collect();
        assert_eq!(entries.len(), super::WITHHELD.lines().count());
        for line in super::WITHHELD.lines() {
            let (tool, template) = line.split_once('\t').unwrap();
            serde_json::from_str::<Value>(template).unwrap();
            let matcher = if tool == "MCP" { "^mcp__".to_string() } else { format!("^{tool}$") };
            let entry = entries.iter().find(|e| e["matcher"] == matcher).unwrap();
            assert!(entry["hooks"][0]["command"].as_str().unwrap().ends_with(&format!(" PostToolUse {tool}")));
        }
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        for tool in ["FutureTool", "MCP", "TaskCreate"] {
            assert!(denies(&answer(&mut vault, &call(Some("sess-A"), tool, "ordinary")).unwrap()));
        }
    }

    #[test]
    fn a_withheld_result_grants_no_new_session_permissions() {
        let (mut vault, ph, _) = session_a();
        for data in [json!({(EMAIL):1,(&ph):2}), json!({(&ph):2,(EMAIL):1})] {
            let event = json!({"session_id":"other","hook_event_name":"PostToolUse","tool_name":"mcp__test__result","tool_response":data});
            let withheld = answer(&mut vault, &event).unwrap();
            assert!(withheld["hookSpecificOutput"]["updatedToolOutput"].as_str().unwrap().contains("withheld"));
            assert!(denies(&answer(&mut vault, &call(Some("other"), "Read", &ph)).unwrap()));
            let mut serialized = event.clone();
            serialized["tool_response"] = json!(data.to_string());
            let output = answer(&mut vault, &serialized).unwrap();
            assert!(output["hookSpecificOutput"]["updatedToolOutput"].as_str().unwrap().contains("withheld"));
            let fallback = unavailable(&event, Unanswered::NotRunning);
            assert!(fallback["hookSpecificOutput"]["updatedToolOutput"].is_string());
        }
        let mut pre = call(Some("other"), "Read", "file");
        pre["tool_input"] = json!({(&ph):"file"});
        assert!(denies(&answer(&mut vault, &pre).unwrap()));
        pre["session_id"] = json!("sess-A");
        for data in [json!({(EMAIL):1,(&ph):2}), json!({(&ph):2,(EMAIL):1})] {
            pre["tool_input"] = data;
            assert!(denies(&answer(&mut vault, &pre).unwrap()));
        }
        pre["tool_input"] = json!({(&ph):7});
        assert_eq!(answer(&mut vault, &pre).unwrap()["hookSpecificOutput"]["updatedInput"][EMAIL], 7);
    }

    #[test]
    fn questions_keep_their_answers_and_unchecked_keys_are_withheld() {
        let (mut vault, _, _) = session_a();
        let question = format!("Contact {EMAIL}?");
        let event = json!({"session_id":"sess-A","hook_event_name":"PostToolUse","tool_name":"AskUserQuestion",
            "tool_response":{"questions":[{"kind":"text","question":question}],"answers":{(&question):"yes"}}});
        let output = &answer(&mut vault, &event).unwrap()["hookSpecificOutput"]["updatedToolOutput"];
        let safe = output["questions"][0]["question"].as_str().unwrap();
        assert!(!safe.contains(EMAIL));
        assert_eq!(output["answers"][safe], "yes");
        for tool in ["Read", "Bash", "Grep", "AskUserQuestion", "mcp__demo__list", "UnknownTool"] {
            let event = json!({"hook_event_name":"PostToolUse","tool_name":tool,"tool_response":{"PrivateLogin":"words", "count":424242}});
            let output = unavailable(&event, Unanswered::NotRunning);
            assert!(!output.to_string().contains("PrivateLogin") && !output.to_string().contains("424242"));
        }
    }

    /// A withheld output keeps the values that the tool's output schema fixes, such as the `mode` of what Grep
    /// returns, and withholds the rest.
    #[test]
    fn a_withheld_output_keeps_format_fields() {
        let grep = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "Grep", "tool_response":
            {"mode": "content", "numFiles": 1, "filenames": ["notes.md"], "content": format!("notes.md:1:Mail {EMAIL}"), "numLines": 1}});
        let withheld = unavailable(&grep, Unanswered::NotRunning);
        let out = &withheld["hookSpecificOutput"]["updatedToolOutput"];
        assert_eq!(out["mode"], "content");
        assert_eq!(out["numFiles"], 0);
        assert!(out["content"].as_str().unwrap().starts_with("[withheld: ") && !out.to_string().contains(EMAIL), "{out}");
    }

    /// Whatever keeps the local process from checking an event, a PreToolUse call is denied and PostToolUse output is
    /// withheld, and the answer holds nothing of the tool's input or output.
    #[test]
    fn every_unchecked_event_fails_closed() {
        let pre = json!({"hook_event_name": "PreToolUse", "session_id": "sess-1", "tool_name": "Bash", "tool_input": {"command": format!("mail {EMAIL} < notes.txt")}});
        let post = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "Bash", "tool_input": {"command": "cat notes.txt"},
            "tool_response": {"stdout": format!("Reach {PERSON} at {EMAIL}"), "stderr": "", "interrupted": false}});
        let reasons: [fn() -> Unanswered; 7] =
            [|| Unanswered::Lists, || Unanswered::NotRunning, || Unanswered::Refused, || Unanswered::Older, || Unanswered::Late, || Unanswered::OlderServer, || Unanswered::Failed];
        for (i, why) in reasons.iter().enumerate() {
            let denied = unavailable(&pre, why());
            assert!(denies(&denied) && denied["hookSpecificOutput"].get("updatedInput").is_none(), "reason {i}: {denied}");
            let withheld = unavailable(&post, why());
            let stdout = withheld["hookSpecificOutput"]["updatedToolOutput"]["stdout"].as_str().unwrap_or("");
            assert!(stdout.starts_with("[withheld: "), "reason {i}: {withheld}");
            for answer in [denied, withheld] {
                let text = answer.to_string();
                assert!(!text.contains(EMAIL) && !text.contains(PERSON) && !text.contains("notes.txt"), "reason {i}: {text}");
            }
        }
    }
}
