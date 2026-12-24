package com.polaris2.app

import android.app.Activity
import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal data class PickedDocument(val uri: Uri, val displayName: String?)

internal interface PickedDocumentsReply : BackupPickerReply {
    val limit: Int
    fun resolveMany(files: List<PickedDocument>)
    fun tooManyFiles()
    override fun resolve(file: String?, displayName: String?) =
        error("Multiple document choice requires a list reply")
}

/**
 * A retained picker request/result owner, not an Activity result registry or a grant broker.
 * The host retains this session and its metadata scope through configuration changes and
 * calls close only when that owner is retired.
 */
internal class BackupPickerSession(private val retainedScope: () -> CoroutineScope) {
    val registryKey = "polaris.backup-file-picker.${UUID.randomUUID()}"
    private val custody = BackupPickerCustody()

    fun launch(defaultName: String?, reply: BackupPickerReply, launchIntent: (Intent) -> Unit) {
        val request = custody.begin(reply, save = defaultName != null)
        if (request == null) {
            reply.reject("The backup picker is already open")
            return
        }
        val action = if (request.save) Intent.ACTION_CREATE_DOCUMENT else Intent.ACTION_GET_CONTENT
        val intent = Intent(action).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
        if (defaultName != null) intent.putExtra(Intent.EXTRA_TITLE, defaultName)
        if (reply is PickedDocumentsReply) intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        try {
            launchIntent(intent)
        } catch (_: Exception) {
            if (custody.retire(request)) reply.reject("Could not open the backup picker")
        }
    }

    // The host has already associated this callback with this retained picker.
    // Platform result fields are data, not proof of that association.
    fun complete(resultCode: Int, data: Intent?, resolver: ContentResolver) {
        val request = custody.claimResult() ?: return
        val multiple = request.reply as? PickedDocumentsReply
        if (resultCode != Activity.RESULT_OK) {
            if (custody.retire(request)) {
                if (multiple != null) multiple.resolveMany(emptyList()) else request.reply.resolve(null)
            }
            return
        }
        if (multiple != null) {
            completeMany(request, multiple, data, resolver)
            return
        }
        val clipUri = if (request.save) null else data?.clipData
            ?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.uri
        val uri = clipUri ?: data?.data
        if (uri == null || uri.scheme != ContentResolver.SCHEME_CONTENT) {
            if (custody.retire(request)) request.reply.reject("Selected document has no content URI")
            return
        }
        if (request.save) {
            if (custody.retire(request)) request.reply.resolve(uri.toString())
            return
        }
        // Keep the picker reply live while an external provider serves optional UI metadata.
        retainedScope().launch {
            val name = withContext(Dispatchers.IO) { readDisplayName(resolver, uri) }
            if (custody.retire(request)) request.reply.resolve(uri.toString(), name)
        }
    }

    private fun completeMany(
        request: BackupPickerCustody.Request,
        reply: PickedDocumentsReply,
        data: Intent?,
        resolver: ContentResolver,
    ) {
        val clip = data?.clipData?.takeIf { it.itemCount > 0 }
        if (clip != null && clip.itemCount > reply.limit) {
            if (custody.retire(request)) reply.tooManyFiles()
            return
        }
        val choices: List<Uri?> = if (clip == null) listOfNotNull(data?.data)
            else List(clip.itemCount) { index -> clip.getItemAt(index).uri }
        if (choices.isEmpty() || choices.any { it?.scheme != ContentResolver.SCHEME_CONTENT }) {
            if (custody.retire(request)) reply.reject("Selected document has no content URI")
            return
        }
        retainedScope().launch {
            val files = withContext(Dispatchers.IO) {
                choices.filterNotNull().map { uri -> PickedDocument(uri, readDisplayName(resolver, uri)) }
            }
            if (custody.retire(request)) reply.resolveMany(files)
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

    fun close() {
        custody.abandon()?.reply?.reject("The backup picker window closed")
    }
}
