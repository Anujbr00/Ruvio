//! Nubio Supabase sync (unchanged backend RPCs).
//!
//! Ports:
//! - `core/sync/*` (SyncManager, ProfileSettingsSync, ProviderCredentialSync,
//!   MediaServerSync, SyncClientIdentity)
//! - `features/library/sync/SupabaseLibrarySyncAdapter.kt`
//! - `features/watching/sync/Supabase{Library,Watched,Progress}SyncAdapter.kt`
//! - `features/addons/AddonSync.kt`
//! - `features/collection/CollectionSyncService.kt`
//! - `features/calendar/CalendarSync.kt`
//! - `features/home/HomeCatalogSettingsSyncService.kt`
//!
//! RPC catalog (all verified against the Kotlin sources):
//! library: `sync_pull_library`, `sync_get_library_delta_cursor`,
//!   `sync_pull_library_delta`, `sync_push_library_items`,
//!   `sync_delete_library_items`
//! watched: `sync_get_watched_items_delta_cursor`, `sync_pull_watched_items_delta`,
//!   `sync_pull_watched_items`, `sync_push_watched_items`, `sync_delete_watched_items`
//! progress: `sync_get_watch_progress_delta_cursor`, `sync_pull_watch_progress_delta`,
//!   `sync_pull_watch_progress`, `sync_push_watch_progress`, `sync_delete_watch_progress`
//! addons: `sync_push_addons` (+ `from("addons").select` pull)
//! collections: `sync_pull_collections`, `sync_push_collections`
//! calendar: `sync_pull_calendar_series`, `sync_push_calendar_series`
//! media servers: `sync_pull_media_servers`, push via same RPC family
//! provider credentials: `sync_pull_provider_credentials`, push RPC
//! home catalog settings: `sync_pull_home_catalog_settings`, `sync_push_home_catalog_settings`
//!
//! Phase 6b enablement: library / watched / progress are enabled
//! with exact Kotlin adapter wire shapes (see the per-method audit
//! notes, now parity-tested in `tests/domains_wire.rs`). Still
//! disabled by design: provider credentials (Q4: credentials are
//! never synced), media servers (token-bearing DTO vs the same
//! policy), collections push + calendar push (no Rust exporter /
//! DTO parity yet; their pulls are enabled as raw values).

pub mod decode;
pub mod engine;

use anyhow::Result;
use serde_json::{json, Value};

use std::sync::Arc;

use ruvio_addons::sync::{push_params, AddonRow};
use ruvio_addons::AddonSyncTransport;
use ruvio_models::*;
use ruvio_storage::KeyValueStore;
use ruvio_supabase::SupabaseClient;

pub use engine::{SyncOrchestrator, SyncReport};

/// Typed sync errors. Returned (wrapped in `anyhow::Error`) by every
/// push entry point when the migration gate refuses.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("sync blocked by migration gate: {0}")]
    MigrationBlocked(String),
    #[error("sync refused: payload contains a secret marker (unresolved secret reference)")]
    SecretMarkerLeak,
    #[error("sync push disabled pending payload parity with Kotlin: {0}")]
    PushDisabled(&'static str),
    #[error("sync pull/merge disabled pending payload parity with Kotlin: {0}")]
    SyncDisabled(&'static str),
}

#[derive(Clone)]
pub struct SupabaseSyncClient {
    supabase: SupabaseClient,
    /// SyncClientIdentity (persisted UUID) sent as `p_origin_client_id` on
    /// pushes so other devices can echo-suppress our own deltas.
    origin_client_id: String,
    /// G1 migration gate store: when set, every push/delete first
    /// checks the persisted migration state in this store and refuses
    /// (before any network call) unless it is `complete` (or no
    /// migration was ever started). `None` = ungated (legacy callers).
    migration_store: Option<Arc<dyn KeyValueStore>>,
    /// Whether unimported legacy data exists (see
    /// `ruvio_storage::assert_sync_allowed`): with no migration marker
    /// in the gate store, pushes block while this is true.
    legacy_data_present: bool,
}

/// One delta-sync page (rows + next cursor), matching the Kotlin adapters'
/// `SyncDeltaPage` shapes.
#[derive(Debug, Clone, PartialEq)]
pub struct DeltaPage<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<i64>,
    pub has_more: bool,
}

