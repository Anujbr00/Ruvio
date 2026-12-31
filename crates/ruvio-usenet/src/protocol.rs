//! Newznab protocol (NewznabProtocol.kt port).
//!
//! Search URL building by indexer capabilities, caps/search XML parsing,
//! release matching (title/year/episode/namesake rules). Rust's `regex`
//! has no lookaround, so Kotlin's lookbehind patterns are emulated with
//! explicit boundary checks — semantics preserved.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use super::dates;
use super::languages;
use super::sources::{UsenetIndexer, UsenetIndexerMetadata};
use super::urls::{self, resolve_link};
use super::xml::{parse as parse_xml, UsenetXmlElement};

// ---------- Types ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsenetEpisodeFacts {
    pub aired: Option<i64>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsenetNamesake {
    pub year: Option<i64>,
    pub countries: BTreeSet<String>,
    pub votes: i64,
    pub episode: Option<UsenetEpisodeFacts>,
}

pub const MIN_NAMESAKE_VOTES: i64 = 10;
pub const NAMESAKE_VOTE_RATIO: i64 = 10;
const LATER_NAMESAKE_VOTE_RATIO: i64 = 2;
const BETTER_KNOWN_LATER_RATIO: i64 = 2;
const NEW_RELEASES_MS: i64 = 90 * 24 * 60 * 60 * 1000;
const AIR_DAY_MARGIN_MS: i64 = 2 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsenetSearchRequest {
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<String>,
    pub tvdb_id: Option<String>,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub other_titles: Option<Vec<String>>,
    pub year: Option<i64>,
    pub season_year: Option<i64>,
    pub last_year: Option<i64>,
    pub countries: BTreeSet<String>,
    pub namesakes: Option<Vec<UsenetNamesake>>,
    pub votes: Option<i64>,
    pub episode_facts: Option<UsenetEpisodeFacts>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub series: bool,
    pub original_language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewznabCapabilities {
    #[serde(default = "default_movie_params")]
    pub movie_params: BTreeSet<String>,
    #[serde(default = "default_tv_params")]
    pub tv_params: BTreeSet<String>,
    #[serde(default = "default_true")]
    pub search_available: bool,
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<UsenetIndexerMetadata>,
}

fn default_movie_params() -> BTreeSet<String> {
    ["imdbid".to_string()].into_iter().collect()
}
fn default_tv_params() -> BTreeSet<String> {
    ["imdbid".to_string(), "season".to_string(), "ep".to_string()].into_iter().collect()
}
fn default_true() -> bool {
    true
}
fn default_limit() -> i64 {
    100
}

impl Default for NewznabCapabilities {
    fn default() -> Self {
        Self {
            movie_params: default_movie_params(),
            tv_params: default_tv_params(),
            search_available: true,
            limit: 100,
            server: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsenetRelease {
    pub title: String,
    pub nzb_url: String,
    pub size: i64,
    pub published_at: i64,
    pub indexer_id: String,
    pub indexer_name: String,
    pub passworded: bool,
    pub imdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub audio_languages: BTreeSet<String>,
    pub subtitle_languages: BTreeSet<String>,
    pub original_language: Option<String>,
    pub indexer_metadata: UsenetIndexerMetadata,
}

// Release-name derived facts (UsenetRelease vals in Kotlin).
fn resolution_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)(2160|1440|1080|720|576|480|360|240|144)p?").unwrap())
}

impl UsenetRelease {
    pub fn resolution(&self) -> i64 {
        // Kotlin: (?<!\d)(...)(?!\d) — emulated by boundary checks.
        let title = &self.title;
        for m in resolution_re().find_iter(title) {
            let before_ok = m.start() == 0 || !title[..m.start()].chars().last().map(|c| c.is_ascii_digit()).unwrap_or(false);
            let after_ok = m.end() >= title.len() || !title[m.end()..].chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
            if before_ok && after_ok {
                if let Ok(v) = m.as_str().trim_end_matches(['p', 'P']).parse::<i64>() {
                    return v;
                }
            }
        }
        if contains_word_case_insensitive(title, "4k") {
            2160
        } else {
            0
        }
    }

    pub fn low_quality(&self) -> bool {
        const LOW: &[&str] = &["cam", "hdcam", "telesync", "telecine", "hdts", "ts", "tc", "scr", "dvdscr"];
        let lower = self.title.to_ascii_lowercase();
        boundary_word_hit(&lower, LOW)
    }

    pub fn pack_seasons(&self) -> Vec<i64> {
        pack_seasons(&self.title)
    }

    /// Size of one episode of a season pack, given per-season episode counts.
    pub fn episode_size(&self, season_episodes: Option<&BTreeMap<i64, i64>>) -> i64 {
        let packs = self.pack_seasons();
        let Some(counts) = season_episodes else { return self.size };
        if packs.is_empty() || self.size <= 0 {
            return self.size;
        }
        let mut total: i64 = 0;
        for s in &packs {
            match counts.get(s).filter(|c| **c > 0) {
                Some(c) => total += *c,
                None => return self.size,
            }
        }
        if total <= 0 {
            self.size
        } else {
            self.size / total
        }
    }

    pub fn full_disc(&self) -> bool {
        // (?i)(?:^|[ ._(\\[-])(?:complete[ ._-]+(?:uhd[ ._-]+)?(?:blu-?ray|bd|dvd|mpeg)|bd(?:25|50|66|100)|bdmv|dvd[59]|iso)(?:$|[ ._)\\]-])
        // and not remux/encode/rip...
        let t = self.title.to_ascii_lowercase();
        let disc = ["complete blu-ray", "complete bluray", "complete bd", "complete dvd", "complete mpeg", "complete uhd blu-ray", "complete uhd bluray", "bd25", "bd50", "bd66", "bd100", "bdmv", "dvd5", "dvd9", "iso"]
            .iter()
            .any(|needle| boundary_hit(&t, needle));
        if !disc {
            return false;
        }
        let not_disc = ["remux", "x264", "x265", "h264", "h265", "av1", "re-encode", "reencode", "web-dl", "webdl", "web-rip", "webrip"];
        let mut low = t.clone();
        for s in ["h.264", "h.265", "h 264", "h 265"] {
            low = low.replace(s, " ");
        }
        let encoded = boundary_word_hit(&low, &["remux", "av1", "re-encode", "reencode", "web-dl", "webdl", "web-rip", "webrip", "encode", "rip"]);
        !encoded && !not_disc.iter().any(|n| boundary_hit(&low, n))
    }

    pub fn bluray_label(&self) -> Option<String> {
        if !self.full_disc() {
            return None;
        }
        if boundary_hit(&self.title.to_ascii_lowercase(), "dvd") {
            return None;
        }
        let t = self.title.to_ascii_lowercase();
        let uhd = self.resolution() >= 2160 || boundary_hit(&t, "uhd");
        let iso = boundary_hit(&t, "iso");
        Some(format!("{}{}", if uhd { "UHD BLU-RAY" } else { "BLU-RAY" }, if iso { " ISO" } else { "" }))
    }

    pub fn audio_tags(&self) -> BTreeSet<String> {
        languages::release_tags(self, false)
    }
    pub fn subtitle_tags(&self) -> BTreeSet<String> {
        languages::release_tags(self, true)
    }
}

fn boundary_hit(text: &str, needle: &str) -> bool {
    // Separator-delimited containment (space . _ - ( ) [ ]).
    let is_sep = |c: char| matches!(c, ' ' | '.' | '_' | '-' | '(' | ')' | '[' | ']');
    let mut from = 0;
    while let Some(idx) = text[from..].find(needle) {
        let start = from + idx;
        let end = start + needle.len();
        let before_ok = start == 0 || is_sep(text[..start].chars().last().unwrap());
        let after_ok = end >= text.len() || is_sep(text[end..].chars().next().unwrap());
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
    }
    false
}

fn boundary_word_hit(lower_text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| boundary_hit(lower_text, w))
}

fn contains_word_case_insensitive(text: &str, word: &str) -> bool {
    boundary_hit(&text.to_ascii_lowercase(), word)
}

#[derive(Debug, Clone)]
pub struct NewznabPage {
    pub releases: Vec<UsenetRelease>,
    pub total: Option<i64>,
    pub items: i64,
}

// ---------- Errors ----------

#[derive(Debug)]
pub struct NewznabQuotaError;

impl std::fmt::Display for NewznabQuotaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Indexer rate limit reached")
    }
}
impl std::error::Error for NewznabQuotaError {}

