//! Provider device authorization (Phase 5 step 6, design §3.8).
//! Ports the Kotlin provider layer (`DebridProviderApis.kt` device
//! sections + token-result mapping, settings-page pending-session
//! load/save/clear semantics):
//!
//! - TorBox: `GET /v1/api/user/auth/device/start?app=…` +
//!   `POST /v1/api/user/auth/device/token` (§3.3 rows #1/#2).
//! - Premiumize: `POST /token` form flows (§3.3 rows #13/#14),
//!   requiring a configured client id (`RUVIO_PREMIUMIZE_CLIENT_ID`
//!   env); blank is a typed error before any HTTP, mirroring
//!   Kotlin's throw inside the provider API.
//!
//! Security invariants (step 6 acceptance):
//! - Auth-exempt from the mutations gate (Q2): device methods
//!   never consult `MutationGate` and never send `Authorization`.
//! - Device codes and redeemed tokens live **only** in
//!   SecureStore: pending sessions serialize through the settings
//!   repository's SecureStore accessors; redeemed tokens go
//!   through `set_provider_api_key` (SecureStore). Nothing secret
//!   is written to kv, logged, or included in errors — mapping
//!   strips the flow's own secrets from provider messages and
//!   caps lengths; both credential-carrying types redact `Debug`.
//! - Pending sessions are cleared on Authorized/Expired/Failed/
//!   Unsupported (page parity), kept on Pending.

use std::fmt;

use anyhow::Result;
use ruvio_models::{PREMIUMIZE_ID, TORBOX_ID};
use serde::{Deserialize, Serialize};

use crate::clients::{
    DebridError, PremiumizeApiClient, PremiumizeDeviceStart, PremiumizeDeviceTokenResponse,
    TorBoxDeviceStart, TorBoxDeviceTokenResponse, TorboxApiClient,
};
use crate::settings::DebridSettingsRepository;

/// Pending device-authorization session (Kotlin
/// `DebridDeviceAuthorization`, `@Serializable` with
/// `encodeDefaults`). Persisted as JSON in SecureStore only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebridDeviceAuthorization {
    pub provider_id: String,
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub friendly_verification_url: String,
    pub interval_seconds: i64,
    pub expires_at: Option<String>,
}

/// The device code is a sign-in credential: never in `Debug`.
impl fmt::Debug for DebridDeviceAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DebridDeviceAuthorization")
            .field("provider_id", &self.provider_id)
            .field("device_code", &"***")
            .field("user_code", &self.user_code)
            .field("verification_url", &self.verification_url)
            .field("friendly_verification_url", &self.friendly_verification_url)
            .field("interval_seconds", &self.interval_seconds)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Ports `DebridDeviceAuthorizationTokenResult`. The token value
/// is redacted in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub enum DebridDeviceAuthorizationTokenResult {
    Authorized(String),
    Pending,
    Expired,
    Unsupported,
    Failed(Option<String>),
}

impl fmt::Debug for DebridDeviceAuthorizationTokenResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DebridDeviceAuthorizationTokenResult::Authorized(_) => {
                f.write_str("Authorized(***)")
            }
            DebridDeviceAuthorizationTokenResult::Pending => f.write_str("Pending"),
            DebridDeviceAuthorizationTokenResult::Expired => f.write_str("Expired"),
            DebridDeviceAuthorizationTokenResult::Unsupported => {
                f.write_str("Unsupported")
            }
            DebridDeviceAuthorizationTokenResult::Failed(message) => {
                f.debug_tuple("Failed").field(message).finish()
            }
        }
    }
}

fn is_blank(s: &str) -> bool {
    s.trim().is_empty()
}

fn non_blank(s: Option<&str>) -> Option<String> {
    s.filter(|v| !is_blank(v)).map(str::to_string)
}

/// Strip this flow's secrets from a provider message and cap it
/// (step‑3 invariant: errors never echo raw bodies unsanitized;
/// Kotlin's `Failed` message passes provider text through, which
/// we keep except for secret stripping/length cap).
fn sanitize_message(message: Option<String>, secrets: &[&str]) -> Option<String> {
    let mut text = message?;
    for secret in secrets {
        if !secret.is_empty() {
            text = text.replace(secret, "***");
        }
    }
    Some(text.chars().take(200).collect())
}

