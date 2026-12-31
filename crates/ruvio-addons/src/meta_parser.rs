//! Meta (details/preview) parsing from addon JSON.
//! Ports `features/details/MetaDetailsParser.kt` and
//! `features/home/HomeCatalogParser.kt` faithfully: `jsonPrimitive`
//! content coercion (numbers/booleans by lexeme), non-primitive field
//! values error with Kotlin's `Element class ... is not a
//! JsonPrimitive` message, `app_extras`-merged cast/credits, trailer
//! legacy+streams merging, keyed/array season posters, and the
//! catalog preview rules (required id/type/name, stable-key dedupe).

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

use ruvio_models::*;

/// `Res.string.generic_trailer` (values/strings.xml); the probe harness
/// shims the same value so golden output matches byte-for-byte.
const GENERIC_TRAILER: &str = "Trailer";
/// `Res.string.source_embedded` (values/strings.xml).
const SOURCE_EMBEDDED: &str = "Embedded";
/// Kotlin `SPECIALS_SEASON_NUMBER` (SeriesSeasonSupport.kt).
const SPECIALS_SEASON_NUMBER: i64 = 0;

fn element_class(v: &Value) -> &'static str {
    match v {
        Value::Object(_) => "kotlinx.serialization.json.JsonObject",
        Value::Array(_) => "kotlinx.serialization.json.JsonArray",
        Value::Null => "kotlinx.serialization.json.JsonNull",
        _ => "kotlinx.serialization.json.JsonLiteral",
    }
}

fn not_primitive_err(v: &Value) -> anyhow::Error {
    anyhow!("Element class {} is not a JsonPrimitive", element_class(v))
}

fn not_object_err(v: &Value) -> anyhow::Error {
    anyhow!("Element class {} is not a JsonObject", element_class(v))
}

/// Kotlin `contentOrNull`: strings verbatim, numbers/booleans by
/// lexeme, null -> None.
fn primitive_content(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Kotlin `JsonObject.string`: `this[name]?.jsonPrimitive?.contentOrNull`
/// — a present non-primitive throws in Kotlin, so it errors here too.
fn s(o: &Map<String, Value>, name: &str) -> Result<Option<String>> {
    match o.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match primitive_content(v) {
            Some(c) => Ok(Some(c)),
            None => Err(not_primitive_err(v)),
        },
    }
}

fn required_string(o: &Map<String, Value>, name: &str) -> Result<String> {
    s(o, name)?.ok_or_else(|| anyhow!("Missing required field '{name}'"))
}

/// Kotlin `JsonObject.int`: `jsonPrimitive.intOrNull` — primitive
/// content parsed as Int with no trim (" 3" -> None, "3.0" -> None).
fn int_field(o: &Map<String, Value>, name: &str) -> Result<Option<i64>> {
    match o.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let c = primitive_content(v).ok_or_else(|| not_primitive_err(v))?;
            Ok(c.parse::<i32>().ok().map(i64::from))
        }
    }
}

/// Kotlin `JsonObject.long`: `jsonPrimitive.longOrNull`.
fn long_field(o: &Map<String, Value>, name: &str) -> Result<Option<i64>> {
    match o.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let c = primitive_content(v).ok_or_else(|| not_primitive_err(v))?;
            Ok(c.parse::<i64>().ok())
        }
    }
}

/// Kotlin `JsonObject.boolean`: `jsonPrimitive.booleanOrNull` — only
/// JSON boolean literals count; other primitives are None.
fn bool_field(o: &Map<String, Value>, name: &str) -> Result<Option<bool>> {
    match o.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(v) => {
            if primitive_content(v).is_some() {
                Ok(None)
            } else {
                Err(not_primitive_err(v))
            }
        }
    }
}

/// Kotlin `JsonObject.array`: `this[name] as? JsonArray ?: empty`.
fn array<'a>(o: &'a Map<String, Value>, name: &str) -> &'a [Value] {
    o.get(name).and_then(|v| v.as_array()).map(|a| a.as_slice()).unwrap_or(&[])
}

/// Kotlin stringList: `jsonPrimitive.contentOrNull` per element, kept
/// when non-blank (untrimmed); non-primitive elements throw.
fn string_list(o: &Map<String, Value>, name: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for e in array(o, name) {
        match primitive_content(e) {
            Some(c) => {
                if !c.trim().is_empty() {
                    out.push(c);
                }
            }
            None => {
                if !e.is_null() {
                    return Err(not_primitive_err(e));
                }
            }
        }
    }
    Ok(out)
}

