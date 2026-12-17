// 本仓自有文件（非移植）。
package com.polaris2.app.vpn

import android.app.Activity
import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.view.View
import android.widget.RemoteViews
import com.polaris2.app.R

/** 桌面小组件。尺寸的差别只在布局，中号多出连接时长和本次用量。 */
abstract class QuickWidget : AppWidgetProvider() {
    /** 系统在放置、开机、应用更新、切换系统语言时和每半小时调它。 */
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) = QuickControls.refresh()

    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == ACTION_DISCONNECT) QuickControls.disconnect(context)
        else super.onReceive(context, intent)
    }

    internal companion object {
        const val ACTION_DISCONNECT = "com.polaris2.app.vpn.QUICK_DISCONNECT"
        private const val FLAGS = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        private val layouts = mapOf(
            QuickWidgetSmall::class.java to R.layout.quick_widget_small,
            QuickWidgetMedium::class.java to R.layout.quick_widget_medium,
        )

        private fun ids(context: Context, widget: Class<*>): IntArray =
            context.getSystemService(AppWidgetManager::class.java)
                ?.getAppWidgetIds(ComponentName(context, widget)) ?: IntArray(0)

        fun exists(context: Context): Boolean = layouts.keys.any { ids(context, it).isNotEmpty() }

        fun render(context: Context, snapshot: QuickSnapshot) {
            for ((widget, layout) in layouts) {
                val ids = ids(context, widget)
                if (ids.isEmpty()) continue
                val views = views(context, layout, snapshot)
                if (layout == R.layout.quick_widget_medium) details(context, views, snapshot)
                context.getSystemService(AppWidgetManager::class.java).updateAppWidget(ids, views)
            }
        }

        /** 中号比小号多出来的部分。 */
        private fun details(context: Context, views: RemoteViews, snapshot: QuickSnapshot) {
            val connected = snapshot.state == QuickState.Connected
            views.setChronometer(R.id.quick_duration, snapshot.connectedAt, null, connected)
            views.setViewVisibility(R.id.quick_duration, if (connected) View.VISIBLE else View.GONE)
            views.text(R.id.quick_session, snapshot.traffic?.let { (download, upload) ->
                context.getString(R.string.quick_session, quickBytes(download), quickBytes(upload))
            })
        }

        private fun RemoteViews.text(id: Int, text: String?) {
            setTextViewText(id, text)
            setViewVisibility(id, if (text == null) View.GONE else View.VISIBLE)
        }

        /** 颜色只经资源 id 引用：由桌面进程按当时的深浅色解析，切换主题时不用重画。 */
        private fun views(context: Context, layout: Int, snapshot: QuickSnapshot): RemoteViews {
            val views = RemoteViews(context.packageName, layout)
            val state = snapshot.state
            views.setTextViewText(R.id.quick_status, context.getString(state.label))
            views.setImageViewResource(R.id.quick_dot, when (state) {
                QuickState.Connected -> R.drawable.quick_dot_connected
                QuickState.Connecting, QuickState.Disconnecting -> R.drawable.quick_dot_busy
                QuickState.Disconnected -> R.drawable.quick_dot_idle
                QuickState.NeedsApp -> R.drawable.quick_dot_attention
            })
            // 需要打开 App 时，接下来要连的不一定还是上次的节点和分流策略，都不显示。
            views.setTextViewText(R.id.quick_node,
                snapshot.node?.takeIf { state != QuickState.NeedsApp } ?: context.getString(R.string.app_name))
            views.text(R.id.quick_routing, snapshot.routing?.takeIf { state != QuickState.NeedsApp })

            val stop = state != QuickState.Disconnected && state != QuickState.NeedsApp
            views.setImageViewResource(R.id.quick_toggle_icon, if (stop) R.drawable.quick_stop else R.drawable.quick_power)
            views.setViewVisibility(R.id.quick_toggle_connect, if (stop) View.GONE else View.VISIBLE)
            views.setViewVisibility(R.id.quick_toggle_stop, if (stop) View.VISIBLE else View.GONE)
            views.setInt(R.id.quick_toggle, "setBackgroundResource",
                if (stop) R.drawable.quick_button_stop else R.drawable.quick_button_power)
            // 按钮按画面上的意思行事，而不是按点击那一刻的状态取反：进程被杀后画面可能是旧的。
            views.setOnClickPendingIntent(R.id.quick_toggle,
                if (stop) PendingIntent.getBroadcast(
                    context, 0, Intent(context, QuickWidgetSmall::class.java).setAction(ACTION_DISCONNECT), FLAGS,
                ) else PendingIntent.getActivity(
                    context, 0, Intent(context, QuickConnectActivity::class.java), FLAGS,
                ))
            views.setOnClickPendingIntent(android.R.id.background,
                PendingIntent.getActivity(context, 0, QuickControls.openApp(context, connect = false), FLAGS))
            return views
        }
    }
}

class QuickWidgetSmall : QuickWidget()

class QuickWidgetMedium : QuickWidget()

/**
 * 小组件「连接」按钮的落点，没有界面。用 Activity 而不是广播：从桌面点开的 Activity 既能起前台服务，
 * 也能再打开 App；广播里这两件事都受系统的后台限制。
 */
class QuickConnectActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (!QuickControls.connect(this)) startActivity(QuickControls.openApp(this, connect = true))
        finish()
    }
}
