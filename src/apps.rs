//! Micro apps (1.5.0, asked for by the owner): a container that does not
//! end, in a slot of a Linux server. A prototype, a page, a small API: it has
//! no time limit, Docker starts it again when it falls or the machine
//! restarts, it keeps a folder of its own at `/data`, and the web panel gives
//! it an address (`src/webpanel/apps.rs`).
//!
//! What it is not: a job. Its container has another label, so nothing that
//! counts, times, cleans or interrupts jobs sees it, and an update of this
//! service leaves it running. It takes one slot and its memory limit from
//! what the jobs have, and one slot always stays theirs.
//!
//! - `GET` and `POST /v1/apps`: the list, and a new one.
//! - `GET`, `PATCH` and `DELETE /v1/apps/{name}`.
//! - `POST /v1/apps/{name}/start`, `/stop`, `/restart`, and `/back`: the
//!   version before (1.8.0).
//! - `GET /v1/apps/{name}/log`, and `/data`: its folder, as a zip.
//! - Anything under `/v1/apps/{name}/http/`: the app itself ([`proxy`]).

mod code;
mod data;
mod kept;
mod previous;
pub(crate) mod proxy;

pub(crate) use code::{as_tar, part_ok, MOST as MOST_CODE, NOT_FOUND as CODE_NOT_FOUND};
pub(crate) use previous::exact_image;

use crate::launcher::Launcher;
use crate::runtime::{AppSeen, AppSpec};
use crate::store::Store;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const NOT_HERE: &str = "APPS_NOT_HERE";
pub const INVALID: &str = "APP_INVALID";
pub const NOT_FOUND: &str = "APP_NOT_FOUND";
pub const EXISTS: &str = "APP_EXISTS";
pub const BUSY: &str = "APP_BUSY";
pub const NO_SLOT: &str = "APP_NO_SLOT";
pub const NO_MEMORY: &str = "APP_NO_MEMORY";
pub const NOT_ALLOWED: &str = "APP_IMAGE_NOT_ALLOWED";
pub const PULL_FAILED: &str = "APP_PULL_FAILED";
pub const START_FAILED: &str = "APP_START_FAILED";
pub const NO_ANSWER: &str = "APP_NO_ANSWER";
pub const STOPPED: &str = "APP_CHANGE_STOPPED";
pub const DATA_FULL: &str = "APP_DATA_FULL";
pub const DISK_FULL: &str = "APP_DISK_FULL";
pub const DATA_NOT_READ: &str = "APP_DATA_NOT_READ";
pub const NOT_RUNNING: &str = "APP_NOT_RUNNING";
pub const TOO_LARGE: &str = "APP_UPLOAD_TOO_LARGE";
pub const NOT_DONE: &str = "APP_NOT_DONE";
pub const NO_BEFORE: &str = "APP_NO_BEFORE";
pub const CODES: [&str; 20] = [
    NOT_HERE,
    INVALID,
    NOT_FOUND,
    EXISTS,
    BUSY,
    NO_SLOT,
    NO_MEMORY,
    NOT_ALLOWED,
    PULL_FAILED,
    START_FAILED,
    NO_ANSWER,
    STOPPED,
    DATA_FULL,
    DISK_FULL,
    DATA_NOT_READ,
    NOT_RUNNING,
    TOO_LARGE,
    NOT_DONE,
    CODE_NOT_FOUND,
    NO_BEFORE,
];

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const DEFAULT_MEMORY: u64 = 512 * MIB;
const LEAST_MEMORY: u64 = 32 * MIB;
const DEFAULT_CPU: f64 = 1.0;
const DEFAULT_DATA: u64 = 512 * MIB;
const DEFAULT_UPLOAD: u64 = 100 * MIB;
/// Outside `/data`: what it installs, and what it writes where it should not.
const DEFAULT_DISK: u64 = 2 * GIB;
/// The least an app may be set to take.
pub(crate) const LEAST_UPLOAD: u64 = MIB;
/// When neither the person nor the image says one.
const DEFAULT_PORT: u16 = 8000;
/// How long a new version has to answer on its port.
const ANSWER_SECS: u64 = 90;
const LOOK_SECS: u64 = 15;
/// Looks between two sweeps of the code no app has: an hour.
const SWEEP_EVERY: u32 = 240;
const MEASURE_EVERY: u32 = 4;
/// Docker started it again this many times in this long: it falls in a loop.
const LOOP_TIMES: usize = 3;
const LOOP_SECS: i64 = 600;
/// A container that is gone is made again at most this often.
const AGAIN_SECS: i64 = 300;
/// On, and answering nobody for this long: started again (1.8.0), a few
/// times an hour at most. More would hide that it needs a person.
const SILENT_SECS: i64 = 300;
const REVIVALS: usize = 3;
const REVIVALS_SECS: i64 = 3600;
/// One that is well is asked for a page this often: its own log has it.
const ASK_SECS: i64 = 300;
const LOG_BYTES: usize = 64 * 1024;
const NOTE_LOG_BYTES: usize = 4 * 1024;

/// What an app is made of. A change of it is a new version.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Spec {
    image: String,
    /// `repo@sha256:…`, where it runs that one and not what the tag is now:
    /// it came back from a later version (1.8.0). Never from a request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exact: Option<String>,
    /// None until its image was here to say it.
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    command: Option<Vec<String>>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    memory_bytes: u64,
    cpu: f64,
    data_max_bytes: u64,
    upload_max_bytes: u64,
    /// 1.7.0. None is one made before it: past the usual limit it is said,
    /// and it is not stopped until its next version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disk_max_bytes: Option<u64>,
    /// 1.6.0: it runs this code, in `image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<code::Code>,
}

/// Why its last change did not go as asked, or why it is off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Note {
    code: String,
    at: i64,
    detail: String,
    /// The end of what the container that failed printed.
    #[serde(default)]
    log: String,
    /// The version before went on.
    #[serde(default)]
    kept: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct App {
    name: String,
    spec: Spec,
    /// What the person asked for: it holds a slot, and comes back by itself.
    on: bool,
    created_at: i64,
    changed_at: i64,
    #[serde(default)]
    note: Option<Note>,
    /// Removed (1.7.0): off the air, and here for [`kept::DAYS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removed: Option<kept::Removed>,
    /// The version it left last, of those that ran (1.8.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<previous::Before>,
    /// Its version never answered yet: not one to come back to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    untried: bool,
}

