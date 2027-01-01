//! Read-only provider HTTP clients (Phase 5 step 3, design §3.5).
//!
//! Kotlin grounding: `features/debrid/DebridApiClients.kt` (wire
//! shapes) and `DebridApiModels.kt` (DTOs), classified per
//! `docs/phase5-design.md` §3.3. All requests go through the
//! `ruvio_net::HttpClient` trait via `request_raw` with
//! `follow_redirects = false`: any status passes through for typed
//! mapping, bodies are size-capped, and a redirect response is
//! surfaced as an error instead of being followed — so the
//! `Authorization` bearer (and Torbox's `token=` query secret) can
//! never be forwarded to another host.
//!
//! The mutation gate (§3.3): mutating methods check the live
//! [`MutationGate`] as their first statement — before every
//! mutating request — so turning `allow_account_mutations` off
//! mid-flow stops all further mutations. With the gate off they
//! refuse with [`DebridError::MutationsDisabled`] and issue
//! **zero** HTTP requests. Read-only methods never consult the
//! gate. The settings-backed gate fails closed (a storage error
//! reads as "mutations off").
//!
//! Token hygiene: the API key is sent as an `Authorization: Bearer`
//! header (Torbox `requestdl` additionally carries it as a `token=`
//! query parameter, per the Torbox API). Errors never embed URLs or
//! raw bodies; provider messages are passed through the shared
//! redactor and stripped of the key value before surfacing.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruvio_net::{redacted, HttpClient, HttpError, RawHttpResponse, RequestOptions, TEXT_MAX_BYTES};
use serde::Deserialize;
use serde_json::Value;

use crate::percent_encode;
use crate::settings::DebridSettingsRepository;

const TORBOX_BASE: &str = "https://api.torbox.app";
const PREMIUMIZE_BASE: &str = "https://www.premiumize.me";
const REAL_DEBRID_BASE: &str = "https://api.real-debrid.com/rest/1.0";

/// Per-call timeouts (transport defaults are 60s in `ruvio-net`).
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);
const LIST_TIMEOUT: Duration = Duration::from_secs(60);
/// Torbox cloud paging page size (Kotlin `fetchTorboxCloudPages`).
const CLOUD_PAGE_LIMIT: usize = 100;

/// Errors from the read-only provider clients. Variants carry no
/// URLs, headers or raw bodies by construction; the two
/// message-bearing variants are sanitized (secret query params
/// masked, the client's own API key stripped) before construction.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum DebridError {
    /// Provider rejected the credential (HTTP 401/403).
    #[error("debrid provider rejected the api key")]
    Unauthorized,
    /// HTTP 429; `Retry-After` seconds when the provider sent one.
    #[error("debrid provider rate limited the request")]
    RateLimited {
        retry_after: Option<Duration>,
    },
    /// The call exceeded its timeout.
    #[error("debrid request timed out")]
    Timeout,
    /// The response exceeded the call's byte cap.
    #[error("debrid response exceeds size limit")]
    TooLarge,
    /// The provider answered with a redirect. Redirects are never
    /// followed (the bearer/token must not cross hosts).
    #[error("debrid provider redirected the request")]
    Redirect,
    /// Any other non-2xx status.
    #[error("debrid provider http status {0}")]
    HttpStatus(u16),
    /// A 2xx body that does not decode to the expected shape.
    #[error("malformed debrid provider response")]
    Malformed,
    /// The provider reported failure in a 2xx envelope
    /// (sanitized provider message).
    #[error("debrid provider error: {0}")]
    Provider(String),
    /// Account-mutating call refused: `allow_account_mutations`
    /// is off. No HTTP request was issued.
    #[error("debrid account mutations are disabled")]
    MutationsDisabled,
    /// The caller cancelled the flow between stages (cooperative
    /// cancellation; see `resolver::CancelToken`).
    #[error("debrid resolve cancelled")]
    Cancelled,
    /// Refused to delete a torrent this flow did not create
    /// (pre-existing account content is never deleted).
    #[error("refusing to delete a torrent not created by this flow")]
    NotFlowCreated,
    /// Transport failure (sanitized, token-free message).
    #[error("debrid transport error: {0}")]
    Transport(String),
    /// Premiumize sign-in has no client id configured
    /// (`RUVIO_PREMIUMIZE_CLIENT_ID` blank/unset). Kotlin throws
    /// `IllegalStateException` before any HTTP (design §3.8).
    #[error("premiumize sign-in is missing PREMIUMIZE_CLIENT_ID")]
    MissingPremiumizeClientId,
}

/// One row of the §3.3 endpoint classification inventory: every
/// endpoint the Kotlin clients call, classified read-only or
/// mutating. `auth_exempt` rows are mutating by nature but belong
/// to user-initiated device sign-in (Q2, step 6) and never consult
/// the mutations gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointSpec {
    pub provider: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    pub kotlin_fn: &'static str,
    pub mutating: bool,
    pub auth_exempt: bool,
}

/// The full §3.3 inventory (25 endpoints, plus row #26 added in
/// step 4: RealDebrid torrent listing, read-only, used only for
/// duplicate checks before/within add flows). Tests pin that the
/// read-only operations only ever issue non-mutating rows, and
/// that every mutating method refuses before any HTTP when the
/// gate is off.
pub const DEBRID_ENDPOINTS: &[EndpointSpec] = &[
    // Torbox (#1–#12)
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/user/auth/device/start", kotlin_fn: "startDeviceAuthorization", mutating: true, auth_exempt: true },
    EndpointSpec { provider: "torbox", method: "POST", path: "/v1/api/user/auth/device/token", kotlin_fn: "redeemDeviceAuthorization", mutating: true, auth_exempt: true },
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/user/me", kotlin_fn: "validateApiKey", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "POST", path: "/v1/api/torrents/checkcached", kotlin_fn: "checkCached", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "POST", path: "/v1/api/torrents/createtorrent", kotlin_fn: "createTorrent", mutating: true, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/torrents/mylist", kotlin_fn: "getTorrent", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/torrents/mylist", kotlin_fn: "listCloudTorrents", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/usenet/mylist", kotlin_fn: "listCloudUsenet", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/webdl/mylist", kotlin_fn: "listCloudWebDownloads", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/torrents/requestdl", kotlin_fn: "requestDownloadLink/requestCloudTorrentDownloadLink", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/usenet/requestdl", kotlin_fn: "requestCloudUsenetDownloadLink", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "torbox", method: "GET", path: "/v1/api/webdl/requestdl", kotlin_fn: "requestCloudWebDownloadLink", mutating: false, auth_exempt: false },
    // Premiumize (#13–#19)
    EndpointSpec { provider: "premiumize", method: "POST", path: "/token", kotlin_fn: "startDeviceAuthorization", mutating: true, auth_exempt: true },
    EndpointSpec { provider: "premiumize", method: "POST", path: "/token", kotlin_fn: "redeemDeviceAuthorization", mutating: true, auth_exempt: true },
    EndpointSpec { provider: "premiumize", method: "GET", path: "/api/account/info", kotlin_fn: "validateApiKey/accountInfo", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "premiumize", method: "GET", path: "/api/item/listall", kotlin_fn: "listAllItems", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "premiumize", method: "GET", path: "/api/item/details", kotlin_fn: "itemDetails", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "premiumize", method: "POST", path: "/api/transfer/directdl", kotlin_fn: "directDownload", mutating: true, auth_exempt: false },
    EndpointSpec { provider: "premiumize", method: "POST", path: "/api/cache/check", kotlin_fn: "checkCache", mutating: false, auth_exempt: false },
    // RealDebrid (#20–#25)
    EndpointSpec { provider: "realdebrid", method: "GET", path: "/user", kotlin_fn: "validateApiKey", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "realdebrid", method: "POST", path: "/torrents/addMagnet", kotlin_fn: "addMagnet", mutating: true, auth_exempt: false },
    EndpointSpec { provider: "realdebrid", method: "GET", path: "/torrents/info/{id}", kotlin_fn: "getTorrentInfo", mutating: false, auth_exempt: false },
    EndpointSpec { provider: "realdebrid", method: "POST", path: "/torrents/selectFiles/{id}", kotlin_fn: "selectFiles", mutating: true, auth_exempt: false },
    EndpointSpec { provider: "realdebrid", method: "POST", path: "/unrestrict/link", kotlin_fn: "unrestrictLink", mutating: true, auth_exempt: false },
    EndpointSpec { provider: "realdebrid", method: "DELETE", path: "/torrents/delete/{id}", kotlin_fn: "deleteTorrent", mutating: true, auth_exempt: false },
    // Step-4 addition (#26): duplicate-check listing (read-only).
    EndpointSpec { provider: "realdebrid", method: "GET", path: "/torrents", kotlin_fn: "listTorrents (step-4 duplicate check)", mutating: false, auth_exempt: false },
];

/// A torrent **created by this flow's add call** (binding step-4
/// restriction, design §3.3): the only value `delete_torrent`
/// accepts, so raw IDs from settings, streams or cloud listings
/// are unrepresentable at that call site. Fields are private;
/// only the crate mints these. `flow_created` is false only when
/// ownership could not be established (the pre-add duplicate
/// check itself failed) — such torrents are treated as foreign
/// and `delete_torrent` refuses them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedTorrent {
    provider_id: String,
    torrent_id: String,
    flow_created: bool,
}

impl CreatedTorrent {
    pub(crate) fn new(
        provider_id: impl Into<String>,
        torrent_id: impl Into<String>,
        flow_created: bool,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            torrent_id: torrent_id.into(),
            flow_created,
        }
    }

    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    pub fn torrent_id(&self) -> &str {
        &self.torrent_id
    }

    /// True only when this flow's add call created the torrent
    /// (so failure cleanup may delete it). Pre-existing account
    /// torrents are represented by [`ExistingTorrent`] instead
    /// and are never deleted.
    pub fn is_flow_created(&self) -> bool {
        self.flow_created
    }
}

