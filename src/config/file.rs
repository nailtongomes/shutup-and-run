//! `config.json`: read, checked, masked and written.

use super::*;

/// The map with every secret that is set replaced by `***`, and the values
/// of the poll URL's query too.
pub fn masked(map: &JsonMap) -> JsonMap {
    let mut out = map.clone();
    for key in KEYS.iter().filter(|k| k.secret) {
        if let Some(value) = out.get_mut(key.name) {
            *value = serde_json::Value::String(MASK.to_string());
        }
    }
    if let Some(url) = out.get("poll_url").and_then(|v| v.as_str()) {
        out.insert("poll_url".into(), mask_query(url).into());
    }
    out
}

/// The URL with every value of its query replaced by `***`. The query of a
/// poll URL pairs the machine with a person (a tax id, an e-mail, a key), so
/// it is not printed: `https://host/poll?cpf=***&email=***`.
pub fn mask_query(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let (query, fragment) = match query.split_once('#') {
        Some((query, fragment)) => (query, Some(fragment)),
        None => (query, None),
    };
    let pairs: Vec<String> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((name, _)) => format!("{name}={MASK}"),
            None => MASK.to_string(),
        })
        .collect();
    let mut out = format!("{base}?{}", pairs.join("&"));
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

/// The values of a URL's query, raw and percent-decoded: what `scrub` takes
/// out of any text that quoted the URL.
pub fn query_values(url: &str) -> Vec<String> {
    let mut values = Vec::new();
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    let query = query.split('#').next().unwrap_or("");
    for pair in query.split('&') {
        let value = pair.split_once('=').map(|(_, v)| v).unwrap_or(pair);
        if value.is_empty() {
            continue;
        }
        values.push(value.to_string());
        if let Ok(parsed) = reqwest::Url::parse(&format!("http://x/?v={value}")) {
            if let Some((_, decoded)) = parsed.query_pairs().next() {
                values.push(decoded.into_owned());
            }
        }
    }
    values
}

/// The secrets a report must not carry, longest first so one is not left
/// half masked inside another.
pub fn secret_values(map: &JsonMap) -> Vec<String> {
    let mut values: Vec<String> = KEYS
        .iter()
        .filter(|k| k.secret)
        .filter_map(|k| map.get(k.name).and_then(|v| v.as_str()))
        .map(str::to_string)
        .chain(
            map.get("poll_url")
                .and_then(|v| v.as_str())
                .map(query_values)
                .unwrap_or_default(),
        )
        .filter(|v| v.len() >= 4)
        .collect();
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    values
}

/// What a machine with no config runs: one slot, nothing to poll, the local
/// page on, and a token of its own.
pub fn default_map() -> JsonMap {
    let value = serde_json::json!({
        "listen": DEFAULT_LISTEN,
        "http": true,
        "status_page": true,
        "max_slots": 1,
        "allowlist": ["hello-world"],
        "token": crate::launcher::random_id(),
    });
    match value {
        serde_json::Value::Object(map) => map,
        _ => JsonMap::new(),
    }
}

/// A factory reset: the defaults, keeping what says which machine this is
/// and where it listens, when the old file can still be read.
pub fn reset_map(old: Option<&JsonMap>) -> JsonMap {
    let mut map = default_map();
    if let Some(old) = old {
        for name in [
            "token",
            "poll_token",
            "reach",
            "worker_name",
            "worker_os",
            "language",
            "listen",
            "http",
            "tls_cert",
            "tls_key",
            "status_page",
            "history_path",
        ] {
            if let Some(value) = old.get(name) {
                map.insert(name.to_string(), value.clone());
            }
        }
    }
    if Settings::from_json_map(&map).is_err() {
        return default_map();
    }
    map
}

/// The JSON file the service reads, or None on a machine set up with
/// config.toml and environment. `SHUTUP_AND_RUN_CONFIG` names either kind;
/// without it, config.json wins when it exists.
pub fn json_path(env: &HashMap<String, String>) -> Option<PathBuf> {
    match env.get("SHUTUP_AND_RUN_CONFIG") {
        Some(path) => path.ends_with(".json").then(|| PathBuf::from(path)),
        None => Path::new(JSON_DEFAULT)
            .exists()
            .then(|| PathBuf::from(JSON_DEFAULT)),
    }
}

/// The unit of a Linux install, whose `SHUTUP_AND_RUN_CONFIG` names the
/// file the service reads.
pub const LINUX_UNIT: &str = "/etc/systemd/system/shutup-and-run.service";

