//! Watch-party models.
//! Ports: `features/party/PartyModels.kt` + `PartyChat.kt` data shapes
//! (transport/RPC in ruvio-party). Wire names are the Kotlin `@SerialName`s.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::stream::{StreamBadge, StreamBehaviorHints, StreamItem, StreamProxyHeaders};

pub const PARTY_CODE_LENGTH: usize = 6;
pub const PARTY_CODE_ALPHABET: &str = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartySource {
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "info_hash")]
    pub info_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "file_idx")]
    pub file_idx: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "video_size")]
    pub video_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "binge_group")]
    pub binge_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "addon_id")]
    pub addon_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartyMedia {
    #[serde(rename = "type")]
    pub media_type: String,
    #[serde(rename = "meta_id")]
    pub meta_id: String,
    #[serde(rename = "meta_type")]
    pub meta_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "video_id")]
    pub video_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "episode_title")]
    pub episode_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PartySource>,
}

impl PartyMedia {
    pub fn key(&self) -> String {
        party_media_key(&self.meta_type, &self.meta_id, self.season, self.episode)
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartyStream {
    #[serde(rename = "media_key")]
    pub media_key: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default, rename = "response_headers")]
    pub response_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, rename = "addon_name")]
    pub addon_name: String,
    #[serde(default, rename = "addon_id")]
    pub addon_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "addon_logo")]
    pub addon_logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "video_size")]
    pub video_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "binge_group")]
    pub binge_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "stream_type")]
    pub stream_type: Option<String>,
    #[serde(default)]
    pub badges: Vec<StreamBadge>,
    /// Guests need the host's ClearKey pairs to play the same stream.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "clear_keys")]
    pub clear_keys: Option<String>,
}

impl PartyStream {
    pub fn to_stream_item(&self) -> StreamItem {
        StreamItem {
            name: self.name.clone(),
            description: self.description.clone(),
            url: Some(self.url.clone()),
            addon_name: self.addon_name.clone(),
            addon_id: self.addon_id.clone(),
            addon_logo: self.addon_logo.clone(),
            stream_type: self.stream_type.clone(),
            behavior_hints: StreamBehaviorHints {
                binge_group: self.binge_group.clone(),
                video_size: self.video_size,
                filename: self.filename.clone(),
                proxy_headers: Some(StreamProxyHeaders {
                    request: Some(self.headers.clone()),
                    response: Some(self.response_headers.clone()),
                }),
                clear_keys: self.clear_keys.clone(),
                ..Default::default()
            },
            badges: self.badges.clone(),
            ..Default::default()
        }
    }
}

/// Host streams are shared with guests only when they are public http(s)
/// URLs (never localhost/private) — `isShareableStreamUrl`.
pub fn is_shareable_stream_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    if rest.is_empty() || rest.starts_with('/') || rest.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        return false;
    }
    let bare = host.rsplit('@').next().unwrap_or(host);
    let bare = bare.split(':').next().unwrap_or(bare);
    !(bare == "localhost"
        || bare.starts_with("127.")
        || bare == "0.0.0.0"
        || bare == "[::1]"
        || bare == "::1")
}

pub fn party_media_key(meta_type: &str, meta_id: &str, season: Option<i64>, episode: Option<i64>) -> String {
    format!(
        "{}|{}|{}|{}",
        meta_type.to_ascii_lowercase(),
        meta_id,
        season.map(|s| s.to_string()).unwrap_or_default(),
        episode.map(|e| e.to_string()).unwrap_or_default()
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartyPlayback {
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "member_id")]
    pub member_id: Option<String>,
    pub paused: bool,
    #[serde(rename = "position_ms")]
    pub position_ms: i64,
    #[serde(default = "default_rate")]
    pub rate: f64,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "media_key")]
    pub media_key: Option<String>,
    #[serde(default)]
    pub waiting: bool,
}

fn default_rate() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartyMember {
    pub id: String,
    #[serde(rename = "display_name")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "avatar_url")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "avatar_color")]
    pub avatar_color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartyPreview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<PartyMedia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<PartyMember>,
    #[serde(default)]
    pub members: i64,
    #[serde(default, rename = "max_members")]
    pub max_members: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl PartyPreview {
    pub fn is_full(&self) -> bool {
        self.max_members >= 1 && self.max_members <= self.members
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PartyMemberStatus {
    #[serde(rename = "browsing")]
    #[default]
    Browsing,
    #[serde(rename = "loading")]
    Loading,
    #[serde(rename = "buffering")]
    Buffering,
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "behind")]
    Behind,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartyPresence {
    #[serde(rename = "member_id")]
    pub member_id: String,
    #[serde(default)]
    pub status: PartyMemberStatus,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "media_key")]
    pub media_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "behind_ms")]
    pub behind_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartyInfo {
    pub id: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "host_member_id")]
    pub host_member_id: Option<String>,
    #[serde(default, rename = "host_only")]
    pub host_only: bool,
    pub media: PartyMedia,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback: Option<PartyPlayback>,
    #[serde(default = "default_max_members", rename = "max_members")]
    pub max_members: i64,
}

