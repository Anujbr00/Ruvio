package parityharness

import com.nuvio.app.core.sync.ParitySyncOrigin
import com.nuvio.app.core.sync.putSyncOriginClientId
import com.nuvio.app.features.addons.AddonEdit
import com.nuvio.app.features.addons.AddonManifest
import com.nuvio.app.features.addons.AddonRepository
import com.nuvio.app.features.addons.AddonRow
import com.nuvio.app.features.addons.applyEdits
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
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonPrimitive
import com.nuvio.app.core.time.ParityFakeClock
import com.nuvio.app.features.details.MetaCompany
import com.nuvio.app.features.details.MetaDetails
import com.nuvio.app.features.details.MetaPerson
import com.nuvio.app.features.details.MetaTrailer
import com.nuvio.app.features.details.MetaVideo
import com.nuvio.app.features.details.MoreLikeThisSource
import com.nuvio.app.features.details.PersonDetail
import com.nuvio.app.features.home.MetaPreview
import com.nuvio.app.features.home.PosterShape
import com.nuvio.app.features.tmdb.TmdbEntityKind
import com.nuvio.app.features.tmdb.TmdbEntityMediaType
import com.nuvio.app.features.tmdb.TmdbEntityRailType
import com.nuvio.app.features.tmdb.TmdbMetadataService
import com.nuvio.app.features.tmdb.TmdbSettings
import com.nuvio.app.features.tmdb.TmdbSettingsRepository
import com.nuvio.app.features.tracking.TrackingSettingsRepository
import com.nuvio.app.features.tracking.TrackingSettingsUiState
import com.nuvio.app.features.trakt.MoreLikeThisSourcePreference
import com.nuvio.app.core.time.daysUntilEpisodeRelease
import com.nuvio.app.core.time.isEpisodeReleaseAired
import com.nuvio.app.core.time.parseEpisodeReleaseLocalDate
import com.nuvio.app.features.library.LibraryDisplaySettingsUiState
import com.nuvio.app.features.library.LibraryItem
import com.nuvio.app.features.library.LibraryLayoutMode
import com.nuvio.app.features.library.LibrarySection
import com.nuvio.app.features.library.LibrarySortOption
import com.nuvio.app.features.library.LibrarySourceMode
import com.nuvio.app.features.library.LibraryStatusRules
import com.nuvio.app.features.library.LibraryWatchedFilter
import com.nuvio.app.features.library.availableLibrarySortOptions
import com.nuvio.app.features.library.buildLibraryVerticalProjection
import com.nuvio.app.features.library.decodeLibraryDisplaySettings
import com.nuvio.app.features.library.effectiveLibrarySortOption
import com.nuvio.app.features.library.encodeLibraryDisplaySettings
import com.nuvio.app.features.library.libraryItemKey
import com.nuvio.app.features.library.reconcileLibraryDelta
import com.nuvio.app.features.library.reconcileLibrarySnapshot
import com.nuvio.app.features.library.sortLibraryItems
import com.nuvio.app.features.library.sync.LibraryDeltaEvent
import com.nuvio.app.features.library.sync.LibrarySyncKey
import com.nuvio.app.features.tracking.TrackingListStatus
import com.nuvio.app.features.watched.StoredWatchedAliasGroup
import com.nuvio.app.features.watched.StoredWatchedItemGroup
import com.nuvio.app.features.watched.WatchedItem
import com.nuvio.app.features.watched.acknowledgeSuccessfulWatchedPush
import com.nuvio.app.features.watched.compactExtraWatchedKeys
import com.nuvio.app.features.watched.compactProviderWatchedItems
import com.nuvio.app.features.watched.expandExtraWatchedKeys
import com.nuvio.app.features.watched.expandProviderWatchedItems
import com.nuvio.app.features.watched.mergeWatchedSnapshot
import com.nuvio.app.features.watched.normalizeWatchedMarkedAtEpochMs
import com.nuvio.app.features.watched.watchedItemKey
import com.nuvio.app.features.watched.watchedItemKeys
import com.nuvio.app.features.watching.domain.WatchingCompletedEpisode
import com.nuvio.app.features.watching.domain.WatchingContentRef
import com.nuvio.app.features.watching.domain.WatchingProgressRecord
import com.nuvio.app.features.watching.domain.WatchingReleasedEpisode
import com.nuvio.app.features.watching.domain.WatchingSeriesPrimaryAction
import com.nuvio.app.features.watching.domain.WatchingWatchedRecord
import com.nuvio.app.features.watching.domain.buildPlaybackVideoId
import com.nuvio.app.features.watching.domain.completionFractionFor
import com.nuvio.app.features.watching.domain.continueWatchingProgressEntries
import com.nuvio.app.features.watching.domain.decideSeriesPrimaryAction
import com.nuvio.app.features.watching.domain.isProgressComplete
import com.nuvio.app.features.watching.domain.latestCompletedSeriesEpisode
import com.nuvio.app.features.watching.domain.nextReleasedEpisodeAfter
import com.nuvio.app.features.watching.domain.releasedEpisodes
import com.nuvio.app.features.watching.domain.releasedMainSeasonEpisodes
import com.nuvio.app.features.watching.domain.resumeProgressForSeries
import com.nuvio.app.features.watching.domain.shouldPreferResume
import com.nuvio.app.features.watching.domain.shouldStoreProgress
import com.nuvio.app.features.watching.domain.shouldSurfaceNextEpisode
import com.nuvio.app.features.watching.domain.watchedKey
import com.nuvio.app.features.watching.sync.ProgressSyncRecord
import com.nuvio.app.features.watchprogress.WatchProgressCodec
import com.nuvio.app.features.watchprogress.WatchProgressEntry
import com.nuvio.app.features.watchprogress.continueWatchingEntries
import com.nuvio.app.features.watchprogress.isFresherThan
import com.nuvio.app.features.watchprogress.isMalformedNextUpSeedContentId
import com.nuvio.app.features.watchprogress.isWatchProgressComplete
import com.nuvio.app.features.watchprogress.newestByProgressKey
import com.nuvio.app.features.watchprogress.reconcileLocalProgressKeysWithSnapshot
import com.nuvio.app.features.watchprogress.resolveIdentityForUpsert
import com.nuvio.app.features.watchprogress.resolveProgressForVideo
import com.nuvio.app.features.watchprogress.resolvedProgressKey
import com.nuvio.app.features.watchprogress.resumeEntryForSeries
import com.nuvio.app.features.watchprogress.shouldReplaceProgressSnapshotEntry
import com.nuvio.app.features.watchprogress.shouldStoreWatchProgress
import com.nuvio.app.features.watchprogress.shouldTreatAsInProgressForContinueWatching
import com.nuvio.app.features.watchprogress.shouldUseAsCompletedSeedForContinueWatching
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.json.encodeToJsonElement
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
    module == "addons" && case == "sync-push-params" -> syncPushParams(input)
    module == "addons" && case == "sync-apply-edits" -> syncApplyEdits(input)
    module == "watching" && case == "completion" -> watchingCompletion(input)
    module == "watching" && case == "store-threshold" -> watchingStoreThreshold(input)
    module == "watching" && case == "released-filter" -> watchingReleasedFilter(input)
    module == "watching" && case == "surface-next" -> watchingSurfaceNext(input)
    module == "watching" && case == "days-until" -> watchingDaysUntil(input)
    module == "watching" && case == "parse-local-date" -> watchingParseLocalDate(input)
    module == "watching" && case == "aired" -> watchingAired(input)
    module == "watching" && case.startsWith("latest-completed") -> watchingLatestCompleted(input)
    module == "watching" && case.startsWith("resume-for-series") -> watchingResumeForSeries(input)
    module == "watching" && case.startsWith("continue-watching-selection") -> watchingContinueWatchingSelection(input)
    module == "watching" && case.startsWith("next-released-after") -> watchingNextReleasedAfter(input)
    module == "watching" && case.startsWith("decide-action") -> watchingDecideAction(input)
    module == "watching" && case.startsWith("should-prefer-resume") -> watchingShouldPreferResume(input)
    module == "watching" && case == "watched-key" -> watchingWatchedKey(input)
    module == "watching" && case == "playback-video-id" -> watchingPlaybackVideoId(input)
    module == "progress" && case == "identity-keys" -> progressIdentityKeys(input)
    module == "progress" && case.startsWith("newest-by-key") -> progressNewestByKey(input)
    module == "progress" && case == "fresher" -> progressFresher(input)
    module == "progress" && case.startsWith("resume-entry") -> progressResumeEntry(input)
    module == "progress" && case.startsWith("continue-watching") -> progressContinueWatching(input)
    module == "progress" && case == "snapshot-replace" -> progressSnapshotReplace(input)
    module == "progress" && case == "normalize-completion" -> progressNormalizeCompletion(input)
    module == "progress" && case == "resume-position" -> progressResumePosition(input)
    module == "progress" && case.startsWith("resolve-for-video") -> progressResolveForVideo(input)
    module == "progress" && case.startsWith("identity-upsert") -> progressIdentityUpsert(input)
    module == "progress" && case == "reconcile-keys" -> progressReconcileKeys(input)
    module == "progress" && case == "seed-guards" -> progressSeedGuards(input)
    module == "progress" && case == "decode-migration" -> progressDecodeMigration(input)
    module == "progress" && case == "store-complete" -> progressStoreComplete(input)
    module == "watched" && case == "aliases-keys" -> watchedAliasesKeys(input)
    module == "watched" && case == "compact-timestamp" -> watchedCompactTimestamp(input)
    module == "watched" && case == "provider-compaction" -> watchedProviderCompaction(input)
    module == "watched" && case == "extra-key-compaction" -> watchedExtraKeyCompaction(input)
    module == "watched" && case == "merge-snapshot" -> watchedMergeSnapshot(input)
    module == "watched" && case == "merge-acknowledge" -> watchedMergeAcknowledge(input)
    module == "library" && case == "item-key" -> libraryItemKeyCases(input)
    module == "library" && case == "status-changes" -> libraryStatusChanges(input)
    module == "library" && case.startsWith("initial-status") -> libraryInitialStatus(input)
    module == "library" && case == "snapshot-reconcile" -> librarySnapshotReconcile(input)
    module == "library" && case.startsWith("delta-reconcile") -> libraryDeltaReconcile(input)
    module == "library" && case.startsWith("sort-options") -> librarySortOptions(input)
    module == "library" && case.startsWith("sort-items") -> librarySortItems(input)
    module == "library" && case == "display-codec" -> libraryDisplayCodec(input)
    module == "library" && case.startsWith("vertical-projection") -> libraryVerticalProjection(input)
    module == "tmdb" && case.startsWith("standalone-") -> tmdbStandalone(input)
    module == "tmdb" && case.startsWith("enrich-") -> tmdbEnrich(input)
    module == "tmdb" && case.startsWith("person-") -> tmdbPerson(input)
    module == "tmdb" && case.startsWith("backdrop-") -> tmdbBackdrop(input)
    module == "tmdb" && case.startsWith("entity-browse-") -> tmdbEntityBrowse(input)
    module == "tmdb" && case.startsWith("entity-rail-") -> tmdbEntityRailPage(input)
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

