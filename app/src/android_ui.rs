//! Android's installed Slint window and system transport. The process, not
//! this Activity or its renderer, owns the published application runtime.

mod accessibility;
mod reply;
#[path = "slint_ios/accessibility.rs"]
mod slint_accessibility;
mod viewport;

pub(crate) use reply::CommandError;

use std::{
    cell::{Cell, RefCell},
    fs::File,
    io,
    os::fd::FromRawFd as _,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use jni::{
    jni_sig, jni_str,
    objects::{JClass, JIntArray, JObject, JString},
    refs::Global,
    sys, EnvUnowned, JavaVM,
};
use polaris_application_ui::mobile_chrome::{
    bottom_dock, chrome_backing, content_fades, BackdropEvidence, BackingOwner, DockEdge, Rect,
    Transparency, VerticalUnderlays, NAVIGATION_MARGIN,
};
use polaris_slint_desktop_surface::{
    pages::{self, MobileHomeGeometry},
    AppearanceTheme, ApplicationViewport, ChromeBox, Dashboard, MobileNavigation,
};
use slint::{
    android::{
        android_activity::{MainEvent, PollEvent},
        AndroidApp,
    },
    ComponentHandle, RenderingState, Weak,
};

use tokio::{
    runtime::{Handle, Runtime},
    sync::Notify,
};

use crate::{
    android_product_init::{self, AndroidStartupProfile, MeasurementLifecycle},
    commands::{
        config,
        picked_file::{AndroidPickedDocument, FilePath},
        privacy_auth,
    },
    runtime::AppRuntime,
};

#[path = "android_ui/settings.rs"]
mod settings;

struct Product {
    runtime: Arc<AppRuntime>,
    exit: crate::exit_lifecycle::ExitCleanupState,
    services: crate::slint_host::services::Services,
    backup_on_recreation: Mutex<Option<(String, crate::slint_host::BackupView)>>,
}

static PRODUCT: OnceLock<Product> = OnceLock::new();
static EXECUTOR: OnceLock<Runtime> = OnceLock::new();
static STARTING: Mutex<()> = Mutex::new(());
static HOST: Mutex<HostSlot> = Mutex::new(HostSlot {
    active: None,
    replacing: false,
});
static VPN_START_WINDOW_CHANGED: Notify = Notify::const_new();
static ACTIVITY_CLASS: OnceLock<Global<JClass<'static>>> = OnceLock::new();

struct HostSlot {
    active: Option<Arc<Host>>,
    replacing: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaildropNotification {
    receipt: String,
    endpoint_tag: String,
    run_id: String,
    birth_nonce: String,
}

struct Host {
    activity: Global<JObject<'static>>,
    system_language: Mutex<Option<crate::i18n::Lang>>,
    wake: Box<dyn Fn() + Send + Sync>,
    dirty: AtomicBool,
    taildrop_waiting: AtomicBool,
    back_ticket: AtomicI64,
    accessibility_revision: AtomicI64,
    accessibility_actions: Mutex<Vec<accessibility::Request>>,
}

impl Host {
    fn new(app: &AndroidApp) -> jni::errors::Result<Self> {
        let vm = JavaVM::singleton()
            .unwrap_or_else(|_| unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) });
        let raw = app.activity_as_ptr() as sys::jobject;
        let activity = vm.attach_current_thread_for_scope(|env| {
            // NativeActivity owns the original handle. Retain a distinct
            // reference for in-flight system calls to this exact Activity.
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            if ACTIVITY_CLASS.get().is_none() {
                let class = env.get_object_class(&*activity)?;
                let _ = ACTIVITY_CLASS.set(env.new_global_ref(&class)?);
            }
            env.new_global_ref(&*activity)
        })?;
        let waker = app.create_waker();
        Ok(Self {
            activity,
            system_language: Mutex::default(),
            wake: Box::new(move || waker.wake()),
            dirty: AtomicBool::new(true),
            taildrop_waiting: AtomicBool::new(false),
            back_ticket: AtomicI64::new(0),
            accessibility_revision: AtomicI64::new(0),
            accessibility_actions: Mutex::default(),
        })
    }

    fn signal(&self) {
        if !self.dirty.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }

    fn config_base(&self) -> jni::errors::Result<PathBuf> {
        self.read_string(jni_str!("appConfigBase"))
            .map(PathBuf::from)
    }

    fn read_string(&self, name: &jni::strings::JNIStr) -> jni::errors::Result<String> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let value = env
                .call_method(&*self.activity, name, jni_sig!("()Ljava/lang/String;"), &[])?
                .l()?;
            env.cast_local::<JString>(value)?.try_to_string(env)
        })
    }

    // Android's process locale exposes only one language. Query the current
    // Activity on creation or configuration changes, never on every UI tick.
    fn refresh_language(&self) -> bool {
        let Ok(tags) = self.read_string(jni_str!("resourceLanguageTags")) else {
            return false;
        };
        let lang = crate::i18n::UiLanguageChoice::default().resolve(tags.split(','));
        self.system_language.lock().unwrap().replace(lang) != Some(lang)
    }

    fn report_startup_failure(&self) -> jni::errors::Result<()> {
        use crate::i18n::{key, runtime_lang, t};
        let message = t(
            runtime_lang(published_runtime()),
            key::NATIVE_INTERFACE_FAILED,
        );
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let text = env.new_string(message)?;
            env.call_method(
                &*self.activity,
                jni_str!("reportStartupFailure"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[(&text).into()],
            )?;
            Ok(())
        })
    }

    fn backup_result_session(&self, departing: bool) -> jni::errors::Result<Option<String>> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let value = env
                .call_method(
                    &*self.activity,
                    jni_str!("backupResultSession"),
                    jni_sig!("(Z)Ljava/lang/String;"),
                    &[departing.into()],
                )?
                .l()?;
            if env.is_same_object(&value, JObject::null())? {
                return Ok(None);
            }
            Ok(Some(env.cast_local::<JString>(value)?.try_to_string(env)?))
        })
    }

    fn snapshot(&self, physical: (u32, u32)) -> jni::errors::Result<Option<viewport::Viewport>> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let value = env
                .call_method(
                    &*self.activity,
                    jni_str!("readViewport"),
                    jni_sig!("()[I"),
                    &[],
                )?
                .l()?;
            let data = env.cast_local::<JIntArray>(value)?;
            let count = data.len(env)?;
            let mut wire = [0_i32; viewport::MAX_WORDS];
            if count > wire.len() {
                return Ok(None);
            }
            data.get_region(env, 0, &mut wire[..count])?;
            Ok(viewport::Viewport::read(&wire[..count], physical))
        })
    }

    fn privacy_ticket(&self) -> jni::errors::Result<i64> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("privacyTicket"),
                jni_sig!("()J"),
                &[],
            )?
            .j()
        })
    }

    fn drawing_buffer_resizing(&self, (width, height): (u32, u32)) -> jni::errors::Result<bool> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("drawingBufferResizing"),
                jni_sig!("(II)Z"),
                &[(width as i32).into(), (height as i32).into()],
            )?
            .z()
        })
    }

    fn frame_presented(&self, frame: PreparedFrame) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("onRenderedFrame"),
                jni_sig!("(JIZZZZ)V"),
                &[
                    frame.ticket.into(),
                    frame.viewport_revision.into(),
                    frame.secured.into(),
                    frame.dark.into(),
                    frame.locked.into(),
                    frame.follow_system.into(),
                ],
            )?;
            Ok(())
        })
    }

    fn background_from_root(&self, ticket: i64) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("backgroundFromRoot"),
                jni_sig!("(J)V"),
                &[ticket.into()],
            )?;
            Ok(())
        })
    }

    fn take_quick_connect(&self) -> jni::errors::Result<bool> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("takeQuickConnect"),
                jni_sig!("()Z"),
                &[],
            )?
            .z()
        })
    }

    fn pending_taildrop_notification(&self) -> jni::errors::Result<Option<TaildropNotification>> {
        let payload = JavaVM::singleton()?.attach_current_thread_for_scope(
            |env| -> jni::errors::Result<Option<String>> {
                let value = env
                    .call_method(
                        &*self.activity,
                        jni_str!("pendingTaildropNotification"),
                        jni_sig!("()Ljava/lang/String;"),
                        &[],
                    )?
                    .l()?;
                if value.is_null() {
                    Ok(None)
                } else {
                    Ok(Some(env.cast_local::<JString>(value)?.try_to_string(env)?))
                }
            },
        )?;
        Ok(payload
            .as_deref()
            .and_then(|value| serde_json::from_str(value).ok()))
    }

    fn complete_taildrop_notification(&self, receipt: &str) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let receipt = env.new_string(receipt)?;
            env.call_method(
                &*self.activity,
                jni_str!("completeTaildropNotification"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[(&receipt).into()],
            )?;
            Ok(())
        })
    }

    fn settings_ready(&self) -> jni::errors::Result<bool> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("settingsReady"),
                jni_sig!("()Z"),
                &[],
            )?
            .z()
        })
    }

    fn vpn_start_ready(&self) -> jni::errors::Result<bool> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("vpnStartReady"),
                jni_sig!("()Z"),
                &[],
            )?
            .z()
        })
    }

    fn changing_configurations(&self) -> bool {
        JavaVM::singleton()
            .and_then(|vm| {
                vm.attach_current_thread_for_scope(|env| {
                    env.call_method(
                        &*self.activity,
                        jni_str!("isChangingConfigurations"),
                        jni_sig!("()Z"),
                        &[],
                    )?
                    .z()
                })
            })
            .unwrap_or(false)
    }

    fn local_network_warning(&self) -> jni::errors::Result<bool> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("localNetworkWarning"),
                jni_sig!("()Z"),
                &[],
            )?
            .z()
        })
    }

    fn update_local_network_warning(&self, dismiss: bool) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let method = if dismiss {
                jni_str!("dismissLocalNetworkWarning")
            } else {
                jni_str!("openLocalNetworkSettings")
            };
            env.call_method(&*self.activity, method, jni_sig!("()V"), &[])?;
            Ok(())
        })
    }

    fn open_backup_descriptor(&self, uri: &str, write: bool) -> jni::errors::Result<i32> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let uri = env.new_string(uri)?;
            env.call_method(
                &*self.activity,
                jni_str!("openBackupDescriptor"),
                jni_sig!("(Ljava/lang/String;Z)I"),
                &[(&uri).into(), write.into()],
            )?
            .i()
        })
    }

    fn dispatch_backup_picker(
        &self,
        id: i32,
        default_name: Option<&str>,
    ) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let name = default_name.map(|name| env.new_string(name)).transpose()?;
            let null = JObject::null();
            let arg: &JObject<'_> = name.as_ref().map_or(&null, |name| name.as_ref());
            env.call_method(
                &*self.activity,
                jni_str!("dispatchBackupPicker"),
                jni_sig!("(ILjava/lang/String;)V"),
                &[id.into(), arg.into()],
            )?;
            Ok(())
        })
    }

    fn dispatch_taildrop_picker(&self, id: i32, max_files: i32) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("dispatchTaildropPicker"),
                jni_sig!("(II)V"),
                &[id.into(), max_files.into()],
            )?;
            Ok(())
        })
    }

    fn dispatch_vpn_settings(&self, id: i32) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            env.call_method(
                &*self.activity,
                jni_str!("dispatchVpnSettings"),
                jni_sig!("(I)V"),
                &[id.into()],
            )?;
            Ok(())
        })
    }

    fn dispatch_browser_url(&self, id: i32, url: &str) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let url = env.new_string(url)?;
            env.call_method(
                &*self.activity,
                jni_str!("dispatchBrowserUrl"),
                jni_sig!("(ILjava/lang/String;)V"),
                &[id.into(), (&url).into()],
            )?;
            Ok(())
        })
    }

    fn dispatch(&self, id: i32, command: &str, payload: &str) -> jni::errors::Result<()> {
        JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
            let command = env.new_string(command)?;
            let payload = env.new_string(payload)?;
            env.call_method(
                &*self.activity,
                jni_str!("dispatchSystemCommand"),
                jni_sig!("(ILjava/lang/String;Ljava/lang/String;)V"),
                &[id.into(), (&command).into(), (&payload).into()],
            )?;
            Ok(())
        })
    }
}

