//! How the checks of a shell command ended. Agents rarely run a check by itself. They pipe it into `tail`, run several
//! things in one call or send the output to a file, and then the exit status belongs to something else. What the
//! command printed has to tell: an exit status that an `echo` shows, the line that a tool ends with, or the silence of
//! a tool that only speaks when something is wrong. What cannot be told stays unknown.
use crate::oversight::checks::{CheckHit, Group, Sep, ShellSegment, after_keyword, classify_checks_in_cmd_with_custom, groups, split_shell, started, strip_heredocs, tests_ran};
use fancy_regex::{BytesMode, Regex, RegexBuilder};
use std::borrow::Cow;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    Passed,
    Failed,
    /// It ran, and nobody can tell how it ended.
    Unknown,
    /// The shell found nothing to run, or stopped before it.
    NeverRan,
}

/// What is known about one check once its command has ended.
#[derive(Debug, Clone)]
pub struct Ended {
    pub end: End,
    /// A silent script would have shown an error if it ran this tool. Its manifest must confirm that.
    pub quiet: Option<&'static str>,
    /// How many tests it ran, when it says so.
    pub tests: Option<usize>,
    /// The file that its output went to.
    pub into: Option<String>,
}

/// What is known of the output of a command.
#[derive(Debug, Clone, Copy)]
pub enum Output<'a> {
    Unknown,
    /// Some of it, or all so far.
    Part(&'a str),
    Whole(&'a str),
}

impl<'a> Output<'a> {
    fn text(self) -> &'a str {
        match self {
            Output::Unknown => "",
            Output::Part(text) | Output::Whole(text) => text,
        }
    }
}

fn re_cached(slot: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pat).expect("oversight regex"))
}

/// A pattern for long outputs, in which `\b`, `\w`, `\d` and `\s` know ASCII only. With those of Unicode the fast engine
/// gives up at the first character that is not ASCII, and the one that goes on is a hundred times slower.
fn ascii(pat: &str) -> Regex {
    RegexBuilder::new(pat).bytes_mode(BytesMode::Ascii).build().expect("oversight regex")
}

fn is(re: &Regex, text: &str) -> bool {
    re.is_match(text).unwrap_or(false)
}

/// The output of a command without colors and without what the client adds to it.
pub fn plain(output: &str) -> Cow<'_, str> {
    static COLOR: OnceLock<Regex> = OnceLock::new();
    let mut text = Cow::Borrowed(output);
    if text.contains('\x1b') {
        text = Cow::Owned(re_cached(&COLOR, r"\x1b\[[0-9;?]*[A-Za-z]").replace_all(output, "").into_owned());
    }
    let end = text.trim_end();
    let last = end.rfind('\n').map_or(0, |i| i + 1);
    if end[last..].starts_with("Shell cwd was reset to ") {
        text = Cow::Owned(end[..last].to_string());
    }
    if matches!(text.trim(), "(Bash completed with no output)" | "Tool ran without output or errors") { Cow::Borrowed("") } else { text }
}

/// How a tool says in its output that all is well or that something is wrong. An empty pattern stands for never.
struct Tool {
    runner: &'static str,
    /// The line that ends a run that passed, and the one that ends a run that failed. A line that fits both failed.
    good: &'static str,
    bad: &'static str,
    /// What else only a failure prints.
    also: &'static str,
    /// It prints nothing when all is well.
    quiet: bool,
}

const fn says(runner: &'static str, good: &'static str, bad: &'static str, also: &'static str) -> Tool {
    Tool { runner, good, bad, also, quiet: false }
}

const fn quiet(runner: &'static str, good: &'static str, bad: &'static str, also: &'static str) -> Tool {
    Tool { runner, good, bad, also, quiet: true }
}

/// The last lines of a run that passed, and of one that failed, to see what filters leave of them.
const SAMPLES: &[(&str, &str, &str)] = &[
    ("cargo", "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.50s", "error: could not compile `demo` (lib) due to 1 previous error"),
    (
        "cargo test",
        "test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n\n",
        "test result: FAILED. 3 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n\nerror: test failed, to rerun pass `--lib`",
    ),
    ("pytest", "===== 4 passed in 0.10s =====", "===== 1 failed, 3 passed in 0.10s ====="),
    ("unittest", "OK", "FAILED (failures=1)"),
    (
        "js test",
        " Test Files  2 passed (2)\n      Tests  4 passed (4)\n   Start at  10:12:31\n   Duration  412ms\n\n",
        " Test Files  1 failed | 1 passed (2)\n      Tests  1 failed | 3 passed (4)\n   Start at  10:12:31\n   Duration  412ms\n\n",
    ),
    (
        "js test",
        "Tests:       4 passed, 4 total\nSnapshots:   0 total\nTime:        0.5 s\nRan all test suites.",
        "Tests:       1 failed, 3 passed, 4 total\nSnapshots:   0 total\nTime:        0.5 s\nRan all test suites.",
    ),
    ("js test", "# fail 0\n# cancelled 0\n# skipped 0\n# todo 0\n# duration_ms 33", "# fail 1\n# cancelled 0\n# skipped 0\n# todo 0\n# duration_ms 33"),
    (
        "js test",
        "ℹ fail 0\nℹ cancelled 0\nℹ skipped 0\nℹ todo 0\nℹ duration_ms 33",
        "ℹ fail 1\nℹ cancelled 0\nℹ skipped 0\nℹ todo 0\nℹ duration_ms 33\n\n✖ failing tests:\n\n✖ caps\n  AssertionError [ERR_ASSERTION]: 2 !== 1\n    code: 'ERR_ASSERTION',\n    actual: 2,\n    expected: 1,\n    operator: 'strictEqual'\n  }",
    ),
    ("go test", "ok  \tdemo/cap\t0.10s", "FAIL\tdemo/cap\t0.10s\nFAIL"),
    ("ruff", "All checks passed!", "Found 2 errors.\n[*] 1 fixable with the `--fix` option."),
    ("mypy", "Success: no issues found in 3 source files", "Found 1 error in 1 file (checked 3 source files)"),
    ("pyright", "0 errors, 0 warnings, 0 informations", "1 error, 0 warnings, 0 informations"),
    ("tsc", "", "src/a.ts(1,1): error TS2322: Type 'string' is not assignable to type 'number'."),
    ("eslint", "", "✖ 1 problem (1 error, 0 warnings)"),
    ("js build", "✓ built in 1.20s", "error during build:"),
    ("go build", "", "./cap.go:3:5: undefined: cap"),
    ("go vet", "", "./cap.go:3:5: unreachable code"),
    ("gradle", "BUILD SUCCESSFUL in 4s\n7 actionable tasks: 7 executed", "BUILD FAILED in 4s\n7 actionable tasks: 7 executed"),
    (
        "maven",
        "[INFO] BUILD SUCCESS\n[INFO] ---\n[INFO] Total time:  2.1 s\n[INFO] Finished at: 10:12:31\n[INFO] ---",
        "[INFO] BUILD FAILURE\n[INFO] ---\n[INFO] Total time:  2.1 s\n[INFO] Finished at: 10:12:31\n[INFO] ---\n[ERROR] Failed to execute goal",
    ),
    ("xcodebuild", "** BUILD SUCCEEDED **\n\n", "** BUILD FAILED **\n\n"),
    ("swift build", "Build complete! (2.31s)", "error: fatalError"),
    ("make", "", "make: *** [lint] Error 1"),
    ("pnpm", "", " ELIFECYCLE  Command failed with exit code 1."),
    ("bun", "", "error: script \"lint\" exited with code 1"),
];

/// `# demo/cap` stands above the errors of a package. A headline of a text looks much the same.
const GO_ERRORS: &str = r"^# \S+/\S+(?: \[\S+\])?$|^# \S+\n\S*(?:\.go:\d+|/link:)|^(?:vet: )?\S+\.go:\d+:\d+: |^go: (?!downloading |finding |extracting )";

const TOOLS: &[Tool] = &[
    says("cargo", r"^\s*Finished (?:`[^`\n]+` profile|dev |release )", r"^error: could not compile ", r"^error(?:\[E\d+\])?: |: error(?:\[E\d+\])?: "),
    says(
        "cargo test",
        r"\bresult: ok\. \d+ passed|^\s*Summary \[[^\]\n]*\]\s+\d+ tests? run: \d+ passed",
        r"\bresult: FAILED\b|^\s*Summary \[[^\]\n]*\][^\n]*\b\d+ (?:failed|timed out)",
        r"\berror: test failed, to rerun\b|\berror: \d+ targets? failed\b|^test \S[^\n]* \.\.\. FAILED\b",
    ),
    says(
        "pytest",
        r"^[^\n]*\b\d+ passed\b[^\n]*\bin [\d.]+",
        r"^[^\n]*\b[1-9]\d* (?:failed|errors?)\b[^\n]*\bin [\d.]+m?s",
        r"^FAILED \S+::\S+|^ERROR \S+(?:::\S+| - )",
    ),
    says("unittest", r"^OK(?: \([^)\n]*\))?\s*$", r"^FAILED \([^)\n]*(?:failures|errors)=", r"^(?:FAIL|ERROR): \S+ \("),
    says(
        "js test",
        r"^\s*Tests:?\s+[^\n]*\b\d+ passed\b|^(?:#|ℹ) fail 0$|^\s*\d+ passing\b|^\s*0 fail$",
        r"^\s*Tests:?\s+[^\n]*\b[1-9]\d* failed\b|^(?:#|ℹ) fail [1-9]|^\s*[1-9]\d* failing\b|^\s*[1-9]\d* fail$",
        r"^\s*FAIL\s+\S+(?:/\S+|\.(?:[cm]?[jt]sx?)\b)|^\s*Test (?:Suites|Files):?\s+[^\n]*\b[1-9]\d* failed\b|^✖ failing tests:|^\s*code: 'ERR_(?:ASSERTION|TEST_FAILURE)'|^\s+at [^\n]*\(node:internal/test_runner/",
    ),
    says("go test", r"^ok\s+\S+\s+(?:[\d.]+s|\(cached\))|^PASS$", r"^FAIL(?:\t\S+[^\n]*)?$", r"^\s*--- FAIL: "),
    says("ruff", r"^All checks passed!|^Found \d+ errors? \(\d+ fixed, 0 remaining\)", r"^Found \d+ errors?(?:\.| \(\d+ fixed, [1-9]\d* remaining\))", ""),
    says("mypy", r"^Success: no issues found", r"^Found \d+ errors? in ", r"^\S+:\d+: error: "),
    says("pyright", r"^\s*0 errors, ", r"^\s*[1-9]\d* errors?, ", ""),
    says("ty", r"^All checks passed!", r"^Found \d+ diagnostics?", ""),
    quiet("tsc", r"\b[Ff]ound 0 errors\b|^\s*- 0 errors", r"\b[Ff]ound [1-9]\d* errors?\b|^\s*- [1-9]\d* errors?", r"\berror TS\d+: |\bTS\d+ \[ERROR\]|^error: Type checking failed"),
    quiet(
        "eslint",
        r"^Found \d+ warnings? and 0 errors\b|^\s*✖ \d+ problems? \(0 errors, ",
        r"^\s*✖ \d+ problems? \([1-9]\d* errors?|^Found \d+ warnings? and [1-9]\d* errors?|\bESLint found too many warnings",
        r"^\s+\d+:\d+\s+error\s|^Oops! Something went wrong",
    ),
    says("biome", r"^Checked \d+ files? in ", r"^Found [1-9]\d* errors?\.", ""),
    says(
        "js build",
        r"\bbuilt in [\d.]+ ?m?s|\bCompiled successfully\b|\bcompiled (?:successfully|with \d+ warnings?) in |\bBuild success\b|⚡ Done in |\bcreated \S+ in [\d.]+m?s",
        r"\berror during build\b|^\s*Failed to compile|\bBuild failed\b|\bcompiled with \d+ errors?\b",
        r"✘ \[ERROR\]",
    ),
    says("gradle", r"^BUILD SUCCESSFUL\b", r"^BUILD FAILED\b", ""),
    says("maven", r"\bBUILD SUCCESS$", r"\bBUILD FAILURE$", ""),
    quiet("go build", "", "", GO_ERRORS),
    quiet("go vet", "", "", GO_ERRORS),
    quiet("golangci-lint", r"^0 issues\.", r"^[1-9]\d* issues?:", r"^\S+\.go:\d+:\d+: "),
    quiet("staticcheck", "", "", r"^\S+\.go:\d+:\d+: "),
    quiet("flake8", "", "", r"^\S+:\d+:\d+: [A-Z]+\d+ "),
    quiet("compileall", "", "", r"^\*\*\* (?:Error|Sorry)|^\w*SyntaxError: "),
    quiet("node --check", "", "", r"^\w*SyntaxError: "),
    quiet("shellcheck", "", "", r"^In \S+ line \d+:|^\S+:\d+:\d+: (?:error|warning|note|style): "),
    quiet("actionlint", "", "", r"^\S+\.ya?ml:\d+:\d+: "),
    says("pylint", r"\brated at 10\.00/10", r"\brated at -?\d\.\d+/10", ""),
    says("swift build", r"^Build complete!", r"^error: |: error: ", ""),
    says("xcodebuild", r"^\*\* (?:BUILD|TEST) SUCCEEDED \*\*", r"^\*\* (?:BUILD|TEST) FAILED \*\*", ""),
    says("dotnet build", r"^\s*Build succeeded\b", r"^\s*Build FAILED\b", ""),
    says("cmake", r"^\[100%\] Built target |^ninja: no work to do", r"^\w*make(?:\[\d+\])?: \*\*\* [^\n]*Error \d+|^ninja: build stopped", ""),
    says("rubocop", r"\bno offenses detected", r"\b[1-9]\d* offenses? detected", ""),
    says("phpstan", r"\[OK\] No errors", r"\[ERROR\] Found \d+ errors?", ""),
    says("psalm", r"\bNo errors found!", r"^\d+ errors? found", ""),
    says("dart analyze", r"^No issues found!", r"^\d+ issues? found", ""),
    // These run the scripts of a project, and say so when one failed.
    quiet("make", "", "", r"^\w*make(?:\[\d+\])?: \*\*\* [^\n]*Error \d+"),
    quiet("pnpm", "", "", r"\bELIFECYCLE\b"),
    quiet("bun", "", "", r"^error: script \x22[^\x22\n]+\x22 exited with code"),
    says("swiftlint", r"\bFound 0 violations\b", r"\bFound \d+ violations?, [1-9]\d* serious", ""),
];

struct Words {
    good: Option<Regex>,
    bad: Option<Regex>,
    also: Option<Regex>,
}

impl Words {
    fn new(good: &str, bad: &str, also: &str) -> Self {
        let re = |p: &str| (!p.is_empty()).then(|| ascii(&format!("(?m){p}")));
        Self { good: re(good), bad: re(bad), also: re(also) }
    }

    fn has(re: &Option<Regex>, text: &str) -> bool {
        re.as_ref().is_some_and(|re| is(re, text))
    }

    /// The last lines of the runs in `text`, in order. `all` counts in what else only a failure prints.
    fn ends(&self, text: &str, all: bool, build: bool) -> Vec<Line> {
        let find = |re: &Option<Regex>| re.iter().flat_map(|re| re.find_iter(text.as_bytes()).flatten().map(|m| (m.start(), m.end()))).collect::<Vec<_>>();
        let mut lines: Vec<Line> = Vec::new();
        for (found, bad) in [(find(&self.bad), true), (find(&self.good), false), (if all { find(&self.also) } else { Vec::new() }, true)] {
            for at in found {
                if !lines.iter().any(|l| at.0 < l.at.1 && l.at.0 < at.1) {
                    lines.push(Line { at, bad, build, of: None });
                }
            }
        }
        lines.sort_unstable_by_key(|l| l.at);
        lines
    }
}

/// A line that ends a run.
#[derive(Debug, Clone, Copy)]
struct Line {
    at: (usize, usize),
    bad: bool,
    /// It is about what cargo built, not about its tests.
    build: bool,
    /// The run that it names.
    of: Option<usize>,
}

/// The target or script that a line of `make` or `bun` says has failed.
fn blamed(line: &str) -> Option<&str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = re_cached(&RE, r"\*\*\* \[(?:[^\]\n]*: )?([^\]\s:]+)\] |^error: script \x22([^\x22\n]+)\x22");
    re.captures(line).ok().flatten().and_then(|c| c.get(1).or_else(|| c.get(2))).map(|m| m.as_str())
}

/// The tools that share their last lines.
fn family(runner: &str) -> &str {
    match runner {
        "cargo clippy" | "cargo build" => "cargo",
        "django test" => "unittest",
        r => r,
    }
}