#[derive(Debug)]
pub struct NewznabAuthError;

impl std::fmt::Display for NewznabAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Indexer authentication failed")
    }
}
impl std::error::Error for NewznabAuthError {}

#[derive(Debug)]
pub struct NewznabUnsupportedSearchError;

impl std::fmt::Display for NewznabUnsupportedSearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Indexer does not support this search")
    }
}
impl std::error::Error for NewznabUnsupportedSearchError {}

pub fn is_search_rejection_quota(e: &anyhow::Error) -> bool {
    e.downcast_ref::<NewznabQuotaError>().is_some()
}

fn document(xml: &str) -> Result<UsenetXmlElement> {
    if xml.to_ascii_lowercase().contains("<!doctype") || xml.to_ascii_lowercase().contains("<!entity") {
        bail!("Invalid indexer XML");
    }
    let root = parse_xml(xml)?;
    if root.local_name() == "error" {
        match root.attribute("code") {
            "429" | "500" | "501" => return Err(anyhow::Error::new(NewznabQuotaError)),
            "100" | "101" | "102" => return Err(anyhow::Error::new(NewznabAuthError)),
            "200" | "201" | "202" | "203" => return Err(anyhow::Error::new(NewznabUnsupportedSearchError)),
            _ => bail!("Indexer returned an API error"),
        }
    }
    Ok(root)
}

pub fn require_search_answer(xml: &str) -> Result<()> {
    match document(xml) {
        Ok(root) => {
            if root.local_name() != "rss" {
                bail!("Invalid indexer search response");
            }
            Ok(())
        }
        Err(e) if e.downcast_ref::<NewznabUnsupportedSearchError>().is_some() => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn throw_if_known_error(xml: &str) -> Result<()> {
    match document(xml) {
        Err(e) if e.downcast_ref::<NewznabQuotaError>().is_some() || e.downcast_ref::<NewznabAuthError>().is_some() => Err(e),
        _ => Ok(()),
    }
}

// ---------- URL building ----------

const ID_PARAMS: [&str; 3] = ["imdbid", "tvdbid", "tmdbid"];
const SEARCH_PARAMS: [&str; 6] = ["imdbid", "tvdbid", "tmdbid", "q", "year", "season"];
// note: Kotlin SEARCH_PARAMS also includes "ep" (7th) — see search_url which also strips ep.

pub fn api_url(indexer: &UsenetIndexer, action: &str) -> Result<url::Url> {
    let endpoint = urls::ensure_http_url(&indexer_endpoint_str(indexer)?)?;
    let mut url = endpoint;
    url.query_pairs_mut().clear();
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("apikey", &indexer.api_key);
        q.append_pair("t", action);
        q.append_pair("o", "xml");
    }
    Ok(url)
}

fn indexer_endpoint_str(indexer: &UsenetIndexer) -> Result<String> {
    let ep = indexer.endpoint().ok_or_else(|| anyhow::anyhow!("Invalid indexer endpoint"))?;
    Ok(ep.to_string())
}

pub fn is_id_search(url: &url::Url) -> bool {
    url.query_pairs().any(|(k, _)| ID_PARAMS.contains(&k.as_ref()))
}

/// Build a search URL (NewznabProtocol.searchUrl). `whole_season` drops `ep`.
pub fn search_url(
    indexer: &UsenetIndexer,
    request: &UsenetSearchRequest,
    caps: &NewznabCapabilities,
    offset: i64,
    whole_season: bool,
) -> Option<url::Url> {
    let params: &BTreeSet<String> = if request.series { &caps.tv_params } else { &caps.movie_params };
    let mut url = api_url(indexer, if request.series { "tvsearch" } else { "movie" }).ok()?;
    // Endpoint's own query must not add search terms.
    {
        let kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(k, _)| !["imdbid", "tvdbid", "tmdbid", "q", "year", "season", "ep"].contains(&k.as_ref()))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        url.query_pairs_mut().clear();
        for (k, v) in kept {
            url.query_pairs_mut().append_pair(&k, &v);
        }
    }

    let id_param: Option<(&str, String)> = if request.series && !(params.contains("season") && params.contains("ep")) {
        None
    } else if let (Some(imdb), true) = (&request.imdb_id, params.contains("imdbid")) {
        Some(("imdbid", imdb.strip_prefix("tt").unwrap_or(imdb).to_string()))
    } else if request.series {
        if let (Some(tvdb), true) = (&request.tvdb_id, params.contains("tvdbid")) {
            Some(("tvdbid", tvdb.clone()))
        } else if let (Some(tmdb), true) = (&request.tmdb_id, params.contains("tmdbid")) {
            Some(("tmdbid", tmdb.clone()))
        } else {
            None
        }
    } else if let (Some(tmdb), true) = (&request.tmdb_id, params.contains("tmdbid")) {
        Some(("tmdbid", tmdb.clone()))
    } else {
        None
    };

    if whole_season && (!request.series || id_param.is_none()) {
        return None;
    }
    if request.series && (request.season.is_none() || request.episode.is_none()) {
        return None;
    }
    let generic_search = id_param.is_none() && caps.search_available;
    let episode_fields = request.series && !generic_search && params.contains("season") && params.contains("ep");

    let mut set_param = |url: &mut url::Url, k: &str, v: &str| {
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(ek, _)| ek.as_ref() != k)
            .map(|(ek, ev)| (ek.to_string(), ev.to_string()))
            .collect();
        url.query_pairs_mut().clear();
        for (ek, ev) in pairs {
            url.query_pairs_mut().append_pair(&ek, &ev);
        }
        url.query_pairs_mut().append_pair(k, v);
    };

    if let Some((key, value)) = &id_param {
        set_param(&mut url, key, value);
    } else {
        let non_word = non_word_re();
        let title_raw = request.title.as_ref()?;
        let title = non_word
            .replace_all(&release_spelling(title_raw, true), " ")
            .trim()
            .to_string();
        if title.is_empty() {
            return None;
        }
        if generic_search {
            set_param(&mut url, "t", "search");
        } else if !params.contains("q") {
            return None;
        }
        let query = if request.series && !episode_fields {
            format!(
                "{} S{:02}E{:02}",
                title,
                request.season.unwrap_or(0),
                request.episode.unwrap_or(0)
            )
        } else {
            title
        };
        set_param(&mut url, "q", &query);
        if !generic_search && !request.series {
            if let (Some(year), true) = (request.year, params.contains("year")) {
                set_param(&mut url, "year", &year.to_string());
            }
        }
    }
    if episode_fields {
        set_param(&mut url, "season", &request.season.unwrap().to_string());
        if !whole_season {
            set_param(&mut url, "ep", &request.episode.unwrap().to_string());
        }
    }
    set_param(&mut url, "extended", "1");
    set_param(&mut url, "cat", if request.series { "5000" } else { "2000" });
    set_param(&mut url, "limit", &caps.limit.clamp(1, 100).to_string());
    set_param(&mut url, "offset", &offset.to_string());
    Some(url)
}

