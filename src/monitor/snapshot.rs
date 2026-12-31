//! The snapshot: this monitor whole, to set it up again on another PC.

use super::*;

/// What the web panel adds to a snapshot (1.8.0): its micro apps' address,
/// paths, logins and accounts (`src/webpanel/kept_apps.rs`). A local monitor
/// has none of it.
pub(crate) trait Extra: Send + Sync {
    /// None: nothing to keep. `sealed`: with the accounts' keys.
    fn save(&self, sealed: bool) -> Option<Value>;
    /// What `restore` would do, by name, or why it cannot. `own`: the names
    /// this panel itself is asked by.
    fn plan(&self, said: &Value, replace: bool, own: &[String]) -> Result<Value, String>;
    fn restore(&self, said: &Value, replace: bool, own: &[String]) -> Result<(), String>;
}

/// Of a snapshot, the part that is [`Extra`]'s.
const EXTRA: &str = "micro_apps";

/// What a snapshot file says it is. An export of 0.2.38 and 0.2.39 (the
/// list alone, without it) is read too.
pub(super) const SNAPSHOT: &str = "shutup-and-run monitor snapshot";
/// PBKDF2-HMAC-SHA256 rounds for a new snapshot; a file may ask for more,
/// up to the maximum, never fewer than the minimum.
pub(super) const SNAPSHOT_ROUNDS: u32 = 600_000;
pub(super) const SNAPSHOT_MIN_ROUNDS: u32 = 100_000;
pub(super) const SNAPSHOT_MAX_ROUNDS: u32 = 10_000_000;
pub(super) const SNAPSHOT_MIN_PASSWORD: usize = 8;
/// A snapshot is the list plus a little: 200 values of 64 KiB is 13 MiB.
pub(super) const SNAPSHOT_MAX_BYTES: usize = 24 * 1024 * 1024;
/// The page's own preferences, kept in the browser, that a snapshot carries.
pub(super) const PAGE_KEYS: [&str; 8] = [
    "monitor.lang",
    "monitor.theme",
    "monitor.selected",
    "monitor.ended.failed",
    "monitor.ended.limit",
    "monitor.ended.open",
    "monitor.ended.short",
    "monitor.notify",
];

pub(super) fn page_checked(page: BTreeMap<String, String>) -> BTreeMap<String, String> {
    page.into_iter()
        .filter(|(k, v)| PAGE_KEYS.contains(&k.as_str()) && v.len() <= 100)
        .collect()
}

/// AES-256-GCM under a key from the password (PBKDF2-HMAC-SHA256, a random
/// salt): the servers, their tokens, the values and the templates, sealed.
pub(super) fn seal(plain: &[u8], password: &str) -> Result<Value, String> {
    use base64::Engine as _;
    use ring::rand::SecureRandom as _;
    let random = ring::rand::SystemRandom::new();
    let (mut salt, mut nonce) = ([0u8; 16], [0u8; 12]);
    random
        .fill(&mut salt)
        .and_then(|()| random.fill(&mut nonce))
        .map_err(|_| "no random numbers on this PC")?;
    let key = snapshot_key(password, &salt, SNAPSHOT_ROUNDS);
    let mut data = plain.to_vec();
    key.seal_in_place_append_tag(
        ring::aead::Nonce::assume_unique_for_key(nonce),
        ring::aead::Aad::from(SNAPSHOT.as_bytes()),
        &mut data,
    )
    .map_err(|_| "the snapshot could not be sealed")?;
    let b64 = base64::engine::general_purpose::STANDARD;
    Ok(json!({
        "cipher": "AES-256-GCM",
        "kdf": "PBKDF2-HMAC-SHA256",
        "rounds": SNAPSHOT_ROUNDS,
        "salt": b64.encode(salt),
        "nonce": b64.encode(nonce),
        "data": b64.encode(data),
    }))
}

pub(super) fn snapshot_key(password: &str, salt: &[u8], rounds: u32) -> ring::aead::LessSafeKey {
    let mut key = [0u8; 32];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        std::num::NonZeroU32::new(rounds.max(1)).expect("not zero"),
        salt,
        password.as_bytes(),
        &mut key,
    );
    ring::aead::LessSafeKey::new(
        ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &key).expect("a 32-byte key"),
    )
}

