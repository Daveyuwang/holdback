//! What stays on this computer, as the page shows and switches it: the clients that holdback covers, the kinds of
//! values it keeps, and the values of one session. A real value is handed out only alone, when the user asks for it.
use crate::oversight::open;
use crate::oversight::trace::SessionTrace;
use crate::setup::{self, Env, InitOptions};
use crate::vault;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What each switch for a kind of values covers. Keys, passwords and account numbers have none.
const GROUPS: [(&str, &[&str]); 2] = [("contact", &["private_email", "private_phone"]), ("names", &["private_person", "private_address", "private_url", "private_date"])];

pub struct Guard {
    /// The user's corrections, `lists.json`.
    lists: PathBuf,
    /// The map that hook mode saves, `values.json`.
    store: PathBuf,
    /// The clients of this computer. Without it they are made up, and a switch changes `pretend` only.
    env: Option<Env>,
    pretend: Mutex<BTreeMap<&'static str, bool>>,
    port: u16,
    /// Also start the background service that a client in proxy mode needs.
    service: bool,
}

/// One value that stayed here: what stands in for it, what it came from, and the value where it is still known.
struct Kept {
    id: String,
    from: String,
    value: Option<String>,
}

fn group(stand_in: &str) -> &'static str {
    let label = vault::placeholder_label(stand_in);
    GROUPS.iter().find(|(_, labels)| labels.contains(&label.as_str())).map_or("secret", |(name, _)| name)
}

impl Guard {
    pub fn real(port: u16) -> Self {
        Self { lists: crate::lists_file(), store: crate::store_file(), env: Env::from_system().ok(), pretend: Mutex::default(), port, service: true }
    }

    /// The protection of a made-up project, all inside `state`.
    pub fn made_up(state: &Path) -> Self {
        Self { lists: state.join("lists.json"), store: state.join("values.json"), env: None, pretend: Mutex::new(BTreeMap::from([("claude", true), ("opencode", true)])), port: 0, service: false }
    }

    /// The port of the proxy, whose memory holds the values that only it met.
    pub fn port(&self) -> Option<u16> {
        self.env.is_some().then_some(self.port)
    }

    /// The environment of the clients as they see it in `root`, whose settings may differ from the user's own.
    fn env(&self, root: &Path) -> Option<Env> {
        self.env.clone().map(|env| Env { cwd: root.to_path_buf(), ..env })
    }

    /// The clients and whether holdback covers each. Reads their settings and runs nothing.
    fn clients(&self, root: &Path) -> Vec<(&'static str, bool, bool)> {
        match self.env(root) {
            Some(env) => setup::covered(&env, self.port).into_iter().map(|(name, on)| (name, on, on || name != "codex" || env.set_vars.contains(setup::CODEX_KEY_ENV))).collect(),
            None => self.pretend.lock().expect("lock").iter().map(|(name, on)| (*name, *on, true)).chain([("codex", false, false)]).collect(),
        }
    }

    /// Whether holdback covers any client here. None when there is no client.
    pub fn on(&self, root: &Path) -> Option<bool> {
        let clients = self.clients(root);
        (!clients.is_empty()).then(|| clients.iter().any(|(_, on, _)| *on))
    }

    /// The switches.
    pub fn json(&self, root: &Path) -> Result<Value> {
        let through = vault::read_lists(&self.lists)?["keep_kinds"].clone();
        let kinds: serde_json::Map<String, Value> = GROUPS.iter().map(|(name, labels)| (name.to_string(), json!(!labels.iter().all(|l| through.as_array().is_some_and(|t| t.iter().any(|k| k == l)))))).collect();
        let home = std::env::var("HOME").unwrap_or_default();
        let short = |p: PathBuf| {
            let p = p.display().to_string();
            p.strip_prefix(&home).filter(|rest| !home.is_empty() && rest.starts_with('/')).map_or(p.clone(), |rest| format!("~{rest}"))
        };
        let clients: Vec<Value> = self.clients(root).into_iter().map(|(name, on, able)| {
            json!({"id": name, "name": open::who(name), "file": self.env.as_ref().map(|env| short(setup::settings_file(env, name))), "on": on, "able": able})
        }).collect();
        let model = crate::models::named(&std::env::var("HOLDBACK_DETECTOR").unwrap_or_default())?;
        Ok(json!({"clients": clients, "kinds": kinds, "fetch": (self.env.is_some() && !model.cached()).then_some(model.size)}))
    }