fn non_word_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"[^\p{L}\p{N}]+").unwrap())
}

// ---------- Caps / releases parsing ----------

fn metadata_text(value: Option<&str>) -> Option<String> {
    value.map(|v| v.trim().chars().take(256).collect::<String>()).filter(|s| !s.is_empty())
}

fn website_url(value: Option<&str>) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty() || raw.len() > 2048 {
        return None;
    }
    let url = urls::http_url_or_null(raw)?;
    let host = url.host_str()?;
    let host_part = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    let default_port = if url.scheme() == "https" { 443 } else { 80 };
    let port_part = match url.port() {
        Some(p) if p != default_port => format!(":{p}"),
        _ => String::new(),
    };
    let path = if url.path().is_empty() { "/" } else { url.path() };
    Some(format!("{}://{}{port_part}{path}", url.scheme(), host_part))
}

pub fn capabilities(xml: &str) -> Result<NewznabCapabilities> {
    let root = document(xml)?;
    if root.local_name() != "caps" {
        bail!("Invalid indexer capabilities response");
    }
    let params = |tag: &str| -> BTreeSet<String> {
        let Some(element) = root.elements_named(tag).into_iter().next() else {
            return BTreeSet::new();
        };
        if element.attribute("available") != "yes" {
            return BTreeSet::new();
        }
        element
            .attribute("supportedParams")
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let limits = root.elements_named("limits").into_iter().next();
    let search = root.elements_named("search").into_iter().next();
    let server = root.elements_named("server").into_iter().next();
    Ok(NewznabCapabilities {
        movie_params: params("movie-search"),
        tv_params: params("tv-search"),
        search_available: search.map(|s| s.attribute("available") == "yes").unwrap_or(false),
        limit: limits
            .and_then(|l| l.attribute("max").parse::<i64>().ok())
            .map(|n| n.clamp(1, 100))
            .unwrap_or(100),
        server: Some(UsenetIndexerMetadata {
            name: server.as_ref().and_then(|s| metadata_text(Some(s.attribute("title")))),
            url: server.as_ref().and_then(|s| website_url(Some(s.attribute("url")))),
            tagline: server.as_ref().and_then(|s| metadata_text(Some(s.attribute("strapline")))),
            host: None,
            aggregator: None,
        }),
    })
}

const AGGREGATOR_NAME: &str = "NZBHydra2";

pub fn releases(xml: &str, indexer: &UsenetIndexer, caps: &NewznabCapabilities) -> Result<NewznabPage> {
    let root = document(xml)?;
    if root.local_name() != "rss" {
        bail!("Invalid indexer search response");
    }
    let items = root.elements_named("item");
    let endpoint = urls::ensure_http_url(&indexer_endpoint_str(indexer)?)?;
    let channel = root.elements_named("channel").into_iter().next();
    let channel_title = channel.as_ref().and_then(|c| c.child_text("title")).and_then(|t| metadata_text(Some(&t)));
    let server = caps.server.clone().unwrap_or_default();
    let website = server.url.clone().or_else(|| channel.as_ref().and_then(|c| c.child_text("link")).and_then(|l| website_url(Some(&l))));
    let direct_metadata = UsenetIndexerMetadata {
        name: server.name.clone().or_else(|| channel_title.clone()),
        host: website
            .as_ref()
            .and_then(|w| urls::http_url_or_null(w))
            .and_then(|u| u.host_str().map(|s| s.to_string()))
            .or_else(|| endpoint.host_str().map(|s| s.to_string())),
        url: website.clone(),
        tagline: server.tagline.clone(),
        aggregator: None,
    };
    let aggregator_feed = [server.name.as_deref(), channel_title.as_deref(), channel.as_ref().and_then(|c| c.child_text("generator")).as_deref()]
        .iter()
        .any(|v| {
            v.map(|s| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>())
                .map(|s| s.eq_ignore_ascii_case(AGGREGATOR_NAME))
                .unwrap_or(false)
        });

    let mut results: Vec<UsenetRelease> = Vec::new();
    for item in &items {
        let text = |tag: &str| {
            item.elements_named(tag)
                .into_iter()
                .next()
                .map(|e| e.text_content().trim().to_string())
                .unwrap_or_default()
        };
        let mut attributes: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for attr in item.elements_locally_named("attr") {
            attributes
                .entry(attr.attribute("name").to_ascii_lowercase())
                .or_default()
                .push(attr.attribute("value").to_string());
        }
        let catalog_id = |key: &str| -> Option<i64> {
            let mut values: Vec<String> = Vec::new();
            if let Some(v) = attributes.get(key) {
                values.extend(v.iter().cloned());
            }
            if let Some(v) = attributes.get(&format!("{key}id")) {
                values.extend(v.iter().cloned());
            }
            let distinct: BTreeSet<i64> = values
                .iter()
                .filter_map(|raw| {
                    let value = raw.trim();
                    let stripped = if key == "imdb" { value.strip_prefix("tt").unwrap_or(value) } else { value };
                    stripped.parse::<i64>().ok().filter(|id| *id > 0)
                })
                .collect();
            if distinct.len() == 1 {
                distinct.into_iter().next()
            } else {
                None
            }
        };
        let enclosures = item.elements_named("enclosure");
        let enclosure = enclosures.iter().find(|e| e.attribute("type").to_ascii_lowercase().contains("nzb"));
        let download = enclosure
            .and_then(|e| {
                let u = e.attribute("url");
                (!u.trim().is_empty()).then(|| u.to_string())
            })
            .or_else(|| {
                let link = text("link");
                (!link.is_empty() && enclosures.is_empty()).then_some(link)
            });
        let Some(download) = download else { continue };
        let Some(url) = resolve_link(&endpoint, &download) else { continue };
        let title = text("title");
        if title.is_empty() {
            continue;
        }
        let published = attributes
            .get("usenetdate")
            .and_then(|v| v.last())
            .and_then(|v| dates::parse(v))
            .or_else(|| dates::parse(&text("pubDate")))
            .unwrap_or(0);
        let metadata = if aggregator_feed || attributes.contains_key("hydraindexername") || attributes.contains_key("hydraindexerhost") {
            UsenetIndexerMetadata {
                name: attributes.get("hydraindexername").and_then(|v| v.last()).and_then(|n| metadata_text(Some(n))),
                aggregator: Some(AGGREGATOR_NAME.to_string()),
                host: endpoint.host_str().map(|s| s.to_string()),
                ..direct_metadata.clone()
            }
        } else {
            direct_metadata.clone()
        };
        let size = attributes
            .get("size")
            .and_then(|v| v.last())
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| enclosure.and_then(|e| e.attribute("length").parse::<i64>().ok()))
            .unwrap_or(0)
            .max(0);
        let passworded = attributes
            .get("password")
            .and_then(|v| v.last())
            .map(|v| v.to_ascii_lowercase())
            .map(|v| matches!(v.as_str(), "1" | "2" | "true" | "yes"))
            .unwrap_or(false);
        results.push(UsenetRelease {
            title,
            nzb_url: url,
            size,
            published_at: published,
            indexer_id: indexer.id.clone(),
            indexer_name: indexer.name.clone(),
            passworded,
            imdb_id: catalog_id("imdb"),
            tmdb_id: catalog_id("tmdb"),
            tvdb_id: catalog_id("tvdb"),
            audio_languages: languages::parse(attributes.get("language").cloned().unwrap_or_default()),
            subtitle_languages: languages::parse(attributes.get("subs").cloned().unwrap_or_default()),
            original_language: None,
            indexer_metadata: metadata,
        });
    }
    let total = root
        .elements_locally_named("response")
        .into_iter()
        .next()
        .and_then(|r| r.attribute("total").parse::<i64>().ok());
    Ok(NewznabPage { releases: results, total, items: items.len() as i64 })
}

