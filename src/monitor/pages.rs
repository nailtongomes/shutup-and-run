//! The pages and what they load: each script, text and style.

use super::*;

/// The page runs only its own script and talks only to this process, so a
/// name or an image a server sends cannot become code that reaches out.
pub(crate) async fn locked_down(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    lock_down(response.headers_mut());
    response
}

/// What every page of ours answers with: nothing from outside, in no frame.
pub(crate) fn lock_down(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
             img-src 'self' data:; form-action 'none'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    // A file of the page keeps its own (`static_file`); the rest is never kept.
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
}

/// A file of the page that changes only with the binary (0.2.62): an ETag
/// of its content and `no-cache`, so a browser asks again and gets a `304`
/// with no body when it has it already; a phone does not download the
/// stylesheet, the scripts and the texts (about 100 KB) at every visit.
/// Compressed for a browser that takes it (0.3.13), once per file.
pub(crate) fn static_file(request: &HeaderMap, kind: &'static str, body: &'static str) -> Response {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut hasher);
    let hash = hasher.finish();
    let gzip = takes_gzip(request) && body.len() >= GZIP_MIN;
    // Each form of the file has its own tag.
    let form = if gzip { "-gz" } else { "" };
    let tag = format!("\"{}-{hash:016x}{form}\"", env!("CARGO_PKG_VERSION"));
    // A proxy that compresses by itself makes the tag a weak one.
    let fresh = request
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|t| t.trim().trim_start_matches("W/") == tag)
        });
    let kept = [
        (header::ETAG, tag),
        (header::CACHE_CONTROL, "no-cache".to_string()),
        (header::VARY, "Accept-Encoding".to_string()),
    ];
    if fresh {
        return (StatusCode::NOT_MODIFIED, kept).into_response();
    }
    let kind = [(header::CONTENT_TYPE, kind)];
    if !gzip {
        return (kept, kind, body).into_response();
    }
    static FILES: Mutex<BTreeMap<u64, axum::body::Bytes>> = Mutex::new(BTreeMap::new());
    let packed = FILES
        .lock()
        .expect("files")
        .entry(hash)
        .or_insert_with(|| gzipped(body.as_bytes(), 9).into())
        .clone();
    (kept, kind, [(header::CONTENT_ENCODING, "gzip")], packed).into_response()
}

/// Below this a body goes as it is: compressing it saves no packet.
pub(super) const GZIP_MIN: usize = 1024;

/// Whether `Accept-Encoding` names gzip, and not to refuse it (`q=0`).
pub(super) fn takes_gzip(request: &HeaderMap) -> bool {
    let accepted = request
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    accepted.split(',').any(|one| {
        let mut parts = one.split(';').map(str::trim);
        parts.next() == Some("gzip")
            && !parts.any(|p| {
                p.strip_prefix("q=")
                    .is_some_and(|q| q.parse::<f32>().is_ok_and(|q| q == 0.0))
            })
    })
}

pub(super) fn gzipped(body: &[u8], level: u32) -> Vec<u8> {
    use std::io::Write;
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(level));
    // Writing to memory does not fail.
    let _ = out.write_all(body);
    out.finish().unwrap_or_default()
}

pub(super) fn pt() -> bool {
    crate::hints::lang() == crate::hints::Lang::Pt
}

/// The one document every page is, the monitor's and the web panel's: the
/// stylesheet, the theme set before the page paints, then the page's own
/// module. `body` is the page's markup, its header included.
pub(crate) fn shell(lang: &str, title: &str, script: &str, body: &str) -> String {
    let html_lang = if lang == "pt" { "pt-BR" } else { "en" };
    let script = if script.is_empty() {
        String::new()
    } else {
        format!("<script type=\"module\" src=\"{script}\"></script>\n")
    };
    format!(
        "<!doctype html>\n<html lang=\"{html_lang}\" data-lang=\"{lang}\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"color-scheme\" content=\"light dark\">\n<title>{title}</title>\n\
         <link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">\n\
         <link rel=\"stylesheet\" href=\"/style.css\">\n<script src=\"/ui/theme.js\"></script>\n{script}\
         </head>\n<body>\n{}\n</body>\n</html>\n",
        body.replace("{{VERSION}}", env!("CARGO_PKG_VERSION"))
    )
}

