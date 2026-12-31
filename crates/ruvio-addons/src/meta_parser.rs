//! Meta (details/preview) parsing from addon JSON.
//! Port of `features/details/MetaDetailsParser.kt` + `HomeCatalogParser.kt`:
//! lenient about Stremio variants (string-or-array fields, `id` aliases).

use serde_json::{Map, Value};
use std::collections::BTreeMap;

use ruvio_models::*;

fn s(o: &Map<String, Value>, name: &str) -> Option<String> {
    o.get(name).and_then(|v| v.as_str()).map(|v| v.to_string())
}

fn string_or_list(o: &Map<String, Value>, name: &str) -> Vec<String> {
    match o.get(name) {
        Some(Value::String(v)) => vec![v.clone()].into_iter().filter(|v| !v.trim().is_empty()).collect(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|e| match e {
                Value::String(v) => Some(v.clone()),
                Value::Object(person) => person.get("name").and_then(|v| v.as_str()).map(|v| v.to_string()),
                _ => None,
            })
            .filter(|v| !v.trim().is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn links_of(o: &Map<String, Value>) -> Vec<MetaLink> {
    let Some(arr) = o.get("links").and_then(|v| v.as_array()) else { return Vec::new() };
    arr.iter()
        .filter_map(|e| e.as_object())
        .map(|l| MetaLink {
            name: s(l, "name").unwrap_or_default(),
            category: s(l, "category").unwrap_or_default(),
            url: s(l, "url"),
            external_id: s(l, "id").or_else(|| s(l, "externalId")),
        })
        .collect()
}

fn trailers_of(o: &Map<String, Value>) -> Vec<MetaTrailer> {
    let Some(arr) = o.get("trailers").and_then(|v| v.as_array()) else { return Vec::new() };
    arr.iter()
        .filter_map(|e| e.as_object())
        .map(|t| MetaTrailer {
            id: s(t, "id").unwrap_or_default(),
            key: s(t, "key").unwrap_or_default(),
            name: s(t, "name"),
            site: s(t, "site"),
            size: t.get("size").and_then(|v| v.as_u64()).map(|v| v as u32),
            yt_id: s(t, "ytId").or_else(|| s(t, "youtubeId")),
            url: s(t, "url"),
        })
        .collect()
}

fn people_of(o: &Map<String, Value>, name: &str) -> Vec<MetaPerson> {
    let Some(arr) = o.get(name).and_then(|v| v.as_array()) else { return Vec::new() };
    arr.iter()
        .filter_map(|e| e.as_object())
        .map(|p| MetaPerson {
            name: s(p, "name").unwrap_or_default(),
            character: s(p, "character"),
            id: s(p, "id"),
            image: s(p, "image").or_else(|| s(p, "poster")),
        })
        .collect()
}

fn companies_of(o: &Map<String, Value>, name: &str) -> Vec<MetaCompany> {
    let Some(arr) = o.get(name).and_then(|v| v.as_array()) else { return Vec::new() };
    arr.iter()
        .filter_map(|e| e.as_object())
        .map(|c| MetaCompany {
            id: s(c, "id").unwrap_or_default(),
            name: s(c, "name").unwrap_or_default(),
            logo: s(c, "logo"),
        })
        .collect()
}

pub fn parse_meta_preview(o: &Map<String, Value>) -> MetaPreview {
    MetaPreview {
        id: s(o, "id").unwrap_or_default(),
        media_type: s(o, "type").unwrap_or_default(),
        name: s(o, "name").unwrap_or_default(),
        poster: s(o, "poster"),
        poster_shape: match s(o, "posterShape").as_deref() {
            Some(_) => Some(PosterShape::Poster),
            None => match o.get("behaviorHints").and_then(|v| v.as_object()).and_then(|h| h.get("posterShape")).and_then(|v| v.as_str()) {
                Some("square") => Some(PosterShape::Square),
                Some("landscape") => Some(PosterShape::Landscape),
                _ => None,
            },
        },
        background: s(o, "background"),
        logo: s(o, "logo"),
        description: s(o, "description"),
        release_info: s(o, "releaseInfo"),
        genres: string_or_list(o, "genres"),
        imdb_rating: s(o, "imdbRating"),
        links: links_of(o),
        trailers: trailers_of(o),
    }
}

pub fn parse_meta_details(o: &Value) -> anyhow::Result<MetaDetails> {
    let Some(o) = o.as_object() else {
        anyhow::bail!("meta is not a JSON object");
    };
    let videos = o
        .get("videos")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.as_object())
                .map(|v| MetaVideo {
                    id: s(v, "id").unwrap_or_default(),
                    title: s(v, "title").or_else(|| s(v, "name")),
                    released: s(v, "released").or_else(|| s(v, "releaseDate")),
                    overview: s(v, "overview").or_else(|| s(v, "description")),
                    thumbnail: s(v, "thumbnail").or_else(|| s(v, "image")),
                    season: v.get("season").and_then(|x| x.as_i64()),
                    episode: v.get("episode").and_then(|x| x.as_i64()),
                    imdb_rating: s(v, "imdbRating"),
                    trailers: trailers_of(v),
                    links: links_of(v),
                })
                .collect()
        })
        .unwrap_or_default();

    let season_posters = o
        .get("seasonPosters")
        .and_then(|v| v.as_object())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.parse::<i64>().ok()?, v.as_str()?.to_string())))
                .collect::<BTreeMap<i64, String>>()
        })
        .unwrap_or_default();

    let external_ratings = o
        .get("externalRatings")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.as_object())
                .map(|r| MetaExternalRating {
                    source: s(r, "source").unwrap_or_default(),
                    value: r.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    is_certified: r.get("isCertified").and_then(|v| v.as_bool()).unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();

    let preview = parse_meta_preview(o);
    Ok(MetaDetails {
        id: preview.id,
        media_type: preview.media_type,
        name: preview.name,
        imdb_id: s(o, "imdbId").or_else(|| {
            links_of(o)
                .iter()
                .find(|l| l.category == "imdb")
                .and_then(|l| l.url.clone())
                .and_then(|url| url.rsplit('/').next().map(|v| v.to_string()))
        }),
        poster: preview.poster,
        background: preview.background,
        logo: preview.logo,
        description: preview.description,
        release_info: preview.release_info,
        last_air_date: s(o, "lastAirDate").or_else(|| s(o, "last_air_date")),
        status: s(o, "status"),
        imdb_rating: preview.imdb_rating,
        age_rating: s(o, "ageRating").or_else(|| s(o, "contentRating")),
        runtime: s(o, "runtime"),
        external_ratings,
        genres: preview.genres,
        director: string_or_list(o, "director"),
        writer: string_or_list(o, "writer"),
        cast: people_of(o, "cast"),
        production_companies: companies_of(o, "productionCompanies"),
        networks: companies_of(o, "networks"),
        country: string_or_list(o, "country").into_iter().next().or_else(|| s(o, "country")),
        awards: s(o, "awards"),
        language: s(o, "language"),
        website: s(o, "website"),
        has_scheduled_videos: o.get("hasScheduledVideos").and_then(|v| v.as_bool()).unwrap_or(false),
        default_video_id: s(o, "defaultVideoId"),
        more_like_this: Vec::new(),
        more_like_this_source: None,
        collection_name: None,
        collection_items: Vec::new(),
        trailers: preview.trailers,
        links: preview.links,
        season_posters,
        videos,
    })
}
