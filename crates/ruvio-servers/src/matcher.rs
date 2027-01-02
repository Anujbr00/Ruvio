//! Server ↔ catalogue matching.
//! Ports `features/servers/ServerMatcher.kt`: a server item matches a meta
//! when external ids agree (IMDb/TMDB/TVDb), falling back to title+year.

use ruvio_models::*;

use super::ServerItem;

#[derive(Debug, Clone, PartialEq)]
pub struct MatchCandidate {
    pub item: ServerItem,
    pub score: i64,
}

/// External-id agreement score. Exact IMDb match is decisive (1000);
/// TMDB/TVDb slightly less; title/year only contribute small tie-breaks.
pub fn match_score(candidate_ids: &TrackingExternalIds, target: &MatchTarget) -> i64 {
    let mut score: i64 = 0;
    if let (Some(a), Some(b)) = (&candidate_ids.imdb_id, &target.imdb_id) {
        if a.eq_ignore_ascii_case(b.trim()) {
            score += 1000;
        }
    }
    if let (Some(a), Some(b)) = (candidate_ids.tmdb_id, target.tmdb_id) {
        if a == b {
            score += 800;
        }
    }
    if let (Some(a), Some(b)) = (candidate_ids.tvdb_id, target.tvdb_id) {
        if a == b {
            score += 600;
        }
    }
    if let (Some(a), Some(b)) = (candidate_ids.trakt_id, target.trakt_id) {
        if a == b {
            score += 500;
        }
    }
    score
}

/// Ids of the meta being matched (from MetaDetails.links / imdbId / tmdb id).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MatchTarget {
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub trakt_id: Option<i64>,
    pub title: String,
    pub year: Option<i64>,
    pub media_type: String,
}

impl MatchTarget {
    pub fn from_details(details: &MetaDetails) -> Self {
        let mut target = Self {
            imdb_id: details.imdb_id_resolved(),
            tmdb_id: details.id.strip_prefix("tmdb:").and_then(|v| v.parse::<i64>().ok()),
            tvdb_id: None,
            trakt_id: None,
            title: details.name.clone(),
            year: details
                .release_info
                .as_deref()
                .and_then(|r| r.get(..4))
                .and_then(|y| y.parse::<i64>().ok()),
            media_type: details.media_type.clone(),
        };
        for link in &details.links {
            match link.category.as_str() {
                "imdb" => {
                    if target.imdb_id.is_none() {
                        target.imdb_id = link
                            .url
                            .as_deref()
                            .and_then(|u| u.rsplit('/').next())
                            .map(|s| s.to_string());
                    }
                }
                "tmdb" => {
                    if target.tmdb_id.is_none() {
                        target.tmdb_id = link.url.as_deref().and_then(|u| u.rsplit('/').next()).and_then(|s| s.parse::<i64>().ok());
                    }
                }
                "tvdb" => {
                    target.tvdb_id = link.url.as_deref().and_then(|u| u.rsplit('/').next()).and_then(|s| s.parse::<i64>().ok());
                }
                "trakt" => {
                    target.trakt_id = link.url.as_deref().and_then(|u| u.rsplit('/').next()).and_then(|s| s.parse::<i64>().ok());
                }
                _ => {}
            }
        }
        target
    }
}

/// Extract target ids from a built-in id string (`tt…`, `tmdb:123`, …).
pub fn match_external_ids(id: &str, media_type: &str) -> MatchTarget {
    let mut target = MatchTarget { media_type: media_type.to_string(), ..Default::default() };
    let trimmed = id.trim();
    if trimmed.starts_with("tt") {
        target.imdb_id = Some(trimmed.to_string());
    } else if let Some(rest) = trimmed.strip_prefix("tmdb:") {
        target.tmdb_id = rest.parse::<i64>().ok();
    } else if let Some(rest) = trimmed.strip_prefix("trakt:") {
        target.trakt_id = rest.parse::<i64>().ok();
    } else if let Some(rest) = trimmed.strip_prefix("tvdb:") {
        target.tvdb_id = rest.parse::<i64>().ok();
    }
    target
}

fn normalize_title(title: &str) -> String {
    title
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Rank server items for a target; only id matches (score ≥ 500) or exact
/// title+year+type matches (tie-break score) are returned.
pub fn rank_matches(items: &[ServerItem], target: &MatchTarget) -> Vec<MatchCandidate> {
    let mut out: Vec<MatchCandidate> = Vec::new();
    let wanted_title = normalize_title(&target.title);
    for item in items {
        let mut score = match_score(&item.external_ids, target);
        if score == 0 && !wanted_title.is_empty() && normalize_title(&item.name) == wanted_title {
            let type_ok = item.media_type.eq_ignore_ascii_case(&target.media_type)
                || (target.media_type == "series" && item.media_type == "series");
            let year_ok = match (item.year, target.year) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
            if type_ok && year_ok {
                score = 1;
            }
        }
        if score > 0 {
            out.push(MatchCandidate { item: item.clone(), score });
        }
    }
    out.sort_by(|a, b| b.score.cmp(&a.score));
    out
}

pub fn best_match(items: &[ServerItem], target: &MatchTarget) -> Option<ServerItem> {
    rank_matches(items, target).into_iter().next().map(|c| c.item)
}

pub fn server_item_to_preview(item: &ServerItem) -> MetaPreview {
    MetaPreview {
        id: item.item_id.clone(),
        media_type: item.media_type.clone(),
        name: item.name.clone(),
        poster: item.poster.clone(),
        poster_shape: None,
        background: item.background.clone(),
        logo: None,
        description: item.overview.clone(),
        release_info: item.year.map(|y| y.to_string()),
        genres: Vec::new(),
        imdb_rating: None,
        links: Vec::new(),
        trailers: Vec::new(),
        ..Default::default()
    }
}