fn default_max_members() -> i64 {
    3
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartySnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party: Option<PartyInfo>,
    #[serde(default)]
    pub members: Vec<PartyMember>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "member_id")]
    pub member_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "server_time_ms")]
    pub server_time_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartyChatPayload {
    pub id: i64,
    #[serde(rename = "member_id")]
    pub member_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "avatar_url")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "avatar_color")]
    pub avatar_color: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "client_id")]
    pub client_id: Option<String>,
    #[serde(default, rename = "sent_at")]
    pub sent_at: i64,
    #[serde(default)]
    pub mine: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartyChatSendResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<PartyChatPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PartyChatHistory {
    #[serde(default)]
    pub messages: Vec<PartyChatPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartyError {
    NotFound,
    Full,
    Removed,
    Ended,
    RateLimited,
    SignInRequired,
    Unavailable,
    Network,
}

pub fn party_error_of(code: Option<&str>) -> Option<PartyError> {
    Some(match code? {
        "party_not_found" => PartyError::NotFound,
        "party_full" => PartyError::Full,
        "removed" | "not_member" => PartyError::Removed,
        "party_ended" => PartyError::Ended,
        "rate_limited" => PartyError::RateLimited,
        "unavailable" => PartyError::Unavailable,
        _ => PartyError::Network,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActiveParty {
    pub id: String,
    pub code: String,
    pub member_id: String,
    pub host_member_id: Option<String>,
    pub members: Vec<PartyMember>,
    pub presence: BTreeMap<String, PartyPresence>,
    pub media: PartyMedia,
    pub max_members: i64,
    pub connected: bool,
    pub host_only: bool,
    pub sharing: bool,
}

impl ActiveParty {
    pub fn is_host(&self) -> bool {
        Some(self.member_id.as_str()) == self.host_member_id.as_deref()
    }
    pub fn can_control(&self) -> bool {
        !self.host_only || self.is_host()
    }
    pub fn member(&self, id: Option<&str>) -> Option<&PartyMember> {
        let id = id?;
        self.members.iter().find(|m| m.id == id)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PartyEvent {
    MemberJoined(String),
    MemberLeft(String),
    Removed,
    Ended,
    MediaChanged(PartyMedia),
    ControlChanged(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartyAction {
    Paused,
    Resumed,
    Seeked,
    Speed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartyNotice {
    pub name: String,
    pub action: PartyAction,
    pub position_ms: i64,
    pub rate: f64,
}

// ---- Chat (PartyChat.kt) ----

pub const PARTY_CHAT_MAX_LENGTH: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PartyChatStatus {
    #[default]
    Sent,
    Sending,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartyChatMessage {
    pub key: String,
    pub id: Option<i64>,
    pub member_id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub avatar_color: Option<String>,
    pub body: String,
    pub sent_at: i64,
    pub mine: bool,
    pub client_id: Option<String>,
    pub status: PartyChatStatus,
}

// ---- Codes (PartyRepository.kt) ----

pub fn normalize_party_code(input: &str) -> String {
    input
        .to_ascii_uppercase()
        .chars()
        .filter(|c| PARTY_CODE_ALPHABET.contains(*c))
        .collect()
}

pub fn is_valid_party_code(input: &str) -> bool {
    normalize_party_code(input).len() == PARTY_CODE_LENGTH
}

pub fn format_party_code(code: &str) -> String {
    let normalized = normalize_party_code(code);
    if normalized.len() == PARTY_CODE_LENGTH {
        format!("{} {}", &normalized[..3], &normalized[3..])
    } else {
        normalized
    }
}

/// Invite link: custom server → `nuvio://party/{code}`, official →
/// `https://nuvio.tv/party/{code}`.
pub fn party_invite_link(code: &str, is_custom_server: bool) -> String {
    if is_custom_server {
        format!("nuvio://party/{code}")
    } else {
        format!("https://nuvio.tv/party/{code}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_normalization() {
        assert_eq!(normalize_party_code("ab-cd 12"), "ABCD2");
        assert!(is_valid_party_code("ABCDEF"));
        assert!(!is_valid_party_code("ABCD0F")); // 0 not in alphabet
        assert_eq!(format_party_code("abcdef"), "ABC DEF");
    }

    #[test]
    fn shareable_url_rules() {
        assert!(is_shareable_stream_url("https://example.com/v.mp4"));
        assert!(!is_shareable_stream_url("http://localhost:8080/v.mp4"));
        assert!(!is_shareable_stream_url("http://127.0.0.1/v.mp4"));
        assert!(!is_shareable_stream_url("magnet:?xt=urn:btih:abc"));
    }

    #[test]
    fn playback_wire_names() {
        let p: PartyPlayback = serde_json::from_str(
            r#"{"seq":3,"member_id":"m1","paused":false,"position_ms":1200,"rate":1.25,"at":999,"media_key":"movie|tt1||","waiting":false}"#,
        )
        .unwrap();
        assert_eq!(p.position_ms, 1200);
        assert_eq!(serde_json::to_value(&p).unwrap()["position_ms"], 1200);
    }
}
