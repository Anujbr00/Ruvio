//! Stream template formatting. Ports `DebridStreamFormatter.kt`
//! (Phase 5 step 5): builds the template value map from a managed
//! stream + its facts, renders name/description through the
//! template engine, and falls back to the original name/description
//! when a template renders blank. Replaces the step‑0 stub.

use ruvio_models::*;

use crate::presentation::{is_managed_debrid_stream, DebridStreamFacts};
use crate::template::{render, TemplateValue, TemplateValues};

/// Kotlin `DebridStreamFormatterDefaults.DETAILED_NAME_TEMPLATE`.
pub const DEBRID_DETAILED_NAME_TEMPLATE: &str = "{stream.resolution::=2160p::or::stream.resolution::=1440p::or::stream.resolution::=1080p::or::stream.resolution::=720p::or::stream.quality::exists::or::stream.visualTags::exists::or::stream.tier::exists[\"▶ \"||\"\"]}{stream.resolution::=2160p[\"4K\"||\"\"]}{stream.resolution::=1440p[\"QHD\"||\"\"]}{stream.resolution::=1080p[\"FHD\"||\"\"]}{stream.resolution::=720p[\"HD\"||\"\"]}{stream.quality::exists[\" {stream.quality}\"||\"\"]}{stream.visualTags::exists[\" {stream.visualTags::join(' ')}\"||\"\"]}{stream.tier::exists[\" {stream.tier}\"||\"\"]}";

/// Kotlin `DebridStreamFormatterDefaults.DETAILED_DESCRIPTION_TEMPLATE`.
pub const DEBRID_DETAILED_DESCRIPTION_TEMPLATE: &str = "{stream.title::exists[\"🎬 {stream.title}\"||\"\"]}{stream.year::exists[\" ({stream.year})\"||\"\"]}{stream.seasonEpisode::exists[\" {stream.seasonEpisode::join(' ')}\"||\"\"]}{stream.edition::exists[\" · {stream.edition}\"||\"\"]}\n{stream.quality::exists[\"📀 {stream.quality}\"||\"\"]}{stream.encode::exists[\" · {stream.encode}\"||\"\"]}{stream.network::exists[\" · 📺 {stream.network}\"||\"\"]}\n{stream.audioTags::exists[\"🔊 {stream.audioTags::join(' ')}\"||\"\"]}{stream.audioChannels::exists[\" {stream.audioChannels::join(' ')}\"||\"\"]}{stream.languageEmojis::exists[\" 🌐 {stream.languageEmojis::join(' ')}\"||\"\"]}\n{stream.size::>0[\"📦 {stream.size::bytes}\"||\"\"]}{stream.bitrate::exists[\" · {stream.bitrate}\"||\"\"]}{stream.age::exists[\" · ⏳ {stream.age}\"||\"\"]}\n{service.shortName::exists[\"⚡ {service.shortName}\"||\"\"]}{stream.indexer::exists[\" · 🔎 {stream.indexer}\"||\"\"]}{stream.releaseGroup::exists[\" · 🏷️ {stream.releaseGroup}\"||\"\"]}";


/// Ports `DebridStreamFormatter`.
pub struct DebridStreamFormatter;

impl DebridStreamFormatter {
    pub fn new() -> Self {
        DebridStreamFormatter
    }

    /// Formats with facts computed here (Kotlin `format(stream, settings)`).
    pub fn format(&self, stream: &StreamItem, settings: &DebridSettings) -> StreamItem {
        let preferences = crate::presentation::effective_preferences(settings);
        let facts = crate::presentation::stream_facts(stream, &preferences);
        self.format_with_facts(stream, settings, &facts)
    }

