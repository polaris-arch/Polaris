use crate::label::{decode_label, MAX_LABEL_BYTES};
use crate::viewport::{FrameOutcome, ViewportEpoch};
use i_slint_core::renderer::DrawOutcome;
use i_slint_renderer_skia::{SkiaRenderer, SkiaSharedContext};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, UiKitWindowHandle, WindowHandle,
};
use slint::platform::{
    Platform, PlatformError, PointerEventButton, Renderer, WindowAdapter, WindowEvent,
};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, PhysicalSize, Window};
use std::{
    cell::{Cell, RefCell},
    num::NonZeroUsize,
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
    thread::{self, ThreadId},
};

slint::slint! {
    export component PaneSmoke inherits Window {
        callback native-details();
        in property <string> action-label;
        in property <length> inset-top;
        in property <length> inset-bottom;
        in property <length> inset-left;
        in property <length> inset-right;
        VerticalLayout {
            padding-top: root.inset-top; padding-bottom: root.inset-bottom;
            padding-left: root.inset-left; padding-right: root.inset-right;
            Rectangle {
                min-height: 48px;
                Text { text: root.action-label; horizontal-alignment: center; vertical-alignment: center; }
                TouchArea { clicked => { root.native-details(); } }
                accessible-role: button;
                accessible-label: root.action-label;
                accessible-action-default => { root.native-details(); }
            }
        }
    }
}

struct ViewAnchor {
    view: NonZeroUsize,
    owner: ThreadId,
    release: extern "C" fn(usize),
}
impl Drop for ViewAnchor {
    fn drop(&mut self) {
        (self.release)(self.view.get());
    }
}
impl HasWindowHandle for ViewAnchor {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        if self.owner != thread::current().id() {
            return Err(HandleError::Unavailable);
        }
        let ptr = NonNull::new(self.view.get() as *mut std::ffi::c_void)
            .ok_or(HandleError::Unavailable)?;
        // UIKit transferred a retained UIView; the raw borrow cannot outlive it.
        Ok(unsafe { WindowHandle::borrow_raw(UiKitWindowHandle::new(ptr).into()) })
    }
}
impl HasDisplayHandle for ViewAnchor {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::uikit())
    }
}

struct Adapter {
    renderer: SkiaRenderer,
    window: Window,
    view: Arc<ViewAnchor>,
    size: Cell<PhysicalSize>,
}
impl WindowAdapter for Adapter {
    fn window(&self) -> &Window {
        &self.window
    }
    fn size(&self) -> PhysicalSize {
        self.size.get()
    }
    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }
}
struct UIKitPlatform;
thread_local! {
    static NEXT_ADAPTER: RefCell<Option<Rc<Adapter>>> = const { RefCell::new(None) };
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}
impl Platform for UIKitPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        NEXT_ADAPTER
            .with(|slot| slot.borrow_mut().take().map(|a| a as Rc<dyn WindowAdapter>))
            .ok_or_else(|| "UIKit has not supplied a content view".into())
    }
}

pub struct DuoMetalPane {
    adapter: Rc<Adapter>,
    component: PaneSmoke,
    viewport: RefCell<ViewportEpoch>,
}
impl DuoMetalPane {
    /// # Safety
    /// UIKit main thread only. `view` is the +1 retained UIView address and
    /// `release` is main-safe and pairs with that retain.
    pub unsafe fn new(
        view: NonZeroUsize,
        release: extern "C" fn(usize),
        action_label: slint::SharedString,
        on_details: impl Fn() + 'static,
    ) -> Result<Self, PlatformError> {
        let view = Arc::new(ViewAnchor {
            view,
            owner: thread::current().id(),
            release,
        });
        INSTALLED.with(|installed| -> Result<(), PlatformError> {
            if !installed.get() {
                slint::platform::set_platform(Box::new(UIKitPlatform))
                    .map_err(|e| PlatformError::from(e.to_string()))?;
                installed.set(true);
            }
            Ok(())
        })?;
        let adapter: Rc<Adapter> = Rc::new_cyclic(|weak: &std::rc::Weak<Adapter>| Adapter {
            renderer: SkiaRenderer::default_metal(&SkiaSharedContext::default()),
            window: Window::new(weak.clone()),
            view,
            size: Cell::new(PhysicalSize::new(0, 0)),
        });
        NEXT_ADAPTER.with(|slot| slot.borrow_mut().replace(adapter.clone()));
        let made = PaneSmoke::new();
        NEXT_ADAPTER.with(|slot| slot.borrow_mut().take());
        let component = made?;
        component.set_action_label(action_label);
        component.on_native_details(on_details);
        component.show()?;
        Ok(Self {
            adapter,
            component,
            viewport: RefCell::new(ViewportEpoch::default()),
        })
    }