/// Mirror of the watched repository's load predicate: empty is
/// readable (loads as empty), oversized (> 4 Mi chars) or
/// undecodable is not.
fn watched_payload_readable(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if !ruvio_library::should_restore_watched_payload(trimmed.chars().count()) {
        return false;
    }
    serde_json::from_str::<StoredWatchedPayload>(trimmed).is_ok()
}

/// Mirror of the progress repository's codec decode: empty is
/// readable; anything that does not decode as a stored progress
/// payload is not. (No oversized guard in the progress codec.)
fn progress_payload_readable(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    serde_json::from_str::<StoredWatchProgressPayload>(trimmed).is_ok()
}

/// Mirror of the library repository's codec decode: blank is
/// readable (loads as an empty payload); anything that does not
/// decode as a stored library payload is not. (No oversized
/// guard in the library codec — corrupt JSON is the only
/// unreadable shape, same as the repository's load rule.)
fn library_payload_readable(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    serde_json::from_str::<StoredLibraryPayload>(trimmed).is_ok()
}

impl SupabaseSyncClient {
    pub fn new(supabase: SupabaseClient) -> Self {
        Self { supabase, origin_client_id: String::new(), migration_store: None, legacy_data_present: false }
    }

    pub fn with_origin_client_id(supabase: SupabaseClient, origin_client_id: String) -> Self {
        Self { supabase, origin_client_id, migration_store: None, legacy_data_present: false }
    }

    /// Attach the G1 migration-gate store (see field docs).
    pub fn with_migration_store(
        mut self,
        store: Arc<dyn KeyValueStore>,
    ) -> Self {
        self.migration_store = Some(store);
        self
    }

    /// Record whether legacy data exists on this device that has not
    /// been imported yet (shells: `ruvio_storage::legacy_data_present`
    /// over the legacy dir). Blocks pushes while the gate store has
    /// no migration marker.
    pub fn with_legacy_data_present(mut self, present: bool) -> Self {
        self.legacy_data_present = present;
        self
    }

    /// G1: refuse pushes/deletes while a migration is incomplete or
    /// failed. Runs before any network call; the state is read from
    /// the persisted store on every call, so a block left by a
    /// previous app run still applies after a restart.
    async fn gate(&self) -> Result<()> {
        if let Some(store) = &self.migration_store {
            ruvio_storage::assert_sync_allowed(
                store.as_ref(),
                // iOS: UserDefaults legacy data cannot be detected from
                // core (no files to scan; needs the FFI bridge), so iOS
                // sync is blocked until a migration completes (__migration_state__ = complete).
                self.legacy_data_present || cfg!(target_os = "ios"),
            )
            .await
            .map_err(|e| {
                anyhow::Error::new(SyncError::MigrationBlocked(e.to_string()))
            })?;
        }
        Ok(())
    }

    /// Part A hardening: refuse watched/progress pushes/deletes
    /// while the profile's persisted watched or progress payload
    /// is unreadable (oversized/corrupt), inspecting the store
    /// directly — no repository needs to have loaded the payload,
    /// so the block holds after a restart before any repository
    /// runs. The predicates mirror the repositories' load rules
    /// (`WatchedRepository` load incl. the 4 Mi-char guard;
    /// `WatchProgressRepository` codec decode) using the same key
    /// definitions. Absent/empty payloads are readable (the
    /// repositories treat them as empty). Runs after [`Self::gate`]
    /// and before any network call; nothing is sent on refusal.
    /// Scoped to the watched/progress entry points: other domains'
    /// payloads are unaffected by watched/progress corruption.
    async fn assert_payloads_readable(&self, profile_id: i64) -> Result<()> {
        let Some(store) = &self.migration_store else {
            return Ok(());
        };
        let watched_key = ruvio_library::watched_payload_key(profile_id);
        if let Some(text) = store.get(&watched_key).await.map_err(|e| {
            anyhow::Error::new(SyncError::MigrationBlocked(e.to_string()))
        })? {
            if !watched_payload_readable(&text) {
                return Err(anyhow::Error::new(SyncError::MigrationBlocked(
                    format!(
                        "sync blocked: watched payload unreadable for profile {profile_id}"
                    ),
                )));
            }
        }
        let progress_key = ruvio_library::watch_progress_payload_key(profile_id);
        if let Some(text) = store.get(&progress_key).await.map_err(|e| {
            anyhow::Error::new(SyncError::MigrationBlocked(e.to_string()))
        })? {
            if !progress_payload_readable(&text) {
                return Err(anyhow::Error::new(SyncError::MigrationBlocked(
                    format!(
                        "sync blocked: progress payload unreadable for profile {profile_id}"
                    ),
                )));
            }
        }
        Ok(())
    }

