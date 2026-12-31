// Probe harness (option b): runs the verbatim Kotlin parsers over the
// committed synthetic inputs and emits every parsed field (including
// nulls and defaults) as JSON. Output is generated here, never edited by
// hand; the Rust probe test compares against these files.
//
// Constructor properties only: computed getters on StreamItem (e.g.
// playableDirectUrl) are derived values, not parsed fields, and are
// deliberately excluded -- see probe/README.md.
import com.nuvio.app.features.addons.AddonManifest
import com.nuvio.app.features.addons.AddonManifestParser
import com.nuvio.app.features.streams.StreamBehaviorHints
import com.nuvio.app.features.streams.StreamClientResolve
import com.nuvio.app.features.streams.StreamItem
import com.nuvio.app.features.streams.StreamParser
import com.nuvio.app.features.streams.StreamSubtitle
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import java.io.File

private fun jstr(v: String?): JsonElement = v?.let { JsonPrimitive(it) } ?: JsonNull
private fun jint(v: Int?): JsonElement = v?.let { JsonPrimitive(it) } ?: JsonNull
private fun jlong(v: Long?): JsonElement = v?.let { JsonPrimitive(it) } ?: JsonNull
private fun jbool(v: Boolean?): JsonElement = v?.let { JsonPrimitive(it) } ?: JsonNull
private fun jstrList(v: List<String>): JsonElement = JsonArray(v.map { JsonPrimitive(it) })
private fun jintList(v: List<Int>): JsonElement = JsonArray(v.map { JsonPrimitive(it) })
private fun jmap(v: Map<String, String>?): JsonElement =
    v?.let { JsonObject(it.entries.associate { (k, x) -> k to JsonPrimitive(x) }) } ?: JsonNull

private fun JsonObject.envString(key: String): String? =
    (this[key] as? JsonPrimitive)?.contentOrNull

private fun manifestJson(m: AddonManifest): JsonElement = buildJsonObject {
    put("id", JsonPrimitive(m.id))
    put("name", JsonPrimitive(m.name))
    put("description", JsonPrimitive(m.description))
    put("version", JsonPrimitive(m.version))
    put("logoUrl", jstr(m.logoUrl))
    put("resources", JsonArray(m.resources.map { r ->
        buildJsonObject {
            put("name", JsonPrimitive(r.name))
            put("types", jstrList(r.types))
            put("idPrefixes", jstrList(r.idPrefixes))
        }
    }))
    put("types", jstrList(m.types))
    put("idPrefixes", jstrList(m.idPrefixes))
    put("catalogs", JsonArray(m.catalogs.map { c ->
        buildJsonObject {
            put("type", JsonPrimitive(c.type))
            put("id", JsonPrimitive(c.id))
            put("name", JsonPrimitive(c.name))
            put("extra", JsonArray(c.extra.map { e ->
                buildJsonObject {
                    put("name", JsonPrimitive(e.name))
                    put("isRequired", JsonPrimitive(e.isRequired))
                    put("options", jstrList(e.options))
                    put("optionsLimit", jint(e.optionsLimit))
                    put("defaultValue", jstr(e.defaultValue))
                }
            }))
            put("extraRequired", jstrList(c.extraRequired))
            put("showInHome", jbool(c.showInHome))
        }
    }))
    put("behaviorHints", buildJsonObject {
        put("configurable", JsonPrimitive(m.behaviorHints.configurable))
        put("configurationRequired", JsonPrimitive(m.behaviorHints.configurationRequired))
        put("adult", JsonPrimitive(m.behaviorHints.adult))
        put("p2p", JsonPrimitive(m.behaviorHints.p2p))
    })
    put("transportUrl", JsonPrimitive(m.transportUrl))
}

private fun hintsJson(h: StreamBehaviorHints): JsonElement = buildJsonObject {
    put("bingeGroup", jstr(h.bingeGroup))
    put("notWebReady", JsonPrimitive(h.notWebReady))
    put("videoHash", jstr(h.videoHash))
    put("videoSize", jlong(h.videoSize))
    put("filename", jstr(h.filename))
    put("proxyHeaders", h.proxyHeaders?.let { ph ->
        buildJsonObject {
            put("request", jmap(ph.request))
            put("response", jmap(ph.response))
        }
    } ?: JsonNull)
    put("clearKeys", jstr(h.clearKeys))
}

private fun subtitleJson(s: StreamSubtitle): JsonElement = buildJsonObject {
    put("url", JsonPrimitive(s.url))
    put("language", JsonPrimitive(s.language))
    put("name", jstr(s.name))
    put("headers", jmap(s.headers))
}