// ---------- Spelling / words ----------

fn umlaut_map(c: char, umlauts: bool) -> Option<&'static str> {
    match c.to_ascii_lowercase() {
        'ä' if umlauts => Some("ae"),
        'ö' if umlauts => Some("oe"),
        'ü' if umlauts => Some("ue"),
        'ø' if umlauts => Some("oe"),
        'ä' => Some("a"),
        'ö' => Some("o"),
        'ü' => Some("u"),
        'ø' => Some("o"),
        'ß' => Some("ss"),
        'æ' => Some("ae"),
        'œ' => Some("oe"),
        'đ' => Some("d"),
        'ð' => Some("d"),
        'ł' => Some("l"),
        'þ' => Some("th"),
        'ı' => Some("i"),
        _ => None,
    }
}

fn strip_accents_char(c: char) -> Option<char> {
    // Common precomposed Latin letters -> base letter (after NFD-equivalent folding).
    let folded = match c {
        'à' | 'á' | 'â' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ñ' | 'ń' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ś' | 'š' | 'ş' => 's',
        'ù' | 'ú' | 'û' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'ŕ' | 'ř' => 'r',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ŝ' => 's',
        'ţ' | 'ť' => 't',
        'À' | 'Á' | 'Â' | 'Ã' | 'Å' => 'A',
        'È' | 'É' | 'Ê' | 'Ë' => 'E',
        'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
        'Ò' | 'Ó' | 'Ô' | 'Õ' => 'O',
        'Ù' | 'Ú' | 'Û' => 'U',
        'Ý' => 'Y',
        'Ç' => 'C',
        'Ñ' => 'N',
        'Š' => 'S',
        'Ž' => 'Z',
        'Ć' | 'Č' => 'C',
        'Ł' => 'L',
        'Đ' => 'D',
        _ => return None,
    };
    Some(folded)
}

/// Release-name spelling: unaccented Latin, umlauts written out (or folded),
/// apostrophes dropped. Mirrors `releaseSpelling`.
pub fn release_spelling(value: &str, umlauts: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\'' | '’' | '‘' | '`' | '´' | 'ʼ') {
            continue;
        }
        if let Some(spelled) = umlaut_map(c, umlauts) {
            out.push_str(spelled);
            continue;
        }
        match strip_accents_char(c) {
            Some(base) => out.push(base),
            None => out.push(c),
        }
    }
    out
}

pub fn words(value: &str) -> String {
    words_umlauts(value, true)
}

pub fn words_umlauts(value: &str, umlauts: bool) -> String {
    let spelled = release_spelling(value, umlauts).to_ascii_lowercase();
    let replaced = spelled.replace('&', " and ");
    non_word_re().replace_all(&replaced, " ").trim().to_string()
}

pub fn has_latin_letter(value: &str) -> bool {
    value.chars().any(|c| c.is_ascii_alphabetic() || strip_accents_char(c).is_some() || umlaut_map(c, true).is_some())
}

fn title_variants(names: &[String]) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    for name in names {
        for variant in [words(name), words_umlauts(name, false)] {
            if variant.is_empty() {
                continue;
            }
            let list: Vec<String> = variant.split(' ').map(|s| s.to_string()).collect();
            if !out.contains(&list) {
                out.push(list);
            }
        }
    }
    out
}

const ARTICLES: [&str; 3] = ["the", "a", "an"];

fn name_words(names: &[String]) -> Vec<BTreeSet<String>> {
    let mut out: Vec<BTreeSet<String>> = Vec::new();
    for name in names {
        for variant in [
            words(name),
            words_umlauts(name, false),
            words(&name.chars().filter(|c| (*c as u32) < 128 || !c.is_alphabetic()).collect::<String>()),
        ] {
            let set: BTreeSet<String> = variant
                .split(' ')
                .filter(|w| !w.is_empty() && !ARTICLES.contains(w))
                .map(|s| s.to_string())
                .collect();
            if set.iter().any(|w| w.chars().any(|c| c.is_alphabetic())) && !out.contains(&set) {
                out.push(set);
            }
        }
    }
    out
}

fn release_tags_set() -> &'static BTreeSet<&'static str> {
    static SET: OnceLock<BTreeSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        [
            "german", "french", "truefrench", "vostfr", "ita", "italian", "spanish", "castellano", "latino", "multi", "dl", "dual",
            "dubbed", "subbed", "nordic", "dutch", "polish", "russian", "hindi", "korean", "japanese", "bluray", "bdrip", "brrip",
            "webrip", "web", "webdl", "hdtv", "hdrip", "dvdrip", "dvd", "remux", "uhd", "hdr", "hdr10", "dv", "dovi", "sdr", "x264",
            "x265", "h264", "h265", "hevc", "avc", "xvid", "av1", "imax", "extended", "unrated", "remastered", "proper", "repack",
            "internal", "limited", "directors", "uncut", "theatrical", "cam", "ts", "telesync", "hdcam", "dvdscr", "screener", "3d",
            "amzn", "nf", "dsnp", "hmax", "atvp", "us", "uk", "au", "ca", "nz",
        ]
        .into_iter()
        .collect()
    })
}

fn is_release_marker(word: &str) -> bool {
    // RELEASE_MARKER regex: year | s\d{1,3}(e\d{1,4})* | e\d{1,4} | \d{1,2}x\d{1,3} | \d{3,4}[pi] | [48]k | \d{1,2}bit | season | complete
    let w = word;
    if w == "season" || w == "complete" {
        return true;
    }
    if w.len() == 4 && w.chars().all(|c| c.is_ascii_digit()) && (w.starts_with("19") || w.starts_with("20")) {
        return true;
    }
    let is_digits = |s: &str, min: usize, max: usize| (min..=max).contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit());
    if let Some(rest) = w.strip_prefix('s') {
        // s<1-3 digits>(e<1-4 digits>)*
        let mut rest = rest;
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !is_digits(&digits, 1, 3) {
            return false;
        }
        rest = &rest[digits.len()..];
        loop {
            if rest.is_empty() {
                return true;
            }
            let Some(after_e) = rest.strip_prefix('e') else { return false };
            let d: String = after_e.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !is_digits(&d, 1, 4) {
                return false;
            }
            rest = &after_e[d.len()..];
        }
    }
    if let Some(rest) = w.strip_prefix('e') {
        return is_digits(rest, 1, 4);
    }
    if let Some((a, b)) = w.split_once('x') {
        return is_digits(a, 1, 2) && is_digits(b, 1, 3);
    }
    if (w.ends_with('p') || w.ends_with('i')) && is_digits(&w[..w.len() - 1], 3, 4) {
        return true;
    }
    if w == "4k" || w == "8k" {
        return true;
    }
    if w.ends_with("bit") && is_digits(&w[..w.len() - 3], 1, 2) {
        return true;
    }
    false
}

