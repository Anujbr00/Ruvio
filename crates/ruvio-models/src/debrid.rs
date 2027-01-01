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

/// Ports `DebridStreamResolution` (label + pixel value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamResolution {
    P2160,
    P1440,
    P1080,
    P720,
    P576,
    P480,
    P360,
    Unknown,
}

impl DebridStreamResolution {
    pub fn label(&self) -> &'static str {
        match self {
            Self::P2160 => "2160p", Self::P1440 => "1440p", Self::P1080 => "1080p",
            Self::P720 => "720p", Self::P576 => "576p", Self::P480 => "480p",
            Self::P360 => "360p", Self::Unknown => "Unknown",
        }
    }
    pub fn value(&self) -> i64 {
        match self {
            Self::P2160 => 2160, Self::P1440 => 1440, Self::P1080 => 1080,
            Self::P720 => 720, Self::P576 => 576, Self::P480 => 480,
            Self::P360 => 360, Self::Unknown => 0,
        }
    }
    pub fn default_order() -> Vec<Self> {
        vec![Self::P2160, Self::P1440, Self::P1080, Self::P720, Self::P576, Self::P480, Self::P360, Self::Unknown]
    }
}

/// Ports `DebridStreamQuality`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamQuality {
    BlurayRemux,
    Bluray,
    WebDl,
    Webrip,
    Hdrip,
    HdRip,
    Dvdrip,
    Hdtv,
    Cam,
    Ts,
    Tc,
    Scr,
    Unknown,
}

impl DebridStreamQuality {
    pub fn label(&self) -> &'static str {
        match self {
            Self::BlurayRemux => "BluRay REMUX", Self::Bluray => "BluRay",
            Self::WebDl => "WEB-DL", Self::Webrip => "WEBRip", Self::Hdrip => "HDRip",
            Self::HdRip => "HC HD-Rip", Self::Dvdrip => "DVDRip", Self::Hdtv => "HDTV",
            Self::Cam => "CAM", Self::Ts => "TS", Self::Tc => "TC", Self::Scr => "SCR",
            Self::Unknown => "Unknown",
        }
    }
    pub fn default_order() -> Vec<Self> {
        vec![Self::BlurayRemux, Self::Bluray, Self::WebDl, Self::Webrip, Self::Hdrip,
             Self::HdRip, Self::Dvdrip, Self::Hdtv, Self::Cam, Self::Ts, Self::Tc, Self::Scr, Self::Unknown]
    }
}

/// Ports `DebridStreamVisualTag`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamVisualTag {
    HdrDv,
    DvOnly,
    HdrOnly,
    Hdr10Plus,
    Hdr10,
    Dv,
    Hdr,
    Hlg,
    TenBit,
    ThreeD,
    Imax,
    Ai,
    Sdr,
    HOu,
    HSbs,
    Unknown,
}

impl DebridStreamVisualTag {
    pub fn label(&self) -> &'static str {
        match self {
            Self::HdrDv => "HDR+DV", Self::DvOnly => "DV Only", Self::HdrOnly => "HDR Only",
            Self::Hdr10Plus => "HDR10+", Self::Hdr10 => "HDR10", Self::Dv => "DV",
            Self::Hdr => "HDR", Self::Hlg => "HLG", Self::TenBit => "10bit",
            Self::ThreeD => "3D", Self::Imax => "IMAX", Self::Ai => "AI", Self::Sdr => "SDR",
            Self::HOu => "H-OU", Self::HSbs => "H-SBS", Self::Unknown => "Unknown",
        }
    }
    pub fn default_order() -> Vec<Self> {
        vec![Self::HdrDv, Self::DvOnly, Self::HdrOnly, Self::Hdr10Plus, Self::Hdr10, Self::Dv,
             Self::Hdr, Self::Hlg, Self::TenBit, Self::ThreeD, Self::Imax, Self::Ai, Self::Sdr,
             Self::HOu, Self::HSbs, Self::Unknown]
    }
}

/// Ports `DebridStreamAudioTag`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamAudioTag {
    Atmos,
    DdPlus,
    Dd,
    DtsX,
    DtsHdMa,
    DtsHd,
    DtsEs,
    Dts,
    Truehd,
    Opus,
    Flac,
    Aac,
    Unknown,
}

impl DebridStreamAudioTag {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Atmos => "Atmos", Self::DdPlus => "DD+", Self::Dd => "DD",
            Self::DtsX => "DTS:X", Self::DtsHdMa => "DTS-HD MA", Self::DtsHd => "DTS-HD",
            Self::DtsEs => "DTS-ES", Self::Dts => "DTS", Self::Truehd => "TrueHD",
            Self::Opus => "OPUS", Self::Flac => "FLAC", Self::Aac => "AAC",
            Self::Unknown => "Unknown",
        }
    }
    pub fn default_order() -> Vec<Self> {
        vec![Self::Atmos, Self::DdPlus, Self::Dd, Self::DtsX, Self::DtsHdMa, Self::DtsHd,
             Self::DtsEs, Self::Dts, Self::Truehd, Self::Opus, Self::Flac, Self::Aac, Self::Unknown]
    }
}

