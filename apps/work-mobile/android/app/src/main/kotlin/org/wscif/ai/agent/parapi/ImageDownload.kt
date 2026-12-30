package org.wscif.ai.agent.parapi

import android.app.Activity
import android.content.ContentValues
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.webkit.MimeTypeMap
import io.flutter.plugin.common.MethodChannel
import java.io.IOException
import kotlin.concurrent.thread

/** Export Flutter's already loaded raster. No network or shared storage read access. */
internal class ImageDownload(private val activity: Activity, private val channel: MethodChannel) {
    private companion object {
        // Activity-local request ID for ACTION_CREATE_DOCUMENT on Android 7–9.
        const val CREATE_IMAGE = 0x5749
        const val FOLDER = "ParaPi"
    }

    private class Export(val bytes: ByteArray, val result: MethodChannel.Result)
    private var pending: Export? = null

    init {
        channel.setMethodCallHandler { call, result ->
            if (call.method != "save") {
                result.notImplemented()
                return@setMethodCallHandler
            }
            val bytes = call.argument<ByteArray>("bytes")
            val mime = call.argument<String>("mime")
            val extension = call.argument<String>("extension")
            if (pending != null || bytes == null || bytes.isEmpty() || mime == null ||
                !mime.startsWith("image/") || extension.isNullOrEmpty() ||
                MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) != mime
            ) {
                result.error("image_save_failed", null, null)
                return@setMethodCallHandler
            }
            val name = "$FOLDER-${System.currentTimeMillis()}.$extension"
            val export = Export(bytes, result)
            pending = export
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                write(export) {
                    val resolver = activity.contentResolver
                    val values = ContentValues().apply {
                        put(MediaStore.MediaColumns.DISPLAY_NAME, name)
                        put(MediaStore.MediaColumns.MIME_TYPE, mime)
                        put(MediaStore.MediaColumns.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/$FOLDER")
                        put(MediaStore.MediaColumns.IS_PENDING, 1)
                    }
                    val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                        ?: throw IOException()
                    try {
                        writeBytes(uri, bytes)
                        values.clear()
                        values.put(MediaStore.MediaColumns.IS_PENDING, 0)
                        if (resolver.update(uri, values, null, null) != 1) throw IOException()
                    } catch (error: Exception) {
                        resolver.delete(uri, null, null)
                        throw error
                    }
                    "downloads"
                }
            } else {
                val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = mime
                    putExtra(Intent.EXTRA_TITLE, name)
                }
                try {
                    activity.startActivityForResult(intent, CREATE_IMAGE)
                } catch (_: Exception) {
                    finish(export, null)
                }
            }
        }
    }

    fun onResult(request: Int, code: Int, data: Intent?): Boolean {
        if (request != CREATE_IMAGE || Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) return false
        val export = pending ?: return false
        val uri = data?.data
        when {
            code == Activity.RESULT_CANCELED -> finish(export, "cancelled")
            code != Activity.RESULT_OK || uri == null || uri.scheme != "content" -> finish(export, null)
            else -> write(export) {
                writeBytes(uri, export.bytes)
                "saved"
            }
        }
        return true
    }

    private fun writeBytes(uri: Uri, bytes: ByteArray) {
        val output = activity.contentResolver.openOutputStream(uri) ?: throw IOException()
        output.use { it.write(bytes) }
    }

    private fun write(export: Export, save: () -> String) {
        thread(name = "image-download") {
            val status = try { save() } catch (_: Exception) { null }
            activity.runOnUiThread { finish(export, status) }
        }
    }

    private fun finish(export: Export, status: String?) {
        if (pending !== export) return
        pending = null
        if (status == null) export.result.error("image_save_failed", null, null)
        else export.result.success(status)
    }

    fun close() {
        channel.setMethodCallHandler(null)
        pending?.let { finish(it, "cancelled") }
    }
}
