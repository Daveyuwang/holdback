//! What an upgrade does to a `holdback serve` that keeps running.
//!
//! A process holds on to the program it was started from, so a background service would go on with the old version until
//! the next login. It looks at its own place for another program instead, and lets that one take over once nobody has
//! needed the proxy for a while.
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Whether a running proxy of `version` goes on with it until somebody restarts it, though this program is another one.
/// Since 1.1.9 it lets another program take over by itself.
pub fn stays(version: &str) -> bool {
    version != crate::setup::VERSION && crate::setup::older(version, "1.1.9")
}

/// Where this program stays through upgrades. Homebrew puts each version in a folder of its own, which the next upgrade
/// removes, and keeps a link to the current one in `opt`.
pub fn program() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("could not find the holdback program")?;
    Ok(lasting(exe.canonicalize().unwrap_or(exe)))
}

/// `PREFIX/opt/NAME/bin/holdback` for `PREFIX/Cellar/NAME/VERSION/bin/holdback` when it leads to the same file.
fn lasting(exe: PathBuf) -> PathBuf {
    let parts: Vec<_> = exe.components().collect();
    let link = parts.iter().rposition(|part| part.as_os_str() == "Cellar").filter(|at| at + 3 < parts.len()).map(|at| {
        let folder = parts[..at].iter().collect::<PathBuf>().join("opt").join(parts[at + 1]);
        folder.join(parts[at + 3..].iter().collect::<PathBuf>())
    });
    link.filter(|link| link.canonicalize().is_ok_and(|to| to == exe)).unwrap_or(exe)
}

/// When the last request or hook event came, in seconds since 1970. The clock on the wall goes on while the computer
/// sleeps.
static USED: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Notes that somebody needs the proxy now.
pub fn used() {
    USED.store(now(), Ordering::Relaxed);
}

/// What tells the file at `path` from another one that takes its place.
#[cfg(unix)]
fn file(path: &Path) -> Option<impl PartialEq + use<>> {
    use std::os::unix::fs::MetadataExt;
    let of = std::fs::metadata(path).ok()?;
    Some((of.dev(), of.ino(), of.size(), of.mtime(), of.mtime_nsec()))
}

/// Waits until another program lies at the place of this one, and starts it with `args` in this same process: the
/// service manager or the terminal that started this one sees it go on. Returns only when this program has no place.
#[cfg(unix)]
pub async fn follow(args: Vec<OsString>, times: Times) {
    let Ok(path) = program() else { return };
    let Some(own) = file(&path) else { return };
    loop {
        tokio::time::sleep(times.look).await;
        let ready = || file(&path).is_some_and(|at| at != own) && now() >= USED.load(Ordering::Relaxed) + times.quiet.as_secs();
        if !ready() {
            continue;
        }
        if works(&path).await && ready() {
            eprintln!("another holdback was installed at {}: it takes over", path.display());
            let e = std::os::unix::process::CommandExt::exec(std::process::Command::new(&path).args(&args));
            eprintln!("it did not start: {}", e.kind());
        }
        tokio::time::sleep(times.quiet).await;
    }
}

/// How often to look for another program, and for how long nobody may have needed the proxy before it takes over.
#[derive(Clone, Copy)]
pub struct Times {
    pub look: Duration,
    pub quiet: Duration,
}

/// The new process gives the private data of a conversation new placeholders. After an hour the providers have dropped
/// the prompt caches that would miss because of that.
pub const TIMES: Times = Times { look: Duration::from_secs(30), quiet: Duration::from_secs(3600) };

