//! All projects of this computer in a few words: where an agent is at work, where one waits for the user, and how much is
//! open. The sessions of a project that no page shows are read when their agents have stopped, and only these few words
//! of them stay in memory.
use crate::oversight::desk::{Desk, live};
use crate::oversight::git::{RepoContext, Stamp, hash};
use crate::oversight::live::Live;
use crate::oversight::mail::{Mailbox, now_ms};
use crate::oversight::open::{self, Text};
use crate::oversight::picture::{Doing, SILENT, at_work};
use crate::oversight::trace::{Recent, SessionInfo, SessionTrace};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Sessions that went on within this many seconds count.
const LATELY: u64 = 3 * 86_400;
/// So many projects beside the one on the page, and so many sessions of each.
const PROJECTS: usize = 6;
const SESSIONS: usize = 8;
/// The end of a turn is worth a word when the agent worked on it for this many seconds.
const WORTH: u64 = 60;
/// Whoever sits there sees it at once. The others hear of it after this many seconds, and for as long as the second
/// number says.
const CALLS: std::ops::Range<u64> = 8..10 * 60;
/// What an agent asks is told with the call, when that is known by then.
const KNOWN: u64 = 30;
/// How long it is known that a folder does not count.
const OTHER: Duration = Duration::from_secs(60);

/// What stays of a session that was judged.
struct Brief {
    /// The record and the commit that this rests on.
    on: (Stamp, Option<String>),
    open: usize,
    first: Option<Text>,
    wants: Option<String>,
    /// When the agent stopped by itself, after a turn that the user did something else in.
    done: Option<u64>,
}

#[derive(Default)]
pub struct Around {
    known: Mutex<HashMap<PathBuf, Brief>>,
    /// Folders that do not count, and since when that is known. To ask for one that is gone can take 10 ms, such as below
    /// /home on a Mac.
    other: Mutex<(Option<Instant>, HashSet<String>)>,
    /// One look at the sessions of all projects at a time.
    busy: Mutex<()>,
}

/// A session of late, the commit that is checked out where it worked, and what its agent does.
struct Late {
    s: Recent,
    head: Option<String>,
    doing: Doing,
}

/// Where the sessions of a folder belong: the number of the project, the repository or worktree, and its commit.
type Place = (usize, Arc<RepoContext>, Option<String>);

/// A folder that is not meant to last, such as those that scripts work in.
fn fleeting(dir: &Path, home: &Path) -> bool {
    let inside = |p: &Path| p.starts_with(std::env::temp_dir()) || ["/tmp", "/private/tmp", "/var/folders", "/private/var/folders"].iter().any(|t| p.starts_with(t));
    inside(dir) && !inside(home)
}

/// When the agent finished what it worked on by itself, if that took long enough.
fn done(trace: &SessionTrace) -> Option<u64> {
    let (turn, ended) = (trace.turns.last()?, trace.marks.ended?);
    // A turn can go on after its end, when a command in the background is done or a message comes from the workbench.
    let before = turn.closed.len().checked_sub(2).map(|i| turn.closed[i].0);
    let began = match before {
        Some(step) => trace.marks.times.iter().find(|(s, _)| *s > step).map_or(ended, |(_, at)| *at),
        None => turn.at?,
    };
    (!trace.marks.halted && !trace.marks.unfinished && ended >= began + WORTH).then_some(ended)
}

impl Desk {
    /// What the agent of a session does now. Its record is only read when nothing else tells.
    fn doing(&self, s: &Recent, repo: &RepoContext, known: &HashMap<String, Live>, now: u64) -> Doing {
        let touched = (s.stamp.1 / 1_000_000_000) as u64;
        let live = live(s.harness, &s.path, known);
        match live {
            Some(Live::Busy) => Doing { own: true, ..Doing::default() },
            Some(Live::Asks(since)) => Doing { asks: Some(since), ..Doing::default() },
            _ if now.saturating_sub(touched) > SILENT => Doing::default(),
            _ => self.parse(&s.path, &self.config(&repo.root)).map_or(Doing::default(), |trace| {
                let sent = Mailbox::of(self.state(), &s.path.to_string_lossy()).look().sent;
                at_work(&trace.marks, live, touched, now, &sent)
            }),
        }
    }

