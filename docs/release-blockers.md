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
