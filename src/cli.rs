//! The commands an agent runs on the machine: `config`, `status`, `doctor`,
//! `pause` and `resume`. None asks a question. Each takes `--json`, and the
//! exit codes are the same everywhere:
//!
//! 0 done, 1 it did not work or the doctor found a problem, 2 the command
//! line is wrong, 3 the config or the value is invalid (nothing was written).
//!
//! On Windows the `.exe` forwards `config`, `pause`, `resume` and `bans` to
//! this same code inside the distribution, so there is one implementation.

mod checks;
mod doctor;
mod pause;
mod settings;

use crate::config::{self, ConfigError, JsonMap, Settings};
use serde_json::{json, Value};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

pub use checks::*;
pub use doctor::*;
pub use pause::*;
pub use settings::*;

pub const EXIT_FAILED: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_INVALID: u8 = 3;

const ISSUES_URL: &str = "https://github.com/nailtongomes/shutup-and-run/issues/new";
/// A browser and GitHub both take a URL of about 8 KiB. The report is cut to fit.
const ISSUE_BODY_MAX: usize = 5000;
const APPLY_WAIT: Duration = Duration::from_secs(60);

pub fn usage() -> &'static str {
    "\
Every command below is non-interactive and takes --json (one JSON object on
stdout, with \"ok\": true or false and \"error\" when false).
Exit codes: 0 done; 1 failed, or the doctor found a problem; 2 wrong command
line; 3 invalid config or value, and nothing was written.

shutup-and-run config show [--reveal]
    the whole config file. Secrets, and the values of the poll URL's query,
    print as *** unless --reveal.
shutup-and-run config get KEY [--reveal]
    one value. Prints nothing when the key is not set.
shutup-and-run config set KEY VALUE [--apply]
    validate the whole config with the new value, then write it. An invalid
    value is refused with the reason and the file is left as it was.
    A list is comma separated: config set allowlist alpine,ghcr.io/owner/img
shutup-and-run config unset KEY [--apply]
    remove a key, so its default applies.
shutup-and-run config validate
    check the file as the service would. Exit 3 with the reason when invalid.
shutup-and-run config apply
    restart the service on the file and wait until it is back. Running
    containers are left alone. A restart also resumes a paused worker,
    unless it was paused with --for.
shutup-and-run config reset
    factory reset of the config: one slot, nothing to poll, admin/admin. The
    tokens, the worker name and the listen address are kept when readable.
    Then applies it.
shutup-and-run config keys
    every key with its type and where it can be edited.

shutup-and-run status
    what the worker is doing now: state (idle, active, draining, failed,
    stopped), slots, running job ids, the last error, the last poll error.
    Exit 1 when it is not running.
shutup-and-run doctor [--report]
    check the config, Docker, the service, a forgotten pause, bans and the
    poll URL. Every failed line has a `hint:` with the command to run.
    --report also prints a diagnostic report with secrets masked and a URL
    that opens a new GitHub issue with it filled in. Exit 1 when unhealthy.
shutup-and-run diagnostics [--json]
    a server's read-only look at its host: what uses the CPU and where,
    containers that are not jobs, open ports, memory pressure, logs, and
    what starts again by itself. `shutup-and-run diagnostics --help`.
shutup-and-run pause [--for 30m|2h|1d|day | --until HH:MM] | resume
    stop or start taking new work. Running containers are left alone.
    --for ends the pause by itself after that long (1m to 7d); --for day
    ends it at midnight and --until 08:00 at that time, on the PC's clock.
shutup-and-run jobs [--limit N]
    the last N jobs, newest first (default 20): id, image, start, end,
    duration, exit code, status (running, ok, failed, timeout, killed) and
    why it failed. Never a job's env, command, payload or logs.
shutup-and-run safety [status] | revoke
    whether a new job may start for the sake of the computer's owner, and
    why not. `safety authorize` is the one command here that asks a
    question: it is for the owner, at a terminal. `safety authorize
    --owner-consent` records instead the consent the owner gave in the
    contract. `shutup-and-run safety --help`.

Every failure, and every doctor or check line that is not ok, carries a
`hint`: the next step, short, with the command when there is one. In JSON it
is the `hint` field beside `code`. Its language is the config key `language`:
    shutup-and-run config set language pt
(en is the default). docs/FOR-AGENTS.md lists every code with its hint.

The poll URL may carry a query that pairs this machine with a person
(?cpf=...&email=...). It is only a filter: the poll token is what the server
approves. Its values print as *** everywhere; `config get poll_url --reveal`
shows them.

Resource limits, for a machine someone is working on:
    shutup-and-run config set resource_profile shared-pc --apply
