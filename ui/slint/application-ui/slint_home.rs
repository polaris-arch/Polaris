// Thin adapter reused by the application and the no-display renderer tests.
use super::{
    BookColumns, Dashboard, HomeCard, HomeLaneView, HomeLayout, HomeModel,
    HomeStoppedFault as ViewFault,
};
use polaris_application_ui::{
    home_adaptive::{self, MobileHomeGeometry},
    ExitLabel, HomeStoppedFault, HomeViewModel, PendingApplication, PhaseLabel,
};
use slint::{Model, ModelRc, VecModel};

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
    }
}

pub fn set_mobile_home_layout(
    ui: &Dashboard,
    geometry: MobileHomeGeometry,
    text_scale: f32,
    active_or_retained: bool,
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
    // The grid fits and rounds the cards inside the two outer gutters.
    // Book tracks have already been placed around the physical hinge.
    let rtl = ui.get_language() == 4;
    let mut content = geometry;
    let mut left_edge = 0.;
    if let MobileHomeGeometry::Continuous(area) = &mut content {
        left_edge = ui.invoke_home_gutter(area.width, -1);
        let edges = left_edge + ui.invoke_home_gutter(area.width, 1);
        if area.width > edges {
            area.width -= edges;
        }
    }
    let mut lanes =
        match home_adaptive::place_in_viewport(content, text_scale, rtl, active_or_retained) {
            Ok(Some(lanes)) => lanes,
            result => {
                ui.set_mobile_home_layout(HomeLayout::default());
                return result.map(|_| ());
            }
        };

    // Scrolling and edge blur still cover the entire safe frame.
    if let MobileHomeGeometry::Continuous(frame) = geometry {
        match lanes.as_mut_slice() {
            [only] => only.bounds = frame,
            [first, second] => {
                let (left, right) = if rtl {
                    (second, first)
                } else {
                    (first, second)
                };
                left.bounds.width += left_edge;
                right.bounds.x += left_edge;
                right.bounds.width = frame.x + frame.width - right.bounds.x;
            }
            _ => unreachable!(),
        }
    }

    let current = ui.get_mobile_home_layout();
    let current_lanes = current
        .lanes
        .as_any()
        .downcast_ref::<VecModel<HomeLaneView>>()
        .filter(|model| {
            current.ready
                && model.row_count() == lanes.len()
                && model.iter().zip(&lanes).all(|(view, lane)| {
                    view.cards
                        .iter()
                        .eq(lane.cards.iter().copied().map(home_card))
                })
        });
    if let Some(model) = current_lanes {
        // An IME or system bar can resize a lane without changing its card ownership.
        // Update its row in place so the current drill-in and focused input stay mounted.
        for (index, (mut view, lane)) in model.iter().zip(lanes).enumerate() {
            view.x = lane.bounds.x;
            view.y = lane.bounds.y;
            view.width = lane.bounds.width;
            view.height = lane.bounds.height;
            model.set_row_data(index, view);
        }
        return Ok(());
    }

    let lanes: Vec<_> = lanes
        .into_iter()
        .map(|lane| HomeLaneView {
            x: lane.bounds.x,
            y: lane.bounds.y,
            width: lane.bounds.width,
            height: lane.bounds.height,
            cards: ModelRc::new(VecModel::from(
                lane.cards.into_iter().map(home_card).collect::<Vec<_>>(),
            )),
        })
        .collect();
    ui.set_mobile_home_layout(HomeLayout {
        ready: true,
        lanes: ModelRc::new(VecModel::from(lanes)),
    });
    Ok(())
}

fn home_card(card: home_adaptive::Card) -> HomeCard {
    use home_adaptive::Card;
    match card {
        Card::Current => HomeCard::Current,
        Card::UnlockDetection => HomeCard::UnlockDetection,
        Card::TrafficChart => HomeCard::TrafficChart,
        Card::TrafficComposition => HomeCard::TrafficComposition,
        Card::RuleHits => HomeCard::RuleHits,
        Card::HostTrafficTop => HomeCard::HostTrafficTop,
    }
}
