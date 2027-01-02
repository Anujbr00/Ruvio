//! Add-on list rows: the pure part of `AddonListRows.kt`
//! (phase 4 design Q10-A — the Compose `rememberAddonListRows`
//! and the drag-move glue are excluded). Built-in Usenet
//! placement logic ports `BuiltInUsenetOrder.index` from
//! `features/usenet/BuiltInUsenetOrder.kt`; its `move`/
//! `sourceOrder` helpers belong with the Usenet phase.
//!
//! Q10 parameter mapping: Kotlin takes the whole
//! `UsenetSourceConfiguration?`; the pure builder only reads
//! `addonsAbove`, so [`BuiltInUsenetRow`] carries exactly that:
//! outer `None` = no built-in row, `addons_above: None` =
//! sources present but never moved (row lists last).

use ruvio_models::ManagedAddon;

pub const ADDON_ROW_KEY_PREFIX: &str = "addon-row:";
pub const BUILT_IN_USENET_ROW_KEY: &str = "addon-row-built-in-usenet";

/// One row of the add-ons list.
#[derive(Debug, Clone, PartialEq)]
pub enum AddonListRow {
    Installed(ManagedAddon),
    /// Built-in Usenet sources row; `addons_above` mirrors
    /// `UsenetSourceConfiguration.addonsAbove` (`None` = never
    /// moved, listed last).
    BuiltInUsenet { addons_above: Option<Vec<String>> },
}

impl AddonListRow {
    /// Kotlin `reorderKey`.
    pub fn reorder_key(&self) -> String {
        match self {
            AddonListRow::Installed(addon) => {
                format!("{ADDON_ROW_KEY_PREFIX}{}", addon.manifest_url)
            }
            AddonListRow::BuiltInUsenet { .. } => BUILT_IN_USENET_ROW_KEY.to_string(),
        }
    }
}

/// Placement input for the built-in Usenet row (see module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltInUsenetRow<'a> {
    pub addons_above: Option<&'a [String]>,
}

/// Kotlin `buildAddonListRows`: installed addons in order, with
/// the built-in Usenet row inserted after the lowest addon still
/// placed above it (coerced into range).
pub fn build_addon_list_rows(
    addons: &[ManagedAddon],
    usenet: Option<BuiltInUsenetRow<'_>>,
) -> Vec<AddonListRow> {
    let mut rows: Vec<AddonListRow> = addons
        .iter()
        .map(|addon| AddonListRow::Installed(addon.clone()))
        .collect();
    if let Some(row) = usenet {
        let urls: Vec<String> = addons.iter().map(|a| a.manifest_url.clone()).collect();
        let index = built_in_usenet_index(&urls, row.addons_above);
        let index = index.min(rows.len());
        rows.insert(
            index,
            AddonListRow::BuiltInUsenet {
                addons_above: row.addons_above.map(|above| above.to_vec()),
            },
        );
    }
    rows
}

/// Kotlin `isAddonListRowKey`.
pub fn is_addon_list_row_key(key: &str) -> bool {
    key == BUILT_IN_USENET_ROW_KEY || key.starts_with(ADDON_ROW_KEY_PREFIX)
}

/// Kotlin `BuiltInUsenetOrder.index`: the index in `addon_urls`
/// at which built-in Usenet is listed — after the lowest of the
/// addons placed above it, or at the end when never moved.
pub fn built_in_usenet_index(addon_urls: &[String], addons_above: Option<&[String]>) -> usize {
    let Some(addons_above) = addons_above else {
        return addon_urls.len();
    };
    let above: std::collections::HashSet<String> =
        addons_above.iter().map(|url| usenet_order_key(url)).collect();
    addon_urls
        .iter()
        .rposition(|url| above.contains(&usenet_order_key(url)))
        .map(|index| index + 1)
        .unwrap_or(0)
}

fn usenet_order_key(url: &str) -> String {
    url.trim().trim_end_matches('/').to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addons() -> Vec<ManagedAddon> {
        ["https://a/manifest.json", "https://b/manifest.json"]
            .iter()
            .map(|url| ManagedAddon {
                manifest_url: url.to_string(),
                manifest: None,
                user_set_name: None,
                enabled: true,
                is_refreshing: false,
                error_message: None,
            })
            .collect()
    }

    fn keys(rows: &[AddonListRow]) -> Vec<String> {
        rows.iter().map(|r| r.reorder_key()).collect()
    }

    // Mirrors commonTest AddonListRowsTest.kt.
    #[test]
    fn without_usenet_the_rows_are_the_addons() {
        assert_eq!(
            keys(&build_addon_list_rows(&addons(), None)),
            vec![
                "addon-row:https://a/manifest.json",
                "addon-row:https://b/manifest.json"
            ]
        );
    }

    #[test]
    fn usenet_is_listed_below_the_addons_placed_above_it() {
        let rows = build_addon_list_rows(
            &addons(),
            Some(BuiltInUsenetRow {
                addons_above: Some(&["https://a/manifest.json".to_string()]),
            }),
        );
        assert_eq!(
            keys(&rows),
            vec![
                "addon-row:https://a/manifest.json",
                BUILT_IN_USENET_ROW_KEY,
                "addon-row:https://b/manifest.json"
            ]
        );
    }

    #[test]
    fn usenet_never_moved_is_listed_last() {
        let rows = build_addon_list_rows(
            &addons(),
            Some(BuiltInUsenetRow { addons_above: None }),
        );
        assert_eq!(rows.last().unwrap().reorder_key(), BUILT_IN_USENET_ROW_KEY);
    }

    #[test]
    fn only_addon_row_keys_are_addon_rows() {
        assert!(is_addon_list_row_key("addon-row:https://a/manifest.json"));
        assert!(is_addon_list_row_key(BUILT_IN_USENET_ROW_KEY));
        assert!(!is_addon_list_row_key("homescreen-catalog-row:a:movie:a1"));
    }

    #[test]
    fn index_matches_builtin_order_rules() {
        let urls = vec![
            "https://a/manifest.json".to_string(),
            "https://b/manifest.json".to_string(),
            "https://c/manifest.json".to_string(),
        ];
        assert_eq!(built_in_usenet_index(&urls, None), 3);
        assert_eq!(built_in_usenet_index(&urls, Some(&[])), 0);
        // Lowest still-installed placed-above addon wins; matching
        // trims, drops trailing slashes and ignores case.
        let above = vec!["HTTPS://B/manifest.json/".to_string()];
        assert_eq!(built_in_usenet_index(&urls, Some(&above)), 2);
        let gone = vec!["https://gone/manifest.json".to_string()];
        assert_eq!(built_in_usenet_index(&urls, Some(&gone)), 0);
    }
}
