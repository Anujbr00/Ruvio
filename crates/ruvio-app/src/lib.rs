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

pub use ruvio_storage::{FileSecureStore, InMemorySecureStore};
use ruvio_supabase::SupabaseClient;
use ruvio_usenet::NewznabIndexerStates;

pub const DEFAULT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Install the global tracing subscriber (Phase 2 §1.6: subscriber at
/// the composition root only; libraries only emit). Idempotent: the
/// first call wins, later calls are no-ops, so `RuvioApp::open` (FFI,
/// desktop, tests) may call it freely. `filter` is a
/// `tracing_subscriber` EnvFilter directive (e.g. `"info"`,
/// `"ruvio_sync=debug,info"`); invalid filters fall back to `info`.
/// Never log secrets — pass URL/token-bearing strings through
/// `ruvio_net::redacted` first.
pub fn init_logging(filter: &str) {
    static LOGGING_INIT: std::sync::Once = std::sync::Once::new();
    LOGGING_INIT.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_new(filter)
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .finish();
        let _ = tracing::subscriber::set_global_default(subscriber);
    });
}

/// `init_logging` with the filter from `RUVIO_LOG` (default `info`).
pub fn init_logging_from_env() {
    let filter = std::env::var("RUVIO_LOG").unwrap_or_else(|_| "info".to_string());
    init_logging(&filter);
}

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
    /// Environment overrides for `RuntimeConfigs` (Phase 2 §1.4
    /// injection point): applied over the process environment in
    /// `open`, e.g. from FFI JSON config or tests. `None` = pure env.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_overrides: Option<std::collections::BTreeMap<String, String>>,
}

fn default_platform() -> String {
    "desktop".to_string()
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
        init_logging_from_env();
        tracing::info!(
            platform = %config.platform,
            has_data_dir = config.data_dir.is_some(),
            data_backend = "json",
            "ruvio app opening"
        );
        let configs = {
            let mut env_map: std::collections::BTreeMap<String, String> =
                std::env::vars().collect();
            if let Some(overrides) = &config.config_overrides {
                env_map.extend(overrides.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            ruvio_config::RuntimeConfigs::from_env_map(&env_map)
        };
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

        // Normal-API reads go through RehydratingStore so secret value
        // parts extracted at import time are stitched back losslessly
        // (kv itself only ever holds markers). See ruvio-storage::rehydrate.
        let store: Arc<dyn KeyValueStore> =
            Arc::new(ruvio_storage::RehydratingStore::new(store, secure.clone()));

        // Account wipe hook: same prefixes as Kotlin's LocalAccountDataCleaner.
        let wipe_store = store.clone();
        let wipe_secure = secure.clone();
        let wipe_hook: ruvio_auth::AccountWipeHook = Arc::new(move || {
            let store = wipe_store.clone();
            let secure = wipe_secure.clone();
            async move {
                LocalAccountDataCleaner::new().wipe(store.as_ref()).await?;
                secure.clear_all(&["supabase_session"]).await?;
                // BL-4 divergence: also clear every profile's TMDB
                // API key from SecureStore on account wipe.
                let tmdb_profile_ids: Vec<i64> =
                    (1..=ruvio_models::MAX_PROFILES as i64).collect();
                LocalAccountDataCleaner::new()
                    .wipe_tmdb_api_keys(secure.as_ref(), &tmdb_profile_ids)
                    .await?;
                Ok(())
            }
            .boxed()
        });

        let auth_storage = Arc::new(AuthStorage::new(secure.clone(), store.clone()));
        let auth = AuthRepository::new(http.clone(), auth_storage.clone(), wipe_hook);
        let supabase = SupabaseClient::new(http.clone());
        let profiles = ProfileRepository::new(supabase.clone(), store.clone())
            .with_secure_store(secure.clone());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logging_capture_via_local_subscriber() {
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct SharedWriter(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedWriter {
            type Writer = SharedWriter;
            fn make_writer(&'a self) -> SharedWriter {
                self.clone()
            }
        }

        let buffer = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_writer(SharedWriter(buffer.clone()))
            .with_max_level(tracing::Level::TRACE)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(marker = "hello-logging", "captured event");
            tracing::info!(url = %ruvio_net::redacted("https://u:pw@h/x?token=sekret&mode=1"), "redacted url");
        });
        let text = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(text.contains("hello-logging"), "capture missing event: {text}");
        assert!(text.contains("token=***"), "redacted token missing: {text}");
        assert!(!text.contains("sekret"), "secret leaked into log: {text}");
        assert!(!text.contains("pw@"), "password leaked into log: {text}");
    }

    #[test]
    fn init_logging_is_idempotent() {
        init_logging("info");
        init_logging("debug");
        init_logging_from_env();
    }

    #[tokio::test]
    async fn config_overrides_are_injected_at_open() {
        let config: AppConfig = serde_json::from_str(
            r#"{"config_overrides": {"RUVIO_SUPABASE_URL": "https://cfg.example", "RUVIO_TMDB_API_KEY": "tmdb-xyz"}}"#,
        )
        .unwrap();
        let app = RuvioApp::open(config).await.unwrap();
        assert_eq!(app.configs.supabase_url, "https://cfg.example");
        assert_eq!(app.configs.tmdb_api_key, "tmdb-xyz");
    }

    #[tokio::test]
    async fn in_memory_app_opens() {
        let app = RuvioApp::in_memory().await.unwrap();
        let info = app.info_json();
        assert_eq!(info["version"], DEFAULT_APP_VERSION);
    }
}
