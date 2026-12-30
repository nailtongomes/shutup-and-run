//! What a client's link reaches (0.4.3): every running job of one server,
//! as since 0.2.56, or, by name, one client's jobs and repeats on every
//! server.
//!
//! The one place that decides it: the list, the log, the screen, the early
//! start and the cancel all ask here, and so does an open screen. A job is a
//! client's when its `job_key` starts with one of the link's prefixes, as
//! written; a repeat too, or when its `metadata.client` is the link's; and a
//! repeat's run, which carries no `job_key` of its own, when its repeat is.
//! What matches nothing is nobody's: a job with no `job_key` is shown to no
//! link by name.

use super::*;

/// Prefixes of one link.
const MAX_PREFIXES: usize = 20;
/// One letter would take half the fleet.
const MIN_PREFIX: usize = 2;
/// Rows of the preview, of each kind.
const PREVIEW_ROWS: usize = 200;

/// Whose jobs a link by name shows.
#[derive(Clone, Deserialize, PartialEq, Eq, Debug, Default)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Names {
    /// What a `job_key` starts with.
    pub(super) prefixes: Vec<String>,
    /// A repeat's `metadata.client`, whole.
    pub(super) client: String,
}

impl Names {
    /// As kept: trimmed, once each, or what is wrong with it.
    pub(super) fn checked(self) -> Result<Names, String> {
        let client = self.client.trim().to_string();
        if client.chars().count() > 100 || client.chars().any(char::is_control) {
            return Err(
                "the client's name in a repeat's metadata has at most 100 characters".into(),
            );
        }
        let mut prefixes: Vec<String> = Vec::new();
        for prefix in self.prefixes {
            let prefix = prefix.trim();
            if prefix.is_empty() || prefixes.iter().any(|p| p == prefix) {
                continue;
            }
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-');
            if !(MIN_PREFIX..=200).contains(&prefix.len()) || !prefix.chars().all(plain) {
                return Err(format!(
                    "a start of job_key has {MIN_PREFIX} to 200 letters, digits, '.', '_', ':' or '-', such as Acme_"
                ));
            }
            prefixes.push(prefix.to_string());
        }
        if prefixes.len() > MAX_PREFIXES {
            return Err(format!("at most {MAX_PREFIXES} starts of job_key"));
        }
        if prefixes.is_empty() && client.is_empty() {
            return Err("say how the client's job_keys start, such as Acme_".into());
        }
        Ok(Names { prefixes, client })
    }

    fn key(&self, key: &Value) -> bool {
        key.as_str()
            .is_some_and(|key| self.prefixes.iter().any(|p| key.starts_with(p.as_str())))
    }

    fn repeat(&self, repeat: &Value) -> bool {
        self.key(&repeat["job_key"])
            || (!self.client.is_empty()
                && repeat["metadata"]["client"].as_str().map(str::trim) == Some(&self.client))
    }

    /// Not this client's, but it reads as if it were: the start in another
    /// case, or in the name a person sees rather than in the `job_key`.
    fn close(&self, row: &Value) -> bool {
        [&row["job_key"], &row["label"]]
            .into_iter()
            .filter_map(Value::as_str)
            .any(|text| {
                let text = text.to_lowercase();
                self.prefixes
                    .iter()
                    .any(|p| text.starts_with(&p.to_lowercase()))
            })
    }
}

fn rows<'a>(list: Option<&'a Value>, key: &str) -> &'a [Value] {
    list.and_then(|l| l[key].as_array())
        .map_or(&[][..], Vec::as_slice)
}

/// The repeat a running job is a run of, from the last list that was read.
fn repeat_of<'a>(reading: &'a monitor::Reading, job: &Value) -> Option<&'a Value> {
    rows(reading.known_repeats.as_ref(), "repeats")
        .iter()
        .find(|r| {
            (r["id"].is_string() && r["id"] == job["repeat_id"])
                || (r["job"].is_string() && r["job"] == job["id"])
        })
}

impl Share {
    /// By name, on every server, rather than one server whole.
    pub(super) fn by_name(&self) -> bool {
        self.server.is_empty()
    }

    /// Whether a job of this `job_key` on `server` would be this link's.
    pub(super) fn takes(&self, server: &str, job_key: &Value) -> bool {
        if self.by_name() {
            self.names().key(job_key)
        } else {
            self.server == server
        }
    }

    fn names(&self) -> Names {
        Names {
            prefixes: self.prefixes.clone(),
            client: self.client.clone(),
        }
    }

