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

## Remaining sequence

1. **6b — throwaway-account runbook + maintainer gate filed.**
   Manual run against a scratch account: login, add an addon,
   restart, confirm pull/merge/push against the official
   backend; record results here. File
   `docs/maintainer-gate.md` on the Nuvio tracker.
2. **Library domain** (pull/push once payload parity re-checked
   against Kotlin `ServerSync`).
3. **Watched domain**, then **progress domain** — each with its
   own parity check, gate tests, and one-domain-at-a-time
   enablement in `ruvio-app` wiring.
4. Remaining domains (collections, profiles' server rows, etc.)
   per the RB-3 inventory, same pattern.

RB-3 stays open until every domain is either enabled with
parity evidence or explicitly dropped; its scope narrows as
each domain lands.
