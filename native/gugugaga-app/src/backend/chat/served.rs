//! What the provider of Codex serves that Codex on this computer does not know of. Whoever points Codex
//! at a provider of their own often pins a list of models beside it, and nobody keeps that up to date,
//! so new models never show up. The provider is asked what it has, and what the list lacks is added to
//! a copy Codex is started with. The user's own files stay as they are.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use super::super::web::{escaped, Request};
use super::super::{document::write_whole, finish, now, programs, shell::VERSION};
use super::driver::Own;
use super::models::run_jsonrpc_until;
use crate::host::lock;

/// The provider is asked again after this long, and one that did not answer after this long.
const OLD: u64 = 60 * 60 * 1000;
const PAUSE: u64 = 5 * 60 * 1000;
/// Codex answers at once. A provider far away takes its time, most of all for a long list.
const PATIENCE: Duration = Duration::from_secs(8);
const SHORT: u32 = 15;
const LONG: u32 = 90;
/// No list of models is this large.
const LARGEST: usize = 32 << 20;
const COPY: &str = "codex-models.json";
const NOTES: &str = "codex-models-basis.json";

static PLACE: OnceLock<PathBuf> = OnceLock::new();
static KNOWN: Mutex<Option<Basis>> = Mutex::new(None);
/// Last configured Codex command/env override so background provider probes use the user's binary.
static CUSTOM: Mutex<Option<Own>> = Mutex::new(None);
/// Only one looks at the settings at a time.
static TURN: Mutex<()> = Mutex::new(());
/// The provider is being asked, and has not said yet what its models are called.
static ASKING: AtomicBool = AtomicBool::new(false);
static WAITING: AtomicBool = AtomicBool::new(false);

/// When a file changed, and how long it is.
type Stamp = Option<(u64, u64)>;

fn stamp(file: &Path) -> Stamp {
    let about = file.metadata().ok()?;
    let changed = about.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((changed.as_millis() as u64, about.len()))
}

/// What the copy was made of. As long as all of this is the same, the copy is right.
#[derive(Clone, Debug, Default, PartialEq)]
struct Basis {
    /// The provider's address. Empty when Codex has none of the user's own.
    base: String,
    /// The list of models the user pinned.
    pinned: Option<PathBuf>,
    settings: Stamp,
    list: Stamp,
    /// When the provider was asked, and when it answered.
    asked: u64,
    answered: u64,
    /// The models the copy has that the user's list has not.
    adds: Vec<String>,
    /// What the provider's models were called, all in one, when it last told everything about them.
    told: String,
}

impl Basis {
    fn read(notes: &Value) -> Option<Self> {
        let stamp = |it: &Value| Some((it[0].as_u64()?, it[1].as_u64()?));
        let adds = notes["adds"].as_array()?.iter();
        Some(Self {
            base: notes["base"].as_str()?.to_owned(),
            pinned: notes["pinned"].as_str().map(PathBuf::from),
            settings: stamp(&notes["settings"]),
            list: stamp(&notes["list"]),
            asked: notes["asked"].as_u64()?,
            answered: notes["answered"].as_u64()?,
            adds: adds.filter_map(Value::as_str).map(Into::into).collect(),
            told: notes["told"].as_str().unwrap_or_default().to_owned(),
        })
    }

    fn write(&self) -> Value {
        let stamp = |it: Stamp| it.map_or(Value::Null, |it| json!([it.0, it.1]));
        json!({
            "base": self.base, "pinned": self.pinned, "settings": stamp(self.settings),
            "list": stamp(self.list), "asked": self.asked, "answered": self.answered,
            "adds": self.adds, "told": self.told,
        })
    }

    /// Nothing it was made of has changed since.
    fn holds(&self, settings: &Path) -> bool {
        self.settings == stamp(settings) && self.list == self.pinned.as_deref().and_then(stamp)
    }

    /// The provider may have something new by now.
    fn is_old(&self) -> bool {
        let since = |when: u64| now().saturating_sub(when);
        !self.base.is_empty() && since(self.answered) > OLD && since(self.asked) > PAUSE
    }
}

