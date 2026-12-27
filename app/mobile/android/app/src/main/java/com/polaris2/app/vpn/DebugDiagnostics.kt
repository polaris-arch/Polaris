package com.polaris2.app.vpn

import android.app.ActivityManager
import android.content.Context
import android.content.res.Configuration
import android.os.Build
import android.os.Debug
import android.os.Process
import android.util.Log
import com.polaris2.app.BuildConfig
import com.polaris2.app.R
import java.io.File
import java.io.RandomAccessFile
import java.util.Locale
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.system.exitProcess

/** Debug-only local evidence. Exported text must pass the Rust report redactor before sharing. */
object DebugDiagnostics {
    private const val LIMIT = 128 * 1024
    private val installed = AtomicBoolean(false)

    fun install(context: Context) {
        if (!BuildConfig.DEBUG || !installed.compareAndSet(false, true)) return
        val file = File(context.noBackupFilesDir, "debug-last-crash.txt")
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, error ->
            try {
                val _ = runCatching {
                    file.writeText("time=${System.currentTimeMillis()} thread=${thread.name}\n" +
                        Log.getStackTraceString(error).take(LIMIT))
                }
            } finally {
                // Keep Android's normal crash handling; recording must never swallow a fatal error.
                if (previous != null) previous.uncaughtException(thread, error)
                else {
                    Process.killProcess(Process.myPid())
                    exitProcess(10)
                }
            }
        }
    }

    private fun tail(file: File, unavailable: String): String {
        if (!file.isFile) return unavailable
        return RandomAccessFile(file, "r").use { input ->
            val size = minOf(input.length(), LIMIT.toLong()).toInt()
            input.seek(input.length() - size)
            val bytes = ByteArray(size)
            input.readFully(bytes)
            bytes.toString(Charsets.UTF_8)
        }
    }

    /** Use the report language selected by the exporter without changing the device or app locale. */
    internal fun reportCopy(context: Context, languageTag: String?): Context {
        val requested = Locale.forLanguageTag(languageTag.orEmpty())
        val tag = when {
            requested.language != "zh" -> "en-US"
            requested.script == "Hant" ||
                (requested.script.isEmpty() && requested.country in setOf("TW", "HK", "MO")) -> "zh-Hant"
            else -> "zh-Hans"
        }
        val configuration = Configuration(context.resources.configuration)
        configuration.setLocale(Locale.forLanguageTag(tag))
        return context.createConfigurationContext(configuration)
    }

    /** Runs on a worker: logcat is bounded by line count, time, and bytes read into IPC. */
    @Synchronized
    fun collect(context: Context, languageTag: String?): String {
        check(BuildConfig.DEBUG)
        val copy = reportCopy(context, languageTag)
        val unavailable = copy.getString(R.string.android_diagnostic_unavailable)
        return buildString {
            appendLine(copy.getString(R.string.android_diagnostic_android, Build.VERSION.RELEASE, Build.VERSION.SDK_INT))
            appendLine(copy.getString(R.string.android_diagnostic_device, Build.MANUFACTURER, Build.MODEL, Build.SUPPORTED_ABIS.joinToString()))
            appendLine(copy.getString(R.string.android_diagnostic_app, BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE))
            // Framework PSS includes graphics attributed outside the process maps.
            val memory = Debug.MemoryInfo()
            Debug.getMemoryInfo(memory)
            append("android_memory total_pss_kib=${memory.totalPss}")
            for (key in listOf("java-heap", "native-heap", "code", "stack", "graphics", "private-other", "system")) {
                memory.getMemoryStat("summary.$key")?.toLongOrNull()?.let { append(" ${key}_kib=$it") }
            }
            appendLine()
            appendLine()
            appendLine(copy.getString(R.string.android_diagnostic_probe_heading))
            runCatching { "NIC_BIND_PROBE=" + InterfaceBindingDiagnostics.collect() }
                .onSuccess { appendLine(it) }
                .onFailure {
                    appendLine("NIC_BIND_PROBE_UNAVAILABLE")
                    appendLine(copy.getString(R.string.android_diagnostic_probe_unavailable))
                }
            appendLine()
            appendLine(copy.getString(R.string.android_diagnostic_exits_heading))
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                runCatching {
                    val manager = context.getSystemService(ActivityManager::class.java)
                    val exits = manager.getHistoricalProcessExitReasons(context.packageName, 0, 5)
                    if (exits.isEmpty()) appendLine(copy.getString(R.string.android_diagnostic_no_exits))
                    // Keep the machine-readable field names and Android's description verbatim.
                    for (exit in exits) {
                        appendLine("time=${exit.timestamp} process=${exit.processName} pid=${exit.pid} " +
                            "reason=${exit.reason} status=${exit.status} importance=${exit.importance} " +
                            "pssKB=${exit.pss} rssKB=${exit.rss} description=${exit.description}")
                    }
                    appendLine(copy.getString(R.string.android_diagnostic_exit_reasons))
                }.onFailure { appendLine(copy.getString(R.string.android_diagnostic_exit_unavailable, it.javaClass.simpleName)) }
            } else appendLine(copy.getString(R.string.android_diagnostic_requires_android_11))

            appendLine()
            appendLine(copy.getString(R.string.android_diagnostic_exception_heading))
            appendLine(runCatching { tail(File(context.noBackupFilesDir, "debug-last-crash.txt"), unavailable) }
                .getOrDefault(unavailable))
            appendLine()
            appendLine(copy.getString(R.string.android_diagnostic_logcat_heading))
            val output = File(context.cacheDir, "debug-logcat.tmp")
            var process: java.lang.Process? = null
            try {
                process = ProcessBuilder("logcat", "-d", "-t", "600", "-v", "threadtime",
                    "-b", "main", "-b", "system", "-b", "crash", "--uid=${Process.myUid()}")
                    .redirectErrorStream(true).redirectOutput(output).start()
                if (!process.waitFor(3, TimeUnit.SECONDS)) {
                    process.destroyForcibly()
                    appendLine(copy.getString(R.string.android_diagnostic_logcat_timeout))
                } else if (process.exitValue() != 0) appendLine(copy.getString(R.string.android_diagnostic_logcat_unavailable))
                appendLine(tail(output, unavailable))
            } catch (error: Exception) {
                appendLine(copy.getString(R.string.android_diagnostic_logcat_error, error.javaClass.simpleName))
            } finally {
                process?.destroy()
                output.delete()
            }
            appendLine(copy.getString(R.string.android_diagnostic_tombstone_hint))
        }
    }
}