/// What the last look saw. In memory only.
#[derive(Clone, Default)]
struct Look {
    state: &'static str,
    since: i64,
    address: Option<SocketAddr>,
    restarts: i64,
    /// When Docker started it again, the last ones.
    fell: Vec<i64>,
    memory_bytes: Option<u64>,
    data: Option<crate::robotfiles::Size>,
    /// What its container wrote outside `/data`.
    disk: Option<u64>,
    made_again_at: i64,
    /// It takes a connection and says nothing: hung.
    deaf: bool,
    /// When it was last heard, by a visitor or by this.
    heard_at: i64,
    /// When it was started again for being silent, the last ones.
    revived: Vec<i64>,
}

/// A change going on: what, and the person's word to give up on it.
struct Change {
    what: &'static str,
    since: i64,
    pull: Mutex<Option<(u64, u64)>>,
    stop: AtomicBool,
    stopped: tokio::sync::Notify,
}

impl Change {
    async fn given_up(&self) {
        while !self.stop.load(Ordering::Acquire) {
            let told = self.stopped.notified();
            if self.stop.load(Ordering::Acquire) {
                return;
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), told).await;
        }
    }
}

type Changes = Arc<Mutex<HashMap<String, Arc<Change>>>>;

/// Holds an app for one change; the next may begin when it is dropped.
struct Held {
    name: String,
    changes: Changes,
    change: Arc<Change>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.changes.lock().expect("apps").remove(&self.name);
    }
}

pub(crate) struct Apps {
    /// A Linux server: the only machine with micro apps.
    here: bool,
    all: Mutex<BTreeMap<String, App>>,
    /// Those removed lately, by the name of their folder.
    removed: Mutex<BTreeMap<String, App>>,
    looks: Mutex<HashMap<String, Look>>,
    changes: Changes,
    /// What visitors asked and is not over, by app: since when each.
    asked: proxy::Asked,
    /// How long a new version has to answer: less in a test.
    patience: AtomicU64,
}

impl Apps {
    pub(crate) fn load(store: &Store, here: bool) -> Self {
        let mut all = BTreeMap::new();
        let mut removed = BTreeMap::new();
        for text in store.apps().unwrap_or_default() {
            match kept::read(&text) {
                Ok(app) => {
                    match &app.removed {
                        Some(at) => removed.insert(at.id(&app.name), app),
                        None => all.insert(app.name.clone(), app),
                    };
                }
                Err(err) => tracing::warn!(error = %err, "a micro app's row does not read"),
            }
        }
        Self {
            here,
            all: Mutex::new(all),
            removed: Mutex::new(removed),
            looks: Mutex::default(),
            changes: Arc::default(),
            asked: Arc::default(),
            patience: AtomicU64::new(ANSWER_SECS),
        }
    }

    pub(crate) fn here(&self) -> bool {
        self.here
    }

    /// How many are on, each with a slot of its own.
    pub(crate) fn on(&self) -> usize {
        let all = self.all.lock().expect("apps");
        all.values().filter(|app| app.on).count()
    }

    /// The limits of those that are on, together.
    pub(crate) fn memory(&self) -> u64 {
        let all = self.all.lock().expect("apps");
        let on = all.values().filter(|app| app.on);
        on.map(|app| app.spec.memory_bytes).sum()
    }

    /// Changes going on: the service does not end in the middle of one.
    pub(crate) fn changing(&self) -> usize {
        self.changes.lock().expect("apps").len()
    }

    /// An app was heard, or let someone wait in vain.
    fn heard(&self, name: &str, heard: bool, now: i64) {
        self.see(name, |look| {
            look.deaf = !heard;
            if heard {
                look.heard_at = now;
            }
        });
    }

    /// Since when the oldest of what visitors asked of it is not over.
    fn asked_since(&self, name: &str) -> Option<i64> {
        let asked = self.asked.lock().expect("apps");
        asked.get(name)?.values().min().copied()
    }

    /// Those of [`Apps::images`] that run by their exact name.
    pub(crate) fn exact_images(&self) -> Vec<String> {
        let all = self.all.lock().expect("apps");
        let exact = all.values().filter_map(|app| app.spec.exact.clone());
        exact.collect()
    }

    /// The images of the apps, on or off, with whose they are.
    pub(crate) fn images(&self) -> Vec<(String, String)> {
        let all = self.all.lock().expect("apps");
        all.values()
            .map(|app| (app.name.clone(), app.spec.image.clone()))
            .collect()
    }

    fn get(&self, name: &str) -> Option<App> {
        self.all.lock().expect("apps").get(name).cloned()
    }

    fn look(&self, name: &str) -> Look {
        let looks = self.looks.lock().expect("apps");
        looks.get(name).cloned().unwrap_or_default()
    }

    fn see(&self, name: &str, change: impl FnOnce(&mut Look)) {
        let mut looks = self.looks.lock().expect("apps");
        change(looks.entry(name.to_string()).or_default());
    }

    fn hold(&self, name: &str, what: &'static str, now: i64) -> Result<Held, Failed> {
        let mut changes = self.changes.lock().expect("apps");
        if let Some(other) = changes.get(name) {
            return Err(Failed(
                StatusCode::CONFLICT,
                BUSY,
                format!("{name} is {}: wait for it to end, or stop it", other.what),
            ));
        }
        let change = Arc::new(Change {
            what,
            since: now,
            pull: Mutex::default(),
            stop: AtomicBool::new(false),
            stopped: tokio::sync::Notify::new(),
        });
        changes.insert(name.to_string(), change.clone());
        Ok(Held {
            name: name.to_string(),
            changes: self.changes.clone(),
            change,
        })
    }
}

#[derive(Debug)]
struct Failed(StatusCode, &'static str, String);

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.2, "code": self.1}))).into_response()
    }
}

fn invalid(why: impl Into<String>) -> Failed {
    Failed(StatusCode::BAD_REQUEST, INVALID, why.into())
}

fn conflict(code: &'static str, why: impl Into<String>) -> Failed {
    Failed(StatusCode::CONFLICT, code, why.into())
}

fn not_done(err: impl std::fmt::Display) -> Failed {
    Failed(StatusCode::INTERNAL_SERVER_ERROR, NOT_DONE, err.to_string())
}

