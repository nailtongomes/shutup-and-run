//! Notices that leave the panel (0.4.8, approved by the owner): one `POST`
//! to an address of the owner's (n8n, which passes it on to a chat or an
//! e-mail) when a server stops answering, its disk runs out, a repeat keeps
//! failing or a pause is forgotten, and one more when it is over.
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
/// A pause with no end that lasts this long was forgotten.
const PAUSED_SECS: i64 = 86_400;
/// After an address that did not take one, the next try.
const AGAIN_SECS: i64 = 60;
/// "It is over" is not sent any more after this long.
const OVER_SECS: i64 = 3_600;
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

/// What is wrong in the last readings, by a key that stays while it lasts,
/// and the keys no reading speaks of now, which stay as they were.
fn problems(
    state: &Value,
    told: &BTreeMap<String, Told>,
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
            let key = format!("disk {name}");
            let line = least.saturating_mul(2);
            let since = told.get(&key).map(|t| t.since);
            if free < line || (since.is_some() && free < line + line / 10) {
                add(
                    key,
                    "disk_low",
                    name,
                    None,
                    "OBSERVE_DISK_RUNNING_OUT",
                    since.unwrap_or(now),
                );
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
    let text = match (event, t.kind.as_str(), pt) {
        ("resolved", _, true) => format!("Voltou ao normal: {who}"),
        ("resolved", ..) => format!("Back to normal: {who}"),
        (_, "server_down", true) => format!("{who} não responde há {long}"),
        (_, "server_down", _) => format!("{who} has not answered for {long}"),
        (_, "disk_low", true) => format!("{who} está com pouco espaço em disco"),
        (_, "disk_low", _) => format!("{who} is running out of disk space"),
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
        let (found, unknown) = problems(&state, &kept.told, now);
        let names = self.monitor.server_names();
        // A server taken off the list, or a repeat stopped, is not "back".
        let repeats = |t: &Told, key: &str| {
            let mut ids = rows(&state, &t.server).into_iter();
            ids.any(|r| r["id"].as_str().is_some_and(|id| key.ends_with(id)))
        };
        kept.told.retain(|key, t| {
            let known = unknown.contains(key) || found.contains_key(key);
            let there = t.task.is_none() || known || repeats(t, key);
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
            let due: Vec<_> = over.chain(begun).take(MAX_AT_ONCE).collect();
            for (key, t, event) in due {
                let body = message(event, &t, now, kept.pt);
                if !crate::callback::deliver(&kept.url, &body, 1).await {
                    kept.last_failed = Some(now);
                    break;
                }
                kept.last_ok = Some(now);
                kept.last_failed = None;
                if event == "problem" {
                    kept.told.insert(key, t);
                } else {
                    kept.told.remove(&key);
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