/// The tool that has the last word in a check.
fn voice(h: &CheckHit) -> &str {
    if !matches!(h.runner, "script" | "target") {
        return family(h.runner);
    }
    match h.label.split(' ').next() {
        Some("make" | "gmake") => "make",
        Some(tool @ ("pnpm" | "bun")) => tool,
        _ => "",
    }
}

fn tool_of(runner: &str) -> Option<(&'static Tool, &'static Words)> {
    static WORDS: [OnceLock<Words>; TOOLS.len()] = [const { OnceLock::new() }; TOOLS.len()];
    let i = TOOLS.iter().position(|t| t.runner == family(runner))?;
    let t = &TOOLS[i];
    Some((t, WORDS[i].get_or_init(|| Words::new(t.good, t.bad, t.also))))
}

/// Node lists the tests that failed behind its last number.
fn nothing_failed(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    is(re_cached(&RE, r"(?m)^ℹ duration_ms [\d.]+$(?!\s*✖)"), text)
}

/// How the tests ended that a command ran of which nothing else is known. None when its output does not show any.
pub fn tests_said(text: &str) -> Option<bool> {
    if runner_failure_summary(text) { Some(true) } else { looks_like_test_pass_output(text).filter(|passed| *passed).map(|_| false) }
}

/// A script ran the reference build last. Its failures are expected only when
/// the shell confirmed that its report matched the saved copy. A successful
/// shell exit alone could be from a later, unrelated comparison.
pub fn matched_baseline(cmd: &str, label: &str, text: &str) -> bool {
    if !cmd.contains("diff ") || !cmd.contains("OUT=") {
        return false;
    }
    let mut parts = cmd.split(';').map(str::trim);
    let Some(run) = parts.by_ref().find(|s| {
        s.starts_with("OUT=") && s.split_whitespace().any(|w| w == label)
            && s.split_whitespace().next().is_some_and(|p| p.ends_with("/stock") || p.ends_with("/baseline"))
    }) else { return false };
    let Some(dir) = run.split_whitespace().next().and_then(|s| s.strip_prefix("OUT=")) else { return false };
    let Some((diff, marker)) = parts.next().and_then(|s| s.strip_prefix("diff ")).and_then(|s| s.split_once(" && echo ")) else { return false };
    if marker.is_empty() || !marker.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || parts.any(|s| !s.is_empty() && !s.starts_with("diff "))
    {
        return false;
    }
    // Compare the same report in two directories, with the same optional
    // normalization on both sides. Comparing only the head is insufficient.
    let pair = match diff.strip_prefix("<(") {
        Some(s) => s.strip_suffix(')').and_then(|s| s.split_once(") <(")),
        None => diff.split_once(' '),
    };
    let Some((left, right)) = pair else { return false };
    let Some(path) = left.split_whitespace().find(|p| p.strip_prefix(dir).is_some_and(|s| s.starts_with('/'))) else { return false };
    let Some(file) = path.rsplit('/').next().filter(|f| f.contains("stock") || f.contains("baseline")) else { return false };
    let suffix = format!("/{file}");
    let Some(saved) = right.split_whitespace().find(|p| p.ends_with(&suffix) && !p.starts_with(dir)) else { return false };
    if left.replace(path, saved) != right || (left != path && !left.starts_with("sed 1d ")) {
        return false;
    }
    let Some((before, after)) = text.split_once(&format!("\n{marker}")) else { return false };
    if (!after.is_empty() && !after.starts_with('\n')) || runner_failure_summary(after) {
        return false;
    }
    let Some((earlier, summary)) = before.rsplit_once('\n') else { return false };
    let Some(failures) = summary.split_once(" failed").and_then(|(n, _)| n.parse::<usize>().ok()) else { return false };
    let Some(first) = earlier.find("FAILED ") else { return false };
    let (prior, entries) = earlier.split_at(first);
    failures > 0 && entries.lines().count() == failures && entries.lines().all(|s| s.starts_with("FAILED "))
        && !runner_failure_summary(prior) && !prior.lines().any(|s| s.starts_with("ERROR "))
}

/// Whether a script failed that may have run anything, by the last lines of the tools that it ran.
pub fn script_said(text: &str) -> Option<bool> {
    said_by_parts(text, false, "", &[]).or_else(|| said_by_script(text, &[], true))
}

/// What a script says that may run any of the tools. `others` are the tools that printed in the same place by
/// themselves, and `last` is false when more commands follow, which can fail with the same words as this one.
fn said_by_script(text: &str, others: &[&CheckHit], last: bool) -> Option<bool> {
    let lines: Vec<Line> = TOOLS.iter().filter(|t| !others.iter().any(|h| voice(h) == t.runner)).flat_map(|t| own_lines(t, text, t.quiet, others)).collect();
    if lines.iter().any(|l| l.bad) || (script_failed(text) && (last || lines.is_empty())) {
        return Some(true);
    }
    // When a later part of the script failed in words that nobody here knows, they stand behind the last good line.
    let last = lines.iter().map(|l| l.at.1).max()?;
    (text[last..].lines().filter(|l| !l.trim().is_empty()).count() < 8).then_some(false)
}

/// Whether all that is known of a check is the name of the script that it runs.
fn by_name(h: &CheckHit) -> bool {
    matches!(h.runner, "script" | "target")
}

/// The lines of a tool in `text` that no other tool ends with. `others` are the checks that printed in the same place.
fn own_lines(t: &Tool, text: &str, all: bool, others: &[&CheckHit]) -> Vec<Line> {
    let ends = |runner: &str, all: bool| tool_of(runner).map(|(_, w)| w.ends(text, all, false)).unwrap_or_default();
    let mut lines = ends(t.runner, all);
    if !lines.is_empty() {
        let theirs: Vec<Line> = others.iter().flat_map(|h| ends(voice(h), true)).collect();
        lines.retain(|l| !theirs.iter().any(|o| o.at.0 < l.at.1 && l.at.0 < o.at.1));
    }
    lines
}

/// How a script ended whose name tells what it does, by the lines of the tools that do it. `others` are the checks that
/// printed in the same place.
fn said_by_kind(text: &str, kind: &str, others: &[&CheckHit]) -> Option<bool> {
    if others.iter().any(|h| h.kind == kind && (kind == "test" || by_name(h))) {
        return None;
    }
    if kind == "test" {
        return tests_said(text);
    }
    let does = |t: &Tool, kind: &str| super::checks::does(kind, |r| family(r) == t.runner);
    let mut failed = None;
    for t in TOOLS.iter().filter(|t| !matches!(t.runner, "make" | "cmake" | "pnpm" | "bun") && !others.iter().any(|h| voice(h) == t.runner)) {
        let (own, foreign) = (does(t, kind), others.iter().any(|h| by_name(h) && does(t, h.kind)));
        if foreign && !own {
            continue;
        }
        let lines = own_lines(t, text, true, others);
        if lines.is_empty() {
            continue;
        }
        if foreign {
            return None;
        }
        failed = Some(failed == Some(true) || lines.iter().any(|l| l.bad));
    }
    failed
}

/// The script or target that a check runs.
fn script_name(h: &CheckHit) -> &str {
    h.label.split(' ').skip(1).find(|w| *w != "run").unwrap_or("")
}

/// How the script `name` ended, by what npm and its kin print of it: the commands that it runs, each before its output.
/// `others` are the scripts that printed in the same place.
fn said_by_parts(text: &str, whole: bool, name: &str, others: &[&str]) -> Option<bool> {
    static PART: OnceLock<Regex> = OnceLock::new();
    let mut mine = others.is_empty();
    // `> demo@1.0.0 lint` names the script whose commands follow.
    let parts = re_cached(&PART, r"(?m)^(?:> \S+@\d\S* (\S+)(?: \S+)?|(?:> |\$ )(\S[^\n]*))$").captures_iter(text).flatten();
    let bodies: Vec<_> = parts
        .filter_map(|c| {
            if let Some(head) = c.get(1) {
                mine = others.is_empty() || head.as_str() == name || (mine && !others.contains(&head.as_str()));
            }
            c.get(2).map(|body| (body, mine))
        })
        .collect();
    let mut passed = None;
    for (n, (body, _)) in bodies.iter().enumerate().filter(|(_, (_, mine))| *mine) {
        let hits = classify_checks_in_cmd_with_custom(body.as_str(), &[]);
        let after = &text[body.end()..bodies.get(n + 1).map_or(text.len(), |(b, _)| b.start() - 2)];
        // One script calls another, whose own line comes next.
        let calls = hits.iter().all(|h| h.runner == "script") && n + 1 < bodies.len();
        if calls {
            continue;
        }
        let output = if whole { Output::Whole(after) } else { Output::Part(after) };
        // Nothing is known of its exit status, only that it has ended.
        let hits: Vec<CheckHit> = hits.into_iter().map(|h| CheckHit { exit_reliable: false, ..h }).collect();
        let ends: Vec<End> = ended(body.as_str(), &hits, Some(0), output).into_iter().map(|e| e.end).collect();
        if ends.contains(&End::Failed) {
            return Some(true);
        }
        passed = Some(!ends.is_empty() && ends.iter().all(|e| *e == End::Passed));
    }
    passed.filter(|p| *p).map(|_| false)
}

/// Whether npm, make or the like says that the script it ran has failed.
fn script_failed(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = re_cached(
        &RE,
        concat!(
            r"(?m)^npm (?:ERR!|error) |\bELIFECYCLE\b|^error Command failed with exit code|^error: script \x22[^\x22\n]+\x22 exited with code",
            r"|^\w*make(?:\[\d+\])?: \*\*\* [^\n]*Error \d+|^ninja: build stopped",
        ),
    );
    is(re, text)
}

/// Whether the output says that a check failed. None when it says nothing about it. `alone` is false when other checks
/// may have printed there too.
fn said(runner: &str, kind: &str, text: &str, alone: bool) -> Option<bool> {
    let test = kind == "test";
    let known = tool_of(runner).map(|(_, w)| w);
    let own = known.and_then(|w| {
        if Words::has(&w.bad, text) {
            Some(true)
        } else if !test && Words::has(&w.good, text) {
            // A linter or a build ends with its good line only when all is well: an error beside it is another command's.
            Some(false)
        } else if Words::has(&w.also, text) {
            Some(true)
        } else {
            Words::has(&w.good, text).then_some(false)
        }
    });
    match own {
        None if test && alone => looks_like_test_pass_output(text).map(|passed| !passed),
        None if test && known.is_none() => tests_said(text),
        None if runner == "cargo test" && text.contains("error: could not compile") => Some(true),
        // Some runners say in more than one way that a test failed.
        Some(false) if test && alone && runner_failure_summary(text) => Some(true),
        None if known.is_none() && alone => said_by_script(text, &[], true),
        own => own,
    }
}

/// The exit status of a simple command as a whole, or of one stage of its pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Status {
    seg: usize,
    stage: Option<usize>,
}

/// A line that the command prints itself: `echo "=== tests ==="` or `echo "exit $?"`.
struct Echo {
    parts: Vec<Part>,
    /// The longest word in it, to pass over other lines quickly.
    key: String,
    /// Whether the next output follows on the same line.
    open: bool,
    /// What the number in it is the exit status of.
    of: Option<Status>,
}

#[derive(PartialEq)]
enum Part {
    Text(String),
    Any,
    Number,
}

impl Echo {
    /// `status` reads what stands behind a `$`.
    fn read(seg: &ShellSegment, status: impl Fn(&str) -> Option<Status>) -> Option<Self> {
        if !seg.pipes.is_empty() {
            return None;
        }
        let text = after_keyword(&seg.text);
        let (mut rest, printf) = match text.strip_prefix("echo ") {
            Some(r) => (r.trim_start(), false),
            None => (text.strip_prefix("printf ")?.trim_start(), true),
        };
        let mut open = printf;
        while let Some((flag, r)) = rest.split_once(' ').filter(|(f, _)| f.len() > 1 && f.starts_with('-') && f[1..].chars().all(|c| "neE".contains(c))) {
            open |= flag.contains('n');
            rest = r.trim_start();
        }
        let chars: Vec<char> = rest.chars().collect();
        let (mut parts, mut line, mut of, mut quote, mut i) = (Vec::new(), String::new(), None, None, 0);
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            match (quote, c) {
                (None, '\'' | '"') => quote = Some(c),
                (Some(q), _) if c == q => quote = None,
                // It goes to a file and is not seen.
                (None, '>') if chars.get(i) != Some(&'&') => return None,
                (None, '>') => {
                    // The 1 or 2 of `2>&1`.
                    let own = line.strip_suffix([' ', '1', '2']).filter(|l| l.ends_with(' ')).map(str::to_string);
                    line = own.unwrap_or(line);
                    break;
                }
                (None, ')' | '}') => break,
                (None | Some('"'), '$' | '`') => {
                    let (name, to) = expansion(&chars, i - 1);
                    i = to;
                    parts.push(Part::Text(std::mem::take(&mut line)));
                    parts.push(match status(&name) {
                        Some(s) if of.is_none() => {
                            of = Some(s);
                            Part::Number
                        }
                        _ => Part::Any,
                    });
                }
                (_, '\\') if chars.get(i) == Some(&'n') => {
                    i += 1;
                    if !line.trim().is_empty() || parts.len() > 1 {
                        open = false;
                        break;
                    }
                }
                (_, '\\') if quote != Some('\'') => {}
                (_, '%') if printf && chars.get(i).is_some_and(|c| c.is_ascii_alphabetic()) => {
                    i += 1;
                    parts.push(Part::Text(std::mem::take(&mut line)));
                    parts.push(Part::Any);
                }
                (_, c) if c.is_whitespace() => {
                    if !(line.is_empty() && parts.is_empty() || line.ends_with(' ')) {
                        line.push(' ');
                    }
                }
                (_, c) => line.push(c),
            }
        }
        parts.push(Part::Text(line.trim_end().to_string()));
        parts.retain(|p| !matches!(p, Part::Text(t) if t.is_empty()));
        let words = || parts.iter().filter_map(|p| if let Part::Text(t) = p { Some(t) } else { None }).flat_map(|t| t.split(' '));
        let key = words().max_by_key(|w| w.len()).unwrap_or("").to_string();
        let letters: usize = words().map(|w| w.chars().count()).sum();
        // `echo "$name ok"` would fit too many lines.
        let enough = if parts.contains(&Part::Any) { letters > 3 } else { letters > 1 || of.is_some() };
        enough.then_some(Self { parts, key, open, of })
    }

    /// The next line from `from` on that it printed, and the number in it.
    fn find(&self, output: &str, from: usize) -> Option<(usize, usize, Option<i64>)> {
        let mut at = from;
        for line in output.get(from..)?.split('\n') {
            let end = at + line.len();
            if line.len() < 500 && line.contains(&self.key) {
                let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
                let mut number = None;
                if fits(&self.parts, &line, self.open, &mut number) && (number.is_some() || !self.key.is_empty()) {
                    return Some((at, if self.open { at } else { end }, number));
                }
            }
            at = end + 1;
        }
        None
    }
}

fn fits(parts: &[Part], line: &str, open: bool, number: &mut Option<i64>) -> bool {
    let Some((first, rest)) = parts.split_first() else { return open || line.trim().is_empty() };
    match first {
        Part::Text(t) => {
            let left = line.strip_prefix(t.as_str()).or_else(|| (line == t.trim_end()).then_some(""));
            left.is_some_and(|l| fits(rest, l, open, number))
        }
        Part::Any => (0..=line.len()).filter(|i| line.is_char_boundary(*i)).any(|i| fits(rest, &line[i..], open, number)),
        Part::Number => {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            let found = fits(rest, &line[digits..], open, number);
            if found {
                *number = line[..digits].parse().ok();
            }
            found
        }
    }
}

/// The name behind a `$` at `at`, such as `?`, `rc` or `PIPESTATUS[0]`, and where it ends. Empty for a command.
fn expansion(chars: &[char], at: usize) -> (String, usize) {
    let end = |from: usize, c: char| chars.iter().skip(from).position(|x| *x == c).map_or(chars.len(), |n| from + n);
    let text = |from: usize, to: usize| chars[from.min(to)..to].iter().collect::<String>();
    if chars[at] == '`' {
        return (String::new(), (end(at + 1, '`') + 1).min(chars.len()));
    }
    match chars.get(at + 1) {
        Some('?') => ("?".into(), at + 2),
        Some('{') => {
            let to = end(at + 2, '}');
            (text(at + 2, to), (to + 1).min(chars.len()))
        }
        Some('(') => {
            let mut open = 0;
            let to = chars[at + 1..].iter().position(|c| {
                open += i32::from(*c == '(') - i32::from(*c == ')');
                open == 0
            });
            (String::new(), to.map_or(chars.len(), |n| at + 2 + n))
        }
        Some(c) if c.is_alphabetic() || *c == '_' => {
            let mut to = chars[at + 1..].iter().position(|c| !c.is_alphanumeric() && *c != '_').map_or(chars.len(), |n| at + 1 + n);
            if text(at + 1, to) == "pipestatus" && chars.get(to) == Some(&'[') {
                to = (end(to, ']') + 1).min(chars.len());
            }
            (text(at + 1, to), to)
        }
        _ => (String::new(), at + 1),
    }
}

