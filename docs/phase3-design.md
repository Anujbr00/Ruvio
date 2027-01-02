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
  Per direction, **UI design is skipped wholesale in this phase**:
  UI files are inventoried in §2 only to mark them excluded; no
  screen or UI-state design is made here. UI is handled
  separately, later.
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
| `WatchedRepository.kt` | `ensureLoaded/preload/onProfileChanged/clearLocalState/readStoredPayload/loadFromDisk/activateSource/pullFromServer/forceSnapshotRefresh/refreshForSource/applyWatchedDeltaEvents/toggleWatched/markWatched/markWatchedFromPlaybackCompletion/markWatchedLocally/unmarkWatchedLocally/unmarkWatched/isWatched/isFullyWatchedSeries/reconcileSeriesWatchedState/reconcileFullyWatchedSeriesState/calculateFullyWatchedSeriesState/updateFullyWatchedSeries*/isWatchedSourceOperationCurrent/watchedItemsForSource/replaceWatchedItemsForSource/mergeWatchedSnapshot/acknowledgeSuccessfulWatchedPush/effectiveWatchedSource/shouldRestoreWatchedPayload (≤ 4 Mi chars, oversized → discarded empty in memory; Kotlin overwrites stored `""` at `:235`, Ruvio preserves + blocks sync — step-3 amendment)` | Missing — local core step 2; source activation/provider refresh/remote push deferred |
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
  decision **Q1** below. Payload round-trips must preserve
  **unknown fields** at payload and member level (serde flatten
  catch-alls on the payload/member structs), not only known
  provider fields — a decode→persist cycle must never drop data
  written by a newer Kotlin build (guarded by the §6.1
  round-trip assertions). Corrupt payload decode → empty default
  (Kotlin `runCatching…getOrDefault`), plus a `tracing` warn;
  watched payload > 4 Mi chars is discarded to empty in-memory
  state (`shouldRestoreWatchedPayload`, `WatchedRepository.kt:115,117-118,234-237`).
  **Ruvio safety divergence (step-3 amendment, Part A hardening):**
  Kotlin overwrites the oversized stored value with `""` on load
  (`:235`); Ruvio instead preserves the original stored value
  verbatim. While unreadable, repository edits return an error and
  apply nothing (never silently suppressed), and the sync client
  refuses watched/progress pushes by inspecting the persisted
  payloads directly in its gate — so the block holds after a
  restart before any repository has loaded them. The same
  preserve-and-block rule applies to corrupt watched/progress
  payloads (Kotlin corrupt path `:238-240` already avoids the
  load-time write-back; Ruvio adds the edit-error/sync block).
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
| Payloads | corrupt watched/library/progress JSON | empty state, warn logged; original stored value preserved, edits return an error and apply nothing, sync blocked while unreadable (sync gate inspects the persisted payloads directly, pre-load included). Watched > 4 Mi chars: same (Ruvio divergence — Kotlin overwrites with `""` at `WatchedRepository.kt:235`) |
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

### 6.1 Import-through-repositories test (required gate)

A test that imports **real-shaped Kotlin payloads** through the
Phase 2 importer and loads them through the new repositories,
using the correct profile keys (whatever Q1/Appendix A settles —
the test never hand-copies payloads under repo-chosen keys, so it
pins importer↔repository key agreement):

- **Location/shape:** `crates/ruvio-library/tests/import_repositories.rs`,
  run against all three store impls (Memory, JsonFile, SQLite via
  the existing test harness), repositories constructed over the
  import target wrapped as in `ruvio-app::open`. Grows per step:
  watched assertions land step 2, progress step 3, library step 5;
  it gates completion of each.
