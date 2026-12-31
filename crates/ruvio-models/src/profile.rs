//! Profiles.
//! Ports: `features/profiles/ProfileModels.kt`. Supabase columns are snake_case.

use serde::{Deserialize, Serialize};

pub const MAX_PROFILES: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileCreationResult {
    Created,
    Failed,
    LimitReached,
    SignInRequired,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NuvioProfile {
    #[serde(default)]
    pub id: String,
    #[serde(default, rename = "user_id")]
    pub user_id: String,
    #[serde(default = "default_profile_index", rename = "profile_index")]
    pub profile_index: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_avatar_color", rename = "avatar_color_hex")]
    pub avatar_color_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "avatar_id")]
    pub avatar_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "avatar_url")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "profile_background_id")]
    pub profile_background_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "profile_background_url")]
    pub profile_background_url: Option<String>,
    #[serde(default, rename = "uses_primary_addons")]
    pub uses_primary_addons: bool,
    #[serde(default, rename = "uses_primary_plugins")]
    pub uses_primary_plugins: bool,
    #[serde(default, rename = "pin_enabled")]
    pub pin_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "pin_locked_until")]
    pub pin_locked_until: Option<String>,
    #[serde(default, rename = "created_at")]
    pub created_at: String,
    #[serde(default, rename = "updated_at")]
    pub updated_at: String,
}

fn default_profile_index() -> i64 { 1 }
fn default_avatar_color() -> String { "#1E88E5".to_string() }

impl Default for NuvioProfile {
    fn default() -> Self {
        Self {
            id: String::new(), user_id: String::new(), profile_index: 1, name: String::new(),
            avatar_color_hex: default_avatar_color(), avatar_id: None, avatar_url: None,
            profile_background_id: None, profile_background_url: None,
            uses_primary_addons: false, uses_primary_plugins: false, pin_enabled: false,
            pin_locked_until: None, created_at: String::new(), updated_at: String::new(),
        }
    }
}

/// Payload pushed to `sync_push_profiles` (subset of columns, snake_case).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfilePushPayload {
    #[serde(rename = "profile_index")]
    pub profile_index: i64,
    pub name: String,
    #[serde(rename = "avatar_color_hex")]
    pub avatar_color_hex: String,
    #[serde(default, rename = "uses_primary_addons")]
    pub uses_primary_addons: bool,
    #[serde(default, rename = "uses_primary_plugins")]
    pub uses_primary_plugins: bool,
    #[serde(default, rename = "avatar_id", skip_serializing_if = "Option::is_none")]
    pub avatar_id: Option<String>,
    #[serde(default, rename = "avatar_url", skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, rename = "profile_background_id", skip_serializing_if = "Option::is_none")]
    pub profile_background_id: Option<String>,
    #[serde(default, rename = "profile_background_url", skip_serializing_if = "Option::is_none")]
    pub profile_background_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PinVerifyResult {
    #[serde(default)]
    pub unlocked: bool,
    #[serde(default, rename = "retry_after_seconds")]
    pub retry_after_seconds: i64,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProfileState {
    pub profiles: Vec<NuvioProfile>,
    pub active_profile: Option<NuvioProfile>,
    pub is_loaded: bool,
    pub has_ever_selected_profile: bool,
    pub remember_last_profile_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvatarCatalogItem {
    pub id: String,
    #[serde(default, rename = "display_name")]
    pub display_name: String,
    #[serde(default, rename = "storage_path")]
    pub storage_path: String,
    #[serde(default = "default_avatar_category")]
    pub category: String,
    #[serde(default, rename = "sort_order")]
    pub sort_order: i64,
    #[serde(default = "default_true", rename = "is_active")]
    pub is_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "bg_color")]
    pub bg_color: Option<String>,
    /// Local-only fields (Kotlin `@Transient`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_image_url: Option<String>,
    #[serde(default)]
    pub member_only: bool,
}

fn default_avatar_category() -> String { "character".to_string() }
fn default_true() -> bool { true }

/// Parse `#RRGGBB`/`#AARRGGBB` to an ARGB u32 (Kotlin returns a Compose Color).
pub fn parse_hex_color(hex: &str) -> u32 {
    let cleaned = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    match cleaned.len() {
        6 => u32::from_str_radix(&format!("FF{cleaned}"), 16).unwrap_or(0xFF1E88E5),
        8 => u32::from_str_radix(cleaned, 16).unwrap_or(0xFF1E88E5),
        _ => 0xFF1E88E5,
    }
}

pub const PROFILE_COLORS: [&str; 16] = [
    "#1E88E5", "#E53935", "#43A047", "#FB8C00", "#8E24AA", "#00ACC1", "#F4511E", "#3949AB",
    "#C0CA33", "#D81B60", "#00897B", "#5E35B1", "#7CB342", "#039BE5", "#FFB300", "#6D4C41",
];

pub fn is_valid_avatar_url(url: &str) -> bool {
    let v = url.trim();
    v.len() <= 2048 && !v.chars().any(|c| c.is_whitespace()) && (v.starts_with("https://") || v.starts_with("http://"))
}

pub fn normalized_avatar_url(url: Option<&str>) -> Option<String> {
    url.map(str::trim).filter(|v| is_valid_avatar_url(v)).map(|v| v.to_string())
}