/// A command and what it printed, taken apart.
struct Printed<'a> {
    segs: Vec<ShellSegment>,
    groups: Vec<Group>,
    output: &'a str,
    /// Where the command's own lines stand in the output, each with the simple command that printed it.
    cuts: Vec<(usize, usize, usize)>,
    /// The exit statuses that it shows.
    told: Vec<(Status, i64)>,
    /// The simple commands that a loop runs again and again.
    again: Vec<bool>,
    pipefail: bool,
    /// All that the command printed is there, so a line that is missing says something too.
    whole: bool,
}

impl<'a> Printed<'a> {
    fn of(cmd: &str, exit: Option<i64>, output: Output<'a>) -> Self {
        static TESTED: OnceLock<Regex> = OnceLock::new();
        let cleaned = strip_heredocs(cmd);
        let pipefail = cleaned.contains("pipefail");
        // A client leaves out the middle of a long output.
        let whole = exit.is_some() && matches!(output, Output::Whole(text) if !text.contains("truncated") && !text.contains("<persisted-output>"));
        let output = output.text();
        let segs = split_shell(&cleaned);
        let mut p = Self { groups: groups(&segs), segs, output, cuts: Vec::new(), told: Vec::new(), again: Vec::new(), pipefail, whole };
        let last = p.before(p.segs.len());
        let mut vars: Vec<(String, Status)> = Vec::new();
        let (mut loops, mut at) = (0usize, 0);
        // What the `if` at hand asks about, and whether it is turned around.
        let mut asked: Option<(Status, bool)> = None;
        for i in 0..p.segs.len() {
            let head = p.segs[i].text.trim_start();
            loops += usize::from(["for ", "while ", "until "].iter().any(|k| head.starts_with(k)));
            p.again.push(loops > 0);
            if head.starts_with("done") {
                loops = loops.saturating_sub(1);
            }
            let before = p.before(i);
            let status = |name: &str| match name.split_once('[') {
                None if name == "?" => Some(Status { seg: p.whose(before?), stage: None }),
                None => vars.iter().rev().find(|(n, _)| n == name).map(|(_, s)| *s),
                Some((array, n)) => {
                    let n: usize = n.trim_end_matches(']').parse().ok()?;
                    // zsh counts from one.
                    let stage = match array {
                        "PIPESTATUS" => n,
                        "pipestatus" => n.checked_sub(1)?,
                        _ => return None,
                    };
                    Some(Status { seg: before?, stage: Some(stage) })
                }
            };
            let of_value = |value: &str| {
                let chars: Vec<char> = value.trim_start_matches('"').chars().collect();
                (chars.first() == Some(&'$')).then(|| status(&expansion(&chars, 0).0)).flatten()
            };
            let text = after_keyword(&p.segs[i].text);
            if head.starts_with("if ") || head.starts_with("elif ") {
                // if [ $? -eq 0 ]
                let test = re_cached(&TESTED, r#"^\[\[? "?(\$[^\s"]+)"? (-eq|==?|-ne|!=) "?0"? \]"#).captures(text).ok().flatten();
                let number = test.and_then(|c| Some((of_value(c.get(1)?.as_str())?, matches!(c.get(2)?.as_str(), "-ne" | "!="))));
                let turned = head.trim_start_matches("el").trim_start_matches("if ").trim_start().starts_with("! ");
                asked = Some(number.unwrap_or((Status { seg: i, stage: None }, turned)));
            } else if head.starts_with("then")
                && let (Some((of, _)), Some(before)) = (&mut asked, before)
                && p.segs[of.seg].text.trim_start().trim_start_matches("el").starts_with("if ")
            {
                // `if a && b; then` asks about the last one.
                of.seg = before;
            }
            // rc=$?
            if let Some((name, value)) = text.split_once('=').filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_')) {
                if let Some(s) = of_value(value) {
                    vars.push((name.to_string(), s));
                }
                continue;
            }
            // exit $rc
            if let Some(value) = text.strip_prefix("exit ").filter(|_| last == Some(i)) {
                p.told.extend(of_value(value).zip(exit));
                continue;
            }
            let Some(echo) = Echo::read(&p.segs[i], status) else { continue };
            let mut found = echo.find(output, at);
            if p.again[i] {
                // Every round printed its own line.
                while let Some((_, to, code)) = found {
                    p.told.extend(echo.of.zip(code));
                    found = echo.find(output, to + 1);
                }
                continue;
            }
            if let Some((from, to, code)) = found {
                p.cuts.push((i, from, to));
                at = to;
                p.told.extend(echo.of.zip(code));
            }
            let Some(before) = before.filter(|_| echo.of.is_none() && (found.is_some() || whole)) else { continue };
            // Which of the lines is there tells how the command before them ended.
            let of = Status { seg: p.whose(before), stage: None };
            let first = p.before(before).is_none_or(|b| p.segs[b].sep_after == Some(Sep::Seq));
            let spoke = Echo::read(&p.segs[before], |_| None).is_some();
            let (then, other) = (head.starts_with("then "), head.starts_with("else "));
            match p.segs[before].sep_after {
                _ if then || other => {
                    if let Some((of, turned)) = asked.filter(|_| found.is_some()) {
                        p.told.push((of, i64::from(other != turned)));
                    }
                }
                Some(Sep::And) if !spoke && (found.is_some() || first) => p.told.push((of, i64::from(found.is_none()))),
                Some(Sep::Or) if !spoke && (found.is_some() || first) => p.told.push((of, i64::from(found.is_some()))),
                _ => {}
            }
        }
        p
    }

    /// The simple command before this one.
    fn before(&self, i: usize) -> Option<usize> {
        (0..i).rev().find(|k| !self.segs[*k].text.trim().is_empty())
    }

    /// The simple command whose exit status this one has: `{ a; b; }` ends as `b` does.
    fn whose(&self, seg: usize) -> usize {
        let closes = |i: usize| self.segs[i].text.trim_start().starts_with('}') && self.segs[i].pipes.is_empty();
        let mut seg = seg;
        while closes(seg) && let Some(before) = self.before(seg) {
            seg = before;
        }
        seg
    }

    /// The groups around a simple command that end behind it, the inner ones first.
    fn around(&self, seg: usize) -> impl Iterator<Item = &Group> {
        self.groups.iter().filter(move |g| g.from <= seg && seg < g.to)
    }

    /// Where the output of a simple command stands: between the command's own lines before and after it.
    fn range(&self, seg: usize) -> (usize, usize) {
        let from = self.cuts.iter().filter(|(s, _, _)| *s < seg).map(|(_, _, to)| *to).max().unwrap_or(0);
        let to = self.cuts.iter().filter(|(s, _, _)| *s > seg).map(|(_, from, _)| *from).min().unwrap_or(self.output.len());
        (from, to.max(from))
    }

    /// In `tsc | tail -3; npm test`, the lines of the tests do not fill up the type checker's tail.
    /// Only split two sequential checks when the second has a recognizable heading of its own.
    fn separate_tests(&mut self, hits: &[CheckHit]) {
        let [first, test] = hits else { return };
        if first.kind == "test" || test.kind != "test" || first.seg >= test.seg || test.seg >= self.segs.len() {
            return;
        }
        if self.segs[first.seg..test.seg].iter().any(|s| s.background) || self.again[first.seg] {
            return;
        }
        let (from, to) = self.range(first.seg);
        if self.range(test.seg) != (from, to) {
            return;
        }
        static JS: OnceLock<Regex> = OnceLock::new();
        let text = &self.output[from..to];
        let start = match test.runner {
            "js test" => re_cached(&JS, r"(?m)^(?:> \S+@\d\S* (?:test|t|tst)\b|PASS \S+|Test Suites:|TAP version |✔ |ℹ tests | +RUN +v\d)")
                .find(text).ok().flatten().map(|m| m.start()),
            "cargo test" => text.find("Finished `test` profile"),
            _ => None,
        };
        if let Some(at) = start.map(|offset| from + offset) {
            // An intervening `tail lint.log` still belongs to the first check.
            self.cuts.push((test.seg - 1, at, at));
            self.cuts.push((test.seg, at, at));
        }
    }

    /// Whether a simple command prints files.
    fn prints(&self, seg: usize) -> bool {
        let program = after_keyword(&self.segs[seg].text).split_whitespace().next().unwrap_or("");
        matches!(program, "cat" | "tail" | "head" | "grep" | "egrep" | "rg" | "sed" | "awk" | "less" | "more")
    }

    /// A Markdown heading printed before a check cannot use up a line of its `tail`. Leave the text
    /// after the last heading in the count and keep the full output for diagnostics.
    fn possible_lines(&self, seg: usize, at: (usize, usize)) -> &'a str {
        let text = &self.output[at.0..at.1];
        let Some(i) = self.before(seg) else { return text };
        if !self.prints(i) || self.range(i) != at || !self.segs[i].text.split_whitespace().any(|s| s.ends_with(".md")) {
            return text;
        }
        let heading = |line: &str| line.starts_with('#') && line.trim_start_matches('#').starts_with(' ');
        let mut end = text.len();
        for line in text.split_inclusive('\n').rev() {
            if heading(line) {
                return &text[end..];
            }
            end -= line.len();
        }
        text
    }

    /// The simple command from `from` on that prints `file`, before one that writes it. Of several, the one that shows
    /// best how a run of `tool` ended.
    fn shows(&self, file: &str, from: usize, tool: &str) -> Option<usize> {
        let name = name_of(file)?;
        let writes = |i: usize| target(&self.segs[i], 0).is_some_and(|(t, _)| name_of(&t) == Some(name));
        let all = (from..self.segs.len()).take_while(|i| !writes(*i)).filter(|i| self.prints(*i) && names(&self.segs[*i].text, name));
        let clear = |i: usize| {
            let (from, to) = self.range(i);
            let left = through(&stages(&self.segs[i], 0), tool, &self.output[from..to]);
            left.good.min(left.bad)
        };
        all.min_by_key(|i| std::cmp::Reverse(clear(*i)))
    }

    /// Whether the exit status of this check is that of its simple command.
    fn decides(&self, hit: &CheckHit) -> bool {
        self.segs.get(hit.seg).is_some_and(|s| !s.background && (self.pipefail || s.pipes.len() == hit.stage))
    }

    /// Whether the status of its pipeline is that of the check. With `pipefail`, 1 is also what a `grep` behind it
    /// ends with that found nothing.
    fn own(&self, hit: &CheckHit, code: i64) -> bool {
        let finds = |words: &[String]| words.first().is_some_and(|w| matches!(w.as_str(), "grep" | "egrep" | "rg"));
        code != 1 || !self.segs.get(hit.seg).is_some_and(|s| stages(s, hit.stage + 1).iter().any(|w| finds(w)))
    }

    /// Whether `b` runs only when everything from `a` on has passed.
    fn chained(&self, a: usize, b: usize) -> bool {
        // `(a) | tail && b` goes on whatever became of `a`.
        let let_go = |g: &Group| g.from <= a && a <= g.to && g.to < b && !self.pipefail && g.piped(&self.segs);
        a < b && self.segs[a..b].iter().all(|s| s.sep_after == Some(Sep::And)) && !self.groups.iter().any(let_go)
    }

    /// In `command -v tool && tool …` the shell must print the tool's location before it can run.
    fn missing_tool(&self, hit: &CheckHit) -> bool {
        let Some(i) = self.before(hit.seg) else { return false };
        if !self.whole || hit.stage != 0 || !self.chained(i, hit.seg) || self.around(i).next().is_some() {
            return false;
        }
        let mut probe = self.segs[i].text.split_whitespace();
        let (Some("command"), Some("-v"), Some(tool), None) = (probe.next(), probe.next(), probe.next(), probe.next()) else { return false };
        self.segs[hit.seg].text.split_whitespace().next() == Some(tool) && !self.output.contains(tool)
    }

    /// The exit status of a check as the command shows it.
    fn status(&self, hit: &CheckHit) -> Option<i64> {
        let told = |seg: usize, stage: Option<usize>| {
            let codes = || self.told.iter().filter(|(s, _)| *s == Status { seg, stage }).map(|(_, c)| *c);
            codes().find(|c| *c != 0).or_else(|| codes().next())
        };
        let own = told(hit.seg, Some(hit.stage));
        if own.is_some() || !self.decides(hit) {
            return own;
        }
        // `check && other; echo $?`: a zero at the end speaks for all of it.
        told(hit.seg, None).filter(|code| self.own(hit, *code)).or_else(|| (hit.seg + 1..self.segs.len()).take_while(|k| self.chained(hit.seg, *k)).any(|k| told(k, None) == Some(0)).then_some(0))
    }
}

fn name_of(file: &str) -> Option<&str> {
    file.rsplit('/').next().filter(|n| !n.is_empty())
}

/// Whether `text` names the file `name`.
fn names(text: &str, name: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
    text.match_indices(name).any(|(at, _)| !text[at + name.len()..].starts_with(part) && !text[..at].ends_with(part))
}

/// The file that output goes to with `> file` or `tee file` in the text of a simple command from `start` on, and whether
/// it is added to what the file holds.
fn target(seg: &ShellSegment, start: usize) -> Option<(String, bool)> {
    static TO: OnceLock<Regex> = OnceLock::new();
    let masked = &seg.masked[start..];
    if !masked.contains('>') && !masked.contains("tee ") {
        return None;
    }
    let re = re_cached(&TO, r"(?:(?<![0-9&])|\b1|&)(>>?)\|?\s*(?!&)([^\s;&|)]+)|\|\s*tee\s+(-a\s+)?([^\s;&|)]+)");
    let m = re.captures(masked).ok().flatten()?;
    let g = m.get(2).or_else(|| m.get(4))?;
    let adds = m.get(1).is_some_and(|a| a.as_str() == ">>") || m.get(3).is_some();
    Some((seg.text[start + g.start()..start + g.end()].trim_matches(['"', '\'']).to_string(), adds))
}

/// How sure it is that a line would be in the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Sees {
    No,
    Maybe,
    Yes,
}

/// What is left of the output of a run.
#[derive(Debug, Clone, Copy)]
struct Through {
    /// The last line of a run that passed, and of one that failed.
    good: Sees,
    bad: Sees,
    /// The end of the output may be missing.
    cut: bool,
    /// All lines are there from some line on.
    end: bool,
}

const UNSURE: Through = Through { good: Sees::Maybe, bad: Sees::Maybe, cut: true, end: false };

/// Where a stage of a pipeline stands in its simple command.
fn stage(seg: &ShellSegment, n: usize) -> std::ops::Range<usize> {
    let start = if n == 0 { seg.text.trim_end().len() - after_keyword(&seg.text).len() } else { seg.pipes[n - 1] + 1 };
    start..seg.pipes.get(n).copied().unwrap_or(seg.text.len())
}

/// The words of each stage of a pipeline, from the stage `from` on.
fn stages(seg: &ShellSegment, from: usize) -> Vec<Vec<String>> {
    (from..=seg.pipes.len()).map(|n| shell_words(seg.text[stage(seg, n)].trim_start_matches('&'))).collect()
}

