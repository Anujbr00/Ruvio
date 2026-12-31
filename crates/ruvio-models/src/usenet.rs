//! Usenet configuration.
//! Ports: `features/usenet/UsenetEngineSettings.kt` (device-local tuning;
//! never contains provider credentials or NZB URLs).

use serde::{Deserialize, Serialize};

pub const NUVIO_USER_AGENT: &str = "Nuvio/1.0 (Usenet)";
pub const PROFILE_LOW_MEMORY: &str = "low-memory";
pub const PROFILE_BALANCED: &str = "balanced";
pub const PROFILE_THROUGHPUT: &str = "throughput";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsenetConfiguration {
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub read_ahead: i64,
    #[serde(default)]
    pub max_connections: i64,
    #[serde(default)]
    pub prewarm_on_launch: bool,
    #[serde(default = "default_true")]
    pub fast_mkv_startup: bool,
    #[serde(default = "default_true")]
    pub fast_nzb_fetch: bool,
    #[serde(default)]
    pub prefetch_results: bool,
    #[serde(default = "default_true")]
    pub cache_nzb: bool,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default)]
    pub hole_filling: bool,
    #[serde(default = "default_max_missing")]
    pub max_missing_articles: i64,
    #[serde(default = "default_max_consecutive")]
    pub max_consecutive_missing: i64,
    /// Blank means NUVIO_USER_AGENT; only a user-chosen User-Agent is stored.
    #[serde(default)]
    pub search_user_agent: String,
    /// Blank means NUVIO_USER_AGENT; independent of the search User-Agent.
    #[serde(default)]
    pub download_user_agent: String,
    /// When a Usenet release fails, try following releases automatically.
    #[serde(default)]
    pub fallback_enabled: bool,
    /// How many following releases automatic fallback tries for one selection.
    #[serde(default = "default_fallback_attempts")]
    pub fallback_max_attempts: i64,
}

fn default_profile() -> String { PROFILE_BALANCED.to_string() }
fn default_true() -> bool { true }
fn default_max_missing() -> i64 { 5 }
fn default_max_consecutive() -> i64 { 2 }
fn default_fallback_attempts() -> i64 { 5 }

impl Default for UsenetConfiguration {
    fn default() -> Self {
        Self {
            profile: default_profile(), read_ahead: 0, max_connections: 0,
            prewarm_on_launch: false, fast_mkv_startup: true, fast_nzb_fetch: true,
            prefetch_results: false, cache_nzb: true, allow_private_network: false,
            hole_filling: false, max_missing_articles: 5, max_consecutive_missing: 2,
            search_user_agent: String::new(), download_user_agent: String::new(),
            fallback_enabled: false, fallback_max_attempts: 5,
        }
    }
}

pub fn is_valid_user_agent(agent: &str) -> bool {
    let a = agent.trim();
    !a.is_empty() && a.len() <= 256 && a.chars().all(|c| !c.is_control())
}

impl UsenetConfiguration {
    pub fn search_agent(&self) -> String {
        let t = self.search_user_agent.trim();
        if t.is_empty() { NUVIO_USER_AGENT.to_string() } else { t.to_string() }
    }

    pub fn download_agent(&self) -> String {
        let t = self.download_user_agent.trim();
        if t.is_empty() { NUVIO_USER_AGENT.to_string() } else { t.to_string() }
    }

    /// Clamp into the ranges the engine accepts (mirrors Kotlin `sanitized()`).
    pub fn sanitized(&self) -> Self {
        fn custom_agent(agent: &str) -> String {
            let t = agent.trim();
            if t == NUVIO_USER_AGENT || !is_valid_user_agent(t) {
                String::new()
            } else {
                t.to_string()
            }
        }
        let missing = self.max_missing_articles.clamp(1, 50);
        let mut out = self.clone();
        out.profile = if [PROFILE_LOW_MEMORY, PROFILE_BALANCED, PROFILE_THROUGHPUT].contains(&self.profile.as_str()) {
            self.profile.clone()
        } else {
            PROFILE_BALANCED.to_string()
        };
        out.read_ahead = self.read_ahead.clamp(0, 512);
        out.max_connections = self.max_connections.clamp(0, 4096);
        out.max_missing_articles = missing;
        out.max_consecutive_missing = self.max_consecutive_missing.clamp(1, missing.min(10));
        out.search_user_agent = custom_agent(&self.search_user_agent);
        out.download_user_agent = custom_agent(&self.download_user_agent);
        out.fallback_max_attempts = self.fallback_max_attempts.clamp(1, 50);
        out
    }
}

/// One NNTP provider entry ("host:port:user:pass" transport string is parsed
/// in ruvio-usenet; secrets never leave secure storage).
#[derive(Debug, Clone, PartialEq)]
pub struct UsenetServer {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub use_ssl: bool,
    pub priority: i64,
}
