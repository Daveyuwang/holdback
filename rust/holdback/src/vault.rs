//! Detection plus a process-wide placeholder map.
//!
//! A value maps to the same placeholder for the life of the process, so an agent that resends its whole
//! history every turn sends byte-identical redacted history (prompt caching keeps working), and a value the
//! detector missed in one context is still replaced once it has been seen elsewhere.
use crate::credentials::name_like;
use crate::detect::{Detector, Span};
use crate::precision::{Care, TextRules, care, detect_prose, enclosing_name, high_confidence_secrets, mixed, refine, refine_with, secret_near, whole_word};
use anyhow::{Context, Result, bail, ensure};
use fancy_regex::Regex;
use memchr::memmem;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hash, RandomState};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// A placeholder, also as some models write it without its brackets: `PRIVATE_PERSON_1`.
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[A-Z][A-Z_]*_\d+\]|(?<![\w\[])[A-Z][A-Z_]*_\d+(?![\w\]])").unwrap());
static WHOLE_PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[[A-Z][A-Z_]*_\d+\]$").unwrap());
static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[A-Z0-9_]{0,48}$|(?<![\w\[])[A-Z][A-Z0-9_]{0,47}$").unwrap());
/// Texts whose spans are remembered, and history strings whose replacements are. A long conversation has 7,000 strings, all
/// sent with each request, and several conversations may be open. An entry takes about 100 bytes, because the vault keeps
/// a `TextId` in place of the text.
const CACHE_LIMIT: usize = 65_536;

/// A text by two hashes, with keys that each process draws at random.
type TextId = [u64; 2];
/// The labels that `keep_kinds` in `lists.json` may name. Keys, passwords and account numbers are always replaced.
pub const KINDS: [&str; 6] = ["private_email", "private_phone", "private_person", "private_address", "private_url", "private_date"];

/// Test-only switches that remove one component, for `vault::contrib`. The shipped binary has no such state.
#[cfg(test)]
#[derive(Default, Clone, Copy)]
pub(crate) struct Ablate {
    pub no_spread: bool,
    pub no_history_reuse: bool,
}

#[cfg(test)]
mod contrib;

/// What `holdback review` shows for one replaced value.
#[derive(Default)]
struct Seen {
    detected: usize, // times the detector or a rule found it
    total: usize,    // all replacements, including list and known-value matches
    evidence: HashMap<String, TextEvidence>, // distinct detector inputs per session
    context: String, // the text around its first sighting
}

enum TextEvidence {
    First(u64),
    Repeated,
}

/// The user's corrections, read from the file that `holdback keep` and `holdback replace` write.
#[derive(Default)]
struct Lists {
    path: PathBuf,
    loaded: Option<String>, // last successfully parsed file, including same-timestamp edits
    failed: bool,
    keep: HashSet<String>,       // never replaced
    kinds: HashSet<String>,      // labels that are never replaced, except for values in `replace`
    replace: HashSet<String>,    // always replaced, whatever the detector says
}

/// What the saved map keeps beside each placeholder: the session that first met the value, where spreading looks
/// after a restart; the hook sessions that holdback handed the placeholder to, the only sessions where it
/// restores; and timestamps for pruning. `doubtful` marks a secret that reads as a name in the code, which the detector
/// alone found, in one text so far: it does not spread. `known_to` says who else has the value, in which hook session: `TYPED`,
/// `PASTED` or the server of a tool that returned it. `GUARDED` marks a value of the user that no tool elsewhere may get. `saved` marks an entry that belongs in `values.json`: one that a hook
/// answer handed out, or that was in the file already. Values that only proxy requests met stay in memory.
#[derive(Clone, Default)]
struct EntryMeta {
    session: Option<String>,
    sessions: Vec<String>,
    created: u64,
    used: u64,
    doubtful: bool,
    known_to: Vec<(String, String)>,
    saved: bool,
}

/// The user typed the value, or pasted it, in a hook session.
pub const TYPED: &str = "typed";
pub const PASTED: &str = "pasted";
const GUARDED: &str = "guarded";

impl EntryMeta {
    fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        if let Some(s) = &self.session {
            obj.insert("session".into(), json!(s));
        }
        obj.insert("sessions".into(), json!(self.sessions));
        if self.created > 0 {
            obj.insert("created".into(), json!(self.created));
        }
        if self.used > 0 {
            obj.insert("used".into(), json!(self.used));
        }
        if self.doubtful {
            obj.insert("doubtful".into(), json!(true));
        }
        if !self.known_to.is_empty() {
            obj.insert("known_to".into(), json!(self.known_to));
        }
        Value::Object(obj)
    }

    /// An entry as `values.json` holds it. One from holdback 0.6 or earlier has no `sessions` list. If 0.6 tagged
    /// it with a proxy request's session, it is left out, because proxy mode saves nothing; if with a hook
    /// session, it restores in that session; with no tag it restores in none until a hook answer hands it out.
    fn read(saved: Option<&Value>, upgrade: &mut Upgrade) -> Option<Self> {
        let time = |key: &str| saved.and_then(|e| e[key].as_u64()).unwrap_or(0);
        let session = saved.and_then(|e| e["session"].as_str()).filter(|s| !s.is_empty()).map(str::to_string);
        let sessions = match saved.and_then(|e| e["sessions"].as_array()) {
            Some(list) => list.iter().filter_map(|s| s.as_str().map(str::to_string)).collect(),
            None => match &session {
                Some(tag) if tag.starts_with("proxy:") => {
                    upgrade.removed += 1;
                    return None;
                }
                Some(tag) => {
                    upgrade.scoped += 1;
                    vec![tag.clone()]
                }
                None => {
                    upgrade.unscoped += 1;
                    vec![]
                }
            },
        };
        let doubtful = saved.is_some_and(|e| e["doubtful"] == true);
        let known_to = saved.and_then(|e| serde_json::from_value(e["known_to"].clone()).ok()).unwrap_or_default();
        Some(EntryMeta { session, sessions, created: time("created"), used: time("used"), doubtful, known_to, saved: true })
    }
}

/// How the entries of a saved map from holdback 0.6 or earlier read now. All zero for a current map.
#[derive(Default)]
pub struct Upgrade {
    /// restore in the hook session that first received them
    pub scoped: usize,
    /// came from proxy requests and are left out
    pub removed: usize,
    /// name no session and restore in none
    pub unscoped: usize,
}

impl Upgrade {
    pub fn any(&self) -> bool {
        self.scoped + self.removed + self.unscoped > 0
    }
}

