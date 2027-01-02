//! Minimal Supabase Realtime client (Phoenix channels protocol v2).
//!
//! Ports the Kotlin app's Realtime usage (3s reconnect, custom realtime URL)
//! to a small Rust implementation:
//! - connect `wss://…/realtime/v1/websocket?apikey=…&vsn=2.0.0`
//! - `phx_join` a topic with `{config: {broadcast: {self: true}, presence: {key}}}`-style
//!   payloads supplied by the caller
//! - 15s `phoenix` heartbeat
//! - inbound messages fanned out per-topic to `tokio::mpsc` receivers
//!
//! Presence extensions and Postgres-changes payloads are passed through as
//! raw JSON `payload`, which is all Nuvio's party/sync features need.

use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tokio_tungstenite::tungstenite::Message;

use ruvio_net::HttpCore;

#[derive(Debug, Clone)]
pub struct RealtimeMessage {
    pub topic: String,
    pub event: String,
    pub payload: Value,
    pub reference: Option<String>,
}

type SenderMap = Arc<Mutex<HashMap<String, mpsc::Sender<RealtimeMessage>>>>;

#[derive(Clone)]
pub struct RealtimeClient {
    http: HttpCore,
    senders: SenderMap,
    outbound: Arc<Mutex<Option<futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
        Message,
    >>>>,
    ref_counter: Arc<Mutex<u64>>,
}

impl RealtimeClient {
    pub async fn connect(http: HttpCore) -> Result<Self> {
        let base = http.endpoints().realtime_url();
        let base = base.replace("/realtime/v1?nuvio_realtime=1", "/realtime/v1/websocket?nuvio_realtime=1");
        let key = http.configuration().publishable_key.clone();
        let url = format!("{base}&apikey={key}&vsn=2.0.0");
        let (stream, _resp) = tokio_tungstenite::connect_async(&url)
            .await
            .map_err(|e| anyhow!("realtime connect failed: {e}"))?;
        let (sink, mut source) = stream.split();
        let senders: SenderMap = Arc::new(Mutex::new(HashMap::new()));
        let client = Self {
            http,
            senders: senders.clone(),
            outbound: Arc::new(Mutex::new(Some(sink))),
            ref_counter: Arc::new(Mutex::new(0)),
        };

        // Reader task: fan out by topic.
        let reader_senders = senders.clone();
        tokio::spawn(async move {
            while let Some(msg) = source.next().await {
                let Ok(Message::Text(text)) = msg else { continue };
                let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                let topic = value.get("topic").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let event = value.get("event").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let payload = value.get("payload").cloned().unwrap_or(Value::Null);
                let reference = value
                    .get("ref")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let message = RealtimeMessage { topic: topic.clone(), event, payload, reference };
                let map = reader_senders.lock().await;
                if let Some(tx) = map.get(&topic) {
                    let _ = tx.try_send(message);
                }
            }
        });

        // Heartbeat task (15s, Supabase default).
        let heartbeat = client.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                let _ = heartbeat.send_raw("phoenix", "heartbeat", json!({})).await;
            }
        });

        Ok(client)
    }

    async fn next_ref(&self) -> String {
        let mut guard = self.ref_counter.lock().await;
        *guard += 1;
        guard.to_string()
    }

    pub async fn send_raw(&self, topic: &str, event: &str, payload: Value) -> Result<()> {
        let reference = self.next_ref().await;
        let frame = json!({
            "topic": topic,
            "event": event,
            "payload": payload,
            "ref": reference,
        });
        let text = frame.to_string();
        let mut guard = self.outbound.lock().await;
        if let Some(sink) = guard.as_mut() {
            sink.send(Message::Text(text.into()))
                .await
                .map_err(|e| anyhow!("realtime send failed: {e}"))?;
        }
        Ok(())
    }

    /// Join a channel topic and register a receiver for its messages
    /// (e.g. topic `party:{code}` — see ruvio-party).
    pub async fn subscribe(&self, topic: &str, join_payload: Value) -> Result<mpsc::Receiver<RealtimeMessage>> {
        let access_token = self.http.access_token().unwrap_or_default();
        let mut payload = join_payload;
        if let Value::Object(ref mut map) = payload {
            map.entry("access_token".to_string()).or_insert(Value::String(access_token));
        }
        let (tx, rx) = mpsc::channel(256);
        self.senders.lock().await.insert(topic.to_string(), tx);
        self.send_raw(topic, "phx_join", payload).await?;
        Ok(rx)
    }

    /// Broadcast on an already-joined topic.
    pub async fn broadcast(&self, topic: &str, event: &str, payload: Value) -> Result<()> {
        self.send_raw(topic, event, payload).await
    }

    pub async fn set_access_token(&self, topic: &str, token: &str) -> Result<()> {
        self.send_raw(topic, "access_token", json!({ "access_token": token })).await
    }
}