    pub fn geometry(
        &self,
        epoch: u64,
        w: f32,
        h: f32,
        scale: f32,
        insets: [f32; 4],
    ) -> Result<(), PlatformError> {
        if ![w, h, scale].into_iter().all(|v| v.is_finite() && v > 0.0)
            || !insets.into_iter().all(|v| v.is_finite() && v >= 0.0)
        {
            return Err("invalid UIKit geometry".into());
        }
        let physical = PhysicalSize::new((w * scale).round() as u32, (h * scale).round() as u32);
        if physical.width == 0
            || physical.height == 0
            || physical.width > 8192
            || physical.height > 8192
        {
            return Err("UIKit surface size outside proof limits".into());
        }
        if self.viewport.borrow().mounted_epoch().is_some() {
            return Err("retire UIKit epoch before mounting a new one".into());
        }
        if !self.viewport.borrow_mut().begin(epoch) {
            return Err("stale UIKit viewport epoch".into());
        }
        let result = (|| -> Result<(), PlatformError> {
            self.adapter.renderer.set_window_handle(
                self.adapter.view.clone(),
                self.adapter.view.clone(),
                physical,
                None,
                false,
            )?;
            self.adapter.size.set(physical);
            self.adapter
                .window
                .dispatch_event_with_result(WindowEvent::ScaleFactorChanged {
                    scale_factor: scale,
                })?;
            self.adapter
                .window
                .dispatch_event_with_result(WindowEvent::Resized {
                    size: LogicalSize::new(w, h),
                })?;
            self.component.set_inset_top(insets[0]);
            self.component.set_inset_right(insets[1]);
            self.component.set_inset_bottom(insets[2]);
            self.component.set_inset_left(insets[3]);
            self.adapter
                .window
                .dispatch_event(WindowEvent::WindowActiveChanged(true));
            Ok(())
        })();
        if result.is_err() {
            self.adapter.size.set(PhysicalSize::new(0, 0));
            let _ = self.adapter.renderer.suspend();
        } else {
            self.viewport.borrow_mut().mount(epoch);
        }
        result
    }

    pub fn deactivate(&self, epoch: u64) -> Result<(), PlatformError> {
        if self.viewport.borrow_mut().retire(epoch) {
            self.adapter
                .window
                .dispatch_event(WindowEvent::PointerExited);
            self.adapter
                .window
                .dispatch_event(WindowEvent::WindowActiveChanged(false));
            self.adapter.size.set(PhysicalSize::new(0, 0));
            self.adapter.renderer.suspend()?;
        }
        Ok(())
    }

    /// Submitted means Skia requested presentation, not compositor/display confirmation.
    fn frame(&self, epoch: u64) -> FrameOutcome {
        if !self.viewport.borrow().current(epoch) {
            return FrameOutcome::Unavailable;
        }
        slint::platform::update_timers_and_animations();
        let outcome = match self.adapter.renderer.render() {
            Ok(DrawOutcome::Success) => FrameOutcome::Submitted,
            Ok(DrawOutcome::Occluded) => FrameOutcome::Occluded,
            Ok(DrawOutcome::Timeout) => FrameOutcome::Timeout,
            Ok(DrawOutcome::Skipped) => FrameOutcome::Skipped,
            Err(_) => FrameOutcome::Error,
        };
        self.viewport.borrow_mut().record(epoch, outcome)
    }