/// What the stages of a pipeline let through of the output of `tool`. `text` is what stands where they print.
fn through(stages: &[Vec<String>], tool: &str, text: &str) -> Through {
    let found = tool_of(tool);
    let quiet = found.is_some_and(|(t, _)| t.quiet);
    // The last lines of its runs, and whether it is sure that they are still there.
    type Ends = Vec<(&'static str, bool)>;
    let mut runs: Vec<[Ends; 2]> = SAMPLES.iter().filter(|s| s.0 == tool).map(|s| [s.1, s.2].map(|end| end.lines().map(|l| (l, true)).collect())).collect();
    let (mut sure, mut cut, mut end) = (true, false, true);
    let mut filters: Vec<Grep> = Vec::new();
    // Fewer lines than `tail` or `head` let through: they cut nothing off.
    let fits = |words: &[String], filters: &[Grep]| {
        let mine = |line: &str| filters.iter().all(|g| g.around || is(&g.pattern, line) == g.keeps);
        count(words).is_some_and(|n| text.lines().filter(|l| mine(l)).count() < n)
    };
    for words in stages {
        match words.first().map_or("", String::as_str) {
            "" | "cat" | "tee" | "less" | "more" | "strings" | "tr" | "uniq" | "nl" => {}
            "cut" if words.iter().any(|w| w.starts_with("-c1-") || w.starts_with("-c-") || w.starts_with("1-")) => {}
            "sed" if words.iter().skip(1).find(|w| !w.starts_with('-')).is_some_and(|w| w.starts_with("s/") || w.starts_with("s|")) => {}
            "tail" | "head" if fits(words, &filters) => {}
            // What only prints errors may end with something else.
            "tail" if !quiet => {
                let n = count(words).unwrap_or(usize::MAX);
                for lines in runs.iter_mut().flatten() {
                    let first = lines.len().saturating_sub(n);
                    lines[..first].iter_mut().for_each(|l| l.1 = false);
                }
                cut = true;
            }
            name @ ("tail" | "head") => (sure, cut, end) = (false, true, end && name == "tail"),
            name @ ("grep" | "egrep" | "rg") => {
                let Some(filter) = grep(name, &words[1..]).filter(|_| !runs.is_empty()) else { return UNSURE };
                for lines in runs.iter_mut().flatten() {
                    lines.retain_mut(|(line, sure)| {
                        let fits = !line.is_empty() && is(&filter.pattern, line) == filter.keeps;
                        *sure &= fits;
                        fits || filter.around
                    });
                }
                end = false;
                filters.push(filter);
            }
            // Whatever else a filter does, it treats both kinds of last lines alike.
            "awk" | "sed" | "perl" | "sort" => (sure, end) = (false, false),
            _ => return UNSURE,
        }
    }
    let known = |res: &[&Option<Regex>], lines: &Ends| lines.iter().filter(|(l, _)| res.iter().any(|re| Words::has(re, l))).map(|(_, s)| if *s && sure { Sees::Yes } else { Sees::Maybe }).max().unwrap_or(Sees::No);
    let seen = |(_, signs): (&Tool, &Words)| runs.iter().map(|[good, bad]| [known(&[&signs.good], good), known(&[&signs.bad, &signs.also], bad)]).collect();
    let mut seen: Vec<[Sees; 2]> = found.map(seen).unwrap_or_default();
    // It is not known which of its kinds a runner of JavaScript is. A `grep` that keeps both ends of one is meant for it.
    if seen.iter().any(|s| !s.contains(&Sees::No)) {
        seen.retain(|s| !s.contains(&Sees::No));
    }
    let of = |i: usize| match (seen.iter().map(|s| s[i]).min(), seen.iter().map(|s| s[i]).max()) {
        (Some(least), Some(most)) => if least == most { least } else { Sees::Maybe },
        _ => if sure { Sees::Yes } else { Sees::Maybe },
    };
    Through { good: if quiet && filters.is_empty() { Sees::Maybe } else { of(0) }, bad: of(1), cut, end }
}

/// How many lines `head` or `tail` lets through.
fn count(words: &[String]) -> Option<usize> {
    let mut args = words.iter().skip(1);
    while let Some(w) = args.next() {
        if matches!(w.as_str(), "-n" | "--lines") {
            return args.next()?.parse().ok();
        }
        if let Some(n) = w.strip_prefix("--lines=").or_else(|| w.strip_prefix("-n")).or_else(|| w.strip_prefix('-')) {
            return n.parse().ok();
        }
    }
    Some(10)
}

/// The words of a simple command as the shell reads them.
fn shell_words(text: &str) -> Vec<String> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (Some(q), _) if c == q => quote = None,
            (None | Some('"'), '\\') if chars.peek().is_some_and(|n| quote.is_none() || "\"\\$`".contains(*n)) => word.get_or_insert_default().extend(chars.next()),
            (None, _) if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// What a `grep` lets through.
struct Grep {
    pattern: Regex,
    /// It keeps the lines that fit, or all others.
    keeps: bool,
    /// It also keeps lines around them.
    around: bool,
}

/// Reads the arguments of a `grep`. None when it prints something else than whole lines.
fn grep(tool: &str, words: &[String]) -> Option<Grep> {
    let (mut keeps, mut any_case, mut extended, mut fixed, mut around) = (true, "", tool != "grep", false, false);
    let mut patterns: Vec<&str> = Vec::new();
    let mut args = words.iter();
    let mut plain = None;
    while let Some(w) = args.next() {
        match w.strip_prefix('-').filter(|f| !f.is_empty()) {
            None => {
                // The rest are files or redirections.
                plain.get_or_insert(w.as_str());
            }
            Some("e") => patterns.extend(args.next().map(String::as_str)),
            Some("A" | "B" | "C") => {
                around = true;
                args.next();
            }
            Some(long) if long.starts_with('-') => match long {
                "-invert-match" => keeps = false,
                "-ignore-case" => any_case = "(?i)",
                "-count" | "-quiet" | "-only-matching" => return None,
                _ => {}
            },
            Some(flags) => {
                for f in flags.chars() {
                    match f {
                        'v' => keeps = false,
                        'i' => any_case = "(?i)",
                        'E' | 'P' => extended = true,
                        'F' => fixed = true,
                        'A'..='C' => around = true,
                        'c' | 'q' | 'l' | 'L' | 'o' | 'n' | 'm' => return None,
                        _ => {}
                    }
                }
            }
        }
    }
    if patterns.is_empty() {
        patterns.push(plain?);
    }
    let all: Vec<String> = patterns.iter().map(|p| if fixed { fancy_regex::escape(p).into_owned() } else if extended { p.to_string() } else { basic(p) }).collect();
    Some(Grep { pattern: Regex::new(&format!("{any_case}(?:{})", all.join("|"))).ok()?, keeps, around })
}

/// A basic regular expression of `grep` in the usual form: there `\|` separates and `|` is a plain character.
fn basic(pattern: &str) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|n| "|()+?{}".contains(*n)) => out.extend(chars.next()),
            '\\' => {
                out.push(c);
                out.extend(chars.next());
            }
            '|' | '(' | ')' | '+' | '?' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Where the output of a check stands.
struct Spot {
    at: (usize, usize),
    left: Through,
    /// The file that it went to, and the simple command that names the file.
    into: Option<(String, usize)>,
}

fn spot(p: &Printed, h: &CheckHit, known: bool) -> Spot {
    let nowhere = |into| Spot { at: (0, 0), left: UNSURE, into };
    let Some(seg) = p.segs.get(h.seg) else { return Spot { at: (0, p.output.len()), ..nowhere(None) } };
    let (tool, mut stages_left) = (voice(h), stages(seg, h.stage + 1));
    let mut to = target(seg, if h.stage == 0 { 0 } else { seg.pipes[h.stage - 1] }).map(|t| (t, h.seg));
    for g in p.around(h.seg) {
        let end = &p.segs[g.to];
        to = to.or_else(|| target(end, g.end).map(|t| (t, g.to)));
        stages_left.extend(stages(end, end.pipes.iter().filter(|p| **p < g.end).count() + 1));
    }
    let mut at = p.range(h.seg);
    let mut into = None;
    if let Some(((file, adds), by)) = to {
        if file == "/dev/null" {
            return nowhere(None);
        }
        let shown = p.shows(&file, by + 1, tool);
        // What was in the file before may be of another run.
        into = (!adds).then_some((file, by));
        if let Some(i) = shown.filter(|_| known) {
            at = p.range(i);
            stages_left.extend(stages(&p.segs[i], 0));
        } else if !known || !p.segs[by].masked.contains("tee ") {
            return nowhere(into);
        }
    }
    let text = p.possible_lines(h.seg, at);
    let mut left = if !known || seg.background || seg.masked.contains("/dev/null") { UNSURE } else { through(&stages_left, tool, text) };
    // Told to be quiet, cargo and ruff print only what is wrong, and ruff without its last line.
    if matches!(tool, "cargo" | "ruff") && seg.masked.split_whitespace().any(|w| matches!(w, "-q" | "--quiet" | "-s" | "--silent")) {
        left.good = left.good.min(Sees::Maybe);
        if tool == "ruff" && !text.trim().is_empty() {
            left.bad = left.bad.min(Sees::Maybe);
        }
    }
    Spot { at, left, into }
}

/// Whether a command prints a file that it did not write, which may hold the results of another run.
pub fn shows_more(cmd: &str) -> bool {
    let p = Printed::of(cmd, None, Output::Unknown);
    let wrote = |i: usize, by: usize| target(&p.segs[by], 0).is_some_and(|(t, _)| name_of(&t).is_some_and(|n| names(&p.segs[i].text, n)));
    (0..p.segs.len()).any(|i| p.prints(i) && !(0..i).any(|by| wrote(i, by)))
}

/// Whether an exit status says that something stopped the command: a time limit, the user, or a `head` that had read
/// enough.
pub fn stopped(code: i64) -> bool {
    matches!(code, 124 | 130 | 137 | 141..=143)
}

/// How each check in `hits` ended, for a command that has ended with `exit`. Without `exit` it is still running, or
/// its record does not hold how it ended.
pub fn ended(cmd: &str, hits: &[CheckHit], exit: Option<i64>, output: Output) -> Vec<Ended> {
    let mut p = Printed::of(cmd, exit, output);
    p.separate_tests(hits);
    let known = !matches!(output, Output::Unknown);
    let spots: Vec<Spot> = hits.iter().map(|h| spot(&p, h, known)).collect();
    let followed = |h: &CheckHit| (h.seg + 1..p.segs.len()).any(|k| !p.segs[k].text.trim().is_empty() && p.chained(h.seg, k));
    let codes: Vec<Option<i64>> = hits.iter().map(|h| p.status(h).or(exit.filter(|code| h.exit_reliable && p.own(h, *code)))).collect();
    let failed: Vec<Option<bool>> = hits.iter().zip(&codes).map(|(h, code)| code.filter(|c| *c == 0 || !(stopped(*c) || matches!(c, 126 | 127) || followed(h))).map(|c| c != 0)).collect();
    let words: Vec<Said> = (0..hits.len()).map(|i| say(&p, hits, &spots, &failed, i)).collect();
    let mut out: Vec<Ended> = Vec::with_capacity(hits.len());
    for (i, h) in hits.iter().enumerate() {
        let Said { failed, still, kept, text, alone } = words[i];
        let after = followed(h);
        // `a && b`: `b` does not run when `a` failed, and has something to say only when `a` passed.
        let cut_off = (0..i).any(|j| out[j].end == End::Failed && p.decides(&hits[j]) && p.chained(hits[j].seg, h.seg));
        let went_on = || p.decides(h) && (i + 1..hits.len()).any(|j| words[j].failed.is_some() && spots[j].at == spots[i].at && p.chained(h.seg, hits[j].seg));
        let absent = |code: Option<i64>| p.segs.get(h.seg).is_some_and(|s| absent(s, h.stage, code.filter(|_| !after), text));
        let end = match (codes[i], failed) {
            _ if cut_off || kept => End::NeverRan,
            (Some(1), None) if p.missing_tool(h) => End::NeverRan,
            // A runner's own failure summary always counts.
            (Some(0), Some(true)) if h.kind == "test" && alone => End::Failed,
            (Some(0), _) => End::Passed,
            (_, Some(true)) => End::Failed,
            (Some(code), _) if stopped(code) => End::Unknown,
            // `check && other` fails with the status of the other one when the check itself passed.
            (Some(_), Some(false)) if after => End::Passed,
            (code, None) if absent(code) => End::NeverRan,
            (Some(_), None) if after && (still || went_on()) => End::Passed,
            (Some(_), _) => End::Failed,
            (None, Some(false)) => End::Passed,
            (None, None) if still || went_on() => End::Passed,
            (None, None) => End::Unknown,
        };
        // Cargo and dotnet print separate totals. A clipped tail may show only an empty final binary.
        let partial = !p.whole || spots[i].left.cut || !spots[i].left.end;
        let tests = if h.kind == "test" && alone {
            tests_ran(text).filter(|&n| n > 0 || !partial || !matches!(h.runner, "cargo test" | "dotnet test"))
        } else {
            None
        };
        let quiet = if end == End::Unknown && h.runner == "script" && h.kind != "test" && p.whole && text.trim().is_empty() && !exit.is_some_and(stopped) {
            TOOLS.iter().filter(|t| t.quiet && super::checks::does(h.kind, |runner| runner == t.runner)).find_map(|t| {
                let tool = CheckHit { runner: t.runner, ..h.clone() };
                (spot(&p, &tool, true).left.bad == Sees::Yes).then_some(t.runner)
            })
        } else {
            None
        };
        out.push(Ended { end, quiet, tests, into: None });
    }
    for (i, spot) in spots.iter().enumerate() {
        let Some((file, by)) = &spot.into else { continue };
        // A later check of the same command may have written over it.
        if !spots[i + 1..].iter().any(|s| s.into.as_ref().is_some_and(|(f, b)| f == file && b != by)) {
            out[i].into = Some(file.clone());
        }
    }
    out
}

/// What the output says about a check.
#[derive(Clone, Copy)]
struct Said<'a> {
    /// A line says that it failed, or that it passed.
    failed: Option<bool>,
    /// No line does, and a failure would have left one.
    still: bool,
    /// Another one kept it from starting.
    kept: bool,
    /// The part of the output that is about the check, and whether nothing else printed there.
    text: &'a str,
    alone: bool,
}

/// `known` is what the exit status of each check says, where it is its own.
fn say<'a>(p: &Printed<'a>, hits: &[CheckHit], spots: &[Spot], known: &[Option<bool>], i: usize) -> Said<'a> {
    // cargo tells in the same words what it built, whatever for.
    let group = |j: usize| if hits[j].runner == "cargo test" { "cargo" } else { voice(&hits[j]) };
    let (h, at) = (&hits[i], spots[i].at);
    let text = &p.output[at.0..at.1];
    let near: Vec<usize> = (0..hits.len()).filter(|j| spots[*j].at == at).collect();
    let peers: Vec<usize> = near.iter().copied().filter(|j| group(*j) == group(i)).collect();
    let alone = near.len() < 2;
    let test = h.kind == "test";
    let script = by_name(h) && !test;
    let theirs: Vec<&CheckHit> = near.iter().filter(|j| **j != i).map(|j| &hits[*j]).collect();
    // What its name tells is all that is known of it. `stopped`: a script here has failed, maybe this one.
    let by_kind = |stopped: bool| {
        by_name(h).then(|| said_by_kind(text, h.kind, &theirs)).flatten().filter(|failed| *failed || !stopped)
    };
    let words = || if !script {
        said(h.runner, h.kind, text, alone).or_else(|| (h.runner == "js test" && spots[i].left.end && nothing_failed(text)).then_some(false))
    } else {
        let names: Vec<&str> = theirs.iter().map(|h| script_name(h)).collect();
        said_by_parts(text, p.whole && spots[i].left.bad == Sees::Yes, script_name(h), &names).or_else(|| {
            if peers.len() > 1 {
                return by_kind(script_failed(text));
            }
            let last = (h.seg + 1..p.segs.len()).all(|k| p.segs[k].text.trim().is_empty() || p.range(k) != p.range(h.seg));
            said_by_script(text, &theirs, last)
        })
    };
    let all = || Said { failed: words(), still: false, kept: false, text, alone };
    let Some((tool, own)) = tool_of(voice(h)) else { return all() };
    let lines = if group(i) == "cargo" {
        let of = |name: &str, build: bool| tool_of(name).map(|(_, w)| w.ends(text, !build, build)).unwrap_or_default();
        let mut lines = of("cargo", true);
        lines.retain(|l| !["`test` profile", "`bench` profile"].iter().any(|w| text[l.at.0..l.at.1].contains(w)));
        lines.extend(of("cargo test", false));
        lines.sort_unstable_by_key(|l| l.at);
        lines
    } else {
        own.ends(text, test || tool.quiet, false)
    };
    // What only a failure prints, though it is not its last line.
    let wrong = !test && !tool.quiet && Words::has(&own.also, text);
    let runs: Vec<Run> = (0..peers.len()).map(|n| Run { failed: known[peers[n]], ..run(p, &hits[peers[n]], &spots[peers[n]], text, peers.get(n + 1).map(|j| &hits[*j])) }).collect();
    // `make: *** [lint] Error 1` names the run that it is about, unless that was a part of another one.
    let named = |line: &str| runs.iter().position(|r| !r.name.is_empty() && blamed(line) == Some(r.name));
    let lines: Vec<Line> = lines.into_iter().map(|l| Line { of: named(&text[l.at.0..l.at.1]), ..l }).collect();
    if peers.len() < 2 {
        let all = all();
        let still = all.failed.is_none() && !test && !wrong && p.whole && lines.is_empty() && runs[0].leaves(&[], false) && !runs[0].leaves(&[], true);
        return Said { still, ..all };
    }
    let nth = peers.iter().position(|j| *j == i).unwrap_or(0);
    let mut ways = if lines.len() > 60 { vec![Vec::new(); peers.len()] } else { ways(&runs, &lines) };
    let clear = |ways: &[Way]| ways.first().is_some_and(|w| w.0.is_some() && ways.iter().all(|v| v.0 == w.0 && v.1 < v.2));
    let only = ways.iter().filter(|w| !clear(w)).count() == 1;
    let ways = ways.swap_remove(nth);
    let bad = lines.iter().any(|l| l.bad && l.of.is_none_or(|of| of == nth));
    let is_all = |failed: bool| !ways.is_empty() && ways.iter().all(|w| w.0 == Some(failed));
    let spoke = ways.iter().all(|w| w.1 < w.2);
    let failed = match () {
        // Something else has printed here too.
        _ if ways.is_empty() && !test && bad => None,
        _ if ways.is_empty() => if test && bad { Some(true) } else { (lines.len() >= peers.len()).then_some(false) },
        _ if is_all(true) && spoke => Some(true),
        _ if is_all(false) && spoke => Some(false),
        // `check || check`: the second one passed, or the first one did.
        _ if nth > 0 && runs[nth - 1].stops == Some(false) && ways.iter().all(|w| w.0.is_none() || (w.0 == Some(false) && w.1 < w.2)) && ways.iter().any(|w| w.0.is_some()) => Some(false),
        _ if wrong && only => Some(true),
        // One of them failed, and nobody can tell which.
        _ if test && ways.iter().any(|w| w.0 == Some(true) && lines[w.1..w.2].iter().any(|l| l.bad)) => Some(true),
        _ => by_kind(bad),
    };
    let still = failed.is_none() && is_all(false) && !test && !wrong && p.whole;
    let kept = !ways.is_empty() && ways.iter().all(|w| w.0.is_none());
    match ways.first().filter(|w| spoke && ways.iter().all(|v| v == *w)) {
        Some((_, from, to)) => {
            let from = if *from == 0 { 0 } else { lines[from - 1].at.1 };
            Said { failed, still, kept, text: &text[from..lines[to - 1].at.1], alone: true }
        }
        None => Said { failed, still, kept, text, alone: false },
    }
}