/// Ports `torboxDeviceAuthorizationTokenResult`.
pub fn torbox_device_authorization_token_result(
    response: &TorBoxDeviceTokenResponse,
    secrets: &[&str],
) -> DebridDeviceAuthorizationTokenResult {
    use DebridDeviceAuthorizationTokenResult as R;
    if (200..300).contains(&response.status) && response.success != Some(false) {
        if let Some(token) = non_blank(response.access_token.as_deref()) {
            return R::Authorized(token);
        }
    }
    let mut parts: Vec<&str> = Vec::new();
    if let Some(e) = response.error.as_deref() {
        parts.push(e);
    }
    if let Some(d) = response.detail.as_deref() {
        parts.push(d);
    }
    parts.push(&response.raw_body);
    let message = parts.join(" ").to_lowercase();
    if message.contains("pending")
        || message.contains("not authorized")
        || message.contains("not been used")
        || message.contains("not used yet")
        || message.contains("scan the code")
    {
        R::Pending
    } else if message.contains("expired") {
        R::Expired
    } else if matches!(response.status, 404 | 409 | 425) {
        R::Pending
    } else if response.status == 410 {
        R::Expired
    } else {
        R::Failed(sanitize_message(
            response.detail.clone().or_else(|| response.error.clone()),
            secrets,
        ))
    }
}

/// Ports `premiumizeDeviceAuthorizationTokenResult`.
pub fn premiumize_device_authorization_token_result(
    response: &PremiumizeDeviceTokenResponse,
    secrets: &[&str],
) -> DebridDeviceAuthorizationTokenResult {
    use DebridDeviceAuthorizationTokenResult as R;
    if (200..300).contains(&response.status) {
        if let Some(token) = non_blank(response.access_token.as_deref()) {
            return R::Authorized(token);
        }
    }
    match response.error.as_deref().map(str::to_lowercase).as_deref() {
        Some("authorization_pending") | Some("slow_down") => R::Pending,
        Some("invalid_grant") | Some("expired_token") => R::Expired,
        Some("access_denied") => {
            R::Failed(sanitize_message(response.error_description.clone(), secrets))
        }
        _ => {
            if response.status == 400 && response.error.as_deref().map(is_blank).unwrap_or(true) {
                R::Pending
            } else {
                R::Failed(sanitize_message(
                    response
                        .error_description
                        .clone()
                        .or_else(|| response.error.clone())
                        .or_else(|| {
                            if response.raw_body.is_empty() {
                                None
                            } else {
                                Some(response.raw_body.clone())
                            }
                        }),
                    secrets,
                ))
            }
        }
    }
}

/// Ports the TorBox start mapping in `TorboxDebridProviderApi`.
fn torbox_session_from_start(start: &TorBoxDeviceStart) -> Option<DebridDeviceAuthorization> {
    let device_code = non_blank(start.device_code.as_deref())?;
    let user_code = non_blank(start.code.as_deref())?;
    let verification_url = non_blank(start.verification_url.as_deref())?;
    let friendly = non_blank(start.friendly_verification_url.as_deref())
        .unwrap_or_else(|| verification_url.clone());
    Some(DebridDeviceAuthorization {
        provider_id: TORBOX_ID.to_string(),
        device_code,
        user_code,
        verification_url,
        friendly_verification_url: friendly,
        interval_seconds: start.interval.map(|i| i.max(1)).unwrap_or(5),
        expires_at: non_blank(start.expires_at.as_deref()),
    })
}

/// Ports `premiumizeDeviceAuthorizationFromResponse` (the client
/// has already enforced a 2xx, decodable response).
pub fn premiumize_device_authorization_from_response(
    data: &PremiumizeDeviceStart,
    provider_id: &str,
) -> Option<DebridDeviceAuthorization> {
    let device_code = non_blank(data.device_code.as_deref())?;
    let user_code = non_blank(data.user_code.as_deref())?;
    let verification_url = non_blank(data.verification_uri.as_deref())?;
    let friendly = non_blank(data.verification_uri_complete.as_deref())
        .unwrap_or_else(|| verification_url.clone());
    Some(DebridDeviceAuthorization {
        provider_id: provider_id.to_string(),
        device_code,
        user_code,
        verification_url,
        friendly_verification_url: friendly,
        interval_seconds: data.interval.map(|i| i.max(1)).unwrap_or(5),
        expires_at: data.expires_in.filter(|i| *i > 0).map(|i| format!("{i}s")),
    })
}

