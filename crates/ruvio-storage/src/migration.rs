//! Legacy-store migration + the sync gate (Phase 2 §3.3, gates G1–G3).
//!
//! Migration state is persisted **in the destination store itself**
//! under [`MIGRATION_STATE_KEY`] (plus a `meta.migration_state` mirror
//! on SQLite), so the block below survives an app restart by
//! construction: a fresh store instance opened on the same file/DB
//! reads the same state. [`assert_sync_allowed`] is the gate every
//! sync-push entry point must pass (G1).
//!
//! Completeness (G3): a migration may be marked `complete` only when
//! every discovered legacy store that holds user data is mapped. The
//! unmapped Kotlin stores from the inventory
//! (`docs/phase2-design.md`, 17 originally; the continue-watching
//! preferences and resume-prompt stores were mapped in Phase 3
//! step 4, and `nuvio_cw_enrichment` in Phase 4 step 8) are
//! listed in [`UNMAPPED_STORES`]; an
//! unmapped store file in the legacy dir keeps the state `incomplete`
//! and is named in the state and the report. One store is declared
//! droppable (Phase 3 close, user-approved): `nuvio_member_access`
//! (see [`DROPPABLE_STORES`]) — other caches
//! (`nuvio_binge_group_cache`, `nuvio_stream_link_cache`,
//! `nuvio_avatar_cache`) remain blocking until mapped or explicitly
//! declared droppable with justification.
//!
//! Secrets (G2): keys classified as token/credential/password/PIN
//! material — and every key of the secure-mapped stores — go to the
//! [`SecureStore`] only, never to the kv store. Classification is also
//! applied **inside values**: JSON documents are walked recursively
//! and string leaves scanned for URL-embedded secrets. Extracted
//! secrets are replaced in the kv copy by markers
//! ([`SECRET_MARKER_PREFIX`] / [`SECRET_REF_KEY`]) and stored in the
//! SecureStore under `<key>#<path>` derived keys — extraction is
//! **lossless**: [`RehydratingStore`](crate::RehydratingStore) reads
//! through the normal `KeyValueStore` API and stitches the original
//! values back, so addon/server URLs used or synced are byte-exact
//! while secret values never appear in kv. Secrets are written before
//! the kv entry they were extracted from, so an interruption can never
//! leave a secret solely in kv.
//!
//! Reconciliation: the importer keeps a manifest in the destination
//! (`__migration_manifest__`: per-store destination keys → salted
//! value hashes; the salt lives in the SecureStore, so a leaked kv
//! file alone cannot brute-force PIN-classified secrets). Reruns
//! delete destination keys whose source keys vanished (rename =
//! delete + add), but a key whose current value no longer matches its
//! manifested hash was edited by Ruvio itself and is **never**
//! overwritten or deleted by a rerun ("dirty" preservation). Keys
//! Ruvio created itself (never manifested) are likewise untouched
//! — with one exception (Phase 5 step 1): kv copies of source keys
//! the current classifier routes to SecureStore are scrubbed
//! (stitched value moved secure-first, then kv plaintext deleted)
//! on rerun, so a classifier tightening can never leave token
//! material behind in kv.
//! The manifest is written plan-first (before deletes/writes), so a
//! crash mid-store still reconciles correctly on the next rerun.
//!
//! Legacy detection (item: fresh installs): [`legacy_data_present`]
//! scans a *legacy source* directory for `.json`/`.xml` store files,
//! ignoring Ruvio's own live files (`ruvio-kv.json`,
//! `ruvio-secure.json`) — a fresh install's data dir is not mistaken
//! for legacy data. **iOS:** UserDefaults is not filesystem-visible,
//! so core cannot detect unimported iOS legacy data today (needs the
//! FFI bridge to enumerate defaults). Until that bridge exists, iOS
//! sync is blocked unless the migration state is `complete`
//! (`assert_sync_allowed_for_platform` + the sync gate's cfg force).
//!
//! Execution model: import writes directly into the destination store
//! (resumable, skip-if-identical) instead of the §3.3 temp-DB-then-rename
//! sketch. Justification: destinations are trait objects — including
//! the live JSON backend (D7) — where rename semantics do not exist;
//! the G1 gate already guarantees partial state never syncs; and
//! resumability avoids re-reading the whole legacy corpus after an
//! interruption. Changed source values overwrite on rerun when the
//! destination entry is still migration-owned (hash matches the
//! manifest); Ruvio-edited entries are preserved (see above).
//!
//! Source format (Phase 2 core): one JSON document per legacy store,
//! `<prefs_name>.json` containing a flat `{key: value}` object (string
//! values verbatim; non-string JSON values stored as their JSON text),
//! plus the Rust `JsonFileStore` shape `ruvio-kv.json` (already-prefixed
//! flat map, identity keys). Android SharedPreferences XML extraction
//! happens at shell time, feeding this same importer. Legacy files are
//! only ever read — never written.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{KeyValueStore, SecureStore, StoreError, StoreResult};

/// Reserved kv key holding the JSON-encoded [`MigrationState`].
pub const MIGRATION_STATE_KEY: &str = "__migration_state__";

/// Reserved kv key holding the migration manifest (per-store
/// destination keys → salted value hashes; see module docs).
pub const MIGRATION_MANIFEST_KEY: &str = "__migration_manifest__";

/// SecureStore key holding the manifest hash salt.
pub const MIGRATION_SALT_KEY: &str = "__migration_salt__";

/// Prefix of inline secret markers stored in kv in place of secret
/// values: `__ruvio_secret__:<derived-key>`.
pub const SECRET_MARKER_PREFIX: &str = "__ruvio_secret__:";

/// JSON object key marking whole-subtree secret references:
/// `{"__ruvio_secret_ref__": "<derived-key>"}` (secure value holds the
/// JSON text of the original subtree).
pub const SECRET_REF_KEY: &str = "__ruvio_secret_ref__";

/// Store name for the Rust JsonFileStore-shaped source file.
pub const RUVIO_KV_STORE: &str = "ruvio-kv";

/// Reserved kv key marking that the one-time startup secret scrub
/// (see [`run_one_time_secret_kv_scrub`]) has completed on this
/// install. Versioned: a future classifier tightening gets a v2 key
/// and its own one-time pass; v1 never reruns.
pub const SECRET_KV_SCRUB_V1_KEY: &str = "__ruvio_secret_kv_scrub_v1__";

/// v2 marker: the deleted whole-snapshot debrid blob (`debrid_settings`,
/// Phase 5 step 2 acceptance check). The blob's own key is not
/// secret-classified, so v1 never considered it — yet it serialized
/// provider API keys into kv. Installs that already ran v1 carry the
/// v1 marker but still hold the blob, hence a separate v2 pass:
/// extract keys to the SecureStore, delete the blob, mark v2 last.
pub const SECRET_KV_SCRUB_V2_KEY: &str = "__ruvio_secret_kv_scrub_v2__";

/// Persisted migration state. `NotStarted` is never written — it is
/// what an absent state key reads as (fresh install / never attempted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MigrationState {
    Complete,
    Incomplete { pending: Vec<String> },
    Failed { error: String },
    NotStarted,
}

pub async fn read_migration_state(store: &dyn KeyValueStore) -> StoreResult<MigrationState> {
    match store.get(MIGRATION_STATE_KEY).await? {
        None => Ok(MigrationState::NotStarted),
        Some(raw) => match serde_json::from_str::<MigrationState>(&raw) {
            Ok(state) => Ok(state),
            // Fail closed: unreadable state blocks sync like a failure.
            Err(e) => Ok(MigrationState::Failed {
                error: format!("unreadable migration state: {e}"),
            }),
        },
    }
}

pub async fn write_migration_state(
    store: &dyn KeyValueStore,
    state: &MigrationState,
) -> StoreResult<()> {
    let raw = serde_json::to_string(state)
        .map_err(|e| StoreError::Serde(e))?;
    store.put(MIGRATION_STATE_KEY, &raw).await
}

/// G1 gate: Ok only when a migration has completed, or when none is
/// required. Incomplete/Failed (including state left behind by an
/// interrupted import, possibly from a previous app run) refuse with
/// [`StoreError::MigrationBlocked`].
///
/// `legacy_data_present` distinguishes "fresh install" from "legacy
/// data exists but was never imported": with no marker (`NotStarted`)
/// and legacy data present, sync is **blocked** — the data must be
/// imported first. Shells compute the flag with
/// [`legacy_data_present`] over the legacy source dir (Kotlin prefs /
/// pre-migration export), not the live backend file.
pub async fn assert_sync_allowed(
    store: &dyn KeyValueStore,
    legacy_data_present: bool,
) -> StoreResult<()> {
    match read_migration_state(store).await? {
        MigrationState::Complete => Ok(()),
        MigrationState::NotStarted if !legacy_data_present => Ok(()),
        MigrationState::NotStarted => Err(StoreError::MigrationBlocked(
            "legacy data present but never imported".to_string(),
        )),
        MigrationState::Incomplete { pending } => Err(StoreError::MigrationBlocked(
            format!("migration incomplete (pending: {})", pending.join(", ")),
        )),
        MigrationState::Failed { error } => {
            Err(StoreError::MigrationBlocked(format!("migration failed: {error}")))
        }
    }
}

/// Filenames Ruvio itself owns in a data dir — never legacy data.
const RUVIO_OWNED_FILES: &[&str] = &["ruvio-kv.json", "ruvio-secure.json"];