/// A torrent that already existed in the account before this flow
/// ran (found by the duplicate check). The flow may read it and
/// select/unrestrict files in it, but it is **never** deleted —
/// Ruvio only deletes what it created in the same flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingTorrent {
    provider_id: String,
    torrent_id: String,
}

impl ExistingTorrent {
    pub(crate) fn new(provider_id: impl Into<String>, torrent_id: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            torrent_id: torrent_id.into(),
        }
    }

    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    pub fn torrent_id(&self) -> &str {
        &self.torrent_id
    }
}

/// Kotlin `String.stableFingerprint()` from
/// `DirectDebridResolver.kt`: `fold(1125899906842597) { acc, c ->
/// acc * 31 + c.code }`, rendered as lowercase hex of the
/// unsigned value. Self-consistent (in-memory cache keys only).
fn stable_fingerprint(value: &str) -> String {
    let mut acc: u64 = 1_125_899_906_842_597;
    for ch in value.chars() {
        acc = acc.wrapping_mul(31).wrapping_add(u64::from(ch as u32));
    }
    format!("{acc:x}")
}

fn retry_after_secs(headers: &[(String, String)]) -> Option<Duration> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
        .and_then(|(_, value)| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

fn status_error(status: u16, headers: &[(String, String)]) -> DebridError {
    match status {
        300..=399 => DebridError::Redirect,
        401 | 403 => DebridError::Unauthorized,
        429 => DebridError::RateLimited {
            retry_after: retry_after_secs(headers),
        },
        _ => DebridError::HttpStatus(status),
    }
}

/// Live source of the §3.3 `allow_account_mutations` setting.
/// Consulted before **every** mutating request (never cached by
/// the client), so flipping the setting off — including
/// mid-flow — stops all further mutations. Implementations must
/// fail closed: any doubt reads as "off".
#[async_trait]
pub trait MutationGate: Send + Sync {
    async fn account_mutations_allowed(&self) -> bool;
}

/// Constant gate (tests, scripting, feature-off embedding).
#[derive(Debug, Clone, Copy)]
pub struct StaticMutationGate(pub bool);

#[async_trait]
impl MutationGate for StaticMutationGate {
    async fn account_mutations_allowed(&self) -> bool {
        self.0
    }
}

/// Settings-backed gate: re-reads the profile's persisted
/// `allow_account_mutations` (default false, local-only) from the
/// [`DebridSettingsRepository`] on every check. A storage error
/// fails closed.
#[derive(Clone)]
pub struct SettingsMutationGate {
    repo: DebridSettingsRepository,
}

impl SettingsMutationGate {
    pub fn new(repo: DebridSettingsRepository) -> Self {
        Self { repo }
    }
}

#[async_trait]
impl MutationGate for SettingsMutationGate {
    async fn account_mutations_allowed(&self) -> bool {
        self.repo.allow_account_mutations().await.unwrap_or(false)
    }
}

impl std::fmt::Debug for SettingsMutationGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsMutationGate").finish_non_exhaustive()
    }
}

/// Shared transport core: bearer auth, no-redirect raw sends,
/// status mapping, sanitized provider messages, and the §3.3
/// mutation gate check.
struct ProviderCore<H> {
    http: H,
    api_key: String,
    gate: Arc<dyn MutationGate>,
}

impl<H: HttpClient> ProviderCore<H> {
    fn new(http: H, api_key: impl Into<String>, gate: Arc<dyn MutationGate>) -> Self {
        Self {
            http,
            api_key: api_key.into().trim().to_string(),
            gate,
        }
    }

    fn has_api_key(&self) -> bool {
        !self.api_key.is_empty()
    }

    /// Kotlin `stableFingerprint` of the API key (cache-key
    /// component; the key itself never leaves the client).
    fn api_key_fingerprint(&self) -> String {
        stable_fingerprint(&self.api_key)
    }

    /// Make text safe for errors: mask secret URL params/userinfo,
    /// strip this client's own API key value, cap the length.
    fn sanitize(&self, text: &str) -> String {
        let mut out = redacted(text);
        if !self.api_key.is_empty() {
            out = out.replace(&self.api_key, "***");
        }
        out.chars().take(200).collect()
    }

    fn provider_error(&self, message: Option<String>, fallback: &str) -> DebridError {
        DebridError::Provider(
            self.sanitize(message.as_deref().filter(|m| !m.trim().is_empty()).unwrap_or(fallback)),
        )
    }

    /// The §3.3 gate: first statement of every mutating method,
    /// consulted live on each call (mid-flow flips take effect
    /// at the very next mutating request).
    async fn require_account_mutations(&self) -> Result<(), DebridError> {
        if self.gate.account_mutations_allowed().await {
            Ok(())
        } else {
            Err(DebridError::MutationsDisabled)
        }
    }

    async fn send_raw(
        &self,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
        content_type: Option<&str>,
        opts: &RequestOptions,
    ) -> Result<RawHttpResponse, DebridError> {
        let mut merged = opts.clone();
        merged
            .headers
            .push(("Authorization".to_string(), format!("Bearer {}", self.api_key)));
        merged.headers.push(("Accept".to_string(), "application/json".to_string()));
        if let Some(content_type) = content_type {
            merged
                .headers
                .push(("Content-Type".to_string(), content_type.to_string()));
        }
        self.http
            .request_raw(method, url, &merged, body, false)
            .await
            .map_err(|err| self.transport_error(err))
    }

    /// Unauthenticated send for device-authorization endpoints
    /// (§3.3 rows #1/#2/#13/#14): no `Authorization` header and no
    /// gate consultation — device sign-in is exempt from the
    /// mutations flag (Q2) and runs only user-initiated.
    async fn send_raw_unauthenticated(
        &self,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
        content_type: Option<&str>,
        opts: &RequestOptions,
    ) -> Result<RawHttpResponse, DebridError> {
        let mut merged = opts.clone();
        merged
            .headers
            .push(("Accept".to_string(), "application/json".to_string()));
        if let Some(content_type) = content_type {
            merged
                .headers
                .push(("Content-Type".to_string(), content_type.to_string()));
        }
        self.http
            .request_raw(method, url, &merged, body, false)
            .await
            .map_err(|err| self.transport_error(err))
    }

    fn transport_error(&self, err: HttpError) -> DebridError {
        match err {
            HttpError::Timeout => DebridError::Timeout,
            HttpError::TooLarge { .. } => DebridError::TooLarge,
            HttpError::Status(status) => status_error(status, &[]),
            other => DebridError::Transport(self.sanitize(&other.to_string())),
        }
    }

    fn ensure_ok(&self, raw: &RawHttpResponse) -> Result<(), DebridError> {
        if (200..300).contains(&raw.status) {
            Ok(())
        } else {
            Err(status_error(raw.status, &raw.headers))
        }
    }

    fn parse_json(&self, raw: &RawHttpResponse) -> Result<Value, DebridError> {
        self.ensure_ok(raw)?;
        serde_json::from_str(&raw.body).map_err(|_| DebridError::Malformed)
    }

    /// Torbox envelope (`{success, data, error, detail}`): 2xx
    /// with `success == false` is a provider error carrying the
    /// sanitized `error`/`detail` message; missing `data` is
    /// malformed.
    fn torbox_data<T: serde::de::DeserializeOwned>(
        &self,
        raw: &RawHttpResponse,
    ) -> Result<T, DebridError> {
        self.ensure_ok(raw)?;
        let env: TorBoxEnvelope<T> =
            serde_json::from_str(&raw.body).map_err(|_| DebridError::Malformed)?;
        if env.success == Some(false) {
            return Err(self.provider_error(env.error.or(env.detail), "torbox request failed"));
        }
        env.data.ok_or(DebridError::Malformed)
    }

    /// Premiumize envelope (`{status, message, …}`): anything
    /// other than `status == "success"` (case-insensitive) is a
    /// provider error; a missing status is malformed.
    fn premiumize_value(&self, raw: &RawHttpResponse) -> Result<Value, DebridError> {
        let value = self.parse_json(raw)?;
        match value.get("status").and_then(Value::as_str) {
            Some(status) if status.eq_ignore_ascii_case("success") => Ok(value),
            Some(_) => {
                let message = value
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                Err(self.provider_error(message, "premiumize request failed"))
            }
            None => Err(DebridError::Malformed),
        }
    }

    /// RealDebrid flat bodies: a non-empty `error` string on a 2xx
    /// response is a provider error.
    fn realdebrid_value(&self, raw: &RawHttpResponse) -> Result<Value, DebridError> {
        let value = self.parse_json(raw)?;
        if let Some(message) = value.get("error").and_then(Value::as_str) {
            if !message.trim().is_empty() {
                return Err(self.provider_error(Some(message.to_string()), "realdebrid request failed"));
            }
        }
        Ok(value)
    }
}

impl<H: std::fmt::Debug> std::fmt::Debug for ProviderCore<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderCore")
            .field("http", &self.http)
            .field("api_key", &"***")
            .field("mutation_gate", &"live")
            .finish()
    }
}

#[derive(Deserialize)]
struct TorBoxEnvelope<T> {
    success: Option<bool>,
    data: Option<T>,
    error: Option<String>,
    detail: Option<String>,
}

/// Tolerant field extraction from provider JSON objects (Kotlin
/// decodes with `ignoreUnknownKeys` and nullable fields; ids may
/// be numbers or strings).
/// Hash-list normalization shared by the cache checks (Kotlin:
/// trim/lowercase, blanks dropped, distinct, order preserved).
fn normalize_hash_list(hashes: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for hash in hashes {
        let hash = hash.trim().to_lowercase();
        if !hash.is_empty() && seen.insert(hash.clone()) {
            normalized.push(hash);
        }
    }
    normalized
}

