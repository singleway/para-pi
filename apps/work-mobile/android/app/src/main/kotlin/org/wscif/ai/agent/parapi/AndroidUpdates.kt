package org.wscif.ai.agent.parapi

import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import androidx.core.content.FileProvider
import io.flutter.plugin.common.MethodChannel
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URI
import java.net.URISyntaxException
import java.util.concurrent.Executors

/** The install source is independent of the connected Work node. */
internal class AndroidUpdates(private val activity: MainActivity) {
    private data class Release(val version: String, val bytes: Long, val name: String)
    private data class ReleaseCheck(
        val version: String, val rank: Int, val candidate: Release?, val notes: String,
    )

    private val defaults = mapOf(
        "metadata" to BuildConfig.PARA_PI_UPDATE_METADATA_URL,
        "releases" to BuildConfig.PARA_PI_UPDATE_RELEASES_URL,
        "cdn" to BuildConfig.RPI_CDN_BASE_URL,
        "accelerator" to BuildConfig.RPI_GITHUB_DOWNLOAD_PREFIX,
    )
    private fun sourceOverride(key: String) = preferences.getString("source.$key", null).orEmpty()
    private fun source(key: String) = sourceOverride(key).ifEmpty { defaults.getValue(key) }
    private val assetHosts = BuildConfig.PARA_PI_ANDROID_ASSET_REDIRECT_HOSTS.split(',')
        .map { it.trim().lowercase() }.filter { it.isNotEmpty() }.toSet()

    private val manager = activity.packageManager
    private val preferences = activity.getSharedPreferences("android-updates", 0)
    private val directory = File(activity.cacheDir, "updates")
    private var release: Release? = null
    private var prepared: File? = null
    private var busy = false

    fun register(channel: MethodChannel) = channel.setMethodCallHandler { call, result ->
        when (call.method) {
            "settings" -> run(result) {
                mapOf(
                    "automatic" to preferences.getBoolean("automatic", false),
                    "version" to installedPackage().versionName.orEmpty(),
                    "supported" to Build.SUPPORTED_ABIS.contains("arm64-v8a"),
                    "sources" to defaults.keys.associateWith(::sourceOverride),
                )
            }
            "setAutomatic" -> {
                val enabled = call.arguments as? Boolean
                if (enabled == null) {
                    result.error("update", UpdateErrorCode.INVALID_AUTOMATIC_SETTINGS, null)
                } else {
                    preferences.edit().putBoolean("automatic", enabled).apply()
                    result.success(null)
                }
            }
            "setSources" -> run(result) {
                val values = call.arguments as? Map<*, *> ?: throw UpdateError(UpdateErrorCode.INVALID_SOURCE)
                val editor = preferences.edit()
                for (key in defaults.keys) {
                    val text = (values[key] as? String)?.trim() ?: throw UpdateError(UpdateErrorCode.INVALID_SOURCE)
                    if (text.isEmpty()) editor.remove("source.$key")
                    else editor.putString("source.$key", configuredUrl(text).toASCIIString())
                }
                if (!editor.commit()) throw IOException()
                release = null
                prepared = null
                null
            }
            "check" -> run(result) { check() }
            "download" -> run(result, download = true) {
                val request = call.arguments as? Number
                download { stage, received, total ->
                    if (request != null) activity.runOnUiThread {
                        if (!activity.isFinishing && !activity.isDestroyed) {
                            channel.invokeMethod("downloadProgress", mapOf(
                                "request" to request, "stage" to stage,
                                "received" to received, "total" to total,
                            ))
                        }
                    }
                }
                null
            }
            "install" -> run(result, complete = ::openInstaller) {
                val selected = release ?: throw UpdateError(UpdateErrorCode.CHECK_REQUIRED)
                val file = prepared ?: throw UpdateError(UpdateErrorCode.DOWNLOAD_REQUIRED)
                validatePackage(file, selected)
                file
            }
            else -> result.notImplemented()
        }
    }

    private fun <T> run(result: MethodChannel.Result, download: Boolean = false, complete: (T) -> Any? = { it }, work: () -> T) {
        if (busy) {
            result.error("update", UpdateErrorCode.OPERATION_BUSY, null)
            return
        }
        busy = true
        worker.execute {
            val outcome = runCatching(work)
            val saved = if (download && outcome.isFailure) release?.let(::savedProgress) else null
            activity.runOnUiThread {
                busy = false
                outcome.mapCatching(complete).fold(
                    onSuccess = result::success,
                    onFailure = { error ->
                        result.error("update", (error as? UpdateError)?.code ?: UpdateErrorCode.UPDATE_FAILED, saved)
                    },
                )
            }
        }
    }

