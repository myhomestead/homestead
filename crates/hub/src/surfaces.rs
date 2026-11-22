//! Shared pages ("surfaces"). Filled in by the sharing work.

use homestead_core::{Error, Principal, Result};
use serde_json::Value;

use crate::Hub;

pub fn publish_from_app(
    _hub: &Hub,
    _who: &Principal,
    _surface: &str,
    _opts: &Value,
) -> Result<Value> {
    Err(Error::FailedPrecondition(
        "sharing pages isn't available yet".into(),
    ))
}