/// The app's name is its path on the shared address and its container's:
/// lower case, digits and `-`, so that it is the same everywhere.
pub(crate) fn name_ok(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// Its container's id, for the runtime. No app's name has a dot.
fn container(name: &str) -> String {
    format!("app-{name}")
}
fn before(name: &str) -> String {
    format!("app-{name}.before")
}

/// Of an image's `ExposedPorts`, the one TCP port, when it is one.
pub(crate) fn only_port(ports: &Value) -> Option<u16> {
    let named: Vec<String> = match ports {
        Value::Object(map) => map.keys().cloned().collect(),
        Value::Array(list) => list
            .iter()
            .filter_map(|p| p.as_str().map(String::from))
            .collect(),
        _ => Vec::new(),
    };
    let mut tcp = named
        .iter()
        .filter_map(|port| port.strip_suffix("/tcp")?.parse().ok());
    match (tcp.next(), tcp.next()) {
        (Some(port), None) => Some(port),
        _ => None,
    }
}

/// `"512m"`, or a number of bytes.
fn bytes(field: &str, value: &Value, least: u64, most: u64) -> Result<u64, Failed> {
    let read = match value {
        Value::String(text) => crate::bytesize::parse_qty(text).ok(),
        value => value.as_i64(),
    };
    let read = read.and_then(|n| u64::try_from(n).ok());
    let human = crate::resources::human;
    match read {
        Some(n) if (least..=most).contains(&n) => Ok(n),
        _ => Err(invalid(format!(
            "{field} is a size from {} to {}, such as 512m",
            human(least),
            human(most)
        ))),
    }
}

/// What a new app says, and what a change of one does: only what is there.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Form {
    name: Option<String>,
    image: Option<String>,
    port: Option<u16>,
    /// Empty: the image's own.
    command: Option<Vec<String>>,
    /// Those to set; the others stay.
    env: HashMap<String, String>,
    env_remove: Vec<String>,
    memory: Option<Value>,
    cpu: Option<f64>,
    data_max: Option<Value>,
    upload_max: Option<Value>,
    disk_max: Option<Value>,
    /// Instead of an image of its own; `image` is then what it runs in, the
    /// light one unless said.
    code: Option<code::Code>,
}

impl Form {
    fn read(body: &[u8]) -> Result<Self, Failed> {
        serde_json::from_slice(body)
            .map_err(|err| invalid(format!("this is not what an app takes: {err}")))
    }

    fn on(&self, spec: &mut Spec, cpus: f64) -> Result<(), Failed> {
        if let Some(code) = &self.code {
            code.check()?;
        }
        let image = match (&self.image, &self.code) {
            (None, Some(_)) => Some(crate::quick::image()),
            (image, _) => image.clone(),
        };
        if let Some(image) = image {
            // An image alone is the app itself: no code any more.
            if spec.code.is_some() != self.code.is_some() {
                spec.command = None;
                spec.port = None;
            }
            spec.code = self.code.clone();
            let image = image.trim().to_string();
            if image != spec.image {
                // Another image may listen on another port.
                spec.port = None;
            }
            spec.image = image;
            spec.exact = None;
            // A new container, with nothing written yet.
            spec.disk_max_bytes.get_or_insert(DEFAULT_DISK);
        }
        match self.port {
            Some(0) => return Err(invalid("port is from 1 to 65535")),
            Some(port) => spec.port = Some(port),
            None => {}
        }
        if let Some(command) = &self.command {
            spec.command = crate::launcher::validate_command(Some(command.clone()))
                .map_err(|err| invalid(err.to_string()))?;
        }
        for name in &self.env_remove {
            spec.env.remove(name);
        }
        spec.env.extend(self.env.clone());
        let env: HashMap<String, String> = spec.env.clone().into_iter().collect();
        crate::launcher::validate_env(env).map_err(|err| invalid(err.to_string()))?;
        if let Some(memory) = &self.memory {
            spec.memory_bytes = bytes("memory", memory, LEAST_MEMORY, 64 * GIB)?;
        }
        if let Some(cpu) = self.cpu {
            if !(0.1..=cpus).contains(&cpu) {
                return Err(invalid(format!("cpu is from 0.1 to {cpus} here")));
            }
            spec.cpu = cpu;
        }
        if let Some(most) = &self.data_max {
            spec.data_max_bytes = bytes("data_max", most, 16 * MIB, 1024 * GIB)?;
        }
        if let Some(most) = &self.upload_max {
            spec.upload_max_bytes = bytes("upload_max", most, LEAST_UPLOAD, 10 * GIB)?;
        }
        if let Some(most) = &self.disk_max {
            spec.disk_max_bytes = Some(bytes("disk_max", most, 64 * MIB, 1024 * GIB)?);
        }
        Ok(())
    }
}

fn cpus() -> f64 {
    std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64)
}

pub fn api_routes() -> Router<Arc<Launcher>> {
    Router::new()
        .route("/v1/apps", get(list).post(create))
        .route("/v1/app-code", post(code::put))
        .route("/v1/apps/{name}/back", post(previous::back))
        .route(
            "/v1/removed-apps/{id}",
            post(kept::restore).delete(kept::end),
        )
        .route("/v1/apps/{name}", get(one).patch(change).delete(remove))
        .route("/v1/apps/{name}/start", post(start))
        .route("/v1/apps/{name}/stop", post(stop))
        .route("/v1/apps/{name}/restart", post(restart))
        .route("/v1/apps/{name}/log", get(log))
        .route("/v1/apps/{name}/data", get(data::take))
        .route("/v1/apps/{name}/http", any(proxy::serve))
        .route("/v1/apps/{name}/http/", any(proxy::serve))
        .route("/v1/apps/{name}/http/{*rest}", any(proxy::serve))
}

/// To its end, though who asked is gone: a request that is dropped half way
/// would leave an app held still, or stopped and said to be on.
async fn whole<T: Send + 'static>(
    work: impl std::future::Future<Output = Result<T, Failed>> + Send + 'static,
) -> Result<T, Failed> {
    tokio::spawn(work).await.map_err(not_done)?
}

fn here(launcher: &Launcher) -> Result<(), Failed> {
    match launcher.apps.here() {
        true => Ok(()),
        false => Err(Failed(
            StatusCode::NOT_FOUND,
            NOT_HERE,
            "only a Linux server has micro apps".into(),
        )),
    }
}

fn find(launcher: &Launcher, name: &str) -> Result<App, Failed> {
    here(launcher)?;
    launcher.apps.get(name).ok_or_else(|| {
        Failed(
            StatusCode::NOT_FOUND,
            NOT_FOUND,
            "no micro app of that name here".into(),
        )
    })
}

