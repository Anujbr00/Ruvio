//! Newznab client (NewznabClient.kt port).
//!
//! Per-indexer state persisted in a KV store (caps cache, cooldowns, quota
//! leftovers, problems — keyed by endpoint+key hash, never the secret).
//! Requests honor cooldowns, count outcomes via a stats sink, parse
//! Retry-After/rate-limit headers, and never put URLs in errors.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::protocol::{
    self, NewznabAuthError, NewznabCapabilities, NewznabQuotaError, NewznabUnsupportedSearchError,
    UsenetRelease, UsenetSearchRequest,
};
use super::sources::UsenetIndexer;

pub const MAX_XML_BYTES: usize = 4 * 1024 * 1024;
pub const CAPS_TTL_MS: i64 = 7 * 24 * 3600 * 1000;
const THROTTLE_MS: i64 = 60_000;
const MAX_THROTTLE_MS: i64 = 15 * 60_000;
const QUOTA_MS: i64 = 30 * 60_000;
const EXHAUSTED_MS: i64 = 15 * 60_000;
const SEASON_TTL_MS: i64 = 2 * 3600_000;
const MAX_SEASONS: usize = 50;
const LEFT_TTL_MS: i64 = 24 * 3600_000;
const RETENTION_MS: i64 = 30 * 24 * 3600 * 1000;
const MAX_STATE_ENTRIES: usize = 100;

const API_LEFT_HEADERS: [&str; 2] = ["X-RateLimit-Daily-Remaining", "x-api-remaining"];
const GRABS_LEFT_HEADERS: [&str; 2] = ["X-DNZBLimit-Daily-Remaining", "x-grab-remaining"];

#[derive(Debug)]
pub struct IndexerCooldownError {
    pub until_ms: i64,
}

impl std::fmt::Display for IndexerCooldownError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Indexer limit reached")
    }
}
impl std::error::Error for IndexerCooldownError {}

#[derive(Debug)]
pub struct IndexerHttpError {
    pub code: u16,
}

impl std::fmt::Display for IndexerHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Indexer HTTP {}", self.code)
    }
}
impl std::error::Error for IndexerHttpError {}

