//! Debrid settings + provider registry.
//! Ports: `features/debrid/DebridProvider.kt`, `DebridSettings.kt` (enums/fields),
//! `features/cloud/CloudLibraryModels.kt`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

pub const TORBOX_ID: &str = "torbox";
pub const PREMIUMIZE_ID: &str = "premiumize";
pub const REAL_DEBRID_ID: &str = "realdebrid";

/// Cap for instant-playback preparation (Kotlin DEBRID_PREPARE_INSTANT_PLAYBACK_MAX_LIMIT).
pub const DEBRID_PREPARE_INSTANT_PLAYBACK_MAX_LIMIT: i64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DebridProviderCapability {
    ClientResolve,
    LocalTorrentCacheCheck,
    LocalTorrentResolve,
    CloudLibrary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DebridProviderAuthMethod {
    ApiKey,
    DeviceCode,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DebridProvider {
    pub id: String,
    pub display_name: String,
    pub short_name: String,
    pub visible_in_ui: bool,
    pub auth_method: DebridProviderAuthMethod,
    pub capabilities: Vec<DebridProviderCapability>,
}

impl DebridProvider {
    pub fn supports(&self, capability: DebridProviderCapability) -> bool {
        self.capabilities.contains(&capability)
    }
}

pub struct DebridProviders;

impl DebridProviders {
    pub fn all() -> Vec<DebridProvider> {
        vec![
            DebridProvider {
                id: TORBOX_ID.into(), display_name: "Torbox".into(), short_name: "TB".into(),
                visible_in_ui: true, auth_method: DebridProviderAuthMethod::DeviceCode,
                capabilities: vec![
                    DebridProviderCapability::ClientResolve,
                    DebridProviderCapability::LocalTorrentCacheCheck,
                    DebridProviderCapability::LocalTorrentResolve,
                    DebridProviderCapability::CloudLibrary,
                ],
            },
            DebridProvider {
                id: PREMIUMIZE_ID.into(), display_name: "Premiumize".into(), short_name: "PM".into(),
                visible_in_ui: true, auth_method: DebridProviderAuthMethod::DeviceCode,
                capabilities: vec![
                    DebridProviderCapability::ClientResolve,
                    DebridProviderCapability::LocalTorrentCacheCheck,
                    DebridProviderCapability::LocalTorrentResolve,
                    DebridProviderCapability::CloudLibrary,
                ],
            },
            DebridProvider {
                id: REAL_DEBRID_ID.into(), display_name: "Real-Debrid".into(), short_name: "RD".into(),
                visible_in_ui: false, auth_method: DebridProviderAuthMethod::ApiKey,
                capabilities: vec![DebridProviderCapability::ClientResolve],
            },
        ]
    }

    pub fn visible() -> Vec<DebridProvider> {
        Self::all().into_iter().filter(|p| p.visible_in_ui).collect()
    }

    pub fn by_id(id: Option<&str>) -> Option<DebridProvider> {
        let normalized = id?.trim();
        if normalized.is_empty() {
            return None;
        }
        Self::all().into_iter().find(|p| p.id.eq_ignore_ascii_case(normalized))
    }

    pub fn is_supported(id: Option<&str>) -> bool {
        Self::by_id(id).is_some()
    }

    pub fn instant_name(id: Option<&str>) -> String {
        format!("{} Instant", Self::display_name(id))
    }

    pub fn addon_id(id: Option<&str>) -> String {
        let pid = Self::by_id(id).map(|p| p.id).unwrap_or_else(|| {
            id.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("unknown").to_string()
        });
        format!("debrid:{pid}")
    }

    pub fn display_name(id: Option<&str>) -> String {
        if let Some(p) = Self::by_id(id) {
            return p.display_name;
        }
        fallback_display_name(id)
    }

    pub fn short_name(id: Option<&str>) -> String {
        if let Some(p) = Self::by_id(id) {
            return p.short_name;
        }
        id.map(|s| s.trim().to_ascii_uppercase()).unwrap_or_default()
    }
}

fn fallback_display_name(id: Option<&str>) -> String {
    let Some(v) = id.map(str::trim).filter(|s| !s.is_empty()) else {
        return "Debrid".to_string();
    };
    let cleaned: String = v.chars().map(|c| if c == '-' || c == '_' { ' ' } else { c }).collect();
    let titled: Vec<String> = cleaned
        .split_whitespace()
        .map(|part| {
            let lower = part.to_ascii_lowercase();
            let mut cs = lower.chars();
            match cs.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + cs.as_str(),
                None => String::new(),
            }
        })
        .filter(|s| !s.is_empty())
        .collect();
    if titled.is_empty() { "Debrid".into() } else { titled.join(" ") }
}

#[derive(Clone, PartialEq)]
pub struct DebridServiceCredential {
    pub provider: DebridProvider,
    pub api_key: String,
}

/// Redacting Debug (Phase 5 step 2): credentials are routinely
/// formatted into logs/errors while debugging; the API key value
/// must never appear there.
impl fmt::Debug for DebridServiceCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DebridServiceCredential")
            .field("provider", &self.provider)
            .field("api_key", &"***")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DebridStreamSortMode {
    #[default]
    Default,
    QualityDesc,
    SizeDesc,
    SizeAsc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DebridStreamMinimumQuality {
    #[default]
    Any,
    P720,
    P1080,
    P2160,
}

impl DebridStreamMinimumQuality {
    pub fn min_resolution(&self) -> i64 {
        match self { Self::Any => 0, Self::P720 => 720, Self::P1080 => 1080, Self::P2160 => 2160 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DebridStreamFeatureFilter {
    #[default]
    Any,
    Exclude,
    Only,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DebridStreamCodecFilter {
    #[default]
    Any,
    H264,
    Hevc,
    Av1,
}

/// Stream presentation preferences (subset kept wire-compatible; full template
/// fields live in `ruvio-debrid`). Ports `DebridStreamPreferences`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebridStreamPreferences {
    #[serde(default)]
    pub max_results: i64,
    #[serde(default)]
    pub max_per_resolution: i64,
    #[serde(default)]
    pub max_per_quality: i64,
    #[serde(default)]
    pub size_min_gb: i64,
    #[serde(default)]
    pub size_max_gb: i64,
}

/// Default name/description templates (DebridStreamFormatterDefaults).
pub const DEBRID_DEFAULT_NAME_TEMPLATE: &str = "{source} {quality} {size}";
pub const DEBRID_DEFAULT_DESCRIPTION_TEMPLATE: &str = "{filename}";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DebridSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub cloud_library_enabled: bool,
    #[serde(default)]
    pub provider_api_keys: BTreeMap<String, String>,
    #[serde(default)]
    pub preferred_resolver_provider_id: String,
    #[serde(default)]
    pub instant_playback_preparation_limit: i64,
    #[serde(default)]
    pub stream_max_results: i64,
    #[serde(default)]
    pub stream_sort_mode: DebridStreamSortMode,
    #[serde(default)]
    pub stream_minimum_quality: DebridStreamMinimumQuality,
    #[serde(default)]
    pub stream_dolby_vision_filter: DebridStreamFeatureFilter,
    #[serde(default)]
    pub stream_hdr_filter: DebridStreamFeatureFilter,
    #[serde(default)]
    pub stream_codec_filter: DebridStreamCodecFilter,
    #[serde(default)]
    pub stream_preferences: DebridStreamPreferences,
    #[serde(default = "default_name_template")]
    pub stream_name_template: String,
    #[serde(default = "default_description_template")]
    pub stream_description_template: String,
    /// On: media server results are shown with the stream templates too.
    #[serde(default)]
    pub format_server_results: bool,
}

/// Redacting Debug (Phase 5 step 2, design §3.4): the snapshot
/// carries API keys in memory for Kotlin-parity pure helpers, but
/// they must never reach logs or error text. Provider ids and all
/// non-secret fields print normally; key values print as `***`.
/// (Snapshots are still never serialized whole — sync export is
/// built field-by-field with keys structurally absent.)
impl fmt::Debug for DebridSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_keys: BTreeMap<&str, &str> = self
            .provider_api_keys
            .iter()
            .map(|(id, _)| (id.as_str(), "***"))
            .collect();
        f.debug_struct("DebridSettings")
            .field("enabled", &self.enabled)
            .field("cloud_library_enabled", &self.cloud_library_enabled)
            .field("provider_api_keys", &redacted_keys)
            .field(
                "preferred_resolver_provider_id",
                &self.preferred_resolver_provider_id,
            )
            .field(
                "instant_playback_preparation_limit",
                &self.instant_playback_preparation_limit,
            )
            .field("stream_max_results", &self.stream_max_results)
            .field("stream_sort_mode", &self.stream_sort_mode)
            .field("stream_minimum_quality", &self.stream_minimum_quality)
            .field(
                "stream_dolby_vision_filter",
                &self.stream_dolby_vision_filter,
            )
            .field("stream_hdr_filter", &self.stream_hdr_filter)
            .field("stream_codec_filter", &self.stream_codec_filter)
            .field("stream_preferences", &self.stream_preferences)
            .field("stream_name_template", &self.stream_name_template)
            .field(
                "stream_description_template",
                &self.stream_description_template,
            )
            .field("format_server_results", &self.format_server_results)
            .finish()
    }
}

fn default_true() -> bool { true }
fn default_name_template() -> String { DEBRID_DEFAULT_NAME_TEMPLATE.to_string() }
fn default_description_template() -> String { DEBRID_DEFAULT_DESCRIPTION_TEMPLATE.to_string() }

impl Default for DebridSettings {
    fn default() -> Self {
        Self {
            enabled: false, cloud_library_enabled: true, provider_api_keys: BTreeMap::new(),
            preferred_resolver_provider_id: String::new(), instant_playback_preparation_limit: 0,
            stream_max_results: 0, stream_sort_mode: DebridStreamSortMode::Default,
            stream_minimum_quality: DebridStreamMinimumQuality::Any,
            stream_dolby_vision_filter: DebridStreamFeatureFilter::Any,
            stream_hdr_filter: DebridStreamFeatureFilter::Any,
            stream_codec_filter: DebridStreamCodecFilter::Any,
            stream_preferences: DebridStreamPreferences::default(),
            stream_name_template: default_name_template(),
            stream_description_template: default_description_template(),
            format_server_results: false,
        }
    }
}

impl DebridSettings {
    pub fn api_key_for(&self, provider_id: &str) -> String {
        // Kotlin looks up case-insensitively through its registry; support both.
        if let Some(k) = self.provider_api_keys.get(provider_id) {
            return k.clone();
        }
        for (k, v) in &self.provider_api_keys {
            if k.eq_ignore_ascii_case(provider_id) {
                return v.clone();
            }
        }
        String::new()
    }

    pub fn torbox_api_key(&self) -> String { self.api_key_for(TORBOX_ID) }
    pub fn real_debrid_api_key(&self) -> String { self.api_key_for(REAL_DEBRID_ID) }
    pub fn premiumize_api_key(&self) -> String { self.api_key_for(PREMIUMIZE_ID) }

    pub fn configured_services(&self) -> Vec<DebridServiceCredential> {
        DebridProviders::all()
            .into_iter()
            .filter_map(|provider| {
                let key = self.api_key_for(&provider.id);
                if provider.visible_in_ui && !key.trim().is_empty() {
                    Some(DebridServiceCredential { provider, api_key: key })
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn has_any_api_key(&self) -> bool {
        !self.configured_services().is_empty()
    }

    pub fn configured_resolver_services(&self) -> Vec<DebridServiceCredential> {
        self.configured_services()
            .into_iter()
            .filter(|c| {
                c.provider.supports(DebridProviderCapability::ClientResolve)
                    || c.provider.supports(DebridProviderCapability::LocalTorrentResolve)
            })
            .collect()
    }

    pub fn preferred_resolver_service(&self) -> Option<DebridServiceCredential> {
        let services = self.configured_resolver_services();
        if services.is_empty() {
            return None;
        }
        let preferred_id = DebridProviders::by_id(Some(&self.preferred_resolver_provider_id))
            .map(|p| p.id);
        if let Some(pid) = preferred_id {
            if let Some(found) = services.iter().find(|s| s.provider.id == pid) {
                return Some(found.clone());
            }
        }
        services.into_iter().next()
    }

    pub fn active_resolver_provider_id(&self) -> Option<String> {
        self.preferred_resolver_service().map(|c| c.provider.id)
    }

    pub fn can_resolve_playable_links(&self) -> bool {
        self.enabled && self.active_resolver_provider_id().is_some()
    }

    pub fn has_cloud_library_provider(&self) -> bool {
        self.configured_services()
            .iter()
            .any(|c| c.provider.supports(DebridProviderCapability::CloudLibrary))
    }

    pub fn can_use_cloud_library(&self) -> bool {
        self.cloud_library_enabled && self.has_cloud_library_provider()
    }
}

/// Cloud-library entry kinds (Premiumize/TorBox "my files").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloudLibraryContentType {
    Movie,
    Series,
    Episode,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloudLibraryItem {
    pub id: String,
    pub provider_id: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
}
