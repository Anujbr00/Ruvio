# Ruvio build plan v3

Ruvio is a Rust port of the core of Nuvio (a Kotlin Multiplatform media app). It becomes its own project later and is not a permanent fork. This file supersedes every earlier build prompt. Where anything conflicts, this file wins.

## Build order and ownership

The agent builds the core first, and the UI starts only after the core is frozen.

- The agent is blind and works only on core crates and the FFI crate. It must not touch any UI code, Compose files or screens.
- The UI is rebuilt separately by the owner in Google AI Studio, as a Rust UI that replaces the Kotlin Compose UI. No UI work happens during the core phases.
- Only one writer at a time on the repository. AI Studio pushes straight to GitHub and cannot merge with the agent’s changes, so the UI work starts only after the core branch is finished and tagged.
- Before UI work starts, prototype one small screen on a real emulator to confirm the chosen Rust UI toolkit can start, scroll, take text input and show video. Slint on Android needs to own the whole activity, so check how video and the Media3 player fit before committing.
- Keep the UI work on its own branch, so a bad port never touches the core.
- Until the UI port ships, the Kotlin app stays in place and keeps working.

## Scope and shape

- Port the core, not the app. Compose stays the UI on Android and iOS. Rust owns state and services behind UniFFI.
- Core targets: video and audio playback support, sync, tracking.
- Never remove or break the Kotlin app. Rust is added alongside and switched in one module at a time, each behind a feature flag or a Kotlin interface so it can be turned off instantly.
- Never claim anything works until `cargo check` and `cargo test` have passed on real output.
- Do not delete features or stub code just to make a build pass. List anything disabled and why.

## Measured baseline (verified 2026-12-31: NuvioMobile pin e21694a)

- Pin: NuvioMobile `e21694a9e3ae60aa7192f3d899908c7dddf0ebff` ("bump version"). Verified identical: zero differing paths under `composeApp/` vs that commit, and the commit's tree matches NuvioMobile's blob-for-blob (2,541 blobs, 0 SHA differences; 4 submodule gitlinks also match). Files under `probe/` and `parity/` are harness additions, not app changes.
- Total Kotlin (commonMain+androidMain+iosMain): 250,038 lines. commonMain 211,673 lines (961 files), androidMain 29,630 (204), iosMain 8,735 (118).
- Other source sets: desktopMain 67 (4 files), fullCommonMain 4,185 (17), androidFull 1,004 (10), iosFull 2,181 (10). Whole tree at the pin: 1,821 `.kt` files.
- commonTest: 46,466 lines (313 files). Parity fixtures come from here, not written fresh.
- Superseded Desktop-baseline estimates (NuvioDesktop HEAD 2026-12-30; not re-measured for this pin): total 264,417 lines (commonMain 227,690, androidMain 27,725, iosMain 9,002), commonTest 46,679; Compose UI inside commonMain 74,126 lines (32.6%); portable target 114,618 lines (43%); floor excluding screen-file logic 90,835 (34%); clean logic testable without Android 84,754.
- Ruvio today: 28 crates, 82 files, about 25,000 lines, never fully compiled on the host.
- Upstream grows about 6,000 lines a week.

## Upstream rule

- Pin one Nuvio commit. Ignore everything newer until a milestone is done.
- Re-sync to a newer commit only between milestones, never in the middle of one.
- Stop point: once Ruvio passes the parity tests for phases 1 to 4 on the pinned commit, stop tracking Nuvio. After that Nuvio is a reference only. Copy what is wanted, nothing automatically.

## Phase 0: compile gate (current stage)

Goal: get the existing 25,000 lines compiling, then freeze them.

CI status so far: the Android arm64 job passes and produces the ruvio-ffi shared library. The host job is still failing crate by crate.

Rules for this stage:

1. CI runs `cargo check --workspace --all-targets --keep-going`. No `cargo build`, no `cargo test` yet. Tests hit Supabase, TMDB, Trakt and debrid over the network and fail for reasons unrelated to compiling.
2. Each round, fix ALL reported errors across all crates, not one crate at a time.
3. While check is red, add no features and no new code beyond what fixes errors.
4. Consider building on a local machine with a Rust toolchain: much faster than waiting on CI.
5. When check is green: freeze that code, tag it, and report. Expect to keep 60 to 70 percent after the first green check. That figure is a guess, not a measurement.
6. Android job stays arm64-v8a only. Add other ABIs after the host check is green.
7. CI log files committed to the branch must never contain secrets. Remove the ci-logs folder and its workflow step before any merge.
8. The access token for the agent is fine-grained, scoped to this one repo only, and has an expiry date.