/// How Codex reaches a provider of the user's own. It holds a key, so it is never printed.
#[derive(PartialEq)]
struct Setup {
    base: String,
    headers: Vec<(String, String)>,
    query: Vec<(String, String)>,
    pinned: Option<PathBuf>,
}

/// Reads Codex's settings, as it tells them itself. None when it goes to its own provider, which it
/// asks for models by itself, or to one that wants more than a key.
fn setup_of(config: &Value, environment: &HashMap<String, String>) -> Option<Setup> {
    let own = &config["model_providers"][config["model_provider"].as_str()?];
    let base = own["base_url"].as_str()?.trim_end_matches('/');
    let is_address = base.starts_with("https://") || base.starts_with("http://");
    // These sign in some other way, which is theirs to do.
    let other = ["auth", "gateway_oauth", "aws", "credential_file"];
    if !is_address || other.iter().any(|it| !own[*it].is_null()) {
        return None;
    }
    let text = |it: &Value| {
        it.as_str()
            .filter(|it| !it.is_empty())
            .map(ToOwned::to_owned)
    };
    let kept = |name: &Value| environment.get(name.as_str()?).filter(|it| !it.is_empty());
    let key = text(&own["experimental_bearer_token"]).or_else(|| kept(&own["env_key"]).cloned());
    if key.is_none() && own["requires_openai_auth"] == true {
        return None;
    }
    let key = key.map(|it| ("Authorization".to_owned(), format!("Bearer {it}")));
    let pairs = |all: &Value, read: &dyn Fn(&Value) -> Option<String>| {
        let all = all.as_object().into_iter().flatten();
        all.filter_map(|(name, value)| Some((name.clone(), read(value)?)))
            .collect::<Vec<_>>()
    };
    let mut headers: Vec<_> = key.into_iter().collect();
    headers.extend(pairs(&own["http_headers"], &text));
    headers.extend(pairs(&own["env_http_headers"], &|it| kept(it).cloned()));
    Some(Setup {
        base: base.to_owned(),
        headers,
        query: pairs(&own["query_params"], &text),
        pinned: text(&config["model_catalog_json"]).map(PathBuf::from),
    })
}

/// What a provider said it serves.
#[derive(Debug, PartialEq)]
enum Offer {
    /// All there is to know of each model, as Codex writes it down itself.
    Whole(Vec<Value>),
    /// Only what they are called.
    Names(HashSet<String>),
}

fn offer_of(answer: &Value) -> Option<Offer> {
    let whole = answer["models"].as_array().into_iter().flatten();
    let whole: Vec<Value> = whole.filter(|it| it["slug"].is_string()).cloned().collect();
    if !whole.is_empty() {
        return Some(Offer::Whole(whole));
    }
    let lists = [&answer["data"], &answer["models"], answer];
    let list = lists.into_iter().find_map(Value::as_array)?;
    let names = list
        .iter()
        .filter_map(|it| it["id"].as_str().or(it.as_str()));
    let names: HashSet<String> = names.map(ToOwned::to_owned).collect();
    (!names.is_empty()).then_some(Offer::Names(names))
}

fn slug(model: &Value) -> &str {
    model["slug"].as_str().unwrap_or_default()
}

/// What Codex should know: all of its own list, and what the provider has besides. They come in the
/// provider's order, with what only the own list has after them. Also says which ones are new; none
/// of all this when there are none.
fn merged(mut own: Vec<Value>, served: &[Value]) -> Option<(Vec<Value>, Vec<String>)> {
    let rank = |model: &Value, at: usize| model["priority"].as_i64().unwrap_or(at as i64);
    let ranks: HashMap<&str, i64> = served
        .iter()
        .enumerate()
        .rev()
        .map(|(at, it)| (slug(it), rank(it, at)))
        .collect();
    let known: HashSet<String> = own.iter().map(|it| slug(it).to_owned()).collect();
    let mut adds: Vec<String> = Vec::new();
    for name in served.iter().map(slug).filter(|it| !it.is_empty()) {
        if !known.contains(name) && !adds.iter().any(|it| it == name) {
            adds.push(name.to_owned());
        }
    }
    if adds.is_empty() {
        return None;
    }
    // Those the provider does not speak of keep their order among themselves.
    own.sort_by_key(|it| it["priority"].as_i64().unwrap_or(i64::MAX));
    let mut last = ranks.values().copied().max().unwrap_or(0);
    for model in &mut own {
        let place = ranks.get(slug(model)).copied().unwrap_or_else(|| {
            last += 1;
            last
        });
        model["priority"] = json!(place);
    }
    for name in &adds {
        own.extend(served.iter().find(|it| slug(it) == name).cloned());
    }
    own.sort_by_key(|it| it["priority"].as_i64().unwrap_or(i64::MAX));
    Some((own, adds))
}

