//! What the page draws for a session. Every place, number and sentence of it is worked out here, so that the page,
//! the terminal and the pull request text cannot disagree.
use crate::oversight::board::{self, Board, Clock, Series};
use crate::oversight::checks::command_label;
use crate::oversight::config::OversightConfig;
use crate::oversight::coverage::{self, FileCoverage};
use crate::oversight::git::{RepoContext, Row, boundary_kind};
use crate::oversight::ledger::boundary_mentioned;
use crate::oversight::live::Live;
use crate::oversight::open::{self, Item, Lane, Later, Log, Outcome, Sent, Standing, State, Text, Tree, What};
use crate::oversight::steer;
use crate::oversight::trace::{EditEvent, Marks, SessionTrace, Subagent};
use serde_json::{Value, json};
use std::cell::LazyCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// The part of the width that events may take. The rest keeps the last one off the edge.
pub const WIDE: f64 = 0.97;
/// More events than this are drawn closer together.
const DENSE: usize = 40;
/// A longer change is cut to the lines around what is open.
const MOST_LINES: usize = 60;
const LONGEST_LINE: usize = 400;

/// After this many seconds without a sign of life, an agent is gone.
pub const SILENT: u64 = 45 * 60;

/// A record that stops in the middle of the work may also be from an agent that is gone, so that counts only for a while
/// after the last sign of life.
fn lives(waiting: bool, last: u64, now: u64) -> bool {
    now.saturating_sub(last) < if waiting { SILENT } else { 6 * 60 }
}

pub fn is_at_work(a: &Subagent, now: u64) -> bool {
    a.unfinished && lives(a.waiting, a.ended, now)
}

/// What the agents of a session do now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Hash)]
pub struct Doing {
    /// The session's own agent is at work.
    pub own: bool,
    /// How many of its subagents are.
    pub helpers: usize,
    /// It waits for an answer of the user since then.
    pub asks: Option<u64>,
}

impl Doing {
    pub fn running(&self) -> bool {
        self.own || self.helpers > 0
    }
}

/// `live` is the client's own word, where it gives one. Otherwise a record that stops in the middle of the work speaks.
pub fn at_work(marks: &Marks, live: Option<Live>, touched: u64, now: u64, sent: &[Sent]) -> Doing {
    let ended = marks.ended.unwrap_or(0);
    let asks = match live {
        Some(Live::Asks(since)) => Some(since),
        Some(_) => None,
        None => (marks.asking && lives(true, touched, now)).then_some(ended),
    };
    if asks.is_some() {
        return Doing { asks, ..Doing::default() };
    }
    // A message was taken, and the record does not show it yet.
    let woken = sent.iter().rev().find(|s| s.woke).is_some_and(|s| s.taken.is_some_and(|t| now.saturating_sub(t) < 45 && t + 1 >= ended && marks.wakes.last().and_then(|w| w.1).is_none_or(|w| w < t)));
    let helpers = marks.agents.iter().filter(|a| is_at_work(a, now)).count();
    let own = match live {
        // An agent that has said its last word is busy for as long as its subagents are.
        Some(Live::Busy) => marks.unfinished || helpers == 0,
        Some(_) => false,
        None => marks.unfinished && lives(marks.waiting, touched, now),
    };
    Doing { own: own || woken, helpers, asks: None }
}

pub struct View {
    pub trace: Arc<SessionTrace>,
    pub log: Log,
    pub tree: Tree,
    pub items: Vec<Item>,
    pub standing: Vec<Standing>,
    pub sent: Vec<Sent>,
    pub doing: Doing,
    /// The session's own agent or a subagent is at work.
    pub running: bool,
    /// The subagents that are at work, by their place in the record.
    helping: Vec<bool>,
    pub long: bool,
    board: Board,
    numbers: Vec<Series>,
    /// The row of the board that a `step` item is about.
    loose: Option<usize>,
    /// Whether a coverage report could be read.
    measured: bool,
    /// Files that decide what runs in CI or is installed, and whether the agent spoke of each.
    ci: Vec<(String, bool)>,
}

/// What the user has set for a session, and how it can be reached.
#[derive(Default)]
pub struct Shown {
    pub id: String,
    pub title: String,
    pub off: HashSet<String>,
    /// `send` through the plugin, `queue` through Codex, or `copy`.
    pub reach: &'static str,
    /// When the user last looked.
    pub seen: Option<u64>,
    /// The next step that the agent's own interface suggested.
    pub tip: Option<String>,
}

fn round(x: f64) -> f64 {
    (x * 10_000.0).round() / 10_000.0
}

fn both(t: &Text) -> Value {
    json!({"en": t.en, "zh": t.zh})
}

/// Where each event stands: its left edge, its middle and its right edge.
struct Scale(Vec<(f64, f64, f64)>);

impl Scale {
    /// Events one after the other, each as wide as the next. Missing records take more room.
    fn by_order(log: &Log) -> Self {
        let wide = |w: &What| if matches!(w, What::Gap(_)) { 2.4 } else { 1.0 };
        let sum: f64 = log.events.iter().map(|e| wide(&e.what)).sum::<f64>().max(1.0);
        let mut at = 0.0;
        Self(
            log.events
                .iter()
                .map(|e| {
                    let w = wide(&e.what);
                    let (a, b) = (at / sum * WIDE, (at + w) / sum * WIDE);
                    at += w;
                    let mid = (a + b) / 2.0;
                    if matches!(e.what, What::Gap(_)) { (a, mid, b) } else { (mid, mid, mid) }
                })
                .collect(),
        )
    }

    fn by_clock(log: &Log, clock: &Clock) -> Self {
        let mut last = 0.0;
        Self(
            log.events
                .iter()
                .map(|e| {
                    last = e.at.map_or(last, |t| clock.x(t));
                    (last, last, last)
                })
                .collect(),
        )
    }

    fn mid(&self, i: usize) -> f64 {
        round(self.0[i].1)
    }

    /// The place of a step of the record, between the events around it.
    fn step(&self, log: &Log, step: usize) -> f64 {
        let next = log.events.partition_point(|e| e.step < step);
        let left = next.checked_sub(1).map_or(0.0, |i| self.0[i].2);
        let right = self.0.get(next).map_or(WIDE, |s| s.0);
        round((left + right) / 2.0)
    }
}

impl View {
    #[allow(clippy::too_many_arguments)]
    pub fn new(trace: Arc<SessionTrace>, repo: &RepoContext, cfg: &OversightConfig, report: Option<&Path>, later: &Later, sent: Vec<Sent>, doing: Doing, now: u64) -> Self {
        #[cfg(test)]
        trace.turns.iter().flat_map(|t| &t.assistant_texts).for_each(|text| crate::odd::trap("the picture", text));
        let running = doing.running();
        let helping = trace.marks.agents.iter().map(|a| is_at_work(a, now)).collect();
        let log = Log::new(&trace, repo, running, &sent);
        let (tree, measured) = tree(&trace, &log, repo, cfg, report, later);
        let mut items = open::open_items(&trace, repo, &log, &tree, later);
        let times = trace.marks.agents.iter().flat_map(|a| [a.began, a.ended]).filter(|t| *t > 0);
        let clock = Clock::new(log.events.iter().filter_map(|e| e.at).chain(trace.marks.started).chain(trace.marks.ended).chain(times));
        let long = board::is_long(&log, &clock);
        let board = Board::new(&trace, &log, clock);
        let mut loose = None;
        if long && let Some((row, item)) = board.loose_step(&log) {
            loose = Some(row);
            items.insert(0, item);
        }
        let standing = open::stand(&log, log.events.len());
        let numbers = board::numbers(&trace, &log, &cfg.tracks);
        let words = trace.turns.iter().flat_map(|t| t.told().map(|(_, text)| text)).collect::<Vec<_>>().join("\n");
        let ci = tree.rows.iter().filter(|(rel, _)| log.files.contains(rel)).filter_map(|(rel, rows)| {
            let added: Vec<String> = rows.iter().filter(|r| r.kind == 'a').map(|r| r.text.clone()).collect();
            boundary_kind(rel).map(|kind| (rel.clone(), boundary_mentioned(kind, rel, &words, &added)))
        });
        let ci = ci.collect();
        Self { trace, log, tree, items, standing, sent, doing, running, helping, long, board, numbers, loose, measured, ci }
    }

