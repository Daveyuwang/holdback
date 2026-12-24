//! The 1.x stability contract in docs/en/stability.md, checked against the code: commands and flags,
//! environment variables, placeholder syntax, saved files from 0.6.1 and 0.7.0, and proxy routes. A change that
//! fails here breaks a 1.x promise and waits for 2.0.0, or the guide and the changelog say what changed.
use crate::hooks::tests::{EMAIL, PERSON};
use crate::models::DISTILLED;
use crate::protocols::Kind;
use crate::vault::{Scope, Vault};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A placeholder, built here so that no literal one appears in the source.
fn ph(label: &str, n: usize) -> String {
    format!("[{label}_{n}]")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("holdback-contract-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn open(lists: &Path, store: &Path) -> Vault {
    Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists.to_path_buf(), store).unwrap()
}

fn restores(vault: &Vault, placeholder: &str, session: &str) -> bool {
    vault.restore(placeholder, false, &Scope::Session(Some(session))).0 != placeholder
}

#[test]
fn usage_lists_every_1x_command_and_flag() {
    let kept: &[(&str, &[&str])] = &[
        ("holdback serve", &["--port"]),
        ("holdback run claude", &["--upstream"]),
        ("holdback run codex", &["--upstream"]),
        ("holdback run opencode", &["--port"]),
        ("holdback run dsh", &["--upstream"]),
        ("holdback init", &["--harness", "--proxy", "--port", "--no-service", "--dry-run", "--json", "--undo"]),
        ("holdback setup", &["--proxy", "--port", "--no-service", "--dry-run", "--json"]),
        ("holdback service", &["install", "uninstall", "status", "--port", "--dry-run", "--json"]),
        ("holdback doctor", &["--port", "--json"]),
        ("holdback status", &["--port"]),
        ("holdback review", &["--port", "--masked"]),
        ("holdback keep", &[]),
        ("holdback replace", &[]),
        ("holdback prune", &["--port", "--retired", "--older-than", "--dry-run"]),
        ("holdback reset", &["--port", "--force"]),
        ("holdback hook", &[]),
        ("holdback --version", &[]),
        // preview commands: the names are kept
        ("holdback next", &[]),
        ("holdback board", &[]),
        ("holdback demo", &[]),
        ("holdback audit", &[]),
        ("holdback watch", &[]),
        ("holdback lock", &[]),
        ("holdback steer", &[]),
    ];
    for (command, flags) in kept {
        let lines: Vec<&str> = crate::USAGE.lines().filter(|l| l.trim_start().starts_with(command)).collect();
        assert!(!lines.is_empty(), "usage no longer lists `{command}`");
        // a flag may sit on the command's line or on the continuation lines of a later form of the command
        let text = crate::USAGE;
        for flag in *flags {
            assert!(lines.iter().any(|l| l.contains(flag)) || text.contains(&format!("{command} {flag}")) || text.contains(&format!("{} {flag}", command)), "usage no longer lists `{command} {flag}`");
        }
    }
}

#[test]
fn documented_environment_variables_are_read() {
    let sources = [
        include_str!("main.rs"),
        include_str!("server.rs"),
        include_str!("models.rs"),
        include_str!("setup.rs"),
        include_str!("vault.rs"),
        include_str!("hooks.rs"),
        include_str!("../../../install.sh"),
    ]
    .concat();
    for var in [
        "HOLDBACK_PORT",
        "HOLDBACK_UPSTREAMS",
        "HOLDBACK_KEY_ENV",
        "HOLDBACK_DETECTOR",
        "HOLDBACK_STUDENT_DIR",
        "HOLDBACK_MODEL_DIR",
        "HF_ENDPOINT",
        "HOLDBACK_HOOKS",
        "HOLDBACK_STATE_DIR",
        "HOLDBACK_CONFIG_DIR",
        "HOLDBACK_VERSION",
        "HOLDBACK_INSTALL_DIR",
        "HOLDBACK_ARCHIVE",
    ] {
        assert!(sources.contains(&format!("\"{var}\"")) || sources.contains(&format!("{var}=")) || sources.contains(&format!("${{{var}")), "nothing reads {var}");
    }
}