fn title_words(release: &str) -> BTreeSet<String> {
    if !release_years(release).iter().next().is_some() {
        return BTreeSet::new();
    }
    words(release)
        .split(' ')
        .take_while(|w| !w.is_empty() && !release_tags_set().contains(*w) && !is_release_marker(w))
        .filter(|w| !ARTICLES.contains(w))
        .map(|s| s.to_string())
        .collect()
}

fn release_years(text: &str) -> Vec<String> {
    // (?<![\p{L}\p{N}])((?:19|20)\d{2})(?![\p{L}\p{N}])
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let slice = &text[i..i + 4];
        if slice.chars().all(|c| c.is_ascii_digit()) && (slice.starts_with("19") || slice.starts_with("20")) {
            let before_ok = i == 0 || !text[..i].chars().last().map(|c| c.is_alphanumeric()).unwrap_or(false);
            let after_ok = i + 4 >= text.len() || !text[i + 4..].chars().next().map(|c| c.is_alphanumeric()).unwrap_or(false);
            if before_ok && after_ok {
                out.push(slice.to_string());
                i += 4;
                continue;
            }
        }
        i += text[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    out
}

fn contradicts_year(release: &str, year: i64, title_words: &BTreeSet<String>) -> bool {
    let years = release_years(release);
    if years.is_empty() {
        return false;
    }
    let any_close = years.iter().any(|y| y.parse::<i64>().map(|y| (year - 1..=year + 1).contains(&y)).unwrap_or(false));
    !any_close && years.iter().any(|y| !title_words.contains(y))
}

fn is_named_as(name: &[String], title: &[String], series: bool, strict: bool) -> bool {
    if title.is_empty() || name.len() < title.len() {
        return false;
    }
    for i in 0..=(name.len() - title.len()) {
        if &name[i..i + title.len()] != title {
            continue;
        }
        if series && title.len() == 1 {
            let prefix: Vec<&String> = name[..i].iter().filter(|w| !w.chars().all(|c| c.is_ascii_digit())).collect();
            if prefix.len() > 1 || (prefix.len() == 1 && !ARTICLES.contains(&prefix[0].as_str())) {
                continue;
            }
        }
        let before = &name[..i];
        let leading = if series && !strict {
            !before.iter().any(|w| is_episode_number(w))
                && (title.len() > 1 || before.is_empty() || before.iter().any(|w| !ARTICLES.contains(&w.as_str())))
        } else {
            before.iter().all(|w| ARTICLES.contains(&w.as_str()))
        };
        let after = &name[i + title.len()..];
        let marker = after.iter().position(|w| release_tags_set().contains(w.as_str()) || is_release_marker(w));
        let trailing = marker == Some(0)
            || after.is_empty()
            || (!strict && !series && marker.map(|m| is_year_word(&after[m])).unwrap_or(false));
        if leading && trailing {
            return true;
        }
    }
    false
}

fn is_year_word(word: &str) -> bool {
    word.len() == 4 && word.chars().all(|c| c.is_ascii_digit()) && (word.starts_with("19") || word.starts_with("20"))
}

fn is_episode_number(word: &str) -> bool {
    // s\d{1,3}(?:e\d{1,4})* | e\d{1,4} | ep\d{1,4} | \d{1,2}x\d{1,3}
    let digits = |s: &str, max: usize| !s.is_empty() && s.len() <= max && s.chars().all(|c| c.is_ascii_digit());
    if let Some(rest) = word.strip_prefix("ep") {
        return digits(rest, 4);
    }
    if let Some(rest) = word.strip_prefix('e') {
        // ensure not 'episode...' words: digits only
        return digits(rest, 4);
    }
    if let Some((a, b)) = word.split_once('x') {
        return digits(a, 2) && digits(b, 3);
    }
    if let Some(rest) = word.strip_prefix('s') {
        let d: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits(&d, 3) || d.len() > 3 {
            return false;
        }
        let mut tail = &rest[d.len()..];
        loop {
            if tail.is_empty() {
                return true;
            }
            let Some(after_e) = tail.strip_prefix('e') else { return false };
            let dd: String = after_e.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits(&dd, 4) {
                return false;
            }
            tail = &after_e[dd.len()..];
        }
    }
    false
}

// ---------- Episode numbering ----------

// NOTE: Rust regex (default) does NOT support lookahead/lookbehind; the
// patterns above are only used via `fancy`-style manual checks below.
// We therefore compile lookahead-free variants and emulate (?!\d) by hand.

fn episode_matches(title: &str) -> Vec<(usize, usize, i64, i64, String)> {
    // Returns (match_start, match_end, season, first_episode, more_group).
    let patterns = [
        r"(?i)(?:S|Season[ ._-]*)(\d{1,3})[ ._-]*(?:Episodes?|Eps?|E)[ ._-]*(\d{1,3})((?:[ ._]*(?:(?:-|to|,|&|and|[+])[ ._]*(?:(?:Episodes?|Eps?|E)[ ._-]*)?|(?:Episodes?|Eps?|E)[ ._-]*)\d{1,3})+)?",
        r"(?i)(\d{1,2})x(\d{1,3})((?:[ ._]*(?:(?:-|to|,|&|and|[+])[ ._]*(?:(?:Episodes?|Eps?|E)[ ._-]*)?|(?:Episodes?|Eps?|E)[ ._-]*)\d{1,3})+)?",
    ];
    let mut out = Vec::new();
    for pat in patterns {
        let Ok(re) = regex::Regex::new(pat) else { continue };
        for caps in re.captures_iter(title) {
            let m = caps.get(0).unwrap();
            // (?!\d) after the first episode number: the char after group2
            // (before any `more` group) must not be a digit. With greedy
            // group2 this is mostly handled; check end-of-episode-number.
            let ep_end = caps.get(2).map(|g| g.end()).unwrap_or(m.end());
            if ep_end < title.len() && caps.get(3).is_none() {
                if title[ep_end..].chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    continue;
                }
            }
            let season: i64 = caps.get(1).and_then(|g| g.as_str().parse().ok()).unwrap_or(0);
            let episode: i64 = caps.get(2).and_then(|g| g.as_str().parse().ok()).unwrap_or(0);
            let more = caps.get(3).map(|g| g.as_str().to_string()).unwrap_or_default();
            out.push((m.start(), m.end(), season, episode, more));
        }
    }
    out
}

fn next_episode_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)([ ._]*(?:(?:-|to|,|&|and|[+])[ ._]*(?:(?:Episodes?|Eps?|E)[ ._-]*)?|(?:Episodes?|Eps?|E)[ ._-]*))(\d{1,3})").unwrap()
    })
}

