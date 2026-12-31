//! Notices that leave the panel (0.4.8, approved by the owner): one `POST`
//! to an address of the owner's (n8n, which passes it on to a chat or an
//! e-mail) when a server stops answering, its disk runs out, a repeat keeps
//! failing or a pause is forgotten, and one more when it is over. What a
//! server solved by itself (1.0.0) is said once, after it is done.
//!
//! Off until an address is saved on `/web`. It says names and the reason:
//! never an address, a token, an env, a command or a log line. The address
//! it goes to is a secret (whoever has it can write there): kept in
//! `web-alerts.json`, never shown again, never logged.

use super::*;
use std::collections::BTreeMap;

const FILE: &str = "web-alerts.json";
/// A server that did not answer for this long is down, not a bad moment.
const DOWN_SECS: i64 = 180;
/// A micro app that is not well for this long: one that has just started
/// again is not news (1.5.0).
const APP_SECS: i64 = 120;
/// A pause with no end that lasts this long was forgotten.
const PAUSED_SECS: i64 = 86_400;
/// After an address that did not take one, the next try.
const AGAIN_SECS: i64 = 60;
/// "It is over" is not sent any more after this long.
const OVER_SECS: i64 = 3_600;
/// A server that cleans up by itself gets this long to do it before its
/// low disk needs a person (1.0.0).
const CLEANING_SECS: i64 = 900;
/// What a server did by itself longer ago than this is history, not news.
const NEWS_SECS: i64 = 3_600;
/// In one look; the others go in the next, 15 seconds later.
const MAX_AT_ONCE: usize = 10;

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
struct Told {
    kind: String,
    server: String,
    #[serde(default)]
    task: Option<String>,
    code: String,
    since: i64,
    /// Over since then, and not said yet.
    #[serde(default)]
    over: Option<i64>,
    /// What a server did by itself: the space it freed.
    #[serde(default)]
    freed: Option<u64>,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
struct Kept {
    #[serde(default)]
    url: String,
    /// Portuguese, else English: the page's language when it was saved.
    #[serde(default)]
    pt: bool,
    #[serde(default)]
    told: BTreeMap<String, Told>,
    /// Since when each server's disk is low, said or not.
    #[serde(default)]
    low: BTreeMap<String, i64>,
    /// What each server did by itself last, by when it did it.
    #[serde(default)]
    done: BTreeMap<String, i64>,
    #[serde(default)]
    last_ok: Option<i64>,
    #[serde(default)]
    last_failed: Option<i64>,
}

pub(super) struct Alerts(Mutex<Kept>);

impl Alerts {
    /// One that does not read is put aside, and nothing is sent until an
    /// address is saved again.
    pub(super) fn open(dir: &Path) -> Alerts {
        let path = dir.join(FILE);
        let kept = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("web panel: {FILE}: {e}: put aside as {FILE}.bad");
                let _ = std::fs::rename(&path, dir.join(format!("{FILE}.bad")));
                Kept::default()
            }),
            Err(_) => Kept::default(),
        };
        Alerts(Mutex::new(kept))
    }
}

/// `https` anywhere; plain `http` only where it does not leave the owner's
/// network: an address there, or a name with no dot (another container).
fn address(raw: &str) -> Result<String, &'static str> {
    let raw = raw.trim();
    if raw.len() > 2048 || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("the address is not valid");
    }
    let url = reqwest::Url::parse(raw).map_err(|_| "the address is not valid")?;
    let host = url.host_str().unwrap_or("");
    let near = match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(ip) => !crate::internet::is_public(ip),
        Err(_) => !host.contains('.'),
    };
    match url.scheme() {
        _ if host.is_empty() => Err("the address is not valid"),
        "https" => Ok(url.to_string()),
        "http" if near => Ok(url.to_string()),
        "http" => Err("use https: a plain http address would show the notice on the way"),
        _ => Err("the address starts with https://"),
    }
}

/// The repeats of `server`'s last reading.
fn rows(state: &Value, server: &str) -> Vec<Value> {
    let mut servers = state["servers"].as_array().into_iter().flatten();
    let of_it = servers.find(|s| s["name"] == server);
    let rows = of_it.and_then(|s| s["repeats"]["repeats"].as_array().cloned());
    rows.unwrap_or_default()
}

