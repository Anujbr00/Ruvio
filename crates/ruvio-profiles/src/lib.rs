//! Profiles (Nubio account-scoped).
//!
//! Ports `features/profiles/ProfileRepository.kt` +
//! `core/sync/ProfileSettingsSync.kt` platform value:
//! - `sync_pull_profiles` / `sync_push_profiles` (p_client_max_profiles=6)
//! - `sync_delete_profile_data` (p_profile_id = profile index)
//! - `verify_profile_pin` / `set_profile_pin` / `clear_profile_pin` /
//!   `clear_profile_pin_with_account_password`
//! - `sync_pull_profile_locks`
//! - `get_avatar_catalog` / `get_member_profile_avatar_catalog`
//! - `sync_pull_profile_settings_blob` / `sync_push_profile_settings_blob`
//!   (p_platform = "mobile")
//!
//! PIN verification is server-side (RPC). Locally we only cache the
//! "unlocked until" marker (ProfilePinCache.kt) in KV storage; the PIN
//! itself is never stored. Kotlin's platform `ProfilePinCrypto` (Keystore/
//! Keychain AES) remains the platform layer's job in the UI phase.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::RwLock;

use ruvio_models::*;
use ruvio_storage::{profile_scoped_key, KeyValueStore, SecureStore};
use ruvio_supabase::SupabaseClient;

pub const MOBILE_SYNC_PLATFORM: &str = "mobile";
const KEY_ACTIVE_PROFILE_INDEX: &str = "active_profile_index";
const KEY_PIN_CACHE: &str = "profile_pin_cache";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PinCacheEntry {
    profile_index: i64,
    unlocked_until_epoch_ms: i64,
}

pub struct ProfileRepository {
    supabase: SupabaseClient,
    store: std::sync::Arc<dyn KeyValueStore>,
    secure: Option<std::sync::Arc<dyn SecureStore>>,
    state: RwLock<ProfileState>,
    active_index: RwLock<i64>,
}

impl ProfileRepository {
    pub fn new(supabase: SupabaseClient, store: std::sync::Arc<dyn KeyValueStore>) -> Self {
        Self {
            supabase,
            store,
            secure: None,
            state: RwLock::new(ProfileState::default()),
            active_index: RwLock::new(1),
        }
    }

    /// Attach the SecureStore so profile deletion can clear the
    /// profile's TMDB API key (BL-4 divergence — see
    /// `ruvio_storage::clear_tmdb_api_key`).
    pub fn with_secure_store(mut self, secure: std::sync::Arc<dyn SecureStore>) -> Self {
        self.secure = Some(secure);
        self
    }

    pub fn state(&self) -> ProfileState {
        self.state.read().unwrap().clone()
    }

    pub fn active_profile_id(&self) -> i64 {
        *self.active_index.read().unwrap()
    }

    pub async fn load_active_index(&self) -> i64 {
        if let Ok(Some(raw)) = self.store.get(KEY_ACTIVE_PROFILE_INDEX).await {
            if let Ok(v) = raw.trim().parse::<i64>() {
                *self.active_index.write().unwrap() = v;
                return v;
            }
        }
        self.active_profile_id()
    }

    pub async fn set_active_index(&self, index: i64) -> Result<()> {
        *self.active_index.write().unwrap() = index;
        self.store.put(KEY_ACTIVE_PROFILE_INDEX, &index.to_string()).await.map_err(anyhow::Error::from)?;
        let mut st = self.state.write().unwrap();
        st.active_profile = st.profiles.iter().find(|p| p.profile_index == index).cloned();
        st.has_ever_selected_profile = true;
        Ok(())
    }

    /// Profile-scoped storage key helper (ProfileScopedKey.of).
    pub fn scoped_key(&self, base_key: &str) -> String {
        profile_scoped_key(base_key, &self.active_profile_id().to_string())
    }

    pub async fn pull_profiles(&self) -> Result<Vec<NuvioProfile>> {
        let value = self.supabase.rpc_empty("sync_pull_profiles").await?;
        let profiles = decode_profiles(&value);
        let active = self.active_profile_id();
        let mut st = self.state.write().unwrap();
        st.profiles = profiles.clone();
        st.active_profile = profiles.iter().find(|p| p.profile_index == active).cloned();
        st.is_loaded = true;
        Ok(profiles)
    }

