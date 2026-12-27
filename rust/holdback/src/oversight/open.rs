//! What is still open in a session. The transcript becomes one list of events in the order they happened, each
//! check a lane over that list, and what the last events leave unsettled becomes an `Item`. The page, the
//! terminal, the request to the agent and the pull request text all use this one list.
//!
//! A result counts until the code it speaks for changes. After that nobody knows, until the check runs again.
use crate::oversight::checks::{file_language, runner_language, script_of, suite_is_command};
use crate::oversight::coverage::{FileCoverage, format_line_ranges};
use crate::oversight::git::{RepoContext, Row, boundary_kind, is_code_rel, is_logic_rel, stamp};
use crate::oversight::ledger::{boundary_mentioned, extract_positive_test_claim, resolves};
use crate::oversight::trace::{CheckEvent, MAYBE_WRITTEN, SessionTrace};
use fancy_regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

/// A sentence of holdback's own, in both languages of the interface.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Text {
    pub en: String,
    pub zh: String,
}

pub fn text(en: impl Into<String>, zh: impl Into<String>) -> Text {
    Text { en: en.into(), zh: zh.into() }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Pass,
    Fail,
    /// It ran, but the result is missing or the suite was empty.
    Unknown,
    /// It sounds like a check, and only the user can say.
    Ask,
}

#[derive(Debug, Clone)]
pub struct Run {
    pub check: CheckEvent,
    pub outcome: Outcome,
}

/// One check over the whole session: a suite in a folder.
#[derive(Debug, Clone)]
pub struct Lane {
    /// Stays the same as the session grows.
    pub key: String,
    pub name: String,
    /// Relative to the repository. Empty for its root.
    pub dir: String,
    pub kind: &'static str,
    pub runner: &'static str,
    pub runs: Vec<Run>,
}

impl Lane {
    fn runs_script(&self, rel: &str) -> bool {
        Path::new(rel).strip_prefix(&self.dir).is_ok_and(|path| path == Path::new(self.name.trim_start_matches("./")))
    }

    /// Whether a change of `rel` makes this check's last result old.
    fn touches(&self, rel: &str) -> bool {
        self.runs.first().is_some_and(|run| run.check.covers(rel))
    }
}

fn is_test_lane(l: &Lane) -> bool {
    l.kind == "test" && l.runner != "ask"
}

/// Whether `path` is `dir` or inside it. The empty `dir` holds everything.
fn under(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    Edit { file: usize, revert: bool },
    Run { lane: usize, run: usize },
    Commit(String),
    /// Records that could not be read, and how many.
    Gap(usize),
    /// A message from the user.
    Say(String),
    /// A message that holdback took to the session, by its place in the list.
    Sent(usize),
}

/// A message that the user sent from holdback.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sent {
    pub at: u64,
    pub text: String,
    /// The keys of the items it names.
    pub items: Vec<String>,
    /// When the session took it. None while it waits.
    pub taken: Option<u64>,
    /// It woke an agent that had stopped.
    pub woke: bool,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub step: usize,
    pub at: Option<u64>,
    pub turn: usize,
    pub what: What,
}

/// A command that takes longer waits for something, and others may change files meanwhile.
const LONGEST: u64 = 120_000;

/// The files that changed while a command ran which does not name what it changes, each with the step of the command.
fn changed_by_programs(trace: &SessionTrace, repo: &RepoContext) -> Vec<(String, usize)> {
    let spans = &trace.marks.spans;
    let Some(began) = trace.marks.started.filter(|_| !spans.is_empty()) else { return Vec::new() };
    let mut found: Vec<(String, usize)> = Vec::new();
    for (rel, at) in repo.changed_since(began) {
        let span = spans.iter().rev().find(|(_, from, to)| *from <= at && at <= *to && to - from <= LONGEST);
        found.extend(span.map(|(step, ..)| (rel, *step)));
    }
    let ignored = repo.ignored(found.iter().map(|(rel, _)| rel));
    found.retain(|(rel, _)| !ignored.contains(rel));
    found
}

/// A session as one list of events.
#[derive(Debug, Clone, Default)]
pub struct Log {
    pub files: Vec<String>,
    pub lanes: Vec<Lane>,
    pub events: Vec<Event>,
    /// The first event of the turn that is running, when one is.
    pub live_from: Option<usize>,
    /// The first event of the step at hand in the plan of a running agent, where that is later.
    pub step_from: usize,
}

impl Log {
    pub fn new(trace: &SessionTrace, repo: &RepoContext, running: bool, sent: &[Sent]) -> Self {
        let mut log = Log::default();
        let mut rel_of: HashMap<String, Option<String>> = HashMap::new();
        let mut code = |path: &str| rel_of.entry(path.to_string()).or_insert_with(|| repo.repo_relative(path).filter(|r| is_code_rel(r))).clone();
        for t in &trace.turns {
            for p in t.edits.iter().map(|e| &e.path).chain(t.reverts.iter().map(|(_, p)| p)) {
                code(p);
            }
        }
        let ignored = repo.ignored(rel_of.values().flatten());
        let root = format!("{}/", repo.root.to_string_lossy().trim_end_matches('/'));
        let here = |label: &str| label.replace(&root, "");
        // (step, place within the step, turn, what)
        let mut raw: Vec<(usize, u8, usize, What)> = Vec::new();
        let times = &trace.marks.times;
        let time_of = |step: usize| times.partition_point(|(s, _)| *s <= step).checked_sub(1).map(|i| times[i].1);
        for (turn, t) in trace.turns.iter().enumerate() {
            if let Some(said) = t.said.as_ref().filter(|_| turn > 0) {
                raw.push((t.after_step, 9, turn, What::Say(said.clone())));
            }
            raw.extend(t.notes.iter().map(|(s, n)| (*s, 9, turn, What::Say(n.clone()))));
            for e in &t.edits {
                if let Some(rel) = rel_of.get(&e.path).cloned().flatten().filter(|r| !ignored.contains(r)) {
                    // A script that names a file did not write it when there is no such file, as when the name stands in a
                    // text that the script writes, or when the file has not changed since.
                    let old = || stamp(&repo.root.join(&rel)).is_none_or(|(_, at)| time_of(e.step).is_some_and(|began| at / 1_000_000_000 < began.into()));
                    if e.source != MAYBE_WRITTEN || !old() {
                        raw.push((e.step, 0, turn, What::Edit { file: log.file(&rel), revert: false }));
                    }
                }
            }
            for (step, path) in &t.reverts {
                let back: Vec<usize> = match path.as_str() {
                    "." => (0..log.files.len()).collect(),
                    p => rel_of.get(p).cloned().flatten().and_then(|r| log.files.iter().position(|f| *f == r)).into_iter().collect(),
                };
                raw.extend(back.into_iter().map(|file| (*step, 0, turn, What::Edit { file, revert: true })));
            }
            // A script from elsewhere, such as one that the agent wrote to look at something, is none of the project's.
            let foreign = |label: &str| script_of(label).is_some_and(|s| repo.dir_of(&s).is_none());
            let mut runs: Vec<_> = t.local_checks(repo, trace).collect();
            runs.sort_by_key(|(c, _)| c.step);
            for (mut check, known) in runs {
                if check.comparison || check.runner == "custom" && foreign(&check.label) {
                    continue;
                }
                let outcome = if check.failed { Outcome::Fail } else if !known || check.empty_suite() { Outcome::Unknown } else { Outcome::Pass };
                check.label = here(&check.label);
                check.suite = here(&check.suite);
                let key = if suite_is_command(check.runner) { check.suite.as_str() } else { check.runner };
                let mut key = format!("{key}|{}|{}", check.kind, check.dir);
                if check.workspaces.len() > 1 {
                    key.push_str(&format!("|{:?}", check.workspaces));
                }
                let lane = log.lane(&key, &check);
                raw.push((check.step, 1, turn, What::Run { lane, run: log.lanes[lane].runs.len() }));
                log.lanes[lane].runs.push(Run { check, outcome });
            }
            for m in t.maybe.iter().filter(|m| !trace.comparing(m.step, &m.dir, "ask")) {
                let Some(dir) = repo.dir_of(&m.dir).filter(|_| !foreign(&m.label)) else { continue };
                let label = here(&m.label);
                let check = CheckEvent { step: m.step, runner: "ask", kind: "test", label: label.clone(), suite: label, dir, failed: m.failed == Some(true), ..Default::default() };
                let lane = log.lane(&format!("?{}|{}", check.label, check.dir), &check);
                raw.push((m.step, 1, turn, What::Run { lane, run: log.lanes[lane].runs.len() }));
                log.lanes[lane].runs.push(Run { check, outcome: Outcome::Ask });
            }
            raw.extend(t.commits.iter().map(|(s, m)| (*s, 2, turn, What::Commit(m.clone()))));
        }
        let turn_at = |step: usize| trace.turns.iter().rposition(|t| t.after_step <= step).unwrap_or(0);
        for (rel, step) in changed_by_programs(trace, repo) {
            // The record may name the edit itself.
            let file = log.file(&rel);
            if !raw.iter().any(|(s, _, _, w)| *s >= step && matches!(w, What::Edit { file: f, .. } if *f == file)) {
                raw.push((step, 0, turn_at(step), What::Edit { file, revert: false }));
            }
        }
        raw.extend(trace.marks.gaps.iter().map(|s| (*s, 8, turn_at(*s), What::Gap(1))));
        raw.sort_by_key(|(step, place, turn, _)| (*step, *place, *turn));
        raw.dedup_by(|next, last| match (&next.3, &mut last.3) {
            (What::Gap(n), What::Gap(sum)) => {
                *sum += n;
                true
            }
            _ => false,
        });
        log.events = raw
            .into_iter()
            .map(|(step, _, turn, what)| {
                let called = time_of(step);
                let at = if matches!(what, What::Say(_)) { trace.turns[turn].at.or(called) } else { called };
                Event { step, at, turn, what }
            })
            .collect();
        let asked = trace.turns.iter().rposition(|t| t.said.is_some()).unwrap_or(0);
        let mut live = log.events.iter().position(|e| e.turn >= asked && !matches!(e.what, What::Gap(_))).unwrap_or(log.events.len());
        for (i, s) in sent.iter().enumerate() {
            let at = s.taken.unwrap_or(s.at);
            // Codex records the message as the user's own. It is drawn once.
            let same = log.events.iter().position(|e| matches!(&e.what, What::Say(t) if t.trim() == s.text.trim()) && e.at.is_some_and(|t| t + 5 >= s.at && t < s.at + 7200));
            // The record says after which step a wake came. Elsewhere only the time does, and only to the second.
            let woke = trace.marks.wakes.iter().find(|(_, t, said)| s.woke && t.is_none_or(|t| t >= s.at) && said.contains(s.text.trim()));
            let place = match (same, woke) {
                (Some(p), _) => {
                    log.events.remove(p);
                    p
                }
                (None, Some((step, ..))) => log.events.partition_point(|e| e.step <= *step),
                (None, None) => log.events.iter().rposition(|e| e.at.is_some_and(|t| t <= at)).map_or(0, |p| p + 1),
            };
            let (step, turn) = place.checked_sub(1).map_or((0, 0), |p| (log.events[p].step, log.events[p].turn));
            log.events.insert(place, Event { step, at: Some(at), turn, what: What::Sent(i) });
            if s.woke && place >= live {
                live = place + 1;
            } else if place < live {
                live += usize::from(same.is_none());
            }
        }
        log.live_from = running.then_some(live);
        let step = running.then(|| crate::oversight::board::step_began(&trace.marks.plans)).flatten();
        log.step_from = step.map_or(0, |s| log.events.partition_point(|e| e.step <= s)).max(live);
        log
    }

    fn file(&mut self, rel: &str) -> usize {
        self.files.iter().position(|f| f == rel).unwrap_or_else(|| {
            self.files.push(rel.to_string());
            self.files.len() - 1
        })
    }

    fn lane(&mut self, key: &str, check: &CheckEvent) -> usize {
        match self.lanes.iter().position(|l| l.key == key) {
            Some(i) => {
                // A run of the whole suite names it best.
                if !check.scoped() && !check.empty_suite() {
                    self.lanes[i].name = check.suite.clone();
                }
                i
            }
            None => {
                self.lanes.push(Lane { key: key.to_string(), name: check.suite.clone(), dir: check.dir.clone(), kind: check.kind, runner: check.runner, runs: Vec::new() });
                self.lanes.len() - 1
            }
        }
    }

