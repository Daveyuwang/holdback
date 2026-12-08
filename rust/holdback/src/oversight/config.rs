//! Repo-local oversight configuration loaded from `<repo-root>/.holdback.toml`.
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomRunner {
    pub pattern: String,
    pub kind: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct OversightConfig {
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
            custom_runners,
            coverage_paths,
            loaded_from: None,
        }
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
}
