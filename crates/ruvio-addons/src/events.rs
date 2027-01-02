//! Tracking-addon event dispatch.
//! Ports `features/addons/AddonEvents.kt`: player/library
//! actions are routed to each active addon's `player`/`library`
//! resource, serialized per addon through its own queue, with a
//! 10 s timeout and failures swallowed (logged in Kotlin).
//!
//! Kotlin uses a singleton object with its own scope; the Rust
//! version is a constructed handle whose router task starts in
//! [`AddonEventDispatcher::new`] (call inside the tokio runtime).

use std::collections::HashMap;
use std::time::Duration;

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use ruvio_net::HttpClient;

use crate::repository::AddonRepository;
use crate::{AddonHttpClient, ADDON_PLAYER_RESOURCE, ADDON_LIBRARY_RESOURCE};

/// Kotlin `AddonPlayerAction` (wire values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddonPlayerAction {
    Start,
    Pause,
    Stop,
}

impl AddonPlayerAction {
    pub fn wire_value(&self) -> &'static str {
        match self {
            AddonPlayerAction::Start => "start",
            AddonPlayerAction::Pause => "pause",
            AddonPlayerAction::Stop => "stop",
        }
    }
}

/// Kotlin `AddonLibraryAction` (wire values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddonLibraryAction {
    LibraryAdd,
    LibraryRemove,
    Watched,
    Unwatched,
}

impl AddonLibraryAction {
    pub fn wire_value(&self) -> &'static str {
        match self {
            AddonLibraryAction::LibraryAdd => "libraryAdd",
            AddonLibraryAction::LibraryRemove => "libraryRemove",
            AddonLibraryAction::Watched => "watched",
            AddonLibraryAction::Unwatched => "unwatched",
        }
    }
}

/// Kotlin `AddonPlayerEventTarget(type, videoId)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonPlayerEventTarget {
    pub media_type: String,
    pub video_id: String,
}

/// Kotlin `LIBRARY_EVENT_VIDEOS_COUNT`.
pub const LIBRARY_EVENT_VIDEOS_COUNT: usize = 100;
/// Kotlin `EVENT_TIMEOUT_MS`.
pub const EVENT_TIMEOUT_MS: u64 = 10_000;

/// Kotlin `ServerItemRef.isServerId` (`srv1:` prefix,
/// ServerModels.kt): server-scoped ids are never sent to addons.
pub fn is_server_id(id: &str) -> bool {
    id.starts_with("srv1:")
}

/// Kotlin `libraryVideoIdChunks`: drop blanks, dedupe (first
/// occurrence wins), chunk by 100.
pub fn library_video_id_chunks(video_ids: &[String]) -> Vec<Vec<String>> {
    let mut seen = std::collections::HashSet::new();
    let filtered: Vec<String> = video_ids
        .iter()
        .filter(|id| !id.trim().is_empty())
        .filter(|id| seen.insert((*id).clone()))
        .cloned()
        .collect();
    filtered
        .chunks(LIBRARY_EVENT_VIDEOS_COUNT)
        .map(|chunk| chunk.to_vec())
        .collect()
}

