#!/usr/bin/env python3
"""Guard today's Android owner until replacement, never authorizing a NativeActivity cutover."""
import argparse
import json
from pathlib import Path
import re
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[4]
APP = "src-tauri/gen/android/app/src/main/"
KT = APP + "java/com/polaris2/app/"
MANIFEST = APP + "AndroidManifest.xml"
LIB = "src-tauri/src/lib.rs"
ANDROID_INIT = "src-tauri/src/android_product_init.rs"
SLINT_DESKTOP = "src-tauri/src/slint_desktop.rs"
PLATFORM_PATH = KT + "AndroidRuntimePaths.kt"
BOOTSTRAP_KOTLIN = KT + "AndroidUiProcessBootstrap.kt"
BOOTSTRAP_RUST = "src-tauri/src/android_ui_bootstrap.rs"
PROGUARD = "src-tauri/gen/android/app/proguard-rules.pro"
APPLICATION = KT + "vpn/PolarisApplication.kt"
PROBE_MANIFEST = "experiments/slint-skia/android/app/src/main/AndroidManifest.xml"
CONTENT_SAFE_INSETS = "platform/android-fold-geometry/src/main/java/io/polarisarch/platform/geometry/ContentSafeInsets.java"
ANDROID = "{http://schemas.android.com/apk/res/android}"


class InvalidHost(RuntimeError):
    pass


def require(condition, message):
    if not condition:
        raise InvalidHost(message)


def ordered(source, *markers):
    cursor = 0
    for marker in markers:
        cursor = source.find(marker, cursor)
        if cursor < 0:
            return False
        cursor += len(marker)
    return True


def attrs(element, expected):
    return all(element.get(ANDROID + key) == value for key, value in expected.items())


