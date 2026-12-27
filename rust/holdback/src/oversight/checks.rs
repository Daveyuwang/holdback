//! Which checks a shell command runs. A command is cut into its simple commands, wrappers such as `npx` and
//! `uv run` come off the front, and the program that is left is looked up in `TOOLS`. A file, a filter or one
//! package among its arguments means that only part of the suite ran. A command that only sounds like a check is
//! never guessed at: `may_check` names it, and the user is asked.
use crate::oversight::config::CustomRunner;
use crate::oversight::trace::truncate_chars;
use fancy_regex::Regex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

/// A check runner found in a shell command.
#[derive(Debug, Clone)]
pub struct CheckHit {
    pub kind: &'static str,
    /// The suite it belongs to, such as `cargo test` or `pytest`: a pass of one suite says nothing about another.
    pub runner: &'static str,
    /// Whether the runner itself selects tests within the chosen packages.
    pub filtered: bool,
    pub cmd: String,
    /// The command in a few words, without wrappers, flags and redirections.
    pub label: String,
    /// The same command for the whole suite: `label` without what selects part of it.
    pub suite: String,
    /// The folder the command moves to for this check, as written. Empty when it stays where it is.
    pub dir: String,
    /// Package names or paths selected within this directory.
    pub workspaces: Vec<String>,
    /// Whether the command's exit status is the runner's own. It is not when the runner's output is piped on,
    /// it runs in the background, or a later `;`, newline or `||` can replace its status.
    pub exit_reliable: bool,
    /// The index of its simple command among the command's segments, as `split_shell` cuts them, and its place in that
    /// command's pipeline.
    pub seg: usize,
    pub stage: usize,
}

impl CheckHit {
    pub fn scoped(&self) -> bool {
        self.filtered || self.kind == "test" && !self.workspaces.is_empty()
    }
}

/// A command that sounds like a check that holdback does not know.
#[derive(Debug, Clone)]
pub struct MaybeCheck {
    pub label: String,
    pub dir: String,
    pub exit_reliable: bool,
    /// Its name sounds like a check. Without that, it is one only when its output shows tests.
    pub named: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Sep {
    And,
    Or,
    Seq,
}

pub(super) struct ShellSegment {
    pub text: String,
    /// `text` with quoted strings blanked out byte for byte, so a runner named inside a commit message, an
    /// echo string or a grep pattern is not taken for a run.
    pub masked: String,
    /// Byte offsets of the segment's unquoted pipes.
    pub pipes: Vec<usize>,
    pub background: bool,
    pub sep_after: Option<Sep>,
}

fn re_cached(slot: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pat).expect("valid regex"))
}

/// One runner: the words that start it, the suite and kind it belongs to, the flags that select part of the
/// suite, the flags whose next word is their value, and the words that still mean the whole suite.
struct Tool {
    call: &'static str,
    kind: &'static str,
    runner: &'static str,
    pick: &'static str,
    value: &'static str,
    whole: &'static str,
}

const PYTEST_PICK: &str = "-k -m --lf --last-failed --sw --stepwise --deselect --ignore --ignore-glob";
const PYTEST_VALUE: &str = "-p -c -o -n -W -r -e -s --rootdir --maxfail --tb --dist --junitxml --junit-xml --cov --cov-report --cov-config --durations --log-level --basetemp --import-mode --capture --confcutdir --color --timeout --count --reruns --session --sessions --python --settings --parallel";
const JS_PICK: &str = "-t --testNamePattern --test-name-pattern --testPathPattern --testPathPatterns --testPathIgnorePatterns --findRelatedTests -o --onlyChanged --only-changed --changed --changedSince --onlyFailures -f --last-failed -g --grep --grep-invert --fgrep --spec --project --shard --exclude --filter";
const JS_VALUE: &str = "-c --config --reporter --reporters -R --coverageReporters --coverageDirectory --maxWorkers -w --workers -j --testTimeout --test-timeout --timeout --outputFile --environment --env --root -r --dir --rootDir --pool --retry --retries --browser --require --import --loader --output --seed --max-failures --repeat-each --trace --preload --permit-no-files --concurrency";
const JS_WHOLE: &str = "run watch dev test tests src . __tests__ spec e2e";
const GO_PICK: &str = "-run -skip --focus --skip --label-filter";
const GO_VALUE: &str = "-count -timeout -tags -p -parallel -coverprofile -covermode -coverpkg -bench -benchtime -cpu -o -exec -shuffle -C --format -f --junitfile --rerun-fails";
const ANY_PICK: &str = "-k -e -t -n --filter --only --tag --tags --grep --group --exclude-group --testsuite --test-filter --test_filter --name --plain-name --match-path --match-test --match-contract --only-failures --failed --stale --skip --exclude -R -L -E -LE -I -only-testing -skip-testing --example --tests -Dtest -Dit.test -pl --projects";
const ANY_VALUE: &str = "-c -C -j -f -o -p -v -r -P --config --configuration --format --formatter --output --out --logger --settings --framework --jobs --parallel --timeout --seed --require --reporter -scheme -destination -project -workspace -sdk -configuration -derivedDataPath --test-dir --bootstrap --coverage-html --log-junit --trace --environment --target --build-dir";

const fn tool(call: &'static str, kind: &'static str, runner: &'static str) -> Tool {
    Tool { call, kind, runner, pick: ANY_PICK, value: ANY_VALUE, whole: "test tests spec . ./..." }
}

const fn js(call: &'static str, runner: &'static str) -> Tool {
    Tool { call, kind: "test", runner, pick: JS_PICK, value: JS_VALUE, whole: JS_WHOLE }
}

const fn py(call: &'static str, runner: &'static str) -> Tool {
    Tool { call, kind: "test", runner, pick: PYTEST_PICK, value: PYTEST_VALUE, whole: "tests test . discover run" }
}

/// What the tools do of which `is` says yes, such as "lint" for ruff.
pub(super) fn does(kind: &str, is: impl Fn(&str) -> bool) -> bool {
    TOOLS.iter().any(|t| t.kind == kind && is(t.runner))
}

/// The runners holdback knows. The longest `call` that fits wins. `cargo` has its own argument rules.
const TOOLS: &[Tool] = &[
    tool("cargo test", "test", "cargo test"),
    tool("cargo t", "test", "cargo test"),
    tool("cargo nextest run", "test", "cargo test"),
    tool("cargo llvm-cov", "test", "cargo test"),
    tool("cargo tarpaulin", "test", "cargo test"),
    tool("cargo clippy", "lint", "cargo clippy"),
    tool("cargo build", "build", "cargo build"),
    tool("cargo b", "build", "cargo build"),
    tool("cargo check", "build", "cargo build"),
    tool("cargo c", "build", "cargo build"),
    py("pytest", "pytest"),
    py("py.test", "pytest"),
    py("tox", "pytest"),
    py("nox", "pytest"),
    py("hatch test", "pytest"),
    py("unittest", "unittest"),
    py("nose2", "unittest"),
    py("manage.py test", "django test"),
    py("django-admin test", "django test"),
    tool("ruff check", "lint", "ruff"),
    tool("flake8", "lint", "flake8"),
    tool("pylint", "lint", "pylint"),
    tool("mypy", "typecheck", "mypy"),
    tool("pyright", "typecheck", "pyright"),
    tool("basedpyright", "typecheck", "pyright"),
    tool("ty check", "typecheck", "ty"),
    tool("compileall", "build", "compileall"),
    js("vitest", "js test"),
    js("jest", "js test"),
    js("mocha", "js test"),
    js("ava", "js test"),
    js("react-scripts test", "js test"),
    js("ng test", "js test"),
    js("playwright test", "playwright"),
    js("cypress run", "cypress"),
    js("deno test", "deno test"),
    tool("deno check", "typecheck", "tsc"),
    tool("deno lint", "lint", "eslint"),
    tool("eslint", "lint", "eslint"),
    tool("oxlint", "lint", "eslint"),
    tool("biome check", "lint", "biome"),
    tool("biome lint", "lint", "biome"),
    tool("biome ci", "lint", "biome"),
    tool("tsc", "typecheck", "tsc"),
    tool("vue-tsc", "typecheck", "tsc"),
    tool("svelte-check", "typecheck", "tsc"),
    tool("astro check", "typecheck", "tsc"),
    tool("vite build", "build", "js build"),
    tool("next build", "build", "js build"),
    tool("webpack", "build", "js build"),
    Tool { call: "go test", kind: "test", runner: "go test", pick: GO_PICK, value: GO_VALUE, whole: "./..." },
    Tool { call: "gotestsum", kind: "test", runner: "go test", pick: GO_PICK, value: GO_VALUE, whole: "./..." },
    Tool { call: "ginkgo", kind: "test", runner: "go test", pick: GO_PICK, value: GO_VALUE, whole: "./... run" },
    tool("go vet", "lint", "go vet"),
    tool("golangci-lint run", "lint", "golangci-lint"),
    tool("staticcheck", "lint", "staticcheck"),
    tool("go build", "build", "go build"),
    tool("sbt test", "test", "sbt test"),
    tool("sbt compile", "build", "sbt compile"),
    tool("dotnet test", "test", "dotnet test"),
    tool("dotnet build", "build", "dotnet build"),
    tool("swift test", "test", "swift test"),
    tool("swift build", "build", "swift build"),
    tool("swiftlint", "lint", "swiftlint"),
    tool("rspec", "test", "rspec"),
    tool("rake spec", "test", "rspec"),
    tool("rails test", "test", "rails test"),
    tool("rake test", "test", "rails test"),
    tool("rubocop", "lint", "rubocop"),
    tool("phpunit", "test", "phpunit"),
    tool("pest", "test", "phpunit"),
    tool("paratest", "test", "phpunit"),
    tool("artisan test", "test", "phpunit"),
    tool("phpstan", "typecheck", "phpstan"),
    tool("psalm", "typecheck", "psalm"),
    tool("mix test", "test", "mix test"),
    tool("mix credo", "lint", "mix credo"),
    tool("mix dialyzer", "typecheck", "mix dialyzer"),
    tool("mix compile", "build", "mix compile"),
    tool("ctest", "test", "ctest"),
    tool("cmake --build", "build", "cmake"),
    tool("dart test", "test", "dart test"),
    tool("flutter test", "test", "dart test"),
    tool("dart analyze", "lint", "dart analyze"),
    tool("flutter analyze", "lint", "dart analyze"),
    tool("zig build test", "test", "zig test"),
    tool("zig build", "build", "zig build"),
    tool("lein test", "test", "lein test"),
    tool("stack test", "test", "stack test"),
    tool("cabal test", "test", "cabal test"),
    tool("dune test", "test", "dune test"),
    tool("dune runtest", "test", "dune test"),
    tool("dune build", "build", "dune build"),
    tool("forge test", "test", "forge test"),
    tool("hardhat test", "test", "hardhat test"),
    tool("bats", "test", "bats"),
    tool("shellcheck", "lint", "shellcheck"),
    tool("actionlint", "lint", "actionlint"),
];

/// Runners whose suite is the command itself: only the same command settles a failure of theirs.
pub fn suite_is_command(runner: &str) -> bool {
    matches!(runner, "bench" | "configured" | "custom" | "unknown" | "script")
}

