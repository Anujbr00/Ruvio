//! Collections / folders + calendar models.
//! Ports: `features/collection/CollectionModels.kt`, `features/calendar/CalendarModels.kt`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FolderViewMode {
    Grid,
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionFolder {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "itemIds")]
    pub item_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "sortOrder")]
    pub sort_order: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<CollectionFolder>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "createdAt")]
    pub created_at_epoch_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "updatedAt")]
    pub updated_at_epoch_ms: Option<i64>,
}

/// Blob shape synced by `sync_push_collections` / `sync_pull_collections`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SupabaseCollectionBlob {
    pub collections: Vec<Collection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarEpisode {
    pub series_id: String,
    pub video_id: String,
    pub season: i64,
    pub episode: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "airDate")]
    pub air_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarSeries {
    pub id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpisodeSchedule {
    #[serde(rename = "airDate")]
    pub air_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "airTimeLocalMs")]
    pub air_time_local_ms: Option<i64>,
}

pub enum EpisodeScheduleResult {
    Found(EpisodeSchedule),
    NotFound,
    Unknown,
}
