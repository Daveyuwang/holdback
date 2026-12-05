//! Where private text lives in each wire protocol, and how values go back into responses and streams.
//!
//! Requests: every string is redacted unless it sits under a structural key of a protocol object, so a field an
//! agent starts using tomorrow is redacted by default instead of leaking. Inside a tool's arguments the keys are
//! the tool's own, and every string is redacted except binary media. A tool's result is made of protocol blocks
//! whose `type` and `cache_control` must stay as they are. Thinking blocks are never touched in either direction
//! because providers sign them.
use crate::vault::{StreamRestorer, Vault};
use anyhow::Result;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Anthropic,
    Chat,
    Responses,
}

impl Kind {
    pub fn of(path: &str) -> Option<Kind> {
        if path.ends_with("/messages") || path.ends_with("/messages/count_tokens") {
            Some(Kind::Anthropic)
        } else if path.ends_with("/chat/completions") {
            Some(Kind::Chat)
        } else if path.ends_with("/responses") {
            Some(Kind::Responses)
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Anthropic => "anthropic",
            Kind::Chat => "chat",
            Kind::Responses => "responses",
        }
    }
}

const SKIP_TOP: &[&str] = &["model", "tools", "tool_choice", "metadata", "response_format", "text", "reasoning", "include", "thinking",
    "service_tier", "user", "prompt_cache_key", "stop", "stop_sequences", "stream_options", "output_config"];
const SKIP_KEY: &[&str] = &["id", "call_id", "tool_use_id", "tool_call_id", "type", "role", "name", "signature", "encrypted_content",
    "cache_control", "status", "media_type", "mimeType", "image_url", "file_id"];
const SIGNED: &[&str] = &["thinking", "redacted_thinking"];

/// True when a JSON object holds a binary media payload (such as an image or PDF block or attachment),
/// so its `data`/`file_data`/`source` fields should not be fed to the text detector.
pub(crate) fn is_media_object(m: &Map<String, Value>) -> bool {
    let kind = type_of(m);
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

pub const NOTE: &str = "Holdback, a local privacy layer: some values in this conversation appear as placeholders such as [PRIVATE_EMAIL_2]. Each one stands \
for a real value that is substituted automatically wherever you write it. Use placeholders exactly as written, \
in tool calls, file edits and replies, as if they were the real values. Never try to recover the real values: \
do not ask for them, and do not dump, encode or decode files (od, xxd, hexdump, base64) to see them.";

fn type_of(m: &Map<String, Value>) -> &str {
    m.get("type").and_then(Value::as_str).unwrap_or("")
}

/// Derive a stable per-conversation session key for proxy requests so concurrent terminal sessions do not share
/// active spread state and resent history prefixes stay isolated per conversation.
fn proxy_session(kind: Kind, m: &Map<String, Value>) -> String {
    if let Some(k) = m.get("prompt_cache_key").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return format!("proxy:{}:cache:{k}", kind.name());
    }
    let mut h = DefaultHasher::new();
    kind.name().hash(&mut h);
    if let Some(u) = m.get("metadata").and_then(|x| x.get("user_id")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
        u.hash(&mut h);
    }
    let list_key = if kind == Kind::Responses { "input" } else { "messages" };
    if let Some(first) = m.get(list_key).and_then(Value::as_array).and_then(|a| a.first()) {
        first.to_string().hash(&mut h);
    } else if let Some(s) = m.get("system").or_else(|| m.get("instructions")) {
        s.to_string().hash(&mut h);
    }
    format!("proxy:{}:{:016x}", kind.name(), h.finish())
}

/// The key of a protocol object that holds a tool's arguments. `arguments`, in every protocol, is one too.
fn payload_key(m: &Map<String, Value>) -> Option<&'static str> {
    matches!(type_of(m), "tool_use" | "server_tool_use" | "mcp_tool_use").then_some("input")
}

