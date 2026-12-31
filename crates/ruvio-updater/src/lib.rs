//! App updater.
//!
//! Ports `features/updater/*`:
//! - `AppUpdaterRepository` — GitHub API `repos/NuvioMedia/NuvioMobile`
//!   (`releases/latest` for stable, `releases?per_page=100` for beta),
//!   404 → NoChannelRelease, ABI asset selection (exact ABI → universal/all
//!   → first APK)
//! - `ReleaseSelector` — drop drafts, parse versions, stable channel
//!   excludes prereleases (flag, version suffix, or name pattern
//!   alpha/beta/rc/preview), newest version first
//! - `UpdatePreferences` — persisted channel (defaults from the running
//!   version's prerelease-ness), ignored tag cleared on channel switch
//! - `AppUpdaterPlatform` (expect) — the install/download surface is a
//!   trait here; Android uses PackageInstaller via the UI bridge, desktop
//!   downloads the asset. `NoopUpdaterPlatform` reports unsupported.

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use serde::Deserialize;
use std::sync::OnceLock;

use ruvio_models::*;
use ruvio_storage::KeyValueStore;

pub const GITHUB_REPO: &str = "NuvioMedia/NuvioMobile";
pub const GITHUB_USER_AGENT: &str = "NuvioMobile";

const KEY_CHANNEL: &str = "updater_channel";
const KEY_IGNORED_TAG: &str = "updater_ignored_tag";

// ---------- Platform hook (AppUpdaterPlatform expect) ----------

#[async_trait]
pub trait UpdaterPlatform: Send + Sync {
    fn is_supported(&self) -> bool {
        false
    }
    fn is_debug_build(&self) -> bool {
        false
    }
    fn supported_abis(&self) -> Vec<String> {
        Vec::new()
    }
    async fn download_asset(&self, _asset_url: &str, _asset_name: &str, _on_progress: &(dyn Fn(i64, Option<i64>) + Send + Sync)) -> Result<String> {
        anyhow::bail!("updater platform does not support downloads")
    }
    fn can_request_package_installs(&self) -> bool {
        false
    }
    fn open_unknown_sources_settings(&self) {}
    fn install_downloaded(&self, _path: &str) -> Result<()> {
        anyhow::bail!("updater platform does not support installs")
    }
    fn delete_downloaded(&self, _path: &str) {}
}

/// Desktop/no-op platform: checks work, install is handed to the OS handler.
#[derive(Debug, Default)]
pub struct NoopUpdaterPlatform;

#[async_trait]
impl UpdaterPlatform for NoopUpdaterPlatform {
    fn is_supported(&self) -> bool {
        true
    }
}

// ---------- GitHub DTOs ----------

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GitHubReleaseDto {
    #[serde(default, rename = "tag_name")]
    pub tag_name: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default, rename = "html_url")]
    pub html_url: Option<String>,
    #[serde(default)]
    pub assets: Vec<GitHubAssetDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubAssetDto {
    pub name: String,
    #[serde(rename = "browser_download_url")]
    pub browser_download_url: String,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default, rename = "content_type")]
    pub content_type: Option<String>,
}

/// Stable channel has no eligible release (Kotlin NoChannelReleaseException).
#[derive(Debug)]
pub struct NoChannelRelease;

impl std::fmt::Display for NoChannelRelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no release on this channel")
    }
}

impl std::error::Error for NoChannelRelease {}

// ---------- Release selection ----------

fn prerelease_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:^|[\s._-])(alpha|beta|rc|preview)(?:[\s._-]|$)").unwrap())
}

struct ReleaseCandidate {
    release: GitHubReleaseDto,
    version: SemanticVersion,
    prerelease: bool,
}

pub fn release_version(release: &GitHubReleaseDto) -> Option<SemanticVersion> {
    VersionUtils::parse(release.tag_name.as_deref()).or_else(|| VersionUtils::parse(release.name.as_deref()))
}

pub fn is_prerelease_release(release: &GitHubReleaseDto, version: &SemanticVersion) -> bool {
    release.prerelease
        || !version.prerelease.is_empty()
        || release.name.as_deref().map(|n| prerelease_name_re().is_match(n)).unwrap_or(false)
}

/// Drafts dropped; unparseable versions dropped; stable excludes
/// prereleases; sorted newest-first (ReleaseSelector.kt).
pub fn eligible_releases(releases: Vec<GitHubReleaseDto>, channel: UpdateChannel) -> Vec<GitHubReleaseDto> {
    let mut candidates: Vec<ReleaseCandidate> = releases
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|release| {
            let version = release_version(&release)?;
            let prerelease = is_prerelease_release(&release, &version);
            Some(ReleaseCandidate { release, version, prerelease })
        })
        .filter(|c| channel == UpdateChannel::Beta || !c.prerelease)
        .collect();
    candidates.sort_by(|a, b| b.version.cmp(&a.version));
    candidates.into_iter().map(|c| c.release).collect()
}

