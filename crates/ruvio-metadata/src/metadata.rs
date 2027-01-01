//! TMDB metadata mapping core — Phase 4 step 4.
//!
//! Ports the pure mapping surface of `TmdbMetadataService.kt`:
//! response DTOs + decode, `buildStandaloneMeta`, `applyEnrichment`,
//! and the entity/person/episode/recommendation/collection/trailer
//! builders. Behaviour is pinned against the verbatim Kotlin code
//! by executed-Kotlin parity fixtures (`parity/fixtures/tmdb/`,
//! see `crates/ruvio-metadata/tests/parity.rs`).
//!
//! Kotlin-bug-for-parity behaviours kept deliberately (do not
//! "fix" without a parity decision):
//! - `collectionName` comes from the *details* response's
//!   `belongs_to_collection.name`, never from the collection
//!   response's own `name`.
//! - `releaseInfo` is `releaseDate ?: firstAirDate` verbatim
//!   (blank-but-present strings are kept, untrimmed).
//! - Episode maps silently drop duplicates (`.toMap()` last-wins)
//!   and episodes with no episode number.
//! - Trailer genre/category ordering compares against the
//!   localized "Trailer" string (English here; see below).
//! - Talk-show guest exclusion applies to TV *cast* credits
//!   only (crew / movie credits are never excluded).
//! - English-name fallback refetches the standard credits
//!   endpoint (`{mediaType}/{id}/credits`) even for TV, where
//!   the primary fetch used `aggregate_credits`;
//!   `toStandard()`-converted aggregate credits also lose
//!   `original_name`, so fallback resolution sees blanks.
//! - Person-credit dedupe by id happens *before* title/poster
//!   resolution, so a dropped duplicate's usable poster/title
//!   is lost with it.
//! - `hasContent()` ignores `originalTitle` and
//!   `collectionName`: a details payload carrying only those
//!   counts as empty (standalone meta becomes null).
//! - Several fields are kept untrimmed where neighbouring
//!   fields are trimmed: `originCountry` fallback entries,
//!   person birthday/deathday/birthplace, person-credit
//!   overview.
//!
//! Step 5 adds the Kotlin fetch concurrency (`tokio::join!` /
//! `join_all`, design §3.6) and the object caches (Q7-A:
//! unbounded except the 256-capped backdrop cache; backdrop
//! semaphore 4). Cache-key divergences from Kotlin, deliberate
//! per the step-5 key rule (keys separate everything that
//! changes results): the enrichment key adds the
//! useCollections/useMoreLikeThis/useTrailers gates, and the
//! entity header/browse keys add `fallbackName` — Kotlin omits
//! all four. Failed fetches are never cached (incl. the trailer
//! primary-videos fetch, whose failure-degraded result Kotlin
//! does cache); successful-but-empty results cache exactly
//! where Kotlin caches them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use ruvio_models::{
    MetaCompany, MetaDetails, MetaPerson, MetaPreview, MetaTrailer, MoreLikeThisSource,
    PosterShape,
};
use serde::{Deserialize, Serialize};

use ruvio_net::HttpClient;

use crate::images::{select_best_localized_image_path, TmdbImage, tmdb_image_languages};
use crate::settings::{normalize_tmdb_language, preferred_age_rating_regions, TmdbSettings};
use crate::{KeyStamp, TmdbClient};

// Localized strings: the real English `values/strings.xml` texts
// the Kotlin `getString(Res.string.*)` calls resolve to. App-level
// localization replaces these at the shell layer later; parity
// fixtures pin the English values on both sides.
const GENERIC_TRAILER: &str = "Trailer";
const GENERIC_UNKNOWN: &str = "Unknown";
const ROLE_CREATOR: &str = "Creator";
const ROLE_DIRECTOR: &str = "Director";
const ROLE_WRITER: &str = "Writer";

// ---------------------------------------------------------------------------
// Response DTOs (mirror the Kotlin @Serializable shapes field-for-field:
// missing fields take Kotlin defaults, explicit null into a defaulted
// non-null list fails the decode on both sides, unknown fields ignored).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbNamedItem {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbProductionCountry {
    #[serde(default, rename = "iso_3166_1")]
    pub iso_3166_1: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbCreator {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default, rename = "profile_path")]
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbCompany {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "logo_path")]
    pub logo_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbCollectionRef {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbDetailsResponse {
    #[serde(default, rename = "original_title")]
    pub original_title: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default, rename = "release_date")]
    pub release_date: Option<String>,
    #[serde(default, rename = "first_air_date")]
    pub first_air_date: Option<String>,
    #[serde(default, rename = "last_air_date")]
    pub last_air_date: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, rename = "vote_average")]
    pub vote_average: Option<f64>,
    #[serde(default)]
    pub runtime: Option<i64>,
    #[serde(default, rename = "episode_run_time")]
    pub episode_run_time: Vec<i64>,
    #[serde(default, rename = "production_countries")]
    pub production_countries: Vec<TmdbProductionCountry>,
    #[serde(default, rename = "origin_country")]
    pub origin_country: Vec<String>,
    #[serde(default, rename = "original_language")]
    pub original_language: Option<String>,
    #[serde(default, rename = "poster_path")]
    pub poster_path: Option<String>,
    #[serde(default, rename = "backdrop_path")]
    pub backdrop_path: Option<String>,
    #[serde(default, rename = "created_by")]
    pub created_by: Vec<TmdbCreator>,
    #[serde(default)]
    pub genres: Vec<TmdbNamedItem>,
    #[serde(default, rename = "production_companies")]
    pub production_companies: Vec<TmdbCompany>,
    #[serde(default)]
    pub networks: Vec<TmdbCompany>,
    #[serde(default, rename = "belongs_to_collection")]
    pub belongs_to_collection: Option<TmdbCollectionRef>,
    #[serde(default, rename = "number_of_seasons")]
    pub number_of_seasons: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbCastMember {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default)]
    pub character: Option<String>,
    #[serde(default, rename = "profile_path")]
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbCrewMember {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default)]
    pub job: Option<String>,
    #[serde(default, rename = "profile_path")]
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbCreditsResponse {
    #[serde(default)]
    pub cast: Vec<TmdbCastMember>,
    #[serde(default)]
    pub crew: Vec<TmdbCrewMember>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbAggregateRole {
    #[serde(default)]
    pub character: Option<String>,
    #[serde(default, rename = "episode_count")]
    pub episode_count: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbAggregateCastMember {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub roles: Vec<TmdbAggregateRole>,
    #[serde(default, rename = "profile_path")]
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbAggregateJob {
    #[serde(default)]
    pub job: Option<String>,
    #[serde(default, rename = "episode_count")]
    pub episode_count: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbAggregateCrewMember {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub jobs: Vec<TmdbAggregateJob>,
    #[serde(default, rename = "profile_path")]
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbAggregateCreditsResponse {
    #[serde(default)]
    pub cast: Vec<TmdbAggregateCastMember>,
    #[serde(default)]
    pub crew: Vec<TmdbAggregateCrewMember>,
}

impl TmdbAggregateCreditsResponse {
    /// `toStandard()` convergence (TmdbMetadataService.kt:1944):
    /// cast character = first role's character, crew flattened per job.
    pub fn to_standard(&self) -> TmdbCreditsResponse {
        TmdbCreditsResponse {
            cast: self
                .cast
                .iter()
                .map(|member| TmdbCastMember {
                    id: member.id,
                    name: member.name.clone(),
                    original_name: None,
                    character: member.roles.first().and_then(|r| r.character.clone()),
                    profile_path: member.profile_path.clone(),
                })
                .collect(),
            crew: self
                .crew
                .iter()
                .flat_map(|member| {
                    member.jobs.iter().map(move |job| TmdbCrewMember {
                        id: member.id,
                        name: member.name.clone(),
                        original_name: None,
                        job: job.job.clone(),
                        profile_path: member.profile_path.clone(),
                    })
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbImagesResponse {
    #[serde(default)]
    pub logos: Vec<TmdbImage>,
    #[serde(default)]
    pub backdrops: Vec<TmdbImage>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbReleaseDate {
    #[serde(default)]
    pub certification: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbMovieReleaseDateCountry {
    #[serde(default, rename = "iso_3166_1")]
    pub iso_3166_1: Option<String>,
    #[serde(default, rename = "release_dates")]
    pub release_dates: Vec<TmdbReleaseDate>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbMovieReleaseDatesResponse {
    #[serde(default)]
    pub results: Vec<TmdbMovieReleaseDateCountry>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbTvContentRating {
    #[serde(default, rename = "iso_3166_1")]
    pub iso_3166_1: Option<String>,
    #[serde(default)]
    pub rating: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbTvContentRatingsResponse {
    #[serde(default)]
    pub results: Vec<TmdbTvContentRating>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TmdbRecommendationItem {
    pub id: i64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "original_title")]
    pub original_title: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default, rename = "poster_path")]
    pub poster_path: Option<String>,
    #[serde(default, rename = "backdrop_path")]
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default, rename = "release_date")]
    pub release_date: Option<String>,
    #[serde(default, rename = "first_air_date")]
    pub first_air_date: Option<String>,
    #[serde(default, rename = "vote_average")]
    pub vote_average: Option<f64>,
    #[serde(default, rename = "media_type")]
    pub media_type: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbRecommendationResponse {
    #[serde(default)]
    pub results: Vec<TmdbRecommendationItem>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TmdbCollectionPart {
    pub id: i64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, rename = "poster_path")]
    pub poster_path: Option<String>,
    #[serde(default, rename = "backdrop_path")]
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default, rename = "release_date")]
    pub release_date: Option<String>,
    #[serde(default, rename = "vote_average")]
    pub vote_average: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbCollectionResponse {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parts: Vec<TmdbCollectionPart>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbEpisodeResponse {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default, rename = "still_path")]
    pub still_path: Option<String>,
    #[serde(default, rename = "air_date")]
    pub air_date: Option<String>,
    #[serde(default)]
    pub runtime: Option<i64>,
    #[serde(default, rename = "episode_number")]
    pub episode_number: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbSeasonDetailsResponse {
    #[serde(default, rename = "poster_path")]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub episodes: Vec<TmdbEpisodeResponse>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbPersonResponse {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default)]
    pub biography: Option<String>,
    #[serde(default)]
    pub birthday: Option<String>,
    #[serde(default)]
    pub deathday: Option<String>,
    #[serde(default, rename = "place_of_birth")]
    pub place_of_birth: Option<String>,
    #[serde(default, rename = "profile_path")]
    pub profile_path: Option<String>,
    #[serde(default, rename = "known_for_department")]
    pub known_for_department: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbPersonCreditCast {
    #[serde(default)]
    pub id: i64,
    #[serde(default, rename = "media_type")]
    pub media_type: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "original_title")]
    pub original_title: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default)]
    pub character: Option<String>,
    #[serde(default, rename = "poster_path")]
    pub poster_path: Option<String>,
    #[serde(default, rename = "backdrop_path")]
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default, rename = "release_date")]
    pub release_date: Option<String>,
    #[serde(default, rename = "first_air_date")]
    pub first_air_date: Option<String>,
    #[serde(default, rename = "vote_average")]
    pub vote_average: Option<f64>,
    #[serde(default)]
    pub popularity: Option<f64>,
    #[serde(default, rename = "genre_ids")]
    pub genre_ids: Option<Vec<i64>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbPersonCreditCrew {
    #[serde(default)]
    pub id: i64,
    #[serde(default, rename = "media_type")]
    pub media_type: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "original_title")]
    pub original_title: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default)]
    pub job: Option<String>,
    #[serde(default, rename = "poster_path")]
    pub poster_path: Option<String>,
    #[serde(default, rename = "backdrop_path")]
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default, rename = "release_date")]
    pub release_date: Option<String>,
    #[serde(default, rename = "first_air_date")]
    pub first_air_date: Option<String>,
    #[serde(default, rename = "vote_average")]
    pub vote_average: Option<f64>,
    #[serde(default)]
    pub popularity: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbPersonCombinedCreditsResponse {
    #[serde(default)]
    pub cast: Vec<TmdbPersonCreditCast>,
    #[serde(default)]
    pub crew: Vec<TmdbPersonCreditCrew>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TmdbCompanyDetailsResponse {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub headquarters: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default, rename = "logo_path")]
    pub logo_path: Option<String>,
    #[serde(default, rename = "origin_country")]
    pub origin_country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TmdbNetworkDetailsResponse {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub headquarters: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default, rename = "logo_path")]
    pub logo_path: Option<String>,
    #[serde(default, rename = "origin_country")]
    pub origin_country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TmdbDiscoverResult {
    pub id: i64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "original_title")]
    pub original_title: Option<String>,
    #[serde(default, rename = "original_name")]
    pub original_name: Option<String>,
    #[serde(default, rename = "poster_path")]
    pub poster_path: Option<String>,
    #[serde(default, rename = "backdrop_path")]
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default, rename = "release_date")]
    pub release_date: Option<String>,
    #[serde(default, rename = "first_air_date")]
    pub first_air_date: Option<String>,
    #[serde(default, rename = "vote_average")]
    pub vote_average: Option<f64>,
    #[serde(default, rename = "vote_count")]
    pub vote_count: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbDiscoverResponse {
    #[serde(default)]
    pub page: Option<i64>,
    #[serde(default)]
    pub results: Vec<TmdbDiscoverResult>,
    #[serde(default, rename = "total_pages")]
    pub total_pages: Option<i64>,
    #[serde(default, rename = "total_results")]
    pub total_results: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbVideoResult {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default, rename = "type")]
    pub video_type: Option<String>,
    #[serde(default)]
    pub official: Option<bool>,
    #[serde(default, rename = "published_at")]
    pub published_at: Option<String>,
    #[serde(default, rename = "iso_639_1")]
    pub iso_639_1: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct TmdbVideosResponse {
    #[serde(default)]
    pub results: Vec<TmdbVideoResult>,
}

