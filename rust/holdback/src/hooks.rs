//! Hook mode: Claude Code hook events in, hook answers out.
//!
//! For a session that cannot be routed through the proxy, such as one in the Claude desktop app. A PostToolUse
//! hook replaces private values in what a tool returned before the model sees it and hands the placeholders it
//! wrote to the event's session. A PreToolUse hook puts the session's values back into what a tool that acts on
//! local files and processes is about to receive, and denies the call if its input holds a known placeholder that
//! holdback did not give the session and that no tool output in the session held as text. A MessageDisplay hook
//! puts the session's values back into the text shown to the user.
//!
//! What the user types is sent as they typed it, but for keys, passwords and the numbers of cards, bank accounts and
//! persons: they decide what to tell the model. A tool that does its work away from this computer, such as one of an MCP
//! server, gets the value of a placeholder only if the user or that server gave it to the agent.
//!
//! Much of what reaches the model passes no such hook: the system prompt, what the user types, files that Claude Code
//! attaches by itself, the error of a failed tool call. So the plugin's module `module.ts` shows holdback each request as
//! Claude Code is about to send it, and sends what holdback makes of it or nothing. A Claude Code that does not let the
//! module see its requests leaves these texts as they are, and the user is told once. There, what a failed Bash command
//! printed is checked before that, by `hook_failed` in `main.rs`.
use crate::checked_json::parse as checked_json;
use crate::protocols::{HOOK_NOTE, Kind, NOTE, is_media_object, new_texts, redact_own_request};
use crate::vault::{HookDelivery, PASTED, Scope, TYPED, Vault};
use anyhow::{Context, Result, ensure};
use memchr::memmem;
use serde_json::{Value, json};
use std::collections::HashSet;

/// Tools whose reports reach the model without a hook. They run only in a session whose requests holdback checks.
const UNSEEN: &[&str] = &["Monitor"];

/// What the user is told once in a session whose requests holdback does not see.
const REQUESTS_UNSEEN: &str = "It checks only what tools return in this session, because Claude Code does not show it what it sends. What you type, \
instruction files and files that Claude Code attaches by itself go out as they are. To have them checked, update Claude Code to 2.1.328 or later and the \
holdback plugin to 1.2.0, and start a new session. This is not possible with a Team or Enterprise account or on a managed computer.";

/// Local tools that receive restored arguments. Other tools receive placeholders.
const RESTORES: &[&str] = &[
    "Bash",
    "Read",
    "Write",
    "Edit",
    "Glob",
    "Grep",
    "AskUserQuestion",
    "NotebookEdit",
    "SendUserFile",
    "EnterWorktree",
    "LSP",
];

/// Single arguments of other tools that receive the value too, in a session whose requests holdback checks: the command of a
/// Monitor, and the names by which a tool finds something that Claude Code lists to the model, such as a skill. When there is
/// no such thing, the tool's error repeats the name, and only the check of the request sees that. Claude Code looks for a skill
/// before it asks the hook, so it takes the `ToolCall` of `module.ts` to find one.
const NAMES: &[(&str, &str)] = &[("Agent", "subagent_type"), ("Monitor", "command"), ("SendMessage", "to"), ("Skill", "skill"), ("ToolSearch", "query")];

/// The name under which `EntryMeta::known_to` holds the MCP server of `tool`. Names can hold two underscores in a row, so what
/// stands before the last two counts: rather two servers for one than one for two.
fn server(tool: &str) -> String {
    tool.strip_prefix("mcp__").and_then(|rest| rest.rsplit_once("__")).map_or(String::new(), |(server, _)| format!("mcp__{server}"))
}

/// Whose values go to a tool that is not one of `RESTORES`: those of the user, who wants something done with them, and those of
/// the tool's own server, which has them already. What the user only pasted does not go where a model reads it, such as
/// into a web search or into another session that a tool of the desktop app starts. Where nobody checks the requests, a server
/// does not get its own values back, because nobody would check the error of a call that fails either.
fn givers<'a>(tool: &str, server: &'a str, checked: bool) -> Vec<&'a str> {
    let read_by_a_model = tool != "WebFetch" && server.is_empty() || server.starts_with("mcp__ccd_") || server == "mcp__scheduled-tasks";
    let mut givers = vec![TYPED];
    givers.extend((!read_by_a_model).then_some(PASTED));
    givers.extend(checked.then_some(server));
    givers
}

/// What the user typed of a prompt, and the lines that they pasted. Claude Code puts a paste of more than three lines in a tag,
/// and a prompt that is very long without one holds a paste too. Where no person types, a program wrote the prompt, maybe from
/// a file, so all of it counts as pasted. So does what stands in another tag, such as the lines that are selected in an editor.
/// A tag with a hyphen is one of Claude Code's own, such as `task-notification`, and what it holds is neither.
fn from_user(event: &Value, typed_by_a_person: bool) -> (String, String) {
    const LONG: usize = 2_000;
    let prompt = event["prompt"].as_str().unwrap_or("");
    let (mut typed, mut pasted, mut at) = (String::new(), String::new(), 0);
    while let Some(tag) = prompt[at..].find('<').map(|i| at + i) {
        typed.push_str(&prompt[at..tag]);
        let rest = &prompt[tag + 1..];
        // A tag is short. To look further takes long in a text that only seems to have some.
        let opening: String = rest.chars().take(200).collect();
        let name: String = opening.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).collect();
        // The end of a paste repeats the ID of its beginning, so that the pasted text cannot end it.
        let find = |end: &str| memmem::find(rest.as_bytes(), end.as_bytes()).map(|i| tag + 1 + i);
        let end = opening.split_once('>').filter(|_| name.starts_with(char::is_alphabetic)).and_then(|(whole, _)| find(&format!("</{whole}>")).or_else(|| find(&format!("</{name}"))));
        at = match end {
            Some(end) => {
                let end = prompt[end..].find('>').map_or(prompt.len(), |i| end + i + 1);
                if !name.contains('-') {
                    // whole lines, as the request holds them
                    let (from, to) = (prompt[..tag].rfind('\n').map_or(0, |i| i + 1), prompt[end..].find('\n').map_or(prompt.len(), |i| end + i));
                    pasted.push_str(&prompt[from..to]);
                    pasted.push('\n');
                }
                typed.push('\n');
                end
            }
            None => {
                typed.push('<');
                tag + 1
            }
        };
        if typed.len() > 4 * LONG {
            return (String::new(), prompt.to_owned());
        }
    }
    typed.push_str(&prompt[at..]);
    if typed_by_a_person && typed.chars().count() <= LONG { (typed, pasted) } else { (String::new(), typed + "\n" + &pasted) }
}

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

/// The members of a built-in tool's output whose values Claude Code's output schemas fix to a literal or an enum, and
/// the IDs that Claude Code makes itself, as paths from the output's root that pass over arrays. Claude Code checks a
/// PostToolUse replacement of a built-in tool's output against the tool's schema and sends the original output when it
/// does not fit, and a task or an agent is found again only by its ID, so hook mode leaves these values as they are.
/// MCP tools' outputs are not checked.
const FORMAT_FIELDS: &[(&str, &[&str])] = &[
    ("Agent", &["status", "handback", "content/type", "agentId", "taskId"]),
    ("Artifact", &["artifact_id", "version", "artifacts/rel", "artifacts/role"]),
    ("AskUserQuestion", &["questions/kind"]),
    ("Bash", &["gitOperation/commit/kind", "gitOperation/branch/action", "gitOperation/pr/action", "backgroundTaskId"]),
    ("CronCreate", &["id"]),
    ("CronDelete", &["id"]),
    ("CronList", &["jobs/id"]),
    ("DesignSync", &["method"]),
    ("Edit", &["gitDiff/status"]),
    ("ExitWorktree", &["action"]),
    ("GetTask", &["status", "result/content/type"]),
    ("Grep", &["mode"]),
    ("LSP", &["operation"]),
    ("ListAgents", &["sections/kind", "sections/rows/type", "sections/rows/status", "sections/rows/id", "sections/rows/ref"]),
    ("NotebookEdit", &["cell_type"]),
    ("OfferChromeSetup", &["outcome"]),
    ("Projects", &["method"]),
    ("PublishPlugin", &["state"]),
    ("PushNotification", &["disabledReason"]),
    ("Read", &["type", "source", "file/type", "pages/mediaType"]),
    ("ReadNotifications", &["notifications/notification_id"]),
    ("ReportFindings", &["level", "findings/verdict", "findings/outcome", "findings/severity"]),
    ("SendMessage", &["resumedAgentId", "revivedAgentId", "msg_id", "pin/id", "pin/ref"]),
    ("SendUserFile", &["display", "attachments/file_uuid", "attachments/content_sha256"]),
    ("ShareOnboardingGuide", &["status"]),
    ("Skill", &["status", "agentId"]),
    ("SuggestPluginInstall", &["trigger"]),
    ("SuggestSkills", &["trigger"]),
    ("TaskGet", &["task/status"]),
    ("TaskList", &["tasks/status"]),
    ("TaskStop", &["task_id", "task_type"]),
    ("TodoWrite", &["oldTodos/status", "newTodos/status"]),
    ("WebSearch", &["results/tool_use_id"]),
    ("Workflow", &["status", "taskType", "taskId", "runId"]),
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
        ("Agent", []) => matches!(key, "prompt" | "description" | "content" | "outputFile" | "resolvedModel" | "usage" | "toolStats" | "toolsUsed" | "worktreePath" | "worktreeBranch"),
        ("Agent", [p]) if p == "content" => matches!(key, "text" | "citations"),
        ("Agent", [p, ..]) if p == "usage" || p == "toolStats" => true,
        ("Skill", []) => matches!(key, "success" | "commandName" | "allowedTools" | "model" | "result"),
        ("WebSearch", []) => matches!(key, "query" | "results" | "durationSeconds" | "searchCount"),
        ("WebSearch", [p]) if p == "results" => key == "content",
        ("WebSearch", [p, q]) if p == "results" && q == "content" => matches!(key, "title" | "url" | "snippet"),
        ("WebFetch", []) => matches!(key, "bytes" | "code" | "codeText" | "result" | "durationMs" | "url"),
        ("TaskStop", []) => matches!(key, "message" | "command"),
        ("SendMessage", []) => matches!(key, "success" | "message" | "display" | "pin"),
        ("Workflow", []) => matches!(key, "workflowName" | "summary" | "transcriptDir" | "scriptPath" | "warning" | "error"),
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

/// Keys whose values are often fixed words, such as the `status` of a task.
const WORD_KEYS: &[&str] = &["type", "status", "kind", "mode", "action", "level", "state", "role", "method", "operation", "outcome", "display"];

/// What a built-in tool returned without its texts and numbers. Fixed words, IDs and the names of members stay, so that
/// Claude Code takes it for an output of the tool.
fn emptied(tool: &str, v: &Value, path: &mut Vec<String>, marker: &str) -> Value {
    let named = |s: &str| s.len() <= 32 && s.starts_with(|c: char| c.is_ascii_lowercase()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let word = |s: &str| s.len() <= 24 && s.bytes().all(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'-'));
    match v {
        Value::String(s) if schema_path(tool, path, None) || path.last().is_some_and(|k| WORD_KEYS.contains(&k.as_str())) && word(s) => v.clone(),
        Value::String(_) => json!(marker),
        Value::Number(_) => json!(0),
        Value::Array(a) => a.iter().map(|x| emptied(tool, x, path, marker)).collect(),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| {
            path.push(k.clone());
            let x = emptied(tool, x, path, marker);
            path.pop();
            (if named(k) { k.clone() } else { "withheld".into() }, x)
        }).collect()),
        _ => v.clone(),
    }
}

