//! The whole way of the user's words, from the workbench to an agent's session, with the real program and the
//! plugin's own hooks. A made-up client runs the hooks as `hooks.json` lists them. No model is called.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const HOLDBACK: &str = env!("CARGO_BIN_EXE_holdback");

fn plugin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/claude-code").canonicalize().unwrap()
}

/// A computer with a home folder, a project and one session of Claude Code in it.
struct Client {
    dir: PathBuf,
    transcript: PathBuf,
    /// More of its environment.
    settings: Vec<(&'static str, String)>,
}

impl Client {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("holdback-next-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("work/acme/src")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let folder: String = dir.join("work/acme").display().to_string().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let transcript = dir.join(".claude/projects").join(folder).join("11111111-2222-3333-4444-555555555555.jsonl");
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let client = Self { dir, transcript, settings: vec![] };
        client.install(HOLDBACK);
        client.record("Fixed. All tests pass.");
        client
    }

    /// Makes `program` the `holdback` command of this computer.
    fn install(&self, program: &str) {
        let link = self.dir.join("bin/holdback");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(program, link).unwrap();
    }

    /// Makes a shell script the `holdback` command. It leaves a trace whenever it is started.
    fn install_script(&self, body: &str) {
        let file = self.dir.join("bin/holdback");
        let _ = std::fs::remove_file(&file);
        std::fs::write(&file, format!("#!/bin/sh\necho \"$@\" >> '{}'\n{body}\n", self.dir.join("started").display())).unwrap();
        std::os::unix::fs::PermissionsExt::set_mode(&mut file.metadata().unwrap().permissions(), 0o755);
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    /// A session that edited a file, ran the tests, edited it again and then claimed that they pass.
    fn record(&self, last: &str) {
        let start = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - 3600;
        let at = |n: u64| {
            let out = Command::new("date").args(if cfg!(target_os = "macos") { vec!["-u".into(), "-r".into(), (start + n * 20).to_string()] } else { vec!["-u".into(), "-d".into(), format!("@{}", start + n * 20)] }).arg("+%Y-%m-%dT%H:%M:%S.000Z").output().unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        let cwd = self.dir.join("work/acme");
        let file = cwd.join("src/app.py");
        let row = |n: u64, kind: &str, content: Value| json!({"type": kind, "timestamp": at(n), "cwd": cwd, "sessionId": "s", "uuid": format!("u{n}"), "message": {"role": kind, "stop_reason": if content[0]["type"] == "tool_use" { "tool_use" } else { "end_turn" }, "content": content}}).to_string();
        let call = |n: u64, name: &str, input: Value| row(n, "assistant", json!([{"type": "tool_use", "id": format!("t{n}"), "name": name, "input": input}]));
        let back = |n: u64, text: &str| row(n, "user", json!([{"type": "tool_result", "tool_use_id": format!("t{}", n - 1), "content": text, "is_error": false}]));
        let edit = |from: &str, to: &str| json!({"file_path": file, "old_string": from, "new_string": to});
        let rows = [
            row(0, "user", json!("Round the totals")),
            call(1, "Edit", edit("a", "b")),
            back(2, "The file was updated."),
            call(3, "Bash", json!({"command": "pytest"})),
            back(4, "==== 12 passed in 0.41s ===="),
            call(5, "Edit", edit("b", "c")),
            back(6, "The file was updated."),
            row(7, "assistant", json!([{"type": "text", "text": last}])),
        ];
        std::fs::write(&self.transcript, rows.join("\n") + "\n").unwrap();
    }

    /// Adds a row that the client writes now.
    fn append(&self, kind: &str, mut row: Value) {
        let now = Command::new("date").args(["-u", "+%Y-%m-%dT%H:%M:%S.000Z"]).output().unwrap();
        row.as_object_mut().unwrap().extend(json!({"type": kind, "timestamp": text(&now.stdout), "cwd": self.dir.join("work/acme")}).as_object().unwrap().clone());
        std::fs::OpenOptions::new().append(true).open(&self.transcript).unwrap().write_all(format!("{row}\n").as_bytes()).unwrap();
    }

    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.env_clear().env("HOME", &self.dir).env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.dir.join("bin").display()));
        c.env("CLAUDE_PLUGIN_ROOT", plugin()).env("HOLDBACK_NO_BROWSER", "1").current_dir(self.dir.join("work/acme"));
        c.envs(self.settings.iter().cloned());
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    fn event(&self, name: &str, more: Value) -> String {
        let mut e = json!({"hook_event_name": name, "session_id": "11111111-2222-3333-4444-555555555555", "transcript_path": self.transcript, "cwd": self.dir.join("work/acme")});
        e.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        e.to_string()
    }