// ---------------------------------------------------------------------------
// Enrichment models (Kotlin TmdbEnrichment / TmdbEpisodeEnrichment).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TmdbEnrichment {
    pub original_title: Option<String>,
    pub localized_title: Option<String>,
    pub description: Option<String>,
    pub genres: Vec<String>,
    pub backdrop: Option<String>,
    pub logo: Option<String>,
    pub poster: Option<String>,
    pub people: Vec<MetaPerson>,
    pub director: Vec<String>,
    pub writer: Vec<String>,
    pub release_info: Option<String>,
    pub last_air_date: Option<String>,
    pub rating: Option<f64>,
    pub runtime_minutes: Option<i64>,
    pub age_rating: Option<String>,
    pub status: Option<String>,
    pub countries: Vec<String>,
    pub language: Option<String>,
    pub production_companies: Vec<MetaCompany>,
    pub networks: Vec<MetaCompany>,
    pub collection_name: Option<String>,
    pub collection_items: Vec<MetaPreview>,
    pub more_like_this: Vec<MetaPreview>,
    pub trailers: Vec<MetaTrailer>,
}

impl TmdbEnrichment {
    pub fn has_content(&self) -> bool {
        self.localized_title.is_some()
            || self.description.is_some()
            || !self.genres.is_empty()
            || self.backdrop.is_some()
            || self.logo.is_some()
            || self.poster.is_some()
            || !self.people.is_empty()
            || !self.director.is_empty()
            || !self.writer.is_empty()
            || self.release_info.is_some()
            || self.last_air_date.is_some()
            || self.rating.is_some()
            || self.runtime_minutes.is_some()
            || self.age_rating.is_some()
            || self.status.is_some()
            || !self.countries.is_empty()
            || self.language.is_some()
            || !self.production_companies.is_empty()
            || !self.networks.is_empty()
            || !self.collection_items.is_empty()
            || !self.more_like_this.is_empty()
            || !self.trailers.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TmdbEpisodeEnrichment {
    pub title: Option<String>,
    pub overview: Option<String>,
    pub thumbnail: Option<String>,
    pub season_poster: Option<String>,
    pub air_date: Option<String>,
    pub runtime_minutes: Option<i64>,
}

/// `PersonDetail` (features/details/PersonDetail.kt) — produced only
/// by the TMDB person fetcher, so it lives here rather than in
/// ruvio-models. Serde shape mirrors the Kotlin data class with
/// Rust skip-if-none/empty conventions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersonDetail {
    #[serde(rename = "tmdbId")]
    pub tmdb_id: i64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub biography: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub birthday: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deathday: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "placeOfBirth")]
    pub place_of_birth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "profilePhoto")]
    pub profile_photo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "knownFor")]
    pub known_for: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "movieCredits")]
    pub movie_credits: Vec<MetaPreview>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "tvCredits")]
    pub tv_credits: Vec<MetaPreview>,
}

/// Kotlin `TmdbEntityKind` (route values are the wire format).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TmdbEntityKind {
    #[serde(rename = "company")]
    Company,
    #[serde(rename = "network")]
    Network,
}

