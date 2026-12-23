// Thin read-only binding to the same Rust-owned Home observation.
use super::{CoreManagementModel, CoreManagementPhase};
use polaris_application_ui::{core_management_panel::CoreManagementView, PhaseLabel};

pub fn model(view: &CoreManagementView) -> CoreManagementModel {
    let phase = match view.phase {
        PhaseLabel::Loading => CoreManagementPhase::Loading,
        PhaseLabel::Unavailable => CoreManagementPhase::Unavailable,
        PhaseLabel::Stopped => CoreManagementPhase::Stopped,
        PhaseLabel::Starting => CoreManagementPhase::Starting,
        PhaseLabel::Running if view.waiting_for_network => CoreManagementPhase::WaitingForNetwork,
        PhaseLabel::Running => CoreManagementPhase::Running,
    };
    CoreManagementModel {
        phase,
        upload: view.upload.as_str().into(),
        download: view.download.as_str().into(),
        active_connections: view
            .active_connections
            .map_or_else(|| "—".into(), |count| count.to_string().into()),
    }
}
