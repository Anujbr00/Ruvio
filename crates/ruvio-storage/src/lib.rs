//! Storage.
//!
//! The Kotlin app has ~60 tiny `expect object XStorage` implementations
//! (Android: files/SharedPreferences, iOS: UserDefaults/Keychain). They all
//! share one contract: string keys → string/JSON values, optionally scoped to
//! the active profile (`ProfileScopedKey.of(key) == "{key}_{profileId}"`).
//!
//! Rust shape:
//! - [`KeyValueStore`] — the contract every storage implements.
//! - [`MemoryStore`] — tests/desktop fallback.
//! - [`JsonFileStore`] — one JSON file per store (desktop + Android filesDir).
//!   **Default backend** (decision D7); SQLite stays opt-in until the
//!   migration gates in [`migration`] pass in production.
//! - [`SqliteStore`] — rusqlite (`bundled`, D1) behind the same trait.
//! - Platform secure storage (session tokens, provider credentials, server
//!   passwords) is [`SecureStore`]: desktop uses the OS keyring (`keyring`
//!   crate), Android/iOS keep the existing Keystore/Keychain implementations
//!   behind the future UI bridge — the Rust core only talks to the trait.

use serde::{de::DeserializeOwned, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::RwLock;

use async_trait::async_trait;

pub mod migration;
pub mod rehydrate;
pub mod secure_store;
pub mod sqlite_store;

pub use migration::{
    assert_sync_allowed, assert_sync_allowed_for_platform, import_legacy_dir,
    import_ruvio_kv_file, is_secret_key, legacy_data_present,
    read_migration_state, run_one_time_secret_kv_scrub, run_one_time_secret_kv_scrub_v2,
    write_migration_state, MigrationError, MigrationReport, MigrationState,
    SecretKvScrubReport, StoreMapping, StoreTarget, DROPPABLE_STORES,
    MIGRATION_MANIFEST_KEY, MIGRATION_SALT_KEY, MIGRATION_STATE_KEY, RUVIO_KV_STORE,
    SECRET_KV_SCRUB_V1_KEY, SECRET_KV_SCRUB_V2_KEY,
    SECRET_MARKER_PREFIX, SECRET_REF_KEY, STORE_MAPPINGS, UNMAPPED_STORES,
};
pub use rehydrate::{stitch_value_text, RehydratingStore};
pub use secure_store::{FileSecureStore, InMemorySecureStore};
pub use sqlite_store::SqliteStore;

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("secure store unavailable: {0}")]
    Secure(String),
    #[error("sqlite error: {0}")]
    Sqlite(String),
    #[error("sync blocked: migration incomplete or failed ({0})")]
    MigrationBlocked(String),
}

/// Synchronous in-memory store. Cheap and thread-safe; used for tests and as
/// the backing cache in front of slower platform stores.
#[derive(Debug, Default)]
pub struct MemoryStore {
    entries: RwLock<BTreeMap<String, String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
pub trait KeyValueStore: Send + Sync {
    async fn get(&self, key: &str) -> StoreResult<Option<String>>;
    async fn put(&self, key: &str, value: &str) -> StoreResult<()>;
    async fn remove(&self, key: &str) -> StoreResult<()>;
    async fn clear(&self) -> StoreResult<()>;
    async fn keys(&self) -> StoreResult<Vec<String>>;

    async fn get_json<T: DeserializeOwned>(&self, key: &str) -> StoreResult<Option<T>>
    where
        Self: Sized,
    {
        match self.get(key).await? {
            Some(raw_text) => Ok(Some(serde_json::from_str(&raw_text)?)),
            None => Ok(None),
        }
    }

    async fn put_json<T: Serialize + Sync>(&self, key: &str, value: &T) -> StoreResult<()>
    where
        Self: Sized,
    {
        self.put(key, &serde_json::to_string(value)?).await
    }

    /// Object-safe erased JSON read (for `dyn KeyValueStore` holders).
    async fn get_json_value(&self, key: &str) -> StoreResult<Option<serde_json::Value>> {
        match self.get(key).await? {
            Some(raw_text) => Ok(Some(serde_json::from_str(&raw_text)?)),
            None => Ok(None),
        }
    }