    /// Primary touch bridge, not a general gesture, text-input or VoiceOver adapter.
    pub fn touch(&self, epoch: u64, phase: u8, x: f32, y: f32) -> Result<(), PlatformError> {
        if !self.viewport.borrow().can_input(epoch) || !x.is_finite() || !y.is_finite() {
            return Err("UIKit pointer has no current submitted frame".into());
        }
        let position = LogicalPosition::new(x, y);
        let event = match phase {
            0 => WindowEvent::PointerPressed {
                position,
                button: PointerEventButton::Left,
            },
            1 => WindowEvent::PointerMoved { position },
            2 => WindowEvent::PointerReleased {
                position,
                button: PointerEventButton::Left,
            },
            3 => WindowEvent::PointerExited,
            _ => return Err("unknown UIKit touch phase".into()),
        };
        self.adapter.window.dispatch_event_with_result(event)?;
        Ok(())
    }
}
impl Drop for DuoMetalPane {
    fn drop(&mut self) {
        let epoch = self.viewport.borrow().mounted_epoch();
        if let Some(epoch) = epoch {
            let _ = self.deactivate(epoch);
        }
        let _ = self.component.hide();
    }
}

mod ffi {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    /// # Safety
    /// Must run on UIKit main, with a retained `view` and a live label buffer
    /// of `len` bytes. A valid nonzero retain is consumed, even after failure.
    #[no_mangle]
    pub unsafe extern "C" fn polaris_duo_create(
        view: usize,
        label: *const u8,
        len: usize,
        context: usize,
        release: extern "C" fn(usize),
        details: extern "C" fn(usize),
    ) -> usize {
        let Some(view) = NonZeroUsize::new(view) else {
            return 0;
        };
        if label.is_null() || len > MAX_LABEL_BYTES {
            release(view.get());
            return 0;
        }
        let bytes = unsafe { std::slice::from_raw_parts(label, len) };
        let Some(label) = decode_label(bytes) else {
            release(view.get());
            return 0;
        };
        catch_unwind(AssertUnwindSafe(|| {
            let pane =
                unsafe { DuoMetalPane::new(view, release, label.into(), move || details(context)) };
            pane.map(|value| Box::into_raw(Box::new(value)) as usize)
                .unwrap_or(0)
        }))
        .unwrap_or(0)
    }

    /// # Safety
    /// Main thread and exact live handle. Do not call while the handle is
    /// borrowed or after destruction. Swift serializes every entry on main.
    unsafe fn with_pane(
        handle: usize,
        f: impl FnOnce(&DuoMetalPane) -> Result<(), PlatformError>,
    ) -> bool {
        let Some(pane) = (unsafe { (handle as *const DuoMetalPane).as_ref() }) else {
            return false;
        };
        catch_unwind(AssertUnwindSafe(|| f(pane).is_ok())).unwrap_or(false)
    }

    #[no_mangle]
    pub unsafe extern "C" fn polaris_duo_geometry(
        handle: usize,
        epoch: u64,
        width: f32,
        height: f32,
        scale: f32,
        top: f32,
        right: f32,
        bottom: f32,
        left: f32,
    ) -> bool {
        unsafe {
            with_pane(handle, |p| {
                p.geometry(epoch, width, height, scale, [top, right, bottom, left])
            })
        }
    }

    #[no_mangle]
    pub unsafe extern "C" fn polaris_duo_frame(handle: usize, epoch: u64) -> u8 {
        let Some(pane) = (unsafe { (handle as *const DuoMetalPane).as_ref() }) else {
            return FrameOutcome::Unavailable as u8;
        };
        catch_unwind(AssertUnwindSafe(|| pane.frame(epoch))).unwrap_or(FrameOutcome::Error) as u8
    }

    #[no_mangle]
    pub unsafe extern "C" fn polaris_duo_touch(
        handle: usize,
        epoch: u64,
        phase: u8,
        x: f32,
        y: f32,
    ) -> bool {
        unsafe { with_pane(handle, |p| p.touch(epoch, phase, x, y)) }
    }

    #[no_mangle]
    pub unsafe extern "C" fn polaris_duo_deactivate(handle: usize, epoch: u64) -> bool {
        unsafe { with_pane(handle, |p| p.deactivate(epoch)) }
    }

    #[no_mangle]
    pub unsafe extern "C" fn polaris_duo_destroy(handle: usize) {
        if handle != 0 {
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
                drop(Box::from_raw(handle as *mut DuoMetalPane));
            }));
        }
    }
}