/// Whether running `runner` can say anything about `rel`. A runner of one language says nothing about a file of
/// another, a test does not run the CI files, and anything else may matter to every runner.
pub fn covers_file(runner: &str, rel: &str) -> bool {
    if rel.starts_with(".github/") || rel.starts_with(".circleci/") || rel.starts_with(".vscode/") || rel == ".gitlab-ci.yml" {
        return false;
    }
    match (runner_language(runner), file_language(rel)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// A run in a package covers its own tree. A conventional tests directory also tests its parent.
pub fn covers_path(runner: &str, dir: &str, rel: &str) -> bool {
    let dir = Path::new(dir);
    let root = match dir.file_name().and_then(|s| s.to_str()) {
        Some("tests" | "test" | "spec" | "__tests__") => dir.parent().unwrap_or(dir),
        _ => dir,
    };
    covers_file(runner, rel) && Path::new(rel).starts_with(root)
}

pub fn runner_language(runner: &str) -> Option<&'static str> {
    Some(match runner {
        "cargo test" | "cargo clippy" | "cargo build" => "rust",
        "pytest" | "unittest" | "django test" | "ruff" | "flake8" | "pylint" | "mypy" | "pyright" | "ty" | "compileall" => "python",
        "js test" | "playwright" | "cypress" | "deno test" | "node --check" | "eslint" | "biome" | "tsc" | "js build" => "js",
        "go test" | "go vet" | "go build" | "golangci-lint" | "staticcheck" => "go",
        "gradle" | "maven" | "sbt test" | "sbt compile" => "jvm",
        "dotnet test" | "dotnet build" => "dotnet",
        "swift test" | "swift build" | "swiftlint" | "xcodebuild" => "swift",
        "rspec" | "rails test" | "rubocop" => "ruby",
        "phpunit" | "phpstan" | "psalm" => "php",
        "mix test" | "mix credo" | "mix dialyzer" | "mix compile" => "elixir",
        _ => return None,
    })
}

pub fn file_language(rel: &str) -> Option<&'static str> {
    let path = Path::new(rel);
    match path.file_name().and_then(|n| n.to_str()).unwrap_or("") {
        "Cargo.toml" => return Some("rust"),
        "pyproject.toml" | "setup.py" | "setup.cfg" => return Some("python"),
        "package.json" | "tsconfig.json" => return Some("js"),
        "go.mod" | "go.sum" => return Some("go"),
        "pom.xml" => return Some("jvm"),
        _ => {}
    }
    Some(match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" | "vue" | "svelte" | "astro" => "js",
        "go" => "go",
        "java" | "kt" | "kts" | "scala" | "groovy" | "gradle" => "jvm",
        "cs" | "fs" | "vb" => "dotnet",
        "swift" | "m" | "mm" => "swift",
        "rb" | "erb" => "ruby",
        "php" => "php",
        "ex" | "exs" => "elixir",
        _ => return None,
    })
}

pub fn strip_heredocs(cmd: &str) -> String {
    heredocs(cmd).0
}

/// The quotes and brackets that are open where a shell command is being read: `'`, `"`, `$` for `$'…'`, and `(` for each
/// bracket of a `$(…)` in double quotes, where quotes begin anew.
#[derive(Default)]
struct Quotes(Vec<char>);

impl Quotes {
    fn open(&self) -> bool {
        !self.0.is_empty()
    }

    /// Whether the text is read as commands here.
    fn code(&self) -> bool {
        self.0.last().is_none_or(|q| *q == '(')
    }

    /// Reads on from `i`, and says how many characters belong together.
    fn step(&mut self, chars: &[char], i: usize) -> usize {
        let (c, next) = (chars[i], chars.get(i + 1).copied());
        let within = self.0.last().copied();
        match (within, c) {
            (Some('$' | '"' | '(') | None, '\\') if next.is_some() => return 2,
            (Some('$'), '\'') => drop(self.0.pop()),
            (Some(q @ ('\'' | '"')), _) if c == q => drop(self.0.pop()),
            (Some('"'), '$') if next == Some('(') => {
                self.0.push('(');
                return 2;
            }
            (Some('(') | None, '\'') => self.0.push(if i > 0 && chars[i - 1] == '$' { '$' } else { '\'' }),
            (Some('(') | None, '"') => self.0.push('"'),
            (Some('('), '(') => self.0.push('('),
            (Some('('), ')') => drop(self.0.pop()),
            (Some('(') | None, '#') if i == 0 || chars[i - 1].is_whitespace() => return chars[i..].iter().position(|c| *c == '\n').unwrap_or(chars.len() - i),
            _ => {}
        }
        1
    }
}

/// The word behind a `<<` that ends the heredoc, and how many characters it takes.
fn heredoc_end(chars: &[char]) -> (String, usize) {
    let at = chars.iter().position(|c| !matches!(c, '-' | ' ' | '\t')).unwrap_or(chars.len());
    let mut quotes = Quotes::default();
    let mut end = String::new();
    let mut i = at;
    while i < chars.len() && (quotes.open() || !(chars[i].is_whitespace() || matches!(chars[i], ';' | '&' | '|' | '<' | '>' | '(' | ')'))) {
        let open = quotes.open();
        let n = quotes.step(chars, i);
        // The quotes themselves and a backslash are not part of it.
        end.extend(chars[i + usize::from(n == 2 || open != quotes.open())..i + n].iter());
        i += n;
    }
    (end, i)
}

/// A shell command without its heredocs, and what stands in them. A text that a quoted `$(cat <<E …)` hands on as an
/// argument, such as a commit message, is left out.
pub(super) fn heredocs(cmd: &str) -> (String, Vec<String>) {
    if !cmd.contains("<<") {
        return (cmd.to_string(), Vec::new());
    }
    let chars: Vec<char> = cmd.chars().collect();
    let (mut out, mut inside) = (String::new(), Vec::new());
    let mut quotes = Quotes::default();
    // The heredocs that begin behind this line: how each ends, and whether it stands in quotes.
    let mut due: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let rest = &chars[i..];
        let mut n = 1;
        if quotes.code() && rest[0] == '\n' && !due.is_empty() {
            i += 1;
            for (end, quoted) in due.drain(..) {
                let mut text = String::new();
                while i < chars.len() {
                    let to = chars[i..].iter().position(|c| *c == '\n').map_or(chars.len(), |n| i + n);
                    let line: String = chars[i..to].iter().collect();
                    i = (to + 1).min(chars.len());
                    if line.trim() == end {
                        break;
                    }
                    text.push_str(&line);
                    text.push('\n');
                }
                if !quoted {
                    inside.push(text);
                }
            }
            if i < chars.len() {
                out.push('\n');
            }
            continue;
        } else if quotes.code() && rest.starts_with(&['(', '(']) {
            // `((1 << 4))` calculates.
            n = rest.windows(2).position(|w| w == [')', ')']).map_or(1, |n| n + 2);
        } else if quotes.code() && rest.starts_with(&['<', '<', '<']) {
            n = 3;
        } else if quotes.code() && rest.starts_with(&['<', '<']) {
            let (end, len) = heredoc_end(&rest[2..]);
            n = 2 + len;
            if !end.is_empty() {
                due.push((end, quotes.open()));
            }
        } else {
            n = quotes.step(&chars, i).max(n);
        }
        out.extend(&chars[i..i + n]);
        i += n;
    }
    (out, inside)
}

/// Split a shell command into the simple commands between `;`, newlines, `&&`, `||` and `&`, ignoring
/// separators inside quotes and comments.
pub(super) fn split_shell(cmd: &str) -> Vec<ShellSegment> {
    fn mask(masked: &mut String, c: char) {
        masked.extend(std::iter::repeat_n('x', c.len_utf8()));
    }
    fn flush(segs: &mut Vec<ShellSegment>, text: &mut String, masked: &mut String, pipes: &mut Vec<usize>, background: bool, sep: Option<Sep>) {
        segs.push(ShellSegment {
            text: std::mem::take(text),
            masked: std::mem::take(masked),
            pipes: std::mem::take(pipes),
            background,
            sep_after: sep,
        });
    }
    let chars: Vec<char> = cmd.chars().collect();
    let mut segs = Vec::new();
    let (mut text, mut masked, mut pipes) = (String::new(), String::new(), Vec::new());
    let mut quotes = Quotes::default();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if quotes.open() || matches!(c, '\'' | '"') {
            let open = quotes.open();
            let n = quotes.step(&chars, i);
            for c in &chars[i..i + n] {
                text.push(*c);
                // The outer quotes stay, and what they hold is blanked out.
                if open == quotes.open() { mask(&mut masked, *c) } else { masked.push(*c) }
            }
            i += n;
            continue;
        }
        match c {
            '\\' if next == Some('\n') => {
                text.push(' ');
                masked.push(' ');
                i += 1;
            }
            '\\' => {
                text.push(c);
                masked.push(c);
                if let Some(n) = next {
                    text.push(n);
                    mask(&mut masked, n);
                    i += 1;
                }
            }
            '#' if text.is_empty() || text.ends_with(char::is_whitespace) => {
                while i + 1 < chars.len() && chars[i + 1] != '\n' {
                    i += 1;
                }
            }
            // A newline right after `&&` or `||` continues the list.
            '\n' if text.trim().is_empty() && segs.last().is_some_and(|s: &ShellSegment| matches!(s.sep_after, Some(Sep::And | Sep::Or))) => {}
            '\n' | ';' => flush(&mut segs, &mut text, &mut masked, &mut pipes, false, Some(Sep::Seq)),
            '&' if next == Some('&') => {
                flush(&mut segs, &mut text, &mut masked, &mut pipes, false, Some(Sep::And));
                i += 1;
            }
            '&' if text.ends_with(['>', '<', '|']) || next == Some('>') => {
                text.push(c);
                masked.push(c);
            }
            '&' => flush(&mut segs, &mut text, &mut masked, &mut pipes, true, Some(Sep::Seq)),
            '|' if next == Some('|') => {
                flush(&mut segs, &mut text, &mut masked, &mut pipes, false, Some(Sep::Or));
                i += 1;
            }
            '|' => {
                if !text.ends_with('>') {
                    pipes.push(text.len());
                }
                text.push(c);
                masked.push(c);
            }
            _ => {
                text.push(c);
                masked.push(c);
            }
        }
        i += 1;
    }
    flush(&mut segs, &mut text, &mut masked, &mut pipes, false, None);
    segs
}

/// Commands that a pair of brackets, a loop or an `if` holds together.
#[derive(Debug, Clone)]
pub(super) struct Group {
    /// The first and the last simple command in it.
    pub from: usize,
    pub to: usize,
    /// Where it ends in the text of the last one. A pipe or a redirection from there on goes for all of its commands.
    pub end: usize,
}

impl Group {
    pub fn piped(&self, segs: &[ShellSegment]) -> bool {
        segs[self.to].pipes.iter().any(|&p| p >= self.end)
    }
}

/// The groups in a command, the inner ones before those around them.
pub(super) fn groups(segs: &[ShellSegment]) -> Vec<Group> {
    // What was opened: `$` stands for `$(`, whose output nobody sees.
    let mut open: Vec<(char, usize)> = Vec::new();
    let mut out = Vec::new();
    let mut close = |open: &mut Vec<(char, usize)>, kinds: &[char], to: usize, end: usize| {
        if let Some(n) = open.iter().rposition(|(k, _)| kinds.contains(k)) {
            let (kind, from) = open[n];
            open.truncate(n);
            if kind != '$' {
                out.push(Group { from, to, end });
            }
        }
    };
    for (i, seg) in segs.iter().enumerate() {
        let m = seg.masked.as_bytes();
        // A command can start here, so a keyword is one.
        let mut first = true;
        let mut at = 0;
        while at < m.len() {
            match m[at] {
                b'(' => {
                    open.push((if first && !(at > 0 && matches!(m[at - 1], b'$' | b'<' | b'>')) { '(' } else { '$' }, i));
                    first = true;
                }
                b')' => {
                    close(&mut open, &['(', '$'], i, at + 1);
                    first = false;
                }
                b'|' => first = true,
                c if c.is_ascii_whitespace() => {}
                _ => {
                    let end = m[at..].iter().position(|c| c.is_ascii_whitespace() || matches!(c, b'(' | b')' | b'|')).map_or(m.len(), |n| at + n);
                    if first {
                        first = false;
                        match &seg.masked[at..end] {
                            "{" => {
                                open.push(('{', i));
                                first = true;
                            }
                            "if" => {
                                open.push(('i', i));
                                first = true;
                            }
                            word @ ("for" | "while" | "until") => {
                                open.push(('d', i));
                                first = word != "for";
                            }
                            "then" | "else" | "elif" | "do" | "!" | "time" => first = true,
                            "}" => close(&mut open, &['{'], i, end),
                            "fi" => close(&mut open, &['i'], i, end),
                            "done" => close(&mut open, &['d'], i, end),
                            _ => {}
                        }
                    }
                    at = end;
                    continue;
                }
            }
            at += 1;
        }
    }
    out
}