/// What every page loads besides its own script: one stylesheet, the
/// shared module, its texts (`ui/i18n.json`, the one source of them) and the
/// theme. No secret in any of them, so the web panel serves them to anyone.
pub(crate) fn assets<S: Clone + Send + Sync + 'static>() -> Router<S> {
    use axum::routing::get;
    pub(super) const JS: &str = "text/javascript; charset=utf-8";
    static I18N_JS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "export default {};\n",
            include_str!("ui/i18n.json").trim_end()
        )
    });
    let asset = |kind: &'static str, body: &'static str| {
        get(move |headers: HeaderMap| async move { static_file(&headers, kind, body) })
    };
    Router::new()
        .route(
            "/style.css",
            asset("text/css; charset=utf-8", include_str!("ui/style.css")),
        )
        .route("/ui/core.js", asset(JS, include_str!("ui/core.js")))
        .route("/ui/net.js", asset(JS, include_str!("ui/net.js")))
        .route(
            "/ui/repeat-env.js",
            asset(JS, include_str!("ui/repeat-env.js")),
        )
        .route("/favicon.svg", get(favicon))
        .route("/favicon.ico", get(favicon))
        .route("/ui/theme.js", asset(JS, include_str!("ui/theme.js")))
        .route("/ui/i18n.js", asset(JS, I18N_JS.as_str()))
}

pub(crate) async fn favicon(headers: HeaderMap) -> Response {
    static_file(&headers, "image/svg+xml", include_str!("favicon.svg"))
}

/// Every asset `assets` serves: the web panel lets them through its gate.
pub(crate) const ASSETS: [&str; 8] = [
    "/favicon.svg",
    "/favicon.ico",
    "/ui/repeat-env.js",
    "/ui/net.js",
    "/style.css",
    "/ui/core.js",
    "/ui/theme.js",
    "/ui/i18n.js",
];

pub(super) async fn page(State(monitor): State<Arc<Monitor>>) -> Html<String> {
    let lang = if pt() { "pt" } else { "en" };
    let web = if monitor.is_web() {
        r#"<a id="web-link" href="/web"></a> <a id="beats-link" href="/beats"></a> <a id="apps-link" href="/apps"></a> <a id="share-link" href="/share"></a>"#
    } else {
        ""
    };
    Html(shell(
        lang,
        "ShuR monitor",
        "/app.js",
        &include_str!("page.html").replace("{{WEB_NAV}}", web),
    ))
}

#[derive(Deserialize)]
pub(super) struct LangQuery {
    pub(super) lang: Option<String>,
}

/// In the page's language: `?lang=` from its EN/PT button, else the worker's.
pub(super) async fn docs(
    axum::extract::Query(query): axum::extract::Query<LangQuery>,
) -> Html<String> {
    let pt = query.lang.as_deref().map_or_else(pt, |lang| lang == "pt");
    let body = if pt {
        include_str!("docs.pt.html")
    } else {
        include_str!("docs.en.html")
    };
    Html(shell(
        if pt { "pt" } else { "en" },
        "ShuR monitor: docs",
        "/ui/core.js",
        &body
            .replace("{{SOURCE}}", SOURCE_URL)
            .replace("{{PORT}}", &PORT.to_string()),
    ))
}

// ---------------------------------------------------------------------------
// The page How to (0.4.10): what people do most, a snippet for each and its
// page in the repository

pub(super) async fn guides_page() -> Html<String> {
    let lang = if pt() { "pt" } else { "en" };
    Html(shell(
        lang,
        "ShuR monitor: how to",
        "/guides.js",
        include_str!("guides.html"),
    ))
}

pub(super) async fn guides_js(headers: HeaderMap) -> Response {
    static_file(
        &headers,
        "text/javascript; charset=utf-8",
        include_str!("guides.js"),
    )
}

/// `web`: whether this monitor is the panel the snippets name.
pub(super) async fn guides_list(State(monitor): State<Arc<Monitor>>) -> Json<Value> {
    Json(json!({"ok": true, "web": monitor.is_web(), "guides": crate::guides::all()}))
}

// ---------------------------------------------------------------------------
// The secrets page (0.2.61): the Values and the servers' tokens, for the
// person who saved them, one at a time and only when asked

pub(super) async fn secrets_page() -> Html<String> {
    let lang = if pt() { "pt" } else { "en" };
    Html(shell(
        lang,
        "ShuR monitor: secrets",
        "/secrets.js",
        include_str!("secrets.html"),
    ))
}

