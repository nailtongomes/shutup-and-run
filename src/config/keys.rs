//! Every key of the configuration: its kind, and where a person sets it.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Int,
    Bool,
    List,
}

/// Where a key can be edited besides the CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnPage {
    /// On the local page, by whoever is at the machine.
    Open,
    /// On the local page, behind the admin login.
    Locked,
    /// CLI only.
    No,
}

pub struct Key {
    pub name: &'static str,
    pub kind: Kind,
    pub secret: bool,
    pub page: OnPage,
}

pub(super) const fn key(name: &'static str, kind: Kind, page: OnPage) -> Key {
    Key {
        name,
        kind,
        secret: false,
        page,
    }
}

pub(super) const fn secret(name: &'static str) -> Key {
    Key {
        name,
        kind: Kind::Text,
        secret: true,
        page: OnPage::Locked,
    }
}

/// Every key of config.json. `docs/schemas/worker-config.schema.json` lists
/// the same names; a test keeps the two equal.
pub const KEYS: &[Key] = &[
    key("poll_url", Kind::Text, OnPage::Open),
    key("poll_interval_secs", Kind::Int, OnPage::Open),
    key("max_slots", Kind::Int, OnPage::Open),
    key("worker_name", Kind::Text, OnPage::Open),
    key("allowlist", Kind::List, OnPage::Locked),
    key("poll_any_image", Kind::Bool, OnPage::Locked),
    key("default_timeout_secs", Kind::Int, OnPage::Locked),
    key("max_timeout_secs", Kind::Int, OnPage::Locked),
    secret("token"),
    secret("poll_token"),
    secret("reach"),
    key("admin_user", Kind::Text, OnPage::Locked),
    secret("admin_password"),
    key("language", Kind::Text, OnPage::No),
    key("listen", Kind::Text, OnPage::No),
    key("http", Kind::Bool, OnPage::No),
    key("tls_cert", Kind::Text, OnPage::No),
    key("tls_key", Kind::Text, OnPage::No),
    key("status_page", Kind::Bool, OnPage::No),
    key("worker_os", Kind::Text, OnPage::No),
    key("resource_profile", Kind::Text, OnPage::Locked),
    key("max_job_cpus", Kind::Text, OnPage::Locked),
    key("max_job_memory", Kind::Text, OnPage::Locked),
    key("min_free_memory", Kind::Text, OnPage::Locked),
    key("min_free_disk", Kind::Text, OnPage::Locked),
    key("max_starting", Kind::Int, OnPage::Locked),
    key("max_jobs_per_key", Kind::Int, OnPage::Locked),
    key("default_job_shm", Kind::Text, OnPage::Locked),
    key("pull_policy", Kind::Text, OnPage::Locked),
    key("cleanup_hours", Kind::Text, OnPage::Locked),
    key("container_log_limit", Kind::Text, OnPage::Locked),
    // What a job may keep on this machine: at a terminal only.
    key("robot_files", Kind::Bool, OnPage::No),
    key("robot_files_dir", Kind::Text, OnPage::No),
    key("robot_files_max", Kind::Text, OnPage::No),
    key("robot_files_days", Kind::Int, OnPage::No),
    key("scripts_dir", Kind::Text, OnPage::No),
    // What a job may run of this machine's own: at a terminal only.
    key("local_scripts", Kind::Text, OnPage::No),
    key("local_outputs", Kind::Text, OnPage::No),
    key("remote_restart", Kind::Bool, OnPage::No),
    key("python", Kind::Text, OnPage::No),
    key("min_idle_secs", Kind::Int, OnPage::Open),
    key("lend_hours", Kind::Text, OnPage::Open),
    key("lend_on_metered", Kind::Bool, OnPage::Open),
    key("lend_on_presenting", Kind::Bool, OnPage::Open),
    key("certificate_enabled", Kind::Bool, OnPage::No),
    key("certificate_consent", Kind::Bool, OnPage::No),
    key("certificate_name", Kind::Text, OnPage::No),
    key("screen_view", Kind::Bool, OnPage::Locked),
    // What may run beside the allowlist: at a terminal only.
    key("quick_scripts", Kind::Bool, OnPage::No),
    // The whole machine's: at a terminal only, never on a page.
    key("desktop_view", Kind::Bool, OnPage::No),
    Key {
        page: OnPage::No,
        ..secret("desktop_password")
    },
    key("history_path", Kind::Text, OnPage::No),
    key("history_days", Kind::Int, OnPage::No),
    key("docker_config", Kind::Text, OnPage::No),
    key("log_lines", Kind::Int, OnPage::No),
    key("reaper_interval_secs", Kind::Int, OnPage::No),
    key("purge_interval_secs", Kind::Int, OnPage::No),
    key("prune_interval_secs", Kind::Int, OnPage::No),
    key("auth_failures", Kind::Int, OnPage::No),
    key("ban_hours", Kind::Int, OnPage::No),
    key("trust_x_forwarded_for", Kind::Bool, OnPage::No),
];

pub fn find_key(name: &str) -> Result<&'static Key, ConfigError> {
    KEYS.iter().find(|k| k.name == name).ok_or_else(|| {
        let names: Vec<&str> = KEYS.iter().map(|k| k.name).collect();
        ConfigError(format!(
            "{name} is not a config key. The keys are: {}",
            names.join(", ")
        ))
    })
}

/// Text from a command line or a form field, as the JSON value of that key.
pub fn parse_value(key: &Key, raw: &str) -> Result<serde_json::Value, ConfigError> {
    use serde_json::Value;
    let raw = raw.trim();
    match key.kind {
        Kind::Text => Ok(Value::String(raw.to_string())),
        Kind::Int => raw
            .parse::<u64>()
            .map(Value::from)
            .map_err(|_| ConfigError(format!("{} must be a whole number, not {raw:?}", key.name))),
        Kind::Bool => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Value::Bool(true)),
            "false" | "0" | "no" | "off" => Ok(Value::Bool(false)),
            _ => Err(ConfigError(format!(
                "{} must be true or false, not {raw:?}",
                key.name
            ))),
        },
        Kind::List => {
            if raw.starts_with('[') {
                let list: Vec<String> = serde_json::from_str(raw).map_err(|_| {
                    ConfigError(format!("{} must be a JSON list of strings", key.name))
                })?;
                return Ok(Value::from(list));
            }
            Ok(Value::from(
                raw.split([',', '\n'])
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<String>>(),
            ))
        }
    }
}
