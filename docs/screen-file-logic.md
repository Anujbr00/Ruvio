# Screen-file logic — decision draft

Status: **DRAFT, not approved.** Written per Ruvio build plan v3
("Screen-file logic": decide file by file, in writing, before Phase 1).

Inventory method: every `.kt` file under
`composeApp/src/commonMain/kotlin/com/nuvio/app/features/` whose filename
contains Screen, Section, Component or Page (case-insensitive), with
gross line counts (`wc -l`). Plan baseline says ~23,783 lines of *logic*
sit inside such files (NuvioDesktop HEAD 2026-12-30, counting method
unstated); gross lines here are 45,450 across 92 files, so roughly half
the file mass is logic by the plan's estimate.

Decision key: **K** keep in Kotlin (rendering/navigation/platform glue),
**R** logic moves to Rust core (`ruvio-app` services / `ruvio-ui`),
**S** split at the named seam. `core/ui` files (3 files, 959 lines) are
listed separately at the end; they are UI primitives, default K.

Architecture premise (build plan): Compose stays the UI on Android/iOS,
Rust owns state/services; therefore rendering stays K on both shells,
shared state machines and selection/orchestration go R.

Totals (features): 92 files, 45450 lines. core/ui: 3 files, 959 lines.

## addons (1 files, 816 lines)

| File | Lines | Decision |
|---|---:|---|
| `addons/AddonsScreen.kt` | 816 | **S** — list UI K; enable/order/install logic → R |

## auth (2 files, 1387 lines)

| File | Lines | Decision |
|---|---:|---|
| `auth/AuthScreen.kt` | 1190 | **S** — form K; device-flow state machine → R |
| `auth/DeviceLinkAuthSection.kt` | 197 | **K** — default — UI file, pending per-file read |

## calendar (1 files, 206 lines)

| File | Lines | Decision |
|---|---:|---|
| `calendar/CalendarScreen.kt` | 206 | **K** — browse UI; filtering → R only if shared |

## catalog (1 files, 438 lines)

| File | Lines | Decision |
|---|---:|---|
| `catalog/CatalogScreen.kt` | 438 | **S** — grid K; pagination state → R |

## collection (3 files, 3481 lines)

| File | Lines | Decision |
|---|---:|---|
| `collection/CollectionEditorScreen.kt` | 2610 | **S** — editor K; CRUD/order → R |
| `collection/CollectionManagementScreen.kt` | 421 | **S** — list K; collection ops → R |
| `collection/FolderDetailScreen.kt` | 450 | **S** — grid K; folder contents logic → R |

## details (12 files, 6472 lines)

| File | Lines | Decision |
|---|---:|---|
| `details/MetaDetailsScreen.kt` | 2718 | **S** — hero/episodes K; section assembly + season/episode state → R |
| `details/MetaScreenSettingsRepository.kt` | 500 | **R** — persistence logic, storage-backed |
| `details/MetaScreenSettingsStorage.kt` | 6 | **R** — persistence logic, storage-backed |
| `details/PersonDetailScreen.kt` | 1236 | **K** — presentational; data already service-side |
| `details/TmdbEntityBrowseScreen.kt` | 666 | **K** — browse grid |
| `details/components/DetailAdditionalInfoSection.kt` | 117 | **K** — default — UI file, pending per-file read |
| `details/components/DetailCastSection.kt` | 253 | **K** — default — UI file, pending per-file read |
| `details/components/DetailCommentsSection.kt` | 295 | **K** — default — UI file, pending per-file read |
| `details/components/DetailPosterRailSection.kt` | 134 | **K** — default — UI file, pending per-file read |
| `details/components/DetailProductionSection.kt` | 146 | **K** — default — UI file, pending per-file read |
| `details/components/DetailSection.kt` | 51 | **K** — default — UI file, pending per-file read |
| `details/components/DetailTrailersSection.kt` | 350 | **K** — default — UI file, pending per-file read |

## downloads (1 files, 493 lines)

| File | Lines | Decision |
|---|---:|---|
| `downloads/DownloadsScreen.kt` | 493 | **S** — list K; queue/retry/resume policy → R |

## home (6 files, 4670 lines)