turns on the shared-PC profile (the default on Windows): each job gets at most
1 CPU and 2g of memory with no extra swap, and no new job starts with less
than 2g of memory or 5g of disk free. On a machine with under 4g the two
memory figures are half of what it has. `none` turns the profile off. Each
figure has its own key: max_job_cpus, max_job_memory, min_free_memory,
min_free_disk (sizes like 2g or 512m; 0 turns a min_free check off). A job
that asks for more than the machine's limit is refused with the limit in the
answer. `status --json` shows the limits in force under `limits`, and
`waiting_for` says why no job starts while memory or disk is short.
On Windows, `config set min_idle_secs 300 --apply` starts a job only after the
PC was not used for five minutes (0, the default: at any time). A running job
is never stopped for it.

First run, with no orchestrator: `shutup-and-run demo --help` documents
version, config check, job validate, demo, demo sign and certificate.

The config is one JSON file: /etc/shutup-and-run/config.json (on Windows,
inside the shutup-and-run WSL distribution). Schema:
docs/schemas/worker-config.schema.json. Guide: docs/FOR-AGENTS.md."
}

// ---------------------------------------------------------------------------
// Output

#[derive(Debug)]
pub struct Out {
    pub code: u8,
    pub json: Value,
    pub text: String,
}

impl Out {
    pub(crate) fn ok(mut json: Value, text: impl Into<String>) -> Self {
        json["ok"] = Value::Bool(true);
        Out {
            code: 0,
            json,
            text: text.into(),
        }
    }

    pub(crate) fn fail(code: u8, error: impl Into<String>) -> Self {
        let error = error.into();
        Out {
            code,
            json: json!({"ok": false, "error": error}),
            text: error,
        }
    }
}

pub(crate) fn emit(mut out: Out, as_json: bool) -> ExitCode {
    use std::io::Write;
    crate::hints::attach(&mut out.json, out.code);
    // Written, not printed: a reader that stops early (`| head`) is not an
    // error of this program.
    if as_json {
        let _ = writeln!(std::io::stdout(), "{}", out.json);
    } else if out.code == 0 {
        if !out.text.is_empty() {
            let _ = writeln!(std::io::stdout(), "{}", out.text);
        }
    } else {
        eprintln!("shutup-and-run: {}", out.text);
        if let Some(hint) = out.json["hint"].as_str() {
            eprintln!("hint: {hint}");
        }
    }
    ExitCode::from(out.code)
}

/// The JSON of a failure that has only a message, for the places that print
/// one without an `Out`.
pub fn failure_json(code: &str, error: &str) -> Value {
    let mut value = json!({"ok": false, "code": code, "error": error});
    crate::hints::attach(&mut value, EXIT_FAILED);
    value
}

/// Splits `--json`, `--reveal`, `--apply`, `--report` and `--help` from the rest.
struct Args {
    words: Vec<String>,
    json: bool,
    reveal: bool,
    apply: bool,
    report: bool,
    help: bool,
}

fn split_args(args: &[String]) -> Result<Args, String> {
    let mut out = Args {
        words: Vec::new(),
        json: false,
        reveal: false,
        apply: false,
        report: false,
        help: false,
    };
    let mut literal = false;
    for arg in args {
        match arg.as_str() {
            _ if literal => out.words.push(arg.clone()),
            "--" => literal = true,
            "--json" => out.json = true,
            "--reveal" => out.reveal = true,
            "--apply" => out.apply = true,
            "--report" => out.report = true,
            "-h" | "--help" | "help" => out.help = true,
            // A value may start with a dash only after `--`.
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            _ => out.words.push(arg.clone()),
        }
    }
    Ok(out)
}

fn parse_or_exit(args: &[String]) -> Result<Args, ExitCode> {
    match split_args(args) {
        Ok(parsed) if parsed.help => {
            println!("{}", usage());
            Err(ExitCode::SUCCESS)
        }
        Ok(parsed) => Ok(parsed),
        Err(msg) => {
            let as_json = args.iter().any(|a| a == "--json");
            Err(emit(Out::fail(EXIT_USAGE, msg), as_json))
        }
    }
}

// ---------------------------------------------------------------------------
// config

