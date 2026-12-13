//! Environment-only edits. No existing value leaves the worker. Revisions
//! concern configuration edits, not the scheduler's run bookkeeping.
use crate::store::RepeatRow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub revision: i64,
    pub edit_id: String,
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    #[serde(default)]
    pub remove: Vec<String>,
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
            || (self.set.is_empty() && self.remove.is_empty())
        {
            return Err("provide disjoint set/remove names, without duplicates (at most 128 each)");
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
        if request.to_string().len() > 64 * 1024 {
            return Err("updated request exceeds 64 KiB".into());
        }
        Ok(request)
    }
}
pub fn metadata(row: &RepeatRow) -> Value {
    let names: Vec<String> = serde_json::from_str::<Value>(&row.request)
        .ok()
        .and_then(|v| v["env"].as_object().map(|e| e.keys().cloned().collect()))
        .unwrap_or_default();
    json!({"id": row.id, "revision": row.env_revision, "edit_id": row.env_edit_id, "names": names})
}
