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

/// `normalizeMediaType` port.
pub fn normalize_media_type(media_type: &str) -> String {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "movie" | "film" => "movie".to_string(),
        "tv" | "series" | "show" | "tvshow" => "tv".to_string(),
        other => other.to_string(),
    }
}

/// `buildTmdbUrl` port (api_key first, blank query values skipped).
pub fn build_tmdb_url(endpoint: &str, api_key: &str, query: &[(String, String)]) -> String {
    let mut params: Vec<(String, String)> = vec![("api_key".to_string(), api_key.to_string())];
    for (k, v) in query {
        if !v.trim().is_empty() {
            params.push((k.clone(), v.clone()));
        }
    }
    let qs = params
        .iter()
        .map(|(k, v)| format!("{}={}", percent(k), percent(v)))
        .collect::<Vec<_>>()
        .join("&");
    format!("https://api.themoviedb.org/3/{}?{}", endpoint.trim_start_matches('/'), qs)
}

fn percent(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for b in value.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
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
pub struct TmdbClient {
    api_key: String,
    client: reqwest::Client,
}

impl TmdbClient {
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .unwrap_or_default(),
        }
    }

    pub fn with_client(api_key: String, client: reqwest::Client) -> Self {
        Self { api_key, client }
    }

    pub fn is_configured(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    async fn fetch_json<T: serde::de::DeserializeOwned>(&self, endpoint: &str, query: &[(String, String)]) -> Option<T> {
        if !self.is_configured() {
            return None;
        }
        let url = build_tmdb_url(endpoint, &self.api_key, query);
        let resp = self.client.get(&url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json::<T>().await.ok()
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
