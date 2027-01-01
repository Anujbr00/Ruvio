//! Stream facts, preferences, filtering/sorting/limits and group
//! presentation. Ports `DebridStreamPresentation.kt`
//! (`DebridStreamPresentation` + `DebridStreamMetadata`) Phase 5
//! step 5 semantics-for-semantics.
//!
//! Regexes mirror the Kotlin patterns exactly. The one pattern
//! with a lookahead (title-word removal) is emulated manually
//! since the `regex` crate has no lookaround support.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use ruvio_models::*;

use crate::formatter::DebridStreamFormatter;

// ---------------------------------------------------------------------
// Regex plumbing (Kotlin caches token regexes behind a lock)
// ---------------------------------------------------------------------

fn regex_cache() -> &'static Mutex<HashMap<String, Regex>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Regex>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_regex(pattern: &str) -> Regex {
    let mut cache = regex_cache().lock().unwrap();
    cache
        .entry(pattern.to_string())
        .or_insert_with(|| Regex::new(pattern).expect("static pattern"))
        .clone()
}

/// Kotlin `String.hasToken`: receiver must already be lowercase.
fn has_token(text: &str, token: &str) -> bool {
    let pattern = format!(
        "(^|[^a-z0-9]){}([^a-z0-9]|$)",
        regex::escape(&token.to_lowercase())
    );
    cached_regex(&pattern).is_match(text)
}

fn eq_ic(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

const NON_ALPHANUMERIC: &str = "[^a-z0-9]";

fn token_pattern(tokens: &[&str], escape: bool) -> String {
    let joined = if escape {
        tokens.iter().map(|t| regex::escape(t)).collect::<Vec<_>>().join("|")
    } else {
        tokens.join("|")
    };
    format!("(^|[^a-z0-9])({joined})([^a-z0-9]|$)")
}

// ---------------------------------------------------------------------
// Facts
// ---------------------------------------------------------------------

/// Ports `DebridStreamFacts`.
#[derive(Debug, Clone, PartialEq)]
pub struct DebridStreamFacts {
    pub resolution: DebridStreamResolution,
    pub quality: DebridStreamQuality,
    pub visual_tags: Vec<DebridStreamVisualTag>,
    pub audio_tags: Vec<DebridStreamAudioTag>,
    pub audio_channels: Vec<DebridStreamAudioChannel>,
    pub encode: DebridStreamEncode,
    pub languages: Vec<DebridStreamLanguage>,
    pub release_group: String,
    pub size: Option<i64>,
    pub resolution_rank: i64,
    pub quality_rank: i64,
    pub visual_rank: i64,
    pub audio_rank: i64,
    pub channel_rank: i64,
    pub encode_rank: i64,
    pub language_rank: i64,
}

const RANK_MAX: i64 = i64::MAX;

fn rank<T: PartialEq>(value: T, preferred: &[T]) -> i64 {
    preferred
        .iter()
        .position(|v| *v == value)
        .map(|i| i as i64)
        .unwrap_or(RANK_MAX)
}

fn rank_any<T: PartialEq>(values: &[T], preferred: &[T]) -> i64 {
    values.iter().map(|v| rank_clone(v, preferred)).min().unwrap_or(RANK_MAX)
}

fn rank_clone<T: Clone + PartialEq>(value: &T, preferred: &[T]) -> i64 {
    preferred
        .iter()
        .position(|v| v == value)
        .map(|i| i as i64)
        .unwrap_or(RANK_MAX)
}

/// Ports `DebridStreamMetadata.facts`.
pub fn stream_facts(stream: &StreamItem, preferences: &DebridStreamPreferences) -> DebridStreamFacts {
    let parsed = stream
        .client_resolve
        .as_ref()
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref())
        .and_then(|raw| raw.parsed.as_ref());
    let search_text = stream_search_text(stream);
    let resolution = stream_resolution(
        parsed.and_then(|p| p.resolution.as_deref()),
        parsed.and_then(|p| p.quality.as_deref()),
        &search_text,
    );
    let quality = stream_quality(parsed.and_then(|p| p.quality.as_deref()), &search_text);
    let parsed_hdr: Vec<String> = parsed.map(|p| p.hdr.clone()).unwrap_or_default();
    let parsed_audio: Vec<String> = parsed.map(|p| p.audio.clone()).unwrap_or_default();
    let parsed_channels: Vec<String> = parsed.map(|p| p.channels.clone()).unwrap_or_default();
    let visual_tags = stream_visual_tags(&parsed_hdr, &search_text);
    let audio_tags = stream_audio_tags(&parsed_audio, &search_text);
    let audio_channels = stream_audio_channels(&parsed_channels, &search_text);
    let encode = stream_encode(parsed.and_then(|p| p.codec.as_deref()), &search_text);
    let languages = {
        let from_parsed: Vec<DebridStreamLanguage> = parsed
            .map(|p| p.languages.iter().filter_map(|l| language_for(l)).collect())
            .unwrap_or_default();
        if !from_parsed.is_empty() {
            from_parsed
        } else {
            let text = language_search_text(stream);
            language_regexes()
                .iter()
                .filter(|(_, re)| re.is_match(&text))
                .map(|(lang, _)| *lang)
                .collect()
        }
    };
    let release_group = parsed
        .and_then(|p| p.group.clone())
        .filter(|g| !g.trim().is_empty())
        .unwrap_or_else(|| release_group_from_text(&search_text));
    DebridStreamFacts {
        resolution,
        quality,
        visual_tags,
        audio_tags,
        audio_channels,
        encode,
        languages,
        release_group,
        size: stream_size(stream),
        resolution_rank: rank(resolution, &preferences.preferred_resolutions),
        quality_rank: rank(quality, &preferences.preferred_qualities),
        visual_rank: 0,
        audio_rank: 0,
        channel_rank: 0,
        encode_rank: rank(encode, &preferences.preferred_encodes),
        language_rank: 0,
    }
    .with_ranks(preferences)
}

impl DebridStreamFacts {
    fn with_ranks(mut self, preferences: &DebridStreamPreferences) -> Self {
        self.visual_rank = rank_any(&self.visual_tags, &preferences.preferred_visual_tags);
        self.audio_rank = rank_any(&self.audio_tags, &preferences.preferred_audio_tags);
        self.channel_rank = rank_any(&self.audio_channels, &preferences.preferred_audio_channels);
        self.language_rank = if self.languages.is_empty() {
            RANK_MAX
        } else {
            self.languages
                .iter()
                .map(|l| rank_clone(l, &preferences.preferred_languages))
                .min()
                .unwrap_or(RANK_MAX)
        };
        self
    }
}