/// Does `dir` look like an unimported legacy source? True when the
/// directory contains any `.json` store document or `.xml`
/// SharedPreferences file other than Ruvio's own live files
/// (`ruvio-kv.json`, `ruvio-secure.json`) — so a fresh install's data
/// dir full of Ruvio JSON files is **not** mistaken for legacy data.
/// Pass the legacy *source* dir (Kotlin prefs dir / pre-migration
/// export), not the live backend dir. Read-only; false for a
/// missing/empty dir.
pub fn legacy_data_present(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let path = e.path();
        if !path.is_file() {
            return false;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if RUVIO_OWNED_FILES.contains(&name) {
                return false;
            }
        }
        matches!(
            path.extension().and_then(|x| x.to_str()),
            Some("json") | Some("xml")
        )
    })
}

/// [`assert_sync_allowed`] with platform-default legacy detection.
/// Android/desktop: presence is computed from `legacy_dir` via
/// [`legacy_data_present`]. **iOS: detection is not implementable in
/// core** — UserDefaults (where iOS actuals persist) has no filesystem
/// representation the core can scan; enumerating it needs the FFI
/// bridge. Until that exists, iOS is treated as "legacy present", so
/// sync stays blocked on iOS unless a migration has explicitly
/// completed (state `complete`). Blocked-for-now is deliberate.
pub async fn assert_sync_allowed_for_platform(
    store: &dyn KeyValueStore,
    legacy_dir: Option<&Path>,
) -> StoreResult<()> {
    #[cfg(target_os = "ios")]
    let present = true;
    #[cfg(not(target_os = "ios"))]
    let present = legacy_dir.map(legacy_data_present).unwrap_or(false);
    #[cfg(target_os = "ios")]
    let _ = legacy_dir;
    assert_sync_allowed(store, present).await
}

/// Where a legacy store's keys land.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreTarget {
    /// kv store, keys prefixed with the given Rust prefix.
    Kv(&'static str),
    /// SecureStore, keys verbatim, never kv (G2).
    Secure,
}

/// One mapped Kotlin store (from the 51-store inventory in
/// `docs/phase2-design.md`). File-based stores only; the mapped
/// no-file stores (`DownloadSubtitleStorage`, `SimklAuthStorage`,
/// `SimklSyncStorage`, `TraktSyncStorage`) hold no importable file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreMapping {
    pub kotlin_store: &'static str,
    pub prefs_file: &'static str,
    pub target: StoreTarget,
}