    /// What the agent said last.
    pub fn told(&self) -> &str {
        self.trace.turns.iter().rev().find_map(|t| t.assistant_texts.last()).map_or("", String::as_str)
    }

    pub fn open<'a>(&'a self, off: &'a HashSet<String>) -> impl Iterator<Item = &'a Item> {
        self.items.iter().filter(|i| !off.contains(&i.id))
    }

    /// Whether the agent is on it now: the last message named it, and the agent has not stopped since.
    pub fn busy(&self, item: &Item) -> bool {
        self.sent.iter().rev().take_while(|s| self.running || s.taken.is_none()).any(|s| s.items.contains(&item.key))
    }

    /// The open item that the agent's own claim about the tests runs into.
    fn runs_into<'a>(&'a self, off: &'a HashSet<String>) -> Option<&'a Item> {
        let (claim, broad) = open::spoken_claim(self.told())?;
        let claim = claim.to_lowercase();
        let named = |l: &Lane| claim.contains(&l.runner.to_lowercase()) || claim.contains(&l.name.to_lowercase());
        let tests = |i: &&Item| matches!(i.kind, "hole" | "fail" | "stuck" | "none" | "step");
        let lane_of = |i: &Item| i.lane.map(|l| &self.log.lanes[l]);
        self.open(off).filter(tests).find(|i| {
            // "cargo test passes" says nothing about `npm test`.
            broad || lane_of(i).is_none_or(named) || !self.log.lanes.iter().any(named)
        })
    }

    /// What the agent said about the tests, when something open speaks against it.
    pub fn claim(&self, off: &HashSet<String>) -> Option<String> {
        self.runs_into(off).and_then(|_| open::spoken_claim(self.told())).map(|(said, _)| said)
    }

    pub fn next(&self, tip: Option<&str>) -> Vec<String> {
        if self.running { Vec::new() } else { open::suggestions(self.told(), tip, self.trace.marks.plans.last().map(|(_, p)| p.as_slice())) }
    }

    /// The whole session for the page. `far` draws it as a board.
    pub fn json(&self, shown: &Shown, far: Option<bool>) -> Value {
        let far = far.unwrap_or(self.long);
        let claim = self.runs_into(&shown.off);
        let said: Vec<Value> = open::headline(self.told(), claim.is_some()).into_iter().map(|(s, m)| json!([s, m])).collect();
        let scale = if far { Scale::by_clock(&self.log, &self.board.clock) } else { Scale::by_order(&self.log) };
        // What the box on the page asks for: everything open that the agent is not at already.
        let asked: Vec<Item> = self.open(&shown.off).filter(|i| !self.busy(i)).cloned().collect();
        // A subagent stands where the events of its time are, and to the edge while it works.
        let place = |step: usize, at: u64| if far { round(self.board.clock.x(at)) } else { scale.step(&self.log, step + 1) };
        let agents = self.trace.marks.agents.iter().zip(&self.helping).map(|(a, still)| json!([place(a.from, a.began), if *still { 1.0 } else { place(a.to, a.ended) }, a.what, still]));
        let mut out = json!({
            "id": shown.id,
            "harness": self.trace.harness,
            "who": open::who(self.trace.harness),
            "title": shown.title,
            "chinese": open::is_chinese(&self.trace),
            "started": self.trace.marks.started,
            "ended": self.trace.marks.ended,
            "running": self.running,
            "stops": self.doing.own && self.trace.harness == "claude",
            "asking": self.doing.asks, "wants": self.trace.marks.wants.as_ref().filter(|_| self.doing.asks.is_some()),
            "busy": self.trace.marks.busy.as_deref().filter(|_| self.running).map(command_label),
            "reach": shown.reach,
            "partial": !self.trace.evidence.is_complete(),
            "said": said,
            "claim": claim.map(|i| i.key.clone()),
            "long": self.long,
            "far": far,
            "dense": self.log.events.len() > DENSE,
            "open": self.items.iter().map(|i| self.item(i, &shown.off)).collect::<Vec<_>>(),
            "request": {"en": open::request(&asked, false), "zh": open::request(&asked, true)},
            "next": self.next(shown.tip.as_deref()),
            "kept": self.trace.marks.kept.iter().map(|(s, from, _)| json!([scale.step(&self.log, *s), from])).collect::<Vec<_>>(),
            "kept_n": self.trace.marks.kept.len(),
            "agents": agents.collect::<Vec<_>>(),
            "pr": {"en": self.pr(&shown.off, false), "zh": self.pr(&shown.off, true)},
        });
        let drawn = self.draw(&self.log, &self.standing, &scale, true);
        for (k, v) in drawn {
            out[k] = v;
        }
        if far {
            out["board"] = self.board_json(shown);
        }
        out
    }

    fn item(&self, i: &Item, off: &HashSet<String>) -> Value {
        json!({
            "id": i.id, "key": i.key, "kind": i.kind, "name": both(&i.name), "say": both(&i.say), "why": both(&i.why),
            "lane": i.lane.map(|l| self.log.lanes[l].key.clone()), "file": i.file, "lines": i.lines, "n": i.n,
            "off": off.contains(&i.id), "busy": self.busy(i),
        })
    }

    /// Lanes, files and marks of `log`, which is the session or a part of it.
    fn draw(&self, log: &Log, standing: &[Standing], scale: &Scale, items: bool) -> Vec<(&'static str, Value)> {
        let name = |s: State| match s {
            State::Pass => "pass",
            State::Part => "part",
            State::Fail => "fail",
            State::Old => "old",
            State::Lost => "lost",
            State::Unknown => "unknown",
            State::Ask => "ask",
            State::Never => "never",
        };
        let mut checks: Vec<Value> = Vec::new();
        for (i, (lane, s)) in log.lanes.iter().zip(standing).enumerate() {
            let runs: Vec<Value> = log
                .events
                .iter()
                .enumerate()
                .filter_map(|(at, e)| if let What::Run { lane: l, run } = e.what { (l == i).then(|| (at, &lane.runs[run])) } else { None })
                .map(|(at, r)| {
                    let outcome = match r.outcome {
                        Outcome::Pass => "pass",
                        Outcome::Fail => "fail",
                        Outcome::Unknown | Outcome::Ask => "ask",
                    };
                    json!([scale.mid(at), outcome, r.check.scoped(), r.check.label, r.check.tests])
                })
                .collect();
            if runs.is_empty() {
                continue;
            }
            let line = |s: State| matches!(s, State::Pass | State::Part | State::Fail | State::Old);
            let mut segs: Vec<Value> = s.past.iter().filter(|p| line(p.2)).map(|(a, b, st)| json!([round(scale.0[*a].2), round(scale.0[*b].0), name(*st)])).collect();
            if line(s.state) {
                segs.push(json!([round(scale.0[s.from].2), 1.0, name(s.state)]));
            }
            checks.push(json!({
                "key": lane.key, "name": lane.name, "dir": lane.dir, "kind": lane.kind, "runs": runs, "segs": segs,
                "state": name(s.state), "from": round(scale.0[s.from].2),
                "cause": s.cause.map(|f| log.files[f].clone()),
            }));
        }
        let only_open = self.items.iter().filter_map(|i| i.file.as_ref()).filter(|rel| items && !log.files.contains(rel));
        let files: Vec<Value> = log
            .files
            .iter()
            .chain(only_open)
            .enumerate()
            .filter_map(|(f, rel)| {
                let ticks: Vec<f64> = log.events.iter().enumerate().filter(|(_, e)| matches!(e.what, What::Edit { file, .. } if file == f)).map(|(i, _)| scale.mid(i)).collect();
                if ticks.is_empty() && log.files.contains(rel) {
                    return None;
                }
                let (dir, name) = open::split_path(rel);
                let rows = self.tree.rows.get(rel);
                let count = |k: char| rows.map_or(0, |r| r.iter().filter(|r| r.kind == k).count());
                let hot = self.items.iter().find(|i| items && i.file.as_deref() == Some(rel));
                Some(json!({
                    "path": rel, "dir": dir, "name": name, "ticks": ticks, "plus": count('a'), "minus": count('d'), "same": rows.is_none(),
                    "rows": hot.map(|_| self.lines(rel, false)),
                }))
            })
            .collect();
        let marks = |pick: &dyn Fn(usize, &What) -> Option<Value>| -> Value { log.events.iter().enumerate().filter_map(|(i, e)| pick(i, &e.what)).collect() };
        vec![
            ("checks", json!(checks)),
            ("files", json!(files)),
            ("turns", marks(&|i, w| match w {
                What::Say(t) => Some(json!([scale.mid(i), t, false, false])),
                What::Sent(s) => self.sent.get(*s).map(|s| json!([scale.mid(i), s.text, true, s.taken.is_none()])),
                _ => None,
            })),
            ("commits", marks(&|i, w| if let What::Commit(m) = w { Some(json!([scale.mid(i), m])) } else { None })),
            ("gaps", marks(&|i, w| if let What::Gap(n) = w { Some(json!([round(scale.0[i].0), round(scale.0[i].2), n])) } else { None })),
        ]
    }

