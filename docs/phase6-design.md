# Phase 6 — login + sync (design, approved 2026-12-31)

Approved by the user 2026-12-31 with these decisions:

- **Login only.** Email/password sign-in against the existing
  Supabase GoTrue backend (same server configuration the Kotlin
  app uses). No Rust sign-up surface (`sign_up_email` stays
  unwired); account creation remains in the official client.
- **Credentials excluded from sync (Q4 stands).** Provider
  credentials/API keys are never synced: sync replace/import
  never touches SecureStore keys or the debrid mutations gate;
  exports exclude keys/pending/gate (pinned in phase 5 step 8).
- **Sequencing:** login + addons sync first; then library /
  watched / progress and the remaining domains one by one,
  each after a payload-parity check against Kotlin.
- **Maintainer gate** (release blocker, not a dev blocker):
  third-party login/sync against the official backend needs
  maintainer confirmation before a public release. Draft text:
  `docs/maintainer-gate.md`. (Ruvio's own GitHub issues are
  disabled, so the text targets the Nuvio tracker.)

Standing invariants (unchanged from earlier phases): tokens only
in SecureStore; errors scrubbed (no URLs with keys, no bodies,
no tokens, no passwords); sync order always pull → merge →
push, push only after a successful merged pull; the G1 migration
gate refuses pushes while migration is incomplete/failed and
before legacy import when legacy data is present.

## Step 6a — login machinery + addons sync (done in core)

Grounding found the machinery already built in earlier phases;
6a hardened and enabled it rather than rewriting:

- `ruvio-auth`: `GoTrueClient` (`sign_in_email`
  `grant_type=password`, `refresh`, `retrieve_user`,
  `sign_out_remote`) and `AuthRepository` (`initialize`,
  `sign_in_with_email`, session adopt/persist/refresh/wipe)
  already implement the Kotlin behaviour. Hardening: two error
  sites echoed raw auth payloads/bodies — scrubbed to
  status-only messages (phase 6a commit `2881dd2`).
- First tests for the crate: loopback GoTrue server in
  `crates/ruvio-auth/tests/login.rs` (sign-in round trip +
  password grant shape, repository sign-in persists session to
  SecureStore and flips `AuthState::Authenticated`, wrong-
  password error never echoes password/email, refresh,
  retrieve-user, sign-out error never echoes body,
  `initialize` validates a saved session remotely).
- Error-echo sweep (`c1c13fd`): `ruvio-supabase` select/upsert/
  function/storage/rpc errors and `ruvio-net` invalid-JSON
  errors now carry status only, never response bodies.
- `ruvio-app` wiring: `DisabledAddonSyncTransport` replaced
  with `SupabaseAddonSyncTransport` over `SupabaseSyncClient`
  with the store-backed migration gate attached. Session gating
  is the existing `AppAddonAccountProvider` (authenticated,
  non-anonymous, non-blank user id): logged out, the addon
  manager makes no network calls and edits pend locally. The
  legacy-presence flag is not set by `RuvioApp` (it has no
  legacy source dir); shells/engine set it via
  `SyncEngine::with_legacy_data_present`, and
  `import_legacy_dir` writes the migration marker the gate
  reads either way.
- Wire tests (`crates/ruvio-sync/tests/addons_wire.rs`):
  pull decodes rows + exact count from PostgREST
  (`/rest/v1/addons?profile_id=eq.N&order=sort_order.asc`,
  `Content-Range` total); push sends `sync_push_addons` with
  `p_profile_id`, reindexed `p_addons` (0..n) and
  `p_origin_client_id`; incomplete migration refuses the push
  before any network call. Manager pull→merge→push logic was
  already covered in `ruvio-addons` against a fake transport.

Not in 6a: no FFI/UI wiring (app Kotlin still does not call
Rust outside the smoke test), no other sync domains, no
sign-up, no real-account run yet (throwaway-account runbook is
step 6b polish once the maintainer gate text is filed).