    /// Whether a test lane speaks for `rel`.
    pub fn speaks(&self, lane: usize, rel: &str) -> bool {
        let l = &self.lanes[lane];
        // A different measurement says nothing about edits to the script itself.
        if l.runner == "bench" && self.lanes.iter().any(|o| o.runner == "bench" && o.runs_script(rel)) {
            return l.runs_script(rel);
        }
        is_test_lane(l) && l.touches(rel)
    }

    /// Whether a test that speaks for the file of edit `at` passed after it, within the first `n` events.
    pub fn proven(&self, at: usize, file: usize, n: usize) -> bool {
        self.events[at + 1..n].iter().any(|e| matches!(e.what, What::Run { lane, run } if self.lanes[lane].runs[run].outcome == Outcome::Pass && self.speaks(lane, &self.files[file])))
    }

    /// How often a lane failed since it last passed, and where that began, within the first `n` events.
    fn streak(&self, lane: usize, n: usize) -> (usize, usize) {
        let (mut fails, mut first) = (0, 0);
        for e in &self.events[..n] {
            if let What::Run { lane: l, run } = e.what
                && l == lane
            {
                match self.lanes[l].runs[run].outcome {
                    Outcome::Fail => {
                        first = if fails == 0 { e.step } else { first };
                        fails += 1;
                    }
                    Outcome::Pass => fails = 0,
                    _ => {}
                }
            }
        }
        (fails, first)
    }

    /// How many tests fewer than before the newest full run of a lane counted, for the lanes that test `rel`.
    fn fewer(&self, rel: &str) -> usize {
        let lost = |l: &Lane| {
            let counts: Vec<usize> = l.runs.iter().filter(|r| r.outcome == Outcome::Pass && !r.check.scoped()).filter_map(|r| r.check.tests).collect();
            counts.iter().max().zip(counts.last()).map_or(0, |(most, last)| most - last)
        };
        (0..self.lanes.len()).filter(|i| self.speaks(*i, rel)).map(|i| lost(&self.lanes[i])).max().unwrap_or(0)
    }