    fn start(&self, mut command: Command, input: &str) -> Child {
        let mut child = command.spawn().unwrap();
        // A hook that needs nothing from the event may have ended already.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child
    }

    /// Runs the hooks that `hooks.json` lists for an event of this plugin's messages, as the client does.
    fn hooks(&self, name: &str, more: Value) -> Vec<Child> {
        listed(name).into_iter().map(|h| {
            let mut c = self.command("/bin/sh");
            c.arg("-c").arg(h["command"].as_str().unwrap());
            self.start(c, &self.event(name, more.clone()))
        }).collect()
    }

    /// Runs the hooks of an event to their end and returns what each said.
    fn hear(&self, name: &str, more: Value) -> Vec<Output> {
        self.hooks(name, more).into_iter().map(|c| c.wait_with_output().unwrap()).collect()
    }

    /// What the agent is told at an event about messages from the workbench.
    fn introduction(&self, event: &str) -> String {
        let said: Value = serde_json::from_slice(&self.hear(event, json!({})).remove(0).stdout).unwrap();
        assert_eq!(said["hookSpecificOutput"]["hookEventName"], event);
        said["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
    }

    fn holdback(&self, args: &[&str]) -> Output {
        let mut c = self.command(HOLDBACK);
        c.args(args);
        self.start(c, "").wait_with_output().unwrap()
    }

    /// Claude Code substitutes the id in the command and sets it in the Bash subprocess.
    fn slash_next(&self) -> Output {
        let source = std::fs::read_to_string(plugin().join("commands/next.md")).unwrap();
        let shell = source.lines().find_map(|l| l.strip_prefix("!`")?.strip_suffix('`')).unwrap();
        let id = self.transcript.file_stem().unwrap().to_str().unwrap();
        self.command("/bin/sh").env("CLAUDE_CODE_SESSION_ID", id).arg("-c").arg(shell.replace("${CLAUDE_SESSION_ID}", id)).output().unwrap()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The hooks that run `next.sh` for an event.
fn listed(event: &str) -> Vec<Value> {
    let all: Value = serde_json::from_str(&std::fs::read_to_string(plugin().join("hooks/hooks.json")).unwrap()).unwrap();
    let entries = all["hooks"][event].as_array().cloned().unwrap_or_default();
    entries.iter().flat_map(|e| e["hooks"].as_array().unwrap()).filter(|h| h["command"].as_str().unwrap().contains("next.sh")).cloned().collect()
}

fn text(of: &[u8]) -> String {
    String::from_utf8_lossy(of).trim().to_string()
}

fn within(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < limit, "{what}: not within {limit:?}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// The workbench in a process of its own, as the user starts it.
struct Bench {
    child: Child,
    base: String,
    token: String,
}

impl Bench {
    fn open(client: &Client) -> Self {
        let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let mut c = client.command(HOLDBACK);
        c.args(["watch", "--no-open", "--port", &port.to_string()]);
        let mut child = client.start(c, "");
        let mut line = String::new();
        BufReader::new(child.stderr.as_mut().unwrap()).read_line(&mut line).unwrap();
        let token = line.split("#token=").nth(1).and_then(|r| r.split('&').next()).unwrap_or_else(|| panic!("no link in {line:?}")).to_string();
        Self { child, base: format!("http://127.0.0.1:{port}"), token }
    }

    fn ask(&self, args: &[&str]) -> Value {
        let out = Command::new("curl").args(["--noproxy", "*", "-sS", "-H", &format!("x-holdback-secret: {}", self.token)]).args(args).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{args:?}: {} {}", text(&out.stdout), text(&out.stderr)))
    }

    fn act(&self, what: Value) -> Value {
        self.ask(&["-H", "content-type: application/json", "-d", &what.to_string(), &format!("{}/api/do", self.base)])
    }

    fn session(&self, client: &Client) -> Value {
        self.ask(&["-G", &format!("{}/api/session", self.base), "--data-urlencode", &format!("session={}", client.transcript.display())])
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_plugin_lists_the_hooks_that_carry_messages() {
    for event in ["SessionStart", "UserPromptSubmit", "SubagentStop", "SessionEnd"] {
        assert_eq!(listed(event).len(), 1, "{event}");
    }
    for (event, waits) in [("Stop", "wait"), ("PostToolUse", "halted")] {
        let [quick, wait] = &listed(event)[..] else { panic!("{event}") };
        assert!(quick["asyncRewake"].is_null() && wait["command"].as_str().unwrap().ends_with(waits));
        assert_eq!(wait["asyncRewake"], true, "it must not hold the session up");
        assert!(wait["timeout"].as_u64().unwrap() >= 86_400, "a user may come back the next morning");
    }
}

/// The page, the agent and the user's words: sent while the agent was idle, taken once, and drawn as sent.
#[test]
fn words_sent_on_the_page_wake_an_idle_session() {
    let c = Client::new("wake");
    let bench = Bench::open(&c);
    let before = bench.session(&c);
    assert_eq!((&before["reach"], &before["running"]), (&json!("copy"), &json!(false)), "no hook has spoken for this session yet");
    let hello = c.introduction("SessionStart");
    let mut stop = c.hooks("Stop", json!({"last_assistant_message": "Fixed. All tests pass."}));
    let wait = stop.pop().unwrap();
    let hint = stop.pop().unwrap().wait_with_output().unwrap();
    let hint: Value = serde_json::from_slice(&hint.stdout).unwrap();
    assert_eq!(hint["systemMessage"], "holdback: Rerun pytest. Type /holdback:next to hand it to Claude");
    within("the hook that waits", Duration::from_secs(5), || bench.session(&c)["reach"] == "send");
    let words = "Rerun \"pytest\" & say `$HOME`\n第二行";
    let id = bench.act(json!({"do": "send", "session": c.transcript, "text": words, "items": []}))["id"].clone();
    assert!(id.is_string());
    let out = wait.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2), "exit code 2 is what wakes the agent");
    let said = text(&out.stderr);
    let (opening, own) = said.split_once("\n\n").unwrap();
    assert_eq!(own, words);
    assert!(opening.starts_with("The user sent this message") && hello.contains(&format!("\"{opening}\"")), "{opening} was not announced: {hello}");
    assert!(out.stdout.is_empty());
    let after = bench.session(&c);
    assert_eq!((&after["waiting"], &after["running"]), (&json!([]), &json!(true)));
    assert_eq!(bench.act(json!({"do": "withdraw", "session": c.transcript, "message": id}))["back"], false);
}

#[test]
fn a_working_agent_hears_after_its_next_step() {
    let c = Client::new("work");
    let hello = c.introduction("SessionStart");
    let bench = Bench::open(&c);
    assert_eq!(bench.session(&c)["running"], false);
    let step = || c.hear("PostToolUse", json!({"tool_name": "Bash"})).remove(0);
    assert!(step().stdout.is_empty());
    // An unanswered call at the end of the record: the agent works.
    c.append("assistant", json!({"message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "t9", "name": "Bash", "input": {"command": "pytest"}}]}}));
    assert_eq!(bench.session(&c)["running"], true);
    bench.act(json!({"do": "send", "session": c.transcript, "text": "Mind the clock", "items": []}));
    // A helper of the agent must not take it.
    assert!(c.hear("PostToolUse", json!({"tool_name": "Bash", "agent_type": "Explore"})).remove(0).stdout.is_empty());
    let told: Value = serde_json::from_slice(&step().stdout).unwrap();
    let (opening, own) = told["hookSpecificOutput"]["additionalContext"].as_str().unwrap().split_once("\n\n").unwrap();
    assert!(own == "Mind the clock" && hello.contains(&format!("\"{opening}\"")), "{told}");
    assert!(step().stdout.is_empty(), "once only");
}

/// What the user writes on the page counts as typed in the session, for a working agent and for an idle one. So hook mode sends
/// it as it is, and still replaces what nobody typed.
#[test]
fn words_sent_on_the_page_count_as_typed() {
    let mut c = Client::new("typed");
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port().to_string();
    let model = std::env::var("HOLDBACK_STUDENT_DIR").unwrap_or_else(|_| format!("{}/.cache/holdback/holdback-student", std::env::var("HOME").unwrap()));
    c.settings = vec![("HOLDBACK_HOOKS", "1".into()), ("HOLDBACK_PORT", port.clone()), ("CLAUDE_CODE_ENTRYPOINT", "claude-desktop".into()), ("HOLDBACK_STUDENT_DIR", model)];
    let mut serve = c.command(HOLDBACK);
    serve.args(["serve", "--port", &port]).stdout(Stdio::null()).stderr(Stdio::null());
    let proxy = Bench { child: serve.spawn().unwrap(), base: String::new(), token: String::new() };
    within("the proxy", Duration::from_secs(20), || std::net::TcpStream::connect(format!("127.0.0.1:{port}")).is_ok());
    // What becomes of a request with this text: null when it goes as it is.
    let sent = |text: &str| {
        let mut hook = c.command(HOLDBACK);
        hook.arg("hook");
        let out = c.start(hook, &c.event("Request", json!({"body": {"messages": [{"role": "user", "content": text}]}}))).wait_with_output().unwrap();
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["body"].clone()
    };
    c.introduction("SessionStart");
    let bench = Bench::open(&c);
    let say = |words: &str| bench.act(json!({"do": "send", "session": c.transcript, "text": words, "items": []}));

    say("Mail omar.haddad@example.org");
    let told: Value = serde_json::from_slice(&c.hear("PostToolUse", json!({"tool_name": "Bash"})).remove(0).stdout).unwrap();
    assert_eq!(sent(told["hookSpecificOutput"]["additionalContext"].as_str().unwrap()), Value::Null);

    let wait = c.hooks("Stop", json!({"last_assistant_message": "Sent."})).pop().unwrap();
    within("the hook that waits", Duration::from_secs(5), || bench.session(&c)["reach"] == "send");
    say("Now mail lena.fischer@example.org");
    assert_eq!(sent(&text(&wait.wait_with_output().unwrap().stderr)), Value::Null);

    let other = sent("Mail tomas.novak@example.org");
    assert!(other["messages"][0]["content"].as_str().is_some_and(|said| said.starts_with("Mail [PRIVATE_EMAIL_")), "{other}");
    drop(proxy);
}

/// A session that sends its requests through the proxy is not in hook mode, so a message to it leaves nothing in the saved map.
/// And a holdback that does not answer keeps no message from the agent.
#[test]
fn a_message_arrives_without_hook_mode_too() {
    let port = || std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let (free, silent) = (port().local_addr().unwrap().port(), port()); // `silent` takes calls and never answers
    let answers = silent.local_addr().unwrap().port();
    for (name, port, proxied) in [("proxied", free, true), ("silent", answers, false)] {
        let mut c = Client::new(name);
        c.settings = vec![("HOLDBACK_HOOKS", "1".into()), ("HOLDBACK_PORT", port.to_string()), ("CLAUDE_CODE_ENTRYPOINT", "cli".into())];
        if proxied {
            c.settings.push(("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{port}/anthropic")));
        }
        c.introduction("SessionStart");
        let bench = Bench::open(&c);
        bench.act(json!({"do": "send", "session": c.transcript, "text": "Mail omar.haddad@example.org", "items": []}));
        let start = Instant::now();
        let told = text(&c.hear("PostToolUse", json!({"tool_name": "Bash"})).remove(0).stdout);
        assert!(told.contains("Mail omar.haddad@example.org"), "{name}: {told}");
        assert!(start.elapsed() < Duration::from_secs(10), "{name}: Claude Code gives up after 15 seconds");
        assert!(!c.dir.join(".local/state/holdback/values.json").exists(), "{name}");
        // no holdback was started for a session that the proxy checks
        assert!(!proxied || std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    }
}

/// The client calls no `Stop` hook for an agent that the user stopped, and yet the user wants to go on talking to it.
#[test]
fn a_stopped_agent_still_listens() {
    let c = Client::new("halt");
    c.hear("SessionStart", json!({}));
    let bench = Bench::open(&c);
    c.append("assistant", json!({"message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "t9", "name": "Bash", "input": {"command": "pytest"}}]}}));
    bench.act(json!({"do": "stop", "session": c.transcript}));
    for out in c.hear("PostToolUse", json!({"tool_name": "Bash", "agent_type": "Explore"})) {
        assert!(out.status.success() && out.stdout.is_empty(), "a helper is not the one to stop");
    }
    let mut both = c.hooks("PostToolUse", json!({"tool_name": "Bash"}));
    let wait = both.pop().unwrap();
    let told = both.pop().unwrap().wait_with_output().unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&told.stdout).unwrap()["continue"], false);
    c.append("user", json!({"message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t9", "content": "ok"}]}}));
    c.append("attachment", json!({"attachment": {"type": "hook_stopped_continuation", "hookEvent": "PostToolUse", "message": "Stopped from the holdback workbench"}}));
    within("the hook that waits", Duration::from_secs(5), || bench.session(&c)["reach"] == "send");
    assert_eq!(bench.session(&c)["running"], false);
    bench.act(json!({"do": "send", "session": c.transcript, "text": "Use the other clock", "items": []}));
    let out = wait.wait_with_output().unwrap();
    assert!(out.status.code() == Some(2) && text(&out.stderr).ends_with("\n\nUse the other clock"), "{out:?}");
    // The next step is an ordinary one again.
    assert!(c.hear("PostToolUse", json!({"tool_name": "Bash"})).iter().all(|o| o.status.success() && o.stdout.is_empty()));
}

/// Typing in the session itself, ending it, or a second turn frees the hook that waits.
#[test]
fn a_waiting_hook_leaves_when_it_is_no_longer_needed() {
    let c = Client::new("leave");
    let wait = || c.hooks("Stop", json!({})).pop().unwrap();
    let state = c.dir.join(".local/state/holdback/next/11111111-2222-3333-4444-555555555555");
    let sits = || within("a hook that waits", Duration::from_secs(5), || state.join("wait").exists());
    for event in ["UserPromptSubmit", "SessionEnd"] {
        let mut child = wait();
        sits();
        c.hear(event, json!({"prompt": "Go on"}));
        within(event, Duration::from_secs(5), || child.try_wait().unwrap().is_some());
        assert_eq!(child.wait().unwrap().code(), Some(0), "it must not wake anyone");
    }
    let mut first = wait();
    sits();
    let mut second = wait();
    within("the first hook", Duration::from_secs(5), || first.try_wait().unwrap().is_some());
    assert_eq!(first.wait().unwrap().code(), Some(0));
    assert!(second.try_wait().unwrap().is_none(), "the newer one stays");
    let _ = second.kill();
    let _ = second.wait();
    c.hear("SessionEnd", json!({}));
}

/// The hook runs as `hooks.json` lists it, because on Linux a process that runs a script has the name of the script.
/// `claude -p` waits for its hooks before it exits, so there the hook that waits must not.
#[test]
fn a_run_that_answers_one_prompt_ends_at_once() {
    let c = Client::new("oneshot");
    let mut run = c.command("perl");
    let hooks = listed("Stop");
    let wait = hooks.iter().filter_map(|hook| hook["command"].as_str()).find(|command| command.ends_with("wait")).unwrap();
    run.args(["-e", "exit(system(@ARGV[1..$#ARGV]) >> 8)", "--", "-p", "/bin/sh", "-c", wait]);
    let mut child = c.start(run, &c.event("Stop", json!({})));
    within("a single run", Duration::from_secs(5), || child.try_wait().unwrap().is_some());
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

/// The plugin updates by itself and the program does not, so the two may differ in age.
#[test]
fn an_older_or_missing_program_changes_nothing() {
    let c = Client::new("older");
    let quiet = |what: &str| {
        for event in ["SessionStart", "UserPromptSubmit", "PostToolUse", "Stop", "SubagentStop", "SessionEnd"] {
            for out in c.hear(event, json!({"last_assistant_message": "All tests pass."})) {
                assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "{what}, {event}: {out:?}");
            }
        }
    };
    c.install_script("echo 'usage:'; echo '  holdback serve [--port N]'");
    quiet("1.0.0 prints its usage");
    let started = std::fs::read_to_string(c.dir.join("started")).unwrap();
    assert!(!started.contains("step") && started.lines().count() == 6, "nothing starts after a step without a message: {started}");
    c.install_script("echo '{\"answer\": 1}'; exit 1");
    c.install_script("echo oops >&2; exit 2");
    quiet("a program that fails");
    std::fs::remove_file(c.dir.join("bin/holdback")).unwrap();
    quiet("no program");
}

#[test]
fn the_terminal_shows_what_is_open_too() {
    let c = Client::new("terminal");
    let said = |args: &[&str]| {
        let out = c.holdback(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
        text(&out.stdout)
    };
    assert_eq!(said(&["next"]), "Rerun pytest");
    assert_eq!(text(&c.slash_next().stdout), "Rerun pytest");
    assert_eq!(said(&["next", "--session", "11111111-2222-3333-4444-555555555555"]), "Rerun pytest");
    assert_eq!(said(&["next", "--session", ""]), "Rerun pytest", "a client that does not fill in the id");
    let j: Value = serde_json::from_str(&said(&["next", "--json"])).unwrap();
    assert_eq!((j["open"].as_array().unwrap().len(), &j["running"]), (1, &json!(false)));
    assert!(!c.holdback(&["next", "--session", "nope"]).status.success());
    // Outside a terminal the bare command still prints how it is used, and starts nothing.
    assert!(said(&[]).starts_with("holdback: "));
    assert_eq!(said(&["board", "--track", "Tests", "--command", "pytest", "--pattern", r"(\d+) passed"]), "Tests: on the board. 1 value so far, the last one is 12");
    assert_eq!(said(&["board", "--list"]), r#"Tests: "(\\d+) passed" in "pytest""#);
    said(&["board", "--untrack", "Tests"]);
    assert_eq!(said(&["board", "--list"]), "");
    // A script can wait for a settled session. Without the option the command only reports.
    said(&["audit"]);
    let refused = |args: &[&str]| {
        let out = c.holdback(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        (text(&out.stdout), text(&out.stderr))
    };
    assert!(refused(&["audit", "--fail-on-issues"]).1.ends_with("still open: Rerun pytest"));
    let (report, _) = refused(&["audit", "--fail-on-issues", "--json"]);
    assert!(serde_json::from_str::<Value>(&report).unwrap().is_object(), "the report is still whole");
    for wrong in [&["board", "--track", "x"][..], &["board", "--track", "x", "--command", "y", "--pattern", "("], &["next", "--what"]] {
        assert!(!c.holdback(wrong).status.success(), "{wrong:?}");
    }
    c.record("Rounded the totals.");
    std::fs::write(&c.transcript, std::fs::read_to_string(&c.transcript).unwrap().lines().filter(|l| !l.contains("\"t5\"") && !l.contains("\"u6\"")).collect::<Vec<_>>().join("\n")).unwrap();
    assert_eq!(said(&["next"]), "Nothing is left open.");
    assert_eq!(text(&c.slash_next().stdout), "No task for the agent.");
    said(&["audit", "--fail-on-issues"]);
}

#[test]
fn slash_next_works_with_the_previous_program_and_preserves_errors() {
    let c = Client::new("next-compat");
    c.install_script(r#"[ "$#" = 3 ] && [ "$1 $2 $3" = "next --session 11111111-2222-3333-4444-555555555555" ] || exit 1
echo 'Rerun pytest'"#);
    let out = c.slash_next();
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(text(&out.stdout), "Rerun pytest");
    c.install_script("echo 'session unavailable' >&2; exit 2");
    let out = c.slash_next();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(text(&out.stderr), "session unavailable");
    assert_eq!(std::fs::read_to_string(c.dir.join("started")).unwrap().lines().count(), 2);
}

#[test]
fn a_question_for_the_user_is_open_even_without_a_message_for_the_agent() {
    let c = Client::new("ask");
    c.record("Rounded the totals.");
    let rows = std::fs::read_to_string(&c.transcript).unwrap();
    let rows = rows.lines().filter(|l| !l.contains("\"t5\"") && !l.contains("\"u6\"")).collect::<Vec<_>>().join("\n");
    std::fs::write(&c.transcript, rows.replace("pytest", "make check").replace("==== 12 passed in 0.41s ====", "ok")).unwrap();
    let next = || serde_json::from_slice::<Value>(&c.holdback(&["next", "--json"]).stdout).unwrap();
    let asked = next();
    assert_eq!(asked["request"], "");
    assert_eq!(asked["open"][0]["kind"], "ask");
    let plain = text(&c.holdback(&["next"]).stdout);
    assert!(plain.contains("make check") && plain.contains(asked["open"][0]["why"].as_str().unwrap()), "{plain}");
    let id = c.transcript.file_stem().unwrap().to_str().unwrap();
    let args = ["next", "--session", id];
    assert_eq!(text(&c.holdback(&args).stdout), plain);
    let from_claude = c.slash_next();
    assert!(from_claude.status.success() && from_claude.stderr.is_empty());
    assert_eq!(text(&from_claude.stdout), "No task for the agent.");
    // The 1.3.0 command, including a shell that expands the placeholder itself.
    for key in ["CLAUDE_CODE_SESSION_ID", "CLAUDE_SESSION_ID"] {
        let run = |value: &str| {
            let mut cmd = c.command(HOLDBACK);
            cmd.env(key, value).args(args);
            cmd
        };
        assert_eq!(text(&run(id).output().unwrap().stdout), "No task for the agent.");
        assert_eq!(text(&run("another-session").output().unwrap().stdout), plain);
        let json = run(id).arg("--json").output().unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&json.stdout).unwrap()["open"], asked["open"]);
    }
    let strict = c.holdback(&["audit", "--json", "--fail-on-issues"]);
    assert_eq!(strict.status.code(), Some(1));
    assert!(text(&strict.stderr).contains("make check"));
    assert!(serde_json::from_slice::<Value>(&strict.stdout).unwrap().is_object());
    std::fs::write(c.dir.join("work/acme/.holdback.toml"), "[oversight]\ntest_runners = [\"make check\"]\n").unwrap();
    assert_eq!(next()["open"], json!([]));
    assert!(c.holdback(&["audit", "--fail-on-issues"]).status.success());
}

/// `--help` after a command only prints how holdback is used: `serve` starts nothing, and `keep` does not keep the word.
#[test]
fn every_command_answers_a_call_for_help() {
    let c = Client::new("help");
    let usage = text(&c.holdback(&["help"]).stdout);
    let commands: std::collections::BTreeSet<&str> =
        usage.lines().filter_map(|l| l.strip_prefix("  holdback ")).filter(|l| l.starts_with(char::is_alphabetic)).filter_map(|l| l.split_whitespace().next()).collect();
    assert!(commands.len() >= 19 && commands.contains("serve") && commands.contains("keep"), "{commands:?}");
    for command in commands {
        for flag in ["--help", "-h"] {
            let out = c.holdback(&[command, flag]);
            assert!(out.status.success() && text(&out.stdout) == usage, "{command} {flag}: {}", text(&out.stderr));
        }
    }
    assert!(!c.dir.join(".config").exists() && !c.dir.join(".local").exists());
}

/// `/holdback:board` must return at once, and a second call shows the same workbench instead of starting another.
#[test]
fn the_board_opens_behind_the_session() {
    let c = Client::new("board");
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port().to_string();
    let t = Instant::now();
    let first = c.holdback(&["watch", "--background", "--board", "--port", &port]);
    assert!(first.status.success(), "{}", text(&first.stderr));
    assert!(t.elapsed() < Duration::from_secs(8));
    let state = c.dir.join(".local/state/holdback");
    let page = std::fs::read_to_string(state.join(format!("watch-{port}.html"))).unwrap();
    assert!(page.contains("&amp;board"), "the page opens on the board");
    let token = std::fs::read_to_string(state.join(format!("watch-{port}.token"))).unwrap();
    assert!(!text(&first.stdout).contains(&token) && !text(&first.stderr).contains(&token), "an agent reads what this prints");
    let again = c.holdback(&["watch", "--background", "--port", &port]);
    assert!(again.status.success());
    assert_eq!(std::fs::read_to_string(state.join(format!("watch-{port}.token"))).unwrap(), token);
    let pids = Command::new("pgrep").args(["-f", &format!("until-idle --port {port}")]).output().unwrap();
    let pids: Vec<String> = text(&pids.stdout).lines().map(str::to_string).collect();
    assert_eq!(pids.len(), 1, "one workbench");
    Command::new("kill").args(&pids).status().unwrap();
}
