use super::*;

pub(crate) fn summary(state: &Value) -> Value {
    let now = state["now"].as_i64().unwrap_or_default();
    let mut attention = Vec::new();
    let (mut servers, mut online, mut total, mut paused, mut running, mut failing, mut scheduled) =
        (0, 0, 0, 0, 0, 0, 0);
    let (mut reporting, mut slots, mut used, mut free, mut excess) = (0, 0u64, 0u64, 0u64, 0);
    let (mut full, mut idle, mut draining, mut warning, mut overdue, mut missing, mut partial) =
        (0, 0, 0, 0, 0, 0, 0);
    for s in state["servers"].as_array().into_iter().flatten() {
        servers += 1;
        let h = &s["health"];
        let stale = s["stale"] == true || !s["code"].is_null() || h.is_null();
        let incomplete = s["repeats_failed"] == true
            || (h["repeats"].as_u64().unwrap_or_default() > 0
                && !s["repeats"]["repeats"].is_array());
        if !stale {
            missing += i32::from(incomplete);
            partial += i32::from(
                incomplete
                    || (s["ended_failed"] == true && s["ended_unsupported"] != true)
                    || s["diagnostics_failed"] == true,
            );
            if let (Some(n), Some(u), Some(f)) = (
                h["slots_total"].as_u64(),
                h["slots_used"].as_u64(),
                h["slots_free"].as_u64(),
            ) {
                reporting += 1;
                slots = slots.saturating_add(n);
                used = used.saturating_add(u);
                free = free.saturating_add(f);
                excess += i32::from(u > n);
                if h["draining"] == true {
                    draining += 1;
                } else if h["upgrading"] != true {
                    if f == 0 || u >= n {
                        full += 1;
                    } else if u == 0 {
                        idle += 1;
                    }
                }
            }
        }
        if stale || incomplete {
            attention.push(json!({"server":s["name"],"code":"REPEAT_SERVER_STALE","severity":"warning","recommended_action":"WAIT_FOR_FRESH_DATA"}));
            continue;
        }
        online += 1;
        for r in s["repeats"]["repeats"].as_array().into_iter().flatten() {
            total += 1;
            if r["active"] == true || r["state"] == "running" {
                running += 1;
            }
            if r["state"] == "paused" {
                paused += 1;
                continue;
            }
            if r["repeat"]["cron"].is_string() {
                scheduled += 1;
            }
            if s["health"]["draining"] == true || s["health"]["upgrading"] == true {
                continue;
            }
            let stats = &r["stats"];
            let mut flag = |code: &str| {
                let since = match code {
                    "REPEAT_OVERDUE" => r["next_at"].as_i64(),
                    "REPEAT_LONG_RUNNING" => r["last_started_at"].as_i64(),
                    _ => None,
                };
                attention.push(json!({
                    "severity":"warning","recommended_action":"INSPECT_RECENT_RUNS",
                    "code":code,"server":s["name"],"id":r["id"],"job_key":r["job_key"],
                    "last_success":stats["last_success"],"since":since,
                    "consecutive_failures":stats["consecutive_failures"]
                }))
            };
            if r["state"] == "waiting" && r["next_at"].as_i64().is_some_and(|t| now - t > 300) {
                overdue += 1;
                flag("REPEAT_OVERDUE");
            }
            if stats["consecutive_failures"].as_u64().unwrap_or_default() >= 3 {
                failing += 1;
                flag("REPEAT_FAILING");
            } else if r["state"] == "backoff" || r["failures"].as_u64().unwrap_or_default() > 0 {
                warning += 1;
                flag("REPEAT_START_FAILED");
            } else if stats["consecutive_failures"].as_u64().unwrap_or_default() > 0 {
                warning += 1;
                flag("REPEAT_WARNING");
            }
            if stats["finished_24h"].as_i64().unwrap_or_default() > 0
                && stats["successes_24h"] == 0
                && r["created_at"].as_i64().is_some_and(|t| now - t >= 86400)
            {
                flag("REPEAT_NO_SUCCESS");
            }
            if r["state"] == "running"
                && stats["finished_24h"].as_i64().unwrap_or_default() >= 3
                && r["last_started_at"].as_i64().is_some_and(|t| {
                    now - t
                        > 300.max(
                            stats["average_secs"]
                                .as_i64()
                                .unwrap_or_default()
                                .saturating_mul(3),
                        )
                })
            {
                flag("REPEAT_LONG_RUNNING");
            }
        }
    }
    json!({
        "now":now,
        "fleet":{"servers":servers,"online":online,"stale":servers-online,"full":full,"idle":idle,"draining":draining},
        "capacity":{"servers_reporting":reporting,"slots_total":slots,"slots_used":used,"slots_free":free,"overcommitted_servers":excess},
        "data_quality":{"complete":servers==reporting && partial==0,"servers_missing":servers-reporting,"repeat_lists_missing":missing,"partial_servers":partial,"stale_after_secs":STALE_SECS},
        "automations":{"total":total,"paused":paused,"running":running,"scheduled":scheduled,"failing":failing,"warning":warning,"overdue":overdue},
        "attention":attention
    })
}

