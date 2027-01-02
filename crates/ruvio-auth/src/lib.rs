//! Nubio ID authentication — **unchanged backend**.
//!
//! Ruvio deliberately does NOT introduce its own login system. Accounts,
//! passwords, sessions and sync data live in the existing Nubio Supabase
//! project; this crate talks to the same GoTrue endpoints the Kotlin
//! supabase-kt SDK used:
//!
//! | Kotlin call                     | Rust (this crate)                          |
//! |---------------------------------|--------------------------------------------|
//! | `auth.signUpWith(Email)`        | `POST {base}/auth/v1/signup`               |
//! | `auth.signInWith(Email)`        | `POST {base}/auth/v1/token?grant_type=password` |
//! | `auth.refreshCurrentSession()`  | `POST {base}/auth/v1/token?grant_type=refresh_token` |
//! | `auth.retrieveUserForCurrentSession` | `GET {base}/auth/v1/user`             |
//! | `auth.signOut()`                | `POST {base}/auth/v1/logout`               |
//! | `functions.invoke("delete-account")` | `POST {base}/functions/v1/delete-account` |
//!
//! Ports: `core/auth/AuthRepository.kt`, `AuthModels.kt`,
//! `AuthSessionErrors.kt`, `AuthStorage.kt`, `DeviceLinkAuthRepository.kt`,
//! `DeviceSessionRegistration.kt`.

pub mod device_link;
pub mod session_errors;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{watch, Mutex};

use ruvio_net::HttpCore;
use ruvio_storage::{KeyValueStore, SecureStore};
use ruvio_supabase::SupabaseClient;

use device_link::{DeviceLinkStartResponse, DeviceLinkExchangeResponse};
pub use device_link::{format_device_link_code, DeviceLinkAuthFailure, DeviceLinkState};
pub use session_errors::*;

/// Mirrors Kotlin `AuthState`.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthState {
    Loading,
    Unauthenticated,
    Authenticated { user_id: String, email: Option<String>, is_anonymous: bool },
}

impl AuthState {
    pub fn is_logged_in(&self) -> bool {
        matches!(self, Self::Authenticated { .. })
    }
    pub fn user_id(&self) -> Option<&str> {
        match self {
            Self::Authenticated { user_id, .. } => Some(user_id),
            _ => None,
        }
    }
    pub fn is_anonymous(&self) -> bool {
        match self {
            Self::Authenticated { is_anonymous, .. } => *is_anonymous,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserInfo {
    pub id: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default, rename = "is_anonymous")]
    pub is_anonymous: bool,
    #[serde(default)]
    pub app_metadata: Value,
    #[serde(default)]
    pub user_metadata: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub access_token: String,
    pub refresh_token: String,
    /// Seconds until `access_token` expires (GoTrue `expires_in`).
    pub expires_in: i64,
    #[serde(default = "default_bearer")]
    pub token_type: String,
    pub user: Option<UserInfo>,
    /// Absolute expiry (epoch seconds), computed at import time.
    #[serde(default)]
    pub expires_at_epoch_s: i64,
}

fn default_bearer() -> String {
    "bearer".to_string()
}

const KEY_HAD_ACCOUNT_SESSION: &str = "had_account_session";
const KEY_SIGNED_OUT_NOTICE: &str = "signed_out_notice";
const KEY_ANONYMOUS_USER_ID: &str = "anonymous_user_id";
const KEY_SESSION: &str = "supabase_session";

/// Thin GoTrue client. All calls share the `HttpCore` (apikey + token).
pub struct GoTrueClient {
    http: HttpCore,
}

impl GoTrueClient {
    pub fn new(http: HttpCore) -> Self {
        Self { http }
    }

    fn auth_base(&self) -> String {
        format!("{}/auth/v1", self.http.configuration().normalized_backend_url())
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>, query: &str) -> Result<(u16, Value)> {
        let url = if query.is_empty() {
            format!("{}/{}", self.auth_base(), path)
        } else {
            format!("{}/{}?{}", self.auth_base(), path, query)
        };
        let (status, value) = self
            .http
            .execute_json::<Value>(method, &url, body.as_ref())
            .await
            .map_err(|e| anyhow!("auth request failed ({path}): {e}"))?;
        Ok((status, value))
    }