/// The sealed part opened, or why not. An error never repeats the password.
pub(super) fn unseal(sealed: &Value, password: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD;
    let text = |key: &str| sealed.get(key).and_then(Value::as_str).unwrap_or_default();
    if text("cipher") != "AES-256-GCM" || text("kdf") != "PBKDF2-HMAC-SHA256" {
        return Err("sealed with something this version does not know".into());
    }
    let rounds = sealed.get("rounds").and_then(Value::as_u64).unwrap_or(0);
    if !(SNAPSHOT_MIN_ROUNDS as u64..=SNAPSHOT_MAX_ROUNDS as u64).contains(&rounds) {
        return Err("the sealed part is damaged (rounds)".into());
    }
    let decode = |key: &str| b64.decode(text(key)).ok();
    let (Some(salt), Some(nonce), Some(mut data)) =
        (decode("salt"), decode("nonce"), decode("data"))
    else {
        return Err("the sealed part is damaged".into());
    };
    let nonce: [u8; 12] = nonce
        .try_into()
        .map_err(|_| "the sealed part is damaged (nonce)")?;
    let key = snapshot_key(password, &salt, rounds as u32);
    let plain = key
        .open_in_place(
            ring::aead::Nonce::assume_unique_for_key(nonce),
            ring::aead::Aad::from(SNAPSHOT.as_bytes()),
            &mut data,
        )
        .map_err(|_| "wrong password, or the file was changed")?;
    Ok(plain.to_vec())
}

/// The file as written: the list and the page's preferences, in the clear
/// or sealed with the password.
pub(super) fn snapshot(
    book: &Book,
    page: BTreeMap<String, String>,
    extra: Option<Value>,
    password: &str,
) -> Result<Value, String> {
    let mut body = serde_json::to_value(book).map_err(|e| e.to_string())?;
    // Only where there is any: a version before 1.8.0 does not take it.
    if let Some(extra) = extra {
        body[EXTRA] = extra;
    }
    if !page.is_empty() {
        body["page"] = json!(page);
    }
    let mut file = json!({
        "snapshot": SNAPSHOT,
        "version": env!("CARGO_PKG_VERSION"),
        "saved_at": crate::status::unix_to_iso(crate::status::now_unix()),
    });
    if password.is_empty() {
        for (key, value) in body.as_object().cloned().unwrap_or_default() {
            file[key] = value;
        }
    } else {
        let plain = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
        file["sealed"] = seal(&plain, password)?;
    }
    Ok(file)
}

pub(super) struct Opened {
    book: Book,
    page: BTreeMap<String, String>,
    extra: Option<Value>,
    sealed: bool,
    saved_at: Option<String>,
    version: Option<String>,
}

pub(super) enum NotOpened {
    NeedsPassword,
    Bad(String),
}

/// A snapshot, or an export of 0.2.38 or 0.2.39, read and checked.
pub(super) fn open_snapshot(file: Value, password: &str) -> Result<Opened, NotOpened> {
    let bad = |e: &str| NotOpened::Bad(e.to_string());
    let Value::Object(mut map) = file else {
        return Err(bad("not a JSON object"));
    };
    match map.remove("snapshot") {
        None => {}
        Some(Value::String(s)) if s == SNAPSHOT => {}
        Some(_) => return Err(bad("not a monitor snapshot")),
    }
    let text = |v: Option<Value>| v.and_then(|v| v.as_str().map(str::to_string));
    let saved_at = text(map.remove("saved_at"));
    let version = text(map.remove("version"));
    // A server shared with its client says so in the clear, to restore by
    // merging; what it carries is sealed like the rest.
    map.remove("share");
    let sealed = map.remove("sealed");
    let is_sealed = sealed.is_some();
    if let Some(sealed) = sealed {
        if !map.is_empty() {
            return Err(bad("a sealed snapshot carries nothing in the clear"));
        }
        if password.is_empty() {
            return Err(NotOpened::NeedsPassword);
        }
        let plain = unseal(&sealed, password).map_err(NotOpened::Bad)?;
        map = serde_json::from_slice(&plain).map_err(|e| NotOpened::Bad(e.to_string()))?;
    }
    let page = match map.remove("page") {
        Some(page) => serde_json::from_value::<BTreeMap<String, String>>(page)
            .map_err(|e| NotOpened::Bad(format!("page: {e}")))?,
        None => BTreeMap::new(),
    };
    let extra = map.remove(EXTRA);
    let book = serde_json::from_value::<Book>(Value::Object(map))
        .map_err(|e| NotOpened::Bad(e.to_string()))
        .and_then(|b| b.checked().map_err(NotOpened::Bad))?;
    Ok(Opened {
        book,
        page: page_checked(page),
        extra,
        sealed: is_sealed,
        saved_at,
        version,
    })
}

