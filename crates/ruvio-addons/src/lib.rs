//! Stremio addon client.
//!
//! Ports: `features/addons/AddonRepository.kt`, `AddonHttpClient.kt`,
//! `AddonManifestParser.kt`, `AddonTransportUrls.kt`,
//! `features/streams/StreamParser.kt`, `features/details/MetaDetailsParser.kt`,
//! `features/home/HomeCatalogParser.kt`, `features/catalog/CatalogData.kt`.
//!
//! Transport: the shared `ruvio_net::HttpClient` trait (Phase 4
//! step 1) — a `ReqwestHttpClient` in production, `MockHttpClient`
//! in tests. Response bodies are bounded by the trait's
//! `RequestOptions` (Kotlin's 8 MiB cap, see `get_json`).

pub mod catalog_requirements;
pub mod events;
pub mod list_rows;
pub mod manifest;
pub mod meta_parser;
pub mod repository;
pub mod stream_parser;
pub mod sync;

use anyhow::{anyhow, Result};
use serde_json::Value;

use ruvio_models::*;
use ruvio_net::{HttpClient, RequestOptions, ReqwestHttpClient};

/// Kotlin `AddonHttpClient` cap (AddonHttpClient.kt:3).
pub const ADDON_RESPONSE_MAX_BYTES: usize = 8 * 1024 * 1024;

pub use manifest::{
    addon_transport_base_url, build_catalog_url, build_resource_url, catalog_extra_params,
    encode_addon_path_segment, parse_manifest, parse_manifest_str, resolve_against_manifest,
};
pub use meta_parser::{
    parse_catalog_metas, parse_catalog_response, parse_meta_details, parse_meta_preview,
};
pub use stream_parser::parse_streams;
pub use ruvio_models::{ADDON_LIBRARY_RESOURCE, ADDON_PLAYER_RESOURCE};
pub use events::{
    build_addon_event_url, is_server_id, library_video_id_chunks, AddonEventDispatcher,
    AddonLibraryAction, AddonPlayerAction, AddonPlayerEventTarget,
};
pub use list_rows::{
    build_addon_list_rows, built_in_usenet_index, is_addon_list_row_key, AddonListRow,
    BuiltInUsenetRow, BUILT_IN_USENET_ROW_KEY,
};
pub use repository::{
    decode_enabled_states, decode_installed_urls, dedupe_manifest_urls, ensure_manifest_suffix,
    normalize_manifest_url, parse_enabled_state_line, AddonAccountProvider, AddonProfileProvider,
    AddonRepository, AddonStorage, KvAddonStorage, ADDON_PUSH_DEBOUNCE_MS,
};
pub use sync::{
    apply_edits, decode_pending_edits, encode_pending_edits, push_params, reindex_sort_order,
    should_push_addons_to_server, AddonAccount, AddonEdit, AddonRow, AddonSyncTransport,
    PendingDecode,
    DisabledAddonSyncTransport,
};

/// HTTP client for addon endpoints (no Supabase auth headers).
/// Wraps a `ruvio_net::HttpClient`; the plain-reqwest fields of the
/// old direct client are gone (Phase 4 step 1). The transport is
/// `Arc`-wrapped so the client is cloneable for any `H` (manager
/// and dispatcher tasks share one client, like the Kotlin
/// platform HTTP functions share the platform client).
pub struct AddonHttpClient<H = ReqwestHttpClient> {
    http: std::sync::Arc<H>,
}

impl<H> Clone for AddonHttpClient<H> {
    fn clone(&self) -> Self {
        Self {
            http: self.http.clone(),
        }
    }
}

impl Default for AddonHttpClient<ReqwestHttpClient> {
    fn default() -> Self {
        Self::new()
    }
}

impl AddonHttpClient<ReqwestHttpClient> {
    pub fn new() -> Self {
        Self::with_http(ReqwestHttpClient::new())
    }
}

impl<H: HttpClient> AddonHttpClient<H> {
    /// Wrap an already-configured trait client. (`with_client` for a
    /// raw reqwest::Client was removed in Phase 4 step 1: callers
    /// configure a `ReqwestHttpClient` and pass it here, or use
    /// `MockHttpClient` under the `test-support` feature.)
    pub fn with_http(http: H) -> Self {
        Self {
            http: std::sync::Arc::new(http),
        }
    }

    /// Access the transport (tests/observability).
    pub fn http(&self) -> &H {
        &self.http
    }