    /// Object-safe erased JSON write.
    async fn put_json_value(&self, key: &str, value: &serde_json::Value) -> StoreResult<()> {
        self.put(key, &value.to_string()).await
    }

    /// Keys starting with `prefix` (filter over `keys()`; sorted as
    /// `keys()` is). Enough for prefix-scoped reads (cleaner, importer).
    async fn keys_with_prefix(&self, prefix: &str) -> StoreResult<Vec<String>> {
        Ok(self
            .keys()
            .await?
            .into_iter()
            .filter(|k| k.starts_with(prefix))
            .collect())
    }

    /// Write many pairs (looped default; backends may override later).
    async fn put_many(&self, pairs: &[(String, String)]) -> StoreResult<()> {
        for (key, value) in pairs {
            self.put(key, value).await?;
        }
        Ok(())
    }

    /// Apply removals then puts as one storage transaction.
    /// Backends with atomic multi-key writes (Memory, JsonFile,
    /// Sqlite, Rehydrating) override this so a crash mid-apply
    /// leaves either the complete old or the complete new state
    /// (BL-5). The default loops sequentially and is NOT
    /// crash-atomic (repository-layer rollback still covers
    /// runtime write failures). A key present in both lists ends
    /// with the put value.
    async fn transact(
        &self,
        removals: &[String],
        puts: &[(String, String)],
    ) -> StoreResult<()> {
        for key in removals {
            self.remove(key).await?;
        }
        for (key, value) in puts {
            self.put(key, value).await?;
        }
        Ok(())
    }

    async fn delete(&self, key: &str) -> StoreResult<()> {
        self.remove(key).await
    }
}

#[async_trait]
impl KeyValueStore for MemoryStore {
    async fn get(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self.entries.read().unwrap().get(key).cloned())
    }
    async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
        self.entries.write().unwrap().insert(key.to_string(), value.to_string());
        Ok(())
    }
    async fn remove(&self, key: &str) -> StoreResult<()> {
        self.entries.write().unwrap().remove(key);
        Ok(())
    }
    async fn clear(&self) -> StoreResult<()> {
        self.entries.write().unwrap().clear();
        Ok(())
    }
    async fn keys(&self) -> StoreResult<Vec<String>> {
        Ok(self.entries.read().unwrap().keys().cloned().collect())
    }
    async fn transact(
        &self,
        removals: &[String],
        puts: &[(String, String)],
    ) -> StoreResult<()> {
        let mut entries = self.entries.write().unwrap();
        for key in removals {
            entries.remove(key);
        }
        for (key, value) in puts {
            entries.insert(key.clone(), value.clone());
        }
        Ok(())
    }
}

/// File-backed store: a single JSON object file rewritten on each mutation.
/// Mirrors the Android `filesDir` storages (atomic-ish via temp + rename).
pub struct JsonFileStore {
    path: PathBuf,
    // tokio lock: guards are Send, so `transact` may hold the
    // write lock across its single flush await.
    entries: tokio::sync::RwLock<BTreeMap<String, String>>,
}

impl JsonFileStore {
    pub async fn open(path: PathBuf) -> StoreResult<Self> {
        let mut entries = BTreeMap::new();
        if let Ok(raw_text) = tokio::fs::read_to_string(&path).await {
            if let Ok(parsed) = serde_json::from_str::<BTreeMap<String, String>>(&raw_text) {
                entries = parsed;
            }
        }
        Ok(Self { path, entries: tokio::sync::RwLock::new(entries) })
    }

    async fn flush(&self) -> StoreResult<()> {
        let snapshot = self.entries.read().await.clone();
        self.flush_snapshot(&snapshot).await
    }

    /// Serialize `snapshot` to the temp file and rename it over
    /// the store file (atomic replace). Does not lock `entries`,
    /// so `transact` can hold the write lock across it.
    async fn flush_snapshot(
        &self,
        snapshot: &std::collections::BTreeMap<String, String>,
    ) -> StoreResult<()> {
        let raw_text = serde_json::to_string(snapshot)?;
        if let Some(parent) = self.path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = self.path.with_extension("json.tmp");
        tokio::fs::write(&tmp, raw_text).await?;
        tokio::fs::rename(&tmp, &self.path).await?;
        Ok(())
    }
}