pub fn status_cli(args: &[String]) -> ExitCode {
    let parsed = match parse_or_exit(args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let path = if cfg!(windows) {
        Ok(crate::wsl::data_dir().join("status.json"))
    } else {
        Settings::history_path()
            .map(|history| crate::status::status_path(&history))
            .map_err(|e| e.0)
    };
    let worker_missing = crate::android::PHONE || path.as_ref().is_ok_and(|p| !p.exists());
    let out = match path {
        // A phone has no worker, and says so even before `internet on`.
        _ if crate::android::PHONE => Out::ok(
            json!({"worker": "not installed", "internet": "off"}),
            "worker: not installed (a phone lends only its internet connection)\ninternet sharing: off",
        ),
        Ok(path) => status_out(&path, crate::status::now_unix()),
        Err(msg) => Out::fail(EXIT_FAILED, msg),
    };
    emit(
        with_internet(out, worker_missing, crate::internet::summary()),
        parsed.json,
    )
}

/// `status` on a PC that also lends its internet connection: its section
/// and one line. On a PC that only lends it, that is the whole answer.
pub fn with_internet(
    mut out: Out,
    worker_missing: bool,
    internet: Option<(Value, String, bool)>,
) -> Out {
    let Some((value, line, healthy)) = internet else {
        return out;
    };
    if worker_missing {
        out = Out::ok(json!({"worker": "not installed"}), "worker: not installed");
        if !healthy {
            out.code = EXIT_FAILED;
            out.json["ok"] = Value::Bool(false);
            out.json["error"] = Value::String(format!("internet sharing: {line}"));
            if let Some(code) = value["checks"][0]["code"].as_str() {
                out.json["code"] = Value::String(code.to_string());
            }
        }
    }
    out.json["internet"] = value;
    out.text = format!("{}\ninternet: {line}", out.text);
    out
}

pub fn status_out(path: &Path, now: i64) -> Out {
    let Some(mut status) = read_status(path).filter(Value::is_object) else {
        return Out::fail(
            EXIT_FAILED,
            format!(
                "{} is missing or unreadable: the service has not run. Run `shutup-and-run doctor`.",
                path.display()
            ),
        );
    };
    let stale = crate::status::is_stale(status["updated_at"].as_str().unwrap_or(""), now);
    status["stale"] = Value::Bool(stale);
    let state = status["state"].as_str().unwrap_or("unknown").to_string();
    let mut text = format!(
        "state: {}\nslots: {} of {} in use\n",
        if stale {
            "dead (status.json is stale)"
        } else {
            &state
        },
        status["slots_used"],
        status["slots_total"]
    );
    if let Some(limits) = serde_json::from_value::<crate::status::Limits>(status["limits"].clone())
        .ok()
        .filter(|limits| !limits.profile.is_empty())
    {
        text.push_str(&format!("limits: {}\n", limits.line()));
    }
    if let (Some(at), Some(how)) = (
        status["last_poll_at"].as_str(),
        status["last_poll_status"].as_str(),
    ) {
        text.push_str(&format!("last poll: {at} ({how})\n"));
    }
    for field in ["last_error", "poll_error", "waiting_for", "config_warning"] {
        if let Some(value) = status[field].as_str() {
            text.push_str(&format!("{field}: {value}\n"));
        }
    }
    text.push_str(&status_more(&status));
    let running = !stale && matches!(state.as_str(), "idle" | "active" | "draining");
    let mut out = Out::ok(status, text.trim_end());
    if !running {
        out.code = EXIT_FAILED;
        out.json["ok"] = Value::Bool(false);
        out.json["error"] = Value::String(format!(
            "the worker is not running ({})",
            if stale { "stale" } else { &state }
        ));
        out.text = format!("{}\nRun `shutup-and-run doctor`.", out.text);
    }
    out
}

/// The rest of `status.json` worth a line, each only when there is
/// something to say: a pause with an end, `lend_hours` and its clock, the
/// battery, memory to free, a WSL2 clock that is off, the last cleanup.
fn status_more(status: &Value) -> String {
    let mut lines = Vec::new();
    for pull in status["pulling"].as_array().into_iter().flatten() {
        lines.push(format!(
            "downloading the image of {}: {} of {}",
            pull["id"].as_str().unwrap_or("?"),
            crate::resources::human(pull["done_bytes"].as_u64().unwrap_or(0)),
            crate::resources::human(pull["total_bytes"].as_u64().unwrap_or(0))
        ));
    }
    if let Some(until) = status["paused_until"].as_str() {
        lines.push(format!("paused until: {until}"));
    }
    let lending = &status["lending"];
    if let Some(hours) = lending["lend_hours"].as_str() {
        lines.push(format!(
            "lend_hours: {hours} (now {})",
            lending["clock"].as_str().unwrap_or("?")
        ));
    }
    if let Some(hold) = lending["hold"]["code"].as_str() {
        lines.push(format!(
            "not lending now: {hold} ({})",
            lending["hold"]["detail"].as_str().unwrap_or("")
        ));
    }
    if let Some(percent) = lending["battery_percent"].as_u64() {
        lines.push(format!("on the battery: {percent}%"));
    }
    if let Some(skew) = lending["clock_skew_secs"].as_i64() {
        lines.push(format!("clock: WSL2 is {skew} s off Windows"));
    }
    let memory = &status["memory"];
    if let Some(place) = memory["short_of"].as_str() {
        lines.push(format!(
            "memory: free about {} ({place})",
            crate::resources::human(memory["to_free_bytes"].as_u64().unwrap_or(0))
        ));
    }
    let waited = memory["waited_today_secs"].as_u64().unwrap_or(0);
    if waited > 0 {
        lines.push(format!(
            "waited for memory today: {}",
            crate::memory::duration_text(waited)
        ));
    }
    if let (Some(at), Some(images)) = (
        status["cleanup"]["at"].as_str(),
        status["cleanup"]["images"].as_u64(),
    ) {
        lines.push(format!(
            "last cleanup: {at}, {images} images removed, {} freed",
            crate::resources::human(status["cleanup"]["freed_bytes"].as_u64().unwrap_or(0))
        ));
    }
    lines.iter().map(|l| format!("{l}\n")).collect()
}

// ---------------------------------------------------------------------------
// doctor

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    /// A failed check that does not make the doctor exit 1: the worker runs,
    /// and this is something to know about.
    pub soft: bool,
    /// What was found: the cause, when it failed.
    pub detail: String,
    /// What the hint of this check's code names: an address, an image, a
    /// number. It fills the `{}` of the catalogue's sentence.
    pub arg: String,
    /// A stable identifier of what was found, for a program: `DOCKER_UNAVAILABLE`.
    /// Empty means the default, the name and the outcome: `DOCKER_OK`.
    pub code: String,
    /// The next step, already in a language: set only on a check read back
    /// from another process. Empty means the catalogue's hint for the code.
    pub hint: String,
}