// Do not retain a closed renderer or use it on behalf of the next Activity.
struct Registration(Arc<Host>);

impl Drop for Registration {
    fn drop(&mut self) {
        let replacing = self.0.changing_configurations();
        let mut slot = HOST.lock().unwrap();
        if slot
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &self.0))
        {
            slot.active = None;
            slot.replacing = replacing;
            VPN_START_WINDOW_CHANGED.notify_one();
        }
    }
}

fn active_host() -> Option<Arc<Host>> {
    HOST.lock().unwrap().active.clone()
}

pub(crate) fn take_quick_connect() -> bool {
    active_host().is_some_and(|host| host.take_quick_connect().unwrap_or(false))
}

pub(crate) fn has_native_host() -> bool {
    HOST.lock().unwrap().active.is_some()
}

pub(crate) fn system_language() -> Option<crate::i18n::Lang> {
    active_host().and_then(|host| *host.system_language.lock().unwrap())
}

pub(crate) fn system_interaction_ready() -> bool {
    active_host().is_some_and(|host| host.settings_ready().unwrap_or(false))
}

pub(crate) async fn wait_for_vpn_start_window() -> bool {
    loop {
        let host = {
            let slot = HOST.lock().unwrap();
            if slot.active.is_none() && !slot.replacing {
                return false;
            }
            slot.active.clone()
        };
        if let Some(host) = host {
            let ready = host.vpn_start_ready();
            if !active_host().is_some_and(|active| Arc::ptr_eq(&active, &host)) {
                continue;
            }
            match ready {
                Ok(true) => return true,
                Ok(false) => {}
                Err(error) => {
                    log::warn!("Android VPN permission window read failed: {error}");
                    return false;
                }
            }
        }
        // Only the outstanding startup job waits here. Release the Activity
        // handle before parking during consent or window recreation.
        VPN_START_WINDOW_CHANGED.notified().await;
    }
}

pub(crate) fn published_runtime() -> Option<&'static AppRuntime> {
    PRODUCT.get().map(|product| product.runtime.as_ref())
}

