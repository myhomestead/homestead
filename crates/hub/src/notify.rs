//! Notifications. Filled in by the notifications work.

use homestead_core::{Error, Principal, Result};
use serde_json::Value;

use crate::Hub;

pub fn send_from_app(
    _hub: &Hub,
    _who: &Principal,
    _people: &Value,
    _message: &str,
    _opts: &Value,
) -> Result<Value> {
    Err(Error::FailedPrecondition(
        "notifications aren't available yet".into(),
    ))
}
