//! shutup-and-run starts allowlisted containers on a single machine, up to a slot
//! limit read from Docker itself.

pub mod alive;
pub mod allowlist;
pub mod analysis;
pub mod android;
pub mod api;
pub mod apps;
pub mod auth;
pub mod beats;
pub mod bollard_rt;
pub mod bytesize;
pub mod callback;
pub mod capacity;
pub mod cert;
pub mod certificate;
pub mod cli;
pub mod clock;
pub mod config;
pub mod cron;
pub mod cutlogs;
pub mod desktop;
pub mod devx;
pub mod diagnostics;
pub mod fit;
pub(crate) mod guides;
pub mod hints;
pub mod host;
pub mod internet;
pub mod joblogs;
pub mod jobs;
pub mod launcher;
pub mod lending;
pub mod local;
pub mod lock;
pub mod managed;
pub mod memory;
pub mod monitor;
pub mod native;
pub mod observe;
pub mod outputs;
pub mod permits;
pub mod poll;
pub(crate) mod quick;
pub mod reach;
pub mod ready;
pub mod registry;
pub mod relay;
pub mod repeat;
pub mod repeat_env;
pub mod request_id;
pub mod resources;
pub mod restart;
pub(crate) mod rfb;
pub mod robotfiles;
pub mod runtime;
pub mod safety;
pub mod screen;
pub mod status;
pub mod store;
pub mod temp;
pub mod tls;
pub mod upgrade;
mod usage;
pub mod viewonly;
pub mod watch;
pub mod webpanel;
pub mod wsl;

#[cfg(test)]
mod contract;
pub(crate) mod zipped;

#[cfg(test)]
pub mod mock;

/// On a micro app's container (`src/apps.rs`), whose value is its name. It is
/// never one of the jobs' label: nothing that times, counts or removes jobs
/// sees an app.
pub const APP_LABEL: &str = "shutup-and-run-app";
pub const LABEL_KEY: &str = "shutup-and-run";
pub const LABEL_VALUE: &str = "1";
pub const DEADLINE_KEY: &str = "shutup-and-run.deadline";
pub const NAME_PREFIX: &str = "shutup-and-run-";

pub const REASON_EXITED: &str = "exited";
pub const REASON_TIMEOUT: &str = "timeout_kill";
pub const REASON_LAUNCHER: &str = "launcher_kill";
pub const REASON_START_FAILED: &str = "start_failed";
/// The container ended and the worker cannot say how: it is gone, or it
/// stopped with a non-zero code while the worker was not running.
pub const REASON_INTERRUPTED: &str = "interrupted";
