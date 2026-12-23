//! Repo-local oversight configuration loaded from `<repo-root>/.holdback.toml`.
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomRunner {
    pub pattern: String,
    pub kind: &'static str,
}

/// A number that the board follows: the last match of `pattern` in what a command that contains `command` prints.
#[derive(Debug, Clone, Default)]
pub struct Track {
    pub label: String,
    pub command: String,
    pub pattern: String,
    pub goal: Option<f64>,
}

impl Track {
    pub fn read(&self, cmd: &str, output: &str) -> Option<f64> {
        if !cmd.contains(&self.command) {
            return None;
        }
        let found = fancy_regex::Regex::new(&self.pattern).ok()?.captures_iter(output).flatten().last()?;
        found.get(1).or(found.get(0))?.as_str().replace([',', '_'], "").trim().parse().ok()
    }
}

#[derive(Debug, Clone, Default)]
pub struct OversightConfig {
    pub tracks: Vec<Track>,
    pub custom_runners: Vec<CustomRunner>,
    pub coverage_paths: Vec<String>,
    pub loaded_from: Option<PathBuf>,
}

impl OversightConfig {
    pub fn load(repo_root: &Path) -> Self {
        let path = repo_root.join(".holdback.toml");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut cfg = Self::parse(&raw);
        cfg.loaded_from = Some(path);
        cfg
    }

