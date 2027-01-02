# Maintainer gate — third-party login/sync confirmation (draft)

Release gate for Phase 6 (see `docs/phase6-design.md`). Ruvio's
own GitHub tracker has issues disabled (repo Settings →
Features → Issues; the agent sandbox token gets 403 there, so
enabling is a maintainer/repo-owner click), so this text is
filed on the Nuvio tracker's issue list — or on Ruvio's once
issues are enabled. Status: **draft, not yet filed** — file
before any public release that enables login.

---

**Title:** Permission question: third-party Rust client signing in to the official backend (login-only, addons sync)

Hi Nuvio maintainers,

I'm building **Ruvio**, an independent Rust-core port of the
Nuvio app (same Supabase backend configuration, no modified
server). Phase 6 enables, in the Rust core:

1. **Login-only** email/password sign-in against the official
   GoTrue backend (`/auth/v1/token?grant_type=password`), plus
   refresh/retrieve-user/sign-out. There is **no sign-up** in
   Ruvio — account creation stays in the official client.
2. **Addons sync** via the existing `addons` table and the
   `sync_push_addons` RPC (full-replace push with an origin
   client id), gated the same way as the Kotlin client
   (authenticated non-anonymous account; migration gate).

Provider credentials/API keys are never synced (local
SecureStore only), and tokens are stored in the platform
secure store.

Before enabling this in a public release I'd like confirmation:

1. Is login (and addons sync) from a third-party client against
   the official backend acceptable?
2. Does the `addons` table RLS / `sync_push_addons` RPC accept
   rows from this client as-is, or is there anything (origin id
   format, row shape) you'd like done differently?
3. Any objection to sync *writes* from a third-party client, or
   should Ruvio stay read/pull-only for sync?

Happy to adjust or keep the sync transports disabled until you
respond. Thank you for the app — Ruvio exists because of it.

---

Filing checklist:

- [ ] File on the Nuvio tracker; link the issue URL back into
      `docs/release-blockers.md` (RB-3) and `docs/phase6-design.md`.
- [ ] Keep login/addons sync enabled for throwaway-account dev
      testing only until maintainers respond or explicitly
      decline; release builds stay gated on the answer.