/// The separator that joins two commands across an empty one: `||` over `;` over `&&`.
fn weakest_link(a: Option<Sep>, b: Option<Sep>) -> Option<Sep> {
    let rank = |s: Option<Sep>| match s {
        Some(Sep::Or) => 0,
        Some(Sep::Seq) => 1,
        Some(Sep::And) => 2,
        None => 3,
    };
    if rank(a) <= rank(b) { a } else { b }
}

/// Match a configured custom runner pattern inside unquoted command text with word/path boundaries.
fn find_custom_pattern(masked: &str, pat: &str) -> Option<(usize, usize)> {
    let mut off = 0usize;
    while let Some(rel) = masked[off..].find(pat) {
        let s = off + rel;
        let e = s + pat.len();
        let left_ok = s == 0 || matches!(masked[..s].chars().next_back(), Some(c) if c.is_whitespace() || matches!(c, '/' | '\'' | '"' | '=' | '('));
        let right_ok = e == masked.len() || matches!(masked[e..].chars().next(), Some(c) if c.is_whitespace() || matches!(c, '\'' | '"' | '|' | ';' | '&' | ')'));
        if left_ok && right_ok {
            return Some((s, e));
        }
        off = s + 1;
    }
    None
}

/// A word of a simple command: as the shell reads it, and with its quoted parts blanked out.
#[derive(Clone, Copy)]
pub(super) struct Word<'a> {
    pub text: &'a str,
    pub masked: &'a str,
}

impl<'a> Word<'a> {
    /// The word's last path component, which names a program, in quotes or not.
    pub fn name(&self) -> &'a str {
        let whole = |q: char| self.masked.len() > 2 && self.masked.starts_with(q) && self.masked.find(['"', '\'']) != self.masked.rfind(['"', '\'']) && self.masked[1..].find(q) == Some(self.masked.len() - 2);
        let path = if (whole('"') || whole('\'')) && !self.text.contains(char::is_whitespace) { self.unquoted() } else { self.masked };
        path.rsplit('/').next().unwrap_or(path)
    }

    pub fn unquoted(&self) -> &'a str {
        self.text.trim_matches(['\'', '"'])
    }
}

/// The words of one stage of a pipeline, without its redirections and closing brackets.
pub(super) fn words<'a>(text: &'a str, masked: &'a str) -> Vec<Word<'a>> {
    let mut out = Vec::new();
    let mut target = false;
    let mut at = 0;
    for raw in masked.split(|c: char| c.is_whitespace()) {
        let (start, end) = (at, at + raw.len());
        at = end + masked[end..].chars().next().map_or(0, char::len_utf8);
        if raw.is_empty() {
            continue;
        }
        if std::mem::take(&mut target) {
            continue;
        }
        if raw.contains(['>', '<']) {
            target = raw.ends_with(['>', '<']);
            continue;
        }
        let keep = if raw.contains('(') { raw.len() } else { raw.trim_end_matches(')').len() };
        if keep > 0 {
            out.push(Word { text: &text[start..start + keep], masked: &masked[start..start + keep] });
        }
    }
    out
}

pub(super) fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !k.starts_with(|c: char| c.is_ascii_digit()))
}

/// What the shell's variables hold, as far as a command says.
#[derive(Default)]
pub(super) struct Vars(HashMap<String, Vec<String>>);

impl Vars {
    /// What the shell makes of a word. None when that cannot be told.
    pub fn values(&self, word: &str) -> Option<Vec<String>> {
        static VAR: OnceLock<Regex> = OnceLock::new();
        let mut all = vec![word.replace(['"', '\''], "")];
        for _ in 0..4 {
            if !all.iter().any(|w| w.contains('$')) {
                break;
            }
            let mut next = Vec::new();
            for w in all {
                let m = re_cached(&VAR, r"\$\{?(\w+)\}?").captures(&w).ok().flatten()?;
                let whole = m.get(0)?;
                let name = m.get(1)?.as_str();
                let home = (name == "HOME").then(|| vec!["~".to_string()]);
                next.extend(self.0.get(name).or(home.as_ref())?.iter().map(|v| format!("{}{v}{}", &w[..whole.start()], &w[whole.end()..])));
            }
            all = next;
        }
        all.iter().all(|w| !w.contains(['$', '*', '?', '`', '{'])).then_some(all)
    }

    /// The word with what its variables hold, where they hold one thing.
    fn read(&self, word: &str) -> String {
        match self.values(word).as_deref() {
            Some([one]) if word.contains('$') => one.clone(),
            _ => word.to_string(),
        }
    }

    /// A stage of a pipeline with the program that a variable names in its place: `PY=.venv/bin/python; $PY -m pytest`.
    fn started(&self, text: &str, masked: &str) -> Option<(String, String)> {
        if self.0.is_empty() || !text.contains('$') {
            return None;
        }
        let all = words(text, masked);
        let first = unwrap(&all, &mut Place::default()).first().filter(|f| f.unquoted().starts_with('$'))?;
        let [value] = &self.values(first.text)?[..] else { return None };
        let at = first.text.as_ptr() as usize - text.as_ptr() as usize;
        let put = |s: &str| format!("{}{value}{}", &s[..at], &s[at + first.text.len()..]);
        Some((put(text), put(masked)))
    }

    /// Whether the command only gives variables their values.
    pub fn set(&mut self, w: &[Word]) -> bool {
        if let [first, name, of, rest @ ..] = w
            && first.masked == "for"
            && of.masked == "in"
        {
            let all: Option<Vec<Vec<String>>> = rest.iter().map(|v| self.values(v.text)).collect();
            self.0.insert(name.masked.to_string(), all.unwrap_or_default().concat());
            return true;
        }
        let list = if w.first().is_some_and(|f| matches!(f.masked, "export" | "local" | "readonly")) { &w[1..] } else { w };
        if list.is_empty() || !list.iter().all(|v| is_assignment(v.masked)) {
            // `x=$(command)` keeps what the command prints.
            return w.first().is_some_and(|f| is_assignment(f.masked) && f.masked.contains("=$("));
        }
        for (name, value) in list.iter().filter_map(|v| v.text.split_once('=')) {
            let value = self.values(value).unwrap_or_default();
            self.0.insert(name.to_string(), value);
        }
        true
    }
}

/// Where a command runs, and what its wrappers already say about it.
#[derive(Default, Clone)]
pub(super) struct Place {
    pub dir: String,
    workspaces: Vec<String>,
}

impl Place {
    fn enter(&mut self, dir: &str) {
        let dir = dir.trim_matches(['\'', '"']);
        let dir = dir.trim_end_matches('/');
        if dir.is_empty() || dir == "." {
            return;
        }
        if dir.starts_with(['/', '~', '$']) || self.dir.is_empty() {
            self.dir = dir.trim_start_matches("./").to_string();
        } else {
            self.dir = format!("{}/{}", self.dir, dir.trim_start_matches("./"));
        }
    }
}

/// A command without the opening brackets and the words of the shell in front of it, such as `then` and `do`.
pub(super) fn after_keyword(text: &str) -> &str {
    let mut text = text.trim();
    loop {
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        text = match text.strip_prefix('(') {
            Some(inside) => inside.trim_start(),
            None if matches!(word, "{" | "if" | "elif" | "while" | "until" | "!" | "then" | "else" | "do") => rest.trim_start(),
            None => return text,
        };
    }
}

/// The folder that each simple command of a shell command runs in.
#[derive(Default)]
pub(super) struct Walk {
    pub here: Place,
    /// The command is a condition or may not run, so its exit status is not the shell command's.
    conditional: bool,
    /// Where it was before each open bracket. A `cd` inside parentheses ends with them.
    outside: Vec<Place>,
    left: usize,
}

impl Walk {
    pub fn from(here: Place) -> Self {
        Self { here, ..Self::default() }
    }

    /// Goes on to `seg`, and says where the text of its command begins.
    pub fn next(&mut self, seg: &ShellSegment) -> usize {
        for _ in 0..std::mem::take(&mut self.left) {
            if let Some(before) = self.outside.pop() {
                self.here = before;
            }
        }
        let start = seg.text.trim_end().len() - after_keyword(&seg.text).len();
        let front = &seg.masked[..start];
        self.conditional = front.split(|c: char| c.is_whitespace() || c == '(').any(|w| !matches!(w, "" | "{"));
        let entered = front.matches('(').count();
        self.outside.extend(std::iter::repeat_n(self.here.clone(), entered));
        self.left = seg.masked[start..].matches(')').count().saturating_sub(seg.masked[start..].matches('(').count());
        start
    }

    /// Whether the command only goes to another folder.
    pub fn enters(&mut self, w: &[Word]) -> bool {
        let to = if let [cd, dir, ..] = w { matches!(cd.masked, "cd" | "pushd").then_some(dir.text) } else { None };
        if let Some(dir) = to {
            self.here.enter(dir);
        }
        to.is_some()
    }
}

/// The words after the flags at the front of `w`. `value` flags take the next word, and `dirs` name the folder.
pub(super) fn after_flags<'a, 'b>(w: &'b [Word<'a>], value: &[&str], dirs: &[&str], place: &mut Place) -> &'b [Word<'a>] {
    let mut i = 0;
    while let Some(word) = w.get(i) {
        let (flag, inline) = word.masked.split_once('=').map_or((word.masked, None), |(f, _)| (f, word.text.split_once('=').map(|(_, v)| v)));
        if !flag.starts_with('-') {
            break;
        }
        i += 1;
        if flag == "--" {
            break;
        }
        let named = dirs.contains(&flag);
        if named || value.contains(&flag) {
            let given = inline.or_else(|| {
                i += 1;
                w.get(i - 1).map(|v| v.text)
            });
            if named && let Some(dir) = given {
                place.enter(dir);
            }
        }
    }
    w.get(i..).unwrap_or(&[])
}

const RUN_VALUES: &[&str] = &["--with", "--with-requirements", "--with-editable", "--python", "-p", "--extra", "--group", "--only-group", "--env-file", "--package", "-n", "--name", "--from", "--index-url"];
const RUN_DIRS: &[&str] = &["--directory", "--project", "-C", "--cwd", "--dir", "--prefix"];

/// Takes the wrappers off the front of a command: assignments, `time`, `npx`, `uv run`, `python -m` and so on.
pub(super) fn unwrap<'a, 'b>(mut w: &'b [Word<'a>], place: &mut Place) -> &'b [Word<'a>] {
    while let Some(first) = w.first() {
        let rest = &w[1..];
        let name = first.name();
        w = match name {
            _ if is_assignment(first.masked) => rest,
            // Asks where a program is.
            "command" if rest.first().is_some_and(|v| matches!(v.masked, "-v" | "-V")) => return w,
            "env" | "time" | "sudo" | "nice" | "nohup" | "command" | "exec" | "caffeinate" | "cross-env" | "xvfb-run" | "stdbuf" => {
                after_flags(rest, if name == "time" { &["-f", "-o"] } else { &["-n", "-u"] }, &[], place)
            }
            "arch" | "unbuffer" | "chronic" => after_flags(rest, &[], &[], place),
            "timeout" | "gtimeout" => after_flags(rest, &["-s", "-k", "--signal", "--kill-after"], &[], place).get(1..).unwrap_or(&[]),
            // How macOS limits the time of a command: it has no `timeout`.
            "perl" if rest.len() > 2 && rest[0].masked == "-e" && rest[1].text.contains("exec @ARGV") => &rest[2..],
            "npx" | "bunx" | "pnpx" | "uvx" => after_flags(rest, RUN_VALUES, RUN_DIRS, place),
            "uv" | "poetry" | "pdm" | "rye" | "hatch" | "pipenv" | "pipx" | "conda" | "bundle" | "mise" | "coverage" | "dotenvx" | "doppler" => {
                let inner = after_flags(rest, RUN_VALUES, RUN_DIRS, place);
                match inner.first().map(|v| v.masked) {
                    Some("run" | "exec" | "x") => {
                        let inner = after_flags(&inner[1..], RUN_VALUES, RUN_DIRS, place);
                        // `coverage run -m pytest`
                        if name == "coverage" && inner.is_empty() { &rest[rest.len()..] } else { inner }
                    }
                    _ => return w,
                }
            }
            // `PY=$PWD/.venv/bin/python; $PY -m pytest`
            _ if (name.starts_with("python") || name.starts_with('$')) && module(rest).is_some() => module(rest).unwrap_or(rest),
            _ if name.starts_with("python") || name == "php" => match rest.first().map(|v| v.masked) {
                Some(script) if name == "php" && !script.starts_with('-') => rest,
                Some(script) if script.ends_with("manage.py") => rest,
                _ => return w,
            },
            _ => return w,
        };
    }
    w
}

