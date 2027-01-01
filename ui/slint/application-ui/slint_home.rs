// Thin adapter reused by the application and the no-display renderer tests.
use super::{
    BookColumns, Dashboard, HomeLaneView, HomeLayout, HomeModel, HomeStoppedFault as ViewFault,
};
use polaris_application_ui::{
    home_adaptive::{self, MobileHomeGeometry},
    ExitLabel, HomeStoppedFault, HomeViewModel, PendingApplication, PhaseLabel,
};
use slint::{Model, ModelRc, VecModel};

/// A scrollable home may still be holding the initial press for pan detection.
/// Cancel it before changing the target, even if the button hasn't seen it yet.
pub fn publish_home_controls(ui: &Dashboard, next: super::HomeNodeControls) {
    use slint::ComponentHandle;
    if ui.get_viewport().mobile && ui.get_home_context_active() && !ui.get_home_picker_open() {
        let previous = ui.get_home_node_controls();
        if previous.current_measurable_id != next.current_measurable_id
            || previous.stoppable_run != next.stoppable_run
        {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerExited);
        }
    }
    ui.set_home_node_controls(next);
}

/// An Auto save may finish after the user dismissed and reopened the picker.
pub fn finish_home_auto_selection(ui: &Dashboard, session: i32, result: Result<&str, &str>) {
    if !ui.get_home_context_active()
        || !ui.get_home_picker_open()
        || ui.get_home_picker_session() != session
    {
        return;
    }
    let message = match result {
        // The saved target changed again while the request was in flight.
        Ok("") => return,
        Ok(saved) => {
            ui.set_home_picker_open(false);
            saved
        }
        Err(error) => error,
    };
    ui.set_action_feedback(message.into());
}

fn exit_fields(label: &ExitLabel) -> (i32, &str) {
    match label {
        ExitLabel::Unknown => (0, ""),
        ExitLabel::Direct => (1, ""),
        ExitLabel::Blocked => (2, ""),
        ExitLabel::Named(name) => (3, name.as_str()),
    }
}

pub fn model(view: &HomeViewModel) -> HomeModel {
    struct TrafficReadings(polaris_application_ui::traffic_trend::TrafficWindow);
    impl Model for TrafficReadings {
        type Data = super::TrafficReading;

        fn row_count(&self) -> usize {
            self.0.reading_count()
        }

        fn row_data(&self, row: usize) -> Option<Self::Data> {
            (row < self.row_count()).then(|| {
                self.0
                    .reading(row)
                    .map_or_else(Self::Data::default, |(position, up, down)| Self::Data {
                        position,
                        upload: up.into(),
                        download: down.into(),
                    })
            })
        }

        fn model_tracker(&self) -> &dyn slint::ModelTracker {
            &()
        }
    }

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
        active_connections: view
            .active_connections
            .map(|count| count.to_string())
            .unwrap_or_default()
            .into(),
        upload_path: view.upload_path.as_str().into(),
        download_path: view.download_path.as_str().into(),
        traffic_axis_upper: view
            .traffic_axis_upper
            .as_deref()
            .unwrap_or_default()
            .into(),
        traffic_readings: if view.traffic_window.reading_count() == 0 {
            ModelRc::default()
        } else {
            ModelRc::new(TrafficReadings(view.traffic_window.clone()))
        },
    }
}

pub fn set_mobile_home_layout(
    ui: &Dashboard,
    geometry: MobileHomeGeometry,
    text_scale: f32,
) -> Result<(), home_adaptive::InvalidGeometry> {
    // Share the host's physical hinge edges with Settings, before Home's own column policy.
    ui.set_book_columns(match geometry {
        MobileHomeGeometry::Book { panes: [a, b], .. } if a.y == b.y && a.height == b.height => {
            let (left, right) = if a.x < b.x { (a, b) } else { (b, a) };
            BookColumns {
                left: left.x,
                hinge_start: left.x + left.width,
                hinge_end: right.x,
                right: right.x + right.width,
            }
        }
        _ => BookColumns::default(),
    });
    let panes = match home_adaptive::place_in_viewport(geometry, text_scale, ui.get_rtl()) {
        Ok(panes) if !panes.is_empty() => panes,
        result => {
            ui.set_mobile_home_layout(HomeLayout::default());
            return result.map(|_| ());
        }
    };
    let current = ui.get_mobile_home_layout();
    let lanes = panes.into_iter().map(|r| HomeLaneView {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    });
    if let Some(model) = current
        .lanes
        .as_any()
        .downcast_ref::<VecModel<HomeLaneView>>()
        .filter(|m| current.ready && m.row_count() == lanes.len())
    {
        // Keep the ranking search mounted while the keyboard changes the safe height.
        for (index, view) in lanes.enumerate() {
            model.set_row_data(index, view);
        }
    } else {
        ui.set_mobile_home_layout(HomeLayout {
            ready: true,
            lanes: ModelRc::new(VecModel::from(lanes.collect::<Vec<_>>())),
        });
    }
    Ok(())
}