/// Kotlin `JsonElement.asLongOrNull`: integral JSON number, else
/// string content parsed as a long (no trimming, like Kotlin).
fn json_element_long(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|s| s.parse::<i64>().ok()))
}

fn value_str(value: &Value, key: &str) -> Option<String> {
    match value.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn value_i64(value: &Value, key: &str) -> Option<i64> {
    match value.get(key) {
        Some(v) => v
            .as_i64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok())),
        None => None,
    }
}

/// `application/x-www-form-urlencoded` encoding (Premiumize form
/// posts): unreserved kept, space → `+`, everything else `%XX`.
/// `application/x-www-form-urlencoded` body from ordered fields
/// (Kotlin `formRequestWithoutAuth` field-list encoding).
fn form_fields_body(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Java `String.hashCode` (Kotlin `magnet.hashCode()`): wrapping
/// `31 * h + utf16_unit`. Used only for the multipart boundary,
/// mirroring Kotlin's `NuvioDebrid<hash>` naming.
fn java_hash_code(value: &str) -> i32 {
    let mut h: i32 = 0;
    for unit in value.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    h
}

/// Kotlin `multipartFormBody` shape.
fn multipart_body(boundary: &str, fields: &[(&str, &str)]) -> Vec<u8> {
    let mut out = String::new();
    for (name, value) in fields {
        out.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        ));
    }
    out.push_str(&format!("--{boundary}--\r\n"));
    out.into_bytes()
}

fn query_string(pairs: &[(&str, Option<&str>)]) -> String {
    pairs
        .iter()
        .filter_map(|(name, value)| {
            value.map(|v| format!("{}={}", percent_encode(name), percent_encode(v)))
        })
        .collect::<Vec<_>>()
        .join("&")
}

// ---------------------------------------------------------------------
// Torbox
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TorBoxCloudKind {
    Torrents,
    Usenet,
    WebDownloads,
}

