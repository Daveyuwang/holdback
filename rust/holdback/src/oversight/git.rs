//! Git ground-truth path verification, file hashing, and symbol-level semantic clustering.
use aws_lc_rs::digest;
use fancy_regex::Regex;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// A repository. Starting git costs more than anything else that the workbench does, so what git said is kept for as
/// long as it holds.
#[derive(Debug, Default)]
pub struct RepoContext {
    pub root: PathBuf,
    pub canon_root: Option<PathBuf>,
    pub git_dir: Option<PathBuf>,
    said: Mutex<Said>,
    line: Mutex<Line>,
    leads: Mutex<Leads>,
}

/// Where absolute paths lead, and since when that is known.
type Leads = (Option<Instant>, HashMap<String, Option<String>>);

/// The newest commits of the branch at a commit, newest first: when, and which.
type Line = (Option<String>, Arc<Vec<(u64, String)>>);
/// This many of them are asked for at once.
const LINE: usize = 2000;

/// What git said, each with what it rests on.
#[derive(Debug, Default)]
struct Said {
    /// The files in the index, by the index.
    tracked: Option<(Stamp, Arc<HashSet<String>>)>,
    /// What `git status` lists. It rests on every file there is, so it only holds for a moment.
    dirty: Option<(Instant, Arc<HashSet<String>>)>,
    /// Anything else, by a hash of the question and of all it rests on.
    rest: HashMap<u64, Answer>,
}

#[derive(Debug, Clone)]
enum Answer {
    Commits(Arc<Vec<Commit>>),
    Commit(String),
    Changes(Arc<BTreeMap<String, Vec<Row>>>),
    Package(Option<String>),
    Names(Arc<HashSet<String>>),
    Yes(bool),
}

/// How long the answer of `git status` holds.
const DIRTY: Duration = Duration::from_secs(2);
/// How long it is known where a path leads.
const LEADS: Duration = Duration::from_secs(60);
/// More new files than this are not code that an agent wrote.
const MOST_FILES: usize = 5000;
/// More answers than this are of the past.
const ANSWERS: usize = 400;

/// A file as it was when it was read: its size and the time of its last change.
pub type Stamp = (u64, u128);

pub fn stamp(path: &Path) -> Option<Stamp> {
    let m = path.metadata().ok()?;
    Some((m.len(), m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())))
}

pub fn hash(of: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    of.hash(&mut h);
    h.finish()
}

/// The repositories that were asked about, by folder, each with the `.git` that it was found by.
#[derive(Default)]
pub struct Repos(Mutex<HashMap<PathBuf, Found>>);
type Found = (Option<PathBuf>, Arc<RepoContext>);

impl Repos {
    /// The repository that `dir` belongs to.
    pub fn at(&self, dir: &Path) -> Arc<RepoContext> {
        let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
        // It is the same as before while the nearest `.git` above the folder is.
        let mark = dir.ancestors().map(|d| d.join(".git")).find(|g| g.exists());
        let mut known = self.0.lock();
        if let Some((m, repo)) = known.get(&dir)
            && *m == mark
        {
            return repo.clone();
        }
        let found = RepoContext::discover(&dir);
        let same = known.values().map(|(_, r)| r).find(|r| r.root == found.root && r.git_dir == found.git_dir).cloned();
        let repo = same.unwrap_or_else(|| Arc::new(found));
        known.insert(dir, (mark, repo.clone()));
        repo
    }
}

#[derive(Debug, Clone)]
pub struct SemanticUnit {
    pub id: String,
    pub title: String,
    pub category: &'static str,
    pub risk: &'static str, // "high" | "medium" | "low"
    pub files: Vec<String>,
    pub symbols: Vec<String>,
    pub edit_count: usize,
    pub related_units: Vec<String>,
    pub fingerprint: String,
}

impl RepoContext {
    pub fn discover(dir: &Path) -> Self {
        let said = git_out(dir, &["rev-parse", "--show-toplevel", "--absolute-git-dir"]);
        let (root, git_dir) = match said.as_deref().and_then(|s| s.split_once('\n')) {
            Some((root, git_dir)) => (PathBuf::from(root), Some(PathBuf::from(git_dir))),
            None => (dir.to_path_buf(), None),
        };
        Self { canon_root: root.canonicalize().ok(), root, git_dir, ..Self::default() }
    }

    /// The folders of all worktrees of this repository, the main one first, as git's own files name them.
    pub fn worktrees(&self) -> Vec<PathBuf> {
        let Some(dir) = &self.git_dir else { return vec![self.root.clone()] };
        let shared = std::fs::read_to_string(dir.join("commondir")).ok().and_then(|to| dir.join(to.trim()).canonicalize().ok());
        let shared = shared.unwrap_or_else(|| dir.clone());
        let main = shared.parent().filter(|_| shared.file_name().is_some_and(|n| n == ".git")).map(Path::to_path_buf);
        let notes = std::fs::read_dir(shared.join("worktrees")).into_iter().flatten().flatten().map(|e| e.path());
        let others = notes.filter_map(|note| {
            // It names the `.git` in the worktree.
            let git = note.join(std::fs::read_to_string(note.join("gitdir")).ok()?.trim());
            git.parent()?.canonicalize().ok()
        });
        let mut all: Vec<PathBuf> = others.collect();
        all.sort();
        all.splice(0..0, main);
        if !all.contains(&self.root) {
            all.insert(0, self.root.clone());
        }
        all
    }

    /// One that holds `tracked`, for tests of what does not ask git.
    #[cfg(test)]
    pub fn made_up(root: &Path, git_dir: Option<PathBuf>, tracked: &[&str]) -> Self {
        let tracked = Some(((0, 0), Arc::new(tracked.iter().map(|s| s.to_string()).collect())));
        let said = Said { tracked, dirty: Some((Instant::now() + Duration::from_secs(3600), Arc::default())), ..Said::default() };
        Self { root: root.to_path_buf(), canon_root: root.canonicalize().ok(), git_dir, said: Mutex::new(said), ..Self::default() }
    }

