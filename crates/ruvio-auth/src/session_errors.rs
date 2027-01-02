//! Auth error classification.
//! Ports `core/auth/AuthSessionErrors.kt` verbatim (marker lists included).

use serde_json::Value;

const INVALID_SESSION_MARKERS: [&str; 7] = [
    "session not found",
    "session_not_found",
    "invalid session",
    "invalid token",
    "invalid jwt",
    "user not found",
    "user does not exist",
];

const INVALID_REFRESH_MARKERS: [&str; 8] = [
    "invalid refresh token",
    "refresh token is not valid",
    "refresh token not found",
    "refresh_token_not_found",
    "invalid_grant",
    "session not found",
    "session_not_found",
    "invalid session",
];

#[derive(Debug, Clone, PartialEq)]
pub struct AuthErrorInfo {
    pub status: u16,
    pub error: Option<String>,
    pub error_description: Option<String>,
    pub message: Option<String>,
}

impl AuthErrorInfo {
    pub fn from_go_true_value(status: u16, value: &Value) -> Self {
        let get = |k: &str| value.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        Self {
            status,
            error: get("error"),
            error_description: get("error_description"),
            message: get("message"),
        }
    }

    /// Kotlin `safeAuthErrorDescription()`: trimmed server description only —
    /// never leak raw transport/exception text into UI state.
    pub fn safe_description(&self) -> Option<String> {
        self.error_description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .or_else(|| {
                self.message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
            })
    }

    pub fn haystack(&self) -> String {
        format!(
            "{} {} {}",
            self.error.as_deref().unwrap_or(""),
            self.error_description.as_deref().unwrap_or(""),
            self.message.as_deref().unwrap_or("")
        )
        .to_ascii_lowercase()
    }
}

pub fn is_jwt_expired_text(messages: &str) -> bool {
    messages.contains("jwt expired")
}

pub fn is_invalid_session_text(messages: &str, status_code: Option<u16>) -> bool {
    if status_code == Some(401) {
        return true;
    }
    INVALID_SESSION_MARKERS.iter().any(|m| messages.contains(m)) || is_deleted_account_text(messages)
}

pub fn is_invalid_refresh_text(messages: &str, status_code: Option<u16>) -> bool {
    match status_code {
        Some(code) if !matches!(code, 400 | 401 | 403) => return false,
        _ => {}
    }
    INVALID_REFRESH_MARKERS.iter().any(|m| messages.contains(m))
}

pub fn is_deleted_account_text(messages: &str) -> bool {
    (messages.contains("user")
        && (messages.contains("does not exist")
            || messages.contains("not found")
            || messages.contains("deleted")))
        || (messages.contains("foreign key")
            && (messages.contains("auth.users") || messages.contains("user_id")))
}
