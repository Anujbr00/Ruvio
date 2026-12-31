//! Stream models + selection predicates.
//! Ports: `features/streams/StreamModels.kt` (logic verbatim where it is not UI).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Group id used for streams produced by the built-in Usenet indexer search.
pub const BUILT_IN_USENET_GROUP_ID: &str = "builtin:usenet"; // mirrors UsenetStreams.kt:10

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamSubtitle {
    pub url: String,
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fileIdx")]
    pub file_idx: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "externalUrl")]
    pub external_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ytId")]
    pub yt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "sourceName")]
    pub source_name: Option<String>,
    pub addon_name: String,
    pub addon_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "addonLogo")]
    pub addon_logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "streamType")]
    pub stream_type: Option<String>,
    #[serde(default, rename = "behaviorHints")]
    pub behavior_hints: StreamBehaviorHints,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "clientResolve")]
    pub client_resolve: Option<StreamClientResolve>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "debridCacheStatus")]
    pub debrid_cache_status: Option<StreamDebridCacheStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "externalSubtitles")]
    pub external_subtitles: Vec<StreamSubtitle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub badges: Vec<StreamBadge>,
    /// Opaque id of the media-server item this stream plays (see ruvio-servers).
    /// Kotlin carries a `ServerPlaybackTarget`; the Rust core keeps the id +
    /// provider so streams stay serializable across the FFI boundary.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "serverTarget")]
    pub server_target: Option<ServerPlaybackTargetRef>,
    /// A built-in Usenet result's label: the name its settings give, or its indexer's.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "usenetLabel")]
    pub usenet_label: Option<String>,
    /// True when `url` was produced by our own debrid resolver, not the add-on.
    #[serde(default, rename = "debridResolved")]
    pub debrid_resolved: bool,
    /// An NZB to play through the Usenet engine, from an addon or built-in search.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "nzbUrl")]
    pub nzb_url: Option<String>,
    /// The NNTP servers the engine reads `nzbUrl`'s articles from.
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "nzbServers")]
    pub nzb_servers: Vec<String>,
    /// Selects the file of a multi-file NZB whose name contains this.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fileMustInclude")]
    pub file_must_include: Option<String>,
    /// When a built-in Usenet release was posted (epoch ms), if its indexer said.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "publishedAt")]
    pub published_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "usenetSeason")]
    pub usenet_season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "usenetEpisode")]
    pub usenet_episode: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPlaybackTargetRef {
    pub provider_id: String,
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
}

impl Default for StreamItem {
    fn default() -> Self {
        Self {
            name: None, title: None, description: None, url: None, info_hash: None,
            file_idx: None, external_url: None, yt_id: None, sources: Vec::new(),
            source_name: None, addon_name: String::new(), addon_id: String::new(),
            addon_logo: None, stream_type: None, behavior_hints: StreamBehaviorHints::default(),
            client_resolve: None, debrid_cache_status: None, external_subtitles: Vec::new(),
            badges: Vec::new(), server_target: None, usenet_label: None,
            debrid_resolved: false, nzb_url: None, nzb_servers: Vec::new(),
            file_must_include: None, published_at: None, usenet_season: None, usenet_episode: None,
        }
    }
}

fn non_blank(s: &Option<String>) -> Option<String> {
    s.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(|v| v.to_string())
}

fn is_magnet_link(s: Option<&str>) -> bool {
    s.map(|v| v.trim_start().to_ascii_lowercase().starts_with("magnet:")).unwrap_or(false)
}

fn is_torrent_scheme_url(s: Option<&str>) -> bool {
    s.map(|v| v.trim_start().to_ascii_lowercase().starts_with("torrent://")).unwrap_or(false)
}

fn normalized_info_hash(s: &Option<String>) -> Option<String> {
    non_blank(s)
}

fn is_valid_info_hash(s: &str) -> bool {
    (s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()))
        || (s.len() == 32 && s.chars().all(|c| ('2'..='7').contains(&c) || c.is_ascii_alphabetic()))
}

