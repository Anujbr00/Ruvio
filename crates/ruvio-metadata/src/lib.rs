//! TMDB metadata service.
//! Ports `features/tmdb/TmdbService.kt`, `TmdbMetadataService.kt`,
//! `TmdbImages.kt`, `TmdbAgeRatings.kt`.
//!
//! Replacement note: Kotlin uses Ktor; Rust uses reqwest. Wire format
//! (api_key query param, find/external_ids endpoints) is unchanged.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use ruvio_models::*;
use ruvio_net::{HttpClient, RequestOptions, ReqwestHttpClient};

pub mod images;
pub mod metadata;
pub mod settings;

/// `normalizeMediaType` port.
pub fn normalize_media_type(media_type: &str) -> String {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "movie" | "film" => "movie".to_string(),
        "tv" | "series" | "show" | "tvshow" => "tv".to_string(),
        other => other.to_string(),
    }
}

/// `buildTmdbUrl` port (TmdbService.kt:121-138): api_key first,
/// blank query values skipped, and **raw join with no
/// percent-encoding** — Kotlin callers prepare values (trim-only)
/// and spaces/`&` in a search query reach the URL string raw.
/// Rust previously percent-encoded here; Phase 4 Q3 (default A)
/// pins the Kotlin behaviour.
pub fn build_tmdb_url(endpoint: &str, api_key: &str, query: &[(String, String)]) -> String {
    let mut params: Vec<(String, String)> = vec![("api_key".to_string(), api_key.to_string())];
    for (k, v) in query {
        if !v.trim().is_empty() {
            params.push((k.clone(), v.clone()));
        }
    }
    let qs = params
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let endpoint = endpoint.strip_prefix('/').unwrap_or(endpoint);
    format!("https://api.themoviedb.org/3/{endpoint}?{qs}")
}

#[derive(Debug, Deserialize, Default)]
struct TmdbFindResponse {
    #[serde(default, rename = "movie_results")]
    movie_results: Vec<TmdbExternalResult>,
    #[serde(default, rename = "tv_results")]
    tv_results: Vec<TmdbExternalResult>,
}

#[derive(Debug, Deserialize)]
struct TmdbExternalResult {
    id: i64,
}

#[derive(Debug, Deserialize, Default)]
struct TmdbExternalIdsResponse {
    #[serde(default, rename = "imdb_id")]
    imdb_id: Option<String>,
}

/// `ensureTmdbId` input normalization (TmdbService.kt:21-27):
/// strip one each of `tmdb:`/`movie:`/`series:` (in order), cut
/// at the first `:` then `/`, trim.
fn normalize_ensure_input(video_id: &str) -> String {
    let s = video_id.strip_prefix("tmdb:").unwrap_or(video_id);
    let s = s.strip_prefix("movie:").unwrap_or(s);
    let s = s.strip_prefix("series:").unwrap_or(s);
    let s = s.split(':').next().unwrap_or("");
    let s = s.split('/').next().unwrap_or("");
    s.trim().to_string()
}

/// Kotlin `startsWith("tt", ignoreCase = true)` without slicing
/// on a non-char-boundary.
fn has_tt_prefix(value: &str) -> bool {
    value.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("tt"))
}

/// Cache-entry epoch for key/profile changes: every cache
/// entry is stored with the stamp resolved when its fetch
/// started, and reads only serve entries whose stamp equals
/// the current one. A key change/removal or a profile switch
/// (client rebuilt with the new profile's repository, hence a
/// new profile id) therefore makes prior entries unreachable,
/// and in-flight fetches finishing after the change cannot
/// refill the caches (inserts are stamp-checked). Fixed-key
/// clients stamp `(None, key)` forever, so their behaviour is
/// unchanged.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct KeyStamp {
    profile_id: Option<i64>,
    key: String,
}

#[derive(Clone)]
enum ApiKeySource {
    /// Construction-time key (tests, env-only composition).
    Fixed(String),
    /// Per-request resolution through a profile's settings
    /// repository, mirroring Kotlin's `effectiveApiKey()` call
    /// inside every fetch (TmdbMetadataService.kt:1201).
    Settings(crate::settings::TmdbSettingsRepository),
}

