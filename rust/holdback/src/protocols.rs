//! Where private text lives in each wire protocol, and how values go back into responses and streams.
//!
//! Requests: every string is redacted unless it sits under a structural key of a protocol object, so a field an
//! agent starts using tomorrow is redacted by default instead of leaking. Inside a tool's arguments the keys are
//! the tool's own, and every string is redacted except binary media. A tool's result is made of protocol blocks
//! whose `type` and `cache_control` must stay as they are. Thinking blocks are never touched in either direction
//! because providers sign them. A few top-level fields that clients set for the protocol go as they are
//! (`SKIP_TOP`), and in a tool list only the descriptions are redacted, because the client and the provider match
//! on names, schemas and the settings of provider tools.
use crate::checked_json::parse as checked_json;
use crate::vault::{Scope, StreamRestorer, Vault};
use anyhow::{Result, anyhow, ensure};
use fancy_regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;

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

const SKIP_TOP: &[&str] = &["model", "tool_choice", "metadata", "response_format", "text", "reasoning", "include", "thinking", "service_tier",
    "prompt_cache_key", "stream_options", "output_config"];
const SKIP_KEY: &[&str] = &["id", "call_id", "tool_use_id", "tool_call_id", "type", "role", "name", "tool_name", "signature", "encrypted_content", "encrypted_index",
    "cache_control", "status", "media_type", "mimeType", "image_url", "file_id"];
const SIGNED: &[&str] = &["thinking", "redacted_thinking"];
/// A placeholder as holdback writes it.
static WRITTEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[A-Z][A-Z_]*_\d+\]").unwrap());

/// True when a JSON object holds a binary media payload (such as an image or PDF block or attachment),
/// so its `data`/`file_data`/`source` fields should not be fed to the text detector. A document holds what its
/// source says: binary data or a reference in a `base64`, `url` or `file` source, and text in any other, such as
/// a `text` source's `data` or a `content` source's blocks.
pub(crate) fn is_media_object(m: &Map<String, Value>) -> bool {
    let kind = type_of(m);
    if kind == "document"
        && let Some(source) = m.get("source").and_then(Value::as_object)
    {
        return matches!(type_of(source), "base64" | "url" | "file");
    }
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

/// What hook mode adds. A Claude Code without the plugin's module compares an edit with the file before it asks any hook.
pub const HOOK_NOTE: &str = " If an edit fails because its old_string or file_path holds a placeholder, make that change with Bash. \
A tool of an MCP server gets the real value only if the user typed or pasted it, or if that server itself returned it, in this session. For any other value it gets \
the placeholder: tell the user, who can type the value.";

fn type_of(m: &Map<String, Value>) -> &str {
    m.get("type").and_then(Value::as_str).unwrap_or("")
}

/// The session that Claude Code names in `metadata.user_id`, in either form it has had.
static AGENT_SESSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"session.{0,8}?([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})").unwrap());

/// Derive a stable per-conversation session key for proxy requests so concurrent terminal sessions do not share
/// active spread state and resent history prefixes stay isolated per conversation. Where the client names its own
/// session, the key holds that name, so that the workbench can tell which values belong to which session.
fn proxy_session(kind: Kind, m: &Map<String, Value>) -> String {
    if let Some(k) = m.get("prompt_cache_key").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return format!("proxy:{}:cache:{k}", kind.name());
    }
    let mut h = DefaultHasher::new();
    let mut agent = String::new();
    kind.name().hash(&mut h);
    if let Some(u) = m.get("metadata").and_then(|x| x.get("user_id")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
        u.hash(&mut h);
        if let Ok(Some(named)) = AGENT_SESSION.captures(u) {
            agent = format!("{}:", &named[1]);
        }
    }
    let list_key = if kind == Kind::Responses { "input" } else { "messages" };
    if let Some(first) = m.get(list_key).and_then(Value::as_array).and_then(|a| a.first()) {
        first.to_string().hash(&mut h);
    } else if let Some(s) = m.get("system").or_else(|| m.get("instructions")) {
        s.to_string().hash(&mut h);
    }
    format!("proxy:{}:{agent}{:016x}", kind.name(), h.finish())
}

/// The key of a protocol object that holds a tool's arguments. `arguments`, in every protocol, is one too.
fn payload_key(m: &Map<String, Value>) -> Option<&'static str> {
    matches!(type_of(m), "tool_use" | "server_tool_use" | "mcp_tool_use").then_some("input")
}

/// Goes through the texts of a request. `Redaction` replaces what is private in them, and `Texts` only lists them.
trait Walk {
    /// `slot` is the text's place in the request, and `resent` says that an earlier request may have held it there.
    fn text(&mut self, text: &str, slot: Option<&str>, resent: bool) -> Result<String>;
    /// A tool's argument that is a credential from end to end.
    fn credential(&mut self, text: &str) -> Result<String>;

    /// Goes through one value of a request. `payload` is true inside a tool's arguments, where `SKIP_KEY` and `SIGNED`
    /// do not apply because the keys and types there are the tool's own.
    fn walk(&mut self, v: Value, key: Option<&str>, payload: bool, slot: Option<&str>, allow_cached: bool) -> Result<Value> {
        Ok(match v {
            Value::String(s) => {
                if key == Some("arguments") && serde_json::from_str::<serde::de::IgnoredAny>(&s).is_ok() {
                    let parsed = checked_json(s.as_bytes())?;
                    return Ok(Value::String(serde_json::to_string(&self.walk(parsed, None, true, slot, allow_cached)?)?));
                }
                if payload && key.is_some_and(|k| crate::credentials::credential_argument(k, &s)) {
                    return Ok(Value::String(self.credential(&s)?));
                }
                Value::String(self.text(&s, slot, allow_cached)?)
            }
            Value::Array(a) => Value::Array(
                a.into_iter()
                    .enumerate()
                    .map(|(i, x)| {
                        let child = slot.map(|p| format!("{p}[{i}]"));
                        self.walk(x, key.filter(|k| *k != "arguments"), payload, child.as_deref(), allow_cached)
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
                    let child = slot.map(|p| format!("{p}.{k}"));
                    let name = if payload {
                        self.text(&k, child.as_deref(), allow_cached)?
                    } else {
                        k.clone()
                    };
                    ensure!(!out.contains_key(&name), "redacted tool argument names collide");
                    let skip_media_field = media && matches!(k.as_str(), "data" | "file_data" | "source");
                    let x = if (!payload && SKIP_KEY.contains(&k.as_str())) || skip_media_field {
                        x
                    } else {
                        if !payload && k == "arguments" && let Some(raw) = x.as_str() {
                            let parsed = checked_json(raw.as_bytes())?;
                            let arguments = self.walk(parsed, None, true, child.as_deref(), allow_cached)?;
                            Value::String(serde_json::to_string(&arguments)?)
                        } else {
                            let payload = payload || inner == Some(k.as_str()) || k == "arguments";
                            self.walk(x, Some(&k), payload, child.as_deref(), allow_cached)?
                        }
                    };
                    out.insert(name, x);
                }
                Value::Object(out)
            }
            other => other,
        })
    }

    /// Goes through a tool list: only the strings under a `description` key, at any depth. Each tool has a history slot
    /// of its own, keyed by its name, so a resent list stays byte-identical and the prompt cache keeps its prefix.
    fn tools(&mut self, v: Value) -> Result<Value> {
        let Value::Array(list) = v else {
            return self.descriptions(v, false, "tools");
        };
        let list = list
            .into_iter()
            .enumerate()
            .map(|(i, tool)| {
                let name = tool.get("name").or_else(|| tool.pointer("/function/name")).and_then(Value::as_str).map_or_else(|| i.to_string(), str::to_string);
                self.descriptions(tool, false, &format!("tools[{name}]"))
            })
            .collect::<Result<_>>()?;
        Ok(Value::Array(list))
    }

    /// Goes through the strings under a `description` key in `v`; `described` is true inside the value of one.
    fn descriptions(&mut self, v: Value, described: bool, slot: &str) -> Result<Value> {
        Ok(match v {
            Value::String(s) if described => Value::String(self.text(&s, Some(slot), true)?),
            Value::Array(a) => Value::Array(a.into_iter().enumerate().map(|(i, x)| self.descriptions(x, described, &format!("{slot}[{i}]"))).collect::<Result<_>>()?),
            Value::Object(m) => {
                let mut out = Map::new();
                for (k, x) in m {
                    let x = self.descriptions(x, k == "description", &format!("{slot}.{k}"))?;
                    out.insert(k, x);
                }
                Value::Object(out)
            }
            other => other,
        })
    }
}

/// One request's redaction: the conversation it belongs to and the placeholders written into it so far. The reply
/// restores those of them that the sent body holds.
struct Redaction<'a> {
    vault: &'a mut Vault,
    /// Where holdback sends the request. None in hook mode, where Claude Code sends it.
    upstream: Option<&'a str>,
    session: String,
    wrote: HashSet<String>,
}

