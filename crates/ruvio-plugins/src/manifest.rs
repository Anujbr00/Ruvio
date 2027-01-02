//! Plugin repository manifest parsing (PluginManifestParser.kt port).

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::normalize_plugin_type;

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
    #[serde(default = "default_supported_types", rename = "supportedTypes")]
    pub supported_types: Vec<String>,
    #[serde(default = "true_bool")]
    pub enabled: bool,
    #[serde(default, rename = "hasSettings")]
    pub has_settings: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, rename = "contentLanguage", skip_serializing_if = "Option::is_none")]
    pub content_language: Option<Vec<String>>,
    #[serde(default, rename = "supportedPlatforms", skip_serializing_if = "Option::is_none")]
    pub supported_platforms: Option<Vec<String>>,
    #[serde(default, rename = "disabledPlatforms", skip_serializing_if = "Option::is_none")]
    pub disabled_platforms: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formats: Option<Vec<String>>,
    #[serde(default, rename = "supportedFormats", skip_serializing_if = "Option::is_none")]
    pub supported_formats: Option<Vec<String>>,
    #[serde(default, rename = "supportsExternalPlayer", skip_serializing_if = "Option::is_none")]
    pub supports_external_player: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limited: Option<bool>,
}

fn default_supported_types() -> Vec<String> {
    vec!["movie".to_string(), "tv".to_string()]
}

fn true_bool() -> bool {
    true
}

impl PluginManifestScraper {
    /// Formats = supportedFormats falling back to formats (Kotlin order).
    pub fn effective_formats(&self) -> Option<&[String]> {
        self.supported_formats.as_deref().or(self.formats.as_deref())
    }

    pub fn supports_type(&self, media_type: &str) -> bool {
        let normalized = normalize_plugin_type(media_type);
        self.supported_types.iter().any(|t| normalize_plugin_type(t) == normalized)
    }

    /// Platform gate: supportedPlatforms (if present) must contain the
    /// platform; disabledPlatforms must not.
    pub fn platform_allowed(&self, platform: &str) -> bool {
        if let Some(disabled) = &self.disabled_platforms {
            if disabled.iter().any(|p| p.eq_ignore_ascii_case(platform)) {
                return false;
            }
        }
        match &self.supported_platforms {
            Some(list) if !list.is_empty() => list.iter().any(|p| p.eq_ignore_ascii_case(platform)),
            _ => true,
        }
    }
}

pub fn parse_manifest(text: &str) -> Result<PluginManifest> {
    Ok(serde_json::from_str(text)?)
}

/// Resolve a scraper `filename` against the repository manifest URL.
pub fn resolve_scraper_url(manifest_url: &str, filename: &str) -> String {
    if filename.starts_with("http://") || filename.starts_with("https://") {
        return filename.to_string();
    }
    let base = match manifest_url.rfind('/') {
        Some(idx) => &manifest_url[..=idx],
        None => manifest_url,
    };
    format!("{base}{filename}")
}
