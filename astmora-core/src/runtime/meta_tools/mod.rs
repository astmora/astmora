mod capability;
mod collab;
mod foundry;
mod orchestrate;

pub use foundry::ProvisionProjectTeamSpec;

use serde_json::Value;

use crate::domain::TriggerMode;

pub(super) fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn opt_string_vec(args: &Value, key: &str) -> Option<Vec<String>> {
    args.get(key).and_then(Value::as_array).map(|arr| {
        let mut out = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !out.iter().any(|x| x == s) {
                    out.push(s.to_owned());
                }
            }
        }
        out
    })
}

pub(super) fn parse_trigger_arg(val: Option<&Value>) -> Result<Option<TriggerMode>, String> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    serde_json::from_value::<TriggerMode>(v.clone())
        .map(Some)
        .map_err(|_| {
            "invalid trigger mode (expected 'event_only', 'condition_probe', or 'proactive_pulse')"
                .to_owned()
        })
}