    pub fn parse(raw: &str) -> Self {
        let Ok(doc) = toml::from_str::<toml::Value>(raw) else {
            return Self::default();
        };
        let Some(table) = doc.get("oversight").and_then(|v| v.as_table()) else {
            return Self::default();
        };
        let mut custom_runners = Vec::new();
        for (key, kind) in [
            ("test_runners", "test"),
            ("lint_runners", "lint"),
            ("typecheck_runners", "typecheck"),
            ("build_runners", "build"),
            ("not_checks", "none"),
        ] {
            if let Some(arr) = table.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim)
                        && !s.is_empty()
                    {
                        custom_runners.push(CustomRunner {
                            pattern: s.to_string(),
                            kind,
                        });
                    }
                }
            }
        }
        let coverage_paths = table
            .get("coverage_paths")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::trim))
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        Self {
            tracks: Vec::new(),
            custom_runners,
            coverage_paths,
            loaded_from: None,
        }
    }

    /// Records whether `command` runs the tests, in the repository's `.holdback.toml`, and returns the file as it
    /// was for `restore`. Everything else in the file stays as the user wrote it. A file that cannot be read as
    /// TOML is left alone.
    pub fn remember(repo_root: &Path, command: &str, is_test: bool) -> Result<Option<String>> {
        let path = repo_root.join(".holdback.toml");
        let before = match std::fs::read_to_string(&path) {
            Ok(raw) => Some(raw),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let raw = before.clone().unwrap_or_default();
        let doc: toml::Table = toml::from_str(&raw).with_context(|| format!("{} is not valid TOML", path.display()))?;
        let (key, kind) = if is_test { ("test_runners", "test") } else { ("not_checks", "none") };
        let mut list: Vec<String> = Self::parse(&raw).custom_runners.into_iter().filter(|r| r.kind == kind).map(|r| r.pattern).collect();
        if list.iter().any(|c| c == command) {
            return Ok(before);
        }
        list.push(command.to_string());
        let line = format!("{key} = {}", toml::Value::from(list.clone()));
        let section = doc.get("oversight").and_then(|v| v.as_table());
        let after = if section.is_some_and(|t| t.contains_key(key)) {
            // The array may span lines. It starts on the line that begins with its key and ends where TOML says.
            let start = raw.match_indices(key).map(|(i, _)| i).find(|i| raw[..*i].rsplit('\n').next().is_some_and(|l| l.trim().is_empty()) && raw[i + key.len()..].trim_start().starts_with('='));
            let start = start.context("the list is written in a form holdback does not change")?;
            let end = raw[start..].match_indices(']').map(|(i, _)| start + i + 1).find(|end| toml::from_str::<toml::Table>(&raw[start..*end]).is_ok());
            let end = end.context("the list is written in a form holdback does not change")?;
            format!("{}{line}{}", &raw[..start], &raw[end..])
        } else if let Some(i) = raw.lines().position(|l| l.trim() == "[oversight]") {
            let mut lines: Vec<&str> = raw.lines().collect();
            lines.insert(i + 1, &line);
            lines.join("\n") + "\n"
        } else if section.is_some() {
            bail!("the [oversight] section is written in a form holdback does not change");
        } else {
            let gap = if raw.is_empty() || raw.ends_with("\n\n") { "" } else if raw.ends_with('\n') { "\n" } else { "\n\n" };
            format!("{raw}{gap}[oversight]\n{line}\n")
        };
        let known = Self::parse(&after);
        if !list.iter().all(|c| known.custom_runners.iter().any(|r| r.kind == kind && r.pattern == *c)) {
            bail!("{} did not take the change", path.display());
        }
        std::fs::write(&path, after).with_context(|| format!("write {}", path.display()))?;
        Ok(before)
    }

    /// Puts `.holdback.toml` back as `remember` found it.
    pub fn restore(repo_root: &Path, before: Option<&str>) -> Result<()> {
        let path = repo_root.join(".holdback.toml");
        match before {
            Some(raw) => std::fs::write(&path, raw),
            None => std::fs::remove_file(&path),
        }
        .with_context(|| format!("write {}", path.display()))
    }

    pub fn has_runners(&self) -> bool {
        !self.custom_runners.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_oversight_section_and_ignores_blanks() {
        let raw = r#"
[oversight]
test_runners = ["scripts/verify_all.sh", "  make check  ", ""]
lint_runners = ["make lint"]
coverage_paths = ["coverage/lcov.info", "coverage.json"]
"#;
        let cfg = OversightConfig::parse(raw);
        assert_eq!(cfg.custom_runners.len(), 3);
        assert_eq!(cfg.custom_runners[0], CustomRunner { pattern: "scripts/verify_all.sh".into(), kind: "test" });
        assert_eq!(cfg.custom_runners[1], CustomRunner { pattern: "make check".into(), kind: "test" });
        assert_eq!(cfg.custom_runners[2], CustomRunner { pattern: "make lint".into(), kind: "lint" });
        assert_eq!(cfg.coverage_paths, vec!["coverage/lcov.info", "coverage.json"]);
    }

    #[test]
    fn an_answer_is_added_without_touching_the_rest_of_the_file() {
        let dir = std::env::temp_dir().join(format!("hb-remember-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".holdback.toml");
        for (before, answer, after) in [
            (None, true, "[oversight]\ntest_runners = [\"make check\"]\n"),
            (None, false, "[oversight]\nnot_checks = [\"make check\"]\n"),
            (Some("# ours\n[other]\na = 1\n"), true, "# ours\n[other]\na = 1\n\n[oversight]\ntest_runners = [\"make check\"]\n"),
            (Some("[oversight] \ncoverage_paths = [\"a.info\"] # ours\n"), true, "[oversight] \ntest_runners = [\"make check\"]\ncoverage_paths = [\"a.info\"] # ours\n"),
            (Some("[oversight]\n  test_runners = [\n  \"./verify.sh\", # all [1]\n]\n[z]\n"), true, "[oversight]\n  test_runners = [\"./verify.sh\", \"make check\"]\n[z]\n"),
            (Some("[oversight]\ntest_runners = [\"make check\"]\n"), true, "[oversight]\ntest_runners = [\"make check\"]\n"),
        ] {
            let _ = std::fs::remove_file(&file);
            if let Some(raw) = before {
                std::fs::write(&file, raw).unwrap();
            }
            let was = OversightConfig::remember(&dir, "make check", answer).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), after);
            assert_eq!(was.as_deref(), before);
            OversightConfig::restore(&dir, was.as_deref()).unwrap();
            assert_eq!(std::fs::read_to_string(&file).ok().as_deref(), before);
        }
        for odd in ["[oversight\n", "oversight = { coverage_paths = [] }\n", "oversight.test_runners = [\"a\"]\n"] {
            std::fs::write(&file, odd).unwrap();
            assert!(OversightConfig::remember(&dir, "make check", true).is_err(), "{odd}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), odd);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