    /// Formats with pre-computed facts (the presentation path).
    pub fn format_with_facts(
        &self,
        stream: &StreamItem,
        settings: &DebridSettings,
        facts: &DebridStreamFacts,
    ) -> StreamItem {
        if !is_managed_debrid_stream(stream) {
            return stream.clone();
        }
        let values = build_values(stream, facts);
        let (formatted_name, formatted_description) = self.render(settings, &values);
        let mut out = stream.clone();
        out.name = Some(if formatted_name.trim().is_empty() {
            stream
                .name
                .clone()
                .unwrap_or_else(|| DebridProviders::display_name(service_id(stream)))
        } else {
            formatted_name
        });
        out.description = if formatted_description.trim().is_empty() {
            // Kotlin: description ?: title (null stays null).
            stream.description.clone().or_else(|| stream.title.clone())
        } else {
            Some(formatted_description)
        };
        out
    }

    /// Ports `DebridStreamFormatter.render`: name lines joined with
    /// spaces and whitespace collapsed; description lines trimmed,
    /// blanks dropped, joined with newlines.
    pub fn render(
        &self,
        settings: &DebridSettings,
        values: &TemplateValues,
    ) -> (String, String) {
        let name = collapse_whitespace_runs(
            &render(&settings.stream_name_template, values)
                .lines()
                .map(|l| l.trim())
                .collect::<Vec<_>>()
                .join(" "),
        )
        .trim()
        .to_string();
        let description = render(&settings.stream_description_template, values)
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string();
        (name, description)
    }
}

impl Default for DebridStreamFormatter {
    fn default() -> Self {
        Self::new()
    }
}

fn collapse_whitespace_runs(input: &str) -> String {
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r');
    let mut out = String::with_capacity(input.len());
    let mut in_run = false;
    for c in input.chars() {
        if is_space(c) {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            in_run = false;
            out.push(c);
        }
    }
    out
}

fn service_id(stream: &StreamItem) -> Option<&str> {
    stream
        .debrid_cache_status
        .as_ref()
        .map(|s| s.provider_id.as_str())
        .or_else(|| {
            stream
                .client_resolve
                .as_ref()
                .and_then(|r| r.service.as_deref())
        })
}

fn service_cached(stream: &StreamItem, resolve: Option<&StreamClientResolve>) -> Option<bool> {
    match stream.debrid_cache_status.as_ref().map(|s| s.state) {
        Some(StreamDebridCacheState::Cached) => Some(true),
        Some(StreamDebridCacheState::NotCached) => Some(false),
        _ => resolve.and_then(|r| r.is_cached),
    }
}

fn stream_type_value(stream: &StreamItem, resolve: Option<&StreamClientResolve>) -> String {
    if stream.debrid_cache_status.is_some() {
        return "Debrid".into();
    }
    match resolve.and_then(|r| r.resolve_type.as_deref()) {
        Some(t) if t.eq_ignore_ascii_case("debrid") => "Debrid".into(),
        Some(t) if t.eq_ignore_ascii_case("torrent") => "p2p".into(),
        Some(t) => t.to_string(),
        None => String::new(),
    }
}