pub(super) fn apps_of(server: &Value) -> impl Iterator<Item = &Value> {
    let list = server["health"]["apps"]["list"].as_array();
    list.into_iter().flatten()
}

/// What is wrong in the last readings, by a key that stays while it lasts,
/// and the keys no reading speaks of now, which stay as they were.
fn problems(
    state: &Value,
    told: &BTreeMap<String, Told>,
    low: &mut BTreeMap<String, i64>,
    now: i64,
) -> (BTreeMap<String, Told>, Vec<String>) {
    let mut found = BTreeMap::new();
    let mut unknown = Vec::new();
    let mut add = |key: String, kind: &str, server: &str, task: Option<&str>, code: &str, since| {
        let one = Told {
            kind: kind.into(),
            server: server.into(),
            task: task.map(String::from),
            code: code.into(),
            since,
            over: None,
            freed: None,
        };
        found.insert(key, one);
    };
    for s in state["servers"].as_array().into_iter().flatten() {
        let Some(name) = s["name"].as_str() else {
            continue;
        };
        let down = format!("down {name}");
        let code = s["code"].as_str();
        let checked = s["ok_at"].as_i64();
        let quiet = checked.is_none_or(|at| now - at > monitor::STALE_SECS);
        if code.is_some() || quiet {
            // What it last said is not what it is now.
            let of_it = told.iter().filter(|(_, t)| t.server == name);
            unknown.extend(of_it.map(|(key, _)| key.clone()));
            if let (Some(code), Some(since)) = (code, s["failing_since"].as_i64()) {
                if now - since >= DOWN_SECS {
                    add(down, "server_down", name, None, code, since);
                }
            }
            continue;
        }
        let machine = &s["health"]["machine"];
        if let (Some(least), Some(free)) = (
            machine["min_free_disk_bytes"].as_u64().filter(|n| *n > 0),
            machine["disk_free_bytes"].as_u64(),
        ) {
            // A little more to be over than to begin, so it is said once.
            let (key, full) = (format!("disk {name}"), format!("full {name}"));
            let refused = told.get(&full).map(|t| t.since);
            let refuses = machine["shortage"]["resource"] == "disk";
            if refuses || (refused.is_some() && free < least.saturating_add(least / 10)) {
                let since = refused.unwrap_or(now);
                add(full, "disk_full", name, None, "LOW_DISK", since);
            }
            let line = least.saturating_mul(2);
            let known = told.contains_key(&key);
            if free < line || (known && free < line + line / 10) {
                let since = *low.entry(name.into()).or_insert(now);
                // One that cleans up by itself is doing it.
                let care = &machine["maintenance"];
                let last = &care["last_attempt"];
                let tried = last["at"].as_i64().is_some_and(|at| at >= since)
                    && last["temp"]["status"] != "running";
                let waits = !care["log_limit_bytes"].is_null() || last.get("untagged").is_some();
                if known || !waits || tried || now - since >= CLEANING_SECS {
                    let code = "OBSERVE_DISK_RUNNING_OUT";
                    add(key, "disk_low", name, None, code, since);
                }
            } else {
                low.remove(name);
            }
        }
        let files = &s["health"]["robot_files"];
        if let (Some(used), Some(limit)) = (
            files["used_bytes"].as_u64(),
            files["limit_bytes"].as_u64().filter(|n| *n > 0),
        ) {
            let key = format!("files {name}");
            // Said near the limit, not at it: past it no robot with files
            // starts. Over only with some room.
            let line = if told.contains_key(&key) { 8 } else { 9 };
            if used / line >= limit / 10 {
                add(key, "files_full", name, None, crate::robotfiles::FULL, now);
            }
            // One robot alone with more than half: the others stop at the
            // same limit (1.8.0).
            let most = &files["largest"];
            if let (Some(robot), Some(bytes)) = (most["name"].as_str(), most["bytes"].as_u64()) {
                let key = format!("files-most {name} {robot}");
                let line = if told.contains_key(&key) { 45 } else { 50 };
                if bytes > limit / 100 * line {
                    let code = crate::robotfiles::FULL;
                    add(key, "files_robot", name, Some(robot), code, now);
                }
            }
        }
        if let Some(since) = s["health"]["draining_since"].as_i64() {
            if s["health"]["draining_until"].is_null() && now - since >= PAUSED_SECS {
                add(
                    format!("paused {name}"),
                    "paused",
                    name,
                    None,
                    "draining",
                    since,
                );
            }
        }
        for app in apps_of(s) {
            let Some(of) = app["name"].as_str() else {
                continue;
            };
            let key = format!("app {name} {of}");
            let filling = format!("app-data {name} {of}");
            let writing = format!("app-disk {name} {of}");
            let since = app["since"].as_i64().unwrap_or(now);
            match app["state"].as_str().unwrap_or_default() {
                // It is being changed now: as it was, until that ends.
                "changing" => unknown.extend([key, filling, writing]),
                "full" => add(
                    key,
                    "app_full",
                    name,
                    Some(of),
                    match app["full_by"].as_str() {
                        Some(crate::apps::DISK_FULL) => crate::apps::DISK_FULL,
                        _ => crate::apps::DATA_FULL,
                    },
                    since,
                ),
                "restarting" | "down" | "silent" if now - since >= APP_SECS => {
                    add(
                        key,
                        "app_down",
                        name,
                        Some(of),
                        crate::apps::NOT_RUNNING,
                        since,
                    );
                }
                "off" => {}
                _ => {
                    let data = (filling, "nearly_full", crate::apps::DATA_FULL);
                    let disk = (writing, "disk_nearly_full", crate::apps::DISK_FULL);
                    for (key, said, code) in [data, disk] {
                        if app[said] == true {
                            add(key, "app_nearly_full", name, Some(of), code, now);
                        }
                    }
                }
            }
        }
        if s["repeats_failed"] == true {
            let of_it = told
                .iter()
                .filter(|(_, t)| t.server == name && t.task.is_some());
            unknown.extend(of_it.map(|(key, _)| key.clone()));
        }
    }
    for a in state["operations"]["attention"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let (Some("REPEAT_FAILING"), Some(server), Some(id)) =
            (a["code"].as_str(), a["server"].as_str(), a["id"].as_str())
        else {
            continue;
        };
        let row = rows(state, server).into_iter().find(|r| r["id"] == id);
        let label = row.as_ref().and_then(|r| r["label"].as_str());
        let task = label.or(a["job_key"].as_str()).unwrap_or("–");
        let since = a["since"].as_i64().unwrap_or(now);
        let key = format!("repeat {server} {id}");
        add(
            key,
            "repeat_failing",
            server,
            Some(task),
            "REPEAT_FAILING",
            since,
        );
    }
    (found, unknown)
}