// ---- asking ----

/// What a program prints, when it ends well and soon.
fn printed(mut command: Command) -> Option<Vec<u8>> {
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    let began = Instant::now();
    let child = command.spawn().ok()?;
    let ended = finish::wait(child, LARGEST, |_| began.elapsed() > PATIENCE).ok()?;
    ended.status.filter(|it| it.success()).map(|_| ended.stdout)
}

fn remember_own(own: Option<&Own>) {
    if let Some(own) = own {
        *lock(&CUSTOM) = Some(Own {
            command: own.command.clone(),
            env: own.env.clone(),
            codex_extra_args: own.codex_extra_args.clone(),
        });
    }
}

fn program(arguments: &[&str]) -> Command {
    let custom = lock(&CUSTOM);
    let (bin, extra) = match custom.as_ref().and_then(|it| it.command.split_first()) {
        Some((first, rest)) => (first.as_str(), rest),
        None => ("codex", [].as_slice()),
    };
    let mut command = programs::command(bin);
    command.args(extra);
    command.args(arguments);
    if let Some(own) = custom.as_ref() {
        command.envs(
            own.env
                .iter()
                .filter_map(|(name, value)| Some((name, value.as_str()?))),
        );
    }
    command
}

/// The settings Codex goes by, whichever files they come from.
fn settings() -> Option<Value> {
    let requests = [
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "clientInfo": { "name": "gugugaga", "version": VERSION }, "capabilities": {} },
        }),
        json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "config/read", "params": { "includeLayers": false } }),
    ];
    let command = program(&["app-server", "-c", "project_root_markers=[]"]);
    let answer = run_jsonrpc_until(command, &requests, 2, PATIENCE)?;
    Some(answer["result"]["config"].clone()).filter(Value::is_object)
}

/// The models a list in a file or in what a program printed holds.
fn models_in(list: &[u8]) -> Vec<Value> {
    let list: Value = serde_json::from_slice(list).unwrap_or_default();
    list["models"].as_array().cloned().unwrap_or_default()
}

/// The models Codex comes with.
fn built_in() -> Vec<Value> {
    let list = printed(program(&["debug", "models", "--bundled"]));
    list.map(|it| models_in(&it)).unwrap_or_default()
}

/// Asks the provider for its models: the way everybody does, or the way Codex does, to which some
/// answer with all Codex wants to know. That can be a lot.
fn ask(setup: &Setup, as_codex: bool) -> Option<Offer> {
    let mut url = format!("{}/models", setup.base);
    let mut query = setup.query.clone();
    if as_codex {
        let version = printed(program(&["--version"]))?;
        let version = String::from_utf8_lossy(&version);
        query.push((
            "client_version".into(),
            version.split_whitespace().last()?.to_owned(),
        ));
    }
    for (at, (name, value)) in query.iter().enumerate() {
        let sign = if at == 0 { '?' } else { '&' };
        url.push_str(&format!("{sign}{}={}", escaped(name), escaped(value)));
    }
    let seconds = if as_codex { LONG } else { SHORT };
    let mut request = Request::get(&url).within(seconds, LARGEST as u64);
    for (name, value) in &setup.headers {
        request = request.header(name, value.clone());
    }
    offer_of(&request.read().ok()?)
}

