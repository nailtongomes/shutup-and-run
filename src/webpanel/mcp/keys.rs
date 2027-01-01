//! The agents' keys: made, rotated, revoked, and what each one may do.

use super::*;

/// One agent's key: what `/web` lists of it, and the SHA-256 of the key.
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(in crate::webpanel) struct Agent {
    pub(in crate::webpanel) id: String,
    pub(super) label: String,
    pub(in crate::webpanel) sha256: String,
    pub(super) created: i64,
    #[serde(default)]
    pub(super) rotated: Option<i64>,
    #[serde(default)]
    pub(super) expires: Option<i64>,
    /// Whether it reads what a job printed.
    #[serde(default)]
    pub(in crate::webpanel) logs: bool,
    /// What it may do besides read (0.4.3).
    #[serde(default, skip_serializing_if = "Acts::usual")]
    pub(in crate::webpanel) acts: Acts,
    /// A client's key: the id of their link, which says what it reaches and
    /// may do; `logs` and `acts` then say nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::webpanel) link: Option<String>,
    /// A key that runs small scripts and does nothing else (0.4.10, `run`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::webpanel) run: Option<RunKey>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub(in crate::webpanel) struct RunKey {
    /// Runs it may start in an hour.
    #[serde(default = "usual_hour")]
    pub(in crate::webpanel) per_hour: u32,
}

pub(super) fn usual_hour() -> u32 {
    super::run::PER_HOUR
}

impl Agent {
    pub(in crate::webpanel) fn label(&self) -> &str {
        &self.label
    }
}

pub(super) fn per_hour_ok(per_hour: u32) -> Result<(), Box<Response>> {
    if (1..=super::run::PER_HOUR_MAX).contains(&per_hour) {
        return Ok(());
    }
    Err(Box::new(refused(
        StatusCode::BAD_REQUEST,
        format!("1 to {} runs an hour", super::run::PER_HOUR_MAX),
    )))
}

/// What `/mcp` keeps in memory: nothing of it is a session.
#[derive(Default)]
pub(in crate::webpanel) struct Mcp {
    pub(super) agents: Mutex<Vec<Agent>>,
    /// By key: the minute's start and its calls.
    pub(super) calls: Mutex<HashMap<String, (i64, u32)>>,
    /// By key and call: when it was last written to the access log.
    pub(super) noted: Mutex<HashMap<String, i64>>,
    /// By key: its last call.
    pub(super) seen: Mutex<HashMap<String, i64>>,
    /// By server and its identity: its ended jobs, and when they were read.
    pub(super) ended: Mutex<HashMap<String, (Instant, Value)>>,
}

impl Mcp {
    /// The keys of `dir`. A file that does not read opens the panel with no
    /// key rather than not at all: the agents stop, the panel does not. It
    /// is kept aside, since the next key made writes the file again.
    pub(in crate::webpanel) fn open(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let agents = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("web panel: {FILE} unreadable ({e}): no agent key works");
                let _ = std::fs::rename(&path, dir.join(format!("{FILE}.bad")));
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Mcp {
            agents: Mutex::new(agents),
            ..Default::default()
        }
    }
}

impl Web {
    pub(super) fn agent_of(&self, key: &str, now: i64) -> Option<Agent> {
        if key.is_empty() || key.len() > 128 {
            return None;
        }
        self.agent_of_key(key, now)
            .or_else(|| self.agent_of_token(&sha256_hex(key), now))
    }

    /// The agent whose own key it is.
    pub(in crate::webpanel) fn agent_of_key(&self, key: &str, now: i64) -> Option<Agent> {
        let hash = sha256_hex(key);
        let agents = self.mcp.agents.lock().expect("agents");
        agents
            .iter()
            .find(|a| same_hash(&a.sha256, &hash))
            .filter(|a| a.expires.is_none_or(|at| at > now))
            .cloned()
    }