pub(crate) fn native_executor() -> Option<&'static Handle> {
    EXECUTOR.get().map(Runtime::handle)
}

// A status frame can make the inbox available without changing any routes.
pub(crate) fn publish_taildrop_status() {
    if let Some(host) = active_host() {
        if host.taildrop_waiting.swap(false, Ordering::AcqRel) {
            host.signal();
        }
    }
}

pub(crate) fn signal_host() {
    if let Some(host) = active_host() {
        host.signal();
    }
}

pub(crate) async fn run_system_command<T: serde::de::DeserializeOwned>(
    command: &str,
    payload: impl serde::Serialize,
) -> Result<T, CommandError> {
    let host = active_host().ok_or(CommandError::ActivityUnavailable)?;
    reply::invoke(payload, |id, payload| {
        host.dispatch(id, command, payload)
            .map_err(CommandError::transport)
    })
    .await
}

/// The caller retains the existing backup operation through the system reply.
pub(crate) async fn pick_backup_file(
    default_name: Option<&str>,
) -> Result<AndroidPickedDocument, CommandError> {
    let host = active_host().ok_or(CommandError::ActivityUnavailable)?;
    reply::invoke((), |id, _| {
        host.dispatch_backup_picker(id, default_name)
            .map_err(CommandError::transport)
    })
    .await
}

/// Platform-owned private staging directory for document-provider writes.
pub(crate) fn document_cache_dir() -> jni::errors::Result<PathBuf> {
    let host = active_host().ok_or(jni::errors::Error::NullPtr("active Android document owner"))?;
    JavaVM::singleton()?.attach_current_thread_for_scope(|env| {
        let cache_dir = env
            .call_method(
                &*host.activity,
                jni_str!("getCacheDir"),
                jni_sig!("()Ljava/io/File;"),
                &[],
            )?
            .l()?;
        let path = env
            .call_method(
                cache_dir,
                jni_str!("getAbsolutePath"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        Ok(PathBuf::from(
            env.cast_local::<JString>(path)?.try_to_string(env)?,
        ))
    })
}

pub(crate) async fn pick_taildrop_files(
    max_files: i32,
) -> Result<Vec<(FilePath, Option<String>)>, CommandError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Picked {
        file: FilePath,
        display_name: Option<String>,
    }
    let host = active_host().ok_or(CommandError::ActivityUnavailable)?;
    let files = reply::invoke::<Vec<Picked>>((), |id, _| {
        host.dispatch_taildrop_picker(id, max_files)
            .map_err(CommandError::transport)
    })
    .await?;
    Ok(files
        .into_iter()
        .map(|file| (file.file, file.display_name))
        .collect())
}

/// Call on the existing backup I/O worker. A selected SAF URI is opaque to
/// Rust; the platform opens it with the capability granted by the picker.
pub(crate) fn open_backup_content(target: &FilePath, write: bool) -> io::Result<File> {
    let FilePath::Url(uri) = target else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a SAF content URI",
        ));
    };
    if uri.scheme() != "content" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported backup URI scheme",
        ));
    }
    let host = active_host()
        .ok_or_else(|| io::Error::other("Android window does not own the backup picker"))?;
    let fd = host
        .open_backup_descriptor(uri.as_str(), write)
        .map_err(io::Error::other)?;
    if fd < 0 {
        return Err(io::Error::other(
            "could not open the selected Android document",
        ));
    }
    // SAFETY: Kotlin calls detachFd exactly once and transfers that owned
    // descriptor to this caller. File closes it on every later exit path.
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub(crate) async fn open_vpn_settings() -> Result<(), CommandError> {
    let host = active_host().ok_or(CommandError::ActivityUnavailable)?;
    reply::invoke((), |id, _| {
        host.dispatch_vpn_settings(id)
            .map_err(CommandError::transport)
    })
    .await
}

pub(crate) async fn open_auth_url(url: &str) -> Result<(), CommandError> {
    let url =
        crate::runtime::tailscale_status::validated_tailscale_auth_url(url).ok_or_else(|| {
            reply::Rejection {
                code: Some("INVALID_AUTH_URL".into()),
                message: None,
            }
        })?;
    open_browser_url(&url).await
}

pub(crate) async fn open_browser_url(url: &str) -> Result<(), CommandError> {
    let host = active_host().ok_or(CommandError::ActivityUnavailable)?;
    reply::invoke((), |id, _| {
        host.dispatch_browser_url(id, url)
            .map_err(CommandError::transport)
    })
    .await
}

pub(crate) fn notify_proxy_error(code: &str) {
    if let Some(notice) = crate::slint_host::services::mobile_proxy_notice(code) {
        post_optional_alert(notice);
    }
}

pub(crate) fn notify_tailscale_login() {
    post_optional_alert(crate::slint_host::services::MOBILE_TAILSCALE_LOGIN_NOTICE);
}

fn optional_alerts_enabled(runtime: &AppRuntime) -> bool {
    crate::slint_host::services::mobile_notification_preference(runtime).unwrap_or(false)
}

fn post_optional_alert((id, key): (i32, &str)) {
    let Some((runtime, class)) = published_runtime().zip(ACTIVITY_CLASS.get()) else {
        return;
    };
    if !optional_alerts_enabled(runtime) {
        return;
    }
    let language = crate::i18n::runtime_lang(Some(runtime));
    let notice = &crate::slint_host::locale_catalog(language)["notify"][key];
    let (Some(title), Some(body)) = (notice["title"].as_str(), notice["body"].as_str()) else {
        return;
    };
    let result = JavaVM::singleton().and_then(|vm| {
        vm.attach_current_thread_for_scope(|env| {
            let title = env.new_string(title)?;
            let body = env.new_string(body)?;
            env.call_static_method(
                &**class,
                jni_str!("postOptionalAlert"),
                jni_sig!("(ILjava/lang/String;Ljava/lang/String;)V"),
                &[id.into(), (&title).into(), (&body).into()],
            )?;
            Ok(())
        })
    });
    if result.is_err() {
        log::debug!("Android optional notification could not be delivered");
    }
}

// Re-read the existing preference just before posting, including after
// Android's permission dialog returns. This callback carries no profile data.
#[jni::jni_mangle(
    "com.polaris2.app.PolarisNativeActivity",
    "nativeOptionalAlertsEnabled"
)]
pub fn optional_alerts_enabled_now(_env: EnvUnowned<'_>, _class: JClass<'_>) -> sys::jboolean {
    published_runtime().is_some_and(optional_alerts_enabled)
}