    fn parse_session(value: &Value) -> Result<Session> {
        if let Ok(session) = serde_json::from_value::<Session>(value.clone()) {
            if !session.access_token.is_empty() {
                let mut s = session;
                s.expires_at_epoch_s = chrono::Utc::now().timestamp() + s.expires_in.max(0);
                return Ok(s);
            }
        }
        // scrubbed: never echo raw auth payloads (may hold tokens)
        bail!("no session in auth response")
    }

    fn auth_error(status: u16, value: &Value) -> AuthErrorInfo {
        AuthErrorInfo::from_go_true_value(status, value)
    }

    pub async fn sign_up_email(&self, email: &str, password: &str) -> Result<Option<Session>> {
        let (status, value) = self
            .call(reqwest::Method::POST, "signup", Some(json!({ "email": email, "password": password })), "")
            .await?;
        if !(200..300).contains(&status) {
            let info = Self::auth_error(status, &value);
            bail!("{}", info.safe_description().unwrap_or_else(|| "Sign up failed".into()));
        }
        // GoTrue returns a session immediately when email confirmation is
        // disabled, otherwise just the user object.
        Ok(Self::parse_session(&value).ok())
    }

    pub async fn sign_in_email(&self, email: &str, password: &str) -> Result<Session> {
        let (status, value) = self
            .call(
                reqwest::Method::POST,
                "token",
                Some(json!({ "email": email, "password": password })),
                "grant_type=password",
            )
            .await?;
        if !(200..300).contains(&status) {
            let info = Self::auth_error(status, &value);
            bail!("{}", info.safe_description().unwrap_or_else(|| "Sign in failed".into()));
        }
        Self::parse_session(&value)
    }

    pub async fn refresh(&self, refresh_token: &str) -> Result<Session> {
        let (status, value) = self
            .call(
                reqwest::Method::POST,
                "token",
                Some(json!({ "refresh_token": refresh_token })),
                "grant_type=refresh_token",
            )
            .await?;
        if !(200..300).contains(&status) {
            let info = Self::auth_error(status, &value);
            bail!("{}", info.safe_description().unwrap_or_else(|| "Session refresh failed".into()));
        }
        Self::parse_session(&value)
    }

    /// `auth.retrieveUser(accessToken?)` — GET /auth/v1/user.
    pub async fn retrieve_user(&self, access_token: Option<&str>) -> Result<UserInfo> {
        let previous = self.http.access_token();
        if let Some(token) = access_token {
            self.http.set_access_token(Some(token.to_string()));
        }
        let result = async {
            let url = format!("{}/user", self.auth_base());
            let (status, value) = self
                .http
                .execute_json::<Value>(reqwest::Method::GET, &url, None)
                .await
                .map_err(|e| anyhow!("retrieve user failed: {e}"))?;
            if !(200..300).contains(&status) {
                let info = Self::auth_error(status, &value);
                bail!("{}:{}", status, info.safe_description().unwrap_or_else(|| "invalid session".into()));
            }
            serde_json::from_value::<UserInfo>(value).map_err(anyhow::Error::from)
        }
        .await;
        if access_token.is_some() {
            self.http.set_access_token(previous);
        }
        result
    }

    pub async fn sign_out_remote(&self) -> Result<()> {
        let url = format!("{}/logout", self.auth_base());
        let builder = self.http.request(reqwest::Method::POST, &url).json(&json!({ "scope": "global" }));
        let (status, _headers, _bytes) = self
            .http
            .send_bounded(builder)
            .await
            .map_err(|e| anyhow::Error::from(e))?;
        if !(200..300).contains(&(status as i32)) {
            // scrubbed: never echo response bodies
            bail!("sign out failed: HTTP {status}");
        }
        Ok(())
    }
}

/// Session + flag persistence (ports `AuthStorage` expect/actuals).
pub struct AuthStorage {
    secure: Arc<dyn SecureStore>,
    flags: Arc<dyn KeyValueStore>,
}

impl AuthStorage {
    pub fn new(secure: Arc<dyn SecureStore>, flags: Arc<dyn KeyValueStore>) -> Self {
        Self { secure, flags }
    }

    pub async fn load_session(&self) -> Option<Session> {
        let raw_session = self.secure.get(KEY_SESSION).await.ok().flatten()?;
        serde_json::from_str(&raw_session).ok()
    }