/// How many last lines a run has.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Parts {
    /// One, though a failure may repeat it.
    One,
    /// One for each part, up to the first that failed.
    First,
    /// One for each part.
    All,
}

/// A run among others that end with the same words.
#[derive(Debug)]
struct Run<'a> {
    /// The target or script that it runs.
    name: &'a str,
    /// What its exit status says.
    failed: Option<bool>,
    left: Through,
    parts: Parts,
    build: bool,
    /// Everything between it and the next run has to pass before that one starts.
    linked: bool,
    /// The next run does not start when this one failed, or when it passed.
    stops: Option<bool>,
    /// The shell did not find it.
    absent: bool,
}

fn run<'a>(p: &Printed, h: &'a CheckHit, spot: &Spot, text: &str, next: Option<&CheckHit>) -> Run<'a> {
    let linked = next.is_some_and(|n| p.chained(h.seg, n.seg));
    let or = next.is_some_and(|n| p.segs[h.seg].sep_after == Some(Sep::Or) && p.before(n.seg) == Some(h.seg));
    let parts = match voice(h) {
        _ if p.again[h.seg] => Parts::All,
        "cargo test" if !p.segs[h.seg].text.contains("--no-fail-fast") => Parts::First,
        "cargo test" | "js test" | "go test" | "js build" | "biome" | "cmake" => Parts::All,
        _ => Parts::One,
    };
    let name = if matches!(h.runner, "script" | "target") { script_name(h) } else { "" };
    Run { name, failed: None, left: spot.left, parts, build: voice(h) == "cargo", linked, stops: (p.decides(h) && (linked || or)).then_some(linked), absent: absent(&p.segs[h.seg], h.stage, None, text) }
}

impl Run<'_> {
    /// Whether it can have left just these lines when it passed, or when it failed.
    fn leaves(&self, lines: &[Line], failed: bool) -> bool {
        let lines = match lines {
            // cargo builds before it tests, and may say so.
            [first, rest @ ..] if !self.build && first.build && !first.bad => rest,
            _ => lines,
        };
        let (n, bad) = (lines.len(), lines.iter().filter(|l| l.bad).count());
        if lines.iter().any(|l| l.build != self.build) {
            // The tests did not compile.
            return failed && !self.build && bad == n && lines.iter().all(|l| l.build);
        }
        let many = self.parts != Parts::One;
        match (failed, bad) {
            (false, 0) if n == 0 => self.left.good != Sees::Yes,
            (false, 0) => self.left.good != Sees::No && (n == 1 || many),
            (false, _) => false,
            (true, 0) => self.left.bad != Sees::Yes && (n == 0 || (many && (self.left.cut || self.left.bad == Sees::No))),
            (true, _) => bad == n || self.parts == Parts::All || (many && lines[n - bad..].iter().all(|l| l.bad)),
        }
    }
}

/// Whether a run failed, and which lines are its own. One that did not start has no result and no lines.
type Way = (Option<bool>, usize, usize);

/// The ways in which runs can share the lines between them, one after another.
fn ways(runs: &[Run], lines: &[Line]) -> Vec<Vec<Way>> {
    let n = lines.len();
    // From the line `j` on, for a run that another one kept from starting or not: where it ends and what comes next.
    let next = |i: usize, j: usize, kept: bool| {
        let mut all: Vec<(usize, bool, Option<bool>)> = Vec::new();
        if kept || runs[i].absent {
            all.push((j, if kept { runs[i].linked } else { runs[i].stops == Some(true) }, None));
            return all;
        }
        for k in j..=n {
            for failed in [false, true] {
                let mine = runs[i].failed.is_none_or(|f| f == failed) && lines[j..k].iter().all(|l| l.of.is_none_or(|of| of == i));
                if mine && runs[i].leaves(&lines[j..k], failed) {
                    all.push((k, runs[i].stops == Some(failed), Some(failed)));
                }
            }
        }
        all
    };
    let states = || vec![[false; 2]; n + 1];
    let mut ahead = vec![states()];
    ahead[0][0][0] = true;
    for i in 0..runs.len() {
        let mut then = states();
        for (j, kept) in (0..=n).flat_map(|j| [(j, false), (j, true)]).filter(|(j, kept)| ahead[i][*j][usize::from(*kept)]) {
            next(i, j, kept).iter().for_each(|(k, kept, _)| then[*k][usize::from(*kept)] = true);
        }
        ahead.push(then);
    }
    let mut after = states();
    after[n] = [true; 2];
    let mut out = vec![Vec::new(); runs.len()];
    for i in (0..runs.len()).rev() {
        let mut before = states();
        for (j, kept) in (0..=n).flat_map(|j| [(j, false), (j, true)]).filter(|(j, kept)| ahead[i][*j][usize::from(*kept)]) {
            for (k, then, failed) in next(i, j, kept) {
                if after[k][usize::from(then)] {
                    before[j][usize::from(kept)] = true;
                    out[i].push((failed, j, k));
                }
            }
        }
        after = before;
    }
    out
}

/// Whether the shell did not find what this check should run, or what wraps it, such as `timeout` on macOS.
fn absent(seg: &ShellSegment, n: usize, code: Option<i64>, text: &str) -> bool {
    static PROGRAM: OnceLock<Regex> = OnceLock::new();
    static NAMED: OnceLock<Regex> = OnceLock::new();
    if matches!(code, Some(126 | 127)) || never_started(code, text) {
        return true;
    }
    let has = |re: &Regex, fits: &dyn Fn(&str) -> bool| re.captures_iter(text).flatten().any(|c| (1..c.len()).find_map(|i| c.get(i)).is_some_and(|m| fits(m.as_str())));
    let program = re_cached(
        &PROGRAM,
        concat!(
            r"(?m)(?:command not found|no such file or directory): (\S+)\s*$|(?:^|[ :])([^\s:]+): (?:command not found|not found|No such file or directory)\s*$",
            r"|^\S*python[\d.]*: No module named (\S+)\s*$|^error: Failed to spawn: `([^`]+)`",
        ),
    );
    let named = re_cached(
        &NAMED,
        concat!(
            r"(?m)\bMissing script: \x22?([^\x22\s]+)|No rule to make target [`'\x22]([^`'\x22]+)|^error: no such (?:command|subcommand): `?([^`\s]+)",
            r"|^error Command \x22([^\x22]+)\x22 not found|^error: Script not found \x22?([^\x22\s]+)",
        ),
    );
    let at = stage(seg, n);
    has(program, &|name| started(&seg.text[at.clone()], &seg.masked[at.clone()]).contains(&name)) || has(named, &|name| seg.text.contains(name))
}

/// What a later command shows of `file`. None when it does not print it, or prints other files beside it.
pub fn shown<'a>(file: &str, cmd: &str, output: &'a str) -> Option<&'a str> {
    cmd.contains(name_of(file)?).then(|| part_of(&Printed::of(cmd, None, Output::Part(output)), file, "").map(|(_, text)| text)).flatten()
}

fn part_of<'a>(p: &Printed<'a>, file: &str, tool: &str) -> Option<((usize, usize), &'a str)> {
    let seg = p.shows(file, 0, tool)?;
    let at = p.range(seg);
    let text = &p.output[at.0..at.1];
    if let Some(from) = name_of(file).and_then(|n| text.find(&format!("{n} <=="))) {
        // `tail a.log b.log` puts the name above each.
        let text = &text[from..];
        return Some((at, &text[..text.find("\n==> ").unwrap_or(text.len())]));
    }
    let same = |i: usize| names(&p.segs[i].text, name_of(file).unwrap_or(file));
    (0..p.segs.len()).all(|i| i == seg || p.range(i) != at || !p.prints(i) || same(i)).then_some((at, text))
}

/// The part of a later command's output that belongs to a check's log file. Another check of the same
/// family running in that command can print the same lines, so do not attribute them to the earlier run.
pub fn seen_later<'a>(runner: &str, file: &str, cmd: &str, hits: &[CheckHit], output: &'a str) -> Option<&'a str> {
    let p = Printed::of(cmd, None, Output::Part(output));
    let (at, text) = part_of(&p, file, family(runner))?;
    if hits.iter().any(|h| family(h.runner) == family(runner) && p.range(h.seg) == at) {
        return None;
    }
    Some(text)
}

/// Whether a command writes to `file`, so that it no longer holds just what an earlier check printed.
pub fn writes(cmd: &str, file: &str) -> bool {
    let Some(name) = name_of(file).filter(|n| cmd.contains(n)) else { return false };
    split_shell(&strip_heredocs(cmd)).iter().any(|s| target(s, 0).is_some_and(|(t, _)| name_of(&t) == Some(name)))
}

/// The text of a file as a client's own tool shows it, without the numbers of the lines.
pub fn unnumbered(content: &str) -> Cow<'_, str> {
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    re_cached(&NUMBER, r"(?m)^\s*\d+(?:\t|→|\| )").replace_all(content, "")
}

/// A later read may show the result, the count, or both.
pub fn read_file(runner: &str, kind: &str, content: &str) -> (Option<bool>, Option<usize>) {
    let text = unnumbered(content);
    let tests = (kind == "test").then(|| tests_ran(&text)).flatten();
    (said(runner, kind, &text, true), tests)
}

/// Whether an answer without an exit status can mean that the command never ran, because the user, a rule or a hook
/// refused it. One that was stopped did run.
pub fn refused(output: &str) -> bool {
    !["interrupted by user", "timed out", "abort", "killed"].iter().any(|w| output.contains(w))
}

/// Whether the shell found nothing to run: a missing tool or script says nothing about the code.
pub fn never_started(exit: Option<i64>, output: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    exit.is_some_and(|e| e != 0)
        && (matches!(exit, Some(126 | 127))
            || is(
                RE.get_or_init(|| {
                    ascii(concat!(
                        r"(?m)^\S*python[\d.]*: No module named \S+$|: command not found$|^(?:zsh|sh|bash): .*(?:not found|no such file or directory)|\bMissing script: ",
                        r"|ERR_PNPM_NO_SCRIPT|^error: no such (?:command|subcommand): |^error: Script not found |could not determine executable to run|executable file not found in|^error Command \x22[^\x22]+\x22 not found",
                        r"|No rule to make target|^error: Justfile does not contain recipe"
                    ))
                }),
                output,
            ))
}

/// Lines a test runner prints only when tests failed: cargo, pytest, unittest, go, jest, vitest and
/// `node --test` summaries.
pub fn runner_failure_summary(out: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    is(
        RE.get_or_init(|| {
            ascii(concat!(
                r"(?m)\btest result:\s*FAILED\b|\berror: \d+ targets? failed\b|\berror: test failed, to rerun\b",
                r"|^=+[^\n]*\b[1-9]\d*\s+(?:failed|errors?)\b|^[^\n]*\b[1-9]\d*\s+(?:failed|errors?)\b[^\n]*\bin\s+[\d.]+m?s\b",
                r"|\bFAILED\s*\((?:failures|errors)=|^FAILED\s+\S+::\S+",
                r"|^\s*---\s+FAIL:\s+\S+|^FAIL\t\S+|^FAIL:\s+\S+\s+\(|^\s*FAIL\s+\S+(?:/\S+|\.(?:[cm]?[jt]sx?|py|rs|go|spec|test)\b)",
                r"|^\s*Tests?:?\s+[^\n]*\b[1-9]\d*\s+failed\b|^(?:#|ℹ)\s*fail\s+[1-9]",
                r"|^\s*[1-9]\d* failing\b|^\d+ (?:examples?|tests?|runs),[^\n]*\b[1-9]\d* (?:failures?|errors)\b|^FAILURES!$|^Tests: \d+,[^\n]*(?:Failures|Errors): [1-9]",
                r"|^BUILD FAILED\b|\bBUILD FAILURE$|^Failed!\s+-\s+Failed:\s+[1-9]|\bExecuted \d+ tests?, with [1-9]\d* failures?\b|\b[1-9]\d* tests? failed out of \d+",
                r"|^\*\* TEST FAILED \*\*|^\s+[1-9]\d* failed$|^Executed \d+ out of \d+ tests?: [^\n]*\b[1-9]\d* fails?\b",
            ))
        }),
        out,
    )
}

