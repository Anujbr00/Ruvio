# Phase 3 design — library, progress, watched rules, continue watching

**Status: design only. No code in this step.** Implementation starts
only after approval. Follows `docs/Ruvio_build_plan_v3.md` phase
order step 3 and the Phase 2 seams (`docs/phase2-design.md`):
all new time logic reads `ruvio_config::Clock`, all persistence
goes through `ruvio_storage::KeyValueStore` (`get`/`put`/
`get_json_value`/`put_json_value`/`remove`/`keys_with_prefix`),
no network, no UI, no sync implementation.

Two Phase 2 deferrals are now recorded as **release blockers**
(`docs/release-blockers.md`, recorded at Phase 2 close-out):
**RB-1** secure OS secret storage (Keystore/Keychain/keyring —
`FileSecureStore` stays development-only) and **RB-2**
SharedPreferences extraction (shell-side XML extraction feeding
the Phase 2 importer; iOS UserDefaults counterpart). Neither is
Phase 3 work; both must land before release.

## 1. Scope

In scope (local behaviour of the Kotlin features, ported exactly):

- **Watched rules**: keys/aliases, mark/unmark/toggle, episode &
  season & poster actions, fully-watched-series derivation,
  playback-completion cascade, stored-payload compaction.
- **Progress rules**: store/complete thresholds, entry
  normalisation, identity (`progressKey`) resolution and
  freshness ordering, resume lookup, clear/remove.
- **Continue watching**: entry selection (incl. completed-seed and
  stale-resume logic), next-episode selection, series primary
  action (Play/Resume/Up Next/Watch Again, rewatch-run handling),
  CW preferences + dismissed next-up keys, resume prompt.
- **Library (local core)**: saved-item toggle/save/remove with
  pending upsert/delete sets, stored-payload codec, automatic
  status rules + initial status, local state snapshot/token
  discipline, pure sort/projection helpers.

Out of scope (named now so nothing is silently half-ported):

- **Sync**: no pushes/pulls. Merge *semantics* are specified in
  §7 for the later full-replace sync phase; the pure merge
  functions themselves are ported in Phase 3 because Kotlin
  tests them as pure functions and repositories need the same
  rules for snapshot application.
- **Tracking-provider sources** (Trakt/SimKL/MDBList library,
  watched and progress providers, `WatchProgressSourceCoordinator`
  transitions): Phase 3 supports the `NUVIO_SYNC` source and
  keeps the provider-snapshot storage *shapes*, but provider
  adapters are a later phase.
- **Metadata enrichment** (remote meta resolution,
  `ContinueWatchingEnrichmentCache`, metadata overlay): Phase 4
  (addons/TMDB). CW items in Phase 3 carry only stored fields.
- **UI**: all Composables, localized label strings, list
  management dialogs, library screen, display-settings screen.
  Continuity returns an action enum; wording stays in the shell.
- **Addon events** (`AddonEventDispatcher.library*` on
  save/remove/watch): emitted by a later addons phase; Phase 3
  repositories expose the same mutation points as callbacks-free
  return values (changed items) so the hook can be added without
  reshaping the API.

## 2. Kotlin source inventory vs. what exists in Ruvio

Status key: **Ported** (matches Kotlin) · **Partial/divergent**
(exists but behaviour differs — listed with the divergence) ·
**Missing** · **Excluded** (UI/platform, replaced by a Phase 2
seam). "Rust today" is `crates/ruvio-models` (types),
`crates/ruvio-library` (one file of pure helpers), `crates/ruvio-sync`
(RPC wrappers + simplified merge placeholders), `crates/ruvio-ui`
(view-model card only).

### 2.1 `features/library` (commonMain)

| Kotlin file | Functions / types | Rust today |
|---|---|---|
| `LibraryClock.kt` | `expect object LibraryClock.nowEpochMs` | Excluded → `ruvio_config::Clock` (exists) |
| `LibraryDisplaySettings.kt` | `LibraryLayoutMode/SortOption/WatchedFilter`, `LibraryDisplaySettingsRepository` (`ensureLoaded/onProfileChanged/clearLocalState/setLayoutMode/setSortOption/setSelectedSection/setSelectedType/loadFromDisk/persist`), projections `buildLibraryVerticalProjection`, `sortLibraryItems/sortLibrarySections`, encode/decode, `libraryTitleSortKey/ReleaseYear/TieBreakKey/DisplayItemKey`, `libraryProviderOrderComparator` | Missing (pure sort/projection part is a step-5 parity candidate; repository deferred with UI) |
| `LibraryDisplaySettingsStorage.kt` | expect `loadPayload/savePayload` | Excluded → `KeyValueStore` |
| `LibraryDownloadsButton.kt`, `LibraryListEditor.kt`, `LibraryListManagementButton.kt`, `LibraryListManagementDialog.kt`, `LibraryListRows.kt`, `LibrarySavedContent.kt`, `LibraryScreen.kt`, `LibrarySectionTitles.kt`, `LibrarySortEffect.kt`, `TrackingMembershipFeedback.kt` | Composables & UI helpers (`findEntry` in SavedContent excepted) | Excluded (UI phase) |
| `LibraryListManagementController.kt` | `open/reconcileContext/dismiss/create/edit/requestDelete/setName/setDescription/setPrivacy/submit/isCurrent/editDraft` | Missing — deferred (list management needs sync/lists phase) |
| `LibraryLocalState.kt` | `snapshot/currentTokenIfLoaded/isCurrent/isContentCurrent/runIfCurrent/beginProfileLoad/completeProfileLoad/reset/markPullStarted/applyServerItems/applyDeltaEvents/upsert/toggle/removeById/remove/setStatuses/find/contains/keys/containsId/findById/installPushJob/clearPushJob/markPushCompleted`, `libraryItemKey`, `withLocalStatus`, `filterToExistingItems` | Missing — core of step 5 (push-job fields are sync-phase state, carried in snapshot) |
| `LibraryMembershipLookup.kt` | fun interface `contains` | Missing — trivial, step 5 |
| `LibraryModels.kt` | `LibraryItem`, `LibraryStatusChange`, `LibrarySection`, `LibraryUiState`, `librarySectionItemKey`, `MetaDetails/MetaPreview.toLibraryItem`, `LibraryItem.toMetaPreview`, `effectiveStatus` | Partial: `LibraryItem` exists (divergent: `genres` is `BTreeSet` vs Kotlin ordered `List`); `LibrarySection/UiState/toLibraryItem/toMetaPreview` missing |
| `LibraryProviderOrders.kt` | `LibraryProviderOrders`, `librarySorter`, `observeLibraryProviderOrders` | Missing — deferred (tracking providers) |
| `LibraryRepository.kt` | `ensureLoaded/onProfileChanged/clearLocalState/runAccountStorageWipe/loadFromDisk/pullFromServer/pullLibraryDelta/toggleSaved/save/remove/isSaved/membershipLookup/savedItem/libraryListTabs/listManagementContext/applyMembershipChanges/applyLocalStatus/applyAutomaticStatusChanges/applyStatusChanges/removeFromList/pushToServer/publish/persist/refreshLibraryProvider*/selected|effectiveLibrarySourceMode/activeLibraryProvider/libraryTabsWithLocal/libraryMembershipWithLocal/libraryMembershipWithRemovedList` | Missing — local core step 5; provider routing, addon events, server push deferred |
| `LibraryServerContent.kt` | `loadServerShelves` + UI | Missing — deferred (media-servers phase) |
| `LibraryStatusAutomation.kt` | `ensureStarted` (combine 4 flows, 1500 ms debounce → `applyAutomaticStatusChanges`) | Missing — ported as explicit `run_status_automation_once()`; debounce is shell scheduling, not a clock read |
| `LibraryStatusRules.kt` | `changes/initialStatus/change` | **Divergent**: `ruvio_library::status_on_episode_watched/status_on_mark_complete` are simplified inventions, not this logic. Replaced in step 5 |
| `LibraryStatusTabs.kt` | `localLibraryStatusKey/isLocalLibraryStatusKey/localLibraryStatusTabs/localLibraryMembership/selectedLocalLibraryStatus/localLibraryStatusSections` (+ `localizedTitle`, excluded) | Missing — pure projections, step 5 candidate |
| `LibraryStorage.kt` | expect `loadPayload/savePayload` | Excluded → `KeyValueStore` |
| `LibraryStoragePayload.kt` | `StoredLibraryPayload` (items, cursor, initialized, pendingUpsert/DeleteKeys, snapshotVersion) + codec `decode/encode` (corrupt → empty; encode sorts by `savedAtEpochMs` desc) | Missing — step 5, field-for-field serde |
| `LibrarySyncReconciler.kt` | `reconcileLibrarySnapshot/reconcileLibraryDelta/withPreservedLocalStatus/withNewerStatusFrom` | **Divergent**: `ruvio_sync::merge_library` (newer-savedAt union by `id` only) is a placeholder; exact functions step 1/5 |
| `TrackingMembershipRemovalConfirmation.kt` | `PendingTrackingMembershipRemoval`, `executeTrackingMembershipOperation`, confirmation host UI | Missing — deferred (UI + tracking) |
| `sync/LibrarySyncAdapter.kt` | `LibrarySyncKey`, `LibraryDeltaEvent`, interface `pullSnapshot/getDeltaCursor/pullDelta/pushItems/deleteItems`, `toLibrarySyncKey` | Partial: `ruvio-sync` RPC wrappers exist; key/adapter interface deferred to sync phase. `toLibrarySyncKey` step 5 |
| `sync/LibrarySyncPaging.kt` | `collectOffsetPages/consumeCursorPages/forEachMutationBatch` | Missing — sync phase |
| `sync/SupabaseLibrarySyncAdapter.kt` | object impl, `LibrarySyncItem/DeltaSyncItem`, `toLibraryItem/toSyncItem`, `toPosterShape/toSyncName` | Partial: `ruvio-sync/src/decode.rs` decodes rows; field mapping to be parity-checked in sync phase. Not Phase 3 |

