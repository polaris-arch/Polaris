// Thin adapter reused by the application and the no-display renderer tests.
use super::HomeModel;
use polaris_application_ui::{ExitLabel, HomeViewModel, PendingApplication, PhaseLabel};

pub fn model(view: &HomeViewModel) -> HomeModel {
    let (exit_kind, exit_name) = match &view.exit {
        ExitLabel::Unknown => (0, ""),
        ExitLabel::Direct => (1, ""),
        ExitLabel::Blocked => (2, ""),
        ExitLabel::Named(name) => (3, name.as_str()),
    };
    let (pending_kind, pending_nodes) = match view.pending {
        PendingApplication::Hidden => (0, 0),
        PendingApplication::SavedNodes(count) => (1, i32::try_from(count).unwrap_or(i32::MAX)),
        PendingApplication::SavedConfig => (2, 0),
        PendingApplication::NativeRetirement => (3, 0),
        PendingApplication::Unconfirmed => (4, 0),
    };
    HomeModel {
        phase: match view.label {
            PhaseLabel::Loading => -1,
            PhaseLabel::Unavailable => 0,
            PhaseLabel::Stopped => 1,
            PhaseLabel::Starting => 2,
            PhaseLabel::Running => 3,
        },
        exit_kind,
        exit_name: exit_name.into(),
        waiting_for_network: view.waiting_for_network,
        pending_kind,
        pending_nodes,
        upload: view.upload_text.as_str().into(),
        download: view.download_text.as_str().into(),
        upload_path: view.upload_path.as_str().into(),
        download_path: view.download_path.as_str().into(),
    }
}