    pub async fn get_json(&self, url: &str) -> Result<Value> {
        let opts = RequestOptions {
            max_bytes: ADDON_RESPONSE_MAX_BYTES,
            ..RequestOptions::default()
        };
        let text = self
            .http
            .get_text(url, &opts)
            .await
            .map_err(|e| anyhow!("GET {url} failed: {e}"))?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Kotlin `fetchAddonResponseText`: plain GET, or with
    /// `Cache-Control: no-cache` when `force_refresh` (the
    /// trait's header support carries it; mock transports
    /// record it).
    pub async fn fetch_text(&self, url: &str, force_refresh: bool) -> Result<String> {
        let mut opts = RequestOptions {
            max_bytes: ADDON_RESPONSE_MAX_BYTES,
            ..RequestOptions::default()
        };
        if force_refresh {
            opts.headers
                .push(("Cache-Control".to_string(), "no-cache".to_string()));
        }
        self.http
            .get_text(url, &opts)
            .await
            .map_err(|e| anyhow!("GET {url} failed: {e}"))
    }

    /// GET with extra headers (Kotlin `httpGetTextWithHeaders`),
    /// capped like the other addon text reads.
    pub async fn get_text_with_headers(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<String> {
        let opts = RequestOptions {
            max_bytes: ADDON_RESPONSE_MAX_BYTES,
            ..RequestOptions::default()
        };
        self.http
            .get_text_with_headers(url, headers, &opts)
            .await
            .map_err(|e| anyhow!("GET {url} failed: {e}"))
    }

    pub async fn fetch_manifest(&self, manifest_url: &str) -> Result<AddonManifest> {
        let value = self.get_json(manifest_url).await?;
        parse_manifest(manifest_url, &value)
    }

    /// GET /catalog/{type}/{catalogId}.json?extra… → previews.
    pub async fn fetch_catalog(
        &self,
        manifest: &AddonManifest,
        media_type: &str,
        catalog_id: &str,
        extra: &[(String, String)],
    ) -> Result<Vec<MetaPreview>> {
        let url = build_catalog_url(&manifest.transport_url, media_type, catalog_id, extra);
        let value = self.get_json(&url).await?;
        parse_catalog_metas(&value)
    }

    /// GET /meta/{type}/{id}.json → full details.
    pub async fn fetch_meta(&self, manifest: &AddonManifest, media_type: &str, id: &str) -> Result<MetaDetails> {
        let url = build_resource_url(&manifest.transport_url, "meta", media_type, id, None);
        let value = self.get_json(&url).await?;
        parse_meta_details(&value)
    }

    /// GET /stream/{type}/{id}.json → parsed streams.
    pub async fn fetch_streams(&self, manifest: &AddonManifest, media_type: &str, id: &str) -> Result<Vec<StreamItem>> {
        let url = build_resource_url(&manifest.transport_url, "stream", media_type, id, None);
        let value = self.get_json(&url).await?;
        Ok(parse_streams(&value, &manifest.name, &format!("addon:{}", manifest.id), manifest.logo_url.as_deref())?)
    }

    /// GET /subtitles/{type}/{id}/{extra}.json → subtitles (Stremio subtitles resource).
    pub async fn fetch_subtitles(
        &self,
        manifest: &AddonManifest,
        media_type: &str,
        id: &str,
        extra_segment: Option<&str>,
    ) -> Result<Vec<StreamSubtitle>> {
        let url = build_resource_url(&manifest.transport_url, "subtitles", media_type, id, extra_segment);
        let value = self.get_json(&url).await?;
        Ok(stream_parser::parse_subtitles_payload(&value))
    }

    /// Tracking-addon `player`/`library` resources are fetched by
    /// `ruvio-tracking`; this raw escape hatch serves both.
    pub async fn fetch_resource(
        &self,
        manifest: &AddonManifest,
        resource: &str,
        media_type: &str,
        id: &str,
        extra_segment: Option<&str>,
    ) -> Result<Value> {
        let url = build_resource_url(&manifest.transport_url, resource, media_type, id, extra_segment);
        self.get_json(&url).await
    }
}

// parse_catalog_metas / parse_catalog_response are re-exported from
// meta_parser above (Kotlin HomeCatalogParser port).

/// Addon identity used across the app for installed addons (`addon:{id}`).
pub fn installed_addon_id(manifest_id: &str) -> String {
    format!("addon:{manifest_id}")
}

#[cfg(test)]
mod phase1_closure_tests {
    use super::*;

    #[test]
    fn installed_addon_id_prefixes() {
        assert_eq!(installed_addon_id("com.example"), "addon:com.example");
        assert_eq!(installed_addon_id(""), "addon:");
    }
}

#[cfg(test)]
mod phase4_step1_tests {
    use super::*;
    use ruvio_net::{CannedResponse, MockHttpClient};
    use std::sync::Arc;

    const MANIFEST_URL: &str = "https://addon.example.test/manifest.json";

    fn manifest_json() -> Value {
        serde_json::json!({
            "id": "com.example",
            "name": "Example",
            "version": "1.2.3",
            "types": ["movie", "series"],
            "idPrefixes": ["tt"],
            "resources": ["catalog", {"name": "stream", "types": ["movie"]}],
            "catalogs": [{"type": "movie", "id": "top"}]
        })
    }

    #[tokio::test]
    async fn get_json_runs_over_trait_transport() {
        let mock = MockHttpClient::new();
        mock.get(MANIFEST_URL, CannedResponse::json(200, &manifest_json()));
        let client = AddonHttpClient::with_http(Arc::new(mock));
        let value = client.get_json(MANIFEST_URL).await.unwrap();
        assert_eq!(value["id"], "com.example");
    }

    #[tokio::test]
    async fn fetch_manifest_runs_over_trait_transport() {
        let mock = MockHttpClient::new();
        mock.get(MANIFEST_URL, CannedResponse::json(200, &manifest_json()));
        let shared = Arc::new(mock);
        let client = AddonHttpClient::with_http(shared.clone());
        let manifest = client.fetch_manifest(MANIFEST_URL).await.unwrap();
        assert_eq!(manifest.id, "com.example");
        assert_eq!(manifest.name, "Example");
        assert_eq!(manifest.version, "1.2.3");
        assert_eq!(shared.requests().len(), 1);
    }

    #[tokio::test]
    async fn get_json_missing_route_is_an_error() {
        let client = AddonHttpClient::with_http(Arc::new(MockHttpClient::new()));
        let err = client.get_json(MANIFEST_URL).await.unwrap_err();
        // Transport errors are redacted at the ruvio-net layer;
        // the addon URL here carries no secret, but the failure
        // must still surface (not silently succeed).
        assert!(err.to_string().contains("failed"), "{err}");
    }
}
