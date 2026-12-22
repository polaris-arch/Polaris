//! Assemble the Android product once and publish non-owning process references.
//! This does not select a profile, admit a system service, or signal that a UI is ready.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock, Weak};

#[cfg(any(target_os = "android", test))]
use std::path::{Path, PathBuf};

#[cfg(target_os = "android")]
use crate::runtime::{
    AppRuntime, core_paths, measurement_scheduler::MeasurementSchedulerOwner, proxy::ProxyRuntime,
};

const UNCLAIMED: u8 = 0;
const CLAIMED: u8 = 1;
const PUBLISHED: u8 = 2;
const ABANDONED: u8 = 3;

/// Kept only by the owning AppRuntime, as its first field to drop.
/// A borrower retaining the allocation cannot retain this revocation right.
pub(crate) struct AndroidPublicationLifetime(Arc<AtomicBool>);

impl Default for AndroidPublicationLifetime {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}

impl Drop for AndroidPublicationLifetime {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct PublishedRefs<T, M> {
    // Other background work can hold a live proxy after disposal of the
    // AppRuntime. That proxy alone must not make a new callback admissible.
    runtime_lifetime: Weak<AtomicBool>,
    proxy: Weak<T>,
    measurement: Weak<M>,
}

impl<T, M> PublishedRefs<T, M> {
    fn new(
        runtime_lifetime: &AndroidPublicationLifetime,
        proxy: &Arc<T>,
        measurement: &Arc<M>,
    ) -> Self {
        Self {
            runtime_lifetime: Arc::downgrade(&runtime_lifetime.0),
            proxy: Arc::downgrade(proxy),
            measurement: Arc::downgrade(measurement),
        }
    }

    fn borrow_if_live<U>(&self, value: &Weak<U>) -> Option<Arc<U>> {
        let runtime_lifetime = self.runtime_lifetime.upgrade()?;
        // Read the owner before capturing work. A borrow admitted at this
        // point may finish after destruction; later borrows are refused.
        if !runtime_lifetime.load(Ordering::Acquire) {
            return None;
        }
        value.upgrade()
    }
}

struct InitWitness<T, M> {
    phase: AtomicU8,
    refs: OnceLock<PublishedRefs<T, M>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InitRefusal {
    InProgress,
    Published,
    Abandoned,
}

#[must_use = "dropping the permit retires this process's incomplete initialization"]
struct InitPermit<'a, T, M>(&'a InitWitness<T, M>);

impl<T, M> InitWitness<T, M> {
    const fn new() -> Self {
        Self {
            phase: AtomicU8::new(UNCLAIMED),
            refs: OnceLock::new(),
        }
    }

    fn claim(&self) -> Result<InitPermit<'_, T, M>, InitRefusal> {
        match self
            .phase
            .compare_exchange(UNCLAIMED, CLAIMED, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => Ok(InitPermit(self)),
            Err(CLAIMED) => Err(InitRefusal::InProgress),
            Err(PUBLISHED) => Err(InitRefusal::Published),
            Err(_) => Err(InitRefusal::Abandoned),
        }
    }

    fn published(&self) -> Option<&PublishedRefs<T, M>> {
        if self.phase.load(Ordering::Acquire) != PUBLISHED {
            return None;
        }
        self.refs.get()
    }

    fn published_proxy(&self) -> Option<Arc<T>> {
        let refs = self.published()?;
        refs.borrow_if_live(&refs.proxy)
    }

    fn published_measurement(&self) -> Option<Arc<M>> {
        let refs = self.published()?;
        refs.borrow_if_live(&refs.measurement)
    }
}

impl<T, M> InitPermit<'_, T, M> {
    fn publish_to<U>(
        self,
        owner: U,
        refs: PublishedRefs<T, M>,
        install: impl FnOnce(U) -> bool,
    ) -> Result<(), &'static str> {
        if !install(owner) {
            return Err("Android product runtime is already managed");
        }
        self.0
            .refs
            .set(refs)
            .map_err(|_| "Android product runtime references are already published")?;
        self.0.phase.store(PUBLISHED, Ordering::Release);
        Ok(())
    }
}

