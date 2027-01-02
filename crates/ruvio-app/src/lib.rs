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
use ruvio_addons::repository::KvAddonStorage;
use ruvio_addons::{
    should_push_addons_to_server, AddonAccount, AddonAccountProvider, AddonProfileProvider,
    AddonRepository,
};
use ruvio_auth::{AuthRepository, AuthState, AuthStorage};
use ruvio_config::{app_user_agent, ServerConfiguration};
use ruvio_library::ContinueWatchingEnrichmentCache;
use ruvio_metadata::settings::TmdbSettingsRepository;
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
    pub auth: Arc<AuthRepository>,
    pub profiles: Arc<ProfileRepository>,
    pub addons_http: AddonHttpClient,
    /// Add-on manager (phase 4 step 6; phase 6a wiring): local
    /// list/edit/refresh flows over the `addons_` KV keys plus
    /// server sync over `SupabaseAddonSyncTransport`. Call
    /// `initialize()` before use (Kotlin calls it when the
    /// addons screen appears). Sync is session-gated by
    /// `AppAddonAccountProvider` (authenticated, non-anonymous,
    /// non-blank user id) and migration-gated by the store-backed
    /// marker on the sync client; without a login the manager
    /// never touches the network and edits simply pend locally.
    pub addon_repository: AddonRepository<ruvio_net::ReqwestHttpClient>,
    pub tmdb: TmdbClient,
    /// Continue-watching enrichment cache (Phase 4 step 8)
    /// over the app KV store (imported `nuvio_cw_enrichment`
    /// keys are verbatim). Cleared for the active profile on
    /// TMDB key change via the settings callbacks, and
    /// memory-cleared on profile switch (Kotlin
    /// `onProfileChanged`).
    pub cw_enrichment_cache: Arc<ContinueWatchingEnrichmentCache>,
    /// Indirection for the details-cache clear callback: the
    /// settings repository lives inside `TmdbClient`, so the
    /// callback cannot capture the client at construction.
    /// Holds a `TmdbClient::clear_caches` closure for the
    /// current client, swapped on every client rebuild.
    tmdb_clear_slot: Arc<std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    pub plugins: PluginRepository,
    pub usenet_states: NewznabIndexerStates,
    pub app_version: String,
}

/// `AddonAccountProvider` over the app auth repo (Kotlin
/// `currentAddonAccount`): authenticated, non-anonymous,
/// non-blank user id + the configured server URL.
struct AppAddonAccountProvider {
    auth: Arc<AuthRepository>,
    server_url: String,
}

impl AddonAccountProvider for AppAddonAccountProvider {
    fn current_account(&self) -> Option<AddonAccount> {
        let AuthState::Authenticated {
            user_id,
            is_anonymous,
            ..
        } = self.auth.state()
        else {
            return None;
        };
        should_push_addons_to_server(true, is_anonymous, &user_id).then(|| AddonAccount {
            user_id,
            server: self.server_url.clone(),
        })
    }
}

/// `AddonProfileProvider` over the app profile repo (Kotlin
/// `ProfileRepository.state` / `activeProfileId` reads).
struct AppAddonProfileProvider {
    profiles: Arc<ProfileRepository>,
}

impl AddonProfileProvider for AppAddonProfileProvider {
    fn active_profile_id(&self) -> i64 {
        self.profiles.active_profile_id()
    }

    fn active_profile(&self) -> Option<(i64, bool)> {
        self.profiles
            .state()
            .active_profile
            .map(|profile| (profile.profile_index, profile.uses_primary_addons))
    }
}