pub const STORE_MAPPINGS: &[StoreMapping] = &[
    StoreMapping { kotlin_store: "AddonStorage", prefs_file: "nuvio_addons", target: StoreTarget::Kv("addons_") },
    StoreMapping { kotlin_store: "AuthStorage", prefs_file: "nuvio_auth", target: StoreTarget::Secure },
    StoreMapping { kotlin_store: "CalendarStorage", prefs_file: "nuvio_calendar", target: StoreTarget::Kv("calendar_") },
    StoreMapping { kotlin_store: "CollectionMobileSettingsStorage", prefs_file: "nuvio_collection_mobile_settings", target: StoreTarget::Kv("collections_") },
    StoreMapping { kotlin_store: "CollectionStorage", prefs_file: "nuvio_collections", target: StoreTarget::Kv("collections_") },
    StoreMapping { kotlin_store: "ContinueWatchingEnrichmentStorage", prefs_file: "nuvio_cw_enrichment", target: StoreTarget::Kv("") },
    StoreMapping { kotlin_store: "ContinueWatchingPreferencesStorage", prefs_file: "nuvio_continue_watching_preferences", target: StoreTarget::Kv("") },
    StoreMapping { kotlin_store: "DebridSettingsStorage", prefs_file: "nuvio_debrid_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "DownloadsStorage", prefs_file: "nuvio_downloads", target: StoreTarget::Kv("downloads_") },
    StoreMapping { kotlin_store: "HomeCatalogSettingsStorage", prefs_file: "nuvio_home_catalog_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "LibraryDisplaySettingsStorage", prefs_file: "nuvio_library_display_settings", target: StoreTarget::Kv("library_") },
    StoreMapping { kotlin_store: "LibraryStorage", prefs_file: "nuvio_library", target: StoreTarget::Kv("library_") },
    StoreMapping { kotlin_store: "MdbListSettingsStorage", prefs_file: "nuvio_mdblist_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "MetaScreenSettingsStorage", prefs_file: "nuvio_meta_screen_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "P2pSettingsStorage", prefs_file: "torrent_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "PlatformMdbListSyncStorage", prefs_file: "nuvio_mdblist_sync", target: StoreTarget::Kv("mdblist_") },
    StoreMapping { kotlin_store: "PlayerSettingsStorage", prefs_file: "nuvio_player_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "PlayerTrackPreferenceStorage", prefs_file: "nuvio_player_track_preferences", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "ProfilePinCacheStorage", prefs_file: "nuvio_profile_pin_cache", target: StoreTarget::Secure },
    StoreMapping { kotlin_store: "ProfileStorage", prefs_file: "nuvio_profile_cache", target: StoreTarget::Kv("profiles_") },
    StoreMapping { kotlin_store: "ResumePromptStorage", prefs_file: "nuvio_resume_prompt", target: StoreTarget::Kv("") },
    StoreMapping { kotlin_store: "SentrySettingsStorage", prefs_file: "nuvio_sentry_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "ServerConfigurationStorage", prefs_file: "server_configuration", target: StoreTarget::Kv("servers_") },
    StoreMapping { kotlin_store: "ServerStorage", prefs_file: "nuvio_servers", target: StoreTarget::Kv("servers_") },
    StoreMapping { kotlin_store: "StreamBadgeSettingsStorage", prefs_file: "nuvio_stream_badge_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "ThemeSettingsStorage", prefs_file: "nuvio_theme_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "TmdbSettingsStorage", prefs_file: "nuvio_tmdb_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "TraktAuthStorage", prefs_file: "nuvio_trakt_auth", target: StoreTarget::Kv("trakt_") },
    StoreMapping { kotlin_store: "TraktCommentsStorage", prefs_file: "nuvio_trakt_comments", target: StoreTarget::Kv("trakt_") },
    StoreMapping { kotlin_store: "TraktLibraryStorage", prefs_file: "nuvio_trakt_library", target: StoreTarget::Kv("library_") },
    StoreMapping { kotlin_store: "TraktSettingsStorage", prefs_file: "nuvio_trakt_settings", target: StoreTarget::Kv("settings_") },
    StoreMapping { kotlin_store: "WatchProgressStorage", prefs_file: "nuvio_watch_progress", target: StoreTarget::Kv("watch_progress_") },
    StoreMapping { kotlin_store: "WatchedStorage", prefs_file: "nuvio_watched", target: StoreTarget::Kv("watched_") },
];

/// Kotlin stores with no Rust mapping yet (inventory). Their presence
/// in a legacy dir blocks migration completeness (G3). The last,
/// `SubtitleFontStorage`, keeps no prefs file and so cannot appear in
/// discovery; it still blocks any future "all stores mapped" claim.
/// (`nuvio_continue_watching_preferences` and `nuvio_resume_prompt`
/// left this list in Phase 3 step 4 — mapped with `""` prefixes per
/// Q1-A; `nuvio_cw_enrichment` was mapped in Phase 4 step 8
/// (verbatim keys, `""` prefix);
/// `nuvio_member_access` left this list at Phase 3 close — declared
/// droppable, see [`DROPPABLE_STORES`].)
pub const UNMAPPED_STORES: &[&str] = &[
    "nuvio_avatar_cache",
    "nuvio_binge_group_cache",
    "nuvio_card_depth_style",
    "nuvio_custom_poster_url",
    "nuvio_discover_selection",
    "nuvio_episode_release_notifications",
    "episode_shuffle",
    "nuvio_poster_card_style",
    "nuvio_search_history",
    "nuvio_season_view_mode",
    "nuvio_stream_link_cache",
    "nuvio_sync_client_identity",
    "SubtitleFontStorage",
];

/// Stores explicitly declared droppable (prefs file, justification).
/// Declaring a store droppable requires recorded per-store
/// justification that it holds no user data (G3); cache candidates
/// stay unmapped-blocking until that evidence exists.
pub const DROPPABLE_STORES: &[(&str, &str)] = &[
    (
        "nuvio_member_access",
        "Declared droppable at Phase 3 close (user-approved, \
         2027-01-01): server-derived cache only. Its sole writer for \
         `access_payload` is MemberAccessRepository.saveRemote \
         (MemberAccessRepository.kt:154), persisting \
         StoredMemberAccess{userId, tier, entitlements} (enum names \
         only) fetched from RPC get_my_member_access \
         (MemberAccessRemoteDataSource.kt:8); the stored value is \
         re-fetched on auth change and on a 15-minute verification \
         loop (MemberAccessRepository.kt:41-63), and \
         `background_catalog_payload`/images are server assets in \
         OS-evictable cacheDir (MemberAssetStorage.android.kt). \
         Nothing user-authored, secret, or irreplaceable; worst case \
         on drop is cosmetic entitlements unavailable until the next \
         successful fetch. See docs/phase3-design.md §7.1 and \
         docs/release-blockers.md Phase 3 addendum.",
    ),
];

/// Classify a key as secret material (G2): segment match (split on
/// non-alphanumerics and camelCase humps) against
/// token/password/passwd/pin/secret/credential/apikey/auth/
/// authorization, or an `api_key`/`api-key` substring. Segment
/// matching avoids false positives like `author` or `shipping`.
/// (`authorization` joined the list in Phase 5 step 1: debrid
/// pending-device-authorization payloads carry live device
/// codes; a repo-wide key sweep confirmed no other Kotlin
/// prefs key uses the segment.)
pub fn is_secret_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    if lower.contains("api_key") || lower.contains("api-key") {
        return true;
    }
    let mut segments: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in key.chars() {
        if !ch.is_alphanumeric() {
            if !cur.is_empty() {
                segments.push(cur.to_lowercase());
                cur.clear();
            }
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower && !cur.is_empty() {
            segments.push(cur.to_lowercase());
            cur.clear();
        }
        prev_lower = ch.is_lowercase();
        cur.push(ch);
    }
    if !cur.is_empty() {
        segments.push(cur.to_lowercase());
    }
    segments.iter().any(|s| {
        matches!(
            s.as_str(),
            "token"
                | "tokens"
                | "password"
                | "passwd"
                | "pin"
                | "secret"
                | "secrets"
                | "credential"
                | "credentials"
                | "apikey"
                | "auth"
                | "authorization"
        )
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// True only when the persisted state was written `complete`.
    pub complete: bool,
    /// Keys written per store (kv + secure), by store name.
    pub store_counts: BTreeMap<String, usize>,
    /// Secret ops routed to the SecureStore (whole-key secrets +
    /// extracted nested/URL secrets).
    pub secret_keys: usize,
    /// Keys already present (idempotent re-run skips).
    pub skipped_existing: usize,
    /// Discovered stores with no mapping (block completeness, G3).
    pub unmapped_stores: Vec<String>,
}

/// Outcome of [`run_one_time_secret_kv_scrub`]. Counts only — never
/// key names or values, so it is always safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretKvScrubReport {
    /// True when the v1 completion marker was already present and
    /// the pass was skipped entirely.
    pub already_ran: bool,
    /// Plaintext secret entries removed from kv (moved to the
    /// SecureStore first, or deleted because a SecureStore value
    /// already won / the key was tombstoned).
    pub scrubbed_keys: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error("io error reading legacy stores: {0}")]
    Io(#[from] std::io::Error),
    #[error("corrupt legacy store '{store}': {reason}")]
    CorruptStore { store: String, reason: String },
    #[error("store error during migration: {0}")]
    Store(#[from] StoreError),
}

fn value_to_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Query-parameter names treated as secret material when embedded in
/// URL string values.
const SECRET_URL_PARAMS: &[&str] = &[
    "api_key", "apikey", "api-key", "token", "access_token", "refresh_token",
    "auth", "password", "passwd", "pwd", "secret", "key", "sig",
    "signature", "session", "session_id", "sessionid", "pin",
    "credential", "credentials",
];

fn join_path(path: &str, segment: &str) -> String {
    if path.is_empty() {
        segment.to_string()
    } else {
        format!("{path}.{segment}")
    }
}

fn url_suffix(path: &str, param: &str) -> String {
    if path.is_empty() {
        param.to_string()
    } else {
        format!("{path}:{param}")
    }
}

/// Redact one URL substring: strip userinfo and secret-named query
/// parameters, returning (cleaned_url, [(suffix, secret_text)]).
fn redact_url(url: &str, path: &str, key: &str) -> (String, Vec<(String, String)>) {
    let mut found: Vec<(String, String)> = Vec::new();
    let Some(scheme_end) = url.find("://").map(|i| i + 3) else {
        return (url.to_string(), found);
    };
    let (scheme, rest) = url.split_at(scheme_end);
    let (before_frag, frag) = match rest.find('#') {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    let auth_end = before_frag
        .find(|c| c == '/' || c == '?')
        .unwrap_or(before_frag.len());
    let (authority, tail) = before_frag.split_at(auth_end);
    let authority_owned: String;
    let authority = match authority.rfind('@') {
        Some(at) => {
            let suffix = url_suffix(path, "userinfo");
            found.push((suffix.clone(), authority[..at].to_string()));
            authority_owned =
                format!("{SECRET_MARKER_PREFIX}{key}#{suffix}@{}", &authority[at + 1..]);
            &authority_owned
        }
        None => authority,
    };
    let mut cleaned_tail = tail.to_string();
    if let Some(q) = tail.find('?') {
        let (p, query) = tail.split_at(q + 1);
        let mut kept: Vec<String> = Vec::new();
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let name = pair.split('=').next().unwrap_or("");
            let lname = name.to_lowercase();
            if SECRET_URL_PARAMS.contains(&lname.as_str()) {
                match pair.split_once('=') {
                    Some((_, val)) => {
                        let suffix = url_suffix(path, &lname);
                        found.push((suffix.clone(), val.to_string()));
                        kept.push(format!("{name}={SECRET_MARKER_PREFIX}{key}#{suffix}"));
                    }
                    None => kept.push(pair.to_string()),
                }
            } else {
                kept.push(pair.to_string());
            }
        }
        cleaned_tail = if kept.is_empty() {
            p.trim_end_matches('?').to_string()
        } else {
            format!("{p}{}", kept.join("&"))
        };
    }
    let mut out = format!("{scheme}{authority}{cleaned_tail}");
    if let Some(f) = frag {
        out.push_str(f);
    }
    (out, found)
}

/// Scan a string for the first URL-like span and redact embedded
/// secrets in it. Non-URL strings pass through unchanged.
fn redact_url_secrets(s: &str, path: &str, key: &str) -> (String, Vec<(String, String)>) {
    let Some(pos) = s.find("://") else {
        return (s.to_string(), Vec::new());
    };
    let bytes = s.as_bytes();
    let mut start = pos;
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric()
            || matches!(bytes[start - 1], b'+' | b'-' | b'.'))
    {
        start -= 1;
    }
    let mut end = pos + 3;
    while end < s.len() {
        let c = bytes[end] as char;
        if c.is_whitespace() || c == '"' || c == '<' {
            break;
        }
        end += 1;
    }
    let (cleaned, found) = redact_url(&s[start..end], path, key);
    if found.is_empty() {
        return (s.to_string(), found);
    }
    let mut out = String::with_capacity(s.len());
    out.push_str(&s[..start]);
    out.push_str(&cleaned);
    out.push_str(&s[end..]);
    (out, found)
}

/// Recursively sanitize a JSON value: secret-classified object fields
/// are recorded in `found` (with `#`-relative paths) and dropped;
/// string leaves get URL-secret redaction.
fn sanitize_json(
    value: &serde_json::Value,
    path: String,
    key: &str,
    found: &mut Vec<(String, String)>,
) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let child = join_path(&path, k);
                if is_secret_key(k) {
                    found.push((child.clone(), value_to_text(v)));
                    if matches!(v, serde_json::Value::String(_)) {
                        out.insert(
                            k.clone(),
                            serde_json::Value::String(format!(
                                "{SECRET_MARKER_PREFIX}{key}#{child}"
                            )),
                        );
                    } else {
                        out.insert(
                            k.clone(),
                            serde_json::json!({ SECRET_REF_KEY: format!("{key}#{child}") }),
                        );
                    }
                } else {
                    out.insert(k.clone(), sanitize_json(v, child, key, found));
                }
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| sanitize_json(v, join_path(&path, &i.to_string()), key, found))
                .collect(),
        ),
        serde_json::Value::String(s) => {
            let (cleaned, url_found) = redact_url_secrets(s, &path, key);
            found.extend(url_found);
            serde_json::Value::String(cleaned)
        }
        other => other.clone(),
    }
}

/// Split a stored text value into (kv-safe text, extracted secrets as
/// (path-suffix, secret_text)). Values containing no secrets come back
/// byte-identical (verbatim fidelity for the common case).
pub(crate) fn sanitize_value_text(key: &str, text: &str) -> (String, Vec<(String, String)>) {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        match &v {
            serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                let mut found = Vec::new();
                let cleaned = sanitize_json(&v, String::new(), key, &mut found);
                if found.is_empty() {
                    (text.to_string(), found)
                } else {
                    (cleaned.to_string(), found)
                }
            }
            serde_json::Value::String(inner) => {
                let (cleaned, found) = redact_url_secrets(inner, "", key);
                if found.is_empty() {
                    (text.to_string(), found)
                } else {
                    (serde_json::Value::String(cleaned).to_string(), found)
                }
            }
            _ => (text.to_string(), Vec::new()),
        }
    } else {
        redact_url_secrets(text, "", key)
    }
}

// ---- Manifest: reconciliation + Ruvio-edit preservation ----

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn hash_text(salt: &[u8], text: &str) -> String {
    let mut buf = Vec::with_capacity(salt.len() + text.len());
    buf.extend_from_slice(salt);
    buf.extend_from_slice(text.as_bytes());
    format!("{:016x}", fnv1a64(&buf))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreManifest {
    /// Rust key prefix for this store (derives source key names from
    /// destination keys, for tombstoning derived secrets).
    #[serde(default)]
    prefix: String,
    kv: BTreeMap<String, String>,
    secure: BTreeMap<String, String>,
    /// Destination keys Ruvio deleted after migration: reruns must
    /// never resurrect them (written by `RehydratingStore::remove`).
    #[serde(default)]
    deleted_kv: std::collections::BTreeSet<String>,
    #[serde(default)]
    deleted_secure: std::collections::BTreeSet<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Manifest {
    stores: BTreeMap<String, StoreManifest>,
}

pub(crate) async fn load_manifest(target: &dyn KeyValueStore) -> crate::StoreResult<Manifest> {
    match target.get(MIGRATION_MANIFEST_KEY).await? {
        Some(raw) => Ok(serde_json::from_str(&raw).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "corrupt migration manifest; treating as empty");
            Manifest::default()
        })),
        None => Ok(Manifest::default()),
    }
}

