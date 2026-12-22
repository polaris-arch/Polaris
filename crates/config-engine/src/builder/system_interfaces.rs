//! All App-generated mesh endpoints use the userspace stack, including custom JSON.

use crate::singbox::Endpoint;
use serde_json::Value;

pub const INVALID_REASON_SYSTEM_INTERFACE_UNSUPPORTED_PLATFORM: &str =
    "system-interface-unsupported-platform";

/// Inspect both representations: flattened extras can conflict with typed fields when serialized.
#[must_use]
pub fn endpoint_requests_system_interface(endpoint: &Endpoint) -> bool {
    endpoint.system == Some(true)
        || endpoint.system_interface == Some(true)
        || endpoint.extra.get("system").and_then(Value::as_bool) == Some(true)
        || endpoint
            .extra
            .get("system_interface")
            .and_then(Value::as_bool)
            == Some(true)
}

#[must_use]
pub fn raw_endpoint_requests_system_interface(endpoint: &Value) -> bool {
    endpoint.get("system").and_then(Value::as_bool) == Some(true)
        || endpoint.get("system_interface").and_then(Value::as_bool) == Some(true)
}

pub fn ensure_userspace_endpoints(endpoints: &[Endpoint]) -> Result<(), String> {
    if endpoints.iter().any(endpoint_requests_system_interface) {
        return Err(INVALID_REASON_SYSTEM_INTERFACE_UNSUPPORTED_PLATFORM.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
