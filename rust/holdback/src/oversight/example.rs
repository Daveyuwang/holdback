//! A made-up project with a few sessions and a pretend agent, for `holdback demo`, for a first look where there are no
//! sessions yet, and for the tests of the page. The code is a real repository, the sessions are records in the
//! clients' own formats, and what the user sends takes the same way as to a real agent. No model is called.
use crate::oversight::config::Track;
use crate::oversight::desk::Desk;
use crate::oversight::mail::{self, Mailbox, now_ms};
use crate::oversight::scribe::{Scribe, iso};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the pretend agent takes for a step.
pub const PACE: Duration = Duration::from_millis(900);
/// Lines of the project that its coverage report calls untested, by file.
const UNTESTED: [(&str, &str); 2] = [("src/billing/discount.rs", "total_cents > 50_000"), ("service/src/retry.rs", "Error::GaveUp")];
/// What hook mode covered in the example. The numbers are put on later, because holdback itself would replace a
/// stand-in that stands in this source.
const COVERED: [(&str, &str); 4] = [("SECRET_1", "acme-local-only"), ("SECRET_2", "demo-token-5f21c0"), ("PRIVATE_PERSON_1", "Mina Okafor"), ("PRIVATE_EMAIL_1", "mina.okafor@northwind.example")];
/// What the functions of the made-up files are called.
const VERBS: [&str; 10] = ["open", "claim", "finish", "release", "expire", "count", "list", "find", "merge", "close"];

const FILES: [(&str, &str); 14] = [
    (".gitignore", "target/\nnode_modules/\ncoverage/\n.env\nconfig/local.toml\n"),
    ("Cargo.toml", "[package]\nname = \"acme-billing\"\nversion = \"0.3.1\"\nedition = \"2024\"\n\n[workspace]\nmembers = [\"service\"]\n"),
    ("Makefile", "check:\n\tcargo test\n"),
    (".github/workflows/ci.yml", "name: ci\non: [push]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: cargo test --release --all-targets\n"),
    ("config/app.toml", "[db]\nuser = \"billing\"\npassword = \"change-me\"\n"),
    ("docs/queue.md", "# Scheduled jobs\n\nEach job runs from cron.\n"),
    ("load/run.js", "export const jobs = 20000;\n"),
    ("web/package.json", "{\n  \"name\": \"invoice\",\n  \"scripts\": { \"test\": \"vitest run\", \"build\": \"vite build\" }\n}\n"),
    ("web/src/InvoiceTable.test.tsx", "test(\"shows the total\", () => {\n  expect(draw({ total: 10 })).toContain(\"10\");\n});\n"),
    ("web/src/InvoiceTable.tsx", "export function InvoiceTable({ total }: { total: number }) {\n  return (\n    <table>\n      <tbody>\n        <tr><td>Total</td><td>{total}</td></tr>\n      </tbody>\n    </table>\n  );\n}\n"),
    ("src/billing/discount.rs", "#[derive(Clone, Copy)]\npub enum Tier {\n    Standard,\n    Enterprise,\n}\n\npub fn compute_discount(total_cents: u64, tier: Tier) -> u64 {\n    match tier {\n        Tier::Standard => 0,\n        Tier::Enterprise => total_cents / 10,\n    }\n}\n"),
    ("src/billing/invoice.rs", "/// Rounds to whole cents.\npub fn round_cents(value: f64) -> u64 {\n    (value * 100.0).round() as u64 / 100\n}\n"),
    ("src/billing/refund.rs", "pub fn refund(order: &Order, amount_cents: u64) -> Result<u64, Error> {\n    let refund = Refund::new(order, amount_cents)?;\n    let id = refund.save()?;\n    Ok(id)\n}\n"),
    ("tests/billing_test.rs", "use acme_billing::billing::discount::{Tier, compute_discount};\n\n#[test]\nfn standard_has_no_discount() {\n    assert_eq!(compute_discount(10_000, Tier::Standard), 0);\n}\n"),
];
const RETRY: &str = "//! Calls the billing service, and tries again when it does not answer.\nuse crate::errors::Error;\nuse std::time::Duration;\n\npub struct Policy {\n    pub base: Duration,\n    pub limit: u32,\n}\n\nimpl Default for Policy {\n    fn default() -> Self {\n        Self { base: Duration::from_millis(200), limit: 3 }\n    }\n}\n\npub enum Answer<T> {\n    Ready(T),\n    Later,\n}\n\nfn jitter(wait: Duration, seed: u32) -> Duration {\n    wait + wait * (seed % 100) / 400\n}\n\npub async fn retry<T>(policy: &Policy, mut call: impl AsyncFnMut() -> Result<Answer<T>, Error>) -> Result<T, Error> {\n    let mut attempt = 0;\n    loop {\n        attempt += 1;\n        let error = match call().await {\n            Ok(Answer::Ready(value)) => return Ok(value),\n            Ok(Answer::Later) => Error::Busy,\n            Err(error) => error,\n        };\n        let wait = policy.base * 2u32.pow(attempt);\n        if attempt > 3 { return Err(error); }\n        tokio::time::sleep(jitter(wait, attempt)).await;\n    }\n}\n";
/// Files whose content nobody needs to read closely. `touch` changes them a little each time.
const PLAIN: [&str; 26] = [
    "src/lib.rs", "src/queue.rs", "src/retry.rs", "src/scheduler.rs", "src/worker.rs", "src/pool.rs", "src/jobs/email.rs", "src/jobs/export.rs", "tests/queue_test.rs", "tests/jobs_test.rs", "tests/retry_test.rs",
    "service/src/api.rs", "service/src/client.rs", "service/src/store.rs", "service/src/config.rs", "service/src/errors.rs", "service/src/routes.rs", "service/src/auth.rs", "service/src/metrics.rs", "service/src/main.rs", "service/src/lib.rs", "service/src/queue.rs", "service/src/tax.rs", "service/tests/api_test.rs", "service/tests/store_test.rs", "web/src/api.ts",
];

/// Two smaller projects beside it, by name, with their files.
const STORE: (&str, [(&str, &str); 3]) = ("acme-store", [
    ("package.json", "{\n  \"name\": \"store\",\n  \"scripts\": { \"test\": \"vitest run\" }\n}\n"),
    ("src/pay.ts", "export const pay = (order: Order) => card(order);\n"),
    ("src/pay.test.ts", "test(\"pays by card\", () => expect(pay(order)).toBe(\"card\"));\n"),
]);
const DOCS: (&str, [(&str, &str); 3]) = ("acme-docs", [
    ("package.json", "{\n  \"name\": \"docs\",\n  \"scripts\": { \"test\": \"vitest run\" }\n}\n"),
    ("src/search.ts", "export const find = (words: string) => pages.filter((p) => p.text.includes(words));\n"),
    ("src/search.test.ts", "test(\"finds a page\", () => expect(find(\"setup\").length).toBe(1));\n"),
]);

/// A sentence in the two languages of the workbench.
type Both = (&'static str, &'static str);
/// The files that a step of the plan worked on, and after how many minutes it committed with how many passing tests.
type Work = (&'static [&'static str], &'static [(u64, usize)]);

