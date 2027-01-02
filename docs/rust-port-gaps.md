# Rust port — gaps, risks, and first-build notes

Scope of the port so far: **backend only**. The Kotlin tree is untouched and
remains the reference implementation. The Rust workspace (`crates/`, 26
members) ports models, config, storage, networking, Supabase (REST +
Realtime), auth, addons, TMDB metadata, debrid, media servers, tracking,
profiles, sync, library, downloads, P2P (feature-gated), player *logic*
(trait + skip/chapters), subtitles, audio-sync alignment, JS plugins,
watch-party, trailers, updater, Usenet (Newznab + engine sidecar client),
an app composition root (`ruvio-app`), and an FFI crate (`ruvio-ffi`, hand-written C ABI as built — see the FFI note below).

**The workspace has never been compiled.** The sandbox used for the port has
no Rust toolchain and no crates.io access, so verification so far is static:
tree-sitter parse of every `.rs` file, embedded-JS syntax checks with Node,
TOML/path-dependency checks, and manual cross-crate signature audits. The
first `cargo test --workspace` on a networked machine is the gating step;
expect a first round of compile errors in the feature-gated crates
(plugins/rquickjs, p2p/librqbit, audiosync/ort+ffmpeg-next) and unused-import
warnings elsewhere (warnings are not denied anywhere).

## Fixed during the static compile-risk pass

- Usenet: replaced a Rust-regex-incompatible `(?=...)` lookahead in
  `pack_seasons` (would panic at runtime); fixed a use-after-move of
  `page.releases` in the paging loop; indexer-state persistence now calls
  `KeyValueStore::put` (there is no `set`).
- Plugins: fixed the `atob` polyfill regex (`/\sg/` → `/\s/g`, previously an
  unterminated regex literal); `fetch` now rejects on network error
  (status 0) instead of returning a fake response; `crypto.subtle.digest`
  normalizes string/ArrayBuffer/TypedArray inputs to a byte array and the
  host now really computes SHA-224/256/384/512 (SHA-1/MD5 still fall back to
  SHA-256); enabled rquickjs `async` feature; enforced the Kotlin
  10-concurrent-scraper semaphore; DOM `attr` returns `""` for present-but-
  empty attributes instead of `__UNDEFINED__`.
- Debrid wire formats aligned to the Kotlin clients (this was the biggest
  correctness gap found):
  - TorBox: base `https://api.torbox.app` + `/v1/api/...` (was `/v5`);
    `checkcached` is POST JSON `{hashes:[...]}` with object-valued hits;
    `createtorrent` is multipart (`magnet`, `add_only_if_cached=true`,
    `allow_zip=false`); then `mylist?id=&bypass_cache=true` for files;
    `requestdl` adds `redirect=false&append_name=false`.
  - Premiumize: Bearer auth (was `?apikey=` query); `cache/check` is POST
    form `items[]`; resolve uses `/api/transfer/directdl` (was transfer
    polling); cloud list uses `/api/item/listall`.
  - Real-Debrid: form bodies are now real `application/x-www-form-urlencoded`
    fields (was a JSON string passed to `.form()`); resolve selects the
    chosen file by id, re-reads info, and unrestricts the first link
    (matching Kotlin), instead of `files=all` + index pairing.
- App composition: TMDB key now comes from `RuntimeConfigs` instead of being
  overwritten with an empty string; Silo module docs corrected to state the
  client is a simplified reconstruction (see below); updater dropped its
  unused `futures-util` dependency; debrid gained its missing `tokio`
  dependency; storage gained `async-trait`; auth/supabase/party/plugins/
  models gained missing `reqwest`/`futures-util`/`chrono`/`tracing`/
  dev-`serde_json` declarations found by the dependency scan.

## Platform gaps (need native/platform work, not just code)

1. **Player rendering.** There is no pure-Rust equivalent of
   ExoPlayer/Media3 (HLS/DASH) or libmpv+libass subtitle rendering.
   `ruvio-player` provides the engine trait, launch/track stores, Matroska
   chapters, and skip logic (IntroDB/AniSkip). The UI phase must bind libmpv
   (FFI) behind that trait; ffmpeg-next (feature `ffmpeg`) is only used for
   analysis (audio-sync decode, media info).
