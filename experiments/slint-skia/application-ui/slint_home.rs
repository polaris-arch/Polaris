// Thin adapter reused by the application and the no-display renderer tests.
use super::{HomeModel, HomeStoppedFault as ViewFault};
use polaris_application_ui::{ExitLabel, HomeStoppedFault, HomeViewModel, PendingApplication, PhaseLabel};

fn exit_fields(label: &ExitLabel) -> (i32, &str) {
    match label {
        ExitLabel::Unknown => (0, ""),
        ExitLabel::Direct => (1, ""),
        ExitLabel::Blocked => (2, ""),
        ExitLabel::Named(name) => (3, name.as_str()),
    }
}

pub fn model(view: &HomeViewModel) -> HomeModel {
    let (exit_kind, exit_name) = exit_fields(&view.exit);
    let (saved_exit_kind, saved_exit_name) = exit_fields(&view.saved_stopped_exit);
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
        saved_exit_kind,
        saved_exit_name: saved_exit_name.into(),
        waiting_for_network: view.waiting_for_network,
        stopped_fault: match view.stopped_fault {
            HomeStoppedFault::None => ViewFault::None,
            HomeStoppedFault::Generic => ViewFault::Generic,
            HomeStoppedFault::HelperRegistration => ViewFault::HelperRegistration,
        },
        pending_kind,
        pending_nodes,
        upload: view.upload_text.as_str().into(),
        download: view.download_text.as_str().into(),
        upload_path: view.upload_path.as_str().into(),
        download_path: view.download_path.as_str().into(),
        traffic_axis_upper: view.traffic_axis_upper.as_deref().unwrap_or_default().into(),
    }
}