/// Kotlin `stringListOrCsv`: arrays behave like stringList; a lone
/// primitive is split on commas (trimmed, blanks dropped); objects
/// and null yield empty.
fn string_list_or_csv(o: &Map<String, Value>, name: &str) -> Result<Vec<String>> {
    match o.get(name) {
        None | Some(Value::Object(_)) => Ok(Vec::new()),
        Some(Value::Array(_)) => string_list(o, name),
        Some(v) => Ok(match primitive_content(v) {
            Some(c) => c
                .split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect(),
            None => Vec::new(),
        }),
    }
}

fn nonblank_trimmed(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Kotlin `firstNotNullOfOrNull { field -> string(field)?.trim()?.takeIf(isNotBlank) }`.
fn first_nonblank_trimmed(o: &Map<String, Value>, names: &[&str]) -> Result<Option<String>> {
    for name in names {
        if let Some(v) = nonblank_trimmed(s(o, name)?) {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

fn is_http_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn links_of(o: &Map<String, Value>) -> Result<Vec<MetaLink>> {
    let mut out = Vec::new();
    for element in array(o, "links") {
        let Some(link) = element.as_object() else { continue };
        let (Some(name), Some(category), Some(url)) =
            (s(link, "name")?, s(link, "category")?, s(link, "url")?)
        else {
            continue;
        };
        out.push(MetaLink { name, category, url: Some(url), external_id: None });
    }
    Ok(out)
}

fn person(name: String, role: Option<String>, photo: Option<String>, tmdb_id: Option<i64>) -> MetaPerson {
    MetaPerson {
        character: role.clone(),
        image: photo.clone(),
        id: tmdb_id.map(|n| n.to_string()),
        name,
        role,
        photo,
        tmdb_id,
    }
}

/// Kotlin `JsonObject?.people(name)` over `app_extras`.
fn people_of(extras: Option<&Map<String, Value>>, name: &str) -> Result<Vec<MetaPerson>> {
    let Some(extras) = extras else { return Ok(Vec::new()) };
    match extras.get(name) {
        Some(Value::Array(arr)) => {
            let mut out = Vec::new();
            for element in arr {
                match element {
                    Value::Object(p) => {
                        let Some(pname) = nonblank_trimmed(s(p, "name")?) else { continue };
                        let tmdb_id = p
                            .get("tmdbId")
                            .and_then(primitive_content)
                            .and_then(|c| c.parse::<i32>().ok())
                            .filter(|n| *n > 0)
                            .map(i64::from);
                        out.push(person(
                            pname,
                            nonblank_trimmed(s(p, "character")?),
                            nonblank_trimmed(s(p, "photo")?),
                            tmdb_id,
                        ));
                    }
                    Value::String(_) | Value::Number(_) | Value::Bool(_) => {
                        if let Some(name) = nonblank_trimmed(primitive_content(element)) {
                            out.push(person(name, None, None, None));
                        }
                    }
                    _ => {}
                }
            }
            Ok(out)
        }
        Some(v) => Ok(match primitive_content(v) {
            Some(c) => c
                .split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .map(|name| person(name, None, None, None))
                .collect(),
            None => Vec::new(),
        }),
        None => Ok(Vec::new()),
    }
}

/// Kotlin `mergePeople`: dedupe by trimmed lowercase name, first
/// occurrence wins per field, insertion order preserved.
fn merge_people(groups: Vec<Vec<MetaPerson>>) -> Vec<MetaPerson> {
    let mut merged: Vec<(String, MetaPerson)> = Vec::new();
    for group in groups {
        for person in group {
            let key = person.name.trim().to_lowercase();
            if key.is_empty() {
                continue;
            }
            if let Some((_, existing)) = merged.iter_mut().find(|(k, _)| *k == key) {
                if existing.role.is_none() {
                    existing.role = person.role.clone();
                    existing.character = person.character.clone();
                }
                if existing.photo.is_none() {
                    existing.photo = person.photo.clone();
                    existing.image = person.image.clone();
                }
                if existing.tmdb_id.is_none() {
                    existing.tmdb_id = person.tmdb_id;
                    existing.id = person.id.clone();
                }
            } else {
                let trimmed = person.name.trim().to_string();
                merged.push((key, MetaPerson { name: trimmed, ..person }));
            }
        }
    }
    merged.into_iter().map(|(_, p)| p).collect()
}

fn app_extras(o: &Map<String, Value>) -> Option<&Map<String, Value>> {
    o.get("app_extras").and_then(|v| v.as_object())
}

/// Kotlin `directors`/`writers`: top-level CSV/list + `app_extras`
/// people + link-derived names, trimmed, de-duplicated (case-sensitive).
fn credit_names(
    o: &Map<String, Value>,
    links: &[MetaLink],
    top_key: &str,
    extra_key: &str,
    categories: &[&str],
) -> Result<Vec<String>> {
    let mut out = string_list_or_csv(o, top_key)?;
    out.extend(people_of(app_extras(o), extra_key)?.into_iter().map(|p| p.name));
    out.extend(
        links
            .iter()
            .filter(|l| categories.iter().any(|c| l.category.eq_ignore_ascii_case(c)))
            .map(|l| l.name.clone()),
    );
    let mut seen: Vec<String> = Vec::new();
    let mut result = Vec::new();
    for name in out {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() || seen.contains(&trimmed) {
            continue;
        }
        seen.push(trimmed.clone());
        result.push(trimmed);
    }
    Ok(result)
}

fn cast_of(o: &Map<String, Value>, links: &[MetaLink]) -> Result<Vec<MetaPerson>> {
    let app_cast = people_of(app_extras(o), "cast")?;
    let top_level = string_list_or_csv(o, "cast")?
        .into_iter()
        .map(|name| person(name, None, None, None))
        .collect();
    let linked = links
        .iter()
        .filter(|l| ["cast", "actor", "actors"].iter().any(|c| l.category.eq_ignore_ascii_case(c)))
        .map(|l| person(l.name.clone(), None, None, None))
        .collect();
    Ok(merge_people(vec![app_cast, top_level, linked]))
}

/// Kotlin `ageRating()`: first non-blank trimmed of ageRating,
/// app_extras.certificationLocal, app_extras.certification.
fn age_rating_of(o: &Map<String, Value>) -> Result<Option<String>> {
    if let Some(v) = nonblank_trimmed(s(o, "ageRating")?) {
        return Ok(Some(v));
    }
    if let Some(extras) = app_extras(o) {
        if let Some(v) = nonblank_trimmed(s(extras, "certificationLocal")?) {
            return Ok(Some(v));
        }
        if let Some(v) = nonblank_trimmed(s(extras, "certification")?) {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

// ---------- Trailers (legacy + trailerStreams merge) ----------

fn direct_url_trailer(t: &Map<String, Value>) -> Result<Option<MetaTrailer>> {
    let Some(url) = nonblank_trimmed(s(t, "url")?).filter(|u| is_http_url(u)) else {
        return Ok(None);
    };
    let name = first_nonblank_trimmed(t, &["title", "name", "description"])?;
    let description = nonblank_trimmed(s(t, "description")?)
        .filter(|d| name.as_ref() != Some(d));
    Ok(Some(MetaTrailer {
        id: url.clone(),
        key: url.clone(),
        name: Some(name.unwrap_or_else(|| GENERIC_TRAILER.to_string())),
        site: Some("Direct".to_string()),
        trailer_type: Some(
            s(t, "type")?
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "Trailer".to_string()),
        ),
        url: Some(url),
        thumbnail: nonblank_trimmed(s(t, "thumbnail")?),
        description,
        ..Default::default()
    }))
}

fn trailers_of(o: &Map<String, Value>) -> Result<Vec<MetaTrailer>> {
    // YouTube-keyed name/description lookups from trailerStreams
    // (first occurrence wins, Kotlin distinctBy).
    let mut names: Vec<(String, String)> = Vec::new();
    let mut descriptions: Vec<(String, String)> = Vec::new();
    for element in array(o, "trailerStreams") {
        let Some(st) = element.as_object() else { continue };
        let Some(yt_id) = nonblank_trimmed(s(st, "ytId")?) else { continue };
        if let Some(name) = first_nonblank_trimmed(st, &["title", "name", "description"])? {
            if !names.iter().any(|(k, _)| *k == yt_id) {
                names.push((yt_id.clone(), name));
            }
        }
        if let Some(desc) = nonblank_trimmed(s(st, "description")?) {
            if !descriptions.iter().any(|(k, _)| *k == yt_id) {
                descriptions.push((yt_id.clone(), desc));
            }
        }
    }
    let by_key = |pairs: &Vec<(String, String)>, key: &str| {
        pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    };

    let mut legacy: Vec<MetaTrailer> = Vec::new();
    for element in array(o, "trailers") {
        let Some(t) = element.as_object() else { continue };
        let mut key: Option<String> = None;
        for field in ["key", "source", "ytId", "ytid"] {
            if let Some(v) = s(t, field)? {
                key = Some(v);
                break;
            }
        }
        let Some(key) = key else {
            if let Some(direct) = direct_url_trailer(t)? {
                legacy.push(direct);
            }
            continue;
        };
        let normalized = key.trim().to_string();
        if normalized.is_empty() {
            continue;
        }
        let name = match s(t, "name")? {
            Some(n) if !n.trim().is_empty() => Some(n),
            _ => by_key(&names, &normalized),
        };
        let name = name.unwrap_or_else(|| GENERIC_TRAILER.to_string());
        let description = match nonblank_trimmed(s(t, "description")?) {
            Some(d) => Some(d),
            None => by_key(&descriptions, &normalized),
        }
        .filter(|d| *d != name);
        legacy.push(MetaTrailer {
            id: s(t, "id")?.filter(|v| !v.trim().is_empty()).unwrap_or_else(|| normalized.clone()),
            key: normalized.clone(),
            name: Some(name),
            site: Some(
                s(t, "site")?
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| "YouTube".to_string()),
            ),
            size: int_field(t, "size")?,
            trailer_type: Some(
                s(t, "type")?
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| GENERIC_TRAILER.to_string()),
            ),
            official: bool_field(t, "official")? == Some(true),
            published_at: match s(t, "published_at")? {
                Some(v) => Some(v),
                None => s(t, "publishedAt")?,
            },
            season_number: match int_field(t, "seasonNumber")? {
                Some(v) => Some(v),
                None => int_field(t, "season_number")?,
            },
            display_name: s(t, "displayName")?.filter(|v| !v.trim().is_empty()),
            description,
            ..Default::default()
        });
    }

    let mut seen_yt: Vec<String> = legacy
        .iter()
        .filter(|t| t.url.is_none())
        .map(|t| t.key.clone())
        .collect();
    let mut seen_urls: Vec<String> = legacy.iter().filter_map(|t| t.url.clone()).collect();
    let mut from_streams: Vec<MetaTrailer> = Vec::new();
    for element in array(o, "trailerStreams") {
        let Some(st) = element.as_object() else { continue };
        let name = first_nonblank_trimmed(st, &["title", "name", "description"])?;
        let thumbnail = nonblank_trimmed(s(st, "thumbnail")?);
        let description = nonblank_trimmed(s(st, "description")?)
            .filter(|d| name.as_ref() != Some(d));
        if let Some(yt_id) = nonblank_trimmed(s(st, "ytId")?) {
            if seen_yt.contains(&yt_id) {
                continue;
            }
            seen_yt.push(yt_id.clone());
            from_streams.push(MetaTrailer {
                id: yt_id.clone(),
                key: yt_id,
                name: Some(name.unwrap_or_else(|| GENERIC_TRAILER.to_string())),
                site: Some("YouTube".to_string()),
                trailer_type: Some(GENERIC_TRAILER.to_string()),
                thumbnail,
                description,
                ..Default::default()
            });
            continue;
        }
        let Some(url) = nonblank_trimmed(s(st, "url")?).filter(|u| is_http_url(u)) else {
            continue;
        };
        if seen_urls.contains(&url) {
            continue;
        }
        seen_urls.push(url.clone());
        from_streams.push(MetaTrailer {
            id: url.clone(),
            key: url.clone(),
            name: Some(name.unwrap_or_else(|| GENERIC_TRAILER.to_string())),
            site: Some("Direct".to_string()),
            trailer_type: Some(GENERIC_TRAILER.to_string()),
            url: Some(url),
            thumbnail,
            description,
            ..Default::default()
        });
    }

    let mut all = legacy;
    all.extend(from_streams);
    all.sort_by(|a, b| b.url.is_some().cmp(&a.url.is_some()));
    Ok(all)
}

// ---------- Videos + embedded streams ----------

fn kotlin_string_map(o: &Map<String, Value>) -> BTreeMap<String, String> {
    // Kotlin: (value as? JsonPrimitive)?.contentOrNull non-blank kept
    // (safe cast — non-primitive values are dropped, not thrown).
    let mut out = BTreeMap::new();
    for (k, v) in o {
        if let Some(c) = primitive_content(v) {
            if !c.trim().is_empty() {
                out.insert(k.clone(), c);
            }
        }
    }
    out
}

fn embedded_streams(v: &Map<String, Value>) -> Result<Vec<StreamItem>> {
    let mut out = Vec::new();
    for element in array(v, "streams") {
        let Some(obj) = element.as_object() else { continue };
        let url = s(obj, "url")?;
        let info_hash = s(obj, "infoHash")?;
        let external_url = s(obj, "externalUrl")?;
        if url.is_none() && info_hash.is_none() && external_url.is_none() {
            continue;
        }
        let hints_obj = obj.get("behaviorHints").and_then(|x| x.as_object());
        let proxy_headers = hints_obj.and_then(|h| {
            let proxy = h.get("proxyHeaders").and_then(|x| x.as_object())?;
            let request = proxy
                .get("request")
                .and_then(|x| x.as_object())
                .map(kotlin_string_map)
                .filter(|m| !m.is_empty());
            let response = proxy
                .get("response")
                .and_then(|x| x.as_object())
                .map(kotlin_string_map)
                .filter(|m| !m.is_empty());
            (request.is_some() || response.is_some())
                .then_some(StreamProxyHeaders { request, response })
        });
        let stream_data = obj.get("streamData").and_then(|x| x.as_object());
        let mut addon_name: Option<String> = None;
        if let Some(sd) = stream_data {
            // Kotlin `streamData?.string("addon")` throws on non-primitive.
            addon_name = s(sd, "addon")?;
        }
        let addon_name = match addon_name {
            Some(n) => n,
            None => s(obj, "name")?.unwrap_or_else(|| SOURCE_EMBEDDED.to_string()),
        };
        let hints = match hints_obj {
            Some(h) => StreamBehaviorHints {
                binge_group: s(h, "bingeGroup")?,
                not_web_ready: bool_field(h, "notWebReady")?.unwrap_or(false) || proxy_headers.is_some(),
                video_size: long_field(h, "videoSize")?,
                filename: s(h, "filename")?,
                proxy_headers,
                ..Default::default()
            },
            None => StreamBehaviorHints::default(),
        };
        let description = match s(obj, "description")? {
            Some(d) => Some(d),
            None => s(obj, "title")?,
        };
        out.push(StreamItem {
            name: s(obj, "name")?,
            description,
            url,
            info_hash,
            file_idx: int_field(obj, "fileIdx")?,
            external_url,
            addon_name,
            addon_id: "embedded".to_string(),
            stream_type: normalize_stream_type(s(obj, "type")?.as_deref()),
            behavior_hints: hints,
            ..Default::default()
        });
    }
    Ok(out)
}

/// Kotlin `wholeNumber`: a whole number sent as number or text.
fn whole_number(o: &Map<String, Value>, name: &str) -> Option<i64> {
    let value = o.get(name)?;
    let text = primitive_content(value)?.trim().to_string();
    if value.is_string() {
        text.parse::<i32>().ok().filter(|n| *n >= 0).map(i64::from)
    } else {
        text.parse::<f64>()
            .ok()
            .filter(|d| d % 1.0 == 0.0 && *d >= 0.0 && *d <= i32::MAX as f64)
            .map(|d| d as i64)
    }
}

fn video_imdb_id(v: &Map<String, Value>) -> Option<String> {
    // Kotlin: (video["imdb_id"] as? JsonPrimitive)?.takeIf { it.isString }
    //   ?.content?.trim()?.takeIf { Regex("tt\\d+").matches(it) }
    let text = v.get("imdb_id")?.as_str()?.trim();
    (text.len() > 2
        && text.starts_with("tt")
        && text[2..].bytes().all(|b| b.is_ascii_digit()))
    .then(|| text.to_string())
}

fn videos_of(o: &Map<String, Value>) -> Result<Vec<MetaVideo>> {
    let mut out = Vec::new();
    for element in array(o, "videos") {
        let Some(video) = element.as_object() else { continue };
        let Some(id) = s(video, "id")? else { continue };
        let title = match s(video, "title")? {
            Some(t) => Some(t),
            None => s(video, "name")?,
        };
        let Some(title) = title else { continue };
        let rating = s(video, "rating")?
            .map(|v| v.trim().to_string())
            .and_then(|t| t.parse::<f64>().ok())
            .filter(|d| *d > 0.0);
        out.push(MetaVideo {
            id,
            title: Some(title),
            released: s(video, "released")?,
            available: bool_field(video, "available")?.unwrap_or(true),
            overview: match s(video, "overview")? {
                Some(v) => Some(v),
                None => s(video, "description")?,
            },
            thumbnail: s(video, "thumbnail")?,
            season_poster: match s(video, "seasonPoster")? {
                Some(v) => Some(v),
                None => s(video, "season_poster_path")?,
            },
            season: int_field(video, "season")?,
            episode: int_field(video, "episode")?,
            runtime: parse_runtime_minutes(
                video.get("runtime").and_then(primitive_content).as_deref(),
            ),
            rating,
            streams: embedded_streams(video)?,
            imdb_id: video_imdb_id(video),
            imdb_season: whole_number(video, "imdbSeason"),
            imdb_episode: whole_number(video, "imdbEpisode"),
            ..Default::default()
        });
    }
    Ok(out)
}

// ---------- Season posters ----------

fn parse_keyed_posters(element: Option<&Value>) -> BTreeMap<i64, String> {
    let mut out = BTreeMap::new();
    if let Some(Value::Object(m)) = element {
        for (key, value) in m {
            if let Ok(season) = key.parse::<i32>() {
                if let Some(c) = primitive_content(value) {
                    let trimmed = c.trim();
                    if !trimmed.is_empty() {
                        out.insert(i64::from(season), trimmed.to_string());
                    }
                }
            }
        }
    }
    out
}

fn season_posters_of(o: &Map<String, Value>, videos: &[MetaVideo]) -> BTreeMap<i64, String> {
    let Some(extras) = app_extras(o) else { return BTreeMap::new() };
    let mut keyed = parse_keyed_posters(extras.get("seasonPosters"));
    if keyed.is_empty() {
        keyed = parse_keyed_posters(extras.get("seasonPosterByNumber"));
    }
    if !keyed.is_empty() {
        return keyed;
    }
    let Some(posters) = extras.get("seasonPosters").and_then(|v| v.as_array()) else {
        return BTreeMap::new();
    };
    let mut seasons: Vec<i64> = Vec::new();
    for video in videos {
        if let Some(season) = video.season.filter(|s| *s >= SPECIALS_SEASON_NUMBER) {
            if !seasons.contains(&season) {
                seasons.push(season);
            }
        }
    }
    seasons.sort();
    let positive: Vec<i64> = seasons.iter().filter(|s| **s > SPECIALS_SEASON_NUMBER).cloned().collect();
    let poster_seasons: Vec<i64> = if seasons.len() == posters.len() {
        seasons.clone()
    } else if positive.len() == posters.len() {
        positive.clone()
    } else if !positive.is_empty()
        && posters.len() == positive.len() + 1
        && matches!(posters.first(), Some(Value::Null))
    {
        let mut with_specials = vec![SPECIALS_SEASON_NUMBER];
        with_specials.extend(positive.clone());
        with_specials
    } else {
        (1..=posters.len() as i64).collect()
    };
    let mut out = BTreeMap::new();
    for (index, element) in posters.iter().enumerate() {
        if let Some(c) = primitive_content(element) {
            let trimmed = c.trim();
            if !trimmed.is_empty() {
                out.insert(poster_seasons[index], trimmed.to_string());
            }
        }
    }
    out
}

// ---------- Runtime minutes (RuntimeFormat.kt) ----------

fn colon_runtime_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*([0-9]+)\s*:\s*([0-9]{1,2})\s*$").unwrap())
}
fn hour_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)([0-9]+)\s*h(?:ours?)?").unwrap())
}
fn minute_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)([0-9]+)\s*m(?:in(?:ute)?s?)?").unwrap())
}
fn digits_only_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*([0-9]+)\s*$").unwrap())
}

