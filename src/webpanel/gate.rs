//! Every request comes by here: whose it is, whether the page it came from
//! may ask, and the line in the access log.

use super::*;

/// Every request: who it is, whether it may, and the line of the log.
/// The largest body read for the access log's target: a snapshot is not.
pub(super) const TARGET_MAX_BYTES: usize = 256 * 1024;

/// What an action of the administrator is on, for the access log: the names
/// in its body, by the few fields that only ever hold a name or an id, never
/// a value, a token, a request or an address.
pub(super) async fn target_of(monitor: &Monitor, request: Request) -> (Request, Option<String>) {
    if ["/api/files/put", "/api/web/share/put"].contains(&request.uri().path()) {
        // The body is a file (1.1.0): who and where are in the query.
        let url = reqwest::Url::parse("http://x/").expect("a fixed URL");
        let asked = request.uri().query().unwrap_or_default();
        let asked = url.join(&format!("?{asked}"));
        let mut body = json!({});
        for (key, value) in asked.iter().flat_map(|url| url.query_pairs()) {
            match key.as_ref() {
                "name" | "robot" | "server" => body[key.as_ref()] = json!(value),
                "shared" => body["shared"] = json!(value == "true"),
                _ => {}
            }
        }
        let target = target_in(monitor, &body);
        return (request, target);
    }
    let length = axum::body::HttpBody::size_hint(request.body()).upper();
    if request.method() != Method::POST
        || length.is_none_or(|n| n == 0 || n > TARGET_MAX_BYTES as u64)
    {
        return (request, None);
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, TARGET_MAX_BYTES).await else {
        // Cut on its way: the route gets nothing to act on.
        return (Request::from_parts(parts, axum::body::Body::empty()), None);
    };
    let target = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|body| target_in(monitor, &body));
    (
        Request::from_parts(parts, axum::body::Body::from(bytes)),
        target,
    )
}

pub(super) fn target_in(monitor: &Monitor, body: &Value) -> Option<String> {
    let plain = |v: &Value| {
        v.as_str()
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .map(|s| s.chars().take(80).collect::<String>())
    };
    let mut said: Vec<String> = ["relay", "server", "name", "robot"]
        .iter()
        .filter_map(|key| plain(&body[*key]))
        .collect();
    if let Some(id) = plain(&body["id"]) {
        let name = body["name"]
            .as_str()
            .and_then(|server| monitor.name_of(server, &id))
            .and_then(|name| plain(&json!(name)));
        let id: String = id.chars().take(12).collect();
        said.push(match name {
            Some(name) => format!("{name} ({id})"),
            None => id,
        });
    }
    said.extend(plain(&body["to"]).map(|to| format!("→ {to}")));
    said.extend(plain(&body["copy"]));
    for key in ["names", "ids"] {
        let all = body[key].as_array().into_iter().flatten();
        said.extend(all.filter_map(plain).take(20));
    }
    if let Some(on) = body["draining"].as_bool() {
        said.push(if on { "pause" } else { "resume" }.into());
    }
    if let Some(act) = body["act"].as_str() {
        said.extend(
            ["back", "keep", "close"]
                .iter()
                .find(|known| **known == act)
                .map(|a| a.to_string()),
        );
    }
    if body["edit"].is_object() {
        said.push("edit".into());
    }
    // Permissions (1.4.0): an image or a script's address, which has no
    // query and no login in it; what is not one is not written.
    for (key, sign) in [("add", "+"), ("remove", "-")] {
        let all = body[key].as_array().into_iter().flatten();
        let named = |c: char| c.is_ascii_alphanumeric() || "._:/@-~".contains(c);
        let known = all.filter_map(Value::as_str).filter(|text| {
            let login = text.contains("//") && text.contains('@');
            !text.is_empty() && text.len() <= 200 && text.chars().all(named) && !login
        });
        said.extend(known.take(20).map(|text| format!("{sign}{text}")));
    }
    for key in ["remote_restart", "desktop_view"] {
        if let Some(on) = body[key].as_bool() {
            said.push(format!("{key} {}", if on { "on" } else { "off" }));
        }
    }
    // A file's name may be a client's: the robot, or the shared folder.
    for flag in ["restart", "preview", "replace", "shared"] {
        if body[flag] == true {
            said.push(flag.into());
        }
    }
    (!said.is_empty()).then(|| said.join(" · "))
}

