//! TMDB settings repository — port of
//! `features/tmdb/TmdbSettingsRepository.kt` +
//! `TmdbSettingsStorage` actuals + the typed-value helpers in
//! `core/sync/SyncPreferenceJson.kt` (Phase 4 step 2, design §3.1).
//!
//! Storage layout matches the Phase 2 importer exactly:
//! - non-secret fields live in `KeyValueStore` under
//!   `settings_tmdb_<field>_<profileId>` (importer `Kv("settings_")`
//!   target over `ProfileScopedKey.of` names), booleans stored as
//!   `"true"`/`"false"` text (importer `value_to_text`);
//! - the user API key lives **only** in `SecureStore` under
//!   `tmdb_api_key_<profileId>` (importer whole-key-secret
//!   passthrough), never in kv, sync payloads, logs or errors.
//!
//! The key is deliberately not a field of [`TmdbSettings`], so
//! snapshots/exports structurally cannot leak it (Kotlin's DTO
//! carries it; export/replace exclude it there too).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Result;
use serde_json::{json, Value};

use ruvio_storage::{profile_scoped_key, KeyValueStore, SecureStore};

/// `TmdbSettingsStorage` base key names (Android/iOS actuals).
pub const KEY_ENABLED: &str = "tmdb_enabled";
pub const KEY_API_KEY: &str = "tmdb_api_key";
pub const KEY_LANGUAGE: &str = "tmdb_language";
pub const KEY_USE_TRAILERS: &str = "tmdb_use_trailers";
pub const KEY_USE_ARTWORK: &str = "tmdb_use_artwork";
pub const KEY_USE_BASIC_INFO: &str = "tmdb_use_basic_info";
pub const KEY_USE_DETAILS: &str = "tmdb_use_details";
pub const KEY_USE_CREDITS: &str = "tmdb_use_credits";
pub const KEY_USE_PRODUCTIONS: &str = "tmdb_use_productions";
pub const KEY_USE_NETWORKS: &str = "tmdb_use_networks";
pub const KEY_USE_EPISODES: &str = "tmdb_use_episodes";
pub const KEY_USE_SEASON_POSTERS: &str = "tmdb_use_season_posters";
pub const KEY_USE_MORE_LIKE_THIS: &str = "tmdb_use_more_like_this";
pub const KEY_USE_COLLECTIONS: &str = "tmdb_use_collections";

/// Keys covered by sync export/replace (Kotlin `syncKeys`): every
/// field except the API key.
const SYNC_BOOL_KEYS: &[&str] = &[
    KEY_ENABLED,
    KEY_USE_TRAILERS,
    KEY_USE_ARTWORK,
    KEY_USE_BASIC_INFO,
    KEY_USE_DETAILS,
    KEY_USE_CREDITS,
    KEY_USE_PRODUCTIONS,
    KEY_USE_NETWORKS,
    KEY_USE_EPISODES,
    KEY_USE_SEASON_POSTERS,
    KEY_USE_MORE_LIKE_THIS,
    KEY_USE_COLLECTIONS,
];

/// Settings snapshot (Kotlin `TmdbSettings` minus `apiKey` — see
/// module docs). Defaults mirror the Kotlin data class.
#[derive(Debug, Clone, PartialEq)]
pub struct TmdbSettings {
    pub enabled: bool,
    pub language: String,
    pub use_trailers: bool,
    pub use_artwork: bool,
    pub use_basic_info: bool,
    pub use_details: bool,
    pub use_credits: bool,
    pub use_productions: bool,
    pub use_networks: bool,
    pub use_episodes: bool,
    pub use_season_posters: bool,
    pub use_more_like_this: bool,
    pub use_collections: bool,
}

impl Default for TmdbSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            language: "en".to_string(),
            use_trailers: true,
            use_artwork: true,
            use_basic_info: true,
            use_details: true,
            use_credits: true,
            use_productions: true,
            use_networks: true,
            use_episodes: true,
            use_season_posters: true,
            use_more_like_this: true,
            use_collections: true,
        }
    }
}

/// `normalizeLanguage` (TmdbSettingsRepository.kt): trim,
/// `_` → `-`; null/blank → `""`.
pub fn normalize_language(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let normalized = value.trim().replace('_', "-");
    if normalized.trim().is_empty() {
        String::new()
    } else {
        normalized
    }
}

/// `normalizeTmdbLanguage` (TmdbMetadataService.kt): null/blank →
/// `"en"`; `_` → `-`; two parts → `lang-REGION`; else lowercase;
/// `"es-419"` → `"es-MX"`.
pub fn normalize_tmdb_language(language: Option<&str>) -> String {
    let raw = match language {
        Some(v) if !v.trim().is_empty() => v.trim().replace('_', "-"),
        _ => return "en".to_string(),
    };
    let parts: Vec<&str> = raw.split('-').collect();
    let normalized = if parts.len() == 2 {
        format!("{}-{}", parts[0].to_lowercase(), parts[1].to_uppercase())
    } else {
        raw.to_lowercase()
    };
    if normalized == "es-419" {
        "es-MX".to_string()
    } else {
        normalized
    }
}

/// `preferredAgeRatingRegions` (TmdbAgeRatings.kt).
pub fn preferred_age_rating_regions(normalized_language: &str) -> Vec<String> {
    let language_code = normalized_language
        .split('-')
        .next()
        .unwrap_or("")
        .to_lowercase();
    let region_after = normalized_language
        .split_once('-')
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let upper = region_after.to_uppercase();
    let region = if upper.chars().count() == 2 {
        Some(upper)
    } else {
        language_default_region(&language_code).map(str::to_string)
    };
    let mut out: Vec<String> = Vec::new();
    if let Some(region) = region {
        out.push(region);
    }
    for fallback in ["US", "GB"] {
        if !out.iter().any(|r| r == fallback) {
            out.push(fallback.to_string());
        }
    }
    out
}

