//! Which files a shell command changes. Some of it stands in its text: `sed -i`, `cat > file`, `mv`, a patch, a script
//! that the command holds. Any other program may change files too, and only the time of their last change tells.
use crate::oversight::checks::{LOOKS, Place, Vars, Walk, Word, after_flags, heredocs, is_check, split_shell, unwrap, words};
use fancy_regex::Regex;
use std::sync::OnceLock;

/// A file that a command names where it changes files.
#[derive(Debug, Clone, PartialEq)]
pub struct Write {
    /// As written, from the folder that the shell command starts in.
    pub path: String,
    /// The simple command that does it, as `split_shell` counts them.
    pub seg: usize,
    /// It stands in a script that writes files, which may only read this one.
    pub maybe: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Writes {
    pub files: Vec<Write>,
    /// The first simple command that may have changed files it does not name.
    pub others: Option<usize>,
}

fn re_cached(slot: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pat).expect("static regex"))
}

/// The files that `cmd` changes.
pub fn read(cmd: &str) -> Writes {
    let mut r = Reader::default();
    r.command(cmd, &Place::default(), None);
    if r.moved {
        // Git gave the files their times.
        r.out.others = None;
    }
    r.out
}

#[derive(Default)]
struct Reader {
    out: Writes,
    vars: Vars,
    /// Git put other versions of files in their place.
    moved: bool,
}

impl Reader {
    /// Reads a command that starts at `place`. `within` is the simple command that it is a part of.
    fn command(&mut self, cmd: &str, place: &Place, within: Option<usize>) {
        let (text, bodies) = heredocs(cmd);
        let mut bodies = bodies.into_iter();
        let mut walk = Walk::from(place.clone());
        let segs = split_shell(&text);
        for (i, seg) in segs.iter().enumerate() {
            let start = walk.next(seg);
            let at = within.unwrap_or(i);
            let fed: String = bodies.by_ref().take(seg.masked.match_indices("<<").filter(|(p, _)| !seg.masked[..*p].ends_with('<') && !seg.masked[p + 2..].starts_with('<')).count()).collect();
            let (text, masked) = (&seg.text[start..], &seg.masked[start..]);
            for to in targets(text, masked) {
                self.add(at, &walk.here, &to);
            }
            let cuts = seg.pipes.iter().filter(|p| **p >= start).map(|p| p - start).chain([text.len()]);
            let mut from = 0;
            for to in cuts {
                let stage = words(&text[from..to], &masked[from..to]);
                from = (to + 1).min(text.len());
                if walk.enters(&stage) {
                    if let Some(dir) = self.vars.values(&walk.here.dir).and_then(|v| v.into_iter().next()) {
                        walk.here.dir = dir;
                    }
                    break;
                }
                if !self.vars.set(&stage) {
                    self.program(at, &stage, &fed, &walk.here);
                }
            }
        }
    }

    fn add(&mut self, seg: usize, place: &Place, word: &str) {
        let Some(paths) = self.vars.values(word).filter(|_| !place.dir.contains('$')) else {
            self.out.others.get_or_insert(seg);
            return;
        };
        for path in paths {
            self.put(seg, place, &path, false);
        }
    }

    fn put(&mut self, seg: usize, place: &Place, path: &str, maybe: bool) {
        if path.is_empty() || path.starts_with("/dev/") {
            return;
        }
        let path = if place.dir.is_empty() || path.starts_with(['/', '~']) { path.trim_start_matches("./").to_string() } else { format!("{}/{}", place.dir, path.trim_start_matches("./")) };
        if !self.out.files.iter().any(|w| w.path == path && w.seg == seg) {
            self.out.files.push(Write { path, seg, maybe });
        }
    }

