use crate::runtime::proxy::{AndroidSystemVpnPhase, ProxyStatus};

/// Borrow the authoritative snapshot across a host's system-start phase query.
/// System Ready is a UI hint, not Rust/Core ownership or permission to adopt.
pub(crate) struct AndroidSystemStartUi<'a>(&'a mut ProxyStatus);

impl<'a> AndroidSystemStartUi<'a> {
    pub(crate) fn capture(status: &'a mut ProxyStatus) -> Option<Self> {
        (!status.running && !status.starting).then_some(Self(status))
    }

    /// Recheck the live generation after the host's read. The observation only
    /// decorates this snapshot; it must never turn into a managed 'running' bit.
    pub(crate) fn publish(self, phase: Option<AndroidSystemVpnPhase>, live_generation: u64) {
        if live_generation == self.0.main_generation {
            self.0.android_system_vpn = phase;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_known_phases_are_display_only() {
        for phase in [
            AndroidSystemVpnPhase::Starting,
            AndroidSystemVpnPhase::Ready,
            AndroidSystemVpnPhase::Closing,
            AndroidSystemVpnPhase::Unavailable,
        ] {
            let mut status = ProxyStatus {
                main_generation: 7,
                error: Some("existing status".into()),
                ..ProxyStatus::default()
            };
            AndroidSystemStartUi::capture(&mut status)
                .unwrap()
                .publish(Some(phase), 7);
            assert_eq!(status.android_system_vpn, Some(phase));
            assert_eq!(status.main_generation, 7);
            assert_eq!(status.error.as_deref(), Some("existing status"));
            assert!(!status.running && !status.starting);
            assert!(status.owned_stop_context.is_none());
        }
    }

    #[test]
    fn active_or_starting_runtime_never_queries_system_hint() {
        for (running, starting) in [(true, false), (false, true), (true, true)] {
            let mut status = ProxyStatus {
                running,
                starting,
                ..ProxyStatus::default()
            };
            assert!(AndroidSystemStartUi::capture(&mut status).is_none());
        }
    }

    #[test]
    fn replacement_during_query_does_not_publish_old_system_ready() {
        let mut status = ProxyStatus {
            main_generation: 7,
            ..ProxyStatus::default()
        };
        AndroidSystemStartUi::capture(&mut status)
            .unwrap()
            .publish(Some(AndroidSystemVpnPhase::Ready), 8);
        assert_eq!(status.android_system_vpn, None);
    }

    #[test]
    fn missing_observation_stays_missing_not_unavailable_or_stopped() {
        let mut status = ProxyStatus {
            main_generation: 7,
            ..ProxyStatus::default()
        };
        AndroidSystemStartUi::capture(&mut status)
            .unwrap()
            .publish(None, 7);
        assert_eq!(status.android_system_vpn, None);
    }
}