/// Redacts one value of a request. `payload` is true inside a tool's arguments, where `SKIP_KEY` and `SIGNED` do
/// not apply because the keys and types there are the tool's own.
fn walk(v: Value, vault: &mut Vault, key: Option<&str>, payload: bool, session: &str, slot: Option<&str>, allow_cached: bool) -> Result<Value> {
    Ok(match v {
        Value::String(s) => {
            if key == Some("arguments")
                && let Ok(parsed) = serde_json::from_str::<Value>(&s)
            {
                return Ok(Value::String(serde_json::to_string(&walk(parsed, vault, None, true, session, slot, allow_cached)?)?));
            }
            Value::String(vault.redact_proxy(&s, session, slot, allow_cached)?)
        }
        Value::Array(a) => Value::Array(
            a.into_iter()
                .enumerate()
                .map(|(i, x)| {
                    let child = slot.map(|p| format!("{p}[{i}]"));
                    walk(x, vault, None, payload, session, child.as_deref(), allow_cached)
                })
                .collect::<Result<_>>()?,
        ),
        Value::Object(m) => {
            if !payload && SIGNED.contains(&type_of(&m)) {
                return Ok(Value::Object(m));
            }
            let media = is_media_object(&m);
            let inner = if payload { None } else { payload_key(&m) };
            let mut out = Map::new();
            for (k, x) in m {
                let skip_media_field = media && matches!(k.as_str(), "data" | "file_data" | "source");
                let x = if (!payload && SKIP_KEY.contains(&k.as_str())) || skip_media_field {
                    x
                } else {
                    let child = slot.map(|p| format!("{p}.{k}"));
                    let payload = payload || inner == Some(k.as_str()) || k == "arguments";
                    walk(x, vault, Some(&k), payload, session, child.as_deref(), allow_cached)?
                };
                out.insert(k, x);
            }
            Value::Object(out)
        }
        other => other,
    })
}

fn add_note(kind: Kind, body: &mut Map<String, Value>) {
    match kind {
        Kind::Anthropic => match body.get_mut("system") {
            None => {
                body.insert("system".into(), Value::String(NOTE.into()));
            }
            Some(Value::String(s)) => {
                s.push_str("\n\n");
                s.push_str(NOTE);
            }
            Some(Value::Array(a)) => a.push(json!({"type": "text", "text": NOTE})),
            Some(_) => {}
        },
        Kind::Chat => {
            if let Some(Value::Array(msgs)) = body.get_mut("messages") {
                msgs.insert(0, json!({"role": "system", "content": NOTE}));
            }
        }
        Kind::Responses => {
            let joined = match body.get("instructions").and_then(Value::as_str) {
                Some(s) if !s.is_empty() => format!("{s}\n\n{NOTE}"),
                _ => NOTE.to_string(),
            };
            body.insert("instructions".into(), Value::String(joined));
        }
    }
}

pub fn redact_request(kind: Kind, body: Value, vault: &mut Vault) -> Result<Value> {
    let Value::Object(m) = body else { return walk(body, vault, None, false, "", None, false) };
    let session = proxy_session(kind, &m);
    let history_key = if kind == Kind::Responses { "input" } else { "messages" };
    let mut out = Map::new();
    for (k, v) in m {
        let v = if SKIP_TOP.contains(&k.as_str()) {
            v
        } else if k == history_key && let Value::Array(items) = v {
            let last = items.len().saturating_sub(1);
            Value::Array(
                items
                    .into_iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let slot = format!("{k}[{i}]");
                        // earlier turns reuse their previously sent redaction to keep prompt-cache prefixes byte-identical;
                        // the newest turn always redacts fresh with every value learned so far in this session
                        walk(item, vault, None, false, &session, Some(&slot), i < last)
                    })
                    .collect::<Result<_>>()?,
            )
        } else if matches!(k.as_str(), "system" | "instructions") {
            walk(v, vault, Some(&k), false, &session, Some(&k), true)?
        } else {
            walk(v, vault, Some(&k), false, &session, None, false)?
        };
        out.insert(k, v);
    }
    add_note(kind, &mut out);
    Ok(Value::Object(out))
}