pub(crate) async fn save_manifest(
    target: &dyn KeyValueStore,
    manifest: &Manifest,
) -> crate::StoreResult<()> {
    let raw = serde_json::to_string(manifest).map_err(StoreError::Serde)?;
    Ok(target.put(MIGRATION_MANIFEST_KEY, &raw).await?)
}

/// Get-or-create the manifest salt in the SecureStore (never in kv:
/// salted hashes stop a leaked kv file from brute-forcing short
/// secrets such as PINs).
pub(crate) async fn migration_salt(secure: &dyn SecureStore) -> crate::StoreResult<Vec<u8>> {
    if let Some(existing) = secure.get(MIGRATION_SALT_KEY).await? {
        return Ok(existing.into_bytes());
    }
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seed = format!(
        "ruvio-migration-salt:{}:{}:{}",
        nanos,
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let h1 = fnv1a64(seed.as_bytes());
    let h2 = fnv1a64(format!("{seed}:{h1}").as_bytes());
    let salt = format!("{h1:016x}{h2:016x}");
    secure.put(MIGRATION_SALT_KEY, &salt).await?;
    Ok(salt.into_bytes())
}

/// Record a Ruvio-side deletion in the manifest: manifested kv keys
/// (and whole-key/derived SecureStore entries for the same source
/// key) become tombstones so importer reruns never resurrect them.
/// Best-effort=no: failures propagate (a silent pass would risk
/// resurrection on the next rerun).
pub(crate) async fn tombstone_removed_key(
    inner: &dyn KeyValueStore,
    secure: &dyn SecureStore,
    dest_key: &str,
) -> crate::StoreResult<()> {
    let mut manifest = load_manifest(inner).await?;
    let mut changed = false;
    for entry in manifest.stores.values_mut() {
        let mut derived_to_delete: Vec<String> = Vec::new();
        if entry.kv.remove(dest_key).is_some() {
            entry.deleted_kv.insert(dest_key.to_string());
            changed = true;
            if let Some(source) = dest_key.strip_prefix(entry.prefix.as_str()) {
                let derived_prefix = format!("{source}#");
                derived_to_delete = entry
                    .secure
                    .keys()
                    .filter(|k| k.starts_with(&derived_prefix) || k.as_str() == source)
                    .cloned()
                    .collect();
            }
        }
        for derived in &derived_to_delete {
            entry.secure.remove(derived);
            entry.deleted_secure.insert(derived.clone());
            secure.remove(derived).await?;
        }
        // Whole-key secret stored under the same name as a kv key
        // (secret-classified source keys share the name).
        if entry.secure.remove(dest_key).is_some() {
            entry.deleted_secure.insert(dest_key.to_string());
            secure.remove(dest_key).await?;
            changed = true;
        }
    }
    if changed {
        save_manifest(inner, &manifest).await?;
    }
    Ok(())
}

/// Clear tombstones for a destination key being (re)created through
/// `RehydratingStore::put`: the fresh value is Ruvio-owned from now on.
pub(crate) async fn clear_tombstones(
    inner: &dyn KeyValueStore,
    dest_key: &str,
) -> crate::StoreResult<()> {
    let mut manifest = load_manifest(inner).await?;
    let mut changed = false;
    for entry in manifest.stores.values_mut() {
        if entry.deleted_kv.remove(dest_key) {
            changed = true;
        }
        let source = dest_key.strip_prefix(entry.prefix.as_str()).unwrap_or(dest_key);
        let derived_prefix = format!("{source}#");
        let doomed: Vec<String> = entry
            .deleted_secure
            .iter()
            .filter(|k| k.as_str() == source || k.starts_with(&derived_prefix))
            .cloned()
            .collect();
        for d in doomed {
            entry.deleted_secure.remove(&d);
            changed = true;
        }
    }
    if changed {
        save_manifest(inner, &manifest).await?;
    }
    Ok(())
}

fn pending_authorization_source(dest_key: &str) -> Option<String> {
    // Importer-shaped pending payloads sit under the `settings_`
    // prefix; identity (`ruvio-kv`) copies carry the source name.
    if let Some(source) = dest_key.strip_prefix("settings_") {
        if source.starts_with("debrid_pending_device_authorization_") {
            return Some(source.to_string());
        }
    }
    if dest_key.starts_with("debrid_pending_device_authorization_") {
        return Some(dest_key.to_string());
    }
    None
}

#[derive(Debug)]
struct SecretScrubCandidate {
    dest_key: String,
    source_key: String,
    store_name: Option<String>,
}

#[derive(Debug)]
enum SecretScrubAction {
    /// Delete the kv plaintext only (a SecureStore value wins, or
    /// the key was tombstoned).
    DeleteOnly,
    /// Secure-first move of the stitched plaintext.
    Move(String),
}

/// One-time startup scrub for installs migrated *before* a
/// classifier tightening (Phase 5 step 1: `authorization` became a
/// secret segment, so debrid pending-device-authorization payloads
/// stopped being plaintext kv).
///
/// The rerun scrub inside [`apply_store_plan`] only executes when a
/// shell reruns the legacy importer — nothing in app startup does
/// that, so an existing migrated install would keep the plaintext
/// indefinitely. Composition roots call this once at open, on the
/// **base** kv store (before any [`RehydratingStore`] wrap), and it:
/// 1. returns immediately when [`SECRET_KV_SCRUB_V1_KEY`] is present;
/// 2. finds candidate plaintext entries — manifested kv keys whose
///    source is now secret-classified, plus importer-shaped debrid
///    pending-authorization keys even if unmanifested;
/// 3. stitches, moves secure-first (Absent/Owned SecureStore class)
///    or deletes kv-only (Dirty/Foreign SecureStore value wins;
///    tombstoned keys never resurrect), updating the manifest
///    plan-first so every crash interleaving converges on rerun;
/// 4. writes the completion marker last.
///
/// Whole-key marker entries (`__ruvio_secret__:<source>`) are the
/// RehydratingStore convention and hold no plaintext — skipped.
/// Idempotent: a crash before the marker simply reruns the scan.
pub async fn run_one_time_secret_kv_scrub(
    target: &dyn KeyValueStore,
    secure: &dyn SecureStore,
) -> StoreResult<SecretKvScrubReport> {
    if target.get(SECRET_KV_SCRUB_V1_KEY).await?.is_some() {
        return Ok(SecretKvScrubReport {
            already_ran: true,
            scrubbed_keys: 0,
        });
    }

    let mut manifest = load_manifest(target).await?;
    let all_keys = target.keys().await?;

    // Candidates, keyed by destination kv key (deterministic order).
    let mut candidates: std::collections::BTreeMap<String, SecretScrubCandidate> =
        std::collections::BTreeMap::new();
    for dest_key in &all_keys {
        if let Some(source_key) = pending_authorization_source(dest_key) {
            candidates.insert(
                dest_key.clone(),
                SecretScrubCandidate {
                    dest_key: dest_key.clone(),
                    source_key,
                    store_name: None,
                },
            );
        }
    }
    let mut tombstoned_dest: HashSet<String> = HashSet::new();
    let mut tombstoned_source: HashSet<String> = HashSet::new();
    let mut manifested_secure_hashes: BTreeMap<String, String> = BTreeMap::new();
    for entry in manifest.stores.values() {
        tombstoned_dest.extend(entry.deleted_kv.iter().cloned());
        tombstoned_source.extend(entry.deleted_secure.iter().cloned());
        for (key, hash) in &entry.secure {
            manifested_secure_hashes.insert(key.clone(), hash.clone());
        }
    }
    for (store_name, entry) in &manifest.stores {
        for dest_key in entry.kv.keys() {
            let source = dest_key
                .strip_prefix(entry.prefix.as_str())
                .unwrap_or(dest_key.as_str());
            if !is_secret_key(source) {
                continue;
            }
            let candidate = candidates
                .entry(dest_key.clone())
                .or_insert_with(|| SecretScrubCandidate {
                    dest_key: dest_key.clone(),
                    source_key: source.to_string(),
                    store_name: Some(store_name.clone()),
                });
            if candidate.store_name.is_none() {
                candidate.store_name = Some(store_name.clone());
            }
        }
    }

    let salt = migration_salt(secure).await?;
    let mut planned: Vec<(SecretScrubCandidate, SecretScrubAction)> = Vec::new();
    for candidate in candidates.into_values() {
        let Some(kv_text) = target.get(&candidate.dest_key).await? else {
            continue;
        };
        // Exact whole-key marker: already secure-homed, no plaintext.
        if kv_text == format!("{SECRET_MARKER_PREFIX}{}", candidate.source_key) {
            continue;
        }
        let blocked = tombstoned_dest.contains(&candidate.dest_key)
            || tombstoned_source.contains(&candidate.source_key);
        let action = if blocked {
            SecretScrubAction::DeleteOnly
        } else {
            let class = classify(
                secure.get(&candidate.source_key).await?.as_deref(),
                manifested_secure_hashes.get(&candidate.source_key),
                &salt,
            );
            if matches!(class, DestClass::Absent | DestClass::Owned) {
                SecretScrubAction::Move(crate::stitch_value_text(&kv_text, secure).await?)
            } else {
                // Dirty/Foreign SecureStore value wins; the stray
                // kv plaintext is still deleted.
                SecretScrubAction::DeleteOnly
            }
        };
        planned.push((candidate, action));
    }

    // Plan-first manifest persist: record moved secrets' hashes
    // before touching any entry, so a crash replays idempotently.
    let mut manifest_changed = false;
    for (candidate, action) in &planned {
        if let (Some(store_name), SecretScrubAction::Move(text)) =
            (&candidate.store_name, action)
        {
            if let Some(entry) = manifest.stores.get_mut(store_name) {
                if !entry.secure.contains_key(&candidate.source_key) {
                    entry
                        .secure
                        .insert(candidate.source_key.clone(), hash_text(&salt, text));
                    manifest_changed = true;
                }
            }
        }
    }
    if manifest_changed {
        save_manifest(target, &manifest).await?;
    }

    let mut scrubbed_keys = 0usize;
    for (candidate, action) in planned {
        if let SecretScrubAction::Move(text) = &action {
            secure.put(&candidate.source_key, text).await?;
        }
        target.remove(&candidate.dest_key).await?;
        scrubbed_keys += 1;
        if let Some(store_name) = &candidate.store_name {
            if let Some(entry) = manifest.stores.get_mut(store_name) {
                entry.kv.remove(&candidate.dest_key);
                if let SecretScrubAction::Move(text) = &action {
                    entry
                        .secure
                        .insert(candidate.source_key.clone(), hash_text(&salt, text));
                }
                manifest_changed = true;
            }
        }
    }
    if manifest_changed {
        save_manifest(target, &manifest).await?;
    }

    // Marker last: any earlier failure reruns the whole (idempotent) pass.
    target.put(SECRET_KV_SCRUB_V1_KEY, "complete").await?;
    tracing::info!(
        scrubbed_keys,
        "one-time secret kv scrub complete"
    );
    Ok(SecretKvScrubReport {
        already_ran: false,
        scrubbed_keys,
    })
}

/// Whole-snapshot debrid settings blob kv keys (deleted in Phase 5
/// step 2): the Rust-native identity shape (`debrid_settings`, the
/// removed `save_debrid_settings` helper) and the importer-prefixed
/// shape (`settings_debrid_settings`).
const DEBRID_BLOB_KEYS: &[&str] = &["debrid_settings", "settings_debrid_settings"];

/// Normalize a provider id the way `ruvio-debrid::settings` does
/// (registered ids canonicalize; anything else is trimmed,
/// lowercased, runs of `[^a-z0-9_]` collapsed to one `_`). Storage
/// cannot depend on the debrid crate, so the registered-id
/// canonicalization is spelled out here (torbox/premiumize/
/// realdebrid — the same closed registry the settings repository
/// canonicalizes through).
fn normalize_debrid_provider_id(provider_id: &str) -> String {
    let trimmed = provider_id.trim();
    for known in ["torbox", "premiumize", "realdebrid"] {
        if trimmed.eq_ignore_ascii_case(known) {
            return known.to_string();
        }
    }
    let mut out = String::new();
    let mut in_run = false;
    for ch in trimmed.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' {
            out.push(ch);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    out
}

/// SecureStore base key (unscoped) for a provider API key: the
/// torbox/realdebrid special cases from
/// `ruvio-debrid::settings::provider_api_key_base_key`, generic
/// fallback otherwise. Callers append the profile scope.
fn debrid_api_key_base_key(normalized: &str) -> String {
    match normalized {
        "torbox" => "debrid_torbox_api_key".to_string(),
        "realdebrid" => "debrid_real_debrid_api_key".to_string(),
        other => format!("debrid_{other}_api_key"),
    }
}

/// Extract `(provider_id, api_key)` pairs from a deleted
/// whole-snapshot debrid blob (`DebridSettings` JSON:
/// `provider_api_keys` map). Tolerant: non-JSON or shapeless blobs
/// yield no pairs (the caller still deletes the blob — stranded
/// plaintext is worse than unrecoverable keys).
fn extract_debrid_blob_keys(blob_text: &str) -> Vec<(String, String)> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(blob_text) else {
        return Vec::new();
    };
    let Some(map) = value.get("provider_api_keys").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (provider_id, key_value) in map {
        if let Some(key) = key_value.as_str() {
            let key = key.trim();
            if !key.is_empty() {
                out.push((provider_id.clone(), key.to_string()));
            }
        }
    }
    out
}