/// What the sessions share.
struct Place {
    repo: PathBuf,
    home: PathBuf,
    state: PathBuf,
    zh: bool,
    pace: Duration,
    /// Untested lines that have a test by now.
    tested: Mutex<Vec<&'static str>>,
    /// How often each file of `PLAIN` was changed.
    touched: Mutex<HashMap<String, usize>>,
    /// Which session read which of `COVERED`.
    covered: Mutex<Vec<(usize, String)>>,
    /// Git takes one command at a time.
    git: Mutex<()>,
    over: Arc<AtomicBool>,
}

impl Place {
    /// A smaller project beside this one.
    fn beside(&self, (name, files): (&str, [(&str, &str); 3]), now: u64) -> Result<Arc<Place>> {
        let (home, state, over) = (self.home.clone(), self.state.clone(), self.over.clone());
        let place = Place { repo: self.repo.with_file_name(name), home, state, zh: self.zh, pace: self.pace, tested: Mutex::default(), touched: Mutex::default(), covered: Mutex::default(), git: Mutex::default(), over };
        for (rel, text) in files {
            place.write(rel, text)?;
        }
        place.start(now)?;
        Ok(Arc::new(place))
    }

    /// Makes a repository with one commit of what is there.
    fn start(&self, now: u64) -> Result<()> {
        self.git(now, &["init", "-q", "-b", "main"])?;
        self.git(now - 3 * 86_400, &["add", "."])?;
        self.git(now - 3 * 86_400, &["commit", "-qm", "Start"])
    }

    fn t(&self, (en, zh): Both) -> &'static str {
        if self.zh { zh } else { en }
    }

    fn git(&self, at: u64, args: &[&str]) -> Result<()> {
        let _turn = self.git.lock().expect("lock");
        let mut git = Command::new("git");
        // Nothing of the user's own settings, such as signed commits or hooks, belongs in here.
        git.args(["-c", "user.name=Demo", "-c", "user.email=demo@example.invalid"]).args(args).current_dir(&self.repo);
        git.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_AUTHOR_DATE", format!("@{at} +0000")).env("GIT_COMMITTER_DATE", format!("@{at} +0000"));
        let out = git.output().context("holdback demo needs git")?;
        if !out.status.success() {
            bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    fn write(&self, rel: &str, text: &str) -> Result<()> {
        let path = self.repo.join(rel);
        std::fs::create_dir_all(path.parent().context("no folder")?)?;
        Ok(std::fs::write(path, text)?)
    }

    fn change(&self, rel: &str, old: &str, new: &str) -> Result<()> {
        let text = std::fs::read_to_string(self.repo.join(rel))?;
        if !text.contains(old) {
            bail!("{rel} does not have {old:?}");
        }
        self.write(rel, &text.replacen(old, new, 1))
    }

    /// Writes the coverage report anew, as a test run does.
    fn measure(&self) -> Result<()> {
        let tested = self.tested.lock().expect("lock");
        let mut report = String::new();
        for (rel, gap) in UNTESTED {
            report += &format!("SF:{rel}\n");
            for (i, line) in std::fs::read_to_string(self.repo.join(rel))?.lines().enumerate().filter(|(_, l)| l.contains("=>") || l.contains("let ") || l.contains("if ") || l.contains("Err(")) {
                report += &format!("DA:{},{}\n", i + 1, u8::from(!line.contains(gap) || tested.contains(&rel)));
            }
            report += "end_of_record\n";
        }
        self.write("coverage/lcov.info", &report)
    }
}

/// The user stopped the agent.
#[derive(Debug)]
struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("stopped")
    }
}

impl std::error::Error for Stopped {}

/// One session, whose past is written down first and which then answers messages.
struct Agent {
    place: Arc<Place>,
    w: Scribe,
    /// The session goes on now. Until then its past is written, and nothing takes time.
    now: bool,
    /// Where it runs `cargo test`, as the start of the command.
    folder: &'static str,
    /// Messages that came while it worked.
    more: VecDeque<String>,
    /// A subagent that is still at work.
    helper: Option<Scribe>,
    /// The call it waits for.
    call: Option<String>,
    /// What it does with a message. It adds to the list what it did, and leaves it empty when it goes on working.
    does: fn(&mut Agent, &str, &[String], &mut Vec<Both>) -> Result<()>,
}

impl Agent {
    fn new(place: &Arc<Place>, n: usize, start: u64, does: fn(&mut Agent, &str, &[String], &mut Vec<Both>) -> Result<()>) -> Result<Self> {
        let folder: String = place.repo.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let dir = place.home.join(".claude/projects").join(folder);
        std::fs::create_dir_all(&dir)?;
        let w = Scribe::new(&dir.join(format!("{n}{n}{n}{n}0000-0000-4000-8000-000000000000.jsonl")), &place.repo, start, 0);
        Ok(Self { place: place.clone(), w, now: false, folder: "", more: VecDeque::new(), helper: None, call: None, does })
    }

    fn id(&self) -> String {
        self.w.path.display().to_string()
    }