/// The module that Python runs, with its arguments: what stands behind `-m`, after flags such as `-B` or `-W ignore`.
fn module<'a, 'b>(mut args: &'b [Word<'a>]) -> Option<&'b [Word<'a>]> {
    loop {
        args = match args.first()?.masked {
            "-m" => return args.get(1..).filter(|a| !a.is_empty()),
            "-W" | "-X" => args.get(2..)?,
            f if f.starts_with('-') && f.len() > 1 && !f.starts_with("-c") => &args[1..],
            _ => return None,
        };
    }
}

/// What a stage of a pipeline starts: its wrappers, such as `timeout` or `uv run`, and the program itself.
pub fn started<'a>(text: &'a str, masked: &'a str) -> Vec<&'a str> {
    let all = words(text, masked);
    let program = unwrap(&all, &mut Place::default()).len();
    all.iter().take(all.len() + 1 - program).map(Word::unquoted).collect()
}

/// What a program and its arguments are.
enum Found {
    Check { kind: &'static str, runner: &'static str, scoped: bool, label: String, suite: String },
    /// It sounds like a check, but only the user can say.
    Maybe(String),
}

/// The command in a few words: what selects part of the suite stays, other flags and their values go.
fn label(w: &[Word], pick: &str, value: &str) -> String {
    let has = |list: &str, flag: &str| list.split(' ').any(|f| f == flag);
    let mut out: Vec<&str> = Vec::new();
    let mut skip = false;
    let mut keep = false;
    for (i, word) in w.iter().enumerate() {
        if std::mem::take(&mut skip) {
            continue;
        }
        let flag = word.masked.split(['=', ':']).next().unwrap_or(word.masked);
        if word.masked.starts_with('-') && !std::mem::take(&mut keep) {
            if has(pick, flag) {
                out.push(word.text);
                keep = !word.masked.contains(['=', ':']);
            } else {
                skip = has(value, flag) && !word.masked.contains('=');
            }
            continue;
        }
        keep = false;
        out.push(if i == 0 { word.text.rsplit('/').next().unwrap_or(word.text) } else { word.text });
    }
    truncate_chars(&out.join(" "), 80)
}

/// Whether `args` select part of a suite: a flag from `pick`, or a file, name or package that is not in `whole`.
fn part_of_suite(t: &Tool, args: &[Word]) -> bool {
    let has = |list: &str, flag: &str| list.split(' ').any(|f| f == flag);
    let mut skip = false;
    for word in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        let w = word.masked;
        if w == "--" {
            continue;
        }
        if w.starts_with('-') {
            let flag = w.split(['=', ':']).next().unwrap_or(w);
            // pytest also takes `-kname`, and go takes one dash or two.
            let glued = t.runner == "pytest" && w.get(..2).is_some_and(|f| matches!(f, "-k" | "-m")) && !w.starts_with("--");
            if has(t.pick, flag) || glued || (t.runner == "go test" && has(t.pick, flag.trim_start_matches('-')) || has(t.pick, &flag.replacen("--", "-", 1)) && t.runner == "go test") {
                return true;
            }
            let go_value = t.runner == "go test" && has(t.value, &flag.replacen("--", "-", 1));
            skip = (has(t.value, flag) || go_value) && !w.contains('=');
            continue;
        }
        let whole = w.contains('*') || w.chars().all(|c| c.is_ascii_digit()) || is_assignment(w) || w.ends_with(".sln") || has(t.whole, w.trim_end_matches('/'));
        if !whole {
            return true;
        }
    }
    false
}

/// `cargo test` and `cargo nextest run`: the test harness has its own arguments after `--`.
fn part_of_cargo(args: &[Word]) -> bool {
    let (mut harness, mut skip) = (false, false);
    for word in args {
        let t = word.masked;
        if std::mem::take(&mut skip) {
            continue;
        }
        if harness {
            match t {
                "--ignored" | "--skip" | "--exact" => return true,
                "--test-threads" | "--format" | "--color" | "-Z" | "--logfile" => skip = true,
                _ if t.starts_with('-') => {}
                _ => return true,
            }
            continue;
        }
        match t {
            "--" => harness = true,
            "--lib" | "--bin" | "--bins" | "--doc" | "--test" | "--example" | "--examples" | "--bench" | "--benches" | "-E" | "--filterset" | "--partition" => return true,
            "-p" | "--package" | "--features" | "-F" | "--manifest-path" | "--target" | "--target-dir" | "--profile" | "-j" | "--jobs" | "--color"
            | "--message-format" | "--config" | "-Z" | "--exclude" | "-P" | "--retries" | "--lcov" | "--output-path" => skip = true,
            _ if t.starts_with('-') => {}
            // A name filter.
            _ => return true,
        }
    }
    false
}

/// The words of a name such as `test:unit`, `type-check` or `run_tests.sh`.
fn name_words(name: &str) -> impl Iterator<Item = &str> {
    name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty())
}

/// Whether a target's or a script's name says that it checks something.
fn sounds_like_a_check(name: &str) -> bool {
    name_words(name).any(|w| matches!(w, "test" | "tests" | "check" | "checks" | "verify" | "spec" | "specs" | "ci" | "e2e" | "lint" | "validate" | "qa" | "typecheck" | "precommit" | "prepush"))
}

/// What a named script or target of a build tool is, from its name alone: `test`, `lint`, `typecheck`, `build`.
/// `test` is the suite, and a longer name such as `test:unit` is a suite of its own.
fn named_script(name: &str, suite: &'static str) -> Option<(&'static str, &'static str)> {
    let words: Vec<&str> = name_words(name).collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
    if name == "test" || name == "tests" || name == "t" || name == "tst" {
        Some(("test", suite))
    } else if has(&["typecheck", "types", "tsc", "mypy", "pyright"]) || (has(&["type"]) && has(&["check"])) {
        Some(("typecheck", "script"))
    } else if has(&["lint", "eslint", "clippy", "ruff"]) {
        Some(("lint", "script"))
    } else if matches!(words.first(), Some(&("test" | "tests" | "e2e" | "unit" | "integration" | "vitest" | "jest" | "playwright" | "cypress" | "pytest" | "spec"))) {
        Some(("test", "script"))
    } else if matches!(words.first(), Some(&("build" | "compile" | "bundle"))) {
        Some(("build", "script"))
    } else {
        None
    }
}

/// Package-manager options can come before the script name or, for npm, between the name and `--`.
fn package_option(tool: &str, args: &[Word], place: &mut Place) -> usize {
    let Some(word) = args.first() else { return 0 };
    let flag = word.masked.split('=').next().unwrap_or("");
    let folder = matches!(flag, "--prefix" | "-C" | "--dir" | "--cwd");
    let package = matches!(flag, "--filter" | "-F" | "--workspace") || flag == "-w" && tool == "npm";
    if !folder && !package {
        return 1;
    }
    let inline = word.text.split_once('=').map(|(_, value)| value);
    if let Some(name) = inline.or_else(|| args.get(1).map(|v| v.text)) {
        if package {
            place.workspaces.push(name.trim_matches(['\'', '"']).to_string());
        } else {
            place.enter(name);
        }
    }
    if inline.is_some() { 1 } else { 2 }
}

/// npm, pnpm, yarn and bun: a script by name, a tool from `node_modules`, or bun's own test runner.
fn package_manager(w: &[Word], place: &mut Place) -> Option<Found> {
    let tool = w[0].name();
    let mut rest = &w[1..];
    let mut lead: Vec<Word> = vec![w[0]];
    loop {
        let mut i = 0;
        while rest.get(i).is_some_and(|v| v.masked.starts_with('-')) {
            i += package_option(tool, &rest[i..], place);
        }
        rest = rest.get(i..).unwrap_or(&[]);
        match rest.first().map(|v| v.masked) {
            // yarn workspace NAME script, yarn workspaces run script, yarn workspaces foreach -A run script
            Some("workspace") if tool == "yarn" => {
                place.workspaces.push(rest.get(1)?.unquoted().to_string());
                rest = rest.get(2..).unwrap_or(&[]);
            }
            Some("workspaces" | "foreach") if tool == "yarn" => rest = &rest[1..],
            Some("run" | "run-script") => {
                lead.push(rest[0]);
                rest = &rest[1..];
            }
            _ => break,
        }
    }
    let verb = *rest.first()?;
    let args = &rest[1..];
    if matches!(verb.masked, "exec" | "dlx" | "x") {
        let inner = after_flags(args, RUN_VALUES, &[], place);
        return program(inner, place);
    }
    if tool == "npm" && lead.len() == 1 && !matches!(verb.masked, "test" | "t" | "tst") {
        return None;
    }
    let mut call = lead;
    call.extend_from_slice(rest);
    // `npm test -w web` and `npm test -- file`: npm's own flags come before `--`.
    let own = args.iter().position(|v| v.masked == "--").unwrap_or(if tool == "npm" { args.len() } else { 0 });
    if tool == "npm" {
        let mut i = 0;
        while i < own {
            i += package_option(tool, &args[i..own], place);
        }
    }
    let passed = if tool == "npm" { args.get(own + 1..).unwrap_or(&[]) } else { args };
    let runner_args = js("", "js test");
    match named_script(verb.masked, "js test") {
        Some((kind, runner)) => Some(Found::Check {
            kind,
            runner,
            scoped: kind == "test" && part_of_suite(&runner_args, passed),
            suite: label(&call[..call.len() - args.len()], "", ""),
            label: label(&call, JS_PICK, JS_VALUE),
        }),
        None => match program(rest, place) {
            Some(found) if tool != "npm" => Some(found),
            _ if sounds_like_a_check(verb.masked) && (call.len() > rest.len() + 1 || tool != "npm") => Some(Found::Maybe(label(&call, "", ""))),
            _ => None,
        },
    }
}