| File | Lines | Decision |
|---|---:|---|
| `home/HomeScreen.kt` | 2364 | **S** — rows/hero K; section assembly, hero rotation → R |
| `home/components/HomeCatalogSection.kt` | 94 | **K** — default — UI file, pending per-file read |
| `home/components/HomeCollectionRowSection.kt` | 215 | **K** — default — UI file, pending per-file read |
| `home/components/HomeContinueWatchingSection.kt` | 1336 | **K** — default — UI file, pending per-file read |
| `home/components/HomeHeroSection.kt` | 649 | **K** — default — UI file, pending per-file read |
| `home/components/HomeSectionLayout.kt` | 12 | **K** — default — UI file, pending per-file read |

## library (2 files, 1449 lines)

| File | Lines | Decision |
|---|---:|---|
| `library/LibraryScreen.kt` | 1407 | **S** — tabs/grids K; sort/filter/pagination → R |
| `library/LibrarySectionTitles.kt` | 42 | **K** — default — UI file, pending per-file read |

## party (2 files, 776 lines)

| File | Lines | Decision |
|---|---:|---|
| `party/PartyCompanionScreen.kt` | 134 | **K** — companion display |
| `party/PartyScreen.kt` | 642 | **S** — room UI K; sync state machine → R |

## player (23 files, 7290 lines)

| File | Lines | Decision |
|---|---:|---|
| `player/PlayerScreen.kt` | 100 | **S** — chrome hosting K; launch orchestration → R |
| `player/PlayerScreenArgs.kt` | 50 | **R** — argument model → ruvio-player launch types |
| `player/PlayerScreenContent.kt` | 201 | **K** — video surface hosting |
| `player/PlayerScreenModalHosts.kt` | 268 | **K** — dialog hosts |
| `player/PlayerScreenRuntimeAudioAmplification.kt` | 59 | **S** — gain policy → R; slider K |
| `player/PlayerScreenRuntimeAudioDelay.kt` | 32 | **S** — delay state → R; UI K |
| `player/PlayerScreenRuntimeAudioPreferences.kt` | 66 | **S** — track-pref logic → R; UI K |
| `player/PlayerScreenRuntimeChapters.kt` | 83 | **R** — chapter logic already trait-side |
| `player/PlayerScreenRuntimeEffects.kt` | 1197 | **K** — mpv/ExoPlayer effects are platform |
| `player/PlayerScreenRuntimeEngineSwitchTrackPreference.kt` | 273 | **S** — switch policy → R; mechanism K |
| `player/PlayerScreenRuntimeGestureActions.kt` | 380 | **K** — gestures are platform UI |
| `player/PlayerScreenRuntimeNightMode.kt` | 21 | **K** — display mode |
| `player/PlayerScreenRuntimeParty.kt` | 670 | **S** — party actions → R sync; triggers K |
| `player/PlayerScreenRuntimePlaybackActions.kt` | 843 | **S** — play/pause/seek orchestration → R; surface calls K |
| `player/PlayerScreenRuntimeServerTracks.kt` | 126 | **S** — server-track matching → R; rendering K |
| `player/PlayerScreenRuntimeSourceActions.kt` | 750 | **S** — source switching → R; calls K |
| `player/PlayerScreenRuntimeSourceFallback.kt` | 229 | **R** — pure fallback policy |
| `player/PlayerScreenRuntimeState.kt` | 330 | **R** — player state machine → ruvio-player |
| `player/PlayerScreenRuntimeSubtitleActions.kt` | 117 | **S** — selection/sync actions → R; UI K |
| `player/PlayerScreenRuntimeSubtitleSync.kt` | 113 | **R** — autosync already in ruvio-audiosync |
| `player/PlayerScreenRuntimeTrackActions.kt` | 396 | **S** — selection logic → R; UI K |
| `player/PlayerScreenRuntimeUi.kt` | 895 | **K** — chrome visibility/animation |
| `player/PlayerScreenSupport.kt` | 91 | **S** — mixed helpers — split per helper |

## profiles (2 files, 1168 lines)

| File | Lines | Decision |
|---|---:|---|
| `profiles/ProfileEditScreen.kt` | 617 | **S** — form K; validation/avatar → R |
| `profiles/ProfileSelectionScreen.kt` | 551 | **S** — picker K; profile/PIN state → R |

## search (1 files, 531 lines)

| File | Lines | Decision |
|---|---:|---|
| `search/SearchScreen.kt` | 531 | **S** — input/results K; query debounce + merge → R |