fn language_default_region(language_code: &str) -> Option<&'static str> {
    Some(match language_code {
        "ar" => "SA",
        "bg" => "BG",
        "bs" => "BA",
        "cs" => "CZ",
        "da" => "DK",
        "de" => "DE",
        "el" => "GR",
        "es" => "ES",
        "et" => "EE",
        "fi" => "FI",
        "fr" => "FR",
        "he" => "IL",
        "hi" => "IN",
        "hr" => "HR",
        "hu" => "HU",
        "id" => "ID",
        "it" => "IT",
        "ja" => "JP",
        "ko" => "KR",
        "lt" => "LT",
        "lv" => "LV",
        "nb" => "NO",
        "nl" => "NL",
        "no" => "NO",
        "pl" => "PL",
        "pt" => "PT",
        "ro" => "RO",
        "ru" => "RU",
        "sk" => "SK",
        "sl" => "SI",
        "sr" => "RS",
        "sv" => "SE",
        "th" => "TH",
        "tr" => "TR",
        "uk" => "UA",
        "ur" => "PK",
        "vi" => "VN",
        "zh" => "CN",
        _ => return None,
    })
}

// ---- SyncPreferenceJson typed values (core/sync) ----

const TYPE_KEY: &str = "type";
const VALUE_KEY: &str = "value";
const TYPE_STRING: &str = "string";
const TYPE_BOOLEAN: &str = "boolean";

pub fn encode_sync_string(value: &str) -> Value {
    json!({ TYPE_KEY: TYPE_STRING, VALUE_KEY: value })
}

pub fn encode_sync_boolean(value: bool) -> Value {
    json!({ TYPE_KEY: TYPE_BOOLEAN, VALUE_KEY: value })
}