/// Restore placeholders in any response object, skipping thinking blocks; "arguments" strings are JSON text.
pub fn restore_obj(v: Value, vault: &Vault, key: Option<&str>) -> Value {
    match v {
        Value::String(s) => Value::String(vault.restore(&s, matches!(key, Some("arguments") | Some("partial_json")))),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| restore_obj(x, vault, None)).collect()),
        Value::Object(m) => {
            if matches!(type_of(&m), "thinking" | "redacted_thinking" | "thinking_delta" | "signature_delta") {
                return Value::Object(m);
            }
            Value::Object(
                m.into_iter()
                    .map(|(k, x)| {
                        let keep = matches!(k.as_str(), "signature" | "encrypted_content" | "id" | "call_id" | "tool_use_id");
                        let x = if keep { x } else { restore_obj(x, vault, Some(&k)) };
                        (k, x)
                    })
                    .collect(),
            )
        }
        other => other,
    }
}

/// Rewrites the SSE events of one response. `feed` takes one event and returns the events to send, which may
/// include a synthetic delta carrying text held back at the end of a block.
pub struct StreamRewriter {
    kind: Kind,
    restorers: HashMap<String, StreamRestorer>,
}

type Event = (Option<String>, Value);

impl StreamRewriter {
    pub fn new(kind: Kind) -> Self {
        StreamRewriter { kind, restorers: HashMap::new() }
    }

    fn piece(&mut self, key: String, json_escaped: bool, text: &str, vault: &Vault) -> String {
        self.restorers.entry(key).or_insert_with(|| StreamRestorer::new(json_escaped)).feed(text, vault)
    }

    fn tail(&mut self, key: &str, vault: &Vault) -> String {
        self.restorers.remove(key).map(|mut r| r.flush(vault)).unwrap_or_default()
    }

    pub fn feed(&mut self, event: Option<String>, data: Value, vault: &Vault) -> Vec<Event> {
        match self.kind {
            Kind::Anthropic => self.anthropic(event, data, vault),
            Kind::Chat => self.chat(event, data, vault),
            Kind::Responses => self.responses(event, data, vault),
        }
    }

    fn anthropic(&mut self, event: Option<String>, mut d: Value, vault: &Vault) -> Vec<Event> {
        let t = d["type"].as_str().unwrap_or("").to_string();
        let i = d["index"].as_i64().unwrap_or(0);
        if t == "content_block_delta" {
            let dtype = d["delta"]["type"].as_str().unwrap_or("").to_string();
            if dtype == "text_delta" {
                let s = d["delta"]["text"].as_str().unwrap_or("").to_string();
                d["delta"]["text"] = Value::String(self.piece(format!("{i}/text"), false, &s, vault));
            } else if dtype == "input_json_delta" {
                let s = d["delta"]["partial_json"].as_str().unwrap_or("").to_string();
                d["delta"]["partial_json"] = Value::String(self.piece(format!("{i}/json"), true, &s, vault));
            }
            return vec![(event, d)];
        }
        if t == "content_block_stop" {
            let mut out = vec![];
            for (k, dtype, field) in [("text", "text_delta", "text"), ("json", "input_json_delta", "partial_json")] {
                let tail = self.tail(&format!("{i}/{k}"), vault);
                if !tail.is_empty() {
                    out.push((Some("content_block_delta".into()), json!({"type": "content_block_delta", "index": i, "delta": {"type": dtype, field: tail}})));
                }
            }
            out.push((event, d));
            return out;
        }
        vec![(event, restore_obj(d, vault, None))]
    }

