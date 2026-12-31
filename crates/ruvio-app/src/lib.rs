//! Ruvio application composition root.
//!
//! One [`RuvioApp`] owns the whole backend service graph (storage, HTTP,
//! Supabase, auth, profiles, plugins, Usenet indexer state, TMDB, addons).
//! Platform shells (desktop UI, mobile via `ruvio-ffi`, tests) open an app
//! once and share it; services inside the crates stay independently usable.
//!
//! Secure storage: the platform should inject a keychain-backed
//! [`SecureStore`]; [`FileSecureStore`] is the portable fallback (a JSON
//! file with owner-only permissions where the OS supports them). It is NOT
//! encrypted at rest — see docs/rust-port-gaps.md.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use futures_util::FutureExt;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use ruvio_addons::AddonHttpClient;
use ruvio_auth::{AuthRepository, AuthStorage};
use ruvio_config::{app_user_agent, ServerConfiguration};
use ruvio_metadata::TmdbClient;
use ruvio_net::HttpCore;
use ruvio_plugins::PluginRepository;
use ruvio_profiles::ProfileRepository;
use ruvio_storage::{
    JsonFileStore, KeyValueStore, LocalAccountDataCleaner, SecureStore, StoreResult,
};
use ruvio_supabase::SupabaseClient;
use ruvio_usenet::NewznabIndexerStates;

pub const DEFAULT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How the app is opened (FFI config JSON / desktop settings).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppConfig {
    /// Directory holding the JSON stores. `None` = in-memory (tests/headless).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<PathBuf>,
    /// Custom backend; `None` = official configuration from runtime configs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerConfiguration>,
    /// Version string for the User-Agent (`Ruvio/<version> …`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// Plugin platform tag (`android`, `ios`, `desktop`, …) for scraper gating.
    #[serde(default = "default_platform")]
    pub platform: String,
}

fn default_platform() -> String {
    "desktop".to_string()
}

/// File-backed secure store fallback (owner-only file where supported).
pub struct FileSecureStore {
    path: PathBuf,
    entries: RwLock<std::collections::BTreeMap<String, String>>,
}

impl FileSecureStore {
    pub async fn open(path: PathBuf) -> StoreResult<Self> {
        let mut entries = std::collections::BTreeMap::new();
        if let Ok(text) = tokio::fs::read_to_string(&path).await {
            if let Ok(parsed) = serde_json::from_str::<std::collections::BTreeMap<String, String>>(&text) {
                entries = parsed;
            }
        }
        Ok(Self { path, entries: RwLock::new(entries) })
    }

    async fn persist(&self) -> StoreResult<()> {
        let snapshot = self.entries.read().await.clone();
        let text = serde_json::to_string(&snapshot)?;
        if let Some(parent) = self.path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = self.path.with_extension("tmp");
        tokio::fs::write(&tmp, &text).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await;
        }
        tokio::fs::rename(&tmp, &self.path).await?;
        Ok(())
    }
}

#[async_trait]
impl SecureStore for FileSecureStore {
    async fn get(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self.entries.read().await.get(key).cloned())
    }

    async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
        self.entries.write().await.insert(key.to_string(), value.to_string());
        self.persist().await
    }

    async fn remove(&self, key: &str) -> StoreResult<()> {
        self.entries.write().await.remove(key);
        self.persist().await
    }

    async fn clear_all(&self, keys: &[&str]) -> StoreResult<()> {
        {
            let mut entries = self.entries.write().await;
            for key in keys {
                entries.remove(*key);
            }
        }
        self.persist().await
    }
}

/// The wired backend. Cheap to share behind an `Arc`.
pub struct RuvioApp {
    pub configs: ruvio_config::RuntimeConfigs,
    pub http: HttpCore,
    pub supabase: SupabaseClient,
    pub store: Arc<dyn KeyValueStore>,
    pub secure: Arc<dyn SecureStore>,
    pub auth_storage: Arc<AuthStorage>,
    pub auth: AuthRepository,
    pub profiles: ProfileRepository,
    pub addons_http: AddonHttpClient,
    pub tmdb: TmdbClient,
    pub plugins: PluginRepository,
    pub usenet_states: NewznabIndexerStates,
    pub app_version: String,
}

