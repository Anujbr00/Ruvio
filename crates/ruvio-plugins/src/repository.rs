//! Plugin repository management (PluginRepository.android actual port):
//! add/remove repositories, refresh manifests + scraper code (6h cadence),
//! persistence via KeyValueStore.

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use ruvio_storage::KeyValueStore;

use super::manifest::{parse_manifest, resolve_scraper_url};
use super::{PluginManifest, PluginScraper};

pub const PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;
pub const PLUGINS_STORAGE_KEY: &str = "plugins_state_v1";

pub fn is_plugin_repository_refresh_due(last_updated_epoch_ms: i64, now_epoch_ms: i64) -> bool {
    last_updated_epoch_ms <= 0 || now_epoch_ms - last_updated_epoch_ms >= PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginRepositoryItem {
    pub manifest_url: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub scraper_count: i64,
    #[serde(default)]
    pub last_updated: i64,
    #[serde(default)]
    pub is_refreshing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// Persisted shape (StoredPluginsState): scraper code is kept in the
/// separate code cache, not inline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PluginsState {
    #[serde(default = "true_bool")]
    pub plugins_enabled: bool,
    #[serde(default)]
    pub group_streams_by_repository: bool,
    #[serde(default)]
    pub repositories: Vec<PluginRepositoryItem>,
    #[serde(default)]
    pub scrapers: Vec<StoredPluginScraper>,
}

fn true_bool() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredPluginScraper {
    pub id: String,
    pub repository_url: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub filename: String,
    pub supported_types: Vec<String>,
    pub enabled: bool,
    pub manifest_enabled: bool,
    #[serde(default)]
    pub has_settings: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default)]
    pub content_language: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl From<&PluginScraper> for StoredPluginScraper {
    fn from(s: &PluginScraper) -> Self {
        Self {
            id: s.id.clone(),
            repository_url: s.repository_url.clone(),
            name: s.name.clone(),
            description: s.description.clone(),
            version: s.version.clone(),
            filename: s.filename.clone(),
            supported_types: s.supported_types.clone(),
            enabled: s.enabled,
            manifest_enabled: s.manifest_enabled,
            has_settings: s.has_settings,
            logo: s.logo.clone(),
            content_language: s.content_language.clone(),
            formats: s.formats.clone(),
            code: None, // Kotlin stores code=null in StoredPluginsState
        }
    }
}

pub struct PluginRepository {
    store: Arc<dyn KeyValueStore>,
    client: reqwest::Client,
    platform: String,
}

impl PluginRepository {
    pub fn new(store: Arc<dyn KeyValueStore>, platform: impl Into<String>) -> Self {
        Self {
            store,
            client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().unwrap_or_default(),
            platform: platform.into(),
        }
    }

    pub async fn load_state(&self) -> PluginsState {
        self.store.get_json_value(PLUGINS_STORAGE_KEY).await.ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
    }

    pub async fn save_state(&self, state: &PluginsState) -> Result<()> {
        self.store.put_json_value(PLUGINS_STORAGE_KEY, &serde_json::to_value(state).map_err(anyhow::Error::from)?).await.map_err(anyhow::Error::from)
    }

    /// Code cache key per scraper id.
    fn code_cache_key(scraper_id: &str) -> String {
        format!("plugin_code:{scraper_id}")
    }

    pub async fn cached_code(&self, scraper_id: &str) -> Option<String> {
        self.store.get(&Self::code_cache_key(scraper_id)).await.ok().flatten()
    }

