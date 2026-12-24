//! What Claude Code itself notes about the sessions that are open: at work, idle, or waiting for the user. Each of its
//! processes keeps one small file, in the terminal, in the desktop app and in editors. Where there is none, as with other
//! clients, holdback goes by the record alone.
use crate::oversight::git::{Stamp, stamp};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Live {
    Busy,
    Idle,
    /// It asks the user something since that second.
    Asks(u64),
}

/// What the agent can want from the user. A dialog that the user opened is not among it.
const WANTS: [&str; 5] = ["permission prompt", "input needed", "sandbox request", "worker request", "goal proposal"];

/// The process of a session, the session, and how it stands.
type Note = (i32, String, Live);

/// The files as they were read last.
#[derive(Default)]
pub struct Notes(Mutex<HashMap<PathBuf, (Stamp, Option<Note>)>>);

fn read(path: &Path) -> Option<Note> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let live = match v["status"].as_str()? {
        "busy" => Live::Busy,
        // Only a command in the background goes on.
        "idle" | "shell" => Live::Idle,
        "waiting" if WANTS.contains(&v["waitingFor"].as_str()?) => Live::Asks(v["statusUpdatedAt"].as_u64()? / 1000),
        _ => return None,
    };
    Some((i32::try_from(v["pid"].as_i64()?).ok().filter(|p| *p > 0)?, v["sessionId"].as_str()?.to_string(), live))
}

impl Notes {
    /// The sessions that have a process now, by the names that Claude Code gave them.
    pub fn look(&self, home: &Path) -> HashMap<String, Live> {
        let files = std::fs::read_dir(home.join(".claude").join("sessions")).into_iter().flatten().flatten().map(|e| e.path());
        let files: Vec<(PathBuf, Stamp)> = files.filter(|p| p.extension().is_some_and(|e| e == "json")).filter_map(|p| Some((stamp(&p)?, p))).map(|(s, p)| (p, s)).collect();
        let mut known = self.0.lock().expect("lock");
        known.retain(|path, _| files.iter().any(|(p, _)| p == path));
        for (path, now) in files {
            if known.get(&path).is_none_or(|(then, _)| *then != now) {
                let note = read(&path);
                known.insert(path, (now, note));
            }
        }
        // A process that was killed leaves its file behind.
        let alive = |pid: i32| unsafe { libc::kill(pid, 0) == 0 };
        // Of two processes with the same session, the one that said something last counts.
        let mut notes: Vec<_> = known.values().collect();
        notes.sort_by_key(|(stamp, _)| stamp.1);
        notes.into_iter().filter_map(|(_, n)| n.as_ref()).filter(|(pid, ..)| alive(*pid)).map(|(_, id, live)| (id.clone(), *live)).collect()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    /// Writes the note of a process that runs, or of one that is gone.
    pub fn note(home: &Path, session: &str, status: &str, wants: Option<&str>, at: u64, gone: bool) {
        let dir = home.join(".claude/sessions");
        std::fs::create_dir_all(&dir).unwrap();
        let pid = if gone { i32::MAX as u32 } else { std::process::id() };
        std::fs::write(dir.join(format!("{session}.json")), json!({"pid": pid, "sessionId": session, "status": status, "waitingFor": wants, "statusUpdatedAt": at * 1000}).to_string()).unwrap();
    }

    #[test]
    fn a_note_counts_while_its_process_runs() {
        let home = crate::oversight::open::tests::folder("live");
        let notes = Notes::default();
        assert!(notes.look(&home).is_empty(), "there is no such folder");
        let of = |status: &str, wants: Option<&str>, gone: bool| {
            note(&home, "one", status, wants, 1_790_000_000, gone);
            notes.look(&home).get("one").copied()
        };
        assert_eq!(of("busy", None, false), Some(Live::Busy));
        assert_eq!(of("idle", None, false), Some(Live::Idle));
        assert_eq!(of("shell", None, false), Some(Live::Idle));
        assert_eq!(of("waiting", Some("permission prompt"), false), Some(Live::Asks(1_790_000_000)));
        assert_eq!(of("waiting", Some("input needed"), false), Some(Live::Asks(1_790_000_000)));
        assert_eq!(of("waiting", Some("dialog open"), false), None, "the user opened that");
        assert_eq!(of("something new", None, false), None);
        assert_eq!(of("busy", None, true), None);
        // The session is open twice.
        let dir = home.join(".claude/sessions");
        for (ago, says) in [(0, Live::Busy), (20, Live::Asks(1_790_000_000))] {
            of("waiting", Some("input needed"), false);
            std::fs::rename(dir.join("one.json"), dir.join("other.json")).unwrap();
            let other = std::fs::File::options().write(true).open(dir.join("other.json")).unwrap();
            other.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(ago) - std::time::Duration::from_secs(10)).unwrap();
            assert_eq!(of("busy", None, false), Some(says));
            std::fs::remove_file(dir.join("other.json")).unwrap();
        }
        std::fs::write(home.join(".claude/sessions/one.json"), "{torn").unwrap();
        std::fs::write(home.join(".claude/sessions/two.json"), "[]").unwrap();
        assert!(notes.look(&home).is_empty());
        std::fs::remove_dir_all(home).unwrap();
    }
}
