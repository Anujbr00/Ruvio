# Parity fixtures (Ruvio build plan v3)

Single-file fixtures: `parity/fixtures/<module>/<case>.json` holds both
`input` and `expected`. Expected output is captured by running the
**verbatim Kotlin implementations** under a standalone kotlinc in CI
(`.github/workflows/parity.yml`, same machinery as `probe/`), then
frozen. JSON is canonical (object keys sorted recursively). The same
files are read by `cargo test`
(`crates/ruvio-subtitles/tests/parity.rs`,
`crates/ruvio-addons/tests/parity.rs`) and by the Kotlin harness.

## Running / regenerating

- Verify (every push/PR): compiles the staged Kotlin sources, checks
  their SHA-256 against `parity/SOURCES.sha256`, regenerates into a
  temp tree and diffs against the committed fixtures. Any drift fails.
- Regenerate: dispatch the `parity-capture` workflow with
  `regenerate=true`; the bot commits fresh fixtures + hashes.
- Bootstrap state: fixtures with `"expected": null` are skipped by the
  Rust tests until the first capture lands.

## Modules and entry mapping

| Fixture | Kotlin entry (verbatim) | Rust entry |
|---|---|---|
| `subtitles/language-normalize` | `normalizeLanguageCode` | `normalize_language_code` |
| `subtitles/language-labels` | `getLanguageLabelForCode` (suspend) | `language_label_for_code` |
| `subtitles/language-available` | `AvailableLanguageOptions` + `languageLabelResForCode` | `is_available_language_code` + labels |
| `subtitles/language-matches` | `languageMatchesPreference` | `language_matches_preference` |
| `subtitles/cues-*` | `PlayerSubtitleCueParser.parseFromText` / `.parse` | `format::parse_any` |
| `subtitles/extras-path-segment` | `SubtitleRequestExtras.toPathSegment` | `ruvio_player::SubtitleRequestExtras::to_path_segment` |
| `subtitles/extras-from-hints` | `SubtitleRequestExtras.from(hints)` | `SubtitleRequestExtras::from_stream` |
| `subtitles/extras-request-url` | `buildSubtitleRequestUrl` | `build_resource_url` + `canonical_subtitle_type` |
| `subtitles/addon-subtitles-*` | `addonSubtitleRequests` + `loadAddonSubtitles` (fake HTTP) | `addon_subtitle_requests` + `parse_addon_subtitles` |
| `subtitles/video-hash-*` | `OpenSubtitlesHasher.compute` (fake connection) | `video_hash_sample` |
| `addons/catalog-url-*` | `buildCatalogUrl` | `build_catalog_url` + `catalog_extra_params` |
| `addons/sync-push-params` | `AddonRow` decode + `AddonSync.push` param building (reindexed `sort_order`, origin param) | `push_params` (+ origin) |
| `addons/sync-apply-edits` | `AddonRow`/`AddonEdit` decode + `applyEdits` | `apply_edits` |
| `watching/completion`, `store-threshold` | `isProgressComplete` (+`completionFractionFor`), `shouldStoreProgress` | `is_watch_progress_complete`, `should_store_progress` |
| `watching/released-filter`, `surface-next`, `days-until`, `parse-local-date`, `aired` | `releasedEpisodes`/`releasedMainSeasonEpisodes`, `shouldSurfaceNextEpisode`, `daysUntilEpisodeRelease`, `parseEpisodeReleaseLocalDate`, `isEpisodeReleaseAired` | `policies::*`, `release_dates::*` |
| `watching/latest-completed`, `resume-for-series`, `continue-watching-selection`, `next-released-after`, `decide-action`, `should-prefer-resume` | SeriesContinuity/WatchingPolicies pure domain fns | `continuity::*`, `policies::latest_completed_series_episode` |
| `watching/watched-key`, `playback-video-id` | `watchedKey`, `buildPlaybackVideoId` | `watched_key`, `build_playback_video_id` |
| `progress/*` | WatchProgressRules/Identity (identity keys, freshness, newest-per-key, CW selection, snapshot replace, decode migration) | `progress::*` |
| `watched/*` | `watchedItemKeys`, `normalizeWatchedMarkedAtEpochMs`, `compact/expandProviderWatchedItems`, `compact/expandExtraWatchedKeys` (`StoredWatchedPayload.kt`) | `watched::*` |
| `watched/merge-snapshot`, `watched/merge-acknowledge` | `mergeWatchedSnapshot`, `acknowledgeSuccessfulWatchedPush` (`WatchedRepository.kt` — verbatim bodies in `shims/Phase3WatchedMerge.kt`, real file hash-recorded) | `merge_watched_snapshot`, `acknowledge_successful_watched_push` |
| `library/*` | `LibraryStatusRules`, `reconcileLibrary{Snapshot,Delta}`, display-settings sort/projection/codec pure fns | `library_rules::*`, `display::*` |

Phase 3 notes:

- `EpisodeReleaseDatePlatform` runs with a UTC actual + harness fake
  clock (`parity/harness/shims/Phase3PlatformActual.kt`, staged to
  srcB like `DeviceLanguage.kt`); fixtures carry explicit
  `todayIsoDate`/`nowEpochMs` inputs.
- Action labels are excluded (Phase 3 Q5-A): the i18n shims return the
  English fallback prefixes and the harness derives the action *kind*
  from the executed Kotlin result. Rust returns kinds only.
