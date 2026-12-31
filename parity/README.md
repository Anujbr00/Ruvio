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

## Shims

Platform/external stand-ins only (same rules as `probe/`):
`probe/harness/shims/` (Compose resources — ids 1000+ carry the real
English `strings.xml` texts) and `parity/harness/shims/` (AddonRepository
state flow, fake HTTP, fake `HttpURLConnection` server, `ServerItemRef`
prefix check, and field-identical `AddonSubtitle`/`SubtitleSyncCue`
data classes whose real file pulls in Compose).