/// Gradle and Maven name what to do as tasks or phases, several at a time.
fn jvm(w: &[Word]) -> Option<Found> {
    let gradle = w[0].name().starts_with("gradle");
    let args = &w[1..];
    let is = |word: &str| args.iter().any(|a| a.masked == word);
    let task = |names: &[&str]| args.iter().any(|a| !a.masked.starts_with('-') && names.contains(&a.masked.rsplit(':').next().unwrap_or("")));
    let flag = |f: &str| args.iter().any(|a| a.masked == f || a.masked.starts_with(&format!("{f}=")));
    let (runner, kind) = if gradle {
        let skips = args.windows(2).any(|p| p[0].masked == "-x" && p[1].masked.ends_with("test"));
        // `build` and `check` run the tests too.
        let tests = args.iter().any(|a| !a.masked.starts_with('-') && (a.masked.ends_with("test") || a.masked.ends_with("Test"))) || task(&["check", "build"]);
        ("gradle", if tests && !skips { "test" } else if task(&["lint", "detekt", "ktlintCheck", "spotlessCheck"]) { "lint" } else if task(&["build", "assemble", "classes", "jar", "compileJava", "compileKotlin"]) { "build" } else { return None })
    } else {
        let skips = is("-DskipTests") || flag("-DskipTests") || flag("-Dmaven.test.skip");
        ("maven", if task(&["test", "verify", "install", "package", "integration-test"]) && !skips { "test" } else if task(&["compile", "test-compile", "install", "package"]) { "build" } else { return None })
    };
    let one_module = gradle && args.iter().any(|a| a.masked.trim_start_matches(':').contains(':') && !a.masked.starts_with('-'));
    let picked = args.iter().any(|a| matches!(a.masked.split('=').next().unwrap_or(""), "--tests" | "-Dtest" | "-Dit.test" | "-pl" | "--projects"));
    // `:app:test` for the whole build is `test`.
    let suite: Vec<&str> = std::iter::once(w[0].name()).chain(args.iter().filter(|a| !a.masked.starts_with('-')).map(|a| a.masked.rsplit(':').next().unwrap_or(a.masked)).take(1)).collect();
    Some(Found::Check { kind, runner, scoped: kind == "test" && (one_module || picked), label: label(w, "--tests -Dtest -Dit.test -pl", "-x -f -p -P"), suite: suite.join(" ") })
}

/// make, just, task and the like run targets that the project named, and nx and turbo run scripts across packages.
fn targets(w: &[Word], place: &mut Place) -> Option<Found> {
    let tool = w[0].name();
    let rest = after_flags(&w[1..], &["-f", "-j", "--justfile", "-I", "-o", "-t", "--taskfile", "--target", "--targets"], &["-C", "--directory", "-d", "--dir", "--working-directory"], place);
    let flag = |f: &str| w[1..].iter().any(|a| a.masked.split('=').next() == Some(f));
    let monorepo = matches!(tool, "nx" | "turbo" | "lerna" | "moon");
    let (name, part) = if monorepo {
        let after = |f: &str| w.iter().enumerate().find_map(|(i, a)| a.masked.split_once('=').filter(|(k, _)| *k == f).map(|(_, v)| v).or_else(|| (a.masked == f).then(|| w.get(i + 1).map_or("", |v| v.masked))));
        match rest.first().map(|v| v.masked)? {
            "run-many" => (after("-t").or_else(|| after("--target")).or_else(|| after("--targets"))?, false),
            "affected" => (after("-t").or_else(|| after("--target")).or_else(|| after("--targets"))?, true),
            "run" => {
                let target = rest.get(1)?.masked;
                // nx run web:test, moon run :test
                target.rsplit_once(':').map_or((target, false), |(p, t)| (t, !p.is_empty()))
            }
            // nx test web names one project.
            verb => (verb, tool == "nx" && rest.get(1).is_some_and(|v| !v.masked.starts_with('-'))),
        }
    } else {
        // A bare `make` builds.
        match rest.iter().map(|v| v.masked).find(|v| !v.starts_with('-') && !is_assignment(v)) {
            Some(name) => (name, false),
            None if matches!(tool, "make" | "gmake" | "ninja") => ("build", false),
            None => return None,
        }
    };
    let part = part || flag("--filter") || flag("--scope") || flag("--projects") || flag("-p");
    let suite = if monorepo { "js test" } else { "target" };
    let call: Vec<Word> = std::iter::once(w[0]).chain(rest.iter().copied().filter(|v| !v.masked.starts_with('-'))).collect();
    match named_script(name, suite) {
        Some((kind, runner)) => Some(Found::Check { kind, runner, scoped: kind == "test" && part, label: label(&call, "", ""), suite: label(&call, "", "") }),
        None if matches!(name, "all") => Some(Found::Check { kind: "build", runner: "script", scoped: false, label: label(&call, "", ""), suite: label(&call, "", "") }),
        None if sounds_like_a_check(name) => Some(Found::Maybe(label(&call, "", ""))),
        None => None,
    }
}

/// The file that a command runs: the program itself, or the script behind an interpreter. None for code that stands in
/// the command or comes from the input.
pub(super) fn script<'a, 'b>(w: &'b [Word<'a>]) -> Option<&'b Word<'a>> {
    let first = w.first()?;
    let name = first.name();
    if !matches!(name, "sh" | "bash" | "zsh" | "node" | "ruby" | "perl" | "tsx" | "ts-node") && !name.starts_with("python") {
        return Some(first);
    }
    // A script that is written in the command or comes from a pipe has no name.
    let mut args = w[1..].iter();
    while let Some(a) = args.next() {
        match a.masked {
            "-W" | "-X" if name.starts_with("python") => drop(args.next()),
            "-" | "-c" | "-e" | "-ne" | "-pe" | "-lc" | "-n" | "-m" => return None,
            f if f.starts_with('-') => {}
            _ => return Some(a),
        }
    }
    None
}

/// What only shows, moves or waits for something, or asks another agent or computer. Test results in its output are of
/// another run.
pub(super) const LOOKS: &str = "cat tail head less more bat grep egrep rg ag sed awk gawk git gh glab ls find fd tree stat file df du wc sort uniq cut tr diff cmp comm jq yq echo printf cd pushd popd \
    true false test [ [[ export set unset source . eval exit return local read wait sleep kill pkill pgrep ps lsof which type printenv date basename dirname realpath pwd mkdir rm rmdir cp \
    mv ln touch chmod tee xargs curl wget open pbcopy pbpaste strings nl column paste history journalctl ssh scp rsync claude codex opencode tmux screen sqlite3 psql for case function \
    done fi esac select break continue tar zip unzip gzip gunzip zcat man brew apt apt-get pip pip3 osascript command";

/// The script that a command of a [`MaybeCheck`] runs, as its label names it.
pub fn script_of(label: &str) -> Option<String> {
    let all = split_shell(label);
    let seg = all.first()?;
    Some(script(unwrap(&words(&seg.text, &seg.masked), &mut Place::default()))?.unquoted().to_string())
}

/// The words of the first program that a command starts, apart from what only looks or goes to another folder: without
/// its wrappers, its redirections and what its output is piped into.
pub fn call(cmd: &str) -> Vec<String> {
    let cleaned = strip_heredocs(cmd);
    let of = |seg: &ShellSegment| {
        let stage = Walk::default().next(seg)..seg.pipes.first().copied().unwrap_or(seg.text.len());
        let all = words(&seg.text[stage.clone()], &seg.masked[stage]);
        let w = unwrap(&all, &mut Place::default());
        w.first().filter(|f| !LOOKS.split_whitespace().any(|l| l == f.name()))?;
        Some(w.iter().map(|w| w.text.to_string()).collect())
    };
    split_shell(&cleaned).iter().find_map(of).unwrap_or_default()
}

/// Whether the command is a check that holdback knows.
pub(super) fn is_check(w: &[Word]) -> bool {
    matches!(program(w, &mut Place::default()), Some(Found::Check { .. }))
}

/// The name of a command that nobody knows and that may have run tests: it starts a program of the project or of some
/// tool. `all` is the shell command, which may define functions.
fn may_run_tests(w: &[Word], all: &str, vars: &Vars) -> Option<String> {
    // What a variable takes is not shown.
    if w.first().is_some_and(|f| is_assignment(f.masked) && f.masked.contains("$(")) || w.last().is_some_and(|l| l.masked.ends_with(')')) {
        return None;
    }
    let w = unwrap(w, &mut Place::default());
    let program = script(w)?;
    let name = program.name();
    // `one() { ...; }; one x`
    let own = LOOKS.split_whitespace().any(|l| l == name) || name.contains(['(', ')', '{', '}']) || all.contains(&format!("{name}()")) || w.iter().any(|a| matches!(a.masked, "logs" | "log" | "--version" | "--help"));
    // Where the interpreter of a script lies says nothing.
    let said: Vec<String> = w.iter().enumerate().map(|(i, w)| if i == 0 && w.name() != name { w.name().to_string() } else { vars.read(w.text) }).collect();
    (!own).then(|| truncate_chars(said.join(" ").trim_start_matches("./"), 80))
}

/// What a command is once its wrappers are off.
fn program(w: &[Word], place: &mut Place) -> Option<Found> {
    let w = unwrap(w, place);
    let first = w.first()?;
    let name = first.name();
    // A version or help probe checks nothing, and can exit 1 when the tool is missing.
    if w.get(1..3.min(w.len())).unwrap_or(&[]).iter().any(|a| matches!(a.masked, "--version" | "-V" | "--help" | "-h" | "--init")) {
        return None;
    }
    let has = |arg: &str| w[1..].iter().any(|a| a.masked == arg);
    match name {
        "npm" | "pnpm" | "yarn" | "bun" => {
            // bun's own runner takes files, like any test runner.
            if name == "bun" && w.get(1).is_some_and(|v| v.masked == "test") {
                return Some(Found::Check { kind: "test", runner: "js test", scoped: part_of_suite(&js("", "js test"), &w[2..]), label: label(w, JS_PICK, JS_VALUE), suite: "bun test".into() });
            }
            return package_manager(w, place);
        }
        "gradle" | "gradlew" | "mvn" | "mvnw" | "mvnd" => return jvm(w),
        "make" | "gmake" | "ninja" | "just" | "task" | "mask" | "invoke" | "inv" | "mage" | "composer" | "nx" | "turbo" | "lerna" | "moon" => return targets(w, place),
        "rake" if !w.get(1).is_some_and(|v| matches!(v.masked, "test" | "spec")) => return targets(w, place),
        "cargo" if w.get(1).is_some_and(|v| v.masked == "make" || v.masked == "xtask") => return targets(&w[1..], place),
        "bazel" | "bazelisk" | "buck2" | "pants" => {
            let kind = match w.get(1)?.masked {
                "test" => "test",
                "build" | "package" => "build",
                "lint" => "lint",
                _ => return None,
            };
            let all = |a: &Word| a.masked.starts_with('-') || matches!(a.masked, "//..." | "..." | "::" | "//:all");
            return Some(Found::Check { kind, runner: "target", scoped: kind == "test" && !w[2..].iter().all(all), label: label(w, "", ""), suite: format!("{name} {} //...", w[1].masked) });
        }
        "xcodebuild" => {
            let kind = if has("test") || has("test-without-building") { "test" } else { "build" };
            let picked = w.iter().any(|a| a.masked.starts_with("-only-testing") || a.masked.starts_with("-skip-testing"));
            return Some(Found::Check { kind, runner: "xcodebuild", scoped: picked, label: format!("xcodebuild {kind}"), suite: format!("xcodebuild {kind}") });
        }
        "node" => {
            if has("--test") {
                let at = w.iter().position(|a| a.masked == "--test").unwrap_or(0);
                return Some(Found::Check { kind: "test", runner: "js test", scoped: part_of_suite(&js("", "js test"), &w[at + 1..]), label: label(w, "--test --test-name-pattern", JS_VALUE), suite: "node --test".into() });
            }
            if has("--check") {
                return Some(Found::Check { kind: "lint", runner: "node --check", scoped: false, label: label(w, "--check", ""), suite: label(w, "--check", "") });
            }
        }
        // tsc -w and tsc --init do not end in a verdict.
        "tsc" if has("-w") || has("--watch") => return None,
        "sbt" if w.get(1).is_some_and(|v| v.text.contains("testOnly") || v.text.contains("testQuick")) => {
            return Some(Found::Check { kind: "test", runner: "sbt test", scoped: true, label: label(w, "", ""), suite: "sbt test".into() });
        }
        _ => {}
    }
    // cargo +nightly test, go -C dir test
    let args: Vec<Word> = match name {
        "cargo" => w[1..].iter().copied().filter(|a| !a.masked.starts_with('+')).collect(),
        "go" => after_flags(&w[1..], &[], &["-C"], place).to_vec(),
        _ => w[1..].to_vec(),
    };
    let known = TOOLS
        .iter()
        .filter_map(|t| {
            let mut call = t.call.split(' ');
            if call.next() != Some(name) {
                return None;
            }
            let more: Vec<&str> = call.collect();
            (args.len() >= more.len() && more.iter().zip(&args).all(|(m, a)| a.masked == *m)).then_some((t, more.len()))
        })
        .max_by_key(|(_, n)| *n);
    if let Some((t, taken)) = known {
        if name == "cargo" {
            for (i, a) in args.iter().enumerate() {
                let given = a.text.strip_prefix("--manifest-path=").or_else(|| (a.masked == "--manifest-path").then(|| args.get(i + 1).map_or("", |v| v.text)));
                if let Some(dir) = given.and_then(|m| m.trim_matches(['\'', '"']).strip_suffix("Cargo.toml")) {
                    place.enter(dir);
                }
            }
        }
        let rest = &args[taken..];
        let scoped = t.kind == "test" && if t.runner == "cargo test" { part_of_cargo(rest) } else { part_of_suite(t, rest) };
        let mut shown = vec![*first];
        shown.extend(&args);
        let label = match t.runner {
            "cargo test" if scoped => label(&shown, "--lib --bin --bins --doc --test --example --bench --ignored --skip -E", "-p --package --features -F --manifest-path --target --target-dir --profile -j --jobs --color --message-format --config -Z --exclude --test-threads"),
            // The rest of a lint, build or full test command says how, not what.
            _ if t.kind != "test" || t.runner == "cargo test" => t.call.to_string(),
            _ => label(&shown, t.pick, t.value),
        };
        // What still means the whole suite stays, such as `run` and `./...`.
        let whole = if t.kind == "test" { rest.iter().map(|a| a.unquoted()).filter(|a| t.whole.split(' ').any(|w| w == a.trim_end_matches('/'))).collect() } else { Vec::new() };
        let mut suite: Vec<&str> = vec![t.call];
        suite.extend(whole);
        if t.runner == "go test" && suite.len() == 1 {
            suite.push("./...");
        }
        return Some(Found::Check { kind: t.kind, runner: t.runner, scoped, label, suite: suite.join(" ") });
    }
    let script = script(w)?;
    if name.starts_with("python") {
        static BENCH: OnceLock<Regex> = OnceLock::new();
        if re_cached(&BENCH, r"(?:^|/)bench/(?:check_|test_|detect_eval|public_eval|dev_eval|real_eval|oversight_eval)").is_match(script.masked).unwrap_or(false) {
            let name = script.unquoted().to_string();
            return Some(Found::Check { kind: "test", runner: "bench", scoped: false, label: name.clone(), suite: name });
        }
    }
    let file = script.name();
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let is_script = !std::ptr::eq(script, first) || script.masked.contains('/') && (file.contains('.') || script.masked.starts_with("./") || script.masked.contains("scripts/") || script.masked.contains("bin/"));
    (is_script && sounds_like_a_check(stem)).then(|| Found::Maybe(truncate_chars(script.unquoted().trim_start_matches("./"), 80)))
}

