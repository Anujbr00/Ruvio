//! Meta / media catalogue models.
//! Ports: `features/home/HomeModels.kt` (MetaPreview, PosterShape),
//! `features/details/MetaDetailsModels.kt`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PosterShape {
    #[default]
    Poster,
    Square,
    Landscape,
}

/// Lightweight catalogue entry (home rows, catalog grids, search results).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MetaPreview {
    pub id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster_shape: Option<PosterShape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "releaseInfo")]
    pub release_info: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "imdbRating")]
    pub imdb_rating: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaTrailer {
    pub id: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "site")]
    pub site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ytId")]
    pub yt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MetaPerson {
    pub name: String,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MetaVideo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbRating")]
    pub imdb_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trailers: Vec<MetaTrailer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<MetaLink>,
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
