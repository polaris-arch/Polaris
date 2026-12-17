// 本仓自有文件（非移植）。
package com.polaris2.app.vpn

import android.content.Context
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.util.Log
import java.io.File
import java.security.MessageDigest
import org.json.JSONArray
import org.json.JSONObject

/**
 * **不经桥的起核**（系统发起：always-on VPN / 开机接收器 / 进程被回收后系统重拉）的配置来源与准入。
 *
 * # 缺陷来由
 *
 * 配置此前只存在于进程内存（[`VpnBridge`] 的 `config`，唯一入口是 Rust 经 `start` 命令交来）。
 * 系统以 `android.net.VpnService` 意图拉起服务时根本没有桥调用 ⇒ `BoxService.startKernel` 拿到
 * `null` ⇒ 抛错自停。设置页却在引导用户去开「始终开启的 VPN」—— 那条路**一定**失败。
 *
 * # 真值单一：只保存实际交给内核并通过就绪门的配置字节
 *
 * Rust 生成的 `configContent` 由获得原生归属的 [BoxService] 验证并提交。`config_path` =
 * `app_config_dir()/polaris/singbox-runtime.json`，而 Tauri Android 的 `app_config_dir()` 就是
 * `Context.getDataDir()`（`tauri-2.11.5/mobile/android/.../PathPlugin.kt` 的 `getConfigDir`）。
 * 等待原生准入期间，App 的候选配置保留在内存里，系统仍能用同一份已保存的配置起核。
 *
 * # 本类自己只存一样东西：「最近一次**经桥成功**起核的配置摘要」（sha256）
 *
 * 放 `noBackupFilesDir`（不进自动备份、不在外部存储）。它回答两个问题：
 *  · **准入**：它在 ⇔ 用户最后一次的意图是「连着」。用户主动断开（应用内断开 / 通知栏「断开」/
 *    系统里撤销授权）即删 ⇒ 之后系统再拉起服务也只会留一行日志然后自停，不会违背用户意图重连。
 *  · **身份**：重启必须验证保存配置的摘要。两文件提交期间或提交中断后，缺失或不匹配都拒绝起核。
 *
 * # 开机自动连接开关（`autoStart` 的 Android 腿）
 *
 * 同目录另一个标记文件：存在 ⇔ 用户在设置 → 通用里打开了「开机自动连接」。它是 Rust
 * `auto_start_set` 经桥写进来的（与桌面 `auto_start_set` 写 OS launch agent 同构 —— 真值住在
 * 执行开机动作的那一方，因为开机那一刻 Rust 根本没有在跑）。消费方只有 [`BootReceiver`]。
 */
internal object SystemStart {
    private const val TAG = "PolarisSystemStart"

    /** Rust `lib.rs` setup 里 `app_config_dir().join("polaris")` 的那一段。A13 逐字对拍。 */
    private const val RUST_CONFIG_SUBDIR = "polaris"

    /** Rust `ProxyRuntime::runtime_config_path` 的文件名。A13 逐字对拍。 */
    private const val RUST_RUNTIME_CONFIG_FILE = "singbox-runtime.json"

    /** Rust polaris_store::mesh_guard::REQUIRED_MARKER_FILE; present from Preparing onward. */
    private const val MANAGED_MARKER_FILE = "mesh-route-state.required"

    /** 最近一次经桥成功起核的配置摘要（存在 ⇔ 允许不经桥起核）。 */
    private const val STARTED_DIGEST_FILE = "system-start.sha256"

    /**
     * 同一份摘要，但 [forget] 不删它：用户断开之后自己点磁贴或小组件，仍能用上次的配置连上。
     * 系统发起的起核只认 [STARTED_DIGEST_FILE]，不认它。
     */
    private const val LAST_START_DIGEST_FILE = "last-start.sha256"

    /** Rust `ConfigManager` 保存用户配置的文件名。A13 逐字对拍。 */
    private const val RUST_USER_CONFIG_FILE = "config.json"

    /** Rust `quick_connect.rs` 写给磁贴和小组件的状态。A13 逐字对拍。 */
    private const val QUICK_CONNECT_FILE = "quick-connect.json"

    /** 上一次连接的累计下载和上传，断开后给小组件显示。与上面那份放在一起，备份规则也就一样。 */
    private const val QUICK_TRAFFIC_FILE = "quick-traffic.json"

    /** 「开机自动连接」开关（存在 ⇔ 开）。 */
    private const val BOOT_AUTO_CONNECT_FILE = "boot-auto-connect"
    private var disconnectGeneration = 0L

    @Synchronized
    fun generation(): Long = disconnectGeneration

    private fun runtimeConfig(context: Context): File =
        File(File(context.dataDir, RUST_CONFIG_SUBDIR), RUST_RUNTIME_CONFIG_FILE)

