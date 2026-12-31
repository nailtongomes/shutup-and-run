//! **Move** (0.4.14): a repeat to another server, to test it there or for
//! good. The copy is made paused on the other server first, and it starts
//! only once the one here is paused and its run has ended: at no moment do
//! both run. What goes wrong in between undoes it, and the worst it leaves
//! is both paused, said on the page. Kept in `moves.json`, names and ids
//! only (the request, with its secrets, passes through memory), so a monitor
//! that restarts goes on. A robot's files go too, up to 50 MiB (1.2.0,
//! `moves/files.rs`).

use super::*;
use serde::Serialize;

mod files;

const FILE: &str = "moves.json";
const TICK_SECS: u64 = 5;
/// The longest the one here is held paused for its run to end: the default
/// `max_timeout_secs` of a job.
const RUN_SECS: i64 = 6 * 3600;
/// An ended line leaves the page by itself after this.
const SHOWN_SECS: i64 = 86_400;
/// The first release that hands a repeat over and takes one paused.
const SINCE: [u64; 3] = [0, 4, 14];

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    /// The copy is there, paused; the one here is to be paused.
    Pausing,
    /// Its run has not ended.
    Waiting,
    /// Its robot's files are on their way there (1.2.0).
    Copying,
    /// The copy is to be resumed.
    Starting,
    /// The copy runs there and the one here stays paused, until the person
    /// says which one stays.
    Testing,
    /// The one here is to be removed.
    Removing,
    /// The copy is to be removed, and the one here resumed.
    Undoing,
    Done,
    /// Undone, because of `why`.
    Failed,
    /// Undone, because the person asked.
    Back,
}

