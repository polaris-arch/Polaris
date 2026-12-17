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
import io.nekohasekai.libbox.CommandServer
import io.nekohasekai.libbox.WidgetStatus
import org.json.JSONObject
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
    /** 安装以来累计的流量及连接结果。 */
    val traffic: WidgetTraffic,
)

internal data class WidgetTraffic(
    val download: Long = 0,
    val upload: Long = 0,
    val nonCellular: Long = 0,
    val cellular: Long = 0,
    val connectionsSucceeded: Long = 0,
    val connectionsFailed: Long = 0,
) {
    operator fun plus(other: WidgetTraffic) = WidgetTraffic(
        download + other.download, upload + other.upload, nonCellular + other.nonCellular,
        cellular + other.cellular, connectionsSucceeded + other.connectionsSucceeded,
        connectionsFailed + other.connectionsFailed,
    )

    fun toJson() = JSONObject()
        .put("download", download).put("upload", upload)
        .put("nonCellular", nonCellular).put("cellular", cellular)
        .put("connectionsSucceeded", connectionsSucceeded).put("connectionsFailed", connectionsFailed)

    companion object {
        fun fromJson(value: JSONObject) = WidgetTraffic(
            value.getLong("download"), value.getLong("upload"),
            // Earlier releases recorded just direction. Their traffic must stay unclassified.
            value.optLong("nonCellular"), value.optLong("cellular"),
            value.optLong("connectionsSucceeded"), value.optLong("connectionsFailed"),
        )

        fun fromStatus(message: WidgetStatus) = WidgetTraffic(
            message.downlinkTotal, message.uplinkTotal, message.nonCellularTotal, message.cellularTotal,
            message.connectionsSucceeded, message.connectionsFailed,
        )
    }
}

/**
 * 安装以来累计。快照包含同一个 CommandServer 下所有代次；[earlier] 是之前服务会话的用量。
 * 存盘存的是相加后的总数，写多少次都不会重复计。
 */
internal class TrafficTotal(private var earlier: WidgetTraffic) {
    private var generation = 0L
    private var finished = false
    private var run = WidgetTraffic()

    @get:Synchronized
    val value get() = earlier + run

    /** Keep the file write in the same order as the accepted samples. */
    @Synchronized
    fun record(
        generation: Long,
        reading: WidgetTraffic?,
        terminal: Boolean = false,
        persist: (WidgetTraffic) -> Unit,
    ) {
        if (generation < this.generation || (generation == this.generation && finished)) return
        if (generation > this.generation) {
            earlier = value
            run = WidgetTraffic()
            this.generation = generation
        }
        if (reading != null) run = reading
        finished = terminal
        persist(value)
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

internal fun quickCount(count: Long): String {
    if (count < 10_000) return count.toString()
    val suffixes = listOf("K", "M", "B", "T")
    var value = count / 1_000.0
    var unit = 0
    while (value >= 999.5 && unit < suffixes.lastIndex) {
        value /= 1_000
        unit++
    }
    val digits = if (value >= 100) 0 else if (value >= 10) 1 else 2
    return "%.${digits}f%s".format(Locale.US, value, suffixes[unit])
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
    private const val TRAFFIC_SAVE_INTERVAL_MS = 60_000L

    /** [MainActivity] 是导出的，没有这个只在本进程内有效的令牌，别的应用发个 Intent 就能替用户连上。 */
    private val connectToken = UUID.randomUUID().toString()

    private val mainHandler = Handler(Looper.getMainLooper())
    private val worker = ThreadPoolExecutor(1, 1, 10, TimeUnit.SECONDS, LinkedBlockingQueue<Runnable>()) {
        Thread(it, "polaris-quick-controls")
    }.apply { allowCoreThreadTimeOut(true) }

    @Volatile private var service = ServiceState.Stopped
    @Volatile private var connectedAt = 0L
    @Volatile private var trafficGeneration = 0L

    /** 定时写与关闭线程的末次写由 [TrafficTotal] 串行。 */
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
            trafficGeneration += 1
            connectedAt = SystemClock.elapsedRealtime()
            attempting = false
            startFailed = false
        }
        service = next
        refresh()
    }

    private fun saveTraffic(total: WidgetTraffic) {
        trafficSavedAt = SystemClock.elapsedRealtime()
        runCatching { SystemStart.setTrafficTotal(PolarisApplication.application, total) }
            .onFailure { Log.w(TAG, "保存累计流量失败", it) }
    }

    /** 亮屏复用通知栏的状态回执，由它控制采样频率。 */
    fun onTraffic(reading: WidgetTraffic) {
        if (service != ServiceState.Started) return
        val generation = trafficGeneration
        worker.execute {
            traffic.record(generation, reading) { total ->
                if (SystemClock.elapsedRealtime() - trafficSavedAt >= TRAFFIC_SAVE_INTERVAL_MS) saveTraffic(total)
            }
        }
        refresh()
    }

    fun readTraffic(server: CommandServer): WidgetTraffic? = runCatching {
        server.readWidgetStatus()?.takeIf { it.trafficAvailable }?.let(WidgetTraffic::fromStatus)
    }
        .onFailure { Log.w(TAG, "读取小组件流量快照失败 type=${it.javaClass.simpleName}") }
        .getOrNull()

    /** 原服务完成退场后，关闭线程在释放 CommandServer、回执 Stop 前落盘。 */
    fun persistFinalTraffic(server: CommandServer?) {
        val generation = trafficGeneration
        val reading = server?.let(::readTraffic)
        traffic.record(generation, reading, terminal = true, persist = ::saveTraffic)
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
            traffic.value,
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
