//! Source configuration types (UsenetSources.kt subset used by search).
//! Credentials live here only in memory/secure storage callers; `to_string`
//! equivalents never include them (Kotlin overrides toString).

use serde::{Deserialize, Serialize};

use super::urls::percent_encode_component;

pub const DEFAULT_INDEXER_RESULTS: i64 = 200;
pub const MAX_INDEXER_RESULTS: i64 = 5000;
pub const UNLIMITED_RESULTS: i64 = i64::MAX;
pub const DEFAULT_USENET_ADDON_NAME_FORMAT: &str = "{indexer}";

pub fn new_source_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsenetProvider {
    #[serde(default = "new_source_id")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: i64,
    #[serde(default = "default_true")]
    pub tls: bool,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_connections")]
    pub connections: i64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Equal priorities share article traffic; lower only fill missing articles.
    #[serde(default = "default_priority")]
    pub priority: i64,
}

fn default_port() -> i64 {
    563
}
fn default_true() -> bool {
    true
}
fn default_connections() -> i64 {
    20
}
fn default_priority() -> i64 {
    1
}

impl Default for UsenetProvider {
    fn default() -> Self {
        Self {
            id: new_source_id(),
            name: String::new(),
            host: String::new(),
            port: default_port(),
            tls: true,
            username: String::new(),
            password: String::new(),
            connections: default_connections(),
            enabled: true,
            priority: 1,
        }
    }
}

impl UsenetProvider {
    /// The provider as the engine is given it: credentials, connection
    /// allowance and priority in one URL (`nntps://user:pass@host:563/20?priority=1`).
    pub fn server_url(&self) -> String {
        let authority = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host.trim_matches(|c| c == '[' || c == ']'))
        } else {
            self.host.clone()
        };
        let credentials = if !self.username.is_empty() || !self.password.is_empty() {
            format!(
                "{}:{}@",
                percent_encode_component(&self.username),
                percent_encode_component(&self.password)
            )
        } else {
            String::new()
        };
        format!(
            "{}://{credentials}{authority}:{}/{}?priority={}",
            if self.tls { "nntps" } else { "nntp" },
            self.port,
            self.connections,
            self.priority
        )
    }

    /// Redacted display form (never includes credentials).
    pub fn redacted(&self) -> String {
        format!("UsenetProvider(id={}, enabled={})", self.id, self.enabled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UsenetSearchMode {
    #[default]
    Auto,
    ForcedQuery,
    Both,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsenetIndexer {
    #[serde(default = "new_source_id")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub api_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default)]
    pub api_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_results_limit: Option<i64>,
    #[serde(default)]
    pub search_mode: UsenetSearchMode,
    #[serde(default)]
    pub strict_title_matching: bool,
    #[serde(default = "default_true")]
    pub reject_conflicting_ids: bool,
}

impl Default for UsenetIndexer {
    fn default() -> Self {
        Self {
            id: new_source_id(),
            name: String::new(),
            api_url: String::new(),
            api_key: String::new(),
            enabled: true,
            priority: 1,
            api_path: String::new(),
            fetch_results_limit: None,
            search_mode: UsenetSearchMode::Auto,
            strict_title_matching: false,
            reject_conflicting_ids: true,
        }
    }
}

impl UsenetIndexer {
    pub fn redacted(&self) -> String {
        format!("UsenetIndexer(id={}, enabled={})", self.id, self.enabled)
    }

    pub fn endpoint(&self) -> Option<url::Url> {
        super::urls::indexer_endpoint(&self.api_url, &self.api_path)
    }
}

/// What an indexer (or aggregator) says about itself.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UsenetIndexerMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tagline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregator: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UsenetSort {
    #[default]
    Quality,
    Largest,
    Smallest,
    Newest,
    Indexer,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_server_url() {
        let p = UsenetProvider {
            host: "news.example.com".into(),
            port: 563,
            tls: true,
            username: "user@x".into(),
            password: "p/ss".into(),
            connections: 20,
            priority: 2,
            ..Default::default()
        };
        let url = p.server_url();
        assert!(url.starts_with("nntps://user%40x:p%2Fss@news.example.com:563/20?priority=2"), "{url}");
        assert!(!p.redacted().contains("p/ss"));
    }
}
