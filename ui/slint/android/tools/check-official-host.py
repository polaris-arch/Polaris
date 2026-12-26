#!/usr/bin/env python3
"""Check the official Android NativeActivity, process owner and system entry points."""
import argparse
from pathlib import Path
import re
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[4]
APP = "app/mobile/android/app/src/main/"
KT = APP + "java/com/polaris2/app/"
MANIFEST = APP + "AndroidManifest.xml"
HOST = "app/src/android_ui.rs"
NATIVE = KT + "PolarisNativeActivity.kt"
VIEWPORT = KT + "AndroidNativeViewport.kt"
LIB = "app/src/lib.rs"
ANDROID_INIT = "app/src/android_product_init.rs"
IOS_PRODUCT = "app/src/ios_product.rs"
PLATFORM_PATH = KT + "AndroidRuntimePaths.kt"
GRADLE = "app/mobile/android/app/build.gradle.kts"
PRODUCT_ASSETS = "app/mobile/android/buildSrc/src/main/java/com/polaris2/app/kotlin/StageAndroidProductAssets.kt"
APPLICATION = KT + "vpn/PolarisApplication.kt"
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
    require(len(app.findall("activity")) == 2 and len(app.findall("activity-alias")) == 1,
            "single official Android host")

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

    main = component("activity", ".PolarisNativeActivity")
    alias = component("activity-alias", ".MainActivity")
    require(attrs(main, {"launchMode": "singleTask", "exported": "false", "windowSoftInputMode": "adjustResize"})
            and not main.findall("intent-filter")
            and attrs(alias, {"targetActivity": ".PolarisNativeActivity", "exported": "true"})
            and intent_filter(alias, "android.intent.action.MAIN",
                              ("android.intent.category.LAUNCHER", "android.intent.category.LEANBACK_LAUNCHER")),
            "installed handset and TV launcher alias")
    libraries = [node for node in app.iter("meta-data") if node.get(ANDROID + "name") == "android.app.lib_name"]
    require(len(libraries) == 2 and all(attrs(node, {"value": "polaris_lib"}) for node in libraries)
            and all(any(node in entry.findall("meta-data") for node in libraries) for entry in (main, alias)),
            "single official native library")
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

    native = code(NATIVE)
    host = code(HOST)
    owner = code(LIB)
    witness = code(ANDROID_INIT)
    require(re.search(r'@Keep\s+class PolarisNativeActivity\s*:\s*NativeActivity\(\)', native)
            and not (root / (KT + "MainActivity.kt")).exists()
            and re.search(r'#\[cfg\(target_os = "android"\)\]\s*mod android_ui;', owner)
            and re.search(r'#\[cfg\(desktop\)\]\s*pub fn run\(', owner),
            "installed Activity uses the native application entry")
    binding = "crate::slint_host::bind(&ui,Arc::clone(runtime),executor,product.services.clone(),backup,)"
    require(ordered(host, "fn android_main(app: AndroidApp)", "Host::new(&app)",
                    "let mut current = HOST.lock()", "owner.exit.is_committed()",
                    "current.active = Some(host.clone());", "current.replacing = false;",
                    "Registration(host.clone())", "run(app, host)")
            and ordered(re.sub(r"\s+", "", host), "fnrun(app:AndroidApp", "runtime(&host)?", "slint::android::init_with_event_listener",
                        "Dashboard::new()", binding, "ui.run()"),
            "Activity registers its host and binds Slint to the published runtime")

    prefix = "app/src/"
    paths = {path.relative_to(root).as_posix() for path in (root / prefix).rglob("*.rs")}
    paths.update(path for path in overrides if path.startswith(prefix) and path.endswith(".rs"))
    constructors = {}
    entry_points = []
    for path in paths:
        if "tests" in Path(path).parts or Path(path).name in {"tests.rs", "test_support.rs"}:
            continue
        # Inline test modules can construct their own isolated runtime.
        rust = re.sub(r"^#\[cfg\(test\)\]\s*mod tests\s*\{.*?^}", "", code(path), flags=re.M | re.S)
        if re.search(r"\bfn\s+(?:android_main|ANativeActivity_onCreate)\s*\(", rust):
            entry_points.append(path)
        count = len(re.findall(r"\bAppRuntime\s*::\s*new\b", rust))
        if count:
            constructors[path] = count
    expected_constructors = {ANDROID_INIT: 1, IOS_PRODUCT: 1}
    require(entry_points == [HOST] and constructors == expected_constructors
            and re.search(r'#\[cfg\(desktop\)\]\s*mod slint_desktop;', owner)
            and re.search(r'#\[cfg\(target_os = "ios"\)\]\s*mod ios_product;', owner),
            "one official Android AppRuntime and one native entry")
    require(host.count("android_product_init::claim()") == 1
            and ordered(host, "fn runtime(host:", "STARTING.lock()", "PRODUCT.get()", "return Ok((product, executor.handle()))",
                        "android_tls::assert_ready_before_any_https()", "let data = host.config_base()",
                        "AndroidStartupProfile::from_app_config_dir(data", "android_product_init::claim()",
                        ".start_product(profile)?", "starting.publish_to(", "let runtime = Arc::new(owner);",
                        "Services::start_mobile(&runtime, executor.handle())",
                        "PRODUCT", ".set(Product {", "runtime,", "exit: Default::default(),", "services,", "backup_on_recreation: Mutex::default(),", "})", ".is_ok()",
                        "let product = PRODUCT", "product.services.start_mobile_jobs(&product.runtime)"),
            "process runtime is claimed and published from the resolved Android config root")
    require(ordered(witness, "let config_dir = profile.into_root();", "core_paths::init_base_dir(config_dir.clone());",
                    "let runtime = AppRuntime::new(config_dir)?;", "permit.0.publish_to(runtime, refs, install)")
            and ordered(witness, "if !install(owner)", ".set(refs)", ".phase.store(PUBLISHED")
            and "runtime.android_publication_lifetime()" in witness and "Weak<AtomicBool>" in witness,
            "publish only the runtime installed by the claimed process owner")
    require(ordered(host, "PollEvent::Main(MainEvent::Resume { .. })",
                    "measurement_lifecycle(MeasurementLifecycle::Resumed)", "PollEvent::Main(MainEvent::Pause)",
                    "measurement_lifecycle(MeasurementLifecycle::Suspended)")
            and ordered(witness, "fn measurement_lifecycle(", "PRODUCT_INIT.published_measurement()", "owner.get()"),
            "native lifecycle delivers to the published measurement owner")

    require(ordered(code(APPLICATION), "AndroidNativeAdmissionGate.bootstrap(this)", "BundledRules.prepare(this)",
                    "PolarisTls.initPlatformVerifier(this)",
                    'Thread({ ensureSetup() }, "polaris-libbox-setup").start()', "QuickControls.refresh()")
            and 'System.loadLibrary("polaris_lib")' in code(KT + "PolarisTls.kt"),
            "Application setup remains independent of the Activity")
    require("fun appConfigBase(): String = dataDir.absolutePath" in native and 'jni_str!("appConfigBase")' in host
            and 'Ok(directory) => AndroidStartupProfilePath::Resolved(directory.join("polaris"))' in witness
            and 'const val RUST_CONFIG_SUBDIR = "polaris"' in code(PLATFORM_PATH)
            and "fun configRoot(context: Context): File = File(context.dataDir, RUST_CONFIG_SUBDIR)" in code(PLATFORM_PATH),
            "native root and system consumers use the same private app directory")
    for file, filename in (
        ("SystemStart.kt", "RUST_RUNTIME_CONFIG_FILE"),
        ("AndroidNativeAdmission.kt", "REQUIRED_MARKER"),
        ("NativeReconnectNotice.kt", "FILE_NAME"),
    ):
        require(f"File(AndroidRuntimePaths.configRoot(context), {filename})" in code(KT + "vpn/" + file),
                "shared root consumer: " + file)
    stage = code(PRODUCT_ASSETS)
    gradle = re.sub(r"^[ \t]*//[^\n]*", "", source(GRADLE), flags=re.M)
    require('assets.directories.clear()' in gradle
            and ordered(gradle, "tasks.register<StageAndroidProductAssets>", 'rules.set(productRoot.resolve("resources/data"))',
                        'productRoot.resolve("LICENSE")', 'productRoot.resolve("NOTICE")',
                        'productRoot.resolve("THIRD-PARTY-LICENSES.md")',
                        'variant.sources.assets).addGeneratedSourceDirectory(staged, StageAndroidProductAssets::assets)')
            and ordered(stage, 'fun stage()', 'file.extension == "srs"', 'fileSystem.sync {',
                        'into(assets)', 'from(licenseFiles) { into("_up_") }',
                        'from(ruleFiles) { into("_up_/resources/data") }')
            and 'ASSET_DIR = "_up_/resources/data"' in code(KT + "vpn/BundledRules.kt"),
            "APK assets come from the native variant and use the existing rule and license locations")
    require("if (isCurrentAndResumed()) nativeBack(currentPrivacyTicket)" in native
            and "isCurrentAndResumed(): Boolean = current.get() === this && !isFinishing && !isDestroyed" in native
            and ordered(host, "host.back_ticket.swap(0, Ordering::AcqRel)", "&& foreground.get()",
                        "&& host.privacy_ticket().ok() == Some(back_ticket)", "!ui.invoke_application_back()",
                        "host.background_from_root(back_ticket)")
            and ordered(native, "fun backgroundFromRoot(ticket: Long)", "runOnUiThread",
                        "!isCurrentAndResumed() || !hasWindowFocus() || ticket != currentPrivacyTicket",
                        "AndroidRootBack.background(this, surface)")
            and ordered(code(KT + "AndroidRootBack.kt"), "source.windowToken ?: return",
                        "sourceWindow !== activity.window.peekDecorView()?.windowToken", "activity.moveTaskToBack(true)"),
            "Back acts on the current resumed window after Slint handles the page")
    require(ordered(native, "fun onRenderedFrame(", "if (!isCurrentAndResumed() || ticket != currentPrivacyTicket)",
                    "launchCurtain.requestDrawable(generation, this)?.complete(this)")
            and ordered(host, "RenderingState::AfterRendering", "receipts.rendered.set(Some(frame))")
            and "host.frame_presented(frame).is_ok()" in host,
            "launch cover follows a committed frame from the current renderer")
    require(ordered(code(VIEWPORT), "if (observedWindow != current || windowFrame() != current)", "fold.observe(current, features)",
                    "publishFrame(current)", "if (rootInsets == null || !surface.isAttachedToWindow",
                    "ContentSafeInsets.read(unconsumed)", "surface.getLocationInWindow(position)",
                    "fold.regionsFor(current", "FoldViewportProjection.safeFrameInSurface(", "publish(wire)")
            and "fun readViewport(): IntArray = viewport?.snapshot ?: IntArray(0)" in native
            and 'jni_str!("readViewport")' in host
            and re.search(r"systemBars\(\)\s*\|\s*WindowInsetsCompat\.Type\.displayCutout\(\)\s*\);", code(CONTENT_SAFE_INSETS)),
            "fold, safe area and IME data describe the current attached Activity surface")
    require(ordered(native, "fun dispatchSystemCommand(", "current.get() !== this || isFinishing || isDestroyed",
                    "systemCommands.dispatch(command, payload)", "nativeWindowCommandResult(id, success, error)")
            and 'jni_mangle("com.polaris2.app.PolarisNativeActivity", "nativeWindowCommandResult")' in host
            and "reply::complete(id, || {" in host
            and ordered(native, "fun lifecycleSink()", "private val processLifecycleSink = nativeLifecycleSink(::nativeLifecycleChannelData)")
            and "android_bridge::receive_native_lifecycle_event(&json)" in host,
            "official command and lifecycle receipts reach the installed process owners")