fn withhold(event: &Value, reason: &str) -> Value {
    let marker = format!("[withheld: {reason}]");
    let Some(template) = withheld_template(event) else {
        // No one has checked that Claude Code takes this replacement. If it does not, it sends the original with its next
        // request, so the turn ends here.
        let tool = event["tool_name"].as_str().unwrap_or("a tool");
        let mut answer = specific("PostToolUse", "updatedToolOutput", emptied(tool, &event["tool_response"], &mut Vec::new(), &marker));
        answer["continue"] = json!(false);
        answer["stopReason"] = json!(format!("holdback stopped here: it could not check what {tool} returned ({reason}). If that may hold private values, go on in a new session."));
        return answer;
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
pub fn texts(event: &Value, vault: &Vault) -> Vec<String> {
    let mut texts = vec![];
    if event["hook_event_name"] == "Request" {
        texts = new_texts(Kind::Anthropic, &event["body"], |text| vault.classified(text));
        texts.retain(|text| !vault.was_given(text, event["session_id"].as_str().unwrap_or("")));
        return texts;
    }
    if event["hook_event_name"] == "UserPromptSubmit" {
        texts.push(from_user(event, event["typed"] == true).0);
    } else if rewritten(event) {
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
    if let (Some(session), Some(folder)) = (session, event["cwd"].as_str()) {
        vault.works_in(folder, session);
    }
    Ok(match name {
        "PostToolUse" if rewritten(event) => {
            if let (Some(session), true) = (session, event["tool_name"] == "AskUserQuestion") {
                let said = &event["tool_response"];
                let answers = said["answers"].as_object().into_iter().flatten().map(|(_, answer)| answer);
                let notes = said["annotations"].as_object().into_iter().flatten().map(|(_, note)| &note["notes"]);
                for answer in answers.chain(notes).chain([&said["response"]]).filter_map(Value::as_str) {
                    vault.type_in(answer, session)?;
                }
            }
            let server = server(event["tool_name"].as_str().unwrap_or(""));
            if let Some(session) = session {
                vault.expect(&event["tool_input"], &texts(event, vault), session, !server.is_empty());
            }
            let mut delivery = HookDelivery::from(server);
            match rewrite_output(event, |s| vault.redact_hook(s, session, &mut delivery)) {
                Err(_) => withhold(event, "holdback could not preserve the tool output"),
                Ok((out, changed)) => {
                    if let (Some(session), Some(content)) = (session, out.pointer("/file/content").and_then(Value::as_str)) {
                        vault.numbered(content, out["file"]["startLine"].as_u64().unwrap_or(1), session, &mut delivery);
                    }
                    vault.deliver(session, delivery)?;
                    if changed { specific(name, "updatedToolOutput", out) } else { json!({}) }
                }
            }
        }
        // The whole request, as Claude Code is about to send it. `body` is null when it can go as it is. A holdback that does
        // not know this event answers with an empty object.
        "Request" => {
            let body = redact_own_request(event["body"].clone(), session.context("a request without a session")?, vault)?;
            json!({"body": if body == event["body"] { Value::Null } else { body }})
        }
        "PreToolUse" | "ToolCall" if UNSEEN.contains(&event["tool_name"].as_str().unwrap_or("")) && !vault.checks_requests(session) => {
            json!({"hookSpecificOutput":{"hookEventName":name,"permissionDecision":"deny",
                "permissionDecisionReason":"holdback cannot check what this tool reports, because its lines reach the model without a hook. Run the command with Bash in the background instead, and read its output file."}})
        }
        "PreToolUse" | "ToolCall" => {
            let tool = event["tool_name"].as_str().unwrap_or("");
            let (local, server) = (RESTORES.contains(&tool), server(tool));
            let givers = givers(tool, &server, vault.checks_requests(session));
            let (all, known) = (Scope::Session(session), Scope::Known(session.unwrap_or(""), &givers));
            let named = NAMES.iter().find(|(name, _)| *name == tool && vault.checks_requests(session)).map(|(_, key)| *key);
            if tool == "WebSearch" && let (Some(query), Some(session)) = (event["tool_input"]["query"].as_str(), session) {
                vault.look_up(query, session, &known);
            }
            let (mut input, mut foreign) = (event["tool_input"].clone(), HashSet::new());
            let changed = map_strings(&mut input, &mut Vec::new(), &[], &mut |path, s, _| {
                if local {
                    foreign.extend(vault.foreign(s, session));
                }
                let scope = if local || named.is_some_and(|key| path == [key]) { &all } else { &known };
                Ok(vault.restore(s, false, scope).0)
            });
            if changed.is_err() {
                json!({"hookSpecificOutput":{"hookEventName":name,"permissionDecision":"deny","permissionDecisionReason":"holdback could not preserve all tool arguments"}})
            } else if !foreign.is_empty() {
                denied(tool, foreign.len())
            } else if matches!(changed, Ok(true)) {
                // When a command ends in the background, a notice names its description, or else the command itself, and no
                // hook sees that notice.
                let shown = ["description", "command"].iter().map(|key| &event["tool_input"][key]).find(|v| v.is_string());
                if tool == "Bash" && let Some(shown) = shown {
                    input["description"] = shown.clone();
                }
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
        "UserPromptSubmit" => {
            let prompt = event["prompt"].as_str().unwrap_or("");
            if let Some(session) = session {
                // What is piped into a terminal's `claude` is its first prompt. After that the user types.
                let piped = vault.first_prompt(session) && event["piped"] == true;
                let (typed, pasted) = from_user(event, event["typed"] == true && !piped);
                vault.paste_in(&pasted, session);
                vault.type_in(&typed, session)?;
            }
            let found = vault.count_high_confidence_secrets(prompt);
            // Until a request of this session has passed, nobody knows whether holdback will see the one with this prompt.
            if found == 0 || vault.checks_requests(session) {
                json!({})
            } else {
                eprintln!("hook UserPromptSubmit: stopped a prompt with {found} high-confidence secrets");
                json!({"decision": "block", "reason": "holdback stopped this message, because it holds a key or a password and holdback does not know yet whether it can replace \
what you type in this session. Put it in a file that the agent reads, or send it after the first answer. If it is neither a key nor a password, `holdback keep` lets it through."})
            }
        },
        // A hook cannot change the output of a failed call. The request that holds it is checked, or else the user is told.
        "PostToolUseFailure" if vault.checks_requests(session) => {
            let elsewhere = !server(event["tool_name"].as_str().unwrap_or("")).is_empty();
            vault.expect(&event["tool_input"], &[event["error"].as_str().unwrap_or("").to_owned()], session.unwrap_or(""), elsewhere);
            json!({})
        }
        "PostToolUseFailure" => match vault.count(event["error"].as_str().unwrap_or(""))? {
            0 => json!({}),
            sent => {
                let tool = event["tool_name"].as_str().unwrap_or("tool");
                eprintln!("hook PostToolUseFailure {tool}: {sent} private values sent as is");
                json!({"systemMessage": format!("holdback: the output of a failed {tool} call held {sent} private values and was sent as is. Claude Code does not let a hook change the output of a failed call.")})
            }
        },
        "SessionStart" => {
            // The same session can go on in another Claude Code. `module.ts` says which one runs, and only a later one shows it
            // its requests.
            let session = session.unwrap_or("");
            vault.forget_checked(session);
            let unseen = event["client"].as_str().is_none_or(|client| crate::setup::older(client, crate::setup::SHOWS_REQUESTS)) && vault.first_seen_unchecked(session);
            let mut out = specific(name, "additionalContext", json!([NOTE, HOOK_NOTE].concat()));
            out["systemMessage"] = json!(["holdback: on, in hook mode.", REQUESTS_UNSEEN][..1 + usize::from(unseen)].join(" "));
            out
        }
        _ => json!({}),
    })
}

/// Adds to an answer that this session's requests go out unseen, once. The first tool call and the end of a turn follow a
/// request, so holdback knows by then.
pub fn tell_unchecked(vault: &mut Vault, event: &Value, answer: &mut Value) {
    if (event["hook_event_name"] == "PreToolUse" || event["hook_event_name"] == "Stop")
        && answer.get("systemMessage").is_none()
        && event["session_id"].as_str().is_some_and(|session| vault.first_seen_unchecked(session))
    {
        answer["systemMessage"] = json!(format!("holdback: {REQUESTS_UNSEEN}"));
    }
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
        "Request" => json!({"error": format!("holdback has to check each request, but {cause}. So it was not sent. {fix}, or switch hook mode off.")}),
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
        // the session is one whose requests holdback checks, so that no tool is refused for what it reports
        answer(&mut vault, &request("sess-A", json!([]))).unwrap();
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
                    for key in ["prompt", "command"] {
                        let input = answer["hookSpecificOutput"]["updatedInput"][key].to_string();
                        assert!(input.contains(EMAIL) && !input.contains(&ph), "{} did not get the value", $tool);
                    }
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
        send_user_file_gets_values: "SendUserFile",
        enter_worktree_gets_values: "EnterWorktree",
        lsp_gets_values: "LSP",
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

    /// A skill, an agent or a tool whose name was replaced in Claude Code's own list is found by its real name. What goes on to
    /// a model beside it keeps the placeholder.
    #[test]
    fn a_listed_name_finds_what_it_names() {
        let (mut vault, ph, _) = session_a();
        // where nobody checks the request, the error about a name that does not exist would carry the value away
        let early = json!({"hook_event_name": "ToolCall", "session_id": "sess-A", "tool_name": "Skill", "tool_input": {"skill": ph}});
        assert_eq!(answer(&mut vault, &early).unwrap(), json!({}));
        answer(&mut vault, &request("sess-A", json!([]))).unwrap();
        for (tool, key) in super::NAMES {
            for name in ["PreToolUse", "ToolCall"] {
                let event = json!({"hook_event_name": name, "session_id": "sess-A", "tool_name": tool, "tool_input": {*key: format!("notes:{ph}"), "prompt": ph}});
                let input = &answer(&mut vault, &event).unwrap()["hookSpecificOutput"]["updatedInput"];
                assert_eq!((&input[*key], &input["prompt"]), (&json!(format!("notes:{EMAIL}")), &json!(ph)), "{tool} at {name}");
            }
        }
    }

    /// MCP tools, the desktop app's session tools, tools left out on purpose and tools that no list names receive
    /// the placeholder.
    #[test]
    fn mcp_and_other_tools_keep_placeholders() {
        let session_tools = ["mcp__ccd_session__start_session", "mcp__ccd_session__hand_off_to_session", "mcp__ccd_session_mgmt__send_message"];
        let built_in = ["ListAgents", "ReportFindings", "ToolSearch", "TaskStop", "PushNotification", "PowerShell", "ExitPlanMode"];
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
            let input = answer(&mut vault, &event).unwrap()["hookSpecificOutput"]["updatedInput"]["command"].to_string();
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

    /// The plugin asks about every tool before it runs, and shows holdback what each of them returned once. The name that
    /// it passes on finds the fixed text of the tool when no holdback answers.
    #[test]
    fn the_plugin_checks_every_tool() {
        let plugin: Value = serde_json::from_str(include_str!("../../../plugins/claude-code/hooks/hooks.json")).unwrap();
        // next.sh brings messages from the workbench and has no part in this.
        let checks = |event: &str| -> Vec<(String, String)> {
            let groups = plugin["hooks"][event].as_array().unwrap().iter();
            groups.map(|e| (e["matcher"].as_str().unwrap().to_string(), e["hooks"][0]["command"].as_str().unwrap().to_string())).filter(|(_, command)| command.starts_with("\"${CLAUDE_PLUGIN_ROOT}/hooks/hook.sh\" ")).collect()
        };
        let before = checks("PreToolUse");
        assert!(before.len() == 1 && before[0].0 == "*" && before[0].1.ends_with(" PreToolUse"), "{before:?}");
        let after = checks("PostToolUse");
        let fixed: Vec<&str> = super::WITHHELD.lines().map(|line| line.split_once('\t').unwrap().0).collect();
        assert_eq!(after.len(), fixed.len() + 1);
        let tools = fixed.iter().map(|&name| if name == "MCP" { ("mcp__demo__lookup", name) } else { (name, name) });
        for (tool, passed_on) in tools.chain(["CronList", "ReadExtra", "FutureTool", "MCP"].map(|name| (name, "other"))) {
            let found: Vec<_> = after.iter().filter(|(matcher, _)| fancy_regex::Regex::new(matcher).unwrap().is_match(tool).unwrap()).collect();
            assert!(found.len() == 1 && found[0].1.ends_with(&format!(" PostToolUse {passed_on}")), "{tool}: {found:?}");
        }
        for line in super::WITHHELD.lines() {
            serde_json::from_str::<Value>(line.split_once('\t').unwrap().1).unwrap();
        }
    }

    /// Without a holdback command the plugin's script answers itself: no tool runs, a result with a fixed text is withheld,
    /// and any other ends the turn.
    #[test]
    fn the_plugin_answers_when_holdback_is_gone() {
        let plugin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/claude-code");
        let said = |args: &[&str]| -> Value {
            let mut script = std::process::Command::new("sh");
            script.arg(plugin.join("hooks/hook.sh")).args(args).stdin(std::process::Stdio::null()).env_clear();
            let out = script.envs([("PATH", "/usr/bin:/bin"), ("HOME", "/nonexistent"), ("HOLDBACK_HOOKS", "1")]).env("CLAUDE_PLUGIN_ROOT", &plugin).output().unwrap();
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {}", String::from_utf8_lossy(&out.stdout)))
        };
        assert!(denies(&said(&["PreToolUse"])));
        for line in super::WITHHELD.lines() {
            let (tool, template) = line.split_once('\t').unwrap();
            let answer = said(&["PostToolUse", tool]);
            assert_eq!(answer["hookSpecificOutput"]["updatedToolOutput"], serde_json::from_str::<Value>(template).unwrap(), "{tool}");
        }
        assert_eq!(said(&["PostToolUse", "other"])["continue"], false);
    }

    /// What `session` is about to send: the messages after a system prompt that names the person.
    fn request(session: &str, messages: Value) -> Value {
        json!({"hook_event_name": "Request", "session_id": session, "body": {"model": "m", "metadata": {"user_id": "u"},
            "system": [{"type": "text", "text": format!("Git user: {PERSON}")}], "messages": messages}})
    }

    /// Whatever a request of Claude Code holds, no value leaves: what the user typed, an error, a note about a changed file.
    /// The same value has one placeholder, that of a tool's result included, and it restores in that session alone.
    #[test]
    fn a_whole_request_leaves_without_values() {
        let (mut vault, email, person) = session_a();
        let kept = json!([{"type": "thinking", "thinking": format!("Mail {EMAIL}"), "signature": "c2ln"}, {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "cat a"}}]);
        let mut messages = json!([{"role": "user", "content": [{"type": "text", "text": format!("Mail {EMAIL} today")}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}}]},
            {"role": "assistant", "content": kept},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "is_error": true, "content": format!("Exit code 3\n{EMAIL}")}]},
            {"role": "system", "content": format!("Note: a.txt changed on disk. Here are the relevant changes:\n1\t{EMAIL}")}]);
        let sent = answer(&mut vault, &request("sess-A", messages.clone())).unwrap()["body"].clone();
        assert_eq!(sent["system"][0]["text"], format!("Git user: {person}"));
        assert_eq!(sent["messages"][0]["content"][0]["text"], format!("Mail {email} today"));
        assert_eq!(sent["messages"][2]["content"][0]["content"], format!("Exit code 3\n{email}"));
        assert!(sent["messages"][3]["content"].as_str().unwrap().ends_with(&email));
        assert_eq!((&sent["messages"][0]["content"][1], &sent["messages"][1], &sent["metadata"]), (&messages[0]["content"][1], &messages[1], &json!({"user_id": "u"})));

        // Sent again with one more message, all that was there stays the same.
        messages.as_array_mut().unwrap().push(json!({"role": "user", "content": "Thanks"}));
        let more = answer(&mut vault, &request("sess-A", messages)).unwrap()["body"].clone();
        assert_eq!(more["messages"].as_array().unwrap()[..4], sent["messages"].as_array().unwrap()[..]);

        // Another session gets the value back only once a request of its own held it.
        assert!(denies(&answer(&mut vault, &call(Some("sess-B"), "Bash", &email)).unwrap()));
        answer(&mut vault, &request("sess-B", json!([{"role": "user", "content": format!("Mail {EMAIL}")}]))).unwrap();
        let input = &answer(&mut vault, &call(Some("sess-B"), "Bash", &email)).unwrap()["hookSpecificOutput"]["updatedInput"];
        assert_eq!(input["command"], format!("echo {EMAIL}"));
    }

    /// A prompt that the user types in `session`.
    fn typed(session: &str, text: &str) -> Value {
        json!({"hook_event_name": "UserPromptSubmit", "session_id": session, "prompt": text, "typed": true})
    }

    /// What `tool` returned in `session`, as the model gets it.
    fn returned(vault: &mut Vault, session: &str, tool: &str, text: &str) -> String {
        let event = json!({"hook_event_name": "PostToolUse", "session_id": session, "tool_name": tool, "tool_response": {"stdout": text, "stderr": "", "interrupted": false}});
        let out = answer(vault, &event).unwrap();
        out.pointer("/hookSpecificOutput/updatedToolOutput/stdout").and_then(Value::as_str).unwrap_or(text).to_string()
    }

    /// What `tool` gets when the model calls it with `text`.
    fn gets(vault: &mut Vault, session: &str, tool: &str, text: &str) -> String {
        let event = json!({"hook_event_name": "PreToolUse", "session_id": session, "tool_name": tool, "tool_input": {"query": text}});
        let out = answer(vault, &event).unwrap();
        out.pointer("/hookSpecificOutput/updatedInput/query").and_then(Value::as_str).unwrap_or(text).to_string()
    }

    /// The text of the only message of a request in `session`, as it is sent.
    fn sent(vault: &mut Vault, session: &str, text: &str) -> String {
        let event = request(session, json!([{"role": "user", "content": text}]));
        let body = answer(vault, &event).unwrap()["body"].take();
        body["messages"][0]["content"].as_str().unwrap_or(text).to_string()
    }

    fn new_vault() -> Vault {
        Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap())
    }

    /// The user decides what to type: it is sent like that, also with words of Claude Code around it, and stays readable in what
    /// tools return in the session. Keys, passwords, the numbers of cards and what the user always replaces are replaced all the
    /// same, and so is whatever else the request holds. The next process knows it too.
    #[test]
    fn what_the_user_types_is_sent_as_typed() {
        let store = std::env::temp_dir().join(format!("holdback-typed-{}/values.json", std::process::id()));
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        std::fs::write(store.with_file_name("lists.json"), json!({"replace": ["Project Heron"]}).to_string()).unwrap();
        let open = || {
            let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), store.with_file_name("lists.json"), &store).unwrap();
            vault.keep_in(store.clone()).unwrap();
            vault
        };
        let mut vault = open();
        let words = format!("Ask {PERSON} at {EMAIL} about the refund.");
        assert_eq!(answer(&mut vault, &typed("sess-A", &words)).unwrap(), json!({}));
        let around = format!("The user sent a new message while you were working:\n{words}\n\nNote: a.txt changed. Now it says:\n1\tMail omar.haddad@example.org\n");
        let said = sent(&mut vault, "sess-A", &around);
        assert!(said.contains(&words) && !said.contains("omar.haddad"), "{said}");
        assert_eq!(returned(&mut vault, "sess-A", "Bash", &format!("owner: {EMAIL}")), format!("owner: {EMAIL}"));
        assert!(!sent(&mut vault, "sess-B", &words).contains(EMAIL), "nobody typed it in the other session");

        let guarded = "Pay for Project Heron with card 4111 1111 1111 1111 and connect to postgres://app:w7Kq9vTz@db.example.org/shop";
        answer(&mut vault, &typed("sess-A", guarded)).unwrap();
        let said = sent(&mut vault, "sess-A", guarded);
        assert!(["Heron", "4111 1111", "w7Kq9vTz"].iter().all(|value| !said.contains(value)) && said.starts_with("Pay for [PRIVATE_VALUE_"), "{said}");
        let used = gets(&mut vault, "sess-A", "mcp__shop__order", &said);
        assert!(used.contains("Project Heron") && !used.contains("4111 1111") && !used.contains("w7Kq9vTz"), "{used}");

        vault.save().unwrap();
        let mut later = open();
        assert_eq!(returned(&mut later, "sess-A", "Bash", &format!("owner: {EMAIL}")), format!("owner: {EMAIL}"));
        assert_eq!(gets(&mut later, "sess-A", "mcp__shop__order", &said), used);
        std::fs::remove_dir_all(store.parent().unwrap()).unwrap();
    }

    /// The name of the project stands in nearly every path. When the detector takes it for a person, hook mode leaves it all the
    /// same, also as a part of a longer name. Hidden as ever are a folder outside the user's home, the home of somebody else, a
    /// folder that the agent goes to later or whose name the session hid already, what stands beside the name, what the user
    /// always replaces, and the name itself once it was a password too.
    #[test]
    fn the_folder_that_a_session_starts_in_keeps_its_name() {
        let home = crate::setup::home_dir().display().to_string();
        let code = |name: &str| format!("{home}/code/{name}");
        let store = std::env::temp_dir().join(format!("holdback-folder-{}/values.json", std::process::id()));
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        std::fs::write(store.with_file_name("lists.json"), r#"{"replace": ["Pelican"]}"#).unwrap();
        let open = || {
            let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), store.with_file_name("lists.json"), &store).unwrap();
            vault.keep_in(store.clone()).unwrap();
            vault
        };
        // A tool returns `text` in a session that began in `folder`. The detector takes `value` for a person.
        let ran = |vault: &mut Vault, session: &str, folder: &str, text: &str, value: &str| {
            let spans = text.match_indices(value).map(|(start, _)| crate::detect::Span { start, end: start + value.len(), label: "private_person".into() }).collect();
            vault.remember(text, spans);
            let event = json!({"hook_event_name": "PostToolUse", "session_id": session, "cwd": folder, "tool_name": "Bash", "tool_response": {"stdout": text, "stderr": "", "interrupted": false}});
            let out = answer(vault, &event).unwrap();
            out.pointer("/hookSpecificOutput/updatedToolOutput/stdout").and_then(Value::as_str).unwrap_or(text).to_string()
        };
        for (folder, name, stays) in [
            (code("harbor"), "harbor", true),
            (code("harbor/src"), "harbor", true),
            (code("other"), "harbor", false),
            (code("Harbor"), "Harbor", false),
            (code("pelican"), "pelican", false),
            ("/srv/harbor".into(), "harbor", false),
            ("/home/harbor/site".into(), "harbor", false),
            (format!("{home}/backup/Users/harbor"), "harbor", false),
        ] {
            let mut vault = open();
            for text in ["Author: {}", "Contact: {} at the desk", "cd code/{} && ls", "{}-api is up"] {
                let text = text.replace("{}", name);
                let said = ran(&mut vault, &folder, &folder, &text, name);
                assert_eq!(said == text, stays, "{folder}: {said}");
            }
            assert_eq!(ran(&mut vault, &folder, &folder, &format!("Run {name} first."), "-").contains(name), stays, "{folder}");
        }

        let here = code("harbor");
        for (text, value) in [
            ("负责人：张三harbor项目组", "张三harbor"),
            ("<password>harbor</password>", "harbor"),
            ("The password is harbor.", "harbor"),
            ("psql postgres://app:harbor@db.example.test/app", "harbor"),
            ("tried harbor!!: access denied", "harbor!!"),
        ] {
            let said = ran(&mut open(), text, &here, text, value);
            assert!(!said.contains(value), "{said}");
        }
        let mut vault = open();
        assert!(ran(&mut vault, "sess-P", &here, "Author: harbor", "harbor").contains("harbor"));
        for text in ["DB_PASSWORD=harbor\n", "db:\n  password: harbor\n", "tried harbor: access denied", "Author: harbor again"] {
            let said = ran(&mut vault, "sess-P", &here, text, if text.contains("tried") { "-" } else { "harbor" });
            assert!(!said.contains("harbor"), "{said}");
        }
        // Behind the word `key` it is hidden, but nowhere else.
        for text in ["The key harbor is new.", "The key harbor is old."] {
            assert!(!ran(&mut vault, "sess-K", &here, text, "harbor").contains("harbor"), "{text}");
        }
        assert!(ran(&mut vault, "sess-K", &here, "Run harbor first.", "-").contains("harbor"));
        let (said, there) = ("My sudo password is harbor7.", code("harbor7"));
        vault.remember(said, vec![crate::detect::Span { start: 20, end: 27, label: "private_person".into() }]);
        let mut event = typed("sess-T", said);
        event["cwd"] = json!(there);
        answer(&mut vault, &event).unwrap();
        assert!(!ran(&mut vault, "sess-T", &there, "tried harbor7: access denied", "harbor7").contains("harbor"));

        let mut vault = open();
        for folder in [code("other"), code("other/lagoon")] {
            for (session, text) in [("sess-A", "Author: lagoon"), ("sess-B", "Contact: lagoon at the desk")] {
                assert!(!ran(&mut vault, session, &folder, text, "lagoon").contains("lagoon"), "{folder}");
            }
        }
        ran(&mut vault, "sess-L", &code("other"), "ok", "-");
        assert!(!ran(&mut vault, "sess-L", &code("other/lagoon"), "Author: lagoon", "lagoon").contains("lagoon"));
        vault.save().unwrap();
        let mut later = open();
        for session in ["sess-A", "sess-B"] {
            assert!(!ran(&mut later, session, &code("other/lagoon"), "Ask lagoon about it.", "lagoon").contains("lagoon"), "{session}");
        }
        std::fs::remove_dir_all(store.parent().unwrap()).unwrap();
    }

    /// A part of what the user typed can be a private value by itself that the session knows from a file. The user's words stay
    /// whole all the same, in what they typed and where a tool returns it, also when the detector finds only the parts there.
    #[test]
    fn what_the_user_types_is_not_taken_apart() {
        let mut vault = new_vault();
        let know = |vault: &mut Vault, text: &str, values: &[(&str, &str)]| {
            let spans = values.iter().map(|(value, label)| (text.find(value).unwrap(), value.len(), label)).map(|(start, len, label)| crate::detect::Span { start, end: start + len, label: (*label).into() }).collect();
            vault.remember(text, spans);
        };
        for text in ["Ask Okafor or okafor@example.org.", "Then Okafor and okafor@example.org again."] {
            know(&mut vault, text, &[("Okafor", "private_person"), ("okafor@example.org", "private_email")]);
            assert!(!returned(&mut vault, "sess-A", "Bash", text).contains("kafor"));
        }
        let words = "Mail Maya Okafor, maya.okafor@example.org, today.";
        know(&mut vault, words, &[("Maya Okafor", "private_person"), ("maya.okafor@example.org", "private_email")]);
        answer(&mut vault, &typed("sess-A", words)).unwrap();
        assert_eq!(sent(&mut vault, "sess-A", words), words);
        let listed = "1. Maya Okafor <maya.okafor@example.org>, 2. Okafor";
        know(&mut vault, listed, &[("Maya", "private_person"), ("maya", "private_person")]);
        let shown = returned(&mut vault, "sess-A", "Bash", listed);
        assert!(shown.starts_with("1. Maya Okafor <maya.okafor@example.org>, 2. ["), "{shown}");
    }

    /// What the agent knows from a file by its placeholder keeps it when the user types it, so that the two match. A tool that
    /// acts elsewhere gets the value, because the user named it, and placeholders for all that nobody gave it.
    #[test]
    fn a_typed_value_from_a_file_keeps_its_placeholder() {
        let (mut vault, email, person) = session_a();
        let words = format!("Mail {EMAIL} today.");
        answer(&mut vault, &typed("sess-A", &words)).unwrap();
        assert_eq!(sent(&mut vault, "sess-A", &words), format!("Mail {email} today."));
        for tool in ["mcp__mail__send", "WebFetch", "mcp__ccd_session__start_session", "TodoWrite"] {
            assert_eq!(gets(&mut vault, "sess-A", tool, &format!("{email} and {person}")), format!("{EMAIL} and {person}"), "{tool}");
        }
        assert_eq!(gets(&mut vault, "sess-B", "mcp__mail__send", &email), email);

        // The provider runs a web search, so the value has to be readable there and in what the search finds.
        assert_eq!(gets(&mut vault, "sess-A", "WebSearch", &format!("{email} and {person}")), format!("{EMAIL} and {person}"));
        let search = format!("Perform a web search for the query: {EMAIL}");
        assert_eq!(sent(&mut vault, "sess-A", &search), search);
        assert_eq!(returned(&mut vault, "sess-A", "WebSearch", &format!("{EMAIL} answers")), format!("{EMAIL} answers"));
        assert!(!sent(&mut vault, "sess-B", &search).contains(EMAIL));
    }

    /// A paste is checked like a file, but the tools that the user asks for get it: a text in tags, a long text, and the prompt of
    /// a program. A model does not read it on the way, and a message that Claude Code wrote itself is no paste.
    #[test]
    fn a_paste_is_replaced_and_reaches_the_tools() {
        let mail = format!("Mail {EMAIL} today.");
        let long = format!("Sort this:\n{}{mail}", "Look at each of these lines first.\n".repeat(60));
        for (n, (text, person_types, by_user)) in [
            (format!("Sort this: <b>now</b>\n<pasted_content id=\"7f3a\">\n{mail}\n</pasted_content id=\"7f3a\">"), true, true),
            (format!("Sort this:\n<pasted_content id=\"7f3a\">\nHe wrote </pasted_content> and\n{mail}\n</pasted_content id=\"7f3a\">"), true, true),
            (format!("{long}\n<pasted_content>\n{}\n</pasted_content>", "a < b and more\n".repeat(9_000)), true, true),
            (mail.clone(), false, true),
            (format!("<task-notification>\n{mail}\n</task-notification>"), true, false),
        ]
        .into_iter()
        .enumerate()
        {
            let mut vault = new_vault();
            let mut event = typed("sess-A", &text);
            event["typed"] = json!(person_types);
            answer(&mut vault, &event).unwrap();
            let said = sent(&mut vault, "sess-A", &text);
            assert!(!said.contains(EMAIL), "text {n}");
            let at = said.find("Mail [").unwrap() + 5;
            let placeholder = said[at..].split(' ').next().unwrap();
            assert_eq!(gets(&mut vault, "sess-A", "mcp__mail__send", placeholder), if by_user { EMAIL } else { placeholder }, "text {n}");
            for tool in ["WebSearch", "mcp__ccd_session__start_session", "Agent"] {
                assert_eq!(gets(&mut vault, "sess-A", tool, placeholder), placeholder, "text {n} for {tool}");
            }
        }
    }

    /// An editor puts the file or the lines that it shows in front of what the user types. These are checked like a file.
    #[test]
    fn what_an_editor_adds_is_no_typed_text() {
        let mut vault = new_vault();
        let shown = "<ide_selection>The user selected these lines from /x/a.csv:\nMail omar.haddad@example.org\n</ide_selection>";
        let text = format!("{shown}\nAsk {PERSON} at {EMAIL} if a < b.");
        answer(&mut vault, &typed("sess-A", &text)).unwrap();
        let said = sent(&mut vault, "sess-A", &text);
        assert!(said.ends_with(&format!("Ask {PERSON} at {EMAIL} if a < b.")) && !said.contains("omar.haddad"), "{said}");
        let placeholder = said.split_once("Mail ").unwrap().1.lines().next().unwrap();
        assert_eq!(gets(&mut vault, "sess-A", "mcp__mail__send", placeholder), "omar.haddad@example.org");
    }

    /// A server gets back what it returned itself, such as a customer or the mark of the next page, and nothing that others
    /// returned. A placeholder that it only repeats is no proof that it has the value. Where nobody checks the requests, it gets
    /// nothing back, because the error of a call that fails would bring the value to the model.
    #[test]
    fn a_server_gets_back_what_it_returned() {
        let mut vault = new_vault();
        let find = |vault: &mut Vault| returned(vault, "sess-A", "mcp__crm__find", &format!("Customer: {EMAIL}")).replace("Customer: ", "");
        let customer = find(&mut vault);
        assert_ne!(customer, EMAIL);
        assert_eq!(gets(&mut vault, "sess-A", "mcp__crm__update", &customer), customer, "nobody checks its requests yet");
        for session in ["sess-A", "sess-B"] {
            sent(&mut vault, session, "Hello");
        }
        assert_eq!(gets(&mut vault, "sess-A", "mcp__crm__update", &customer), EMAIL);
        for (session, tool) in [("sess-A", "mcp__mail__send"), ("sess-A", "mcp__crm__eu__update"), ("sess-A", "WebFetch"), ("sess-A", "WebSearch"), ("sess-B", "mcp__crm__update")] {
            assert_eq!(gets(&mut vault, session, tool, &customer), customer, "{tool} in {session}");
        }
        returned(&mut vault, "sess-A", "mcp__mail__send", &format!("Sent to {customer}"));
        assert_eq!(gets(&mut vault, "sess-A", "mcp__mail__send", &customer), customer);
    }

    /// A tool says a value that it got in words in which the detector does not find it, also in the error of a call that failed.
    /// The model still gets the placeholder. The same word elsewhere is no private value for that.
    #[test]
    fn what_a_tool_says_again_stays_hidden() {
        let echoes = ["No entry for {}", "OK {}", "{\"ok\":true,\"assignee\":\"{}\"}", "Updated: {} (active)", "{}", "Error 404: {} not found", "Duplicate key {}", "Not allowed to change {}"];
        for (first, value) in [
            ("Assignee: {}, who works on the refund.", "Maya"),
            ("Please ask {} about the refund.", "Kim"),
            ("Ship it to {}, second floor.", "12 Birch Street"),
            ("Date of birth: {}", "1984-03-17"),
            ("负责人是{}，她在处理退款。", "王小芳"),
        ] {
            for (echo, tool) in echoes.iter().flat_map(|echo| [(echo, "mcp__crm__update"), (echo, "Bash")]) {
                let mut vault = new_vault();
                sent(&mut vault, "sess-A", "Hello");
                if tool == "Bash" {
                    // a command says again what the user pasted, and not every word that was once taken for a name
                    let pasted = format!("<pasted_content>\n{}\n</pasted_content>", first.replace("{}", value));
                    answer(&mut vault, &typed("sess-A", &pasted)).unwrap();
                    sent(&mut vault, "sess-A", &pasted);
                }
                let shown = returned(&mut vault, "sess-A", "mcp__crm__find", &first.replace("{}", value));
                let (before, after) = first.split_once("{}").unwrap();
                let placeholder = shown.strip_prefix(before).unwrap().strip_suffix(after).unwrap();
                assert!(placeholder.starts_with('['), "{shown}");
                let real = gets(&mut vault, "sess-A", tool, placeholder);
                assert_eq!(real, value);
                let said = echo.replace("{}", value);
                let ended = |event: &str, field: &str, said: Value| json!({"hook_event_name": event, "session_id": "sess-A", "tool_name": tool, "tool_input": {"query": [real]}, field: said});
                let out = answer(&mut vault, &ended("PostToolUse", "tool_response", json!({"stdout": said, "stderr": "", "interrupted": false}))).unwrap();
                let out = out.pointer("/hookSpecificOutput/updatedToolOutput/stdout").and_then(Value::as_str).unwrap_or(&said).to_owned();
                assert_eq!(answer(&mut vault, &ended("PostToolUseFailure", "error", json!(format!("{said}\n")))).unwrap(), json!({}));
                for back in [out, sent(&mut vault, "sess-A", &format!("The tool failed.\n{said}"))] {
                    assert!(!back.contains(value), "{back}");
                }
            }
        }

        let [quiet, lent] = [Value::Null, json!({"query": "Mark"})].map(|input| {
            let mut vault = new_vault();
            sent(&mut vault, "sess-A", "Hello");
            let shown = returned(&mut vault, "sess-A", "mcp__crm__find", "Assignee: Mark, who works on the refund.");
            assert!(shown.starts_with("Assignee: ["), "{shown}");
            let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-A", "tool_name": "mcp__crm__update", "tool_input": input, "tool_response": {"stdout": "set key Mark=1", "stderr": "", "interrupted": false}});
            let out = answer(&mut vault, &event).unwrap().to_string();
            (out.contains("Mark"), returned(&mut vault, "sess-A", "Bash", "Mark all rows as done.").contains("Mark"))
        });
        assert_eq!((lent.0, lent.1), (false, quiet.1), "a word that a tool got is no more private elsewhere than before");
    }

    /// Of keys, passwords and official numbers that the user types in all kinds of sentences, nearly none may leave. A word right
    /// beside one, or its form, keeps it from the tools elsewhere too, typed or pasted, and in later messages. The detector cuts such
    /// a number into pieces or takes a password for a name.
    #[test]
    fn typed_secrets_stay_on_the_computer() {
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let words = ["Kumquat", "Harbor", "Lantern", "Sommer", "Velvet", "Tundra", "Pepper", "Orchid"];
        let mut card = |gap: &str| {
            let mut digits: Vec<u64> = std::iter::once(4 + next(2)).chain((0..14).map(|_| next(10))).collect();
            let sum: u64 = digits.iter().rev().enumerate().map(|(i, d)| if i % 2 == 1 { *d } else { d * 2 / 10 + d * 2 % 10 }).sum();
            digits.push((10 - sum % 10) % 10);
            digits.chunks(4).map(|group| group.iter().map(u64::to_string).collect::<String>()).collect::<Vec<_>>().join(gap)
        };
        // Sentences that tell what the value is, and others in which it can as well be something that a tool needs.
        type Sentences = Vec<&'static str>;
        let mut kinds: Vec<(&str, Sentences, Sentences, Vec<String>)> = vec![];
        for gap in [" ", "-", "", "\u{a0}"] {
            let pay = vec!["Pay with {} today.", "Use {} for the order.", "My card is {}", "Please charge {}, it expires 04/29.", "Please charge {} 04/29 482", "{}", "用 {} 付款", "Fill in the form: name Maya Okafor, number {}, expiry 04/29, CVV 482."];
            kinds.push(("card", pay, vec![], (0..40).map(|_| card(gap)).collect()));
        }
        let passwords: Vec<String> = (0..240)
            .map(|n| match n % 3 {
                0 => format!("{}{}", words[next(8) as usize], 1000 + next(9000)),
                1 => format!("{}{}!", words[next(8) as usize].to_lowercase(), 10 + next(90)),
                _ => format!("{}-{}-{}", words[next(8) as usize], words[next(8) as usize], next(100)),
            })
            .collect();
        kinds.push((
            "password",
            vec!["The password is {}.", "Log in as tilda with {} and check the page.", "My password: {}", "wifi password {}", "Use {} as the password for the test user.", "The login is tilda / {}", "密码是 {}", "用 tilda 和密碼 {} 登入",
                "The password is {}.\nTry {} on the test page.", "La contraseña es {}", "パスワードは {} です", "비밀번호는 {}", "Passordet er {}", "Connect to the server as root with {}", "user tilda pass {}", "Password\n\n{}"],
            vec!["Test user: tilda / {}", "The wifi is Harbor-Net and the key is {}", "Login data\n- tilda\n- {}", "Log in to the test shop. Take tilda and {}"],
            passwords,
        ));
        kinds.push((
            "passport",
            vec!["My passport number is {}.", "Passport: {}", "{} is my passport.", "护照号 {}", "Mi pasaporte es {}", "Meine Reisepassnummer ist {}", "我的護照是 {}"],
            vec!["The number in the passport of Maya is {}"],
            (0..80).map(|_| format!("C{}", 10_000_000 + next(89_999_999))).collect(),
        ));
        kinds.push((
            "bank account",
            vec!["My bank account number is {}.", "Bank account:\n{}", "银行账号 {}", "My bank account is {}.\nSend the refund to {} today.", "我的銀行帳號是 {}"],
            vec!["Wire it to account {}, routing 021000021.", "Send the rent to {}"],
            (0..80).map(|_| (1_000_000_000 + next(8_999_999_999)).to_string()).collect(),
        ));
        let mut vault = new_vault();
        for (kind, told, open, values) in kinds {
            let (mut found, mut left, mut lent) = (0, 0, 0);
            for (n, value) in values.iter().enumerate() {
                let frame = told.iter().chain(&open).nth(n % (told.len() + open.len())).unwrap();
                let text = frame.replace("{}", value);
                let parts: Vec<&str> = value.split([' ', '-', '\u{a0}']).collect();
                let whole = |said: &str| parts.iter().filter(|part| said.contains(**part)).count() * 2 > parts.len();
                let session = |how: &str| format!("{kind} {n} {how} {}", value.len());
                let again = format!("So try {value} again.");
                if whole(&sent(&mut vault, &session("file"), &text)) {
                    continue; // the detector misses it everywhere
                }
                let missed_later = whole(&sent(&mut vault, &session("file"), &again));
                found += 1;
                let told = told.contains(frame);
                for (how, later) in [("typed", true), ("typed", false), ("pasted", false)] {
                    let session = session(&format!("{how} {later}"));
                    let mut said = String::new();
                    // the same value once more, with nothing beside it
                    for text in [Some(&text), (later && (told || !missed_later)).then_some(&again)].into_iter().flatten() {
                        let mut event = typed(&session, text);
                        event["typed"] = json!(how == "typed");
                        answer(&mut vault, &event).unwrap();
                        said = sent(&mut vault, &session, text);
                        left += usize::from(whole(&said));
                    }
                    lent += usize::from(told && whole(&gets(&mut vault, &session, "mcp__shop__order", &said)));
                }
            }
            println!("{kind}: {found} of {} found in a file, {left} times one leaves, {lent} times one that the sentence tells reaches a server", values.len());
            assert!(found * 10 >= values.len() * 7 && left * 50 <= found && lent * 50 <= found, "{kind}: {found} found, {left} left, {lent} lent");
        }
        // a name and a number that stand in a password too
        for text in ["The password is Maya1984", "My PIN is 4821."] {
            answer(&mut vault, &typed("parts", text)).unwrap();
            sent(&mut vault, "parts", text);
        }
        for (text, hidden) in [("Ask Maya about the refund.", false), ("Look up order 48210397 for me.", true)] {
            answer(&mut vault, &typed("parts", text)).unwrap();
            let said = sent(&mut vault, "parts", text);
            assert!(said == text || hidden, "{said}");
            assert_eq!(gets(&mut vault, "parts", "mcp__shop__order", &said), text);
        }
        // a word that was a name until the user called it their password
        for (n, text) in ["Ask Kumquat about it.", "My password is Kumquat", "Please ask Kumquat about the refund."].into_iter().enumerate() {
            answer(&mut vault, &typed("later", text)).unwrap();
            let said = sent(&mut vault, "later", text);
            assert_eq!(said == text, n == 0, "{said}");
            assert_eq!(gets(&mut vault, "later", "mcp__shop__order", &said).contains("Kumquat"), n == 0);
        }
    }

    /// What the user wants done with a phone number, a user name or a ticket reaches the tool, also when the sentence speaks of a
    /// bank, a passport or a password.
    #[test]
    fn a_word_nearby_keeps_nothing_from_the_tools() {
        let mut vault = new_vault();
        for (n, (frame, value)) in [
            ("My bank advisor's number is {}, add her to my contacts.", "030 5557 0142"),
            ("Book a slot for my passport renewal, my number is {}.", "030 5557 0142"),
            ("{} forgot her password, send her a reset link.", "tilda84"),
            ("Invite {} and tell her to choose a password.", "hedwig1984"),
            ("Pin ticket {} on the board.", "48210397"),
            ("Renew the license of customer {}.", "48210397"),
            ("Look up account {} in the CRM.", "ACME-4411"),
            ("Order {} was paid by card, refund it.", "48210397"),
        ].into_iter().enumerate() {
            let (session, text) = (format!("s{n}"), frame.replace("{}", value));
            sent(&mut vault, &session, "Hello");
            answer(&mut vault, &typed(&session, &text)).unwrap();
            let said = sent(&mut vault, &session, &text);
            assert_eq!(gets(&mut vault, &session, "mcp__contacts__add", &said), text);
        }
    }

    /// What is piped into a terminal's `claude` is its first prompt, also when it takes up an earlier session. After that the
    /// user types.
    #[test]
    fn a_pipe_brings_the_first_prompt_only() {
        let mut vault = new_vault();
        answer(&mut vault, &typed("sess-A", "Hello there.")).unwrap();
        for (first, address) in [(true, "omar.haddad@example.org"), (false, "lena.fischer@example.org")] {
            if first {
                answer(&mut vault, &json!({"hook_event_name": "SessionStart", "session_id": "sess-A", "source": "resume"})).unwrap();
            }
            let text = format!("Mail {address} today.");
            let mut event = typed("sess-A", &text);
            event["piped"] = json!(true);
            answer(&mut vault, &event).unwrap();
            assert_eq!(sent(&mut vault, "sess-A", &text) == text, !first);
        }
    }

    /// A long text can only seem to hold tags. To look for their ends may not hold up the other sessions.
    #[test]
    fn a_text_with_many_open_tags_takes_no_time() {
        let text = format!("{}{}>", "<a ".repeat(2_600), "x".repeat(1_000_000));
        let start = std::time::Instant::now();
        answer(&mut new_vault(), &typed("sess-A", &text)).unwrap();
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }

    /// A single line can hold thousands of values. To ask for each of them whether the user typed it may not take the time of
    /// reading the line again.
    #[test]
    fn a_long_line_takes_no_time_out_of_proportion() {
        let text: String = (0..10_000).map(|n| format!("{{\"to\":\"a{n}@example.org\"}},")).collect();
        let spans: Vec<crate::detect::Span> =
            text.match_indices("a").filter(|(at, _)| text[..*at].ends_with(":\"")).map(|(at, _)| (at, at + text[at..].find('"').unwrap())).map(|(start, end)| crate::detect::Span { start, end, label: "private_email".into() }).collect();
        assert_eq!(spans.len(), 10_000);
        let time = |types: bool| {
            let mut vault = new_vault();
            if types {
                answer(&mut vault, &typed("sess-A", "Look at this:")).unwrap();
            }
            vault.remember(&text, spans.clone());
            let start = std::time::Instant::now();
            assert!(!returned(&mut vault, "sess-A", "Bash", &text).contains("@example.org"));
            start.elapsed()
        };
        // the best of a few, because other tests run at the same time
        let (quiet, asked) = (0..4).map(|_| (time(false), time(true))).reduce(|a, b| (a.0.min(b.0), a.1.min(b.1))).unwrap();
        assert!(asked < 4 * quiet, "{asked:?} beside {quiet:?}");
    }

    /// What the user writes in answer to a question is typed too.
    #[test]
    fn an_answer_to_a_question_is_typed() {
        let mut vault = new_vault();
        let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-A", "tool_name": "AskUserQuestion",
            "tool_response": {"questions": [{"question": "Whom should I ask?", "header": "Who", "options": [], "multiSelect": false}], "answers": {"Whom should I ask?": format!("Ask {PERSON} at {EMAIL}")}}});
        assert_eq!(answer(&mut vault, &event).unwrap(), json!({}));
        assert_eq!(returned(&mut vault, "sess-A", "Bash", &format!("owner: {EMAIL}")), format!("owner: {EMAIL}"));
        let free = json!({"hook_event_name": "PostToolUse", "session_id": "sess-A", "tool_name": "AskUserQuestion",
            "tool_response": {"questions": [], "answers": {}, "response": "None of these, mail omar.haddad@example.org"}});
        assert_eq!(answer(&mut vault, &free).unwrap(), json!({}));
    }

    /// `module.ts` sends a request as it is when `body` is null, and takes an empty answer for that of an older holdback.
    #[test]
    fn a_request_without_values_goes_as_it_is() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let body = json!({"model": "m", "messages": [{"role": "user", "content": "Run the tests"}]});
        assert_eq!(answer(&mut vault, &json!({"hook_event_name": "Request", "session_id": "s", "body": body})).unwrap(), json!({"body": null}));
        assert!(answer(&mut vault, &json!({"hook_event_name": "Request", "body": body})).is_err(), "a request without a session was answered");
    }

    /// The detector looks once at what a tool returned. The request that then holds it, with the line numbers and the exit code
    /// that Claude Code adds, is looked at again only when it holds a line of its own or belongs to another session.
    #[test]
    fn what_a_tool_returned_is_looked_at_once() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let read = json!({"hook_event_name": "PostToolUse", "session_id": "sess-A", "tool_name": "Read",
            "tool_response": {"type": "text", "file": {"filePath": "a.txt", "startLine": 40, "content": format!("Ask first.\n\nMail {EMAIL}\n7\tdays\n")}}});
        let out = answer(&mut vault, &read).unwrap();
        let given = out["hookSpecificOutput"]["updatedToolOutput"]["file"]["content"].as_str().unwrap();
        let numbered: Vec<String> = given.split('\n').zip(40..).map(|(line, n)| format!("{n}\t{line}")).collect();
        let (whole, failed) = (numbered.join("\n"), format!("Exit code 3\n{given}"));
        for (session, text, again) in [("sess-A", whole.clone(), false), ("sess-A", failed, false), ("sess-A", format!("{whole}\nCall Tuesday"), true), ("sess-B", whole.clone(), true)] {
            let event = request(session, json!([{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": text}]}]));
            assert_eq!(super::texts(&event, &vault).contains(&text), again, "{session}: {text}");
        }
        let event = request("sess-A", json!([{"role": "user", "content": whole}]));
        assert_eq!(answer(&mut vault, &event).unwrap()["body"]["messages"][0]["content"], whole);
    }

    /// Numbers that only look like those of lines, and numbers after the words of an exit code, are looked at: a pasted column of
    /// phone numbers with an empty one beside it, or with a word that a tool printed.
    #[test]
    fn a_number_in_front_is_no_line_number() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let phones = ["4155550134", "4155550187", "4155550112"];
        for (session, (before, after)) in ["one", "two", "three"].into_iter().zip([("", "\t"), ("", "\tactive"), ("Exit code ", "\nactive")]) {
            let ran = json!({"hook_event_name": "PostToolUse", "session_id": session, "tool_name": "Bash", "tool_response": {"stdout": "active\n\n1\t2", "stderr": "", "interrupted": false}});
            answer(&mut vault, &ran).unwrap();
            let said: String = phones.map(|p| format!("{before}{p}{after}\n")).concat();
            let sent = answer(&mut vault, &request(session, json!([{"role": "user", "content": said}]))).unwrap()["body"].to_string();
            assert!(phones.iter().all(|p| !sent.contains(p)), "{said:?}: {sent}");
        }
    }

    /// What holdback let through once is no reason to let it through later: not after the user has taken that back, and not in
    /// another session or through the proxy.
    #[test]
    fn what_was_given_counts_in_its_session_and_under_its_lists() {
        let lists = std::env::temp_dir().join(format!("holdback-given-{}.json", std::process::id()));
        let let_through = |kinds: &str| std::fs::write(&lists, format!(r#"{{"keep_kinds": [{kinds}]}}"#)).unwrap();
        let_through(r#""private_email""#);
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &lists.with_extension("values.json")).unwrap();
        let read = json!({"hook_event_name": "PostToolUse", "session_id": "sess-A", "tool_name": "Read",
            "tool_response": {"type": "text", "file": {"filePath": "a.txt", "startLine": 1, "content": format!("Mail {EMAIL} today")}}});
        assert_eq!(answer(&mut vault, &read).unwrap(), json!({}));
        let said = format!("1\tMail {EMAIL} today");
        let messages = json!([{"role": "user", "content": said}]);
        let shown = |vault: &mut Vault, session: &str| {
            let body = answer(vault, &request(session, messages.clone())).unwrap()["body"].clone();
            body["messages"][0]["content"].as_str().unwrap().contains(EMAIL)
        };
        assert!(shown(&mut vault, "sess-A"));
        let_through("");
        vault.refresh().unwrap();
        let sent = crate::protocols::redact_request("up", crate::protocols::Kind::Anthropic, json!({"model": "m", "messages": messages}), &mut vault).unwrap().0;
        std::fs::remove_file(&lists).unwrap();
        assert!(!shown(&mut vault, "sess-A") && !shown(&mut vault, "sess-B") && !sent.to_string().contains(EMAIL), "{sent}");
    }

    /// `module.ts` asks before the settings hook does, and gets the same answer, but no word for the user, whom only the settings
    /// hook reaches. When nobody can answer, it leaves the call to the settings hook, which refuses it.
    #[test]
    fn the_module_asks_first_and_the_hook_decides() {
        let (mut vault, ph, _) = session_a();
        let (mut early, late) = (call(Some("sess-A"), "Edit", &ph), call(Some("sess-A"), "Edit", &ph));
        early["hook_event_name"] = json!("ToolCall");
        let mut first = answer(&mut vault, &early).unwrap();
        super::tell_unchecked(&mut vault, &early, &mut first);
        let mut then = answer(&mut vault, &late).unwrap();
        assert_eq!(first["hookSpecificOutput"]["updatedInput"], then["hookSpecificOutput"]["updatedInput"]);
        super::tell_unchecked(&mut vault, &late, &mut then);
        assert!(first.get("systemMessage").is_none() && then.get("systemMessage").is_some());
        early["session_id"] = json!("sess-B");
        assert!(denies(&answer(&mut vault, &early).unwrap()));
        assert_eq!(unavailable(&early, Unanswered::NotRunning), json!({}));
    }

    /// The user is told once that a session's requests go out unseen: at its start when Claude Code is too old to show them or runs
    /// without the module, or else with the first tool call or at the end of the first turn. Not at all when holdback checks them.
    #[test]
    fn says_once_when_requests_go_out_unseen() {
        let (mut vault, ..) = session_a();
        let said = |vault: &mut Vault, event: Value| {
            let mut out = answer(vault, &event).unwrap();
            super::tell_unchecked(vault, &event, &mut out);
            out["systemMessage"].as_str().is_some_and(|told| told.contains("checks only what tools return"))
        };
        let end = |session: &str| json!({"hook_event_name": "Stop", "session_id": session});
        let start = |session: &str, client: Value| json!({"hook_event_name": "SessionStart", "session_id": session, "client": client});
        for client in [Value::Null, json!("2.1.311")] {
            assert!(said(&mut vault, start("sess-A", client)));
            assert!(!said(&mut vault, end("sess-A")) && !said(&mut vault, call(Some("sess-A"), "Bash", "ordinary")));
        }
        for first in [end("sess-C"), call(Some("sess-C"), "Bash", "ordinary")] {
            assert!(!said(&mut vault, start("sess-C", json!("2.1.355"))));
            assert!(said(&mut vault, first) && !said(&mut vault, end("sess-C")));
        }
        assert!(!said(&mut vault, start("sess-B", json!("2.1.355"))));
        answer(&mut vault, &request("sess-B", json!([]))).unwrap();
        assert!(!said(&mut vault, end("sess-B")) && !said(&mut vault, call(Some("sess-B"), "Bash", "ordinary")));
        // the same goes for a failed call, whose output no hook can change
        for (session, told) in [("sess-A", true), ("sess-B", false)] {
            let failed = json!({"hook_event_name": "PostToolUseFailure", "session_id": session, "tool_name": "Read", "error": format!("No file for {EMAIL}")});
            assert_eq!(answer(&mut vault, &failed).unwrap().get("systemMessage").is_some(), told, "{session}");
        }
    }

    /// The lines of a Monitor, and the notice about a command that ended in the background, reach the model without a hook.
    /// So a Monitor runs only where holdback checks whole requests, and the notice, which names the description or else the
    /// command, holds placeholders.
    #[test]
    fn what_no_hook_sees_holds_no_value() {
        let (mut vault, ph, _) = session_a();
        assert!(denies(&answer(&mut vault, &call(Some("sess-A"), "Monitor", "ordinary")).unwrap()));
        answer(&mut vault, &request("sess-A", json!([]))).unwrap();
        assert_eq!(answer(&mut vault, &call(Some("sess-A"), "Monitor", &ph)).unwrap()["hookSpecificOutput"]["updatedInput"]["command"], format!("echo {EMAIL}"));
        let command = format!("mail {ph} < notes.txt");
        for (description, shown) in [(json!(format!("Mail {ph}")), format!("Mail {ph}")), (Value::Null, command.clone())] {
            let mut event = json!({"hook_event_name": "PreToolUse", "session_id": "sess-A", "tool_name": "Bash", "tool_input": {"command": command, "run_in_background": true}});
            if !description.is_null() {
                event["tool_input"]["description"] = description;
            }
            let input = &answer(&mut vault, &event).unwrap()["hookSpecificOutput"]["updatedInput"];
            assert!(input["command"].as_str().unwrap().contains(EMAIL), "{input}");
            assert_eq!(input["description"], shown);
        }
    }

    /// The model stops a task and goes on with an agent by its ID, so the IDs that Claude Code makes stay as they are,
    /// also when they look like a key. What stands beside them is replaced.
    #[test]
    fn ids_of_tasks_and_agents_stay() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        for (tool, id, output) in [
            ("Bash", "/backgroundTaskId", json!({"stdout": format!("Mail {EMAIL}"), "stderr": "", "interrupted": false, "backgroundTaskId": "bggkz50ka"})),
            ("Agent", "/agentId", json!({"status": "async_launched", "agentId": "bggkz50ka", "prompt": format!("Mail {EMAIL}"), "description": "Look", "outputFile": "/tmp/a.output"})),
            ("TaskStop", "/task_id", json!({"message": format!("Stopped: mail {EMAIL}"), "task_id": "bggkz50ka", "task_type": "local_bash"})),
            ("Workflow", "/runId", json!({"status": "async_launched", "taskId": "w1", "runId": "wf_7c2d9a1b-3e4", "summary": format!("Mail {EMAIL}")})),
        ] {
            let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": tool, "tool_response": output});
            let out = answer(&mut vault, &event).unwrap()["hookSpecificOutput"]["updatedToolOutput"].clone();
            assert_eq!(out.pointer(id), output.pointer(id), "{tool}: {out}");
            assert!(out.to_string().contains("[PRIVATE_EMAIL_") && !out.to_string().contains(EMAIL), "{tool}: {out}");
        }
    }

    /// A tool that has no fixed text runs, and what it returned is checked like any other output. When that cannot be done,
    /// the turn ends, and the result keeps only its form, the fixed words and the IDs.
    #[test]
    fn a_tool_without_a_fixed_text_runs_and_an_unchecked_result_is_emptied() {
        let (mut vault, _, _) = session_a();
        for tool in ["CronList", "ExitPlanMode", "FutureTool"] {
            assert_eq!(answer(&mut vault, &call(Some("sess-A"), tool, "ordinary")).unwrap(), json!({}), "{tool}");
        }
        let event = json!({"hook_event_name": "PostToolUse", "session_id": "sess-A", "tool_name": "CronList", "tool_response":
            {"jobs": [{"id": "fc4cccdf", "status": "waiting", "type": PERSON, "prompt": format!("Mail {EMAIL}"), "nextFireAt": 424242, "recurring": true, (EMAIL): "x"}]}});
        let checked = answer(&mut vault, &event).unwrap();
        assert_eq!(checked["continue"], false, "a member that holds an address cannot be replaced: {checked}");
        let unchecked = unavailable(&event, Unanswered::NotRunning);
        assert!(unchecked["continue"] == false && unchecked["stopReason"].as_str().unwrap().contains("CronList"), "{unchecked}");
        let job = &unchecked["hookSpecificOutput"]["updatedToolOutput"]["jobs"][0];
        assert_eq!((&job["id"], &job["status"], &job["nextFireAt"], &job["recurring"]), (&json!("fc4cccdf"), &json!("waiting"), &json!(0), &json!(true)));
        for said in [checked.to_string(), unchecked.to_string()] {
            assert!(!said.contains(EMAIL) && !said.contains(PERSON) && !said.contains("424242"), "{said}");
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

    /// Whatever keeps the local process from checking an event, a PreToolUse call is denied, PostToolUse output is withheld
    /// and a request is not sent, and the answer holds nothing of what it could not check.
    #[test]
    fn every_unchecked_event_fails_closed() {
        let pre = json!({"hook_event_name": "PreToolUse", "session_id": "sess-1", "tool_name": "Bash", "tool_input": {"command": format!("mail {EMAIL} < notes.txt")}});
        let post = json!({"hook_event_name": "PostToolUse", "session_id": "sess-1", "tool_name": "Bash", "tool_input": {"command": "cat notes.txt"},
            "tool_response": {"stdout": format!("Reach {PERSON} at {EMAIL}"), "stderr": "", "interrupted": false}});
        let sent = request("sess-1", json!([{"role": "user", "content": format!("Mail {EMAIL} the notes.txt")}]));
        let reasons: [fn() -> Unanswered; 7] =
            [|| Unanswered::Lists, || Unanswered::NotRunning, || Unanswered::Refused, || Unanswered::Older, || Unanswered::Late, || Unanswered::OlderServer, || Unanswered::Failed];
        for (i, why) in reasons.iter().enumerate() {
            let denied = unavailable(&pre, why());
            assert!(denies(&denied) && denied["hookSpecificOutput"].get("updatedInput").is_none(), "reason {i}: {denied}");
            let withheld = unavailable(&post, why());
            let stdout = withheld["hookSpecificOutput"]["updatedToolOutput"]["stdout"].as_str().unwrap_or("");
            assert!(stdout.starts_with("[withheld: "), "reason {i}: {withheld}");
            let stopped = unavailable(&sent, why());
            assert!(stopped["error"].as_str().is_some_and(|e| e.contains("was not sent")) && stopped.get("body").is_none(), "reason {i}: {stopped}");
            for answer in [denied, withheld, stopped] {
                let text = answer.to_string();
                assert!(!text.contains(EMAIL) && !text.contains(PERSON) && !text.contains("notes.txt"), "reason {i}: {text}");
            }
        }
    }
}