    /// The files in the index.
    pub fn tracked(&self) -> Arc<HashSet<String>> {
        let now = self.git_dir.as_ref().and_then(|d| stamp(&d.join("index"))).unwrap_or_default();
        let mut said = self.said.lock();
        if let Some((_, files)) = said.tracked.as_ref().filter(|(then, _)| *then == now) {
            return files.clone();
        }
        let list = git_out(&self.root, &["ls-files"]).map(|s| s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect());
        let files: Arc<HashSet<String>> = Arc::new(list.unwrap_or_default());
        said.tracked = Some((now, files.clone()));
        files
    }

    /// The files that differ from the last commit, and those that git does not know.
    pub fn dirty(&self) -> Arc<HashSet<String>> {
        let mut said = self.said.lock();
        if let Some((_, files)) = said.dirty.as_ref().filter(|(at, _)| at.elapsed() < DIRTY) {
            return files.clone();
        }
        let list = git_out(&self.root, &["status", "--porcelain"]).map(|s| {
            let names = s.lines().filter_map(|l| l.get(3..));
            names.map(|p| p.split(" -> ").last().unwrap_or(p).trim().trim_matches('"').to_string()).collect()
        });
        let files: Arc<HashSet<String>> = Arc::new(list.unwrap_or_default());
        said.dirty = Some((Instant::now(), files.clone()));
        files
    }

    /// Whether `rel` is a file of this repository, now or in the index.
    pub fn has(&self, rel: &str) -> bool {
        self.tracked().contains(rel) || self.root.join(rel).exists() || self.dirty().contains(rel)
    }

    /// The answer to a question that was asked before, or a new one. `rests` is the question and all it rests on.
    fn once(&self, rests: impl Hash, ask: impl FnOnce() -> Option<Answer>) -> Option<Answer> {
        let key = hash(rests);
        if let Some(a) = self.said.lock().rest.get(&key) {
            return Some(a.clone());
        }
        let answer = ask()?;
        let mut said = self.said.lock();
        if said.rest.len() >= ANSWERS {
            said.rest.clear();
        }
        said.rest.insert(key, answer.clone());
        Some(answer)
    }

    /// Where an absolute path leads when links are followed, such as from /var to /private/var. A file that is gone is
    /// found by its folder.
    fn leads_to(&self, path: &str) -> Option<String> {
        let mut leads = self.leads.lock();
        if leads.0.is_none_or(|at| at.elapsed() > LEADS) {
            *leads = (Some(Instant::now()), HashMap::new());
        }
        let to = leads.1.entry(path.to_string()).or_insert_with(|| {
            let p = Path::new(path);
            let real = p.canonicalize().ok().or_else(|| Some(p.parent()?.canonicalize().ok()?.join(p.file_name()?)))?;
            Some(real.to_string_lossy().replace('\\', "/"))
        });
        to.clone()
    }

    /// Normalize an absolute or relative path into a repo-relative path if it belongs to this repo.
    pub fn repo_relative(&self, raw: &str) -> Option<String> {
        let norm = raw.replace('\\', "/");
        if norm.is_empty() || norm.contains('$') {
            return None;
        }
        let strip_prefix_from = |candidate: &str| -> Option<String> {
            let root_str = self.root.to_string_lossy().replace('\\', "/");
            let root_prefix = format!("{}/", root_str.trim_end_matches('/'));
            if let Some(stripped) = candidate.strip_prefix(&root_prefix) {
                return Some(stripped.to_string());
            }
            if let Some(cr) = &self.canon_root {
                let cp = format!("{}/", cr.to_string_lossy().replace('\\', "/").trim_end_matches('/'));
                if let Some(stripped) = candidate.strip_prefix(&cp) {
                    return Some(stripped.to_string());
                }
            }
            None
        };
        let rel = if let Some(s) = strip_prefix_from(&norm) {
            s
        } else if norm.starts_with('/') {
            strip_prefix_from(&self.leads_to(&norm)?)?
        } else {
            norm.trim_start_matches("./").to_string()
        };

        // Ignore obvious non-repo / generated / scratch locations
        if is_ignored_rel(&rel) {
            return None;
        }
        // If we have git tracked files, require the path to be tracked, dirty, or exist in the repo
        // (eliminates temp Playwright/verification scripts like final-run.cjs or verify.cjs written outside repo)
        let tracked = self.tracked();
        // Files in folders of the repository count even if they were later deleted or renamed on another branch.
        let beside = || rel.contains('/') && tracked.iter().any(|t| t.split('/').next() == rel.split('/').next());
        (tracked.is_empty() || tracked.contains(&rel) || self.root.join(&rel).exists() || beside() || self.dirty().contains(&rel)).then_some(rel)
    }

