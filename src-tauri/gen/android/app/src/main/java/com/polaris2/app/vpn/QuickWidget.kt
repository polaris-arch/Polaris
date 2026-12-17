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

/** 桌面小组件。中号比小号多出连接时长，分流策略也能直接切换。 */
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

        private class Mode(val value: String, val label: Int, val button: Int, val on: Int, val off: Int)
        private val modes = listOf(
            Mode("smart", R.string.quick_routing_smart, R.id.quick_smart, R.id.quick_smart_on, R.id.quick_smart_off),
            Mode("global", R.string.quick_routing_global, R.id.quick_global, R.id.quick_global_on, R.id.quick_global_off),
            Mode("direct", R.string.quick_routing_direct, R.id.quick_direct, R.id.quick_direct_on, R.id.quick_direct_off),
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
                if (layout == R.layout.quick_widget_medium) medium(context, views, snapshot)
                else small(context, views, snapshot)
                context.getSystemService(AppWidgetManager::class.java).updateAppWidget(ids, views)
            }
        }

        private fun small(context: Context, views: RemoteViews, snapshot: QuickSnapshot) {
            views.text(R.id.quick_routing, modes.find { it.value == snapshot.routing }?.let { context.getString(it.label) })
            views.text(R.id.quick_download, snapshot.traffic?.let { "↓ ${quickBytes(it.first)}" })
            views.text(R.id.quick_upload, snapshot.traffic?.let { "↑ ${quickBytes(it.second)}" })
        }

        private fun medium(context: Context, views: RemoteViews, snapshot: QuickSnapshot) {
            for (mode in modes) {
                val on = mode.value == snapshot.routing
                views.setViewVisibility(mode.on, if (on) View.VISIBLE else View.GONE)
                views.setViewVisibility(mode.off, if (on) View.GONE else View.VISIBLE)
                views.setOnClickPendingIntent(mode.button, PendingIntent.getActivity(
                    context, 0, Intent(context, QuickConnectActivity::class.java).setAction(mode.value), FLAGS,
                ))
            }
            val connected = snapshot.state == QuickState.Connected
            views.setChronometer(R.id.quick_duration, snapshot.connectedAt, null, connected)
            views.setViewVisibility(R.id.quick_duration, if (connected) View.VISIBLE else View.GONE)
            views.text(R.id.quick_session, snapshot.traffic?.let { (download, upload) ->
                context.getString(
                    if (snapshot.state == QuickState.Connected || snapshot.state == QuickState.Disconnecting)
                        R.string.quick_session else R.string.quick_last_session,
                    quickBytes(download), quickBytes(upload),
                )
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
            views.setTextViewText(R.id.quick_node, snapshot.node ?: context.getString(R.string.app_name))

            val stop = state != QuickState.Disconnected && state != QuickState.NeedsApp
            views.setImageViewResource(R.id.quick_toggle_icon, if (stop) R.drawable.quick_stop else R.drawable.quick_power)
            views.setContentDescription(R.id.quick_toggle, context.getString(
                if (stop) R.string.notification_action_disconnect else R.string.quick_connect))
            views.setInt(R.id.quick_toggle_icon, "setBackgroundResource",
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
 * 小组件「连接」按钮和分流策略的落点，没有界面。用 Activity 而不是广播：从桌面点开的 Activity 既能起前台服务，
 * 也能再打开 App；广播里这两件事都受系统的后台限制。
 */
class QuickConnectActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val routing = intent.action
        if (routing == null) {
            if (!QuickControls.connect(this)) startActivity(QuickControls.openApp(this, connect = true))
        } else if (VpnBridge.requestRouting(routing)) {
            QuickControls.onRoutingChosen(routing)
        } else {
            startActivity(QuickControls.openApp(this, connect = false))
        }
        finish()
    }
}