/// Ports `DebridStreamAudioChannel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamAudioChannel {
    #[serde(rename = "CH_7_1")]
    Ch7_1,
    #[serde(rename = "CH_6_1")]
    Ch6_1,
    #[serde(rename = "CH_5_1")]
    Ch5_1,
    #[serde(rename = "CH_2_0")]
    Ch2_0,
    Unknown,
}

impl DebridStreamAudioChannel {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Ch7_1 => "7.1", Self::Ch6_1 => "6.1", Self::Ch5_1 => "5.1",
            Self::Ch2_0 => "2.0", Self::Unknown => "Unknown",
        }
    }
    pub fn default_order() -> Vec<Self> {
        vec![Self::Ch7_1, Self::Ch6_1, Self::Ch5_1, Self::Ch2_0, Self::Unknown]
    }
}

/// Ports `DebridStreamEncode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamEncode {
    Av1,
    Hevc,
    Avc,
    Xvid,
    Divx,
    Unknown,
}

impl DebridStreamEncode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Av1 => "AV1", Self::Hevc => "HEVC", Self::Avc => "AVC",
            Self::Xvid => "XviD", Self::Divx => "DivX", Self::Unknown => "Unknown",
        }
    }
    pub fn default_order() -> Vec<Self> {
        vec![Self::Av1, Self::Hevc, Self::Avc, Self::Xvid, Self::Divx, Self::Unknown]
    }
}

/// Ports `DebridStreamLanguage` (code + label).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamLanguage {
    En,
    Hi,
    It,
    Es,
    Fr,
    De,
    Pt,
    Pl,
    Cs,
    La,
    Ja,
    Ko,
    Zh,
    Multi,
    Unknown,
}

impl DebridStreamLanguage {
    /// Declaration order (Kotlin `entries`), used by the language
    /// word regexes in presentation.
    pub fn all() -> Vec<Self> {
        vec![Self::En, Self::Hi, Self::It, Self::Es, Self::Fr, Self::De, Self::Pt, Self::Pl,
             Self::Cs, Self::La, Self::Ja, Self::Ko, Self::Zh, Self::Multi, Self::Unknown]
    }
    pub fn code(&self) -> &'static str {
        match self {
            Self::En => "en", Self::Hi => "hi", Self::It => "it", Self::Es => "es",
            Self::Fr => "fr", Self::De => "de", Self::Pt => "pt", Self::Pl => "pl",
            Self::Cs => "cs", Self::La => "la", Self::Ja => "ja", Self::Ko => "ko",
            Self::Zh => "zh", Self::Multi => "multi", Self::Unknown => "unknown",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::En => "English", Self::Hi => "Hindi", Self::It => "Italian",
            Self::Es => "Spanish", Self::Fr => "French", Self::De => "German",
            Self::Pt => "Portuguese", Self::Pl => "Polish", Self::Cs => "Czech",
            Self::La => "Latino", Self::Ja => "Japanese", Self::Ko => "Korean",
            Self::Zh => "Chinese", Self::Multi => "Multi", Self::Unknown => "Unknown",
        }
    }
}

/// Ports `DebridStreamSortKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamSortKey {
    Resolution,
    Quality,
    VisualTag,
    AudioTag,
    AudioChannel,
    Encode,
    Size,
    Language,
    ReleaseGroup,
}

impl Default for DebridStreamSortKey {
    fn default() -> Self { Self::Resolution }
}

impl DebridStreamSortKey {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Resolution => "Resolution", Self::Quality => "Quality",
            Self::VisualTag => "Visual tag", Self::AudioTag => "Audio",
            Self::AudioChannel => "Audio channel", Self::Encode => "Encode",
            Self::Size => "Size", Self::Language => "Language",
            Self::ReleaseGroup => "Release group",
        }
    }
}

/// Ports `DebridStreamSortDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DebridStreamSortDirection {
    Asc,
    Desc,
}

impl Default for DebridStreamSortDirection {
    fn default() -> Self { Self::Desc }
}

/// Ports `DebridStreamSortCriterion`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebridStreamSortCriterion {
    #[serde(default)]
    pub key: DebridStreamSortKey,
    #[serde(default)]
    pub direction: DebridStreamSortDirection,
}

impl Default for DebridStreamSortCriterion {
    fn default() -> Self {
        Self { key: DebridStreamSortKey::Resolution, direction: DebridStreamSortDirection::Desc }
    }
}