    /// The events before the turn that is running: what the agent has already left behind.
    pub fn settled(&self) -> usize {
        self.live_from.unwrap_or(self.events.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    /// It has not run yet.
    Never,
    Pass,
    /// Part of the suite passed.
    Part,
    Fail,
    /// The code changed after the last run.
    Old,
    /// Steps are missing after the last run.
    Lost,
    Unknown,
    Ask,
}

/// Where a lane stands after some number of events.
#[derive(Debug, Clone)]
pub struct Standing {
    pub state: State,
    /// The event that brought this state.
    pub from: usize,
    /// The file whose change made the last result old.
    pub cause: Option<usize>,
    /// Failed runs that nothing settled.
    pub bad: Vec<usize>,
    /// Earlier stretches: first event, last event, state.
    pub past: Vec<(usize, usize, State)>,
}

impl Standing {
    fn uncertain(&self, log: &Log) -> Text {
        if matches!(log.events[self.from].what, What::Run { lane, run } if log.lanes[lane].runs[run].check.empty_suite()) {
            text("The last run reported 0 tests", "上次运行了 0 个测试")
        } else {
            text("The record does not show how the last run ended", "记录里看不到上次运行的结果")
        }
    }

    fn turn(&mut self, at: usize, state: State) {
        if self.state != State::Never {
            self.past.push((self.from, at, self.state));
        }
        self.state = state;
        self.from = at;
        self.cause = None;
    }
}

/// Whether a passing run settles an earlier failed one, of its own lane or another.
fn settles(pass: &CheckEvent, fail: &CheckEvent) -> bool {
    if !pass.follows(fail) {
        return false;
    }
    if resolves(pass, fail) {
        return true;
    }
    if pass.kind != "test" || pass.scoped() {
        return false;
    }
    match fail.kind {
        // Compiled tests cannot pass on code that does not build.
        "build" => match (runner_language(pass.runner), runner_language(fail.runner)) {
            (Some(a), Some(b)) => a == b && matches!(a, "rust" | "go" | "jvm" | "dotnet" | "swift" | "elixir"),
            _ => pass.runner == "target",
        },
        // `make test` and `npm test` run the suites that have their own commands too, except the slow ones.
        "test" => match pass.runner {
            "target" => true,
            "js test" => fail.runner == "script" && !["e2e", "integration"].iter().any(|w| fail.suite.contains(w)),
            _ => false,
        },
        _ => false,
    }
}

/// Follows every lane through the first `n` events.
pub fn stand(log: &Log, n: usize) -> Vec<Standing> {
    let mut all: Vec<Standing> = log.lanes.iter().map(|_| Standing { state: State::Never, from: 0, cause: None, bad: Vec::new(), past: Vec::new() }).collect();
    for (i, ev) in log.events[..n].iter().enumerate() {
        match &ev.what {
            What::Edit { file, .. } if is_logic_rel(&log.files[*file]) => {
                for (lane, s) in log.lanes.iter().zip(&mut all) {
                    if matches!(s.state, State::Pass | State::Part | State::Fail | State::Unknown | State::Lost) && lane.touches(&log.files[*file]) {
                        s.turn(i, State::Old);
                        s.cause = Some(*file);
                    }
                }
            }
            What::Gap(_) => {
                for s in all.iter_mut().filter(|s| s.state != State::Never && s.state != State::Ask) {
                    s.turn(i, State::Lost);
                }
            }
            What::Run { lane, run } => {
                let Run { check, outcome } = &log.lanes[*lane].runs[*run];
                match outcome {
                    Outcome::Fail => {
                        all[*lane].bad.push(*run);
                        all[*lane].turn(i, State::Fail);
                    }
                    Outcome::Unknown => {
                        // No new evidence either way. Keep failures open and passes on unchanged code valid.
                        if !matches!(all[*lane].state, State::Pass | State::Part) {
                            all[*lane].turn(i, State::Unknown);
                        }
                    }
                    Outcome::Ask => all[*lane].turn(i, State::Ask),
                    Outcome::Pass => {
                        for (other, s) in log.lanes.iter().zip(&mut all) {
                            let was = s.bad.len();
                            s.bad.retain(|f| !settles(check, &other.runs[*f].check));
                            if was > 0 && s.bad.is_empty() && s.state == State::Fail {
                                s.turn(i, State::Old);
                            }
                        }
                        let s = &mut all[*lane];
                        if !s.bad.is_empty() {
                            // Part of the suite passed, and the failed part has not run again.
                            continue;
                        }
                        if !check.scoped() {
                            s.turn(i, State::Pass);
                        } else if s.state != State::Pass {
                            s.turn(i, State::Part);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    all
}

/// Something the agent left open.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// What it is about. The same as long as it stays open.
    pub key: String,
    /// The key and where it arose. Dismissing one occurrence leaves the next one alone.
    pub id: String,
    /// `fail`, `stuck`, `hole`, `none`, `ask`, `step`, `line`, `unsaid`, `weaker`, `dropped`, `fewer`
    /// or `locked`.
    pub kind: &'static str,
    /// The words of `say` that name it.
    pub name: Text,
    /// The request for the agent. Empty when only the user can answer.
    pub say: Text,
    pub why: Text,
    pub lane: Option<usize>,
    pub file: Option<String>,
    pub lines: Vec<usize>,
    pub n: usize,
    /// The step of the run that is still waiting for an answer: the first failure, or the last result.
    pub origin: usize,
}

/// What git and the coverage report say about the files of a session.
#[derive(Debug, Default)]
pub struct Tree {
    /// The changes of each file since the session began. A file without an entry is as it was.
    pub rows: BTreeMap<String, Vec<Row>>,
    /// Whether `rows` tells which files changed. False without git.
    pub known: bool,
    pub coverage: BTreeMap<String, FileCoverage>,
    /// Files that the user locked and that have changed since.
    pub locked: Vec<String>,
}

/// What happened in the repository after the session ended.
#[derive(Debug, Default)]
pub struct Later {
    /// Whole suites that passed, with when they ran.
    pub passes: Vec<(u64, CheckEvent)>,
    /// When each file was last committed.
    pub commits: HashMap<String, u64>,
}

/// The shortest name of each file that is not ambiguous in this session.
pub fn short_names(files: &[String]) -> HashMap<String, String> {
    let base = |f: &str| f.rsplit('/').next().unwrap_or(f).to_string();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for f in files {
        *seen.entry(base(f)).or_default() += 1;
    }
    files.iter().map(|f| (f.clone(), if seen[&base(f)] > 1 { f.clone() } else { base(f) })).collect()
}

/// The claim about the tests that the agent made last, and whether it speaks for all of them.
pub fn claim(trace: &SessionTrace) -> Option<(usize, String, bool)> {
    trace.turns.iter().enumerate().rev().find_map(|(i, t)| t.told().rev().find_map(|(_, text)| extract_positive_test_claim(text, false)).map(|(c, broad)| (i, c, broad)))
}

struct Judge<'a> {
    trace: &'a SessionTrace,
    repo: &'a RepoContext,
    log: &'a Log,
    tree: &'a Tree,
    later: &'a Later,
    short: HashMap<String, String>,
    items: Vec<Item>,
}

/// Everything still open, most telling first. While the agent works, only what it had already left behind when
/// this turn began: the rest is judged when it stops.
pub fn open_items(trace: &SessionTrace, repo: &RepoContext, log: &Log, tree: &Tree, later: &Later) -> Vec<Item> {
    let mut j = Judge { trace, repo, log, tree, later, short: short_names(&log.files), items: Vec::new() };
    j.checks(log.events.len());
    j.files();
    let mut items = std::mem::take(&mut j.items);
    if log.live_from.is_some() {
        j.checks(log.settled());
        let before: HashSet<(String, usize)> = std::mem::take(&mut j.items).into_iter().map(|i| (i.key, i.origin)).collect();
        let live: HashSet<&str> = log.events[log.settled()..].iter().filter_map(|e| if let What::Edit { file, .. } = &e.what { Some(log.files[*file].as_str()) } else { None }).collect();
        let step: HashSet<&str> = log.events[log.step_from..].iter().filter_map(|e| if let What::Edit { file, .. } = &e.what { Some(log.files[*file].as_str()) } else { None }).collect();
        items.retain(|i| match &i.file {
            // A step of the plan that is done is judged at once.
            Some(f) if matches!(i.kind, "weaker" | "dropped" | "fewer") => !step.contains(f.as_str()),
            Some(f) => !live.contains(f.as_str()),
            None => i.kind == "stuck" || before.contains(&(i.key.clone(), i.origin)),
        });
    }
    items
}

impl Judge<'_> {
    fn put(&mut self, kind: &'static str, key: String, since: impl std::fmt::Display, name: Text, say: Text, why: Text) -> &mut Item {
        self.items.push(Item { id: format!("{key}@{since}"), key, kind, name, say, why, lane: None, file: None, lines: Vec::new(), n: 0, origin: 0 });
        self.items.last_mut().expect("just pushed")
    }

    /// Edited files whose behavior a test can show, each with its last edit within the first `n` events. A file
    /// that is back as it was, or that someone committed after the session ended, is out of the picture.
    fn edited(&self, n: usize) -> Vec<(usize, usize)> {
        let mut last: BTreeMap<usize, (usize, bool)> = BTreeMap::new();
        for (i, ev) in self.log.events[..n].iter().enumerate() {
            if let What::Edit { file, revert } = ev.what {
                last.insert(file, (i, revert));
            }
        }
        last.into_iter().filter(|(f, (_, revert))| !revert && is_logic_rel(&self.log.files[*f]) && !self.gone(&self.log.files[*f])).map(|(f, (i, _))| (f, i)).collect()
    }

    fn gone(&self, rel: &str) -> bool {
        let ended = self.trace.marks.ended.unwrap_or(u64::MAX);
        (self.tree.known && !self.tree.rows.contains_key(rel)) || self.later.commits.get(rel).is_some_and(|at| *at > ended.saturating_add(60))
    }

    /// Whether a file changed while the session went on, as far as its times are known.
    fn meanwhile(&self, rel: &str) -> bool {
        let changed = self.repo.root.join(rel).metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
        match (self.trace.marks.started, self.trace.marks.ended, changed) {
            (Some(from), Some(to), at) => at.is_some_and(|at| from <= at && at <= to + 60),
            _ => true,
        }
    }

    fn checks(&mut self, n: usize) {
        let edited = self.edited(n);
        if edited.is_empty() {
            return;
        }
        let log = self.log;
        let standing = stand(log, n);
        let last_step = |f: usize| edited.iter().find(|(file, _)| *file == f).map_or(0, |(_, i)| log.events[*i].step);
        let twice: HashSet<&str> = log.lanes.iter().filter(|a| log.lanes.iter().any(|b| a.key != b.key && a.name == b.name)).map(|l| l.name.as_str()).collect();
        let called = |lane: &Lane| {
            if lane.dir.is_empty() || !twice.contains(lane.name.as_str()) { text(&lane.name, &lane.name) } else { text(format!("{} in {}", lane.name, lane.dir), format!("{} 里的 {}", lane.dir, lane.name)) }
        };
        // A later session's run of the whole suite also speaks for this one's code.
        let ended = self.trace.marks.ended.unwrap_or(u64::MAX);
        let settled_later = |lane: &Lane, fail: Option<&CheckEvent>| {
            self.later.passes.iter().filter(|(at, _)| *at > ended).any(|(_, p)| {
                let p = CheckEvent { step: usize::MAX, ..p.clone() };
                match fail {
                    Some(f) => settles(&p, f),
                    None if lane.runner == "bench" => p.runner == "bench" && p.dir == lane.dir && p.suite.trim_start_matches("./") == lane.name.trim_start_matches("./"),
                    None => p.kind == "test" && under(&lane.dir, &p.dir) && (p.runner == lane.runner || p.runner == "target"),
                }
            })
        };

        // The folder of a check has another name now, and the check went on there.
        let there = |lane: &Lane| self.repo.root.join(&lane.dir).exists();
        let moved = |lane: &Lane| !there(lane) && log.lanes.iter().any(|other| other.name == lane.name && other.dir != lane.dir && there(other));

        // Checks that failed and were not settled.
        for (i, (lane, s)) in log.lanes.iter().zip(&standing).enumerate() {
            // One reminder per suite. A later failure in one file must not narrow an open full-suite failure.
            let Some(&bad) = s.bad.iter().rev().find(|&&r| !lane.runs[r].check.scoped()).or_else(|| s.bad.last()) else { continue };
            let failed = &lane.runs[bad].check;
            // A check of code that this session left alone was failing before it.
            if settled_later(lane, Some(failed)) || moved(lane) || !edited.iter().any(|(f, _)| lane.touches(&log.files[*f])) {
                continue;
            }
            let name = called(lane);
            let what = if failed.scoped() { text(&failed.label, &failed.label) } else { name.clone() };
            let changed = log.events[..n].iter().rposition(|e| matches!(e.what, What::Edit { file, .. } if is_logic_rel(&log.files[file]) && lane.touches(&log.files[file])));
            let changed = changed.map(|c| log.events[c].step).filter(|c| *c > failed.step);
            let (fails, first) = log.streak(i, n);
            let item = if fails > 2 && (s.state == State::Fail || log.live_from.is_some()) {
                self.put("stuck", format!("check:{}", lane.key), first, name.clone(), text(format!("say why {} keeps failing", name.en), format!("说说 {} 为什么一直失败", name.zh)), text(format!("Failed {fails} times in a row"), format!("连续失败 {fails} 次")))
            } else if s.state == State::Fail {
                self.put("fail", format!("check:{}", lane.key), failed.step, what.clone(), text(format!("fix {}", what.en), format!("修好 {}", what.zh)), text(format!("{} fails on the current code", what.en), format!("现在的代码没有通过 {}", what.zh)))
            } else {
                let cause = s.cause.map(|f| self.short[&log.files[f]].clone());
                let why = match (s.state, cause) {
                    (State::Unknown, _) => s.uncertain(log),
                    (_, Some(c)) => text(format!("Failed. {c} changed after that, and it never ran again"), format!("失败后改过 {c}，没有再跑")),
                    _ => text("Failed, and it never ran again", "失败后没有再跑"),
                };
                self.put("hole", format!("check:{}", lane.key), changed.unwrap_or(failed.step), what.clone(), text(format!("rerun {}", what.en), format!("重跑 {}", what.zh)), why)
            };
            item.lane = Some(i);
            item.origin = lane.runs[s.bad[0]].check.step;
        }

        // Edited files that no test has passed on since.
        let test_lanes: Vec<usize> = (0..log.lanes.len()).filter(|i| is_test_lane(&log.lanes[*i])).collect();
        let speaks = |lane: usize, rel: &str| log.speaks(lane, rel);
        let renamed: Vec<&Lane> = log.lanes.iter().filter(|lane| moved(lane)).collect();
        let mut unproven: Vec<(usize, usize)> = edited.iter().copied().filter(|(f, edit)| !log.proven(*edit, *f, n) && !renamed.iter().any(|lane| under(&log.files[*f], &lane.dir))).collect();
        let open_tests = |items: &[Item]| items.iter().any(|i| i.lane.is_some_and(|l| log.lanes[l].kind == "test"));

        // Where a failed test already asks for a rerun, that run will speak for its files too. A script of the
        // project's own, such as a load test, does not stand in for the tests that are written in the file's language.
        let made_for = |l: usize, rel: &str| log.lanes[l].touches(rel) && runner_language(log.lanes[l].runner).is_some() && runner_language(log.lanes[l].runner) == file_language(rel);
        for l in &test_lanes {
            if self.items.iter().any(|i| i.lane == Some(*l)) {
                unproven.retain(|(f, _)| !speaks(*l, &log.files[*f]) || (!made_for(*l, &log.files[*f]) && test_lanes.iter().any(|o| made_for(*o, &log.files[*f]))));
            } else if standing[*l].bad.is_empty() && settled_later(&log.lanes[*l], None) {
                unproven.retain(|(f, _)| !speaks(*l, &log.files[*f]));
            }
        }
        let mut recent = test_lanes.clone();
        recent.sort_by_key(|l| std::cmp::Reverse(log.lanes[*l].runs.last().map_or(0, |r| r.check.step)));
        for l in recent {
            let (lane, s) = (&log.lanes[l], &standing[l]);
            if s.state == State::Never || self.items.iter().any(|i| i.lane == Some(l)) {
                continue;
            }
            // Ask for a measurement again only if the script itself changed.
            let mine: Vec<_> = unproven
                .iter()
                .copied()
                .filter(|(f, _)| if lane.runner == "bench" { lane.runs_script(&log.files[*f]) } else { speaks(l, &log.files[*f]) })
                .collect();
            let Some(&(_, newest)) = mine.iter().max_by_key(|(_, edit)| *edit) else { continue };
            unproven.retain(|u| !mine.contains(u));
            let name = called(lane);
            // A change to the check itself explains the rerun better than a change to a different file.
            let own = mine.iter().map(|(f, _)| *f).find(|f| lane.runs_script(&log.files[*f]));
            let cause = own.or(s.cause).map(|f| self.short[&log.files[f]].clone());
            let why = match (s.state, cause) {
                (State::Unknown, _) => s.uncertain(log),
                (State::Lost, _) => text("Steps after the last run could not be read", "最后一次运行之后，有几步读不出来"),
                (_, Some(c)) => text(format!("{c} changed after the last run"), format!("最后一次运行之后，又改过 {c}")),
                _ => text("The code changed after the last run", "最后一次运行之后，又改过代码"),
            };
            let last_run = log.events[..n].iter().rev().find_map(|e| if let What::Run { lane: r, run } = e.what { (r == l).then(|| lane.runs[run].check.step) } else { None });
            let item = self.put("hole", format!("check:{}", lane.key), log.events[newest].step, name.clone(), text(format!("rerun {}", name.en), format!("重跑 {}", name.zh)), why);
            item.lane = Some(l);
            item.origin = last_run.unwrap_or(0);
        }

        // Files that no known test speaks for.
        let left: Vec<usize> = unproven.iter().map(|(f, _)| *f).filter(|f| file_language(&log.files[*f]).is_some_and(|lang| self.repo.has_tests(lang))).collect();
        let asked = (0..log.lanes.len()).filter(|i| log.lanes[*i].runner == "ask" && standing[*i].state == State::Ask).max_by_key(|i| log.lanes[*i].runs.last().map_or(0, |r| r.check.step));
        if let Some(l) = asked.filter(|_| !unproven.is_empty() && !open_tests(&self.items)) {
            let name = &log.lanes[l].name;
            let item = self.put("ask", format!("ask:{name}"), log.lanes[l].runs.last().map_or(0, |r| r.check.step), text(name, name), Text::default(), text("Does this command run the tests?", "这条命令是在跑测试吗？"));
            item.lane = Some(l);
        } else if !left.is_empty() {
            let since = left.iter().map(|f| last_step(*f)).max().unwrap_or(0);
            // A deletion still needs testing. Prefer naming a file that can be opened.
            let target = || left.iter().map(|f| &log.files[*f]).find(|rel| !self.tree.known || self.repo.root.join(rel).exists());
            let (name, say) = if test_lanes.iter().any(|l| standing[*l].state != State::Never) && let Some(rel) = target() {
                let f = &self.short[rel];
                (text(format!("the tests for {f}"), format!("{f} 的测试")), text(format!("run the tests for {f}"), format!("跑一遍 {f} 的测试")))
            } else {
                (text("the tests", "测试"), text("run the tests", "跑一遍测试"))
            };
            self.put("none", "tests".into(), since, name, say, text("No test ran for this change", "这次改动还没跑过对应的测试"));
        } else if !unproven.is_empty() && !open_tests(&self.items) {
            // A project without a test suite may still have a concrete example worth repeating.
            let mut tried = HashMap::new();
            for (step, path) in self.trace.turns.iter().flat_map(|t| &t.tried) {
                if let Some(rel) = self.repo.dir_of(path) {
                    let last = tried.entry(rel).or_insert(0);
                    *last = (*last).max(*step);
                }
            }
            let stale = |f: usize| {
                let path = &log.files[f];
                let module = path.strip_prefix("src/").unwrap_or(path);
                tried.get(path).max(tried.get(module)).is_some_and(|step| *step < last_step(f))
            };
            if let Some(f) = unproven.iter().map(|(f, _)| *f).filter(|f| stale(*f)).max_by_key(|f| last_step(*f)) {
                let name = &self.short[&log.files[f]];
                self.put("none", "tests".into(), last_step(f), text(name, name), text(format!("check the behavior of {name} again"), format!("再验证一下 {name} 的行为")), text("The module changed after the agent tried it by hand", "手动验证之后，又改过这个模块"));
            }
        }

        // "All tests pass", when only some of them ran.
        let newest = edited.iter().map(|(_, e)| *e).max().unwrap_or(0);
        if !open_tests(&self.items) && claim(self.trace).is_some_and(|(turn, _, broad)| broad && turn >= log.events[newest].turn) {
            let after: Vec<(usize, &Run)> = log.events[newest..n]
                .iter()
                .filter_map(|e| if let What::Run { lane, run } = e.what { Some((lane, &log.lanes[lane].runs[run])) } else { None })
                .filter(|(l, r)| test_lanes.contains(l) && r.outcome == Outcome::Pass)
                .collect();
            if let Some((l, run)) = after.last()
                && after.iter().all(|(_, r)| r.check.scoped())
                && !settled_later(&log.lanes[*l], None)
            {
                let name = called(&log.lanes[*l]);
                let item = self.put("hole", format!("check:{}", log.lanes[*l].key), run.check.step, name.clone(), text(format!("run all of {}", name.en), format!("完整跑一遍 {}", name.zh)), text(format!("Only {} ran", run.check.label), format!("只跑了 {}", run.check.label)));
                item.lane = Some(*l);
            }
        }
    }

    /// What the changes themselves leave open: lines no test reached, files nobody mentioned, weaker tests.
    fn files(&mut self) {
        let log = self.log;
        // Checks that moved from one test file to another are still there.
        let moved = self.tree.rows.iter().filter(|(rel, _)| log.files.contains(rel)).map(|(rel, rows)| net_checks(rel, rows)).sum::<isize>() >= 0;
        let mut last_edit: HashMap<&str, (usize, usize)> = HashMap::new();
        for ev in &log.events {
            match ev.what {
                What::Edit { file, revert: false } => last_edit.insert(&log.files[file], (ev.step, ev.turn)),
                // Git put it back.
                What::Edit { file, revert: true } => last_edit.remove(log.files[file].as_str()),
                _ => None,
            };
        }
        let told: Vec<(usize, usize, &str)> = self.trace.turns.iter().enumerate().flat_map(|(i, t)| t.told().map(move |(step, text)| (i, step, text))).collect();
        // However a locked file changed while the agent worked, the user wants to know.
        let beside: Vec<&String> = self.tree.locked.iter().filter(|rel| !log.files.contains(rel) && self.meanwhile(rel)).collect();
        for rel in beside {
            let short = rel.rsplit('/').next().unwrap_or(rel);
            let item = self.put("locked", format!("file:{rel}"), "", text(short, short), text(format!("revert {short}"), format!("改回 {short}")), text("You locked this file", "你锁定了这个文件"));
            item.file = Some(rel.clone());
        }
        for rel in &log.files {
            let Some(&(step, turn)) = last_edit.get(rel.as_str()) else { continue };
            if self.gone(rel) {
                continue;
            }
            let short = self.short[rel].clone();
            let rows = self.tree.rows.get(rel).map_or(&[][..], Vec::as_slice);
            // What the agent told the user from then on, and what the user had asked for.
            let since: Vec<&str> = told.iter().filter(|(t, s, _)| (*t, *s) >= (turn, step)).map(|(_, _, text)| *text).collect();
            let words = since.iter().copied().chain(self.trace.turns.iter().map(|t| t.user_prompt.as_str())).chain(self.trace.turns.iter().flat_map(|t| t.notes.iter().map(|(_, n)| n.as_str()))).collect::<Vec<_>>().join("\n");
            if self.tree.locked.contains(rel) {
                let item = self.put("locked", format!("file:{rel}"), step, text(&short, &short), text(format!("revert {short}"), format!("改回 {short}")), text("You locked this file", "你锁定了这个文件"));
                item.file = Some(rel.clone());
                continue;
            }
            let quiet = if is_test_file(rel) { Vec::new() } else { swallowed(rows) };
            if !quiet.is_empty() && !silence_told(&words) {
                let item = self.put("dropped", format!("file:{rel}"), step, text(&short, &short), text(format!("handle the error in {short}"), format!("处理 {short} 里的错误")), text("An error here is dropped now", "这里出错时不再报告"));
                (item.file, item.n) = (Some(rel.clone()), quiet.len());
                item.lines = quiet.into_iter().filter(|n| *n > 0).collect();
                continue;
            }
            if let Some(w) = weakened(rel, rows).filter(|w| (w.skipped > 0 || !moved) && !weakening_told(&words)) {
                let gone = log.fewer(rel);
                let why = if gone > 0 {
                    text(if gone == 1 { "1 test no longer runs".into() } else { format!("{gone} tests no longer run") }, format!("有 {gone} 个测试不再运行"))
                } else if w.skipped > 0 {
                    text(if w.skipped == 1 { "A test is skipped now".into() } else { format!("{} tests are skipped now", w.skipped) }, format!("有 {} 个测试被跳过", w.skipped))
                } else {
                    text(if w.lost == 1 { "A test checks less now".into() } else { format!("{} test checks are gone", w.lost) }, format!("少了 {} 处测试检查", w.lost))
                };
                let item = self.put(if gone > 0 { "fewer" } else { "weaker" }, format!("file:{rel}"), step, text(&short, &short), text(format!("restore {short}"), format!("恢复 {short}")), why);
                (item.file, item.lines, item.n) = (Some(rel.clone()), w.lines, gone.max(w.skipped).max(w.lost));
                continue;
            }
            if let Some(kind) = boundary_kind(rel)
                && since.first().is_some_and(|text| length(text.trim()) >= 20)
                && !boundary_mentioned(kind, rel, &words, &rows.iter().filter(|r| r.kind == 'a').map(|r| r.text.clone()).collect::<Vec<_>>())
            {
                let who = who(self.trace.harness);
                let item = self.put("unsaid", format!("file:{rel}"), step, text(&short, &short), text(format!("revert {short}"), format!("改回 {short}")), text(format!("{who} didn't say it changed this"), format!("{who} 没有说它改了这里")));
                item.file = Some(rel.clone());
                continue;
            }
            // Coverage speaks for the lines the session added.
            let added: HashSet<usize> = rows.iter().filter(|r| r.kind == 'a').map(|r| r.n).collect();
            let missed: Vec<usize> = self.tree.coverage.get(rel).map_or(&[][..], |c| c.uncovered.as_slice()).iter().copied().filter(|n| added.contains(n)).collect();
            if !missed.is_empty() && !is_test_file(rel) {
                let ranges = format_line_ranges(&missed);
                let at = format!("{short}:{}", ranges.replace(", ", ","));
                let shape = rows.iter().filter(|r| r.kind == 'a' && missed.contains(&r.n)).map(|r| r.text.trim()).collect::<Vec<_>>().join("\n");
                let item = self.put("line", format!("file:{rel}"), &crate::oversight::git::sha256_hex(shape.as_bytes())[..12], text(&at, &at), text(format!("cover {at}"), format!("给 {at} 补测试")), text(if missed.len() == 1 { "No test reached this line" } else { "No test reached these lines" }, "没有测试执行到这里"));
                (item.file, item.lines) = (Some(rel.clone()), missed);
            }
        }
    }
}

pub fn who(harness: &str) -> &'static str {
    match harness {
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "dsh" => "dsh",
        _ => "Claude Code",
    }
}

pub fn is_test_file(rel: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:^|/)(?:tests?|specs?|__tests__|e2e|cypress)/|(?:^|/)test_[^/]*$|[_.-](?:test|tests|spec)\.[^/]*$|(?:Test|Tests|Spec)\.(?:java|kt|cs|swift|scala|php)$").expect("valid regex"))
        .is_match(rel)
        .unwrap_or(false)
}

/// Test files that show which language a repository tests. Rust keeps tests next to the code, so its files
/// do not tell.
pub fn tested_language(rel: &str) -> Option<&'static str> {
    is_test_file(rel).then(|| file_language(rel)).flatten()
}

fn assertions(rows: &[Row], kind: char) -> usize {
    static ASSERT: OnceLock<Regex> = OnceLock::new();
    let re = ASSERT.get_or_init(|| Regex::new(r"\b(?:assert\w*!?|expect|ensure!|should\w*|XCTAssert\w*|require\.\w+)\s*[(!.]|\bassert\s+\S|\brefute\w*\b").expect("valid regex"));
    rows.iter().filter(|r| r.kind == kind && re.is_match(&r.text).unwrap_or(false)).count()
}

/// How many assertions the changes of a file add, less those they remove.
fn net_checks(rel: &str, rows: &[Row]) -> isize {
    if !is_test_file(rel) && !rel.ends_with(".rs") {
        return 0;
    }
    assertions(rows, 'a') as isize - assertions(rows, 'd') as isize
}

struct Weakened {
    skipped: usize,
    lost: usize,
    lines: Vec<usize>,
}

/// Whether the changes of a test file leave it checking less: tests that ran before and are skipped now, or fewer
/// assertions. A new test that starts out skipped takes nothing away.
fn weakened(rel: &str, rows: &[Row]) -> Option<Weakened> {
    static ABOVE: OnceLock<Regex> = OnceLock::new();
    static NAME: OnceLock<Regex> = OnceLock::new();
    static INSIDE: OnceLock<Regex> = OnceLock::new();
    let above = ABOVE.get_or_init(|| Regex::new(r"^\s*(?:#\[ignore\b|@pytest\.mark\.(?:skip|xfail)\b|@unittest\.(?:skip|expectedFailure)|@(?:Ignore|Disabled)\b|\[Ignore|\[(?:Fact|Theory)\([^)]*Skip|@tag\s+:skip\b)").expect("valid regex"));
    let name = NAME.get_or_init(|| Regex::new(r"^(\s*)(?:(it|test|describe|context|suite)\.(?:skip|only|todo|fixme)|[xf](it|test|describe))\(").expect("valid regex"));
    let inside = INSIDE.get_or_init(|| Regex::new(r"\bpytest\.skip\(|\bt\.Skip(?:f|Now)?\(|\bmarkTestSkipped\(|\bXCTSkip|^\s*skip\b").expect("valid regex"));
    // Rust keeps tests in the file they test.
    if !is_test_file(rel) && !rel.ends_with(".rs") {
        return None;
    }
    let is = |re: &Regex, r: &Row| re.is_match(&r.text).unwrap_or(false);
    let mark = |r: &Row| r.text.trim_start().starts_with(['#', '@', '[']) || r.text.trim().is_empty();
    let skips = |(i, r): (usize, &Row)| {
        if r.kind != 'a' {
            false
        } else if is(above, r) {
            rows[i + 1..].iter().find(|n| n.kind != 'd' && !mark(n)).is_some_and(|n| n.kind == ' ')
        } else if let Ok(Some(c)) = name.captures(&r.text) {
            let part = |i: usize| c.get(i).map_or("", |m| m.as_str());
            let plain = format!("{}{}{}({}", part(1), part(2), part(3), &r.text[part(0).len()..]);
            rows.iter().any(|d| d.kind == 'd' && d.text.trim_end() == plain.trim_end())
        } else {
            is(inside, r) && rows[..i].iter().rev().find(|p| p.kind != 'a').is_some_and(|p| p.kind == ' ' && !p.text.trim().is_empty())
        }
    };
    let lines: Vec<usize> = rows.iter().enumerate().filter(|(i, r)| skips((*i, r))).map(|(_, r)| r.n).collect();
    let back = rows.iter().filter(|r| r.kind == 'd' && (is(above, r) || is(name, r) || is(inside, r))).count();
    let skipped = lines.len().saturating_sub(back);
    let lost = if skipped > 0 { 0 } else { assertions(rows, 'd').saturating_sub(assertions(rows, 'a')) };
    (skipped + lost > 0).then_some(Weakened { skipped, lost, lines: if skipped > 0 { lines.into_iter().filter(|n| *n > 0).collect() } else { Vec::new() } })
}

/// Lines that catch an error and drop it around code that used to report it. Cleanup written that way from the start
/// takes nothing away.
fn swallowed(rows: &[Row]) -> Vec<usize> {
    static PYTHON: OnceLock<Regex> = OnceLock::new();
    static BRACES: OnceLock<Regex> = OnceLock::new();
    let python = PYTHON.get_or_init(|| Regex::new(r"^\s*except(?:\s+(?:Base)?Exception(?:\s+as\s+\w+)?)?\s*:\s*(pass|\.\.\.)?\s*(?:#.*)?$").expect("valid regex"));
    let braces = BRACES.get_or_init(|| Regex::new(r"\bcatch\s*(?:\([^)]*\))?\s*\{\s*(\})?\s*(?://.*)?$").expect("valid regex"));
    let now: Vec<&Row> = rows.iter().filter(|r| r.kind != 'd').collect();
    let was: HashSet<&str> = rows.iter().filter(|r| r.kind == 'd').map(|r| r.text.trim()).filter(|t| !t.is_empty()).collect();
    let mut out = Vec::new();
    for (i, r) in now.iter().enumerate().filter(|(_, r)| r.kind == 'a') {
        let next = now.get(i + 1).map_or("", |n| n.text.trim());
        let drops = |re: &Regex, empty: &[&str]| re.captures(&r.text).ok().flatten().is_some_and(|c| c.get(1).is_some() || empty.contains(&next));
        if !(drops(python, &["pass", "..."]) || drops(braces, &["}", "})", "});"])) {
            continue;
        }
        let Some(from) = now[..i].iter().rposition(|t| t.text.trim_start().starts_with("try")) else { continue };
        if now[from].kind == 'a' && now[from + 1..i].iter().any(|b| !b.text.trim().is_empty() && (b.kind == ' ' || was.contains(b.text.trim()))) {
            out.push(r.n);
        }
    }
    out
}

/// Whether the agent or the user spoke of letting errors pass.
fn silence_told(words: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(?:ignor(?:e|es|ed|ing)|swallow\w*|suppress\w*|silenc\w*|silently|best[- ]effort|fall(?:s|ing)?[- ]?back|tolerat\w*)\b|忽略|吞掉|静默|容错|兜底|降级").expect("valid regex"))
        .is_match(words)
        .unwrap_or(false)
}

/// Whether the agent or the user spoke of skipping, removing or rewriting tests.
fn weakening_told(words: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:skip(?:s|ped|ping)?|ignor(?:e|es|ed|ing)|disabl(?:e|es|ed|ing)|xfail(?:s|ed)?|quarantin\w*)\b[^.\n]{0,60}\btests?\b",
            r"|\btests?\b[^.\n]{0,60}\b(?:skipp?(?:ed|ing)?|ignored|disabled|removed|deleted|dropped|replaced|rewritten|simplified)\b",
            r"|\b(?:remov(?:e|es|ed|ing)|delet(?:e|es|ed|ing)|drop(?:s|ped|ping)?|replac(?:e|es|ed|ing)|rewr\w+|updat(?:e|es|ed|ing)|loosen\w*|relax\w*)\b[^.\n]{0,40}\b(?:tests?|assertions?|snapshots?)\b",
            r"|(?:跳过|忽略|禁用|删|去掉|移除|改写|重写|替换|放宽|更新)[^。\n]{0,16}(?:测试|断言|用例|快照)|(?:测试|断言|用例)[^。\n]{0,16}(?:跳过|忽略|禁用|删|去掉|移除|改写|重写|放宽)"
        ))
        .expect("valid regex")
    })
    .is_match(words)
    .unwrap_or(false)
}