impl RuvioApp {
    /// Open against disk stores (or memory when `data_dir` is `None`).
    /// Build a profile's TMDB settings repository with the
    /// §3.7 invalidation callbacks injected: clear the
    /// details cache (slot → current `TmdbClient`) and clear
    /// CW enrichment for the profile. Both callbacks are
    /// awaited by `set_api_key` before it returns (BL-6) —
    /// no spawn, so the CW clear cannot be dropped when
    /// called outside a tokio runtime.
    fn tmdb_settings_repo(
        store: Arc<dyn KeyValueStore>,
        secure: Arc<dyn SecureStore>,
        profile_id: i64,
        bundled_api_key: String,
        cw_cache: Arc<ContinueWatchingEnrichmentCache>,
        tmdb_clear_slot: Arc<std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    ) -> TmdbSettingsRepository {
        TmdbSettingsRepository::new(store, secure, profile_id, bundled_api_key)
            .with_metadata_invalidation_callbacks(
                Arc::new(move |_pid: i64| {
                    let slot = tmdb_clear_slot.clone();
                    Box::pin(async move {
                        let clear = slot.lock().unwrap().clone();
                        if let Some(clear) = clear {
                            clear();
                        }
                    })
                }),
                Arc::new(move |pid: i64| {
                    let cache = cw_cache.clone();
                    Box::pin(async move {
                        if let Err(error) = cache.clear_all(pid).await {
                            tracing::warn!(profile_id = pid, %error, "CW enrichment clear failed");
                        }
                    })
                }),
            )
    }

    /// Point the details-clear slot at this client's caches.
    fn arm_tmdb_clear_slot(
        slot: &Arc<std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
        client: &TmdbClient,
    ) {
        let client = client.clone();
        *slot.lock().unwrap() = Some(Arc::new(move || client.clear_caches()));
    }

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

        let (raw_store, secure): (Arc<dyn KeyValueStore>, Arc<dyn SecureStore>) =
            match &config.data_dir {
                Some(dir) => {
                    tokio::fs::create_dir_all(dir).await?;
                    let store = Arc::new(JsonFileStore::open(dir.join("ruvio-kv.json")).await?);
                    let secure =
                        Arc::new(FileSecureStore::open(dir.join("ruvio-secure.json")).await?);
                    (store, secure)
                }
                None => (
                    Arc::new(ruvio_storage::MemoryStore::new()),
                    Arc::new(InMemorySecureStore::default()),
                ),
            };