/// One-time v2 startup scrub: the deleted whole-snapshot debrid
/// blob (see [`SECRET_KV_SCRUB_V2_KEY`]). Runs independently of the
/// v1 pass so installs that already completed v1 (marker present)
/// still get scrubbed. Composition roots call this at open, on the
/// **base** kv store, right after [`run_one_time_secret_kv_scrub`].
///
/// The removed blob helper was profile-agnostic (a single global
/// `debrid_settings` entry), so extracted keys land under profile
/// index 1 — the default/first profile every install starts with —
/// and only where no SecureStore value exists yet (an existing
/// value wins; the blob copy is deleted either way). Tombstoned
/// blob keys are deleted without extracting. The blob entry is
/// removed from the migration manifest when manifested, the v2
/// marker is written last, and the report carries counts only.
pub async fn run_one_time_secret_kv_scrub_v2(
    target: &dyn KeyValueStore,
    secure: &dyn SecureStore,
) -> StoreResult<SecretKvScrubReport> {
    if target.get(SECRET_KV_SCRUB_V2_KEY).await?.is_some() {
        return Ok(SecretKvScrubReport {
            already_ran: true,
            scrubbed_keys: 0,
        });
    }

    let mut manifest = load_manifest(target).await?;
    let mut tombstoned_dest: HashSet<String> = HashSet::new();
    for entry in manifest.stores.values() {
        tombstoned_dest.extend(entry.deleted_kv.iter().cloned());
    }

    let mut scrubbed_keys = 0usize;
    let mut manifest_changed = false;
    for blob_key in DEBRID_BLOB_KEYS.iter().copied() {
        let Some(kv_text) = target.get(blob_key).await? else {
            continue;
        };
        if !tombstoned_dest.contains(blob_key) {
            // Stitch first: a blob that passed through the importer
            // may carry inline secret markers instead of plaintext.
            let stitched = crate::stitch_value_text(&kv_text, secure).await?;
            for (provider_id, api_key) in extract_debrid_blob_keys(&stitched) {
                let normalized = normalize_debrid_provider_id(&provider_id);
                if normalized.is_empty() {
                    continue;
                }
                let base = debrid_api_key_base_key(&normalized);
                let dest_key = crate::profile_scoped_key(&base, "1");
                if secure.get(&dest_key).await?.is_none() {
                    secure.put(&dest_key, &api_key).await?;
                }
            }
        }
        target.remove(blob_key).await?;
        scrubbed_keys += 1;
        for entry in manifest.stores.values_mut() {
            if entry.kv.remove(blob_key).is_some() {
                manifest_changed = true;
            }
        }
    }
    if manifest_changed {
        save_manifest(target, &manifest).await?;
    }

    // Marker last: any earlier failure reruns the whole (idempotent) pass.
    target.put(SECRET_KV_SCRUB_V2_KEY, "complete").await?;
    tracing::info!(
        scrubbed_keys,
        "one-time debrid blob scrub complete"
    );
    Ok(SecretKvScrubReport {
        already_ran: false,
        scrubbed_keys,
    })
}

/// One planned destination write (kv xor SecureStore). Plans are built
/// purely from the parsed source document, then applied with manifest
/// reconciliation (see module docs).
enum PlannedWrite {
    Kv { key: String, text: String },
    Secure { key: String, text: String },
}