// Phase 4 step 8 pre-work: AddonRow/AddonEdit wire shapes executed
// against the verbatim AddonSync.kt classes (+ applyEdits). The
// Json config mirrors AddonSync.kt's private `json` instance
// (ignoreUnknownKeys + encodeDefaults; the instance itself is
// file-private); push params replicate AddonSync.push's
// buildJsonObject lines with the origin id shimmed from input.
private val addonSyncJson = Json { ignoreUnknownKeys = true; encodeDefaults = true }

private fun syncPushParams(input: JsonObject): JsonElement {
    val rows = addonSyncJson.decodeFromString<List<AddonRow>>(input.getValue("rows").toString())
    val ordered = rows.mapIndexed { index, row -> row.copy(sortOrder = index) }
    ParitySyncOrigin.clientId =
        input["originClientId"]?.jsonPrimitive?.content ?: "parity-origin"
    val params = buildJsonObject {
        put("p_profile_id", input.getValue("profileId").jsonPrimitive.int)
        put("p_addons", addonSyncJson.encodeToJsonElement(ordered))
        putSyncOriginClientId()
    }
    return params
}

private fun syncApplyEdits(input: JsonObject): JsonElement {
    val rows = addonSyncJson.decodeFromString<List<AddonRow>>(input.getValue("remoteRows").toString())
    val edits = addonSyncJson.decodeFromString<List<AddonEdit>>(input.getValue("edits").toString())
    return addonSyncJson.encodeToJsonElement(rows.applyEdits(edits))
}


// ---------- phase 3: shared fixture decoding helpers ----------

private val phase3Json = Json { ignoreUnknownKeys = true }

private fun JsonElement?.longOrNullValue(): Long? {
    val prim = this as? JsonPrimitive ?: return null
    if (prim == JsonNull) return null
    return prim.content.toLongOrNull()
}

private fun JsonElement?.intOrNullValue(): Int? {
    val prim = this as? JsonPrimitive ?: return null
    if (prim == JsonNull) return null
    return prim.content.toIntOrNull()
}

private fun JsonElement?.doubleOrNullValue(): Double? {
    val prim = this as? JsonPrimitive ?: return null
    if (prim == JsonNull) return null
    return prim.content.toDoubleOrNull()
}

private fun JsonElement?.boolValue(): Boolean =
    (this as? JsonPrimitive)?.content == "true"

private fun JsonObject.longField(name: String): Long = this[name].longOrNullValue() ?: 0L

private fun JsonObject.intFieldOrNull(name: String): Int? = this[name].intOrNullValue()

private fun JsonObject.boolField(name: String): Boolean = this[name].boolValue()

private fun setFakeNow(input: JsonObject) {
    ParityFakeClock.nowEpochMs = input["nowEpochMs"].longOrNullValue() ?: 0L
}

private fun JsonObject.decodeEntry(): WatchProgressEntry =
    phase3Json.decodeFromString<WatchProgressEntry>(toString())

private fun JsonObject.decodeLibraryItem(): LibraryItem =
    phase3Json.decodeFromString<LibraryItem>(toString())

private fun JsonObject.decodeWatchedItem(): WatchedItem =
    phase3Json.decodeFromString<WatchedItem>(toString())

private fun JsonObject.decodeContentRef(): WatchingContentRef = WatchingContentRef(
    type = this["type"]!!.jsonPrimitive.content,
    id = this["id"]!!.jsonPrimitive.content,
)

private fun JsonObject.decodeProgressRecord(): WatchingProgressRecord {
    val videoId = this["videoId"]!!.jsonPrimitive.content
    return WatchingProgressRecord(
        content = this["content"]!!.jsonObject.decodeContentRef(),
        videoId = videoId,
        seasonNumber = intFieldOrNull("seasonNumber"),
        episodeNumber = intFieldOrNull("episodeNumber"),
        lastUpdatedEpochMs = longField("lastUpdatedEpochMs"),
        lastPositionMs = this["lastPositionMs"].longOrNullValue() ?: 0L,
        isCompleted = boolField("isCompleted"),
        episodeTitle = this["episodeTitle"].strOrNull(),
        episodeThumbnail = this["episodeThumbnail"].strOrNull(),
        identityKey = this["identityKey"].strOrNull() ?: videoId,
    )
}

private fun JsonObject.decodeWatchedRecord(): WatchingWatchedRecord = WatchingWatchedRecord(
    content = this["content"]!!.jsonObject.decodeContentRef(),
    seasonNumber = intFieldOrNull("seasonNumber"),
    episodeNumber = intFieldOrNull("episodeNumber"),
    markedAtEpochMs = longField("markedAtEpochMs"),
)

private fun JsonObject.decodeReleasedEpisode(): WatchingReleasedEpisode = WatchingReleasedEpisode(
    videoId = this["videoId"]!!.jsonPrimitive.content,
    seasonNumber = intFieldOrNull("seasonNumber"),
    episodeNumber = intFieldOrNull("episodeNumber"),
    title = this["title"].strOrNull(),
    thumbnail = this["thumbnail"].strOrNull(),
    releasedDate = this["releasedDate"].strOrNull(),
    available = this["available"]?.boolValue() ?: true,
)

private fun JsonObject.decodeProgressRecords(name: String): List<WatchingProgressRecord> =
    this[name]?.jsonArray.orEmpty().map { it.jsonObject.decodeProgressRecord() }

private fun JsonObject.decodeWatchedRecords(name: String): List<WatchingWatchedRecord> =
    this[name]?.jsonArray.orEmpty().map { it.jsonObject.decodeWatchedRecord() }

private fun JsonObject.decodeEpisodes(name: String): List<WatchingReleasedEpisode> =
    this[name]?.jsonArray.orEmpty().map { it.jsonObject.decodeReleasedEpisode() }

private fun JsonObject.decodeEntries(name: String): List<WatchProgressEntry> =
    this[name]?.jsonArray.orEmpty().map { it.jsonObject.decodeEntry() }

private fun JsonObject.decodeLibraryItems(name: String): List<LibraryItem> =
    this[name]?.jsonArray.orEmpty().map { it.jsonObject.decodeLibraryItem() }

private fun JsonObject.decodeKeyMap(name: String): Map<String, LibrarySyncKey> =
    (this[name] as? JsonObject)?.entries.orEmpty().associate { (key, value) ->
        key to phase3Json.decodeFromString<LibrarySyncKey>(value.toString())
    }

private fun LibraryItem.statusSummary(): JsonObject = JsonObject(
    mapOf(
        "key" to JsonPrimitive(libraryItemKey(id, type)),
        "id" to JsonPrimitive(id),
        "type" to JsonPrimitive(type),
        "status" to JsonPrimitive(status?.name),
        "statusUpdatedAt" to JsonPrimitive(statusUpdatedAt),
    )
)