#[derive(Clone)]
pub struct TmdbClient<H = ReqwestHttpClient> {
    key_source: ApiKeySource,
    http: H,
    /// Kotlin `imdbToTmdbCache` (shared across clones, like the
    /// Kotlin singleton object): `"<imdbId>:<normalizedType>"` →
    /// tmdb id digits.
    imdb_to_tmdb_cache: Arc<Mutex<HashMap<String, (KeyStamp, String)>>>,
    /// Kotlin `tmdbToImdbCache`: `"<tmdbId>:<normalizedType>"` →
    /// imdb id. Populated alongside the reverse cache.
    tmdb_to_imdb_cache: Arc<Mutex<HashMap<String, (KeyStamp, String)>>>,
    /// Step-5 metadata caches (Kotlin object caches in
    /// `TmdbMetadataService`; bounds per Q7-A).
    caches: Arc<crate::metadata::TmdbCaches>,
    /// Kotlin `backdropRequests` semaphore (4 permits).
    backdrop_semaphore: Arc<tokio::sync::Semaphore>,
}

impl TmdbClient<ReqwestHttpClient> {
    pub fn new(api_key: String) -> Self {
        Self {
            key_source: ApiKeySource::Fixed(api_key),
            http: ReqwestHttpClient::new(),
            imdb_to_tmdb_cache: Arc::new(Mutex::new(HashMap::new())),
            tmdb_to_imdb_cache: Arc::new(Mutex::new(HashMap::new())),
            caches: Arc::new(crate::metadata::TmdbCaches::new()),
            backdrop_semaphore: Arc::new(tokio::sync::Semaphore::new(
                crate::metadata::BACKDROP_PERMITS,
            )),
        }
    }

    /// Client resolving the effective TMDB key per request from
    /// a profile's settings repository (Kotlin parity). Key
    /// changes/removals within the profile, account wipes, and
    /// (via rebuild with the new profile's repository) profile
    /// switches/deletions never leave a stale key in use.
    pub fn with_settings(repo: crate::settings::TmdbSettingsRepository) -> Self {
        Self::with_settings_http(repo, ReqwestHttpClient::new())
    }

}

impl<H: HttpClient> TmdbClient<H> {
    /// Wrap an already-configured trait client. (`with_client` for a
    /// raw reqwest::Client was removed in Phase 4 step 1.)
    pub fn with_http(api_key: String, http: H) -> Self {
        Self {
            key_source: ApiKeySource::Fixed(api_key),
            http,
            imdb_to_tmdb_cache: Arc::new(Mutex::new(HashMap::new())),
            tmdb_to_imdb_cache: Arc::new(Mutex::new(HashMap::new())),
            caches: Arc::new(crate::metadata::TmdbCaches::new()),
            backdrop_semaphore: Arc::new(tokio::sync::Semaphore::new(
                crate::metadata::BACKDROP_PERMITS,
            )),
        }
    }

    /// Settings-repository client over an already-configured
    /// trait transport (see `TmdbClient::with_settings`).
    pub fn with_settings_http(repo: crate::settings::TmdbSettingsRepository, http: H) -> Self {
        Self {
            key_source: ApiKeySource::Settings(repo),
            http,
            imdb_to_tmdb_cache: Arc::new(Mutex::new(HashMap::new())),
            tmdb_to_imdb_cache: Arc::new(Mutex::new(HashMap::new())),
            caches: Arc::new(crate::metadata::TmdbCaches::new()),
            backdrop_semaphore: Arc::new(tokio::sync::Semaphore::new(
                crate::metadata::BACKDROP_PERMITS,
            )),
        }
    }

    fn cache_get(
        cache: &Arc<Mutex<HashMap<String, (KeyStamp, String)>>>,
        key: &str,
        stamp: &KeyStamp,
    ) -> Option<String> {
        let guard = cache.lock().ok()?;
        match guard.get(key) {
            Some((entry_stamp, value)) if entry_stamp == stamp => Some(value.clone()),
            _ => None,
        }
    }

    fn cache_put(
        cache: &Arc<Mutex<HashMap<String, (KeyStamp, String)>>>,
        key: String,
        stamp: KeyStamp,
        value: &str,
    ) {
        if let Ok(mut guard) = cache.lock() {
            guard.insert(key, (stamp, value.to_string()));
        }
    }