/// Port of Kotlin `parseRuntimeMinutes`: `H:MM` colon form first, then
/// `1h 30m`-style tokens anywhere in the string, then bare digits.
pub fn parse_runtime_minutes(raw_runtime: Option<&str>) -> Option<i64> {
    let value = raw_runtime?.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(caps) = colon_runtime_re().captures(value) {
        let hours: i32 = caps[1].parse().ok()?;
        let minutes: i32 = caps[2].parse().ok()?;
        return Some(i64::from(hours.wrapping_mul(60).wrapping_add(minutes)));
    }
    let hours_token = hour_token_re()
        .captures(value)
        .and_then(|caps| caps[1].parse::<i32>().ok());
    let minutes_token = minute_token_re()
        .captures(value)
        .and_then(|caps| caps[1].parse::<i32>().ok());
    if hours_token.is_some() || minutes_token.is_some() {
        let hours = hours_token.unwrap_or(0).max(0);
        let minutes = minutes_token.unwrap_or(0).max(0);
        return Some(i64::from(hours.wrapping_mul(60).wrapping_add(minutes)));
    }
    if let Some(caps) = digits_only_re().captures(value) {
        return caps[1].parse::<i32>().ok().map(|n| i64::from(n.max(0)));
    }
    None
}

// ---------- Meta details parse ----------

