//! Player core (engine-agnostic).
//!
//! Ports: `features/player/PlayerEngine.kt` (controller contract),
//! `PlayerModels.kt` (launch + store + snapshot), `PlayerChapters.kt`,
//! `PlayerMediaInfo.kt`, `SubtitleAudioModels.kt`, `ChapterSkipIntervals.kt`,
//! `features/player/skip/*` (IntroDB/AniSkip).
//!
//! ## Decoder / engine strategy (Rust replacements)
//! Kotlin/Android plays via **Media3 ExoPlayer** (extractors + FFmpeg audio
//! decoder extension) or **libmpv**; iOS via mpv (MPVKit) / AVPlayer.
//! There is no pure-Rust player with mpv's format/codec coverage and
//! hardware-accelerated output on mobile. The Rust port therefore:
//! - keeps **libmpv** as the playback core behind [`PlayerEngineController`]
//!   (desktop: `mpv` crate FFI; Android/iOS: the same native libs Nuvio
//!   already ships — MPVKit / mpv-android — bridged in the UI phase),
//! - replaces Media3's FFmpeg decoder + extractors for *analysis* work
//!   (audiosync sampling, autosync, trailer probing) with **FFmpeg via
//!   `ffmpeg-next`** (feature-gated in those crates),
//! - replaces ExoPlayer's adaptive defaults on desktop with mpv's own
//!   demuxer/network stack (HLS/DASH/RTSP handled natively by mpv+ffmpeg
//!   libraries, which is strictly broader than Media3's modules).
//! Pure-Rust decoders (e.g. `symphonia` for audio-only analysis) are used
//! where they suffice — see ruvio-audiosync.

pub mod matroska;
pub mod skip;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ruvio_models::*;

pub use matroska::parse_matroska_chapters;
pub use skip::{chapter_skip_intervals, SkipCategory, SkipInterval};

// ---------- Tracks & styles (SubtitleAudioModels.kt) ----------

#[derive(Debug, Clone, PartialEq)]
pub struct AudioTrack {
    pub index: i64,
    pub id: String,
    pub label: String,
    pub language: Option<String>,
    pub is_selected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleTrack {
    pub index: i64,
    pub id: String,
    pub label: String,
    pub language: Option<String>,
    pub is_selected: bool,
    pub is_forced: bool,
    pub format_badge: Option<SubtitleFormatBadge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubtitleFormatBadge {
    #[serde(rename = "ASS")]
    Ass,
    Pgs,
    VobSub,
    Dvb,
}

impl SubtitleFormatBadge {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Ass => "ASS",
            Self::Pgs => "PGS",
            Self::VobSub => "VobSub",
            Self::Dvb => "DVB",
        }
    }
}

pub fn subtitle_format_badge_for_codec(codec: Option<&str>) -> Option<SubtitleFormatBadge> {
    let normalized = codec?.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "ass" | "ssa" => Some(SubtitleFormatBadge::Ass),
        "hdmv_pgs_subtitle" | "pgssub" | "dvd_subtitle" if codec.unwrap().contains("pgs") => Some(SubtitleFormatBadge::Pgs),
        "dvd_subtitle" => Some(SubtitleFormatBadge::VobSub),
        "dvb_subtitle" => Some(SubtitleFormatBadge::Dvb),
        _ => {
            if normalized.contains("pgs") {
                Some(SubtitleFormatBadge::Pgs)
            } else if normalized.contains("vobsub") {
                Some(SubtitleFormatBadge::VobSub)
            } else if normalized.contains("dvb") {
                Some(SubtitleFormatBadge::Dvb)
            } else {
                None
            }
        }
    }
}

/// Subtitle style (colors as ARGB u32 — Compose Color becomes plain ints here).
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleStyleState {
    pub text_color_argb: u32,
    pub background_color_argb: u32,
    pub outline_color_argb: u32,
    pub outline_enabled: bool,
    pub outline_width: i64,
    pub bold: bool,
    pub font_size_sp: i64,
    pub bottom_offset: i64,
    pub strip_sdh: bool,
    pub use_forced_subtitles: bool,
    pub show_only_preferred_languages: bool,
}

