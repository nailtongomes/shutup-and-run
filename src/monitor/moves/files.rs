//! A repeat whose robot keeps files moves with them, up to 50 MiB (1.2.0):
//! once it is paused and nothing of that robot runs here, each file goes
//! through this monitor to the other server, both folders are compared, and
//! only then the copy starts. The files here stay where they are. A copy cut
//! in the middle starts again and writes over itself; one undone takes away
//! what it sent.

use super::super::robot_files::of_robot as asked;
use super::*;

/// The most that goes with a robot: past it, the person takes the files and
/// sends them on the card.
pub(super) const MOST_BYTES: u64 = 50 * 1024 * 1024;
/// A browser's profile has a thousand; each is two requests.
const MOST_FILES: usize = 2000;
/// The longest one file may take.
const FILE_TIMEOUT: Duration = Duration::from_secs(300);

/// What a robot's folder has, by path: the size and the time it changed.
#[derive(Default, PartialEq)]
pub(super) struct Folder {
    files: BTreeMap<String, (u64, Option<i64>)>,
    pub(super) bytes: u64,
    /// Links, and names that cannot be asked for: they stay behind.
    pub(super) skipped: u64,
}

impl Folder {
    pub(super) fn is_empty(&self) -> bool {
        self.files.is_empty() && self.skipped == 0
    }
    /// The same files of the same sizes, whenever each was written.
    fn same_files(&self, other: &Folder) -> bool {
        let sizes = |f: &Folder| -> Vec<(String, u64)> {
            let sized = f
                .files
                .iter()
                .map(|(path, (bytes, _))| (path.clone(), *bytes));
            sized.collect()
        };
        sizes(self) == sizes(other)
    }
}

/// `Err` is a server that gave no good answer, to ask again; the inner one
/// is a reason not to move it, of the page's `move_why`.
type Asked<T> = Result<Result<T, &'static str>, String>;

impl Monitor {
    /// Every file of a robot's folder; an empty one when it has none.
    pub(super) async fn robot_folder(&self, server: &str, robot: &str) -> Asked<Folder> {
        let mut found = Folder::default();
        let mut left = vec![String::new()];
        let mut folders = 0;
        while let Some(below) = left.pop() {
            folders += 1;
            if folders > MOST_FILES {
                return Ok(Err("FILES_MANY"));
            }
            let (status, said) = self
                .get_json(server, &asked("/v1/files/list", robot, &below))
                .await?;
            match (status, said["code"].as_str()) {
                (200, _) => {}
                (404, Some(crate::robotfiles::OFF)) => return Ok(Err("FILES_OFF")),
                (404, Some(crate::robotfiles::NOT_FOUND)) if below.is_empty() => break,
                _ => return Err(format!("HTTP {status}")),
            }
            if said["truncated"] == true {
                return Ok(Err("FILES_MANY"));
            }
            found.skipped += said["skipped"].as_u64().unwrap_or(0);
            for entry in said["entries"].as_array().into_iter().flatten() {
                let name = entry["name"].as_str().ok_or("a list with no names")?;
                let path = match below.as_str() {
                    "" => name.to_string(),
                    below => format!("{below}/{name}"),
                };
                if entry["folder"] == true {
                    left.push(path);
                    continue;
                }
                let bytes = entry["bytes"].as_u64().ok_or("a list with no sizes")?;
                found.bytes = found.bytes.saturating_add(bytes);
                let changed = entry["modified_at"].as_i64();
                found.files.insert(path, (bytes, changed));
            }
            if found.bytes > MOST_BYTES {
                return Ok(Err("FILES_BIG"));
            }
            if found.files.len() > MOST_FILES {
                return Ok(Err("FILES_MANY"));
            }
        }
        Ok(Ok(found))
    }

    /// Whether a job has that robot's folder on that server now.
    async fn robot_runs(&self, server: &str, robot: &str) -> Result<bool, String> {
        let (status, said) = self.get_json(server, "/v1/files").await?;
        let robots = said["robots"].as_array().filter(|_| status == 200);
        let robots = robots.ok_or_else(|| format!("HTTP {status}"))?;
        Ok(robots
            .iter()
            .any(|r| r["name"] == robot && !r["job"].is_null()))
    }

    /// One file, as it arrives, with nothing of it kept here.
    async fn pass_file(
        &self,
        from: &(reqwest::Client, Server),
        to: &(reqwest::Client, Server),
        path: &str,
        bytes: u64,
    ) -> Asked<()> {
        let said = |e: reqwest::Error| e.without_url().to_string();
        let got = from
            .0
            .get(format!("{}{path}", from.1.url))
            .bearer_auth(&from.1.token)
            .timeout(FILE_TIMEOUT)
            .send()
            .await
            .map_err(said)?;
        match got.status().as_u16() {
            200 if got.content_length() == Some(bytes) => {}
            200 | 404 => return Ok(Err("FILES_CHANGED")),
            status => return Err(format!("HTTP {status}")),
        }
        let sent =
            to.0.put(format!("{}{path}", to.1.url))
                .bearer_auth(&to.1.token)
                .header(reqwest::header::CONTENT_LENGTH, bytes)
                .timeout(FILE_TIMEOUT)
                .body(reqwest::Body::wrap_stream(futures_util::stream::unfold(
                    got,
                    |mut got| async move {
                        match got.chunk().await {
                            Ok(None) => None,
                            Ok(Some(chunk)) => Some((Ok(chunk), got)),
                            Err(e) => Some((Err(e), got)),
                        }
                    },
                )))
                .send()
                .await
                .map_err(said)?;
        match sent.status().as_u16() {
            200 => Ok(Ok(())),
            507 => Ok(Err("FILES_ROOM")),
            // A name that system does not take, or a file too large for it.
            400 | 413 => Ok(Err("FILES_REFUSED")),
            status => Err(format!("HTTP {status}")),
        }
    }

