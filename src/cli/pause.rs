//! `pause`, `resume`, and `safety`: the consent of the PC's owner.

use super::*;

/// `30m`, `2h` or `1d`: how long `pause --for` lasts, in seconds. From a
/// minute to a week; a longer pause is one until someone resumes.
pub fn pause_span(text: &str) -> Option<u64> {
    let (number, unit) = text.split_at(text.len().checked_sub(1)?);
    let number: u64 = number.parse().ok()?;
    let secs = number.checked_mul(match unit {
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    })?;
    (60..=7 * 86_400).contains(&secs).then_some(secs)
}

/// How long a timed pause lasts: `--for 30m|2h|1d|day` (`day` is until
/// midnight) or `--until HH:MM`, both on the PC's clock (`offset`). None for
/// a value it does not take.
pub fn pause_secs(flag: &str, value: &str, offset: i64, now_unix: i64) -> Option<u64> {
    match (flag, value) {
        ("--for", "day") => Some(crate::lending::secs_to_minute(0, offset, now_unix)),
        ("--for", span) => pause_span(span),
        ("--until", at) => {
            let (h, m) = at.split_once(':')?;
            let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
            (h < 24 && m < 60 && at.len() == 5)
                .then(|| crate::lending::secs_to_minute(h * 60 + m, offset, now_unix))
        }
        _ => None,
    }
}

/// How far the PC's clock is ahead of UTC, as the service last wrote it:
/// on Windows the Windows zone, which the CLI inside WSL2 does not know.
pub(super) fn pc_offset(now_unix: i64) -> i64 {
    Settings::history_path()
        .ok()
        .and_then(|history| read_status(&crate::status::status_path(&history)))
        .and_then(|status| status["lending"]["utc_offset_secs"].as_i64())
        .unwrap_or_else(|| crate::lending::offset_secs(None, now_unix))
}

/// The drain flag, written where the running service reads it on every
/// request. No HTTP, so it works with any listen address and with TLS.
/// `pause --for 2h` writes when it ends instead, and the worker takes work
/// again by itself then.
pub fn pause_cli(pause: bool, args: &[String]) -> ExitCode {
    let mut args = args.to_vec();
    let mut span = None;
    let now = crate::status::now_unix();
    let mut offset = None;
    if let Some(at) = args.iter().position(|a| a == "--for" || a == "--until") {
        let as_json = args.iter().any(|a| a == "--json");
        let flag = args[at].clone();
        let value = args.get(at + 1).cloned().unwrap_or_default();
        let pc = pc_offset(now);
        match pause_secs(&flag, &value, pc, now) {
            Some(secs) if pause => {
                span = Some(secs);
                offset = Some(pc);
            }
            _ => {
                return emit(
                    Out::fail(
                        EXIT_USAGE,
                        if !pause {
                            format!("{flag} is for pause, not resume")
                        } else if flag == "--until" {
                            "--until takes a time of day on the PC's clock: 08:00, 13:30"
                                .to_string()
                        } else {
                            "--for takes a time from 1m to 7d, or day for the rest of the day: 30m, 2h, 1d, day".to_string()
                        },
                    ),
                    as_json,
                )
            }
        }
        args.drain(at..(at + 2).min(args.len()));
    }
    let parsed = match parse_or_exit(&args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let done = Settings::history_path()
        .map_err(|e| e.0)
        .and_then(|path| {
            if path.exists() {
                crate::store::Store::open(&path).map_err(|e| e.to_string())
            } else {
                Err(format!(
                    "{} does not exist: the service has not run yet",
                    path.display()
                ))
            }
        })
        .and_then(|store| {
            match span {
                Some(secs) => {
                    let until = now + secs as i64;
                    store.pause_until(until).map(|()| Some(until))
                }
                None => store.set_draining(pause).map(|()| None),
            }
            .map_err(|e| e.to_string())
        });
    let out = match done {
        Ok(Some(until)) => {
            let at = crate::status::unix_to_iso(until);
            let local = crate::lending::Local::at(until, offset.unwrap_or(0));
            Out::ok(
                json!({"paused": true, "paused_until": at}),
                format!(
                    "paused until {at} ({local} on the PC's clock): no new work is taken until then"
                ),
            )
        }
        Ok(None) => Out::ok(
            json!({"paused": pause, "paused_until": null}),
            if pause {
                "paused: no new work is taken"
            } else {
                "resumed: the worker takes work again"
            },
        ),
        Err(msg) => Out::fail(EXIT_FAILED, msg),
    };
    emit(out, parsed.json)
}

// ---------------------------------------------------------------------------
// safety

pub fn safety_usage() -> &'static str {
    "\
shutup-and-run safety [status] [--json]
    whether a new job may start for the sake of this computer's owner:
    healthy, warning or blocked, why, the owner's authorization and the last
    resource incidents. From the running service.
shutup-and-run safety authorize
    for the owner, at the machine, in a terminal: shows the risks there are
    now and the notice, and asks. Without a terminal, or with --json, it
    exits 1 with AUTHORIZATION_REQUIRED and changes nothing.
shutup-and-run safety authorize --owner-consent [--json]
    for whoever installs the machine, when its owner agreed in the contract
    to lend it under every warning: records that consent (channel
    `contract`) without asking, for this notice version. Blocked conditions
    still block. The service does not need to be running.
shutup-and-run safety revoke [--json]
    withdraw the authorization. Jobs under a warning wait again."
}

