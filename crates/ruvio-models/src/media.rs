//! Meta / media catalogue models.
//! Ports: `features/home/HomeModels.kt` (MetaPreview, PosterShape),
//! `features/details/MetaDetailsModels.kt`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::StreamItem;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PosterShape {
    #[default]
    Poster,
    Square,
    Landscape,
}

/// Lightweight catalogue entry (home rows, catalog grids, search results).
/// Field set mirrors Kotlin `MetaPreview` (HomeModels.kt); `background`,
/// `links` and `trailers` are Rust-side legacy fields the Kotlin catalog
/// parser never populates (`background` mirrors the resolved banner).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MetaPreview {
    pub id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster_shape: Option<PosterShape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "releaseInfo")]
    pub release_info: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rawReleaseDate")]
    pub raw_release_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popularity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "voteCount")]
    pub vote_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbRating")]
    pub imdb_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rawPosterUrl")]
    pub raw_poster_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "landscapePoster")]
    pub landscape_poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rawLandscapePosterUrl")]
    pub raw_landscape_poster_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ageRating")]
    pub age_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "externalRatings")]
    pub external_ratings: Vec<MetaExternalRating>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<MetaLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trailers: Vec<MetaTrailer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaLink {
    pub name: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MetaTrailer {
    pub id: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "site")]
    pub site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "type")]
    pub trailer_type: Option<String>,
    #[serde(default)]
    pub official: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "publishedAt")]
    pub published_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "seasonNumber")]
    pub season_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "displayName")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iso6391: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, rename = "fromTmdb")]
    pub from_tmdb: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Rust-side legacy field; the Kotlin parser stores the YouTube id
    /// in `key` instead. Kept for existing consumers, left unset by the
    /// meta parser.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ytId")]
    pub yt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MetaPerson {
    pub name: String,
    /// Kotlin `role` (character played). `character`/`image`/`id` are
    /// Rust-side legacy mirrors populated by the meta parser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "tmdbId")]
    pub tmdb_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MetaCompany {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "tmdbId")]
    pub tmdb_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MoreLikeThisSource {
    TMDB,
    TRAKT,
    SIMKL,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaExternalRating {
    pub source: String,
    pub value: f64,
    #[serde(default)]
    pub is_certified: bool,
}

/// Full meta (details screen + playback resolution).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MetaDetails {
    pub id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbId")]
    pub imdb_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "releaseInfo")]
    pub release_info: Option<String>,
    /// TV: ISO last air date from TMDB (or addon) for year-range display.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "lastAirDate")]
    pub last_air_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbRating")]
    pub imdb_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ageRating")]
    pub age_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "externalRatings")]
    pub external_ratings: Vec<MetaExternalRating>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub director: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writer: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cast: Vec<MetaPerson>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "productionCompanies")]
    pub production_companies: Vec<MetaCompany>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<MetaCompany>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awards: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, rename = "hasScheduledVideos")]
    pub has_scheduled_videos: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "defaultVideoId")]
    pub default_video_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "moreLikeThis")]
    pub more_like_this: Vec<MetaPreview>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "moreLikeThisSource")]
    pub more_like_this_source: Option<MoreLikeThisSource>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "collectionName")]
    pub collection_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "collectionItems")]
    pub collection_items: Vec<MetaPreview>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trailers: Vec<MetaTrailer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<MetaLink>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "seasonPosters")]
    pub season_posters: BTreeMap<i64, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub videos: Vec<MetaVideo>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaVideo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    #[serde(default = "default_true")]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "seasonPoster")]
    pub season_poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub streams: Vec<StreamItem>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbId")]
    pub imdb_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbSeason")]
    pub imdb_season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbEpisode")]
    pub imdb_episode: Option<i64>,
    /// Rust-side legacy fields; the Kotlin meta parser does not
    /// populate per-video trailers/links/rating-string.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbRating")]
    pub imdb_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trailers: Vec<MetaTrailer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<MetaLink>,
}

/// Kotlin `available: Boolean = true` ctor default; the derived
/// `Default` would give `false`, so this is hand-written to match.
impl Default for MetaVideo {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: None,
            released: None,
            available: true,
            overview: None,
            thumbnail: None,
            season_poster: None,
            season: None,
            episode: None,
            runtime: None,
            rating: None,
            streams: Vec::new(),
            imdb_id: None,
            imdb_season: None,
            imdb_episode: None,
            imdb_rating: None,
            trailers: Vec::new(),
            links: Vec::new(),
        }
    }
}

impl MetaDetails {
    /// IMDb id from the id itself (`tt...`) or the explicit field — the same
    /// resolution `SeriesPlaybackResolver`/TMDB services apply.
    pub fn imdb_id_resolved(&self) -> Option<String> {
        self.imdb_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.id.starts_with("tt").then(|| self.id.clone()))
    }
}