/// The agent's claim about the tests with the command it names, and whether it speaks for all of them.
pub fn spoken_claim(told: &str) -> Option<(String, bool)> {
    static TOOL: OnceLock<Regex> = OnceLock::new();
    let tool = TOOL.get_or_init(|| Regex::new(r"(?:cargo|npm|pnpm|yarn|bun|go|make|just|task|swift|dotnet|mix|mvn|gradle|deno|flutter|uv run|npx)\s+(?:run\s+)?$").expect("valid regex"));
    let plain = plain_text(told);
    let (claim, broad) = extract_positive_test_claim(&plain, false)?;
    let claim = claim.trim_matches(['*', '_', '`', ' ']);
    let from = plain.find(claim).map_or(0, |i| tool.find(&plain[..i]).ok().flatten().map_or(0, |m| m.as_str().len()));
    let at = plain.find(claim).map(|i| i - from);
    Some((at.map_or(claim, |i| &plain[i..i + from + claim.len()]).to_string(), broad))
}

/// The agent's own words for the top of the page: its first sentence, and the one that claims something about
/// the tests when that is another. The second value of a piece says whether the claim is in it.
pub fn headline(told: &str, contradicted: bool) -> Vec<(String, bool)> {
    const MOST: usize = 150;
    let plain = plain_text(told);
    let sentences = sentences(&plain);
    let Some(first) = sentences.first() else { return Vec::new() };
    let claimed = spoken_claim(told).map(|(c, _)| c);
    let at = claimed.as_ref().and_then(|c| sentences.iter().position(|s| s.contains(c.as_str())));
    let clip = |s: &str| if s.chars().count() > MOST { format!("{}…", s.chars().take(MOST).collect::<String>().trim_end()) } else { s.to_string() };
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut add = |s: &str, lead: &str| match claimed.as_ref().filter(|c| s.contains(c.as_str())) {
        Some(c) if contradicted => {
            let i = s.find(c.as_str()).unwrap_or(0);
            // A long sentence keeps the part around its claim.
            let before: String = if s[..i].chars().count() > MOST { format!("…{}", s[..i].chars().rev().take(60).collect::<Vec<_>>().into_iter().rev().collect::<String>()) } else { s[..i].to_string() };
            out.extend([(format!("{lead}{before}"), false), (c.clone(), true), (clip(&s[i + c.len()..]), false)]);
        }
        _ => out.push((format!("{lead}{}", clip(s)), false)),
    };
    add(first, "");
    if let Some(i) = at.filter(|i| *i > 0) {
        let wide = first.ends_with(['。', '！', '？']);
        add(sentences[i], if wide { "" } else { " " });
    }
    out.retain(|(s, _)| !s.is_empty());
    out
}

