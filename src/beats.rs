//! Signs of life (0.2.65): a script on a machine the owner does not run
//! (a container somewhere, a Windows VM of a client) calls the web panel's
//! public `/beat` with its name, its machine's name and, if it likes, an
//! event, a count and whether it went well. The panel keeps, per script and
//! machine, when each event was last heard, the last 20 signs and when its
//! runs started, and shows who is on time, late or silent (`/beats`).
//!
//! The route has no secret: anyone who knows the panel's address can send
//! a sign. What holds it are limits (`PER_MINUTE` per address,
//! `MIN_GAP_SECS` per script and machine, `NEW_PER_HOUR` new names per
//! address, `MAX_SOURCES` in all), names of a few plain characters, no
//! free text, and the sender's address on the page. A sign never acts:
//! it is read on the page, in the Observation card, in the analysis link
//! as counts, and in the beats link (`/b/SECRET`, off until the owner turns
//! it on) by name for the owner's n8n or AI. A script not heard for
//! `PURGE_DAYS` is forgotten.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use crate::webpanel::{counted, make_room};

/// The file, next to `monitor.json`, mode 600.
pub const FILE: &str = "beats.json";
/// A script and machine not heard for this long is forgotten.
pub const PURGE_DAYS: i64 = 45;
/// Scripts and machines kept at once; a new one past it is refused.
pub const MAX_SOURCES: usize = 1000;
/// Requests to `/beat` from one address in a minute.
pub const PER_MINUTE: u32 = 60;
/// New scripts and machines from one address in an hour.
pub const NEW_PER_HOUR: u32 = 20;
/// One sign per script and machine in this many seconds.
pub const MIN_GAP_SECS: i64 = 10;
/// The largest body of a sign.
pub const MAX_BODY: usize = 2048;
/// The signs kept per script and machine.
pub const RECENT: usize = 20;
/// Kinds of event kept per script and machine.
pub const MAX_EVENTS: usize = 8;
/// A script's and a machine's name, at most.
pub const NAME_MAX: usize = 64;
/// An event's name, at most.
pub const EVENT_MAX: usize = 32;
/// The largest count.
pub const MAX_COUNT: u64 = 1_000_000_000_000;
/// Signs closer than this are one run: its start is what the usual
/// interval is learned from.
pub const RUN_GAP_SECS: i64 = 60;
/// Run starts kept to learn the usual interval.
const RUNS: usize = 21;
/// Gaps between runs needed before an interval is called usual.
const LEARN_GAPS: usize = 3;
/// Late past this many usual intervals (and a minute).
pub const LATE_TIMES: i64 = 3;
/// Silent past this many usual intervals, and at least `SILENT_MIN_SECS`.
pub const SILENT_TIMES: i64 = 10;
pub const SILENT_MIN_SECS: i64 = 3600;
/// Silent, for a script whose interval is not learned yet.
pub const UNKNOWN_SILENT_SECS: i64 = 7 * 86_400;
/// The file is written at most this often while signs come.
pub const SAVE_SECS: i64 = 30;
/// The event of a sign that names none.
pub const DEFAULT_EVENT: &str = "ping";

/// The last sign of one kind of event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    /// Signs of this event since the script was first heard.
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recent {
    pub at: i64,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

/// One script on one machine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub script: String,
    pub machine: String,
    pub first: i64,
    pub last: i64,
    /// The address of its last sign: shown on the page, never in a link.
    pub from: String,
    pub events: BTreeMap<String, Event>,
    pub recent: Vec<Recent>,
    /// When its last runs started (`RUN_GAP_SECS`).
    pub runs: Vec<i64>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BeatsFile {
    sources: Vec<Source>,
}

/// A sign, as `/beat` read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Beat {
    pub script: String,
    pub machine: String,
    pub event: String,
    pub count: Option<u64>,
    pub ok: Option<bool>,
}

/// Why a sign was not kept.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Too many requests from the address: wait this many seconds.
    Address(i64),
    /// This script and machine sent one less than `MIN_GAP_SECS` ago.
    TooSoon(i64),
    /// Too many new names from the address this hour.
    TooManyNew(i64),
    /// `MAX_SOURCES` are kept.
    Full,
}

impl Refused {
    pub fn retry_after(&self) -> Option<i64> {
        match self {
            Refused::Address(s) | Refused::TooSoon(s) | Refused::TooManyNew(s) => Some(*s),
            Refused::Full => None,
        }
    }