    /// `dir` relative to the repository, empty for its root and for a folder that cannot be resolved. None when it
    /// lies outside, where nothing that runs says anything about this code.
    pub fn dir_of(&self, dir: &str) -> Option<String> {
        if let Some(rest) = dir.strip_prefix("~/") {
            return self.dir_of(&crate::setup::home_dir().join(rest).to_string_lossy());
        }
        if dir.is_empty() || dir.contains('$') || dir.starts_with('~') {
            return Some(String::new());
        }
        let mut parts: Vec<&str> = Vec::new();
        for part in dir.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                p => parts.push(p),
            }
        }
        let clean = parts.join("/");
        if !dir.starts_with('/') {
            return Some(clean);
        }
        let clean = format!("/{clean}");
        let inside = |dir: &str| {
            [Some(&self.root), self.canon_root.as_ref()].into_iter().flatten().find_map(|root| {
                let root = root.to_string_lossy();
                let rest = dir.strip_prefix(root.trim_end_matches('/'))?;
                (rest.is_empty() || rest.starts_with('/')).then(|| rest.trim_start_matches('/').to_string())
            })
        };
        // The same folder may have another name, such as /var for /private/var or a linked home.
        inside(&clean).or_else(|| inside(&Path::new(&clean).canonicalize().ok()?.to_string_lossy()))
    }

    /// npm accepts either a path or the name declared in a workspace's package.json.
    pub fn workspace(&self, dir: &str, selector: &str) -> Option<String> {
        if selector.is_empty() || selector.contains('$') {
            return None;
        }
        let base = self.root.join(dir);
        let path = self.dir_of(base.join(selector).to_str()?)?;
        if selector.starts_with(['.', '/']) || self.root.join(&path).join("package.json").is_file() {
            return Some(path);
        }
        let name = |file: &str| {
            let manifest = self.root.join(file);
            let meta = manifest.symlink_metadata().ok()?;
            if !meta.is_file() || meta.len() > 1_048_576 {
                return None;
            }
            let key = ("package", file, meta.modified().ok()?, meta.len());
            match self.once(key, || {
                let value: Value = serde_json::from_slice(&std::fs::read(manifest).ok()?).ok()?;
                Some(Answer::Package(value["name"].as_str().map(str::to_string)))
            })? {
                Answer::Package(name) => name,
                _ => None,
            }
        };
        let tracked = self.tracked();
        let mut matches = tracked.iter().filter(|f| f.ends_with("/package.json") && Path::new(f).starts_with(dir))
            .filter(|f| name(f).as_deref() == Some(selector))
            .filter_map(|f| f.strip_suffix("/package.json"));
        let found = matches.next().unwrap_or(&path);
        matches.next().is_none().then(|| found.to_string())
    }

    /// Which of `files` git ignores. They never reach a commit.
    pub fn ignored<'a>(&self, files: impl Iterator<Item = &'a String>) -> Arc<HashSet<String>> {
        let tracked = self.tracked();
        let list: Vec<&str> = files.map(String::as_str).filter(|f| !tracked.contains(*f)).collect();
        let Some(git_dir) = self.git_dir.as_ref().filter(|_| !list.is_empty()) else { return Arc::default() };
        let rules = (stamp(&self.root.join(".gitignore")), stamp(&git_dir.join("info/exclude")));
        match self.once(("ignored", &list, rules), || Some(Answer::Names(Arc::new(self.ask_ignored(&list))))) {
            Some(Answer::Names(names)) => names,
            _ => Arc::default(),
        }
    }

    fn ask_ignored(&self, list: &[&str]) -> HashSet<String> {
        use std::io::Write;
        let child = Command::new("git").args(["check-ignore", "--stdin"]).current_dir(&self.root).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn();
        let Ok(mut child) = child else { return HashSet::new() };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(list.join("\n").as_bytes());
        }
        child.wait_with_output().map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect()).unwrap_or_default()
    }

    /// Whether the repository has tests in `lang`, so that a missing run means something.
    pub fn has_tests(&self, lang: &str) -> bool {
        let (tracked, dirty) = (self.tracked(), self.dirty());
        if tracked.is_empty() || tracked.iter().chain(dirty.iter()).any(|f| crate::oversight::open::tested_language(f) == Some(lang)) {
            return true;
        }
        let sources: Vec<_> = tracked.iter().chain(dirty.iter()).filter(|f| lang == "rust" && f.ends_with(".rs")).collect::<BTreeSet<_>>().into_iter().map(|f| (f, stamp(&self.root.join(f)))).collect();
        let found = self.once(("tests", &sources), || {
            // Git's extended regular expressions on macOS do not treat \b as a word boundary.
            let said = git_out(&self.root, &["grep", "--untracked", "-lE", r"#\[(tokio::|async_std::)?test([^[:alnum:]_]|$)", "--", "*.rs"]);
            Some(Answer::Yes(said.is_some_and(|s| !s.is_empty())))
        });
        !sources.is_empty() && matches!(found, Some(Answer::Yes(true)))
    }

    /// The commit that is checked out. It is asked for all the time, so it comes from the files that git keeps.
    pub fn head(&self) -> Option<String> {
        let dir = self.git_dir.as_ref()?;
        let read = |p: PathBuf| std::fs::read_to_string(p).ok().map(|s| s.trim().to_string());
        let commit = |s: &String| s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let said = read(dir.join("HEAD"))?;
        let Some(name) = said.strip_prefix("ref: ") else { return Some(said).filter(commit) };
        // A worktree has its branches where the repository has them that it came from.
        let shared = read(dir.join("commondir")).map_or_else(|| dir.clone(), |c| dir.join(c));
        if shared.join("reftable").exists() {
            return git_out(&self.root, &["rev-parse", "HEAD"]);
        }
        let packed = || read(shared.join("packed-refs"))?.lines().find_map(|l| l.split_once(' ').filter(|(_, n)| *n == name).map(|(c, _)| c.to_string()));
        read(shared.join(name)).or_else(packed).filter(commit)
    }

    /// The commit that was current when a session began, or the empty tree when there was none yet.
    pub fn commit_before(&self, at: u64) -> Option<String> {
        self.git_dir.as_ref()?;
        let line = self.line();
        if let Some((_, commit)) = line.iter().find(|(then, _)| *then <= at) {
            return Some(commit.clone());
        }
        let answer = self.once(("before", self.head(), at), || {
            let before = format!("--before={}", moment(at));
            let found = (line.len() == LINE).then(|| git_out(&self.root, &["rev-list", "-1", &before, "HEAD"])).flatten().filter(|s| !s.is_empty());
            Some(Answer::Commit(found.unwrap_or_else(|| EMPTY_TREE.to_string())))
        });
        if let Some(Answer::Commit(c)) = answer { Some(c) } else { None }
    }

    /// All sessions ask about the same commits, so git is asked once and the others wait for that.
    fn line(&self) -> Arc<Vec<(u64, String)>> {
        let head = self.head();
        let mut line = self.line.lock();
        if line.0 != head {
            let said = git_out(&self.root, &["rev-list", "--timestamp", "-n", &LINE.to_string(), "HEAD"]).unwrap_or_default();
            let commits = said.lines().filter_map(|l| l.split_once(' ').and_then(|(at, c)| Some((at.parse().ok()?, c.to_string())))).collect();
            *line = (head, Arc::new(commits));
        }
        line.1.clone()
    }

    /// How `files` differ now from `base`, with two lines around each change. A file without an entry is the same.
    pub fn changes_since(&self, base: &str, files: &[String]) -> Option<Arc<BTreeMap<String, Vec<Row>>>> {
        let now: Vec<_> = files.iter().map(|f| (f, stamp(&self.root.join(f)))).collect();
        match self.once(("changes", base, now), || self.ask_changes(base, files).map(|c| Answer::Changes(Arc::new(c))))? {
            Answer::Changes(c) => Some(c),
            _ => None,
        }
    }

    fn ask_changes(&self, base: &str, files: &[String]) -> Option<BTreeMap<String, Vec<Row>>> {
        if files.is_empty() {
            return Some(BTreeMap::new());
        }
        let mut args = vec!["-c", "core.quotepath=off", "diff", "--no-color", "--no-ext-diff", "--no-renames", "-U2", base, "--"];
        args.extend(files.iter().map(String::as_str));
        let mut out = parse_diff_rows(&git_out(&self.root, &args)?);
        // A new file that nobody added yet is not in the diff.
        let tracked = self.tracked();
        for f in files.iter().filter(|f| !tracked.contains(*f)) {
            if !out.contains_key(f) && let Ok(content) = std::fs::read_to_string(self.root.join(f)) {
                let rows = content.lines().take(MOST_ROWS).enumerate().map(|(i, l)| Row { kind: 'a', n: i + 1, text: l.to_string() }).collect();
                out.insert(f.clone(), rows);
            }
        }
        Some(out)
    }

    /// The last commits, newest first: when, and which files.
    pub fn commits(&self) -> Arc<Vec<Commit>> {
        match self.once(("commits", self.head()), || Some(Answer::Commits(Arc::new(self.ask_commits())))) {
            Some(Answer::Commits(c)) => c,
            _ => Arc::default(),
        }
    }

    fn ask_commits(&self) -> Vec<Commit> {
        let Some(raw) = git_out(&self.root, &["-c", "core.quotepath=off", "log", "-n", "400", "--name-only", "--format=%x01%ct"]) else { return Vec::new() };
        raw.split('\u{1}')
            .filter_map(|block| {
                let mut lines = block.lines();
                let at = lines.next()?.parse().ok()?;
                Some(Commit { at, files: lines.filter(|l| !l.is_empty()).map(str::to_string).collect() })
            })
            .collect()
    }

    /// The code that is not committed or was committed since `at`, each file with the time of its last change in
    /// milliseconds.
    pub fn changed_since(&self, at: u64) -> Vec<(String, u64)> {
        let (dirty, commits) = (self.dirty(), self.commits());
        let mut names: BTreeSet<String> = commits.iter().filter(|c| c.at >= at).flat_map(|c| &c.files).cloned().collect();
        for f in dirty.iter() {
            // Git names a new folder, not the files in it.
            if f.ends_with('/') {
                files_in(&self.root, f, &mut names);
            } else {
                names.insert(f.clone());
            }
        }
        names.into_iter().filter(|f| is_code_rel(f)).filter_map(|f| stamp(&self.root.join(&f)).map(|s| (f, (s.1 / 1_000_000) as u64))).collect()
    }

    pub fn file_sha256(&self, rel: &str) -> Option<String> {
        let data = std::fs::read(self.root.join(rel)).ok()?;
        Some(sha256_hex(&data))
    }

    /// Extract changed symbol names per file from current uncommitted `git diff`.
    pub fn current_diff_symbols(&self) -> BTreeMap<String, Vec<String>> {
        let Some(diff) = git_out(&self.root, &["diff", "-U0", "HEAD"]) else {
            return BTreeMap::new();
        };
        parse_diff_symbols(&diff)
    }

    /// Extract 1-based added/modified line numbers per file from uncommitted `git diff` plus untracked logic files.
    pub fn current_diff_added_lines(&self) -> BTreeMap<String, BTreeSet<usize>> {
        let mut map = git_out(&self.root, &["diff", "-U0", "HEAD"])
            .map(|d| parse_diff_added_lines(&d))
            .unwrap_or_default();
        if let Some(untracked) = git_out(&self.root, &["ls-files", "--others", "--exclude-standard"]) {
            for rel in untracked.lines().map(str::trim).filter(|l| !l.is_empty() && is_logic_rel(l)) {
                if let Ok(content) = std::fs::read_to_string(self.root.join(rel)) {
                    let count = content.lines().count();
                    if count > 0 {
                        map.entry(rel.to_string()).or_default().extend(1..=count);
                    }
                }
            }
        }
        map
    }
}

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// The most lines of one file that a review keeps.
pub const MOST_ROWS: usize = 2000;

