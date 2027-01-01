//! The local page: `GET /` on the machine itself, off unless
//! `status_page = true`. It is for the person at the PC and for support
//! asking them for a screenshot: is it running, is a job running, may the PC
//! be turned off. On a machine whose config is config.json it also edits
//! that file: the everyday keys directly, the dangerous ones behind the
//! admin login. It shows no token and no env. With `screen_view` on, it
//! also shows a running job's screen (`src/screen.rs`).
//!
//! It is the one thing on the port without the bearer token, so it answers
//! only a loopback peer that also names a loopback host. Anything else is a
//! 404, and never an authentication failure: a browser must not get the
//! machine's own address banned.

mod document;
mod page;

mod certificate_page;
mod config_pages;
mod managed_page;

use crate::config::{self, JsonMap, Kind, OnPage};
use crate::launcher::Launcher;
use crate::store::JobRecord;
use axum::body::Body;
use axum::extract::{ConnectInfo, Form, Query, State};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::middleware::{from_fn, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use base64::Engine;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use certificate_page::*;
use config_pages::*;
use managed_page::*;
#[cfg(test)]
pub(crate) use managed_page::{managed_editor_for_test, managed_view};

pub use document::*;
pub(crate) use page::*;

pub fn router(launcher: Arc<Launcher>) -> Router {
    Router::new()
        .route("/", get(page))
        // A browser asks for this by itself. Unanswered, it would reach the
        // API as a request without a token and count toward a ban.
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .route("/local/pause", post(pause))
        .route("/local/resume", post(resume))
        .route("/local/lang", get(set_lang))
        .route("/local/safety", get(safety_page).post(safety_save))
        .route("/local/config", get(config_page).post(config_save))
        .route("/local/advanced", get(advanced_page).post(advanced_save))
        .route(
            "/local/certificate",
            get(certificate_page).post(certificate_save),
        )
        .route("/local/managed", get(managed_page).post(managed_save))
        .route("/local/managed/edit", get(managed_edit))
        .route("/local/logs", get(logs_page))
        .route("/local/logs/{id}", get(log_file))
        .layer(from_fn(local_only))
        .with_state(launcher)
}

pub(crate) async fn local_only(request: Request<Body>, next: Next) -> Response {
    // The socket peer, never X-Forwarded-For. The Host check keeps out a
    // proxy on this machine that forwards a public name, and DNS rebinding.
    let peer_is_local = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| match info.0.ip() {
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
            std::net::IpAddr::V4(v4) => v4.is_loopback(),
        })
        .unwrap_or(false);
    if !peer_is_local || local_host(request.headers()).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if request.method() == axum::http::Method::POST && !same_origin(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

/// The Host header, when it names this machine's loopback.
fn local_host(headers: &HeaderMap) -> Option<&str> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let name = host.rsplit_once(':').map_or(host, |(name, _port)| name);
    matches!(name, "127.0.0.1" | "localhost" | "[::1]").then_some(host)
}

/// A button on the page posts with `Origin: http://<this host>`, or
/// `https://` on a machine whose listener has TLS (a server, reached through
/// an SSH tunnel). A form on some other site the person has open posts with
/// that site's origin.
pub(crate) fn same_origin(headers: &HeaderMap) -> bool {
    let Some(host) = local_host(headers) else {
        return false;
    };
    headers
        .get(header::ORIGIN)
        .and_then(|origin| origin.to_str().ok())
        .is_some_and(|origin| {
            origin
                .strip_prefix("http://")
                .or_else(|| origin.strip_prefix("https://"))
                == Some(host)
        })
}

/// `?for=1h`, `3h` or `day` (to midnight on the PC's clock) pauses for a
/// while; nothing pauses until someone resumes.
async fn pause(
    State(launcher): State<Arc<Launcher>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let secs = match query.get("for").map(String::as_str) {
        None => return set_draining(&launcher, true),
        Some("1h") => 3600,
        Some("3h") => 3 * 3600,
        Some("day") => crate::lending::secs_to_midnight(crate::host::current(), now_unix()),
        Some(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    match launcher.pause_for(secs) {
        Ok(_) => Redirect::to("/").into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn resume(State(launcher): State<Arc<Launcher>>) -> Response {
    set_draining(&launcher, false)
}

fn set_draining(launcher: &Launcher, draining: bool) -> Response {
    match launcher.set_draining(draining) {
        Ok(_) => Redirect::to("/").into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

// ---------------------------------------------------------------------------
// Language. One at a time on the screen, never both.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lang {
    En,
    Pt,
}

impl Lang {
    fn t(self, en: &'static str, pt: &'static str) -> &'static str {
        match self {
            Lang::En => en,
            Lang::Pt => pt,
        }
    }
}

/// The cookie the language button sets, kept by the browser for ten years.
/// Without it, `language = "pt"` in the config decides, then the browser's
/// own language.
pub(crate) fn lang_of(headers: &HeaderMap, configured: &str) -> Lang {
    let text = |name| {
        headers
            .get(name)
            .and_then(|v: &header::HeaderValue| v.to_str().ok())
    };
    let cookie = text(header::COOKIE).and_then(|cookies| {
        cookies
            .split(';')
            .filter_map(|pair| pair.trim().strip_prefix("lang="))
            .next()
    });
    match cookie {
        Some("pt") => Lang::Pt,
        Some("en") => Lang::En,
        // `language` of the config, the same key the CLI's hints follow.
        _ if configured == "pt" => Lang::Pt,
        _ if text(header::ACCEPT_LANGUAGE)
            .is_some_and(|accept| accept.trim_start().to_ascii_lowercase().starts_with("pt")) =>
        {
            Lang::Pt
        }
        _ => Lang::En,
    }
}

async fn set_lang(Query(query): Query<HashMap<String, String>>) -> Response {
    let lang = if query.get("set").map(String::as_str) == Some("pt") {
        "pt"
    } else {
        "en"
    };
    // Only back to one of this page's own paths.
    let to = query
        .get("to")
        .map(String::as_str)
        .filter(|to| matches!(*to, "/local/config" | "/local/advanced" | "/local/managed"))
        .unwrap_or("/");
    (
        [(
            header::SET_COOKIE,
            format!("lang={lang}; Path=/; Max-Age=315360000; SameSite=Lax"),
        )],
        Redirect::to(to),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// The status page

async fn page(State(launcher): State<Arc<Launcher>>, headers: HeaderMap) -> Response {
    let settings = launcher.settings();
    let live = launcher.live_status().await;
    let recent: Vec<(JobRecord, Option<u64>)> = launcher
        .recent_jobs(5)
        .unwrap_or_default()
        .into_iter()
        .map(|job| {
            let bytes = crate::joblogs::info(&settings.history_path, &job.id).map(|i| i.bytes);
            (job, bytes)
        })
        .collect();
    let programs = crate::host::programs();
    let running = recent
        .iter()
        .filter(|(job, _)| !job.is_finished())
        .map(|(job, _)| job.id.clone())
        .collect();
    let screens = crate::screen::available(&launcher, running).await;
    let view = View {
        memory: Some(&live.memory),
        programs: &programs,
        lang: lang_of(&headers, &settings.language),
        worker: &settings.worker_name,
        os: &settings.worker_os,
        slots: live.slots_for_page(),
        draining: live.draining,
        paused_until: live.paused_until,
        last: live.last.as_ref(),
        polls: settings.poll_url.is_some(),
        poll_error: live.poll_error.as_deref(),
        warning: live.config_warning.as_deref(),
        editable: settings.config_json.is_some(),
        computer: Some(&live.computer),
        limits: Some(&live.limits),
        waiting_for: live.waiting_for.as_deref(),
        safety: Some(&live.safety),
        managed: Some((
            live.managed_mode,
            live.managed.iter().filter(|m| m.state == "running").count(),
            live.managed.len(),
        )),
        last_poll: live.last_poll,
        recent: &recent,
        needs_secret: live
            .managed
            .iter()
            .filter(|m| !m.secrets_missing.is_empty())
            .map(|m| (m.definition.name.clone(), m.secrets_missing.join(", ")))
            .collect(),
        screens,
    };
    html(StatusCode::OK, render(&view))
}

// ---------------------------------------------------------------------------
// Safety: what stands between this computer and a new job, and the one
// question only its owner answers. Not behind the admin login: that password
// is the operator's, and the yes has to be the person's at the PC.

fn findings_list(found: &[&crate::safety::Finding], lang: Lang) -> String {
    found
        .iter()
        .map(|f| {
            format!(
                "<li>{} <small>({})</small></li>",
                crate::safety::label(&f.code, lang == Lang::Pt),
                escape(&f.detail)
            )
        })
        .collect()
}

/// The safety page. `note` is the answer to the last button.
pub(crate) fn safety_view(
    report: &crate::safety::Report,
    lang: Lang,
    note: Option<(bool, &str)>,
) -> String {
    use crate::safety::Admission;
    let note = note
        .map(|(ok, text)| {
            format!(
                "<p class=\"callout tone-{}\"><b>{}</b></p>",
                if ok { "ok" } else { "bad" },
                escape(text)
            )
        })
        .unwrap_or_default();
    let back = format!(
        "<p class=\"note\"><a href=\"/\">{}</a></p>",
        lang.t("Back to the status", "Voltar ao status")
    );
    if !report.applies {
        return format!(
            "<h1>{}</h1>{note}<p>{}</p>{back}",
            lang.t("Safety of this computer", "Segurança deste computador"),
            lang.t(
                "This machine is dedicated to jobs (resource_profile none or server), so it is not assessed.",
                "Esta máquina é dedicada a tarefas (resource_profile none ou server), então não é avaliada.",
            )
        );
    }
    let state = match report.admission {
        Admission::Open if report.reasons.is_empty() => lang.t(
            "Healthy: nothing stands in the way of a new job.",
            "Saudável: nada impede uma tarefa nova.",
        ),
        Admission::Open => lang.t(
            "There is a risk, and you authorized jobs under it.",
            "Há um risco, e você autorizou tarefas nessa condição.",
        ),
        Admission::AuthorizationRequired => lang.t(
            "New jobs are waiting for your decision.",
            "As tarefas novas estão esperando a sua decisão.",
        ),
        Admission::Blocked => lang.t(
            "New jobs are blocked to protect this computer. This clears by itself; no authorization lifts it.",
            "As tarefas novas estão bloqueadas para proteger este computador. Isso passa sozinho; nenhuma autorização libera.",
        ),
    };
    let section = |title: &str, found: Vec<&crate::safety::Finding>| {
        if found.is_empty() {
            String::new()
        } else {
            format!("<h2>{title}</h2><ul>{}</ul>", findings_list(&found, lang))
        }
    };
    let blocked = section(
        lang.t(
            "Critical now (blocks every new job)",
            "Crítico agora (bloqueia toda tarefa nova)",
        ),
        report.blocked(),
    );
    let asked = report.unauthorized();
    let covered: Vec<&crate::safety::Finding> = report
        .reasons
        .iter()
        .filter(|f| f.level == crate::safety::Level::Warning && !asked.contains(f))
        .collect();
    let form = if asked.is_empty() {
        String::new()
    } else {
        format!(
            "<h2>{t_risks}</h2><ul>{risks}</ul>{notice}\
             <form method=\"post\" action=\"/local/safety\" class=\"callout tone-warn\">\
             <label class=\"check\"><input type=\"checkbox\" name=\"confirm\" required> {t_confirm}</label>\
             <p><button class=\"primary\" name=\"action\" value=\"authorize\">{t_yes}</button></p>\
             <p><small>{t_no}</small></p></form>",
            t_risks = lang.t(
                "Risks that need your authorization",
                "Riscos que precisam da sua autorização"
            ),
            risks = findings_list(&asked, lang),
            notice = crate::safety::notice(lang == Lang::Pt)
                .split("\n\n")
                .map(|p| format!("<p>{}</p>", escape(p)))
                .collect::<String>(),
            t_confirm = lang.t(
                "I own or answer for this computer, I read the text above, and I authorize jobs to start under the conditions listed.",
                "Sou dono ou responsável por este computador, li o texto acima e autorizo que tarefas comecem nas condições listadas.",
            ),
            t_yes = lang.t("Authorize", "Autorizar"),
            t_no = lang.t(
                "To refuse, do nothing: no job starts under these conditions.",
                "Para recusar, não faça nada: nenhuma tarefa começa nessas condições.",
            ),
        )
    };
    let authorization = match &report.authorization {
        Some(consent) => format!(
            "<h2>{}</h2><p>{} {}{} ({} v{}): {}</p>{}\
             <form method=\"post\" action=\"/local/safety\"><p>\
             <button name=\"action\" value=\"revoke\">{}</button></p></form>",
            lang.t("Your authorization", "Sua autorização"),
            lang.t("Given on", "Dada em"),
            when(consent.at),
            if consent.channel == "contract" {
                lang.t(
                    ", in the contract, recorded when this PC was installed",
                    ", no contrato, registrada na instalação deste PC",
                )
            } else {
                ""
            },
            lang.t("notice", "aviso"),
            consent.notice_version,
            consent
                .codes
                .iter()
                .map(|code| crate::safety::label(code, lang == Lang::Pt))
                .collect::<Vec<_>>()
                .join("; "),
            if covered.is_empty() {
                String::new()
            } else {
                format!(
                    "<p>{}</p><ul>{}</ul>",
                    lang.t("In effect now for:", "Valendo agora para:"),
                    findings_list(&covered, lang)
                )
            },
            lang.t("Withdraw the authorization", "Retirar a autorização"),
        ),
        None => String::new(),
    };
    let incidents = if report.incidents.is_empty() {
        String::new()
    } else {
        format!(
            "<h2>{}</h2><div class=\"scroll\"><table>{}</table></div>",
            lang.t("Last incidents", "Últimos incidentes"),
            report
                .incidents
                .iter()
                .map(|i| format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                    when(i.at),
                    escape(&i.kind),
                    escape(&i.detail)
                ))
                .collect::<String>()
        )
    };
    let tone = match report.admission {
        Admission::Open if report.reasons.is_empty() => "ok",
        Admission::Open | Admission::AuthorizationRequired => "warn",
        Admission::Blocked => "bad",
    };
    format!(
        "<h1>{title}</h1>{note}<section class=\"hero tone-{tone}\"><p class=\"sub\"><b>{state}</b></p></section>\
         {blocked}{form}{authorization}{incidents}{back}",
        title = lang.t("Safety of this computer", "Segurança deste computador"),
    )
}

async fn safety_page(State(launcher): State<Arc<Launcher>>, headers: HeaderMap) -> Response {
    let lang = lang_of(&headers, &launcher.settings().language);
    let report = launcher.live_status().await.safety;
    html(
        StatusCode::OK,
        shell(
            lang,
            "/local/safety",
            None,
            &safety_view(&report, lang, None),
        ),
    )
}

async fn safety_save(
    State(launcher): State<Arc<Launcher>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let lang = lang_of(&headers, &launcher.settings().language);
    let note = match form.get("action").map(String::as_str) {
        // The box is the yes. A post without it, however it was made, is not.
        Some("authorize") if form.get("confirm").map(String::as_str) != Some("on") => (
            false,
            lang.t(
                "Not authorized: tick the box to confirm.",
                "Não autorizado: marque a caixa para confirmar.",
            ),
        ),
        Some("authorize") => match launcher.authorize("page") {
            Ok(_) => (true, lang.t("Authorized.", "Autorizado.")),
            Err(crate::safety::GrantError::NothingToAuthorize) => (
                true,
                lang.t(
                    "Nothing is waiting for an authorization.",
                    "Nada está esperando autorização.",
                ),
            ),
            Err(_) => (
                false,
                lang.t("Could not be saved.", "Não foi possível salvar."),
            ),
        },
        Some("revoke") => match launcher.revoke_authorization("page") {
            Ok(_) => (
                true,
                lang.t("Authorization withdrawn.", "Autorização retirada."),
            ),
            Err(_) => (
                false,
                lang.t("Could not be saved.", "Não foi possível salvar."),
            ),
        },
        _ => (false, lang.t("Unknown action.", "Ação desconhecida.")),
    };
    let report = launcher.live_status().await.safety;
    html(
        if note.0 {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        },
        shell(
            lang,
            "/local/safety",
            None,
            &safety_view(&report, lang, Some(note)),
        ),
    )
}

/// The logs of the last jobs: one row each, with a link that opens the
/// file in the browser and one that saves it.
async fn logs_page(State(launcher): State<Arc<Launcher>>, headers: HeaderMap) -> Response {
    let lang = lang_of(&headers, &launcher.settings().language);
    let history = launcher.settings().history_path.clone();
    let jobs: HashMap<String, JobRecord> = launcher
        .recent_jobs(crate::launcher::MAX_HISTORY_ROWS)
        .unwrap_or_default()
        .into_iter()
        .map(|job| (job.id.clone(), job))
        .collect();
    // The jobs of the history, newest first, then any log whose job the
    // history no longer has. Every log on disk is listed.
    let mut recent: Vec<&JobRecord> = jobs.values().collect();
    recent.sort_by_key(|job| std::cmp::Reverse(job.started_at));
    let mut rows: Vec<JobRow> = recent
        .iter()
        .take(100)
        .map(|job| JobRow {
            id: job.id.clone(),
            job: Some(job),
            log_bytes: crate::joblogs::info(&history, &job.id).map(|i| i.bytes),
            log_written_at: None,
            screen: false,
        })
        .collect();
    let running = rows
        .iter()
        .filter(|row| row.job.is_some_and(|job| !job.is_finished()))
        .map(|row| row.id.clone())
        .collect();
    let screens = crate::screen::available(&launcher, running).await;
    for row in &mut rows {
        row.screen = screens.contains(&row.id);
    }
    let mut orphans: Vec<crate::joblogs::Info> = crate::joblogs::ids(&history)
        .iter()
        .filter(|id| !jobs.contains_key(*id))
        .filter_map(|id| crate::joblogs::info(&history, id))
        .collect();
    orphans.sort_by_key(|info| std::cmp::Reverse(info.written_at));
    rows.extend(orphans.iter().take(100).map(|info| {
        JobRow {
            id: info
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            job: None,
            log_bytes: Some(info.bytes),
            log_written_at: Some(info.written_at),
            screen: false,
        }
    }));
    let table = if rows.is_empty() {
        format!(
            "<p>{}</p>",
            lang.t("No job has run yet.", "Nenhuma tarefa rodou ainda.")
        )
    } else {
        jobs_table(&rows, lang)
    };
    let body = format!(
        "<h1>{title}</h1><p>{note}</p>{table}<p class=\"note\">{cli}</p>",
        title = lang.t("Jobs and logs", "Tarefas e logs"),
        note = lang.t(
            "What each job printed is kept on this computer for 7 days: its last 256 KiB. Nothing in it is masked. Open shows it here; download saves the file.",
            "O que cada tarefa imprimiu fica guardado neste computador por 7 dias: os últimos 256 KiB. Nada é mascarado. Abrir mostra aqui; baixar salva o arquivo.",
        ),
        cli = lang.t(
            "In a terminal: <code>shutup-and-run jobs</code> and <code>shutup-and-run jobs logs --last</code>.",
            "Num terminal: <code>shutup-and-run jobs</code> e <code>shutup-and-run jobs logs --last</code>.",
        ),
    );
    html(StatusCode::OK, shell(lang, "/local/logs", None, &body))
}

/// One log, as text: shown in the browser, or saved with `?download=1`.
async fn log_file(
    State(launcher): State<Arc<Launcher>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    // The id names a file: worker ids are hex, and nothing else is let through.
    if !crate::launcher::valid_container_id(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = crate::joblogs::path(&launcher.settings().history_path, &id);
    // A running job has no file yet: what it printed so far, from Docker.
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => match launcher.live_output(&id).await {
            Some(bytes) => bytes,
            None => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    let disposition = if query.contains_key("download") {
        format!("attachment; filename=\"shutup-and-run-{id}.log\"")
    } else {
        "inline".to_string()
    };
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                "text/plain; charset=utf-8".to_string(),
            ),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        bytes,
    )
        .into_response()
}

fn html(status: StatusCode, body: String) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Html(body)).into_response()
}

fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 120 => format!("{s} s"),
        s if s < 7200 => format!("{} min", s / 60),
        s if s < 172_800 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86_400),
    }
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ---------------------------------------------------------------------------
// status.json. The page and this file are both built from `Live`.

/// How often a healthy worker rewrites the file even when nothing changed.
pub const REWRITE_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
/// A file older than this was not rewritten on time: the worker is dead.
pub const STALE_AFTER_SECS: i64 = 60;
/// Marker on the service's stdout. The Windows supervisor copies that line
/// into `C:\ProgramData\shutup-and-run\status.json`.
pub const LOG_MARK: &str = "status-file ";

/// Stop serving and start again on the config file. `main` does the restart.
pub fn request_restart() {
    WANT_RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
    RESTART.notify_one();
}

pub async fn restart_requested() {
    RESTART.notified().await;
}

pub fn restart_wanted() -> bool {
    WANT_RESTART.load(std::sync::atomic::Ordering::SeqCst)
}

static STARTED: std::sync::OnceLock<i64> = std::sync::OnceLock::new();

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `true` when `updated_at` is missing, unreadable, or more than
/// [`STALE_AFTER_SECS`] behind `now_unix`.
pub fn is_stale(updated_at: &str, now_unix: i64) -> bool {
    match iso_to_unix(updated_at) {
        Some(then) => now_unix.saturating_sub(then) > STALE_AFTER_SECS,
        None => true,
    }
}

pub fn status_path(history: &std::path::Path) -> std::path::PathBuf {
    history.with_file_name("status.json")
}

/// The JSON object on a service log line, if this line carries one.
pub fn status_json_from_log(line: &str) -> Option<&str> {
    let rest = line.split(LOG_MARK).nth(1)?.trim();
    rest.starts_with('{').then_some(rest)
}

/// Write `bytes` by creating a sibling temp file and renaming it over `path`,
/// so a reader sees the previous file or the new one, never a short write.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp = path.with_extension("json.tmp");
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    replace_file(&tmp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644));
    }
    Ok(())
}

