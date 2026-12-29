package com.polaris2.app

import android.Manifest
import android.app.KeyguardManager
import android.app.NativeActivity
import android.app.UiModeManager
import android.content.ContentResolver
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.net.Uri
import android.net.VpnService
import android.opengl.EGL14
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Log
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.accessibility.AccessibilityManager
import android.widget.Toast
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.contract.ActivityResultContract
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.Keep
import androidx.core.app.ActivityOptionsCompat
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.ViewModelStoreOwner
import com.polaris2.app.vpn.AndroidLifecycleSink
import com.polaris2.app.vpn.ApkInstallPermissionActivity
import com.polaris2.app.vpn.AssociatedWifi
import com.polaris2.app.vpn.NativeApkInstallPermissionHost
import com.polaris2.app.vpn.NativeSystemCommands
import com.polaris2.app.vpn.PolarisApplication
import com.polaris2.app.vpn.AndroidNativeAdmissionGate
import com.polaris2.app.vpn.PolarisVpnPlugin
import com.polaris2.app.vpn.PolarisVpnService
import com.polaris2.app.vpn.QuickControls
import com.polaris2.app.vpn.hasPreciseWifiPermission
import com.polaris2.app.vpn.nativeLifecycleSink
import java.lang.ref.WeakReference
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.json.JSONArray
import org.json.JSONObject

