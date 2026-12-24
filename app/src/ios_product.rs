//! UIApplicationDelegate starts one host. Scenes and Quick Controls borrow it;
//! replacing or hiding a scene never starts a second runtime or VPN.
use crate::{
    ios_startup_profile,
    runtime::{self, proxy::ColdIosMeasurement, AppRuntime},
    slint_host::{self, services::Services},
};
use std::{
    ffi::{c_char, CStr},
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::watch;

pub(crate) struct Product {
    pub(crate) runtime: Arc<AppRuntime>,
    pub(crate) executor: &'static Runtime,
    pub(crate) services: Services,
    foreground: watch::Sender<bool>,
}

static PRODUCT: OnceLock<Result<Product, String>> = OnceLock::new();

pub(crate) fn current() -> Option<&'static Product> {
    PRODUCT.get()?.as_ref().ok()
}

// An AppIntent may reach us just before didFinishLaunching. It can wait on
// this executor, but only UIApplicationDelegate can publish the product.
fn executor() -> Result<&'static Runtime, &'static str> {
    static EXECUTOR: OnceLock<Result<Runtime, String>> = OnceLock::new();
    EXECUTOR
        .get_or_init(|| Runtime::new().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(String::as_str)
}

pub(crate) fn executor_handle() -> Option<&'static Handle> {
    executor().ok().map(Runtime::handle)
}

impl Product {
    fn launch(sandbox: Option<PathBuf>) -> Result<Self, String> {
        polaris_ios_services::initialize_native_services()?;
        let root = ios_startup_profile::resolve(
            || sandbox.ok_or("application support directory unavailable"),
            polaris_ios_services::shared_directory,
            |error| eprintln!("iOS sandbox: {error}"),
            |error| eprintln!("iOS shared container unavailable: {error}"),
        );
        slint_host::prepare_profile(&root).map_err(|error| error.to_string())?;
        let executor = executor()?;
        let runtime = Arc::new(AppRuntime::new(root)?);
        slint_host::initialize(&runtime, executor.handle())?;
        let services = Services::start_mobile(&runtime, executor.handle())?;
        let proxy = Arc::downgrade(&runtime.proxy);
        polaris_ios_services::start_status_observation(executor.handle().clone(), move || {
            if let Some(proxy) = proxy.upgrade() {
                proxy.spawn_ios_api_recovery();
            }
        })?;
        Ok(Self {
            runtime,
            executor,
            services,
            foreground: watch::Sender::new(false),
        })
    }

    pub(crate) fn set_foreground(&self, active: bool) {
        self.foreground.send_replace(active);
    }

    pub(crate) fn resume_due_resources(&self) {
        self.runtime.rule_resource_scheduler.on_resume_native();
    }

    pub(crate) fn start_observed_ios_probes(&self, proof: Arc<ColdIosMeasurement>) {
        self.services
            .start_observed_ios_probes(&self.runtime, proof);
    }
}

/// # Safety
/// The UIKit delegate passes its own sandbox base as a temporary NUL-terminated
/// string or null. The argument is copied before returning to Swift.
#[allow(unsafe_code)]
#[no_mangle]
unsafe extern "C" fn polaris_ios_start(sandbox: *const c_char) -> bool {
    // UIKit calls this on the main thread. A subsequent delegate callback
    // must not replay Quick Controls or schedule startup work again.
    if let Some(previous) = PRODUCT.get() {
        return previous.is_ok();
    }
    let result = PRODUCT.get_or_init(|| {
        // SAFETY: didFinishLaunching passes this pointer inside withCString.
        let sandbox = if sandbox.is_null() {
            None
        } else {
            unsafe { CStr::from_ptr(sandbox) }
                .to_str()
                .ok()
                .map(PathBuf::from)
        };
        Product::launch(sandbox)
    });
    match result {
        Ok(product) => {
            runtime::proxy::quick_controls_ready(product);
            product
                .services
                .start_mobile_jobs(&product.runtime, product.foreground.subscribe());
            true
        }
        Err(error) => {
            log::error!("iOS startup failed: {error}");
            false
        }
    }
}