impl Default for SubtitleStyleState {
    fn default() -> Self {
        Self {
            text_color_argb: 0xFFFFFFFF,
            background_color_argb: 0x00000000,
            outline_color_argb: 0xFF000000,
            outline_enabled: true,
            outline_width: 2,
            bold: false,
            font_size_sp: 18,
            bottom_offset: 20,
            strip_sdh: false,
            use_forced_subtitles: true,
            show_only_preferred_languages: false,
        }
    }
}

// ---------- Media info (PlayerMediaInfo.kt) ----------

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerMediaInfo {
    pub video_codec: Option<String>,
    pub video_width: Option<i64>,
    pub video_height: Option<i64>,
    pub video_frame_rate: Option<f64>,
    pub video_bitrate: Option<i64>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<i64>,
    pub audio_sample_rate: Option<i64>,
    pub audio_profiles: Vec<String>,
    pub hdr: Vec<String>,
    pub bit_depth: Option<i64>,
}

/// mpv codec → display label (mpvCodecLabel port, abbreviated set).
pub fn mpv_codec_label(codec: &str) -> String {
    match codec.trim().to_ascii_lowercase().as_str() {
        "h264" => "H.264 / AVC".to_string(),
        "hevc" => "H.265 / HEVC".to_string(),
        "av1" => "AV1".to_string(),
        "vp9" => "VP9".to_string(),
        "vp8" => "VP8".to_string(),
        "mpeg4" => "MPEG-4".to_string(),
        "mpeg2video" => "MPEG-2".to_string(),
        "aac" => "AAC".to_string(),
        "ac3" => "AC-3".to_string(),
        "eac3" => "E-AC-3".to_string(),
        "dts" => "DTS".to_string(),
        "truehd" => "TrueHD".to_string(),
        "opus" => "Opus".to_string(),
        "flac" => "FLAC".to_string(),
        other => other.to_string(),
    }
}

// ---------- Chapters (PlayerChapters.kt) ----------

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerChapter {
    pub start_ms: i64,
    pub title: Option<String>,
}

pub const PREVIOUS_RESTART_THRESHOLD_MS: i64 = 3_000;

/// Sorted, de-duplicated; empty unless at least two chapters remain
/// (a lone "Chapter 1" at 0 has nothing to skip to).
pub fn normalize_chapters(chapters: Vec<PlayerChapter>) -> Vec<PlayerChapter> {
    let mut sorted: Vec<PlayerChapter> = chapters.into_iter().filter(|c| c.start_ms >= 0).collect();
    sorted.sort_by_key(|c| c.start_ms);
    sorted.dedup_by_key(|c| c.start_ms);
    if sorted.len() < 2 {
        return Vec::new();
    }
    sorted
}

// ---------- Snapshot / now-playing ----------

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerPlaybackSnapshot {
    pub is_loading: bool,
    /// Engine still opening the source, tracks not read yet.
    pub is_opening: bool,
    pub is_playing: bool,
    pub is_ended: bool,
    /// Engine ended before content did (stream died). Never with is_ended.
    pub ended_early: bool,
    pub duration_ms: i64,
    pub position_ms: i64,
    pub buffered_position_ms: i64,
    pub playback_speed: f64,
    pub video_width: i64,
    pub video_height: i64,
}

impl Default for PlayerPlaybackSnapshot {
    fn default() -> Self {
        Self {
            is_loading: true,
            is_opening: true,
            is_playing: false,
            is_ended: false,
            ended_early: false,
            duration_ms: 0,
            position_ms: 0,
            buffered_position_ms: 0,
            playback_speed: 1.0,
            video_width: 0,
            video_height: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerNowPlayingInfo {
    pub title: String,
    pub subtitle: Option<String>,
    pub artwork_url: Option<String>,
}

// ---------- Launch + store (PlayerModels.kt) ----------

/// Subtitle addon request extras (AddonSubtitleLoader.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SubtitleRequestExtras {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "videoSize")]
    pub video_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "videoHash")]
    pub video_hash: Option<String>,
}