impl Walk for Redaction<'_> {
    fn text(&mut self, text: &str, slot: Option<&str>, resent: bool) -> Result<String> {
        self.vault.redact_proxy(text, &self.session, self.upstream, slot, resent, &mut self.wrote)
    }

    fn credential(&mut self, text: &str) -> Result<String> {
        self.vault.redact_credential(text, &self.session, self.upstream.is_none(), &mut self.wrote)
    }
}

impl Redaction<'_> {
    /// Goes through a whole request.
    fn request(&mut self, kind: Kind, body: Value) -> Result<Value> {
        let Value::Object(m) = body else {
            return self.walk(body, None, false, None, false);
        };
        let history_key = if kind == Kind::Responses { "input" } else { "messages" };
        let mut out = Map::new();
        for (k, v) in m {
            let v = if SKIP_TOP.contains(&k.as_str()) {
                v
            } else if k == "tools" {
                self.tools(v)?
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
                            self.walk(item, None, false, Some(&slot), i < last)
                        })
                        .collect::<Result<_>>()?,
                )
            } else if matches!(k.as_str(), "system" | "instructions") {
                self.walk(v, Some(&k), false, Some(&k), true)?
            } else {
                self.walk(v, Some(&k), false, None, false)?
            };
            out.insert(k, v);
        }
        Ok(Value::Object(out))
    }
}

/// The texts of a part of a request.
struct Texts(Vec<String>);

impl Walk for Texts {
    fn text(&mut self, text: &str, _: Option<&str>, _: bool) -> Result<String> {
        self.0.push(text.to_owned());
        Ok(text.to_owned())
    }

    fn credential(&mut self, text: &str) -> Result<String> {
        Ok(text.to_owned())
    }
}

/// The texts of a request that are new, so that the detector can look at them all at once and before the vault is
/// locked: those of the newest messages, back to the first message that `known` holds. When there is none, the
/// conversation is new, and so are its system prompt and tools. The walk decides what is sent, and it looks at any
/// text that is missing here.
pub(crate) fn new_texts(kind: Kind, body: &Value, known: impl Fn(&str) -> bool) -> Vec<String> {
    let mut texts = Texts(vec![]);
    let mut old = false;
    let history = body.get(if kind == Kind::Responses { "input" } else { "messages" });
    for message in history.and_then(Value::as_array).into_iter().flatten().rev() {
        let from = texts.0.len();
        let _ = texts.walk(message.clone(), None, false, None, false);
        old = texts.0.len() > from && texts.0[from..].iter().all(|text| known(text));
        if old {
            texts.0.truncate(from);
            break;
        }
    }
    if !old {
        for key in ["input", "system", "instructions"] {
            if let Some(v) = body.get(key).filter(|v| key != "input" || v.is_string()) {
                let _ = texts.walk(v.clone(), Some(key), false, None, false);
            }
        }
        let _ = texts.tools(body.get("tools").cloned().unwrap_or_default());
    }
    texts.0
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
        Kind::Responses => match body.get_mut("instructions") {
            Some(Value::String(s)) if !s.is_empty() => {
                s.push_str("\n\n");
                s.push_str(NOTE);
            }
            Some(Value::Array(items)) => items.push(json!({"type": "message", "role": "developer", "content": NOTE})),
            None | Some(Value::Null | Value::String(_)) => {
                body.insert("instructions".into(), Value::String(NOTE.into()));
            }
            Some(_) => {}
        },
    }
}

/// The placeholders of `wrote` that `body` holds, in its strings and its member names: the scope of the reply, which
/// then holds no placeholder that the provider did not receive.
fn scope_of(body: &Value, wrote: &HashSet<String>) -> HashSet<String> {
    fn visit(v: &Value, found: &mut dyn FnMut(&str)) {
        match v {
            Value::String(s) => found(s),
            Value::Array(a) => a.iter().for_each(|x| visit(x, found)),
            Value::Object(m) => m.iter().for_each(|(k, x)| {
                found(k);
                visit(x, found);
            }),
            _ => {}
        }
    }
    let mut scope = HashSet::new();
    visit(body, &mut |s| scope.extend(WRITTEN.find_iter(s).flatten().map(|m| m.as_str()).filter(|ph| wrote.contains(*ph)).map(str::to_string)));
    scope
}

/// Redacts a request and returns it with the placeholders written into it, reused history slots included: the
/// scope of its reply.
pub fn redact_request(upstream: &str, kind: Kind, body: Value, vault: &mut Vault) -> Result<(Value, HashSet<String>)> {
    let session = body.as_object().map(|m| proxy_session(kind, m)).unwrap_or_default();
    let mut r = Redaction { vault, upstream: Some(upstream), session, wrote: HashSet::new() };
    let mut out = r.request(kind, body)?;
    if let Value::Object(m) = &mut out {
        add_note(kind, m);
    }
    let scope = scope_of(&out, &r.wrote);
    Ok((out, scope))
}

/// Redacts a request that Claude Code sends itself, in hook mode. Its session is the one that the hooks name, and every
/// placeholder written into it restores there from now on.
pub fn redact_own_request(body: Value, session: &str, vault: &mut Vault) -> Result<Value> {
    let mut r = Redaction { vault, upstream: None, session: session.to_owned(), wrote: HashSet::new() };
    let out = r.request(Kind::Anthropic, body)?;
    let wrote = r.wrote;
    vault.grant(session, wrote)?;
    Ok(out)
}

/// Restores the placeholders of `scope` in a response object and adds the known placeholders it leaves as text to
/// `kept`. Outside a tool's input, protocol ids, signatures and thinking blocks stay as they are, and `arguments`
/// strings are JSON text. Inside a tool's input the keys are the tool's own, as `Redaction::walk` treats them, so
/// every string there is restored as plain text.
pub fn restore_obj(v: Value, vault: &Vault, scope: &Scope, kept: &mut usize) -> Result<Value> {
    restore_value(v, vault, None, false, scope, kept)
}

fn restore_arguments(text: &str, vault: &Vault, scope: &Scope, kept: &mut usize) -> Result<String> {
    let original = checked_json(text.as_bytes())?;
    let restored = restore_value(original.clone(), vault, None, true, scope, kept)?;
    if restored == original { Ok(text.to_owned()) } else { Ok(serde_json::to_string(&restored)?) }
}