    /// Step-5 extension of the Part A rule to the library domain:
    /// refuse library pushes/deletes while the profile's persisted
    /// library payload is unreadable (corrupt), inspecting the
    /// store directly — no repository needs to have loaded the
    /// payload, so the block holds after a restart before any
    /// repository runs. The predicate mirrors the library
    /// repository's load rule using the same key definition.
    /// Absent/blank payloads are readable (the repository treats
    /// them as empty). Runs after [`Self::gate`] and before any
    /// network call; nothing is sent on refusal. Scoped to the
    /// library entry points only: library corruption does not
    /// block watched/progress pushes.
    async fn assert_library_payload_readable(&self, profile_id: i64) -> Result<()> {
        let Some(store) = &self.migration_store else {
            return Ok(());
        };
        let library_key = ruvio_library::library_payload_key(profile_id);
        if let Some(text) = store.get(&library_key).await.map_err(|e| {
            anyhow::Error::new(SyncError::MigrationBlocked(e.to_string()))
        })? {
            if !library_payload_readable(&text) {
                return Err(anyhow::Error::new(SyncError::MigrationBlocked(
                    format!(
                        "sync blocked: library payload unreadable for profile {profile_id}"
                    ),
                )));
            }
        }
        Ok(())
    }

    /// Defense in depth (storage hardening round 3): refuse to send
    /// any payload containing secret-extraction markers. A marker in
    /// an outgoing payload means a secret failed to stitch (missing
    /// from the SecureStore) or a caller bypassed the rehydrating
    /// store — either way NOTHING is sent (checked before the RPC).
    /// Phase 4 pre-step audit (2027-01-01): disabled push/delete
    /// entry points refuse with this typed error — after the
    /// migration gate and payload-readability asserts (so those
    /// refusals keep precedence and stay tested), before any RPC —
    /// because its payload shape differs from the Kotlin adapter or
    /// has no executed-Kotlin parity test. Re-enable per domain only
    /// when its Kotlin-shaped payload is implemented and parity
    /// tested (see docs/phase4-design.md §3.9 audit table).
    fn disabled<T>(&self, domain: &'static str) -> Result<T> {
        Err(anyhow::Error::new(SyncError::PushDisabled(domain)))
    }

    /// Pull counterpart of [`Self::disabled`]: every pull/cursor
    /// entry point (and the engine's pull+merge+write path) is
    /// disabled the same way — the decoded row shapes have no
    /// executed-Kotlin parity yet, so merged writes cannot be
    /// trusted. See docs/release-blockers.md RB-3 (sync phase).
    pub(crate) fn disabled_pull<T>(&self, domain: &'static str) -> Result<T> {
        Err(anyhow::Error::new(SyncError::SyncDisabled(domain)))
    }

    async fn rpc_checked(&self, name: &str, params: Value) -> Result<Value> {
        let text = params.to_string();
        if text.contains(ruvio_storage::SECRET_MARKER_PREFIX)
            || text.contains(ruvio_storage::SECRET_REF_KEY)
        {
            return Err(anyhow::Error::new(SyncError::SecretMarkerLeak));
        }
        self.supabase.rpc(name, params).await
    }