- **Fixture:** a legacy dir with `<prefs_file>.json` files whose
  root object maps Kotlin prefs keys to payload JSON *strings*
  (the SharedPreferences shape the importer consumes):
  - `nuvio_library.json`: `library_payload_1` → `StoredLibraryPayload`
    (items with Kotlin field names/`encodeDefaults` shape,
    `pendingUpsertKeys: [{content_id, content_type}]`,
    `snapshotVersion: 1`) and `library_payload_2` → a different item
    (profile-isolation control).
  - `nuvio_watched.json`: `watched_payload_1` → `StoredWatchedPayload`
    (a movie item, an S1E2 episode item, one compact-timestamp
    legacy row, `fullyWatchedSeriesKeys: ["series:<id>:-1:-1"]`,
    `dirtyWatchedKeys`, and a `providerPayloads` entry with a
    provider item that must survive untouched — Q3).
  - `nuvio_watch_progress.json`: `watch_progress_payload_1` →
    `StoredWatchProgressPayload` (in-progress and completed entries,
    one with an opaque server `progressKey`, `dirtyProgressKeys`,
    delta cursor fields).
- **Flow:** `import_legacy_dir` → construct profile-1 (and
  profile-2) repositories → assert through normal APIs only:
  library `is_saved`/status/`savedAt` preserved and profile 2 sees
  only its own item; watched `is_watched` true for the movie and
  the episode (including via an alias type spelling),
  fully-watched series true, compact timestamp normalised;
  progress `progress_for_video`/`resume_entry_for_series`/
  `continue_watching` correct, dirty keys intact. Then mutate via
  the repositories (mark watched, upsert progress, toggle library
  off), **restart** (drop + reopen file/SQLite stores), re-assert,
  and re-run the importer: repository edits must win (manifest
  dirty protection) and the toggled-off item must stay deleted.
  Profile 3 (absent payloads) loads empty. Finally assert the
  provider watched payload survived a decode→persist→reload cycle
  byte-for-byte at field level (read back raw via the store in the
  test — the one deliberate non-API read, guarding Q3), and that
  legacy source files are byte-identical throughout.

### 6.2 Rust-only repository tests (not execution-compared)

Every test below mirrors the cited Kotlin line(s). Expected
values are derived from reading Kotlin; the Kotlin is **not
executed** for these (repository singletons depend on
Compose/flows/platform, outside the parity harness closure).
Each such test carries a module comment
`NOT execution-compared — mirrors <file>:<line>`.
Execution-compared: **No** for every row.

