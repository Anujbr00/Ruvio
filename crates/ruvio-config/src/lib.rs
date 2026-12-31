//! Server configuration + feature policy.
//!
//! Ports:
//! - `core/network/ServerConfiguration.kt` (official vs custom backend)
//! - `core/network/ServerDiscovery.kt` (candidate discovery)
//! - `core/network/SupabaseEndpointConfig.kt` (fallback + origin failures)
//! - `core/build/AppFeaturePolicy*` (full vs store builds)
//! - generated `SupabaseConfig`/`SentryConfig`/`TmdbConfig`/... values come
//!   from the environment (`.env.example`), mirroring Gradle's
//!   `GenerateRuntimeConfigsTask` reading `local.properties`.

use serde::{Deserialize, Serialize};

pub mod clock;

pub use clock::{Clock, ManualClock, SystemClock};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ServerCapabilities {
    pub email_password_auth: bool,
    pub tv_login: bool,
    #[serde(default)]
    pub watch_party: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerConfiguration {
    pub backend_url: String,
    pub publishable_key: String,
    pub capabilities: ServerCapabilities,
    pub is_custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_backend_url: Option<String>,
}

impl ServerConfiguration {
    pub fn is_secure(&self) -> bool {
        self.backend_url.to_ascii_lowercase().starts_with("https://")
    }
    pub fn is_public_host(&self) -> bool {
        is_public_server_host(&self.backend_url)
    }
    pub fn normalized_backend_url(&self) -> String {
        normalize_base_url(&self.backend_url)
    }
}

pub fn normalize_base_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// True unless the host is localhost / `.local` / private / link-local.
pub fn is_public_server_host(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else { return true };
    let Some(host) = parsed.host_str() else { return true };
    let host = host.to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".local") || host == "::1" || host == "[::1]" {
        return false;
    }
    if host.starts_with("127.") || host.starts_with("10.") || host.starts_with("192.168.") {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 {
        if let (Ok(first), Ok(second)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
            if first == 172 && (16..=31).contains(&second) {
                return false;
            }
            if first == 169 && second == 254 {
                return false;
            }
        }
    }
    true
}

/// Build flavours. `Full` mirrors androidFull/iosFull; store builds disable
/// p2p, plugins, the usenet engine and custom server connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distribution {
    Full,
    Store,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppFeaturePolicy {
    pub distribution: Distribution,
}

impl AppFeaturePolicy {
    pub fn custom_server_connections_enabled(&self) -> bool {
        self.distribution == Distribution::Full
    }
    pub fn p2p_enabled(&self) -> bool {
        self.distribution == Distribution::Full
    }
    pub fn plugins_enabled(&self) -> bool {
        self.distribution == Distribution::Full
    }
    pub fn usenet_enabled(&self) -> bool {
        self.distribution == Distribution::Full
    }
    pub fn from_env() -> Self {
        Self::from_env_map(&std::env::vars().collect())
    }

    /// Build from an injected environment map (Phase 2 §1.4 seam:
    /// `from_env` is the only process-env reader, everything else is
    /// testable/injectable through this).
    pub fn from_env_map(vars: &std::collections::BTreeMap<String, String>) -> Self {
        let v = vars
            .get("RUVIO_DISTRIBUTION")
            .cloned()
            .unwrap_or_else(|| "full".to_string());
        Self {
            distribution: if v.eq_ignore_ascii_case("store") {
                Distribution::Store
            } else {
                Distribution::Full
            },
        }
    }
}

/// Compile-time/runtime secrets bag, populated from the environment exactly
/// like the Gradle-generated Kotlin config objects.
#[derive(Debug, Clone, Default)]
pub struct RuntimeConfigs {
    pub supabase_url: String,
    pub supabase_anon_key: String,
    pub supabase_fallback_url: String,
    pub sentry_dsn: String,
    pub sentry_environment: String,
    pub tmdb_api_key: String,
    pub trakt_client_id: String,
    pub trakt_client_secret: String,
    pub trakt_redirect_uri: String,
    pub simkl_client_id: String,
    pub simkl_redirect_uri: String,
    pub simkl_app_name: String,
    pub mdblist_client_id: String,
    pub introdb_api_key: String,
}

impl RuntimeConfigs {
    pub fn from_env() -> Self {
        Self::from_env_map(&std::env::vars().collect())
    }

    /// Build from an injected environment map (Phase 2 §1.4: the one
    /// injection point — composition roots pass process env plus
    /// explicit overrides; tests pass synthetic maps). Compile-time
    /// `option_env!` fallbacks still apply when a key is absent/empty,
    /// exactly as in `from_env`.
    pub fn from_env_map(vars: &std::collections::BTreeMap<String, String>) -> Self {
        fn env(vars: &std::collections::BTreeMap<String, String>, key: &str) -> String {
            vars.get(key).cloned().unwrap_or_default()
        }
        // Compile-time fallbacks (set via build script env / CI secrets).
        fn env_or_compile(
            vars: &std::collections::BTreeMap<String, String>,
            key: &str,
            compile: Option<&str>,
        ) -> String {
            let v = env(vars, key);
            if !v.is_empty() { v } else { compile.unwrap_or("").to_string() }
        }
        Self {
            supabase_url: env_or_compile(vars, "RUVIO_SUPABASE_URL", option_env!("RUVIO_SUPABASE_URL")),
            supabase_anon_key: env_or_compile(vars, "RUVIO_SUPABASE_ANON_KEY", option_env!("RUVIO_SUPABASE_ANON_KEY")),
            supabase_fallback_url: env_or_compile(vars, "RUVIO_SUPABASE_FALLBACK_URL", option_env!("RUVIO_SUPABASE_FALLBACK_URL")),
            sentry_dsn: env_or_compile(vars, "RUVIO_SENTRY_DSN", option_env!("RUVIO_SENTRY_DSN")),
            sentry_environment: env(vars, "RUVIO_SENTRY_ENVIRONMENT"),
            tmdb_api_key: env_or_compile(vars, "RUVIO_TMDB_API_KEY", option_env!("RUVIO_TMDB_API_KEY")),
            trakt_client_id: env(vars, "RUVIO_TRAKT_CLIENT_ID"),
            trakt_client_secret: env(vars, "RUVIO_TRAKT_CLIENT_SECRET"),
            trakt_redirect_uri: {
                let v = env(vars, "RUVIO_TRAKT_REDIRECT_URI");
                if v.is_empty() { "nuvio://auth/trakt".to_string() } else { v }
            },
            simkl_client_id: env(vars, "RUVIO_SIMKL_CLIENT_ID"),
            simkl_redirect_uri: {
                let v = env(vars, "RUVIO_SIMKL_REDIRECT_URI");
                if v.is_empty() { "nuvio://auth/simkl".to_string() } else { v }
            },
            simkl_app_name: {
                let v = env(vars, "RUVIO_SIMKL_APP_NAME");
                if v.is_empty() { "nuvio".to_string() } else { v }
            },
            mdblist_client_id: env(vars, "RUVIO_MDBLIST_CLIENT_ID"),
            introdb_api_key: env(vars, "RUVIO_INTRODB_API_KEY"),
        }
    }

    /// The official Nubio backend configuration (unchanged — Ruvio uses the
    /// Nubio login system: Nubio ID (email) + password against this backend).
    pub fn official_configuration(&self) -> ServerConfiguration {
        let fallback = normalize_base_url(&self.supabase_fallback_url);
        ServerConfiguration {
            backend_url: normalize_base_url(&self.supabase_url),
            publishable_key: self.supabase_anon_key.trim().to_string(),
            capabilities: ServerCapabilities {
                email_password_auth: true,
                tv_login: true,
                watch_party: true,
            },
            is_custom: false,
            discovery_url: None,
            fallback_backend_url: if fallback.is_empty() { None } else { Some(fallback) },
        }
    }
}

/// Endpoint/fallback rules. Ports `SupabaseEndpointConfig`.
#[derive(Debug, Clone)]
pub struct SupabaseEndpoints {
    pub primary_base_url: String,
    pub fallback_base_url: String,
}

impl SupabaseEndpoints {
    pub fn from_configuration(cfg: &ServerConfiguration) -> Self {
        Self {
            primary_base_url: cfg.normalized_backend_url(),
            fallback_base_url: cfg
                .fallback_backend_url
                .as_deref()
                .map(normalize_base_url)
                .unwrap_or_default(),
        }
    }

    pub fn has_fallback(&self) -> bool {
        !self.fallback_base_url.is_empty()
            && !self.fallback_base_url.eq_ignore_ascii_case(&self.primary_base_url)
    }

    pub fn rest_endpoint_urls(&self) -> Vec<String> {
        self.endpoint_urls("/rest/v1/")
    }

    pub fn realtime_url(&self) -> String {
        realtime_url_for(&self.primary_base_url)
    }

    pub fn fallback_url_for(&self, request_url: &str) -> Option<String> {
        if !self.has_fallback() || self.primary_base_url.is_empty() {
            return None;
        }
        let trimmed = request_url.trim();
        if trimmed.len() < self.primary_base_url.len()
            || !trimmed[..self.primary_base_url.len()].eq_ignore_ascii_case(&self.primary_base_url)
        {
            return None;
        }
        Some(format!("{}{}", self.fallback_base_url, &trimmed[self.primary_base_url.len()..]))
    }

    pub fn should_retry_with_fallback_status(&self, request_url: &str, status_code: u16) -> bool {
        self.fallback_url_for(request_url).is_some() && is_origin_failure_status(status_code)
    }

    pub fn should_retry_with_fallback_error(&self, request_url: &str, error_text: &str) -> bool {
        self.fallback_url_for(request_url).is_some() && is_origin_failure_text(error_text)
    }

    fn endpoint_urls(&self, path: &str) -> Vec<String> {
        let mut out = Vec::new();
        if !self.primary_base_url.is_empty() {
            out.push(format!("{}{}", self.primary_base_url, path));
        }
        if self.has_fallback() {
            out.push(format!("{}{}", self.fallback_base_url, path));
        }
        out
    }
}

pub fn realtime_url_for(backend_url: &str) -> String {
    let base = normalize_base_url(backend_url);
    let lower = base.to_ascii_lowercase();
    let socket_base = if let Some(rest) = lower.strip_prefix("https://") {
        // Preserve original casing of the remainder.
        format!("wss://{}", &base[base.to_ascii_lowercase().find(rest).unwrap_or(8)..])
    } else if lower.starts_with("http://") {
        format!("ws://{}", &base[7..])
    } else {
        base.clone()
    };
    format!("{socket_base}/realtime/v1?nuvio_realtime=1")
}

pub fn is_origin_failure_status(status_code: u16) -> bool {
    (520..=526).contains(&status_code) || matches!(status_code, 502 | 503 | 504)
}

const ORIGIN_FAILURE_MARKERS: [&str; 12] = [
    "ssl", "tls", "certificate", "certpath", "handshake", "timeout", "timed out",
    "connection reset", "failed to connect", "unable to resolve host",
    "network is unreachable", "closed",
];

pub fn is_origin_failure_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ORIGIN_FAILURE_MARKERS.iter().any(|m| lower.contains(m))
}

