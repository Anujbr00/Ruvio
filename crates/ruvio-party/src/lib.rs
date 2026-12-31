//! Watch party.
//!
//! Ports `features/party/*`:
//! - `PartyApi.kt` — RPCs (`watch_party_*`), `[p_profile_index]` fallback
//!   when the backend lacks that overload (PGRST202)
//! - `PartyClock.kt` — server-clock anchoring at the best round trip
//! - `PartySync.kt` — expected-position + seek/nudge correction, coordinator
//!   election, own-seek rules, waiting members
//! - `PartyChannel.kt` — private Phoenix channel `watch-party:{partyId}`
//!   with presence keyed by member id and broadcast events
//!   state/state_request/status/control/member_joined/member_left/ended/media/stream/chat
//! - `PartyChat.kt` — message merge/dedupe, history limit 100 / window 200
//! - `PartySourceMatch.kt` — host-source matching against local streams

pub mod sync;

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Instant;

use ruvio_models::*;
use ruvio_supabase::{RealtimeClient, SupabaseClient};

pub use sync::{PartyCorrection, PartySync, OwnSeek};

pub const PARTY_EVENTS: &[&str] = &[
    "state", "state_request", "status", "control", "member_joined", "member_left", "ended", "media", "stream", "chat",
];
pub const COMPANION_EVENTS: &[&str] = &["chat", "media", "member_left", "ended"];

// ---------- Identity ----------

#[derive(Debug, Clone, PartialEq)]
pub struct PartyIdentity {
    pub device_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub avatar_color: Option<String>,
    pub profile_index: Option<i64>,
}

impl PartyIdentity {
    fn identity_params(&self) -> Value {
        json!({
            "p_device_id": self.device_id,
            "p_display_name": self.display_name,
            "p_avatar_url": self.avatar_url,
            "p_avatar_color": self.avatar_color,
        })
    }
}

// ---------- RPC API (PartyApi.kt) ----------

pub struct PartyApi {
    client: SupabaseClient,
}

impl PartyApi {
    pub fn new(client: SupabaseClient) -> Self {
        Self { client }
    }

    async fn call_with_profile(&self, function: &str, profile_index: Option<i64>, params: Value) -> Result<PartySnapshot> {
        match profile_index {
            None => self.call(function, params).await,
            Some(idx) => {
                let mut with_profile = params.clone();
                if let Value::Object(ref mut map) = with_profile {
                    map.entry("p_profile_index".to_string()).or_insert(json!(idx));
                }
                match self.call(function, with_profile).await {
                    Ok(v) => Ok(v),
                    Err(e) if is_missing_function(&e) => self.call(function, params).await,
                    Err(e) => Err(e),
                }
            }
        }
    }

    async fn call(&self, function: &str, params: Value) -> Result<PartySnapshot> {
        let value = self.client.rpc(function, params).await.map_err(|e| anyhow!("{function}: {e}"))?;
        Ok(serde_json::from_value(value)?)
    }

    pub async fn create(&self, identity: &PartyIdentity, media: &PartyMedia, playback: Option<&PartyPlayback>) -> Result<PartySnapshot> {
        let mut params = identity.identity_params();
        if let Value::Object(ref mut map) = params {
            map.insert("p_media".into(), serde_json::to_value(media)?);
            map.insert("p_playback".into(), playback.map(serde_json::to_value).transpose()?.unwrap_or(Value::Null));
        }
        self.call_with_profile("watch_party_create", identity.profile_index, params).await
    }

    pub async fn join(&self, code: &str, identity: &PartyIdentity) -> Result<PartySnapshot> {
        let mut params = identity.identity_params();
        if let Value::Object(ref mut map) = params {
            map.insert("p_code".into(), json!(code));
        }
        self.call_with_profile("watch_party_join", identity.profile_index, params).await
    }

    pub async fn link_profile(&self, device_id: &str, profile_index: i64, member_id: Option<&str>) -> Result<PartySnapshot> {
        self.call(
            "watch_party_link_profile",
            json!({
                "p_device_id": device_id,
                "p_profile_index": profile_index,
                "p_member_id": member_id,
            }),
        )
        .await
    }

    pub async fn preview(&self, code: &str) -> Result<PartyPreview> {
        let value = self.client.rpc("watch_party_preview", json!({ "p_code": code })).await?;
        Ok(serde_json::from_value(value)?)
    }