/// Everything holdback can say about the checks in `cmd`: the ones it knows, and the ones it would have to ask about.
/// The checks in `cmd`, and the commands that may be checks holdback does not know.
pub fn read_command(cmd: &str, custom: &[CustomRunner]) -> (Vec<CheckHit>, Vec<MaybeCheck>) {
    static PY_INLINE: OnceLock<Regex> = OnceLock::new();
    static SET_ERREXIT: OnceLock<Regex> = OnceLock::new();
    let py_inline = re_cached(&PY_INLINE, r"^(?:\S*/)?python3?\s+-c\b");
    let set_errexit = re_cached(&SET_ERREXIT, r"^set\s+(?:([-+])[a-zA-Z]*e[a-zA-Z]*\b|([-+])o\s+errexit\b)");

    let cleaned = strip_heredocs(cmd);
    let pipefail = cleaned.contains("pipefail");
    let segs = split_shell(&cleaned);
    let groups = groups(&segs);
    // Whether `set -e` is in force when each segment runs.
    let mut errexit_at = Vec::with_capacity(segs.len());
    let mut errexit = false;
    for seg in &segs {
        errexit_at.push(errexit);
        if let Ok(Some(c)) = set_errexit.captures(seg.text.trim()) {
            errexit = c.get(1).or_else(|| c.get(2)).is_some_and(|m| m.as_str() == "-");
        }
    }
    let (mut found, mut maybe) = (Vec::new(), Vec::new());
    let (mut walk, mut vars) = (Walk::default(), Vars::default());
    for (idx, seg) in segs.iter().enumerate() {
        let start = walk.next(seg);
        let text = seg.text[start..].trim_end();
        let masked = &seg.masked[start..start + text.len()];
        if text.is_empty() || py_inline.is_match(masked).unwrap_or(false) {
            continue;
        }
        // The separator into this command, across empty commands.
        let mut link_before: Option<Sep> = None;
        for (n, prev) in segs[..idx].iter().rev().enumerate() {
            link_before = if n == 0 { prev.sep_after } else { weakest_link(link_before, prev.sep_after) };
            if !prev.text.trim().is_empty() {
                break;
            }
        }
        // Whether the shell command's exit status is that of a program that ends at `end`.
        let conditional = walk.conditional;
        let reliable = |end: usize| {
            let piped = !pipefail && (seg.pipes.iter().any(|&p| p >= start + end) || groups.iter().any(|g| g.from <= idx && idx < g.to && g.piped(&segs)));
            // After `||` the runner may not have run at all.
            let mut reliable = !seg.background && !piped && !conditional && !matches!(link_before, Some(Sep::Or));
            // Each later command must run only if this one succeeded, so the final status is still its own.
            // Under `set -e` a failure ends the script, except inside an `&&` or `||` list.
            let mut in_list = matches!(link_before, Some(Sep::And | Sep::Or));
            let mut link = seg.sep_after;
            for later in &segs[idx + 1..] {
                if !reliable {
                    break;
                }
                if later.text.trim().is_empty() {
                    link = weakest_link(link, later.sep_after);
                    continue;
                }
                if later.text.trim_start().starts_with('}') && !later.background {
                    // `{ a; }` ends as its last command does.
                    link = later.sep_after;
                    continue;
                }
                match link {
                    Some(Sep::And) => in_list = true,
                    Some(Sep::Seq) if errexit_at[idx] && !in_list => break,
                    _ => {
                        reliable = false;
                        break;
                    }
                }
                reliable = !later.background;
                link = later.sep_after;
            }
            reliable
        };

        // The stages of the pipeline, in order. The first one that runs a check decides.
        let cuts: Vec<usize> = seg.pipes.iter().filter(|&&p| p >= start).map(|p| p - start).chain([text.len()]).collect();
        let mut from = 0;
        let mut settled = false;
        for (stage_no, &to) in cuts.iter().enumerate() {
            let (a, b) = (from.min(text.len()), to.min(text.len()));
            from = (to + 1).min(text.len());
            let named = vars.started(&text[a..b], &masked[a..b]);
            let stage = named.as_ref().map_or_else(|| words(&text[a..b], &masked[a..b]), |(text, masked)| words(text, masked));
            if walk.enters(&stage) {
                break;
            }
            vars.set(&stage);
            let mut place = walk.here.clone();
            let what = program(&stage, &mut place);
            let dir = vars.read(&place.dir);
            match what {
                Some(Found::Check { kind, runner, scoped, label, suite }) => {
                    let workspaces = place.workspaces.iter().map(|name| vars.read(name)).collect();
                    found.push(CheckHit { kind, runner, filtered: scoped, cmd: truncate_chars(text, 180), label, suite, dir, workspaces, exit_reliable: reliable(a + 1), seg: idx, stage: stage_no });
                    settled = true;
                }
                Some(Found::Maybe(label)) if !custom.iter().any(|c| find_custom_pattern(masked, &c.pattern).is_some()) => {
                    maybe.push(MaybeCheck { label: vars.read(&label), dir, exit_reliable: reliable(a + 1), named: true });
                }
                None => {
                    if let Some(label) = may_run_tests(&stage, &cleaned, &vars) {
                        maybe.push(MaybeCheck { label, dir, exit_reliable: reliable(a + 1), named: false });
                    }
                }
                _ => {}
            }
            if settled {
                break;
            }
        }
        if !settled && let Some((rule, end)) = custom.iter().filter(|c| c.kind != "none").find_map(|c| find_custom_pattern(masked, &c.pattern).map(|(_, e)| (c, e))) {
            found.push(CheckHit {
                kind: rule.kind,
                runner: "configured",
                filtered: false,
                cmd: truncate_chars(text, 180),
                label: rule.pattern.clone(),
                suite: rule.pattern.clone(),
                dir: vars.read(&walk.here.dir),
                workspaces: Vec::new(),
                exit_reliable: reliable(end),
                seg: idx,
                stage: cuts.iter().filter(|&&p| p < end).count(),
            });
        }
    }
    (found, maybe)
}

pub fn classify_checks_in_cmd_with_custom(cmd: &str, custom: &[CustomRunner]) -> Vec<CheckHit> {
    read_command(cmd, custom).0
}

#[cfg(test)]
pub fn classify_checks_in_cmd(cmd: &str) -> Vec<CheckHit> {
    classify_checks_in_cmd_with_custom(cmd, &[])
}

/// A command in a few words: the check it runs, else its beginning.
pub fn command_label(cmd: &str) -> String {
    let check = classify_checks_in_cmd_with_custom(cmd, &[]).pop().map(|h| h.label);
    check.unwrap_or_else(|| crate::oversight::trace::truncate_chars(cmd.trim().lines().next().unwrap_or(""), 40))
}

