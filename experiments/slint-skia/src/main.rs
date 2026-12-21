//! Standalone desktop renderer and window-lifecycle smoke. Does not start or
//! claim to observe a Core, change the system proxy, or run a tray backend.
mod attachment;

use attachment::{Attachment, Lease};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::{cell::Cell, cell::RefCell, rc::Rc, time::Duration};

slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cycle = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--cycle-probe" => true,
        _ => return Err("usage: polaris-slint-skia-probe [--cycle-probe]".into()),
    };
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia".into())
        .select()?;
    let dashboard = Dashboard::new()?;
    dashboard.set_core_status("No Core bound · window lifecycle smoke only".into());
    let requests = Rc::new(RefCell::new(Attachment::<slint::SharedString>::default()));
    let active: Rc<Cell<Option<Lease>>> = Rc::new(Cell::new(None));
    active.set(requests.borrow_mut().attach().ok());
    let state_close = requests.clone();
    let lease_close = active.clone();
    dashboard.window().on_close_requested(move || {
        if let Some(lease) = lease_close.take() {
            assert!(state_close.borrow_mut().detach(lease));
        }
        CloseRequestResponse::HideWindow
    });

    if !cycle {
        return Ok(dashboard.run()?);
    }

    let weak = dashboard.as_weak();
    let stage = Cell::new(0);
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(350), move || {
        let Some(window) = weak.upgrade() else { return };
        match stage.get() {
            0 => {
                if let Some(old) = active.take() {
                    assert!(requests.borrow_mut().detach(old));
                }
                window.hide().expect("hide desktop window");
            }
            1 => {
                let fresh = requests
                    .borrow_mut()
                    .attach()
                    .expect("reattach only one window");
                active.set(Some(fresh));
                requests
                    .borrow_mut()
                    .publish(fresh, "Reattached · no Core bound".into());
                window
                    .set_core_status(requests.borrow_mut().take_latest(fresh).unwrap_or_default());
                window.show().expect("show the original UI");
            }
            _ => {
                let _ = slint::quit_event_loop();
            }
        }
        stage.set(stage.get() + 1);
    });
    dashboard.show()?;
    slint::run_event_loop_until_quit()?;
    Ok(())
}
