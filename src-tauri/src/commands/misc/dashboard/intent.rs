//! A credential-free dashboard window intent shared by host adapters.
use std::sync::Arc;

use super::window_binding::CloseStamp;

/// Only an explicit UI action may open a new dashboard or focus an existing one.
/// A refresh keeps the language and open intent of the existing binding and
/// may only act on its optionally authenticated handoff epoch.
pub(super) enum DashboardWindowIntent<E> {
    OpenByUser { language: &'static str },
    RefreshOpen { confirmed_handoff: Option<Arc<E>> },
}

impl<E> DashboardWindowIntent<E> {
    pub(super) fn language(&self, current: Option<&'static str>) -> Option<&'static str> {
        match self {
            Self::OpenByUser { language } => Some(language),
            Self::RefreshOpen { .. } => current,
        }
    }

    pub(super) fn is_user_open(&self) -> bool {
        matches!(self, Self::OpenByUser { .. })
    }

    pub(super) fn accepts_endpoint(&self, current_epoch: &Arc<E>) -> bool {
        match self {
            Self::RefreshOpen {
                confirmed_handoff: Some(expected),
            } => Arc::ptr_eq(current_epoch, expected),
            _ => true,
        }
    }

    /// A close received between deciding to rebuild and the actual build
    /// cancels only the background refresh, not a subsequent deliberate open.
    pub(super) fn allows_build_after_close(
        &self,
        binding_close_revision: CloseStamp,
        current_close_revision: CloseStamp,
    ) -> bool {
        self.is_user_open() || binding_close_revision == current_close_revision
    }
}

#[cfg(test)]
mod tests {
    use super::super::window_binding::DashboardCloseAuthority;
    use super::*;

    #[test]
    fn manual_open_uses_the_new_locale_and_may_focus() {
        let open = DashboardWindowIntent::<()>::OpenByUser { language: "fa" };
        assert_eq!(open.language(None), Some("fa"));
        assert_eq!(open.language(Some("en")), Some("fa"));
        assert!(open.is_user_open());
        assert!(open.accepts_endpoint(&Arc::new(())));
        let clock = DashboardCloseAuthority::new();
        let before = clock.stamp();
        clock.observe_native_close();
        assert!(open.allows_build_after_close(before, clock.stamp()));
    }

    #[test]
    fn refresh_without_binding_has_no_language_to_admit() {
        let refresh = DashboardWindowIntent::<()>::RefreshOpen {
            confirmed_handoff: None,
        };
        assert!(!refresh.is_user_open());
        assert_eq!(refresh.language(None), None);
        assert_eq!(refresh.language(Some("zh-Hant")), Some("zh-Hant"));
        assert!(refresh.accepts_endpoint(&Arc::new(())));
    }

    #[test]
    fn identical_generation_values_are_not_a_handoff_receipt() {
        let original = Arc::new(9);
        let replacement_at_same_endpoint = Arc::new(9);
        let refresh = DashboardWindowIntent::RefreshOpen {
            confirmed_handoff: Some(original.clone()),
        };
        assert!(refresh.accepts_endpoint(&original));
        assert!(!refresh.accepts_endpoint(&replacement_at_same_endpoint));
    }

    #[test]
    fn native_close_between_refresh_and_build_cancels_only_refresh() {
        for transition in [None, Some(Arc::new(()))] {
            let refresh = DashboardWindowIntent::RefreshOpen {
                confirmed_handoff: transition,
            };
            let clock = DashboardCloseAuthority::new();
            let before = clock.stamp();
            assert!(refresh.allows_build_after_close(before, before));
            clock.observe_native_close();
            assert!(!refresh.allows_build_after_close(before, clock.stamp()));
        }
    }
}
