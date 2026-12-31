//! Subtitles pipeline.
//!
//! Ports: `AddonSubtitleLoader.kt` (addon subtitle requests + parsing),
//! `SubtitleUtils.kt` (language codes), `SubtitlesDownloader.kt` (fetch),
//! SDH stripping (player style `strip_sdh`), OpenSubtitles video hash
//! (classic size + LE-word-sum sampled hash), plus SRT/VTT/ASS
//! conversion helpers the player needs for downloader/external subs.

use anyhow::Result;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use ruvio_models::*;

pub mod format;

// ---------- Addon subtitle requests (AddonSubtitleLoader.kt) ----------

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleAddonRequest {
    pub url: String,
    pub addon_id: String,
    pub addon_name: String,
}

pub fn canonical_subtitle_type(media_type: &str) -> String {
    if media_type.eq_ignore_ascii_case("tv") {
        "series".to_string()
    } else {
        media_type.to_ascii_lowercase()
    }
}

fn resource_supports_subtitle_type(resource: &AddonResource, media_type: &str, video_id: &str) -> bool {
    let canonical = canonical_subtitle_type(media_type);
    let type_matches = resource.types.is_empty()
        || resource.types.iter().any(|t| canonical_subtitle_type(t).eq_ignore_ascii_case(&canonical));
    type_matches
        && (resource.id_prefixes.is_empty() || resource.id_prefixes.iter().any(|p| video_id.starts_with(p)))
}