fn clock_name_hit(text: &str) -> bool {
    // (?i)^[ ._-]*\d{1,2}[ ._:-]\d{2}[ ._-]*[AP]\.?M(?![A-Z])
    let trimmed = text.trim_start_matches([' ', '.', '_', '-']);
    let mut chars = trimmed.chars().peekable();
    let take_digits = |chars: &mut std::iter::Peekable<std::str::Chars>| -> String {
        let mut s = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() {
                s.push(c);
                chars.next();
            } else {
                break;
            }
        }
        s
    };
    let h = take_digits(&mut chars);
    if h.is_empty() || h.len() > 2 {
        return false;
    }
    match chars.next() {
        Some(c) if matches!(c, ' ' | '.' | '_' | ':' | '-') => {}
        _ => return false,
    }
    let m = take_digits(&mut chars);
    if m.len() != 2 {
        return false;
    }
    for c in chars.by_ref() {
        if matches!(c, ' ' | '.' | '_' | '-') {
            continue;
        }
        if c == 'a' || c == 'A' || c == 'p' || c == 'P' {
            return true;
        }
        return false;
    }
    false
}

/// Episodes a match numbers after its first: (number, hyphenSpansTo).
fn more_episodes(first_episode_text: &str, first_episode: i64, more: &str, match_end: usize, title: &str) -> Vec<(i64, bool)> {
    let first_end = match_end.saturating_sub(more.len());
    if clock_name_hit(&title[first_end.min(title.len())..]) {
        return Vec::new();
    }
    let mut previous = first_episode;
    let mut out = Vec::new();
    for caps in next_episode_re().captures_iter(more) {
        let separator = caps.get(1).map(|g| g.as_str()).unwrap_or("");
        let number_text = caps.get(2).map(|g| g.as_str()).unwrap_or("");
        let Ok(number) = number_text.parse::<i64>() else { continue };
        let marked = separator.to_ascii_lowercase().contains('e');
        if number <= previous || (!marked && number_text.len() < first_episode_text.len()) {
            break;
        }
        let delimiter = separator.trim_start_matches([' ', '.', '_']);
        let ranged = delimiter.starts_with('-') || delimiter.to_ascii_lowercase().starts_with("to");
        out.push((number, ranged));
        previous = number;
    }
    out
}

fn names_episode(episode: i64, first_episode: i64, first_text: &str, more: &str, match_end: usize, title: &str) -> bool {
    let mut previous = first_episode;
    if episode == previous {
        return true;
    }
    for (number, ranged) in more_episodes(first_text, first_episode, more, match_end, title) {
        if episode == number || (ranged && (previous..=number).contains(&episode)) {
            return true;
        }
        previous = number;
    }
    false
}

pub fn pack_seasons(title: &str) -> Vec<i64> {
    if !episode_matches(title).is_empty() {
        return Vec::new();
    }
    // SEASON_RANGE: (?:^|[ ._-])(?:S|Season[ ._-]*)(\d{1,3})[ ._]*-[ ._]*(?:S|Season[ ._-]*)?(\d{1,3})(?=$|[ ._-])
    // Rust's regex crate has no lookahead; the trailing boundary is consumed
    // instead (only the captured season numbers are used).
    let range_re = regex::Regex::new(r"(?i)(?:^|[ ._-])(?:S|Season[ ._-]*)(\d{1,3})[ ._]*-[ ._]*(?:S|Season[ ._-]*)?(\d{1,3})(?:$|[ ._-])").unwrap();
    let season_re = regex::Regex::new(r"(?i)(?:^|[ ._-])(?:S|Season[ ._-]*)(\d{1,3})(?:$|[ ._-])").unwrap();
    let mut seasons: Vec<i64> = Vec::new();
    for caps in range_re.captures_iter(title) {
        let (Ok(first), Ok(last)) = (
            caps.get(1).and_then(|g| g.as_str().parse::<i64>().ok()).ok_or(()),
            caps.get(2).and_then(|g| g.as_str().parse::<i64>().ok()).ok_or(()),
        ) else {
            continue;
        };
        if last > first && last - first < 50 {
            for s in first..=last {
                if !seasons.contains(&s) {
                    seasons.push(s);
                }
            }
        } else {
            for s in [first, last] {
                if !seasons.contains(&s) {
                    seasons.push(s);
                }
            }
        }
    }
    for caps in season_re.captures_iter(title) {
        if let Ok(s) = caps.get(1).and_then(|g| g.as_str().parse::<i64>().ok()).ok_or(()) {
            if !seasons.contains(&s) {
                seasons.push(s);
            }
        }
    }
    seasons
}

/// One-episode title with its episode templated out (episodeTemplate).
pub fn episode_template(title: &str) -> Option<(String, i64)> {
    let matches = episode_matches(title);
    if matches.len() != 1 {
        return None;
    }
    let (start, end, season, episode, more) = &matches[0];
    let first_text = episode.to_string();
    if !more_episodes(&first_text, *episode, more, *end, title).is_empty() {
        return None;
    }
    let rest = &title[*end..];
    let release_tag_re = regex::Regex::new(r"(?i)(?:2160|1080|720|576|480)[pi]|4k|uhd|web-?dl|web-?rip|blu-?ray|bdrip|hdtv|remux|[xh][ .]?26[45]|hevc|proper|repack").unwrap();
    let tags_start = release_tag_re.find(rest).map(|m| m.start()).unwrap_or(rest.len());
    let tags = &rest[tags_start..];
    Some((format!("{}S{}E?{}", &title[..*start], season, tags), *episode))
}

// ---------- Matching ----------

fn contradicts_year_for(release: &str, year: i64, title_words: &BTreeSet<String>) -> bool {
    contradicts_year(release, year, title_words)
}

pub fn matches(release: &UsenetRelease, request: &UsenetSearchRequest, id_search: bool, require_numbering: bool) -> bool {
    let titles = title_variants(&[request.title.clone(), request.original_title.clone()].into_iter().flatten().collect::<Vec<_>>());
    if !id_search {
        let name: Vec<String> = words(&release.title).split(' ').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
        let Some(title) = titles.iter().find(|t| is_named_as(&name, t, request.series, false)) else {
            return false;
        };
        if !request.series {
            if let Some(year) = request.year {
                let tw: BTreeSet<String> = title.iter().cloned().collect();
                if contradicts_year_for(&release.title, year, &tw) {
                    return false;
                }
            }
        }
        let _ = title;
    } else if !request.series {
        if let Some(year) = request.year {
            let mut all = BTreeSet::new();
            for t in &titles {
                all.extend(t.iter().cloned());
            }
            if contradicts_year_for(&release.title, year, &all) {
                return false;
            }
        }
    }
    if request.series {
        let found = episode_matches(&release.title);
        if !found.is_empty() {
            let season = request.season.unwrap_or(-1);
            let episode = request.episode;
            return found.iter().any(|(_, end, ep_season, ep_first, more)| {
                *ep_season == season
                    && episode.map(|ep| names_episode(ep, *ep_first, &ep_first.to_string(), more, *end, &release.title)).unwrap_or(false)
            });
        }
        let packs = pack_seasons(&release.title);
        if !packs.is_empty() {
            return request.season.map(|s| packs.contains(&s)).unwrap_or(false);
        }
        return id_search && !require_numbering;
    }
    true
}