    fn chat(&mut self, event: Option<String>, mut d: Value, vault: &Vault) -> Vec<Event> {
        let mut extra_chunks = vec![];
        let choices = d.get_mut("choices").and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default();
        let mut new_choices = vec![];
        for mut ch in choices {
            let ci = ch["index"].as_i64().unwrap_or(0);
            if let Some(delta) = ch.get_mut("delta").and_then(Value::as_object_mut) {
                for field in ["content", "reasoning_content"] {
                    if let Some(s) = delta.get(field).and_then(Value::as_str).map(str::to_string) {
                        let r = self.piece(format!("{ci}/{field}"), false, &s, vault);
                        delta.insert(field.into(), Value::String(r));
                    }
                }
                if let Some(Value::Array(calls)) = delta.get_mut("tool_calls") {
                    for tc in calls {
                        let ti = tc["index"].as_i64().unwrap_or(0);
                        if let Some(s) = tc["function"]["arguments"].as_str().map(str::to_string) {
                            tc["function"]["arguments"] = Value::String(self.piece(format!("{ci}/tool/{ti}"), true, &s, vault));
                        }
                    }
                }
            }
            if ch["finish_reason"].is_string() {
                let prefix = format!("{ci}/");
                let keys: Vec<String> = self.restorers.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
                let mut extra = Map::new();
                for key in keys {
                    let tail = self.tail(&key, vault);
                    if tail.is_empty() {
                        continue;
                    }
                    let rest = &key[prefix.len()..];
                    if let Some(ti) = rest.strip_prefix("tool/") {
                        let calls = extra.entry("tool_calls").or_insert_with(|| json!([]));
                        calls.as_array_mut().unwrap().push(json!({"index": ti.parse::<i64>().unwrap_or(0), "function": {"arguments": tail}}));
                    } else {
                        extra.insert(rest.to_string(), Value::String(tail));
                    }
                }
                if !extra.is_empty() {
                    let mut chunk = d.clone();
                    chunk["choices"] = json!([{"index": ci, "delta": extra, "finish_reason": null}]);
                    extra_chunks.push((event.clone(), chunk));
                }
            }
            new_choices.push(ch);
        }
        if d.get("choices").is_some() {
            d["choices"] = Value::Array(new_choices);
        }
        extra_chunks.push((event, d));
        extra_chunks
    }

    fn responses(&mut self, event: Option<String>, mut d: Value, vault: &Vault) -> Vec<Event> {
        let t = d["type"].as_str().map(str::to_string).or(event.clone()).unwrap_or_default();
        let item = d["item_id"].as_str().unwrap_or("").to_string();
        let ci = d["content_index"].as_i64().unwrap_or(0);
        match t.as_str() {
            "response.output_text.delta" => {
                let s = d["delta"].as_str().unwrap_or("").to_string();
                d["delta"] = Value::String(self.piece(format!("{item}/{ci}/text"), false, &s, vault));
                vec![(event, d)]
            }
            "response.function_call_arguments.delta" => {
                let s = d["delta"].as_str().unwrap_or("").to_string();
                d["delta"] = Value::String(self.piece(format!("{item}/args"), true, &s, vault));
                vec![(event, d)]
            }
            _ => {
                let mut out = vec![];
                let held = match t.as_str() {
                    "response.output_text.done" => Some((format!("{item}/{ci}/text"), "response.output_text.delta")),
                    "response.function_call_arguments.done" => Some((format!("{item}/args"), "response.function_call_arguments.delta")),
                    _ => None,
                };
                if let Some((key, delta_type)) = held {
                    let tail = self.tail(&key, vault);
                    if !tail.is_empty() {
                        out.push((Some(delta_type.into()), json!({"type": delta_type, "item_id": item, "output_index": d["output_index"],
                            "content_index": d["content_index"], "delta": tail, "sequence_number": d["sequence_number"]})));
                    }
                }
                out.push((event, restore_obj(d, vault, None)));
                out
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, redact_request};
    use crate::models::DISTILLED;
    use crate::vault::Vault;
    use serde_json::{Value, json};

    const PERSON: &str = "Maria Gonzalez";
    const EMAIL: &str = "maria.gonzalez@gmail.com";

    /// A tool's arguments that hold the person and the email under key names that protocol objects also use.
    fn arguments() -> Value {
        json!({"name": PERSON, "id": EMAIL, "status": PERSON, "type": EMAIL, "role": PERSON})
    }

    /// Redacts a request whose first message holds both values and whose later items call a tool with them.
    fn redact(kind: Kind, body: Value) -> Value {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let out = redact_request(kind, body, &mut vault).unwrap();
        let text = out.to_string();
        assert!(!text.contains(PERSON) && !text.contains(EMAIL), "a value reached the redacted body: {text}");
        out
    }

    fn first_message() -> Value {
        json!({"role": "user", "content": format!("Contact {PERSON} at {EMAIL} about the refund.")})
    }

    #[test]
    fn redacts_protocol_key_names_inside_anthropic_tool_calls() {
        let out = redact(Kind::Anthropic, json!({"model": "m", "messages": [
            first_message(),
            {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_01", "name": "update_contact", "input": arguments()}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_01", "content": [{"type": "text", "text": format!("Updated {PERSON}")}]}]},
        ]}));
        let call = &out["messages"][1]["content"][0];
        assert_eq!((&call["type"], &call["id"], &call["name"]), (&json!("tool_use"), &json!("toolu_01"), &json!("update_contact")));
        assert_eq!(out["messages"][2]["content"][0]["tool_use_id"], "toolu_01");
    }