/// Build one request per enabled addon exposing a `subtitles` resource.
pub fn addon_subtitle_requests(
    addons: &[ManagedAddon],
    media_type: &str,
    video_id: &str,
    extras: Option<&ruvio_player::SubtitleRequestExtras>,
) -> Vec<SubtitleAddonRequest> {
    if video_id.starts_with("server:") {
        return Vec::new(); // ServerItemRef.isServerId guard
    }
    let request_type = canonical_subtitle_type(media_type);
    addons
        .iter()
        .filter(|a| a.enabled)
        .filter_map(|addon| {
            let manifest = addon.manifest.as_ref()?;
            let supported = manifest.resources.iter().any(|r| {
                (r.name.eq_ignore_ascii_case("subtitles") || r.name.eq_ignore_ascii_case("subtitle"))
                    && resource_supports_subtitle_type(r, &request_type, video_id)
            });
            if !supported {
                return None;
            }
            let base = manifest.transport_url.clone();
            let url = ruvio_addons::build_resource_url(
                &base,
                "subtitles",
                &request_type,
                video_id,
                extras.and_then(|e| e.to_path_segment()).as_deref(),
            );
            Some(SubtitleAddonRequest {
                url,
                addon_id: manifest.id.clone(),
                addon_name: addon.display_title(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct AddonSubtitle {
    pub id: String,
    pub url: String,
    pub language: String,
    pub display: String,
    pub addon_name: String,
    pub label: Option<String>,
    pub title: Option<String>,
}

pub fn parse_addon_subtitles(value: &serde_json::Value, request: &SubtitleAddonRequest) -> Vec<AddonSubtitle> {
    let Some(arr) = value.get("subtitles").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, element) in arr.iter().enumerate() {
        let Some(obj) = element.as_object() else { continue };
        let get = |names: &[&str]| -> Option<String> {
            names.iter().find_map(|n| obj.get(*n).and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
        };
        let Some(url) = get(&["url"]) else { continue };
        let language_raw = get(&["lang", "language", "languageCode", "locale", "label"]).unwrap_or_else(|| "unknown".into());
        let addon_id = get(&["id"]);
        let normalized = normalize_language_code(&language_raw).unwrap_or_else(|| language_raw.clone());
        let label = addon_id.clone().filter(|id| id != &language_raw && id != &out_url(&url));
        out.push(AddonSubtitle {
            id: addon_id.clone().unwrap_or_else(|| format!("{}_{index}", request.addon_id)),
            url,
            language: normalized,
            display: format!("{} — {}", language_label_for_code(&language_raw), request.addon_name),
            addon_name: request.addon_name.clone(),
            label,
            title: get(&["label"]),
        });
    }
    out
}

fn out_url(url: &str) -> String {
    url.to_string()
}

/// Fetch all addon subtitle lists concurrently (10s per-request timeout,
/// mirroring loadAddonSubtitles).
pub async fn load_addon_subtitles(requests: &[SubtitleAddonRequest]) -> Vec<AddonSubtitle> {
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).build().unwrap_or_default();
    let mut handles = Vec::new();
    for request in requests {
        let client = client.clone();
        let request = request.clone();
        handles.push(tokio::spawn(async move {
            let parsed: Option<Vec<AddonSubtitle>> = async {
                let resp = client.get(&request.url).send().await.ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let value: serde_json::Value = resp.json().await.ok()?;
                Some(parse_addon_subtitles(&value, &request))
            }
            .await;
            parsed.unwrap_or_default()
        }));
    }
    let mut out = Vec::new();
    for handle in handles {
        if let Ok(mut subs) = handle.await {
            out.append(&mut subs);
        }
    }
    out
}

// ---------- Language codes (SubtitleUtils.kt ports) ----------

/// Normalize a language string to a BCP-47-ish code where recognized.
/// Returns None for "unknown"/unrecognized (caller keeps the raw value).
pub fn normalize_language_code(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "unknown" {
        return None;
    }
    if let Some(code) = language_name_to_code(&lower) {
        return Some(code.to_string());
    }
    // Already a code: 2-3 letters, optionally with region.
    let base = lower.split(['-', '_']).next().unwrap_or("");
    if (2..=3).contains(&base.len()) && base.chars().all(|c| c.is_ascii_alphabetic()) {
        return Some(lower.replace('_', "-"));
    }
    None
}

pub fn language_label_for_code(code: &str) -> String {
    let base = code.trim().to_ascii_lowercase();
    match base.as_str() {
        "en" | "eng" | "english" => "English".into(),
        "es" | "spa" | "spanish" => "Spanish".into(),
        "fr" | "fra" | "fre" | "french" => "French".into(),
        "de" | "deu" | "ger" | "german" => "German".into(),
        "it" | "ita" | "italian" => "Italian".into(),
        "pt" | "por" | "portuguese" => "Portuguese".into(),
        "ru" | "rus" | "russian" => "Russian".into(),
        "ja" | "jpn" | "japanese" => "Japanese".into(),
        "ko" | "kor" | "korean" => "Korean".into(),
        "zh" | "chi" | "zho" | "chinese" => "Chinese".into(),
        "hi" | "hin" | "hindi" => "Hindi".into(),
        "ar" | "ara" | "arabic" => "Arabic".into(),
        "nl" | "dut" | "nld" | "dutch" => "Dutch".into(),
        "sv" | "swe" | "swedish" => "Swedish".into(),
        "no" | "nor" | "norwegian" => "Norwegian".into(),
        "da" | "dan" | "danish" => "Danish".into(),
        "fi" | "fin" | "finnish" => "Finnish".into(),
        "pl" | "pol" | "polish" => "Polish".into(),
        "tr" | "tur" | "turkish" => "Turkish".into(),
        "und" => "Unknown".into(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => "Unknown".into(),
            }
        }
    }
}

fn language_name_to_code(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "english" => "en",
        "spanish" => "es",
        "french" => "fr",
        "german" => "de",
        "italian" => "it",
        "portuguese" => "pt",
        "russian" => "ru",
        "japanese" => "ja",
        "korean" => "ko",
        "chinese" => "zh",
        "hindi" => "hi",
        "arabic" => "ar",
        "dutch" => "nl",
        "swedish" => "sv",
        "norwegian" => "no",
        "danish" => "da",
        "finnish" => "fi",
        "polish" => "pl",
        "turkish" => "tr",
        _ => return None,
    })
}

/// Preferred-language ordering for auto-selection: user preference first,
/// then embedded order. `forced` tracks match the forced preference.
pub fn pick_preferred_subtitle<'a>(
    tracks: &'a [ruvio_player::SubtitleTrack],
    preferred: &str,
    secondary: Option<&str>,
    use_forced: bool,
) -> Option<&'a ruvio_player::SubtitleTrack> {
    let matches = |track: &ruvio_player::SubtitleTrack, code: &str| -> bool {
        let lang = track.language.as_deref().unwrap_or("");
        normalize_language_code(lang).as_deref() == Some(code) || lang.eq_ignore_ascii_case(code)
    };
    let pref = preferred.trim().to_ascii_lowercase();
    if !pref.is_empty() {
        if let Some(t) = tracks.iter().find(|t| matches(t, &pref) && (!t.is_forced || use_forced)) {
            return Some(t);
        }
    }
    if let Some(sec) = secondary {
        let sec = sec.trim().to_ascii_lowercase();
        if !sec.is_empty() {
            if let Some(t) = tracks.iter().find(|t| matches(t, &sec) && (!t.is_forced || use_forced)) {
                return Some(t);
            }
        }
    }
    None
}

// ---------- SDH stripping ----------

fn sdh_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?im)^[^\n:]{0,60}:\s*").unwrap())
}

/// Remove SDH cues: leading "SPEAKER:" labels and [sound description] lines.
/// Applied by the player when `strip_sdh` is on (mpv sid=N + sub-filter).
pub fn strip_sdh(text: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            continue;
        }
        if trimmed.starts_with('(') && trimmed.ends_with(')') {
            continue;
        }
        let stripped = sdh_re().replace(line, "");
        out_lines.push(stripped.to_string());
    }
    out_lines.join("\n")
}