2. **Usenet engine binary.** The NNTP engine is a separate Go program
   (`native/usenet/`, SHA-256-pinned prebuilt `.so` per ABI, launched as a
   child process). `ruvio-usenet` implements the loopback HTTP protocol-1
   sidecar client, readiness/bootstrap, session URLs, and native subtitles,
   but the engine process itself is supplied by the platform host
   (`UsenetEngineHost`: binary path, certificates, cache dir). Decision
   needed: ship the Go engine release asset, or rewrite the NNTP engine in
   Rust (large). iOS has no engine in Kotlin either.
3. **P2P.** `librqbit` 8 behind the `torrent` feature; its API surface is
   assumed and unverified. TorrServer (Kotlin) is not ported; the downloads
   torrent path is currently a bail stub. The loopback range-server design
   is in place.
4. **Secure storage.** `ruvio-app`'s `FileSecureStore` fallback is a
   plaintext JSON file (0600 where supported) — **not encrypted**. Platforms
   must inject a keychain/keystore-backed `SecureStore` before storing real
   session tokens. Relatedly, `ruvio-ffi` passes sessions as JSON across the
   C boundary; treat those strings as secrets.
5. **JS plugins.** QuickJS (quickjs-kt) → rquickjs: the polyfill bytecode
   cache is dropped (bootstrap re-evaluates per scraper). The Wasm bridge
   (`WasmBridge.kt`) has no Rust equivalent yet — scrapers needing Wasm will
   fail until wasmtime glue is added. `require('crypto-js')` returns an
   undefined global unless the bundle defines `CryptoJS`. The DOM bridge
   uses the `scraper` crate (Ksoup replacement); exotic selectors may
   differ, and jQuery `:contains()` is stripped + AND-filtered on text.
   rquickjs async host functions (`Function::new` with async closures,
   `Promise::resolve().await catch`) are written against the 0.9 API from
   memory — verify on first build.
6. **Audio sync.** Silero VAD v5 runs via `ort` but needs a model file
   (`SILERO_MODEL_PATH`); ffmpeg-next decode is behind the `ffmpeg` feature.
   The energy-VAD fallback works without weights. The scorer is an
   approximation of Kotlin's `AudioSyncScorer` (see TODO in
   `crates/ruvio-audiosync/src/align.rs`).

## Wire-shape gaps to verify on first run

- **Silo is not wire-compatible.** The Kotlin API is `/api/v2`: system
  info/identity, device-code auth (`/auth/device/start|poll|cancel`) plus
  password login, token refresh, profiles + PINs, user libraries, catalog
  pages (`content_id`, snake_case fields, `user_data.position_seconds`),
  home layout/sections, watched state, and playback sessions with direct-
  download support and signed artwork links that expire and must be
  refreshed. `crates/ruvio-servers/src/silo.rs` is a simplified facade that
  keeps the `ServerProvider` trait compiling; rewrite it against `/api/v2`
  (see `features/servers/silo/Silo{Client,Models,Mapper,Playback,Provider}.kt`).
  Error shape there is RFC 9457: the code is the last segment of the
  problem `type` URI.
- **Tracking (Simkl/MDBList especially).** Trakt was ported closely from
  Kotlin; Simkl (PKCE verifier/challenge, `simkl-api-key` headers, history/
  playback/list payloads) and MDBList (ratings fallback, watchlist/history
  shapes) were reconstructed from surveys and need a first-run check against
  `features/tracking/` in Kotlin. Trakt history grouping for shows should
  also be re-checked.
- **Sync.** Supabase RPC names/params come from Kotlin surveys; the origin-
  wrapping (`p_origin_client_id`) and compact-timestamp decode paths are
  unit-tested locally but not integration-tested against a real backend.
- **Debrid file selection.** Wire formats now match Kotlin, but file picking
  is simplified (`must_include` substring, then largest video) versus
  Kotlin's selector (exact filename/path match → release-name match →
  episode pattern → `fileIdx` → largest, with mime/extension playability).
  Real-Debrid `check_cached` uses an `instantAvailability` endpoint that
  Kotlin does not call (RD is resolve-only there). TorBox/Premiumize
  device-authorization sign-in flows are not ported (API-key entry only).
- **Trailer extractor.** Logic ported from Kotlin's `InAppYouTubeExtractor`
  (watch-page scrape → Innertube player API → progressive/adaptive/HLS),
  including googlevideo `mn` probing. YouTube client versions/keys rot
  frequently; expect periodic updates to the client table.