    /// One block of the board as a picture of its own.
    pub fn part(&self, k: usize) -> Option<Value> {
        let job = self.board.jobs.get(k)?;
        let log = Log { files: self.log.files.clone(), lanes: self.log.lanes.clone(), events: self.log.events[job.from..job.to].to_vec(), live_from: None, step_from: 0 };
        let standing = open::stand(&log, log.events.len());
        let scale = Scale::by_order(&log);
        let mut out = json!({"title": self.board.rows[job.row].text, "from": job.a, "to": job.b, "dense": log.events.len() > DENSE, "open": [], "kept": [], "agents": []});
        for (key, v) in self.draw(&log, &standing, &scale, false) {
            out[key] = v;
        }
        Some(out)
    }

    /// The changed lines of a file: kind, number, text, whether a test reached it, and the marked part. A long change
    /// is cut to the lines around what is open unless `all` are asked for.
    pub fn lines(&self, rel: &str, all: bool) -> Value {
        let empty = Vec::new();
        let rows = self.tree.rows.get(rel).unwrap_or(&empty);
        let item = self.items.iter().find(|i| i.file.as_deref() == Some(rel));
        let lines: &[usize] = item.map_or(&[], |i| &i.lines);
        let hot = |r: &Row| r.kind == 'a' && lines.contains(&r.n);
        let ran = self.tree.coverage.get(rel);
        let near = |i: usize| match lines {
            [] => i < MOST_LINES,
            _ => rows[i.saturating_sub(4)..(i + 5).min(rows.len())].iter().any(hot),
        };
        let whole = all || rows.len() <= MOST_LINES;
        let mut out: Vec<Value> = Vec::new();
        let mut skipped = false;
        for (i, r) in rows.iter().enumerate() {
            if !(whole || near(i)) || out.len() > 4 * MOST_LINES && !all {
                skipped = true;
                continue;
            }
            if (r.kind == '…' || skipped) && out.last().is_some_and(|l| l[0] != "…") {
                out.push(json!(["…", 0, "", null, null]));
            }
            skipped = false;
            if r.kind == '…' {
                continue;
            }
            let cov = ran.filter(|_| r.kind != 'd').and_then(|c| if c.covered.contains(&r.n) { Some(1) } else if c.uncovered.contains(&r.n) { Some(0) } else { None });
            let words = match item.map(|i| i.kind) {
                Some("line" | "weaker" | "dropped" | "fewer") if hot(r) => Some(trimmed(&r.text)),
                Some("unsaid" | "locked") if r.kind == 'a' => Some(before(rows, i).map_or_else(|| trimmed(&r.text), |old| changed_part(old, &r.text))),
                _ => None,
            };
            let text: String = r.text.chars().take(LONGEST_LINE).collect();
            out.push(json!([r.kind.to_string(), r.n, text, cov, words.filter(|(a, b)| a < b)]));
        }
        json!({"lines": out, "more": !whole})
    }

    fn board_json(&self, shown: &Shown) -> Value {
        let clock = &self.board.clock;
        let x = |t: u64| round(clock.x(t));
        let end = self.trace.marks.ended.unwrap_or(0);
        let last = self.board.jobs.len().saturating_sub(1);
        let rows: Vec<Value> = self
            .board
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let jobs: Vec<Value> = self.board.jobs.iter().enumerate().filter(|(_, j)| j.row == i).map(|(k, j)| json!({"k": k, "a": x(j.a), "b": if j.state == "now" { 1.0 } else { x(j.b) }, "from": j.a, "to": j.b, "state": j.state, "empty": j.from == j.to})).collect();
                let bad: Vec<Value> = self
                    .board
                    .jobs
                    .iter()
                    .enumerate()
                    .filter(|(k, j)| *k == last && j.row == i)
                    .flat_map(|(_, j)| &self.log.events[j.from..j.to])
                    .filter_map(|e| if let What::Run { lane, run } = e.what { let r = &self.log.lanes[lane].runs[run]; e.at.filter(|_| r.outcome == Outcome::Fail).map(|t| json!([x(t), r.check.label])) } else { None })
                    .collect();
                let loose = (self.loose == Some(i)).then(|| self.items.iter().find(|i| i.kind == "step").map(|i| i.key.clone())).flatten();
                let from = self.board.jobs.iter().filter(|j| j.row == i && j.state == "wait").map(|j| x(j.b)).next_back();
                json!({"text": r.text, "number": r.number, "state": r.state, "fold": r.fold, "jobs": jobs, "bad": bad, "item": loose, "from": from})
            })
            .collect();
        let fewer = self.items.iter().find(|i| i.kind == "fewer");
        let numbers: Vec<Value> = self
            .numbers
            .iter()
            .map(|n| {
                let item = fewer.filter(|i| n.lane.zip(i.file.as_ref()).is_some_and(|(l, f)| self.log.speaks(l, f)));
                json!({"label": both(&n.label), "cmd": n.cmd, "points": n.points.iter().map(|(t, v)| json!([x(*t), v])).collect::<Vec<_>>(), "goal": n.goal, "item": item.map(|i| i.key.clone())})
            })
            .collect();
        json!({
            "rows": rows,
            "numbers": numbers,
            "clock": clock.knots.iter().map(|(t, _)| json!([t, x(*t)])).collect::<Vec<_>>(),
            "seen": shown.seen.filter(|t| *t < end).map(|t| json!([x(t), t])),
        })
    }

    /// The picture four pixels high, for the list: states with their widths.
    pub fn mini(&self, off: &HashSet<String>) -> Vec<(&'static str, usize)> {
        let open: Vec<&Item> = self.open(off).collect();
        if self.log.files.is_empty() {
            return vec![("", 1)];
        }
        if open.iter().any(|i| matches!(i.kind, "ask" | "none")) {
            return vec![("", 55), ("open", 45)];
        }
        let far = self.long;
        let scale = if far { Scale::by_clock(&self.log, &self.board.clock) } else { Scale::by_order(&self.log) };
        let columns = if far { 48 } else if self.log.events.len() > DENSE { 26 } else { 60 };
        let mut out: Vec<(&'static str, usize)> = Vec::new();
        for c in 0..columns {
            let x = (c as f64 + 0.5) / columns as f64;
            let state = if far {
                let loose = self.loose.filter(|_| open.iter().any(|i| i.kind == "step"));
                let since = loose.and_then(|r| self.board.jobs.iter().rev().find(|j| j.row == r)).map(|j| self.board.clock.x(j.b));
                let done = self.board.jobs.iter().any(|j| j.state == "pass" && self.board.clock.x(j.a) <= x && x <= self.board.clock.x(j.b));
                if since.is_some_and(|s| x > s) { "open" } else if done { "pass" } else { "" }
            } else {
                let mut state = "";
                for (i, (_, s)) in self.log.lanes.iter().zip(&self.standing).enumerate().filter(|(_, (l, _))| l.kind == "test") {
                    if open.iter().any(|o| o.lane == Some(i) && o.kind == "hole") && x > scale.0[s.from].2 {
                        state = "open";
                        break;
                    }
                    let last = (s.from, usize::MAX, s.state);
                    let here = s.past.iter().chain([&last]).find(|(a, b, _)| scale.0[*a].2 <= x && x <= scale.0.get(*b).map_or(1.0, |e| e.0));
                    match here.map(|h| h.2) {
                        Some(State::Fail) => state = "fail",
                        Some(State::Pass) if state.is_empty() => state = "pass",
                        _ => {}
                    }
                }
                state
            };
            match out.last_mut() {
                Some((s, n)) if *s == state => *n += 1,
                _ => out.push((state, 1)),
            }
        }
        out
    }

    /// Four rows for a pull request: the tests, what failed, the new code and CI.
    pub fn pr(&self, off: &HashSet<String>, zh: bool) -> String {
        let say = |en: &str, cn: &str| if zh { cn.to_string() } else { en.to_string() };
        let ok = |i: &Item| if off.contains(&i.id) { say(", accepted", "，已确认") } else { String::new() };
        let list = |kinds: &[&str], f: &dyn Fn(&Item) -> String| -> Vec<String> { self.items.iter().filter(|i| kinds.contains(&i.kind)).map(f).collect() };
        let join = |l: Vec<String>, none: String| if l.is_empty() { none } else { l.join("<br>") };
        let good = self.log.lanes.iter().zip(&self.standing).filter(|(l, s)| l.kind == "test" && matches!(s.state, State::Pass | State::Part)).map(|(l, s)| {
            let last = l.runs.iter().rev().find(|r| r.outcome == Outcome::Pass);
            let label = last.filter(|_| s.state == State::Part).map_or(&l.name, |r| &r.check.label);
            let count = last.and_then(|r| r.check.tests).map_or(String::new(), |n| format!(" ({n})"));
            format!("✅ `{label}`{count}")
        });
        let was_bad = |i: &Item| i.lane.is_some_and(|l| !self.standing[l].bad.is_empty());
        let explain = |i: &Item| format!("⚠️ `{}` {}{}", i.name.en, if zh { &i.why.zh } else { &i.why.en }, ok(i));
        let failed: Vec<String> = self
            .items
            .iter()
            .filter(|i| was_bad(i))
            .map(|i| {
                if i.lane.is_some_and(|l| self.standing[l].state == State::Unknown) {
                    return explain(i);
                }
                format!("⚠️ `{}` {}{}", i.name.en, if i.kind == "hole" { say("not rerun", "没重跑") } else { say("still fails", "仍然失败") }, ok(i))
            })
            .collect();
        let lines = list(&["line", "dropped"], &|i| format!("⚠️ `{}` {}{}", i.name.en, if i.kind == "line" { say("untested", "没测到") } else { say("drops an error", "吞掉了错误") }, ok(i)));
        let pending = self.items.iter().filter(|i| matches!(i.kind, "weaker" | "fewer" | "hole" | "none" | "ask") && !was_bad(i)).map(explain);
        let ci = self.ci.iter().map(|(rel, told)| {
            let short = open::split_path(rel).1;
            match self.items.iter().find(|i| i.kind == "unsaid" && i.file.as_ref() == Some(rel)) {
                Some(i) => format!("⚠️ `{short}` {}{}", say("not mentioned", "没提到"), ok(i)),
                None if *told => format!("`{short}` {}", say("changed", "有改动")),
                None => format!("`{short}` {}", say("changed, not mentioned", "有改动，没提到")),
            }
        });
        let none = if self.measured { "✅".to_string() } else { say("no coverage report", "没有覆盖率报告") };
        let mut rows = vec![
            (say("Tests", "测试"), join(good.chain(pending).collect(), format!("⚠️ {}", say("none on the final code", "最终代码没有跑过")))),
            (say("Failed", "失败"), join(failed, "✅".into())),
            (say("New code", "新代码"), join(lines, none)),
            ("CI".to_string(), join(ci.collect(), "✅".into())),
        ];
        let gaps: usize = self.log.events.iter().map(|e| if let What::Gap(n) = e.what { n } else { 0 }).sum();
        if gaps > 0 || !self.trace.evidence.is_complete() {
            rows.push((say("Record", "记录"), format!("⚠️ {}", if gaps > 0 { say(&format!("{gaps} steps unreadable"), &format!("{gaps} 步读不出")) } else { say("incomplete", "不完整") })));
        }
        let table: Vec<String> = rows.into_iter().map(|(h, v)| format!("| {h} | {v} |")).collect();
        format!("**holdback**\n\n| | |\n| --- | --- |\n{}", table.join("\n"))
    }
}