/// ABI-matched APK: exact ABI substring first (device order), then
/// universal/all, then any APK (AppUpdaterRepository.chooseBestApkAsset).
pub fn choose_best_apk_asset<'a>(assets: &'a [GitHubAssetDto], supported_abis: &[String]) -> Option<&'a GitHubAssetDto> {
    let apks: Vec<&GitHubAssetDto> = assets
        .iter()
        .filter(|a| {
            a.name.to_ascii_lowercase().ends_with(".apk")
                || a.content_type.as_deref() == Some("application/vnd.android.package-archive")
        })
        .collect();
    for abi in supported_abis {
        if let Some(found) = apks.iter().find(|a| a.name.to_ascii_lowercase().contains(&abi.to_ascii_lowercase())) {
            return Some(found);
        }
    }
    apks.iter()
        .find(|a| {
            let name = a.name.to_ascii_lowercase();
            name.contains("universal") || name.contains("all")
        })
        .copied()
        .or_else(|| apks.first().copied())
}

pub fn select_update_from_releases(releases: Vec<GitHubReleaseDto>, channel: UpdateChannel, supported_abis: &[String]) -> Option<AppUpdate> {
    eligible_releases(releases, channel).into_iter().find_map(|release| {
        let asset = choose_best_apk_asset(&release.assets, supported_abis)?;
        let tag = release
            .tag_name
            .clone()
            .filter(|t| VersionUtils::parse(Some(t)).is_some())
            .unwrap_or_else(|| release.name.clone().unwrap_or_default());
        Some(AppUpdate {
            tag: tag.clone(),
            title: release.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or(tag),
            notes: release.body.clone().unwrap_or_default(),
            release_url: release.html_url.clone(),
            asset_name: asset.name.clone(),
            asset_url: asset.browser_download_url.clone(),
            asset_size_bytes: asset.size,
        })
    })
}

// ---------- Repository ----------

pub struct AppUpdaterRepository {
    client: reqwest::Client,
    repo: String,
}

impl Default for AppUpdaterRepository {
    fn default() -> Self {
        Self::new(GITHUB_REPO)
    }
}

impl AppUpdaterRepository {
    pub fn new(repo: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
            repo: repo.into(),
        }
    }

    pub fn release_path(channel: UpdateChannel) -> &'static str {
        match channel {
            UpdateChannel::Stable => "releases/latest",
            UpdateChannel::Beta => "releases?per_page=100",
        }
    }

    pub async fn get_latest_channel_update(&self, channel: UpdateChannel, supported_abis: &[String]) -> Result<AppUpdate> {
        let url = format!("https://api.github.com/repos/{}/{}", self.repo, Self::release_path(channel));
        let resp = self
            .client
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", GITHUB_USER_AGENT)
            .send()
            .await?;
        let status = resp.status().as_u16();
        if status == 404 {
            return Err(anyhow::Error::new(NoChannelRelease));
        }
        if !(200..300).contains(&status as i32) {
            return Err(anyhow!("GitHub API error: HTTP {status}"));
        }
        let body = resp.text().await?;
        self.select_update_body(&body, channel, supported_abis)
            .ok_or_else(|| anyhow::Error::new(NoChannelRelease))
    }

    pub fn select_update_body(&self, response_body: &str, channel: UpdateChannel, supported_abis: &[String]) -> Option<AppUpdate> {
        let releases: Vec<GitHubReleaseDto> = match channel {
            UpdateChannel::Stable => vec![serde_json::from_str(response_body).ok()?],
            UpdateChannel::Beta => serde_json::from_str(response_body).ok()?,
        };
        select_update_from_releases(releases, channel, supported_abis)
    }
}

// ---------- Preferences ----------

pub struct UpdatePreferences {
    store: std::sync::Arc<dyn KeyValueStore>,
}

impl UpdatePreferences {
    pub fn new(store: std::sync::Arc<dyn KeyValueStore>) -> Self {
        Self { store }
    }

    pub async fn channel(&self, version_name: &str) -> UpdateChannel {
        let stored = self.store.get(KEY_CHANNEL).await.ok().flatten();
        UpdateChannel::from_stored_value(stored.as_deref()).unwrap_or_else(|| UpdateChannel::default_for_version(version_name))
    }

    pub async fn set_channel(&self, channel: UpdateChannel) -> Result<()> {
        self.store.put(KEY_CHANNEL, channel.stored_value()).await.map_err(anyhow::Error::from)?;
        // Switching channel clears the ignored tag (UpdatePreferences.kt).
        self.store.delete(KEY_IGNORED_TAG).await.map_err(anyhow::Error::from)?;
        Ok(())
    }