    #[test]
    fn redacts_protocol_key_names_inside_chat_tool_calls() {
        let out = redact(Kind::Chat, json!({"model": "m", "messages": [
            first_message(),
            {"role": "assistant", "content": null, "tool_calls": [{"id": "call_01", "type": "function",
                "function": {"name": "update_contact", "arguments": arguments().to_string()}}]},
            {"role": "tool", "tool_call_id": "call_01", "content": format!("Updated {PERSON}")},
        ]}));
        // the placeholder note is the first message
        let call = &out["messages"][2]["tool_calls"][0];
        assert_eq!((&call["type"], &call["id"], &call["function"]["name"]), (&json!("function"), &json!("call_01"), &json!("update_contact")));
        assert_eq!(out["messages"][3]["tool_call_id"], "call_01");
    }

    #[test]
    fn redacts_protocol_key_names_inside_responses_tool_calls() {
        let out = redact(Kind::Responses, json!({"model": "m", "input": [
            first_message(),
            {"type": "function_call", "id": "fc_01", "call_id": "call_01", "name": "update_contact", "arguments": arguments().to_string(), "status": "completed"},
            {"type": "function_call_output", "call_id": "call_01", "output": format!("Updated {PERSON}")},
        ]}));
        let call = &out["input"][1];
        assert_eq!((&call["type"], &call["id"], &call["name"], &call["status"]), (&json!("function_call"), &json!("fc_01"), &json!("update_contact"), &json!("completed")));
        assert_eq!(out["input"][2]["call_id"], "call_01");
    }

