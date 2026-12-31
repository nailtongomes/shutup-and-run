//! Edits of a repeat's kept request: its environment (0.3.3) and, since
//! 0.3.8, the other fields of a push but its `job_key` and `repeat`, applied
//! at the next run or now. The environment's values leave the worker only
//! when the token holder asks for them by name of the parameter (`values`,
//! 0.3.11); the command and the callback never do. Revisions concern
//! configuration edits, not the scheduler's run bookkeeping.
use crate::store::RepeatRow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The fields of the kept request an edit may change (0.3.8): a push's,
/// less `env` (set and remove), `job_key` (the repeat's name), `repeat` and
/// `metadata` (`/manage`). `null` removes one; `image` cannot be removed.
pub const REQUEST_FIELDS: [&str; 9] = [
    "image",
    "command",
    "timeout_secs",
    "cpu",
    "memory",
    "shm",
    "callback_url",
    "concurrency_key",
    "files",
];

/// When an edit applies (0.3.8): at the next run, as before, or now, by
/// ending the run that has not ended and owing the repeat the next slot.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Apply {
    #[default]
    Next,
    Now,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub revision: i64,
    pub edit_id: String,
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    #[serde(default)]
    pub remove: Vec<String>,
    /// Absent from what the monitor sends when empty, so a server before
    /// 0.3.8 still takes an environment edit.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub request: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply: Option<Apply>,
}
impl Patch {
    pub fn check(&self) -> Result<(), &'static str> {
        if self.revision < 0 || self.revision == i64::MAX {
            return Err("invalid environment revision");
        }
        if self.edit_id.is_empty()
            || self.edit_id.len() > 80
            || !self
                .edit_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err("edit_id must be 1 to 80 letters, digits, '-', '_' or '.'");
        }
        let unique: HashSet<_> = self.remove.iter().collect();
        if self.set.len() > 128
            || self.remove.len() > 128
            || unique.len() != self.remove.len()
            || self.remove.iter().any(|n| self.set.contains_key(n))
        {
            return Err("provide disjoint set/remove names, without duplicates (at most 128 each)");
        }
        if self.set.is_empty() && self.remove.is_empty() && self.request.is_empty() {
            return Err("provide at least one change: set, remove or request");
        }
        if let Some(name) = self
            .request
            .keys()
            .find(|k| !REQUEST_FIELDS.contains(&k.as_str()))
        {
            return Err(if name == "job_key" || name == "repeat" || name == "env" {
                "request may not change env (use set/remove), job_key or repeat"
            } else {
                "unknown request field"
            });
        }
        if self
            .request
            .get("image")
            .is_some_and(|v| v.as_str().is_none_or(str::is_empty))
        {
            return Err("request.image must be a non-empty string");
        }
        // Even a removal's name follows the ordinary environment rules.
        let names: HashMap<_, _> = self
            .remove
            .iter()
            .map(|n| (n.clone(), String::new()))
            .collect();
        crate::launcher::validate_env(names).map_err(|_| "invalid environment variable name")?;
        Ok(())
    }
    pub fn updated(&self, row: &RepeatRow) -> Result<Value, String> {
        let mut request: Value =
            serde_json::from_str(&row.request).map_err(|_| "stored request is unavailable")?;
        if !request.is_object() {
            return Err("stored request is unavailable".into());
        }
        let mut env: BTreeMap<String, String> = match request.get("env") {
            None | Some(Value::Null) => BTreeMap::new(),
            Some(value) => serde_json::from_value(value.clone())
                .map_err(|_| "stored environment is unavailable")?,
        };
        for name in &self.remove {
            env.remove(name);
        }
        env.extend(self.set.clone());
        crate::launcher::validate_env(env.clone().into_iter().collect())
            .map_err(|e| e.to_string())?;
        request["env"] = json!(env);
        for (field, value) in &self.request {
            if value.is_null() {
                request.as_object_mut().expect("object").remove(field);
            } else {
                request[field] = value.clone();
            }
        }
        if request.to_string().len() > 64 * 1024 {
            return Err("updated request exceeds 64 KiB".into());
        }
        // Read as a push's request: a wrong type is refused here, before
        // anything is kept. The message names no value.
        crate::api::automation::launch(request.clone())
            .map_err(|_| "a request field has the wrong type or form")?;
        Ok(request)
    }
}
/// `metadata` with the environment as it is kept (0.3.11), for an editor
/// that shows what it changes: `GET .../environment?values=true` only.
pub fn with_values(row: &RepeatRow) -> Value {
    let mut out = metadata(row);
    let request = serde_json::from_str::<Value>(&row.request).unwrap_or(Value::Null);
    out["env"] = match &request["env"] {
        Value::Object(env) => json!(env),
        _ => json!({}),
    };
    out
}

/// Names and edit state; since 0.3.8 also what the editor may show of the
/// rest of the request: its sizes, limits and image, and of its command and
/// callback only whether they are there (never a value of either, or of
/// the environment).
pub fn metadata(row: &RepeatRow) -> Value {
    let request = serde_json::from_str::<Value>(&row.request).unwrap_or(Value::Null);
    let names: Vec<String> = request["env"]
        .as_object()
        .map(|e| e.keys().cloned().collect())
        .unwrap_or_default();
    let shown = |field: &str| request.get(field).cloned().unwrap_or(Value::Null);
    json!({"id": row.id, "revision": row.env_revision, "edit_id": row.env_edit_id, "names": names,
    "request": {
        "image": shown("image"),
        "timeout_secs": shown("timeout_secs"),
        "cpu": shown("cpu"),
        "memory": shown("memory"),
        "shm": shown("shm"),
        "concurrency_key": shown("concurrency_key"),
        "files": request["files"] == true,
        "command_args": request["command"].as_array().map(Vec::len),
        "callback": request.get("callback_url").is_some_and(|v| !v.is_null()),
    }})
}
