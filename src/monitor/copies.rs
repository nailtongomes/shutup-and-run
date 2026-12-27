//! What a mistake can take back: a copy of `monitor.json` before each change
//! that loses something, and one a day; and the repeats stopped from here.

use super::*;

pub(super) const COPIES_DIR: &str = "copies";
/// How long a copy and a stopped repeat are kept.
pub(super) const KEEP_DAYS: i64 = 30;
pub(super) const MAX_COPIES: usize = 200;
/// All the copies together: a list is a few KiB, the Values may be 13 MiB.
const MAX_COPIES_BYTES: u64 = 128 * 1024 * 1024;
pub(super) const STOPPED_FILE: &str = "stopped.json";
const RECOVERED_FILE: &str = "recovered.json";
const MAX_STOPPED: usize = 100;

/// Each thing of the list by kind and name, without what the monitor itself
/// writes there (the PCs it saw connected).
fn things(book: &Book) -> BTreeMap<(&'static str, String), Value> {
    let value = |v: Result<Value, serde_json::Error>| v.unwrap_or(Value::Null);
    let mut out = BTreeMap::new();
    for s in &book.servers {
        out.insert(("servers", s.name.clone()), value(serde_json::to_value(s)));
    }
    for (name, v) in &book.kv {
        out.insert(("values", name.clone()), json!(v));
    }
    for t in &book.templates {
        out.insert(
            ("templates", t.name.clone()),
            value(serde_json::to_value(t)),
        );
    }
    for r in &book.relays {
        let mut r_value = value(serde_json::to_value(r));
        if let Some(map) = r_value.as_object_mut() {
            map.remove("seen");
        }
        out.insert(("relays", r.name.clone()), r_value);
    }
    out
}

/// Whether going from `old` to `next` loses something of `old`.
fn loses(old: &Book, next: &Book) -> bool {
    let next = things(next);
    things(old).iter().any(|(k, v)| next.get(k) != Some(v))
}

/// The names that are the same in both, by kind (0.4.7): a restore says it
/// replaces only what it changes.
pub(super) fn same(now: &Book, incoming: &Book) -> Value {
    let now = things(now);
    let mut out = json!({"servers": [], "values": [], "templates": [], "relays": []});
    for (key, value) in things(incoming) {
        if now.get(&key) == Some(&value) {
            if let Some(list) = out[key.0].as_array_mut() {
                list.push(json!(key.1));
            }
        }
    }
    out
}

struct Copy {
    /// `1798374417-daily`: the file's name without `.json`.
    id: String,
    at: i64,
    daily: bool,
    bytes: u64,
}

/// The copies there are, oldest first.
fn listed(dir: &Path) -> Vec<Copy> {
    let mut out: Vec<Copy> = std::fs::read_dir(dir.join(COPIES_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let id = name.strip_suffix(".json")?;
            let (at, why) = id.split_once('-')?;
            Some(Copy {
                at: at.parse().ok()?,
                daily: why == "daily",
                bytes: entry.metadata().ok()?.len(),
                id: id.to_string(),
            })
        })
        .collect();
    out.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    out
}

fn read_copy(dir: &Path, id: &str) -> Result<Book, String> {
    // By the list, so an id is never a path.
    if !listed(dir).iter().any(|c| c.id == id) {
        return Err("that copy is no longer here".into());
    }
    let bytes = std::fs::read(dir.join(COPIES_DIR).join(format!("{id}.json")))
        .map_err(|e| format!("the copy: {e}"))?;
    serde_json::from_slice::<Book>(&bytes)
        .map_err(|e| format!("the copy: {e}"))
        .and_then(Book::checked)
}

