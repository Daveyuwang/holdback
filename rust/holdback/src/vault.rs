//! Detection plus a process-wide placeholder map.
//!
//! A value maps to the same placeholder for the life of the process, so an agent that resends its whole
//! history every turn sends byte-identical redacted history (prompt caching keeps working), and a value the
//! detector missed in one context is still replaced once it has been seen elsewhere.
use crate::detect::{Detector, Span};
use crate::precision::{detect_prose, high_confidence_secrets, refine};
use anyhow::{Context, Result};
use fancy_regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// A placeholder, also as some models write it without its brackets: `PRIVATE_PERSON_1`.
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[A-Z][A-Z_]*_\d+\]|(?<![\w\[])[A-Z][A-Z_]*_\d+(?![\w\]])").unwrap());
static WHOLE_PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[[A-Z][A-Z_]*_\d+\]$").unwrap());
static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[A-Z0-9_]{0,48}$|(?<![\w\[])[A-Z][A-Z0-9_]{0,47}$").unwrap());
const CACHE_LIMIT: usize = 4096;

/// What `holdback review` shows for one replaced value.
#[derive(Default)]
struct Seen {
    detected: usize, // times the detector or a rule found it
    total: usize,    // all replacements, including list and known-value matches
    texts: usize,    // distinct texts in which the detector or a rule found it
    context: String, // the text around its first sighting
}

/// The user's corrections, read from the file that `holdback keep` and `holdback replace` write.
#[derive(Default)]
struct Lists {
    path: PathBuf,
    read_at: Option<SystemTime>, // the file's modification time when it was last read
    keep: HashSet<String>,       // never replaced
    replace: HashSet<String>,    // always replaced, whatever the detector says
}

/// Metadata stored alongside each saved placeholder so hook mode can scope known-value spreading to a session
/// and prune old or retired entries without breaking restoration for active sessions.
#[derive(Clone, Default)]
struct EntryMeta {
    session: Option<String>,
    created: u64,
    used: u64,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Where a known value is replaced when the detector misses it.
#[derive(Clone, Copy, PartialEq)]
pub enum Spread {
    /// Everywhere in the active session, from the first time it is found.
    All,
    /// High-confidence classes (emails, multi-word names, long secrets/accounts, phone numbers) spread at once
    /// in their session; ambiguous values (one-word names, short secrets, URLs, addresses) wait for a second text.
    Twice,
}

pub struct Vault {
    detector: Detector,
    to_ph: HashMap<String, String>,
    to_val: HashMap<String, String>,
    meta: HashMap<String, EntryMeta>, // placeholder -> session and timestamps
    /// Known values eligible to spread in each session (keyed by session id, "" for proxy/default), longest first.
    /// Legacy v1 entries loaded from disk without a session stay in `to_val`/`to_ph` for restoration only.
    active: HashMap<String, Vec<String>>,
    counter: usize,
    cache: HashMap<String, Vec<Span>>,
    /// Redacted strings previously sent in proxy history, keyed by `(session, slot, raw)`.
    /// Reusing the exact string previously sent for an earlier turn keeps resent prefixes byte-identical
    /// for provider prompt caching even when a later turn learns a new value. Cleared when keep/replace lists change.
    history_cache: HashMap<(String, String, String), String>,
    seen: HashMap<String, Seen>,
    store: Option<PathBuf>, // where the map is saved, once hook mode has been used
    dirty: bool,            // whether the saved map needs writing
    lists: Lists,
    /// Saved values that today's rules would not replace. Their placeholders still restore; they no longer spread.
    retired: HashSet<String>,
    pub spread: Spread,
    pub stats: HashMap<String, usize>,
}

impl Vault {
    pub fn detector_name(&self) -> &'static str {
        self.detector.name()
    }

    pub fn new(detector: Detector) -> Self {
        // Numbers start above 100, so a placeholder written as an example in a document, such as
        // [PRIVATE_EMAIL_2], is not taken for a real one and replaced with a value.
        let micros = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_micros()).unwrap_or(0);
        let counter = 100 + micros as usize % 800;
        Vault {
            detector,
            to_ph: HashMap::new(),
            to_val: HashMap::new(),
            meta: HashMap::new(),
            active: HashMap::new(),
            counter,
            cache: HashMap::new(),
            history_cache: HashMap::new(),
            seen: HashMap::new(),
            store: None,
            dirty: false,
            lists: Lists::default(),
            retired: HashSet::new(),
            spread: Spread::Twice,
            stats: HashMap::new(),
        }
    }

    pub fn distinct_values(&self) -> usize {
        self.to_ph.len()
    }

    /// Distinct non-retired, non-kept values currently eligible to spread in active sessions.
    pub fn active_values(&self) -> usize {
        self.active
            .values()
            .flatten()
            .filter(|v| !self.retired.contains(*v) && !self.lists.keep.contains(*v))
            .collect::<HashSet<_>>()
            .len()
    }

    /// Saved values that are no longer replaced because today's rules would not replace them.
    pub fn retired(&self) -> usize {
        self.retired.len()
    }

    /// Every replaced value with its placeholder, counts and first context, most replaced first.
    /// These are the real values: only `holdback review` may show them.
    pub fn review(&self) -> Vec<Value> {
        let mut rows: Vec<_> = self.seen.iter().filter(|(v, _)| self.to_ph.contains_key(*v)).collect();
        rows.sort_by_key(|(v, s)| (std::cmp::Reverse(s.total), *v));
        rows.iter().map(|(v, s)| json!({"value": v, "placeholder": self.to_ph[*v], "detected": s.detected, "matched": s.total - s.detected, "context": s.context})).collect()
    }

    /// The refined spans of `text`, and whether this text is new to the cache.
    fn spans(&mut self, text: &str) -> Result<(Vec<Span>, bool)> {
        if let Some(hit) = self.cache.get(text) {
            return Ok((hit.clone(), false));
        }
        let spans = refine(text, &detect_prose(&mut self.detector, text)?);
        if self.cache.len() >= CACHE_LIMIT {
            self.cache.clear();
        }
        self.cache.insert(text.to_string(), spans.clone());
        Ok((spans, true))
    }

    fn activate(&mut self, session: &str, value: &str) {
        let list = self.active.entry(session.to_string()).or_default();
        if list.iter().any(|v| v == value) {
            return;
        }
        let pos = list.partition_point(|v| v.chars().count() >= value.chars().count());
        list.insert(pos, value.to_string());
    }

    fn placeholder_in(&mut self, value: &str, label: &str, session: Option<&str>) -> String {
        let now = now_secs();
        if let Some(ph) = self.to_ph.get(value).cloned() {
            if let Some(m) = self.meta.get_mut(&ph) {
                if now.saturating_sub(m.used) >= 3600 {
                    m.used = now;
                    self.dirty = true;
                }
                if m.session.is_none() && let Some(sid) = session {
                    m.session = Some(sid.to_string());
                    self.dirty = true;
                }
            } else {
                self.meta.insert(ph.clone(), EntryMeta { session: session.map(str::to_string), created: now, used: now });
                self.dirty = true;
            }
            self.activate(session.unwrap_or(""), value);
            return ph;
        }
        self.counter += 1;
        let ph = format!("[{}_{}]", label.to_uppercase(), self.counter);
        self.learn(value, &ph, Some(EntryMeta { session: session.map(str::to_string), created: now, used: now }), true, session.unwrap_or(""));
        self.dirty = true;
        ph
    }

    fn learn(&mut self, value: &str, ph: &str, meta: Option<EntryMeta>, add_active: bool, session_key: &str) {
        self.to_ph.insert(value.to_string(), ph.to_string());
        self.to_val.insert(ph.to_string(), value.to_string());
        if let Some(m) = meta {
            self.meta.insert(ph.to_string(), m);
        }
        if add_active {
            self.activate(session_key, value);
        }
    }

    /// Keep the placeholder map in `path` from now on, loading what an earlier process saved there. Hook mode
    /// needs this: its placeholders stay in the conversation after this process ends. Without hook mode nothing
    /// is saved and the values stay in memory.
    pub fn keep_in(&mut self, path: PathBuf) -> Result<()> {
        if self.store.is_some() {
            return Ok(());
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            let saved: Value = serde_json::from_str(&text)?;
            let meta_map = saved["meta"].as_object();
            for (ph, value) in saved["values"].as_object().into_iter().flatten() {
                if let Some(value) = value.as_str().filter(|v| !self.to_ph.contains_key(*v)) {
                    let meta = meta_map.and_then(|m| m.get(ph)).map(|e| EntryMeta {
                        session: e["session"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
                        created: e["created"].as_u64().unwrap_or(0),
                        used: e["used"].as_u64().unwrap_or(0),
                    });
                    // a rule added since the value was saved may say it was never private
                    let label = placeholder_label(ph);
                    let retired = refine(value, &[Span { start: 0, end: value.len(), label }]).is_empty();
                    if retired {
                        self.retired.insert(value.to_string());
                    }
                    // only v2 entries tagged with a session spread again (when that same session resumes);
                    // legacy v1 entries remain in `to_val`/`to_ph` for restoration only.
                    let sid = meta.as_ref().and_then(|m| m.session.clone());
                    let add_active = !retired && sid.is_some();
                    self.learn(value, ph, meta, add_active, sid.as_deref().unwrap_or(""));
                }
            }
            self.counter = self.counter.max(saved["counter"].as_u64().unwrap_or(0) as usize);
        }
        self.dirty = false;
        self.store = Some(path);
        Ok(())
    }

    /// In hook mode, append the shape of a new value and of the text around it to `sightings.log` beside the
    /// saved map. The contexts in memory are gone after a restart; this file is what remains for finding out
    /// why a value was replaced. It holds shapes, not values.
    fn log_sighting(&self, label: &str, value: &str, context: &str) {
        let Some(path) = self.store.as_ref().map(|p| p.with_file_name("sightings.log")) else { return };
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let mut options = std::fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        if let Ok(mut file) = options.open(path) {
            let _ = std::io::Write::write_all(&mut file, format!("{}\n", json!({"label": label, "value": shape(value), "context": shape(context)})).as_bytes());
        }
    }

    /// Write the map to its file if it has changed. The file holds real values and only the user can read it.
    pub fn save(&mut self) -> Result<()> {
        let Some(path) = self.store.as_ref().filter(|_| self.dirty) else { return Ok(()) };
        let meta: serde_json::Map<String, Value> = self
            .meta
            .iter()
            .filter(|(ph, _)| self.to_val.contains_key(*ph))
            .map(|(ph, m)| {
                let mut obj = serde_json::Map::new();
                if let Some(s) = &m.session {
                    obj.insert("session".into(), json!(s));
                }
                if m.created > 0 {
                    obj.insert("created".into(), json!(m.created));
                }
                if m.used > 0 {
                    obj.insert("used".into(), json!(m.used));
                }
                (ph.clone(), Value::Object(obj))
            })
            .collect();
        write_store(path, self.counter, &self.to_val, &meta)?;
        self.dirty = false;
        Ok(())
    }

    /// Remove retired, kept, or aged entries from the placeholder map. Never returns original values.
    pub fn prune(&mut self, older_than_days: Option<u64>, include_retired: bool, dry_run: bool) -> Result<(usize, usize)> {
        let cutoff = older_than_days.map(|days| now_secs().saturating_sub(days.saturating_mul(86_400)));
        let fallback_age = self.store.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())).unwrap_or(0);
        let drop_phs: Vec<String> = self
            .to_val
            .iter()
            .filter(|(ph, val)| {
                if self.lists.replace.contains(*val) {
                    return false;
                }
                let by_retired = include_retired && (self.retired.contains(*val) || self.lists.keep.contains(*val));
                let by_age = cutoff.is_some_and(|cut| {
                    let ts = self.meta.get(*ph).map(|m| m.used.max(m.created)).filter(|&t| t > 0).unwrap_or(fallback_age);
                    ts <= cut
                });
                by_retired || by_age
            })
            .map(|(ph, _)| ph.clone())
            .collect();
        let removed = drop_phs.len();
        if !dry_run && removed > 0 {
            let mut drop_vals = HashSet::new();
            for ph in &drop_phs {
                self.meta.remove(ph);
                if let Some(v) = self.to_val.remove(ph) {
                    self.to_ph.remove(&v);
                    self.retired.remove(&v);
                    self.seen.remove(&v);
                    drop_vals.insert(v);
                }
            }
            for list in self.active.values_mut() {
                list.retain(|v| !drop_vals.contains(v));
            }
            self.active.retain(|_, list| !list.is_empty());
            self.dirty = true;
            self.save()?;
        }
        let remaining = if dry_run { self.to_val.len() - removed } else { self.to_val.len() };
        Ok((removed, remaining))
    }

    /// Clear every saved placeholder from memory and disk, keeping the counter monotonic so future placeholders
    /// do not collide with older turns.
    pub fn reset(&mut self) -> Result<usize> {
        let removed = self.to_val.len();
        self.to_val.clear();
        self.to_ph.clear();
        self.meta.clear();
        self.active.clear();
        self.retired.clear();
        self.seen.clear();
        self.dirty = true;
        self.save()?;
        Ok(removed)
    }

    /// Restore hook placeholders before assigning numbers to values on the replace list.
    pub fn open(detector: Detector, lists: PathBuf, store: &Path) -> Result<Self> {
        let mut vault = Self::new(detector);
        if store.try_exists()? {
            vault.keep_in(store.to_owned()).with_context(|| format!("could not read {}", store.display()))?;
        }
        vault.lists.path = lists;
        vault.refresh();
        Ok(vault)
    }

    /// Reread the corrections if their file changed. Called once per request, so a correction made while the
    /// process runs applies to the next request.
    pub fn refresh(&mut self) {
        let modified = std::fs::metadata(&self.lists.path).and_then(|m| m.modified()).ok();
        if modified == self.lists.read_at {
            return;
        }
        self.lists.read_at = modified;
        self.history_cache.clear();
        let file: Value = std::fs::read_to_string(&self.lists.path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let list = |key: &str| -> HashSet<String> { file[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect() };
        (self.lists.keep, self.lists.replace) = (list("keep"), list("replace"));
        for value in self.lists.replace.clone() {
            if !self.to_ph.contains_key(&value) {
                self.counter += 1;
                let ph = format!("[PRIVATE_VALUE_{}]", self.counter);
                let now = now_secs();
                self.learn(&value, &ph, Some(EntryMeta { session: None, created: now, used: now }), false, "");
                self.dirty = true;
            }
        }
    }

    /// How many private values `text` holds, without learning them. For text that cannot be redacted.
    pub fn count(&mut self, text: &str) -> Result<usize> {
        Ok(self.spans(text)?.0.iter().filter(|sp| !self.lists.keep.contains(&text[sp.start..sp.end])).count())
    }

    /// How many high-confidence structural secrets `text` holds (not kept by the user), without learning them.
    pub fn count_high_confidence_secrets(&self, text: &str) -> usize {
        high_confidence_secrets(text).iter().filter(|sp| !self.lists.keep.contains(&text[sp.start..sp.end])).count()
    }

    /// Whether a known value is replaced where the detector did not find it.
    fn spreads(&self, value: &str) -> bool {
        if self.lists.replace.contains(value) {
            return true;
        }
        if self.lists.keep.contains(value) || self.retired.contains(value) {
            return false;
        }
        let chars = value.chars().count();
        if chars < 4 {
            return false;
        }
        if self.spread == Spread::All {
            return true;
        }
        let ph = self.to_ph[value].as_str();
        let high_precision = ph.starts_with("[PRIVATE_EMAIL_")
            || (ph.starts_with("[PRIVATE_PERSON_") && value.contains(char::is_whitespace))
            || (ph.starts_with("[SECRET_") && chars >= 8 && !value.chars().all(|c| c.is_ascii_digit() || c == '.'))
            || (ph.starts_with("[ACCOUNT_NUMBER_") && chars >= 8)
            || (ph.starts_with("[PRIVATE_PHONE_") && value.chars().filter(|c| c.is_ascii_digit()).count() >= 7);
        high_precision || self.seen.get(value).is_some_and(|s| s.texts >= 2)
    }

    /// Where the values the user always replaces occur in `text`, each widened over the detector's spans it
    /// touches: the detector may find only a piece of such a value, and no part of it may stay. An occurrence
    /// inside one span is left to the detector, which replaces all of it.
    fn listed(&self, text: &str, spans: &[Span]) -> Vec<(usize, usize)> {
        let mut ranges: Vec<(usize, usize)> = vec![];
        for value in &self.lists.replace {
            for at in whole_matches(text, value) {
                let end = at + value.len();
                let touching = || spans.iter().filter(|sp| sp.start < end && at < sp.end);
                if !touching().any(|sp| sp.start <= at && end <= sp.end) {
                    ranges.push((touching().map(|sp| sp.start).fold(at, usize::min), touching().map(|sp| sp.end).fold(end, usize::max)));
                }
            }
        }
        ranges.sort();
        let mut out: Vec<(usize, usize)> = vec![];
        for (start, end) in ranges {
            match out.last_mut() {
                Some(last) if start < last.1 => last.1 = last.1.max(end),
                _ => out.push((start, end)),
            }
        }
        out
    }

    /// The parts of `text` to replace, in order, each with its placeholder: the values the user always replaces,
    /// what the detector and the rules found, then values known from the same session that the detector missed here.
    /// Placeholders already in the text are left alone.
    pub fn replacements_in(&mut self, text: &str, session: Option<&str>) -> Result<Vec<(usize, usize, String)>> {
        let (spans, new_text) = self.spans(text)?;
        let listed = self.listed(text, &spans);
        let mut out: Vec<(usize, usize, String)> = vec![];
        for &(start, end) in &listed {
            let value = &text[start..end];
            out.push((start, end, self.placeholder_in(value, "private_value", session)));
        }
        for sp in spans {
            let value = &text[sp.start..sp.end];
            if WHOLE_PLACEHOLDER.is_match(value.trim()).unwrap_or(false)
                || self.lists.keep.contains(value)
                || listed.iter().any(|&(s, e)| s <= sp.start && sp.end <= e)
            {
                continue;
            }
            if !self.to_ph.contains_key(value) {
                self.log_sighting(&sp.label, value, &context(text, sp.start, sp.end));
            }
            let ph = self.placeholder_in(value, &sp.label, session);
            let seen = self.seen.entry(value.to_string()).or_default();
            seen.detected += 1;
            seen.texts += new_text as usize;
            out.push((sp.start, sp.end, ph));
        }
        let session_key = session.unwrap_or("");
        if let Some(known) = self.active.get(session_key) {
            for value in known {
                if !text.contains(value.as_str()) || !self.spreads(value) {
                    continue;
                }
                for at in whole_matches(text, value) {
                    let end = at + value.len();
                    if out.iter().all(|&(s, e, _)| e <= at || end <= s) {
                        out.push((at, end, self.to_ph[value].clone()));
                    }
                }
            }
        }
        out.sort();
        for (start, end, ph) in &out {
            let seen = self.seen.entry(text[*start..*end].to_owned()).or_default();
            if seen.total == 0 {
                seen.context = context(text, *start, *end);
            }
            seen.total += 1;
            *self.stats.entry(placeholder_label(ph)).or_default() += 1;
        }
        Ok(out)
    }

    pub fn replacements(&mut self, text: &str) -> Result<Vec<(usize, usize, String)>> {
        self.replacements_in(text, None)
    }

    /// Replace private values with placeholders, scoping known-value spread to `session`.
    /// When `history_slot` is given for a resent proxy message (or system prompt), returns the exact redacted text
    /// previously sent for `(session, history_slot, text)` when available, preserving byte-identical prompt-cache prefixes.
    pub fn redact_proxy(&mut self, text: &str, session: &str, history_slot: Option<&str>, allow_cached: bool) -> Result<String> {
        if text.trim().is_empty() {
            return Ok(text.to_string());
        }
        if let Some(slot) = history_slot {
            let key = (session.to_string(), slot.to_string(), text.to_string());
            if allow_cached && let Some(prev) = self.history_cache.get(&key) {
                return Ok(prev.clone());
            }
            let out = self.redact_in(text, Some(session))?;
            if self.history_cache.len() >= CACHE_LIMIT {
                self.history_cache.clear();
            }
            self.history_cache.entry(key).or_insert_with(|| out.clone());
            return Ok(out);
        }
        self.redact_in(text, Some(session))
    }

    /// Replace private values with placeholders, scoping known-value spread to `session`.
    pub fn redact_in(&mut self, text: &str, session: Option<&str>) -> Result<String> {
        if text.trim().is_empty() {
            return Ok(text.to_string());
        }
        let (mut out, mut last) = (String::with_capacity(text.len()), 0);
        for (start, end, ph) in self.replacements_in(text, session)? {
            out.push_str(&text[last..start]);
            out.push_str(&ph);
            last = end;
        }
        out.push_str(&text[last..]);
        Ok(out)
    }

    /// Put original values back. `json_escaped` when the text sits inside a JSON string literal.
    pub fn restore(&self, text: &str, json_escaped: bool) -> String {
        if !text.contains('_') {
            return text.to_string();
        }
        let (mut out, mut last) = (String::with_capacity(text.len()), 0);
        for m in PLACEHOLDER.find_iter(text).flatten() {
            out.push_str(&text[last..m.start()]);
            let found = m.as_str();
            let key = if found.starts_with('[') { found.to_string() } else { format!("[{found}]") };
            match self.to_val.get(&key) {
                Some(v) if json_escaped => {
                    let quoted = serde_json::to_string(v).unwrap();
                    out.push_str(&quoted[1..quoted.len() - 1]);
                }
                Some(v) => out.push_str(v),
                None => out.push_str(found),
            }
            last = m.end();
        }
        out.push_str(&text[last..]);
        out
    }
}

/// The shape of a text: a for a lowercase letter, A for an uppercase one, 9 for a digit, 文 for any other
/// letter, everything else as it is. Safe to show and to save.
pub fn shape(text: &str) -> String {
    let one = |c: char| match c {
        'a'..='z' => 'a',
        'A'..='Z' => 'A',
        '0'..='9' => '9',
        _ if c.is_alphabetic() => '文',
        _ => c,
    };
    text.chars().map(one).collect()
}

/// The type on the placeholder used for a replacement.
pub fn placeholder_label(ph: &str) -> String {
    ph.strip_prefix('[').and_then(|p| p.rsplit_once('_')).map_or("private_value", |(label, _)| label).to_lowercase()
}

/// The text around a span, on one line, with the value between « and ».
fn context(text: &str, start: usize, end: usize) -> String {
    const AROUND: usize = 40;
    let from = (start.saturating_sub(AROUND)..=start).find(|&i| text.is_char_boundary(i)).unwrap();
    let to = (end..=(end + AROUND).min(text.len())).rev().find(|&i| text.is_char_boundary(i)).unwrap();
    format!("{}«{}»{}", &text[from..start], &text[start..end], &text[end..to]).replace(char::is_control, " ")
}

/// Where `value` occurs in `text` without being part of a longer ASCII word, so "Khan" leaves "Khanate" alone.
fn whole_matches(text: &str, value: &str) -> Vec<usize> {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let inside_word = |i: usize| {
        word(value.chars().next()) && word(text[..i].chars().next_back()) || word(value.chars().next_back()) && word(text[i + value.len()..].chars().next())
    };
    text.match_indices(value).map(|(i, _)| i).filter(|&i| !inside_word(i)).collect()
}

/// Restores placeholders in text that arrives in pieces, holding back a tail that may be an unfinished placeholder.
#[derive(Default)]
pub struct StreamRestorer {
    buf: String,
    json_escaped: bool,
}

impl StreamRestorer {
    pub fn new(json_escaped: bool) -> Self {
        StreamRestorer { buf: String::new(), json_escaped }
    }

    pub fn feed(&mut self, piece: &str, vault: &Vault) -> String {
        self.buf.push_str(piece);
        let cut = TAIL.find(&self.buf).ok().flatten().map(|m| m.start()).unwrap_or(self.buf.len());
        let ready: String = self.buf.drain(..cut).collect();
        vault.restore(&ready, self.json_escaped)
    }

    pub fn flush(&mut self, vault: &Vault) -> String {
        let ready = std::mem::take(&mut self.buf);
        vault.restore(&ready, self.json_escaped)
    }
}

fn write_store(path: &Path, counter: usize, values: &HashMap<String, String>, meta: &serde_json::Map<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let part = path.with_extension("part");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let payload = if meta.is_empty() { json!({"counter": counter, "values": values}) } else { json!({"counter": counter, "values": values, "meta": meta}) };
    std::io::Write::write_all(&mut options.open(&part)?, payload.to_string().as_bytes())?;
    std::fs::rename(&part, path)?;
    Ok(())
}

/// Prune `store` offline (without loading the neural model) when no local proxy is running.
pub fn prune_file(store: &Path, lists: &Path, older_than_days: Option<u64>, include_retired: bool, dry_run: bool) -> Result<(usize, usize)> {
    if !store.exists() {
        return Ok((0, 0));
    }
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(store)?)?;
    let lists_val: Value = std::fs::read_to_string(lists).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let list_set = |k: &str| -> HashSet<String> { lists_val[k].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect() };
    let (keep, replace) = (list_set("keep"), list_set("replace"));
    let counter = saved["counter"].as_u64().unwrap_or(0) as usize;
    let cutoff = older_than_days.map(|days| now_secs().saturating_sub(days.saturating_mul(86_400)));
    let fallback_age = std::fs::metadata(store).ok().and_then(|m| m.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())).unwrap_or(0);
    let meta_in = saved["meta"].as_object();
    let mut kept_vals: HashMap<String, String> = HashMap::new();
    let mut kept_meta = serde_json::Map::new();
    let mut removed = 0usize;
    for (ph, val) in saved["values"].as_object().into_iter().flatten() {
        let Some(v) = val.as_str() else { continue };
        let label = placeholder_label(ph);
        let retired = refine(v, &[Span { start: 0, end: v.len(), label }]).is_empty();
        let entry_meta = meta_in.and_then(|m| m.get(ph));
        let ts = entry_meta
            .map(|e| e["used"].as_u64().unwrap_or(0).max(e["created"].as_u64().unwrap_or(0)))
            .filter(|&t| t > 0)
            .unwrap_or(fallback_age);
        let drop_it = !replace.contains(v)
            && ((include_retired && (retired || keep.contains(v))) || cutoff.is_some_and(|cut| ts <= cut));
        if drop_it {
            removed += 1;
        } else {
            kept_vals.insert(ph.clone(), v.to_string());
            if let Some(m) = entry_meta {
                kept_meta.insert(ph.clone(), m.clone());
            }
        }
    }
    if !dry_run && removed > 0 {
        write_store(store, counter, &kept_vals, &kept_meta)?;
    }
    Ok((removed, kept_vals.len()))
}