fn restore_value(v: Value, vault: &Vault, key: Option<&str>, payload: bool, scope: &Scope, kept: &mut usize) -> Result<Value> {
    Ok(match v {
        Value::String(s) => {
            if !payload && matches!(key, Some("arguments" | "partial_json")) {
                Value::String(restore_arguments(&s, vault, scope, kept)?)
            } else {
                let (out, n) = vault.restore(&s, false, scope);
                *kept += n;
                Value::String(out)
            }
        }
        Value::Array(a) => Value::Array(a.into_iter().map(|x| restore_value(x, vault, None, payload, scope, kept)).collect::<Result<_>>()?),
        Value::Object(m) => {
            if !payload && matches!(type_of(&m), "thinking" | "redacted_thinking" | "thinking_delta" | "signature_delta") {
                return Ok(Value::Object(m));
            }
            let inner = if payload { None } else { payload_key(&m) };
            let mut names = HashMap::new();
            let mut targets = HashSet::new();
            let mut collisions = HashSet::new();
            if payload {
                for name in m.keys() {
                    let (target, n) = vault.restore(name, false, scope);
                    *kept += n;
                    if target != *name {
                        if m.contains_key(&target) || !targets.insert(target.clone()) {
                            collisions.insert(target.clone());
                        }
                        names.insert(name.clone(), (target, n));
                    }
                }
            }
            let mut out = Map::new();
            for (name, x) in m {
                let keep = !payload && matches!(name.as_str(), "signature" | "encrypted_content" | "id" | "call_id" | "tool_use_id");
                let data = payload || inner == Some(name.as_str()) || name == "arguments" && x.is_object();
                let x = if keep { x } else { restore_value(x, vault, Some(&name), data, scope, kept)? };
                let name = match names.remove(&name) {
                    Some((target, counted)) if collisions.contains(&target) => {
                        let (_, known) = vault.restore(&name, false, &Scope::Request(&HashSet::new()));
                        *kept += known - counted;
                        name
                    }
                    Some((target, _)) => target,
                    None => name,
                };
                ensure!(out.insert(name, x).is_none(), "restored tool argument names collide");
            }
            Value::Object(out)
        }
        other => other,
    })
}

/// Rewrites the SSE events of one response. `feed` takes one event and returns the events to send, which may
/// include a synthetic delta carrying text held back at the end of a block. It restores only the placeholders
/// written into the request that the response answers, and counts the known ones it leaves as text in `kept`.
pub struct StreamRewriter {
    kind: Kind,
    scope: HashSet<String>,
    restorers: HashMap<String, StreamRestorer>,
    arguments: HashMap<String, String>,
    starts: HashMap<String, Event>,
    chat_headers: HashMap<i64, Vec<Value>>,
    argument_bytes: usize,
    next_sequence: Option<u64>,
    pub kept: usize,
}

type Event = (Option<String>, Value);

impl StreamRewriter {
    pub fn new(kind: Kind, scope: HashSet<String>) -> Self {
        StreamRewriter {
            kind,
            scope,
            restorers: HashMap::new(),
            arguments: HashMap::new(),
            starts: HashMap::new(),
            chat_headers: HashMap::new(),
            argument_bytes: 0,
            next_sequence: None,
            kept: 0,
        }
    }

    fn piece(&mut self, key: String, text: &str, vault: &Vault) -> String {
        let scope = Scope::Request(&self.scope);
        self.restorers.entry(key).or_insert_with(|| StreamRestorer::new(false)).feed(text, vault, &scope, &mut self.kept)
    }

    fn tail(&mut self, key: &str, vault: &Vault) -> String {
        let scope = Scope::Request(&self.scope);
        self.restorers.remove(key).map(|mut r| r.flush(vault, &scope, &mut self.kept)).unwrap_or_default()
    }

    pub fn has_pending_arguments(&self) -> bool {
        !self.arguments.is_empty() || !self.starts.is_empty() || !self.chat_headers.is_empty()
    }

    fn buffer_arguments(&mut self, key: String, piece: &str) -> Result<()> {
        const LIMIT: usize = 32 * 1024 * 1024;
        ensure!(piece.len() <= LIMIT - self.argument_bytes, "tool argument buffer is full");
        self.argument_bytes += piece.len();
        self.arguments.entry(key).or_default().push_str(piece);
        Ok(())
    }

    fn finish_arguments(&mut self, key: &str, vault: &Vault) -> Result<Option<String>> {
        let Some(raw) = self.arguments.remove(key) else {
            return Ok(None);
        };
        self.argument_bytes -= raw.len();
        ensure!(!raw.is_empty(), "incomplete tool arguments");
        restore_arguments(&raw, vault, &Scope::Request(&self.scope), &mut self.kept).map(Some)
    }

    fn whole(&mut self, d: Value, vault: &Vault) -> Result<Value> {
        restore_obj(d, vault, &Scope::Request(&self.scope), &mut self.kept)
    }

    pub fn feed(&mut self, event: Option<String>, data: Value, vault: &Vault) -> Result<Vec<Event>> {
        match self.kind {
            Kind::Anthropic => self.anthropic(event, data, vault),
            Kind::Chat => self.chat(event, data, vault),
            Kind::Responses => {
                if self.next_sequence.is_none() {
                    self.next_sequence = data["sequence_number"].as_u64();
                }
                let mut events = self.responses(event, data, vault)?;
                for (_, event) in &mut events {
                    if event["sequence_number"].is_number()
                        && let Some(next) = &mut self.next_sequence
                    {
                        event["sequence_number"] = json!(*next);
                        *next = next.saturating_add(1);
                    }
                }
                Ok(events)
            }
        }
    }

    fn anthropic(&mut self, event: Option<String>, mut d: Value, vault: &Vault) -> Result<Vec<Event>> {
        let t = d["type"].as_str().unwrap_or("").to_string();
        let i = d["index"].as_i64().unwrap_or(0);
        if t == "content_block_start" && d["content_block"].as_object().and_then(payload_key).is_some() {
            ensure!(self.starts.insert(format!("{i}/json"), (event, d)).is_none(), "duplicate tool start");
            return Ok(vec![]);
        }
        if t == "content_block_delta" {
            let dtype = d["delta"]["type"].as_str().unwrap_or("").to_string();
            if dtype == "text_delta" {
                let s = d["delta"]["text"].as_str().unwrap_or("").to_string();
                d["delta"]["text"] = Value::String(self.piece(format!("{i}/text"), &s, vault));
            } else if dtype == "input_json_delta" {
                let s = d["delta"]["partial_json"].as_str().ok_or_else(|| anyhow!("invalid tool argument delta"))?.to_string();
                self.buffer_arguments(format!("{i}/json"), &s)?;
                return Ok(vec![]);
            }
            return Ok(vec![(event, d)]);
        }
        if t == "content_block_stop" {
            let mut out = vec![];
            let key = format!("{i}/json");
            if let Some((label, mut start)) = self.starts.remove(&key) {
                let input = &mut start["content_block"]["input"];
                // A no-argument call can send a complete input object and only zero-byte deltas.
                if input.is_object() && self.arguments.get(&key).is_some_and(String::is_empty) {
                    self.arguments.remove(&key);
                } else if let Some(raw) = self.arguments.get(&key)
                    && !input.as_object().is_some_and(Map::is_empty)
                {
                    ensure!(*input == checked_json(raw.as_bytes())?, "inconsistent tool arguments");
                    *input = json!({});
                }
                out.push((label, self.whole(start, vault)?));
            }
            for (k, dtype, field) in [("text", "text_delta", "text"), ("json", "input_json_delta", "partial_json")] {
                let key = format!("{i}/{k}");
                let tail = if k == "json" { self.finish_arguments(&key, vault)?.unwrap_or_default() } else { self.tail(&key, vault) };
                if !tail.is_empty() {
                    out.push((Some("content_block_delta".into()), json!({"type": "content_block_delta", "index": i, "delta": {"type": dtype, field: tail}})));
                }
            }
            out.push((event, d));
            return Ok(out);
        }
        ensure!(t != "message_stop" || !self.has_pending_arguments(), "incomplete tool arguments");
        Ok(vec![(event, self.whole(d, vault)?)])
    }