impl RuvioApp {
    /// Open against disk stores (or memory when `data_dir` is `None`).
    pub async fn open(config: AppConfig) -> Result<Self> {
        let configs = ruvio_config::RuntimeConfigs::from_env();
        let server = config.server.clone().unwrap_or_else(|| configs.official_configuration());
        let version = config.app_version.clone().unwrap_or_else(|| DEFAULT_APP_VERSION.to_string());
        let user_agent = app_user_agent(&version);
        let http = HttpCore::new(server, user_agent).map_err(|e| anyhow!("{e}"))?;

        let (store, secure): (Arc<dyn KeyValueStore>, Arc<dyn SecureStore>) = match &config.data_dir {
            Some(dir) => {
                tokio::fs::create_dir_all(dir).await?;
                let store = Arc::new(JsonFileStore::open(dir.join("ruvio-kv.json")).await?);
                let secure = Arc::new(FileSecureStore::open(dir.join("ruvio-secure.json")).await?);
                (store, secure)
            }
            None => (
                Arc::new(ruvio_storage::MemoryStore::new()),
                Arc::new(InMemorySecureStore::default()),
            ),
        };

        // Account wipe hook: same prefixes as Kotlin's LocalAccountDataCleaner.
        let wipe_store = store.clone();
        let wipe_secure = secure.clone();
        let wipe_hook: ruvio_auth::AccountWipeHook = Arc::new(move || {
            let store = wipe_store.clone();
            let secure = wipe_secure.clone();
            async move {
                LocalAccountDataCleaner::new().wipe(store.as_ref()).await?;
                secure.clear_all(&["supabase_session"]).await?;
                Ok(())
            }
            .boxed()
        });

        let auth_storage = Arc::new(AuthStorage::new(secure.clone(), store.clone()));
        let auth = AuthRepository::new(http.clone(), auth_storage.clone(), wipe_hook);
        let supabase = SupabaseClient::new(http.clone());
        let profiles = ProfileRepository::new(supabase.clone(), store.clone());
        let usenet_states = NewznabIndexerStates::load(store.clone()).await;
        let tmdb_api_key = configs.tmdb_api_key.clone();

        Ok(Self {
            configs,
            http,
            supabase,
            store: store.clone(),
            secure,
            auth_storage,
            auth,
            profiles,
            addons_http: AddonHttpClient::new(),
            tmdb: TmdbClient::new(tmdb_api_key),
            plugins: PluginRepository::new(store.clone(), config.platform.clone()),
            usenet_states,
            app_version: version,
        })
    }

    /// In-memory app (tests, scripting). TMDB key comes from the environment.
    pub async fn in_memory() -> Result<Self> {
        let mut config = AppConfig::default();
        config.app_version = Some(DEFAULT_APP_VERSION.to_string());
        let mut app = Self::open(config).await?;
        let key = std::env::var("TMDB_API_KEY").unwrap_or_else(|_| app.configs.tmdb_api_key.clone());
        app.tmdb = TmdbClient::new(key);
        Ok(app)
    }

    /// Replace the TMDB client once a key is known (settings / env).
    pub fn with_tmdb_key(&mut self, api_key: String) {
        self.tmdb = TmdbClient::new(api_key);
    }

    /// JSON summary for diagnostics / FFI `app_info`.
    pub fn info_json(&self) -> serde_json::Value {
        serde_json::json!({
            "version": self.app_version,
            "backend": self.http.configuration().normalized_backend_url(),
            "customServer": self.http.configuration().is_custom,
            "tmdbKeyConfigured": !self.configs.tmdb_api_key.is_empty(),
        })
    }

    /// Sanity check that required services respond to local calls.
    pub async fn health(&self) -> Result<serde_json::Value> {
        if self.store.get("__health__").await.is_err() {
            bail!("kv store unreachable");
        }
        Ok(self.info_json())
    }
}

/// In-memory secure store for headless/test opens.
#[derive(Default)]
pub struct InMemorySecureStore {
    entries: RwLock<std::collections::BTreeMap<String, String>>,
}

#[async_trait]
impl SecureStore for InMemorySecureStore {
    async fn get(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self.entries.read().await.get(key).cloned())
    }

    async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
        self.entries.write().await.insert(key.to_string(), value.to_string());
        Ok(())
    }

    async fn remove(&self, key: &str) -> StoreResult<()> {
        self.entries.write().await.remove(key);
        Ok(())
    }

    async fn clear_all(&self, keys: &[&str]) -> StoreResult<()> {
        let mut entries = self.entries.write().await;
        for key in keys {
            entries.remove(*key);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn in_memory_app_opens() {
        let app = RuvioApp::in_memory().await.unwrap();
        let info = app.info_json();
        assert_eq!(info["version"], DEFAULT_APP_VERSION);
    }
}