    fn program(&mut self, seg: usize, stage: &[Word], fed: &str, place: &Place) {
        let mut at = place.clone();
        let w = unwrap(stage, &mut at);
        let Some((first, args)) = w.split_first() else { return };
        let plain = |args: &[Word]| args.iter().filter(|a| !a.masked.starts_with('-')).map(|a| a.text.to_string()).collect::<Vec<_>>();
        match first.name() {
            "done" | "fi" | "esac" | "}" | ":" | ";;" | "break" | "continue" | "shift" | "trap" => {}
            "tee" | "rm" | "unlink" => plain(args).iter().for_each(|f| self.add(seg, &at, f)),
            "sed" | "gsed" | "perl" | "ruby" if in_place(args) => {
                for f in edited(first.name(), args) {
                    self.add(seg, &at, f);
                }
            }
            "mv" | "cp" => self.moves(seg, &at, first.name() == "mv", plain(args)),
            "xargs" | "find" | "fd" | "parallel" => {
                if args.iter().any(|a| matches!(a.name(), "sed" | "perl" | "ruby" | "mv" | "cp" | "rm" | "tee" | "sh" | "bash" | "node" | "-delete") || a.name().starts_with("python")) {
                    self.out.others.get_or_insert(seg);
                }
            }
            "git" => {
                let rest = after_flags(args, &["-c"], &["-C"], &mut at);
                let Some((verb, args)) = rest.split_first() else { return };
                match verb.masked {
                    "apply" | "am" if !fed.is_empty() => self.patch(seg, &at, fed),
                    "apply" | "am" | "cherry-pick" | "revert" => drop(self.out.others.get_or_insert(seg)),
                    "rm" => plain(args).iter().for_each(|f| self.add(seg, &at, f)),
                    "mv" => self.moves(seg, &at, true, plain(args)),
                    "reset" => self.moved |= args.iter().any(|a| a.masked == "--hard"),
                    "stash" => self.moved |= !args.iter().any(|a| matches!(a.masked, "list" | "show" | "drop")),
                    "checkout" | "switch" | "pull" | "merge" | "rebase" | "restore" | "clean" | "bisect" => self.moved = true,
                    _ => {}
                }
            }
            "gh" => self.moved |= args.iter().any(|a| a.masked == "checkout"),
            "patch" | "apply_patch" if !fed.is_empty() || args.iter().any(|a| a.text.contains("*** Begin Patch")) => {
                let text = args.iter().map(|a| a.unquoted()).chain([fed]).collect::<Vec<_>>().join("\n");
                self.patch(seg, &at, &text);
            }
            name if matches!(name, "sh" | "bash" | "zsh" | "node" | "bun" | "deno" | "tsx" | "ts-node" | "ruby" | "perl") || name.starts_with("python") => {
                let inline = args.iter().position(|a| matches!(a.masked, "-c" | "-lc" | "-e" | "--eval" | "-p" | "-pe" | "eval")).and_then(|i| args.get(i + 1));
                let text = match inline {
                    Some(a) if a.text.starts_with('"') => a.unquoted().replace("\\\"", "\"").replace("\\$", "$").replace("\\\\", "\\"),
                    Some(a) => a.unquoted().to_string(),
                    None if args.iter().all(|a| a.masked.starts_with('-')) => fed.to_string(),
                    None => String::new(),
                };
                if text.is_empty() {
                    self.out.others.get_or_insert(seg);
                } else if matches!(name, "sh" | "bash" | "zsh") {
                    self.command(&text, &at, Some(seg));
                } else {
                    self.script(seg, &at, &text);
                }
            }
            name if LOOKS.split_whitespace().any(|l| l == name) || formats(w) => {}
            _ if is_check(w) && !args.iter().any(|a| matches!(a.masked, "--fix" | "--write" | "-u") || a.masked.starts_with("--update")) => {}
            _ => drop(self.out.others.get_or_insert(seg)),
        }
    }

    /// `mv` and `cp`: the last path is where the others go.
    fn moves(&mut self, seg: usize, at: &Place, gone: bool, mut paths: Vec<String>) {
        let Some(to) = paths.pop() else { return };
        // A name without an ending is a folder's.
        let folder = paths.len() > 1 || !to.trim_matches(['"', '\'']).rsplit('/').next().is_some_and(|n| n.contains('.') && n != "." && n != "..");
        for from in &paths {
            if gone {
                self.add(seg, at, from);
            }
            if folder {
                self.add(seg, at, &format!("{}/{}", to.trim_end_matches('/'), from.rsplit('/').next().unwrap_or(from)));
            }
        }
        if !folder {
            self.add(seg, at, &to);
        }
    }

