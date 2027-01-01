//! `config`: read, set, checked and applied.

use super::*;

pub fn config_cli(args: &[String]) -> ExitCode {
    let parsed = match parse_or_exit(args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let path = match config::json_path_for_cli() {
        Ok(path) => path,
        Err(err) => return emit(Out::fail(EXIT_FAILED, err.0), parsed.json),
    };
    let words: Vec<&str> = parsed.words.iter().map(String::as_str).collect();
    let mut out = config_command(&path, &words, parsed.reveal);
    let wants_apply = matches!(words.first(), Some(&"apply") | Some(&"reset"))
        || (parsed.apply && matches!(words.first(), Some(&"set") | Some(&"unset")));
    if out.code == 0 && wants_apply {
        match apply(&path) {
            Ok(applied) => {
                out.text = format!("{}\n{}", out.text, applied.text).trim().to_string();
                out.json["restarted"] = applied.json["restarted"].clone();
                out.json["applied"] = Value::Bool(true);
            }
            Err(msg) => out = Out::fail(EXIT_FAILED, msg),
        }
    }
    emit(out, parsed.json)
}

/// Everything `config` does to the file. Applying is separate, so this part
/// runs in a test with no service.
pub fn config_command(path: &Path, words: &[&str], reveal: bool) -> Out {
    let shown = |map: &JsonMap| {
        if reveal {
            map.clone()
        } else {
            config::masked(map)
        }
    };
    // A machine with no file yet starts from the defaults.
    let load = || -> Result<JsonMap, ConfigError> {
        if path.exists() {
            config::read_json(path)
        } else {
            Ok(config::default_map())
        }
    };
    let broken = |err: ConfigError| {
        Out::fail(
            EXIT_INVALID,
            format!(
                "{}. `shutup-and-run config reset` writes the factory defaults.",
                err.0
            ),
        )
    };
    match words {
        ["show"] => match load() {
            Ok(map) => {
                let loaded = Settings::from_json_map(&map);
                let problem = loaded.as_ref().err().map(|e| e.0.clone());
                // What runs, defaults filled in: a key that is not in the
                // file still has a value, and this is where it is seen.
                let effective = loaded.as_ref().ok().map(effective_json);
                let in_force = loaded
                    .as_ref()
                    .ok()
                    .map(|s| {
                        format!(
                            "\nin force, defaults filled in:\n  poll_interval_secs {}\n  {}",
                            s.poll_interval.as_secs(),
                            crate::status::Limits::of(s).line()
                        )
                    })
                    .unwrap_or_default();
                let map = shown(&map);
                Out::ok(
                    json!({"path": path, "config": map, "valid": problem.is_none(), "problem": problem, "effective": effective}),
                    format!("{}{in_force}", config::to_text(&map).trim_end()),
                )
            }
            Err(err) => broken(err),
        },
        ["keys"] => {
            let keys: Vec<Value> = config::KEYS
                .iter()
                .map(|k| {
                    json!({
                        "key": k.name,
                        "type": format!("{:?}", k.kind).to_lowercase(),
                        "secret": k.secret,
                        "page": format!("{:?}", k.page).to_lowercase(),
                    })
                })
                .collect();
            let text: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{:<24} {:<5} page: {}",
                        k["key"].as_str().unwrap_or(""),
                        k["type"].as_str().unwrap_or(""),
                        k["page"].as_str().unwrap_or("")
                    )
                })
                .collect();
            Out::ok(json!({"keys": keys}), text.join("\n"))
        }
        ["get", name] => {
            let key = match config::find_key(name) {
                Ok(key) => key,
                Err(err) => return Out::fail(EXIT_USAGE, err.0),
            };
            match load() {
                Ok(map) => {
                    let value = shown(&map).get(key.name).cloned();
                    let text = match &value {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                        None => String::new(),
                    };
                    Out::ok(
                        json!({"key": key.name, "set": value.is_some(), "value": value}),
                        text,
                    )
                }
                Err(err) => broken(err),
            }
        }
        ["set", name, raw] => {
            let key = match config::find_key(name) {
                Ok(key) => key,
                Err(err) => return Out::fail(EXIT_USAGE, err.0),
            };
            let value = match config::parse_value(key, raw) {
                Ok(value) => value,
                Err(err) => return Out::fail(EXIT_INVALID, err.0),
            };
            let mut map = match load() {
                Ok(map) => map,
                Err(err) => return broken(err),
            };
            map.insert(key.name.to_string(), value);
            written(path, &map, key.name)
        }
        ["unset", name] => {
            let key = match config::find_key(name) {
                Ok(key) => key,
                Err(err) => return Out::fail(EXIT_USAGE, err.0),
            };
            let mut map = match load() {
                Ok(map) => map,
                Err(err) => return broken(err),
            };
            map.remove(key.name);
            written(path, &map, key.name)
        }
        ["validate"] => match load().and_then(|map| Settings::from_json_map(&map)) {
            Ok(settings) => {
                let warning = poll_interval_note(&settings);
                Out::ok(
                    json!({"path": path, "warning": warning}),
                    match &warning {
                        Some(note) => format!("{} is valid\nwarning: {note}", path.display()),
                        None => format!("{} is valid", path.display()),
                    },
                )
            }
            Err(err) => Out::fail(EXIT_INVALID, err.0),
        },
        ["apply"] => match load().and_then(|map| Settings::from_json_map(&map).map(|_| ())) {
            Ok(()) => Out::ok(json!({"path": path}), ""),
            Err(err) => Out::fail(EXIT_INVALID, err.0),
        },
        ["reset"] => {
            let old = config::read_json(path)
                .or_else(|_| config::read_json(&config::backup_path(path)))
                .ok();
            let map = config::reset_map(old.as_ref());
            match config::save_json(path, &map) {
                Ok(()) => Out::ok(
                    json!({"path": path, "reset": true}),
                    format!("{} is back to the factory defaults", path.display()),
                ),
                Err(err) => Out::fail(EXIT_FAILED, err.0),
            }
        }
        _ => Out::fail(
            EXIT_USAGE,
            "usage: shutup-and-run config show|get KEY|set KEY VALUE|unset KEY|validate|apply|reset|keys [--json]. See --help.",
        ),
    }
}

