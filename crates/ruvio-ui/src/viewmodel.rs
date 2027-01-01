//! Presentation models mapped from `ruvio-models` backend types.
//!
//! These are the structs shells render: poster cards in rails/grids,
//! continue-watching cards with progress, the details page, profile
//! chips, and settings rows. Mapping functions live here (not in shells)
//! so every renderer shows identical labels/subtitles.

use ruvio_models::{LibraryItem, MetaDetails, MetaPreview, NuvioProfile, WatchProgressEntry};

use super::format;

fn is_series_type(media_type: &str) -> bool {
    matches!(media_type.to_ascii_lowercase().as_str(), "series" | "tv" | "tvshow" | "show")
}

fn subtitle_line(release_info: Option<&str>, rating: Option<&str>) -> String {
    [release_info.map(|s| s.trim()), rating.map(|s| s.trim())]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Card shown in home rails, search results, and library grids.
#[derive(Debug, Clone, PartialEq)]
pub struct PosterCard {
    pub id: String,
    pub media_type: String,
    pub title: String,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub subtitle: String,
    pub is_series: bool,
}

impl PosterCard {
    pub fn from_meta_preview(meta: &MetaPreview) -> Self {
        Self {
            id: meta.id.clone(),
            media_type: meta.media_type.clone(),
            title: meta.name.clone(),
            poster: meta.poster.clone(),
            backdrop: meta.background.clone(),
            subtitle: subtitle_line(meta.release_info.as_deref(), meta.imdb_rating.as_deref()),
            is_series: is_series_type(&meta.media_type),
        }
    }

    pub fn from_library_item(item: &LibraryItem) -> Self {
        Self {
            id: item.id.clone(),
            media_type: item.media_type.clone(),
            title: item.name.clone(),
            poster: item.poster.clone().or_else(|| item.raw_poster_url.clone()).or_else(|| item.landscape_poster.clone()),
            backdrop: item.banner.clone(),
            subtitle: subtitle_line(item.release_info.as_deref(), item.imdb_rating.as_deref()),
            is_series: is_series_type(&item.media_type),
        }
    }
}

/// A horizontally scrolling home/catalog rail.
#[derive(Debug, Clone, PartialEq)]
pub struct Rail {
    pub id: String,
    pub title: String,
    pub cards: Vec<PosterCard>,
}

impl Rail {
    pub fn from_previews(id: impl Into<String>, title: impl Into<String>, metas: &[MetaPreview]) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            cards: metas.iter().map(PosterCard::from_meta_preview).collect(),
        }
    }
}

/// Continue-watching card with progress fraction and remaining time.
#[derive(Debug, Clone, PartialEq)]
pub struct ContinueWatchingCard {
    pub parent_id: String,
    pub media_type: String,
    pub video_id: String,
    pub title: String,
    pub episode_label: String,
    pub episode_title: Option<String>,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub progress_fraction: f64,
    pub remaining_label: String,
    pub is_completed: bool,
}

impl ContinueWatchingCard {
    pub fn from_entry(entry: &WatchProgressEntry) -> Self {
        let fraction = if let Some(p) = entry.progress_percent {
            (p / 100.0).clamp(0.0, 1.0)
        } else if let Some(f) = entry.completion_fraction {
            f.clamp(0.0, 1.0)
        } else if entry.duration_ms > 0 {
            (entry.last_position_ms as f64 / entry.duration_ms as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let remaining_label = if entry.duration_ms > entry.last_position_ms && entry.last_position_ms >= 0 {
            format!("{} left", format::format_clock_ms(entry.duration_ms - entry.last_position_ms))
        } else {
            String::new()
        };
        Self {
            parent_id: entry.parent_meta_id.clone(),
            media_type: entry.parent_meta_type.clone(),
            video_id: entry.video_id.clone(),
            title: entry.title.clone(),
            episode_label: format::episode_label(entry.season_number, entry.episode_number),
            episode_title: entry.episode_title.clone(),
            poster: entry.poster.clone(),
            backdrop: entry.background.clone(),
            progress_fraction: fraction,
            remaining_label,
            is_completed: entry.is_completed,
        }
    }

    pub fn progress_percent_label(&self) -> String {
        format::format_percent(self.progress_fraction)
    }
}

/// Everything the details page renders above the episode list.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailView {
    pub id: String,
    pub media_type: String,
    pub title: String,
    pub overview: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub logo: Option<String>,
    /// "2011–2019 · 49m · TV-14 · ★ 8.9" style single line.
    pub meta_line: String,
    pub genres: Vec<String>,
    pub cast_names: Vec<String>,
    pub is_series: bool,
    pub imdb_id: Option<String>,
    /// More-like-this poster cards.
    pub more_like_this: Vec<PosterCard>,
}

impl DetailView {
    pub fn from_details(details: &MetaDetails) -> Self {
        let meta_line = [
            format::year_range(details.release_info.as_deref(), details.last_air_date.as_deref()),
            details.runtime.clone().unwrap_or_default(),
            details.age_rating.clone().unwrap_or_default(),
            details.imdb_rating.clone().unwrap_or_default(),
        ]
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        Self {
            id: details.id.clone(),
            media_type: details.media_type.clone(),
            title: details.name.clone(),
            overview: details.description.clone().unwrap_or_default(),
            poster: details.poster.clone(),
            background: details.background.clone(),
            logo: details.logo.clone(),
            meta_line,
            genres: details.genres.clone(),
            cast_names: details.cast.iter().map(|p| p.name.clone()).filter(|n| !n.is_empty()).collect(),
            is_series: is_series_type(&details.media_type),
            imdb_id: details.imdb_id.clone(),
            more_like_this: details.more_like_this.iter().map(PosterCard::from_meta_preview).collect(),
        }
    }
}

/// Profile avatar chip (settings + profile picker).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileChip {
    pub id: String,
    pub name: String,
    pub initials: String,
    pub color_hex: String,
    pub avatar_url: Option<String>,
}

