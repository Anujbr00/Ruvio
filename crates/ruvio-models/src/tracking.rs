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

    /// Kotlin enum constant name (e.g. `PLAN_TO_WATCH`).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Watching => "WATCHING",
            Self::PlanToWatch => "PLAN_TO_WATCH",
            Self::OnHold => "ON_HOLD",
            Self::Completed => "COMPLETED",
            Self::Dropped => "DROPPED",
        }
    }

    pub fn from_name(value: &str) -> Option<Self> {
        match value {
            "WATCHING" => Some(Self::Watching),
            "PLAN_TO_WATCH" => Some(Self::PlanToWatch),
            "ON_HOLD" => Some(Self::OnHold),
            "COMPLETED" => Some(Self::Completed),
            "DROPPED" => Some(Self::Dropped),
            _ => None,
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

/// Watch-progress source. Ports `features/tracking/TrackingSources.kt`
/// (`WatchProgressSource`); Kotlin defaults to TRAKT
/// (`DEFAULT_WATCH_PROGRESS_SOURCE`, :27), the stored preference is
/// parsed by enum *name*, unknown values fall back to TRAKT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchProgressSource {
    #[serde(rename = "TRAKT")]
    Trakt,
    #[serde(rename = "SIMKL")]
    Simkl,
    #[serde(rename = "NUVIO_SYNC")]
    NuvioSync,
    #[serde(rename = "MDBLIST")]
    MdbList,
}

impl Default for WatchProgressSource {
    fn default() -> Self {
        Self::Trakt
    }
}

impl WatchProgressSource {
    /// Tracking provider storage id, or `None` for the Nuvio source
    /// (Kotlin `providerId`, TrackingSources.kt:12-19).
    pub fn provider_id(&self) -> Option<&'static str> {
        match self {
            Self::Trakt => Some("trakt"),
            Self::Simkl => Some("simkl"),
            Self::MdbList => Some("mdblist"),
            Self::NuvioSync => None,
        }
    }

    /// Parse a stored preference value by enum name; unknown/absent
    /// values fall back to the default (TRAKT). Mirrors Kotlin
    /// `fromStorage` (TrackingSources.kt:21-24). Parsing never
    /// rewrites the stored value.
    pub fn from_storage(value: Option<&str>) -> Self {
        match value {
            Some("TRAKT") => Self::Trakt,
            Some("SIMKL") => Self::Simkl,
            Some("NUVIO_SYNC") => Self::NuvioSync,
            Some("MDBLIST") => Self::MdbList,
            _ => Self::default(),
        }
    }
}

/// Effective watch-progress source in Ruvio.
///
/// **Divergence (approved, Phase 3 Q3):** Kotlin honours an
/// authenticated provider preference and only falls back to
/// NUVIO_SYNC when unauthenticated (`effectiveWatchProgressSource`,
/// TrackingSources.kt:41-49). Ruvio forces NUVIO_SYNC
/// unconditionally in Phase 3 — even when imported provider
/// credentials exist — and this pure function returns the
/// *effective* value without touching the stored preference
/// (callers must never persist this result over the stored pref).
pub fn effective_watch_progress_source(
    _requested: WatchProgressSource,
    _is_provider_authenticated: &dyn Fn(&str) -> bool,
) -> WatchProgressSource {
    WatchProgressSource::NuvioSync
}

/// Library source mode. Ports `LibrarySourceMode`
/// (`features/library/LibraryModels.kt`); Kotlin defaults to TRAKT
/// (TrackingSources.kt:28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibrarySourceMode {
    #[serde(rename = "LOCAL")]
    Local,
    #[serde(rename = "TRAKT")]
    Trakt,
    #[serde(rename = "SIMKL")]
    Simkl,
    #[serde(rename = "MDBLIST")]
    MdbList,
}

impl Default for LibrarySourceMode {
    fn default() -> Self {
        Self::Trakt
    }
}

impl LibrarySourceMode {
    pub fn provider_id(&self) -> Option<&'static str> {
        match self {
            Self::Trakt => Some("trakt"),
            Self::Simkl => Some("simkl"),
            Self::MdbList => Some("mdblist"),
            Self::Local => None,
        }
    }

    pub fn from_storage(value: Option<&str>) -> Self {
        match value {
            Some("LOCAL") => Self::Local,
            Some("TRAKT") => Self::Trakt,
            Some("SIMKL") => Self::Simkl,
            Some("MDBLIST") => Self::MdbList,
            _ => Self::default(),
        }
    }
}

/// Effective library source in Ruvio: forced LOCAL in Phase 3 under
/// the same approved Q3 rule as [`effective_watch_progress_source`]
/// (Kotlin honours authenticated provider modes,
/// TrackingSources.kt:50-57). Stored preference is left untouched.
pub fn effective_library_source_mode(
    _requested: LibrarySourceMode,
    _is_provider_authenticated: &dyn Fn(&str) -> bool,
) -> LibrarySourceMode {
    LibrarySourceMode::Local
}

#[cfg(test)]
mod source_tests {
    use super::*;

    // Mirrors TrackingSources.kt:21-49 as modified by the approved
    // Phase 3 Q3 decision. NOT execution-compared (Ruvio divergence).

    #[test]
    fn stored_preference_parses_verbatim_and_is_never_rewritten() {
        // Stored pref survives parsing exactly (no overwrite):
        assert_eq!(WatchProgressSource::from_storage(Some("TRAKT")), WatchProgressSource::Trakt);
        assert_eq!(WatchProgressSource::from_storage(Some("SIMKL")), WatchProgressSource::Simkl);
        assert_eq!(LibrarySourceMode::from_storage(Some("TRAKT")), LibrarySourceMode::Trakt);
        // Unknown/absent -> Kotlin default TRAKT (TrackingSources.kt:23,27-28):
        assert_eq!(WatchProgressSource::from_storage(Some("bogus")), WatchProgressSource::Trakt);
        assert_eq!(WatchProgressSource::from_storage(None), WatchProgressSource::Trakt);
        assert_eq!(LibrarySourceMode::from_storage(None), LibrarySourceMode::Trakt);
    }

    #[test]
    fn effective_source_is_forced_nuvio_even_with_provider_credentials() {
        // Imported provider credentials exist (authenticated) — the
        // effective source must still be Nuvio (Q3 approved change).
        let authed = |_provider: &str| true;
        assert_eq!(
            effective_watch_progress_source(WatchProgressSource::Trakt, &authed),
            WatchProgressSource::NuvioSync
        );
        assert_eq!(
            effective_watch_progress_source(WatchProgressSource::Simkl, &authed),
            WatchProgressSource::NuvioSync
        );
        assert_eq!(
            effective_library_source_mode(LibrarySourceMode::Trakt, &authed),
            LibrarySourceMode::Local
        );
        // And unauthenticated agrees (Kotlin fallback agrees here):
        let anon = |_provider: &str| false;
        assert_eq!(
            effective_watch_progress_source(WatchProgressSource::Trakt, &anon),
            WatchProgressSource::NuvioSync
        );
    }
}
