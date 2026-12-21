//! Presentation-only proof. No profile, backend, transaction or simulated receipts.
#[cfg(test)]
mod tests {
    use i_slint_backend_testing::ElementHandle;
    use slint::{platform::WindowEvent, ComponentHandle, LogicalPosition, PhysicalSize};

    slint::include_modules!();

    fn fixture(w: u32, h: u32, sidebar: f32, right: bool) -> PendingLayoutProbe {
        i_slint_backend_testing::init_no_event_loop();
        let app = PendingLayoutProbe::new().unwrap();
        app.set_sidebar_width(sidebar);
        app.set_side_on_right(right);
        app.window().set_size(PhysicalSize::new(w, h));
        app.show().unwrap();
        app
    }

    fn item(app: &PendingLayoutProbe, id: &str) -> Option<ElementHandle> {
        match id {
            "card" => ElementHandle::find_by_accessible_label(app, "Body card").next(),
            "slot" => ElementHandle::find_by_accessible_label(app, "Dock surface").next(),
            _ => {
                ElementHandle::find_by_element_id(app, &format!("PendingLayoutProbe::{id}")).next()
            }
        }
    }

    fn rect(app: &PendingLayoutProbe, id: &str) -> (f32, f32, f32, f32) {
        let item = item(app, id).unwrap_or_else(|| panic!("missing {id}"));
        let p = item.absolute_position();
        let s = item.size();
        (p.x, p.y, s.width, s.height)
    }

    #[test]
    fn real_card_and_dock_edges_match_at_desktop_widths_and_sidebar_placements() {
        let app = fixture(720, 378, 80.0, false);
        for (w, h, side, right) in [
            (720, 378, 80.0, false),
            (980, 540, 160.0, false),
            (1360, 700, 218.0, true),
            (1680, 900, 0.0, false),
        ] {
            app.set_sidebar_width(side);
            app.set_side_on_right(right);
            app.window().set_size(PhysicalSize::new(w, h));
            app.set_attach_slot(true);
            let (card_x, _, card_w, _) = rect(&app, "card");
            let (slot_x, slot_y, slot_w, slot_h) = rect(&app, "slot");
            let (_, status_y, _, _) = rect(&app, "status");
            assert_eq!((card_x, card_x + card_w), (slot_x, slot_x + slot_w));
            assert_eq!(card_x, if right { 24.0 } else { side + 24.0 });
            assert_eq!(card_w, w as f32 - side - 48.0);
            assert_eq!(slot_h, 36.0);
            assert_eq!(slot_y + slot_h + 8.0, status_y);
        }
    }

    #[test]
    fn unmounted_slot_has_no_item_or_layout_cost_after_mount_cycle() {
        let app = fixture(720, 378, 80.0, false);
        let (_, body_y, _, empty_height) = rect(&app, "body");
        let (_, status_y, _, _) = rect(&app, "status");
        assert_eq!(body_y + empty_height, status_y);
        assert!(item(&app, "slot").is_none());
        app.set_attach_slot(true);
        assert_eq!(rect(&app, "body").3, empty_height - 44.0);
        assert_eq!(rect(&app, "status").1, status_y);
        app.set_attach_slot(false);
        assert!(item(&app, "slot").is_none());
        assert_eq!(rect(&app, "body").3, empty_height);
    }

    #[test]
    fn native_headless_scroll_moves_content_but_not_dock_or_status() {
        let app = fixture(720, 340, 80.0, true);
        app.set_attach_slot(true);
        let scroll_offset = app.get_scroll_offset();
        let slot = rect(&app, "slot");
        let status = rect(&app, "status");
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(250.0, 140.0),
            delta_x: 0.0,
            delta_y: -180.0,
        });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(250));
        assert!(
            app.get_scroll_offset() < scroll_offset,
            "scroll did not move content"
        );
        assert_eq!(rect(&app, "slot"), slot);
        assert_eq!(rect(&app, "status"), status);
    }

    #[test]
    fn solid_slot_has_the_real_body_card_radius_and_border_in_both_palettes() {
        i_slint_backend_testing::init_no_event_loop();
        let app = PendingSurfaceProbe::new().unwrap();
        let desktop_css = include_str!("../../../../ui/src/styles/components.css");
        let desktop_tokens = include_str!("../../../../ui/src/styles/tokens.css");
        let card_rules = desktop_css
            .split_once(".card{")
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0;
        assert!(card_rules.contains("border-radius:var(--r)"));
        let desktop_radius: f32 = desktop_tokens
            .lines()
            .filter_map(|line| line.trim().strip_prefix("--r:"))
            .find_map(|value| value.trim().strip_suffix("px;")?.parse().ok())
            .expect("desktop card radius token");
        for dark in [false, true] {
            app.set_dark(dark);
            let fill = app.get_pending_fill();
            assert_eq!(fill, slint::Brush::SolidColor(app.get_palette_fill()));
            assert_eq!(fill.color().alpha(), 255);
            assert_eq!(app.get_card_radius(), desktop_radius);
            assert_eq!(app.get_pending_radius(), app.get_card_radius());
            assert_eq!(app.get_pending_border_width(), 1.0);
        }
    }
}
