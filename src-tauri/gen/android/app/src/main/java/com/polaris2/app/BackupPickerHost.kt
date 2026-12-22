package com.polaris2.app

/** Result of the existing Activity picker. Null file means cancellation. */
interface BackupPickerReply {
    fun resolve(file: String?, displayName: String? = null)
    fun reject(message: String)
}

/** Launches through the active Activity's existing result registry. */
internal interface BackupPickerHost {
    fun pickBackupFile(defaultName: String?, reply: BackupPickerReply)
}
