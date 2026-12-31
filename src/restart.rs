//! Restarting a Windows server's machine when its owner asks (0.4.1):
//! `POST /v1/restart`. On unless `remote_restart` is off, at the machine or
//! from the panel (1.4.0; before, off until set at the machine); only while
//! nothing runs; and only when Windows signs in by itself afterwards, or the
//! server would not come back.
//!
//! The request chooses nothing: no time, no flag, no message, and there is
//! no way to shut the machine down.

use crate::launcher::{Launcher, UpgradeHold};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::json;
use std::sync::Arc;

pub const OFF: &str = "RESTART_OFF";
/// Windows did not take the order: this user may not restart the machine.
pub const REFUSED: &str = "RESTART_REFUSED";
/// Seconds Windows waits, for the answer to arrive and the logs to be kept.
const AFTER_SECS: u32 = 10;
/// No job starts for this long: past it the restart did not happen.
const HOLD_SECS: i64 = 300;

pub fn api_routes() -> Router<Arc<Launcher>> {
    Router::new().route("/v1/restart", post(restart))
}

/// Seconds since the machine started. `None` elsewhere than on Windows.
#[cfg(windows)]
pub fn uptime_secs() -> Option<u64> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount64() -> u64;
    }
    // SAFETY: no arguments, a number back.
    Some(unsafe { GetTickCount64() } / 1000)
}

#[cfg(not(windows))]
pub fn uptime_secs() -> Option<u64> {
    None
}

fn refused(status: StatusCode, code: &'static str, error: String) -> Response {
    (status, Json(json!({"error": error, "code": code}))).into_response()
}

async fn restart(State(launcher): State<Arc<Launcher>>) -> Response {
    if !launcher.effective().remote_restart {
        return refused(
            StatusCode::CONFLICT,
            OFF,
            "remote_restart is off on this server".into(),
        );
    }
    if crate::ready::read().autologon != Some(true) {
        return refused(
            StatusCode::CONFLICT,
            crate::ready::NO_AUTOLOGON,
            "after a restart this server would wait for a person to sign in".into(),
        );
    }
    match launcher.hold_for_upgrade(HOLD_SECS).await {
        Ok(UpgradeHold::Held) => {}
        Ok(UpgradeHold::Busy(running)) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"error": "jobs running", "code": "JOBS_RUNNING", "running": running})),
            )
                .into_response()
        }
        Ok(UpgradeHold::Already) => {
            return refused(
                StatusCode::CONFLICT,
                "UPGRADE_RUNNING",
                "an update or a restart is on its way".into(),
            )
        }
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": err.to_string()})),
            )
                .into_response()
        }
    }
    let asked = tokio::task::spawn_blocking(order)
        .await
        .unwrap_or_else(|err| Err(err.to_string()));
    match asked {
        Ok(()) => {
            tracing::info!(in_secs = AFTER_SECS, "the machine restarts, as asked");
            (
                StatusCode::ACCEPTED,
                Json(json!({"restarting": true, "in_secs": AFTER_SECS})),
            )
                .into_response()
        }
        Err(why) => {
            launcher.release_hold();
            tracing::warn!("the restart was refused: {why}");
            refused(StatusCode::INTERNAL_SERVER_ERROR, REFUSED, why)
        }
    }
}

/// Windows' own `shutdown.exe`, by its full path, with fixed arguments.
/// With a wait, Windows closes the programs left open (`/t` implies `/f`).
fn order() -> Result<(), String> {
    // The tests ask for it too, and a CI machine signs in by itself: it went
    // down in the middle of them.
    if cfg!(test) {
        return Err("a test does not restart the machine it runs on".into());
    }
    if !cfg!(windows) {
        return Err("only a Windows server restarts its machine".into());
    }
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut command = std::process::Command::new(format!(r"{root}\System32\shutdown.exe"));
    command
        .args(["/r", "/t", &AFTER_SECS.to_string()])
        .args(["/c", "shutup-and-run: restart asked by its owner"])
        .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        command.creation_flags(0x0800_0000);
    }
    let out = command.output().map_err(|err| err.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let said = [out.stderr, out.stdout].concat();
    let said = crate::wsl::decode_console(&said);
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    Err(if said.is_empty() {
        format!("shutdown.exe: {}", out.status)
    } else {
        said.chars().take(300).collect()
    })
}