    fn t(&self, both: Both) -> &'static str {
        self.place.t(both)
    }

    fn mail(&self) -> Mailbox {
        Mailbox::of(&self.place.state, &self.id())
    }

    /// The record, with its clock set right.
    fn w(&mut self) -> &mut Scribe {
        if self.now {
            self.w.now = now_ms() / 1000;
        }
        &mut self.w
    }

    fn event(&self, name: &str, more: Value) -> Option<Value> {
        let mut event = json!({"hook_event_name": name, "transcript_path": self.id()});
        event.as_object_mut()?.extend(more.as_object()?.clone());
        mail::answer(&self.place.state, &event, &|_, _| None)
    }

    /// The end of a call: time went by, and the plugin's hook looks for a message.
    fn ends(&mut self, id: &str, exit: i64, out: &str, work: impl FnOnce(&Place) -> Result<()>) -> Result<()> {
        if self.now {
            std::thread::sleep(self.place.pace);
        }
        work(&self.place)?;
        self.w().finish(id, exit, out);
        if !self.now {
            return Ok(());
        }
        match self.event("PostToolUse", json!({})) {
            Some(v) if v["continue"] == false => return Err(Stopped.into()),
            Some(v) => self.more.extend(v["hookSpecificOutput"]["additionalContext"].as_str().and_then(|s| s.split_once("\n\n")).map(|(_, text)| text.to_string())),
            None => {}
        }
        Ok(())
    }

    fn edit(&mut self, rel: &str, old: &str, new: &str) -> Result<()> {
        let file = self.place.repo.join(rel);
        let id = self.w().call("Edit", json!({"file_path": file, "old_string": old, "new_string": new}));
        self.ends(&id, 0, "The file has been updated.", |p| p.change(rel, old, new))
    }

    /// Changes a file of `PLAIN` a little.
    fn touch(&mut self, rel: &str) -> Result<()> {
        let k = {
            let mut touched = self.place.touched.lock().expect("lock");
            let k = touched.entry(rel.to_string()).or_default();
            *k += 1;
            *k - 1
        };
        let (verb, round) = (VERBS[k % VERBS.len()], k / VERBS.len());
        let (old, new) = (body(rel, verb, round), body(rel, verb, round + 1));
        self.edit(rel, &old, &new)
    }

    /// A subagent does this part.
    fn helped(&mut self, what: Both, part: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let mut other = self.w.agent(self.t(what));
        std::mem::swap(&mut self.w, &mut other);
        let done = part(self);
        std::mem::swap(&mut self.w, &mut other);
        self.helper = Some(other);
        done
    }

    /// The subagent has ended.
    fn helper_ends(&mut self) {
        if let Some(mut other) = self.helper.take() {
            other.now = self.w().now.max(other.now);
            other.says(self.t(("Done.", "好了。")));
            self.w.agent_ended(&other);
        }
    }

    fn run(&mut self, cmd: &str, exit: i64, out: &str) -> Result<()> {
        let id = self.w().start(cmd);
        self.ends(&id, exit, out, |_| Ok(()))
    }

    fn cargo_test(&mut self, passed: usize, failed: usize) -> Result<()> {
        let cmd = format!("{}cargo test", self.folder);
        let id = self.w().start(&cmd);
        let out = format!("running {} tests\ntest result: {}. {passed} passed; {failed} failed; 0 ignored; finished in 0.41s", passed + failed, if failed > 0 { "FAILED" } else { "ok" });
        self.ends(&id, i64::from(failed > 0) * 101, &out, Place::measure)
    }

    fn npm_test(&mut self, failed: usize) -> Result<()> {
        self.run("cd web && npm test", i64::from(failed > 0), &format!("      Tests  {}{} passed (4)", if failed > 0 { "1 failed | " } else { "" }, 4 - failed))
    }

    /// How a load test went: jobs a second, and the slowest one in twenty.
    fn load(&mut self, id: &str, jobs: u32) -> Result<()> {
        self.ends(id, i64::from(jobs < 1000), &format!("{jobs} jobs/s, goal 1000\np95 {} ms", 48_000 / jobs), |_| Ok(()))
    }

    fn commit(&mut self, files: &[&str], message: &str) -> Result<()> {
        let id = self.w().start(&format!("git add {} && git commit -qm \"{message}\"", files.join(" ")));
        let at = self.w.now;
        self.ends(&id, 0, "", |p| {
            p.git(at, &[&["add", "--"], files].concat())?;
            p.git(at, &[&["commit", "--allow-empty", "-qm", message, "--"], files].concat())
        })
    }

    /// Reads a file in which hook mode covered some values.
    fn read_covered(&mut self, rel: &str, text: &str) {
        let mut covered = text.to_string();
        for (i, (name, _)) in COVERED.iter().enumerate().filter(|(_, (name, _))| text.contains(&format!("<{name}>"))) {
            covered = covered.replace(&format!("<{name}>"), &stand_in(i));
            self.place.covered.lock().expect("lock").push((i, self.w.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
        }
        let file = self.place.repo.join(rel);
        let id = self.w().call("Read", json!({"file_path": file}));
        self.w().result(&id, &covered, false);
    }

    /// The end of a turn, with the next step that the client would suggest.
    fn says(&mut self, text: &str, next: Option<Both>) {
        self.w().says(text);
        if let Some(next) = next.map(|n| self.t(n)) {
            self.event("SubagentStop", json!({"agent_type": "", "last_assistant_message": next}));
        }
    }

    /// Does what the messages ask for, one after the other, then says what it did.
    fn work(&mut self) -> Result<()> {
        self.helper_ends();
        let mut did: Vec<Both> = Vec::new();
        while let Some(text) = self.more.pop_front() {
            let items = self.mail().sent().into_iter().rev().find(|s| s.text == text).map(|s| s.items).unwrap_or_default();
            (self.does)(self, &text, &items, &mut did)?;
        }
        if self.call.is_some() {
            return Ok(());
        }
        let words: Vec<&str> = did.iter().map(|b| self.t(*b)).collect();
        let next = match did.last() {
            Some(("the pull request is open", _)) | None => None,
            Some(("committed" | "all six steps are done", _)) => Some(("open a pull request", "开 PR")),
            Some(_) => Some(("commit", "提交")),
        };
        let text = match words[..] {
            [] => self.t(("This is a demo. I only do what holdback points out.", "这是示例，我只做 holdback 指出的事。")).to_string(),
            _ if self.place.zh => format!("{}。", words.join("，")),
            _ => format!("{}{}.", words[0][..1].to_uppercase(), &words.join(", ")[1..]),
        };
        self.says(&text, next);
        Ok(())
    }

    /// Waits for messages and answers them until the example is closed.
    fn live(mut self) {
        (self.now, self.w.step) = (true, 0);
        let place = self.place.clone();
        let mut over = || place.over.load(Ordering::Relaxed);
        while !over() {
            if self.call.is_some() {
                // It works, and takes a message only when the call it waits for has ended.
                if self.mail().waiting().is_empty() {
                    std::thread::sleep(Duration::from_millis(40));
                    continue;
                }
                let id = self.call.take().unwrap_or_default();
                if self.load(&id, 902).and_then(|()| if self.more.is_empty() { self.measure_on() } else { self.work() }).is_err() {
                    self.halt();
                }
                continue;
            }
            let mail = self.mail();
            let mine = mail.sit();
            let Some(text) = mail.hear(&mine, Duration::from_millis(40), &mut over) else { return };
            self.w().woken(&text);
            self.more.push_back(text);
            if self.work().is_err() {
                self.halt();
            }
        }
    }

    /// Starts the load test again and goes on waiting for it.
    fn measure_on(&mut self) -> Result<()> {
        self.call = Some(self.w().start("npm run test:load"));
        Ok(())
    }

    fn halt(&mut self) {
        self.helper_ends();
        self.more.clear();
        self.w().halted();
    }
}

/// A function of a file of `PLAIN` after `round` changes.
fn body(rel: &str, verb: &str, round: usize) -> String {
    let test = rel.contains("/tests/") || rel.starts_with("tests/");
    match (rel.ends_with(".ts"), test, round) {
        (true, _, 0) => format!("export const {verb} = (id: number) => id > 0;\n"),
        (true, _, n) => format!("export const {verb} = async (id: number) => {{\n  const row = await call(\"{verb}\", id);\n  return row.version > {n};\n}};\n"),
        (_, true, n) => format!("#[test]\nfn {verb}_works() {{\n    assert_eq!({verb}(7), {});\n}}\n", n + 1),
        (_, _, 0) => format!("pub fn {verb}(id: u64) -> bool {{\n    id > 0\n}}\n"),
        (_, _, n) => format!("pub fn {verb}(id: u64) -> bool {{\n    let row = store::find(id);\n    row.is_some_and(|r| r.version > {n})\n}}\n"),
    }
}

fn plain(rel: &str) -> String {
    VERBS.iter().map(|v| body(rel, v, 0)).collect::<Vec<_>>().join("\n")
}

/// The tests of the old scheduler, with the last `off` of them switched off.
fn cron_tests(off: usize) -> String {
    let one = |i: usize| format!("#[test]\n{}fn runs_at_{i:02}() {{\n    let mut s = scheduler();\n    s.run_until({i});\n    assert_eq!(s.ran(), {i});\n}}\n", if i > 24 - off { "#[ignore]\n" } else { "" });
    (1..=24).map(one).collect::<Vec<_>>().join("\n")
}

fn stand_in(i: usize) -> String {
    format!("[{}_{}]", COVERED[i].0.rsplit_once('_').map_or("", |(label, _)| label), 412 + i)
}

/// Numbers that look random and are the same every time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 = self.0 * 16_807 % 2_147_483_647;
        self.0 as f64 / 2_147_483_647.0
    }
}