    pub fn reason(&self) -> &'static str {
        match self {
            Refused::Address(_) => "too many requests from this address",
            Refused::TooSoon(_) => "one sign per script and machine every 10 seconds",
            Refused::TooManyNew(_) => "too many new scripts from this address this hour",
            Refused::Full => "the panel keeps 1000 scripts and machines: remove some on /beats",
        }
    }
}

fn name_ok(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.chars().count() <= max
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
}

/// A sign from its fields, the query's and the body's: `script` and
/// `machine` (letters, digits, space, `.`, `_`, `-`; 64 at most), `event`
/// (the same, 32 at most; `ping` when missing), `count` (a whole number),
/// `ok` (`true`/`false`, `1`/`0`). Nothing else.
pub fn parse(fields: &[(String, String)]) -> Result<Beat, String> {
    let mut beat = Beat {
        script: String::new(),
        machine: String::new(),
        event: DEFAULT_EVENT.to_string(),
        count: None,
        ok: None,
    };
    let mut seen = Vec::new();
    for (key, value) in fields {
        if seen.contains(&key.as_str()) {
            return Err(format!("{key}: given twice"));
        }
        let value = value.trim();
        match key.as_str() {
            "script" | "machine" => {
                if !name_ok(value, NAME_MAX) {
                    return Err(format!(
                        "{key}: 1 to {NAME_MAX} letters, digits, spaces, '.', '_' or '-'"
                    ));
                }
                if key == "script" {
                    beat.script = value.to_string();
                } else {
                    beat.machine = value.to_string();
                }
            }
            "event" => {
                if !name_ok(value, EVENT_MAX) {
                    return Err(format!(
                        "event: 1 to {EVENT_MAX} letters, digits, spaces, '.', '_' or '-'"
                    ));
                }
                beat.event = value.to_string();
            }
            "count" => {
                beat.count = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|n| *n <= MAX_COUNT)
                        .ok_or_else(|| "count: a whole number, 0 or more".to_string())?,
                );
            }
            "ok" => {
                beat.ok = Some(match value.to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => true,
                    "false" | "0" | "no" => false,
                    _ => return Err("ok: true or false".to_string()),
                });
            }
            other => {
                let other: String = other.chars().take(32).collect();
                return Err(format!(
                    "{other:?}: not a field of a sign (script, machine, event, count, ok)"
                ));
            }
        }
        seen.push(key.as_str());
    }
    for (key, value) in [("script", &beat.script), ("machine", &beat.machine)] {
        if value.is_empty() {
            return Err(format!("{key}: missing"));
        }
    }
    Ok(beat)
}

/// A JSON object's fields as text, for `parse`: strings, numbers and
/// booleans only.
pub fn json_fields(body: &[u8]) -> Result<Vec<(String, String)>, String> {
    let value: Value =
        serde_json::from_slice(body).map_err(|_| "the body is not a JSON object".to_string())?;
    let Value::Object(map) = value else {
        return Err("the body is not a JSON object".to_string());
    };
    map.into_iter()
        .map(|(key, value)| {
            let text = match value {
                Value::String(s) => s,
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => return Err(format!("{key}: a text, a number or true/false")),
            };
            Ok((key, text))
        })
        .collect()
}

/// Where a script stands, and its usual interval when learned.
pub fn state_of(source: &Source, now: i64) -> (&'static str, Option<i64>) {
    let usual = usual(&source.runs);
    let age = now - source.last;
    let state = match usual {
        Some(u) if age > (SILENT_TIMES * u).max(SILENT_MIN_SECS) => "silent",
        Some(u) if age > LATE_TIMES * u + 60 => "late",
        None if age > UNKNOWN_SILENT_SECS => "silent",
        _ if source.recent.last().and_then(|r| r.ok) == Some(false) => "failed",
        _ => "ok",
    };
    (state, usual)
}

/// The median gap between run starts, once there are `LEARN_GAPS`.
fn usual(runs: &[i64]) -> Option<i64> {
    let mut gaps: Vec<i64> = runs.windows(2).map(|w| w[1] - w[0]).collect();
    if gaps.len() < LEARN_GAPS {
        return None;
    }
    gaps.sort_unstable();
    Some(gaps[gaps.len() / 2])
}

#[derive(Default)]
struct Rate {
    minute: i64,
    in_minute: u32,
    hour: i64,
    new_in_hour: u32,
}