/// The values the service runs on for the keys that have a default worth
/// seeing: the resource limits and the poll interval.
pub fn effective_json(settings: &Settings) -> Value {
    let mut value = serde_json::to_value(crate::status::Limits::of(settings)).unwrap_or_default();
    value["poll_interval_secs"] = json!(settings.poll_interval.as_secs());
    value["max_slots"] = json!(settings.max_slots);
    value["min_idle_secs"] = json!(settings.min_idle_secs);
    value
}

/// Said wherever a config is looked at, when its interval was under the minimum.
pub fn poll_interval_note(settings: &Settings) -> Option<String> {
    settings.poll_interval_raised_from.map(|asked| {
        format!(
            "poll_interval_secs is {asked} in the config, under the minimum of {min}: the worker polls every {min} s",
            min = config::MIN_POLL_INTERVAL_SECS
        )
    })
}

pub(super) fn poll_interval_check(settings: &Settings) -> Option<Check> {
    poll_interval_note(settings)
        .map(|note| soft("poll-interval", false, note).coded("POLL_INTERVAL_RAISED"))
}

pub(super) fn written(path: &Path, map: &JsonMap, name: &str) -> Out {
    match config::save_json(path, map) {
        Ok(()) => Out::ok(
            json!({"path": path, "key": name, "applied": false}),
            format!("{name} saved. `shutup-and-run config apply` restarts the service on it."),
        ),
        Err(err) => Out::fail(EXIT_INVALID, format!("not saved: {}", err.0)),
    }
}

/// Ask the running service to restart on the file, and wait for the new one.
/// The service re-executes itself on SIGHUP, so this needs no service manager.
pub fn apply(path: &Path) -> Result<Out, String> {
    let map = config::read_json(path).map_err(|e| e.0)?;
    let settings = Settings::from_json_map(&map).map_err(|e| e.0)?;
    let status_path = crate::status::status_path(&settings.history_path);
    let before = read_status(&status_path);
    let running = before
        .as_ref()
        .filter(|s| !is_stopped(s))
        .and_then(|s| s["pid"].as_u64())
        .filter(|pid| is_our_process(*pid));
    if running.is_some() {
        may_restart(before.as_ref(), cfg!(windows))?;
    }
    let Some(pid) = running else {
        return Ok(Out::ok(
            json!({"restarted": false}),
            "the service is not running; it reads the config when it starts",
        ));
    };
    let started_before = before
        .as_ref()
        .map(|s| s["started_at"].clone())
        .unwrap_or(Value::Null);
    hang_up(pid)?;
    let deadline = std::time::Instant::now() + APPLY_WAIT;
    while std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        let Some(now) = read_status(&status_path) else {
            continue;
        };
        if now["started_at"] == started_before || now["state"] == "stopped" {
            continue;
        }
        if now["state"] == "failed" && now["slots_total"].is_null() {
            return Err(format!(
                "the service restarted and failed: {}. Run `shutup-and-run doctor`.",
                now["last_error"].as_str().unwrap_or("no reason recorded")
            ));
        }
        return Ok(Out::ok(
            json!({"restarted": true}),
            "applied: the service restarted on the new config",
        ));
    }
    Err(format!(
        "the service did not come back within {} s. Run `shutup-and-run doctor`.",
        APPLY_WAIT.as_secs()
    ))
}

pub(super) fn read_status(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(super) fn is_stopped(status: &Value) -> bool {
    status["state"] == "stopped"
        || crate::status::is_stale(
            status["updated_at"].as_str().unwrap_or(""),
            crate::status::now_unix(),
        )
}

/// On Linux a job outlives the service. A Windows server's scripts end with
/// it (their Job Objects are its own), so there a restart waits for none.
pub(super) fn may_restart(status: Option<&Value>, windows: bool) -> Result<(), String> {
    let running = status.and_then(|s| s["slots_used"].as_u64()).unwrap_or(0);
    if windows && running > 0 {
        return Err(format!(
            "{running} script(s) running, and a restart would end them: the config file is as you left it, but the server still runs on the one before. Run `shutup-and-run config apply` when none is running."
        ));
    }
    Ok(())
}

/// The heartbeat of the status file, read before this, says it is alive.
#[cfg(windows)]
pub(super) fn is_our_process(_pid: u64) -> bool {
    true
}

#[cfg(not(windows))]
pub(super) fn is_our_process(pid: u64) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|name| name.trim() == "shutup-and-run")
        .unwrap_or(false)
}

#[cfg(unix)]
pub(super) fn hang_up(pid: u64) -> Result<(), String> {
    // SAFETY: kill takes two integers and touches no memory of ours.
    let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGHUP) };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!(
            "could not signal the service (pid {pid}): {}. Run this as root.",
            std::io::Error::last_os_error()
        ))
    }
}

/// A Windows server (`crate::native`) has no signal to take: its process is
/// ended and its logon task run again, as `install.ps1` does.
#[cfg(not(unix))]
pub(super) fn hang_up(_pid: u64) -> Result<(), String> {
    crate::wsl::restart_server_task().map_err(|e| {
        format!("{e}. Run the install line again: it restarts the server on the config.")
    })
}

// ---------------------------------------------------------------------------
// pause, resume