    fn chat(&mut self, event: Option<String>, mut d: Value, vault: &Vault) -> Result<Vec<Event>> {
        let mut extra_chunks = vec![];
        let choices = d.get_mut("choices").and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default();
        let mut new_choices = vec![];
        for mut ch in choices {
            let ci = ch["index"].as_i64().unwrap_or(0);
            if let Some(delta) = ch.get_mut("delta").and_then(Value::as_object_mut) {
                for field in ["content", "reasoning_content"] {
                    if let Some(s) = delta.get(field).and_then(Value::as_str).map(str::to_string) {
                        let r = self.piece(format!("{ci}/{field}"), &s, vault);
                        delta.insert(field.into(), Value::String(r));
                    }
                }
                if let Some(mut call) = delta.remove("function_call") {
                    if let Some(piece) = call.as_object_mut().and_then(|f| f.remove("arguments")) {
                        self.buffer_arguments(format!("{ci}/function_call"), piece.as_str().ok_or_else(|| anyhow!("invalid tool arguments"))?)?;
                    }
                    if call.as_object().is_some_and(|f| !f.is_empty()) {
                        self.chat_headers.entry(ci).or_default().push(json!({"function_call":call}));
                    }
                }
                if let Some(Value::Array(calls)) = delta.remove("tool_calls") {
                    let mut headers = Vec::new();
                    for mut call in calls {
                        let ti = call["index"].as_i64().unwrap_or(0);
                        if let Some(function) = call.get_mut("function").and_then(Value::as_object_mut) {
                            if let Some(piece) = function.remove("arguments") {
                                self.buffer_arguments(format!("{ci}/tool/{ti}"), piece.as_str().ok_or_else(|| anyhow!("invalid tool arguments"))?)?;
                            }
                            if function.is_empty() {
                                call.as_object_mut().unwrap().remove("function");
                            }
                        }
                        if call.as_object().is_some_and(|m| m.keys().any(|k| k != "index")) {
                            headers.push(call);
                        }
                    }
                    if !headers.is_empty() {
                        self.chat_headers.entry(ci).or_default().push(json!({"tool_calls":headers}));
                    }
                }
            }
            if ch["finish_reason"].is_string() {
                let prefix = format!("{ci}/");
                let keys: Vec<String> = self.restorers.keys().chain(self.arguments.keys()).filter(|k| k.starts_with(&prefix)).cloned().collect();
                let mut extra = Map::new();
                for key in keys {
                    let tail = match self.finish_arguments(&key, vault)? {
                        Some(args) => args,
                        None => self.tail(&key, vault),
                    };
                    if tail.is_empty() {
                        continue;
                    }
                    let rest = &key[prefix.len()..];
                    if let Some(ti) = rest.strip_prefix("tool/") {
                        let calls = extra.entry("tool_calls").or_insert_with(|| json!([]));
                        calls.as_array_mut().unwrap().push(json!({"index": ti.parse::<i64>().unwrap_or(0), "function": {"arguments": tail}}));
                    } else if rest == "function_call" {
                        extra.insert(rest.into(), json!({"arguments": tail}));
                    } else {
                        extra.insert(rest.to_string(), Value::String(tail));
                    }
                }
                let headers = self.chat_headers.remove(&ci).unwrap_or_default();
                if !extra.is_empty() || !headers.is_empty() {
                    if ch.get("delta").and_then(Value::as_object).is_some_and(|delta| !delta.is_empty()) {
                        let mut initial = d.clone();
                        initial["choices"] = json!([{"index": ci, "delta": ch["delta"].take(), "finish_reason": null}]);
                        extra_chunks.push((event.clone(), initial));
                        ch["delta"] = json!({});
                    }
                    for delta in headers.into_iter().chain((!extra.is_empty()).then_some(Value::Object(extra))) {
                        let mut chunk = d.clone();
                        chunk["choices"] = json!([{"index": ci, "delta": delta, "finish_reason": null}]);
                        extra_chunks.push((event.clone(), chunk));
                    }
                }
            }
            new_choices.push(ch);
        }
        if d.get("choices").is_some() {
            d["choices"] = Value::Array(new_choices);
        }
        extra_chunks.push((event, d));
        Ok(extra_chunks)
    }

