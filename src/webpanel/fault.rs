//! Why a tool of an agent's, or a page's request, was not done (1.9.0): a
//! code that says which kind of thing went wrong, and this project's words
//! for what to do next (`crate::hints`). An agent that only read a sentence
//! guessed whether to try again.

use super::*;

/// What was asked is not something this tool takes.
pub(super) const ARGUMENTS: &str = "AGENT_ARGUMENTS";
/// No such server, job, repeat, file or link now.
pub(super) const ABSENT: &str = "AGENT_NOT_FOUND";
/// The server gave no answer: it may have been done.
pub(super) const AWAY: &str = "AGENT_SERVER_AWAY";
/// Not in the state it is in now.
pub(super) const NOT_NOW: &str = "AGENT_NOT_NOW";
/// Too many in the last hour.
pub(super) const LIMIT: &str = "AGENT_LIMIT";
/// Something a person has to turn on, or do.
pub(super) const PERSON: &str = "AGENT_NEEDS_PERSON";
/// Refused, or broken on the way: nothing was done.
pub(super) const NOT_DONE: &str = "AGENT_NOT_DONE";
pub(super) const CODES: [&str; 7] = [ARGUMENTS, ABSENT, AWAY, NOT_NOW, LIMIT, PERSON, NOT_DONE];

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Fault {
    pub(super) code: &'static str,
    pub(super) why: String,
    /// What a small script's refusal says besides, with a code of its own.
    pub(super) more: Option<Value>,
}

impl Fault {
    pub(super) fn new(code: &'static str, why: impl Into<String>) -> Self {
        Self {
            code,
            why: why.into(),
            more: None,
        }
    }

    /// What an agent reads.
    pub(super) fn text(&self) -> String {
        let mut said = self.more.clone().unwrap_or_else(|| json!({}));
        said["error"] = json!(self.why);
        if said["code"].is_null() {
            said["code"] = json!(self.code);
        }
        let step = crate::hints::hint_in(self.code, crate::hints::Lang::En);
        said["next_step"] = json!(step);
        said.to_string()
    }
}

/// With no better word for it.
impl From<String> for Fault {
    fn from(why: String) -> Self {
        Self::new(NOT_DONE, why)
    }
}

impl From<&str> for Fault {
    fn from(why: &str) -> Self {
        Self::new(NOT_DONE, why)
    }
}

pub(super) fn bad(why: impl Into<String>) -> Fault {
    Fault::new(ARGUMENTS, why)
}
pub(super) fn absent(why: impl Into<String>) -> Fault {
    Fault::new(ABSENT, why)
}
pub(super) fn away(why: impl Into<String>) -> Fault {
    Fault::new(AWAY, why)
}
pub(super) fn not_now(why: impl Into<String>) -> Fault {
    Fault::new(NOT_NOW, why)
}
pub(super) fn person(why: impl Into<String>) -> Fault {
    Fault::new(PERSON, why)
}

/// As the page reads it.
impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        let status = match self.code {
            ARGUMENTS => StatusCode::BAD_REQUEST,
            ABSENT => StatusCode::NOT_FOUND,
            AWAY => StatusCode::BAD_GATEWAY,
            LIMIT => StatusCode::TOO_MANY_REQUESTS,
            NOT_NOW | PERSON => StatusCode::CONFLICT,
            NOT_DONE => StatusCode::INTERNAL_SERVER_ERROR,
            // A server's own refusal.
            _ => StatusCode::CONFLICT,
        };
        // Its own words are for an agent: a page has its hint.
        let hint = (!CODES.contains(&self.code)).then(|| crate::hints::hint(self.code));
        let said = json!({"ok": false, "code": self.code, "error": self.why, "hint": hint});
        (status, Json(said)).into_response()
    }
}