    private fun check(): Map<String, Any> {
        if (!Build.SUPPORTED_ABIS.contains("arm64-v8a")) {
            throw UpdateError(UpdateErrorCode.ARM64_REQUIRED)
        }
        val publisher = configuredUrl(defaults.getValue("metadata"))
        val cdn = configuredUrl(source("cdn"))
        val sources = (listOfNotNull(sourceOverride("metadata").takeIf { it.isNotEmpty() }?.let(::configuredUrl)) +
            androidUpdateMetadataSources(publisher, cdn) + defaultAndroidMetadataPublisher).distinct()
        val current = versionRank(installedPackage().versionName.orEmpty())
        val (version, rank, candidate, notes) = tryAndroidUpdateSources(sources) { endpoint ->
            try {
                val metadata = JSONObject(readText(endpoint, 2 * 1024 * 1024, metadata = true))
                val tag = metadata.optString("tag_name")
                val version = tag.removePrefix("v")
                val rank = versionRank(version)
                if (tag == version || rank == null || metadata.optBoolean("draft") || metadata.optBoolean("prerelease")) {
                    throw UpdateError(UpdateErrorCode.INVALID_RELEASE)
                }
                val assets = metadata.getJSONArray("assets")
                val published = (0 until assets.length()).map { assets.getJSONObject(it) }
                    .filter { it.optString("state") == "uploaded" }
                val installedAsset = published.singleOrNull { it.optString("name") in APK_NAMES }
                val name = installedAsset?.optString("name").orEmpty()
                val size = installedAsset?.optLong("size") ?: 0
                val candidate = if (size in 1..MAX_APK && published.count { it.optString("name") == "$name.sha256" } == 1) {
                    Release(version, size, name).takeIf { current == null || rank > current }
                } else {
                    if (endpoint != sources.last()) throw UpdateError(UpdateErrorCode.INVALID_SOURCE)
                    null
                }
                val notes = (metadata.opt("body") as? String).orEmpty()
                ReleaseCheck(version, rank, candidate, notes.take(MAX_NOTES).trim())
            } catch (error: org.json.JSONException) {
                throw IOException("Invalid release metadata", error)
            }
        }
        if (candidate != release) prepared = null
        release = candidate
        return when {
            candidate != null -> mapOf(
                "status" to "available", "version" to version,
                "ready" to (prepared?.isFile == true), "notes" to notes,
                "progress" to savedProgress(candidate),
            )
            current != null && rank <= current -> mapOf("status" to "current")
            else -> mapOf("status" to "unpublished")
        }
    }

    private fun target(selected: Release) = File(directory, "v${selected.version}-${selected.name}")

    private fun savedProgress(selected: Release): Map<String, Long> {
        val saved = AndroidUpdateDownload.savedBytes(target(selected), selected.bytes)
        return mapOf("received" to saved, "total" to selected.bytes)
    }

    private fun download(progress: (String, Long, Long) -> Unit) {
        val selected = release ?: throw UpdateError(UpdateErrorCode.CHECK_REQUIRED)
        if (!directory.isDirectory && !directory.mkdirs()) throw IOException()
        val target = target(selected)
        val expiry = System.currentTimeMillis() - 7L * 24 * 60 * 60 * 1000
        directory.listFiles()?.filter { it != target && it.lastModified() < expiry }?.forEach { it.delete() }
        prepared = null
        val cdn = configuredUrl(source("cdn"))
        val accelerator = source("accelerator").takeIf { it.isNotBlank() }?.let(::configuredUrl)
        fun asset(base: URI) = URI("${base.toASCIIString().trimEnd('/')}/download/v${selected.version}/${selected.name}")
        val primary = configuredUrl(source("releases"))
        val fallback = androidUpdateSources(asset(defaultAndroidReleaseBase), cdn, accelerator)
        val candidates = (listOfNotNull(asset(primary).takeIf { sourceOverride("releases").isNotEmpty() || primary != defaultAndroidReleaseBase }) + fallback).distinct()
        var retry = false
        val verified = tryAndroidUpdateSources(candidates) { source ->
            progress(if (retry) "retrying" else "preparing", AndroidUpdateDownload.savedBytes(target, selected.bytes), selected.bytes)
            retry = true
            val line = readText(URI("$source.sha256"), 1024).trim()
            val expected = Regex("([a-fA-F0-9]{64})[ \t]+\\*?${Regex.escape(selected.name)}").matchEntire(line)?.groupValues?.get(1)?.lowercase()
                ?: throw UpdateError(UpdateErrorCode.CHECKSUM_MISSING)
            val file = AndroidUpdateDownload(target, selected.bytes, expected).download(
                connect = { offset -> openConnection(source, offset = offset) },
                progress = { stage, received -> progress(stage, received, selected.bytes) },
            )
            try {
                validatePackage(file, selected)
            } catch (error: UpdateError) {
                if (file != target) file.delete()
                throw error
            }
            file
        }
        if (verified != target && !verified.renameTo(target)) throw IOException()
        prepared = target
    }

    private fun validatePackage(file: File, selected: Release) {
        @Suppress("DEPRECATION")
        val archive = manager.getPackageArchiveInfo(file.path, signingFlags)
            ?: throw UpdateError(UpdateErrorCode.PACKAGE_UNREADABLE)
        val installed = installedPackage()
        if (archive.packageName != activity.packageName || archive.versionName != selected.version ||
            versionCode(archive) <= versionCode(installed)) {
            throw UpdateError(UpdateErrorCode.PACKAGE_MISMATCH)
        }
        val signers = signers(installed)
        if (signers.isEmpty() || signers != signers(archive)) {
            throw UpdateError(UpdateErrorCode.SIGNATURE_MISMATCH)
        }
    }