Platform actuals (Android `SharedPreferences` / iOS `NSUserDefaults`,
both profile-keyed): `LibraryStorage` → file `nuvio_library`, key
`library_payload_<profileId>`; display settings → `nuvio_library_display_settings`,
key `ProfileScopedKey.of("library_display_settings_payload")` = `<key>_<profileId>`.

### 2.2 `features/watched` (commonMain)

| Kotlin file | Functions / types | Rust today |
|---|---|---|
| `StoredWatchedPayload.kt` | `StoredWatchedItemEntry/Group`, `StoredWatchedAliasGroup`, `StoredProviderWatchedPayload`, `StoredWatchedPayload`, `compactProviderWatchedItems/expandProviderWatchedItems`, `compactExtraWatchedKeys/expandExtraWatchedKeys`, `parseStoredWatchedKey` | Missing — step 2 codec (ids containing `:` must round-trip, cf. `StoredWatchedPayloadTest`) |
| `WatchedBadgeBulkResolver.kt` | `resolveWatchedBadgesBulk/expandFullyWatchedWithSiblings/getActiveProviderSiblingMap/extractContentIdFromWatchedKey/rebuildWatchedKeyWithSiblingId` | Missing — pure key helpers step 2; provider sibling map deferred |
| `WatchedClock.kt` | expect `nowEpochMs` | Excluded → `Clock` |
| `WatchedEpisodeActions.kt` | `toSeriesWatchedItem/toEpisodeWatchedItem/releasedPlayableEpisodes/releasedMainSeasonEpisodes/previousReleasedEpisodesBefore/releasedEpisodesForSeason/hasWatchedAllMainSeasonEpisodes/episodePlaybackId/toDomainReleasedEpisode` | Partial: only simplified `next_episode` exists; release filtering, unavailable handling and playback-id building diverge. Step 2 |
| `WatchedItemsStore.kt` | `WatchedItemsStore` (nuvio map + provider maps + dirty sets, `read/update`) | Missing — internal repository state, step 2 (not a public trait) |
| `WatchedModels.kt` | `WatchedItem`, `WatchedUiState`, `MetaPreview.toWatchedItem`, `isEpisode`, `normalizedMarkedAt`, `normalizeWatchedMarkedAtEpochMs`, `watchedItemKey`, `watchedItemTypeAliases`, `watchedItemKeys` | Partial/divergent: `WatchedItem` + compact-timestamp normaliser exist; key format diverges (see D1 below). `WatchedUiState/toWatchedItem` missing |
| `WatchedRepository.kt` | `ensureLoaded/preload/onProfileChanged/clearLocalState/readStoredPayload/loadFromDisk/activateSource/pullFromServer/forceSnapshotRefresh/refreshForSource/applyWatchedDeltaEvents/toggleWatched/markWatched/markWatchedFromPlaybackCompletion/markWatchedLocally/unmarkWatchedLocally/unmarkWatched/isWatched/isFullyWatchedSeries/reconcileSeriesWatchedState/reconcileFullyWatchedSeriesState/calculateFullyWatchedSeriesState/updateFullyWatchedSeries*/isWatchedSourceOperationCurrent/watchedItemsForSource/replaceWatchedItemsForSource/mergeWatchedSnapshot/acknowledgeSuccessfulWatchedPush/effectiveWatchedSource/shouldRestoreWatchedPayload (≤ 4 Mi chars, oversized → cleared + empty)` | Missing — local core step 2; source activation/provider refresh/remote push deferred |
| `WatchedStorage.kt` | expect `loadPayload/savePayload` → prefs `nuvio_watched`, key `watched_payload_<profileId>` | Excluded → `KeyValueStore` |

### 2.3 `features/watching` (commonMain) — domain + application layer