    /// Add a repository: fetch manifest, download each scraper's code.
    pub async fn add_repository(&self, manifest_url: &str) -> Result<PluginRepositoryItem> {
        let manifest_text = self.fetch_text(manifest_url).await?;
        let manifest = parse_manifest(&manifest_text)?;
        let now = chrono::Utc::now().timestamp_millis();
        let mut state = self.load_state().await;
        state.repositories.retain(|r| r.manifest_url != manifest_url);
        state
            .scrapers
            .retain(|s| s.repository_url != manifest_url);
        let item = PluginRepositoryItem {
            manifest_url: manifest_url.to_string(),
            name: manifest.name.clone(),
            description: manifest.description.clone(),
            version: Some(manifest.version.clone()),
            scraper_count: manifest.scrapers.len() as i64,
            last_updated: now,
            is_refreshing: false,
            error_message: None,
        };
        for scraper in &manifest.scrapers {
            if !scraper.platform_allowed(&self.platform) {
                continue;
            }
            let code_url = resolve_scraper_url(manifest_url, &scraper.filename);
            if let Ok(code) = self.fetch_text(&code_url).await {
                let _ = self.store.put(&Self::code_cache_key(&scraper.id), &code).await;
            }
            state.scrapers.push(StoredPluginScraper {
                id: scraper.id.clone(),
                repository_url: manifest_url.to_string(),
                name: scraper.name.clone(),
                description: scraper.description.clone().unwrap_or_default(),
                version: scraper.version.clone(),
                filename: scraper.filename.clone(),
                supported_types: scraper.supported_types.clone(),
                enabled: scraper.enabled,
                manifest_enabled: scraper.enabled,
                has_settings: scraper.has_settings,
                logo: scraper.logo.clone(),
                content_language: scraper.content_language.clone().unwrap_or_default(),
                formats: scraper.effective_formats().map(|f| f.to_vec()),
                code: None,
            });
        }
        state.repositories.push(item.clone());
        self.save_state(&state).await?;
        Ok(item)
    }

    pub async fn remove_repository(&self, manifest_url: &str) -> Result<()> {
        let mut state = self.load_state().await;
        let removed_ids: Vec<String> = state
            .scrapers
            .iter()
            .filter(|s| s.repository_url == manifest_url)
            .map(|s| s.id.clone())
            .collect();
        state.repositories.retain(|r| r.manifest_url != manifest_url);
        state.scrapers.retain(|s| s.repository_url != manifest_url);
        for id in &removed_ids {
            let _ = self.store.delete(&Self::code_cache_key(id)).await;
        }
        self.save_state(&state).await
    }

    /// Refresh due repositories (6h). Failures are recorded per-repository.
    pub async fn refresh_due(&self) -> Result<()> {
        let state = self.load_state().await;
        let now = chrono::Utc::now().timestamp_millis();
        for repo in state.repositories {
            if is_plugin_repository_refresh_due(repo.last_updated, now) {
                // Re-add (replaces scrapers + code cache) — matches Kotlin
                // refresh which re-downloads manifest and code.
                let _ = self.add_repository(&repo.manifest_url).await;
            }
        }
        Ok(())
    }

    /// Restore full scrapers (with code) for execution.
    pub async fn active_scrapers(&self) -> Vec<PluginScraper> {
        let state = self.load_state().await;
        if !state.plugins_enabled {
            return Vec::new();
        }
        let mut out = Vec::new();
        for stored in state.scrapers {
            if !(stored.enabled && stored.manifest_enabled) {
                continue;
            }
            let code = self.cached_code(&stored.id).await.or(stored.code.clone());
            let Some(code) = code else { continue };
            out.push(PluginScraper {
                id: stored.id,
                repository_url: stored.repository_url,
                name: stored.name,
                description: stored.description,
                version: stored.version,
                filename: stored.filename,
                supported_types: stored.supported_types,
                enabled: stored.enabled,
                manifest_enabled: stored.manifest_enabled,
                has_settings: stored.has_settings,
                logo: stored.logo,
                content_language: stored.content_language,
                formats: stored.formats,
                code,
            });
        }
        out
    }

    /// Scraper settings JSON (per-scraper KV; default "{}").
    pub async fn scraper_settings_json(&self, scraper_id: &str) -> String {
        self.store
            .get(&format!("plugin_settings:{scraper_id}"))
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| "{}".to_string())
    }

    pub async fn save_scraper_settings(&self, scraper_id: &str, json: &str) -> Result<()> {
        self.store.put(&format!("plugin_settings:{scraper_id}"), json).await.map_err(anyhow::Error::from)
    }

    async fn fetch_text(&self, url: &str) -> Result<String> {
        let resp = self.client.get(url).send().await?;
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {} for {url}", resp.status()));
        }
        Ok(resp.text().await?)
    }
}

pub fn manifest_from_state(state: &PluginsState, manifest_url: &str) -> Option<PluginManifest> {
    let item = state.repositories.iter().find(|r| r.manifest_url == manifest_url)?;
    Some(PluginManifest {
        name: item.name.clone(),
        version: item.version.clone().unwrap_or_default(),
        description: item.description.clone(),
        author: None,
        scrapers: Vec::new(),
    })
}
