package org.wscif.ai.agent.parapi

import com.sun.net.httpserver.HttpServer
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.InetSocketAddress
import java.net.URI
import java.security.MessageDigest
import org.junit.After
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class AndroidUpdateDownloadTest {
    @get:Rule val directory = TemporaryFolder()
    private val target get() = File(directory.root, "v1.0.0-WorkrPi-android-arm64.apk")
    private val apk = ByteArray(100_000) { (it % 251).toByte() }
    private val size = apk.size.toLong()
    private val sha = MessageDigest.getInstance("SHA-256").digest(apk).joinToString("") { "%02x".format(it) }
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply { start() }
    private val requests = mutableListOf<String?>()
    private val progress = mutableListOf<Pair<String, Long>>()

    @After fun close() = server.stop(0)

    private fun source(path: String, status: Int, bytes: ByteArray, range: String? = null): URI {
        server.createContext("/$path") { exchange ->
            exchange.use {
                if (it.requestHeaders.getFirst("Accept-Encoding") != "identity") {
                    it.sendResponseHeaders(400, -1)
                    return@use
                }
                requests.add(it.requestHeaders.getFirst("Range"))
                if (range != null) it.responseHeaders.set("Content-Range", range)
                // Chunked transfers can end early without a Content-Length mismatch.
                it.sendResponseHeaders(status, 0)
                it.responseBody.write(bytes)
            }
        }
        return URI("http://127.0.0.1:${server.address.port}/$path")
    }

    private fun download(uri: URI, checksum: String = sha) =
        AndroidUpdateDownload(target, size, checksum).download(
            connect = { offset ->
                (uri.toURL().openConnection() as HttpURLConnection).apply {
                    connectTimeout = 2000
                    readTimeout = 2000
                    configureApkRequest(this, offset)
                }
            },
            progress = { stage, received -> progress.add(stage to received) },
        )

    private fun interrupt(bytes: ByteArray = apk.copyOf(40_000)) {
        assertThrows(IOException::class.java) { download(source("drop", 200, bytes)) }
        assertEquals(40_000L, AndroidUpdateDownload.savedBytes(target, size))
        assertFalse(target.exists())
        requests.clear()
        progress.clear()
    }

    @Test fun restartResumesOnAnotherMirrorAndChecksTheEntireApk() {
        interrupt()
        val file = download(source("mirror", 206, apk.copyOfRange(40_000, apk.size), "bytes 40000-99999/100000"))
        assertEquals(listOf("bytes=40000-"), requests)
        assertEquals("downloading" to 40_000L, progress.first())
        assertEquals("verifying" to size, progress.last())
        assertArrayEquals(apk, file.readBytes())
        assertEquals(file, download(URI("http://127.0.0.1:1/unreachable")))
    }

    @Test fun mirrorFallbackUsesSavedOffset() {
        val first = source("primary", 200, apk.copyOf(40_000))
        val second = source("next", 206, apk.copyOfRange(40_000, apk.size), "bytes 40000-99999/100000")
        val file = tryAndroidUpdateSources(listOf(first, second)) { download(it) }
        assertEquals(listOf(null, "bytes=40000-"), requests)
        assertArrayEquals(apk, file.readBytes())
    }

    @Test fun ignoresRangeAndReplacesInsteadOfAppending() {
        interrupt()
        val file = download(source("full", 200, apk))
        assertEquals(listOf("bytes=40000-"), requests)
        assertArrayEquals(apk, file.readBytes())
    }

    @Test fun repeatedInterruptionsKeepTheLongestPrefixEvenWhenRangeIsIgnored() {
        interrupt()
        assertThrows(IOException::class.java) { download(source("short", 200, apk.copyOf(12_000))) }
        assertEquals(40_000L, AndroidUpdateDownload.savedBytes(target, size))
        assertThrows(IOException::class.java) { download(source("long", 200, apk.copyOf(65_000))) }
        assertEquals(65_000L, AndroidUpdateDownload.savedBytes(target, size))
        assertThrows(IOException::class.java) {
            download(source("more", 206, apk.copyOfRange(65_000, 75_000), "bytes 65000-99999/100000"))
        }
        val file = download(source("final", 206, apk.copyOfRange(75_000, apk.size), "bytes 75000-99999/100000"))
        assertEquals(listOf("bytes=40000-", "bytes=40000-", "bytes=65000-", "bytes=75000-"), requests)
        assertArrayEquals(apk, file.readBytes())
        assertTrue(directory.root.listFiles()!!.none { it.name.endsWith(".tmp") })
    }

    @Test fun mismatchedDigestNeverBorrowsAnotherArtifactsPrefix() {
        interrupt()
        assertThrows(UpdateError::class.java) { download(source("changed", 200, apk), "0".repeat(64)) }
        assertEquals(listOf<String?>(null), requests)
        assertEquals(40_000L, AndroidUpdateDownload.savedBytes(target, size))
    }

    @Test fun badRangesNeverAppendAndFallBackToOneCleanRequest() {
        interrupt()
        for ((i, range) in listOf(null, "bytes 123-99999/100000", "bytes 40000-99999/100001").withIndex()) {
            requests.clear()
            val bad = source("bad$i", if (range == null) 416 else 206, byteArrayOf(1), range)
            assertThrows(IOException::class.java) { download(bad) }
            assertEquals(listOf("bytes=40000-", null), requests)
            assertEquals(40_000L, AndroidUpdateDownload.savedBytes(target, size))
        }
    }

    @Test fun corruptPrefixIsDiscardedAndRetriedOnlyOnce() {
        interrupt(ByteArray(40_000))
        val suffix = source("suffix", 206, apk.copyOfRange(40_000, apk.size), "bytes 40000-99999/100000")
        val full = source("clean", 200, apk)
        val file = AndroidUpdateDownload(target, size, sha).download(
            connect = { offset ->
                val url = if (offset == 0L) full else suffix
                (url.toURL().openConnection() as HttpURLConnection).apply { configureApkRequest(this, offset) }
            },
            progress = { _, _ -> },
        )
        assertEquals(listOf("bytes=40000-", null), requests)
        assertArrayEquals(apk, file.readBytes())
    }

    @Test fun oversizedOrDamagedResponsesAreNotResumable() {
        for ((i, data) in listOf(apk + 0.toByte(), ByteArray(apk.size)).withIndex()) {
            assertThrows(UpdateError::class.java) { download(source("invalid$i", 200, data)) }
            assertEquals(0L, AndroidUpdateDownload.savedBytes(target, size))
            assertFalse(target.exists())
        }
    }
}