def verify(root, overrides=None):
    overrides = overrides or {}

    def source(path):
        return overrides[path] if path in overrides else (root / path).read_text(encoding="utf-8")

    def code(path):
        return re.sub(r"/\*.*?\*/|//[^\n]*", "", source(path), flags=re.S)

    app = ET.fromstring(source(MANIFEST)).find("application")
    require(app is not None and attrs(app, {"name": ".vpn.PolarisApplication", "backupAgent": ".PolarisBackupAgent"}), "Application/backup owner")
    require(ANDROID + "process" not in app.attrib and ANDROID + "directBootAware" not in app.attrib, "same process and storage domain")
    require(not app.findall("activity-alias") and set(a.get(ANDROID + "name") for a in app.findall("activity")) == {
        ".MainActivity", ".vpn.QuickConnectActivity",
    } and len(app.findall("activity")) == 2, "single official host; no alternate Activity")
    require(not any(m.get(ANDROID + "name") == "android.app.lib_name" for m in app.iter("meta-data")), "no second native entry library")

    def component(tag, name):
        matches = [e for e in app.findall(tag) if e.get(ANDROID + "name") == name]
        require(len(matches) == 1, "component ownership: " + name)
        require(ANDROID + "process" not in matches[0].attrib and ANDROID + "directBootAware" not in matches[0].attrib,
                "component shares original process and storage: " + name)
        return matches[0]

    def intent_filter(element, action, categories=()):
        filters = [
            f for f in element.findall("intent-filter")
            if any(a.get(ANDROID + "name") == action for a in f.findall("action"))
        ]
        return len(filters) == 1 and {c.get(ANDROID + "name") for c in filters[0].findall("category")} == set(categories)

    main = component("activity", ".MainActivity")
    require(attrs(main, {"launchMode": "singleTask", "exported": "true", "windowSoftInputMode": "adjustResize"})
            and intent_filter(main, "android.intent.action.MAIN",
                              ("android.intent.category.LAUNCHER", "android.intent.category.LEANBACK_LAUNCHER")),
            "existing sole handset and TV launcher")
    quick = component("activity", ".vpn.QuickConnectActivity")
    require(attrs(quick, {"exported": "false", "theme": "@android:style/Theme.NoDisplay"})
            and not quick.findall("intent-filter"), "QuickConnect remains private and not a launcher")
    vpn = component("service", ".vpn.PolarisVpnService")
    require(attrs(vpn, {"exported": "false", "foregroundServiceType": "systemExempted",
                        "permission": "android.permission.BIND_VPN_SERVICE"})
            and intent_filter(vpn, "android.net.VpnService"), "VPN Service ownership")
    tile = component("service", ".vpn.QuickTile")
    require(attrs(tile, {"exported": "true", "permission": "android.permission.BIND_QUICK_SETTINGS_TILE"})
            and intent_filter(tile, "android.service.quicksettings.action.QS_TILE"), "system Tile entry")
    boot = component("receiver", ".vpn.BootReceiver")
    require(attrs(boot, {"exported": "false"}) and intent_filter(boot, "android.intent.action.BOOT_COMPLETED"), "existing boot receiver")
    for suffix in ("Small", "Medium"):
        widget = component("receiver", ".vpn.QuickWidget" + suffix)
        require(attrs(widget, {"exported": "false"}) and intent_filter(widget, "android.appwidget.action.APPWIDGET_UPDATE"), "existing widget " + suffix)
    provider = component("provider", "androidx.core.content.FileProvider")
    require(attrs(provider, {"exported": "false", "grantUriPermissions": "true", "authorities": "${applicationId}.fileprovider"}), "existing private FileProvider")

    probe = ET.fromstring(source(PROBE_MANIFEST)).find("application")
    require(probe is not None and any(attrs(m, {"name": "android.app.lib_name", "value": "polaris_slint_android_probe"})
                                     for m in probe.iter("meta-data")), "probe library remains separate")
    owner = code(LIB)
    # tauri-build emits desktop only when CARGO_CFG_TARGET_OS is neither
    # android nor ios. Exempt exactly the desktop-custody constructor under
    # that predicate; count every other call, including any in a shared path.
    desktop_ctor = re.search(
        r"#\[cfg\(desktop\)\]\s*let desktop_product = desktop_runtime_permit\.start_product\(workspace\)\?;"
        r"\s*#\[cfg\(desktop\)\]\s*let app_runtime = desktop_product\.runtime\(\);",
        owner,
    )
    require(desktop_ctor is not None, "desktop custody AppRuntime must stay desktop-only")
    android_ctor = re.search(
        r'#\[cfg\(target_os = "android"\)\]\s*'
        r'let android_product = android_init_permit\.start_product\(android_profile\)\?;\s*'
        r'#\[cfg\(target_os = "android"\)\]\s*let app_runtime = android_product\.runtime\(\);',
        owner,
    )
    require(android_ctor is not None, "Android AppRuntime must be assembled through the claimed permit")
    ios_ctor = re.search(
        r'#\[cfg\(all\(not\(desktop\), not\(target_os = "android"\)\)\)\]\s*let app_runtime = \{\s*'
        r"runtime::core_paths::init_base_dir\(config_dir\.clone\(\)\);\s*"
        r"AppRuntime::new\(config_dir\)\?\s*\};",
        owner,
    )
    require(ios_ctor is not None, "non-Android mobile AppRuntime binding keeps its config root and cfg")
    require(
        ordered(owner, ".setup(move |app| {", desktop_ctor.group(), android_ctor.group(), ios_ctor.group(),
                "android_product.publish_to(", "app.manage(app_runtime)"),
        "mutually exclusive runtime bindings precede the single setup publisher",
    )
    owner_without_desktop = owner[:desktop_ctor.start()] + owner[desktop_ctor.end():]
    rust_prefix = "src-tauri/src/"
    sources = {p.relative_to(root).as_posix() for p in (root / rust_prefix).rglob("*.rs")}
    sources.update(path for path in overrides if path.startswith(rust_prefix) and path.endswith(".rs"))
    sites = {}
    for path in sources:
        parts = Path(path).parts[2:]
        if "tests" in parts or parts[-1] in {"tests.rs", "test_support.rs"}:
            continue
        text = owner_without_desktop if path == LIB else code(path)
        require(not re.search(r"\b(?:android_main|ANativeActivity_onCreate)\s*\(", text),
                "no alternate native entry in current product sources")
        count = len(re.findall(r"\bAppRuntime\s*::\s*new\b", text))
        if count:
            sites[path] = count
    require(sites == {LIB: 1, SLINT_DESKTOP: 1, ANDROID_INIT: 1}
            and owner.count("app.manage(app_runtime)") == 1,
            "one official AppRuntime constructor and publisher")
    runtime_publish = "android_product.publish_to(|owner|app.manage(owner))?"
    require(
        owner.count("android_product_init::claim()") == 1
        and re.sub(r"\s+", "", owner).count(runtime_publish) == 1
        and ordered(
            owner_without_desktop, "android_tls::assert_ready_before_any_https()",
            "StartupAction::Run { hidden } => hidden,", "android_product_init::claim()",
            "let builder = tauri::Builder::default()", "android_bridge::init()",
            "let android_profile = android_product_init::AndroidStartupProfile::from_app_config_dir(",
            "let config_dir = android_profile.root().to_path_buf();", "android_ui_bootstrap::compare_legacy_config_root(&config_dir)", android_ctor.group(),
            "recover_system_proxy_on_startup()", "spawn_warp_drain(", "set_error_emitter(",
            "android_product.publish_to(",
            "scheduler.start(app.handle().clone())",
        ),
        "process initialization must claim before setup and publish only from the real owner receipt",
    )
    witness = code(ANDROID_INIT)
    require(
        ordered(witness, "impl AndroidInitPermit", "fn start_product(", "self,", "profile: AndroidStartupProfile,",
                "let config_dir = profile.into_root();", "core_paths::init_base_dir(config_dir.clone())", "AppRuntime::new(config_dir)?",
                "Ok(StartingAndroidProduct {", "permit: self,", "runtime,",
                "impl StartingAndroidProduct", "fn runtime(&self) -> &AppRuntime", "&self.runtime",
                "let Self { permit, runtime } = self;", "permit.0.publish_to(runtime, refs, install)")
        and "tauri::" not in witness,
        "claimed Android permit owns the assembled product and hands off that exact runtime",
    )
    runtime = code("src-tauri/src/runtime.rs")
    require(
        "refs: OnceLock<PublishedRefs<T, M>>" in witness
        and "runtime_lifetime: Weak<AtomicBool>" in witness and "proxy: Weak<T>" in witness
        and "measurement: Weak<M>" in witness
        and "AppHandle" not in witness and "PluginHandle" not in witness
        and ordered(witness, "impl Drop for AndroidPublicationLifetime", "self.0.store(false, Ordering::Release)")
        and ordered(witness, "fn borrow_if_live<U>", "self.runtime_lifetime.upgrade()?",
                    "!runtime_lifetime.load(Ordering::Acquire)", "value.upgrade()")
        and ordered(witness, "fn published(&self)", "self.phase.load(Ordering::Acquire) != PUBLISHED",
                    "self.refs.get()")
        and ordered(witness, "fn published_proxy(&self)", "self.published()?", "refs.borrow_if_live(&refs.proxy)")
        and ordered(witness, "fn published_measurement(&self)", "self.published()?",
                    "refs.borrow_if_live(&refs.measurement)")
        and ordered(witness, "fn publish_to<U>", "if !install(owner)", ".set(refs)",
                    "self.0.phase.store(PUBLISHED, Ordering::Release)")
        and ordered(witness, "let refs = PublishedRefs::new(", "runtime.android_publication_lifetime()",
                    "&runtime.proxy", "&runtime.measurement_scheduler", "permit.0.publish_to(runtime, refs, install)")
        and re.search(r'pub struct AppRuntime \{\s*#\[cfg\(target_os = "android"\)\]\s*android_publication_lifetime:', runtime)
        and "android_publication_lifetime: Default::default()" in runtime
        and "&self.android_publication_lifetime" in runtime,
        "process proxy borrow requires its managed runtime lifetime and successful publication",
    )
    require(
        ordered(witness, "enum MeasurementLifecycle", "fn measurement_lifecycle(",
                "PRODUCT_INIT.published_measurement()", "owner.get()", "match event",
                "MeasurementLifecycle::Resumed => scheduler.on_resumed()",
                "MeasurementLifecycle::Suspended => scheduler.on_suspended()")
        and ordered(owner, "event: tauri::WindowEvent::Resumed,", 'if label == "main"',
                    "scheduler.on_resume(app_handle.clone())",
                    "android_product_init::measurement_lifecycle(",
                    "android_product_init::MeasurementLifecycle::Resumed,")
        and ordered(owner, "event: tauri::WindowEvent::Suspended,", 'if label == "main"',
                    "android_product_init::measurement_lifecycle(",
                    "android_product_init::MeasurementLifecycle::Suspended,")
        and owner.count("android_product_init::measurement_lifecycle(") == 2,
        "only the official Android main window delivers published measurement lifecycle receipts",
    )
    require('#[cfg(all(desktop, feature = "slint-desktop-host"))]' in source(LIB)
            and re.search(r'#\[cfg\(all\(desktop, feature = "slint-desktop-host"\)\)\]\s*pub mod slint_desktop;', source(LIB)),
            "desktop isolated AppRuntime cannot enter Android")
    desktop_claim = re.search(
        r"#\[cfg\(desktop\)\]\s*let desktop_runtime_permit = desktop_runtime_init::claim\(\)\?;",
        owner,
    )
    desktop_publish = re.search(
        r"#\[cfg\(desktop\)\]\s*desktop_product\.publish_to\(\s*\|owner\| app\.manage\(owner\),"
        r"\s*\|exit_cleanup\| \{\s*install_window_lifecycle\(\);\s*app\.manage\(exit_cleanup\)\s*\},\s*\)\?;",
        owner,
    )
    mobile_publish = re.search(
        r'#\[cfg\(all\(not\(desktop\), not\(target_os = "android"\)\)\)\]\s*let _ = app\.manage\(app_runtime\);',
        owner,
    )
    require(
        re.search(r"#\[cfg\(desktop\)\]\s*mod desktop_runtime_init;", owner)
        and desktop_claim is not None and desktop_publish is not None and mobile_publish is not None
        and ordered(owner, "let config_dir = workspace.root().to_path_buf();",
                    desktop_claim.group(), desktop_ctor.group(), desktop_publish.group(),
                    mobile_publish.group(), "app.manage(exit_lifecycle::ExitCleanupState::default());",
                    "scheduler.start(app.handle().clone())")
        and ordered(code("src-tauri/src/desktop_runtime_init.rs"), "fn start_product(",
                    "AppRuntime::start_admitted_desktop_product(workspace)", "ExitCleanupState::default,")
        and ordered(code("src-tauri/src/desktop_runtime_init.rs"), "fn publish_to(",
                    "self.permit.publish_checked(||", "if !install_runtime(self.runtime)",
                    "if !install_exit(self.exit)")
        and ordered(code("src-tauri/src/desktop_runtime_init.rs"), "fn publish_checked(",
                    "self.slot.phase.store(HANDOFF, Ordering::Release);", "install()?;", "self.publish(());"),
        "desktop process claim follows workspace admission and uses the actual publisher receipt",
    )
    _, isolated_start, isolated_tail = code(SLINT_DESKTOP).partition("pub fn isolated()")
    isolated, isolated_end, _ = isolated_tail.partition("pub fn isolated_profile_path(")
    require(isolated_start and isolated_end
            and ordered(isolated, "let desktop_runtime_permit = desktop_runtime_init::claim()?",
                        "let profile = tempfile::Builder::new()",
                        "let workspace = StagingDesktopWorkspace::admit_fresh_staging(root)",
                        "let runtime = workspace.start_runtime(AppRuntime::new)?",
                        "let owner = Self(Arc::new(IsolatedDesktopRuntime", "_profile: profile",
                        "Ok(desktop_runtime_permit.publish(owner))")
            and isolated.count("AppRuntime::new") == 1
            and "InstalledDesktopWorkspace" not in isolated,
            "desktop isolated runtime requires the existing guarded workspace custody")
    quick_source = code("src-tauri/src/runtime/proxy/quick_connect.rs")
    android_quick = re.search(
        r'#\[cfg\(target_os = "android"\)\]\s*pub\(crate\) fn quick_controls_ready\(\) \{(.*?)'
        r'#\[cfg\(target_os = "ios"\)\]\s*pub\(crate\) fn quick_controls_ready',
        quick_source,
        flags=re.S,
    )
    require(
        re.search(r'#\[cfg\(target_os = "android"\)\]\s*runtime::proxy::quick_controls_ready\(\);', owner)
        and owner.count("runtime::proxy::quick_controls_ready();") == 1
        and ordered(owner, "android_product.publish_to(", "runtime::proxy::quick_controls_ready();",
                    "runtime::startup_tasks::spawn(app.handle().clone())")
        and re.search(r'#\[cfg\(target_os = "ios"\)\]\s*runtime::proxy::quick_controls_ready\(app.handle\(\)\);', owner)
        and android_quick is not None
        and ordered(android_quick.group(1),
                    "android_product_init::published_proxy()", "return;",
                    "tauri::async_runtime::spawn", "proxy.push_pending_changes();",
                    "proxy.adopt_system_core().await;", "super::android_bridge::system_start_phase().await;")
        and "AppHandle" not in android_quick.group(1)
        and "app.state" not in android_quick.group(1),
        "Android quick controls must enqueue from the published owner before explicit widget replay",
    )
    require(ordered(code(APPLICATION), "AndroidNativeAdmissionGate.bootstrap(this)", "BundledRules.prepare(this)",
                    "PolarisTls.initPlatformVerifier(this)", "AndroidUiProcessBootstrap.publish(this)",
                    'Thread({ ensureSetup() }, "polaris-libbox-setup").start()',
                    "QuickControls.refresh()"), "Application's pre-Activity setup remains independent")
    require('System.loadLibrary("polaris_lib")' in code(KT + "PolarisTls.kt"), "TLS binding uses the official Rust library")
    bootstrap = code(BOOTSTRAP_KOTLIN)
    require("registerConfigRoot(AndroidRuntimePaths.configRoot(context).path)" in bootstrap
            and re.search(r"@JvmStatic\s+private external fun registerConfigRoot\(path: String\): Boolean", bootstrap)
            and "System.loadLibrary" not in bootstrap,
            "UI bootstrap uses the ready official library and shared root")
    require('jni_mangle("com.polaris2.app.AndroidUiProcessBootstrap", "registerConfigRoot")' in code(BOOTSTRAP_RUST),
            "UI bootstrap JNI class and method match")
    require(re.search(r"-keep class com\.polaris2\.app\.AndroidUiProcessBootstrap\s*\{\s*native boolean registerConfigRoot\(java\.lang\.String\);", source(PROGUARD)),
            "UI bootstrap JNI name retained")
    require(ordered(owner, "logging::init(&config_dir)", "android_ui_bootstrap::compare_legacy_config_root(&config_dir)", "android_init_permit.start_product(android_profile)?"),
            "UI bootstrap compares the existing root before constructing the one runtime")
    window = owner.split("fn create_main_window(", 1)[1].split("\n}\n", 1)[0]
    desktop_effects = re.search(
        r'#\[cfg\(not\(any\(target_os = "linux", target_os = "android"\)\)\)\]\s*'
        r'let apply_effects = \{(.*?)\n    \};',
        window, flags=re.S,
    )
    require(desktop_effects is not None
            and desktop_effects.group(1).count(".app_config_dir()") == window.count(".app_config_dir()") == 1
            and desktop_effects.group(1).count("read_config_raw(") == window.count("read_config_raw(") == 1,
            "Android window creation must not resolve or reread the profile for desktop effects")
    activity = code(KT + "MainActivity.kt")
    android_back = code(KT + "AndroidRootBack.kt")
    require(
        ordered(activity, "private fun installBackNavBridge(webView: WebView)",
                'WebViewCompat.addWebMessageListener(webView, BACK_NAV_BRIDGE, setOf("*")) { source, _, _, isMainFrame, _ ->',
                "if (isMainFrame && lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))",
                "AndroidRootBack.background(this, source, webViewTarget)")
        and "moveTaskToBack(" not in activity
        and ordered(android_back, "source !== currentSurface || activity.isFinishing || activity.isDestroyed",
                    "source.windowToken ?: return", "sourceWindow !== activity.window.peekDecorView()?.windowToken",
                    "activity.moveTaskToBack(true)")
        and android_back.count("activity.moveTaskToBack(") == 1
        and "tauri" not in android_back and "androidx" not in android_back,
        "only the current live Activity surface may deliver a committed top-frame Back result",
    )
    target = activity.split("private fun showLaunchBrand(", 1)[-1].split("override fun onWebViewCreate(", 1)
    curtain_owner = code(KT + "AndroidLaunchCurtainOwner.kt")
    require(
        len(target) == 2 and ordered(target[0],
                    "decor.addView(brand)",
                    "val generation = launchCurtain.begin(webView) {",
                    "if (brand.parent === decor) decor.removeView(brand)",
                    "document.addEventListener('DOMContentLoaded'",
                    "const observer = new MutationObserver(check);",
                    "window.polarisFirstFrame.postMessage('ready');",
                    "WebViewCompat.addWebMessageListener(webView, \"polarisFirstFrame\", setOf(\"*\"))",
                    "if (!mainFrame || view !== webViewTarget) return@addWebMessageListener",
                    "if (brand.parent !== decor) return@addWebMessageListener",
                    "val drawable = launchCurtain.requestDrawable(generation, view) ?: return@addWebMessageListener",
                    "view.postVisualStateCallback(0L, object : WebView.VisualStateCallback() {",
                    "override fun onComplete(requestId: Long) {",
                    "if (view !== webViewTarget || brand.parent !== decor) return",
                    "drawable.complete(view)")
        and "findViewById<View>(R.id.launch_brand)" not in target[0]
        and target[1].split("webViewTarget = webView", 1)[0].count("showLaunchBrand(webView)") == 1
        and ordered(activity, "override fun onDestroy() {", "launchCurtain.revoke()", "webViewTarget = null", "super.onDestroy()")
        and ordered(curtain_owner, "fun begin(renderer: R, detach: () -> Unit)", "val previous = current",
                    "val next = Generation(renderer, detach)", "current = next", "previous?.detach?.invoke()",
                    "fun requestDrawable(", "if (!isCurrent(generation, renderer)) return null",
                    "return DrawableReceipt { drawnBy -> complete(generation, drawnBy) }",
                    "current === generation && generation.renderer === renderer",
                    "private fun complete(", "if (!isCurrent(generation, renderer)) return false", "current = null",
                    "generation.detach()", "return true", "fun revoke()", "val previous = current", "current = null",
                    "previous?.detach?.invoke()"),
        "launch brand needs drawable state from the current Android renderer",
    )
    fold_owner = code(KT + "FoldViewport.kt")
    fold_wire = code(KT + "AndroidFoldWebViewport.kt")
    fold_edge = code(KT + "AndroidUiEnvironment.kt")
    require(
        ordered(activity, "private fun publishFoldViewport(webView: WebView)",
                "webView !== webViewTarget || !webView.isAttachedToWindow", "currentFoldWindow()",
                "webView.getLocationInWindow(origin)", "foldViewport.frameFor(current, view, isInMultiWindowMode) ?: return",
                "val geometry = AndroidFoldWebViewport.geometry(frame)", "foldViewport.markReported(frame.window)",
                "val side = AndroidUiEnvironment.portraitBottomSide(frame.window, resources.configuration.orientation)",
                "val sequence = ++foldViewportSequence", "AndroidFoldWebViewport.script(geometry, side, sequence)",
                "webView.evaluateJavascript(js, null)", "foldViewportScript?.remove()",
                'foldViewportScript = WebViewCompat.addDocumentStartJavaScript(webView, js, setOf("*"))')
        and ordered(fold_wire, "for (feature in frame.regions)", "frame.windowAspectRatio",
                    'window.__polarisAndroidViewport?.sequence > sequence',
                    "window.__polarisAndroidViewport = {value, sequence};",
                    "window.dispatchEvent(new Event('polaris-android-viewport-change'));")
        and ordered(fold_edge, "fun portraitBottomSide(window: FoldWindow, orientation: Int)",
                    "if (orientation != Configuration.ORIENTATION_LANDSCAPE) return null", "when (window.rotation)",
                    "Surface.ROTATION_90 -> AndroidPortraitBottomSide.Right",
                    "Surface.ROTATION_270 -> AndroidPortraitBottomSide.Left", "else -> null")
        and ordered(fold_owner, "fun frameFor(", "if (surface.width <= 0 || surface.height <= 0) return null",
                    "FoldSurfaceFrame(current, surface, regionsFor(current, surface), multiWindow)")
        and ordered(activity, "ViewCompat.setOnApplyWindowInsetsListener(host)", "val bars = ContentSafeInsets.read(insets)",
                    "publishSafeArea(webView, bars, view.resources.displayMetrics.density)", "ViewCompat.onApplyWindowInsets(view, insets)"),
        "Android Fold projection must come from the current attached surface; the original insets dispatch is separate",
    )
    require(
        re.search(r"return windowInsets\.getInsets\(\s*WindowInsetsCompat\.Type\.systemBars\(\)\s*\|\s*"
                  r"WindowInsetsCompat\.Type\.displayCutout\(\)\s*\);", code(CONTENT_SAFE_INSETS)),
        "Android shared content safe insets must union system bars and cutout, without IME",
    )
    wry = code("vendor/wry/src/android/kotlin/WryActivity.kt")
    require("class MainActivity : TauriActivity()" in code(KT + "MainActivity.kt")
            and wry.count("Rust.onFirstActivityCreate()") == 1
            and ordered(wry, "object WryLifecycleObserver : DefaultLifecycleObserver",
                        "override fun onCreate(owner: LifecycleOwner)", "Rust.onFirstActivityCreate()",
                        "abstract class WryActivity", "Rust.onCreate(this)",
                        "ProcessLifecycleOwner.get().lifecycle.addObserver(WryLifecycleObserver)",
                        "override fun onDestroy()", "Rust.onDestroy(this)")
            and "removeObserver(WryLifecycleObserver)" not in wry,
            "baseline Wry entry must be a process observer, not an Activity restart")

    require('app_dir(AppDirectory::Config, || self.call_resolve("getConfigDir"))'
            in code("vendor/tauri/src/path/android.rs"), "current Rust Android path adapter")
    require(ordered(code("vendor/tauri/mobile/android/src/main/java/app/tauri/PathPlugin.kt"),
                    "fun getConfigDir", "activity.dataDir.absolutePath"), "platform private data root")
    for file in ("src-tauri/tauri.conf.json", "src-tauri/tauri.android.conf.json"):
        require("appDirectoriesOverride" not in json.loads(source(file)).get("app", {}), "checked-in app config root must not redirect")
    require(re.search(r'app_config_dir\(\)\s*\.map\(\|p\| p\.join\("polaris"\)\)', owner), "Rust existing config subdirectory")
    require(
        re.search(r'#\[cfg\(target_os = "android"\)\]\s*let android_profile = '
                  r'android_product_init::AndroidStartupProfile::from_app_config_dir\(\s*'
                  r'app\.path\(\)\.app_config_dir\(\),\s*\|e\| log::warn!\(', owner)
        and ordered(witness, "fn from_app_config_dir<E>", 'Ok(directory) => AndroidStartupProfilePath::Resolved(directory.join("polaris"))',
                    "Err(error) => {", "report_failure(error);", "AndroidStartupProfilePath::LegacyWorkingDirectory")
        and 'const LEGACY_ANDROID_CONFIG_ROOT: &str = "./polaris";' in witness
        and 'AndroidStartupProfilePath::LegacyWorkingDirectory=>{Path::new(LEGACY_ANDROID_CONFIG_ROOT)}' in re.sub(r"\s+", "", witness)
        and 'AndroidStartupProfilePath::LegacyWorkingDirectory=>{PathBuf::from(LEGACY_ANDROID_CONFIG_ROOT)}' in re.sub(r"\s+", "", witness)
        and "android_ui_bootstrap" not in witness,
        "Android's profile decision must use the real resolver's outcome, never the observation receipt",
    )
    require('const val RUST_CONFIG_SUBDIR = "polaris"' in code(PLATFORM_PATH)
            and "fun configRoot(context: Context): File = File(context.dataDir, RUST_CONFIG_SUBDIR)" in code(PLATFORM_PATH),
            "native root must use the same internal directory without alternate paths")
    for file, token in (
        ("SystemStart.kt", "RUST_RUNTIME_CONFIG_FILE"),
        ("AndroidNativeAdmission.kt", "REQUIRED_MARKER"),
        ("NativeReconnectNotice.kt", "FILE_NAME"),
    ):
        require(f"File(AndroidRuntimePaths.configRoot(context), {token})" in code(KT + "vpn/" + file),
                "shared root consumer: " + file)
    ui_reads = code("src-tauri/src/ui_read.rs")

    def compact(path):
        return re.sub(r"\s+", "", code(path))

    runtime_read = ui_reads.split("async fn runtime_snapshot(&self)", 1)[-1]
    require(re.search(r"pub\(crate\) struct UiReadDispatch<'a>\s*\{\s*owner: &'a AppRuntime,\s*\}", ui_reads)
            and "fn from_owner(owner: &'a AppRuntime) -> Self" in ui_reads
            and "fn config_snapshot(&self)" in ui_reads
            and "async fn runtime_snapshot(&self)" in ui_reads
            and ordered(runtime_read, "let config = self.owner.config();",
                        "let proxy = self.owner.proxy();", "proxy.refresh_native_auto_observation().await;"),
            "UI dispatcher only borrows one existing owner")
    proxy_reads = compact("src-tauri/src/commands/proxy.rs")
    status = proxy_reads.partition("pubasyncfnproxy_get_status(")[2].partition(
        "pub(crate)usecrate::ui_read::proxy_status_response;")[0]
    read_binding = "letread=crate::ui_read::UiReadDispatch::from_owner(state.inner());"
    android_read = 'let_=app;letresponse=read.runtime_snapshot().await;'
    require("UiReadDispatch::from_owner(state.inner()).config_snapshot()" in compact("src-tauri/src/commands/config.rs")
            and status.startswith("app:AppHandle,state:State<'_,AppRuntime>,)->Result<ApiResponse<ProxyStatus>,()>{"
                                  + read_binding + '#[cfg(target_os="ios")]{')
            and status.count("UiReadDispatch::from_owner(") == 1
            and status.count(".runtime_snapshot().await") == 1
            and status.partition('#[cfg(not(target_os="ios"))]{')[2].startswith(android_read)
            and ordered(status, read_binding, android_read, "state.proxy.adopt_system_core().await")
            and "UiReadDispatch::from_owner(state.inner()).pending_summary()" in proxy_reads,
            "current UI reads dispatch from managed AppRuntime")
    require(ordered(ui_reads, "fn config_snapshot(&self)", "run_startup_maintenance_once(config)",
                    "self.with_loaded_config(", "apply_frontend_view(&mut cfg)")
            and "self.owner.config().load_full().map(project)" in ui_reads,
            "retain product maintenance before shared startup projection")
    slint_reads = compact(SLINT_DESKTOP)
    slint_owner = "UiReadDispatch::from_owner(&self.0.runtime)"
    slint_home = slint_reads.partition("pubasyncfnhome_snapshot_with_exit_scope(")[2].partition(
        "pubfnhome_core_generation(")[0]
    require(slint_reads.count(slint_owner + ".with_loaded_config(") == 1
            and ".config_snapshot()" not in slint_reads
            and slint_reads.count(slint_owner + ".runtime_snapshot().await") == 1
            and slint_reads.count(".runtime_snapshot().await") == 1
            and ordered(slint_home, "letowner=" + slint_owner + ";",
                        "letproxy=self.0.runtime.proxy();",
                        "letreceipt=owner.published_desktop_home_status().await;",
                        "proxy.published_native_home_exit(status.main_generation)")
            and slint_reads.count(".published_desktop_home_status().await") == 1
            and ".refresh_native_auto_observation(" not in slint_home
            and slint_reads.count(slint_owner + ".pending_banner_if_changed(cursor)") == 1
            and slint_reads.count(slint_owner + ".bundled_core_display_version()") == 1
            and slint_reads.count("UiReadDispatch::from_owner(") == 5,
            "existing Slint proof uses the same single-owner query seam")
    # The mounted view may retry a busy published status, not refresh Core or
    # fetch management status. Keep the ordinary product/status query above.
    passive_home = re.split(r"#\[cfg\(|pub\(crate\)asyncfn", re.sub(r"\s+", "", ui_reads).partition(
        "asyncfnpublished_desktop_home_status(&self)->ApiResponse<ProxyStatus>{")[2], maxsplit=1)[0]
    require(re.fullmatch(
                r'letproxy=self\.owner\.proxy\(\);letmutresponse=proxy_status_response\(proxy\);'
                r'for_in0\.\.\d+\{ifresponse\.code\.as_deref\(\)!=Some\("PROXY_STATUS_WRITER_BUSY"\)'
                r'\{break;\}tokio::time::sleep\(std::time::Duration::from_millis\(\d+\)\)\.await;'
                r'response=proxy_status_response\(proxy\);\}response\}', passive_home)
            and ordered(ui_reads, "fn proxy_status_response(proxy: &ProxyRuntime)",
                        "match proxy.status_with_owned_stop_context()", "ApiResponse::ok(status)"),
            "mounted Slint Home reads only the published status from the existing owner")
    native_launcher = compact("experiments/slint-skia/native-app/src/main.rs")
    require(native_launcher.count("host.prepare_isolated_appearance()") == 1
            and "host.config()" not in native_launcher
            and "host.appearance()" not in native_launcher,
            "first native frame loads only the typed isolated appearance")


