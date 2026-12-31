//! Stremio addon protocol models.
//! Ports: `features/addons/AddonModels.kt`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddonManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "logo")]
    pub logo_url: Option<String>,
    #[serde(default)]
    pub resources: Vec<AddonResource>,
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(default, rename = "idPrefixes")]
    pub id_prefixes: Vec<String>,
    #[serde(default)]
    pub catalogs: Vec<AddonCatalog>,
    #[serde(default, rename = "behaviorHints")]
    pub behavior_hints: AddonBehaviorHints,
    /// URL the manifest was fetched from (transport base is derived from it).
    pub transport_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonResource {
    pub name: String,
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(default, rename = "idPrefixes")]
    pub id_prefixes: Vec<String>,
}

impl AddonManifest {
    pub fn supports_resource(&self, name: &str, media_type: &str, id: &str) -> bool {
        self.resources.iter().any(|r| {
            r.name == name
                && r.types.iter().any(|t| t == media_type)
                && (r.id_prefixes.is_empty() || r.id_prefixes.iter().any(|p| id.starts_with(p.as_str())))
        })
    }

    /// Nuvio-specific resources used by tracking addons.
    pub fn is_tracking_addon(&self) -> bool {
        self.resources
            .iter()
            .any(|r| r.name == ADDON_PLAYER_RESOURCE || r.name == ADDON_LIBRARY_RESOURCE)
    }
}

pub const ADDON_PLAYER_RESOURCE: &str = "player";
pub const ADDON_LIBRARY_RESOURCE: &str = "library";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddonCatalog {
    #[serde(rename = "type")]
    pub media_type: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub extra: Vec<AddonExtraProperty>,
    /// Short-form `extraRequired` names from the manifest.
    #[serde(default, rename = "extraRequired")]
    pub extra_required: Vec<String>,
    /// The manifest's `showInHome` flag, or null when undeclared.
    #[serde(default, rename = "showInHome")]
    pub show_in_home: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonExtraProperty {
    pub name: String,
    #[serde(default, rename = "isRequired")]
    pub is_required: bool,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default, rename = "optionsLimit")]
    pub options_limit: Option<i64>,
    /// The manifest's `default` value for this extra, if any.
    #[serde(default, rename = "default")]
    pub default_value: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonBehaviorHints {
    #[serde(default)]
    pub configurable: bool,
    #[serde(default)]
    pub configuration_required: bool,
    #[serde(default)]
    pub adult: bool,
    #[serde(default)]
    pub p2p: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManagedAddon {
    pub manifest_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<AddonManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_set_name: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub is_refreshing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

fn default_true() -> bool {
    true
}

impl ManagedAddon {
    pub fn is_active(&self) -> bool {
        self.enabled && self.manifest.is_some()
    }

    pub fn display_title(&self) -> String {
        if let Some(name) = self.user_set_name.as_deref().filter(|s| !s.trim().is_empty()) {
            if self.manifest.as_ref().map(|m| m.name.as_str()) != Some(name) {
                return name.to_string();
            }
        }
        if let Some(m) = &self.manifest {
            return m.name.clone();
        }
        let tail = self
            .manifest_url
            .split('?')
            .next()
            .unwrap_or("")
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        if tail.is_empty() {
            "Add-on".to_string()
        } else {
            tail
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AddonOverview {
    pub total_addons: usize,
    pub active_addons: usize,
    pub total_catalogs: usize,
}

pub fn addons_overview(addons: &[ManagedAddon]) -> AddonOverview {
    AddonOverview {
        total_addons: addons.len(),
        active_addons: addons.iter().filter(|a| a.is_active()).count(),
        total_catalogs: addons
            .iter()
            .filter(|a| a.enabled)
            .map(|a| a.manifest.as_ref().map(|m| m.catalogs.len()).unwrap_or(0))
            .sum(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AddAddonResult {
    Success(AddonManifest),
    TrackingConsentRequired(AddonManifest),
    Error(String),
}