/// Writes the copy: a list with what the provider serves besides. Says which models that adds; with
/// none of them there is no copy.
fn write_copy(own: &[Value], served: &[Value], copy: &Path) -> Vec<String> {
    let made = merged(own.to_vec(), served).and_then(|(all, adds)| {
        let written = serde_json::to_vec(&json!({ "models": all })).ok()?;
        write_whole(copy, &written).ok().map(|()| adds)
    });
    if made.is_none() {
        let _ = std::fs::remove_file(copy);
    }
    made.unwrap_or_default()
}

fn settings_file() -> PathBuf {
    let environment = programs::environment();
    let set = |name: &str| environment.get(name).filter(|it| !it.is_empty());
    let home = set("CODEX_HOME").map(PathBuf::from).or_else(|| {
        set("HOME")
            .or_else(|| set("USERPROFILE"))
            .map(|h| Path::new(h).join(".codex"))
    });
    home.unwrap_or_else(|| crate::platform::home_dir().join(".codex"))
        .join("config.toml")
}

fn known() -> Option<Basis> {
    let mut known = lock(&KNOWN);
    if known.is_none() {
        let notes = std::fs::read(PLACE.get()?.join(NOTES)).ok()?;
        *known = Basis::read(&serde_json::from_slice(&notes).ok()?);
    }
    known.clone()
}

impl Basis {
    fn made_of(&self) -> (&str, &Option<PathBuf>, Stamp) {
        (&self.base, &self.pinned, self.list)
    }

    /// Writes it down, for the next time and for after a restart.
    fn keep(&self, place: &Path) {
        let _ = std::fs::create_dir_all(place);
        let _ = write_whole(&place.join(NOTES), self.write().to_string().as_bytes());
        *lock(&KNOWN) = Some(self.clone());
    }
}

/// How Codex is set up now, and the provider it goes to. Nothing but Codex itself is asked, which
/// answers at once.
fn look() -> (Basis, Option<Setup>) {
    let _turn = lock(&TURN);
    let Some(place) = PLACE.get() else {
        return (Basis::default(), None);
    };
    let (file, before) = (settings_file(), known());
    // Without an answer from Codex nothing new is known.
    let Some(config) = settings() else {
        return (before.unwrap_or_default(), None);
    };
    let mut basis = Basis {
        settings: stamp(&file),
        ..Basis::default()
    };
    let setup = setup_of(&config, &programs::environment());
    if let Some(setup) = &setup {
        basis.list = setup.pinned.as_deref().and_then(stamp);
        (basis.base, basis.pinned) = (setup.base.clone(), setup.pinned.clone());
    }
    match before.filter(|it| it.made_of() == basis.made_of()) {
        // The copy made earlier is still right for all it was made of.
        Some(before) => {
            (basis.asked, basis.answered) = (before.asked, before.answered);
            (basis.adds, basis.told) = (before.adds, before.told);
        }
        None => {
            let _ = std::fs::remove_file(place.join(COPY));
        }
    }
    basis.keep(place);
    (basis, setup)
}

/// What Codex is started with now. Its settings are only read again when they changed.
fn current() -> Basis {
    let file = settings_file();
    let known = known().filter(|it| it.holds(&file));
    known.unwrap_or_else(|| look().0)
}

/// Notes what the provider said, unless Codex is set up another way by now.
fn note(setup: &Setup, adds: Vec<String>, told: Option<String>) -> Option<()> {
    let (mut basis, now_set) = look();
    if now_set.as_ref() != Some(setup) {
        return None;
    }
    (basis.asked, basis.answered, basis.adds) = (now(), now(), adds);
    basis.told = told.unwrap_or(basis.told);
    basis.keep(PLACE.get()?);
    Some(())
}