| Kotlin file | Functions / types | Rust today |
|---|---|---|
| `application/WatchingActions.kt` | `togglePosterWatched/toggleEpisodeWatched/togglePreviousEpisodesWatched/toggleSeasonWatched/reconcileSeriesWatchedState/onProgressEntryUpdated/markContinueWatchingWatched`, `ContinueWatchingItem.canMarkWatched/toWatchedItem` | Missing — step 2/3 orchestration. Kotlin fetches `MetaDetails` itself; Rust takes `MetaDetails` as a parameter (fetch stays shell-side) |
| `application/WatchingState.kt` | `isPosterWatched/isEpisodeWatched/areEpisodesWatched/latestCompletedBySeries/visibleContinueWatchingEntries`, `toDomainProgressRecord/toDomainWatchedRecord` | Missing — step 2/4 (SimKL anime fallback inside `isEpisodeWatched` deferred with trackers) |
| `domain/SeriesContinuity.kt` | `isSeriesLikeWatchingContentType`, `matchesWatchingContent`, `resumeProgressForSeries`, `continueWatchingProgressEntries`, `selectSeriesResumeForContinueWatching`, `shouldPreferResume`, `nextReleasedEpisodeAfter`, `decideSeriesPrimaryAction`, `RewatchPlayAction/rewatchPlayActionFor`, `latestCompletedCanonicalMark`, `firstReleasedEpisode`, `buildPlaybackVideoId`, labels, `toResumeAction` | Partial/divergent: `next_episode` and `continue_watching` are simplifications (no rollover/unavailable/anime-fallback/stale-resume/rewatch logic). Steps 1+4. Localized label fns excluded → action enum |
| `domain/WatchingModels.kt` | `WatchingContentRef`, `WatchingEpisodeRef`, `WatchingWatchedRecord`, `WatchingProgressRecord`, `WatchingReleasedEpisode`, `WatchingCompletedEpisode`, `WatchingSeriesPrimaryAction` | Missing — added to `ruvio-models` step 1 |
| `domain/WatchingPolicies.kt` | `watchedKey` (`type:id:s:e`, `-1` defaults), `shouldStoreProgress`, `completionFractionFor`, `isProgressComplete`, `isShortPlaceholderDuration`, `isReleasedBy`, `shouldSurfaceNextEpisode`, `isExplicitlyReleasedBy`, `daysUntilExplicitRelease`, `isoCalendarDateOrNull/isoEpochDay`, `releasedEpisodes/releasedMainSeasonEpisodes/hasWatchedAllMainSeasonEpisodes`, `latestCompletedSeriesEpisode`, `normalizeSeasonNumber` | Partial/divergent: `is_watch_progress_complete` lacks the placeholder guard and validates the fraction differently; no `shouldStoreProgress`; release parsing simplified. Step 1 |
| `sync/ProgressSyncAdapter.kt`, `sync/WatchedSyncAdapter.kt`, `sync/SupabaseProgressSyncAdapter.kt`, `sync/SupabaseWatchedSyncAdapter.kt`, `sync/TraktWatchedProjection.kt`, `sync/TraktWatchedSyncAdapter.kt` | Adapter interfaces, Supabase impls, Trakt projection (`buildTraktWatchedProjection`, ambiguity rules) | Partial: raw RPC wrappers + placeholder merges in `ruvio-sync`. Deferred to sync/tracker phases; merge decisions specified in §7 |

### 2.4 `features/watchprogress` (commonMain)

| Kotlin file | Functions / types | Rust today |
|---|---|---|
| `AirDateUtils.kt` | `computeAirDateBadgeText/computePremiereBadgeText/parseReleaseDateToEpochMs/ReleaseAlertState/calculateReleaseAlertState` | Missing — badge *text* excluded (i18n); `calculateReleaseAlertState` pure logic is a step-4 candidate if CW premieres are included |
| `ContinueWatchingEnrichmentCache.kt` | `getNextUpSnapshot/getInProgressSnapshot/getSnapshots/saveSnapshots/invalidate/clearAll/clearLocalState/onProfileChanged/loadPayload/advanceGeneration`, scope keys `continueWatchingEnrichmentStorageKey` (`cw_enrichment_cache_<source>_<profileId>`), `legacyStorageKey` | Missing — deferred to Phase 4 (needs metadata fetching) |
| `ContinueWatchingEnrichmentStorage.kt`, `ContinueWatchingPreferencesStorage.kt`, `ResumePromptStorage.kt`, `WatchProgressStorage.kt` | expect storage fns. Prefs: `nuvio_cw_enrichment`, `nuvio_continue_watching_preferences` (`continue_watching_preferences_payload_<profileId>`), `nuvio_resume_prompt` (`was_in_player_<profileId>`, `last_player_video_id_<profileId>`), `nuvio_watch_progress` (`watch_progress_payload_<profileId>`) | Excluded → `KeyValueStore` |
| `ContinueWatchingPreferencesRepository.kt` | `ensureLoaded/onProfileChanged/clearLocalState/applyFromSync/loadFromDisk/setVisible/setStyle/setUpNextFromFurthestEpisode/setUseEpisodeThumbnails/setShowUnairedNextUp/setShowPremieresInCw/setBlurNextUp/addDismissedNextUpKey/setShowResumePromptOnLaunch/setSortMode/setClickAction/removeDismissedNextUpKeysForContent/normalizeDismissedNextUpKeys/persist` | Missing — step 4 (`applyFromSync` deferred) |
| `CurrentDateProvider.kt` | expect `todayIsoDate/localStartOfDayEpochMs` (Android: `LocalDate.now()` / system zone) | Missing — see §3 clock/date decision |
| `ResumePromptRepository.kt` | `markPlayerEntered/markPlayerExitedNormally/consumeResumePrompt` | Missing — tiny, step 4 with preferences |
| `TrackingProviderRefreshCoordinator.kt` | `coordinateTrackingProviderRefresh` | Excluded — tracker phase |
| `WatchProgressClock.kt` | expect `nowEpochMs` | Excluded → `Clock` |
| `WatchProgressIdentity.kt` | `buildWatchProgressKey`, `resolvedProgressKey` (entry/record/event), `withResolvedProgressKey`, `watchProgressEntryFreshnessComparator`, `isFresherThan`, `newestByProgressKey`, `resolveIdentityForUpsert`, `resolveProgressForVideo`, `reconcileLocalProgressKeysWithSnapshot` | Partial/divergent: `progress_key_of` fallback is `"{parentMetaType}:{videoId}"` (Kotlin: `"{parentMetaId}_s{S}e{E}"` or bare id); `newest_by_progress_key` compares timestamp only. Step 1 |
| `WatchProgressMetadataProjection.kt` | `metadataKey/enrichWatchProgressEntry/needsRemoteMetadataEnrichment/ProviderProgressMetadataOverlay` | Missing — Phase 4 |
| `WatchProgressModels.kt` | enums (`SectionStyle/SortMode/ClickAction`), `WatchProgressEntry` (`normalizedProgressPercent/isEffectivelyCompleted/progressFraction/isEpisode/isResumable/normalizedCompletion/resolveResumePosition`), `WatchProgressUiState` (`byProgressKey/byVideoId/byVideoIdForContent/progressForVideo/continueWatchingEntries`), `WatchProgressPlaybackSession`, `ContinueWatchingItem`, `continueWatchingItemKey`, `ContinueWatchingPreferencesUiState`, `nextUpDismissKey`, `toContinueWatchingItem/toUpNextContinueWatchingItem`, `buildContinueWatchingEpisodeSubtitle`, `buildPlaybackVideoId` | Partial: entry + enums exist. Missing: `lastSourceUrl` field, `normalizedCompletion`, `resolveResumePosition`, UI-state lookups, `ContinueWatchingItem` (the `ruvio-ui` card is a separate, divergent view-model). Steps 1+4 |
| `WatchProgressRepository.kt` | `ensureLoaded/preload/onProfileChanged/clearLocalState/readStoredPayload/loadFromDisk/pullFromServer/forceSnapshotRefresh/selectWatchProgressSource/activateSource/refreshForSource/mergeWatchProgressEntriesPreservingUnsynced/decideWatchProgressDeltaEvent/upsertPlaybackProgress/flushPlaybackProgress/applyExternalProgress/clearProgress/removeProgress/progressForVideo/resumeEntryForSeries/continueWatching/refreshEpisodeProgress/upsert/upsertStoredProfileProgress/pushScrobbleToServer/pushDeleteToServer/publish/persist` + `RemoteProgressWriteDeduplicator` | Missing — local core step 3; metadata resolution, source transitions and remote pushes deferred. The deduplicator's pure `shouldSend/clear` is step-3 portable |
| `WatchProgressRules.kt` | `StoredWatchProgressPayload`, `WatchProgressCodec.decodeEntries/decodePayload/encodeEntries/encodePayload`, `shouldStoreWatchProgress`, `isWatchProgressComplete`, `resumeEntryForSeries`, `continueWatchingEntries`, `shouldTreatAsInProgressForContinueWatching`, `shouldUseAsCompletedSeedForContinueWatching`, `shouldReplaceProgressSnapshotEntry`, `shouldCascadeCompletedProgressToWatchedHistory`, `isSeriesTypeForContinueWatching`, `isMalformedNextUpSeedContentId`, `toDomainProgressRecord` | Partial/divergent (see §9). Steps 1+3 |
| `WatchProgressSourceCoordinator.kt` | transition runner with generations, `selectSource/refreshActiveSource/...` | Missing — deferred (source phase). Its generation-token pattern is the model for Rust profile guards (§3) |
| `WatchProgressSourceProjection.kt` | `projectWatchProgressSourceEntries` (Nuvio list vs provider list) | Missing — trivial with the source enum, step 3 |

