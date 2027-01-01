//! TMDB metadata service.
//! Ports `features/tmdb/TmdbService.kt`, `TmdbMetadataService.kt`,
//! `TmdbImages.kt`, `TmdbAgeRatings.kt`.
//!
//! Replacement note: Kotlin uses Ktor; Rust uses reqwest. Wire format
//! (api_key query param, find/external_ids endpoints) is unchanged.

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use ruvio_models::*;
use ruvio_net::{HttpClient, RequestOptions, ReqwestHttpClient};

pub mod images;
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

#[derive(Clone)]
pub struct TmdbClient<H = ReqwestHttpClient> {
    api_key: String,
    http: H,
}

impl TmdbClient<ReqwestHttpClient> {
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            http: ReqwestHttpClient::new(),
        }
    }

}

impl<H: HttpClient> TmdbClient<H> {
    /// Wrap an already-configured trait client. (`with_client` for a
    /// raw reqwest::Client was removed in Phase 4 step 1.)
    pub fn with_http(api_key: String, http: H) -> Self {
        Self { api_key, http }
    }

    pub fn is_configured(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    async fn fetch_json<T: serde::de::DeserializeOwned>(&self, endpoint: &str, query: &[(String, String)]) -> Option<T> {
        if !self.is_configured() {
            return None;
        }
        let url = build_tmdb_url(endpoint, &self.api_key, query);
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

    /// `ensureTmdbId(videoId, mediaType, fallbackImdb)`: resolve `tmdb:{id}`
    /// from a `tmdb:` id, an IMDb id (via find), or a fallback IMDb id.
    pub async fn ensure_tmdb_id(&self, video_id: &str, media_type: &str, fallback_imdb_id: Option<&str>) -> Option<String> {
        let trimmed = video_id.trim();
        if let Some(rest) = trimmed.strip_prefix("tmdb:") {
            return Some(format!("tmdb:{}", rest.trim()));
        }
        let imdb = if trimmed.starts_with("tt") {
            Some(trimmed.to_string())
        } else {
            fallback_imdb_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        };
        let imdb = imdb?;
        self.imdb_to_tmdb(&imdb, media_type).await.map(|id| format!("tmdb:{id}"))
    }

    pub async fn imdb_to_tmdb(&self, imdb_id: &str, media_type: &str) -> Option<i64> {
        let kind = normalize_media_type(media_type);
        let find: TmdbFindResponse = self
            .fetch_json(
                &format!("find/{imdb_id}"),
                &[("external_source".to_string(), "imdb_id".to_string())],
            )
            .await?;
        match kind.as_str() {
            "tv" => find.tv_results.first().map(|r| r.id),
            _ => find.movie_results.first().map(|r| r.id),
        }
    }

    pub async fn tmdb_to_imdb(&self, tmdb_id: i64, media_type: &str) -> Option<String> {
        let kind = normalize_media_type(media_type);
        let ext: TmdbExternalIdsResponse =
            self.fetch_json(&format!("{kind}/{tmdb_id}/external_ids"), &[]).await?;
        ext.imdb_id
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
        let Some(tmdb_id) = tmdb_id_str.strip_prefix("tmdb:").and_then(|v| v.parse::<i64>().ok()) else {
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
        assert!(!client.is_configured());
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
