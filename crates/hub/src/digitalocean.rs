//! The front door on a DigitalOcean server (filled in next).

use homestead_core::{Error, Result};
use serde_json::Value;

use crate::Hub;

pub fn set_up(
    _hub: &Hub,
    _body: &Value,
    _domain: &str,
    _name: &str,
    _progress: &dyn Fn(&str),
) -> Result<Value> {
    Err(Error::FailedPrecondition(
        "DigitalOcean isn't ready yet".into(),
    ))
}

pub fn remove(_hub: &Hub, _token: &str) -> Result<()> {
    Ok(())
}