fn signal_window(mut env: EnvUnowned<'_>, activity: JObject<'_>, back_ticket: Option<i64>) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(host) = active_host() else {
            return Ok(());
        };
        if env.is_same_object(&*host.activity, &activity)? {
            if let Some(ticket) = back_ticket {
                host.back_ticket.store(ticket, Ordering::Release);
            } else {
                VPN_START_WINDOW_CHANGED.notify_one();
            }
            host.signal();
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity", "nativeChanged")]
pub fn native_changed(env: EnvUnowned<'_>, activity: JObject<'_>) {
    signal_window(env, activity, None);
}

#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity", "nativeBack")]
pub fn native_back(env: EnvUnowned<'_>, activity: JObject<'_>, ticket: i64) {
    signal_window(env, activity, Some(ticket));
}

// Both native command and file replies settle the existing Rust pending call.
/// Java sends this after the last Activity has finished native teardown.
#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity", "nativeLastWindowClosed")]
pub fn native_last_window_closed(_env: EnvUnowned<'_>, _activity: JObject<'_>) -> sys::jboolean {
    let (Some(product), Some(executor)) = (PRODUCT.get(), EXECUTOR.get()) else {
        return false.into();
    };
    let ready = {
        let Ok(host) = HOST.lock() else {
            return false.into();
        };
        if host.active.is_some() || host.replacing {
            return false.into();
        }
        let Some(ready) = product.exit.admit_android_idle_exit(&product.runtime) else {
            return false.into();
        };
        ready
    };
    drop(executor.spawn_blocking(move || {
        crate::exit_lifecycle::finish_android_idle_exit(ready, executor.handle());
        std::process::exit(0);
    }));
    true.into()
}

#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity", "nativeWindowCommandResult")]
pub fn window_command_result(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    id: i32,
    success: JString<'_>,
    error: JString<'_>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        reply::complete(id, || {
            let read = |env: &mut jni::Env<'_>, value: &JString<'_>| {
                if env.is_same_object(value, JObject::default())? {
                    Ok(None)
                } else {
                    value.try_to_string(env).map(Some)
                }
            };
            let success = read(env, &success).map_err(CommandError::transport)?;
            let error = read(env, &error).map_err(CommandError::transport)?;
            reply::decode(success, error)
        });
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity", "nativeLifecycleChannelData")]
pub fn lifecycle_channel(mut env: EnvUnowned<'_>, _class: JClass<'_>, data: JString<'_>) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let json = data.try_to_string(env)?;
        crate::runtime::proxy::android_bridge::receive_native_lifecycle_event(&json);
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

fn runtime(host: &Host) -> Result<(&'static Product, &'static Handle), String> {
    let _starting = STARTING.lock().unwrap();
    if let Some(product) = PRODUCT.get() {
        let executor = EXECUTOR
            .get()
            .ok_or("Android product executor was not published")?;
        return Ok((product, executor.handle()));
    }
    crate::android_tls::assert_ready_before_any_https();
    let data = host.config_base();
    let profile = AndroidStartupProfile::from_app_config_dir(data, |error| {
        log::error!("Android app-config directory unavailable: {error}");
    });
    crate::slint_host::prepare_profile(profile.root()).map_err(|e| e.to_string())?;
    let executor = if let Some(executor) = EXECUTOR.get() {
        executor
    } else {
        let executor = Runtime::new().map_err(|error| error.to_string())?;
        EXECUTOR.get_or_init(|| executor)
    };
    let starting = android_product_init::claim()
        .map_err(|failure| format!("Android product startup refused: {failure:?}"))?
        .start_product(profile)?;
    crate::slint_host::initialize(starting.runtime(), executor.handle())?;
    starting.publish_to(|owner| {
        let runtime = Arc::new(owner);
        let Ok(services) =
            crate::slint_host::services::Services::start_mobile(&runtime, executor.handle())
        else {
            return false;
        };
        PRODUCT
            .set(Product {
                runtime,
                exit: Default::default(),
                services,
                backup_on_recreation: Mutex::default(),
            })
            .is_ok()
    })?;
    let product = PRODUCT
        .get()
        .ok_or("Android product runtime was not published")?;
    crate::runtime::proxy::quick_controls_ready(executor.handle());
    product.services.start_mobile_jobs(&product.runtime);
    Ok((product, executor.handle()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PreparedFrame {
    ticket: i64,
    viewport_revision: i32,
    surface: (u32, u32),
    secured: bool,
    locked: bool,
    dark: bool,
    follow_system: bool,
}

#[derive(Default)]
struct WindowPublication {
    prepared: Cell<Option<PreparedFrame>>,
    rendered: Cell<Option<PreparedFrame>>,
    delivered: Cell<Option<PreparedFrame>>,
    locked: Cell<Option<bool>>,
    home_layout: Cell<Option<viewport::HomeLayoutInput>>,
    accessibility: accessibility::Surface,
}

impl WindowPublication {
    fn invalidate(&self, host: &Host) {
        self.prepared.set(None);
        self.rendered.set(None);
        self.delivered.set(None);
        self.accessibility.invalidate(host);
    }

    fn needs_redraw(&self, native_update: bool) -> bool {
        self.prepared.get().is_some_and(|frame| {
            native_update || self.delivered.get() != Some(frame) || self.accessibility.needs_frame()
        })
    }

    fn publish_home_layout(&self, ui: &Dashboard, geometry: MobileHomeGeometry, text_scale: f32) {
        let input = viewport::HomeLayoutInput {
            geometry,
            text_scale,
            rtl: ui.get_rtl(),
        };
        if !input.should_publish(&self.home_layout) {
            return;
        }
        if let Err(error) = pages::set_mobile_home_layout(ui, geometry, text_scale) {
            log::warn!("Android Home window geometry rejected: {error:?}");
        }
    }
}

fn physical_to_logical(rect: viewport::Rect, scale: f32) -> Rect {
    Rect {
        x: rect.left as f32 / scale,
        y: rect.top as f32 / scale,
        width: (rect.right - rect.left) as f32 / scale,
        height: (rect.bottom - rect.top) as f32 / scale,
    }
}

fn scroll_fades(
    top_pane: Rect,
    safe_top: f32,
    bottom_pane: Rect,
    bottom_cover_top: f32,
) -> [Option<Rect>; 2] {
    let top_cover = Rect {
        height: safe_top - top_pane.y,
        ..top_pane
    };
    let paint_bottom = bottom_pane.y + bottom_pane.height;
    let bottom_cover = Rect {
        y: bottom_cover_top,
        height: paint_bottom - bottom_cover_top,
        ..bottom_pane
    };
    let [top, _] = content_fades(
        top_pane,
        VerticalUnderlays {
            top: (top_cover.height > 0.0).then_some(top_cover),
            bottom: None,
        },
    )
    .unwrap_or_default();
    let [_, bottom] = content_fades(
        bottom_pane,
        VerticalUnderlays {
            top: None,
            bottom: (bottom_cover.height > 0.0).then_some(bottom_cover),
        },
    )
    .unwrap_or_default();
    [
        top.map(|fade| Rect {
            height: fade.strip.height.max(top_cover.height),
            ..fade.strip
        }),
        bottom.map(|fade| {
            let y = fade.strip.y.min(bottom_cover.y);
            Rect {
                y,
                height: paint_bottom - y,
                ..fade.strip
            }
        }),
    ]
}

fn place_navigation(
    ui: &Dashboard,
    surface: &viewport::Viewport,
    reading: viewport::Rect,
    scale: f32,
    rtl: bool,
) -> Option<(viewport::Rect, Rect)> {
    let rail = surface.side_navigation_pane(scale, rtl);
    // The IME hides the launcher, not the book pane that owns its editor.
    ui.set_book_rail_side(match rail {
        Some((_, DockEdge::Left, ..)) => -1,
        Some((_, DockEdge::Right, ..)) => 1,
        _ => 0,
    });
    if surface.keyboard_visible {
        ui.set_mobile_navigation(MobileNavigation::default());
        return None;
    }
    let tabletop_dock = surface.tabletop_navigation_pane(reading, scale);
    let navigation_pane = rail
        .map(|(pane, ..)| pane)
        .or(tabletop_dock)
        .unwrap_or(reading);
    let mut bounds = physical_to_logical(navigation_pane, scale);
    let mut pane = bounds;
    let (edge, dock) = match rail {
        Some((_, edge, width, offset, height)) => {
            // Keep the page's safe gutter while drawing the compact capsule inside it.
            let rail_width = viewport::SIDE_RAIL_STRIP.min(pane.width / 3.0);
            let width = width.min(rail_width);
            let inset = (rail_width - width) / 2.0;
            let x = if edge == DockEdge::Left {
                let x = pane.x + inset;
                pane.x += rail_width;
                x
            } else {
                pane.x + pane.width - rail_width + inset
            };
            pane.width -= rail_width;
            (
                edge,
                Rect {
                    x,
                    y: pane.y + offset,
                    width,
                    height,
                },
            )
        }
        _ => {
            let compact = tabletop_dock.is_some() || surface.compact_portrait_dock(bounds.width);
            let end_margin = if tabletop_dock.is_some() {
                NAVIGATION_MARGIN
            } else if compact && bounds.width < 600.0 {
                // The phone capsule and its companion share the bottom gesture gap.
                let inset = (surface.surface.1 as f32 - navigation_pane.bottom as f32) / scale;
                inset.clamp(0.0, 4.0)
            } else {
                0.0
            };
            let dock;
            (bounds, dock) = bottom_dock(bounds, compact, end_margin);
            pane.height = dock.y - pane.y;
            (DockEdge::Bottom, dock)
        }
    };
    let reading_bounds = if rail.is_some() && navigation_pane == reading {
        pane
    } else {
        physical_to_logical(reading, scale)
    };
    let top_pane = Rect {
        x: reading_bounds.x,
        width: reading_bounds.width,
        ..physical_to_logical(surface.paint_pane(reading), scale)
    };
    // A tabletop dock keeps its lower-pane fade. In the rail layout the
    // reading pane uses its own system inset at the bottom.
    let (bottom_pane, bottom_cover_top) = if edge == DockEdge::Bottom {
        (
            physical_to_logical(surface.paint_pane(navigation_pane), scale),
            dock.y,
        )
    } else {
        (top_pane, reading.bottom as f32 / scale)
    };
    let fades = scroll_fades(top_pane, reading_bounds.y, bottom_pane, bottom_cover_top);
    // The Android host renders the page and the dock on one Skia surface.
    let transparency = if surface.allow_blur {
        Transparency::Allowed
    } else {
        Transparency::ReducedOrUnknown
    };
    let backing = chrome_backing(BackingOwner::App, BackdropEvidence::Supported, transparency);
    if let Err(error) = pages::set_mobile_navigation(ui, edge, bounds, dock, rtl, backing, fades) {
        log::warn!("Android mobile navigation geometry rejected: {error:?}");
        return None;
    }
    // A tabletop dock is already outside the reading pane. A rail can share
    // either the reading pane or an independent Home lane.
    tabletop_dock.is_none().then_some((navigation_pane, pane))
}

fn clear_window(ui: &Dashboard, publication: &WindowPublication, physical_height: u32) {
    publication.accessibility.set_panes(Vec::new());
    publication.publish_home_layout(
        ui,
        MobileHomeGeometry::UnconfirmedFold { safe_pane: None },
        1.0,
    );
    ui.set_mobile_navigation(MobileNavigation::default());
    ui.set_tabletop_action_pane(ChromeBox::default());
    ui.set_android_portrait_split(false);
    ui.set_android_landscape_window(false);
    ui.set_viewport(ApplicationViewport {
        mobile: true,
        inset_bottom: physical_height as f32 / ui.window().scale_factor(),
        mobile_column_cap: 1,
        text_scale: 1.0,
        ..Default::default()
    });
}

#[derive(Clone, Copy)]
enum PrivacyRecovery {
    Retry,
    ScreenLock,
}

#[derive(Default)]
struct PrivacyCurtain {
    busy: AtomicBool,
    recovery: Mutex<Option<PrivacyRecovery>>,
}

fn apply_window(
    ui: &Dashboard,
    host: &Host,
    runtime: &AppRuntime,
    receipts: &WindowPublication,
    executor: &tokio::runtime::Handle,
    privacy: &Arc<PrivacyCurtain>,
    resumed: bool,
) -> jni::errors::Result<()> {
    let physical = ui.window().size();
    let viewport = host.snapshot((physical.width, physical.height))?;
    ui.set_android_layout_pending(viewport.is_none());
    let Some(viewport) = viewport else {
        // Rotation publishes the surface size and fold geometry separately.
        // Keep the page drawn, but don't accept taps on its old geometry.
        if config::read_runtime_privacy_mode(runtime.config()).0.data != Some(false) {
            ui.apply_privacy_cover(true);
        }
        receipts.prepared.set(None);
        return Ok(());
    };
    let scale = ui.window().scale_factor();
    receipts.accessibility.set_panes(
        viewport
            .panes
            .iter()
            .map(|&pane| physical_to_logical(pane, scale))
            .collect(),
    );
    let rtl = ui.get_rtl();
    let Some(pane) = viewport.reading_pane(rtl) else {
        receipts.prepared.set(None);
        clear_window(ui, receipts, physical.height);
        return Ok(());
    };
    let navigation_inset = place_navigation(ui, &viewport, pane, scale, rtl);
    ui.set_tabletop_action_pane(viewport.tabletop_action_pane(pane).map_or_else(
        ChromeBox::default,
        |lower| {
            let lower = physical_to_logical(lower, scale);
            let navigation = ui.get_mobile_navigation();
            let dock = navigation.normal.dock;
            let bottom = if navigation.mounted
                && dock.y >= lower.y
                && dock.x < lower.x + lower.width
                && dock.x + dock.w > lower.x
            {
                (lower.y + lower.height).min(dock.y)
            } else {
                lower.y + lower.height
            };
            ChromeBox {
                x: lower.x,
                y: lower.y,
                w: lower.width,
                h: bottom - lower.y,
            }
        },
    ));
    let content = |pane| match navigation_inset {
        Some((docked, reduced)) if pane == docked => reduced,
        _ => physical_to_logical(pane, scale),
    };
    let page = content(pane);
    let left = page.x;
    let right = viewport.surface.0 as f32 / scale - page.x - page.width;
    ui.set_android_portrait_split(viewport.portrait_split);
    ui.set_android_landscape_window(viewport.landscape_window);
    ui.set_viewport(ApplicationViewport {
        mobile: true,
        inset_start: if rtl { right } else { left },
        inset_end: if rtl { left } else { right },
        inset_top: page.y,
        inset_bottom: viewport.surface.1 as f32 / scale - page.y - page.height,
        force_single_column: viewport.panes.len() > 1,
        tabletop: viewport.tabletop,
        mobile_column_cap: if viewport.panes.len() == 1 { 2 } else { 1 },
        text_scale: viewport.text_scale,
    });
    let mut panes: Vec<_> = viewport.panes.iter().copied().map(content).collect();
    if rtl {
        panes.reverse();
    }
    let home_geometry = match panes.as_slice() {
        [single] => MobileHomeGeometry::Continuous(*single),
        [first, second] if viewport.book_tracks => MobileHomeGeometry::Book {
            panes: [*first, *second],
            qualified_outer_tracks: true,
        },
        [first, middle, last] if viewport.book_tracks => MobileHomeGeometry::ConfirmedThree {
            panes: [*first, *middle, *last],
            qualified_outer_tracks: true,
        },
        _ => MobileHomeGeometry::UnconfirmedFold {
            safe_pane: Some(page),
        },
    };
    receipts.publish_home_layout(ui, home_geometry, viewport.text_scale);
    let Ok(secured) = runtime
        .config()
        .with_shell_preferences(|saved| saved.auto_privacy_mode)
    else {
        receipts.prepared.set(None);
        return Ok(());
    };
    let ticket = host.privacy_ticket()?;
    let Some(locked) = config::read_runtime_privacy_mode(runtime.config()).0.data else {
        receipts.prepared.set(None);
        ui.apply_privacy_cover(true);
        return Ok(());
    };
    ui.apply_privacy_cover(locked);
    ui.set_android_local_network_warning(!locked && host.local_network_warning()?);
    let lock_changed = receipts.locked.replace(Some(locked)) != Some(locked);
    if lock_changed {
        ui.set_privacy_system_enabled(false);
        ui.set_privacy_password_enabled(false);
        ui.set_privacy_system_retry("".into());
        *privacy.recovery.lock().unwrap() = None;
        if locked {
            ui.set_privacy_feedback("".into());
        } else {
            ui.set_privacy_system_prompted(false);
        }
    }
    if locked && (lock_changed || resumed) && !privacy.busy.load(Ordering::Acquire) {
        executor.spawn(refresh_auth_method(ui.as_weak(), privacy.clone()));
    }
    ui.set_dark(viewport.dark);
    receipts.prepared.set(Some(PreparedFrame {
        ticket,
        viewport_revision: viewport.revision,
        surface: viewport.surface,
        secured: secured || locked,
        locked,
        dark: ui.get_effective_dark(),
        follow_system: ui.get_appearance().theme == AppearanceTheme::System,
    }));
    Ok(())
}

async fn refresh_auth_method(ui: Weak<Dashboard>, privacy: Arc<PrivacyCurtain>) {
    let availability = privacy_auth::native_android_availability().await;
    let Some(runtime) = published_runtime() else {
        return;
    };
    let method = config::resolve_runtime_privacy_method(
        runtime.config(),
        availability,
        |_| signal_host(),
        signal_host,
    );
    let lang = crate::i18n::runtime_lang(Some(runtime));
    let _ = ui.upgrade_in_event_loop(move |ui| {
        if ui.get_privacy_covered() {
            ui.set_privacy_system_enabled(matches!(method, Ok(config::Method::System)));
            ui.set_privacy_password_enabled(matches!(method, Ok(config::Method::Password)));
            let recovery = match &method {
                Ok(config::Method::None) => Some(PrivacyRecovery::ScreenLock),
                Err(_) => Some(PrivacyRecovery::Retry),
                _ => None,
            };
            *privacy.recovery.lock().unwrap() = recovery;
            let label = match recovery {
                Some(PrivacyRecovery::ScreenLock) => crate::slint_host::locale_catalog(lang)
                    ["settings"]["general"]["openLockSettings"]
                    .as_str()
                    .unwrap_or_default(),
                Some(PrivacyRecovery::Retry) => crate::slint_host::words(lang, "common", "retry"),
                None => "",
            };
            ui.set_privacy_system_retry(label.into());
            if let Err(error) = method {
                let key = if error.code.as_deref() == Some("PRIVACY_SYSTEM_AUTH_ENVIRONMENT") {
                    "systemAuthEnvironment"
                } else {
                    "unlockFailed"
                };
                ui.set_privacy_feedback(crate::slint_host::words(lang, "privacy", key).into());
            }
        }
    });
}

fn unlock_feedback(ui: &Dashboard, key: &str) {
    if ui.get_privacy_covered() {
        let lang = crate::i18n::runtime_lang(published_runtime());
        ui.set_privacy_feedback(crate::slint_host::words(lang, "privacy", key).into());
    }
}

fn bind_privacy(
    ui: &Dashboard,
    executor: &tokio::runtime::Handle,
    host: &Arc<Host>,
    privacy: Arc<PrivacyCurtain>,
) {
    let window = ui.as_weak();
    let runtime_executor = executor.clone();
    ui.on_privacy_unlock_password({
        let privacy = privacy.clone();
        move |input| {
            let Some(runtime) = published_runtime() else {
                return;
            };
            if !window
                .upgrade()
                .is_some_and(|ui| ui.get_privacy_covered() && ui.get_privacy_password_enabled())
            {
                return;
            }
            if privacy.busy.swap(true, Ordering::AcqRel) {
                return;
            }
            let password = input.to_string();
            let ui = window.clone();
            let privacy = privacy.clone();
            runtime_executor.spawn(async move {
                let availability = privacy_auth::native_android_availability().await;
                let response = config::unlock_runtime_with_password(
                    runtime.config(),
                    availability,
                    &password,
                    signal_host,
                )
                .await;
                drop(password);
                privacy.busy.store(false, Ordering::Release);
                let result = response.data.and_then(|data| data["ok"].as_bool());
                let message = match (response.success, result) {
                    (true, Some(true)) => return,
                    (true, Some(false)) => "wrongPassword",
                    _ => "unlockFailed",
                };
                let _ = ui.upgrade_in_event_loop(move |ui| unlock_feedback(&ui, message));
            });
        }
    });
    let window = ui.as_weak();
    let runtime_executor = executor.clone();
    let host = host.clone();
    ui.on_privacy_unlock_system(move || {
        let Some(ui) = window.upgrade().filter(Dashboard::get_privacy_covered) else {
            return;
        };
        let system = ui.get_privacy_system_enabled();
        let recovery = *privacy.recovery.lock().unwrap();
        if (!system && recovery.is_none()) || privacy.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(recovery) = recovery.filter(|_| !system) {
            let (host, ui, privacy) = (host.clone(), ui.as_weak(), privacy.clone());
            runtime_executor.spawn(async move {
                let current = active_host().is_some_and(|owner| Arc::ptr_eq(&owner, &host));
                if current && config::PRIVACY_MODE.load(Ordering::Acquire) {
                    match recovery {
                        PrivacyRecovery::Retry => {
                            privacy_auth::forget_environment();
                            let _ = ui.clone().upgrade_in_event_loop(|ui| {
                                if ui.get_privacy_covered() {
                                    ui.set_privacy_feedback("".into());
                                }
                            });
                            refresh_auth_method(ui, privacy.clone()).await;
                        }
                        PrivacyRecovery::ScreenLock => {
                            if crate::runtime::proxy::android_bridge::open_security_settings()
                                .await
                                .is_err()
                            {
                                let _ = ui.upgrade_in_event_loop(|ui| {
                                    if ui.get_privacy_covered() {
                                        let lang = crate::i18n::runtime_lang(published_runtime());
                                        let message = crate::slint_host::locale_catalog(lang)
                                            ["rules"]["networkProfile"]["wifiSettingsOpenFailed"]
                                            .as_str()
                                            .unwrap_or_default();
                                        ui.set_privacy_feedback(message.into());
                                    }
                                });
                            }
                        }
                    }
                }
                privacy.busy.store(false, Ordering::Release);
            });
            return;
        }
        let language = usize::try_from(ui.get_language()).unwrap_or(1);
        let reasons = [
            "验证身份后解锁",
            "Verify your identity to unlock",
            "驗證身分後解鎖",
            "Подтвердите личность, чтобы разблокировать",
            "برای باز کردن قفل، هویت خود را تأیید کنید",
        ];
        let reason = *reasons.get(language).unwrap_or(&reasons[1]);
        let ui = ui.as_weak();
        let privacy = privacy.clone();
        runtime_executor.spawn(async move {
            let availability = privacy_auth::native_android_availability().await;
            let authenticate = async {
                let result =
                    crate::runtime::proxy::android_bridge::authenticate_privacy(reason).await;
                privacy_auth::remember(result)
            };
            let result = config::system_unlock_core(availability, authenticate, signal_host).await;
            privacy.busy.store(false, Ordering::Release);
            if let Err((_, code)) = result {
                if code != privacy_auth::AuthError::Canceled.code() {
                    let _ = ui
                        .clone()
                        .upgrade_in_event_loop(|ui| unlock_feedback(&ui, "unlockFailed"));
                }
                refresh_auth_method(ui, privacy).await;
            }
        });
    });
}

fn open_taildrop_notification(
    ui: &Dashboard,
    binding: &crate::slint_host::ApplicationBinding,
    runtime: &AppRuntime,
    notification: &TaildropNotification,
) -> bool {
    let proxy = runtime.proxy();
    // The URL contains the emitted endpoint tag, which can differ from the
    // saved node name. Use the same running map as normal Taildrop actions.
    let Some((generation, id)) = proxy.live_android_endpoint_id(
        &notification.endpoint_tag,
        &notification.run_id,
        &notification.birth_nonce,
    ) else {
        return false;
    };
    binding.focus_taildrop_notification(ui, &id, generation, &notification.endpoint_tag)
}

fn run(app: AndroidApp, host: Arc<Host>) -> Result<(), String> {
    let (product, executor) = runtime(&host)?;
    let runtime = &product.runtime;
    let executor = executor.clone();
    let settings = settings::Settings::new(host.clone(), executor.clone());
    let window = Rc::new(RefCell::new(
        None::<(Weak<Dashboard>, crate::slint_host::ApplicationBinding)>,
    ));
    let receipts = Rc::new(WindowPublication::default());
    let idle_check = Rc::new(slint::Timer::default());
    let privacy = Arc::new(PrivacyCurtain::default());
    slint::android::init_with_event_listener(app, {
        let window = window.clone();
        let host = host.clone();
        let receipts = receipts.clone();
        let idle_check = idle_check.clone();
        let runtime = Arc::clone(runtime);
        let settings = settings.clone();
        let executor = executor.clone();
        let privacy = privacy.clone();
        let foreground = Cell::new(false);
        let taildrop_ready = Cell::new(false);
        move |event| {
            let mounted = window.borrow();
            let surface = mounted
                .as_ref()
                .and_then(|(ui, binding)| ui.upgrade().map(|ui| (ui, binding)));
            match event {
                PollEvent::Main(MainEvent::Resume { .. }) => {
                    foreground.set(true);
                    android_product_init::measurement_lifecycle(MeasurementLifecycle::Resumed);
                    runtime.rule_resource_scheduler.on_resume_native();
                }
                PollEvent::Main(MainEvent::Pause) => {
                    foreground.set(false);
                    receipts.invalidate(&host);
                    receipts.accessibility.set_generation(&host, 0);
                    if !privacy.busy.load(Ordering::Acquire) {
                        if let Some((ui, _)) = &surface {
                            ui.set_privacy_system_prompted(false);
                        }
                    }
                    android_product_init::measurement_lifecycle(MeasurementLifecycle::Suspended);
                }
                PollEvent::Main(MainEvent::TerminateWindow { .. }) => {
                    receipts.invalidate(&host);
                    receipts.accessibility.set_generation(&host, 0);
                }
                _ => {}
            }
            if matches!(event, PollEvent::Main(MainEvent::InputAvailable))
                && !config::PRIVACY_MODE.load(Ordering::Relaxed)
            {
                config::privacy_touch(crate::runtime::subscription_scheduler::now_ms());
            }
            let Some((ui, binding)) = surface else {
                return;
            };
            // Paused activities can still be visible in multi-window mode, and
            // rotation can replace only the surface. Follow Activity visibility.
            match event {
                PollEvent::Main(MainEvent::Start) => binding.set_android_started(&ui, true),
                PollEvent::Main(MainEvent::Stop) => binding.set_android_started(&ui, false),
                _ => {}
            }
            let native_update = matches!(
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
            let host_update = host.dirty.swap(false, Ordering::AcqRel);
            if native_update || host_update {
                let generation = if foreground.get() {
                    accessibility::requested(&host)
                } else {
                    0
                };
                receipts.accessibility.set_generation(&host, generation);
                let resumed = matches!(event, PollEvent::Main(MainEvent::Resume { .. }));
                if (resumed || matches!(event, PollEvent::Main(MainEvent::ConfigChanged { .. })))
                    && host.refresh_language()
                {
                    use crate::slint_host::appearance;
                    if let Ok(saved) = runtime
                        .config()
                        .with_shell_preferences(appearance::SavedAppearance::from_shell)
                    {
                        appearance::bind(&ui, saved.resolve());
                    }
                }
                if resumed || matches!(event, PollEvent::Main(MainEvent::InitWindow { .. })) {
                    // Respect Android's system animation setting on startup and return from Settings.
                    if let Ok(enabled) = JavaVM::singleton().and_then(|vm| {
                        vm.attach_current_thread_for_scope(|env| {
                            let animator =
                                env.find_class(jni_str!("android/animation/ValueAnimator"))?;
                            env.call_static_method(
                                &animator,
                                jni_str!("areAnimatorsEnabled"),
                                jni_sig!("()Z"),
                                &[],
                            )?
                            .z()
                        })
                    }) {
                        ui.set_reduced_motion(!enabled);
                        polaris_slint_desktop_surface::appearance::set_reduced_motion(!enabled);
                    }
                }
                if resumed {
                    ui.set_routing_scene_wifi_resume(
                        ui.get_routing_scene_wifi_resume().wrapping_add(1),
                    );
                }
                if let Err(error) = apply_window(
                    &ui, &host, &runtime, &receipts, &executor, &privacy, resumed,
                ) {
                    receipts.invalidate(&host);
                    log::error!("Android surface publication failed: {error}");
                }
                if receipts.prepared.get().is_none() {
                    receipts.invalidate(&host);
                }
                settings.sync(&ui);
                // Slint redraws changed visual properties. A native surface update,
                // frame receipt, or accessibility refresh can also need a draw.
                if receipts.needs_redraw(native_update) {
                    ui.window().request_redraw();
                }
            }
            if let Some(frame) = receipts.rendered.take() {
                if receipts.prepared.get() == Some(frame) && host.frame_presented(frame).is_ok() {
                    receipts.delivered.set(Some(frame));
                }
            }
            receipts
                .accessibility
                .deliver(&host, &ui, receipts.delivered.get());
            let actions = std::mem::take(&mut *host.accessibility_actions.lock().unwrap());
            if foreground.get() {
                for request in actions {
                    receipts
                        .accessibility
                        .perform(&host, &ui, receipts.delivered.get(), request);
                }
            }
            let interaction = matches!(
                event,
                PollEvent::Main(MainEvent::InputAvailable | MainEvent::Resume { .. })
            );
            // Handle Back against the page that received it, before opening an
            // inbox. A ticket from a previous visit cannot dismiss this one.
            let back_ticket = host.back_ticket.swap(0, Ordering::AcqRel);
            let back_requested = back_ticket > 0
                && foreground.get()
                && receipts.prepared.get().is_some()
                && host.privacy_ticket().ok() == Some(back_ticket);
            if back_requested
                && !crate::slint_host::dismiss_mobile_popup(&ui)
                && !ui.invoke_application_back()
            {
                if let Err(error) = host.background_from_root(back_ticket) {
                    log::error!("Android root Back failed: {error}");
                }
            }
            let accepts_taildrop = !back_requested
                && foreground.get()
                && receipts.delivered.get() == receipts.prepared.get()
                && receipts.delivered.get().is_some_and(|frame| !frame.locked)
                && ui.get_mobile_tab_allowed()
                && crate::slint_host::can_focus_taildrop(&ui)
                && !config::PRIVACY_MODE.load(Ordering::Acquire);
            let was_ready = taildrop_ready.replace(accepts_taildrop);
            if accepts_taildrop && (!was_ready || native_update || host_update || interaction) {
                if let Ok(Some(notification)) = host.pending_taildrop_notification() {
                    // Arm before reading status so a concurrent publication cannot be missed.
                    host.taildrop_waiting.store(true, Ordering::Release);
                    if open_taildrop_notification(&ui, binding, &runtime, &notification) {
                        host.taildrop_waiting.store(false, Ordering::Release);
                        let _ = host.complete_taildrop_notification(&notification.receipt);
                    }
                }
            }
            if (interaction || host_update && !idle_check.running())
                && !config::PRIVACY_MODE.load(Ordering::Acquire)
                && runtime
                    .config()
                    .with_shell_preferences(|saved| saved.auto_privacy_mode)
                    .unwrap_or(false)
            {
                let delay = config::remaining_privacy_idle_time();
                // Legacy enabled settings may lack a password. After the
                // timeout, wait for a real settings or window change.
                if delay > Duration::from_millis(1)
                    || receipts.prepared.get().is_some_and(|frame| !frame.locked)
                        && config::has_password_core(runtime.config()).unwrap_or(false)
                {
                    idle_check.start(slint::TimerMode::SingleShot, delay, signal_host);
                }
            }
            if foreground.get()
                && receipts.delivered.get().is_some_and(|frame| frame.locked)
                && receipts.delivered.get() == receipts.prepared.get()
                && ui.get_privacy_covered()
                && ui.get_privacy_system_enabled()
                && !ui.get_privacy_system_prompted()
            {
                ui.set_privacy_system_prompted(true);
                ui.invoke_privacy_unlock_system();
            }
        }
    })
    .map_err(|error| error.to_string())?;

    let ui = Dashboard::new().map_err(|error| error.to_string())?;
    // Prefer Android's regular sans face before fontique's wider Roboto Flex.
    ui.set_platform_font_family("Roboto".into());
    ui.set_external_navigation(true);
    polaris_slint_desktop_surface::picker_exit::install(&ui);
    ui.apply_privacy_cover(true);
    clear_window(&ui, &receipts, 0);
    bind_privacy(&ui, &executor, &host, privacy);
    settings.bind(&ui);
    ui.on_android_local_network_dismiss({
        let host = host.clone();
        move || {
            if let Err(error) = host.update_local_network_warning(true) {
                log::warn!("Android local network warning could not be dismissed: {error}");
            }
        }
    });
    ui.on_android_local_network_open_settings({
        let host = host.clone();
        move || {
            if let Err(error) = host.update_local_network_warning(false) {
                log::warn!("Android local network settings request failed: {error}");
            }
        }
    });
    let backup_session = host.backup_result_session(false).ok().flatten();
    let backup = product
        .backup_on_recreation
        .lock()
        .unwrap()
        .take()
        .filter(|(session, _)| backup_session.as_ref() == Some(session))
        .map(|(_, view)| view);
    let binding = crate::slint_host::bind(
        &ui,
        Arc::clone(runtime),
        executor,
        product.services.clone(),
        backup,
    )?;
    let render_host = host.clone();
    let render_window = ui.as_weak();
    ui.window()
        .set_rendering_notifier(move |state, _: &slint::GraphicsAPI| {
            if !matches!(state, RenderingState::AfterRendering) {
                return;
            }
            if let (Some(frame), Some(ui)) = (receipts.prepared.get(), render_window.upgrade()) {
                let size = ui.window().size();
                if frame.surface != (size.width, size.height) {
                    return;
                }
                if receipts.delivered.get() != Some(frame) {
                    // Swapping an old-size buffer acquires the resized one. Do not
                    // release Android's redraw or publish input bounds for that swap.
                    if matches!(render_host.drawing_buffer_resizing(frame.surface), Ok(true)) {
                        ui.window().request_redraw();
                        return;
                    }
                    // The Android backend finishes rendering before its next poll
                    // callback, where the Activity receives this frame's receipt.
                    receipts.rendered.set(Some(frame));
                    (render_host.wake)();
                }
                if receipts.accessibility.capture(&render_host, &ui, frame) {
                    (render_host.wake)();
                }
            }
        })
        .map_err(|error| format!("Android Skia frame notifier unavailable: {error:?}"))?;
    *window.borrow_mut() = Some((ui.as_weak(), binding));
    let result = ui.run().map_err(|error| error.to_string());
    let mounted = window.borrow_mut().take();
    if let (Some((_, binding)), Some(session)) =
        (mounted, host.backup_result_session(true).ok().flatten())
    {
        if let Some(view) = binding.take_backup_for_recreation(&ui) {
            let current = HOST.lock().unwrap();
            if current
                .active
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &host))
            {
                *product.backup_on_recreation.lock().unwrap() = Some((session, view));
            }
        }
    }
    result
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    let result = (|| {
        let host = Arc::new(Host::new(&app).map_err(|error| error.to_string())?);
        {
            let mut current = HOST.lock().unwrap();
            if PRODUCT.get().is_some_and(|owner| owner.exit.is_committed()) {
                return Ok(());
            }
            current.active = Some(host.clone());
            current.replacing = false;
            VPN_START_WINDOW_CHANGED.notify_one();
        }
        let registration = Registration(host.clone());
        host.refresh_language();
        run(app, host).inspect_err(|_| {
            // NativeActivity finishes when android_main returns.
            let _ = registration.0.report_startup_failure();
        })
    })();
    if let Err(error) = result {
        log::error!("Native Android Polaris startup failed: {error}");
    }
}