pub fn check(name: &str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name: name.to_string(),
        ok,
        soft: false,
        detail: detail.into(),
        arg: String::new(),
        code: String::new(),
        hint: String::new(),
    }
}

pub fn soft(name: &str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        soft: true,
        ..check(name, ok, detail)
    }
}

impl Check {
    /// The detail the hint names. Kept only on a check that is not ok.
    pub fn with(mut self, arg: impl Into<String>) -> Self {
        if !self.ok {
            self.arg = arg.into();
        }
        self
    }

    /// Names what went wrong. Kept only on a check that is not ok, so one
    /// expression can build both outcomes.
    pub fn coded(mut self, code: &str) -> Self {
        if !self.ok {
            self.code = code.to_string();
        }
        self
    }

    /// The stable code: the one given, or NAME_OK, NAME_WARNING, NAME_FAILED.
    pub fn code(&self) -> String {
        if !self.code.is_empty() {
            return self.code.clone();
        }
        let name = self.name.to_ascii_uppercase().replace('-', "_");
        let outcome = match self.mark() {
            "ok" => "OK",
            "warn" => "WARNING",
            _ => "FAILED",
        };
        format!("{name}_{outcome}")
    }

    /// The next step in the configured language. Empty when the check is ok.
    pub fn hint(&self) -> String {
        if self.ok {
            String::new()
        } else if !self.hint.is_empty() {
            self.hint.clone()
        } else {
            crate::hints::hint(&self.code()).replace("{}", &self.arg)
        }
    }

    fn mark(&self) -> &'static str {
        if self.ok {
            "ok"
        } else if self.soft {
            "warn"
        } else {
            "fail"
        }
    }
}

pub fn report(checks: &[Check]) -> (String, bool) {
    let mut text = String::new();
    let mut healthy = true;
    for c in checks {
        let mark = match c.mark() {
            "ok" => "ok  ",
            "warn" => "--  ",
            _ => {
                healthy = false;
                "FAIL"
            }
        };
        text.push_str(&format!("{mark} {:<22} {}\n", c.name, c.detail));
        if !c.ok {
            text.push_str(&format!("     {:<22} hint: {}\n", "", c.hint()));
        }
    }
    (text, healthy)
}

pub fn checks_json(checks: &[Check]) -> Value {
    checks
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "code": c.code(),
                "status": c.mark(),
                "detail": c.detail,
                "hint": if c.ok { Value::Null } else { Value::String(c.hint()) },
                // The same sentence under its old name, for a reader of 0.2.8.
                "fix": if c.ok { Value::Null } else { Value::String(c.hint()) },
            })
        })
        .collect()
}

pub fn checks_from_json(value: &Value) -> Vec<Check> {
    value
        .as_array()
        .map(|list| {
            list.iter()
                .map(|c| Check {
                    name: c["name"].as_str().unwrap_or("?").to_string(),
                    ok: c["status"] == "ok",
                    soft: c["status"] == "warn",
                    detail: c["detail"].as_str().unwrap_or("").to_string(),
                    arg: String::new(),
                    code: c["code"].as_str().unwrap_or("").to_string(),
                    hint: c["hint"].as_str().unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