    pub async fn save_session(&self, session: &Session) -> Result<()> {
        let raw_session = serde_json::to_string(session)?;
        self.secure.put(KEY_SESSION, &raw_session).await.map_err(anyhow::Error::from)
    }

    pub async fn clear_session(&self) -> Result<()> {
        let _ = self.secure.remove(KEY_SESSION).await;
        Ok(())
    }

    pub async fn load_anonymous_user_id(&self) -> Option<String> {
        self.flags.get(KEY_ANONYMOUS_USER_ID).await.ok().flatten()
    }

    pub async fn save_anonymous_user_id(&self, id: &str) -> Result<()> {
        self.flags.put(KEY_ANONYMOUS_USER_ID, id).await.map_err(anyhow::Error::from)
    }

    pub async fn clear_anonymous_user_id(&self) -> Result<()> {
        let _ = self.flags.remove(KEY_ANONYMOUS_USER_ID).await;
        Ok(())
    }

    pub async fn load_flag(&self, key: &str) -> bool {
        matches!(self.flags.get(key).await.ok().flatten().as_deref(), Some("true"))
    }

    pub async fn save_flag(&self, key: &str, value: bool) -> Result<()> {
        self.flags.put(key, if value { "true" } else { "false" }).await.map_err(anyhow::Error::from)
    }
}

pub type AccountWipeHook = Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, Result<()>> + Send + Sync>;

/// Ports `AuthRepository` (Kotlin object → Rust service).
pub struct AuthRepository {
    go_true: GoTrueClient,
    supabase: SupabaseClient,
    storage: Arc<AuthStorage>,
    wipe_local_account: AccountWipeHook,
    http: HttpCore,
    state_tx: watch::Sender<AuthState>,
    /// Kept alive so `state_tx.send` never fails for lack of
    /// receivers: Tokio watch drops values sent with zero
    /// receivers, which would freeze `state()` at the initial
    /// value until a shell subscribes. Holding one receiver
    /// mirrors Kotlin StateFlow semantics (always holds latest).
    _state_rx_keepalive: watch::Receiver<AuthState>,
    validated_remote_user_id: Mutex<Option<String>>,
    refresh_mutex: Mutex<()>,
}

impl AuthRepository {
    pub fn new(
        http: HttpCore,
        storage: Arc<AuthStorage>,
        wipe_local_account: AccountWipeHook,
    ) -> Self {
        let supabase = SupabaseClient::new(http.clone());
        let (state_tx, state_rx) = watch::channel(AuthState::Loading);
        Self {
            go_true: GoTrueClient::new(http.clone()),
            supabase,
            storage,
            wipe_local_account,
            http,
            state_tx,
            _state_rx_keepalive: state_rx,
            validated_remote_user_id: Mutex::new(None),
            refresh_mutex: Mutex::new(()),
        }
    }