    pub async fn heartbeat(&self, party_id: &str, device_id: &str) -> Result<PartySnapshot> {
        self.call("watch_party_heartbeat", json!({ "p_party_id": party_id, "p_device_id": device_id })).await
    }

    pub async fn update(
        &self,
        party_id: &str,
        device_id: &str,
        media: Option<&PartyMedia>,
        playback: Option<&PartyPlayback>,
    ) -> Result<PartySnapshot> {
        let mut params = json!({ "p_party_id": party_id, "p_device_id": device_id });
        if let Value::Object(ref mut map) = params {
            if let Some(m) = media {
                map.insert("p_media".into(), serde_json::to_value(m)?);
            }
            if let Some(p) = playback {
                map.insert("p_playback".into(), serde_json::to_value(p)?);
            }
        }
        self.call("watch_party_update", params).await
    }

    pub async fn leave(&self, party_id: &str, device_id: &str) -> Result<PartySnapshot> {
        self.call("watch_party_leave", json!({ "p_party_id": party_id, "p_device_id": device_id })).await
    }

    pub async fn end(&self, party_id: &str, device_id: &str) -> Result<PartySnapshot> {
        self.call("watch_party_end", json!({ "p_party_id": party_id, "p_device_id": device_id })).await
    }

    pub async fn set_host_only(&self, party_id: &str, device_id: &str, host_only: bool) -> Result<PartySnapshot> {
        self.call(
            "watch_party_set_host_only",
            json!({ "p_party_id": party_id, "p_device_id": device_id, "p_host_only": host_only }),
        )
        .await
    }

    pub async fn remove_member(&self, party_id: &str, device_id: &str, member_id: &str) -> Result<PartySnapshot> {
        self.call(
            "watch_party_remove_member",
            json!({ "p_party_id": party_id, "p_device_id": device_id, "p_member_id": member_id }),
        )
        .await
    }