## Phase 0.5: test triage

- Run `cargo test --workspace`. Mark every test that needs the network or an account as ignored.
- Goal: all offline tests pass. Network tests run only on demand.

## Milestone before Phase 1: ruvio-probe

- Desktop only binary that parses a real addon manifest and a stream list and prints canonical JSON.
- Diff its output against fixtures captured from the Kotlin app.
- No Android, no FFI, no Gradle in this milestone.

## Phase order

1. Value types and pure parsers: addon URL building, manifest, catalog, meta, stream, subtitle formats, video hash.
2. Platform seams: HTTP client, storage, secret store, settings and config, clock and logging traits. Everything after this is written against these traits.
3. Library, progress, watched rules, continue watching.
4. TMDB and the addons manager.
5. Debrid: read-only resolution first, tokens in the secret store.
6. Nuvio login and sync (see Nuvio account rules below).
7. Downloads, P2P and Usenet as a separate track after the core.

After each module: a cheap `cargo check` only. Tests run at milestones, not after every change. If a check goes red, fix it before writing anything new.

## Nuvio account rules

- Users sign in with their existing Nuvio account. Ruvio sends only data Nuvio already understands, nothing new.
- Use only endpoints documented in Nuvio’s Server API docs. Do not copy undocumented endpoints seen in third-party tools.
- Confirm sign up is documented. If not, send users to nuvio.tv to create the account and handle login only.
- Library, addons and plugins sync are full replace operations. Always pull first, merge, then push. Never push a partial list. Test only on a throwaway account.
- Open a GitHub issue with the Nuvio maintainers asking if third-party clients are welcome, and wait for a clear answer before shipping login to real users.
- Do not use the Nuvio name or logo as Ruvio’s own. State that Ruvio is unofficial.
- Nuvio is GPL-3.0. Ruvio must also be GPL-3.0 if distributed, with source available and copyright notices kept.

## Dropped, with the reason

- The UI port. Slint on Android needs NativeActivity so it cannot sit inside the Compose activity, and it has no video element. Dioxus 0.8 is alpha. The UI port costs more than every other phase combined.
- Trakt, Simkl and MDBList. Their OAuth client IDs are not in the public repo. Not portable until Ruvio registers its own OAuth apps. Until then, watch history syncs through Nuvio.
- Rewriting the Go Usenet engine. It is 47,457 lines of Go. Keep it behind its current process boundary.
- Decoders, libass, QuickJS. Keep them as they are.

## FFI

- UniFFI, pinned exactly: `uniffi = "=0.33.0"`.
- Keep the surface callback-free. Async functions become suspend functions on the Kotlin side. Events come out through `async fn next_event(timeout_ms) -> Option<CoreEvent>`.
- No byte buffers and no player session across the boundary.
- One error enum mapped to a Kotlin sealed class.

## Storage

- Kotlin storage persists JSON property documents, not rows. The Rust module is a rewrite, not a port. Budget about 5,000 lines of SQLite. Give it its own phase inside phase 2.

## Screen-file logic

- About 23,783 lines of logic sit inside screen, page, section and component files. Decide file by file, in writing, before Phase 1 starts.

## Parity testing

- One fixture corpus at `parity/fixtures/<module>/<case>.json`: input plus expected output, captured once from the Kotlin code against recorded real responses, then frozen.
- `cargo test` reads it. JUnit reads the same directory. Neither calls the other.
- Compare canonical JSON with sorted keys on both sides.
- About a dozen on-device tests that actually cross the shared library: init, one parse, one store round trip, one cancelled async call, one mapped error.
- Optional: a debug-only shadow mode that routes one call to Rust, logs a diff, and never uses the Rust answer.

## Player, for when it comes

- Android video stays in a SurfaceView driven by Media3. Rust never touches pixels.
- Desktop uses libmpv2. Android uses the libmpv Maven package. One crate does not cover both.
- The trait is a player-session seam, not a decoder seam: open, command, observe\_property, on\_event, attach\_surface, seek.
- Rust decoders are only a later experiment. Hardware decoding through MediaCodec comes first.

## Packaging

- The Android build already sets up jniLibs. A Rust shared library per ABI slots into that pattern.

## Reporting after every task

- What changed.
- Exact commands run and whether they passed.
- What is still untested.
- The next safe step, and nothing beyond it.
