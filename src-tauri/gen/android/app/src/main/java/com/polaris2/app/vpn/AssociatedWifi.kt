package com.polaris2.app.vpn

import android.Manifest
import android.app.AppOpsManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.location.LocationManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.SupplicantState
import android.net.wifi.WifiInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Process
import android.os.SystemClock
import androidx.annotation.RequiresApi
import androidx.core.content.ContextCompat
import androidx.core.location.LocationManagerCompat
import io.nekohasekai.libbox.WIFIState
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

/** Passive station observations. No scan or network request. */
internal class AssociatedWifi(private val updateCurrentScene: (startObservation: () -> Unit) -> Boolean) {
    private val context = PolarisApplication.application
    private val connectivity = PolarisApplication.connectivity
    private val lock = Any()
    private val networks = mutableMapOf<Network, String?>()
    private var callback: ConnectivityManager.NetworkCallback? = null
    private var locationReceiverRegistered = false
    private var closed = false
    private var requested = false
    private val refreshPending = AtomicBoolean()
    private val refreshQueued = AtomicBoolean()

    private val locationReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                LocationManager.MODE_CHANGED_ACTION -> permissionChanged()
                WifiManager.NETWORK_STATE_CHANGED_ACTION -> refresh()
            }
        }
    }

    fun read(): WIFIState? {
        val first = synchronized(lock) {
            if (closed) return null
            val first = !requested
            requested = true
            first
        }
        if (first) refresh()
        val snapshot = snapshot() ?: return null
        val firstName = snapshot.names.firstOrNull() ?: return null
        return WIFIState(firstName, "").apply {
            snapshot.names.drop(1).forEach(::addSSID)
            setSSIDComplete(snapshot.complete)
        }
    }

    private data class Snapshot(val names: List<String>, val complete: Boolean)

    @Suppress("DEPRECATION")
    private fun snapshot(): Snapshot? {
        val (owner, seen) = synchronized(lock) {
            if (!hasWifiAccess(context) || wifiLocationEnabled(context) != true) return null
            (callback ?: return null) to networks.toMap()
        }
        // The synchronous capabilities read supplies transport and presence only.
        // The authorized callbacks are the source of SSID on Android 12+.
        val visible = runCatching {
            connectivity.allNetworks.associateWith(connectivity::getNetworkCapabilities)
        }.getOrElse { return null }
        val active = visible.filterValues(::physicalWifi).keys
        val names = active.map(seen::get)
        val known = names.filterNotNull().distinct().sorted()
        val olderSingle = if (known.isEmpty() && active.size == 1 && seen.containsKey(active.single()) &&
            Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
            runCatching { PolarisApplication.wifi.connectionInfo }.getOrNull()?.let(::associatedName)
        } else null
        if (!hasWifiAccess(context) || wifiLocationEnabled(context) != true ||
            !synchronized(lock) { callback === owner && networks == seen }) return null
        return Snapshot(
            olderSingle?.let(::listOf) ?: known,
            visible.values.none { it == null } && (olderSingle != null || names.none { it == null }),
        )
    }

    fun permissionChanged() {
        synchronized(lock) {
            if (closed) return
            unregisterLocked()
        }
        refresh()
    }

    fun refresh() {
        if (synchronized(lock) { closed }) return
        refreshPending.set(true)
        if (!refreshQueued.compareAndSet(false, true)) return
        CompletableFuture.runAsync {
            try {
                while (refreshPending.getAndSet(false)) {
                    if (!updateCurrentScene(::startObservation)) synchronized(lock) {
                        stopObservingLocked()
                    }
                }
            } finally {
                refreshQueued.set(false)
                if (refreshPending.get()) refresh()
            }
        }
    }

    fun close() {
        synchronized(lock) {
            closed = true
            stopObservingLocked()
        }
    }

    private fun stopObservingLocked() {
        requested = false
        unregisterLocked()
        if (locationReceiverRegistered) {
            context.unregisterReceiver(locationReceiver)
            locationReceiverRegistered = false
        }
    }

    private fun startObservation() {
        synchronized(lock) {
            if (closed) return
            requested = true
            if (callback != null || !hasWifiAccess(context)) return
            if (!locationReceiverRegistered) {
                locationReceiverRegistered = runCatching {
                    val filter = IntentFilter(LocationManager.MODE_CHANGED_ACTION)
                    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
                        filter.addAction(WifiManager.NETWORK_STATE_CHANGED_ACTION)
                    }
                    ContextCompat.registerReceiver(context, locationReceiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
                }.isSuccess
            }
            if (locationReceiverRegistered && wifiLocationEnabled(context) == true) registerLocked()
        }
    }

    private fun registerLocked() {
        val update = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            WifiCallback(ConnectivityManager.NetworkCallback.FLAG_INCLUDE_LOCATION_INFO)
        } else WifiCallback()
        val request = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_TRUSTED)
            .build()
        runCatching { connectivity.registerNetworkCallback(request, update) }
            .onSuccess { callback = update }
    }

    private fun unregisterLocked() {
        val old = callback
        callback = null
        networks.clear()
        if (old != null) try {
            connectivity.unregisterNetworkCallback(old)
        } catch (_: IllegalArgumentException) {
            // Android has already retired this exact callback.
        }
    }

    private inner class WifiCallback : ConnectivityManager.NetworkCallback {
        constructor() : super()

        @RequiresApi(Build.VERSION_CODES.S)
        constructor(flags: Int) : super(flags)

        override fun onAvailable(network: Network) = available(this, network)
        override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) =
            observe(this, network, capabilities)
        override fun onLost(network: Network) = forget(this, network)
    }

    private fun available(owner: ConnectivityManager.NetworkCallback, network: Network) {
        synchronized(lock) {
            if (callback !== owner || networks.containsKey(network)) return
            networks[network] = null
        }
        refresh()
    }

    private fun observe(owner: ConnectivityManager.NetworkCallback, network: Network, capabilities: NetworkCapabilities) {
        val ssid = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && physicalWifi(capabilities)) {
            (capabilities.transportInfo as? WifiInfo)?.let(::associatedName)
        } else null
        synchronized(lock) {
            if (callback !== owner || !networks.containsKey(network) || networks[network] == ssid) return
            networks[network] = ssid
        }
        refresh()
    }

    private fun forget(owner: ConnectivityManager.NetworkCallback, network: Network) {
        synchronized(lock) {
            if (callback !== owner || !networks.containsKey(network)) return
            networks.remove(network)
        }
        refresh()
    }

    companion object {
        private val visibleHost = AtomicReference<Any?>()

        data class ConnectedChoices(val names: List<String> = emptyList(), val issue: String? = null)

        /** A bounded callback read for the scene editor, independent of the main Core. */
        fun connectedChoices(): ConnectedChoices {
            val context = PolarisApplication.application
            connectedReadIssue(context)?.let { return ConnectedChoices(issue = it) }
            val changed = ArrayBlockingQueue<Unit>(1)
            val observer = AssociatedWifi {
                changed.offer(Unit)
                true
            }
            try {
                synchronized(observer.lock) {
                    observer.registerLocked()
                    if (observer.callback == null) {
                        return ConnectedChoices(issue = connectedReadIssue(context) ?: "readFailed")
                    }
                }
                val deadline = SystemClock.elapsedRealtime() + 750
                while (true) {
                    val snapshot = observer.snapshot()
                    if (snapshot?.complete == true) return ConnectedChoices(snapshot.names)
                    val remaining = deadline - SystemClock.elapsedRealtime()
                    if (remaining <= 0 || changed.poll(remaining, TimeUnit.MILLISECONDS) == null) {
                        val last = observer.snapshot()
                        val issue = if (last?.complete == true) null else connectedReadIssue(context) ?: "readFailed"
                        return ConnectedChoices(last?.names.orEmpty(), issue)
                    }
                }
            } finally {
                observer.close()
            }
        }

        private fun connectedReadIssue(context: Context): String? = when (wifiLocationEnabled(context)) {
            null -> "serviceUnavailable"
            false -> "locationDisabled"
            true -> if (hasWifiAccess(context)) null else "accessDenied"
        }

        fun hostStarted(owner: Any) {
            visibleHost.set(owner)
            hostPermissionChanged()
        }

        fun hostStopped(owner: Any) {
            if (visibleHost.compareAndSet(owner, null)) {
                hostPermissionChanged()
            }
        }

        fun hostPermissionChanged() {
            MainKernelAttemptRegistry.ownerForDrain()?.attempt?.associatedWifi?.permissionChanged()
        }

        private fun hasWifiAccess(context: Context): Boolean {
            if (!hasPreciseWifiPermission(context)) return false
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.BAKLAVA) return true
            val manager = context.getSystemService(AppOpsManager::class.java) ?: return false
            return manager.checkOpNoThrow(
                AppOpsManager.OPSTR_FINE_LOCATION, Process.myUid(), context.packageName, null,
            ) == AppOpsManager.MODE_ALLOWED
        }
    }
}

private fun physicalWifi(capabilities: NetworkCapabilities?): Boolean =
    capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true &&
        capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) &&
        !capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)

private fun associatedName(info: WifiInfo): String? =
    if (info.supplicantState == SupplicantState.COMPLETED) decodeAssociatedSSID(info.ssid) else null

// WifiInfo quotes UTF-8 and returns undecodable bytes as unquoted hex.
internal fun decodeAssociatedSSID(value: String?): String? {
    if (value == null || value.length < 3 || value.first() != '"' || value.last() != '"') return null
    return value.substring(1, value.lastIndex).takeIf { it.toByteArray(Charsets.UTF_8).size <= 32 }
}

internal fun hasPreciseWifiPermission(context: Context): Boolean =
    ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_FINE_LOCATION) ==
        PackageManager.PERMISSION_GRANTED

internal fun wifiLocationEnabled(context: Context): Boolean? =
    context.getSystemService(LocationManager::class.java)?.let(LocationManagerCompat::isLocationEnabled)