/// An app as the panel shows it: of its env the names only.
fn view(launcher: &Launcher, app: &App) -> Value {
    let look = launcher.apps.look(&app.name);
    let changing = launcher.apps.changes.lock().expect("apps");
    let change = changing.get(&app.name);
    let state = match (change, app.on) {
        (Some(_), _) => "changing",
        (None, false) => match &app.note {
            Some(note) if note.code == DATA_FULL || note.code == DISK_FULL => "full",
            _ => "off",
        },
        // Not looked at yet: the service has just started.
        (None, true) if look.state.is_empty() => "starting",
        (None, true) => look.state,
    };
    json!({
        "name": app.name,
        "image": app.spec.image,
        "image_exact": app.spec.exact,
        "code": app.spec.code,
        "port": app.spec.port,
        "command": app.spec.command,
        "env": app.spec.env.keys().collect::<Vec<_>>(),
        "memory_bytes": app.spec.memory_bytes,
        "cpu": app.spec.cpu,
        "data_max_bytes": app.spec.data_max_bytes,
        "upload_max_bytes": app.spec.upload_max_bytes,
        "disk_max_bytes": app.spec.disk_max_bytes,
        "on": app.on,
        "state": state,
        "since": change.map(|c| c.since).or((look.since > 0).then_some(look.since)),
        "change": change.map(|c| json!({
            "what": c.what,
            "downloaded_bytes": c.pull.lock().expect("pull").map(|(done, _)| done),
            "download_bytes": c.pull.lock().expect("pull").map(|(_, all)| all),
        })),
        "restarts": look.restarts,
        "revived_at": look.revived.last(),
        "before": app.before.as_ref().map(|before| before.view(&app.spec)),
        "memory_used_bytes": look.memory_bytes.filter(|_| app.on),
        "data_bytes": look.data.map(|size| size.bytes),
        "disk_bytes": look.disk.filter(|_| app.on),
        "created_at": app.created_at,
        "changed_at": app.changed_at,
        "note": app.note,
    })
}

async fn list(State(launcher): State<Arc<Launcher>>) -> Result<Json<Value>, Failed> {
    here(&launcher)?;
    let apps: Vec<App> = {
        let all = launcher.apps.all.lock().expect("apps");
        all.values().cloned().collect()
    };
    let views: Vec<Value> = apps.iter().map(|app| view(&launcher, app)).collect();
    let slots = launcher.effective().max_slots;
    Ok(Json(json!({
        "apps": views,
        "removed": launcher.removed_apps(),
        "on": launcher.apps.on(),
        "most_on": slots.saturating_sub(1),
        "max_slots": slots,
        "cpus": cpus(),
        "takes_code": true,
        "defaults": {
            "memory_bytes": DEFAULT_MEMORY, "cpu": DEFAULT_CPU,
            "data_max_bytes": DEFAULT_DATA, "upload_max_bytes": DEFAULT_UPLOAD,
            "disk_max_bytes": DEFAULT_DISK,
        },
    })))
}