// ---------- OpenSubtitles video hash ----------

/// OpenSubtitles video hash (`OpenSubtitlesHasher.compute`, Android):
/// `fileSize + sum(first 64 KiB as LE u64 words) + sum(last 64 KiB as
/// LE u64 words)`, wrapping arithmetic, formatted as `%016x`. Returns
/// `None` for files smaller than 128 KiB (Kotlin bails below
/// `2 * 64 KiB`; iOS does not implement the hash at all). Trailing
/// partial words in the sampled chunks are ignored, matching the
/// Kotlin 8-byte read loop.
pub fn video_hash_sample(first_chunk: &[u8], last_chunk: &[u8], file_size: u64) -> Option<String> {
    const CHUNK_SIZE: u64 = 65536;
    if file_size < CHUNK_SIZE * 2 {
        return None;
    }
    let mut sum = file_size;
    for chunk in [first_chunk, last_chunk] {
        for word in chunk.chunks_exact(8) {
            let bytes: [u8; 8] = word.try_into().unwrap();
            sum = sum.wrapping_add(u64::from_le_bytes(bytes));
        }
    }
    Some(format!("{sum:016x}"))
}

// ---------- Subtitle downloading ----------

pub struct SubtitleDownloader {
    client: reqwest::Client,
}

impl Default for SubtitleDownloader {
    fn default() -> Self {
        Self::new()
    }
}

impl SubtitleDownloader {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }

    pub async fn download(&self, url: &str) -> Result<Vec<u8>> {
        let resp = self.client.get(url).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("subtitle download HTTP {}", resp.status());
        }
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn download_to_file(&self, url: &str, path: &std::path::Path) -> Result<std::path::PathBuf> {
        let bytes = self.download(url).await?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(path, &bytes).await?;
        Ok(path.to_path_buf())
    }
}

/// Filename for a downloaded subtitle sidecar: `video.en.srt`.
pub fn subtitle_sidecar_name(video_file_name: &str, language: &str, ext: &str) -> String {
    let stem = video_file_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(video_file_name);
    format!("{stem}.{language}.{ext}")
}

/// Group addon subtitles by normalized language for the picker UI.
pub fn group_by_language(subs: &[AddonSubtitle]) -> BTreeMap<String, Vec<AddonSubtitle>> {
    let mut map: BTreeMap<String, Vec<AddonSubtitle>> = BTreeMap::new();
    for sub in subs {
        map.entry(sub.language.clone()).or_default().push(sub.clone());
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addon_subtitles() {
        let request = SubtitleAddonRequest { url: "x".into(), addon_id: "os".into(), addon_name: "OpenSubtitles".into() };
        let value = serde_json::json!({
            "subtitles": [
                {"id": "en1", "url": "https://x/en.srt", "lang": "English"},
                {"url": "https://x/es.srt", "language": "es"}
            ]
        });
        let parsed = parse_addon_subtitles(&value, &request);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].language, "en");
        assert_eq!(parsed[0].id, "en1");
        assert_eq!(parsed[1].id, "os_1");
    }

    #[test]
    fn sdh_stripping() {
        let text = "[door creaks]\nJOHN: Hello there.\n(gasps)";
        let out = strip_sdh(text);
        assert!(!out.contains("door"));
        assert!(!out.contains("JOHN:"));
        assert!(out.contains("Hello there."));
    }

    #[test]
    fn language_normalization() {
        assert_eq!(normalize_language_code("English").as_deref(), Some("en"));
        assert_eq!(normalize_language_code("pt-BR").as_deref(), Some("pt-br"));
        assert_eq!(normalize_language_code("unknown"), None);
    }

    #[test]
    fn video_hash_opensubtitles_vectors() {
        // Expected values computed with the Kotlin OpenSubtitlesHasher
        // algorithm: size + LE-word sums of first/last 64 KiB, %016x.
        let first: Vec<u8> = (0..65536).map(|i| (i % 251) as u8).collect();
        let last: Vec<u8> = (0..65536).map(|i| 255 - (i % 251) as u8).collect();
        assert_eq!(
            video_hash_sample(&first, &last, 200_000).as_deref(),
            Some("000000000002ed40")
        );
        // Zero chunks: hash is just the file size.
        assert_eq!(
            video_hash_sample(&[0u8; 65536], &[0u8; 65536], 131_072).as_deref(),
            Some("0000000000020000")
        );
        // Trailing partial word ignored (8-byte word loop).
        let mut first = vec![1u8; 8];
        first.extend_from_slice(&[9, 9]);
        assert_eq!(
            video_hash_sample(&first, &[], 131_072).as_deref(),
            Some("0101010101030101")
        );
        // Below 128 KiB Kotlin bails out (null).
        assert_eq!(video_hash_sample(&first, &first, 131_071), None);
        assert_eq!(video_hash_sample(&[], &[], 0), None);
    }
}