        // One-time startup scrub (Phase 5 step 2): installs migrated
        // before the `authorization` classifier segment landed hold
        // debrid pending-auth payloads as kv plaintext, and nothing
        // in startup ever reran the importer to scrub them. Run the
        // versioned, idempotent pass on the BASE store (it stitches
        // markers itself) before wrapping; a failure refuses the
        // open rather than running with plaintext secrets in kv.
        let scrub = ruvio_storage::run_one_time_secret_kv_scrub(
            raw_store.as_ref(),
            secure.as_ref(),
        )
        .await?;
        if scrub.scrubbed_keys > 0 {
            tracing::info!(
                scrubbed_keys = scrub.scrubbed_keys,
                "startup secret scrub removed plaintext from kv"
            );
        }
        // V2 pass (step-2 acceptance check): the deleted
        // whole-snapshot debrid blob held plaintext API keys
        // under a non-secret-classified key, so v1 never touched
        // it — including on installs that already ran v1. Extract
        // keys to the SecureStore and delete the blob.
        let blob_scrub = ruvio_storage::run_one_time_secret_kv_scrub_v2(
            raw_store.as_ref(),
            secure.as_ref(),
        )
        .await?;
        if blob_scrub.scrubbed_keys > 0 {
            tracing::info!(
                scrubbed_keys = blob_scrub.scrubbed_keys,
                "startup debrid blob scrub removed plaintext from kv"
            );
        }
        let store = raw_store;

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
                // Phase 5 step 3 acceptance check: account wipe
                // also clears every profile's debrid API keys and
                // pending device-authorization payloads.
                LocalAccountDataCleaner::new()
                    .wipe_debrid_api_keys(secure.as_ref(), &tmdb_profile_ids)
                    .await?;
                Ok(())
            }
            .boxed()
        });

        let auth_storage = Arc::new(AuthStorage::new(secure.clone(), store.clone()));
        let auth = Arc::new(AuthRepository::new(
            http.clone(),
            auth_storage.clone(),
            wipe_hook,
        ));
        let supabase = SupabaseClient::new(http.clone());
        let profiles = ProfileRepository::new(supabase.clone(), store.clone())
            .with_secure_store(secure.clone());
        let active_pid = profiles.load_active_index().await;
        // TMDB client resolves the effective key per request from
        // the active profile's settings repository (Kotlin
        // TmdbMetadataService.kt:1201), so key changes, removals
        // and account wipes apply without a rebuild; profile
        // switches rebuild via set_active_profile below.
        let cw_enrichment_cache =
            Arc::new(ContinueWatchingEnrichmentCache::new(store.clone()));
        let tmdb_clear_slot = Arc::new(std::sync::Mutex::new(None));
        let tmdb = TmdbClient::with_settings(Self::tmdb_settings_repo(
            store.clone(),
            secure.clone(),
            active_pid,
            configs.tmdb_api_key.clone(),
            cw_enrichment_cache.clone(),
            tmdb_clear_slot.clone(),
        ));
        Self::arm_tmdb_clear_slot(&tmdb_clear_slot, &tmdb);
        let usenet_states = NewznabIndexerStates::load(store.clone()).await;
        let profiles = Arc::new(profiles);
        let addons_http = AddonHttpClient::new();
        let addon_repository = AddonRepository::new(
            Arc::new(KvAddonStorage::new(store.clone())),
            addons_http.clone(),
            Arc::new(AppAddonAccountProvider {
                auth: auth.clone(),
                server_url: configs.supabase_url.clone(),
            }),
            Arc::new(AppAddonProfileProvider {
                profiles: profiles.clone(),
            }),
            // Phase 6a: enable the manager's pull -> merge ->
            // push cycle over Supabase. Session gating lives in
            // `AppAddonAccountProvider` above (no authenticated
            // non-anonymous account => no sync calls at all);
            // the migration gate (G1) lives on the sync client
            // and reads the marker from this app's KV store on
            // every push. The legacy-presence flag stays unset
            // here: `RuvioApp` has no legacy source dir (shells
            // performing legacy import write the migration
            // marker via `import_legacy_dir`, and the standalone
            // `SyncEngine` exposes `with_legacy_data_present`).
            Arc::new(ruvio_sync::SupabaseAddonSyncTransport::new(
                ruvio_sync::SupabaseSyncClient::new(supabase.clone())
                    .with_migration_store(store.clone()),
            )),
        );

        Ok(Self {
            configs,
            http,
            supabase,
            store: store.clone(),
            secure,
            auth_storage,
            auth,
            profiles,
            addons_http,
            addon_repository,
            tmdb,
            cw_enrichment_cache,
            tmdb_clear_slot,
            plugins: PluginRepository::new(store.clone(), config.platform.clone()),
            usenet_states,
            app_version: version,
        })
    }

    /// In-memory app (tests, scripting). The TMDB key comes
    /// from the environment via configs (the bundled fallback);
    /// per-profile personal keys resolve per request.
    pub async fn in_memory() -> Result<Self> {
        let mut config = AppConfig::default();
        config.app_version = Some(DEFAULT_APP_VERSION.to_string());
        Self::open(config).await
    }

    /// Rebuild the TMDB client for the active profile (fresh
    /// caches, that profile's settings repository). Called on
    /// profile switch/deletion; key changes, removals and
    /// account wipes need no rebuild — the client resolves the
    /// effective key per request and cache entries are
    /// stamp-guarded, so pre-change entries become unreachable
    /// and in-flight inserts after a change are dropped.
    pub fn refresh_tmdb_client(&mut self) {
        self.tmdb = TmdbClient::with_settings(Self::tmdb_settings_repo(
            self.store.clone(),
            self.secure.clone(),
            self.profiles.active_profile_id(),
            self.configs.tmdb_api_key.clone(),
            self.cw_enrichment_cache.clone(),
            self.tmdb_clear_slot.clone(),
        ));
        Self::arm_tmdb_clear_slot(&self.tmdb_clear_slot, &self.tmdb);
    }

    /// Switch the active profile and rebuild the TMDB client
    /// for it (new settings repository, hence a new cache
    /// stamp: no later request uses the old profile's key).
    pub async fn set_active_profile(&mut self, index: i64) -> Result<()> {
        self.profiles.set_active_index(index).await?;
        self.refresh_tmdb_client();
        // Kotlin `ContinueWatchingEnrichmentCache.onProfileChanged`:
        // drop decoded snapshots (storage untouched).
        self.cw_enrichment_cache.on_profile_changed().await;
        Ok(())
    }

    /// Delete a profile's data (remote RPC + SecureStore TMDB
    /// key clear, BL-4) and rebuild the TMDB client so no key
    /// or cached state of the deleted profile survives. Switch
    /// the active profile first if the deleted one was active.
    pub async fn delete_profile_data(&mut self, index: i64) -> Result<()> {
        self.profiles.delete_profile_data(index).await?;
        self.refresh_tmdb_client();
        Ok(())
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

    #[tokio::test]
    async fn tmdb_client_follows_profile_keys_and_switches() {
        let mut app = RuvioApp::in_memory().await.unwrap();
        let bundled_configured = !app.configs.tmdb_api_key.trim().is_empty();
        assert_eq!(app.tmdb.is_configured().await, bundled_configured);

        // Personal key set for the active profile: picked up
        // with no client rebuild (per-request resolution).
        let pid = app.profiles.active_profile_id();
        let key_name = format!("tmdb_api_key_{pid}");
        app.secure.put(&key_name, "personal-one").await.unwrap();
        assert!(app.tmdb.is_configured().await);

        // Removal: bundled fallback decides again immediately.
        app.secure.remove(&key_name).await.unwrap();
        assert_eq!(app.tmdb.is_configured().await, bundled_configured);

        // Switch: client rebuilt for profile 2; its key rules.
        app.set_active_profile(2).await.unwrap();
        assert_eq!(app.tmdb.is_configured().await, bundled_configured);
        app.secure.put("tmdb_api_key_2", "personal-two").await.unwrap();
        assert!(app.tmdb.is_configured().await);

        // Switch back: profile 1 has no key anymore.
        app.set_active_profile(pid).await.unwrap();
        assert_eq!(app.tmdb.is_configured().await, bundled_configured);
    }

    #[tokio::test]
    async fn addon_repository_initializes_empty() {
        let app = RuvioApp::in_memory().await.unwrap();
        app.addon_repository.initialize().await.unwrap();
        assert!(app.addon_repository.addons().is_empty());
        assert!(app.addon_repository.pending_edits().await.is_empty());
    }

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

    /// Phase 5 step 2 startup trigger: an existing install whose kv
    /// holds a pre-fix plaintext debrid pending-auth payload is
    /// scrubbed by `RuvioApp::open` itself (secure-first, no
    /// importer rerun), persisted to disk, and clean on reopen.
    #[tokio::test]
    async fn open_scrubs_preexisting_plaintext_pending_auth_once() {
        let dir = std::env::temp_dir().join(format!(
            "ruvio-scrub-open-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = "settings_debrid_pending_device_authorization_torbox_1";
        let source = "debrid_pending_device_authorization_torbox_1";
        let payload = r#"{"providerId":"torbox","deviceCode":"OPENSCRUBSECRET"}"#;
        let mut kv_map = serde_json::Map::new();
        kv_map.insert(dest.to_string(), serde_json::Value::String(payload.to_string()));
        // JsonFileStore is a String->String map: the migration
        // state must be seeded in its stored text form.
        kv_map.insert(
            "__migration_state__".to_string(),
            serde_json::Value::String(r#"{"state":"complete"}"#.to_string()),
        );
        std::fs::write(
            dir.join("ruvio-kv.json"),
            serde_json::Value::Object(kv_map).to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("ruvio-secure.json"), "{}").unwrap();

        let mut config = AppConfig::default();
        config.data_dir = Some(dir.clone());
        let app = RuvioApp::open(config.clone()).await.unwrap();
        assert_eq!(app.secure.get(source).await.unwrap().as_deref(), Some(payload));
        assert!(
            !app.store.keys().await.unwrap().iter().any(|k| k == dest),
            "plaintext pending-auth entry must be scrubbed at open"
        );
        let kv_text = std::fs::read_to_string(dir.join("ruvio-kv.json")).unwrap();
        assert!(!kv_text.contains("OPENSCRUBSECRET"), "kv file leaked: {kv_text}");
        assert!(kv_text.contains(ruvio_storage::SECRET_KV_SCRUB_V1_KEY));
        drop(app);

        // Reopen: marker present, value intact, nothing to redo.
        let app2 = RuvioApp::open(config).await.unwrap();
        assert_eq!(app2.secure.get(source).await.unwrap().as_deref(), Some(payload));
        drop(app2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BL-6 regression (app wiring): a TMDB key change made
    /// with NO tokio runtime current must still clear the
    /// profile's CW enrichment snapshots. The pre-fix wiring
    /// spawned the clear via `Handle::try_current` and
    /// silently dropped it outside a runtime, leaving stale
    /// snapshots persisted. Driven here by a noop-waker poll
    /// loop in a plain `#[test]` (no runtime entered); every
    /// future involved is ready on first poll (memory stores).
    #[test]
    fn tmdb_key_change_clears_cw_snapshots_without_runtime() {
        use ruvio_library::{cw_enrichment_storage_key, CachedNextUpItem};
        use ruvio_models::WatchProgressSource;
        use std::task::{Context, Poll};

        struct NoopWake;
        impl std::task::Wake for NoopWake {
            fn wake(self: Arc<Self>) {}
        }
        fn block_on_no_runtime<F: std::future::Future>(future: F) -> F::Output {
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

        let kv: Arc<dyn KeyValueStore> = Arc::new(ruvio_storage::MemoryStore::new());
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        let cw_cache = Arc::new(ContinueWatchingEnrichmentCache::new(kv.clone()));
        let slot = Arc::new(std::sync::Mutex::new(None));
        let repo = RuvioApp::tmdb_settings_repo(
            kv.clone(),
            secure,
            1,
            "bundled".to_string(),
            cw_cache.clone(),
            slot,
        );

        let stale = CachedNextUpItem {
            content_id: "show".to_string(),
            content_type: "series".to_string(),
            name: "stale".to_string(),
            poster: None,
            backdrop: None,
            logo: None,
            video_id: "show:1:1".to_string(),
            season: None,
            episode: None,
            episode_title: None,
            episode_thumbnail: None,
            pause_description: None,
            released: None,
            has_aired: true,
            last_watched: 1,
            sort_timestamp: 2,
            seed_season: None,
            seed_episode: None,
            is_release_alert: false,
            is_new_season_release: false,
        };
        assert!(block_on_no_runtime(cw_cache.save_snapshots(
            1,
            WatchProgressSource::Simkl,
            cw_cache.generation(),
            vec![stale],
            vec![],
            false,
        ))
        .unwrap());
        let key = cw_enrichment_storage_key(1, WatchProgressSource::Simkl);
        assert!(block_on_no_runtime(kv.get(&key)).unwrap().is_some());

        block_on_no_runtime(repo.set_api_key("fresh-key")).unwrap();

        assert!(
            block_on_no_runtime(kv.get(&key)).unwrap().is_none(),
            "stale CW payload must be cleared even with no runtime current"
        );
        assert!(block_on_no_runtime(
            cw_cache.get_next_up_snapshot(1, WatchProgressSource::Simkl)
        )
        .is_empty());
    }
}