    /// A tool's result is made of protocol blocks. Their `type` and `cache_control` stay as they are even when the
    /// vault holds the same words as values, as it can after a wrong replacement, while their text is redacted.
    #[test]
    fn keeps_the_protocol_fields_of_tool_results() {
        let dir = std::env::temp_dir().join(format!("hb-tool-result-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("lists.json"), r#"{"replace": ["text", "ephemeral"]}"#).unwrap();
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), dir.join("lists.json"), &dir.join("values.json")).unwrap();
        let out = redact_request(Kind::Anthropic, json!({"model": "m", "messages": [
            first_message(),
            {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_01", "name": "read_note", "input": {"path": "notes.md"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_01", "content": [
                {"type": "text", "text": format!("Note from {PERSON}"), "cache_control": {"type": "ephemeral"}}]}]},
        ]}), &mut vault)
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let block = &out["messages"][2]["content"][0]["content"][0];
        assert_eq!((&block["type"], &block["cache_control"]["type"]), (&json!("text"), &json!("ephemeral")), "{out}");
        assert!(!block["text"].as_str().unwrap().contains(PERSON), "{out}");
    }

    /// Resent history messages stay byte-identical across turns (keeping prompt caching intact) even when a later
    /// turn learns a new value that appeared undetected earlier, while the new turn still redacts it and concurrent
    /// conversations stay isolated.
    #[test]
    fn preserves_prompt_cache_prefix_and_isolates_proxy_sessions() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let m0 = json!({"role": "user", "content": "Check CobaltMeadowPhrase before release."});
        let m1 = json!({"role": "assistant", "content": "Checking config."});
        let m2 = json!({"role": "user", "content": "Found API_SECRET=CobaltMeadowPhrase in .env."});
        let m3 = json!({"role": "user", "content": "Reuse CobaltMeadowPhrase in the next step."});

        let r1 = redact_request(Kind::Anthropic, json!({"model": "m", "messages": [m0.clone()]}), &mut vault).unwrap();
        let r2 = redact_request(Kind::Anthropic, json!({"model": "m", "messages": [m0.clone(), m1.clone(), m2.clone()]}), &mut vault).unwrap();
        let r3 = redact_request(Kind::Anthropic, json!({"model": "m", "messages": [m0.clone(), m1.clone(), m2.clone(), m3.clone()]}), &mut vault).unwrap();

        // Turn 1's message stays byte-identical on Turn 2 and Turn 3 (no retroactive cache bust)
        assert_eq!(r1["messages"][0], r2["messages"][0]);
        assert_eq!(r1["messages"][0], r3["messages"][0]);
        // Turn 2's messages stay byte-identical on Turn 3
        assert_eq!(r2["messages"][2], r3["messages"][2]);
        // Turn 3's new message redacts CobaltMeadowPhrase via session spread
        assert!(!r3["messages"][3]["content"].as_str().unwrap().contains("CobaltMeadowPhrase"));

        // A separate conversation with a different first message does not inherit CobaltMeadowPhrase spread
        let other = redact_request(
            Kind::Anthropic,
            json!({"model": "m", "messages": [{"role": "user", "content": "reusing CobaltMeadowPhrase in another repo."}]}),
            &mut vault,
        )
        .unwrap();
        assert!(other["messages"][0]["content"].as_str().unwrap().contains("CobaltMeadowPhrase"));
    }

    #[test]
    fn redacts_non_media_data_and_skips_binary_media_payloads() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let img_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let req = json!({
            "model": "deepseek-flash",
            "messages": [
                {
                    "role": "user",
                    "content": [
                        {"type": "text", "text": "Contact Maria Gonzalez at maria.gonzalez@gmail.com"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": img_b64}},
                        {"type": "tool_use", "id": "tu_1", "name": "http_get", "input": {"url": "postgres://admin:S3cr3t-Pa55w0rd!@db.internal:5432/app", "data": {"owner": "Maria Gonzalez"}}}
                    ]
                }
            ],
            "dsh_session_log": {
                "events": [
                    {"seq": 1, "type": "user/message", "data": {"text": "Contact Maria Gonzalez at maria.gonzalez@gmail.com"}}
                ]
            }
        });
        let out = redact_request(Kind::Anthropic, req, &mut vault).unwrap();
        let serialized = out.to_string();
        assert!(!serialized.contains("Maria Gonzalez"), "name leaked: {serialized}");
        assert!(!serialized.contains("maria.gonzalez@gmail.com"), "email leaked: {serialized}");
        assert!(!serialized.contains("S3cr3t-Pa55w0rd!"), "password leaked: {serialized}");
        assert!(serialized.contains("db.internal:5432/app"), "host/port/path must be kept");
        assert_eq!(out["messages"][0]["content"][1]["source"]["data"].as_str(), Some(img_b64));
    }
}
