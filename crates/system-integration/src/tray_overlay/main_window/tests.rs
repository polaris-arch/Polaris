use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    SampleExists,
    Seed(TrayMainTarget),
    HideOverlay,
    ShowMain,
    NotifyExisting(TrayMainTarget),
}

#[derive(Default)]
struct RecordedHost {
    exists: bool,
    pending: Option<TrayMainTarget>,
    calls: Vec<Call>,
}

impl TrayMainWindowHost for RecordedHost {
    fn main_window_exists(&mut self) -> bool {
        self.calls.push(Call::SampleExists);
        self.exists
    }

    fn record_pending_destination(&mut self, target: TrayMainTarget) {
        self.calls.push(Call::Seed(target));
        self.pending = Some(target);
    }

    fn dismiss_tray_overlay(&mut self) {
        self.calls.push(Call::HideOverlay);
    }

    fn show_main_window(&mut self) {
        self.calls.push(Call::ShowMain);
        self.exists = true;
    }

    fn notify_existing_main_window(&mut self, target: TrayMainTarget) {
        self.calls.push(Call::NotifyExisting(target));
    }
}

#[test]
fn only_the_four_existing_wire_targets_are_accepted() {
    for (wire, target) in [
        ("nodes", TrayMainTarget::Nodes),
        ("settings", TrayMainTarget::Settings),
        ("settings-helper", TrayMainTarget::SettingsHelper),
        ("helper-recovery", TrayMainTarget::HelperRecovery),
    ] {
        assert_eq!(TrayMainTarget::from_wire(wire), Some(target));
        assert_eq!(target.as_wire_name(), wire);
        assert_eq!(
            TrayMainRequest::from_legacy_screen(Some(&format!(" {wire} "))),
            TrayMainRequest::Navigate(target)
        );
    }
    for unknown in [
        "",
        "home",
        "/settings",
        "Settings",
        "/nodes",
        "../settings",
        "helper-recovery/install",
        "Helper-Recovery",
        "reveal-from-native-menu",
    ] {
        assert_eq!(TrayMainTarget::from_wire(unknown), None);
        assert_eq!(
            TrayMainRequest::from_legacy_screen(Some(unknown)),
            TrayMainRequest::Show
        );
    }
}

#[test]
fn cold_window_seeds_before_show_and_does_not_emit_to_new_window() {
    let mut host = RecordedHost::default();
    let target = TrayMainTarget::Settings;
    TrayMainRequest::Navigate(target).dispatch(&mut host);
    assert_eq!(
        host.calls,
        [
            Call::SampleExists,
            Call::Seed(target),
            Call::HideOverlay,
            Call::ShowMain
        ]
    );
    assert!(host.exists);
    assert_eq!(host.pending, Some(target));
}

#[test]
fn warm_window_still_seeds_before_show_for_renderer_not_listening_yet() {
    let mut host = RecordedHost {
        exists: true,
        ..Default::default()
    };
    let target = TrayMainTarget::Nodes;
    TrayMainRequest::Navigate(target).dispatch(&mut host);
    assert_eq!(
        host.calls,
        [
            Call::SampleExists,
            Call::Seed(target),
            Call::HideOverlay,
            Call::ShowMain,
            Call::NotifyExisting(target)
        ]
    );
    assert_eq!(host.pending, Some(target));
}

#[test]
fn explicit_show_never_touches_pending_or_notifies() {
    let pending = Some(TrayMainTarget::HelperRecovery);
    for exists in [false, true] {
        for input in [None, Some("unknown")] {
            let mut host = RecordedHost {
                exists,
                pending,
                ..Default::default()
            };
            TrayMainRequest::from_legacy_screen(input).dispatch(&mut host);
            assert_eq!(
                host.calls,
                [Call::SampleExists, Call::HideOverlay, Call::ShowMain]
            );
            assert_eq!(host.pending, pending);
        }
    }
}

#[test]
fn native_menu_reveal_only_uses_the_same_show_port() {
    let pending = Some(TrayMainTarget::HelperRecovery);
    for exists in [false, true] {
        let mut host = RecordedHost {
            exists,
            pending,
            ..Default::default()
        };
        TrayMainRequest::RevealFromNativeMenu.dispatch(&mut host);
        assert_eq!(host.calls, [Call::ShowMain]);
        assert!(host.exists);
        assert_eq!(host.pending, pending);
    }
}
