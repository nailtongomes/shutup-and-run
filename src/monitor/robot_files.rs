//! The card **Robots' files** (1.1.0): the folders a server keeps for its
//! robots (`src/robotfiles.rs`), read and changed only when the person asks.
//! A file passes through and is kept nowhere here. For the owner alone: no
//! agent, no client's link and no key has these routes.

use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FilesForm {
    name: String,
    /// The robot whose folder it is, or the shared one.
    robot: Option<String>,
    #[serde(default)]
    shared: bool,
    path: Option<String>,
}

/// The same for one robot's folder, or one file or folder of it.
pub(super) fn of_robot(route: &str, robot: &str, path: &str) -> String {
    let form = FilesForm {
        name: String::new(),
        robot: Some(robot.into()),
        shared: false,
        path: Some(path.into()),
    };
    asked(route, &form)
}

/// The path of a server's route with who and what in its query; the server
/// is who judges them.
fn asked(route: &str, form: &FilesForm) -> String {
    let mut url = reqwest::Url::parse("http://x/").expect("a fixed URL");
    url.set_path(route);
    {
        let mut query = url.query_pairs_mut();
        if let Some(robot) = &form.robot {
            query.append_pair("robot", robot);
        }
        if form.shared {
            query.append_pair("shared", "true");
        }
        if let Some(path) = form.path.as_deref().filter(|path| !path.is_empty()) {
            query.append_pair("path", path);
        }
    }
    format!("{}?{}", url.path(), url.query().unwrap_or_default())
}

/// `GET /v1/files`: the size and the last run of each folder.
pub(super) async fn summary(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NameForm>,
) -> Response {
    relay(
        &monitor,
        &form.name,
        reqwest::Method::GET,
        "/v1/files",
        None,
    )
    .await
}