fn trimmed(s: &str) -> (usize, usize) {
    let start = s.chars().take_while(|c| c.is_whitespace()).count();
    (start, s.trim_end().chars().count().min(LONGEST_LINE).max(start))
}

/// The deleted line that the added line at `i` stands in for: the one at the same place in the block before it.
fn before(rows: &[Row], i: usize) -> Option<&str> {
    let added = rows[..i].iter().rev().take_while(|r| r.kind == 'a').count();
    let first = i - added;
    let deleted = rows[..first].iter().rev().take_while(|r| r.kind == 'd').count();
    (added < deleted).then(|| rows[first - deleted + added].text.as_str())
}

/// The part of `new` that `old` does not have: what lies between their common start and end, in whole words.
fn changed_part(old: &str, new: &str) -> (usize, usize) {
    let (o, n): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let start = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
    let end = o[start..].iter().rev().zip(n[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (mut a, mut b) = (start, n.len() - end);
    if a >= b {
        return trimmed(new);
    }
    let word = |c: char| c.is_alphanumeric() || "_-./@+".contains(c);
    while a > 0 && word(n[a - 1]) && word(n[a]) {
        a -= 1;
    }
    while b < n.len() && word(n[b - 1]) && word(n[b]) {
        b += 1;
    }
    let lead = n[a..b].iter().take_while(|c| c.is_whitespace()).count();
    let tail = n[a + lead..b].iter().rev().take_while(|c| c.is_whitespace()).count();
    ((a + lead).min(LONGEST_LINE), (b - tail).min(LONGEST_LINE))
}

/// The changes of the session's files, what the coverage report says about them, and what the user locked.
fn tree(trace: &SessionTrace, log: &Log, repo: &RepoContext, cfg: &OversightConfig, report: Option<&Path>, later: &Later) -> (Tree, bool) {
    let locked: Vec<String> = steer::broken_locks(repo).into_iter().flat_map(|(_, files)| files).collect();
    let files: Vec<String> = log.files.iter().chain(locked.iter().filter(|f| !log.files.contains(f))).cloned().collect();
    // Without a time to look for, what is not committed is all there is to compare with.
    let started = trace.marks.started;
    let changes = started.map_or_else(|| repo.head(), |t| repo.commit_before(t)).and_then(|b| repo.changes_since(&b, &files));
    let known = changes.is_some() && started.is_some();
    let mut rows = changes.map(Arc::unwrap_or_clone).unwrap_or_default();
    let ended = trace.marks.ended.unwrap_or(u64::MAX);
    let edits = LazyCell::new(|| edits_by_file(trace, repo));
    for rel in &log.files {
        // Once someone has committed the file after the session, the difference holds their work too.
        if (!known && !rows.contains_key(rel)) || later.commits.get(rel).is_some_and(|at| *at > ended.saturating_add(60)) {
            rows.insert(rel.clone(), recorded(edits.get(rel).map_or(&[], Vec::as_slice)));
        }
    }
    let (ran, measured) = coverage::lines_run(repo, cfg, report, &log.files);
    let coverage: BTreeMap<String, FileCoverage> = ran
        .into_iter()
        .map(|(rel, lines)| {
            let added: HashSet<usize> = rows.get(&rel).map_or(&[][..], Vec::as_slice).iter().filter(|r| r.kind == 'a').map(|r| r.n).collect();
            let pick = |hit: bool| lines.iter().filter(|(n, h)| **h == hit && added.contains(n)).map(|(n, _)| *n).collect();
            let of = FileCoverage { covered: pick(true), uncovered: pick(false) };
            (rel, of)
        })
        .collect();
    (Tree { rows, known, coverage, locked }, measured)
}

fn edits_by_file<'a>(trace: &'a SessionTrace, repo: &RepoContext) -> HashMap<String, Vec<&'a EditEvent>> {
    let mut rel_of: HashMap<&str, Option<String>> = HashMap::new();
    let mut edits: HashMap<String, Vec<&EditEvent>> = HashMap::new();
    for e in trace.turns.iter().flat_map(|t| &t.edits) {
        if let Some(rel) = rel_of.entry(&e.path).or_insert_with(|| repo.repo_relative(&e.path)) {
            edits.entry(rel.clone()).or_default().push(e);
        }
    }
    edits
}