fn build_edition(parsed: Option<&StreamClientResolveParsed>) -> Option<String> {
    let parsed = parsed?;
    let mut parts: Vec<&str> = Vec::new();
    if parsed.extended == Some(true) {
        parts.push("extended");
    }
    if parsed.theatrical == Some(true) {
        parts.push("theatrical");
    }
    if parsed.remastered == Some(true) {
        parts.push("remastered");
    }
    if parsed.unrated == Some(true) {
        parts.push("unrated");
    }
    let joined = parts.join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn two_digits(value: i64) -> String {
    format!("{:0>2}", value)
}

fn build_season_episode_list(
    season: Option<i64>,
    episode: Option<i64>,
    seasons: &[i64],
    episodes: &[i64],
) -> Vec<String> {
    if let (Some(s), Some(e)) = (season, episode) {
        return vec![format!("S{}E{}", two_digits(s), two_digits(e))];
    }
    if seasons.is_empty() || episodes.is_empty() {
        return Vec::new();
    }
    seasons
        .iter()
        .flat_map(|s| episodes.iter().map(move |e| format!("S{}E{}", two_digits(*s), two_digits(*e))))
        .collect()
}

fn language_values(
    parsed: Option<&StreamClientResolveParsed>,
    facts: &DebridStreamFacts,
) -> Vec<String> {
    let from_parsed: Vec<String> = parsed.map(|p| p.languages.clone()).unwrap_or_default();
    if !from_parsed.is_empty() {
        from_parsed
    } else {
        facts.languages.iter().map(|l| l.code().to_string()).collect()
    }
}

/// Kotlin `languageEmoji`.
pub fn language_emoji(language: &str) -> String {
    match language.to_lowercase().as_str() {
        "en" | "eng" | "english" => "GB".into(),
        "hi" | "hin" | "hindi" => "IN".into(),
        "ml" | "mal" | "malayalam" => "IN".into(),
        "ta" | "tam" | "tamil" => "IN".into(),
        "te" | "tel" | "telugu" => "IN".into(),
        "ja" | "jpn" | "japanese" => "JP".into(),
        "ko" | "kor" | "korean" => "KR".into(),
        "fr" | "fre" | "fra" | "french" => "FR".into(),
        "es" | "spa" | "spanish" => "ES".into(),
        "de" | "ger" | "deu" | "german" => "DE".into(),
        "it" | "ita" | "italian" => "IT".into(),
        "multi" => "Multi".into(),
        _ => language.to_string(),
    }
}

fn labels_not_unknown<T>(items: &[T], label: impl Fn(&T) -> &str) -> Vec<String> {
    items
        .iter()
        .map(|i| label(i).to_string())
        .filter(|l| !l.eq_ignore_ascii_case("Unknown"))
        .collect()
}

/// Ports `DebridStreamFormatter.buildValues`.
fn build_values(stream: &StreamItem, facts: &DebridStreamFacts) -> TemplateValues {
    let resolve = stream.client_resolve.as_ref();
    let raw = resolve.and_then(|r| r.stream.as_ref()).and_then(|s| s.raw.as_ref());
    let parsed = raw.and_then(|r| r.parsed.as_ref());
    let seasons: Vec<i64> = parsed.map(|p| p.seasons.clone()).unwrap_or_default();
    let episodes: Vec<i64> = parsed.map(|p| p.episodes.clone()).unwrap_or_default();
    let season = resolve
        .and_then(|r| r.season)
        .or_else(|| seasons.first().copied());
    let episode = resolve
        .and_then(|r| r.episode)
        .or_else(|| episodes.first().copied());
    let edition = parsed
        .and_then(|p| p.edition.clone())
        .or_else(|| build_edition(parsed));
    let matched_badge_names: Vec<String> = stream.badges.iter().map(|b| b.name.clone()).collect();
    let languages = language_values(parsed, facts);
    let language_emojis: Vec<String> = languages.iter().map(|l| language_emoji(l)).collect();
    let sid = service_id(stream);

    let mut values = TemplateValues::new();
    let mut put = |values: &mut TemplateValues, key: &str, value: TemplateValue| {
        values.insert(key.to_string(), value);
    };
    put(&mut values, "stream.title",
        TemplateValue::opt_text(
            parsed
                .and_then(|p| p.parsed_title.clone())
                .or_else(|| resolve.and_then(|r| r.title.clone()))
                .or_else(|| stream.title.clone()),
        ));
    put(&mut values, "stream.year", TemplateValue::opt_int(parsed.and_then(|p| p.year)));
    put(&mut values, "stream.season", TemplateValue::opt_int(season));
    put(&mut values, "stream.episode", TemplateValue::opt_int(episode));
    put(&mut values, "stream.seasons", TemplateValue::int_list(seasons.clone()));
    put(&mut values, "stream.episodes", TemplateValue::int_list(episodes.clone()));
    put(&mut values, "stream.seasonEpisode",
        TemplateValue::string_list(build_season_episode_list(season, episode, &seasons, &episodes)));
    put(&mut values, "stream.formattedEpisodes",
        TemplateValue::Text(episodes.iter().map(|e| format!("E{}", two_digits(*e))).collect::<Vec<_>>().join(" | ")));
    put(&mut values, "stream.formattedSeasons",
        TemplateValue::Text(seasons.iter().map(|s| format!("S{}", two_digits(*s))).collect::<Vec<_>>().join(" | ")));
    put(&mut values, "stream.resolution",
        if facts.resolution == DebridStreamResolution::Unknown {
            TemplateValue::Null
        } else {
            TemplateValue::text(facts.resolution.label())
        });
    put(&mut values, "stream.library", TemplateValue::Bool(false));
    put(&mut values, "stream.quality",
        if facts.quality == DebridStreamQuality::Unknown {
            TemplateValue::Null
        } else {
            TemplateValue::text(facts.quality.label())
        });
    put(&mut values, "stream.visualTags",
        TemplateValue::string_list(labels_not_unknown(&facts.visual_tags, |t| t.label())));
    put(&mut values, "stream.audioTags",
        TemplateValue::string_list(labels_not_unknown(&facts.audio_tags, |t| t.label())));
    put(&mut values, "stream.audioChannels",
        TemplateValue::string_list(labels_not_unknown(&facts.audio_channels, |t| t.label())));
    put(&mut values, "stream.languages", TemplateValue::string_list(languages));
    put(&mut values, "stream.languageEmojis", TemplateValue::string_list(language_emojis));
    put(&mut values, "stream.size", TemplateValue::opt_bytes(facts.size));
    put(&mut values, "stream.folderSize", TemplateValue::opt_bytes(raw.and_then(|r| r.folder_size)));
    put(&mut values, "stream.encode",
        if facts.encode == DebridStreamEncode::Unknown {
            TemplateValue::Null
        } else {
            TemplateValue::text(facts.encode.label())
        });
    put(&mut values, "stream.indexer",
        TemplateValue::opt_text(
            raw.and_then(|r| r.indexer.clone())
                .or_else(|| raw.and_then(|r| r.tracker.clone()))
                .or_else(|| stream.source_name.clone()),
        ));
    put(&mut values, "stream.network",
        TemplateValue::opt_text(
            parsed
                .and_then(|p| p.network.clone())
                .or_else(|| raw.and_then(|r| r.network.clone())),
        ));
    put(&mut values, "stream.releaseGroup",
        if facts.release_group.trim().is_empty() {
            TemplateValue::Null
        } else {
            TemplateValue::text(facts.release_group.clone())
        });
    put(&mut values, "stream.duration", TemplateValue::opt_int(parsed.and_then(|p| p.duration)));
    put(&mut values, "stream.edition", TemplateValue::opt_text(edition));
    put(&mut values, "stream.filename",
        TemplateValue::opt_text(
            raw.and_then(|r| r.filename.clone())
                .or_else(|| resolve.and_then(|r| r.filename.clone()))
                .or_else(|| stream.behavior_hints.filename.clone())
                .or_else(|| {
                    stream
                        .debrid_cache_status
                        .as_ref()
                        .and_then(|s| s.cached_name.clone())
                }),
        ));
    put(&mut values, "stream.regexMatched", TemplateValue::string_list(matched_badge_names.clone()));
    put(&mut values, "stream.rseMatched", TemplateValue::string_list(matched_badge_names));
    put(&mut values, "stream.type", TemplateValue::text(stream_type_value(stream, resolve)));
    put(&mut values, "service.cached",
        match service_cached(stream, resolve) {
            Some(b) => TemplateValue::Bool(b),
            None => TemplateValue::Null,
        });
    put(&mut values, "service.shortName", TemplateValue::text(DebridProviders::short_name(sid)));
    put(&mut values, "service.name", TemplateValue::text(DebridProviders::display_name(sid)));
    put(&mut values, "addon.name", TemplateValue::text(stream.addon_name.clone()));
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{LEGACY_STREAM_NAME_TEMPLATE, PREVIOUS_STREAM_NAME_TEMPLATE};

    fn values(type_: Option<&str>, service: Option<&str>, resolution: Option<&str>) -> TemplateValues {
        let mut v = TemplateValues::new();
        v.insert("stream.resolution".into(), TemplateValue::opt_text(resolution.map(str::to_string)));
        v.insert("stream.type".into(), TemplateValue::opt_text(type_.map(str::to_string)));
        v.insert("service.shortName".into(), TemplateValue::opt_text(service.map(str::to_string)));
        v
    }

    #[test]
    fn default_name_matches_previous_for_other_results() {
        // Mirrors DebridStreamFormatterDefaultsTest (executed Kotlin).
        let formatter = DebridStreamFormatter::new();
        let defaults = DebridSettings::default();
        let mut previous = DebridSettings::default();
        previous.stream_name_template = PREVIOUS_STREAM_NAME_TEMPLATE.to_string();
        let cases: Vec<TemplateValues> = vec![
            values(Some("debrid"), Some("TB"), Some("1080p")),
            values(Some("debrid"), None, Some("1080p")),
            values(Some("p2p"), None, None),
            values(Some(""), Some("PM"), Some("1080p")),
            values(None, Some("AD"), Some("1080p")),
        ];
        for v in &cases {
            assert_eq!(
                formatter.render(&previous, v),
                formatter.render(&defaults, v),
                "{v:?}"
            );
        }
        assert_eq!(
            formatter.render(&defaults, &values(Some("debrid"), Some("TB"), Some("1080p"))).0,
            "1080p TB Instant"
        );
    }

    #[test]
    fn default_name_built_in_sources_without_cache_word() {
        let formatter = DebridStreamFormatter::new();
        let defaults = DebridSettings::default();
        assert_eq!(
            formatter.render(&defaults, &values(Some("usenet"), Some("Usenet"), Some("1080p"))).0,
            "1080p Usenet"
        );
        assert_eq!(
            formatter.render(&defaults, &values(Some("server"), Some("Plex"), Some("1080p"))).0,
            "1080p Plex"
        );
        assert_eq!(
            formatter.render(&defaults, &values(Some("usenet"), Some("Usenet"), None)).0,
            "Usenet"
        );
    }

    #[test]
    fn legacy_name_template_renders() {
        let formatter = DebridStreamFormatter::new();
        let mut settings = DebridSettings::default();
        settings.stream_name_template = LEGACY_STREAM_NAME_TEMPLATE.to_string();
        let mut v = TemplateValues::new();
        v.insert("stream.resolution".into(), TemplateValue::text("2160p"));
        v.insert("service.shortName".into(), TemplateValue::text("TB"));
        v.insert("service.cached".into(), TemplateValue::Bool(true));
        assert_eq!(formatter.render(&settings, &v).0, "4K TB Ready");
    }

    #[test]
    fn unmanaged_stream_passes_through() {
        let stream = StreamItem {
            name: Some("Plain".into()),
            url: Some("https://example.com/v.mkv".into()),
            addon_name: "Addon".into(),
            addon_id: "addon:test".into(),
            ..Default::default()
        };
        let settings = DebridSettings::default();
        let formatted = DebridStreamFormatter::new().format(&stream, &settings);
        assert_eq!(formatted, stream);
    }

    #[test]
    fn detailed_templates_smoke() {
        let formatter = DebridStreamFormatter::new();
        let mut settings = DebridSettings::default();
        settings.stream_name_template = DEBRID_DETAILED_NAME_TEMPLATE.to_string();
        settings.stream_description_template = DEBRID_DETAILED_DESCRIPTION_TEMPLATE.to_string();
        let mut v = TemplateValues::new();
        v.insert("stream.resolution".into(), TemplateValue::text("2160p"));
        v.insert("stream.quality".into(), TemplateValue::text("BluRay REMUX"));
        v.insert("stream.title".into(), TemplateValue::text("Dune"));
        let (name, description) = formatter.render(&settings, &v);
        assert_eq!(name, "▶ 4K BluRay REMUX");
        assert!(description.contains("🎬 Dune"), "{description}");
    }
}