pub(super) async fn report(State(m): State<Arc<Monitor>>) -> Json<Value> {
    Json(summary(&m.state_core(crate::hints::Lang::En)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Form {
    name: String,
    id: String,
    binding: String,
    edit: Option<Value>,
}
pub(super) async fn manage(State(m): State<Arc<Monitor>>, Json(f): Json<Form>) -> Response {
    let Some(s) = m.server(&f.name) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if !job_id_ok(&f.id) || s.identity() != f.binding {
        return refused(StatusCode::CONFLICT, "target changed");
    }
    if let Some(r) = m.stopped(&s.name) {
        return r;
    }
    let seen = Arc::new(Mutex::new(None));
    let Ok(c) = client(&s.url, &s.fingerprint, seen.clone()) else {
        return refused(StatusCode::BAD_GATEWAY, "client unavailable");
    };
    let method = if f.edit.is_some() {
        reqwest::Method::POST
    } else {
        reqwest::Method::GET
    };
    let answer = send(
        &c,
        &s,
        method,
        &format!("/v1/repeats/{}/manage", f.id),
        f.edit.as_ref(),
        &seen,
    )
    .await;
    if f.edit.is_some() {
        m.wake.notify_one();
    }
    match answer {
        Ok((200, _, body)) => {
            if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                if v["id"] == f.id && v["revision"].is_i64() {
                    return Json(json!({"ok":true,"data":v})).into_response();
                }
            }
            refused(StatusCode::BAD_GATEWAY, "invalid response")
        }
        Ok((status, _, _)) => {
            if status == 401 || status == 403 {
                m.mark(
                    &s.name,
                    if status == 401 {
                        TOKEN_REJECTED
                    } else {
                        BANNED
                    },
                    "automation".into(),
                );
            }
            refused(
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                "check the automation before editing again",
            )
        }
        Err(_) => refused(
            StatusCode::BAD_GATEWAY,
            "check the automation before editing again",
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Definition {
    schema_version: u8,
    image: String,
    repeat: Value,
    required_env: Vec<String>,
    job_key: Option<String>,
    concurrency_key: Option<String>,
    timeout_secs: Option<u64>,
    cpu: Option<f64>,
    memory: Option<Value>,
    shm: Option<Value>,
    metadata: Option<Value>,
}

pub(super) async fn validate(Json(d): Json<Definition>) -> Response {
    let invalid = || refused(StatusCode::BAD_REQUEST, "invalid automation definition");
    if d.schema_version != 1
        || d.image.is_empty()
        || d.image.len() > 512
        || d.image.contains(['{', '}'])
        || d.image.chars().any(char::is_whitespace)
        || d.metadata
            .as_ref()
            .is_some_and(|v| !crate::api::automation::valid_metadata(v))
        || d.required_env.len() > 128
        || d.job_key
            .as_ref()
            .is_some_and(|k| crate::launcher::validate_job_key(Some(k.clone())).is_err())
    {
        return invalid();
    }
    let names: HashMap<_, _> = d
        .required_env
        .iter()
        .map(|k| (k.clone(), String::new()))
        .collect();
    if names.len() != d.required_env.len() || crate::launcher::validate_env(names).is_err() {
        return invalid();
    }
    let Ok(plan) = crate::repeat::Plan::parse(d.repeat) else {
        return invalid();
    };
    let mut req = json!({"image":d.image,"metadata":d.metadata,"job_key":d.job_key,"concurrency_key":d.concurrency_key,"cpu":d.cpu,"timeout_secs":d.timeout_secs,"memory":d.memory,"shm":d.shm});
    req.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    if crate::api::automation::launch(req.clone()).is_err() || req.to_string().contains("{{") {
        return invalid();
    }
    req["repeat"] = json!(plan);
    Json(json!({"ok":true,"request":req,"names":d.required_env})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warnings_and_failures_are_disjoint_and_exclude_unavailable_hosts() {
        let tasks: Vec<_> = (0..=3)
            .map(|i| json!({"id":i.to_string(),"stats":{"consecutive_failures":i}}))
            .collect();
        let mut s = json!({"health":{"slots_total":8,"slots_free":4,"slots_used":2},"repeats":{"repeats":tasks}});
        let report = summary(&json!({"servers":[s]}));
        assert_eq!(report["automations"]["warning"], 2);
        assert_eq!(report["automations"]["failing"], 1);
        assert_eq!(report["capacity"]["slots_free"], 4);
        assert_eq!(
            report["attention"][0]["recommended_action"],
            "INSPECT_RECENT_RUNS"
        );
        s["stale"] = json!(true);
        let report = summary(&json!({"servers":[s]}));
        assert_eq!(report["capacity"]["servers_reporting"], 0);
        assert_eq!(report["data_quality"]["complete"], false);
        assert_eq!(report["automations"]["total"], 0);
    }

    #[test]
    fn automation_alerts_skip_stale_paused_and_draining_workers() {
        let r = json!({"id":"one","state":"waiting","next_at":1,"created_at":1,"stats":{"finished_24h":5,"successes_24h":0,"consecutive_failures":4,"average_secs":30}});
        let mut state = json!({"now":100000,"servers":[{"name":"A","health":{},"repeats":{"repeats":[r]}},{"name":"B","stale":true,"repeats":{"repeats":[r]}}]});
        let report = summary(&state);
        assert_eq!(report["fleet"]["online"], 1);
        assert_eq!(report["automations"]["total"], 1);
        for code in [
            "REPEAT_OVERDUE",
            "REPEAT_SERVER_STALE",
            "REPEAT_FAILING",
            "REPEAT_NO_SUCCESS",
        ] {
            assert!(report.to_string().contains(code));
        }
        state["servers"][0]["repeats"]["repeats"][0]["state"] = json!("running");
        state["servers"][0]["repeats"]["repeats"][0]["last_started_at"] = json!(90000);
        assert!(summary(&state).to_string().contains("REPEAT_LONG_RUNNING"));
        state["servers"][0]["health"]["draining"] = json!(true);
        assert_eq!(summary(&state)["attention"].as_array().unwrap().len(), 1);
        state["servers"][0]["health"]["draining"] = json!(false);
        state["servers"][0]["repeats"]["repeats"][0]["state"] = json!("paused");
        assert_eq!(summary(&state)["attention"].as_array().unwrap().len(), 1);
    }
}