    /// The repeats of `reading` this link shows.
    fn repeats<'a>(&self, reading: &'a monitor::Reading) -> Vec<&'a Value> {
        let names = self.names();
        rows(reading.repeats.as_ref(), "repeats")
            .iter()
            .filter(|r| !self.by_name() || names.repeat(r))
            .collect()
    }

    /// The running jobs of `reading` this link shows; a repeat's run says
    /// its repeat's `job_key`.
    fn jobs(&self, reading: &monitor::Reading) -> Vec<Value> {
        let names = self.names();
        rows(reading.jobs.as_ref(), "jobs")
            .iter()
            .filter_map(|job| {
                let repeat = repeat_of(reading, job);
                let own = !self.by_name()
                    || names.key(&job["job_key"])
                    || repeat.is_some_and(|r| names.repeat(r));
                own.then(|| {
                    let mut job = job.clone();
                    if let Some(repeat) = repeat.filter(|_| !job["job_key"].is_string()) {
                        job["job_key"] = repeat["job_key"].clone();
                    }
                    job
                })
            })
            .collect()
    }

    /// A repeat as this link names it: a hash, with its server's name when
    /// the link spans them (a cloned machine has the ids of its original).
    fn reference(&self, server: &str, repeat: &Value) -> Option<String> {
        let id = repeat["id"].as_str()?;
        Some(if self.by_name() {
            repeat_ref(&format!("{server}\n{id}"))
        } else {
            repeat_ref(id)
        })
    }
}

impl Web {
    /// The last reading of each server a link reaches.
    fn reached(&self, share: &Share) -> Vec<(String, monitor::Reading)> {
        let names = if share.by_name() {
            self.monitor.server_names()
        } else {
            vec![share.server.clone()]
        };
        names
            .into_iter()
            .filter_map(|name| {
                let mut reading = self.monitor.last_reading(&name)?;
                // A repeat that moves is on two servers for a while (0.4.14):
                // the paused one is not a second robot of the client's.
                let held = reading.repeats.as_mut().filter(|_| share.by_name());
                if let Some(rows) = held.and_then(|r| r["repeats"].as_array_mut()) {
                    rows.retain(|r| {
                        !self
                            .monitor
                            .move_hides(&name, r["id"].as_str().unwrap_or_default())
                    });
                }
                Some((name, reading))
            })
            .collect()
    }

    /// The server where `job` runs now, when it is one this link shows.
    pub(super) fn job_of(&self, share: &Share, job: &str) -> Option<String> {
        self.reached(share)
            .into_iter()
            .find(|(_, reading)| share.jobs(reading).iter().any(|j| j["id"] == job))
            .map(|(server, _)| server)
    }

    /// The server and the repeat this link names `key`.
    pub(super) fn repeat_of(&self, share: &Share, key: &str) -> Option<(String, Value)> {
        self.repeats_of(share)
            .into_iter()
            .find(|(_, reference, _)| reference == key)
            .map(|(server, _, repeat)| (server, repeat))
    }

    /// Every repeat a link shows: its server, its reference and itself.
    pub(super) fn repeats_of(&self, share: &Share) -> Vec<(String, String, Value)> {
        let mut out = Vec::new();
        for (server, reading) in self.reached(share) {
            for r in share.repeats(&reading) {
                if let Some(reference) = share.reference(&server, r) {
                    out.push((server.clone(), reference, r.clone()));
                }
            }
        }
        out
    }

    /// What a client sees: its running jobs, and when they were read. Built
    /// field by field: nothing else of the monitor, and of a link by name
    /// nothing of a server, not even that there are several.
    pub(super) fn client_state(&self, share: &Share) -> Value {
        let now = crate::status::now_unix();
        let reached = self.reached(share);
        if reached.is_empty() {
            return json!({"now": now, "server": share.label_or_server(), "known": false, "can": share.can, "jobs": []});
        }
        // Whether it answers is said of the servers that have something of
        // the client's; of all of them when none has.
        let holds = |(_, r): &&(String, monitor::Reading)| {
            !share.by_name() || !share.jobs(r).is_empty() || !share.repeats(r).is_empty()
        };
        let mut told: Vec<&monitor::Reading> =
            reached.iter().filter(holds).map(|(_, r)| r).collect();
        if told.is_empty() {
            told = reached.iter().map(|(_, r)| r).collect();
        }
        let mut jobs: Vec<Value> = reached.iter().flat_map(|(_, r)| share.jobs(r)).collect();
        if share.by_name() {
            jobs.sort_by_key(|j| std::cmp::Reverse(j["started_at"].as_i64()));
        }
        let mut state = json!({
            "now": now,
            "server": share.label_or_server(),
            "known": true,
            "answers": told.iter().all(|r| r.answers),
            "checked_at": told.iter().map(|r| r.checked_at).min().flatten(),
            "ok_at": told.iter().map(|r| r.ok_at).min().flatten(),
            "poll_secs": monitor::POLL_SECS,
            "expires": share.expires,
            "can": share.can,
            "screen": self.screens.is_some(),
            "jobs": jobs.iter().map(client_job).collect::<Vec<_>>(),
        });
        if share.can.upcoming {
            state["upcoming"] = client_upcoming(share, &reached);
        }
        state
    }