impl TorBoxCloudKind {
    fn path_segment(self) -> &'static str {
        match self {
            Self::Torrents => "torrents",
            Self::Usenet => "usenet",
            Self::WebDownloads => "webdl",
        }
    }

    fn id_param(self) -> &'static str {
        match self {
            Self::Torrents => "torrent_id",
            Self::Usenet => "usenet_id",
            Self::WebDownloads => "web_id",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorBoxAccountInfo {
    pub id: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorBoxFileInfo {
    pub id: String,
    pub name: String,
    pub short_name: Option<String>,
    pub absolute_path: Option<String>,
    pub mime_type: Option<String>,
    pub size: i64,
}

impl TorBoxFileInfo {
    /// Kotlin `TorboxTorrentFileDto.displayName()`: first non-blank
    /// of name / short_name / absolute_path.
    pub fn display_name(&self) -> String {
        for candidate in [
            Some(self.name.as_str()),
            self.short_name.as_deref(),
            self.absolute_path.as_deref(),
        ] {
            if let Some(c) = candidate {
                if !c.trim().is_empty() {
                    return c.to_string();
                }
            }
        }
        String::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorBoxTorrentInfo {
    pub id: String,
    pub hash: Option<String>,
    pub name: Option<String>,
    pub files: Vec<TorBoxFileInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorBoxCloudItem {
    pub id: String,
    pub hash: Option<String>,
    pub name: Option<String>,
    pub size: Option<i64>,
}

/// Torbox read-only client (design §3.3 rows #3, #4, #6–#12;
/// mutating #5 gated live (step 4)).
pub struct TorboxApiClient<H> {
    core: ProviderCore<H>,
}

impl<H: HttpClient> TorboxApiClient<H> {
    pub fn new(http: H, api_key: impl Into<String>, gate: Arc<dyn MutationGate>) -> Self {
        Self {
            core: ProviderCore::new(http, api_key, gate),
        }
    }

    pub fn has_api_key(&self) -> bool {
        self.core.has_api_key()
    }

    pub fn key_fingerprint(&self) -> String {
        self.core.api_key_fingerprint()
    }

    /// `GET /v1/api/user/me` (#3).
    pub async fn validate_api_key(&self) -> Result<TorBoxAccountInfo, DebridError> {
        let url = format!("{TORBOX_BASE}/v1/api/user/me");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let data: Value = self.core.torbox_data(&raw)?;
        if !data.is_object() {
            return Err(DebridError::Malformed);
        }
        Ok(TorBoxAccountInfo {
            id: value_str(&data, "id"),
            email: value_str(&data, "email"),
        })
    }

    /// `POST /v1/api/torrents/checkcached?format=object` (#4).
    /// Hashes are normalized like Kotlin (trim/lowercase/distinct,
    /// blanks dropped); an empty normalized list returns empty
    /// without any HTTP call. Returns the cached subset in input
    /// order.
    pub async fn check_cached(&self, hashes: &[String]) -> Result<Vec<String>, DebridError> {
        let mut seen = std::collections::HashSet::new();
        let mut normalized: Vec<String> = Vec::new();
        for hash in hashes {
            let hash = hash.trim().to_lowercase();
            if !hash.is_empty() && seen.insert(hash.clone()) {
                normalized.push(hash);
            }
        }
        if normalized.is_empty() {
            return Ok(Vec::new());
        }
        let body = serde_json::json!({ "hashes": normalized }).to_string();
        let url = format!("{TORBOX_BASE}/v1/api/torrents/checkcached?format=object");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw("POST", &url, Some(body.as_bytes()), Some("application/json"), &opts)
            .await?;
        let data: Value = self.core.torbox_data(&raw)?;
        let Some(map) = data.as_object() else {
            return Err(DebridError::Malformed);
        };
        Ok(normalized
            .into_iter()
            .filter(|hash| map.contains_key(hash))
            .collect())
    }

    /// Item-returning variant of `check_cached` for the
    /// availability service (Kotlin `LocalDebridService`
    /// `TorboxCachedItemDto` map): keyed by lowercased hash with
    /// name/size. Empty normalized input returns an empty map
    /// without HTTP.
    pub async fn check_cached_items(
        &self,
        hashes: &[String],
    ) -> Result<BTreeMap<String, TorBoxCachedItem>, DebridError> {
        let normalized = normalize_hash_list(hashes);
        if normalized.is_empty() {
            return Ok(BTreeMap::new());
        }
        let body = serde_json::json!({ "hashes": normalized }).to_string();
        let url = format!("{TORBOX_BASE}/v1/api/torrents/checkcached?format=object");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/json"),
                &opts,
            )
            .await?;
        let data: Value = self.core.torbox_data(&raw)?;
        let Some(map) = data.as_object() else {
            return Err(DebridError::Malformed);
        };
        let mut out = BTreeMap::new();
        for (key, value) in map {
            if !value.is_object() {
                return Err(DebridError::Malformed);
            }
            out.insert(
                key.to_lowercase(),
                TorBoxCachedItem {
                    name: value_str(value, "name"),
                    size: value_i64(value, "size"),
                },
            );
        }
        Ok(out)
    }

    /// `GET /v1/api/torrents/mylist?id=&bypass_cache=true` (#6).
    pub async fn torrent_info(&self, id: i64) -> Result<TorBoxTorrentInfo, DebridError> {
        let query = query_string(&[("id", Some(id.to_string().as_str())), ("bypass_cache", Some("true"))]);
        let url = format!("{TORBOX_BASE}/v1/api/torrents/mylist?{query}");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let data: Value = self.core.torbox_data(&raw)?;
        if !data.is_object() {
            return Err(DebridError::Malformed);
        }
        let files = data
            .get("files")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|f| f.is_object())
                    .map(|f| TorBoxFileInfo {
                        id: value_str(f, "id").unwrap_or_default(),
                        name: value_str(f, "name").unwrap_or_default(),
                        short_name: value_str(f, "short_name"),
                        absolute_path: value_str(f, "absolute_path"),
                        mime_type: value_str(f, "mimetype"),
                        size: value_i64(f, "size").unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(TorBoxTorrentInfo {
            id: value_str(&data, "id").unwrap_or_default(),
            hash: value_str(&data, "hash"),
            name: value_str(&data, "name"),
            files,
        })
    }

    /// Paged cloud listing (`GET /v1/api/{torrents|usenet|webdl}/mylist`,
    /// #7–#9): Kotlin `fetchTorboxCloudPages` port — offset/limit=100,
    /// limit halves (same offset retried) only when the response was
    /// locally truncated, stops on a short page.
    pub async fn list_cloud(&self, kind: TorBoxCloudKind) -> Result<Vec<TorBoxCloudItem>, DebridError> {
        let mut items = Vec::new();
        let mut offset = 0usize;
        let mut limit = CLOUD_PAGE_LIMIT;
        loop {
            let url = format!(
                "{TORBOX_BASE}/v1/api/{}/mylist?offset={offset}&limit={limit}",
                kind.path_segment()
            );
            let opts = RequestOptions::new(LIST_TIMEOUT).with_max_bytes(TEXT_MAX_BYTES);
            let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
            if (200..300).contains(&raw.status) && raw.body.ends_with("\n...[truncated]") {
                if limit <= 1 {
                    return Err(DebridError::Provider(
                        "torbox cloud item exceeds the response size limit".to_string(),
                    ));
                }
                limit = (limit / 2).max(1);
                continue;
            }
            let data: Value = self.core.torbox_data(&raw)?;
            let Some(page) = data.as_array() else {
                return Err(DebridError::Malformed);
            };
            let page_len = page.len();
            items.extend(page.iter().filter(|v| v.is_object()).map(|v| TorBoxCloudItem {
                id: value_str(v, "id").unwrap_or_default(),
                hash: value_str(v, "hash"),
                name: value_str(v, "name"),
                size: value_i64(v, "size"),
            }));
            if page_len < limit {
                return Ok(items);
            }
            offset += page_len;
        }
    }

    /// `GET /v1/api/{kind}/requestdl?token=&…&redirect=false`
    /// (#10–#12): mints a download link for content already in the
    /// account. Read-only — the link is minted, never fetched, and
    /// `redirect=false` keeps the token-bearing request on
    /// `api.torbox.app` (the raw send also refuses redirects).
    pub async fn mint_download_link(
        &self,
        kind: TorBoxCloudKind,
        id: &str,
        file_id: Option<&str>,
    ) -> Result<String, DebridError> {
        let query = query_string(&[
            ("token", Some(self.core.api_key.as_str())),
            (kind.id_param(), Some(id)),
            ("file_id", file_id),
            ("zip_link", Some("false")),
            ("redirect", Some("false")),
            ("append_name", Some("false")),
        ]);
        let url = format!(
            "{TORBOX_BASE}/v1/api/{}/requestdl?{query}",
            kind.path_segment()
        );
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let data: String = self.core.torbox_data(&raw)?;
        if data.trim().is_empty() {
            return Err(DebridError::Malformed);
        }
        Ok(data)
    }

    /// `POST /v1/api/torrents/createtorrent` (#5, mutating):
    /// multipart magnet add with `add_only_if_cached=true`,
    /// `allow_zip=false` (Kotlin verbatim). Gate-checked first;
    /// a 409 surfaces as [`DebridError::HttpStatus`]`(409)` for
    /// the resolver's `NotCached` mapping.
    pub async fn create_torrent(&self, magnet: &str) -> Result<CreatedTorrent, DebridError> {
        self.core.require_account_mutations().await?;
        let boundary = format!("NuvioDebrid{}", java_hash_code(magnet) as u32);
        let body = multipart_body(
            &boundary,
            &[
                ("magnet", magnet),
                ("add_only_if_cached", "true"),
                ("allow_zip", "false"),
            ],
        );
        let url = format!("{TORBOX_BASE}/v1/api/torrents/createtorrent");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw(
                "POST",
                &url,
                Some(&body),
                Some(&format!("multipart/form-data; boundary={boundary}")),
                &opts,
            )
            .await?;
        let data: Value = self.core.torbox_data(&raw)?;
        let torrent_id = value_str(&data, "torrent_id")
            .or_else(|| value_str(&data, "id"))
            .filter(|s| !s.trim().is_empty())
            .ok_or(DebridError::Malformed)?;
        Ok(CreatedTorrent::new("torbox", torrent_id, true))
    }

    /// Duplicate check (#7 read-only): find a torrent already in
    /// the account by infohash. Used after a create timeout —
    /// the caller must check here before ever retrying an add.
    pub async fn find_torrent_by_hash(&self, hash: &str) -> Result<Option<String>, DebridError> {
        let hash = hash.trim().to_lowercase();
        if hash.is_empty() {
            return Ok(None);
        }
        let items = self.list_cloud(TorBoxCloudKind::Torrents).await?;
        Ok(items
            .into_iter()
            .find(|item| {
                item.hash
                    .as_deref()
                    .map(|h| h.trim().eq_ignore_ascii_case(&hash))
                    .unwrap_or(false)
            })
            .map(|item| item.id))
    }
}

impl<H: std::fmt::Debug> std::fmt::Debug for TorboxApiClient<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TorboxApiClient")
            .field("core", &self.core)
            .finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------------

/// One cached-hash detail (`TorboxCachedItemDto`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorBoxCachedItem {
    pub name: Option<String>,
    pub size: Option<i64>,
}

/// TorBox device-start payload (`TorboxDeviceAuthorizationDto`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, Default)]
pub struct TorBoxDeviceStart {
    #[serde(default, rename = "device_code")]
    pub device_code: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default, rename = "verification_url")]
    pub verification_url: Option<String>,
    #[serde(default, rename = "friendly_verification_url")]
    pub friendly_verification_url: Option<String>,
    #[serde(default)]
    pub interval: Option<i64>,
    #[serde(default, rename = "expires_at")]
    pub expires_at: Option<String>,
}

/// Soft-parsed TorBox token response for the pure mapping in
/// `device_auth` (Kotlin `DebridApiResponse` shape). `raw_body`
/// is the provider response text; it is never surfaced in errors
/// unsanitized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorBoxDeviceTokenResponse {
    pub status: u16,
    pub success: Option<bool>,
    pub error: Option<String>,
    pub detail: Option<String>,
    pub access_token: Option<String>,
    pub raw_body: String,
}

impl<H: HttpClient> TorboxApiClient<H> {
    /// `GET /v1/api/user/auth/device/start?app=…` (§3.3 row #1,
    /// auth-exempt). Returns `Ok(None)` wherever Kotlin's provider
    /// layer returns null (non-2xx, `success == false`, missing
    /// data, undecodable body); transport failures are `Err`.
    pub async fn start_device_authorization(
        &self,
        app_name: &str,
    ) -> Result<Option<TorBoxDeviceStart>, DebridError> {
        let url = format!(
            "{TORBOX_BASE}/v1/api/user/auth/device/start?app={}",
            percent_encode(app_name)
        );
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw_unauthenticated("GET", &url, None, None, &opts)
            .await?;
        if !(200..300).contains(&raw.status) {
            return Ok(None);
        }
        let Ok(env) = serde_json::from_str::<TorBoxEnvelope<TorBoxDeviceStart>>(&raw.body) else {
            return Ok(None);
        };
        if env.success == Some(false) {
            return Ok(None);
        }
        Ok(env.data)
    }

    /// `POST /v1/api/user/auth/device/token` (§3.3 row #2,
    /// auth-exempt). Soft-parses the envelope (Kotlin keeps the
    /// raw response for message mapping); only transport failures
    /// are `Err`.
    pub async fn redeem_device_authorization_raw(
        &self,
        device_code: &str,
    ) -> Result<TorBoxDeviceTokenResponse, DebridError> {
        let url = format!("{TORBOX_BASE}/v1/api/user/auth/device/token");
        let body = serde_json::json!({ "device_code": device_code }).to_string();
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw_unauthenticated(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/json"),
                &opts,
            )
            .await?;
        Ok(parse_torbox_device_token_response(&raw))
    }
}

fn parse_torbox_device_token_response(raw: &RawHttpResponse) -> TorBoxDeviceTokenResponse {
    let value: Option<Value> = serde_json::from_str(&raw.body).ok();
    let access_token = value
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(|data| value_str(data, "access_token"));
    TorBoxDeviceTokenResponse {
        status: raw.status,
        success: value.as_ref().and_then(|v| v.get("success")).and_then(Value::as_bool),
        error: value.as_ref().and_then(|v| value_str(v, "error")),
        detail: value.as_ref().and_then(|v| value_str(v, "detail")),
        access_token,
        raw_body: raw.body.clone(),
    }
}

// Premiumize
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PremiumizeAccountInfo {
    pub customer_id: Option<String>,
    pub premium_until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PremiumizeCloudItem {
    pub id: Option<String>,
    pub name: Option<String>,
    pub path: Option<String>,
    pub size: Option<i64>,
    pub mime_type: Option<String>,
    pub link: Option<String>,
    pub folder_id: Option<String>,
}

fn premiumize_item(value: &Value) -> PremiumizeCloudItem {
    PremiumizeCloudItem {
        id: value_str(value, "id"),
        name: value_str(value, "name"),
        path: value_str(value, "path"),
        size: value_i64(value, "size"),
        mime_type: value_str(value, "mime_type"),
        link: value_str(value, "link"),
        folder_id: value_str(value, "folder_id"),
    }
}

/// Premiumize read-only client (design §3.3 rows #15–#17, #19;
/// mutating #18 gated live (step 4)).
pub struct PremiumizeApiClient<H> {
    core: ProviderCore<H>,
}

impl<H: HttpClient> PremiumizeApiClient<H> {
    pub fn new(http: H, api_key: impl Into<String>, gate: Arc<dyn MutationGate>) -> Self {
        Self {
            core: ProviderCore::new(http, api_key, gate),
        }
    }

    pub fn has_api_key(&self) -> bool {
        self.core.has_api_key()
    }

    pub fn key_fingerprint(&self) -> String {
        self.core.api_key_fingerprint()
    }

    /// `GET /api/account/info` (#15).
    pub async fn validate_api_key(&self) -> Result<PremiumizeAccountInfo, DebridError> {
        let url = format!("{PREMIUMIZE_BASE}/api/account/info");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let value = self.core.premiumize_value(&raw)?;
        Ok(PremiumizeAccountInfo {
            customer_id: value_str(&value, "customer_id"),
            premium_until: value_i64(&value, "premium_until"),
        })
    }

    /// `GET /api/item/listall` (#16).
    pub async fn list_all_items(&self) -> Result<Vec<PremiumizeCloudItem>, DebridError> {
        let url = format!("{PREMIUMIZE_BASE}/api/item/listall");
        let opts = RequestOptions::new(LIST_TIMEOUT).with_max_bytes(TEXT_MAX_BYTES);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let value = self.core.premiumize_value(&raw)?;
        match value.get("files") {
            None => Ok(Vec::new()),
            Some(Value::Array(files)) => Ok(files.iter().filter(|f| f.is_object()).map(premiumize_item).collect()),
            Some(_) => Err(DebridError::Malformed),
        }
    }

    /// `GET /api/item/details?id=` (#17): flat item object.
    pub async fn item_details(&self, item_id: &str) -> Result<PremiumizeCloudItem, DebridError> {
        let query = query_string(&[("id", Some(item_id))]);
        let url = format!("{PREMIUMIZE_BASE}/api/item/details?{query}");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let value = self.core.premiumize_value(&raw)?;
        Ok(premiumize_item(&value))
    }

    /// `POST /api/cache/check` with `items[]` form fields (#19,
    /// read-only POST query). Items are trimmed/blanks-dropped
    /// like Kotlin (no dedupe); an empty list returns empty
    /// without any HTTP call. Returns the per-item cached flags
    /// aligned with the normalized input.
    pub async fn check_cache(&self, items: &[String]) -> Result<Vec<bool>, DebridError> {
        let normalized: Vec<&str> = items
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if normalized.is_empty() {
            return Ok(Vec::new());
        }
        let body = normalized
            .iter()
            .map(|item| format!("{}={}", form_encode("items[]"), form_encode(item)))
            .collect::<Vec<_>>()
            .join("&");
        let url = format!("{PREMIUMIZE_BASE}/api/cache/check");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/x-www-form-urlencoded"),
                &opts,
            )
            .await?;
        let value = self.core.premiumize_value(&raw)?;
        match value.get("response") {
            Some(Value::Array(flags)) => {
                Ok(flags.iter().map(|f| f.as_bool().unwrap_or(false)).collect())
            }
            _ => Err(DebridError::Malformed),
        }
    }

    /// Item-returning variant of `check_cache` for the
    /// availability service: positional (cached, filename,
    /// filesize) rows aligned with the trimmed/non-blank input
    /// (Kotlin `PremiumizeCacheCheckDto` arrays). Empty input
    /// returns empty without HTTP.
    pub async fn check_cache_items(
        &self,
        items: &[String],
    ) -> Result<Vec<PremiumizeCacheItem>, DebridError> {
        let normalized: Vec<&str> = items
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if normalized.is_empty() {
            return Ok(Vec::new());
        }
        let body = normalized
            .iter()
            .map(|item| format!("{}={}", form_encode("items[]"), form_encode(item)))
            .collect::<Vec<_>>()
            .join("&");
        let url = format!("{PREMIUMIZE_BASE}/api/cache/check");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/x-www-form-urlencoded"),
                &opts,
            )
            .await?;
        let value = self.core.premiumize_value(&raw)?;
        let flags = match value.get("response") {
            Some(Value::Array(flags)) => flags,
            _ => return Err(DebridError::Malformed),
        };
        let filenames = value.get("filename").and_then(Value::as_array);
        let filesizes = value.get("filesize").and_then(Value::as_array);
        Ok(flags
            .iter()
            .enumerate()
            .map(|(index, flag)| PremiumizeCacheItem {
                cached: flag.as_bool() == Some(true),
                filename: filenames
                    .and_then(|arr| arr.get(index))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                filesize: filesizes
                    .and_then(|arr| arr.get(index))
                    .and_then(json_element_long),
            })
            .collect())
    }

    /// `POST /api/transfer/directdl` (#18, mutating): creates the
    /// transfer server-side when uncached — gate-checked first,
    /// so link minting that needs an account change is blocked
    /// while the gate is off. A `status: "error"` envelope keeps
    /// its `message` + `code` in the provider error so the
    /// resolver can apply Kotlin's cache-miss → `NotCached` rule.
    pub async fn direct_download(
        &self,
        source: &str,
    ) -> Result<Vec<PremiumizeDirectFile>, DebridError> {
        self.core.require_account_mutations().await?;
        let body = format!("{}={}", form_encode("src"), form_encode(source));
        let url = format!("{PREMIUMIZE_BASE}/api/transfer/directdl");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/x-www-form-urlencoded"),
                &opts,
            )
            .await?;
        self.core.ensure_ok(&raw)?;
        let value: Value =
            serde_json::from_str(&raw.body).map_err(|_| DebridError::Malformed)?;
        match value.get("status").and_then(Value::as_str) {
            Some(status) if status.eq_ignore_ascii_case("success") => {
                match value.get("content") {
                    None => Ok(Vec::new()),
                    Some(Value::Array(files)) => Ok(files
                        .iter()
                        .filter(|f| f.is_object())
                        .map(|f| PremiumizeDirectFile {
                            path: value_str(f, "path"),
                            size: value_i64(f, "size"),
                            link: value_str(f, "link"),
                        })
                        .collect()),
                    Some(_) => Err(DebridError::Malformed),
                }
            }
            Some(_) => {
                let mut parts: Vec<String> = Vec::new();
                for key in ["message", "code"] {
                    if let Some(part) = value.get(key).and_then(Value::as_str) {
                        if !part.trim().is_empty() {
                            parts.push(part.to_string());
                        }
                    }
                }
                Err(self.core.provider_error(
                    Some(parts.join(" ")),
                    "premiumize direct download failed",
                ))
            }
            None => Err(DebridError::Malformed),
        }
    }
}