/// What the running service last said about safety. None when it is not
/// running, or is a build from before there was such a thing.
pub(super) fn safety_from_status() -> Result<crate::safety::Report, String> {
    let path = Settings::history_path()
        .map(|history| crate::status::status_path(&history))
        .map_err(|e| e.0)?;
    let status = read_status(&path)
        .filter(|s| !is_stopped(s))
        .ok_or("the worker is not running: its safety state is not known")?;
    serde_json::from_value(status["safety"].clone())
        .map_err(|_| "the running service does not report safety: restart it".to_string())
}

pub(super) fn machine_store() -> Result<crate::store::Store, String> {
    let path = Settings::history_path().map_err(|e| e.0)?;
    if !path.exists() {
        return Err(format!(
            "{} does not exist: the service has not run yet",
            path.display()
        ));
    }
    crate::store::Store::open(&path).map_err(|e| e.to_string())
}

pub(super) fn safety_text(report: &crate::safety::Report, portuguese: bool) -> String {
    use crate::safety::Admission;
    if !report.applies {
        return "not assessed: this machine's resource_profile is `none`".to_string();
    }
    let mut text = format!(
        "level: {}\nnew jobs: {}\n",
        serde_json::to_value(report.level)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default(),
        match report.admission {
            Admission::Open => "may start",
            Admission::Blocked => "blocked (no authorization lifts this; it clears by itself)",
            Admission::AuthorizationRequired => "wait for the owner's authorization",
        }
    );
    for finding in &report.reasons {
        text.push_str(&format!(
            "- {}: {} [{}]\n",
            crate::safety::label(&finding.code, portuguese),
            finding.detail,
            finding.code
        ));
    }
    match &report.authorization {
        Some(consent) => text.push_str(&format!(
            "authorization: given {} on the {}, notice v{}, for {}\n",
            crate::status::unix_to_iso(consent.at),
            consent.channel,
            consent.notice_version,
            consent.codes.join(", ")
        )),
        None => text.push_str("authorization: none\n"),
    }
    for incident in &report.incidents {
        text.push_str(&format!(
            "incident {} {} {}\n",
            crate::status::unix_to_iso(incident.at),
            incident.kind,
            incident.detail
        ));
    }
    text.trim_end().to_string()
}

/// Records the consent the owner gave in the contract, for every warning.
/// The history is made when the service has not run yet: an install records
/// this before it starts the service.
pub(super) fn owner_consent_out(now: i64) -> Out {
    let store = Settings::history_path().map_err(|e| e.0).and_then(|path| {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        crate::store::Store::open(&path).map_err(|e| e.to_string())
    });
    let codes: Vec<String> = crate::safety::WARNING_CODES
        .iter()
        .map(|c| c.to_string())
        .collect();
    match store.and_then(|store| {
        crate::safety::grant(&store, &codes, "contract", now).map_err(|e| e.to_string())
    }) {
        Ok(consent) => Out::ok(
            json!({"authorized": true, "authorization": consent}),
            format!(
                "recorded the owner's consent from the contract (notice v{}): {}. Blocked \
                 conditions still block. `shutup-and-run safety revoke` withdraws it.",
                consent.notice_version,
                consent.codes.join(", ")
            ),
        ),
        Err(msg) => Out::fail(EXIT_FAILED, msg),
    }
}

/// The answer to anything that is not a person at a terminal.
pub(super) fn human_required(report: &crate::safety::Report) -> Out {
    let mut out = Out::fail(
        EXIT_FAILED,
        "only the owner of this computer can authorize: in person on the local page, or in a \
         terminal with `shutup-and-run safety authorize`; or, when the contract gives that \
         consent, with `shutup-and-run safety authorize --owner-consent`. Nothing was changed.",
    );
    out.json["code"] = Value::String(crate::safety::AUTHORIZATION_REQUIRED.to_string());
    out.json["notice_version"] = json!(crate::safety::NOTICE_VERSION);
    out.json["reasons"] = json!(report.unauthorized());
    out
}

/// The question, asked of whoever is at `input`. Only the exact word is a yes.
pub(super) fn ask_owner(
    report: &crate::safety::Report,
    portuguese: bool,
    input: &mut dyn std::io::BufRead,
    output: &mut dyn std::io::Write,
) -> bool {
    let word = if portuguese { "AUTORIZO" } else { "AUTHORIZE" };
    let mut text = String::new();
    for finding in report.unauthorized() {
        text.push_str(&format!(
            "- {} ({})\n",
            crate::safety::label(&finding.code, portuguese),
            finding.detail
        ));
    }
    text.push_str(&format!("\n{}\n\n", crate::safety::notice(portuguese)));
    text.push_str(&if portuguese {
        format!("Digite {word} para permitir tarefas nessas condições, ou qualquer outra coisa para recusar: ")
    } else {
        format!("Type {word} to allow jobs under these conditions, or anything else to refuse: ")
    });
    let _ = output.write_all(text.as_bytes());
    let _ = output.flush();
    let mut answer = String::new();
    input.read_line(&mut answer).is_ok() && answer.trim() == word
}

