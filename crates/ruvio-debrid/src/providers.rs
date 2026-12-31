//! Concrete debrid provider clients (reqwest).

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use ruvio_models::*;

use super::{build_magnet, select_torrent_file, DebridApi, DebridFile, ResolvedDebridLink};

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

fn hash_of_magnet(magnet: &str) -> Option<String> {
    let lower = magnet.to_ascii_lowercase();
    let start = lower.find("btih:")? + 5;
    let rest = &magnet[start..];
    let end = rest.find('&').unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}

/// JSON id (string or number) as a plain string — `Value::to_string` on a
/// JSON string would keep the surrounding quotes.
fn value_id_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// `application/x-www-form-urlencoded` body from a flat JSON object
/// (Real-Debrid and Premiumize form endpoints, matching Kotlin's formRequest).
fn form_body_from_value(value: &Value) -> String {
    let Some(map) = value.as_object() else { return String::new() };
    map.iter()
        .filter_map(|(k, v)| {
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => return None,
            };
            Some(format!(
                "{}={}",
                url::form_urlencoded::byte_serialize(k.as_bytes()),
                url::form_urlencoded::byte_serialize(text.as_bytes())
            ))
        })
        .collect::<Vec<_>>()
        .join("&")
}

// ---------------- TorBox ----------------

pub struct TorBoxClient {
    api_key: String,
    base: String,
    client: reqwest::Client,
}

impl TorBoxClient {
    pub fn new(api_key: String) -> Self {
        // Kotlin TorboxApiClient: host root + /v1/api/... paths.
        Self { api_key, base: "https://api.torbox.app".to_string(), client: http() }
    }

    fn provider() -> DebridProvider {
        DebridProviders::by_id(Some(TORBOX_ID)).expect("torbox registered")
    }

    async fn call(&self, method: reqwest::Method, path: &str, query: &[(&str, String)], body: Option<Value>) -> Result<Value> {
        let mut url = format!("{}{}", self.base, path);
        if !query.is_empty() {
            let qs = query
                .iter()
                .map(|(k, v)| format!("{}={}", url::form_urlencoded::byte_serialize(k.as_bytes()), url::form_urlencoded::byte_serialize(v.as_bytes())))
                .collect::<Vec<_>>()
                .join("&");
            url.push('?');
            url.push_str(&qs);
        }
        let mut req = self.client.request(method, &url).bearer_auth(&self.api_key);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let value: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() || value.get("success").and_then(|v| v.as_bool()) == Some(false) {
            bail!("TorBox HTTP {status}: {}", value.get("detail").and_then(|v| v.as_str()).unwrap_or("error"));
        }
        Ok(value.get("data").cloned().unwrap_or(Value::Null))
    }

    /// TorBox createtorrent is multipart form data (Kotlin multipartFormBody):
    /// magnet, add_only_if_cached=true, allow_zip=false.
    async fn call_create_torrent(&self, magnet: &str) -> Result<Value> {
        const BOUNDARY: &str = "RuvioDebridBoundary7f3a9c";
        let mut body = String::new();
        for (name, value) in [("magnet", magnet), ("add_only_if_cached", "true"), ("allow_zip", "false")] {
            body.push_str(&format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"));
        }
        body.push_str(&format!("--{BOUNDARY}--\r\n"));
        let url = format!("{}/v1/api/torrents/createtorrent", self.base);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .header("Content-Type", format!("multipart/form-data; boundary={BOUNDARY}"))
            .header("Accept", "application/json")
            .body(body)
            .send()
            .await?;
        let status = resp.status();
        let value: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() || value.get("success").and_then(|v| v.as_bool()) == Some(false) {
            bail!("TorBox HTTP {status}: {}", value.get("detail").and_then(|v| v.as_str()).unwrap_or("error"));
        }
        Ok(value.get("data").cloned().unwrap_or(Value::Null))
    }
}

#[derive(Debug, Deserialize)]
struct TorBoxTorrent {
    id: Option<i64>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    #[allow(dead_code)]
    size: Option<i64>,
    #[serde(default)]
    files: Vec<TorBoxFile>,
    #[allow(dead_code)]
    #[serde(default)]
    download_link: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TorBoxFile {
    id: Option<i64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "short_name")]
    short_name: Option<String>,
    #[serde(default, rename = "absolute_path")]
    absolute_path: Option<String>,
    #[serde(default)]
    size: i64,
}

impl TorBoxFile {
    /// Kotlin TorboxTorrentFileDto.displayName(): first non-blank of
    /// name, short_name, absolute_path.
    fn display_name(&self) -> String {
        [self.name.as_deref(), self.short_name.as_deref(), self.absolute_path.as_deref()]
            .into_iter()
            .flatten()
            .find(|s| !s.trim().is_empty())
            .unwrap_or("")
            .to_string()
    }
}

