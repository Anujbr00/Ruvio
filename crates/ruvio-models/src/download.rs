//! Download models.
//! Ports: `features/downloads/DownloadsModels.kt`.

use serde::{Deserialize, Serialize};

use crate::stream::StreamSubtitle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    Downloading,
    Paused,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadTorrentSource {
    pub info_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fileIdx")]
    pub file_idx: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trackers: Vec<String>,
}

/// Subtitle request forwarded to subtitle addons when a download finishes
/// (subset of Kotlin's `SubtitleAddonRequest`, kept wire-compatible here).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubtitleAddonRequest {
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
    #[serde(rename = "parentMetaId")]
    pub parent_meta_id: String,
    #[serde(rename = "parentMetaType")]
    pub parent_meta_type: String,
    #[serde(rename = "videoId")]
    pub video_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "seasonNumber")]
    pub season_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "episodeNumber")]
    pub episode_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "episodeTitle")]
    pub episode_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "episodeThumbnail")]
    pub episode_thumbnail: Option<String>,
    #[serde(rename = "streamTitle")]
    pub stream_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "streamSubtitle")]
    pub stream_subtitle: Option<String>,
    #[serde(rename = "providerName")]
    pub provider_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "providerAddonId")]
    pub provider_addon_id: Option<String>,
    #[serde(rename = "sourceUrl")]
    pub source_url: String,
    #[serde(default, rename = "sourceHeaders")]
    pub source_headers: Vec<(String, String)>,
    #[serde(default, rename = "sourceResponseHeaders")]
    pub source_response_headers: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "torrentSource")]
    pub torrent_source: Option<DownloadTorrentSource>,
    #[serde(default, rename = "subtitleRequests")]
    pub subtitle_requests: Vec<SubtitleAddonRequest>,
    #[serde(default, rename = "sourceSubtitles")]
    pub source_subtitles: Vec<StreamSubtitle>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "localFileUri")]
    pub local_file_uri: Option<String>,
    #[serde(rename = "fileName")]
    pub file_name: String,
    pub status: DownloadStatus,
    #[serde(default, rename = "downloadedBytes")]
    pub downloaded_bytes: i64,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "totalBytes")]
    pub total_bytes: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "errorMessage")]
    pub error_message: Option<String>,
    #[serde(rename = "createdAtEpochMs")]
    pub created_at_epoch_ms: i64,
    #[serde(rename = "updatedAtEpochMs")]
    pub updated_at_epoch_ms: i64,
}

impl DownloadItem {
    pub fn is_episode(&self) -> bool {
        self.season_number.is_some() && self.episode_number.is_some()
    }

    pub fn is_playable(&self) -> bool {
        self.status == DownloadStatus::Completed
            && self.local_file_uri.as_deref().map(|u| !u.trim().is_empty()).unwrap_or(false)
    }

    pub fn progress_fraction(&self) -> f64 {
        match self.total_bytes {
            Some(t) if t > 0 => (self.downloaded_bytes as f64 / t as f64).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    pub fn logical_content_key(&self) -> String {
        if self.is_episode() {
            format!(
                "{}|{}|{}",
                self.parent_meta_id.trim(),
                self.season_number.unwrap_or(-1),
                self.episode_number.unwrap_or(-1)
            )
        } else {
            format!("{}|movie", self.parent_meta_id.trim())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadEnqueueResult {
    Started,
    Replaced,
    MissingUrl,
    UnsupportedFormat,
    P2pDisabled,
}

/// Series downloads sort by season/episode, then title (DownloadsModels comparator).
pub fn download_series_episode_cmp(a: &DownloadItem, b: &DownloadItem) -> std::cmp::Ordering {
    a.season_number
        .unwrap_or(i64::MIN)
        .cmp(&b.season_number.unwrap_or(i64::MIN))
        .then_with(|| a.episode_number.unwrap_or(i64::MIN).cmp(&b.episode_number.unwrap_or(i64::MIN)))
        .then_with(|| a.title.cmp(&b.title))
}
