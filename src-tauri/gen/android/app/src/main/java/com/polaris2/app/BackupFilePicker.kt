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
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

// The registry key and pending reply survive configuration changes together.
// A different owner gets a fresh key so it cannot receive an abandoned result.
internal class BackupFilePicker : ViewModel() {
    private data class Pending(val reply: BackupPickerReply, val save: Boolean)

    val registryKey = "polaris.backup-file-picker.${UUID.randomUUID()}"
    private var pending: Pending? = null

    fun launch(launcher: ActivityResultLauncher<Intent>, defaultName: String?, reply: BackupPickerReply) {
        if (pending != null) {
            reply.reject("The backup picker is already open")
            return
        }
        val save = defaultName != null
        val action = if (save) Intent.ACTION_CREATE_DOCUMENT else Intent.ACTION_GET_CONTENT
        val intent = Intent(action).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
        if (defaultName != null) intent.putExtra(Intent.EXTRA_TITLE, defaultName)
        pending = Pending(reply, save)
        try {
            launcher.launch(intent)
        } catch (_: Exception) {
            pending = null
            reply.reject("Could not open the backup picker")
        }
    }

    fun complete(result: ActivityResult, resolver: ContentResolver) {
        val request = pending ?: return
        val resultData = result.data.takeIf { result.resultCode == Activity.RESULT_OK }
        val clipUri = if (request.save) null else resultData?.clipData
            ?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.uri
        val uri = clipUri ?: resultData?.data
        if (request.save || uri == null || uri.scheme != ContentResolver.SCHEME_CONTENT) {
            pending = null
            request.reply.resolve(uri?.toString())
            return
        }
        // Keep the picker reply live while an external provider serves optional UI metadata.
        viewModelScope.launch {
            val name = withContext(Dispatchers.IO) { readDisplayName(resolver, uri) }
            pending = null
            request.reply.resolve(uri.toString(), name)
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
        request?.reply?.reject("The backup picker window closed")
    }
}