    fn with_origin(&self, mut params: Value) -> Value {
        if !self.origin_client_id.is_empty() {
            if let Value::Object(ref mut map) = params {
                map.entry("p_origin_client_id".to_string())
                    .or_insert(Value::String(self.origin_client_id.clone()));
            }
        }
        params
    }

    pub fn supabase(&self) -> &SupabaseClient {
        &self.supabase
    }

    // ---------- Library ----------

    pub async fn pull_library(&self, profile_id: i64, limit: i64, offset: i64) -> Result<Vec<LibraryItem>> {
        let value = self
            .supabase
            .rpc("sync_pull_library", json!({ "p_profile_id": profile_id, "p_limit": limit, "p_offset": offset }))
            .await?;
        Ok(decode::decode_library_rows(&value))
    }

    pub async fn library_delta_cursor(&self, profile_id: i64) -> Result<i64> {
        let value = self.supabase.rpc("sync_get_library_delta_cursor", json!({ "p_profile_id": profile_id })).await?;
        Ok(decode::decode_cursor(&value))
    }

    pub async fn pull_library_delta(&self, profile_id: i64, since_event_id: i64, limit: i64) -> Result<Vec<LibraryDeltaEvent>> {
        let value = self
            .supabase
            .rpc(
                "sync_pull_library_delta",
                json!({ "p_profile_id": profile_id, "p_since_event_id": since_event_id, "p_limit": limit }),
            )
            .await?;
        Ok(decode::decode_library_delta_events(&value))
    }

    pub async fn push_library_items(&self, profile_id: i64, items: &[LibraryItem]) -> Result<()> {
        self.gate().await?;
        self.assert_library_payload_readable(profile_id).await?;
        // Kotlin: LibraryItem.toSyncItem() snake_case mapping
        // (SupabaseLibrarySyncAdapter.kt:73-82,99-119), sent in
        // libraryMutationBatchSize (500) chunks. Phase 6b.
        for batch in items.chunks(LIBRARY_MUTATION_BATCH_SIZE) {
            let payload: Vec<Value> = batch.iter().map(library_sync_item_value).collect();
            self.rpc_checked(
                "sync_push_library_items",
                self.with_origin(json!({ "p_profile_id": profile_id, "p_items": payload })),
            )
            .await?;
        }
        Ok(())
    }

    pub async fn delete_library_items(&self, profile_id: i64, keys: &[LibrarySyncKey]) -> Result<()> {
        self.gate().await?;
        self.assert_library_payload_readable(profile_id).await?;
        // Kotlin p_keys are {content_id, content_type} objects
        // (LibrarySyncAdapter.kt:8-11, SupabaseLibrarySyncAdapter.kt:86-97),
        // batched like pushes. Phase 6b.
        for batch in keys.chunks(LIBRARY_MUTATION_BATCH_SIZE) {
            let payload: Vec<Value> = batch
                .iter()
                .map(|k| json!({ "content_id": k.content_id, "content_type": k.content_type }))
                .collect();
            self.rpc_checked(
                "sync_delete_library_items",
                self.with_origin(json!({ "p_profile_id": profile_id, "p_keys": payload })),
            )
            .await?;
        }
        Ok(())
    }

    // ---------- Watched ----------

    pub async fn watched_delta_cursor(&self, profile_id: i64) -> Result<i64> {
        let value = self.supabase.rpc("sync_get_watched_items_delta_cursor", json!({ "p_profile_id": profile_id })).await?;
        Ok(decode::decode_cursor(&value))
    }

    pub async fn pull_watched_delta(&self, profile_id: i64, since_event_id: i64, limit: i64) -> Result<Vec<WatchedDeltaEvent>> {
        let value = self
            .supabase
            .rpc(
                "sync_pull_watched_items_delta",
                json!({ "p_profile_id": profile_id, "p_since_event_id": since_event_id, "p_limit": limit }),
            )
            .await?;
        Ok(decode::decode_watched_delta_events(&value))
    }

