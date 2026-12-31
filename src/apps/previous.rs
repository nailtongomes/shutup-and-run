//! The version an app left, one click away (1.8.0, approved by the owner).
//! Its image or its code, its settings and its env: never its data, which a
//! later version may have changed.

use super::{conflict, container, find, view, App, Failed, Spec, NO_BEFORE};
use crate::launcher::Launcher;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Before {
    spec: Spec,
    /// When it gave its place.
    until: i64,
}

impl Before {
    /// What the page says before anyone goes back to it: of its env, that it
    /// is another and never what.
    pub(super) fn view(&self, now: &Spec) -> Value {
        let was = &self.spec;
        let differs = [
            (
                "image",
                (&was.image, &was.exact) != (&now.image, &now.exact),
            ),
            ("code", was.code != now.code),
            ("command", was.command != now.command),
            ("port", was.port != now.port),
            ("env", was.env != now.env),
            ("memory", was.memory_bytes != now.memory_bytes),
            ("cpu", was.cpu != now.cpu),
        ];
        let differs = differs.iter().filter(|(_, is)| *is);
        json!({
            "image": was.image,
            "image_exact": was.exact,
            "code": was.code,
            "until": self.until,
            "differs": differs.map(|(name, _)| *name).collect::<Vec<_>>(),
        })
    }
}

/// Of what Docker says a registry calls an image, the name of `image`'s.
pub(crate) fn exact_image(image: &str, digests: &[String]) -> Option<String> {
    let repo = image.split('@').next()?;
    // A tag's colon comes after the last slash; a registry's port, before.
    let start = repo.rfind('/').map_or(0, |at| at + 1);
    let repo = match repo[start..].find(':') {
        Some(at) => &repo[..start + at],
        None => repo,
    };
    // Docker leaves its own registry out of the name.
    let plain = |name: &str| -> String {
        let name = name.strip_prefix("docker.io/").unwrap_or(name);
        name.strip_prefix("library/").unwrap_or(name).to_string()
    };
    let digest = digests.iter().find_map(|one| {
        let (of, digest) = one.split_once('@')?;
        (plain(of) == plain(repo)).then_some(digest)
    })?;
    Some(format!("{repo}@{digest}"))
}

impl Spec {
    /// The image as Docker is asked for it.
    pub(super) fn runs(&self) -> &str {
        self.exact.as_deref().unwrap_or(&self.image)
    }

    /// This version, with the limits that are of the app and not of it.
    pub(super) fn with_limits_of(&self, other: &Spec) -> Spec {
        Spec {
            data_max_bytes: other.data_max_bytes,
            upload_max_bytes: other.upload_max_bytes,
            disk_max_bytes: other.disk_max_bytes,
            ..self.clone()
        }
    }
}

impl App {
    /// The version it has, and the one it may go back to.
    pub(super) fn specs(&self) -> impl Iterator<Item = &Spec> {
        let before = self.before.as_ref().map(|before| &before.spec);
        std::iter::once(&self.spec).chain(before)
    }

    /// Keeps the version it is leaving, when that one ever ran.
    pub(super) fn leave(&mut self, exact: Option<String>, now: i64) {
        if !self.untried {
            self.before = Some(Before {
                spec: Spec {
                    exact,
                    ..self.spec.clone()
                },
                until: now,
            });
        }
    }
}

impl Launcher {
    /// The exact image its container was made of. The light one of an app of
    /// code has a tag that is never another image.
    pub(super) async fn exact_of(&self, app: &App) -> Option<String> {
        if app.spec.code.is_some() || app.spec.exact.is_some() {
            return app.spec.exact.clone();
        }
        let id = container(&app.name);
        self.runtime().app_image(&id, &app.spec.image).await
    }

    /// Whether what is on now is what was on before it: the same tag, asked
    /// for again, with nothing newer in it, or nothing that says so.
    pub(super) async fn same_version(&self, app: &App, left: &Option<String>, now: &Spec) -> bool {
        let same = app.spec.with_limits_of(now) == *now;
        if !same || now.code.is_some() {
            return same;
        }
        let id = container(&app.name);
        left.is_none() || *left == self.runtime().app_image(&id, now.runs()).await
    }
}

/// Puts the version before in the place of this one, which becomes the one
/// before: asked again, it is undone.
pub(super) async fn back(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<Value>), Failed> {
    super::whole(back_it(launcher, name)).await
}

async fn back_it(
    launcher: Arc<Launcher>,
    name: String,
) -> Result<(StatusCode, Json<Value>), Failed> {
    let _slots = launcher.slots_guard().await;
    let mut app = find(&launcher, &name)?;
    let Some(before) = app.before.clone() else {
        return Err(conflict(NO_BEFORE, "there is no version before this one"));
    };
    let spec = before.spec.with_limits_of(&app.spec);
    let now = launcher.now();
    if app.on {
        launcher.app_fits(&spec, Some(&app))?;
        let held = launcher.apps.hold(&name, "changing", now)?;
        tracing::info!(app = %name, "micro app: back to the version before");
        launcher.clone().bring_up(held, Some(spec));
        return Ok((StatusCode::ACCEPTED, Json(view(&launcher, &app))));
    }
    launcher.may_run(&spec)?;
    let _held = launcher.apps.hold(&name, "changing", now)?;
    // The one it leaves may be the one that never ran.
    app.before = None;
    app.leave(launcher.exact_of(&app).await, now);
    launcher.drop_container(&container(&name)).await?;
    app.spec = spec;
    app.untried = false;
    app.changed_at = now;
    app.note = None;
    launcher.keep_app(&app)?;
    tracing::info!(app = %name, "micro app: back to the version before, off");
    Ok((StatusCode::OK, Json(view(&launcher, &app))))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_image_is_named_as_its_registry_does() {
        let digests = [
            "alpine@sha256:aa".to_string(),
            "ghcr.io/acme/pdf@sha256:bb".into(),
        ];
        let exact = |image| super::exact_image(image, &digests);
        assert_eq!(exact("alpine:3").as_deref(), Some("alpine@sha256:aa"));
        let long = "docker.io/library/alpine";
        assert_eq!(exact(long), Some(format!("{long}@sha256:aa")));
        assert_eq!(
            exact("ghcr.io/acme/pdf:latest").as_deref(),
            Some("ghcr.io/acme/pdf@sha256:bb")
        );
        assert_eq!(exact("registry.example:5000/acme/pdf"), None);
    }
}
