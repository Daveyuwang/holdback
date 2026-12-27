//! A long session from further away: a row per step of the agent's plan, or per request where it keeps none, and
//! clock time from left to right. Work is cut into blocks at each commit and each new step.
use crate::oversight::git::is_logic_rel;
use crate::oversight::open::{Item, Log, Outcome, Text, What, text};
use crate::oversight::trace::{PlanStep, SessionTrace};
use std::collections::HashSet;

/// A pause counts as at most this many seconds, so that a night does not flatten the day before it.
const PAUSE: u64 = 20 * 60;
/// More commits or more seconds of work than this, and a session opens as a board.
const COMMITS: usize = 3;
const WORK: u64 = 2 * 3600;
const MOST_ROWS: usize = 8;

/// The step that is under way in a plan.
fn at_hand(plan: &[PlanStep]) -> Option<&str> {
    let step = plan.iter().find(|s| s.state == "in_progress").or(plan.iter().find(|s| s.state != "completed"));
    step.map(|s| s.text.as_str())
}

/// After which step of the record the agent took up what its plan has in hand now.
pub fn step_began(plans: &[(usize, Vec<PlanStep>)]) -> Option<usize> {
    let now = at_hand(&plans.last()?.1);
    plans.iter().rev().take_while(|(_, p)| at_hand(p) == now).last().map(|(s, _)| *s)
}

/// Clock time as a place from left to right.
#[derive(Debug, Clone, Default)]
pub struct Clock {
    /// Seconds since 1970 and the seconds drawn up to then.
    pub knots: Vec<(u64, u64)>,
}

impl Clock {
    pub fn new(times: impl Iterator<Item = u64>) -> Self {
        let mut times: Vec<u64> = times.collect();
        times.sort_unstable();
        times.dedup();
        let mut knots: Vec<(u64, u64)> = Vec::new();
        for (i, t) in times.iter().enumerate() {
            let gap = i.checked_sub(1).map_or(0, |p| t - times[p]);
            let drawn = knots.last().map_or(0, |k| k.1) + gap.min(PAUSE);
            // Three points in a line need no middle one.
            if let [.., a, b] = knots[..]
                && b.0 - a.0 == b.1 - a.1
                && gap <= PAUSE
            {
                knots.pop();
            }
            knots.push((*t, drawn));
        }
        Self { knots }
    }

    /// Seconds of work, without the long pauses.
    pub fn work(&self) -> u64 {
        self.knots.last().map_or(0, |k| k.1)
    }

    pub fn x(&self, t: u64) -> f64 {
        let whole = self.work().max(1) as f64;
        let i = self.knots.partition_point(|k| k.0 <= t);
        let drawn = match (i.checked_sub(1).map(|p| self.knots[p]), self.knots.get(i)) {
            (Some(a), Some(b)) => a.1 as f64 + (t - a.0) as f64 / (b.0 - a.0) as f64 * (b.1 - a.1) as f64,
            (Some(a), None) => a.1 as f64,
            _ => 0.0,
        };
        drawn / whole * super::picture::WIDE
    }
}

pub fn is_long(log: &Log, clock: &Clock) -> bool {
    log.events.iter().filter(|e| matches!(e.what, What::Commit(_))).count() > COMMITS || clock.work() > WORK
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub text: String,
    /// Its number in the plan.
    pub number: Option<usize>,
    /// `done`, `now` or `later`.
    pub state: &'static str,
    /// How many earlier rows this one stands for.
    pub fold: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub row: usize,
    /// First and last event, the last one excluded.
    pub from: usize,
    pub to: usize,
    pub a: u64,
    pub b: u64,
    /// `pass`: a test passed after its last change. `wait`: none did. `plain`: it changed no code. `now`: under way.
    pub state: &'static str,
}