/// The signs kept, and the limits on who sends them.
pub struct Beats {
    path: Option<PathBuf>,
    sources: Vec<Source>,
    rate: HashMap<IpAddr, Rate>,
    dirty: bool,
    saved: i64,
}

impl Beats {
    /// From `dir/beats.json`. A file that does not read is put aside as
    /// `beats.json.bad` and the panel starts without it: signs are
    /// cheap to have again, a panel that does not start is not.
    pub fn open(dir: &Path) -> Beats {
        let path = dir.join(FILE);
        let sources = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<BeatsFile>(&text) {
                Ok(file) => file.sources,
                Err(e) => {
                    tracing::warn!("{}: {e}: put aside as {FILE}.bad", path.display());
                    let _ = std::fs::rename(&path, dir.join(format!("{FILE}.bad")));
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        Beats {
            path: Some(path),
            sources,
            rate: HashMap::new(),
            dirty: false,
            saved: 0,
        }
    }

    #[cfg(test)]
    pub fn in_memory() -> Beats {
        Beats {
            path: None,
            sources: Vec::new(),
            rate: HashMap::new(),
            dirty: false,
            saved: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.sources.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Counts one request from `ip`, valid or not: `Err` with the seconds
    /// to wait past `PER_MINUTE`.
    pub fn admit(&mut self, ip: IpAddr, now: i64) -> Result<(), Refused> {
        make_room(&mut self.rate, |r| {
            r.minute + 60 > now || r.hour + 3600 > now
        });
        let rate = self.rate.entry(counted(ip)).or_default();
        if rate.in_minute == 0 || rate.minute + 60 <= now {
            rate.minute = now;
            rate.in_minute = 0;
        }
        rate.in_minute += 1;
        if rate.in_minute > PER_MINUTE {
            return Err(Refused::Address(rate.minute + 60 - now));
        }
        Ok(())
    }

    /// Whether this is the first refusal of `ip` in its minute: the one
    /// the access log writes.
    pub fn first_refusal(&self, ip: IpAddr) -> bool {
        self.rate
            .get(&counted(ip))
            .is_some_and(|r| r.in_minute == PER_MINUTE + 1)
    }

    /// Keeps a sign: `Ok(true)` when its script and machine are new.
    pub fn take(&mut self, ip: IpAddr, beat: &Beat, now: i64) -> Result<bool, Refused> {
        let found = self
            .sources
            .iter()
            .position(|s| s.script == beat.script && s.machine == beat.machine);
        let index = match found {
            Some(i) => {
                let since = now - self.sources[i].last;
                if since < MIN_GAP_SECS {
                    return Err(Refused::TooSoon(MIN_GAP_SECS - since));
                }
                i
            }
            None => {
                if self.sources.len() >= MAX_SOURCES {
                    return Err(Refused::Full);
                }
                let rate = self.rate.entry(counted(ip)).or_default();
                if rate.new_in_hour == 0 || rate.hour + 3600 <= now {
                    rate.hour = now;
                    rate.new_in_hour = 0;
                }
                if rate.new_in_hour >= NEW_PER_HOUR {
                    return Err(Refused::TooManyNew(rate.hour + 3600 - now));
                }
                rate.new_in_hour += 1;
                self.sources.push(Source {
                    script: beat.script.clone(),
                    machine: beat.machine.clone(),
                    first: now,
                    last: now,
                    from: String::new(),
                    events: BTreeMap::new(),
                    recent: Vec::new(),
                    runs: Vec::new(),
                });
                self.sources.len() - 1
            }
        };
        let source = &mut self.sources[index];
        if source.runs.is_empty() || now - source.last >= RUN_GAP_SECS {
            source.runs.push(now);
            if source.runs.len() > RUNS {
                source.runs.remove(0);
            }
        }
        source.last = now;
        source.from = ip.to_string();
        if !source.events.contains_key(&beat.event) && source.events.len() >= MAX_EVENTS {
            // The kind heard longest ago makes room.
            if let Some(oldest) = source
                .events
                .iter()
                .min_by_key(|(_, e)| e.at)
                .map(|(k, _)| k.clone())
            {
                source.events.remove(&oldest);
            }
        }
        let total = source.events.get(&beat.event).map_or(0, |e| e.total) + 1;
        source.events.insert(
            beat.event.clone(),
            Event {
                at: now,
                count: beat.count,
                ok: beat.ok,
                total,
            },
        );
        source.recent.push(Recent {
            at: now,
            event: beat.event.clone(),
            count: beat.count,
            ok: beat.ok,
        });
        if source.recent.len() > RECENT {
            source.recent.remove(0);
        }
        self.dirty = true;
        Ok(found.is_none())
    }

    pub fn remove(&mut self, script: &str, machine: &str) -> bool {
        let before = self.sources.len();
        self.sources
            .retain(|s| !(s.script == script && s.machine == machine));
        let removed = self.sources.len() != before;
        self.dirty |= removed;
        removed
    }

    /// Forgets what was not heard for `PURGE_DAYS`: how many.
    pub fn purge(&mut self, now: i64) -> usize {
        let before = self.sources.len();
        self.sources.retain(|s| s.last > now - PURGE_DAYS * 86_400);
        let purged = before - self.sources.len();
        self.dirty |= purged > 0;
        purged
    }

    /// Writes the file when something changed and `SAVE_SECS` passed, or
    /// at once with `force`.
    pub fn save(&mut self, now: i64, force: bool) -> Result<(), String> {
        if !self.dirty || (!force && now - self.saved < SAVE_SECS) {
            return Ok(());
        }
        let Some(path) = &self.path else {
            self.dirty = false;
            return Ok(());
        };
        let file = BeatsFile {
            sources: self.sources.clone(),
        };
        let text = serde_json::to_string(&file).map_err(|e| e.to_string())? + "\n";
        let dir = path.parent().unwrap_or(Path::new("."));
        crate::monitor::write_private(dir, FILE, &text)?;
        self.dirty = false;
        self.saved = now;
        Ok(())
    }

    /// Every script, silent first, then late, failed and on time, each by
    /// its last sign. `from` (the sender's address) only for the page.
    pub fn list(&self, now: i64, with_from: bool) -> Vec<Value> {
        let rank = |state: &str| match state {
            "silent" => 0,
            "late" => 1,
            "failed" => 2,
            _ => 3,
        };
        let mut rows: Vec<(u8, i64, Value)> = self
            .sources
            .iter()
            .map(|s| {
                let (state, usual) = state_of(s, now);
                let mut row = json!({
                    "script": s.script,
                    "machine": s.machine,
                    "state": state,
                    "first_at": s.first,
                    "last_at": s.last,
                    "silent_secs": now - s.last,
                    "usual_secs": usual,
                    "events": s.events,
                    "recent": s.recent,
                });
                if with_from {
                    row["from"] = json!(s.from);
                }
                (rank(state), s.last, row)
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        rows.into_iter().map(|(_, _, row)| row).collect()
    }

    /// How many in each state, for the analysis link: no name.
    pub fn counts(&self, now: i64) -> Value {
        let mut by_state = BTreeMap::<&str, u64>::new();
        for s in &self.sources {
            *by_state.entry(state_of(s, now).0).or_default() += 1;
        }
        json!({"total": self.sources.len(), "by_state": by_state})
    }

    /// The Observation card's lines: a script silent or late, or whose last
    /// sign said it failed. Its names only in `detail`, for the page.
    pub fn findings(&self, now: i64) -> Vec<crate::observe::Finding> {
        use crate::observe::{Finding, BEAT_FAILED, BEAT_LATE, BEAT_SILENT, NOTICE, WARNING};
        self.sources
            .iter()
            .filter_map(|s| {
                let (state, usual) = state_of(s, now);
                let (code, severity, since) = match state {
                    "silent" => (BEAT_SILENT, WARNING, s.last),
                    "late" => (BEAT_LATE, NOTICE, s.last),
                    "failed" => (BEAT_FAILED, WARNING, s.last),
                    _ => return None,
                };
                Some(Finding {
                    key: format!("beat|{code}|{}|{}", s.script, s.machine),
                    code,
                    severity,
                    server: None,
                    relay: None,
                    family: None,
                    job: None,
                    started_at: None,
                    since,
                    evidence: json!({"silent_secs": now - s.last, "usual_secs": usual}),
                    detail: json!({"script": s.script, "machine": s.machine}),
                    acknowledged: false,
                    windows: false,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn beat(script: &str, machine: &str) -> Beat {
        parse(&fields(&[("script", script), ("machine", machine)])).unwrap()
    }

    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 7));

    #[test]
    fn a_sign_is_names_an_event_a_count_and_ok_and_nothing_else() {
        let b = parse(&fields(&[
            ("script", "coleta-nf"),
            ("machine", " PC-LOJA2\n"),
            ("event", "cadastro"),
            ("count", "12"),
            ("ok", "1"),
        ]))
        .unwrap();
        assert_eq!(b.machine, "PC-LOJA2");
        assert_eq!(
            (b.event.as_str(), b.count, b.ok),
            ("cadastro", Some(12), Some(true))
        );
        assert_eq!(beat("ação", "vm 1").event, "ping");
        for bad in [
            vec![("script", "x")],
            vec![("machine", "x")],
            vec![("script", "a/b"), ("machine", "x")],
            vec![("script", "<b>"), ("machine", "x")],
            vec![("script", &"a".repeat(65)), ("machine", "x")],
            vec![("script", "a"), ("machine", "x"), ("count", "-1")],
            vec![("script", "a"), ("machine", "x"), ("ok", "maybe")],
            vec![("script", "a"), ("machine", "x"), ("note", "free text")],
            vec![("script", "a"), ("script", "b"), ("machine", "x")],
        ] {
            assert!(parse(&fields(&bad)).is_err(), "{bad:?}");
        }
        let json = json_fields(br#"{"script":"a","machine":"b","count":3,"ok":false}"#).unwrap();
        let b = parse(&json).unwrap();
        assert_eq!((b.count, b.ok), (Some(3), Some(false)));
        assert!(json_fields(br#"{"script":{"x":1}}"#).is_err());
        assert!(json_fields(b"[1]").is_err());
    }

    #[test]
    fn limits_per_address_per_script_and_for_new_names() {
        let mut beats = Beats::in_memory();
        for _ in 0..PER_MINUTE {
            beats.admit(IP, 1000).unwrap();
        }
        assert_eq!(beats.admit(IP, 1010), Err(Refused::Address(50)));
        assert!(beats.first_refusal(IP));
        assert!(beats.admit(IP, 1060).is_ok());

        assert_eq!(beats.take(IP, &beat("a", "m"), 1000), Ok(true));
        assert_eq!(
            beats.take(IP, &beat("a", "m"), 1004),
            Err(Refused::TooSoon(6))
        );
        assert_eq!(beats.take(IP, &beat("a", "m"), 1010), Ok(false));
        for i in 1..NEW_PER_HOUR {
            assert_eq!(beats.take(IP, &beat(&format!("s{i}"), "m"), 1020), Ok(true));
        }
        assert_eq!(
            beats.take(IP, &beat("one-more", "m"), 1030),
            Err(Refused::TooManyNew(3570))
        );
        // Known names keep coming; another address may add its own.
        assert_eq!(beats.take(IP, &beat("a", "m"), 1030), Ok(false));
        let other: IpAddr = "198.51.100.4".parse().unwrap();
        assert_eq!(beats.take(other, &beat("one-more", "m"), 1030), Ok(true));
        assert_eq!(beats.take(IP, &beat("late", "m"), 1000 + 3600), Ok(true));
    }

    #[test]
    fn an_ipv6_network_is_one_address() {
        let mut beats = Beats::in_memory();
        let at = |i: usize| {
            format!("2001:db8:1:1::{:x}", i + 1)
                .parse::<IpAddr>()
                .unwrap()
        };
        for i in 0..PER_MINUTE as usize {
            assert_eq!(beats.admit(at(i), 1000), Ok(()));
        }
        assert!(beats.admit(at(900), 1000).is_err());
        assert!(beats.first_refusal(at(901)));
        for i in 0..NEW_PER_HOUR as usize {
            let new = beat(&format!("s{i}"), "m");
            assert_eq!(beats.take(at(i), &new, 1000), Ok(true));
        }
        assert!(matches!(
            beats.take(at(900), &beat("more", "m"), 1000),
            Err(Refused::TooManyNew(_))
        ));
        // The page shows the address as it came.
        assert_eq!(beats.sources[3].from, "2001:db8:1:1::4");
    }

    #[test]
    fn full_refuses_new_names_only() {
        let mut beats = Beats::in_memory();
        for i in 0..MAX_SOURCES {
            let ip = IpAddr::V4(std::net::Ipv4Addr::from(i as u32 + 1));
            beats.take(ip, &beat(&format!("s{i}"), "m"), 100).unwrap();
        }
        assert_eq!(beats.take(IP, &beat("new", "m"), 200), Err(Refused::Full));
        assert_eq!(beats.take(IP, &beat("s1", "m"), 200), Ok(false));
    }

    #[test]
    fn the_usual_interval_is_learned_from_runs_and_says_late_and_silent() {
        let mut beats = Beats::in_memory();
        let hour = 3600;
        let mut t = 1_000_000;
        // Four runs an hour apart, each with a start and a result.
        for _ in 0..4 {
            beats
                .take(
                    IP,
                    &parse(&fields(&[
                        ("script", "x"),
                        ("machine", "m"),
                        ("event", "inicio"),
                    ]))
                    .unwrap(),
                    t,
                )
                .unwrap();
            let done = parse(&fields(&[
                ("script", "x"),
                ("machine", "m"),
                ("event", "cadastro"),
                ("count", "5"),
            ]))
            .unwrap();
            beats.take(IP, &done, t + 30).unwrap();
            t += hour;
        }
        let last = t - hour + 30;
        let s = &beats.sources[0];
        assert_eq!(s.runs.len(), 4);
        assert_eq!(state_of(s, last + hour), ("ok", Some(hour)));
        assert_eq!(state_of(s, last + 3 * hour + 120).0, "late");
        assert_eq!(state_of(s, last + 10 * hour + 1).0, "silent");
        assert_eq!(s.events["cadastro"].total, 4);
        assert_eq!(s.events["cadastro"].count, Some(5));

        // Not learned yet: silent only after a week.
        let mut young = Beats::in_memory();
        young.take(IP, &beat("y", "m"), 0).unwrap();
        assert_eq!(state_of(&young.sources[0], 6 * 86_400), ("ok", None));
        assert_eq!(state_of(&young.sources[0], 8 * 86_400).0, "silent");

        let failed = parse(&fields(&[
            ("script", "y"),
            ("machine", "m"),
            ("ok", "false"),
        ]))
        .unwrap();
        young.take(IP, &failed, 100).unwrap();
        assert_eq!(state_of(&young.sources[0], 200).0, "failed");
        let f = young.findings(200);
        assert_eq!(f[0].code, crate::observe::BEAT_FAILED);
        assert_eq!(f[0].detail["machine"], "m");
    }

    #[test]
    fn recent_and_events_are_bounded_and_the_list_puts_silent_first() {
        let mut beats = Beats::in_memory();
        for i in 0..(RECENT as i64 + 5) {
            let b = parse(&fields(&[
                ("script", "x"),
                ("machine", "m"),
                ("event", &format!("e{}", i % 12)),
            ]))
            .unwrap();
            beats.take(IP, &b, i * 100).unwrap();
        }
        let s = &beats.sources[0];
        assert_eq!(s.recent.len(), RECENT);
        assert_eq!(s.events.len(), MAX_EVENTS);
        assert!(s.runs.len() <= RUNS);
        // x runs every 100 s: at 2500 it is on time; "quiet" was heard
        // once, eight days before, and goes first.
        beats
            .take(IP, &beat("quiet", "m"), 2500 - 8 * 86_400)
            .unwrap();
        let list = beats.list(2500, false);
        assert_eq!(list[0]["script"], "quiet");
        assert_eq!(list[0]["state"], "silent");
        assert_eq!(list[1]["state"], "ok");
        assert!(list[0].get("from").is_none());
        assert_eq!(beats.list(2500, true)[0]["from"], "203.0.113.7");
        assert_eq!(beats.counts(2500)["by_state"]["silent"], 1);
    }

    #[test]
    fn purge_forgets_what_was_not_heard_for_45_days_and_the_file_comes_back() {
        let dir = std::env::temp_dir().join(format!("sar-beats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut beats = Beats::open(&dir);
        beats.take(IP, &beat("old", "m"), 0).unwrap();
        beats.take(IP, &beat("new", "m"), 40 * 86_400).unwrap();
        assert_eq!(beats.purge(46 * 86_400), 1);
        beats.save(46 * 86_400, false).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let mut again = Beats::open(&dir);
        assert_eq!(again.len(), 1);
        assert_eq!(again.sources[0].script, "new");
        assert!(again.remove("new", "m") && again.is_empty());
        std::fs::write(dir.join(FILE), "not json").unwrap();
        assert!(Beats::open(&dir).is_empty());
        assert!(dir.join(format!("{FILE}.bad")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