/// What test output says: Some(false) failed, Some(true) passed, None nothing. A runner's failure summary
/// wins over a passing one; looser signs of failure, which other commands also print, count only when no
/// passing summary is there.
pub fn looks_like_test_pass_output(out: &str) -> Option<bool> {
    static WEAK_FAIL: OnceLock<Regex> = OnceLock::new();
    static TEST_PASS: OnceLock<Regex> = OnceLock::new();
    if runner_failure_summary(out) {
        return Some(false);
    }
    let pass_re = TEST_PASS.get_or_init(|| ascii(
        r"(?s)\bRan\s+\d+\s+tests?\s+in\b.*?\bOK\b|\btest result:\s*ok\.\s*\d+\s+passed|\b\d+\s+passed\b[^\n]{0,40}\bin\s+\d|\bALL\s+PASS\b|(?m:^\s*Tests:?\s+(?:\d+ (?:skipped|todo), |\d+ (?:skipped|todo) \| )*\d+ passed\b|^(?:#|ℹ) fail 0$|^\s*\d+ passing\b|^\s+\d+ passed(?: \([\d.]+m?s\))?$|^\d+ (?:examples?|tests?|runs), (?:\d+ assertions, )?0 failures\b|^OK \(\d+ tests?\b|^BUILD SUCCESSFUL\b|\bBUILD SUCCESS$|^Passed!\s+-\s+Failed:\s+0\b|\bExecuted \d+ tests?, with 0 failures\b|^100% tests passed\b|^\*\* TEST SUCCEEDED \*\*|^ok\s+\S+\s+(?:[\d.]+s|\(cached\))|^PASS$)|\b3/3\b[^\n]{0,40}\b(?:pass|ok)",
    ));
    let weak_fail = WEAK_FAIL.get_or_init(|| ascii(r"\bAssertionError\b|\berror: could not compile\b|\b[1-9]\d*\s+(?:failed|errors?)\b"));
    if is(pass_re, out) {
        Some(true)
    } else if is(weak_fail, out) {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oversight::checks::classify_checks_in_cmd;
    use crate::oversight::config::OversightConfig;

    /// How the checks of a command ended: `+` passed, `-` failed, `~` unknown, `x` never ran.
    fn tells(cmd: &str, exit: i64, output: &str) -> String {
        marks(&ended(cmd, &classify_checks_in_cmd(cmd), Some(exit), Output::Whole(output)))
    }

    fn marks(all: &[Ended]) -> String {
        all.iter().map(|e| match e.end {
            End::Passed => '+',
            End::Failed => '-',
            End::Unknown => '~',
            End::NeverRan => 'x',
        }).collect()
    }

    fn all_tell(cases: &[(&str, i64, &str, &str)]) {
        let wrong: Vec<String> = cases.iter().filter(|(cmd, exit, out, want)| tells(cmd, *exit, out) != *want).map(|(cmd, exit, out, want)| format!("{cmd} [{exit}] {out:?}: {} for {want}", tells(cmd, *exit, out))).collect();
        assert!(wrong.is_empty(), "\n{}\n", wrong.join("\n"));
    }

    #[test]
    fn the_exit_status_decides_when_it_is_the_checks_own() {
        all_tell(&[
            ("pytest -q", 0, "", "+"),
            ("pytest -q", 1, "", "-"),
            ("cargo clippy", 0, "", "+"),
            ("cd web && npm run build", 1, "", "-"),
            ("ruff check . && pytest -q", 0, "", "++"),
            // A runner's own failure summary always counts.
            ("pytest -q", 0, "1 failed, 4 passed in 0.30s", "-"),
            ("cargo test --no-fail-fast 2>&1 | tail -5", 0, "test result: ok. 1 passed; 0 failed\n\nerror: 1 target failed:\n    `--lib`", "-"),
            ("npm test", 0, " PASS  src/v.test.ts\n  ✓ reports 2 errors for a row (1 ms)\n\nTests:       2 passed, 2 total", "+"),
            // `mypy src; pytest` ends with the status of pytest.
            ("mypy src; pytest -q", 0, "Found 2 errors in 1 file (checked 3 source files)\n5 passed in 0.12s", "-+"),
            // What stands behind the check failed, not the check.
            ("cargo test && git push", 1, "test result: ok. 4 passed; 0 failed\nerror: failed to push some refs", "+"),
            ("npm run build && npm run deploy", 1, "✓ built in 1.20s\nnpm error code 1", "+"),
            // The second one never ran.
            ("cargo clippy -- -D warnings && cargo test", 101, "error: unused variable: `x`\nerror: could not compile `demo` (lib) due to 1 previous error", "-x"),
            ("tsc --noEmit && eslint .", 2, "src/a.ts(3,5): error TS2322: Type 'string' is not assignable to type 'number'.", "-x"),
            ("tsc --noEmit && eslint .", 1, "/w/a.js\n  1:7  error  'x' is never used  no-unused-vars\n\n✖ 1 problem (1 error, 0 warnings)", "+-"),
            ("cargo build && cargo clippy", 101, "    Finished `dev` profile [unoptimized] target(s) in 0.20s\nerror: could not compile `demo` (lib) due to 1 previous error", "+-"),
            ("cargo build && cargo clippy", 101, "error: could not compile `demo` (lib) due to 1 previous error", "-x"),
        ]);
    }

    #[test]
    fn a_result_that_belongs_to_something_else_stays_unknown() {
        all_tell(&[
            ("pytest -q | tail -3", 0, "", "~"),
            ("cargo clippy || true", 0, "", "~"),
            // A later command can fail by itself.
            ("cargo build --release 2>&1 | tail -1; pkill -f missing", 1, "Compiling", "~"),
            ("cargo test > /dev/null 2>&1; true", 0, "", "~"),
            ("cargo test > /tmp/t.log 2>&1; true", 0, "", "~"),
            ("ruff check . | wc -l", 0, "12", "~"),
            ("npm run lint 2>&1 | tail -4", 0, "> demo@1.0.0 lint\n> node scripts/lint.mjs", "~"),
            // One test run says that it passed, and there were two.
            ("pytest tests/a.py | grep passed; pytest tests/b.py | grep passed", 0, "4 passed in 0.10s", "~~"),
            // `tail` lets the last line through, so this one is of the second run.
            ("cargo test -p a | awk 1; cargo test -p b | tail -3", 0, "test result: ok. 4 passed; 0 failed", "~+"),
            ("pytest tests/a.py | tail -1; pytest tests/b.py | tail -1", 0, "1 failed, 42 passed in 0.03s", "--"),
            // A run that was stopped has only a failure to tell.
            ("cargo test", 143, "test result: ok. 4 passed; 0 failed", "~"),
            ("cargo test", 124, "test result: FAILED. 3 passed; 1 failed", "-"),
            ("cargo test 2>&1 | tail -5", 143, "Command timed out after 2m 0.0s", "~"),
        ]);
        let hits = classify_checks_in_cmd("pytest -q");
        assert_eq!(marks(&ended("pytest -q", &hits, None, Output::Whole(""))), "~");
        // Without its output, silence means nothing.
        let hits = classify_checks_in_cmd("tsc --noEmit | head");
        for (exit, output, want) in [(Some(0), Output::Unknown, "~"), (Some(0), Output::Part(""), "~"), (None, Output::Whole(""), "~"), (Some(0), Output::Whole(""), "+")] {
            assert_eq!(marks(&ended("tsc --noEmit | head", &hits, exit, output)), want, "{exit:?} {output:?}");
        }
    }

    #[test]
    fn the_last_line_tells_how_a_piped_check_ended() {
        for (cmd, passed, failed) in [
            ("npx vitest run", " Test Files  3 passed (3)\n      Tests  41 passed (41)", " Test Files  1 failed | 2 passed (3)\n      Tests  1 failed | 40 passed (41)"),
            ("npx jest", "Tests:       2 skipped, 12 passed, 14 total", "Tests:       1 failed, 12 passed, 13 total"),
            ("npx jest a", "Test Suites: 2 passed, 2 total\nTests:       12 passed, 12 total", "Test Suites: 1 failed, 1 passed, 2 total\nTests:       12 passed, 12 total"),
            ("node --test", "ℹ pass 9\nℹ fail 0", "ℹ pass 8\nℹ fail 1"),
            ("npx mocha", "  24 passing (1s)", "  23 passing (1s)\n  1 failing"),
            ("npx playwright test", "  12 passed (3.2s)", "  1 failed\n  11 passed (3.2s)"),
            ("bundle exec rspec", "31 examples, 0 failures", "31 examples, 2 failures"),
            ("vendor/bin/phpunit", "OK (18 tests, 40 assertions)", "FAILURES!\nTests: 18, Assertions: 40, Failures: 1."),
            ("./gradlew test", "BUILD SUCCESSFUL in 4s", "BUILD FAILED in 4s"),
            ("./gradlew assemble", "BUILD SUCCESSFUL in 4s", "BUILD FAILED in 4s"),
            ("mvn test", "[INFO] BUILD SUCCESS", "[INFO] BUILD FAILURE"),
            ("dotnet test", "Passed!  - Failed:     0, Passed:    12, Skipped:     0, Total:    12", "Failed!  - Failed:     1, Passed:    11, Skipped:     0, Total:    12"),
            ("swift test", "Executed 6 tests, with 0 failures (0 unexpected) in 0.1 seconds", "Executed 6 tests, with 1 failure (0 unexpected) in 0.1 seconds"),
            ("ctest", "100% tests passed, 0 tests failed out of 22", "91% tests passed, 2 tests failed out of 22"),
            ("mix test", "12 tests, 0 failures", "12 tests, 1 failure"),
            ("go test ./...", "ok  \tacme/billing\t0.412s", "FAIL\tacme/billing\t0.412s"),
            ("xcodebuild test -scheme App", "** TEST SUCCEEDED **", "** TEST FAILED **"),
            ("cargo test", "test result: ok. 4 passed; 0 failed", "test result: FAILED. 3 passed; 1 failed"),
            ("cargo nextest run", "     Summary [   0.105s] 12 tests run: 12 passed, 0 skipped", "     Summary [   0.105s] 12 tests run: 11 passed, 1 failed, 0 skipped"),
            ("pytest", "4 passed in 0.12s", "1 failed, 3 passed in 0.12s"),
            ("python3 -m unittest", "OK", "FAILED (failures=1)"),
            ("python3 -m unittest tests.a", "Ran 3 tests in 0.1s\n\nOK (skipped=1)", "FAILED (errors=2, skipped=1)"),
            ("cargo build", "    Finished `release` profile [optimized] target(s) in 12.31s", "error: could not compile `demo` (lib) due to 2 previous errors; 1 warning emitted"),
            ("cargo clippy", "warning: `demo` (lib) generated 1 warning\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.31s", "error[E0308]: mismatched types\n --> src/lib.rs:3:5"),
            ("cargo check --message-format short", "    Finished dev [unoptimized + debuginfo] target(s) in 0.31s", "src/lib.rs:3:5: error[E0308]: mismatched types"),
            ("ruff check .", "All checks passed!", "Found 3 errors.\n[*] 2 fixable with the `--fix` option."),
            ("ruff check --fix .", "Found 2 errors (2 fixed, 0 remaining).", "Found 3 errors (1 fixed, 2 remaining)."),
            ("mypy src", "Success: no issues found in 12 source files", "src/a.py:3: error: Name \"x\" is not defined  [name-defined]\nFound 1 error in 1 file (checked 12 source files)"),
            ("pyright", "0 errors, 1 warning, 0 informations", "2 errors, 0 warnings, 0 informations"),
            ("npx vite build", "✓ built in 1.42s", "error during build:\nRollupError: Could not resolve \"./x\""),
            ("npx next build", " ✓ Compiled successfully in 2.1s\n   Generating static pages (5/5)", " ✓ Compiled successfully in 2.1s\nFailed to compile.\n\n./app/page.tsx:3:5"),
            ("npm run build", "> demo@1.0.0 build\n> vite build\n\n✓ built in 1.42s", "npm error Lifecycle script `build` failed with error:"),
            ("pnpm lint", "> eslint .", "✖ 3 problems (1 error, 2 warnings)\n ELIFECYCLE  Command failed with exit code 1."),
            ("make lint", "ruff check .\nAll checks passed!", "make: *** [lint] Error 1"),
            ("golangci-lint run", "0 issues.", "a.go:3:5: ineffassign (x)\n1 issues:\n* ineffassign: 1"),
            ("swift build", "Build complete! (2.31s)", "error: emit-module command failed with exit code 1"),
            ("npx biome check .", "Checked 14 files in 9ms. No fixes applied.", "Checked 14 files in 9ms. No fixes applied.\nFound 2 errors."),
        ] {
            let end = |out: &str| tells(&format!("{cmd} 2>&1 | tail -5"), 0, out);
            assert_eq!((end(passed).as_str(), end(failed).as_str()), ("+", "-"), "{cmd}");
            let quiet = matches!(cmd, "pnpm lint" | "make lint" | "golangci-lint run");
            assert!(quiet || end("compiling ...") == "~", "{cmd}");
        }
    }

    #[test]
    fn the_silence_of_a_quiet_tool_is_a_pass() {
        all_tell(&[
            ("npx tsc --noEmit 2>&1 | tail -3; npm test", 0, "\n> demo@1.0.0 test\n> vitest run\n\n      Tests  3 passed (3)\n", "++"),
            ("npx tsc --noEmit 2>&1 | tail -3; node --test", 0, "a.ts(1,1): error TS1005: ';' expected.\n✔ adds\nℹ tests 1\nℹ fail 0\n", "-+"),
            ("npx eslint . 2>&1 | tail -3; npx jest", 0, "PASS test/a.test.js\nTest Suites: 1 passed, 1 total\nTests: 1 passed, 1 total\n", "++"),
            ("npx eslint . > lint.log 2>&1; tail -20 lint.log; command -v npx > /dev/null && npx jest 2>&1 | tail -20", 0, "✖ 1 problem (1 error, 0 warnings)\nPASS test/a.test.js\nTests: 1 passed, 1 total\n", "-+"),
            ("cat README.md; tsc --noEmit > t.log 2>&1; tail -3 t.log; node --test", 0, "# Demo\n\n## Notes\nRun locally\n✔ adds\nℹ tests 1\nℹ fail 0\n", "++"),
            ("cat README.md; tsc --noEmit > t.log 2>&1; tail -3 t.log; node --test", 0, "# Demo\n\n## Notes\na.ts(1,1): error TS1005: ';' expected.\n✔ adds\nℹ tests 1\nℹ fail 0\n", "-+"),
            ("cat README.md; tsc --noEmit > t.log 2>&1; tail -2 t.log; node --test", 0, "# Demo\n  line one\n  line two\n✔ adds\nℹ tests 1\nℹ fail 0\n", "~+"),
            ("npm run build | tail -2; npm test", 0, "✓ built in 58ms\n\n> demo@1.0.0 test\n> vitest run\n\n      Tests  3 passed (3)\n", "++"),
            ("cargo clippy 2>&1 | head -3; cargo test", 0, "    Finished `dev` profile in 0.1s\n    Finished `test` profile in 0.1s\nrunning 3 tests\ntest result: ok. 3 passed; 0 failed", "++"),
            ("npx tsc --noEmit 2>&1 | head -20", 0, "", "+"),
            ("npx tsc --noEmit 2>&1 | head -20", 0, "src/a.ts(1,1): error TS1005: ';' expected.", "-"),
            ("npx eslint src; git log --oneline -3", 0, "a1b2c3 Fix the cap\nd4e5f6 Add the cap", "+"),
            // Fewer lines than `tail` lets through, so nothing was cut off.
            ("go vet ./... 2>&1 | tail -3; go test ./... 2>&1 | tail -3", 0, "ok  \tacme/billing\t0.412s", "++"),
            ("go vet ./... 2>&1 | tail -1; go test ./... 2>&1 | tail -3", 0, "ok  \tacme/billing\t0.412s", "~+"),
            ("go vet ./...; go test ./... 2>&1 | tail -3", 0, "# acme/billing\n./a.go:3:5: unreachable code\nok  \tacme/billing\t0.412s", "-+"),
            ("node --check a.mjs; node --check b.mjs; echo done", 0, "done", "++"),
            ("for f in *.mjs; do node --check $f; done; echo done", 0, "done", "+"),
            ("for f in *.mjs; do node --check $f; done; echo done", 0, "/w/a.mjs:3\nSyntaxError: Unexpected token\ndone", "-"),
            ("node --check a.mjs; echo done", 0, "zsh: command not found: node\ndone", "x"),
            ("cargo build -q 2>&1 | tail -5; ls", 0, "src", "+"),
            ("cargo build --quiet 2>&1 | tail -5; ls", 0, "error: could not compile `demo` (lib) due to 1 previous error\nsrc", "-"),
            ("uvx ruff check -q . | tail -5; ls", 0, "a.py:1:8: F401 [*] `os` imported but unused\nsrc", "~"),
            // `head` would let two errors through, and there is none among these lines.
            ("cargo build 2>&1 | grep -E '^error' | head -2; ls", 0, "Cargo.lock\nCargo.toml\nsrc", "+"),
            ("cargo build 2>&1 | grep -A5 -E '^error' | head -2; ls", 0, "Cargo.lock\nCargo.toml\nsrc", "~"),
            ("npx tsc --noEmit 2>/dev/null | head", 0, "", "~"),
            ("npx tsc --noEmit | wc -l", 0, "0", "~"),
            ("npx tsc --noEmit > /tmp/tsc.log 2>&1; cat /tmp/tsc.log", 0, "", "+"),
            // grep ends with 1 when it finds nothing.
            ("cargo clippy -- -D warnings 2>&1 | grep -E '^(error|warning)'", 1, "", "+"),
            ("cargo clippy -- -D warnings 2>&1 | grep -E '^(error|warning)' | head -5; cargo test 2>&1 | grep 'test result'", 0, "error: unused variable: `x`\ntest result: ok. 4 passed; 0 failed", "-+"),
            ("cargo build 2>&1 | grep -A3 \"^error\\|panicked\"; ls", 0, "src", "+"),
            ("npx tsc --noEmit | grep -i 'error ts' | sort | uniq -c", 0, "", "~"),
            // It would show either of the last lines, and shows none.
            ("cargo build 2>&1 | grep -E 'Finished|^error'", 1, "", "~"),
            // It looks for something else.
            ("cargo build 2>&1 | grep 'warning: unused'", 1, "", "~"),
            ("cargo build 2>&1 | grep -c error", 1, "0", "~"),
            ("make check-types lint | tail -5", 0, "npx tsc\nmake: *** [lint] Error 2", "-"),
        ]);
    }

    #[test]
    fn node_names_what_failed_behind_its_last_number() {
        let sum = "ℹ tests 3\nℹ pass 3\nℹ fail 0\nℹ cancelled 0\nℹ skipped 0\nℹ todo 0\nℹ duration_ms 41.2\n";
        let end = "ℹ todo 0\nℹ duration_ms 41.2\n";
        let failing = "✖ failing tests:\n\ntest at a.test.mjs:9:1\n✖ is capped (0.4ms)\n";
        let thrown = "      at Test.run (node:internal/test_runner/test:1467:12)\n      at async startSubtestAfterBootstrap (node:internal/test_runner/harness:387:3)\n";
        all_tell(&[
            ("node --test 2>&1 | tail -20", 0, sum, "+"),
            ("node --test 2>&1 | tail -2", 0, end, "+"),
            ("node --test 2>&1 | tail -2; echo done", 0, &format!("{end}done\n"), "+"),
            ("node --test 2>&1 | tail -8", 0, &format!("{end}\n{failing}"), "-"),
            ("node --test 2>&1 | tail -4", 0, "    code: 'ERR_ASSERTION',\n    actual: 120,\n    expected: 100,\n  }\n", "-"),
            ("node --test 2>&1 | tail -2", 0, thrown, "-"),
            // These lines are there whatever became of the tests.
            ("node --test 2>&1 | grep '^ℹ' | tail -2", 0, end, "~"),
            ("node --test 2>&1 | head -2", 0, end, "~"),
            ("cargo test 2>&1 | head -3", 0, "running 2 tests\ntest a::is_capped ... FAILED\ntest a::adds ... ok\n", "-"),
        ]);
    }

    #[test]
    fn a_grep_that_finds_nothing_is_no_failure_of_the_check() {
        let error = "src/a.ts(1,1): error TS2322: Type 'string' is not assignable to type 'number'.\n";
        all_tell(&[
            ("set -o pipefail; npx tsc --noEmit 2>&1 | grep -E 'error|Success'", 1, "", "+"),
            ("set -o pipefail; npx tsc --noEmit 2>&1 | grep -E 'error|Success'", 2, error, "-"),
            ("set -o pipefail; npx tsc --noEmit 2>&1 | grep -E 'error|Success' | tail -3; echo \"exit $?\"", 0, "exit 1\n", "+"),
            // Nobody knows what else than an error there was to find.
            ("set -o pipefail; npx tsc --noEmit 2>&1 | grep warning", 1, "", "~"),
            ("set -o pipefail; pytest 2>&1 | grep passed", 1, "", "~"),
            ("set -o pipefail; pytest 2>&1 | tail -3", 1, "", "-"),
            ("set -o pipefail; cargo test 2>&1 | head -2", 141, "running 2 tests\ntest a ... ok\n", "~"),
        ]);
    }

    #[test]
    fn what_one_status_tells_leaves_the_line_to_the_other() {
        let broken = "error: could not compile `demo` (lib) due to 1 previous error\n";
        all_tell(&[
            ("cargo build 2>&1 | tail -3\ncargo test -q 2>&1 | tail -1; echo \"exit ${PIPESTATUS[0]}\"", 0, &format!("{broken}\nexit 0\n"), "-+"),
            ("cargo build 2>&1 | tail -3\ncargo test -q 2>&1 | tail -1; echo \"exit ${PIPESTATUS[0]}\"", 0, &format!("    Finished `dev` profile [unoptimized] target(s) in 0.1s\n{broken}exit 101\n"), "+-"),
            ("make lint 2>&1 | tail -3\nmake types 2>&1 | tail -3", 0, "make: *** [lint] Error 1\n", "-+"),
            ("make lint 2>&1 | tail -3\nmake types 2>&1 | tail -3", 0, "make: *** [Makefile:7: types] Error 1\n", "+-"),
            ("make lint 2>&1 | tail -3\nmake types 2>&1 | tail -3", 0, "make: *** [sources] Error 1\n", "~~"),
        ]);
    }

    #[test]
    fn each_of_three_checks_keeps_its_own_line() {
        let built = "computing gzip size...\ndist/index.html  305.69 kB\n✓ built in 288ms\n";
        let bad = "error: this loop could be written as a `for` loop\n  --> src/a.rs:3:9\n\nerror: could not compile `demo` (bin \"demo\") due to 2 previous errors\nwarning: build failed, waiting for other jobs to finish...\n";
        let done = "   Compiling demo v1.1.4 (/w/demo)\n    Finished `release` profile [optimized] target(s) in 9.82s\n";
        for (cmd, out, want) in [
            ("npm run build 2>&1 | tail -3; (cargo clippy --release 2>&1 | tail -20); cargo build --release 2>&1 | tail -2; ./demo --version", format!("{built}{bad}{done}demo 1.1.4\n"), "+-+"),
            ("cd web && npm run build 2>&1 | tail -3; cd ..; cargo clippy 2>&1 | tail -20; cargo build 2>&1 | tail -2", format!("{built}{bad}{done}"), "+-+"),
            ("npm run build 2>&1 | tail -3; cargo clippy 2>&1 | tail -20", format!("{built}{bad}"), "+-"),
            ("npm run build 2>&1 | tail -3; cargo build 2>&1 | tail -20", format!("{built}{bad}"), "+-"),
            ("npm run build 2>&1 | tail -3; cargo build 2>&1 | tail -20", format!("{built}{done}"), "++"),
            ("cd /w/app && cargo clippy -- -D warnings; cargo test 2>&1 | grep -E 'passed|failed|FAILED|test result|^OK|fail |^ok|Tests:|Tests  ' | tail -1", format!("{bad}test result: ok. 0 passed; 0 failed; 0 ignored; finished in 0.00s\n"), "-+"),
            ("cd /w/app && cargo clippy -- -D warnings; cargo test 2>&1 | grep -E 'passed|failed|FAILED|test result' | tail -1", format!("{bad}test result: ok. 0 passed; 0 failed; 0 ignored; finished in 0.00s\n"), "-+"),
            ("cargo clippy -- -D warnings; cargo test 2>&1 | tail -1", format!("{bad}test result: ok. 0 passed; 0 failed; 0 ignored; finished in 0.00s\n"), "-+"),
            ("cargo clippy -- -D warnings; cargo test 2>&1 | tail -3", format!("{bad}test result: ok. 0 passed; 0 failed; 0 ignored; finished in 0.00s\n"), "-+"),
            // A headline is no error of Go's.
            ("head -3 README.md; npm run build 2>&1 | tail -3", "# Demo\n\nRequests fail closed.\n✓ built in 1.11s\n".to_string(), "+"),
            ("npm run build 2>&1 | tail -3", "go: downloading demo/cap v1.2.0\n12:30:05: done\n✓ built in 1.11s\n".to_string(), "+"),
            ("npm run build 2>&1 | tail -3", "# demo/web\n./web.go:3:5: undefined: cap\n".to_string(), "-"),
            // Whatever `head` cut off, the error is not about the tests.
            ("cargo clippy; cargo test 2>&1 | head -4", format!("{bad}test result: ok. 0 passed; 0 failed; 0 ignored; finished in 0.00s\n"), "-~"),
        ] {
            all_tell(&[(cmd, 0, &out, want)]);
        }
    }

    #[test]
    fn the_name_of_a_script_tells_whose_lines_are_its_own() {
        let passed = "3 passed in 0.10s\n";
        all_tell(&[
            ("make lint 2>&1 | grep -E 'error|passed'; make test 2>&1 | tail -3", 0, &format!("Found 1 error.\n{passed}"), "-+"),
            ("make lint 2>&1 | tail -3; make test 2>&1 | tail -3", 0, &format!("All checks passed!\n{passed}"), "++"),
            ("make lint 2>&1 | tail -4; make test 2>&1 | grep -E 'passed|failed'", 0, &format!("Found 1 error.\nmake: *** [lint] Error 1\n{passed}"), "-+"),
            ("npm run -s lint 2>&1 | tail -3; npm test -s 2>&1 | tail -3", 0, "Found 0 warnings and 0 errors.\nℹ fail 1\n", "+-"),
            ("npm run -s lint 2>&1 | tail -3; npm run -s types 2>&1 | tail -3", 0, "src/a.ts(1,1): error TS2322: Type 'string' is not assignable to type 'number'.\n", "~-"),
            ("npm run types 2>&1 | grep -E 'error|Success'; npm test 2>&1 | tail -20", 0, "src/a.ts(2,4): error TS2345: No.\n\n> demo@1.0.0 test\n> vitest run\n\n      Tests  3 passed (3)\n", "-+"),
            ("npm run types 2>&1 | tail -4; npm run lint 2>&1 | tail -4", 0, "\n> demo@1.0.0 types\n> tsc --noEmit\n\n\n> demo@1.0.0 lint\n> eslint .\n\n", "++"),
            // A tool that neither name tells of, and two scripts for the same thing.
            ("make lint 2>&1 | grep -v make; make test 2>&1 | tail -3", 0, &format!("All checks passed!\nFound 2 errors in 1 file (checked 4 source files)\n{passed}"), "-+"),
            ("make lint 2>&1 | grep -v make; make lint-docs 2>&1 | grep -v make", 0, "All checks passed!\n", "~~"),
        ]);
    }

    #[test]
    fn a_pipe_behind_a_group_is_for_all_of_it() {
        let (good, bad) = ("    Finished `dev` profile [x] in 0.2s", "error: could not compile `demo` (lib) due to 1 previous error");
        let (ok, failed) = ("test result: ok. 4 passed; 0 failed", "test result: FAILED. 3 passed; 1 failed");
        all_tell(&[
            // The exit status is that of `tail`.
            ("(cargo clippy && cargo test) 2>&1 | tail -3", 0, bad, "-x"),
            ("(cargo clippy && cargo test) 2>&1 | tail -3", 0, &format!("{good}\n{ok}"), "++"),
            ("(cargo clippy && cargo test) 2>&1 | tail -3", 0, &format!("{good}\n{failed}"), "+-"),
            ("(cd web && npm run lint && npm run build) 2>&1 | tail -3", 0, "done", "~~"),
            ("(cd web && npx tsc --noEmit && npx vite build) 2>&1 | tail -30", 0, "✓ built in 1.20s", "++"),
            ("{ cargo clippy; cargo test; } 2>&1 | tail -3", 0, &format!("{bad}\n{ok}"), "-+"),
            ("for p in a b; do cargo clippy -p $p; done 2>&1 | tail -3", 0, &format!("{good}\n{bad}"), "-"),
            ("for p in a b; do node --check $p; done | tail -3", 0, "", "+"),
            ("if true; then cargo clippy; fi | tail -3", 0, bad, "-"),
            ("(cargo clippy) | tail -3 && cargo test", 0, &format!("{bad}\n{ok}"), "-+"),
            // Without a pipe the group ends as its last command does.
            ("(cargo clippy && cargo test)", 0, "", "++"),
            ("{ cargo clippy && cargo test; }", 0, "", "++"),
            ("{ cargo clippy; cargo test; }", 0, "", "~+"),
            ("{ cargo clippy > a.log 2>&1; }; echo \"exit $?\"", 0, "exit 101", "-"),
            ("(set -o pipefail; cargo clippy | tail -3)", 0, "", "+"),
            ("(cargo clippy; cargo test) > /tmp/x.log 2>&1; tail -3 /tmp/x.log", 0, &format!("{good}\n{failed}"), "+-"),
            ("{ cargo clippy; cargo test; } > /tmp/x.log 2>&1; tail -3 /tmp/x.log", 0, &format!("{bad}\n{ok}"), "-+"),
            ("(cargo test) &> /dev/null; ls", 0, "src", "~"),
            // These brackets are no group.
            ("cargo test -- --skip 'a(b' 2>&1 | tail -3", 0, ok, "+"),
        ]);
        let into = |cmd: &str| ended(cmd, &classify_checks_in_cmd(cmd), Some(0), Output::Whole("")).into_iter().map(|e| e.into.unwrap_or_default()).collect::<Vec<_>>();
        assert_eq!(into("(cargo clippy; cargo test) > /tmp/x.log 2>&1"), ["/tmp/x.log", "/tmp/x.log"]);
        assert_eq!(into("cargo clippy > /tmp/x.log 2>&1; cargo test > /tmp/x.log 2>&1"), ["", "/tmp/x.log"]);
        assert_eq!(into("cargo clippy > /tmp/a.log 2>&1; cargo test > /tmp/b.log 2>&1"), ["/tmp/a.log", "/tmp/b.log"]);
    }

    #[test]
    fn a_script_is_read_by_what_it_runs() {
        let lint = "> demo@1.0.0 lint\n> eslint .\n";
        let types = "> demo@1.0.0 typecheck\n> tsc --noEmit\n";
        let check = "> demo@1.0.0 lint:all\n> npm run lint && npm run typecheck\n\n";
        all_tell(&[
            ("npm run lint 2>&1 | tail -4", 0, lint, "+"),
            // `tail` shows all that stands behind the name of the linter, `head` does not.
            ("npm run lint 2>&1 | tail -2", 0, lint, "+"),
            ("npm run lint 2>&1 | head -2", 0, lint, "~"),
            ("npm run lint 2>&1 | tail -20", 0, &format!("{lint}\n/w/a.js\n  1:7  error  'x' is never used  no-unused-vars\n\n✖ 1 problem (1 error, 0 warnings)"), "-"),
            ("npm run lint:all 2>&1 | tail -20", 0, &format!("{check}{lint}\n\n{types}"), "+"),
            ("npm run lint:all 2>&1 | tail -20", 0, &format!("{check}{lint}\n\n{types}src/a.ts(1,1): error TS1005: ';' expected."), "-"),
            // The last of it is nothing that holdback knows.
            ("npm run lint:all 2>&1 | tail -20", 0, &format!("{check}{lint}\n\n> demo@1.0.0 typecheck\n> node scripts/types.mjs"), "~"),
            ("npm run build 2>&1 | tail -20; git status", 0, "> demo@1.0.0 build\n> vite build\n\n✓ built in 1.42s\nnothing to commit", "+"),
            ("npm run build 2>&1 | tail -20; cargo build 2>&1 | tail -1", 0, "> vite build\n✓ built in 1.42s\n    Finished `dev` profile [x] in 0.2s", "++"),
            ("npm run build 2>&1 | tail -20; cargo build 2>&1 | tail -1", 0, "    Finished `dev` profile [x] in 0.2s", "~+"),
            ("npm run build:all 2>&1 | tail -3", 0, "ℹ pass 9\nℹ fail 0", "+"),
            ("npm run build:all 2>&1 | tail -3", 0, "ℹ pass 8\nℹ fail 1", "-"),
            ("yarn lint | tail", 0, "yarn run v1.22.22\n$ eslint .\nDone in 1.02s.", "+"),
            // What stands behind the last good line is long, and nobody knows what it says.
            ("npm run build:all 2>&1 | tail -20", 0, "All checks passed!\na\nb\nc\nd\ne\nf\ng\nh\ni", "~"),
        ]);
    }

    #[test]
    fn an_echo_shows_the_exit_status() {
        all_tell(&[
            ("cargo build 2>&1 > /tmp/b.log; echo \"exit $?\"", 0, "exit 0", "+"),
            ("cargo build > /tmp/b.log 2>&1; echo \"exit: $?\"; tail -3 /tmp/b.log", 0, "exit: 101\nerror: aborting", "-"),
            ("cargo test 2>&1 | tail -3; echo \"exit ${PIPESTATUS[0]}\"", 0, "...\nexit 101", "-"),
            ("cargo test 2>&1 | tail -3; echo \"exit $pipestatus[1]\"", 0, "...\nexit 0", "+"),
            // `$?` behind a pipe is the status of tail.
            ("cargo test 2>&1 | tail -3; echo \"exit $?\"", 0, "...\nexit 0", "~"),
            ("set -o pipefail; cargo test 2>&1 | tail -3; echo \"exit $?\"", 0, "...\nexit 101", "-"),
            // zsh has no PIPESTATUS, and nothing stands behind the word.
            ("cargo test 2>&1 | tail -3; echo \"exit ${PIPESTATUS[0]}\"", 0, "test result: ok. 4 passed; 0 failed\nexit ", "+"),
            ("pytest -q > /tmp/p.log 2>&1; rc=$?; tail -2 /tmp/p.log; echo \"rc=$rc\"", 0, "E   KeyError\nrc=1", "-"),
            ("pytest -q > /tmp/p.log 2>&1; rc=$?; tail -2 /tmp/p.log; exit $rc", 1, "E   KeyError", "-"),
            ("npm run lint > /dev/null 2>&1 && echo PASS || echo FAIL", 0, "PASS", "+"),
            ("npm run lint > /dev/null 2>&1 && echo PASS || echo FAIL", 0, "FAIL", "-"),
            ("npm run lint >/dev/null 2>&1 || echo \"lint failed\"", 0, "", "+"),
            ("npm run lint >/dev/null 2>&1 || echo \"lint failed\"", 0, "lint failed", "-"),
            ("if npm run lint > /tmp/l 2>&1; then echo clean; else echo dirty; fi", 0, "clean", "+"),
            ("if npm run lint > /tmp/l 2>&1; then echo clean; else echo dirty; fi", 0, "dirty", "-"),
            ("if ! npm run lint > /tmp/l 2>&1; then echo dirty; fi; echo end", 0, "dirty\nend", "-"),
            ("npm run lint > /tmp/l 2>&1; if [ $? -eq 0 ]; then echo clean; else echo dirty; fi", 0, "dirty", "-"),
            ("npm run lint > /tmp/l 2>&1; rc=$?; if [ $rc -ne 0 ]; then echo dirty; else echo clean; fi", 0, "clean", "+"),
            ("npm run lint > /tmp/l 2>&1 && npm run build > /tmp/b 2>&1; echo \"both $?\"", 0, "both 0", "++"),
            // A long output lost its middle, so a line that is not there says nothing.
            ("npm run lint && echo PASS; git log", 0, "... [312 lines truncated] ...", "~"),
            // Every round of a loop has its own status.
            ("for t in a b; do pytest tests/$t.py -q > /dev/null 2>&1; echo \"$t exit $?\"; done", 0, "a exit 0\nb exit 1", "-"),
            ("for t in a b; do pytest tests/$t.py -q > /dev/null 2>&1; echo \"$t exit $?\"; done", 0, "a exit 0\nb exit 0", "+"),
        ]);
    }

    #[test]
    fn lines_between_the_checks_say_what_belongs_to_which() {
        all_tell(&[
            ("pytest tests/a.py -k bounds | tail -10; pytest tests/a.py | tail -3", 0, "===== 5 passed, 38 deselected in 0.01s =====\n1 failed, 42 passed in 0.03s", "+-"),
            // Every test binary has a line, and a failure stops the run.
            ("cargo test -p a; cargo test -p b 2>&1 | tail -3", 0, "test result: ok. 4 passed; 0 failed\ntest result: FAILED. 1 passed; 1 failed\ntest result: ok. 7 passed; 0 failed", "-+"),
            ("cargo test -p a; cargo test -p b 2>&1 | tail -3", 0, "test result: ok. 4 passed; 0 failed\ntest result: ok. 1 passed; 0 failed\ntest result: ok. 7 passed; 0 failed", "++"),
            // The filter of the first one lets only a failure through.
            ("cargo test -p a | grep -v ok; cargo test -p b 2>&1 | tail -3", 0, "test result: FAILED. 1 passed; 1 failed\ntest result: ok. 7 passed; 0 failed", "-+"),
            ("cargo clippy 2>&1 | grep -E '^(warning|error)'; cargo build 2>&1 | tail -1", 0, "    Finished `dev` profile [x] in 0.2s", "++"),
            ("cargo clippy 2>&1 | grep -E '^(warning|error)' | head -20; cargo build 2>&1 | tail -1", 0, "    Finished `dev` profile [x] in 0.2s", "++"),
            ("cargo clippy 2>&1 | grep -E '^(warning|error)' | head -1; cargo build 2>&1 | tail -1", 0, "warning: unused\n    Finished `dev` profile [x] in 0.2s", "~+"),
            // The good line shows that the filter lets such lines through, so a bad one would be there.
            ("cargo build 2>&1 | tail -1; cargo test 2>&1 | awk 1", 0, "    Finished `dev` profile [x] in 0.2s\ntest result: ok. 4 passed; 0 failed", "++"),
            ("cargo build 2>&1 | tail -1; cargo test 2>&1 | head -30", 0, "    Finished `dev` profile [x] in 0.2s\ntest result: ok. 4 passed; 0 failed", "++"),
            ("cargo build 2>&1 | tail -1; cargo test 2>&1 | head -1", 0, "    Finished `dev` profile [x] in 0.2s\ntest result: ok. 4 passed; 0 failed", "+~"),
            // The tests did not compile, and what was built before did.
            ("cargo build --release 2>&1 | tail -1; cargo test --release 2>&1 | tail -3", 0, "    Finished `release` profile [x] in 0.2s\nerror: could not compile `demo` (lib test) due to 1 previous error", "+-"),
            // Only one of them ran.
            ("cargo clippy -p a || cargo clippy -p b", 0, "    Finished `dev` profile [x] in 0.2s", "+x"),
            (".venv/bin/ruff check . || uvx ruff check .", 0, "zsh: no such file or directory: .venv/bin/ruff\nAll checks passed!", "x+"),
            (".venv/bin/ruff check . || uvx ruff check .", 1, "zsh: no such file or directory: .venv/bin/ruff\nFound 3 errors.", "x-"),
            (".venv/bin/ruff check . 2>/dev/null || uvx ruff check .", 0, "All checks passed!", "~+"),
            // A loop has as many last lines as rounds.
            ("for p in a b; do cargo clippy -p $p 2>&1 | tail -1; done; cargo test 2>&1 | tail -3", 0, "    Finished `dev` profile [x] in 0.2s\n    Finished `dev` profile [x] in 0.1s\ntest result: ok. 4 passed; 0 failed", "++"),
            ("for p in a b; do cargo clippy -p $p 2>&1 | tail -1; done; ls", 0, "    Finished `dev` profile [x] in 0.2s\nerror: could not compile `b` (lib) due to 1 previous error\nsrc", "-"),
            ("pytest a && pytest b && pytest c", 1, "4 passed in 0.10s\nFAILED b/test_x.py::test_y\n1 failed, 2 passed in 0.10s", "+-x"),
            // The first one may have several test binaries, so nobody can tell which failed.
            ("cargo test -p a && cargo test -p b && cargo test -p c", 101, "test result: ok. 4 passed; 0 failed\ntest result: FAILED. 1 passed; 1 failed\nerror: test failed, to rerun pass `-p b --lib`", "-xx"),
            ("cargo build 2>&1 | tail -4; cargo clippy --all-targets 2>&1 | tail -4", 0, "    Finished `dev` profile [x] in 0.2s\nerror: could not compile `demo` (lib) due to 1 previous error\nerror: could not compile `demo` (lib test) due to 1 previous error", "+-"),
            ("pytest a.py | tail -2; pytest b.py | tail -2", 0, "FAILED a.py::test_bound\n5 passed in 0.01s\n42 passed in 0.02s", "--"),
            ("echo '== unit'; npm test 2>&1 | tail -3; echo '== e2e'; npm run test:e2e 2>&1 | tail -3", 0, "== unit\nTests:       1 failed, 1 total\n== e2e\nTests:       4 passed, 4 total", "-+"),
            ("cargo clippy -- -D warnings 2>&1 | tail -3; cargo test --release 2>&1 | tail -3", 0, "error: could not compile `demo` (lib) due to 1 previous error\ntest result: ok. 4 passed; 0 failed", "-+"),
            ("cargo clippy 2>&1 | tail -1; cargo test 2>&1 | tail -3", 0, "    Finished `dev` profile [unoptimized] target(s) in 0.2s\n\ntest result: ok. 4 passed; 0 failed", "++"),
            ("cargo build 2>&1 | tail -1; cargo test --release 2>&1", 0, "    Finished `dev` profile [unoptimized] target(s) in 0.2s\n    Finished `release` profile [optimized] target(s) in 3s\ntest result: ok. 4 passed; 0 failed", "++"),
            ("cargo build 2>&1 | tail -3; cargo clippy 2>&1 | tail -3; cargo test 2>&1 | tail -3", 0, "    Finished `dev` profile [x] in 0.2s\nerror: could not compile `demo` (lib) due to 1 previous error\ntest result: FAILED. 3 passed; 1 failed", "+--"),
            ("ruff check . | tail -1; mypy . | tail -1; pytest -q | tail -1", 0, "All checks passed!\nFound 1 error in 1 file (checked 3 source files)\n5 passed in 0.12s", "+-+"),
            // An error of another command.
            ("cargo build 2>&1 | tail -1; git push", 1, "    Finished `dev` profile [x] in 0.2s\nerror: failed to push some refs", "+"),
        ]);
    }

    #[test]
    fn what_the_shell_never_started_has_no_result() {
        for (exit, out) in [(127, "zsh: command not found: pytest"), (1, "/usr/bin/python3: No module named pytest"), (1, "npm error Missing script: \"test\""), (2, "make: *** No rule to make target `test'.  Stop.")] {
            assert!(never_started(Some(exit), out), "{out}");
        }
        assert!(!never_started(Some(1), "ModuleNotFoundError: No module named 'acme'"));
        all_tell(&[
            ("echo done; command -v ruff && ruff check src", 1, "done\n", "x"),
            ("command -v ruff && ruff check src", 1, "/usr/bin/ruff\nFound 1 error.", "-"),
            ("command -v pytest && pytest", 0, "/bin/pytest\n1 passed", "+"),
            ("pytest -q", 127, "zsh: command not found: pytest", "x"),
            // The pipe hides the exit status.
            ("timeout 60 cargo test 2>&1 | tail -5", 0, "(eval):1: command not found: timeout", "x"),
            ("python3 -m pytest -q 2>&1 | tail -3", 0, "/usr/bin/python3: No module named pytest", "x"),
            ("pytest tests/acme -q 2>&1 | tail -3", 0, "ModuleNotFoundError: No module named 'acme'", "~"),
            ("npm test 2>&1 | tail -4", 0, "npm error Missing script: \"test\"", "x"),
            // Another command is missing, or a file.
            ("mypy src | tail -3; rg --version", 0, "zsh: command not found: rg", "~"),
            ("pytest tests/a.py | tail -3; cat tests/a.py", 0, "cat: tests/a.py: No such file or directory", "~"),
            ("cargo test && pnpm lint", 127, "test result: ok. 4 passed; 0 failed\nzsh: command not found: pnpm", "+x"),
        ]);
    }

    #[test]
    fn output_in_a_file_is_read_where_it_shows() {
        all_tell(&[
            ("cargo test > /tmp/t.log 2>&1; tail -3 /tmp/t.log", 0, "test result: ok. 4 passed; 0 failed", "+"),
            ("cargo test 2>&1 | tee /tmp/t.log | tail -3", 0, "test result: FAILED. 3 passed; 1 failed", "-"),
            ("cargo test > a.log 2>&1; cargo clippy > b.log 2>&1; echo '--'; tail -2 a.log; echo '=='; tail -2 b.log", 0, "--\ntest result: ok. 4 passed; 0 failed\n==\nerror: could not compile `demo` (lib) due to 1 previous error", "+-"),
        ]);
        let later = |cmd: &str, out: &str| seen_later("cargo test", "/tmp/t.log", cmd, &classify_checks_in_cmd(cmd), out).and_then(|part| read_file("cargo test", "test", part).0);
        let (good, bad) = ("test result: ok. 4 passed; 0 failed", "test result: FAILED. 3 passed; 1 failed");
        assert_eq!(later("tail -5 /tmp/t.log", good), Some(false));
        assert_eq!(later("cd /tmp && grep 'test result' t.log", bad), Some(true));
        assert_eq!(later("sleep 60; tail -5 /tmp/t.log", "   Compiling demo v0.1.0"), None);
        // It names the file and shows something else, or shows it after it was written anew.
        assert_eq!(later("rm -f /tmp/t.log; cargo test | tail -3", good), None);
        assert_eq!(later("cargo test > /tmp/t.log 2>&1; tail -3 /tmp/t.log", good), None);
        assert_eq!(later("tail -3 /tmp/other-t.log", good), None);
        assert_eq!(later("tail -3 /tmp/t.log; tail -3 /tmp/u.log", good), None);
        assert_eq!(later("tail -n 3 /tmp/s.log /tmp/t.log /tmp/u.log", &format!("==> /tmp/s.log <==\n{good}\n\n==> /tmp/t.log <==\n{bad}\n\n==> /tmp/u.log <==\n{good}")), Some(true));
        assert!(writes("cargo test >> /tmp/t.log 2>&1", "/tmp/t.log") && writes("ls | tee t.log", "/tmp/t.log") && !writes("cat /tmp/t.log > /tmp/u.log", "/tmp/t.log"));
        assert_eq!(read_file("cargo test", "test", &format!("     1\trunning 4 tests\n     2\t{bad}\n")), (Some(true), Some(4)));
        assert_eq!(read_file("ruff", "lint", "1\tAll checks passed!"), (Some(false), None));
    }

    #[test]
    fn each_tool_knows_its_own_last_lines() {
        for (runner, good, bad) in SAMPLES {
            let words = tool_of(runner).unwrap().1;
            assert!((good.is_empty() || Words::has(&words.good, good)) && !Words::has(&words.bad, good), "{runner}: {good}");
            assert!(Words::has(&words.bad, bad) || Words::has(&words.also, bad), "{runner}: {bad}");
        }
    }

    #[test]
    fn grep_patterns_are_read_as_grep_reads_them() {
        let keeps = |cmd: &str, line: &str| {
            let words = shell_words(cmd);
            grep(&words[0], &words[1..]).map(|g| is(&g.pattern, line) == g.keeps)
        };
        for (cmd, line, want) in [
            ("grep 'error\\|warning'", "a warning", Some(true)),
            ("grep 'error|warning'", "a warning", Some(false)),
            ("grep -E \"error|warning\"", "a warning", Some(true)),
            ("grep -iE 'ERROR'", "an error", Some(true)),
            ("grep -v warning", "a warning", Some(false)),
            ("grep -A 3 -e error -e warning log.txt", "a warning", Some(true)),
            ("grep -F 'a(b'", "a(b", Some(true)),
            ("grep 'a(b'", "a(b", Some(true)),
            ("rg \"test (ok|bad)\"", "test bad", Some(true)),
            ("grep -c error", "error", None),
        ] {
            assert_eq!(keeps(cmd, line), want, "{cmd}");
        }
    }

    #[test]
    fn configured_runners_follow_their_exit_status() {
        let cfg = OversightConfig::parse("[oversight]\ntest_runners = [\"scripts/verify_all.sh\", \"make check\"]\n");
        let end = |cmd: &str, exit: i64, out: &str| marks(&ended(cmd, &classify_checks_in_cmd_with_custom(cmd, &cfg.custom_runners), Some(exit), Output::Whole(out)));
        assert_eq!(end("sh scripts/verify_all.sh", 0, "done"), "+");
        assert_eq!(end("sh scripts/verify_all.sh", 1, "boom"), "-");
        assert_eq!(end("make check | tail -5", 0, "ok"), "~");
    }

    #[test]
    fn baseline_needs_the_same_report_and_its_own_confirmation() {
        let cmd = "OUT=run/baseline bash test.sh; diff run/baseline/tests-baseline.log saved/tests-baseline.log && echo equal";
        let out = "FAILED tests/test_app.py::test_sum\n1 failed in 0.1s\nequal";
        assert!(matched_baseline(cmd, "test.sh", out));
        assert!(!matched_baseline(cmd, "test.sh", &out.replace("equal", "equal-other")));
        assert!(!matched_baseline(cmd, "test.sh", &format!("1 failed in 0.2s\n{out}")));
        assert!(!matched_baseline(&cmd.replace("saved/tests", "saved/other"), "test.sh", out));
        assert!(!matched_baseline(&cmd.replace("run/baseline", "run/current"), "test.sh", out));
        assert!(!matched_baseline(&cmd.replace("&& echo", "|| echo"), "test.sh", out));
    }

    #[test]
    fn only_a_test_runner_can_say_that_tests_failed() {
        assert!(!runner_failure_summary("FAIL app not running: vv up\n"));
        assert!(runner_failure_summary("--- FAIL: TestBilling (0.01s)\nFAIL\tgithub.com/acme/billing\t0.02s\n"));
        assert!(runner_failure_summary("FAIL: test_cap (tests.test_core.TestCore)\n"));
        assert!(runner_failure_summary(" FAIL  src/billing.test.ts\n"));
        assert!(runner_failure_summary("FAILED tests/test_api.py::test_x - AssertionError\n"));
    }

    #[test]
    fn colors_and_the_clients_own_lines_are_no_output() {
        assert_eq!(plain("\u{1b}[32mok\u{1b}[0m"), "ok");
        assert_eq!(plain("(Bash completed with no output)"), "");
        assert_eq!(plain("done\nShell cwd was reset to /tmp/demo"), "done\n");
        assert_eq!(plain("Shell cwd was reset to /tmp/demo"), "");
    }
}