#[async_trait]
impl DebridApi for TorBoxClient {
    fn provider(&self) -> DebridProvider {
        Self::provider()
    }
    fn api_key(&self) -> &str {
        &self.api_key
    }

    async fn check_cached(&self, info_hashes: &[String]) -> Result<Vec<String>> {
        // Kotlin: POST JSON {hashes:[...]} to /v1/api/torrents/checkcached?format=object;
        // the data map holds one TorboxCachedItemDto per hit.
        let normalized: Vec<String> = info_hashes
            .iter()
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if normalized.is_empty() {
            return Ok(Vec::new());
        }
        let data = self
            .call(
                reqwest::Method::POST,
                "/v1/api/torrents/checkcached?format=object",
                &[],
                Some(serde_json::json!({ "hashes": normalized })),
            )
            .await?;
        let mut out = Vec::new();
        if let Some(map) = data.as_object() {
            for hash in &normalized {
                if let Some(present) = map.get(hash) {
                    let hit = !matches!(present, Value::Bool(false) | Value::Null);
                    if hit {
                        out.push(hash.clone());
                    }
                }
            }
        }
        Ok(out)
    }

    async fn resolve_magnet(&self, magnet: &str, must_include: Option<&str>) -> Result<ResolvedDebridLink> {
        let created = self.call_create_torrent(magnet).await?;
        let torrent_id = created
            .get("torrent_id")
            .or_else(|| created.get("id"))
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("TorBox returned no torrent id"))?;
        // Fetch the torrent (with files), bypassing TorBox's cache like Kotlin.
        let data = self
            .call(
                reqwest::Method::GET,
                "/v1/api/torrents/mylist",
                &[("id", torrent_id.to_string()), ("bypass_cache", "true".to_string())],
                None,
            )
            .await?;
        let candidate = data
            .as_array()
            .and_then(|a| a.first())
            .cloned()
            .unwrap_or(data);
        let torrent: TorBoxTorrent = serde_json::from_value(candidate).map_err(anyhow::Error::from)?;
        let files: Vec<DebridFile> = torrent
            .files
            .iter()
            .map(|f| DebridFile {
                id: f.id.map(|v| v.to_string()),
                name: f.display_name(),
                size: f.size,
                path: f.display_name(),
            })
            .collect();
        let file = if files.is_empty() { None } else { select_torrent_file(&files, must_include).cloned() };
        let mut query: Vec<(&str, String)> = vec![
            ("token", self.api_key.clone()),
            ("torrent_id", torrent_id.to_string()),
            ("zip_link", "false".to_string()),
            ("redirect", "false".to_string()),
            ("append_name", "false".to_string()),
        ];
        if let Some(f) = &file {
            if let Some(fid) = &f.id {
                query.push(("file_id", fid.clone()));
            }
        }
        let link = self.call(reqwest::Method::GET, "/v1/api/torrents/requestdl", &query, None).await?;
        let url = link.as_str().ok_or_else(|| anyhow!("TorBox requestdl returned no URL"))?;
        Ok(ResolvedDebridLink {
            provider_id: TORBOX_ID.to_string(),
            download_url: url.to_string(),
            filename: file.map(|f| f.name),
            files,
        })
    }

    async fn cloud_list(&self, _folder_id: Option<&str>) -> Result<Vec<CloudLibraryItem>> {
        let data = self.call(reqwest::Method::GET, "/v1/api/torrents/mylist", &[], None).await?;
        let items = data.as_array().cloned().unwrap_or_default();
        Ok(items
            .iter()
            .filter_map(|v| v.as_object())
            .map(|t| CloudLibraryItem {
                id: t.get("id").map(value_id_string).unwrap_or_default(),
                provider_id: TORBOX_ID.to_string(),
                content_type: "torrent".to_string(),
                name: t.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                size: t.get("size").and_then(|v| v.as_i64()).or_else(|| t.get("total_size").and_then(|v| v.as_i64())),
                url: None,
                folder_id: None,
            })
            .collect())
    }
}

// ---------------- Premiumize ----------------

pub struct PremiumizeClient {
    api_key: String,
    base: String,
    client: reqwest::Client,
}

impl PremiumizeClient {
    pub fn new(api_key: String) -> Self {
        // Kotlin PremiumizeApiClient: www.premiumize.me + /api/... with Bearer auth.
        Self { api_key, base: "https://www.premiumize.me".to_string(), client: http() }
    }

    fn provider() -> DebridProvider {
        DebridProviders::by_id(Some(PREMIUMIZE_ID)).expect("premiumize registered")
    }