    /// A key that still opens, by its id.
    pub(in crate::webpanel) fn agent_by_id(&self, id: &str, now: i64) -> Option<Agent> {
        let agents = self.mcp.agents.lock().expect("agents");
        agents
            .iter()
            .find(|a| a.id == id && a.expires.is_none_or(|at| at > now))
            .cloned()
    }

    /// The keys of clients whose link was revoked go with it.
    pub(in crate::webpanel) fn drop_client_agents(&self) {
        let links: Vec<String> = {
            let shares = self.shares.lock().expect("shares");
            shares.iter().map(|s| s.id.clone()).collect()
        };
        let gone = |a: &Agent| a.link.as_ref().is_some_and(|l| !links.contains(l));
        if self.mcp.agents.lock().expect("agents").iter().any(gone) {
            let _ = self.change_agents(|agents| {
                agents.retain(|a| !gone(a));
                Ok(())
            });
        }
    }

    /// Changes the list, on the disk first.
    pub(super) fn change_agents<T>(
        &self,
        change: impl FnOnce(&mut Vec<Agent>) -> Result<T, Box<Response>>,
    ) -> Result<T, Box<Response>> {
        let mut agents = self.mcp.agents.lock().expect("agents");
        let mut next = agents.clone();
        let out = change(&mut next)?;
        serde_json::to_string_pretty(&next)
            .map_err(|e| e.to_string())
            .and_then(|text| write_private(&self.dir, FILE, &(text + "\n")))
            .map_err(|e| Box::new(refused(StatusCode::INTERNAL_SERVER_ERROR, e)))?;
        *agents = next;
        Ok(out)
    }

    pub(super) fn agent_public(&self, a: &Agent, now: i64) -> Value {
        json!({
            "id": a.id,
            "label": a.label,
            "created": a.created,
            "rotated": a.rotated,
            "expires": a.expires,
            "expired": a.expires.is_some_and(|at| at <= now),
            "logs": a.logs,
            "acts": a.acts,
            "link": a.link,
            "run": a.run,
            "client": a.link.as_ref().map(|link| {
                let shares = self.shares.lock().expect("shares");
                shares.iter().find(|s| s.id == *link).map(|s| s.label.clone())
            }),
            "apps": self.apps_of(a),
            "seen": self.mcp.seen.lock().expect("agents seen").get(&a.id),
        })
    }

    /// Counts one call of a key: how long it waits when it made too many.
    pub(super) fn agent_waits(&self, agent: &Agent, now: i64) -> Option<i64> {
        let most = match agent.run {
            Some(_) => super::run::PER_MINUTE,
            None => PER_MINUTE,
        };
        let mut calls = self.mcp.calls.lock().expect("agent calls");
        calls.retain(|_, (since, _)| *since + 60 > now);
        let entry = calls.entry(agent.id.clone()).or_insert((now, 0));
        entry.1 += 1;
        (entry.1 > most).then(|| (entry.0 + 60 - now).max(1))
    }

    /// The agent of a request's `Authorization`, held by its calls a minute;
    /// or the answer that turns it away. For the routes beside `/mcp`.
    pub(in crate::webpanel) fn agent_from(
        &self,
        ip: IpAddr,
        headers: &HeaderMap,
        now: i64,
    ) -> Result<Agent, Box<Response>> {
        let key = header(headers, header::AUTHORIZATION.as_str())
            .map(crate::auth::bearer_token)
            .unwrap_or("");
        let Some(agent) = self.agent_of(key, now) else {
            return Err(Box::new(no_key(self, ip, headers, key, now)));
        };
        if let Some(wait) = self.agent_waits(&agent, now) {
            return Err(Box::new(too_many(wait)));
        }
        self.mcp
            .seen
            .lock()
            .expect("agents seen")
            .insert(agent.id.clone(), now);
        Ok(agent)
    }