    fn responses(&mut self, event: Option<String>, mut d: Value, vault: &Vault) -> Result<Vec<Event>> {
        let t = d["type"].as_str().map(str::to_string).or(event.clone()).unwrap_or_default();
        let item = d["item_id"].as_str().map(str::to_owned).unwrap_or_else(|| format!("output-{}", d["output_index"]));
        let ci = d["content_index"].as_i64().unwrap_or(0);
        match t.as_str() {
            "response.output_item.added" if matches!(d["item"]["type"].as_str(), Some("function_call" | "mcp_call")) => {
                let id = d["item"]["id"].as_str().unwrap_or(&item);
                ensure!(self.starts.insert(format!("{id}/args"), (event, d)).is_none(), "duplicate tool start");
                Ok(vec![])
            }
            "response.output_text.delta" => {
                let s = d["delta"].as_str().unwrap_or("").to_string();
                d["delta"] = Value::String(self.piece(format!("{item}/{ci}/text"), &s, vault));
                Ok(vec![(event, d)])
            }
            "response.function_call_arguments.delta" | "response.mcp_call_arguments.delta" => {
                let piece = d["delta"].as_str().ok_or_else(|| anyhow!("invalid tool argument delta"))?;
                self.buffer_arguments(format!("{item}/args"), piece)?;
                Ok(vec![])
            }
            _ => {
                let mut out = vec![];
                let completed_item = t == "response.output_item.done";
                let id = d["item"]["id"].as_str().unwrap_or(&item);
                let held = match t.as_str() {
                    "response.output_item.done"
                        if self.arguments.contains_key(&format!("{id}/args")) || self.starts.contains_key(&format!("{id}/args")) =>
                    {
                        let delta = if d["item"]["type"] == "mcp_call" {
                            "response.mcp_call_arguments.delta"
                        } else {
                            "response.function_call_arguments.delta"
                        };
                        Some((format!("{id}/args"), delta))
                    }
                    "response.output_text.done" => Some((format!("{item}/{ci}/text"), "response.output_text.delta")),
                    "response.mcp_call_arguments.done" => Some((format!("{item}/args"), "response.mcp_call_arguments.delta")),
                    "response.function_call_arguments.done" => Some((format!("{item}/args"), "response.function_call_arguments.delta")),
                    _ => None,
                };
                if let Some((key, delta_type)) = held {
                    let tail = if key.ends_with("/args") {
                        let snapshot = if completed_item { &d["item"]["arguments"] } else { &d["arguments"] };
                        if let (Some(raw), Some(done)) = (self.arguments.get(&key), snapshot.as_str()) {
                            ensure!(raw == done || checked_json(raw.as_bytes())? == checked_json(done.as_bytes())?, "inconsistent tool arguments");
                        }
                        self.finish_arguments(&key, vault)?.unwrap_or_default()
                    } else {
                        self.tail(&key, vault)
                    };
                    if let Some((label, mut start)) = self.starts.remove(&key) {
                        // An added item's empty arguments field is framing until its argument deltas arrive.
                        let empty = start.pointer_mut("/item/arguments").filter(|v| v.as_str() == Some("")).map(Value::take);
                        let mut start = self.whole(start, vault)?;
                        if let Some(empty) = empty {
                            start["item"]["arguments"] = empty;
                        }
                        out.push((label, start));
                    }
                    if !tail.is_empty() {
                        out.push((Some(delta_type.into()), json!({"type": delta_type, "item_id": if completed_item { id } else { &item }, "output_index": d["output_index"],
                            "content_index": d["content_index"], "delta": tail, "sequence_number": d["sequence_number"]})));
                    }
                }
                ensure!(t != "response.completed" || !self.has_pending_arguments(), "incomplete tool arguments");
                out.push((event, self.whole(d, vault)?));
                Ok(out)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, NOTE, new_texts, redact_request, restore_obj};
    use crate::models::DISTILLED;
    use crate::vault::{Scope, Vault};
    use serde_json::{Map, Value, json};

    const PERSON: &str = "Maria Gonzalez";
    const EMAIL: &str = "maria.gonzalez@gmail.com";

    /// A tool's arguments that hold the person and the email under key names that protocol objects also use.
    fn arguments() -> Value {
        json!({"name": PERSON, "id": EMAIL, "status": PERSON, "type": EMAIL, "role": PERSON})
    }

    /// Redacts a request whose first message holds both values and whose later items call a tool with them.
    fn redact(kind: Kind, body: Value) -> Value {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let out = redact_request("test", kind, body, &mut vault).unwrap().0;
        let text = out.to_string();
        assert!(!text.contains(PERSON) && !text.contains(EMAIL), "a value reached the redacted body: {text}");
        out
    }

    fn first_message() -> Value {
        json!({"role": "user", "content": format!("Contact {PERSON} at {EMAIL} about the refund.")})
    }

    /// The texts that are looked at ahead are those of the new messages: what a tool returned and what it was given, but
    /// no names, ids, images or thoughts, and nothing from before a message that is known.
    #[test]
    fn lists_the_texts_of_new_messages() {
        let tools = json!([{"name": "Read", "description": "Reads a file", "input_schema": {"properties": {"path": {"type": "string", "description": "Where it is"}}}}]);
        let turn = json!([{"type": "thinking", "thinking": "a thought", "signature": "c2ln"}, {"type": "text", "text": "I will read it."},
            {"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"path": "notes.txt", "password": "abcd1234efgh"}}]);
        let result = json!([{"type": "tool_result", "tool_use_id": "toolu_1", "content": [{"type": "text", "text": "the notes"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}}]}]);
        let body = json!({"model": "m", "system": "Be brief.", "tools": tools,
            "messages": [{"role": "user", "content": "Read my notes."}, {"role": "assistant", "content": turn}, {"role": "user", "content": result}]});
        let newest = ["the notes", "I will read it.", "path", "notes.txt", "password"];
        assert_eq!(new_texts(Kind::Anthropic, &body, |text| text == "Read my notes."), newest);
        let all = [&newest[..], &["Read my notes.", "Be brief.", "Reads a file", "Where it is"]].concat();
        assert_eq!(new_texts(Kind::Anthropic, &body, |_| false), all);
        assert!(new_texts(Kind::Anthropic, &body, |_| true).is_empty());

        let chat = json!({"messages": [{"role": "user", "content": "one"},
            {"role": "assistant", "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "run", "arguments": "{\"cmd\": \"ls\"}"}}]},
            {"role": "tool", "tool_call_id": "call_1", "content": "a.txt"}]});
        assert_eq!(new_texts(Kind::Chat, &chat, |text| text == "one"), ["a.txt", "cmd", "ls"]);
        assert_eq!(new_texts(Kind::Responses, &json!({"input": "last", "instructions": "Be brief."}), |_| false), ["last", "Be brief."]);
    }

    #[test]
    fn structured_credentials_restore_only_in_the_request_that_sent_them() {
        for kind in [Kind::Anthropic, Kind::Chat, Kind::Responses] {
            let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
            let args = json!({"password":"tiny","tokens":["09ab892aacbc3321","8b485daab23abc43"],"max_tokens":200,
                "request_id":"1a23b456-ffff-4fff-aaaa-aaaabbbbcccc","nested":{"apiKey":"short"}});
            let (body, pointer) = match kind {
                Kind::Anthropic => (json!({"messages":[{"content":[{"type":"tool_use","input":args}]}]}), "/messages/0/content/0/input"),
                Kind::Chat => (json!({"messages":[{"tool_calls":[{"function":{"arguments":args.to_string()}}]}]}), "/messages/1/tool_calls/0/function/arguments"),
                Kind::Responses => (json!({"input":[{"type":"function_call","arguments":args.to_string()}]}), "/input/0/arguments"),
            };
            let (sent, scope) = redact_request("test", kind, body.clone(), &mut vault).unwrap();
            let data = sent.pointer(pointer).unwrap();
            let parsed: Value = if kind == Kind::Anthropic { data.clone() } else { serde_json::from_str(data.as_str().unwrap()).unwrap() };
            for path in ["/password", "/tokens/0", "/tokens/1", "/nested/apiKey"] {
                let ph = parsed.pointer(path).unwrap().as_str().unwrap();
                assert!(scope.contains(ph) && ph.starts_with("[SECRET_"));
            }
            assert_eq!(parsed["request_id"], args["request_id"]);
            assert_eq!(parsed["max_tokens"], 200);
            assert_eq!(redact_request("test", kind, body, &mut vault).unwrap().0, sent);
            let reply = if kind == Kind::Anthropic { json!({"type":"tool_use","input":data}) } else { json!({"arguments":data}) };
            let actual = restore_obj(reply.clone(), &vault, &Scope::Request(&scope), &mut 0).unwrap();
            let expected = if kind == Kind::Anthropic { json!({"type":"tool_use","input":args}) } else { json!({"arguments":args.to_string()}) };
            assert_eq!(actual, expected);
            assert_eq!(restore_obj(reply.clone(), &vault, &Scope::Request(&Default::default()), &mut 0).unwrap(), reply);
            let (other, _) = redact_request("other", Kind::Responses, json!({"input":"tiny"}), &mut vault).unwrap();
            assert_eq!(other["input"], "tiny");
        }
    }

    #[test]
    fn data_keys_share_scope_and_keep_resent_history() {
        for kind in [Kind::Anthropic, Kind::Chat, Kind::Responses] {
            let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
            let args = json!({(EMAIL): {"ordinary": 7}});
            let call = match kind {
                Kind::Anthropic => json!({"messages":[{"content":[{"type":"tool_use","input":args}]}]}),
                Kind::Chat => json!({"messages":[{"tool_calls":[{"function":{"arguments":args.to_string()}}]}]}),
                Kind::Responses => json!({"input":[{"type":"function_call","arguments":args.to_string()}]}),
            };
            let (sent, scope) = redact_request("test", kind, call.clone(), &mut vault).unwrap();
            assert!(!sent.to_string().contains(EMAIL));
            let ph = scope.iter().find(|ph| ph.starts_with("[PRIVATE_EMAIL_")).unwrap();
            let data = json!({(ph): {"ordinary": 7}});
            let reply = if kind == Kind::Anthropic { json!({"type":"tool_use","input":data}) } else { json!({"arguments":data.to_string()}) };
            let restored = restore_obj(reply, &vault, &Scope::Request(&scope), &mut 0).unwrap();
            let actual = if kind == Kind::Anthropic {
                restored["input"].clone()
            } else {
                serde_json::from_str(restored["arguments"].as_str().unwrap()).unwrap()
            };
            assert_eq!(actual, args);

            let history = if kind == Kind::Responses { "input" } else { "messages" };
            let mut resend = call.clone();
            resend[history].as_array_mut().unwrap().push(json!({"role":"user","content":"once more"}));
            let (later, _) = redact_request("test", kind, resend, &mut vault).unwrap();
            assert_eq!(
                sent[history][if kind == Kind::Chat { 1 } else { 0 }].to_string(),
                later[history][if kind == Kind::Chat { 1 } else { 0 }].to_string()
            );

            for reversed in [false, true] {
                let duplicate = if reversed { json!({(ph):1,(EMAIL):2}) } else { json!({(EMAIL):2,(ph):1}) };
                let err = redact_request(
                    "test",
                    Kind::Anthropic,
                    json!({"type":"tool_use","input":duplicate,"messages":[{"content":[{"type":"tool_use","input":duplicate}]}]}),
                    &mut vault,
                )
                .unwrap_err();
                assert!(!err.to_string().contains(EMAIL));
                let bare = ph.trim_matches(['[', ']']);
                let names = if reversed { json!({(ph):1,(bare):2}) } else { json!({(bare):2,(ph):1}) };
                let args = super::restore_arguments(&names.to_string(), &vault, &Scope::Request(&scope), &mut 0).unwrap();
                assert_eq!(args, names.to_string());
            }
        }
    }

    #[test]
    fn a_resent_key_keeps_its_first_spelling_after_learning() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let key = "CobaltMeadowPhrase";
        let call = json!({"role":"assistant","content":[{"type":"tool_use","input":{(key):1}}]});
        let learned = json!({"role":"user","content":format!("Found API_SECRET={key} in .env.")});
        let request = |messages: Value| json!({"messages":messages,"prompt_cache_key":"key history"});
        let (before, _) = redact_request("test", Kind::Anthropic, request(json!([call])), &mut vault).unwrap();
        assert!(before["messages"][0].to_string().contains(key));
        redact_request("test", Kind::Anthropic, request(json!([call, learned])), &mut vault).unwrap();
        let (after, _) = redact_request("test", Kind::Anthropic, request(json!([call, learned, call])), &mut vault).unwrap();
        assert_eq!(before["messages"][0].to_string(), after["messages"][0].to_string());
        assert!(!after["messages"][2].to_string().contains(key));
    }

    #[test]
    fn interleaved_calls_release_only_complete_arguments() {
        use super::StreamRewriter;
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let (_, scope) = redact_request("test", Kind::Responses, json!({"input":EMAIL}), &mut vault).unwrap();
        let ph = scope.iter().next().unwrap();
        let mut stream = StreamRewriter::new(Kind::Responses, scope.clone());
        for id in ["a", "b"] {
            let e = json!({"type":"response.output_item.added","item":{"id":id,"type":"function_call","arguments":""}});
            assert!(stream.feed(None, e, &vault).unwrap().is_empty());
            let piece = format!("{{\"{ph}\":");
            let e = json!({"type":"response.function_call_arguments.delta","item_id":id,"delta":piece});
            assert!(stream.feed(None, e, &vault).unwrap().is_empty());
        }
        for (id, n) in [("b", 2), ("a", 1)] {
            let e = json!({"type":"response.function_call_arguments.delta","item_id":id,"delta":format!("{n}}}")});
            assert!(stream.feed(None, e, &vault).unwrap().is_empty());
            let e = json!({"type":"response.output_item.done","item":{"type":"function_call","id":id,"arguments":json!({(ph):n}).to_string()}});
            let out = stream.feed(None, e, &vault).unwrap();
            assert_eq!(out[0].1["item"]["id"], id);
            assert_eq!(out[0].1["item"]["arguments"], "");
            assert_eq!(out[1].1["delta"], json!({(EMAIL):n}).to_string());
        }
        assert!(!stream.has_pending_arguments());
    }

    #[test]
    fn complete_tool_argument_strings_require_json() {
        let vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let scope = Scope::Request(&Default::default());
        for arguments in ["", "{", "{}"] {
            for reply in [
                json!({"choices":[{"message":{"tool_calls":[{"function":{"name":"ping","arguments":arguments}}]}}]}),
                json!({"output":[{"type":"function_call","name":"ping","arguments":arguments}]}),
            ] {
                let restored = restore_obj(reply.clone(), &vault, &scope, &mut 0);
                if arguments == "{}" {
                    assert_eq!(restored.unwrap(), reply);
                } else {
                    assert!(restored.is_err());
                }
            }
        }
    }

    #[test]
    fn anthropic_empty_deltas_preserve_complete_start_input() {
        let vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        for (input, fragment, accepted) in [(json!({}), "", true), (json!({"number": 7}), "", true), (json!({}), "{", false), (Value::Null, "", false)] {
            let mut stream = super::StreamRewriter::new(Kind::Anthropic, Default::default());
            let start = json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t","name":"ping","input":input}});
            assert!(stream.feed(None, start.clone(), &vault).unwrap().is_empty());
            let delta = json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":fragment}});
            assert!(stream.feed(None, delta, &vault).unwrap().is_empty());
            let stop = json!({"type":"content_block_stop","index":0});
            let result = stream.feed(None, stop.clone(), &vault);
            if accepted {
                assert_eq!(result.unwrap(), [(None, start), (None, stop)]);
                assert!(!stream.has_pending_arguments());
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[test]
    fn streamed_tool_arguments_are_validated_before_delivery() {
        use super::StreamRewriter;
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let (sent, scope) = redact_request("test", Kind::Responses, json!({"input":EMAIL}), &mut vault).unwrap();
        let ph = sent["input"].as_str().unwrap();
        let args = json!({(ph): 1,"nested":{(ph):2}}).to_string();
        let restored = json!({(EMAIL):1,"nested":{(EMAIL):2}}).to_string();
        for kind in [Kind::Chat, Kind::Anthropic, Kind::Responses] {
            for (raw, expected) in [(args.as_str(), Some(restored.as_str())), ("{}", Some("{}")), ("", None), ("{", None), (r#"{"one":1,"one":2}"#, None)] {
                let mut stream = StreamRewriter::new(kind, scope.clone());
                for (i, piece) in std::iter::once(b"".as_slice()).chain(raw.as_bytes().chunks(5)).enumerate() {
                    let part = std::str::from_utf8(piece).unwrap();
                    let delta = match kind {
                        Kind::Anthropic => json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":part}}),
                        Kind::Chat => json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"function":{"arguments":part}}]}}]}),
                        Kind::Responses => json!({"type":"response.function_call_arguments.delta","item_id":"a","sequence_number":i,"delta":part}),
                    };
                    let out = stream.feed(None, delta, &vault).unwrap();
                    assert!(out.iter().all(|(_, v)| v.pointer("/choices/0/delta/tool_calls/0/function/arguments").is_none()));
                }
                let done = match kind {
                    Kind::Anthropic => json!({"type":"content_block_stop","index":1}),
                    Kind::Chat => json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
                    Kind::Responses => json!({"type":"response.function_call_arguments.done","item_id":"a","arguments":raw}),
                };
                let result = stream.feed(None, done, &vault);
                if let Some(want) = expected {
                    let events = result.unwrap();
                    let arg_path = match kind {
                        Kind::Anthropic => "/delta/partial_json",
                        Kind::Chat => "/choices/0/delta/tool_calls/0/function/arguments",
                        Kind::Responses => "/delta",
                    };
                    assert_eq!(events[0].1.pointer(arg_path).and_then(Value::as_str), Some(want));
                } else {
                    assert!(result.is_err());
                }
            }
        }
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
        std::fs::write(dir.join("lists.json"), r#"{"replace": ["text", "ephemeral", "lookup"]}"#).unwrap();
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), dir.join("lists.json"), &dir.join("values.json")).unwrap();
        let cited = json!({"type": "web_search_result_location", "encrypted_index": "lookup"});
        let out = redact_request("test", Kind::Anthropic, json!({"model": "m", "messages": [
            first_message(),
            {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_01", "name": "read_note", "input": {"path": "notes.md"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_01", "content": [
                {"type": "text", "text": format!("Note from {PERSON}"), "cache_control": {"type": "ephemeral"}},
                {"type": "tool_reference", "tool_name": "lookup"}, {"type": "text", "text": "Found it.", "citations": [cited]}]}]},
        ]}), &mut vault)
        .unwrap()
        .0;
        let _ = std::fs::remove_dir_all(&dir);
        let blocks = &out["messages"][2]["content"][0]["content"];
        assert_eq!((&blocks[1]["tool_name"], &blocks[2]["citations"][0]), (&json!("lookup"), &cited), "{out}");
        let block = &blocks[0];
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

        let (r1, _) = redact_request("test", Kind::Anthropic, json!({"model": "m", "messages": [m0.clone()]}), &mut vault).unwrap();
        let (r2, s2) = redact_request("test", Kind::Anthropic, json!({"model": "m", "messages": [m0.clone(), m1.clone(), m2.clone()]}), &mut vault).unwrap();
        let (r3, s3) = redact_request("test", Kind::Anthropic, json!({"model": "m", "messages": [m0.clone(), m1.clone(), m2.clone(), m3.clone()]}), &mut vault).unwrap();

        // Turn 1's message stays byte-identical on Turn 2 and Turn 3 (no retroactive cache bust)
        assert_eq!(r1["messages"][0], r2["messages"][0]);
        assert_eq!(r1["messages"][0], r3["messages"][0]);
        // Turn 2's messages stay byte-identical on Turn 3, and the placeholders of the reused redaction stay in the
        // scope of Turn 3's reply
        assert_eq!(r2["messages"][2], r3["messages"][2]);
        assert!(!s2.is_empty() && s2.is_subset(&s3), "{s2:?} {s3:?}");
        // Turn 3's new message redacts CobaltMeadowPhrase via session spread
        assert!(!r3["messages"][3]["content"].as_str().unwrap().contains("CobaltMeadowPhrase"));

        // A separate conversation with a different first message does not inherit CobaltMeadowPhrase spread
        let other = redact_request(
            "test",
            Kind::Anthropic,
            json!({"model": "m", "messages": [{"role": "user", "content": "reusing CobaltMeadowPhrase in another repo."}]}),
            &mut vault,
        )
        .unwrap()
        .0;
        assert!(other["messages"][0]["content"].as_str().unwrap().contains("CobaltMeadowPhrase"));
    }

    /// The workbench finds a session's values by the name that the client gave the session.
    #[test]
    fn a_key_holds_the_name_of_the_agents_session() {
        let id = "0b8e6a52-1f7c-4d1e-9a53-2f60c1d7e001";
        let key = |kind, body: Value| super::proxy_session(kind, body.as_object().unwrap());
        for user in [format!("user_ab12_account__session_{id}"), json!({"device_id": "ab12", "session_id": id}).to_string()] {
            let of = |first: &str| key(Kind::Anthropic, json!({"metadata": {"user_id": user}, "messages": [{"role": "user", "content": first}]}));
            assert!(of("one").contains(id) && of("two").contains(id), "{user}");
            assert_ne!(of("one"), of("two"), "a helper of the session shares its known values");
        }
        assert!(key(Kind::Responses, json!({"prompt_cache_key": id, "input": "go"})).ends_with(id));
        assert!(!key(Kind::Anthropic, json!({"metadata": {"user_id": "someone"}, "messages": []})).contains("someone"));
    }

    #[test]
    fn history_reuse_is_limited_to_the_upstream_that_received_it() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        vault.spread = crate::vault::Spread::All;
        let value = "cobalt";
        let text = "Notes for the cobalt release";
        let first = json!({"role":"user","content":text});
        let body = |messages: Value| json!({
            "messages": messages, "system":text,
            "tools":[{"name":"inventory","description":text}]
        });
        let before = body(json!([first]));
        let after = body(json!([first, {"role":"user","content":format!("API_SECRET={value}")}]));
        let (original, _) = redact_request("one", Kind::Anthropic, before, &mut vault).unwrap();
        let (resent, _) = redact_request("one", Kind::Anthropic, after.clone(), &mut vault).unwrap();
        let (fresh, _) = redact_request("two", Kind::Anthropic, after.clone(), &mut vault).unwrap();
        for path in ["/messages/0/content", "/system", "/tools/0/description"] {
            let raw = original.pointer(path).unwrap();
            assert!(raw.as_str().unwrap().contains(value), "{path}: {raw}");
            assert_eq!(resent.pointer(path), Some(raw), "{path}: {raw}");
            assert!(!fresh.pointer(path).unwrap().as_str().unwrap().contains(value), "{path}: {raw}");
        }
        assert_eq!(redact_request("one", Kind::Anthropic, after, &mut vault).unwrap().0, resent);
    }

    /// Inside a tool call's input the keys are the tool's own, so a non-streamed reply restores the placeholders
    /// under keys that protocol objects also use, as plain text even under `arguments`. The block's own `id`, a
    /// protocol field, stays as it is.
    #[test]
    fn restores_tool_input_under_protocol_key_names() {
        let dir = std::env::temp_dir().join(format!("hb-tool-input-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let quoted = r#"Orchid "North" Ledger"#; // its JSON-escaped form differs from the plain one
        std::fs::write(dir.join("lists.json"), json!({"replace": [quoted]}).to_string()).unwrap();
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), dir.join("lists.json"), &dir.join("values.json")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let said = format!("Ask {PERSON} at {EMAIL} about {quoted}.");
        let (body, scope) = redact_request("test", Kind::Anthropic, json!({"model": "m", "messages": [{"role": "user", "content": said}]}), &mut vault).unwrap();
        let sent = body["messages"][0]["content"].as_str().unwrap().to_string();
        assert!(!sent.contains(PERSON) && !sent.contains(EMAIL) && !sent.contains(quoted), "{sent}");

        let keys = ["id", "call_id", "tool_use_id", "signature", "encrypted_content", "arguments"];
        let input: Map<String, Value> = keys.iter().map(|k| (k.to_string(), json!(sent))).collect();
        let reply = json!({"type": "message", "content": [{"type": "tool_use", "id": sent, "name": "update_contact", "input": input}]});
        let mut kept = 0;
        let out = restore_obj(reply, &vault, &Scope::Request(&scope), &mut kept).unwrap();
        let call = &out["content"][0];
        assert_eq!(call["id"], json!(sent));
        for k in keys {
            assert_eq!(call["input"][k], json!(said), "{k}");
        }
        assert_eq!(kept, 0);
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
        let out = redact_request("test", Kind::Anthropic, req, &mut vault).unwrap().0;
        let serialized = out.to_string();
        assert!(!serialized.contains("Maria Gonzalez"), "name leaked: {serialized}");
        assert!(!serialized.contains("maria.gonzalez@gmail.com"), "email leaked: {serialized}");
        assert!(!serialized.contains("S3cr3t-Pa55w0rd!"), "password leaked: {serialized}");
        assert!(serialized.contains("db.internal:5432/app"), "host/port/path must be kept");
        assert_eq!(out["messages"][0]["content"][1]["source"]["data"].as_str(), Some(img_b64));
    }

    /// A document's source says whether it holds text. A `text` source's `data` and a `content` source's blocks are
    /// redacted, also in a web fetch result that the provider returned, and `base64`, `url` and `file` sources go as
    /// they are.
    #[test]
    fn redacts_text_documents() {
        let said = format!("Escalation contact for the outage: {EMAIL}, desk 4.");
        let text = json!({"type": "document", "source": {"type": "text", "media_type": "text/plain", "data": said}, "title": "Outage"});
        let content = json!({"type": "document", "source": {"type": "content", "content": [{"type": "text", "text": said}]}});
        let binary = [
            json!({"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBERi0xLjQK"}}),
            json!({"type": "document", "source": {"type": "url", "url": "https://example.com/outage.pdf"}}),
            json!({"type": "document", "source": {"type": "file", "file_id": "file_011CNha8iCJcU1wXNR6q4V8w"}}),
        ];
        let fetched = json!({"type": "web_fetch_tool_result", "tool_use_id": "srvtoolu_01",
            "content": {"type": "web_fetch_result", "url": "https://example.com/outage", "content": text}});
        let out = redact(Kind::Anthropic, json!({"model": "m", "messages": [
            {"role": "user", "content": [text, content, binary[0], binary[1], binary[2], {"type": "text", "text": "Who handles the outage?"}]},
            {"role": "assistant", "content": [
                {"type": "server_tool_use", "id": "srvtoolu_01", "name": "web_fetch", "input": {"url": "https://example.com/outage"}}, fetched]},
            {"role": "user", "content": "Thanks."},
        ]}));
        assert_eq!(out["messages"].to_string().matches("[PRIVATE_EMAIL_").count(), 3, "{out}");
        assert_eq!(out["messages"][0]["content"].as_array().unwrap()[2..5], binary);
    }

    /// A tool's input schema with one parameter, whose description is `text`.
    fn tool_schema(text: &str) -> Value {
        json!({"type": "object", "properties": {"to": {"type": "string", "description": text, "enum": ["team", "board"]}}, "required": ["to"]})
    }

    /// `v` without the strings under its `description` keys.
    fn without_descriptions(v: &Value) -> Value {
        match v {
            Value::Object(m) => Value::Object(m.iter().filter(|(k, x)| !(*k == "description" && x.is_string())).map(|(k, x)| (k.clone(), without_descriptions(x))).collect()),
            Value::Array(a) => Value::Array(a.iter().map(without_descriptions).collect()),
            other => other.clone(),
        }
    }

    /// The descriptions in a tool list are redacted in all three protocols, those of parameters and of the tools in
    /// a namespace included. Names, schemas, enums and the settings of provider tools stay as they were.
    #[test]
    fn redacts_tool_descriptions() {
        let said = format!("Send the notes to {PERSON} at {EMAIL}.");
        let ask = json!({"role": "user", "content": "Send the weekly notes."});
        let cases = [
            (Kind::Anthropic, json!({"model": "m", "messages": [ask], "tools": [
                {"name": "send_note", "description": said, "input_schema": tool_schema(&said)},
                {"type": "web_search_20250305", "name": "web_search", "allowed_domains": ["example.org"]},
            ]})),
            (Kind::Chat, json!({"model": "m", "messages": [ask], "tools": [
                {"type": "function", "function": {"name": "send_note", "description": said, "parameters": tool_schema(&said)}},
            ]})),
            (Kind::Responses, json!({"model": "m", "input": [ask], "tools": [
                {"type": "function", "name": "send_note", "description": said, "parameters": tool_schema(&said)},
                {"type": "web_search", "filters": {"allowed_domains": ["example.org"]}},
                {"type": "namespace", "name": "crm", "description": "", "tools": [
                    {"type": "function", "name": "look_up", "description": said, "parameters": tool_schema(&said)}]},
            ]})),
        ];
        for (kind, body) in cases {
            let tools = body["tools"].clone();
            let out = redact(kind, body);
            assert_ne!(out["tools"], tools, "{kind:?}");
            assert_eq!(without_descriptions(&out["tools"]), without_descriptions(&tools), "{kind:?}");
        }
    }

    /// A resent tool list keeps the bytes it was first sent with, after a newer message of the conversation taught
    /// holdback a value that a description holds, so the prompt cache keeps its prefix. A tool new to the list gets
    /// the value replaced.
    #[test]
    fn resent_tool_descriptions_stay_byte_identical() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let token = "tidepool_9f3k2";
        let tool = |name: &str| json!({"name": name, "description": format!("Search the {token} board for open tickets."), "input_schema": {"type": "object"}});
        let m0 = json!({"role": "user", "content": "List the open tickets."});
        let m1 = json!({"role": "assistant", "content": "Listing them."});
        let m2 = json!({"role": "user", "content": format!("Found API_SECRET={token} in .env.")});

        let (r1, _) = redact_request("test", Kind::Anthropic, json!({"model": "m", "messages": [m0.clone()], "tools": [tool("search")]}), &mut vault).unwrap();
        assert!(r1["tools"][0]["description"].as_str().unwrap().contains(token), "the detector alone found the value in the description");
        let (r2, _) = redact_request("test", Kind::Anthropic, json!({"model": "m", "messages": [m0.clone(), m1.clone(), m2.clone()], "tools": [tool("search")]}), &mut vault).unwrap();
        assert!(!r2["messages"][2]["content"].as_str().unwrap().contains(token));
        assert_eq!(r1["tools"].to_string(), r2["tools"].to_string());

        let (r3, _) = redact_request("test", Kind::Anthropic, json!({"model": "m", "messages": [m0, m1, m2], "tools": [tool("search"), tool("search_archive")]}), &mut vault).unwrap();
        assert_eq!(r3["tools"][0].to_string(), r1["tools"][0].to_string());
        assert!(!r3["tools"][1]["description"].as_str().unwrap().contains(token), "a new tool kept the value");
    }

    /// `user`, `stop` and `stop_sequences` are redacted like any other field.
    #[test]
    fn redacts_user_and_stop_sequences() {
        let ask = json!({"role": "user", "content": "Write the reply."});
        let stop = format!("Regards, {PERSON}");
        redact(Kind::Anthropic, json!({"model": "m", "messages": [ask], "stop_sequences": [stop]}));
        redact(Kind::Chat, json!({"model": "m", "messages": [ask], "user": EMAIL, "stop": [stop]}));
        redact(Kind::Chat, json!({"model": "m", "messages": [ask], "stop": stop}));
        redact(Kind::Responses, json!({"model": "m", "input": [ask], "user": EMAIL}));
    }

    /// Responses `instructions` given as a list of items keep their redacted items and get the note as one more item.
    /// The reply's scope holds only placeholders that the sent body holds.
    #[test]
    fn keeps_instructions_that_are_not_a_string() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let said = format!("Escalate to {EMAIL} first.");
        let body = json!({"model": "m", "instructions": [{"type": "message", "role": "developer", "content": said}], "input": "List the open tickets."});
        let (out, scope) = redact_request("test", Kind::Responses, body, &mut vault).unwrap();
        let sent = out.to_string();
        let items = out["instructions"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{out}");
        assert!(items[0]["content"].as_str().unwrap().starts_with("Escalate to [PRIVATE_EMAIL_") && !sent.contains(EMAIL), "{out}");
        assert_eq!(items[1], json!({"type": "message", "role": "developer", "content": NOTE}));
        assert_eq!(scope.len(), 1);
        assert_eq!(scope.iter().filter(|ph| !sent.contains(ph.as_str())).count(), 0, "a placeholder in scope that the body lacks");
    }
}