    /// The project at `dir` and the others that had sessions of late, each by the folder that it goes by.
    fn projects(&self, dir: Option<&str>) -> Vec<(PathBuf, Vec<Late>)> {
        let mut found = vec![(self.main(&self.repo(dir)), Vec::new())];
        let (now, known) = (now_ms() / 1000, self.notes.look(&self.home));
        let mut other = self.around.other.lock().expect("lock");
        if other.0.is_none_or(|at| at.elapsed() > OTHER) {
            *other = (Some(Instant::now()), HashSet::new());
        }
        let mut all = self.finder.recent(&self.home, now.saturating_sub(LATELY), |cwd| !other.1.contains(cwd));
        all.sort_by_key(|s| std::cmp::Reverse(s.stamp.1));
        let here = found[0].0.clone();
        let mut places: HashMap<String, Option<Place>> = HashMap::new();
        for s in all {
            let place = places.entry(s.cwd.clone()).or_insert_with(|| {
                let dir = Path::new(&s.cwd);
                let there = dir.is_dir().then(|| self.place(&s.cwd));
                let Some(repo) = there.filter(|r| r.root == here || (r.git_dir.is_some() && !fleeting(dir, &self.home))) else {
                    other.1.insert(s.cwd.clone());
                    return None;
                };
                let main = self.main(&repo);
                let i = match found.iter().position(|(p, _)| *p == main) {
                    Some(i) => i,
                    None if found.len() > PROJECTS => return None,
                    None => {
                        found.push((main, Vec::new()));
                        found.len() - 1
                    }
                };
                let head = repo.head();
                Some((i, repo, head))
            });
            let Some((i, repo, head)) = place else { continue };
            if found[*i].1.len() < SESSIONS {
                let doing = self.doing(&s, repo, &known, now);
                found[*i].1.push(Late { s, head: head.clone(), doing });
            }
        }
        found
    }

    /// The projects for the page, and the sessions that call for the user: those that ask something, and those that
    /// stopped a moment ago. The second value says that some have to be judged first, which `catch_up` does.
    pub fn around(&self, dir: Option<&str>) -> (Value, bool) {
        let mut stale = false;
        let now = now_ms() / 1000;
        let projects = self.projects(dir);
        let known = self.around.known.lock().expect("lock");
        let (mut rows, mut calls) = (Vec::new(), Vec::new());
        for (i, (main, sessions)) in projects.iter().enumerate() {
            let name = main.file_name().map(|n| n.to_string_lossy().to_string());
            let (mut open, mut all_known) = (0, true);
            for l in sessions {
                let brief = known.get(&l.s.path).filter(|b| b.on.0 == l.s.stamp && b.on.1 == l.head);
                // What it left open the last time says little while it goes on.
                if l.doing.running() {
                    continue;
                }
                all_known &= brief.is_some();
                if l.doing.asks.is_none() {
                    open += brief.map_or(0, |b| b.open);
                }
                let Some((kind, at)) = l.doing.asks.map(|at| ("asks", at)).or(brief.and_then(|b| b.done).map(|at| ("done", at))) else { continue };
                let ago = now.saturating_sub(at);
                if l.s.script || ago < CALLS.start || (brief.is_none() && ago < KNOWN) || (kind == "done" && ago >= CALLS.end) {
                    continue;
                }
                calls.push(json!({
                    "id": l.s.path.display().to_string(), "repo": main.display().to_string(), "name": name, "who": open::who(l.s.harness),
                    "title": self.finder.about(&l.s), "kind": kind, "at": at, "wants": brief.and_then(|b| b.wants.as_ref()),
                    "open": brief.map(|b| b.open), "first": brief.and_then(|b| b.first.as_ref()).map(|t| json!({"en": t.en, "zh": t.zh})),
                }));
            }
            stale |= !all_known;
            if i > 0 {
                rows.push(json!({
                    "repo": main.display().to_string(), "name": name, "open": all_known.then_some(open),
                    "asks": sessions.iter().filter(|l| l.doing.asks.is_some()).count(),
                    "running": sessions.iter().filter(|l| l.doing.running()).count(),
                }));
            }
        }
        rows.sort_by_key(|r| r["name"].as_str().unwrap_or("").to_lowercase());
        let mark = hash((Value::from(rows.clone()).to_string(), Value::from(calls.clone()).to_string()));
        (json!({"mark": mark.to_string(), "projects": rows, "calls": calls}), stale)
    }