/** Android owns the window and system prompts. Slint owns the NativeActivity content surface. */
@Keep
class PolarisNativeActivity : NativeActivity(), LifecycleOwner, ViewModelStoreOwner, BackupPickerHost,
    WifiScenePermissionHost, ApkInstallPermissionActivity, ScreenOrientationHost {
    private val lifecycleRegistry = LifecycleRegistry(this)
    override val lifecycle: Lifecycle get() = lifecycleRegistry
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val appearance by lazy { AndroidAppearancePreferences.open(this) }
    private val orientation by lazy { AndroidWindowOrientation(this, appearance) }
    private val retainedModels by lazy {
        @Suppress("DEPRECATION") // NativeActivity exposes the framework retention hook.
        lastNonConfigurationInstance as? ViewModelStore ?: ViewModelStore()
    }
    override val viewModelStore: ViewModelStore get() = retainedModels
    private val backup by lazy { ViewModelProvider(this)[BackupFilePicker::class.java].session }
    @Volatile private var backupSessionKey: String? = null
    @Volatile private var rebuildingBackupSession = false
    private val wifiPermission = WifiScenePermissionResult()
    private val session by lazy { ViewModelProvider(this)[PolarisNativeActivitySession::class.java] }
    private val quickConnect get() = session.quickConnect
    internal val vpnPermissionResults get() = session.vpnPermissionResults
    private val privacyResume = PrivacyCoverResumeGate()
    private var privacyCover: View? = null
    private var privacySecured = true
    private var resolvedDark: Boolean? = null
    private var applicationNightMode: Int? = null
    private var installer: NativeApkInstallPermissionHost? = null
    @Volatile private var viewport: AndroidNativeViewport? = null
    @Volatile private var localNetworkAsking = false
    @Volatile private var localNetworkNoticeVisible = false
    private var backCallback: OnBackInvokedCallback? = null
    private var accessibility: AndroidSlintAccessibility? = null
    private val accessibilityManager by lazy { getSystemService(AccessibilityManager::class.java) }
    private val accessibilityListener = AccessibilityManager.AccessibilityStateChangeListener { updateAccessibilityRequest() }
    @Volatile private var accessibilityRequest = 0L
    private var accessibilityGeneration = 0L
    private var renderedPrivacyLock: Boolean? = null
    private var authCancellation: CancellationSignal? = null
    private var authReply: ((String?) -> Unit)? = null
    private val currentPrivacyTicket get() = privacyResume.ticket
    @Volatile private var unlockedFrame = Long.MIN_VALUE
    @Volatile private var resumed = false
    private val activityKey = UUID.randomUUID().toString()
    private val vpnPlugin = PolarisVpnPlugin(this)
    private val systemCommands = NativeSystemCommands(vpnPlugin)

    private val results = object : ActivityResultRegistry() {
        @Suppress("DEPRECATION") // NativeActivity has no ComponentActivity result adapter.
        override fun <I, O> onLaunch(requestCode: Int, contract: ActivityResultContract<I, O>,
                                    input: I, options: ActivityOptionsCompat?) {
            val synchronous = contract.getSynchronousResult(this@PolarisNativeActivity, input)
            if (synchronous != null) {
                window.decorView.post { dispatchResult(requestCode, synchronous.value) }
                return
            }
            val request = contract.createIntent(this@PolarisNativeActivity, input)
            if (request.action == ActivityResultContracts.RequestMultiplePermissions.ACTION_REQUEST_PERMISSIONS) {
                requestPermissions(request.getStringArrayExtra(
                    ActivityResultContracts.RequestMultiplePermissions.EXTRA_PERMISSIONS,
                ) ?: emptyArray(), requestCode)
            } else {
                startActivityForResult(request, requestCode, options?.toBundle())
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        // NativeActivity loads the library and starts its native loop inside super.
        // The Activity and its command receiver are ready before the loop starts.
        current = WeakReference(this)
        quickConnect.bind(this)
        backupSessionKey = backup.registryKey
        if (savedInstanceState == null) acceptIntent(intent)
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            // Reveal the whole Slint surface at once, without the system's moving wipe.
            splashScreen.setOnExitAnimationListener { it.remove() }
        }
        val content = findViewById<ViewGroup>(android.R.id.content)
        // AOSP's NativeContentView is present synchronously. Slint may attach an
        // input-method proxy later, so always retain the original content.
        val surface = checkNotNull(content.getChildAt(0))
        // Let Tab enter the app surface before Slint's text input proxy.
        surface.isFocusable = true
        WindowCompat.setDecorFitsSystemWindows(window, false)
        @Suppress("DEPRECATION")
        with(window) {
            statusBarColor = Color.TRANSPARENT
            navigationBarColor = Color.TRANSPARENT
        }
        orientation.applyConfiguration(resources.configuration)
        applyBarAppearance()
        // Keep input covered until the first privacy-qualified frame, without a second splash.
        coverForPrivacy(launching = savedInstanceState == null)
        viewport = AndroidNativeViewport(this, surface, scope) {
            updateAccessibilityRequest()
            nativeChanged()
        }
        accessibility = AndroidSlintAccessibility(surface, { revision ->
            val locked = renderedPrivacyLock
            accessibilityRequest != 0L && privacyCover == null && locked != null &&
                nativeAccessibilityCurrent(revision, locked)
        }) { revision, id, command ->
            val locked = renderedPrivacyLock
            accessibilityRequest != 0L && privacyCover == null && locked != null &&
                nativeAccessibilityAction(accessibilityRequest, currentPrivacyTicket, locked, revision, id, command)
        }
        accessibilityManager.addAccessibilityStateChangeListener(accessibilityListener)
        installer = NativeApkInstallPermissionHost(this, savedInstanceState) { isCurrentAndResumed() }
        localNetworkAsking = savedInstanceState?.getBoolean(LOCAL_NETWORK_ASKING) == true
        results.onRestoreInstanceState(savedInstanceState?.getBundle(RESULTS_STATE))
        registerResults()
        lifecycleRegistry.handleLifecycleEvent(Lifecycle.Event.ON_CREATE)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val callback = OnBackInvokedCallback(::requestBack)
            backCallback = callback
            onBackInvokedDispatcher.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback,
            )
        }
    }

    private lateinit var startBackup: (Intent) -> Unit
    private lateinit var startVpn: (Intent) -> Unit
    private lateinit var startCredential: (Intent) -> Unit
    private lateinit var requestWifi: () -> Unit
    private lateinit var requestLocalNetwork: () -> Unit
    private lateinit var requestNotificationPermission: () -> Unit

    private fun registerResults() {
        val activityResult = ActivityResultContracts.StartActivityForResult()
        val backupLauncher = results.register(backup.registryKey, this, activityResult) {
            backup.complete(it.resultCode, it.data, applicationContext.contentResolver)
        }
        startBackup = { backupLauncher.launch(it) }
        val vpnLauncher = results.register(session.vpnPermissionRegistryKey, this, activityResult) { result ->
            if (current.get() === this) vpnPlugin.onVpnPermissionResult(result.resultCode)
        }
        startVpn = { vpnLauncher.launch(it) }
        val credentialLauncher = results.register("$activityKey.credential", this, activityResult) { result ->
            completeDeviceAuthentication(if (result.resultCode == RESULT_OK) null else "canceled")
        }
        startCredential = { credentialLauncher.launch(it) }
        val wifiLauncher = results.register("$activityKey.wifi", this, ActivityResultContracts.RequestMultiplePermissions()) {
            AssociatedWifi.hostPermissionChanged()
            wifiPermission.finish(hasPreciseWifiPermission(this))
        }
        requestWifi = { wifiLauncher.launch(arrayOf(Manifest.permission.ACCESS_COARSE_LOCATION,
            Manifest.permission.ACCESS_FINE_LOCATION)) }
        val lanLauncher = results.register("polaris.local-network", this, ActivityResultContracts.RequestPermission()) {
            localNetworkAsking = false
            vpnPlugin.finishReadyVpnPermission()
            publishLocalNetworkNotice()
            nativeChanged()
        }
        requestLocalNetwork = { lanLauncher.launch(Manifest.permission.ACCESS_LOCAL_NETWORK) }
        val notificationLauncher = results.register(
            "polaris.optional-notifications", this, ActivityResultContracts.RequestPermission(),
        ) { granted ->
            if (current.get() !== this) return@register
            val alert = session.finishOptionalNotification(granted)
            if (alert != null && nativeOptionalAlertsEnabled()) {
                AndroidOptionalNotifications.post(applicationContext, alert)
            }
        }
        requestNotificationPermission = { notificationLauncher.launch(Manifest.permission.POST_NOTIFICATIONS) }
    }

    override fun onStart() {
        super.onStart()
        lifecycleRegistry.handleLifecycleEvent(Lifecycle.Event.ON_START)
        AssociatedWifi.hostStarted(this)
        viewport?.start()
    }

    override fun onResume() {
        super.onResume()
        lifecycleRegistry.handleLifecycleEvent(Lifecycle.Event.ON_RESUME)
        resumed = true
        installer?.onResume()
        privacyResume.begin()
        applyBarAppearance()
        requestLocalNetworkOnce()
        publishLocalNetworkNotice()
        viewport?.refresh()
        updateAccessibilityRequest()
        nativeChanged()
    }

    override fun onPause() {
        resumed = false
        privacyResume.invalidate()
        renderedPrivacyLock = null
        updateAccessibilityRequest()
        unlockedFrame = Long.MIN_VALUE
        lifecycleRegistry.handleLifecycleEvent(Lifecycle.Event.ON_PAUSE)
        installer?.onPause()
        if (privacySecured) coverForPrivacy()
        nativeChanged()
        super.onPause()
    }

    override fun surfaceRedrawNeededAsync(holder: SurfaceHolder, drawingFinished: Runnable) {
        // NativeActivity queues the redraw on the Slint thread. A receipt for
        // the previous viewport cannot finish this surface's resize.
        viewport?.refresh()
        val frame = holder.surfaceFrame
        val revision = viewport?.surfaceRevision(frame.width(), frame.height())
        super.surfaceRedrawNeeded(holder)
        privacyResume.finishAfterFrame(revision, drawingFinished)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        renderedPrivacyLock = null
        viewport?.invalidateGeometry()
        privacyResume.finishPendingDraws()
        super.surfaceDestroyed(holder)
    }

    override fun onStop() {
        viewport?.stop()
        AssociatedWifi.hostStopped(this)
        lifecycleRegistry.handleLifecycleEvent(Lifecycle.Event.ON_STOP)
        super.onStop()
    }

    override fun onDestroy() {
        rebuildingBackupSession = isChangingConfigurations
        val lastWindow = current.get() === this && !isChangingConfigurations
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            backCallback?.let(onBackInvokedDispatcher::unregisterOnBackInvokedCallback)
        }
        accessibilityManager.removeAccessibilityStateChangeListener(accessibilityListener)
        accessibility?.clear()
        accessibility = null
        if (current.get() === this) current.clear()
        if (!isChangingConfigurations) vpnPlugin.retirePermissionWindow()
        authCancellation?.cancel()
        completeDeviceAuthentication("canceled")
        installer?.onDestroy()
        quickConnect.unbind(this)
        if (!isChangingConfigurations) viewModelStore.clear()
        wifiPermission.finish(false)
        lifecycleRegistry.handleLifecycleEvent(Lifecycle.Event.ON_DESTROY)
        scope.cancel()
        // NativeActivity waits for the native renderer here. Only schedule
        // process cleanup after the renderer has released its Activity slot.
        super.onDestroy()
        if (lastWindow && current.get() == null && !PolarisVpnService.hasSocketProtector()) {
            AndroidNativeAdmissionGate.ledger.admitIdleProcessExit(::nativeLastWindowClosed)
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        orientation.applyConfiguration(newConfig)
        applyBarAppearance()
        viewport?.refresh()
    }

    override fun onMultiWindowModeChanged(isInMultiWindowMode: Boolean, newConfig: Configuration) {
        viewport?.invalidateGeometry()
        super.onMultiWindowModeChanged(isInMultiWindowMode, newConfig)
        orientation.applyConfiguration(newConfig, isInMultiWindowMode)
        viewport?.refresh()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        val registry = Bundle()
        results.onSaveInstanceState(registry)
        outState.putBundle(RESULTS_STATE, registry)
        outState.putBoolean(LOCAL_NETWORK_ASKING, localNetworkAsking)
        installer?.onSaveInstanceState(outState)
        super.onSaveInstanceState(outState)
    }

    @Suppress("DEPRECATION", "OVERRIDE_DEPRECATION")
    override fun onRetainNonConfigurationInstance(): Any = viewModelStore

    @Deprecated("Framework NativeActivity result")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (installer?.onActivityResult(requestCode) == true) return
        if (!results.dispatchResult(requestCode, resultCode, data)) super.onActivityResult(requestCode, resultCode, data)
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        val data = Intent()
            .putExtra(ActivityResultContracts.RequestMultiplePermissions.EXTRA_PERMISSIONS, permissions)
            .putExtra(ActivityResultContracts.RequestMultiplePermissions.EXTRA_PERMISSION_GRANT_RESULTS, grantResults)
        if (!results.dispatchResult(requestCode, RESULT_OK, data)) {
            super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        acceptIntent(intent)
        nativeChanged()
    }

    private fun acceptIntent(intent: Intent?) {
        if (intent == null) return
        if (QuickControls.isConnectRequest(intent)) quickConnect.request()
        PolarisUiIntents.taildropNotification(intent)?.let(session::offerTaildrop)
    }

    override fun screenOrientation(enabled: Boolean?) = orientation.preference(enabled)

    override fun apkInstallPermissionHost(): NativeApkInstallPermissionHost? = installer

    override fun pickBackupFile(defaultName: String?, reply: BackupPickerReply) {
        if (!isCurrentAndResumed()) {
            reply.reject("The backup picker needs an active Polaris window")
            return
        }
        backup.launch(defaultName, reply, startBackup)
    }

    internal fun launchVpnPermission(intent: Intent) {
        check(isCurrentAndResumed() && settingsReady() && authReply == null) {
            "VPN consent needs the unlocked Polaris window"
        }
        startVpn(intent)
    }

    override fun requestWifiScenePermission(complete: (Boolean) -> Unit) {
        if (!isCurrentAndResumed()) { complete(false); return }
        wifiPermission.request(complete, { hasPreciseWifiPermission(this) }, requestWifi)
    }

    private fun promptForOptionalNotification(alert: AndroidOptionalNotifications.Alert) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU || !settingsReady() ||
            session.pendingOptionalAlert != null || vpnPermissionResults.platformPromptOpen || authReply != null || installer?.busy() == true ||
            appearance.getBoolean("optionalNotificationPermissionAsked", false) ||
            shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS)
        ) return
        session.pendingOptionalAlert = alert
        appearance.edit().putBoolean("optionalNotificationPermissionAsked", true).apply()
        runCatching { requestNotificationPermission() }.onFailure {
            session.finishOptionalNotification(granted = false)
            appearance.edit().remove("optionalNotificationPermissionAsked").apply()
            Log.w(TAG, "Could not request optional notification permission", it)
        }
    }

    private fun needsLocalNetworkPermission(): Boolean = LocalNetworkPermission.needsPermission(
        Build.VERSION.SDK_INT,
        ContextCompat.checkSelfPermission(this, Manifest.permission.ACCESS_LOCAL_NETWORK) == PackageManager.PERMISSION_GRANTED,
    )

    private fun requestLocalNetworkOnce() {
        if (!needsLocalNetworkPermission()) {
            localNetworkAsking = false
            return
        }
        if (localNetworkAsking || appearance.getBoolean("localNetworkAsked", false)) return
        // Hide the explanation before Android takes focus. A launch failure
        // leaves the permission eligible for a later foreground attempt.
        localNetworkAsking = true
        appearance.edit().putBoolean("localNetworkAsked", true).apply()
        runCatching { requestLocalNetwork() }.onFailure {
            localNetworkAsking = false
            appearance.edit().remove("localNetworkAsked").apply()
            Log.w(TAG, "Could not request local network access", it)
        }
    }

    private fun publishLocalNetworkNotice(dismissing: Boolean = false) {
        val dismissed = appearance.getBoolean("localNetworkNoticeDismissed", false)
        val notice = LocalNetworkPermission.notice(needsLocalNetworkPermission(), dismissed, dismissing)
        if (dismissed != notice.dismissed) {
            appearance.edit().putBoolean("localNetworkNoticeDismissed", notice.dismissed).apply()
        }
        val show = appearance.getBoolean("localNetworkAsked", false) && notice.isVisible(localNetworkAsking)
        if (localNetworkNoticeVisible != show) {
            localNetworkNoticeVisible = show
            nativeChanged()
        }
    }

    private fun isCurrentAndResumed(): Boolean = current.get() === this && !isFinishing && !isDestroyed &&
        lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)

    private fun applyBarAppearance() {
        AndroidUiEnvironment.applySystemBarAppearance(window, resolvedDark ?:
            AndroidUiEnvironment.isResourceDark(resources.configuration.uiMode))
    }

    private fun coverForPrivacy(launching: Boolean = false) {
        if (privacyCover != null) return
        val host = window.decorView as ViewGroup
        val cover = View(this)
        if (launching && Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
            cover.setBackgroundResource(R.drawable.launch_background)
        } else {
            cover.setBackgroundResource(when (resolvedDark) {
                true -> R.color.quick_surface_dark
                false -> R.color.quick_surface_light
                null -> R.color.quick_surface
            })
        }
        cover.isClickable = true
        cover.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        host.addView(cover, ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        privacyCover = cover
    }

    private fun requestBack() {
        if (isCurrentAndResumed()) nativeBack(currentPrivacyTicket)
    }

    @Deprecated("Used below Android 13")
    override fun onBackPressed() = requestBack()

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        updateAccessibilityRequest()
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        accessibility?.dispatchHover(event) == true || super.dispatchGenericMotionEvent(event)

    private fun updateAccessibilityRequest() {
        if (accessibility == null) return
        val requested = isCurrentAndResumed() && hasWindowFocus() && accessibilityManager.isEnabled &&
            viewport?.snapshot?.isNotEmpty() == true
        if ((accessibilityRequest != 0L) == requested) return
        accessibilityRequest = if (requested) ++accessibilityGeneration else 0L
        if (!requested) accessibility?.clear()
        nativeChanged()
    }

    fun accessibilityRequested(): Long = accessibilityRequest

    fun onAccessibilitySnapshot(generation: Long, ticket: Long, locked: Boolean,
                                revision: Long, scrolled: Boolean, encoded: String) {
        runOnUiThread {
            if (generation == 0L || generation != accessibilityRequest) return@runOnUiThread
            if (revision == 0L) {
                accessibility?.clear()
                return@runOnUiThread
            }
            if (ticket == currentPrivacyTicket && nativeAccessibilityCurrent(revision, locked) &&
                locked == renderedPrivacyLock && privacyCover == null &&
                isCurrentAndResumed()
            ) accessibility?.show(revision, scrolled, encoded)
        }
    }

    // Called from Rust's Android render/command threads. Framework changes go to the owning Activity thread.
    fun dispatchSystemCommand(id: Int, command: String, payload: String) {
        runOnUiThread {
            if (current.get() !== this || isFinishing || isDestroyed) {
                rejectWindowCommand(id, "ORIGIN_UNAVAILABLE", "The Android window closed")
            } else {
                systemCommands.dispatch(command, payload) { success, error ->
                    nativeWindowCommandResult(id, success, error)
                }
            }
        }
    }

    internal fun lifecycleSink(): AndroidLifecycleSink = processLifecycleSink

    fun dispatchBackupPicker(id: Int, defaultName: String?) {
        runOnUiThread {
            pickBackupFile(defaultName, object : BackupPickerReply {
                override fun resolve(file: String?, displayName: String?) {
                    val result = JSONObject().put("file", file).put("displayName", displayName)
                    nativeWindowCommandResult(id, result.toString(), null)
                }

                override fun reject(message: String) {
                    rejectWindowCommand(id, "BACKUP_PICK_FAILED", message)
                }
            })
        }
    }

    fun dispatchTaildropPicker(id: Int, maxFiles: Int) {
        runOnUiThread {
            if (!isCurrentAndResumed() || !settingsReady() || maxFiles < 1) {
                rejectWindowCommand(id, "TAILDROP_READ_FAILED", "The Android window cannot choose documents")
                return@runOnUiThread
            }
            backup.launch(null, object : PickedDocumentsReply {
                override val limit = maxFiles

                override fun resolveMany(files: List<PickedDocument>) {
                    val result = JSONArray()
                    for (file in files) {
                        result.put(JSONObject().put("file", file.uri.toString()).put("displayName", file.displayName))
                    }
                    nativeWindowCommandResult(id, result.toString(), null)
                }

                override fun reject(message: String) {
                    rejectWindowCommand(id, "TAILDROP_READ_FAILED", message)
                }

                override fun tooManyFiles() {
                    rejectWindowCommand(id, "TAILDROP_TOO_MANY_FILES", "Too many selected documents")
                }
            }, startBackup)
        }
    }

    fun dispatchVpnSettings(id: Int) {
        runOnUiThread {
            if (openVpnSettings()) {
                nativeWindowCommandResult(id, "null", null)
            } else {
                rejectWindowCommand(id, "VPN_SETTINGS_UNAVAILABLE", "Could not open VPN settings")
            }
        }
    }

    fun dispatchBrowserUrl(id: Int, url: String) {
        runOnUiThread {
            if (!settingsReady()) {
                rejectWindowCommand(id, "ORIGIN_UNAVAILABLE", "The Android window is unavailable")
                return@runOnUiThread
            }
            // Rust authorizes the sign-in URL or supplies the fixed release page.
            val uri = Uri.parse(url)
            val opened = runCatching {
                startActivity(Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE))
            }.isSuccess
            if (opened) {
                nativeWindowCommandResult(id, "null", null)
            } else {
                rejectWindowCommand(id, "BROWSER_UNAVAILABLE", "Could not open the system browser")
            }
        }
    }

    fun readViewport(): IntArray = viewport?.snapshot ?: IntArray(0)

    // Called on Slint's rendering thread before swap. A rotation can resize
    // the window while EGL still owns a buffer from the previous layout.
    fun drawingBufferResizing(width: Int, height: Int): Boolean {
        val surface = EGL14.eglGetCurrentSurface(EGL14.EGL_DRAW)
        if (surface == EGL14.EGL_NO_SURFACE) return false
        val display = EGL14.eglGetCurrentDisplay()
        val value = IntArray(1)
        return (EGL14.eglQuerySurface(display, surface, EGL14.EGL_WIDTH, value, 0) && value[0] != width) ||
            (EGL14.eglQuerySurface(display, surface, EGL14.EGL_HEIGHT, value, 0) && value[0] != height)
    }

    fun appConfigBase(): String = dataDir.absolutePath

    fun resourceLanguageTags(): String =
        AndroidUiEnvironment.snapshot(this).resourceLanguageTags.joinToString(",")

    fun reportStartupFailure(message: String) {
        runOnUiThread {
            if (current.get() === this && !isChangingConfigurations) {
                Toast.makeText(applicationContext, message, Toast.LENGTH_LONG).show()
            }
        }
    }

    // The native loop can read the existing picker key without touching the ViewModel
    // from its own thread. A final Activity close does not hand receipts to a new UI.
    fun backupResultSession(departing: Boolean): String? =
        backupSessionKey.takeIf { !departing || rebuildingBackupSession }

    fun takeQuickConnect(): Boolean = settingsReady() && quickConnect.takeWhenReady(this) != null

    fun pendingTaildropNotification(): String? {
        if (!settingsReady()) return null
        val notification = session.pendingTaildrop() ?: return null
        return JSONObject().put("receipt", notification.receipt)
            .put("endpointTag", notification.endpointTag)
            .put("runId", notification.owner.runId)
            .put("birthNonce", notification.owner.birthNonce).toString()
    }

    fun completeTaildropNotification(receipt: String) {
        if (current.get() !== this) return
        session.completeTaildrop(receipt)
    }

    // A settings intent is admitted only after the current attached window delivered
    // a rendered, unlocked frame and the automatic LAN request has settled.
    fun settingsReady(): Boolean = resumed && current.get() === this &&
        unlockedFrame == currentPrivacyTicket && !localNetworkAsking

    // An existing grant needs no window. A new prompt must wait for an
    // unlocked frame and for Android's local network request to finish.
    fun vpnStartReady(): Boolean {
        if (current.get() !== this) return false
        return (settingsReady() || VpnService.prepare(applicationContext) == null) && current.get() === this
    }

    fun localNetworkWarning(): Boolean = localNetworkNoticeVisible

    fun dismissLocalNetworkWarning() {
        runOnUiThread { if (isCurrentAndResumed()) publishLocalNetworkNotice(dismissing = true) }
    }

    fun openLocalNetworkSettings() {
        runOnUiThread {
            if (!isCurrentAndResumed() || !localNetworkNoticeVisible) return@runOnUiThread
            runCatching {
                startActivity(
                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                        .setData(Uri.fromParts("package", packageName, null)),
                )
            }.onFailure { Log.w(TAG, "Could not open app settings", it) }
        }
    }

    fun privacyTicket(): Long = currentPrivacyTicket

    fun onRenderedFrame(
        ticket: Long,
        viewportRevision: Int,
        secured: Boolean,
        dark: Boolean,
        locked: Boolean,
        followSystem: Boolean,
    ) {
        runOnUiThread {
            if (!isCurrentAndResumed()) return@runOnUiThread
            if (!privacyResume.acceptFrame(ticket, viewportRevision, viewport?.revision())) return@runOnUiThread
            if (renderedPrivacyLock != locked) accessibility?.clear()
            renderedPrivacyLock = locked
            privacySecured = secured
            if (secured) window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
            else window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
            // Register once after Slint's input view so IME Back still wins.
            if (resolvedDark == null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                backCallback?.let {
                    onBackInvokedDispatcher.registerOnBackInvokedCallback(
                        OnBackInvokedDispatcher.PRIORITY_DEFAULT, it,
                    )
                }
            }
            resolvedDark = dark
            applyBarAppearance()
            privacyCover?.let { (it.parent as? ViewGroup)?.removeView(it) }
            privacyCover = null
            privacyResume.finishPendingDraws()
            // Android 12+ draws the next launch window before our Activity exists.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val mode = when {
                    followSystem -> UiModeManager.MODE_NIGHT_AUTO
                    dark -> UiModeManager.MODE_NIGHT_YES
                    else -> UiModeManager.MODE_NIGHT_NO
                }
                if (applicationNightMode != mode) {
                    applicationNightMode = mode
                    getSystemService(UiModeManager::class.java)?.setApplicationNightMode(mode)
                }
            }
            if (!locked && unlockedFrame != ticket) {
                unlockedFrame = ticket
                nativeChanged()
            } else if (locked) {
                unlockedFrame = Long.MIN_VALUE
            }
            vpnPlugin.finishReadyVpnPermission()
        }
    }

    fun backgroundFromRoot(ticket: Long) {
        runOnUiThread {
            if (!isCurrentAndResumed() || !hasWindowFocus() || ticket != currentPrivacyTicket) return@runOnUiThread
            val surface = viewport?.surface ?: return@runOnUiThread
            AndroidRootBack.background(this, surface)
        }
    }

    private fun openVpnSettings(): Boolean {
        if (!isCurrentAndResumed()) return false
        return runCatching {
            startActivity(Intent(Settings.ACTION_VPN_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }.onFailure { Log.w(TAG, "Could not open VPN settings", it) }.isSuccess
    }

    // Called from a Rust blocking worker, after the picker granted a content URI.
    // Detach transfers ownership of this one descriptor to Rust.
    fun openBackupDescriptor(rawUri: String, write: Boolean): Int {
        val uri = Uri.parse(rawUri)
        if (uri.scheme != ContentResolver.SCHEME_CONTENT) return -1
        return try {
            applicationContext.contentResolver.openFileDescriptor(uri, if (write) "wt" else "r")
                ?.use { it.detachFd() } ?: -1
        } catch (error: Exception) {
            Log.w(TAG, "Could not open the selected backup document: ${error.javaClass.simpleName}")
            -1
        }
    }

    @Suppress("DEPRECATION") // Android 26–28 use the platform credential result contract.
    internal fun authenticateDevice(reason: String, reply: (String?) -> Unit) {
        if (!isCurrentAndResumed() || authReply != null || vpnPermissionResults.platformPromptOpen || localNetworkAsking ||
            installer?.busy() == true
        ) {
            reply("canceled")
            return
        }
        val keyguard = getSystemService(KeyguardManager::class.java)
        if (keyguard?.isDeviceSecure != true) {
            reply(if (keyguard == null) "environment" else "unavailable")
            return
        }
        authReply = reply
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val cancellation = CancellationSignal().also { authCancellation = it }
                val prompt = BiometricPrompt.Builder(this).setTitle("Polaris").setSubtitle(reason)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    prompt.setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_WEAK or
                        BiometricManager.Authenticators.DEVICE_CREDENTIAL)
                } else {
                    prompt.setDeviceCredentialAllowed(true)
                }
                prompt.build().authenticate(cancellation, mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                        completeDeviceAuthentication(null)
                    }

                    override fun onAuthenticationError(code: Int, detail: CharSequence) {
                        val failure = when (code) {
                            BiometricPrompt.BIOMETRIC_ERROR_CANCELED,
                            BiometricPrompt.BIOMETRIC_ERROR_TIMEOUT,
                            BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED -> "canceled"
                            BiometricPrompt.BIOMETRIC_ERROR_LOCKOUT,
                            BiometricPrompt.BIOMETRIC_ERROR_LOCKOUT_PERMANENT -> "failed"
                            BiometricPrompt.BIOMETRIC_ERROR_NO_DEVICE_CREDENTIAL -> "unavailable"
                            else -> "environment"
                        }
                        completeDeviceAuthentication(failure)
                    }
                })
            } else {
                val intent = keyguard.createConfirmDeviceCredentialIntent("Polaris", reason)
                if (intent != null) startCredential(intent)
                else completeDeviceAuthentication("unavailable")
            }
        } catch (_: RuntimeException) {
            completeDeviceAuthentication("environment")
        }
    }

    private fun completeDeviceAuthentication(failure: String?) {
        val reply = authReply
        authReply = null
        authCancellation = null
        reply?.invoke(if (current.get() === this && !isDestroyed && !isFinishing) failure else "canceled")
    }

    private external fun nativeChanged()
    private external fun nativeBack(ticket: Long)
    private external fun nativeAccessibilityCurrent(revision: Long, locked: Boolean): Boolean
    private external fun nativeAccessibilityAction(generation: Long, ticket: Long, locked: Boolean,
                                                   revision: Long, id: Int, command: Int): Boolean
    private external fun nativeLastWindowClosed(): Boolean

    private companion object {
        private val processLifecycleSink = nativeLifecycleSink(::nativeLifecycleChannelData)
        // Static so a retained picker reply does not capture the original Activity.
        @JvmStatic
        private external fun nativeWindowCommandResult(id: Int, success: String?, error: String?)

        @JvmStatic
        private external fun nativeLifecycleChannelData(data: String)

        private fun rejectWindowCommand(id: Int, code: String, message: String) {
            val error = JSONObject().put("code", code).put("message", message)
            nativeWindowCommandResult(id, null, error.toString())
        }

        @JvmStatic
        private external fun nativeOptionalAlertsEnabled(): Boolean

        @JvmStatic
        fun postOptionalAlert(id: Int, title: String, body: String) {
            val alert = AndroidOptionalNotifications.Alert(id, title, body)
            Handler(Looper.getMainLooper()).post {
                if (!nativeOptionalAlertsEnabled()) return@post
                val context = PolarisApplication.application
                if (AndroidOptionalNotifications.hasPermission(context)) {
                    AndroidOptionalNotifications.post(context, alert)
                } else {
                    current.get()?.promptForOptionalNotification(alert)
                }
            }
        }

        const val TAG = "PolarisNativeActivity"
        const val RESULTS_STATE = "polaris.native.results"
        const val LOCAL_NETWORK_ASKING = "polaris.native.local-network-asking"
        @Volatile var current = WeakReference<PolarisNativeActivity>(null)
    }
}