    private fun quickConnectFile(context: Context): File =
        File(File(context.dataDir, RUST_CONFIG_SUBDIR), QUICK_CONNECT_FILE)

    private fun managedMarker(context: Context): File =
        File(File(context.dataDir, RUST_CONFIG_SUBDIR), MANAGED_MARKER_FILE)

    /** Only ENOENT proves legacy admission. Any other stat failure remains unknown and blocks. */
    fun requireLegacyAllowed(context: Context) {
        LegacySystemStartFence.requireOpen()
        val marker = managedMarker(context)
        try {
            Os.stat(marker.path)
            error("android: 受管路由已开始迁移，旧摘要自启被拒")
        } catch (error: ErrnoException) {
            if (error.errno != OsConstants.ENOENT) {
                throw IllegalStateException("android: 无法核实受管路由标记，旧摘要自启被拒", error)
            }
        }
        LegacySystemStartFence.requireOpen()
    }

    private fun digestFile(context: Context): File = File(context.noBackupFilesDir, STARTED_DIGEST_FILE)

    private fun lastStartDigestFile(context: Context): File = File(context.noBackupFilesDir, LAST_START_DIGEST_FILE)

    private fun bootFlagFile(context: Context): File = File(context.noBackupFilesDir, BOOT_AUTO_CONNECT_FILE)

