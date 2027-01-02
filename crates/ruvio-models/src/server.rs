//! Media-server models (Plex / Jellyfin / Emby / MediaBrowser / Silo).
//! Ports: `features/servers/ServerModels.kt`, `ServerProvider.kt`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMediaKind {
    #[serde(rename = "movie")]
    Movie,
    #[serde(rename = "series")]
    Series,
    #[serde(rename = "collection")]
    Collection,
    #[serde(rename = "mixed")]
    Mixed,
}

impl ServerMediaKind {
    pub fn content_type(&self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
            Self::Collection => "collection",
            Self::Mixed => "mixed",
        }
    }

    pub fn from_content_type(t: Option<&str>) -> Option<Self> {
        match t?.trim().to_ascii_lowercase().as_str() {
            "movie" | "film" => Some(Self::Movie),
            "series" | "show" | "tv" => Some(Self::Series),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerLibrary {
    pub id: String,
    pub name: String,
    pub kind: ServerMediaKind,
    #[serde(default = "default_true")]
    pub selected: bool,
}

fn default_true() -> bool { true }

impl ServerLibrary {
    pub fn holds(&self, kind: ServerMediaKind) -> bool {
        self.kind == kind || (self.kind == ServerMediaKind::Mixed && kind != ServerMediaKind::Collection)
    }
}

/// A configured media server. Credentials are kept in secure storage by the
/// platform layer (keyring/keystore/keychain); this struct never persists them
/// in plain JSON — see `ruvio-servers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerConnection {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "remoteSer" )]
    pub remote_server_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<ServerLibrary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerPlayMethod {
    #[serde(rename = "DirectStream")]
    DirectStream,
    #[serde(rename = "DirectPlay")]
    DirectPlay,
    #[serde(rename = "Transcode")]
    Transcode,
}

impl ServerPlayMethod {
    pub fn wire_name(&self) -> &'static str {
        match self {
            Self::DirectStream => "DirectStream",
            Self::DirectPlay => "DirectPlay",
            Self::Transcode => "Transcode",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerPlaybackEventType {
    PlaybackStart,
    PlaybackProgress,
    PlaybackStopped,
    PlaybackPaused,
    PlaybackResumed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerFailure {
    Unauthorized,
    Unreachable,
    NotFound,
    Unsupported,
    Unknown,
}