- **Usenet matching.** Newznab URL building, caps parsing, and the
  title/year/episode/namesake matchers are close ports, but a few spots are
  approximations made under the `regex` crate's no-lookaround limit
  (boundary checks emulated manually) and subtitle-language detection reuses
  `ruvio-subtitles` normalization instead of Kotlin's
  `AvailableLanguageOptions` list. Compare against
  `features/usenet/Newznab{Protocol,Languages}.kt` when tuning.

## FFI / app-shell notes

- `ruvio-ffi` is phase 1: JSON dispatch (`ping`, `app_info`, `health`,
  `auth_load_session`, `auth_save_session`, `auth_clear_session`,
  `profiles_state`) over a per-handle tokio runtime. It must not be called
  from inside that runtime. Expand method-by-method as shells need them;
  JNI/Swift bridging and the desktop UI are UI-phase work.
- Parity fixtures (build plan v3): `parity/fixtures/<module>/<case>.json`
  (input + expected in one file, canonical sorted-key JSON) captured from
  the verbatim Kotlin sources in CI (`.github/workflows/parity.yml`,
  same machinery as `probe/`). Rust tests read the same files
  (`crates/ruvio-subtitles/tests/parity.rs`,
  `crates/ruvio-addons/tests/parity.rs`). Unported pure helpers in
  `PlayerLanguagePreferences.kt` (`resolvePreferred{Audio,Subtitle}LanguageTargets`,
  `inferForcedSubtitleTrack`, `countryToLanguageCode`,
  `resolveContentLanguage`) have no Rust counterpart yet and therefore
  no fixtures; `sourceFilenameFromUrl`/`streamPlaybackFilename` are
  fixtured via verbatim-body shims. (Cleanup after phase 6: the
  Kotlin capture harness + `SOURCES.sha256` drift check were
  removed; `parity/fixtures/` are frozen Rust test data. See
  `parity/README.md`.)
- Direction (Ruvio build plan v3, recorded 2026-12-31): the FFI target is
  UniFFI pinned exactly `uniffi = "=0.33.0"`. Callback-free surface; async
  functions become suspend functions on the Kotlin side; events via
  `async fn next_event(timeout_ms) -> Option<CoreEvent>`; no byte buffers,
  no player session across the boundary; one error enum mapped to a
  Kotlin sealed class (plan "FFI" section). Not implemented yet. The
  FFI surface that exists today is the hand-written C ABI in
  `ruvio-ffi`, built in Phase 1; the plan specifies UniFFI instead of a
  C ABI, so the C ABI is transitional, not plan-mandated.
- `ruvio-app` wires one service graph (storage → HTTP → Supabase → auth →
  profiles, plugins repository, Usenet indexer states, TMDB, addon HTTP).
  Per-user services (debrid, servers, tracking, sync, downloads,
  subscriptions) are constructed by callers from these primitives.
- Updater platform hooks (APK download/install, ABI list, unknown-sources
  permission) sit behind `UpdaterPlatform`; the default is a no-op. The
  gitHub release selection (stable/beta channels, prerelease-aware semver,
  ABI asset preference) is fully ported.
- Images (Coil), background work (WorkManager), notifications, and deep
  links are still platform work; the Compose UI itself now has a Rust
  counterpart (next section).

## UI port (`ruvio-ui` + `ruvio-desktop`)

- `crates/ruvio-ui` ports the presentation layer renderer-agnostically:
  `theme.rs` mirrors `core/ui/ThemeColors.kt` (all 12 accent palettes +
  White default, Custom falling back to White until the custom-theme
  editor is ported) and `core/ui/Tokens.kt` (spacing, radii, opacity,
  motion, type scale, breakpoints, component tokens, resolved
  `NuvioTheme`); `nav.rs` mirrors `AppScreenTab` and the `AppRoute`
  chrome rules (`title`, `hidesNavigationBar`, `preferredTabName`,
  `navigationIdentity`); `viewmodel.rs` maps `ruvio-models` types to
  poster/detail/continue-watching/profile/settings view-models;
  `format.rs` holds runtime/clock/size/percent/episode/year formatting;
  `state.rs` holds per-tab back stacks, `AsyncState`, and persisted
  `UiPreferences`.
- `crates/ruvio-desktop` is the first runnable Rust binary: a native
  egui/eframe shell (auth gate → Home/Search/Library/Settings tabs →
  detail/settings/downloads/party/streams/playback routes) rendering
  `ruvio-ui` state, with demo catalog data clearly labelled as preview
  until `ruvio-app` home/search/auth wiring lands. It has **never been
  compiled** (no toolchain in the porting sandbox); first step on a
  networked machine is `cargo test -p ruvio-ui` then
  `cargo run -p ruvio-desktop`.