fn extract_btih_info_hash(s: Option<&str>) -> Option<String> {
    let text = s?.trim();
    if !text.to_ascii_lowercase().starts_with("magnet:") {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let marker_at = lower.find("btih:")?;
    let start = marker_at + "btih:".len();
    let end = text[start..].find('&').map(|i| start + i).unwrap_or(text.len());
    non_blank_str(&text[start..end])
}

fn non_blank_str(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn extract_torrent_scheme_info_hash(s: Option<&str>) -> Option<String> {
    let text = s?.trim_start();
    if !is_torrent_scheme_url(Some(text)) {
        return None;
    }
    let rest = &text["torrent://".len()..];
    let head = rest.split('/').next().unwrap_or("").split('?').next().unwrap_or("").trim();
    is_valid_info_hash(head).then(|| head.to_string())
}

fn extract_torrent_scheme_file_idx(s: Option<&str>) -> Option<i64> {
    let text = s?.trim_start();
    if !is_torrent_scheme_url(Some(text)) {
        return None;
    }
    let rest = &text["torrent://".len()..];
    let path = rest.split('?').next().unwrap_or("");
    let segment = path.split_once('/')?.1.trim();
    if segment.is_empty() || !segment.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    segment.parse::<i64>().ok()
}

pub fn normalize_stream_type(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim).filter(|v| !v.is_empty()).map(|v| v.to_ascii_lowercase())
}

impl StreamItem {
    pub fn stream_label(&self) -> &str {
        self.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Stream")
    }

    pub fn direct_playback_url(&self) -> Option<String> {
        non_blank(&self.url)
    }

    /// First URL that can go straight to a player. `magnet:`/`torrent://` are
    /// excluded; `externalUrl` is not a media URL in the Stremio contract.
    pub fn playable_direct_url(&self) -> Option<String> {
        self.direct_playback_url()
            .filter(|u| !is_magnet_link(Some(u)) && !is_torrent_scheme_url(Some(u)))
    }

    pub fn external_open_url(&self) -> Option<String> {
        non_blank(&self.external_url)
            .filter(|u| !is_magnet_link(Some(u)) && !is_torrent_scheme_url(Some(u)))
    }

    pub fn is_usenet(&self) -> bool {
        non_blank(&self.nzb_url).is_some() && non_blank(&self.url).is_none()
    }

    pub fn should_open_externally(&self) -> bool {
        !self.is_usenet()
            && non_blank(&self.url).is_none()
            && non_blank(&self.info_hash).is_none()
            && self.client_resolve.is_none()
            && self.external_open_url().is_some()
    }

    pub fn youtube_id_to_resolve(&self) -> Option<String> {
        let yt = non_blank(&self.yt_id)?;
        if non_blank(&self.url).is_none()
            && non_blank(&self.external_url).is_none()
            && non_blank(&self.info_hash).is_none()
            && self.client_resolve.is_none()
        {
            Some(yt)
        } else {
            None
        }
    }

    pub fn torrent_magnet_uri(&self) -> Option<String> {
        [self.url.as_deref(), self.external_url.as_deref()]
            .into_iter()
            .flatten()
            .find(|u| is_magnet_link(Some(u)))
            .map(|u| u.to_string())
    }

    pub fn torrent_scheme_uri(&self) -> Option<String> {
        [self.url.as_deref(), self.external_url.as_deref()]
            .into_iter()
            .flatten()
            .find(|u| is_torrent_scheme_url(Some(u)))
            .map(|u| u.to_string())
    }

    pub fn is_torrent_stream(&self) -> bool {
        !self.is_usenet()
            && !self.is_direct_debrid_stream()
            && (non_blank(&self.info_hash).is_some()
                || is_magnet_link(self.url.as_deref())
                || is_magnet_link(self.external_url.as_deref())
                || is_torrent_scheme_url(self.url.as_deref())
                || is_torrent_scheme_url(self.external_url.as_deref()))
    }

    pub fn is_cached_debrid_torrent_stream(&self) -> bool {
        self.is_torrent_stream()
            && self.debrid_cache_status.as_ref().map(|s| s.state) == Some(StreamDebridCacheState::Cached)
    }

    pub fn needs_local_debrid_resolve(&self) -> bool {
        self.is_torrent_stream() && self.playable_direct_url().is_none()
    }

    pub fn is_direct_debrid_stream(&self) -> bool {
        self.client_resolve.as_ref().map(|c| c.is_direct_debrid_candidate()).unwrap_or(false)
    }

    pub fn is_installed_addon_stream(&self) -> bool {
        self.addon_id.starts_with("addon:")
    }

    pub fn p2p_info_hash(&self) -> Option<String> {
        normalized_info_hash(&self.info_hash)
            .or_else(|| self.client_resolve.as_ref().and_then(|c| normalized_info_hash(&c.info_hash)))
            .or_else(|| extract_btih_info_hash(self.torrent_magnet_uri().as_deref()))
            .or_else(|| extract_torrent_scheme_info_hash(self.torrent_scheme_uri().as_deref()))
    }

    pub fn p2p_file_idx(&self) -> Option<i64> {
        self.file_idx
            .or_else(|| extract_torrent_scheme_file_idx(self.torrent_scheme_uri().as_deref()))
    }

    pub fn p2p_trackers(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for s in &self.sources {
            if let Some(t) = s.strip_prefix("tracker:") {
                let t = t.trim();
                if !t.is_empty() && !out.iter().any(|x| x == t) {
                    out.push(t.to_string());
                }
            }
        }
        out
    }

    pub fn is_addon_debrid_candidate(&self) -> bool {
        self.is_installed_addon_stream() && (self.needs_local_debrid_resolve() || self.is_direct_debrid_stream())
    }

    pub fn has_playable_source(&self) -> bool {
        self.url.is_some()
            || self.info_hash.is_some()
            || self.external_url.is_some()
            || self.client_resolve.is_some()
            || self.yt_id.is_some()
            || self.server_target.is_some()
            || self.is_usenet()
    }

    pub fn needs_server_preparation(&self) -> bool {
        self.server_target.is_some() && self.playable_direct_url().is_none()
    }

    /// Mirrors `StreamItem.isSelectableForPlayback(debridEnabled)`; the Kotlin
    /// feature-policy checks become explicit flags from `ruvio-config`.
    pub fn is_selectable_for_playback(&self, debrid_enabled: bool, p2p_enabled: bool, usenet_supported: bool) -> bool {
        self.playable_direct_url().is_some()
            || (self.is_usenet() && usenet_supported)
            || self.server_target.is_some()
            || self.should_open_externally()
            || self.youtube_id_to_resolve().is_some()
            || (p2p_enabled && self.needs_local_debrid_resolve() && self.p2p_info_hash().is_some())
            || (debrid_enabled && self.is_addon_debrid_candidate())
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StreamBehaviorHints {
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "bingeGroup")]
    pub binge_group: Option<String>,
    #[serde(default, rename = "notWebReady")]
    pub not_web_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "videoHash")]
    pub video_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "videoSize")]
    pub video_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "proxyHeaders")]
    pub proxy_headers: Option<StreamProxyHeaders>,
    /// ClearKey DRM pairs as `kid:key,kid:key` (hex).
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "clearKeys")]
    pub clear_keys: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StreamProxyHeaders {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<BTreeMap<String, String>>,
}