fn resolution_tokens() -> &'static [(Regex, DebridStreamResolution)] {
    static TOKENS: OnceLock<Vec<(Regex, DebridStreamResolution)>> = OnceLock::new();
    TOKENS.get_or_init(|| {
        use DebridStreamResolution as R;
        let groups: Vec<(Vec<&str>, R)> = vec![
            (vec!["2160p?", "4k", "uhd"], R::P2160),
            (vec!["1440p?", "2k"], R::P1440),
            (vec!["1080p?", "fhd"], R::P1080),
            (vec!["720p?", "hd"], R::P720),
            (vec!["576p?"], R::P576),
            (vec!["480p?", "sd"], R::P480),
            (vec!["360p?"], R::P360),
        ];
        groups
            .into_iter()
            .map(|(tokens, res)| (Regex::new(&token_pattern(&tokens, false)).unwrap(), res))
            .collect()
    })
}

fn resolution_value(value: Option<&str>) -> Option<DebridStreamResolution> {
    let normalized = value.unwrap_or("").to_lowercase();
    resolution_tokens()
        .iter()
        .find(|(regex, _)| regex.is_match(&normalized))
        .map(|(_, res)| *res)
}

fn stream_resolution(
    parsed_resolution: Option<&str>,
    parsed_quality: Option<&str>,
    search_text: &str,
) -> DebridStreamResolution {
    resolution_value(parsed_resolution)
        .or_else(|| resolution_value(parsed_quality))
        .or_else(|| resolution_value(Some(search_text)))
        .unwrap_or(DebridStreamResolution::Unknown)
}

fn stream_quality(parsed_quality: Option<&str>, search_text: &str) -> DebridStreamQuality {
    let mut parts: Vec<&str> = Vec::new();
    if let Some(q) = parsed_quality {
        parts.push(q);
    }
    parts.push(search_text);
    let text = parts.join(" ").to_lowercase();
    use DebridStreamQuality as Q;
    if text.contains("remux") {
        Q::BlurayRemux
    } else if text.contains("blu-ray") || text.contains("bluray") || text.contains("bdrip") || text.contains("brrip") {
        Q::Bluray
    } else if text.contains("web-dl") || text.contains("webdl") {
        Q::WebDl
    } else if text.contains("webrip") || text.contains("web-rip") {
        Q::Webrip
    } else if text.contains("hdrip") {
        Q::Hdrip
    } else if text.contains("hd-rip") || text.contains("hcrip") {
        Q::HdRip
    } else if text.contains("dvdrip") {
        Q::Dvdrip
    } else if text.contains("hdtv") {
        Q::Hdtv
    } else if has_token(&text, "cam") {
        Q::Cam
    } else if has_token(&text, "ts") {
        Q::Ts
    } else if has_token(&text, "tc") {
        Q::Tc
    } else if has_token(&text, "scr") {
        Q::Scr
    } else {
        Q::Unknown
    }
}

fn is_dolby_vision_token(value: &str) -> bool {
    let normalized: String = value
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    normalized == "dv" || normalized == "dovi" || normalized == "dolbyvision"
}

fn is_hdr_token(value: &str) -> bool {
    let normalized: String = value
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+')
        .collect();
    normalized == "hdr" || normalized == "hdr10" || normalized == "hdr10+" || normalized == "hlg"
}

fn stream_visual_tags(parsed_hdr: &[String], search_text: &str) -> Vec<DebridStreamVisualTag> {
    let mut joined: Vec<String> = parsed_hdr.to_vec();
    joined.push(search_text.to_string());
    let text = joined.join(" ").to_lowercase();
    let has_dv = parsed_hdr.iter().any(|h| is_dolby_vision_token(h))
        || cached_regex("(^|[^a-z0-9])(dv|dovi|dolby[ ._-]?vision)([^a-z0-9]|$)").is_match(search_text);
    let has_hdr = parsed_hdr.iter().any(|h| is_hdr_token(h))
        || cached_regex(r"(^|[^a-z0-9])(hdr|hdr10|hdr10plus|hdr10\+|hlg)([^a-z0-9]|$)").is_match(search_text);
    use DebridStreamVisualTag as V;
    let mut tags: Vec<V> = Vec::new();
    if has_dv && has_hdr {
        tags.push(V::HdrDv);
    }
    if has_dv && !has_hdr {
        tags.push(V::DvOnly);
    }
    if has_hdr && !has_dv {
        tags.push(V::HdrOnly);
    }
    if text.contains("hdr10+") || text.contains("hdr10plus") {
        tags.push(V::Hdr10Plus);
    }
    if text.contains("hdr10") {
        tags.push(V::Hdr10);
    }
    if has_dv {
        tags.push(V::Dv);
    }
    if has_hdr {
        tags.push(V::Hdr);
    }
    if has_token(&text, "hlg") {
        tags.push(V::Hlg);
    }
    if text.contains("10bit") || text.contains("10 bit") {
        tags.push(V::TenBit);
    }
    if has_token(&text, "3d") {
        tags.push(V::ThreeD);
    }
    if has_token(&text, "imax") {
        tags.push(V::Imax);
    }
    if has_token(&text, "ai") {
        tags.push(V::Ai);
    }
    if has_token(&text, "sdr") {
        tags.push(V::Sdr);
    }
    if text.contains("h-ou") {
        tags.push(V::HOu);
    }
    if text.contains("h-sbs") {
        tags.push(V::HSbs);
    }
    tags.dedup();
    if tags.is_empty() {
        vec![V::Unknown]
    } else {
        tags
    }
}

fn stream_audio_tags(parsed_audio: &[String], search_text: &str) -> Vec<DebridStreamAudioTag> {
    let mut joined: Vec<String> = parsed_audio.to_vec();
    joined.push(search_text.to_string());
    let text = joined.join(" ").to_lowercase();
    use DebridStreamAudioTag as A;
    let mut tags: Vec<A> = Vec::new();
    if has_token(&text, "atmos") {
        tags.push(A::Atmos);
    }
    if text.contains("dd+") || text.contains("ddp") || text.contains("dolby digital plus") {
        tags.push(A::DdPlus);
    }
    if has_token(&text, "dd") || text.contains("ac3") || text.contains("dolby digital") {
        tags.push(A::Dd);
    }
    if text.contains("dts:x") || text.contains("dtsx") {
        tags.push(A::DtsX);
    }
    if text.contains("dts-hd ma") || text.contains("dtshd ma") {
        tags.push(A::DtsHdMa);
    }
    if text.contains("dts-hd") || text.contains("dtshd") {
        tags.push(A::DtsHd);
    }
    if text.contains("dts-es") || text.contains("dtses") {
        tags.push(A::DtsEs);
    }
    if has_token(&text, "dts") {
        tags.push(A::Dts);
    }
    if text.contains("truehd") || text.contains("true hd") {
        tags.push(A::Truehd);
    }
    if has_token(&text, "opus") {
        tags.push(A::Opus);
    }
    if has_token(&text, "flac") {
        tags.push(A::Flac);
    }
    if has_token(&text, "aac") {
        tags.push(A::Aac);
    }
    tags.dedup();
    if tags.is_empty() {
        vec![A::Unknown]
    } else {
        tags
    }
}