/// A server whose list of images became another, and not from here (1.4.0):
/// said once, by when it was seen.
fn changed(state: &Value) -> BTreeMap<String, Told> {
    let findings = state["observe"]["findings"]
        .as_array()
        .into_iter()
        .flatten();
    let code = crate::observe::ALLOWLIST_CHANGED;
    findings
        .filter(|f| f["code"] == code)
        .filter_map(|f| {
            let one = Told {
                kind: "allowlist_changed".into(),
                server: f["server"].as_str()?.into(),
                code: code.into(),
                since: f["since"].as_i64()?,
                ..Told::default()
            };
            Some((format!("allowlist {}", one.server), one))
        })
        .collect()
}

/// What a server solved by itself, by a key with one entry a server: a low
/// disk its cleanup freed, and a container's log that grew past the limit.
fn solved(state: &Value) -> BTreeMap<String, Told> {
    let mut done = BTreeMap::new();
    for s in state["servers"].as_array().into_iter().flatten() {
        let Some(name) = s["name"].as_str() else {
            continue;
        };
        let machine = &s["health"]["machine"];
        let (pass, cut) = (
            &machine["maintenance"]["last_attempt"],
            &machine["maintenance"]["last_cut"],
        );
        let mut add = |kind: &str, task: Option<&str>, at: i64, freed: u64| {
            let one = Told {
                kind: kind.into(),
                server: name.into(),
                task: task.map(String::from),
                code: "".into(),
                since: at,
                over: None,
                freed: Some(freed),
            };
            done.insert(format!("{kind} {name}"), one);
        };
        if let Some(at) = pass["at"].as_i64() {
            let freed = pass["freed_bytes"].as_u64().unwrap_or(0)
                + pass["temp"]["freed_bytes"].as_u64().unwrap_or(0);
            let least = machine["min_free_disk_bytes"].as_u64().unwrap_or(0);
            let room = machine["disk_free_bytes"]
                .as_u64()
                .is_some_and(|free| free >= least.saturating_mul(2));
            let ended = pass["temp"]["status"] != "running";
            if pass["trigger"] == "low_disk" && freed > 0 && room && ended {
                add("cleaned", None, at, freed);
            }
        }
        if let (Some(at), Some(freed)) = (cut["at"].as_i64(), cut["freed_bytes"].as_u64()) {
            add("log_cut", cut["container"].as_str(), at, freed);
        }
    }
    done
}