    /// `POST /api/web/shares/preview`: what a link of these names would
    /// show, and what to look at before sharing it.
    async fn preview(&self, names: &Names, except: &str) -> Value {
        let servers = self.monitor.server_names();
        let ended =
            futures_util::future::join_all(servers.iter().map(|s| self.agent_ended(s))).await;
        // Every link by name but the one being changed, that has not ended.
        let now = crate::status::now_unix();
        let others: Vec<(String, Names)> = self
            .shares
            .lock()
            .expect("shares")
            .iter()
            .filter(|s| s.by_name() && s.id != except && s.expires.is_none_or(|at| at > now))
            .map(|s| (s.label.clone(), s.names()))
            .collect();
        let mut seen = std::collections::HashSet::new();
        let (mut shown, mut close, mut nobody) = (Vec::new(), Vec::new(), Vec::new());
        let mut silent: Vec<&String> = Vec::new();
        let mut count = 0;
        let mut add = |server: &str, kind: &str, row: &Value, own: bool, taken: bool| {
            // A person's name for it; one row per name, kind and server.
            let name = [&row["job_key"], &row["label"]]
                .into_iter()
                .find_map(Value::as_str)
                .unwrap_or("");
            if name.is_empty() || !seen.insert(format!("{server}\n{kind}\n{name}")) {
                return;
            }
            let line = json!({"server": server, "kind": kind, "job_key": row["job_key"], "label": row["label"]});
            let list = if own {
                count += 1;
                &mut shown
            } else if names.close(row) {
                &mut close
            } else if !taken {
                &mut nobody
            } else {
                return;
            };
            if list.len() < PREVIEW_ROWS {
                list.push(line);
            }
        };
        // What is there now first, on every server, then what ended lately.
        for server in &servers {
            let Some(reading) = self.monitor.last_reading(server) else {
                continue;
            };
            if !reading.answers {
                silent.push(server);
            }
            for r in rows(reading.repeats.as_ref(), "repeats") {
                let taken = others.iter().any(|(_, o)| o.repeat(r));
                add(server, "repeat", r, names.repeat(r), taken);
            }
            for j in rows(reading.jobs.as_ref(), "jobs") {
                // A repeat's run is its repeat's line.
                if !j["repeat_id"].is_string() && repeat_of(&reading, j).is_none() {
                    let key = &j["job_key"];
                    let taken = others.iter().any(|(_, o)| o.key(key));
                    add(server, "running", j, names.key(key), taken);
                }
            }
        }
        for (server, ended) in servers.iter().zip(&ended) {
            for j in rows(ended.as_ref(), "jobs") {
                if !j["repeat_id"].is_string() {
                    let key = &j["job_key"];
                    let taken = others.iter().any(|(_, o)| o.key(key));
                    add(server, "ended", j, names.key(key), taken);
                }
            }
        }
        // Two clients that would see the same job: one start inside another.
        let clashes: Vec<Value> = others
            .iter()
            .filter(|(_, o)| {
                (!names.client.is_empty() && o.client == names.client)
                    || o.prefixes.iter().any(|a| {
                        names
                            .prefixes
                            .iter()
                            .any(|b| a.starts_with(b.as_str()) || b.starts_with(a.as_str()))
                    })
            })
            .map(|(label, o)| json!({"label": label, "prefixes": o.prefixes, "client": o.client}))
            .collect();
        // `Acme` also takes `Acmeother`: said unless it ends in a separator.
        let open: Vec<&String> = names
            .prefixes
            .iter()
            .filter(|p| p.ends_with(|c: char| c.is_ascii_alphanumeric()))
            .collect();
        json!({
            "ok": true, "prefixes": names.prefixes, "client": names.client,
            "count": count, "shown": shown, "close": close, "nobody": nobody,
            "clashes": clashes, "open": open, "silent": silent,
        })
    }
}