#[test]
fn proxy_routes_and_upstream_names() {
    let names = crate::server::upstreams();
    for name in ["anthropic", "openai", "deepseek", "deepseek-anthropic"] {
        assert!(names.contains_key(name), "upstream `{name}` is gone");
    }
    for (path, kind) in [
        ("/v1/messages", Kind::Anthropic),
        ("/v1/messages/count_tokens", Kind::Anthropic),
        ("/anthropic/v1/messages", Kind::Anthropic),
        ("/v1/chat/completions", Kind::Chat),
        ("/chat/completions", Kind::Chat),
        ("/v1/responses", Kind::Responses),
    ] {
        assert_eq!(Kind::of(path), Some(kind), "{path}");
    }
    for path in ["/v1/models", "/v1/embeddings", "/v1/responses/resp_1/input_items"] {
        assert_eq!(Kind::of(path), None, "{path} is not a redacted path");
    }
}

/// A placeholder is a label in capitals and a number in square brackets, with one of the documented labels.
#[test]
fn placeholders_keep_their_syntax() {
    let root = scratch("syntax");
    let lists = root.join("lists.json");
    crate::vault::correct(&lists, "replace", &["quillfeather-7".to_string()]).unwrap();
    let mut vault = Vault::open(DISTILLED.open(&DISTILLED.dir()).unwrap(), lists, &root.join("values.json")).unwrap();
    let text = format!("Reach {PERSON} at {EMAIL} about quillfeather-7. password=Zq8vN2kLp4Rt7wXy");
    let found = vault.replacements(&text).unwrap();
    assert!(found.len() >= 3, "{} replacements", found.len());
    let labels = [
        "PRIVATE_PERSON",
        "PRIVATE_EMAIL",
        "PRIVATE_PHONE",
        "PRIVATE_ADDRESS",
        "PRIVATE_URL",
        "PRIVATE_DATE",
        "ACCOUNT_NUMBER",
        "SECRET",
        "PRIVATE_VALUE",
    ];
    let mut seen = vec![];
    for (_, _, placeholder) in &found {
        let inner = placeholder.strip_prefix('[').and_then(|p| p.strip_suffix(']')).expect("brackets");
        let (label, number) = inner.rsplit_once('_').expect("label and number");
        assert!(labels.contains(&label), "undocumented label {label}");
        assert!(!number.is_empty() && number.chars().all(|c| c.is_ascii_digit()), "number {number}");
        seen.push(label.to_string());
    }
    assert!(seen.iter().any(|l| l == "PRIVATE_VALUE"), "a replace-list value has the label PRIVATE_VALUE");
    let _ = std::fs::remove_dir_all(&root);
}