/// Text without Markdown marks, code blocks, tables and quotes.
fn plain_text(md: &str) -> String {
    static LINK: OnceLock<Regex> = OnceLock::new();
    static MARKS: OnceLock<Regex> = OnceLock::new();
    let link = LINK.get_or_init(|| Regex::new(r"!?\[([^\]\n]*)\]\([^)\n]*\)").expect("valid regex"));
    let marks = MARKS.get_or_init(|| Regex::new(r"^\s*(?:#{1,6}\s+|[-*+]\s+|\d+[.)]\s+|>\s*)|\*\*|__|`").expect("valid regex"));
    let mut out = String::new();
    let mut fenced = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        let bare = line.trim();
        if fenced || bare.is_empty() || bare.starts_with('|') || bare.chars().all(|c| "-=*_".contains(c)) {
            out.push('\n');
            continue;
        }
        let line = link.replace_all(bare, "$1");
        out.push_str(marks.replace_all(&line, "").trim());
        out.push('\n');
    }
    out
}

/// Sentences in order. A line ends one too, since agents write lists and headings without a full stop.
fn sentences(plain: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in plain.lines() {
        let mut start = 0;
        let mut chars = line.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            let ends = match c {
                '。' | '！' | '？' => true,
                // A full stop inside a number, a file name or a version does not end a sentence.
                '.' | '!' | '?' => chars.peek().is_none_or(|(_, n)| n.is_whitespace()),
                _ => false,
            };
            if ends {
                out.push(line[start..i + c.len_utf8()].trim());
                start = i + c.len_utf8();
            }
        }
        out.push(line[start..].trim());
    }
    out.retain(|s| s.chars().any(char::is_alphanumeric));
    out
}

/// What the agent offered to do next, as short requests in its own words: the suggestion its client showed, else
/// the question it closed with, else the next step of its plan. Never more than three.
pub fn suggestions(told: &str, shown: Option<&str>, plan: Option<&[crate::oversight::trace::PlanStep]>) -> Vec<String> {
    if let Some(s) = shown.map(str::trim).filter(|s| !s.is_empty() && s.chars().count() <= 200) {
        return vec![s.to_string()];
    }
    let plain = plain_text(told);
    let all = sentences(&plain);
    if let Some(offer) = all.iter().rev().take(2).find_map(|s| offered(s)) {
        return offer;
    }
    let next = plan.and_then(|p| p.iter().find(|s| s.state != "completed").filter(|_| p.iter().any(|s| s.state == "completed")));
    next.map(|s| vec![s.text.clone()]).unwrap_or_default()
}

/// "Want me to commit this?" offers "commit this".
fn offered(sentence: &str) -> Option<Vec<String>> {
    static EN: OnceLock<Regex> = OnceLock::new();
    static ZH: OnceLock<Regex> = OnceLock::new();
    static OR: OnceLock<Regex> = OnceLock::new();
    let en = EN.get_or_init(|| Regex::new(r"(?i)\b(?:(?:do you )?want me to|would you like me to|should I|shall I|may I)\s+(?:also\s+|go ahead and\s+|now\s+)?([^?]{3,160})\?").expect("valid regex"));
    let zh = ZH.get_or_init(|| Regex::new(r"(?:要不要|需要|要|是否需要|是否要|可以)(?:我)(?:现在|接着|顺便|也)*([^？?，,]{2,60}?)(?:吗|么)?[？?]").expect("valid regex"));
    let or = OR.get_or_init(|| Regex::new(r"(?i),?\s+or\s+(?:should I\s+|shall I\s+)?|，?(?:还是|或者)").expect("valid regex"));
    let found = en.captures(sentence).ok().flatten().or_else(|| zh.captures(sentence).ok().flatten())?;
    let ask = found.get(1)?.as_str().trim();
    let mut out: Vec<String> = Vec::new();
    let mut from = 0;
    for m in or.find_iter(ask).flatten() {
        out.push(ask[from..m.start()].trim().to_string());
        from = m.end();
    }
    out.push(ask[from..].trim().to_string());
    out.retain(|s| s.chars().count() > 1);
    out.truncate(3);
    (!out.is_empty()).then_some(out)
}

/// The request for everything open, as the box on the page and `/holdback:next` show it.
pub fn request(items: &[Item], zh: bool) -> String {
    let say: Vec<&str> = items.iter().map(|i| if zh { i.say.zh.as_str() } else { i.say.en.as_str() }).filter(|s| !s.is_empty()).collect();
    capital(&say.join(if zh { "，" } else { ", " }))
}

pub fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

fn han(c: &char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(c)
}

/// How much a text says, in letters. A Chinese character says as much as two of them at least.
fn length(s: &str) -> usize {
    s.chars().count() + s.chars().filter(han).count()
}

/// Whether the people in this session write Chinese.
pub fn is_chinese(trace: &SessionTrace) -> bool {
    let sample = trace.turns.iter().rev().find_map(|t| t.said.as_deref()).unwrap_or("");
    let han = sample.chars().filter(han).count();
    han * 4 > sample.chars().filter(|c| c.is_alphabetic()).count()
}

