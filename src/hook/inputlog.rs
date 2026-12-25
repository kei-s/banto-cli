//! The kept hook inputs: one events row ([`names::HOOK_INPUT_EVENT`]) with what a StopFailure or a
//! `quota_auto_resume_*` Notification of a role's agent held, without long text and personal data. It is a record to
//! read later; nothing in bnt acts on it.

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::error::Res;
use crate::message;
use crate::names;

/// The text fields whose value is kept, when [`is_short_plain`] allows it.
const KEPT_TEXT: [&str; 5] = [
    "hook_event_name",
    "error",
    "error_details",
    "notification_type",
    "permission_mode",
];
/// The longest text value that is kept, in characters.
const TEXT_MAX: usize = 64;

/// Writes the row of `input`, which `bnt hook <hook>` got from the agent of `role` (its address) in `job` (None for the
/// banto).
pub fn put(conn: &Connection, job: Option<&str>, role: &str, hook: &str, input: &Value) -> Res<()> {
    message::event(conn, job, role, names::HOOK_INPUT_EVENT, &data(hook, input)).map(|_| ())
}

/// The data of the row: the names of all top-level fields, and the values of the allowed ones. An allowlist, so a field
/// that bnt does not know leaves only its name, unless it is a number or a bool (such as a reset time).
fn data(hook: &str, input: &Value) -> Value {
    let empty = Map::new();
    let input = input.as_object().unwrap_or(&empty);
    let mut fields: Vec<&String> = input.keys().collect();
    fields.sort();
    let values: Map<String, Value> = input
        .iter()
        .filter(|(name, value)| match value {
            Value::Number(_) | Value::Bool(_) => true,
            Value::String(s) => KEPT_TEXT.contains(&name.as_str()) && is_short_plain(s),
            Value::Null | Value::Array(_) | Value::Object(_) => false,
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    json!({"hook": hook, "fields": fields, "values": values})
}

/// One short line that cannot hold a path or an email address.
fn is_short_plain(s: &str) -> bool {
    s.chars().count() <= TEXT_MAX
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c, '@' | '/' | '\\'))
}
