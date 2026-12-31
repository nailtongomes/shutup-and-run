//! What a server lets its token's holder do, seen and changed from the web
//! panel (1.4.0, approved by the owner: nobody enters each machine for it):
//! the allowlist, the restart of a Windows machine and its desktop.
//! `GET` and `PUT /v1/permissions`.
//!
//! What the panel set is kept in the history, on top of the config and
//! beside what it said then: a later change at the machine is the last word,
//! for each of the three alone. In force at once, through
//! `Launcher::effective()`. Never a token, a password or a folder of the
//! machine: those are set there.

use crate::config::Settings;
use crate::launcher::Launcher;
use crate::store::Store;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

/// An entry or a setting this server cannot take.
pub const INVALID: &str = "PERMISSION_INVALID";
/// A repeat or a micro app runs an image that would leave the list.
pub const IN_USE: &str = "PERMISSION_IN_USE";
/// Not a server, or it could not be kept.
pub const NOT_DONE: &str = "PERMISSION_NOT_DONE";
/// No VNC server was set up here: only an administrator of the machine can.
pub const NO_DESKTOP: &str = "DESKTOP_NOT_PREPARED";
pub const CODES: [&str; 4] = [INVALID, IN_USE, NOT_DONE, NO_DESKTOP];

/// The most entries of a list kept here.
const MAX_ENTRIES: usize = 200;
const KEPT: &str = "permissions_set";

/// The panel's value, and the config's when it was set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Held<T> {
    set: T,
    base: T,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    allowlist: Option<Held<Vec<String>>>,
    restart: Option<Held<bool>>,
    desktop: Option<Held<bool>>,
}

fn kept(store: &Store) -> Kept {
    let text = store.meta(KEPT).ok().flatten();
    text.and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The config with what the panel set on top.
pub fn overlay(settings: &mut Settings, store: &Store) {
    fn over<T: PartialEq>(now: &mut T, held: Option<Held<T>>) {
        if let Some(held) = held.filter(|held| held.base == *now) {
            *now = held.set;
        }
    }
    let kept = kept(store);
    over(&mut settings.allowlist, kept.allowlist);
    if settings.scripts {
        over(&mut settings.remote_restart, kept.restart);
        over(&mut settings.desktop_view, kept.desktop);
    }
}

/// Whether the machine's own config ever had a VNC server: what `install.ps1`
/// writes with the desktop, or a person who gave their own. One that is there
/// for something else is not opened from outside.
fn desktop_prepared(config: &Settings) -> bool {
    config.desktop_view || !config.desktop_password.is_empty()
}

/// A few letters of the list, for the panel to see that it changed.
pub fn tag(allowlist: &[String]) -> String {
    let mut sorted: Vec<&str> = allowlist.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let digest = ring::digest::digest(&ring::digest::SHA256, sorted.join("\n").as_bytes());
    let bytes = &digest.as_ref()[..8];
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// For `/health`.
pub fn health(launcher: &Launcher, body: &mut Value) {
    let now = launcher.effective();
    body["allowlist_tag"] = json!(tag(&now.allowlist));
    if now.scripts {
        body["remote_restart"] = json!(now.remote_restart);
        body["desktop_prepared"] = json!(desktop_prepared(launcher.settings()));
    }
    body["desktop"] = json!(now.desktop_view);
}

/// One line of the list: a repository, or one tag or digest of it; on a
/// Windows server a script's address, or a folder ending in `/`. The match
/// is `allowlist::image_allowed`'s and `native::allowed`'s, and no pattern.
fn entry(text: &str, scripts: bool) -> Result<String, String> {
    let text = text.trim();
    if text.len() > 512 {
        return Err("an entry has at most 512 characters".into());
    }
    if scripts {
        crate::native::validate_entry(text)?;
        return Ok(text.to_string());
    }
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "._:/@-".contains(c);
    if text.contains("://") || !text.chars().all(plain) {
        return Err(format!(
            "{text:?}: an image's name as in docker pull, with no https:// and no *"
        ));
    }
    if text.ends_with(['/', '@']) || text.starts_with('/') {
        return Err(format!("{text:?}: name the whole repository"));
    }
    crate::allowlist::validate_image_name(text).map_err(|why| format!("{text:?}: {why}"))?;
    Ok(text.to_string())
}

/// What changes; the rest stays as it is.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Edit {
    add: Vec<String>,
    remove: Vec<String>,
    /// Remove an image a repeat still runs: it is refused from then on.
    force: bool,
    remote_restart: Option<bool>,
    desktop_view: Option<bool>,
}

struct Failed(StatusCode, &'static str, String, Value);

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        let Failed(status, code, error, more) = self;
        let mut body = json!({"error": error, "code": code});
        if let (Some(body), Value::Object(more)) = (body.as_object_mut(), more) {
            body.extend(more);
        }
        (status, Json(body)).into_response()
    }
}

fn not_done(err: impl std::fmt::Display) -> Failed {
    let status = StatusCode::INTERNAL_SERVER_ERROR;
    Failed(status, NOT_DONE, err.to_string(), Value::Null)
}

pub fn api_routes() -> Router<Arc<Launcher>> {
    Router::new().route("/v1/permissions", get(read).put(change))
}

fn server_only(launcher: &Launcher) -> Result<(), Failed> {
    if launcher.settings().server {
        return Ok(());
    }
    Err(Failed(
        StatusCode::NOT_FOUND,
        NOT_DONE,
        "only a server's permissions are read and changed from outside".into(),
        Value::Null,
    ))
}