    pub(in crate::webpanel) fn note_agent(
        &self,
        ip: IpAddr,
        headers: &HeaderMap,
        id: &str,
        what: &str,
        now: i64,
    ) {
        {
            let mut noted = self.mcp.noted.lock().expect("agent notes");
            noted.retain(|_, at| *at + NOTE_SECS > now);
            let key = format!("{id}|{ip}|{what}");
            if noted.contains_key(&key) {
                return;
            }
            noted.insert(key, now);
        }
        self.note(ip, headers, &format!("agent:{id}"), what);
    }
}

pub(super) fn too_many(wait: i64) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, wait.to_string())],
        Json(json!({"ok": false, "code": "TOO_MANY_CALLS", "retry_after": wait, "error": "too many calls with this key: wait"})),
    )
        .into_response()
}

pub(super) fn new_key() -> Result<String, String> {
    Ok(format!("sara_{}", random_hex(32)?))
}

pub(in crate::webpanel) async fn list(State(web): State<Arc<Web>>) -> Response {
    let now = crate::status::now_unix();
    let agents = web.mcp.agents.lock().expect("agents").clone();
    let agents: Vec<Value> = agents.iter().map(|a| web.agent_public(a, now)).collect();
    Json(json!({"ok": true, "agents": agents, "path": "/mcp"})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::webpanel) struct NewAgent {
    pub(super) label: String,
    /// 0: until rotated or revoked.
    #[serde(default)]
    pub(super) days: u32,
    #[serde(default)]
    pub(super) logs: bool,
    #[serde(default)]
    pub(super) acts: Acts,
    /// For a client: the id of their link.
    #[serde(default)]
    pub(super) link: Option<String>,
    /// A key that only runs small scripts (0.4.10).
    #[serde(default)]
    pub(super) run: Option<RunKey>,
}

pub(in crate::webpanel) async fn create(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<NewAgent>,
) -> Response {
    let label = form.label.trim().to_string();
    if label.is_empty() || !label_ok(&label) || form.days > 3650 {
        return refused(
            StatusCode::BAD_REQUEST,
            "the agent's name (1 to 60 characters), and 0 to 3650 days",
        );
    }
    if let Some(link) = &form.link {
        let shares = web.shares.lock().expect("shares");
        if !shares.iter().any(|s| s.id == *link) {
            return refused(StatusCode::NOT_FOUND, "no such link");
        }
        if form.logs || form.acts != Acts::default() {
            return refused(
                StatusCode::BAD_REQUEST,
                "a client's key may do what their link allows: change it there",
            );
        }
    }
    let mut acts = form.acts;
    if let Some(run) = form.run {
        if let Err(answer) = per_hour_ok(run.per_hour) {
            return *answer;
        }
        if form.logs || form.link.is_some() {
            return refused(
                StatusCode::BAD_REQUEST,
                "a key that runs scripts does nothing else",
            );
        }
        acts = Acts::none();
    }
    let (Ok(id), Ok(key)) = (random_hex(4), new_key()) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no random source");
    };
    let now = crate::status::now_unix();
    let agent = Agent {
        id: id.clone(),
        label,
        sha256: sha256_hex(&key),
        created: now,
        rotated: None,
        expires: (form.days > 0).then(|| now + i64::from(form.days) * 86_400),
        logs: form.logs,
        acts,
        link: form.link,
        run: form.run,
    };
    let made = web.change_agents(|agents| {
        if agents.len() >= MAX_AGENTS {
            return Err(Box::new(refused(
                StatusCode::BAD_REQUEST,
                format!("at most {MAX_AGENTS} agent keys"),
            )));
        }
        agents.push(agent.clone());
        Ok(())
    });
    if let Err(answer) = made {
        return *answer;
    }
    web.note(ip, &headers, "admin", &format!("agent_new:{id}"));
    Json(json!({"ok": true, "agent": web.agent_public(&agent, now), "key": key})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::webpanel) struct AgentId {
    pub(super) id: String,
}

pub(super) fn no_agent() -> Box<Response> {
    Box::new(refused(StatusCode::NOT_FOUND, "no such agent key"))
}

/// A new key under the same name and rights: the old one stops at once.
pub(in crate::webpanel) async fn rotate(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<AgentId>,
) -> Response {
    let Ok(key) = new_key() else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no random source");
    };
    let now = crate::status::now_unix();
    let rotated = web.change_agents(|agents| {
        let agent = agents
            .iter_mut()
            .find(|a| a.id == form.id)
            .ok_or_else(no_agent)?;
        if agent.expires.is_some_and(|at| at <= now) {
            return Err(Box::new(refused(
                StatusCode::CONFLICT,
                "this key ran out: make a new one",
            )));
        }
        agent.sha256 = sha256_hex(&key);
        agent.rotated = Some(now);
        Ok(agent.clone())
    });
    match rotated {
        Ok(agent) => {
            web.note(ip, &headers, "admin", &format!("agent_rotated:{}", form.id));
            Json(json!({"ok": true, "agent": web.agent_public(&agent, now), "key": key}))
                .into_response()
        }
        Err(answer) => *answer,
    }
}