    fn patch(&mut self, seg: usize, at: &Place, text: &str) {
        for line in text.lines() {
            let own = ["*** Update File:", "*** Add File:", "*** Delete File:", "*** Move to:"].iter().find_map(|p| line.strip_prefix(p));
            let path = own.or_else(|| line.strip_prefix("+++ ").map(|p| p.strip_prefix("b/").unwrap_or(p))).or_else(|| line.strip_prefix("--- ").map(|p| p.strip_prefix("a/").unwrap_or(p)));
            if let Some(path) = path {
                self.put(seg, at, path.split('\t').next().unwrap_or(path).trim(), false);
            }
        }
    }

    /// The files that a script in Python, JavaScript or Ruby names, when it writes any.
    fn script(&mut self, seg: usize, at: &Place, code: &str) {
        static WRITES: OnceLock<Regex> = OnceLock::new();
        static STARTS: OnceLock<Regex> = OnceLock::new();
        static ROOTED: OnceLock<Regex> = OnceLock::new();
        static JOINED: OnceLock<Regex> = OnceLock::new();
        static SURE: OnceLock<Regex> = OnceLock::new();
        static WRITTEN: OnceLock<Regex> = OnceLock::new();
        static GIVEN: OnceLock<Regex> = OnceLock::new();
        static NAMED: OnceLock<Regex> = OnceLock::new();
        let writes = re_cached(
            &WRITES,
            r#"\.write(?:_text|_bytes|lines)?\(|\bopen\([^()\n]*,\s*(?:mode\s*=\s*)?['"](?:[wax]|r\+)|\b(?:writeFile|appendFile|copyFile|rename|unlink|rm)(?:Sync)?\(|createWriteStream\(|Bun\.write\(|File\.write\(|\bshutil\.|\bos\.(?:rename|replace|remove|unlink)\("#,
        );
        if !writes.is_match(code).unwrap_or(false) {
            let starts = re_cached(&STARTS, r"\bsubprocess\b|\bos\.system\(|child_process|\bexec(?:Sync|File)?\(|\bspawn");
            if starts.is_match(code).unwrap_or(false) {
                self.out.others.get_or_insert(seg);
            }
            return;
        }
        self.out.others.get_or_insert(seg);
        // `f"{ROOT}/src/a.rs"` and `ROOT / "src" / "a.rs"` lead to `src/a.rs`, most often from where the script starts.
        let code = re_cached(&ROOTED, r"\$?\{\w+\}/").replace_all(code, "");
        let code = re_cached(&JOINED, r#"['"]\s*/\s*['"]"#).replace_all(&code, "/");
        let all = |re: &Regex| re.captures_iter(&*code).flatten().map(|c| c.iter().skip(1).flatten().map(|m| m.as_str().to_string()).collect::<Vec<_>>()).collect::<Vec<_>>();
        let sure = re_cached(
            &SURE,
            r#"\bopen\(\s*[rf]?['"]([^'"\n]+)['"]\s*,\s*(?:mode\s*=\s*)?['"][wax]|Path\(\s*['"]([^'"\n]+)['"]\s*\)\.write_|(?:(?:writeFile|appendFile)(?:Sync)?|Bun\.write|File\.write)\(\s*['"`]([^'"`\n]+)['"`]"#,
        );
        let written = re_cached(&WRITTEN, r#"\bopen\(\s*([A-Za-z_]\w*)\s*,\s*(?:mode\s*=\s*)?['"][wax]|\b([A-Za-z_]\w*)\.write_(?:text|bytes)\(|(?:writeFile|appendFile)(?:Sync)?\(\s*([A-Za-z_]\w*)\s*,"#);
        let given = re_cached(&GIVEN, r#"\b([A-Za-z_]\w*)\s*=\s*(?:[\w.]*Path\(\s*)?[rf]?['"]([^'"\n]+)['"]"#);
        let names: Vec<String> = all(written).concat();
        let of_names = all(given).into_iter().filter(|g| names.contains(&g[0])).map(|mut g| g.swap_remove(1));
        for path in all(sure).concat().into_iter().chain(of_names) {
            self.put(seg, at, &path, false);
        }
        for path in all(re_cached(&NAMED, r#"['"`]([\w.@~+/-]*[\w@+-]\.[A-Za-z]\w{0,9})['"`]"#)).concat() {
            self.put(seg, at, &path, true);
        }
    }
}

/// The files that a command's output goes to.
fn targets(text: &str, masked: &str) -> Vec<String> {
    static TO: OnceLock<Regex> = OnceLock::new();
    if !masked.contains('>') {
        return Vec::new();
    }
    let re = re_cached(&TO, r"(?<![-=>])>>?\|?\s*(?![&(>])([^\s;&|()<>]+)");
    re.captures_iter(masked).flatten().filter_map(|m| m.get(1)).map(|g| text[g.start()..g.end()].to_string()).collect()
}

/// Whether `sed`, `perl` or `ruby` changes the files instead of printing.
fn in_place(args: &[Word]) -> bool {
    args.iter().any(|a| a.masked.starts_with("--in-place") || a.masked.strip_prefix('-').is_some_and(|f| !f.starts_with(['-', 'M', 'I']) && f.split(['.', '\'', '"']).next().is_some_and(|f| f.contains('i'))))
}

/// The files among the arguments of `sed -i` and its like.
fn edited<'a>(name: &str, args: &[Word<'a>]) -> Vec<&'a str> {
    let (mut files, mut scripted, mut skip) = (Vec::new(), false, false);
    for (i, a) in args.iter().enumerate() {
        if std::mem::take(&mut skip) {
            continue;
        }
        let empty = a.text == "''" || a.text == "\"\"";
        if empty && i > 0 && args[i - 1].masked.starts_with('-') {
            // `sed -i ''` on macOS keeps no copy.
        } else if a.masked.starts_with('-') && a.masked.len() > 1 {
            skip = a.masked == "--expression" || !a.masked.starts_with("--") && (a.masked.ends_with('e') || name == "sed" && a.masked.ends_with('f') || name == "perl" && a.masked.ends_with('E'));
            scripted |= skip;
        } else if scripted {
            files.push(a.text);
        } else {
            scripted = true;
        }
    }
    files
}

/// Whether the command only lays code out anew, which changes nothing that a test could see.
fn formats(w: &[Word]) -> bool {
    const NAMES: [&str; 14] = ["fmt", "format", "prettier", "black", "gofmt", "gofumpt", "goimports", "rustfmt", "isort", "yapf", "shfmt", "swiftformat", "dprint", "taplo"];
    w.iter().take(3).any(|a| a.name().split([':', '-', '_']).any(|p| NAMES.contains(&p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files of a command: `path@simple command`, with `?` for one that a script may only read, and `+` with the
    /// simple command that may have changed others.
    fn told(cmd: &str) -> String {
        let w = read(cmd);
        let mut out: Vec<String> = w.files.iter().map(|f| format!("{}@{}{}", f.path, f.seg, if f.maybe { "?" } else { "" })).collect();
        out.extend(w.others.map(|s| format!("+{s}")));
        out.join(" ")
    }

    #[test]
    fn commands_that_change_files_name_them() {
        for (cmd, want) in [
            ("sed -i 's/a/b/' src/a.rs", "src/a.rs@0"),
            ("sed -i '' 's/a/b/' src/a.rs src/b.rs", "src/a.rs@0 src/b.rs@0"),
            ("sed -i.bak -E 's/a/b/' src/a.rs && rm src/a.rs.bak", "src/a.rs@0 src/a.rs.bak@1"),
            ("sed -i '' -e 's/a/b/' -e 's/c/d/' src/a.rs", "src/a.rs@0"),
            ("sed -n '1,5p' src/a.rs", ""),
            ("perl -pi -e 's/a/b/' src/a.rs", "src/a.rs@0"),
            ("perl -0pi -e 's/a/b/' src/a.rs", "src/a.rs@0"),
            ("perl -ne 'print if /a/' src/a.rs", "+0"),
            ("cd web && sed -i 's/a/b/' src/a.ts", "web/src/a.ts@1"),
            ("(cd web && sed -i 's/a/b/' a.ts); sed -i 's/a/b/' b.ts", "web/a.ts@1 b.ts@2"),
            ("F=src/a.rs; sed -i 's/a/b/' \"$F\"", "src/a.rs@1"),
            ("for f in src/a.rs src/b.rs; do sed -i 's/a/b/' $f; done", "src/a.rs@1 src/b.rs@1"),
            ("if [ -f a.rs ]; then sed -i 's/a/b/' a.rs; fi", "a.rs@1"),
            ("sed -i 's/a/b/' src/*.rs", "+0"),
            ("grep -rl a src | xargs sed -i 's/a/b/'", "+0"),
            ("cat > src/a.rs <<'E'\nfn a() {}\nE", "src/a.rs@0"),
            ("cat <<E >> src/a.rs\nx > y.rs\nE\ncargo test", "src/a.rs@0"),
            ("echo x > a.rs; printf 'y' >>b.rs 2>/dev/null", "a.rs@0 b.rs@1"),
            ("tee -a src/a.rs <<E\nx\nE", "src/a.rs@0"),
            ("cargo test > out.log 2>&1", "out.log@0"),
            ("echo 'a -> b' && [[ 1 -gt 0 ]]", ""),
            ("mv a.rs src/b.rs", "a.rs@0 src/b.rs@0"),
            ("cp a.rs b.rs src/", "src/a.rs@0 src/b.rs@0"),
            ("git mv a.rs src", "a.rs@0 src/a.rs@0"),
            ("rm -f src/a.rs", "src/a.rs@0"),
            ("git apply <<'E'\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-a\n+b\nE", "src/a.rs@0"),
            ("git -C web apply fix.patch", "+0"),
            ("apply_patch <<'E'\n*** Begin Patch\n*** Update File: src/a.rs\n@@\n-a\n+b\n*** End Patch\nE", "src/a.rs@0"),
            ("bash -c 'cd web && echo x > a.ts'", "web/a.ts@0"),
            ("cat <<<x > a.rs\necho y > b.rs", "a.rs@0 b.rs@1"),
        ] {
            assert_eq!(told(cmd), want, "{cmd}");
        }
    }

    #[test]
    fn scripts_name_what_they_write_and_what_they_may() {
        for (cmd, want) in [
            ("python3 - <<'E'\np = 'src/a.rs'; t = open(p).read()\nopen(p, 'w').write(t.replace('a', 'b'))\nE", "src/a.rs@0 +0"),
            ("python3 - <<'E'\nfrom pathlib import Path\np = Path(\"src/a.rs\")\np.write_text(p.read_text())\nE", "src/a.rs@0 +0"),
            ("python3 -c \"open('src/a.rs', 'w').write('x')\"", "src/a.rs@0 +0"),
            ("python3 - <<'E'\nt = open('src/b.rs').read()\nopen('src/a.rs', 'w').write(t)\nE", "src/a.rs@0 src/b.rs@0? +0"),
            ("python3 - <<'E'\ndef r(f, a, b):\n    s = open(f).read()\n    open(f, 'w').write(s.replace(a, b))\nr('src/a.rs', 'x', 'y')\nE", "src/a.rs@0? +0"),
            ("uv run python - <<'E'\n(ROOT / 'src' / 'a.rs').write_text('x')\nE", "src/a.rs@0? +0"),
            ("python3 - <<'E'\nopen(f'{ROOT}/src/a.rs', 'w').write('x')\nE", "src/a.rs@0 +0"),
            ("node -e \"require('fs').writeFileSync('src/a.ts', 'x')\"", "src/a.ts@0 +0"),
            ("python3 - <<'E'\nprint(open('src/a.rs').read().count('x'))\nE", ""),
            ("python3 - <<'E'\nimport subprocess\nsubprocess.run(['make'])\nE", "+0"),
        ] {
            assert_eq!(told(cmd), want, "{cmd}");
        }
    }

    #[test]
    fn programs_may_change_files_and_checks_formatters_and_git_do_not() {
        for (cmd, want) in [
            ("python3 fix.py", "+0"),
            ("cargo test; ./gen.sh", "+1"),
            ("npm run generate", "+0"),
            ("npm install left-pad", "+0"),
            ("ruff check --fix .", "+0"),
            ("cargo test && cargo clippy", ""),
            ("cargo fmt && npx prettier --write . && ruff format .", ""),
            ("npm run format", ""),
            ("ls; cat a.rs; git status; git diff | head", ""),
            // A stash gives every file a new time.
            ("git stash; ./bench.sh; git stash pop", ""),
            ("git checkout main && python3 fix.py", ""),
            ("x=$(git rev-parse HEAD); echo $x", ""),
        ] {
            assert_eq!(told(cmd), want, "{cmd}");
        }
    }
}