    /// The key a request right now would use (Kotlin
    /// `effectiveApiKey()`): the profile's trimmed personal key
    /// when set, else the bundled fallback, resolved from the
    /// stores on every call.
    pub(crate) async fn effective_api_key(&self) -> String {
        match &self.key_source {
            ApiKeySource::Fixed(key) => key.clone(),
            ApiKeySource::Settings(repo) => {
                repo.effective_api_key().await.unwrap_or_default()
            }
        }
    }

    /// Drop every cached entry, including the id caches
    /// (Kotlin `MetaDetailsRepository.clear()` analog; the
    /// details-cache invalidation callback for TMDB key
    /// changes, Phase 4 §3.7). The KeyStamp guards already
    /// make pre-change entries unreachable; this also frees
    /// the memory and covers the id caches.
    pub fn clear_caches(&self) {
        self.imdb_to_tmdb_cache.lock().unwrap().clear();
        self.tmdb_to_imdb_cache.lock().unwrap().clear();
        self.caches.clear();
    }

    /// Current cache stamp (see `KeyStamp`).
    pub(crate) async fn key_stamp(&self) -> KeyStamp {
        match &self.key_source {
            ApiKeySource::Fixed(key) => KeyStamp {
                profile_id: None,
                key: key.clone(),
            },
            ApiKeySource::Settings(repo) => KeyStamp {
                profile_id: Some(repo.profile_id()),
                key: repo.effective_api_key().await.unwrap_or_default(),
            },
        }
    }

    /// Whether `stamp` still describes the current
    /// (profile, key) — checked before cache inserts so
    /// in-flight fetches finishing after a key/profile change
    /// do not refill the caches.
    pub(crate) async fn stamp_is_current(&self, stamp: &KeyStamp) -> bool {
        &self.key_stamp().await == stamp
    }

    pub async fn is_configured(&self) -> bool {
        !self.effective_api_key().await.trim().is_empty()
    }

    async fn fetch_json<T: serde::de::DeserializeOwned>(&self, endpoint: &str, query: &[(String, String)]) -> Option<T> {
        // Kotlin resolves the key per request
        // (TmdbMetadataService.kt:1201 `effectiveApiKey()`;
        // TmdbService.kt:19/48 likewise): a key change,
        // removal, profile switch or account wipe takes effect
        // on the very next request, with no client rebuild.
        let api_key = self.effective_api_key().await;
        if api_key.trim().is_empty() {
            return None;
        }
        let url = build_tmdb_url(endpoint, &api_key, query);
        // Trait transport: errors already have the api_key redacted
        // (ruvio_net maps transport errors through `redacted`); the
        // log line carries the endpoint only (Kotlin:
        // TmdbService.kt fetchWithRetry log, `"$endpoint --- $error"`).
        match self.http.get_text(&url, &RequestOptions::default()).await {
            Ok(text) => serde_json::from_str(&text).ok(),
            Err(e) => {
                eprintln!("TMDB request failed for {endpoint}: {e}");
                None
            }
        }
    }

    /// `ensureTmdbId(videoId, mediaType, fallbackImdbId)`
    /// (TmdbService.kt:18-42): strip one `tmdb:`/`movie:`/`series:`
    /// prefix (in that order), cut at the first `:` then `/`, trim.
    /// Blank → None; all-digits → itself (**bare digits**, Q11 —
    /// previously this returned `"tmdb:{id}"`); `tt…`
    /// (case-insensitive) → `imdb_to_tmdb`; else a `tt…` fallback
    /// after trim + cut at `:` → `imdb_to_tmdb`; else None.
    pub async fn ensure_tmdb_id(&self, video_id: &str, media_type: &str, fallback_imdb_id: Option<&str>) -> Option<String> {
        let normalized = normalize_ensure_input(video_id);
        if normalized.is_empty() {
            return None;
        }
        if normalized.chars().all(|c| c.is_ascii_digit()) {
            return Some(normalized);
        }
        if has_tt_prefix(&normalized) {
            return self
                .imdb_to_tmdb(&normalized, media_type)
                .await
                .map(|id| id.to_string());
        }
        let fallback = fallback_imdb_id
            .map(|f| f.trim().split(':').next().unwrap_or(""))
            .filter(|f| has_tt_prefix(f));
        let fallback = fallback?;
        self.imdb_to_tmdb(fallback, media_type)
            .await
            .map(|id| id.to_string())
    }

