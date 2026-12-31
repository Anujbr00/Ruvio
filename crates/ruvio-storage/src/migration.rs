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
//! 17 unmapped Kotlin stores from the inventory
//! (`docs/phase2-design.md`) are listed in [`UNMAPPED_STORES`]; an
//! unmapped store file in the legacy dir keeps the state `incomplete`
//! and is named in the state and the report. No store is declared
//! droppable in Phase 2 — caches (`nuvio_binge_group_cache`,
//! `nuvio_stream_link_cache`, `nuvio_avatar_cache`) remain blocking
//! until mapped or explicitly declared droppable with justification.
//!
//! Secrets (G2): keys classified as token/credential/password/PIN
//! material — and every key of the secure-mapped stores — go to the
//! [`SecureStore`] only, never to the kv store. Classification is also
//! applied **inside values**: JSON documents are walked recursively
//! (secret-classified object fields extracted to the SecureStore under
//! `<key>#<path>` derived keys, dropped from the kv copy), and string
//! leaves are scanned for URL-embedded secrets (userinfo and
//! secret-named query parameters stripped from the kv copy, extracted
//! values routed the same way). Secrets are written before the kv
//! entry they were extracted from, so an interruption can never leave
//! a secret solely in kv.
//!
//! Execution model: import writes directly into the destination store
//! (resumable, skip-if-identical) instead of the §3.3 temp-DB-then-rename
//! sketch. Justification: destinations are trait objects — including
//! the live JSON backend (D7) — where rename semantics do not exist;
//! the G1 gate already guarantees partial state never syncs; and
//! resumability avoids re-reading the whole legacy corpus after an
//! interruption. Changed source values overwrite on rerun
//! (overwrite-if-different); identical values are skipped.
//!
//! Source format (Phase 2 core): one JSON document per legacy store,
//! `<prefs_name>.json` containing a flat `{key: value}` object (string
//! values verbatim; non-string JSON values stored as their JSON text),
//! plus the Rust `JsonFileStore` shape `ruvio-kv.json` (already-prefixed
//! flat map, identity keys). Android SharedPreferences XML extraction
//! happens at shell time, feeding this same importer. Legacy files are
//! only ever read — never written.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{KeyValueStore, SecureStore, StoreError, StoreResult};

/// Reserved kv key holding the JSON-encoded [`MigrationState`].
pub const MIGRATION_STATE_KEY: &str = "__migration_state__";

/// Store name for the Rust JsonFileStore-shaped source file.
pub const RUVIO_KV_STORE: &str = "ruvio-kv";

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

/// Does `dir` look like an unimported legacy source (any `.json` store
/// document or `.xml` SharedPreferences file)? Read-only; false for a
/// missing/empty dir.
pub fn legacy_data_present(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.path().is_file()
            && matches!(
                e.path().extension().and_then(|x| x.to_str()),
                Some("json") | Some("xml")
            )
    })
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
/// in a legacy dir blocks migration completeness (G3). The 17th,
/// `SubtitleFontStorage`, keeps no prefs file and so cannot appear in
/// discovery; it still blocks any future "all stores mapped" claim.
pub const UNMAPPED_STORES: &[&str] = &[
    "nuvio_avatar_cache",
    "nuvio_binge_group_cache",
    "nuvio_card_depth_style",
    "nuvio_cw_enrichment",
    "nuvio_continue_watching_preferences",
    "nuvio_custom_poster_url",
    "nuvio_discover_selection",
    "nuvio_episode_release_notifications",
    "episode_shuffle",
    "nuvio_member_access",
    "nuvio_poster_card_style",
    "nuvio_resume_prompt",
    "nuvio_search_history",
    "nuvio_season_view_mode",
    "nuvio_stream_link_cache",
    "nuvio_sync_client_identity",
    "SubtitleFontStorage",
];

/// Stores explicitly declared droppable (prefs file, justification).
/// Empty in Phase 2: declaring a store droppable requires recorded
/// per-store justification that it holds no user data (G3); cache
/// candidates stay unmapped-blocking until that evidence exists.
pub const DROPPABLE_STORES: &[(&str, &str)] = &[];

/// Classify a key as secret material (G2): segment match (split on
/// non-alphanumerics and camelCase humps) against
/// token/password/passwd/pin/secret/credential/apikey/auth, or an
/// `api_key`/`api-key` substring. Segment matching avoids false
/// positives like `author` or `shipping`.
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
        )
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// True only when the persisted state was written `complete`.
    pub complete: bool,
    /// Keys written per store (kv + secure), by store name.
    pub store_counts: BTreeMap<String, usize>,
    /// Secret-classified keys routed to the SecureStore.
    pub secret_keys: usize,
    /// Keys already present (idempotent re-run skips).
    pub skipped_existing: usize,
    /// Discovered stores with no mapping (block completeness, G3).
    pub unmapped_stores: Vec<String>,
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
fn redact_url(url: &str, path: &str) -> (String, Vec<(String, String)>) {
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
    let authority = match authority.rfind('@') {
        Some(at) => {
            found.push((url_suffix(path, "userinfo"), authority[..at].to_string()));
            &authority[at + 1..]
        }
        None => authority,
    };
    let mut cleaned_tail = tail.to_string();
    if let Some(q) = tail.find('?') {
        let (p, query) = tail.split_at(q + 1);
        let mut kept: Vec<&str> = Vec::new();
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let name = pair.split('=').next().unwrap_or("");
            let lname = name.to_lowercase();
            if SECRET_URL_PARAMS.contains(&lname.as_str()) {
                let val = pair.split_once('=').map(|(_, v)| v).unwrap_or("");
                found.push((url_suffix(path, &lname), val.to_string()));
            } else {
                kept.push(pair);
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
fn redact_url_secrets(s: &str, path: &str) -> (String, Vec<(String, String)>) {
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
    let (cleaned, found) = redact_url(&s[start..end], path);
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
    found: &mut Vec<(String, String)>,
) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let child = join_path(&path, k);
                if is_secret_key(k) {
                    found.push((child, value_to_text(v)));
                } else {
                    out.insert(k.clone(), sanitize_json(v, child, found));
                }
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| sanitize_json(v, join_path(&path, &i.to_string()), found))
                .collect(),
        ),
        serde_json::Value::String(s) => {
            let (cleaned, url_found) = redact_url_secrets(s, &path);
            found.extend(url_found);
            serde_json::Value::String(cleaned)
        }
        other => other.clone(),
    }
}

