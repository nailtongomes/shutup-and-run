//! The page: loopback only, with a pause and a stop.

use super::*;

#[derive(Clone)]
pub(super) struct Page {
    pub(super) dir: PathBuf,
}

impl Page {
    pub(super) fn router(self) -> axum::Router {
        use axum::routing::{get, post};
        // `local_only` answers only this machine, and a POST only from this
        // page's own origin.
        axum::Router::new()
            .route("/", get(page))
            .route("/pause", post(page_pause))
            .route("/resume", post(page_resume))
            .route("/off", post(page_off))
            .layer(axum::middleware::from_fn(crate::status::local_only))
            .with_state(self)
    }
}

/// The page's buttons: one hour, as `internet pause` does by default.
pub(super) async fn page_pause(
    axum::extract::State(page): axum::extract::State<Page>,
) -> axum::response::Response {
    let until = crate::status::now_unix() + 3600;
    back_to_page(set_pause(&page.dir, Some(until)))
}

pub(super) async fn page_resume(
    axum::extract::State(page): axum::extract::State<Page>,
) -> axum::response::Response {
    back_to_page(set_pause(&page.dir, None))
}

pub(super) fn back_to_page(result: Result<String, String>) -> axum::response::Response {
    use axum::response::IntoResponse;
    match result {
        Ok(_) => axum::response::Redirect::to("/").into_response(),
        Err(e) => (axum::http::StatusCode::CONFLICT, e).into_response(),
    }
}