pub(in crate::webpanel) async fn revoke(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<AgentId>,
) -> Response {
    let revoked = web.change_agents(|agents| {
        let at = agents
            .iter()
            .position(|a| a.id == form.id)
            .ok_or_else(no_agent)?;
        agents.remove(at);
        Ok(())
    });
    if let Err(answer) = revoked {
        return *answer;
    }
    web.note(ip, &headers, "admin", &format!("agent_revoked:{}", form.id));
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::webpanel) struct AgentRights {
    pub(super) id: String,
    pub(super) logs: bool,
    #[serde(default)]
    pub(super) acts: Acts,
    /// Of a key that runs scripts, the one thing to change.
    #[serde(default)]
    pub(super) run: Option<RunKey>,
}

/// What a key of the owner's may do: it holds from its next call, and a
/// screen it no longer may open closes.
pub(in crate::webpanel) async fn permissions(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<AgentRights>,
) -> Response {
    let changed = web.change_agents(|agents| {
        let agent = agents
            .iter_mut()
            .find(|a| a.id == form.id)
            .ok_or_else(no_agent)?;
        if agent.link.is_some() {
            return Err(Box::new(refused(
                StatusCode::CONFLICT,
                "a client's key may do what their link allows: change it there",
            )));
        }
        match (agent.run.is_some(), form.run) {
            (true, Some(run)) => {
                per_hour_ok(run.per_hour)?;
                agent.run = Some(run);
                return Ok(agent.clone());
            }
            (false, None) => {}
            _ => {
                return Err(Box::new(refused(
                    StatusCode::CONFLICT,
                    "a key runs scripts or reads the monitor, never both: make another",
                )))
            }
        }
        agent.logs = form.logs;
        agent.acts = form.acts;
        Ok(agent.clone())
    });
    match changed {
        Ok(agent) => {
            web.screens_moved();
            let flags: Vec<&str> = [
                ("logs", form.logs),
                ("advance", form.acts.advance),
                ("rerun", form.acts.rerun),
                ("screen", form.acts.screen),
                ("print", form.acts.print),
                ("cancel", form.acts.cancel),
                ("pause", form.acts.pause),
                ("files", form.acts.files),
                ("log_link", form.acts.log_link),
                ("sandbox", form.acts.sandbox),
                ("hold", form.acts.hold),
                ("clean", form.acts.clean),
                ("beats", form.acts.beats),
                ("apps", form.acts.apps),
                ("share", form.acts.share),
            ]
            .iter()
            .filter(|(_, on)| *on)
            .map(|(name, _)| *name)
            .collect();
            let flags = match form.run {
                Some(run) => format!("run_{}_an_hour", run.per_hour),
                None => flags.join("+"),
            };
            let what = format!("agent_permissions:{}:{flags}", form.id);
            web.note(ip, &headers, "admin", &what);
            let now = crate::status::now_unix();
            Json(json!({"ok": true, "agent": web.agent_public(&agent, now)})).into_response()
        }
        Err(answer) => *answer,
    }
}

// ---------------------------------------------------------------------------
// The protocol