/// Where a restore may put values back: for the placeholders that holdback wrote into one proxy request, or for
/// those it handed to one hook session. A hook event without a session id restores none.
pub enum Scope<'a> {
    Request(&'a HashSet<String>),
    Session(Option<&'a str>),
    /// Of what the hook session holds, the values that one of these has already, see `EntryMeta::known_to`.
    Known(&'a str, &'a [&'a str]),
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// What holdback replaced in a history string when it first sent it, and the `history_clock` of the last request that
/// sent it.
struct Sent {
    found: Vec<(usize, usize, String)>,
    used: u64,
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

/// The values that one hook session sends as they are, because the user typed them there, and when it was last given one.
#[derive(Default)]
struct Typed {
    values: HashSet<String>,
    used: u64,
}

impl Typed {
    /// Those of a saved map, by session.
    fn read(saved: &Value) -> HashMap<String, Typed> {
        let typed = saved["typed"].as_object().into_iter().flatten();
        typed.map(|(session, t)| (session.clone(), Typed { values: list_items(t, "values").map(str::to_owned).collect(), used: t["used"].as_u64().unwrap_or(0) })).collect()
    }

    /// How many values were typed up to `cutoff`, and how many later.
    fn count(typed: &HashMap<String, Typed>, cutoff: Option<u64>) -> (usize, usize) {
        typed.values().fold((0, 0), |(old, recent), t| if cutoff.is_some_and(|cut| t.used <= cut) { (old + t.values.len(), recent) } else { (old, recent + t.values.len()) })
    }
}

/// Some lines of a text, and what `Vault::by_user` found out about them.
#[derive(Default)]
struct LastLines {
    from: usize,
    to: usize,
    who: Option<&'static str>,
}

/// How many sessions the saved map remembers what the user typed.
const TYPED_SESSIONS: usize = 200;

#[derive(Default)]
pub struct HookDelivery {
    server: String,
    written: HashSet<String>,
    literal: HashSet<String>,
    lines: Vec<u64>,
}

impl HookDelivery {
    /// For a result that `server` returned, or a tool on this computer when that is empty.
    pub fn from(server: String) -> Self {
        Self { server, ..Default::default() }
    }
}

pub struct Vault {
    detector: Detector,
    /// The name of the user's home folder. Hook mode leaves it: Claude Code sends the path of the working directory in the
    /// system prompt, which no hook sees, and an edit of a file by a path with a placeholder fails.
    login: Option<String>,
    /// The names of the folders that each hook session works in, see `works_in`. In memory only.
    folders: HashMap<String, HashSet<String>>,
    to_ph: HashMap<String, String>,
    to_val: HashMap<String, String>,
    meta: HashMap<String, EntryMeta>, // placeholder -> session and timestamps
    /// Known values eligible to spread in each session (keyed by session id, "" for proxy/default), longest first.
    /// Legacy v1 entries loaded from disk without a session stay in `to_val`/`to_ph` for restoration only.
    active: HashMap<String, Vec<String>>,
    counter: usize,
    ids: [RandomState; 2],
    cache: HashMap<TextId, Vec<Span>>,
    /// The replacements in strings previously sent in proxy history, keyed by `(upstream, session, slot, raw)`. Making
    /// the same ones again for an earlier turn keeps resent prefixes byte-identical for provider prompt caching even
    /// when a later turn learns a new value. When it is full, the quarter that requests used longest ago goes: a
    /// conversation in progress resends its history with each request, so it keeps its strings. Cleared when
    /// keep/replace lists change and when entries are removed.
    history_cache: HashMap<TextId, Sent>,
    history_clock: u64, // counts the history strings that requests sent, to tell how recently each one was used
    seen: HashMap<String, Seen>,
    store: Option<PathBuf>, // where the map is saved, once hook mode has been used
    dirty: bool,            // whether the saved map needs writing
    lists: Lists,
    /// Known placeholders that a hook session's tool output held as text, such as from a file or another
    /// session's transcript, by session. In memory only.
    text_seen: HashMap<String, HashSet<String>>,
    /// Hook sessions of which holdback has checked a whole request, and those that it told it cannot. In memory only.
    checked: HashSet<String>,
    told: HashSet<String>,
    /// What the user typed in each hook session and the session sends as it is, see `hear`. It is saved with the map, because a
    /// resumed session sends it again.
    typed: HashMap<String, Typed>,
    /// The passwords and official numbers that the user typed or pasted in each hook session, as whole words, see `guard`.
    guarded: HashMap<String, HashSet<String>>,
    /// The hook sessions in which the user has said something.
    prompted: HashSet<String>,
    /// Lines in which a tool says again what it got, each with its session, and the values. See `expect`.
    echoes: HashMap<u64, Vec<String>>,
    /// The lines that the user typed or pasted, each with its session.
    user_lines: HashMap<u64, &'static str>,
    /// The lines that hook mode gave the model as what a tool returned, each with its session. The request that then holds
    /// them is not looked at again: a second look at text with placeholders finds little but false alarms.
    given: HashSet<u64>,
    /// Saved values that today's rules would not replace. Their placeholders still restore; they no longer spread.
    retired: HashSet<String>,
    pub spread: Spread,
    /// Test-only ablations for the contribution study: no known-value pass, no reuse of sent history.
    #[cfg(test)]
    pub(crate) ablate: Ablate,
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
            folders: HashMap::new(),
            login: crate::setup::home_dir().file_name().and_then(|name| name.to_str()).map(str::to_string),
            to_ph: HashMap::new(),
            to_val: HashMap::new(),
            meta: HashMap::new(),
            active: HashMap::new(),
            counter,
            ids: Default::default(),
            cache: HashMap::new(),
            history_cache: HashMap::new(),
            history_clock: 0,
            seen: HashMap::new(),
            store: None,
            dirty: false,
            lists: Lists::default(),
            text_seen: HashMap::new(),
            checked: HashSet::new(),
            told: HashSet::new(),
            typed: HashMap::new(),
            guarded: HashMap::new(),
            prompted: HashSet::new(),
            echoes: HashMap::new(),
            user_lines: HashMap::new(),
            given: HashSet::new(),
            retired: HashSet::new(),
            spread: Spread::Twice,
            #[cfg(test)]
            ablate: Ablate::default(),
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
            .filter(|v| !self.retired.contains(*v) && !self.lists.keep.contains(*v) && !self.lists.kinds.contains(&placeholder_label(&self.to_ph[*v])))
            .collect::<HashSet<_>>()
            .len()
    }

    /// Saved values that are no longer replaced because today's rules would not replace them.
    pub fn retired(&self) -> usize {
        self.retired.len()
    }

    /// The kinds that the user lets through, in order.
    pub fn kinds_let_through(&self) -> Vec<&str> {
        let mut kinds: Vec<&str> = self.lists.kinds.iter().map(String::as_str).collect();
        kinds.sort_unstable();
        kinds
    }

    /// Every replaced value with its placeholder, counts, first context and the sessions it was found in, most
    /// replaced first.
    /// These are the real values: only `holdback review` may show them.
    pub fn review(&self) -> Vec<Value> {
        let mut rows: Vec<_> = self.seen.iter().filter(|(v, _)| self.to_ph.contains_key(*v)).collect();
        rows.sort_by_key(|(v, s)| (std::cmp::Reverse(s.total), *v));
        rows.iter().map(|(v, s)| json!({"value": v, "placeholder": self.to_ph[*v], "detected": s.detected, "matched": s.total - s.detected, "context": s.context, "sessions": s.evidence.keys().collect::<Vec<_>>()})).collect()
    }

    fn id(&self, text: impl Hash) -> TextId {
        self.ids.each_ref().map(|keys| keys.hash_one(&text))
    }

    /// A cache hit says only that text classification can be reused, never that a policy decision can.
    pub(crate) fn classified(&self, text: &str) -> bool {
        self.cache.contains_key(&self.id(text))
    }

    /// Test-only: how many texts it knows.
    #[cfg(test)]
    pub(crate) fn texts_known(&self) -> usize {
        self.cache.len()
    }

    pub(crate) fn worker(&self) -> Option<Detector> {
        match &self.detector {
            Detector::Student(s) => Some(Detector::Student(Box::new(s.worker()))),
            Detector::Filter(_) => None,
        }
    }

    /// Pure text analysis only. Lists, session propagation, allocation and restore scope are
    /// decided by the ordinary request walk, with the vault locked and the current policy.
    pub(crate) fn classify(detector: &mut Detector, texts: &[&str]) -> Result<Vec<Vec<Span>>> {
        // The rules that need only the text run beside the detector, always on the same thread: each further thread that
        // uses the patterns costs 7 MB for their tables. The detector stays on this one: on a rayon worker,
        // `native::sgemm` gives up its own threads off macOS.
        static RULES: LazyLock<rayon::ThreadPool> = LazyLock::new(|| rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a thread for the rules"));
        let mut rules = vec![];
        let detected = RULES.in_place_scope(|s| {
            s.spawn(|_| rules = texts.iter().map(|text| TextRules::of(text)).collect());
            detect_prose(detector, texts)
        })?;
        ensure!(rules.len() == texts.len() && detected.len() == texts.len(), "a text was not looked at");
        Ok(texts.iter().zip(detected).zip(rules).map(|((text, spans), rules)| refine_with(text, &spans, rules)).collect())
    }

    pub(crate) fn remember(&mut self, text: &str, spans: Vec<Span>) {
        if self.cache.len() >= CACHE_LIMIT {
            self.cache.clear();
        }
        self.cache.insert(self.id(text), spans);
    }

    fn spans(&mut self, text: &str) -> Result<Vec<Span>> {
        if let Some(hit) = self.cache.get(&self.id(text)) {
            return Ok(hit.clone());
        }
        let spans = Self::classify(&mut self.detector, &[text])?.remove(0);
        self.remember(text, spans.clone());
        Ok(spans)
    }

    fn activate(&mut self, session: &str, value: &str) {
        let list = self.active.entry(session.to_string()).or_default();
        if list.iter().any(|v| v == value) {
            return;
        }
        let pos = list.partition_point(|v| v.chars().count() >= value.chars().count());
        list.insert(pos, value.to_string());
    }

    fn next_placeholder(&mut self, label: &str) -> Result<String> {
        let label = label.to_uppercase();
        loop {
            self.counter = self.counter.checked_add(1).context("placeholder counter exhausted")?;
            let ph = format!("[{label}_{}]", self.counter);
            if !self.to_val.contains_key(&ph) {
                return Ok(ph);
            }
        }
    }

    fn placeholder_in(&mut self, value: &str, label: &str, session: Option<&str>) -> Result<String> {
        let now = now_secs();
        let fresh = EntryMeta { session: session.map(str::to_string), created: now, used: now, ..Default::default() };
        if let Some(ph) = self.to_ph.get(value).cloned() {
            if let Some(m) = self.meta.get_mut(&ph) {
                if now.saturating_sub(m.used) >= 3600 {
                    m.used = now;
                    self.dirty |= m.saved;
                }
                if m.session.is_none() && let Some(sid) = session {
                    m.session = Some(sid.to_string());
                    self.dirty |= m.saved;
                }
            } else {
                self.meta.insert(ph.clone(), fresh);
            }
            self.activate(session.unwrap_or(""), value);
            return Ok(ph);
        }
        let ph = self.next_placeholder(label)?;
        self.learn(value, &ph, Some(fresh), true, session.unwrap_or(""));
        Ok(ph)
    }

    /// Hands `ph` to a hook session: from now on it restores there, and the saved map keeps it.
    fn hand_out(&mut self, ph: &str, session: &str) {
        if let Some(m) = self.meta.get_mut(ph) {
            if !m.sessions.iter().any(|s| s == session) {
                m.sessions.push(session.to_string());
                self.dirty = true;
            }
            if !m.saved {
                m.saved = true;
                self.dirty = true;
            }
        }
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
    /// is saved and the values stay in memory. A map from holdback 0.6 or earlier is read as `EntryMeta::read`
    /// says, and the next `save` writes it in today's form. A saved map or `sightings.log` that other users can read,
    /// as earlier releases could leave them, is made readable only by the user.
    pub fn keep_in(&mut self, path: PathBuf) -> Result<()> {
        if self.store.is_some() {
            return Ok(());
        }
        let mut upgrade = Upgrade::default();
        secure_sightings(&path.with_file_name("sightings.log"))?;
        if let Some(text) = optional_private(&link_target(&path)?)? {
            let saved: Value = serde_json::from_str(&text)?;
            let meta_map = saved["meta"].as_object();
            let mut conflicts = 0;
            for (ph, value) in saved["values"].as_object().into_iter().flatten() {
                if let Some(value) = value.as_str() {
                    if self.to_val.get(ph).is_some_and(|bound| bound != value) {
                        conflicts += 1;
                        continue;
                    }
                    if self.to_ph.contains_key(value) {
                        continue;
                    }
                    let Some(meta) = EntryMeta::read(meta_map.and_then(|m| m.get(ph)), &mut upgrade) else { continue };
                    // a rule added since the value was saved may say it was never private
                    let label = placeholder_label(ph);
                    let retired = refine(value, &[Span { start: 0, end: value.len(), label }]).is_empty();
                    if retired {
                        self.retired.insert(value.to_string());
                    }
                    // only entries tagged with a session spread again (when that same session resumes);
                    // untagged entries from before sessions were recorded do not spread.
                    let sid = meta.session.clone();
                    let add_active = !retired && sid.is_some();
                    self.learn(value, ph, Some(meta), add_active, sid.as_deref().unwrap_or(""));
                }
            }
            if conflicts > 0 {
                eprintln!("holdback skipped {conflicts} conflicting saved placeholder bindings");
            }
            self.counter = self.counter.max(saved["counter"].as_u64().unwrap_or(0) as usize);
            self.typed = Typed::read(&saved);
        }
        if upgrade.any() {
            eprintln!(
                "values.json from holdback 0.6: {} values restore in the session that first received them, {} values that proxy requests added are removed, {} values name no session and restore in none",
                upgrade.scoped, upgrade.removed, upgrade.unscoped
            );
        }
        self.dirty |= upgrade.any();
        self.store = Some(path);
        Ok(())
    }

    /// In hook mode, append the shape of a new value and of the text around it to `sightings.log` beside the
    /// saved map. The contexts in memory are gone after a restart; this file is what remains for finding out
    /// why a value was replaced. It holds shapes, not values.
    fn log_sighting(&self, label: &str, value: &str, context: &str) -> Result<()> {
        let Some(path) = self.store.as_ref().map(|p| p.with_file_name("sightings.log")) else { return Ok(()) };
        private_dir(path.parent().unwrap())?;
        let mut options = OpenOptions::new();
        options.read(true).append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        anyhow::ensure!(file.metadata()?.is_file(), "sightings.log must be a regular file");
        if needs_tightening(&file)? {
            replace_with_private(&path, &mut file)?;
            file = options.open(&path)?;
        }
        anyhow::ensure!(!needs_tightening(&file)?, "sightings.log is not private");
        writeln!(file, "{}", json!({"label": label, "value": shape(value), "context": shape(context)}))?;
        Ok(())
    }

    /// Write the saved entries to their file if they have changed: those that hook mode handed out or that the
    /// file held already. The file holds real values and only the user can read it.
    pub fn save(&mut self) -> Result<()> {
        let Some(path) = self.store.as_ref().filter(|_| self.dirty) else { return Ok(()) };
        let mut values = HashMap::new();
        let mut meta = serde_json::Map::new();
        for (ph, m) in self.meta.iter().filter(|(_, m)| m.saved) {
            if let Some(value) = self.to_val.get(ph) {
                values.insert(ph.clone(), value.clone());
                meta.insert(ph.clone(), m.to_json());
            }
        }
        write_store(path, self.counter, &values, &meta, &self.typed)?;
        self.dirty = false;
        Ok(())
    }

    /// Remove saved entries that are retired, kept or aged, or, with `include_retired`, that restore in no
    /// session. Never returns original values.
    pub fn prune(&mut self, older_than_days: Option<u64>, include_retired: bool, dry_run: bool) -> Result<(usize, usize)> {
        let cutoff = older_than_days.map(|days| now_secs().saturating_sub(days.saturating_mul(86_400)));
        let fallback_age = self.store.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())).unwrap_or(0);
        let saved: Vec<(&String, &EntryMeta, &String)> =
            self.meta.iter().filter(|(_, m)| m.saved).filter_map(|(ph, m)| Some((ph, m, self.to_val.get(ph)?))).collect();
        let drop_phs: Vec<String> = saved
            .iter()
            .filter(|(_, m, val)| {
                if self.lists.replace.contains(*val) {
                    return false;
                }
                let by_retired = include_retired && (self.retired.contains(*val) || self.lists.keep.contains(*val) || m.sessions.is_empty());
                let by_age = cutoff.is_some_and(|cut| Some(m.used.max(m.created)).filter(|&t| t > 0).unwrap_or(fallback_age) <= cut);
                by_retired || by_age
            })
            .map(|(ph, _, _)| (*ph).clone())
            .collect();
        let (removed, remaining) = (drop_phs.len(), saved.len() - drop_phs.len());
        let (old, recent) = Typed::count(&self.typed, cutoff);
        if !dry_run && let Some(cut) = cutoff {
            let before = self.typed.len();
            self.typed.retain(|_, typed| typed.used > cut);
            self.dirty |= self.typed.len() < before;
        }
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
            // resent history would carry placeholders whose values are gone
            self.history_cache.clear();
            self.dirty = true;
        }
        self.save()?;
        Ok((removed + old, remaining + recent))
    }

    /// Clear every saved placeholder from memory and disk, keeping the counter monotonic so future placeholders
    /// do not collide with older turns.
    pub fn reset(&mut self) -> Result<usize> {
        let removed = self.to_val.len() + Typed::count(&self.typed, None).1;
        self.to_val.clear();
        self.to_ph.clear();
        self.meta.clear();
        self.active.clear();
        self.retired.clear();
        self.seen.clear();
        self.typed.clear();
        self.guarded.clear();
        self.echoes.clear();
        self.user_lines.clear();
        self.history_cache.clear();
        self.dirty = true;
        self.save()?;
        Ok(removed)
    }

    /// Restore hook placeholders before assigning numbers to values on the replace list. A map from holdback 0.6
    /// is written in today's form at once.
    pub fn open(detector: Detector, lists: PathBuf, store: &Path) -> Result<Self> {
        let mut vault = Self::new(detector);
        if store.try_exists()? {
            vault.keep_in(store.to_owned()).with_context(|| format!("could not read {}", store.display()))?;
        } else {
            secure_sightings(&store.with_file_name("sightings.log"))?;
        }
        vault.lists.path = lists;
        vault.refresh()?;
        vault.save()?;
        Ok(vault)
    }

    /// Reread the corrections if their file changed. Called once per request, so a correction made while the
    /// process runs applies to the next request.
    pub fn refresh(&mut self) -> Result<()> {
        if self.lists.path.as_os_str().is_empty() {
            return Ok(());
        }
        let result = self.reload_lists();
        if result.is_err() && !self.lists.failed {
            eprintln!("holdback could not read lists.json; fix its contents or permissions");
        }
        self.lists.failed = result.is_err();
        result.map_err(|_| anyhow::anyhow!("holdback could not read lists.json; fix its contents or permissions"))
    }

    fn reload_lists(&mut self) -> Result<()> {
        let text = optional_private(&self.lists.path)?;
        if self.lists.loaded == text {
            return Ok(());
        }
        let file = parse_lists(text.as_deref())?;
        let replace: HashSet<String> = list_items(&file, "replace").map(str::to_owned).collect();
        for value in &replace {
            if !self.to_ph.contains_key(value) {
                let ph = self.next_placeholder("PRIVATE_VALUE")?;
                let now = now_secs();
                self.learn(value, &ph, Some(EntryMeta { created: now, used: now, ..Default::default() }), false, "");
            }
        }
        self.lists.keep = list_items(&file, "keep").map(str::to_owned).collect();
        self.lists.kinds = list_items(&file, "keep_kinds").map(str::to_owned).collect();
        self.lists.replace = replace;
        self.lists.loaded = text;
        self.history_cache.clear();
        self.given.clear();
        Ok(())
    }

    /// How many private values `text` holds, without learning them. For text that cannot be redacted.
    pub fn count(&mut self, text: &str) -> Result<usize> {
        Ok(self.spans(text)?.iter().filter(|sp| !self.lists.keep.contains(&text[sp.start..sp.end]) && !self.lists.kinds.contains(&sp.label)).count())
    }

    /// How many high-confidence structural secrets `text` holds (not kept by the user), without learning them.
    pub fn count_high_confidence_secrets(&self, text: &str) -> usize {
        high_confidence_secrets(text).iter().filter(|sp| !self.lists.keep.contains(&text[sp.start..sp.end])).count()
    }

    /// Whether the known-value pass runs; only a test can switch it off.
    #[cfg(not(test))]
    fn spread_enabled(&self) -> bool {
        true
    }

    #[cfg(test)]
    fn spread_enabled(&self) -> bool {
        !self.ablate.no_spread
    }

    /// Whether resent history reuses the string sent before; only a test can switch it off.
    #[cfg(not(test))]
    fn history_reuse_enabled(&self) -> bool {
        true
    }

    #[cfg(test)]
    fn history_reuse_enabled(&self) -> bool {
        !self.ablate.no_history_reuse
    }

    /// Whether a known value is replaced where the detector did not find it.
    fn spreads(&self, value: &str, session: &str) -> bool {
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
        if self.lists.kinds.contains(&placeholder_label(ph)) {
            return false;
        }
        let high_precision = (ph.starts_with("[PRIVATE_EMAIL_") && value.contains('@'))
            || (ph.starts_with("[PRIVATE_PERSON_") && value.contains(char::is_whitespace))
            || (ph.starts_with("[SECRET_") && chars >= 8 && !value.chars().all(|c| c.is_ascii_digit() || c == '.') && !self.meta.get(ph).is_some_and(|m| m.doubtful))
            || (ph.starts_with("[ACCOUNT_NUMBER_") && chars >= 8)
            || (ph.starts_with("[PRIVATE_PHONE_") && value.chars().filter(|c| c.is_ascii_digit()).count() >= 7);
        high_precision || matches!(self.seen.get(value).and_then(|s| s.evidence.get(session)), Some(TextEvidence::Repeated))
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
    /// Placeholders already in the text are left alone. `hook` is true for hook mode, which leaves the login name and notes
    /// each value that the saved map does not hold yet in `sightings.log`: it is about to hand them out, which saves them.
    fn replacements_in(&mut self, text: &str, session: Option<&str>, hook: bool) -> Result<Vec<(usize, usize, String)>> {
        let spans = self.spans(text)?;
        self.replace_spans(text, spans, session, hook)
    }

    /// A detector can see only fragments of a credential that this session already knows.
    /// Prefer its existing placeholder before learning or logging those fragments. Never
    /// shorten a wider detection, displace a list entry or combine two overlapping matches.
    fn complete_secrets(&self, text: &str, session: &str, spans: &mut Vec<Span>, out: &mut Vec<(usize, usize, String)>) {
        let Some(known) = self.active.get(session) else { return };
        let Some(shortest) = spans.iter().map(|sp| sp.end - sp.start).min() else { return };
        for value in known {
            if value.len() <= shortest || !self.to_ph[value].starts_with("[SECRET_") || !self.spreads(value, session) {
                continue;
            }
            for at in whole_matches(text, value) {
                let end = at + value.len();
                if out.iter().any(|&(a, b, _)| a < end && at < b) {
                    continue;
                }
                // Refined spans are ordered and disjoint. Only remove proper subranges.
                let first = spans.partition_point(|sp| sp.end <= at);
                let last = spans.partition_point(|sp| sp.start < end);
                if first < last && spans[first..last].iter().all(|sp| at <= sp.start && sp.end <= end && sp.end - sp.start < value.len()) {
                    spans.drain(first..last);
                    out.push((at, end, self.to_ph[value].clone()));
                }
            }
        }
    }

    fn replace_spans(&mut self, text: &str, mut spans: Vec<Span>, session: Option<&str>, hook: bool) -> Result<Vec<(usize, usize, String)>> {
        let session_key = session.unwrap_or("");
        let login = self.login.clone().filter(|_| hook);
        if hook {
            self.hear(text, &spans, session_key);
            self.complete_guarded(text, session_key, &mut spans);
        }
        let mut rules: Option<Vec<Span>> = None; // asked for only when a value reads as a name
        let mut by_rule = |sp: &Span| rules.get_or_insert_with(|| high_confidence_secrets(text)).iter().any(|r| r.start <= sp.start && sp.end <= r.end);
        if hook {
            // The name of a folder is no person. Once it was a password too, it is hidden like one.
            let mut secret = |sp: &Span| sp.label == "secret" || care(text, sp) == Care::Guard || by_rule(sp);
            let told: Vec<&str> = spans.iter().filter_map(|sp| self.folder_at(text, sp.start, sp.end, session_key).filter(|_| secret(sp))).collect();
            if let Some(names) = self.folders.get_mut(session_key) {
                let guarded = self.guarded.get(session_key);
                names.retain(|name| !told.contains(&name.as_str()) && !guarded.is_some_and(|words| words.contains(name)));
            }
            spans.retain(|sp| !matches!(&*sp.label, "private_person" | "private_address") || !self.names_folder(text, sp.start, sp.end, session_key));
        }
        let [text_id, _] = self.id(text);
        let listed = self.listed(text, &spans);
        let mut out: Vec<(usize, usize, String)> = vec![];
        let mut logged = HashSet::new();
        for &(start, end) in &listed {
            let value = &text[start..end];
            out.push((start, end, self.placeholder_in(value, "private_value", session)?));
        }
        if self.spread_enabled() {
            self.complete_secrets(text, session_key, &mut spans, &mut out);
        }
        for sp in spans {
            let value = &text[sp.start..sp.end];
            if WHOLE_PLACEHOLDER.is_match(value.trim()).unwrap_or(false)
                || self.lists.keep.contains(value)
                || login.as_deref() == Some(value)
                || hook && (self.sent_as_typed(value, session_key) || self.within_typed(text, sp.start, sp.end, session_key)) && care(text, &sp) != Care::Guard
                || self.lists.kinds.contains(&sp.label)
                || listed.iter().any(|&(s, e)| s <= sp.start && sp.end <= e)
            {
                continue;
            }
            let saved = self.to_ph.get(value).and_then(|ph| self.meta.get(ph)).is_some_and(|m| m.saved);
            if hook && !saved && logged.insert(value) {
                self.log_sighting(&sp.label, value, &context(text, sp.start, sp.end))?;
            }
            let fresh = !self.to_ph.contains_key(value);
            let ph = self.placeholder_in(value, &sp.label, session)?;
            if sp.label == "secret" && name_like(value) && let Some(meta) = self.meta.get_mut(&ph) && (fresh || meta.doubtful) {
                let sure = by_rule(&sp);
                self.dirty |= meta.saved && meta.doubtful && sure;
                meta.doubtful = !sure;
            }
            let seen = self.seen.entry(value.to_string()).or_default();
            seen.detected += 1;
            let evidence = seen.evidence.entry(session_key.to_owned()).or_insert(TextEvidence::First(text_id));
            if matches!(evidence, TextEvidence::First(first) if *first != text_id) {
                *evidence = TextEvidence::Repeated;
            }
            out.push((sp.start, sp.end, ph));
        }
        if self.spread_enabled()
            && let Some(known) = self.active.get(session_key)
        {
            for value in known {
                if login.as_ref() == Some(value) || memmem::find(text.as_bytes(), value.as_bytes()).is_none() || !self.spreads(value, session_key) || hook && self.sent_as_typed(value, session_key) {
                    continue;
                }
                for at in whole_matches(text, value) {
                    let end = at + value.len();
                    let stays = || hook && (self.within_typed(text, at, end, session_key) || self.names_folder(text, at, end, session_key));
                    if out.iter().all(|&(s, e, _)| e <= at || end <= s) && !stays() {
                        out.push((at, end, self.to_ph[value].clone()));
                    }
                }
            }
        }
        if hook {
            for (start, end, ph) in self.said_again(text, session_key) {
                if out.iter().all(|&(s, e, _)| e <= start || end <= s) && !self.within_typed(text, start, end, session_key) && !self.names_folder(text, start, end, session_key) {
                    out.push((start, end, ph));
                }
            }
        }
        out.sort();
        let mut last = LastLines::default();
        for (start, end, ph) in &out {
            let seen = self.seen.entry(text[*start..*end].to_owned()).or_default();
            if seen.total == 0 {
                seen.context = context(text, *start, *end);
            }
            seen.total += 1;
            *self.stats.entry(placeholder_label(ph)).or_default() += 1;
            let sp = Span { start: *start, end: *end, label: placeholder_label(ph) };
            if hook && let Some(who) = self.by_user(text, &sp, session_key, &mut last) {
                let guarded = self.guard(text, &sp, session_key);
                self.note_known(ph, session_key, if guarded { GUARDED } else { who });
            }
        }
        Ok(out)
    }

    pub fn replacements(&mut self, text: &str) -> Result<Vec<(usize, usize, String)>> {
        self.replacements_in(text, None, false)
    }

    /// Replace private values with placeholders, scoping known-value spread to `session`, and add each placeholder
    /// written to `wrote`.
    fn rewrite(&mut self, text: &str, session: Option<&str>, hook: bool, wrote: &mut HashSet<String>) -> Result<String> {
        if text.trim().is_empty() {
            return Ok(text.to_string());
        }
        let found = self.replacements_in(text, session, hook)?;
        Ok(Self::substitute(text, &found, wrote))
    }

    fn substitute(text: &str, found: &[(usize, usize, String)], wrote: &mut HashSet<String>) -> String {
        let (mut out, mut last) = (String::with_capacity(text.len()), 0);
        for (start, end, ph) in found {
            out.push_str(&text[last..*start]);
            out.push_str(ph);
            wrote.insert(ph.clone());
            last = *end;
        }
        out.push_str(&text[last..]);
        out
    }

    /// A credential in a structured argument occupies the entire string. Apply normal list and session
    /// policy, but never cache this field-specific classification under the bare text.
    pub fn redact_credential(&mut self, text: &str, session: &str, hook: bool, wrote: &mut HashSet<String>) -> Result<String> {
        let span = Span { start: 0, end: text.len(), label: "secret".into() };
        let found = self.replace_spans(text, vec![span], Some(session), hook)?;
        for (.., ph) in &found {
            if let Some(meta) = self.meta.get_mut(ph) {
                meta.doubtful = false; // the name of its argument says what it is
            }
        }
        Ok(Self::substitute(text, &found, wrote))
    }

    /// Proxy mode: replace private values in one string of a request, scoping known-value spread to the
    /// conversation `session`, and add the placeholders written to `wrote`, the request's scope.
    /// When `history_slot` is given for a resent proxy message (or system prompt), returns the exact redacted text
    /// previously sent to this upstream for `(session, history_slot, text)` when available, preserving byte-identical prompt-cache prefixes.
    /// `upstream` is none for a request that Claude Code sends itself, in hook mode.
    pub fn redact_proxy(&mut self, text: &str, session: &str, upstream: Option<&str>, history_slot: Option<&str>, allow_cached: bool, wrote: &mut HashSet<String>) -> Result<String> {
        let hook = upstream.is_none();
        let given = hook && !self.classified(text) && self.was_given(text, session);
        if text.trim().is_empty() {
            return Ok(text.to_string());
        }
        if let Some(slot) = history_slot {
            self.history_clock += 1;
            let used = self.history_clock;
            let key = self.id((upstream, session, slot, text));
            let reuse = allow_cached && self.history_reuse_enabled();
            if let Some(sent) = self.history_cache.get_mut(&key) {
                sent.used = used;
                if reuse {
                    return Ok(Self::substitute(text, &sent.found, wrote));
                }
            }
            // what is in the cache of texts holds for all sessions, and what was given holds for this one alone
            let found = if given { self.replace_spans(text, vec![], Some(session), hook)? } else { self.replacements_in(text, Some(session), hook)? };
            if self.history_cache.len() >= CACHE_LIMIT && !self.history_cache.contains_key(&key) {
                // the quarter that requests used longest ago goes
                let mut last_used: Vec<u64> = self.history_cache.values().map(|s| s.used).collect();
                let cutoff = *last_used.select_nth_unstable(CACHE_LIMIT / 4).1;
                self.history_cache.retain(|_, s| s.used > cutoff);
            }
            let out = Self::substitute(text, &found, wrote);
            self.history_cache.entry(key).or_insert(Sent { found, used });
            return Ok(out);
        }
        if given {
            let found = self.replace_spans(text, vec![], Some(session), hook)?;
            return Ok(Self::substitute(text, &found, wrote));
        }
        self.rewrite(text, Some(session), hook, wrote)
    }

    /// Takes in what the user typed in a hook session. It is sent as it was typed, see `hear`.
    pub fn type_in(&mut self, text: &str, session: &str) -> Result<()> {
        self.note_lines(text, session, TYPED);
        let spans = self.spans(text)?;
        self.hear(text, &spans, session);
        self.save()
    }

    /// Takes in what the user pasted there. It is replaced like the text of a file, but the tools that the user asks for get it.
    pub fn paste_in(&mut self, text: &str, session: &str) {
        self.note_lines(text, session, PASTED);
    }

    fn note_lines(&mut self, text: &str, session: &str, who: &'static str) {
        if self.user_lines.len() >= CACHE_LIMIT {
            self.user_lines.clear();
        }
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let line = self.line(session, line);
            if who == TYPED || !self.user_lines.contains_key(&line) {
                self.user_lines.insert(line, who);
            }
        }
    }

    /// `TYPED` or `PASTED` when the lines of `text` that hold `sp` came from the user in this hook session. `last` keeps the
    /// answer for the lines it was asked about before, because a single long line can hold thousands of values.
    fn by_user(&self, text: &str, sp: &Span, session: &str, last: &mut LastLines) -> Option<&'static str> {
        if self.user_lines.is_empty() {
            return None;
        }
        if sp.start < last.from || last.to < sp.end {
            last.from = text[..sp.start].rfind('\n').map_or(0, |i| i + 1);
            last.to = text[sp.end..].find('\n').map_or(text.len(), |i| sp.end + i);
            let mut who = text[last.from..last.to].lines().filter(|line| !line.trim().is_empty()).map(|line| self.user_lines.get(&self.line(session, line)).copied());
            let first = who.next().flatten();
            last.who = first.filter(|_| who.all(|next| next == first));
        }
        last.who
    }

    /// Lets the session send as it is what the user typed there, but for what `care` holds back. What the agent knows by its
    /// placeholder already keeps it, so that the user's words match the file that it read. Asked for each text, because the
    /// detector can find more in the same words when Claude Code sends them with others around them.
    fn hear(&mut self, text: &str, spans: &[Span], session: &str) {
        let mut last = LastLines::default();
        let typed: Vec<&Span> = spans.iter().filter(|sp| self.by_user(text, sp, session, &mut last) == Some(TYPED)).collect();
        // The same word can stand once beside the word that gives it away and once alone, so all are looked at first.
        for sp in &typed {
            self.guard(text, sp, session);
        }
        for sp in typed {
            let value = &text[sp.start..sp.end];
            if self.guard(text, sp, session) {
                continue;
            }
            match self.to_ph.get(value).filter(|ph| self.in_scope(ph, &Scope::Session(Some(session)))).cloned() {
                Some(ph) => self.note_known(&ph, session, TYPED),
                None if care(text, sp) == Care::Open => self.leave(value, session),
                None => {}
            }
        }
    }

    /// Whether `sp` is a password or an official number of the user, or has been one before in the hook session. The detector
    /// can find another part of it each time, so whole words count.
    fn guard(&mut self, text: &str, sp: &Span, session: &str) -> bool {
        let (value, word) = (&text[sp.start..sp.end], whole_word(text, sp).trim_matches(|c: char| !c.is_alphanumeric()));
        if care(text, sp) != Care::Guard {
            // A word can hold a password, such as `tilda:Harbor42`. A longer number is another one, and a name that is a part of
            // a password is still that of a person.
            let holds = |known: &String| known == word || known.len() >= 6 && known.contains(char::is_alphabetic) && word.contains(known.as_str());
            return self.guarded.get(session).is_some_and(|known| known.iter().any(holds));
        }
        if self.guarded.entry(session.to_owned()).or_default().insert(word.to_owned()) && let Some(typed) = self.typed.get_mut(session) {
            let before = typed.values.len();
            typed.values.retain(|open| open != value && open != word);
            self.dirty |= typed.values.len() < before;
        }
        true
    }

    /// Finds what the user has called a password wherever it stands in the hook session. The detector may find a part of it or
    /// nothing. An ordinary word is left to the detector.
    fn complete_guarded(&self, text: &str, session: &str, spans: &mut Vec<Span>) {
        let mut words: Vec<&String> = self.guarded.get(session).into_iter().flatten().filter(|word| mixed(word)).collect();
        words.sort_by_key(|word| std::cmp::Reverse(word.len()));
        for word in words {
            for at in whole_matches(text, word) {
                let (mut start, mut end) = (at, at + word.len());
                if spans.iter().any(|sp| sp.start <= start && end <= sp.end) {
                    continue;
                }
                spans.retain(|sp| {
                    let apart = sp.end <= at || at + word.len() <= sp.start;
                    if !apart {
                        (start, end) = (start.min(sp.start), end.max(sp.end));
                    }
                    apart
                });
                spans.push(Span { start, end, label: "secret".into() });
            }
        }
        spans.sort_by_key(|sp| sp.start);
    }

    /// From now on the hook session sends `value` as it is.
    fn leave(&mut self, value: &str, session: &str) {
        if self.typed.len() >= TYPED_SESSIONS && !self.typed.contains_key(session) && let Some(oldest) = self.typed.iter().min_by_key(|(_, t)| t.used).map(|(s, _)| s.clone()) {
            self.typed.remove(&oldest);
        }
        let typed = self.typed.entry(session.to_owned()).or_default();
        if typed.values.insert(value.to_owned()) {
            typed.used = now_secs();
            self.dirty = true;
        }
    }

    /// Whether the hook session sends `value` as it is. What holds a value that the user always replaces never goes.
    fn sent_as_typed(&self, value: &str, session: &str) -> bool {
        self.typed.get(session).is_some_and(|typed| typed.values.contains(value)) && self.lists.replace.iter().all(|listed| whole_matches(value, listed).is_empty())
    }

    /// Whether `start..end` is a part of something that the user typed and the session sends as it is, such as the surname in a
    /// full name. It stays whole, also where a part of it is a private value by itself.
    fn within_typed(&self, text: &str, start: usize, end: usize, session: &str) -> bool {
        let part = &text[start..end];
        let whole = |typed: &&String| typed.len() > part.len() && typed.contains(part) && self.sent_as_typed(typed, session);
        let holds = |typed: &String| {
            // the places where it can stand around the part
            typed.match_indices(part).any(|(i, _)| start.checked_sub(i).is_some_and(|from| text.as_bytes()[from..].starts_with(typed.as_bytes()) && stands_alone(text, from, from + typed.len())))
        };
        self.typed.get(session).is_some_and(|typed| typed.values.iter().filter(whole).any(holds))
    }

    fn note_known(&mut self, ph: &str, session: &str, who: &str) {
        if let Some(m) = self.meta.get_mut(ph) && !m.known_to.iter().any(|(s, w)| s == session && w == who) {
            m.known_to.push((session.to_owned(), who.to_owned()));
            self.dirty |= m.saved;
        }
    }

    /// The agent looks up `query` on the web. The provider runs that search, so the placeholders in it that `scope` allows
    /// give way to their values, there and in what the search finds.
    pub fn look_up(&mut self, query: &str, session: &str, scope: &Scope) {
        for ph in PLACEHOLDER.find_iter(query).flatten().map(|m| bracketed(m.as_str())) {
            if self.in_scope(&ph, scope) && let Some(value) = self.to_val.get(&ph).cloned() {
                self.leave(&value, session);
            }
        }
    }

    /// Whether this is the first thing that the user says in the hook session, as far as this process knows.
    pub fn first_prompt(&mut self, session: &str) -> bool {
        self.prompted.insert(session.to_owned())
    }

    /// A tool that got `input` answers or fails with `said`. It may say again what holdback put into the input, in words in which
    /// the detector does not find it. So in these lines the session replaces all that the input held. Commands on this
    /// computer say most of their input again, and with it each word that the detector once took for a name. For such a tool
    /// only what the user gave the agent counts.
    pub fn expect(&mut self, input: &Value, said: &[String], session: &str, elsewhere: bool) {
        fn words(input: &Value, out: &mut String) {
            match input {
                Value::String(s) => out.extend([s, "\n"]),
                Value::Array(items) => items.iter().for_each(|item| words(item, out)),
                Value::Object(fields) => fields.values().for_each(|field| words(field, out)),
                _ => {}
            }
        }
        let mut got = String::new();
        words(input, &mut got);
        let got = self.restore(&got, false, &Scope::Session(Some(session))).0;
        // a short number stands in too many other places
        let tells = |value: &str| {
            let digits = value.chars().filter(char::is_ascii_digit).count();
            value.chars().count() >= if value.is_ascii() { 3 } else { 2 } && (digits == 0 || digits >= 4 || value.contains(char::is_alphabetic))
        };
        let given = |value: &String| {
            let meta = self.to_ph.get(value).and_then(|ph| self.meta.get(ph));
            meta.is_some_and(|m| m.known_to.iter().any(|(s, who)| s == session && matches!(&**who, TYPED | PASTED | GUARDED)))
        };
        let known = self.active.get(session).into_iter().flatten().filter(|value| elsewhere || given(value));
        let held: Vec<String> = known.filter(|value| tells(value) && !whole_matches(&got, value).is_empty()).cloned().collect();
        if self.echoes.len() >= CACHE_LIMIT {
            self.echoes.clear();
        }
        for text in said {
            let (mut from, mut to, mut line) = (0, 0, 0);
            for (at, value) in held.iter().flat_map(|value| whole_matches(text, value).into_iter().map(move |at| (at, value))) {
                if at < from || to <= at {
                    from = text[..at].rfind('\n').map_or(0, |i| i + 1);
                    to = text[at..].find('\n').map_or(text.len(), |i| at + i);
                    line = self.line(session, &text[from..to]);
                }
                let values = self.echoes.entry(line).or_default();
                if !values.contains(value) {
                    values.push(value.clone());
                }
            }
        }
    }

    /// Notes the folder in the user's home that a hook session starts in. Its name and those of the folders around it stand in
    /// nearly every path, and the detector can take one for a person, as in `code/harbor`. Hook mode leaves them, as it leaves the login
    /// name. A name with a capital or a blank can be a person's, and so can that of a home folder. Neither a folder that the agent goes
    /// to later counts nor a name that the session has hidden: an agent can make a folder that has a hidden value for its name.
    pub fn works_in(&mut self, folder: &str, session: &str) {
        if self.folders.contains_key(session) {
            return;
        }
        let plain = |name: &str| name.contains(|c: char| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'));
        let met = |m: &EntryMeta| m.session.as_deref() == Some(session) || m.sessions.iter().any(|s| s == session);
        let hidden = |name: &str| self.to_ph.get(name).and_then(|ph| self.meta.get(ph)).is_some_and(met);
        let home = |name: &str| ["home", "homes", "users"].iter().any(|word| name.eq_ignore_ascii_case(word));
        let below: Vec<&str> = folder.split(['/', '\\']).skip_while(|name| Some(*name) != self.login.as_deref()).collect();
        let names = below.windows(2).filter(|pair| !home(pair[0]) && plain(pair[1]) && !hidden(pair[1])).map(|pair| pair[1].to_owned()).collect();
        self.folders.insert(session.to_owned(), names);
    }

    /// The name of a folder that the hook session works in, if `start..end` is that name or a part of it and nothing else. A name
    /// that the user always replaces is none, however the list writes it.
    fn folder_at<'a>(&self, text: &'a str, start: usize, end: usize, session: &str) -> Option<&'a str> {
        let names = self.folders.get(session)?;
        let (from, around) = enclosing_name(text, start, end);
        let whole = Some(around).filter(|name| from <= start && end <= from + name.len());
        let name = Some(&text[start..end]).into_iter().chain(whole).find(|name| names.contains(*name))?;
        let listed = |value: &String| name.contains(&value.to_lowercase()) || value.to_lowercase().contains(name);
        (!self.lists.replace.iter().any(listed)).then_some(name)
    }

    /// Whether `start..end` names a folder that the hook session works in. Behind a word such as `password` it can be one.
    fn names_folder(&self, text: &str, start: usize, end: usize, session: &str) -> bool {
        self.folder_at(text, start, end, session).is_some() && !secret_near(text, start)
    }

    /// Where `text` holds a value in a line that `expect` knows.
    fn said_again(&self, text: &str, session: &str) -> Vec<(usize, usize, String)> {
        let (mut found, mut at) = (vec![], 0);
        for line in text.split_inclusive('\n').filter(|_| !self.echoes.is_empty()) {
            for value in self.echoes.get(&self.line(session, line)).into_iter().flatten() {
                let stays = self.lists.keep.contains(value) || self.retired.contains(value) || self.login.as_ref() == Some(value) || self.sent_as_typed(value, session);
                if let Some(ph) = self.to_ph.get(value).filter(|ph| !stays && !self.lists.kinds.contains(&placeholder_label(ph))) {
                    found.extend(whole_matches(line, value).into_iter().map(|i| (at + i, at + i + value.len(), ph.clone())));
                }
            }
            at += line.len();
        }
        found
    }

    /// Prepare the replacements for one hook result. The caller grants them only after the entire result passes.
    pub fn redact_hook(&mut self, text: &str, session: Option<&str>, delivery: &mut HookDelivery) -> Result<String> {
        let out = self.rewrite(text, session, session.is_some(), &mut delivery.written)?;
        if let Some(session) = session {
            delivery.lines.extend(out.lines().map(|line| self.line(session, line)));
            delivery
                .literal
                .extend(PLACEHOLDER.find_iter(text).flatten().map(|m| bracketed(m.as_str())).filter(|key| self.to_val.contains_key(key)));
        }
        Ok(out)
    }

    pub fn deliver(&mut self, session: Option<&str>, delivery: HookDelivery) -> Result<()> {
        let Some(sid) = session else {
            return Ok(());
        };
        let mut before = Vec::new();
        for ph in delivery.written {
            if let Some(meta) = self.meta.get(&ph)
                && (!delivery.server.is_empty() || !meta.sessions.iter().any(|s| s == sid))
            {
                before.push((ph.clone(), meta.clone()));
                self.hand_out(&ph, sid);
                if !delivery.server.is_empty() {
                    self.note_known(&ph, sid, &delivery.server);
                }
            }
        }
        if let Err(err) = self.save() {
            self.meta.extend(before);
            return Err(err);
        }
        if !delivery.literal.is_empty() {
            self.text_seen.entry(sid.to_owned()).or_default().extend(delivery.literal);
        }
        if self.given.len() >= CACHE_LIMIT {
            self.given.clear();
        }
        self.given.extend(delivery.lines);
        Ok(())
    }

    fn line(&self, session: &str, line: &str) -> u64 {
        self.ids[0].hash_one((session, line.trim()))
    }

    /// Whether `text` holds nothing but lines that a tool returned in the hook session. Claude Code puts the exit code of a
    /// command that failed in front of what it printed.
    pub fn was_given(&self, text: &str, session: &str) -> bool {
        let printed = text.strip_prefix("Exit code ").and_then(|rest| rest.split_once('\n')).filter(|(code, _)| code.len() <= 3 && code.bytes().all(|b| b.is_ascii_digit()));
        printed.map_or(text, |(_, printed)| printed).lines().all(|line| line.trim().is_empty() || self.given.contains(&self.line(session, line)))
    }

    /// Notes the lines of a file as `Read` shows them to the model: each with its number and a tab in front, also the empty one
    /// after the last line break.
    pub fn numbered(&self, content: &str, first: u64, session: &str, delivery: &mut HookDelivery) {
        delivery.lines.extend(content.split('\n').zip(first..).map(|(line, n)| self.line(session, &format!("{n}\t{line}"))));
    }

    /// Hands the placeholders of a request that Claude Code sends itself to its hook session.
    pub fn grant(&mut self, session: &str, written: HashSet<String>) -> Result<()> {
        self.checked.insert(session.to_owned());
        self.deliver(Some(session), HookDelivery { written, ..Default::default() })
    }

    /// Whether holdback has checked a whole request of the hook session.
    pub fn checks_requests(&self, session: Option<&str>) -> bool {
        session.is_some_and(|s| self.checked.contains(s))
    }

    pub fn forget_checked(&mut self, session: &str) {
        self.checked.remove(session);
        self.prompted.remove(session);
        self.told.remove(session);
    }

    /// True once for a hook session whose requests holdback does not see.
    pub fn first_seen_unchecked(&mut self, session: &str) -> bool {
        !self.checked.contains(session) && self.told.insert(session.to_owned())
    }

    #[cfg(test)]
    pub fn redact_in(&mut self, text: &str, session: Option<&str>) -> Result<String> {
        let mut delivery = HookDelivery::default();
        let out = self.redact_hook(text, session, &mut delivery)?;
        self.deliver(session, delivery)?;
        Ok(out)
    }

    fn in_scope(&self, ph: &str, scope: &Scope) -> bool {
        match scope {
            Scope::Request(wrote) => wrote.contains(ph),
            Scope::Session(Some(sid)) => self.meta.get(ph).is_some_and(|m| m.sessions.iter().any(|s| s == sid)),
            Scope::Session(None) => false,
            Scope::Known(sid, by) => self.meta.get(ph).is_some_and(|m| {
                let known = |to: &str| m.known_to.iter().any(|(s, who)| s == sid && who == to);
                m.sessions.iter().any(|s| s == sid) && by.iter().any(|&who| known(who) && !(matches!(who, TYPED | PASTED) && known(GUARDED)))
            }),
        }
    }

    /// Put back the values of the placeholders in `scope`; known placeholders outside it stay as text, and so does
    /// placeholder-shaped text that holdback never issued. `json_escaped` when the text sits inside a JSON string
    /// literal. Also returns how many known placeholders it left as text.
    pub fn restore(&self, text: &str, json_escaped: bool, scope: &Scope) -> (String, usize) {
        if !text.contains('_') {
            return (text.to_string(), 0);
        }
        let (mut out, mut last, mut kept) = (String::with_capacity(text.len()), 0, 0);
        for m in PLACEHOLDER.find_iter(text).flatten() {
            out.push_str(&text[last..m.start()]);
            let found = m.as_str();
            let key = bracketed(found);
            match self.to_val.get(&key) {
                Some(v) if self.in_scope(&key, scope) => {
                    if json_escaped {
                        let quoted = serde_json::to_string(v).unwrap();
                        out.push_str(&quoted[1..quoted.len() - 1]);
                    } else {
                        out.push_str(v);
                    }
                }
                Some(_) => {
                    kept += 1;
                    out.push_str(found);
                }
                None => out.push_str(found),
            }
            last = m.end();
        }
        out.push_str(&text[last..]);
        (out, kept)
    }

    /// The known placeholders in `text` that `session` may not restore: holdback did not hand them to it, and no
    /// tool output in the session held them as text. A tool call that holds one is denied.
    pub fn foreign(&self, text: &str, session: Option<&str>) -> Vec<String> {
        if !text.contains('_') {
            return vec![];
        }
        let seen = session.and_then(|s| self.text_seen.get(s));
        PLACEHOLDER
            .find_iter(text)
            .flatten()
            .map(|m| bracketed(m.as_str()))
            .filter(|key| self.to_val.contains_key(key) && !self.in_scope(key, &Scope::Session(session)) && !seen.is_some_and(|s| s.contains(key)))
            .collect()
    }
}

/// A placeholder as the map keys it, with its brackets, also when a model wrote it without them.
fn bracketed(found: &str) -> String {
    if found.starts_with('[') { found.to_string() } else { format!("[{found}]") }
}

/// The shape of a text: a for a lowercase letter, A for an uppercase one, 9 for a digit, 文 for any other
/// letter, and x for remaining symbols. Only ASCII punctuation and whitespace keep their shape.
pub fn shape(text: &str) -> String {
    let one = |c: char| match c {
        'a'..='z' => 'a',
        'A'..='Z' => 'A',
        _ if c.is_numeric() => '9',
        _ if c.is_alphabetic() => '文',
        _ if c.is_ascii_punctuation() || c.is_ascii_whitespace() => c,
        _ if c.is_whitespace() => ' ',
        _ => 'x',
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

/// Whether `start..end` is not a part of a longer ASCII word, as "user1" is of "user12".
fn stands_alone(text: &str, start: usize, end: usize) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let value = &text[start..end];
    !(word(value.chars().next()) && word(text[..start].chars().next_back()) || word(value.chars().next_back()) && word(text[end..].chars().next()))
}

/// Where `value` occurs in `text` without being part of a longer ASCII word.
fn whole_matches(text: &str, value: &str) -> Vec<usize> {
    memmem::find_iter(text.as_bytes(), value.as_bytes()).filter(|&i| stands_alone(text, i, i + value.len())).collect()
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

    /// Restores what is ready of `piece` within `scope`, adding the known placeholders it left as text to `kept`.
    pub fn feed(&mut self, piece: &str, vault: &Vault, scope: &Scope, kept: &mut usize) -> String {
        self.buf.push_str(piece);
        let cut = TAIL.find(&self.buf).ok().flatten().map(|m| m.start()).unwrap_or(self.buf.len());
        let ready: String = self.buf.drain(..cut).collect();
        let (out, n) = vault.restore(&ready, self.json_escaped, scope);
        *kept += n;
        out
    }

    pub fn flush(&mut self, vault: &Vault, scope: &Scope, kept: &mut usize) -> String {
        let ready = std::mem::take(&mut self.buf);
        let (out, n) = vault.restore(&ready, self.json_escaped, scope);
        *kept += n;
        out
    }
}

fn write_store(path: &Path, counter: usize, values: &HashMap<String, String>, meta: &serde_json::Map<String, Value>, typed: &HashMap<String, Typed>) -> Result<()> {
    let mut payload = if meta.is_empty() { json!({"counter": counter, "values": values}) } else { json!({"counter": counter, "values": values, "meta": meta}) };
    if !typed.is_empty() {
        payload["typed"] = typed.iter().map(|(session, typed)| (session.clone(), json!({"used": typed.used, "values": typed.values}))).collect();
    }
    write_private(path, payload.to_string().as_bytes())
}

/// Creates `dir` and its missing parents with mode 0700. A folder that exists keeps its mode.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Writes `bytes` to `path` whole and readable only by the user: a file created with mode 0600 in the same folder,
/// then renamed over the old one. Creates the folder with mode 0700 when it is missing. When `path` is a symbolic
/// link, such as a `lists.json` kept in a dotfiles repository, the file goes beside the link's target and replaces
/// the target, so the link stays a link.
pub fn write_private(path: &Path, mut bytes: &[u8]) -> Result<()> {
    replace_with_private(path, &mut bytes)
}

fn replace_with_private(path: &Path, input: &mut impl io::Read) -> Result<()> {
    let path = &link_target(path)?;
    let dir = path.parent().unwrap_or(Path::new(""));
    private_dir(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let name = path.file_name().context("a file name")?.to_string_lossy();
    let part = dir.join(format!(".{name}.{}.part", std::process::id()));
    let _ = std::fs::remove_file(&part);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&part).and_then(|mut file| io::copy(input, &mut file)).and_then(|_| std::fs::rename(&part, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written.with_context(|| format!("could not write {}", path.display()))
}

/// The file that `path` names once its symbolic links are followed, which need not exist yet; `path` itself when it
/// is not a link.
fn link_target(path: &Path) -> Result<PathBuf> {
    let mut path = path.to_path_buf();
    // as many links as the kernel follows before it gives up
    for _ in 0..40 {
        let Ok(to) = std::fs::read_link(&path) else { return Ok(path) };
        path = path.parent().unwrap_or(Path::new("")).join(to);
    }
    bail!("{} is a loop of symbolic links", path.display())
}

fn needs_tightening(file: &File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(file.metadata()?.permissions().mode() & 0o077 != 0)
    }
    #[cfg(not(unix))]
    { let _ = file; Ok(false) }
}

fn tighten(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    if needs_tightening(file)? {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

// Appending to a formerly shared inode would let existing readers see new sightings.
fn secure_sightings(path: &Path) -> Result<()> {
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => bail!("sightings.log must be a regular file"),
        Ok(_) => {
            let mut file = File::open(path)?;
            if needs_tightening(&file)? {
                replace_with_private(path, &mut file)?;
            }
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub fn read_private(path: &Path) -> io::Result<String> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::new(ErrorKind::InvalidData, "expected a regular file"));
    }
    let mut file = File::open(path)?;
    tighten(&file)?;
    io::read_to_string(&mut file)
}

fn optional_private(path: &Path) -> io::Result<Option<String>> {
    match read_private(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound && path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn lock_file(path: &Path) -> Result<File> {
    private_dir(path.parent().context("lock file needs a parent directory")?)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    anyhow::ensure!(meta.is_file(), "expected a regular lock file");
    #[cfg(unix)]
    anyhow::ensure!(std::os::unix::fs::MetadataExt::nlink(&meta) == 1, "expected a dedicated lock file");
    tighten(&file)?;
    Ok(file)
}

/// Keep the lock file in place. Closing the handle releases the kernel lock, even on an unclean exit.
pub fn lock_state(dir: &Path) -> Result<File> {
    let file = lock_file(&dir.join("state.lock")).context("could not open state directory lock")?;
    file.try_lock().context("could not lock state directory; another holdback process may be using it")?;
    Ok(file)
}

/// Only a held kernel lock makes its recorded port current. An old lock file survives a restart.
pub fn state_serves(dir: &Path, port: u16) -> bool {
    let Ok(mut file) = lock_file(&dir.join("state.lock")) else { return false };
    matches!(file.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock))
        && io::read_to_string(&mut file).is_ok_and(|owner| owner == port.to_string())
}

/// Creates `path` as a new, empty file that only the user can read, for a log. Creates the folder with mode 0700
/// when it is missing. A file of the same name is replaced, so that a handle on it reads nothing that follows.
pub fn create_private(path: &Path) -> Result<std::fs::File> {
    let dir = path.parent().unwrap_or(Path::new(""));
    private_dir(dir).with_context(|| format!("could not create {}", dir.display()))?;
    if let Err(e) = std::fs::remove_file(path) && e.kind() != ErrorKind::NotFound {
        return Err(e.into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path).with_context(|| format!("could not create {}", path.display()))?;
    tighten(&file)?;
    Ok(file)
}

pub fn read_lists(path: &Path) -> Result<Value> {
    parse_lists(optional_private(path).context("could not read lists.json")?.as_deref())
}

fn parse_lists(text: Option<&str>) -> Result<Value> {
    let Some(text) = text else { return Ok(json!({})) };
    let invalid = || anyhow::anyhow!("invalid lists.json: expected an object with string lists");
    let file = crate::checked_json::parse(text.as_bytes()).map_err(|_| invalid())?;
    if !file.is_object()
        || ["keep", "replace", "keep_kinds"].iter().any(|key| file.get(key).is_some_and(|items| !items.as_array().is_some_and(|a| a.iter().all(Value::is_string))))
        || list_items(&file, "keep_kinds").any(|kind| !KINDS.contains(&kind))
    {
        return Err(invalid());
    }
    Ok(file)
}

fn list_items<'a>(file: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    file[key].as_array().into_iter().flatten().filter_map(Value::as_str)
}

/// The kinds that the lists file lets through, for `holdback doctor`.
pub fn kinds_kept(lists: &Value) -> Vec<&str> {
    list_items(lists, "keep_kinds").collect()
}

/// Changes the lists file with `edit`. Renaming the policy replaces its inode, so edits are serialized on a separate,
/// stable file beside the target.
fn edit_lists(path: &Path, edit: impl FnOnce(&mut Value)) -> Result<Value> {
    let lock = lock_file(&link_target(path)?.with_file_name("lists.lock"))?;
    lock.lock().context("could not lock lists.json for editing")?;
    let mut file = read_lists(path)?;
    edit(&mut file);
    write_private(path, serde_json::to_string_pretty(&file)?.as_bytes())?;
    Ok(file)
}

/// `holdback keep` and `holdback replace`: adds `values` to `list` ("keep" or "replace") in the lists file and takes
/// them off the other list. With no list they come off both. Writes the file only when there are values, and returns
/// both lists.
pub fn correct(path: &Path, list: &str, values: &[String]) -> Result<Value> {
    let edit = |file: &mut Value| {
        for key in ["keep", "replace"] {
            let mut items: Vec<String> = list_items(file, key).map(str::to_owned).filter(|v| !values.contains(v)).collect();
            if key == list {
                items.extend(values.iter().cloned());
            }
            file[key] = json!(items);
        }
    };
    if values.is_empty() {
        let mut file = read_lists(path)?;
        edit(&mut file);
        return Ok(file);
    }
    edit_lists(path, edit)
}

/// Lets every value of these `kinds` through to the agents, or keeps them here again. The user's own `replace` list
/// is stronger.
pub fn keep_kinds(path: &Path, kinds: &[&str], through: bool) -> Result<()> {
    edit_lists(path, |file| {
        let mut left: Vec<String> = list_items(file, "keep_kinds").filter(|k| !kinds.contains(k)).map(str::to_owned).collect();
        if through {
            left.extend(kinds.iter().map(|k| k.to_string()));
        }
        file["keep_kinds"] = json!(left);
    })?;
    Ok(())
}

/// The values that a saved map gave to the hook session `session`, by placeholder.
pub fn saved_in(saved: &Value, session: &str) -> HashMap<String, String> {
    let given = |ph: &str| saved["meta"][ph]["sessions"].as_array().is_some_and(|s| s.iter().any(|s| s == session));
    saved["values"].as_object().into_iter().flatten().filter(|(ph, _)| given(ph)).filter_map(|(ph, v)| Some((ph.clone(), v.as_str()?.to_string()))).collect()
}

/// Prune `store` offline (without loading the neural model) when no local proxy is running. A map from holdback 0.6
/// is read as `EntryMeta::read` says: the entries that proxy requests added count as removed, and the file is
/// written in today's form.
pub fn prune_file(store: &Path, lists: &Path, older_than_days: Option<u64>, include_retired: bool, dry_run: bool) -> Result<(usize, usize)> {
    if !store.exists() {
        return Ok((0, 0));
    }
    let saved: Value = serde_json::from_str(&read_private(store)?)?;
    let lists_val = read_lists(lists)?;
    let list_set = |k: &str| -> HashSet<String> { list_items(&lists_val, k).map(str::to_owned).collect() };
    let (keep, replace) = (list_set("keep"), list_set("replace"));
    let counter = saved["counter"].as_u64().unwrap_or(0) as usize;
    let cutoff = older_than_days.map(|days| now_secs().saturating_sub(days.saturating_mul(86_400)));
    let fallback_age = std::fs::metadata(store).ok().and_then(|m| m.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())).unwrap_or(0);
    let meta_in = saved["meta"].as_object();
    let mut kept_vals: HashMap<String, String> = HashMap::new();
    let mut kept_meta = serde_json::Map::new();
    let mut removed = 0usize;
    let mut upgrade = Upgrade::default();
    for (ph, val) in saved["values"].as_object().into_iter().flatten() {
        let Some(v) = val.as_str() else { continue };
        let Some(meta) = EntryMeta::read(meta_in.and_then(|m| m.get(ph)), &mut upgrade) else { continue };
        let label = placeholder_label(ph);
        let retired = refine(v, &[Span { start: 0, end: v.len(), label }]).is_empty();
        let ts = Some(meta.used.max(meta.created)).filter(|&t| t > 0).unwrap_or(fallback_age);
        let drop_it = !replace.contains(v)
            && ((include_retired && (retired || keep.contains(v) || meta.sessions.is_empty())) || cutoff.is_some_and(|cut| ts <= cut));
        if drop_it {
            removed += 1;
        } else {
            kept_vals.insert(ph.clone(), v.to_string());
            kept_meta.insert(ph.clone(), meta.to_json());
        }
    }
    removed += upgrade.removed;
    let mut typed = Typed::read(&saved);
    let (sessions, (old, recent)) = (typed.len(), Typed::count(&typed, cutoff));
    typed.retain(|_, t| cutoff.is_none_or(|cut| t.used > cut));
    if !dry_run && (removed > 0 || upgrade.any() || typed.len() < sessions) {
        write_store(store, counter, &kept_vals, &kept_meta, &typed)?;
    }
    Ok((removed + old, kept_vals.len() + recent))
}

/// What `holdback doctor` reports about a saved map, counts only.
pub struct SavedCounts {
    /// entries that stay after the upgrade rules
    pub values: usize,
    /// distinct hook sessions they restore in
    pub sessions: usize,
    /// entries that restore in no session
    pub nowhere: usize,
    /// how a map from holdback 0.6 reads now; all zero for a current map
    pub upgrade: Upgrade,
}

pub fn saved_counts(saved: &Value) -> SavedCounts {
    let mut upgrade = Upgrade::default();
    let meta = saved["meta"].as_object();
    let (mut values, mut nowhere, mut sessions) = (0, 0, HashSet::new());
    for (ph, value) in saved["values"].as_object().into_iter().flatten() {
        if !value.is_string() {
            continue;
        }
        let Some(m) = EntryMeta::read(meta.and_then(|m| m.get(ph)), &mut upgrade) else { continue };
        values += 1;
        nowhere += m.sessions.is_empty() as usize;
        sessions.extend(m.sessions);
    }
    SavedCounts { values, sessions: sessions.len(), nowhere, upgrade }
}

/// Clear every saved placeholder from `store` offline while keeping `counter` monotonic.
pub fn reset_file(store: &Path) -> Result<usize> {
    if !store.exists() {
        return Ok(0);
    }
    let saved: Value = serde_json::from_str(&read_private(store)?)?;
    let counter = saved["counter"].as_u64().unwrap_or(0) as usize;
    let removed = saved["values"].as_object().map_or(0, |m| m.len()) + Typed::count(&Typed::read(&saved), None).1;
    write_store(store, counter, &HashMap::new(), &serde_json::Map::new(), &HashMap::new())?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::{HookDelivery, PLACEHOLDER, Scope, StreamRestorer, Vault};
    use crate::detect::Span;
    use crate::models::DISTILLED;
    use crate::odd::{Odd, quoted};
    use serde_json::{Value, json};
    use std::collections::{HashMap, HashSet};

    /// Restores every placeholder the map holds, as a reply to a request that held them all would.
    fn restore_all(vault: &Vault, text: &str) -> String {
        let all: HashSet<String> = vault.to_val.keys().cloned().collect();
        vault.restore(text, false, &Scope::Request(&all)).0
    }

    /// What the user typed is saved for resumed sessions, goes with old entries, and counts as they do.
    #[test]
    fn pruning_counts_what_the_user_typed() {
        let dir = std::env::temp_dir().join(format!("holdback-prune-typed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (store, lists) = (dir.join("values.json"), dir.join("lists.json"));
        let now = super::now_secs();
        let saved = json!({"counter": 5, "values": {}, "typed": {"old": {"used": 1_000, "values": ["maya@example.org", "Maya Okafor"]}, "new": {"used": now, "values": ["omar@example.org"]}}});
        for live in [false, true] {
            std::fs::write(&store, saved.to_string()).unwrap();
            let prune = |dry_run: bool| {
                if !live {
                    return super::prune_file(&store, &lists, Some(30), false, dry_run).unwrap();
                }
                let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &store).unwrap();
                vault.prune(Some(30), false, dry_run).unwrap()
            };
            assert_eq!(prune(true), (2, 1), "live: {live}");
            assert!(std::fs::read_to_string(&store).unwrap().contains("maya@example.org"));
            assert_eq!(prune(false), (2, 1));
            let left = std::fs::read_to_string(&store).unwrap();
            assert!(!left.contains("maya@example.org") && left.contains("omar@example.org"), "{left}");
        }
        assert_eq!(super::reset_file(&store).unwrap(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What the rules make of any places in `text` that a detector could name.
    fn any_spans(odd: &mut Odd, text: &str) -> Vec<Span> {
        const LABELS: &[&str] = &["private_person", "private_email", "private_phone", "private_address", "private_url", "private_date", "account_number", "secret"];
        let mut cuts: Vec<usize> = (0..2 * odd.draw(5)).map(|_| odd.place(text)).collect();
        cuts.sort_unstable();
        let found: Vec<Span> = cuts.chunks(2).filter(|c| c[0] < c[1]).map(|c| Span { start: c[0], end: c[1], label: LABELS[odd.draw(LABELS.len())].into() }).collect();
        crate::precision::refine_with(text, &found, crate::precision::TextRules::of(text))
    }

    /// The tests of the rules hold what the rules look for.
    fn any_texts() -> Vec<String> {
        let mut texts = quoted(concat!(include_str!("precision.rs"), include_str!("vault.rs"), include_str!("testdata/unchanged.json")), true);
        texts.retain(|t| !PLACEHOLDER.is_match(t).unwrap());
        texts
    }

    /// Whatever the user types or pastes in hook mode, and however a tool says it again, the placeholders stand for just that.
    #[test]
    fn any_words_of_the_user_come_back_as_they_were() {
        let (mut vault, texts) = (Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), any_texts());
        let (mut open, mut again) = (0, 0);
        for n in 1..=20_000 {
            let mut odd = Odd::new(n);
            let (text, session) = (odd.text(&texts), format!("s{}", n / 20));
            let spans = any_spans(&mut odd, &text);
            vault.remember(&text, spans.clone());
            if odd.draw(3) > 0 { vault.type_in(&text, &session).unwrap() } else { vault.paste_in(&text, &session) }
            let mut wrote = HashSet::new();
            let sent = vault.redact_proxy(&text, &session, None, None, true, &mut wrote).unwrap();
            open += usize::from(wrote.is_empty() && !spans.is_empty());
            vault.grant(&session, wrote).unwrap();
            assert_eq!(vault.restore(&sent, false, &Scope::Session(Some(&session))).0, text, "case {n}");

            let answer = [odd.text(&texts), text.clone()][..1 + odd.draw(2)].join(["\n", ": ", ""][odd.draw(3)]);
            let spans = any_spans(&mut odd, &answer);
            vault.remember(&answer, spans.clone());
            vault.expect(&json!({"text": [text]}), std::slice::from_ref(&answer), &session, odd.draw(2) == 0);
            let mut delivery = HookDelivery::from("mcp__crm".into());
            let shown = vault.redact_hook(&answer, Some(&session), &mut delivery).unwrap();
            again += usize::from(delivery.written.len() > spans.len());
            vault.deliver(Some(&session), delivery).unwrap();
            assert_eq!(vault.restore(&shown, false, &Scope::Session(Some(&session))).0, answer, "case {n}");
        }
        assert!(open > 1_000 && again > 1_000, "{open} went out as typed, {again} times a tool said something again");
    }

    /// Whatever the detector says about whatever text, the rules answer, and the text comes back as it was: whole, inside a
    /// JSON string and in pieces.
    #[test]
    fn any_text_comes_back_as_it_was() {
        let (mut vault, texts) = (Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap()), any_texts());
        let mut replaced = 0;
        for n in 1..=20_000 {
            let mut odd = Odd::new(n);
            let text = odd.text(&texts);
            let spans = any_spans(&mut odd, &text);
            assert!(spans.iter().all(|s| s.start < s.end && text.get(s.start..s.end).is_some()) && spans.windows(2).all(|w| w[0].end <= w[1].start), "case {n}");
            vault.remember(&text, spans);
            let (session, mut wrote) = (format!("s{}", n / 40), HashSet::new());
            let sent = vault.redact_proxy(&text, &session, Some("test"), None, true, &mut wrote).unwrap();
            let scope = Scope::Request(&wrote);
            assert_eq!(vault.restore(&sent, false, &scope).0, text, "case {n}");
            assert_eq!(vault.restore(&json!(sent).to_string(), true, &scope).0, json!(text).to_string(), "case {n}");
            let (mut pieces, mut back) = (StreamRestorer::default(), String::new());
            let mut rest = sent.as_str();
            while let Some(c) = rest.char_indices().map(|(i, c)| i + c.len_utf8()).nth(n as usize % 7) {
                back += &pieces.feed(&rest[..c], &vault, &scope, &mut 0);
                rest = &rest[c..];
            }
            back += &pieces.feed(rest, &vault, &scope, &mut 0);
            assert_eq!(back + &pieces.flush(&vault, &scope, &mut 0), text, "case {n}");
            replaced += wrote.len();
        }
        assert!(replaced > 20_000, "only {replaced} values were replaced");
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("holdback-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn invalid_lists_fail_closed_and_recover() {
        let dir = scratch("policy");
        let lists = dir.join("lists.json");
        let store = dir.join("values.json");
        let open = || Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &store);
        let mut vault = open().unwrap();
        let item = "cerulean-bench-item".to_string();
        super::correct(&lists, "replace", std::slice::from_ref(&item)).unwrap();
        vault.refresh().unwrap();
        for invalid in ["{", "null", "[]", r#"{"keep":"broken"}"#, r#"{"replace":[1]}"#, r#"{"replace":[],"replace":[]}"#] {
            std::fs::write(&lists, invalid).unwrap();
            assert!(open().is_err());
            assert!(vault.refresh().is_err());
            assert!(vault.lists.replace.contains(&item));
            for action in ["keep", "replace"] {
                assert!(super::correct(&lists, action, &["other".into()]).is_err());
                assert_eq!(std::fs::read_to_string(&lists).unwrap(), invalid);
            }
        }
        std::fs::write(&lists, json!({"keep":[item]}).to_string()).unwrap();
        vault.refresh().unwrap();
        assert!(vault.lists.keep.contains(&item) && vault.lists.replace.is_empty());
        std::fs::remove_file(&lists).unwrap();
        vault.refresh().unwrap();
        assert!(vault.lists.keep.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn importing_preserves_live_bindings_and_their_session_grants() {
        let dir = scratch("live-bindings");
        let store = dir.join("values.json");
        let mut v = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let ph = v.placeholder_in("current@example.invalid", "private_email", Some("current")).unwrap();
        v.hand_out(&ph, "current");
        let other = "[PRIVATE_EMAIL_1800]";
        std::fs::write(&store, json!({"counter":1799,"values":{&ph:"earlier@example.invalid",other:"saved@example.invalid"},
            "meta":{&ph:{"sessions":["earlier"]},other:{"sessions":["earlier"]}}}).to_string()).unwrap();
        v.keep_in(store).unwrap();
        assert_eq!(v.restore(&ph, false, &Scope::Session(Some("current"))).0, "current@example.invalid");
        assert_eq!(v.restore(&ph, false, &Scope::Session(Some("earlier"))).0, ph);
        assert!(!v.to_ph.contains_key("earlier@example.invalid"));
        assert_eq!(v.restore(other, false, &Scope::Session(Some("earlier"))).0, "saved@example.invalid");
        assert_ne!(v.placeholder_in("next@example.invalid", "private_email", None).unwrap(), other);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn masked_shapes_classify_unicode_numbers_and_symbols() {
        assert_eq!(super::shape("Abç９٣Ⅷ🔷+! ☃"), "Aa文999x+! x");
    }

    #[test]
    fn state_lock_follows_directory_lifetime_of_the_owner() {
        let dir = scratch("state-owner");
        let owner = super::lock_state(&dir).unwrap();
        assert!(super::lock_state(&dir).is_err());
        assert!(super::lock_state(&dir.join("other")).is_ok());
        drop(owner);
        // A program that another test starts right now shares the open file until it runs.
        assert!((0..200).any(|_| super::lock_state(&dir).is_ok() || { std::thread::sleep(std::time::Duration::from_millis(10)); false }));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// G13: the saved map, the lists file and `sightings.log` are readable only by the user, and so are the folders
    /// that holdback creates for them. A file that an earlier release left readable by other users is made private
    /// when holdback opens it; a folder that exists keeps its mode.
    #[cfg(unix)]
    #[test]
    fn saved_files_only_the_user_can_read() {
        use crate::hooks::tests::{EMAIL, PERSON};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let detector = || DISTILLED.open(&DISTILLED.dir()).unwrap();
        let text = format!("Contact {PERSON} at {EMAIL}");
        let root = scratch("private-files");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Files that an earlier release wrote with the default mode, in a folder that exists.
        let (store, lists, sightings) = (root.join("values.json"), root.join("lists.json"), root.join("sightings.log"));
        for (path, content) in [(&store, r#"{"counter": 1200, "values": {}}"#), (&lists, r#"{"keep": [], "replace": []}"#), (&sightings, "old record\n")] {
            std::fs::write(path, content).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let old_inode = std::fs::metadata(&sightings).unwrap().ino();
        let mut vault = Vault::open(detector(), lists.clone(), &store).unwrap();
        assert_ne!(old_inode, std::fs::metadata(&sightings).unwrap().ino());
        assert_eq!(std::fs::read_to_string(&sightings).unwrap(), "old record\n");
        assert_eq!([mode(&store), mode(&lists), mode(&sightings)], [0o600; 3], "opening left a file readable by others");
        vault.redact_in(&text, Some("sess-1")).unwrap();
        vault.save().unwrap();
        assert_eq!([mode(&store), mode(&sightings)], [0o600; 2]);
        assert!(std::fs::read_to_string(&store).unwrap().contains(EMAIL), "the saved map lost a value");
        assert!(std::fs::read_to_string(&sightings).unwrap().lines().count() > 1, "no sighting was logged");
        assert_eq!(mode(&root), 0o755, "holdback changed the mode of a folder it did not create");

        // A first start, before either folder exists.
        let (state, config) = (root.join("state/holdback"), root.join("config/holdback"));
        let mut vault = Vault::new(detector());
        vault.keep_in(state.join("values.json")).unwrap();
        vault.redact_in(&text, Some("sess-1")).unwrap();
        vault.save().unwrap();
        super::correct(&config.join("lists.json"), "keep", &["build-cache".to_string()]).unwrap();
        for dir in [root.join("state"), state.clone(), root.join("config"), config.clone()] {
            assert_eq!(mode(&dir), 0o700, "{}", dir.display());
        }
        for file in [state.join("values.json"), state.join("sightings.log"), config.join("lists.json")] {
            assert_eq!(mode(&file), 0o600, "{}", file.display());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The log of a `holdback serve` that holdback starts is a new file that only the user can read, in folders that
    /// holdback creates with mode 0700. A log left from an earlier start that others can read is replaced, and a
    /// handle still open on it reads nothing of the new one.
    #[cfg(unix)]
    #[test]
    fn a_server_log_only_the_user_can_read() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let root = scratch("server-log");
        let log = root.join("state/holdback/holdback.log");
        drop(super::create_private(&log).unwrap());
        assert_eq!([mode(&root.join("state")), mode(&root.join("state/holdback")), mode(&log)], [0o700, 0o700, 0o600]);

        std::fs::write(&log, "earlier start\n").unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
        let earlier = std::fs::File::open(&log).unwrap();
        let mut file = super::create_private(&log).unwrap();
        std::io::Write::write_all(&mut file, b"this start\n").unwrap();
        assert_eq!(mode(&log), 0o600);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "this start\n");
        assert_ne!(earlier.metadata().unwrap().ino(), std::fs::metadata(&log).unwrap().ino(), "the earlier handle reads on");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A saved file that is a symbolic link, such as a `lists.json` kept in a dotfiles repository, stays a link when
    /// holdback writes it, and its target gets the content with mode 0600: through an absolute link to a file that
    /// exists and through a relative link to one that does not yet.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_saved_file_stays_a_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = scratch("linked-files");
        let (dotfiles, config) = (root.join("dotfiles"), root.join("config"));
        for dir in [&dotfiles, &config] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(dotfiles.join("lists.json"), r#"{"keep": [], "replace": []}"#).unwrap();
        symlink(dotfiles.join("lists.json"), config.join("lists.json")).unwrap();
        symlink("../dotfiles/values.json", config.join("values.json")).unwrap();

        super::correct(&config.join("lists.json"), "keep", &["build-cache".to_string()]).unwrap();
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), config.join("lists.json"), &config.join("values.json")).unwrap();
        vault.keep_in(config.join("values.json")).unwrap();
        super::write_private(&config.join("values.json"), br#"{"counter": 1200, "values": {}}"#).unwrap();
        for name in ["lists.json", "values.json"] {
            assert!(config.join(name).symlink_metadata().unwrap().file_type().is_symlink(), "{name} is no longer a link");
            assert_eq!(std::fs::metadata(dotfiles.join(name)).unwrap().permissions().mode() & 0o777, 0o600, "{name}");
        }
        assert!(std::fs::read_to_string(dotfiles.join("lists.json")).unwrap().contains("build-cache"));
        assert!(std::fs::read_to_string(dotfiles.join("values.json")).unwrap().contains("1200"));
        assert!(dotfiles.join("lists.lock").is_file());
        assert_eq!([std::fs::read_dir(&dotfiles).unwrap().count(), std::fs::read_dir(&config).unwrap().count()], [3, 2], "a part file was left");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A conversation in progress keeps the strings that holdback sent for its history while other conversations
    /// fill the cache, so a resent turn stays byte-identical for the provider's prompt cache, also after the
    /// conversation learned a value that a fresh redaction of that turn would replace.
    #[test]
    fn an_open_conversation_keeps_its_history_while_others_fill_the_cache() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        vault.spread = super::Spread::All;
        let turn = "Notes for the cobalt release";
        let mut wrote = HashSet::new();
        let sent = vault.redact_proxy(turn, "open", Some("test"), Some("m0"), true, &mut wrote).unwrap();
        vault.placeholder_in("cobalt", "private_value", Some("open")).unwrap(); // a later turn of the conversation learns it
        assert_ne!(vault.redact_proxy(turn, "open", Some("test"), None, true, &mut wrote).unwrap(), sent, "a fresh redaction sends the same bytes");
        for i in 0..super::CACHE_LIMIT + super::CACHE_LIMIT / 4 {
            let (session, slot) = (format!("other-{}", i / 100), format!("m{}", i % 100));
            vault.redact_proxy(&format!("Other conversation, turn {}", i % 100), &session, Some("test"), Some(&slot), true, &mut HashSet::new()).unwrap();
            if i % 100 == 99 {
                assert_eq!(vault.redact_proxy(turn, "open", Some("test"), Some("m0"), true, &mut wrote).unwrap(), sent, "resent after {} other strings", i + 1);
            }
        }
        assert!(vault.history_cache.len() <= super::CACHE_LIMIT);
    }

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
        assert_eq!(restore_all(&vault, &old),"Project Nightjar");
        assert_eq!(vault.redact_in("Deploy Project Nightjar tonight.", None).unwrap(), format!("Deploy {old} tonight."));
        let cases = [
            ("Deploy Project Nightjar tonight.", "Deploy  tonight."), // the detector finds "Nightjar"
            ("Ask Dana Whitfield from accounting.", "Ask ."),         // and here "Dana Whitfield"
            ("Reviewed by Dana Whitfield.", "Reviewed by ."),
        ];
        for (text, rest) in cases {
            let redacted = vault.redact_in(text, None).unwrap();
            assert_eq!(PLACEHOLDER.replace_all(&redacted, ""), rest, "{redacted}");
            assert_eq!(restore_all(&vault, &redacted), text);
        }
        // a listed value inside what the detector found keeps the detector's placeholder
        assert!(vault.redact_in("Reviewed by Dana Whitfield.", None).unwrap().starts_with("Reviewed by [PRIVATE_PERSON_"));
    }

    #[test]
    fn preclassified_text_and_tool_values_follow_the_current_lists() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let text = "Send fixture to branch7@example.test.";
        let mut worker = vault.worker().unwrap();
        let spans = Vault::classify(&mut worker, &[text]).unwrap().remove(0);
        assert!(spans.iter().any(|span| &text[span.start..span.end] == "branch7@example.test"));
        vault.remember(text, spans);
        assert!(vault.classified(text));
        assert_eq!(vault.distinct_values(), 0);
        vault.lists.keep.insert("branch7@example.test".into());
        vault.lists.replace.insert("fixture".into());
        let mut wrote = HashSet::new();
        let out = vault.redact_proxy(text, "test", Some("up"), None, false, &mut wrote).unwrap();
        assert_eq!(PLACEHOLDER.replace_all(&out, ""), "Send  to branch7@example.test.");
        assert_eq!(restore_all(&vault, &out), text);
        assert_eq!(wrote.len(), 1);
        assert_eq!(vault.redact_credential("branch7@example.test", "test", false, &mut wrote).unwrap(), "branch7@example.test");
        assert!(wrote.contains(&vault.redact_credential("fixture", "test", false, &mut HashSet::new()).unwrap()));
        assert!(!vault.classified("fixture"));
    }

    #[test]
    fn counts_each_applied_replacement_in_status_and_review() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        vault.spread = super::Spread::All;
        vault.lists.replace.insert("Project Nightjar".into());
        vault.placeholder_in("cargo", "private_value", None).unwrap(); // already in the map when this session starts
        vault.placeholder_in("unused-canary-item", "private_value", None).unwrap();
        assert!(vault.review().is_empty());

        let text = "Deploy Project Nightjar with cargo. Email dev@example.com.";
        for _ in 0..2 {
            let redacted = vault.redact_in(text, None).unwrap();
            assert_eq!(restore_all(&vault, &redacted), text);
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

    #[test]
    fn complete_known_secret_beats_fragments_only_in_its_session() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let value = "demo-token-83";
        let text = format!("log {value}.");
        let ph = vault.redact_credential(value, "one", false, &mut HashSet::new()).unwrap();
        let part = |start, end| crate::detect::Span { start, end, label: "private_person".into() };
        let fragments = || vec![part(4, 8), part(15, 17)];
        let found = vault.replace_spans(&text, fragments(), Some("one"), false).unwrap();
        assert_eq!(found, vec![(4, 17, ph.clone())]);
        assert_eq!(vault.distinct_values(), 1, "partial detections must not become known values");
        assert_eq!(vault.seen[value].detected, 1, "a propagated value is not a fresh detection");
        let exact = vault.replace_spans(&text, vec![part(4, 17)], Some("one"), false).unwrap();
        assert_eq!(exact, found);
        assert_eq!(vault.seen[value].detected, 2);
        let wider = vault.replace_spans(&text, vec![part(0, 17)], Some("one"), false).unwrap();
        assert_eq!(&text[wider[0].0..wider[0].1], "log demo-token-83");
        let other = vault.replace_spans(&text, fragments(), Some("two"), false).unwrap();
        assert_eq!(other.len(), 2);
        assert!(other.iter().all(|(_, _, p)| *p != ph));
        vault.lists.keep.insert(value.into());
        assert_eq!(vault.replace_spans(&text, fragments(), Some("one"), false).unwrap(), other);
    }

    #[test]
    fn ambiguous_spread_needs_distinct_texts_in_the_same_session() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let value = "Bench";
        let seed = "Contact: Bench. The owner is Bench.";
        let other = "Author: Bench";
        let plain = "Select mode Bench to retry.";
        vault.count(seed).unwrap();
        assert!(!vault.redact_in(seed, Some("one")).unwrap().contains(value));
        assert_eq!(vault.redact_in(plain, Some("one")).unwrap(), plain);
        vault.cache.clear();
        vault.redact_in(seed, Some("one")).unwrap();
        assert_eq!(vault.redact_in(plain, Some("one")).unwrap(), plain);
        vault.redact_in(other, Some("two")).unwrap();
        assert_eq!(vault.redact_in(plain, Some("one")).unwrap(), plain);
        assert_eq!(vault.redact_in(plain, Some("two")).unwrap(), plain);
        vault.redact_in(other, Some("one")).unwrap();
        assert!(!vault.redact_in(plain, Some("one")).unwrap().contains(value));
    }

    /// Values learned in one hook session spread only inside that session (and survive a restart for it). Legacy
    /// v1 entries do not spread and restore in no session, and plain `prune` removes them.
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
        // a legacy v1 entry restores in no session and does not spread into session A
        let legacy = format!("[SECRET_{}]", 499);
        assert_eq!(vault.restore(&legacy, false, &Scope::Session(Some("sess-a"))), (legacy.clone(), 1));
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
        assert_eq!(reloaded.restore(&in_a, false, &Scope::Session(Some("sess-a"))).0, "reusing QuietLanternSignal later");
        assert!(!reloaded.redact_in("reusing QuietLanternSignal later", Some("sess-a")).unwrap().contains("QuietLanternSignal"));
        assert!(reloaded.redact_in("reusing QuietLanternSignal later", Some("sess-b")).unwrap().contains("QuietLanternSignal"));

        // plain prune (dry-run then apply) removes "151", which is retired, and the legacy entry, which restores
        // in no session, and keeps the live one
        assert_eq!(reloaded.prune(None, true, true).unwrap(), (2, 1));
        assert_eq!(reloaded.prune(None, true, false).unwrap(), (2, 1));
        assert_eq!(reloaded.distinct_values(), 1);
        // offline prune/reset helpers match
        assert_eq!(super::prune_file(&store, &lists, None, true, true).unwrap(), (0, 1));
        let cleared = super::reset_file(&store).unwrap();
        assert_eq!(cleared, 1);
        let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&store).unwrap()).unwrap();
        assert!(after["values"].as_object().unwrap().is_empty());
        assert!(after["counter"].as_u64().unwrap() >= 501);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_hook_save_grants_no_permission() {
        let dir = scratch("undelivered");
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        // A directory at the save destination makes the atomic rename fail.
        let destination = dir.join("values.json");
        std::fs::create_dir(&destination).unwrap();
        vault.store = Some(destination);
        let mut delivery = super::HookDelivery::default();
        let ph = vault.redact_hook("A contact at orchid@example.invalid", Some("a"), &mut delivery).unwrap();
        assert!(!delivery.written.is_empty());
        assert!(vault.deliver(Some("a"), delivery).is_err());
        assert_eq!(vault.restore(&ph, false, &Scope::Session(Some("a"))).0, ph);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Some models write a placeholder without its brackets, and a stream may cut one anywhere.
    #[test]
    fn restores_placeholders_without_brackets() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        let ph = vault.placeholder_in("the value", "private_person", None).unwrap();
        let bare = ph.trim_matches(['[', ']']);
        let other = format!("not X{bare}, {bare}5 or {bare}_A");
        let mine = HashSet::from([ph.clone()]);
        let scope = Scope::Request(&mine);
        assert_eq!(vault.restore(&format!("{ph} and {bare}, {other}"), false, &scope).0, format!("the value and the value, {other}"));
        let text = format!("Ask {bare}. Then {ph}.");
        for cut in 0..=text.len() {
            let (mut stream, mut kept) = (StreamRestorer::new(false), 0);
            let out = stream.feed(&text[..cut], &vault, &scope, &mut kept) + &stream.feed(&text[cut..], &vault, &scope, &mut kept) + &stream.flush(&vault, &scope, &mut kept);
            assert_eq!((out.as_str(), kept), ("Ask the value. Then the value.", 0), "cut at {cut}");
        }
        // outside the scope both forms stay as they are, and each counts as kept
        let (out, kept) = vault.restore(&text, false, &Scope::Request(&HashSet::new()));
        assert_eq!((out, kept), (text.clone(), 2));
    }

    /// Claude Code sends the login name in the system prompt, which no hook sees. The proxy replaces it there and everywhere.
    #[test]
    fn only_hook_mode_leaves_the_login_name() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        vault.login = Some("mlindqvist".into());
        let text = "cd /Users/mlindqvist/code/app\ncp /Users/hkovacs/notes.txt /Users/mlindqvist/";
        for _ in 0..2 {
            let hooked = vault.redact_in(text, Some("a session")).unwrap();
            assert!(hooked.starts_with("cd /Users/mlindqvist/code/app\n") && hooked.ends_with(" /Users/mlindqvist/") && !hooked.contains("hkovacs"), "{hooked}");
            let sent = vault.redact_proxy(text, "a conversation", Some("anthropic"), None, false, &mut HashSet::new()).unwrap();
            assert!(!sent.contains("mlindqvist") && !sent.contains("hkovacs"), "{sent}");
        }
    }

    /// The saved map keeps the sessions that hook mode handed each placeholder to, so after a restart the
    /// placeholder still restores in its session and in no other.
    #[test]
    fn scope_survives_a_restart() {
        let dir = scratch("scope-restart");
        let (store, lists) = (dir.join("values.json"), dir.join("lists.json"));
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &store).unwrap();
        vault.keep_in(store.clone()).unwrap(); // as the first hook event does
        let text = "API_SECRET=QuietLanternSignal";
        let redacted = vault.redact_in(text, Some("sess-a")).unwrap();
        assert_ne!(redacted, text);
        vault.save().unwrap();
        drop(vault);

        let reloaded = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists, &store).unwrap();
        assert_eq!(reloaded.restore(&redacted, false, &Scope::Session(Some("sess-a"))), (text.to_string(), 0));
        assert!(reloaded.foreign(&redacted, Some("sess-a")).is_empty());
        for other in [Some("sess-b"), None] {
            assert_eq!(reloaded.restore(&redacted, false, &Scope::Session(other)), (redacted.clone(), 1));
            assert_eq!(reloaded.foreign(&redacted, other).len(), 1);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A saved map from holdback 0.6 has no `sessions` lists. At the first start an entry tagged with a hook
    /// session restores in that session, one tagged with a proxy request is removed, and an untagged one restores
    /// in no session until plain `prune` removes it. The file is written in today's form at once.
    #[test]
    fn reads_a_saved_map_from_0_6() {
        let dir = scratch("map-0.6");
        let (store, lists) = (dir.join("values.json"), dir.join("lists.json"));
        let (hook, proxy, untagged) = (format!("[SECRET_{}]", 601), format!("[SECRET_{}]", 602), format!("[SECRET_{}]", 603));
        let old = json!({"counter": 603,
            "values": {(hook.clone()): "HookOrchidMarker", (proxy.clone()): "ProxyOrchidMarker", (untagged.clone()): "PlainOrchidMarker"},
            "meta": {(hook.clone()): {"session": "sess-a", "created": 1, "used": 1}, (proxy.clone()): {"session": "proxy:anthropic:0a1b", "created": 1, "used": 1}}});
        std::fs::write(&store, old.to_string()).unwrap();
        let counts = super::saved_counts(&old);
        assert_eq!((counts.values, counts.sessions, counts.nowhere), (2, 1, 1));
        assert_eq!((counts.upgrade.scoped, counts.upgrade.removed, counts.upgrade.unscoped), (1, 1, 1));
        // the offline prune reads it the same way and writes nothing on a dry run
        assert_eq!(super::prune_file(&store, &lists, None, false, true).unwrap(), (1, 2));

        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &store).unwrap();
        let in_a = Scope::Session(Some("sess-a"));
        assert_eq!(vault.restore(&hook, false, &in_a), ("HookOrchidMarker".to_string(), 0));
        assert_eq!(vault.restore(&hook, false, &Scope::Session(Some("sess-b"))), (hook.clone(), 1));
        assert_eq!(vault.restore(&proxy, false, &in_a), (proxy.clone(), 0), "removed, so unknown");
        assert_eq!(vault.restore(&untagged, false, &in_a), (untagged.clone(), 1));
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&store).unwrap()).unwrap();
        assert_eq!(file["values"].as_object().unwrap().len(), 2);
        assert_eq!(file["meta"][&hook]["sessions"], json!(["sess-a"]));
        assert_eq!(file["meta"][&untagged]["sessions"], json!([]));
        let counts = super::saved_counts(&file);
        assert!(!counts.upgrade.any());
        assert_eq!((counts.values, counts.sessions, counts.nowhere), (2, 1, 1));

        assert_eq!(vault.prune(None, true, false).unwrap(), (1, 1));
        assert_eq!(vault.restore(&hook, false, &in_a).0, "HookOrchidMarker");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Where each replacement in one proxy request came from, by the counts that `review` keeps: the detector or a
    /// rule (`detected`), the replace list (`listed`), or a value known from an earlier text of the session that
    /// was not found in this one (`known`). A string resent from history is not searched again and counts nothing.
    fn sources(vault: &mut Vault, text: &str, session: &str, slot: Option<&str>, wrote: &mut HashSet<String>) -> (String, Vec<(String, &'static str)>) {
        let before: HashMap<String, (usize, usize)> = vault.seen.iter().map(|(v, s)| (v.clone(), (s.detected, s.total))).collect();
        let out = vault.redact_proxy(text, session, Some("anthropic"), slot, true, wrote).unwrap();
        let mut found = vec![];
        for (value, seen) in &vault.seen {
            let (d0, t0) = before.get(value).copied().unwrap_or_default();
            let (detected, total) = (seen.detected - d0, seen.total - t0);
            let listed = if vault.lists.replace.contains(value) { total - detected } else { 0 };
            for (n, source) in [(detected, "detected"), (listed, "listed"), (total - detected - listed, "known")] {
                found.extend(std::iter::repeat_n((value.clone(), source), n));
            }
        }
        found.sort();
        (out, found)
    }

    fn owned(pairs: &[(&str, &'static str)]) -> Vec<(String, &'static str)> {
        pairs.iter().map(|&(v, s)| (v.to_string(), s)).collect()
    }

    /// One conversation through the proxy path meets the same values again: on first sight, in a resent history,
    /// in a new context where the detector finds nothing, under the keep and replace lists, and in another
    /// conversation. Each replacement has its source, the port beside the password stays, a reply restores exactly
    /// what its own request held, and a resent turn keeps its bytes.
    #[test]
    fn a_session_replaces_each_value_for_its_own_reason() {
        let dir = scratch("sequence");
        let lists = dir.join("lists.json");
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &dir.join("values.json")).unwrap();
        let (pw, email) = ("FakeVaultPw-5432", "odalys.fenwright@example.test");

        // first sight: the URL rule finds the password and the detector the email; the host and port stay
        let first = format!("Connect with postgres://app:{pw}@db.example.test:5432/orders and mail {email} when done.");
        let mut wrote = HashSet::new();
        let (sent, found) = sources(&mut vault, &first, "s1", Some("m0"), &mut wrote);
        assert_eq!(found, owned(&[(pw, "detected"), (email, "detected")]));
        assert!(sent.contains("@db.example.test:5432/orders") && !sent.contains(pw) && !sent.contains(email), "{sent}");
        let pw_ph = vault.to_ph[pw].clone();
        assert_eq!(vault.restore(&sent, false, &Scope::Request(&wrote)).0, first);

        // the reply edits the port and keeps the placeholder; restored in pieces, the arguments are the edit exactly
        let reply = sent.replace(":5432/", ":5433/");
        let edited = first.replace(":5432/", ":5433/");
        for cut in 0..=reply.len() {
            if !reply.is_char_boundary(cut) {
                continue;
            }
            let (mut stream, mut kept) = (StreamRestorer::new(false), 0);
            let scope = Scope::Request(&wrote);
            let out = stream.feed(&reply[..cut], &vault, &scope, &mut kept) + &stream.feed(&reply[cut..], &vault, &scope, &mut kept) + &stream.flush(&vault, &scope, &mut kept);
            assert_eq!((out.as_str(), kept), (edited.as_str(), 0), "cut at {cut}");
        }
        let escaped = serde_json::to_string(&reply).unwrap();
        let restored = vault.restore(&escaped[1..escaped.len() - 1], true, &Scope::Request(&wrote)).0;
        assert_eq!(serde_json::from_str::<String>(&format!("\"{restored}\"")).unwrap(), edited);

        // the same history resent: the same bytes and placeholders, and nothing searched or counted again
        let mut again = HashSet::new();
        let (resent, found) = sources(&mut vault, &first, "s1", Some("m0"), &mut again);
        assert_eq!((resent.as_str(), found.len(), &again), (sent.as_str(), 0, &wrote));

        // a new context where the detector finds nothing: both known values are replaced, the port is not
        let second = format!("psql: password {pw} rejected on port 5432; ask {email}.");
        vault.remember(&second, vec![]);
        let mut wrote2 = HashSet::new();
        let (sent2, found) = sources(&mut vault, &second, "s1", Some("m1"), &mut wrote2);
        assert_eq!(found, owned(&[(pw, "known"), (email, "known")]));
        assert_eq!(wrote2, wrote, "a value keeps its placeholder");
        assert!(sent2.contains("on port 5432;") && sent2.contains(&pw_ph), "{sent2}");

        // the replace list: a value the detector does not find, replaced wherever it appears, and restored only in
        // the reply to a request that held it
        let codename = "cobalt-fixture-7";
        super::correct(&lists, "replace", &[codename.to_string()]).unwrap();
        vault.refresh().unwrap();
        let third = format!("Ship {codename} to db.example.test:5432 now.");
        let mut wrote3 = HashSet::new();
        let (sent3, found) = sources(&mut vault, &third, "s1", Some("m2"), &mut wrote3);
        assert_eq!(found, owned(&[(codename, "listed")]));
        assert!(sent3.contains("db.example.test:5432"));
        assert_eq!(vault.restore(&sent3, false, &Scope::Request(&wrote3)).0, third);
        assert_eq!(vault.restore(&sent3, false, &Scope::Request(&wrote2)), (sent3.clone(), 1), "another request's reply restored it");
        assert_eq!(vault.restore(&sent, false, &Scope::Request(&wrote3)), (sent.clone(), 2), "another request's reply restored them");

        // the keep list wins over the detector and the known values; the resent history follows the new lists, and
        // the password keeps its placeholder
        super::correct(&lists, "keep", &[email.to_string()]).unwrap();
        vault.refresh().unwrap();
        let mut wrote4 = HashSet::new();
        let (resent, found) = sources(&mut vault, &first, "s1", Some("m0"), &mut wrote4);
        assert_eq!(found, owned(&[(pw, "detected")]));
        assert_eq!(resent, sent.replace(&vault.to_ph[email], email));
        let (_, found) = sources(&mut vault, &second, "s1", Some("m1"), &mut HashSet::new());
        assert_eq!(found, owned(&[(pw, "known")]));

        // another conversation: a value found there gets the same placeholder; one the detector misses there is not
        // replaced, because known values spread only inside the conversation that met them
        let mut wrote5 = HashSet::new();
        let (sent5, found) = sources(&mut vault, &first, "s2", Some("m0"), &mut wrote5);
        assert_eq!(found, owned(&[(pw, "detected")]));
        assert!(sent5.contains(&pw_ph));
        let bare = format!("retry with {pw} later");
        vault.remember(&bare, vec![]);
        assert_eq!(sources(&mut vault, &bare, "s3", None, &mut HashSet::new()), (bare.clone(), vec![]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A kind that the user lets through is not replaced, also where the session knows the value already. Keys always
    /// are, and so is what the user listed.
    #[test]
    fn kinds_that_the_user_lets_through_are_not_replaced() {
        let dir = scratch("kinds");
        let lists = dir.join("lists.json");
        let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.clone(), &dir.join("values.json")).unwrap();
        let (name, mail, key) = ("Mina Okafor", "mina.okafor@northwind.example", "fixture-key-4471-aa");
        let text = format!("{name} <{mail}> uses {key}");
        let span = |value: &str, label: &str| Span { start: text.find(value).unwrap(), end: text.find(value).unwrap() + value.len(), label: label.into() };
        vault.remember(&text, vec![span(name, "private_person"), span(mail, "private_email"), span(key, "secret")]);
        let again = format!("Ask {name} about {key}");
        vault.remember(&again, vec![]);
        let kept = |vault: &mut Vault, text: &str| {
            let out = vault.redact_in(text, Some("s1")).unwrap();
            [name, mail, key].map(|v| text.contains(v) && !out.contains(v))
        };
        assert_eq!(kept(&mut vault, &text), [true, true, true]);
        assert_eq!(kept(&mut vault, &again), [true, false, true]);

        super::keep_kinds(&lists, &["private_person", "private_address"], true).unwrap();
        vault.refresh().unwrap();
        assert_eq!(kept(&mut vault, &text), [false, true, true]);
        assert_eq!(kept(&mut vault, &again), [false, false, true], "a known name was replaced");
        assert_eq!(vault.count(&text).unwrap(), 2);

        super::correct(&lists, "replace", &[name.to_string()]).unwrap();
        vault.refresh().unwrap();
        assert_eq!(kept(&mut vault, &again), [true, false, true], "the user's own list is stronger");

        super::correct(&lists, "", &[name.to_string()]).unwrap();
        super::keep_kinds(&lists, &["private_person"], false).unwrap();
        vault.refresh().unwrap();
        assert_eq!(kept(&mut vault, &text), [true, true, true]);
        assert_eq!(super::read_lists(&lists).unwrap(), json!({"keep": [], "replace": [], "keep_kinds": ["private_address"]}));

        // nothing may let keys through, whoever wrote the file
        for kinds in [r#"["secret"]"#, r#"["account_number"]"#, r#"["names"]"#, r#""private_person""#] {
            std::fs::write(&lists, format!(r#"{{"keep_kinds": {kinds}}}"#)).unwrap();
            assert!(vault.refresh().is_err(), "{kinds}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A field declared with a type, or filled from a variable, holds no secret, so the type or the variable never
    /// becomes a known value that would be replaced all over the code. A short secret assigned to such a field in two
    /// texts still spreads to a third where the detector finds nothing.
    #[test]
    fn a_type_or_variable_never_spreads_and_a_repeated_secret_does() {
        let mut vault = Vault::new(DISTILLED.open(&DISTILLED.dir()).unwrap());
        for text in ["struct Config {\n    api_key: String,\n    token: Option<String>,\n}", "interface Config {\n  apiKey: string;\n}", "struct Login {\n    password: String,\n}",
            "let line = format!(\"api_key: {secret}\");", "environment:\n  DB_PASSWORD: ${DB_PASSWORD}\n  API_TOKEN: $API_TOKEN\n",
            "secret = os.getenv('SERVICE_KEY')", "token = self.token", "token = process.env.API_TOKEN;",
            "password = config.get('DB_PASSWORD')", "password = read_secret('database')", "password = input('Password: ')"] {
            let (_, found) = sources(&mut vault, text, "code", None, &mut HashSet::new());
            assert_eq!(found, vec![], "{text}");
        }
        let code = "fn key(&self, secret: &str) -> Option<String> { self.api_key.clone() } // reads $API_TOKEN";
        assert_eq!(sources(&mut vault, code, "code", None, &mut HashSet::new()).0, code);

        let secret = "Zq7Lm2x";
        for text in [format!("api_key: {secret}\n"), format!("token = {secret}\n")] {
            let (_, found) = sources(&mut vault, &text, "code", None, &mut HashSet::new());
            assert_eq!(found, owned(&[(secret, "detected")]), "{text}");
        }
        let bare = format!("echo {secret} | ./login");
        vault.remember(&bare, vec![]);
        let (sent, found) = sources(&mut vault, &bare, "code", None, &mut HashSet::new());
        assert_eq!(found, owned(&[(secret, "known")]));
        assert!(!sent.contains(secret));
    }
}