/// One file of a Premiumize `directdl` response (`content[]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PremiumizeDirectFile {
    pub path: Option<String>,
    pub size: Option<i64>,
    pub link: Option<String>,
}

impl PremiumizeDirectFile {
    /// File name from `path` (Kotlin `displayName()` uses the
    /// trailing path segment for direct-download files).
    pub fn display_name(&self) -> Option<String> {
        self.path
            .as_deref()
            .map(|p| p.rsplit('/').next().unwrap_or(p).trim().to_string())
            .filter(|s| !s.is_empty())
    }
}

impl<H: std::fmt::Debug> std::fmt::Debug for PremiumizeApiClient<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PremiumizeApiClient")
            .field("core", &self.core)
            .finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------------

/// One cache-check row (`PremiumizeCacheCheckDto` positional
/// arrays zipped by the availability service).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PremiumizeCacheItem {
    pub cached: bool,
    pub filename: Option<String>,
    pub filesize: Option<i64>,
}

/// Premiumize device-start payload (`PremiumizeDeviceAuthorizationDto`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PremiumizeDeviceStart {
    pub device_code: Option<String>,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub verification_uri_complete: Option<String>,
    pub expires_in: Option<i64>,
    pub interval: Option<i64>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// Soft-parsed Premiumize token response for the pure mapping in
/// `device_auth` (Kotlin `DebridApiResponse<PremiumizeDeviceTokenDto>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PremiumizeDeviceTokenResponse {
    pub status: u16,
    pub access_token: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
    pub raw_body: String,
}

impl<H: HttpClient> PremiumizeApiClient<H> {
    /// `POST /token` with `response_type=device_code` (§3.3 row
    /// #13, auth-exempt). `Ok(None)` on non-2xx/undecodable body
    /// (Kotlin's `fromResponse` returns null there); field-level
    /// validation lives in `device_auth`.
    pub async fn start_device_authorization(
        &self,
        client_id: &str,
    ) -> Result<Option<PremiumizeDeviceStart>, DebridError> {
        let url = format!("{PREMIUMIZE_BASE}/token");
        let body = form_fields_body(&[
            ("response_type", "device_code"),
            ("client_id", client_id),
        ]);
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw_unauthenticated(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/x-www-form-urlencoded"),
                &opts,
            )
            .await?;
        if !(200..300).contains(&raw.status) {
            return Ok(None);
        }
        let Ok(value) = serde_json::from_str::<Value>(&raw.body) else {
            return Ok(None);
        };
        if !value.is_object() {
            return Ok(None);
        }
        Ok(Some(PremiumizeDeviceStart {
            device_code: value_str(&value, "device_code"),
            user_code: value_str(&value, "user_code"),
            verification_uri: value_str(&value, "verification_uri"),
            verification_uri_complete: value_str(&value, "verification_uri_complete"),
            expires_in: value_i64(&value, "expires_in"),
            interval: value_i64(&value, "interval"),
            error: value_str(&value, "error"),
            error_description: value_str(&value, "error_description"),
        }))
    }

    /// `POST /token` with `grant_type=device_code` (§3.3 row #14,
    /// auth-exempt). Soft-parses the token payload; only transport
    /// failures are `Err`.
    pub async fn redeem_device_authorization_raw(
        &self,
        client_id: &str,
        device_code: &str,
    ) -> Result<PremiumizeDeviceTokenResponse, DebridError> {
        let url = format!("{PREMIUMIZE_BASE}/token");
        let body = form_fields_body(&[
            ("grant_type", "device_code"),
            ("code", device_code),
            ("client_id", client_id),
        ]);
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw_unauthenticated(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/x-www-form-urlencoded"),
                &opts,
            )
            .await?;
        Ok(parse_premiumize_device_token_response(&raw))
    }
}

fn parse_premiumize_device_token_response(raw: &RawHttpResponse) -> PremiumizeDeviceTokenResponse {
    let value: Option<Value> = serde_json::from_str(&raw.body).ok();
    PremiumizeDeviceTokenResponse {
        status: raw.status,
        access_token: value.as_ref().and_then(|v| value_str(v, "access_token")),
        error: value.as_ref().and_then(|v| value_str(v, "error")),
        error_description: value.as_ref().and_then(|v| value_str(v, "error_description")),
        raw_body: raw.body.clone(),
    }
}