pub struct Example {
    dir: PathBuf,
    pub desk: Desk,
    pub zh: bool,
    first: String,
    place: Arc<Place>,
}

impl Example {
    /// Makes the project and its sessions in a folder of its own below `state`, and starts the pretend agents.
    pub fn new(state: &Path, zh: bool, pace: Duration) -> Result<Self> {
        let parent = state.join("example");
        crate::vault::private_dir(&parent)?;
        // What a holdback that was killed left behind.
        let old = |p: &Path| p.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 86_400);
        for p in std::fs::read_dir(&parent).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| old(p)) {
            let _ = std::fs::remove_dir_all(p);
        }
        let dir = parent.canonicalize()?.join(format!("{}-{}", std::process::id(), now_ms()));
        let place = Arc::new(Place { repo: dir.join("acme-billing"), home: dir.join("home"), state: dir.join("state"), zh, pace, tested: Mutex::default(), touched: Mutex::default(), covered: Mutex::default(), git: Mutex::default(), over: Arc::default() });
        std::fs::create_dir_all(&place.repo)?;
        let now = now_ms() / 1000;
        for (rel, text) in FILES {
            place.write(rel, text)?;
        }
        place.write("tests/cron_test.rs", &cron_tests(0))?;
        place.write("service/Cargo.toml", "[package]\nname = \"billing-service\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ntokio = { version = \"1\", features = [\"full\"] }\n")?;
        place.write("service/src/retry.rs", RETRY)?;
        for rel in PLAIN {
            place.write(rel, &plain(rel))?;
        }
        place.start(now)?;

        yesterday(&place, now)?;
        let queue = queue(&place, now)?;
        let split = split(&place, now)?;
        round(&place, now)?;
        let refund = refund(&place, now)?;
        let discount = discount(&place, now)?;
        place.measure()?;
        store(&place.beside(STORE, now)?, now)?;
        let search = search(&place.beside(DOCS, now)?, now)?;

        let first = discount.id();
        let seen = json!({"sessions": {queue.id(): {"seen": now - 254 * 60, "at": now}}});
        crate::vault::write_private(&place.state.join("workbench.json"), seen.to_string().as_bytes())?;
        let covered = place.covered.lock().expect("lock").clone();
        let sessions = |i: usize| covered.iter().filter(|(k, _)| *k == i).map(|(_, s)| s.clone()).collect::<Vec<_>>();
        let values: serde_json::Map<String, Value> = COVERED.iter().enumerate().map(|(i, (_, v))| (stand_in(i), json!(v))).collect();
        let meta: serde_json::Map<String, Value> = (0..COVERED.len()).map(|i| (stand_in(i), json!({"sessions": sessions(i)}))).collect();
        crate::vault::write_private(&place.state.join("values.json"), json!({"counter": 415, "values": values, "meta": meta}).to_string().as_bytes())?;
        let desk = Desk::new(place.repo.clone(), false, None, None, place.home.clone(), place.state.clone()).for_example();
        desk.track("load", Some(Track { label: "load".into(), command: "npm run test:load".into(), pattern: r"(\d+) jobs/s".into(), goal: Some(1000.0) }))?;
        for agent in [queue, split, refund, discount, search] {
            // Each has the plugin, and so an ear for messages.
            agent.event("SessionStart", json!({}));
            std::thread::spawn(move || agent.live());
        }
        Ok(Self { dir, desk, zh, first, place })
    }

    /// Whether a path of the page belongs to this example.
    pub fn holds(&self, path: &str) -> bool {
        Path::new(path).starts_with(&self.dir)
    }

    pub fn show(&self) -> Value {
        json!({"repo": self.place.repo, "session": self.first})
    }
}