/// `values.json` and `lists.json` as 0.6.1 and 0.7.0 wrote them: hook entries keep restoring where they did, entries
/// that 0.6 proxy requests added are removed, untagged entries restore nowhere, the counter carries on, a second
/// start reads the same, and the files stay readable only by the user.
#[cfg(unix)]
#[test]
fn reads_saved_files_from_0_6_1_and_0_7_0() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let (hook, proxy, untagged, current) = (ph("PRIVATE_EMAIL", 3), ph("PRIVATE_PERSON", 4), ph("PRIVATE_EMAIL", 5), ph("PRIVATE_PERSON", 6));
    let other_email = "rowan.fixture@quillmail.test";
    let other_key = "Zq8vN2kLp4Rt7wXy";

    // 0.6.1: no `sessions` lists; a proxy request's session starts with "proxy:"
    let root = scratch("upgrade-061");
    let (store, lists) = (root.join("values.json"), root.join("lists.json"));
    let saved_061 = json!({
        "counter": 40,
        "values": {hook.clone(): EMAIL, proxy.clone(): PERSON, untagged.clone(): other_email},
        "meta": {hook.clone(): {"session": "hook-a", "created": 1_700_000_000u64, "used": 1_700_000_100u64},
                 proxy.clone(): {"session": "proxy:anthropic:1"},
                 untagged.clone(): {}}
    });
    std::fs::write(&store, saved_061.to_string()).unwrap();
    std::fs::write(&lists, r#"{"keep": ["build-cache"], "replace": ["quillfeather-7"]}"#).unwrap();
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o644)).unwrap();
    for start in 0..2 {
        let mut vault = open(&lists, &store);
        assert!(restores(&vault, &hook, "hook-a"), "start {start}: a hook entry stopped restoring in its session");
        assert!(!restores(&vault, &hook, "hook-b"), "start {start}: a hook entry restores in another session");
        assert!(!restores(&vault, &proxy, "proxy:anthropic:1") && !restores(&vault, &proxy, "hook-a"), "start {start}: a 0.6 proxy entry survived");
        assert!(!restores(&vault, &untagged, "hook-a"), "start {start}: an untagged entry restores");
        // the counter carries on: a new value gets a number above the saved ones
        let fresh = vault.redact_in(&format!("password={other_key}{start}"), Some("hook-a")).unwrap();
        assert!(!fresh.contains(other_key), "start {start}: a new value was not replaced");
        vault.save().unwrap();
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&store).unwrap()).unwrap();
        assert!(after["counter"].as_u64().unwrap() >= 40, "the counter went back");
        assert!(after["values"].get(&proxy).is_none(), "the 0.6 proxy entry was saved again");
        assert_eq!(after["values"][&hook], json!(EMAIL), "a hook entry changed its placeholder");
        assert_eq!(mode(&store), 0o600);
    }
    let lists_now: Value = serde_json::from_str(&std::fs::read_to_string(&lists).unwrap()).unwrap();
    assert_eq!(lists_now, json!({"keep": ["build-cache"], "replace": ["quillfeather-7"]}), "opening rewrote the lists");
    let _ = std::fs::remove_dir_all(&root);

    // 0.7.0: `sessions` lists, as every later release writes them
    let root = scratch("upgrade-070");
    let (store, lists) = (root.join("values.json"), root.join("lists.json"));
    let saved_070 = json!({
        "counter": 9,
        "values": {current.clone(): PERSON, hook.clone(): EMAIL},
        "meta": {current.clone(): {"session": "s1", "sessions": ["s1", "s2"], "created": 1_800_000_000u64, "used": 1_800_000_500u64},
                 hook.clone(): {"sessions": []}}
    });
    std::fs::write(&store, saved_070.to_string()).unwrap();
    for start in 0..2 {
        let mut vault = open(&lists, &store);
        assert!(restores(&vault, &current, "s1") && restores(&vault, &current, "s2"), "start {start}");
        assert!(!restores(&vault, &current, "s3"), "start {start}");
        assert!(!restores(&vault, &hook, "s1"), "start {start}: an entry handed to no session restores");
        vault.save().unwrap();
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&store).unwrap()).unwrap();
        assert_eq!(after["values"][&current], json!(PERSON), "start {start}");
        assert_eq!(after["meta"][&current]["sessions"], json!(["s1", "s2"]), "start {start}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A save that cannot write keeps the earlier readable file.
#[cfg(unix)]
#[test]
fn a_failed_save_keeps_the_earlier_file() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("failed-save");
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let (store, lists) = (state.join("values.json"), root.join("lists.json"));
    // hook mode keeps its map in a file from the first value on
    let mut vault = open(&lists, &store);
    vault.keep_in(store.clone()).unwrap();
    vault.redact_in("password=Zq8vN2kLp4Rt7wXy", Some("s1")).unwrap();
    let before = std::fs::read_to_string(&store).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o500)).unwrap();
    let failed = vault.redact_in("token=Hx3mQ9pL2vR8sK4w", Some("s1"));
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_err(), "a hand-out whose save failed reported success");
    assert_eq!(std::fs::read_to_string(&store).unwrap(), before, "a failed save changed the earlier file");
    // the next start reads the earlier file
    let vault = open(&lists, &store);
    let saved: Value = serde_json::from_str(&before).unwrap();
    let (placeholder, _) = saved["values"].as_object().unwrap().iter().next().unwrap();
    assert!(restores(&vault, placeholder, "s1"), "the earlier entry no longer restores");
    let _ = std::fs::remove_dir_all(&root);
}