pub fn id_results_of(movie: &UsenetSearchRequest, releases: &[UsenetRelease]) -> Vec<UsenetRelease> {
    let of_year: Vec<UsenetRelease> = releases.iter().filter(|r| matches(r, movie, true, false)).cloned().collect();
    let Some(others) = &movie.other_titles else { return of_year };
    let own_names: Vec<String> = [movie.title.clone(), movie.original_title.clone()].into_iter().flatten().collect();
    let own = name_words(&own_names);
    if own.is_empty() {
        return of_year;
    }
    let mut names = own.clone();
    for n in name_words(others) {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    of_year
        .into_iter()
        .filter(|release| {
            let title = title_words(&release.title);
            if title.is_empty() {
                return true;
            }
            names.iter().any(|name| title.iter().filter(|w| name.contains(*w)).count() * 2 > name.len())
                || own.iter().any(|name| title.iter().filter(|w| name.contains(*w)).count() * 2 > title.len())
        })
        .collect()
}

/// Whether a release names this series (vs a namesake). Simplified core of
/// `seriesName`: year/country markers around the title decide ANOTHER;
/// bare names defer to episode facts via `bare_name`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeriesName {
    Own,
    Dated,
    Bare,
    Another,
    Unknown,
}

fn series_titles(show: &UsenetSearchRequest) -> Vec<Vec<String>> {
    title_variants(&[show.title.clone(), show.original_title.clone()].into_iter().flatten().collect::<Vec<_>>())
}

fn series_name(release: &UsenetRelease, show: &UsenetSearchRequest, titles: &[Vec<String>]) -> SeriesName {
    let name: Vec<String> = words(&release.title).split(' ').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
    let own_words: BTreeSet<String> = titles.iter().flatten().cloned().collect();
    let marker = name.iter().position(|w| is_episode_number(w) || w == "season");
    let head: Vec<String> = match marker {
        Some(m) => name[..m].to_vec(),
        None => name
            .iter()
            .take_while(|w| !release_tags_set().contains(w.as_str()) && !is_resolution_word(w))
            .cloned()
            .collect(),
    };
    let year_at = |i: usize, name: &[String]| -> Option<i64> {
        let word = name.get(i).filter(|w| is_year_word(w) && !own_words.contains(*w))?;
        if name.get(i + 1).map(|n| is_year_word(n)).unwrap_or(false) {
            return None;
        }
        if i > 0 && is_year_word(&name[i - 1]) && !own_words.contains(&name[i - 1]) {
            return None;
        }
        let is_day_month = |w: &String| !w.is_empty() && w.len() <= 2 && w.chars().all(|c| c.is_ascii_digit());
        let date = name.get(i + 1).map(is_day_month).unwrap_or(false) && name.get(i + 2).map(is_day_month).unwrap_or(false);
        if date {
            return None;
        }
        word.parse().ok()
    };
    let mut title_years: Vec<i64> = (0..head.len()).filter_map(|i| year_at(i, &head)).collect();
    let mut years = title_years.clone();
    if let Some(m) = marker {
        let mut next = m;
        while next < name.len() && is_episode_number(&name[next]) {
            next += 1;
        }
        if let Some(y) = year_at(next, &name) {
            years.push(y);
        }
    }
    let country_map: BTreeMap<&str, &str> = [("us", "US"), ("uk", "GB"), ("au", "AU"), ("ca", "CA"), ("nz", "NZ")].into_iter().collect();
    let countries: Vec<&str> = head
        .iter()
        .filter(|w| !own_words.contains(*w))
        .filter_map(|w| country_map.get(w.as_str()).copied())
        .collect();
    let fits = |year: i64| -> bool {
        let Some(first) = show.year else { return true };
        if let Some(season_year) = show.season_year {
            [first, season_year].iter().any(|y| (year - y).abs() <= 1)
        } else {
            year >= first - 1 && show.last_year.map(|last| year <= last.max(first) + 1).unwrap_or(true)
        }
    };
    let country_own = countries.iter().any(|c| show.countries.contains(*c));
    let another_year = !years.is_empty() && !years.iter().any(|y| fits(*y)) && release.pack_seasons().len() <= 1;
    let another_country = !countries.is_empty()
        && !country_own
        && !show.countries.is_empty()
        && show.namesakes.as_ref().map(|n| !n.is_empty()).unwrap_or(false);
    if another_year || another_country {
        return SeriesName::Another;
    }
    if !titles.iter().any(|t| is_named_as(&name, t, true, false)) {
        return SeriesName::Unknown;
    }
    if title_years.iter().any(|y| fits(*y)) || country_own {
        return SeriesName::Own;
    }
    if !years.is_empty() {
        return SeriesName::Dated;
    }
    title_years.clear();
    bare_name(release, show, &name, marker)
}

fn is_resolution_word(word: &str) -> bool {
    // \d{3,4}[pi] | [48]k
    let w = word;
    if w == "4k" || w == "8k" {
        return true;
    }
    if w.len() >= 4 && (w.ends_with('p') || w.ends_with('i')) {
        let digits = &w[..w.len() - 1];
        return (3..=4).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit());
    }
    false
}

fn bare_name(release: &UsenetRelease, show: &UsenetSearchRequest, name: &[String], marker: Option<usize>) -> SeriesName {
    let Some(own) = &show.episode_facts else { return SeriesName::Bare };
    let namesakes: Vec<&UsenetNamesake> = show
        .namesakes
        .as_ref()
        .map(|ns| ns.iter().filter(|n| n.episode.is_some()).collect())
        .unwrap_or_default();
    if namesakes.is_empty() {
        return SeriesName::Bare;
    }
    let after: Vec<String> = if marker.is_none() || !release.pack_seasons().is_empty() {
        Vec::new()
    } else {
        let m = marker.unwrap();
        name[m..].iter().skip_while(|w| is_episode_number(w)).cloned().collect()
    };
    let named = |facts: &UsenetEpisodeFacts| -> bool {
        let Some(ep_name) = &facts.name else { return false };
        let ep_words = words(ep_name);
        if ep_words.is_empty() || regex::Regex::new(r"^episode \d+$").unwrap().is_match(&ep_words) {
            return false;
        }
        let title: Vec<String> = ep_words.split(' ').map(|s| s.to_string()).collect();
        after.len() >= title.len() && after[..title.len()] == title[..]
    };
    let own_named = named(own);
    let other_named = namesakes.iter().any(|n| n.episode.as_ref().map(named).unwrap_or(false));
    if own_named != other_named {
        return if own_named { SeriesName::Own } else { SeriesName::Another };
    }
    let Some(aired) = own.aired else { return SeriesName::Bare };
    if release.published_at <= 0 || release.pack_seasons().len() > 1 {
        return SeriesName::Bare;
    }
    let posted = release.published_at;
    let votes = show.votes;
    let another = namesakes.iter().any(|other| {
        let Some(other_aired) = other.episode.as_ref().and_then(|e| e.aired) else { return false };
        let Some(votes) = votes else { return false };
        if other_aired - aired > AIR_DAY_MARGIN_MS {
            posted >= other_aired - AIR_DAY_MARGIN_MS
                && (other.votes >= votes * BETTER_KNOWN_LATER_RATIO
                    || (posted < other_aired + NEW_RELEASES_MS && other.votes * LATER_NAMESAKE_VOTE_RATIO >= votes))
        } else if aired - other_aired > AIR_DAY_MARGIN_MS {
            posted < aired - AIR_DAY_MARGIN_MS
        } else {
            false
        }
    });
    if another {
        SeriesName::Another
    } else {
        SeriesName::Bare
    }
}