#[async_trait]
impl KeyValueStore for JsonFileStore {
    async fn get(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self.entries.read().await.get(key).cloned())
    }
    async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
        {
            self.entries
                .write()
                .await
                .insert(key.to_string(), value.to_string());
        }
        self.flush().await
    }
    async fn remove(&self, key: &str) -> StoreResult<()> {
        {
            self.entries.write().await.remove(key);
        }
        self.flush().await
    }
    async fn clear(&self) -> StoreResult<()> {
        {
            self.entries.write().await.clear();
        }
        self.flush().await
    }
    async fn keys(&self) -> StoreResult<Vec<String>> {
        Ok(self.entries.read().await.keys().cloned().collect())
    }
    async fn transact(
        &self,
        removals: &[String],
        puts: &[(String, String)],
    ) -> StoreResult<()> {
        // One lock + one flush: a crash before the rename keeps
        // the complete old file; after it, the complete new one.
        // A flush error restores the in-memory map to match the
        // untouched file.
        let mut entries = self.entries.write().await;
        let backup = entries.clone();
        for key in removals {
            entries.remove(key);
        }
        for (key, value) in puts {
            entries.insert(key.clone(), value.clone());
        }
        match self.flush_snapshot(&entries).await {
            Ok(()) => Ok(()),
            Err(err) => {
                *entries = backup;
                Err(err)
            }
        }
    }
}

/// Secure storage contract (tokens/credentials). Implementations:
/// desktop = OS keyring, Android = Keystore-backed (JNI bridge, UI phase),
/// iOS = Keychain (bridge, UI phase).
#[async_trait]
pub trait SecureStore: Send + Sync {
    async fn get(&self, key: &str) -> StoreResult<Option<String>>;
    async fn put(&self, key: &str, value: &str) -> StoreResult<()>;
    async fn remove(&self, key: &str) -> StoreResult<()>;
    async fn clear_all(&self, keys: &[&str]) -> StoreResult<()>;
}

/// Profile-scoped key: ports `ProfileScopedKey.of(base, profileId)`.
pub fn profile_scoped_key(base_key: &str, profile_id: &str) -> String {
    format!("{base_key}_{profile_id}")
}

/// Remove profile `<pid>`'s TMDB user API key (`tmdb_api_key_<pid>`,
/// the name `ruvio-metadata`'s settings repository and the importer
/// whole-key-secret passthrough use) from the SecureStore.
///
/// Documented divergence from Kotlin (BL-4, `docs/backlog.md`):
/// Kotlin clears this key nowhere — `deleteProfile` and
/// `LocalAccountDataCleaner` never touch TMDB settings. Ruvio
/// clears it on profile deletion and account wipe instead, so a
/// deleted profile's personal key does not persist on the device
/// (or get inherited by a reused profile index).
pub async fn clear_tmdb_api_key(secure: &dyn SecureStore, profile_id: i64) -> StoreResult<()> {
    secure
        .remove(&profile_scoped_key("tmdb_api_key", &profile_id.to_string()))
        .await
}

/// Normalized debrid provider ids whose per-profile SecureStore
/// entries exist. Storage cannot depend on `ruvio-models`, so the
/// closed registry ids are spelled out (mirrors
/// `ruvio-debrid::settings::normalize_provider_id` output).
const DEBRID_PROVIDER_IDS: [&str; 3] = ["torbox", "premiumize", "realdebrid"];

/// SecureStore base key (unscoped) for a normalized provider's API
/// key — the torbox/realdebrid special cases plus the generic
/// fallback, mirroring `ruvio-debrid::settings`.
fn debrid_api_key_base_key(normalized: &str) -> String {
    match normalized {
        "torbox" => "debrid_torbox_api_key".to_string(),
        "realdebrid" => "debrid_real_debrid_api_key".to_string(),
        other => format!("debrid_{other}_api_key"),
    }
}