    pub async fn push_profiles(&self, profiles: &[NuvioProfile]) -> Result<()> {
        let payload: Vec<Value> = profiles.iter().map(|p| profile_push_json(p)).collect();
        self.supabase
            .rpc(
                "sync_push_profiles",
                json!({
                    "p_client_max_profiles": MAX_PROFILES,
                    "p_profiles": payload,
                }),
            )
            .await?;
        Ok(())
    }

    /// Create a profile client-side (limit enforced), then push.
    pub async fn create_profile(&self, name: &str, avatar_color_hex: &str, signed_in: bool) -> Result<ProfileCreationResult> {
        if !signed_in {
            return Ok(ProfileCreationResult::SignInRequired);
        }
        let mut profiles = self.state.read().unwrap().profiles.clone();
        if profiles.len() >= MAX_PROFILES {
            return Ok(ProfileCreationResult::LimitReached);
        }
        let next_index = profiles.iter().map(|p| p.profile_index).max().unwrap_or(0) + 1;
        profiles.push(NuvioProfile {
            profile_index: next_index,
            name: name.to_string(),
            avatar_color_hex: avatar_color_hex.to_string(),
            ..Default::default()
        });
        match self.push_profiles(&profiles).await {
            Ok(()) => {
                self.state.write().unwrap().profiles = profiles;
                Ok(ProfileCreationResult::Created)
            }
            Err(_) => Ok(ProfileCreationResult::Failed),
        }
    }

    pub async fn delete_profile_data(&self, profile_index: i64) -> Result<()> {
        self.supabase
            .rpc("sync_delete_profile_data", json!({ "p_profile_id": profile_index }))
            .await?;
        // BL-4 divergence from Kotlin: clear the deleted
        // profile's TMDB API key from SecureStore locally too
        // (only after the remote delete succeeded; other
        // profiles' keys are untouched).
        self.clear_profile_tmdb_api_key(profile_index).await?;
        // Phase 5 step 3 acceptance check: also clear the deleted
        // profile's debrid API keys and pending device-
        // authorization payloads from SecureStore, so they do not
        // persist or get inherited by a reused profile index.
        self.clear_profile_debrid_secrets(profile_index).await?;
        Ok(())
    }

    async fn clear_profile_tmdb_api_key(&self, profile_index: i64) -> Result<()> {
        if let Some(secure) = &self.secure {
            ruvio_storage::clear_tmdb_api_key(secure.as_ref(), profile_index).await?;
        }
        Ok(())
    }

    async fn clear_profile_debrid_secrets(&self, profile_index: i64) -> Result<()> {
        if let Some(secure) = &self.secure {
            ruvio_storage::clear_debrid_profile_secrets(secure.as_ref(), profile_index)
                .await?;
        }
        Ok(())
    }

    pub async fn verify_pin(&self, profile_index: i64, pin: &str) -> Result<PinVerifyResult> {
        let value = self
            .supabase
            .rpc(
                "verify_profile_pin",
                json!({ "p_profile_id": profile_index, "p_pin": pin }),
            )
            .await?;
        let result = decode_pin_result(&value);
        if result.unlocked {
            self.cache_unlocked(profile_index).await;
        }
        Ok(result)
    }

    pub async fn set_pin(&self, profile_index: i64, pin: &str, current_pin: Option<&str>) -> Result<()> {
        let mut params = json!({ "p_profile_id": profile_index, "p_pin": pin });
        if let Some(current) = current_pin {
            params["p_current_pin"] = json!(current);
        }
        self.supabase.rpc("set_profile_pin", params).await?;
        self.cache_unlocked(profile_index).await;
        Ok(())
    }

    pub async fn clear_pin(&self, profile_index: i64, current_pin: Option<&str>) -> Result<()> {
        let mut params = json!({ "p_profile_id": profile_index });
        if let Some(current) = current_pin {
            params["p_current_pin"] = json!(current);
        }
        self.supabase.rpc("clear_profile_pin", params).await?;
        self.clear_pin_cache().await;
        Ok(())
    }

    pub async fn clear_pin_with_account_password(&self, profile_index: i64, account_password: &str) -> Result<()> {
        self.supabase
            .rpc(
                "clear_profile_pin_with_account_password",
                json!({ "p_account_password": account_password, "p_profile_id": profile_index }),
            )
            .await?;
        self.clear_pin_cache().await;
        Ok(())
    }

    /// Locked profile indexes from the server (sync_pull_profile_locks).
    pub async fn pull_profile_locks(&self) -> Result<Vec<i64>> {
        let value = self.supabase.rpc_empty("sync_pull_profile_locks").await?;
        Ok(decode_index_list(&value))
    }

