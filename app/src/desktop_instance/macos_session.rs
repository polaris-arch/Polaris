//! Extend the live Winit AppKit delegate with the product's process events.

mod edit_menu;

use std::{cell::RefCell, ffi::CString, marker::PhantomData, rc::Rc, sync::Arc, time::Duration};

use dispatch2::DispatchQueue;
use objc2::{
    ffi,
    rc::Retained,
    runtime::{AnyObject, Bool, Imp, Sel},
    sel, Encode, MainThreadMarker,
};
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSApplication, NSApplicationActivationPolicy,
    NSApplicationTerminateReply, NSEventModifierFlags, NSMenu, NSMenuItem,
};
use objc2_foundation::NSString;

use crate::{exit_lifecycle::ExitKind, i18n, slint_host::desktop::Product};

struct Session {
    product: Product,
    terminating: bool,
    menu: MenuLabels,
}

struct MenuLabels {
    language: i18n::Lang,
    quit: Retained<NSMenuItem>,
    file_item: Retained<NSMenuItem>,
    file: Retained<NSMenu>,
    close: Retained<NSMenuItem>,
    edit_item: Retained<NSMenuItem>,
    edit: Retained<NSMenu>,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

#[must_use]
pub(crate) struct NativeSession {
    _main_thread: PhantomData<Rc<()>>,
    menu_refresh: slint::Timer,
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        self.menu_refresh.stop();
        SESSION.with(|session| session.borrow_mut().take());
    }
}

pub(crate) fn install_session(product: &Product) -> Result<NativeSession, String> {
    let main = MainThreadMarker::new().ok_or("AppKit session setup must run on the main thread")?;
    let app = NSApplication::sharedApplication(main);
    let delegate = app
        .delegate()
        .ok_or("Winit AppKit delegate is not installed")?;
    let delegate_object: &AnyObject = (*delegate).as_ref();
    let class = delegate_object.class();
    let reopen = sel!(applicationShouldHandleReopen:hasVisibleWindows:);
    let terminate = sel!(applicationShouldTerminate:);
    let edit = sel!(polarisPerformEditAction:);
    if [reopen, terminate, edit]
        .into_iter()
        .any(|selector| class.instance_method(selector).is_some())
    {
        return Err("AppKit session hooks already have a delegate implementation".into());
    }

    let reopen_types = CString::new(format!("{}@:@{}", Bool::ENCODING, Bool::ENCODING))
        .expect("valid Objective-C encoding");
    let terminate_types = CString::new(format!("{}@:@", NSApplicationTerminateReply::ENCODING))
        .expect("valid Objective-C encoding");
    // SAFETY: The methods are absent from this process's real delegate class.
    // Each C ABI signature matches its AppKit selector and encoding. Install
    // on the main thread before launching the event loop. The delegate object
    // remains unchanged so Winit keeps its initialization and termination events.
    let added = unsafe {
        let class = std::ptr::from_ref(class).cast_mut();
        ffi::class_addMethod(
            class,
            reopen,
            std::mem::transmute::<
                unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSApplication, Bool) -> Bool,
                Imp,
            >(should_reopen),
            reopen_types.as_ptr(),
        )
        .as_bool()
            && ffi::class_addMethod(
                class,
                terminate,
                std::mem::transmute::<
                    unsafe extern "C-unwind" fn(
                        &AnyObject,
                        Sel,
                        &NSApplication,
                    ) -> NSApplicationTerminateReply,
                    Imp,
                >(should_terminate),
                terminate_types.as_ptr(),
            )
            .as_bool()
            && ffi::class_addMethod(
                class,
                edit,
                std::mem::transmute::<
                    unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSMenuItem),
                    Imp,
                >(edit_menu::perform),
                c"v@:@".as_ptr(),
            )
            .as_bool()
    };
    if !added {
        return Err("cannot register the AppKit session hooks".into());
    }
    let menu = install_menu(
        main,
        &app,
        delegate_object,
        i18n::runtime_lang(Some(&product.runtime)),
    );
    SESSION.with(|session| {
        *session.borrow_mut() = Some(Session {
            product: product.clone(),
            terminating: false,
            menu,
        });
    });
    let session = NativeSession {
        _main_thread: PhantomData,
        menu_refresh: slint::Timer::default(),
    };
    // Refresh AppKit's optional selector registration on the same delegate.
    app.setDelegate(None);
    app.setDelegate(Some(&delegate));
    // Preferences can change while the main window is parked or absent.
    let runtime = Arc::downgrade(&product.runtime);
    session.menu_refresh.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(1),
        move || {
            if let Some(runtime) = runtime.upgrade() {
                refresh_menu_labels(i18n::runtime_lang(Some(&runtime)));
            }
        },
    );
    Ok(session)
}