fn build_plan(
    doc: &BTreeMap<String, serde_json::Value>,
    prefix: &str,
    secure_all: bool,
) -> Vec<PlannedWrite> {
    let mut ops = Vec::new();
    for (key, value) in doc {
        let text = value_to_text(value);
        if secure_all || is_secret_key(key) {
            ops.push(PlannedWrite::Secure { key: key.clone(), text });
        } else {
            let (kv_text, found) = sanitize_value_text(key, &text);
            for (suffix, secret_text) in found {
                ops.push(PlannedWrite::Secure {
                    key: format!("{key}#{suffix}"),
                    text: secret_text,
                });
            }
            ops.push(PlannedWrite::Kv {
                key: format!("{prefix}{key}"),
                text: kv_text,
            });
        }
    }
    ops
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DestClass {
    Absent,
    /// Present and matches the manifested hash: migration-owned.
    Owned,
    /// Present but differs from the manifest: Ruvio edited it.
    Dirty,
    /// Present but never manifested: pre-existing / Ruvio-created.
    Foreign,
}

fn classify(current: Option<&str>, manifested: Option<&String>, salt: &[u8]) -> DestClass {
    match current {
        None => DestClass::Absent,
        Some(cur) => match manifested {
            None => DestClass::Foreign,
            Some(h) if hash_text(salt, cur) == *h => DestClass::Owned,
            Some(_) => DestClass::Dirty,
        },
    }
}

/// Apply one store's plan with reconciliation:
/// 1. persist merged manifest plan-first (crash-safe),
/// 1b. scrub reclassified sources (classifier change moved a
///     key kv -> SecureStore): stitched kv value to SecureStore
///     first, then delete the kv plaintext, all classes,
///     tombstones respected (Phase 5 step 1),
/// 2. delete manifested keys vanished from the source (unless dirty),
/// 3. write absent/owned-different entries; never overwrite dirty or
///    foreign entries; secrets before their kv entry (plan order),
/// 4. persist the final manifest entry.
/// Returns (destination_writes, unchanged_or_preserved_skips, secret_ops).
async fn apply_store_plan(
    store_name: &str,
    prefix: &str,
    plan: Vec<PlannedWrite>,
    target: &dyn KeyValueStore,
    secure: &dyn SecureStore,
    manifest: &mut Manifest,
    salt: &[u8],
) -> Result<(usize, usize, usize), MigrationError> {
    let old = manifest.stores.get(store_name).cloned().unwrap_or_default();

    let mut plan_kv: BTreeMap<String, String> = BTreeMap::new();
    let mut plan_secure: BTreeMap<String, String> = BTreeMap::new();
    for op in &plan {
        match op {
            PlannedWrite::Kv { key, text } => {
                plan_kv.insert(key.clone(), hash_text(salt, text));
            }
            PlannedWrite::Secure { key, text } => {
                plan_secure.insert(key.clone(), hash_text(salt, text));
            }
        }
    }

    // Classify current destination entries for planned keys.
    let mut dirty_kv: HashSet<String> = HashSet::new();
    let mut foreign_kv: HashSet<String> = HashSet::new();
    for k in plan_kv.keys() {
        let cur = target.get(k).await?;
        match classify(cur.as_deref(), old.kv.get(k), salt) {
            DestClass::Dirty => {
                dirty_kv.insert(k.clone());
            }
            DestClass::Foreign => {
                foreign_kv.insert(k.clone());
            }
            _ => {}
        }
    }
    let mut dirty_secure: HashSet<String> = HashSet::new();
    let mut foreign_secure: HashSet<String> = HashSet::new();
    for k in plan_secure.keys() {
        let cur = secure.get(k).await?;
        match classify(cur.as_deref(), old.secure.get(k), salt) {
            DestClass::Dirty => {
                dirty_secure.insert(k.clone());
            }
            DestClass::Foreign => {
                foreign_secure.insert(k.clone());
            }
            _ => {}
        }
    }

    // (1) Plan-first manifest persist: add new manifested hashes,
    // keep old hashes for existing keys (dirty detection baseline).
    let mut merged = old.clone();
    merged.prefix = prefix.to_string();
    for (k, h) in &plan_kv {
        if !merged.kv.contains_key(k) && !foreign_kv.contains(k) && !old.deleted_kv.contains(k) {
            merged.kv.insert(k.clone(), h.clone());
        }
    }
    for (k, h) in &plan_secure {
        if !merged.secure.contains_key(k)
            && !foreign_secure.contains(k)
            && !old.deleted_secure.contains(k)
        {
            merged.secure.insert(k.clone(), h.clone());
        }
    }
    manifest.stores.insert(store_name.to_string(), merged);
    save_manifest(target, manifest).await?;

    // (1b) Scrub reclassified sources: a whole-key SecureStore
    // op whose value still sits in kv under the old classifier
    // (e.g. debrid pending-device-authorization before the
    // `authorization` segment existed). Move secure-first —
    // stitched, so marker-quoted secrets restore whole — then
    // delete the kv plaintext. Applies to Owned/Dirty/Foreign
    // kv entries alike: token material must not persist in kv
    // under any reconciliation class (a runtime SecureStore
    // value, Dirty/Foreign, still wins over the kv copy).
    // Tombstoned sources are never resurrected. Crash-safe:
    // plan-first manifest above plus secure-before-delete
    // makes every interleaving converge on rerun.
    let mut scrubbed = 0usize;
    for op in &plan {
        let PlannedWrite::Secure { key: source_key, .. } = op else {
            continue;
        };
        if source_key.contains('#') {
            continue; // derived secret op, not a whole-key move
        }
        let dest_key = format!("{prefix}{source_key}");
        if old.deleted_kv.contains(&dest_key) {
            continue;
        }
        let Some(kv_text) = target.get(&dest_key).await? else {
            continue;
        };
        let secure_class = classify(
            secure.get(source_key).await?.as_deref(),
            old.secure.get(source_key),
            salt,
        );
        if matches!(secure_class, DestClass::Absent | DestClass::Owned) {
            let stitched = crate::stitch_value_text(&kv_text, secure).await?;
            secure.put(source_key, &stitched).await?;
            scrubbed += 1;
        }
        target.remove(&dest_key).await?;
    }

    // (2) Deletions: manifested keys no longer in the source plan.
    for k in old.kv.keys() {
        if plan_kv.contains_key(k) {
            continue;
        }
        let cur = target.get(k).await?;
        if classify(cur.as_deref(), old.kv.get(k), salt) != DestClass::Dirty {
            target.remove(k).await?;
        }
        // Dirty: Ruvio edited it — preserve (dropped from final manifest).
    }
    for k in old.secure.keys() {
        if plan_secure.contains_key(k) {
            continue;
        }
        let cur = secure.get(k).await?;
        if classify(cur.as_deref(), old.secure.get(k), salt) != DestClass::Dirty {
            secure.remove(k).await?;
        }
    }

    // (3) Writes in plan order (secrets precede their kv entry).
    // Tombstoned sources (Ruvio deleted the kv entry post-migration):
    // neither the kv entry nor its derived secrets are resurrected.
    let tombstoned_sources: HashSet<String> = plan
        .iter()
        .filter_map(|op| match op {
            PlannedWrite::Kv { key, .. } if old.deleted_kv.contains(key) => {
                Some(key.strip_prefix(prefix).unwrap_or(key.as_str()).to_string())
            }
            _ => None,
        })
        .collect();
    let (mut written, mut skipped, mut secret_ops) = (0usize, 0usize, 0usize);
    for op in &plan {
        let (is_secure, key, text) = match op {
            PlannedWrite::Kv { key, text } => (false, key, text),
            PlannedWrite::Secure { key, text } => (true, key, text),
        };
        if is_secure {
            secret_ops += 1;
        }
        let tombstoned = if is_secure {
            old.deleted_secure.contains(key)
                || tombstoned_sources
                    .iter()
                    .any(|src| key.starts_with(&format!("{src}#")))
                // Reclassified source (kv -> whole-key secure):
                // a kv tombstone for the source must also block
                // the secure write, or a cleared key resurrects
                // in SecureStore (Phase 5 step 1 audit finding).
                || (!key.contains('#') && old.deleted_kv.contains(&format!("{prefix}{key}")))
        } else {
            old.deleted_kv.contains(key)
        };
        if tombstoned {
            skipped += 1;
            continue;
        }
        let (cur, class) = if is_secure {
            let cur = secure.get(key).await?;
            let class = classify(cur.as_deref(), old.secure.get(key), salt);
            (cur, class)
        } else {
            let cur = target.get(key).await?;
            let class = classify(cur.as_deref(), old.kv.get(key), salt);
            (cur, class)
        };
        match class {
            DestClass::Absent => {
                if is_secure {
                    secure.put(key, text).await?;
                } else {
                    target.put(key, text).await?;
                }
                written += 1;
            }
            DestClass::Owned => {
                if cur.as_deref() == Some(text.as_str()) {
                    skipped += 1;
                } else {
                    if is_secure {
                        secure.put(key, text).await?;
                    } else {
                        target.put(key, text).await?;
                    }
                    written += 1;
                }
            }
            // Dirty (Ruvio-edited) or Foreign (never manifested):
            // preserve exactly as-is.
            DestClass::Dirty | DestClass::Foreign => skipped += 1,
        }
    }

    // (4) Final manifest entry: written/owned keys get plan hashes,
    // dirty keys keep their old hash (still detectable), foreign and
    // preserved-dirty-deleted keys are not manifested.
    let mut fin = StoreManifest::default();
    fin.prefix = prefix.to_string();
    fin.deleted_kv = old
        .deleted_kv
        .iter()
        .filter(|k| plan_kv.contains_key(*k))
        .cloned()
        .collect();
    fin.deleted_secure = old
        .deleted_secure
        .iter()
        .filter(|k| plan_secure.contains_key(*k))
        .cloned()
        .collect();
    for (k, h) in &plan_kv {
        if foreign_kv.contains(k) || old.deleted_kv.contains(k) {
            continue;
        }
        let entry_hash = if dirty_kv.contains(k) {
            old.kv.get(k).cloned().unwrap_or_else(|| h.clone())
        } else {
            h.clone()
        };
        fin.kv.insert(k.clone(), entry_hash);
    }
    for (k, h) in &plan_secure {
        if foreign_secure.contains(k) || old.deleted_secure.contains(k) {
            continue;
        }
        let entry_hash = if dirty_secure.contains(k) {
            old.secure.get(k).cloned().unwrap_or_else(|| h.clone())
        } else {
            h.clone()
        };
        fin.secure.insert(k.clone(), entry_hash);
    }
    manifest.stores.insert(store_name.to_string(), fin);
    save_manifest(target, manifest).await?;

    Ok((written, skipped, secret_ops + scrubbed))
}

async fn fail(target: &dyn KeyValueStore, err: MigrationError) -> MigrationError {
    let _ = write_migration_state(
        target,
        &MigrationState::Failed { error: err.to_string() },
    )
    .await;
    err
}

/// Migrate every `<store>.json` document in `legacy_dir` (plus an
/// optional `ruvio-kv.json`) into `target`/`secure`. Reconciliation
/// semantics (module docs): resumable, deletes source-vanished keys
/// that are still migration-owned, never overwrites/deletes
/// Ruvio-edited or Ruvio-created entries. Legacy files are read-only.
///
/// State transitions persisted in `target`:
/// `incomplete(<mapped stores>)` before the first write, updated as
/// stores complete, then `complete` — or `incomplete(<unmapped>)` if
/// unmapped stores were discovered (G3), or `failed(<error>)` on any
/// corrupt store / store error (G1: sync stays blocked until a clean
/// re-run completes).
pub async fn import_legacy_dir(
    legacy_dir: &Path,
    target: &dyn KeyValueStore,
    secure: &dyn SecureStore,
) -> Result<MigrationReport, MigrationError> {
    // Discover store documents (read-only).
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(legacy_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().map(|e| e == "json").unwrap_or(false) {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                files.push((stem.to_string(), path));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    // Classify: mapped (with destination) vs unmapped (blocks, G3).
    struct Planned {
        name: String,
        path: PathBuf,
        prefix: String,
        secure_all: bool,
    }
    let mut planned: Vec<Planned> = Vec::new();
    let mut unmapped: Vec<String> = Vec::new();
    let droppable: Vec<&str> = DROPPABLE_STORES.iter().map(|(name, _)| *name).collect();
    for (name, path) in files {
        if name == RUVIO_KV_STORE {
            planned.push(Planned { name, path, prefix: String::new(), secure_all: false });
        } else if let Some(mapping) = STORE_MAPPINGS.iter().find(|m| m.prefs_file == name) {
            let (prefix, secure_all) = match mapping.target {
                StoreTarget::Kv(p) => (p.to_string(), false),
                StoreTarget::Secure => (String::new(), true),
            };
            planned.push(Planned { name, path, prefix, secure_all });
        } else if droppable.contains(&name.as_str()) {
            // Explicitly declared droppable: skipped, does not block.
        } else {
            unmapped.push(name);
        }
    }

    let mut report = MigrationReport {
        complete: false,
        store_counts: BTreeMap::new(),
        secret_keys: 0,
        skipped_existing: 0,
        unmapped_stores: unmapped.clone(),
    };

    // Persist `incomplete` BEFORE importing anything: a crash here
    // leaves the gate blocked (G1), never half-open.
    let pending_names: Vec<String> = planned.iter().map(|p| p.name.clone()).collect();
    write_migration_state(target, &MigrationState::Incomplete { pending: pending_names })
        .await?;

    let mut manifest = load_manifest(target).await?;
    let salt = migration_salt(secure).await?;

    let mut remaining: Vec<String> = planned.iter().map(|p| p.name.clone()).collect();
    for store in &planned {
        let raw = match tokio::fs::read_to_string(&store.path).await {
            Ok(raw) => raw,
            Err(e) => return Err(fail(target, MigrationError::Io(e)).await),
        };
        let doc: BTreeMap<String, serde_json::Value> = match serde_json::from_str(&raw) {
            Ok(doc) => doc,
            Err(e) => {
                tracing::warn!(store = %store.name, error = %e, "corrupt legacy store");
                return Err(fail(
                    target,
                    MigrationError::CorruptStore {
                        store: store.name.clone(),
                        reason: e.to_string(),
                    },
                )
                .await);
            }
        };
        let plan = build_plan(&doc, &store.prefix, store.secure_all);
        match apply_store_plan(&store.name, &store.prefix, plan, target, secure, &mut manifest, &salt).await {
            Ok((written, skipped, secrets)) => {
                report.store_counts.insert(store.name.clone(), written);
                report.skipped_existing += skipped;
                report.secret_keys += secrets;
            }
            Err(e) => return Err(fail(target, e).await),
        }
        remaining.retain(|n| n != &store.name);
        write_migration_state(
            target,
            &MigrationState::Incomplete { pending: remaining.clone() },
        )
        .await?;
    }

    if unmapped.is_empty() {
        write_migration_state(target, &MigrationState::Complete).await?;
        report.complete = true;
        tracing::info!(
            stores = report.store_counts.len(),
            secret_keys = report.secret_keys,
            skipped_existing = report.skipped_existing,
            "legacy import complete"
        );
    } else {
        write_migration_state(
            target,
            &MigrationState::Incomplete { pending: unmapped },
        )
        .await?;
    }
    Ok(report)
}

/// Migrate a single Rust `JsonFileStore`-shaped file (`ruvio-kv.json`:
/// flat map of already-prefixed keys) into `target`. This is the
/// JSON-store→SQLite entry (design amendments, D7): the same code path
/// as [`import_legacy_dir`], one store, identity prefix. Secret-
/// classified keys still route to `secure` (G2), with the same
/// manifest reconciliation as directory imports.
pub async fn import_ruvio_kv_file(
    source: &Path,
    target: &dyn KeyValueStore,
    secure: &dyn SecureStore,
) -> Result<MigrationReport, MigrationError> {
    write_migration_state(
        target,
        &MigrationState::Incomplete { pending: vec![RUVIO_KV_STORE.to_string()] },
    )
    .await?;
    let raw = match tokio::fs::read_to_string(source).await {
        Ok(raw) => raw,
        Err(e) => return Err(fail(target, MigrationError::Io(e)).await),
    };
    let doc: BTreeMap<String, serde_json::Value> = match serde_json::from_str(&raw) {
        Ok(doc) => doc,
        Err(e) => {
            tracing::warn!(store = %RUVIO_KV_STORE, error = %e, "corrupt legacy store");
            return Err(fail(
                target,
                MigrationError::CorruptStore {
                    store: RUVIO_KV_STORE.to_string(),
                    reason: e.to_string(),
                },
            )
            .await);
        }
    };
    let mut manifest = load_manifest(target).await?;
    let salt = migration_salt(secure).await?;
    let plan = build_plan(&doc, "", false);
    let (written, skipped, secrets) =
        match apply_store_plan(RUVIO_KV_STORE, "", plan, target, secure, &mut manifest, &salt).await {
            Ok(v) => v,
            Err(e) => return Err(fail(target, e).await),
        };
    write_migration_state(target, &MigrationState::Complete).await?;
    tracing::info!(
        secret_keys = secrets,
        skipped_existing = skipped,
        "ruvio-kv import complete"
    );
    Ok(MigrationReport {
        complete: true,
        store_counts: BTreeMap::from([(RUVIO_KV_STORE.to_string(), written)]),
        secret_keys: secrets,
        skipped_existing: skipped,
        unmapped_stores: Vec::new(),
    })
}

// ---- Phase 5 step 1 scrub tests (classifier-change migration) ----
// These seed pre-fix-import destination state (kv plaintext +
// manifest hashes) directly, which the post-fix classifier can
// no longer produce through the public import path.
#[cfg(test)]
mod scrub_tests {
    use super::*;
    use crate::{InMemorySecureStore, MemoryStore};

    const STORE: &str = "nuvio_debrid_settings";
    const PREFIX: &str = "settings_";
    const SRC: &str = "debrid_pending_device_authorization_torbox_1";
    const PAYLOAD_V1: &str = r#"{"providerId":"torbox","deviceCode":"V1SECRET"}"#;
    const PAYLOAD_V2: &str = r#"{"providerId":"torbox","deviceCode":"V2SECRET"}"#;

    fn dest() -> String {
        format!("{PREFIX}{SRC}")
    }

    fn doc_with(payload: &str) -> BTreeMap<String, serde_json::Value> {
        BTreeMap::from([(SRC.to_string(), serde_json::Value::String(payload.to_string()))])
    }

    fn manifest_with(entry: StoreManifest) -> Manifest {
        Manifest {
            stores: BTreeMap::from([(STORE.to_string(), entry)]),
        }
    }

    /// Owned (pre-fix import: kv text matches manifested hash of
    /// the sanitized-at-the-time, i.e. raw, payload): scrub moves
    /// it to SecureStore and deletes the kv plaintext.
    #[tokio::test]
    async fn scrub_moves_owned_kv_entry_to_secure() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        let salt = migration_salt(&secure).await.unwrap();
        target.put(&dest(), PAYLOAD_V1).await.unwrap();

        let mut entry = StoreManifest {
            prefix: PREFIX.to_string(),
            ..Default::default()
        };
        entry.kv.insert(dest(), hash_text(&salt, PAYLOAD_V1));
        let mut manifest = manifest_with(entry);

        let plan = build_plan(&doc_with(PAYLOAD_V1), PREFIX, false);
        let (_, _, secret_ops) = apply_store_plan(
            STORE,
            PREFIX,
            plan,
            &target,
            &secure,
            &mut manifest,
            &salt,
        )
        .await
        .unwrap();

        assert!(secret_ops >= 1, "scrub counts as a secret op");
        assert_eq!(
            secure.get(SRC).await.unwrap().as_deref(),
            Some(PAYLOAD_V1)
        );
        assert!(target.get(&dest()).await.unwrap().is_none());
    }

    /// Dirty (runtime-edited kv plaintext differs from the
    /// manifested hash): the runtime value is what moves to
    /// SecureStore (source plan must not overwrite it), and the
    /// kv plaintext is still deleted.
    #[tokio::test]
    async fn scrub_moves_dirty_kv_value_to_secure() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        let salt = migration_salt(&secure).await.unwrap();
        target.put(&dest(), PAYLOAD_V2).await.unwrap();

        let mut entry = StoreManifest {
            prefix: PREFIX.to_string(),
            ..Default::default()
        };
        entry.kv.insert(dest(), hash_text(&salt, PAYLOAD_V1));
        let mut manifest = manifest_with(entry);

        let plan = build_plan(&doc_with(PAYLOAD_V1), PREFIX, false);
        apply_store_plan(STORE, PREFIX, plan, &target, &secure, &mut manifest, &salt)
            .await
            .unwrap();

        assert_eq!(
            secure.get(SRC).await.unwrap().as_deref(),
            Some(PAYLOAD_V2),
            "runtime (dirty) value wins the move"
        );
        assert!(target.get(&dest()).await.unwrap().is_none());
    }

    /// Tombstoned source (Ruvio deleted the kv entry after
    /// migration): neither scrub nor the secure write may
    /// resurrect it.
    #[tokio::test]
    async fn scrub_does_not_resurrect_tombstoned_source() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        let salt = migration_salt(&secure).await.unwrap();

        let mut entry = StoreManifest {
            prefix: PREFIX.to_string(),
            ..Default::default()
        };
        entry.deleted_kv.insert(dest());
        let mut manifest = manifest_with(entry);

        let plan = build_plan(&doc_with(PAYLOAD_V1), PREFIX, false);
        apply_store_plan(STORE, PREFIX, plan, &target, &secure, &mut manifest, &salt)
            .await
            .unwrap();

        assert!(secure.get(SRC).await.unwrap().is_none());
        assert!(target.get(&dest()).await.unwrap().is_none());
    }

    /// Startup scrub (step 2): a pre-fix install's manifested kv
    /// plaintext is moved secure-first at open — no importer rerun
    /// involved — and the v1 marker makes the pass one-time.
    #[tokio::test]
    async fn startup_scrub_moves_manifested_plaintext_once() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        let salt = migration_salt(&secure).await.unwrap();
        target.put(&dest(), PAYLOAD_V1).await.unwrap();

        let mut entry = StoreManifest {
            prefix: PREFIX.to_string(),
            ..Default::default()
        };
        entry.kv.insert(dest(), hash_text(&salt, PAYLOAD_V1));
        save_manifest(&target, &manifest_with(entry)).await.unwrap();

        let report = run_one_time_secret_kv_scrub(&target, &secure)
            .await
            .unwrap();
        assert!(!report.already_ran);
        assert_eq!(report.scrubbed_keys, 1);
        assert_eq!(secure.get(SRC).await.unwrap().as_deref(), Some(PAYLOAD_V1));
        assert!(target.get(&dest()).await.unwrap().is_none());
        assert_eq!(
            target.get(SECRET_KV_SCRUB_V1_KEY).await.unwrap().as_deref(),
            Some("complete")
        );

        let report2 = run_one_time_secret_kv_scrub(&target, &secure)
            .await
            .unwrap();
        assert!(report2.already_ran);
        assert_eq!(report2.scrubbed_keys, 0);
        assert_eq!(secure.get(SRC).await.unwrap().as_deref(), Some(PAYLOAD_V1));
    }

    /// Startup scrub: an unmanifested (foreign-shaped) pending
    /// payload is still scrubbed, and an existing SecureStore value
    /// wins over the stray kv copy (which is deleted).
    #[tokio::test]
    async fn startup_scrub_foreign_pending_secure_value_wins() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        target.put(&dest(), PAYLOAD_V2).await.unwrap();
        secure.put(SRC, PAYLOAD_V1).await.unwrap();

        let report = run_one_time_secret_kv_scrub(&target, &secure)
            .await
            .unwrap();
        assert_eq!(report.scrubbed_keys, 1);
        assert_eq!(
            secure.get(SRC).await.unwrap().as_deref(),
            Some(PAYLOAD_V1),
            "existing secure value must win"
        );
        assert!(target.get(&dest()).await.unwrap().is_none());
    }

    /// Startup scrub: a tombstoned pending key's stray kv plaintext
    /// is deleted without resurrecting the secret in SecureStore.
    #[tokio::test]
    async fn startup_scrub_tombstone_deletes_without_resurrecting() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        target.put(&dest(), PAYLOAD_V1).await.unwrap();

        let mut entry = StoreManifest {
            prefix: PREFIX.to_string(),
            ..Default::default()
        };
        entry.deleted_kv.insert(dest());
        save_manifest(&target, &manifest_with(entry)).await.unwrap();

        let report = run_one_time_secret_kv_scrub(&target, &secure)
            .await
            .unwrap();
        assert_eq!(report.scrubbed_keys, 1);
        assert!(secure.get(SRC).await.unwrap().is_none());
        assert!(target.get(&dest()).await.unwrap().is_none());
    }

    const BLOB: &str = r#"{"enabled":true,"provider_api_keys":{"torbox":"TB-BLOB-KEY","premiumize":"PM-BLOB-KEY","realdebrid":"RD-BLOB-KEY"},"preferred_resolver_provider_id":"torbox"}"#;

    /// V2 blob scrub (step-2 acceptance check): an install that
    /// already ran v1 (v1 marker present) still holds the deleted
    /// whole-snapshot blob with plaintext API keys. The v2 pass
    /// moves the keys to the SecureStore under profile-1 names,
    /// deletes the blob, and sets its own marker.
    #[tokio::test]
    async fn blob_scrub_moves_keys_even_when_v1_marker_preset() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        target.put(SECRET_KV_SCRUB_V1_KEY, "complete").await.unwrap();
        target.put("debrid_settings", BLOB).await.unwrap();

        let report = run_one_time_secret_kv_scrub_v2(&target, &secure)
            .await
            .unwrap();
        assert!(!report.already_ran);
        assert_eq!(report.scrubbed_keys, 1);
        assert_eq!(
            secure.get("debrid_torbox_api_key_1").await.unwrap().as_deref(),
            Some("TB-BLOB-KEY")
        );
        assert_eq!(
            secure.get("debrid_premiumize_api_key_1").await.unwrap().as_deref(),
            Some("PM-BLOB-KEY")
        );
        assert_eq!(
            secure.get("debrid_real_debrid_api_key_1").await.unwrap().as_deref(),
            Some("RD-BLOB-KEY")
        );
        assert!(
            target.get("debrid_settings").await.unwrap().is_none(),
            "blob plaintext must be gone"
        );
        assert_eq!(
            target.get(SECRET_KV_SCRUB_V2_KEY).await.unwrap().as_deref(),
            Some("complete")
        );

        let report2 = run_one_time_secret_kv_scrub_v2(&target, &secure)
            .await
            .unwrap();
        assert!(report2.already_ran);
        assert_eq!(report2.scrubbed_keys, 0);
    }

    /// V2 blob scrub: an existing SecureStore value wins over the
    /// blob copy; the blob is still deleted.
    #[tokio::test]
    async fn blob_scrub_existing_secure_key_wins() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        target.put("debrid_settings", BLOB).await.unwrap();
        secure
            .put("debrid_torbox_api_key_1", "EXISTING-TB")
            .await
            .unwrap();

        let report = run_one_time_secret_kv_scrub_v2(&target, &secure)
            .await
            .unwrap();
        assert_eq!(report.scrubbed_keys, 1);
        assert_eq!(
            secure.get("debrid_torbox_api_key_1").await.unwrap().as_deref(),
            Some("EXISTING-TB")
        );
        assert_eq!(
            secure.get("debrid_premiumize_api_key_1").await.unwrap().as_deref(),
            Some("PM-BLOB-KEY")
        );
        assert!(target.get("debrid_settings").await.unwrap().is_none());
    }

    /// V2 blob scrub: the importer-prefixed blob shape
    /// (`settings_debrid_settings`) is scrubbed too.
    #[tokio::test]
    async fn blob_scrub_importer_prefixed_shape() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        target.put("settings_debrid_settings", BLOB).await.unwrap();

        let report = run_one_time_secret_kv_scrub_v2(&target, &secure)
            .await
            .unwrap();
        assert_eq!(report.scrubbed_keys, 1);
        assert_eq!(
            secure.get("debrid_torbox_api_key_1").await.unwrap().as_deref(),
            Some("TB-BLOB-KEY")
        );
        assert!(target.get("settings_debrid_settings").await.unwrap().is_none());
    }

    /// V2 blob scrub: a malformed blob is deleted without
    /// extracting anything (unrecoverable, but plaintext must not
    /// be stranded), and the marker still lands.
    #[tokio::test]
    async fn blob_scrub_malformed_blob_deleted() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        target.put("debrid_settings", "not json at all").await.unwrap();

        let report = run_one_time_secret_kv_scrub_v2(&target, &secure)
            .await
            .unwrap();
        assert_eq!(report.scrubbed_keys, 1);
        assert!(secure.get("debrid_torbox_api_key_1").await.unwrap().is_none());
        assert!(target.get("debrid_settings").await.unwrap().is_none());
        assert_eq!(
            target.get(SECRET_KV_SCRUB_V2_KEY).await.unwrap().as_deref(),
            Some("complete")
        );
    }

    /// V2 blob scrub: a tombstoned blob key is deleted without
    /// extracting keys into the SecureStore.
    #[tokio::test]
    async fn blob_scrub_tombstone_deletes_without_extracting() {
        let target = MemoryStore::new();
        let secure = InMemorySecureStore::default();
        target.put("debrid_settings", BLOB).await.unwrap();

        let mut entry = StoreManifest {
            prefix: String::new(),
            ..Default::default()
        };
        entry.deleted_kv.insert("debrid_settings".to_string());
        save_manifest(&target, &manifest_with(entry)).await.unwrap();

        let report = run_one_time_secret_kv_scrub_v2(&target, &secure)
            .await
            .unwrap();
        assert_eq!(report.scrubbed_keys, 1);
        assert!(secure.get("debrid_torbox_api_key_1").await.unwrap().is_none());
        assert!(target.get("debrid_settings").await.unwrap().is_none());
    }
}