### 2.5 Known divergences in current Rust (fixed by this phase, not carried)

- **D1 watched-key format.** Kotlin `watchedKey` always emits
  `type:id:season:episode` with `-1` for absent coordinates, types
  trimmed but *not* lower-cased (aliases come from
  `watchedItemTypeAliases`). `ruvio_models::watched_key` emits
  `type:id` when coordinates are absent. Stored payloads and
  sync keys use the Kotlin format — step 1 changes the function
  (and its callers/tests) to match, keeping both spellings only
  where alias expansion already provides them.
- **D2 completion rules.** Kotlin `isProgressComplete`: placeholder
  durations (`1 ≤ duration < 121_000` ms) return `false` *even when
  ended*; a known `completionFraction` replaces the 90% threshold
  outright. Current Rust has neither guard.
- **D3 resume semantics.** Kotlin `resumeProgressForSeries`
  returns the single freshest record (full comparator chain) and
  `null` if it is completed. Current Rust falls back to the
  newest row overall when all are completed.
- **D4 identity/freshness.** Progress-key derivation and the
  25-field freshness comparator (§4.2) replace timestamp-only
  comparisons; ties are no longer input-order dependent.
- **D5 status rules.** `LibraryStatusRules.change` (§4.4)
  replaces the invented helpers in `ruvio-library`.
- **D6 CW selection.** Completed-seed inclusion, Trakt-source
  exclusion, stale-resume and limit-20 logic (§4.3) replace the
  resumable-only grouping in `ruvio_library::continue_watching`.
- **D7 sync merges.** `ruvio_sync::merge_*` placeholders are *not*
  the merge contract; §7 is. They stay untouched in Phase 3
  (sync phase reworks them) but nothing in Phase 3 may call them
  as if they were Kotlin semantics.

## 3. Architecture (proposed)

- **Crate:** everything lands in `crates/ruvio-library` as modules
  (`watched`, `progress`, `watching`, `library`, `continuity`),
  over the existing `ruvio-models` types plus the missing domain
  records from §2.3. No new crates, no new dependencies (D4).
- **Repositories** are plain structs constructed with
  `Arc<dyn KeyValueStore>`, `Arc<dyn Clock>` and a profile id —
  the Rust analogue of Kotlin's singleton objects:
  `WatchedRepository`, `WatchProgressRepository`, `LibraryRepository`,
  `ContinueWatchingPreferencesRepository`, `ResumePromptRepository`.
  State lives behind `RwLock`; every mutation follows Kotlin's
  order: **update in-memory → publish snapshot → persist payload**
  (push-to-server equivalents are no-ops until the sync phase,
  but dirty/pending sets are maintained exactly as Kotlin does).
- **Profile separation.** Kotlin singletons reload on
  `onProfileChanged(profileId)` and guard async completions with
  profile+generation tokens (`LibraryProfileToken`,
  `isActiveOperation`). Rust: each repository is bound to one
  profile at construction; `on_profile_changed(new_id)` drops all
  in-memory state and reloads that profile's payloads, and every
  public method takes/checks the current `ProfileToken`
  (profile id + generation counter). Playback `upsert` for a
  non-active `session.profileId` writes directly into that
  profile's stored payload (identity resolved against it), as
  Kotlin's `upsertStoredProfileProgress` does — replicated in
  step 3, tested, because player-exit flushes race profile switches.
- **Clock.** All `now` reads go through the injected `Clock`
  (`savedAtEpochMs`, `markedAtEpochMs`, `lastUpdatedEpochMs`,
  status timestamps). No `SystemTime::now`/`Instant::now` in new
  code — enforced by a grep audit in the step's verification.
  Date-only logic needs `todayIsoDate` + `nowEpochMs` separately
  (Kotlin `CurrentDateProvider` uses the *local* date/zone).
  Proposed: repositories take a `today_iso_date: String` derived
  by the composition root from the clock plus the shell-supplied
  local offset (UTC in tests); pure domain functions keep
  Kotlin's two-parameter shape `(todayIsoDate, nowEpochMs)` so
  parity fixtures pass both explicitly. **`localStartOfDayEpochMs`
  is not ported** unless a consumer appears in Phase 3 steps
  (open question Q2).
- **Persistence keys.** Payloads keep Kotlin's exact JSON shapes
  (`StoredLibraryPayload`, `StoredWatchedPayload`,
  `StoredWatchProgressPayload`, CW preferences) so imported legacy
  data and future sync payloads interlock. KV key naming must be
  reconciled with Phase 2's migration prefixes (`library_`,
  `watched_`, `watch_progress_`) before step 2 writes anything —
  decision **Q1** below. Corrupt payload decode → empty default
  (Kotlin `runCatching…getOrDefault`), plus a `tracing` warn;
  watched payload > 4 Mi chars is discarded *and overwritten with
  empty* on load, exactly as Kotlin (`shouldRestoreWatchedPayload`).