impl<T, M> Drop for InitPermit<'_, T, M> {
    fn drop(&mut self) {
        // A partial bootstrap may have registered native callbacks. Never
        // restart it in the same process; a cold process has a fresh slot.
        let _ =
            self.0
                .phase
                .compare_exchange(CLAIMED, ABANDONED, Ordering::AcqRel, Ordering::Acquire);
    }
}

#[cfg(target_os = "android")]
static PRODUCT_INIT: InitWitness<ProxyRuntime, MeasurementSchedulerOwner> = InitWitness::new();

#[cfg(target_os = "android")]
#[must_use = "dropping the permit retires this process's incomplete initialization"]
pub(crate) struct AndroidInitPermit(InitPermit<'static, ProxyRuntime, MeasurementSchedulerOwner>);

/// The host's selected profile, not a path proposed by early JNI or the renderer.
#[cfg(any(target_os = "android", test))]
pub(crate) struct AndroidStartupProfile(AndroidStartupProfilePath);

#[cfg(any(target_os = "android", test))]
const LEGACY_ANDROID_CONFIG_ROOT: &str = "./polaris";

#[cfg(any(target_os = "android", test))]
enum AndroidStartupProfilePath {
    Resolved(PathBuf),
    LegacyWorkingDirectory,
}

#[cfg(any(target_os = "android", test))]
impl AndroidStartupProfile {
    /// Preserve the outcome of the host's actual app-config-directory resolver,
    /// including its override policy and the existing fallback on resolver error.
    pub(crate) fn from_app_config_dir<E>(
        directory: Result<PathBuf, E>,
        report_failure: impl FnOnce(E),
    ) -> Self {
        Self(match directory {
            Ok(directory) => AndroidStartupProfilePath::Resolved(directory.join("polaris")),
            Err(error) => {
                report_failure(error);
                AndroidStartupProfilePath::LegacyWorkingDirectory
            }
        })
    }

    pub(crate) fn root(&self) -> &Path {
        match &self.0 {
            AndroidStartupProfilePath::Resolved(root) => root,
            AndroidStartupProfilePath::LegacyWorkingDirectory => {
                Path::new(LEGACY_ANDROID_CONFIG_ROOT)
            }
        }
    }

    fn into_root(self) -> PathBuf {
        match self.0 {
            AndroidStartupProfilePath::Resolved(root) => root,
            AndroidStartupProfilePath::LegacyWorkingDirectory => {
                PathBuf::from(LEGACY_ANDROID_CONFIG_ROOT)
            }
        }
    }
}

#[cfg(target_os = "android")]
#[must_use = "the admitted runtime must be installed before Android system callbacks can borrow it"]
pub(crate) struct StartingAndroidProduct {
    permit: AndroidInitPermit,
    runtime: AppRuntime,
}

#[cfg(target_os = "android")]
impl AndroidInitPermit {
    /// Start the product with the already selected application profile.
    /// Neither the early JNI path receipt nor a window can choose this path.
    pub(crate) fn start_product(
        self,
        profile: AndroidStartupProfile,
    ) -> Result<StartingAndroidProduct, String> {
        let config_dir = profile.into_root();
        core_paths::init_base_dir(config_dir.clone());
        let runtime = AppRuntime::new(config_dir)?;
        Ok(StartingAndroidProduct {
            permit: self,
            runtime,
        })
    }
}

#[cfg(target_os = "android")]
impl StartingAndroidProduct {
    /// The host attaches its startup effects before installing the same owner.
    pub(crate) fn runtime(&self) -> &AppRuntime {
        &self.runtime
    }

    pub(crate) fn publish_to(
        self,
        install: impl FnOnce(AppRuntime) -> bool,
    ) -> Result<(), &'static str> {
        let Self { permit, runtime } = self;
        let refs = PublishedRefs::new(
            runtime.android_publication_lifetime(),
            &runtime.proxy,
            &runtime.measurement_scheduler,
        );
        permit.0.publish_to(runtime, refs, install)
    }
}

