// 本仓自有文件（非移植）。
package com.polaris2.app.vpn

import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import androidx.core.content.ContextCompat
import com.polaris2.app.MainActivity
import com.polaris2.app.R
import java.util.Locale
import java.util.UUID
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit

/** 磁贴和桌面小组件显示的状态。 */
internal enum class QuickState(val label: Int) {
    Connected(R.string.quick_connected),
    Connecting(R.string.quick_connecting),
    Disconnecting(R.string.quick_disconnecting),
    Disconnected(R.string.quick_disconnected),
    NeedsApp(R.string.quick_needs_app),
}

internal class QuickSnapshot(
    val state: QuickState,
    val node: String?,
    val connectedAt: Long,
    /** 分流策略：`smart`、`global` 或 `direct`；从没保存过配置时为空。 */
    val routing: String,
    /** 安装以来累计的下载和上传。 */
    val traffic: Pair<Long, Long>?,
)

/**
 * 安装以来累计的下载和上传。内核只报本次运行的读数，每换一个内核都从零开始；[earlier] 是之前那些内核用掉的。
 * 存盘存的是相加后的总数，写多少次都不会重复计。
 */
internal class TrafficTotal(private var earlier: Pair<Long, Long>) {
    private var run = 0L to 0L

    val value get() = (earlier.first + run.first) to (earlier.second + run.second)

    fun onNewCore() {
        earlier = value
        run = 0L to 0L
    }

    fun onReading(download: Long, upload: Long) {
        // 内核在同一次连接里重建时状态不变，只有读数会变小。
        if (download < run.first || upload < run.second) onNewCore()
        run = download to upload
    }
}

/** 与 App 的 `fmtBytes` 同一写法：1024 进制，三位有效数字。 */
internal fun quickBytes(bytes: Long): String {
    val units = listOf("B", "KB", "MB", "GB", "TB")
    var value = bytes.toDouble()
    var unit = 0
    while (value >= 1024 && unit < units.lastIndex) {
        value /= 1024
        unit++
    }
    val digits = if (unit == 0 || value >= 100) 0 else if (value >= 10) 1 else 2
    return "%.${digits}f %s".format(Locale.US, value, units[unit])
}

/** [canStart] 要读盘，只在没有内核时才问。 */
internal fun quickState(service: ServiceState, canStart: () -> Boolean): QuickState = when (service) {
    ServiceState.Started -> QuickState.Connected
    ServiceState.Starting -> QuickState.Connecting
    ServiceState.Stopping -> QuickState.Disconnecting
    ServiceState.Stopped -> if (canStart()) QuickState.Disconnected else QuickState.NeedsApp
}

/**
 * 快捷设置磁贴与桌面小组件的共用部分：显示什么、点了做什么。
 *
 * 状态只来自本进程的 [BoxService]。进程没了隧道也就没了，所以新进程里的初值 `Stopped` 就是事实。
 */
internal object QuickControls {
    private const val TAG = "PolarisQuickControls"
    private const val EXTRA_CONNECT = "com.polaris2.app.vpn.QUICK_CONNECT"
    private const val TRAFFIC_INTERVAL_MS = 10_000L
    private const val TRAFFIC_SAVE_INTERVAL_MS = 60_000L

    /** [MainActivity] 是导出的，没有这个只在本进程内有效的令牌，别的应用发个 Intent 就能替用户连上。 */
    private val connectToken = UUID.randomUUID().toString()

    private val mainHandler = Handler(Looper.getMainLooper())
    private val worker = ThreadPoolExecutor(1, 1, 10, TimeUnit.SECONDS, LinkedBlockingQueue<Runnable>()) {
        Thread(it, "polaris-quick-controls")
    }.apply { allowCoreThreadTimeOut(true) }

    @Volatile private var service = ServiceState.Stopped
    @Volatile private var connectedAt = 0L
    private var trafficAt = 0L

    /** 只在 [worker] 里读写。 */
    private val traffic by lazy { TrafficTotal(SystemStart.trafficTotal(PolarisApplication.application)) }
    private var trafficSavedAt = 0L

    /** 有一次从这里发起的连接还没有结果。系统发起的起核被拒不算，那不说明用户自己点会失败。 */
    @Volatile private var attempting = false

    /** 上次从这里连没有成功，再点一次也多半失败；改由 App 去连，用户才看得到原因。 */
    @Volatile private var startFailed = false

    /** 刚在小组件上点的分流策略。Rust 处理完之前先按它显示，没切成再变回来。 */
    @Volatile private var chosenRouting: String? = null

    /** 正在显示的磁贴；只在主线程读写，[refresh] 另外只判它是否为空。 */
    @Volatile var tile: QuickTile? = null