pub fn series_results_of(show: &UsenetSearchRequest, releases: &[UsenetRelease]) -> Vec<UsenetRelease> {
    if show.year.is_none() {
        return releases.to_vec();
    }
    let titles = series_titles(show);
    releases
        .iter()
        .filter(|r| series_name(r, show, &titles) != SeriesName::Another)
        .cloned()
        .collect()
}

pub fn without_namesake_releases(show: &UsenetSearchRequest, releases: &[UsenetRelease]) -> Vec<UsenetRelease> {
    let Some(year) = show.year else { return releases.to_vec() };
    let Some(votes) = show.votes else { return releases.to_vec() };
    let newer = show.namesakes.as_ref().map(|ns| {
        ns.iter().any(|n| {
            n.year.map(|y| y < year).unwrap_or(false) && n.votes >= MIN_NAMESAKE_VOTES && n.votes >= votes * NAMESAKE_VOTE_RATIO
        })
    }).unwrap_or(false);
    if !newer {
        return releases.to_vec();
    }
    let titles = series_titles(show);
    let classified: BTreeMap<String, SeriesName> = releases
        .iter()
        .map(|r| (r.nzb_url.clone(), series_name(r, show, &titles)))
        .collect();
    if !classified.values().any(|v| *v == SeriesName::Own) {
        return releases.to_vec();
    }
    releases
        .iter()
        .filter(|r| classified.get(&r.nzb_url).copied() != Some(SeriesName::Bare))
        .cloned()
        .collect()
}

pub fn same_name(name: Option<&str>, title: &str) -> bool {
    match name {
        Some(n) => {
            let w = words(n);
            !w.is_empty() && w == words(title)
        }
        None => false,
    }
}

pub fn filter_query_results(
    request: &UsenetSearchRequest,
    releases: &[UsenetRelease],
    reject_conflicting_ids: bool,
    strict_title_matching: bool,
) -> Vec<UsenetRelease> {
    if releases.is_empty() || (!reject_conflicting_ids && !strict_title_matching) {
        return releases.to_vec();
    }
    let titles: Vec<Vec<String>> = if strict_title_matching {
        let mut names: Vec<String> = Vec::new();
        if let Some(t) = &request.title {
            names.push(t.clone());
        }
        if let Some(t) = &request.original_title {
            names.push(t.clone());
        }
        if let Some(others) = &request.other_titles {
            names.extend(others.iter().cloned());
        }
        title_variants(&names)
    } else {
        Vec::new()
    };
    let imdb = request.imdb_id.as_ref().and_then(|s| s.strip_prefix("tt").unwrap_or(s).parse::<i64>().ok());
    let tmdb = request.tmdb_id.as_ref().and_then(|s| s.parse::<i64>().ok());
    let tvdb = request.tvdb_id.as_ref().and_then(|s| s.parse::<i64>().ok());
    let agrees = |expected: Option<i64>, reported: Option<i64>| -> Option<bool> {
        match (expected, reported) {
            (Some(e), Some(r)) => Some(e == r),
            _ => None,
        }
    };
    releases
        .iter()
        .filter(|release| {
            let agreements = [
                agrees(imdb, release.imdb_id),
                agrees(tmdb, release.tmdb_id),
                agrees(tvdb, release.tvdb_id),
            ];
            let conflict = agreements.contains(&Some(false));
            if reject_conflicting_ids && conflict {
                return false;
            }
            if !strict_title_matching || (!conflict && agreements.contains(&Some(true))) {
                return true;
            }
            let name: Vec<String> = words(&release.title).split(' ').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
            titles.iter().any(|t| is_named_as(&name, t, request.series, true))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_caps() {
        let xml = r#"<caps><limits max="50"/><search available="yes"/><server title="My Indexer" url="https://idx.example/" strapline="fast"/><movie-search available="yes" supportedParams="imdbid,q,year"/><tv-search available="yes" supportedParams="imdbid,season,ep"/></caps>"#;
        let caps = capabilities(xml).unwrap();
        assert!(caps.movie_params.contains("imdbid"));
        assert_eq!(caps.limit, 50);
        assert_eq!(caps.server.unwrap().name.as_deref(), Some("My Indexer"));
    }

    #[test]
    fn parses_search_results() {
        let indexer = UsenetIndexer {
            id: "i1".into(),
            name: "Idx".into(),
            api_url: "https://idx.example/api".into(),
            api_key: "SECRET".into(),
            ..Default::default()
        };
        let xml = r#"<rss version="2.0" xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><title>Idx</title><link>https://idx.example/</link><item><title>Movie.2024.1080p.WEB-DL</title><link>https://idx.example/details/1</link><pubDate>Mon, 01 Jan 2024 00:00:00 GMT</pubDate><enclosure url="https://idx.example/getnzb/1?apikey=x" type="application/x-nzb" length="999"/><newznab:attr name="size" value="12345"/><newznab:attr name="imdbid" value="tt1234567"/><newznab:attr name="language" value="English"/></item></channel></rss>"#;
        let page = releases(xml, &indexer, &NewznabCapabilities::default()).unwrap();
        assert_eq!(page.releases.len(), 1);
        let r = &page.releases[0];
        assert_eq!(r.size, 12345);
        assert_eq!(r.imdb_id, Some(1234567));
        assert_eq!(r.published_at, 1_704_067_200_000);
        assert_eq!(r.resolution(), 1080);
    }

    #[test]
    fn matches_episode_titles() {
        let req = UsenetSearchRequest {
            title: Some("Suits".into()),
            series: true,
            season: Some(1),
            episode: Some(2),
            year: Some(2011),
            ..Default::default()
        };
        let rel = UsenetRelease { title: "Suits.S01E02.1080p.WEB-DL".into(), ..Default::default() };
        assert!(matches(&rel, &req, false, false));
        let rel2 = UsenetRelease { title: "Suits.S01E03.1080p".into(), ..Default::default() };
        assert!(!matches(&rel2, &req, false, false));
        let pack = UsenetRelease { title: "Suits.S01.1080p.WEB-DL".into(), ..Default::default() };
        assert_eq!(pack.pack_seasons(), vec![1]);
        assert!(matches(&pack, &req, true, false));
    }

    #[test]
    fn error_documents_map() {
        assert!(document("<error code=\"100\"/>").unwrap_err().downcast_ref::<NewznabAuthError>().is_some());
        assert!(document("<error code=\"429\"/>").unwrap_err().downcast_ref::<NewznabQuotaError>().is_some());
        assert!(document("<error code=\"201\"/>").unwrap_err().downcast_ref::<NewznabUnsupportedSearchError>().is_some());
    }

    #[test]
    fn search_url_id_params() {
        let indexer = UsenetIndexer {
            api_url: "https://idx.example".into(),
            api_path: "/api".into(),
            api_key: "KEY".into(),
            ..Default::default()
        };
        let req = UsenetSearchRequest {
            imdb_id: Some("tt1234567".into()),
            title: Some("Movie".into()),
            year: Some(2024),
            ..Default::default()
        };
        let url = search_url(&indexer, &req, &NewznabCapabilities::default(), 0, false).unwrap();
        let s = url.as_str();
        assert!(s.contains("t=movie"), "{s}");
        assert!(s.contains("imdbid=1234567"), "{s}");
        assert!(s.contains("cat=2000"), "{s}");
    }
}