pub(super) async fn secrets_js(headers: HeaderMap) -> Response {
    static_file(
        &headers,
        "text/javascript; charset=utf-8",
        include_str!("secrets.js"),
    )
}

/// What a value looks like without showing it: its length, and whether it
/// has spaces at its ends or a line break, the usual paste gone wrong.
pub(super) fn shape(value: &str) -> Value {
    json!({
        "length": value.chars().count(),
        "edges": value.trim() != value,
        "lines": value.trim().contains(['\n', '\r']),
    })
}

/// `GET /api/secrets`: the names, never a value.
pub(super) async fn secrets_list(State(monitor): State<Arc<Monitor>>) -> Response {
    let book = monitor.book.lock().expect("book");
    let with = |mut v: Value, name: &str, value: &str| {
        let shape = shape(value);
        v["name"] = json!(name);
        for key in ["length", "edges", "lines"] {
            v[key] = shape[key].clone();
        }
        v
    };
    let servers: Vec<Value> = book
        .servers
        .iter()
        .map(|s| with(json!({"url": s.url}), &s.name, &s.token))
        .collect();
    let values: Vec<Value> = book
        .kv
        .iter()
        .map(|(name, value)| with(json!({}), name, value))
        .collect();
    Json(json!({"ok": true, "servers": servers, "values": values})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RevealForm {
    pub(super) kind: String,
    /// Not asked of `all` (#116).
    #[serde(default)]
    pub(super) name: String,
}

/// `POST /api/secrets/reveal`: one Value (`kv`), one server's token
/// (`server`), or `all` of them as JSON for an orchestrator. Each is a line
/// in the monitor's log with what was shown, never the value; on the web
/// panel the access log has the request too.
pub(super) async fn reveal_secret(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<RevealForm>,
) -> Response {
    let book = monitor.book.lock().expect("book").clone();
    let value = match form.kind.as_str() {
        "kv" => book.kv.get(&form.name).map(|v| json!(v)),
        "server" => book
            .servers
            .iter()
            .find(|s| s.name == form.name)
            .map(|s| json!(s.token)),
        "all" => Some(json!({
            "servers": book.servers.iter().map(|s| (s.name.clone(), json!({"url": s.url, "token": s.token}))).collect::<serde_json::Map<String, Value>>(),
            "values": book.kv,
        })),
        _ => return refused(StatusCode::BAD_REQUEST, "kind is kv, server or all"),
    };
    let Some(value) = value else {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no {} named {:?}", form.kind, form.name),
        );
    };
    if let Some(log) = &monitor.log {
        log.raw(&format!(
            "monitor: secret shown: {} {}",
            form.kind,
            form.name.chars().take(64).collect::<String>()
        ));
    }
    Json(json!({"ok": true, "value": value})).into_response()
}

macro_rules! page_script {
    ($name:literal) => {
        (
            concat!("/page/", $name, ".js"),
            include_str!(concat!("page/", $name, ".js")),
        )
    };
}

/// The parts of `/app.js`, which imports them all: behind the same gate as
/// the page, so none of them is in `ASSETS`.
pub(crate) const PAGE_SCRIPTS: [(&str, &str); 19] = [
    page_script!("actions"),
    page_script!("admin"),
    page_script!("burst"),
    page_script!("desktop"),
    page_script!("ended"),
    page_script!("files"),
    page_script!("fleet"),
    page_script!("log"),
    page_script!("notices"),
    page_script!("permits"),
    page_script!("push"),
    page_script!("relays"),
    page_script!("repeat_edit"),
    page_script!("repeats"),
    page_script!("scripts"),
    page_script!("server"),
    page_script!("snapshot"),
    page_script!("state"),
    page_script!("tasks"),
];

pub(super) fn page_scripts() -> Router<Arc<Monitor>> {
    PAGE_SCRIPTS
        .into_iter()
        .fold(Router::new(), |routes, (path, body)| {
            routes.route(
                path,
                axum::routing::get(move |headers: HeaderMap| async move {
                    static_file(&headers, "text/javascript; charset=utf-8", body)
                }),
            )
        })
}

pub(super) async fn app_js(headers: HeaderMap) -> Response {
    static_file(
        &headers,
        "text/javascript; charset=utf-8",
        include_str!("app.js"),
    )
}