/// Premiumize client id from `RUVIO_PREMIUMIZE_CLIENT_ID`
/// (Kotlin `PremiumizeConfig.CLIENT_ID`; §3.8 env precedent).
/// Trimmed like Kotlin's `premiumizeClientIdOrThrow`; blank or
/// unset is a typed error before any HTTP.
pub fn premiumize_client_id_from_env() -> Result<String, DebridError> {
    require_premiumize_client_id(
        std::env::var("RUVIO_PREMIUMIZE_CLIENT_ID").ok().as_deref(),
    )
}

fn require_premiumize_client_id(client_id: Option<&str>) -> Result<String, DebridError> {
    match client_id.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => Ok(v.to_string()),
        None => Err(DebridError::MissingPremiumizeClientId),
    }
}

fn storage_error() -> DebridError {
    DebridError::Transport("debrid settings storage failed".to_string())
}

// ---------------------------------------------------------------------
// Pending-session persistence (SecureStore only)
// ---------------------------------------------------------------------

/// Persist a pending session (JSON, `encodeDefaults` shape) via
/// the repository's SecureStore accessor.
pub async fn save_pending_device_session(
    repo: &DebridSettingsRepository,
    session: &DebridDeviceAuthorization,
) -> Result<()> {
    let payload = serde_json::to_string(session)?;
    repo.save_pending_device_authorization(&session.provider_id, &payload)
        .await
}

/// Load a pending session like the Kotlin page loader: trim,
/// blank/malformed ⇒ none, and `providerId` must match exactly.
pub async fn load_pending_device_session(
    repo: &DebridSettingsRepository,
    provider_id: &str,
) -> Result<Option<DebridDeviceAuthorization>> {
    let Some(raw) = repo.load_pending_device_authorization(provider_id).await? else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Ok(session) = serde_json::from_str::<DebridDeviceAuthorization>(trimmed) else {
        return Ok(None);
    };
    if session.provider_id != provider_id {
        return Ok(None);
    }
    Ok(Some(session))
}

/// Clear a pending session.
pub async fn clear_pending_device_session(
    repo: &DebridSettingsRepository,
    provider_id: &str,
) -> Result<()> {
    repo.clear_pending_device_authorization(provider_id).await
}

// ---------------------------------------------------------------------
// Flows
// ---------------------------------------------------------------------

/// Start a TorBox device sign-in; on success the pending session
/// is persisted (SecureStore) and returned for display.
pub async fn start_torbox_device_auth<H: ruvio_net::HttpClient>(
    repo: &DebridSettingsRepository,
    client: &TorboxApiClient<H>,
    app_name: &str,
) -> Result<Option<DebridDeviceAuthorization>, DebridError> {
    let Some(start) = client.start_device_authorization(app_name).await? else {
        return Ok(None);
    };
    let Some(session) = torbox_session_from_start(&start) else {
        return Ok(None);
    };
    save_pending_device_session(repo, &session)
        .await
        .map_err(|_| storage_error())?;
    Ok(Some(session))
}

/// Start a Premiumize device sign-in. A blank client id fails
/// with `MissingPremiumizeClientId` before any HTTP (Kotlin's
/// throw in the provider API).
pub async fn start_premiumize_device_auth<H: ruvio_net::HttpClient>(
    repo: &DebridSettingsRepository,
    client: &PremiumizeApiClient<H>,
    client_id: &str,
) -> Result<Option<DebridDeviceAuthorization>, DebridError> {
    let client_id = require_premiumize_client_id(Some(client_id))?;
    let Some(data) = client.start_device_authorization(&client_id).await? else {
        return Ok(None);
    };
    let Some(session) = premiumize_device_authorization_from_response(&data, PREMIUMIZE_ID) else {
        return Ok(None);
    };
    save_pending_device_session(repo, &session)
        .await
        .map_err(|_| storage_error())?;
    Ok(Some(session))
}