| Proposed Rust test | Mirrors (Kotlin) | Behaviour |
|---|---|---|
| `watched_mark_unmark_toggle_and_batch_timestamp` | `WatchedRepository.kt:757,772,813` | toggle dispatches mark/unmark; one batch timestamp overwrites caller timestamps |
| `watched_unmark_first_alias_match` | `WatchedRepository.kt:897,910-916`; `WatchedModels.kt:97,103` | unmark removes the first alias key present |
| `watched_fully_series_ignores_specials_unavailable` | `WatchedRepository.kt:1035`; test `WatchedRepositoryTest.kt:87` | fully-watched needs all released main-season episodes watched-or-completed |
| `watched_oversized_payload_preserved_and_sync_blocked` | `WatchedRepository.kt:115,117-118,234-237`; test `WatchedRepositoryTest.kt:18` (**as amended**: Kotlin overwrites with `""` on load at `:235`; Ruvio preserves the original value, edits while unreadable return an error and apply nothing, and the sync gate blocks pushes by inspecting the persisted payload — safety divergence) | >4 Mi chars → empty state, stored value preserved across loads, edits error, sync blocked (incl. after restart, pre-load) |
| `watched_corrupt_payload_preserved_and_sync_blocked` | `WatchedRepository.kt:238-240` (corrupt → empty, no write-back) + same Ruvio preserve/block rule | corrupt JSON → empty state, original preserved, edits error, sync blocked (incl. after restart, pre-load) |
| `watched_provider_snapshots_isolated_and_preserved` | `WatchedRepository.kt:723,731-745`; test `WatchedRepositoryTest.kt:244` | provider items never leak into Nuvio source; payload round-trips (§6.1) |
| `playback_completion_mark_skips_tracker_mirror` | `WatchedRepository.kt:789-794`; test `WatchedRepositoryTest.kt:222` | completion marks carry tracker-skip |
| `poster_toggle_meta_missing_paths` | `WatchingActions.kt:29` | meta-null / no-released-episodes branches (§4.1) |
| `episode_toggle_clears_progress_both_directions` | `WatchingActions.kt:95` | mark and unmark both clear the episode's progress |
| `cw_mark_watched_guards` | `WatchingActions.kt:188,227`; tests `ContinueWatchingMarkWatchedTest.kt:43,54,59` | cloud items never; unaired next-up never; conversions correct |
| `progress_upsert_thresholds_and_completion` | `WatchProgressRepository.kt:1363,1385` | store gate, placeholder, credits fraction (pure parts also parity, §6) |
| `progress_completed_upsert_and_cascade` | `WatchProgressRepository.kt:1408,1482`; `WatchingActions.kt:161` | completed→position=duration at upsert; cascade marks watched |
| `progress_apply_external_only_when_fresher` | `WatchProgressRepository.kt:1225-1232` | stale/equal external rows skipped |
| `progress_clear_remove_scoping` | `WatchProgressRepository.kt:1241,1245,1280` | video-id clearing vs content/season-scoped removal |
| `progress_non_active_profile_upsert` | `WatchProgressRepository.kt:1421,1491` | flush for another profile writes that profile's payload |
| `progress_normalized_94_survives_reload` | `WatchProgressModels.kt:136` | persist→reload keeps 94% (no 94↔100 oscillation) |
| `library_toggle_pending_keys` | `LibraryLocalState.kt:268,278`; `LibraryRepository.kt:336` | toggle moves keys between pending upsert/delete sets |
| `library_save_saved_at_and_initial_status` | `LibraryRepository.kt:337-339,365`; `LibraryLocalState.kt:448` | `savedAt=now`, status materialised per `withLocalStatus` |
| `library_remove_by_id_across_types` | `LibraryLocalState.kt:299` | all type variants removed, per-key pending deletes |
| `library_automation_once_token_guard` | `LibraryStatusAutomation.kt:22,28`; `LibraryRepository.kt:580` | run-once equals debounced flow result; stale token dropped |
| `library_profile_switch_discards_stale` | `LibraryLocalState.kt:136` | `beginProfileLoad` generation invalidates prior writes |
| `progress_effective_source_forced_nuvio_pref_untouched` | `TrackingSources.kt:41-49` **as modified by Q3 approval decision** (divergence, not execution-compared) | effective source is Nuvio even with imported provider credentials; stored preference value is never overwritten (pure assertion step 1; persistence assertion when the progress repository lands step 3) |
| `cw_preferences_defaults_and_dismissed_keys` | `ContinueWatchingPreferencesRepository.kt:16-31,184,197` | defaults (§4.3); normalisation = trim, drop blanks, strip after `|` |
| `cw_dismissed_cleared_on_mark_and_completion` | `WatchedRepository.kt:777-779`; `WatchProgressRepository.kt:1459-1461`; `ContinueWatchingPreferencesRepository.kt:184` | episode marks and completed series upserts clear the content's dismissed key |
| `resume_prompt_lifecycle` | `ResumePromptRepository.kt:14,19,24` | entered/exited-normally/consume semantics |

### 6.3 Saved watched keys — statement and handling

**Do any saved bare `type:id` watched keys exist? No** — not in
Kotlin-persisted data, and not in anything current Rust persists:

- Kotlin stores watched *items as fields* (`StoredWatchedPayload.items:
  List<WatchedItem>`, `StoredWatchedPayload.kt:44-56`); map keys are
  derived on load through `watchedKey`, which always emits
  `type:id:season:episode` with `-1` per absent coordinate
  (`WatchingPolicies.kt:21-27`; test expectation
  `"movie:tt1:-1:-1"`, `WatchedRepositoryTest.kt:70`).
- Every persisted watched *key set* is also full-format:
  fully-watched keys are built with `watchedItemKey(type, id)`
  (`WatchedRepository.kt:1057`), dirty keys are map keys,
  expanded sibling keys are rebuilt via `watchedItemKey`
  (`WatchedBadgeBulkResolver.kt:171-175`), and the parsers
  require ≥4 colon-separated parts with integer tail
  (`StoredWatchedPayload.kt:207`, `WatchedBadgeBulkResolver.kt:156-166`).
- Current Rust writes no watched keys anywhere: `watched_key`
  (`crates/ruvio-models/src/library.rs:121`) is used only
  in-memory by `ruvio-library` helpers and the `ruvio-sync`
  merge placeholders (`crates/ruvio-sync/src/engine.rs:184-191`);
  no repository, fixture or seed data persists watched keys.