/// True when the indexer refused the search itself (Newznab 200-203, or an
/// HTTP 4xx except auth/408/429) — asking again would not change it.
pub fn is_search_rejection(e: &anyhow::Error) -> bool {
    if e.downcast_ref::<NewznabUnsupportedSearchError>().is_some() {
        return true;
    }
    if let Some(http) = e.downcast_ref::<IndexerHttpError>() {
        return (400..500).contains(&http.code) && ![401, 403, 408, 429].contains(&http.code);
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsenetIndexerProblem {
    Unreachable,
    Auth,
    Response,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestOutcome {
    Answered,
    Failed,
    Limited,
}

/// Receives one event per request sent (UsenetSourceStats in Kotlin).
#[async_trait]
pub trait IndexerStatsSink: Send + Sync {
    async fn indexer_request(&self, indexer_id: &str, outcome: RequestOutcome, elapsed_ms: i64);
}

pub struct NoopStatsSink;

#[async_trait]
impl IndexerStatsSink for NoopStatsSink {
    async fn indexer_request(&self, _indexer_id: &str, _outcome: RequestOutcome, _elapsed_ms: i64) {}
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewznabIndexerState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps: Option<NewznabCapabilities>,
    #[serde(default)]
    pub caps_fetched_at: i64,
    #[serde(default)]
    pub blocked_until: i64,
    #[serde(default)]
    pub touched_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<UsenetIndexerProblem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_hits_left: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grabs_left: Option<i64>,
    #[serde(default)]
    pub left_at: i64,
}

#[derive(Debug, Clone)]
pub struct UsenetIndexerStatus {
    pub blocked_until: i64,
    pub problem: Option<UsenetIndexerProblem>,
    pub api_hits_left: Option<i64>,
    pub grabs_left: Option<i64>,
    pub left_at: i64,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Endpoint+key hash key (UsenetIndexer.stateKey surrogate): no secret stored.
pub fn indexer_state_key(indexer: &UsenetIndexer) -> String {
    let mut hasher = Sha256::new();
    hasher.update(indexer.api_url.as_bytes());
    hasher.update(b"\n");
    hasher.update(indexer.api_path.as_bytes());
    hasher.update(b"\n");
    hasher.update(indexer.api_key.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

const STATE_STORAGE_KEY: &str = "usenet_indexer_states";

/// Persistent per-indexer states over the profile KeyValueStore.
pub struct NewznabIndexerStates {
    store: std::sync::Arc<dyn ruvio_storage::KeyValueStore>,
    inner: Mutex<BTreeMap<String, NewznabIndexerState>>,
}

impl NewznabIndexerStates {
    pub async fn load(store: std::sync::Arc<dyn ruvio_storage::KeyValueStore>) -> Self {
        let mut map = BTreeMap::new();
        if let Ok(Some(json)) = store.get(STATE_STORAGE_KEY).await {
            if let Ok(parsed) = serde_json::from_str::<BTreeMap<String, NewznabIndexerState>>(&json) {
                map = parsed;
            }
        }
        Self { store, inner: Mutex::new(map) }
    }

    pub fn get(&self, indexer: &UsenetIndexer) -> Option<NewznabIndexerState> {
        self.inner.lock().unwrap().get(&indexer_state_key(indexer)).cloned()
    }

    pub async fn update(&self, indexer: &UsenetIndexer, change: impl Fn(NewznabIndexerState) -> NewznabIndexerState) {
        let snapshot = {
            let mut map = self.inner.lock().unwrap();
            let key = indexer_state_key(indexer);
            let current = map.get(&key).cloned().unwrap_or_default();
            let mut next = change(current);
            next.touched_at = now_ms();
            map.insert(key, next);
            let cutoff = now_ms() - RETENTION_MS;
            map.retain(|_, state| state.touched_at >= cutoff);
            while map.len() > MAX_STATE_ENTRIES {
                let oldest = map.iter().min_by_key(|(_, s)| s.touched_at).map(|(k, _)| k.clone());
                match oldest {
                    Some(k) => {
                        map.remove(&k);
                    }
                    None => break,
                }
            }
            map.clone()
        };
        if let Ok(json) = serde_json::to_string(&snapshot) {
            let _ = self.store.put(STATE_STORAGE_KEY, &json).await;
        }
    }
}

/// User-Agent provider (settings may change it at any time).
pub type UserAgentFn = std::sync::Arc<dyn Fn() -> String + Send + Sync>;

pub struct NewznabClient {
    states: NewznabIndexerStates,
    stats: std::sync::Arc<dyn IndexerStatsSink>,
    user_agent: UserAgentFn,
    seasons: Mutex<Vec<(String, i64, Vec<UsenetRelease>)>>,
}

impl NewznabClient {
    pub fn new(states: NewznabIndexerStates, stats: std::sync::Arc<dyn IndexerStatsSink>, user_agent: UserAgentFn) -> Self {
        Self { states, stats, user_agent, seasons: Mutex::new(Vec::new()) }
    }

    fn http(&self) -> reqwest::Client {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(25))
            .build()
            .unwrap_or_default()
    }

    /// Capabilities with a 7-day cache; `live` bypasses cache and cooldown.
    pub async fn capabilities(&self, indexer: &UsenetIndexer, live: bool) -> Result<NewznabCapabilities> {
        let cached = self.states.get(indexer).and_then(|s| s.caps.map(|c| (c, s.caps_fetched_at)));
        if !live {
            if let Some((caps, fetched)) = &cached {
                if caps.server.is_some() && now_ms() - *fetched < CAPS_TTL_MS {
                    return Ok(caps.clone());
                }
            }
        }
        let url = protocol::api_url(indexer, "caps")?;
        let caps = match self.request(indexer, &url, live, |xml| protocol::capabilities(xml)).await {
            Ok(c) => c,
            Err(e) => {
                // An expired copy still describes the indexer better than failing.
                if !live {
                    if let Some((caps, _)) = cached {
                        return Ok(caps);
                    }
                }
                return Err(e);
            }
        };
        let fetched = now_ms();
        let stored_caps = caps.clone();
        self.states.update(indexer, move |mut s| {
            s.caps = Some(stored_caps.clone());
            s.caps_fetched_at = fetched;
            s
        }).await;
        Ok(caps)
    }

    pub async fn search(
        &self,
        indexer: &UsenetIndexer,
        request: &UsenetSearchRequest,
        caps: &NewznabCapabilities,
        results: i64,
    ) -> Result<Vec<UsenetRelease>> {
        // Season search runs concurrently with the episode search.
        let season_fut = self.season_releases(indexer, request, caps, results);
        let url = match protocol::search_url(indexer, request, caps, 0, false) {
            Some(u) => u,
            None => {
                return match season_fut.await {
                    Ok(Some(list)) => Ok(list
                        .into_iter()
                        .filter(|r| protocol::matches(r, request, true, true))
                        .collect()),
                    Ok(None) => Ok(Vec::new()),
                    Err(_) => Ok(Vec::new()),
                };
            }
        };
        let id_search = protocol::is_id_search(&url);
        let episode_fut = self.pages(indexer, &url, request, caps, results, false);
        let (episode_result, season_result) = tokio::join!(episode_fut, season_fut);
        let season_list: Vec<UsenetRelease> = match season_result {
            Ok(Some(list)) => list
                .into_iter()
                .filter(|r| protocol::matches(r, request, true, true))
                .collect(),
            _ => Vec::new(),
        };
        let episode = match episode_result {
            Ok(list) => list
                .into_iter()
                .filter(|r| protocol::matches(r, request, id_search, false))
                .collect::<Vec<_>>(),
            Err(e) => {
                if !season_list.is_empty() {
                    return Ok(season_list);
                }
                return Err(e);
            }
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for r in episode.into_iter().chain(season_list) {
            if seen.insert(r.nzb_url.clone()) {
                out.push(r);
            }
        }
        Ok(out)
    }

    async fn season_releases(
        &self,
        indexer: &UsenetIndexer,
        request: &UsenetSearchRequest,
        caps: &NewznabCapabilities,
        results: i64,
    ) -> Result<Option<Vec<UsenetRelease>>> {
        let Some(url) = protocol::search_url(indexer, request, caps, 0, true) else {
            return Ok(None);
        };
        let key = format!("{url}#{results}");
        {
            let mut seasons = self.seasons.lock().unwrap();
            if let Some(pos) = seasons.iter().position(|(k, _, _)| k == &key) {
                let (_, fetched, releases) = seasons.remove(pos);
                if now_ms() - fetched < SEASON_TTL_MS {
                    let mapped: Vec<UsenetRelease> = releases
                        .into_iter()
                        .map(|mut r| {
                            r.indexer_id = indexer.id.clone();
                            r.indexer_name = indexer.name.clone();
                            r
                        })
                        .collect();
                    seasons.push((key, fetched, mapped.clone()));
                    return Ok(Some(mapped));
                }
            }
        }
        let releases = match self.pages(indexer, &url, request, caps, results, true).await {
            Ok(r) => r,
            Err(e) => {
                if is_search_rejection(&e) {
                    Vec::new()
                } else {
                    return Err(e);
                }
            }
        };
        {
            let mut seasons = self.seasons.lock().unwrap();
            seasons.retain(|(k, _, _)| k != &key);
            seasons.push((key, now_ms(), releases.clone()));
            if seasons.len() > MAX_SEASONS {
                seasons.remove(0);
            }
        }
        Ok(Some(releases))
    }

    async fn pages(
        &self,
        indexer: &UsenetIndexer,
        url: &url::Url,
        request: &UsenetSearchRequest,
        caps: &NewznabCapabilities,
        results: i64,
        whole_season: bool,
    ) -> Result<Vec<UsenetRelease>> {
        if results < 0 {
            bail!("Invalid fetch limit");
        }
        let limit = caps.limit.clamp(1, 100);
        let mut releases: Vec<UsenetRelease> = Vec::new();
        let mut seen_urls: HashSet<String> = HashSet::new();
        let mut seen_pages: HashSet<[u8; 32]> = HashSet::new();
        let mut offset: i64 = 0;
        while results == 0 || offset < results {
            let mut next = if offset == 0 {
                url.clone()
            } else {
                match protocol::search_url(indexer, request, caps, offset, whole_season) {
                    Some(u) => u,
                    None => break,
                }
            };
            let page_size = if results == 0 { limit } else { limit.min(results - offset) };
            {
                let pairs: Vec<(String, String)> = next
                    .query_pairs()
                    .filter(|(k, _)| k.as_ref() != "limit")
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                next.query_pairs_mut().clear();
                for (k, v) in pairs {
                    next.query_pairs_mut().append_pair(&k, &v);
                }
                next.query_pairs_mut().append_pair("limit", &page_size.to_string());
            }
            let answer = match self
                .request(indexer, &next, false, |xml| {
                    let fingerprint: [u8; 32] = Sha256::digest(xml.as_bytes()).into();
                    Ok::<_, anyhow::Error>((protocol::releases(xml, indexer, caps)?, fingerprint))
                })
                .await
            {
                Ok(a) => a,
                Err(e) => {
                    if offset == 0 {
                        return Err(e);
                    }
                    break;
                }
            };
            let (page, fingerprint) = answer;
            if page.items == 0 || !seen_pages.insert(fingerprint) {
                break;
            }
            let page_had_releases = !page.releases.is_empty();
            let page_total = page.total;
            let page_items = page.items;
            let fresh: Vec<UsenetRelease> = page
                .releases
                .into_iter()
                .filter(|r| seen_urls.insert(r.nzb_url.clone()))
                .collect();
            if page_had_releases && fresh.is_empty() {
                break;
            }
            let had_any = !fresh.is_empty();
            let mut take: Vec<UsenetRelease> = if results == 0 { fresh } else { fresh.into_iter().take(page_size as usize).collect() };
            releases.append(&mut take);
            if offset > i64::MAX - page_size {
                break;
            }
            offset += page_size;
            let done = match page_total {
                Some(total) => offset >= total,
                None => page_items < page_size,
            };
            if done || !had_any && page_items > 0 {
                break;
            }
        }
        Ok(releases)
    }

    async fn request<T>(
        &self,
        indexer: &UsenetIndexer,
        url: &url::Url,
        ignore_cooldown: bool,
        parse: impl Fn(&str) -> Result<T>,
    ) -> Result<T> {
        let blocked_until = self.states.get(indexer).map(|s| s.blocked_until).unwrap_or(0);
        if !ignore_cooldown && blocked_until > now_ms() {
            return Err(IndexerCooldownError { until_ms: blocked_until }.into());
        }
        let started = Instant::now();
        let response = match self.get(url).await {
            Ok(r) => r,
            Err(e) => {
                self.stats.indexer_request(&indexer.id, RequestOutcome::Failed, 0).await;
                self.note(indexer, if e.to_string().contains("Could not reach") {
                    Some(UsenetIndexerProblem::Unreachable)
                } else {
                    Some(UsenetIndexerProblem::Response)
                })
                .await;
                return Err(e);
            }
        };
        let elapsed_ms = started.elapsed().as_millis() as i64;
        let retry_after = retry_after_ms(response.headers.get("retry-after").map(|s| s.as_str()));
        if response.status == 429 {
            self.stats.indexer_request(&indexer.id, RequestOutcome::Limited, 0).await;
            let duration = retry_after.map(|v| v.min(MAX_THROTTLE_MS)).unwrap_or(THROTTLE_MS);
            return Err(self.cooldown(indexer, duration).await);
        }
        if !(200..300).contains(&response.status) {
            if let Err(e) = protocol::throw_if_known_error(&response.body) {
                if e.downcast_ref::<NewznabQuotaError>().is_some() {
                    self.stats.indexer_request(&indexer.id, RequestOutcome::Limited, 0).await;
                    return Err(self.cooldown(indexer, retry_after.unwrap_or(QUOTA_MS)).await);
                }
                if e.downcast_ref::<NewznabAuthError>().is_some() {
                    self.stats.indexer_request(&indexer.id, RequestOutcome::Failed, 0).await;
                    self.note(indexer, Some(UsenetIndexerProblem::Auth)).await;
                    return Err(e);
                }
            }
            if response.status == 401 || response.status == 403 {
                self.stats.indexer_request(&indexer.id, RequestOutcome::Failed, 0).await;
                self.note(indexer, Some(UsenetIndexerProblem::Auth)).await;
                return Err(NewznabAuthError.into());
            }
            self.stats.indexer_request(&indexer.id, RequestOutcome::Failed, 0).await;
            self.note(indexer, Some(UsenetIndexerProblem::Response)).await;
            return Err(IndexerHttpError { code: response.status }.into());
        }
        match parse(&response.body) {
            Ok(value) => {
                let api_left = left_of(&response.headers, &API_LEFT_HEADERS);
                let grabs_left = left_of(&response.headers, &GRABS_LEFT_HEADERS);
                if api_left == Some(0) || grabs_left == Some(0) {
                    self.cooldown(indexer, EXHAUSTED_MS).await;
                }
                let now = now_ms();
                if api_left.is_some() || grabs_left.is_some() {
                    let state_api = api_left;
                    let state_grabs = grabs_left;
                    self.states
                        .update(indexer, move |mut s| {
                            s.problem = None;
                            s.api_hits_left = state_api;
                            s.grabs_left = state_grabs;
                            s.left_at = now;
                            s
                        })
                        .await;
                } else {
                    self.note(indexer, None).await;
                }
                self.stats.indexer_request(&indexer.id, RequestOutcome::Answered, elapsed_ms).await;
                Ok(value)
            }
            Err(e) => {
                if e.downcast_ref::<NewznabQuotaError>().is_some() {
                    self.stats.indexer_request(&indexer.id, RequestOutcome::Limited, 0).await;
                    return Err(self.cooldown(indexer, retry_after.unwrap_or(QUOTA_MS)).await);
                }
                if e.downcast_ref::<NewznabAuthError>().is_some() {
                    self.stats.indexer_request(&indexer.id, RequestOutcome::Failed, 0).await;
                    self.note(indexer, Some(UsenetIndexerProblem::Auth)).await;
                    return Err(e);
                }
                self.stats.indexer_request(&indexer.id, RequestOutcome::Failed, 0).await;
                self.note(indexer, Some(UsenetIndexerProblem::Response)).await;
                Err(e)
            }
        }
    }

    async fn note(&self, indexer: &UsenetIndexer, problem: Option<UsenetIndexerProblem>) {
        if self.states.get(indexer).and_then(|s| s.problem) != problem {
            self.states.update(indexer, move |mut s| {
                s.problem = problem;
                s
            }).await;
        }
    }

    pub fn status(&self, indexer: &UsenetIndexer) -> UsenetIndexerStatus {
        let state = self.states.get(indexer);
        let fresh = state.as_ref().map(|s| now_ms() - s.left_at < LEFT_TTL_MS).unwrap_or(false);
        UsenetIndexerStatus {
            blocked_until: state.as_ref().map(|s| s.blocked_until).unwrap_or(0),
            problem: state.as_ref().and_then(|s| s.problem),
            api_hits_left: if fresh { state.as_ref().and_then(|s| s.api_hits_left) } else { None },
            grabs_left: if fresh { state.as_ref().and_then(|s| s.grabs_left) } else { None },
            left_at: if fresh { state.as_ref().map(|s| s.left_at).unwrap_or(0) } else { 0 },
        }
    }

    async fn cooldown(&self, indexer: &UsenetIndexer, duration_ms: i64) -> anyhow::Error {
        let until = now_ms() + duration_ms;
        self.states
            .update(indexer, move |mut s| {
                s.blocked_until = s.blocked_until.max(until);
                s
            })
            .await;
        let blocked = self.states.get(indexer).map(|s| s.blocked_until).unwrap_or(until);
        anyhow::Error::new(IndexerCooldownError { until_ms: blocked })
    }

    async fn get(&self, url: &url::Url) -> Result<IndexerResponse> {
        let client = self.http();
        let response = client
            .get(url.as_str())
            .header("User-Agent", (self.user_agent)())
            .header("Cache-Control", "no-store")
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() || e.is_connect() {
                    anyhow!("Could not reach indexer")
                } else {
                    anyhow!("Indexer request failed")
                }
            })?;
        let status = response.status().as_u16();
        let mut headers = std::collections::HashMap::new();
        for (k, v) in response.headers() {
            if let Ok(text) = v.to_str() {
                headers.insert(k.as_str().to_string(), text.to_string());
            }
        }
        let content_length = response.content_length();
        if content_length.map(|len| len > MAX_XML_BYTES as u64).unwrap_or(false) {
            bail!("Indexer response is too large");
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| anyhow!("Could not reach indexer"))?;
        if bytes.len() > MAX_XML_BYTES {
            bail!("Indexer response is too large");
        }
        let body = String::from_utf8_lossy(&bytes).to_string();
        Ok(IndexerResponse { status, headers, body })
    }
}

struct IndexerResponse {
    status: u16,
    headers: std::collections::HashMap<String, String>,
    body: String,
}

fn left_of(headers: &std::collections::HashMap<String, String>, names: &[&str]) -> Option<i64> {
    for name in names {
        if let Some(value) = headers.get(&name.to_ascii_lowercase()).or_else(|| headers.get(*name)) {
            if let Ok(parsed) = value.trim().parse::<i64>() {
                return Some(parsed.max(0));
            }
        }
    }
    None
}

fn retry_after_ms(value: Option<&str>) -> Option<i64> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(secs) = text.parse::<i64>() {
        return (secs > 0).then_some(secs * 1000);
    }
    super::dates::rfc1123(text).and_then(|at| (at - now_ms()).gt(&0).then_some(at - now_ms()))
}