pub fn log_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    format!("{LOG_MARK}{}", text.trim_end())
}

fn one_line(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.trim();
    flat.chars().take(200).collect()
}

/// Days since the Unix epoch to a UTC `YYYY-MM-DDThh:mm:ssZ`.
pub fn unix_to_iso(secs: i64) -> String {
    let secs = secs.max(0) as u64;
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    // Howard Hinnant, civil_from_days. Public domain.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

pub(crate) fn iso_to_unix(text: &str) -> Option<i64> {
    let text = text.trim().strip_suffix('Z')?;
    let (date, time) = text.split_once('T')?;
    let mut date = date.split('-');
    let y: i64 = date.next()?.parse().ok()?;
    let m: u64 = date.next()?.parse().ok()?;
    let d: u64 = date.next()?.parse().ok()?;
    if date.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut time = time.split(':');
    let hh: u64 = time.next()?.parse().ok()?;
    let mm: u64 = time.next()?.parse().ok()?;
    let ss: u64 = time.next()?.parse().ok()?;
    if time.next().is_some() || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let days = days_from_civil(y, m, d)?;
    Some(days * 86_400 + (hh * 3600 + mm * 60 + ss) as i64)
}

fn days_from_civil(y: i64, m: u64, d: u64) -> Option<i64> {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe as i64 - 719_468)
}

