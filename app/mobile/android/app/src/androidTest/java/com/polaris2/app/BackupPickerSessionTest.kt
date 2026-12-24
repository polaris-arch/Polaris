package com.polaris2.app

import android.app.Activity
import android.content.Intent
import android.net.Uri
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Test

/** Uses framework result objects without opening a picker or provider. */
class BackupPickerSessionTest {
    private val resolver = InstrumentationRegistry.getInstrumentation().targetContext.contentResolver
    private val picker = BackupPickerSession { error("These results do not query metadata") }

    @Test fun canceledAndMalformedImportsHaveDifferentOutcomes() {
        fun select(defaultName: String?, code: Int, data: Intent?): List<String?> {
            val replies = mutableListOf<String?>()
            picker.launch(defaultName, object : BackupPickerReply {
                override fun resolve(file: String?, displayName: String?) { replies.add(file) }
                override fun reject(message: String) { replies.add(message) }
            }) { intent ->
                assertEquals(if (defaultName == null) Intent.ACTION_GET_CONTENT else Intent.ACTION_CREATE_DOCUMENT,
                    intent.action)
            }
            picker.complete(code, data, resolver)
            return replies
        }

        assertEquals(listOf(null), select(null, Activity.RESULT_CANCELED, null))
        assertEquals(listOf("Selected document has no content URI"), select(null, Activity.RESULT_OK, Intent()))
        val wrongScheme = Intent().setData(Uri.parse("file:///fixture.polaris-backup"))
        assertEquals(listOf("Selected document has no content URI"), select(null, Activity.RESULT_OK, wrongScheme))

        val uri = Uri.parse("content://polaris.fixture/document/backup")
        val picked = Intent().setData(uri)
        assertEquals(listOf(uri.toString()), select("fixture.polaris-backup", Activity.RESULT_OK, picked))
    }

    @Test fun canceledAndEmptyMultipleSelectionsHaveDifferentOutcomes() {
        fun select(code: Int): List<String> {
            val replies = mutableListOf<String>()
            picker.launch(null, object : PickedDocumentsReply {
                override val limit = 3
                override fun resolveMany(files: List<PickedDocument>) { replies.add("${files.size} selected") }
                override fun reject(message: String) { replies.add(message) }
                override fun tooManyFiles() = error("This fixture has no selection")
            }) {}
            picker.complete(code, Intent(), resolver)
            return replies
        }

        assertEquals(listOf("0 selected"), select(Activity.RESULT_CANCELED))
        assertEquals(listOf("Selected document has no content URI"), select(Activity.RESULT_OK))
    }
}