impl Phase {
    fn active(self) -> bool {
        !matches!(
            self,
            Phase::Testing | Phase::Done | Phase::Failed | Phase::Back
        )
    }
    fn ended(self) -> bool {
        matches!(self, Phase::Done | Phase::Failed | Phase::Back)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Move {
    name: String,
    from: String,
    /// `Server::identity`: another machine under that name is not touched.
    from_binding: String,
    repeat: String,
    to: String,
    to_binding: String,
    copy: String,
    test: bool,
    /// Its run is cancelled instead of waited for.
    cancel: bool,
    /// The revision it was read at: an edit since undoes the move.
    revision: i64,
    /// The person had paused it: the copy stays paused, and so does it.
    was_paused: bool,
    paused_until: Option<i64>,
    phase: Phase,
    since: i64,
    why: Option<String>,
    /// A server that does not answer, since; it is asked again until it does.
    trouble_since: Option<i64>,
    trouble: Option<String>,
    /// The robot whose files go with it (1.2.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    robot: Option<String>,
    /// The folder there had nothing, so what is in it is this move's:
    /// undone, it is taken away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sent_files: bool,
    /// Links and odd names that stay behind.
    #[serde(default, skip_serializing_if = "is_zero")]
    left_behind: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

pub(super) fn read(dir: &Path) -> Vec<Move> {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// What one look at a move found.
enum Found {
    Nothing,
    To(Phase, Option<&'static str>),
    /// The one here is paused, now at this revision.
    Paused(i64),
    /// The robot's folder there has nothing: files may go.
    Clear,
    Trouble(String),
}

impl Monitor {
    pub(super) fn moves_view(&self) -> Value {
        let moves = self.moves.lock().expect("moves");
        moves
            .iter()
            .map(|m| {
                json!({
                    "name": m.name, "from": m.from, "repeat": m.repeat, "to": m.to, "copy": m.copy,
                    "test": m.test, "phase": m.phase, "since": m.since, "why": m.why,
                    "was_paused": m.was_paused, "trouble_since": m.trouble_since, "trouble": m.trouble,
                    "files": m.robot.is_some(), "left_behind": m.left_behind,
                })
            })
            .collect()
    }

    /// Whether a move that goes on has this repeat, or a test has it paused:
    /// it is the person's to start again, on the page.
    pub(crate) fn move_holds(&self, server: &str, id: &str) -> bool {
        let moves = self.moves.lock().expect("moves");
        moves.iter().any(|m| {
            !m.phase.ended()
                && ((m.from == server && m.repeat == id)
                    || (m.to == server && m.copy == id && m.phase != Phase::Testing))
        })
    }

    /// Whether this is the paused one of a pair: a client whose link shows
    /// every server sees its repeat once.
    pub(crate) fn move_hides(&self, server: &str, id: &str) -> bool {
        let moves = self.moves.lock().expect("moves");
        moves.iter().any(|m| match m.phase {
            Phase::Pausing | Phase::Waiting | Phase::Copying | Phase::Starting | Phase::Undoing => {
                m.to == server && m.copy == id
            }
            Phase::Testing | Phase::Removing => m.from == server && m.repeat == id,
            _ => false,
        })
    }

    fn moves_change<T>(&self, change: impl FnOnce(&mut Vec<Move>) -> T) -> T {
        let mut moves = self.moves.lock().expect("moves");
        let out = change(&mut moves);
        let text = serde_json::to_string(&*moves).expect("moves") + "\n";
        if let Err(e) = write_private(&self.dir, FILE, &text) {
            tracing::warn!("{e}");
        }
        out
    }

    pub async fn run_moves(self: Arc<Self>) {
        loop {
            self.moves_tick(crate::status::now_unix()).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(TICK_SECS)) => {}
                _ = self.moves_wake.notified() => {}
            }
        }
    }

    /// One look at each move that goes on. A step that needs nothing from
    /// time (paused, with no run: start it) does not wait for the next look.
    pub(super) async fn moves_tick(&self, now: i64) {
        self.moves_tidy(now);
        let all = self.moves.lock().expect("moves").clone();
        for first in all.into_iter().filter(|m| m.phase.active()) {
            let mut step = first;
            while step.phase.active() {
                let found = self.move_look(&step, now).await;
                match self.move_apply(&step, found, now) {
                    Some(next) => step = next,
                    None => break,
                }
            }
        }
    }

    /// The lines that say nothing anymore: ended a day ago, or a test the
    /// person settled by hand on either server.
    fn moves_tidy(&self, now: i64) {
        // Whether the last reading, made after `since`, lists that repeat,
        // and paused; `None` when it cannot tell.
        let listed = |server: &str, id: &str, since: i64| -> Option<Option<bool>> {
            let r = self.last_reading(server)?;
            if !r.answers || r.ok_at? <= since {
                return None;
            }
            if r.health.as_ref()?["repeats"] == 0 {
                return Some(None);
            }
            let rows = r.repeats.as_ref()?["repeats"].as_array()?.clone();
            Some(
                rows.iter()
                    .find(|row| row["id"] == id)
                    .map(|row| row["state"] == "paused"),
            )
        };
        let gone = |m: &Move| match m.phase {
            Phase::Testing => {
                listed(&m.from, &m.repeat, m.since).is_some_and(|here| here != Some(true))
                    || listed(&m.to, &m.copy, m.since).is_some_and(|there| there.is_none())
            }
            phase => phase.ended() && now - m.since > SHOWN_SECS,
        };
        let over: Vec<String> = {
            let moves = self.moves.lock().expect("moves").clone();
            moves
                .iter()
                .filter(|m| gone(m))
                .map(|m| m.copy.clone())
                .collect()
        };
        if !over.is_empty() {
            self.moves_change(|moves| moves.retain(|m| !over.contains(&m.copy)));
        }
    }

    fn same_machine(&self, name: &str, binding: &str) -> bool {
        self.server(name).is_some_and(|s| s.identity() == binding)
    }

    /// `POST .../manage` with one change of a pause, at that revision.
    async fn set_paused(
        &self,
        server: &str,
        id: &str,
        revision: i64,
        edit: Value,
    ) -> Result<bool, String> {
        let mut body = edit;
        body["revision"] = json!(revision);
        let path = format!("/v1/repeats/{id}/manage");
        match self
            .call_json(server, reqwest::Method::POST, &path, Some(body))
            .await?
        {
            (200, _) => Ok(true),
            // Changed at the same moment: read again at the next look.
            (409, _) => Ok(false),
            (status, _) => Err(format!("HTTP {status}")),
        }
    }

    /// The repeat as its server lists it; `None` when it is not there.
    async fn repeat_now(&self, server: &str, id: &str) -> Result<Option<Value>, String> {
        match self.get_json(server, &format!("/v1/repeats/{id}")).await? {
            (200, row) if row["id"] == id => Ok(Some(row)),
            (404, _) => Ok(None),
            (status, _) => Err(format!("HTTP {status}")),
        }
    }

    async fn remove_repeat(&self, server: &str, id: &str) -> Result<(), String> {
        let path = format!("/v1/repeats/{id}");
        match self
            .call_json(server, reqwest::Method::DELETE, &path, None)
            .await?
        {
            (200 | 404, _) => Ok(()),
            (status, _) => Err(format!("HTTP {status}")),
        }
    }

    async fn move_look(&self, m: &Move, now: i64) -> Found {
        if !self.same_machine(&m.from, &m.from_binding) || !self.same_machine(&m.to, &m.to_binding)
        {
            return Found::To(Phase::Failed, Some("TARGET_CHANGED"));
        }
        let looked = match m.phase {
            Phase::Pausing | Phase::Waiting => self.look_here(m, now).await,
            Phase::Copying => self.look_copying(m, now).await,
            Phase::Starting => self.look_there(m, now).await,
            Phase::Removing => self.look_removing(m).await,
            Phase::Undoing => self.look_undoing(m).await,
            _ => Ok(Found::Nothing),
        };
        looked.unwrap_or_else(Found::Trouble)
    }

    /// The one here: paused, then with no run.
    async fn look_here(&self, m: &Move, now: i64) -> Result<Found, String> {
        let undo = |why| Ok(Found::To(Phase::Undoing, Some(why)));
        let Some(row) = self.repeat_now(&m.from, &m.repeat).await? else {
            return undo("GONE");
        };
        let revision = row["revision"].as_i64().unwrap_or(-1);
        let paused = row["state"] == "paused";
        if m.phase == Phase::Pausing {
            return match (paused, revision - m.revision) {
                (true, 0) => Ok(Found::To(Phase::Waiting, None)),
                // Paused by an ask whose answer did not arrive.
                (true, 1) if !m.was_paused => Ok(Found::Paused(revision)),
                (false, 0) => {
                    let edit = json!({"paused": true});
                    let done = self.set_paused(&m.from, &m.repeat, revision, edit).await?;
                    Ok(if done {
                        Found::Paused(revision + 1)
                    } else {
                        Found::Nothing
                    })
                }
                _ => undo("EDITED"),
            };
        }
        if !paused {
            return undo("RESUMED");
        }
        if revision != m.revision {
            return undo("EDITED");
        }
        if row["active"] != true {
            let next = match m.robot {
                Some(_) => Phase::Copying,
                None => Phase::Starting,
            };
            return Ok(Found::To(next, None));
        }
        if now - m.since > RUN_SECS {
            return undo("NOT_ENDED");
        }
        if let Some(job) = row["job"].as_str().filter(|_| m.cancel) {
            let path = format!("/v1/jobs/{job}");
            self.call_json(&m.from, reqwest::Method::DELETE, &path, None)
                .await?;
        }
        Ok(Found::Nothing)
    }

    /// The copy: resumed, unless the one here was paused by the person.
    async fn look_there(&self, m: &Move, now: i64) -> Result<Found, String> {
        // Resumed by somebody while the other server did not answer: the
        // copy must not start. A server that does not answer kept its pause.
        if let Ok(here) = self.repeat_now(&m.from, &m.repeat).await {
            match here {
                None => return Ok(Found::To(Phase::Undoing, Some("GONE"))),
                Some(row) if row["state"] != "paused" => {
                    return Ok(Found::To(Phase::Undoing, Some("RESUMED")))
                }
                Some(_) => {}
            }
        }
        let next = if m.test {
            Phase::Testing
        } else {
            Phase::Removing
        };
        let Some(row) = self.repeat_now(&m.to, &m.copy).await? else {
            return Ok(Found::To(Phase::Undoing, Some("COPY_GONE")));
        };
        let until = m.paused_until.filter(|at| *at > now);
        let edit = match (row["state"] == "paused", m.was_paused, until) {
            (false, _, _) => return Ok(Found::To(next, None)),
            // Paused with no end by the person: the copy is already so.
            (true, true, None) if m.paused_until.is_none() => return Ok(Found::To(next, None)),
            (true, true, Some(at)) if row["paused_until"] == at => {
                return Ok(Found::To(next, None))
            }
            (true, true, Some(at)) => json!({"paused": true, "until": at}),
            (true, _, _) => json!({"paused": false}),
        };
        let revision = row["revision"].as_i64().unwrap_or(-1);
        let done = self.set_paused(&m.to, &m.copy, revision, edit).await?;
        Ok(if done {
            Found::To(next, None)
        } else {
            Found::Nothing
        })
    }

    async fn look_removing(&self, m: &Move) -> Result<Found, String> {
        match self.repeat_now(&m.from, &m.repeat).await? {
            None => {
                self.sent_follows(m);
                return Ok(Found::To(Phase::Done, None));
            }
            // Somebody resumed it: theirs to decide, both are said to run.
            Some(row) if row["state"] != "paused" => {
                return Ok(Found::To(Phase::Failed, Some("BOTH")))
            }
            Some(_) => {}
        }
        self.remove_repeat(&m.from, &m.repeat).await?;
        self.sent_follows(m);
        Ok(Found::To(Phase::Done, None))
    }

    /// **Reuse** and **Make again** find what this monitor pushed on the new
    /// server too, with its Values by name.
    fn sent_follows(&self, m: &Move) {
        if let Some(mut sent) = self.sent_with(&m.from, &m.repeat) {
            sent.server.clone_from(&m.to);
            sent.ids = vec![m.copy.clone()];
            self.note_sent(sent);
        }
    }

    /// The copy first, so that the one here never runs beside it.
    async fn look_undoing(&self, m: &Move) -> Result<Found, String> {
        let end = if m.why.is_some() {
            Phase::Failed
        } else {
            Phase::Back
        };
        self.remove_repeat(&m.to, &m.copy).await?;
        self.take_back_files(m).await?;
        if m.was_paused {
            return Ok(Found::To(end, None));
        }
        if let Some(row) = self.repeat_now(&m.from, &m.repeat).await? {
            if row["state"] == "paused" {
                let revision = row["revision"].as_i64().unwrap_or(-1);
                let edit = json!({"paused": false});
                if !self.set_paused(&m.from, &m.repeat, revision, edit).await? {
                    return Ok(Found::Nothing);
                }
            }
        }
        Ok(Found::To(end, None))
    }

    /// The move as it is now when it goes on at once, else `None`.
    fn move_apply(&self, step: &Move, found: Found, now: i64) -> Option<Move> {
        if matches!(found, Found::Nothing) && step.trouble_since.is_none() {
            return None;
        }
        let mut read_again = false;
        let next = self.moves_change(|moves| {
            // Changed by the person while this look was on its way: the next
            // one goes by what they asked.
            let m = moves
                .iter_mut()
                .find(|m| m.copy == step.copy && m.phase == step.phase)?;
            let mut to = |m: &mut Move, phase: Phase| {
                m.phase = phase;
                m.since = now;
                m.trouble_since = None;
                m.trouble = None;
                read_again = true;
            };
            match found {
                Found::Nothing => {
                    m.trouble_since = None;
                    m.trouble = None;
                    None
                }
                Found::Paused(revision) => {
                    m.revision = revision;
                    to(m, Phase::Waiting);
                    Some(m.clone())
                }
                Found::Clear => {
                    m.sent_files = true;
                    Some(m.clone())
                }
                Found::To(phase, why) => {
                    if let Some(why) = why {
                        tracing::info!(repeat = %m.repeat, from = %m.from, to = %m.to, why, "move");
                        m.why = Some(why.into());
                    }
                    to(m, phase);
                    Some(m.clone())
                }
                Found::Trouble(why) => {
                    m.trouble_since.get_or_insert(now);
                    m.trouble = Some(why.chars().take(200).collect());
                    None
                }
            }
        });
        if read_again {
            self.wake.notify_one();
        }
        next
    }
}

/// Not started, and why: the page has the words of each `why`.
fn no(status: StatusCode, why: &str, detail: impl Into<String>) -> Response {
    let detail = detail.into();
    let error = if detail.is_empty() {
        format!("not moved: {why}")
    } else {
        detail
    };
    (
        status,
        Json(json!({"ok": false, "why": why, "error": error})),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MoveForm {
    name: String,
    id: String,
    binding: String,
    to: String,
    to_binding: String,
    test: bool,
    #[serde(default)]
    cancel: bool,
}

/// `POST /api/repeats/move`: the copy is made, paused, on the other server.
/// Nothing here is touched until that server said yes; the rest is
/// `moves_tick`'s.
pub(super) async fn start(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<MoveForm>,
) -> Response {
    let conflict = StatusCode::CONFLICT;
    if !job_id_ok(&form.id) {
        return refused(StatusCode::BAD_REQUEST, "not a repeat id");
    }
    let (Some(from), Some(to)) = (monitor.server(&form.name), monitor.server(&form.to)) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if from.identity() != form.binding || to.identity() != form.to_binding {
        return no(conflict, "TARGET_CHANGED", "");
    }
    if from.identity() == to.identity() {
        return no(conflict, "SAME", "");
    }
    for server in [&from, &to] {
        if let Some(answer) = monitor.stopped(&server.name) {
            return answer;
        }
    }
    let health = |name: &str| {
        monitor
            .last_reading(name)
            .and_then(|r| r.health)
            .unwrap_or_default()
    };
    let (here, there) = (health(&from.name), health(&to.name));
    for (server, health) in [(&from, &here), (&to, &there)] {
        let version = health["version"].as_str().and_then(version_of);
        if version.is_none_or(|v| v < SINCE.to_vec()) || health["machine"]["profile"] != "server" {
            return no(conflict, "OLD", server.name.clone());
        }
    }
    if monitor.moves.lock().expect("moves").iter().any(|m| {
        !m.phase.ended()
            && ((m.from == from.name && m.repeat == form.id)
                || (m.to == from.name && m.copy == form.id))
    }) {
        return no(conflict, "BUSY", "");
    }
    let path = format!("/v1/repeats/{}/request", form.id);
    let whole = match monitor.get_json(&from.name, &path).await {
        Ok((200, whole)) if whole["request"].is_object() && whole["revision"].is_i64() => whole,
        Ok((404, _)) => return no(conflict, "GONE", ""),
        Ok((status, _)) => return no(StatusCode::BAD_GATEWAY, "HERE", format!("HTTP {status}")),
        Err(e) => return no(StatusCode::BAD_GATEWAY, "HERE", e),
    };
    let mut request = whole["request"].clone();
    let image = request["image"].as_str().unwrap_or_default().to_string();
    let windows = |health: &Value| health["machine"]["os"] == "windows";
    // The light image is the one a server of either system runs.
    if windows(&here) != windows(&there) && !crate::quick::is(&image) {
        return no(conflict, "OTHER_SYSTEM", "");
    }
    // A robot with files goes with them, or not at all (1.2.0).
    let (robot, left_behind) = match request["files"] == true {
        false => (None, 0),
        true => match files::before(&monitor, &form, &request, &there).await {
            Ok((robot, left)) => (Some(robot), left),
            Err(answer) => return *answer,
        },
    };
    request["paused"] = json!(true);
    let sent = monitor
        .call_json(
            &to.name,
            reqwest::Method::POST,
            "/v1/jobs",
            Some(request.take()),
        )
        .await;
    let copy = match sent {
        Ok((201, row)) if row["id"].as_str().is_some_and(job_id_ok) => {
            row["id"].as_str().unwrap_or_default().to_string()
        }
        // Its `job_key` is taken there: the server answers with the one it
        // has, and made nothing.
        Ok((200, _)) => return no(conflict, "NAME_TAKEN", ""),
        Ok((status, body)) if status >= 400 => {
            let why = match body["reason"].as_str() {
                Some("image_not_present") => "NO_IMAGE",
                Some("not_allowlisted") => "NOT_ALLOWED",
                Some("repeats_full") => "FULL",
                _ => "REFUSED",
            };
            let error = body["error"].as_str().unwrap_or_default();
            let said: String = error.chars().take(200).collect();
            return no(conflict, why, said);
        }
        // Perhaps made there, and if so paused: nothing runs twice.
        Ok((status, _)) => return no(StatusCode::BAD_GATEWAY, "UNKNOWN", format!("HTTP {status}")),
        Err(e) => return no(StatusCode::BAD_GATEWAY, "UNKNOWN", e),
    };
    let named = monitor
        .last_reading(&from.name)
        .and_then(|r| r.repeats)
        .and_then(|r| {
            let row = r["repeats"]
                .as_array()?
                .iter()
                .find(|row| row["id"] == form.id)?
                .clone();
            let text = |key: &str| row[key].as_str().filter(|t| !t.is_empty());
            Some(text("label").or(text("job_key"))?.to_string())
        });
    let now = crate::status::now_unix();
    let was_paused = whole["paused"] == true;
    monitor.moves_change(|moves| {
        moves.retain(|m| !(m.phase.ended() && m.from == from.name && m.repeat == form.id));
        moves.push(Move {
            name: named.unwrap_or(image),
            from_binding: from.identity(),
            from: from.name,
            repeat: form.id,
            to_binding: to.identity(),
            to: to.name,
            copy,
            test: form.test,
            cancel: form.cancel,
            revision: whole["revision"].as_i64().unwrap_or_default(),
            was_paused,
            paused_until: whole["paused_until"].as_i64().filter(|_| was_paused),
            phase: Phase::Pausing,
            since: now,
            why: None,
            trouble_since: None,
            trouble: None,
            robot,
            sent_files: false,
            left_behind,
        });
    });
    monitor.moves_wake.notify_one();
    Json(json!({"ok": true, "moves": monitor.moves_view()})).into_response()
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Act {
    /// The copy is removed and the one here resumed.
    Back,
    /// A test ends well: the one here is removed.
    Keep,
    /// The line of one that ended leaves the page.
    Close,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActForm {
    name: String,
    /// The repeat's id on the server it came from.
    id: String,
    act: Act,
}

/// `POST /api/repeats/move/act`: what the person decided of a move.
pub(super) async fn act(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ActForm>,
) -> Response {
    let now = crate::status::now_unix();
    let done = monitor.moves_change(|moves| {
        let Some(at) = moves
            .iter()
            .position(|m| m.from == form.name && m.repeat == form.id)
        else {
            return false;
        };
        let m = &mut moves[at];
        let next = match (form.act, m.phase) {
            (
                Act::Back,
                Phase::Pausing | Phase::Waiting | Phase::Copying | Phase::Starting | Phase::Testing,
            ) => Phase::Undoing,
            (Act::Keep, Phase::Testing) => Phase::Removing,
            (Act::Close, phase) if phase.ended() => {
                moves.remove(at);
                return true;
            }
            _ => return false,
        };
        m.phase = next;
        m.since = now;
        true
    });
    if !done {
        return no(StatusCode::CONFLICT, "CHANGED", "");
    }
    monitor.moves_wake.notify_one();
    Json(json!({"ok": true, "moves": monitor.moves_view()})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{prepared, server_harness, Harness, WORKER};
    use crate::monitor::tests::{answer, local, temp_dir};
    use axum::Router;

    /// Two servers with the whole router of each, and a monitor over them.
    struct Fleet {
        dir: PathBuf,
        monitor: Arc<Monitor>,
        app: Router,
        a: Harness,
        b: Harness,
    }

    async fn fleet(name: &str, slots: usize) -> Fleet {
        fleet_with(name, slots, "").await
    }

    /// `extra` goes in both servers' config, `DIR` as a folder of each.
    async fn fleet_with(name: &str, slots: usize, extra: &str) -> Fleet {
        let dir = temp_dir(name);
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let config = |of: &str| extra.replace("DIR", &dir.join(of).display().to_string());
        let (a, b) = (
            server_harness(slots, &config("a")),
            server_harness(slots, &config("b")),
        );
        for (name, h) in [("vm-1", &a), ("vm-2", &b)] {
            prepared(&h.app, WORKER).await;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let served = h.app.clone();
            tokio::spawn(async move { axum::serve(listener, served).await });
            let add = json!({"name": name, "url": url, "token": "test-token-value-ok"});
            let (status, said) = answer(&app, local("POST", "/api/servers", Some(add))).await;
            assert_eq!(status, StatusCode::OK, "{said}");
        }
        monitor.poll_all().await;
        Fleet {
            dir,
            monitor,
            app,
            a,
            b,
        }
    }

    const SECRET: &str = "fake-secret-value";

    impl Fleet {
        /// A repeat on `vm-1`: its id.
        async fn repeat(&self, plan: Value) -> String {
            let body = json!({"image": WORKER, "job_key": "acme_daily", "command": ["run", SECRET],
                "env": {"PASSWORD": SECRET, "COMPUTERNAME": "Robot 1"}, "memory": "50m",
                "callback_url": "https://example.com/hook?key=fake", "metadata": {"client": "Acme"},
                "repeat": plan});
            let post = reqwest::Method::POST;
            let made = self
                .monitor
                .call_json("vm-1", post, "/v1/jobs", Some(body))
                .await
                .unwrap()
                .1;
            self.a.launcher.settled().await;
            self.monitor.poll_all().await;
            let id = made["repeat_id"].as_str().or(made["id"].as_str());
            id.unwrap().to_string()
        }
        async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
            let (status, said) = answer(&self.app, local("POST", path, Some(body))).await;
            assert!(!said.to_string().contains("fake"), "{said}");
            (status, said)
        }
        async fn go(&self, id: &str, test: bool, cancel: bool) -> (StatusCode, Value) {
            let of = |name: &str| self.monitor.server(name).unwrap().identity();
            self.post(
                "/api/repeats/move",
                json!({"name": "vm-1", "id": id, "binding": of("vm-1"), "to": "vm-2",
                    "to_binding": of("vm-2"), "test": test, "cancel": cancel}),
            )
            .await
        }
        async fn act(&self, id: &str, act: &str) -> StatusCode {
            let body = json!({"name": "vm-1", "id": id, "act": act});
            self.post("/api/repeats/move/act", body).await.0
        }
        async fn tick(&self) -> String {
            self.monitor.moves_tick(crate::status::now_unix()).await;
            self.phase()
        }
        fn phase(&self) -> String {
            let view = self.monitor.moves_view();
            view[0]["phase"].as_str().unwrap_or("none").to_string()
        }
        fn why(&self) -> Value {
            self.monitor.moves_view()[0]["why"].clone()
        }
        /// The only repeat of a server: its state and its row.
        fn only(h: &Harness) -> Option<crate::store::RepeatRow> {
            let mut rows = h.launcher.store().repeats().unwrap();
            assert!(rows.len() <= 1);
            rows.pop()
        }
        fn paused(h: &Harness) -> bool {
            Self::only(h).unwrap().paused_until > 1_700_000_000
        }
        /// Runs that have not ended, on both.
        async fn running(&self) -> [usize; 2] {
            for h in [&self.a, &self.b] {
                crate::repeat::pass(&h.launcher).await;
                h.launcher.settled().await;
            }
            [
                self.a.launcher.unfinished().await.unwrap().len(),
                self.b.launcher.unfinished().await.unwrap().len(),
            ]
        }
        async fn end_run(&self) {
            let running = self.a.launcher.unfinished().await.unwrap();
            let id = &running[0].0.job.id;
            self.a.mock.stop(id, 0).await;
            self.a.launcher.job(id, false).await.unwrap();
        }
    }

    impl Drop for Fleet {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[tokio::test]
    async fn a_repeat_moves_whole_once_its_run_ended_and_never_runs_twice() {
        let f = fleet("move-whole", 2).await;
        let id = f.repeat(json!({"after_secs": 60})).await;
        let before = Fleet::only(&f.a).unwrap();
        assert_eq!(f.running().await, [1, 0]);
        let pushed = json!({"env": {"PASSWORD": "{{kv.PORTAL}}"}});
        f.monitor
            .note_sent_for_test("vm-1", &[&id], 1, pushed.clone());
        let (status, said) = f.go(&id, false, false).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_eq!(said["moves"][0]["name"], "Robot 1");
        assert!(Fleet::paused(&f.b), "the copy is made paused");
        assert_eq!(f.running().await, [1, 0]);
        assert_eq!(f.tick().await, "waiting");
        assert!(Fleet::paused(&f.a));
        // A monitor that restarts goes on, and its file has no secret.
        let file = std::fs::read_to_string(f.dir.join(FILE)).unwrap();
        assert!(!file.contains(SECRET) && !file.contains("example.com"));
        assert_eq!(read(&f.dir).len(), 1);
        assert_eq!(f.tick().await, "waiting");
        assert_eq!(f.running().await, [1, 0], "the run goes to its end");
        f.end_run().await;
        assert_eq!(f.tick().await, "done");
        assert!(Fleet::only(&f.a).is_none());
        assert_eq!(f.running().await, [0, 1]);
        // As it was: the request, the plan and the key.
        let after = Fleet::only(&f.b).unwrap();
        let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        assert_eq!(read(&after.request), read(&before.request));
        assert_eq!(read(&after.plan), read(&before.plan));
        assert_eq!(after.job_key.as_deref(), Some("acme_daily"));
        let reuse = f.monitor.sent_as(Some("vm-2"), &after.id).unwrap();
        assert_eq!(reuse.request, pushed, "Reuse finds it on the new server");
        let spec = f.b.mock.specs().await.pop().unwrap();
        assert!(spec.env.contains(&format!("PASSWORD={SECRET}")));
        assert_eq!(f.act(&id, "keep").await, StatusCode::CONFLICT);
        assert_eq!(f.act(&id, "close").await, StatusCode::OK);
        assert_eq!(f.phase(), "none");
    }

    #[tokio::test]
    async fn a_test_there_comes_back_or_stays() {
        let f = fleet("move-test", 2).await;
        let id = f.repeat(json!({"cron": "0 3 * * *"})).await;
        for stays in [false, true] {
            assert_eq!(f.go(&id, true, false).await.0, StatusCode::OK);
            assert_eq!(f.go(&id, true, false).await.1["why"], "BUSY");
            assert_eq!(f.tick().await, "testing");
            assert!(Fleet::paused(&f.a) && !Fleet::paused(&f.b));
            let copy = Fleet::only(&f.b).unwrap().id;
            let (m, hides) = (&f.monitor, ("vm-1", "vm-2"));
            assert!(m.move_hides(hides.0, &id) && !m.move_hides(hides.1, &copy));
            assert!(m.move_holds("vm-1", &id) && !m.move_holds("vm-2", &copy));
            assert_eq!(f.act(&id, "close").await, StatusCode::CONFLICT);
            let act = if stays { "keep" } else { "back" };
            assert_eq!(f.act(&id, act).await, StatusCode::OK);
            if stays {
                assert_eq!(f.tick().await, "done");
                assert!(Fleet::only(&f.a).is_none());
                assert!(!Fleet::paused(&f.b));
            } else {
                assert_eq!(f.tick().await, "back");
                assert!(Fleet::only(&f.b).is_none());
                assert!(!Fleet::paused(&f.a));
            }
        }
    }

    #[tokio::test]
    async fn a_refusal_there_changes_nothing_here() {
        let f = fleet("move-refused", 1).await;
        let id = f.repeat(json!({"cron": "0 3 * * *"})).await;
        let before = Fleet::only(&f.a).unwrap();
        // The image is not there.
        f.b.launcher.settled().await;
        f.b.clock.set(1_700_000_000 + 60 * 86_400);
        let clean = Some(json!({}));
        let post = reqwest::Method::POST;
        let cleaned = f
            .monitor
            .call_json("vm-2", post.clone(), "/v1/maintenance/cleanup", clean)
            .await;
        assert_eq!(cleaned.unwrap().0, 200);
        assert_eq!(f.b.mock.removed_images().await, [WORKER]);
        assert_eq!(f.go(&id, false, false).await.1["why"], "NO_IMAGE");
        prepared(&f.b.app, WORKER).await;
        // Its name is taken there.
        let same =
            json!({"image": WORKER, "job_key": "acme_daily", "repeat": {"cron": "0 4 * * *"}});
        let made = f
            .monitor
            .call_json("vm-2", post, "/v1/jobs", Some(same))
            .await;
        assert_eq!(made.unwrap().0, 201);
        assert_eq!(f.go(&id, false, false).await.1["why"], "NAME_TAKEN");
        assert_eq!(Fleet::only(&f.a).unwrap(), before);
        assert_eq!(f.phase(), "none");
    }

    #[tokio::test]
    async fn what_a_person_did_meanwhile_undoes_the_move() {
        let f = fleet("move-undone", 2).await;
        let id = f.repeat(json!({"after_secs": 60})).await;
        let manage = format!("/v1/repeats/{id}/manage");
        for (edit, why) in [
            (json!({"revision": 1, "paused": false}), "RESUMED"),
            (
                json!({"revision": 3, "metadata": {"client": "Beta"}}),
                "EDITED",
            ),
        ] {
            assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
            assert_eq!(f.tick().await, "waiting");
            let post = reqwest::Method::POST;
            let done = f.monitor.call_json("vm-1", post, &manage, Some(edit)).await;
            assert_eq!(done.unwrap().0, 200);
            assert_eq!(f.tick().await, "failed");
            assert_eq!(f.why(), why);
            assert!(Fleet::only(&f.b).is_none());
            assert!(!Fleet::paused(&f.a), "it goes on here");
        }
        // The person gives up, with its run going on.
        assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
        assert_eq!(f.tick().await, "waiting");
        assert_eq!(f.act(&id, "back").await, StatusCode::OK);
        assert_eq!(f.tick().await, "back");
        assert!(Fleet::only(&f.b).is_none() && !Fleet::paused(&f.a));
        assert_eq!(f.running().await, [1, 0]);
        // Its run cancelled instead of waited for.
        assert_eq!(f.go(&id, true, true).await.0, StatusCode::OK);
        for _ in 0..50 {
            if f.tick().await == "testing" {
                break;
            }
            let _ = f.a.launcher.reap_once().await;
        }
        assert_eq!(f.phase(), "testing");
        assert_eq!(f.running().await, [0, 1]);
    }

    #[tokio::test]
    async fn one_the_person_had_paused_stays_paused_there() {
        let f = fleet("move-paused", 2).await;
        let id = f.repeat(json!({"cron": "0 3 * * *"})).await;
        // The servers' clock is the past: an end after the monitor's now.
        let until = crate::status::now_unix() + 86_400;
        let edit = json!({"revision": 0, "paused": true, "until": until});
        let path = format!("/v1/repeats/{id}/manage");
        let post = reqwest::Method::POST;
        let paused = f.monitor.call_json("vm-1", post, &path, Some(edit)).await;
        assert_eq!(paused.unwrap().0, 200);
        assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
        assert_eq!(f.tick().await, "done");
        assert!(Fleet::only(&f.a).is_none());
        assert_eq!(Fleet::only(&f.b).unwrap().paused_until, until);
    }

    /// The other server stops answering: nothing runs twice, the person may
    /// still give up, and what cannot be asked now is asked again.
    #[tokio::test]
    async fn a_server_that_does_not_answer_is_asked_again() {
        let f = fleet("move-trouble", 2).await;
        let id = f.repeat(json!({"cron": "0 3 * * *"})).await;
        assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
        let good = f.monitor.server("vm-2").unwrap();
        let elsewhere = |url: &str| {
            let mut book = f.monitor.book.lock().unwrap();
            let s = book.servers.iter_mut().find(|s| s.name == "vm-2").unwrap();
            s.url = url.to_string();
            let binding = s.identity();
            drop(book);
            f.monitor.moves.lock().unwrap()[0].to_binding = binding;
            f.monitor.forget_reader("vm-2");
        };
        elsewhere("http://127.0.0.1:9");
        assert_eq!(f.tick().await, "starting");
        assert!(!f.monitor.moves_view()[0]["trouble_since"].is_null());
        assert!(Fleet::paused(&f.a) && Fleet::paused(&f.b));
        assert_eq!(f.act(&id, "back").await, StatusCode::OK);
        assert_eq!(f.tick().await, "undoing");
        assert!(Fleet::paused(&f.a), "not before the copy is gone");
        elsewhere(&good.url);
        assert_eq!(f.tick().await, "back");
        assert!(Fleet::only(&f.b).is_none() && !Fleet::paused(&f.a));
        // Another machine under that name: nothing is asked of it.
        assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
        f.monitor.moves.lock().unwrap()[0].to_binding = "other".into();
        assert_eq!(f.tick().await, "failed");
        assert_eq!(f.why(), "TARGET_CHANGED");
    }

    const FILES: &str = "robot_files = true\nrobot_files_dir = 'DIR'";

    /// A repeat of `Robot 1` that keeps files on `vm-1`, and what it has.
    async fn with_files(f: &Fleet) -> (String, PathBuf, PathBuf) {
        for h in [&f.a, &f.b] {
            h.launcher.watch_files(true).await;
        }
        let body = json!({"image": WORKER, "job_key": "acme_daily", "files": true,
            "env": {"COMPUTERNAME": "Robot 1", "PASSWORD": SECRET}, "repeat": {"after_secs": 60}});
        let post = reqwest::Method::POST;
        let made = f.monitor.call_json("vm-1", post, "/v1/jobs", Some(body));
        let made = made.await.unwrap().1;
        assert_eq!(f.running().await, [1, 0]);
        f.monitor.poll_all().await;
        let of = |server: &str| f.dir.join(server).join("robots/Robot 1");
        let here = of("a");
        std::fs::create_dir_all(here.join("keep/março")).unwrap();
        std::fs::write(here.join("checkpoint"), "41").unwrap();
        std::fs::write(here.join("keep/março/a b&c.csv"), vec![7u8; 300_000]).unwrap();
        std::fs::write(here.join("keep/empty"), "").unwrap();
        let id = made["repeat_id"].as_str().or(made["id"].as_str());
        (id.unwrap().to_string(), here, of("b"))
    }

    #[tokio::test]
    async fn a_robots_files_go_with_its_repeat_before_it_starts_there() {
        let f = fleet_with("move-files", 2, FILES).await;
        let (id, here, there) = with_files(&f).await;
        #[cfg(unix)]
        std::os::unix::fs::symlink("checkpoint", here.join("lock")).unwrap();
        assert_eq!(f.go(&id, true, false).await.1["why"], "FILES_TEST");
        // Files of that robot are there already: a person looks first.
        std::fs::create_dir_all(&there).unwrap();
        std::fs::write(there.join("old"), "1").unwrap();
        assert_eq!(f.go(&id, false, false).await.1["why"], "FILES_THERE");
        std::fs::remove_file(there.join("old")).unwrap();
        let (status, said) = f.go(&id, false, false).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_eq!(said["moves"][0]["files"], true);
        assert_eq!(said["moves"][0]["left_behind"], u64::from(cfg!(unix)));
        assert_eq!(f.tick().await, "waiting");
        // What its last run writes goes too.
        std::fs::write(here.join("checkpoint"), "42").unwrap();
        assert!(!there.join("checkpoint").exists(), "not while it runs");
        f.end_run().await;
        assert_eq!(f.tick().await, "done", "{}", f.monitor.moves_view());
        assert!(Fleet::only(&f.a).is_none());
        let read = |path: &str| std::fs::read(there.join(path)).unwrap();
        assert_eq!(read("checkpoint"), b"42");
        assert_eq!(read("keep/março/a b&c.csv"), vec![7u8; 300_000]);
        assert_eq!(read("keep/empty"), b"");
        assert!(std::fs::symlink_metadata(there.join("lock")).is_err());
        assert!(here.join("checkpoint").exists(), "those here stay");
        assert_eq!(f.running().await, [0, 1]);
        assert!(!f.monitor.moves_view().to_string().contains(SECRET));
    }

    #[tokio::test]
    async fn files_that_do_not_go_whole_undo_the_move() {
        let f = fleet_with("move-files-undone", 2, FILES).await;
        let (id, here, there) = with_files(&f).await;
        // Its last run left more than goes along.
        assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
        assert_eq!(f.tick().await, "waiting");
        let big = std::fs::File::create(here.join("big")).unwrap();
        big.set_len(files::MOST_BYTES + 1).unwrap();
        f.end_run().await;
        assert_eq!(f.tick().await, "failed");
        assert_eq!(f.why(), "FILES_BIG");
        assert!(Fleet::only(&f.b).is_none() && !Fleet::paused(&f.a));
        assert!(!there.exists());
        f.monitor.poll_all().await;
        assert_eq!(f.go(&id, false, false).await.1["why"], "FILES_BIG");
        std::fs::remove_file(here.join("big")).unwrap();

        // Somebody's file is there when it is about to go: it is left alone.
        f.a.clock.set(1_700_000_000 + 1000);
        assert_eq!(f.running().await, [1, 0], "its next run");
        assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
        assert_eq!(f.tick().await, "waiting");
        std::fs::create_dir_all(&there).unwrap();
        std::fs::write(there.join("theirs"), "1").unwrap();
        f.end_run().await;
        assert_eq!(f.tick().await, "failed");
        assert_eq!(f.why(), "FILES_THERE");
        assert!(there.join("theirs").exists() && !there.join("checkpoint").exists());
        assert!(!Fleet::paused(&f.a));
        std::fs::remove_dir_all(&there).unwrap();

        // Given up once files went: what the move sent there goes.
        f.a.clock.set(1_700_000_000 + 2000);
        assert_eq!(f.running().await, [1, 0], "its next run");
        assert_eq!(f.go(&id, false, false).await.0, StatusCode::OK);
        assert_eq!(f.tick().await, "waiting");
        std::fs::create_dir_all(&there).unwrap();
        std::fs::write(there.join("checkpoint"), "4").unwrap();
        {
            let mut moves = f.monitor.moves.lock().unwrap();
            let m = moves.iter_mut().find(|m| !m.phase.ended()).unwrap();
            (m.phase, m.sent_files) = (Phase::Copying, true);
        }
        assert_eq!(f.act(&id, "back").await, StatusCode::OK);
        assert_eq!(f.tick().await, "back");
        assert!(!there.exists() && here.join("checkpoint").exists());
        assert!(Fleet::only(&f.b).is_none() && !Fleet::paused(&f.a));
    }
}
