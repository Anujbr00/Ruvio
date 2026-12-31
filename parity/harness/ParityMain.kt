package parityharness

import com.nuvio.app.features.addons.AddonManifest
import com.nuvio.app.features.addons.AddonRepository
import com.nuvio.app.features.addons.AddonResource
import com.nuvio.app.features.addons.AddonsUiState
import com.nuvio.app.features.addons.ManagedAddon
import com.nuvio.app.features.addons.ParityHttp
import com.nuvio.app.features.catalog.buildCatalogUrl
import com.nuvio.app.features.details.parseRuntimeMinutes
import com.nuvio.app.features.player.AvailableLanguageOptions
import com.nuvio.app.features.player.OpenSubtitlesHasher
import com.nuvio.app.features.player.ParityFakeConnection
import com.nuvio.app.features.player.PlayerPlaybackNetworking
import com.nuvio.app.features.player.PlayerSubtitleCueParser
import com.nuvio.app.features.player.SubtitleRequestExtras
import com.nuvio.app.features.player.addonSubtitleRequests
import com.nuvio.app.features.player.buildSubtitleRequestUrl
import com.nuvio.app.features.player.sourceFilenameFromUrl
import com.nuvio.app.features.player.streamPlaybackFilename
import com.nuvio.app.features.player.getLanguageLabelForCode
import com.nuvio.app.features.player.languageLabelResForCode
import com.nuvio.app.features.player.languageMatchesPreference
import com.nuvio.app.features.player.loadAddonSubtitles
import com.nuvio.app.features.player.normalizeLanguageCode
import com.nuvio.app.features.streams.StreamBehaviorHints
import com.nuvio.app.features.streams.StreamItem
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import java.io.File
import java.net.URL

// Parity harness: reads parity/fixtures/<module>/<case>.json files,
// executes the verbatim Kotlin implementations (see parity.yml staging
// list), and writes the same tree to the output directory with each
// file's "expected" field filled in and keys canonicalized (sorted
// recursively). Verify mode diffs the generated tree against the
// committed fixtures; regeneration (manual dispatch) bot-commits it.

fun main(args: Array<String>) {
    val fixtures = File(args[0])
    val out = File(args[1])
    val moduleDirs = fixtures.listFiles()!!.filter { it.isDirectory }.sortedBy { it.name }
    check(moduleDirs.isNotEmpty()) { "no fixture modules under $fixtures" }
    for (moduleDir in moduleDirs) {
        val outModule = File(out, moduleDir.name)
        outModule.mkdirs()
        val caseFiles = moduleDir.listFiles()!!.filter { it.name.endsWith(".json") }.sortedBy { it.name }
        for (caseFile in caseFiles) {
            val root = Json.parseToJsonElement(caseFile.readText()).jsonObject
            val input = root["input"]?.jsonObject
                ?: error("fixture ${caseFile.path} has no \"input\" object")
            val expected = computeExpected(moduleDir.name, caseFile.nameWithoutExtension, input)
            val merged = LinkedHashMap<String, JsonElement>(root)
            merged["expected"] = expected
            File(outModule, caseFile.name).writeText(canonicalString(JsonObject(merged)) + "\n")
            println("generated ${moduleDir.name}/${caseFile.name}")
        }
    }
}

private fun computeExpected(module: String, case: String, input: JsonObject): JsonElement = when {
    module == "subtitles" && case == "language-normalize" -> languageNormalize(input)
    module == "subtitles" && case == "language-labels" -> languageLabels(input)
    module == "subtitles" && case == "language-available" -> languageAvailable()
    module == "subtitles" && case == "language-matches" -> languageMatches(input)
    module == "subtitles" && case.startsWith("cues-") -> cues(input)
    module == "subtitles" && case == "extras-path-segment" -> extrasPathSegment(input)
    module == "subtitles" && case == "extras-from-hints" -> extrasFromHints(input)
    module == "subtitles" && case == "extras-from-hints-url" -> extrasFromHintsUrl(input)
    module == "subtitles" && case == "extras-source-filename" -> extrasSourceFilename(input)
    module == "subtitles" && case == "extras-stream-playback-filename" -> extrasStreamPlaybackFilename(input)
    module == "subtitles" && case == "extras-request-url" -> extrasRequestUrl(input)
    module == "subtitles" && case.startsWith("addon-subtitles-") -> addonSubtitles(input)
    module == "subtitles" && case.startsWith("video-hash-") -> videoHash(input)
    module == "addons" && case == "runtime-minutes" -> runtimeMinutes(input)
    module == "addons" && case.startsWith("catalog-url-") -> catalogUrl(input)
    else -> error("no harness handler for fixture $module/$case")
}

