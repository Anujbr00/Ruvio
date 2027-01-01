//! TMDB image localization — port of `features/tmdb/TmdbImages.kt`
//! (Phase 4 step 2 pure helpers; tests ported from
//! `TmdbImagesTest.kt`).

use serde::{Deserialize, Serialize};

use crate::settings::normalize_tmdb_language;

/// `tmdbImageLanguages(language)`: `"<lang>,<normalized>,en,null"`
/// distinct-joined (Kotlin `listOf(...).distinct().joinToString(",")`).
pub fn tmdb_image_languages(language: &str) -> String {
    let normalized = normalize_tmdb_language(Some(language));
    let language_code = normalized.split('-').next().unwrap_or("");
    let mut out: Vec<&str> = Vec::new();
    for part in [language_code, normalized.as_str(), "en", "null"] {
        if !out.contains(&part) {
            out.push(part);
        }
    }
    out.join(",")
}

/// `TmdbImage` DTO (file_path / iso_639_1 / iso_3166_1).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmdbImage {
    #[serde(default, rename = "file_path")]
    pub file_path: Option<String>,
    #[serde(default, rename = "iso_639_1")]
    pub iso_639_1: Option<String>,
    #[serde(default, rename = "iso_3166_1")]
    pub iso_3166_1: Option<String>,
}

fn default_language_region(language_code: &str) -> Option<&'static str> {
    match language_code {
        "pt" => Some("PT"),
        "es" => Some("ES"),
        _ => None,
    }
}

/// `List<TmdbImage>.selectBestLocalizedImagePath(normalizedLanguage)`:
/// blank paths filtered; priority = exact region, same language
/// textless, same language, English, textless (stable order breaks
/// remaining ties, earliest first). Returns the trimmed path.
pub fn select_best_localized_image_path(
    images: &[TmdbImage],
    normalized_language: &str,
) -> Option<String> {
    let language_code = normalized_language.split('-').next().unwrap_or("");
    let region_after = normalized_language
        .split_once('-')
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let upper = region_after.to_uppercase();
    let region: Option<String> = if upper.chars().count() == 2 {
        Some(upper)
    } else {
        default_language_region(language_code).map(str::to_string)
    };

    let score = |image: &TmdbImage| {
        (
            image.iso_639_1.as_deref() == Some(language_code)
                && region.is_some()
                && image.iso_3166_1.as_deref() == region.as_deref(),
            image.iso_639_1.as_deref() == Some(language_code) && image.iso_3166_1.is_none(),
            image.iso_639_1.as_deref() == Some(language_code),
            image.iso_639_1.as_deref() == Some("en"),
            image.iso_639_1.is_none(),
        )
    };

    let mut best: Option<((u8, u8, u8, u8, u8), &TmdbImage)> = None;
    for image in images {
        let Some(path) = image.file_path.as_deref() else {
            continue;
        };
        if path.trim().is_empty() {
            continue;
        }
        let s = score(image);
        let key = (s.0 as u8, s.1 as u8, s.2 as u8, s.3 as u8, s.4 as u8);
        match best {
            None => best = Some((key, image)),
            Some((current, _)) if key > current => best = Some((key, image)),
            _ => {}
        }
    }
    best.map(|(_, image)| image.file_path.as_deref().unwrap_or("").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(path: Option<&str>, lang: Option<&str>, region: Option<&str>) -> TmdbImage {
        TmdbImage {
            file_path: path.map(str::to_string),
            iso_639_1: lang.map(str::to_string),
            iso_3166_1: region.map(str::to_string),
        }
    }

    /// Ported from TmdbImagesTest.kt (recorded-response case parsed
    /// from the same JSON shape).
    #[test]
    fn selected_language_backdrop_takes_priority() {
        let backdrops: Vec<TmdbImage> = serde_json::from_value(serde_json::json!([
            {"file_path": "/textless.jpg", "iso_639_1": null},
            {"file_path": "/english.jpg", "iso_639_1": "en"},
            {"file_path": "/malayalam.jpg", "iso_639_1": "ml"}
        ]))
        .unwrap();
        let logos: Vec<TmdbImage> = serde_json::from_value(serde_json::json!([
            {"file_path": "/logo.png", "iso_639_1": "ml"}
        ]))
        .unwrap();

        assert_eq!(
            select_best_localized_image_path(&backdrops, "ml").as_deref(),
            Some("/malayalam.jpg")
        );
        assert_eq!(
            select_best_localized_image_path(&logos, "ml").as_deref(),
            Some("/logo.png")
        );
    }

    #[test]
    fn regional_artwork_takes_priority_over_other_regions() {
        let images = vec![
            img(Some("/brazil.jpg"), Some("pt"), Some("BR")),
            img(Some("/portuguese.jpg"), Some("pt"), None),
            img(Some("/portugal.jpg"), Some("pt"), Some("PT")),
        ];
        assert_eq!(
            select_best_localized_image_path(&images, "pt-PT").as_deref(),
            Some("/portugal.jpg")
        );
        assert_eq!(
            select_best_localized_image_path(&images, "pt-BR").as_deref(),
            Some("/brazil.jpg")
        );
        assert_eq!(
            select_best_localized_image_path(&images, "pt").as_deref(),
            Some("/portugal.jpg")
        );
    }

    #[test]
    fn missing_region_falls_back_to_same_language_then_english_then_textless() {
        let images = vec![
            img(Some("/textless.jpg"), None, None),
            img(Some("/english.jpg"), Some("en"), None),
            img(Some("/brazil.jpg"), Some("pt"), Some("BR")),
            img(Some("/portuguese.jpg"), Some("pt"), None),
        ];
        assert_eq!(
            select_best_localized_image_path(&images, "pt-PT").as_deref(),
            Some("/portuguese.jpg")
        );
        assert_eq!(
            select_best_localized_image_path(&images[..3], "pt-PT").as_deref(),
            Some("/brazil.jpg")
        );
        assert_eq!(
            select_best_localized_image_path(&images[..2], "pt-PT").as_deref(),
            Some("/english.jpg")
        );
        assert_eq!(
            select_best_localized_image_path(&images[..1], "pt-PT").as_deref(),
            Some("/textless.jpg")
        );
    }

    #[test]
    fn unusable_localized_image_does_not_hide_valid_fallback() {
        let images = vec![
            img(Some(" "), Some("ml"), None),
            img(None, Some("ml"), None),
            img(Some("/english.jpg"), Some("en"), None),
        ];
        assert_eq!(
            select_best_localized_image_path(&images, "ml").as_deref(),
            Some("/english.jpg")
        );
        assert_eq!(select_best_localized_image_path(&[], "ml"), None);
        assert_eq!(select_best_localized_image_path(&images[..2], "ml"), None);
    }

    #[test]
    fn image_language_query_includes_configured_language_and_fallbacks() {
        assert_eq!(tmdb_image_languages("ml"), "ml,en,null");
        assert_eq!(tmdb_image_languages("pt_BR"), "pt,pt-BR,en,null");
        assert_eq!(tmdb_image_languages("es-419"), "es,es-MX,en,null");
        assert_eq!(tmdb_image_languages("en"), "en,null");
    }
}
