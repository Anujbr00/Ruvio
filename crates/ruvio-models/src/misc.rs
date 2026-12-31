//! Membership, trailer, updater and player-adjacent small models.

use serde::{Deserialize, Serialize};

// ---- Membership (features/membership/MemberAccess.kt) ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemberTier {
    Supporter,
    SupporterPlus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CosmeticEntitlement {
    GoldTheme,
    JadeTheme,
    RoseGoldTheme,
    ArcticBlueTheme,
    GraphiteTheme,
    ProfileBackgrounds,
    ProfileAvatars,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CosmeticEntitlements {
    pub values: Vec<CosmeticEntitlement>,
}

impl CosmeticEntitlements {
    pub fn includes(&self, e: CosmeticEntitlement) -> bool {
        self.values.contains(&e)
    }
    pub fn names(&self) -> Vec<String> {
        self.values.iter().map(|v| format!("{v:?}")).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MemberAccess {
    pub tier: Option<MemberTier>,
    pub entitlements: CosmeticEntitlements,
}

// ---- Trailer (features/trailer/TrailerPlaybackSource.kt) ----

#[derive(Debug, Clone, PartialEq)]
pub struct TrailerPlaybackSource {
    pub video_url: String,
    pub audio_url: Option<String>,
}

// ---- Updater (features/updater/AppUpdater.kt, VersionUtils.kt) ----

/// Kotlin `AppUpdate` (AppUpdater.kt).
#[derive(Debug, Clone, PartialEq)]
pub struct AppUpdateInfo {
    pub tag: String,
    pub title: String,
    pub notes: String,
    pub release_url: Option<String>,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size_bytes: Option<i64>,
}

/// Back-compat alias (earlier draft name).
pub type AppUpdate = AppUpdateInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UpdateChannel {
    #[serde(rename = "stable")]
    #[default]
    Stable,
    #[serde(rename = "beta")]
    Beta,
}

impl UpdateChannel {
    pub fn stored_value(&self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }
    pub fn from_stored_value(value: Option<&str>) -> Option<Self> {
        value.and_then(|v| {
            if v.eq_ignore_ascii_case("stable") {
                Some(Self::Stable)
            } else if v.eq_ignore_ascii_case("beta") {
                Some(Self::Beta)
            } else {
                None
            }
        })
    }
    /// Prerelease builds default to the beta channel (UpdateChannel.kt).
    pub fn default_for_version(version_name: &str) -> Self {
        if VersionUtils::is_prerelease(Some(version_name)) {
            Self::Beta
        } else {
            Self::Stable
        }
    }
}

/// Semantic version with prerelease identifiers (VersionUtils.SemanticVersion),
/// including Kotlin's identifier comparison rules.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SemanticVersion {
    pub major: i64,
    pub minor: i64,
    pub patch: i64,
    pub prerelease: Vec<String>,
}

fn compare_prerelease_identifier(left: &str, right: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let left_numeric = !left.is_empty() && left.chars().all(|c| c.is_ascii_digit());
    let right_numeric = !right.is_empty() && right.chars().all(|c| c.is_ascii_digit());
    if left_numeric && right_numeric {
        let l = left.trim_start_matches('0');
        let l = if l.is_empty() { "0" } else { l };
        let r = right.trim_start_matches('0');
        let r = if r.is_empty() { "0" } else { r };
        return l.len().cmp(&r.len()).then_with(|| l.cmp(r));
    }
    if left_numeric {
        return Ordering::Less;
    }
    if right_numeric {
        return Ordering::Greater;
    }
    left.cmp(right)
}

impl Ord for SemanticVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match self.major.cmp(&other.major) {
            Ordering::Equal => {}
            o => return o,
        }
        match self.minor.cmp(&other.minor) {
            Ordering::Equal => {}
            o => return o,
        }
        match self.patch.cmp(&other.patch) {
            Ordering::Equal => {}
            o => return o,
        }
        match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                let shared = self.prerelease.len().min(other.prerelease.len());
                for i in 0..shared {
                    match compare_prerelease_identifier(&self.prerelease[i], &other.prerelease[i]) {
                        Ordering::Equal => continue,
                        o => return o,
                    }
                }
                self.prerelease.len().cmp(&other.prerelease.len())
            }
        }
    }
}

impl PartialOrd for SemanticVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// VersionUtils port (strict `X.Y.Z[-pre][+build]` after stripping one v/V).
pub struct VersionUtils;

impl VersionUtils {
    pub fn normalize(raw: Option<&str>) -> String {
        match raw {
            None => String::new(),
            Some(s) if s.trim().is_empty() => String::new(),
            Some(s) => s.trim().trim_start_matches('v').trim_start_matches('V').to_string(),
        }
    }

    pub fn parse(raw: Option<&str>) -> Option<SemanticVersion> {
        let cleaned = Self::normalize(raw);
        // ^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$
        let (core_and_pre, has_build) = match cleaned.split_once('+') {
            Some((core, build)) => {
                if build.is_empty() || !build.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) {
                    return None;
                }
                (core, true)
            }
            None => (cleaned.as_str(), false),
        };
        let _ = has_build;
        let (core, pre) = match core_and_pre.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (core_and_pre, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
            return None;
        }
        let prerelease: Vec<String> = match pre {
            Some(p) => {
                let ids: Vec<String> = p.split('.').map(|s| s.to_string()).collect();
                if ids.iter().any(|id| id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) {
                    return None;
                }
                ids
            }
            None => Vec::new(),
        };
        Some(SemanticVersion {
            major: parts[0].parse().ok()?,
            minor: parts[1].parse().ok()?,
            patch: parts[2].parse().ok()?,
            prerelease,
        })
    }

    pub fn is_prerelease(raw: Option<&str>) -> bool {
        Self::parse(raw).map(|v| !v.prerelease.is_empty()).unwrap_or(false)
    }

    pub fn is_remote_newer(remote: Option<&str>, local: Option<&str>) -> bool {
        let (Some(remote), Some(local)) = (Self::parse(remote), Self::parse(local)) else {
            return false;
        };
        remote > local
    }
}

impl SemanticVersion {
    pub fn parse_str(raw: &str) -> Option<Self> {
        VersionUtils::parse(Some(raw))
    }
    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }
}

impl std::fmt::Display for SemanticVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.prerelease.is_empty() {
            write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
        } else {
            write!(f, "{}.{}.{}-{}", self.major, self.minor, self.patch, self.prerelease.join("."))
        }
    }
}

// ---- Player-adjacent (features/player/PlayerModels.kt enums) ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayerResizeMode {
    Fit,
    Fill,
    Zoom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AndroidPlaybackEngine {
    ExoPlayer,
    Libmpv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NightMode {
    Off,
    Low,
    High,
}

pub const AUDIO_AMPLIFICATION_MAX_DB: i64 = 12;
pub const CENTER_MIX_LEVEL_MIN_DB: i64 = -12;
pub const CENTER_MIX_LEVEL_MAX_DB: i64 = 12;

/// Headers handed to the player/engine. `Range` is stripped (see
/// `sanitizePlaybackHeaders` in PlayerEngine.kt) — applied by ruvio-player.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PlaybackHeaders(pub Vec<(String, String)>);

pub fn sanitize_playback_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in headers {
        let key = k.trim();
        let value = v.trim();
        if key.is_empty() || value.is_empty() || key.eq_ignore_ascii_case("Range") {
            continue;
        }
        out.push((key.to_string(), value.to_string()));
    }
    out
}