impl DebridStreamSortCriterion {
    /// Kotlin `originalOrder` — the default (no re-sorting).
    pub fn original_order() -> Vec<Self> { Vec::new() }
    /// Kotlin `defaultOrder` — quality ladder ending in size desc.
    pub fn default_order() -> Vec<Self> {
        use DebridStreamSortDirection::Desc as D;
        use DebridStreamSortKey as K;
        vec![
            Self { key: K::Resolution, direction: D },
            Self { key: K::Quality, direction: D },
            Self { key: K::VisualTag, direction: D },
            Self { key: K::AudioTag, direction: D },
            Self { key: K::AudioChannel, direction: D },
            Self { key: K::Encode, direction: D },
            Self { key: K::Size, direction: D },
        ]
    }
}

fn default_preferred_resolutions() -> Vec<DebridStreamResolution> { DebridStreamResolution::default_order() }
fn default_preferred_qualities() -> Vec<DebridStreamQuality> { DebridStreamQuality::default_order() }
fn default_preferred_visual_tags() -> Vec<DebridStreamVisualTag> { DebridStreamVisualTag::default_order() }
fn default_preferred_audio_tags() -> Vec<DebridStreamAudioTag> { DebridStreamAudioTag::default_order() }
fn default_preferred_audio_channels() -> Vec<DebridStreamAudioChannel> { DebridStreamAudioChannel::default_order() }
fn default_preferred_encodes() -> Vec<DebridStreamEncode> { DebridStreamEncode::default_order() }

/// Stream presentation preferences. Ports `DebridStreamPreferences`
/// in full (Phase 5 step 5); field defaults mirror the Kotlin
/// data class so a blob missing a list reads as the Kotlin default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    #[serde(default = "default_preferred_resolutions")]
    pub preferred_resolutions: Vec<DebridStreamResolution>,
    #[serde(default)]
    pub required_resolutions: Vec<DebridStreamResolution>,
    #[serde(default)]
    pub excluded_resolutions: Vec<DebridStreamResolution>,
    #[serde(default = "default_preferred_qualities")]
    pub preferred_qualities: Vec<DebridStreamQuality>,
    #[serde(default)]
    pub required_qualities: Vec<DebridStreamQuality>,
    #[serde(default)]
    pub excluded_qualities: Vec<DebridStreamQuality>,
    #[serde(default = "default_preferred_visual_tags")]
    pub preferred_visual_tags: Vec<DebridStreamVisualTag>,
    #[serde(default)]
    pub required_visual_tags: Vec<DebridStreamVisualTag>,
    #[serde(default)]
    pub excluded_visual_tags: Vec<DebridStreamVisualTag>,
    #[serde(default = "default_preferred_audio_tags")]
    pub preferred_audio_tags: Vec<DebridStreamAudioTag>,
    #[serde(default)]
    pub required_audio_tags: Vec<DebridStreamAudioTag>,
    #[serde(default)]
    pub excluded_audio_tags: Vec<DebridStreamAudioTag>,
    #[serde(default = "default_preferred_audio_channels")]
    pub preferred_audio_channels: Vec<DebridStreamAudioChannel>,
    #[serde(default)]
    pub required_audio_channels: Vec<DebridStreamAudioChannel>,
    #[serde(default)]
    pub excluded_audio_channels: Vec<DebridStreamAudioChannel>,
    #[serde(default = "default_preferred_encodes")]
    pub preferred_encodes: Vec<DebridStreamEncode>,
    #[serde(default)]
    pub required_encodes: Vec<DebridStreamEncode>,
    #[serde(default)]
    pub excluded_encodes: Vec<DebridStreamEncode>,
    #[serde(default)]
    pub preferred_languages: Vec<DebridStreamLanguage>,
    #[serde(default)]
    pub required_languages: Vec<DebridStreamLanguage>,
    #[serde(default)]
    pub excluded_languages: Vec<DebridStreamLanguage>,
    #[serde(default)]
    pub required_release_groups: Vec<String>,
    #[serde(default)]
    pub excluded_release_groups: Vec<String>,
    #[serde(default)]
    pub sort_criteria: Vec<DebridStreamSortCriterion>,
}