/// Remove profile `<pid>`'s debrid credentials from the
/// SecureStore: every registered provider's API key
/// (`debrid_torbox_api_key_<pid>`, `debrid_premiumize_api_key_<pid>`,
/// `debrid_real_debrid_api_key_<pid>`) and every pending
/// device-authorization payload
/// (`debrid_pending_device_authorization_<provider>_<pid>`).
///
/// Called on profile deletion (alongside [`clear_tmdb_api_key`]),
/// so a deleted profile's personal provider keys and in-flight
/// sign-in sessions do not persist on the device or get inherited
/// by a reused profile index. Account wipe uses
/// [`LocalAccountDataCleaner::wipe_debrid_api_keys`] for every
/// profile index.
pub async fn clear_debrid_profile_secrets(
    secure: &dyn SecureStore,
    profile_id: i64,
) -> StoreResult<()> {
    let pid = profile_id.to_string();
    for provider in DEBRID_PROVIDER_IDS {
        secure
            .remove(&profile_scoped_key(&debrid_api_key_base_key(provider), &pid))
            .await?;
        secure
            .remove(&profile_scoped_key(
                &format!("debrid_pending_device_authorization_{provider}"),
                &pid,
            ))
            .await?;
    }
    Ok(())
}

/// Ports `core/storage/LocalAccountDataCleaner`: wipe every account-scoped
/// store on sign-out / lost session. Callers pass the stores they own; the
/// cleaner only knows key prefixes, exactly like the Kotlin object.
pub struct LocalAccountDataCleaner {
    wipe_prefixes: Vec<String>,
}

impl LocalAccountDataCleaner {
    pub fn new() -> Self {
        Self {
            wipe_prefixes: vec![
                "library_".into(), "watched_".into(), "watch_progress_".into(),
                "addons_".into(), "collections_".into(), "profiles_".into(),
                "settings_".into(), "debrid_".into(), "servers_".into(),
                "trakt_".into(), "simkl_".into(), "mdblist_".into(),
                "calendar_".into(), "downloads_".into(), "provider_credentials_".into(),
            ],
        }
    }

    /// BL-4 divergence (see [`clear_tmdb_api_key`]): also clear
    /// the SecureStore TMDB API keys for the given profiles.
    /// The SecureStore trait cannot enumerate keys, so callers
    /// pass the profile ids to clear (account wipe passes every
    /// profile index). Returns how many ids were processed.
    pub async fn wipe_tmdb_api_keys(
        &self,
        secure: &dyn SecureStore,
        profile_ids: &[i64],
    ) -> anyhow::Result<usize> {
        for profile_id in profile_ids {
            clear_tmdb_api_key(secure, *profile_id).await?;
        }
        Ok(profile_ids.len())
    }

    /// Clear every listed profile's debrid API keys and pending
    /// device-authorization payloads from the SecureStore (see
    /// [`clear_debrid_profile_secrets`]). Returns how many ids
    /// were processed.
    pub async fn wipe_debrid_api_keys(
        &self,
        secure: &dyn SecureStore,
        profile_ids: &[i64],
    ) -> anyhow::Result<usize> {
        for profile_id in profile_ids {
            clear_debrid_profile_secrets(secure, *profile_id).await?;
        }
        Ok(profile_ids.len())
    }