    fun onServiceState(next: ServiceState) {
        if (next == ServiceState.Started) {
            connectedAt = SystemClock.elapsedRealtime()
            attempting = false
            startFailed = false
        }
        if (next == ServiceState.Started || service == ServiceState.Started) {
            worker.execute { if (next == ServiceState.Started) traffic.onNewCore() else saveTraffic() }
            trafficAt = 0L
        }
        service = next
        refresh()
    }

    private fun saveTraffic() {
        trafficSavedAt = SystemClock.elapsedRealtime()
        runCatching { SystemStart.setTrafficTotal(PolarisApplication.application, traffic.value) }
            .onFailure { Log.w(TAG, "保存累计流量失败", it) }
    }

    /**
     * 通知栏的状态流每秒给一次本次运行的流量，熄屏时它自己会停。磁贴在展开的面板里每次都跟，小组件隔十秒；
     * 存盘隔一分钟，亮屏时进程被杀最多少计这一段。熄屏期间的用量要等亮屏后才读得到：在那之前断开、
     * 重建内核或进程被杀，从熄屏起的这一段就漏掉了。
     */
    fun onTraffic(download: Long, upload: Long) {
        if (service != ServiceState.Started || download + upload <= 0) return
        val now = SystemClock.elapsedRealtime()
        worker.execute {
            traffic.onReading(download, upload)
            if (now - trafficSavedAt >= TRAFFIC_SAVE_INTERVAL_MS) saveTraffic()
        }
        if (tile == null && trafficAt != 0L && now - trafficAt < TRAFFIC_INTERVAL_MS) return
        trafficAt = now
        refresh()
    }

    fun onStartFailed() {
        if (!attempting) return
        attempting = false
        startFailed = true
        refresh()
    }

    fun onRoutingChosen(mode: String) {
        chosenRouting = mode
        refresh()
    }

    /** [mode] 为空时只是重画。 */
    fun onRoutingSettled(mode: String?) {
        if (mode != null && mode == chosenRouting) chosenRouting = null
        refresh()
    }

    /** 按当前状态重画。读盘和算摘要放工作线程，调用方可能持有 [BoxService] 的锁。 */
    fun refresh() = worker.execute {
        val context = PolarisApplication.application
        val hasWidget = QuickWidget.exists(context)
        if (!hasWidget && tile == null) return@execute
        val quick = SystemStart.quickConnect(context)
        val connected = service == ServiceState.Started || service == ServiceState.Stopping
        val choice = quick.optJSONObject("running")?.takeIf { connected } ?: quick
        val snapshot = QuickSnapshot(
            quickState(service) { !startFailed && runCatching { SystemStart.requireUserStart(context) }.isSuccess },
            when (choice.optString("exit")) {
                "auto" -> context.getString(R.string.quick_auto_node)
                "direct" -> context.getString(R.string.quick_routing_direct)
                "block" -> context.getString(R.string.quick_exit_block)
                else -> choice.optString("node").ifEmpty { null }
            },
            connectedAt,
            chosenRouting ?: choice.optString("proxyMode"),
            traffic.value.takeIf { connected || it != 0L to 0L },
        )
        if (hasWidget) QuickWidget.render(context, snapshot)
        mainHandler.post { tile?.show(snapshot) }
    }

    /** 磁贴只有一个点击动作。返回值同 [connect]。 */
    fun toggle(context: Context): Boolean {
        if (service != ServiceState.Started && service != ServiceState.Starting) return connect(context)
        disconnect(context)
        return true
    }

    fun disconnect(context: Context) {
        // 画面可能是进程被杀前留下的，那时没有服务接收下面的广播：准入和画面都得在这里处理。
        SystemStart.forget(context, "用户断开")
        BoxService.requestStop(context)
        refresh()
    }

    /** 沿用上次的配置连接。返回 `false` 表示这次只能打开 App 去连。 */
    fun connect(context: Context): Boolean {
        // 关闭完成前再起服务，新请求等不到前台通知，系统会因此终止进程；已连接时则无事可做。
        if (service != ServiceState.Stopped) return true
        return try {
            check(!startFailed) { "上次快捷连接没有成功" }
            // 会把别的 VPN 换下来，所以只能在用户点了连接之后问，不能用来决定显示什么。
            check(VpnService.prepare(context) == null) { "未授予 VPN 权限" }
            SystemStart.admitUserStart(context)
            attempting = true
            ContextCompat.startForegroundService(context, Intent(context, PolarisVpnService::class.java))
            true
        } catch (e: Exception) {
            Log.i(TAG, "快捷连接改由 App 发起：${e.message}")
            false
        }
    }

    /** 与桌面图标同形的 Intent，已在运行的 App 只会被带到前台。[connect] 为真时 App 起来后自动连接。 */
    fun openApp(context: Context, connect: Boolean): Intent = Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_LAUNCHER)
        .setClass(context, MainActivity::class.java)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        .apply { if (connect) putExtra(EXTRA_CONNECT, connectToken) }

    fun isConnectRequest(intent: Intent): Boolean = intent.getStringExtra(EXTRA_CONNECT) == connectToken
}