impl SubtitleRequestExtras {
    /// Kotlin `SubtitleRequestExtras.from(hints)`: present only when
    /// the path segment would be non-empty (blank hash/filename and
    /// non-positive size alone do not count).
    pub fn from_stream(stream: &StreamItem) -> Option<Self> {
        let hints = &stream.behavior_hints;
        let extras = Self {
            filename: hints.filename.clone(),
            video_size: hints.video_size,
            video_hash: hints.video_hash.clone(),
        };
        extras.to_path_segment().is_some().then_some(extras)
    }

    /// Kotlin `SubtitleRequestExtras.from(hints, sourceUrl)`: like
    /// [`Self::from_stream`], but the filename falls back to the
    /// source URL's path basename (`sourceFilenameFromUrl`).
    pub fn from_stream_with_url(stream: &StreamItem, source_url: Option<&str>) -> Option<Self> {
        let hints = &stream.behavior_hints;
        let extras = Self {
            filename: hints.filename.clone().or_else(|| source_filename_from_url(source_url)),
            video_size: hints.video_size,
            video_hash: hints.video_hash.clone(),
        };
        extras.to_path_segment().is_some().then_some(extras)
    }

    /// `videoHash=…&videoSize=…&filename=…` path segment for subtitle addons.
    pub fn to_path_segment(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(hash) = self.video_hash.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("videoHash={}", encode_segment(hash)));
        }
        if let Some(size) = self.video_size.filter(|s| *s > 0) {
            parts.push(format!("videoSize={size}"));
        }
        if let Some(name) = self.filename.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("filename={}", encode_segment(name)));
        }
        (!parts.is_empty()).then(|| parts.join("&"))
    }
}

/// Kotlin `sourceFilenameFromUrl` (PlayerScreenRuntimeSourceActions):
/// URL path basename with the query string stripped, only when
/// non-blank and containing a `.` (looks like a file name). The
/// segment is returned untrimmed, exactly as in Kotlin.
pub fn source_filename_from_url(url: Option<&str>) -> Option<String> {
    let segment = url?.split('?').next()?.rsplit('/').next()?;
    (!segment.trim().is_empty() && segment.contains('.')).then(|| segment.to_string())
}

/// Kotlin `streamPlaybackFilename`: `behaviorHints.filename` when
/// non-blank, otherwise the filename derived from the URL.
pub fn stream_playback_filename(stream: &StreamItem, url: &str) -> Option<String> {
    stream
        .behavior_hints
        .filename
        .as_ref()
        .filter(|name| !name.trim().is_empty())
        .cloned()
        .or_else(|| source_filename_from_url(Some(url)))
}