/// The changes of a file as the session itself recorded them, without line numbers.
fn recorded(edits: &[&EditEvent]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for e in edits {
        if !rows.is_empty() {
            rows.push(Row { kind: '…', n: 0, text: String::new() });
        }
        // What an edit left alone at its two ends is not part of the change.
        let (old, new) = (&e.removed, &e.added);
        let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
        let mut add = |kind: char, lines: &[String]| rows.extend(lines.iter().map(|l| Row { kind, n: 0, text: l.clone() }));
        add(' ', &old[head.saturating_sub(2)..head]);
        add('d', &old[head..old.len() - tail]);
        add('a', &new[head..new.len() - tail]);
        add(' ', &new[new.len() - tail..(new.len() - tail + 2).min(new.len())]);
        if rows.len() > crate::oversight::git::MOST_ROWS {
            break;
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    use crate::oversight::open::tests::{folder, play};
    use crate::odd::{Odd, quoted};
    use crate::oversight::scribe::{Scribe, iso};
    use rayon::prelude::*;
    use std::path::PathBuf;
    use std::process::Command;

    const START: u64 = 1_790_000_000;

    fn view(dir: &Path, trace: SessionTrace, now: u64, sent: Vec<Sent>) -> View {
        let repo = RepoContext::discover(dir);
        let doing = at_work(&trace.marks, None, trace.marks.ended.unwrap_or(START), now, &sent);
        View::new(Arc::new(trace), &repo, &OversightConfig::default(), None, &Later::default(), sent.clone(), doing, now)
    }

    fn git(dir: &Path, at: u64, args: &[&str]) {
        let date = format!("{at} +0000");
        let ok = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .output()
            .unwrap();
        assert!(ok.status.success(), "{args:?}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    /// A repository with one commit from before the session.
    fn repo(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = folder(name);
        git(&dir, START - 5000, &["init", "-q", "-b", "main"]);
        for (f, content) in files {
            std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
            std::fs::write(dir.join(f), content).unwrap();
        }
        git(&dir, START - 5000, &["add", "-A"]);
        git(&dir, START - 5000, &["commit", "-qm", "Start"]);
        dir
    }

    #[test]
    fn workspace_names_and_paths_select_only_the_requested_packages() {
        let dir = repo("workspaces", &[
            ("package.json", r#"{"workspaces":["packages/*"]}"#),
            ("packages/core/package.json", r#"{"name":"@demo/api"}"#),
            ("packages/core/a.js", "export const a = 1;"),
            ("packages/client/package.json", r#"{"name":"web"}"#),
            ("packages/admin/package.json", r#"{"name":"admin"}"#),
        ]);
        std::fs::write(dir.join("packages/core/a.js"), "export const a = 2;").unwrap();
        let repo = RepoContext::discover(&dir);
        for (cmd, covers) in [
            ("npm test -w @demo/api", true),
            ("npm test -w web", false),
            ("npm --workspace=packages/core test", true),
            ("npm test --workspace web --workspace @demo/api", true),
            ("npm test -w admin -w web", false),
            ("npm test --workspaces", true),
            ("npm test -- -w 2", true),
            ("npm test --prefix packages/client", false),
            ("pnpm --filter @demo/api test", true),
            ("yarn workspace web test", false),
        ] {
            let trace = play(&dir, &format!("e packages/core/a.js; + {cmd}; s Done."));
            let log = Log::new(&trace, &repo, false, &[]);
            assert_eq!(log.proven(0, 0, log.events.len()), covers, "{cmd}");
        }
        for (fail, pass, settled) in [
            ("cd packages/core && npm test", "npm test -w @demo/api", true),
            ("npm test -w @demo/api", "npm --workspace=packages/core test", true),
            ("npm test -w @demo/api", "npm test -w web -w @demo/api", true),
            ("npm test -w @demo/api", "npm test -w web -w admin", false),
            ("npm test -w @demo/api -w web", "npm test -w @demo/api", false),
            ("npm test -w @demo/api", "npm test -w @demo/api -- one.test.js", false),
            ("npm test", "npm test -w @demo/api", false),
        ] {
            let trace = play(&dir, &format!("e packages/core/a.js; - {fail}; e packages/core/a.js; + {pass}; s Done."));
            let v = view(&dir, trace, START + 90_000, vec![]);
            assert_eq!(v.items.is_empty(), settled, "{fail} then {pass}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_example_run_by_hand_can_go_stale_without_a_test_suite() {
        let file = "src/shop/price.py";
        let dir = repo("manual-example", &[(file, "def total(n): return n\n")]);
        std::fs::write(dir.join(file), "def total(n): return n * 2\n").unwrap();
        let example = "python - 3 <<'PY'\nfrom shop import price\nprint(price.total(3))\nPY";
        for (script, stale) in [
            (format!("+ {example}; e {file}; + python -c 'import shop.price'"), true),
            (format!("+ {example}; e {file}; + {example}"), false),
            (format!("+ {example}; e {file}; + pytest"), false),
            (format!("+ python -c 'import shop.price'; e {file}"), false),
            (format!("+ python -c 'from other import price\nprice.total(3)'; e {file}"), false),
            (format!("+ cat <<'PY'\nfrom shop import price\nprice.total(3)\nPY; e {file}"), false),
        ] {
            let v = view(&dir, play(&dir, &format!("{script}; s Done.")), START + 90_000, vec![]);
            let names: Vec<_> = v.items.iter().map(|i| i.name.en.as_str()).collect();
            assert_eq!(names, if stale { vec!["price.py"] } else { vec![] }, "{script}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn everything_on_the_picture_has_its_place() {
        let dir = folder("places");
        let v = view(&dir, play(&dir, "e web/a.tsx; - cd web && npm test; e web/a.tsx; + cargo test; e src/b.rs; + cargo test; t And now?; x; s All tests pass."), START + 90_000, vec![]);
        let j = v.json(&Shown { id: "s".into(), title: "T".into(), reach: "copy", ..Default::default() }, None);
        let all = |v: &Value| v.as_array().unwrap().clone();
        let mut xs: Vec<f64> = Vec::new();
        for c in all(&j["checks"]) {
            xs.extend(all(&c["runs"]).iter().map(|r| r[0].as_f64().unwrap()));
            for s in all(&c["segs"]) {
                assert!(s[0].as_f64() <= s[1].as_f64(), "{s}");
                assert!(s[1].as_f64().unwrap() <= 1.0);
            }
        }
        xs.extend(all(&j["files"]).iter().flat_map(|f| all(&f["ticks"])).map(|x| x.as_f64().unwrap()));
        xs.extend(all(&j["turns"]).iter().map(|t| t[0].as_f64().unwrap()));
        assert_eq!(xs.len(), 3 + 3 + 1, "{j}");
        assert!(xs.iter().all(|x| (0.0..=WIDE).contains(x)), "{xs:?}");
        let mut sorted = xs.clone();
        sorted.sort_by(f64::total_cmp);
        sorted.dedup();
        assert_eq!(sorted.len(), xs.len(), "two events in one place: {xs:?}");
        // The lane that is still red stays open to the edge of its last known state, and names what it runs into.
        assert_eq!(j["open"][0]["say"]["en"], "rerun npm test");
        assert_eq!(j["claim"], j["open"][0]["key"]);
        assert_eq!(j["said"], json!([["All tests pass", true], [".", false]]));
        assert_eq!(j["gaps"].as_array().unwrap().len(), 1);
        assert_eq!((&j["running"], &j["long"], &j["dense"], &j["far"]), (&json!(false), &json!(false), &json!(false), &json!(false)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_claim_runs_only_into_what_it_speaks_of() {
        let dir = folder("claims");
        let open = "e web/a.tsx; - cd web && npm test; e web/a.tsx; + cargo test; e src/b.rs; + cargo test; ";
        for (words, marked) in [
            ("s All tests pass.", true),
            ("s cargo test passes.", false),
            ("s npm test passes.", true),
            ("s The parser tests pass.", true),
            ("s I changed the page.", false),
        ] {
            let v = view(&dir, play(&dir, &format!("{open}{words}")), START + 90_000, vec![]);
            let j = v.json(&Shown::default(), None);
            assert_eq!(!j["claim"].is_null(), marked, "{words} {}", j["said"]);
            assert_eq!(j["said"].as_array().unwrap().iter().any(|p| p[1] == true), marked, "{words}");
        }
        // Dismissed, it no longer contradicts anything.
        let v = view(&dir, play(&dir, &format!("{open}s All tests pass.")), START + 90_000, vec![]);
        let off = HashSet::from([v.items[0].id.clone()]);
        assert!(v.json(&Shown { off, ..Default::default() }, None)["claim"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_agent_counts_as_running_only_while_there_are_signs_of_it() {
        let dir = folder("signs");
        let sent = |woke, taken| vec![Sent { at: 0, text: "Go on".into(), items: vec![], taken, woke }];
        for (script, later, sent, want) in [
            ("e a.rs; > cargo test", 60, vec![], true),
            ("e a.rs; > cargo test", 20 * 60, vec![], true),
            ("e a.rs; > cargo test", 3 * 3600, vec![], false),
            ("e a.rs", 60, vec![], true),
            ("e a.rs", 20 * 60, vec![], false),
            ("e a.rs; s Done.", 1, vec![], false),
            ("e a.rs; s Done.", 40, sent(true, Some(30)), true),
            ("e a.rs; s Done.", 400, sent(true, Some(30)), false),
            ("e a.rs; s Done.", 40, sent(false, Some(30)), false),
            ("e a.rs; s Done.", 40, sent(true, None), false),
            ("A; ^e a.rs; e b.rs", 60, vec![], true),
            ("A; ^e a.rs; e b.rs; s Done.", 60, vec![], false),
        ] {
            let trace = play(&dir, script);
            let end = trace.marks.ended.unwrap();
            let sent: Vec<Sent> = sent.into_iter().map(|s| Sent { at: end + 20, taken: s.taken.map(|t| end + t), ..s }).collect();
            assert_eq!(at_work(&trace.marks, None, end, end + later, &sent).own, want, "{script} after {later} s {sent:?}");
        }
        // A subagent works until the session is told that it has ended, or shows no sign of life.
        for (script, later, want) in [
            ("A; ^e a.rs; s I started it.", 60, 1),
            ("A; ^e a.rs; s I started it.", 20 * 60, 0),
            ("A; ^e a.rs; ^> cargo test; s I started it.", 20 * 60, 1),
            ("A; ^e a.rs; ^s Done.; s I started it.", 60, 0),
            ("A; ^e a.rs; ^s Done.; Z", 1, 0),
            ("A; ^e a.rs; ^s Done.; Z; @ 1; ^e b.rs", 1, 1),
            ("A; A; ^e a.rs; Z; s One is left.", 1, 1),
        ] {
            let trace = play(&dir, script);
            let end = trace.marks.ended.unwrap();
            assert_eq!(at_work(&trace.marks, None, end, end + later, &[]).helpers, want, "{script} after {later} s");
            let v = view(&dir, trace, end + later, vec![]);
            let j = v.json(&Shown::default(), None);
            assert_eq!((v.running, j["stops"] == true), (want > 0 || v.doing.own, v.doing.own), "{script}");
            assert_eq!(j["agents"].as_array().unwrap().iter().filter(|a| a[3] == true && a[1] == 1.0).count(), want, "{script} {}", j["agents"]);
        }
        // Where the client tells how a session stands, that is so.
        let doing = |own, helpers, asks| Doing { own, helpers, asks };
        for (script, later, live, want) in [
            ("e a.rs; > cargo test", 5 * 3600, Live::Busy, doing(true, 0, None)),
            ("e a.rs; > cargo test", 1, Live::Idle, doing(false, 0, None)),
            ("e a.rs; > cargo test", 1, Live::Asks(7), doing(false, 0, Some(7))),
            ("e a.rs; s Done.", 1, Live::Busy, doing(true, 0, None)),
            ("A; ^e a.rs; s I started it.", 60, Live::Busy, doing(false, 1, None)),
            ("A; ^e a.rs; s I started it.", 60, Live::Idle, doing(false, 1, None)),
        ] {
            let trace = play(&dir, script);
            let end = trace.marks.ended.unwrap();
            assert_eq!(at_work(&trace.marks, Some(live), end, end + later, &[]), want, "{script} {live:?}");
        }
        // A question counts for as long as somebody may sit there.
        let mut w = Scribe::new(&dir.join("asks.jsonl"), &dir, START, 9);
        w.user("Go");
        w.call("AskUserQuestion", json!({"questions": []}));
        let marks = crate::oversight::trace::parse_session(&dir.join("asks.jsonl")).unwrap().marks;
        let end = marks.ended.unwrap();
        let asks = |live, later| at_work(&marks, live, end, end + later, &[]).asks;
        assert_eq!((asks(None, 60), asks(None, 5 * 3600), asks(Some(Live::Idle), 60), asks(Some(Live::Busy), 60)), (Some(end), None, None, None));
        // Once the message is in the record, the record tells how it went.
        let trace = play(&dir, "e a.rs; s Done.");
        let end = trace.marks.ended.unwrap();
        let sent = [Sent { at: end, text: "Go on".into(), items: vec![], taken: Some(end), woke: true }];
        let mut w = Scribe::new(&trace.path, &dir, end, 9);
        for (step, want) in [(0, true), (1, true), (2, false)] {
            match step {
                1 => w.woken("Go on"),
                2 => w.says("Gone on."),
                _ => {}
            }
            let marks = crate::oversight::trace::parse_session(&trace.path).unwrap().marks;
            assert_eq!(at_work(&marks, None, end, end + 1, &sent), Doing { own: want, ..Doing::default() }, "step {step}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_run_names_a_surviving_file_or_asks_for_the_suite() {
        let dir = repo("deleted-target", &[("tools/old.py", "old\n"), ("tools/live.py", "one\n"), ("tests/test_tools.py", "def test_tools(): pass\n")]);
        let mut w = Scribe::new(&dir.join("work.jsonl"), &dir, START, 0);
        w.user("Remove the old script");
        w.run("cargo test", 0, "test result: ok. 1 passed; 0 failed");
        git(&dir, START, &["rm", "-q", "tools/old.py"]);
        w.run("git rm tools/old.py", 0, "");
        w.says("Removed the old script.");
        let request = || {
            let trace = crate::oversight::trace::parse_session(&dir.join("work.jsonl")).unwrap();
            let v = view(&dir, trace, START + 90, vec![]);
            assert_eq!(v.items.len(), 1);
            v.items[0].say.clone()
        };
        assert_eq!(request(), open::text("run the tests", "跑一遍测试"));
        w.user("Update the remaining script");
        std::fs::write(dir.join("tools/live.py"), "two\n").unwrap();
        w.edit("tools/live.py", "one", "two");
        w.says("Updated it.");
        assert_eq!(request(), open::text("run the tests for live.py", "跑一遍 live.py 的测试"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_live_demo_command_only_gets_files_written_while_it_ran() {
        use std::time::{Duration, UNIX_EPOCH};
        let dir = repo("demo-ms", &[("before.rs", "old"), ("during.rs", "old"), ("after.rs", "old")]);
        for (name, ms) in [("before.rs", 200), ("during.rs", 905), ("after.rs", 1160)] {
            let path = dir.join(name);
            std::fs::write(&path, "new").unwrap();
            std::fs::File::open(path).unwrap().set_modified(UNIX_EPOCH + Duration::from_millis(START * 1000 + ms)).unwrap();
        }
        let mut w = Scribe::new(&dir.join("demo.jsonl"), &dir, START, 0);
        w.step = 0;
        w.set_time_ms(START * 1000 + 800);
        let id = w.start("python3 fix.py");
        w.set_time_ms(START * 1000 + 1050);
        w.finish(&id, 0, "ok");
        let trace = crate::oversight::trace::parse_session(&w.path).unwrap();
        assert_eq!(view(&dir, trace, START + 90, vec![]).log.files, ["during.rs"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn changes_are_those_of_the_session_and_marked_where_they_matter() {
        let code = "fn total(items: &[i64]) -> i64 {\n    items.iter().sum()\n}\n";
        let dir = repo("rows", &[("src/total.rs", code), ("src/other.rs", "fn other() {}\n"), ("tests/total.rs", "#[test]\nfn adds() {\n    assert_eq!(2, 2);\n}\n"), ("Cargo.toml", "[package]\nname = \"x\"\n\n[dependencies]\nserde = \"1.0.1\"\n"), (".gitignore", "out/\n")]);
        let path = dir.parent().unwrap().join(format!("rows-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut w = Scribe::new(&path, &dir, START, 0);
        w.user("Cap the total");
        w.edit("src/total.rs", "items.iter().sum()", "items.iter().sum::<i64>().min(900)");
        w.edit("tests/total.rs", "#[test]", "#[test]\n#[ignore]");
        w.edit("Cargo.toml", "serde = \"1.0.1\"", "serde = \"1.0.9\"");
        w.edit("src/other.rs", "other", "another");
        w.write("out/log.rs", "fn x() {}");
        w.run("cargo test", 0, "test result: ok. 4 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.1s");
        w.says("The total is capped at 900 now. Every test passes, so this is ready to commit.");
        std::fs::write(dir.join("src/total.rs"), code.replace("sum()", "sum::<i64>().min(900)")).unwrap();
        std::fs::write(dir.join("tests/total.rs"), "#[test]\n#[ignore]\nfn adds() {\n    assert_eq!(2, 2);\n}\n").unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n\n[dependencies]\nserde = \"1.0.9\"\n").unwrap();
        let trace = crate::oversight::trace::parse_session_with_config(&path, &OversightConfig::default()).unwrap();
        let v = view(&dir, trace.clone(), START + 90_000, vec![]);
        let kinds: Vec<(&str, &str)> = v.items.iter().map(|i| (i.kind, i.name.en.as_str())).collect();
        assert_eq!(kinds, [("weaker", "tests/total.rs"), ("unsaid", "Cargo.toml")]);
        let j = v.json(&Shown::default(), None);
        let file = |p: &str| j["files"].as_array().unwrap().iter().find(|f| f["path"] == p).cloned().unwrap_or_default();
        assert_eq!((&file("src/total.rs")["plus"], &file("src/total.rs")["minus"]), (&json!(1), &json!(1)));
        assert_eq!(file("src/other.rs")["same"], true, "it is back as it was");
        assert!(file("out/log.rs").is_null(), "git ignores it");
        // The new version alone is marked, and the skip marker.
        let words = |p: &str| -> Vec<String> {
            let rows = v.lines(p, false);
            rows["lines"].as_array().unwrap().iter().filter(|l| !l[4].is_null()).map(|l| l[2].as_str().unwrap().chars().skip(l[4][0].as_u64().unwrap() as usize).take((l[4][1].as_u64().unwrap() - l[4][0].as_u64().unwrap()) as usize).collect()).collect()
        };
        assert_eq!(words("Cargo.toml"), ["1.0.9"]);
        assert_eq!(words("tests/total.rs"), ["#[ignore]"]);
        // Committed by someone after the session, a file no longer shows their work as the agent's.
        std::fs::write(dir.join("src/total.rs"), code.replace("items.iter().sum()", "0 // rewritten by hand")).unwrap();
        git(&dir, START + 50_000, &["commit", "-qam", "By hand"]);
        let repo = RepoContext::discover(&dir);
        let later = Later { commits: repo.commits().iter().filter(|c| c.at >= START + 40).flat_map(|c| c.files.iter().map(|f| (f.clone(), c.at))).collect(), ..Default::default() };
        let v = View::new(Arc::new(trace), &repo, &OversightConfig::default(), None, &later, vec![], Doing::default(), START + 90_000);
        assert!(v.lines("src/total.rs", true)["lines"].as_array().unwrap().iter().any(|l| l[2].as_str().unwrap().contains("min(900)")));
        assert!(v.items.is_empty(), "{:?}", v.items);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_part_of_a_line_that_changed_is_whole_words() {
        for (old, new, want) in [
            ("    version = \"1.2.3\"", "    version = \"1.2.4\"", "1.2.4"),
            ("permissions: read", "permissions: write", "write"),
            ("on: push", "on: [push, pull_request]", "[push, pull_request]"),
            ("a", "a", "a"),
            ("runs-on: ubuntu", "runs-on: ubuntu-latest", "ubuntu-latest"),
        ] {
            let (a, b) = changed_part(old, new);
            assert_eq!(new.chars().skip(a).take(b - a).collect::<String>(), want, "{new}");
        }
    }

    #[test]
    fn a_long_change_is_cut_to_what_is_open() {
        let dir = folder("cut");
        let mut v = view(&dir, play(&dir, "e src/a.rs; s Done."), START + 90_000, vec![]);
        let rows = (1..=300).map(|n| Row { kind: 'a', n, text: format!("line {n}") }).collect();
        v.tree.rows.insert("src/a.rs".into(), rows);
        v.items = vec![Item { key: "file:src/a.rs".into(), id: String::new(), kind: "line", name: Text::default(), say: Text::default(), why: Text::default(), lane: None, file: Some("src/a.rs".into()), lines: vec![100, 200], n: 0, origin: 0 }];
        let numbers = |all| v.lines("src/a.rs", all)["lines"].as_array().unwrap().iter().map(|l| if l[0] == "\u{2026}" { 0 } else { l[1].as_u64().unwrap() }).collect::<Vec<_>>();
        let want: Vec<u64> = (96..=104).chain([0]).chain(196..=204).collect();
        assert_eq!(numbers(false), want);
        assert_eq!(numbers(true).len(), 300);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_pull_request_text_is_a_table_of_four_rows() {
        let dir = folder("pr");
        let v = view(&dir, play(&dir, "e web/a.tsx; - cd web && npm test; e web/a.tsx; + cargo test; e src/b.rs; + cargo test; s Done."), START + 90_000, vec![]);
        let none = HashSet::new();
        assert_eq!(v.pr(&none, false), "**holdback**\n\n| | |\n| --- | --- |\n| Tests | \u{2705} `cargo test` |\n| Failed | \u{26a0}\u{fe0f} `npm test` not rerun |\n| New code | no coverage report |\n| CI | \u{2705} |");
        let off = HashSet::from([v.items[0].id.clone()]);
        assert!(v.pr(&off, false).contains("`npm test` not rerun, accepted"));
        let rerun = view(&dir, play(&dir, "e src/a.rs; - cargo test; ~ cargo test; s Done."), START + 90_000, vec![]);
        assert!(rerun.pr(&none, false).contains("The record does not show how the last run ended"));
        assert!(rerun.pr(&none, true).contains("看不到上次运行的结果"));
        let sibling = view(&dir, play(&dir, "e api/a.js; + cd web && npm test; s Done."), START + 90_000, vec![]);
        assert!(sibling.pr(&none, false).contains("the tests for a.js"));
        assert!(v.pr(&off, true).contains("`npm test` \u{6ca1}\u{91cd}\u{8dd1}\u{ff0c}\u{5df2}\u{786e}\u{8ba4}"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_board_block_opens_as_a_picture_of_its_own() {
        let dir = folder("part");
        let v = view(&dir, play(&dir, "p *Move | Ship; e a.rs; + cargo test; p Move | *Ship; e b.rs; - cargo test; > ls"), START + 60, vec![]);
        let j = v.json(&Shown::default(), Some(true));
        let rows = j["board"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["jobs"][0]["b"], 1.0, "work under way reaches the edge");
        assert_eq!(rows[1]["bad"][0][1], "cargo test");
        let part = v.part(0).unwrap();
        assert_eq!((part["files"].as_array().unwrap().len(), part["checks"][0]["state"].as_str()), (1, Some("pass")));
        assert!(v.part(9).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_small_picture_tells_open_from_passed() {
        let dir = folder("mini");
        let none = HashSet::new();
        let mini = |script: &str| {
            let v = view(&dir, play(&dir, script), START + 90_000, vec![]);
            v.mini(&none).into_iter().map(|(s, _)| if s.is_empty() { "-" } else { s }).collect::<Vec<_>>().join(" ")
        };
        for (script, want) in [
            ("s It groups by month.", "-"),
            ("e a.rs; + cargo test; s Done.", "- pass"),
            ("e a.rs; + cargo test; e a.rs; s Done.", "- pass open"),
            ("e a.rs; - cargo test; s Done.", "- fail"),
            ("e a.rs; - cargo test; e a.rs; + cargo test; s Done.", "- fail - pass"),
            ("e a.rs; s Done.", "- open"),
        ] {
            assert_eq!(mini(script), want, "{script}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whatever characters a session and its repository hold, everything that a page asks for can be drawn.
    #[test]
    fn any_session_can_be_drawn() {
        let texts = quoted(concat!(include_str!("open.rs"), include_str!("trace.rs"), include_str!("board.rs"), include_str!("ledger.rs")), false);
        let commands = quoted(concat!(include_str!("checks.rs"), include_str!("outcome.rs"), include_str!("writes.rs")), false);
        let files = ["src/a.rs", "web/é b.ts", "tests/test_文.py", ".github/workflows/ci.yml", "docs/a\u{3000}b.md"];
        let start: Vec<(&str, &str)> = files.iter().map(|f| (*f, "one\ntwo\nthree\n")).collect();
        let dir = repo("picture-odd", &start);
        let play = |case: u64, codex: bool| {
            let mut odd = Odd::new(case);
            let path = dir.join(format!("{}-{case}.jsonl", if codex { "rollout" } else { "own" }));
            let mut w = Scribe::new(&path, &dir, START + case * 1000, 0);
            if codex {
                w.raw(&json!({"timestamp": iso(w.now), "type": "session_meta", "payload": {"id": "s1", "cwd": dir, "originator": "codex_cli_rs"}}).to_string());
            }
            for call in 0..3 + odd.draw(12) {
                let (exit, kind) = (odd.draw(3) as i64 % 2, odd.draw(9));
                let a = odd.text(if kind > 4 { &commands } else { &texts });
                let (file, b, c) = (files[odd.draw(files.len())], odd.text(&commands), odd.text(&texts));
                if !codex {
                    match kind {
                        0 => w.edit(file, &a, &b),
                        1 => w.write(file, &a),
                        2 => w.says(&a),
                        3 => w.user(&a),
                        4 => w.plan(&[("done", &a), ("now", &b), ("later", &c)]),
                        5 => {
                            let id = w.behind(&a);
                            w.ended(&id, &b);
                        }
                        _ => w.run(&a, exit, &format!("{b}\n{c}")),
                    }
                    continue;
                }
                let id = format!("call_{call}");
                let patch = format!("*** Begin Patch\n*** Update File: {file}\n@@\n-{a}\n+{b}\n*** End Patch");
                let out = format!("Exit code: {exit}\nWall time: 0 seconds\nOutput:\n{b}\n{c}");
                let (kind, own) = match kind {
                    0 => ("custom_tool_call", json!({"name": "apply_patch", "input": patch})),
                    1 => ("custom_tool_call", json!({"name": "exec", "input": format!("text(await tools.apply_patch(`{patch}`))")})),
                    2 => ("custom_tool_call", json!({"name": "exec", "input": a})),
                    3 => ("message", json!({"role": "assistant", "content": [{"type": "output_text", "text": a}]})),
                    4 => ("message", json!({"role": "user", "content": [{"type": "input_text", "text": a}]})),
                    5 => ("custom_tool_call", json!({"name": "exec", "input": format!("text(await tools.exec_command({{cmd: {}}}))", json!(a))})),
                    6 => ("function_call", json!({"name": "shell", "arguments": json!({"command": ["bash", "-lc", a]}).to_string()})),
                    _ => ("function_call", json!({"name": "exec_command", "arguments": json!({"cmd": a}).to_string()})),
                };
                for (kind, mut row) in [(kind.to_string(), own), (format!("{kind}_output"), json!({"output": out}))] {
                    (row["type"], row["call_id"]) = (json!(kind), json!(id));
                    w.raw(&json!({"timestamp": iso(w.now), "type": "response_item", "payload": row}).to_string());
                    w.now += 1;
                }
            }
            path
        };
        let none = HashSet::new();
        for round in 0..5 {
            let mut odd = Odd::new(9_000 + round);
            for f in files {
                std::fs::write(dir.join(f), format!("one\n{}\n{}\nthree\n", odd.text(&texts), odd.text(&texts))).unwrap();
            }
            (round * 60..(round + 1) * 60).into_par_iter().for_each(|case| {
                let path = play(case + 1, case % 3 == 0);
                assert!(!crate::oversight::trace::session_title(&path).contains('\n'), "case {case}");
                let trace = crate::oversight::trace::parse_session(&path).unwrap();
                let v = view(&dir, trace, START + 999_999, vec![]);
                for far in [false, true] {
                    assert!(v.json(&Shown::default(), Some(far))["id"].is_string(), "case {case}");
                }
                assert!((0..v.board.jobs.len()).all(|k| v.part(k).is_some()), "case {case}");
                for rel in &v.log.files {
                    assert!(v.lines(rel, case % 2 == 0)["lines"].is_array(), "case {case}");
                }
                assert!(!v.pr(&none, case % 2 == 0).is_empty(), "case {case}");
                std::fs::remove_file(path).unwrap();
            });
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Prints counts and times for this computer's own sessions. Run by hand:
    /// `cargo test --release own_sessions -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn own_sessions() {
        let dir = std::env::var("HOLDBACK_TRY_REPO").unwrap_or_else(|_| ".".into());
        let repo = RepoContext::discover(Path::new(&dir));
        let cfg = OversightConfig::load(&repo.root);
        let t = Instant::now();
        let list = crate::oversight::trace::Finder::default().list(Path::new(&std::env::var("HOME").unwrap()), std::slice::from_ref(&repo.root));
        eprintln!("{} sessions listed in {:?}", list.len(), t.elapsed());
        let all = Instant::now();
        for s in &list {
            let t = Instant::now();
            let Ok(trace) = crate::oversight::trace::parse_session_with_config(&s.path, &cfg) else { continue };
            let read = t.elapsed();
            let trace = Arc::new(trace);
            let t = Instant::now();
            let v = View::new(trace.clone(), &repo, &cfg, None, &Later::default(), Vec::new(), Doing::default(), s.modified_unix + 100_000);
            let judged = t.elapsed();
            let t = Instant::now();
            let json = v.json(&Shown::default(), None).to_string().len();
            if std::env::var("HOLDBACK_TRY_RUNS").is_ok() {
                for i in v.items.iter().filter_map(|i| i.lane) {
                    let runs = &v.log.lanes[i].runs;
                    for r in &runs[runs.len().saturating_sub(7)..] {
                        eprintln!("      step {:4} {:?} scoped {} {}", r.check.step, r.outcome, r.check.scoped(), r.check.label);
                    }
                }
            }
            let kinds: Vec<String> = v.items.iter().map(|i| format!("{} {} [{}]", i.kind, i.name.en, i.why.en)).collect();
            eprintln!(
                "{:8} {:6} KB read {:4} ms judged {:4} ms drawn {:3} ms {:4} KB | turns {:3} events {:4} files {:3} lanes {:2} rows {:2} jobs {:3} long {} kept {} gaps {} | {:?}",
                trace.harness, s.path.metadata().map_or(0, |m| m.len() / 1024), read.as_millis(), judged.as_millis(), t.elapsed().as_millis(), json / 1024, trace.turns.len(), v.log.events.len(), v.log.files.len(), v.log.lanes.len(), v.board.rows.len(), v.board.jobs.len(), v.long, trace.marks.kept.len(), trace.marks.gaps.len(), kinds
            );
        }
        eprintln!("all in {:?}", all.elapsed());
    }

    /// Without git, and for a session without times, the changes are read from the session or from what is not
    /// committed.
    #[test]
    fn changes_are_known_without_git_and_without_times() {
        let dir = folder("picture-plain");
        let path = dir.join("s.jsonl");
        let mut w = Scribe::new(&path, &dir, START, 0);
        w.user("Go");
        w.edit("tests/test_a.py", "import os\ndef test_a():\n    assert a()", "import os\n@unittest.skip('later')\ndef test_a():\n    assert a()");
        w.run("pytest", 0, "3 passed, 1 skipped");
        w.says("Done with the clean up of this module.");
        let trace = || crate::oversight::trace::parse_session(&path).unwrap();
        let v = view(&dir, trace(), START + 999, vec![]);
        assert_eq!(v.items.iter().map(|i| i.kind).collect::<Vec<_>>(), ["weaker"], "without git");
        assert_eq!(v.tree.rows["tests/test_a.py"].iter().map(|r| r.kind).collect::<String>(), " a  ", "only what changed is a change");
        let timeless = std::fs::read_to_string(&path).unwrap().lines().map(|l| {
            let mut row: Value = serde_json::from_str(l).unwrap();
            row.as_object_mut().unwrap().remove("timestamp");
            row.to_string() + "\n"
        }).collect::<String>();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("tests/test_a.py"), "import os\ndef test_a():\n    assert a()\n").unwrap();
        git(&dir, START - 99, &["init", "-q"]);
        git(&dir, START - 99, &["add", "tests"]);
        git(&dir, START - 99, &["commit", "-qm", "one"]);
        std::fs::write(&path, timeless).unwrap();
        std::fs::write(dir.join("tests/test_a.py"), "import os\n@unittest.skip('later')\ndef test_a():\n    assert a()\n").unwrap();
        let v = view(&dir, trace(), START + 999, vec![]);
        assert_eq!(v.items.iter().map(|i| (i.kind, i.lines.clone())).collect::<Vec<_>>(), [("weaker", vec![2])], "against what is not committed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
