//! The daily analysis link (0.2.58)
//!
//! `GET /a/SECRET`: a JSON for a diagnosis, made by `crate::analysis` from
//! what the panel already reads. Public, like a client's link: the secret
//! changes every day, and every try, right or wrong, is in the access log.

use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnalysisQuery {
    /// Ended jobs per server, read for this answer: 0 takes the page's
    /// last reading only.
    ended: Option<usize>,
    compact: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnalysisSwitch {
    pub(super) on: bool,
}

impl Web {
    /// The key, unless the link is off.
    pub(super) fn analysis_key(&self) -> Option<String> {
        let file = self.analysis.lock().expect("analysis");
        (!file.off).then(|| file.key.clone())
    }

    /// What `/web` shows of the link: today's path while it is on.
    pub(super) fn analysis_public(&self, now: i64) -> Value {
        let file = self.analysis.lock().expect("analysis").clone();
        let day = crate::analysis::day_of(now);
        json!({
            "ok": true,
            "on": !file.off,
            "path": (!file.off).then(|| format!("/a/{}", crate::analysis::secret_of(file.key.as_bytes(), day))),
            "date": crate::analysis::date_of(day),
            "rotates_at": (day + 1) * 86_400,
            "grace_secs": crate::analysis::GRACE_SECS,
            "since": file.since,
            "ended_default": crate::analysis::ENDED_DEFAULT,
            "ended_max": crate::analysis::ENDED_MAX,
        })
    }

    pub(super) fn save_analysis(&self, file: AnalysisFile) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())? + "\n";
        write_private(&self.dir, ANALYSIS_FILE, &text)?;
        *self.analysis.lock().expect("analysis") = file;
        for cache in &self.analysis_cache {
            *cache.lock().expect("analysis cache") = None;
        }
        Ok(())
    }

    /// The answer, from the cache while it is fresh.
    pub(super) async fn analysis_body(
        &self,
        key: &str,
        ended: usize,
        now: i64,
        compact: bool,
    ) -> String {
        let cache = &self.analysis_cache[usize::from(compact)];
        let cached = format!(
            "{}|{}|{ended}",
            sha256_hex(key),
            crate::analysis::day_of(now)
        );
        if let Some((k, at, body)) = &*cache.lock().expect("analysis cache") {
            if *k == cached && at.elapsed() < ANALYSIS_CACHE {
                return body.clone();
            }
        }
        let body = self.analysis(key, ended, now, compact).await.to_string();
        *cache.lock().expect("analysis cache") = Some((cached, Instant::now(), body.clone()));
        body
    }

    pub(super) async fn analysis(&self, key: &str, ended: usize, now: i64, compact: bool) -> Value {
        use crate::analysis;
        let p = analysis::Pseudo::new(key.as_bytes());
        let state = self.monitor.analysis_state();
        let servers: Vec<Value> = state["servers"].as_array().cloned().unwrap_or_default();
        let path = format!("/v1/jobs?state=ended&limit={ended}");
        let reads = futures_util::future::join_all(servers.iter().map(|s| {
            let name = s["name"].as_str().unwrap_or("").to_string();
            let skip = ended == 0 || s["stopped"] == true;
            let path = path.clone();
            async move {
                if skip {
                    return None;
                }
                match self.monitor.get_json(&name, &path).await {
                    Ok((200, body)) if body["jobs"].is_array() => Some(body),
                    _ => None,
                }
            }
        }))
        .await;
        let servers: Vec<Value> = servers
            .iter()
            .zip(&reads)
            .map(|(s, read)| {
                let mut row = analysis::server(&p, s, read.as_ref());
                row["last_success_age_secs"] =
                    json!(s["ok_at"].as_i64().map(|at| (now - at).max(0)));
                row["ended"]["available"] = json!(read.is_some() || s["ended"]["jobs"].is_array());
                row["ended"]["stale"] = json!(
                    read.is_none()
                        && ((ended > 0 && s["ended_unsupported"] != true)
                            || (s["ended_failed"] == true && s["ended_unsupported"] != true)
                            || row["stale"] == true
                            || !s["code"].is_null())
                );
                row
            })
            .collect();
        let relays: Vec<Value> = state["relays"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| analysis::relay(&p, r))
            .collect();

        // Links: counted by where they stand and what they allow.
        let shares = self.shares.lock().expect("shares").clone();
        let mut states = std::collections::BTreeMap::<&str, u64>::new();
        let mut can = std::collections::BTreeMap::<&str, u64>::new();
        for share in &shares {
            *states.entry(self.state_of(share, now)).or_default() += 1;
            for (name, on) in [
                ("logs", share.can.logs),
                ("screen", share.can.screen),
                ("control", share.can.control),
                ("cancel", share.can.cancel),
                ("upcoming", share.can.upcoming),
                ("advance", share.can.advance),
            ] {
                if on {
                    *can.entry(name).or_default() += 1;
                }
            }
        }
        let expiring = shares
            .iter()
            .filter(|s| {
                s.expires
                    .is_some_and(|at| at > now && at <= now + 7 * 86_400)
            })
            .count();
        let since = now - 86_400;
        let entries = self.access_tail();
        let wrong: std::collections::HashSet<&str> = entries
            .iter()
            .filter(|e| e["at"].as_i64() >= Some(since))
            .filter(|e| {
                let what = e["what"].as_str().unwrap_or("");
                let what = what.split(' ').next().unwrap_or(what);
                what.ends_with("_refused") || what.ends_with("_blocked")
            })
            .filter_map(|e| e["ip"].as_str())
            .collect();
        let (findings, base) = self.monitor.observed();
        let (beats, mut panel) = {
            let beats = self.beats.lock().expect("beats");
            (beats.counts(now), beats.findings(now))
        };
        panel.extend(crate::observe::panel(&entries, now));
        let observation = analysis::observation(&p, &findings, &panel, &base);
        let report = crate::monitor::automation::summary(&state);
        let summary = analysis::overview(&report, &observation, &servers);
        let quality = json!({
            "partial":report["data_quality"]["complete"]!=true || servers.iter().any(|s| s["ended"]["stale"]==true),
            "cache_ttl_secs":ANALYSIS_CACHE.as_secs(),"stale_after_secs":crate::monitor::STALE_SECS
        });
        if compact {
            return json!({"generated_at":now,"summary":summary,"data_quality":quality,
                "servers":servers.iter().map(analysis::compact_server).collect::<Vec<_>>(),
                "findings":observation["findings"]});
        }
        json!({
            "summary":summary,"data_quality":quality,
            "about": analysis::ABOUT,
            "generated_at": now,
            "date": analysis::date_of(analysis::day_of(now)),
            "version": env!("CARGO_PKG_VERSION"),
            "panel": {
                "started_at": self.started,
                "poll_secs": state["poll_secs"],
                "history_secs": state["history_secs"],
                "screens": self.screens.is_some(),
                "values": state["kv"].as_array().map_or(0, Vec::len),
                "templates": state["templates"].as_array().map_or(0, Vec::len),
                "links": {
                    "total": shares.len(),
                    "by_state": states,
                    "allowing": can,
                    "expiring_in_7_days": expiring,
                },
                "access_24h": analysis::access_counts(&entries, since),
                "wrong_addresses_24h": wrong.len(),
                "beats": beats,
            },
            "servers": servers,
            "relays": relays,
            "observation": observation,
        })
    }
}