private fun clientResolveJson(c: StreamClientResolve): JsonElement = buildJsonObject {
    put("type", jstr(c.type))
    put("infoHash", jstr(c.infoHash))
    put("fileIdx", jint(c.fileIdx))
    put("magnetUri", jstr(c.magnetUri))
    put("sources", jstrList(c.sources))
    put("torrentName", jstr(c.torrentName))
    put("filename", jstr(c.filename))
    put("mediaType", jstr(c.mediaType))
    put("mediaId", jstr(c.mediaId))
    put("mediaOnlyId", jstr(c.mediaOnlyId))
    put("title", jstr(c.title))
    put("season", jint(c.season))
    put("episode", jint(c.episode))
    put("service", jstr(c.service))
    put("serviceIndex", jint(c.serviceIndex))
    put("serviceExtension", jstr(c.serviceExtension))
    put("isCached", jbool(c.isCached))
    put("stream", c.stream?.let { st ->
        buildJsonObject {
            put("raw", st.raw?.let { raw ->
                buildJsonObject {
                    put("torrentName", jstr(raw.torrentName))
                    put("filename", jstr(raw.filename))
                    put("size", jlong(raw.size))
                    put("folderSize", jlong(raw.folderSize))
                    put("tracker", jstr(raw.tracker))
                    put("indexer", jstr(raw.indexer))
                    put("network", jstr(raw.network))
                    put("parsed", raw.parsed?.let { p ->
                        buildJsonObject {
                            put("rawTitle", jstr(p.rawTitle))
                            put("parsedTitle", jstr(p.parsedTitle))
                            put("year", jint(p.year))
                            put("resolution", jstr(p.resolution))
                            put("seasons", jintList(p.seasons))
                            put("episodes", jintList(p.episodes))
                            put("quality", jstr(p.quality))
                            put("hdr", jstrList(p.hdr))
                            put("codec", jstr(p.codec))
                            put("audio", jstrList(p.audio))
                            put("channels", jstrList(p.channels))
                            put("languages", jstrList(p.languages))
                            put("group", jstr(p.group))
                            put("network", jstr(p.network))
                            put("edition", jstr(p.edition))
                            put("duration", jlong(p.duration))
                            put("bitDepth", jstr(p.bitDepth))
                            put("extended", jbool(p.extended))
                            put("theatrical", jbool(p.theatrical))
                            put("remastered", jbool(p.remastered))
                            put("unrated", jbool(p.unrated))
                        }
                    } ?: JsonNull)
                }
            } ?: JsonNull)
        }
    } ?: JsonNull)
}

private fun streamJson(s: StreamItem): JsonElement = buildJsonObject {
    put("name", jstr(s.name))
    put("title", jstr(s.title))
    put("description", jstr(s.description))
    put("url", jstr(s.url))
    put("infoHash", jstr(s.infoHash))
    put("fileIdx", jint(s.fileIdx))
    put("externalUrl", jstr(s.externalUrl))
    put("ytId", jstr(s.ytId))
    put("sources", jstrList(s.sources))
    put("sourceName", jstr(s.sourceName))
    put("addonName", JsonPrimitive(s.addonName))
    put("addonId", JsonPrimitive(s.addonId))
    put("addonLogo", jstr(s.addonLogo))
    put("streamType", jstr(s.streamType))
    put("behaviorHints", hintsJson(s.behaviorHints))
    put("clientResolve", s.clientResolve?.let { clientResolveJson(it) } ?: JsonNull)
    put("debridCacheStatus", s.debridCacheStatus?.let { d ->
        buildJsonObject {
            put("providerId", JsonPrimitive(d.providerId))
            put("providerName", JsonPrimitive(d.providerName))
            put("state", JsonPrimitive(d.state.name))
            put("cachedName", jstr(d.cachedName))
            put("cachedSize", jlong(d.cachedSize))
        }
    } ?: JsonNull)
    put("externalSubtitles", JsonArray(s.externalSubtitles.map { subtitleJson(it) }))
    put("badges", JsonArray(s.badges.map { b ->
        buildJsonObject {
            put("name", JsonPrimitive(b.name))
            put("imageURL", JsonPrimitive(b.imageURL))
            put("tagColor", JsonPrimitive(b.tagColor))
            put("tagStyle", JsonPrimitive(b.tagStyle))
            put("textColor", JsonPrimitive(b.textColor))
            put("borderColor", JsonPrimitive(b.borderColor))
        }
    }))
    // Tripwire: the parser must never populate serverTarget; if it ever
    // does, fail loudly instead of silently emitting a shim-tainted value.
    put("serverTarget", s.serverTarget?.let { error("StreamParser set serverTarget") } ?: JsonNull)
    put("usenetLabel", jstr(s.usenetLabel))
    put("debridResolved", JsonPrimitive(s.debridResolved))
    put("nzbUrl", jstr(s.nzbUrl))
    put("nzbServers", jstrList(s.nzbServers))
    put("fileMustInclude", jstr(s.fileMustInclude))
    put("publishedAt", jlong(s.publishedAt))
    put("usenetSeason", jint(s.usenetSeason))
    put("usenetEpisode", jint(s.usenetEpisode))
}

fun main(args: Array<String>) {
    val inDir = File(args[0])
    val outDir = File(args[1])
    outDir.mkdirs()
    val envJson = Json { ignoreUnknownKeys = true }
    val outJson = Json { ignoreUnknownKeys = true; prettyPrint = true }
    val files = inDir.listFiles { f -> f.isFile && f.name.endsWith(".json") }!!.sortedBy { it.name }
    for (f in files) {
        val env = envJson.parseToJsonElement(f.readText()).jsonObject
        val kind = env.envString("kind")!!
        val payload = env.envString("payload")!!
        val result: JsonElement = try {
            when (kind) {
                "manifest" -> manifestJson(
                    AddonManifestParser.parse(env.envString("manifestUrl")!!, payload)
                )
                "stream" -> JsonArray(
                    StreamParser.parse(
                        payload,
                        env.envString("addonName")!!,
                        env.envString("addonId")!!,
                        env.envString("addonLogo"),
                    ).map { streamJson(it) }
                )
                else -> error("unknown kind: $kind")
            }
        } catch (e: Exception) {
            buildJsonObject {
                put("error", buildJsonObject {
                    put("type", JsonPrimitive(e.javaClass.name))
                    put("message", jstr(e.message))
                })
            }
        }
        val out = buildJsonObject {
            put("case", JsonPrimitive(f.nameWithoutExtension))
            put("kind", JsonPrimitive(kind))
            put("result", result)
        }
        File(outDir, f.nameWithoutExtension + ".json")
            .writeText(outJson.encodeToString(JsonElement.serializer(), out) + "\n")
        println("case ${f.name}: done")
    }
}