fn stream_audio_channels(
    parsed_channels: &[String],
    search_text: &str,
) -> Vec<DebridStreamAudioChannel> {
    let mut joined: Vec<String> = parsed_channels.to_vec();
    joined.push(search_text.to_string());
    let text = joined.join(" ").to_lowercase();
    use DebridStreamAudioChannel as C;
    let mut channels: Vec<C> = Vec::new();
    if has_token(&text, "7.1") {
        channels.push(C::Ch7_1);
    }
    if has_token(&text, "6.1") {
        channels.push(C::Ch6_1);
    }
    if has_token(&text, "5.1") || has_token(&text, "6ch") {
        channels.push(C::Ch5_1);
    }
    if has_token(&text, "2.0") {
        channels.push(C::Ch2_0);
    }
    channels.dedup();
    if channels.is_empty() {
        vec![C::Unknown]
    } else {
        channels
    }
}

fn stream_encode(parsed_codec: Option<&str>, search_text: &str) -> DebridStreamEncode {
    let mut parts: Vec<&str> = Vec::new();
    if let Some(c) = parsed_codec {
        parts.push(c);
    }
    parts.push(search_text);
    let text = parts.join(" ").to_lowercase();
    use DebridStreamEncode as E;
    if has_token(&text, "av1") {
        E::Av1
    } else if has_token(&text, "hevc") || has_token(&text, "h265") || has_token(&text, "x265") {
        E::Hevc
    } else if has_token(&text, "avc") || has_token(&text, "h264") || has_token(&text, "x264") {
        E::Avc
    } else if has_token(&text, "xvid") {
        E::Xvid
    } else if has_token(&text, "divx") {
        E::Divx
    } else {
        E::Unknown
    }
}

/// Aliases beyond each language's code (Kotlin `languageAliases`).
fn language_aliases(language: DebridStreamLanguage) -> &'static [&'static str] {
    use DebridStreamLanguage as L;
    match language {
        L::En => &["eng", "english"],
        L::Hi => &["hin", "hindi"],
        L::It => &["ita", "italian", "italiano"],
        L::Es => &["spa", "esp", "spanish", "espanol", "castellano"],
        L::Fr => &["fre", "french", "truefrench"],
        L::De => &["ger", "deu", "german", "deutsch"],
        L::Pt => &["portuguese", "portugues"],
        L::Pl => &["pol", "polish"],
        L::Cs => &["cze", "czech"],
        L::La => &["latino"],
        L::Ja => &["jpn", "japanese"],
        L::Ko => &["kor", "korean"],
        L::Zh => &["chinese"],
        L::Multi | L::Unknown => &[],
    }
}

fn language_regexes() -> &'static [(DebridStreamLanguage, Regex)] {
    static REGEXES: OnceLock<Vec<(DebridStreamLanguage, Regex)>> = OnceLock::new();
    REGEXES.get_or_init(|| {
        DebridStreamLanguage::all()
            .into_iter()
            .map(|language| {
                let mut tokens: Vec<&str> = vec![language.code()];
                tokens.extend(language_aliases(language));
                (language, cached_regex(&token_pattern(&tokens, true)))
            })
            .collect()
    })
}

fn language_for(value: &str) -> Option<DebridStreamLanguage> {
    let normalized = value.trim().to_lowercase();
    DebridStreamLanguage::all().into_iter().find(|lang| {
        normalized == lang.code()
            || normalized == lang.label().to_lowercase()
            || language_aliases(*lang).contains(&normalized.as_str())
    })
}

fn release_group_from_text(text: &str) -> String {
    cached_regex(r"-([a-z0-9][a-z0-9._]{1,24})($|\.)")
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

fn stream_size(stream: &StreamItem) -> Option<i64> {
    stream
        .client_resolve
        .as_ref()
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref())
        .and_then(|raw| raw.size)
        .or(stream.behavior_hints.video_size)
        .or_else(|| stream.debrid_cache_status.as_ref().and_then(|s| s.cached_size))
}

fn stream_texts(stream: &StreamItem) -> Vec<String> {
    let resolve = stream.client_resolve.as_ref();
    let raw = resolve.and_then(|r| r.stream.as_ref()).and_then(|s| s.raw.as_ref());
    let mut texts: Vec<String> = Vec::new();
    for candidate in [
        stream.name.as_deref(),
        stream.title.as_deref(),
        stream.description.as_deref(),
        stream.behavior_hints.filename.as_deref(),
        stream.debrid_cache_status.as_ref().and_then(|s| s.cached_name.as_deref()),
        resolve.and_then(|r| r.torrent_name.as_deref()),
        resolve.and_then(|r| r.filename.as_deref()),
        raw.and_then(|r| r.torrent_name.as_deref()),
        raw.and_then(|r| r.filename.as_deref()),
    ] {
        if let Some(t) = candidate {
            texts.push(t.to_string());
        }
    }
    texts
}

fn stream_search_text(stream: &StreamItem) -> String {
    let parsed = stream
        .client_resolve
        .as_ref()
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref())
        .and_then(|raw| raw.parsed.as_ref());
    let mut parts = stream_texts(stream);
    if let Some(p) = parsed {
        if let Some(v) = &p.resolution {
            parts.push(v.clone());
        }
        if let Some(v) = &p.quality {
            parts.push(v.clone());
        }
        if let Some(v) = &p.codec {
            parts.push(v.clone());
        }
        if !p.hdr.is_empty() {
            parts.push(p.hdr.join(" "));
        }
        if !p.audio.is_empty() {
            parts.push(p.audio.join(" "));
        }
    }
    parts.join(" ").to_lowercase()
}

/// A title word-sequence pattern (Kotlin `titleRegex`); the
/// lookahead boundary is checked manually in `replace_first`.
struct TitlePattern {
    pattern: String,
    regex: Regex,
}

impl TitlePattern {
    fn replace_first(&self, text: &str) -> String {
        for m in self.regex.find_iter(text) {
            let next_ok = text[m.end()..]
                .chars()
                .next()
                .map(|c| !c.is_ascii_alphanumeric())
                .unwrap_or(true);
            if next_ok {
                let mut out = String::with_capacity(text.len());
                out.push_str(&text[..m.start()]);
                out.push(' ');
                out.push_str(&text[m.end()..]);
                return out;
            }
        }
        text.to_string()
    }
}