/// Drops what is over its days, its number or its size: the oldest first,
/// those of a change before the daily ones, and never the newest.
fn prune(dir: &Path, now: i64) {
    let mut all = listed(dir);
    let Some(newest) = all.pop() else { return };
    let mut gone: Vec<String> = Vec::new();
    all.retain(|c| {
        let old = c.at < now - KEEP_DAYS * 86_400;
        if old {
            gone.push(c.id.clone());
        }
        !old
    });
    all.sort_by_key(|c| (c.daily, c.at));
    let mut bytes = newest.bytes + all.iter().map(|c| c.bytes).sum::<u64>();
    let mut count = all.len() + 1;
    for c in &all {
        if count <= MAX_COPIES && bytes <= MAX_COPIES_BYTES {
            break;
        }
        gone.push(c.id.clone());
        count -= 1;
        bytes -= c.bytes;
    }
    for id in gone {
        let _ = std::fs::remove_file(dir.join(COPIES_DIR).join(format!("{id}.json")));
    }
}

fn write_copy(dir: &Path, book: &Book, why: &str) -> Result<(), String> {
    let copies = dir.join(COPIES_DIR);
    let now = crate::status::now_unix();
    let mut at = now;
    while copies.join(format!("{at}-{why}.json")).exists() {
        at += 1;
    }
    let text = serde_json::to_string(book).map_err(|e| e.to_string())? + "\n";
    write_private(&copies, &format!("{at}-{why}.json"), &text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&copies, std::fs::Permissions::from_mode(0o700));
    }
    prune(dir, now);
    Ok(())
}

/// Before a change is written: the list as it was, when the change loses
/// something of it. Without the copy there is no change.
pub(super) fn before_change(dir: &Path, old: &Book, next: &Book) -> Result<(), String> {
    if !loses(old, next) {
        return Ok(());
    }
    write_copy(dir, old, "change").map_err(|e| format!("nothing was changed: no copy: {e}"))
}

/// What was put aside because it was damaged (0.4.8), for the page to say.
#[derive(Serialize, Deserialize)]
struct Recovered {
    file: String,
    at: i64,
    /// The copy it opened from; without one it opened empty.
    copy_at: Option<i64>,
}

/// Damaged, a file a write or a disk left in pieces: not JSON at all. One
/// that is JSON and is not accepted was written by a newer version or by
/// hand: nothing is lost in it, and it stays where it is, refused.
fn damaged(bytes: &[u8]) -> bool {
    serde_json::from_slice::<serde::de::IgnoredAny>(bytes).is_err()
}

/// Puts a damaged `name` aside as `name.bad`: whether it was.
pub(crate) fn aside_if_damaged(dir: &Path, name: &str) -> bool {
    let path = dir.join(name);
    let bad = std::fs::read(&path).is_ok_and(|bytes| damaged(&bytes));
    bad && std::fs::rename(&path, dir.join(format!("{name}.bad"))).is_ok()
}

/// Writes down that `file` was put aside and what stands in its place.
pub(crate) fn note_recovered(dir: &Path, file: &str, copy_at: Option<i64>) {
    let now = crate::status::now_unix();
    let mut all = read_recovered(dir);
    all.retain(|r| r.file != file && r.at > now - KEEP_DAYS * 86_400);
    all.push(Recovered {
        file: file.into(),
        at: now,
        copy_at,
    });
    let text = serde_json::to_string_pretty(&all).unwrap_or_default() + "\n";
    if let Err(e) = write_private(dir, RECOVERED_FILE, &text) {
        tracing::warn!("monitor: {e}");
    }
    tracing::warn!(
        "monitor: {file} was damaged: kept as {file}.bad, a copy in its place: {copy_at:?}"
    );
}