    pub async fn send_message(&self, party_id: &str, device_id: &str, body: &str, client_id: &str) -> Result<PartyChatSendResult> {
        let value = self
            .client
            .rpc(
                "watch_party_send_message",
                json!({
                    "p_party_id": party_id,
                    "p_device_id": device_id,
                    "p_body": body,
                    "p_client_id": client_id,
                }),
            )
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    pub async fn list_messages(&self, party_id: &str, device_id: &str, after: Option<i64>) -> Result<PartyChatHistory> {
        let mut params = json!({ "p_party_id": party_id, "p_device_id": device_id });
        if let (Some(after), Value::Object(ref mut map)) = (after, &mut params) {
            map.insert("p_after".into(), json!(after));
        }
        let value = self.client.rpc("watch_party_list_messages", params).await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Server clock (epoch ms).
    pub async fn clock(&self) -> Result<i64> {
        let value = self.client.rpc_empty("watch_party_clock").await?;
        parse_long(&value).ok_or_else(|| anyhow!("watch_party_clock: not a number"))
    }

    pub async fn enabled(&self) -> Result<bool> {
        let value = self.client.rpc_empty("watch_party_enabled").await?;
        Ok(match &value {
            Value::Bool(b) => *b,
            Value::String(s) => s.trim().eq_ignore_ascii_case("true"),
            other => other.to_string().trim().eq_ignore_ascii_case("true"),
        })
    }
}

fn is_missing_function(error: &anyhow::Error) -> bool {
    // PostgREST PGRST202 == function not found in schema cache.
    let text = format!("{error:#}");
    text.contains("PGRST202") || text.contains("Could not find the function")
}

fn parse_long(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

// ---------- Server clock (PartyClock.kt) ----------

/// Anchors local monotonic time to the server clock using the best
/// (lowest) round-trip sample; all other samples are ignored — exactly
/// Kotlin's `addSample` rule.
#[derive(Debug)]
pub struct PartyClock {
    anchor_server_ms: Option<i64>,
    anchor_instant: Option<Instant>,
    best_round_trip_ms: i64,
    wall_clock_ms: fn() -> i64,
}

impl Default for PartyClock {
    fn default() -> Self {
        Self::new(|| chrono::Utc::now().timestamp_millis())
    }
}

impl PartyClock {
    pub fn new(wall_clock_ms: fn() -> i64) -> Self {
        Self { anchor_server_ms: None, anchor_instant: None, best_round_trip_ms: i64::MAX, wall_clock_ms }
    }

    pub fn is_synced(&self) -> bool {
        self.anchor_server_ms.is_some()
    }

    pub fn mark(&self) -> Instant {
        Instant::now()
    }

    pub fn now_ms(&self) -> i64 {
        match (self.anchor_server_ms, self.anchor_instant) {
            (Some(server), Some(anchor)) => server + anchor.elapsed().as_millis() as i64,
            _ => (self.wall_clock_ms)(),
        }
    }

    pub fn add_sample(&mut self, server_ms: i64, sent_at: Instant) {
        let round_trip = sent_at.elapsed().as_millis() as i64;
        let round_trip = round_trip.max(0);
        if round_trip > self.best_round_trip_ms {
            return;
        }
        self.best_round_trip_ms = round_trip;
        self.anchor_server_ms = Some(server_ms + round_trip / 2);
        self.anchor_instant = Some(Instant::now());
    }

    pub fn reset(&mut self) {
        self.anchor_server_ms = None;
        self.anchor_instant = None;
        self.best_round_trip_ms = i64::MAX;
    }
}

impl Clone for PartyClock {
    fn clone(&self) -> Self {
        Self {
            anchor_server_ms: self.anchor_server_ms,
            anchor_instant: self.anchor_instant,
            best_round_trip_ms: self.best_round_trip_ms,
            wall_clock_ms: self.wall_clock_ms,
        }
    }
}

// ---------- Realtime channel (PartyChannel.kt) ----------

/// Private channel `watch-party:{partyId}`, presence keyed by member id,
/// broadcast without self-echo or ack (Kotlin config).
pub struct PartyChannel {
    realtime: RealtimeClient,
    topic: String,
    member_id: String,
    joined: bool,
}

impl PartyChannel {
    pub async fn open(realtime: RealtimeClient, party_id: &str, member_id: &str) -> Result<Self> {
        let topic = format!("watch-party:{party_id}");
        let join_payload = json!({
            "config": {
                "broadcast": { "self": false, "ack": false },
                "presence": { "key": member_id },
            },
        });
        let mut channel = Self { realtime, topic: topic.clone(), member_id: member_id.to_string(), joined: false };
        let _rx = channel.realtime.subscribe(&topic, join_payload).await?;
        channel.joined = true;
        Ok(channel)
    }

    pub fn is_connected(&self) -> bool {
        self.joined
    }

    pub async fn send(&self, event: &str, payload: &Value) -> Result<()> {
        if !self.joined {
            return Ok(());
        }
        self.realtime.broadcast(&self.topic, event, payload.clone()).await
    }

    /// `presence track` — Phoenix `presence` push with the presence payload.
    pub async fn track(&self, presence: &PartyPresence) -> Result<()> {
        if !self.joined {
            return Ok(());
        }
        let payload = serde_json::to_value(presence)?;
        self.realtime.broadcast(&self.topic, "presence", payload).await
    }

    pub async fn close(&mut self) -> Result<()> {
        self.joined = false;
        self.realtime.broadcast(&self.topic, "phx_leave", json!({})).await
    }

    pub fn member_id(&self) -> &str {
        &self.member_id
    }
}

pub fn encode_presence(presence: &PartyPresence) -> Value {
    serde_json::to_value(presence).unwrap_or(Value::Null)
}

// ---------- Source matching (PartySourceMatch.kt) ----------

/// `PartySource` is owned by ruvio-models; the Kotlin
/// `PartySource.matchesStream` helper lives on this extension trait.
pub trait PartySourceExt {
    fn matches_stream(&self, stream: &StreamItem) -> bool;
}

impl PartySourceExt for PartySource {
    /// Does this host source describe the same file as a local stream?
    fn matches_stream(&self, stream: &StreamItem) -> bool {
        let hash = self.info_hash.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let stream_hash = stream.p2p_info_hash();
        if let (Some(hash), Some(stream_hash)) = (hash, stream_hash.as_deref()) {
            let index_ok = match (self.file_idx, stream.p2p_file_idx()) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
            return hash.eq_ignore_ascii_case(stream_hash) && index_ok;
        }
        let file = self.filename.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let stream_file = stream
            .behavior_hints
            .filename
            .as_deref()
            .or_else(|| stream.client_resolve.as_ref().and_then(|cr| cr.filename.as_deref()))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let (Some(file), Some(stream_file)) = (file, stream_file) {
            return file.eq_ignore_ascii_case(stream_file);
        }
        let Some(label) = self.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        stream.addon_id == self.addon_id.clone().unwrap_or_default()
            && stream.stream_label().trim().eq_ignore_ascii_case(label)
    }
}

// ---------- Chat (PartyChat.kt merge rules) ----------

pub const CHAT_HISTORY_LIMIT: usize = 100;
pub const CHAT_MESSAGE_LIMIT: usize = 200;
pub const CHAT_CLIENT_ID_LENGTH: usize = 20;
const CHAT_CLIENT_ID_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Random 20-char client id for send dedupe (Kotlin alphabet).
pub fn new_chat_client_id() -> String {
    let mut buf = [0u8; CHAT_CLIENT_ID_LENGTH];
    // uuid provides entropy; fold its bytes into the alphabet.
    let bytes = uuid::Uuid::new_v4().into_bytes();
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = CHAT_CLIENT_ID_ALPHABET[(bytes[i % bytes.len()] as usize) % CHAT_CLIENT_ID_ALPHABET.len()];
    }
    String::from_utf8_lossy(&buf).to_string()
}

pub fn trim_chat_body(text: &str) -> String {
    text.trim().chars().take(PARTY_CHAT_MAX_LENGTH).collect()
}

/// Merge a server payload into the local list: dedupe by id/client_id,
/// `mine` flags own messages, sorted by sent_at, windowed to 200.
pub fn merge_chat_messages(local: &[PartyChatMessage], incoming: &[PartyChatPayload], own_member_ids: &std::collections::BTreeSet<String>) -> Vec<PartyChatMessage> {
    let mut by_key: BTreeMap<String, PartyChatMessage> = BTreeMap::new();
    for msg in local {
        by_key.insert(msg.key.clone(), msg.clone());
    }
    for payload in incoming {
        let key = payload
            .client_id
            .clone()
            .filter(|c| !c.is_empty())
            .map(|c| format!("client:{c}"))
            .unwrap_or_else(|| format!("id:{}", payload.id));
        // The server echo of one of my own pending messages must stay
        // marked mine even when the payload itself doesn't say so
        // (Kotlin mergePartyChat replaces the pending local copy).
        let mine = payload.mine
            || own_member_ids.contains(&payload.member_id)
            || by_key.get(&key).map(|e| e.mine).unwrap_or(false);
        by_key.insert(
            key.clone(),
            PartyChatMessage {
                key,
                id: Some(payload.id),
                member_id: payload.member_id.clone(),
                name: payload.name.clone(),
                avatar_url: payload.avatar_url.clone(),
                avatar_color: payload.avatar_color.clone(),
                body: payload.body.clone(),
                sent_at: payload.sent_at,
                mine,
                client_id: payload.client_id.clone(),
                status: PartyChatStatus::Sent,
            },
        );
    }
    let mut out: Vec<PartyChatMessage> = by_key.into_values().collect();
    out.sort_by_key(|m| m.sent_at);
    if out.len() > CHAT_MESSAGE_LIMIT {
        out = out.split_off(out.len() - CHAT_MESSAGE_LIMIT);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_keeps_best_sample() {
        let mut clock = PartyClock::default();
        let t0 = Instant::now();
        clock.add_sample(1_000_000, t0);
        let anchored = clock.now_ms();
        assert!((999_000..1_002_000).contains(&anchored));
        // A slower sample must not re-anchor.
        std::thread::sleep(std::time::Duration::from_millis(5));
        clock.add_sample(2_000_000, t0);
        assert!((999_000..1_002_000).contains(&clock.now_ms()));
    }

    #[test]
    fn chat_dedupes_by_client_id() {
        let local = vec![PartyChatMessage {
            key: "client:abc".into(), id: None, member_id: "me".into(), name: "Me".into(),
            avatar_url: None, avatar_color: None, body: "hi".into(), sent_at: 10, mine: true,
            client_id: Some("abc".into()), status: PartyChatStatus::Sending,
        }];
        let incoming = vec![PartyChatPayload {
            id: 42, member_id: "me".into(), name: "Me".into(), avatar_url: None, avatar_color: None,
            body: "hi".into(), client_id: Some("abc".into()), sent_at: 11, mine: false,
        }];
        let merged = merge_chat_messages(&local, &incoming, &Default::default());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, Some(42));
        assert!(merged[0].mine);
    }
}
