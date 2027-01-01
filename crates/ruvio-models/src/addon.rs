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
        if tail.trim().is_empty() {
            // Kotlin `Res.string.generic_addon` ("Addon", strings.xml:1969).
            "Addon".to_string()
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

/// Kotlin `AddonsUiState` (AddonModels.kt): the manager's addon
/// list. The Rust manager mirrors it as a snapshot getter.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AddonsUiState {
    pub addons: Vec<ManagedAddon>,
}

/// Kotlin `List<ManagedAddon>.enabledAddons()`.
pub fn enabled_addons(addons: &[ManagedAddon]) -> Vec<&ManagedAddon> {
    addons.iter().filter(|a| a.enabled).collect()
}

/// Kotlin `hasPendingEnabledManifests()`: any enabled addon still
/// refreshing (manifest unresolved).
pub fn has_pending_enabled_manifests(addons: &[ManagedAddon]) -> bool {
    addons.iter().any(|a| a.enabled && a.is_refreshing)
}

/// Kotlin `isWaitingForFirstEnabledManifest()`.
pub fn is_waiting_for_first_enabled_manifest(addons: &[ManagedAddon]) -> bool {
    let enabled = enabled_addons(addons);
    !enabled.is_empty()
        && enabled.iter().all(|a| a.manifest.is_none())
        && enabled.iter().any(|a| a.is_refreshing)
}

/// Kotlin `firstEnabledManifestError()`: first non-blank error of
/// an enabled, manifest-less addon.
pub fn first_enabled_manifest_error(addons: &[ManagedAddon]) -> Option<&str> {
    addons
        .iter()
        .filter(|a| a.enabled && a.manifest.is_none())
        .filter_map(|a| a.error_message.as_deref())
        .find(|m| !m.trim().is_empty())
}

#[derive(Debug, Clone, PartialEq)]
pub enum AddAddonResult {
    Success(AddonManifest),
    TrackingConsentRequired(AddonManifest),
    Error(String),
}

#[cfg(test)]
mod step6_helpers_tests {
    //! Mirrors commonTest `AddonModelsTest.kt`.

    use super::*;

    fn manifest(id: &str) -> AddonManifest {
        AddonManifest {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            version: "1.0.0".into(),
            logo_url: None,
            resources: vec![AddonResource {
                name: "catalog".into(),
                types: vec!["movie".into()],
                id_prefixes: Vec::new(),
            }],
            types: vec!["movie".into()],
            id_prefixes: Vec::new(),
            catalogs: vec![AddonCatalog {
                media_type: "movie".into(),
                id: "popular".into(),
                name: "Popular".into(),
                extra: Vec::new(),
                extra_required: Vec::new(),
                show_in_home: None,
            }],
            behavior_hints: AddonBehaviorHints::default(),
            transport_url: format!("https://{id}.example/manifest.json"),
        }
    }

    fn managed(url: &str, manifest: Option<AddonManifest>, enabled: bool) -> ManagedAddon {
        ManagedAddon {
            manifest_url: url.into(),
            manifest,
            user_set_name: None,
            enabled,
            is_refreshing: false,
            error_message: None,
        }
    }

    #[test]
    fn disabled_addon_is_installed_but_not_active() {
        let addon = managed(
            "https://example.test/manifest.json",
            Some(manifest("addon")),
            false,
        );
        assert!(!addon.is_active());
        let overview = addons_overview(&[addon]);
        assert_eq!(overview.active_addons, 0);
        assert_eq!(overview.total_catalogs, 0);
    }

    #[test]
    fn enabled_addons_helper_filters_disabled() {
        let enabled = managed("https://enabled.example/manifest.json", Some(manifest("enabled")), true);
        let disabled = managed("https://disabled.example/manifest.json", Some(manifest("disabled")), false);
        assert!(enabled.is_active());
        assert_eq!(enabled_addons(&[enabled.clone(), disabled]), vec![&enabled]);
    }

    #[test]
    fn pending_manifest_helpers_only_consider_enabled_unresolved() {
        let mut pending = managed("https://pending.example/manifest.json", None, true);
        pending.is_refreshing = true;
        let mut disabled_pending = managed("https://disabled.example/manifest.json", None, false);
        disabled_pending.is_refreshing = true;
        let loaded = managed("https://loaded.example/manifest.json", Some(manifest("loaded")), true);

        assert!(has_pending_enabled_manifests(&[pending.clone(), disabled_pending.clone()]));
        assert!(is_waiting_for_first_enabled_manifest(&[pending, disabled_pending]));
        assert!(!is_waiting_for_first_enabled_manifest(&[loaded.clone(), managed(
            "https://pending.example/manifest.json",
            None,
            true,
        )]));
    }

    #[test]
    fn manifest_error_helper_ignores_disabled_and_resolved() {
        let mut disabled_failure = managed("https://disabled.example/manifest.json", None, false);
        disabled_failure.error_message = Some("Disabled failure".into());
        let mut resolved_failure =
            managed("https://resolved.example/manifest.json", Some(manifest("resolved")), true);
        resolved_failure.error_message = Some("Stale refresh failure".into());
        let mut unresolved_failure = managed("https://failed.example/manifest.json", None, true);
        unresolved_failure.error_message = Some("Manifest failure".into());

        assert_eq!(
            first_enabled_manifest_error(&[disabled_failure, resolved_failure, unresolved_failure]),
            Some("Manifest failure")
        );
    }

    #[test]
    fn display_title_falls_back_to_generic_addon_for_blank_tail() {
        let addon = managed("https://x.example/", None, true);
        assert_eq!(addon.display_title(), "Addon");
        let named = managed("https://x.example/manifest.json", None, true);
        assert_eq!(named.display_title(), "manifest.json");
    }
}