fn looks_like_meta(o: &Map<String, Value>) -> Result<bool> {
    Ok(s(o, "id")?.is_some() && s(o, "type")?.is_some() && s(o, "name")?.is_some())
}

fn extract_meta<'a>(root: &'a Map<String, Value>) -> Result<Option<&'a Map<String, Value>>> {
    // Kotlin builds the candidate list eagerly (looksLike checks run
    // even when an earlier candidate matches), then takes the first.
    let data = root.get("data").and_then(|v| v.as_object());
    let from_root_meta = root.get("meta").and_then(|v| v.as_object());
    let from_data_meta = data.and_then(|d| d.get("meta").and_then(|v| v.as_object()));
    let data_candidate = match data {
        Some(d) if looks_like_meta(d)? => Some(d),
        _ => None,
    };
    let root_candidate = if looks_like_meta(root)? { Some(root) } else { None };
    Ok(from_root_meta.or(from_data_meta).or(data_candidate).or(root_candidate))
}

/// Parse a full meta response payload (the parser itself extracts the
/// meta object from `meta` / `data.meta` / `data` / root).
pub fn parse_meta_details(payload: &Value) -> Result<MetaDetails> {
    let Some(root) = payload.as_object() else {
        bail!("Expected top-level JSON object in response");
    };
    let Some(meta) = extract_meta(root)? else {
        bail!("Response did not contain a valid meta object");
    };
    let links = links_of(meta)?;
    let videos = videos_of(meta)?;
    let hints = meta.get("behaviorHints").and_then(|v| v.as_object());
    let background = match s(meta, "background")? {
        Some(b) => Some(b),
        None => s(meta, "landscapePoster")?.filter(|v| !v.trim().is_empty()),
    };
    Ok(MetaDetails {
        id: required_string(meta, "id")?,
        media_type: required_string(meta, "type")?,
        name: required_string(meta, "name")?,
        imdb_id: s(meta, "imdb_id")?,
        poster: s(meta, "poster")?,
        background,
        logo: s(meta, "logo")?,
        description: s(meta, "description")?,
        release_info: s(meta, "releaseInfo")?,
        last_air_date: s(meta, "lastAirDate")?,
        status: s(meta, "status")?,
        imdb_rating: s(meta, "imdbRating")?,
        age_rating: age_rating_of(meta)?,
        runtime: s(meta, "runtime")?,
        external_ratings: Vec::new(),
        genres: string_list(meta, "genres")?,
        director: credit_names(meta, &links, "director", "directors", &["director", "directors"])?,
        writer: credit_names(meta, &links, "writer", "writers", &["writer", "writers", "screenplay"])?,
        cast: cast_of(meta, &links)?,
        production_companies: Vec::new(),
        networks: Vec::new(),
        country: s(meta, "country")?,
        awards: s(meta, "awards")?,
        language: s(meta, "language")?,
        website: s(meta, "website")?,
        has_scheduled_videos: match hints {
            Some(h) => bool_field(h, "hasScheduledVideos")? == Some(true),
            None => false,
        },
        default_video_id: match hints {
            Some(h) => s(h, "defaultVideoId")?,
            None => None,
        },
        more_like_this: Vec::new(),
        more_like_this_source: None,
        collection_name: None,
        collection_items: Vec::new(),
        trailers: trailers_of(meta)?,
        links,
        season_posters: season_posters_of(meta, &videos),
        videos,
    })
}