    pub async fn ignored_tag(&self) -> Option<String> {
        self.store.get(KEY_IGNORED_TAG).await.ok().flatten()
    }

    pub async fn set_ignored_tag(&self, tag: Option<&str>) -> Result<()> {
        match tag {
            Some(tag) => self.store.put(KEY_IGNORED_TAG, tag).await.map_err(anyhow::Error::from),
            None => self.store.delete(KEY_IGNORED_TAG).await.map_err(anyhow::Error::from),
        }
    }
}

// ---------- Controller state (backend slice of AppUpdaterController) ----------

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UpdateCheckOutcome {
    pub update: Option<AppUpdate>,
    pub is_update_available: bool,
    pub show_dialog: bool,
    pub error_message: Option<String>,
    pub no_channel_release: bool,
}

/// The decision half of `checkForUpdates`: fetch → newer? → ignored? →
/// dialog only when forced or not ignored (ignored only suppresses the
/// *automatic* prompt; `force` always shows).
pub async fn check_for_updates(
    repo: &AppUpdaterRepository,
    prefs: &UpdatePreferences,
    platform: &dyn UpdaterPlatform,
    local_version: &str,
    force: bool,
) -> UpdateCheckOutcome {
    let channel = prefs.channel(local_version).await;
    let ignored_tag = prefs.ignored_tag().await;
    match repo.get_latest_channel_update(channel, &platform.supported_abis()).await {
        Ok(update) => {
            let remote_newer = VersionUtils::is_remote_newer(Some(&update.tag), Some(local_version));
            let ignored = ignored_tag.as_deref() == Some(update.tag.as_str());
            UpdateCheckOutcome {
                show_dialog: remote_newer && (force || !ignored),
                is_update_available: remote_newer,
                update: remote_newer.then_some(update),
                error_message: None,
                no_channel_release: false,
            }
        }
        Err(e) => {
            let no_channel = e.downcast_ref::<NoChannelRelease>().is_some();
            UpdateCheckOutcome {
                update: None,
                is_update_available: false,
                show_dialog: force && !no_channel,
                error_message: if force && !no_channel { Some(format!("{e:#}")) } else { None },
                no_channel_release: no_channel,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, name: &str, prerelease: bool) -> GitHubReleaseDto {
        GitHubReleaseDto {
            tag_name: Some(tag.to_string()),
            name: Some(name.to_string()),
            body: None,
            draft: false,
            prerelease,
            html_url: None,
            assets: vec![GitHubAssetDto {
                name: "app-universal.apk".into(),
                browser_download_url: "https://dl/app.apk".into(),
                size: Some(10),
                content_type: None,
            }],
        }
    }

    #[test]
    fn stable_channel_skips_prereleases() {
        let releases = vec![
            release("v2.0.0", "Ruvio 2.0.0", false),
            release("v3.0.0-beta.1", "Ruvio 3.0.0 beta", true),
            release("v9.9.9", "Beta jam", false), // name contains beta -> prerelease by name
        ];
        let stable = eligible_releases(releases.clone(), UpdateChannel::Stable);
        assert_eq!(stable.len(), 1);
        assert_eq!(stable[0].tag_name.as_deref(), Some("v2.0.0"));
        let beta = eligible_releases(releases, UpdateChannel::Beta);
        assert_eq!(beta.len(), 3);
        assert_eq!(beta[0].tag_name.as_deref(), Some("v9.9.9"));
    }

    #[test]
    fn abi_preference() {
        let assets = vec![
            GitHubAssetDto { name: "app-arm64-v8a.apk".into(), browser_download_url: "a".into(), size: None, content_type: None },
            GitHubAssetDto { name: "app-universal.apk".into(), browser_download_url: "u".into(), size: None, content_type: None },
        ];
        assert_eq!(
            choose_best_apk_asset(&assets, &["x86_64".into()]).unwrap().browser_download_url,
            "u"
        );
        assert_eq!(
            choose_best_apk_asset(&assets, &["arm64-v8a".into()]).unwrap().browser_download_url,
            "a"
        );
    }

    #[test]
    fn semver_ordering_with_prerelease() {
        assert!(VersionUtils::parse(Some("1.2.3")).unwrap() > VersionUtils::parse(Some("1.2.3-alpha")).unwrap());
        assert!(VersionUtils::parse(Some("1.0.0-alpha.2")).unwrap() > VersionUtils::parse(Some("1.0.0-alpha.1")).unwrap());
        assert!(VersionUtils::is_remote_newer(Some("v2.0.0"), Some("1.9.9")));
        assert!(!VersionUtils::is_remote_newer(Some("junk"), Some("1.0.0")));
    }
}
