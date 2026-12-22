package com.polaris2.app

import android.app.Activity
import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.result.ActivityResult
import androidx.activity.result.ActivityResultLauncher
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import app.tauri.plugin.PluginManager
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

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
        host.pickBackupFile(args.defaultName, invoke)
    }
}

// The registry key and pending invocation survive configuration changes together.
// A different owner gets a fresh key so it cannot receive an abandoned result.
internal class BackupFilePicker : ViewModel() {
    private data class Pending(val invoke: Invoke, val save: Boolean)

    val registryKey = "polaris.backup-file-picker.${UUID.randomUUID()}"
    private var pending: Pending? = null

    fun launch(launcher: ActivityResultLauncher<Intent>, defaultName: String?, invoke: Invoke) {
        if (pending != null) {
            invoke.reject("The backup picker is already open")
            return
        }
        val save = defaultName != null
        val action = if (save) Intent.ACTION_CREATE_DOCUMENT else Intent.ACTION_GET_CONTENT
        val intent = Intent(action).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
        if (defaultName != null) intent.putExtra(Intent.EXTRA_TITLE, defaultName)
        pending = Pending(invoke, save)
        try {
            launcher.launch(intent)
        } catch (_: Exception) {
            pending = null
            invoke.reject("Could not open the backup picker")
        }
    }

    fun complete(result: ActivityResult, resolver: ContentResolver) {
        val request = pending ?: return
        val resultData = result.data.takeIf { result.resultCode == Activity.RESULT_OK }
        val clipUri = if (request.save) null else resultData?.clipData
            ?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.uri
        val uri = clipUri ?: resultData?.data
        val reply = JSObject().put("file", uri?.toString())
        if (request.save || uri == null || uri.scheme != ContentResolver.SCHEME_CONTENT) {
            pending = null
            request.invoke.resolve(reply)
            return
        }
        // Keep the picker invocation live while an external provider serves optional UI metadata.
        viewModelScope.launch {
            val name = withContext(Dispatchers.IO) { readDisplayName(resolver, uri) }
            pending = null
            request.invoke.resolve(reply.put("displayName", name))
        }
    }

    private fun readDisplayName(resolver: ContentResolver, uri: Uri): String? = try {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            val column = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (column >= 0 && cursor.moveToFirst()) cursor.getString(column)?.takeIf { it.isNotBlank() }
            else null
        }
    } catch (_: RuntimeException) {
        null // Provider metadata may be unavailable even when the selected file can be read.
    }

    override fun onCleared() {
        val request = pending
        pending = null
        request?.invoke?.reject("The backup picker window closed")
    }
}
