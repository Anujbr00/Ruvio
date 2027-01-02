# Phase 6 throwaway-account runbook (manual, step 6b)

Purpose: prove the Rust core's login + sync against the **real**
official backend with a scratch account, without touching any
real user data. The automated loopback tests prove wire shapes;
this runbook proves the live backend accepts them (RLS, RPC
signatures, origin-echo behaviour).

Prerequisites:

- A scratch Supabase account created through the **official
  Nuvio app** (sign-up stays out of Ruvio by design). Use a
  throwaway email; delete the account afterwards if desired.
- A build that exposes the Rust core's login + sync to a human:
  today the core is exercised via the FFI smoke surface only,
  so this runbook applies once shell wiring lands. Until then
  it doubles as the acceptance checklist for that wiring:
  every step below must be performable from the shell's login
  screen + addons/library screens with no extra tooling.

## Steps

1. **Login.** Sign in with the scratch account (email/password).
   Expected: session persisted in SecureStore only; state
   becomes Authenticated(user_id, email); no token/password in
   logs. Restart the app: session validates remotely
   (`GET /auth/v1/user`) and stays signed in without a new
   password prompt.
2. **Addons (already loopback-proven).** Add a test addon on
   device A; restart; confirm it reappears (pull). Add a
   different addon on device B; sync A again; confirm merge
   (both addons present, order stable).
3. **Library.** Save an item to the library on B; sync A;
   confirm the item appears with poster/status intact. Change
   its tracking status on A; sync B; confirm the newer status
   wins and `status_updated_at` did not regress.
4. **Watched.** Mark a movie watched on B with an older
   timestamp than A's local mark for the same item; sync A;
   confirm A's newer mark survives and is pushed (B converges
   to it). Delete the watched entry on B; sync A; confirm it
   disappears on A and is **not** resurrected by A's next sync.
5. **Progress.** Watch to ~40% on B, sync; resume position and
   progress key appear on A. Seek backwards on A (older
   `last_watched`), sync B; confirm B keeps the newer position
   (no regression).
6. **Logged-out behaviour.** Sign out; confirm sync makes no
   network calls (airplane-mode style check: edit library
   while signed out, restart, edits are still local and pend).
7. **Wrong password.** Sign-in failure shows a generic message;
   confirm logs contain no password, email, or response body.

## Record results

Append the date, build/commit, and per-step pass/fail notes to
`docs/phase6-design.md` §6b. Any live-backend rejection (RLS,
RPC signature) is a blocker for release: file it against RB-3
with the scrubbed error text (status only, never bodies).
