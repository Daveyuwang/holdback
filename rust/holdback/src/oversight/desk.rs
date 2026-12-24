//! The sessions of a repository as the workbench shows them, and what the user set and sent there.
use crate::oversight::config::{OversightConfig, Track};
use crate::oversight::git::{Commit, RepoContext, Repos, Stamp, hash, stamp};
use crate::oversight::guard::Guard;
use crate::oversight::mail::{Mailbox, Post, now_ms};
use crate::oversight::open::{self, Later, request};
use crate::oversight::picture::{Shown, View};
use crate::oversight::trace::{self, Finder, Reading, SessionInfo, SessionTrace, stamp_of};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// A message that woke an agent shows up in its record within this many seconds, or it was lost.
const ARRIVES: u64 = 25;
/// When a turn ends, the hook that waits for messages needs a moment to start.
const SETTLES: u64 = 4;
/// Settings of a session that nobody opened for this long are dropped.
const KEEPS: u64 = 60 * 86_400;
const LONGEST: usize = 20_000;
/// A record that changed within this many seconds may well be read on.
const GOES_ON: u64 = 15 * 60;
/// While a page waits for news, the sessions beside the open one are looked at this often.
const LIST: Duration = Duration::from_secs(3);

type Read = (SessionInfo, Arc<SessionTrace>);
/// A record by its path, and a hash of the settings that it was read with.
type Record = (PathBuf, u64);

/// A record as it was read: how its file was, what it said, and where to read on.
#[derive(Default)]
struct Known {
    stamp: Stamp,
    trace: Option<Arc<SessionTrace>>,
    reading: Option<Reading>,
}

/// A session as it was judged, on which files, and a hash of all that the judgement rests on.
struct Seen {
    files: Arc<Vec<PathBuf>>,
    key: u64,
    view: Arc<View>,
}

/// A session at one moment.
struct Now {
    view: Arc<View>,
    /// A message reaches its agent.
    reach: bool,
    /// The last message woke the agent, and nothing in the record followed.
    lost: bool,
    /// The messages and requests to stop that nobody has taken yet.
    waiting: Vec<String>,
    /// Changes with all that the page shows of the session.
    mark: u64,
}

/// One look at the sessions. What several of them rest on is asked for once.
#[derive(Default)]
struct Look {
    stamps: Mutex<HashMap<PathBuf, Option<Stamp>>>,
    heads: Mutex<HashMap<PathBuf, Option<String>>>,
}

impl Look {
    fn stamp(&self, path: &Path) -> Option<Stamp> {
        *self.stamps.lock().expect("lock").entry(path.to_path_buf()).or_insert_with(|| stamp(path))
    }

    fn head(&self, repo: &RepoContext) -> Option<String> {
        self.heads.lock().expect("lock").entry(repo.root.clone()).or_insert_with(|| repo.head()).clone()
    }
}

/// What a page that waits for news has seen: the sessions of each repository, the mark of the list and that of the
/// open session.
#[derive(Default)]
pub struct Eye {
    lists: HashMap<PathBuf, (Instant, Arc<Vec<Read>>)>,
    list: Option<(Arc<Vec<Read>>, u64)>,
    one: Option<u64>,
}

impl Eye {
    fn all(&mut self, desk: &Desk, root: &Path, cfg: &OversightConfig) -> Arc<Vec<Read>> {
        if let Some((_, all)) = self.lists.get(root).filter(|(at, _)| at.elapsed() < LIST) {
            return all.clone();
        }
        let all = Arc::new(desk.all(root, cfg, |_| true));
        self.lists.insert(root.to_path_buf(), (Instant::now(), all.clone()));
        all
    }
}

pub struct Desk {
    /// The folder to look at when a request names none.
    start: PathBuf,
    /// `--repo` was given, which wins over the folder a session ran in.
    explicit: bool,
    pinned: Option<PathBuf>,
    report: Option<PathBuf>,
    /// Where the clients keep their sessions.
    home: PathBuf,
    state: PathBuf,
    repos: Repos,
    finder: Finder,
    read: Mutex<HashMap<Record, Arc<Mutex<Known>>>>,
    /// The folder that each record names.
    folders: Mutex<HashMap<PathBuf, String>>,
    seen: Mutex<HashMap<PathBuf, Seen>>,
    /// `.holdback.toml` as it was before the last answer, for undo.
    before: Mutex<Option<(PathBuf, Option<String>)>>,
    codex: OnceLock<Option<PathBuf>>,
    pub guard: Guard,
    /// The sessions are made up, so nothing may go to a real client.
    example: bool,
}

/// Why something was not sent. The page has the words for each.
#[derive(Debug, PartialEq)]
pub enum Unsent {
    /// It holds a key or a password.
    Secret,
    /// Nothing takes messages for this session now.
    Away,
    Empty,
}

/// When something was last added to a session's records, in seconds since 1970.
fn changed(path: &Path) -> u64 {
    (stamp_of(path).1 / 1_000_000_000) as u64
}

fn info(path: &Path) -> SessionInfo {
    let label = path.to_string_lossy().rsplit(['/', '#']).next().unwrap_or("").trim_end_matches(".jsonl").to_string();
    SessionInfo { path: path.to_path_buf(), harness: trace::harness_of(path), label, title: trace::session_title(path), modified_unix: changed(path) }
}

impl Desk {
    pub fn new(start: PathBuf, explicit: bool, pinned: Option<PathBuf>, report: Option<PathBuf>, home: PathBuf, state: PathBuf) -> Self {
        let guard = Guard::made_up(&state);
        Self { start, explicit, pinned, report, home, state, guard, repos: Repos::default(), finder: Finder::default(), read: Mutex::default(), folders: Mutex::default(), seen: Mutex::default(), before: Mutex::default(), codex: OnceLock::new(), example: false }
    }

    pub fn for_example(self) -> Self {
        Self { codex: OnceLock::from(None), example: true, ..self }
    }

    pub fn state(&self) -> &Path {
        &self.state
    }

    /// The same desk with one session in mind.
    pub fn with(self, session: Option<&str>) -> Result<Self> {
        let pinned = session.map(|s| self.find(s)).transpose()?.map(PathBuf::from);
        Ok(Self { pinned, ..self })
    }