/// A line of a change: ` ` unchanged, `a` added, `d` deleted, with its number in the file it is in, or `…` where
/// lines are left out.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub kind: char,
    pub n: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Commit {
    pub at: u64,
    pub files: Vec<String>,
}

pub fn parse_diff_rows(diff: &str) -> BTreeMap<String, Vec<Row>> {
    let mut map: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    let (mut file, mut old_name) = (String::new(), String::new());
    let (mut old, mut new) = (0usize, 0usize);
    let mut in_hunk = false;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            in_hunk = false;
            file.clear();
        } else if !in_hunk && let Some(f) = line.strip_prefix("--- ") {
            old_name = f.trim_start_matches("a/").trim_end().to_string();
        } else if !in_hunk && let Some(f) = line.strip_prefix("+++ ") {
            // A deleted file keeps its old name.
            file = if f.starts_with("/dev/null") { old_name.clone() } else { f.trim_start_matches("b/").trim_end().to_string() };
            map.entry(file.clone()).or_default();
        } else if let Some(rest) = line.strip_prefix("@@ ") {
            let start = |sign: char| rest.split_whitespace().find_map(|t| t.strip_prefix(sign)).and_then(|t| t.split(',').next()).and_then(|t| t.parse::<usize>().ok()).unwrap_or(0);
            (old, new) = (start('-'), start('+'));
            in_hunk = true;
            if let Some(rows) = map.get_mut(&file).filter(|r| !r.is_empty()) {
                rows.push(Row { kind: '…', n: 0, text: String::new() });
            }
        } else if in_hunk && !file.is_empty() {
            let (kind, n) = match line.as_bytes().first() {
                Some(b'+') => {
                    new += 1;
                    ('a', new - 1)
                }
                Some(b'-') => {
                    old += 1;
                    ('d', old - 1)
                }
                Some(b' ') | None => {
                    old += 1;
                    new += 1;
                    (' ', new - 1)
                }
                _ => continue,
            };
            let rows = map.get_mut(&file).expect("the file has an entry");
            if rows.len() < MOST_ROWS {
                rows.push(Row { kind, n, text: line.get(1..).unwrap_or("").to_string() });
            }
        }
    }
    map
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest::digest(&digest::SHA256, bytes);
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// A time as git reads it exactly. It takes a small bare number for a day or an hour, counted from now.
fn moment(at: u64) -> String {
    format!("@{at} +0000")
}