/// Asks the provider and makes the copy anew. What its models are called it tells at once, and Codex
/// itself knows most of them. All there is to know of them can take a long time to come.
fn ask_provider() -> Option<()> {
    let (place, (before, setup)) = (PLACE.get()?, look());
    let setup = setup?;
    let copy = place.join(COPY);
    let finish = |adds: Option<Vec<String>>, told: Option<String>| {
        WAITING.store(false, Ordering::Release);
        match adds {
            Some(adds) => note(&setup, adds, told),
            // It was asked, and is left alone for a while.
            None => {
                let (mut basis, _) = look();
                basis.asked = now();
                basis.keep(place);
                None
            }
        }
    };
    let own = match &setup.pinned {
        Some(list) => models_in(&std::fs::read(list).ok()?),
        None => built_in(),
    };
    let names = match ask(&setup, false) {
        Some(Offer::Names(names)) => names,
        Some(Offer::Whole(served)) => return finish(Some(write_copy(&own, &served, &copy)), None),
        None => return finish(None, None),
    };
    let mut called: Vec<&str> = names.iter().map(String::as_str).collect();
    called.sort_unstable();
    let called = called.join(" ");
    if before.told == called {
        // Nothing is new since it told everything.
        return finish(Some(before.adds), None);
    }
    let known: Vec<Value> = built_in()
        .into_iter()
        .filter(|it| names.contains(slug(it)))
        .collect();
    let adds = write_copy(&own, &known, &copy);
    finish(Some(adds.clone()), None)?;
    match ask(&setup, true) {
        Some(Offer::Whole(served)) => finish(Some(write_copy(&own, &served, &copy)), Some(called)),
        // It tells no more than names, to Codex as well.
        Some(Offer::Names(_)) => finish(Some(adds), Some(called)),
        None => Some(()),
    }
}

fn ask_soon() {
    if !ASKING.swap(true, Ordering::AcqRel) {
        WAITING.store(true, Ordering::Release);
        std::thread::spawn(|| {
            ask_provider();
            WAITING.store(false, Ordering::Release);
            ASKING.store(false, Ordering::Release);
        });
    }
}

/// A project can have settings for Codex of its own, which may name another provider.
fn decides_itself(folder: &str, usual: &Path) -> bool {
    let folders = Path::new(folder).ancestors();
    let mut files = folders.map(|it| it.join(".codex/config.toml"));
    files.any(|file| {
        let own = std::fs::read_to_string(&file).unwrap_or_default();
        file != usual && (own.contains("model_provider") || own.contains("model_catalog_json"))
    })
}

fn arguments(basis: &Basis) -> Vec<String> {
    let copy = PLACE.get().map(|it| it.join(COPY));
    let Some(copy) = copy.filter(|it| !basis.adds.is_empty() && it.is_file()) else {
        return Vec::new();
    };
    // A text of JSON is written like one of TOML.
    let path = json!(copy.to_string_lossy()).to_string();
    vec!["-c".into(), format!("model_catalog_json={path}")]
}

// ---- for others ----

/// Says where what is found out here is kept.
pub fn settle(folder: &Path) {
    let _ = PLACE.set(folder.to_owned());
}

/// What to start Codex with so that it knows of all its provider serves; nothing when it knows already.
/// `folder` is where it is going to work. Nobody waits for the provider here: what it said last does,
/// while it is asked again when that was long ago.
pub fn codex_arguments(folder: Option<&str>) -> Vec<String> {
    codex_arguments_for(folder, None)
}

/// Same as [`codex_arguments`], also recording the user's custom Codex command/environment so
/// background provider probes invoke the configured binary.
pub fn codex_arguments_for(folder: Option<&str>, own: Option<&Own>) -> Vec<String> {
    remember_own(own);
    if PLACE.get().is_none() || folder.is_some_and(|it| decides_itself(it, &settings_file())) {
        return Vec::new();
    }
    let basis = current();
    if basis.is_old() {
        ask_soon();
    }
    arguments(&basis)
}

/// Whether a list of Codex's models that was made earlier may lack something by now.
pub fn codex_is_behind() -> bool {
    let is_right = |it: Basis| it.holds(&settings_file()) && !it.is_old();
    let asking = ASKING.load(Ordering::Acquire);
    PLACE.get().is_some() && !asking && !known().is_some_and(is_right)
}

/// The provider is being asked, and will say in a moment what it serves.
pub fn is_asking() -> bool {
    WAITING.load(Ordering::Acquire)
}

/// The provider is asked the next time, however short ago it answered.
pub fn ask_again() {
    known();
    if let Some(basis) = lock(&KNOWN).as_mut() {
        (basis.asked, basis.answered) = (0, 0);
    }
}