pub(super) async fn gate(
    State(web): State<Arc<Web>>,
    mut request: Request,
    next: Next,
) -> Response {
    let now = crate::status::now_unix();
    let ip = web.client_ip(peer(&request), request.headers());
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    if let Some(screens) = &web.screens {
        // The screens' name never reaches the panel, even when the proxy is
        // pointed at the wrong port: a job's page would share its origin.
        if hosts(request.headers()).any(|h| h == screens.name.host) {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    request.extensions_mut().insert(ip);
    if path == "/beat" {
        // Signs of life (0.2.65): public, from scripts on other machines,
        // held by its own limits (`crate::beats`), never logged in.
        return next.run(request).await;
    }
    if path == "/api/run" || path.starts_with("/api/run/") {
        // A system that runs small scripts (0.4.10): its own key, asked by
        // the route, as `/mcp` below.
        return next.run(request).await;
    }
    if matches!(
        path.as_str(),
        "/mcp"
            | "/oauth/register"
            | "/oauth/token"
            | "/.well-known/oauth-protected-resource"
            | "/.well-known/oauth-protected-resource/mcp"
            | "/.well-known/oauth-authorization-server"
    ) {
        // An AI agent (0.3.10): its own key, asked by the route itself,
        // never a cookie; it sends no origin. And its app's sign-in.
        return next.run(request).await;
    }
    if method == Method::POST && !own_origin(request.headers()) {
        return refused(StatusCode::FORBIDDEN, "not from this panel's page");
    }
    let public = matches!(
        path.as_str(),
        "/login"
            | "/login.js"
            | "/view.js"
            | "/api/web/login"
            | "/oauth/authorize"
            | "/oauth.js"
            | "/api/oauth/ask"
            | "/print.js"
            | "/file.js"
            | "/download.js"
            | "/upload.js"
            | "/log.js"
    ) || monitor::ASSETS.contains(&path.as_str())
        || path.starts_with("/v/")
        || path.starts_with("/a/")
        || path.starts_with("/b/")
        || path.starts_with("/w/")
        || path.starts_with("/p/")
        || path.starts_with("/f/")
        || path.starts_with("/d/")
        || path.starts_with("/u/")
        || path.starts_with("/l/");
    if public {
        return next.run(request).await;
    }
    if path == "/view" || path.starts_with("/view/") {
        let secret = cookie(request.headers(), VIEW_COOKIE);
        let share = secret.and_then(|secret| web.share_of(secret, now));
        let Some(share) = share else {
            if path == "/view" {
                return Html(no_view_page(secret.map(|s| web.expired_at(s, now)))).into_response();
            }
            return refused(StatusCode::UNAUTHORIZED, "this link is no longer valid");
        };
        if path == "/view" {
            web.saw(&share.id, request.headers(), now);
            web.note(ip, request.headers(), &format!("link:{}", share.id), "view");
        } else if web.state_of(&share, now) != "live" {
            // Its server is another machine now, or is gone: nothing of it
            // reaches this client until the administrator confirms.
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "paused": true, "error": "this link is paused: its server changed, and its owner must confirm it"})),
            )
                .into_response();
        }
        request.extensions_mut().insert(Visitor::Client(share));
        return next.run(request).await;
    }
    let Some(key) = web.admin_session(request.headers(), now) else {
        if method == Method::GET && PAGES.contains(&path.as_str()) {
            // Back to the page asked for once signed in (0.4.8).
            let to = match path.as_str() {
                "/" => "/login".to_string(),
                page => format!("/login?to={page}"),
            };
            return Redirect::to(&to).into_response();
        }
        return refused(
            StatusCode::UNAUTHORIZED,
            "sign in with the credential at /login",
        );
    };
    if (method == Method::GET && PAGES.contains(&path.as_str())) || method == Method::POST {
        let what = if method == Method::POST {
            format!("POST {path}")
        } else {
            format!("GET {path}")
        };
        let target;
        (request, target) = target_of(&web.monitor, request).await;
        web.note_on(ip, request.headers(), "admin", &what, target.as_deref());
    }
    request.extensions_mut().insert(Visitor::Admin(key));
    next.run(request).await
}
