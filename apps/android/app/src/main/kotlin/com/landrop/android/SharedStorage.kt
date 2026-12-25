package com.landrop.android

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.Settings

/**
 * LanDrop's user-visible receive root. Android 11+ keeps arbitrary shared
 * filesystem access behind the explicit all-files toggle. When it is not yet
 * granted we deliberately fall back to the private root instead of silently
 * failing a transfer; the UI asks the user to grant it and restart the app.
 */
internal fun hasSharedStorageAccess(): Boolean =
    Build.VERSION.SDK_INT < Build.VERSION_CODES.R || Environment.isExternalStorageManager()

internal fun receiveRoot(context: Context): java.io.File {
    val publicRoot = Environment
        .getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
        .resolve("LanDrop")
        .resolve("downloads")
    return if (hasSharedStorageAccess()) publicRoot
    else context.filesDir.resolve("downloads")
}

internal fun sharedStorageSettings(context: Context) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        val uri = Uri.parse("package:${context.packageName}")
        context.startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, uri))
    }
}
