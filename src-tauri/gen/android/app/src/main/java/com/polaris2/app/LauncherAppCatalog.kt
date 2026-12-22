package com.polaris2.app

import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.os.Build
import android.util.Log
import java.util.Locale

/** Read only the system's launcher-visible candidates; the caller owns scheduling and transport. */
internal object LauncherAppCatalog {
    data class Entry(val label: String, val packageName: String, val system: Boolean)

    // Keep the existing log category for launcher visibility diagnostics.
    private const val TAG = "PolarisVpnPlugin"

    /**
     * 包可见性路线（Android 11 / API 30 起的 package visibility filtering）——
     * **本仓走 `<queries>`，不要 `QUERY_ALL_PACKAGES`**。
     *
     * # 事实前提（不是选型偏好，是 API 约束）
     *
     * `app/build.gradle.kts` 里 `targetSdk = 37`（≥ 30）⇒ 包可见性过滤**生效**：
     * `queryIntentActivities` / `getInstalledPackages` 只返回「对本应用可见」的那部分包，
     * 而默认可见集**不含**普通第三方应用。什么都不声明的后果不是编译错、不是运行时异常，
     * 是真机上拿到一个**空列表** —— 而在低 targetSdk 的旧机器/某些模拟器上它反而是满的，
     * 这正是这条坑容易被「本地看着好好的」放过去的原因。
     *
     * # 两条路，为什么选窄的
     *
     * | 路线 | 拿到什么 | 代价 |
     * |---|---|---|
     * | `<queries>` + 带 LAUNCHER 的 intent | 用户能在桌面点开的应用 —— 恰好是分流要选的集合 | 无 |
     * | `QUERY_ALL_PACKAGES` 权限 | 全部已装包（含无界面服务 / 输入法 / 系统组件） | Play 视为敏感权限需单独说明；把权限画像整体放宽 |
     *
     * 本仓走 GitHub Releases 分发、不上架，Play 的审核成本对我们不存在 —— **但权限画像仍按
     * 最小必要**：分流列表要的就是「有启动器图标的应用」，`QUERY_ALL_PACKAGES` 多拿到的那部分
     * 在这个界面上一条都用不上。多要一个敏感权限换零收益是纯负债。
     *
     * # 这个常量不是注释，是**判据物**
     *
     * `src-tauri/tests/android_native_surface_wiring.rs` 的包可见性门读它，并要求它与
     * `AndroidManifest.xml` 的事实一致：取 `queries-launcher` ⇒ manifest 必须有带
     * MAIN + LAUNCHER 的 `<queries>` 且**不得**声明 `QUERY_ALL_PACKAGES`；取
     * `query-all-packages` ⇒ 反过来。写一句注释说「我们走 queries」与 manifest 里真的写了
     * 什么，是两份可以各自漂的东西；写成常量之后它们被一道门钉在一起。
     */
    const val PACKAGE_VISIBILITY_ROUTE = "queries-launcher"

    /** 已装应用列表（按显示名排序、按包名去重、剔除本应用自己）。 */
    fun launcherApps(context: Context): List<Entry> {
        val pm = context.packageManager
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val resolved = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            pm.queryIntentActivities(intent, PackageManager.ResolveInfoFlags.of(0L))
        } else {
            // API 26–32 使用旧签名。
            @Suppress("DEPRECATION")
            pm.queryIntentActivities(intent, 0)
        }
        val seen = HashSet<String>()
        val out = ArrayList<Entry>()
        for (info in resolved) {
            val pkg = info.activityInfo?.packageName ?: continue
            // 本应用不进候选：「把自己排除出隧道」是 VpnService 那侧的事
            // （`addDisallowedApplication(自己)`），不该让用户在分流列表里再选一次。
            if (pkg == context.packageName) continue
            // 一个包可以有多个带 LAUNCHER 的 activity（多入口应用），按包名去重。
            if (!seen.add(pkg)) continue
            out.add(Entry(
                label = info.loadLabel(pm).toString(),
                packageName = pkg,
                system = (info.activityInfo.applicationInfo.flags and ApplicationInfo.FLAG_SYSTEM) != 0,
            ))
        }
        out.sortWith(
            compareBy(
                { it.label.lowercase(Locale.ROOT) },
                { it.packageName },
            ),
        )
        if (out.isEmpty()) {
            // 空列表在这条腿上几乎必然是**声明问题**而不是事实：targetSdk ≥ 30 时包可见性过滤
            // 生效，`<queries>` 没声明对就恰好长这样（不报错、不抛异常）。留一行能归因的日志。
            Log.w(
                TAG,
                "已装应用枚举为空（包可见性路线=$PACKAGE_VISIBILITY_ROUTE）—— targetSdk≥30 上" +
                    "这通常是 AndroidManifest 的 <queries> 没生效，而不是机器上真的没有应用",
            )
        }
        return out
    }
}