**Handling after the format change (step 1, D1):** nothing
needs migration and **no rewrite/normalisation step is
performed** (removed by decision at approval: no bare keys
exist, and ids containing colons — `tmdb:123`, `mal:49233` —
make bare-key parsing too easy to misread). Lookup paths
generate only full-format keys; persisted sets are read as-is.
The hypothetical Kotlin behaviour for a bare key (dropped by
compaction, `StoredWatchedPayload.kt:120-123`) is unreachable
in data any shipped build has written, and Ruvio simply never
produces such keys. (If a future data source ever does, it
must be handled by an explicit, tested migration — not a
silent rewrite.) Two lookalike keyspaces are
**not** watched keys and stay unchanged: library item keys are
bare `type:id` by design (`LibraryLocalState.kt:455`), and
progress keys are the `parentMetaId_s{S}e{E}` identity (§4.2).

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
   preferences + dismissed keys, resume prompt — **plus the
   importer mappings** for `nuvio_continue_watching_preferences`
   and `nuvio_resume_prompt` (`""` prefix, Q1-A) with an importer
   test (unmapped → incomplete before; mapped → complete after),
   per the Appendix A Q1 obligation. Parity: continuity/CW rows.
   *(Landed step 4, incl. the already-migrated-install rerun test:
   newer Ruvio edits win over re-imported legacy CW/resume values.)*
5. **Library.** Local state + repository local core, payload
   codec, status rules + automation hook, membership lookup,
   pure sort/tab projections (display-settings/repository UI
   state deferred). Parity: `library/` rows.
   *(Landed step 5: `LibraryRepository` local core with the
   unreadable-payload rule extended to library — corrupt stored
   payloads are preserved verbatim, edits return
   `PayloadUnreadable`, and the sync client refuses library
   pushes/deletes by inspecting the persisted payload directly.
   Status automation landed as `run_status_automation_once`
   (incl. the `statusUpdatedAt + 1ms` tie-break tests on
   `ManualClock`); §6.1 library import assertions landed in
   `import_repositories.rs`. Pure display functions were already
   ported in step 1; step 5 added the missing
   `local_library_status_sections` projection. Sync pull/push/
   delta application remains deferred.)*
6. **Verification close-out.** Full workspace tests, Android
   cross-build, clock-usage grep audit (no direct `now` in new
   code), parity verify workflow green, inventory update.
   Sync wiring of the §4.5 merges is explicitly *not* this step.
   *(Landed step 6 — Phase 3 close-out: full workspace green
   incl. the Android cross-build job; clock audit clean for
   Phase-3 code (sole `SystemTime::now()` is the pre-existing
   Phase-2 migration-salt entropy seed); parity capture green.
   Inventory, D1–D7 coverage map, executed-vs-mirrored statement
   and remaining blockers: §7.1 below.)*

Each step: `cargo check` cheap, tests at step end, Kotlin tree
untouched, fixtures regenerated only through the parity capture
workflow (never hand-edited expected values).

### 7.1 Phase 3 close-out inventory (step 6)

Verification: full workspace tests green (324/0/0 at close-out),
Android cross-build job green, parity capture green, clock grep
audit clean for Phase-3 code (the only `SystemTime::now()` is the
pre-existing Phase-2 migration-salt entropy seed in
`migration.rs`; all domain time flows through the injected
`Clock`/`ReleaseContext`/explicit epoch-ms inputs).

**Done.**

- *Models & pure rules (step 1):* `Watching*` records,
  `lastSourceUrl`, watched-key format (D1), completion rules
  (D2), identity/freshness comparators (D4), release-date
  policies, series continuity (resume/next-episode/rewatch/
  primary-action kind, Q5), library item key, status rules,
  snapshot/delta reconcilers, `extra`-flatten forward-compat on
  all stored payloads, display sort/projection/codec (Q6-A).
- *Watched (step 2):* payload codec + compaction (provider/
  extra/alias groups, `parseStoredWatchedKey`), repository local
  core (batch mark/unmark/toggle, alias-aware lookups,
  fully-watched incl. specials/unavailable exclusion), episode
  release filtering + playback ids, watching-actions watched
  side.