    pub async fn wipe(&self, store: &dyn KeyValueStore) -> anyhow::Result<usize> {
        let mut removed = 0usize;
        for key in store.keys().await? {
            if self.wipe_prefixes.iter().any(|p| key.starts_with(p.as_str())) {
                store.remove(&key).await?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

impl Default for LocalAccountDataCleaner {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_store_roundtrip_and_cleaner() {
        let store = MemoryStore::new();
        store.put("library_1", "[1]").await.unwrap();
        store.put("other", "keep").await.unwrap();
        assert_eq!(store.get("library_1").await.unwrap().as_deref(), Some("[1]"));
        let removed = LocalAccountDataCleaner::new().wipe(&store).await.unwrap();
        assert_eq!(removed, 1);
        assert!(store.get("library_1").await.unwrap().is_none());
        assert_eq!(store.get("other").await.unwrap().as_deref(), Some("keep"));
        assert_eq!(profile_scoped_key("library", "42"), "library_42");
    }

    #[tokio::test]
    async fn clear_tmdb_api_key_only_removes_that_profile() {
        let secure = InMemorySecureStore::default();
        secure.put("tmdb_api_key_1", "k1").await.unwrap();
        secure.put("tmdb_api_key_2", "k2").await.unwrap();
        secure.put("supabase_session", "s").await.unwrap();

        clear_tmdb_api_key(&secure, 1).await.unwrap();
        assert!(secure.get("tmdb_api_key_1").await.unwrap().is_none());
        assert_eq!(secure.get("tmdb_api_key_2").await.unwrap().as_deref(), Some("k2"));
        assert_eq!(
            secure.get("supabase_session").await.unwrap().as_deref(),
            Some("s")
        );
    }

    #[tokio::test]
    async fn account_wipe_clears_tmdb_keys_for_listed_profiles_only() {
        let secure = InMemorySecureStore::default();
        for id in [1, 2, 3] {
            secure
                .put(&format!("tmdb_api_key_{id}"), &format!("k{id}"))
                .await
                .unwrap();
        }
        let cleared = LocalAccountDataCleaner::new()
            .wipe_tmdb_api_keys(&secure, &[1, 2])
            .await
            .unwrap();
        assert_eq!(cleared, 2);
        assert!(secure.get("tmdb_api_key_1").await.unwrap().is_none());
        assert!(secure.get("tmdb_api_key_2").await.unwrap().is_none());
        assert_eq!(secure.get("tmdb_api_key_3").await.unwrap().as_deref(), Some("k3"));
    }

    const DEBRID_SECURE_KEYS: [&str; 6] = [
        "debrid_torbox_api_key",
        "debrid_premiumize_api_key",
        "debrid_real_debrid_api_key",
        "debrid_pending_device_authorization_torbox",
        "debrid_pending_device_authorization_premiumize",
        "debrid_pending_device_authorization_realdebrid",
    ];

    #[tokio::test]
    async fn clear_debrid_profile_secrets_only_removes_that_profile() {
        let secure = InMemorySecureStore::default();
        for base in DEBRID_SECURE_KEYS {
            for pid in [1, 2] {
                secure
                    .put(&profile_scoped_key(base, &pid.to_string()), "v")
                    .await
                    .unwrap();
            }
        }
        secure.put("supabase_session", "s").await.unwrap();

        clear_debrid_profile_secrets(&secure, 1).await.unwrap();

        for base in DEBRID_SECURE_KEYS {
            assert!(
                secure.get(&profile_scoped_key(base, "1")).await.unwrap().is_none(),
                "{base}_1 must be cleared"
            );
            assert_eq!(
                secure.get(&profile_scoped_key(base, "2")).await.unwrap().as_deref(),
                Some("v"),
                "{base}_2 must survive"
            );
        }
        assert_eq!(
            secure.get("supabase_session").await.unwrap().as_deref(),
            Some("s")
        );
    }

    #[tokio::test]
    async fn account_wipe_clears_debrid_secrets_for_listed_profiles_only() {
        let secure = InMemorySecureStore::default();
        for pid in [1, 2, 3] {
            secure
                .put(
                    &profile_scoped_key("debrid_torbox_api_key", &pid.to_string()),
                    "k",
                )
                .await
                .unwrap();
            secure
                .put(
                    &profile_scoped_key(
                        "debrid_pending_device_authorization_torbox",
                        &pid.to_string(),
                    ),
                    "p",
                )
                .await
                .unwrap();
        }
        let cleared = LocalAccountDataCleaner::new()
            .wipe_debrid_api_keys(&secure, &[1, 2])
            .await
            .unwrap();
        assert_eq!(cleared, 2);
        for pid in [1, 2] {
            assert!(secure
                .get(&profile_scoped_key("debrid_torbox_api_key", &pid.to_string()))
                .await
                .unwrap()
                .is_none());
            assert!(secure
                .get(&profile_scoped_key(
                    "debrid_pending_device_authorization_torbox",
                    &pid.to_string()
                ))
                .await
                .unwrap()
                .is_none());
        }
        assert_eq!(
            secure
                .get(&profile_scoped_key("debrid_torbox_api_key", "3"))
                .await
                .unwrap()
                .as_deref(),
            Some("k")
        );
    }
}