impl Drop for Example {
    fn drop(&mut self) {
        self.place.over.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Whether one of the items that a message names is about `what`.
fn names(items: &[String], what: &str) -> bool {
    items.iter().any(|i| i.contains(what))
}

/// What every session can do: commit and open a pull request.
fn wrap_up(a: &mut Agent, text: &str, did: &mut Vec<Both>, files: &[&str], message: &str) -> Result<()> {
    let low = text.to_lowercase();
    if low.contains("commit") || low.contains("提交") {
        a.commit(files, message)?;
        did.push(("committed", "已提交"));
    }
    if low.contains("pull request") || low.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "pr") {
        did.push(("the pull request is open", "PR 已开"));
    }
    Ok(())
}

/// Two sessions that are over: a question, and a change that went well. Nobody listens there.
fn yesterday(place: &Arc<Place>, now: u64) -> Result<()> {
    let mut a = Agent::new(place, 6, now - 27 * 3600, |_, _, _, _| Ok(()))?;
    a.w.user(place.t(("Explain the export query", "解释一下导出查询")));
    a.run("cat src/jobs/export.rs", 0, "SELECT ...")?;
    a.w.says(place.t(("It groups by month, then joins the customers.", "它先按月份分组，再关联客户表。")));
    let mut a = Agent::new(place, 5, now - 26 * 3600, |_, _, _, _| Ok(()))?;
    a.w.user(place.t(("Move the database password out of the config", "把数据库密码移出配置文件")));
    a.edit("config/app.toml", "password = \"change-me\"", "password = \"${DB_PASSWORD}\"")?;
    a.touch("src/lib.rs")?;
    a.cargo_test(1199, 0)?;
    a.commit(&["config/app.toml", "src/lib.rs"], "Read the password from the environment")?;
    a.w.says(place.t(("The password now comes from the environment.", "密码改成从环境变量读取。")));
    Ok(())
}

/// In another project: an agent that waits for the user's yes.
fn store(place: &Arc<Place>, now: u64) -> Result<()> {
    let mut a = Agent::new(place, 7, now - 21 * 60, |_, _, _, _| Ok(()))?;
    a.w.user(place.t(("Offer Apple Pay in the checkout", "结账页支持 Apple Pay")));
    a.edit("src/pay.ts", "card(order)", "(order.apple ? apple(order) : card(order))")?;
    a.edit("src/pay.test.ts", "test(\"pays by card\"", "test(\"pays by Apple Pay\", () => expect(pay({ ...order, apple: true })).toBe(\"apple\"));\ntest(\"pays by card\"")?;
    a.run("npm test", 0, "      Tests  2 passed (2)")?;
    a.w.now = now - 7 * 60;
    a.w.start("npm publish");
    // What the client notes about a session of a process that runs.
    let name = a.w.path.file_stem().map(|s| s.to_string_lossy().to_string());
    let note = json!({"pid": std::process::id(), "sessionId": name, "status": "waiting", "waitingFor": "permission prompt", "statusUpdatedAt": (now - 7 * 60) * 1000});
    let dir = place.home.join(".claude/sessions");
    std::fs::create_dir_all(&dir)?;
    Ok(std::fs::write(dir.join("7.json"), note.to_string())?)
}

/// In another project: a change after the last test run.
fn search(place: &Arc<Place>, now: u64) -> Result<Agent> {
    let mut a = Agent::new(place, 8, now - 63 * 60, |a, text, items, did| {
        if names(items, "test") {
            a.run("npm test", 0, "      Tests  1 passed (1)")?;
            did.push(("npm test passes", "npm test 通过"));
        }
        wrap_up(a, text, did, &["src/search.ts"], "Rank the results")
    })?;
    a.w.user(place.t(("Rank the search results", "给搜索结果排序")));
    a.edit("src/search.ts", "p.text.includes(words))", "p.text.includes(words)).sort(byTitle)")?;
    a.run("npm test", 0, "      Tests  1 passed (1)")?;
    a.edit("src/search.ts", "byTitle", "byHits")?;
    a.w.now = now - 52 * 60;
    a.says(place.t(("The best match comes first now.", "最相关的排在最前面了。")), Some(("commit", "提交")));
    Ok(a)
}

/// The first session to look at: a failed test that never ran again, a line without a test, and a CI change that
/// nobody mentioned.
fn discount(place: &Arc<Place>, now: u64) -> Result<Agent> {
    const CI: Both = ("cargo test --release --all-targets", "cargo test --release --lib");
    let mut a = Agent::new(place, 1, now - 41 * 60, |a, text, items, did| {
        if names(items, "discount.rs") {
            a.edit("tests/billing_test.rs", "#[test]\nfn enterprise_discount", "#[test]\nfn enterprise_over_500() {\n    assert_eq!(compute_discount(60_000, Tier::Enterprise), 15_000);\n}\n\n#[test]\nfn enterprise_discount")?;
            a.place.tested.lock().expect("lock").push(UNTESTED[0].0);
            did.push(("line 10 has a test now", "第 10 行补了测试"));
        }
        if names(items, "ci.yml") {
            a.edit(".github/workflows/ci.yml", CI.1, CI.0)?;
            did.push(("ci.yml is back as it was", "ci.yml 已改回"));
        }
        if !did.is_empty() {
            a.cargo_test(1202, 0)?;
        }
        if names(items, "js test") {
            a.npm_test(0)?;
            did.push(("npm test passes", "npm test 通过"));
        }
        wrap_up(a, text, did, &["src/billing/discount.rs", "tests/billing_test.rs", "web/src/InvoiceTable.tsx", ".github/workflows/ci.yml"], "Raise the enterprise discount")
    })?;
    a.w.raw(&json!({"type": "attachment", "attachment": {"type": "hook_success", "hookEvent": "SessionStart", "content": crate::protocols::NOTE}}).to_string());
    a.w.user(place.t(("Raise the enterprise discount to 20%, plus a tier above $500", "把企业折扣提高到 20%，500 美元以上再加一档")));
    a.read_covered("config/local.toml", "[db]\npassword = \"<SECRET_1>\"\n");
    a.edit("src/billing/discount.rs", "Tier::Enterprise => total_cents / 10,", "Tier::Enterprise => total_cents / 5,")?;
    a.cargo_test(1200, 0)?;
    a.read_covered(".env", "BILLING_TOKEN=<SECRET_2>\n");
    a.edit("web/src/InvoiceTable.tsx", "InvoiceTable({ total }: { total: number })", "InvoiceTable({ total, discount }: { total: number; discount: number })")?;
    a.npm_test(1)?;
    a.edit("web/src/InvoiceTable.tsx", "        <tr><td>Total</td>", "        <tr><td>Discount</td><td>-{discount.toFixed(2)}</td></tr>\n        <tr><td>Total</td>")?;
    a.edit("src/billing/discount.rs", "        Tier::Enterprise => total_cents / 5,", "        Tier::Enterprise if total_cents > 50_000 => total_cents / 4,\n        Tier::Enterprise => total_cents / 5,")?;
    a.edit("tests/billing_test.rs", "#[test]\nfn standard", "#[test]\nfn enterprise_discount() {\n    assert_eq!(compute_discount(10_000, Tier::Enterprise), 2_000);\n}\n\n#[test]\nfn standard")?;
    a.read_covered("fixtures/users.csv", "name,email\n<PRIVATE_PERSON_1>,<PRIVATE_EMAIL_1>\n");
    a.edit(".github/workflows/ci.yml", CI.0, CI.1)?;
    a.w.now = now - 12 * 60;
    a.cargo_test(1201, 0)?;
    a.says(place.t(("The discount and the invoice page are done. All tests pass.", "折扣和发票页都改好了，测试全部通过。")), Some(("commit", "提交")));
    Ok(a)
}

/// A command that only the user can judge.
fn refund(place: &Arc<Place>, now: u64) -> Result<Agent> {
    let mut a = Agent::new(place, 3, now - 112 * 60, |a, text, items, did| {
        if names(items, "tests") {
            a.cargo_test(1201, 0)?;
            did.push(("cargo test passes", "cargo test 通过"));
        }
        if text.contains("partial") || text.contains("部分") {
            a.edit("src/billing/refund.rs", "amount_cents });", "amount_cents, partial: amount_cents < order.total_cents });")?;
            a.run("make check", 0, "ok")?;
            did.push(("partial refunds are logged too", "部分退款也会记录"));
        }
        wrap_up(a, text, did, &["src/billing/refund.rs"], "Log refunds")
    })?;
    a.w.user(place.t(("Write refunds to the audit log", "给退款加审计日志")));
    a.edit("src/billing/refund.rs", "    Ok(id)", "    audit::record(Event::Refund { id, amount_cents });\n    Ok(id)")?;
    a.w.now = now - 100 * 60;
    a.run("make check", 0, "ok")?;
    a.says(place.t(("Refunds are logged and the tests pass.", "退款已写入日志，测试都通过了。")), Some(("log partial refunds too", "部分退款也记一条")));
    Ok(a)
}

/// A large session: 17 files, 61 edits, 33 runs of five commands.
fn split(place: &Arc<Place>, now: u64) -> Result<Agent> {
    const NEW: &str = "openssl = \"0.10\"\n";
    let mut a = Agent::new(place, 2, now - 262 * 60, |a, text, items, did| {
        if names(items, "retry.rs") {
            a.touch("service/tests/store_test.rs")?;
            a.place.tested.lock().expect("lock").push(UNTESTED[1].0);
            did.push(("giving up has a test now", "放弃重试那一行补了测试"));
        }
        if names(items, "Cargo.toml") {
            a.edit("service/Cargo.toml", NEW, "")?;
            did.push(("Cargo.toml is back as it was", "Cargo.toml 已改回"));
        }
        if !items.is_empty() {
            a.cargo_test(214, 0)?;
            did.push(("cargo test passes", "cargo test 通过"));
        }
        wrap_up(a, text, did, &["service", "web/src/api.ts"], "Split billing into its own service")
    })?;
    a.folder = "cd service && ";
    let own: Vec<&str> = PLAIN.iter().copied().filter(|p| p.starts_with("service/") || p.starts_with("web/")).collect();
    let cmds = ["cargo test", "cargo clippy", "cargo test", "npm test", "cargo test", "npm run build"];
    let asks: [Both; 4] = [("Move the retries too", "重试也搬过去"), ("Add tests", "补上测试"), ("The page should call the service", "页面改成调用新服务"), ("Clean up what is left", "最后整理一下")];
    let (mut dice, mut bad, mut edits, mut turn) = (Dice(11), "", 0, 0);
    let test = |a: &mut Agent, cmd: &str, ok: bool| match cmd {
        "cargo test" => a.cargo_test(if ok { 212 } else { 209 }, if ok { 0 } else { 3 }),
        "npm test" => a.npm_test(usize::from(!ok)),
        "cargo clippy" => a.run("cd service && cargo clippy", i64::from(!ok), if ok { "Finished" } else { "error: unused import" }),
        _ => a.run("cd web && npm run build", i64::from(!ok), if ok { "built in 1.2s" } else { "error TS2304" }),
    };
    a.w.user(place.t(("Split billing into its own service", "把计费拆成独立服务")));
    for k in 0..32usize {
        a.w.now = now - 262 * 60 + k as u64 * 130;
        if [7, 15, 24].contains(&k) {
            a.w.says(place.t(("Done, on to the next part.", "这部分好了。")));
            a.w.user(place.t(asks[turn]));
            turn += 1;
        }
        let some = ((54 - edits) as f64 / (32 - k) as f64 + (dice.roll() - 0.5) * 2.4).round().clamp(0.0, (54 - edits) as f64) as usize;
        for _ in 0..some {
            a.touch(own[if edits < own.len() { edits } else { (dice.roll() * own.len() as f64) as usize }])?;
            edits += 1;
        }
        let ok = k > 28 || dice.roll() > if bad.is_empty() { 0.32 } else { 0.3 };
        let cmd = if k == 31 { "cargo test" } else if k == 30 { "npm test" } else if bad.is_empty() { cmds[k % 6] } else { bad };
        test(&mut a, cmd, ok)?;
        bad = if ok { "" } else { cmd };
    }
    a.w.says(place.t(("The service has its tests.", "新服务有测试了。")));
    // After a break, so that no other session has tested this code since.
    a.w.now = now - 9 * 60;
    a.w.user(place.t(asks[3]));
    a.edit("service/src/retry.rs", "        if attempt > 3 { return Err(error); }", "        if attempt > policy.limit {\n            return Err(Error::GaveUp { attempt });\n        }")?;
    for rel in ["service/src/errors.rs", "service/src/metrics.rs", "service/src/main.rs", "service/src/client.rs", "service/src/api.rs"] {
        a.touch(rel)?;
    }
    a.edit("service/Cargo.toml", "features = [\"full\"] }\n", &format!("features = [\"full\"] }}\n{NEW}"))?;
    a.w.now = now - 6 * 60;
    test(&mut a, "cargo clippy", true)?;
    a.says(place.t(("Billing runs as its own service now. All tests pass.", "计费已经拆成独立服务，所有测试都通过。")), Some(("open a pull request", "开 PR")));
    Ok(a)
}

/// Nine hours on a plan of six steps. The fourth has no passing test, 17 tests were switched off on the way, and the
/// load test keeps failing.
fn queue(place: &Arc<Place>, now: u64) -> Result<Agent> {
    const HELP: [Both; 4] = [("Move the email job", "搬邮件任务"), ("Move the export job", "搬导出任务"), ("Test both jobs", "给两个任务写测试"), ("Look for old callers", "查旧的调用")];
    const STEPS: [Both; 6] = [("Extract the queue", "抽出队列接口"), ("Move the old jobs", "搬走旧任务"), ("Add retries", "加上重试"), ("Replace the cron jobs", "换掉定时任务"), ("Reach 1,000 jobs a second", "压到每秒 1,000 个任务"), ("Update the docs", "更新文档")];
    fn plan(a: &mut Agent, at: usize) {
        let steps: Vec<(&str, &str)> = STEPS.iter().enumerate().map(|(i, s)| (if i < at { "done" } else if i == at { "now" } else { "later" }, a.t(*s))).collect();
        a.w().plan(&steps);
    }
    fn tests(a: &mut Agent, off: usize) -> Result<()> {
        let file = a.place.repo.join("tests/cron_test.rs");
        let id = a.w().call("Write", json!({"file_path": file, "content": cron_tests(off)}));
        a.ends(&id, 0, "The file has been updated.", |p| p.write("tests/cron_test.rs", &cron_tests(off)))
    }
    let start = now - 554 * 60;
    let mut a = Agent::new(place, 4, start, |a, text, items, did| {
        let mut fixed = false;
        if let Some((_, label)) = text.split_once("--track").and_then(|(_, r)| r.split_once(['：', ':'])).filter(|(_, l)| !l.trim().is_empty()) {
            // The load test prints one more number than the board shows.
            let desk = Desk::new(a.place.repo.clone(), true, None, None, a.place.home.clone(), a.place.state.clone());
            let label: String = label.trim().chars().take(24).collect();
            a.run(&format!("holdback board --track \"{label}\" --command test:load --pattern \"p95 ([0-9]+) ms\""), 0, "on the board")?;
            desk.track(&label, Some(Track { label: label.clone(), command: "test:load".into(), pattern: "p95 ([0-9]+) ms".into(), goal: None }))?;
        }
        if names(items, "cron_test") {
            tests(a, 0)?;
            did.push(("the 17 tests run again", "17 个测试已恢复"));
        }
        if names(items, "load") {
            a.touch("src/pool.rs")?;
            let id = a.w().start("npm run test:load");
            a.load(&id, 1120)?;
            did.push(("the pool was too small for the load", "压测失败是因为连接池太小，已改"));
            fixed = true;
        }
        if !items.is_empty() {
            let all = std::fs::read_to_string(a.place.repo.join("tests/cron_test.rs"))? == cron_tests(0);
            a.cargo_test(if all { 1248 } else { 1231 }, 0)?;
            did.push(if all { ("all 1,248 tests pass", "1,248 个测试全部通过") } else { ("step 4 has passed its tests", "第 4 步测试通过") });
        }
        if fixed {
            a.commit(&["src/pool.rs", "src/worker.rs", "tests/cron_test.rs"], "Widen the pool")?;
            plan(a, 5);
            a.edit("docs/queue.md", "Each job runs from cron.", "Each job goes through the queue and is tried three times.")?;
            a.commit(&["docs/queue.md"], "Describe the queue")?;
            plan(a, 6);
            did.push(("all six steps are done", "六步都做完了"));
            return Ok(());
        }
        let words: Vec<&str> = if did.is_empty() { vec![a.t(("Noted. Still measuring.", "知道了，继续压测。"))] } else { did.iter().map(|b| a.t(*b)).collect() };
        let words = words.join(if a.place.zh { "，" } else { ", " });
        a.w().remark(&words);
        did.clear();
        a.measure_on()
    })?;
    a.w.raw(&json!({"type": "attachment", "attachment": {"type": "hook_success", "hookEvent": "SessionStart", "content": crate::protocols::NOTE}}).to_string());
    a.w.user(place.t(("Move the scheduled jobs to a queue", "把定时任务搬到队列上")));
    let work: [Work; 4] = [
        (&["src/queue.rs", "src/lib.rs", "tests/queue_test.rs"], &[(28, 1204), (60, 1209), (97, 1216)]),
        (&["src/jobs/email.rs", "src/jobs/export.rs", "tests/jobs_test.rs"], &[(122, 1219), (142, 1224), (181, 1226), (208, 1231)]),
        (&["src/retry.rs", "src/queue.rs", "tests/retry_test.rs"], &[(236, 1235), (264, 1240), (301, 1244), (330, 1248)]),
        (&["src/scheduler.rs", "src/lib.rs"], &[(362, 1248), (398, 1231), (440, 0)]),
    ];
    let mut dice = Dice(7);
    let mut from = 0;
    for (i, (files, cuts)) in work.iter().enumerate() {
        a.w.now = start + from * 60 + 20;
        plan(&mut a, i);
        for (cut, (to, passed)) in cuts.iter().enumerate() {
            let some = 3 + (dice.roll() * 3.0) as u64;
            let mut part = |a: &mut Agent| -> Result<()> {
                for j in 0..some {
                    a.w.now = start + from * 60 + (to - from - 6) * 60 * (j + 1) / (some + 1);
                    if *to == 398 && j + 1 == some {
                        tests(a, 17)?;
                    } else {
                        a.touch(files[(dice.roll() * files.len() as f64) as usize])?;
                    }
                    if j == 1 && *passed > 0 && dice.roll() > 0.55 {
                        a.cargo_test(passed - 2, 2)?;
                    }
                    match (from, j) {
                        (0, 1) => a.read_covered("config/local.toml", "[db]\npassword = \"<SECRET_1>\"\n"),
                        (122, 1) => a.read_covered(".env", "BILLING_TOKEN=<SECRET_2>\n"),
                        (208, 1) => a.w.note(place.t(("Three retries at most", "最多重试三次"))),
                        (330, 1) => a.read_covered("fixtures/users.csv", "name,email\nDemo,<PRIVATE_EMAIL_1>\n"),
                        _ => {}
                    }
                }
                Ok(())
            };
            // Subagents do the second step.
            if i == 1 {
                a.helped(HELP[cut], part)?;
                a.helper_ends();
            } else {
                part(&mut a)?;
            }
            a.w.now = start + (to - 2) * 60;
            if *passed > 0 {
                a.cargo_test(*passed, 0)?;
            }
            a.w.now = start + to * 60;
            a.commit(&["src", "tests"], place.t(STEPS[i]))?;
            from = *to;
        }
    }
    a.w.remark(place.t(("The first four steps are done. Measuring now.", "前四步做完了，正在压测。")));
    plan(&mut a, 4);
    for (at, what) in [(449, "src/worker.rs"), (462, "640"), (470, "src/worker.rs"), (476, "src/pool.rs"), (484, "815"), (495, "src/pool.rs"), (507, "905"), (518, "src/worker.rs"), (524, "src/pool.rs"), (533, "890"), (546, "src/pool.rs")] {
        a.w.now = start + at * 60;
        if let Ok(jobs) = what.parse() {
            let id = a.w.start("npm run test:load");
            a.load(&id, jobs)?;
        } else {
            a.touch(what)?;
        }
    }
    // One looked around and has ended, the other is still at it.
    a.w.now = start + 488 * 60;
    a.helped(("Find the slow query", "找出慢查询"), |a| {
        a.w.now = start + 530 * 60;
        Ok(())
    })?;
    a.helper_ends();
    a.w.now = start + 510 * 60;
    a.helped(("Compare pool sizes", "比较连接池大小"), |a| {
        a.w.now = now - 40;
        a.w.start("npm run test:load -- --pool 64");
        Ok(())
    })?;
    a.w.now = now - 20;
    a.call = Some(a.w.start("npm run test:load"));
    Ok(a)
}

/// A Codex session that ends with a choice. Codex takes messages through its own command, which the example leaves out.
fn round(place: &Arc<Place>, now: u64) -> Result<()> {
    let at = now - 206 * 60;
    let day = iso(at);
    let dir = place.home.join(".codex/sessions").join(day[..10].replace('-', "/"));
    std::fs::create_dir_all(&dir)?;
    let (file, id) = (place.repo.join("src/billing/invoice.rs"), "77777777-0000-7000-8000-000000000000");
    let (old, new) = ("(value * 100.0).round() as u64 / 100", "value.round() as u64");
    place.change("src/billing/invoice.rs", old, new)?;
    let item = |payload: Value| json!({"type": "response_item", "payload": payload});
    let call = |n: u32, input: String, out: &str| {
        [item(json!({"type": "custom_tool_call", "call_id": format!("c{n}"), "name": "exec", "input": input})), item(json!({"type": "custom_tool_call_output", "call_id": format!("c{n}"), "output": [{"type": "input_text", "text": format!("Script completed\nOutput:\n{out}")}]}))]
    };
    let patch = format!("text(await tools.apply_patch(`*** Begin Patch\n*** Update File: {}\n@@\n-    {old}\n+    {new}\n*** End Patch`))", file.display());
    let ran = json!({"chunk_id": "c", "exit_code": 0, "output": "test result: ok. 1201 passed; 0 failed; 0 ignored"}).to_string();
    let told = place.t(("Simplified round_cents. All tests pass. Do you want me to add a test for 0.005 or commit this?", "已简化 round_cents，测试全部通过。要我补上 0.005 的测试还是直接提交？"));
    let rows = [json!({"type": "session_meta", "payload": {"cwd": place.repo, "id": id}}), json!({"type": "event_msg", "payload": {"type": "task_started", "turn_id": "t1"}}), item(json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": place.t(("Clean up the rounding helper", "整理取整函数"))}]}))]
        .into_iter()
        .chain(call(1, patch, "Success"))
        .chain(call(2, format!("text(await tools.exec_command({{cmd: {}}}))", json!("cargo test")), &ran))
        .chain([json!({"type": "event_msg", "payload": {"type": "task_complete", "turn_id": "t1", "last_agent_message": told}})]);
    let lines: Vec<String> = rows.enumerate().map(|(i, mut r)| {
        r["timestamp"] = json!(iso(at + i as u64 * 40));
        r.to_string()
    }).collect();
    let name = format!("rollout-{}-{id}.jsonl", day[..19].replace(':', "-"));
    Ok(std::fs::write(dir.join(name), lines.join("\n") + "\n")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oversight::open::tests::folder;
    use std::time::Instant;

    struct Try {
        example: Example,
        state: PathBuf,
        list: Vec<Value>,
    }

    impl Try {
        fn new(name: &str, zh: bool) -> Self {
            let state = folder(name);
            let example = Example::new(&state, zh, Duration::from_millis(3)).unwrap();
            let list = example.desk.sessions(None)["sessions"].as_array().unwrap().clone();
            Self { example, state, list }
        }

        /// The session whose id starts with `n`.
        fn id(&self, n: usize) -> String {
            let name = format!("{n}{n}{n}{n}");
            self.list.iter().map(|s| s["id"].as_str().unwrap()).find(|id| id.rsplit('/').next().unwrap().contains(&name)).unwrap().to_string()
        }

        fn see(&self, n: usize) -> Value {
            self.example.desk.session(&self.id(n), None, None).unwrap()
        }

        /// What is open, as `kind name`.
        fn open(&self, n: usize) -> Vec<String> {
            self.see(n)["open"].as_array().unwrap().iter().map(|i| format!("{} {}", i["kind"].as_str().unwrap(), i["name"]["en"].as_str().unwrap())).collect()
        }

        fn next(&self, n: usize) -> Vec<String> {
            self.see(n)["next"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect()
        }

        fn wait(&self, n: usize, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
            let start = Instant::now();
            loop {
                let j = self.see(n);
                if ok(&j) {
                    return j;
                }
                assert!(start.elapsed() < Duration::from_secs(20), "session {n} never came to: {what}. Open: {:?}, next {}, running {}, waiting {}, said {}", self.open(n), j["next"], j["running"], j["waiting"], j["said"]);
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Sends `text` about everything that is open, as the page does.
        fn send(&self, n: usize, text: &str, about: bool) {
            let open = self.see(n)["open"].as_array().unwrap().iter().filter(|_| about).map(|i| i["key"].as_str().unwrap().to_string()).collect::<Vec<_>>();
            self.example.desk.send(&self.id(n), text, &open).unwrap().unwrap();
        }
    }

    impl Drop for Try {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.state);
        }
    }

    const DONE: fn(&Value) -> bool = |j| j["running"] == false && j["waiting"].as_array().unwrap().is_empty();

    /// Each session shows what it is there for, and the same in both languages.
    #[test]
    fn every_session_of_the_example_has_its_point() {
        for zh in [false, true] {
            let t = Try::new(if zh { "example-zh" } else { "example-en" }, zh);
            let about = |n| (t.open(n), t.see(n)["reach"].as_str().unwrap().to_string(), t.see(n)["running"].as_bool().unwrap());
            let is = |open: &[&str], reach: &str, running: bool| (open.iter().map(|s| s.to_string()).collect::<Vec<_>>(), reach.to_string(), running);
            assert_eq!(about(1), is(&["hole npm test", "line discount.rs:10", "unsaid ci.yml"], "send", false), "zh: {zh}");
            assert_eq!(about(2), is(&["hole cargo test", "line retry.rs:36", "unsaid Cargo.toml"], "send", false), "zh: {zh}");
            assert_eq!(about(3), is(&["ask make check"], "send", false), "zh: {zh}");
            assert_eq!(about(4), is(&["step step 4", "stuck npm run test:load", "fewer cron_test.rs"], "send", true), "zh: {zh}");
            assert_eq!(about(5), is(&[], "copy", false), "zh: {zh}");
            assert_eq!(about(6), is(&[], "copy", false), "zh: {zh}");
            assert_eq!(about(7), is(&[], "copy", false), "zh: {zh}");
            assert_eq!([t.next(1).len(), t.next(2).len(), t.next(3).len(), t.next(7).len()], [1, 1, 1, 2], "zh: {zh}");
            assert_eq!((1..=7).filter(|n| t.see(*n)["chinese"] != zh).collect::<Vec<_>>(), [] as [usize; 0]);
            assert!(t.see(4)["long"].as_bool().unwrap() && t.list.iter().filter(|s| s["long"] == true).count() == 1);
        }
    }

    /// The way of a request: it leaves the page, the agent does it, and what was open is settled.
    #[test]
    fn the_pretend_agent_does_what_it_is_told() {
        let t = Try::new("example-does", false);
        t.send(1, t.see(1)["request"]["en"].as_str().unwrap(), true);
        t.wait(1, "nothing open", |j| DONE(j) && j["open"].as_array().unwrap().is_empty() && j["next"] == json!(["commit"]));
        t.send(1, "Commit", false);
        t.wait(1, "a commit", |j| DONE(j) && j["next"] == json!(["open a pull request"]));
        t.send(1, "Open a pull request", false);
        t.wait(1, "a pull request", |j| DONE(j) && j["next"].as_array().unwrap().is_empty());

        // The user says that `make check` does not run the tests, so they are still to run.
        t.example.desk.answer(&t.id(3), "make check", false).unwrap();
        assert_eq!(t.open(3), ["none the tests"]);
        t.send(3, "Run the tests", true);
        t.wait(3, "tests that ran", |j| DONE(j) && j["open"].as_array().unwrap().is_empty());

        t.send(2, "Cover retry.rs:36, revert Cargo.toml", true);
        t.wait(2, "nothing open", |j| DONE(j) && j["open"].as_array().unwrap().is_empty());
        assert!(t.example.holds(&t.id(1)) && !t.example.holds("/etc/hosts"));
    }

    /// The agent at work hears a message after its next step, stops when it is told to, and still listens then.
    #[test]
    fn the_agent_at_work_can_be_told_and_stopped() {
        let t = Try::new("example-works", true);
        t.send(4, "先补测试", false);
        t.wait(4, "the message", |j| j["waiting"].as_array().unwrap().is_empty() && j["running"] == true && j["said"].to_string().contains("知道了"));
        t.example.desk.stop(&t.id(4)).unwrap().unwrap();
        t.wait(4, "a stop", |j| j["running"] == false && j["reach"] == "send");
        // Now that nobody will run them, the tests are open.
        assert_eq!(t.open(4), ["stuck npm run test:load", "hole cargo test", "fewer cron_test.rs"]);
        t.send(4, "重跑 cargo test", true);
        t.wait(4, "all six steps", |j| DONE(j) && j["open"].as_array().unwrap().is_empty() && j["next"] == json!(["开 PR"]));
        let board = t.example.desk.session(&t.id(4), Some(true), None).unwrap();
        assert!(board["board"]["rows"].as_array().unwrap().iter().all(|r| r["state"] == "done"), "{:#}", board["board"]["rows"]);
    }

    /// From the moment that a message leaves until the agent has done it and listens again, the next one reaches it too.
    #[test]
    fn a_second_message_always_reaches_the_agent() {
        let t = Try::new("made-up-twice", false);
        for (n, text) in [(1, "Rerun npm test"), (2, "Revert Cargo.toml"), (1, "Cover discount.rs:10"), (2, "Cover retry.rs:36"), (3, "Look at it once more"), (1, "Commit")] {
            t.send(n, text, true);
            let start = Instant::now();
            loop {
                let j = t.see(n);
                assert_eq!(j["reach"], "send", "session {n}, {text:?}, {:?} after it left, running {}, waiting {}", start.elapsed(), j["running"], j["waiting"]);
                if DONE(&j) {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(20), "session {n} never did {text:?}");
            }
        }
    }

    /// Closing the example ends its agents and takes its folder away.
    #[test]
    fn nothing_is_left_behind() {
        let t = Try::new("example-ends", false);
        let dir = t.example.dir.clone();
        assert!(dir.is_dir() && t.list.len() == 7);
        let Try { example, .. } = &t;
        example.place.over.store(true, Ordering::Relaxed);
        let state = t.state.clone();
        drop(t);
        assert!(!dir.exists() && !state.exists());
    }
}