    pub async fn pull_watched(&self, profile_id: i64, page: i64, page_size: i64) -> Result<Vec<WatchedItem>> {
        let value = self
            .supabase
            .rpc("sync_pull_watched_items", json!({ "p_profile_id": profile_id, "p_page": page, "p_page_size": page_size }))
            .await?;
        Ok(decode::decode_watched_rows(&value))
    }

    pub async fn push_watched(&self, profile_id: i64, items: &[WatchedItem]) -> Result<()> {
        self.gate().await?;
        self.assert_payloads_readable(profile_id).await?;
        // Kotlin maps to WatchedSyncItem {content_id, content_type,
        // title, season, episode, watched_at} with tap normalization
        // (SupabaseWatchedSyncAdapter.kt:91-110,133-141). Phase 6b.
        let payload: Vec<Value> = items.iter().map(watched_sync_item_value).collect();
        self.rpc_checked("sync_push_watched_items", self.with_origin(json!({ "p_profile_id": profile_id, "p_items": payload })))
            .await?;
        Ok(())
    }

    pub async fn delete_watched(&self, profile_id: i64, items: &[WatchedItem]) -> Result<()> {
        self.gate().await?;
        self.assert_payloads_readable(profile_id).await?;
        // Kotlin p_keys are {content_id, season, episode} objects
        // derived from the items (SupabaseWatchedSyncAdapter.kt:112-130).
        // Phase 6b.
        let keys: Vec<Value> = items
            .iter()
            .map(|i| json!({ "content_id": i.id, "season": i.season, "episode": i.episode }))
            .collect();
        self.rpc_checked("sync_delete_watched_items", self.with_origin(json!({ "p_profile_id": profile_id, "p_keys": keys })))
            .await?;
        Ok(())
    }

    // ---------- Watch progress ----------

    pub async fn progress_delta_cursor(&self, profile_id: i64) -> Result<i64> {
        let value = self.supabase.rpc("sync_get_watch_progress_delta_cursor", json!({ "p_profile_id": profile_id })).await?;
        Ok(decode::decode_cursor(&value))
    }

    pub async fn pull_progress_delta(&self, profile_id: i64, since_event_id: i64, limit: i64) -> Result<Vec<ProgressDeltaEvent>> {
        let value = self
            .supabase
            .rpc(
                "sync_pull_watch_progress_delta",
                json!({ "p_profile_id": profile_id, "p_since_event_id": since_event_id, "p_limit": limit }),
            )
            .await?;
        Ok(decode::decode_progress_delta_events(&value))
    }

    pub async fn pull_progress(&self, profile_id: i64, since_last_watched: Option<i64>, limit: Option<i64>) -> Result<Vec<ProgressSyncRecord>> {
        // Kotlin omits null params (SupabaseProgressSyncAdapter.pull).
        let mut params = json!({ "p_profile_id": profile_id });
        if let Some(since) = since_last_watched {
            params["p_since_last_watched"] = json!(since);
        }
        if let Some(limit) = limit {
            params["p_limit"] = json!(limit);
        }
        let value = self.supabase.rpc("sync_pull_watch_progress", params).await?;
        Ok(decode::decode_progress_records(&value))
    }

    pub async fn push_progress(&self, profile_id: i64, entries: &[WatchProgressEntry]) -> Result<()> {
        self.gate().await?;
        self.assert_payloads_readable(profile_id).await?;
        // Kotlin maps to WatchProgressSyncEntry snake_case with
        // resolvedProgressKey() (SupabaseProgressSyncAdapter.kt:83-114,
        // 131-142). Phase 6b.
        let payload: Vec<Value> = entries.iter().map(progress_sync_entry_value).collect();
        self.rpc_checked("sync_push_watch_progress", self.with_origin(json!({ "p_profile_id": profile_id, "p_entries": payload })))
            .await?;
        Ok(())
    }