- **Importer interplay.** Repositories only ever *put* whole
  payloads (never `remove` the payload key except account wipe),
  so Phase 2's hash-manifest treats each rewrite as a Ruvio edit
  and reruns cannot resurrect deleted items (§5). Deleting a
  *library/watched/progress item* is a payload-level delete with
  a pending-delete/dirty-key record — distinct from kv-key
  tombstones, and both layers must hold simultaneously.

## 4. Behaviour spec (Kotlin as-is)

### 4.1 Watched

- **Keys.** `watchedItemKeys(type,id,season?,episode?)` = for each
  alias in `watchedItemTypeAliases` (movie/film; series/show/tv/
  tvshow/anime; else the trimmed type itself) the key
  `"{alias}:{id}:{season ?: -1}:{episode ?: -1}"`. Stored items
  are keyed in maps by the item's *own* (non-alias) key;
  lookups match any alias.
- **Mark.** One `markedAtEpochMs = clock.now` for the whole batch
  (Kotlin overwrites whatever timestamp the caller passed).
  Re-marking an already-watched item updates its timestamp and
  re-dirties the key. Marking episode items clears dismissed
  next-up keys for that content. Playback-completion marks use
  `trackerHistorySync = Skip` (never mirror to Trakt history);
  manual marks mirror (deferred phase, flag carried).
- **Unmark.** Removes the first alias key present in the store;
  the removed item's dirty key is *cleared locally* (the delete
  itself is what's pushed). Provider extra keys are also removed
  and publish+persist even when no stored item matched.
- **Toggle poster (series).** Watched ⇔ series-level key present
  **or** fully-watched-series key present. Marking writes the
  series item **plus** every released main-season episode item
  and sets the fully-watched key; unmarking removes all of them.
  Both paths **clear progress** for those episodes. If meta
  fetch fails or there are no released main-season episodes,
  marking is a no-op and unmarking only clears the series item +
  fully-watched key (progress untouched). Non-episodic posters
  just toggle the single item.
- **Toggle episode / previous / season.** Mark or unmark the
  episode item(s) and clear their progress rows in both
  directions; then reconcile the series' fully-watched state.
- **Fully-watched series.** True iff episodic type **and** at
  least one released main-season episode exists **and** every
  released main-season episode is watched *or* progress-completed.
  Specials (season 0) and explicitly unavailable episodes never
  count. Reconciliation runs after episode toggles and after
  playback completion (async meta fetch in Kotlin; Rust receives
  the `MetaDetails`).
- **Playback cascade.** `onProgressEntryUpdated` ignores
  non-completed entries. For completed entries it marks watched
  with `markedAt = entry.lastUpdatedEpochMs`, `syncRemote` as
  passed, tracker mirroring skipped. (The repository-internal
  cascade `shouldCascadeCompletedProgressToWatchedHistory` is
  `!providerOwnsCompletedHistory && entry.isCompleted` after
  normalisation — see §4.2.)

### 4.2 Progress

- **Store rule.** Store unless completed requires
  `position ≥ 1_000 ms` **and** duration not a placeholder
  (`1 ≤ durationMs < 121_000`). `durationMs ≤ 0` is *not* a
  placeholder (ended-only players still record completion).
- **Completion rule.** Placeholder → never complete (even
  `isEnded`). Else `isEnded` → complete. Else
  `position/duration ≥ completionFraction` if a valid fraction
  is known (`completionFractionFor`: finite percent > 0 →
  percent/100, kept only if in `0..=1`), else `≥ 0.90`.
  At upsert time the effective fraction is
  `max(creditsMarkerFraction, sourceThreshold)` where the source
  threshold applies only when not ended.
- **Entry derived state.** `normalizedProgressPercent` clamps to
  `0..=100`. `isEffectivelyCompleted = isCompleted ||
  (!providerPlayback && completedByPosition)` where
  provider-playback sources (`simkl_playback`, `mdblist_playback`)
  never complete by percentage — only history rows do.
  `completedByPosition` checks percent ≥ 90 first, then the
  position rule (never with `isEnded`).
  `normalizedCompletion()` clamps position ≥ 0, sets
  `isCompleted = isEffectivelyCompleted`, and backfills percent
  100 only when completed with `duration ≤ 0` and no explicit
  percent — it deliberately does **not** rewrite position to
  duration (a pulled 94% row must not oscillate 94↔100). Note
  the upsert path *does* set `lastPositionMs = durationMs` when
  the new playback completes with known duration; both are
  Kotlin behaviour and both are parity cases.
- **Identity.** `progressKey` if non-blank, else
  `"{parentMetaId}_s{s}e{e}"` when both coordinates exist, else
  bare `parentMetaId`. `videoId` is playback identity only.
  `newestByProgressKey` keeps one row per key by the full
  freshness comparator: `lastUpdated, lastPosition, duration,
  videoId, parentMetaId, contentType, season (null = MIN),
  episode (null = MIN), isCompleted, percent (null = -inf),
  source, parentMetaType, title, logo, poster, background,
  episodeTitle, episodeThumbnail, providerName, providerAddonId,
  lastStreamTitle, lastStreamSubtitle, pauseDescription,
  lastSourceUrl, progressKey` (nulls as empty). `isFresherThan`
  is strict `>` on that chain — equal rows are *not* fresher.
- **Upsert identity reuse.** `resolveIdentityForUpsert` filters
  same `(parentMetaId, season, episode)`; an exact `videoId`
  match wins, else the freshest logical match donates its
  `progressKey`; otherwise the candidate's derived key is used.
- **Lookup.** `resolveProgressForVideo` returns `null` when
  candidates span more than one logical identity (ambiguous
  video id) — parity case.
- **Clear vs remove.** `clearProgress(videoIds, parentMetaId?)`
  deletes rows matching video id (+ optional parent). Both clear
  and `removeProgress(contentId, season?, episode?)` (both
  coordinates required to scope to one episode; otherwise whole
  content) remove locally, persist, and record deletes for sync.
  Marking watched (any path in §4.1) clears the corresponding
  progress in both directions (mark *and* unmark).
- **External progress.** `applyExternalProgress` applies a
  candidate only if strictly fresher than the existing row with
  the resolved identity (`existing.lastUpdated >= candidate` →
  skipped).

### 4.3 Continue watching & next episode

- **In-progress predicate.** Not effectively completed, started
  playback (`lastPosition > 0` or percent > 0), and source is not
  `trakt_history` / `trakt_show_progress`.