/// `/a/SECRET`: today's analysis (or the day before's, for its first hour).
pub(super) async fn open_analysis(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
    axum::extract::Query(query): axum::extract::Query<AnalysisQuery>,
) -> Response {
    let now = crate::status::now_unix();
    let key = web.analysis_key().filter(|key| {
        secret.len() == 64
            && crate::analysis::secrets_at(key.as_bytes(), now)
                .iter()
                .any(|s| same_hash(s, &secret))
    });
    let Some(key) = key else {
        // As a client's link: a right one opens even while its address
        // waits; only the wrong ones wait.
        if web.waiting(ip, now).is_some() {
            if let Some(what) = web.blocked_line(ip, "analysis_blocked") {
                web.note(ip, &headers, "analysis", &what);
            }
            return refused(
                StatusCode::TOO_MANY_REQUESTS,
                "too many wrong links from this address: try again later",
            );
        }
        web.failed(ip, now);
        web.note(ip, &headers, "analysis", "analysis_refused");
        return refused(
            StatusCode::NOT_FOUND,
            "this analysis link is not valid: copy today's from /web",
        );
    };
    let ended = query
        .ended
        .unwrap_or(crate::analysis::ENDED_DEFAULT)
        .min(crate::analysis::ENDED_MAX);
    web.note(ip, &headers, "analysis", "analysis_opened");
    let compact = query.compact == Some(1);
    let body = web
        .analysis_body(&key, if compact { 0 } else { ended }, now, compact)
        .await;
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
            (
                header::HeaderName::from_static("x-robots-tag"),
                "noindex, nofollow",
            ),
        ],
        body,
    )
        .into_response()
}

pub(super) async fn analysis_info(State(web): State<Arc<Web>>) -> Response {
    Json(web.analysis_public(crate::status::now_unix())).into_response()
}

/// On or off. Off, every link of it is refused, today's included.
pub(super) async fn analysis_switch(
    State(web): State<Arc<Web>>,
    Json(form): Json<AnalysisSwitch>,
) -> Response {
    let mut file = web.analysis.lock().expect("analysis").clone();
    file.off = !form.on;
    if let Err(e) = web.save_analysis(file) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(web.analysis_public(crate::status::now_unix())).into_response()
}

/// A new key: today's link and the day before's stop now, and the
/// pseudonyms change.
pub(super) async fn analysis_rotate(State(web): State<Arc<Web>>) -> Response {
    let now = crate::status::now_unix();
    let off = web.analysis.lock().expect("analysis").off;
    let file = match AnalysisFile::new(now) {
        Ok(file) => AnalysisFile { off, ..file },
        Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    if let Err(e) = web.save_analysis(file) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(web.analysis_public(now)).into_response()
}
