package com.nuvio.app.features.player

import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL

// PARITY SHIM (not app code): stand-in for the androidMain
// PlayerPlaybackNetworking.openConnection (UA-retry/platform HTTP).
// OpenSubtitlesHasher.kt calls exactly this signature; the harness
// installs a handler that answers from a virtual file, so the verbatim
// hasher's HEAD/range-request semantics execute for real.

object PlayerPlaybackNetworking {
    var handler: ((url: String, method: String, range: String?) -> HttpURLConnection)? = null

    fun openConnection(
        url: String,
        headers: Map<String, String>,
        method: String,
        connectTimeoutMs: Int,
        readTimeoutMs: Int,
        range: String? = null,
    ): HttpURLConnection = handler?.invoke(url, method, range)
        ?: throw IllegalStateException("parity fake networking: no handler installed")
}

/** Scripted in-memory HttpURLConnection for the parity harness. */
class ParityFakeConnection(
    url: URL,
    private val code: Int,
    private val headers: Map<String, String>,
    private val body: ByteArray?,
) : HttpURLConnection(url) {

    override fun connect() = Unit

    override fun disconnect() = Unit

    override fun usingProxy(): Boolean = false

    override fun getResponseCode(): Int = code

    override fun getHeaderField(name: String?): String? =
        headers.entries.firstOrNull { it.key.equals(name, ignoreCase = true) }?.value

    override fun getContentLengthLong(): Long =
        headers["Content-Length"]?.toLongOrNull() ?: body?.size?.toLong() ?: -1L

    override fun getInputStream(): InputStream =
        body?.let { ByteArrayInputStream(it) }
            ?: throw IOException("parity fake connection: no body")
}