- **Selection.** `continueWatchingEntries`: candidates are
  in-progress **or** effectively-completed rows (completed rows
  participate as *seeds*), deduped by progress key, mapped to
  domain records. Per series (series-like type **or** episode
  coordinates present), the representative record is chosen by
  `selectSeriesResumeForContinueWatching`; non-series rows pass
  through. Completed representatives are then filtered out,
  sorted by `lastUpdated` desc, capped at **20**.
  Stale-resume rule (`preferFurthestEpisode = true`, the
  "up next from furthest episode" default): a completed episode
  only stales the resume if it is **at or after** the resume
  episode *and* strictly newer; a rewatch completion *behind*
  the resume leaves it intact. With `false`, any newer
  completion stales it (pure recency).
- **Malformed seeds.** Completed-seed eligibility excludes blank
  content ids and the literals `tmdb/imdb/trakt` (with/without
  colon) — `isMalformedNextUpSeedContentId`.
- **Snapshot conflict.** `shouldReplaceProgressSnapshotEntry`:
  when exactly one side is in-progress, the in-progress side
  wins only if it is within **1000 ms** of the completed side's
  timestamp (applied directionally); otherwise plain
  strictly-newer wins.
- **Next episode.** `nextReleasedEpisodeAfter`: sort by
  (season, episode); locate the seed by playback video id
  (`"{id}:{s}:{e}"`); anime fallback — if not found, seed is
  season 1 with episode > 0 and the addon has > 1 main season,
  use the episode as a global index into main-season episodes.
  Candidates after the seed must pass `shouldSurfaceNextEpisode`;
  the first **main-season** (season > 0) candidate wins (specials
  are never surfaced as next-up, but a series with *only*
  specials still plays its first released episode via
  `firstReleasedEpisode`).
- **Surfacing rules.** Same-season: unaired shows only if
  `showUnairedNextUp`, else must be released-by. Season rollover:
  explicitly released → show; else only if `showUnairedNextUp`
  and release is within **7 days** (day 0 = release day counts).
  Unavailable episodes: an explicitly *dated* unavailable
  episode surfaces under the same rules; an *undated* phantom
  (`available = false`, no parseable date) never surfaces.
  `isReleasedBy` with unparseable date defaults to **true**
  (available) / explicit-release checks default false — the
  distinction is parity-tested.
- **Primary action.** `decideSeriesPrimaryAction` order:
  (1) open rewatch run — `KEEP` (offer run's next, Resume label
  if in-progress progress exists for it), `ADVANCE` (latest
  canonical mark newer than the run sits exactly on the run's
  next step → offer the following episode), `REJECT` (mark past
  the step, or no next episode → run stops deciding);
  (2) preferred resume → Resume action with position;
  (3) next episode after the latest completed episode
  (`latestCompletedSeriesEpisode`: prefer-furthest ordering is
  (season, episode, markedAt); recency ordering is (markedAt,
  season, episode) — ties broken exactly so) → Up Next;
  (4) no completion → first released episode → Play;
  (5) series finished, `allowRewatch`, no next → first released
  episode as Watch Again; otherwise `null`.
- **CW mark-watched guard.** Cloud-library items can never be
  marked; next-up items only once released-by. Marking converts
  to the episode's watched item (episode title as name when
  present — movie titles preserved) and clears progress.
- **Preferences.** Defaults: visible, `Card` style,
  up-next-from-furthest `true`, episode thumbnails `true`,
  show unaired next-up `true`, show premieres `true`, blur
  `false`, resume prompt `true`, sort `DEFAULT`, click `STREAM`.
  Dismissed keys are normalised to the **bare content id**
  (`nextUpDismissKey` returns only the trimmed id, and
  `normalizeDismissedNextUpKeys` trims, drops blanks, and strips
  anything after a `|` separator);
  marking an episode watched, and a completed series progress
  upsert, remove that content's dismissed key.

### 4.4 Library

- **Key.** `libraryItemKey(id, type) = "{type.lowercase().trim()}:{id.trim()}"`.
  `removeById` deletes across all types; `remove(id, type)` only
  that key.
- **Toggle-save.** Saving sets `savedAtEpochMs = clock.now`,
  `statusUpdatedAt = 0`, status = `initialStatus(...)` (below),
  and `withLocalStatus`: incoming null status inherits the
  existing row's status; null status or `statusUpdatedAt == 0`
  materialises `effectiveStatus` (null → `PLAN_TO_WATCH`) stamped
  at `savedAtEpochMs`. Toggle-off/removal moves the key to
  pending-deletes and drops any pending upsert; save does the
  inverse. `save()` (non-toggle) always overwrites
  `savedAtEpochMs` with now.
- **Automatic status.** Eligible types: `movie` plus
  `{series, tv, show, tvshow, anime}`; anything else never
  changes. `lastCompletedAt` = max(markedAt of watched rows,
  lastUpdated of effectively-completed progress);
  `lastPlayedAt` = max(lastUpdated of in-progress progress
  rows with position/percent > 0); `lastActivity = max(...)`;
  no activity → no change. Movie → `COMPLETED` iff
  `lastCompletedAt >= lastPlayedAt` else no target. Series →
  `COMPLETED` iff fully-watched-series key present, else
  `WATCHING`. A change is emitted only if target ≠ current
  effective status **and** (`lastActivity > statusUpdatedAt`,
  or equal with `WATCHING → COMPLETED`, stamped
  `lastActivity + 1`). `initialStatus` is the same computation
  on a status-less copy, defaulting to `PLAN_TO_WATCH`.
  Automation in Kotlin debounces 1500 ms over combined flows;
  Rust exposes `run_status_automation_once()` for the shell to
  call (same inputs, same outputs, token-guarded).
- **Codec/order.** Persisted items sorted by `savedAtEpochMs`
  desc. Snapshot `needsSnapshot = !deltaInitialized ||
  snapshotVersion < 1`; version bumps to 1 only when a server
  snapshot arrives with all statuses non-null (sync-phase
  detail, carried in the payload from day one).

### 4.5 Snapshot merge semantics (specified here, used by sync later)

Full-replace account rule from the build plan: **pull first,
merge, then push; never push a partial list.** Kotlin's local
mechanism that Phase 6 will drive:

- **Library snapshot.** Server rows keyed by `libraryItemKey`;
  local status preserved when the server row's is null
  (`withPreservedLocalStatus`); pending-delete keys remove
  server rows; pending-upsert keys overwrite with the local row
  but adopt the server status iff `server.statusUpdatedAt >
  local.statusUpdatedAt` (`withNewerStatusFrom`, strictly
  greater). Pending sets survive the merge untouched.
- **Library delta.** Events applied in `eventId` order; a
  pending-delete key ignores *all* its events; a pending-upsert
  key only absorbs a strictly newer status from an upsert
  event; otherwise upsert replaces (status preserved when
  incoming null) and delete removes. Cursor = max(old, max
  event id).
- **Watched snapshot (`mergeWatchedSnapshot`).** Per key: dirty
  key absent remotely → local item kept, still dirty. Dirty key
  present remotely → dirty acknowledged (cleared) iff
  `acknowledgeDirtyByPresence` **or** `remote.markedAt >=
  local.markedAt`; if remote is older, local wins and stays
  dirty. Non-dirty keys are the server's (absence deletes).