    pub async fn delete_progress(&self, profile_id: i64, entries: &[WatchProgressEntry]) -> Result<()> {
        self.gate().await?;
        self.assert_payloads_readable(profile_id).await?;
        // Kotlin derives p_keys from the entries via
        // resolvedProgressKey() (SupabaseProgressSyncAdapter.kt:116-128);
        // resolution happens here so callers cannot pass raw keys. Phase 6b.
        let keys: Vec<String> = entries
            .iter()
            .map(ruvio_library::progress::resolved_progress_key)
            .collect();
        self.rpc_checked("sync_delete_watch_progress", self.with_origin(json!({ "p_profile_id": profile_id, "p_keys": keys })))
            .await?;
        Ok(())
    }

    // ---------- Addons ----------

    /// Pull addons from the `addons` table (AddonSync.pull,
    /// phase 4 step 7): rows ordered by `sort_order` plus the
    /// exact total when the server reports one (`Count.EXACT`;
    /// `None` mirrors Kotlin `countOrNull()` == null, where no
    /// completeness check applies). Pull is ungated (§3.4).
    pub(crate) async fn pull_addons(
        &self,
        profile_id: i64,
    ) -> Result<(Vec<AddonRow>, Option<usize>)> {
        let (value, total) = self
            .supabase
            .select_with_count(
                "addons",
                &format!("select=*&profile_id=eq.{profile_id}&order=sort_order.asc"),
            )
            .await?;
        Ok((decode_addon_rows(&value)?, total))
    }

    /// Full-replace push of the whole addon list
    /// (AddonSync.push, phase 4 step 7): the migration gate
    /// runs first (§3.4 — every push path passes
    /// `assert_sync_allowed`), then the Kotlin `AddonRow`
    /// payload `{url, name, enabled, sort_order}` with
    /// `sort_order` reindexed and the sync-origin client id.
    /// `pub(crate)`: reachable only via
    /// [`SupabaseAddonSyncTransport`] inside the manager's
    /// pull → merge → push cycle, never directly.
    pub(crate) async fn push_addons(&self, profile_id: i64, rows: &[AddonRow]) -> Result<()> {
        self.gate().await?;
        self.rpc_checked(
            "sync_push_addons",
            self.with_origin(push_params(profile_id, rows)),
        )
        .await?;
        Ok(())
    }

}

/// Kotlin `libraryMutationBatchSize` (LibrarySyncPaging.kt:5).
pub const LIBRARY_MUTATION_BATCH_SIZE: usize = 500;

/// Kotlin `HOME_CATALOG_SHARED_SYNC_PLATFORM` (core/sync/SyncPlatform.kt:4).
pub const HOME_CATALOG_SHARED_SYNC_PLATFORM: &str = "home_catalog_shared";

/// `LibraryItem.toSyncItem()` (SupabaseLibrarySyncAdapter.kt:172-191):
/// snake_case DTO, poster_shape sync name, imdb_rating parsed to
/// float, `status_updated_at` present only with a status. Kotlin
/// encodes with `encodeDefaults = true`, so nulls are explicit.
pub fn library_sync_item_value(item: &LibraryItem) -> Value {
    json!({
        "content_id": item.id,
        "content_type": item.media_type,
        "name": item.name,
        "poster": item.poster,
        "poster_shape": match item.poster_shape {
            PosterShape::Poster => "POSTER",
            PosterShape::Square => "SQUARE",
            PosterShape::Landscape => "LANDSCAPE",
        },
        "background": item.banner,
        "logo": item.logo,
        "description": item.description,
        "release_info": item.release_info,
        "imdb_rating": item
            .imdb_rating
            .as_deref()
            .and_then(|s| s.trim().parse::<f64>().ok()),
        "genres": item.genres,
        "addon_base_url": item.addon_base_url,
        "added_at": item.saved_at_epoch_ms,
        "status": item.status.as_ref().map(|s| s.wire_value()),
        "status_updated_at": item
            .status
            .as_ref()
            .map(|_| item.status_updated_at_epoch_ms),
    })
}