pub(super) async fn page_off(
    axum::extract::State(page): axum::extract::State<Page>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let pt = crate::hints::lang() == crate::hints::Lang::Pt;
    let dir = page.dir.clone();
    match tokio::task::spawn_blocking(move || off_from_inside(&dir)).await {
        Ok(Ok(())) => axum::response::Html(format!(
            "<!doctype html><meta charset=\"utf-8\"><title>shutup-and-run</title>\
             <p>{}</p>",
            if pt {
                "Compartilhamento desligado. Esta página fecha em alguns segundos. Para ligar de novo: <code>shutup-and-run internet on --relay HOST:PORTA</code>"
            } else {
                "Internet sharing is off. This page goes away in a few seconds. To turn it on again: <code>shutup-and-run internet on --relay HOST:PORT</code>"
            }
        ))
        .into_response(),
        Ok(Err(e)) => (axum::http::StatusCode::CONFLICT, e).into_response(),
        Err(e) => (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// `internet off` from inside the process it stops: the task or the unit
/// goes without ending this process, which sees the file and exits at its
/// next tick, with nothing to restart it.
pub(super) fn off_from_inside(dir: &Path) -> Result<(), String> {
    let Some(mut settings) = load_settings(dir)
        .map_err(|e| unreadable(&e))?
        .filter(|s| s.enabled)
    else {
        return Err("internet sharing is already off".to_string());
    };
    settings.enabled = false;
    write_settings(dir, &settings).map_err(|e| format!("{}: {e}", dir.join(FILE).display()))?;
    if cfg!(windows) {
        crate::wsl::delete_named_task(TASK_NAME);
    } else if crate::android::PHONE {
        crate::android::stop();
    } else if Path::new(UNIT_PATH).exists() {
        let _ = std::process::Command::new("systemctl")
            .args(["disable", "shutup-and-run-internet"])
            .output();
        let _ = std::fs::remove_file(UNIT_PATH);
        let _ = std::process::Command::new("systemctl")
            .arg("daemon-reload")
            .output();
    }
    Ok(())
}

pub(super) async fn page(
    axum::extract::State(page): axum::extract::State<Page>,
) -> axum::response::Html<String> {
    let pt = crate::hints::lang() == crate::hints::Lang::Pt;
    axum::response::Html(render(
        read_settings(&page.dir).as_ref(),
        read_status(&page.dir).as_ref(),
        crate::status::now_unix(),
        pt,
    ))
}

pub(super) fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn render(
    settings: Option<&Settings>,
    status: Option<&Status>,
    now: i64,
    pt: bool,
) -> String {
    let t = |en: &'static str, pt_text: &'static str| if pt { pt_text } else { en };
    let mut body = String::new();
    match settings {
        None => body.push_str(&format!(
            "<p>{}</p>",
            t(
                "Off. To turn it on: <code>shutup-and-run internet on --relay HOST:PORT</code>",
                "Desligado. Para ligar: <code>shutup-and-run internet on --relay HOST:PORTA</code>"
            )
        )),
        Some(settings) => {
            for c in checks(settings, status, now) {
                let mark = if c.ok { "ok" } else { "!" };
                body.push_str(&format!(
                    "<p class=\"{}\"><b>{mark}</b> {}</p>",
                    if c.ok { "ok" } else { "bad" },
                    esc(&c.detail)
                ));
                if !c.ok {
                    body.push_str(&format!("<p class=\"hint\">{}</p>", esc(&c.hint())));
                }
            }
            if settings.enabled {
                let port = status.and_then(|s| s.proxy_port);
                body.push_str(&format!(
                    "<table>\
                     <tr><th>{}</th><td><code>{}</code></td></tr>\
                     <tr><th>{}</th><td><code>{}</code></td></tr>\
                     <tr><th>{}</th><td><details><summary>{}</summary><code>{}</code></details></td></tr>\
                     <tr><th>{}</th><td><details><summary>{}</summary><code>{}</code></details></td></tr>",
                    t("Relay", "Relay"),
                    esc(&settings.relay),
                    t("User (id)", "Usuário (id)"),
                    esc(&settings.id),
                    t("Password", "Senha"),
                    t("show", "mostrar"),
                    esc(&settings.secret),
                    t("Proxy for the operator", "Proxy para o operador"),
                    t("show", "mostrar"),
                    esc(&proxy_url(settings, port, true)),
                ));
                if let Some(status) = status {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td>{} / {}</td></tr>\
                         <tr><th>{}</th><td>{} {}</td></tr>",
                        t("Received / sent", "Recebido / enviado"),
                        bytes_text(status.bytes_received),
                        bytes_text(status.bytes_sent),
                        t("Counting since", "Contando desde"),
                        esc(&status.counting_since),
                        t("(UTC)", "(UTC)"),
                    ));
                }
                if let Some(seen) = status.and_then(|s| s.network.as_ref()) {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td>{} ({})</td></tr>",
                        t("Network", "Rede"),
                        esc(&seen.text()),
                        if settings.mobile_data {
                            t("mobile data allowed", "dados móveis permitidos")
                        } else {
                            t("only Wi-Fi", "só Wi-Fi")
                        }
                    ));
                }
                if let Some(code) = status.and_then(|s| s.battery_unread.as_deref()) {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td>{}</td></tr>",
                        t("Battery", "Bateria"),
                        if code == crate::android::TERMUX_API_MISSING {
                            t(
                                "not read: Termux:API is not installed, so a low battery does not stop new connections",
                                "não lida: falta o Termux:API, então a bateria fraca não segura novas conexões",
                            )
                        } else {
                            t(
                                "not read: Termux:API did not answer, so a low battery does not stop new connections",
                                "não lida: o Termux:API não respondeu, então a bateria fraca não segura novas conexões",
                            )
                        }
                    ));
                }
                if let Some(battery) = status.and_then(|s| s.battery) {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td>{}% ({})</td></tr>",
                        t("Battery", "Bateria"),
                        battery.percent,
                        if battery.plugged {
                            t("on a charger", "no carregador")
                        } else {
                            t(
                                "on its battery; below 60% new streams wait",
                                "na bateria; abaixo de 60% as novas conexões esperam",
                            )
                        }
                    ));
                }
                if let Some(hours) = &settings.lend_hours {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td><code>{}</code></td></tr>",
                        t("Hours", "Horário"),
                        esc(hours)
                    ));
                }
                body.push_str("</table>");
            }
            if settings.enabled {
                let paused = settings.paused_until.is_some_and(|until| until > now);
                let (action, label) = if paused {
                    ("/resume", t("Resume now", "Retomar agora"))
                } else {
                    ("/pause", t("Pause 1 hour", "Pausar 1 hora"))
                };
                body.push_str(&format!(
                    "<div><form method=\"post\" action=\"{action}\"><button>{label}</button></form> \
                     <form method=\"post\" action=\"/off\"><button>{}</button></form></div>\
                     <p class=\"hint\">{}</p>",
                    t("Stop sharing", "Parar de compartilhar"),
                    t(
                        "A connection already open finishes; new ones wait. The same at a terminal: <code>shutup-and-run internet pause --for 1h</code>, <code>internet resume</code>, <code>internet off</code>.",
                        "Uma conexão já aberta termina; as novas esperam. O mesmo num terminal: <code>shutup-and-run internet pause --for 1h</code>, <code>internet resume</code>, <code>internet off</code>."
                    )
                ));
            }
        }
    }
    format!(
        "<!doctype html><html lang=\"{}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta http-equiv=\"refresh\" content=\"10\">\
         <title>shutup-and-run: {}</title>\
         <style>body{{font:15px system-ui,sans-serif;max-width:46em;margin:2em auto;padding:0 1em}}\
         .bad b{{color:#b00}}.ok b{{color:#070}}.hint{{color:#555}}th{{text-align:left;padding-right:1em}}\
         code{{word-break:break-all}}form{{display:inline}}button{{font:inherit;padding:.3em .8em}}</style></head><body><h1>{}</h1>{body}</body></html>",
        if pt { "pt-BR" } else { "en" },
        t("internet sharing", "compartilhar internet"),
        t("Internet sharing", "Compartilhar internet"),
    )
}
