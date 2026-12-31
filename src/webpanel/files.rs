//! A file a Windows server's scripts left, for the person who asks their AI
//! agent for it (0.4.6, approved by the owner): "send me the spreadsheet the
//! robot made".
//!
//! The agent reads the names of the folder that machine shares
//! (`local_outputs`, `crate::outputs`) and gets a link, never the file. The
//! link (`/f/SECRET`) opens a page with a button, and the button downloads
//! the file once, as it is on the server at that moment: a chat app that
//! fetches the link for a preview does not use it up, and neither does a
//! server that did not give the file. The file goes through and is kept
//! nowhere here.
//!
//! The owner's keys only (`Acts::files`, off by default); never a client's.

use super::actions::{Rights, Told};
use super::fault::{absent, away, bad, person, Fault};
use super::mcp::{few, plain, time, Agent};
use super::*;

/// How long a link waits to be used.
const LINK_SECS: i64 = 600;
/// Links remembered, the used ones too: they say so instead of "not valid".
const KEPT: usize = 100;
/// The longest name a server's folder gives (`crate::outputs`).
const NAME_MAX: usize = 1024;

struct Link {
    id: String,
    sha256: String,
    /// The agent's key that asked.
    by: String,
    made: i64,
    server: String,
    /// The server's address and token: another machine under that name does
    /// not answer for it.
    bound: String,
    file: String,
    used: bool,
}

#[derive(Default)]
pub(super) struct Files(Mutex<Vec<Link>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListArgs {
    server: String,
    name_has: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileArgs {
    server: String,
    file: String,
}

/// The one listed file `asked` means: its whole name first, however it is
/// cased, then the name without its folder.
fn named<'a>(files: &'a [Value], asked: &str) -> Result<&'a Value, Fault> {
    let asked = asked.trim().replace('\\', "/").to_lowercase();
    let name = |f: &'a Value| f["name"].as_str().unwrap_or_default();
    let whole = files.iter().find(|f| name(f).to_lowercase() == asked);
    if let Some(file) = whole {
        return Ok(file);
    }
    let found: Vec<&Value> = files
        .iter()
        .filter(|f| {
            name(f)
                .rsplit('/')
                .next()
                .is_some_and(|n| n.to_lowercase() == asked)
        })
        .collect();
    match found[..] {
        [one] => Ok(one),
        [] => Err(absent(
            "no such file among the newest of that folder: see output_files",
        )),
        _ => {
            let which: Vec<String> = found
                .iter()
                .take(10)
                .map(|f| plain(name(f), NAME_MAX))
                .collect();
            Err(bad(format!(
                "{} files have that name; give one whole: {}",
                found.len(),
                which.join(", ")
            )))
        }
    }
}

impl Web {
    /// The newest files of a server's shared folder, as it lists them.
    async fn outputs_of(
        &self,
        rights: &Rights,
        asked: &str,
    ) -> Result<(String, Vec<Value>, bool), Fault> {
        let server = self
            .asked_server(rights, Some(asked))?
            .ok_or(bad("which server?"))?;
        let shares = |name: &str| {
            self.monitor
                .last_reading(name)
                .and_then(|r| r.health)
                .is_some_and(|h| h["local_outputs"] == true)
        };
        if !shares(&server) {
            let names = self.monitor.server_names();
            let with: Vec<&str> = names
                .iter()
                .filter(|name| shares(name))
                .map(String::as_str)
                .collect();
            return Err(person(format!(
                "{server} shares no folder of files: only a Windows server with local_outputs set at that machine does. {}",
                if with.is_empty() {
                    "None of the servers has one now.".to_string()
                } else {
                    format!("These do: {}", with.join(", "))
                }
            )));
        }
        match self.monitor.get_json(&server, "/v1/outputs").await {
            Ok((200, mut body)) => {
                let files = match body["files"].take() {
                    Value::Array(files) => files,
                    _ => Vec::new(),
                };
                Ok((server, files, body["truncated"] == true))
            }
            // Its code and this project's words, never its own: they name
            // the folder.
            Ok((status, body)) => Err(match body["code"].as_str() {
                Some(code) if crate::outputs::CODES.contains(&code) => format!(
                    "{code}. {}",
                    crate::hints::hint_in(code, crate::hints::Lang::En)
                )
                .into(),
                _ => format!("{server} answered {status}").into(),
            }),
            Err(_) => Err(away(format!("{server} does not answer now"))),
        }
    }

    /// `output_files`.
    pub(super) async fn output_files(&self, rights: &Rights, a: ListArgs) -> Told {
        let (server, files, truncated) = self.outputs_of(rights, &a.server).await?;
        let has = a.name_has.unwrap_or_default().trim().to_lowercase();
        let (rows, more) = few(files
            .iter()
            .filter_map(|f| {
                let name = f["name"].as_str()?;
                name.to_lowercase().contains(&has).then(|| {
                    json!({
                        "file": plain(name, NAME_MAX),
                        "bytes": f["bytes"].as_u64(),
                        "modified_at": time(&f["modified_at"]),
                    })
                })
            })
            .collect());
        let out = json!({
            "server": server,
            "files": rows,
            "left_out": more,
            "folder_has_more": truncated,
        });
        Ok((out, format!("output_files:{server}")))
    }