// ---------- Catalog previews (HomeCatalogParser.kt) ----------

fn poster_shape_of(value: Option<&str>) -> PosterShape {
    match value.map(|v| v.to_lowercase()).as_deref() {
        Some("square") => PosterShape::Square,
        Some("landscape") => PosterShape::Landscape,
        _ => PosterShape::Poster,
    }
}

fn is_blank(value: &Option<String>) -> bool {
    value.as_ref().map(|v| v.trim().is_empty()).unwrap_or(true)
}

/// One catalog item; `Ok(None)` when id/type/name is missing or blank
/// (Kotlin skips the item).
pub fn parse_meta_preview(o: &Map<String, Value>) -> Result<Option<MetaPreview>> {
    let id = s(o, "id")?;
    let media_type = s(o, "type")?;
    let name = s(o, "name")?;
    if is_blank(&id) || is_blank(&media_type) || is_blank(&name) {
        return Ok(None);
    }
    let landscape_poster = s(o, "landscapePoster")?.filter(|v| !v.trim().is_empty());
    let banner = match s(o, "banner")? {
        Some(b) => Some(b),
        None => match s(o, "background")? {
            Some(b) => Some(b),
            None => landscape_poster.clone(),
        },
    };
    Ok(Some(MetaPreview {
        id: id.unwrap(),
        media_type: media_type.unwrap(),
        name: name.unwrap(),
        poster: s(o, "poster")?,
        banner: banner.clone(),
        logo: s(o, "logo")?,
        poster_shape: Some(poster_shape_of(s(o, "posterShape")?.as_deref())),
        background: banner, // Rust legacy mirror of the resolved banner
        description: s(o, "description")?,
        release_info: s(o, "releaseInfo")?,
        raw_release_date: s(o, "released")?,
        popularity: None,
        vote_count: None,
        imdb_rating: s(o, "imdbRating")?,
        genres: string_list(o, "genres")?,
        raw_poster_url: None,
        landscape_poster,
        raw_landscape_poster_url: None,
        runtime: nonblank_trimmed(s(o, "runtime")?),
        status: nonblank_trimmed(s(o, "status")?),
        age_rating: None,
        language: None,
        external_ratings: Vec::new(),
        links: Vec::new(),
        trailers: Vec::new(),
    }))
}