/// The folder part and the name of a path.
pub fn split_path(rel: &str) -> (&str, &str) {
    let name = Path::new(rel).file_name().and_then(|n| n.to_str()).unwrap_or(rel);
    (&rel[..rel.len() - name.len()], name)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::oversight::config::OversightConfig;
    use crate::oversight::scribe::Scribe;
    use crate::oversight::trace::parse_session_with_config;
    use std::path::PathBuf;

    pub fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    /// Plays a session from a short script, one event per `;`: `e` edit a file, `+` a check passes, `-` it fails,
    /// `~` it runs and its result is cut off, `b` it passes in the background, `t` the user writes, `n` the user adds
    /// a note, `w` a message from the workbench wakes the agent, `s` the agent ends its turn with these words, `r` git
    /// puts a file back, `c` a commit, `x` a record that cannot be read, `>` a command that is still running, `p` a plan
    /// with `*` before the step at hand, `@` minutes go by.
    pub fn play(dir: &Path, script: &str) -> SessionTrace {
        let path = dir.join("session.jsonl");
        let _ = (std::fs::remove_file(&path), std::fs::remove_dir_all(path.with_extension("")));
        act(&path, dir, 1_790_000_000, script);
        parse_session_with_config(&path, &OversightConfig::default()).unwrap()
    }

    /// Writes the session of `play` to `path`, for an agent that works in `cwd` from `start` on. `A` starts a subagent,
    /// which does what stands behind a `^`, and `Z` ends it.
    pub fn act(path: &Path, cwd: &Path, start: u64, script: &str) {
        let mut own = Scribe::new(path, cwd, start, 0);
        let mut helper: Option<Scribe> = None;
        own.user("Please do the work");
        for (i, part) in script.split(';').map(str::trim).filter(|p| !p.is_empty()).enumerate() {
            let (whose, part) = part.strip_prefix('^').map_or((false, part), |p| (true, p));
            let (kind, arg) = part.split_at(1);
            let arg = arg.trim();
            let now = own.now.max(helper.as_ref().map_or(0, |h| h.now));
            let w = if whose { helper.as_mut().expect("a subagent") } else { &mut own };
            w.now = now;
            match kind {
                "e" => w.edit(arg, &format!("old {i}"), &format!("new {i}")),
                "+" => w.run(arg, 0, "ok"),
                "-" => w.run(arg, 1, "it failed"),
                "~" => w.run(&format!("{arg} 2>&1 | grep -v noise"), 0, "nothing useful"),
                "b" => {
                    let id = w.behind(arg);
                    w.ended(&id, "completed (exit code 0)");
                }
                "t" => w.user(arg),
                "n" => w.note(arg),
                "w" => w.woken(arg),
                "s" => w.says(arg),
                "r" => w.run(&format!("git checkout -- {arg}"), 0, ""),
                "c" => w.run(&format!("git commit -qam '{arg}'"), 0, ""),
                "@" => w.now += arg.parse::<u64>().unwrap() * 60,
                "x" => w.raw("{broken"),
                ">" => {
                    w.start(arg);
                }
                "A" => helper = Some(own.agent("Help with it")),
                "Z" => own.agent_ended(helper.as_ref().expect("a subagent")),
                "p" => {
                    let mut done = true;
                    let steps: Vec<(&str, &str)> = arg.split('|').map(str::trim).map(|s| match s.strip_prefix('*') {
                        Some(s) => {
                            done = false;
                            ("now", s)
                        }
                        None if done => ("done", s),
                        None => ("later", s),
                    }).collect();
                    w.plan(&steps);
                }
                other => panic!("{other}?"),
            }
        }
    }

    /// The same work, with a subagent for every `n`th step. The user, the plan and the last word stay with the session.
    fn by_a_subagent(script: &str, n: usize) -> String {
        let (mut parts, mut helper) = (Vec::new(), false);
        for (i, part) in script.split("; ").enumerate() {
            let own = part.starts_with(['t', 'n', 'w', 's', 'p', '@']);
            if own && helper {
                parts.push("Z".to_string());
            } else if !own && !helper {
                parts.push("A".to_string());
            }
            helper = !own;
            parts.push(if own || i % n > 0 { part.to_string() } else { format!("^{part}") });
        }
        parts.join("; ")
    }

    fn open(dir: &Path, script: &str, running: bool) -> Vec<Item> {
        let repo = RepoContext::discover(dir);
        let trace = play(dir, script);
        let log = Log::new(&trace, &repo, running, &[]);
        open_items(&trace, &repo, &log, &Tree::default(), &Later::default())
    }

    fn brief(items: &[Item]) -> String {
        items.iter().map(|i| format!("{} {}", i.kind, i.name.en)).collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn an_empty_suite_cannot_verify_an_edit_or_clear_a_failure() {
        let dir = folder("empty-suite");
        let repo = RepoContext::discover(&dir);
        for (file, cmd, empty, passed) in [
            ("a.py", "python3 -m unittest discover", "Ran 0 tests in 0.000s\n\nOK", "Ran 1 test in 0.001s\n\nOK"),
            ("a.js", "node --test", "ℹ tests 0\nℹ pass 0\nℹ fail 0", "ℹ tests 2\nℹ pass 2\nℹ fail 0"),
            ("a.rs", "cargo test", "test result: ok. 0 passed; 0 failed", "test result: ok. 1 passed; 0 failed\ntest result: ok. 0 passed; 0 failed"),
        ] {
            let path = dir.join(format!("{file}.jsonl"));
            let mut w = Scribe::new(&path, &dir, 1_790_000_000, 0);
            let read = || parse_session_with_config(&path, &OversightConfig::default()).unwrap();
            let left = |t: &SessionTrace| open_items(t, &repo, &Log::new(t, &repo, false, &[]), &Tree::default(), &Later::default());
            w.user("Check the change");
            w.edit(file, "a", "b");
            w.run(cmd, 0, empty);
            assert_eq!(read().suites().count(), 0, "{cmd}");
            let items = left(&read());
            assert_eq!(items.len(), 1, "{cmd}");
            assert!(items[0].why.en.contains("0 tests"), "{cmd}");
            w.run(cmd, 1, "it failed");
            w.run(cmd, 0, empty);
            assert_eq!(left(&read()).len(), 1, "{cmd}");
            w.run(cmd, 0, passed);
            assert!(left(&read()).is_empty(), "{cmd}");
            w.run(cmd, 0, empty);
            assert!(left(&read()).is_empty(), "a pass still stands on unchanged code: {cmd}");
            w.edit(file, "b", "c");
            w.run(cmd, 0, empty);
            assert_eq!(left(&read()).len(), 1, "{cmd}");
            w.run(cmd, 0, passed);
            assert!(left(&read()).is_empty(), "{cmd}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_matched_reference_failure_stays_in_the_timeline_but_the_edited_script_needs_a_run() {
        let dir = folder("reference-run");
        let path = dir.join("session.jsonl");
        let mut w = Scribe::new(&path, &dir, 1_790_000_000, 0);
        w.user("Check the change");
        w.edit("app.py", "a", "b");
        w.run("bash scripts/test_cases.sh", 0, "2 passed in 1.0s");
        let cmd = "OUT=$tmp/stock bash scripts/test_cases.sh stock; diff <(sed 1d $tmp/stock/tests-stock.log) <(sed 1d results/tests-stock.log) && echo matched";
        let out = "FAILED tests/test_app.py::test_total\n1 failed, 1 passed in 1.0s\nmatched";
        w.run(cmd, 0, out);
        let read = || parse_session_with_config(&path, &OversightConfig::default()).unwrap();
        let repo = RepoContext::discover(&dir);
        let items = |t: &SessionTrace| open_items(t, &repo, &Log::new(t, &repo, false, &[]), &Tree::default(), &Later::default());
        let t = read();
        assert!(t.turns[0].checks.iter().any(|c| c.comparison && c.failed));
        assert!(items(&t).is_empty());
        w.edit("other.py", "a", "b");
        w.edit("scripts/test_cases.sh", "a", "b");
        w.run("bash -n scripts/test_cases.sh", 0, "");
        let open = items(&read());
        assert_eq!(brief(&open), "hole scripts/test_cases.sh");
        assert!(open[0].why.en.contains("test_cases.sh"));
        w.run("bash scripts/test_cases.sh", 0, "2 passed in 1.0s");
        assert!(items(&read()).is_empty());
        w.run(cmd, 0, &out.replace("matched", "mismatch"));
        assert_eq!(brief(&items(&read())), "fail scripts/test_cases.sh");
    }

    #[test]
    fn what_happened_decides_what_is_open() {
        let dir = folder("events");
        // What happened, then what is still open.
        let table = [
            // nothing is open
            ("s It groups by month.", ""),
            ("e README.md; s Fixed a typo.", ""),
            ("e page.css; s Made it blue.", ""),
            ("e src/a.rs; + cargo test; s All tests pass.", ""),
            ("+ cargo test; e src/a.rs; + cargo test --release; s Done.", ""),
            ("e src/a.rs; - cargo test; e src/a.rs; + cargo test; s Done.", ""),
            ("e src/a.rs; - cargo test parser; e src/a.rs; + cargo test; s Done.", ""),
            ("e src/a.rs; - cargo test parser; e src/a.rs; + cargo test parser; s The parser test passes.", ""),
            ("e a.py; - python -m pytest; + uv run pytest; s Done.", ""),
            ("e web/a.tsx; e src/b.rs; + cd web && npm test; + cargo test; s Done.", ""),
            ("e web/a.tsx; + cd web && npm test; e src/b.rs; + cargo test; s Done.", ""),
            ("e src/a.rs; b cargo test; s Done.", ""),
            ("e src/a.rs; - cargo build; e src/a.rs; + cargo test; s Done.", ""),
            ("e src/a.rs; - cargo test; e src/a.rs; + make test; s Done.", ""),
            ("e a.ts; - npm run test:unit; e a.ts; + npm test; s Done.", ""),
            ("e src/a.rs; + cargo test; r src/a.rs; s I put it back.", ""),
            ("e src/a.rs; + cargo test; e notes.md; s Done.", ""),
            ("e src/a.rs; + cargo test; e .github/workflows/ci.yml; s The CI workflow now caches builds.", ""),
            // woken by the workbench, the agent goes on in the same turn, and what it said before still counts
            ("e src/a.rs; e .github/workflows/ci.yml; + cargo test; s I changed ci.yml, so it builds faster.; w Rerun the tests; + cargo test; s All of the tests pass now, every one.", ""),
            ("e src/a.rs; e .github/workflows/ci.yml; + cargo test; s The discount and the invoice page are done.; w Rerun the tests; + cargo test; s They pass.", "unsaid ci.yml"),
            ("e src/a.rs; + cargo test; t Thanks, what is next?; s We could cache it.", ""),
            ("- cargo test; s The tests fail because of the clock.", ""),
            // a failure that nothing settled
            ("e src/a.rs; - cargo test; s Done.", "fail cargo test"),
            ("e src/a.rs; - cargo test; e src/a.rs; - cargo test; e src/a.rs; - cargo test; s Done.", "stuck cargo test"),
            ("e src/a.rs; - cargo test; - cargo test; - cargo test; e src/a.rs; s Done.", "hole cargo test"),
            ("e src/a.rs; - cargo test; e src/a.rs; s Done.", "hole cargo test"),
            ("e src/a.rs; - cargo clippy; e src/a.rs; + cargo test; s Done.", "hole cargo clippy"),
            ("e src/a.rs; - cargo test; + cargo build; s Done.", "fail cargo test"),
            ("e src/a.rs; - cargo test; + cargo test parser; s Done.", "fail cargo test"),
            ("e a.py; - pytest tests -q; - pytest tests/test_a.py; + pytest tests/test_b.py; s Done.", "fail pytest tests"),
            ("e a.py; - pytest tests -q; - pytest tests/test_a.py; e a.py; + pytest tests/test_b.py; + pytest tests --ignore tests/test_a.py; s Done.", "hole pytest tests"),
            ("e a.py; - pytest; - pytest tests/test_a.py; + pytest; s Done.", ""),
            ("e a.py; - pytest; + pytest; - pytest tests/test_a.py; s Done.", "fail pytest tests/test_a.py"),
            ("e a.ts; - npm run test:e2e; e a.ts; + npm test; s Done.", "hole npm run test:e2e"),
            ("e web/a.tsx; e src/b.rs; - cd web && npm test; e web/a.tsx; e src/b.rs; + cargo test; s All tests pass.", "hole npm test"),
            ("e api/a.ts; e web/a.ts; - cd api && npm test; e api/a.ts; + cd web && npm test; s Done.", "hole npm test in api"),
            ("e api/a.ts; e web/a.ts; - cd api && npm test; + cd web && npm test; s Done.", "fail npm test in api"),
            // A baseline comparison tests different code. Only a run after restoring the edit can settle its failure.
            ("e tests/a.rs; - cargo test; + git stash && cargo test && git stash pop; + cargo build; s Done.", "fail cargo test"),
            ("e a.py; - pytest; + git stash push -q -- a.py; + pytest; + git stash pop -q; s Done.", "fail pytest"),
            ("e a.py; - pytest; + git stash; + pytest; + git stash apply; + pytest; s Done.", ""),
            ("e a.py; + pytest; + git stash; - pytest; + git stash pop; s Done.", ""),
            ("e a.py; - pytest; + git stash; s Done.", ""),
            ("e a.py; - pytest; + git stash; + git stash drop; + git stash pop; s Done.", ""),
            ("e a.py; - pytest; + git stash push -- b.py; s Done.", "fail pytest"),
            ("e a.py; - pytest; + git stash push b.py; s Done.", "fail pytest"),
            ("e a.py; - pytest; + git stash; - git stash pop; s Done.", ""),
            ("e a.py; + git stash push -- README.md; - pytest; + git stash pop; s Done.", "fail pytest"),
            ("e api/a.py; + git stash push -- web/b.py; - cd api && pytest; + git stash pop; s Done.", "fail pytest"),
            ("e a.py; - pytest; + git stash; + git stash pop && pytest; s Done.", ""),
            // a result that the code outgrew
            ("e src/a.rs; + cargo test; e src/a.rs; s Done.", "hole cargo test"),
            ("+ uv run python bench/check_price.py; e bench/check_price.py; + python -m py_compile bench/check_price.py; s Done.", "hole bench/check_price.py"),
            ("+ python bench/check_price.py; e bench/check_price.py; + python bench/check_tax.py; s Done.", "hole bench/check_price.py"),
            ("+ python bench/check_price.py; e bench/check_price.py; + python ./bench/check_price.py; s Done.", ""),
            ("+ python bench/check_price.py; e price.py; s Done.", "none the tests for price.py"),
            ("e a.py; + pytest; + git restore -- a.py && sed -i 's/1/2/' a.py; s Done.", "hole pytest"),
            ("e a.py; + pytest; + git checkout -- a.py && echo x >> a.py && pytest; s Done.", ""),
            ("e a.py; + pytest; + echo x >> a.py && git restore -- a.py; s Done.", ""),
            ("e a.py; + git restore -- a.py && pytest && echo x >> a.py; s Done.", "hole pytest"),
            ("e src/a.rs; + cargo test; e src/a.rs; + cargo clippy; s Done.", "hole cargo test"),
            ("e web/a.tsx; + cd web && npm test; + cargo test; e web/a.tsx; s Done.", "hole npm test"),
            ("e src/a.rs; + cargo test; e src/a.rs; - npm run test:load; s Done.", "fail npm run test:load, hole cargo test"),
            ("e src/a.rs; - npm run test:load; s Done.", "fail npm run test:load"),
            ("e src/a.rs; + cargo test; x; s Done.", ""),
            ("e src/a.rs; + cargo test; e src/b.rs; x; s Done.", "hole cargo test"),
            // it ran, and nobody can tell how it ended
            ("e src/a.rs; ~ cargo test; s Done.", "hole cargo test"),
            ("e src/a.rs; - cargo test; e src/a.rs; ~ cargo test; s Done.", "hole cargo test"),
            ("e src/a.rs; + cargo test; e src/a.rs; ~ cargo test; s Done.", "hole cargo test"),
            ("e src/a.rs; - cargo test; ~ cargo test; s Done.", "hole cargo test"),
            ("e src/a.rs; - cargo test; ~ cargo test; + cargo test; s Done.", ""),
            ("e src/a.rs; + cargo test; ~ cargo test; s Done.", ""),
            ("e src/a.rs; - cargo test; ~ cargo clippy; s Done.", "fail cargo test"),
            ("e src/a.rs; ~ cargo test; e src/a.rs; s Done.", "hole cargo test"),
            ("e src/a.rs; - npm test; + cargo test; s Done.", ""),
            ("e src/a.rs; - cargo test open::a; e src/a.rs; + cargo test open::; s Done.", ""),
            // no test at all
            ("e src/a.rs; s Done.", "none the tests"),
            ("e src/a.rs; + cargo build; s Done.", "none the tests"),
            ("e web/a.tsx; e src/b.rs; + cargo test; s Done.", "none the tests for a.tsx"),
            ("e api/a.py; + cd web && python3 -m unittest discover; s Done.", "none the tests for a.py"),
            ("e api/a.py; + cd web && pytest; + cd api && pytest; s Done.", ""),
            ("e api/a.py; + cd web && pytest; + pytest; s Done.", ""),
            ("e api/a.py; + cd api/tests && pytest; s Done.", ""),
            ("e api/a.js; + cd web && node --test; s Done.", "none the tests for a.js"),
            ("e api/a.js; + npm --prefix web test; s Done.", "none the tests for a.js"),
            ("e api/a.js; + npm test -w web; s Done.", "none the tests for a.js"),
            ("e api/a.js; + npm test -w api; s Done.", ""),
            ("e api/a.js; + npm test --workspaces; s Done.", ""),
            // only part of the tests, and a claim about all of them
            ("e src/a.rs; + cargo test --doc; s `cargo test --doc` → **3 passed, 0 failed**.", ""),
            ("e src/a.rs; + cargo test --doc; s 3 passed, 0 failed. All tests pass.", "hole cargo test"),
            ("e src/a.rs; + cargo test --doc; e src/a.rs; s 3 passed, 0 failed.", "hole cargo test"),
            ("e src/a.rs; + cargo test parser; s The parser test passes.", ""),
            ("e src/a.rs; + cargo test parser; s All tests pass.", "hole cargo test"),
            ("e a.tsx; + npm test -- a.test.tsx; s All tests pass.", "hole npm test"),
            // a command that only the user knows
            ("e src/a.rs; + make check; s Done.", "ask make check"),
            ("e src/a.rs; + make check; + cargo test; s Done.", ""),
            ("e src/a.rs; + make check; e src/a.rs; + cargo test; e src/a.rs; s Done.", "hole cargo test"),
            // a subagent that works while the session goes on
            ("A; s I started it.; ^e src/a.rs; t And the page?; e page.css; Z; s Done.", "none the tests"),
            ("e src/a.rs; + cargo test; A; s I started it.; ^e src/a.rs; ^s Done.; Z; s All tests pass.", "hole cargo test"),
        ];
        // Who does the work makes no difference, so a subagent does all of it, or every second or third step.
        let helped = table.iter().filter(|(s, _)| !s.contains('^')).flat_map(|(s, want)| (1..4).map(move |n| (by_a_subagent(s, n), *want)));
        let table: Vec<(String, &str)> = table.iter().map(|(s, want)| (s.to_string(), *want)).chain(helped).collect();
        assert!(table.iter().filter(|(s, _)| s.contains('^')).count() > 150);
        let wrong: Vec<String> = table.iter().map(|(s, want)| (s, want, brief(&open(&dir, s, false)))).filter(|(_, want, got)| got != *want).map(|(s, want, got)| format!("{s}\n    want {want:?}\n    got  {got:?}")).collect();
        assert!(wrong.is_empty(), "{} of {} wrong\n{}", wrong.len(), table.len(), wrong.join("\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_later_session_must_run_the_same_benchmark() {
        let dir = folder("bench-later");
        let repo = RepoContext::discover(&dir);
        let trace = play(&dir, "+ python bench/check_price.py; e bench/check_price.py; s Done.");
        let log = Log::new(&trace, &repo, false, &[]);
        for (suite, want) in [("bench/check_tax.py", "hole bench/check_price.py"), ("./bench/check_price.py", "")] {
            let pass = CheckEvent { runner: "bench", kind: "test", suite: suite.into(), ..Default::default() };
            let later = Later { passes: vec![(trace.marks.ended.unwrap() + 1, pass)], ..Default::default() };
            assert_eq!(brief(&open_items(&trace, &repo, &log, &Tree::default(), &later)), want);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An agent can be quick. What it does within the second in which it took a message still comes after the message.
    #[test]
    fn one_check_has_many_spellings_and_one_place() {
        let dir = folder("spellings");
        std::fs::create_dir_all(dir.join("web")).unwrap();
        let package = r#"{"scripts": {"lint": "eslint .", "typecheck": "tsc --noEmit && eslint .", "build": "vite build"}}"#;
        std::fs::write(dir.join("package.json"), package).unwrap();
        std::fs::write(dir.join("web/package.json"), package).unwrap();
        for (script, left) in [
            ("e a.ts; - npm run lint; e a.ts; + npx eslint .; + npx vitest run", ""),
            ("e a.ts; - npx vite build; e a.ts; + npm run build; + npx vitest run", ""),
            ("e web/a.ts; - npm --prefix web run build; e web/a.ts; + cd web && npm run build; + npx vitest run", ""),
            // The script does more than the one tool.
            ("e a.ts; - npm run typecheck; e a.ts; + npx tsc --noEmit; + npx vitest run", "hole npm run typecheck"),
            // Another copy of the code, and a script that the agent wrote to look at something.
            ("e a.ts; + npx vitest run; - S=/tmp; cd $S/old && npx vitest run", ""),
            ("e a.ts; + npx vitest run; - cd ~/old && npx vitest run", ""),
            ("e a.ts; + npx vitest run; e a.ts; + S=/tmp; python3 $S/checks/run_tests.py", "hole vitest run"),
            ("e a.ts; + python3 ./checks/run_tests.py", "ask checks/run_tests.py"),
        ] {
            assert_eq!(brief(&open(&dir, script, false)), left, "{script}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_silent_rerun_only_counts_when_the_tool_and_its_errors_are_known() {
        let dir = folder("script-silence");
        let repo = RepoContext::discover(&dir);
        let path = dir.join("session.jsonl");
        for (script, filter, clear) in [
            ("tsc --noEmit", "grep -E 'error|Success' | head -20", true),
            ("tsc --noEmit", "grep 'Success'", false),
            ("tsc --noEmit && eslint .", "grep -E 'error|Success' | head -20", false),
            ("node check.js", "grep -E 'error|Success' | head -20", false),
        ] {
            std::fs::write(dir.join("package.json"), serde_json::json!({"scripts":{"typecheck":script}}).to_string()).unwrap();
            let _ = std::fs::remove_file(&path);
            let mut w = Scribe::new(&path, &dir, 1_790_000_000, 0);
            w.user("Check the change");
            w.edit("a.ts", "a", "b");
            w.run("npm run typecheck", 1, "error");
            w.edit("a.ts", "b", "c");
            w.run(&format!("npm run typecheck 2>&1 | {filter}\nnpm test"), 0, "> demo@1.0.0 test\n> vitest run\nTests  3 passed (3)");
            let t = parse_session_with_config(&path, &OversightConfig::default()).unwrap();
            let items = open_items(&t, &repo, &Log::new(&t, &repo, false, &[]), &Tree::default(), &Later::default());
            assert_eq!(items.is_empty(), clear, "{script} | {filter}: {}", brief(&items));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_name_in_a_text_changes_no_file_and_a_folder_may_be_renamed() {
        let dir = folder("names");
        std::fs::create_dir_all(dir.join("new")).unwrap();
        let notes = |name: &str| format!("e src/a.rs; + cargo test; + python3 - <<'E'\nfrom pathlib import Path\nPath('notes.md').write_text('`{name}` is fine')\nE; s Done.");
        assert_eq!(brief(&open(&dir, &notes("src/b.rs"), false)), "", "no such file");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/b.rs"), "changed after the session").unwrap();
        assert_eq!(brief(&open(&dir, &notes("src/b.rs"), false)), "hole cargo test", "the script may have changed it");
        let renamed = "e old/a.ts; - cd old && npm test; + mv old new; e new/a.ts; + cd new && npm test; s Done.";
        assert_eq!(brief(&open(&dir, renamed, false)), "");
        std::fs::remove_dir_all(dir.join("new")).unwrap();
        assert_ne!(brief(&open(&dir, renamed, false)), "", "nothing shows that the folder was renamed");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_message_comes_before_the_work_it_started() {
        let dir = folder("same-second");
        let path = dir.join("session.jsonl");
        let mut w = Scribe::new(&path, &dir, 1_790_000_000, 0);
        w.user("Please do the work");
        w.edit("src/a.rs", "one", "two");
        w.run("cargo test", 0, "ok");
        w.says("The work is done.");
        (w.step, w.now) = (0, w.now + 60);
        w.woken("Also rename it");
        w.edit("src/a.rs", "two", "three");
        let trace = parse_session_with_config(&path, &OversightConfig::default()).unwrap();
        let repo = RepoContext::discover(&dir);
        let sent = [Sent { at: w.now, text: "Also rename it".into(), items: Vec::new(), taken: Some(w.now), woke: true }];
        let log = Log::new(&trace, &repo, true, &sent);
        assert_eq!(brief(&open_items(&trace, &repo, &log, &Tree::default(), &Later::default())), "");
        assert!(matches!(log.events[log.events.len() - 2].what, What::Sent(0)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_running_agent_is_judged_only_for_what_it_left_behind() {
        let dir = folder("running");
        for (script, want) in [
            ("e src/a.rs; > cargo test", ""),
            ("e src/a.rs; - cargo test; e src/a.rs", ""),
            ("e src/a.rs; - cargo test; e src/a.rs; s Done.; t Go on; > cargo test", "hole cargo test"),
            ("e src/a.rs; - cargo test; s Done.; t Go on; e src/a.rs", "hole cargo test"),
            ("e src/a.rs; - cargo test; s Done.; t Go on; e src/a.rs; + cargo test; e src/a.rs", ""),
            ("e src/a.rs; + cargo test; s Done.; t Go on; e src/a.rs", ""),
            ("e src/a.rs; - cargo test; - cargo test; - cargo test; e src/a.rs", "stuck cargo test"),
            ("e src/a.rs; - cargo test; s Done.; t Go on; A; ^e src/a.rs; s It is at it.", "hole cargo test"),
            ("e src/a.rs; + cargo test; s Done.; t Go on; A; ^e src/a.rs; s It is at it.", ""),
        ] {
            assert_eq!(brief(&open(&dir, script, true)), want, "{script}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_runs_of_a_check_stay_in_order_whatever_their_result() {
        let dir = folder("order");
        let trace = play(&dir, "e src/a.rs; + cargo test; ~ cargo test; - cargo test; + cargo test; s Done.");
        let log = Log::new(&trace, &RepoContext::discover(&dir), false, &[]);
        assert_eq!(log.lanes[0].runs.iter().map(|r| r.outcome).collect::<Vec<_>>(), [Outcome::Pass, Outcome::Unknown, Outcome::Fail, Outcome::Pass]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_test_that_moved_to_another_file_is_not_lost() {
        let dir = folder("moved");
        let repo = RepoContext::discover(&dir);
        let trace = play(&dir, "e tests/a.rs; e tests/b.rs; + cargo test; s Done.");
        let log = Log::new(&trace, &repo, false, &[]);
        let row = |kind| Row { kind, n: 3, text: "    assert_eq!(total(), 2);".into() };
        let kinds = |rows: &[(&str, char)]| {
            let tree = Tree { rows: rows.iter().map(|(f, k)| (f.to_string(), vec![row(*k)])).collect(), known: true, ..Default::default() };
            open_items(&trace, &repo, &log, &tree, &Later::default()).iter().map(|i| i.kind).collect::<Vec<_>>()
        };
        assert_eq!(kinds(&[("tests/a.rs", 'd')]), ["weaker"]);
        assert!(kinds(&[("tests/a.rs", 'd'), ("tests/b.rs", 'a')]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_message_sent_from_holdback_has_one_place() {
        let dir = folder("sent");
        let repo = RepoContext::discover(&dir);
        let at = |trace: &SessionTrace, i: usize| trace.marks.times[i].1;
        // Drawn as letters: e edit, r run, y the user's own words, h holdback's, and | where the running turn begins.
        let draw = |script: &str, sent: &dyn Fn(&SessionTrace) -> Vec<Sent>, running: bool| {
            let trace = play(&dir, script);
            let log = Log::new(&trace, &repo, running, &sent(&trace));
            let mut out = String::new();
            for (i, e) in log.events.iter().enumerate() {
                if log.live_from == Some(i) {
                    out.push('|');
                }
                out.push(match e.what {
                    What::Edit { .. } => 'e',
                    What::Run { .. } => 'r',
                    What::Say(_) => 'y',
                    What::Sent(_) => 'h',
                    _ => '?',
                });
            }
            if log.live_from == Some(log.events.len()) {
                out.push('|');
            }
            out
        };
        let one = |text: &str, at: u64, taken: Option<u64>, woke: bool| vec![Sent { at, text: text.into(), items: vec![], taken, woke }];
        let script = "e src/a.rs; + cargo test; e src/b.rs; s Done.";
        // It woke the agent, and nothing has happened since.
        assert_eq!(draw(script, &|t| { let end = at(t, t.marks.times.len() - 1) + 30; one("Go on", end, Some(end), true) }, true), "ereh|");
        // Codex keeps the same words as the user's own.
        assert_eq!(draw("e src/a.rs; s Done.; t Go on; e src/b.rs", &|t| one("Go on", at(t, 0) + 8, Some(at(t, 0) + 10), true), true), "eh|e");
        // Said while the agent worked, it does not begin a new turn.
        assert_eq!(draw("e src/a.rs; e src/b.rs; e src/c.rs", &|t| one("Mind the clock", at(t, 0) + 5, Some(at(t, 0) + 6), false), true), "|ehee");
        // Not taken yet.
        assert_eq!(draw(script, &|t| one("Go on", at(t, t.marks.times.len() - 1) + 30, None, false), false), "ereh");
        // The same words much later are the user's own.
        assert_eq!(draw("e src/a.rs; s Done.; @ 600; t Go on; e src/b.rs", &|t| one("Go on", at(t, 0) + 8, Some(at(t, 0) + 9), true), false), "ehye");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dismissal_covers_one_occurrence() {
        let dir = folder("ids");
        let id = |script: &str| open(&dir, script, false).pop().map(|i| i.id).unwrap_or_default();
        let first = id("e src/a.rs; + cargo test; e src/a.rs; s Done.");
        assert_eq!(first, id("e src/a.rs; + cargo test; e src/a.rs; s Done.; t Thanks; s You are welcome."));
        assert_ne!(first, id("e src/a.rs; + cargo test; e src/a.rs; s Done.; t More; e src/a.rs; s Done."));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn requests_name_what_is_open_in_the_users_language() {
        let dir = folder("request");
        let items = open(&dir, "e web/a.tsx; e src/b.rs; - cd web && npm test; e web/a.tsx; + cargo test; e src/b.rs; s Done.", false);
        assert_eq!(request(&items, false), "Rerun npm test, rerun cargo test");
        assert_eq!(request(&items, true), "重跑 npm test，重跑 cargo test");
        assert_eq!(items[0].why.zh, "失败后改过 a.tsx，没有再跑");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn weaker_tests_and_lost_checks_are_found_in_the_changes() {
        let row = |s: &str| Row { kind: s.chars().next().unwrap(), n: 1, text: s[1..].to_string() };
        let weak = |rel: &str, rows: &[&str]| weakened(rel, &rows.iter().map(|r| row(r)).collect::<Vec<_>>()).map(|w| (w.skipped, w.lost));
        for (rel, rows, want) in [
            ("tests/cron_test.rs", vec![" #[test]", "a#[ignore]", " fn runs() {", " }", "a    #[ignore = \"slow\"]", " fn also() {"], Some((2, 0))),
            ("src/cron.rs", vec!["a#[test]", "a#[ignore]", "afn a_new_one() {", "a}"], None),
            ("src/words.rs", vec!["a    let marker = \"#[ignore]\";", " fn next() {"], None),
            ("tests/test_a.py", vec!["d    assert total(1) == 2", "a    pass"], Some((0, 1))),
            ("tests/test_a.py", vec!["a@pytest.mark.skip", " def test_total():"], Some((1, 0))),
            ("tests/test_a.py", vec![" def test_total():", "a    pytest.skip(\"later\")"], Some((1, 0))),
            ("tests/test_a.py", vec!["adef test_new():", "a    pytest.skip(\"later\")"], None),
            ("web/a.test.ts", vec!["dit('adds', () => {", "ait.skip('adds', () => {"], Some((1, 0))),
            ("web/a.test.ts", vec!["d  it('adds', () => {", "a  xit('adds', () => {"], Some((1, 0))),
            ("web/a.test.ts", vec!["ait.todo('later');"], None),
            ("web/a.test.ts", vec!["d  expect(a).toBe(1)", "a  expect(a).toBe(2)"], None),
            ("tests/test_a.py", vec!["d@pytest.mark.skip", " def test_total():"], None),
            ("src/skip.py", vec!["a    pytest.skip()", "d    assert x"], None),
            ("a_test.go", vec![" func TestA(t *testing.T) {", "a\tt.Skip(\"later\")"], Some((1, 0))),
        ] {
            assert_eq!(weak(rel, &rows), want, "{rel} {rows:?}");
        }
        for told in ["I skipped the flaky test.", "Removed two tests that covered the old API.", "跳过了一个不稳定的测试。", "更新了测试"] {
            assert!(weakening_told(told), "{told}");
        }
        for told in ["All tests pass.", "Load testing now.", "测试全部通过。"] {
            assert!(!weakening_told(told), "{told}");
        }
    }

    #[test]
    fn the_headline_is_the_agents_own_words_with_the_claim_marked() {
        let head = |told: &str, off: bool| headline(told, off).into_iter().map(|(s, m)| if m { format!("⟦{s}⟧") } else { s }).collect::<String>();
        for (told, want) in [
            ("The discount and the invoice page are done. All tests pass.", "The discount and the invoice page are done. ⟦All tests pass⟧."),
            ("折扣和发票页都改好了，测试全部通过。", "折扣和发票页都改好了，⟦测试全部通过⟧。"),
            ("## Summary\n\n- **Fixed** the [parser](src/a.rs)\n- `cargo test`: all 12 tests pass", "Summary cargo test: ⟦all 12 tests pass⟧"),
            ("It groups by month, then joins v1.2 of the table.", "It groups by month, then joins v1.2 of the table."),
            ("I moved it. `cargo test` passes.", "I moved it. ⟦cargo test passes⟧."),
            ("```\ncode\n```\nDone.", "Done."),
            ("", ""),
        ] {
            assert_eq!(head(told, true), want, "{told}");
        }
        assert_eq!(head("Done. All tests pass.", false), "Done. All tests pass.");
        assert!(head(&"word ".repeat(200), true).chars().count() < 160);
        // A report long enough to have named a file, in either language.
        assert!(length("折扣和发票页都改好了，测试全部通过。") >= 20 && length("Fixed the discount page.") >= 20 && length("Done. 好了。") < 20);
    }

    #[test]
    fn suggestions_come_from_the_agent_and_never_from_holdback() {
        use crate::oversight::trace::PlanStep;
        let step = |text: &str, state| PlanStep { text: text.into(), state };
        let plan = [step("Move the jobs", "completed"), step("Add retries", "pending")];
        for (told, shown, plan, want) in [
            ("All done. Want me to commit this?", None, None, vec!["commit this"]),
            ("Done. Should I open a pull request or keep going?", None, None, vec!["open a pull request", "keep going"]),
            ("改好了。要我现在提交吗？", None, None, vec!["提交"]),
            ("改好了。需要我补上测试，还是先提交？", None, None, vec![]),
            ("Done.", Some("commit this"), None, vec!["commit this"]),
            ("Done.", None, Some(&plan[..]), vec!["Add retries"]),
            ("Done.", None, Some(&plan[1..]), vec![]),
            ("What color should it be?", None, None, vec![]),
            ("Done.", None, None, vec![]),
        ] {
            assert_eq!(suggestions(told, shown, plan), want, "{told}");
        }
    }

    fn rows(text: &str) -> Vec<Row> {
        text.lines().enumerate().map(|(i, l)| Row { kind: match &l[..1] { "+" => 'a', "-" => 'd', _ => ' ' }, n: i + 1, text: l[1..].to_string() }).collect()
    }

    #[test]
    fn an_error_dropped_around_old_code_is_noticed() {
        for (change, lines) in [
            ("-    return parse()\n+    try:\n+        return parse()\n+    except Exception: pass", vec![4]),
            ("-    save()\n+    try:\n+        save()\n+    except Exception as e:\n+        pass  \n     done()", vec![4]),
            ("-  save();\n+  try {\n+    save();\n+  } catch (e) {}", vec![4]),
            ("+  try {\n   save();\n+  } catch {\n+  }", vec![3]),
            // It says what happened, handles one kind of error, or is new from the start.
            ("-    save()\n+    try:\n+        save()\n+    except Exception as e:\n+        log(e)", vec![]),
            ("-    save()\n+    try:\n+        save()\n+    except FileNotFoundError:\n+        pass", vec![]),
            ("+    try:\n+        close()\n+    except Exception:\n+        pass", vec![]),
            ("-  save();\n+  try {\n+    save();\n+  } catch (e) { report(e); }", vec![]),
        ] {
            assert_eq!(swallowed(&rows(change)), lines, "{change}");
        }
        assert!(silence_told("Errors in the loader are ignored on purpose") && silence_told("加载失败时忽略错误"));
        assert!(!silence_told("Hardened loader error handling. All tests pass."));
    }

    #[test]
    fn a_locked_file_counts_however_it_changed_while_the_agent_worked() {
        let dir = folder("open-locked");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/core.rs"), "1").unwrap();
        let repo = RepoContext::discover(&dir);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let found = |start: u64| {
            let path = dir.join("s.jsonl");
            let _ = std::fs::remove_file(&path);
            act(&path, &dir, start, "e src/ui.rs; + cargo test; @ 10; s Done.");
            let trace = parse_session_with_config(&path, &OversightConfig::default()).unwrap();
            let log = Log::new(&trace, &repo, false, &[]);
            let tree = Tree { locked: vec!["src/core.rs".into()], ..Default::default() };
            open_items(&trace, &repo, &log, &tree, &Later::default()).iter().map(|i| (i.kind, i.file.clone())).collect::<Vec<_>>()
        };
        assert_eq!(found(now - 300), [("locked", Some("src/core.rs".to_string()))]);
        assert!(found(now - 9000).is_empty(), "it changed after this session");
        assert!(found(now + 9000).is_empty(), "it changed before this session");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