- **Watched delta.** Upsert: remote replaces local unless the
  key is dirty and remote is strictly older (preserved);
  applying clears dirty. Delete: resolve the stored key via
  exact key or stable fallback (same content id, compatible
  types — equal case-insensitive, or both episodic — same
  season/episode); **dirty keys are preserved** (delete
  ignored); unknown operations ignored.
- **Progress snapshot (`mergeWatchProgressEntriesPreservingUnsynced`).**
  First migrate local synthetic keys to a server's sole opaque
  key for the same logical row (exact keys win; ambiguous
  identities untouched). Server rows deduped freshest-per-key.
  Dirty local rows replace the merged row only if strictly
  fresher. Non-dirty local-only rows are dropped.
- **Progress delta (`decideWatchProgressDeltaEvent`).** Blank
  `videoId` upsert → ignore. Upsert: no current → upsert +
  clear dirty; dirty **and** current fresher → preserve local;
  equal → ignore + clear dirty; else upsert + clear dirty.
  Delete: no current → ignore; dirty → preserve local; else
  delete + clear dirty. Unknown op → ignore.
- **Status field merge** (library): strictly greater
  `statusUpdatedAt` wins; equal keeps local. This is the rule
  behind both `withNewerStatusFrom` and the `+1 ms` tie-break
  in §4.4 — they are deliberate complements, not duplicates.

## 5. Edge cases (each becomes a test; parity where pure)

| Area | Case | Kotlin behaviour |
|---|---|---|
| Completion | duration 120_999, ended = true | not complete (placeholder wins over ended) |
| Completion | duration 121_000, ended = true | complete |
| Completion | duration 0, ended = true | complete (0 is not a placeholder) |
| Completion | position 999 ms, duration 3_600_000 | not stored, not complete |
| Completion | position 1_000 ms | stored |
| Completion | percent exactly 90.0 / 89.9 | complete / not |
| Completion | credits fraction 0.85, position 88% | not complete (fraction replaces 90%) |
| Completion | credits percent 0 / NaN / 150 | fraction discarded → 90% rule |
| Completion | SimKL/MDBList playback row at 95% | not completed (provider history decides) |
| Completion | normalised 94% pulled row, reload | stays 94% (no oscillation) |
| Timestamps | equal `lastUpdated`, different positions | freshness chain decides, order-independent |
| Timestamps | delta upsert older than dirty local | local preserved, dirty kept |
| Timestamps | snapshot remote `markedAt == local` | dirty acknowledged (>=) |
| Timestamps | in-progress vs completed 999/1000/1001 ms apart | within tolerance in-progress wins; beyond, completed wins |
| Timestamps | status activity == `statusUpdatedAt`, WATCHING→COMPLETED | change emitted stamped +1 ms |
| Timestamps | compact `markedAt` 20240615123045 | decoded to epoch ms; out-of-range fields left untouched |
| Deletions | unmark via alias type (`film` vs stored `movie`) | first alias match removed |
| Deletions | delta delete for dirty key | ignored (local resurrection guard) |
| Deletions | delta delete with different-but-compatible type | stable fallback key removed |
| Deletions | library removeById across types | all type variants removed, pending-deletes recorded per key |
| Deletions | clearProgress with parent filter | only that parent's rows removed |
| Deletions | repo `remove` of payload key | only on account wipe; normal deletes are payload edits (§3) |
| Profiles | playback flush after profile switch | writes into the *session's* profile payload, not the active one |
| Profiles | stale async completion (old generation token) | dropped (no publish/persist) |
| Profiles | CW dismissed keys after marking watched | content's dismissed key removed |
| Next episode | next episode is a special (S0) | skipped; first main-season wins |
| Next episode | only specials released, never watched | first released (special) is Play target |
| Next episode | unaired next, same season, `showUnaired=false` | hidden |
| Next episode | season rollover, release in 6/7/8 days, unaired shown | shown / shown / hidden |
| Next episode | undated unavailable episode ahead | skipped (phantom) |
| Next episode | dated unavailable, releases today | surfaces from release day |
| Next episode | anime absolute numbering vs multi-season addon | global-index fallback finds seed |
| Next episode | rewatch completion behind resume position | resume kept (furthest mode) |
| Next episode | rewatch mark exactly on run's next step, newer | run advances one step |
| Next episode | mark past run's step | run rejected, canonical position decides |
| Watch history | series poster toggled with meta fetch failing | mark = no-op; unmark = series item + fully-watched cleared only |
| Watch history | episode watched counts toward fully-watched only if released main-season | unaired/special episodes don't complete the series |
| Payloads | corrupt watched/library/progress JSON | empty state, warn logged; watched > 4 Mi chars → cleared on disk |
| Payloads | progress payload with duplicate keys | newest-per-key on decode, dirty keys intersected with survivors |

## 6. Parity plan (`parity/fixtures/`)

Executed-Kotlin comparison covers **pure functions only** — the
same boundary as subtitles/addons today: verbatim Kotlin sources
compiled in the standalone harness (SHA-256 pinned in
`parity/SOURCES.sha256`), expected outputs frozen as canonical
`{input, expected}` JSON, consumed by Rust tests. Repository
singletons (Compose/flow/platform dependencies) cannot enter
the harness; their behaviour is covered by Rust tests mirroring
the `commonTest` scenarios listed per row, with `ManualClock`
and `MemoryStore`. This split is recorded in `parity/README.md`
when implementation starts, with any shim-copy exceptions
documented there as today.

New fixture dirs: `parity/fixtures/watching/`, `…/progress/`,
`…/watched/`, `…/library/`. `input` always carries the clock
values (`nowEpochMs`, `todayIsoDate`) explicitly — no harness
clock shims needed for pure fns.

