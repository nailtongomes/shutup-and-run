//! **Permissions** of a server's card (1.4.0): what the server lets its
//! token's holder do (`src/permits.rs`), read and changed only when the
//! person asks. The administrator's alone: no agent, no client's link and no
//! key has these routes.

use super::*;

const ROUTE: &str = "/v1/permissions";

/// A server before 1.4.0 has no such route: `404` with no code of ours.
pub(super) async fn read(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NameForm>,
) -> Response {
    relay(&monitor, &form.name, reqwest::Method::GET, ROUTE, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SetForm {
    name: String,
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
    #[serde(default)]
    force: bool,
    remote_restart: Option<bool>,
    desktop_view: Option<bool>,
}

pub(super) async fn set(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<SetForm>,
) -> Response {
    let body = json!({"add": form.add, "remove": form.remove, "force": form.force,
        "remote_restart": form.remote_restart, "desktop_view": form.desktop_view});
    let put = reqwest::Method::PUT;
    relay(&monitor, &form.name, put, ROUTE, Some(body)).await
}

/// The list this panel left there: no news when a reading shows it.
pub(super) fn noted(monitor: &Monitor, server: &str, path: &str, answer: &Value) {
    if let (true, Some(tag)) = (path == ROUTE, answer["tag"].as_str()) {
        let now = crate::status::now_unix();
        let mut observe = monitor.observe.lock().expect("observe");
        observe.allowlist_set(server, tag, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::server_harness;
    use crate::monitor::tests::{answer, local, temp_dir};

    #[tokio::test]
    async fn an_image_is_let_in_from_here_and_is_no_news() {
        let dir = temp_dir("permits");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let h = server_harness(2, "");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = h.app.clone();
        tokio::spawn(async move { axum::serve(listener, served).await });
        let ask = |path: &str, body: Value| answer(&app, local("POST", path, Some(body)));
        let add = json!({"name": "vm-1", "url": url, "token": "test-token-value-ok"});
        ask("/api/servers", add).await;
        let found = || {
            let view = monitor.observation(crate::hints::Lang::En);
            view["findings"].to_string()
        };
        monitor.poll_all().await;
        let (_, now) = ask("/api/permissions", json!({"name": "vm-1"})).await;
        assert_eq!(now["answer"]["allowlist"][0], "alpine", "{now}");
        let new = json!({"name": "vm-1", "add": ["ghcr.io/acme/robot"]});
        let (_, now) = ask("/api/permissions/set", new).await;
        assert_eq!(now["ok"], true, "{now}");
        monitor.poll_all().await;
        assert!(!found().contains("OBSERVE_ALLOWLIST_CHANGED"));
        let bad = json!({"name": "vm-1", "add": ["ghcr.io/*"]});
        let (_, said) = ask("/api/permissions/set", bad).await;
        assert_eq!(said["answer"]["code"], "PERMISSION_INVALID", "{said}");
        assert!(said["hint"].is_string());
        // Whoever else has the token.
        let client = reqwest::Client::new();
        let put = client.put(format!("{url}/v1/permissions"));
        let put = put.bearer_auth("test-token-value-ok");
        let put = put.json(&json!({"add": ["ghcr.io/other/thing"]}));
        assert!(put.send().await.unwrap().status().is_success());
        monitor.poll_all().await;
        assert!(found().contains("OBSERVE_ALLOWLIST_CHANGED"), "{}", found());
        let _ = std::fs::remove_dir_all(dir);
    }
}