/// What a server says of its own setting (1.3.0), and a change of it. A
/// server before that has no such route: `404` with no code of ours.
pub(super) async fn settings(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NameForm>,
) -> Response {
    let route = "/v1/files/settings";
    relay(&monitor, &form.name, reqwest::Method::GET, route, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SetForm {
    name: String,
    on: bool,
    max: String,
    days: u64,
}

pub(super) async fn set(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<SetForm>,
) -> Response {
    let route = "/v1/files/settings";
    let body = json!({"on": form.on, "max": form.max, "days": form.days});
    relay(
        &monitor,
        &form.name,
        reqwest::Method::PUT,
        route,
        Some(body),
    )
    .await
}

pub(super) async fn list(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<FilesForm>,
) -> Response {
    let path = asked("/v1/files/list", &form);
    relay(&monitor, &form.name, reqwest::Method::GET, &path, None).await
}

pub(super) async fn give(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<FilesForm>,
) -> Response {
    let path = asked("/v1/files/file", &form);
    monitor.take(&form.name, &path, None).await
}

pub(super) async fn delete(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<FilesForm>,
) -> Response {
    let path = asked("/v1/files", &form);
    relay(&monitor, &form.name, reqwest::Method::DELETE, &path, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeletedForm {
    name: String,
    id: String,
    /// Back where it was, or gone for good.
    back: bool,
}

/// What was deleted in the last days (1.8.0), by the id its server gave it.
pub(super) async fn deleted(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<DeletedForm>,
) -> Response {
    if form.id.is_empty() || !form.id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return refused(StatusCode::NOT_FOUND, "nothing deleted has that id");
    }
    let path = format!("/v1/files/deleted/{}", form.id);
    let method = match form.back {
        true => reqwest::Method::POST,
        false => reqwest::Method::DELETE,
    };
    relay(&monitor, &form.name, method, &path, None).await
}

/// A whole folder as one zip (1.8.0).
pub(super) async fn zip(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<FilesForm>,
) -> Response {
    let path = asked("/v1/files/zip", &form);
    monitor.take(&form.name, &path, None).await
}

impl Monitor {
    /// The robots with a folder on a server, or what is in one, for an agent.
    pub(crate) async fn robot_folders(
        &self,
        server: &str,
        of: Option<(&str, &str)>,
    ) -> Result<(u16, Value), String> {
        let path = match of {
            Some((robot, path)) => of_robot("/v1/files/list", robot, path),
            None => "/v1/files".into(),
        };
        self.get_json(server, &path).await
    }

    /// A file of a robot's folder, or a folder of it as a zip, for a link of
    /// the web panel.
    pub(crate) async fn robot_file(
        &self,
        server: &str,
        robot: &str,
        path: &str,
        zip: bool,
    ) -> Response {
        let route = match zip {
            true => "/v1/files/zip",
            false => "/v1/files/file",
        };
        self.take(server, &of_robot(route, robot, path), None).await
    }
}

/// The body is the file, on its way to the server as it arrives; who and
/// what are in the query.
pub(super) async fn put(
    State(monitor): State<Arc<Monitor>>,
    axum::extract::Query(form): axum::extract::Query<FilesForm>,
    request: Request,
) -> Response {
    let length = request.headers().get(header::CONTENT_LENGTH);
    let length = length.and_then(|length| length.to_str().ok()?.parse().ok());
    let Some(length) = length else {
        return refused(StatusCode::LENGTH_REQUIRED, "say the file's size");
    };
    let path = asked("/v1/files/file", &form);
    let body = request.into_body();
    monitor.send_file(&form.name, &path, length, body).await
}

impl Monitor {
    /// A file goes to `path` of a server as it arrives here.
    pub(crate) async fn send_file(
        &self,
        name: &str,
        path: &str,
        length: u64,
        body: axum::body::Body,
    ) -> Response {
        let Some(server) = self.server(name) else {
            return refused(StatusCode::NOT_FOUND, format!("no server named {name:?}"));
        };
        if let Some(answer) = self.stopped(&server.name) {
            return answer;
        }
        let client = match client(&server.url, &server.fingerprint, Arc::new(Mutex::new(None))) {
            Ok(client) => client,
            Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
        };
        let sent = client
            .put(format!("{}{path}", server.url))
            .bearer_auth(&server.token)
            .header(reqwest::header::CONTENT_LENGTH, length)
            .timeout(OUTPUT_TIMEOUT)
            .body(reqwest::Body::wrap_stream(body.into_data_stream()))
            .send()
            .await;
        let (status, body) = match sent {
            Ok(answer) => {
                let status = answer.status().as_u16();
                (status, answer.json::<Value>().await.unwrap_or(Value::Null))
            }
            Err(e) => {
                // Never the address, whose query has the file's name.
                let e = e.without_url();
                return refused(StatusCode::BAD_GATEWAY, format!("not sent: {e}"));
            }
        };
        let ok = (200..300).contains(&status);
        let code = match status {
            401 => Some(TOKEN_REJECTED),
            403 if body.is_null() => Some(BANNED),
            _ => None,
        };
        if let Some(code) = code {
            let route = path.split('?').next().unwrap_or_default();
            self.mark(&server.name, code, route.into());
        }
        let own = body["code"].as_str();
        let own = own.filter(|code| crate::robotfiles::CODES.contains(code));
        Json(json!({
            "ok": ok,
            "status": status,
            "error": (!ok).then(|| error_text(&serde_json::to_vec(&body).unwrap_or_default())),
            "code": code,
            "hint": code.or(own).map(crate::hints::hint),
            "answer": body,
        }))
        .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{prepared, server_harness, WORKER};
    use crate::monitor::tests::{answer, local, temp_dir};
    use axum::body::Body;
    use tower::ServiceExt;

    /// The whole router of a server behind the monitor's: a file goes and
    /// comes back whole, and a robot that runs is left alone.
    #[tokio::test]
    async fn a_robots_files_pass_through() {
        let dir = temp_dir("robot-files");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let on = format!(
            "robot_files = true\nrobot_files_dir = '{}'",
            dir.join("storage").display()
        );
        let off = on.replace("true", "false").replace("storage", "storage-b");
        let (a, b) = (server_harness(2, &on), server_harness(2, &off));
        for (name, h) in [("vm-1", &a), ("vm-2", &b)] {
            prepared(&h.app, WORKER).await;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let served = h.app.clone();
            tokio::spawn(async move { axum::serve(listener, served).await });
            let add = json!({"name": name, "url": url, "token": "test-token-value-ok"});
            answer(&app, local("POST", "/api/servers", Some(add))).await;
        }
        let ask = |path: &str, body: Value| answer(&app, local("POST", path, Some(body)));
        let put = |query: &str, body: Vec<u8>| {
            let mut request = local("POST", &format!("/api/files/put?name=vm-1&{query}"), None);
            request
                .headers_mut()
                .insert(header::CONTENT_LENGTH, body.len().into());
            *request.body_mut() = Body::from(body);
            answer(&app, request)
        };
        let (_, off) = ask("/api/files", json!({"name": "vm-2"})).await;
        assert_eq!(
            (&off["ok"], &off["answer"]["code"]),
            (&json!(false), &json!("FILES_OFF")),
            "{off}"
        );
        assert!(off["hint"].is_string());
        // Turned on from here, and never from the machine.
        let set = |max: &str| json!({"name": "vm-2", "on": true, "max": max, "days": 30});
        let (_, bad) = ask("/api/files/set", set("100m")).await;
        assert_eq!(bad["answer"]["code"], "FILES_SETTING_INVALID", "{bad}");
        assert!(bad["hint"].is_string());
        let (_, now) = ask("/api/files/set", set("600m")).await;
        assert_eq!(now["answer"]["on"], true, "{now}");
        let (_, now) = ask("/api/files", json!({"name": "vm-2"})).await;
        assert_eq!(now["answer"]["limit_bytes"], 600 << 20, "{now}");
        let (_, now) = ask("/api/files/settings", json!({"name": "vm-2"})).await;
        assert_eq!(now["answer"]["max"], "600m", "{now}");

        let big: Vec<u8> = (0..900_000u32).map(|n| n as u8).collect();
        let (_, sent) = put("shared=true&path=tabelas/pre%C3%A7os.csv", big.clone()).await;
        assert_eq!(sent["ok"], true, "{sent}");
        let one = json!({"name": "vm-1", "shared": true, "path": "tabelas/preços.csv"});
        let request = local("POST", "/api/files/file", Some(one));
        let got = app.clone().oneshot(request).await.unwrap();
        assert_eq!(got.headers()["content-disposition"], "attachment");
        let got = axum::body::to_bytes(got.into_body(), 1 << 20)
            .await
            .unwrap();
        assert!(got == big, "{} bytes", got.len());
        let (_, bad) = put("robot=ACME-1&path=../x", b"x".to_vec()).await;
        assert_eq!(bad["answer"]["code"], "FILES_BAD_NAME", "{bad}");

        // The first look at every folder, as a service that starts does.
        a.launcher.watch_files(true).await;
        let (_, sent) = put("robot=ACME-1&path=checkpoint", b"41".to_vec()).await;
        assert_eq!(sent["ok"], true, "{sent}");
        let repeat = json!({"image": WORKER, "files": true, "env": {"COMPUTERNAME": "ACME-1"},
            "repeat": {"after_secs": 60}});
        let post = reqwest::Method::POST;
        let made = monitor.call_json("vm-1", post, "/v1/jobs", Some(repeat));
        let made = made.await.unwrap().1;
        assert!(made["id"].is_string(), "{made}");
        crate::repeat::pass(&a.launcher).await;
        a.launcher.settled().await;
        let (_, seen) = ask("/api/files", json!({"name": "vm-1"})).await;
        let robot = &seen["answer"]["robots"][0];
        assert_eq!(
            (&robot["name"], &robot["files"]),
            (&json!("ACME-1"), &json!(1))
        );
        assert!(robot["job"].is_string(), "{seen}");
        let gone = json!({"name": "vm-1", "robot": "ACME-1"});
        let (_, busy) = ask("/api/files/delete", gone).await;
        assert_eq!(busy["answer"]["code"], "FILES_IN_USE");
        assert!(busy["hint"].is_string());
        let (_, seen) = ask(
            "/api/files/list",
            json!({"name": "vm-1", "robot": "ACME-1"}),
        )
        .await;
        assert_eq!(seen["answer"]["entries"][0]["name"], "checkpoint");

        // 1.8.0: a folder whole, and what was deleted back for some days.
        let zip = json!({"name": "vm-1", "shared": true, "path": "tabelas"});
        let request = local("POST", "/api/files/zip", Some(zip));
        let got = app.clone().oneshot(request).await.unwrap();
        assert_eq!(got.headers()["content-type"], "application/octet-stream");
        let got = axum::body::to_bytes(got.into_body(), 1 << 20).await;
        assert!(got.unwrap().starts_with(b"PK"));
        let gone = json!({"name": "vm-1", "shared": true, "path": "tabelas/preços.csv"});
        let (_, said) = ask("/api/files/delete", gone).await;
        assert_eq!(said["ok"], true, "{said}");
        // Kept, or gone with a disk that is nearly full where this runs.
        if let Some(id) = said["answer"]["id"].as_str() {
            let (_, seen) = ask("/api/files", json!({"name": "vm-1"})).await;
            assert_eq!(seen["answer"]["deleted"][0]["id"], *id, "{seen}");
            let one = |back: bool| json!({"name": "vm-1", "id": id, "back": back});
            let (_, back) = ask("/api/files/deleted", one(true)).await;
            assert_eq!(back["answer"]["restored"], true, "{back}");
            let (_, again) = ask("/api/files/deleted", one(false)).await;
            assert_eq!(again["ok"], false, "{again}");
        }
        let odd = json!({"name": "vm-1", "id": "../x", "back": false});
        let (status, _) = ask("/api/files/deleted", odd).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        assert!(b.launcher.store().repeats().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