async fn apply_poll_outcome(
    repo: &DebridSettingsRepository,
    provider_id: &str,
    result: &DebridDeviceAuthorizationTokenResult,
) -> Result<(), DebridError> {
    match result {
        DebridDeviceAuthorizationTokenResult::Authorized(token) => {
            repo.set_provider_api_key(provider_id, token)
                .await
                .map_err(|_| storage_error())?;
            repo.clear_pending_device_authorization(provider_id)
                .await
                .map_err(|_| storage_error())?;
        }
        DebridDeviceAuthorizationTokenResult::Pending => {}
        DebridDeviceAuthorizationTokenResult::Expired
        | DebridDeviceAuthorizationTokenResult::Failed(_)
        | DebridDeviceAuthorizationTokenResult::Unsupported => {
            repo.clear_pending_device_authorization(provider_id)
                .await
                .map_err(|_| storage_error())?;
        }
    }
    Ok(())
}

/// Poll a pending TorBox sign-in once. No session ⇒ `Failed(None)`
/// with zero HTTP. Side effects per outcome mirror the settings
/// page: Authorized stores the token as the provider API key
/// (SecureStore) and clears the session; Expired/Failed clear
/// the session; Pending keeps it.
pub async fn poll_torbox_device_auth<H: ruvio_net::HttpClient>(
    repo: &DebridSettingsRepository,
    client: &TorboxApiClient<H>,
) -> Result<DebridDeviceAuthorizationTokenResult, DebridError> {
    use DebridDeviceAuthorizationTokenResult as R;
    let Some(session) = load_pending_device_session(repo, TORBOX_ID)
        .await
        .map_err(|_| storage_error())?
    else {
        return Ok(R::Failed(None));
    };
    let device_code = session.device_code.trim().to_string();
    let result = if device_code.is_empty() {
        R::Failed(None)
    } else {
        let response = client
            .redeem_device_authorization_raw(&device_code)
            .await?;
        torbox_device_authorization_token_result(&response, &[&device_code])
    };
    apply_poll_outcome(repo, TORBOX_ID, &result).await?;
    Ok(result)
}