    /// `file_link`.
    pub(super) async fn file_link(
        &self,
        agent: &Agent,
        rights: &Rights,
        headers: &HeaderMap,
        a: FileArgs,
        now: i64,
    ) -> Told {
        let (server, files, _) = self.outputs_of(rights, &a.server).await?;
        let found = named(&files, &a.file)?;
        let file = found["name"].as_str().unwrap_or_default().to_string();
        let bytes = found["bytes"].as_u64().unwrap_or(0);
        if bytes > crate::outputs::MAX_BYTES {
            return Err(person(format!(
                "the file has {} MiB and a server gives at most {}: a person takes it at the machine",
                bytes >> 20,
                crate::outputs::MAX_BYTES >> 20
            )));
        }
        let origin = super::actions::origin(headers)?;
        let bound = self
            .monitor
            .server_identity(&server)
            .ok_or(absent("the server is gone"))?;
        // Counted apart from the actions, as a screenshot is.
        self.may_act(&format!("file:{}", agent.id), 1, now)?;
        let (id, secret) = (random_hex(8)?, random_hex(32)?);
        {
            let mut links = self.files.0.lock().expect("files");
            links.push(Link {
                id: id.clone(),
                sha256: sha256_hex(&secret),
                by: agent.id.clone(),
                made: now,
                server: server.clone(),
                bound,
                file: file.clone(),
                used: false,
            });
            let extra = links.len().saturating_sub(KEPT);
            links.drain(..extra);
        }
        Ok((
            json!({
                "link": format!("{origin}/f/{secret}"),
                "note": "Give this link to the person as it is. It downloads the file once, after they press the button. You do not get what is in the file.",
                "expires_at": time(&json!(now + LINK_SECS)),
                "server": server,
                "file": plain(&file, NAME_MAX),
                "bytes": bytes,
                "modified_at": time(&found["modified_at"]),
            }),
            // Without the file's name: it may be a client's.
            format!("file_link:{server}:{id}"),
        ))
    }

    /// What a secret opens: `None` for no such link; its id, and the server
    /// and the file while it may still be used.
    fn file_at(&self, secret: &str, now: i64) -> Option<(String, Option<(String, String)>)> {
        let hash = sha256_hex(secret);
        let links = self.files.0.lock().expect("files");
        let link = links.iter().find(|l| same_hash(&l.sha256, &hash))?;
        let may = !link.used
            && link.made + LINK_SECS > now
            && self.monitor.server_identity(&link.server).as_ref() == Some(&link.bound)
            && self
                .agent_by_id(&link.by, now)
                .and_then(|agent| self.rights(&agent, now))
                .is_some_and(|rights| super::actions::allowed(&rights, "file_link"));
        Some((
            link.id.clone(),
            may.then(|| (link.server.clone(), link.file.clone())),
        ))
    }

    /// Marks a link as used; `false` when it was already.
    fn use_file(&self, id: &str) -> bool {
        let mut links = self.files.0.lock().expect("files");
        links
            .iter_mut()
            .find(|l| l.id == id)
            .is_some_and(|l| !std::mem::replace(&mut l.used, true))
    }
}

/// `GET /f/SECRET`: the button, or that there is nothing any more. Nothing
/// of the file is said here, where a chat app's preview reads.
pub(super) async fn page(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    match web.file_at(&secret, now) {
        None => web.link_wrong(ip, &headers, now, "file"),
        Some((_, None)) => (
            StatusCode::GONE,
            Html(message_page(
                "This file was already downloaded, or the link's 10 minutes are over. Ask for another.",
                "Este arquivo já foi baixado, ou os 10 minutos do link acabaram. Peça outro.",
            )),
        )
            .into_response(),
        Some((_, Some(_))) => Html(monitor::shell(
            lang_of(&headers),
            "shutup-and-run",
            "/file.js",
            include_str!("../monitor/web/file.html"),
        ))
        .into_response(),
    }
}

/// `POST /f/SECRET`, of that page's button: the file, once.
pub(super) async fn take(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    let gone = || refused(StatusCode::GONE, "already downloaded, or over");
    let (id, server, file) = match web.file_at(&secret, now) {
        None => return web.link_wrong(ip, &headers, now, "file"),
        Some((_, None)) => return gone(),
        Some((id, Some((server, file)))) => (id, server, file),
    };
    let mut answer = web.monitor.output(&server, &file).await;
    if answer.headers().get(header::CONTENT_DISPOSITION).is_none() {
        // Not given: the link stays for another try. Its code and this
        // project's words, never the server's, which name the folder.
        let (_, said) = super::actions::told(answer).await;
        let code = said["answer"]["code"]
            .as_str()
            .filter(|code| crate::outputs::CODES.contains(code));
        let lang = if lang_of(&headers) == "pt" {
            crate::hints::Lang::Pt
        } else {
            crate::hints::Lang::En
        };
        let hint = code.map(|code| crate::hints::hint_in(code, lang));
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "code": code, "hint": hint})),
        )
            .into_response();
    }
    // Two taps at once: the first the server answered has it.
    if !web.use_file(&id) {
        return gone();
    }
    web.note(ip, &headers, &format!("file:{id}"), "file_taken");
    let name = file.rsplit('/').next().unwrap_or("file");
    let name = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    if let Ok(value) = format!("attachment; filename*=UTF-8''{name}").parse() {
        answer
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    answer
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
