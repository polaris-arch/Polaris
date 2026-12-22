//! All App-generated mesh endpoints use the userspace stack, including custom JSON.

use crate::singbox::Endpoint;
use serde_json::Value;

pub const INVALID_REASON_SYSTEM_INTERFACE_UNSUPPORTED_PLATFORM: &str =
    "system-interface-unsupported-platform";

// Core JSON field names are case-insensitive. Apply the same check to typed
// fields, the flattened endpoint bag, and the original custom JSON.
fn system_requested(fields: &serde_json::Map<String, Value>) -> bool {
    fields.iter().any(|(key, value)| {
        value.as_bool() == Some(true)
            && (key.eq_ignore_ascii_case("system") || key.eq_ignore_ascii_case("system_interface"))
    })
}

#[must_use]
pub fn endpoint_requests_system_interface(endpoint: &Endpoint) -> bool {
    endpoint.system == Some(true)
        || endpoint.system_interface == Some(true)
        || system_requested(&endpoint.extra)
}

#[must_use]
pub fn raw_endpoint_requests_system_interface(endpoint: &Value) -> bool {
    endpoint.as_object().is_some_and(system_requested)
}

pub fn ensure_userspace_endpoints(endpoints: &[Endpoint]) -> Result<(), String> {
    if endpoints.iter().any(endpoint_requests_system_interface) {
        return Err(INVALID_REASON_SYSTEM_INTERFACE_UNSUPPORTED_PLATFORM.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