/// Clear every saved placeholder from `store` offline while keeping `counter` monotonic.
pub fn reset_file(store: &Path) -> Result<usize> {
    if !store.exists() {
        return Ok(0);
    }
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(store)?)?;
    let counter = saved["counter"].as_u64().unwrap_or(0) as usize;
    let removed = saved["values"].as_object().map_or(0, |m| m.len());
    write_store(store, counter, &HashMap::new(), &serde_json::Map::new())?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::{PLACEHOLDER, StreamRestorer, Vault};
    use crate::models::DISTILLED;

    /// The detector finds a piece of a value on the replace list, or a span that reaches past it. Nothing of
    /// the listed value stays, and the text comes back whole.
    #[test]
    fn replaces_a_listed_value_whole() {
        let lists = std::env::temp_dir().join(format!("holdback-lists-{}.json", std::process::id()));
        let store = lists.with_extension("values.json");
        std::fs::write(&lists, r#"{"replace": ["Project Nightjar", "Whitfield from accounting", "Whitfield"]}"#).unwrap();
        let old = format!("[PRIVATE_VALUE_{}]", 1200);
        let saved = serde_json::json!({"counter": 1200, "values": { (old.clone()): "Project Nightjar" }});
        std::fs::write(&store, saved.to_string()).unwrap();
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &store).unwrap();
        std::fs::remove_file(store).unwrap();
        std::fs::remove_file(lists).unwrap();
        assert_eq!(vault.restore(&old, false), "Project Nightjar");
        assert_eq!(vault.redact_in("Deploy Project Nightjar tonight.", None).unwrap(), format!("Deploy {old} tonight."));
        let cases = [
            ("Deploy Project Nightjar tonight.", "Deploy  tonight."), // the detector finds "Nightjar"
            ("Ask Dana Whitfield from accounting.", "Ask ."),         // and here "Dana Whitfield"
            ("Reviewed by Dana Whitfield.", "Reviewed by ."),
        ];
        for (text, rest) in cases {
            let redacted = vault.redact_in(text, None).unwrap();
            assert_eq!(PLACEHOLDER.replace_all(&redacted, ""), rest, "{redacted}");
            assert_eq!(vault.restore(&redacted, false), text);
        }
        // a listed value inside what the detector found keeps the detector's placeholder
        assert!(vault.redact_in("Reviewed by Dana Whitfield.", None).unwrap().starts_with("Reviewed by [PRIVATE_PERSON_"));
    }

    #[test]
    fn counts_each_applied_replacement_in_status_and_review() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        vault.spread = super::Spread::All;
        vault.lists.replace.insert("Project Nightjar".into());
        vault.placeholder_in("cargo", "private_value", None); // already in the map when this session starts
        vault.placeholder_in("unused-canary-item", "private_value", None);
        assert!(vault.review().is_empty());

        let text = "Deploy Project Nightjar with cargo. Email dev@example.com.";
        for _ in 0..2 {
            let redacted = vault.redact_in(text, None).unwrap();
            assert_eq!(vault.restore(&redacted, false), text);
        }
        assert_eq!(vault.stats["private_value"], 4);
        assert_eq!(vault.stats["private_email"], 2);
        let rows = vault.review();
        assert_eq!(rows.len(), 3);
        for (value, detected, matched) in [("Project Nightjar", 0, 2), ("cargo", 0, 2), ("dev@example.com", 2, 0)] {
            let row = rows.iter().find(|r| r["value"] == value).unwrap();
            assert_eq!(row["detected"], detected);
            assert_eq!(row["matched"], matched);
            assert!(row["context"].as_str().unwrap().contains(&format!("«{value}»")));
        }
    }

    /// Values learned in one hook session spread only inside that session (and survive a restart for it), while
    /// legacy v1 entries and other sessions' entries restore without spreading across unrelated sessions.
    #[test]
    fn scopes_spread_by_session_and_prunes_safely() {
        let dir = std::env::temp_dir().join(format!("holdback-v03-vault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("values.json");
        let lists = dir.join("lists.json");
        // legacy v1 file: one value that should stay restore-only ("LegacyOrchidMarker") and one retired ("151")
        let v1 = serde_json::json!({"counter": 500, "values": {
            "[SECRET_499]": "LegacyOrchidMarker",
            "[ACCOUNT_NUMBER_500]": "151"
        }});
        std::fs::write(&store, v1.to_string()).unwrap();

        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &store).unwrap();
        // legacy v1 entry restores, does not spread into session A
        assert_eq!(vault.restore("[SECRET_499]", false), "LegacyOrchidMarker");
        assert_eq!(vault.active_values(), 0);
        assert_eq!(vault.retired(), 1);
        assert_eq!(vault.redact_in("using LegacyOrchidMarker here", Some("sess-a")).unwrap(), "using LegacyOrchidMarker here");

        // learn a secret in sess-a via a secret-named assignment, then see it bare in sess-a vs sess-b
        let learned = vault.redact_in("API_SECRET=QuietLanternSignal", Some("sess-a")).unwrap();
        assert!(learned.contains("[SECRET_"));
        vault.save().unwrap();
        let in_a = vault.redact_in("reusing QuietLanternSignal later", Some("sess-a")).unwrap();
        assert!(!in_a.contains("QuietLanternSignal"), "same session should spread: {in_a}");
        let in_b = vault.redact_in("reusing QuietLanternSignal later", Some("sess-b")).unwrap();
        assert!(in_b.contains("QuietLanternSignal"), "other session must not inherit spread: {in_b}");

        // reload after restart: sess-a still spreads and restores, sess-b still does not spread
        let mut reloaded = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &store).unwrap();
        assert_eq!(reloaded.restore(&in_a, false), "reusing QuietLanternSignal later");
        assert!(!reloaded.redact_in("reusing QuietLanternSignal later", Some("sess-a")).unwrap().contains("QuietLanternSignal"));
        assert!(reloaded.redact_in("reusing QuietLanternSignal later", Some("sess-b")).unwrap().contains("QuietLanternSignal"));

        // prune retired (dry-run then apply) removes "151" and keeps live entries
        assert_eq!(reloaded.prune(None, true, true).unwrap(), (1, 2));
        assert_eq!(reloaded.prune(None, true, false).unwrap(), (1, 2));
        assert_eq!(reloaded.distinct_values(), 2);
        // offline prune/reset helpers match
        assert_eq!(super::prune_file(&store, &lists, None, true, true).unwrap(), (0, 2));
        let cleared = super::reset_file(&store).unwrap();
        assert_eq!(cleared, 2);
        let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&store).unwrap()).unwrap();
        assert!(after["values"].as_object().unwrap().is_empty());
        assert!(after["counter"].as_u64().unwrap() >= 501);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Some models write a placeholder without its brackets, and a stream may cut one anywhere.
    #[test]
    fn restores_placeholders_without_brackets() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let ph = vault.placeholder_in("the value", "private_person", None);
        let bare = ph.trim_matches(['[', ']']);
        let other = format!("not X{bare}, {bare}5 or {bare}_A");
        assert_eq!(vault.restore(&format!("{ph} and {bare}, {other}"), false), format!("the value and the value, {other}"));
        let text = format!("Ask {bare}. Then {ph}.");
        for cut in 0..=text.len() {
            let mut stream = StreamRestorer::new(false);
            let out = stream.feed(&text[..cut], &vault) + &stream.feed(&text[cut..], &vault) + &stream.flush(&vault);
            assert_eq!(out, "Ask the value. Then the value.", "cut at {cut}");
        }
    }
}