/// config.json and config.toml side by side in `dir` (an update before
/// 0.2.53 left a worker's config.toml beside a server's config.json): the
/// detail of the doctor's warning, with the file the unit's text names.
/// None while there is one file or none.
pub fn both_files(dir: &Path, unit: Option<&str>) -> Option<String> {
    if !dir.join("config.json").exists() || !dir.join("config.toml").exists() {
        return None;
    }
    let named = unit
        .into_iter()
        .flat_map(str::lines)
        .find_map(|line| {
            line.trim()
                .strip_prefix("Environment=SHUTUP_AND_RUN_CONFIG=")
        })
        .map(|path| path.trim().rsplit('/').next().unwrap_or(path).to_string());
    let reads = match named {
        Some(file) => format!("the service reads {file}"),
        None => "no unit names either".to_string(),
    };
    Some(format!(
        "config.json and config.toml are both in {}; {reads}",
        dir.display()
    ))
}

/// The JSON file the `config` commands work on. A machine with no config
/// file at all gets config.json; one with a config.toml is left alone.
pub fn json_path_for_cli() -> Result<PathBuf, ConfigError> {
    let env = process_env();
    if let Some(path) = json_path(&env) {
        return Ok(path);
    }
    if env.contains_key("SHUTUP_AND_RUN_CONFIG") || Path::new(TOML_DEFAULT).exists() {
        return Err(ConfigError(
            "this machine is set up with config.toml and environment variables. \
             The config commands and the page editor work on config.json; see docs/FOR-AGENTS.md."
                .into(),
        ));
    }
    Ok(PathBuf::from(JSON_DEFAULT))
}

/// `certificate/` beside the config file.
pub fn certificate_dir_for(config: &Path) -> PathBuf {
    config
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .join("certificate")
}

pub fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("json.bak")
}

pub fn read_json(path: &Path) -> Result<JsonMap, ConfigError> {
    let text = std::fs::read_to_string(path)
        .map_err(|err| ConfigError(format!("could not read {}: {err}", path.display())))?;
    parse_json(&text)
}

pub fn parse_json(text: &str) -> Result<JsonMap, ConfigError> {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Object(map)) => Ok(map),
        Ok(_) => Err(ConfigError("config.json must be a JSON object".into())),
        Err(err) => Err(ConfigError(format!("config.json is not JSON: {err}"))),
    }
}

pub fn to_text(map: &JsonMap) -> String {
    let mut text = serde_json::to_string_pretty(map).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

/// Validate, then replace the file and its backup copy. Nothing invalid is
/// ever written, so the file on disk always starts the service.
pub fn save_json(path: &Path, map: &JsonMap) -> Result<(), ConfigError> {
    let mut map = with_poll_minimum(map, read_json(path).ok().as_ref())?;
    // `1,7g`, as many people write it (0.4.13), is kept as `1.7g`: a version
    // before it, put back, still reads the file.
    for key in SIZE_KEYS {
        if let Some(serde_json::Value::String(size)) = map.get_mut(key) {
            *size = size.replace(',', ".");
        }
    }
    let map = &map;
    Settings::from_json_map(map)?;
    let text = to_text(map);
    for target in [path.to_path_buf(), backup_path(path)] {
        write_private(&target, text.as_bytes())
            .map_err(|err| ConfigError(format!("could not write {}: {err}", target.display())))?;
    }
    Ok(())
}

/// The poll interval rule for a write. A value under the minimum is refused.
/// The one exception is the value the file already had, from a release that
/// allowed it: that is raised to the minimum in this write, so that an old
/// install is not locked out of changing its other keys.
pub fn with_poll_minimum(map: &JsonMap, on_disk: Option<&JsonMap>) -> Result<JsonMap, ConfigError> {
    pub(super) const KEY: &str = "poll_interval_secs";
    let mut map = map.clone();
    let Some(value) = map.get(KEY).and_then(|v| v.as_u64()) else {
        return Ok(map);
    };
    if (1..MIN_POLL_INTERVAL_SECS).contains(&value) {
        if on_disk
            .and_then(|old| old.get(KEY))
            .and_then(|v| v.as_u64())
            != Some(value)
        {
            return Err(ConfigError(format!(
                "poll_interval_secs must be at least {MIN_POLL_INTERVAL_SECS} (and at most 3600), not {value}: \
                 a poll URL serves many machines"
            )));
        }
        map.insert(
            KEY.to_string(),
            serde_json::Value::from(MIN_POLL_INTERVAL_SECS),
        );
    }
    Ok(map)
}

/// Mode 600, written beside the target and renamed over it.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}
