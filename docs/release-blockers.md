# Release blockers

Recorded at Phase 2 close-out (2026-12-31) at the user's direction.
These items were **deferred by design** during Phase 2; each one
must be resolved before any public release. Neither blocks
continued offline development.

## RB-1 — Secure OS secret storage

- **What:** `SecureStore` implementations backed by the operating
  system's credential vault: desktop OS keyring (via the `keyring`
  crate), Android Keystore, iOS Keychain.
- **Why it blocks release:** today the only durable implementation
  is `FileSecureStore` — plaintext JSON on disk (0600 permissions),
  explicitly flagged development-only (Phase 2 decision D6,
  `docs/phase2-design.md` §1.3). Shipping real user credentials
  (provider tokens, profile PIN-adjacent material, sync secrets)
  into plaintext JSON is not acceptable in a release build.
- **Current interim state:** `InMemorySecureStore` for tests;
  `FileSecureStore` behind the `RehydratingStore` lossless layer
  for development. No `keyring` dependency exists yet. Release
  builds must refuse (or loudly warn and refuse to persist real
  secrets) until a vault-backed implementation is selected by the
  composition root.
- **Done when:** each shipped platform selects a vault-backed
  `SecureStore` (`keyring` crate on desktop; Keystore/Keychain
  bridged from the shell on mobile), a round-trip test against the
  real vault passes on that platform, and `FileSecureStore` is
  unreachable from release composition roots.
- **Related:** Phase 2 §1.3, D6; `crates/ruvio-storage/src/secure_store.rs`.

## RB-2 — SharedPreferences extraction (legacy data source)

- **What:** extracting the existing Kotlin app's Android
  SharedPreferences (`nuvio_library`, `nuvio_watched`,
  `nuvio_watch_progress`, … — XML files under
  `shared_prefs/`) and feeding their payloads to the Phase 2
  importer as JSON documents, so an installed user's library,
  watched history and progress survive the move to Ruvio.
- **Why it blocks release:** the core importer (`ruvio-storage`
  migration) can only read files it is handed. Without a
  shell-side extraction step there is no upgrade path from the
  Kotlin app: a fresh Ruvio install would start with an empty
  library/progress for every existing user, and the importer
  cannot even detect that legacy data exists (Android app-private
  storage is not readable from another app's sandbox; iOS
  UserDefaults has no files to scan at all — the Phase 2 interim
  is to block iOS sync until migration state is `complete`).
- **Current interim state:** importer accepts a directory of
  extracted JSON/prefs documents; filename-aware legacy detection
  ignores Ruvio's own files; iOS sync is blocked until `complete`
  (see `docs/phase2-closeout.md` §3). Extraction itself is shell
  work and has not been started.
- **Done when:** the Android shell (or an in-place data-migration
  step in the same app) can copy the Kotlin SharedPreferences XML
  into the importer's input format — including `library_payload_<profileId>`,
  `watched_payload_<profileId>`, `watch_progress_payload_<profileId>`
  and their profile variants — and a test proves an extracted
  legacy dataset imports losslessly (restart + normal-API read)
  on Android. The iOS counterpart (UserDefaults dictionary →
  importer documents, fed through FFI) must likewise exist or iOS
  must ship with sync explicitly disabled until it does.
- **Related:** Phase 2 §3 (importer), `crates/ruvio-storage/src/migration.rs`
  (`StoreMapping` prefs-file names), `docs/phase2-closeout.md` §3.

## Phase 3 close-out addendum (2027-01-01)

RB-1 and RB-2 above remain the canonical records for those two
blockers. Phase 3 added no new entries to this file; its
close-out inventory lives in `docs/phase3-design.md` §7.1.
Two Phase-3 findings recorded there (no mappings changed):

- 14 legacy stores remain unmapped in
  `crates/ruvio-storage/src/migration.rs` (`UNMAPPED_STORES`),
  blocking migration completeness: user-data stores
  (`nuvio_custom_poster_url`, `nuvio_episode_release_notifications`,
  `episode_shuffle`, `nuvio_search_history`, `nuvio_cw_enrichment`
  per Q4) need their own import steps; `SubtitleFontStorage`
  holds user-imported font bytes and is **not** droppable
  (needs a binary-aware import mapping or explicit
  user-consented discard); `nuvio_member_access` was assessed
  as server-derived cache only (recreatable) and was **declared
  droppable at Phase 3 close (2027-01-01, user-approved)** —
  recorded with full justification in `DROPPABLE_STORES`
  (`crates/ruvio-storage/src/migration.rs`): sole writer is
  `MemberAccessRepository.saveRemote` from RPC
  `get_my_member_access`, re-fetched on auth change + 15-min
  verification; nothing user-authored or secret.
- Full sync wiring (pull/push/delta application) is a later
  phase; until then the Phase-2 migration gate remains the
  protection against pushing over unimported legacy data.