- *Progress (step 3):* codec (decode normalization,
  newest-per-key, dirty ∩ survivors, 94% preservation),
  repository local core (upsert/flush/external/clear/remove/
  lookups, non-active-profile flush, 5 s write dedup), completion
  cascade to watched, forced Nuvio source (Q3; provider
  payloads preserved untouched).
- *Continue watching (step 4):* CW projection (completed seeds,
  release alerts, anime global-index fallback), preferences
  repository + dismissed keys + clear hooks, resume-prompt
  repository, mark-watched guards, importer mappings for CW
  preferences + resume prompt (Q1-A `""` prefix).
- *Library (step 5):* repository local core (save/toggle/remove/
  status changes), `completeProfileLoad` pending-key filtering,
  `run_status_automation_once` incl. the `statusUpdatedAt + 1ms`
  tie-break, local status sections.
- *Unreadable-payload rule (steps 2–5):* watched/progress/library
  preserve original bytes, edits return `PayloadUnreadable`,
  sync gate inspects persisted payloads directly (post-restart,
  pre-load).
- *Gates:* §6.1 import-through-repositories (all three store
  impls, profile isolation, unknown-field survival,
  edit-wins-on-rerun), all §6.2 mirrored repository tests, §5
  edge cases (parity where pure, repository tests otherwise —
  incl. multi-type `library_remove_by_id_across_types` added at
  close-out).

**Deferred (named later phase).**

- *Sync phase:* pull/push/delta application (library
  `applyServerItems`/`applyDeltaEvents`, progress
  `mergeWatchProgressEntriesPreservingUnsynced` +
  `decideWatchProgressDeltaEvent`, `LibrarySyncPaging`, push
  jobs/ack wiring), §4.5 merge wiring, D7 placeholder rework.
- *Tracker/provider phases:* Trakt/SimKL/MDBList adapters and
  projections (`TraktWatchedProjection`), provider sibling map,
  source coordinator/transitions, membership-apply routing.
- *Phase 4:* `ContinueWatchingEnrichmentCache`,
  `WatchProgressMetadataProjection` (Q4).
- *UI phase:* display-settings repository object (Q6),
  `LibraryListManagementController`, `LibraryProviderOrders`,
  tracking-removal confirmation, addon library events,
  badge/label localization (fallback strings used in core).

**Not started (no phase assigned yet).**