    /// `imdbToTmdb` (TmdbService.kt:70-97): both-direction
    /// caches keyed `"<imdbId>:<normalizedType>"`; find picks
    /// movie results for movie, tv for tv, movie-else-tv for
    /// other types; ids must be `> 0`.
    pub async fn imdb_to_tmdb(&self, imdb_id: &str, media_type: &str) -> Option<i64> {
        let normalized_type = normalize_media_type(media_type);
        let stamp = self.key_stamp().await;
        let cache_key = format!("{imdb_id}:{normalized_type}");
        if let Some(hit) = Self::cache_get(&self.imdb_to_tmdb_cache, &cache_key, &stamp) {
            return hit.parse::<i64>().ok();
        }
        let find: TmdbFindResponse = self
            .fetch_json(
                &format!("find/{imdb_id}"),
                &[("external_source".to_string(), "imdb_id".to_string())],
            )
            .await?;
        let result_id = match normalized_type.as_str() {
            "movie" => find.movie_results.first().map(|r| r.id),
            "tv" => find.tv_results.first().map(|r| r.id),
            _ => find
                .movie_results
                .first()
                .map(|r| r.id)
                .or_else(|| find.tv_results.first().map(|r| r.id)),
        }
        .filter(|id| *id > 0);
        if let Some(id) = result_id {
            if self.stamp_is_current(&stamp).await {
                Self::cache_put(
                    &self.imdb_to_tmdb_cache,
                    cache_key,
                    stamp.clone(),
                    &id.to_string(),
                );
                Self::cache_put(
                    &self.tmdb_to_imdb_cache,
                    format!("{id}:{normalized_type}"),
                    stamp,
                    imdb_id,
                );
            }
        }
        result_id
    }

