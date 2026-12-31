//! The micro apps in a snapshot (1.8.0, approved by the owner): the address,
//! the paths, who may enter (a login's hash, never a password) and the
//! accounts of GitHub, so that a panel lost with its machine is made again
//! from its file. An account's key goes only into a sealed one.
//!
//! The apps themselves and their data are on the servers, and stay there.

use super::apps::{Kept, Way};
use super::code::{account_ok, key_ok, Accounts, MAX_ACCOUNTS};
use super::*;
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Account {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    key: String,
    /// It has a key, which is not in this file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    key_left_out: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    #[serde(default)]
    host: String,
    #[serde(default)]
    apps: BTreeMap<String, Way>,
    #[serde(default)]
    accounts: BTreeMap<String, Account>,
}

/// What the panel becomes with a file.
struct Next {
    kept: Kept,
    accounts: Accounts,
    /// Those whose key is to be typed again.
    no_key: Vec<String>,
    /// The file's address is this panel's own.
    host_refused: bool,
}

fn read(said: &Value) -> Result<Saved, String> {
    let saved: Saved = serde_json::from_value(said.clone()).map_err(|e| e.to_string())?;
    let odd = saved
        .apps
        .iter()
        .find(|(name, way)| !crate::apps::name_ok(name) || !way.fits());
    if let Some((name, _)) = odd {
        return Err(format!("{name:?} is not an app as this panel keeps one"));
    }
    let odd = saved
        .accounts
        .iter()
        .find(|(name, account)| !account_ok(name) || !key_ok(&account.key));
    match odd {
        Some((name, _)) => Err(format!("{name:?} is not an account")),
        None => Ok(saved),
    }
}

impl Web {
    fn next(&self, saved: Saved, replace: bool, own: &[String]) -> Result<Next, String> {
        let mut kept = self.apps.kept.lock().expect("apps").clone();
        let mut accounts = self.code.all();
        let host = self.host_for(&saved.host, own);
        let host_refused = host.is_err();
        // Joined to what is here, the address people already use stays.
        if let Some(host) = host.ok().filter(|_| replace || kept.host.is_empty()) {
            kept.host = host;
        }
        if replace {
            kept.apps.clear();
        }
        kept.apps.extend(saved.apps);
        let here = accounts.clone();
        if replace {
            accounts.clear();
        }
        let mut no_key = Vec::new();
        for (name, account) in saved.accounts {
            // One that is not in the file is the one that was here.
            let key = match account.key.is_empty() {
                true => here.get(&name).cloned().unwrap_or_default(),
                false => account.key,
            };
            if key.is_empty() && account.key_left_out {
                no_key.push(name.clone());
            }
            accounts.insert(name, key);
        }
        if accounts.len() > MAX_ACCOUNTS {
            return Err(format!("{MAX_ACCOUNTS} accounts are the most"));
        }
        Ok(Next {
            kept,
            accounts,
            no_key,
            host_refused,
        })
    }
}

impl monitor::Extra for Web {
    fn save(&self, sealed: bool) -> Option<Value> {
        let kept = self.apps.kept.lock().expect("apps").clone();
        let accounts = self.code.all();
        if kept == Kept::default() && accounts.is_empty() {
            return None;
        }
        let accounts = accounts.into_iter().map(|(name, key)| {
            let account = Account {
                key_left_out: !sealed && !key.is_empty(),
                key: if sealed { key } else { String::new() },
            };
            (name, account)
        });
        let saved = Saved {
            host: kept.host,
            apps: kept.apps,
            accounts: accounts.collect(),
        };
        serde_json::to_value(saved).ok()
    }

    fn plan(&self, said: &Value, replace: bool, own: &[String]) -> Result<Value, String> {
        let saved = read(said)?;
        let now = self.apps.kept.lock().expect("apps").clone();
        let here = self.code.all();
        let apps = monitor::changes(now.apps.keys(), saved.apps.keys(), replace);
        let accounts = monitor::changes(here.keys(), saved.accounts.keys(), replace);
        let next = self.next(saved, replace, own)?;
        Ok(json!({
            "apps": apps,
            "accounts": accounts,
            "host": next.kept.host,
            "host_refused": next.host_refused,
            "keys_missing": next.no_key,
        }))
    }

    fn restore(&self, said: &Value, replace: bool, own: &[String]) -> Result<(), String> {
        let next = self.next(read(said)?, replace, own)?;
        self.keep_apps(|kept| *kept = next.kept)
            .map_err(|(_, _, why)| why)?;
        self.code.keep(&self.dir, next.accounts)
    }
}