    pub fn state(&self) -> AuthState {
        self.state_tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<AuthState> {
        self.state_tx.subscribe()
    }

    fn set_state(&self, state: AuthState) {
        let _ = self.state_tx.send(state);
    }

    /// Mirrors Kotlin `initialize()`: a saved anonymous id is adopted
    /// immediately; otherwise the stored Supabase session is validated
    /// remotely (invalid → local wipe).
    pub async fn initialize(&self) -> Result<()> {
        if let Some(anon_id) = self.storage.load_anonymous_user_id().await {
            self.set_state(AuthState::Authenticated {
                user_id: anon_id,
                email: None,
                is_anonymous: true,
            });
            return Ok(());
        }
        match self.storage.load_session().await {
            Some(session) => {
                self.http.set_access_token(Some(session.access_token.clone()));
                let user_id = session.user.as_ref().map(|u| u.id.clone()).unwrap_or_default();
                if user_id.is_empty() {
                    // Import path without embedded user: fetch it.
                    match self.go_true.retrieve_user(Some(&session.access_token)).await {
                        Ok(user) => {
                            let email = user.email.clone();
                            self.storage.save_flag(KEY_HAD_ACCOUNT_SESSION, true).await.ok();
                            self.storage.save_flag(KEY_SIGNED_OUT_NOTICE, false).await.ok();
                            self.set_state(AuthState::Authenticated { user_id: user.id, email, is_anonymous: false });
                        }
                        Err(_) => self.set_state(AuthState::Unauthenticated),
                    }
                    return Ok(());
                }
                if !self.validate_remote_session(&session).await {
                    return Ok(()); // wiped + unauthenticated inside
                }
                self.storage.save_flag(KEY_HAD_ACCOUNT_SESSION, true).await.ok();
                self.storage.save_flag(KEY_SIGNED_OUT_NOTICE, false).await.ok();
                let email = session.user.as_ref().and_then(|u| u.email.clone());
                self.set_state(AuthState::Authenticated { user_id, email, is_anonymous: false });
            }
            None => self.set_state(AuthState::Unauthenticated),
        }
        Ok(())
    }

    async fn validate_remote_session(&self, session: &Session) -> bool {
        let user_id = session.user.as_ref().map(|u| u.id.clone()).unwrap_or_default();
        if user_id.is_empty() {
            return true;
        }
        {
            let guard = self.validated_remote_user_id.lock().await;
            if guard.as_deref() == Some(user_id.as_str()) {
                return true;
            }
        }
        match self.go_true.retrieve_user(Some(&session.access_token)).await {
            Ok(_) => {
                *self.validated_remote_user_id.lock().await = Some(user_id);
                true
            }
            Err(e) => {
                let text = format!("{e:#}").to_ascii_lowercase();
                let invalid = if is_jwt_expired_text(&text) {
                    self.refresh_rejected(&session.refresh_token).await
                } else {
                    is_invalid_session_text(&text, None) || is_deleted_account_text(&text)
                };
                if invalid {
                    self.clear_local_session_after_remote_invalidation().await;
                    false
                } else {
                    true // network trouble: keep cached auth state (Kotlin behaviour)
                }
            }
        }
    }

    async fn refresh_rejected(&self, refresh_token: &str) -> bool {
        let _guard = self.refresh_mutex.lock().await;
        match self.go_true.refresh(refresh_token).await {
            Ok(new_session) => {
                self.http.set_access_token(Some(new_session.access_token.clone()));
                let _ = self.storage.save_session(&new_session).await;
                if let Some(uid) = new_session.user.as_ref().map(|u| u.id.clone()) {
                    *self.validated_remote_user_id.lock().await = Some(uid);
                }
                false
            }
            Err(e) => {
                let text = format!("{e:#}").to_ascii_lowercase();
                is_invalid_refresh_text(&text, None)
            }
        }
    }

    pub async fn sign_in_anonymously(&self) -> Result<()> {
        // Kotlin creates a local UUID identity (no GoTrue call).
        let user_id = uuid::Uuid::new_v4().to_string();
        self.storage.save_anonymous_user_id(&user_id).await?;
        self.set_state(AuthState::Authenticated { user_id, email: None, is_anonymous: true });
        Ok(())
    }

    pub async fn sign_up_with_email(&self, email: &str, password: &str) -> Result<()> {
        match self.go_true.sign_up_email(email, password).await {
            Ok(Some(session)) => {
                self.adopt_session(session).await;
                Ok(())
            }
            Ok(None) => Ok(()), // confirmation email pending
            Err(e) => Err(e),
        }
    }

    pub async fn sign_in_with_email(&self, email: &str, password: &str) -> Result<()> {
        let session = self.go_true.sign_in_email(email, password).await?;
        self.adopt_session(session).await;
        Ok(())
    }

    async fn adopt_session(&self, session: Session) {
        self.http.set_access_token(Some(session.access_token.clone()));
        let _ = self.storage.save_session(&session).await;
        let _ = self.storage.save_flag(KEY_HAD_ACCOUNT_SESSION, true).await;
        let _ = self.storage.save_flag(KEY_SIGNED_OUT_NOTICE, false).await;
        let (user_id, email) = match &session.user {
            Some(u) => (u.id.clone(), u.email.clone()),
            None => (String::new(), None),
        };
        if !user_id.is_empty() {
            *self.validated_remote_user_id.lock().await = Some(user_id.clone());
        }
        self.set_state(AuthState::Authenticated { user_id, email, is_anonymous: false });
    }

    /// Import a session produced elsewhere (device-link exchange).
    pub async fn import_session(&self, session: Session) -> Result<()> {
        self.adopt_session(session).await;
        Ok(())
    }

    pub async fn current_session(&self) -> Option<Session> {
        let mut session = self.storage.load_session().await?;
        // Refresh proactively inside the last minute (supabase-kt behaviour).
        let now = chrono::Utc::now().timestamp();
        if session.expires_at_epoch_s > 0 && now >= session.expires_at_epoch_s - 60 {
            let _guard = self.refresh_mutex.lock().await;
            if let Ok(fresh) = self.go_true.refresh(&session.refresh_token).await {
                self.http.set_access_token(Some(fresh.access_token.clone()));
                let _ = self.storage.save_session(&fresh).await;
                session = fresh;
            }
        }
        Some(session)
    }

    async fn wipe_local(&self) {
        let _ = (self.wipe_local_account)().await;
    }

    pub async fn sign_out(&self) -> Result<()> {
        let was_anonymous = self.storage.load_anonymous_user_id().await.is_some();
        let _ = self.storage.clear_anonymous_user_id().await;
        let _ = self.storage.save_flag(KEY_HAD_ACCOUNT_SESSION, false).await;
        let _ = self.storage.save_flag(KEY_SIGNED_OUT_NOTICE, false).await;
        *self.validated_remote_user_id.lock().await = None;
        let remote = if was_anonymous {
            Ok(())
        } else {
            self.go_true.sign_out_remote().await
        };
        if remote.is_err() {
            let _ = self.storage.clear_session().await;
        }
        let _ = self.storage.clear_session().await;
        self.http.set_access_token(None);
        self.wipe_local().await;
        self.set_state(AuthState::Unauthenticated);
        remote
    }

    pub async fn prepare_for_server_switch(&self) -> Result<()> {
        let _ = self.storage.clear_anonymous_user_id().await;
        let _ = self.storage.save_flag(KEY_HAD_ACCOUNT_SESSION, false).await;
        *self.validated_remote_user_id.lock().await = None;
        let _ = self.storage.clear_session().await;
        self.http.set_access_token(None);
        self.set_state(AuthState::Unauthenticated);
        Ok(())
    }

    pub async fn sign_out_if_session_invalid(&self, error_text: &str) -> bool {
        let invalid = if is_jwt_expired_text(error_text) {
            match self.storage.load_session().await {
                Some(s) => self.refresh_rejected(&s.refresh_token).await,
                None => false,
            }
        } else {
            is_deleted_account_text(error_text)
        };
        if !invalid {
            return false;
        }
        self.clear_local_session_after_remote_invalidation().await;
        true
    }

    async fn clear_local_session_after_remote_invalidation(&self) {
        let _ = self.storage.save_flag(KEY_HAD_ACCOUNT_SESSION, false).await;
        let _ = self.storage.clear_session().await;
        self.http.set_access_token(None);
        self.reset_after_lost_session().await;
    }

    async fn reset_after_lost_session(&self) {
        let _ = self.storage.clear_anonymous_user_id().await;
        *self.validated_remote_user_id.lock().await = None;
        self.wipe_local().await;
        let _ = self.storage.save_flag(KEY_HAD_ACCOUNT_SESSION, false).await;
        let _ = self.storage.save_flag(KEY_SIGNED_OUT_NOTICE, true).await;
        self.set_state(AuthState::Unauthenticated);
    }

    pub async fn delete_account(&self) -> Result<()> {
        self.supabase.function_invoke_bytes("delete-account", json!({})).await?;
        let _ = self.storage.save_flag(KEY_HAD_ACCOUNT_SESSION, false).await;
        let _ = self.go_true.sign_out_remote().await;
        *self.validated_remote_user_id.lock().await = None;
        let _ = self.storage.clear_session().await;
        self.http.set_access_token(None);
        self.wipe_local().await;
        self.set_state(AuthState::Unauthenticated);
        Ok(())
    }

    pub fn go_true(&self) -> &GoTrueClient {
        &self.go_true
    }

    pub fn supabase(&self) -> &SupabaseClient {
        &self.supabase
    }

    pub fn http(&self) -> &HttpCore {
        &self.http
    }
}

/// Preferred reinitialize for `Arc<AuthRepository>` owners.
pub async fn reinitialize_arc(repo: &Arc<AuthRepository>) -> Result<()> {
    *repo.validated_remote_user_id.lock().await = None;
    repo.set_state(AuthState::Loading);
    repo.initialize().await
}

mod futures {
    pub mod future {
        pub use std::future::Future;
        pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
    }
}