pub fn safety_cli(args: &[String]) -> ExitCode {
    use std::io::IsTerminal;
    let owner_consent = args.iter().any(|a| a == "--owner-consent");
    let args: Vec<String> = args
        .iter()
        .filter(|a| *a != "--owner-consent")
        .cloned()
        .collect();
    let args = args.as_slice();
    let parsed = match split_args(args) {
        Ok(parsed) if parsed.help => {
            println!("{}", safety_usage());
            return ExitCode::SUCCESS;
        }
        Ok(parsed) => parsed,
        Err(msg) => {
            return emit(
                Out::fail(EXIT_USAGE, msg),
                args.iter().any(|a| a == "--json"),
            )
        }
    };
    let portuguese = crate::hints::lang() == crate::hints::Lang::Pt;
    let now = crate::status::now_unix();
    let out = match parsed.words.first().map(String::as_str) {
        Some("authorize") if owner_consent => owner_consent_out(now),
        _ if owner_consent => Out::fail(
            EXIT_USAGE,
            "--owner-consent goes with `safety authorize`. See `shutup-and-run safety --help`.",
        ),
        None | Some("status") => match safety_from_status() {
            Ok(report) => Out::ok(json!({"safety": report}), safety_text(&report, portuguese)),
            Err(msg) => Out::fail(EXIT_FAILED, msg),
        },
        Some("revoke") => match machine_store().and_then(|store| {
            crate::safety::revoke(&store, "terminal", now).map_err(|e| e.to_string())
        }) {
            Ok(had) => Out::ok(
                json!({"revoked": had}),
                if had {
                    "withdrawn: jobs under a warning wait for a new authorization"
                } else {
                    "there was no authorization"
                },
            ),
            Err(msg) => Out::fail(EXIT_FAILED, msg),
        },
        Some("authorize") => match safety_from_status() {
            Err(msg) => Out::fail(EXIT_FAILED, msg),
            Ok(report) if report.needs_authorization.is_empty() => Out::ok(
                json!({"authorized": false, "safety": report}),
                "nothing is waiting for an authorization",
            ),
            // No terminal, or a program asking for JSON: nobody to ask.
            Ok(report)
                if parsed.json
                    || !std::io::stdin().is_terminal()
                    || !std::io::stdout().is_terminal() =>
            {
                human_required(&report)
            }
            Ok(report) => {
                let yes = ask_owner(
                    &report,
                    portuguese,
                    &mut std::io::stdin().lock(),
                    &mut std::io::stdout(),
                );
                if !yes {
                    Out::ok(
                        json!({"authorized": false}),
                        "not authorized: nothing was changed",
                    )
                } else {
                    match machine_store().and_then(|store| {
                        crate::safety::grant(&store, &report.needs_authorization, "terminal", now)
                            .map_err(|e| e.to_string())
                    }) {
                        Ok(consent) => Out::ok(
                            json!({"authorized": true, "authorization": consent}),
                            "authorized. `shutup-and-run safety revoke` withdraws it.",
                        ),
                        Err(msg) => Out::fail(EXIT_FAILED, msg),
                    }
                }
            }
        },
        Some(other) => Out::fail(
            EXIT_USAGE,
            format!("unknown safety command {other}. See `shutup-and-run safety --help`."),
        ),
    };
    emit(out, parsed.json)
}

/// The doctor's line about safety, from what the service reported. Never a
/// hard failure: the worker runs, and waits.
pub fn safety_check(report: &crate::safety::Report) -> Check {
    use crate::safety::Admission;
    let why = report.waiting_for().unwrap_or_default();
    match report.admission {
        Admission::Open => check(
            "safety",
            true,
            match &report.authorization {
                Some(consent) if !report.reasons.is_empty() => format!(
                    "warning ({}), authorized by the owner on {} (notice v{})",
                    report
                        .reasons
                        .iter()
                        .map(|f| f.code.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    crate::status::unix_to_iso(consent.at),
                    consent.notice_version
                ),
                _ => "healthy: nothing in the way of a new job".to_string(),
            },
        ),
        Admission::AuthorizationRequired => {
            soft("safety", false, why).coded(crate::safety::AUTHORIZATION_REQUIRED)
        }
        Admission::Blocked => soft("safety", false, why).coded(
            report
                .blocked()
                .first()
                .map(|f| f.code.as_str())
                .unwrap_or("SAFETY_BLOCKED"),
        ),
    }
}

// ---------------------------------------------------------------------------
// status