/// The notice as it is sent: fixed fields, and `text` ready for a chat.
fn message(event: &str, t: &Told, now: i64, pt: bool) -> Value {
    let who = match &t.task {
        Some(task) => format!("{task} ({})", t.server),
        None => t.server.clone(),
    };
    let long = match (now - t.since).max(0) {
        s if s >= 2 * 86_400 => format!("{} d", s / 86_400),
        s if s >= 2 * 3_600 => format!("{} h", s / 3_600),
        s => format!("{} min", (s / 60).max(1)),
    };
    let freed = crate::resources::human(t.freed.unwrap_or(0));
    let by_disk = t.code == crate::apps::DISK_FULL;
    let text = match (event, t.kind.as_str(), pt) {
        (_, "cleaned", true) => {
            format!("{who} estava com pouco disco e resolveu sozinho: liberou {freed}")
        }
        (_, "cleaned", _) => {
            format!("{who} was low on disk and solved it by itself: {freed} freed")
        }
        (_, "log_cut", true) => {
            format!("O log do container {who} passou do limite e foi cortado: liberou {freed}")
        }
        (_, "log_cut", _) => {
            format!("The log of container {who} went past the limit and was cut: {freed} freed")
        }
        (_, "allowlist_changed", true) => {
            format!("A lista de imagens permitidas de {who} mudou, e não foi por este painel")
        }
        (_, "allowlist_changed", _) => {
            format!("The list of allowed images of {who} changed, and not from this panel")
        }
        ("resolved", "disk_full", true) => format!("{who} voltou a aceitar tarefas"),
        ("resolved", "disk_full", _) => format!("{who} takes jobs again"),
        ("resolved", _, true) => format!("Voltou ao normal: {who}"),
        ("resolved", ..) => format!("Back to normal: {who}"),
        (_, "server_down", true) => format!("{who} não responde há {long}"),
        (_, "server_down", _) => format!("{who} has not answered for {long}"),
        (_, "disk_full", true) => {
            format!("{who} precisa de você: disco cheio, parou de aceitar tarefas")
        }
        (_, "disk_full", _) => format!("{who} needs you: its disk is full and it refuses jobs"),
        (_, "files_full", true) => {
            format!("{who} precisa de você: os arquivos dos robôs estão perto do limite; no limite, robô com arquivos não inicia")
        }
        (_, "files_full", _) => {
            format!("{who} needs you: the robots' files are near their limit; at it, no robot with files starts")
        }
        (_, "files_robot", true) => {
            format!("O robô {who} sozinho usa mais da metade do limite de arquivos; no limite, nenhum robô com arquivos inicia")
        }
        (_, "files_robot", _) => {
            format!("The robot {who} alone keeps more than half of the files' limit; at it, no robot with files starts")
        }
        (_, "disk_low", true) => format!("{who} precisa de você: pouco espaço em disco"),
        (_, "disk_low", _) => format!("{who} needs you: it is running out of disk space"),
        (_, "app_down", true) => format!("O micro app {who} não está respondendo há {long}"),
        (_, "app_down", _) => format!("The micro app {who} has not answered for {long}"),
        (_, "app_full", true) if by_disk => {
            format!("O micro app {who} parou: gravou demais fora da pasta de dados")
        }
        (_, "app_full", _) if by_disk => {
            format!("The micro app {who} stopped: it wrote too much outside its data folder")
        }
        (_, "app_nearly_full", true) if by_disk => {
            format!("O micro app {who} está gravando muito fora da pasta de dados, perto do limite de disco")
        }
        (_, "app_nearly_full", _) if by_disk => {
            format!("The micro app {who} writes a lot outside its data folder, near its disk limit")
        }
        (_, "app_full", true) => {
            format!("O micro app {who} parou: a pasta de dados passou do limite")
        }
        (_, "app_full", _) => {
            format!("The micro app {who} stopped: its data went past the limit")
        }
        (_, "app_nearly_full", true) => {
            format!("O micro app {who} está perto do limite de dados; no limite, ele para")
        }
        (_, "app_nearly_full", _) => {
            format!("The micro app {who} is near its data limit; at it, it stops")
        }
        (_, "paused", true) => format!("{who} está pausado há {long} e recusa tarefas novas"),
        (_, "paused", _) => format!("{who} has been paused for {long} and refuses new jobs"),
        (_, "repeat_failing", true) => format!("{who} está falhando seguido"),
        (_, "repeat_failing", _) => format!("{who} keeps failing"),
        (_, _, true) => "Teste do painel: os avisos chegam aqui".into(),
        _ => "A test from the panel: notices arrive here".into(),
    };
    json!({
        "event": event,
        "kind": t.kind,
        "server": t.server,
        "task": t.task,
        "code": t.code,
        "since": t.since,
        "freed_bytes": t.freed,
        "at": now,
        "text": text,
    })
}