fn read_recovered(dir: &Path) -> Vec<Recovered> {
    std::fs::read(dir.join(RECOVERED_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The list as a start finds it: a damaged one is put aside, and the newest
/// copy that reads takes its place.
pub(super) fn open_book(dir: &Path) -> Result<Book, String> {
    if !aside_if_damaged(dir, FILE) {
        return read_book(dir);
    }
    let copy = listed(dir)
        .iter()
        .rev()
        .find_map(|c| Some((read_copy(dir, &c.id).ok()?, c.at)));
    let (book, at) = copy.unzip();
    let book = book.unwrap_or_default();
    write_book(dir, &book)?;
    note_recovered(dir, FILE, at);
    Ok(book)
}

impl Monitor {
    /// What was put aside in the last week, for a line on the page.
    pub(super) fn recovered(&self) -> Value {
        let since = crate::status::now_unix() - 7 * 86_400;
        let mut all = read_recovered(&self.dir);
        all.retain(|r| r.at > since);
        json!(all)
    }

    /// One copy a day of a list that is not the newest copy's.
    pub(super) fn daily_copy(&self, now: i64) {
        let all = listed(&self.dir);
        if all.iter().any(|c| c.daily && c.at > now - 86_400) {
            return;
        }
        let book = self.book.lock().expect("book").clone();
        let now_things = things(&book);
        let same = all
            .last()
            .and_then(|c| read_copy(&self.dir, &c.id).ok())
            .is_some_and(|last| things(&last) == now_things);
        if now_things.is_empty() || same {
            return prune(&self.dir, now);
        }
        if let Err(e) = write_copy(&self.dir, &book, "daily") {
            tracing::warn!("monitor: the daily copy: {e}");
        }
    }

    pub async fn keep_copies(self: Arc<Self>) {
        loop {
            self.daily_copy(crate::status::now_unix());
            tokio::time::sleep(Duration::from_secs(3_600)).await;
        }
    }

    /// The copy as a snapshot opened, for a restore (`snapshot::import`).
    pub(super) fn open_copy(&self, id: &str) -> Result<(Book, i64), String> {
        let at = id.split('-').next().and_then(|at| at.parse().ok());
        Ok((read_copy(&self.dir, id)?, at.unwrap_or(0)))
    }
}

/// `GET /api/copies`: the copies, newest first, each with what it would
/// bring back, by name and never a value.
pub(super) async fn list(State(monitor): State<Arc<Monitor>>) -> Response {
    let copies = tokio::task::spawn_blocking(move || {
        let now = things(&monitor.book.lock().expect("book"));
        listed(&monitor.dir)
            .iter()
            .rev()
            .map(|c| {
                let Ok(book) = read_copy(&monitor.dir, &c.id) else {
                    return json!({"id": c.id, "at": c.at, "daily": c.daily, "damaged": true});
                };
                let (mut gone, mut changed) = (Vec::new(), Vec::new());
                for (key, value) in things(&book) {
                    match now.get(&key) {
                        None => gone.push(json!({"kind": key.0, "name": key.1})),
                        Some(v) if *v != value => {
                            changed.push(json!({"kind": key.0, "name": key.1}))
                        }
                        Some(_) => {}
                    }
                }
                json!({"id": c.id, "at": c.at, "daily": c.daily, "gone": gone, "changed": changed})
            })
            .collect::<Vec<_>>()
    })
    .await;
    match copies {
        Ok(copies) => {
            Json(json!({"ok": true, "days": KEEP_DAYS, "copies": copies})).into_response()
        }
        Err(e) => refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// A repeat stopped from this monitor, with the request it was pushed with
/// (as written: a stored value stays its name), or what its server's list
/// said of it when someone else pushed it.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Stopped {
    pub server: String,
    pub id: String,
    pub name: String,
    pub at: i64,
    pub request: Value,
    pub count: u32,
    #[serde(default)]
    pub required_env: RequiredEnv,
    /// The request is whole: this monitor pushed it.
    pub whole: bool,
    /// It was edited on its server after the push.
    #[serde(default)]
    pub edited: bool,
}

pub(super) fn read_stopped(dir: &Path) -> Vec<Stopped> {
    std::fs::read_to_string(dir.join(STOPPED_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

impl Monitor {
    /// The entry of a repeat or a job in the last reading of its server.
    fn listed_entry(&self, server: &str, id: &str) -> Option<Value> {
        let seen = self.last_reading(server)?;
        let find = |list: Option<Value>, key: &str| {
            list.as_ref()?[key]
                .as_array()?
                .iter()
                .find(|x| x["id"] == id)
                .cloned()
        };
        find(seen.known_repeats, "repeats").or_else(|| find(seen.jobs, "jobs"))
    }

    /// What a person calls a job or a repeat: its label, else its `job_key`.
    pub(crate) fn name_of(&self, server: &str, id: &str) -> Option<String> {
        let entry = self.listed_entry(server, id)?;
        ["label", "job_key"]
            .iter()
            .find_map(|k| entry[*k].as_str().map(str::to_string))
    }

    /// Before its `DELETE`: the repeat, to make it again.
    pub(super) fn note_stopped(&self, server: &str, id: &str) {
        let entry = self.listed_entry(server, id).unwrap_or(Value::Null);
        let sent = self.sent_with(server, id);
        let whole = sent.is_some();
        let (request, count, required_env) = match sent {
            Some(sent) => (sent.request, sent.count, sent.required_env),
            None if entry.is_null() => return,
            None => {
                let mut request = json!({});
                for key in ["image", "job_key", "concurrency_key", "repeat"] {
                    if !entry[key].is_null() {
                        request[key] = entry[key].clone();
                    }
                }
                request["env"] = json!({});
                (request, 1, RequiredEnv::new())
            }
        };
        let name = self
            .name_of(server, id)
            .or_else(|| request["job_key"].as_str().map(str::to_string))
            .unwrap_or_else(|| id.chars().take(12).collect());
        let now = crate::status::now_unix();
        let mut all = self.stopped_repeats.lock().expect("stopped repeats");
        all.retain(|s| s.at > now - KEEP_DAYS * 86_400 && !(s.server == server && s.id == id));
        all.push(Stopped {
            server: server.to_string(),
            id: id.to_string(),
            name,
            at: now,
            request,
            count,
            required_env,
            whole,
            edited: entry["revision"].as_i64().is_some_and(|r| r > 0),
        });
        let over = all.len().saturating_sub(MAX_STOPPED);
        all.drain(..over);
        let text = serde_json::to_string(&*all).unwrap_or_default() + "\n";
        if let Err(e) = write_private(&self.dir, STOPPED_FILE, &text) {
            tracing::warn!("monitor: {e}");
        }
    }

    /// Those of one server its last list no longer has, newest first: a
    /// stop its server did not take is not one.
    pub(super) fn stopped_of(&self, server: &str, repeats: Option<&Value>) -> Vec<Value> {
        let here = |id: &str| {
            repeats
                .and_then(|r| r["repeats"].as_array())
                .is_some_and(|all| all.iter().any(|r| r["id"] == id))
        };
        let since = crate::status::now_unix() - KEEP_DAYS * 86_400;
        let all = self.stopped_repeats.lock().expect("stopped repeats");
        all.iter()
            .rev()
            .filter(|s| s.server == server && s.at > since && !here(&s.id))
            .map(|s| json!({"id": s.id, "name": s.name, "at": s.at, "whole": s.whole}))
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AgainForm {
    name: String,
    id: String,
}

/// `POST /api/repeats/stopped`: a stopped repeat's request, for the push
/// form. It starts nothing: the person reads it and pushes.
pub(super) async fn again(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<AgainForm>,
) -> Response {
    let all = monitor.stopped_repeats.lock().expect("stopped repeats");
    match all
        .iter()
        .find(|s| s.server == form.name && s.id == form.id)
    {
        Some(s) => Json(json!({
            "ok": true,
            "name": s.name,
            "at": s.at,
            "request": s.request,
            "count": s.count,
            "required_env": s.required_env,
            "whole": s.whole,
            "edited": s.edited,
        }))
        .into_response(),
        None => refused(StatusCode::NOT_FOUND, "that repeat is no longer kept here"),
    }
}
