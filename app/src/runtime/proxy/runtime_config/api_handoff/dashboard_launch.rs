//! Process-owned capability bound to one verified Core management listener.

use std::sync::Arc;

use super::ApiRelayEpoch;

/// Constructed only by the owner from a generation-verified running Core
/// baseline; the raw credential is never an independent host field.
pub(crate) struct VerifiedDashboardEndpoint {
    epoch: Arc<ApiRelayEpoch>,
    port: u16,
    secret: String,
    enabled: bool,
}

impl VerifiedDashboardEndpoint {
    pub(super) fn new(epoch: Arc<ApiRelayEpoch>, port: u16, secret: String, enabled: bool) -> Self {
        Self {
            epoch,
            port,
            secret,
            enabled,
        }
    }

    pub(crate) fn epoch(&self) -> &Arc<ApiRelayEpoch> {
        &self.epoch
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn native_port(&self) -> Option<u16> {
        (self.enabled && self.port != 0).then_some(self.port)
    }

    pub(crate) fn copy_native_connection(
        self,
        write: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<bool, String> {
        let Some(port) = self.native_port() else {
            return Ok(false);
        };
        write(&format!(
            "API: http://127.0.0.1:{port}\nSecret: {}",
            self.secret
        ))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_requires_the_enabled_port_and_preserves_the_verified_tuple() {
        let epoch = Arc::new(ApiRelayEpoch::default());
        for (port, enabled) in [(9090, false), (0, true)] {
            let endpoint =
                VerifiedDashboardEndpoint::new(epoch.clone(), port, "fixture".into(), enabled);
            assert_eq!(endpoint.enabled(), enabled);
            assert_eq!(endpoint.native_port(), None);
            assert!(!endpoint
                .copy_native_connection(|_| panic!("unavailable endpoint reached the clipboard"))
                .unwrap());
        }

        let endpoint =
            VerifiedDashboardEndpoint::new(epoch.clone(), 9091, "test\"key".into(), true);
        assert!(Arc::ptr_eq(endpoint.epoch(), &epoch));
        assert_eq!(endpoint.native_port(), Some(9091));
        assert!(endpoint
            .copy_native_connection(|text| {
                assert_eq!(text, "API: http://127.0.0.1:9091\nSecret: test\"key");
                Ok(())
            })
            .unwrap());
    }
}