impl Default for DebridStreamPreferences {
    fn default() -> Self {
        Self {
            max_results: 0,
            max_per_resolution: 0,
            max_per_quality: 0,
            size_min_gb: 0,
            size_max_gb: 0,
            preferred_resolutions: DebridStreamResolution::default_order(),
            required_resolutions: Vec::new(),
            excluded_resolutions: Vec::new(),
            preferred_qualities: DebridStreamQuality::default_order(),
            required_qualities: Vec::new(),
            excluded_qualities: Vec::new(),
            preferred_visual_tags: DebridStreamVisualTag::default_order(),
            required_visual_tags: Vec::new(),
            excluded_visual_tags: Vec::new(),
            preferred_audio_tags: DebridStreamAudioTag::default_order(),
            required_audio_tags: Vec::new(),
            excluded_audio_tags: Vec::new(),
            preferred_audio_channels: DebridStreamAudioChannel::default_order(),
            required_audio_channels: Vec::new(),
            excluded_audio_channels: Vec::new(),
            preferred_encodes: DebridStreamEncode::default_order(),
            required_encodes: Vec::new(),
            excluded_encodes: Vec::new(),
            preferred_languages: Vec::new(),
            required_languages: Vec::new(),
            excluded_languages: Vec::new(),
            required_release_groups: Vec::new(),
            excluded_release_groups: Vec::new(),
            sort_criteria: DebridStreamSortCriterion::original_order(),
        }
    }
}

impl DebridStreamPreferences {
    /// Ports `DebridStreamPreferences.normalized()`: clamp numerics,
    /// empty preferred lists become the default order, release-group
    /// lists are trimmed/filtered/deduped (order preserved).
    pub fn normalized(&self) -> Self {
        fn fill<T: Clone>(list: &[T], default: Vec<T>) -> Vec<T> {
            if list.is_empty() { default } else { list.to_vec() }
        }
        fn groups(list: &[String]) -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for g in list {
                let t = g.trim().to_string();
                if !t.is_empty() && !out.contains(&t) {
                    out.push(t);
                }
            }
            out
        }
        Self {
            max_results: if self.max_results <= 0 { 0 } else { self.max_results.clamp(1, 100) },
            max_per_resolution: self.max_per_resolution.clamp(0, 100),
            max_per_quality: self.max_per_quality.clamp(0, 100),
            size_min_gb: self.size_min_gb.clamp(0, 100),
            size_max_gb: self.size_max_gb.clamp(0, 100),
            preferred_resolutions: fill(&self.preferred_resolutions, DebridStreamResolution::default_order()),
            required_resolutions: self.required_resolutions.clone(),
            excluded_resolutions: self.excluded_resolutions.clone(),
            preferred_qualities: fill(&self.preferred_qualities, DebridStreamQuality::default_order()),
            required_qualities: self.required_qualities.clone(),
            excluded_qualities: self.excluded_qualities.clone(),
            preferred_visual_tags: fill(&self.preferred_visual_tags, DebridStreamVisualTag::default_order()),
            required_visual_tags: self.required_visual_tags.clone(),
            excluded_visual_tags: self.excluded_visual_tags.clone(),
            preferred_audio_tags: fill(&self.preferred_audio_tags, DebridStreamAudioTag::default_order()),
            required_audio_tags: self.required_audio_tags.clone(),
            excluded_audio_tags: self.excluded_audio_tags.clone(),
            preferred_audio_channels: fill(&self.preferred_audio_channels, DebridStreamAudioChannel::default_order()),
            required_audio_channels: self.required_audio_channels.clone(),
            excluded_audio_channels: self.excluded_audio_channels.clone(),
            preferred_encodes: fill(&self.preferred_encodes, DebridStreamEncode::default_order()),
            required_encodes: self.required_encodes.clone(),
            excluded_encodes: self.excluded_encodes.clone(),
            preferred_languages: self.preferred_languages.clone(),
            required_languages: self.required_languages.clone(),
            excluded_languages: self.excluded_languages.clone(),
            required_release_groups: groups(&self.required_release_groups),
            excluded_release_groups: groups(&self.excluded_release_groups),
            sort_criteria: self.sort_criteria.clone(),
        }
    }
}

/// Default name/description templates (DebridStreamFormatterDefaults).
/// Kept byte-identical to the settings repository constants in
/// `ruvio-debrid` (Phase 5 step 2).
pub const DEBRID_DEFAULT_NAME_TEMPLATE: &str = "{stream.resolution::exists[\"{stream.resolution} \"||\"\"]}{service.shortName::exists[\"{service.shortName}\"||\"Cloud\"]}{stream.type::=usenet::or::stream.type::=server[\"\"||\" Instant\"]}";
pub const DEBRID_DEFAULT_DESCRIPTION_TEMPLATE: &str = "";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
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

    /// Ports `hasCustomStreamFormatting`: the built-in default name
    /// template is non-blank, so this is true unless both stored
    /// templates are blank AND the defaults were blanked upstream.
    pub fn has_custom_stream_formatting(&self) -> bool {
        !DEBRID_DEFAULT_NAME_TEMPLATE.trim().is_empty()
            || !DEBRID_DEFAULT_DESCRIPTION_TEMPLATE.trim().is_empty()
            || !self.stream_name_template.trim().is_empty()
            || !self.stream_description_template.trim().is_empty()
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
