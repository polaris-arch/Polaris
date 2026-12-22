package com.polaris2.app

import app.tauri.plugin.Invoke

/** Launches through the active Activity's existing result registry. */
internal interface BackupPickerHost {
    fun pickBackupFile(defaultName: String?, invoke: Invoke)
}