/// Port of `HomeCatalogParser.parseCatalogResponse`: returns the
/// accepted items plus the raw `metas` array length. Non-object roots
/// error with Kotlin's `jsonObject` message.
pub fn parse_catalog_response(
    value: &Value,
    max_items: Option<usize>,
) -> Result<(Vec<MetaPreview>, usize)> {
    let Some(root) = value.as_object() else {
        return Err(not_object_err(value));
    };
    let metas = array(root, "metas");
    let mut items: Vec<MetaPreview> = Vec::new();
    let mut seen_keys: Vec<String> = Vec::new();
    for element in metas {
        if let Some(max) = max_items {
            if items.len() >= max {
                break;
            }
        }
        let Some(meta) = element.as_object() else { continue };
        let Some(item) = parse_meta_preview(meta)? else { continue };
        let stable_key = format!("{}:{}", item.media_type, item.id);
        if !seen_keys.contains(&stable_key) {
            seen_keys.push(stable_key);
            items.push(item);
        }
    }
    Ok((items, metas.len()))
}

/// All accepted catalog previews (no cap).
pub fn parse_catalog_metas(value: &Value) -> Result<Vec<MetaPreview>> {
    Ok(parse_catalog_response(value, None)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_minutes_forms() {
        assert_eq!(parse_runtime_minutes(Some("1:30")), Some(90));
        assert_eq!(parse_runtime_minutes(Some(" 2 : 05 ")), Some(125));
        assert_eq!(parse_runtime_minutes(Some("1h 30m")), Some(90));
        assert_eq!(parse_runtime_minutes(Some("90 minutes")), Some(90));
        assert_eq!(parse_runtime_minutes(Some("2 Hours")), Some(120));
        assert_eq!(parse_runtime_minutes(Some("45")), Some(45));
        assert_eq!(parse_runtime_minutes(Some("abc")), None);
        assert_eq!(parse_runtime_minutes(Some("")), None);
        assert_eq!(parse_runtime_minutes(None), None);
        // Colon minutes are capped at two digits by the Kotlin regex.
        assert_eq!(parse_runtime_minutes(Some("1:300")), None);
    }

    #[test]
    fn extraction_and_required_fields() {
        let wrapped = serde_json::json!({"meta": {"id": "tt1", "type": "movie", "name": "N"}});
        let details = parse_meta_details(&wrapped).unwrap();
        assert_eq!(details.id, "tt1");
        assert_eq!(details.media_type, "movie");

        // Root without name is not a looks-like-meta candidate at all.
        let missing = serde_json::json!({"id": "tt1", "type": "movie"});
        let err = parse_meta_details(&missing).unwrap_err().to_string();
        assert!(err.contains("Response did not contain a valid meta object"), "got: {err}");

        // A `meta` wrapper object is selected unconditionally, so a
        // missing name inside it hits the required-field error.
        let wrapped_missing = serde_json::json!({"meta": {"id": "tt1", "type": "movie"}});
        let err = parse_meta_details(&wrapped_missing).unwrap_err().to_string();
        assert!(err.contains("Missing required field 'name'"), "got: {err}");

        let not_object = parse_meta_details(&serde_json::json!([])).unwrap_err().to_string();
        assert!(not_object.contains("Expected top-level JSON object"), "got: {not_object}");
    }

    #[test]
    fn embedded_stream_addon_nonprimitive_throws() {
        let value = serde_json::json!({
            "id": "tt1", "type": "movie", "name": "N",
            "videos": [{"id": "v1", "title": "E", "streams": [
                {"url": "https://x/v.mp4", "streamData": {"addon": {"bad": 1}}}
            ]}]
        });
        // Kotlin streamData.string("addon") throws on a non-primitive;
        // the error propagates out of the whole meta parse.
        let err = parse_meta_details(&value).unwrap_err().to_string();
        assert!(err.contains("is not a JsonPrimitive"), "got: {err}");
    }

    #[test]
    fn poster_shapes() {
        assert_eq!(poster_shape_of(Some("square")), PosterShape::Square);
        assert_eq!(poster_shape_of(Some("LANDSCAPE")), PosterShape::Landscape);
        assert_eq!(poster_shape_of(Some("poster")), PosterShape::Poster);
        assert_eq!(poster_shape_of(Some(" Square")), PosterShape::Poster);
        assert_eq!(poster_shape_of(None), PosterShape::Poster);
    }
}