impl StreamBehaviorHints {
    /// Parse ClearKey pairs into (kid_hex, key_hex) — ports StreamClearKeys.kt.
    pub fn clear_key_pairs(&self) -> Vec<(String, String)> {
        let Some(raw) = self.clear_keys.as_deref() else { return Vec::new() };
        raw.split(',')
            .filter_map(|pair| {
                let (kid, key) = pair.split_once(':')?;
                let kid = kid.trim().to_ascii_lowercase();
                let key = key.trim().to_ascii_lowercase();
                if kid.is_empty() || key.is_empty() { None } else { Some((kid, key)) }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamDebridCacheState {
    Checking,
    Cached,
    NotCached,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamDebridCacheStatus {
    pub provider_id: String,
    pub provider_name: String,
    pub state: StreamDebridCacheState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_size: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StreamClientResolve {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub resolve_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "infoHash")]
    pub info_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fileIdx")]
    pub file_idx: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "magnetUri")]
    pub magnet_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "torrentName")]
    pub torrent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "mediaType")]
    pub media_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "mediaId")]
    pub media_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "mediaOnlyId")]
    pub media_only_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "serviceIndex")]
    pub service_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "serviceExtension")]
    pub service_extension: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "isCached")]
    pub is_cached: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamClientResolveStream>,
}

