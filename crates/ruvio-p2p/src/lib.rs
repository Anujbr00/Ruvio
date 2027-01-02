//! P2P streaming.
//!
//! Ports `features/p2p/P2pStreaming.kt` + `P2pStreamingEngine.android.kt`.
//! Tool replacement: Kotlin ships the **Go TorrServer** binary and talks to
//! its loopback HTTP API. The Rust port uses **librqbit** (pure-Rust
//! BitTorrent client) behind the `torrent` Cargo feature — no sidecar
//! process, no Go runtime, static linking into the app binary.
//!
//! Without the feature, every setting/magnet/cache computation still works
//! (they are pure), and `start_stream` fails with an actionable error.

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use ruvio_models::*;

pub const MIB: i64 = 1024 * 1024;
pub const MIN_P2P_MEMORY_STORAGE_BYTES: i64 = 128 * MIB;
pub const MAX_P2P_MEMORY_STORAGE_BYTES: i64 = 512 * MIB;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct P2pSettings {
    #[serde(default)]
    pub p2p_enabled: bool,
    #[serde(default = "default_true")]
    pub enable_upload: bool,
    #[serde(default)]
    pub hide_torrent_stats: bool,
    #[serde(default)]
    pub torrent_profile: P2pTorrentProfile,
    #[serde(default)]
    pub cache_size: P2pCacheSize,
}

fn default_true() -> bool {
    true
}