// ---------- subtitles: language ----------

private fun languageNormalize(input: JsonObject): JsonElement {
    val results = input.strArrayOrNull("cases")!!.map { code ->
        code?.let { normalizeLanguageCode(it) }?.let { JsonPrimitive(it) } ?: JsonNull
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun languageLabels(input: JsonObject): JsonElement {
    val labels = input.strArrayOrNull("codes")!!.map { code ->
        JsonPrimitive(runBlocking { getLanguageLabelForCode(code) })
    }
    return JsonObject(mapOf("labels" to JsonArray(labels)))
}

private fun languageAvailable(): JsonElement {
    // Mirrors PlayerLanguagePreferencesTest.everyLanguageOptionResolvesToItsOwnLabel.
    // The shim StringResource instances are recreated per access, so
    // compare by id rather than reference.
    val options = AvailableLanguageOptions.map { option ->
        val resId = languageLabelResForCode(option.code)?.id
        check(resId == option.labelRes.id) {
            "AvailableLanguageOptions[${option.code}] labelRes mismatch: $resId != ${option.labelRes.id}"
        }
        JsonObject(
            mapOf(
                "code" to JsonPrimitive(option.code),
                "label" to JsonPrimitive(runBlocking { getLanguageLabelForCode(option.code) }),
            )
        )
    }
    return JsonObject(mapOf("options" to JsonArray(options)))
}

private fun languageMatches(input: JsonObject): JsonElement {
    val results = input["pairs"]!!.jsonArray.map { pair ->
        val arr = pair.jsonArray
        val track = arr.getOrNull(0).strOrNull()
        val target = arr.getOrNull(1).strOrNull()
            ?: error("language-matches pair target must be a string: $pair")
        JsonPrimitive(languageMatchesPreference(track, target))
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

// ---------- subtitles: cues ----------

private fun cues(input: JsonObject): JsonElement {
    val text = input["text"]!!.jsonPrimitive.content
    val fileName = input["fileName"]!!.jsonPrimitive.content
    val entry = input["entry"]?.jsonPrimitive?.content ?: "parseFromText"
    val parsed = when (entry) {
        "parseFromText" -> PlayerSubtitleCueParser.parseFromText(text, fileName)
        "parse" -> PlayerSubtitleCueParser.parse(text, fileName)
        else -> error("unknown cues entry: $entry")
    }
    val cues = parsed.map { cue ->
        JsonObject(
            mapOf(
                "start" to JsonPrimitive(cue.startTimeMs),
                "end" to JsonPrimitive(cue.endTimeMs),
                "text" to JsonPrimitive(cue.text),
            )
        )
    }
    return JsonObject(mapOf("cues" to JsonArray(cues)))
}

// ---------- subtitles: request extras ----------

private fun extrasPathSegment(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { case ->
        val extras = extrasFrom(case)
        extras.toPathSegment()?.let { JsonPrimitive(it) } ?: JsonNull
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun extrasFromHints(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { case ->
        val hints = hintsFrom(case)
        when (val extras = SubtitleRequestExtras.from(hints)) {
            null -> JsonNull
            else -> JsonObject(
                mapOf(
                    "filename" to extras.filename.toJson(),
                    "videoSize" to extras.videoSize.toJson(),
                    "videoHash" to extras.videoHash.toJson(),
                )
            )
        }
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun extrasFromHintsUrl(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { case ->
        val obj = case.jsonObject
        val hints = hintsFrom(obj["hints"] ?: JsonObject(emptyMap()))
        val extras = SubtitleRequestExtras.from(hints, obj["sourceUrl"].strOrNull())
        when (extras) {
            null -> JsonNull
            else -> JsonObject(
                mapOf(
                    "filename" to extras.filename.toJson(),
                    "videoSize" to extras.videoSize.toJson(),
                    "videoHash" to extras.videoHash.toJson(),
                )
            )
        }
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun extrasSourceFilename(input: JsonObject): JsonElement {
    val results = input["urls"]!!.jsonArray.map { el ->
        sourceFilenameFromUrl(el.strOrNull())?.let { JsonPrimitive(it) } ?: JsonNull
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun extrasStreamPlaybackFilename(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { case ->
        val obj = case.jsonObject
        val stream = StreamItem(
            addonName = "parity",
            addonId = "parity",
            behaviorHints = StreamBehaviorHints(filename = obj["filename"].strOrNull()),
        )
        val url = obj["url"]!!.jsonPrimitive.content
        streamPlaybackFilename(stream, url)?.let { JsonPrimitive(it) } ?: JsonNull
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun extrasRequestUrl(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { case ->
        val obj = case.jsonObject
        JsonPrimitive(
            buildSubtitleRequestUrl(
                manifestUrl = obj["manifestUrl"]!!.jsonPrimitive.content,
                type = obj["type"]!!.jsonPrimitive.content,
                videoId = obj["videoId"]!!.jsonPrimitive.content,
                extras = extrasFrom(obj["extras"]),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun extrasFrom(el: JsonElement?): SubtitleRequestExtras {
    if (el == null || el == JsonNull) return SubtitleRequestExtras()
    val obj = el.jsonObject
    return SubtitleRequestExtras(
        filename = obj["filename"].strOrNull(),
        videoSize = obj["videoSize"].longOrNull(),
        videoHash = obj["videoHash"].strOrNull(),
    )
}

private fun hintsFrom(el: JsonElement): StreamBehaviorHints {
    val obj = el.jsonObject
    return StreamBehaviorHints(
        filename = obj["filename"].strOrNull(),
        videoSize = obj["videoSize"].longOrNull(),
        videoHash = obj["videoHash"].strOrNull(),
    )
}

// ---------- subtitles: addon subtitle loading ----------

private fun addonSubtitles(input: JsonObject): JsonElement {
    val addons = input["addons"]!!.jsonArray.map { addonFrom(it.jsonObject) }
    AddonRepository.uiState.value = AddonsUiState(addons)
    val extrasObj = input["extras"]
    val extras = if (extrasObj == null || extrasObj == JsonNull) null else extrasFrom(extrasObj)
    val requests = addonSubtitleRequests(
        type = input["type"]!!.jsonPrimitive.content,
        videoId = input["videoId"]!!.jsonPrimitive.content,
        extras = extras,
    )
    val responses = mutableMapOf<String, String>()
    input["responses"]?.jsonObject?.forEach { (url, body) ->
        responses[url] = body.jsonPrimitive.content
    }
    ParityHttp.responses = responses
    ParityHttp.requestedUrls.clear()
    val subtitles = runBlocking { loadAddonSubtitles(requests) }
    return JsonObject(
        mapOf(
            "requests" to JsonArray(
                requests.map { request ->
                    JsonObject(
                        mapOf(
                            "url" to JsonPrimitive(request.url),
                            "addonId" to JsonPrimitive(request.addonId),
                            "addonName" to JsonPrimitive(request.addonName),
                        )
                    )
                }
            ),
            "requestedUrls" to JsonArray(ParityHttp.requestedUrls.map { JsonPrimitive(it) }),
            "subtitles" to JsonArray(
                subtitles.map { sub ->
                    JsonObject(
                        mapOf(
                            "id" to JsonPrimitive(sub.id),
                            "url" to JsonPrimitive(sub.url),
                            "language" to JsonPrimitive(sub.language),
                            "display" to JsonPrimitive(sub.display),
                            "addonName" to sub.addonName.toJson(),
                            "label" to sub.label.toJson(),
                            "title" to sub.title.toJson(),
                        )
                    )
                }
            ),
        )
    )
}

private fun addonFrom(obj: JsonObject): ManagedAddon {
    val transportUrl = obj["transportUrl"]?.jsonPrimitive?.contentOrNull
        ?: "https://addon.example.com/manifest.json"
    val enabled = obj["enabled"]?.jsonPrimitive?.contentOrNull?.toBooleanStrictOrNull() ?: true
    if (obj["noManifest"]?.jsonPrimitive?.contentOrNull?.toBooleanStrictOrNull() == true) {
        return ManagedAddon(manifestUrl = transportUrl, manifest = null, enabled = enabled)
    }
    val resources = obj["resources"]?.jsonArray.orEmpty().map { res ->
        val resObj = res.jsonObject
        AddonResource(
            name = resObj["name"]!!.jsonPrimitive.content,
            types = resObj.strRequiredArrayOrEmpty("types"),
            idPrefixes = resObj.strRequiredArrayOrEmpty("idPrefixes"),
        )
    }
    val manifest = AddonManifest(
        id = obj["id"]!!.jsonPrimitive.content,
        name = obj["name"]!!.jsonPrimitive.content,
        description = "",
        version = "1.0.0",
        resources = resources,
        types = emptyList(),
        transportUrl = transportUrl,
    )
    return ManagedAddon(manifestUrl = transportUrl, manifest = manifest, enabled = enabled)
}

// ---------- subtitles: video hash over a fake connection ----------

/** Deterministic virtual-file byte pattern; mirrored in the Rust parity test. */
private fun patternByte(seed: Long, index: Long): Byte =
    ((index * 31 + seed * 7 + 13) % 256).toByte()

private fun videoHash(input: JsonObject): JsonElement {
    val size = input["size"]!!.jsonPrimitive.content.toLong()
    val seed = input["seed"]?.jsonPrimitive?.content?.toLongOrNull() ?: 0L
    val headCode = input["headCode"]?.jsonPrimitive?.content?.toIntOrNull() ?: 200
    val acceptRanges = input["acceptRanges"].strOrNull() ?: "bytes"
    val getCode = input["getCode"]?.jsonPrimitive?.content?.toIntOrNull() ?: 206
    val requests = mutableListOf<Pair<String, String?>>()
    PlayerPlaybackNetworking.handler = { url, method, range ->
        requests.add(method to range)
        val parsedUrl = URL(url)
        when (method) {
            "HEAD" -> ParityFakeConnection(
                parsedUrl,
                headCode,
                buildMap {
                    put("Content-Length", size.toString())
                    put("Accept-Ranges", acceptRanges)
                },
                null,
            )
            "GET" -> {
                val match = Regex("""bytes=(\d+)-(\d+)""").matchEntire(range ?: "")
                    ?: error("fake server: bad range $range")
                val start = match.groupValues[1].toLong()
                val end = match.groupValues[2].toLong()
                val body = ByteArray((end - start + 1).toInt()) { offset ->
                    patternByte(seed, start + offset)
                }
                ParityFakeConnection(
                    parsedUrl,
                    getCode,
                    mapOf("Content-Length" to body.size.toString()),
                    body,
                )
            }
            else -> error("fake server: unexpected method $method")
        }
    }
    val result = runBlocking { OpenSubtitlesHasher.compute("https://cdn.example.com/movie.mkv", emptyMap()) }
    return JsonObject(
        mapOf(
            "hash" to result?.hash.toJson(),
            "fileSize" to result?.fileSize.toJson(),
            "requests" to JsonArray(
                requests.map { (method, range) ->
                    JsonObject(
                        mapOf(
                            "method" to JsonPrimitive(method),
                            "range" to range.toJson(),
                        )
                    )
                }
            ),
        )
    )
}

// ---------- addons: runtime + catalog url ----------

private fun runtimeMinutes(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        parseRuntimeMinutes(el.strOrNull())?.toLong().toJson()
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun catalogUrl(input: JsonObject): JsonElement {
    val url = buildCatalogUrl(
        manifestUrl = input["manifestUrl"]!!.jsonPrimitive.content,
        type = input["type"]!!.jsonPrimitive.content,
        catalogId = input["catalogId"]!!.jsonPrimitive.content,
        genre = input["genre"].strOrNull(),
        search = input["search"].strOrNull(),
        skip = input["skip"].longOrNull()?.toInt(),
    )
    return JsonObject(mapOf("url" to JsonPrimitive(url)))
}

// ---------- JSON helpers ----------

private fun JsonElement?.strOrNull(): String? =
    (this as? JsonPrimitive)?.takeIf { it.isString }?.content

private fun JsonElement?.longOrNull(): Long? =
    (this as? JsonPrimitive)?.content?.toLongOrNull()

private fun JsonObject.strRequiredArrayOrEmpty(name: String): List<String> =
    this[name]?.jsonArray.orEmpty().map { it.jsonPrimitive.content }

private fun JsonObject.strArrayOrNull(name: String): List<String?>? {
    val arr = this[name]?.jsonArray ?: return null
    return arr.map { it.strOrNull() }
}

private fun String?.toJson(): JsonElement = this?.let { JsonPrimitive(it) } ?: JsonNull

private fun Long?.toJson(): JsonElement = this?.let { JsonPrimitive(it) } ?: JsonNull

/** Canonical JSON: object keys sorted recursively, minimal escaping. */
private fun canonicalString(el: JsonElement): String = when (el) {
    is JsonObject -> el.entries.sortedBy { it.key }
        .joinToString(separator = ",", prefix = "{", postfix = "}") { (key, value) ->
            quoteString(key) + ":" + canonicalString(value)
        }
    is JsonArray -> el.joinToString(separator = ",", prefix = "[", postfix = "]") { canonicalString(it) }
    is JsonPrimitive -> if (el.isString) quoteString(el.content) else el.content
    JsonNull -> "null"
}

private fun quoteString(s: String): String = buildString {
    append('"')
    for (ch in s) {
        when (ch) {
            '"' -> append("\\\"")
            '\\' -> append("\\\\")
            '\b' -> append("\\b")
            '\u000C' -> append("\\f")
            '\n' -> append("\\n")
            '\r' -> append("\\r")
            '\t' -> append("\\t")
            else -> if (ch < ' ') append("\\u%04x".format(ch.code)) else append(ch)
        }
    }
    append('"')
}
