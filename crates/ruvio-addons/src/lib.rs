//! Stremio addon client.
//!
//! Ports: `features/addons/AddonRepository.kt`, `AddonHttpClient.kt`,
//! `AddonManifestParser.kt`, `AddonTransportUrls.kt`,
//! `features/streams/StreamParser.kt`, `features/details/MetaDetailsParser.kt`,
//! `features/home/HomeCatalogParser.kt`, `features/catalog/CatalogData.kt`.
//!
//! Transport upgrade vs Kotlin: Ktor(OkHttp/Darwin) → plain **reqwest**
//! (addon calls are unauthenticated; the Supabase `HttpCore` is only for the
//! Nubio backend). Response bodies are bounded via `ruvio_net::read_bounded`.

pub mod manifest;
pub mod meta_parser;
pub mod stream_parser;

use anyhow::{anyhow, bail, Result};
use serde_json::Value;

use ruvio_models::*;

pub use manifest::{
    addon_transport_base_url, build_catalog_url, build_resource_url, catalog_extra_params,
    encode_addon_path_segment, parse_manifest, parse_manifest_str, resolve_against_manifest,
};
pub use meta_parser::{
    parse_catalog_metas, parse_catalog_response, parse_meta_details, parse_meta_preview,
};
pub use stream_parser::parse_streams;

/// HTTP client for addon endpoints (no Supabase auth headers).
#[derive(Clone)]
pub struct AddonHttpClient {
    client: reqwest::Client,
}

impl Default for AddonHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl AddonHttpClient {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }

    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    pub async fn get_json(&self, url: &str) -> Result<Value> {
        let resp = self.client.get(url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("GET {url} failed: HTTP {status}");
        }
        let bytes = ruvio_net::read_bounded(resp, ruvio_net::API_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| anyhow!("bounded read failed for {url}: {e}"))?;
        Ok(serde_json::from_slice(&bytes)?)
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