impl TmdbEntityKind {
    pub fn route_value(&self) -> &'static str {
        match self {
            TmdbEntityKind::Company => "company",
            TmdbEntityKind::Network => "network",
        }
    }

    /// `fromRouteValue`: trim+lowercase "network" → Network, else Company.
    pub fn from_route_value(value: &str) -> Self {
        if value.trim().to_lowercase() == "network" {
            TmdbEntityKind::Network
        } else {
            TmdbEntityKind::Company
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TmdbEntityMediaType {
    #[serde(rename = "movie")]
    Movie,
    #[serde(rename = "tv")]
    Tv,
}

impl TmdbEntityMediaType {
    pub fn value(&self) -> &'static str {
        match self {
            TmdbEntityMediaType::Movie => "movie",
            TmdbEntityMediaType::Tv => "tv",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TmdbEntityRailType {
    #[serde(rename = "popular")]
    Popular,
    #[serde(rename = "top_rated")]
    TopRated,
    #[serde(rename = "recent")]
    Recent,
}

impl TmdbEntityRailType {
    pub fn value(&self) -> &'static str {
        match self {
            TmdbEntityRailType::Popular => "popular",
            TmdbEntityRailType::TopRated => "top_rated",
            TmdbEntityRailType::Recent => "recent",
        }
    }

    pub fn entries() -> [TmdbEntityRailType; 3] {
        [
            TmdbEntityRailType::Popular,
            TmdbEntityRailType::TopRated,
            TmdbEntityRailType::Recent,
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbEntityHeader {
    pub id: i64,
    #[serde(rename = "kind")]
    pub kind: TmdbEntityKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "originCountry")]
    pub origin_country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "secondaryLabel")]
    pub secondary_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbEntityRail {
    #[serde(rename = "mediaType")]
    pub media_type: TmdbEntityMediaType,
    #[serde(rename = "railType")]
    pub rail_type: TmdbEntityRailType,
    pub items: Vec<MetaPreview>,
    #[serde(rename = "currentPage")]
    pub current_page: i64,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
    #[serde(rename = "isLoading")]
    pub is_loading: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbEntityBrowseData {
    pub header: TmdbEntityHeader,
    pub rails: Vec<TmdbEntityRail>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmdbEntityRailPageResult {
    pub items: Vec<MetaPreview>,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
}

/// Kotlin `MoreLikeThisSourcePreference` (features/trakt). The
/// Kotlin port reads it from the tracking settings repository;
/// the Rust port takes it as an explicit parameter (shell seam).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoreLikeThisSourcePreference {
    Trakt,
    Tmdb,
    Simkl,
}

// ---------------------------------------------------------------------------
// Pure helpers (direct ports).
// ---------------------------------------------------------------------------

/// `String?.trim()?.takeIf(String::isNotBlank)` — trimmed value.
pub fn trim_non_blank(value: Option<&str>) -> Option<String> {
    value.and_then(|v| {
        let t = v.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    })
}

/// `String?.takeIf(String::isNotBlank)` — original value, untrimmed.
pub fn non_blank(value: Option<&str>) -> Option<String> {
    value
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.to_string())
}

/// Kotlin `String.take(n)` counts chars.
fn take_chars(value: &str, n: usize) -> String {
    value.chars().take(n).collect()
}

/// TmdbMetadataService's private `normalizeMetaType` — distinct
/// from `TmdbService.normalizeMediaType` (crate::normalize_media_type,
/// which passes unknown values through). Everything else → "movie".
pub fn normalize_meta_type(media_type: &str) -> String {
    match media_type.trim().to_lowercase().as_str() {
        "series" | "tv" | "show" | "tvshow" => "tv".to_string(),
        _ => "movie".to_string(),
    }
}

/// `buildImageUrl(path, size)`: trimmed non-blank path under the
/// TMDB image CDN base. (The path itself is appended verbatim.)
pub fn build_image_url(path: Option<&str>, size: &str) -> Option<String> {
    let clean = trim_non_blank(path)?;
    Some(format!("https://image.tmdb.org/t/p/{size}{clean}"))
}

/// `Double.formatRating()`: 0.0 → "0.0", else round-to-tenth via
/// Kotlin Double.toString (shortest repr; integral values keep
/// the ".0"). NB: Kotlin `round` is ties-to-even via rint on JVM;
/// votes at exact .x5 ties would differ — keep away in fixtures.
pub fn format_rating(value: f64) -> String {
    if value == 0.0 {
        return "0.0".to_string();
    }
    let rounded = (value * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.1}")
    } else {
        rounded.to_string()
    }
}

/// `Int.formatRuntime()`.
pub fn format_runtime(minutes: i64) -> String {
    format!("{minutes}m")
}

pub fn contains_cjk_or_hangul(text: &str) -> bool {
    text.chars().any(|ch| {
        ('\u{3040}'..='\u{30FF}').contains(&ch)
            || ('\u{4E00}'..='\u{9FFF}').contains(&ch)
            || ('\u{3400}'..='\u{4DBF}').contains(&ch)
            || ('\u{AC00}'..='\u{D7AF}').contains(&ch)
            || ('\u{1100}'..='\u{11FF}').contains(&ch)
            || ('\u{3130}'..='\u{318F}').contains(&ch)
    })
}

fn is_cjk_language(normalized_language: &str) -> bool {
    normalized_language.starts_with("ja")
        || normalized_language.starts_with("ko")
        || normalized_language.starts_with("zh")
}

/// `resolvePersonName(...)` port.
pub fn resolve_person_name(
    localized_name: Option<&str>,
    original_name: Option<&str>,
    fallback_english_name: Option<&str>,
    preferred_language: &str,
) -> Option<String> {
    let name = trim_non_blank(localized_name);
    let original = trim_non_blank(original_name);
    let fallback = trim_non_blank(fallback_english_name);

    let Some(name) = name else {
        return original.or(fallback);
    };
    let lang = preferred_language.to_lowercase();
    if is_cjk_language(&lang) {
        return Some(name);
    }
    if !contains_cjk_or_hangul(&name) {
        return Some(name);
    }
    if let Some(original) = &original {
        if !contains_cjk_or_hangul(original) {
            return Some(original.clone());
        }
    }
    if let Some(fallback) = &fallback {
        if !contains_cjk_or_hangul(fallback) {
            return Some(fallback.clone());
        }
    }
    Some(fallback.or(original).unwrap_or(name))
}

fn person_name_needs_english_fallback(name: Option<&str>, original_name: Option<&str>) -> bool {
    match name {
        Some(n) if !n.trim().is_empty() => {
            contains_cjk_or_hangul(n)
                && match original_name {
                    None => true,
                    Some(o) => o.trim().is_empty() || contains_cjk_or_hangul(o),
                }
        }
        _ => false,
    }
}

fn resolved_person_display_name(
    localized_name: Option<&str>,
    original_name: Option<&str>,
    person_id: Option<i64>,
    preferred_language: &str,
    english_fallback_names: &HashMap<i64, String>,
) -> Option<String> {
    let fallback = person_id.and_then(|id| english_fallback_names.get(&id).map(|s| s.as_str()));
    resolve_person_name(
        localized_name,
        original_name,
        fallback,
        preferred_language,
    )
    .filter(|s| !s.trim().is_empty())
}

/// `isTalkShowGuestAppearance`: genre 10767 present and the
/// character does NOT match `\b(co-?)?host(s|ess)?\b` (ignore case).
pub fn is_talk_show_guest_appearance(genre_ids: &[i64], character: Option<&str>) -> bool {
    if !genre_ids.contains(&10767) {
        return false;
    }
    character.map_or(true, |c| !contains_host_word(c))
}

fn contains_host_word(text: &str) -> bool {
    // ASCII word-boundary scan for host/co-host variants (Kotlin
    // regex \b is ASCII-boundaried by default). Patterns ordered
    // longest-first so "hostess" wins over "host" at a position.
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let patterns: [&[u8]; 9] = [
        b"co-hostess",
        b"co-hosts",
        b"cohostess",
        b"hostess",
        b"co-host",
        b"cohosts",
        b"cohost",
        b"hosts",
        b"host",
    ];
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    for pat in patterns {
        if pat.is_empty() || pat.len() > bytes.len() {
            continue;
        }
        let mut i = 0;
        while i + pat.len() <= bytes.len() {
            if &bytes[i..i + pat.len()] == pat {
                let before_ok = i == 0 || !is_word(bytes[i - 1]);
                let after = i + pat.len();
                let after_ok = after == bytes.len() || !is_word(bytes[after]);
                if before_ok && after_ok {
                    return true;
                }
            }
            i += 1;
        }
    }
    false
}

/// `List<TmdbMovieReleaseDateCountry>.selectMovieAgeRating`.
pub fn select_movie_age_rating(
    results: &[TmdbMovieReleaseDateCountry],
    normalized_language: &str,
) -> Option<String> {
    let preferred = preferred_age_rating_regions(normalized_language);
    let mut by_region: HashMap<String, &TmdbMovieReleaseDateCountry> = HashMap::new();
    for country in results {
        if let Some(iso) = &country.iso_3166_1 {
            by_region.insert(iso.to_uppercase(), country);
        }
    }
    for region in &preferred {
        if let Some(country) = by_region.get(region) {
            let rating = country
                .release_dates
                .iter()
                .filter_map(|d| d.certification.as_deref().map(|c| c.trim().to_string()))
                .find(|c| !c.is_empty());
            if let Some(rating) = rating {
                return Some(rating);
            }
        }
    }
    results
        .iter()
        .flat_map(|c| c.release_dates.iter())
        .filter_map(|d| d.certification.as_deref().map(|c| c.trim().to_string()))
        .find(|c| !c.is_empty())
}

/// `List<TmdbTvContentRating>.selectTvAgeRating`.
pub fn select_tv_age_rating(
    results: &[TmdbTvContentRating],
    normalized_language: &str,
) -> Option<String> {
    let preferred = preferred_age_rating_regions(normalized_language);
    let mut by_region: HashMap<String, &TmdbTvContentRating> = HashMap::new();
    for entry in results {
        if let Some(iso) = &entry.iso_3166_1 {
            by_region.insert(iso.to_uppercase(), entry);
        }
    }
    for region in &preferred {
        if let Some(entry) = by_region.get(region) {
            if let Some(rating) = trim_non_blank(entry.rating.as_deref()) {
                return Some(rating);
            }
        }
    }
    results
        .iter()
        .filter_map(|e| trim_non_blank(e.rating.as_deref()))
        .next()
}

/// `TmdbCompany.toMetaCompany()` — w300 logo; blank name drops.
/// (Rust MetaCompany.id is a legacy required field Kotlin lacks;
/// the port leaves it empty — see parity README.)
pub fn company_to_meta_company(company: &TmdbCompany) -> Option<MetaCompany> {
    let name = trim_non_blank(company.name.as_deref())?;
    Some(MetaCompany {
        id: String::new(),
        name,
        logo: build_image_url(company.logo_path.as_deref(), "w300"),
        tmdb_id: company.id,
    })
}

/// `TmdbVideoResult.toMetaTrailer(seasonNumber, displayName)`.
/// `display_name` is passed raw by callers (primary: the video's
/// raw `name`; season: the formatted season label).
pub fn video_to_meta_trailer(
    video: &TmdbVideoResult,
    season_number: Option<i64>,
    display_name: Option<String>,
) -> MetaTrailer {
    let video_key = video
        .key
        .as_deref()
        .map(|k| k.trim().to_string())
        .unwrap_or_default();
    let video_name = trim_non_blank(video.name.as_deref()).unwrap_or_else(|| GENERIC_TRAILER.to_string());
    let trailer_id = trim_non_blank(video.id.as_deref()).unwrap_or_else(|| video_key.clone());
    MetaTrailer {
        id: trailer_id,
        key: video_key,
        name: Some(video_name),
        site: Some(
            trim_non_blank(video.site.as_deref()).unwrap_or_else(|| "YouTube".to_string()),
        ),
        size: video.size,
        trailer_type: Some(
            trim_non_blank(video.video_type.as_deref())
                .unwrap_or_else(|| GENERIC_TRAILER.to_string()),
        ),
        official: video.official == Some(true),
        published_at: video.published_at.clone(),
        season_number,
        display_name,
        iso6391: trim_non_blank(video.iso_639_1.as_deref()),
        thumbnail: None,
        from_tmdb: true,
        description: None,
        yt_id: None,
        url: None,
    }
}

// ---------------------------------------------------------------------------
// People builders (buildPeople/buildDirectors/buildWriters/dedupePeople).
// ---------------------------------------------------------------------------

fn media_type_is_tv(media_type: &str) -> bool {
    media_type == "tv"
}

fn person_photo(path: Option<&str>) -> Option<String> {
    build_image_url(path, "w500")
}

pub fn build_people(
    details: &TmdbDetailsResponse,
    credits: Option<&TmdbCreditsResponse>,
    media_type: &str,
    preferred_language: &str,
    english_fallback_names: &HashMap<i64, String>,
) -> Vec<MetaPerson> {
    let creators: Vec<MetaPerson> = if media_type_is_tv(media_type) {
        details
            .created_by
            .iter()
            .filter_map(|creator| {
                let name = resolved_person_display_name(
                    creator.name.as_deref(),
                    creator.original_name.as_deref(),
                    creator.id,
                    preferred_language,
                    english_fallback_names,
                )?;
                Some(MetaPerson {
                    name,
                    role: Some(ROLE_CREATOR.to_string()),
                    photo: person_photo(creator.profile_path.as_deref()),
                    tmdb_id: creator.id,
                    ..MetaPerson::default()
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    let crew = credits.map(|c| c.crew.as_slice()).unwrap_or(&[]);
    let directors: Vec<MetaPerson> = crew
        .iter()
        .filter(|member| {
            member
                .job
                .as_deref()
                .map(|j| j.eq_ignore_ascii_case("Director"))
                .unwrap_or(false)
        })
        .filter_map(|member| {
            let name = resolved_person_display_name(
                member.name.as_deref(),
                member.original_name.as_deref(),
                member.id,
                preferred_language,
                english_fallback_names,
            )?;
            Some(MetaPerson {
                name,
                role: Some(ROLE_DIRECTOR.to_string()),
                photo: person_photo(member.profile_path.as_deref()),
                tmdb_id: member.id,
                ..MetaPerson::default()
            })
        })
        .collect();

    let writers: Vec<MetaPerson> = crew
        .iter()
        .filter(|member| is_writer_job(member.job.as_deref()))
        .filter_map(|member| {
            let name = resolved_person_display_name(
                member.name.as_deref(),
                member.original_name.as_deref(),
                member.id,
                preferred_language,
                english_fallback_names,
            )?;
            Some(MetaPerson {
                name,
                role: Some(ROLE_WRITER.to_string()),
                photo: person_photo(member.profile_path.as_deref()),
                tmdb_id: member.id,
                ..MetaPerson::default()
            })
        })
        .collect();

    let cast: Vec<MetaPerson> = credits
        .map(|c| c.cast.as_slice())
        .unwrap_or(&[])
        .iter()
        .filter_map(|member| {
            let name = resolved_person_display_name(
                member.name.as_deref(),
                member.original_name.as_deref(),
                member.id,
                preferred_language,
                english_fallback_names,
            )?;
            Some(MetaPerson {
                name,
                role: trim_non_blank(member.character.as_deref()),
                photo: person_photo(member.profile_path.as_deref()),
                tmdb_id: member.id,
                ..MetaPerson::default()
            })
        })
        .collect();

    let primary_crew: Vec<MetaPerson> = if media_type_is_tv(media_type) && !creators.is_empty() {
        creators
    } else if !media_type_is_tv(media_type) && !directors.is_empty() {
        directors
    } else {
        writers
    };

    let mut combined = primary_crew;
    combined.extend(cast);
    dedupe_people(combined)
}

fn is_writer_job(job: Option<&str>) -> bool {
    let job = job.unwrap_or("").to_lowercase();
    job.contains("writer") || job.contains("screenplay")
}

pub fn build_directors(
    details: &TmdbDetailsResponse,
    credits: Option<&TmdbCreditsResponse>,
    media_type: &str,
    preferred_language: &str,
    english_fallback_names: &HashMap<i64, String>,
) -> Vec<String> {
    if media_type_is_tv(media_type) {
        return dedupe_strings(details.created_by.iter().filter_map(|creator| {
            resolved_person_display_name(
                creator.name.as_deref(),
                creator.original_name.as_deref(),
                creator.id,
                preferred_language,
                english_fallback_names,
            )
        }));
    }
    dedupe_strings(
        credits
            .map(|c| c.crew.as_slice())
            .unwrap_or(&[])
            .iter()
            .filter(|member| {
                member
                    .job
                    .as_deref()
                    .map(|j| j.eq_ignore_ascii_case("Director"))
                    .unwrap_or(false)
            })
            .filter_map(|member| {
                resolved_person_display_name(
                    member.name.as_deref(),
                    member.original_name.as_deref(),
                    member.id,
                    preferred_language,
                    english_fallback_names,
                )
            }),
    )
}

pub fn build_writers(
    credits: Option<&TmdbCreditsResponse>,
    has_directors: bool,
    preferred_language: &str,
    english_fallback_names: &HashMap<i64, String>,
) -> Vec<String> {
    if has_directors {
        return Vec::new();
    }
    dedupe_strings(
        credits
            .map(|c| c.crew.as_slice())
            .unwrap_or(&[])
            .iter()
            .filter(|member| is_writer_job(member.job.as_deref()))
            .filter_map(|member| {
                resolved_person_display_name(
                    member.name.as_deref(),
                    member.original_name.as_deref(),
                    member.id,
                    preferred_language,
                    english_fallback_names,
                )
            }),
    )
}

fn dedupe_strings(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    names.filter(|n| seen.insert(n.clone())).collect()
}

/// `dedupePeople()`: key = lower(name)|lower(role); first wins,
/// photo backfilled from later duplicates.
pub fn dedupe_people(people: Vec<MetaPerson>) -> Vec<MetaPerson> {
    let mut merged: Vec<MetaPerson> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for person in people {
        let key = format!(
            "{}|{}",
            person.name.to_lowercase(),
            person.role.as_deref().unwrap_or("").to_lowercase()
        );
        match index_by_key.get(&key) {
            Some(&idx) => {
                if merged[idx].photo.is_none() {
                    merged[idx].photo = person.photo.clone();
                }
            }
            None => {
                index_by_key.insert(key, merged.len());
                merged.push(person);
            }
        }
    }
    merged
}

// ---------------------------------------------------------------------------
// buildStandaloneMeta / applyEnrichment.
// ---------------------------------------------------------------------------

pub fn build_standalone_meta(
    meta_type: &str,
    id: &str,
    tmdb_id: i64,
    enrichment: &TmdbEnrichment,
) -> MetaDetails {
    MetaDetails {
        id: id.to_string(),
        media_type: meta_type.to_string(),
        name: enrichment
            .localized_title
            .clone()
            .unwrap_or_else(|| format!("TMDB {tmdb_id}")),
        poster: enrichment.poster.clone(),
        background: enrichment.backdrop.clone(),
        logo: enrichment.logo.clone(),
        description: enrichment.description.clone(),
        release_info: enrichment.release_info.clone(),
        last_air_date: enrichment.last_air_date.clone(),
        status: enrichment.status.clone(),
        imdb_rating: enrichment.rating.map(format_rating),
        age_rating: enrichment.age_rating.clone(),
        runtime: enrichment.runtime_minutes.map(format_runtime),
        genres: enrichment.genres.clone(),
        director: enrichment.director.clone(),
        writer: enrichment.writer.clone(),
        cast: enrichment.people.clone(),
        production_companies: enrichment.production_companies.clone(),
        networks: enrichment.networks.clone(),
        country: if enrichment.countries.is_empty() {
            None
        } else {
            Some(enrichment.countries.join(", "))
        },
        language: enrichment.language.clone(),
        more_like_this: enrichment.more_like_this.clone(),
        more_like_this_source: if enrichment.more_like_this.is_empty() {
            None
        } else {
            Some(MoreLikeThisSource::TMDB)
        },
        collection_name: enrichment.collection_name.clone(),
        collection_items: enrichment.collection_items.clone(),
        trailers: enrichment.trailers.clone(),
        ..MetaDetails::default()
    }
}

/// `applyEnrichment(...)` port. `more_like_this_preference` replaces
/// the Kotlin `TrackingSettingsRepository` read (shell seam).
pub fn apply_enrichment(
    meta: &MetaDetails,
    enrichment: Option<&TmdbEnrichment>,
    episode_map: &HashMap<(i64, i64), TmdbEpisodeEnrichment>,
    settings: &TmdbSettings,
    more_like_this_preference: &MoreLikeThisSourcePreference,
) -> MetaDetails {
    if enrichment.is_none() && episode_map.is_empty() {
        return meta.clone();
    }

    let mut updated = meta.clone();

    if let Some(enrichment) = enrichment {
        if settings.use_artwork {
            updated.background = enrichment.backdrop.clone().or(updated.background);
            updated.poster = enrichment.poster.clone().or(updated.poster);
            updated.logo = enrichment.logo.clone().or(updated.logo);
        }

        if settings.use_basic_info {
            updated.name = enrichment.localized_title.clone().unwrap_or(updated.name.clone());
            updated.description = enrichment
                .description
                .clone()
                .or_else(|| updated.description.clone());
            updated.imdb_rating = match &updated.imdb_rating {
                Some(existing) if !existing.trim().is_empty() => Some(existing.clone()),
                _ => enrichment.rating.map(format_rating),
            };
            if !enrichment.genres.is_empty() {
                updated.genres = enrichment.genres.clone();
            }
        }

        if settings.use_details {
            updated.status = enrichment.status.clone().or_else(|| updated.status.clone());
            updated.age_rating = enrichment
                .age_rating
                .clone()
                .or_else(|| updated.age_rating.clone());
            updated.runtime = enrichment
                .runtime_minutes
                .map(format_runtime)
                .or_else(|| updated.runtime.clone());
            if !enrichment.countries.is_empty() {
                updated.country = Some(enrichment.countries.join(", "));
            }
            updated.language = enrichment
                .language
                .clone()
                .or_else(|| updated.language.clone());
        }

        if settings.use_credits {
            if !enrichment.director.is_empty() {
                updated.director = enrichment.director.clone();
            }
            if !enrichment.writer.is_empty() {
                updated.writer = enrichment.writer.clone();
            }
            if !enrichment.people.is_empty() {
                updated.cast = enrichment.people.clone();
            }
        }

        if settings.use_productions && !enrichment.production_companies.is_empty() {
            updated.production_companies = enrichment.production_companies.clone();
        }

        if settings.use_networks && !enrichment.networks.is_empty() {
            updated.networks = enrichment.networks.clone();
        }
    }

    if !episode_map.is_empty() {
        updated.videos = meta
            .videos
            .iter()
            .map(|video| {
                let key = match (video.season, video.episode) {
                    (Some(season), Some(episode)) => Some((season, episode)),
                    _ => None,
                };
                let Some(ep) = key.and_then(|k| episode_map.get(&k)) else {
                    return video.clone();
                };
                let mut out = video.clone();
                if settings.use_episodes {
                    out.title = ep.title.clone().or_else(|| out.title.clone());
                    out.overview = ep.overview.clone().or_else(|| out.overview.clone());
                    out.thumbnail = ep.thumbnail.clone().or_else(|| out.thumbnail.clone());
                    out.runtime = ep.runtime_minutes.or(out.runtime);
                }
                if settings.use_season_posters {
                    out.season_poster = ep.season_poster.clone().or_else(|| out.season_poster.clone());
                }
                // `released` is never overwritten (Kotlin copies it verbatim).
                out
            })
            .collect();
    }

    if let Some(enrichment) = enrichment {
        if settings.use_more_like_this {
            let tmdb_is_preferred =
                *more_like_this_preference == MoreLikeThisSourcePreference::Tmdb;
            if tmdb_is_preferred || updated.more_like_this.is_empty() {
                updated.more_like_this = enrichment.more_like_this.clone();
                updated.more_like_this_source = if enrichment.more_like_this.is_empty() {
                    None
                } else {
                    Some(MoreLikeThisSource::TMDB)
                };
            }
        }

        if settings.use_collections {
            updated.collection_name = enrichment.collection_name.clone();
            updated.collection_items = enrichment.collection_items.clone();
        }

        if settings.use_trailers && !enrichment.trailers.is_empty() {
            let mut merged: Vec<MetaTrailer> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for trailer in enrichment
                .trailers
                .iter()
                .chain(updated.trailers.iter())
            {
                if seen.insert(trailer.key.clone()) {
                    merged.push(trailer.clone());
                }
            }
            updated.trailers = merged;
        }
    }

    updated
}

// ---------------------------------------------------------------------------
// Person-detail credit mappers.
// ---------------------------------------------------------------------------

struct CreditView<'a> {
    id: i64,
    media_type: Option<&'a str>,
    title: Option<&'a str>,
    name: Option<&'a str>,
    original_title: Option<&'a str>,
    original_name: Option<&'a str>,
    poster_path: Option<&'a str>,
    backdrop_path: Option<&'a str>,
    overview: Option<&'a str>,
    release_date: Option<&'a str>,
    first_air_date: Option<&'a str>,
    vote_average: Option<f64>,
    popularity: Option<f64>,
    genre_ids: Option<&'a [i64]>,
    character: Option<&'a str>,
}

fn map_person_credits(
    credits: Vec<CreditView>,
    media_type: &str,
    tv_title_from_name: bool,
    drop_talk_guests: bool,
    preferred_language: &str,
    english_titles_by_id: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    let preview_type = if media_type == "tv" { "series" } else { "movie" };
    let mut filtered: Vec<CreditView> = credits
        .into_iter()
        .filter(|c| {
            c.media_type == Some(media_type)
                && (c.poster_path.is_some() || c.backdrop_path.is_some())
                && !(drop_talk_guests
                    && is_talk_show_guest_appearance(
                        c.genre_ids.unwrap_or(&[]),
                        c.character,
                    ))
        })
        .collect();
    // sortedByDescending voteAverage (stable).
    filtered.sort_by(|a, b| {
        b.vote_average
            .unwrap_or(0.0)
            .partial_cmp(&a.vote_average.unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut seen: HashSet<i64> = HashSet::new();
    filtered
        .iter()
        .filter_map(|credit| {
            if !seen.insert(credit.id) {
                return None;
            }
            let (localized, original) = if tv_title_from_name {
                (
                    credit.name.or(credit.title),
                    credit.original_name.or(credit.original_title),
                )
            } else {
                (
                    credit.title.or(credit.name),
                    credit.original_title.or(credit.original_name),
                )
            };
            let title = resolve_person_name(
                localized,
                original,
                english_titles_by_id.get(&credit.id).map(|s| s.as_str()),
                preferred_language,
            )?;
            let poster = build_image_url(credit.poster_path, "w500")
                .or_else(|| build_image_url(credit.backdrop_path, "w780"))?;
            let date = if media_type == "tv" {
                credit.first_air_date
            } else {
                credit.release_date
            };
            Some(MetaPreview {
                id: format!("tmdb:{}", credit.id),
                media_type: preview_type.to_string(),
                name: title,
                poster: Some(poster),
                banner: build_image_url(credit.backdrop_path, "w780"),
                poster_shape: Some(PosterShape::Poster),
                description: non_blank(credit.overview),
                release_info: date.map(|d| take_chars(d, 4)),
                raw_release_date: date.map(|d| d.to_string()),
                popularity: credit.popularity,
                ..MetaPreview::default()
            })
        })
        .collect()
}

fn cast_views<'a>(cast: &'a [TmdbPersonCreditCast]) -> Vec<CreditView<'a>> {
    cast.iter()
        .map(|c| CreditView {
            id: c.id,
            media_type: c.media_type.as_deref(),
            title: c.title.as_deref(),
            name: c.name.as_deref(),
            original_title: c.original_title.as_deref(),
            original_name: c.original_name.as_deref(),
            poster_path: c.poster_path.as_deref(),
            backdrop_path: c.backdrop_path.as_deref(),
            overview: c.overview.as_deref(),
            release_date: c.release_date.as_deref(),
            first_air_date: c.first_air_date.as_deref(),
            vote_average: c.vote_average,
            popularity: c.popularity,
            genre_ids: c.genre_ids.as_deref(),
            character: c.character.as_deref(),
        })
        .collect()
}

fn crew_views<'a>(crew: &'a [TmdbPersonCreditCrew]) -> Vec<CreditView<'a>> {
    crew.iter()
        .map(|c| CreditView {
            id: c.id,
            media_type: c.media_type.as_deref(),
            title: c.title.as_deref(),
            name: c.name.as_deref(),
            original_title: c.original_title.as_deref(),
            original_name: c.original_name.as_deref(),
            poster_path: c.poster_path.as_deref(),
            backdrop_path: c.backdrop_path.as_deref(),
            overview: c.overview.as_deref(),
            release_date: c.release_date.as_deref(),
            first_air_date: c.first_air_date.as_deref(),
            vote_average: c.vote_average,
            popularity: c.popularity,
            genre_ids: None,
            character: None,
        })
        .collect()
}

pub fn map_person_movie_credits_from_cast(
    cast: &[TmdbPersonCreditCast],
    preferred_language: &str,
    english_titles_by_id: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    map_person_credits(
        cast_views(cast),
        "movie",
        false,
        false,
        preferred_language,
        english_titles_by_id,
    )
}

pub fn map_person_movie_credits_from_crew(
    crew: &[TmdbPersonCreditCrew],
    preferred_language: &str,
    english_titles_by_id: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    map_person_credits(
        crew_views(crew),
        "movie",
        false,
        false,
        preferred_language,
        english_titles_by_id,
    )
}

pub fn map_person_tv_credits_from_cast(
    cast: &[TmdbPersonCreditCast],
    preferred_language: &str,
    english_titles_by_id: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    map_person_credits(
        cast_views(cast),
        "tv",
        true,
        true,
        preferred_language,
        english_titles_by_id,
    )
}

pub fn map_person_tv_credits_from_crew(
    crew: &[TmdbPersonCreditCrew],
    preferred_language: &str,
    english_titles_by_id: &HashMap<i64, String>,
) -> Vec<MetaPreview> {
    map_person_credits(
        crew_views(crew),
        "tv",
        true,
        false,
        preferred_language,
        english_titles_by_id,
    )
}

/// `shouldPreferCrewCredits(knownForDepartment)`.
pub fn should_prefer_crew_credits(known_for_department: Option<&str>) -> bool {
    let department = match known_for_department {
        Some(d) => d.trim().to_lowercase(),
        None => return false,
    };
    !department.is_empty() && department != "acting" && department != "actors"
}

/// `selectPreferredCredits(...)`.
pub fn select_preferred_credits(
    prefer_crew: bool,
    cast_credits: Vec<MetaPreview>,
    crew_credits: Vec<MetaPreview>,
) -> Vec<MetaPreview> {
    if prefer_crew && !crew_credits.is_empty() {
        crew_credits
    } else if !cast_credits.is_empty() {
        cast_credits
    } else {
        crew_credits
    }
}

pub fn person_credits_contain_cjk_titles(
    credits: Option<&TmdbPersonCombinedCreditsResponse>,
) -> bool {
    let Some(credits) = credits else {
        return false;
    };
    credits
        .cast
        .iter()
        .any(|c| c.title.as_deref().or(c.name.as_deref()).map(contains_cjk_or_hangul).unwrap_or(false))
        || credits
            .crew
            .iter()
            .any(|c| c.title.as_deref().or(c.name.as_deref()).map(contains_cjk_or_hangul).unwrap_or(false))
}

pub fn english_credit_titles_by_id(
    credits: Option<&TmdbPersonCombinedCreditsResponse>,
) -> HashMap<i64, String> {
    let mut titles: HashMap<i64, String> = HashMap::new();
    let Some(credits) = credits else {
        return titles;
    };
    let mut put = |id: i64, title: Option<&str>, name: Option<&str>| {
        let text = trim_non_blank(title).or_else(|| trim_non_blank(name));
        if let Some(text) = text {
            if !contains_cjk_or_hangul(&text) {
                titles.entry(id).or_insert(text);
            }
        }
    };
    for c in &credits.cast {
        put(c.id, c.title.as_deref(), c.name.as_deref());
    }
    for c in &credits.crew {
        put(c.id, c.title.as_deref(), c.name.as_deref());
    }
    titles
}

// ---------------------------------------------------------------------------
// Recommendations / collection / trailers / entity helpers.
// ---------------------------------------------------------------------------

pub fn map_recommendations(
    results: &[TmdbRecommendationItem],
    media_type: &str,
) -> Vec<MetaPreview> {
    results
        .iter()
        .filter(|r| r.id > 0)
        .filter_map(|rec| {
            let inferred_type = match rec.media_type.as_deref().map(|m| m.to_lowercase()) {
                Some(m) if m == "tv" => "series",
                Some(m) if m == "movie" => "movie",
                _ => {
                    if media_type == "tv" {
                        "series"
                    } else {
                        "movie"
                    }
                }
            };
            let title = trim_non_blank(rec.title.as_deref())
                .or_else(|| trim_non_blank(rec.name.as_deref()))
                .or_else(|| trim_non_blank(rec.original_title.as_deref()))
                .or_else(|| trim_non_blank(rec.original_name.as_deref()))?;
            let date = rec.release_date.as_deref().or(rec.first_air_date.as_deref());
            Some(MetaPreview {
                id: format!("tmdb:{}", rec.id),
                media_type: inferred_type.to_string(),
                name: title,
                poster: build_image_url(rec.poster_path.as_deref(), "w500")
                    .or_else(|| build_image_url(rec.backdrop_path.as_deref(), "w780")),
                banner: build_image_url(rec.backdrop_path.as_deref(), "w1280"),
                poster_shape: Some(PosterShape::Poster),
                description: trim_non_blank(rec.overview.as_deref()),
                release_info: date.map(|d| take_chars(d, 4)),
                raw_release_date: date.map(|d| d.to_string()),
                imdb_rating: rec.vote_average.map(format_rating),
                ..MetaPreview::default()
            })
        })
        .take(12)
        .collect()
}

pub fn map_collection_parts(parts: &[TmdbCollectionPart]) -> Vec<MetaPreview> {
    let mut sorted: Vec<&TmdbCollectionPart> = parts.iter().collect();
    sorted.sort_by_key(|part| match trim_non_blank(part.release_date.as_deref()) {
        Some(d) => d,
        None => "9999".to_string(),
    });
    sorted
        .into_iter()
        .filter_map(|part| {
            let title = trim_non_blank(part.title.as_deref())?;
            Some(MetaPreview {
                id: format!("tmdb:{}", part.id),
                media_type: "movie".to_string(),
                name: title,
                poster: build_image_url(part.backdrop_path.as_deref(), "w780")
                    .or_else(|| build_image_url(part.poster_path.as_deref(), "w500")),
                banner: build_image_url(part.backdrop_path.as_deref(), "w1280"),
                poster_shape: Some(PosterShape::Landscape),
                description: trim_non_blank(part.overview.as_deref()),
                release_info: part.release_date.as_deref().map(|d| take_chars(d, 4)),
                raw_release_date: part.release_date.clone(),
                imdb_rating: part.vote_average.map(format_rating),
                ..MetaPreview::default()
            })
        })
        .collect()
}

/// Trailer grouping/sorting tail of `fetchTrailers` (after the
/// primary + per-season fetches are mapped to MetaTrailers).
pub fn sort_trailers(trailers: Vec<MetaTrailer>, language: &str) -> Vec<MetaTrailer> {
    let preferred_lang = language.split('-').next().unwrap_or("").to_lowercase();

    let filtered: Vec<MetaTrailer> = trailers
        .into_iter()
        .filter(|t| {
            t.site
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case("YouTube"))
                .unwrap_or(false)
                && !t.key.trim().is_empty()
        })
        .collect();

    let mut seen: HashSet<String> = HashSet::new();
    let filtered: Vec<MetaTrailer> = filtered
        .into_iter()
        .filter(|t| seen.insert(t.key.clone()))
        .collect();

    // Group by type (insertion order), "Trailer" if blank.
    let mut categories: Vec<(String, Vec<MetaTrailer>)> = Vec::new();
    for trailer in filtered {
        let category = match trailer.trailer_type.as_deref() {
            Some(t) if !t.trim().is_empty() => trailer
                .trailer_type
                .clone()
                .unwrap_or_else(|| GENERIC_TRAILER.to_string()),
            _ => GENERIC_TRAILER.to_string(),
        };
        let existing = categories.iter().position(|(name, _)| *name == category);
        match existing {
            Some(idx) => categories[idx].1.push(trailer),
            None => categories.push((category, vec![trailer])),
        }
    }

    for (_, group) in categories.iter_mut() {
        group.sort_by(|a, b| {
            let season_rank = |t: &MetaTrailer| if t.season_number.is_some() { 0 } else { 1 };
            let lang_rank = |t: &MetaTrailer| {
                let lang = t
                    .iso6391
                    .as_deref()
                    .map(|l| l.trim().to_lowercase())
                    .unwrap_or_default();
                if lang == preferred_lang {
                    0
                } else if lang == "en" {
                    1
                } else {
                    2
                }
            };
            season_rank(a)
                .cmp(&season_rank(b))
                .then_with(|| {
                    b.season_number
                        .unwrap_or(i64::MIN)
                        .cmp(&a.season_number.unwrap_or(i64::MIN))
                })
                .then_with(|| lang_rank(a).cmp(&lang_rank(b)))
                .then_with(|| b.official.cmp(&a.official))
                .then_with(|| {
                    b.published_at
                        .as_deref()
                        .unwrap_or("")
                        .cmp(a.published_at.as_deref().unwrap_or(""))
                })
        });
    }

    let mut order: Vec<String> = categories.iter().map(|(name, _)| name.clone()).collect();
    order.sort_by(|a, b| {
        let rank = |category: &str| -> i32 {
            if category.eq_ignore_ascii_case(GENERIC_TRAILER) {
                0
            } else if categories
                .iter()
                .find(|(name, _)| name == category)
                .map(|(_, group)| group.iter().any(|t| t.official))
                .unwrap_or(false)
            {
                1
            } else {
                2
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
    });

    order
        .into_iter()
        .flat_map(|name| {
            categories
                .iter()
                .find(|(n, _)| n == &name)
                .map(|(_, group)| group.clone())
                .unwrap_or_default()
        })
        .collect()
}

pub fn normalize_entity_source_type(source_type: &str) -> String {
    match source_type.trim().to_lowercase().as_str() {
        "movie" => "movie".to_string(),
        // "tv" | "series" | "show" | _ -> "tv" (else-branch is also tv).
        _ => "tv".to_string(),
    }
}

pub fn build_entity_media_order(
    entity_kind: TmdbEntityKind,
    normalized_source_type: &str,
) -> Vec<TmdbEntityMediaType> {
    if entity_kind == TmdbEntityKind::Network {
        return vec![TmdbEntityMediaType::Tv];
    }
    if normalized_source_type == "movie" {
        vec![TmdbEntityMediaType::Movie, TmdbEntityMediaType::Tv]
    } else {
        vec![TmdbEntityMediaType::Tv, TmdbEntityMediaType::Movie]
    }
}

pub fn map_entity_discover_result(
    result: &TmdbDiscoverResult,
    media_type: TmdbEntityMediaType,
    preferred_language: &str,
    english_titles_by_id: &HashMap<i64, String>,
) -> Option<MetaPreview> {
    let title = resolve_person_name(
        result.title.as_deref().or(result.name.as_deref()),
        result.original_title.as_deref().or(result.original_name.as_deref()),
        english_titles_by_id.get(&result.id).map(|s| s.as_str()),
        preferred_language,
    )?;
    let poster = build_image_url(result.poster_path.as_deref(), "w500")
        .or_else(|| build_image_url(result.backdrop_path.as_deref(), "w780"))?;
    let date = match media_type {
        TmdbEntityMediaType::Movie => result.release_date.as_deref(),
        TmdbEntityMediaType::Tv => result.first_air_date.as_deref(),
    };
    Some(MetaPreview {
        id: format!("tmdb:{}", result.id),
        media_type: if media_type == TmdbEntityMediaType::Tv {
            "series"
        } else {
            "movie"
        }
        .to_string(),
        name: title,
        poster: Some(poster),
        banner: build_image_url(result.backdrop_path.as_deref(), "w780"),
        poster_shape: Some(PosterShape::Poster),
        description: non_blank(result.overview.as_deref()),
        release_info: date.map(|d| take_chars(d, 4)),
        ..MetaPreview::default()
    })
}

pub fn discover_results_contain_cjk_titles(results: &[TmdbDiscoverResult]) -> bool {
    results.iter().any(|r| {
        r.title
            .as_deref()
            .or(r.name.as_deref())
            .map(contains_cjk_or_hangul)
            .unwrap_or(false)
    })
}

pub fn english_discover_titles_by_id(results: &[TmdbDiscoverResult]) -> HashMap<i64, String> {
    let mut titles: HashMap<i64, String> = HashMap::new();
    for result in results {
        let text = trim_non_blank(result.title.as_deref())
            .or_else(|| trim_non_blank(result.name.as_deref()));
        if let Some(text) = text {
            if !contains_cjk_or_hangul(&text) {
                titles.entry(result.id).or_insert(text);
            }
        }
    }
    titles
}

// ---------------------------------------------------------------------------
// Fetch composition over TmdbClient (sequential mirror of the Kotlin
// coroutine fetchers; caches/concurrency are Phase 4 step 5).
// `fetch<T>` semantics come from TmdbClient::fetch_json: blank key
// or any transport/decode failure → None without propagating.
// ---------------------------------------------------------------------------

fn parse_tmdb_int(value: &str) -> Option<i64> {
    value.parse::<i64>().ok()
}

fn q1(key: &str, value: &str) -> Vec<(String, String)> {
    vec![(key.to_string(), value.to_string())]
}

/// Kotlin `backdropRequests` (`Semaphore(4)`) permit count.
pub(crate) const BACKDROP_PERMITS: usize = 4;

/// Kotlin backdrop cache bound: `if (size > 256) remove eldest`
/// (TmdbMetadataService.kt:79). Q7-A mirrors it exactly — this
/// is the ONLY bounded metadata cache; every other cache below
/// mirrors Kotlin's unbounded maps.
const BACKDROP_CACHE_CAP: usize = 256;

/// Step-5 fetch caches mirroring the Kotlin object caches in
/// `TmdbMetadataService` (design §3.6; Q7-A bounds). Shared
/// across `TmdbClient` clones, like the Kotlin singleton.
/// Insert points mirror Kotlin's, with one deliberate
/// tightening (step-5 rule): a *failed* fetch (transport/
/// decode error, blank key, cancellation) never inserts, so a
/// retry — or a corrected/changed API key — always re-requests
/// instead of serving a stale failure.
pub(crate) struct TmdbCaches {
    enrichment: Mutex<HashMap<String, (KeyStamp, TmdbEnrichment)>>,
    episodes: Mutex<HashMap<String, (KeyStamp, HashMap<(i64, i64), TmdbEpisodeEnrichment>)>>,
    more_like_this: Mutex<HashMap<String, (KeyStamp, Vec<MetaPreview>)>>,
    collections: Mutex<HashMap<String, (KeyStamp, (Option<String>, Vec<MetaPreview>))>>,
    trailers: Mutex<HashMap<String, (KeyStamp, Vec<MetaTrailer>)>>,
    persons: Mutex<HashMap<String, (KeyStamp, PersonDetail)>>,
    entity_browse: Mutex<HashMap<String, (KeyStamp, TmdbEntityBrowseData)>>,
    entity_headers: Mutex<HashMap<String, (KeyStamp, TmdbEntityHeader)>>,
    entity_rails: Mutex<HashMap<String, (KeyStamp, Vec<MetaPreview>)>>,
    backdrops: Mutex<BackdropCache>,
}

struct BackdropCache {
    map: HashMap<String, (KeyStamp, Option<String>)>,
    /// Insertion order, eldest first (Kotlin linked-map order;
    /// re-inserting an existing key does not refresh it).
    order: VecDeque<String>,
}

impl TmdbCaches {
    /// Drop every cached entry (Kotlin
    /// `MetaDetailsRepository.clear()` analog for the TMDB
    /// metadata caches; Phase 4 §3.7 invalidation callback).
    pub(crate) fn clear(&self) {
        self.enrichment.lock().unwrap().clear();
        self.episodes.lock().unwrap().clear();
        self.more_like_this.lock().unwrap().clear();
        self.collections.lock().unwrap().clear();
        self.trailers.lock().unwrap().clear();
        self.persons.lock().unwrap().clear();
        self.entity_browse.lock().unwrap().clear();
        self.entity_headers.lock().unwrap().clear();
        self.entity_rails.lock().unwrap().clear();
        let mut backdrops = self.backdrops.lock().unwrap();
        backdrops.map.clear();
        backdrops.order.clear();
    }

    pub(crate) fn new() -> Self {
        Self {
            enrichment: Mutex::new(HashMap::new()),
            episodes: Mutex::new(HashMap::new()),
            more_like_this: Mutex::new(HashMap::new()),
            collections: Mutex::new(HashMap::new()),
            trailers: Mutex::new(HashMap::new()),
            persons: Mutex::new(HashMap::new()),
            entity_browse: Mutex::new(HashMap::new()),
            entity_headers: Mutex::new(HashMap::new()),
            entity_rails: Mutex::new(HashMap::new()),
            backdrops: Mutex::new(BackdropCache {
                map: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    /// Cached backdrop lookup: outer `None` = miss; the inner
    /// value is the cached result (`None` = the images fetch
    /// succeeded but no backdrop matched — Kotlin negative
    /// caching, L67/L78).
    fn backdrop_get(&self, key: &str, stamp: &KeyStamp) -> Option<Option<String>> {
        let guard = self.backdrops.lock().ok()?;
        match guard.map.get(key) {
            Some((entry_stamp, value)) if entry_stamp == stamp => Some(value.clone()),
            _ => None,
        }
    }

    fn backdrop_put(&self, key: String, stamp: KeyStamp, value: Option<String>) {
        if let Ok(mut guard) = self.backdrops.lock() {
            if !guard.map.contains_key(&key) {
                guard.order.push_back(key.clone());
            }
            guard.map.insert(key, (stamp, value));
            while guard.map.len() > BACKDROP_CACHE_CAP {
                match guard.order.pop_front() {
                    Some(eldest) => {
                        guard.map.remove(&eldest);
                    }
                    None => break,
                }
            }
        }
    }
}

fn map_get<T: Clone>(
    map: &Mutex<HashMap<String, (KeyStamp, T)>>,
    key: &str,
    stamp: &KeyStamp,
) -> Option<T> {
    let guard = map.lock().ok()?;
    match guard.get(key) {
        Some((entry_stamp, value)) if entry_stamp == stamp => Some(value.clone()),
        _ => None,
    }
}

fn map_put<T>(
    map: &Mutex<HashMap<String, (KeyStamp, T)>>,
    key: String,
    stamp: KeyStamp,
    value: T,
) {
    if let Ok(mut guard) = map.lock() {
        guard.insert(key, (stamp, value));
    }
}

impl<H: HttpClient> TmdbClient<H> {
    async fn fetch_episode_enrichment(
        &self,
        tmdb_id: &str,
        season_numbers: &[i64],
        language: &str,
    ) -> HashMap<(i64, i64), TmdbEpisodeEnrichment> {
        let normalized_language = normalize_tmdb_language(Some(language));
        let Some(numeric_id) = parse_tmdb_int(tmdb_id) else {
            return HashMap::new();
        };
        let mut seasons: Vec<i64> = season_numbers.to_vec();
        seasons.sort_unstable();
        seasons.dedup();
        if seasons.is_empty() {
            return HashMap::new();
        }

        // Kotlin episodeCache key (L1162): the exact normalized
        // season list is part of the key, so overlapping subsets
        // refetch (mirrored).
        let cache_key = format!(
            "{}:{}:{}",
            numeric_id,
            seasons
                .iter()
                .map(|season| season.to_string())
                .collect::<Vec<_>>()
                .join(","),
            normalized_language
        );
        let stamp = self.key_stamp().await;
        if let Some(cached) = map_get(&self.caches.episodes, &cache_key, &stamp) {
            return cached;
        }

        // Kotlin fetches seasons concurrently (async + awaitAll).
        let season_futures = seasons.iter().map(|&season| {
            let normalized_language = &normalized_language;
            async move {
                let mut season_map: HashMap<(i64, i64), TmdbEpisodeEnrichment> =
                    HashMap::new();
                let Some(details) = self
                    .fetch_json::<TmdbSeasonDetailsResponse>(
                        &format!("tv/{numeric_id}/season/{season}"),
                        &q1("language", normalized_language),
                    )
                    .await
                else {
                    return season_map;
                };
                for episode in &details.episodes {
                    let Some(episode_number) = episode.episode_number else {
                        continue;
                    };
                    season_map.insert(
                        (season, episode_number),
                        TmdbEpisodeEnrichment {
                            title: trim_non_blank(episode.name.as_deref()),
                            overview: trim_non_blank(episode.overview.as_deref()),
                            thumbnail: build_image_url(episode.still_path.as_deref(), "w500"),
                            season_poster: build_image_url(details.poster_path.as_deref(), "w500"),
                            air_date: trim_non_blank(episode.air_date.as_deref()),
                            runtime_minutes: episode.runtime,
                        },
                    );
                }
                season_map
            }
        });
        let per_season = futures_util::future::join_all(season_futures).await;

        let mut merged: HashMap<(i64, i64), TmdbEpisodeEnrichment> = HashMap::new();
        for season_map in per_season {
            merged.extend(season_map);
        }
        // Kotlin inserts only a non-empty merge (L1191-1193): an
        // all-seasons-failed result is not cached.
        if !merged.is_empty() && self.stamp_is_current(&stamp).await {
            map_put(&self.caches.episodes, cache_key, stamp, merged.clone());
        }
        merged
    }

    async fn fetch_english_fallback_names(
        &self,
        numeric_id: i64,
        media_type: &str,
        language: &str,
        details: &TmdbDetailsResponse,
        credits: Option<&TmdbCreditsResponse>,
    ) -> HashMap<i64, String> {
        if language.starts_with("en")
            || language.starts_with("ja")
            || language.starts_with("ko")
            || language.starts_with("zh")
        {
            return HashMap::new();
        }
        let empty_credits;
        let credits_ref = match credits {
            Some(c) => c,
            None => {
                empty_credits = TmdbCreditsResponse::default();
                &empty_credits
            }
        };
        let needs_fallback = credits_ref
            .cast
            .iter()
            .any(|m| person_name_needs_english_fallback(m.name.as_deref(), m.original_name.as_deref()))
            || credits_ref
                .crew
                .iter()
                .any(|m| person_name_needs_english_fallback(m.name.as_deref(), m.original_name.as_deref()))
            || details.created_by.iter().any(|c| {
                person_name_needs_english_fallback(c.name.as_deref(), c.original_name.as_deref())
            });
        if !needs_fallback {
            return HashMap::new();
        }

        let english_credits = self
            .fetch_json::<TmdbCreditsResponse>(
                &format!("{media_type}/{numeric_id}/credits"),
                &q1("language", "en-US"),
            )
            .await;
        let english_tv_details = if media_type == "tv" && !details.created_by.is_empty() {
            self.fetch_json::<TmdbDetailsResponse>(
                &format!("tv/{numeric_id}"),
                &q1("language", "en-US"),
            )
            .await
        } else {
            None
        };

        let mut names: HashMap<i64, String> = HashMap::new();
        if let Some(english) = &english_credits {
            for member in &english.cast {
                if let (Some(id), Some(name)) = (member.id, trim_non_blank(member.name.as_deref())) {
                    names.insert(id, name);
                }
            }
            for member in &english.crew {
                if let (Some(id), Some(name)) = (member.id, trim_non_blank(member.name.as_deref())) {
                    names.insert(id, name);
                }
            }
        }
        if let Some(english) = &english_tv_details {
            for creator in &english.created_by {
                if let (Some(id), Some(name)) =
                    (creator.id, trim_non_blank(creator.name.as_deref()))
                {
                    names.insert(id, name);
                }
            }
        }
        names
    }

    async fn fetch_more_like_this(
        &self,
        tmdb_id: i64,
        media_type: &str,
        language: &str,
    ) -> Vec<MetaPreview> {
        // Kotlin moreLikeThisCache key (L1215). A successful
        // response caches even if every item maps out (empty
        // list); a failed fetch returns empty uncached (L1222).
        let cache_key = format!("{tmdb_id}:{media_type}:{language}:recommendations");
        let stamp = self.key_stamp().await;
        if let Some(cached) = map_get(&self.caches.more_like_this, &cache_key, &stamp) {
            return cached;
        }
        let response = self
            .fetch_json::<TmdbRecommendationResponse>(
                &format!("{media_type}/{tmdb_id}/recommendations"),
                &q1("language", language),
            )
            .await;
        match response {
            Some(response) => {
                let items = map_recommendations(&response.results, media_type);
                if self.stamp_is_current(&stamp).await {
                    map_put(&self.caches.more_like_this, cache_key, stamp, items.clone());
                }
                items
            }
            None => Vec::new(),
        }
    }

    async fn fetch_collection(
        &self,
        collection_id: i64,
        language: &str,
    ) -> (Option<String>, Vec<MetaPreview>) {
        // Kotlin collectionCache key (L1263); a failed fetch
        // returns (null, empty) uncached (L1270).
        let cache_key = format!("{collection_id}:{language}:collection");
        let stamp = self.key_stamp().await;
        if let Some(cached) = map_get(&self.caches.collections, &cache_key, &stamp) {
            return cached;
        }
        let Some(response) = self
            .fetch_json::<TmdbCollectionResponse>(
                &format!("collection/{collection_id}"),
                &q1("language", language),
            )
            .await
        else {
            return (None, Vec::new());
        };
        let items = map_collection_parts(&response.parts);
        let pair = (trim_non_blank(response.name.as_deref()), items);
        if self.stamp_is_current(&stamp).await {
            map_put(&self.caches.collections, cache_key, stamp, pair.clone());
        }
        pair
    }

    /// Videos fetch with failure distinguished: `None` = the
    /// fetch failed (transport/decode error or blank API key),
    /// `Some(vec)` = the endpoint answered (possibly empty).
    /// Kotlin's `fetchTmdbVideos` collapses both to a list and
    /// `fetchTrailers` then caches failure-degraded results;
    /// step 5 declines to cache a primary-videos failure
    /// (deliberate divergence — failed fetches never cache).
    async fn fetch_tmdb_videos(
        &self,
        endpoint: &str,
        language: &str,
    ) -> Option<Vec<TmdbVideoResult>> {
        self.fetch_json::<TmdbVideosResponse>(endpoint, &q1("language", language))
            .await
            .map(|r| r.results)
    }

    async fn fetch_trailers(
        &self,
        tmdb_id: i64,
        media_type: &str,
        language: &str,
    ) -> Vec<MetaTrailer> {
        // Kotlin trailerCache key (L1300).
        let cache_key = format!("{tmdb_id}:{media_type}:{language}:trailers");
        let stamp = self.key_stamp().await;
        if let Some(cached) = map_get(&self.caches.trailers, &cache_key, &stamp) {
            return cached;
        }
        let Some(primary_videos) = self
            .fetch_tmdb_videos(&format!("{media_type}/{tmdb_id}/videos"), language)
            .await
        else {
            return Vec::new();
        };
        let mut all_videos: Vec<MetaTrailer> = primary_videos
            .iter()
            .map(|video| video_to_meta_trailer(video, None, video.name.clone()))
            .collect();

        if media_type == "tv" {
            let details = self
                .fetch_json::<TmdbDetailsResponse>(
                    &format!("tv/{tmdb_id}"),
                    &q1("language", language),
                )
                .await;
            let season_count = details
                .and_then(|d| d.number_of_seasons)
                .unwrap_or(0)
                .max(0);
            if season_count > 0 {
                // Kotlin fetches season videos concurrently
                // (async + awaitAll, L1323-1333); order preserved.
                let season_futures = (1..=season_count).map(|season_number| async move {
                    (
                        season_number,
                        self.fetch_tmdb_videos(
                            &format!("tv/{tmdb_id}/season/{season_number}/videos"),
                            language,
                        )
                        .await,
                    )
                });
                for (season_number, videos) in
                    futures_util::future::join_all(season_futures).await
                {
                    let Some(videos) = videos else {
                        continue;
                    };
                    for video in &videos {
                        let display_name = format!(
                            "Season {season_number} - {}",
                            video.name.as_deref().unwrap_or("")
                        );
                        all_videos.push(video_to_meta_trailer(
                            video,
                            Some(season_number),
                            Some(display_name),
                        ));
                    }
                }
            }
        }

        let result = sort_trailers(all_videos, language);
        if self.stamp_is_current(&stamp).await {
            map_put(&self.caches.trailers, cache_key, stamp, result.clone());
        }
        result
    }

    /// `fetchEnrichment` port. Step 5: the six sub-fetches run
    /// concurrently (`tokio::join!`, mirroring the Kotlin
    /// `coroutineScope` asyncs) behind the enrichment cache.

    pub async fn fetch_enrichment(
        &self,
        tmdb_id: &str,
        media_type: &str,
        language: &str,
        settings: &TmdbSettings,
    ) -> Option<TmdbEnrichment> {
        let normalized_language = normalize_tmdb_language(Some(language));
        let numeric_id = parse_tmdb_int(tmdb_id)?;

        // Kotlin's enrichmentCache key is "$id:$mediaType:$language",
        // but the cached enrichment's *contents* also depend on
        // the useCollections/useMoreLikeThis/useTrailers gates
        // (collectionItems, MLT and trailers are fetched
        // conditionally inside). Kotlin does not separate those
        // gates in the key, so toggling one serves stale contents
        // until process restart — Rust separates them here
        // (deliberate divergence; step-5 key rule).
        let cache_key = format!(
            "{numeric_id}:{media_type}:{normalized_language}:collections={}:mlt={}:trailers={}",
            settings.use_collections, settings.use_more_like_this, settings.use_trailers
        );
        let stamp = self.key_stamp().await;
        if let Some(cached) = map_get(&self.caches.enrichment, &cache_key, &stamp) {
            return Some(cached);
        }

        // Kotlin runs the six sub-fetches concurrently (the
        // coroutineScope asyncs, L944-996); tokio::join! mirrors
        // that (design §3.6). Every branch fires even when the
        // details fetch fails — the `details?` below is after.
        let include_image_language = tmdb_image_languages(&normalized_language);
        // Owned endpoint/query strings: the join! futures borrow
        // them across the whole join, so they cannot be
        // format!/q1 temporaries.
        let details_endpoint = format!("{media_type}/{numeric_id}");
        let language_query = q1("language", &normalized_language);
        let credits_endpoint_tv = format!("tv/{numeric_id}/aggregate_credits");
        let credits_endpoint_movie = format!("movie/{numeric_id}/credits");
        let images_endpoint = format!("{media_type}/{numeric_id}/images");
        let images_query = q1("include_image_language", &include_image_language);
        let age_endpoint_tv = format!("tv/{numeric_id}/content_ratings");
        let age_endpoint_movie = format!("movie/{numeric_id}/release_dates");
        let details_fut = self.fetch_json::<TmdbDetailsResponse>(
            &details_endpoint,
            &language_query,
        );
        let credits_fut = async {
            if media_type == "tv" {
                self.fetch_json::<TmdbAggregateCreditsResponse>(
                    &credits_endpoint_tv,
                    &language_query,
                )
                .await
                .map(|r| r.to_standard())
            } else {
                self.fetch_json::<TmdbCreditsResponse>(
                    &credits_endpoint_movie,
                    &language_query,
                )
                .await
            }
        };
        let images_fut = self.fetch_json::<TmdbImagesResponse>(
            &images_endpoint,
            &images_query,
        );
        let age_fut = async {
            if media_type == "tv" {
                self.fetch_json::<TmdbTvContentRatingsResponse>(&age_endpoint_tv, &[])
                    .await
                    .map(|r| select_tv_age_rating(&r.results, &normalized_language))
                    .flatten()
            } else {
                self.fetch_json::<TmdbMovieReleaseDatesResponse>(&age_endpoint_movie, &[])
                    .await
                    .map(|r| select_movie_age_rating(&r.results, &normalized_language))
                    .flatten()
            }
        };
        let more_like_this_fut = async {
            if settings.use_more_like_this && (media_type == "movie" || media_type == "tv") {
                self.fetch_more_like_this(numeric_id, media_type, &normalized_language)
                    .await
            } else {
                Vec::new()
            }
        };
        let trailers_fut = async {
            if settings.use_trailers && (media_type == "movie" || media_type == "tv") {
                self.fetch_trailers(numeric_id, media_type, &normalized_language)
                    .await
            } else {
                Vec::new()
            }
        };
        let (details, credits, images, age_rating, more_like_this, trailers) = tokio::join!(
            details_fut,
            credits_fut,
            images_fut,
            age_fut,
            more_like_this_fut,
            trailers_fut
        );

        let details = details?;
        let english_fallback_names = self
            .fetch_english_fallback_names(
                numeric_id,
                media_type,
                &normalized_language,
                &details,
                credits.as_ref(),
            )
            .await;

        let genres: Vec<String> = details
            .genres
            .iter()
            .filter_map(|g| trim_non_blank(g.name.as_deref()))
            .collect();
        let description = trim_non_blank(details.overview.as_deref());
        let release_info = details.release_date.clone().or_else(|| details.first_air_date.clone());
        let localized_title = trim_non_blank(details.title.as_deref())
            .or_else(|| trim_non_blank(details.name.as_deref()));

        let people = build_people(
            &details,
            credits.as_ref(),
            media_type,
            &normalized_language,
            &english_fallback_names,
        );
        let directors = build_directors(
            &details,
            credits.as_ref(),
            media_type,
            &normalized_language,
            &english_fallback_names,
        );
        let writers = build_writers(
            credits.as_ref(),
            !directors.is_empty(),
            &normalized_language,
            &english_fallback_names,
        );

        let last_air_date = trim_non_blank(details.last_air_date.as_deref())
            .filter(|_| media_type == "tv");

        let countries: Vec<String> = {
            let produced: Vec<String> = details
                .production_countries
                .iter()
                .filter_map(|c| trim_non_blank(c.iso_3166_1.as_deref()))
                .collect();
            if produced.is_empty() {
                details
                    .origin_country
                    .iter()
                    .filter(|c| !c.trim().is_empty())
                    .cloned()
                    .collect()
            } else {
                produced
            }
        };

        let collection_name = details
            .belongs_to_collection
            .as_ref()
            .and_then(|c| trim_non_blank(c.name.as_deref()));
        let collection_items = if settings.use_collections {
            match details.belongs_to_collection.as_ref().and_then(|c| c.id) {
                Some(collection_id) => {
                    self.fetch_collection(collection_id, &normalized_language)
                        .await
                        .1
                }
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };

        let logos: Vec<TmdbImage> = images.map(|i| i.logos).unwrap_or_default();
        let enrichment = TmdbEnrichment {
            original_title: details
                .original_title
                .clone()
                .or_else(|| details.original_name.clone()),
            localized_title,
            description,
            genres,
            backdrop: build_image_url(details.backdrop_path.as_deref(), "w1280"),
            logo: build_image_url(
                select_best_localized_image_path(&logos, &normalized_language).as_deref(),
                "w500",
            ),
            poster: build_image_url(details.poster_path.as_deref(), "w500"),
            people,
            director: directors,
            writer: writers,
            release_info,
            last_air_date,
            rating: details.vote_average,
            runtime_minutes: details
                .runtime
                .or_else(|| details.episode_run_time.first().copied()),
            age_rating,
            status: trim_non_blank(details.status.as_deref()),
            countries,
            language: trim_non_blank(details.original_language.as_deref()),
            production_companies: details
                .production_companies
                .iter()
                .filter_map(company_to_meta_company)
                .collect(),
            networks: details
                .networks
                .iter()
                .filter_map(company_to_meta_company)
                .collect(),
            collection_name,
            collection_items,
            more_like_this,
            trailers,
        };

        if !enrichment.has_content() {
            return None;
        }
        // Kotlin inserts exactly here (L1088): details succeeded
        // and content is non-empty. Partial sub-fetch failures
        // still cache, as in Kotlin.
        if self.stamp_is_current(&stamp).await {
            map_put(&self.caches.enrichment, cache_key, stamp, enrichment.clone());
        }
        Some(enrichment)
    }

    /// `fetchStandaloneMeta(type, id, settings)` port. NB: unlike
    /// `ensureTmdbId`, standalone parsing requires the `tmdb:`
    /// prefix (case-insensitive), then cuts at the next `:`
    /// and parses an int.
    pub async fn fetch_standalone_meta(
        &self,
        meta_type: &str,
        id: &str,
        settings: &TmdbSettings,
    ) -> Option<MetaDetails> {
        let tmdb_id = parse_standalone_id(id)?;
        let tmdb_type = normalize_meta_type(meta_type);
        let enrichment = self
            .fetch_enrichment(&tmdb_id.to_string(), &tmdb_type, &settings.language, settings)
            .await?;
        Some(build_standalone_meta(meta_type, id, tmdb_id, &enrichment))
    }

    /// `enrichMeta(meta, fallbackItemId, settings)` port.
    pub async fn enrich_meta(
        &self,
        meta: &MetaDetails,
        fallback_item_id: &str,
        settings: &TmdbSettings,
        more_like_this_preference: &MoreLikeThisSourcePreference,
    ) -> MetaDetails {
        if !settings.enabled {
            return meta.clone();
        }
        let tmdb_type = normalize_meta_type(&meta.media_type);
        let tmdb_id = match self
            .ensure_tmdb_id(&meta.id, &tmdb_type, meta.imdb_id.as_deref())
            .await
        {
            Some(id) => id,
            None => match self
                .ensure_tmdb_id(fallback_item_id, &tmdb_type, meta.imdb_id.as_deref())
                .await
            {
                Some(id) => id,
                None => return meta.clone(),
            },
        };
        self.enrich_meta_with_id(meta, tmdb_id, &tmdb_type, settings, more_like_this_preference)
            .await
    }

    async fn enrich_meta_with_id(
        &self,
        meta: &MetaDetails,
        tmdb_id: String,
        tmdb_type: &str,
        settings: &TmdbSettings,
        more_like_this_preference: &MoreLikeThisSourcePreference,
    ) -> MetaDetails {
        let needs_episodes =
            (settings.use_episodes || settings.use_season_posters) && tmdb_type == "tv";
        let enrichment = self
            .fetch_enrichment(&tmdb_id, tmdb_type, &settings.language, settings)
            .await;
        let episode_map = if needs_episodes {
            let mut seasons: Vec<i64> = Vec::new();
            for video in &meta.videos {
                if let Some(season) = video.season {
                    if !seasons.contains(&season) {
                        seasons.push(season);
                    }
                }
            }
            self.fetch_episode_enrichment(&tmdb_id, &seasons, &settings.language)
                .await
        } else {
            HashMap::new()
        };
        apply_enrichment(
            meta,
            enrichment.as_ref(),
            &episode_map,
            settings,
            more_like_this_preference,
        )
    }

    /// `fetchPersonDetail(personId, preferCrewCredits)` port.
    /// `settings` replaces the Kotlin repository snapshot read.
    pub async fn fetch_person_detail(
        &self,
        person_id: i64,
        prefer_crew_credits: Option<bool>,
        settings: &TmdbSettings,
    ) -> Option<PersonDetail> {
        if !settings.enabled {
            return None;
        }
        let language = normalize_tmdb_language(Some(&settings.language));

        // Kotlin personCache key (L92) includes
        // preferCrewCredits ("true"/"false"/"auto") because the
        // selected credit arrays differ by it. The enabled gate
        // above precedes the cache, as in Kotlin (L89-93).
        let prefer_crew_key = match prefer_crew_credits {
            Some(true) => "true",
            Some(false) => "false",
            None => "auto",
        };
        let cache_key = format!("{person_id}:{prefer_crew_key}:{language}");
        let stamp = self.key_stamp().await;
        if let Some(cached) = map_get(&self.caches.persons, &cache_key, &stamp) {
            return Some(cached);
        }

        // Kotlin fetches person + combined credits concurrently
        // (coroutineScope asyncs, L96-113).
        let person_endpoint = format!("person/{person_id}");
        let credits_endpoint = format!("person/{person_id}/combined_credits");
        let language_query = q1("language", &language);
        let (person, credits) = tokio::join!(
            self.fetch_json::<TmdbPersonResponse>(&person_endpoint, &language_query),
            self.fetch_json::<TmdbPersonCombinedCreditsResponse>(
                &credits_endpoint,
                &language_query,
            )
        );

        let person = person?;
        let is_cjk_language = is_cjk_language(&language);
        let should_fetch_english_person = language != "en"
            && (person.biography.as_deref().map(|b| b.trim().is_empty()).unwrap_or(true)
                || (!is_cjk_language
                    && person.name.is_some()
                    && person
                        .name
                        .as_deref()
                        .map(contains_cjk_or_hangul)
                        .unwrap_or(false)
                    && (person.original_name.is_none()
                        || person
                            .original_name
                            .as_deref()
                            .map(contains_cjk_or_hangul)
                            .unwrap_or(false))));
        let should_fetch_english_credits = language != "en"
            && !is_cjk_language
            && person_credits_contain_cjk_titles(credits.as_ref());

        let english_person = if should_fetch_english_person {
            self.fetch_json::<TmdbPersonResponse>(
                &format!("person/{person_id}"),
                &q1("language", "en"),
            )
            .await
        } else {
            None
        };
        let english_credits = if should_fetch_english_credits {
            self.fetch_json::<TmdbPersonCombinedCreditsResponse>(
                &format!("person/{person_id}/combined_credits"),
                &q1("language", "en"),
            )
            .await
        } else {
            None
        };
        let english_titles_by_id = english_credit_titles_by_id(english_credits.as_ref());

        let biography = if person
            .biography
            .as_deref()
            .map(|b| b.trim().is_empty())
            .unwrap_or(true)
            && language != "en"
        {
            english_person.as_ref().and_then(|p| p.biography.clone())
        } else {
            person.biography.clone()
        };
        let biography = non_blank(biography.as_deref());

        let prefer_crew = prefer_crew_credits
            .unwrap_or_else(|| should_prefer_crew_credits(person.known_for_department.as_deref()));

        let empty_cast: Vec<TmdbPersonCreditCast> = Vec::new();
        let empty_crew: Vec<TmdbPersonCreditCrew> = Vec::new();
        let (cast_ref, crew_ref) = match &credits {
            Some(c) => (&c.cast, &c.crew),
            None => (&empty_cast, &empty_crew),
        };
        let cast_movie =
            map_person_movie_credits_from_cast(cast_ref, &language, &english_titles_by_id);
        let crew_movie =
            map_person_movie_credits_from_crew(crew_ref, &language, &english_titles_by_id);
        let cast_tv =
            map_person_tv_credits_from_cast(cast_ref, &language, &english_titles_by_id);
        let crew_tv =
            map_person_tv_credits_from_crew(crew_ref, &language, &english_titles_by_id);

        let detail = PersonDetail {
            tmdb_id: person.id.unwrap_or(person_id),
            name: resolve_person_name(
                person.name.as_deref(),
                person.original_name.as_deref(),
                english_person.as_ref().and_then(|p| p.name.as_deref()),
                &language,
            )
            .unwrap_or_else(|| GENERIC_UNKNOWN.to_string()),
            biography,
            birthday: non_blank(person.birthday.as_deref()),
            deathday: non_blank(person.deathday.as_deref()),
            place_of_birth: non_blank(person.place_of_birth.as_deref()),
            profile_photo: build_image_url(person.profile_path.as_deref(), "w500"),
            known_for: non_blank(person.known_for_department.as_deref()),
            movie_credits: select_preferred_credits(prefer_crew, cast_movie, crew_movie),
            tv_credits: select_preferred_credits(prefer_crew, cast_tv, crew_tv),
        };
        // Kotlin inserts at the end of the try block (L234);
        // every early return above (person null, disabled)
        // leaves the cache untouched.
        if self.stamp_is_current(&stamp).await {
            map_put(&self.caches.persons, cache_key, stamp, detail.clone());
        }
        Some(detail)
    }

    /// `fetchLocalizedBackdrop(id, type, language)` port.
    /// Step 5: Kotlin `backdropRequests` semaphore (4 permits,
    /// held across ensureTmdbId + cache check + fetch) and the
    /// 256-capped backdrop cache. A successful images fetch
    /// caches its result even when no backdrop matched (Kotlin
    /// negative caching); a failed or cancelled fetch caches
    /// nothing.
    pub async fn fetch_localized_backdrop(
        &self,
        id: &str,
        media_type: &str,
        language: &str,
    ) -> Option<String> {
        let normalized_type = crate::normalize_media_type(media_type);
        if normalized_type != "movie" && normalized_type != "tv" {
            return None;
        }
        let normalized_language = normalize_tmdb_language(Some(language));
        let _permit = match self.backdrop_semaphore.acquire().await {
            Ok(permit) => permit,
            Err(_) => return None,
        };
        let tmdb_id = self.ensure_tmdb_id(id, &normalized_type, None).await?;
        let stamp = self.key_stamp().await;
        let cache_key = format!("{tmdb_id}:{normalized_type}:{normalized_language}");
        if let Some(cached) = self.caches.backdrop_get(&cache_key, &stamp) {
            return cached;
        }
        let include_image_language = tmdb_image_languages(&normalized_language);
        let images = self
            .fetch_json::<TmdbImagesResponse>(
                &format!("{normalized_type}/{tmdb_id}/images"),
                &q1("include_image_language", &include_image_language),
            )
            .await?;
        let backdrop = build_image_url(
            select_best_localized_image_path(&images.backdrops, &normalized_language).as_deref(),
            "w1280",
        );
        if self.stamp_is_current(&stamp).await {
            self.caches.backdrop_put(cache_key, stamp, backdrop.clone());
        }
        backdrop
    }

    async fn fetch_entity_header(
        &self,
        entity_kind: TmdbEntityKind,
        entity_id: i64,
        fallback_name: Option<&str>,
        language: &str,
    ) -> Option<TmdbEntityHeader> {
        // Kotlin entityHeaderCache key is
        // "{kind}:{id}:{language}:header" (L584) — it omits
        // fallbackName although the built header's name depends
        // on it when the body name is blank. Rust includes it
        // (deliberate divergence; step-5 key rule).
        let cache_key = format!(
            "{}:{entity_id}:{language}:header:{fallback_name:?}",
            entity_kind.route_value()
        );
        let stamp = self.key_stamp().await;
        if let Some(cached) = map_get(&self.caches.entity_headers, &cache_key, &stamp) {
            return Some(cached);
        }

        let header = match entity_kind {
            TmdbEntityKind::Company => {
                let body = self
                    .fetch_json::<TmdbCompanyDetailsResponse>(
                        &format!("company/{entity_id}"),
                        &[],
                    )
                    .await;
                body.map(|b| TmdbEntityHeader {
                    id: b.id,
                    kind: entity_kind,
                    name: non_blank(b.name.as_deref())
                        .or_else(|| non_blank(fallback_name))
                        .unwrap_or_else(|| GENERIC_UNKNOWN.to_string()),
                    logo: build_image_url(b.logo_path.as_deref(), "w500"),
                    origin_country: non_blank(b.origin_country.as_deref()),
                    secondary_label: non_blank(b.headquarters.as_deref()),
                    description: non_blank(b.description.as_deref()),
                })
            }
            TmdbEntityKind::Network => {
                let body = self
                    .fetch_json::<TmdbNetworkDetailsResponse>(
                        &format!("network/{entity_id}"),
                        &[],
                    )
                    .await;
                body.map(|b| TmdbEntityHeader {
                    id: b.id,
                    kind: entity_kind,
                    name: non_blank(b.name.as_deref())
                        .or_else(|| non_blank(fallback_name))
                        .unwrap_or_else(|| GENERIC_UNKNOWN.to_string()),
                    logo: build_image_url(b.logo_path.as_deref(), "w500"),
                    origin_country: non_blank(b.origin_country.as_deref()),
                    secondary_label: non_blank(b.headquarters.as_deref()),
                    description: None,
                })
            }
        };

        let header = header.or_else(|| {
            non_blank(fallback_name).map(|name| TmdbEntityHeader {
                id: entity_id,
                kind: entity_kind,
                name,
                logo: None,
                origin_country: None,
                secondary_label: None,
                description: None,
            })
        });
        // Kotlin inserts any non-null header (incl. the
        // fallback-substituted one, L637-639).
        if let Some(header) = &header {
            if self.stamp_is_current(&stamp).await {
                map_put(&self.caches.entity_headers, cache_key, stamp, header.clone());
            }
        }
        header
    }

    /// `fetchEntityRailPage(...)` port. Step 5: entityRailCache
    /// behind the Kotlin-identical key.
    pub async fn fetch_entity_rail_page(
        &self,
        entity_kind: TmdbEntityKind,
        entity_id: i64,
        media_type: TmdbEntityMediaType,
        rail_type: TmdbEntityRailType,
        language: &str,
        page: i64,
    ) -> TmdbEntityRailPageResult {
        if entity_kind == TmdbEntityKind::Network && media_type == TmdbEntityMediaType::Movie {
            return TmdbEntityRailPageResult {
                items: Vec::new(),
                has_more: false,
            };
        }

        // Kotlin entityRailCache key (L489). On a hit Kotlin
        // recomputes hasMore from the cached items alone
        // (`cached.isNotEmpty()`, L490-492) — no total_pages is
        // cached. Mirrored.
        let cache_key = format!(
            "{}:{entity_id}:{}:{}:{language}:page:{page}",
            entity_kind.route_value(),
            media_type.value(),
            rail_type.value()
        );
        let stamp = self.key_stamp().await;
        if let Some(cached_items) = map_get(&self.caches.entity_rails, &cache_key, &stamp) {
            let has_more = !cached_items.is_empty();
            return TmdbEntityRailPageResult {
                items: cached_items,
                has_more,
            };
        }

        let sort_by = match (media_type, rail_type) {
            (TmdbEntityMediaType::Movie, TmdbEntityRailType::Popular) => "popularity.desc",
            (TmdbEntityMediaType::Movie, TmdbEntityRailType::TopRated) => "vote_average.desc",
            (TmdbEntityMediaType::Movie, TmdbEntityRailType::Recent) => {
                "primary_release_date.desc"
            }
            (TmdbEntityMediaType::Tv, TmdbEntityRailType::Popular) => "popularity.desc",
            (TmdbEntityMediaType::Tv, TmdbEntityRailType::TopRated) => "vote_average.desc",
            (TmdbEntityMediaType::Tv, TmdbEntityRailType::Recent) => "first_air_date.desc",
        };
        let endpoint = match media_type {
            TmdbEntityMediaType::Movie => "discover/movie",
            TmdbEntityMediaType::Tv => "discover/tv",
        };
        let vote_count_floor: Option<i64> = if rail_type == TmdbEntityRailType::TopRated {
            Some(200)
        } else {
            None
        };

        let load_discover = |request_language: &str| {
            let mut query: Vec<(String, String)> = vec![
                ("language".to_string(), request_language.to_string()),
                ("page".to_string(), page.to_string()),
                ("sort_by".to_string(), sort_by.to_string()),
            ];
            match media_type {
                TmdbEntityMediaType::Movie => query.push((
                    "with_companies".to_string(),
                    entity_id.to_string(),
                )),
                TmdbEntityMediaType::Tv => match entity_kind {
                    TmdbEntityKind::Company => query.push((
                        "with_companies".to_string(),
                        entity_id.to_string(),
                    )),
                    TmdbEntityKind::Network => query.push((
                        "with_networks".to_string(),
                        entity_id.to_string(),
                    )),
                },
            }
            if let Some(floor) = vote_count_floor {
                query.push(("vote_count.gte".to_string(), floor.to_string()));
            }
            (endpoint.to_string(), query)
        };

        let (ep, query) = load_discover(language);
        let response = self.fetch_json::<TmdbDiscoverResponse>(&ep, &query).await;
        let results: Vec<TmdbDiscoverResult> = response
            .as_ref()
            .map(|r| r.results.clone())
            .unwrap_or_default();
        let total_pages = response.and_then(|r| r.total_pages).unwrap_or(page);

        let english_titles_by_id = if language != "en"
            && !is_cjk_language(language)
            && discover_results_contain_cjk_titles(&results)
        {
            let (ep, query) = load_discover("en");
            let english = self.fetch_json::<TmdbDiscoverResponse>(&ep, &query).await;
            english
                .map(|r| english_discover_titles_by_id(&r.results))
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        let items: Vec<MetaPreview> = results
            .iter()
            .filter(|r| r.id > 0)
            .filter_map(|item| {
                map_entity_discover_result(item, media_type, language, &english_titles_by_id)
            })
            .take(20)
            .collect();

        let result = TmdbEntityRailPageResult {
            has_more: page < total_pages && !items.is_empty(),
            items,
        };
        // Kotlin inserts only non-empty items (L572-574).
        if !result.items.is_empty() && self.stamp_is_current(&stamp).await {
            map_put(&self.caches.entity_rails, cache_key, stamp, result.items.clone());
        }
        result
    }

    /// `fetchEntityBrowse(...)` port. Step 5: entityBrowseCache
    /// + header/rails fetched concurrently like Kotlin.
    pub async fn fetch_entity_browse(
        &self,
        entity_kind: TmdbEntityKind,
        entity_id: i64,
        source_type: &str,
        fallback_name: Option<&str>,
        settings: &TmdbSettings,
    ) -> Option<TmdbEntityBrowseData> {
        if !settings.enabled {
            return None;
        }
        let language = normalize_tmdb_language(Some(&settings.language));
        let normalized_source_type = normalize_entity_source_type(source_type);

        // Kotlin entityBrowseCache key (L418) omits
        // fallbackName although the substituted header's name
        // depends on it — Rust includes it (same divergence
        // class as the header key). The enabled gate above
        // precedes the cache, as in Kotlin (L412-419).
        let cache_key = format!(
            "{}:{entity_id}:{normalized_source_type}:{language}:{fallback_name:?}",
            entity_kind.route_value()
        );
        let stamp = self.key_stamp().await;
        if let Some(cached) = map_get(&self.caches.entity_browse, &cache_key, &stamp) {
            return Some(cached);
        }

        // Kotlin fetches the header and every rail concurrently
        // (coroutineScope asyncs + awaitAll, L423-450); the
        // mediaOrder x railType iteration order is preserved.
        let header_fut =
            self.fetch_entity_header(entity_kind, entity_id, fallback_name, &language);
        let mut rail_futures = Vec::new();
        for media_type in build_entity_media_order(entity_kind, &normalized_source_type) {
            for rail_type in TmdbEntityRailType::entries() {
                let language_ref = &language;
                rail_futures.push(async move {
                    let page_result = self
                        .fetch_entity_rail_page(
                            entity_kind,
                            entity_id,
                            media_type,
                            rail_type,
                            language_ref,
                            1,
                        )
                        .await;
                    if page_result.items.is_empty() {
                        None
                    } else {
                        Some(TmdbEntityRail {
                            media_type,
                            rail_type,
                            items: page_result.items,
                            current_page: 1,
                            has_more: page_result.has_more,
                            is_loading: false,
                        })
                    }
                });
            }
        }
        let (header, rail_results) = tokio::join!(
            header_fut,
            futures_util::future::join_all(rail_futures)
        );
        let rails: Vec<TmdbEntityRail> = rail_results.into_iter().flatten().collect();

        if header.is_none() && rails.is_empty() {
            return None;
        }
        let header = header.unwrap_or(TmdbEntityHeader {
            id: entity_id,
            kind: entity_kind,
            name: non_blank(fallback_name).unwrap_or_else(|| GENERIC_UNKNOWN.to_string()),
            logo: None,
            origin_country: None,
            secondary_label: None,
            description: None,
        });
        let data = TmdbEntityBrowseData { header, rails };
        // Kotlin inserts the (possibly fallback-substituted)
        // browse data here (L473); the header-null-and-no-rails
        // case returned above uncached.
        if self.stamp_is_current(&stamp).await {
            map_put(&self.caches.entity_browse, cache_key, stamp, data.clone());
        }
        Some(data)
    }
}

fn parse_standalone_id(id: &str) -> Option<i64> {
    let lower_prefix = id.get(..5)?.to_ascii_lowercase();
    if lower_prefix != "tmdb:" {
        return None;
    }
    let rest = &id[5..];
    let segment = rest.split(':').next().unwrap_or("");
    parse_tmdb_int(segment)
}