/// What comes next for a client (0.2.68), field by field from the last
/// readings: each repeat's name, state and next start from `/v1/repeats`,
/// and of a link of one server its slots and a pause from `/health`. Never a
/// repeat's id (`ref` is a hash of it, 0.3.0), `concurrency_key`, note,
/// failures or how its runs ended: a client sees no ended job. `backoff` (a
/// start that failed) shows as its wait. A link by name says no slot and no
/// place in line, which are other clients' too, and a repeat on a paused
/// server is `paused`.
fn client_upcoming(share: &Share, reached: &[(String, monitor::Reading)]) -> Value {
    let mut repeats: Vec<Value> = Vec::new();
    let mut waiting = 0;
    for (server, reading) in reached {
        let held = share.by_name() && draining(reading) == Some(true);
        let mut place = 0;
        for r in share.repeats(reading) {
            let state = match r["state"].as_str().unwrap_or("") {
                "running" => "running",
                "paused" => "paused",
                _ if held => "paused",
                "backoff" => "interval",
                s @ ("ended" | "interval" | "waiting" | "yielding" | "lent") => s,
                _ => "unknown",
            };
            waiting += u64::from(state == "waiting");
            // New workers report the priority. Older ones list in priority order.
            let place = (state == "waiting" && !share.by_name()).then(|| {
                place += 1;
                r["waiting_place"].as_u64().unwrap_or(place)
            });
            let plan = &r["repeat"];
            repeats.push(json!({
                "ref": share.reference(server, r),
                "job_key": r["job_key"],
                "label": r["label"],
                "state": state,
                "place": place,
                "next_at": if matches!(state, "running" | "paused") { Value::Null } else { r["next_at"].clone() },
                // 0.3.0: today's, back to 0 at midnight on the server.
                "runs_today": r["runs_today"],
                "job": if state == "running" { r["job"].clone() } else { Value::Null },
                "after_secs": plan["after_secs"],
                "night_hours": plan["night_hours"],
                "night_after_secs": plan["night_after_secs"],
                // 0.3.1: a schedule, read on the server's clock.
                "cron": plan["cron"],
            }));
        }
    }
    if share.by_name() {
        return json!({"repeats_waiting": waiting, "repeats": repeats});
    }
    let health = reached.first().and_then(|(_, r)| r.health.as_ref());
    let n = |key: &str| health.and_then(|h| h.get(key)).and_then(Value::as_u64);
    json!({
        "slots_total": n("slots_total"),
        "slots_used": n("slots_used"),
        "repeats_waiting": n("repeats_waiting"),
        "draining": reached.first().and_then(|(_, r)| draining(r)),
        "repeats": repeats,
    })
}

fn draining(reading: &monitor::Reading) -> Option<bool> {
    reading.health.as_ref()?.get("draining")?.as_bool()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PreviewForm {
    /// The link being changed, left out of what others show.
    #[serde(default)]
    id: String,
    #[serde(default)]
    prefixes: Vec<String>,
    #[serde(default)]
    client: String,
}

pub(super) async fn preview(
    State(web): State<Arc<Web>>,
    Json(form): Json<PreviewForm>,
) -> Response {
    let names = Names {
        prefixes: form.prefixes,
        client: form.client,
    };
    match names.checked() {
        Ok(names) => Json(web.preview(&names, &form.id).await).into_response(),
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NamesForm {
    id: String,
    prefixes: Vec<String>,
    #[serde(default)]
    client: String,
}

/// `POST /api/web/shares/names`: whose jobs a link by name shows, from the
/// client's next request; a screen it no longer reaches closes.
pub(super) async fn rename(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<NamesForm>,
) -> Response {
    let names = Names {
        prefixes: form.prefixes,
        client: form.client,
    };
    let names = match names.checked() {
        Ok(names) => names,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let mut shares = web.shares.lock().expect("shares");
    let mut next = shares.clone();
    let Some(share) = next.iter_mut().find(|s| s.id == form.id && s.by_name()) else {
        return refused(StatusCode::NOT_FOUND, "no such link by name");
    };
    share.prefixes = names.prefixes;
    share.client = names.client;
    let changed = share.clone();
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    web.screens_moved();
    web.note(ip, &headers, "admin", &format!("link_names:{}", form.id));
    let now = crate::status::now_unix();
    Json(json!({"ok": true, "share": changed.public(now, web.state_of(&changed, now))}))
        .into_response()
}

#[cfg(test)]
#[path = "scope_tests.rs"]
mod tests;