/// A number over time.
#[derive(Debug, Clone)]
pub struct Series {
    pub label: Text,
    /// The command it is read from.
    pub cmd: String,
    pub points: Vec<(u64, f64)>,
    pub goal: Option<f64>,
    pub lane: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct Board {
    pub rows: Vec<Row>,
    pub jobs: Vec<Job>,
    pub clock: Clock,
}

/// The versions of the plan that belong to the one the agent keeps now: each shares a step with the next.
fn family(plans: &[(usize, Vec<PlanStep>)]) -> &[(usize, Vec<PlanStep>)] {
    let Some((_, last)) = plans.last() else { return &[] };
    let mut known: HashSet<&str> = last.iter().map(|s| s.text.as_str()).collect();
    let mut from = plans.len() - 1;
    while let Some((_, earlier)) = from.checked_sub(1).map(|i| &plans[i]) {
        if !earlier.iter().any(|s| known.contains(s.text.as_str())) {
            break;
        }
        known.extend(earlier.iter().map(|s| s.text.as_str()));
        from -= 1;
    }
    &plans[from..]
}

impl Board {
    pub fn new(trace: &SessionTrace, log: &Log, clock: Clock) -> Self {
        let plans = family(&trace.marks.plans);
        let latest: &[PlanStep] = plans.last().map_or(&[], |(_, p)| p);
        // Rows open in this order: requests before the plan, steps the agent dropped from it, the plan, later requests.
        let mut rows: Vec<Row> = Vec::new();
        // From which event on which row is worked on.
        let mut spans: Vec<(usize, usize)> = Vec::new();
        // What the user wrote right after a step comes after it.
        let after = |step: usize| log.events.partition_point(|e| e.step < step || (e.step == step && !matches!(e.what, What::Say(_))));
        let starts = plans.first().map_or(log.events.len(), |(s, _)| after(*s));
        let row = |rows: &mut Vec<Row>, text: &str| {
            rows.push(Row { text: text.to_string(), number: None, state: "done", fold: 0 });
            rows.len() - 1
        };
        let first = trace.turns.iter().find_map(|t| t.said.clone()).unwrap_or_default();
        let asks = |rows: &mut Vec<Row>, spans: &mut Vec<(usize, usize)>, from: usize, to: usize, open: Option<String>| {
            if let Some(t) = open {
                spans.push((from, row(rows, &t)));
            }
            for (i, e) in log.events.iter().enumerate().take(to).skip(from) {
                if let What::Say(t) = &e.what {
                    spans.push((i, row(rows, t)));
                }
            }
        };
        asks(&mut rows, &mut spans, 0, starts, (starts > 0 || plans.is_empty()).then_some(first));
        if !plans.is_empty() {
            let base = rows.len();
            let mut texts: Vec<&str> = Vec::new();
            for s in plans.iter().flat_map(|(_, p)| p) {
                if !latest.iter().any(|l| l.text == s.text) && !texts.contains(&s.text.as_str()) {
                    texts.push(&s.text);
                }
            }
            texts.extend(latest.iter().map(|s| s.text.as_str()));
            for t in &texts {
                let known = latest.iter().position(|s| s.text == *t);
                let state = known.map_or("done", |i| match latest[i].state {
                    "completed" => "done",
                    "in_progress" => "now",
                    _ => "later",
                });
                rows.push(Row { text: t.to_string(), number: known.map(|i| i + 1), state, fold: 0 });
            }
            let mut current = None;
            for (step, plan) in plans {
                let hand = at_hand(plan).and_then(|t| texts.iter().position(|x| *x == t));
                if hand.is_some() && hand != current {
                    spans.push((after(*step), base + hand.unwrap_or(0)));
                    current = hand;
                }
            }
            if at_hand(latest).is_none() {
                let ended = plans.last().map_or(0, |(s, _)| after(*s));
                asks(&mut rows, &mut spans, ended, log.events.len(), None);
            }
        }
        let live = log.live_from.is_some();
        if live && at_hand(latest).is_none() && let Some((_, r)) = spans.last() {
            rows[*r].state = "now";
        }

        let mut jobs: Vec<Job> = Vec::new();
        for (i, (from, r)) in spans.iter().enumerate() {
            let to = spans.get(i + 1).map_or(log.events.len(), |s| s.0);
            let mut start = *from;
            for at in *from..to.max(*from) {
                let last = at + 1 == to;
                if matches!(log.events[at].what, What::Commit(_)) || last {
                    jobs.extend(job(log, *r, start, at + 1, live && i + 1 == spans.len() && last));
                    start = at + 1;
                }
            }
        }
        if live && let Some((_, r)) = spans.last() && jobs.last().is_none_or(|j| j.state != "now") {
            // It has begun, and changed nothing yet.
            let began = step_began(&trace.marks.plans).unwrap_or(0);
            let at = trace.marks.times.iter().rev().find(|(s, _)| *s <= began).or(trace.marks.times.last()).map_or(0, |(_, t)| *t);
            let end = log.events.len();
            jobs.push(Job { row: *r, from: end, to: end, a: at, b: at, state: "now" });
        }
        let mut board = Self { rows, jobs, clock };
        board.fold();
        board
    }