pub fn decode_sync_string(payload: &Value, key: &str) -> Option<String> {
    let entry = payload.get(key)?.as_object()?;
    if entry.get(TYPE_KEY)?.as_str()? != TYPE_STRING {
        return None;
    }
    match entry.get(VALUE_KEY)? {
        Value::String(s) => Some(s.clone()),
        // kotlinx `contentOrNull` reads any primitive's text.
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub fn decode_sync_boolean(payload: &Value, key: &str) -> Option<bool> {
    let entry = payload.get(key)?.as_object()?;
    if entry.get(TYPE_KEY)?.as_str()? != TYPE_BOOLEAN {
        return None;
    }
    entry.get(VALUE_KEY)?.as_bool()
}

// ---- Repository ----

/// Per-profile TMDB settings over kv + SecureStore. Stateless:
/// every read hits the stores (Kotlin keeps an in-memory mirror;
/// the Rust composition root caches snapshots if it wants).
/// Key-change invalidation callback (Kotlin
/// `TmdbSettingsRepository.invalidateMetadata` seams): given
/// the profile id, returns a future that
/// [`TmdbSettingsRepository::set_api_key`] awaits before
/// returning, so invalidation is complete — never
/// fire-and-forget — in every calling context (BL-6: a
/// spawned clear was silently dropped when no tokio runtime
/// was current, leaving stale CW snapshots persisted).
pub type MetadataInvalidationCallback =
    Arc<dyn Fn(i64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Clone)]
pub struct TmdbSettingsRepository {
    kv: Arc<dyn KeyValueStore>,
    secure: Arc<dyn SecureStore>,
    profile_id: i64,
    bundled_api_key: String,
    /// Kotlin `invalidateMetadata` seams (Phase 4 §3.7): fired
    /// with this profile's id when the personal key changes
    /// via [`Self::set_api_key`]. The composition root injects
    /// "clear details cache" and "clear CW enrichment for the
    /// active profile" here; no Kotlin-style singletons.
    clear_details_cache: Option<MetadataInvalidationCallback>,
    clear_cw_enrichment: Option<MetadataInvalidationCallback>,
}

impl TmdbSettingsRepository {
    pub fn new(
        kv: Arc<dyn KeyValueStore>,
        secure: Arc<dyn SecureStore>,
        profile_id: i64,
        bundled_api_key: String,
    ) -> Self {
        Self {
            kv,
            secure,
            profile_id,
            bundled_api_key,
            clear_details_cache: None,
            clear_cw_enrichment: None,
        }
    }

    /// Inject the key-change invalidation callbacks (Kotlin
    /// `TmdbSettingsRepository.invalidateMetadata`:
    /// `MetaDetailsRepository.clear()` +
    /// `ContinueWatchingEnrichmentCache.clearAll(activeProfileId)`).
    /// Each receives this repository's profile id. Builder
    /// style so existing construction sites stay valid.
    pub fn with_metadata_invalidation_callbacks(
        mut self,
        clear_details_cache: MetadataInvalidationCallback,
        clear_cw_enrichment: MetadataInvalidationCallback,
    ) -> Self {
        self.clear_details_cache = Some(clear_details_cache);
        self.clear_cw_enrichment = Some(clear_cw_enrichment);
        self
    }

    async fn invalidate_metadata(&self) {
        if let Some(callback) = &self.clear_details_cache {
            callback(self.profile_id).await;
        }
        if let Some(callback) = &self.clear_cw_enrichment {
            callback(self.profile_id).await;
        }
    }

    /// The profile whose settings (and personal key) this
    /// repository resolves. Used by `TmdbClient` cache stamps:
    /// a profile switch rebuilds the client with the new
    /// profile's repository, changing the stamp.
    pub fn profile_id(&self) -> i64 {
        self.profile_id
    }

    fn kv_key(&self, base_key: &str) -> String {
        format!(
            "settings_{}",
            profile_scoped_key(base_key, &self.profile_id.to_string())
        )
    }

    fn secure_api_key(&self) -> String {
        profile_scoped_key(KEY_API_KEY, &self.profile_id.to_string())
    }

    async fn load_bool(&self, base_key: &str) -> Result<Option<bool>> {
        Ok(match self.kv.get(&self.kv_key(base_key)).await? {
            Some(text) if text.trim() == "true" => Some(true),
            Some(text) if text.trim() == "false" => Some(false),
            _ => None,
        })
    }

    async fn save_bool(&self, base_key: &str, value: bool) -> Result<()> {
        self.kv
            .put(&self.kv_key(base_key), if value { "true" } else { "false" })
            .await?;
        Ok(())
    }

    /// Kotlin `snapshot()` (loadFromDisk defaults applied).
    pub async fn snapshot(&self) -> Result<TmdbSettings> {
        let d = TmdbSettings::default();
        let language = match self.kv.get(&self.kv_key(KEY_LANGUAGE)).await? {
            Some(stored) => normalize_language(Some(&stored)),
            None => d.language.clone(),
        };
        Ok(TmdbSettings {
            enabled: self.load_bool(KEY_ENABLED).await?.unwrap_or(d.enabled),
            language,
            use_trailers: self
                .load_bool(KEY_USE_TRAILERS)
                .await?
                .unwrap_or(d.use_trailers),
            use_artwork: self
                .load_bool(KEY_USE_ARTWORK)
                .await?
                .unwrap_or(d.use_artwork),
            use_basic_info: self
                .load_bool(KEY_USE_BASIC_INFO)
                .await?
                .unwrap_or(d.use_basic_info),
            use_details: self
                .load_bool(KEY_USE_DETAILS)
                .await?
                .unwrap_or(d.use_details),
            use_credits: self
                .load_bool(KEY_USE_CREDITS)
                .await?
                .unwrap_or(d.use_credits),
            use_productions: self
                .load_bool(KEY_USE_PRODUCTIONS)
                .await?
                .unwrap_or(d.use_productions),
            use_networks: self
                .load_bool(KEY_USE_NETWORKS)
                .await?
                .unwrap_or(d.use_networks),
            use_episodes: self
                .load_bool(KEY_USE_EPISODES)
                .await?
                .unwrap_or(d.use_episodes),
            use_season_posters: self
                .load_bool(KEY_USE_SEASON_POSTERS)
                .await?
                .unwrap_or(d.use_season_posters),
            use_more_like_this: self
                .load_bool(KEY_USE_MORE_LIKE_THIS)
                .await?
                .unwrap_or(d.use_more_like_this),
            use_collections: self
                .load_bool(KEY_USE_COLLECTIONS)
                .await?
                .unwrap_or(d.use_collections),
        })
    }

    /// The user's own key (trimmed; `""` when unset). SecureStore
    /// only — never returned inside [`TmdbSettings`].
    pub async fn personal_api_key(&self) -> Result<String> {
        Ok(self
            .secure
            .get(&self.secure_api_key())
            .await?
            .map(|k| k.trim().to_string())
            .unwrap_or_default())
    }

    /// Kotlin `effectiveApiKey()`: personal key if non-blank,
    /// else the injected bundled key.
    pub async fn effective_api_key(&self) -> Result<String> {
        let personal = self.personal_api_key().await?;
        if personal.is_empty() {
            Ok(self.bundled_api_key.clone())
        } else {
            Ok(personal)
        }
    }

    /// Kotlin `setApiKey`: trims; blank clears the personal key
    /// (bundled fallback takes over). Written to SecureStore
    /// only; kv is never touched. An unchanged (trimmed) key is
    /// a complete no-op — no write, no invalidation — exactly
    /// like Kotlin's early return. A changed key writes first,
    /// then fires the injected invalidation callbacks
    /// (details-cache clear + CW-enrichment clear for this
    /// profile).
    pub async fn set_api_key(&self, value: &str) -> Result<()> {
        let normalized = value.trim();
        if self.personal_api_key().await? == normalized {
            return Ok(());
        }
        if normalized.is_empty() {
            self.secure.remove(&self.secure_api_key()).await?;
        } else {
            self.secure.put(&self.secure_api_key(), normalized).await?;
        }
        self.invalidate_metadata().await;
        Ok(())
    }

    pub async fn set_enabled(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_ENABLED, value).await
    }

    pub async fn set_language(&self, value: &str) -> Result<()> {
        let normalized = normalize_language(Some(value));
        self.kv.put(&self.kv_key(KEY_LANGUAGE), &normalized).await?;
        Ok(())
    }

    pub async fn set_use_trailers(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_TRAILERS, value).await
    }

    pub async fn set_use_artwork(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_ARTWORK, value).await
    }

    pub async fn set_use_basic_info(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_BASIC_INFO, value).await
    }

    pub async fn set_use_details(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_DETAILS, value).await
    }

    pub async fn set_use_credits(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_CREDITS, value).await
    }

    pub async fn set_use_productions(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_PRODUCTIONS, value).await
    }

    pub async fn set_use_networks(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_NETWORKS, value).await
    }

    pub async fn set_use_episodes(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_EPISODES, value).await
    }

    pub async fn set_use_season_posters(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_SEASON_POSTERS, value).await
    }

    pub async fn set_use_more_like_this(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_MORE_LIKE_THIS, value).await
    }

    pub async fn set_use_collections(&self, value: bool) -> Result<()> {
        self.save_bool(KEY_USE_COLLECTIONS, value).await
    }

    /// `exportToSyncPayload` port: stored fields only, typed
    /// values; the API key is never exported.
    pub async fn export_to_sync_payload(&self) -> Result<Value> {
        let mut out = serde_json::Map::new();
        for key in SYNC_BOOL_KEYS {
            if let Some(value) = self.load_bool(key).await? {
                out.insert(key.to_string(), encode_sync_boolean(value));
            }
        }
        if let Some(language) = self.kv.get(&self.kv_key(KEY_LANGUAGE)).await? {
            out.insert(KEY_LANGUAGE.to_string(), encode_sync_string(&language));
        }
        Ok(Value::Object(out))
    }

    /// `replaceFromSyncPayload` port: removes every sync key,
    /// then applies typed entries present in the payload.
    /// `tmdb_api_key` in the payload is ignored, and the
    /// SecureStore key is never read or written here.
    ///
    /// Atomic: the apply runs as ONE storage transaction
    /// (`KeyValueStore::transact`, BL-5), so on atomic backends
    /// (Memory/JsonFile/Sqlite/Rehydrating — production uses
    /// JsonFile behind RehydratingStore) a crash mid-apply
    /// leaves either the complete old or the complete new
    /// state. The pre-apply snapshot below additionally rolls
    /// back cleanly on runtime write failures for
    /// sequential-default backends (best-effort restore;
    /// tested with a fail-once kv).
    pub async fn replace_from_sync_payload(&self, payload: &Value) -> Result<()> {
        let mut backup: Vec<(&str, Option<String>)> =
            Vec::with_capacity(SYNC_BOOL_KEYS.len() + 1);
        for key in SYNC_BOOL_KEYS.iter().chain(std::iter::once(&KEY_LANGUAGE)) {
            backup.push((key, self.kv.get(&self.kv_key(key)).await?));
        }
        match self.apply_replace(payload).await {
            Ok(()) => Ok(()),
            Err(err) => {
                for (key, old) in backup {
                    let kv_key = self.kv_key(key);
                    match old {
                        Some(value) => {
                            let _ = self.kv.put(&kv_key, &value).await;
                        }
                        None => {
                            let _ = self.kv.remove(&kv_key).await;
                        }
                    }
                }
                Err(err)
            }
        }
    }

    async fn apply_replace(&self, payload: &Value) -> Result<()> {
        // Single storage transaction (BL-5): on backends with an
        // atomic transact (Memory/JsonFile/Sqlite/Rehydrating) a
        // crash mid-apply leaves the complete old or complete
        // new state; sequential-default backends still roll back
        // via the caller's backup on a runtime error.
        let mut removals: Vec<String> = Vec::with_capacity(SYNC_BOOL_KEYS.len() + 1);
        for key in SYNC_BOOL_KEYS.iter().chain(std::iter::once(&KEY_LANGUAGE)) {
            removals.push(self.kv_key(key));
        }
        let mut puts: Vec<(String, String)> = Vec::new();
        for key in SYNC_BOOL_KEYS {
            if let Some(value) = decode_sync_boolean(payload, key) {
                puts.push((self.kv_key(key), if value { "true" } else { "false" }.to_string()));
            }
        }
        if let Some(language) = decode_sync_string(payload, KEY_LANGUAGE) {
            puts.push((self.kv_key(KEY_LANGUAGE), language));
        }
        self.kv.transact(&removals, &puts).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_storage::{import_legacy_dir, InMemorySecureStore, MemoryStore, StoreError};

    const BUNDLED: &str = "bundled-key-sentinel";
    const PERSONAL: &str = "personal-key-sentinel";

    struct Stores {
        kv: Arc<dyn KeyValueStore>,
        secure: Arc<dyn SecureStore>,
    }

    fn stores() -> Stores {
        let kv: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        Stores { kv, secure }
    }

    fn make_repo(kv: &Arc<dyn KeyValueStore>, secure: &Arc<dyn SecureStore>) -> TmdbSettingsRepository {
        TmdbSettingsRepository::new(kv.clone(), secure.clone(), 1, BUNDLED.to_string())
    }

    /// Kotlin test: enrichment enabled without a personal key
    /// uses the bundled key; export carries no api key.
    #[tokio::test]
    async fn enabled_without_personal_key_uses_bundled() {
        let s = stores();
        let repo = make_repo(&s.kv, &s.secure);
        assert!(!repo.snapshot().await.unwrap().enabled);

        repo.set_enabled(true).await.unwrap();
        let snap = repo.snapshot().await.unwrap();
        assert!(snap.enabled);
        assert_eq!(repo.effective_api_key().await.unwrap(), BUNDLED);
        let export = repo.export_to_sync_payload().await.unwrap();
        assert!(export.get("tmdb_api_key").is_none(), "{export}");
    }

    /// Kotlin test: saved personal key overrides bundled, is
    /// trimmed, survives reload, never exported.
    #[tokio::test]
    async fn personal_key_overrides_bundled_and_survives_reload() {
        let s = stores();
        let repo = make_repo(&s.kv, &s.secure);
        repo.set_api_key("  personal-key-sentinel  ").await.unwrap();

        let repo2 = make_repo(&s.kv, &s.secure);
        assert_eq!(repo2.personal_api_key().await.unwrap(), PERSONAL);
        assert_eq!(repo2.effective_api_key().await.unwrap(), PERSONAL);
        assert!(!repo2.snapshot().await.unwrap().enabled);
        let export = repo2.export_to_sync_payload().await.unwrap();
        assert!(export.get("tmdb_api_key").is_none());
        assert!(!export.to_string().contains(PERSONAL));
    }

    /// Kotlin test: clearing the personal key restores the
    /// bundled key without disabling enrichment.
    #[tokio::test]
    async fn clearing_key_restores_bundled() {
        let s = stores();
        let repo = make_repo(&s.kv, &s.secure);
        repo.set_enabled(true).await.unwrap();
        repo.set_api_key(PERSONAL).await.unwrap();
        repo.set_api_key("  ").await.unwrap();

        assert_eq!(repo.personal_api_key().await.unwrap(), "");
        assert_eq!(repo.effective_api_key().await.unwrap(), BUNDLED);
        assert!(repo.snapshot().await.unwrap().enabled);
    }

    /// Kotlin test: a synced payload's tmdb_api_key is ignored;
    /// replace preserves the local key override (even an empty
    /// replace payload).
    #[tokio::test]
    async fn sync_replace_ignores_remote_key_and_preserves_local() {
        let s = stores();
        let repo = make_repo(&s.kv, &s.secure);
        repo.set_api_key("local-key-sentinel").await.unwrap();

        repo.replace_from_sync_payload(&json!({
            "tmdb_enabled": encode_sync_boolean(true),
            "tmdb_api_key": encode_sync_string("remote-key"),
        }))
        .await
        .unwrap();
        let snap = repo.snapshot().await.unwrap();
        assert!(snap.enabled);
        assert_eq!(repo.personal_api_key().await.unwrap(), "local-key-sentinel");
        assert_eq!(repo.effective_api_key().await.unwrap(), "local-key-sentinel");
        let export = repo.export_to_sync_payload().await.unwrap();
        assert!(export.get("tmdb_api_key").is_none());
        assert!(!export.to_string().contains("local-key-sentinel"));

        repo.replace_from_sync_payload(&json!({})).await.unwrap();
        assert_eq!(repo.effective_api_key().await.unwrap(), "local-key-sentinel");
        assert!(!repo.snapshot().await.unwrap().enabled);

        repo.set_enabled(false).await.unwrap();
        assert!(!repo.snapshot().await.unwrap().enabled);
    }

    /// The key appears in no kv entry (key or value), no
    /// snapshot Debug output, and no error string.
    #[tokio::test]
    async fn key_never_reaches_kv_snapshot_debug_or_errors() {
        let s = stores();
        let repo = make_repo(&s.kv, &s.secure);
        repo.set_enabled(true).await.unwrap();
        repo.set_language(" fr_FR ").await.unwrap();
        repo.set_api_key(PERSONAL).await.unwrap();

        for key in s.kv.keys().await.unwrap() {
            assert!(!key.contains("tmdb_api_key"), "kv key leaks api key name: {key}");
            let value = s.kv.get(&key).await.unwrap().unwrap_or_default();
            assert!(!value.contains(PERSONAL), "kv value leaks key at {key}");
        }
        let snap = repo.snapshot().await.unwrap();
        assert!(!format!("{snap:?}").contains(PERSONAL));
        assert_eq!(snap.language, "fr-FR");

        // Error path: failing SecureStore must not echo the key.
        struct FailingSecure;
        #[async_trait::async_trait]
        impl SecureStore for FailingSecure {
            async fn get(&self, _key: &str) -> ruvio_storage::StoreResult<Option<String>> {
                Err(StoreError::Secure("vault unavailable".to_string()))
            }
            async fn put(&self, _key: &str, _value: &str) -> ruvio_storage::StoreResult<()> {
                Err(StoreError::Secure("vault unavailable".to_string()))
            }
            async fn remove(&self, _key: &str) -> ruvio_storage::StoreResult<()> {
                Err(StoreError::Secure("vault unavailable".to_string()))
            }
            async fn clear_all(&self, _keys: &[&str]) -> ruvio_storage::StoreResult<()> {
                Err(StoreError::Secure("vault unavailable".to_string()))
            }
        }
        let failing =
            TmdbSettingsRepository::new(s.kv.clone(), Arc::new(FailingSecure), 1, BUNDLED.into());
        let err = failing.set_api_key(PERSONAL).await.unwrap_err();
        assert!(!err.to_string().contains(PERSONAL), "{err}");
        let err = failing.effective_api_key().await.unwrap_err();
        assert!(!err.to_string().contains(PERSONAL), "{err}");
        assert!(!err.to_string().contains(BUNDLED), "{err}");
    }

    /// Importer round-trip (design §3.1): legacy
    /// `nuvio_tmdb_settings` import lands the key in SecureStore
    /// under the exact name the repository reads, and the
    /// non-secret fields in kv under `settings_tmdb_*_<pid>`.
    #[tokio::test]
    async fn importer_round_trip_places_key_only_in_secure_store() {
        let dir = std::env::temp_dir().join(format!(
            "ruvio-tmdb-import-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nuvio_tmdb_settings.json"),
            r#"{"tmdb_enabled_1": true, "tmdb_api_key_1": "legacy-personal-key", "tmdb_language_1": "pt_BR", "tmdb_use_trailers_1": false}"#,
        )
        .unwrap();

        let kv: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        let report = import_legacy_dir(&dir, kv.as_ref(), secure.as_ref())
            .await
            .unwrap();
        assert!(report.secret_keys >= 1, "{report:?}");

        // Exact importer names.
        assert_eq!(
            secure.get("tmdb_api_key_1").await.unwrap().as_deref(),
            Some("legacy-personal-key")
        );
        assert_eq!(
            kv.get("settings_tmdb_enabled_1").await.unwrap().as_deref(),
            Some("true")
        );
        assert_eq!(
            kv.get("settings_tmdb_language_1").await.unwrap().as_deref(),
            Some("pt_BR")
        );
        assert_eq!(
            kv.get("settings_tmdb_use_trailers_1").await.unwrap().as_deref(),
            Some("false")
        );
        for key in kv.keys().await.unwrap() {
            assert!(!key.contains("tmdb_api_key"), "kv must not hold the api key: {key}");
            let value = kv.get(&key).await.unwrap().unwrap_or_default();
            assert!(!value.contains("legacy-personal-key"), "kv leaks key at {key}");
        }

        // The repository reads the imported state verbatim.
        let repo = TmdbSettingsRepository::new(kv.clone(), secure.clone(), 1, BUNDLED.into());
        let snap = repo.snapshot().await.unwrap();
        assert!(snap.enabled);
        assert_eq!(snap.language, "pt-BR");
        assert!(!snap.use_trailers);
        assert!(snap.use_artwork);
        assert_eq!(repo.effective_api_key().await.unwrap(), "legacy-personal-key");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn language_normalization_matches_kotlin() {
        assert_eq!(normalize_language(None), "");
        assert_eq!(normalize_language(Some("  pt_BR ")), "pt-BR");
        assert_eq!(normalize_language(Some("   ")), "");
        assert_eq!(normalize_language(Some("en")), "en");

        assert_eq!(normalize_tmdb_language(None), "en");
        assert_eq!(normalize_tmdb_language(Some("")), "en");
        assert_eq!(normalize_tmdb_language(Some(" pt_BR ")), "pt-BR");
        assert_eq!(normalize_tmdb_language(Some("PT-br")), "pt-BR");
        assert_eq!(normalize_tmdb_language(Some("EN")), "en");
        assert_eq!(normalize_tmdb_language(Some("es-419")), "es-MX");
        assert_eq!(normalize_tmdb_language(Some("zh-Hans-CN")), "zh-hans-cn");
    }

    /// Ported from TmdbAgeRatingsTest.kt.
    #[test]
    fn preferred_age_rating_regions_match_kotlin_tests() {
        assert_eq!(preferred_age_rating_regions("fr"), ["FR", "US", "GB"]);
        assert_eq!(preferred_age_rating_regions("de"), ["DE", "US", "GB"]);
        assert_eq!(preferred_age_rating_regions("pt"), ["PT", "US", "GB"]);
        assert_eq!(preferred_age_rating_regions("nb"), ["NO", "US", "GB"]);
        assert_eq!(preferred_age_rating_regions("fr-CA"), ["CA", "US", "GB"]);
        assert_eq!(preferred_age_rating_regions("pt-BR"), ["BR", "US", "GB"]);
        assert_eq!(preferred_age_rating_regions("en-GB"), ["GB", "US"]);
        assert_eq!(preferred_age_rating_regions("en-US"), ["US", "GB"]);
        assert_eq!(preferred_age_rating_regions("xx"), ["US", "GB"]);
        assert_eq!(preferred_age_rating_regions(""), ["US", "GB"]);
    }

    /// A write failure mid-replace rolls back to the
    /// pre-replace state (atomic replace).
    #[tokio::test]
    async fn sync_replace_failure_midway_rolls_back() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        /// kv double delegating to MemoryStore but failing
        /// exactly one write after `succeed_writes` successes.
        struct FailOnceKv {
            inner: MemoryStore,
            succeed_writes: AtomicUsize,
            failed: AtomicBool,
        }

        impl FailOnceKv {
            async fn gate_write(&self) -> ruvio_storage::StoreResult<()> {
                if self.failed.load(Ordering::SeqCst) {
                    return Ok(());
                }
                if self.succeed_writes.fetch_sub(1, Ordering::SeqCst) == 0 {
                    self.failed.store(true, Ordering::SeqCst);
                    return Err(StoreError::Io(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "injected write failure",
                    )));
                }
                Ok(())
            }
        }

        #[async_trait::async_trait]
        impl KeyValueStore for FailOnceKv {
            async fn get(&self, key: &str) -> ruvio_storage::StoreResult<Option<String>> {
                self.inner.get(key).await
            }
            async fn put(&self, key: &str, value: &str) -> ruvio_storage::StoreResult<()> {
                self.gate_write().await?;
                self.inner.put(key, value).await
            }
            async fn remove(&self, key: &str) -> ruvio_storage::StoreResult<()> {
                self.gate_write().await?;
                self.inner.remove(key).await
            }
            async fn clear(&self) -> ruvio_storage::StoreResult<()> {
                self.inner.clear().await
            }
            async fn keys(&self) -> ruvio_storage::StoreResult<Vec<String>> {
                self.inner.keys().await
            }
        }

        let inner = MemoryStore::new();
        // Seed importer-style state directly (bypassing the gate).
        inner.put("settings_tmdb_enabled_1", "true").await.unwrap();
        inner.put("settings_tmdb_language_1", "fr").await.unwrap();
        inner.put("settings_tmdb_use_trailers_1", "false").await.unwrap();
        inner.put("settings_unrelated_1", "keep").await.unwrap();

        // Fail on the 3rd write (midway through the removes).
        let kv: Arc<dyn KeyValueStore> = Arc::new(FailOnceKv {
            inner,
            succeed_writes: AtomicUsize::new(2),
            failed: AtomicBool::new(false),
        });
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        let failing =
            TmdbSettingsRepository::new(kv.clone(), secure.clone(), 1, BUNDLED.into());
        let before = failing.snapshot().await.unwrap();

        let err = failing
            .replace_from_sync_payload(&json!({
                "tmdb_enabled": encode_sync_boolean(false),
                "tmdb_language": encode_sync_string("de"),
                "tmdb_use_trailers": encode_sync_boolean(true),
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("injected write failure"), "{err}");

        // Storage is exactly as before the failed replace.
        assert_eq!(failing.snapshot().await.unwrap(), before);
        assert_eq!(
            kv.get("settings_tmdb_enabled_1").await.unwrap().as_deref(),
            Some("true")
        );
        assert_eq!(
            kv.get("settings_tmdb_language_1").await.unwrap().as_deref(),
            Some("fr")
        );
        assert_eq!(
            kv.get("settings_unrelated_1").await.unwrap().as_deref(),
            Some("keep")
        );
        assert_eq!(kv.keys().await.unwrap().len(), 4, "no keys added or lost");
    }

    /// BL-4: clearing one profile's key (profile deletion)
    /// leaves other profiles' keys intact, and the reused
    /// profile id starts with no key (bundled fallback).
    #[tokio::test]
    async fn profile_deletion_clearing_is_profile_scoped_and_reused_id_starts_empty() {
        let s = stores();
        s.secure.put("tmdb_api_key_1", PERSONAL).await.unwrap();
        s.secure.put("tmdb_api_key_2", "other-key").await.unwrap();

        ruvio_storage::clear_tmdb_api_key(s.secure.as_ref(), 1).await.unwrap();

        let repo1 = make_repo(&s.kv, &s.secure);
        assert_eq!(repo1.personal_api_key().await.unwrap(), "");
        assert_eq!(repo1.effective_api_key().await.unwrap(), BUNDLED);
        let repo2 = TmdbSettingsRepository::new(
            s.kv.clone(),
            s.secure.clone(),
            2,
            BUNDLED.to_string(),
        );
        assert_eq!(repo2.personal_api_key().await.unwrap(), "other-key");
        assert_eq!(repo2.effective_api_key().await.unwrap(), "other-key");
    }

    #[tokio::test]
    async fn snapshot_defaults_and_stored_blank_language() {
        let s = stores();
        let repo = make_repo(&s.kv, &s.secure);
        let snap = repo.snapshot().await.unwrap();
        assert_eq!(snap, TmdbSettings::default());

        // Stored blank language normalizes to "" (Kotlin load rule),
        // distinct from absent (which defaults to "en").
        s.kv.put("settings_tmdb_language_1", "  ").await.unwrap();
        assert_eq!(repo.snapshot().await.unwrap().language, "");
    }

    /// §3.7: a changed personal key fires both injected
    /// invalidation callbacks (details clear + CW clear for
    /// this profile); an unchanged key is a no-op (Kotlin
    /// `setApiKey` early return); clearing to blank counts as
    /// a change.
    #[tokio::test]
    async fn key_change_fires_invalidation_callbacks() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let s = stores();
        let details_calls = Arc::new(AtomicUsize::new(0));
        let cw_calls = Arc::new(AtomicUsize::new(0));
        let cw_profiles = Arc::new(std::sync::Mutex::new(Vec::new()));
        s.kv.put("cw_sentinel", "stale").await.unwrap();
        let repo = make_repo(&s.kv, &s.secure).with_metadata_invalidation_callbacks(
            {
                let calls = details_calls.clone();
                Arc::new(move |_pid| {
                    let calls = calls.clone();
                    Box::pin(async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                    })
                })
            },
            {
                let calls = cw_calls.clone();
                let profiles = cw_profiles.clone();
                let kv = s.kv.clone();
                Arc::new(move |pid| {
                    let calls = calls.clone();
                    let profiles = profiles.clone();
                    let kv = kv.clone();
                    Box::pin(async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        profiles.lock().unwrap().push(pid);
                        // Async store work: proves the callback
                        // is awaited, not spawned (BL-6).
                        let _ = kv.remove("cw_sentinel").await;
                    })
                })
            },
        );

        // Unchanged (absent -> blank): no write, no callbacks.
        repo.set_api_key("").await.unwrap();
        assert_eq!(details_calls.load(Ordering::SeqCst), 0);
        assert_eq!(cw_calls.load(Ordering::SeqCst), 0);

        // Changed: both fire once, CW with this profile id;
        // the CW callback's async store effect is already
        // visible when set_api_key returns (awaited, BL-6).
        repo.set_api_key(PERSONAL).await.unwrap();
        assert_eq!(details_calls.load(Ordering::SeqCst), 1);
        assert_eq!(cw_calls.load(Ordering::SeqCst), 1);
        assert_eq!(*cw_profiles.lock().unwrap(), vec![1]);
        assert!(s.kv.get("cw_sentinel").await.unwrap().is_none());

        // Same key again (even padded): no-op.
        repo.set_api_key(&format!("  {PERSONAL} ")).await.unwrap();
        assert_eq!(details_calls.load(Ordering::SeqCst), 1);
        assert_eq!(cw_calls.load(Ordering::SeqCst), 1);

        // Clearing counts as a change.
        repo.set_api_key("").await.unwrap();
        assert_eq!(details_calls.load(Ordering::SeqCst), 2);
        assert_eq!(cw_calls.load(Ordering::SeqCst), 2);
        assert_eq!(repo.effective_api_key().await.unwrap(), BUNDLED);
    }


    /// KV wrapper simulating process death after a budget of
    /// write calls: once the budget is spent every write fails
    /// forever (a dead process cannot roll back or continue).
    /// Reads always delegate. Dropping the wrapper + repo and
    /// reopening the inner store models a restart.
    struct CrashKv {
        inner: Arc<dyn KeyValueStore>,
        writes_left: std::sync::atomic::AtomicUsize,
        dead: std::sync::atomic::AtomicBool,
    }

    impl CrashKv {
        fn new(inner: Arc<dyn KeyValueStore>, writes_left: usize) -> Self {
            Self {
                inner,
                writes_left: std::sync::atomic::AtomicUsize::new(writes_left),
                dead: std::sync::atomic::AtomicBool::new(false),
            }
        }
        fn gate(&self) -> ruvio_storage::StoreResult<()> {
            use std::sync::atomic::Ordering;
            if self.dead.load(Ordering::SeqCst) {
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "simulated crash",
                )));
            }
            if self.writes_left.fetch_sub(1, Ordering::SeqCst) == 0 {
                self.dead.store(true, Ordering::SeqCst);
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "simulated crash",
                )));
            }
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl KeyValueStore for CrashKv {
        async fn get(&self, key: &str) -> ruvio_storage::StoreResult<Option<String>> {
            self.inner.get(key).await
        }
        async fn put(&self, key: &str, value: &str) -> ruvio_storage::StoreResult<()> {
            self.gate()?;
            self.inner.put(key, value).await
        }
        async fn remove(&self, key: &str) -> ruvio_storage::StoreResult<()> {
            self.gate()?;
            self.inner.remove(key).await
        }
        async fn clear(&self) -> ruvio_storage::StoreResult<()> {
            self.gate()?;
            self.inner.clear().await
        }
        async fn keys(&self) -> ruvio_storage::StoreResult<Vec<String>> {
            self.inner.keys().await
        }
        async fn transact(
            &self,
            removals: &[String],
            puts: &[(String, String)],
        ) -> ruvio_storage::StoreResult<()> {
            self.gate()?;
            self.inner.transact(removals, puts).await
        }
    }

    fn crash_test_dir(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ruvio-{tag}-crash-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// BL-5: sync replace is crash-atomic. Interrupting the
    /// write partway (simulated process death) and reopening
    /// the file store yields either the complete old state or
    /// the complete new state — never a partial mix. The
    /// SecureStore key is untouched throughout.
    #[tokio::test]
    async fn sync_replace_is_crash_atomic_across_reopen() {
        let dir = crash_test_dir("tmdb");
        let path = dir.join("kv.json");
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        let new_payload = json!({
            "tmdb_enabled": encode_sync_boolean(false),
            "tmdb_language": encode_sync_string("de"),
        });
        let expected_new = json!({
            "tmdb_enabled": encode_sync_boolean(false),
            "tmdb_language": encode_sync_string("de"),
        });

        // Seed the complete OLD state on disk.
        let old_export;
        {
            let store = ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = TmdbSettingsRepository::new(
                Arc::new(store),
                secure.clone(),
                1,
                BUNDLED.into(),
            );
            repo.set_api_key(PERSONAL).await.unwrap();
            repo.set_enabled(true).await.unwrap();
            repo.set_language("fr").await.unwrap();
            old_export = repo.export_to_sync_payload().await.unwrap();
        }

        // Crash BEFORE the transaction write lands.
        {
            let store = ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = TmdbSettingsRepository::new(
                Arc::new(CrashKv::new(Arc::new(store), 0)),
                secure.clone(),
                1,
                BUNDLED.into(),
            );
            assert!(repo.replace_from_sync_payload(&new_payload).await.is_err());
        }
        // Reopen: complete OLD state (or complete new — never partial).
        {
            let store = ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = TmdbSettingsRepository::new(
                Arc::new(store),
                secure.clone(),
                1,
                BUNDLED.into(),
            );
            let reopened = repo.export_to_sync_payload().await.unwrap();
            assert!(
                reopened == old_export || reopened == expected_new,
                "partial state after crash: {reopened}"
            );
            assert_eq!(reopened, old_export);
            assert_eq!(repo.effective_api_key().await.unwrap(), PERSONAL);
        }

        // A replace allowed to land, then reopen: complete NEW state.
        {
            let store = ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = TmdbSettingsRepository::new(
                Arc::new(CrashKv::new(Arc::new(store), 1)),
                secure.clone(),
                1,
                BUNDLED.into(),
            );
            repo.replace_from_sync_payload(&new_payload).await.unwrap();
        }
        {
            let store = ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = TmdbSettingsRepository::new(
                Arc::new(store),
                secure.clone(),
                1,
                BUNDLED.into(),
            );
            assert_eq!(repo.export_to_sync_payload().await.unwrap(), expected_new);
            assert_eq!(repo.effective_api_key().await.unwrap(), PERSONAL);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BL-6 regression: key-change invalidation must run even
    /// when `set_api_key` is driven with NO tokio runtime
    /// current (the pre-fix app wiring spawned the CW clear
    /// via `Handle::try_current` and silently dropped it in
    /// that context, leaving stale snapshots persisted).
    /// Here the futures are driven by a noop-waker poll loop
    /// in a plain `#[test]` — no runtime exists at all. All
    /// futures involved (in-memory stores, callbacks) are
    /// ready on first poll.
    #[test]
    fn key_change_invalidation_runs_without_tokio_runtime() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Poll};

        struct NoopWake;
        impl std::task::Wake for NoopWake {
            fn wake(self: Arc<Self>) {}
        }

        fn block_on_no_runtime<F: Future>(future: F) -> F::Output {
            let waker = std::task::Waker::from(Arc::new(NoopWake));
            let mut cx = Context::from_waker(&waker);
            let mut pinned = std::pin::pin!(future);
            loop {
                match pinned.as_mut().poll(&mut cx) {
                    Poll::Ready(value) => return value,
                    Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let s = stores();
        let cw_calls = Arc::new(AtomicUsize::new(0));
        block_on_no_runtime(s.kv.put("cw_sentinel", "stale")).unwrap();
        let kv = s.kv.clone();
        let repo = make_repo(&s.kv, &s.secure).with_metadata_invalidation_callbacks(
            Arc::new(|_pid| Box::pin(async {})),
            {
                let calls = cw_calls.clone();
                Arc::new(move |_pid| {
                    let calls = calls.clone();
                    let kv = kv.clone();
                    Box::pin(async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let _ = kv.remove("cw_sentinel").await;
                    })
                })
            },
        );

        block_on_no_runtime(repo.set_api_key(PERSONAL)).unwrap();

        assert_eq!(cw_calls.load(Ordering::SeqCst), 1);
        assert!(
            block_on_no_runtime(s.kv.get("cw_sentinel")).unwrap().is_none(),
            "CW invalidation effect must land even with no runtime current"
        );
        assert_eq!(
            block_on_no_runtime(repo.effective_api_key()).unwrap(),
            PERSONAL
        );
    }
}