pub(crate) fn set_dock_visible(visible: bool) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    let policy = if visible {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    };
    if app.activationPolicy() != policy && !app.setActivationPolicy(policy) {
        log::warn!("AppKit could not change Polaris Dock visibility");
    }
}

pub(crate) fn refresh_menu_labels(language: i18n::Lang) {
    SESSION.with(|session| {
        if let Some(owner) = session.borrow_mut().as_mut() {
            owner.menu.refresh(language);
        }
    });
}

impl MenuLabels {
    fn refresh(&mut self, language: i18n::Lang) {
        use crate::i18n::key;
        if self.language == language {
            return;
        }
        self.language = language;
        let label = |key| NSString::from_str(&i18n::t(language, key));
        let file = label(key::NATIVE_FILE_MENU_TITLE);
        let edit = label(key::NATIVE_EDIT_MENU_TITLE);
        self.file_item.setTitle(&file);
        self.file.setTitle(&file);
        self.edit_item.setTitle(&edit);
        self.edit.setTitle(&edit);
        self.close.setTitle(&label(key::NATIVE_CLOSE_WINDOW));
        self.quit.setTitle(&label(key::TRAY_QUIT));
    }
}

fn install_menu(
    main: MainThreadMarker,
    app: &NSApplication,
    delegate: &AnyObject,
    lang: i18n::Lang,
) -> MenuLabels {
    use crate::i18n::key;
    let menu = NSMenu::new(main);
    let label = |key| NSString::from_str(&i18n::t(lang, key));
    let system_language = i18n::mac_system_lang();
    let system_label = |key| NSString::from_str(&i18n::t(system_language, key));
    let app_title = NSString::from_str("Polaris");
    let app_item = NSMenuItem::new(main);
    app_item.setTitle(&app_title);
    let app_menu = NSMenu::initWithTitle(main.alloc(), &app_title);
    let action = |title_key, selector, shortcut| {
        standard_action(main, &system_label(title_key), selector, shortcut, false)
    };
    app_menu.addItem(&action(
        key::NATIVE_APP_MENU_ABOUT,
        sel!(orderFrontStandardAboutPanel:),
        "",
    ));
    app_menu.addItem(&NSMenuItem::separatorItem(main));

    let services_title = system_label(key::NATIVE_APP_MENU_SERVICES);
    let services_item = NSMenuItem::new(main);
    services_item.setTitle(&services_title);
    let services = NSMenu::initWithTitle(main.alloc(), &services_title);
    services_item.setSubmenu(Some(&services));
    app_menu.addItem(&services_item);
    app_menu.addItem(&NSMenuItem::separatorItem(main));

    app_menu.addItem(&action(key::NATIVE_APP_MENU_HIDE, sel!(hide:), "h"));
    let hide_others = action(
        key::NATIVE_APP_MENU_HIDE_OTHERS,
        sel!(hideOtherApplications:),
        "h",
    );
    hide_others
        .setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
    app_menu.addItem(&hide_others);
    app_menu.addItem(&action(
        key::NATIVE_APP_MENU_SHOW_ALL,
        sel!(unhideAllApplications:),
        "",
    ));
    app_menu.addItem(&NSMenuItem::separatorItem(main));

    let quit = standard_action(main, &label(key::TRAY_QUIT), sel!(terminate:), "q", false);
    app_menu.addItem(&quit);
    app_item.setSubmenu(Some(&app_menu));
    menu.addItem(&app_item);

    let file_item = NSMenuItem::new(main);
    let file_title = label(key::NATIVE_FILE_MENU_TITLE);
    file_item.setTitle(&file_title);
    let file = NSMenu::initWithTitle(main.alloc(), &file_title);
    let close = standard_action(
        main,
        &label(key::NATIVE_CLOSE_WINDOW),
        sel!(performClose:),
        "w",
        false,
    );
    file.addItem(&close);
    file_item.setSubmenu(Some(&file));
    menu.addItem(&file_item);

    let edit_item = NSMenuItem::new(main);
    let edit_title = label(key::NATIVE_EDIT_MENU_TITLE);
    edit_item.setTitle(&edit_title);
    let edit = NSMenu::initWithTitle(main.alloc(), &edit_title);
    for (tag, action) in edit_menu::actions().iter().enumerate() {
        if tag == 2 {
            edit.addItem(&NSMenuItem::separatorItem(main));
        }
        let item = standard_action(
            main,
            &system_label(action.title),
            sel!(polarisPerformEditAction:),
            action.key,
            action.shift,
        );
        item.setTag(tag as isize);
        // SAFETY: The installed delegate implements this action with an
        // NSMenuItem sender. Winit keeps the delegate alive for the event loop.
        unsafe { item.setTarget(Some(delegate)) };
        edit.addItem(&item);
    }
    edit_item.setSubmenu(Some(&edit));
    menu.addItem(&edit_item);

    // AppKit populates Services and keeps the process menu across window changes.
    app.setServicesMenu(Some(&services));
    app.setMainMenu(Some(&menu));
    MenuLabels {
        language: lang,
        quit,
        file_item,
        file,
        close,
        edit_item,
        edit,
    }
}