    /// Covers `client` with holdback or takes it out again, as `holdback init` does. The answer says why when the client
    /// is not as asked afterwards.
    pub async fn switch(&self, root: &Path, client: &str, on: bool) -> Result<Option<String>> {
        let Some(env) = self.env(root) else {
            *self.pretend.lock().expect("lock").iter_mut().find(|(name, _)| **name == client).context("no such client")?.1 = on;
            return Ok(None);
        };
        let ask = |names: Vec<String>| InitOptions { harnesses: names, port: self.port, proxy: false, install_service: self.service, dry_run: false, as_json: false, undo: !on };
        let report = setup::run_init(&env, &ask(vec![client.to_string()])).await?;
        let covered = setup::covered(&env, self.port);
        // With the last client goes the background service, which then serves nobody.
        if !on && covered.iter().all(|(_, on)| !on) {
            setup::run_init(&env, &ask(vec![])).await?;
        }
        let as_asked = covered.iter().any(|(name, is)| *name == client && *is == on);
        Ok((!as_asked).then(|| report["harnesses"][0]["notes"][0].as_str().unwrap_or("the settings of this client did not change").to_string()))
    }

    /// Keeps a kind of values here, or lets it through to every agent.
    pub fn keep_kind(&self, name: &str, on: bool) -> Result<()> {
        let (_, labels) = GROUPS.iter().find(|(n, _)| *n == name).context("no such kind")?;
        vault::keep_kinds(&self.lists, labels, !on)
    }

    /// The values of a session: those that stand-ins in its record name, and those that the proxy, whose answer is
    /// `held`, met in it. `name` is what the client calls the session.
    fn values(&self, trace: &SessionTrace, name: &str, held: Option<&Value>) -> Vec<Kept> {
        let mut out: Vec<Kept> = Vec::new();
        if !trace.marks.kept.is_empty() {
            let saved: Value = vault::read_private(&self.store).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            let mut known = vault::saved_in(&saved, name);
            out.extend(trace.marks.kept.iter().map(|(_, from, id)| Kept { id: id.clone(), from: from.clone(), value: known.remove(id) }));
        }
        for row in held.and_then(Value::as_array).into_iter().flatten() {
            let here = !name.is_empty() && row["sessions"].as_array().is_some_and(|s| s.iter().filter_map(Value::as_str).any(|s| s.starts_with("proxy:") && s.contains(name)));
            if let (true, Some(id), Some(value)) = (here, row["placeholder"].as_str(), row["value"].as_str())
                && !out.iter().any(|k| k.id == id)
            {
                out.push(Kept { id: id.into(), from: String::new(), value: Some(value.into()) });
            }
        }
        out
    }

    /// The values of a session as the page lists them, without the values.
    pub fn rows(&self, trace: &SessionTrace, name: &str, held: Option<&Value>) -> Result<Vec<Value>> {
        let lists = vault::read_lists(&self.lists)?;
        let has = |key: &str, v: &str| lists[key].as_array().is_some_and(|l| l.iter().any(|x| x == v));
        Ok(self.values(trace, name, held).into_iter().map(|k| {
            let value = k.value.as_deref();
            json!({
                "id": k.id, "kind": group(&k.id), "from": k.from,
                "size": value.map(|v| v.chars().count()),
                "through": value.is_some_and(|v| has("keep", v)),
                "listed": value.is_some_and(|v| has("replace", v)),
            })
        }).collect())
    }

    /// One value, for the moment that the user looks at it.
    pub fn value(&self, trace: &SessionTrace, name: &str, held: Option<&Value>, id: &str) -> Result<String> {
        self.values(trace, name, held).into_iter().find(|k| k.id == id).and_then(|k| k.value).context("this value is not known any more")
    }