## settings (34 files, 15079 lines)

| File | Lines | Decision |
|---|---:|---|
| `settings/AboutSettingsPage.kt` | 138 | **K** — default — UI file, pending per-file read |
| `settings/AccountSettingsPage.kt` | 252 | **K** — default — UI file, pending per-file read |
| `settings/AddonsSettingsPage.kt` | 9 | **K** — default — UI file, pending per-file read |
| `settings/AdvancedSettingsPage.kt` | 244 | **K** — default — UI file, pending per-file read |
| `settings/AppearanceSettingsPage.kt` | 223 | **K** — default — UI file, pending per-file read |
| `settings/ContentDiscoverySettingsPage.kt` | 116 | **K** — default — UI file, pending per-file read |
| `settings/ContinueWatchingSettingsPage.kt` | 464 | **K** — default — UI file, pending per-file read |
| `settings/DebridSettingsPage.kt` | 1744 | **K** — default — UI file, pending per-file read |
| `settings/HomescreenSettingsPage.kt` | 472 | **K** — form page |
| `settings/IntegrationsSettingsPage.kt` | 65 | **K** — default — UI file, pending per-file read |
| `settings/LayoutSettingsPage.kt` | 155 | **K** — default — UI file, pending per-file read |
| `settings/LicensesAttributionsPage.kt` | 455 | **K** — default — UI file, pending per-file read |
| `settings/MdbListSettingsPage.kt` | 361 | **K** — default — UI file, pending per-file read |
| `settings/MediaServerSettingsPage.kt` | 303 | **K** — default — UI file, pending per-file read |
| `settings/MediaServersSettingsPage.kt` | 137 | **K** — default — UI file, pending per-file read |
| `settings/MetaScreenSettingsPage.kt` | 677 | **K** — form page (storage R) |
| `settings/NotificationsSettingsPage.kt` | 70 | **K** — default — UI file, pending per-file read |
| `settings/PlaybackSettingsComponents.kt` | 131 | **K** — default — UI file, pending per-file read |
| `settings/PlaybackSettingsPage.kt` | 50 | **K** — default — UI file, pending per-file read |
| `settings/PluginsSettingsPage.kt` | 5 | **K** — default — UI file, pending per-file read |
| `settings/PosterCustomizationSettingsPage.kt` | 975 | **K** — default — UI file, pending per-file read |
| `settings/SettingsComponents.kt` | 627 | **K** — default — UI file, pending per-file read |
| `settings/SettingsFullScreenPages.kt` | 237 | **K** — form pages |
| `settings/SettingsRootPage.kt` | 139 | **K** — default — UI file, pending per-file read |
| `settings/SettingsScreen.kt` | 1259 | **S** — nav root K; preference-apply logic → R |
| `settings/StreamsSettingsPage.kt` | 745 | **K** — default — UI file, pending per-file read |
| `settings/SupportersContributorsPage.kt` | 977 | **K** — default — UI file, pending per-file read |
| `settings/TmdbSettingsPage.kt` | 343 | **K** — default — UI file, pending per-file read |
| `settings/TrackingSettingsPage.kt` | 999 | **K** — default — UI file, pending per-file read |
| `settings/UsenetDiagnosticsPage.kt` | 260 | **K** — default — UI file, pending per-file read |
| `settings/UsenetFilterPages.kt` | 437 | **K** — default — UI file, pending per-file read |
| `settings/UsenetSettingsPage.kt` | 768 | **K** — default — UI file, pending per-file read |
| `settings/UsenetSortingPage.kt` | 859 | **K** — default — UI file, pending per-file read |
| `settings/UsenetStatsPage.kt` | 383 | **K** — default — UI file, pending per-file read |

## streams (1 files, 1194 lines)

| File | Lines | Decision |
|---|---:|---|
| `streams/StreamsScreen.kt` | 1194 | **S** — list K; grouping/sorting/selection → R |

## core/ui (3 files, 959 lines)

| File | Lines | Decision |
|---|---:|---|
| `core/ui/Components.kt` | 560 | **K** — UI primitive |
| `core/ui/ScreenActivity.kt` | 17 | **K** — UI primitive |
| `core/ui/ShelfComponents.kt` | 382 | **K** — UI primitive |

<!-- carry-over decisions not matched in inventory: [] -->