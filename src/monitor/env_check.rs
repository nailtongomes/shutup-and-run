//! Explicit diagnostic job. Values follow the normal numbering/KV path;
//! only keyed, short-lived fingerprints leave its environment.
use super::*;
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
const KEY: &str = "SHUR_ENV_PROBE_KEY";
const SCRIPT: &str = r#"import os,sys,json,hmac,hashlib
key=bytes.fromhex(os.environ.pop('SHUR_ENV_PROBE_KEY'))
out={}
for name in json.loads(sys.argv[1]):
    v=os.environb.get(name.encode('utf-8'))
    out[name]=None if v is None else hmac.new(key,v,hashlib.sha256).hexdigest()
print('SHUR_ENV_CHECK='+json.dumps(out,sort_keys=True),flush=True)
"#;
#[derive(Clone)]
pub(super) struct Pending {
    server: Server,
    at: i64,
    expected: BTreeMap<String, String>,
}
pub(super) fn expire(monitor: &Monitor) {
    let now = crate::status::now_unix();
    monitor
        .probes
        .lock()
        .expect("probes")
        .retain(|_, p| now - p.at < 300);
}
fn fingerprint(key: &[u8], value: &[u8]) -> String {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), value)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Form {
    name: String,
    request: Value,
}

pub(super) async fn start(State(monitor): State<Arc<Monitor>>, Json(form): Json<Form>) -> Response {
    let Some(server) = monitor.server(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if let Some(response) = monitor.stopped(&form.name) {
        return response;
    }
    let now = crate::status::now_unix();
    {
        let mut probes = monitor.probes.lock().expect("probes");
        probes.retain(|_, p| now - p.at < 300);
        if probes.len() >= 32 {
            return refused(
                StatusCode::TOO_MANY_REQUESTS,
                "too many environment checks; wait five minutes",
            );
        }
    }
    let kv = monitor.book.lock().expect("book").kv.clone();
    let request = match with_kv(&numbered(&form.request, 1, &run_id(now)), &kv) {
        Ok(r) => r,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let Some(env) = request["env"].as_object() else {
        return refused(StatusCode::BAD_REQUEST, "env must be an object");
    };
    if env.is_empty()
        || env.len() > 100
        || env.contains_key(KEY)
        || env.values().any(|v| !v.is_string())
    {
        return refused(
            StatusCode::BAD_REQUEST,
            "check 1 to 100 string variables; SHUR_ENV_PROBE_KEY is reserved",
        );
    }
    // Linux only: os.environb compares bytes without normalizing whitespace.
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(c) => c,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    if request["image"]
        .as_str()
        .is_none_or(|image| image.starts_with("http:") || image.starts_with("https:"))
        || mentions(&request, WATCH)
    {
        return refused(
            StatusCode::BAD_REQUEST,
            "choose a Linux image with python3 and no watch placeholder",
        );
    }
    let health = match call(&client, &server, reqwest::Method::GET, "/health", &seen).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok(),
        Err(Fail::Stop(code, detail)) => {
            monitor.mark(&form.name, code, detail);
            return refused(StatusCode::BAD_GATEWAY, "server authentication stopped");
        }
        Err(_) => return refused(StatusCode::BAD_GATEWAY, "server health unavailable"),
    };
    if !health
        .as_ref()
        .is_some_and(|h| h["machine"]["profile"] == "server")
    {
        return refused(
            StatusCode::BAD_REQUEST,
            "environment checks require a responding Linux server",
        );
    }
    let mut key = [0u8; 32];
    if SystemRandom::new().fill(&mut key).is_err() {
        return refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "random source unavailable",
        );
    }
    let expected = env
        .iter()
        .map(|(n, v)| {
            (
                n.clone(),
                fingerprint(&key, v.as_str().expect("checked").as_bytes()),
            )
        })
        .collect();
    let names: Vec<&String> = env.keys().collect();
    let mut probe = json!({"image": request["image"], "env": env, "timeout_secs": 30,
        "job_key": format!("env-check-{}", run_id(now)),
        "command": ["python3", "-c", SCRIPT, serde_json::to_string(&names).expect("names")]});
    probe["env"][KEY] = json!(key.iter().map(|b| format!("{b:02x}")).collect::<String>());
    for field in ["cpu", "memory", "shm"] {
        if let Some(v) = request.get(field) {
            probe[field] = v.clone();
        }
    }
    let answer = send(
        &client,
        &server,
        reqwest::Method::POST,
        "/v1/jobs",
        Some(&probe),
        &seen,
    )
    .await;
    match answer {
        Ok((202, _, body)) => {
            let id = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v["id"].as_str().map(String::from));
            let Some(id) = id.filter(|id| job_id_ok(id)) else { return refused(StatusCode::BAD_GATEWAY, "invalid diagnostic job response"); };
            monitor.probes.lock().expect("probes").insert(id.clone(), Pending { server, at: now, expected });
            Json(json!({"ok": true, "id": id, "state": "pending", "expires_in": 300})).into_response()
        },
        Ok((status, retry, body)) => (StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), Json(json!({"ok": false, "code": SERVER_ERROR, "error": error_text(&body), "upstream_status": status, "retry_after": retry}))).into_response(),
        Err(Fail::Stop(code, _)) | Err(Fail::Keep(code, _)) => {
            if code == TOKEN_REJECTED || code == BANNED { monitor.mark(&form.name, code, "environment check".into()); }
            refused(StatusCode::BAD_GATEWAY, "could not confirm diagnostic submission; inspect jobs before retrying")
        }
    }
}
fn compare(expected: &BTreeMap<String, String>, logs: &str) -> Option<Value> {
    let result = logs
        .lines()
        .find_map(|line| line.strip_prefix("SHUR_ENV_CHECK="))?;
    let actual: BTreeMap<String, Option<String>> = serde_json::from_str(result).ok()?;
    Some(json!(expected
        .iter()
        .map(|(name, want)| {
            let state = match actual.get(name) {
                Some(Some(got)) if got == want => "equal",
                Some(Some(_)) => "different",
                _ => "missing",
            };
            json!({"name": name, "state": state})
        })
        .collect::<Vec<_>>()))
}
pub(super) async fn result(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    expire(&monitor);
    let pending = monitor
        .probes
        .lock()
        .expect("probes")
        .get(&form.id)
        .cloned();
    let Some(pending) =
        pending.filter(|p| p.server.name == form.name && crate::status::now_unix() - p.at < 300)
    else {
        return refused(
            StatusCode::NOT_FOUND,
            "check expired or unknown; no values retained",
        );
    };
    let Some(server) = monitor.server(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if server.url != pending.server.url
        || server.token != pending.server.token
        || server.fingerprint != pending.server.fingerprint
    {
        return refused(StatusCode::CONFLICT, "server identity changed");
    }
    if let Some(response) = monitor.stopped(&form.name) {
        return response;
    }
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(c) => c,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let answer = call(
        &client,
        &server,
        reqwest::Method::GET,
        &format!("/v1/jobs/{}?logs=true", form.id),
        &seen,
    )
    .await;
    match answer {
        Ok(body) => {
            let job: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            if job["status"] == "running" {
                return Json(json!({"ok":true,"state":"pending"})).into_response();
            }
            if job["status"] != "exited" || job["exit_code"] != 0 {
                return refused(StatusCode::UNPROCESSABLE_ENTITY, "diagnostic failed: image needs python3; prepare it and inspect job status (no secret values are returned)");
            }
            let Some(variables) = compare(&pending.expected, job["logs"].as_str().unwrap_or(""))
            else {
                return refused(
                    StatusCode::BAD_GATEWAY,
                    "diagnostic produced no valid result",
                );
            };
            Json(json!({"ok":true,"state":"complete","variables":variables})).into_response()
        }
        Err(Fail::Stop(code, _)) | Err(Fail::Keep(code, _)) => {
            if code == TOKEN_REJECTED || code == BANNED {
                monitor.mark(&form.name, code, "environment check".into());
            }
            refused(
                StatusCode::BAD_GATEWAY,
                "diagnostic result unavailable; check again without submitting another job",
            )
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_bytes_without_returning_values_or_fingerprints() {
        let key = b"ephemeral test key";
        let values = [" x \r\n", "a=b$'\"\\", "ação🔑", ""];
        let expected: BTreeMap<_, _> = values
            .iter()
            .enumerate()
            .map(|(i, v)| (format!("V{i}"), fingerprint(key, v.as_bytes())))
            .collect();
        let mut actual = expected.clone();
        actual.insert("V0".into(), fingerprint(key, b"x"));
        actual.remove("V1");
        let result = compare(
            &expected,
            &format!("SHUR_ENV_CHECK={}", serde_json::to_string(&actual).unwrap()),
        )
        .unwrap();
        assert_eq!(result[0]["state"], "different");
        assert_eq!(result[1]["state"], "missing");
        assert_eq!(result[2]["state"], "equal");
        assert_eq!(result[3]["state"], "equal");
        for digest in expected.values() {
            assert!(!result.to_string().contains(digest));
        }
    }
}