    async fn call(&self, method: reqwest::Method, path: &str, params: &[(&str, String)]) -> Result<Value> {
        let encoded = params
            .iter()
            .map(|(k, v)| {
                format!(
                    "{}={}",
                    url::form_urlencoded::byte_serialize(k.as_bytes()),
                    url::form_urlencoded::byte_serialize(v.as_bytes())
                )
            })
            .collect::<Vec<_>>()
            .join("&");
        let mut url = format!("{}/api/{}", self.base, path.trim_start_matches('/'));
        if method != reqwest::Method::POST && !encoded.is_empty() {
            url.push('?');
            url.push_str(&encoded);
        }
        let mut req = self
            .client
            .request(method.clone(), &url)
            .bearer_auth(&self.api_key)
            .header("Accept", "application/json");
        if method == reqwest::Method::POST {
            req = req.header("Content-Type", "application/x-www-form-urlencoded").body(encoded);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let value: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() || value.get("status").and_then(|v| v.as_str()) == Some("error") {
            let message = value
                .get("message")
                .and_then(|v| v.as_str())
                .or_else(|| value.get("code").and_then(|v| v.as_str()))
                .unwrap_or("error");
            bail!("Premiumize HTTP {status}: {message}");
        }
        Ok(value)
    }
}

#[async_trait]
impl DebridApi for PremiumizeClient {
    fn provider(&self) -> DebridProvider {
        Self::provider()
    }
    fn api_key(&self) -> &str {
        &self.api_key
    }

    async fn check_cached(&self, info_hashes: &[String]) -> Result<Vec<String>> {
        // Kotlin: POST form items[] to /api/cache/check; response[] aligns by index.
        let normalized: Vec<String> = info_hashes.iter().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
        if normalized.is_empty() {
            return Ok(Vec::new());
        }
        let params: Vec<(&str, String)> = normalized.iter().map(|h| ("items[]", h.clone())).collect();
        let value = self.call(reqwest::Method::POST, "cache/check", &params).await?;
        let mut out = Vec::new();
        if let Some(arr) = value.get("response").and_then(|v| v.as_array()) {
            for (i, hit) in arr.iter().enumerate() {
                if hit.as_bool() == Some(true) {
                    if let Some(h) = normalized.get(i) {
                        out.push(h.clone());
                    }
                }
            }
        }
        Ok(out)
    }

    async fn resolve_magnet(&self, magnet: &str, must_include: Option<&str>) -> Result<ResolvedDebridLink> {
        // Kotlin resolvePremiumizeDirectDownload: POST /api/transfer/directdl src=<magnet>,
        // content[] carries {path,size,link} per file.
        let value = self
            .call(reqwest::Method::POST, "transfer/directdl", &[("src", magnet.to_string())])
            .await?;
        let content = value.get("content").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let mut entries: Vec<(DebridFile, String)> = Vec::new();
        for item in content.iter().filter_map(|v| v.as_object()) {
            let link = item.get("link").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if link.is_empty() {
                continue;
            }
            let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let name = path.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(&path).to_string();
            entries.push((
                DebridFile {
                    id: None,
                    name,
                    size: item.get("size").and_then(|v| v.as_i64()).unwrap_or(0),
                    path,
                },
                link,
            ));
        }
        if entries.is_empty() {
            bail!("Premiumize directdl returned no playable file");
        }
        let files: Vec<DebridFile> = entries.iter().map(|(f, _)| f.clone()).collect();
        let chosen = select_torrent_file(&files, must_include).cloned().unwrap_or_else(|| files[0].clone());
        let index = files
            .iter()
            .position(|f| f.name == chosen.name && f.path == chosen.path && f.size == chosen.size)
            .unwrap_or(0);
        Ok(ResolvedDebridLink {
            provider_id: PREMIUMIZE_ID.to_string(),
            download_url: entries[index].1.clone(),
            filename: (!chosen.name.is_empty()).then(|| chosen.name.clone()),
            files,
        })
    }

    async fn cloud_list(&self, _folder_id: Option<&str>) -> Result<Vec<CloudLibraryItem>> {
        // Kotlin PremiumizeCloudLibraryProviderApi lists via /api/item/listall.
        let value = self.call(reqwest::Method::GET, "item/listall", &[]).await?;
        let files = value.get("files").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        Ok(files
            .iter()
            .filter_map(|v| v.as_object())
            .map(|i| {
                let path = i.get("path").and_then(|v| v.as_str()).unwrap_or("").trim_matches('/').to_string();
                let basename = path.rsplit(['/', '\\']).next().unwrap_or("").to_string();
                let name = i
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(basename);
                let folder_id = if path.contains('/') {
                    let first = path.split('/').next().unwrap_or("");
                    (!first.is_empty() && first != name).then(|| first.to_string())
                } else {
                    None
                };
                CloudLibraryItem {
                    id: i
                        .get("id")
                        .map(value_id_string)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| if folder_id.is_some() { format!("folder:{folder_name}", folder_name = folder_id.clone().unwrap()) } else { format!("file:{name}") }),
                    provider_id: PREMIUMIZE_ID.to_string(),
                    content_type: i.get("type").and_then(|v| v.as_str()).unwrap_or("file").to_string(),
                    name,
                    size: i.get("size").and_then(|v| v.as_i64()),
                    url: i.get("link").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    folder_id,
                }
            })
            .collect())
    }
}