fn encode_segment(value: &str) -> String {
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

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerLaunch {
    pub profile_id: i64,
    pub title: String,
    pub source_url: String,
    pub source_audio_url: Option<String>,
    pub source_headers: BTreeMap<String, String>,
    pub source_response_headers: BTreeMap<String, String>,
    pub external_subtitles: Vec<StreamSubtitle>,
    pub stream_type: Option<String>,
    pub logo: Option<String>,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub season_number: Option<i64>,
    pub episode_number: Option<i64>,
    pub episode_title: Option<String>,
    pub episode_thumbnail: Option<String>,
    pub stream_title: String,
    pub stream_subtitle: Option<String>,
    pub binge_group: Option<String>,
    pub pause_description: Option<String>,
    pub provider_name: String,
    pub provider_addon_id: Option<String>,
    pub content_type: Option<String>,
    pub video_id: Option<String>,
    pub parent_meta_id: String,
    pub parent_meta_type: String,
    pub torrent_info_hash: Option<String>,
    pub torrent_file_idx: Option<i64>,
    pub torrent_filename: Option<String>,
    pub torrent_trackers: Vec<String>,
    pub initial_position_ms: i64,
    pub initial_progress_fraction: Option<f64>,
    pub content_language: Option<String>,
    pub subtitle_extras: Option<SubtitleRequestExtras>,
    pub source_filename: Option<String>,
    pub stream: Option<StreamItem>,
    /// Source came from the reuse-last-link cache, not picked fresh.
    pub source_from_link_cache: bool,
    /// Source was picked by auto source selection (or link cache).
    pub source_auto_selected: bool,
}

/// In-memory launch store — port of `PlayerLaunchStore` (max 8 entries,
/// 30s post-exit grace so config changes can re-read the launch).
pub struct PlayerLaunchStore {
    entries: Mutex<HashMap<i64, (PlayerLaunch, Option<Instant>)>>,
    next_id: Mutex<i64>,
}

const MAX_LAUNCHES: usize = 8;
const EXITED_LAUNCH_GRACE: Duration = Duration::from_secs(30);

impl PlayerLaunchStore {
    pub fn new() -> Self {
        Self { entries: Mutex::new(HashMap::new()), next_id: Mutex::new(1) }
    }

    pub fn put(&self, launch: PlayerLaunch) -> i64 {
        let mut entries = self.entries.lock().unwrap();
        let mut next = self.next_id.lock().unwrap();
        let id = *next;
        *next += 1;
        entries.insert(id, (launch, None));
        // Kotlin PlayerLaunchStore.put inserts first, then prunes to
        // the hard cap; pruning only before insert would let the size
        // settle at MAX_LAUNCHES + 1.
        self.prune_locked_inner(&mut entries);
        id
    }

    pub fn get(&self, launch_id: i64) -> Option<PlayerLaunch> {
        let mut entries = self.entries.lock().unwrap();
        self.prune_locked_inner(&mut entries);
        let entry = entries.get_mut(&launch_id)?;
        // The player came back (config change): reclaim the launch.
        entry.1 = None;
        Some(entry.0.clone())
    }

    pub fn update(&self, launch_id: i64, f: impl FnOnce(&mut PlayerLaunch)) {
        let mut entries = self.entries.lock().unwrap();
        if let Some((launch, _)) = entries.get_mut(&launch_id) {
            f(launch);
        }
    }

    pub fn remove(&self, launch_id: i64) {
        self.entries.lock().unwrap().remove(&launch_id);
    }

    pub fn clear(&self) {
        *self.next_id.lock().unwrap() = 1;
        self.entries.lock().unwrap().clear();
    }

    pub fn mark_exited(&self, launch_id: i64) {
        let mut entries = self.entries.lock().unwrap();
        if let Some(entry) = entries.get_mut(&launch_id) {
            entry.1 = Some(Instant::now());
        }
    }

    pub fn size(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    fn prune_locked_inner(&self, entries: &mut HashMap<i64, (PlayerLaunch, Option<Instant>)>) {
        let now = Instant::now();
        entries.retain(|_, (_, exited_at)| {
            exited_at.map(|at| now.duration_since(at) < EXITED_LAUNCH_GRACE).unwrap_or(true)
        });
        while entries.len() > MAX_LAUNCHES {
            // Prefer dropping exited launches, oldest first.
            let victim = entries
                .iter()
                .filter(|(_, (_, exited_at))| exited_at.is_some())
                .map(|(id, _)| *id)
                .min()
                .or_else(|| entries.keys().min().copied());
            match victim {
                Some(id) => {
                    entries.remove(&id);
                }
                None => break,
            }
        }
    }
}

impl Default for PlayerLaunchStore {
    fn default() -> Self {
        Self::new()
    }
}

// ---------- Engine controller (PlayerEngine.kt) ----------

/// Playback engine contract. Kotlin's synchronous interface becomes async
/// here; surfaces (Compose/AVPlayerView/…) are the UI phase's concern.
#[async_trait]
pub trait PlayerEngineController: Send + Sync {
    async fn play(&self);
    async fn pause(&self);
    async fn seek_to(&self, position_ms: i64);
    async fn seek_by(&self, offset_ms: i64);
    async fn retry(&self);
    async fn set_playback_speed(&self, speed: f64);
    async fn set_muted(&self, _muted: bool) {}

    async fn audio_tracks(&self) -> Vec<AudioTrack>;
    async fn subtitle_tracks(&self) -> Vec<SubtitleTrack>;
    async fn apply_audio_language_preferences(&self, languages: &[String]);
    async fn select_audio_track(&self, index: i64);
    async fn select_subtitle_track(&self, index: i64);
    async fn set_subtitle_uri(&self, url: &str);
    async fn clear_external_subtitle(&self);
    async fn clear_external_subtitle_and_select(&self, track_index: i64);

    async fn apply_subtitle_style(&self, _style: &SubtitleStyleState) {}
    async fn apply_subtitle_preferences(
        &self,
        _preferred_language: &str,
        _secondary_preferred_language: Option<&str>,
        _use_forced_subtitles: bool,
        _auto_selection_applied: bool,
        _has_active_subtitle: bool,
        _use_custom_subtitles: bool,
    ) {
    }

    fn supports_ass_style_customization(&self) -> bool {
        false
    }
    fn renders_ass_natively(&self) -> bool {
        false
    }

    fn supports_audio_delay(&self) -> bool {
        false
    }
    /// Play audio later (positive) / earlier (negative) than video.
    async fn set_audio_delay_ms(&self, _delay_ms: i64) {}

    fn supports_audio_amplification(&self) -> bool {
        false
    }
    /// Boost audio by dB, 0..=AUDIO_AMPLIFICATION_MAX_DB.
    async fn set_audio_amplification_db(&self, _db: i64) {}

    async fn is_center_mix_active(&self) -> bool {
        false
    }
    async fn set_center_mix_level_db(&self, _db: i64) {}

    fn supports_night_mode(&self) -> bool {
        false
    }
    async fn set_night_mode(&self, _mode: NightMode) {}

    async fn update_now_playing_metadata(&self, _info: &PlayerNowPlayingInfo) {}
    async fn clear_now_playing_info(&self) {}

    async fn media_info(&self) -> PlayerMediaInfo {
        PlayerMediaInfo::default()
    }

    /// Loaded file's chapters, unsorted; empty when unreadable.
    async fn chapters(&self) -> Vec<PlayerChapter> {
        Vec::new()
    }

    async fn snapshot(&self) -> PlayerPlaybackSnapshot {
        PlayerPlaybackSnapshot::default()
    }
}

/// Strip Range/blank headers before handing headers to an engine
/// (sanitizePlaybackHeaders port, via ruvio-models helper).
pub fn sanitize_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    sanitize_playback_headers(headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(title: &str) -> PlayerLaunch {
        PlayerLaunch {
            profile_id: 1, title: title.into(), source_url: "https://x/v.mp4".into(), source_audio_url: None,
            source_headers: Default::default(), source_response_headers: Default::default(),
            external_subtitles: Vec::new(), stream_type: None, logo: None, poster: None, background: None,
            season_number: None, episode_number: None, episode_title: None, episode_thumbnail: None,
            stream_title: title.into(), stream_subtitle: None, binge_group: None, pause_description: None,
            provider_name: "P".into(), provider_addon_id: None, content_type: None, video_id: None,
            parent_meta_id: "tt1".into(), parent_meta_type: "movie".into(), torrent_info_hash: None,
            torrent_file_idx: None, torrent_filename: None, torrent_trackers: Vec::new(),
            initial_position_ms: 0, initial_progress_fraction: None, content_language: None,
            subtitle_extras: None, source_filename: None, stream: None,
            source_from_link_cache: false, source_auto_selected: false,
        }
    }

    #[test]
    fn launch_store_caps_at_eight() {
        let store = PlayerLaunchStore::new();
        for i in 0..10 {
            store.put(launch(&format!("t{i}")));
        }
        assert!(store.size() <= 8);
    }

    #[test]
    fn chapter_normalization() {
        let out = normalize_chapters(vec![
            PlayerChapter { start_ms: 1000, title: Some("B".into()) },
            PlayerChapter { start_ms: 0, title: Some("A".into()) },
            PlayerChapter { start_ms: 1000, title: Some("dup".into()) },
            PlayerChapter { start_ms: -5, title: None },
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].start_ms, 0);
        assert!(normalize_chapters(vec![PlayerChapter { start_ms: 0, title: None }]).is_empty());
    }

    #[test]
    fn subtitle_extras_segment() {
        let extras = SubtitleRequestExtras {
            filename: Some("movie file.mkv".into()),
            video_size: Some(123),
            video_hash: Some("abc123".into()),
        };
        assert_eq!(
            extras.to_path_segment().as_deref(),
            Some("videoHash=abc123&videoSize=123&filename=movie%20file.mkv")
        );
    }

    #[test]
    fn subtitle_extras_from_stream_gating_and_url_fallback() {
        let stream_with = |hints: StreamBehaviorHints| StreamItem {
            behavior_hints: hints,
            ..Default::default()
        };
        // Kotlin from(hints) gate: segment must be non-empty.
        let blank = stream_with(StreamBehaviorHints {
            video_hash: Some("  ".into()),
            video_size: Some(0),
            filename: Some("".into()),
            ..Default::default()
        });
        assert!(SubtitleRequestExtras::from_stream(&blank).is_none());
        let sized = stream_with(StreamBehaviorHints {
            video_size: Some(42),
            ..Default::default()
        });
        assert_eq!(
            SubtitleRequestExtras::from_stream(&sized)
                .and_then(|e| e.to_path_segment())
                .as_deref(),
            Some("videoSize=42")
        );
        // URL fallback supplies the filename when hints lack one.
        let plain = stream_with(StreamBehaviorHints::default());
        let extras = SubtitleRequestExtras::from_stream_with_url(
            &plain,
            Some("https://cdn.example/a/movie.mkv?token=1"),
        )
        .expect("fallback filename should produce extras");
        assert_eq!(extras.filename.as_deref(), Some("movie.mkv"));
        // No '.' in basename -> no fallback (Kotlin takeIf contains '.').
        assert!(SubtitleRequestExtras::from_stream_with_url(&plain, Some("https://x/noext")).is_none());
        // Hints filename wins over the URL.
        let named = stream_with(StreamBehaviorHints {
            filename: Some("hint.mkv".into()),
            ..Default::default()
        });
        let extras = SubtitleRequestExtras::from_stream_with_url(
            &named,
            Some("https://cdn.example/a/movie.mkv"),
        )
        .unwrap();
        assert_eq!(extras.filename.as_deref(), Some("hint.mkv"));
    }

    #[test]
    fn source_filename_and_playback_filename() {
        assert_eq!(
            source_filename_from_url(Some("https://x/a/b file.mp4?q=2")).as_deref(),
            Some("b file.mp4")
        );
        assert_eq!(source_filename_from_url(Some("https://x/watch")), None);
        assert_eq!(source_filename_from_url(Some("https://x/")), None);
        assert_eq!(source_filename_from_url(None), None);

        let hinted = StreamItem {
            behavior_hints: StreamBehaviorHints {
                filename: Some("hint.srt".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            stream_playback_filename(&hinted, "https://x/a/movie.mkv").as_deref(),
            Some("hint.srt")
        );
        let plain = StreamItem::default();
        assert_eq!(
            stream_playback_filename(&plain, "https://x/a/movie.mkv?t=1").as_deref(),
            Some("movie.mkv")
        );
    }
}
