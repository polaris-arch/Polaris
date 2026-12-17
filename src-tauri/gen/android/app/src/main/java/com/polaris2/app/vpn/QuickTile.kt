// 本仓自有文件（非移植）。
package com.polaris2.app.vpn

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import com.polaris2.app.R

/** 快捷设置磁贴。每次展开面板系统都会重新绑定，所以进程被杀之后它不会停在旧状态。 */
class QuickTile : TileService() {
    override fun onStartListening() {
        QuickControls.tile = this
        QuickControls.refresh()
    }

    override fun onStopListening() {
        if (QuickControls.tile === this) QuickControls.tile = null
    }

    override fun onClick() {
        if (!QuickControls.toggle(this)) openApp()
    }

    internal fun show(snapshot: QuickSnapshot) {
        val tile = qsTile ?: return
        val label = getString(snapshot.state.label)
        tile.state = when (snapshot.state) {
            QuickState.Connected, QuickState.Connecting -> Tile.STATE_ACTIVE
            else -> Tile.STATE_INACTIVE
        }
        // 锁屏上谁都能展开面板，那里只写状态。
        val node = snapshot.node?.takeIf { !isLocked }
        val traffic = snapshot.traffic?.takeIf { node != null && snapshot.state == QuickState.Connected }
        tile.label = node?.takeIf { traffic != null } ?: getString(R.string.app_name)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val settled = snapshot.state == QuickState.Connected || snapshot.state == QuickState.Disconnected
            tile.subtitle = traffic?.let { (download, upload) -> "↓${quickBytes(download)} ↑${quickBytes(upload)}" }
                ?: node?.takeIf { settled } ?: label
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) tile.stateDescription = label
        tile.updateTile()
    }

    @SuppressLint("StartActivityAndCollapseDeprecated")
    private fun openApp() {
        val intent = QuickControls.openApp(this, connect = true)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startActivityAndCollapse(
                PendingIntent.getActivity(
                    this, 1, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                ),
            )
        } else {
            @Suppress("DEPRECATION")
            startActivityAndCollapse(intent)
        }
    }
}