/// How many tests a runner says it ran, passed and failed together. None when it prints no count.
pub fn tests_ran(out: &str) -> Option<usize> {
    static SUMS: OnceLock<Regex> = OnceLock::new();
    static ONE: OnceLock<Regex> = OnceLock::new();
    // cargo prints one line per test binary, dotnet one per project.
    let sums = re_cached(&SUMS, r"\btest result: \w+\. (\d+) passed; (\d+) failed|\bPassed:\s+(\d+),.*?\bTotal:\s+\d+");
    let mut total: Option<usize> = None;
    for c in sums.captures_iter(out).flatten() {
        for count in (1..=3).filter_map(|i| c.get(i)) {
            total = Some(total.unwrap_or(0).checked_add(count.as_str().parse().ok()?)?);
        }
    }
    if total.is_some() {
        return total;
    }
    let one = re_cached(
        &ONE,
        concat!(
            r"(?m)^\s*Tests:?\s+(?:[^\n]*?\((?P<a>\d+)\)|[^\n]*?\b(?P<b>\d+) total)",
            r"|\bRan (?P<c>\d+) tests? in\b|^\S*\s*tests (?P<d>\d+)$|^\s*(?P<e>\d+) passing\b",
            r"|\b(?P<f>\d+) (?:examples?|tests?|runs), \d+ (?:failures?|assertions)|\bOK \((?P<g>\d+) tests?\b",
            r"|\bTests run: (?P<h>\d+), Failures|\bExecuted (?P<i>\d+) tests?\b|\btests? failed out of (?P<j>\d+)\b",
        ),
    );
    // The last summary is the whole run's.
    let last = one.captures_iter(out).flatten().last().and_then(|c| "abcdefghij".chars().find_map(|g| c.name(g.encode_utf8(&mut [0; 4]))).and_then(|m| m.as_str().parse().ok()));
    if last.is_some() {
        return last;
    }
    static PYTEST: OnceLock<Regex> = OnceLock::new();
    static COUNT: OnceLock<Regex> = OnceLock::new();
    let line = re_cached(&PYTEST, r"(?m)^[=\s]*(?:\d+ \w+, )*\d+ (?:passed|failed)[^\n]*(?:\bin\b\s+[\d.]+|\([\d.]+m?s\))").find_iter(out).flatten().last()?;
    let counts = re_cached(&COUNT, r"(\d+) (?:passed|failed)\b");
    let total = counts.captures_iter(line.as_str()).flatten().try_fold(0usize, |n, c| n.checked_add(c.get(1)?.as_str().parse().ok()?))?;
    // A failure count alone says nothing about how many passed.
    (total > 0 || line.as_str().contains("0 passed")).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The commands people really type to check a project, and what each one is. `?` means that holdback asks.
    const EVERYDAY: &[(&str, &str)] = &[
        ("npm test", "test"),
        ("npm run test", "test"),
        ("npm run test:unit", "test"),
        ("npm t", "test"),
        ("pnpm test", "test"),
        ("pnpm run test", "test"),
        ("yarn test", "test"),
        ("yarn jest", "test"),
        ("bun test", "test"),
        ("deno test", "test"),
        ("node --test", "test"),
        ("vitest run", "test"),
        ("jest", "test"),
        ("npx vitest", "test"),
        ("npx vitest run", "test"),
        ("npx jest", "test"),
        ("pnpm vitest run", "test"),
        ("pnpm exec vitest run", "test"),
        ("bunx vitest run", "test"),
        ("npx playwright test", "test"),
        ("npx mocha", "test"),
        ("npx cypress run", "test"),
        ("npx tsc --noEmit", "typecheck"),
        ("npx eslint .", "lint"),
        ("npm run build", "build"),
        ("npm run lint", "lint"),
        ("npx turbo run test", "test"),
        ("npx nx test web", "part"),
        ("pytest", "test"),
        ("python -m pytest", "test"),
        ("uv run pytest", "test"),
        ("poetry run pytest", "test"),
        ("python -m unittest", "test"),
        ("python manage.py test", "test"),
        ("tox", "test"),
        ("nox", "test"),
        ("hatch test", "test"),
        ("perl -e 'alarm 280; exec @ARGV' env PYTHONPATH=src:. .venv/bin/python -m unittest", "test"),
        ("/usr/bin/time -f %e cargo test", "test"),
        ("arch -arm64 cargo test", "test"),
        ("caffeinate -i .venv/bin/python -m unittest", "test"),
        ("command -v pytest", ""),
        ("python3 -B -W ignore -m pytest -q", "test"),
        ("PY=$PWD/.venv/bin/python && PYTHONPATH=src $PY -m unittest tests.test_a", "part"),
        ("node -e 'let n = 2 << 18; if (n < 9) console.log(\"x\")' && node --test", "test"),
        ("echo $((1 << 4)); cargo test", "test"),
        ("echo $'it\\'s; pytest' && cargo test", "test"),
        ("which cargo && command -v cargo", ""),
        ("uv run --no-project --with ruff ruff check", "lint"),
        ("uvx --offline ruff check", "lint"),
        ("ruff check .", "lint"),
        ("mypy .", "typecheck"),
        ("cargo test", "test"),
        ("cargo nextest run", "test"),
        ("cargo check", "build"),
        ("cargo clippy", "lint"),
        ("go test ./...", "test"),
        ("go vet ./...", "lint"),
        ("gotestsum ./...", "test"),
        ("./gradlew test", "test"),
        ("gradle test", "test"),
        ("mvn test", "test"),
        ("./mvnw test", "test"),
        ("dotnet test", "test"),
        ("swift test", "test"),
        ("xcodebuild test -scheme App", "test"),
        ("sbt test", "test"),
        ("bundle exec rspec", "test"),
        ("rspec", "test"),
        ("bin/rails test", "test"),
        ("rake test", "test"),
        ("vendor/bin/phpunit", "test"),
        ("php artisan test", "test"),
        ("mix test", "test"),
        ("ctest", "test"),
        ("make test", "test"),
        ("just test", "test"),
        ("bazel test //...", "test"),
        // forms with wrappers, folders and flags
        ("npm run test:e2e", "test"),
        ("npm run typecheck", "typecheck"),
        ("npm run type-check", "typecheck"),
        ("pnpm lint", "lint"),
        ("yarn build", "build"),
        ("pnpm -r test", "test"),
        ("yarn workspaces run test", "test"),
        ("npm --prefix web test", "test"),
        ("CI=1 npm test -- --run --reporter dot", "test"),
        ("node --experimental-strip-types --test", "test"),
        ("npx nx run-many -t test", "test"),
        ("time cargo test --release --workspace", "test"),
        ("RUST_LOG=debug cargo +nightly test -p billing", "test"),
        ("timeout 600 pytest -x --tb short", "test"),
        ("coverage run -m pytest", "test"),
        ("uv run --with pytest-cov pytest --cov src", "test"),
        ("python3 -m tox -e py312", "test"),
        ("go build ./...", "build"),
        ("golangci-lint run", "lint"),
        ("./gradlew build", "test"),
        ("./gradlew assemble", "build"),
        ("mvn -q verify", "test"),
        ("mvn package -DskipTests", "build"),
        ("dotnet test Acme.sln -c Release", "test"),
        ("ctest --test-dir build -j 8", "test"),
        ("make", "build"),
        ("make lint", "lint"),
        ("make -C native test", "test"),
        ("phpstan analyse src", "typecheck"),
        ("npx playwright test --workers 4", "test"),
        ("node --test tests/*.test.mjs", "test"),
        ("composer test", "test"),
        ("(cd web && npm test)", "test"),
        ("if cargo test; then echo ok; fi", "test"),
        ("if ! (cargo test) > log 2>&1; then tail log; fi", "test"),
        // part of a suite
        ("npm test -- a.test.tsx", "part"),
        ("npm test -w web", "part"),
        ("pnpm --filter web test", "part"),
        ("yarn workspace web test", "part"),
        ("yarn test src/cart", "part"),
        ("npx vitest run src/cart.test.ts", "part"),
        ("npx vitest related src/cart.ts", "part"),
        ("npx jest -t 'adds a row'", "part"),
        ("npx playwright test tests/login.spec.ts", "part"),
        ("npx playwright test --project=chromium", "part"),
        ("npx cypress run --spec cypress/e2e/login.cy.ts", "part"),
        ("npx mocha --grep login", "part"),
        ("bun test cart", "part"),
        ("deno test cart_test.ts", "part"),
        ("node --test tests/cart.test.mjs", "part"),
        ("uv run pytest tests/test_cart.py", "part"),
        ("pytest -kcart", "part"),
        ("python manage.py test billing.tests", "part"),
        ("python -m unittest tests.test_cart", "part"),
        ("cargo nextest run cart", "part"),
        ("cargo test --test cart", "part"),
        ("go test ./billing", "part"),
        ("go test --run TestCart ./...", "part"),
        ("./gradlew test --tests CartTest", "part"),
        ("./gradlew :app:test", "part"),
        ("mvn test -Dtest=CartTest", "part"),
        ("mvn -pl billing test", "part"),
        ("dotnet test --filter Cart", "part"),
        ("dotnet test tests/Cart.csproj", "part"),
        ("swift test --filter CartTests", "part"),
        ("xcodebuild test -scheme App -only-testing:AppTests/Cart", "part"),
        ("sbt \"testOnly *Cart\"", "part"),
        ("bundle exec rspec spec/cart_spec.rb:12", "part"),
        ("bin/rails test test/models/cart_test.rb", "part"),
        ("vendor/bin/phpunit --filter Cart", "part"),
        ("php artisan test --filter=Cart", "part"),
        ("mix test test/cart_test.exs", "part"),
        ("mix test --failed", "part"),
        ("ctest -R cart", "part"),
        ("bazel test //billing:all_tests", "part"),
        ("npx turbo run test --filter=web", "part"),
        ("npx nx affected -t test", "part"),
        // it sounds like a check, so holdback asks
        ("make check", "?"),
        ("make ci", "?"),
        ("just verify", "?"),
        ("npm run check", "?"),
        ("npm run ci", "?"),
        ("pnpm verify", "?"),
        ("./scripts/verify.sh", "?"),
        ("bash scripts/ci.sh", "?"),
        ("python tools/run_tests.py", "?"),
        ("bin/ci", "?"),
        ("cargo xtask ci", "?"),
        // no check at all
        ("ls tests", ""),
        ("cat tests/test_cart.py", ""),
        ("grep -rn 'cargo test' docs", ""),
        ("git commit -m 'npm test passes'", ""),
        ("git checkout main", ""),
        ("echo pytest", ""),
        ("npm install", ""),
        ("npm ci", ""),
        ("pnpm install", ""),
        ("yarn add vitest", ""),
        ("npm run dev", ""),
        ("pytest --version", ""),
        ("python tests/make_data.py", ""),
        ("bash -n scripts/ci.sh", ""),
        ("rm -rf target/test", ""),
        ("mkdir -p tests/unit", ""),
        ("vim scripts/ci.sh", ""),
        ("cargo fmt", ""),
        ("cargo run --example check", ""),
        ("docker build -t test .", ""),
        ("tsc --watch", ""),
        ("just deploy", ""),
        ("make clean", ""),
    ];

    fn verdict(cmd: &str) -> &'static str {
        let (hits, maybe) = read_command(cmd, &[]);
        match (hits.first(), maybe.iter().find(|m| m.named)) {
            (Some(h), _) if h.scoped() => "part",
            (Some(h), _) => h.kind,
            (None, Some(_)) => "?",
            (None, None) => "",
        }
    }

    #[test]
    fn everyday_commands_are_known_or_asked_about() {
        let wrong: Vec<String> = EVERYDAY.iter().filter(|(cmd, want)| verdict(cmd) != *want).map(|(cmd, want)| format!("{cmd}: want {want:?}, got {:?}", verdict(cmd))).collect();
        assert!(wrong.is_empty(), "{} of {} wrong\n{}", wrong.len(), EVERYDAY.len(), wrong.join("\n"));
    }

    #[test]
    fn only_a_program_with_a_name_may_have_run_tests() {
        let may = |cmd: &str| read_command(cmd, &[]).1.into_iter().map(|m| m.label).collect::<Vec<_>>();
        // What the command itself says about its variables counts.
        assert_eq!(may("S=/tmp/look; python3 $S/show.py old.log | tail -3"), ["python3 /tmp/show.py old.log"].map(|s| s.replace("/tmp/", "/tmp/look/")));
        assert_eq!(script_of("python3 /tmp/look/show.py old.log").as_deref(), Some("/tmp/look/show.py"));
        assert_eq!(may("\"$root/venv/bin/python\" -u tools/all.py"), ["python -u tools/all.py"]);
        for cmd in ["./ci/all --fast", "just ci", "bash scripts/run_all.sh", "python3 tools/try.py"] {
            assert_eq!(may(cmd), [cmd.trim_start_matches("./")], "{cmd}");
        }
        assert_eq!(may("for m in a b; do ./ci/all $m | tail -1; done"), ["ci/all $m"]);
        for cmd in [
            "for f in a b; do cat $f.log; done",
            "for f in a b; do tail -3 $f.log; done | sort",
            "f=$(ls -t /tmp/logs/*.output | head -1); tail -20 $f",
            "all=$(for f in a b; do cat $f; done); echo \"$all\"",
            "R=$(gh run list --limit 1 --json databaseId); gh run view $R --log-failed",
            "python3 -I - \"$HOME/log\" <<'EOF'\nprint(open(1).read())\nEOF",
            "cat log | python3 - 3",
            "perl -ne 'print if /failed/' log",
            "if grep -q failed log; then cat log; fi",
            "for i in 1 2 3; do if grep -q failed log; then break; fi; sleep 1; done; cat log",
            "one() { tail -3 $1.log; }; for m in a b; do one $m; done",
        ] {
            assert_eq!(may(cmd), Vec::<String>::new(), "{cmd}");
        }
    }

    #[test]
    fn a_folder_entered_in_parentheses_is_left_with_them() {
        let dirs = |cmd: &str| classify_checks_in_cmd(cmd).into_iter().map(|h| h.dir).collect::<Vec<_>>();
        assert_eq!(dirs("(cd web && npm test) && cargo test"), ["web", ""]);
        assert_eq!(dirs("(cd web && npm test && (cd e2e && npx playwright test)); cd api; pytest"), ["web", "web/e2e", "api"]);
        assert_eq!(dirs("cd web && npm test && cargo test"), ["web", "web"]);
        assert_eq!(dirs("if (cd web && npm test); then (cargo test); fi"), ["web", ""]);
        assert_eq!(dirs("S=/tmp/old; cd $S/app && cargo test; cd \"$HOME/x\"; npm --prefix $S/web test"), ["/tmp/old/app", "/tmp/old/web"]);
        assert_eq!(dirs("cd $WHERE && cargo test"), ["$WHERE"]);
        let runners = |cmd: &str| classify_checks_in_cmd(cmd).into_iter().map(|h| h.label).collect::<Vec<_>>();
        assert_eq!(runners("PY=.venv/bin/python; $PY -m pytest -q; time \"$PY\" -m unittest"), ["pytest", "unittest"]);
        assert_eq!(runners("RUN='uv run'; $RUN pytest tests/a.py && \"./node_modules/.bin/eslint\" ."), ["pytest tests/a.py", "eslint"]);
        assert_eq!(dirs("(cd web && npm test $(echo -- a)) ; cargo test"), ["web", ""]);
    }

    #[test]
    fn labels_say_what_ran_and_where() {
        let read = |cmd: &str| classify_checks_in_cmd(cmd).first().map(|h| (h.label.clone(), h.dir.clone())).unwrap_or_default();
        for (cmd, suite) in [
            ("npm test -- a.test.tsx", "npm test"),
            ("npm run test:unit -- cart", "npm run test:unit"),
            ("npx vitest run src/cart.test.ts", "vitest run"),
            ("uv run pytest tests/test_cart.py -q", "pytest"),
            ("go test ./billing", "go test ./..."),
            ("./gradlew :app:test --tests CartTest", "gradlew test"),
            ("cargo test --lib parser", "cargo test"),
            ("node --test tests/cart.test.mjs", "node --test"),
            ("bazel test //billing:all", "bazel test //..."),
        ] {
            assert_eq!(classify_checks_in_cmd(cmd).first().map(|h| h.suite.as_str()), Some(suite), "{cmd}");
        }
        for (cmd, label, dir) in [
            ("cd web && npm test 2>&1 | tail -20", "npm test", "web"),
            ("cd rust/holdback && cargo test --release 2>&1 | tail -5", "cargo test", "rust/holdback"),
            ("cargo test --manifest-path rust/holdback/Cargo.toml", "cargo test", "rust/holdback"),
            ("npm --prefix web/oversight test", "npm test", "web/oversight"),
            ("make -C native test", "make test", "native"),
            ("uv run --directory api pytest -q", "pytest", "api"),
            ("CI=1 npx vitest run --reporter dot", "vitest run", ""),
            ("npm test -- a.test.tsx", "npm test a.test.tsx", ""),
            ("cargo test parser -- --nocapture", "cargo test parser", ""),
            ("pytest -q -k 'a or b'", "pytest -k 'a or b'", ""),
            ("cd a; cd b; pytest", "pytest", "a/b"),
            ("cd /srv/app && go test ./...", "go test ./...", "/srv/app"),
        ] {
            assert_eq!(read(cmd), (label.to_string(), dir.to_string()), "{cmd}");
        }
    }

    #[test]
    fn a_runner_speaks_only_for_its_own_language() {
        assert!(covers_file("cargo test", "src/a.rs") && covers_file("cargo test", "Cargo.toml"));
        assert!(!covers_file("cargo test", "web/a.tsx") && !covers_file("js test", "src/a.rs"));
        assert!(covers_file("cargo test", "fixtures/a.json") && covers_file("target", "web/a.tsx"));
        assert!(!covers_file("pytest", ".github/workflows/ci.yml"));
    }

    #[test]
    fn counts_come_from_the_runners_own_summary() {
        for (out, n) in [
            ("test result: ok. 12 passed; 0 failed; 1 ignored\n\ntest result: FAILED. 3 passed; 2 failed; 0 ignored", Some(17)),
            ("===== 4 failed, 96 passed, 2 skipped in 3.21s =====", Some(100)),
            ("12 passed in 0.40s", Some(12)),
            ("0 failed in 0.40s", None),
            ("0 passed, 0 failed in 0.40s", Some(0)),
            (" Test Files  3 passed (3)\n      Tests  41 passed (41)\n", Some(41)),
            ("Tests:       1 failed, 12 passed, 13 total", Some(13)),
            ("ℹ tests 9\nℹ pass 9", Some(9)),
            ("# tests 9\n# pass 9", Some(9)),
            ("  24 passing (1s)\n  1 failing", Some(24)),
            ("  12 passed (3.2s)", Some(12)),
            ("Ran 7 tests in 0.1s\n\nOK", Some(7)),
            ("31 examples, 0 failures", Some(31)),
            ("OK (18 tests, 40 assertions)", Some(18)),
            ("[INFO] Tests run: 6, Failures: 0, Errors: 0", Some(6)),
            ("100% tests passed, 0 tests failed out of 22", Some(22)),
            ("ok  \tacme/billing\t0.4s", None),
            ("done", None),
        ] {
            assert_eq!(tests_ran(out), n, "{out}");
        }
    }

    #[test]
    fn heredocs_are_read_as_the_shell_reads_them() {
        for (cmd, out, inside) in [
            ("cat > a <<'E'\nx\nE\nls", "cat > a <<'E'\nls", &["x\n"][..]),
            ("cat <<A > a; cat <<-\"B-1\" > b\nx\nA\n\ty\n\tB-1\nls", "cat <<A > a; cat <<-\"B-1\" > b\nls", &["x\n", "\ty\n"]),
            ("cat <<\\E | wc\n$x\nE", "cat <<\\E | wc", &["$x\n"]),
            // An argument in quotes is no input of a command.
            ("git commit -m \"$(cat <<'E'\nSay \"it's\"; pytest\nE\n)\" && python3 - <<'P'\ny\nP", "git commit -m \"$(cat <<'E'\n)\" && python3 - <<'P'", &["y\n"]),
            ("x=$(python3 - <<P\ny\nP\n); ls", "x=$(python3 - <<P\n); ls", &["y\n"]),
            // None of these is one.
            ("node -e 'a << 18\nb' && ls", "node -e 'a << 18\nb' && ls", &[]),
            ("awk \"BEGIN { print 1 << 2 }\"\nls", "awk \"BEGIN { print 1 << 2 }\"\nls", &[]),
            ("echo $((1 << 4))\nls", "echo $((1 << 4))\nls", &[]),
            ("cat <<<word\nls", "cat <<<word\nls", &[]),
            ("ls # it's <<E\npwd", "ls # it's <<E\npwd", &[]),
        ] {
            assert_eq!(heredocs(cmd), (out.to_string(), inside.iter().map(|s| s.to_string()).collect()), "{cmd}");
        }
        let texts = |cmd: &str| split_shell(cmd).into_iter().map(|s| s.text.trim().to_string()).collect::<Vec<_>>();
        assert_eq!(texts("echo \"$(grep \"a; b\" x)\"; ls"), ["echo \"$(grep \"a; b\" x)\"", "ls"]);
        assert_eq!(texts("echo $'it\\'s; b'; ls"), ["echo $'it\\'s; b'", "ls"]);
        assert_eq!(texts("echo \"a \\\"b; c\"; ls"), ["echo \"a \\\"b; c\"", "ls"]);
    }

    #[test]
    fn strip_heredocs_prevents_false_check_classification() {
        let cmd = "python3 - <<'EOF'\n# cargo clippy --release\nopen('a.txt','w').write('pytest')\nEOF\n";
        assert!(classify_checks_in_cmd(cmd).is_empty());
        let real = "cargo clippy --release && cargo test --release";
        let kinds: Vec<_> = classify_checks_in_cmd(real).into_iter().map(|h| h.kind).collect();
        assert_eq!(kinds, vec!["lint", "test"]);
    }

    #[test]
    fn quoted_runner_names_are_not_checks() {
        for cmd in [
            r#"git commit -m "fix parser; cargo test passes""#,
            r#"echo "build && pytest""#,
            "grep -n 'x | pytest' notes.txt",
        ] {
            assert!(classify_checks_in_cmd(cmd).is_empty(), "{cmd}");
        }
    }

    #[test]
    fn exit_status_belongs_to_the_runner_only_when_nothing_else_decides_it() {
        let reliable = |cmd: &str| classify_checks_in_cmd(cmd).iter().find(|h| h.kind == "test").map(|h| h.exit_reliable);
        assert_eq!(reliable("pytest -q | tail -3"), Some(false));
        assert_eq!(reliable("cd pkg && pytest -q"), Some(true));
        assert_eq!(reliable("pytest -q || true"), Some(false));
        assert_eq!(reliable("pytest -q; echo done"), Some(false));
        assert_eq!(reliable("set -e\npytest -q\necho done"), Some(true));
        assert_eq!(reliable("set -o pipefail; pytest -q | tee log.txt"), Some(true));
        assert_eq!(reliable("pytest -q &"), Some(false));
        assert_eq!(reliable("cargo test 2>&1 && echo ok"), Some(true));
    }

    #[test]
    fn line_continuation_counts_as_whitespace() {
        for cmd in ["cd repo && \\\n  cargo test --release", "RUST_BACKTRACE=1 \\\n  cargo test", "cd repo; \\\n  pytest -q"] {
            let hits = classify_checks_in_cmd(cmd);
            assert_eq!(hits.iter().map(|h| h.kind).collect::<Vec<_>>(), vec!["test"], "{cmd}");
        }
    }

    #[test]
    fn set_e_and_or_lists_decide_whose_exit_it_is() {
        let reliable = |cmd: &str| classify_checks_in_cmd(cmd).first().map(|h| h.exit_reliable);
        assert_eq!(reliable("set -euo pipefail\ncargo clippy -- -D warnings && echo clean\ngit status --short"), Some(false));
        assert_eq!(reliable("set -e\ncd pkg && cargo test --release\ngit status --short"), Some(false));
        assert_eq!(reliable("set -e\nset +e\npytest -q\necho done"), Some(false));
        assert_eq!(reliable("pytest -q\nset -e\necho done"), Some(false));
        assert_eq!(reliable("set -e\npytest -q\ncd docs && make html\necho done"), Some(true));
        assert_eq!(reliable("test -x target/release/app || cargo build --release"), Some(false));
    }

    #[test]
    fn arguments_that_select_part_of_a_suite_are_scoped() {
        let scoped = |cmd: &str| classify_checks_in_cmd(cmd).first().map(|h| h.scoped());
        for cmd in [
            "cargo test --lib",
            "cargo test --release --doc",
            "cargo test parser",
            "cargo test -- --ignored",
            "cargo test -- --skip slow",
            "pytest tests/unit",
            "pytest -m fast",
            "pytest --lf",
            "python -m pytest --deselect tests/test_a.py::test_x",
            "go test ./internal/...",
            "go test -run TestParse ./...",
        ] {
            assert_eq!(scoped(cmd), Some(true), "{cmd}");
        }
        for cmd in [
            "cargo test",
            "cargo test --release --all-targets",
            "cargo test -p holdback --features demo",
            "cargo test -- --nocapture",
            "cargo test 2>&1 | tail -5",
            "pytest",
            "pytest -q tests/",
            "python3 -m pytest -x --tb short",
            "go test ./...",
            "go test -count 1 ./...",
        ] {
            assert_eq!(scoped(cmd), Some(false), "{cmd}");
        }
    }
}