- Small verbatim type/const copies live in `Phase3{Types,Cloud,LibraryConst,AirDate}.kt` shims for declarations whose home files drag in Compose/HTTP/repository graphs; rule files themselves are staged byte-for-byte and hash-recorded.
- Unknown JSON fields are dropped by Kotlin (`ignoreUnknownKeys`) but
  preserved by Rust (flatten catch-alls) — covered by Rust-only tests
  in `ruvio-models`, not fixtured here.

Inputs are taken from the Kotlin `commonTest` suites where they exist
(`PlayerLanguagePreferencesTest`, `PlayerSubtitleUtilsTest`,
`SubtitleRequestExtrasTest`) and recorded-response style elsewhere.

## Documented exclusions / divergences

- `PlayerSubtitleCueParser.parseFromText` returns empty for ASS/TTML;
  Rust `parse_any` dispatches fully (mirrors Kotlin `parse`). Fixture
  cases use `parseFromText` only for SRT/VTT inputs.
- `StyledSubtitleCuesTest` targets the mpv ASS styling renderer
  (`parseMpvSubtitleText`, Compose types) — UI layer, no Rust
  counterpart; not fixtured.
- `resolvePreferred{Audio,Subtitle}LanguageTargets`,
  `inferForcedSubtitleTrack`, `countryToLanguageCode`,
  `resolveContentLanguage` (PlayerLanguagePreferences.kt) have **no
  Rust port yet** — pure helpers, port + fixture later.
- `sourceFilenameFromUrl` lives in the 750-line Compose runtime file
  `PlayerScreenRuntimeSourceActions.kt`; the file itself cannot enter
  the harness closure, so the function's 3-line body is copied verbatim
  into `parity/harness/shims/SourceFilename.kt` and the real file's
  SHA-256 is recorded in `parity/SOURCES.sha256` (drift fails verify).
  Fixtures `extras-from-hints-url` / `extras-source-filename` cover the
  `SubtitleRequestExtrasTest` URL cases through it. Same treatment for
  `ServerModels.kt` (ServerItemRef shim) and `SubtitleAudioModels.kt`
  (model shims): hash-recorded, not compiled.
- `loadAddonSubtitles` HTTP-status handling: the fake transport serves
  bodies only. Rust `load_addon_subtitles` additionally requires a
  success status; that divergence is outside these fixtures.
- Video-hash HTTP semantics (`video-hash-ranges-none`, `video-hash-get-200`)
  are Kotlin-only cases (`rustComparable: false`): the Rust sampler is
  pure while HTTP fetching is unimplemented (see docs/rust-port-gaps.md).
- Rust-only helpers with no Kotlin counterpart stay unit-tested, not
  fixtured: `pick_preferred_subtitle`, `group_by_language`,
  `subtitle_sidecar_name`, `strip_sdh`, `cues_to_srt/vtt/ass`,
  `canonical_subtitle_type` (private in Kotlin; exercised indirectly
  via the addon-subtitles cases).

| `tmdb/standalone-*` | `TmdbMetadataService.fetchStandaloneMeta` over recorded responses (fake HTTP) | `TmdbClient::fetch_standalone_meta` |
| `tmdb/enrich-*` | `TmdbMetadataService.enrichMeta` (+ `applyEnrichment` gates) | `TmdbClient::enrich_meta` |
| `tmdb/person-*` | `TmdbMetadataService.fetchPersonDetail` | `TmdbClient::fetch_person_detail` |
| `tmdb/backdrop-*` | `TmdbMetadataService.fetchLocalizedBackdrop` | `TmdbClient::fetch_localized_backdrop` |
| `tmdb/entity-browse-*`, `tmdb/entity-rail-*` | `TmdbMetadataService.fetchEntityBrowse` / `fetchEntityRailPage` | `TmdbClient::fetch_entity_browse` / `fetch_entity_rail_page` |

Phase 4 step 4 notes (module `tmdb`):

- `expected.requestedUrls` is the recorded request multiset SORTED:
  the Kotlin fetchers run concurrently (order nondeterministic;
  the recording list is thread-safe — a plain ArrayList loses
  concurrent adds); the Rust port requests the same multiset
  sequentially.
- Cases use distinct TMDB ids per case: the Kotlin object caches
  persist across cases in one harness run (Rust caches land in
  step 5), so unique ids keep every case a cache-miss on both sides.
- The harness encoders mirror the Rust serde output shapes of the
  `ruvio-models` types (skip-if-none/empty omitted; Rust-only legacy
  fields never emitted). Notably `MetaPreview.poster_shape`
  serializes under that snake_case key in Rust (no serde rename),
  and `MetaCompany.id` is emitted as `""` (required in Rust, absent
  in Kotlin). Fixture inputs use the same keys.
- Secrets: request URLs carry only the sentinel `parity-test-key`;
  `parity.yml` fails if any other `api_key=` value appears under
  `parity/fixtures/tmdb/`.

## Shims

Platform/external stand-ins only (same rules as `probe/`):
`probe/harness/shims/` (Compose resources — ids 1000+ carry the real
English `strings.xml` texts) and `parity/harness/shims/` (AddonRepository
state flow, fake HTTP, fake `HttpURLConnection` server, `ServerItemRef`
prefix check, and field-identical `AddonSubtitle`/`SubtitleSyncCue`
data classes whose real file pulls in Compose).