    /// Avatar catalogs (free + member). `member_only` items need membership.
    pub async fn avatar_catalog(&self, member: bool) -> Result<Vec<AvatarCatalogItem>> {
        let name = if member { "get_member_profile_avatar_catalog" } else { "get_avatar_catalog" };
        let value = self.supabase.rpc_empty(name).await?;
        Ok(decode_avatars(&value))
    }

    pub async fn is_pin_cached_unlocked(&self, profile_index: i64) -> bool {
        let entry: Option<PinCacheEntry> = self.store.get_json_value(KEY_PIN_CACHE).await.ok().flatten().and_then(|v| serde_json::from_value(v).ok());
        match entry {
            Some(e) => e.profile_index == profile_index && e.unlocked_until_epoch_ms > chrono::Utc::now().timestamp_millis(),
            None => false,
        }
    }

    async fn cache_unlocked(&self, profile_index: i64) {
        // 15-minute local unlock window (ProfilePinCache semantics).
        let entry = PinCacheEntry {
            profile_index,
            unlocked_until_epoch_ms: chrono::Utc::now().timestamp_millis() + 15 * 60 * 1000,
        };
        if let Ok(value) = serde_json::to_value(&entry) {
            let _ = self.store.put_json_value(KEY_PIN_CACHE, &value).await;
        }
    }

    async fn clear_pin_cache(&self) {
        let _ = self.store.remove(KEY_PIN_CACHE).await;
    }

    /// Pull the mobile settings blob for a profile (raw JSON passthrough —
    /// typed decoding lives with each settings repository in ruvio-app).
    pub async fn pull_settings_blob(&self, profile_index: i64) -> Result<Value> {
        self.supabase
            .rpc(
                "sync_pull_profile_settings_blob",
                json!({ "p_profile_id": profile_index, "p_platform": MOBILE_SYNC_PLATFORM }),
            )
            .await
    }

    pub async fn push_settings_blob(&self, profile_index: i64, settings_json: Value) -> Result<()> {
        self.supabase
            .rpc(
                "sync_push_profile_settings_blob",
                json!({
                    "p_profile_id": profile_index,
                    "p_platform": MOBILE_SYNC_PLATFORM,
                    "p_settings_json": settings_json,
                }),
            )
            .await?;
        Ok(())
    }
}

pub fn avatar_storage_url(backend_url: &str, storage_path: &str) -> String {
    if storage_path.starts_with("https://") || storage_path.starts_with("http://") {
        storage_path.to_string()
    } else {
        format!("{}/storage/v1/object/public/avatars/{}", backend_url.trim_end_matches('/'), storage_path)
    }
}

pub fn profile_push_json(p: &NuvioProfile) -> Value {
    json!({
        "profile_index": p.profile_index,
        "name": p.name,
        "avatar_color_hex": p.avatar_color_hex,
        "uses_primary_addons": p.uses_primary_addons,
        "uses_primary_plugins": p.uses_primary_plugins,
        "avatar_id": p.avatar_id,
        "avatar_url": p.avatar_url,
        "profile_background_id": p.profile_background_id,
        "profile_background_url": p.profile_background_url,
    })
}

pub fn decode_profiles(value: &Value) -> Vec<NuvioProfile> {
    let rows = value.as_array().cloned().unwrap_or_default();
    rows.iter().filter_map(|r| r.as_object()).map(|o| {
        let g_str = |k: &str| o.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        let g_i64 = |k: &str| o.get(k).and_then(|v| v.as_i64());
        let g_bool = |k: &str| o.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        NuvioProfile {
            id: g_str("id").unwrap_or_default(),
            user_id: g_str("user_id").unwrap_or_default(),
            profile_index: g_i64("profile_index").unwrap_or(1),
            name: g_str("name").unwrap_or_default(),
            avatar_color_hex: g_str("avatar_color_hex").unwrap_or_else(|| "#1E88E5".into()),
            avatar_id: g_str("avatar_id"),
            avatar_url: g_str("avatar_url"),
            profile_background_id: g_str("profile_background_id"),
            profile_background_url: g_str("profile_background_url"),
            uses_primary_addons: g_bool("uses_primary_addons"),
            uses_primary_plugins: g_bool("uses_primary_plugins"),
            pin_enabled: g_bool("pin_enabled"),
            pin_locked_until: g_str("pin_locked_until"),
            created_at: g_str("created_at").unwrap_or_default(),
            updated_at: g_str("updated_at").unwrap_or_default(),
        }
    }).collect()
}