impl Web {
    fn keep_alerts(&self, kept: &Kept) -> Result<(), String> {
        let text = serde_json::to_string_pretty(kept).map_err(|e| e.to_string())? + "\n";
        write_private(&self.dir, FILE, &text)
    }

    /// One look at the last readings: what began is said, and what ended.
    pub(super) async fn look_for_alerts(&self, now: i64) {
        let before = self.alerts.0.lock().expect("alerts").clone();
        if before.url.is_empty() {
            return;
        }
        let state = self.monitor.alert_state();
        let mut kept = before.clone();
        let (found, unknown) = problems(&state, &kept.told, &mut kept.low, now);
        let names = self.monitor.server_names();
        kept.low.retain(|name, _| names.contains(name));
        // A server taken off the list, or a repeat stopped, is not "back".
        let repeats = |t: &Told, key: &str| {
            let mut ids = rows(&state, &t.server).into_iter();
            ids.any(|r| r["id"].as_str().is_some_and(|id| key.ends_with(id)))
        };
        // An app a person stopped or removed is not "back" either.
        let app_on = |t: &Told| {
            let mut servers = state["servers"].as_array().into_iter().flatten();
            let of_it = servers.find(|s| s["name"] == *t.server);
            let mut apps = of_it.into_iter().flat_map(apps_of);
            apps.any(|a| a["name"].as_str() == t.task.as_deref() && a["state"] != "off")
        };
        kept.told.retain(|key, t| {
            let known = unknown.contains(key) || found.contains_key(key);
            let there = t.task.is_none()
                || known
                || t.kind == "files_robot"
                || repeats(t, key)
                || (t.kind.starts_with("app_") && app_on(t));
            names.contains(&t.server) && there && t.over.is_none_or(|at| now - at < OVER_SECS)
        });
        for (key, t) in kept.told.iter_mut() {
            let on = found.contains_key(key) || unknown.contains(key);
            t.over = if on { None } else { t.over.or(Some(now)) };
        }
        let hold = kept.last_failed.is_some_and(|at| now - at < AGAIN_SECS);
        if !hold {
            let begun = found
                .iter()
                .filter(|(key, _)| !kept.told.contains_key(*key));
            let begun = begun.map(|(key, t)| (key.clone(), t.clone(), "problem"));
            let over = kept.told.iter().filter(|(_, t)| t.over.is_some());
            let over = over.map(|(key, t)| (key.clone(), t.clone(), "resolved"));
            let mut news = Vec::new();
            let solved = solved(&state).into_iter().map(|one| (one, "solved"));
            let changed = changed(&state).into_iter().map(|one| (one, "changed"));
            for ((key, t), event) in solved.chain(changed) {
                if kept.done.get(&key) == Some(&t.since) {
                    continue;
                }
                if (now - t.since).abs() < NEWS_SECS {
                    news.push((key, t, event));
                } else {
                    kept.done.insert(key, t.since);
                }
            }
            let due: Vec<_> = over.chain(begun).chain(news).take(MAX_AT_ONCE).collect();
            for (key, t, event) in due {
                let body = message(event, &t, now, kept.pt);
                if !crate::callback::deliver(&kept.url, &body, 1).await {
                    kept.last_failed = Some(now);
                    break;
                }
                kept.last_ok = Some(now);
                kept.last_failed = None;
                match event {
                    "problem" => {
                        kept.told.insert(key, t);
                    }
                    "solved" | "changed" => {
                        kept.done.insert(key, t.since);
                    }
                    _ => {
                        kept.told.remove(&key);
                    }
                }
            }
        }
        if kept == before {
            return;
        }
        let mut current = self.alerts.0.lock().expect("alerts");
        // Another address saved meanwhile starts from nothing told.
        if current.url == before.url {
            if let Err(e) = self.keep_alerts(&kept) {
                tracing::warn!("web panel: {e}");
            }
            *current = kept;
        }
    }