/// Poll a pending Premiumize sign-in once. Blank client id fails
/// before any HTTP (Kotlin redeem throws first).
pub async fn poll_premiumize_device_auth<H: ruvio_net::HttpClient>(
    repo: &DebridSettingsRepository,
    client: &PremiumizeApiClient<H>,
    client_id: &str,
) -> Result<DebridDeviceAuthorizationTokenResult, DebridError> {
    use DebridDeviceAuthorizationTokenResult as R;
    let client_id = require_premiumize_client_id(Some(client_id))?;
    let Some(session) = load_pending_device_session(repo, PREMIUMIZE_ID)
        .await
        .map_err(|_| storage_error())?
    else {
        return Ok(R::Failed(None));
    };
    let device_code = session.device_code.trim().to_string();
    let result = if device_code.is_empty() {
        R::Failed(None)
    } else {
        let response = client
            .redeem_device_authorization_raw(&client_id, &device_code)
            .await?;
        premiumize_device_authorization_token_result(
            &response,
            &[&device_code, &client_id],
        )
    };
    apply_poll_outcome(repo, PREMIUMIZE_ID, &result).await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::{PremiumizeDeviceTokenResponse, StaticMutationGate, TorBoxDeviceTokenResponse};
    use ruvio_net::{CannedResponse, MockHttpClient};
    use ruvio_storage::{InMemorySecureStore, KeyValueStore, MemoryStore};
    use std::sync::Arc;

    const DEVICE_CODE: &str = "SENTINEL-DEVICE-CODE-9f8e";
    const TOKEN: &str = "SENTINEL-ACCESS-TOKEN-71ab";
    const KEY: &str = "unused-client-key";

    fn repo() -> (DebridSettingsRepository, Arc<MemoryStore>, Arc<InMemorySecureStore>) {
        let kv = Arc::new(MemoryStore::new());
        let secure = Arc::new(InMemorySecureStore::default());
        let repo = DebridSettingsRepository::new(kv.clone(), secure.clone(), 1);
        (repo, kv, secure)
    }

    fn torbox_client(mock: Arc<MockHttpClient>) -> TorboxApiClient<Arc<MockHttpClient>> {
        TorboxApiClient::new(mock, KEY, Arc::new(StaticMutationGate(false)))
    }

    fn premiumize_client(mock: Arc<MockHttpClient>) -> PremiumizeApiClient<Arc<MockHttpClient>> {
        PremiumizeApiClient::new(mock, KEY, Arc::new(StaticMutationGate(false)))
    }

    fn session(provider_id: &str) -> DebridDeviceAuthorization {
        DebridDeviceAuthorization {
            provider_id: provider_id.to_string(),
            device_code: DEVICE_CODE.to_string(),
            user_code: "USER-1234".to_string(),
            verification_url: "https://torbox.app/verify".to_string(),
            friendly_verification_url: "https://torbox.app/verify".to_string(),
            interval_seconds: 5,
            expires_at: None,
        }
    }

    async fn assert_kv_sentinel_free(kv: &MemoryStore, sentinels: &[&str]) {
        for key in kv.keys().await.unwrap() {
            for sentinel in sentinels {
                assert!(!key.contains(sentinel), "kv key leaks secret: {key}");
            }
            if let Some(value) = kv.get(&key).await.unwrap() {
                for sentinel in sentinels {
                    assert!(!value.contains(sentinel), "kv value at {key} leaks secret");
                }
            }
        }
    }

    fn tb_response(
        status: u16,
        success: Option<bool>,
        error: Option<&str>,
        detail: Option<&str>,
        access_token: Option<&str>,
        raw_body: &str,
    ) -> TorBoxDeviceTokenResponse {
        TorBoxDeviceTokenResponse {
            status,
            success,
            error: error.map(str::to_string),
            detail: detail.map(str::to_string),
            access_token: access_token.map(str::to_string),
            raw_body: raw_body.to_string(),
        }
    }

    #[test]
    fn torbox_mapping_mirrors_kotlin() {
        use DebridDeviceAuthorizationTokenResult as R;
        // Unused device code → Pending (TorboxDeviceAuthTest).
        let pending = tb_response(
            400,
            Some(false),
            None,
            Some("This device code has not been used yet. Please wait for the user to scan the code."),
            None,
            "",
        );
        assert_eq!(
            torbox_device_authorization_token_result(&pending, &[]),
            R::Pending
        );
        // Authorized + expired (TorboxDeviceAuthTest).
        let authorized = tb_response(200, Some(true), None, None, Some("tb-token"), "");
        assert_eq!(
            torbox_device_authorization_token_result(&authorized, &[]),
            R::Authorized("tb-token".to_string())
        );
        let expired = tb_response(410, Some(false), None, Some("Device code expired."), None, "");
        assert_eq!(
            torbox_device_authorization_token_result(&expired, &[]),
            R::Expired
        );
        // Status-only fallbacks (§3.8).
        for status in [404, 409, 425] {
            let r = tb_response(status, None, None, None, None, "");
            assert_eq!(
                torbox_device_authorization_token_result(&r, &[]),
                R::Pending,
                "status {status}"
            );
        }
        // success == false suppresses a token.
        let suppressed = tb_response(200, Some(false), Some("nope"), Some("detail here"), Some("tb-token"), "");
        assert_eq!(
            torbox_device_authorization_token_result(&suppressed, &[]),
            R::Failed(Some("detail here".to_string()))
        );
        // Generic failure carries detail, secret-stripped.
        let failed = tb_response(400, Some(false), None, Some(&format!("bad code {DEVICE_CODE}")), None, "");
        match torbox_device_authorization_token_result(&failed, &[DEVICE_CODE]) {
            R::Failed(Some(msg)) => {
                assert!(!msg.contains(DEVICE_CODE), "{msg}");
                assert!(msg.contains("***"), "{msg}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    fn pm_response(
        status: u16,
        access_token: Option<&str>,
        error: Option<&str>,
        error_description: Option<&str>,
        raw_body: &str,
    ) -> PremiumizeDeviceTokenResponse {
        PremiumizeDeviceTokenResponse {
            status,
            access_token: access_token.map(str::to_string),
            error: error.map(str::to_string),
            error_description: error_description.map(str::to_string),
            raw_body: raw_body.to_string(),
        }
    }

    #[test]
    fn premiumize_mapping_mirrors_kotlin() {
        use DebridDeviceAuthorizationTokenResult as R;
        // PremiumizeDeviceAuthTest cases.
        for err in ["authorization_pending", "slow_down"] {
            let r = pm_response(400, None, Some(err), Some(err), "");
            assert_eq!(
                premiumize_device_authorization_token_result(&r, &[]),
                R::Pending,
                "{err}"
            );
        }
        let authorized = pm_response(200, Some("pm-token"), None, None, "");
        assert_eq!(
            premiumize_device_authorization_token_result(&authorized, &[]),
            R::Authorized("pm-token".to_string())
        );
        for err in ["invalid_grant", "expired_token"] {
            let r = pm_response(400, None, Some(err), Some(err), "");
            assert_eq!(
                premiumize_device_authorization_token_result(&r, &[]),
                R::Expired,
                "{err}"
            );
        }
        let denied = pm_response(400, None, Some("access_denied"), Some("user said no"), "");
        assert_eq!(
            premiumize_device_authorization_token_result(&denied, &[]),
            R::Failed(Some("user said no".to_string()))
        );
        // 400 with blank error → Pending; unknown error → Failed(description).
        let blank = pm_response(400, None, None, None, "");
        assert_eq!(
            premiumize_device_authorization_token_result(&blank, &[]),
            R::Pending
        );
        let unknown = pm_response(400, None, Some("server_error"), Some("oops"), "");
        assert_eq!(
            premiumize_device_authorization_token_result(&unknown, &[]),
            R::Failed(Some("oops".to_string()))
        );
    }

    #[test]
    fn session_json_shape_and_redacted_debug() {
        let s = session("torbox");
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"providerId\":\"torbox\""), "{json}");
        assert!(json.contains("\"deviceCode\":\"SENTINEL-DEVICE-CODE-9f8e\""), "{json}");
        // encodeDefaults: null expiresAt is emitted.
        assert!(json.contains("\"expiresAt\":null"), "{json}");
        let debug = format!("{s:?}");
        assert!(!debug.contains(DEVICE_CODE), "{debug}");
        assert!(debug.contains("***"), "{debug}");
        let result = DebridDeviceAuthorizationTokenResult::Authorized(TOKEN.to_string());
        assert!(!format!("{result:?}").contains(TOKEN));
    }

    #[tokio::test]
    async fn pending_session_load_filters() {
        let (repo, _kv, _secure) = repo();
        // Blank payload → None; malformed → None; foreign provider → None.
        repo.save_pending_device_authorization("torbox", "  ").await.unwrap();
        assert!(load_pending_device_session(&repo, "torbox").await.unwrap().is_none());
        repo.save_pending_device_authorization("torbox", "{not json").await.unwrap();
        assert!(load_pending_device_session(&repo, "torbox").await.unwrap().is_none());
        save_pending_device_session(&repo, &session("premiumize")).await.unwrap();
        assert!(load_pending_device_session(&repo, "torbox").await.unwrap().is_none());
        assert!(load_pending_device_session(&repo, "premiumize").await.unwrap().is_some());
        // Happy round-trip.
        save_pending_device_session(&repo, &session("torbox")).await.unwrap();
        let loaded = load_pending_device_session(&repo, "torbox").await.unwrap().unwrap();
        assert_eq!(loaded.device_code, DEVICE_CODE);
        clear_pending_device_session(&repo, "torbox").await.unwrap();
        assert!(load_pending_device_session(&repo, "torbox").await.unwrap().is_none());
    }

    fn torbox_start_routes(mock: &MockHttpClient) {
        mock.get(
            "https://api.torbox.app/v1/api/user/auth/device/start?app=Nuvio",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": true,
                    "data": {
                        "device_code": DEVICE_CODE,
                        "code": "USER-1234",
                        "verification_url": "https://torbox.app/verify",
                        "interval": 5
                    }
                }),
            ),
        );
    }

    #[tokio::test]
    async fn torbox_start_persists_pending_secure_only() {
        let (repo, kv, _secure) = repo();
        let mock = Arc::new(MockHttpClient::new());
        torbox_start_routes(&mock);
        let client = torbox_client(mock.clone());
        // Gate is OFF (StaticMutationGate(false)) — device auth is exempt.
        let started = start_torbox_device_auth(&repo, &client, "Nuvio").await.unwrap().unwrap();
        assert_eq!(started.provider_id, "torbox");
        assert_eq!(started.user_code, "USER-1234");
        assert_eq!(started.interval_seconds, 5);
        assert_eq!(started.friendly_verification_url, "https://torbox.app/verify");
        // Pending persisted in SecureStore only.
        let loaded = load_pending_device_session(&repo, "torbox").await.unwrap().unwrap();
        assert_eq!(loaded.device_code, DEVICE_CODE);
        assert_kv_sentinel_free(&kv, &[DEVICE_CODE]).await;
        // Request carried no Authorization header.
        let requests = mock.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert!(
            !requests[0].headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("Authorization")),
            "device start must be unauthenticated: {:?}",
            requests[0].headers
        );
        assert!(!format!("{started:?}").contains(DEVICE_CODE));
    }

    #[tokio::test]
    async fn torbox_poll_pending_then_authorized() {
        let (repo, kv, _secure) = repo();
        save_pending_device_session(&repo, &session("torbox")).await.unwrap();
        let mock = Arc::new(MockHttpClient::new());
        mock.route_sequence(
            "POST",
            "https://api.torbox.app/v1/api/user/auth/device/token",
            vec![
                CannedResponse::json(
                    400,
                    &serde_json::json!({
                        "success": false,
                        "detail": "This device code has not been used yet. Please wait for the user to scan the code."
                    }),
                ),
                CannedResponse::json(
                    200,
                    &serde_json::json!({
                        "success": true,
                        "data": { "access_token": TOKEN, "token_type": "Bearer" }
                    }),
                ),
            ],
        );
        let client = torbox_client(mock.clone());
        let first = poll_torbox_device_auth(&repo, &client).await.unwrap();
        assert_eq!(first, DebridDeviceAuthorizationTokenResult::Pending);
        assert!(load_pending_device_session(&repo, "torbox").await.unwrap().is_some());
        assert_eq!(repo.api_key_for("torbox").await.unwrap(), "");

        let second = poll_torbox_device_auth(&repo, &client).await.unwrap();
        assert_eq!(second, DebridDeviceAuthorizationTokenResult::Authorized(TOKEN.to_string()));
        assert_eq!(repo.api_key_for("torbox").await.unwrap(), TOKEN);
        assert!(load_pending_device_session(&repo, "torbox").await.unwrap().is_none());
        assert_kv_sentinel_free(&kv, &[DEVICE_CODE, TOKEN]).await;
        assert!(!format!("{second:?}").contains(TOKEN));
    }

    #[tokio::test]
    async fn torbox_poll_expired_clears_and_no_session_no_http() {
        let (repo, _kv, _secure) = repo();
        let mock = Arc::new(MockHttpClient::new());
        let client = torbox_client(mock.clone());
        // No session → Failed(None), zero HTTP.
        let none = poll_torbox_device_auth(&repo, &client).await.unwrap();
        assert_eq!(none, DebridDeviceAuthorizationTokenResult::Failed(None));
        assert!(mock.requests().is_empty());

        save_pending_device_session(&repo, &session("torbox")).await.unwrap();
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/user/auth/device/token",
            CannedResponse::json(
                410,
                &serde_json::json!({ "success": false, "detail": "Device code expired." }),
            ),
        );
        let expired = poll_torbox_device_auth(&repo, &client).await.unwrap();
        assert_eq!(expired, DebridDeviceAuthorizationTokenResult::Expired);
        assert!(load_pending_device_session(&repo, "torbox").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn torbox_start_failure_saves_nothing() {
        let (repo, _kv, _secure) = repo();
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://api.torbox.app/v1/api/user/auth/device/start?app=Nuvio",
            CannedResponse::json(200, &serde_json::json!({ "success": false, "error": "nope" })),
        );
        let client = torbox_client(mock.clone());
        let started = start_torbox_device_auth(&repo, &client, "Nuvio").await.unwrap();
        assert!(started.is_none());
        assert!(load_pending_device_session(&repo, "torbox").await.unwrap().is_none());
    }

    fn premiumize_start_routes(mock: &MockHttpClient) {
        mock.route(
            "POST",
            "https://www.premiumize.me/token",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "device_code": DEVICE_CODE,
                    "user_code": "PM-USER",
                    "verification_uri": "https://premiumize.me/activate",
                    "expires_in": 600,
                    "interval": 5
                }),
            ),
        );
    }

    #[tokio::test]
    async fn premiumize_flow_end_to_end() {
        let (repo, kv, _secure) = repo();
        let mock = Arc::new(MockHttpClient::new());
        premiumize_start_routes(&mock);
        let client = premiumize_client(mock.clone());

        let started = start_premiumize_device_auth(&repo, &client, "cid-123").await.unwrap().unwrap();
        assert_eq!(started.provider_id, "premiumize");
        assert_eq!(started.expires_at.as_deref(), Some("600s"));
        assert_eq!(started.friendly_verification_url, "https://premiumize.me/activate");
        assert_kv_sentinel_free(&kv, &[DEVICE_CODE]).await;

        mock.route(
            "POST",
            "https://www.premiumize.me/token",
            CannedResponse::json(
                200,
                &serde_json::json!({ "access_token": TOKEN, "token_type": "Bearer" }),
            ),
        );
        // The start route above is consumed first by exact-route
        // semantics? MockHttpClient routes are static per URL, so
        // re-registering replaces the canned response for polls.
        let authorized = poll_premiumize_device_auth(&repo, &client, "cid-123").await.unwrap();
        assert_eq!(
            authorized,
            DebridDeviceAuthorizationTokenResult::Authorized(TOKEN.to_string())
        );
        assert_eq!(repo.api_key_for("premiumize").await.unwrap(), TOKEN);
        assert!(load_pending_device_session(&repo, "premiumize").await.unwrap().is_none());
        assert_kv_sentinel_free(&kv, &[DEVICE_CODE, TOKEN]).await;
        for req in mock.requests() {
            assert!(
                !req.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("Authorization")),
                "device flow must be unauthenticated"
            );
        }
    }

    #[test]
    fn premiumize_client_id_from_env_rules() {
        std::env::remove_var("RUVIO_PREMIUMIZE_CLIENT_ID");
        assert!(matches!(
            premiumize_client_id_from_env(),
            Err(DebridError::MissingPremiumizeClientId)
        ));
        std::env::set_var("RUVIO_PREMIUMIZE_CLIENT_ID", "  cid-9  ");
        assert_eq!(premiumize_client_id_from_env().unwrap(), "cid-9");
        std::env::set_var("RUVIO_PREMIUMIZE_CLIENT_ID", "   ");
        assert!(premiumize_client_id_from_env().is_err());
        std::env::remove_var("RUVIO_PREMIUMIZE_CLIENT_ID");
    }

    #[tokio::test]
    async fn premiumize_blank_client_id_fails_before_http() {
        let (repo, _kv, _secure) = repo();
        let mock = Arc::new(MockHttpClient::new());
        premiumize_start_routes(&mock);
        let client = premiumize_client(mock.clone());
        // Mirrors PremiumizeDeviceAuthTest: missing client id throws
        // before the device flow starts (zero HTTP).
        let start_err = start_premiumize_device_auth(&repo, &client, "  ").await.unwrap_err();
        assert!(matches!(start_err, DebridError::MissingPremiumizeClientId));
        save_pending_device_session(&repo, &session("premiumize")).await.unwrap();
        let poll_err = poll_premiumize_device_auth(&repo, &client, "").await.unwrap_err();
        assert!(matches!(poll_err, DebridError::MissingPremiumizeClientId));
        assert!(mock.requests().is_empty());
    }

    #[tokio::test]
    async fn premiumize_poll_pending_keeps_session() {
        let (repo, _kv, _secure) = repo();
        save_pending_device_session(&repo, &session("premiumize")).await.unwrap();
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://www.premiumize.me/token",
            CannedResponse::json(
                400,
                &serde_json::json!({ "error": "authorization_pending" }),
            ),
        );
        let client = premiumize_client(mock.clone());
        let result = poll_premiumize_device_auth(&repo, &client, "cid-123").await.unwrap();
        assert_eq!(result, DebridDeviceAuthorizationTokenResult::Pending);
        assert!(load_pending_device_session(&repo, "premiumize").await.unwrap().is_some());
        assert_eq!(repo.api_key_for("premiumize").await.unwrap(), "");
    }
}