fn title_pattern(title: &str) -> Option<TitlePattern> {
    let lowered = title.to_lowercase();
    let words: Vec<&str> = lowered
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return None;
    }
    let pattern = format!("(^|[^a-z0-9]){}(?=[^a-z0-9]|$)", words.join(NON_ALPHANUMERIC));
    let regex_source = format!("(^|[^a-z0-9]){}", words.join(NON_ALPHANUMERIC));
    Some(TitlePattern {
        pattern,
        regex: Regex::new(&regex_source).unwrap(),
    })
}

/// Removes the media title from each text before languages are
/// matched, so title words are not read as the stream language.
fn language_search_text(stream: &StreamItem) -> String {
    let resolve = stream.client_resolve.as_ref();
    let parsed_title = resolve
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref())
        .and_then(|raw| raw.parsed.as_ref())
        .and_then(|p| p.parsed_title.clone());
    let mut patterns: Vec<TitlePattern> = Vec::new();
    for title in [parsed_title, resolve.and_then(|r| r.title.clone())]
        .into_iter()
        .flatten()
    {
        if let Some(p) = title_pattern(&title) {
            if !patterns.iter().any(|existing| existing.pattern == p.pattern) {
                patterns.push(p);
            }
        }
    }
    patterns.sort_by(|a, b| b.pattern.len().cmp(&a.pattern.len()));
    stream_texts(stream)
        .iter()
        .map(|text| {
            let mut remaining = text.to_lowercase();
            for pattern in &patterns {
                remaining = pattern.replace_first(&remaining);
            }
            remaining
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------
// Effective preferences (legacy settings fields -> preferences)
// ---------------------------------------------------------------------

/// Ports `DebridStreamMetadata.effectivePreferences`.
pub fn effective_preferences(settings: &DebridSettings) -> DebridStreamPreferences {
    let default = DebridStreamPreferences::default();
    if settings.stream_preferences != default {
        return settings.stream_preferences.normalized();
    }
    if settings.stream_max_results == 0
        && settings.stream_sort_mode == DebridStreamSortMode::Default
        && settings.stream_minimum_quality == DebridStreamMinimumQuality::Any
        && settings.stream_dolby_vision_filter == DebridStreamFeatureFilter::Any
        && settings.stream_hdr_filter == DebridStreamFeatureFilter::Any
        && settings.stream_codec_filter == DebridStreamCodecFilter::Any
    {
        return default;
    }
    let mut preferences = default;
    preferences.max_results = settings.stream_max_results;
    preferences.sort_criteria = match settings.stream_sort_mode {
        DebridStreamSortMode::Default => preferences.sort_criteria.clone(),
        DebridStreamSortMode::QualityDesc => vec![
            DebridStreamSortCriterion { key: DebridStreamSortKey::Resolution, direction: DebridStreamSortDirection::Desc },
            DebridStreamSortCriterion { key: DebridStreamSortKey::Quality, direction: DebridStreamSortDirection::Desc },
            DebridStreamSortCriterion { key: DebridStreamSortKey::Size, direction: DebridStreamSortDirection::Desc },
        ],
        DebridStreamSortMode::SizeDesc => vec![DebridStreamSortCriterion {
            key: DebridStreamSortKey::Size,
            direction: DebridStreamSortDirection::Desc,
        }],
        DebridStreamSortMode::SizeAsc => vec![DebridStreamSortCriterion {
            key: DebridStreamSortKey::Size,
            direction: DebridStreamSortDirection::Asc,
        }],
    };
    preferences.required_resolutions = DebridStreamResolution::default_order()
        .into_iter()
        .filter(|r| r.value() >= settings.stream_minimum_quality.min_resolution() && *r != DebridStreamResolution::Unknown)
        .collect();
    let dv_tags = [
        DebridStreamVisualTag::Dv,
        DebridStreamVisualTag::DvOnly,
        DebridStreamVisualTag::HdrDv,
    ];
    match settings.stream_dolby_vision_filter {
        DebridStreamFeatureFilter::Any => {}
        DebridStreamFeatureFilter::Exclude => preferences.excluded_visual_tags.extend(dv_tags),
        DebridStreamFeatureFilter::Only => preferences.required_visual_tags.extend(dv_tags),
    }
    let hdr_tags = [
        DebridStreamVisualTag::Hdr,
        DebridStreamVisualTag::Hdr10,
        DebridStreamVisualTag::Hdr10Plus,
        DebridStreamVisualTag::Hlg,
        DebridStreamVisualTag::HdrOnly,
        DebridStreamVisualTag::HdrDv,
    ];
    match settings.stream_hdr_filter {
        DebridStreamFeatureFilter::Any => {}
        DebridStreamFeatureFilter::Exclude => preferences.excluded_visual_tags.extend(hdr_tags),
        DebridStreamFeatureFilter::Only => preferences.required_visual_tags.extend(hdr_tags),
    }
    match settings.stream_codec_filter {
        DebridStreamCodecFilter::Any => {}
        DebridStreamCodecFilter::H264 => preferences.required_encodes = vec![DebridStreamEncode::Avc],
        DebridStreamCodecFilter::Hevc => preferences.required_encodes = vec![DebridStreamEncode::Hevc],
        DebridStreamCodecFilter::Av1 => preferences.required_encodes = vec![DebridStreamEncode::Av1],
    }
    preferences.normalized()
}

// ---------------------------------------------------------------------
// Managed-stream classification
// ---------------------------------------------------------------------

/// Ports `StreamItem.isManagedDebridStream`.
pub fn is_managed_debrid_stream(stream: &StreamItem) -> bool {
    let status = stream.debrid_cache_status.as_ref();
    stream.is_addon_debrid_candidate()
        && (stream.is_direct_debrid_stream()
            || (stream.is_torrent_stream()
                && status.is_some()
                && DebridProviders::by_id(Some(&status.unwrap().provider_id))
                    .map(|p| p.supports(DebridProviderCapability::LocalTorrentCacheCheck))
                    .unwrap_or(false)
                && status.unwrap().state != StreamDebridCacheState::Checking))
}

fn is_uncached_debrid_stream(stream: &StreamItem) -> bool {
    stream.is_installed_addon_stream()
        && DebridProviders::by_id(stream.debrid_cache_status.as_ref().map(|s| s.provider_id.as_str()))
            .map(|p| p.supports(DebridProviderCapability::LocalTorrentCacheCheck))
            .unwrap_or(false)
        && stream.debrid_cache_status.as_ref().map(|s| s.state) == Some(StreamDebridCacheState::NotCached)
}

fn is_inactive_resolver_stream(stream: &StreamItem, settings: &DebridSettings) -> bool {
    let Some(stream_provider) =
        DebridProviders::by_id(stream.client_resolve.as_ref().and_then(|r| r.service.as_deref()))
    else {
        return false;
    };
    let Some(active) = settings.active_resolver_provider_id() else {
        return false;
    };
    stream.is_direct_debrid_stream() && stream_provider.id != active
}

/// Ports `DebridStreamPresentation.rendersBadges`.
pub fn renders_badges(stream: &StreamItem, settings: &DebridSettings) -> bool {
    settings.can_resolve_playable_links() && is_managed_debrid_stream(stream)
}

// ---------------------------------------------------------------------
// Filtering / sorting / limits
// ---------------------------------------------------------------------

fn matches_filters(facts: &DebridStreamFacts, preferences: &DebridStreamPreferences) -> bool {
    if !preferences.required_resolutions.is_empty()
        && !preferences.required_resolutions.contains(&facts.resolution)
    {
        return false;
    }
    if preferences.excluded_resolutions.contains(&facts.resolution) {
        return false;
    }
    if !preferences.required_qualities.is_empty() && !preferences.required_qualities.contains(&facts.quality) {
        return false;
    }
    if preferences.excluded_qualities.contains(&facts.quality) {
        return false;
    }
    if !preferences.required_visual_tags.is_empty()
        && !facts.visual_tags.iter().any(|t| preferences.required_visual_tags.contains(t))
    {
        return false;
    }
    if facts.visual_tags.iter().any(|t| preferences.excluded_visual_tags.contains(t)) {
        return false;
    }
    if !preferences.required_audio_tags.is_empty()
        && !facts.audio_tags.iter().any(|t| preferences.required_audio_tags.contains(t))
    {
        return false;
    }
    if facts.audio_tags.iter().any(|t| preferences.excluded_audio_tags.contains(t)) {
        return false;
    }
    if !preferences.required_audio_channels.is_empty()
        && !facts.audio_channels.iter().any(|t| preferences.required_audio_channels.contains(t))
    {
        return false;
    }
    if facts.audio_channels.iter().any(|t| preferences.excluded_audio_channels.contains(t)) {
        return false;
    }
    if !preferences.required_encodes.is_empty() && !preferences.required_encodes.contains(&facts.encode) {
        return false;
    }
    if preferences.excluded_encodes.contains(&facts.encode) {
        return false;
    }
    if !preferences.required_languages.is_empty()
        && !facts.languages.iter().any(|l| preferences.required_languages.contains(l))
    {
        return false;
    }
    if !facts.languages.is_empty()
        && facts.languages.iter().all(|l| preferences.excluded_languages.contains(l))
    {
        return false;
    }
    if !preferences.required_release_groups.is_empty()
        && !preferences
            .required_release_groups
            .iter()
            .any(|g| eq_ic(&facts.release_group, g))
    {
        return false;
    }
    if preferences.excluded_release_groups.iter().any(|g| eq_ic(&facts.release_group, g)) {
        return false;
    }
    if preferences.size_min_gb > 0 {
        if let Some(size) = facts.size {
            if size < preferences.size_min_gb * 1_000_000_000 {
                return false;
            }
        }
    }
    if preferences.size_max_gb > 0 {
        if let Some(size) = facts.size {
            if size > preferences.size_max_gb * 1_000_000_000 {
                return false;
            }
        }
    }
    true
}

fn cmp_i64(a: i64, b: i64) -> i32 {
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

fn compare_key(
    left: &DebridStreamFacts,
    right: &DebridStreamFacts,
    criterion: &DebridStreamSortCriterion,
) -> i32 {
    let direction: i32 = if criterion.direction == DebridStreamSortDirection::Asc {
        1
    } else {
        -1
    };
    match criterion.key {
        DebridStreamSortKey::Resolution => cmp_i64(left.resolution_rank, right.resolution_rank) * -direction,
        DebridStreamSortKey::Quality => cmp_i64(left.quality_rank, right.quality_rank) * -direction,
        DebridStreamSortKey::VisualTag => cmp_i64(left.visual_rank, right.visual_rank) * -direction,
        DebridStreamSortKey::AudioTag => cmp_i64(left.audio_rank, right.audio_rank) * -direction,
        DebridStreamSortKey::AudioChannel => cmp_i64(left.channel_rank, right.channel_rank) * -direction,
        DebridStreamSortKey::Encode => cmp_i64(left.encode_rank, right.encode_rank) * -direction,
        DebridStreamSortKey::Size => cmp_i64(left.size.unwrap_or(0), right.size.unwrap_or(0)) * direction,
        DebridStreamSortKey::Language => cmp_i64(left.language_rank, right.language_rank) * -direction,
        // Kotlin: no direction multiplier on release group.
        DebridStreamSortKey::ReleaseGroup => {
            let l = left.release_group.to_lowercase();
            let r = right.release_group.to_lowercase();
            match l.cmp(&r) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }
        }
    }
}

fn apply_limits(
    streams: Vec<(StreamItem, DebridStreamFacts)>,
    preferences: &DebridStreamPreferences,
) -> Vec<(StreamItem, DebridStreamFacts)> {
    let mut resolution_counts: HashMap<DebridStreamResolution, i64> = HashMap::new();
    let mut quality_counts: HashMap<DebridStreamQuality, i64> = HashMap::new();
    let mut result: Vec<(StreamItem, DebridStreamFacts)> = Vec::new();
    for stream in streams {
        if preferences.max_results > 0 && result.len() as i64 >= preferences.max_results {
            break;
        }
        if preferences.max_per_resolution > 0 {
            let count = resolution_counts.get(&stream.1.resolution).copied().unwrap_or(0);
            if count >= preferences.max_per_resolution {
                continue;
            }
        }
        if preferences.max_per_quality > 0 {
            let count = quality_counts.get(&stream.1.quality).copied().unwrap_or(0);
            if count >= preferences.max_per_quality {
                continue;
            }
        }
        *resolution_counts.entry(stream.1.resolution).or_insert(0) += 1;
        *quality_counts.entry(stream.1.quality).or_insert(0) += 1;
        result.push(stream);
    }
    result
}

/// Ports `applyPreferencesWithFacts`.
pub fn apply_preferences_with_facts(
    streams: &[StreamItem],
    settings: &DebridSettings,
) -> Vec<(StreamItem, DebridStreamFacts)> {
    let preferences = effective_preferences(settings);
    let mut matched: Vec<(StreamItem, DebridStreamFacts)> = streams
        .iter()
        .map(|s| {
            let facts = stream_facts(s, &preferences);
            (s.clone(), facts)
        })
        .filter(|(_, facts)| matches_filters(facts, &preferences))
        .collect();
    if !preferences.sort_criteria.is_empty() {
        let criteria = preferences.sort_criteria.clone();
        matched.sort_by(|left, right| {
            for criterion in &criteria {
                let comparison = compare_key(&left.1, &right.1, criterion);
                if comparison != 0 {
                    return match comparison.cmp(&0) {
                        std::cmp::Ordering::Less => std::cmp::Ordering::Less,
                        _ => std::cmp::Ordering::Greater,
                    };
                }
            }
            std::cmp::Ordering::Equal
        });
    }
    apply_limits(matched, &preferences)
}

/// Ports `applyPreferences`.
pub fn apply_preferences(streams: &[StreamItem], settings: &DebridSettings) -> Vec<StreamItem> {
    apply_preferences_with_facts(streams, settings)
        .into_iter()
        .map(|(s, _)| s)
        .collect()
}

// ---------------------------------------------------------------------
// Group presentation
// ---------------------------------------------------------------------

/// Ports `DebridStreamPresentation.apply`.
pub fn apply_presentation(
    groups: &[AddonStreamGroup],
    settings: &DebridSettings,
) -> Vec<AddonStreamGroup> {
    if !settings.can_resolve_playable_links() {
        return groups.to_vec();
    }
    let formatter = DebridStreamFormatter::new();
    groups
        .iter()
        .map(|group| {
            let visible: Vec<StreamItem> = group
                .streams
                .iter()
                .filter(|s| !is_inactive_resolver_stream(s, settings))
                .filter(|s| !is_uncached_debrid_stream(s))
                .cloned()
                .collect();
            let debrid_streams: Vec<StreamItem> = visible
                .iter()
                .filter(|s| is_managed_debrid_stream(s))
                .cloned()
                .collect();
            let mut out = group.clone();
            if debrid_streams.is_empty() {
                out.streams = visible;
                return out;
            }
            let should_format = settings.has_custom_stream_formatting()
                || debrid_streams.iter().any(|s| !s.badges.is_empty());
            let presented: Vec<StreamItem> = apply_preferences_with_facts(&debrid_streams, settings)
                .into_iter()
                .map(|(stream, facts)| {
                    if should_format {
                        formatter.format_with_facts(&stream, settings, &facts)
                    } else {
                        stream
                    }
                })
                .collect();
            let passthrough: Vec<StreamItem> = visible
                .iter()
                .filter(|s| !is_managed_debrid_stream(s))
                .cloned()
                .collect();
            out.streams = presented.into_iter().chain(passthrough).collect();
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_models::*;
    use std::collections::BTreeMap;

    fn local_torbox_stream(
        name: &str,
        filename: &str,
        size: i64,
        cache_state: StreamDebridCacheState,
    ) -> StreamItem {
        StreamItem {
            name: Some(name.into()),
            info_hash: Some("abcdef1234567890abcdef1234567890abcdef12"[..40].to_string()),
            addon_name: "Addon".into(),
            addon_id: "addon:test".into(),
            behavior_hints: StreamBehaviorHints {
                filename: Some(filename.into()),
                video_size: Some(size),
                ..Default::default()
            },
            debrid_cache_status: Some(StreamDebridCacheStatus {
                provider_id: TORBOX_ID.into(),
                provider_name: "Torbox".into(),
                state: cache_state,
                cached_name: Some(filename.into()),
                cached_size: Some(size),
            }),
            ..Default::default()
        }
    }

    fn torbox_cached(name: &str, filename: &str, size: i64) -> StreamItem {
        local_torbox_stream(name, filename, size, StreamDebridCacheState::Cached)
    }

    fn premiumize_direct_stream(
        name: &str,
        filename: &str,
        size: i64,
        title: Option<&str>,
    ) -> StreamItem {
        StreamItem {
            name: Some(name.into()),
            addon_name: "Torrentio".into(),
            addon_id: "addon:torrentio".into(),
            client_resolve: Some(StreamClientResolve {
                resolve_type: Some("debrid".into()),
                service: Some(PREMIUMIZE_ID.into()),
                filename: Some(filename.into()),
                title: title.map(str::to_string),
                is_cached: Some(true),
                stream: Some(StreamClientResolveStream {
                    raw: Some(StreamClientResolveRaw {
                        filename: Some(filename.into()),
                        size: Some(size),
                        parsed: Some(StreamClientResolveParsed {
                            resolution: Some("2160p".into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn settings_with_key(provider: &str) -> DebridSettings {
        let mut keys = BTreeMap::new();
        keys.insert(provider.to_string(), "key".to_string());
        DebridSettings {
            enabled: true,
            provider_api_keys: keys,
            ..Default::default()
        }
    }

    fn group(streams: Vec<StreamItem>) -> AddonStreamGroup {
        AddonStreamGroup {
            addon_name: "Addon".into(),
            addon_id: "addon:test".into(),
            streams,
            ..Default::default()
        }
    }

    fn names(groups: &[AddonStreamGroup]) -> Vec<String> {
        groups[0].streams.iter().map(|s| s.name.clone().unwrap_or_default()).collect()
    }

    #[test]
    fn formats_cached_streams_with_custom_templates() {
        let stream = torbox_cached(
            "Torrent",
            "Lost.S01E01.2160p.WEB-DL.H265.AAC-NAKSU.mkv",
            8_589_934_592,
        );
        let mut settings = settings_with_key("torbox");
        settings.stream_name_template =
            "{stream.resolution} {service.shortName} {service.cached::istrue[\"Ready\"||\"Not Ready\"]}".into();
        settings.stream_description_template =
            "{stream.quality} {stream.encode}\n{stream.size::bytes}\n{stream.filename}".into();
        let formatted = DebridStreamFormatter::new().format(&stream, &settings);
        assert_eq!(formatted.name.as_deref(), Some("2160p TB Ready"));
        let description = formatted.description.clone().unwrap_or_default();
        assert!(description.contains("WEB-DL HEVC"), "{description}");
        assert!(description.contains("8 GB"), "{description}");
        assert!(
            description.contains("Lost.S01E01.2160p.WEB-DL.H265.AAC-NAKSU.mkv"),
            "{description}"
        );
    }

    #[test]
    fn blank_templates_preserve_originals() {
        let mut stream = torbox_cached("Original torrent", "Movie.2026.1080p.WEB-DL.H265-GRP.mkv", 4_000_000_000);
        stream.description = Some("Original addon details".into());
        let mut settings = settings_with_key("torbox");
        settings.stream_name_template = String::new();
        settings.stream_description_template = String::new();
        let formatted = DebridStreamFormatter::new().format(&stream, &settings);
        assert_eq!(formatted.name.as_deref(), Some("Original torrent"));
        assert_eq!(formatted.description.as_deref(), Some("Original addon details"));
    }

    #[test]
    fn badges_flow_into_template_values() {
        let mut stream = torbox_cached(
            "Torrent",
            "Movie.2024.2160p.BluRay.REMUX.TrueHD.7.1-GRP.mkv",
            40_000_000_000,
        );
        stream.badges = vec![StreamBadge {
            name: "TRUEHD".into(),
            image_url: "https://example.test/truehd.png".into(),
            ..Default::default()
        }];
        let mut settings = settings_with_key("torbox");
        settings.stream_name_template = "{stream.rseMatched::join(' | ')}".into();
        settings.stream_description_template =
            "{stream.regexMatched::~TRUEHD[\"has-truehd\"||\"missing-truehd\"]}".into();
        let formatted = DebridStreamFormatter::new().format(&stream, &settings);
        assert_eq!(formatted.name.as_deref(), Some("TRUEHD"));
        assert_eq!(formatted.description.as_deref(), Some("has-truehd"));
        assert_eq!(formatted.badges.len(), 1);
        assert_eq!(formatted.badges[0].image_url, "https://example.test/truehd.png");
    }

    #[test]
    fn default_formatter_replaces_source_labels() {
        let stream = premiumize_direct_stream(
            "[P2P] Torrentio 2160p - PM Instant",
            "The.Boys.S03E01.Payback.2160p.WEB-DL.H265.mkv",
            12_000_000_000,
            None,
        );
        let presented = apply_presentation(&[group(vec![stream])], &settings_with_key("premiumize"));
        assert_eq!(names(&presented), vec!["2160p PM Instant".to_string()]);
    }

    #[test]
    fn preserves_original_order_by_default() {
        let streams = vec![
            torbox_cached("Low", "Movie.720p.BluRay.x264-GRP.mkv", 4_000_000_000),
            torbox_cached("Large", "Movie.2160p.BluRay.REMUX.HEVC-GRP.mkv", 40_000_000_000),
            torbox_cached("Mid", "Movie.1080p.WEB-DL.HEVC-GRP.mkv", 10_000_000_000),
        ];
        let presented = apply_presentation(&[group(streams)], &settings_with_key("torbox"));
        assert_eq!(
            names(&presented),
            vec!["720p TB Instant", "2160p TB Instant", "1080p TB Instant"]
        );
    }

    #[test]
    fn sorts_by_quality_when_criteria_selected() {
        let streams = vec![
            torbox_cached("Low", "Movie.720p.BluRay.x264-GRP.mkv", 4_000_000_000),
            torbox_cached("Large", "Movie.2160p.BluRay.REMUX.HEVC-GRP.mkv", 40_000_000_000),
            torbox_cached("Mid", "Movie.1080p.WEB-DL.HEVC-GRP.mkv", 10_000_000_000),
        ];
        let mut settings = settings_with_key("torbox");
        settings.stream_preferences.sort_criteria = DebridStreamSortCriterion::default_order();
        let presented = apply_presentation(&[group(streams)], &settings);
        assert_eq!(
            names(&presented),
            vec!["2160p TB Instant", "1080p TB Instant", "720p TB Instant"]
        );
    }

    #[test]
    fn filters_and_limits_keep_passthrough_urls() {
        let low = torbox_cached("Low", "Movie.720p.BluRay.x264-GRP.mkv", 4_000_000_000);
        let large = torbox_cached("Large", "Movie.2160p.BluRay.REMUX.HEVC-GRP.mkv", 40_000_000_000);
        let mid = torbox_cached("Mid", "Movie.1080p.WEB-DL.HEVC-GRP.mkv", 10_000_000_000);
        let url_stream = StreamItem {
            name: Some("Resolved addon URL".into()),
            url: Some("https://example.test/video.m3u8".into()),
            addon_name: "Addon".into(),
            addon_id: "addon:test".into(),
            ..Default::default()
        };
        let mut settings = settings_with_key("torbox");
        settings.stream_max_results = 2;
        settings.stream_sort_mode = DebridStreamSortMode::QualityDesc;
        settings.stream_minimum_quality = DebridStreamMinimumQuality::P1080;
        settings.stream_codec_filter = DebridStreamCodecFilter::Hevc;
        let presented = apply_presentation(&[group(vec![low, large, mid, url_stream])], &settings);
        assert_eq!(
            names(&presented),
            vec!["2160p TB Instant", "1080p TB Instant", "Resolved addon URL"]
        );
    }

    #[test]
    fn hides_uncached_addon_torrents() {
        let cached = torbox_cached("Cached", "Movie.1080p.WEB-DL.HEVC-GRP.mkv", 10_000_000_000);
        let uncached = local_torbox_stream(
            "Uncached",
            "Movie.2160p.WEB-DL.HEVC-GRP.mkv",
            20_000_000_000,
            StreamDebridCacheState::NotCached,
        );
        let presented = apply_presentation(&[group(vec![cached, uncached])], &settings_with_key("torbox"));
        assert_eq!(names(&presented), vec!["1080p TB Instant".to_string()]);
    }

    #[test]
    fn link_resolving_off_leaves_streams_untouched() {
        let uncached = local_torbox_stream(
            "Uncached",
            "Movie.2160p.WEB-DL.HEVC-GRP.mkv",
            20_000_000_000,
            StreamDebridCacheState::NotCached,
        );
        let mut settings = settings_with_key("torbox");
        settings.enabled = false;
        let presented = apply_presentation(&[group(vec![uncached])], &settings);
        assert_eq!(names(&presented), vec!["Uncached".to_string()]);
    }

    #[test]
    fn filtered_streams_format_with_filtering_facts() {
        let mut settings = settings_with_key("torbox");
        settings.stream_preferences.excluded_encodes = vec![DebridStreamEncode::Avc];
        settings.stream_name_template = "{stream.resolution} {stream.quality} {stream.encode}".into();
        settings.stream_description_template = "{stream.filename}".into();
        let passthrough = StreamItem {
            name: Some("Regular".into()),
            url: Some("https://example.com/movie.mkv".into()),
            addon_name: "Addon".into(),
            addon_id: "addon:test".into(),
            ..Default::default()
        };
        let debrid_streams = vec![
            torbox_cached("A", "Movie.2023.1080p.WEB-DL.DDP5.1.x265-GRP.mkv", 4_000_000_000),
            torbox_cached("B", "Movie.2023.2160p.BluRay.Remux.DV.HDR.HEVC.DTS-HD.MA-SGF.mkv", 40_000_000_000),
            torbox_cached("C", "Movie.2023.720p.WEBRip.AAC.x264-GRP.mkv", 1_000_000_000),
            torbox_cached("D", "Movie.2023.1440p.HDTV.HDR.AV1.mkv", 6_000_000_000),
        ];
        let mut all = debrid_streams.clone();
        all.push(passthrough.clone());
        let presented = apply_presentation(&[group(all)], &settings);
        let formatter = DebridStreamFormatter::new();
        let mut expected: Vec<StreamItem> = apply_preferences(&debrid_streams, &settings)
            .iter()
            .map(|s| formatter.format(s, &settings))
            .collect();
        expected.push(passthrough);
        assert_eq!(presented[0].streams, expected);
        assert_eq!(
            names(&presented)[..3],
            ["1080p WEB-DL HEVC", "2160p BluRay REMUX HEVC", "1440p HDTV AV1"]
        );
    }

    fn languages_of(stream: &StreamItem) -> Vec<DebridStreamLanguage> {
        stream_facts(stream, &DebridStreamPreferences::default()).languages
    }

    #[test]
    fn languages_from_release_words() {
        let mk = |filename: &str| torbox_cached("T", filename, 1_000_000_000);
        use DebridStreamLanguage as L;
        assert_eq!(
            languages_of(&mk("Movie.2023.1080p.WEB-DL.ITA.ENG.x264-GRP.mkv")),
            vec![L::En, L::It]
        );
        assert_eq!(languages_of(&mk("Movie.2023.TRUEFRENCH.1080p.WEB-DL.x265-GRP.mkv")), vec![L::Fr]);
        assert_eq!(languages_of(&mk("Movie.2023.FRENCH.1080p.WEB-DL.x265-GRP.mkv")), vec![L::Fr]);
        assert_eq!(languages_of(&mk("Movie.2023.German.DL.1080p.BluRay.x264-GRP.mkv")), vec![L::De]);
        assert_eq!(languages_of(&mk("Movie (2023) [BluRay][Castellano].mkv")), vec![L::Es]);
        assert_eq!(languages_of(&mk("Movie.2023.MULTI.1080p.BluRay.x264-GRP.mkv")), vec![L::Multi]);
        assert_eq!(languages_of(&mk("Por.Siempre.2023.1080p.WEB-DL.x264-GRP.mkv")), Vec::<DebridStreamLanguage>::new());
        assert_eq!(languages_of(&mk("Movie.2023.1080p.WEB-DL.x264-GRP.mkv")), Vec::<DebridStreamLanguage>::new());
    }

    #[test]
    fn languages_from_parsed_values() {
        let mut stream = premiumize_direct_stream("PM Instant", "Movie.2023.2160p.WEB-DL.H265.mkv", 12_000_000_000, None);
        stream
            .client_resolve
            .as_mut()
            .unwrap()
            .stream
            .as_mut()
            .unwrap()
            .raw
            .as_mut()
            .unwrap()
            .parsed
            .as_mut()
            .unwrap()
            .languages = vec!["ita".into(), "Eng".into(), "klingon".into()];
        use DebridStreamLanguage as L;
        assert_eq!(languages_of(&stream), vec![L::It, L::En]);
    }

    #[test]
    fn required_language_keeps_release_word_only_stream() {
        let italian = torbox_cached("First", "Movie.2023.1080p.WEB-DL.ITA.x264-GRP.mkv", 1_000_000_000);
        let english = torbox_cached("Second", "Movie.2023.1080p.WEB-DL.ENG.x264-GRP.mkv", 1_000_000_000);
        let mut settings = settings_with_key("torbox");
        settings.stream_preferences.required_languages = vec![DebridStreamLanguage::It];
        let result = apply_preferences(&[italian, english], &settings);
        assert_eq!(
            result.iter().map(|s| s.name.clone().unwrap_or_default()).collect::<Vec<_>>(),
            vec!["First".to_string()]
        );
    }

    #[test]
    fn title_words_are_not_languages() {
        let mk = |filename: &str, title: &str| {
            premiumize_direct_stream("PM Instant", filename, 1_000_000_000, Some(title))
        };
        use DebridStreamLanguage as L;
        assert_eq!(
            languages_of(&mk("The.French.Dispatch.2021.1080p.BluRay.x264-GRP.mkv", "The French Dispatch")),
            Vec::<DebridStreamLanguage>::new()
        );
        assert_eq!(
            languages_of(&mk("The.Italian.Job.2003.1080p.BluRay.ENG.x264-GRP.mkv", "The Italian Job")),
            vec![L::En]
        );
        assert_eq!(
            languages_of(&mk("The Italian Job (2003) 1080p BluRay ITA AC3.mkv", "The Italian Job")),
            vec![L::It]
        );
        assert_eq!(languages_of(&mk("French.2020.FRENCH.1080p.WEB-DL.x265-GRP.mkv", "French")), vec![L::Fr]);
    }

    #[test]
    fn parsed_title_words_are_not_languages() {
        let mut stream = premiumize_direct_stream(
            "PM Instant",
            "The.French.Dispatch.2021.1080p.BluRay.ITA.x264-GRP.mkv",
            1_000_000_000,
            None,
        );
        stream
            .client_resolve
            .as_mut()
            .unwrap()
            .stream
            .as_mut()
            .unwrap()
            .raw
            .as_mut()
            .unwrap()
            .parsed
            .as_mut()
            .unwrap()
            .parsed_title = Some("The French Dispatch".into());
        assert_eq!(languages_of(&stream), vec![DebridStreamLanguage::It]);
    }

    #[test]
    fn required_language_hides_title_only_stream() {
        let italian_title = premiumize_direct_stream(
            "First",
            "The.Italian.Job.2003.1080p.BluRay.ENG.x264-GRP.mkv",
            1_000_000_000,
            Some("The Italian Job"),
        );
        let italian_audio = premiumize_direct_stream(
            "Second",
            "The.Italian.Job.2003.1080p.BluRay.ITA.x264-GRP.mkv",
            2_000_000_000,
            Some("The Italian Job"),
        );
        let mut settings = settings_with_key("premiumize");
        settings.stream_preferences.required_languages = vec![DebridStreamLanguage::It];
        let result = apply_preferences(&[italian_title, italian_audio], &settings);
        assert_eq!(
            result.iter().map(|s| s.name.clone().unwrap_or_default()).collect::<Vec<_>>(),
            vec!["Second".to_string()]
        );
    }
}