    /// `tmdbToImdb` (TmdbService.kt:46-68): cache first; endpoint
    /// is `tv/…` only for tv, every other type uses `movie/…`;
    /// the imdb id is trimmed and must be non-blank; both caches
    /// are populated on success.
    pub async fn tmdb_to_imdb(&self, tmdb_id: i64, media_type: &str) -> Option<String> {
        let normalized_type = normalize_media_type(media_type);
        let stamp = self.key_stamp().await;
        let cache_key = format!("{tmdb_id}:{normalized_type}");
        if let Some(hit) = Self::cache_get(&self.tmdb_to_imdb_cache, &cache_key, &stamp) {
            return Some(hit);
        }
        let kind = if normalized_type == "tv" { "tv" } else { "movie" };
        let ext: TmdbExternalIdsResponse =
            self.fetch_json(&format!("{kind}/{tmdb_id}/external_ids"), &[]).await?;
        let imdb_id = ext
            .imdb_id
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())?;
        if self.stamp_is_current(&stamp).await {
            Self::cache_put(&self.tmdb_to_imdb_cache, cache_key, stamp.clone(), &imdb_id);
            Self::cache_put(
                &self.imdb_to_tmdb_cache,
                format!("{imdb_id}:{normalized_type}"),
                stamp,
                &tmdb_id.to_string(),
            );
        }
        Some(imdb_id)
    }

    /// Raw TMDB details document (used by enrichment + collections).
    pub async fn fetch_details(&self, media_type: &str, tmdb_id: i64, append: &str) -> Option<Value> {
        let kind = normalize_media_type(media_type);
        let query = if append.is_empty() {
            Vec::new()
        } else {
            vec![("append_to_response".to_string(), append.to_string())]
        };
        self.fetch_json(&format!("{kind}/{tmdb_id}"), &query).await
    }

    /// Age rating: US TV content rating / movie release certification.
    pub async fn age_rating(&self, media_type: &str, tmdb_id: i64) -> Option<String> {
        let kind = normalize_media_type(media_type);
        if kind == "tv" {
            let value: Value = self.fetch_json(&format!("tv/{tmdb_id}/content_ratings"), &[]).await?;
            let results = value.get("results")?.as_array()?;
            for r in results {
                if r.get("iso_3166_1").and_then(|v| v.as_str()) == Some("US") {
                    return r.get("rating").and_then(|v| v.as_str()).map(|s| s.to_string()).filter(|s| !s.is_empty());
                }
            }
            None
        } else {
            let value: Value = self.fetch_json(&format!("movie/{tmdb_id}/release_dates"), &[]).await?;
            let results = value.get("results")?.as_array()?;
            for r in results {
                if r.get("iso_3166_1").and_then(|v| v.as_str()) != Some("US") {
                    continue;
                }
                if let Some(dates) = r.get("release_dates").and_then(|v| v.as_array()) {
                    for d in dates {
                        if let Some(cert) = d.get("certification").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                            return Some(cert.to_string());
                        }
                    }
                }
            }
            None
        }
    }

    /// Enrich a MetaDetails with TMDB fields (logos, backdrops, external
    /// ratings, collection) — the core of `TmdbMetadataService`.
    pub async fn enrich_details(&self, details: &mut MetaDetails) -> Result<()> {
        let Some(tmdb_id_str) = self
            .ensure_tmdb_id(&details.id, &details.media_type, details.imdb_id.as_deref())
            .await
        else {
            return Ok(());
        };
        // Q11: ensure_tmdb_id returns bare digits.
        let Some(tmdb_id) = tmdb_id_str.parse::<i64>().ok() else {
            return Ok(());
        };
        let kind = normalize_media_type(&details.media_type);
        let Some(doc) = self
            .fetch_details(&kind, tmdb_id, "external_ids,images,credits,videos")
            .await
        else {
            return Ok(());
        };
        if details.poster.is_none() {
            details.poster = doc.get("poster_path").and_then(|v| v.as_str()).map(|p| tmdb_image_url(p, "w500"));
        }
        if details.background.is_none() {
            details.background = doc.get("backdrop_path").and_then(|v| v.as_str()).map(|p| tmdb_image_url(p, "w780"));
        }
        if details.description.is_none() {
            details.description = doc.get("overview").and_then(|v| v.as_str()).map(|s| s.to_string());
        }
        if details.external_ratings.is_empty() {
            if let Some(score) = doc.get("vote_average").and_then(|v| v.as_f64()) {
                if score > 0.0 {
                    details.external_ratings.push(MetaExternalRating {
                        source: "TMDB".to_string(),
                        value: score,
                        is_certified: doc.get("vote_count").and_then(|v| v.as_i64()).unwrap_or(0) >= 100,
                    });
                }
            }
        }
        if details.imdb_id.is_none() {
            details.imdb_id = doc
                .get("external_ids")
                .and_then(|e| e.get("imdb_id"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| doc.get("imdb_id").and_then(|v| v.as_str()).map(|s| s.to_string()));
        }
        Ok(())
    }
}

/// `TmdbImages` helpers.
pub fn tmdb_image_url(path: &str, size: &str) -> String {
    format!("https://image.tmdb.org/t/p/{size}{}", normalized_path(path))
}

fn normalized_path(path: &str) -> String {
    if path.starts_with('/') { path.to_string() } else { format!("/{path}") }
}

pub fn tmdb_poster_url(path: Option<&str>) -> Option<String> {
    path.map(|p| tmdb_image_url(p, "w500"))
}