/// `WatchedSyncItem` (SupabaseWatchedSyncAdapter.kt:91-110,133-141):
/// normalized watched_at on the way out, exactly as on the way in.
pub fn watched_sync_item_value(item: &WatchedItem) -> Value {
    json!({
        "content_id": item.id,
        "content_type": item.media_type,
        "title": item.name,
        "season": item.season,
        "episode": item.episode,
        "watched_at": ruvio_library::watched::normalize_watched_marked_at(item.marked_at_epoch_ms),
    })
}

/// `WatchProgressSyncEntry` (SupabaseProgressSyncAdapter.kt:83-114,131-142):
/// `progress_key` is the resolved server key, never the raw field.
pub fn progress_sync_entry_value(entry: &WatchProgressEntry) -> Value {
    json!({
        "content_id": entry.parent_meta_id,
        "content_type": entry.content_type,
        "video_id": entry.video_id,
        "season": entry.season_number,
        "episode": entry.episode_number,
        "position": entry.last_position_ms,
        "duration": entry.duration_ms,
        "last_watched": entry.last_updated_epoch_ms,
        "progress_key": ruvio_library::progress::resolved_progress_key(entry),
    })
}

/// Decode `addons` table rows into Kotlin `AddonRow`s
/// (phase 4 step 7). Unknown columns are ignored; a malformed
/// row fails the decode (the manager then keeps its local
/// list and pending edits untouched).
pub fn decode_addon_rows(value: &Value) -> Result<Vec<AddonRow>> {
    serde_json::from_value(value.clone())
        .map_err(|e| anyhow::anyhow!("decode addons rows failed: {e}"))
}

/// [`AddonSyncTransport`] over [`SupabaseSyncClient`] — the
/// manager's pull/push seam with the correct Kotlin shapes
/// (phase 4 step 7). This is the ONLY caller of the
/// `pub(crate)` addon pull/push: a full-replace push is
/// reachable solely through the manager's
/// pull → merge → persist → push cycle (direct
/// `push_addons` outside the cycle is unreachable by
/// construction). Wired in `RuvioApp` since phase 6a:
/// session-gated by the app's `AddonAccountProvider` and
/// migration-gated via `with_migration_store` there.
pub struct SupabaseAddonSyncTransport {
    client: SupabaseSyncClient,
}

impl SupabaseAddonSyncTransport {
    pub fn new(client: SupabaseSyncClient) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &SupabaseSyncClient {
        &self.client
    }
}

#[async_trait::async_trait]
impl AddonSyncTransport for SupabaseAddonSyncTransport {
    async fn pull_rows(
        &self,
        profile_id: i64,
    ) -> anyhow::Result<(Vec<AddonRow>, Option<usize>)> {
        self.client.pull_addons(profile_id).await
    }

    async fn push_rows(&self, profile_id: i64, rows: &[AddonRow]) -> anyhow::Result<()> {
        self.client.push_addons(profile_id, rows).await
    }
}

impl SupabaseSyncClient {
    // ---------- Collections ----------

    pub async fn pull_collections(&self, profile_id: i64) -> Result<Value> {
        // Raw-value pull (phase 6b): params match Kotlin
        // (CollectionSyncService.kt:47-56); blob decoding stays with
        // the collections repository port.
        self.supabase.rpc("sync_pull_collections", json!({ "p_profile_id": profile_id })).await
    }

    pub async fn push_collections(&self, profile_id: i64, collections_json: Value) -> Result<()> {
        self.gate().await?;
        // Still disabled (phase 6b): params match Kotlin
        // (CollectionSyncService.kt:118-123) but the Rust
        // Collection/CollectionFolder models diverge from Kotlin's
        // exportToJson DTO (folder fields differ), so no typed
        // exporter parity exists yet. Pull above is enabled raw.
        self.disabled("sync_push_collections")?;
        self.rpc_checked("sync_push_collections", self.with_origin(json!({ "p_profile_id": profile_id, "p_collections_json": collections_json })))
            .await?;
        Ok(())
    }

    // ---------- Calendar ----------

    pub async fn pull_calendar_series(&self, profile_id: i64, since: Option<&str>) -> Result<Value> {
        // Raw-value pull (phase 6b): params match Kotlin CalendarSync.pull.
        let mut params = json!({ "p_profile_id": profile_id });
        if let Some(since) = since {
            params["p_since"] = json!(since);
        }
        self.supabase.rpc("sync_pull_calendar_series", params).await
    }

