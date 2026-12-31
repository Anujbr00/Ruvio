//! In-app YouTube extraction.
//!
//! Ports `fullCommonMain/.../InAppYouTubeExtractor.kt` (708 lines) and the
//! Android `TrailerExtractionPlatform` (request execution + googlevideo
//! reachability probing) onto reqwest. No Kotlin-side tool replacement is
//! needed here — InnerTube is a wire protocol, reproduced exactly:
//! - watch page scrape for `INNERTUBE_API_KEY` + `VISITOR_DATA`
//! - player API for three clients (visionos 101 preferred for separate
//!   audio/video, android 3, ios 5)
//! - progressive vs adaptive formats scored identically
//!   (`height*1e9 + fps*1e6 + bitrate`; audio `bitrate*1e6 + sampleRate`),
//!   default-audio-track first, `n`-param last, mp4 before webm, client
//!   priority last
//! - HLS master variant picking by height → bandwidth → width; the single
//!   URL form returns the *master* playlist (variant playlists carry video
//!   only, audio lives in the master's renditions)
//! - multi-language dubs: non-default audio tracks are deprioritized
//!
//! Kotlin timeouts: 20s per request, 30s overall extraction; reachability
//! probes use a 2s budget with `Range: bytes=0-0`.

use anyhow::{anyhow, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

use ruvio_models::*;

pub const TRAILER_REQUEST_TIMEOUT_MS: u64 = 20_000;
const EXTRACTOR_TIMEOUT_MS: u64 = 30_000;
const PREFERRED_SEPARATE_CLIENT: &str = "visionos";
const PROBE_TIMEOUT_MS: u64 = 2_000;

pub const DEFAULT_HEADERS: &[(&str, &str)] = &[
    ("accept-language", "en-US,en;q=0.9"),
    (
        "user-agent",
        "Mozilla/5.0 (Linux; Android 12; Android TV) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36",
    ),
];

// ---------- Candidates ----------

#[derive(Debug, Clone, PartialEq)]
pub struct StreamCandidate {
    pub client: String,
    pub priority: i64,
    pub url: String,
    pub score: f64,
    pub has_n: bool,
    pub height: i64,
    pub fps: i64,
    pub ext: String,
    /// Audio only: false = alternate-language dub, not the default track.
    pub is_default_audio_track: bool,
}

impl Default for StreamCandidate {
    fn default() -> Self {
        Self {
            client: String::new(),
            priority: 0,
            url: String::new(),
            score: 0.0,
            has_n: false,
            height: 0,
            fps: 0,
            ext: String::new(),
            is_default_audio_track: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManifestCandidate {
    pub client: String,
    pub priority: i64,
    pub manifest_url: String,
    pub selected_variant_url: String,
    pub height: i64,
    pub bandwidth: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrailerRequestResponse {
    pub ok: bool,
    pub status: i64,
    pub status_text: String,
    pub url: String,
    pub body: String,
}

pub fn video_score(height: i64, fps: i64, bitrate: f64) -> f64 {
    height as f64 * 1_000_000_000.0 + fps as f64 * 1_000_000.0 + bitrate
}

pub fn audio_score(bitrate: f64, audio_sample_rate: f64) -> f64 {
    bitrate * 1_000_000.0 + audio_sample_rate
}

fn container_preference(ext: &str) -> i64 {
    match ext.to_ascii_lowercase().as_str() {
        "mp4" | "m4a" => 0,
        "webm" => 1,
        _ => 2,
    }
}

/// Kotlin `sortCandidates`: default-audio first, score desc, no-`n` first,
/// container preference, client priority.
pub fn sort_candidates(items: &[StreamCandidate]) -> Vec<StreamCandidate> {
    let mut out = items.to_vec();
    out.sort_by(|a, b| {
        let da = if a.is_default_audio_track { 0 } else { 1 };
        let db = if b.is_default_audio_track { 0 } else { 1 };
        da.cmp(&db)
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| (if a.has_n { 1 } else { 0 }).cmp(&(if b.has_n { 1 } else { 0 })))
            .then_with(|| container_preference(&a.ext).cmp(&container_preference(&b.ext)))
            .then_with(|| a.priority.cmp(&b.priority))
    });
    out
}

fn pick_best_for_client(items: &[StreamCandidate], client_key: &str) -> Option<StreamCandidate> {
    let same: Vec<StreamCandidate> = items.iter().filter(|c| c.client == client_key).cloned().collect();
    if !same.is_empty() {
        return sort_candidates(&same).into_iter().next();
    }
    sort_candidates(items).into_iter().next()
}

// ---------- Clients (verbatim from Kotlin) ----------

struct YouTubeClient {
    key: &'static str,
    id: &'static str,
    version: &'static str,
    user_agent: &'static str,
    context: Value,
    priority: i64,
}

fn clients() -> Vec<YouTubeClient> {
    vec![
        YouTubeClient {
            key: "visionos",
            id: "101",
            version: "1.02",
            user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
            context: json!({
                "clientName": "VISIONOS", "clientVersion": "1.02", "deviceMake": "Apple",
                "deviceModel": "RealityDevice17,1", "osName": "visionOS", "osVersion": "26.5.23O471",
                "hl": "en", "gl": "US",
            }),
            priority: 0,
        },
        YouTubeClient {
            key: "android",
            id: "3",
            version: "20.10.35",
            user_agent: "com.google.android.youtube/20.10.35 (Linux; U; Android 14; en_US) gzip",
            context: json!({
                "clientName": "ANDROID", "clientVersion": "20.10.35", "osName": "Android",
                "osVersion": "14", "platform": "MOBILE", "androidSdkVersion": 34, "hl": "en", "gl": "US",
            }),
            priority: 1,
        },
        YouTubeClient {
            key: "ios",
            id: "5",
            version: "20.10.1",
            user_agent: "com.google.ios.youtube/20.10.1 (iPhone16,2; U; CPU iOS 17_4 like Mac OS X)",
            context: json!({
                "clientName": "IOS", "clientVersion": "20.10.1", "deviceModel": "iPhone16,2",
                "osName": "iPhone", "osVersion": "17.4.0.21E219", "platform": "MOBILE",
                "hl": "en", "gl": "US",
            }),
            priority: 2,
        },
    ]
}

// ---------- HTTP transport (TrailerExtractionPlatform) ----------

#[derive(Clone)]
pub struct TrailerHttp {
    client: reqwest::Client,
}

impl Default for TrailerHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl TrailerHttp {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::limited(10))
                .build()
                .unwrap_or_default(),
        }
    }

    fn build_headers(source: &BTreeMap<String, String>) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for (k, v) in source {
            if !k.eq_ignore_ascii_case("Accept-Encoding") {
                out.push((k.clone(), v.clone()));
            }
        }
        if !source.keys().any(|k| k.eq_ignore_ascii_case("User-Agent")) {
            let ua = DEFAULT_HEADERS[1].1.to_string();
            out.push(("User-Agent".to_string(), ua));
        }
        out
    }

    pub async fn perform_request(
        &self,
        url: &str,
        method: &str,
        headers: &BTreeMap<String, String>,
        body: Option<&str>,
        timeout_ms: u64,
    ) -> Result<TrailerRequestResponse> {
        let m = match method.to_ascii_uppercase().as_str() {
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "DELETE" => reqwest::Method::DELETE,
            _ => reqwest::Method::GET,
        };
        let mut req = self.client.request(m.clone(), url).timeout(std::time::Duration::from_millis(timeout_ms));
        for (k, v) in Self::build_headers(headers) {
            req = req.header(k, v);
        }
        if matches!(m, reqwest::Method::POST | reqwest::Method::PUT) {
            req = req.body(body.unwrap_or("").to_string());
        }
        let resp = req.send().await?;
        let status = resp.status().as_u16() as i64;
        let status_text = resp.status().canonical_reason().unwrap_or("").to_string();
        let final_url = resp.url().to_string();
        let body_text = resp.text().await.unwrap_or_default();
        Ok(TrailerRequestResponse {
            ok: (200..300).contains(&status),
            status,
            status_text,
            url: final_url,
            body: body_text,
        })
    }

    pub fn default_headers() -> BTreeMap<String, String> {
        DEFAULT_HEADERS.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    /// `Range: bytes=0-0` GET probe; reachable == HTTP 2xx.
    pub async fn is_url_reachable(&self, url: &str) -> bool {
        let mut req = self
            .client
            .get(url)
            .timeout(std::time::Duration::from_millis(PROBE_TIMEOUT_MS))
            .header("Range", "bytes=0-0");
        for (k, v) in Self::build_headers(&Self::default_headers()) {
            req = req.header(k, v);
        }
        match req.send().await {
            Ok(resp) => (200..300).contains(&(resp.status().as_u16() as i64)),
            Err(_) => false,
        }
    }

    /// googlevideo URLs carry an `mn` server list; the first reachable
    /// host permutation wins (Kotlin races all candidates, 2s budget).
    pub async fn resolve_reachable_url(&self, url: &str) -> Option<String> {
        if !url.contains("googlevideo.com") {
            return Some(url.to_string());
        }
        let Some(parsed) = parse_url(url) else {
            return if self.is_url_reachable(url).await { Some(url.to_string()) } else { None };
        };
        let Some(mn) = parsed.query.get("mn").and_then(|v| v.first()) else {
            return Some(url.to_string());
        };
        let servers: Vec<String> = mn.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if servers.len() < 2 {
            return if self.is_url_reachable(url).await { Some(url.to_string()) } else { None };
        }
        let host = parsed.host.clone();
        let mut candidates = vec![url.to_string()];
        for (index, server) in servers.iter().enumerate() {
            let alt = replace_first_regex(&host, &format!("rr{}---", index + 1), HostPattern::RrPrefix)
                .replace(
                    &find_sn_host(&host).unwrap_or_default(),
                    server,
                );
            let alt = if alt.is_empty() { host.clone() } else { alt };
            if alt != host {
                candidates.push(url.replace(&host, &alt));
            }
        }
        if candidates.len() == 1 {
            let only = candidates.into_iter().next().unwrap();
            return if self.is_url_reachable(&only).await { Some(only) } else { None };
        }
        // Race probes within the 2s budget (Kotlin CompletableDeferred).
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(candidates.len());
        for candidate in candidates {
            let tx = tx.clone();
            let client = self.clone();
            tokio::spawn(async move {
                if client.is_url_reachable(&candidate).await {
                    let _ = tx.send(candidate).await;
                }
            });
        }
        drop(tx);
        match tokio::time::timeout(std::time::Duration::from_millis(PROBE_TIMEOUT_MS), rx.recv()).await {
            Ok(Some(url)) => Some(url),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedUrlT {
    host: String,
    path_segments: Vec<String>,
    query: BTreeMap<String, Vec<String>>,
}

enum HostPattern {
    RrPrefix,
}

fn replace_first_regex(host: &str, replacement: &str, _pat: HostPattern) -> String {
    // ^rr\d+---
    if let Some(rest) = host.strip_prefix("rr") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with("---") {
            return format!("{}{}", replacement, &rest[digits.len() + 3..]);
        }
    }
    host.to_string()
}

fn find_sn_host(host: &str) -> Option<String> {
    // sn-[a-z0-9]+-[a-z0-9]+
    let idx = host.find("sn-")?;
    let rest = &host[idx + 3..];
    let mut parts = rest.splitn(2, '-');
    let first = parts.next()?;
    let second_and_rest = parts.next()?;
    if first.is_empty() || !first.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let second: String = second_and_rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    if second.is_empty() {
        return None;
    }
    Some(format!("sn-{first}-{second}"))
}

fn parse_url(input: &str) -> Option<ParsedUrlT> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let without_fragment = normalized.split('#').next().unwrap_or("").to_string();
    let without_scheme = without_fragment
        .split_once("://")
        .map(|(_, rest)| rest.to_string())
        .unwrap_or_else(|| without_fragment.clone());
    let host = without_scheme
        .split('/')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let path_and_query = without_scheme.strip_prefix(&host).unwrap_or("");
    let path = if let Some(stripped) = path_and_query.strip_prefix('/') {
        stripped.split('?').next().unwrap_or("")
    } else if path_and_query.starts_with('?') || path_and_query.is_empty() {
        ""
    } else {
        path_and_query.split('?').next().unwrap_or("")
    };
    let query_string = without_fragment.split_once('?').map(|(_, q)| q).unwrap_or("").to_string();
    let mut query: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pair in query_string.split('&').filter(|p| !p.is_empty()) {
        let key = pair.split('=').next().unwrap_or("").trim().to_string();
        if key.is_empty() {
            continue;
        }
        let value = pair.split_once('=').map(|(_, v)| v).unwrap_or("").to_string();
        query.entry(key).or_default().push(value);
    }
    let path_segments: Vec<String> = path.split('/').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
    Some(ParsedUrlT { host, path_segments, query })
}

// ---------- Extractor ----------

pub struct InAppYouTubeExtractor {
    http: TrailerHttp,
}

impl Default for InAppYouTubeExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl InAppYouTubeExtractor {
    pub fn new() -> Self {
        Self { http: TrailerHttp::new() }
    }

    pub fn with_http(http: TrailerHttp) -> Self {
        Self { http }
    }

    pub async fn extract_playback_source(&self, youtube_url: &str) -> Option<TrailerPlaybackSource> {
        self.extract(youtube_url, false).await
    }

    /// One URL carrying video+audio (HLS master playlist, else progressive).
    pub async fn extract_single_url(&self, youtube_url: &str) -> Option<String> {
        self.extract(youtube_url, true).await.map(|s| s.video_url)
    }

    async fn extract(&self, youtube_url: &str, single_url: bool) -> Option<TrailerPlaybackSource> {
        if youtube_url.trim().is_empty() {
            return None;
        }
        match tokio::time::timeout(
            std::time::Duration::from_millis(EXTRACTOR_TIMEOUT_MS),
            self.extract_internal(youtube_url, single_url),
        )
        .await
        {
            Ok(inner) => inner.ok().flatten(),
            Err(_) => None,
        }
    }

    async fn extract_internal(&self, youtube_url: &str, single_url: bool) -> Result<Option<TrailerPlaybackSource>> {
        let video_id = extract_video_id(youtube_url).ok_or_else(|| anyhow!("no video id"))?;
        let watch_url = format!("https://www.youtube.com/watch?v={video_id}&hl=en");
        let watch = self
            .http
            .perform_request(&watch_url, "GET", &TrailerHttp::default_headers(), None, TRAILER_REQUEST_TIMEOUT_MS)
            .await?;
        if !watch.ok {
            return Err(anyhow!("Failed to fetch watch page ({})", watch.status));
        }
        let (api_key, visitor_data) = get_watch_config(&watch.body);
        let api_key = api_key.ok_or_else(|| anyhow!("Unable to extract INNERTUBE_API_KEY"))?;

        let mut progressive: Vec<StreamCandidate> = Vec::new();
        let mut adaptive_video: Vec<StreamCandidate> = Vec::new();
        let mut adaptive_audio: Vec<StreamCandidate> = Vec::new();
        let mut manifest_urls: Vec<(String, i64, String)> = Vec::new();

        for client in clients() {
            let Ok(player) = self.fetch_player_response(&api_key, &video_id, &client, visitor_data.as_deref()).await else {
                continue;
            };
            let Some(streaming) = player.get("streamingData").and_then(|v| v.as_object()) else {
                continue;
            };
            if let Some(hls) = streaming.get("hlsManifestUrl").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                manifest_urls.push((client.key.to_string(), client.priority, hls.to_string()));
            }

            for format in list_objects(streaming, "formats") {
                let Some(url) = str_val(&format, "url") else { continue };
                let mime = str_val(&format, "mimeType").unwrap_or_default();
                if !mime.is_empty() && !mime.contains("video/") {
                    continue;
                }
                let height = format
                    .get("height")
                    .and_then(|v| v.as_i64())
                    .or_else(|| num_val(&format, "height").map(|n| n as i64))
                    .or_else(|| parse_quality_label(str_val(&format, "qualityLabel").as_deref()))
                    .unwrap_or(0);
                let fps = num_val(&format, "fps").map(|n| n as i64).unwrap_or(0);
                let bitrate = num_val(&format, "bitrate").or_else(|| num_val(&format, "averageBitrate")).unwrap_or(0.0);
                progressive.push(StreamCandidate {
                    client: client.key.to_string(),
                    priority: client.priority,
                    url: url.clone(),
                    score: video_score(height, fps, bitrate),
                    has_n: has_n_param(&url),
                    height,
                    fps,
                    ext: if mime.contains("webm") { "webm".into() } else { "mp4".into() },
                    is_default_audio_track: true,
                });
            }

            for format in list_objects(streaming, "adaptiveFormats") {
                let Some(url) = str_val(&format, "url") else { continue };
                let mime = str_val(&format, "mimeType").unwrap_or_default();
                let has_video = mime.contains("video/");
                let has_audio = mime.contains("audio/");
                if has_video {
                    let height = num_val(&format, "height")
                        .map(|n| n as i64)
                        .or_else(|| parse_quality_label(str_val(&format, "qualityLabel").as_deref()))
                        .unwrap_or(0);
                    let fps = num_val(&format, "fps").map(|n| n as i64).unwrap_or(0);
                    let bitrate = num_val(&format, "bitrate").or_else(|| num_val(&format, "averageBitrate")).unwrap_or(0.0);
                    adaptive_video.push(StreamCandidate {
                        client: client.key.to_string(),
                        priority: client.priority,
                        url: url.clone(),
                        score: video_score(height, fps, bitrate),
                        has_n: has_n_param(&url),
                        height,
                        fps,
                        ext: if mime.contains("webm") { "webm".into() } else { "mp4".into() },
                        is_default_audio_track: true,
                    });
                } else if has_audio {
                    let bitrate = num_val(&format, "bitrate").or_else(|| num_val(&format, "averageBitrate")).unwrap_or(0.0);
                    let sample_rate = num_val(&format, "audioSampleRate").unwrap_or(0.0);
                    let is_default = format
                        .get("audioTrack")
                        .and_then(|v| v.as_object())
                        .and_then(|o| o.get("audioIsDefault"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    adaptive_audio.push(StreamCandidate {
                        client: client.key.to_string(),
                        priority: client.priority,
                        url: url.clone(),
                        score: audio_score(bitrate, sample_rate),
                        has_n: has_n_param(&url),
                        height: 0,
                        fps: 0,
                        ext: if mime.contains("webm") { "webm".into() } else { "m4a".into() },
                        is_default_audio_track: is_default,
                    });
                }
            }
        }

        if manifest_urls.is_empty() && progressive.is_empty() && adaptive_video.is_empty() && adaptive_audio.is_empty() {
            return Ok(None);
        }

        let mut best_manifest: Option<ManifestCandidate> = None;
        for (client_key, priority, manifest_url) in &manifest_urls {
            let Ok(Some(variant)) = self.parse_hls_manifest(manifest_url).await else { continue };
            let candidate = ManifestCandidate {
                client: client_key.clone(),
                priority: *priority,
                manifest_url: manifest_url.clone(),
                selected_variant_url: variant.url.clone(),
                height: variant.height,
                bandwidth: variant.bandwidth,
            };
            let better = match &best_manifest {
                None => true,
                Some(best) => candidate.height > best.height || (candidate.height == best.height && candidate.bandwidth > best.bandwidth),
            };
            if better {
                best_manifest = Some(candidate);
            }
        }

        let best_progressive = sort_candidates(&progressive).into_iter().next();
        if single_url {
            return Ok(self.single_url_source(&best_manifest, best_progressive).await);
        }
        let best_video = pick_best_for_client(&adaptive_video, PREFERRED_SEPARATE_CLIENT);
        let best_audio = pick_best_for_client(&adaptive_audio, PREFERRED_SEPARATE_CLIENT);
        Ok(self.build_playback_source(&best_manifest, best_progressive.as_ref(), best_video.as_ref(), best_audio.as_ref()).await)
    }

    async fn single_url_source(&self, best_manifest: &Option<ManifestCandidate>, best_progressive: Option<StreamCandidate>) -> Option<TrailerPlaybackSource> {
        if let Some(url) = select_single_url_manifest(best_manifest.as_ref()) {
            return Some(TrailerPlaybackSource { video_url: url, audio_url: None });
        }
        self.build_playback_source(&None, best_progressive.as_ref(), None, None).await
    }

    /// The master playlist (not the variant): variants are video-only.
    pub fn select_single_url_manifest_pub(best: Option<&ManifestCandidate>) -> Option<String> {
        best.and_then(|b| (!b.manifest_url.trim().is_empty()).then(|| b.manifest_url.clone()))
    }

    async fn fetch_player_response(&self, api_key: &str, video_id: &str, client: &YouTubeClient, visitor_data: Option<&str>) -> Result<Map<String, Value>> {
        let endpoint = format!("https://www.youtube.com/youtubei/v1/player?key={}", encode_url_component(api_key));
        let mut headers = TrailerHttp::default_headers();
        headers.insert("content-type".into(), "application/json".into());
        headers.insert("origin".into(), "https://www.youtube.com".into());
        headers.insert("x-youtube-client-name".into(), client.id.to_string());
        headers.insert("x-youtube-client-version".into(), client.version.to_string());
        headers.insert("user-agent".into(), client.user_agent.to_string());
        if let Some(v) = visitor_data.filter(|s| !s.trim().is_empty()) {
            headers.insert("x-goog-visitor-id".into(), v.to_string());
        }
        let payload = json!({
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": { "client": client.context },
            "playbackContext": { "contentPlaybackContext": { "html5Preference": "HTML5_PREF_WANTS" } },
        });
        let resp = self
            .http
            .perform_request(&endpoint, "POST", &headers, Some(&payload.to_string()), TRAILER_REQUEST_TIMEOUT_MS)
            .await?;
        if !resp.ok {
            return Err(anyhow!("player API {} failed ({}): {}", client.key, resp.status, resp.body.chars().take(200).collect::<String>()));
        }
        Ok(serde_json::from_str::<Value>(&resp.body).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default())
    }

    async fn parse_hls_manifest(&self, manifest_url: &str) -> Result<Option<ManifestBestVariant>> {
        let resp = self
            .http
            .perform_request(manifest_url, "GET", &TrailerHttp::default_headers(), None, TRAILER_REQUEST_TIMEOUT_MS)
            .await?;
        if !resp.ok {
            return Err(anyhow!("Failed to fetch HLS manifest ({})", resp.status));
        }
        Ok(parse_hls_manifest_body(manifest_url, &resp.body))
    }

    /// TrailerExtractionPlatform.buildPlaybackSource: manifest-vs-progressive
    /// by height, separate audio only when a separate video won.
    pub async fn build_playback_source(
        &self,
        best_manifest: &Option<ManifestCandidate>,
        best_progressive: Option<&StreamCandidate>,
        best_video: Option<&StreamCandidate>,
        best_audio: Option<&StreamCandidate>,
    ) -> Option<TrailerPlaybackSource> {
        let manifest_wins = best_manifest.is_some()
            && (best_progressive.is_none() || best_manifest.as_ref().unwrap().height > best_progressive.unwrap().height);
        let combined_url = if manifest_wins {
            Some(best_manifest.as_ref().unwrap().selected_variant_url.clone())
        } else {
            best_progressive.map(|p| p.url.clone())
        };
        let separated_video_url = match best_video {
            Some(v) => self.http.resolve_reachable_url(&v.url).await,
            None => None,
        };
        let combined_candidate_url = match &combined_url {
            Some(u) => self.http.resolve_reachable_url(u).await,
            None => None,
        };
        let video_url = separated_video_url.clone().or(combined_candidate_url)?;
        let audio_url = if separated_video_url.is_some() {
            match best_audio {
                Some(a) => self.http.resolve_reachable_url(&a.url).await,
                None => None,
            }
        } else {
            None
        };
        Some(TrailerPlaybackSource { video_url, audio_url })
    }
}

fn select_single_url_manifest(best: Option<&ManifestCandidate>) -> Option<String> {
    best.and_then(|b| (!b.manifest_url.trim().is_empty()).then(|| b.manifest_url.clone()))
}

#[derive(Debug, Clone)]
struct ManifestBestVariant {
    url: String,
    width: i64,
    height: i64,
    bandwidth: i64,
}

pub fn parse_hls_manifest_body(manifest_url: &str, body: &str) -> Option<ManifestBestVariant> {
    let lines: Vec<&str> = body.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let mut best: Option<ManifestBestVariant> = None;
    for (index, line) in lines.iter().enumerate() {
        if !line.starts_with("#EXT-X-STREAM-INF:") {
            continue;
        }
        let attrs = parse_hls_attribute_list(line);
        let Some(next_line) = lines.get(index + 1) else { continue };
        if next_line.starts_with('#') {
            continue;
        }
        let (width, height) = parse_resolution(attrs.get("RESOLUTION").map(|s| s.as_str()).unwrap_or(""));
        let bandwidth = attrs.get("BANDWIDTH").and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        let candidate = ManifestBestVariant {
            url: absolutize_url(manifest_url, next_line),
            width,
            height,
            bandwidth,
        };
        let better = match &best {
            None => true,
            Some(b) => {
                candidate.height > b.height
                    || (candidate.height == b.height && candidate.bandwidth > b.bandwidth)
                    || (candidate.height == b.height && candidate.bandwidth == b.bandwidth && candidate.width > b.width)
            }
        };
        if better {
            best = Some(candidate);
        }
    }
    best
}

pub fn parse_hls_attribute_list(line: &str) -> BTreeMap<String, String> {
    let Some(index) = line.find(':') else { return BTreeMap::new() };
    let raw = &line[index + 1..];
    let mut out = BTreeMap::new();
    let mut key = String::new();
    let mut value = String::new();
    let mut in_key = true;
    let mut in_quote = false;
    for ch in raw.chars() {
        if in_key {
            if ch == '=' {
                in_key = false;
            } else {
                key.push(ch);
            }
            continue;
        }
        if ch == '"' {
            in_quote = !in_quote;
            continue;
        }
        if ch == ',' && !in_quote {
            let k = key.trim().to_string();
            if !k.is_empty() {
                out.insert(k, value.trim().to_string());
            }
            key.clear();
            value.clear();
            in_key = true;
            continue;
        }
        value.push(ch);
    }
    let last_key = key.trim().to_string();
    if !last_key.is_empty() {
        out.insert(last_key, value.trim().to_string());
    }
    out
}

fn parse_resolution(raw: &str) -> (i64, i64) {
    let parts: Vec<&str> = raw.split('x').collect();
    if parts.len() != 2 {
        return (0, 0);
    }
    (parts[0].parse().unwrap_or(0), parts[1].parse().unwrap_or(0))
}

fn parse_quality_label(label: Option<&str>) -> Option<i64> {
    let re = quality_label_re();
    re.captures(label?)?.get(1)?.as_str().parse().ok()
}

fn quality_label_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(\d{2,4})p").unwrap())
}

fn video_id_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^[a-zA-Z0-9_-]{11}$").unwrap())
}

pub fn extract_video_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if video_id_re().is_match(trimmed) {
        return Some(trimmed.to_string());
    }
    let parsed = parse_url(trimmed)?;
    if parsed.host.ends_with("youtu.be") {
        if let Some(id) = parsed.path_segments.first() {
            if video_id_re().is_match(id) {
                return Some(id.clone());
            }
        }
    }
    if let Some(id) = parsed.query.get("v").and_then(|v| v.first()) {
        if video_id_re().is_match(id) {
            return Some(id.clone());
        }
    }
    if parsed.path_segments.len() >= 2 {
        let (first, second) = (&parsed.path_segments[0], &parsed.path_segments[1]);
        if matches!(first.as_str(), "embed" | "shorts" | "live") && video_id_re().is_match(second) {
            return Some(second.clone());
        }
    }
    None
}