async fn one(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Failed> {
    let app = find(&launcher, &name)?;
    Ok(Json(view(&launcher, &app)))
}

async fn log(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
) -> Result<Json<Value>, Failed> {
    let app = find(&launcher, &name)?;
    let id = container(&name);
    let read = launcher.runtime().output(&id, LOG_BYTES).await;
    let read = read.map_err(not_done)?;
    Ok(Json(json!({
        "name": app.name,
        "log": String::from_utf8_lossy(&read),
    })))
}

async fn create(
    State(launcher): State<Arc<Launcher>>,
    body: axum::body::Bytes,
) -> Result<(StatusCode, Json<Value>), Failed> {
    here(&launcher)?;
    let form = Form::read(&body)?;
    let name = form.name.clone().unwrap_or_default();
    if !name_ok(&name) {
        return Err(invalid(
            "name is 1 to 32 lower case letters, digits and -, and is the app's path",
        ));
    }
    let mut spec = Spec {
        image: String::new(),
        exact: None,
        port: None,
        command: None,
        env: BTreeMap::new(),
        memory_bytes: DEFAULT_MEMORY,
        cpu: DEFAULT_CPU.min(cpus()),
        data_max_bytes: DEFAULT_DATA,
        upload_max_bytes: DEFAULT_UPLOAD,
        disk_max_bytes: Some(DEFAULT_DISK),
        code: None,
    };
    form.on(&mut spec, cpus())?;
    let now = launcher.now();
    let app = App {
        name: name.clone(),
        spec,
        on: true,
        created_at: now,
        changed_at: now,
        note: None,
        removed: None,
        before: None,
        untried: true,
    };
    let held = {
        let _slots = launcher.slots_guard().await;
        if launcher.apps.get(&name).is_some() {
            return Err(conflict(EXISTS, format!("{name} is already an app here")));
        }
        launcher.app_fits(&app.spec, None)?;
        // A container of that name that is not ours is not touched.
        launcher
            .runtime()
            .app_see(&container(&name))
            .await
            .map_err(not_done)?;
        let held = launcher.apps.hold(&name, "starting", now)?;
        launcher.keep_app(&app)?;
        held
    };
    tracing::info!(app = %name, image = %app.spec.image, "micro app: created");
    launcher.clone().bring_up(held, None);
    Ok((StatusCode::ACCEPTED, Json(view(&launcher, &app))))
}

async fn change(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
    body: axum::body::Bytes,
) -> Result<(StatusCode, Json<Value>), Failed> {
    whole(change_it(launcher, name, body)).await
}

async fn change_it(
    launcher: Arc<Launcher>,
    name: String,
    body: axum::body::Bytes,
) -> Result<(StatusCode, Json<Value>), Failed> {
    find(&launcher, &name)?;
    let form = Form::read(&body)?;
    if form.name.is_some() {
        return Err(invalid("an app keeps its name: make another"));
    }
    let _slots = launcher.slots_guard().await;
    let mut app = find(&launcher, &name)?;
    let mut spec = app.spec.clone();
    form.on(&mut spec, cpus())?;
    let now = launcher.now();
    // Its limits of disk and the largest upload are this service's to keep:
    // not another version, and nothing to start again.
    let same = app.spec.with_limits_of(&spec) == spec;
    let same = same && form.image.is_none() && form.code.is_none();
    if !app.on {
        launcher.may_run(&spec)?;
        let _held = launcher.apps.hold(&name, "changing", now)?;
        if !same {
            app.leave(launcher.exact_of(&app).await, now);
            app.untried = true;
        }
        // Made again from the new version when it starts.
        launcher.drop_container(&container(&name)).await?;
        app.spec = spec;
        app.changed_at = now;
        app.note = None;
        launcher.keep_app(&app)?;
        return Ok((StatusCode::OK, Json(view(&launcher, &app))));
    }
    launcher.app_fits(&spec, Some(&app))?;
    if same {
        app.spec = spec;
        launcher.keep_app(&app)?;
        return Ok((StatusCode::OK, Json(view(&launcher, &app))));
    }
    let held = launcher.apps.hold(&name, "changing", now)?;
    tracing::info!(app = %name, image = %spec.image, "micro app: a new version");
    launcher.clone().bring_up(held, Some(spec));
    Ok((StatusCode::ACCEPTED, Json(view(&launcher, &app))))
}

async fn start(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<Value>), Failed> {
    let _slots = launcher.slots_guard().await;
    let mut app = find(&launcher, &name)?;
    if app.on {
        return Ok((StatusCode::OK, Json(view(&launcher, &app))));
    }
    launcher.app_fits(&app.spec, None)?;
    launcher.measure_app(&name).await;
    let used = launcher.apps.look(&name).data.unwrap_or_default().bytes;
    if used > app.spec.data_max_bytes {
        return Err(conflict(
            DATA_FULL,
            "its folder is over its limit: raise the limit first",
        ));
    }
    let held = launcher.apps.hold(&name, "starting", launcher.now())?;
    if app.note.as_ref().is_some_and(|note| note.code == DISK_FULL) {
        // What filled it goes with the container.
        launcher.drop_container(&container(&name)).await?;
    }
    app.on = true;
    launcher.keep_app(&app)?;
    tracing::info!(app = %name, "micro app: started");
    launcher.clone().bring_up(held, None);
    Ok((StatusCode::ACCEPTED, Json(view(&launcher, &app))))
}

/// What takes as long as the app takes to end, answered at once.
fn accepted(launcher: &Launcher, app: &App) -> (StatusCode, Json<Value>) {
    (StatusCode::ACCEPTED, Json(view(launcher, app)))
}

async fn stop(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<Value>), Failed> {
    let app = find(&launcher, &name)?;
    let changing = {
        let changes = launcher.apps.changes.lock().expect("apps");
        changes.get(&name).cloned()
    };
    if let Some(change) = changing.filter(|change| change.what != "copying") {
        // A new version gives way to the one before; a first start, to none.
        change.stop.store(true, Ordering::Release);
        change.stopped.notify_waiters();
        return Ok(accepted(&launcher, &app));
    }
    let held = launcher.apps.hold(&name, "stopping", launcher.now())?;
    let answer = accepted(&launcher, &app);
    tokio::spawn(async move {
        // As it is now that nothing else changes it.
        let Some(mut app) = launcher.apps.get(&name) else {
            return;
        };
        app.note = match launcher.end_container(&container(&name)).await {
            Ok(()) => {
                app.on = false;
                tracing::info!(app = %name, "micro app: stopped");
                None
            }
            Err(Failed(_, code, detail)) => Some(launcher.note_of(code, detail)),
        };
        let _ = launcher.keep_app(&app);
        drop(held);
    });
    Ok(answer)
}

async fn restart(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<Value>), Failed> {
    let app = find(&launcher, &name)?;
    if !app.on {
        return Err(conflict(NOT_RUNNING, "it is off: start it"));
    }
    let held = launcher.apps.hold(&name, "restarting", launcher.now())?;
    tracing::info!(app = %name, "micro app: restarted");
    let answer = accepted(&launcher, &app);
    launcher.clone().bring_up(held, None);
    Ok(answer)
}

async fn remove(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<Value>), Failed> {
    let app = find(&launcher, &name)?;
    let held = launcher.apps.hold(&name, "stopping", launcher.now())?;
    let answer = accepted(&launcher, &app);
    tokio::spawn(async move {
        let done = async {
            launcher.drop_container(&container(&name)).await?;
            launcher.drop_container(&before(&name)).await?;
            launcher.put_away(&name)
        };
        if let Err(Failed(_, code, detail)) = done.await {
            tracing::warn!(app = %name, code, %detail, "micro app: not removed");
            if let Some(mut app) = launcher.apps.get(&name) {
                app.note = Some(launcher.note_of(code, detail));
                let _ = launcher.keep_app(&app);
            }
            return;
        }
        launcher.apps.looks.lock().expect("apps").remove(&name);
        tracing::info!(app = %name, "micro app: removed, and kept for a few days");
        drop(held);
    });
    Ok(answer)
}

/// How a change of an app ended badly: the code, and the words.
struct Wrong(&'static str, String);

impl Launcher {
    fn keep_app(&self, app: &App) -> Result<(), Failed> {
        let text = serde_json::to_string(app).map_err(not_done)?;
        self.store().save_app(&app.name, &text).map_err(not_done)?;
        let mut all = self.apps.all.lock().expect("apps");
        all.insert(app.name.clone(), app.clone());
        Ok(())
    }

    /// The image is one this server runs.
    fn may_run(&self, spec: &Spec) -> Result<(), Failed> {
        crate::allowlist::validate_image_name(&spec.image).map_err(invalid)?;
        if let Some(code) = &spec.code {
            self.has_code(code)?;
        }
        match crate::launcher::image_runs(&spec.image, &self.effective()) {
            true => Ok(()),
            false => Err(conflict(
                NOT_ALLOWED,
                format!("{} is not on this server's list of images", spec.image),
            )),
        }
    }

    /// Whether it fits: a slot, with one left for the jobs, and memory, with
    /// room left for one job. Inside the slot lock. `now` is the app itself,
    /// already on, whose slot and memory it has.
    fn app_fits(&self, spec: &Spec, now: Option<&App>) -> Result<(), Failed> {
        if self.upgrading() {
            return Err(conflict(BUSY, "the server is updating: try in a minute"));
        }
        self.may_run(spec)?;
        let settings = self.effective();
        let others = self.apps.on() - usize::from(now.is_some());
        if others + 2 > settings.max_slots {
            return Err(conflict(
                NO_SLOT,
                format!(
                    "{others} apps are on, and of {} slots one stays for the jobs",
                    settings.max_slots
                ),
            ));
        }
        let Some(total) = self.read_machine().inner.memory_total else {
            return Ok(());
        };
        let quota = total.saturating_sub(settings.min_free_memory);
        let apps = self.apps.memory() - now.map_or(0, |app| app.spec.memory_bytes);
        let jobs = self.store().committed_memory().map_err(not_done)?;
        let job = settings.max_job_memory.unwrap_or(0);
        let left = quota.saturating_sub(apps.saturating_add(jobs.max(job)));
        if spec.memory_bytes > left {
            let human = crate::resources::human;
            return Err(conflict(
                NO_MEMORY,
                format!(
                    "it asks for {}, and {} are left for apps now",
                    human(spec.memory_bytes),
                    human(left)
                ),
            ));
        }
        Ok(())
    }

    fn note_of(&self, code: &str, detail: String) -> Note {
        Note {
            code: code.into(),
            at: self.now(),
            detail,
            log: String::new(),
            kept: false,
        }
    }

    /// Stops a container that is one of the apps', if it is there.
    async fn end_container(&self, id: &str) -> Result<(), Failed> {
        let runtime = self.runtime();
        match runtime.app_see(id).await.map_err(not_done)? {
            Some(_) => runtime.kill(id).await.map_err(not_done),
            None => Ok(()),
        }
    }

    /// Removes a container that is one of the apps', if it is there.
    async fn drop_container(&self, id: &str) -> Result<(), Failed> {
        let runtime = self.runtime();
        if runtime.app_see(id).await.map_err(not_done)?.is_some() {
            // Asked to end first: a database closes its file.
            runtime.kill(id).await.map_err(not_done)?;
            runtime.remove(id).await.map_err(not_done)?;
        }
        Ok(())
    }

    /// Starts an app, apart, or puts `new` in the place of what runs.
    fn bring_up(self: Arc<Self>, held: Held, new: Option<Spec>) {
        tokio::spawn(async move {
            let name = held.name.clone();
            // What fell before is of what ran before.
            self.apps.see(&name, |look| {
                look.fell.clear();
                look.disk = None;
            });
            let is_new = new.is_some();
            // Asked before the pull, which may take its name from it.
            let left = match self.apps.get(&name) {
                Some(app) if is_new => self.exact_of(&app).await,
                _ => None,
            };
            let ended = self.try_up(&held, new).await;
            let Some(mut app) = self.apps.get(&name) else {
                return;
            };
            match ended {
                Ok(spec) => {
                    app.changed_at = match is_new {
                        true => self.now(),
                        false => app.changed_at,
                    };
                    if is_new && !self.same_version(&app, &left, &spec).await {
                        app.leave(left, self.now());
                    }
                    app.untried = false;
                    app.spec = spec;
                    app.note = None;
                    self.apps.see(&name, |look| {
                        look.deaf = false;
                        look.heard_at = self.now();
                        look.revived.clear();
                    });
                    tracing::info!(app = %name, "micro app: on");
                }
                Err((Wrong(code, detail), log)) => {
                    tracing::warn!(app = %name, code, %detail, "micro app: did not start");
                    // A first start that failed holds no slot and does not
                    // go round in circles; a new version leaves the old one.
                    app.on = is_new;
                    app.note = Some(Note {
                        code: code.into(),
                        at: self.now(),
                        detail,
                        log,
                        kept: is_new,
                    });
                }
            }
            if let Err(Failed(_, _, why)) = self.keep_app(&app) {
                tracing::warn!(app = %name, error = %why, "micro app: not kept");
            }
            self.look_at(&app).await;
            drop(held);
        });
    }

    async fn try_up(&self, held: &Held, new: Option<Spec>) -> Result<Spec, (Wrong, String)> {
        let name = &held.name;
        let runtime = self.runtime();
        let (id, old) = (container(name), before(name));
        let plain = |wrong| (wrong, String::new());
        let start_failed =
            |err: &dyn std::fmt::Display| plain(Wrong(START_FAILED, err.to_string()));
        let Some(app) = self.apps.get(name) else {
            return Err(plain(Wrong(START_FAILED, "it is gone".into())));
        };
        let is_new = new.is_some();
        let mut spec = new.unwrap_or(app.spec);
        let there = runtime.app_see(&id).await;
        let there = there.map_err(|err| start_failed(&err))?;
        let runs = there
            .as_ref()
            .is_some_and(|seen| seen.running || seen.restarting);
        let there = there.is_some();
        let mut swapped = false;
        let made = async {
            if there && !is_new {
                if spec.port.is_none() {
                    let own = runtime.image_port(spec.runs()).await;
                    spec.port = Some(own.unwrap_or(DEFAULT_PORT));
                }
                if runs {
                    // Started again on request.
                    let ended = runtime.kill(&id).await;
                    ended.map_err(|err| Wrong(START_FAILED, err.0))?;
                }
                return runtime
                    .app_start(&id)
                    .await
                    .map_err(|err| Wrong(START_FAILED, err.to_string()));
            }
            self.pull_app(spec.runs(), held).await?;
            if spec.port.is_none() {
                let own = runtime.image_port(spec.runs()).await;
                spec.port = Some(own.unwrap_or(DEFAULT_PORT));
            }
            let data = self.data_of(name).map_err(|err| {
                Wrong(START_FAILED, format!("its folder could not be made: {err}"))
            })?;
            let code = self
                .code_of(&spec)
                .await
                .map_err(|err| Wrong(START_FAILED, format!("its code could not be read: {err}")))?;
            let wrong = |err: crate::runtime::RuntimeError| Wrong(START_FAILED, err.0);
            if there {
                runtime.kill(&id).await.map_err(wrong)?;
                runtime.app_rename(&id, &old).await.map_err(wrong)?;
                swapped = true;
            }
            let made = AppSpec {
                name: name.clone(),
                image: spec.runs().to_string(),
                env: env_of(name, &spec),
                command: match code::command(&spec) {
                    None => spec.command.clone(),
                    started => started,
                },
                code,
                nano_cpus: (spec.cpu * 1e9) as i64,
                memory_bytes: spec.memory_bytes.min(i64::MAX as u64) as i64,
                data,
            };
            runtime.app_create(&id, &made).await.map_err(wrong)
        }
        .await;
        let made = match made {
            Ok(()) => self.wait_answer(&id, &spec, held).await,
            Err(wrong) => Err(wrong),
        };
        let Err(wrong) = made else {
            if swapped {
                let _ = runtime.remove(&old).await;
            }
            return Ok(spec);
        };
        // What it printed says why, better than anything here.
        let mut log = String::new();
        if swapped || !is_new {
            let read = runtime.output(&id, NOTE_LOG_BYTES).await;
            log = String::from_utf8_lossy(&read.unwrap_or_default()).into_owned();
        }
        if swapped {
            self.put_back(name, true).await;
        } else if is_new {
            // Asked to stop, and then not replaced: it goes on.
            let _ = runtime.app_start(&id).await;
        } else {
            // Its container stays, stopped, with its log.
            let _ = runtime.kill(&id).await;
        }
        Err((wrong, log))
    }

    /// The version before, on again in its place.
    async fn put_back(&self, name: &str, on: bool) {
        let runtime = self.runtime();
        let (id, old) = (container(name), before(name));
        let done = async {
            runtime.remove(&id).await?;
            runtime.app_rename(&old, &id).await?;
            match on {
                true => runtime.app_start(&id).await,
                false => Ok(()),
            }
        };
        if let Err(err) = done.await {
            tracing::warn!(app = %name, error = %err, "micro app: the version before did not come back");
        }
    }

    async fn pull_app(&self, image: &str, held: &Held) -> Result<(), Wrong> {
        let progress = |done: u64, all: u64| {
            *held.change.pull.lock().expect("pull") = Some((done, all));
        };
        let _ = self.store().used_image(image, self.now());
        let limit = Duration::from_secs(crate::launcher::PULL_LIMIT_SECS);
        let pulled = tokio::select! {
            pulled = tokio::time::timeout(limit, self.runtime().pull(image, &progress)) => pulled,
            () = held.change.given_up() => return Err(given_up()),
        };
        *held.change.pull.lock().expect("pull") = None;
        match pulled {
            Ok(Ok(())) => {
                self.remember_pull(image).await;
                Ok(())
            }
            Ok(Err(err)) => Err(Wrong(PULL_FAILED, err.0)),
            Err(_) => Err(Wrong(PULL_FAILED, "the download took too long".into())),
        }
    }

    /// Until it answers HTTP on its port, whatever the answer.
    async fn wait_answer(&self, id: &str, spec: &Spec, held: &Held) -> Result<(), Wrong> {
        let port = spec.port.unwrap_or(DEFAULT_PORT);
        let mut patience = self.apps.patience.load(Ordering::Relaxed);
        if spec.code.is_some() {
            patience *= code::PATIENCE;
        }
        let until = Instant::now() + Duration::from_secs(patience);
        let first = self.runtime().app_see(id).await.ok().flatten();
        let restarts = first.map_or(0, |seen| seen.restarts);
        let mut ended = None;
        loop {
            if held.change.stop.load(Ordering::Acquire) {
                return Err(given_up());
            }
            let seen = self.runtime().app_see(id).await.ok().flatten();
            let seen = seen.unwrap_or_default();
            // Docker says 0 of one that runs again.
            if !seen.running && seen.restarts > restarts {
                ended = Some(seen.exit_code);
            }
            // It may wait for something that starts with it: twice is a loop.
            if seen.restarts >= restarts + 2 {
                let why = match seen.oom {
                    true => "it ran out of its memory".to_string(),
                    false => match ended {
                        Some(code) => format!("it ends by itself, with code {code}"),
                        None => "it ends by itself".to_string(),
                    },
                };
                return Err(Wrong(START_FAILED, why));
            }
            if let Some(ip) = seen.address {
                if proxy::answers(SocketAddr::new(ip, port)).await {
                    return Ok(());
                }
            }
            if Instant::now() >= until {
                return Err(Wrong(
                    NO_ANSWER,
                    format!("nothing answered on port {port} in {patience} seconds"),
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// One look at an app that is on: how it is, and where.
    async fn look_at(&self, app: &App) -> Option<AppSeen> {
        let id = container(&app.name);
        let seen = self.runtime().app_see(&id).await.ok()?;
        let now = self.now();
        let there = seen.clone().unwrap_or_default();
        let port = app.spec.port.unwrap_or(DEFAULT_PORT);
        let address = there.address.map(|ip| SocketAddr::new(ip, port));
        let listens = match address {
            Some(address) => proxy::connect(address).await.is_some(),
            None => false,
        };
        let stats = match there.running {
            true => self.runtime().stats(&id).await.ok().flatten(),
            false => None,
        };
        self.apps.see(&app.name, |look| {
            let more = (there.restarts - look.restarts).clamp(0, LOOP_TIMES as i64);
            if !look.state.is_empty() {
                look.fell.extend(std::iter::repeat_n(now, more as usize));
            }
            look.fell.retain(|at| now - at < LOOP_SECS);
            look.restarts = there.restarts;
            look.address = address;
            look.memory_bytes = stats.and_then(|stats| stats.memory_bytes);
            let state = match () {
                _ if !app.on => "off",
                _ if there.restarting || look.fell.len() >= LOOP_TIMES => "restarting",
                _ if !there.running => "down",
                _ if !listens || look.deaf => "silent",
                _ => "ok",
            };
            if state != look.state {
                look.state = state;
                look.since = now;
            }
        });
        seen
    }

    async fn measure_app(&self, name: &str) {
        let Ok(folder) = self.data_folder(name) else {
            return;
        };
        let size = tokio::task::spawn_blocking(move || {
            crate::robotfiles::Dir::open(&folder).map(|dir| dir.size())
        });
        let size = size.await.ok().and_then(Result::ok).unwrap_or_default();
        self.apps.see(name, |look| look.data = Some(size));
    }

    /// For `/health`: null where there are no apps. By name, how each is:
    /// what the panel tells outside.
    pub(crate) fn apps_health(&self) -> Value {
        if !self.apps.here() {
            return Value::Null;
        }
        let all: Vec<App> = {
            let all = self.apps.all.lock().expect("apps");
            all.values().cloned().collect()
        };
        let list: Vec<Value> = all
            .iter()
            .map(|app| view(self, app))
            .map(|app| {
                let most = app["data_max_bytes"].as_u64().unwrap_or(u64::MAX);
                let has = app["data_bytes"].as_u64().unwrap_or(0);
                let disk = app["disk_max_bytes"].as_u64().unwrap_or(DEFAULT_DISK);
                let wrote = app["disk_bytes"].as_u64().unwrap_or(0);
                json!({"name": app["name"], "state": app["state"], "since": app["since"],
                    "nearly_full": has >= most / 10 * 9,
                    "disk_nearly_full": wrote >= disk / 10 * 9,
                    "full_by": (app["state"] == "full").then(|| app["note"]["code"].clone())})
            })
            .collect();
        json!({
            "on": self.apps.on(),
            "total": all.len(),
            "changing": self.apps.changing(),
            "most_on": self.effective().max_slots.saturating_sub(1),
            "list": list,
        })
    }

    /// Where an app answers now.
    async fn app_address(&self, app: &App) -> Option<SocketAddr> {
        if let Some(address) = self.apps.look(&app.name).address {
            return Some(address);
        }
        self.look_at(app).await;
        self.apps.look(&app.name).address
    }
}

fn given_up() -> Wrong {
    Wrong(STOPPED, "stopped before it was on".into())
}

/// Its env, with what every app may count on: its port, its folder and the
/// path it is under. One the person set stays.
fn env_of(name: &str, spec: &Spec) -> Vec<String> {
    let mut env = spec.env.clone();
    // Where the code is comes from the code alone.
    env.remove("SHUR_CODE_FOLDER");
    let own = [
        ("PORT", spec.port.unwrap_or(DEFAULT_PORT).to_string()),
        ("SHUR_DATA_DIR", "/data".to_string()),
        ("SHUR_APP_PATH", format!("/{name}")),
    ];
    for (key, value) in own {
        env.entry(key.to_string()).or_insert(value);
    }
    let folder = spec.code.as_ref().and_then(code::Code::env);
    env.into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .chain(folder)
        .collect()
}

/// The loop that keeps them on: Docker starts again what falls; this makes
/// again what is gone, sees who does not answer, and measures the folders.
pub(crate) async fn watch(launcher: Arc<Launcher>) {
    launcher.recover_apps().await;
    let mut turn = 0u32;
    loop {
        let measure = turn.is_multiple_of(MEASURE_EVERY);
        launcher.watch_once(measure).await;
        if measure {
            launcher.end_removed().await;
        }
        if turn.is_multiple_of(SWEEP_EVERY) {
            launcher.sweep_code();
        }
        turn = turn.wrapping_add(1);
        tokio::time::sleep(Duration::from_secs(LOOK_SECS)).await;
    }
}

impl Launcher {
    /// A change this service ended in the middle of: the version before.
    pub(crate) async fn recover_apps(&self) {
        let all: Vec<App> = {
            let all = self.apps.all.lock().expect("apps");
            all.values().cloned().collect()
        };
        for app in all {
            let left = self.runtime().app_see(&before(&app.name)).await;
            if matches!(left, Ok(Some(_))) {
                tracing::warn!(app = %app.name, "micro app: a change was cut short, the version before is back");
                self.put_back(&app.name, app.on).await;
            } else if app.on {
                // Held still for a copy that did not end: a no is that it
                // was not.
                let _ = self.runtime().app_pause(&container(&app.name), false).await;
            }
        }
    }

    pub(crate) async fn watch_once(self: &Arc<Self>, measure: bool) {
        let all: Vec<App> = {
            let all = self.apps.all.lock().expect("apps");
            all.values().cloned().collect()
        };
        for mut app in all {
            let name = app.name.clone();
            if self.apps.changes.lock().expect("apps").contains_key(&name) {
                continue;
            }
            if measure {
                self.measure_app(&name).await;
            }
            if !app.on {
                continue;
            }
            let used = self.apps.look(&name).data.unwrap_or_default().bytes;
            if used > app.spec.data_max_bytes {
                self.stop_full(&mut app, DATA_FULL, used).await;
                continue;
            }
            if measure {
                let wrote = self.runtime().disk_written(&container(&name)).await;
                self.apps
                    .see(&name, |look| look.disk = wrote.ok().flatten());
            }
            let wrote = self.apps.look(&name).disk.unwrap_or(0);
            if app.spec.disk_max_bytes.is_some_and(|most| wrote > most) {
                self.stop_full(&mut app, DISK_FULL, wrote).await;
                continue;
            }
            if measure {
                self.ask_app(&name).await;
            }
            let asked = self.runtime().app_see(&container(&name)).await;
            let seen = self.look_at(&app).await;
            match seen {
                // Stopped at the machine: here it is on.
                Some(seen) if !seen.running && !seen.restarting => {
                    let _ = self.runtime().app_start(&container(&name)).await;
                }
                None if matches!(asked, Ok(None)) => {
                    let now = self.now();
                    let last = self.apps.look(&name).made_again_at;
                    if now - last < AGAIN_SECS || self.upgrading() {
                        continue;
                    }
                    self.apps.see(&name, |look| look.made_again_at = now);
                    if let Ok(held) = self.apps.hold(&name, "starting", now) {
                        tracing::warn!(app = %name, "micro app: its container is gone, made again");
                        self.clone().bring_up(held, None);
                    }
                }
                _ => self.revive(&name),
            }
        }
    }

    /// Whether it still says something: one that hangs goes on taking
    /// connections. Asked now and then while it is well, and at each turn
    /// once it was not heard.
    async fn ask_app(&self, name: &str) {
        let look = self.apps.look(name);
        let now = self.now();
        let Some(address) = look.address else { return };
        // It may do one thing at a time: what a visitor asked and is not
        // over is waited for, and says it by itself when it takes too long.
        let busy = self.apps.asked_since(name).is_some();
        if !look.deaf && (busy || now - look.heard_at < ASK_SECS) {
            return;
        }
        // Not even a connection: [`Launcher::look_at`] says that.
        if proxy::connect(address).await.is_none() {
            return;
        }
        let heard = proxy::answers(address).await;
        self.apps.heard(name, heard, self.now());
    }

    /// Starts again one that is on and silent for [`SILENT_SECS`], at most
    /// [`REVIVALS`] times an hour; past that a person is told, as from the
    /// start.
    fn revive(self: &Arc<Self>, name: &str) {
        let look = self.apps.look(name);
        let now = self.now();
        let lately = |at: &&i64| now - **at < REVIVALS_SECS;
        let times = look.revived.iter().filter(lately).count();
        let last = look.revived.last().copied().unwrap_or(0).max(look.since);
        // What a visitor asked when it was well may be a long job of its.
        let works = self
            .apps
            .asked_since(name)
            .is_some_and(|at| at < look.since);
        if look.state != "silent"
            || now - last < SILENT_SECS
            || times >= REVIVALS
            || works
            || self.upgrading()
        {
            return;
        }
        let Ok(held) = self.apps.hold(name, "restarting", now) else {
            return;
        };
        self.apps.see(name, |look| {
            look.revived.retain(|at| now - at < REVIVALS_SECS);
            look.revived.push(now);
        });
        tracing::warn!(app = %name, "micro app: silent, started again");
        let launcher = self.clone();
        tokio::spawn(async move {
            // Not a start of a person's: one that fails leaves it on.
            let (runtime, id) = (launcher.runtime(), container(&held.name));
            let done = async {
                runtime.kill(&id).await?;
                runtime.app_start(&id).await
            };
            if let Err(err) = done.await {
                tracing::warn!(app = %held.name, error = %err, "micro app: not started again");
            }
            drop(held);
        });
    }

    /// Past a limit of its own it would fill the disk of every job. What it
    /// wrote outside its folder goes with its container, which is made again
    /// when it starts.
    async fn stop_full(&self, app: &mut App, code: &'static str, used: u64) {
        let Ok(held) = self.apps.hold(&app.name, "stopping", self.now()) else {
            return;
        };
        let (runtime, id) = (self.runtime(), container(&app.name));
        if runtime.kill(&id).await.is_err() {
            return;
        }
        let mut log = String::new();
        let (what, most) = if code == DISK_FULL {
            let read = runtime.output(&id, NOTE_LOG_BYTES).await;
            log = String::from_utf8_lossy(&read.unwrap_or_default()).into_owned();
            // Stopped is what matters; tried again before it starts.
            let _ = runtime.remove(&id).await;
            let most = app.spec.disk_max_bytes.unwrap_or(DEFAULT_DISK);
            ("outside /data it wrote", most)
        } else {
            ("its folder has", app.spec.data_max_bytes)
        };
        let human = crate::resources::human;
        app.on = false;
        app.note = Some(Note {
            code: code.into(),
            at: self.now(),
            detail: format!("{what} {}, and the limit is {}", human(used), human(most)),
            log,
            kept: false,
        });
        tracing::warn!(app = %app.name, code, "micro app: stopped, it is over its limit");
        let _ = self.keep_app(app);
        self.apps.see(&app.name, |look| {
            look.state = "full";
            look.since = self.now();
        });
        drop(held);
    }
}

#[cfg(test)]
mod tests;