    internal fun sha256(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    /** Commit the actual restart source, never a diagnostic snapshot. Caller owns BoxService. */
    @Synchronized
    fun persistRuntime(context: Context, config: String, expectedDigest: String,
                       expectedGeneration: Long, allowed: () -> Boolean, publish: () -> Boolean): Boolean {
        check(disconnectGeneration == expectedGeneration && allowed()) { "runtime persistence owner expired" }
        requireLegacyAllowed(context)
        check(config.isNotEmpty() && sha256(config.toByteArray(Charsets.UTF_8)) == expectedDigest) {
            "runtime persistence digest mismatch"
        }
        val admission = digestFile(context)
        val lastStart = lastStartDigestFile(context)
        // Two files cannot be renamed atomically together. Missing/mismatched digest
        // denies restart throughout the update, including a crash between renames.
        fun invalidate() {
            for (digest in listOf(admission, lastStart)) {
                check(!digest.exists() || digest.delete()) { "cannot revoke runtime restart admission" }
            }
            syncDirectory(context.noBackupFilesDir)
        }
        invalidate()
        try {
            val runtime = runtimeConfig(context)
            val parent = checkNotNull(runtime.parentFile)
            check(OsConstants.S_ISDIR(Os.lstat(parent.path).st_mode)) { "runtime persistence path is not a directory" }
            Os.chmod(parent.path, 0b111000000)
            writeDurably(runtime, config)
            check(disconnectGeneration == expectedGeneration && allowed()) { "runtime persistence owner expired" }
            requireLegacyAllowed(context)
            writeDurably(lastStart, expectedDigest)
            writeDurably(admission, expectedDigest)
            requireLegacyAllowed(context)
            check(disconnectGeneration == expectedGeneration && allowed()) { "runtime persistence owner expired" }
            return publish().also { if (!it) invalidate() }
        } catch (failure: Throwable) {
            // Never roll a published graph back, or restore stale restart permission.
            try { invalidate() } catch (cleanup: Throwable) { failure.addSuppressed(cleanup) }
            throw failure
        }
    }

    private fun syncDirectory(directory: File) {
        // Public API21 flags: do not follow a replaced final symlink or block on a FIFO.
        // Validate the opened descriptor itself before syncing, not a racy path lookup.
        val fd = Os.open(directory.path,
            OsConstants.O_RDONLY or OsConstants.O_NOFOLLOW or OsConstants.O_NONBLOCK, 0)
        var failure: Throwable? = null
        try {
            check(OsConstants.S_ISDIR(Os.fstat(fd).st_mode)) { "runtime persistence path is not a directory" }
            Os.fsync(fd)
        } catch (error: Throwable) {
            failure = error
            throw error
        } finally {
            try {
                Os.close(fd)
            } catch (closeFailure: Throwable) {
                val primary = failure
                if (primary != null) primary.addSuppressed(closeFailure) else throw closeFailure
            }
        }
    }

    private fun writeDurably(target: File, content: String) {
        val parent = checkNotNull(target.parentFile)
        check(parent.isDirectory) { "runtime persistence directory missing" }
        val tmp = File(parent, ".${target.name}.${java.util.UUID.randomUUID()}.tmp")
        check(tmp.createNewFile()) { "runtime persistence temporary already exists" }
        try {
            Os.chmod(tmp.path, 0b110000000)
            java.io.FileOutputStream(tmp).use { output ->
                output.write(content.toByteArray(Charsets.UTF_8))
                output.fd.sync()
            }
            Os.rename(tmp.path, target.path)
            syncDirectory(parent)
        } finally { tmp.delete() }
    }

    /** 用户主动断开（或其它「不应再自启」的时刻）：删摘要。幂等。 */
    @Synchronized
    fun forget(context: Context, why: String) {
        disconnectGeneration++
        if (digestFile(context).delete()) Log.i(TAG, "已撤销系统发起起核的准入：$why")
    }

    /**
     * 不经桥起核时取配置。失败一律抛带原因的异常（调用方把原话记日志 / 交给结账），**不返回 null** ——
     * 「为什么没起」在开机场景下没有任何界面能展示，logcat 里那一行是唯一的证据。
     */
    @Synchronized
    fun load(context: Context): String {
        requireLegacyAllowed(context)
        val digest = runCatching { digestFile(context).readText().trim() }.getOrNull()
            ?: error("android: 不经桥起核被拒：用户上次主动断开，或从未成功起核过")
        val file = runtimeConfig(context)
        val bytes = runCatching { file.readBytes() }.getOrNull()
            ?: error("android: 不经桥起核被拒：找不到 ${file.path}")
        if (sha256(bytes) != digest) {
            error("android: 不经桥起核被拒：盘上配置已被一次未成功的起核尝试覆盖，不是最近一次成功起核的那份")
        }
        requireLegacyAllowed(context)
        return String(bytes, Charsets.UTF_8)
    }

    /** 磁贴和小组件要显示的节点与分流策略，以及 App 最近一次确认已生效的配置摘要；还没有就是空对象。 */
    fun quickConnect(context: Context): JSONObject =
        runCatching { JSONObject(quickConnectFile(context).readText()) }.getOrDefault(JSONObject())

    private fun quickTrafficFile(context: Context): File =
        File(File(context.dataDir, RUST_CONFIG_SUBDIR), QUICK_TRAFFIC_FILE)

    fun lastTraffic(context: Context): Pair<Long, Long>? = runCatching {
        JSONArray(quickTrafficFile(context).readText()).let { it.getLong(0) to it.getLong(1) }
    }.getOrNull()

    /** 连上时传空：这次若没能正常结束，宁可不显示，也不拿更早那次的充数。 */
    fun setLastTraffic(context: Context, traffic: Pair<Long, Long>?) {
        val file = quickTrafficFile(context)
        if (traffic == null) file.delete()
        else writeAtomically(file, "[${traffic.first},${traffic.second}]")
    }

    /** 用户点「连接」时能否沿用上次的配置。能就返回它的摘要，不能就抛出原因，由 App 去连。 */
    @Synchronized
    fun requireUserStart(context: Context): String {
        requireLegacyAllowed(context)
        return requireUserStart(
            lastStartDigestFile(context),
            runtimeConfig(context),
            File(File(context.dataDir, RUST_CONFIG_SUBDIR), RUST_USER_CONFIG_FILE),
            quickConnect(context).optString("configDigest"),
            MainDualModeEndpointTombstone,
        )
    }

    internal fun requireUserStart(
        lastStart: File, runtime: File, saved: File, appliedDigest: String, endpoints: DualModeEndpointTombstone,
    ): String {
        check(lastStart.isFile) { "android: 还没有成功连接过" }
        val digest = lastStart.readText()
        val config = runtime.readBytes()
        check(sha256(config) == digest) { "android: 上次的内核配置不完整" }
        check(sha256(saved.readBytes()) == appliedDigest) { "android: 上次连接之后配置变过" }
        endpoints.requireFreshBridgeEndpoint(String(config, Charsets.UTF_8))
        return digest
    }

    /**
     * 用户主动连接：恢复 [forget] 撤掉的准入，随后起的服务照常走 [load]。
     * 只能由用户的点击走到这里，系统发起的起核不许调用，否则断开之后会被自动连回去（A13 守着）。
     */
    @Synchronized
    fun admitUserStart(context: Context) = writeDurably(digestFile(context), requireUserStart(context))

    fun setBootAutoConnect(context: Context, enabled: Boolean) {
        val flag = bootFlagFile(context)
        if (enabled) {
            writeAtomically(flag, "1")
        } else if (flag.exists() && !flag.delete()) {
            error("android: 删除开机自动连接标记失败：${flag.path}")
        }
    }

    fun bootAutoConnect(context: Context): Boolean = bootFlagFile(context).exists()

    /** 先写临时文件再 rename：写到一半断电不会留下一个「存在但内容残缺」的摘要。 */
    private fun writeAtomically(target: File, content: String) {
        target.parentFile?.mkdirs()
        val tmp = File(target.parentFile, "${target.name}.tmp")
        tmp.writeText(content)
        if (!tmp.renameTo(target)) {
            tmp.delete()
            error("android: 写 ${target.path} 失败")
        }
    }
}