    /// The desk for a command that a user runs in `dir`.
    pub fn at(dir: Option<PathBuf>, pinned: Option<PathBuf>, report: Option<PathBuf>) -> Self {
        let home = std::env::var("HOME").map_or_else(|_| PathBuf::from("."), PathBuf::from);
        let explicit = dir.is_some();
        let start = dir.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        Self { guard: Guard::real(crate::proxy_port()), ..Self::new(start, explicit, pinned, report, home, crate::state_dir()) }
    }

    pub fn start(&self) -> &Path {
        &self.start
    }

    fn config(&self, root: &Path) -> OversightConfig {
        let mut cfg = OversightConfig::load(root);
        cfg.tracks = tracks(&self.saved(), root);
        cfg
    }

    /// Reads a session, or what is new in it. Hands out what was read before when nothing changed since.
    fn parse(&self, path: &Path, cfg: &OversightConfig) -> Result<Arc<SessionTrace>> {
        let key = (path.to_path_buf(), hash(format!("{:?}{:?}", cfg.custom_runners, cfg.tracks)));
        let slot = self.read.lock().expect("lock").entry(key).or_default().clone();
        let mut known = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let now = stamp_of(path);
        if let Some(t) = known.trace.as_ref().filter(|_| known.stamp == now) {
            return Ok(t.clone());
        }
        let mut reading = known.reading.take();
        if !matches!(reading.as_mut().map(|r| r.go_on(cfg)), Some(Ok(true))) {
            reading = Reading::of(path, cfg)?;
        }
        let trace = Arc::new(match reading {
            Some(r) if (now.1 / 1_000_000_000) as u64 + GOES_ON > now_ms() / 1000 => known.reading.insert(r).trace(cfg),
            Some(r) => r.done(cfg),
            None => trace::parse_session_with_config(path, cfg)?,
        });
        if !trace.cwd.is_empty() {
            self.folders.lock().expect("lock").insert(path.to_path_buf(), trace.cwd.clone());
        }
        (known.stamp, known.trace) = (now, Some(trace.clone()));
        Ok(trace)
    }

    /// The repository at `dir`, or the one that this desk started in.
    fn repo(&self, dir: Option<&str>) -> Arc<RepoContext> {
        self.repos.at(dir.map_or(self.start.as_path(), Path::new))
    }

    /// The repository a session worked in, by the folder that its record names.
    fn repo_of(&self, path: &Path) -> Result<Arc<RepoContext>> {
        if self.explicit {
            return Ok(self.repo(None));
        }
        let known = self.folders.lock().expect("lock").get(path).cloned();
        let cwd = known.map_or_else(|| self.parse(path, &OversightConfig::default()).map(|t| t.cwd.clone()), Ok)?;
        Ok(self.repos.at(&super::effective_repo_dir(None, &cwd, self.start.clone())))
    }

