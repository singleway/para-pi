package org.wscif.ai.agent.parapi

import java.io.IOException
import java.net.URI

internal val defaultAndroidMetadataPublisher = URI("https://api.github.com/repos/singleway/para-pi/releases/latest")
internal val defaultAndroidReleaseBase = URI("https://github.com/singleway/para-pi/releases")
private val defaultAndroidCdn = URI("https://assets.bigfisharc.cn")
private val gitHubReleasePath = Regex("/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/releases/download/[A-Za-z0-9_.+-]+/[A-Za-z0-9_.+-]+")

internal fun androidUpdateMetadataSources(publisher: URI, cdn: URI): List<URI> {
    val mirrors = listOf(cdn, defaultAndroidCdn).map {
        URI("${it.toASCIIString().trimEnd('/')}/para-pi/releases/latest.json")
    }
    return (listOfNotNull(publisher.takeIf { it != defaultAndroidMetadataPublisher }) +
        mirrors + defaultAndroidMetadataPublisher).distinct()
}

/** Use the desktop order for public release files. */
internal fun androidUpdateSources(publisher: URI, cdn: URI, accelerator: URI?): List<URI> {
    if (!publisher.host.equals("github.com", ignoreCase = true) ||
        !gitHubReleasePath.matches(publisher.rawPath)) {
        return listOf(publisher)
    }
    return buildList {
        if (publisher.rawPath.startsWith("/singleway/para-pi/releases/download/")) {
            for (mirror in listOf(cdn, defaultAndroidCdn)) {
                add(URI(mirror.toASCIIString().trimEnd('/') + publisher.rawPath.removePrefix("/pi-rust")))
            }
        }
        if (accelerator != null) {
            add(URI("${accelerator.toASCIIString().trimEnd('/')}/$publisher"))
        }
        add(publisher)
    }.distinct()
}

internal fun <T> tryAndroidUpdateSources(sources: List<URI>, read: (URI) -> T): T {
    val publisher = sources.last()
    for (source in sources.dropLast(1)) {
        try {
            return read(source)
        } catch (_: IOException) {
            // Network failures and rejected packages fall through to the next source.
        }
    }
    return read(publisher)
}
