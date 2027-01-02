//! Plugin (scraper) models.
//! Ports: `features/plugins/PluginModels.kt`. Runtime lives in `ruvio-plugins`.

use serde::{Deserialize, Serialize};

/// Repository manifests refresh at most every 6h (PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS).
pub const PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;

pub fn is_plugin_repository_refresh_due(last_updated_epoch_ms: i64, now_epoch_ms: i64) -> bool {
    last_updated_epoch_ms <= 0 || now_epoch_ms - last_updated_epoch_ms >= PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default)]
    pub scrapers: Vec<PluginManifestScraper>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifestScraper {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub version: String,
    pub filename: String,
    #[serde(default = "default_plugin_types", rename = "supportedTypes")]
    pub supported_types: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, rename = "hasSettings")]
    pub has_settings: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "contentLanguage")]
    pub content_language: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "supportedPlatforms")]
    pub supported_platforms: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "disabledPlatforms")]
    pub disabled_platforms: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "supportedFormats")]
    pub supported_formats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "supportsExternalPlayer")]
    pub supports_external_player: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limited: Option<bool>,
}

fn default_plugin_types() -> Vec<String> { vec!["movie".into(), "tv".into()] }
fn default_true() -> bool { true }

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PluginRepositoryItem {
    pub manifest_url: String,
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub scraper_count: usize,
    pub last_updated_epoch_ms: i64,
    pub is_refreshing: bool,
    pub error_message: Option<String>,
}

/// An installed scraper ready to execute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginScraper {
    pub id: String,
    pub repository_url: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "supportedTypes")]
    pub supported_types: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "contentLanguage")]
    pub content_language: Option<Vec<String>>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, rename = "hasSettings")]
    pub has_settings: bool,
}