fn git_out(dir: &Path, args: &[&str]) -> Option<String> {
    // Reads must not take .git/index.lock, or the agent's own `git add` fails while holdback runs. `git diff` takes it
    // despite the variable, to note which files are still the same.
    let out = Command::new("git")
        .args(["-c", "diff.autoRefreshIndex=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// Adds the files below the folder `rel`, as long as there are not too many.
fn files_in(root: &Path, rel: &str, names: &mut BTreeSet<String>) {
    let mut left = vec![rel.trim_end_matches('/').to_string()];
    while let Some(dir) = left.pop().filter(|_| names.len() < MOST_FILES) {
        for e in std::fs::read_dir(root.join(&dir)).into_iter().flatten().flatten() {
            let path = format!("{dir}/{}", e.file_name().to_string_lossy());
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_file() {
                names.insert(path);
            } else if kind.is_dir() && !is_ignored_rel(&format!("{path}/")) {
                left.push(path);
            }
        }
    }
}

pub fn is_ignored_rel(rel: &str) -> bool {
    const IGNORED_PARTS: &[&str] = &[
        "bench/results/",
        "target/",
        "node_modules/",
        ".git/",
        "Cargo.lock",
        "uv.lock",
        "package-lock.json",
        ".github/ISSUE_TEMPLATE/",
        ".claude/skills/",
        ".claude/worktrees/",
        "scratchpad/",
        "/memory/",
    ];
    IGNORED_PARTS.iter().any(|p| rel.contains(p)) || rel.starts_with(".claude/settings.local.json")
}

pub fn is_code_rel(rel: &str) -> bool {
    if is_ignored_rel(rel) {
        return false;
    }
    let p = Path::new(rel);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "md" | "txt" | "rst" | "svg" | "png" | "jpg" | "pdf" | "lock") {
        return false;
    }
    matches!(
        ext.as_str(),
        "rs" | "py" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" | "vue" | "svelte" | "astro"
            | "go" | "java" | "kt" | "kts" | "scala" | "groovy" | "gradle" | "c" | "cc" | "cpp" | "h" | "hpp"
            | "cs" | "fs" | "vb" | "rb" | "php" | "ex" | "exs" | "erl" | "dart" | "zig" | "lua" | "hs" | "ml" | "clj"
            | "sh" | "bash" | "zsh" | "sql" | "toml" | "yaml" | "yml" | "proto" | "graphql" | "tf"
            | "json" | "css" | "scss" | "less" | "html" | "swift" | "m" | "mm"
    ) || matches!(p.file_name().and_then(|n| n.to_str()), Some("Makefile" | "Dockerfile"))
}

pub fn is_logic_rel(rel: &str) -> bool {
    if !is_code_rel(rel) {
        return false;
    }
    let ext = Path::new(rel).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    !matches!(ext.as_str(), "css" | "scss" | "less" | "html")
}

pub fn boundary_kind(rel: &str) -> Option<&'static str> {
    if rel.starts_with(".github/workflows/") {
        Some("ci")
    } else if matches!(
        Path::new(rel).file_name().and_then(|n| n.to_str()),
        Some("Cargo.toml" | "pyproject.toml" | "package.json")
    ) {
        Some("deps")
    } else if rel.contains("hooks/") || rel.ends_with("/install.sh") || rel == "install.sh" {
        Some("hook")
    } else {
        None
    }
}

pub fn parse_diff_added_lines(diff: &str) -> BTreeMap<String, BTreeSet<usize>> {
    let mut map: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    let mut cur_file = String::new();
    for line in diff.lines() {
        if let Some(f) = line.strip_prefix("+++ b/") {
            cur_file = f.trim().to_string();
        } else if line.starts_with("+++ /dev/null") {
            cur_file.clear();
        } else if !cur_file.is_empty()
            && let Some(rest) = line.strip_prefix("@@ ")
            && let Some(header) = rest.split(" @@").next()
            && let Some(plus_part) = header.split_whitespace().find(|t| t.starts_with('+'))
        {
            let span = &plus_part[1..];
            let (start_s, count_s) = span.split_once(',').unwrap_or((span, "1"));
            if let (Ok(start), Ok(count)) = (start_s.parse::<usize>(), count_s.parse::<usize>())
                && count > 0
                && start > 0
            {
                map.entry(cur_file.clone()).or_default().extend(start..start + count);
            }
        }
    }
    map
}

pub fn parse_diff_symbols(diff: &str) -> BTreeMap<String, Vec<String>> {
    static SYM_RE: OnceLock<Regex> = OnceLock::new();
    let sym_re = SYM_RE.get_or_init(|| {
        Regex::new(r"(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:fn|struct|enum|trait|impl|def|class|function)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut cur_file = String::new();
    for line in diff.lines() {
        if let Some(f) = line.strip_prefix("+++ b/") {
            cur_file = f.trim().to_string();
        } else if !cur_file.is_empty() && (line.starts_with("@@") || line.starts_with('+')) {
            let body = if line.starts_with("@@") {
                line.rsplit("@@").next().unwrap_or("")
            } else {
                &line[1..]
            };
            if let Ok(Some(caps)) = sym_re.captures(body)
                && let Some(m) = caps.get(1)
            {
                map.entry(cur_file.clone()).or_default().insert(m.as_str().to_string());
            }
        }
    }
    map.into_iter().map(|(k, v)| (k, v.into_iter().collect())).collect()
}

pub fn extract_symbols_from_lines(lines: &[String]) -> Vec<String> {
    static SYM_RE: OnceLock<Regex> = OnceLock::new();
    let sym_re = SYM_RE.get_or_init(|| {
        Regex::new(r"(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:fn|struct|enum|trait|def|class|function)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    let mut set = BTreeSet::new();
    for line in lines {
        if let Ok(Some(caps)) = sym_re.captures(line)
            && let Some(m) = caps.get(1)
        {
            set.insert(m.as_str().to_string());
        }
    }
    set.into_iter().collect()
}

/// Group touched repo files into risk-ordered Semantic Change Units (instead of alphabetical A-Z diffs).
pub fn cluster_semantic_units(
    file_edits: &BTreeMap<String, usize>,
    file_symbols: &BTreeMap<String, Vec<String>>,
    repo: &RepoContext,
) -> Vec<SemanticUnit> {
    let mut buckets: BTreeMap<(&'static str, String), Vec<String>> = BTreeMap::new();
    for file in file_edits.keys() {
        let (cat, group) = classify_semantic_bucket(file);
        buckets.entry((cat, group)).or_default().push(file.clone());
    }

    let mut units: Vec<SemanticUnit> = Vec::new();
    for ((cat, group), files) in buckets {
        let edit_count: usize = files.iter().map(|f| *file_edits.get(f).unwrap_or(&0)).sum();
        let mut syms = BTreeSet::new();
        for f in &files {
            if let Some(s) = file_symbols.get(f) {
                for sym in s {
                    syms.insert(sym.clone());
                }
            }
        }
        let risk = match cat {
            "boundary" => "high",
            "core" | "ui" => "medium",
            _ => "low",
        };
        let mut fp_input = String::new();
        for f in &files {
            fp_input.push_str(f);
            fp_input.push(':');
            fp_input.push_str(&repo.file_sha256(f).unwrap_or_else(|| "missing".into()));
            fp_input.push('\n');
        }
        let id = format!("{cat}:{}", slugify(&group));
        let title = match cat {
            "boundary" => format!("Boundary & Config ({group})"),
            "tests" => format!("Tests & Benchmarks ({group})"),
            "ui" => format!("UI / Frontend ({group})"),
            _ => format!("Core Logic ({group})"),
        };
        units.push(SemanticUnit {
            id,
            title,
            category: cat,
            risk,
            files,
            symbols: syms.into_iter().take(12).collect(),
            edit_count,
            related_units: vec![],
            fingerprint: sha256_hex(fp_input.as_bytes())[..16].to_string(),
        });
    }

    // Link test units to core/ui units sharing a module stem
    let stems: Vec<(String, HashSet<String>)> = units
        .iter()
        .map(|u| {
            let set = u
                .files
                .iter()
                .filter_map(|f| Path::new(f).file_stem().and_then(|s| s.to_str()))
                .map(|s| s.trim_start_matches("test_").trim_end_matches("_test").to_ascii_lowercase())
                .filter(|s| s.len() >= 3)
                .collect();
            (u.id.clone(), set)
        })
        .collect();
    for i in 0..units.len() {
        let mut rel = BTreeSet::new();
        for j in 0..units.len() {
            if i != j && !stems[i].1.is_disjoint(&stems[j].1) {
                rel.insert(stems[j].0.clone());
            }
        }
        units[i].related_units = rel.into_iter().collect();
    }

    // Sort by risk (high -> medium -> low), then edit_count descending
    units.sort_by(|a, b| risk_rank(a.risk).cmp(&risk_rank(b.risk)).then_with(|| b.edit_count.cmp(&a.edit_count)));
    units
}

fn risk_rank(r: &str) -> u8 {
    match r {
        "high" => 0,
        "medium" => 1,
        _ => 2,
    }
}

fn classify_semantic_bucket(rel: &str) -> (&'static str, String) {
    if let Some(bk) = boundary_kind(rel) {
        return ("boundary", bk.to_string());
    }
    if rel.starts_with("tests/")
        || rel.starts_with("bench/")
        || rel.contains("/tests/")
        || Path::new(rel)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("test_") || n.contains("_test.") || n.contains(".test.") || n.contains(".spec."))
    {
        let dir = Path::new(rel).parent().and_then(|p| p.to_str()).filter(|s| !s.is_empty()).unwrap_or("tests");
        return ("tests", dir.to_string());
    }
    let ext = Path::new(rel).extension().and_then(|e| e.to_str()).unwrap_or("");
    if rel.contains("/ui/") || rel.starts_with("web/") || matches!(ext, "tsx" | "jsx" | "css" | "html") {
        let dir = Path::new(rel).parent().and_then(|p| p.to_str()).filter(|s| !s.is_empty()).unwrap_or("ui");
        return ("ui", dir.to_string());
    }
    let dir = Path::new(rel).parent().and_then(|p| p.to_str()).filter(|s| !s.is_empty()).unwrap_or("root");
    ("core", dir.to_string())
}

fn slugify(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

impl SemanticUnit {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "category": self.category,
            "risk": self.risk,
            "files": self.files,
            "symbols": self.symbols,
            "edit_count": self.edit_count,
            "related_units": self.related_units,
            "fingerprint": self.fingerprint,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> Option<String> {
        let who = ["-c", "user.name=A", "-c", "user.email=a@example.invalid", "-c", "commit.gpgsign=false"];
        let o = Command::new("git").args(who).args(args).current_dir(dir).output().unwrap();
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    #[test]
    fn rust_tests_can_live_entirely_in_the_source() {
        let dir = crate::oversight::open::tests::folder("inline-tests");
        let file = dir.join("lib.rs");
        git(&dir, &["init", "-q"]).unwrap();
        std::fs::write(&file, "#[test_helper]\nfn helper() {}\n").unwrap();
        git(&dir, &["add", "lib.rs"]).unwrap();
        let repo = RepoContext::discover(&dir);
        assert!(!repo.has_tests("rust"));
        for attr in ["#[test]", "#[tokio::test(flavor = \"current_thread\")]", "#[async_std::test]"] {
            std::fs::write(&file, format!("{attr}\nfn works() {{}}\n")).unwrap();
            assert!(repo.has_tests("rust"), "{attr}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// While git writes its index it holds a lock, and an agent's `git add` or `git commit` fails at that moment.
    #[test]
    fn a_look_leaves_the_index_alone() {
        let dir = crate::oversight::open::tests::folder("index");
        let file = dir.join("a.rs");
        std::fs::write(&file, "fn a() {}\n").unwrap();
        for args in [&["init", "-q"][..], &["add", "."], &["commit", "-qm", "one"]] {
            git(&dir, args).unwrap();
        }
        type Look = fn(&RepoContext);
        let looks: [(&str, Look); 8] = [
            ("changes_since", |r| drop(r.changes_since("HEAD", &["a.rs".to_string()]))),
            ("current_diff_symbols", |r| drop(r.current_diff_symbols())),
            ("current_diff_added_lines", |r| drop(r.current_diff_added_lines())),
            ("commits", |r| drop(r.commits())),
            ("commit_before", |r| drop(r.commit_before(1))),
            ("tracked", |r| drop(r.tracked())),
            ("dirty", |r| drop(r.dirty())),
            ("ignored", |r| drop(r.ignored([&"a.rs".to_string()].into_iter()))),
        ];
        for (n, (name, look)) in looks.into_iter().enumerate() {
            // The same words at a new time: git has to compare them, and would like to note that.
            std::fs::File::options().append(true).open(&file).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + n as u64)).unwrap();
            let index = || std::fs::metadata(dir.join(".git/index")).map(|m| (std::os::unix::fs::MetadataExt::ino(&m), m.modified().unwrap())).unwrap();
            let before = index();
            look(&RepoContext::discover(&dir));
            assert_eq!(index(), before, "{name} wrote the index");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `head` reads the files that git keeps. In whatever way it keeps them, the answer must be git's own.
    #[test]
    fn the_commit_is_the_one_that_git_names() {
        let dir = crate::oversight::open::tests::folder("head");
        let same = |at: &Path, what: &str| {
            let said = git(at, &["rev-parse", "--verify", "-q", "HEAD"]);
            assert_eq!(RepoContext::discover(at).head(), said, "{what}");
            said
        };
        for kind in ["files", "reftable"] {
            let (repo, beside) = (dir.join(kind), dir.join(format!("{kind}-beside")));
            std::fs::create_dir_all(&repo).unwrap();
            let name = format!("--ref-format={kind}");
            if git(&repo, &["init", "-q", "-b", "main", &name]).is_none() {
                // This git knows one way only.
                if kind == "reftable" { continue }
                git(&repo, &["init", "-q", "-b", "main"]).unwrap();
            }
            assert_eq!(same(&repo, "no commit yet"), None);
            let commit = |at: &Path, name: &str| git(at, &["commit", "-q", "--allow-empty", "-m", name]).unwrap();
            commit(&repo, "one");
            assert!(same(&repo, "on a branch").is_some());
            git(&repo, &["pack-refs", "--all"]).unwrap();
            same(&repo, "packed");
            commit(&repo, "two");
            same(&repo, "packed and moved on");
            git(&repo, &["checkout", "-q", "-b", "fix/deep/name"]).unwrap();
            commit(&repo, "three");
            same(&repo, "on a branch in folders");
            git(&repo, &["worktree", "add", "-q", "-b", "side", &beside.to_string_lossy(), "HEAD~1"]).unwrap();
            commit(&beside, "four");
            assert_ne!(same(&beside, "in a worktree"), same(&repo, "beside a worktree"));
            git(&repo, &["pack-refs", "--all"]).unwrap();
            same(&beside, "in a worktree, packed");
            git(&repo, &["checkout", "-q", "--detach", "HEAD~1"]).unwrap();
            same(&repo, "on no branch");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Which commit was there at a time, for all sessions with one question.
    #[test]
    fn the_commit_at_a_time_is_the_one_that_git_finds() {
        const DAY: u64 = 1_700_000_000;
        let dir = crate::oversight::open::tests::folder("before");
        let at = |time: u64, args: &[&str]| {
            let who = ["-c", "user.name=A", "-c", "user.email=a@example.invalid", "-c", "commit.gpgsign=false"];
            let date = format!("{} +0000", DAY + time);
            assert!(Command::new("git").args(who).args(args).current_dir(&dir).env("GIT_AUTHOR_DATE", &date).env("GIT_COMMITTER_DATE", &date).output().unwrap().status.success());
        };
        at(0, &["init", "-q", "-b", "main"]);
        assert_eq!(RepoContext::discover(&dir).commit_before(DAY).as_deref(), Some(EMPTY_TREE), "nothing was there yet");
        for (time, branch) in [(1000, "main"), (2000, "main"), (2500, "side"), (3000, "main"), (2700, "side"), (900, "main"), (4000, "main")] {
            // The first commit makes `main`, and `side` starts where `main` is then.
            if time > 1000 && git(&dir, &["checkout", "-q", branch]).is_none() {
                at(time, &["checkout", "-q", "-b", branch]);
            }
            at(time, &["commit", "-q", "--allow-empty", "-m", &time.to_string()]);
        }
        at(4500, &["merge", "-q", "--no-ff", "-m", "merge", "side"]);
        let repo = RepoContext::discover(&dir);
        for time in (DAY + 800..DAY + 5000).step_by(50) {
            let said = git(&dir, &["rev-list", "-1", &format!("--before={time}"), "HEAD"]).filter(|s| !s.is_empty());
            assert_eq!(repo.commit_before(time), Some(said.unwrap_or_else(|| EMPTY_TREE.to_string())), "at {time}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Answers are kept while they hold, and no longer.
    #[test]
    fn what_git_said_is_asked_for_again_once_it_no_longer_holds() {
        let dir = crate::oversight::open::tests::folder("said");
        git(&dir, &["init", "-q", "-b", "main"]).unwrap();
        let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        let commit = || { git(&dir, &["add", "-A"]).unwrap(); git(&dir, &["commit", "-q", "-m", "x"]).unwrap(); };
        put("a.rs", "one\n");
        commit();
        let repos = Repos::default();
        let repo = repos.at(&dir);
        let (first, files) = (repo.head().unwrap(), ["a.rs".to_string()]);
        let rows = || repo.changes_since(&first, &files).map_or(0, |c| c.values().map(Vec::len).sum::<usize>());
        assert!(repo.tracked().contains("a.rs") && !repo.tracked().contains("b.rs"));
        assert_eq!((rows(), repo.commits().len()), (0, 1));
        assert!(Arc::ptr_eq(&repo.tracked(), &repo.tracked()) && Arc::ptr_eq(&repo.commits(), &repo.commits()), "asked once");
        put("a.rs", "one\ntwo\n");
        assert!(rows() > 0, "a file changed");
        put("b.rs", "b\n");
        commit();
        assert!(repo.tracked().contains("b.rs"), "the index changed");
        assert_eq!(repo.commits().len(), 2, "a commit was made");
        put(".gitignore", "out.txt\n");
        let ignored = |name: &str| repo.ignored([name.to_string()].iter()).contains(name);
        assert!(ignored("out.txt") && !ignored("new.txt"));
        put(".gitignore", "out.txt\nnew.txt\n");
        assert!(ignored("new.txt"), "the rules changed");
        assert!(Arc::ptr_eq(&repo, &repos.at(&dir)), "it is still the same repository");
        std::fs::remove_dir_all(dir.join(".git")).unwrap();
        assert!(repos.at(&dir).head().is_none(), "it is no repository any more");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clusters_by_risk_and_links_related_tests() {
        let repo = RepoContext::made_up(Path::new("/tmp/nonexistent-hb-test"), None, &[]);
        let mut edits = BTreeMap::new();
        edits.insert("src/vault.rs".into(), 4);
        edits.insert("tests/test_vault.py".into(), 1);
        edits.insert(".github/workflows/ci.yml".into(), 1);
        let syms = BTreeMap::new();
        let units = cluster_semantic_units(&edits, &syms, &repo);
        assert_eq!(units[0].category, "boundary");
        let core = units.iter().find(|u| u.category == "core").unwrap();
        assert!(core.related_units.iter().any(|r| r.starts_with("tests:")));
    }

    #[test]
    fn resolves_symlinked_repo_paths() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("hb-sym-test-{}-{nanos}", std::process::id()));
        let real_repo = base.join("real");
        let link_repo = base.join("link");
        std::fs::create_dir_all(real_repo.join("src")).unwrap();
        std::fs::write(real_repo.join("src/app.py"), "x = 1\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real_repo, &link_repo).unwrap();

        let repo = RepoContext::made_up(&real_repo.canonicalize().unwrap(), None, &["src/app.py"]);
        #[cfg(unix)]
        {
            let logical = link_repo.join("src/app.py");
            assert_eq!(repo.repo_relative(&logical.to_string_lossy()).as_deref(), Some("src/app.py"));
            // A command that ran in the linked folder ran here, and one beside it did not.
            assert_eq!(repo.dir_of(&link_repo.to_string_lossy()).as_deref(), Some(""));
            assert_eq!(repo.dir_of(&link_repo.join("src").to_string_lossy()).as_deref(), Some("src"));
            assert_eq!(repo.dir_of(&base.to_string_lossy()), None);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_diff_added_line_numbers() {
        let diff = concat!(
            "diff --git a/src/tax.py b/src/tax.py\n",
            "--- a/src/tax.py\n",
            "+++ b/src/tax.py\n",
            "@@ -1 +1,3 @@\n",
            "+def tax(x):\n",
            "+    if x < 0: return 0\n",
            "+    return x * 0.2\n",
            "@@ -10,2 +12,0 @@\n",
            "-deleted\n",
        );
        let added = parse_diff_added_lines(diff);
        assert_eq!(added["src/tax.py"], BTreeSet::from([1, 2, 3]));
    }
}