fn view(launcher: &Launcher) -> Value {
    let (now, config) = (launcher.effective(), launcher.settings());
    let windows = |value: Value| if now.scripts { value } else { Value::Null };
    json!({
        "allowlist": now.allowlist,
        "tag": tag(&now.allowlist),
        "quick_scripts": now.quick_scripts,
        "remote_restart": windows(json!(now.remote_restart)),
        "desktop_view": windows(json!(now.desktop_view)),
        "desktop_prepared": windows(json!(desktop_prepared(config))),
        "config": {
            "allowlist": config.allowlist,
            "remote_restart": windows(json!(config.remote_restart)),
            "desktop_view": windows(json!(config.desktop_view)),
        },
    })
}

async fn read(State(launcher): State<Arc<Launcher>>) -> Result<Json<Value>, Failed> {
    server_only(&launcher)?;
    Ok(Json(view(&launcher)))
}

async fn change(
    State(launcher): State<Arc<Launcher>>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, Failed> {
    server_only(&launcher)?;
    let bad = |why: String| Failed(StatusCode::BAD_REQUEST, INVALID, why, Value::Null);
    let edit: Edit = serde_json::from_slice(&body).map_err(|_| {
        bad("say add, remove, force, remote_restart or desktop_view, and nothing else".into())
    })?;
    launcher.set_permissions(edit).await?;
    Ok(Json(view(&launcher)))
}

impl Launcher {
    async fn set_permissions(&self, edit: Edit) -> Result<(), Failed> {
        let bad = |why: String| Failed(StatusCode::BAD_REQUEST, INVALID, why, Value::Null);
        let _guard = self.slots_guard().await;
        let (now, config) = (self.effective(), self.settings());
        let mut keep = kept(self.store());
        if !edit.add.is_empty() || !edit.remove.is_empty() {
            let mut list = now.allowlist.clone();
            list.retain(|have| !edit.remove.iter().any(|gone| gone.trim() == have));
            for text in &edit.add {
                let new = entry(text, now.scripts).map_err(bad)?;
                if !list.contains(&new) {
                    list.push(new);
                }
            }
            if list.len() > MAX_ENTRIES {
                return Err(bad(format!("a list has at most {MAX_ENTRIES} entries")));
            }
            if !edit.force {
                self.still_repeated(&now, &list)?;
            }
            keep.allowlist = Some(Held {
                set: list,
                base: config.allowlist.clone(),
            });
        }
        if !now.scripts && (edit.remote_restart.is_some() || edit.desktop_view.is_some()) {
            return Err(bad(
                "remote_restart and desktop_view are a Windows server's".into(),
            ));
        }
        if edit.desktop_view == Some(true) && !desktop_prepared(config) {
            return Err(Failed(
                StatusCode::CONFLICT,
                NO_DESKTOP,
                "no VNC server was set up on this machine".into(),
                Value::Null,
            ));
        }
        let held = |set, base| Held { set, base };
        if let Some(on) = edit.remote_restart {
            keep.restart = Some(held(on, config.remote_restart));
        }
        if let Some(on) = edit.desktop_view {
            keep.desktop = Some(held(on, config.desktop_view));
        }
        let text = serde_json::to_string(&keep).map_err(not_done)?;
        self.store().worker_meta(KEPT, &text).map_err(not_done)?;
        self.apply_capacity().map_err(not_done)?;
        if edit.desktop_view.is_some() {
            self.desktop.changed();
        }
        let now = self.effective();
        tracing::info!(
            added = ?edit.add,
            removed = ?edit.remove,
            remote_restart = now.remote_restart,
            desktop_view = now.desktop_view,
            "permissions: set from the panel"
        );
        Ok(())
    }

    /// Refuses a list without what a repeat runs today, and names the repeats.
    fn still_repeated(&self, now: &Settings, list: &[String]) -> Result<(), Failed> {
        let mut without = now.clone();
        without.allowlist = list.to_vec();
        let repeats = self.store().repeats().map_err(not_done)?;
        let lost: Vec<Value> = repeats
            .iter()
            .filter_map(|row| {
                let request: Value = serde_json::from_str(&row.request).ok()?;
                let image = request["image"].as_str()?;
                let runs = |settings| crate::launcher::image_runs(image, settings);
                (runs(now) && !runs(&without))
                    .then(|| json!({"id": row.id, "job_key": row.job_key, "image": image}))
            })
            .collect();
        let runs = |image: &str, settings| crate::launcher::image_runs(image, settings);
        let apps: Vec<Value> = self
            .apps
            .images()
            .into_iter()
            .filter(|(_, image)| runs(image, now) && !runs(image, &without))
            .map(|(name, image)| json!({"name": name, "image": image}))
            .collect();
        if !apps.is_empty() {
            return Err(Failed(
                StatusCode::CONFLICT,
                IN_USE,
                format!(
                    "{} micro app(s) of this server run what would leave the list",
                    apps.len()
                ),
                json!({"apps": apps, "repeats": lost}),
            ));
        }
        if lost.is_empty() {
            return Ok(());
        }
        let count = lost.len();
        Err(Failed(
            StatusCode::CONFLICT,
            IN_USE,
            format!("{count} repeat(s) of this server run what would leave the list"),
            json!({"repeats": lost}),
        ))
    }
}
