//! What a failed Bash command printed: from the line that the plugin puts before each command of a session to the file that
//! Claude Code reads. The shells start as Claude Code starts them. No model is called.
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const SESSION: &str = "11111111-2222-3333-4444-555555555555";
const ADDRESS: &str = "kai.novak@brightmail-demo.org";

/// A computer with the plugin, a proxy and one session of Claude Code in hook mode.
struct Computer {
    dir: PathBuf,
    port: String,
    proxy: Child,
}

impl Computer {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("holdback-failed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_holdback"), dir.join("bin/holdback")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
        let mut serve = Command::new(env!("CARGO_BIN_EXE_holdback"));
        serve.args(["serve", "--port", &port]).stdout(Stdio::null()).stderr(Stdio::null());
        let proxy = Self::with_env(&mut serve, &dir, &port).spawn().unwrap();
        let computer = Computer { dir, port, proxy };
        for _ in 0..200 {
            if std::net::TcpStream::connect(format!("127.0.0.1:{}", computer.port)).is_ok() {
                return computer;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the proxy did not start");
    }

    fn with_env<'a>(command: &'a mut Command, dir: &Path, port: &str) -> &'a mut Command {
        let model = std::env::var("HOLDBACK_STUDENT_DIR").unwrap_or_else(|_| format!("{}/.cache/holdback/holdback-student", std::env::var("HOME").unwrap()));
        let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", dir.join("bin").display());
        command.env_clear().envs([("HOLDBACK_HOOKS", "1"), ("HOLDBACK_PORT", port), ("CLAUDE_CODE_SESSION_ID", SESSION), ("PATH", &path), ("HOLDBACK_STUDENT_DIR", &model)]);
        command.env("HOME", dir).env("HOLDBACK_STATE_DIR", dir.join("state")).env("HOLDBACK_CONFIG_DIR", dir.join("config")).current_dir(dir)
    }

    /// Starts the session, or resumes it, and returns what now stands before each of its commands.
    fn session_start(&self) -> String {
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/claude-code");
        let event = self.dir.join("event.json");
        std::fs::write(&event, format!(r#"{{"hook_event_name": "SessionStart", "session_id": "{SESSION}", "source": "startup"}}"#)).unwrap();
        let mut hook = Command::new("sh");
        hook.arg(plugin.join("hooks/session_start.sh")).stdin(std::fs::File::open(event).unwrap());
        let said = Self::with_env(&mut hook, &self.dir, &self.port).env("CLAUDE_PLUGIN_ROOT", &plugin).env("CLAUDE_ENV_FILE", self.dir.join("env.sh")).output().unwrap();
        assert!(String::from_utf8_lossy(&said.stdout).contains("hook mode"), "{said:?}");
        std::fs::read_to_string(self.dir.join("env.sh")).unwrap_or_default()
    }

    /// Runs `command` as the Bash tool does, for the session that `vary` leaves in the environment. Returns the exit code and
    /// what Claude Code then reads.
    fn bash(&self, shell: &str, line: &str, command: &str, vary: &[(&str, &str)]) -> (i32, String) {
        let tasks = self.dir.join(SESSION).join("tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let output = tasks.join("b1.output");
        let _ = std::fs::remove_file(&output);
        let file = OpenOptions::new().append(true).create(true).open(&output).unwrap();
        let whole = format!("source /dev/null 2>/dev/null || true && {} && eval '{}' < /dev/null && pwd -P >| cwd", line.trim(), command.replace('\'', r"'\''"));
        let mut run = Command::new(shell);
        run.args(["-c", &whole]).stdin(Stdio::null()).stdout(file.try_clone().unwrap()).stderr(file);
        let status = Self::with_env(&mut run, &self.dir, &self.port).envs(vary.iter().copied()).status().unwrap();
        (status.code().unwrap(), std::fs::read_to_string(output).unwrap())
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = self.proxy.kill();
        let _ = self.proxy.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn shells() -> Vec<&'static str> {
    let found: Vec<_> = ["/bin/zsh", "/usr/bin/zsh", "/bin/bash"].into_iter().filter(|shell| Path::new(shell).exists()).collect();
    assert!(found.contains(&"/bin/bash"));
    found
}

#[test]
fn what_a_failed_command_printed_is_checked_before_claude_code_reads_it() {
    let computer = Computer::new("checked");
    let line = computer.session_start();
    assert_eq!(line.lines().count(), 1, "{line}");
    assert_eq!(computer.session_start(), line, "a session that goes on has the line once");
    for shell in shells() {
        let run = |command: &str| computer.bash(shell, &line, command, &[]);
        let (code, output) = run(&format!("echo 'Write to {ADDRESS} about it'; echo no >&2; exit 3"));
        assert!(code == 3 && output.starts_with("Write to [PRIVATE_EMAIL_") && output.ends_with("] about it\nno\n"), "{shell}: {code} {output}");
        let (code, output) = run(&format!("grep -r nothing-like-this . ; no-such-command {ADDRESS}"));
        assert!(code == 127 && output.contains("not found") && !output.contains(ADDRESS), "{shell}: {code} {output}");
        // PostToolUse checks what a command printed that went well.
        assert_eq!(run(&format!("echo {ADDRESS}")), (0, format!("{ADDRESS}\n")), "{shell}");
        if shell.ends_with("zsh") {
            let (code, output) = run(&format!("trap 'echo bye' EXIT; echo {ADDRESS}; exit 4"));
            assert!(code == 4 && output.starts_with("[PRIVATE_EMAIL_") && output.contains("bye"), "{shell}: {code} {output}");
        }
    }
}

#[test]
fn a_long_output_loses_nothing() {
    let computer = Computer::new("long");
    let line = computer.session_start();
    for shell in shells() {
        let (code, output) = computer.bash(shell, &line, &format!("echo {ADDRESS}; seq 1 40000; echo the end; exit 1"), &[]);
        assert!(code == 1 && output.starts_with("[PRIVATE_EMAIL_") && output.ends_with("\n40000\nthe end\n"), "{shell}: {code}");
        assert_eq!(output.lines().count(), 40_002, "{shell}");
    }
}

/// A command can send its output to a file of the user, and other sessions have files of their own.
#[test]
fn no_other_file_changes() {
    let computer = Computer::new("other");
    let line = computer.session_start();
    for shell in shells() {
        let (code, output) = computer.bash(shell, &line, &format!("exec > own.log 2>&1; echo {ADDRESS}; exit 5"), &[]);
        let own = std::fs::read_to_string(computer.dir.join("own.log")).unwrap();
        assert_eq!((code, output.as_str(), own), (5, "", format!("{ADDRESS}\n")), "{shell}");
        // Nor in Claude Code's sandbox, where a command cannot reach the proxy. The user is told of what was sent.
        for vary in [("CLAUDE_CODE_SESSION_ID", "another-session"), ("SANDBOX_RUNTIME", "1")] {
            let (_, output) = computer.bash(shell, &line, &format!("echo {ADDRESS}; exit 5"), &[vary]);
            assert_eq!(output, format!("{ADDRESS}\n"), "{shell} with {vary:?}");
        }
    }
}

#[test]
fn an_output_that_nobody_can_check_is_withheld() {
    let computer = Computer::new("withheld");
    let line = computer.session_start();
    // Without the secret of the proxy, which lies in its state folder, it does not answer.
    let elsewhere = computer.dir.join("elsewhere").display().to_string();
    for shell in shells() {
        let (code, output) = computer.bash(shell, &line, &format!("echo {ADDRESS}; exit 6"), &[("HOLDBACK_STATE_DIR", &elsewhere)]);
        assert_eq!((code, output.as_str()), (6, "[withheld: holdback could not check what this command printed]\n"), "{shell}");
    }
}

/// The plugin and the program are updated one after the other. A program from before 1.2.0 takes `hook failed` for a hook event.
#[test]
fn a_program_that_cannot_check_gets_no_line() {
    let computer = Computer::new("older");
    // Another process writes the script: a program that this one had open for writing cannot start at once (see `place` in main.rs).
    let older = r#"rm bin/holdback; printf '#!/bin/sh\n[ "$2" = failed ] && exit 2\necho "{\\"systemMessage\\": \\"in hook mode\\"}"\n' > bin/holdback; chmod 755 bin/holdback"#;
    assert!(Command::new("sh").args(["-c", older]).current_dir(&computer.dir).status().unwrap().success());
    assert_eq!(computer.session_start(), "");
}