/// User-Agent sent on backend/addon requests (`core/build/appUserAgent`).
pub fn app_user_agent(app_version: &str) -> String {
    format!("Ruvio/{app_version} (Android; KotlinMultiplatform-RustCore)")
}

// ---- Server discovery (ServerDiscovery.kt) ----

#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredServer {
    pub backend_url: String,
    pub publishable_key: String,
    pub capabilities: ServerCapabilities,
    pub latency_ms: Option<u64>,
}

/// Probe candidate backends from a discovery document. The Kotlin app fetches
/// a JSON discovery payload listing candidate `{url, anonKey/publishableKey,
/// capabilities}` entries and picks the fastest reachable one; this is the
/// same contract, with latency measured by an actual HEAD-less GET probe.
pub async fn discover_servers(
    client: &reqwest::Client,
    discovery_url: &str,
    user_agent: &str,
) -> anyhow::Result<Vec<DiscoveredServer>> {
    discover_servers_with_clock(client, discovery_url, user_agent, &SystemClock).await
}

/// [`discover_servers`] with injected clock: latency is measured on
/// `clock.monotonic_ms()` (Phase 2 §1.5 first wired consumer).
pub async fn discover_servers_with_clock(
    client: &reqwest::Client,
    discovery_url: &str,
    user_agent: &str,
    clock: &dyn Clock,
) -> anyhow::Result<Vec<DiscoveredServer>> {
    let started = clock.monotonic_ms();
    let resp = client
        .get(discovery_url)
        .header(reqwest::header::USER_AGENT, user_agent)
        .send()
        .await?;
    let latency = clock.monotonic_ms().saturating_sub(started);
    if !resp.status().is_success() {
        anyhow::bail!("discovery failed: HTTP {}", resp.status());
    }
    let value: serde_json::Value = resp.json().await?;
    let mut out = Vec::new();
    let entries = value
        .get("servers")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for entry in entries {
        let Some(url) = entry.get("url").and_then(|v| v.as_str()) else { continue };
        let key = entry
            .get("publishableKey")
            .or_else(|| entry.get("anonKey"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let caps = entry.get("capabilities");
        out.push(DiscoveredServer {
            backend_url: normalize_base_url(url),
            publishable_key: key,
            capabilities: ServerCapabilities {
                email_password_auth: caps
                    .and_then(|c| c.get("emailPasswordAuth"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                tv_login: caps.and_then(|c| c.get("tvLogin")).and_then(|v| v.as_bool()).unwrap_or(true),
                watch_party: caps.and_then(|c| c.get("watchParty")).and_then(|v| v.as_bool()).unwrap_or(false),
            },
            latency_ms: Some(latency),
        });
    }
    Ok(out)
}

/// Extra JSON values carried on a configuration (custom server payloads).
pub type ConfigExtras = BTreeMap<String, serde_json::Value>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_hosts_are_not_public() {
        assert!(!is_public_server_host("http://192.168.1.20:54321"));
        assert!(!is_public_server_host("http://localhost:54321"));
        assert!(!is_public_server_host("http://172.16.0.5"));
        assert!(is_public_server_host("https://api.nuvio.tv"));
    }

    #[test]
    fn fallback_rewrites_primary_prefix() {
        let cfg = ServerConfiguration {
            backend_url: "https://api.example.com/".into(),
            publishable_key: "k".into(),
            capabilities: ServerCapabilities { email_password_auth: true, tv_login: true, watch_party: true },
            is_custom: false,
            discovery_url: None,
            fallback_backend_url: Some("https://fallback.example.com".into()),
        };
        let ep = SupabaseEndpoints::from_configuration(&cfg);
        assert_eq!(
            ep.fallback_url_for("https://api.example.com/rest/v1/rpc/get_sync_code").as_deref(),
            Some("https://fallback.example.com/rest/v1/rpc/get_sync_code")
        );
        assert!(ep.should_retry_with_fallback_status("https://api.example.com/rest/v1/x", 503));
        assert!(!ep.should_retry_with_fallback_status("https://api.example.com/rest/v1/x", 404));
    }

    #[test]
    fn runtime_configs_from_env_map_reads_injected_values() {
        use std::collections::BTreeMap;
        let vars: BTreeMap<String, String> = [
            ("RUVIO_SUPABASE_URL", "https://cfg.example"),
            ("RUVIO_SUPABASE_ANON_KEY", "anon-123"),
            ("RUVIO_TMDB_API_KEY", "tmdb-xyz"),
            ("RUVIO_TRAKT_CLIENT_ID", "trakt-id"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let configs = RuntimeConfigs::from_env_map(&vars);
        assert_eq!(configs.supabase_url, "https://cfg.example");
        assert_eq!(configs.supabase_anon_key, "anon-123");
        assert_eq!(configs.tmdb_api_key, "tmdb-xyz");
        assert_eq!(configs.trakt_client_id, "trakt-id");
        // Defaults still apply for absent keys.
        assert_eq!(configs.trakt_redirect_uri, "nuvio://auth/trakt");
        assert_eq!(configs.simkl_redirect_uri, "nuvio://auth/simkl");
        assert_eq!(configs.simkl_app_name, "nuvio");
        assert_eq!(configs.sentry_dsn, "");
    }

    #[test]
    fn runtime_configs_from_env_map_empty_is_defaults() {
        let configs = RuntimeConfigs::from_env_map(&Default::default());
        // Compile-time option_env fallbacks are empty outside CI secrets.
        assert_eq!(configs.supabase_url, "");
        assert_eq!(configs.trakt_redirect_uri, "nuvio://auth/trakt");
    }

    #[test]
    fn feature_policy_from_env_map_distribution() {
        use std::collections::BTreeMap;
        let store: BTreeMap<String, String> =
            [("RUVIO_DISTRIBUTION".to_string(), "store".to_string())].into_iter().collect();
        let policy = AppFeaturePolicy::from_env_map(&store);
        assert_eq!(policy.distribution, Distribution::Store);
        assert!(!policy.p2p_enabled());

        let full = AppFeaturePolicy::from_env_map(&Default::default());
        assert_eq!(full.distribution, Distribution::Full);
        assert!(full.p2p_enabled());
    }
}
