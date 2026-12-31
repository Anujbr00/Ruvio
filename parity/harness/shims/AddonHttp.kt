package com.nuvio.app.features.addons

// PARITY SHIM (not app code): stand-ins for the expect declarations in
// features/addons/AddonPlatform.kt. The real implementations perform
// platform HTTP; here requests are served from harness-installed
// canned responses keyed by exact URL, and every requested URL is
// recorded (in call order) for the fixture diff.

object ParityHttp {
    var responses: Map<String, String> = emptyMap()
    val requestedUrls = mutableListOf<String>()

    fun serve(url: String): String {
        requestedUrls.add(url)
        return responses[url]
            ?: throw IllegalStateException("parity fake http: no canned response for $url")
    }
}

internal suspend fun httpGetText(url: String): String = ParityHttp.serve(url)

internal suspend fun httpGetTextWithHeaders(
    url: String,
    headers: Map<String, String>,
): String = ParityHttp.serve(url)