/// The program, the Claude Code plugin and the page are released together under one version, the changelog's newest.
#[test]
fn one_version_for_everything() {
    let files = [
        ("plugin.json", include_str!("../../../plugins/claude-code/.claude-plugin/plugin.json")),
        ("package.json", include_str!("../../../web/oversight/package.json")),
    ];
    for (file, text) in files {
        assert_eq!(serde_json::from_str::<Value>(text).unwrap()["version"], crate::setup::VERSION, "{file}");
    }
    let newest = include_str!("../../../CHANGELOG.md").lines().find_map(|line| line.strip_prefix("## ")).unwrap();
    assert!([crate::setup::VERSION, "Unreleased"].contains(&newest), "the changelog starts with {newest}");
}

/// The guide names only commands, flags, variables and keys that exist, and its page of all commands leaves out no flag
/// that the help text has. Both languages have the same variables.
#[test]
fn the_guide_matches_the_program() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let found = |pattern: &str, text: &str| -> BTreeSet<String> {
        let pattern = fancy_regex::Regex::new(pattern).unwrap();
        pattern.find_iter(text).map(|m| m.unwrap().as_str().to_string()).collect()
    };
    // `run claude` and `run codex` are both `run`. The bare command, which two or more spaces part from its description in the
    // help text, has the empty name.
    let name = |rest: &str| -> String { rest.split("  ").next().unwrap().split_whitespace().next().filter(|w| w.chars().all(|c| c.is_ascii_lowercase())).unwrap_or("").to_string() };
    // The flags in `text`, without those of other commands that it names in backticks.
    let flags = |text: &str| -> BTreeSet<String> {
        let others = fancy_regex::Regex::new("`holdback [^`]*`").unwrap();
        found("--[a-z][a-z-]*", &others.replace_all(text, ""))
    };

    // Each command with its flags, by the help text.
    let mut help: BTreeMap<String, BTreeSet<String>> = BTreeMap::from([(String::new(), BTreeSet::from(["--help".to_string()]))]);
    let mut command = None;
    for line in crate::USAGE.lines() {
        if let Some(rest) = line.strip_prefix("  holdback").filter(|rest| rest.is_empty() || rest.starts_with(' ')) {
            command = Some(name(rest));
        } else if !line.starts_with("    ") {
            command = None;
        }
        if let Some(command) = &command {
            help.entry(command.clone()).or_default().extend(flags(line));
        }
    }
    assert!(help.len() > 20, "the help text has another form: {help:?}");

    let mut variables = Vec::new();
    for lang in ["en", "zh"] {
        let dir = root.join("docs").join(lang);
        let mut listed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for line in read(&dir.join("commands.md")).lines() {
            if let Some((first, rest)) = line.strip_prefix("| `holdback").and_then(|row| row.split_once('`')) {
                listed.entry(name(first)).or_default().extend(flags(first).into_iter().chain(flags(rest)));
            }
        }
        for (command, flags) in &help {
            match command.as_str() {
                "" => assert!(listed.contains_key(""), "{lang}: the bare command is missing"),
                "hook" => {}
                _ => assert_eq!(listed.get(command), Some(flags), "docs/{lang}/commands.md and the help text differ for `holdback {command}`"),
            }
        }
        let configuration = read(&dir.join("configuration.md"));
        let rows = |of: &str| -> Vec<String> { configuration.lines().filter(|l| l.starts_with("| `")).flat_map(|l| found(of, l.split(" | ").next().unwrap())).collect() };
        variables.push(rows("HOLDBACK_[A-Z_]+|HF_ENDPOINT"));
        let keys = rows("[a-z]+_(?:runners|checks|paths)");
        assert_eq!(keys.len(), 6, "{keys:?}");
        for key in keys {
            let read = crate::oversight::config::OversightConfig::parse(&format!("[oversight]\n{key} = [\"make it\"]\n"));
            assert!(!read.custom_runners.is_empty() || !read.coverage_paths.is_empty(), "nothing reads `{key}`");
        }
    }
    assert_eq!(variables[0], variables[1]);

    let mut pages: Vec<PathBuf> = ["README.md", "README.zh-CN.md", "AGENT_SETUP.md", "SECURITY.md"].iter().map(|p| root.join(p)).collect();
    for lang in ["en", "zh"] {
        pages.extend(std::fs::read_dir(root.join("docs").join(lang)).unwrap().map(|f| f.unwrap().path()));
    }
    let mut code = read(&root.join("install.sh"));
    for dir in ["rust/holdback/src", "plugins/claude-code/hooks"] {
        for file in std::fs::read_dir(root.join(dir)).unwrap().map(|f| f.unwrap().path()) {
            if file.is_file() && !file.ends_with("contract.rs") {
                code += &read(&file);
            }
        }
    }
    for page in pages {
        let text = read(&page);
        let mut said: Vec<&str> = Vec::new();
        for (i, part) in text.split("```").enumerate() {
            match i % 2 {
                0 => said.extend(part.split('`').skip(1).step_by(2)),
                _ => said.extend(part.lines()),
            }
        }
        for line in said {
            let Some(rest) = line.strip_prefix("holdback").filter(|r| r.is_empty() || r.starts_with(' ')) else { continue };
            let known = help.get(&name(rest)).unwrap_or_else(|| panic!("{}: there is no `{line}`", page.display()));
            for flag in flags(rest) {
                assert!(known.contains(&flag), "{}: `{line}` has a flag that does not exist", page.display());
            }
        }
        for variable in found("HOLDBACK_[A-Z_]+", &text) {
            assert!(code.contains(&variable), "{}: nothing reads {variable}", page.display());
        }
    }
}