| Fixtures | Kotlin entry (verbatim) | commonTest source of inputs | Rust entry |
|---|---|---|---|
| `watching/completion-*` | `isProgressComplete`, `shouldStoreProgress`, `completionFractionFor`, `isShortPlaceholderDuration` | `WatchingPoliciesTest` (16), `WatchProgressRulesTest` (32) | `is_progress_complete`, `should_store_progress`, `completion_fraction_for` |
| `watching/release-*` | `isReleasedBy`, `shouldSurfaceNextEpisode`, `releasedMainSeasonEpisodes`, `hasWatchedAllMainSeasonEpisodes`, `daysUntilExplicitRelease` | `WatchingPoliciesTest` | same-named Rust fns |
| `watching/latest-completed-*` | `latestCompletedSeriesEpisode` (both orderings) | `WatchingPoliciesTest` | `latest_completed_series_episode` |
| `watching/continuity-*` | `resumeProgressForSeries`, `continueWatchingProgressEntries`, `shouldPreferResume`, `nextReleasedEpisodeAfter`, `decideSeriesPrimaryAction`, `rewatchPlayActionFor` | `SeriesContinuityTest` (26), `RewatchPlayActionTest` (6) | same-named Rust fns (labels → action kind only) |
| `progress/identity-*` | `buildWatchProgressKey`, `resolvedProgressKey`, `newestByProgressKey`, `resolveIdentityForUpsert`, `resolveProgressForVideo`, `reconcileLocalProgressKeysWithSnapshot` | `WatchProgressIdentityTest` (24) | same-named Rust fns |
| `progress/completion-state-*` | `WatchProgressEntry.normalizedCompletion/isEffectivelyCompleted/resolveResumePosition` (needs entry model shim — hash-recorded) | `WatchProgressRulesTest` | entry methods |
| `progress/cw-selection-*` | `shouldTreatAsInProgressForContinueWatching`, `shouldUseAsCompletedSeedForContinueWatching`, `shouldReplaceProgressSnapshotEntry`, `continueWatchingEntries`, `isMalformedNextUpSeedContentId` | `WatchProgressRulesTest`, `WatchingStateTest` (8) | same-named Rust fns |
| `progress/merge-*` | `mergeWatchProgressEntriesPreservingUnsynced`, `decideWatchProgressDeltaEvent` | `WatchProgressIdentityTest`, `WatchProgressRulesTest` | same-named Rust fns |
| `progress/payload-codec-*` | `WatchProgressCodec.decodePayload/encodePayload` | `WatchProgressRulesTest` | codec fns |
| `watched/keys-*` | `watchedItemKeys`, `watchedItemKey`, `normalizeWatchedMarkedAtEpochMs`, `parseStoredWatchedKey` | `WatchedModelsTest` (3), `WatchedRepositoryTest` key tests | same-named Rust fns |
| `watched/payload-compact-*` | `compactProviderWatchedItems/expand…`, `compactExtraWatchedKeys/expand…` | `StoredWatchedPayloadTest` (5) | same-named Rust fns |
| `watched/merge-*` | `mergeWatchedSnapshot`, `acknowledgeSuccessfulWatchedPush`, `watchedItemsForSource` (pure part) | `WatchedRepositoryTest` (26) | same-named Rust fns |
| `watched/fully-*` | `calculateFullyWatchedSeriesState` inputs via `hasWatchedAllMainSeasonEpisodes` | `WatchedRepositoryTest` | same-named Rust fns |
| `library/status-rules-*` | `LibraryStatusRules.changes/initialStatus` | `LibraryStatusRulesTest` (13) | `status_changes/initial_status` |
| `library/reconcile-*` | `reconcileLibrarySnapshot/reconcileLibraryDelta` | `LibrarySyncReconcilerTest` (4), `LibraryDeltaStateTest` (6) | same-named Rust fns |
| `library/payload-codec-*` | `LibraryStoragePayloadCodec.decode/encode` | `LibraryRepositoryTest` (11), `LibraryStatusSyncTest` (13) | codec fns |
| `library/sort-*` | `sortLibraryItems`, `effectiveLibrarySortOption`, `libraryTitleSortKey/TieBreakKey` | `LibraryDisplaySettingsTest` (11) | same-named Rust fns |

Repository-level scenarios mirrored as Rust tests (not executed
Kotlin): `WatchedRepositoryTest` (toggle/mark/unmark/fully-
watched/profile isolation/oversized payload), `WatchingStateTest`,
`ContinueWatchingMarkWatchedTest` (6), `LibraryRepositoryTest`
toggle persistence, `LibraryStatusSyncTest` pending-key
bookkeeping, `WatchProgressRulesTest` repository-adjacent
cases, `ContinueWatchingEnrichmentCacheTest` stays deferred.

## 7. Implementation sequence (after approval, one step at a
time, report + stop between steps per standing instruction)

1. **Models & pure rules.** `Watching*` records, `lastSourceUrl`,
   key/alias/identity/freshness/completion/release functions
   (D1–D4 fixes), parity fixtures for `watching/` + `progress/`
   pure rows. Existing `ruvio-library` helpers replaced.
2. **Watched.** Payload codec + compaction, `WatchedRepository`
   local core, episode actions + `WatchingActions` watched-side
   orchestration, fully-watched reconciliation. Parity:
   `watched/` rows; Rust tests mirror `WatchedRepositoryTest`.
3. **Progress.** Codec, `WatchProgressRepository` local core
   (upsert/flush/external/clear/remove/lookups), identity
   reconciliation, completion cascade into watched (§4.1) via
   `WatchingActions.onProgressEntryUpdated`, source projection.
4. **Continue watching.** Domain selection + continuity
   (`decideSeriesPrimaryAction`, rewatch), CW item projection,
   preferences + dismissed keys, resume prompt. Parity:
   continuity/CW rows.
5. **Library.** Local state + repository local core, payload
   codec, status rules + automation hook, membership lookup,
   pure sort/tab projections (display-settings/repository UI
   state deferred). Parity: `library/` rows.
6. **Verification close-out.** Full workspace tests, Android
   cross-build, clock-usage grep audit (no direct `now` in new
   code), parity verify workflow green, inventory update.
   Sync wiring of the §4.5 merges is explicitly *not* this step.

Each step: `cargo check` cheap, tests at step end, Kotlin tree
untouched, fixtures regenerated only through the parity capture
workflow (never hand-edited expected values).

## 8. Decisions requested (defaults proposed — approve or amend)

- **Q1 (storage keys).** Repositories store payloads under
  `profile_scoped_key("<base>", profile_id)` with bases
  `library_payload`, `watched_payload`, `watch_progress_payload`,
  `continue_watching_preferences_payload` — *but* Phase 2's
  importer writes legacy data under `library_`/`watched_`/
  `watch_progress_` prefixes. **Proposed:** step 2 begins by
  verifying the exact imported key names against
  `migration.rs` mappings and either (a) reads the
  migration-produced key as the payload key, or (b) adds a
  one-time key migration in the repository load path. Pick (a)
  if names compose cleanly; never silently drop imported data.
- **Q2 (dates).** `todayIsoDate` is supplied by the composition
  root (shell local offset + injected clock; UTC in tests).
  `localStartOfDayEpochMs` deferred until a Phase 3+ consumer
  needs it.
- **Q3 (sources).** Nuvio-sync source only in Phase 3; provider
  snapshot maps and per-source fully-watched/extra-key sets are
  carried in payloads but only the Nuvio entries are populated.
  Trakt/SimKL/MDBList adapters belong to their provider phases.
- **Q4 (enrichment).** `ContinueWatchingEnrichmentCache` and
  metadata projection deferred to Phase 4; CW projection uses
  stored entry fields only.
- **Q5 (labels).** Continuity returns action kind + episode +
  resume position; localized Play/Resume/Up-Next/Watch-Again
  strings are shell/UI concerns. Parity fixtures compare the
  non-label fields.
- **Q6 (display settings).** Pure sort/projection functions are
  ported (step 5, parity); the settings repository/state is
  deferred with the UI.

## 9. Non-goals respected

No sync implementation, no provider adapters, no metadata
fetching, no UI, no addon events, no new dependencies, no
Kotlin changes, no Phase 4+ modules. Release blockers RB-1/RB-2
are recorded, not solved, by this phase.