    /// Whether `id` names a session of a client on this computer.
    fn allowed(&self, id: &str) -> Result<PathBuf> {
        let path = PathBuf::from(id);
        if self.pinned.as_deref() == Some(&path) {
            return Ok(path);
        }
        let inside = [".claude/projects", ".codex/sessions"].iter().any(|d| path.starts_with(self.home.join(d))) && path.extension().is_some_and(|e| e == "jsonl") && !path.components().any(|c| c == std::path::Component::ParentDir);
        let opencode = id.strip_prefix("opencode://").is_some_and(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
        if inside || opencode {
            return Ok(path);
        }
        bail!("not a session of this computer's agents")
    }

    /// The sessions of the repository at `root` that `wanted` picks, read, newest first.
    fn all(&self, root: &Path, cfg: &OversightConfig, wanted: impl Fn(&SessionInfo) -> bool) -> Vec<Read> {
        let mut list = self.finder.list(&self.home, root);
        if let Some(p) = self.pinned.as_ref().filter(|p| !list.iter().any(|s| s.path == **p)) {
            list.insert(0, info(p));
        }
        list.retain(wanted);
        list.into_par_iter().filter_map(|s| Some((s.clone(), self.parse(&s.path, cfg).ok()?))).collect()
    }

    /// What happened to the repository after `trace` ended.
    fn later(repo: &RepoContext, trace: &SessionTrace, own: &Path, all: &[Read], commits: &[Commit]) -> Later {
        let ended = trace.marks.ended.unwrap_or(u64::MAX);
        let mut later = Later::default();
        for c in commits.iter().filter(|c| c.at > ended) {
            for f in &c.files {
                later.commits.entry(f.clone()).or_insert(c.at);
            }
        }
        for (_, t) in all.iter().filter(|(s, t)| s.path != own && t.marks.ended.is_some_and(|e| e > ended)) {
            for c in t.turns.iter().flat_map(|t| &t.checks).filter(|c| !c.failed && !c.scoped) {
                let at = t.marks.times.partition_point(|(s, _)| *s <= c.step).checked_sub(1).map(|i| t.marks.times[i].1);
                if let (Some(at), Some(dir)) = (at.filter(|at| *at > ended), repo.dir_of(&c.dir)) {
                    later.passes.push((at, trace::CheckEvent { dir, ..c.clone() }));
                }
            }
        }
        later
    }

    /// A session judged on the code as it is now, and anew only when something it rests on changed. `mine` is what the
    /// user set for it.
    #[allow(clippy::too_many_arguments)]
    fn judge(&self, s: &SessionInfo, trace: &Arc<SessionTrace>, repo: &RepoContext, cfg: &OversightConfig, all: &[Read], commits: &[Commit], kept: &Value, look: &Look) -> Now {
        let id = s.path.to_string_lossy();
        let mail = Mailbox::of(&self.state, &id);
        let (Post { ear, hooked, sent, waiting }, now) = (mail.look(), now_ms() / 1000);
        let later = Self::later(repo, trace, &s.path, all, commits);
        let touched = s.modified_unix.max(trace.marks.ended.unwrap_or(0));
        let (own, helpers) = super::picture::at_work(&trace.marks, touched, now, &sent);
        let running = own || helpers > 0;
        let reach = match s.harness {
            "claude" => ear || (hooked && (running || now.saturating_sub(touched) < SETTLES)),
            "codex" => self.codex().is_some(),
            _ => false,
        };
        // It was taken, and nothing in the record followed.
        let lost = sent.last().is_some_and(|s| s.woke && s.taken.is_some_and(|t| now > t + ARRIVES && trace.marks.ended.unwrap_or(0) < t));
        let last = self.seen.lock().expect("lock").get(&s.path).filter(|l| Arc::ptr_eq(&l.view.trace, trace)).map(|l| (l.files.clone(), l.key, l.view.clone()));
        let mut fresh = None;
        let files = last.as_ref().map(|(files, ..)| files.clone()).unwrap_or_else(|| {
            let view = fresh.insert(Arc::new(View::new(trace.clone(), repo, cfg, self.report.as_deref(), &later, sent.clone(), touched, now)));
            Arc::new(view.log.files.iter().map(|r| repo.root.join(r)).collect())
        });
        let reports = super::coverage::reports(repo, cfg, self.report.as_deref());
        let stamps: Vec<Option<Stamp>> = files.iter().chain(&reports).chain([&super::steer::locks_path(repo)]).map(|p| look.stamp(p)).collect();
        let later_commits = later.commits.iter().map(|(f, at)| hash((f, at))).fold(0, |a: u64, b| a ^ b);
        let key = hash((Arc::as_ptr(trace) as usize, own, helpers, format!("{sent:?}"), later.passes.len(), later_commits, stamps, look.head(repo)));
        let mark = hash((key, reach, lost, &waiting, mail.tip(0), kept["sessions"][&*id].to_string(), &s.title));
        if let Some((_, _, view)) = last.filter(|l| l.1 == key) {
            return Now { view, reach, lost, waiting, mark };
        }
        let view = fresh.unwrap_or_else(|| Arc::new(View::new(trace.clone(), repo, cfg, self.report.as_deref(), &later, sent, touched, now)));
        self.seen.lock().expect("lock").insert(s.path.clone(), Seen { files, key, view: view.clone() });
        Now { view, reach, lost, waiting, mark }
    }

    fn shown(&self, s: &SessionInfo, view: &View, reach: bool, kept: &Value) -> Shown {
        let id = s.path.display().to_string();
        let mine = &kept["sessions"][&id];
        let mail = Mailbox::of(&self.state, &id);
        Shown {
            title: if s.title.is_empty() { s.label.clone() } else { s.title.clone() },
            off: mine["off"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            reach: if reach { "send" } else { "copy" },
            seen: mine["seen"].as_u64(),
            tip: mail.tip(view.trace.marks.ended.unwrap_or(0)),
            id,
        }
    }

    /// The `codex` command, when it can take a message for a session.
    fn codex(&self) -> Option<&PathBuf> {
        let find = || crate::setup::find_codex_bin().filter(|bin| std::process::Command::new(bin).args(["queue", "--help"]).output().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("--thread")));
        self.codex.get_or_init(find).as_ref()
    }

    /// The sessions of a repository at this moment, and a mark that changes with what the page shows of them.
    fn judge_all(&self, repo: &RepoContext, cfg: &OversightConfig, all: &[Read], kept: &Value) -> (Vec<Now>, u64) {
        let commits = repo.commits();
        let look = Look::default();
        let judge = |(s, t): &Read| match self.repo_of(&s.path).ok().filter(|r| r.root != repo.root) {
            // A session may have run in a worktree or a repository inside this one.
            Some(r) => self.judge(s, t, &r, &self.config(&r.root), &[], &r.commits(), kept, &look),
            None => self.judge(s, t, repo, cfg, all, &commits, kept, &look),
        };
        let now: Vec<Now> = all.par_iter().map(judge).collect();
        let mark = hash((all.iter().zip(&now).map(|((s, _), n)| (&s.path, n.mark)).collect::<Vec<_>>(), self.guard.on(&repo.root)));
        (now, mark)
    }

    /// The list for the side of the page.
    pub fn sessions(&self, dir: Option<&str>) -> Value {
        let repo = self.repo(dir);
        let (cfg, kept) = (self.config(&repo.root), self.saved());
        let all = self.all(&repo.root, &cfg, |_| true);
        let (now, mark) = self.judge_all(&repo, &cfg, &all, &kept);
        let list: Vec<Value> = all
            .iter()
            .zip(&now)
            .map(|((s, _), Now { view: v, reach, .. })| {
                let shown = self.shown(s, v, *reach, &kept);
                json!({
                    "id": shown.id, "harness": s.harness, "who": open::who(s.harness), "title": shown.title,
                    "at": v.trace.marks.ended.unwrap_or(s.modified_unix), "running": v.running, "long": v.long, "asking": v.trace.marks.asking,
                    "open": v.open(&shown.off).count(), "mini": v.mini(&shown.off),
                })
            })
            .collect();
        json!({"mark": mark.to_string(), "repo": repo.root.display().to_string(), "name": repo.root.file_name().map(|n| n.to_string_lossy().to_string()), "version": crate::setup::VERSION, "example": self.example, "guarded": self.guard.on(&repo.root), "sessions": list})
    }

    /// Everything about one session: how it is listed, how it stands, and its repository. A page that waits for news
    /// brings its `eye`, which has read the sessions beside it.
    fn one(&self, id: &str, eye: Option<&mut Eye>) -> Result<(SessionInfo, Now, Arc<RepoContext>)> {
        let path = self.allowed(id)?;
        let repo = self.repo_of(&path)?;
        let cfg = self.config(&repo.root);
        let trace = self.parse(&path, &cfg)?;
        let all = match eye {
            Some(eye) => eye.all(self, &repo.root, &cfg),
            // Only a session that went on after this one says anything about it. Those of OpenCode share one file.
            None => {
                let ended = trace.marks.ended.unwrap_or(u64::MAX);
                Arc::new(self.all(&repo.root, &cfg, |s| s.path == path || s.harness == "opencode" || changed(&s.path) >= ended))
            }
        };
        let s = all.iter().find(|(s, _)| s.path == path).map_or_else(|| info(&path), |(s, _)| s.clone());
        let s = SessionInfo { modified_unix: changed(&path), ..s };
        let now = self.judge(&s, &trace, &repo, &cfg, &all, &repo.commits(), &self.saved(), &Look::default());
        Ok((s, now, repo))
    }

    /// The marks of the list and of the session `id` as they are now, or 0 for what cannot be read.
    pub fn news(&self, dir: Option<&str>, id: Option<&str>, eye: &mut Eye) -> (u64, u64) {
        let repo = self.repo(dir);
        let cfg = self.config(&repo.root);
        let one = id.and_then(|id| self.one(id, Some(eye)).ok()).map_or(0, |(_, now, _)| now.mark);
        if eye.one.replace(one).is_some_and(|was| was != one) {
            // What happened in the open session shows in the list too.
            eye.lists.clear();
        }
        let all = eye.all(self, &repo.root, &cfg);
        let list = match &eye.list {
            Some((of, mark)) if Arc::ptr_eq(of, &all) => *mark,
            _ => self.judge_all(&repo, &cfg, &all, &self.saved()).1,
        };
        eye.list = Some((all, list));
        (list, one)
    }

    /// One session for the page. `far` asks for the board or for the steps, `part` for one block of the board.
    pub fn session(&self, id: &str, far: Option<bool>, part: Option<usize>) -> Result<Value> {
        let (s, Now { view, reach, lost, waiting, mark }, repo) = self.one(id, None)?;
        if let Some(k) = part {
            return view.part(k).context("no such block");
        }
        let shown = self.shown(&s, &view, reach, &self.saved());
        let mut out = view.json(&shown, far);
        out["lost"] = json!(view.sent.last().filter(|_| lost).map(|s| &s.text));
        out["waiting"] = json!(waiting);
        out["repo"] = json!(repo.root.display().to_string());
        out["mark"] = json!(mark.to_string());
        Ok(out)
    }

    /// The switches of the protection and, for a session, the values that stayed here. `held` is what the proxy holds.
    pub fn kept(&self, dir: Option<&str>, id: Option<&str>, held: Option<&Value>) -> Result<Value> {
        let mut out = self.guard.json(&self.root(dir))?;
        if let Some((trace, name)) = id.map(|id| self.named(id)).transpose()? {
            out["values"] = json!(self.guard.rows(&trace, &name, held)?);
        }
        Ok(out)
    }

    /// One value of a session, for the moment that the user looks at it.
    pub fn value(&self, id: &str, item: &str, held: Option<&Value>) -> Result<String> {
        let (trace, name) = self.named(id)?;
        self.guard.value(&trace, &name, held, item)
    }

    /// A session, and what its client calls it.
    fn named(&self, id: &str) -> Result<(Arc<SessionTrace>, String)> {
        let path = self.allowed(id)?;
        let trace = self.parse(&path, &self.config(&self.repo_of(&path)?.root))?;
        let name = match trace::harness_of(&path) {
            "codex" => codex_thread(&path).unwrap_or_default(),
            "opencode" => id.trim_start_matches("opencode://").to_string(),
            _ => path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        };
        Ok((trace, name))
    }

    /// The top of the repository at `dir`, or of the one this desk started in.
    pub fn root(&self, dir: Option<&str>) -> PathBuf {
        self.repo(dir).root.clone()
    }

    pub fn file(&self, id: &str, rel: &str) -> Result<Value> {
        let (_, Now { view, .. }, _) = self.one(id, None)?;
        if !view.tree.rows.contains_key(rel) && !view.log.files.iter().any(|f| f == rel) {
            bail!("not a file of this session");
        }
        Ok(view.lines(rel, true))
    }

    /// Hands the user's words to the session. The name it returns tells this message from others.
    pub fn send(&self, id: &str, text: &str, items: &[String]) -> Result<std::result::Result<String, Unsent>> {
        let text = text.trim();
        if text.is_empty() || text.chars().count() > LONGEST {
            return Ok(Err(Unsent::Empty));
        }
        if !crate::precision::high_confidence_secrets(text).is_empty() {
            return Ok(Err(Unsent::Secret));
        }
        let (s, Now { view, reach, .. }, _) = self.one(id, None)?;
        let mail = Mailbox::of(&self.state, id);
        if !reach {
            return Ok(Err(Unsent::Away));
        }
        if s.harness == "codex" {
            let thread = codex_thread(&s.path).context("the session has no thread id")?;
            let took = run_quietly(std::process::Command::new(self.codex().context("no codex command")?).args(["queue", "--thread", &thread, "--message", text]), Duration::from_secs(20));
            return Ok(if took { Ok(mail.took(text, items, !view.running)?) } else { Err(Unsent::Away) });
        }
        Ok(Ok(mail.say(text, items)?))
    }

    /// Asks a working agent to stop after its current step.
    pub fn stop(&self, id: &str) -> Result<std::result::Result<String, Unsent>> {
        let (s, Now { view, .. }, _) = self.one(id, None)?;
        let mail = Mailbox::of(&self.state, id);
        if s.harness != "claude" || !view.own || !mail.hooked() {
            return Ok(Err(Unsent::Away));
        }
        Ok(Ok(mail.stop()?))
    }

    /// Takes a message back that nobody took. False when the session has it.
    pub fn withdraw(&self, id: &str, message: &str) -> Result<bool> {
        self.allowed(id)?;
        Ok(Mailbox::of(&self.state, id).withdraw(message))
    }

    fn saved(&self) -> Value {
        crate::vault::read_private(&self.state.join("workbench.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| json!({}))
    }

    /// Changes what the user set. Several commands and pages may do so at once.
    fn change(&self, f: impl FnOnce(&mut Value)) -> Result<()> {
        let lock = crate::vault::lock_file(&self.state.join("workbench.lock"))?;
        lock.lock()?;
        let mut kept = self.saved();
        f(&mut kept);
        let now = now_ms() / 1000;
        if let Some(sessions) = kept["sessions"].as_object_mut() {
            sessions.retain(|_, s| s["at"].as_u64().is_none_or(|at| at + KEEPS > now));
        }
        crate::vault::write_private(&self.state.join("workbench.json"), kept.to_string().as_bytes())
    }

    /// Accepts something open as it is, or takes that back.
    pub fn off(&self, id: &str, item: &str, off: bool) -> Result<()> {
        self.allowed(id)?;
        self.change(|k| {
            let s = &mut k["sessions"][id];
            let mut list: Vec<Value> = s["off"].as_array().cloned().unwrap_or_default();
            list.retain(|v| v != item);
            if off {
                list.push(json!(item));
            }
            s["off"] = json!(list);
            s["at"] = json!(now_ms() / 1000);
        })
    }

    /// Notes that the user looked at a session now.
    pub fn look(&self, id: &str) -> Result<()> {
        self.allowed(id)?;
        let now = now_ms() / 1000;
        self.change(|k| {
            k["sessions"][id]["seen"] = json!(now);
            k["sessions"][id]["at"] = json!(now);
        })
    }

    /// Records whether a command runs the tests, for this repository and everyone who works in it.
    pub fn answer(&self, id: &str, command: &str, test: bool) -> Result<()> {
        let (_, Now { view, .. }, repo) = self.one(id, None)?;
        // Only a command that the page asked about.
        if !view.items.iter().any(|i| i.kind == "ask" && i.name.en == command) {
            bail!("nobody asked about this command");
        }
        let before = OversightConfig::remember(&repo.root, command, test)?;
        *self.before.lock().expect("lock") = Some((repo.root.clone(), before));
        Ok(())
    }

    /// Puts the repository's configuration back as it was before the last answer.
    pub fn unanswer(&self) -> Result<()> {
        let (root, before) = self.before.lock().expect("lock").take().context("nothing to undo")?;
        OversightConfig::restore(&root, before.as_deref())
    }

    /// Follows a number on the board, or stops when `track` is None.
    pub fn track(&self, label: &str, track: Option<Track>) -> Result<()> {
        let root = self.root(None).display().to_string();
        self.change(|k| {
            let mut list: Vec<Value> = k["tracks"][&root].as_array().cloned().unwrap_or_default();
            list.retain(|t| t["label"] != label);
            list.extend(track.map(|t| json!({"label": t.label, "command": t.command, "pattern": t.pattern, "goal": t.goal})));
            k["tracks"][&root] = json!(list);
        })
    }

    pub fn tracked(&self) -> Vec<Track> {
        tracks(&self.saved(), &self.root(None))
    }

    /// Whether `id` can be opened without having been named on the command line.
    pub fn known(&self, id: &str) -> bool {
        self.pinned.is_none() && self.allowed(id).is_ok()
    }

    /// The session that the user means: a path, or the id that its client gave it.
    pub fn find(&self, name: &str) -> Result<String> {
        if name.contains('/') || name.contains('#') || Path::new(name).exists() {
            let path = Path::new(name);
            let whole = if name.contains("://") || name.contains('#') { path.to_path_buf() } else { std::path::absolute(path)? };
            return Ok(whole.display().to_string());
        }
        let root = self.root(None);
        let list = self.finder.list(&self.home, &root);
        let found = list.iter().find(|s| s.path.file_stem().is_some_and(|f| f.to_string_lossy().ends_with(name)) || s.path.to_string_lossy().ends_with(name));
        found.map(|s| s.path.display().to_string()).with_context(|| format!("no session {name:?} in {}", root.display()))
    }

    /// The newest session of the folder, or the one that was asked for.
    pub fn newest(&self) -> Result<String> {
        if let Some(p) = &self.pinned {
            return Ok(p.display().to_string());
        }
        let root = self.root(None);
        let newest = self.finder.list(&self.home, &root).into_iter().next();
        newest.map(|s| s.path.display().to_string()).with_context(|| format!("no agent session found for {}", root.display()))
    }

    /// The values that a followed number had in the newest session.
    pub fn values_of(&self, label: &str) -> Result<Vec<f64>> {
        let (_, Now { view, .. }, _) = self.one(&self.newest()?, None)?;
        let n = self.tracked().iter().position(|t| t.label == label).context("no such number")?;
        Ok(view.trace.turns.iter().flat_map(|t| &t.numbers).filter(|v| v.1 == n).map(|v| v.2).collect())
    }

    /// What is open in the newest session, for a terminal or a script.
    pub fn next(&self) -> Result<Value> {
        let id = self.newest()?;
        let (s, Now { view, reach, .. }, _) = self.one(&id, None)?;
        let shown = self.shown(&s, &view, reach, &self.saved());
        let zh = open::is_chinese(&view.trace);
        let left: Vec<open::Item> = view.open(&shown.off).cloned().collect();
        let word = |t: &open::Text| if zh { t.zh.clone() } else { t.en.clone() };
        Ok(json!({
            "session": id,
            "request": request(&left, zh),
            "claim": view.claim(&shown.off),
            "open": left.iter().map(|i| json!({"id": i.id, "kind": i.kind, "name": word(&i.name), "say": word(&i.say), "why": word(&i.why), "file": i.file, "lines": i.lines})).collect::<Vec<_>>(),
            "suggested": view.next(shown.tip.as_deref()),
            "evidence": view.trace.evidence.status(),
            "running": view.running,
        }))
    }

    /// The line for the end of a turn in the terminal, and what it is about. `told` is what the agent said last,
    /// which its record may not hold yet.
    pub fn hint(&self, id: &str, told: &str) -> Option<(String, String)> {
        let path = self.allowed(id).ok()?;
        let repo = self.repo_of(&path).ok()?;
        let cfg = self.config(&repo.root);
        let mut trace = trace::parse_session_with_config(&path, &cfg).ok()?;
        if let Some(t) = trace.turns.last_mut().filter(|t| !told.is_empty() && t.assistant_texts.last().is_none_or(|l| l.trim() != told.trim())) {
            t.assistant_texts.push(told.to_string());
        }
        if trace.marks.agents.iter().any(|a| super::picture::is_at_work(a, now_ms() / 1000)) {
            // The agent has stopped to wait for them, and more is to come.
            return None;
        }
        trace.marks.unfinished = false;
        let trace = Arc::new(trace);
        let later = Self::later(&repo, &trace, &path, &[], &repo.commits());
        let view = View::new(trace, &repo, &cfg, self.report.as_deref(), &later, Vec::new(), 0, u64::MAX);
        let shown = self.shown(&info(&path), &view, false, &self.saved());
        let left: Vec<open::Item> = view.open(&shown.off).cloned().collect();
        let zh = open::is_chinese(&view.trace);
        let about = request(&left, zh);
        if about.is_empty() {
            return None;
        }
        let line = if zh { format!("holdback：{about}。输入 /holdback:next 交给 Claude") } else { format!("holdback: {about}. Type /holdback:next to hand it to Claude") };
        Some((line, about))
    }
}

fn tracks(kept: &Value, root: &Path) -> Vec<Track> {
    let list = kept["tracks"][root.display().to_string()].as_array().cloned().unwrap_or_default();
    list.iter()
        .filter_map(|t| Some(Track { label: t["label"].as_str()?.into(), command: t["command"].as_str()?.into(), pattern: t["pattern"].as_str()?.into(), goal: t["goal"].as_f64() }))
        .collect()
}

/// The thread id at the end of the name of a Codex session's file.
fn codex_thread(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    (id.bytes().filter(|b| *b == b'-').count() == 4 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')).then(|| id.to_string())
}

/// Runs a command and says whether it ended well within `limit`.
fn run_quietly(cmd: &mut std::process::Command, limit: Duration) -> bool {
    use std::process::Stdio;
    let Ok(mut child) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    let t = std::time::Instant::now();
    while t.elapsed() < limit {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(_) => return false,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oversight::open::tests::{act, folder};

    /// A computer with one repository, made up for a test.
    struct Computer {
        dir: PathBuf,
        repo: PathBuf,
        now: u64,
    }

    impl Computer {
        fn new(name: &str) -> Self {
            let dir = folder(name);
            let repo = dir.join("work/acme.app");
            std::fs::create_dir_all(&repo).unwrap();
            Self { repo, now: now_ms() / 1000, dir }
        }

        fn desk(&self) -> Desk {
            Desk::new(self.repo.clone(), false, None, None, self.dir.clone(), self.dir.join("state"))
        }

        /// Writes a session that began `ago` seconds ago. Returns its id for the page.
        fn session(&self, name: &str, ago: u64, script: &str) -> String {
            let folder: String = self.repo.display().to_string().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            let path = self.dir.join(".claude/projects").join(folder).join(format!("{name}.jsonl"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let _ = std::fs::remove_file(&path);
            act(&path, &self.repo, self.now - ago, script);
            path.display().to_string()
        }

        fn mail(&self, id: &str) -> Mailbox {
            Mailbox::of(&self.dir.join("state"), id)
        }
    }

    impl Drop for Computer {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const OPEN: &str = "e src/a.rs; + cargo test; e src/a.rs; s All tests pass.";
    const CLEAN: &str = "e src/a.rs; + cargo test; s All tests pass.";

    #[test]
    fn the_list_says_what_each_session_left_open() {
        let c = Computer::new("desk-list");
        c.session("one", 9000, OPEN);
        c.session("two", 50_000, "e src/b.rs; + cargo test; s Done.");
        c.session("three", 90_000, "s It groups by month.");
        let list = c.desk().sessions(None);
        assert_eq!(list["name"], "acme.app");
        let of = |k: &str| list["sessions"].as_array().unwrap().iter().map(|s| s[k].clone()).collect::<Vec<_>>();
        let open: Vec<u64> = of("open").iter().map(|n| n.as_u64().unwrap()).collect();
        assert_eq!(open.iter().sum::<u64>(), 1, "{list}");
        assert!(of("title").iter().all(|t| t == "Please do the work"));
        assert!(of("running").iter().all(|r| r == false));
        // Another folder's sessions are not in it, although both names look the same with dashes.
        let other = c.repo.with_file_name("acme-app");
        std::fs::create_dir_all(&other).unwrap();
        let elsewhere = Desk::new(other, false, None, None, c.dir.clone(), c.dir.join("state"));
        assert_eq!(elsewhere.sessions(None)["sessions"], json!([]));
    }

    #[test]
    fn only_sessions_of_this_computers_agents_can_be_opened() {
        let c = Computer::new("desk-allowed");
        let id = c.session("one", 9000, OPEN);
        let desk = c.desk();
        assert!(desk.session(&id, None, None).is_ok());
        std::fs::copy(&id, c.dir.join("copy.jsonl")).unwrap();
        let outside = [c.dir.join("copy.jsonl").display().to_string(), "/etc/passwd".into(), id.replace("one.jsonl", "../../../copy.jsonl"), "opencode://../x".into(), String::new()];
        for bad in &outside {
            assert!(desk.session(bad, None, None).is_err(), "{bad}");
            assert!(desk.send(bad, "Go on", &[]).is_err(), "{bad}");
            assert!(desk.off(bad, "x", true).is_err() && desk.look(bad).is_err() && desk.withdraw(bad, "1").is_err(), "{bad}");
        }
        assert!(!c.dir.join("state").exists(), "nothing was written for them");
        assert!(desk.file(&id, "src/a.rs").is_ok());
        assert!(desk.file(&id, "../../copy.jsonl").is_err());
        // One that was named on the command line may lie anywhere.
        let pinned = Desk::new(c.repo.clone(), false, Some(c.dir.join("copy.jsonl")), None, c.dir.clone(), c.dir.join("state"));
        assert!(pinned.session(&outside[0], None, None).is_ok());
        assert_eq!(pinned.sessions(None)["sessions"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn words_go_to_the_session_as_they_were_typed_or_not_at_all() {
        let c = Computer::new("desk-send");
        let id = c.session("one", 9000, OPEN);
        let desk = c.desk();
        assert_eq!(desk.session(&id, None, None).unwrap()["reach"], "copy");
        assert_eq!(desk.send(&id, "Go on", &[]).unwrap(), Err(Unsent::Away));
        assert_eq!(desk.send(&id, "  \n ", &[]).unwrap(), Err(Unsent::Empty));
        // The agent waits.
        let mail = c.mail(&id);
        crate::oversight::mail::answer(&c.dir.join("state"), &json!({"hook_event_name": "SessionStart", "transcript_path": id}), &|_, _| None);
        let waits = mail.sit();
        assert_eq!(desk.session(&id, None, None).unwrap()["reach"], "send");
        let key = format!("Use {}{}", "sk-ant-api03-", "a1B2c3D4e5F6g7H8i9J0".repeat(4));
        assert_eq!(desk.send(&id, &key, &[]).unwrap(), Err(Unsent::Secret));
        assert!(mail.sent().is_empty(), "a key is not even stored");
        let m = desk.send(&id, "Rerun cargo test, revert \"ci.yml\"\n\u{91cd}\u{8dd1}", &["check:x".into()]).unwrap().unwrap();
        assert_eq!(desk.session(&id, None, None).unwrap()["waiting"], json!([m]));
        assert_eq!(mail.hear(&waits, Duration::from_millis(5), &mut || false).as_deref(), Some("Rerun cargo test, revert \"ci.yml\"\n\u{91cd}\u{8dd1}"));
        let j = desk.session(&id, None, None).unwrap();
        assert_eq!(j["waiting"], json!([]));
        assert_eq!(j["running"], true, "it woke the agent");
        let turn = j["turns"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((&turn[2], &turn[3]), (&json!(true), &json!(false)));
        assert!(!desk.withdraw(&id, &m).unwrap());
    }

    #[test]
    fn a_message_that_led_to_nothing_is_reported_lost() {
        let c = Computer::new("desk-lost");
        let id = c.session("one", 9000, OPEN);
        let mail = c.mail(&id);
        mail.took("Go on", &[], true).unwrap();
        let file = std::fs::read_dir(c.dir.join("state/next/one")).unwrap().flatten().next().unwrap().path();
        let write = |taken: u64| std::fs::write(&file, json!({"text": "Go on", "items": [], "taken": taken}).to_string()).unwrap();
        write(c.now - 5);
        assert_eq!(c.desk().session(&id, None, None).unwrap()["lost"], json!(null), "it may still come");
        write(c.now - ARRIVES - 5);
        assert_eq!(c.desk().session(&id, None, None).unwrap()["lost"], "Go on");
    }

    #[test]
    fn a_working_agent_can_be_told_and_stopped() {
        let c = Computer::new("desk-stop");
        let id = c.session("one", 60, "e src/a.rs; > cargo test");
        let (desk, state) = (c.desk(), c.dir.join("state"));
        let hears = |id: &str, name: &str| crate::oversight::mail::answer(&state, &json!({"hook_event_name": name, "transcript_path": id}), &|_, _| None);
        let hook = |name: &str| hears(&id, name);
        assert_eq!(desk.session(&id, None, None).unwrap()["reach"], "copy", "no hooks in this session");
        assert_eq!(desk.stop(&id).unwrap(), Err(Unsent::Away));
        hook("SessionStart");
        assert_eq!(desk.session(&id, None, None).unwrap()["reach"], "send");
        desk.send(&id, "Mind the clock", &[]).unwrap().unwrap();
        assert!(hook("PostToolUse").unwrap().to_string().contains("Mind the clock"));
        desk.stop(&id).unwrap().unwrap();
        assert_eq!(hook("PostToolUse").unwrap()["continue"], false);
        assert_eq!(desk.stop(&c.session("two", 9000, OPEN)).unwrap(), Err(Unsent::Away), "it has stopped by itself");
        let helped = c.session("three", 60, "A; ^e src/a.rs; s It is at it.");
        hears(&helped, "SessionStart");
        assert_eq!(desk.session(&helped, None, None).unwrap()["running"], true);
        assert_eq!(desk.stop(&helped).unwrap(), Err(Unsent::Away), "only its subagent is at work");
    }

    #[test]
    fn codex_gets_the_words_through_its_own_queue() {
        let c = Computer::new("desk-codex");
        let id = "019a1b2c-3d4e-7f50-8a9b-0c1d2e3f4a5b";
        let path = c.dir.join(format!(".codex/sessions/2026/12/23/rollout-2026-12-23T10-00-00-{id}.jsonl"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = |t: &str, p: Value| json!({"timestamp": "2026-12-23T10:00:00.000Z", "type": t, "payload": p}).to_string();
        std::fs::write(&path, [line("session_meta", json!({"id": id, "cwd": c.repo})), line("response_item", json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Please do the work"}]})), line("response_item", json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Done."}]}))].join("\n")).unwrap();
        let session = path.display().to_string();
        let fake = |exit: i32| {
            let bin = c.dir.join("codex");
            std::fs::write(&bin, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit {exit}\n", c.dir.join("got").display())).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let desk = c.desk();
            desk.codex.set(Some(bin)).unwrap();
            desk
        };
        assert!(fake(0).send(&session, "Go on; $(rm -rf x)", &[]).unwrap().is_ok());
        assert_eq!(std::fs::read_to_string(c.dir.join("got")).unwrap(), format!("queue\n--thread\n{id}\n--message\nGo on; $(rm -rf x)\n"));
        assert_eq!(fake(1).send(&session, "Again", &[]).unwrap(), Err(Unsent::Away));
        assert_eq!(c.mail(&session).sent().len(), 1, "what Codex refused is not drawn as sent");
        let none = c.desk();
        none.codex.set(None).unwrap();
        assert_eq!(none.session(&session, None, None).unwrap()["reach"], "copy");
        assert_eq!(codex_thread(Path::new("rollout-1.jsonl")), None);
    }

    #[test]
    fn what_was_accepted_stays_accepted_until_it_happens_again() {
        let c = Computer::new("desk-off");
        let id = c.session("one", 9000, OPEN);
        let item = c.desk().session(&id, None, None).unwrap()["open"][0]["id"].as_str().unwrap().to_string();
        c.desk().off(&id, &item, true).unwrap();
        let count = || c.desk().sessions(None)["sessions"][0]["open"].clone();
        let j = c.desk().session(&id, None, None).unwrap();
        assert_eq!((&j["open"][0]["off"], &j["claim"], count()), (&json!(true), &json!(null), json!(0)));
        assert_eq!(c.desk().next().unwrap()["request"], "");
        c.desk().off(&id, &item, false).unwrap();
        assert_eq!(count(), 1);
        c.desk().off(&id, &item, true).unwrap();
        c.session("one", 9000, "e src/a.rs; + cargo test; e src/a.rs; s All tests pass.; t More; e src/a.rs; s Done.");
        assert_eq!(count(), 1, "a new edit opens it again");
    }

    #[test]
    fn a_later_session_can_settle_an_earlier_one() {
        let c = Computer::new("desk-later");
        let id = c.session("one", 9000, OPEN);
        let open = |c: &Computer| c.desk().session(&id, None, None).unwrap()["open"].as_array().unwrap().len();
        assert_eq!(open(&c), 1);
        c.session("two", 5000, "+ cargo test parser; s Done.");
        assert_eq!(open(&c), 1, "part of the suite says little about it");
        c.session("two", 5000, "+ cargo test; s Done.");
        assert_eq!(open(&c), 0);
        c.session("two", 20_000, "+ cargo test; s Done.");
        assert_eq!(open(&c), 1, "that run came before");
    }

    #[test]
    fn the_users_answer_about_a_command_counts_from_then_on() {
        let c = Computer::new("desk-answer");
        std::fs::write(c.repo.join(".holdback.toml"), "# mine\n").unwrap();
        let id = c.session("one", 9000, "e src/a.rs; + make check; s Done.");
        let desk = c.desk();
        let kinds = || desk.session(&id, None, None).unwrap()["open"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(kinds(), ["ask"]);
        assert!(desk.answer(&id, "rm -rf /", true).is_err(), "only what the page asked about");
        desk.answer(&id, "make check", true).unwrap();
        assert!(kinds().is_empty());
        desk.unanswer().unwrap();
        assert_eq!(kinds(), ["ask"]);
        assert_eq!(std::fs::read_to_string(c.repo.join(".holdback.toml")).unwrap(), "# mine\n");
        desk.answer(&id, "make check", false).unwrap();
        assert_eq!(kinds(), ["none"]);
        assert!(desk.unanswer().is_ok() && desk.unanswer().is_err());
    }

    #[test]
    fn a_number_can_be_followed_and_dropped() {
        let c = Computer::new("desk-track");
        let id = c.session("one", 9000, "e src/a.rs; + ./load; s Done.");
        let desk = c.desk();
        let numbers = || desk.session(&id, Some(true), None).unwrap()["board"]["numbers"].as_array().unwrap().iter().map(|n| n["label"]["en"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert!(numbers().is_empty());
        let track = |goal| Track { label: "Jobs/s".into(), command: "load".into(), pattern: "ok".into(), goal };
        desk.track("Jobs/s", Some(track(None))).unwrap();
        desk.track("Jobs/s", Some(track(Some(5.0)))).unwrap();
        assert_eq!(numbers(), ["Jobs/s"]);
        assert_eq!(desk.tracked()[0].goal, Some(5.0));
        desk.track("Jobs/s", None).unwrap();
        assert!(numbers().is_empty());
    }

    #[test]
    fn the_end_of_a_turn_is_judged_with_the_words_the_record_does_not_hold_yet() {
        let c = Computer::new("desk-hint");
        let id = c.session("one", 60, "e src/a.rs; + cargo test; e src/a.rs");
        let (line, about) = c.desk().hint(&id, "All tests pass.").unwrap();
        assert_eq!(about, "Rerun cargo test");
        assert_eq!(line, "holdback: Rerun cargo test. Type /holdback:next to hand it to Claude");
        assert_eq!(c.desk().hint(&c.session("two", 60, CLEAN), "All tests pass."), None);
        // A subagent is still at work, so more is to come.
        assert_eq!(c.desk().hint(&c.session("three", 60, "e src/a.rs; + cargo test; A; ^e src/a.rs"), "All tests pass."), None);
        assert!(c.desk().hint(&c.session("four", 60, "e src/a.rs; + cargo test; A; ^e src/a.rs; ^s Done.; Z"), "All tests pass.").is_some());
        assert_eq!(c.desk().hint("/etc/passwd", "x"), None);
    }

    #[test]
    fn a_session_is_judged_again_only_when_something_changed() {
        let c = Computer::new("desk-cache");
        let id = c.session("one", 9000, CLEAN);
        let desk = c.desk();
        let view = || desk.one(&id, None).unwrap().1.view;
        let first = view();
        assert!(Arc::ptr_eq(&first, &view()));
        std::fs::create_dir_all(c.repo.join("src")).unwrap();
        std::fs::write(c.repo.join("src/a.rs"), "fn a() {}\n").unwrap();
        let second = view();
        assert!(!Arc::ptr_eq(&first, &second), "a file of the session changed");
        assert!(Arc::ptr_eq(&second, &view()));
        c.session("one", 9000, OPEN);
        assert_eq!(view().items.len(), 1);
    }

    #[test]
    fn looking_is_remembered_and_old_settings_go() {
        let c = Computer::new("desk-look");
        let id = c.session("one", 9000, CLEAN);
        let state = c.dir.join("state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("workbench.json"), json!({"sessions": {"old": {"off": ["x"], "at": c.now - KEEPS - 9}, "new": {"off": ["y"], "at": c.now}}}).to_string()).unwrap();
        c.desk().look(&id).unwrap();
        let kept = c.desk().saved();
        assert_eq!(kept["sessions"].as_object().unwrap().keys().collect::<Vec<_>>(), ["new", &id]);
        assert!(kept["sessions"][&id]["seen"].as_u64().unwrap() >= c.now);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&state.join("workbench.json").metadata().unwrap().permissions()) & 0o777, 0o600);
    }

    /// The number a user watches: work that gets done goes, and what a new edit breaks comes back.
    #[test]
    fn what_is_open_shrinks_and_grows_with_the_work() {
        let c = Computer::new("desk-threetwothree");
        std::fs::create_dir_all(c.repo.join(".github/workflows")).unwrap();
        let count = |script: &str| {
            let id = c.session("one", 9000, script);
            let j = c.desk().session(&id, None, None).unwrap();
            j["open"].as_array().unwrap().iter().map(|i| i["say"]["en"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let first = "e src/a.rs; e web/b.ts; e .github/workflows/ci.yml; + cargo test; - npm test; e src/a.rs; s Rounded the totals. All tests pass.";
        assert_eq!(count(first), ["fix npm test", "rerun cargo test", "revert ci.yml"]);
        let second = format!("{first}; t Rerun cargo test; + cargo test; s It passes.");
        assert_eq!(count(&second), ["fix npm test", "revert ci.yml"]);
        let third = format!("{second}; t Round the taxes too; e src/a.rs; s Rounded the taxes as well.");
        assert_eq!(count(&third), ["fix npm test", "rerun cargo test", "revert ci.yml"]);
        let fourth = format!("{third}; e web/b.ts; + npm test; + cargo test; r .github/workflows/ci.yml; s Everything passes.");
        assert_eq!(count(&fourth), Vec::<String>::new());
    }
}