    /// Judges the sessions that stopped since the last time, on one thread, so that the page and the agents come first.
    pub fn catch_up(&self, dir: Option<&str>) {
        static CALM: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
        let Ok(_busy) = self.around.busy.try_lock() else { return };
        let Some(calm) = CALM.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(1).build().ok()) else { return };
        calm.install(|| {
            for (main, sessions) in self.projects(dir) {
                let still: Vec<&Late> = sessions.iter().filter(|l| !l.doing.running()).collect();
                let known = |l: &&Late| self.around.known.lock().expect("lock").get(&l.s.path).is_some_and(|b| b.on.0 == l.s.stamp && b.on.1 == l.head);
                if !still.iter().all(known) {
                    self.judge_still(&main, &still);
                }
            }
        });
    }

    fn judge_still(&self, main: &Path, still: &[&Late]) {
        let new: Vec<PathBuf> = still.iter().map(|l| l.s.path.clone()).filter(|p| !self.holds(p)).collect();
        let list = still.iter().map(|l| SessionInfo {
            path: l.s.path.clone(),
            harness: l.s.harness,
            cwd: l.s.cwd.clone(),
            label: String::new(),
            title: String::new(),
            modified_unix: (l.s.stamp.1 / 1_000_000_000) as u64,
        });
        let (all, kept) = (self.read_all(list.collect()), self.saved());
        let (now, _) = self.judge_all(main, &all, &kept);
        let mut known = self.around.known.lock().expect("lock");
        for l in still {
            // One that cannot be read says nothing, and is not read again until it changes.
            let mut brief = Brief { on: (l.s.stamp, l.head.clone()), open: 0, first: None, wants: None, done: None };
            if let Some(((info, _, trace), n)) = all.iter().zip(&now).find(|((i, ..), _)| i.path == l.s.path) {
                let off = self.shown(info, &n.view, false, &kept).off;
                brief.open = n.view.open(&off).count();
                brief.first = n.view.open(&off).find(|i| !i.say.en.is_empty()).map(|i| i.say.clone());
                brief.wants = trace.marks.wants.clone();
                brief.done = done(trace);
            }
            known.insert(l.s.path.clone(), brief);
        }
        drop(known);
        self.forget(&new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oversight::desk::tests::{Computer, repository};
    use crate::oversight::live::tests::note;

    const OPEN: &str = "e src/a.rs; @ 2; + cargo test; e src/a.rs; s All tests pass.";

    /// What the page gets, once nothing is left to judge.
    fn settled(desk: &Desk) -> Value {
        desk.catch_up(None);
        let (now, stale) = desk.around(None);
        assert!(!stale, "{now}");
        now
    }

    /// Each project as its name, what is open, how many ask and how many work.
    fn rows(now: &Value) -> Vec<(String, Value, u64, u64)> {
        let row = |p: &Value| (p["name"].as_str().unwrap().to_string(), p["open"].clone(), p["asks"].as_u64().unwrap(), p["running"].as_u64().unwrap());
        now["projects"].as_array().unwrap().iter().map(row).collect()
    }

    fn calls(now: &Value) -> Vec<(String, String)> {
        let text = |c: &Value, k: &str| c[k].as_str().unwrap().rsplit('/').next().unwrap().trim_end_matches(".jsonl").to_string();
        let mut all: Vec<_> = now["calls"].as_array().unwrap().iter().map(|c| (text(c, "id"), text(c, "kind"))).collect();
        all.sort();
        all
    }

    #[test]
    fn other_projects_are_told_in_a_few_words() {
        let c = Computer::new("around-projects");
        let of = |name: &str| c.dir.join("work").join(name);
        for name in ["acme.app", "shop", "docs", "old"] {
            repository(&of(name));
        }
        c.session("here", 9000, OPEN);
        c.session_in(&of("shop"), "a", 9000, OPEN);
        c.session_in(&of("shop"), "b", 8000, "e src/b.rs; s Done.");
        c.session_in(&of("docs"), "c", 60, "e a.md; > make");
        let old = std::fs::File::options().append(true).open(c.session_in(&of("old"), "d", LATELY + 9000, OPEN)).unwrap();
        old.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(LATELY + 9000)).unwrap();
        std::fs::create_dir_all(of("notes")).unwrap();
        c.session_in(&of("notes"), "e", 9000, OPEN);
        let desk = c.desk();
        let (now, stale) = desk.around(None);
        assert_eq!((rows(&now), stale), (vec![("docs".into(), json!(0), 0, 1), ("shop".into(), Value::Null, 0, 0)], true), "a number that is not known yet is not made up");
        let now = settled(&desk);
        // `old` had nothing of late, and `notes` is no repository.
        assert_eq!(rows(&now), [("docs".into(), json!(0), 0, 1), ("shop".into(), json!(2), 0, 0)]);
        let counted = desk.sessions(of("shop").to_str());
        assert_eq!(counted["sessions"].as_array().unwrap().iter().map(|s| s["open"].as_u64().unwrap()).sum::<u64>(), 2, "the same as on the page");
        // Seen from the other side.
        let there = Desk::new(of("shop"), false, None, None, c.dir.clone(), c.dir.join("state"));
        assert_eq!(rows(&settled(&there)), [("acme.app".into(), json!(1), 0, 0), ("docs".into(), json!(0), 0, 1)]);
        // Nothing of them stays in memory but the page's own sessions.
        assert!(!there.holds(Path::new(&c.session("here", 9000, OPEN))));
    }

    #[test]
    fn what_calls_for_the_user_is_told() {
        let c = Computer::new("around-calls");
        let shop = c.dir.join("work/shop");
        repository(&c.repo);
        repository(&shop);
        let told = |desk: &Desk| calls(&settled(desk));
        let none: Vec<(String, String)> = Vec::new();
        // It worked for a minute and a half and stopped a moment ago.
        let id = c.session_in(&shop, "long", 170, OPEN);
        let desk = c.desk();
        let now = settled(&desk);
        assert_eq!(calls(&now), [("long".into(), "done".into())]);
        let call = &now["calls"][0];
        assert_eq!((call["id"].as_str(), call["name"].as_str(), call["open"].as_u64(), call["first"]["en"].as_str()), (Some(id.as_str()), Some("shop"), Some(1), Some("rerun cargo test")));
        // One that asks is told for as long as it does.
        note(&c.dir, "long", "waiting", Some("permission prompt"), c.now - 5000, false);
        assert_eq!(told(&desk), [("long".into(), "asks".into())]);
        note(&c.dir, "long", "busy", None, c.now, false);
        assert_eq!(told(&desk), none);
        note(&c.dir, "long", "idle", None, c.now, false);
        assert_eq!(told(&desk), [("long".into(), "done".into())]);
        for (script, ago) in [("e src/a.rs; s Done.", 20), (OPEN, 5000)] {
            c.session_in(&shop, "long", ago, script);
            assert_eq!(told(&c.desk()), none, "short, or long ago: {script}");
        }
        // With what it wants to do.
        c.session_in(&shop, "long", 170, "e src/a.rs; @ 2; > npm publish");
        note(&c.dir, "long", "waiting", Some("permission prompt"), c.now - 60, false);
        assert_eq!(settled(&c.desk())["calls"][0]["wants"], "npm publish");
        // Nobody sits before a session that a script started.
        let row = std::fs::read_to_string(&id).unwrap();
        std::fs::write(&id, row.replace("\"cwd\":", "\"entrypoint\":\"sdk-cli\",\"cwd\":")).unwrap();
        let now = settled(&c.desk());
        assert_eq!((calls(&now), rows(&now)[0].2), (none.clone(), 1));
        note(&c.dir, "long", "idle", None, c.now, false);
        // The user stopped it, and so knows.
        c.session_in(&shop, "long", 170, "e src/a.rs; @ 2; > cargo test");
        let halt = json!({"type": "user", "timestamp": crate::oversight::scribe::iso(c.now), "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]}});
        std::fs::write(&id, format!("{}{halt}
", std::fs::read_to_string(&id).unwrap())).unwrap();
        assert_eq!(told(&c.desk()), none);
        // The project on the page is no other project, but its sessions call as well.
        c.session("own", 170, OPEN);
        let now = settled(&c.desk());
        assert_eq!((calls(&now), rows(&now).len()), (vec![("own".into(), "done".into())], 1));
    }
}