    pub async fn push_calendar_series(&self, profile_id: i64, series_json: Value) -> Result<()> {
        self.gate().await?;
        // Disabled (Phase 4 audit): Kotlin chunk-encodes CalendarSeries
        // (encodeDefaults, explicitNulls=false) (CalendarSync.kt:44-48,60-67);
        // arbitrary Value with no parity test does not pin that shape.
        self.disabled("sync_push_calendar_series")?;
        self.rpc_checked("sync_push_calendar_series", self.with_origin(json!({ "p_profile_id": profile_id, "p_series": series_json })))
            .await?;
        Ok(())
    }

    // ---------- Media servers ----------

    pub async fn pull_media_servers(&self, profile_id: i64) -> Result<Value> {
        self.disabled_pull("sync_pull_media_servers")?;
        self.supabase.rpc("sync_pull_media_servers", json!({ "p_profile_id": profile_id })).await
    }

    pub async fn push_media_servers(&self, profile_id: i64, servers_json: Value) -> Result<()> {
        self.gate().await?;
        // Still disabled (phase 6b, Q4 policy): the Kotlin DTO
        // (SyncedServer, ServerSync.kt:13-28) carries the server
        // access token; credentials/tokens are excluded from sync
        // by policy. Revisit only on an explicit policy change.
        self.disabled("sync_push_media_servers")?;
        self.rpc_checked("sync_push_media_servers", self.with_origin(json!({ "p_profile_id": profile_id, "p_servers": servers_json })))
            .await?;
        Ok(())
    }

    // ---------- Provider credentials ----------

    /// Pull credential blobs for the profile. Values are opaque JSON strings
    /// per provider (debrid keys, Trakt/Simkl tokens, server tokens, TMDB
    /// key…) — the sync layer treats them as secrets and only forwards them
    /// to `SecureStore`. Ports ProviderCredentialSync.
    pub async fn pull_provider_credentials(&self, profile_id: i64) -> Result<Vec<(String, String)>> {
        self.disabled_pull("sync_pull_provider_credentials")?;
        let value = self.supabase.rpc("sync_pull_provider_credentials", json!({ "p_profile_id": profile_id })).await?;
        Ok(decode::decode_credentials(&value))
    }

    pub async fn push_provider_credentials(&self, profile_id: i64, credentials: &[(String, String)]) -> Result<()> {
        self.gate().await?;
        // Still disabled by policy (phase 6 Q4 decision, stands):
        // provider credentials/API keys are NEVER synced, in either
        // direction. The pull above stays disabled on the same
        // grounds even though its wire shape is known.
        self.disabled("sync_push_provider_credentials")?;
        let payload: Vec<Value> = credentials
            .iter()
            .map(|(provider, credential_json)| json!({ "provider": provider, "credential_json": credential_json }))
            .collect();
        let params = json!({ "p_profile_id": profile_id, "p_credentials": payload });
        self.rpc_checked("sync_push_provider_credentials", self.with_origin(params)).await?;
        Ok(())
    }

    // ---------- Home catalog settings ----------

    pub async fn pull_home_catalog_settings(&self, profile_id: i64) -> Result<Value> {
        self.supabase.rpc("sync_pull_home_catalog_settings", json!({ "p_profile_id": profile_id })).await
    }

    pub async fn push_home_catalog_settings(&self, profile_id: i64, settings_json: Value) -> Result<()> {
        self.gate().await?;
        // Params mirror HomeCatalogSettingsSyncService.pushToRemote
        // (p_profile_id + p_platform + p_settings_json + origin). Phase 6b.
        self.rpc_checked(
            "sync_push_home_catalog_settings",
            self.with_origin(json!({
                "p_profile_id": profile_id,
                "p_platform": HOME_CATALOG_SHARED_SYNC_PLATFORM,
                "p_settings_json": settings_json,
            })),
        )
        .await?;
        Ok(())
    }
}