fn standard_action(
    main: MainThreadMarker,
    title: &NSString,
    selector: Sel,
    key: &str,
    shift: bool,
) -> Retained<NSMenuItem> {
    // With a nil target, standard actions follow AppKit's responder chain.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            main.alloc(),
            title,
            Some(selector),
            &NSString::from_str(key),
        )
    };
    if shift {
        item.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
        );
    }
    item
}

unsafe extern "C-unwind" fn should_reopen(
    _: &AnyObject,
    _: Sel,
    _: &NSApplication,
    visible: Bool,
) -> Bool {
    SESSION.with(|session| {
        if session
            .borrow()
            .as_ref()
            .is_some_and(|owner| owner.product.recall_window())
        {
            Bool::NO
        } else {
            visible
        }
    })
}

unsafe extern "C-unwind" fn should_terminate(
    _: &AnyObject,
    _: Sel,
    _: &NSApplication,
) -> NSApplicationTerminateReply {
    use NSApplicationTerminateReply as Reply;

    SESSION.with(|session| {
        let mut session = session.borrow_mut();
        let Some(owner) = session.as_mut() else {
            return Reply::TerminateCancel;
        };
        if owner.product.cleanup.is_finished() {
            return Reply::TerminateNow;
        }
        if !owner.terminating {
            owner.terminating = true;
            let product = owner.product.clone();
            owner.product.executor.spawn(async move {
                let result = product.exit(ExitKind::Quit).await;
                // AppKit can wait in its own modal run-loop mode while
                // termination is deferred. Reply on the Cocoa main queue.
                DispatchQueue::main().exec_async(move || finish_termination(result));
            });
        }
        Reply::TerminateLater
    })
}

fn finish_termination(result: Result<(), String>) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let product = SESSION.with(|session| {
        let mut session = session.borrow_mut();
        let owner = session.as_mut()?;
        owner.terminating = false;
        Some(owner.product.clone())
    });
    let Some(product) = product else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    app.replyToApplicationShouldTerminate(result.is_ok() || product.cleanup.is_finished());
    if let Err(error) = result {
        if !product.cleanup.is_finished() {
            log::error!("AppKit termination blocked: {error}");
            product.recall_window();
            let alert = NSAlert::new(main);
            alert.setAlertStyle(NSAlertStyle::Warning);
            alert.setMessageText(&NSString::from_str(&i18n::t(
                i18n::runtime_lang(Some(&product.runtime)),
                i18n::key::NATIVE_EXIT_BLOCKED,
            )));
            alert.runModal();
        }
    }
}