    private fun openInstaller(file: File): String {
        if (activity.isFinishing || activity.isDestroyed || !activity.hasWindowFocus()) {
            throw UpdateError(UpdateErrorCode.RETURN_TO_APP)
        }
        if (Build.VERSION.SDK_INT >= 26 && !manager.canRequestPackageInstalls()) {
            activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${activity.packageName}")))
            return "permission"
        }
        val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.updates", file)
        activity.startActivity(Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        })
        return "installer"
    }

    @Suppress("DEPRECATION")
    private fun installedPackage(): PackageInfo = manager.getPackageInfo(activity.packageName, signingFlags)

    @Suppress("DEPRECATION")
    private val signingFlags: Int get() = if (Build.VERSION.SDK_INT >= 28) {
        PackageManager.GET_SIGNING_CERTIFICATES
    } else PackageManager.GET_SIGNATURES

    @Suppress("DEPRECATION")
    private fun versionCode(info: PackageInfo): Long = if (Build.VERSION.SDK_INT >= 28) {
        info.longVersionCode
    } else info.versionCode.toLong()

    @Suppress("DEPRECATION")
    private fun signers(info: PackageInfo): Set<String> = (if (Build.VERSION.SDK_INT >= 28) {
        info.signingInfo?.apkContentsSigners
    } else info.signatures).orEmpty().map { it.toCharsString() }.toSet()

    private fun readText(uri: URI, limit: Int, metadata: Boolean = false): String {
        val connection = openConnection(uri, metadata)
        try {
            if (connection.responseCode != 200) throw IOException()
            val bytes = connection.inputStream.use { it.readNBytesCompat(limit + 1) }
            if (bytes.size > limit) throw IOException()
            return bytes.toString(Charsets.UTF_8)
        } finally {
            connection.disconnect()
        }
    }

    private fun InputStream.readNBytesCompat(limit: Int): ByteArray {
        val output = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(8192)
        val deadline = SystemClock.elapsedRealtime() + 30_000
        while (output.size() < limit) {
            if (SystemClock.elapsedRealtime() > deadline) throw IOException()
            val count = read(buffer, 0, minOf(buffer.size, limit - output.size()))
            if (count < 0) break
            output.write(buffer, 0, count)
        }
        return output.toByteArray()
    }

    private fun configuredUrl(value: String): URI {
        val uri = try {
            URI(value)
        } catch (_: URISyntaxException) {
            throw UpdateError(UpdateErrorCode.INVALID_SOURCE)
        }
        if (uri.scheme != "https" || uri.host == null || uri.userInfo != null ||
            uri.port !in listOf(-1, 443) || uri.rawQuery != null || uri.rawFragment != null) {
            throw UpdateError(UpdateErrorCode.INVALID_SOURCE)
        }
        return uri
    }

    private fun openConnection(source: URI, metadata: Boolean = false, offset: Long? = null): HttpURLConnection {
        val hosts = if (metadata) setOf(source.host.lowercase()) else assetHosts + source.host.lowercase()
        var uri = source
        repeat(5) {
            val host = uri.host?.lowercase()
            if (uri.scheme != "https" || host == null || host !in hosts ||
                uri.userInfo != null || uri.port !in listOf(-1, 443)) {
                throw UpdateError(UpdateErrorCode.UNOFFICIAL_SOURCE)
            }
            val connection = (uri.toURL().openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false
                connectTimeout = 12_000
                readTimeout = 20_000
                setRequestProperty("User-Agent", "RPI-Work-Android-Updater")
                if (metadata) setRequestProperty("Accept", "application/vnd.github+json")
                if (offset != null) configureApkRequest(this, offset)
            }
            try {
                when (connection.responseCode) {
                    200, 206, 416 -> return connection
                    301, 302, 303, 307, 308 -> {
                        if (metadata) throw IOException()
                        uri = uri.resolve(connection.getHeaderField("Location") ?: throw IOException())
                    }
                    else -> throw IOException()
                }
            } catch (error: Exception) {
                connection.disconnect()
                throw error
            }
            connection.disconnect()
        }
        throw IOException()
    }

    private companion object {
        val worker = Executors.newSingleThreadExecutor { task -> Thread(task, "para-pi-update") }
        val APK_NAMES = setOf("ParaPi-android-arm64.apk", "para-pi-android-arm64.apk")
        const val MAX_NOTES = 24 * 1024
        const val MAX_APK = 128L * 1024 * 1024
        val VERSION = Regex("(0|[1-9][0-9]{0,3})\\.(0|[1-9][0-9]?)\\.(0|[1-9][0-9]?)")
        fun versionRank(value: String): Int? = VERSION.matchEntire(value)?.destructured?.let { (major, minor, patch) ->
            major.toInt() * 10000 + minor.toInt() * 100 + patch.toInt()
        }
    }
}