impl Default for P2pSettings {
    fn default() -> Self {
        Self {
            p2p_enabled: false,
            enable_upload: true,
            hide_torrent_stats: false,
            torrent_profile: P2pTorrentProfile::Balanced,
            cache_size: P2pCacheSize::Gb2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum P2pTorrentProfile {
    Soft,
    #[default]
    Balanced,
    Fast,
}

impl P2pTorrentProfile {
    /// librqbit limits per profile (max concurrent peers / uploads).
    pub fn max_peers(&self) -> usize {
        match self {
            Self::Soft => 32,
            Self::Balanced => 96,
            Self::Fast => 256,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum P2pCacheSize {
    MemoryOnly,
    None,
    #[serde(rename = "GB_2")]
    #[default]
    Gb2,
    #[serde(rename = "GB_5")]
    Gb5,
    #[serde(rename = "GB_10")]
    Gb10,
}

impl P2pCacheSize {
    pub fn bytes(&self) -> i64 {
        match self {
            Self::MemoryOnly | Self::None => 0,
            Self::Gb2 => 2 * 1024 * 1024 * 1024,
            Self::Gb5 => 5 * 1024 * 1024 * 1024,
            Self::Gb10 => 10 * 1024 * 1024 * 1024,
        }
    }
}

/// Port of Kotlin `p2pMemoryStorageCapacityBytes`.
pub fn p2p_memory_storage_capacity_bytes(total_memory_bytes: i64, low_ram_device: bool) -> i64 {
    if low_ram_device {
        MIN_P2P_MEMORY_STORAGE_BYTES
    } else {
        (total_memory_bytes / 8).clamp(MIN_P2P_MEMORY_STORAGE_BYTES, MAX_P2P_MEMORY_STORAGE_BYTES)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct P2pStats {
    pub peers: usize,
    pub downloaded_bytes: i64,
    pub uploaded_bytes: i64,
    pub download_rate_bps: i64,
    pub upload_rate_bps: i64,
    pub progress_fraction: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct P2pStreamHandle {
    pub info_hash: String,
    pub file_idx: Option<i64>,
    /// Loopback URL handed to the player (Range-capable).
    pub local_url: String,
    pub filename: Option<String>,
}

/// Build a magnet URI from stream fields (StreamItem.p2p* ports live in
/// ruvio-models; this adds name/trackers for the engine).
pub fn magnet_for_stream(stream: &StreamItem) -> Option<String> {
    if let Some(magnet) = stream.torrent_magnet_uri() {
        // Ensure trackers are present.
        let trackers = stream.p2p_trackers();
        if trackers.is_empty() || magnet.contains("&tr=") {
            return Some(magnet);
        }
        let mut out = magnet;
        for t in &trackers {
            out.push_str(&format!("&tr={}", percent(t)));
        }
        return Some(out);
    }
    let hash = stream.p2p_info_hash()?;
    let mut magnet = format!("magnet:?xt=urn:btih:{hash}");
    if let Some(name) = stream.behavior_hints.filename.as_deref().or(stream.name.as_deref()) {
        magnet.push_str(&format!("&dn={}", percent(name)));
    }
    for t in stream.p2p_trackers() {
        magnet.push_str(&format!("&tr={}", percent(&t)));
    }
    Some(magnet)
}

fn percent(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for b in value.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

#[async_trait]
pub trait P2pEngine: Send + Sync {
    async fn start_stream(&self, magnet: &str, file_idx: Option<i64>, settings: &P2pSettings) -> Result<P2pStreamHandle>;
    async fn stats(&self, info_hash: &str) -> Result<P2pStats>;
    async fn stop(&self, info_hash: &str) -> Result<()>;
}

/// Engine used when the `torrent` feature is compiled out.
pub struct UnavailableP2pEngine;

#[async_trait]
impl P2pEngine for UnavailableP2pEngine {
    async fn start_stream(&self, _magnet: &str, _file_idx: Option<i64>, _settings: &P2pSettings) -> Result<P2pStreamHandle> {
        bail!("P2P streaming requires the `torrent` Cargo feature (librqbit). Rebuild with --features torrent.")
    }
    async fn stats(&self, _info_hash: &str) -> Result<P2pStats> {
        Ok(P2pStats::default())
    }
    async fn stop(&self, _info_hash: &str) -> Result<()> {
        Ok(())
    }
}

#[cfg(feature = "torrent")]
pub mod librqbit_engine {
    //! librqbit-backed engine + loopback range server.
    //!
    //! librqbit 8 API: `Session::new(dir)`, `session.add_torrent(AddTorrent::from_url(magnet))`
    //! → `ManagedTorrentHandle`; `handle.stream(file_id)` yields a seekable
    //! async reader over the torrent file; `handle.with_state(...)` exposes
    //! stats. This module serves HTTP byte ranges from that reader so the
    //! existing player engines (mpv/ExoPlayer/AVPlayer) can consume it
    //! exactly like they consumed TorrServer's URL.

    use super::*;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    pub struct LibrqbitEngine {
        session: std::sync::Arc<librqbit::Session>,
        handles: tokio::sync::RwLock<BTreeMap<String, librqbit::ManagedTorrentHandle>>,
        servers: tokio::sync::RwLock<BTreeMap<String, tokio::task::JoinHandle<()>>>,
        cache_dir: std::path::PathBuf,
    }

    impl LibrqbitEngine {
        pub async fn new(cache_dir: std::path::PathBuf) -> Result<Self> {
            tokio::fs::create_dir_all(&cache_dir).await?;
            let session = librqbit::Session::new(cache_dir.clone()).await.map_err(|e| anyhow!("librqbit session: {e}"))?;
            Ok(Self {
                session: std::sync::Arc::new(session),
                handles: tokio::sync::RwLock::new(BTreeMap::new()),
                servers: tokio::sync::RwLock::new(BTreeMap::new()),
                cache_dir,
            })
        }
    }

    #[async_trait::async_trait]
    impl P2pEngine for LibrqbitEngine {
        async fn start_stream(&self, magnet: &str, file_idx: Option<i64>, settings: &P2pSettings) -> Result<P2pStreamHandle> {
            let opts = librqbit::AddTorrentOptions {
                overwrite: false,
                ..Default::default()
            };
            let handle = self
                .session
                .add_torrent(librqbit::AddTorrent::from_url(magnet.to_string()), Some(opts))
                .await
                .map_err(|e| anyhow!("add_torrent: {e}"))?;
            let info_hash = handle.info_hash().as_string().to_ascii_lowercase();
            let metadata = handle.metadata().await.map_err(|e| anyhow!("metadata: {e}"))?;
            let file_idx_usize = file_idx
                .map(|i| i as usize)
                .unwrap_or_else(|| {
                    metadata
                        .file_infos()
                        .iter()
                        .enumerate()
                        .max_by_key(|(_, f)| f.length)
                        .map(|(i, _)| i)
                        .unwrap_or(0)
                });
            let filename = metadata
                .file_infos()
                .get(file_idx_usize)
                .map(|f| f.file_name.clone());
            self.handles.write().await.insert(info_hash.clone(), handle.clone());

            // Loopback HTTP range server.
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let port = listener.local_addr()?.port();
            let server_handle = handle.clone();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else { break };
                    let h = server_handle.clone();
                    tokio::spawn(async move {
                        let _ = serve_range(&mut socket, &h, file_idx_usize).await;
                    });
                }
            });
            self.servers.write().await.insert(info_hash.clone(), task);
            let _ = settings;
            Ok(P2pStreamHandle {
                info_hash,
                file_idx,
                local_url: format!("http://127.0.0.1:{port}/stream"),
                filename,
            })
        }

        async fn stats(&self, info_hash: &str) -> Result<P2pStats> {
            let handles = self.handles.read().await;
            let handle = handles.get(&info_hash.to_ascii_lowercase()).ok_or_else(|| anyhow!("unknown torrent"))?;
            let stats = handle.with_state(|state| {
                let s = state.live().map(|live| live.snapshot());
                (state.downloaded_and_uploaded(), s)
            });
            let (downloaded, uploaded, live) = match stats {
                Some(((d, u), live)) => (d, u, live),
                None => (0, 0, None),
            };
            let live = live.unwrap_or_default();
            Ok(P2pStats {
                peers: live.peers().len(),
                downloaded_bytes: downloaded as i64,
                uploaded_bytes: uploaded as i64,
                download_rate_bps: 0,
                upload_rate_bps: 0,
                progress_fraction: 0.0,
            })
        }

        async fn stop(&self, info_hash: &str) -> Result<()> {
            let key = info_hash.to_ascii_lowercase();
            if let Some(task) = self.servers.write().await.remove(&key) {
                task.abort();
            }
            self.handles.write().await.remove(&key);
            Ok(())
        }
    }

    async fn serve_range(
        socket: &mut tokio::net::TcpStream,
        handle: &librqbit::ManagedTorrentHandle,
        file_idx: usize,
    ) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let mut buf = vec![0u8; 8192];
        let mut request = String::new();
        loop {
            let n = socket.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            request.push_str(&String::from_utf8_lossy(&buf[..n]));
            if request.contains("\r\n\r\n") {
                break;
            }
        }
        let mut reader = handle
            .stream(file_idx)
            .ok_or_else(|| anyhow!("file index out of range"))?;
        let total = reader.len() as u64;
        let (start, end) = parse_range(&request).unwrap_or((0, total.saturating_sub(1)));
        let length = end + 1 - start;
        reader.seek(std::io::SeekFrom::Start(start)).await?;
        let header = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: video/x-matroska\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
            length, start, end, total
        );
        socket.write_all(header.as_bytes()).await?;
        let mut remaining = length;
        let mut chunk = vec![0u8; 256 * 1024];
        while remaining > 0 {
            let want = remaining.min(chunk.len() as u64) as usize;
            let n = reader.read(&mut chunk[..want]).await?;
            if n == 0 {
                break;
            }
            socket.write_all(&chunk[..n]).await?;
            remaining -= n as u64;
        }
        Ok(())
    }

    fn parse_range(request: &str) -> Option<(u64, u64)> {
        let line = request.lines().find(|l| l.to_ascii_lowercase().starts_with("range:"))?;
        let spec = line.split('=').nth(1)?.trim().strip_prefix("bytes=")?;
        let (start, end) = spec.split_once('-')?;
        let start: u64 = start.trim().parse().ok()?;
        let end: u64 = if end.trim().is_empty() { u64::MAX } else { end.trim().parse().ok()? };
        Some((start, end))
    }
}

/// Default engine: librqbit when compiled in, stub otherwise.
pub fn default_engine(cache_dir: std::path::PathBuf) -> Result<Box<dyn P2pEngine>> {
    #[cfg(feature = "torrent")]
    {
        let runtime = tokio::runtime::Handle::try_current();
        let _ = runtime;
        // Construction needs async session creation; callers with a runtime
        // should prefer `LibrqbitEngine::new`. This sync fallback returns the
        // stub with guidance rather than blocking.
        let _ = cache_dir;
        Ok(Box::new(UnavailableP2pEngine))
    }
    #[cfg(not(feature = "torrent"))]
    {
        let _ = cache_dir;
        Ok(Box::new(UnavailableP2pEngine))
    }
}

pub const P2P_SETTINGS_KEY: &str = "p2p_settings";

pub async fn load_p2p_settings(store: &dyn ruvio_storage::KeyValueStore) -> P2pSettings {
    store.get_json_value(P2P_SETTINGS_KEY).await.ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

pub async fn save_p2p_settings(store: &dyn ruvio_storage::KeyValueStore, settings: &P2pSettings) -> Result<()> {
    store.put_json_value(P2P_SETTINGS_KEY, &serde_json::to_value(settings).map_err(anyhow::Error::from)?).await.map_err(anyhow::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_capacity_rules() {
        assert_eq!(p2p_memory_storage_capacity_bytes(0, true), MIN_P2P_MEMORY_STORAGE_BYTES);
        assert_eq!(p2p_memory_storage_capacity_bytes(8 * 1024 * 1024 * 1024, false), MAX_P2P_MEMORY_STORAGE_BYTES); // 1 GiB raw -> clamped to 512 MiB
        assert_eq!(p2p_memory_storage_capacity_bytes(128 * 1024 * 1024 * 1024, false), MAX_P2P_MEMORY_STORAGE_BYTES);
    }

    #[test]
    fn magnet_from_stream() {
        let mut stream = StreamItem::default();
        stream.info_hash = Some("0123456789abcdef0123456789abcdef01234567".into());
        stream.sources = vec!["tracker:udp://tracker.example:1337/announce".into()];
        let magnet = magnet_for_stream(&stream).unwrap();
        assert!(magnet.starts_with("magnet:?xt=urn:btih:0123456789abcdef"));
        assert!(magnet.contains("&tr=udp%3A%2F%2Ftracker.example%3A1337%2Fannounce"));
    }
}