/// `0.2.61` as `[0, 2, 61]`; `v` and a suffix after `-` are left out.
pub(super) fn version_of(v: &str) -> Option<Vec<u64>> {
    v.trim()
        .trim_start_matches('v')
        .split(['.', '-'])
        .take(3)
        .map(|p| p.parse().ok())
        .collect()
}

/// Whether a snapshot's `version` is of a release after this binary's.
pub(super) fn newer_than_this(version: &str) -> bool {
    match (version_of(version), version_of(env!("CARGO_PKG_VERSION"))) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Whether a server's `/health` names a release that answers
/// `/v1/diagnostics` (0.2.61): an older one is not asked (0.2.62), so it
/// gets no request that can only be a 404.
pub(super) fn has_diagnostics(health: &Value) -> bool {
    health["version"]
        .as_str()
        .and_then(version_of)
        .is_some_and(|v| v >= vec![0, 2, 61])
}

/// What says the ended jobs changed: the count of ended jobs by reason in
/// `/metrics`, which the monitor reads anyway.
pub(super) fn ended_mark(metrics: &Metrics) -> String {
    metrics
        .ended
        .iter()
        .map(|(reason, n)| format!("{reason}={n}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// What a restore does to one list: by name, never a value.
pub(crate) fn changes<'a>(
    now: impl Iterator<Item = &'a String> + Clone,
    incoming: impl Iterator<Item = &'a String> + Clone,
    replace: bool,
) -> Value {
    let now: Vec<&String> = now.collect();
    let incoming: Vec<&String> = incoming.collect();
    json!({
        "add": incoming.iter().filter(|n| !now.contains(n)).collect::<Vec<_>>(),
        "replace": incoming.iter().filter(|n| now.contains(n)).collect::<Vec<_>>(),
        "remove": if replace { now.iter().filter(|n| !incoming.contains(n)).collect::<Vec<_>>() } else { Vec::new() },
    })
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct ExportForm {
    /// Empty: the file is in the clear, tokens and values readable.
    #[serde(default)]
    password: String,
    #[serde(default)]
    page: BTreeMap<String, String>,
    /// One server to hand to its client (0.2.52): that server, its token and
    /// the templates bound to it, sealed, nothing else of this monitor.
    #[serde(default)]
    server: String,
}

/// What a client's monitor gets of one server: the server and the
/// templates bound to it. Not the Values (other clients' secrets among
/// them), not the relays, not this page's preferences.
pub(super) fn shared_book(book: &Book, name: &str) -> Option<Book> {
    let server = book.servers.iter().find(|s| s.name == name)?.clone();
    Some(Book {
        servers: vec![server],
        templates: book
            .templates
            .iter()
            .filter(|t| t.server.as_deref() == Some(name))
            .cloned()
            .collect(),
        ..Book::default()
    })
}

/// When the last whole snapshot was saved from here (0.4.8).
const SAVED_FILE: &str = "snapshot-saved.json";
/// One older than this no longer has what changed since.
const SAVED_DAYS: i64 = 15;

/// `at` of the last snapshot and whether the page reminds of a new one: a
/// machine that is lost takes its copies with it. Where none was saved yet the
/// days count from the first look, so a new monitor does not begin with it.
pub(super) fn reminder(monitor: &Monitor) -> Value {
    let kept = std::fs::read(monitor.dir.join(SAVED_FILE)).ok();
    let kept = kept.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let now = crate::status::now_unix();
    let time = |key: &str| kept.as_ref().and_then(|v| v[key].as_i64());
    let at = time("at");
    let from = at.or(time("since")).unwrap_or_else(|| {
        let first = json!({"since": now}).to_string();
        let _ = write_private(&monitor.dir, SAVED_FILE, &first);
        now
    });
    let old = now - from > SAVED_DAYS * 86_400;
    let any = !monitor.book.lock().expect("book").servers.is_empty();
    json!({"at": at, "due": any && old})
}

/// The snapshot to keep and to restore on another PC: the servers, their
/// tokens, the values, the templates and the page's preferences. The one
/// way a token leaves `monitor.json`.
pub(super) async fn export(
    State(monitor): State<Arc<Monitor>>,
    form: Option<Json<ExportForm>>,
) -> Response {
    let form = form.map(|Json(f)| f).unwrap_or_default();
    if !form.password.is_empty() && form.password.chars().count() < SNAPSHOT_MIN_PASSWORD {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("the password is at least {SNAPSHOT_MIN_PASSWORD} characters"),
        );
    }
    let share = form.server.trim().to_string();
    let (book, page) = if share.is_empty() {
        let book = monitor.book.lock().expect("book").clone();
        (book, page_checked(form.page))
    } else {
        // A file that travels to someone else is always sealed.
        if form.password.is_empty() {
            return refused(
                StatusCode::BAD_REQUEST,
                "a server shared with its client is sealed: give a password",
            );
        }
        let shared = shared_book(&monitor.book.lock().expect("book"), &share);
        match shared {
            Some(book) => (book, BTreeMap::new()),
            None => return refused(StatusCode::NOT_FOUND, format!("no server named {share}")),
        }
    };
    let shared = !share.is_empty();
    let sealed = !form.password.is_empty();
    let extra = monitor.extra().filter(|_| !shared);
    let extra = extra.and_then(|extra| extra.save(sealed));
    let file = tokio::task::spawn_blocking(move || {
        snapshot(&book, page, extra, &form.password).map(|mut file| {
            if shared {
                file["share"] = json!(true);
            }
            file
        })
    })
    .await;
    let file = match file {
        Ok(Ok(file)) => file,
        Ok(Err(e)) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if !shared {
        let now = crate::status::now_unix();
        let text = json!({"at": now, "sealed": sealed}).to_string() + "\n";
        if let Err(e) = write_private(&monitor.dir, SAVED_FILE, &text) {
            tracing::warn!("monitor: {e}");
        }
    }
    let name = format!(
        "attachment; filename=\"shutup-and-run-{}-{}.json\"",
        if share.is_empty() {
            "monitor".to_string()
        } else {
            let safe: String = share
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || "._-".contains(c) {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            format!("server-{safe}")
        },
        run_id(crate::status::now_unix())
    );
    (
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (header::CONTENT_DISPOSITION, name),
        ],
        serde_json::to_string_pretty(&file).unwrap_or_default() + "\n",
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImportForm {
    #[serde(default)]
    file: Value,
    /// Instead of a file: one of this monitor's own copies (`copies`).
    #[serde(default)]
    copy: Option<String>,
    #[serde(default)]
    password: String,
    /// The monitor becomes the snapshot: what is not in it goes. Otherwise
    /// each server, value and template is added or replaces its namesake.
    #[serde(default)]
    replace: bool,
    /// Say what it would do, change nothing.
    #[serde(default)]
    preview: bool,
}

/// A snapshot from this or another PC: all of it or none.
pub(super) async fn import(
    State(monitor): State<Arc<Monitor>>,
    headers: HeaderMap,
    Json(form): Json<ImportForm>,
) -> Response {
    let ImportForm {
        file,
        copy,
        password,
        replace,
        preview,
    } = form;
    let own = monitor.clone();
    let opened = tokio::task::spawn_blocking(move || match copy {
        Some(id) => own
            .open_copy(&id)
            .map(|(book, at)| Opened {
                book,
                page: BTreeMap::new(),
                extra: None,
                sealed: false,
                saved_at: Some(crate::status::unix_to_iso(at)),
                version: None,
            })
            .map_err(NotOpened::Bad),
        None => open_snapshot(file, &password),
    })
    .await;
    let opened = match opened {
        Ok(Ok(opened)) => opened,
        Ok(Err(NotOpened::NeedsPassword)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "needs_password": true,
                    "error": "this snapshot is sealed with a password",
                })),
            )
                .into_response()
        }
        Ok(Err(NotOpened::Bad(e))) => return refused(StatusCode::BAD_REQUEST, e),
        Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let Opened {
        book: incoming,
        page,
        extra,
        sealed,
        saved_at,
        version,
    } = opened;
    if let Some(own) = incoming.servers.iter().find(|s| monitor.is_own(&s.url)) {
        return refused(
            StatusCode::BAD_REQUEST,
            format!(
                "{:?} is this monitor's own address: give a server's",
                own.name
            ),
        );
    }
    // What changes under each name a client link may be bound to: an
    // address that moves, and the links that would pause.
    let (moved, paused) = {
        let book = monitor.book.lock().expect("book");
        let mut moved = Vec::new();
        let mut paused = Vec::new();
        for old in &book.servers {
            let next = incoming.servers.iter().find(|s| s.name == old.name);
            if next.is_some_and(|n| n.url != old.url) {
                moved.push(old.name.clone());
            }
            let next = match next {
                Some(n) => Some(n.identity()),
                None if replace => None,
                None => Some(old.identity()),
            };
            for label in monitor.pausing(&old.name, Some(&old.identity()), next.as_deref()) {
                paused.push(format!("{} ({})", label, old.name));
            }
        }
        (moved, paused)
    };
    let newer = version.as_deref().is_some_and(newer_than_this);
    let plan = {
        let book = monitor.book.lock().expect("book");
        let same = copies::same(&book, &incoming);
        json!({
            // Written over by themselves: nothing the person sees change.
            "same": same,
            "servers": changes(
                book.servers.iter().map(|s| &s.name),
                incoming.servers.iter().map(|s| &s.name),
                replace,
            ),
            "values": changes(book.kv.keys(), incoming.kv.keys(), replace),
            "templates": changes(
                book.templates.iter().map(|t| &t.name),
                incoming.templates.iter().map(|t| &t.name),
                replace,
            ),
            "relays": changes(
                book.relays.iter().map(|r| &r.name),
                incoming.relays.iter().map(|r| &r.name),
                replace,
            ),
        })
    };
    let mut answer = json!({
        "ok": true,
        "preview": preview,
        "replace": replace,
        "sealed": sealed,
        "saved_at": saved_at,
        "version": version,
        "newer": newer,
        "moved": moved,
        "links_paused": paused,
        "page": page,
        "changes": plan,
    });
    let own: Vec<String> = ["host", "x-forwarded-host"]
        .iter()
        .filter_map(|name| headers.get(*name)?.to_str().ok())
        .flat_map(|text| text.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .collect();
    // Where there is nobody to take it, it is said and left out.
    let mut taking = None;
    if let Some(said) = extra {
        answer[EXTRA] = match monitor.extra() {
            None => json!({"left_out": true}),
            Some(extra) => match extra.plan(&said, replace, &own) {
                Err(e) => return refused(StatusCode::BAD_REQUEST, format!("{EXTRA}: {e}")),
                Ok(plan) => {
                    taking = Some((extra, said));
                    plan
                }
            },
        };
    }
    if preview {
        return Json(answer).into_response();
    }
    let before: Vec<String> = monitor
        .book
        .lock()
        .expect("book")
        .servers
        .iter()
        .map(|s| s.name.clone())
        .collect();
    let names: Vec<String> = incoming.servers.iter().map(|s| s.name.clone()).collect();
    let result = monitor.change(|book| {
        if replace {
            *book = incoming;
            return Ok(());
        }
        for server in incoming.servers {
            match book.servers.iter_mut().find(|s| s.name == server.name) {
                Some(old) => *old = server,
                None => book.servers.push(server),
            }
        }
        book.kv.extend(incoming.kv);
        for template in incoming.templates {
            book.templates.retain(|t| t.name != template.name);
            book.templates.push(template);
        }
        for relay in incoming.relays {
            match book.relays.iter_mut().find(|r| r.name == relay.name) {
                Some(old) => *old = relay,
                None => book.relays.push(relay),
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    for name in names.iter().chain(before.iter().filter(|_| replace)) {
        monitor.forget(name, true);
    }
    monitor.relays_seen.lock().expect("relays").clear();
    if let Some((extra, said)) = taking {
        if let Err(e) = extra.restore(&said, replace, &own) {
            let why = format!("the servers came back, and the micro apps did not: {e}");
            return refused(StatusCode::INTERNAL_SERVER_ERROR, why);
        }
    }
    answer["preview"] = json!(false);
    Json(answer).into_response()
}