    /// Puts finished rows from the start into one when there are too many to look at.
    fn fold(&mut self) {
        // A request that changed nothing needs no row, unless there is nothing else.
        let used: HashSet<usize> = self.jobs.iter().map(|j| j.row).collect();
        let mut keep: Vec<usize> = (0..self.rows.len()).filter(|i| self.rows[*i].number.is_some() || self.rows[*i].state == "now" || used.contains(i)).collect();
        if keep.is_empty() {
            keep.extend(self.rows.len().checked_sub(1));
        }
        let over = keep.len().saturating_sub(MOST_ROWS);
        let early: Vec<usize> = if over > 0 { keep.iter().copied().take_while(|i| self.rows[*i].state == "done").take(over + 1).collect() } else { Vec::new() };
        let mut rows: Vec<Row> = Vec::new();
        let mut place = vec![0; self.rows.len()];
        for i in keep {
            if early.len() > 1 && early.contains(&i) {
                if rows.is_empty() {
                    rows.push(Row { text: String::new(), number: None, state: "done", fold: early.len() });
                }
            } else {
                rows.push(self.rows[i].clone());
            }
            place[i] = rows.len() - 1;
        }
        for j in &mut self.jobs {
            j.row = place[j.row];
        }
        self.rows = rows;
    }

    /// The last finished step of the plan that no test has passed on since. Asked only while the agent works on:
    /// once it stops, its checks are judged as in any session. A plan that has its tests still ahead is left alone.
    pub fn loose_step(&self, log: &Log) -> Option<(usize, Item)> {
        static TESTS: std::sync::OnceLock<fancy_regex::Regex> = std::sync::OnceLock::new();
        let tests = TESTS.get_or_init(|| fancy_regex::Regex::new(r"(?i)\b(?:tests?|testing|verif\w*|check\w*|validat\w*|qa|ci)\b|测试|测一|验证|检查|跑通").expect("valid regex"));
        log.live_from?;
        if self.rows.iter().any(|r| r.number.is_some() && r.state != "done" && tests.is_match(&r.text).unwrap_or(false)) {
            return None;
        }
        let job = self.jobs.iter().rev().find(|j| j.state == "wait" && self.rows[j.row].number.is_some() && self.rows[j.row].state == "done")?;
        let n = self.rows[job.row].number?;
        let since = log.events[job.from..job.to].iter().filter(|e| matches!(e.what, What::Edit { .. })).map(|e| e.step).max()?;
        let item = Item {
            key: format!("step:{}", self.rows[job.row].text),
            id: format!("step:{}@{since}", self.rows[job.row].text),
            kind: "step",
            name: text(format!("step {n}"), format!("第 {n} 步")),
            say: text(format!("run the tests for step {n}"), format!("跑测试确认第 {n} 步")),
            why: text("It says done. No test has passed since", "它说做完了，之后没有测试通过"),
            lane: None,
            file: None,
            lines: Vec::new(),
            n,
            origin: since,
        };
        Some((job.row, item))
    }
}

/// The work between two cuts, if there was any.
fn job(log: &Log, row: usize, from: usize, to: usize, now: bool) -> Option<Job> {
    let edits: Vec<(usize, usize)> = (from..to).filter_map(|i| if let What::Edit { file, .. } = log.events[i].what { Some((i, file)) } else { None }).collect();
    if edits.is_empty() && !now {
        return None;
    }
    let times: Vec<u64> = log.events[from..to].iter().filter(|e| !matches!(e.what, What::Say(_) | What::Sent(_))).filter_map(|e| e.at).collect();
    let (a, b) = (times.iter().min().copied()?, times.iter().max().copied()?);
    let code: Vec<(usize, usize)> = edits.into_iter().filter(|(_, f)| is_logic_rel(&log.files[*f])).collect();
    let state = if now {
        "now"
    } else if code.is_empty() {
        "plain"
    } else if code.iter().all(|(i, f)| log.proven(*i, *f, log.events.len())) {
        "pass"
    } else {
        "wait"
    };
    Some(Job { row, from, to, a, b, state })
}

/// How the numbers went: the tests of each suite, then what the user or the agent asked to follow.
pub fn numbers(trace: &SessionTrace, log: &Log, tracks: &[super::config::Track]) -> Vec<Series> {
    let mut out: Vec<Series> = Vec::new();
    let times = |lane: usize| {
        log.events.iter().filter_map(move |e| if let What::Run { lane: l, run } = e.what { (l == lane).then_some((e.at?, run)) } else { None })
    };
    let mut lanes: Vec<usize> = (0..log.lanes.len()).filter(|i| log.lanes[*i].kind == "test").collect();
    lanes.sort_by_key(|i| std::cmp::Reverse(log.lanes[*i].runs.len()));
    for i in lanes {
        let lane = &log.lanes[i];
        let points: Vec<(u64, f64)> = times(i)
            .filter_map(|(at, run)| {
                let r = &lane.runs[run];
                (r.outcome == Outcome::Pass && !r.check.scoped()).then_some((at, r.check.tests? as f64))
            })
            .collect();
        if points.len() > 1 {
            let label = if out.is_empty() { text("Tests", "测试") } else { text(&lane.name, &lane.name) };
            out.push(Series { label, cmd: lane.name.clone(), points, goal: None, lane: Some(i) });
        }
    }
    for (i, t) in tracks.iter().enumerate() {
        let at = |step: usize| trace.marks.times.iter().rev().find(|(s, _)| *s <= step).map(|(_, t)| *t);
        let points: Vec<(u64, f64)> = trace.turns.iter().flat_map(|t| &t.numbers).filter(|n| n.1 == i).filter_map(|n| Some((at(n.0)?, n.2))).collect();
        out.push(Series { label: text(&t.label, &t.label), cmd: t.command.clone(), points, goal: t.goal, lane: None });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oversight::git::RepoContext;
    use crate::oversight::open::tests::{folder, play};
    use std::path::Path;

    fn board(dir: &Path, script: &str, running: bool) -> (SessionTrace, Log, Board) {
        let trace = play(dir, script);
        let log = Log::new(&trace, &RepoContext::discover(dir), running, &[]);
        let clock = Clock::new(log.events.iter().filter_map(|e| e.at));
        let board = Board::new(&trace, &log, clock);
        (trace, log, board)
    }

    /// One line per row: its state, number, text and the states of its blocks.
    fn draw(b: &Board) -> String {
        let jobs = |r: usize| b.jobs.iter().filter(|j| j.row == r).map(|j| format!(" {}", j.state)).collect::<String>();
        let name = |r: &Row| if r.fold > 0 { format!("[{} more]", r.fold) } else { r.text.clone() };
        b.rows.iter().enumerate().map(|(i, r)| format!("{}{} {}:{}", r.state, r.number.map_or(String::new(), |n| format!(" {n}")), name(r), jobs(i))).collect::<Vec<_>>().join(" / ")
    }

    #[test]
    fn rows_are_the_plan_or_the_requests_and_blocks_end_at_commits_and_steps() {
        let dir = folder("board");
        for (script, running, want) in [
            // no plan: a row per request that changed something
            ("e a.rs; + cargo test; c one; e a.rs; s Done.", false, "done Please do the work: pass wait"),
            ("e a.rs; + cargo test; s Done.; t Why?; s Because.; t Fix b; e b.rs; + cargo test; s Done.", false, "done Please do the work: pass / done Fix b: pass"),
            ("e README.md; s Done.", false, "done Please do the work:"),
            ("s Done.; t Go on; e a.rs", true, "now Go on: now"),
            // a plan: a row per step
            ("p *Move | Test; e a.rs; + cargo test; p Move | *Test; e b.rs; > cargo test", true, "done 1 Move: pass / now 2 Test: now"),
            ("p *Move | Test; e a.rs; p Move | *Test; e b.rs; + cargo test; p Move | Test; s Done.", false, "done 1 Move: pass / done 2 Test: pass"),
            ("p *Move | Ship; e a.rs; p Move | *Ship; e b.rs; > ls", true, "done 1 Move: wait / now 2 Ship: now"),
            // nothing for a test to show
            ("p *Style | Ship; e page.css; p Style | *Ship; > ls", true, "done 1 Style: plain / now 2 Ship: now"),
            // work before the plan belongs to the request
            ("e a.rs; + cargo test; p *Move | Ship; e b.rs; + cargo test; p Move | *Ship; > ls", true, "done Please do the work: pass / done 1 Move: pass / now 2 Ship: now"),
            // a step that left the plan keeps its work
            ("p *Move | Ship; e a.rs; + cargo test; p *Copy | Ship; e b.rs; + cargo test; p Copy | Ship; s Done.", false, "done Move: pass / done 1 Copy: pass / done 2 Ship:"),
            // a new plan that shares nothing with the last one starts over
            ("p *Move; e a.rs; + cargo test; p Move; s Done.; t Next; p *Paint; e b.rs; + cargo test; p Paint; s Done.", false, "done Please do the work: pass / done 1 Paint: pass"),
            // requests after a finished plan
            ("p *Move; e a.rs; + cargo test; p Move; s Done.; t Rename it; e b.rs; s Done.", false, "done 1 Move: pass / done Rename it: wait"),
        ] {
            let (_, _, b) = board(&dir, script, running);
            assert_eq!(draw(&b), want, "{script}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn many_finished_rows_fold_into_one() {
        let dir = folder("fold");
        let script: String = (1..=12).map(|i| format!("t Task {i}; e src/a{i}.rs; + cargo test; s Done.;")).collect();
        let (_, _, b) = board(&dir, &script, false);
        assert_eq!(b.rows.len(), MOST_ROWS);
        assert_eq!(draw(&b).split(" / ").next().unwrap(), "done [5 more]: pass pass pass pass pass");
        assert_eq!(b.rows.last().unwrap().text, "Task 12");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_step_without_a_test_is_asked_about_while_the_agent_works_on() {
        let dir = folder("loose");
        for (script, running, want) in [
            ("p *Move | Ship; e a.rs; p Move | *Ship; e b.rs; > ls", true, "run the tests for step 1"),
            ("p *Move | Ship; e a.rs; p Move | *Ship; e b.rs; s Done.", false, ""),
            ("p *Move | Ship; e a.rs; + cargo test; p Move | *Ship; e b.rs; > ls", true, ""),
            ("p *Move | Ship; e a.rs; p Move | *Ship; e b.rs; + cargo test; > ls", true, ""),
            ("p *Move | Run the tests; e a.rs; p Move | *Run the tests; > ls", true, ""),
            ("p *Move | \u{8dd1}\u{6d4b}\u{8bd5}; e a.rs; p Move | *\u{8dd1}\u{6d4b}\u{8bd5}; > ls", true, ""),
            ("p *Move | Ship; e notes.md; p Move | *Ship; > ls", true, ""),
        ] {
            let (_, log, b) = board(&dir, script, running);
            assert_eq!(b.loose_step(&log).map_or(String::new(), |(_, i)| i.say.en), want, "{script}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pause_takes_little_room_and_work_adds_up() {
        // A minute apart for an hour, a night, and another hour.
        let times = (0..=60).map(|m| m * 60).chain((0..=60).map(|m| 50_000 + m * 60));
        let c = Clock::new(times);
        assert_eq!(c.work(), 2 * 3600 + PAUSE);
        assert_eq!(c.knots.len(), 4, "{:?}", c.knots);
        assert!(c.x(0) == 0.0 && (c.x(53_600) - crate::oversight::picture::WIDE).abs() < 1e-9);
        assert!((c.x(3600) - 3600.0 / 8400.0 * crate::oversight::picture::WIDE).abs() < 1e-9);
        let steps: Vec<f64> = (0..540).map(|i| c.x(i * 100)).collect();
        assert!(steps.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(Clock::new(std::iter::empty()).x(5), 0.0);
        assert_eq!(Clock::new([7].into_iter()).x(9), 0.0);
    }

    #[test]
    fn a_session_is_long_by_its_commits_or_its_hours_of_work() {
        let dir = folder("long");
        let long = |script: &str| {
            let (_, log, b) = board(&dir, script, false);
            is_long(&log, &b.clock)
        };
        assert!(!long("e a.rs; c 1; e a.rs; c 2; e a.rs; c 3"));
        assert!(long("e a.rs; c 1; e a.rs; c 2; e a.rs; c 3; e a.rs; c 4"));
        assert!(!long("e a.rs; @ 600; e a.rs"), "one long pause is no work");
        assert!(long(&"e a.rs; @ 19;".repeat(8)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn numbers_come_from_full_runs_and_tracked_commands() {
        use crate::oversight::config::{OversightConfig, Track};
        use crate::oversight::scribe::Scribe;
        let dir = folder("numbers");
        let path = dir.join("s.jsonl");
        let mut w = Scribe::new(&path, &dir, 1_790_000_000, 0);
        w.user("Speed it up");
        for (n, jobs) in [(10, "412"), (12, "1,250.5")] {
            w.edit("src/a.rs", "a", "b");
            w.run("cargo test", 0, &format!("test result: ok. {n} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s"));
            w.run("cargo test parser", 0, "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.1s");
            w.run("./load --jobs", 0, &format!("done\nthroughput: {jobs} jobs/s"));
        }
        // Below its goal it fails, and the number counts all the same. A run that was killed has none.
        w.run("./load --jobs", 1, "throughput: 905 jobs/s");
        w.run("./load --jobs", 137, "throughput: 9 jobs/s");
        let cfg = OversightConfig { tracks: vec![Track { label: "Jobs/s".into(), command: "load".into(), pattern: r"throughput: ([\d.,]+)".into(), goal: Some(1000.0) }], ..Default::default() };
        let trace = crate::oversight::trace::parse_session_with_config(&path, &cfg).unwrap();
        let log = Log::new(&trace, &RepoContext::discover(&dir), false, &[]);
        let got: Vec<(String, Vec<f64>)> = numbers(&trace, &log, &cfg.tracks).into_iter().map(|s| (s.label.en, s.points.into_iter().map(|p| p.1).collect())).collect();
        assert_eq!(got, [("Tests".to_string(), vec![10.0, 12.0]), ("Jobs/s".to_string(), vec![412.0, 1250.5, 905.0])]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
