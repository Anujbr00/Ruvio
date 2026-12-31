//! Tracking-watchlist status + attribution.
//! Ports: `features/tracking/TrackingWrites.kt`, `TrackingProvider.kt`.

use serde::{Deserialize, Serialize};

/// Wire values are exactly the Kotlin `TrackingListStatus.wireValue`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackingListStatus {
    #[serde(rename = "watching")]
    Watching,
    #[serde(rename = "plantowatch")]
    PlanToWatch,
    #[serde(rename = "hold")]
    OnHold,
    #[serde(rename = "completed")]
    Completed,
    #[serde(rename = "dropped")]
    Dropped,
}

impl TrackingListStatus {
    pub fn wire_value(&self) -> &'static str {
        match self {
            Self::Watching => "watching",
            Self::PlanToWatch => "plantowatch",
            Self::OnHold => "hold",
            Self::Completed => "completed",
            Self::Dropped => "dropped",
        }
    }

    pub fn from_wire_value(value: Option<&str>) -> Option<Self> {
        let v = value?.trim().to_ascii_lowercase();
        match v.as_str() {
            "watching" => Some(Self::Watching),
            "plantowatch" | "plan_to_watch" | "planned" => Some(Self::PlanToWatch),
            "hold" | "on_hold" | "onhold" => Some(Self::OnHold),
            "completed" => Some(Self::Completed),
            "dropped" => Some(Self::Dropped),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackingScrobbleAction {
    #[serde(rename = "start")]
    Start,
    #[serde(rename = "pause")]
    Pause,
    #[serde(rename = "stop")]
    Stop,
}

impl TrackingScrobbleAction {
    pub fn wire_value(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Pause => "pause",
            Self::Stop => "stop",
        }
    }
}

/// Items synced to/from Trakt/Simkl/MDBList carry the provider they came from.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TrackingAttribution {
    #[serde(default, rename = "trackingProviderId", skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, rename = "trackingProviderItemId", skip_serializing_if = "Option::is_none")]
    pub provider_item_id: Option<String>,
    #[serde(default, rename = "trackingSourceUrl", skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TrackingExternalIds {
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbId")]
    pub imdb_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "tmdbId")]
    pub tmdb_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "traktId")]
    pub trakt_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "tvdbId")]
    pub tvdb_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "simklId")]
    pub simkl_id: Option<i64>,
}
