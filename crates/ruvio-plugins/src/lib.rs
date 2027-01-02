//! Plugin (scraper) system.
//!
//! Ports `features/plugins/*` + `runtime/*` (fullCommonMain):
//! - Repository manifests (`PluginManifest`) fetched from user-supplied URLs
//! - Scraper JS code downloaded per `filename`, cached, restored on launch
//! - Execution: QuickJS with a polyfilled web-ish environment
//!   (fetch/URL/crypto/timers/TextEncoder/cheerio-ish DOM), host bridges
//!   `__capture_result`, `__get_scraper_id/settings/tmdb_api_key/call_args`
//!
//! ## Tool replacement
//! Kotlin's `quickjs-kt` (dokar) embeds QuickJS with bytecode caching of the
//! polyfill/call trampolines. The Rust port uses **rquickjs** (QuickJS-NG
//! bindings): same engine family and semantics, native Rust host functions
//! instead of JNI callbacks. The DOM bridge uses the **`scraper`** crate
//! (html5ever) instead of Ksoup. Wasm plugins (`WasmBridge`) become
//! **wasmtime** embeddings in the same context (JS Glue via `__wasm_*`
//! host functions — see gap report).
//!
//! Without the `js` feature, manifests/repositories/storage all work and
//! execution returns a clear error.

pub mod dom;
pub mod manifest;
pub mod repository;
pub mod runtime;

pub use manifest::{PluginManifest, PluginManifestScraper};
pub use repository::{
    is_plugin_repository_refresh_due, PluginRepository, PluginsState, PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS,
    PLUGINS_STORAGE_KEY,
};
pub use dom::{DomBridge, CHEERIO_JS};
pub use runtime::{execute_scraper, ScraperCall, PLUGIN_TIMEOUT_MS};

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub fn normalize_plugin_type(media_type: &str) -> String {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "tv" | "series" | "show" => "tv".to_string(),
        "movie" | "film" => "movie".to_string(),
        other => other.to_string(),
    }
}

/// One stream result produced by a scraper's `getStreams(...)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginRuntimeResult {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub result_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seeders: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peers: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "infoHash")]
    pub info_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitles: Option<Vec<PluginSubtitleResult>>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "clearKeys")]
    pub clear_keys: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSubtitleResult {
    pub url: String,
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
}

/// Installed scraper (PluginScraper model).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginScraper {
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
    /// JS source (not persisted in stored state — cached separately).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
}

impl PluginScraper {
    pub fn supports_type(&self, media_type: &str) -> bool {
        let normalized = normalize_plugin_type(media_type);
        self.supported_types.iter().any(|t| normalize_plugin_type(t) == normalized)
    }
}

/// Parse the JSON array a scraper captured via `__capture_result`
/// (PluginRuntime.parseJsonResults port): `url` may be a string or an
/// object with a `url` field.
pub fn parse_plugin_results(raw_json: &str) -> Vec<PluginRuntimeResult> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return Vec::new();
    };
    let Some(array) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for element in array {
        let Some(obj) = element.as_object() else { continue };
        let url = match obj.get("url") {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => s.clone(),
            Some(serde_json::Value::Object(inner)) => match inner.get("url").and_then(|v| v.as_str()) {
                Some(s) if !s.trim().is_empty() => s.to_string(),
                _ => continue,
            },
            _ => continue,
        };
        let str_field = |name: &str| obj.get(name).and_then(|v| v.as_str()).map(|s| s.to_string());
        let headers = parse_string_map(obj.get("headers"));
        let subtitles = obj.get("subtitles").and_then(|v| v.as_array()).map(|arr| {
            arr.iter()
                .filter_map(|sub| {
                    let o = sub.as_object()?;
                    let url = o.get("url")?.as_str()?;
                    Some(PluginSubtitleResult {
                        url: url.to_string(),
                        language: o.get("language").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string(),
                        name: o.get("name").and_then(|v| v.as_str()).map(|s| s.to_string()),
                        headers: parse_string_map(o.get("headers")),
                    })
                })
                .collect::<Vec<_>>()
        });
        out.push(PluginRuntimeResult {
            title: str_field("title").unwrap_or_default(),
            name: str_field("name"),
            url,
            quality: str_field("quality"),
            size: str_field("size"),
            language: str_field("language"),
            provider: str_field("provider"),
            result_type: str_field("type"),
            seeders: obj.get("seeders").and_then(|v| v.as_i64()),
            peers: obj.get("peers").and_then(|v| v.as_i64()),
            info_hash: str_field("infoHash"),
            headers,
            subtitles: subtitles.filter(|s| !s.is_empty()),
            clear_keys: str_field("clearKeys"),
        });
    }
    out
}

fn parse_string_map(value: Option<&serde_json::Value>) -> Option<BTreeMap<String, String>> {
    let obj = value?.as_object()?;
    let map: BTreeMap<String, String> = obj
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
        .collect();
    (!map.is_empty()).then_some(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_results_with_object_url() {
        let raw = r#"[{"title":"T","url":{"url":"https://x/v.mkv"},"quality":"1080p","headers":{"A":"b"}}]"#;
        let results = parse_plugin_results(raw);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://x/v.mkv");
        assert_eq!(results[0].quality.as_deref(), Some("1080p"));
    }
}