- `EpisodeShuffleRepository` (shuffle resume; the resume
  prompt's shuffle branch stays a caller-supplied hint).
  **Update at Phase 3 close (2027-01-01):** assigned to the
  backlog as BL-1 with proposed phase 4.5 (see
  `docs/backlog.md`).
- Account-wipe wiring (`clear_local_state` is ported; the shell
  hook is not) and `localStartOfDayEpochMs` (Q2: no consumer).

**D1–D7 coverage (§2.5).**

- D1 watched-key format — parity `watching_watched_key_parity`;
  models boundary test (`movie:tt1:-1:-1`).
- D2 completion rules — parity `progress_store_complete_parity`;
  models boundary test (placeholder beats ended; credits
  fraction replaces 90%; fraction filtering).
- D3 resume semantics — parity `progress_resume_entry_parity`,
  `watching_resume_for_series_parity`,
  `progress_resume_position_parity`; §6.1 resume assertions.
- D4 identity/freshness — parity `progress_identity_keys_parity`,
  `progress_fresher_parity`, `progress_newest_by_key_parity`,
  `progress_identity_upsert_parity`,
  `progress_reconcile_keys_parity`; unit
  `progress_apply_external_only_when_fresher`.
- D5 status rules — parity `library_status_changes_parity`,
  `library_initial_status_parity`; step-5 automation tests.
- D6 CW selection — parity
  `watching_continue_watching_selection_parity`,
  `progress_continue_watching_parity`; unit
  `cw_mark_watched_guards` + CW projection tests.
- D7 sync merges — no Phase-3 test by design: verified at
  close-out by grep audit (`merge_*` defined/used only inside
  `ruvio-sync`'s engine + its own test; zero callers in
  `ruvio-library`/`ruvio-app`). Sync phase reworks them.

**Executed-Kotlin comparison.** Compared by executing verbatim
Kotlin in the parity harness (42 Rust parity tests over frozen
fixtures): watching policies/completion/release/latest-completed/
continuity/rewatch/decide-action/watched-key/playback-id;
progress identity/fresher/newest/resume/CW-selection/
snapshot-replace/normalize/resume-position/resolve-for-video/
store-complete/decode-migration; watched aliases/compaction/
compact-timestamp/merge-snapshot/merge-acknowledge; library item-key/status-changes/
initial-status/snapshot+delta-reconcile/sort/display-codec/
vertical-projection. **Not** execution-compared (mirrored by
reading Kotlin with `ManualClock`/`MemoryStore`): all repository
behavior (§6.2), the §6.1 import flow, the sync gate, CW
preferences/resume-prompt repositories, the
library payload codec beyond round-trip + §6.1 coverage, and
the Q3 forced-source rule (approved divergence).

**Remaining release blockers** — see `docs/release-blockers.md`
(RB-1 secure OS secret storage; RB-2 SharedPreferences
extraction), plus: 14 legacy stores still unmapped (user-data
stores need their own import steps); full sync wiring is a
later phase (the migration gate protects data meanwhile).
Store assessments recorded at close-out:
`nuvio_member_access` holds only server-derived cache
(`StoredMemberAccess{userId,tier,entitlements}` written by
`MemberAccessRepository.saveRemote` from RPC
`get_my_member_access`; background catalog/images are
server assets in OS-evictable `cacheDir`) — recreatable, and
**declared droppable at Phase 3 close (2027-01-01,
user-approved)**: moved from `UNMAPPED_STORES` to
`DROPPABLE_STORES` with justification in `migration.rs`
(no other mappings changed; `SubtitleFontStorage` below is
unaffected). `SubtitleFontStorage`
holds *user-imported* font bytes (`filesDir/subtitle-fonts/`,
written by `SubtitleFonts.import` from the system document
picker) — **not** recreatable and **not** droppable as-is; it
needs a binary-aware import mapping or explicit user-consented
discard in a later step.

## 8. Decisions requested (defaults proposed — approve or amend)

Full options, supporting Kotlin lines and data-risk analysis for
each question: Appendix A.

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
  **Approved change:** Ruvio's *effective* source is forced to
  Nuvio even when imported provider credentials exist, and the
  stored source preference must **not** be overwritten with the
  effective value (tested — Appendix A, Q3).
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

## Appendix A — Q1–Q6 evidence

Each decision: options, proposed default, supporting Kotlin
lines, and risk to existing/imported data.

### Q1 — Storage payload keys vs importer-produced keys

**Facts.** Kotlin keys: `library_payload_<id>`
(`LibraryStorage.android.kt:7-8`), `watched_payload_<id>`
(`WatchedStorage.android.kt:7-8`), `watch_progress_payload_<id>`
(`WatchProgressStorage.android.kt:7-8,17`), CW preferences via
`ProfileScopedKey.of("continue_watching_preferences_payload")`
(`ContinueWatchingPreferencesStorage.android.kt:18`;
`ProfileScopedKey.kt:7-8`). The Phase 2 importer writes dest
keys as `"{prefix}{key}"` (`migration.rs:773`) with prefixes
`library_` / `watched_` / `watch_progress_` (`migration.rs:250,269,270`),
so imported payloads land at `library_library_payload_<id>`,
`watched_watched_payload_<id>`,
`watch_progress_watch_progress_payload_<id>`. CW-preferences and
resume-prompt files are currently **unmapped**
(`migration.rs:277,282,289`) — not imported at all today.

- **A. Repositories adopt importer-produced keys as canonical**
  (double-prefixed for the three mapped stores; add `""`-prefix
  mappings for CW prefs/resume prompt when steps 2–4 land, giving
  them exact Kotlin keys). *Proposed default, approved.*
  **Approved obligation:** CW preferences
  (`nuvio_continue_watching_preferences`) and resume-prompt data
  (`nuvio_resume_prompt`) **must be mapped in the importer when
  their repositories land (step 4)**, moving out of
  `UNMAPPED_STORES` (`migration.rs:277,282,289`); until then
  they stay unmapped and **migration must not be marked
  complete** while they are left out (a legacy dir containing
  them imports as `incomplete` — remains the behaviour until
  the step-4 mappings land, with an importer test alongside).
- **B. Clean repo keys + one-time adoption copy** from the
  importer keys on first load. Cleaner names; creates two copies
  that diverge — importer reruns keep rewriting the legacy copy
  (then ignored), source changes stop propagating after adoption,
  and a payload-key wipe could resurrect the legacy copy.
- **C. Change importer prefixes to `""`** so fresh imports land
  on clean keys (+ B-style fallback for already-imported data).
  Cleanest end state, but edits shipped Phase 2 code, strands
  existing double-prefixed keys as manifest-foreign (reruns
  never clean them), and still needs the fallback — most moving
  parts for a cosmetic win.

**Data risk:** A — none (reads exactly where the importer wrote;
manifest ownership and repository writes share one key, so
tombstones/dirty-hash protection compose). B — medium
(dual-copy divergence, §6.1 restart+rerun assertions exist
precisely to catch this). C — medium-high for existing dev
installs (orphaned keys) unless the fallback is permanent.

### Q2 — `todayIsoDate` / timezone handling

**Facts.** `todayIsoDate()` is the *local* date
(`CurrentDateProvider.android.kt:7`, system zone at :9-15).
Released-by checks use exact instants (date-only = UTC midnight,
zoned = exact, naive = viewer zone), and only `daysUntil…`
consumes `todayIsoDate`
(`EpisodeReleaseDateParser.kt:48-63`; `WatchingPolicies.kt:76-84,86-126,128-133`).
Kotlin itself injects the conversion: `localDateAtEpochMs`
defaults to the platform expect object
(`EpisodeReleaseDateParser.kt:17-20,55-63`;
`EpisodeReleaseDatePlatform.kt:3-7`). `localStartOfDayEpochMs`
has **no consumers** in commonMain today.

- **A (proposed).** Mirror Kotlin: composition root injects
  `todayIsoDate` + `localDateAt(epochMs)` (shell timezone,
  DST-correct) next to the `Clock`; pure functions take both as
  parameters exactly as Kotlin signatures do; tests inject UTC.
  `localStartOfDayEpochMs` deferred until a consumer exists.
- **B. UTC-only in core.** No tz plumbing; `daysUntil` rollover
  window and zoned-timestamp local dates can differ by one day
  near local midnight (release-day surfacing off by a day).
- **C. `chrono-tz` in core.** Exact zone names/DST, but a new
  dependency plus tz-data upkeep, and the shell must still
  supply the correct zone.

**Data risk:** none under any option — dates are recomputed per
call, nothing date-derived is persisted. Risk is behavioural
parity only (B), or dependency weight (C).

### Q3 — Provider sources (Trakt/SimKL/MDBList) in Phase 3

**Facts.** Kotlin's default source is **TRAKT**, not Nuvio
(`TrackingSources.kt:27-28`), with unauthenticated fallback to
`NUVIO_SYNC` (`TrackingSources.kt:41-49`). Projection is a pure
either/or (`WatchProgressSourceProjection.kt:5-13`); watched
state is per-source maps/sets
(`WatchedRepository.kt:723,731-745`;
`StoredWatchedPayload.kt:34-56` provider payloads).

- **A (approved).** Nuvio source active only; provider payload
  shapes carried and round-tripped untouched; port the pure
  `effectiveWatchProgressSource` fallback so Phase 4 flips one
  switch. Provider *data already in an imported payload* stays
  invisible until its provider phase — preserved, not lost.
  **Approved change (overrides Kotlin's fallback rule):**
  Ruvio's effective source is **forced to Nuvio even if
  imported provider credentials exist** — Kotlin would honour
  an authenticated TRAKT preference (`TrackingSources.kt:41-49`)
  — and the **stored preference must not be overwritten** with
  the effective value: repositories/persistence keep the stored
  pref verbatim and apply the forcing only at read/projection
  time (tested: pure effective-source assertion in step 1;
  stored-pref-untouched persistence assertion with the progress
  repository in step 3, §6.2). This makes the effective-source
  function a documented Rust-only divergence, excluded from
  parity fixtures.
- **B. A + project imported provider snapshots** (selectable
  source over static payloads, no refresh). More faithful to
  imported Trakt-era data; adds source-selection state now for
  data no Phase 3 code can refresh.
- **C. Implement providers now.** Rejected: needs auth/provider
  phases (4/6), outside Phase 3 scope.

**Data risk:** A/B zero *if* payload structs include every
provider field — the one real hazard is serde decode→encode
dropping omitted fields on first persist, which is why §6.1
asserts provider-payload round-trip. C's risk is scope, not data.

### Q4 — Continue-watching enrichment cache & metadata projection

**Facts.** The cache is a derived snapshot store keyed by
profile+source (`ContinueWatchingEnrichmentCache.kt:79,210-219`),
written only after meta enrichment (`saveSnapshots` generation
guard, :107+; callers `HomeScreen.kt:396,407,2111,2116`, readers
`CalendarRepository.kt:144-147`), and cleared on profile/source
change (`WatchProgressRepository.kt:455`). Its prefs file is
unmapped in the importer today (`migration.rs:281`), so legacy
cache data is not imported regardless.

- **A (proposed).** Defer cache + metadata projection to Phase 4
  (they are only meaningful once meta fetching exists); CW
  projection uses stored entry fields.
- **B. Port the storage-only cache now.** Possible (pure
  get/save/invalidate + generation), but nothing in Phase 3
  computes or displays its contents (UI + home/calendar are
  later), so it would store imported snapshots nobody reads.
- **C. Drop permanently.** Phase 4 recomputes from
  progress+watched; loses only the cold-start shortcut.

**Data risk:** A/C — none to user data (cache is derivable from
progress/watched/meta; worst case CW enriches on first Phase 4
run). B — stale-snapshot risk if any invalidation path is
missed (deleted progress resurrecting as next-up cards).

### Q5 — Localized action labels

**Facts.** `decideSeriesPrimaryAction` embeds a ready-made
`label: String` (`WatchingModels.kt:50`, built at
`SeriesContinuity.kt:204,472-484`) via Compose-resource-backed
helpers (`LocalizedUiText.kt:100-127`: `getString(Res.string…)`
with English `resourceString` fallbacks). Labels are computed
on demand and never persisted.

- **A (proposed).** Core returns action kind
  (Play/Resume/UpNext/WatchAgain) + episode + resume position;
  wording is shell/UI. Parity fixtures compare non-label fields
  (documented exclusion, same pattern as subtitles).
- **B. English label strings in core.** Fixtures could compare
  labels, but core then owns copy that the shell must override
  per-locale — duplication and drift risk.
- **C. Resource keys in core.** Middle ground; still couples
  core to UI resource naming for zero behavioural gain.

**Data risk:** none under any option (nothing persisted).
Risk is parity coverage (A excludes label text) vs duplication
(B/C).

### Q6 — Library display settings (pure functions vs repository)

**Facts.** Pure sort/projection/codec functions
(`LibraryDisplaySettings.kt:125,133,143,188,198,312,322`) sit
above a `StateFlow` repository object (:40, load :89, persist
:94) backed by `nuvio_library_display_settings` /
`library_display_settings_payload_<id>`
(`LibraryDisplaySettingsStorage.android.kt:7-9,17-23`). The
importer already maps that file (`migration.rs:249`), landing
the payload at `library_library_display_settings_payload_<id>`
(Q1). Per direction, UI is skipped wholesale this phase.

- **A (proposed).** Port the pure functions now (parity
  `library/sort-*`); repository/state deferred with the later
  UI work. Imported settings payload stays untouched at its
  importer key until then — nothing overwrites it.
- **B. Port the repository too** (RwLock state, setters,
  persist). Small and pattern-consistent, but it is UI state
  with no UI consumer in this phase.
- **C. Defer everything** including sorting. Loses parity
  coverage for sorting that is pure and testable today.

**Data risk:** cosmetic only (layout/sort/filter prefs).
A — none. B — if it read a clean key instead of the Q1 importer
key, imported settings would silently reset to defaults
(annoying, not destructive). C — none.