/// The first Claude Code that shows holdback its requests is the same in the program, the check with the real client and both
/// guides.
#[test]
fn one_claude_code_version_shows_its_requests() {
    let version = crate::setup::SHOWS_REQUESTS;
    let check = include_str!("../../../bench/check_hook_tools.py");
    assert!(check.contains(&format!("SHOWS_REQUESTS = ({})", version.replace('.', ", "))), "the check does not name {version}");
    for (name, text) in [
        ("hooks.rs", include_str!("hooks.rs")),
        ("setup.rs", &crate::setup::limits(&["claude"]).concat()),
        ("docs/en/claude-code.md", include_str!("../../../docs/en/claude-code.md")),
        ("docs/zh/claude-code.md", include_str!("../../../docs/zh/claude-code.md")),
        ("README.md", include_str!("../../../README.md")),
        ("README.zh-CN.md", include_str!("../../../README.zh-CN.md")),
    ] {
        assert!(text.contains(version), "{name} does not name Claude Code {version}");
    }
}

/// SECURITY.md says which tests show each guarantee: every row names at least one, and each test and script it names
/// exists. A name that ends in `*` stands for all tests that start with it, and `failed::name` for a test in `tests/failed.rs`.
#[test]
fn every_security_guarantee_names_a_test_that_exists() {
    let listed = std::process::Command::new(std::env::current_exe().unwrap()).arg("--list").output().unwrap();
    let listed = String::from_utf8(listed.stdout).unwrap();
    let tests: Vec<&str> = listed.lines().filter_map(|line| line.strip_suffix(": test")).collect();
    let table = include_str!("../../../SECURITY.md").lines().filter(|line| line.starts_with("| "));
    let rows: Vec<&str> = table.filter(|line| !line.starts_with("| Guarantee |") && !line.starts_with("| --- |")).collect();
    assert!(!rows.is_empty(), "SECURITY.md has no table of guarantees");
    for row in rows {
        let (guarantee, shown_by) = row.trim_matches(['|', ' ']).rsplit_once(" | ").unwrap();
        let (scripts, named): (Vec<&str>, Vec<&str>) = shown_by.split('`').skip(1).step_by(2).partition(|name| name.starts_with("bench/"));
        assert!(!named.is_empty(), "no test shows this guarantee: {guarantee}");
        for name in named {
            let apart = name.split_once("::").is_some_and(|(file, test)| {
                let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(file).with_extension("rs");
                std::fs::read_to_string(file).is_ok_and(|text| text.contains(&format!("#[test]\nfn {test}()")))
            });
            let exists = apart || name.strip_suffix('*').map_or(tests.contains(&name), |start| tests.iter().any(|test| test.starts_with(start)));
            assert!(exists, "there is no test `{name}`, which shows this guarantee: {guarantee}");
        }
        for script in scripts {
            assert!(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(script).exists(), "there is no {script}, which shows this guarantee: {guarantee}");
        }
    }
}
