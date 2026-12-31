//! Device-link (TV) sign-in.
//! Ports `core/auth/DeviceLinkAuthRepository.kt`:
//! `start_device_login_session` RPC → poll `poll_tv_login_session` →
//! Edge Function `tv-logins-exchange` → `auth.importSession`.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use ruvio_supabase::SupabaseClient;

use crate::{GoTrueClient, Session, UserInfo};

const MAX_CONSECUTIVE_POLL_FAILURES: u32 = 3;
const MAX_POLL_ATTEMPTS: u32 = 120;
const OFFICIAL_LINK_URL: &str = "https://nuvio.tv/link";

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceLinkState {
    Idle,
    Starting,
    Waiting { code: String, verification_url: String, is_completing: bool },
    Failed(DeviceLinkAuthFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceLinkAuthFailure {
    Start,
    Expired,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLinkStartResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri_complete: String,
    #[serde(default = "default_poll_interval")]
    pub poll_interval_seconds: i64,
}

fn default_poll_interval() -> i64 {
    3
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLinkPollResponse {
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLinkExchangeResponse {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub expires_in: Option<i64>,
    #[serde(default)]
    pub user: Option<UserInfo>,
}

/// `formatDeviceLinkCode`: uppercase alphanumerics, first 6, `ABC-DEF`.
pub fn format_device_link_code(value: &str) -> String {
    let normalized: String = value
        .to_ascii_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    if normalized.len() <= 3 {
        normalized
    } else {
        format!("{}-{}", &normalized[..3], &normalized[3..])
    }
}

pub fn device_link_url(backend_url: &str, is_custom: bool) -> String {
    if is_custom {
        format!("{}/link", backend_url.trim_end_matches('/'))
    } else {
        OFFICIAL_LINK_URL.to_string()
    }
}

pub struct DeviceLinkAuth {
    supabase: SupabaseClient,
    go_true: GoTrueClient,
}

impl DeviceLinkAuth {
    pub fn new(supabase: SupabaseClient, go_true: GoTrueClient) -> Self {
        Self { supabase, go_true }
    }

    pub async fn start_session(
        &self,
        backend_url: &str,
        is_custom: bool,
        nonce: &str,
        device_name: &str,
        device_type: &str,
    ) -> Result<DeviceLinkStartResponse> {
        let params = json!({
            "p_device_nonce": nonce,
            "p_redirect_base_url": device_link_url(backend_url, is_custom),
            "p_device_name": device_name,
            "p_device_type": device_type,
        });
        let rows: Vec<DeviceLinkStartResponse> = self
            .supabase
            .rpc_decode("start_device_login_session", params)
            .await?;
        rows.into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("empty start_device_login_session response"))
    }

    pub async fn poll_once(&self, device_code: &str, nonce: &str) -> Result<DeviceLinkPollResponse> {
        let params = json!({
            "p_code": device_code,
            "p_device_nonce": nonce,
        });
        let rows: Vec<DeviceLinkPollResponse> = self
            .supabase
            .rpc_decode("poll_tv_login_session", params)
            .await?;
        rows.into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("empty poll_tv_login_session response"))
    }

    /// Edge Function `tv-logins-exchange` → imported session.
    pub async fn complete_session(&self, device_code: &str, nonce: &str) -> Result<Session> {
        let payload = json!({ "code": device_code, "device_nonce": nonce });
        let result: DeviceLinkExchangeResponse = self
            .supabase
            .function_invoke("tv-logins-exchange", payload)
            .await?;
        let expires_in = result.expires_in.filter(|v| *v > 0).unwrap_or(3600);
        let user = match result.user {
            Some(u) => Some(u),
            None => Some(self.go_true.retrieve_user(Some(&result.access_token)).await?),
        };
        Ok(Session {
            access_token: result.access_token,
            refresh_token: result.refresh_token,
            expires_in,
            token_type: result.token_type.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "bearer".into()),
            user,
            expires_at_epoch_s: chrono::Utc::now().timestamp() + expires_in,
        })
    }

    /// Full flow: poll every `clamp(interval, 2, 10)s`, up to 120 attempts,
    /// tolerating 3 consecutive poll failures (Kotlin semantics).
    /// `on_waiting(code, verification_url)` fires once when the code is known.
    pub async fn poll_and_complete<F: FnMut(&str, &str)>(
        &self,
        session: &DeviceLinkStartResponse,
        nonce: &str,
        mut on_waiting: F,
    ) -> Result<Session, DeviceLinkAuthFailure> {
        on_waiting(
            &format_device_link_code(&session.user_code),
            &session.verification_uri_complete,
        );
        let interval = std::time::Duration::from_millis(
            (session.poll_interval_seconds.clamp(2, 10) * 1_000) as u64,
        );
        let mut attempts = 0u32;
        let mut consecutive_failures = 0u32;
        while attempts < MAX_POLL_ATTEMPTS {
            tokio::time::sleep(interval).await;
            attempts += 1;
            let poll = match self.poll_once(&session.device_code, nonce).await {
                Ok(p) => {
                    consecutive_failures = 0;
                    p
                }
                Err(_) => {
                    consecutive_failures += 1;
                    if consecutive_failures > MAX_CONSECUTIVE_POLL_FAILURES {
                        return Err(DeviceLinkAuthFailure::Expired);
                    }
                    continue;
                }
            };
            match poll.status.trim().to_ascii_lowercase().as_str() {
                "complete" | "authorized" | "success" | "completed" => {
                    return self
                        .complete_session(&session.device_code, nonce)
                        .await
                        .map_err(|_| DeviceLinkAuthFailure::Complete);
                }
                "pending" | "waiting" | "in_progress" | "started" => continue,
                _ => return Err(DeviceLinkAuthFailure::Expired),
            }
        }
        Err(DeviceLinkAuthFailure::Expired)
    }
}

/// Device registration (`register_current_device` RPC, 15-minute throttle).
/// Ports `DeviceSessionRegistration.kt`.
pub struct DeviceSessionRegistration {
    last_registered_at: std::sync::Mutex<Option<std::time::Instant>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceClientMetadata {
    pub device_name: String,
    pub platform: String,
}

const REGISTRATION_INTERVAL_SECS: u64 = 15 * 60;
pub const DEVICE_CLIENT_NAME: &str = "Ruvio Mobile";

impl DeviceSessionRegistration {
    pub fn new() -> Self {
        Self { last_registered_at: std::sync::Mutex::new(None) }
    }

    pub fn build_params(
        installation_id: &str,
        client_version: &str,
        metadata: &DeviceClientMetadata,
    ) -> Value {
        json!({
            "p_installation_id": installation_id,
            "p_client_name": DEVICE_CLIENT_NAME,
            "p_client_version": client_version,
            "p_platform": metadata.platform,
            "p_device_name": metadata.device_name,
        })
    }

    /// Register when authenticated (non-anonymous), throttled to 15 minutes
    /// unless `force`. Returns false on any failure (best-effort, as Kotlin).
    pub async fn register_if_authenticated(
        &self,
        supabase: &SupabaseClient,
        state: &crate::AuthState,
        installation_id: &str,
        client_version: &str,
        metadata: &DeviceClientMetadata,
        force: bool,
    ) -> bool {
        if !state.is_logged_in() || state.is_anonymous() {
            return false;
        }
        {
            let guard = self.last_registered_at.lock().unwrap();
            if !force {
                if let Some(last) = *guard {
                    if last.elapsed() < std::time::Duration::from_secs(REGISTRATION_INTERVAL_SECS) {
                        return true;
                    }
                }
            }
        }
        let params = Self::build_params(installation_id, client_version, metadata);
        match supabase.rpc("register_current_device", params).await {
            Ok(_) => {
                *self.last_registered_at.lock().unwrap() = Some(std::time::Instant::now());
                true
            }
            Err(_) => false,
        }
    }
}

impl Default for DeviceSessionRegistration {
    fn default() -> Self {
        Self::new()
    }
}

/// `formatDeviceName(manufacturer, model, fallback)` port.
pub fn format_device_name(manufacturer: &str, model: &str, fallback: &str) -> String {
    let mfr = manufacturer.trim();
    let mdl = model.trim();
    if mdl.is_empty() {
        fallback.to_string()
    } else if mfr.is_empty() {
        mdl.to_string()
    } else if mdl.to_ascii_lowercase().starts_with(&mfr.to_ascii_lowercase()) {
        mdl.to_string()
    } else {
        format!("{mfr} {mdl}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_formatting() {
        assert_eq!(format_device_link_code("abcd1234"), "ABC-123");
        assert_eq!(format_device_link_code("ab"), "AB");
        assert_eq!(format_device_link_code("a b-c!"), "ABC");
    }

    #[test]
    fn device_name_formatting() {
        assert_eq!(format_device_name("Samsung", "Galaxy S24", "Device"), "Samsung Galaxy S24");
        assert_eq!(format_device_name("Samsung", "samsung galaxy", "Device"), "samsung galaxy");
        assert_eq!(format_device_name("", "Pixel", "Device"), "Pixel");
        assert_eq!(format_device_name("Google", "", "Fallback"), "Fallback");
    }
}