fn get_watch_config(html: &str) -> (Option<String>, Option<String>) {
    let api_key_re = regex::Regex::new(r#""INNERTUBE_API_KEY":"([^"]+)""#).unwrap();
    let visitor_re = regex::Regex::new(r#""VISITOR_DATA":"([^"]+)""#).unwrap();
    (
        api_key_re.captures(html).and_then(|c| c.get(1)).map(|m| m.as_str().to_string()),
        visitor_re.captures(html).and_then(|c| c.get(1)).map(|m| m.as_str().to_string()),
    )
}

fn has_n_param(url: &str) -> bool {
    parse_url(url)
        .and_then(|p| p.query.get("n").and_then(|v| v.first()).cloned())
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

fn absolutize_url(base_url: &str, maybe_relative: &str) -> String {
    if maybe_relative.starts_with("http://") || maybe_relative.starts_with("https://") {
        return maybe_relative.to_string();
    }
    if let Some(rest) = maybe_relative.strip_prefix('/') {
        let scheme = base_url.split("://").next().unwrap_or("https");
        let host = base_url.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("");
        return if !host.is_empty() {
            format!("{scheme}://{host}/{rest}")
        } else {
            maybe_relative.to_string()
        };
    }
    match base_url.rfind('/') {
        Some(idx) => format!("{}/{}", &base_url[..idx], maybe_relative),
        None => maybe_relative.to_string(),
    }
}

pub fn encode_url_component(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('+', "%2B")
        .replace(' ', "%20")
        .replace('&', "%26")
        .replace('=', "%3D")
}

fn str_val(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn num_val(obj: &Map<String, Value>, key: &str) -> Option<f64> {
    obj.get(key).and_then(|v| v.as_f64())
}

fn list_objects(obj: &Map<String, Value>, key: &str) -> Vec<Map<String, Value>> {
    obj.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_object().cloned()).collect())
        .unwrap_or_default()
}

// ---------- YouTubeStreamResolver (streams) ----------

/// Makes `ytId` streams playable: extracted single URL, or (when in-app
/// playback is disabled, e.g. store builds) an external watch-page link.
pub struct YouTubeStreamResolver {
    pub in_app_playback_enabled: bool,
}

impl YouTubeStreamResolver {
    pub fn watch_url(video_id: &str) -> String {
        format!("https://www.youtube.com/watch?v={video_id}")
    }

    pub async fn resolve(&self, stream: &StreamItem) -> Option<StreamItem> {
        let video_id = stream.yt_id.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
        let watch = Self::watch_url(video_id);
        if !self.in_app_playback_enabled {
            let mut out = stream.clone();
            out.external_url = Some(watch);
            return Some(out);
        }
        let url = InAppYouTubeExtractor::new().extract_single_url(&watch).await?;
        let url = url.trim().to_string();
        if url.is_empty() {
            return None;
        }
        let mut out = stream.clone();
        out.url = Some(url);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_ids() {
        assert_eq!(extract_video_id("dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_video_id("https://youtu.be/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=9").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_video_id("https://www.youtube.com/shorts/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_video_id("https://example.com/"), None);
    }

    #[test]
    fn hls_best_variant() {
        let manifest = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=1280x720\nv720.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\nhttps://cdn.example/v1080.m3u8\n";
        let best = parse_hls_manifest_body("https://cdn.example/master.m3u8", manifest).unwrap();
        assert_eq!(best.height, 1080);
        assert_eq!(best.url, "https://cdn.example/v1080.m3u8");
    }

    #[test]
    fn candidate_sort_order() {
        let mk = |score: f64, has_n: bool, ext: &str, default_audio: bool| StreamCandidate {
            client: "android".into(),
            priority: 1,
            url: "u".into(),
            score,
            has_n,
            height: 0,
            fps: 0,
            ext: ext.into(),
            is_default_audio_track: default_audio,
        };
        let sorted = sort_candidates(&[mk(10.0, true, "webm", true), mk(10.0, false, "webm", true), mk(9.0, false, "mp4", true)]);
        assert!(!sorted[0].has_n);
        let dub_first = sort_candidates(&[mk(100.0, false, "mp4", false), mk(1.0, false, "mp4", true)]);
        assert!(dub_first[0].is_default_audio_track);
    }

    #[test]
    fn sn_host_replacement() {
        assert_eq!(find_sn_host("rr1---sn-abc123-def456.googlevideo.com").as_deref(), Some("sn-abc123-def456"));
    }
}
