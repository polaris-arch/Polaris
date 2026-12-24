package com.polaris2.app

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope

/** Retain the same picker session and scope across configuration changes. */
internal class BackupFilePicker : ViewModel() {
    val session = BackupPickerSession { viewModelScope }

    override fun onCleared() {
        session.close()
    }
}
