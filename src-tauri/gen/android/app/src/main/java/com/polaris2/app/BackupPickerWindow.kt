package com.polaris2.app

/**
 * Admits only a launch belonging to the currently active window. The platform
 * host supplies that fact on the Activity UI thread, not the picker result.
 * An admitted result still belongs to its retained session across recreation.
 */
internal class BackupPickerWindow(
    private val currentLaunch: () -> ((String?, BackupPickerReply) -> Unit)?,
) : BackupPickerHost {
    override fun pickBackupFile(defaultName: String?, reply: BackupPickerReply) {
        val launch = currentLaunch()
        if (launch == null) {
            reply.reject("The backup picker needs an active Polaris window")
            return
        }
        launch(defaultName, reply)
    }
}