/// Whether the program at `path` starts on this computer and finds a made-up address. It fetches its model first when
/// that is not here yet, while this process still answers.
async fn works(path: &Path) -> bool {
    use tokio::io::AsyncWriteExt;
    let run = async {
        let mut child = tokio::process::Command::new(path)
            .args(["spans", "/dev/stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        child.stdin.take().context("no input")?.write_all(br#"{"texts": ["Mail ada.lovelace@example.com about it"]}"#).await?;
        anyhow::Ok(child.wait_with_output().await?)
    };
    let said = tokio::time::timeout(Duration::from_secs(1800), run).await;
    said.is_ok_and(|out| out.is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).contains("private_email")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hb-upgrade-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn script(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // a new file each time, as an installer makes one
        let _ = std::fs::remove_file(path);
        std::fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The service starts the link that Homebrew moves along, not the folder of one version, which the next upgrade
    /// removes. Every other place stays as it is.
    #[test]
    fn a_service_starts_the_link_that_survives_an_upgrade() {
        let dir = scratch("cellar");
        let version = |v: &str| dir.join("Cellar/holdback").join(v);
        script(&version("1.1.8").join("bin/holdback"), "echo holdback 1.1.8");
        let file = version("1.1.8").join("bin/holdback");
        assert_eq!(lasting(file.clone()), file, "no link leads there");
        std::fs::create_dir_all(dir.join("opt")).unwrap();
        symlink("../Cellar/holdback/1.1.8", dir.join("opt/holdback")).unwrap();
        let link = dir.join("opt/holdback/bin/holdback");
        assert_eq!(lasting(file), link);

        script(&version("1.1.9").join("bin/holdback"), "echo holdback 1.1.9");
        std::fs::remove_file(dir.join("opt/holdback")).unwrap();
        symlink("../Cellar/holdback/1.1.9", dir.join("opt/holdback")).unwrap();
        std::fs::remove_dir_all(version("1.1.8")).unwrap();
        let said = std::process::Command::new(&link).output().unwrap();
        assert_eq!(said.stdout, b"holdback 1.1.9\n");

        for other in ["/usr/local/bin/holdback", "/home/sam/.local/bin/holdback", "/x/Cellar", "/x/Cellar/holdback/1.1.8"] {
            assert_eq!(lasting(PathBuf::from(other)), PathBuf::from(other));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_proxy_that_cannot_follow_an_upgrade_is_named() {
        assert!(["0.6.0", "1.0.0", "1.1.4"].iter().all(|v| stays(v)));
        assert!(["1.1.9", "1.1.10", "1.2.0", "2.0.0", crate::setup::VERSION].iter().all(|v| !stays(v)));
    }

    /// Runs `child_follow` with a copy of this test program at a place of its own, puts `next` there meanwhile, and
    /// returns what the process said until it ended.
    fn followed(name: &str, next: &str) -> String {
        let dir = scratch(name);
        let place = dir.join("holdback");
        std::fs::copy(std::env::current_exe().unwrap(), &place).unwrap();
        let child = std::process::Command::new(&place)
            .args(["upgrade::tests::child_follow", "--exact", "--ignored", "--nocapture"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        while !dir.join("ready").exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        script(&dir.join("next"), next);
        std::fs::rename(dir.join("next"), &place).unwrap();
        let id = child.id();
        let out = child.wait_with_output().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).replace(&id.to_string(), "PID")
    }

    /// A process that follows for three seconds. It is in use for the first one.
    #[tokio::test]
    #[ignore = "run by its parents, with another program at its place"]
    async fn child_follow() {
        let times = Times { look: Duration::from_millis(50), quiet: Duration::from_secs(1) };
        used();
        let args = ["serve", "--port", "18787"].map(OsString::from).to_vec();
        let ready = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            std::fs::write(program().unwrap().with_file_name("ready"), "").unwrap();
            tokio::time::sleep(Duration::from_secs(3)).await;
        };
        tokio::select! { _ = follow(args, times) => {}, _ = ready => {} }
        println!("still the first program");
    }

    /// The new program goes on in the same process, once it has shown that it works.
    #[test]
    fn a_new_program_takes_over() {
        let said = followed("over", r#"[ "$1" = spans ] && { cat "$2" >/dev/null; echo '[{"refined": [[5, 29, "private_email"]]}]'; exit; }; echo "new program, process $$: $*""#);
        assert!(said.contains("new program, process PID: serve --port 18787") && !said.contains("still the first"), "{said}");
    }

    /// One that does not start, or finds nothing, leaves the running one alone.
    #[test]
    fn a_program_that_does_not_work_takes_nothing_over() {
        std::thread::scope(|s| {
            for (name, next) in [("broken", "exit 1"), ("blind", "cat \"$2\" >/dev/null; echo '[{\"refined\": []}]'")] {
                s.spawn(move || {
                    let said = followed(name, next);
                    assert!(said.contains("still the first program") && !said.contains("takes over"), "{name}: {said}");
                });
            }
        });
    }
}