/// Kotlin `buildAddonEventUrl`: resource URL with the extras as
/// one encoded `name=value&…` path segment (byte-exact encoding
/// via `encode_addon_path_segment`).
pub fn build_addon_event_url(
    manifest_url: &str,
    resource: &str,
    media_type: &str,
    id: &str,
    extra: &[(String, String)],
) -> String {
    let extra_segment = extra
        .iter()
        .map(|(name, value)| {
            format!(
                "{}={}",
                crate::encode_addon_path_segment(name),
                crate::encode_addon_path_segment(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&");
    crate::build_resource_url(manifest_url, resource, media_type, id, Some(&extra_segment))
}

#[derive(Debug, Clone)]
struct AddonEvent {
    resource: String,
    media_type: String,
    id: String,
    extra: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
struct AddonDelivery {
    #[allow(dead_code)] // Kotlin logs addonId on failure; kept for parity.
    addon_id: String,
    #[allow(dead_code)]
    resource: String,
    url: String,
}

/// Routes player/library events to installed addons (Kotlin
/// `object AddonEventDispatcher`).
pub struct AddonEventDispatcher<H: HttpClient + 'static> {
    events_tx: UnboundedSender<AddonEvent>,
    repository: AddonRepository<H>,
}

impl<H: HttpClient + 'static> AddonEventDispatcher<H> {
    /// Start the router + per-addon delivery queues. Must be
    /// called inside a tokio runtime (spawns tasks), like the
    /// Kotlin object's init scope.
    pub fn new(http: AddonHttpClient<H>, repository: AddonRepository<H>) -> Self {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let router_http = http.clone();
        let router_repository = repository.clone();
        tokio::spawn(async move {
            route_loop(events_rx, router_http, router_repository).await;
        });
        Self {
            events_tx,
            repository,
        }
    }

    /// Kotlin `hasEnabledAddonFor`: any active addon declaring
    /// the resource.
    pub fn has_enabled_addon_for(&self, resource: &str) -> bool {
        self.repository.addons().iter().any(|addon| {
            addon.is_active()
                && addon
                    .manifest
                    .as_ref()
                    .is_some_and(|m| m.resources.iter().any(|r| r.name == resource))
        })
    }

    /// Kotlin `AddonEventDispatcher.player`.
    pub fn player(
        &self,
        target: &AddonPlayerEventTarget,
        action: AddonPlayerAction,
        current_time_ms: i64,
        duration_ms: i64,
    ) {
        self.dispatch(
            ADDON_PLAYER_RESOURCE,
            &target.media_type,
            &target.video_id,
            &[
                ("action".into(), action.wire_value().into()),
                (
                    "currentTime".into(),
                    current_time_ms.max(0).to_string(),
                ),
                ("duration".into(), duration_ms.max(0).to_string()),
            ],
        );
    }

    /// Kotlin `AddonEventDispatcher.library`.
    pub fn library(&self, media_type: &str, id: &str, action: AddonLibraryAction) {
        self.dispatch(
            ADDON_LIBRARY_RESOURCE,
            media_type,
            id,
            &[("action".into(), action.wire_value().into())],
        );
    }

    /// Kotlin `AddonEventDispatcher.libraryVideos`: one event
    /// per 100-id chunk, ids comma-joined into `videoId`.
    pub fn library_videos(
        &self,
        media_type: &str,
        action: AddonLibraryAction,
        video_ids: &[String],
    ) {
        for chunk in library_video_id_chunks(video_ids) {
            self.dispatch(
                ADDON_LIBRARY_RESOURCE,
                media_type,
                "",
                &[
                    ("action".into(), action.wire_value().into()),
                    ("videoId".into(), chunk.join(",")),
                ],
            );
        }
    }

    fn dispatch(
        &self,
        resource: &str,
        media_type: &str,
        id: &str,
        extra: &[(String, String)],
    ) {
        if media_type.trim().is_empty() || id.trim().is_empty() || is_server_id(id) {
            return;
        }
        let _ = self.events_tx.send(AddonEvent {
            resource: resource.to_string(),
            media_type: media_type.to_string(),
            id: id.to_string(),
            extra: extra.to_vec(),
        });
    }
}

async fn route_loop<H: HttpClient + 'static>(
    mut events_rx: UnboundedReceiver<AddonEvent>,
    http: AddonHttpClient<H>,
    repository: AddonRepository<H>,
) {
    let mut queues: HashMap<String, UnboundedSender<AddonDelivery>> = HashMap::new();
    while let Some(event) = events_rx.recv().await {
        let addons = repository.addons();
        let mut seen_transport: std::collections::HashSet<String> = std::collections::HashSet::new();
        for addon in addons.iter().filter(|a| a.is_active()) {
            let Some(manifest) = &addon.manifest else {
                continue;
            };
            if !manifest.supports_resource(&event.resource, &event.media_type, &event.id) {
                continue;
            }
            if !seen_transport.insert(manifest.transport_url.clone()) {
                continue;
            }
            let url = build_addon_event_url(
                &manifest.transport_url,
                &event.resource,
                &event.media_type,
                &event.id,
                &event.extra,
            );
            let queue = queues
                .entry(manifest.transport_url.clone())
                .or_insert_with(|| spawn_delivery_queue(http.clone()));
            let _ = queue.send(AddonDelivery {
                addon_id: manifest.id.clone(),
                resource: event.resource.clone(),
                url,
            });
        }
    }
}

fn spawn_delivery_queue<H: HttpClient + 'static>(
    http: AddonHttpClient<H>,
) -> UnboundedSender<AddonDelivery> {
    let (tx, mut rx): (
        UnboundedSender<AddonDelivery>,
        UnboundedReceiver<AddonDelivery>,
    ) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(delivery) = rx.recv().await {
            // Kotlin: withTimeout(10s) + swallowed failures.
            let _ = tokio::time::timeout(
                Duration::from_millis(EVENT_TIMEOUT_MS),
                http.get_text_with_headers(
                    &delivery.url,
                    &[("Cache-Control".to_string(), "no-cache".to_string())],
                ),
            )
            .await;
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::{AddonProfileProvider, AddonStorage, KvAddonStorage};
    use crate::AddonHttpClient;
    use ruvio_net::{CannedResponse, MockHttpClient};
    use ruvio_storage::{KeyValueStore, MemoryStore};
    use serde_json::json;
    use std::sync::Arc;

    // Mirrors commonTest AddonEventsTest.kt (byte-exact URLs).
    #[test]
    fn library_event_url_encodes_ids_and_extras_and_keeps_manifest_query() {
        let url = build_addon_event_url(
            "https://addon.example/token/manifest.json?lang=pl",
            ADDON_LIBRARY_RESOURCE,
            "series",
            "tt0898266",
            &[
                ("action".into(), "watched".into()),
                (
                    "videoId".into(),
                    "tt0898266:1:1,tt0898266:1:2".into(),
                ),
            ],
        );
        assert_eq!(
            url,
            "https://addon.example/token/library/series/tt0898266/\
             action=watched&videoId=tt0898266%3A1%3A1%2Ctt0898266%3A1%3A2.json?lang=pl"
        );
    }

    #[test]
    fn player_event_url_encodes_the_video_id() {
        let url = build_addon_event_url(
            "http://192.168.1.2:7000/manifest.json",
            ADDON_PLAYER_RESOURCE,
            "series",
            "kitsu:48239:1",
            &[
                ("action".into(), "start".into()),
                ("currentTime".into(), "0".into()),
                ("duration".into(), "1465319".into()),
            ],
        );
        assert_eq!(
            url,
            "http://192.168.1.2:7000/player/series/kitsu%3A48239%3A1/\
             action=start&currentTime=0&duration=1465319.json"
        );
    }

    #[test]
    fn video_ids_are_deduplicated_and_chunked_by_100() {
        let mut ids: Vec<String> = (1..=250).map(|i| format!("tt1:1:{i}")).collect();
        ids.push("tt1:1:1".into());
        ids.push(String::new());
        let chunks = library_video_id_chunks(&ids);
        assert_eq!(
            chunks.iter().map(|c| c.len()).collect::<Vec<_>>(),
            vec![100, 100, 50]
        );
        assert_eq!(chunks[0][0], "tt1:1:1");
        assert_eq!(chunks[2][49], "tt1:1:250");
    }

    struct NoAccount;
    impl crate::repository::AddonAccountProvider for NoAccount {
        fn current_account(&self) -> Option<crate::sync::AddonAccount> {
            None
        }
    }
    struct FixedProfile;
    impl AddonProfileProvider for FixedProfile {
        fn active_profile_id(&self) -> i64 {
            1
        }
        fn active_profile(&self) -> Option<(i64, bool)> {
            Some((1, false))
        }
    }

    #[tokio::test]
    async fn library_events_deliver_and_guards_drop() {
        let mock = Arc::new(MockHttpClient::new());
        let manifest_url = "https://track.example/manifest.json";
        mock.get(
            manifest_url,
            CannedResponse::json(
                200,
                &json!({
                    "id": "org.track",
                    "name": "Track",
                    "version": "1.0.0",
                    "types": ["movie", "series"],
                    "resources": [
                        {"name": "library", "types": ["movie", "series"]},
                        {"name": "player", "types": ["movie", "series"]}
                    ],
                }),
            ),
        );
        let store: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        let storage: Arc<dyn AddonStorage> = Arc::new(KvAddonStorage::new(store));
        let http = AddonHttpClient::with_http(mock.clone());
        let repo = AddonRepository::new(
            storage,
            http.clone(),
            Arc::new(NoAccount),
            Arc::new(FixedProfile),
            Arc::new(crate::sync::DisabledAddonSyncTransport),
        );
        let dispatcher = AddonEventDispatcher::new(http, repo.clone());

        assert!(!dispatcher.has_enabled_addon_for(ADDON_LIBRARY_RESOURCE));
        let installed = repo.add_addon(manifest_url).await.unwrap();
        // Tracking manifest -> consent flow installs it.
        let ruvio_models::AddAddonResult::TrackingConsentRequired(manifest) = installed
        else {
            panic!("expected consent, got {installed:?}");
        };
        repo.install_with_tracking_consent(manifest).await.unwrap();
        assert!(dispatcher.has_enabled_addon_for(ADDON_LIBRARY_RESOURCE));
        assert!(dispatcher.has_enabled_addon_for(ADDON_PLAYER_RESOURCE));
        assert!(!dispatcher.has_enabled_addon_for("catalog"));

        let event_url = "https://track.example/library/movie/tt123/action=watched.json";
        mock.get(event_url, CannedResponse::text(200, "{}"));
        let requests_before = mock.requests().len();
        dispatcher.library("movie", "tt123", AddonLibraryAction::Watched);
        // Guards: blank type, blank id, server id never dispatch.
        dispatcher.library("movie", "srv1:abc", AddonLibraryAction::Watched);
        dispatcher.library("", "tt123", AddonLibraryAction::Watched);
        dispatcher.library("movie", "  ", AddonLibraryAction::Watched);

        for _ in 0..200 {
            if mock
                .requests()
                .iter()
                .filter(|r| r.url == event_url)
                .count()
                == 1
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let recorded = mock.requests();
        let urls: Vec<&str> = recorded
            .iter()
            .skip(requests_before)
            .map(|r| r.url.as_str())
            .collect();
        assert_eq!(urls, vec![event_url], "only the valid event delivered");
    }

}