#[cfg(target_os = "android")]
pub(crate) fn claim() -> Result<AndroidInitPermit, InitRefusal> {
    PRODUCT_INIT.claim().map(AndroidInitPermit)
}

/// Only Android boot/lifecycle effects borrow this proxy. No new task may
/// borrow after the owning AppRuntime is gone, even if other tasks retain it.
#[cfg(target_os = "android")]
pub(crate) fn published_proxy() -> Option<Arc<ProxyRuntime>> {
    PRODUCT_INIT.published_proxy()
}

/// Only a main-window lifecycle receipt should reach this process adapter.
#[cfg(target_os = "android")]
pub(crate) enum MeasurementLifecycle {
    Resumed,
    Suspended,
}

#[cfg(target_os = "android")]
pub(crate) fn measurement_lifecycle(event: MeasurementLifecycle) {
    let Some(owner) = PRODUCT_INIT.published_measurement() else {
        return;
    };
    let Some(scheduler) = owner.get() else {
        return;
    };
    match event {
        MeasurementLifecycle::Resumed => scheduler.on_resumed(),
        MeasurementLifecycle::Suspended => scheduler.on_suspended(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_profile_keeps_the_actual_resolvers_path_without_reinterpreting_it() {
        for directory in [
            "/data/user/10/com.polarisarch.polaris",
            "/explicit/a/../polaris",
            "/storage/配置",
            "./legacy-resolver-result",
            "",
        ] {
            let resolved = PathBuf::from(directory);
            let previous = resolved.join("polaris");
            let profile =
                AndroidStartupProfile::from_app_config_dir(Ok::<_, &str>(resolved), |_| {
                    panic!("a resolver success must not be treated as a fallback")
                });
            assert!(matches!(&profile.0, AndroidStartupProfilePath::Resolved(_)));
            assert_eq!(profile.root().as_os_str(), previous.as_os_str());
            assert_eq!(profile.into_root().as_os_str(), previous.as_os_str());
        }
    }

    #[test]
    fn android_profile_uses_only_the_legacy_fallback_on_resolver_failure() {
        for error in [
            "path plugin unavailable",
            "relative mobile override",
            "base directory unavailable",
        ] {
            let mut original_error = None;
            let profile = AndroidStartupProfile::from_app_config_dir(Err(error), |cause| {
                assert!(original_error.replace(cause).is_none());
            });
            assert_eq!(original_error, Some(error));
            assert!(matches!(
                &profile.0,
                AndroidStartupProfilePath::LegacyWorkingDirectory
            ));
            assert_eq!(profile.root().as_os_str(), "./polaris");
            assert_eq!(profile.into_root().as_os_str(), "./polaris");
        }
    }

    struct Owner {
        lifetime: AndroidPublicationLifetime,
        proxy: Arc<u8>,
        measurement: Arc<OnceLock<u8>>,
    }

    impl Owner {
        fn new() -> Self {
            Self {
                lifetime: AndroidPublicationLifetime::default(),
                proxy: Arc::new(73),
                measurement: Arc::new(OnceLock::new()),
            }
        }
        fn publication(&self) -> PublishedRefs<u8, OnceLock<u8>> {
            PublishedRefs::new(&self.lifetime, &self.proxy, &self.measurement)
        }
    }

    #[test]
    fn proxy_is_unavailable_before_publication_or_after_failed_install() {
        let process = InitWitness::new();
        assert!(process.published_proxy().is_none());
        let permit = process.claim().unwrap();
        assert!(process.published_proxy().is_none());
        let owner = Owner::new();
        let publication = owner.publication();
        assert!(permit.publish_to(owner, publication, |_| false).is_err());
        assert!(process.published_proxy().is_none());
        assert!(process.published_measurement().is_none());
        assert!(matches!(process.claim(), Err(InitRefusal::Abandoned)));
    }

    #[test]
    fn dropped_bootstrap_never_restores_another_claim() {
        let process: InitWitness<u8, OnceLock<u8>> = InitWitness::new();
        drop(process.claim().unwrap());
        assert!(matches!(process.claim(), Err(InitRefusal::Abandoned)));
        assert!(process.published_proxy().is_none());
    }

    #[test]
    fn installation_consumes_the_same_owner_and_its_exact_proxy() {
        let process = InitWitness::new();
        let owner = Box::new(Owner::new());
        let identity = std::ptr::from_ref(owner.as_ref());
        let publication = owner.publication();
        let mut installed = None;
        process
            .claim()
            .unwrap()
            .publish_to(owner, publication, |owner| {
                assert!(matches!(process.claim(), Err(InitRefusal::InProgress)));
                assert!(process.published_proxy().is_none());
                assert_eq!(std::ptr::from_ref(owner.as_ref()), identity);
                installed = Some(owner);
                true
            })
            .unwrap();
        let installed = installed.unwrap();
        assert!(Arc::ptr_eq(
            &process.published_proxy().unwrap(),
            &installed.proxy
        ));
        assert_eq!(Arc::strong_count(&installed.lifetime.0), 1);
        assert_eq!(Arc::strong_count(&installed.proxy), 1);
        assert!(matches!(process.claim(), Err(InitRefusal::Published)));
    }

    #[test]
    fn retired_runtime_denies_new_borrows_while_already_scheduled_work_can_finish() {
        let process = InitWitness::new();
        let owner = Owner::new();
        let publication = owner.publication();
        let mut installed = None;
        process
            .claim()
            .unwrap()
            .publish_to(owner, publication, |owner| {
                installed = Some(owner);
                true
            })
            .unwrap();
        let in_flight = process.published_proxy().unwrap();
        // An acquisition may itself still hold the lifetime allocation when
        // the owner goes away. It must not let a later callback borrow.
        let pinned_by_a_reader = Arc::clone(&installed.as_ref().unwrap().lifetime.0);
        drop(installed.take().unwrap());
        assert!(!pinned_by_a_reader.load(Ordering::Acquire));
        assert!(process.published_proxy().is_none());
        assert_eq!(*in_flight, 73);
        assert!(matches!(process.claim(), Err(InitRefusal::Published)));
    }

    #[test]
    fn measurement_publication_observes_late_install_in_the_same_owner_slot() {
        let process = InitWitness::new();
        let permit = process.claim().unwrap();
        let owner = Owner::new();
        let refs = owner.publication();
        let mut installed = None;
        permit
            .publish_to(owner, refs, |owner| {
                assert!(process.published_measurement().is_none());
                installed = Some(owner);
                true
            })
            .unwrap();
        let managed = installed.as_ref().unwrap();
        let slot = process.published_measurement().unwrap();
        assert!(Arc::ptr_eq(&slot, &managed.measurement));
        assert!(slot.get().is_none());
        managed.measurement.set(9).unwrap();
        assert_eq!(process.published_measurement().unwrap().get(), Some(&9));
        drop(installed.take().unwrap());
        assert!(process.published_measurement().is_none());
        assert_eq!(slot.get(), Some(&9));
    }

    #[test]
    fn competing_entries_create_only_one_authorized_publisher() {
        let process = InitWitness::new();
        let barrier = std::sync::Barrier::new(16);
        let claims = std::thread::scope(|threads| {
            (0..16)
                .map(|_| {
                    threads.spawn(|| {
                        barrier.wait();
                        process.claim().is_ok_and(|permit| {
                            let owner = Owner::new();
                            let publication = owner.publication();
                            permit.publish_to(owner, publication, |_| true).is_ok()
                        })
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|attempt| usize::from(attempt.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(claims, 1);
        assert!(matches!(process.claim(), Err(InitRefusal::Published)));
    }
}
