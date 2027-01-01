# Backlog

Items deferred past their natural phase, recorded at Phase 3
close (2027-01-01). Release blockers live in
`docs/release-blockers.md`; this file is for non-blocking
future work.

## BL-1 — Shuffle resume (`EpisodeShuffleRepository`)

- **What:** port the Kotlin shuffle feature so the resume
  prompt's shuffle branch becomes real (today Phase 3's
  resume prompt takes shuffle as a caller-supplied hint,
  `crates/ruvio-library/src/resume_prompt.rs:19`):
  - `features/shuffle/EpisodeShuffleRepository.kt` —
    `EpisodeShuffleProfile{available, shows}`, `readProfile`,
    `setAvailable`, `save(contentId, settings, profileId)`,
    per-profile persistence via `EpisodeShuffleStorage`
    (prefs file `episode_shuffle`, currently unmapped in
    `crates/ruvio-storage/src/migration.rs` `UNMAPPED_STORES`).
  - `features/shuffle/EpisodeShuffle.kt` — `EpisodeShuffle`
    session store (96-session LRU, per
    profile/content/surface/includeWatched key, picker-history
    inheritance, `clearSelection` on settings save).
  - `features/shuffle/RandomEpisodePicker.kt` — candidate
    filtering (released episodes only, `todayIsoDate`),
    watched/completed exclusion, unseen-first pool,
    last-picked avoidance.
  - `features/shuffle/ShuffleEpisodeState.kt` —
    `watchedShuffleEpisodes`, `shuffleEpisodeProgress`
    (max by `lastUpdatedEpochMs`), `shufflePrimaryAction`.
  - Importer mapping for `episode_shuffle` (its own step,
    same pattern as Phase 3 step 4 Q1-A).
- **Proposed phase:** **4.5 — after Phase 4 (TMDB + addons
  manager), before Phase 5 (Debrid)** in the build-plan order
  (`docs/Ruvio_build_plan_v3.md` §Phase order). Rationale: it
  needs only inputs Phase 4 finishes — `MetaVideo` lists from
  addon/TMDB metadata — plus Phase 3's watched/progress
  lookups and the `todayIsoDate` composition-root seam (Q2).
  No playback engine is needed for the repository/picker
  core; only the DETAIL/HOME/PLAYBACK surface wiring waits
  for the shell.
- **Risks / notes:**
  - `Random.Default` is nondeterministic: port behind an
    injected seeded RNG + injected clock, and mirror-test
    the deterministic parts (candidate pools, history,
    session keys) rather than exact picks.
  - Session state (shown ids, last picked, 96-cap eviction)
    is in-memory only in Kotlin — keep it non-persisted.
  - `episode_shuffle` stays unmapped (blocks migration
    completeness, G3) until its importer step lands.
- **Out of scope for BL-1:** `EpisodeShuffleSheet` /
  `ShuffleBadge` UI (shell phase).