// ---------- phase 3: watching ----------

private fun watchingCompletion(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        val fraction = completionFractionFor(o["contentEndPercent"].doubleOrNullValue())
        JsonPrimitive(
            isProgressComplete(
                positionMs = o.longField("positionMs"),
                durationMs = o.longField("durationMs"),
                isEnded = o.boolField("isEnded"),
                completionFraction = fraction,
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchingStoreThreshold(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonPrimitive(
            shouldStoreProgress(
                positionMs = o.longField("positionMs"),
                durationMs = o.longField("durationMs"),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchingReleasedFilter(input: JsonObject): JsonElement {
    setFakeNow(input)
    val today = input["todayIsoDate"]!!.jsonPrimitive.content
    val episodes = input.decodeEpisodes("episodes")
    return JsonObject(
        mapOf(
            "released" to JsonArray(
                releasedEpisodes(episodes, today).map { JsonPrimitive(it.videoId) }
            ),
            "mainSeason" to JsonArray(
                releasedMainSeasonEpisodes(episodes, today).map { JsonPrimitive(it.videoId) }
            ),
        )
    )
}

private fun watchingSurfaceNext(input: JsonObject): JsonElement {
    setFakeNow(input)
    val today = input["todayIsoDate"]!!.jsonPrimitive.content
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonPrimitive(
            shouldSurfaceNextEpisode(
                watchedSeasonNumber = o.intFieldOrNull("watchedSeason"),
                candidateSeasonNumber = o.intFieldOrNull("candidateSeason"),
                todayIsoDate = today,
                releasedDate = o["releasedDate"].strOrNull(),
                showUnairedNextUp = o.boolField("showUnairedNextUp"),
                available = o["available"]?.boolValue() ?: true,
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchingDaysUntil(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        daysUntilEpisodeRelease(
            todayIsoDate = o["todayIsoDate"]!!.jsonPrimitive.content,
            releasedDate = o["releasedDate"].strOrNull(),
        )?.toLong().toJson()
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchingParseLocalDate(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        parseEpisodeReleaseLocalDate(el.strOrNull()).toJson()
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchingAired(input: JsonObject): JsonElement {
    val now = input.longField("nowEpochMs")
    val results = input["cases"]!!.jsonArray.map { el ->
        val aired = isEpisodeReleaseAired(el.strOrNull(), now)
        aired?.let { JsonPrimitive(it) } ?: JsonNull
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchingLatestCompleted(input: JsonObject): JsonElement {
    val result = latestCompletedSeriesEpisode(
        content = input["content"]!!.jsonObject.decodeContentRef(),
        progressRecords = input.decodeProgressRecords("progressRecords"),
        watchedRecords = input.decodeWatchedRecords("watchedRecords"),
        preferFurthestEpisode = input["preferFurthestEpisode"]?.boolValue() ?: true,
    )
    val out = result?.let { episode ->
        JsonObject(
            mapOf(
                "seasonNumber" to JsonPrimitive(episode.seasonNumber),
                "episodeNumber" to JsonPrimitive(episode.episodeNumber),
                "markedAtEpochMs" to JsonPrimitive(episode.markedAtEpochMs),
            )
        )
    } ?: JsonNull
    return JsonObject(mapOf("result" to out))
}

private fun progressRecordSummary(record: WatchingProgressRecord): JsonObject = JsonObject(
    mapOf(
        "videoId" to JsonPrimitive(record.videoId),
        "seasonNumber" to record.seasonNumber.toJson(),
        "episodeNumber" to record.episodeNumber.toJson(),
        "lastUpdatedEpochMs" to JsonPrimitive(record.lastUpdatedEpochMs),
        "lastPositionMs" to JsonPrimitive(record.lastPositionMs),
        "isCompleted" to JsonPrimitive(record.isCompleted),
        "identityKey" to JsonPrimitive(record.identityKey),
    )
)

private fun Int?.toJson(): JsonElement = this?.let { JsonPrimitive(it) } ?: JsonNull

private fun watchingResumeForSeries(input: JsonObject): JsonElement {
    val result = resumeProgressForSeries(
        content = input["content"]!!.jsonObject.decodeContentRef(),
        progressRecords = input.decodeProgressRecords("progressRecords"),
    )
    return JsonObject(mapOf("result" to (result?.let { progressRecordSummary(it) } ?: JsonNull)))
}

private fun watchingContinueWatchingSelection(input: JsonObject): JsonElement {
    val result = continueWatchingProgressEntries(
        progressRecords = input.decodeProgressRecords("progressRecords"),
        limit = input["limit"]?.intOrNullValue() ?: 20,
        preferFurthestEpisode = input["preferFurthestEpisode"]?.boolValue() ?: true,
    )
    return JsonObject(
        mapOf("videoIds" to JsonArray(result.map { JsonPrimitive(it.videoId) }))
    )
}

private fun episodeSummary(episode: WatchingReleasedEpisode): JsonObject = JsonObject(
    mapOf(
        "videoId" to JsonPrimitive(episode.videoId),
        "seasonNumber" to episode.seasonNumber.toJson(),
        "episodeNumber" to episode.episodeNumber.toJson(),
    )
)

private fun watchingNextReleasedAfter(input: JsonObject): JsonElement {
    setFakeNow(input)
    val result = nextReleasedEpisodeAfter(
        content = input["content"]!!.jsonObject.decodeContentRef(),
        episodes = input.decodeEpisodes("episodes"),
        seasonNumber = input.intFieldOrNull("seasonNumber"),
        episodeNumber = input.intFieldOrNull("episodeNumber"),
        todayIsoDate = input["todayIsoDate"]!!.jsonPrimitive.content,
        showUnairedNextUp = input.boolField("showUnairedNextUp"),
    )
    return JsonObject(mapOf("result" to (result?.let { episodeSummary(it) } ?: JsonNull)))
}

private fun actionSummary(action: WatchingSeriesPrimaryAction): JsonObject {
    val kind = when {
        action.isWatchAgain -> {
            check(action.label.startsWith("Watch again")) { "watchAgain label mismatch: ${action.label}" }
            "WatchAgain"
        }
        action.label.startsWith("Resume") -> "Resume"
        action.label.startsWith("Next Up") -> "UpNext"
        action.label.startsWith("Play") -> "Play"
        else -> error("unknown action label: ${action.label}")
    }
    return JsonObject(
        mapOf(
            "kind" to JsonPrimitive(kind),
            "videoId" to JsonPrimitive(action.videoId),
            "seasonNumber" to action.seasonNumber.toJson(),
            "episodeNumber" to action.episodeNumber.toJson(),
            "episodeTitle" to action.episodeTitle.toJson(),
            "episodeThumbnail" to action.episodeThumbnail.toJson(),
            "resumePositionMs" to action.resumePositionMs.toJson(),
            "isWatchAgain" to JsonPrimitive(action.isWatchAgain),
        )
    )
}

private fun watchingDecideAction(input: JsonObject): JsonElement {
    setFakeNow(input)
    val result = decideSeriesPrimaryAction(
        content = input["content"]!!.jsonObject.decodeContentRef(),
        episodes = input.decodeEpisodes("episodes"),
        progressRecords = input.decodeProgressRecords("progressRecords"),
        watchedRecords = input.decodeWatchedRecords("watchedRecords"),
        todayIsoDate = input["todayIsoDate"]!!.jsonPrimitive.content,
        preferFurthestEpisode = input["preferFurthestEpisode"]?.boolValue() ?: true,
        showUnairedNextUp = input.boolField("showUnairedNextUp"),
        defaultVideoId = input["defaultVideoId"].strOrNull(),
        allowRewatch = input.boolField("allowRewatch"),
        rewatchSeasonNumber = input.intFieldOrNull("rewatchSeasonNumber"),
        rewatchEpisodeNumber = input.intFieldOrNull("rewatchEpisodeNumber"),
        rewatchMarkedAtEpochMs = input["rewatchMarkedAtEpochMs"].longOrNullValue() ?: 0L,
    )
    return JsonObject(mapOf("result" to (result?.let { actionSummary(it) } ?: JsonNull)))
}

private fun watchingShouldPreferResume(input: JsonObject): JsonElement {
    val resume = (input["resumeRecord"] as? JsonObject)?.decodeProgressRecord()
    val completed = (input["latestCompleted"] as? JsonObject)?.let { o ->
        WatchingCompletedEpisode(
            seasonNumber = o["seasonNumber"]!!.jsonPrimitive.content.toInt(),
            episodeNumber = o["episodeNumber"]!!.jsonPrimitive.content.toInt(),
            markedAtEpochMs = o.longField("markedAtEpochMs"),
        )
    }
    val result = shouldPreferResume(
        resumeRecord = resume,
        latestCompletedEpisode = completed,
        preferFurthestEpisode = input["preferFurthestEpisode"]?.boolValue() ?: true,
    )
    return JsonObject(mapOf("result" to JsonPrimitive(result)))
}

private fun watchingWatchedKey(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonPrimitive(
            watchedKey(
                content = WatchingContentRef(
                    type = o["type"]!!.jsonPrimitive.content,
                    id = o["id"]!!.jsonPrimitive.content,
                ),
                seasonNumber = o.intFieldOrNull("season"),
                episodeNumber = o.intFieldOrNull("episode"),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchingPlaybackVideoId(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonPrimitive(
            buildPlaybackVideoId(
                content = WatchingContentRef(
                    type = o["contentType"]?.strOrNull() ?: "series",
                    id = o["contentId"]!!.jsonPrimitive.content,
                ),
                seasonNumber = o.intFieldOrNull("season"),
                episodeNumber = o.intFieldOrNull("episode"),
                fallbackVideoId = o["fallback"].strOrNull(),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

// ---------- phase 3: progress ----------

private fun entrySummary(entry: WatchProgressEntry): JsonObject = JsonObject(
    mapOf(
        "videoId" to JsonPrimitive(entry.videoId),
        "progressKey" to JsonPrimitive(entry.resolvedProgressKey()),
        "isCompleted" to JsonPrimitive(entry.isCompleted),
        "lastPositionMs" to JsonPrimitive(entry.lastPositionMs),
        "progressPercent" to entry.progressPercent.toJson(),
    )
)

private fun Float?.toJson(): JsonElement = this?.let { JsonPrimitive(it) } ?: JsonNull

private fun progressIdentityKeys(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        val entry = WatchProgressEntry(
            contentType = o["contentType"]?.strOrNull() ?: "series",
            parentMetaId = o["parentMetaId"]!!.jsonPrimitive.content,
            parentMetaType = o["parentMetaType"]?.strOrNull() ?: "series",
            videoId = o["videoId"]?.strOrNull() ?: "v",
            title = o["title"]?.strOrNull() ?: "t",
            seasonNumber = o.intFieldOrNull("season"),
            episodeNumber = o.intFieldOrNull("episode"),
            lastPositionMs = 0L,
            durationMs = 0L,
            lastUpdatedEpochMs = 0L,
            progressKey = o["progressKey"].strOrNull(),
        )
        JsonPrimitive(entry.resolvedProgressKey())
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun progressNewestByKey(input: JsonObject): JsonElement {
    val entries = input.decodeEntries("entries").newestByProgressKey().values
    return JsonObject(
        mapOf(
            "progressKeys" to JsonArray(entries.map { JsonPrimitive(it.resolvedProgressKey()) }),
            "videoIds" to JsonArray(entries.map { JsonPrimitive(it.videoId) }),
        )
    )
}

private fun progressFresher(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonPrimitive(o["a"]!!.jsonObject.decodeEntry().isFresherThan(o["b"]!!.jsonObject.decodeEntry()))
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun progressResumeEntry(input: JsonObject): JsonElement {
    val result = input.decodeEntries("entries").resumeEntryForSeries(
        metaId = input["metaId"]!!.jsonPrimitive.content,
    )
    return JsonObject(mapOf("result" to (result?.let { entrySummary(it) } ?: JsonNull)))
}

private fun progressContinueWatching(input: JsonObject): JsonElement {
    val result = input.decodeEntries("entries").continueWatchingEntries(
        limit = input["limit"]?.intOrNullValue() ?: 20,
    )
    return JsonObject(
        mapOf("videoIds" to JsonArray(result.map { JsonPrimitive(it.videoId) }))
    )
}

private fun progressSnapshotReplace(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonPrimitive(
            shouldReplaceProgressSnapshotEntry(
                existing = o["existing"]!!.jsonObject.decodeEntry(),
                candidate = o["candidate"]!!.jsonObject.decodeEntry(),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun progressNormalizeCompletion(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val normalized = el.jsonObject.decodeEntry().normalizedCompletion()
        JsonObject(
            mapOf(
                "isCompleted" to JsonPrimitive(normalized.isCompleted),
                "lastPositionMs" to JsonPrimitive(normalized.lastPositionMs),
                "progressPercent" to normalized.progressPercent.toJson(),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun progressResumePosition(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonPrimitive(
            o["entry"]!!.jsonObject.decodeEntry().resolveResumePosition(o.longField("actualDurationMs"))
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun progressResolveForVideo(input: JsonObject): JsonElement {
    val result = input.decodeEntries("entries").resolveProgressForVideo(
        videoId = input["videoId"]!!.jsonPrimitive.content,
        parentMetaId = input["parentMetaId"].strOrNull(),
        seasonNumber = input.intFieldOrNull("seasonNumber"),
        episodeNumber = input.intFieldOrNull("episodeNumber"),
    )
    return JsonObject(mapOf("result" to (result?.let { entrySummary(it) } ?: JsonNull)))
}

private fun progressIdentityUpsert(input: JsonObject): JsonElement {
    val result = input.decodeEntries("entries").resolveIdentityForUpsert(
        candidate = input["candidate"]!!.jsonObject.decodeEntry(),
    )
    return JsonObject(mapOf("result" to entrySummary(result)))
}

private fun progressReconcileKeys(input: JsonObject): JsonElement {
    val serverRecords = input["serverRecords"]?.jsonArray.orEmpty().map { el ->
        val o = el.jsonObject
        ProgressSyncRecord(
            contentId = o["contentId"]!!.jsonPrimitive.content,
            contentType = o["contentType"]!!.jsonPrimitive.content,
            videoId = o["videoId"]!!.jsonPrimitive.content,
            season = o.intFieldOrNull("season"),
            episode = o.intFieldOrNull("episode"),
            position = o["position"].longOrNullValue() ?: 0L,
            duration = o["duration"].longOrNullValue() ?: 0L,
            lastWatched = o["lastWatched"].longOrNullValue() ?: 0L,
            progressKey = o["progressKey"].strOrNull() ?: "",
        )
    }
    val reconciliation = reconcileLocalProgressKeysWithSnapshot(
        serverEntries = serverRecords,
        localEntries = input.decodeEntries("localEntries"),
    )
    val migrated = JsonObject(
        reconciliation.migratedKeys.entries.associate { (from, to) -> from to JsonPrimitive(to) }
    )
    return JsonObject(
        mapOf(
            "entries" to JsonArray(reconciliation.entries.map { entrySummary(it) }),
            "migratedKeys" to migrated,
        )
    )
}

private fun progressSeedGuards(input: JsonObject): JsonElement {
    val entries = input.decodeEntries("entries")
    return JsonObject(
        mapOf(
            "inProgress" to JsonArray(
                entries.map { JsonPrimitive(it.shouldTreatAsInProgressForContinueWatching()) }
            ),
            "completedSeed" to JsonArray(
                entries.map { JsonPrimitive(it.shouldUseAsCompletedSeedForContinueWatching()) }
            ),
            "malformed" to JsonArray(
                input["malformedCases"]?.jsonArray.orEmpty().map { el ->
                    JsonPrimitive(isMalformedNextUpSeedContentId(el.strOrNull()))
                }
            ),
        )
    )
}

private fun progressDecodeMigration(input: JsonObject): JsonElement {
    val payload = input["payload"]!!.jsonPrimitive.content
    val decoded = WatchProgressCodec.decodePayload(payload)
    return JsonObject(
        mapOf(
            "entries" to JsonArray(decoded.entries.map { entrySummary(it) }),
            "dirtyProgressKeys" to JsonArray(
                decoded.dirtyProgressKeys.sorted().map { JsonPrimitive(it) }
            ),
        )
    )
}

private fun progressStoreComplete(input: JsonObject): JsonElement {
    val stored = mutableListOf<JsonElement>()
    val completed = mutableListOf<JsonElement>()
    input["cases"]!!.jsonArray.forEach { el ->
        val o = el.jsonObject
        val position = o.longField("positionMs")
        val duration = o.longField("durationMs")
        val ended = o.boolField("isEnded")
        val fraction = o["completionFraction"].doubleOrNullValue()
        stored += JsonPrimitive(shouldStoreWatchProgress(positionMs = position, durationMs = duration))
        completed += JsonPrimitive(
            isWatchProgressComplete(
                positionMs = position,
                durationMs = duration,
                isEnded = ended,
                completionFraction = fraction,
            )
        )
    }
    return JsonObject(
        mapOf(
            "stored" to JsonArray(stored),
            "completed" to JsonArray(completed),
        )
    )
}

// ---------- phase 3: watched ----------

private fun watchedAliasesKeys(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonArray(
            watchedItemKeys(
                type = o["type"]!!.jsonPrimitive.content,
                id = o["id"]!!.jsonPrimitive.content,
                season = o.intFieldOrNull("season"),
                episode = o.intFieldOrNull("episode"),
            ).map { JsonPrimitive(it) }
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchedCompactTimestamp(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        JsonPrimitive(normalizeWatchedMarkedAtEpochMs(el.jsonPrimitive.content.toLong()))
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchedProviderCompaction(input: JsonObject): JsonElement {
    val items = input["items"]!!.jsonArray.map { it.jsonObject.decodeWatchedItem() }
    val groups = compactProviderWatchedItems(items)
    val expanded = expandProviderWatchedItems(groups)
    return JsonObject(
        mapOf(
            "groups" to JsonArray(groups.map { phase3Json.encodeToJsonElement<StoredWatchedItemGroup>(it) }),
            "expanded" to JsonArray(expanded.map { phase3Json.encodeToJsonElement<WatchedItem>(it) }),
        )
    )
}

private fun watchedExtraKeyCompaction(input: JsonObject): JsonElement {
    val keys = input["keys"]!!.jsonArray.map { it.jsonPrimitive.content }
    val groups = compactExtraWatchedKeys(keys)
    // Set semantics; sort for a deterministic fixture encoding.
    val expanded = expandExtraWatchedKeys(groups).sorted()
    return JsonObject(
        mapOf(
            "groups" to JsonArray(groups.map { phase3Json.encodeToJsonElement<StoredWatchedAliasGroup>(it) }),
            "expanded" to JsonArray(expanded.map { JsonPrimitive(it) }),
        )
    )
}

private fun watchedMergeSnapshot(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        val merged = mergeWatchedSnapshot(
            serverItems = o["serverItems"]!!.jsonArray.map { it.jsonObject.decodeWatchedItem() },
            localItems = o["localItems"]!!.jsonArray.map { it.jsonObject.decodeWatchedItem() },
            dirtyKeys = o["dirtyKeys"]?.jsonArray.orEmpty().map { it.jsonPrimitive.content }.toSet(),
            acknowledgeDirtyByPresence = o["acknowledgeDirtyByPresence"]?.jsonPrimitive?.booleanOrNull ?: false,
        )
        JsonObject(
            mapOf(
                "name" to JsonPrimitive(o["name"]!!.jsonPrimitive.content),
                "items" to JsonObject(
                    merged.items.toSortedMap().mapValues { (_, item) ->
                        phase3Json.encodeToJsonElement<WatchedItem>(item)
                    }
                ),
                // Set semantics; sort for a deterministic fixture encoding.
                "dirtyKeys" to JsonArray(merged.dirtyKeys.sorted().map { JsonPrimitive(it) }),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun watchedMergeAcknowledge(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        val currentItems = o["currentItems"]!!.jsonArray
            .map { it.jsonObject.decodeWatchedItem() }
            .associateBy { watchedItemKey(it.type, it.id, it.season, it.episode) }
        val remaining = acknowledgeSuccessfulWatchedPush(
            currentItems = currentItems,
            dirtyKeys = o["dirtyKeys"]!!.jsonArray.map { it.jsonPrimitive.content }.toSet(),
            pushedItems = o["pushedItems"]!!.jsonArray.map { it.jsonObject.decodeWatchedItem() },
        )
        JsonObject(
            mapOf(
                "name" to JsonPrimitive(o["name"]!!.jsonPrimitive.content),
                // Set semantics; sort for a deterministic fixture encoding.
                "dirtyKeys" to JsonArray(remaining.sorted().map { JsonPrimitive(it) }),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

// ---------- phase 3: library ----------

private fun libraryItemKeyCases(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        JsonPrimitive(
            libraryItemKey(
                id = o["id"]!!.jsonPrimitive.content,
                type = o["type"]!!.jsonPrimitive.content,
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun decodeFullyWatchedKeys(input: JsonObject): Set<String> =
    input["fullyWatchedSeriesKeys"]?.jsonArray.orEmpty()
        .map { it.jsonPrimitive.content }
        .toSet()

private fun libraryStatusChanges(input: JsonObject): JsonElement {
    val changes = LibraryStatusRules.changes(
        items = input.decodeLibraryItems("items"),
        progress = input.decodeEntries("progress"),
        watched = input["watched"]?.jsonArray.orEmpty().map { it.jsonObject.decodeWatchedItem() },
        fullyWatchedSeriesKeys = decodeFullyWatchedKeys(input),
    )
    val changeArrays = changes.map { change ->
        JsonObject(
            mapOf(
                "contentId" to JsonPrimitive(change.contentId),
                "contentType" to JsonPrimitive(change.contentType),
                "status" to JsonPrimitive(change.status.name),
                "statusUpdatedAt" to JsonPrimitive(change.statusUpdatedAt),
            )
        )
    }
    return JsonObject(mapOf("changes" to JsonArray(changeArrays)))
}

private fun libraryInitialStatus(input: JsonObject): JsonElement {
    val status = LibraryStatusRules.initialStatus(
        item = input["item"]!!.jsonObject.decodeLibraryItem(),
        progress = input.decodeEntries("progress"),
        watched = input["watched"]?.jsonArray.orEmpty().map { it.jsonObject.decodeWatchedItem() },
        fullyWatchedSeriesKeys = decodeFullyWatchedKeys(input),
    )
    return JsonObject(mapOf("status" to JsonPrimitive(status.name)))
}

private fun librarySnapshotReconcile(input: JsonObject): JsonElement {
    val localItemsByKey = (input["localItemsByKey"] as? JsonObject)?.entries.orEmpty()
        .associate { (key, value) -> key to value.jsonObject.decodeLibraryItem() }
    val result = reconcileLibrarySnapshot(
        serverItems = input.decodeLibraryItems("serverItems"),
        localItemsByKey = localItemsByKey,
        pendingUpsertKeysByKey = input.decodeKeyMap("pendingUpsertKeys"),
        pendingDeleteKeysByKey = input.decodeKeyMap("pendingDeleteKeys"),
    )
    return JsonObject(
        mapOf(
            "items" to JsonArray(
                result.itemsByKey.entries.sortedBy { it.key }.map { it.value.statusSummary() }
            ),
            "pendingUpsertKeys" to JsonArray(
                result.pendingUpsertKeysByKey.keys.sorted().map { JsonPrimitive(it) }
            ),
            "pendingDeleteKeys" to JsonArray(
                result.pendingDeleteKeysByKey.keys.sorted().map { JsonPrimitive(it) }
            ),
            "preservedLocalItems" to JsonPrimitive(result.preservedLocalItems),
        )
    )
}

private fun libraryDeltaReconcile(input: JsonObject): JsonElement {
    val currentItemsByKey = (input["currentItemsByKey"] as? JsonObject)?.entries.orEmpty()
        .associate { (key, value) -> key to value.jsonObject.decodeLibraryItem() }
    val events = input["events"]?.jsonArray.orEmpty().map { el ->
        val o = el.jsonObject
        LibraryDeltaEvent(
            eventId = o.longField("eventId"),
            operation = o["operation"]!!.jsonPrimitive.content,
            item = o["item"]!!.jsonObject.decodeLibraryItem(),
        )
    }
    val result = reconcileLibraryDelta(
        events = events,
        currentItemsByKey = currentItemsByKey,
        pendingUpsertKeysByKey = input.decodeKeyMap("pendingUpsertKeys"),
        pendingDeleteKeysByKey = input.decodeKeyMap("pendingDeleteKeys"),
        currentCursorEventId = input.longField("cursorEventId"),
    )
    return JsonObject(
        mapOf(
            "items" to JsonArray(
                result.itemsByKey.entries.sortedBy { it.key }.map { it.value.statusSummary() }
            ),
            "changed" to JsonPrimitive(result.changed),
            "cursorEventId" to JsonPrimitive(result.cursorEventId),
        )
    )
}

private fun librarySortOptions(input: JsonObject): JsonElement {
    val sourceMode = LibrarySourceMode.valueOf(input["sourceMode"]!!.jsonPrimitive.content)
    val effective = LibrarySortOption.entries.associate { option ->
        option.name to JsonPrimitive(effectiveLibrarySortOption(option, sourceMode).name)
    }
    return JsonObject(
        mapOf(
            "available" to JsonArray(
                availableLibrarySortOptions(sourceMode).map { JsonPrimitive(it.name) }
            ),
            "effective" to JsonObject(effective),
        )
    )
}

private fun librarySortItems(input: JsonObject): JsonElement {
    val providerOrder = (input["providerOrder"] as? JsonObject)?.entries?.associate { (key, value) ->
        key to value.jsonPrimitive.content.toInt()
    }
    val result = sortLibraryItems(
        items = input.decodeLibraryItems("items"),
        selected = LibrarySortOption.valueOf(input["selected"]!!.jsonPrimitive.content),
        sourceMode = LibrarySourceMode.valueOf(input["sourceMode"]!!.jsonPrimitive.content),
        listKey = input["listKey"].strOrNull(),
        providerOrder = providerOrder,
    )
    return JsonObject(mapOf("ids" to JsonArray(result.map { JsonPrimitive(it.id) })))
}

private fun libraryDisplayCodec(input: JsonObject): JsonElement {
    val results = input["cases"]!!.jsonArray.map { el ->
        val o = el.jsonObject
        val state = LibraryDisplaySettingsUiState(
            layoutMode = LibraryLayoutMode.valueOf(o["layoutMode"]!!.jsonPrimitive.content),
            sortOption = LibrarySortOption.valueOf(o["sortOption"]!!.jsonPrimitive.content),
            selectedSectionKey = o["selectedSectionKey"].strOrNull(),
            selectedType = o["selectedType"].strOrNull(),
        )
        val encodedText = encodeLibraryDisplaySettings(state)
        val decoded = decodeLibraryDisplaySettings(encodedText)
        JsonObject(
            mapOf(
                "encoded" to Json.parseToJsonElement(encodedText),
                "layoutMode" to JsonPrimitive(decoded.layoutMode.name),
                "sortOption" to JsonPrimitive(decoded.sortOption.name),
                "selectedSectionKey" to decoded.selectedSectionKey.toJson(),
                "selectedType" to decoded.selectedType.toJson(),
            )
        )
    }
    return JsonObject(mapOf("results" to JsonArray(results)))
}

private fun libraryVerticalProjection(input: JsonObject): JsonElement {
    val sections = input["sections"]?.jsonArray.orEmpty().map { el ->
        val o = el.jsonObject
        LibrarySection(
            type = o["type"]!!.jsonPrimitive.content,
            displayTitle = o["displayTitle"]!!.jsonPrimitive.content,
            items = o.decodeLibraryItems("items"),
        )
    }
    val providerOrders = (input["providerOrders"] as? JsonObject)?.entries.orEmpty().associate { (sectionType, value) ->
        sectionType to value.jsonObject.entries.associate { (key, rank) ->
            key to rank.jsonPrimitive.content.toInt()
        }
    }
    val watchedIds = input["watchedIds"]?.jsonArray.orEmpty().map { it.jsonPrimitive.content }.toSet()
    val result = buildLibraryVerticalProjection(
        sections = sections,
        sourceMode = LibrarySourceMode.valueOf(input["sourceMode"]!!.jsonPrimitive.content),
        selectedSectionKey = input["selectedSectionKey"].strOrNull(),
        selectedType = input["selectedType"].strOrNull(),
        sortOption = LibrarySortOption.valueOf(input["sortOption"]!!.jsonPrimitive.content),
        providerOrders = providerOrders,
        selectedGenre = input["selectedGenre"].strOrNull(),
        selectedYear = input["selectedYear"].strOrNull(),
        watchedFilter = LibraryWatchedFilter.valueOf(
            input["watchedFilter"]?.strOrNull() ?: "ALL"
        ),
        isWatched = { item -> item.id in watchedIds },
    )
    return JsonObject(
        mapOf(
            "availableSectionTypes" to JsonArray(
                result.availableSections.map { JsonPrimitive(it.type) }
            ),
            "selectedSectionKey" to result.selectedSectionKey.toJson(),
            "availableTypes" to JsonArray(result.availableTypes.map { JsonPrimitive(it) }),
            "selectedType" to result.selectedType.toJson(),
            "entryIds" to JsonArray(result.entries.map { JsonPrimitive(it.item.id) }),
            "typeCounts" to JsonObject(
                result.typeCounts.entries.associate { (key, count) -> key to JsonPrimitive(count) }
            ),
            "allTypesCount" to JsonPrimitive(result.allTypesCount),
            "availableGenres" to JsonArray(
                result.availableGenres.map { option ->
                    JsonObject(
                        mapOf(
                            "key" to JsonPrimitive(option.key),
                            "count" to JsonPrimitive(option.count),
                        )
                    )
                }
            ),
            "selectedGenre" to result.selectedGenre.toJson(),
            "availableYears" to JsonArray(
                result.availableYears.map { option ->
                    JsonObject(
                        mapOf(
                            "key" to JsonPrimitive(option.key),
                            "count" to JsonPrimitive(option.count),
                        )
                    )
                }
            ),
            "selectedYear" to result.selectedYear.toJson(),
        )
    )
}


// ---------- tmdb: metadata mapping core (Phase 4 step 4) ----------
//
// Fixture input: { settings, apiKey, moreLikeThisSource?, responses:
// { exactUrl: bodyString }, call/meta... }. The Kotlin service runs
// verbatim over ParityHttp canned responses; expected.requestedUrls
// is the recorded request multiset SORTED, because the Kotlin
// fetchers run concurrently (order is not deterministic) — the Rust
// sequential port must request the same multiset.
// Encoders below mirror the Rust serde output shapes of the
// ruvio-models types (skip-if-none/empty fields omitted; Rust-only
// legacy fields never emitted). Fixture cases use distinct TMDB ids
// per case because the Kotlin object caches persist across cases in
// one harness run (Rust step-4 port is cacheless — see design §4.5).

private fun tmdbSetup(input: JsonObject): TmdbSettings {
    val responses = (input["responses"] as? JsonObject)?.entries.orEmpty()
        .associate { (url, body) -> url to body.jsonPrimitive.content }
    ParityHttp.responses = responses
    ParityHttp.requestedUrls.clear()
    val s = input["settings"] as? JsonObject
    fun b(name: String, def: Boolean) = s?.boolFieldOrNull(name) ?: def
    val settings = TmdbSettings(
        enabled = b("enabled", false),
        apiKey = input["apiKey"]?.strOrNull() ?: "",
        language = s?.strFieldOrNull("language") ?: "en",
        useTrailers = b("useTrailers", true),
        useArtwork = b("useArtwork", true),
        useBasicInfo = b("useBasicInfo", true),
        useDetails = b("useDetails", true),
        useCredits = b("useCredits", true),
        useProductions = b("useProductions", true),
        useNetworks = b("useNetworks", true),
        useEpisodes = b("useEpisodes", true),
        useSeasonPosters = b("useSeasonPosters", true),
        useMoreLikeThis = b("useMoreLikeThis", true),
        useCollections = b("useCollections", true),
    )
    TmdbSettingsRepository.stubSnapshot = settings
    TmdbSettingsRepository.stubApiKey = input["apiKey"]?.strOrNull() ?: ""
    val pref = input["moreLikeThisSource"]?.strOrNull()
        ?.let { runCatching { MoreLikeThisSourcePreference.valueOf(it) }.getOrNull() }
        ?: MoreLikeThisSourcePreference.TRAKT
    TrackingSettingsRepository.uiState.value = TrackingSettingsUiState(pref)
    return settings
}

private fun tmdbExpected(result: JsonElement): JsonElement = JsonObject(
    mapOf(
        "result" to result,
        "requestedUrls" to JsonArray(ParityHttp.requestedUrls.sorted().map { JsonPrimitive(it) }),
    )
)

private fun JsonObject.strFieldOrNull(name: String): String? =
    (this[name] as? JsonPrimitive)?.takeIf { it.isString }?.content

private fun JsonObject.boolFieldOrNull(name: String): Boolean? =
    (this[name] as? JsonPrimitive)?.booleanOrNull

private fun JsonObject.tmdbIntFieldOrNull(name: String): Int? =
    (this[name] as? JsonPrimitive)?.takeIf { !it.isString }?.content?.toIntOrNull()

private fun JsonObject.doubleFieldOrNull(name: String): Double? =
    (this[name] as? JsonPrimitive)?.takeIf { !it.isString }?.content?.toDoubleOrNull()

private fun JsonObject.strListField(name: String): List<String> =
    (this[name] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content }
        ?: emptyList()

private fun jm(vararg pairs: Pair<String, JsonElement?>): JsonObject =
    JsonObject(pairs.filter { it.second != null }.associate { it.first to it.second!! })

private fun String?.jstr(): JsonElement? = this?.let { JsonPrimitive(it) }
private fun Int?.jint(): JsonElement? = this?.let { JsonPrimitive(it) }
private fun Double?.jdbl(): JsonElement? = this?.let { JsonPrimitive(it) }
private fun Boolean?.jbool(): JsonElement? = this?.let { JsonPrimitive(it) }

private fun <T> List<T>.jarrOrNull(map: (T) -> JsonElement): JsonElement? =
    if (isEmpty()) null else JsonArray(map { map(it) })

private fun metaPreviewJson(p: MetaPreview): JsonObject = jm(
    "id" to JsonPrimitive(p.id),
    "type" to JsonPrimitive(p.type),
    "name" to JsonPrimitive(p.name),
    "poster" to p.poster.jstr(),
    "banner" to p.banner.jstr(),
    "logo" to p.logo.jstr(),
    // Rust MetaPreview serializes this field as poster_shape
    // (no serde rename in ruvio-models); mirror the Rust key.
    "poster_shape" to p.posterShape.name.jstr(),
    "description" to p.description.jstr(),
    "releaseInfo" to p.releaseInfo.jstr(),
    "rawReleaseDate" to p.rawReleaseDate.jstr(),
    "popularity" to p.popularity.jdbl(),
    "voteCount" to p.voteCount.jint(),
    "imdbRating" to p.imdbRating.jstr(),
    "genres" to p.genres.jarrOrNull { JsonPrimitive(it) },
    "rawPosterUrl" to p.rawPosterUrl.jstr(),
    "landscapePoster" to p.landscapePoster.jstr(),
    "rawLandscapePosterUrl" to p.rawLandscapePosterUrl.jstr(),
    "runtime" to p.runtime.jstr(),
    "status" to p.status.jstr(),
    "ageRating" to p.ageRating.jstr(),
    "language" to p.language.jstr(),
    "externalRatings" to p.externalRatings.jarrOrNull {
        jm(
            "source" to JsonPrimitive(it.source),
            "value" to JsonPrimitive(it.value),
            "is_certified" to JsonPrimitive(it.isCertified),
        )
    },
)

private fun metaPersonJson(p: MetaPerson): JsonObject = jm(
    "name" to JsonPrimitive(p.name),
    "role" to p.role.jstr(),
    "photo" to p.photo.jstr(),
    "tmdbId" to p.tmdbId.jint(),
)

private fun metaCompanyJson(c: MetaCompany): JsonObject = jm(
    // Rust MetaCompany carries a legacy required `id` the Kotlin
    // model lacks; the Rust port leaves it empty.
    "id" to JsonPrimitive(""),
    "name" to JsonPrimitive(c.name),
    "logo" to c.logo.jstr(),
    "tmdbId" to c.tmdbId.jint(),
)

private fun metaTrailerJson(t: MetaTrailer): JsonObject = jm(
    "id" to JsonPrimitive(t.id),
    "key" to JsonPrimitive(t.key),
    "name" to JsonPrimitive(t.name),
    "site" to JsonPrimitive(t.site),
    "size" to t.size.jint(),
    "type" to JsonPrimitive(t.type),
    "official" to JsonPrimitive(t.official),
    "publishedAt" to t.publishedAt.jstr(),
    "seasonNumber" to t.seasonNumber.jint(),
    "displayName" to t.displayName.jstr(),
    "iso6391" to t.iso6391.jstr(),
    "thumbnail" to t.thumbnail.jstr(),
    "fromTmdb" to JsonPrimitive(t.fromTmdb),
    "url" to t.url.jstr(),
    "description" to t.description.jstr(),
)

private fun metaVideoJson(v: MetaVideo): JsonObject = jm(
    "id" to JsonPrimitive(v.id),
    // Rust MetaVideo.title is Option<String>; fixtures always carry
    // a non-empty title, so empty means "absent" on both sides.
    "title" to v.title.takeIf { it.isNotEmpty() }?.let { JsonPrimitive(it) },
    "released" to v.released.jstr(),
    "available" to JsonPrimitive(v.available),
    "overview" to v.overview.jstr(),
    "thumbnail" to v.thumbnail.jstr(),
    "seasonPoster" to v.seasonPoster.jstr(),
    "season" to v.season.jint(),
    "episode" to v.episode.jint(),
    "runtime" to v.runtime.jint(),
    "rating" to v.rating.jdbl(),
)

private fun metaDetailsJson(m: MetaDetails): JsonObject = jm(
    "id" to JsonPrimitive(m.id),
    "type" to JsonPrimitive(m.type),
    "name" to JsonPrimitive(m.name),
    "imdbId" to m.imdbId.jstr(),
    "poster" to m.poster.jstr(),
    "background" to m.background.jstr(),
    "logo" to m.logo.jstr(),
    "description" to m.description.jstr(),
    "releaseInfo" to m.releaseInfo.jstr(),
    "lastAirDate" to m.lastAirDate.jstr(),
    "status" to m.status.jstr(),
    "imdbRating" to m.imdbRating.jstr(),
    "ageRating" to m.ageRating.jstr(),
    "runtime" to m.runtime.jstr(),
    "genres" to m.genres.jarrOrNull { JsonPrimitive(it) },
    "director" to m.director.jarrOrNull { JsonPrimitive(it) },
    "writer" to m.writer.jarrOrNull { JsonPrimitive(it) },
    "cast" to m.cast.jarrOrNull { metaPersonJson(it) },
    "productionCompanies" to m.productionCompanies.jarrOrNull { metaCompanyJson(it) },
    "networks" to m.networks.jarrOrNull { metaCompanyJson(it) },
    "country" to m.country.jstr(),
    "awards" to m.awards.jstr(),
    "language" to m.language.jstr(),
    "website" to m.website.jstr(),
    "hasScheduledVideos" to JsonPrimitive(m.hasScheduledVideos),
    "defaultVideoId" to m.defaultVideoId.jstr(),
    "moreLikeThis" to m.moreLikeThis.jarrOrNull { metaPreviewJson(it) },
    "moreLikeThisSource" to m.moreLikeThisSource?.name?.jstr(),
    "collectionName" to m.collectionName.jstr(),
    "collectionItems" to m.collectionItems.jarrOrNull { metaPreviewJson(it) },
    "trailers" to m.trailers.jarrOrNull { metaTrailerJson(it) },
    "seasonPosters" to m.seasonPosters.takeIf { it.isNotEmpty() }?.let { posters ->
        JsonObject(posters.entries.associate { (k, v) -> k.toString() to JsonPrimitive(v) })
    },
    "videos" to m.videos.jarrOrNull { metaVideoJson(it) },
)

private fun personDetailJson(d: PersonDetail): JsonObject = jm(
    "tmdbId" to JsonPrimitive(d.tmdbId),
    "name" to JsonPrimitive(d.name),
    "biography" to d.biography.jstr(),
    "birthday" to d.birthday.jstr(),
    "deathday" to d.deathday.jstr(),
    "placeOfBirth" to d.placeOfBirth.jstr(),
    "profilePhoto" to d.profilePhoto.jstr(),
    "knownFor" to d.knownFor.jstr(),
    "movieCredits" to d.movieCredits.jarrOrNull { metaPreviewJson(it) },
    "tvCredits" to d.tvCredits.jarrOrNull { metaPreviewJson(it) },
)

private fun metaPreviewFromJson(o: JsonObject): MetaPreview = MetaPreview(
    id = o.strFieldOrNull("id") ?: "",
    type = o.strFieldOrNull("type") ?: "",
    name = o.strFieldOrNull("name") ?: "",
    poster = o.strFieldOrNull("poster"),
    banner = o.strFieldOrNull("banner"),
    logo = o.strFieldOrNull("logo"),
    posterShape = (o.strFieldOrNull("poster_shape") ?: o.strFieldOrNull("posterShape"))
        ?.let { runCatching { PosterShape.valueOf(it) }.getOrDefault(PosterShape.Poster) }
        ?: PosterShape.Poster,
    description = o.strFieldOrNull("description"),
    releaseInfo = o.strFieldOrNull("releaseInfo"),
    rawReleaseDate = o.strFieldOrNull("rawReleaseDate"),
    popularity = o.doubleFieldOrNull("popularity"),
    voteCount = o.tmdbIntFieldOrNull("voteCount"),
    imdbRating = o.strFieldOrNull("imdbRating"),
    genres = o.strListField("genres"),
    rawPosterUrl = o.strFieldOrNull("rawPosterUrl"),
    landscapePoster = o.strFieldOrNull("landscapePoster"),
    rawLandscapePosterUrl = o.strFieldOrNull("rawLandscapePosterUrl"),
    runtime = o.strFieldOrNull("runtime"),
    status = o.strFieldOrNull("status"),
    ageRating = o.strFieldOrNull("ageRating"),
    language = o.strFieldOrNull("language"),
)

private fun metaPersonFromJson(o: JsonObject): MetaPerson = MetaPerson(
    name = o.strFieldOrNull("name") ?: "",
    role = o.strFieldOrNull("role"),
    photo = o.strFieldOrNull("photo"),
    tmdbId = o.tmdbIntFieldOrNull("tmdbId"),
)

private fun metaCompanyFromJson(o: JsonObject): MetaCompany = MetaCompany(
    name = o.strFieldOrNull("name") ?: "",
    logo = o.strFieldOrNull("logo"),
    tmdbId = o.tmdbIntFieldOrNull("tmdbId"),
)

private fun metaTrailerFromJson(o: JsonObject): MetaTrailer = MetaTrailer(
    id = o.strFieldOrNull("id") ?: "",
    key = o.strFieldOrNull("key") ?: "",
    name = o.strFieldOrNull("name") ?: "",
    site = o.strFieldOrNull("site") ?: "YouTube",
    size = o.tmdbIntFieldOrNull("size"),
    type = o.strFieldOrNull("type") ?: "Trailer",
    official = o.boolFieldOrNull("official") ?: false,
    publishedAt = o.strFieldOrNull("publishedAt"),
    seasonNumber = o.tmdbIntFieldOrNull("seasonNumber"),
    displayName = o.strFieldOrNull("displayName"),
    iso6391 = o.strFieldOrNull("iso6391"),
    url = o.strFieldOrNull("url"),
    thumbnail = o.strFieldOrNull("thumbnail"),
    fromTmdb = o.boolFieldOrNull("fromTmdb") ?: false,
    description = o.strFieldOrNull("description"),
)

private fun metaVideoFromJson(o: JsonObject): MetaVideo = MetaVideo(
    id = o.strFieldOrNull("id") ?: "",
    title = o.strFieldOrNull("title") ?: "",
    released = o.strFieldOrNull("released"),
    available = o.boolFieldOrNull("available") ?: true,
    overview = o.strFieldOrNull("overview"),
    thumbnail = o.strFieldOrNull("thumbnail"),
    seasonPoster = o.strFieldOrNull("seasonPoster"),
    season = o.tmdbIntFieldOrNull("season"),
    episode = o.tmdbIntFieldOrNull("episode"),
    runtime = o.tmdbIntFieldOrNull("runtime"),
    rating = o.doubleFieldOrNull("rating"),
)

private fun metaDetailsFromJson(o: JsonObject): MetaDetails = MetaDetails(
    id = o.strFieldOrNull("id") ?: "",
    type = o.strFieldOrNull("type") ?: "",
    name = o.strFieldOrNull("name") ?: "",
    imdbId = o.strFieldOrNull("imdbId"),
    poster = o.strFieldOrNull("poster"),
    background = o.strFieldOrNull("background"),
    logo = o.strFieldOrNull("logo"),
    description = o.strFieldOrNull("description"),
    releaseInfo = o.strFieldOrNull("releaseInfo"),
    lastAirDate = o.strFieldOrNull("lastAirDate"),
    status = o.strFieldOrNull("status"),
    imdbRating = o.strFieldOrNull("imdbRating"),
    ageRating = o.strFieldOrNull("ageRating"),
    runtime = o.strFieldOrNull("runtime"),
    genres = o.strListField("genres"),
    director = o.strListField("director"),
    writer = o.strListField("writer"),
    cast = (o["cast"] as? JsonArray)?.map { metaPersonFromJson(it.jsonObject) } ?: emptyList(),
    productionCompanies = (o["productionCompanies"] as? JsonArray)
        ?.map { metaCompanyFromJson(it.jsonObject) } ?: emptyList(),
    networks = (o["networks"] as? JsonArray)?.map { metaCompanyFromJson(it.jsonObject) } ?: emptyList(),
    country = o.strFieldOrNull("country"),
    awards = o.strFieldOrNull("awards"),
    language = o.strFieldOrNull("language"),
    website = o.strFieldOrNull("website"),
    hasScheduledVideos = o.boolFieldOrNull("hasScheduledVideos") ?: false,
    defaultVideoId = o.strFieldOrNull("defaultVideoId"),
    moreLikeThis = (o["moreLikeThis"] as? JsonArray)?.map { metaPreviewFromJson(it.jsonObject) } ?: emptyList(),
    moreLikeThisSource = o.strFieldOrNull("moreLikeThisSource")
        ?.let { runCatching { MoreLikeThisSource.valueOf(it) }.getOrNull() },
    collectionName = o.strFieldOrNull("collectionName"),
    collectionItems = (o["collectionItems"] as? JsonArray)?.map { metaPreviewFromJson(it.jsonObject) } ?: emptyList(),
    trailers = (o["trailers"] as? JsonArray)?.map { metaTrailerFromJson(it.jsonObject) } ?: emptyList(),
    seasonPosters = (o["seasonPosters"] as? JsonObject)?.entries.orEmpty()
        .mapNotNull { (k, v) -> k.toIntOrNull()?.let { it to v.jsonPrimitive.content } }
        .toMap(),
    videos = (o["videos"] as? JsonArray)?.map { metaVideoFromJson(it.jsonObject) } ?: emptyList(),
)

private fun tmdbStandalone(input: JsonObject): JsonElement {
    val settings = tmdbSetup(input)
    val call = input["call"]!!.jsonObject
    val result = runBlocking {
        TmdbMetadataService.fetchStandaloneMeta(
            type = call.strFieldOrNull("type") ?: "",
            id = call.strFieldOrNull("id") ?: "",
            settings = settings,
        )
    }
    return tmdbExpected(result?.let { metaDetailsJson(it) } ?: JsonNull)
}

private fun tmdbEnrich(input: JsonObject): JsonElement {
    val settings = tmdbSetup(input)
    val meta = metaDetailsFromJson(input["meta"]!!.jsonObject)
    val fallback = input["fallbackItemId"]?.strOrNull() ?: ""
    val result = runBlocking {
        TmdbMetadataService.enrichMeta(meta, fallback, settings)
    }
    return tmdbExpected(metaDetailsJson(result))
}

private fun tmdbPerson(input: JsonObject): JsonElement {
    tmdbSetup(input)
    val call = input["call"]!!.jsonObject
    val personId = call.tmdbIntFieldOrNull("personId") ?: error("person fixture needs personId")
    val preferCrewRaw = call["preferCrewCredits"]
    val preferCrew = when {
        preferCrewRaw == null || preferCrewRaw is JsonNull -> null
        else -> (preferCrewRaw as? JsonPrimitive)?.booleanOrNull
    }
    val result = runBlocking { TmdbMetadataService.fetchPersonDetail(personId, preferCrew) }
    return tmdbExpected(result?.let { personDetailJson(it) } ?: JsonNull)
}

private fun tmdbBackdrop(input: JsonObject): JsonElement {
    tmdbSetup(input)
    val call = input["call"]!!.jsonObject
    val result = runBlocking {
        TmdbMetadataService.fetchLocalizedBackdrop(
            id = call.strFieldOrNull("id") ?: "",
            type = call.strFieldOrNull("type") ?: "",
            language = call.strFieldOrNull("language") ?: "en",
        )
    }
    return tmdbExpected(result?.let { JsonPrimitive(it) } ?: JsonNull)
}

private fun tmdbEntityBrowse(input: JsonObject): JsonElement {
    tmdbSetup(input)
    val call = input["call"]!!.jsonObject
    val kind = TmdbEntityKind.fromRouteValue(call.strFieldOrNull("entityKind") ?: "")
    val result = runBlocking {
        TmdbMetadataService.fetchEntityBrowse(
            entityKind = kind,
            entityId = call.tmdbIntFieldOrNull("entityId") ?: error("entity-browse fixture needs entityId"),
            sourceType = call.strFieldOrNull("sourceType") ?: "",
            fallbackName = call.strFieldOrNull("fallbackName"),
        )
    }
    val encoded = result?.let { data ->
        jm(
            "header" to jm(
                "id" to JsonPrimitive(data.header.id),
                "kind" to JsonPrimitive(data.header.kind.routeValue),
                "name" to JsonPrimitive(data.header.name),
                "logo" to data.header.logo.jstr(),
                "originCountry" to data.header.originCountry.jstr(),
                "secondaryLabel" to data.header.secondaryLabel.jstr(),
                "description" to data.header.description.jstr(),
            ),
            "rails" to JsonArray(data.rails.map { rail ->
                jm(
                    "mediaType" to JsonPrimitive(rail.mediaType.value),
                    "railType" to JsonPrimitive(rail.railType.value),
                    "items" to JsonArray(rail.items.map { metaPreviewJson(it) }),
                    "currentPage" to JsonPrimitive(rail.currentPage),
                    "hasMore" to JsonPrimitive(rail.hasMore),
                    "isLoading" to JsonPrimitive(rail.isLoading),
                )
            }),
        )
    } ?: JsonNull
    return tmdbExpected(encoded)
}

private fun tmdbEntityRailPage(input: JsonObject): JsonElement {
    tmdbSetup(input)
    val call = input["call"]!!.jsonObject
    val kind = TmdbEntityKind.fromRouteValue(call.strFieldOrNull("entityKind") ?: "")
    val mediaType = when (call.strFieldOrNull("mediaType")) {
        "tv" -> TmdbEntityMediaType.TV
        else -> TmdbEntityMediaType.MOVIE
    }
    val railType = when (call.strFieldOrNull("railType")) {
        "top_rated" -> TmdbEntityRailType.TOP_RATED
        "recent" -> TmdbEntityRailType.RECENT
        else -> TmdbEntityRailType.POPULAR
    }
    val result = runBlocking {
        TmdbMetadataService.fetchEntityRailPage(
            entityKind = kind,
            entityId = call.tmdbIntFieldOrNull("entityId") ?: error("entity-rail fixture needs entityId"),
            mediaType = mediaType,
            railType = railType,
            language = call.strFieldOrNull("language") ?: "en",
            page = call.tmdbIntFieldOrNull("page") ?: 1,
        )
    }
    val encoded = jm(
        "items" to JsonArray(result.items.map { metaPreviewJson(it) }),
        "hasMore" to JsonPrimitive(result.hasMore),
    )
    return tmdbExpected(encoded)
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