def negative_tests(root):
    mutations = [
        (MANIFEST, "</application>", '<activity android:name=".OtherActivity" /></application>', "single official Android host"),
        (MANIFEST, 'android:targetActivity=".PolarisNativeActivity"', 'android:targetActivity=".vpn.QuickConnectActivity"', "launcher alias"),
        (MANIFEST, 'android:value="polaris_lib" />\n            <intent-filter>',
         'android:value="unexpected_native_lib" />\n            <intent-filter>', "single official native library"),
        (MANIFEST, 'android:foregroundServiceType="systemExempted"', 'android:foregroundServiceType="dataSync"', "VPN Service ownership"),
        (MANIFEST, 'android:name=".vpn.BootReceiver"', 'android:name=".vpn.BootReceiver" android:process=":boot"', "component shares original process"),
        (NATIVE, "class PolarisNativeActivity : NativeActivity()", "class PolarisNativeActivity : Activity()", "native application entry"),
        (HOST, "Host::new(&app)", "probe_host()", "Activity registers its host"),
        (HOST, "Arc::clone(runtime),", "independent_runtime(),", "Activity registers its host"),
        (HOST, "android_product_init::claim()", "unclaimed_runtime_permit()", "process runtime is claimed"),
        (HOST, ".set(Product {", ".set(OtherProduct {", "process runtime is claimed"),
        (HOST, "product.services.start_mobile_jobs(&product.runtime)", "duplicate_services().start_mobile_jobs(&product.runtime)", "process runtime is claimed"),
        (HOST, "MeasurementLifecycle::Suspended", "MeasurementLifecycle::Resumed", "native lifecycle delivers"),
        (ANDROID_INIT, "if !install(owner)", "if !true", "publish only the runtime"),
        (APPLICATION, "PolarisTls.initPlatformVerifier(this)", "", "Application setup remains independent"),
        (GRADLE, 'assets.directories.clear()', 'assets.srcDir("src/main/assets")', "APK assets come from the native variant"),
        (GRADLE, 'productRoot.resolve("NOTICE")', 'productRoot.resolve("example")', "APK assets come from the native variant"),
        (PRODUCT_ASSETS, 'from(ruleFiles) { into("_up_/resources/data") }', 'from(ruleFiles) { into("different-root") }', "APK assets come from the native variant"),
        (NATIVE, "fun appConfigBase(): String = dataDir.absolutePath", "fun appConfigBase(): String = filesDir.absolutePath", "same private app directory"),
        (NATIVE, "if (isCurrentAndResumed()) nativeBack(currentPrivacyTicket)", "nativeBack(currentPrivacyTicket)", "Back acts on the current resumed window"),
        (HOST, "&& host.privacy_ticket().ok() == Some(back_ticket)", "", "Back acts on the current resumed window"),
        (NATIVE, "!hasWindowFocus() || ticket != currentPrivacyTicket", "!hasWindowFocus()", "Back acts on the current resumed window"),
        (NATIVE, "if (!isCurrentAndResumed() || ticket != currentPrivacyTicket)", "if (!isCurrentAndResumed())", "launch cover follows a committed frame"),
        (HOST, "RenderingState::AfterRendering", "RenderingState::BeforeRendering", "launch cover follows a committed frame"),
        (VIEWPORT, "|| !surface.isAttachedToWindow", "", "current attached Activity surface"),
        (CONTENT_SAFE_INSETS, "systemBars() | WindowInsetsCompat.Type.displayCutout()", "systemBars()", "current attached Activity surface"),
        (NATIVE, "systemCommands.dispatch(command, payload)", "alternateDispatcher.dispatch(command, payload)", "command and lifecycle receipts"),
        (HOST, "reply::complete(id, || {", "alternate_reply_owner(id, || {", "command and lifecycle receipts"),
        (HOST, "android_bridge::receive_native_lifecycle_event(&json)", "alternate_lifecycle_sink(&json)", "command and lifecycle receipts"),
    ]
    cases = []
    for path, old, new, message in mutations:
        original = (root / path).read_text(encoding="utf-8")
        require(original.count(old) == 1, "negative fixture anchor changed: " + message)
        cases.append(({path: original.replace(old, new)}, message))
    cases.append(({"app/src/shadow_android_owner.rs": "fn init() { let _ = AppRuntime::new(root); }"},
                  "one official Android AppRuntime"))
    for sources, expected in cases:
        try:
            verify(root, sources)
        except InvalidHost as error:
            require(expected in str(error), f"wrong rejection: {error}; expected {expected}")
        else:
            raise InvalidHost(f"negative fixture escaped: {expected}")
    return len(cases)

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=ROOT)
    parser.add_argument("--negative-tests", action="store_true")
    args = parser.parse_args()
    try:
        verify(args.repo)
        print("PASS: official Android NativeActivity, single runtime, config root and system owners")
        if args.negative_tests:
            n = negative_tests(args.repo)
            print(f"PASS: {n}/{n} ownership mutations rejected")
    except (InvalidHost, OSError, ET.ParseError) as error:
        parser.exit(1, f"Android host guard: {error}\n")