// RealDebrid
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealDebridAccountInfo {
    pub id: Option<String>,
    pub username: Option<String>,
    pub email: Option<String>,
    pub account_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealDebridFileInfo {
    pub id: i64,
    pub path: String,
    pub bytes: i64,
    pub selected: bool,
}

impl RealDebridFileInfo {
    /// Kotlin `RealDebridTorrentFileDto.displayName()`:
    /// substringAfterLast('/'), falling back to the whole path.
    pub fn display_name(&self) -> String {
        let tail = self.path.rsplit('/').next().unwrap_or(&self.path);
        if tail.trim().is_empty() {
            self.path.clone()
        } else {
            tail.to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealDebridTorrentInfo {
    pub id: String,
    pub filename: Option<String>,
    pub hash: Option<String>,
    pub status: Option<String>,
    pub files: Vec<RealDebridFileInfo>,
    /// Host links from the info payload (first non-blank wins in
    /// the resolver's `firstDownloadLink`).
    pub links: Vec<String>,
}

/// RealDebrid read-only client (design §3.3 rows #20, #22;
/// mutating #21, #23, #24, #25 gated live (step 4)).
pub struct RealDebridApiClient<H> {
    core: ProviderCore<H>,
}

impl<H: HttpClient> RealDebridApiClient<H> {
    pub fn new(http: H, api_key: impl Into<String>, gate: Arc<dyn MutationGate>) -> Self {
        Self {
            core: ProviderCore::new(http, api_key, gate),
        }
    }

    pub fn has_api_key(&self) -> bool {
        self.core.has_api_key()
    }

    pub fn key_fingerprint(&self) -> String {
        self.core.api_key_fingerprint()
    }

    /// `GET /user` (#20).
    pub async fn validate_api_key(&self) -> Result<RealDebridAccountInfo, DebridError> {
        let url = format!("{REAL_DEBRID_BASE}/user");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let value = self.core.realdebrid_value(&raw)?;
        if !value.is_object() {
            return Err(DebridError::Malformed);
        }
        Ok(RealDebridAccountInfo {
            id: value_str(&value, "id"),
            username: value_str(&value, "username"),
            email: value_str(&value, "email"),
            account_type: value_str(&value, "type"),
        })
    }

    /// `GET /torrents/info/{id}` (#22).
    pub async fn torrent_info(&self, id: &str) -> Result<RealDebridTorrentInfo, DebridError> {
        let url = format!("{REAL_DEBRID_BASE}/torrents/info/{}", percent_encode(id));
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let value = self.core.realdebrid_value(&raw)?;
        if !value.is_object() {
            return Err(DebridError::Malformed);
        }
        let files = value
            .get("files")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|f| f.is_object())
                    .map(|f| RealDebridFileInfo {
                        id: value_i64(f, "id").unwrap_or(0),
                        path: value_str(f, "path").unwrap_or_default(),
                        bytes: value_i64(f, "bytes").unwrap_or(0),
                        selected: value_i64(f, "selected").unwrap_or(0) != 0,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let links = value
            .get("links")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Ok(RealDebridTorrentInfo {
            id: value_str(&value, "id").unwrap_or_default(),
            filename: value_str(&value, "filename"),
            hash: value_str(&value, "hash"),
            status: value_str(&value, "status"),
            files,
            links,
        })
    }

    /// `POST /torrents/addMagnet` (#21, mutating): gate-checked
    /// first. On success the returned [`CreatedTorrent`] is
    /// flow-created (the caller establishes ownership via the
    /// duplicate check before calling).
    pub async fn add_magnet(&self, magnet: &str) -> Result<CreatedTorrent, DebridError> {
        self.core.require_account_mutations().await?;
        let body = format!("{}={}", form_encode("magnet"), form_encode(magnet));
        let url = format!("{REAL_DEBRID_BASE}/torrents/addMagnet");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/x-www-form-urlencoded"),
                &opts,
            )
            .await?;
        let value = self.core.realdebrid_value(&raw)?;
        let torrent_id = value_str(&value, "id")
            .filter(|s| !s.trim().is_empty())
            .ok_or(DebridError::Malformed)?;
        Ok(CreatedTorrent::new("realdebrid", torrent_id, true))
    }

    /// `GET /torrents?offset=&limit=` (#26, read-only): one page
    /// of the account torrent list, for duplicate checks.
    pub async fn list_torrents(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<RealDebridListItem>, DebridError> {
        let url = format!("{REAL_DEBRID_BASE}/torrents?offset={offset}&limit={limit}");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("GET", &url, None, None, &opts).await?;
        let value = self.core.realdebrid_value(&raw)?;
        match value.as_array() {
            Some(items) => Ok(items
                .iter()
                .filter(|v| v.is_object())
                .map(|v| RealDebridListItem {
                    id: value_str(v, "id").unwrap_or_default(),
                    hash: value_str(v, "hash"),
                    status: value_str(v, "status"),
                })
                .collect()),
            None => Err(DebridError::Malformed),
        }
    }

    /// Duplicate check: find a torrent already in the account by
    /// infohash (bounded paging). Callers run this before adding
    /// and after an add timeout — never retry an add blindly.
    pub async fn find_torrent_by_hash(
        &self,
        hash: &str,
    ) -> Result<Option<RealDebridListItem>, DebridError> {
        let hash = hash.trim().to_lowercase();
        if hash.is_empty() {
            return Ok(None);
        }
        let mut offset = 0usize;
        for _ in 0..MAX_DUPLICATE_SEARCH_PAGES {
            let page = self.list_torrents(offset, DUPLICATE_SEARCH_PAGE).await?;
            if let Some(found) = page.iter().find(|item| {
                item.hash
                    .as_deref()
                    .map(|h| h.trim().eq_ignore_ascii_case(&hash))
                    .unwrap_or(false)
            }) {
                return Ok(Some(found.clone()));
            }
            if page.len() < DUPLICATE_SEARCH_PAGE {
                return Ok(None);
            }
            offset += page.len();
        }
        Ok(None)
    }

    /// `POST /torrents/selectFiles/{id}` (#23, mutating):
    /// gate-checked first. HTTP 202 (accepted) is a 2xx success.
    pub async fn select_files(&self, torrent_id: &str, files: &str) -> Result<(), DebridError> {
        self.core.require_account_mutations().await?;
        let body = format!("{}={}", form_encode("files"), form_encode(files));
        let url = format!(
            "{REAL_DEBRID_BASE}/torrents/selectFiles/{}",
            percent_encode(torrent_id)
        );
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/x-www-form-urlencoded"),
                &opts,
            )
            .await?;
        self.core.ensure_ok(&raw)?;
        Ok(())
    }

    /// `POST /unrestrict/link` (#24, mutating per Q3):
    /// gate-checked first — minting that needs an account change
    /// is blocked while the gate is off.
    pub async fn unrestrict_link(
        &self,
        link: &str,
    ) -> Result<RealDebridUnrestrict, DebridError> {
        self.core.require_account_mutations().await?;
        let body = format!("{}={}", form_encode("link"), form_encode(link));
        let url = format!("{REAL_DEBRID_BASE}/unrestrict/link");
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self
            .core
            .send_raw(
                "POST",
                &url,
                Some(body.as_bytes()),
                Some("application/x-www-form-urlencoded"),
                &opts,
            )
            .await?;
        let value = self.core.realdebrid_value(&raw)?;
        Ok(RealDebridUnrestrict {
            download: value_str(&value, "download"),
            link: value_str(&value, "link"),
            filename: value_str(&value, "filename"),
            filesize: value_i64(&value, "filesize"),
        })
    }

    /// `DELETE /torrents/delete/{id}` (#25, mutating): the §3.3
    /// cleanup delete. Gate-checked first, then ownership:
    /// refuses (`NotFlowCreated`, no HTTP) anything this flow did
    /// not create — pre-existing account torrents are never
    /// deleted. Accepts only [`CreatedTorrent`], never a raw ID.
    pub async fn delete_torrent(&self, created: &CreatedTorrent) -> Result<(), DebridError> {
        self.core.require_account_mutations().await?;
        if !created.is_flow_created() {
            return Err(DebridError::NotFlowCreated);
        }
        let url = format!(
            "{REAL_DEBRID_BASE}/torrents/delete/{}",
            percent_encode(created.torrent_id())
        );
        let opts = RequestOptions::new(QUERY_TIMEOUT);
        let raw = self.core.send_raw("DELETE", &url, None, None, &opts).await?;
        self.core.ensure_ok(&raw)?;
        Ok(())
    }
}

/// Page size / bound for duplicate searches (100 × 20 pages).
const DUPLICATE_SEARCH_PAGE: usize = 100;
const MAX_DUPLICATE_SEARCH_PAGES: usize = 20;

/// One entry of the RealDebrid torrent list (`GET /torrents`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealDebridListItem {
    pub id: String,
    pub hash: Option<String>,
    pub status: Option<String>,
}

/// Parsed `POST /unrestrict/link` response (fields the resolver
/// consumes; Kotlin DTO additionally has id/mimeType/host/…).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealDebridUnrestrict {
    pub download: Option<String>,
    pub link: Option<String>,
    pub filename: Option<String>,
    pub filesize: Option<i64>,
}

impl<H: std::fmt::Debug> std::fmt::Debug for RealDebridApiClient<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealDebridApiClient")
            .field("core", &self.core)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_net::{CannedResponse, MockHttpClient};
    use std::sync::Arc;

    const SENTINEL: &str = "SENTINEL-API-KEY-12345";

    fn assert_no_sentinel(err: &DebridError) {
        let rendered = format!("{err} | {err:?}");
        assert!(
            !rendered.contains(SENTINEL),
            "error must never leak the api key: {rendered}"
        );
    }

    #[test]
    fn form_encode_matches_kotlin_encode_form_value() {
        // Kotlin percentEncode(spaceAsPlus=true): unreserved kept
        // (no '*'), space -> '+', everything else %XX uppercase.
        assert_eq!(form_encode("a b*c/d?e&f=g"), "a+b%2Ac%2Fd%3Fe%26f%3Dg");
        assert_eq!(form_encode("AZaz09-_.~"), "AZaz09-_.~");
        assert_eq!(form_encode("café"), "caf%C3%A9");
    }

    #[test]
    fn path_segment_encoding_matches_kotlin() {
        assert_eq!(crate::percent_encode("a b*c/d?e"), "a%20b%2Ac%2Fd%3Fe");
        assert_eq!(crate::percent_encode("AZaz09-_.~"), "AZaz09-_.~");
    }

    fn deny() -> Arc<dyn MutationGate> {
        Arc::new(StaticMutationGate(false))
    }

    fn torbox(mock: Arc<MockHttpClient>) -> TorboxApiClient<Arc<MockHttpClient>> {
        TorboxApiClient::new(mock, SENTINEL, deny())
    }

    fn premiumize(mock: Arc<MockHttpClient>) -> PremiumizeApiClient<Arc<MockHttpClient>> {
        PremiumizeApiClient::new(mock, SENTINEL, deny())
    }

    fn realdebrid(mock: Arc<MockHttpClient>) -> RealDebridApiClient<Arc<MockHttpClient>> {
        RealDebridApiClient::new(mock, SENTINEL, deny())
    }

    #[test]
    fn endpoint_inventory_matches_design_classification() {
        assert_eq!(DEBRID_ENDPOINTS.len(), 26, "25 design rows + step-4 RD list (#26)");
        let mutating: Vec<&EndpointSpec> = DEBRID_ENDPOINTS.iter().filter(|e| e.mutating).collect();
        assert_eq!(mutating.len(), 10, "rows #1,#2,#5,#13,#14,#18,#21,#23,#24,#25");
        let exempt: Vec<&EndpointSpec> = DEBRID_ENDPOINTS.iter().filter(|e| e.auth_exempt).collect();
        assert_eq!(exempt.len(), 4, "device-auth rows #1,#2,#13,#14");
        assert!(exempt.iter().all(|e| e.mutating));
        // unrestrict/link (#24) is mutating per Q3, not auth-exempt.
        let unrestrict = DEBRID_ENDPOINTS
            .iter()
            .find(|e| e.path == "/unrestrict/link")
            .unwrap();
        assert!(unrestrict.mutating && !unrestrict.auth_exempt);
        // No (provider, method, path, kotlin_fn) duplicates.
        let mut seen = std::collections::HashSet::new();
        for e in DEBRID_ENDPOINTS {
            assert!(
                seen.insert((e.provider, e.method, e.path, e.kotlin_fn)),
                "duplicate inventory row {} {} {}",
                e.provider, e.method, e.path
            );
        }
    }

    /// Every request the read-only clients issued must match a
    /// non-mutating inventory row (path prefix, method-exact).
    fn assert_recorded_read_only(mock: &MockHttpClient) {
        for req in mock.requests() {
            let after_scheme = req.url.split("://").nth(1).unwrap_or(&req.url);
            let path = after_scheme
                .find('/')
                .map(|i| &after_scheme[i..])
                .unwrap_or("/");
            let path = path.split('?').next().unwrap_or(path);
            // Spec paths are relative to each provider base; the RD
            // base carries a `/rest/1.0` prefix, so match on
            // containment of the (placeholder-truncated) spec path.
            let matched = DEBRID_ENDPOINTS.iter().any(|e| {
                !e.mutating
                    && e.method == req.method
                    && path.contains(e.path.split('{').next().unwrap_or(e.path))
            });
            assert!(
                matched,
                "recorded request {} {} is not a read-only inventory endpoint",
                req.method, req.url
            );
        }
    }

    #[tokio::test]
    async fn torbox_validate_ok_sends_bearer_and_parses() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.torbox.app/v1/api/user/me",
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": {"id": 7, "email": "a@b.c"}}),
            ),
        );
        let info = torbox(mock.clone()).validate_api_key().await.unwrap();
        assert_eq!(info.id.as_deref(), Some("7"));
        assert_eq!(info.email.as_deref(), Some("a@b.c"));
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "GET");
        assert!(reqs[0]
            .headers
            .iter()
            .any(|(n, v)| n == "Authorization" && v == &format!("Bearer {SENTINEL}")));
        assert_recorded_read_only(&mock);
    }

    #[tokio::test]
    async fn torbox_validate_401_is_unauthorized_without_leak() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.torbox.app/v1/api/user/me",
            CannedResponse::text(401, &format!("bad key {SENTINEL}")),
        );
        let err = torbox(mock.clone()).validate_api_key().await.unwrap_err();
        assert!(matches!(err, DebridError::Unauthorized), "{err:?}");
        assert_no_sentinel(&err);
    }

    #[tokio::test]
    async fn torbox_validate_429_carries_retry_after() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.torbox.app/v1/api/user/me",
            CannedResponse::text(429, "slow down").header("Retry-After", "17"),
        );
        let err = torbox(mock.clone()).validate_api_key().await.unwrap_err();
        assert_eq!(
            err,
            DebridError::RateLimited {
                retry_after: Some(Duration::from_secs(17))
            }
        );
        assert_no_sentinel(&err);
    }

    #[tokio::test]
    async fn torbox_validate_timeout_is_typed() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.torbox.app/v1/api/user/me",
            CannedResponse::json(200, &serde_json::json!({"success": true, "data": {}}))
                .delay(Duration::from_secs(90)),
        );
        let err = torbox(mock.clone()).validate_api_key().await.unwrap_err();
        assert!(matches!(err, DebridError::Timeout), "{err:?}");
        assert_no_sentinel(&err);
    }

    #[tokio::test]
    async fn torbox_validate_malformed_body_is_typed_and_clean() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.torbox.app/v1/api/user/me",
            CannedResponse::text(200, &format!("garbage {SENTINEL}")),
        );
        let err = torbox(mock.clone()).validate_api_key().await.unwrap_err();
        assert!(matches!(err, DebridError::Malformed), "{err:?}");
        assert_no_sentinel(&err);
    }

    #[tokio::test]
    async fn torbox_envelope_failure_sanitizes_provider_message() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.torbox.app/v1/api/user/me",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": false,
                    "error": format!("key {SENTINEL} rejected at https://api.torbox.app/x?token={SENTINEL}")
                }),
            ),
        );
        let err = torbox(mock.clone()).validate_api_key().await.unwrap_err();
        assert!(matches!(err, DebridError::Provider(_)), "{err:?}");
        assert_no_sentinel(&err);
    }

    #[tokio::test]
    async fn torbox_check_cached_normalizes_and_filters() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/checkcached?format=object",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": true,
                    "data": {
                        "aaaa": [{"name": "f.mkv", "size": 1}],
                        "cccc": []
                    }
                }),
            ),
        );
        let hashes = vec![
            " AAAA ".to_string(),
            "bbbb".to_string(),
            "aaaa".to_string(),
            "".to_string(),
            "CCCC".to_string(),
        ];
        let cached = torbox(mock.clone()).check_cached(&hashes).await.unwrap();
        assert_eq!(cached, vec!["aaaa".to_string(), "cccc".to_string()]);
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "POST");
        assert_recorded_read_only(&mock);
    }

    #[tokio::test]
    async fn torbox_check_cached_empty_skips_http() {
        let mock = Arc::new(MockHttpClient::new());
        let cached = torbox(mock.clone())
            .check_cached(&[" ".to_string(), "".to_string()])
            .await
            .unwrap();
        assert!(cached.is_empty());
        assert!(mock.requests().is_empty(), "empty input must not call HTTP");
    }

    #[tokio::test]
    async fn torbox_torrent_info_parses_files() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.torbox.app/v1/api/torrents/mylist?id=42&bypass_cache=true",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": true,
                    "data": {
                        "id": 42,
                        "hash": "AB12",
                        "name": "Movie",
                        "files": [
                            {"id": 1, "name": "movie.mkv", "size": 100},
                            {"id": "2", "short_name": "movie.srt", "size": 5}
                        ]
                    }
                }),
            ),
        );
        let info = torbox(mock.clone()).torrent_info(42).await.unwrap();
        assert_eq!(info.id, "42");
        assert_eq!(info.hash.as_deref(), Some("AB12"));
        assert_eq!(info.files.len(), 2);
        assert_eq!(info.files[0].name, "movie.mkv");
        assert_eq!(info.files[1].id, "2");
        assert_recorded_read_only(&mock);
    }

    #[tokio::test]
    async fn torbox_cloud_listing_pages_until_short_page() {
        let mock = Arc::new(MockHttpClient::new());
        let page = |from: i64, count: i64| {
            let items: Vec<Value> = (from..from + count)
                .map(|i| serde_json::json!({"id": i, "name": format!("n{i}")}))
                .collect();
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": items}),
            )
        };
        mock.get(
            "https://api.torbox.app/v1/api/torrents/mylist?offset=0&limit=100",
            page(0, 100),
        );
        mock.get(
            "https://api.torbox.app/v1/api/torrents/mylist?offset=100&limit=100",
            page(100, 2),
        );
        let items = torbox(mock.clone())
            .list_cloud(TorBoxCloudKind::Torrents)
            .await
            .unwrap();
        assert_eq!(items.len(), 102);
        assert_eq!(items[101].id, "101");
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].url.contains("offset=0&limit=100"));
        assert!(reqs[1].url.contains("offset=100&limit=100"));
        assert_recorded_read_only(&mock);
    }

    #[tokio::test]
    async fn torbox_mint_link_uses_token_query_and_never_fetches() {
        let mock = Arc::new(MockHttpClient::new());
        let url = format!(
            "https://api.torbox.app/v1/api/torrents/requestdl?token={SENTINEL}&torrent_id=9&file_id=3&zip_link=false&redirect=false&append_name=false"
        );
        mock.get(
            &url,
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": "https://download.example/f"}),
            ),
        );
        let link = torbox(mock.clone())
            .mint_download_link(TorBoxCloudKind::Torrents, "9", Some("3"))
            .await
            .unwrap();
        assert_eq!(link, "https://download.example/f");
        assert_eq!(mock.requests().len(), 1, "minting must not fetch the link");
        assert_recorded_read_only(&mock);
    }

    #[tokio::test]
    async fn torbox_mint_link_redirect_is_refused_not_followed() {
        let mock = Arc::new(MockHttpClient::new());
        let url = format!(
            "https://api.torbox.app/v1/api/usenet/requestdl?token={SENTINEL}&usenet_id=5&zip_link=false&redirect=false&append_name=false"
        );
        mock.get(
            &url,
            CannedResponse::text(302, "").header("Location", "https://evil.example/steal"),
        );
        let err = torbox(mock.clone())
            .mint_download_link(TorBoxCloudKind::Usenet, "5", None)
            .await
            .unwrap_err();
        assert!(matches!(err, DebridError::Redirect), "{err:?}");
        assert_no_sentinel(&err);
        assert_eq!(
            mock.requests().len(),
            1,
            "redirect must not be followed (no token forwarded cross-host)"
        );
    }

    #[tokio::test]
    async fn torbox_mint_link_401_error_has_no_token() {
        let mock = Arc::new(MockHttpClient::new());
        let url = format!(
            "https://api.torbox.app/v1/api/webdl/requestdl?token={SENTINEL}&web_id=5&zip_link=false&redirect=false&append_name=false"
        );
        mock.get(&url, CannedResponse::text(401, "unauthorized"));
        let err = torbox(mock.clone())
            .mint_download_link(TorBoxCloudKind::WebDownloads, "5", None)
            .await
            .unwrap_err();
        assert!(matches!(err, DebridError::Unauthorized), "{err:?}");
        assert_no_sentinel(&err);
    }

    #[tokio::test]
    async fn premiumize_validate_and_envelope_error() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://www.premiumize.me/api/account/info",
            CannedResponse::json(
                200,
                &serde_json::json!({"status": "success", "customer_id": "cust1", "premium_until": 1893456000}),
            ),
        );
        let info = premiumize(mock.clone()).validate_api_key().await.unwrap();
        assert_eq!(info.customer_id.as_deref(), Some("cust1"));
        assert_eq!(info.premium_until, Some(1893456000));
        assert_recorded_read_only(&mock);

        let mock2 = Arc::new(MockHttpClient::new());
        mock2.get(
            "https://www.premiumize.me/api/account/info",
            CannedResponse::json(
                200,
                &serde_json::json!({"status": "error", "message": format!("bad key {SENTINEL}")}),
            ),
        );
        let err = premiumize(mock2.clone()).validate_api_key().await.unwrap_err();
        assert!(matches!(err, DebridError::Provider(_)), "{err:?}");
        assert_no_sentinel(&err);
    }

    #[tokio::test]
    async fn premiumize_cloud_and_details_parse() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://www.premiumize.me/api/item/listall",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "status": "success",
                    "files": [
                        {"id": "i1", "name": "a.mkv", "path": "/a.mkv", "size": 10, "mime_type": "video/x-matroska", "link": "https://pm.example/a"}
                    ]
                }),
            ),
        );
        mock.get(
            "https://www.premiumize.me/api/item/details?id=i1",
            CannedResponse::json(
                200,
                &serde_json::json!({"status": "success", "id": "i1", "name": "a.mkv", "folder_id": "f0"}),
            ),
        );
        let client = premiumize(mock.clone());
        let items = client.list_all_items().await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name.as_deref(), Some("a.mkv"));
        let details = client.item_details("i1").await.unwrap();
        assert_eq!(details.folder_id.as_deref(), Some("f0"));
        assert_recorded_read_only(&mock);
    }

    #[tokio::test]
    async fn premiumize_check_cache_aligns_flags_and_skips_empty() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://www.premiumize.me/api/cache/check",
            CannedResponse::json(
                200,
                &serde_json::json!({"status": "success", "response": [true, false, true]}),
            ),
        );
        let client = premiumize(mock.clone());
        let flags = client
            .check_cache(&[
                "magnet:a".to_string(),
                " ".to_string(),
                "magnet:b".to_string(),
                "magnet:c".to_string(),
            ])
            .await
            .unwrap();
        assert_eq!(flags, vec![true, false, true]);
        assert_recorded_read_only(&mock);

        let mock2 = Arc::new(MockHttpClient::new());
        let flags2 = premiumize(mock2.clone())
            .check_cache(&[" ".to_string()])
            .await
            .unwrap();
        assert!(flags2.is_empty());
        assert!(mock2.requests().is_empty(), "empty input must not call HTTP");
    }

    #[tokio::test]
    async fn realdebrid_validate_and_torrent_info_parse() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.real-debrid.com/rest/1.0/user",
            CannedResponse::json(
                200,
                &serde_json::json!({"id": 3, "username": "rduser", "email": "r@d.example", "type": "premium"}),
            ),
        );
        mock.get(
            "https://api.real-debrid.com/rest/1.0/torrents/info/X1",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "id": "X1",
                    "filename": "f.mkv",
                    "hash": "ab12",
                    "status": "downloaded",
                    "files": [
                        {"id": 1, "path": "/f.mkv", "bytes": 10, "selected": 1},
                        {"id": 2, "path": "/g.mkv", "bytes": 5, "selected": 0}
                    ]
                }),
            ),
        );
        let client = realdebrid(mock.clone());
        let info = client.validate_api_key().await.unwrap();
        assert_eq!(info.username.as_deref(), Some("rduser"));
        assert_eq!(info.account_type.as_deref(), Some("premium"));
        let torrent = client.torrent_info("X1").await.unwrap();
        assert_eq!(torrent.id, "X1");
        assert!(torrent.files[0].selected);
        assert!(!torrent.files[1].selected);
        assert_recorded_read_only(&mock);
    }

    #[tokio::test]
    async fn realdebrid_401_is_unauthorized() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.real-debrid.com/rest/1.0/user",
            CannedResponse::json(401, &serde_json::json!({"error": "bad_token", "error_code": 8})),
        );
        let err = realdebrid(mock.clone()).validate_api_key().await.unwrap_err();
        assert!(matches!(err, DebridError::Unauthorized), "{err:?}");
        assert_no_sentinel(&err);
    }

    /// §3.3 gate: with `allow_account_mutations` off, every
    /// mutating stub refuses before any HTTP — the recorder must
    /// stay empty. Link minting that needs an account change
    /// (Premiumize directdl, RealDebrid unrestrict) is included.
    #[tokio::test]
    async fn mutating_stubs_refuse_at_gate_off_with_zero_requests() {
        let mock = Arc::new(MockHttpClient::new());

        let err = torbox(mock.clone()).create_torrent("magnet:?xt=urn:btih:ab").await.unwrap_err();
        assert!(matches!(err, DebridError::MutationsDisabled), "{err:?}");

        let err = premiumize(mock.clone()).direct_download("magnet:?xt=urn:btih:ab").await.unwrap_err();
        assert!(matches!(err, DebridError::MutationsDisabled), "{err:?}");

        let rd = realdebrid(mock.clone());
        let err = rd.add_magnet("magnet:?xt=urn:btih:ab").await.unwrap_err();
        assert!(matches!(err, DebridError::MutationsDisabled), "{err:?}");
        let err = rd.select_files("X1", "1").await.unwrap_err();
        assert!(matches!(err, DebridError::MutationsDisabled), "{err:?}");
        let err = rd.unrestrict_link("https://host.example/file.mkv").await.unwrap_err();
        assert!(matches!(err, DebridError::MutationsDisabled), "{err:?}");
        let created = CreatedTorrent::new("realdebrid", "X1", true);
        let err = rd.delete_torrent(&created).await.unwrap_err();
        assert!(matches!(err, DebridError::MutationsDisabled), "{err:?}");

        assert!(
            mock.requests().is_empty(),
            "gate-off mutating calls must issue zero HTTP requests"
        );
    }

    /// With the gate on, mutating methods actually call the
    /// provider (step 4): unrestrict parses its response.
    #[tokio::test]
    async fn mutating_gate_on_unrestrict_parses_response() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.real-debrid.com/rest/1.0/unrestrict/link",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "download": "https://cdn.example/f.mkv",
                    "link": "https://host.example/f.mkv",
                    "filename": "f.mkv",
                    "filesize": 42
                }),
            ),
        );
        let rd = RealDebridApiClient::new(mock.clone(), SENTINEL, Arc::new(StaticMutationGate(true)));
        let out = rd.unrestrict_link("https://host.example/f.mkv").await.unwrap();
        assert_eq!(out.download.as_deref(), Some("https://cdn.example/f.mkv"));
        assert_eq!(out.filesize, Some(42));
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "POST");
    }

    /// Ownership: deleting a torrent this flow did not create is
    /// refused before any HTTP (even with the gate on).
    #[tokio::test]
    async fn delete_refuses_non_flow_created_torrent_without_http() {
        let mock = Arc::new(MockHttpClient::new());
        let rd = RealDebridApiClient::new(mock.clone(), SENTINEL, Arc::new(StaticMutationGate(true)));
        let foreign = CreatedTorrent::new("realdebrid", "PREEXISTING", false);
        let err = rd.delete_torrent(&foreign).await.unwrap_err();
        assert!(matches!(err, DebridError::NotFlowCreated), "{err:?}");
        assert!(mock.requests().is_empty(), "foreign delete must not call HTTP");
    }

    #[test]
    fn client_debug_never_shows_api_key() {
        let mock = Arc::new(MockHttpClient::new());
        for rendered in [
            format!("{:?}", torbox(mock.clone())),
            format!("{:?}", premiumize(mock.clone())),
            format!("{:?}", realdebrid(mock.clone())),
        ] {
            assert!(
                !rendered.contains(SENTINEL),
                "client Debug must redact the api key: {rendered}"
            );
            assert!(rendered.contains("***"), "redacted marker expected: {rendered}");
        }
    }
}