/// Stands for what the models of Codex depend on besides Codex itself.
pub fn codex_basis() -> String {
    let basis = known().unwrap_or_default();
    format!(
        "{} {:?} {:?} {}",
        basis.base,
        basis.pinned,
        basis.list,
        basis.adds.join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(slug: &str, priority: i64) -> Value {
        json!({ "slug": slug, "priority": priority, "visibility": "list" })
    }

    #[test]
    fn reads_how_codex_is_set_up() {
        let environment = HashMap::from([("MY_KEY".to_owned(), "k2".to_owned())]);
        let config = |provider: Value| {
            json!({
                "model_provider": "mine", "model_catalog_json": "/c/list.json",
                "model_providers": { "mine": provider },
            })
        };
        let read = |provider: Value| setup_of(&config(provider), &environment);
        let own = read(json!({
            "base_url": "https://a.example/v1/", "experimental_bearer_token": "k1",
            "http_headers": { "X-A": "1" }, "env_http_headers": { "X-B": "MY_KEY", "X-C": "NONE" },
            "query_params": { "api-version": "2" }, "auth": null,
        }))
        .unwrap();
        assert_eq!(own.base, "https://a.example/v1");
        let header = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        assert_eq!(
            own.headers,
            [
                header("Authorization", "Bearer k1"),
                header("X-A", "1"),
                header("X-B", "k2")
            ]
        );
        assert_eq!(own.query, [header("api-version", "2")]);
        assert_eq!(own.pinned, Some(PathBuf::from("/c/list.json")));
        let by_name = read(json!({ "base_url": "http://localhost:1/v1", "env_key": "MY_KEY" }));
        assert_eq!(
            by_name.unwrap().headers,
            [header("Authorization", "Bearer k2")]
        );
        // Its own login, another way to sign in, and no address at all are left alone.
        let alone = [
            json!({ "base_url": "https://a.example/v1", "requires_openai_auth": true }),
            json!({ "base_url": "https://a.example/v1", "auth": { "command": "x" } }),
            json!({ "base_url": "file:///etc/passwd" }),
            json!({ "name": "x" }),
        ];
        assert!(alone.into_iter().all(|it| read(it).is_none()));
        assert!(setup_of(&json!({ "model_provider": "openai" }), &environment).is_none());
    }

    #[test]
    fn reads_what_a_provider_serves() {
        let whole = json!({ "models": [model("a", 1), { "name": "odd" }] });
        assert_eq!(offer_of(&whole), Some(Offer::Whole(vec![model("a", 1)])));
        let names = |all: &[&str]| {
            Some(Offer::Names(
                all.iter().map(|it| (*it).to_owned()).collect(),
            ))
        };
        assert_eq!(
            offer_of(&json!({ "data": [{ "id": "a" }, { "id": "b" }] })),
            names(&["a", "b"])
        );
        assert_eq!(offer_of(&json!(["a"])), names(&["a"]));
        assert_eq!(offer_of(&json!({ "error": "no" })), None);
        assert_eq!(offer_of(&json!({ "data": [] })), None);
    }

    #[test]
    fn adds_what_the_list_lacks() {
        let own = vec![
            model("old", 1000),
            model("mine", 1002),
            model("older", 1001),
        ];
        let served = [
            model("new", 1),
            model("old", 2),
            model("hidden", 3),
            model("new", 9),
        ];
        let (all, adds) = merged(own.clone(), &served).unwrap();
        let order: Vec<(&str, i64)> = all
            .iter()
            .map(|it| (slug(it), it["priority"].as_i64().unwrap()))
            .collect();
        assert_eq!(
            order,
            [
                ("new", 1),
                ("old", 2),
                ("hidden", 3),
                ("older", 4),
                ("mine", 5)
            ]
        );
        assert_eq!(adds, ["new", "hidden"]);
        // What the user wrote of a model stays, and only its place follows the provider.
        assert_eq!(all[1]["visibility"], "list");
        assert!(merged(own.clone(), &[model("old", 5)]).is_none());
        assert!(merged(own, &[]).is_none());
    }
}
