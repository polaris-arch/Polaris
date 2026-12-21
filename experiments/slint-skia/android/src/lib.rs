#[cfg(any(target_os = "android", test))]
mod geometry;

#[cfg(any(target_os = "android", test))]
mod wake;

#[cfg(target_os = "android")]
mod android {
    use super::geometry::{Layout, decode};
    use super::wake::{Wake, WakeSlot};
    use jni::{
        JavaVM,
        errors::Result as JniResult,
        objects::{JIntArray, JObject},
        refs::Global,
        sys,
    };
    use slint::android::android_activity::{MainEvent, PollEvent};
    use slint::{ComponentHandle, Weak};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    static VIEWPORT_WAKE: WakeSlot = WakeSlot::new();

    // The Activity publishes data first, then calls this parameterless signal.
    // The callback never captures a Java object or runs Slint on the Java thread.
    #[unsafe(export_name = "Java_org_polaris_slintfold_FoldProbeActivity_viewportChanged")]
    extern "system" fn viewport_changed(_env: *mut sys::JNIEnv, _class: sys::jclass) {
        VIEWPORT_WAKE.signal();
    }

    slint::include_modules!();

    fn snapshot(app: &slint::android::AndroidApp) -> JniResult<Option<Layout>> {
        // AndroidApp owns the global Activity reference; do not create an
        // owning Global or retain the raw object beyond this call.
        let vm = JavaVM::singleton()
            .unwrap_or_else(|_| unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) });
        let raw_activity = app.activity_as_ptr() as sys::jobject;
        vm.attach_current_thread_for_scope(|env| {
            let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw_activity)? };
            let value = env
                .call_method(&*activity, "readViewport", "()[I", &[])?
                .l()?;
            let data = env.cast_local::<JIntArray>(value)?;
            let count = data.len(env)?;
            // Do not allocate based on a malformed Java object.
            let mut wire = [0_i32; 48];
            if count > wire.len() {
                return Ok(None);
            }
            data.get_region(env, 0, &mut wire[..count])?;
            Ok(decode(&wire[..count]))
        })
    }

    fn populate(
        ui: &FoldProbe,
        app: &slint::android::AndroidApp,
        last: &Cell<Option<(Layout, u32)>>,
    ) {
        let size = ui.window().size();
        let scale = ui.window().scale_factor();
        let current = snapshot(app).ok().flatten().filter(|layout| {
            layout.surface_width as u32 == size.width && layout.surface_height as u32 == size.height
        });
        let Some(layout) = current.filter(|_| scale.is_finite() && scale > 0.0) else {
            if last.replace(None).is_some() {
                ui.set_pane_width(0.0);
                ui.set_pane_height(0.0);
                ui.set_geometry_label("等待 Android 窗口与渲染尺寸同步".into());
            }
            return;
        };
        if last.replace(Some((layout, scale.to_bits()))) == Some((layout, scale.to_bits())) {
            return;
        }
        let Some(pane) = layout.pane else {
            ui.set_pane_width(0.0);
            ui.set_pane_height(0.0);
            ui.set_geometry_label("当前没有可安全绘制的窗格".into());
            return;
        };
        ui.set_pane_left(pane.0 as f32 / scale);
        ui.set_pane_top(pane.1 as f32 / scale);
        ui.set_pane_width(pane.width() as f32 / scale);
        ui.set_pane_height(pane.height() as f32 / scale);
        ui.set_geometry_label(
            format!(
                "{}×{} dp · {} 个窗口特征",
                (pane.width() as f32 / scale).round(),
                (pane.height() as f32 / scale).round(),
                layout.features,
            )
            .into(),
        );
    }

    #[unsafe(no_mangle)]
    fn android_main(app: slint::android::AndroidApp) {
        let view = Rc::new(RefCell::<Option<Weak<FoldProbe>>>::new(None));
        let dirty = Arc::new(AtomicBool::new(true));
        let waker = app.create_waker();
        let wake: Arc<Wake> = Arc::new({
            let dirty = dirty.clone();
            move || {
                if !dirty.swap(true, Ordering::AcqRel) {
                    waker.wake();
                }
            }
        });

        slint::android::init_with_event_listener(app.clone(), {
            let view = view.clone();
            let last = Cell::new(None);
            move |event| {
                // Slint first processes the actual native surface event. Retry
                // then even if the Java snapshot itself has not changed.
                let surface_event = matches!(
                    event,
                    PollEvent::Main(
                        MainEvent::InitWindow { .. }
                            | MainEvent::WindowResized { .. }
                            | MainEvent::ContentRectChanged { .. }
                            | MainEvent::ConfigChanged { .. }
                            | MainEvent::InsetsChanged { .. }
                            | MainEvent::Resume { .. }
                    )
                );
                if (dirty.swap(false, Ordering::AcqRel) || surface_event)
                    && let Some(ui) = view.borrow().as_ref().and_then(Weak::upgrade)
                {
                    populate(&ui, &app, &last);
                }
            }
        })
        .expect("start Slint NativeActivity/Skia");

        let ui = FoldProbe::new().expect("create fold probe");
        *view.borrow_mut() = Some(ui.as_weak());
        // The registry is weak; a retired Activity cannot keep a window or a
        // render loop alive. A stale notification can only wake the latest UI;
        // the JNI getter always reads that UI's current Activity.
        VIEWPORT_WAKE.bind(&wake);
        ui.run().expect("run isolated fold probe");
        drop(wake);
    }
}
