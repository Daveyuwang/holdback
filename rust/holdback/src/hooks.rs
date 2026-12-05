//! Hook mode: Claude Code hook events in, hook answers out.
//!
//! For a session that cannot be routed through the proxy, such as one in the Claude desktop app. A PostToolUse
//! hook replaces private values in what a tool returned before the model sees it, a PreToolUse hook puts the
//! values back into what a tool is about to receive, unless the tool passes its input on to a model, and a
//! MessageDisplay hook puts them back into the text shown to the user. Not covered: the system prompt, what the
//! user types, and the output of a failed tool call, which a hook cannot rewrite.
use crate::protocols::{NOTE, is_media_object};
use crate::vault::Vault;
use anyhow::Result;
use serde_json::{Value, json};

/// Claude Code tools whose input becomes model input or goes to the model provider: a subagent's prompt (`Task`
/// in older clients), a message to another agent, a workflow's scripted prompts, a skill's arguments, task and
/// todo text that the client shows the model later, web searches and fetch prompts, and scheduled prompts. They
/// receive the placeholders as the model wrote them. Names as Claude Code 2.1.311 offers them.
pub const MODEL_FACING: &[&str] = &[
    "Agent",
    "Task",
    "SendMessage",
    "Workflow",
    "Skill",
    "TaskCreate",
    "TaskUpdate",
    "TodoWrite",
    "WebSearch",
    "WebFetch",
    "CronCreate",
    "ScheduleWakeup",
    "RemoteTrigger",
];

/// Keys left alone in what a tool returned: Claude Code's own binary file payloads and media types. Binary data
/// under `data` or `file_data` is skipped by `is_media_object`.
const OUTPUT_SKIP: &[&str] = &["base64", "media_type", "mimeType"];

/// Applies `f` to every string in `v`, except under the keys in `skip` (and `data` inside binary media objects).
/// True when a string changed.
fn map_strings(v: &mut Value, skip: &[&str], f: &mut dyn FnMut(&str) -> Result<String>) -> Result<bool> {
    Ok(match v {
        Value::String(s) => {
            let new = f(s)?;
            let changed = new != *s;
            *s = new;
            changed
        }
        Value::Array(a) => {
            let mut changed = false;
            for x in a {
                changed |= map_strings(x, skip, f)?;
            }
            changed
        }
        Value::Object(m) => {
            let media = is_media_object(m);
            let mut changed = false;
            for (k, x) in m {
                if !skip.contains(&k.as_str()) && !(media && matches!(k.as_str(), "data" | "file_data")) {
                    changed |= map_strings(x, skip, f)?;
                }
            }
            changed
        }
        _ => false,
    })
}

fn specific(event: &str, field: &str, value: Value) -> Value {
    json!({"hookSpecificOutput": {"hookEventName": event, field: value}})
}

/// The answer to one hook event. An empty object leaves the event as it is.
pub fn answer(vault: &mut Vault, event: &Value) -> Result<Value> {
    let name = event["hook_event_name"].as_str().unwrap_or("");
    let session = event["session_id"].as_str().filter(|s| !s.is_empty());
    Ok(match name {
        // ToolSearch returns tool definitions that Claude Code loads by reference; a rewritten result loses them
        "PostToolUse" if event["tool_name"] != "ToolSearch" => {
            let mut out = event["tool_response"].clone();
            if map_strings(&mut out, OUTPUT_SKIP, &mut |s| vault.redact_in(s, session))? {
                specific(name, "updatedToolOutput", out)
            } else {
                json!({})
            }
        }
        "PreToolUse" if !MODEL_FACING.contains(&event["tool_name"].as_str().unwrap_or("")) => {
            let mut input = event["tool_input"].clone();
            if map_strings(&mut input, &[], &mut |s| Ok(vault.restore(s, false)))? { specific(name, "updatedInput", input) } else { json!({}) }
        }
        "MessageDisplay" => {
            let delta = event["delta"].as_str().unwrap_or("");
            let shown = vault.restore(delta, false);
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

/// The answer when the local process cannot be reached: no tool runs, because its output could not be checked.
/// If a tool has already run, its output is withheld. The response keeps its shape, because Claude Code drops
/// a replacement that does not fit the tool's own output format and would send the original.
pub fn unavailable(event: &Value) -> Value {
    let name = event["hook_event_name"].as_str().unwrap_or("");
    match name {
        "PreToolUse" => json!({"hookSpecificOutput": {
            "hookEventName": name,
            "permissionDecision": "deny",
            "permissionDecisionReason": "holdback hook mode is switched on but its local process is not running, so tool output cannot be checked. Run `holdback serve` to see why, or switch hook mode off.",
        }}),
        "PostToolUse" => {
            let mut out = event["tool_response"].clone();
            let _ = map_strings(&mut out, &["type", "base64"], &mut |_| Ok("[withheld: holdback's local process is not running]".into()));
            specific(name, "updatedToolOutput", out)
        }
        "SessionStart" => json!({"systemMessage": "holdback: hook mode is switched on but its local process did not start, so tool calls will be denied. Run `holdback serve` to see why."}),
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::{MODEL_FACING, answer};
    use crate::models::DISTILLED;
    use crate::vault::Vault;
    use serde_json::{Value, json};

    const PERSON: &str = "Maria Gonzalez";
    const EMAIL: &str = "maria.gonzalez@gmail.com";

    /// The answer to PreToolUse for `tool` whose input holds the placeholder that a tool result earlier in the
    /// session got for the email, and that placeholder.
    fn pre_tool_use(tool: &str) -> (Value, String) {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let read = json!({"hook_event_name": "PostToolUse", "session_id": "sess-A", "tool_name": "Read",
            "tool_response": {"data": format!("Contact {PERSON} at {EMAIL}")}});
        let out = answer(&mut vault, &read).unwrap().to_string();
        let at = out.find("[PRIVATE_EMAIL_").expect("the email got a placeholder");
        let ph = out[at..=at + out[at..].find(']').unwrap()].to_string();
        let event = json!({"hook_event_name": "PreToolUse", "session_id": "sess-A", "tool_name": tool,
            "tool_input": {"prompt": format!("Write to {ph} about the refund"), "command": format!("echo {ph}")}});
        (answer(&mut vault, &event).unwrap(), ph)
    }

    /// One test per name in `MODEL_FACING`: the tool receives the placeholder, not the value.
    macro_rules! model_facing {
        ($($test:ident: $tool:literal,)*) => {
            const TESTED: &[&str] = &[$($tool),*];
            $(
                #[test]
                fn $test() {
                    let (answer, _) = pre_tool_use($tool);
                    assert_eq!(answer, json!({}), "{} would get the value", $tool);
                }
            )*
        };
    }

    model_facing! {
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

    #[test]
    fn every_model_facing_tool_has_a_test() {
        assert_eq!(MODEL_FACING, TESTED);
    }

    #[test]
    fn local_tools_mcp_tools_and_questions_get_the_value() {
        for tool in ["Bash", "Write", "Edit", "NotebookEdit", "Read", "Glob", "Grep", "mcp__contacts__update", "AskUserQuestion"] {
            let (answer, ph) = pre_tool_use(tool);
            let input = answer["hookSpecificOutput"]["updatedInput"].to_string();
            assert!(input.contains(EMAIL) && !input.contains(&ph), "{tool}: {answer}");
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
}