fn decode_pin_result(value: &Value) -> PinVerifyResult {
    let row = value.as_array().and_then(|a| a.first()).unwrap_or(value);
    PinVerifyResult {
        unlocked: row.get("unlocked").and_then(|v| v.as_bool()).unwrap_or(false),
        retry_after_seconds: row.get("retry_after_seconds").and_then(|v| v.as_i64()).unwrap_or(0),
        message: row.get("message").and_then(|v| v.as_str()).map(|s| s.to_string()),
    }
}

fn decode_index_list(value: &Value) -> Vec<i64> {
    if let Some(arr) = value.as_array() {
        return arr
            .iter()
            .filter_map(|v| {
                v.as_i64().or_else(|| {
                    v.get("profile_index")
                        .or_else(|| v.get("p_profile_id"))
                        .and_then(|x| x.as_i64())
                })
            })
            .collect();
    }
    if let Some(obj) = value.as_object() {
        if let Some(arr) = obj.get("locked_profile_indexes").and_then(|v| v.as_array()) {
            return arr.iter().filter_map(|v| v.as_i64()).collect();
        }
    }
    Vec::new()
}

fn decode_avatars(value: &Value) -> Vec<AvatarCatalogItem> {
    let rows = value.as_array().cloned().unwrap_or_default();
    rows.iter()
        .filter_map(|r| r.as_object())
        .map(|o| AvatarCatalogItem {
            id: o.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            display_name: o.get("display_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            storage_path: o.get("storage_path").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            category: o.get("category").and_then(|v| v.as_str()).unwrap_or("character").to_string(),
            sort_order: o.get("sort_order").and_then(|v| v.as_i64()).unwrap_or(0),
            is_active: o.get("is_active").and_then(|v| v.as_bool()).unwrap_or(true),
            bg_color: o.get("bg_color").and_then(|v| v.as_str()).map(|s| s.to_string()),
            local_image_url: None,
            member_only: false,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_net::HttpCore;
    use ruvio_storage::InMemorySecureStore;

    fn repo_with_secure(secure: std::sync::Arc<dyn SecureStore>) -> ProfileRepository {
        let configs = ruvio_config::RuntimeConfigs::from_env();
        let http = HttpCore::new(configs.official_configuration(), "ruvio-profiles-test".to_string())
            .expect("http core");
        let supabase = SupabaseClient::new(http);
        ProfileRepository::new(
            supabase,
            std::sync::Arc::new(ruvio_storage::MemoryStore::new()),
        )
        .with_secure_store(secure)
    }

    #[tokio::test]
    async fn profile_deletion_clears_only_that_profiles_tmdb_key() {
        let secure = std::sync::Arc::new(InMemorySecureStore::default());
        secure.put("tmdb_api_key_1", "k1").await.unwrap();
        secure.put("tmdb_api_key_2", "k2").await.unwrap();
        let repo = repo_with_secure(secure.clone());

        repo.clear_profile_tmdb_api_key(1).await.unwrap();

        assert!(secure.get("tmdb_api_key_1").await.unwrap().is_none());
        assert_eq!(secure.get("tmdb_api_key_2").await.unwrap().as_deref(), Some("k2"));
    }

    #[tokio::test]
    async fn profile_deletion_clears_only_that_profiles_debrid_secrets() {
        let secure = std::sync::Arc::new(InMemorySecureStore::default());
        const BASES: [&str; 6] = [
            "debrid_torbox_api_key",
            "debrid_premiumize_api_key",
            "debrid_real_debrid_api_key",
            "debrid_pending_device_authorization_torbox",
            "debrid_pending_device_authorization_premiumize",
            "debrid_pending_device_authorization_realdebrid",
        ];
        for base in BASES {
            for pid in [1, 2] {
                secure
                    .put(&format!("{base}_{pid}"), "v")
                    .await
                    .unwrap();
            }
        }
        secure.put("supabase_session", "s").await.unwrap();
        let repo = repo_with_secure(secure.clone());

        repo.clear_profile_debrid_secrets(1).await.unwrap();

        for base in BASES {
            assert!(
                secure.get(&format!("{base}_1")).await.unwrap().is_none(),
                "{base}_1 must be cleared"
            );
            assert_eq!(
                secure.get(&format!("{base}_2")).await.unwrap().as_deref(),
                Some("v"),
                "{base}_2 must survive"
            );
        }
        assert_eq!(
            secure.get("supabase_session").await.unwrap().as_deref(),
            Some("s")
        );
    }
}
