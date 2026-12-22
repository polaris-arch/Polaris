package com.polaris2.app

import android.app.Activity
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import app.tauri.plugin.PluginManager

@InvokeArg
internal class BackupPickerArgs {
    var defaultName: String? = null
}

@TauriPlugin
class BackupPickerPlugin(activity: Activity) : Plugin(activity) {
    @Command
    fun pickFile(invoke: Invoke) {
        val host = PluginManager.activity as? BackupPickerHost
        if (host == null) {
            invoke.reject("The backup picker needs an active Polaris window")
            return
        }
        val args = invoke.parseArgs(BackupPickerArgs::class.java)
        host.pickBackupFile(args.defaultName, object : BackupPickerReply {
            override fun resolve(file: String?, displayName: String?) {
                val response = JSObject().put("file", file)
                if (displayName != null) response.put("displayName", displayName)
                invoke.resolve(response)
            }
            override fun reject(message: String) { invoke.reject(message) }
        })
    }
}