- Not yet ported: every individual Compose screen (player chrome,
  episode lists, onboarding, editors), image loading, and the mobile
  shell (Kotlin Compose screens calling `ruvio-ffi`). The desktop shell
  grows screen-by-screen on top of `ruvio-ui` view-models.

## Suggested bring-up order

1. `cargo test -p ruvio-models -p ruvio-config -p ruvio-storage -p ruvio-net`
   — pure/logic crates first; fix warnings as errors appear.
2. `cargo test -p ruvio-supabase -p ruvio-auth -p ruvio-profiles` — backend
   auth against a dev Supabase project (`.env.example` lists the keys).
3. Addons/metadata/debrid/servers/tracking with live keys; diff against
   Kotlin behavior, especially Silo (rewrite) and Simkl/MDBList payloads.
4. Plugins with default features (rquickjs + scraper), then
   `cargo test -p ruvio-p2p --features torrent` and
   `cargo test -p ruvio-audiosync --features vad` once the base is green.
5. Usenet against a test indexer + provider, using the prebuilt engine
   binary via a stub `UsenetEngineHost`.

## Phase 0 status (sandbox attempt, 2026-12-31)

Blocked at step 1 (toolchain install) by the sandbox network allowlist —
GitHub/npm/PyPI are reachable, but every Rust distribution and registry
host is not. Evidence from the sandbox:

- No preinstalled `cargo`/`rustc`/`rustup`; no dpkg rust packages.
- `static.rust-lang.org`, `dl.static.rust-lang.org`,
  `dist-server.rust-lang.org`, `index.crates.io`, `sh.rustup.rs`,
  `rsproxy.cn`, `mirrors.ustc.edu.cn`, `deb.debian.org` → connection reset
  (HTTP 000). `github.com` → 200, `registry.npmjs.org` → reachable.
- The `rust-lang/rustup` GitHub repo currently publishes no release
  assets to download `rustup-init` from.

On a networked machine, Phase 0 is:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # needs rustc >= 1.75 (workspace rust-version)
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cargo install cargo-ndk
cargo build --workspace && cargo test --workspace
cargo ndk -t arm64-v8a -o jniLibs build -p ruvio-ffi --release   # ruvio-ffi is already cdylib+rlib
```

Until those pass, nothing in the Rust tree is verified to compile.
Static checks in the sandbox: tree-sitter parse of all 82 `.rs` files
(0 syntax errors), manifest/member validation (28 members).

## Known issue (Kotlin parity, kept deliberately)

### KI-1: root-relative addon logo resolves against the manifest directory, not the origin

* **Where:** `AddonManifestParser.resolveAgainstManifest` (Kotlin),
  ported literally in `crates/ruvio-addons/src/manifest.rs`
  (`resolve_against_manifest`).
* **Bug:** the Kotlin code extracts `origin` as the substring before
  the first `/` of the manifest base URL. For an absolute manifest URL
  that is just the scheme (`"https:"`), which never contains `"://"`,
  so the scheme://host branch is dead code and a root-relative logo
  like `/logo.png` resolves against the manifest's *directory*
  (`https://a.b/path/logo.png`) instead of the host root
  (`https://a.b/logo.png`).
* **Decision:** keep parity for now. The probe golden files
  (`probe/expected/m5_root_logo.json`, generated by the verbatim
  Kotlin parser in CI) lock this behavior in, and the Rust unit test
  `resolve_relative_logo` was corrected to match. Fixing the bug
  properly means fixing it in Kotlin first and regenerating the probe
  expected output via a manual `probe.yml` dispatch with
  `regenerate=true`; flipping only the Rust side would break the
  golden diff.

## Phase 1 closure (2026-12-31)

Pin verified: this tree's Kotlin sources are identical to NuvioMobile
`e21694a` (see plan baseline). Every Phase 1 function, classified:

| Function | Kotlin counterpart | Status |
|---|---|---|
| `normalize_language_code` | `PlayerLanguagePreferences.normalizeLanguageCode` | Kotlin-compared (parity) |
| `language_label_for_code` | `getLanguageLabelForCode` | Kotlin-compared (parity) |
| `is_available_language_code` | `languageLabelResForCode` over `AvailableLanguageOptions` | Kotlin-compared (parity; normalization fix) |
| `language_matches_preference` | `languageMatchesPreference` | Kotlin-compared (parity) |
| `canonical_subtitle_type` | `canonicalSubtitleType` (private) | Kotlin-compared (parity, indirect) + unit |
| `addon_subtitle_requests` | `addonSubtitleRequests` | Kotlin-compared (parity) |
| `parse_addon_subtitles` | `parseAddonSubtitles` (private) | Kotlin-compared (parity) |
| `load_addon_subtitles` | `loadAddonSubtitles` | Partially compared (fetch/HTTP-status half untested — network IO) |
| `pick_preferred_subtitle` | — | Rust-only (unit tested) |
| `strip_sdh` | — (Kotlin has only the style flag) | Rust-only (unit tested) |
| `subtitle_sidecar_name` | — | Rust-only (unit tested) |
| `group_by_language` | — | Rust-only (unit tested) |
| `video_hash_sample` | `OpenSubtitlesHasher.compute` (pure sampler) | Kotlin-compared (parity) |
| downloader `download`/`download_to_file` | `SubtitlesDownloader` | Untested (network/FS IO) |
| `parse_srt`/`parse_vtt`/`parse_ass`/`parse_ttml`/`parse_any` | `PlayerSubtitleCueParser.parse`/`parseFromText` | Kotlin-compared (parity) |
| `parse_timestamp` | `parseTimestampMs` (private) | Kotlin-compared (indirect) + unit |
| `detect_format` | `detectSubtitleFormat` (private) | Kotlin-compared (indirect) + unit |
| `format_timestamp_srt`/`vtt`/`ass` | — | Rust-only (unit tested) |
| `cues_to_srt`/`vtt`/`ass` | — | Rust-only (unit tested) |
| `parse_manifest`/`parse_manifest_str` | `AddonManifestParser` | Kotlin-compared (probe) |
| `parse_meta_details`/`parse_meta_preview`/`parse_catalog_response`/`parse_catalog_metas` | meta/home catalog parsers | Kotlin-compared (probe) |
| `parse_streams` | `StreamParser` | Kotlin-compared (probe) |
| `parse_subtitles_payload` | `JsonObject.subtitles()` (private, `StreamParser`) | Kotlin-compared (probe, indirect) |
| `parse_runtime_minutes` | `RuntimeFormat.parseRuntimeMinutes` | Kotlin-compared (parity + probe indirect) |
| `resolve_against_manifest` | inline in `AddonManifestParser` | Kotlin-compared (probe, indirect) + unit |
| `addon_transport_base_url`, `encode_addon_path_segment` | `AddonTransportUrls` | Kotlin-compared (parity, indirect) + unit |
| `build_resource_url` | `buildAddonResourceUrl` | Kotlin-compared (parity) |
| `build_catalog_url`, `catalog_extra_params` | `buildCatalogUrl` | Kotlin-compared (parity) |
| `installed_addon_id` | — | Rust-only (unit tested) |
| `SubtitleRequestExtras::{to_path_segment,from_stream,from_stream_with_url}` | `SubtitleRequestExtras` + `from` | Kotlin-compared (parity) |
| `source_filename_from_url` | `sourceFilenameFromUrl` | Kotlin-compared (parity) |
| `stream_playback_filename` | `streamPlaybackFilename` | Kotlin-compared (parity) |
| `ruvio-ffi` C ABI dispatch surface | — (pre-UniFFI boundary) | Rust-only (12 dispatch tests) |

Remaining untested: `load_addon_subtitles` fetch half and the subtitle
downloader — both network/FS IO with no offline fixture possible.
Phase 2 not started.

Phase 2 design (traits for HTTP/storage/secrets/settings/clock/logging,
SQLite sub-plan, offline-test plan — design only, awaiting approval):
`docs/phase2-design.md`.


## Anime list tracking (AniList / MyAnimeList)

`crates/ruvio-tracking/src/anilist.rs` + `myanimelist.rs` (logic modelled on Mihon's `data/track/{anilist,myanimelist}`): bind-on-first-sight with deterministic candidate scoring, auto-add to the user's AniList/MAL list when an anime is watched but unlisted, episode progress + status updates (never regress, never reopen completed, REPEATING sticks, complete at total), KV-persisted bindings (`anime_tracker_bindings:<profile>:v1`), tokens in-memory on the client (shell persists to SecureStore). Remaining: app-registered AniList/MAL client ids, Kotlin/UniFFI OAuth + scrobble wiring, manual-account verification.