/// Split a stored text value into (kv-safe text, extracted secrets as
/// (path-suffix, secret_text)). Values containing no secrets come back
/// byte-identical (verbatim fidelity for the common case).
fn sanitize_value_text(text: &str) -> (String, Vec<(String, String)>) {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        match &v {
            serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                let mut found = Vec::new();
                let cleaned = sanitize_json(&v, String::new(), &mut found);
                if found.is_empty() {
                    (text.to_string(), found)
                } else {
                    (cleaned.to_string(), found)
                }
            }
            serde_json::Value::String(inner) => {
                let (cleaned, found) = redact_url_secrets(inner, "");
                if found.is_empty() {
                    (text.to_string(), found)
                } else {
                    (serde_json::Value::String(cleaned).to_string(), found)
                }
            }
            _ => (text.to_string(), Vec::new()),
        }
    } else {
        redact_url_secrets(text, "")
    }
}

enum PutOutcome {
    Written,
    Unchanged,
}

async fn kv_put_if_changed(
    target: &dyn KeyValueStore,
    key: &str,
    text: &str,
) -> Result<PutOutcome, MigrationError> {
    match target.get(key).await? {
        Some(cur) if cur == text => Ok(PutOutcome::Unchanged),
        _ => {
            target.put(key, text).await?;
            Ok(PutOutcome::Written)
        }
    }
}

async fn secure_put_if_changed(
    secure: &dyn SecureStore,
    key: &str,
    text: &str,
) -> Result<PutOutcome, MigrationError> {
    match secure.get(key).await? {
        Some(cur) if cur == text => Ok(PutOutcome::Unchanged),
        _ => {
            secure.put(key, text).await?;
            Ok(PutOutcome::Written)
        }
    }
}

/// Import one parsed store document. Returns
/// (destination_writes, unchanged_skips, secret_keys). Writes are
/// overwrite-if-different (changed source values win on rerun);
/// identical values are skipped. Extracted nested/URL secrets are
/// written to the SecureStore before their kv entry.
async fn import_store_doc(
    doc: &BTreeMap<String, serde_json::Value>,
    prefix: &str,
    secure_all: bool,
    target: &dyn KeyValueStore,
    secure: &dyn SecureStore,
) -> Result<(usize, usize, usize), MigrationError> {
    let (mut imported, mut skipped, mut secrets) = (0usize, 0usize, 0usize);
    for (key, value) in doc {
        let text = value_to_text(value);
        if secure_all || is_secret_key(key) {
            secrets += 1;
            match secure_put_if_changed(secure, key, &text).await? {
                PutOutcome::Written => imported += 1,
                PutOutcome::Unchanged => skipped += 1,
            }
        } else {
            let (kv_text, found) = sanitize_value_text(&text);
            for (suffix, secret_text) in &found {
                secrets += 1;
                let derived = format!("{key}#{suffix}");
                match secure_put_if_changed(secure, &derived, secret_text).await? {
                    PutOutcome::Written => imported += 1,
                    PutOutcome::Unchanged => skipped += 1,
                }
            }
            let rust_key = format!("{prefix}{key}");
            match kv_put_if_changed(target, &rust_key, &kv_text).await? {
                PutOutcome::Written => imported += 1,
                PutOutcome::Unchanged => skipped += 1,
            }
        }
    }
    Ok((imported, skipped, secrets))
}

async fn fail(
    target: &dyn KeyValueStore,
    err: MigrationError,
) -> MigrationError {
    let _ = write_migration_state(
        target,
        &MigrationState::Failed { error: err.to_string() },
    )
    .await;
    err
}

/// Migrate every `<store>.json` document in `legacy_dir` (plus an
/// optional `ruvio-kv.json`) into `target`/`secure`. Idempotent:
/// existing keys are skipped, so re-running after an interruption
/// resumes where the previous run stopped. Legacy files are read-only.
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

    let mut remaining: Vec<String> = planned.iter().map(|p| p.name.clone()).collect();
    for store in &planned {
        let raw = match tokio::fs::read_to_string(&store.path).await {
            Ok(raw) => raw,
            Err(e) => return Err(fail(target, MigrationError::Io(e)).await),
        };
        let doc: BTreeMap<String, serde_json::Value> =
            match serde_json::from_str(&raw) {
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
                    .await)
                }
            };
        match import_store_doc(&doc, &store.prefix, store.secure_all, target, secure).await {
            Ok((imported, skipped, secrets)) => {
                report.store_counts.insert(store.name.clone(), imported);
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
/// classified keys still route to `secure` (G2).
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
            return Err(fail(
                target,
                MigrationError::CorruptStore {
                    store: RUVIO_KV_STORE.to_string(),
                    reason: e.to_string(),
                },
            )
            .await)
        }
    };
    let (imported, skipped, secrets) =
        match import_store_doc(&doc, "", false, target, secure).await {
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
        store_counts: BTreeMap::from([(RUVIO_KV_STORE.to_string(), imported)]),
        secret_keys: secrets,
        skipped_existing: skipped,
        unmapped_stores: Vec::new(),
    })
}