Verification (code commits `2881dd2`, `c1c13fd`, `b9b1a78`):
workspace **656 passed / 0 failed / 0 ignored** (646 baseline +
7 login + 3 wire). One latent bug found and fixed by the new
tests: `AuthRepository::new` dropped its watch receiver, and
Tokio watch drops sends with zero receivers, freezing
`state()` at `Loading` until first subscribe; the receiver is
now kept alive in the struct (StateFlow parity).

## Step 6b — library / watched / progress enabled (done in core)

The three named domains are enabled at the sync-client layer
with exact Kotlin adapter wire shapes (`3caa8cc`, decode fix
`0e3e452`):

- **Library**: `LibrarySyncItem` snake_case push mapping
  (poster_shape sync names, `imdb_rating` string→float,
  `status_updated_at` only with a status, explicit nulls per
  `encodeDefaults`), 500-item mutation batches (push + delete),
  typed `{content_id, content_type}` delete keys, delta events
  with operations preserved. Decode fixed to the wire names
  (`background`→banner, numeric `imdb_rating`→string,
  case-insensitive poster_shape, `added_at`→saved_at).
- **Watched**: `WatchedSyncItem` push with
  `normalizeWatchedMarkedAtEpochMs` both ways, delete keys as
  `{content_id, season, episode}` objects from items, delta
  events decoded.
- **Progress**: `WatchProgressSyncEntry` push with
  `resolvedProgressKey()` (built server-side in the client, so
  callers cannot pass raw keys), delete derives keys from
  entries, snapshot pull returns narrow `ProgressSyncRecord`s
  with null params omitted, delta events decoded.
- **Home catalog settings**: push gained the missing
  `p_platform = "home_catalog_shared"` param; enabled.
- **Collections / calendar pulls**: enabled as raw values
  (params pinned). Their pushes stay disabled: collections
  (Rust folder DTO diverges from Kotlin `exportToJson`) and
  calendar (no Rust sync DTO source; local model differs).
- **Media servers + provider credentials**: stay disabled in
  both directions by the Q4 policy decision (server DTO carries
  access tokens; credentials are never synced). Permanent
  unless the policy is explicitly revisited.

Engine (`SyncOrchestrator::sync_all`, was RB-3-disabled):
operation-aware delta application — library via the ported
Kotlin reconciler (`reconcile_library_delta`, empty pending
queues), watched/progress mirroring the repositories' delta
decisions with freshness standing in for dirty-key preservation
(the engine is stateless). Push selection sends only local
winners (fresher than the remote post-delta state) and excludes
keys deleted by the current delta batch (no resurrection).
Cursor advances to the max applied event id only after a
successful pull; a failed pull skips that domain's push and
keeps local contents. The engine issues no delete RPCs (local
deletions are unobservable from slices; client delete entry
points await repository-level wiring, as does `SyncOrchestrator`
itself in `RuvioApp` — no consumer exists yet in the app layer).

Verification: **671 passed / 0 failed / 0 ignored** (656 + 15:
11 loopback wire tests in `crates/ruvio-sync/tests/domains_wire.rs`
incl. one `sync_all` end-to-end, 4 engine unit tests; gate tests
updated so gate-open probes assert attempted RPCs on a closed
port). One real decode bug caught by the new tests (`added_at`
wire name) and fixed.

Maintainer gate: Ruvio's GitHub issues are disabled and the
sandbox integration cannot enable them (403 on repo settings);
the ready-to-file draft stays at `docs/maintainer-gate.md`
(file on the Nuvio tracker, or enable Ruvio issues in
Settings → Features → Issues and file there). Throwaway-account
manual verification checklist: `docs/phase6-runbook.md`
(executable once shell wiring exposes login/sync; loopback
tests already pin the wire contracts).

RB-3 stays open, narrowed to: collections push, calendar push,
the Q4-policy domains (permanent by decision), repository-level
delete wiring, and the maintainer gate.
