package org.wscif.ai.agent.parapi

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

internal object UpdateErrorCode {
    const val INVALID_AUTOMATIC_SETTINGS = "invalid_automatic_settings"
    const val INVALID_SOURCE = "invalid_source"
    const val CHECK_REQUIRED = "check_required"
    const val DOWNLOAD_REQUIRED = "download_required"
    const val OPERATION_BUSY = "operation_busy"
    const val UPDATE_FAILED = "update_failed"
    const val ARM64_REQUIRED = "arm64_required"
    const val INVALID_RELEASE = "invalid_release"
    const val CHECKSUM_MISSING = "checksum_missing"
    const val CHECKSUM_FAILED = "checksum_failed"
    const val PACKAGE_UNREADABLE = "package_unreadable"
    const val PACKAGE_MISMATCH = "package_mismatch"
    const val SIGNATURE_MISMATCH = "signature_mismatch"
    const val RETURN_TO_APP = "return_to_app"
    const val SIZE_EXCEEDED = "size_exceeded"
    const val UNOFFICIAL_SOURCE = "unofficial_source"
    const val UNKNOWN_STATUS = "unknown_status"
}

internal class UpdateError(val code: String) : IOException(code)

internal fun configureApkRequest(connection: HttpURLConnection, offset: Long) {
    connection.setRequestProperty("Accept-Encoding", "identity")
    if (offset > 0) connection.setRequestProperty("Range", "bytes=$offset-")
}

/** A partial belongs to one release artifact, even when its download URL changes. */
internal class AndroidUpdateDownload(
    private val target: File,
    private val size: Long,
    private val checksum: String,
) {
    private val partial = File(target.parentFile, "${target.name}.$size.$checksum.part.apk")

    companion object {
        // Advisory progress only. The checksum from each source selects the actual file.
        fun savedBytes(target: File, size: Long): Long {
            val prefix = "${target.name}.$size."
            return target.parentFile?.listFiles()?.asSequence()
                ?.filter { it.name.startsWith(prefix) && it.name.endsWith(".part.apk") && it.isFile }
                ?.map { it.length() }?.filter { it in 1..size }?.maxOrNull() ?: 0L
        }
    }

    fun download(
        connect: (Long) -> HttpURLConnection,
        progress: (String, Long) -> Unit,
    ): File {
        for (file in listOf(target, partial)) {
            if (file.isFile && file.length() == size) {
                progress("verifying", size)
                if (matches(file)) return file
            }
        }
        if (partial.length() >= size) discard()
        val offset = partial.length()
        if (offset > 0 && transfer(offset, connect, progress)) return partial
        // Retry from zero once for a rejected range or corrupt saved prefix.
        if (transfer(0, connect, progress)) return partial
        throw UpdateError(UpdateErrorCode.CHECKSUM_FAILED)
    }

    private fun transfer(
        offset: Long,
        connect: (Long) -> HttpURLConnection,
        progress: (String, Long) -> Unit,
    ): Boolean {
        progress("downloading", partial.length())
        val connection = connect(offset)
        val start: Long
        try {
            start = when (connection.responseCode) {
                200 -> 0L // A server may ignore Range and send the whole APK.
                206 -> {
                    val range = connection.getHeaderField("Content-Range")?.trim()
                    if (offset == 0L || !range.equals("bytes $offset-${size - 1}/$size", true)) return false
                    offset
                }
                416 -> return false
                else -> throw IOException()
            }
            val encoding = connection.contentEncoding
            if (encoding != null && !encoding.equals("identity", true)) throw IOException()
            val length = connection.getHeaderField("Content-Length")
            if (length != null && length.toLongOrNull() != size - start) throw IOException()
            connection.inputStream.use { input -> write(input, start, progress) }
        } finally {
            connection.disconnect()
        }
        progress("verifying", size)
        if (matches(partial)) return true
        discard()
        if (start == 0L) throw UpdateError(UpdateErrorCode.CHECKSUM_FAILED)
        return false
    }

    private fun write(input: InputStream, start: Long, progress: (String, Long) -> Unit) {
        // A mirror ignoring Range must not truncate a longer saved download if it also fails.
        val saved = partial.length()
        val replacing = start == 0L && saved > 0
        val destination = if (replacing) File.createTempFile("restart-", ".tmp", target.parentFile) else partial
        var received = start
        try {
            FileOutputStream(destination, start > 0).use { output ->
                val buffer = ByteArray(32 * 1024)
                var lastReport = System.nanoTime()
                val started = lastReport
                while (true) {
                    val count = input.read(buffer)
                    if (count < 0) break
                    received += count
                    if (received > size) throw UpdateError(UpdateErrorCode.SIZE_EXCEEDED)
                    output.write(buffer, 0, count)
                    val now = System.nanoTime()
                    if (received == size || now - lastReport >= TimeUnit.MILLISECONDS.toNanos(200)) {
                        progress("downloading", maxOf(saved, received))
                        lastReport = now
                    }
                    if (now - started > TimeUnit.MINUTES.toNanos(5)) throw IOException()
                }
            }
            if (received != size) throw IOException()
        } finally {
            if (replacing) {
                if (received > size || destination.length() <= saved) {
                    destination.delete()
                } else if (!destination.renameTo(partial)) {
                    destination.delete()
                    throw IOException()
                }
            } else if (received > size) {
                discard()
            }
        }
    }

    private fun matches(file: File): Boolean {
        if (file.length() != size) return false
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buffer = ByteArray(64 * 1024)
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                digest.update(buffer, 0, count)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) } == checksum
    }

    private fun discard() {
        if (!partial.delete() && partial.exists()) throw IOException()
    }
}