pub fn tmdb_backdrop_url(path: Option<&str>) -> Option<String> {
    path.map(|p| tmdb_image_url(p, "w780"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_building() {
        let url = build_tmdb_url("/movie/5/external_ids", "KEY", &[("language".into(), "en-US".into())]);
        assert!(url.starts_with("https://api.themoviedb.org/3/movie/5/external_ids?api_key=KEY&"));
        assert_eq!(normalize_media_type("Series"), "tv");
        assert_eq!(normalize_media_type("FILM"), "movie");
    }
}

#[cfg(test)]
mod phase4_step1_tests {
    use super::*;
    use ruvio_net::{CannedResponse, MockHttpClient};
    use std::sync::Arc;

    /// Q3: Kotlin raw-joins (TmdbService.kt:121-138) — a search
    /// query with spaces and `&` (caller-trimmed only, e.g.
    /// TmdbCollectionSourceResolver.kt:118-126) reaches the URL
    /// string raw, api_key first, blank values skipped.
    #[test]
    fn build_tmdb_url_raw_join_matches_kotlin() {
        let url = build_tmdb_url(
            "search/movie",
            "KEY",
            &[
                ("query".to_string(), "the dark & stormy".to_string()),
                ("page".to_string(), "  ".to_string()),
                ("language".to_string(), "en-US".to_string()),
            ],
        );
        assert_eq!(
            url,
            "https://api.themoviedb.org/3/search/movie?api_key=KEY&query=the dark & stormy&language=en-US"
        );
        // Single leading slash stripped like Kotlin removePrefix("/").
        let url2 = build_tmdb_url("/find/tt1", "KEY", &[]);
        assert_eq!(url2, "https://api.themoviedb.org/3/find/tt1?api_key=KEY");
    }

    #[tokio::test]
    async fn imdb_to_tmdb_runs_over_trait_transport() {
        let mock = MockHttpClient::new();
        mock.get(
            "https://api.themoviedb.org/3/find/tt1375666?api_key=SENTINEL&external_source=imdb_id",
            CannedResponse::json(200, &serde_json::json!({"movie_results": [{"id": 27205}]})),
        );
        let shared = Arc::new(mock);
        let client = TmdbClient::with_http("SENTINEL".to_string(), shared.clone());
        let id = client.imdb_to_tmdb("tt1375666", "movie").await;
        assert_eq!(id, Some(27205));
        let reqs = shared.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "GET");
    }

    /// Q3 end-to-end: a caller-prepared (trimmed) search query
    /// containing spaces and `&` is sent raw-joined, byte-exact.
    #[tokio::test]
    async fn search_with_space_and_ampersand_is_raw_joined() {
        let mock = MockHttpClient::new();
        let raw_url = "https://api.themoviedb.org/3/search/movie?api_key=SENTINEL&query=the dark & stormy";
        mock.get(raw_url, CannedResponse::json(200, &serde_json::json!({"results": []})));
        let shared = Arc::new(mock);
        let client = TmdbClient::with_http("SENTINEL".to_string(), shared.clone());
        let trimmed = "the dark & stormy".trim();
        let found: Option<Value> = client
            .fetch_json("search/movie", &[("query".to_string(), trimmed.to_string())])
            .await;
        assert!(found.is_some(), "raw-joined URL must hit the mock route");
        let reqs = shared.requests();
        assert_eq!(reqs[0].url, raw_url);
        assert!(!reqs[0].url.contains("%20") && !reqs[0].url.contains("%26"));
    }

    #[tokio::test]
    async fn unconfigured_client_never_touches_transport() {
        let shared = Arc::new(MockHttpClient::new());
        let client = TmdbClient::with_http("  ".to_string(), shared.clone());
        assert!(!client.is_configured().await);
        assert_eq!(client.imdb_to_tmdb("tt1", "movie").await, None);
        assert!(shared.requests().is_empty());
    }

    #[tokio::test]
    async fn transport_failure_yields_none_without_leaking_key_in_result() {
        // No route registered: the trait transport errors (its
        // message is redacted in ruvio-net); fetch_json maps any
        // error to None, and the endpoint-only log line is the
        // only diagnostic (see fetch_json).
        let shared = Arc::new(MockHttpClient::new());
        let client = TmdbClient::with_http("SENTINEL".to_string(), shared.clone());
        let result = client.imdb_to_tmdb("tt1375666", "movie").await;
        assert_eq!(result, None);
        assert!(!format!("{result:?}").contains("SENTINEL"));
        let reqs = shared.requests();
        assert_eq!(reqs.len(), 1, "request was attempted exactly once");
    }
}

#[cfg(test)]
mod phase4_step3_tests {
    use super::*;
    use ruvio_net::{CannedResponse, MockHttpClient};
    use std::sync::Arc;

    const KEY: &str = "SENTINEL";

    fn client_with(routes: Vec<(&str, Value)>) -> (TmdbClient<Arc<MockHttpClient>>, Arc<MockHttpClient>) {
        let mock = MockHttpClient::new();
        for (url, body) in routes {
            mock.get(url, CannedResponse::json(200, &body));
        }
        let shared = Arc::new(mock);
        (
            TmdbClient::with_http(KEY.to_string(), shared.clone()),
            shared,
        )
    }

    fn find_url(imdb: &str) -> String {
        build_tmdb_url(
            &format!("find/{imdb}"),
            KEY,
            &[("external_source".to_string(), "imdb_id".to_string())],
        )
    }

    /// Q11: prefixed and bare inputs resolve to bare digits with
    /// no network call (Kotlin TmdbService.kt:21-35).
    #[tokio::test]
    async fn prefixed_and_bare_inputs_return_bare_digits_without_network() {
        let (client, mock) = client_with(vec![]);
        for (input, expected) in [
            ("tmdb:27205", "27205"),
            ("movie:27205", "27205"),
            ("series:1399", "1399"),
            ("27205", "27205"),
            ("007", "007"),
            ("tmdb:27205:extra", "27205"),
            ("27205/extra", "27205"),
            ("tmdb:movie:5", "5"),
            ("movie:series:42", "42"),
        ] {
            assert_eq!(
                client.ensure_tmdb_id(input, "movie", None).await.as_deref(),
                Some(expected),
                "input {input:?}"
            );
        }
        assert!(mock.requests().is_empty(), "digit paths must not hit the network");
    }

    /// Prefix stripping happens before trimming (Kotlin order):
    /// a leading space defeats `removePrefix("tmdb:")`, leaving
    /// `"tmdb"` after the `:` cut — not digits, not `tt…` → None.
    #[tokio::test]
    async fn leading_space_defeats_prefix_strip_like_kotlin() {
        let (client, mock) = client_with(vec![]);
        assert_eq!(client.ensure_tmdb_id(" tmdb:27205", "movie", None).await, None);
        assert!(mock.requests().is_empty());
    }

    #[tokio::test]
    async fn empty_inputs_return_none_without_network() {
        let (client, mock) = client_with(vec![]);
        for input in ["", "   ", "tmdb:", ":", "/", "movie:"] {
            assert_eq!(
                client.ensure_tmdb_id(input, "movie", None).await,
                None,
                "input {input:?}"
            );
        }
        assert!(mock.requests().is_empty());
    }

    #[tokio::test]
    async fn non_numeric_without_tt_or_fallback_returns_none() {
        let (client, mock) = client_with(vec![]);
        assert_eq!(client.ensure_tmdb_id("abc", "movie", None).await, None);
        assert_eq!(client.ensure_tmdb_id("nm12345", "movie", None).await, None);
        assert_eq!(
            client.ensure_tmdb_id("some-slug", "movie", Some("nm9")).await,
            None
        );
        assert_eq!(
            client.ensure_tmdb_id("some-slug", "movie", Some("  ")).await,
            None
        );
        assert!(mock.requests().is_empty());
    }

    #[tokio::test]
    async fn tt_ids_resolve_via_find_to_bare_digits() {
        let (client, mock) = client_with(vec![(
            &find_url("tt1375666"),
            serde_json::json!({"movie_results": [{"id": 27205}]}),
        )]);
        assert_eq!(
            client.ensure_tmdb_id("tt1375666", "movie", None).await.as_deref(),
            Some("27205")
        );
        assert_eq!(mock.requests().len(), 1);

        // Case-insensitive tt check; endpoint keeps caller case.
        let (client2, _) = client_with(vec![(
            &find_url("TT1375666"),
            serde_json::json!({"movie_results": [{"id": 27205}]}),
        )]);
        assert_eq!(
            client2.ensure_tmdb_id("TT1375666", "movie", None).await.as_deref(),
            Some("27205")
        );

        // Cut at `/` before the tt check.
        let (client3, _) = client_with(vec![(
            &find_url("tt1375666"),
            serde_json::json!({"movie_results": [{"id": 27205}]}),
        )]);
        assert_eq!(
            client3.ensure_tmdb_id("tt1375666/extra", "movie", None).await.as_deref(),
            Some("27205")
        );
    }

    #[tokio::test]
    async fn fallback_tt_id_is_used_when_video_id_is_not_resolvable() {
        let (client, mock) = client_with(vec![(
            &find_url("tt1375666"),
            serde_json::json!({"movie_results": [{"id": 27205}]}),
        )]);
        assert_eq!(
            client
                .ensure_tmdb_id("some-slug", "movie", Some("tt1375666"))
                .await
                .as_deref(),
            Some("27205")
        );

        let (client2, _) = client_with(vec![(
            &find_url("tt1375666"),
            serde_json::json!({"movie_results": [{"id": 27205}]}),
        )]);
        assert_eq!(
            client2
                .ensure_tmdb_id("some-slug", "movie", Some("tt1375666:note"))
                .await
                .as_deref(),
            Some("27205")
        );
        assert_eq!(mock.requests().len(), 1);
    }

    #[tokio::test]
    async fn caches_prevent_repeat_requests_and_cross_populate() {
        let (client, mock) = client_with(vec![
            (
                &find_url("tt1375666"),
                serde_json::json!({"movie_results": [{"id": 27205}]}),
            ),
            (
                &build_tmdb_url("movie/27205/external_ids", KEY, &[]),
                serde_json::json!({"imdb_id": " tt1375666 "}),
            ),
        ]);
        assert_eq!(client.imdb_to_tmdb("tt1375666", "movie").await, Some(27205));
        assert_eq!(client.imdb_to_tmdb("tt1375666", "movie").await, Some(27205));
        assert_eq!(mock.requests().len(), 1, "second resolve must hit the cache");

        // tmdb_to_imdb trims, then cross-populates the reverse cache.
        let (client2, mock2) = client_with(vec![(
            &build_tmdb_url("movie/27205/external_ids", KEY, &[]),
            serde_json::json!({"imdb_id": " tt1375666 "}),
        )]);
        assert_eq!(
            client2.tmdb_to_imdb(27205, "movie").await.as_deref(),
            Some("tt1375666")
        );
        assert_eq!(client2.imdb_to_tmdb("tt1375666", "movie").await, Some(27205));
        assert_eq!(mock2.requests().len(), 1, "reverse cache must serve imdb_to_tmdb");

        // Cache keys include the normalized media type.
        let (client3, mock3) = client_with(vec![
            (
                &find_url("tt1375666"),
                serde_json::json!({"movie_results": [{"id": 27205}], "tv_results": [{"id": 1399}]}),
            ),
        ]);
        assert_eq!(client3.imdb_to_tmdb("tt1375666", "movie").await, Some(27205));
        assert_eq!(client3.imdb_to_tmdb("tt1375666", "tv").await, Some(1399));
        assert_eq!(client3.imdb_to_tmdb("tt1375666", "movie").await, Some(27205));
        assert_eq!(mock3.requests().len(), 2);
    }

    #[tokio::test]
    async fn find_pick_rules_and_non_positive_ids() {
        // Other types: movie results preferred, tv as fallback.
        let (client, _) = client_with(vec![(
            &find_url("tt9"),
            serde_json::json!({"tv_results": [{"id": 42}]}),
        )]);
        assert_eq!(client.imdb_to_tmdb("tt9", "person").await, Some(42));

        let (client2, _) = client_with(vec![(
            &find_url("tt9"),
            serde_json::json!({"movie_results": [{"id": 7}], "tv_results": [{"id": 42}]}),
        )]);
        assert_eq!(client2.imdb_to_tmdb("tt9", "person").await, Some(7));

        // Ids must be > 0, and misses are not cached (Kotlin).
        let (client3, mock3) = client_with(vec![(
            &find_url("tt9"),
            serde_json::json!({"movie_results": [{"id": 0}]}),
        )]);
        assert_eq!(client3.imdb_to_tmdb("tt9", "movie").await, None);
        assert_eq!(client3.imdb_to_tmdb("tt9", "movie").await, None);
        assert_eq!(mock3.requests().len(), 2);
    }

    #[tokio::test]
    async fn tmdb_to_imdb_endpoint_rules_and_blank_ids() {
        // Unknown types use the movie endpoint (Kotlin else-branch).
        let (client, mock) = client_with(vec![(
            &build_tmdb_url("movie/5/external_ids", KEY, &[]),
            serde_json::json!({"imdb_id": "tt5"}),
        )]);
        assert_eq!(
            client.tmdb_to_imdb(5, "documentary").await.as_deref(),
            Some("tt5")
        );
        assert_eq!(mock.requests().len(), 1);

        let (client2, _) = client_with(vec![(
            &build_tmdb_url("tv/6/external_ids", KEY, &[]),
            serde_json::json!({"imdb_id": "  "}),
        )]);
        assert_eq!(client2.tmdb_to_imdb(6, "tv").await, None);
    }
}