## RB-3 — Sync pushes/pulls disabled pending payload parity (sync phase)

- **Status update (phase 4 step 7 + encapsulation):** the
  addon domain's shapes are fixed at the `ruvio-sync` layer
  (`AddonRow` pull with exact count; gated full-replace
  push) and `push_addons`/`pull_addons` are now `pub(crate)`,
  reachable only through `SupabaseAddonSyncTransport` inside
  the manager's pull → merge → push cycle. The app still
  wires `DisabledAddonSyncTransport`, so addon sync remains
  **disabled in the app** and this blocker **stays** until
  sync enablement is explicitly decided and wired. The other
  domains below remain fully disabled as before.
- **Status update (phase 6a):** enablement was decided and
  wired for the addon domain + login — see
  `docs/phase6-design.md`. `ruvio-app` now wires
  `SupabaseAddonSyncTransport` (session-gated via
  `AppAddonAccountProvider`, migration-gated via the
  store-backed marker; logged out = no network calls, edits
  pend locally). Loopback wire tests pin the pull/push shapes
  and the gate. This blocker **stays open**: the other domains
  remain disabled pending per-domain payload parity (sequence
  in phase6-design), and a maintainer-confirmation gate for
  third-party login/sync against the official backend applies
  before any public release (draft: `docs/maintainer-gate.md`).
- **Status update (phase 6b):** library, watched, and progress
  are enabled at the sync-client layer with exact Kotlin wire
  shapes + delta application in `SyncOrchestrator` (see
  `docs/phase6-design.md` §6b; 671/0/0 workspace tests).
  Home-catalog-settings push gained its missing `p_platform`;
  collections/calendar pulls enabled raw. **Remaining under
  this blocker:** collections push (Rust folder DTO diverges
  from Kotlin `exportToJson`), calendar push (no Rust sync DTO
  source), repository-level delete wiring + orchestrator
  wiring into `RuvioApp` (no app consumer yet), the manual
  throwaway-account run (`docs/phase6-runbook.md`), and the
  maintainer gate (Ruvio issues disabled; sandbox token cannot
  enable them — 403; draft ready at
  `docs/maintainer-gate.md`). Provider credentials and media
  servers stay disabled permanently under the Q4
  credentials-excluded-from-sync policy (explicit decision,
  not a parity gap).
- **What:** all 12 push/delete RPCs and all 15 pull/cursor RPCs
  in `crates/ruvio-sync/src/lib.rs`, plus the
  `SyncOrchestrator::sync_all` pull+merge+write path, return
  typed errors (`SyncError::PushDisabled` /
  `SyncError::SyncDisabled`) before any network call. (Addons:
  enabled inside `ruvio-sync` per step 7, still disabled at
  the app wiring point — see status update above.)
- **Assigned to:** the **sync phase** (Phase 6, Nuvio login and
  sync). Recorded at Phase 4 pre-step 2 (2027-01-01).
- **Why it blocks release:** without sync, accounts cannot roam
  library/watched/progress/addons/etc. between devices — a
  core account feature. The disables exist because payload
  shapes and merge application have no executed-Kotlin parity
  yet (see the per-RPC audit table in `docs/phase4-design.md`
  §3.9); shipping the current shapes would corrupt server
  state with misshapen rows.
- **Disabled pushes/deletes (12):** `sync_push_library_items`,
  `sync_delete_library_items`, `sync_push_watched_items`,
  `sync_delete_watched_items`, `sync_push_watch_progress`,
  `sync_delete_watch_progress`, `sync_push_addons`,
  `sync_push_collections`, `sync_push_calendar_series`,
  `sync_push_media_servers`, `sync_push_provider_credentials`,
  `sync_push_home_catalog_settings`.
- **Disabled pulls/cursors (15):** `sync_pull_library`,
  `sync_get_library_delta_cursor`, `sync_pull_library_delta`,
  `sync_get_watched_items_delta_cursor`,
  `sync_pull_watched_items_delta`, `sync_pull_watched_items`,
  `sync_get_watch_progress_delta_cursor`,
  `sync_pull_watch_progress_delta`, `sync_pull_watch_progress`,
  `pull_addons` (table select), `sync_pull_collections`,
  `sync_pull_calendar_series`, `sync_pull_media_servers`,
  `sync_pull_provider_credentials`,
  `sync_pull_home_catalog_settings`. Plus
  `SyncOrchestrator::sync_all` (engine entry).
- **Callability today:** none for the disabled domains — no
  app/FFI/desktop/UI path references `ruvio-sync` for them;
  the engine is reachable only from `ruvio-sync`'s own tests.
  The typed disables are defense in depth so that changes the moment a
  caller is wired.
- **Done when:** per domain, the Kotlin-shaped payload (push)
  / row decode (pull) and merge rules are implemented behind
  executed-Kotlin parity tests, and the domain is re-enabled
  (typed error removed) domain by domain in the sync phase.