def negative_tests(root):
    mutants = [
        (MANIFEST, "</application>", '<activity android:name=".OtherNativeActivity" /></application>',
         "single official host"),
        (MANIFEST, "</application>", '<meta-data android:name="android.app.lib_name" android:value="polaris_slint_android_probe" /></application>',
         "no second native entry library"),
        (MANIFEST, 'android:foregroundServiceType="systemExempted"', 'android:foregroundServiceType="dataSync"',
         "VPN Service ownership"),
        (MANIFEST, 'android:name=".vpn.BootReceiver"', 'android:name=".vpn.BootReceiver" android:process=":boot"',
         "component shares original process"),
        (LIB, "app.manage(app_runtime);", "app.manage(app_runtime);\n let _ = AppRuntime::new(config_dir);",
         "one official AppRuntime"),
        (LIB, "runtime::core_paths::init_base_dir(config_dir.clone());", "",
         "non-Android mobile AppRuntime binding"),
        (LIB, "#[cfg(desktop)]\n            let desktop_product = desktop_runtime_permit.start_product",
         '#[cfg(any(desktop, target_os = "android"))]\n            let desktop_product = desktop_runtime_permit.start_product',
         "desktop custody AppRuntime must stay desktop-only"),
        (LIB, '#[cfg(all(not(desktop), not(target_os = "android")))]\n            let app_runtime = {',
         "            let app_runtime = {", "non-Android mobile AppRuntime binding"),
        (LIB, "let read_saved_config = || {",
         "let shadow = AppRuntime::new(config_dir.clone())?;\n            let read_saved_config = || {",
         "one official AppRuntime"),
        (LIB, '#[cfg(not(any(target_os = "linux", target_os = "android")))]\n    let apply_effects =',
         '#[cfg(not(target_os = "linux"))]\n    let apply_effects =',
         "Android window creation must not resolve or reread the profile"),
        (LIB, "let mut window_config = app", "let another_root = app.path().app_config_dir();\n    let mut window_config = app",
         "Android window creation must not resolve or reread the profile"),
        (KT + "MainActivity.kt", "if (isMainFrame && lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))",
         "if (lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))", "committed top-frame Back result"),
        (KT + "MainActivity.kt", "AndroidRootBack.background(this, source, webViewTarget)",
         "AndroidRootBack.background(this, source, source)", "committed top-frame Back result"),
        (KT + "AndroidRootBack.kt", "sourceWindow !== activity.window.peekDecorView()?.windowToken", "false",
         "committed top-frame Back result"),
        (KT + "MainActivity.kt", "webView !== webViewTarget || !webView.isAttachedToWindow",
         "!webView.isAttachedToWindow", "Fold projection must come from the current attached surface"),
        (KT + "MainActivity.kt", "if (!mainFrame || view !== webViewTarget) return@addWebMessageListener\n      if (brand.parent !== decor)",
         "if (view !== webViewTarget) return@addWebMessageListener\n      if (brand.parent !== decor)", "launch brand needs drawable state from the current Android renderer"),
        (KT + "MainActivity.kt", "view.postVisualStateCallback(0L, object : WebView.VisualStateCallback() {",
         "view.post { object : WebView.VisualStateCallback() {", "launch brand needs drawable state from the current Android renderer"),
        (KT + "MainActivity.kt", "drawable.complete(view)",
         "decor.removeView(brand)", "launch brand needs drawable state from the current Android renderer"),
        (KT + "MainActivity.kt", "if (view !== webViewTarget || brand.parent !== decor) return\n          drawable.complete",
         "if (view !== webViewTarget) return\n          drawable.complete", "launch brand needs drawable state from the current Android renderer"),
        (KT + "MainActivity.kt", "val drawable = launchCurtain.requestDrawable(generation, view) ?: return@addWebMessageListener",
         "val drawable = fallbackDrawable", "launch brand needs drawable state from the current Android renderer"),
        (KT + "AndroidLaunchCurtainOwner.kt", "if (!isCurrent(generation, renderer)) return null",
         "if (false) return null", "launch brand needs drawable state from the current Android renderer"),
        (KT + "MainActivity.kt", "launchCurtain.revoke()",
         "Unit", "launch brand needs drawable state from the current Android renderer"),
        (KT + "MainActivity.kt", "const observer = new MutationObserver(check);",
         "check();", "launch brand needs drawable state from the current Android renderer"),
        (KT + "AndroidLaunchCurtainOwner.kt", "current === generation && generation.renderer === renderer",
         "generation.renderer === renderer", "launch brand needs drawable state from the current Android renderer"),
        (KT + "AndroidLaunchCurtainOwner.kt", "current = null\n    generation.detach()\n    return true",
         "generation.detach()\n    return true", "launch brand needs drawable state from the current Android renderer"),
        (KT + "AndroidLaunchCurtainOwner.kt", "current = next\n    previous?.detach?.invoke()",
         "current = next", "launch brand needs drawable state from the current Android renderer"),
        (KT + "MainActivity.kt", "if (brand.parent === decor) decor.removeView(brand)",
         "decor.findViewById<View>(R.id.launch_brand)?.let { decor.removeView(it) }",
         "launch brand needs drawable state from the current Android renderer"),
        (KT + "FoldViewport.kt", "FoldSurfaceFrame(current, surface, regionsFor(current, surface), multiWindow)",
         "FoldSurfaceFrame(current, surface, emptyList(), multiWindow)", "Fold projection must come from the current attached surface"),
        (KT + "MainActivity.kt", "AndroidUiEnvironment.portraitBottomSide(frame.window, resources.configuration.orientation)",
         "AndroidUiEnvironment.portraitBottomSide(previousWindow, resources.configuration.orientation)",
         "Fold projection must come from the current attached surface"),
        (KT + "AndroidUiEnvironment.kt", "Surface.ROTATION_90 -> AndroidPortraitBottomSide.Right",
         "Surface.ROTATION_90 -> AndroidPortraitBottomSide.Left",
         "Fold projection must come from the current attached surface"),
        (KT + "AndroidFoldWebViewport.kt", "window.__polarisAndroidViewport?.sequence > sequence",
         "window.__polarisAndroidViewport?.sequence < sequence",
         "Fold projection must come from the current attached surface"),
        (CONTENT_SAFE_INSETS, "systemBars() | WindowInsetsCompat.Type.displayCutout()",
         "systemBars()", "Android shared content safe insets"),
        (CONTENT_SAFE_INSETS, "systemBars() | WindowInsetsCompat.Type.displayCutout()",
         "systemBars() | WindowInsetsCompat.Type.displayCutout() | WindowInsetsCompat.Type.ime()",
         "Android shared content safe insets"),
        (PLATFORM_PATH, "context.dataDir", "context.filesDir", "native root must use"),
        (KT + "vpn/AndroidNativeAdmission.kt", "AndroidRuntimePaths.configRoot(context)", "context.filesDir",
         "shared root consumer"),
        (APPLICATION, "AndroidUiProcessBootstrap.publish(this)", "",
         "Application's pre-Activity setup"),
        (BOOTSTRAP_KOTLIN, "AndroidRuntimePaths.configRoot(context).path", "context.filesDir.path",
         "UI bootstrap uses the ready official library and shared root"),
        (BOOTSTRAP_RUST, '"registerConfigRoot"', '"renamedCapability"',
         "UI bootstrap JNI class and method match"),
        (PROGUARD, "native boolean registerConfigRoot(java.lang.String);", "",
         "UI bootstrap JNI name retained"),
        ("src-tauri/src/ui_read.rs", "owner: &'a AppRuntime,", "owner: &'a AppRuntime, spare: ProxyRuntime,",
         "UI dispatcher only borrows one existing owner"),
        ("src-tauri/src/ui_read.rs", "let proxy = self.owner.proxy();\n        proxy.refresh_native_auto_observation().await;",
         "let proxy = other_profile.proxy();\n        proxy.refresh_native_auto_observation().await;",
         "UI dispatcher only borrows one existing owner"),
        ("src-tauri/src/commands/proxy.rs", "let read = crate::ui_read::UiReadDispatch::from_owner(state.inner());",
         "let read = crate::ui_read::UiReadDispatch::from_owner(other_profile());",
         "current UI reads dispatch from managed AppRuntime"),
        ("src-tauri/src/commands/proxy.rs", "let response = read.runtime_snapshot().await;",
         "let response = other_read.runtime_snapshot().await;",
         "current UI reads dispatch from managed AppRuntime"),
        ("src-tauri/src/commands/proxy.rs", "let response = read.runtime_snapshot().await;",
         "let other = crate::ui_read::UiReadDispatch::from_owner(other_profile());"
         "\n        let response = other.runtime_snapshot().await;",
         "current UI reads dispatch from managed AppRuntime"),
        ("src-tauri/src/commands/proxy.rs", "UiReadDispatch::from_owner(state.inner()).pending_summary()",
         "UiReadDispatch::from_owner(other_profile()).pending_summary()", "current UI reads dispatch from managed AppRuntime"),
        (SLINT_DESKTOP, "UiReadDispatch::from_owner(&self.0.runtime)\n                .runtime_snapshot()",
         "UiReadDispatch::from_owner(other_profile())\n                .runtime_snapshot()",
         "existing Slint proof uses the same single-owner query seam"),
        (SLINT_DESKTOP, "let owner = UiReadDispatch::from_owner(&self.0.runtime);",
         "let owner = UiReadDispatch::from_owner(other_profile());",
         "existing Slint proof uses the same single-owner query seam"),
        (SLINT_DESKTOP, "let receipt = owner.published_desktop_home_status().await;",
         "let receipt = owner.runtime_snapshot().await;",
         "existing Slint proof uses the same single-owner query seam"),
        (SLINT_DESKTOP, "let receipt = owner.published_desktop_home_status().await;",
         "proxy.refresh_native_auto_observation().await; let receipt = owner.published_desktop_home_status().await;",
         "existing Slint proof uses the same single-owner query seam"),
        ("src-tauri/src/ui_read.rs", "published_desktop_home_status(&self) -> ApiResponse<ProxyStatus> {\n        let proxy = self.owner.proxy();",
         "published_desktop_home_status(&self) -> ApiResponse<ProxyStatus> {\n        let proxy = other_profile.proxy();",
         "mounted Slint Home reads only the published status from the existing owner"),
        ("src-tauri/src/ui_read.rs", "published_desktop_home_status(&self) -> ApiResponse<ProxyStatus> {\n        let proxy = self.owner.proxy();",
         "published_desktop_home_status(&self) -> ApiResponse<ProxyStatus> {\n        let proxy = self.owner.proxy();\n        proxy.refresh_native_auto_observation().await;",
         "mounted Slint Home reads only the published status from the existing owner"),
        (SLINT_DESKTOP, "UiReadDispatch::from_owner(&self.0.runtime).pending_banner_if_changed(cursor)",
         "UiReadDispatch::from_owner(other_profile()).pending_banner_if_changed(cursor)",
         "existing Slint proof uses the same single-owner query seam"),
        (SLINT_DESKTOP, "UiReadDispatch::from_owner(&self.0.runtime).bundled_core_display_version()",
         "UiReadDispatch::from_owner(other_profile()).bundled_core_display_version()",
         "existing Slint proof uses the same single-owner query seam"),
        (SLINT_DESKTOP, "let baseline = UiReadDispatch::from_owner(&self.0.runtime).bundled_core_display_version();",
         "let baseline = UiReadDispatch::from_owner(&self.0.runtime).bundled_core_display_version();"
         "\n        let _duplicate = UiReadDispatch::from_owner(&self.0.runtime).bundled_core_display_version();",
         "existing Slint proof uses the same single-owner query seam"),
        ("src-tauri/src/ui_read.rs", "if let Err(error) = run_startup_maintenance_once(config)",
         "if let Err(error) = skip_maintenance(config)", "retain product maintenance before shared startup projection"),
        ("experiments/slint-skia/native-app/src/main.rs", "host.prepare_isolated_appearance()",
         "host.config()", "first native frame loads only the typed isolated appearance"),
        (LIB, '#[cfg(all(desktop, feature = "slint-desktop-host"))]\npub mod slint_desktop;',
         '#[cfg(feature = "slint-desktop-host")]\npub mod slint_desktop;', "desktop isolated AppRuntime cannot enter Android"),
        (LIB, "let desktop_runtime_permit = desktop_runtime_init::claim()?;",
         "let desktop_runtime_permit = bypass_process_claim()?;",
         "desktop process claim follows workspace admission"),
        (LIB, "desktop_product.publish_to(\n                |owner| app.manage(owner),",
         "desktop_product.publish_to(\n                |_owner| true,",
         "desktop process claim follows workspace admission"),
        (LIB, '#[cfg(all(not(desktop), not(target_os = "android")))]\n            let _ = app.manage(app_runtime);',
         "let _ = app.manage(app_runtime);", "desktop process claim follows workspace admission"),
        ("src-tauri/src/desktop_runtime_init.rs", "if !install_runtime(self.runtime)",
         "if !true", "desktop process claim follows workspace admission"),
        (SLINT_DESKTOP, "Ok(desktop_runtime_permit.publish(owner))", "Ok(owner)",
         "desktop isolated runtime requires the existing guarded workspace custody"),
        (SLINT_DESKTOP, "workspace.start_runtime(AppRuntime::new)?", "AppRuntime::new(workspace.root().into())?",
         "desktop isolated runtime requires the existing guarded workspace custody"),
        (SLINT_DESKTOP, "StagingDesktopWorkspace::admit_fresh_staging(root)",
         "InstalledDesktopWorkspace::admit_fresh_staging(root)",
         "desktop isolated runtime requires the existing guarded workspace custody"),
        (SLINT_DESKTOP, "StagingDesktopWorkspace::admit_fresh_staging(root)",
         "staging_workspace_without_empty_root_check(root)",
         "desktop isolated runtime requires the existing guarded workspace custody"),
        (LIB, "let read_saved_config = || {",
         "let spare_factory = AppRuntime::new;\n            let read_saved_config = || {",
         "one official AppRuntime"),
        (LIB, "android_product_init::claim()", "another_entry_claim()",
         "process initialization must claim before setup"),
        (LIB, "android_product.publish_to(|owner| app.manage(owner))?;",
         "android_product.publish_to(|_owner| true)?;", "publish only from the real owner receipt"),
        (LIB, "android_init_permit.start_product(android_profile)?",
         "outside_permit.start_product(android_profile)?", "Android AppRuntime must be assembled through the claimed permit"),
        (LIB, "AndroidStartupProfile::from_app_config_dir(\n                app.path().app_config_dir(),",
         "AndroidStartupProfile::from_app_config_dir(\n                Ok(read_registered_android_data_dir()),",
         "profile decision must use the real resolver's outcome"),
        (ANDROID_INIT, 'const LEGACY_ANDROID_CONFIG_ROOT: &str = "./polaris";',
         'const LEGACY_ANDROID_CONFIG_ROOT: &str = "/new/root";',
         "profile decision must use the real resolver's outcome"),
        (ANDROID_INIT, "let config_dir = profile.into_root();", "let config_dir = another_root();",
         "claimed Android permit owns the assembled product"),
        (ANDROID_INIT, "core_paths::init_base_dir(config_dir.clone());", "",
         "claimed Android permit owns the assembled product"),
        (ANDROID_INIT, "permit.0.publish_to(runtime, refs, install)",
         "permit.0.publish_to(other_runtime, refs, install)", "claimed Android permit owns the assembled product"),
        (ANDROID_INIT, "let refs = PublishedRefs::new(", "let refs = refs_from_other_window(",
         "process proxy borrow requires its managed runtime"),
        (ANDROID_INIT, "refs.borrow_if_live(&refs.measurement)", "refs.measurement.upgrade()",
         "process proxy borrow requires its managed runtime"),
        (ANDROID_INIT, "let Some(scheduler) = owner.get() else", "let Some(scheduler) = owner.install() else",
         "only the official Android main window"),
        (LIB, "android_product_init::MeasurementLifecycle::Suspended,",
         "android_product_init::MeasurementLifecycle::Resumed,", "only the official Android main window"),
        ("src-tauri/src/android_product_init.rs", "if !install(owner)", "if !true",
         "process proxy borrow requires its managed runtime"),
        ("src-tauri/src/android_product_init.rs", "self.phase.load(Ordering::Acquire) != PUBLISHED",
         "false", "process proxy borrow requires its managed runtime"),
        ("src-tauri/src/android_product_init.rs", "!runtime_lifetime.load(Ordering::Acquire)",
         "false", "process proxy borrow requires its managed runtime"),
        ("src-tauri/src/android_product_init.rs", "self.0.store(false, Ordering::Release)",
         "self.0.store(true, Ordering::Release)", "process proxy borrow requires its managed runtime"),
        (LIB, "runtime::proxy::quick_controls_ready();", "runtime::proxy::quick_controls_ready(app.handle());",
         "Android quick controls must enqueue from the published owner"),
        ("src-tauri/src/runtime/proxy/quick_connect.rs",
         "android_product_init::published_proxy()", "runtime_from_the_current_window()",
         "Android quick controls must enqueue from the published owner"),
        ("src-tauri/src/runtime/proxy/quick_connect.rs",
         "let _ = super::android_bridge::system_start_phase().await;", "",
         "Android quick controls must enqueue from the published owner"),
        ("vendor/wry/src/android/kotlin/WryActivity.kt",
         "ProcessLifecycleOwner.get().lifecycle.addObserver(WryLifecycleObserver)",
         "lifecycle.addObserver(WryLifecycleObserver)",
         "baseline Wry entry must be a process observer"),
    ]
    for path, old, new, expected in mutants:
        src = (root / path).read_text(encoding="utf-8")
        require(src.count(old) == 1, "negative fixture anchor changed")
        try:
            verify(root, {path: src.replace(old, new)})
        except InvalidHost as error:
            require(expected in str(error), f"wrong rejection: {error}")
        else:
            raise InvalidHost(f"negative fixture escaped: {expected}")
    try:
        verify(root, {"src-tauri/src/second_android_owner.rs": "fn init() { let _ = AppRuntime::new(root); }"})
    except InvalidHost as error:
        require("one official AppRuntime" in str(error), f"wrong rejection: {error}")
    else:
        raise InvalidHost("negative fixture escaped: an additional runtime source")
    return len(mutants) + 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=ROOT)
    parser.add_argument("--negative-tests", action="store_true")
    args = parser.parse_args()
    try:
        verify(args.repo)
        print("PASS: current single Android owner, private config root and system components; native cutover not authorized")
        if args.negative_tests:
            n = negative_tests(args.repo)
            print(f"PASS: {n}/{n} ownership mutations rejected")
    except (InvalidHost, OSError, ET.ParseError, json.JSONDecodeError) as error:
        parser.exit(1, f"Android host guard: {error}\n")
