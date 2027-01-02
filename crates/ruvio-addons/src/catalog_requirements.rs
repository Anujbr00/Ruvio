//! Catalog extra-requirement helpers.
//! Ports `features/addons/AddonCatalogRequirements.kt`.

use ruvio_models::AddonCatalog;

/// Names of the catalog's required extras, from both
/// `extra[].isRequired` and `extraRequired` (trimmed, non-blank).
pub fn required_extra_names(catalog: &AddonCatalog) -> Vec<String> {
    catalog
        .extra
        .iter()
        .filter(|e| e.is_required)
        .map(|e| e.name.clone())
        .chain(catalog.extra_required.iter().cloned())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect()
}

/// True when the catalog requires the extra `name` (either form),
/// case-insensitive.
pub fn requires_extra(catalog: &AddonCatalog, name: &str) -> bool {
    required_extra_names(catalog)
        .iter()
        .any(|required| required.eq_ignore_ascii_case(name))
}

/// True when the catalog can only be used through search (it
/// requires a `search` extra).
pub fn is_search_only_catalog(catalog: &AddonCatalog) -> bool {
    requires_extra(catalog, "search")
}

/// The manifest `default` of the catalog's required `genre`, so
/// it can be requested without the user picking a genre. Null
/// when `genre` isn't required or has no default. A required
/// genre's own default wins; otherwise the first genre default.
pub fn required_genre_default(catalog: &AddonCatalog) -> Option<String> {
    if !requires_extra(catalog, "genre") {
        return None;
    }
    let genres_with_default: Vec<_> = catalog
        .extra
        .iter()
        .filter(|extra| {
            extra.name.trim().eq_ignore_ascii_case("genre")
                && extra
                    .default_value
                    .as_deref()
                    .is_some_and(|d| !d.trim().is_empty())
        })
        .collect();
    let chosen = genres_with_default
        .iter()
        .find(|extra| extra.is_required)
        .or_else(|| genres_with_default.first())?;
    chosen
        .default_value
        .as_deref()
        .map(|d| d.trim().to_string())
}

/// Whether a catalog request that sends only `genre` satisfies
/// every required extra (mobile catalog requests can't fill any
/// other required extra).
pub fn can_be_requested_with(catalog: &AddonCatalog, genre: Option<&str>) -> bool {
    let has_genre = genre.is_some_and(|g| !g.trim().is_empty());
    required_extra_names(catalog)
        .iter()
        .all(|name| name.eq_ignore_ascii_case("genre") && has_genre)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_models::AddonExtraProperty;

    fn extra(name: &str, is_required: bool, default: Option<&str>) -> AddonExtraProperty {
        AddonExtraProperty {
            name: name.into(),
            is_required,
            options: Vec::new(),
            options_limit: None,
            default_value: default.map(str::to_string),
        }
    }

    fn make_catalog(extra: Vec<AddonExtraProperty>, extra_required: Vec<&str>) -> AddonCatalog {
        AddonCatalog {
            media_type: "movie".into(),
            id: "c".into(),
            name: "C".into(),
            extra,
            extra_required: extra_required.into_iter().map(str::to_string).collect(),
            show_in_home: None,
        }
    }

    #[test]
    fn required_names_merge_both_forms_trimmed() {
        let catalog = make_catalog(
            vec![extra(" genre ", true, None), extra("year", false, None)],
            vec!["search", " ", ""],
        );
        assert_eq!(
            required_extra_names(&catalog),
            vec!["genre".to_string(), "search".to_string()]
        );
        assert!(requires_extra(&catalog, "GENRE"));
        assert!(requires_extra(&catalog, "Search"));
        assert!(!requires_extra(&catalog, "year"));
        assert!(is_search_only_catalog(&catalog));
    }

    #[test]
    fn genre_default_prefers_required_then_first() {
        let catalog = make_catalog(
            vec![
                extra("Genre", false, Some("  Drama ")),
                extra("genre", true, Some("Action")),
            ],
            vec![],
        );
        assert_eq!(required_genre_default(&catalog).as_deref(), Some("Action"));

        let optional_only = make_catalog(vec![extra("genre", false, Some("Drama"))], vec!["genre"]);
        assert_eq!(
            required_genre_default(&optional_only).as_deref(),
            Some("Drama")
        );

        let blank_default = make_catalog(vec![extra("genre", true, Some("  "))], vec![]);
        assert_eq!(required_genre_default(&blank_default), None);

        let not_required = make_catalog(vec![extra("genre", false, Some("Drama"))], vec![]);
        assert_eq!(required_genre_default(&not_required), None);
    }

    #[test]
    fn requestable_with_only_genre() {
        let genre_only = make_catalog(vec![extra("genre", true, None)], vec![]);
        assert!(can_be_requested_with(&genre_only, Some("Action")));
        assert!(!can_be_requested_with(&genre_only, None));
        assert!(!can_be_requested_with(&genre_only, Some(" ")));

        let extra_required = make_catalog(vec![], vec!["genre", "year"]);
        assert!(!can_be_requested_with(&extra_required, Some("Action")));

        let none_required = make_catalog(vec![], vec![]);
        assert!(can_be_requested_with(&none_required, None));
    }
}