fn replace_file(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        extern "system" {
            fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
        }
        const MOVEFILE_REPLACE_EXISTING: u32 = 1;
        fn wide(path: &std::path::Path) -> Vec<u16> {
            path.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        }
        let from = wide(from);
        let to = wide(to);
        // SAFETY: both pointers are NUL-terminated paths that outlive the call.
        let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
}

/// Rewrites `status.json` beside the history file. Stops when [`StatusTask::finish`]
/// runs, and that call is the last write.
pub struct StatusTask {
    path: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}

pub fn spawn(launcher: Arc<Launcher>) -> StatusTask {
    let path = status_path(&launcher.settings().history_path);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
    let task = StatusTask {
        path: path.clone(),
        stop: stop.clone(),
        lock: lock.clone(),
    };
    crate::alive::keep("status file", move || {
        rewrite(launcher.clone(), path.clone(), stop.clone(), lock.clone())
    });
    task
}

async fn rewrite(
    launcher: Arc<Launcher>,
    path: std::path::PathBuf,
    stop: Arc<std::sync::atomic::AtomicBool>,
    lock: Arc<tokio::sync::Mutex<()>>,
) {
    let mut ticks = tokio::time::interval(std::time::Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut since = REWRITE_EVERY;
    let mut previous = String::new();
    loop {
        ticks.tick().await;
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        let _guard = lock.lock().await;
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        since += std::time::Duration::from_secs(1);
        let live = launcher.live_status().await;
        let signature = live.signature();
        if signature == previous && since < REWRITE_EVERY {
            continue;
        }
        since = std::time::Duration::ZERO;
        previous = signature;
        publish(&path, &live, false, None);
    }
}

impl StatusTask {
    pub async fn finish(&self, launcher: &Launcher, end: End) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _guard = self.lock.lock().await;
        let live = launcher.live_status().await;
        match end {
            End::Stopped => publish(&self.path, &live, true, None),
            End::Failed(msg) => publish(&self.path, &live, false, Some(&msg)),
        }
    }
}

pub enum End {
    Stopped,
    Failed(String),
}

fn publish(path: &std::path::Path, live: &Live, stopped: bool, failed: Option<&str>) {
    let bytes = document(live, now_unix(), stopped, failed);
    if let Err(err) = write_atomic(path, &bytes) {
        tracing::warn!(error = %err, path = %path.display(), "status file");
        return;
    }
    tracing::info!("{}", log_line(&bytes));
}

#[cfg(test)]
mod tests;