    /// The robot's files on the other server, whole, and unchanged here
    /// meanwhile: then the copy may start.
    pub(super) async fn look_copying(&self, m: &Move, now: i64) -> Result<Found, String> {
        let undo = |why| Ok(Found::To(Phase::Undoing, Some(why)));
        let Some(robot) = &m.robot else {
            return Ok(Found::To(Phase::Starting, None));
        };
        match self.repeat_now(&m.from, &m.repeat).await? {
            None => return undo("GONE"),
            Some(row) if row["state"] != "paused" => return undo("RESUMED"),
            Some(_) => {}
        }
        // A push of the same robot, apart from its repeat.
        if self.robot_runs(&m.from, robot).await? {
            return match now - m.since > RUN_SECS {
                true => undo("NOT_ENDED"),
                false => Ok(Found::Nothing),
            };
        }
        let here = match self.robot_folder(&m.from, robot).await? {
            Ok(here) => here,
            Err(why) => return undo(why),
        };
        if !m.sent_files {
            return match self.robot_folder(&m.to, robot).await? {
                Ok(there) if there.is_empty() => Ok(Found::Clear),
                Ok(_) => undo("FILES_THERE"),
                Err(why) => undo(why),
            };
        }
        let open = |name: &str| -> Result<(reqwest::Client, Server), String> {
            let server = self.server(name).ok_or("a server is gone")?;
            if self.stopped(name).is_some() {
                return Err("this server is not read until its token is fixed".into());
            }
            let client = client(&server.url, &server.fingerprint, Arc::new(Mutex::new(None)))?;
            Ok((client, server))
        };
        let (from, to) = (open(&m.from)?, open(&m.to)?);
        for (path, (bytes, _)) in &here.files {
            // The person gave up meanwhile: the next look undoes it.
            if !self.move_is_at(&m.copy, Phase::Copying) {
                return Ok(Found::Nothing);
            }
            let path = asked("/v1/files/file", robot, path);
            if let Err(why) = self.pass_file(&from, &to, &path, *bytes).await? {
                return undo(why);
            }
        }
        match self.robot_folder(&m.to, robot).await? {
            Ok(there) if there.same_files(&here) => {}
            Ok(_) => return undo("FILES_DIFFER"),
            Err(why) => return undo(why),
        }
        match self.robot_folder(&m.from, robot).await? {
            Ok(after) if after == here => Ok(Found::To(Phase::Starting, None)),
            _ => undo("FILES_CHANGED"),
        }
    }

    fn move_is_at(&self, copy: &str, phase: Phase) -> bool {
        let moves = self.moves.lock().expect("moves");
        moves.iter().any(|m| m.copy == copy && m.phase == phase)
    }

    /// What a move sent there goes with it: the folder was empty before.
    pub(super) async fn take_back_files(&self, m: &Move) -> Result<(), String> {
        let Some(robot) = m.robot.as_deref().filter(|_| m.sent_files) else {
            return Ok(());
        };
        let path = asked("/v1/files", robot, "");
        match self
            .call_json(&m.to, reqwest::Method::DELETE, &path, None)
            .await?
        {
            (200 | 404, _) => Ok(()),
            (status, _) => Err(format!("HTTP {status}")),
        }
    }
}

/// Before anything is made: the robot whose files go, and how many stay
/// behind, or why it does not move.
pub(super) async fn before(
    monitor: &Monitor,
    form: &MoveForm,
    request: &Value,
    there: &Value,
) -> Result<(String, u64), Box<Response>> {
    let not = |why: &str| Box::new(no(StatusCode::CONFLICT, why, ""));
    // A test works on its own copy: going back would do again what it did.
    if form.test {
        return Err(not("FILES_TEST"));
    }
    if there["robot_files"].is_null() {
        return Err(not("FILES_OFF"));
    }
    let env: HashMap<String, String> =
        serde_json::from_value(request["env"].clone()).unwrap_or_default();
    let robot = crate::robotfiles::robot_of(&env).map_err(|_| not("REFUSED"))?;
    // Another repeat of the same robot would go on here with the old files.
    let label = crate::launcher::job_label(&env);
    let rows = monitor.last_reading(&form.name).and_then(|r| r.repeats);
    let rows = rows.unwrap_or_default();
    let mut others = rows["repeats"].as_array().into_iter().flatten();
    if others.any(|r| {
        r["id"] != form.id && r["files"] == true && r["label"].as_str() == label.as_deref()
    }) {
        return Err(not("FILES_SHARED"));
    }
    let bad = |why, e: String| Box::new(no(StatusCode::BAD_GATEWAY, why, e));
    let here = monitor.robot_folder(&form.name, &robot).await;
    let here = here.map_err(|e| bad("HERE", e))?.map_err(not)?;
    let taken = monitor.robot_folder(&form.to, &robot).await;
    let taken = taken
        .map_err(|e| bad("SILENT", e))?
        .map_err(|why| match why {
            "FILES_OFF" => not(why),
            _ => not("FILES_THERE"),
        })?;
    if !taken.is_empty() {
        return Err(not("FILES_THERE"));
    }
    let files = &there["robot_files"];
    let used = files["used_bytes"].as_u64().unwrap_or(0);
    let limit = files["limit_bytes"].as_u64().unwrap_or(u64::MAX);
    if used.saturating_add(here.bytes) > limit {
        return Err(not("FILES_ROOM"));
    }
    Ok((robot, here.skipped))
}