    /// The page says it while nothing leaves the panel.
    pub(super) fn tell_no_alerts(&self) {
        let off = self.alerts.0.lock().expect("alerts").url.is_empty();
        let at = &self.monitor.no_alerts;
        at.store(off, std::sync::atomic::Ordering::Relaxed);
    }

    fn alerts_view(&self) -> Value {
        let kept = self.alerts.0.lock().expect("alerts");
        let host = reqwest::Url::parse(&kept.url).ok();
        let host = host.and_then(|url| url.host_str().map(String::from));
        json!({
            "ok": true,
            "on": host.is_some(),
            // Where, without what makes it a secret.
            "host": host,
            "last_ok": kept.last_ok,
            "last_failed": kept.last_failed,
            "open": kept.told.values().filter(|t| t.over.is_none()).count(),
        })
    }
}

pub(super) async fn show(State(web): State<Arc<Web>>) -> Response {
    Json(web.alerts_view()).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AlertsForm {
    /// Empty turns the notices off.
    url: String,
    #[serde(default)]
    pt: bool,
}

pub(super) async fn save(State(web): State<Arc<Web>>, Json(form): Json<AlertsForm>) -> Response {
    let url = match form.url.trim() {
        "" => String::new(),
        raw => match address(raw) {
            Ok(url) => url,
            Err(why) => return refused(StatusCode::BAD_REQUEST, why),
        },
    };
    let kept = Kept {
        url,
        pt: form.pt,
        ..Default::default()
    };
    if let Err(e) = web.keep_alerts(&kept) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *web.alerts.0.lock().expect("alerts") = kept;
    web.tell_no_alerts();
    Json(web.alerts_view()).into_response()
}

/// `POST /api/web/alerts/test`: one notice now, to the address saved.
pub(super) async fn test(State(web): State<Arc<Web>>) -> Response {
    let (url, pt) = {
        let kept = web.alerts.0.lock().expect("alerts");
        (kept.url.clone(), kept.pt)
    };
    if url.is_empty() {
        return refused(StatusCode::CONFLICT, "save an address first");
    }
    let now = crate::status::now_unix();
    let about = Told {
        kind: "test".into(),
        since: now,
        ..Default::default()
    };
    if crate::callback::deliver(&url, &message("test", &about, now, pt), 1).await {
        web.alerts.0.lock().expect("alerts").last_ok = Some(now);
        Json(json!({"ok": true})).into_response()
    } else {
        refused(
            StatusCode::BAD_GATEWAY,
            "that address did not answer with a 2xx",
        )
    }
}

#[cfg(test)]
#[path = "alerts_tests.rs"]
mod tests;
