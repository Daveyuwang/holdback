//! Hook mode: Claude Code hook events in, hook answers out.
//!
//! For a session that cannot be routed through the proxy, such as one in the Claude desktop app. A PostToolUse
//! hook replaces private values in what a tool returned before the model sees it, a PreToolUse hook puts the
//! values back into what a tool is about to receive, and a MessageDisplay hook puts them back into the text
//! shown to the user. Not covered: the system prompt, what the user types, and the output of a failed tool
//! call, which a hook cannot rewrite.
use crate::protocols::NOTE;
use crate::vault::Vault;
use anyhow::Result;
use serde_json::{Value, json};

/// True when a JSON object holds a binary media payload (such as an image or PDF returned by Read or an MCP tool),
/// so its `data` field should not be fed to the text detector.
fn is_media_object(m: &serde_json::Map<String, Value>) -> bool {
    let kind = m.get("type").and_then(Value::as_str).unwrap_or("");
    if matches!(kind, "image" | "document" | "audio" | "video" | "base64") {
        return true;
    }
    if m.get("encoding").and_then(Value::as_str) == Some("base64") {
        return true;
    }
    ["mimeType", "media_type"]
        .iter()
        .filter_map(|k| m.get(*k).and_then(Value::as_str))
        .any(|mime| !mime.starts_with("text/") && !mime.contains("json") && !mime.contains("xml"))
}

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
            if map_strings(&mut out, &["base64", "file_data", "media_type", "mimeType", "signature", "encrypted_content"], &mut |s| {
                vault.redact_in(s, session)
            })? {
                specific(name, "updatedToolOutput", out)
            } else {
                json!({})
            }
        }
        "PreToolUse" => {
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
    use super::answer;
    use crate::models::DISTILLED;
    use crate::vault::Vault;
    use serde_json::json;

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
