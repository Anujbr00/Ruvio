//! Skip intervals: container chapters + IntroDB + AniSkip.
//!
//! Ports `features/player/ChapterSkipIntervals.kt` (title classification +
//! duration bounds) and `features/player/skip/*` (segment categories,
//! IntroDB/AniSkip clients).

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::PlayerChapter;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipCategory {
    Opening,
    Ending,
    Recap,
    Intro,
    Credits,
    PostCredits,
    NewSegment,
}

impl SkipCategory {
    /// AniSkip-compatible category names where they exist.
    pub fn wire_name(&self) -> &'static str {
        match self {
            Self::Opening => "op",
            Self::Ending => "ed",
            Self::Recap => "recap",
            Self::Intro => "intro",
            Self::Credits => "credits",
            Self::PostCredits => "postcredits",
            Self::NewSegment => "new_segment",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkipInterval {
    pub start_ms: i64,
    pub end_ms: i64,
    pub category: SkipCategory,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

const MIN_DURATION_MS: i64 = 5_000;
const MAX_DURATION_MS: i64 = 240_000;
const MAX_CREDITS_DURATION_MS: i64 = 900_000;
const PROVIDER_CHAPTERS: &str = "chapters";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChapterType {
    Opening,
    Ending,
    Credits,
    Recap,
    Intro,
    PostCredits,
}

/// Title classification — same patterns as Kotlin (case-insensitive,
/// label-only matches with optional song suffix to avoid false positives).
fn classify_title(title: Option<&str>) -> Option<ChapterType> {
    let raw = title?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    // Strip optional song suffix: "OP - Song Name", "Ending (Theme)"…
    let head = strip_song_suffix(&lower);

    let is_label = |forms: &[&str]| -> bool {
        forms.iter().any(|f| head == *f || head.starts_with(&format!("{f} ")))
    };

    if is_label(&["op", "opening"]) || head.starts_with("op ") || head.starts_with("opening") {
        // Guard: "Opening Night" scene titles — Kotlin requires label+optional number only.
        if label_only_rest(&head, &["op", "opening", "op credits", "op theme", "opening credits", "opening theme"]) {
            return Some(ChapterType::Opening);
        }
    }
    if label_only_rest(&head, &["ed", "ending", "ed credits", "ed theme", "ending credits", "ending theme"]) {
        return Some(ChapterType::Ending);
    }
    if label_only_rest(&head, &["credits", "end credits", "closing credits", "end", "closing"]) && head.contains("credit") {
        return Some(ChapterType::Credits);
    }
    if head == "recap" || head.starts_with("previously") {
        return Some(ChapterType::Recap);
    }
    if head == "intro" {
        return Some(ChapterType::Intro);
    }
    if head.contains("post-credits") || head.contains("post credits") || head.contains("mid-credits") || head.contains("mid credits") || head.contains("after-credits") || head.contains("after credits") {
        return Some(ChapterType::PostCredits);
    }
    None
}

fn strip_song_suffix(lower: &str) -> String {
    // Cut at separators like " - ", " (", ": ", " |", " –", " —" when they
    // follow a label word.
    for sep in [" - ", " (", ": ", " |", " \u{2013}", " \u{2014}"] {
        if let Some(idx) = lower.find(sep) {
            let head = &lower[..idx];
            if head.split_whitespace().count() <= 3 {
                return head.trim().to_string();
            }
        }
    }
    lower.trim().to_string()
}

/// True when `head` is one of the labels, optionally followed by ` credits`,
/// ` theme`, and/or a trailing number.
fn label_only_rest(head: &str, labels: &[&str]) -> bool {
    for label in labels {
        if head == *label {
            return true;
        }
        if let Some(rest) = head.strip_prefix(label) {
            let rest = rest.trim();
            if rest.is_empty() {
                return true;
            }
            if rest.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
            if rest == "credits" || rest == "theme" {
                return true;
            }
            if let Some(num) = rest.strip_prefix("credits ").or_else(|| rest.strip_prefix("theme ")) {
                if num.trim().chars().all(|c| c.is_ascii_digit()) && !num.trim().is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

fn category_of(t: ChapterType) -> SkipCategory {
    match t {
        ChapterType::Opening => SkipCategory::Opening,
        ChapterType::Ending => SkipCategory::Ending,
        ChapterType::Credits | ChapterType::PostCredits => SkipCategory::Credits,
        ChapterType::Recap => SkipCategory::Recap,
        ChapterType::Intro => SkipCategory::Intro,
    }
}

/// Derive skip intervals from container chapters (ChapterSkipIntervals.kt).
/// "Intro" chapters are promoted to Opening only when no dedicated
/// OP/Opening chapter exists.
pub fn chapter_skip_intervals(chapters: &[PlayerChapter], duration_ms: i64) -> Vec<SkipInterval> {
    if chapters.len() < 2 || duration_ms <= 0 {
        return Vec::new();
    }
    let mut types: Vec<Option<ChapterType>> = chapters.iter().map(|c| classify_title(c.title.as_deref())).collect();
    let has_opening = types.iter().any(|t| *t == Some(ChapterType::Opening));
    if has_opening {
        for t in types.iter_mut() {
            if *t == Some(ChapterType::Intro) {
                *t = None;
            }
        }
    } else {
        for t in types.iter_mut() {
            if *t == Some(ChapterType::Intro) {
                *t = Some(ChapterType::Opening);
            }
        }
    }

    let mut out = Vec::new();
    for (i, chapter) in chapters.iter().enumerate() {
        let Some(t) = types[i] else { continue };
        let end_ms = if i + 1 < chapters.len() { chapters[i + 1].start_ms } else { duration_ms };
        let duration = end_ms - chapter.start_ms;
        let max_allowed = match t {
            ChapterType::Credits | ChapterType::PostCredits => MAX_CREDITS_DURATION_MS,
            _ => MAX_DURATION_MS,
        };
        if !(MIN_DURATION_MS..=max_allowed).contains(&duration) {
            continue;
        }
        out.push(SkipInterval {
            start_ms: chapter.start_ms,
            end_ms,
            category: category_of(t),
            provider: PROVIDER_CHAPTERS.to_string(),
            title: chapter.title.clone(),
        });
    }
    out
}

// ---------- IntroDB / AniSkip clients ----------

/// Which interval wins when several providers report segments:
/// chapters (exact container truth) > AniSkip > IntroDB is Nuvio's order —
/// actually Kotlin merges with AniSkip/IntroDB taking precedence for anime
/// (timestamp-accurate) when present. Keep provider priority explicit.
pub fn merge_intervals(mut intervals: Vec<SkipInterval>) -> Vec<SkipInterval> {
    intervals.sort_by_key(|i| i.start_ms);
    intervals
}

#[derive(Clone)]
pub struct IntroDbClient {
    api_key: String,
    client: reqwest::Client,
}

impl IntroDbClient {
    pub fn new(api_key: String) -> Self {
        Self { api_key, client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)).build().unwrap_or_default() }
    }

    /// `GET https://api.introdb.app/intros?imdb_id=…&season=…&episode=…`
    pub async fn fetch(&self, imdb_id: &str, season: i64, episode: i64) -> Result<Vec<SkipInterval>> {
        let url = format!(
            "https://api.introdb.app/intros?imdb_id={imdb_id}&season={season}&episode={episode}"
        );
        let resp = self
            .client
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(Vec::new());
        }
        let value: serde_json::Value = resp.json().await?;
        Ok(parse_introdb(&value))
    }
}

pub fn parse_introdb(value: &serde_json::Value) -> Vec<SkipInterval> {
    let mut out = Vec::new();
    let push = |out: &mut Vec<SkipInterval>, obj: &serde_json::Map<String, serde_json::Value>, category: SkipCategory| {
        if let (Some(start), Some(end)) = (
            obj.get("startTime").and_then(|v| v.as_f64()).or_else(|| obj.get("start").and_then(|v| v.as_f64())),
            obj.get("endTime").and_then(|v| v.as_f64()).or_else(|| obj.get("end").and_then(|v| v.as_f64())),
        ) {
            out.push(SkipInterval {
                start_ms: (start * 1000.0) as i64,
                end_ms: (end * 1000.0) as i64,
                category,
                provider: "introdb".to_string(),
                title: None,
            });
        }
    };
    if let Some(obj) = value.as_object() {
        if let Some(intro) = obj.get("intro").and_then(|v| v.as_object()) {
            push(&mut out, intro, SkipCategory::Opening);
        }
        if let Some(recap) = obj.get("recap").and_then(|v| v.as_object()) {
            push(&mut out, recap, SkipCategory::Recap);
        }
        if let Some(credits) = obj.get("credits").and_then(|v| v.as_object()) {
            push(&mut out, credits, SkipCategory::Credits);
        }
    }
    out
}

#[derive(Clone)]
pub struct AniSkipClient {
    client: reqwest::Client,
}

impl Default for AniSkipClient {
    fn default() -> Self {
        Self::new()
    }
}

impl AniSkipClient {
    pub fn new() -> Self {
        Self { client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)).build().unwrap_or_default() }
    }

    /// `GET https://api.aniskip.com/v2/skip-times/{malId}/{episode}?types[]=op&types[]=ed&types[]=recap`
    pub async fn fetch(&self, mal_id: i64, episode: i64) -> Result<Vec<SkipInterval>> {
        let url = format!(
            "https://api.aniskip.com/v2/skip-times/{mal_id}/{episode}?types[]=op&types[]=ed&types[]=recap&types[]=mixed-op&types[]=mixed-ed&types[]=eye-catch"
        );
        let resp = self.client.get(&url).send().await?;
        if !resp.status().is_success() {
            return Ok(Vec::new());
        }
        let value: serde_json::Value = resp.json().await?;
        Ok(parse_aniskip(&value))
    }
}

pub fn parse_aniskip(value: &serde_json::Value) -> Vec<SkipInterval> {
    let Some(results) = value.get("results").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in results {
        let Some(obj) = item.as_object() else { continue };
        let skip_type = obj.get("skipType").and_then(|v| v.as_str()).unwrap_or("");
        let category = match skip_type {
            "op" | "mixed-op" => SkipCategory::Opening,
            "ed" | "mixed-ed" => SkipCategory::Ending,
            "recap" => SkipCategory::Recap,
            _ => continue,
        };
        let (Some(start), Some(end)) = (
            obj.get("interval").and_then(|i| i.get("startTime")).and_then(|v| v.as_f64()),
            obj.get("interval").and_then(|i| i.get("endTime")).and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        out.push(SkipInterval {
            start_ms: (start * 1000.0) as i64,
            end_ms: (end * 1000.0) as i64,
            category,
            provider: "aniskip".to_string(),
            title: None,
        });
    }
    out
}

pub fn segment_category(wire: &str) -> Option<SkipCategory> {
    match wire.trim().to_ascii_lowercase().as_str() {
        "op" | "opening" | "mixed-op" => Some(SkipCategory::Opening),
        "ed" | "ending" | "mixed-ed" => Some(SkipCategory::Ending),
        "recap" => Some(SkipCategory::Recap),
        "intro" => Some(SkipCategory::Intro),
        "credits" => Some(SkipCategory::Credits),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_chapters() {
        let chapters = vec![
            PlayerChapter { start_ms: 0, title: Some("Intro".into()) },
            PlayerChapter { start_ms: 60_000, title: Some("Main".into()) },
            PlayerChapter { start_ms: 1_200_000, title: Some("Ending".into()) },
        ];
        let intervals = chapter_skip_intervals(&chapters, 1_400_000);
        assert_eq!(intervals.len(), 2);
        assert_eq!(intervals[0].category, SkipCategory::Opening); // Intro promoted
        assert_eq!(intervals[1].category, SkipCategory::Ending);
    }

    #[test]
    fn rejects_scene_named_chapters() {
        let chapters = vec![
            PlayerChapter { start_ms: 0, title: Some("The Opening".into()) },
            PlayerChapter { start_ms: 60_000, title: Some("Main".into()) },
        ];
        assert!(chapter_skip_intervals(&chapters, 3_600_000).is_empty());
    }
}