// ---------------- Real-Debrid ----------------

pub struct RealDebridClient {
    api_key: String,
    base: String,
    client: reqwest::Client,
}

impl RealDebridClient {
    pub fn new(api_key: String) -> Self {
        Self { api_key, base: "https://api.real-debrid.com/rest/1.0".to_string(), client: http() }
    }

    fn provider() -> DebridProvider {
        DebridProviders::by_id(Some(REAL_DEBRID_ID)).expect("realdebrid registered")
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{}{}", self.base, path);
        let mut req = self.client.request(method, &url).bearer_auth(&self.api_key);
        if let Some(b) = body {
            // Real-Debrid endpoints take application/x-www-form-urlencoded fields
            // (Kotlin formRequest), not a JSON string body.
            req = req
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form_body_from_value(&b));
        }
        let resp = req.send().await?;
        let status = resp.status();
        let value: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            bail!("Real-Debrid HTTP {status}: {}", value.get("error").and_then(|v| v.as_str()).unwrap_or("error"));
        }
        Ok(value)
    }
}

#[async_trait]
impl DebridApi for RealDebridClient {
    fn provider(&self) -> DebridProvider {
        Self::provider()
    }
    fn api_key(&self) -> &str {
        &self.api_key
    }

    async fn check_cached(&self, info_hashes: &[String]) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for hash in info_hashes {
            let lower = hash.to_ascii_lowercase();
            let value = self
                .call(reqwest::Method::GET, &format!("/torrents/instantAvailability/{lower}"), None)
                .await?;
            let cached = value
                .get(&lower)
                .and_then(|v| v.get("rd"))
                .and_then(|v| v.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            if cached {
                out.push(hash.clone());
            }
        }
        Ok(out)
    }

    async fn resolve_magnet(&self, magnet: &str, must_include: Option<&str>) -> Result<ResolvedDebridLink> {
        let added = self
            .call(reqwest::Method::POST, "/torrents/addMagnet", Some(json!({ "magnet": magnet })))
            .await?;
        let id = added
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("Real-Debrid addMagnet returned no id"))?
            .to_string();
        // Kotlin flow: read info, select the chosen file by id, re-read info,
        // unrestrict the first download link.
        let parse_files = |info: &Value| -> Vec<DebridFile> {
            info.get("files")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|f| f.as_object())
                        .map(|f| DebridFile {
                            id: f.get("id").map(value_id_string),
                            name: f.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            size: f.get("bytes").and_then(|v| v.as_i64()).unwrap_or(0),
                            path: f.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let info_before = self.call(reqwest::Method::GET, &format!("/torrents/info/{id}"), None).await?;
        let files = parse_files(&info_before);
        if files.is_empty() {
            bail!("Real-Debrid torrent has no files");
        }
        let chosen = select_torrent_file(&files, must_include).cloned().unwrap_or_else(|| files[0].clone());
        let chosen_index = files
            .iter()
            .position(|f| f.name == chosen.name && f.path == chosen.path && f.size == chosen.size)
            .unwrap_or(0);
        let file_id = chosen.id.clone().unwrap_or_else(|| "all".to_string());
        let _ = self
            .call(
                reqwest::Method::POST,
                &format!("/torrents/selectFiles/{id}"),
                Some(json!({ "files": file_id })),
            )
            .await;
        let info_after = self.call(reqwest::Method::GET, &format!("/torrents/info/{id}"), None).await?;
        let links: Vec<String> = info_after
            .get("links")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        let raw_link = links
            .first()
            .or_else(|| links.get(chosen_index))
            .ok_or_else(|| anyhow!("Real-Debrid torrent has no links"))?
            .clone();
        let unrestricted = self
            .call(reqwest::Method::POST, "/unrestrict/link", Some(json!({ "link": raw_link })))
            .await?;
        let download = unrestricted
            .get("download")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("Real-Debrid unrestrict returned no download"))?
            .to_string();
        let hash = hash_of_magnet(magnet).unwrap_or_default();
        let _ = hash;
        Ok(ResolvedDebridLink {
            provider_id: REAL_DEBRID_ID.to_string(),
            download_url: download,
            filename: files.get(chosen_index).map(|f| f.name.clone()),
            files,
        })
    }
}