    /// Lets one value through to the agents, or keeps it here again.
    pub fn let_through(&self, value: &str, through: bool) -> Result<()> {
        if vault::read_lists(&self.lists)?["replace"].as_array().is_some_and(|l| l.iter().any(|v| v == value)) {
            bail!("holdback replace lists this value, so it always stays here");
        }
        vault::correct(&self.lists, if through { "keep" } else { "" }, &[value.to_string()])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oversight::open::tests::folder;

    const SECRET: &str = "made-up-password-41";
    const MAIL: &str = "mina.okafor@northwind.example";

    fn stand_in(label: &str, n: usize) -> String {
        format!("[{label}_{n}]")
    }

    /// The protection of `name`'s own folder, with a session `one` that met a password and an address, and another
    /// that met something else.
    fn made(name: &str) -> (PathBuf, Guard, SessionTrace) {
        let dir = folder(name);
        let guard = Guard::made_up(&dir);
        let (a, b, c) = (stand_in("SECRET", 301), stand_in("PRIVATE_EMAIL", 302), stand_in("PRIVATE_PERSON", 303));
        let saved = json!({"counter": 303, "values": {&a: SECRET, &b: MAIL, &c: "Rosa Lindqvist"}, "meta": {&a: {"sessions": ["one"]}, &b: {"sessions": ["one", "two"]}, &c: {"sessions": ["two"]}}});
        vault::write_private(&guard.store, saved.to_string().as_bytes()).unwrap();
        let mut trace = SessionTrace::default();
        // the record of the first also quotes a stand-in that was given to the second
        trace.marks.kept = vec![(1, ".env".into(), a), (2, "users.csv".into(), b), (3, "notes.md".into(), c)];
        (dir, guard, trace)
    }

    #[test]
    fn a_session_shows_its_own_values_and_none_of_them_in_the_list() {
        let (dir, guard, trace) = made("guard-own");
        let rows = guard.rows(&trace, "one", None).unwrap();
        assert_eq!(rows.iter().map(|r| (r["from"].as_str().unwrap(), r["kind"].as_str().unwrap(), r["size"].as_u64())).collect::<Vec<_>>(), [(".env", "secret", Some(19)), ("users.csv", "contact", Some(29)), ("notes.md", "names", None)]);
        let text = json!(rows).to_string();
        assert!(![SECRET, MAIL, "Lindqvist"].iter().any(|v| text.contains(v)), "{text}");
        assert_eq!(guard.value(&trace, "one", None, &stand_in("SECRET", 301)).unwrap(), SECRET);
        assert!(guard.value(&trace, "one", None, &stand_in("PRIVATE_PERSON", 303)).is_err(), "a value of another session was handed out");
        assert!(guard.value(&trace, "one", None, &stand_in("SECRET", 999)).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_only_the_proxy_met_is_told_by_the_name_of_the_session() {
        let (dir, guard, _) = made("guard-proxy");
        let held = json!([
            {"placeholder": stand_in("SECRET", 7), "value": SECRET, "sessions": ["proxy:anthropic:one-1111:00ff"]},
            {"placeholder": stand_in("PRIVATE_EMAIL", 8), "value": MAIL, "sessions": ["proxy:anthropic:two-2222:00ff"]},
            {"placeholder": stand_in("SECRET", 9), "value": "from an older proxy"},
            {"placeholder": stand_in("SECRET", 10), "value": "from a hook", "sessions": ["one-1111"]},
        ]);
        let of = |name: &str| guard.rows(&SessionTrace::default(), name, Some(&held)).unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(of("one-1111"), [stand_in("SECRET", 7)]);
        assert_eq!(of("two-2222"), [stand_in("PRIVATE_EMAIL", 8)]);
        assert!(of("three").is_empty() && of("").is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_value_goes_through_until_the_user_takes_it_back() {
        let (dir, guard, trace) = made("guard-through");
        let through = || guard.rows(&trace, "one", None).unwrap()[1]["through"] == true;
        guard.let_through(MAIL, true).unwrap();
        assert!(through());
        assert_eq!(vault::read_lists(&guard.lists).unwrap()["keep"], json!([MAIL]));
        guard.let_through(MAIL, false).unwrap();
        assert!(!through());
        assert_eq!(vault::read_lists(&guard.lists).unwrap(), json!({"keep": [], "replace": []}));
        // what the user listed with `holdback replace` has no switch
        vault::correct(&guard.lists, "replace", &[MAIL.to_string()]).unwrap();
        assert!(guard.let_through(MAIL, true).is_err());
        assert_eq!(guard.rows(&trace, "one", None).unwrap()[1]["listed"], true);
        assert_eq!(vault::read_lists(&guard.lists).unwrap()["replace"], json!([MAIL]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_kind_is_kept_or_let_through() {
        let (dir, guard, _) = made("guard-kinds");
        let kinds = || guard.json(&dir).unwrap()["kinds"].clone();
        assert_eq!(kinds(), json!({"contact": true, "names": true}));
        guard.keep_kind("names", false).unwrap();
        assert_eq!(kinds(), json!({"contact": true, "names": false}));
        guard.keep_kind("names", true).unwrap();
        assert_eq!(kinds(), json!({"contact": true, "names": true}));
        assert!(guard.keep_kind("secret", false).is_err(), "keys can never be let through as a kind");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn block<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    /// A switch writes the client's own settings, keeps what else stands there, and takes out what it wrote.
    #[test]
    fn a_switch_changes_a_clients_settings_and_takes_the_change_back() {
        let dir = folder("guard-switch");
        let home = dir.join("home");
        let env = Env {
            cwd: dir.clone(), claude_dir: home.join(".claude"), codex_dir: home.join(".codex"), opencode_dir: home.join("opencode"), dsh_dir: home.join(".dsh"),
            claude_bin: None, codex_bin: None, opencode_bin: None, dsh_bin: None, antigravity_present: false, set_vars: Default::default(),
        };
        let file = env.opencode_dir.join("opencode.json");
        std::fs::create_dir_all(&env.opencode_dir).unwrap();
        std::fs::create_dir_all(&env.codex_dir).unwrap();
        std::fs::write(&file, "{\"theme\": \"mine\"}\n").unwrap();
        let guard = Guard { env: Some(env), port: 18_999, ..Guard::made_up(&dir.join("state")) };
        let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let of = |id: &str| guard.json(&dir).unwrap()["clients"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();

        assert_eq!((guard.on(&dir), of("opencode")["on"].clone()), (Some(false), json!(false)));
        assert_eq!(block(guard.switch(&dir, "opencode", true)).unwrap(), None);
        assert_eq!((guard.on(&dir), of("opencode")["on"].clone()), (Some(true), json!(true)));
        assert!(read().to_string().contains("127.0.0.1:18999") && read()["theme"] == "mine", "{}", read());
        assert_eq!(block(guard.switch(&dir, "opencode", false)).unwrap(), None);
        assert_eq!((guard.on(&dir), of("opencode")["on"].clone()), (Some(false), json!(false)));
        assert_eq!(read(), json!({"theme": "mine"}));

        // Codex signs in with an account here, so it cannot be switched, and says why when asked all the same
        assert_eq!((of("codex")["on"].clone(), of("codex")["able"].clone()), (json!(false), json!(false)));
        assert!(block(guard.switch(&dir, "codex", true)).unwrap().is_some());
        assert!(block(guard.switch(&dir, "someone", true)).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_switch_of_the_made_up_project_changes_no_client() {
        let (dir, guard, _) = made("guard-pretend");
        let before = std::fs::read_dir(&dir).unwrap().count();
        block(guard.switch(&dir, "claude", false)).unwrap();
        block(guard.switch(&dir, "opencode", false)).unwrap();
        assert_eq!(guard.on(&dir), Some(false));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before);
        assert!(guard.port().is_none(), "the made-up project asked the real proxy");
        let _ = std::fs::remove_dir_all(dir);
    }
}