impl StreamClientResolve {
    pub fn is_direct_debrid_candidate(&self) -> bool {
        self.resolve_type.as_deref().map(|t| t.eq_ignore_ascii_case("debrid")).unwrap_or(false)
            && non_blank(&self.service).is_some()
            && self.is_cached == Some(true)
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StreamClientResolveStream {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<StreamClientResolveRaw>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StreamClientResolveRaw {
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "torrentName")]
    pub torrent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "folderSize")]
    pub folder_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parsed: Option<StreamClientResolveParsed>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StreamClientResolveParsed {
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rawTitle")]
    pub raw_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "parsedTitle")]
    pub parsed_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seasons: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub episodes: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hdr: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "bitDepth")]
    pub bit_depth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extended: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "theatrical")]
    pub theatrical: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remastered: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unrated: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamBadge {
    pub name: String,
    #[serde(default)]
    pub image_url: String,
    #[serde(default)]
    pub tag_color: String,
    #[serde(default)]
    pub tag_style: String,
    #[serde(default)]
    pub text_color: String,
    #[serde(default)]
    pub border_color: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AddonStreamGroup {
    pub addon_name: String,
    pub addon_id: String,
    pub streams: Vec<StreamItem>,
    pub is_loading: bool,
    pub error: Option<String>,
    /// Display name when it differs from addon_name (built-in Usenet's own name).
    pub display_name: Option<String>,
}

/// The groups the source chips offer: built-in Usenet results split by label.
/// Ports `chipGroups()` from StreamModels.kt.
pub fn chip_groups(groups: &[AddonStreamGroup]) -> Vec<AddonStreamGroup> {
    let mut out = Vec::new();
    for group in groups {
        if group.addon_id != BUILT_IN_USENET_GROUP_ID {
            out.push(group.clone());
            continue;
        }
        let has_unlabelled = group.streams.iter().any(|s| s.usenet_label.is_none());
        if group.streams.is_empty() || has_unlabelled {
            let mut g = group.clone();
            if g.addon_name.is_empty() {
                g.addon_name = g.display_name.clone().unwrap_or(g.addon_name.clone());
            }
            out.push(g);
            continue;
        }
        let mut order: Vec<String> = Vec::new();
        for s in &group.streams {
            let label = s.usenet_label.clone().unwrap_or_default();
            if !order.contains(&label) {
                order.push(label);
            }
        }
        for label in order {
            let streams = group
                .streams
                .iter()
                .filter(|s| s.usenet_label.as_deref().unwrap_or("") == label)
                .cloned()
                .collect();
            out.push(AddonStreamGroup {
                addon_name: label.clone(),
                addon_id: format!("{BUILT_IN_USENET_GROUP_ID}:{label}"),
                streams,
                is_loading: group.is_loading,
                error: group.error.clone(),
                display_name: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(url: Option<&str>) -> StreamItem {
        StreamItem { url: url.map(|s| s.to_string()), addon_name: "A".into(), addon_id: "addon:a".into(), ..Default::default() }
    }

    #[test]
    fn magnet_is_not_playable_direct() {
        let s = stream(Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=x"));
        assert!(s.playable_direct_url().is_none());
        assert!(s.is_torrent_stream());
        assert_eq!(s.p2p_info_hash().as_deref(), Some("0123456789abcdef0123456789abcdef01234567"));
    }

    #[test]
    fn torrent_scheme_file_idx() {
        let s = stream(Some("torrent://0123456789abcdef0123456789abcdef01234567/3"));
        assert_eq!(s.p2p_file_idx(), Some(3));
        assert_eq!(s.p2p_info_hash().unwrap().len(), 40);
    }
}