impl ProfileChip {
    pub fn from_profile(profile: &NuvioProfile) -> Self {
        Self {
            id: profile.id.clone(),
            name: profile.name.clone(),
            initials: format::initials(&profile.name),
            color_hex: profile.avatar_color_hex.clone(),
            avatar_url: profile.avatar_url.clone(),
        }
    }
}

/// One row in the Settings root list.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsRow {
    pub page: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
}

/// Settings root entries, mirroring the Kotlin settings destinations.
pub fn settings_rows() -> Vec<SettingsRow> {
    vec![
        SettingsRow { page: "appearance", title: "Appearance", subtitle: "Theme, AMOLED, layout" },
        SettingsRow { page: "account", title: "Account", subtitle: "Sign-in and profiles" },
        SettingsRow { page: "home", title: "Home screen", subtitle: "Rows and ordering" },
        SettingsRow { page: "catalogs", title: "Catalogs", subtitle: "Addon catalog visibility" },
        SettingsRow { page: "addons", title: "Addons", subtitle: "Installed addons" },
        SettingsRow { page: "plugins", title: "Plugins", subtitle: "Scrapers and settings" },
        SettingsRow { page: "debrid", title: "Debrid", subtitle: "TorBox, Premiumize, Real-Debrid" },
        SettingsRow { page: "servers", title: "Media servers", subtitle: "Jellyfin, Plex, Silo" },
        SettingsRow { page: "tracking", title: "Tracking", subtitle: "Trakt, Simkl, MDBList" },
        SettingsRow { page: "downloads", title: "Downloads", subtitle: "Offline library" },
        SettingsRow { page: "party", title: "Watch Party", subtitle: "Room code and guests" },
        SettingsRow { page: "collections", title: "Collections", subtitle: "Your curated lists" },
        SettingsRow { page: "updater", title: "Updates", subtitle: "Stable/beta channel" },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_models::{MetaDetails, MetaPreview, WatchProgressEntry};

    #[test]
    fn card_from_preview() {
        let meta = MetaPreview {
            id: "tmdb:1".into(),
            media_type: "series".into(),
            name: "Dark".into(),
            release_info: Some("2017".into()),
            imdb_rating: Some("8.7".into()),
            ..Default::default()
        };
        let card = PosterCard::from_meta_preview(&meta);
        assert!(card.is_series);
        assert_eq!(card.subtitle, "2017 · 8.7");
    }

    #[test]
    fn continue_watching_fraction_and_remaining() {
        let entry = WatchProgressEntry {
            extra: Default::default(),
            last_source_url: None,
            content_type: "series".into(),
            parent_meta_id: "tt1".into(),
            parent_meta_type: "series".into(),
            video_id: "tt1:1:1".into(),
            title: "Show".into(),
            logo: None,
            poster: None,
            background: None,
            season_number: Some(2),
            episode_number: Some(3),
            episode_title: None,
            episode_thumbnail: None,
            last_position_ms: 1_800_000,
            duration_ms: 3_600_000,
            last_updated_epoch_ms: 0,
            provider_name: None,
            provider_addon_id: None,
            last_stream_title: None,
            last_stream_subtitle: None,
            pause_description: None,
            is_completed: false,
            progress_percent: None,
            completion_fraction: None,
            source: "local".into(),
            tracking_provider_id: None,
            tracking_provider_item_id: None,
            tracking_source_url: None,
            progress_key: None,
            excluded_next_up_seasons: Default::default(),
        };
        let card = ContinueWatchingCard::from_entry(&entry);
        assert_eq!(card.episode_label, "S02 · E03");
        assert!((card.progress_fraction - 0.5).abs() < 1e-9);
        assert_eq!(card.remaining_label, "30:00 left");
    }

    #[test]
    fn detail_meta_line() {
        let details = MetaDetails {
            id: "1".into(),
            media_type: "series".into(),
            name: "Show".into(),
            release_info: Some("2011".into()),
            last_air_date: Some("2019-05-01".into()),
            runtime: Some("49m".into()),
            age_rating: Some("TV-14".into()),
            imdb_rating: Some("8.9".into()),
            ..Default::default()
        };
        let view = DetailView::from_details(&details);
        assert!(view.is_series);
        assert!(view.meta_line.contains("2011–2019"), "{}", view.meta_line);
    }
}
