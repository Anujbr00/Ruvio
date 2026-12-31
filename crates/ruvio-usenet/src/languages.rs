//! Release language tags (NewznabLanguages.kt port).
//! The Kotlin `known` set is `AvailableLanguageOptions` codes; here we reuse
//! `ruvio-subtitles` normalization plus the wider subtitle language list the
//! player options already use, so codes like `zho`/`kor` resolve.

use std::collections::BTreeSet;

use super::protocol::UsenetRelease;

fn code_map() -> &'static std::collections::BTreeMap<&'static str, &'static str> {
    static MAP: std::sync::OnceLock<std::collections::BTreeMap<&'static str, &'static str>> = std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        [
            ("multi", "multi"),
            ("multi audio", "multi"),
            ("multi subs", "multi"),
            ("dual", "dual"),
            ("dual audio", "dual"),
            ("dubbed", "dubbed"),
            ("original", "original"),
            ("zh-hans", "zh-cn"),
            ("zh-hant", "zh-tw"),
        ]
        .into_iter()
        .collect()
    })
}

/// Normalize a reported language label to a track code; `None` if unknown.
pub fn code(label: &str) -> Option<String> {
    let text = label.trim().to_ascii_lowercase().replace('_', "-");
    if let Some(mapped) = code_map().get(text.as_str()) {
        return Some(mapped.to_string());
    }
    if let Some(normalized) = ruvio_subtitles::normalize_language_code(&text) {
        if is_known(&normalized) {
            return Some(normalized);
        }
        let prefix = normalized.split('-').next().unwrap_or(&normalized);
        if !prefix.eq(&normalized) && is_known(prefix) {
            return Some(normalized);
        }
    }
    None
}

fn is_known(code: &str) -> bool {
    // Kotlin NewznabLanguages: the known set is the AvailableLanguageOptions
    // codes (normalized); the release-tag extras below are also accepted.
    ruvio_subtitles::is_available_language_code(code)
        || ["multi", "dual", "dubbed", "original", "zh-cn", "zh-tw"].contains(&code)
}

/// Split reported labels on `, ; / |` and normalize each.
pub fn parse(values: Vec<String>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for value in values {
        for part in value.split(|c| matches!(c, ',' | ';' | '/' | '|')) {
            if let Some(c) = code(part) {
                out.insert(c);
            }
        }
    }
    out
}

fn release_tags_title(title: &str) -> String {
    // Tag section after `yearOrEpisode`, else whole title.
    let is_marker_at = |lower: &str, idx: usize, len: usize| -> bool {
        let before_ok = idx == 0 || !lower[..idx].chars().last().map(|c| c.is_alphanumeric()).unwrap_or(false);
        let after_ok = idx + len >= lower.len() || !lower[idx + len..].chars().next().map(|c| c.is_alphanumeric()).unwrap_or(false);
        before_ok && after_ok
    };
    let lower = title.to_ascii_lowercase();
    let mut cut: Option<usize> = None;
    let chars: Vec<(usize, char)> = lower.char_indices().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let (byte_idx, _) = chars[i];
        let rest = &lower[byte_idx..];
        // (?:19|20)\d{2}
        if rest.len() >= 4 && (rest.starts_with("19") || rest.starts_with("20")) && rest[2..4].chars().all(|c| c.is_ascii_digit()) {
            if is_marker_at(&lower, byte_idx, 4) {
                cut = Some(byte_idx);
                break;
            }
        }
        // s\d{1,2}(?:e\d{1,3})?
        if let Some(after_s) = rest.strip_prefix('s') {
            let digits: String = after_s.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && digits.len() <= 2 {
                let mut tail = &after_s[digits.len()..];
                let mut len = 1 + digits.len();
                if let Some(after_e) = tail.strip_prefix('e') {
                    let edigits: String = after_e.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if !edigits.is_empty() && edigits.len() <= 3 {
                        len += 1 + edigits.len();
                        tail = &after_e[edigits.len()..];
                        let _ = tail;
                    }
                }
                if is_marker_at(&lower, byte_idx, len) {
                    cut = Some(byte_idx);
                    break;
                }
            }
        }
        i += 1;
    }
    match cut {
        Some(c) => title[c..].to_string(),
        None => title.to_string(),
    }
}

/// Whether the tag span `prefix`-to-`resolution`-end covers this word index.
pub(crate) fn release_tags(release: &UsenetRelease, subtitle_tags: bool) -> BTreeSet<String> {
    let mut reported: BTreeSet<String> = if subtitle_tags {
        release.subtitle_languages.clone()
    } else {
        release.audio_languages.clone()
    };
    // Reported "multi/dual/dubbed/original" labels are not language codes.
    let non_language = ["multi", "dual", "dubbed", "original"];
    if subtitle_tags {
        reported.retain(|c| !non_language.contains(&c.as_str()));
    } else {
        reported.retain(|c| !["multi", "dual", "dubbed", "original"].contains(&c.as_str()));
    }
    let title = release_tags_title(&release.title);

    let multi_subs_re = regex::Regex::new(r"(?i)multi[ ._-]*sub(?:title)?s?").unwrap();
    let mut audio_claims: BTreeSet<String> = BTreeSet::new();
    let mut scan_title = title.clone();
    if subtitle_tags {
        if multi_subs_re.is_match(&title) {
            reported.insert("multi".to_string());
        }
    } else {
        // Audio branch: audio tags found in the title are claims, not codes.
        let claims: [(&str, &str); 3] = [
            (r"(?i)dual(?:[ ._-]*(?:audio|aac2?|ac3))?", "dual"),
            (r"(?i)multi(?:[ ._-]*audio)?", "multi"),
            (r"(?i)dub(?:s|bed|bing)?", "dubbed"),
        ];
        if let Some(m) = multi_subs_re.find(&scan_title) {
            let (span_start, span_end) = (m.start(), m.end());
            // Remove the multi-subs span so its "multi" is not an audio claim.
            scan_title = format!("{}{}", &scan_title[..span_start], " ".repeat(span_end - span_start).as_str());
            let _ = &scan_title[span_end..];
            let cleaned = format!("{}{}", &title[..span_start], &title[span_end..]);
            scan_title = cleaned;
        }
        for (pat, tag) in claims {
            if regex::Regex::new(pat).unwrap().is_match(&scan_title) {
                audio_claims.insert(tag.to_string());
            }
        }
        // Reported tags win over title claims for audio too.
        if reported.is_empty() {
            // fall through to the word scan below with the audio-tag filter
        }
    }

    if !reported.is_empty() {
        return reported;
    }

    // Word scan over the tag section.
    let resolution_re = regex::Regex::new(r"(?i)(2160|1440|1080|720|576|480|360|240|144)p?").unwrap();
    let resolution_end = resolution_re
        .find(&title)
        .and_then(|m| {
            let before_ok = m.start() == 0 || !title[..m.start()].chars().last().map(|c| c.is_ascii_digit()).unwrap_or(false);
            let after_ok = m.end() >= title.len() || !title[m.end()..].chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
            (before_ok && after_ok).then_some(m.end())
        })
        .or_else(|| {
            let lower = title.to_ascii_lowercase();
            lower.find("4k").map(|i| i + 2)
        });
    let start_at = if regex::Regex::new(r"(?i)((?:19|20)[0-9]{2}|s[0-9]{1,2}(?:e[0-9]{1,3})?)").unwrap().is_match(&title) {
        0
    } else {
        resolution_end.unwrap_or(title.len())
    };
    let itunes_re = regex::Regex::new(r"(?i)itunes").unwrap();
    let scan = itunes_re.replace_all(&title, " ");
    let mut out: BTreeSet<String> = BTreeSet::new();
    for m in regex::Regex::new(r"[\p{L}]+").unwrap().find_iter(&scan) {
        let token = m.as_str();
        if m.start() < start_at && token.len() < 3 {
            continue;
        }
        if m.start() < start_at && resolution_end.is_some() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if audio_claims.contains(&lower) || lower == "original" {
            continue;
        }
        if let Some(c) = code(token) {
            if !matches!(c.as_str(), "multi" | "dual" | "dubbed" | "original") {
                out.insert(c);
            }
        }
    }
    if out.is_empty() {
        out.insert("unknown".to_string());
    }
    out
}

pub fn release_title_tags(release: &UsenetRelease, subtitle_tags: bool) -> BTreeSet<String> {
    release_tags(release, subtitle_tags)
}

/// Whether an actual track language matches a filter selection.
pub fn language_matches(actual: &str, selected: &str, original_language: Option<&str>) -> bool {
    let resolve = |value: &str| -> String {
        if value == "original" {
            original_language.map(|o| o.to_string()).unwrap_or_else(|| "original".to_string())
        } else {
            value.to_string()
        }
    };
    let a = resolve(actual);
    let s = resolve(selected);
    if a == s {
        return true;
    }
    // Region-insensitive: codes match on their base language.
    a.split('-').next().unwrap_or(&a) == s.split('-').next().unwrap_or(&s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::UsenetRelease;

    #[test]
    fn code_normalization() {
        assert_eq!(code("English").as_deref(), Some("en"));
        assert_eq!(code("multi audio").as_deref(), Some("multi"));
        assert_eq!(code("zh-Hans").as_deref(), Some("zh-cn"));
        assert_eq!(code("").as_deref(), None);
    }

    #[test]
    fn title_scan_finds_languages() {
        let rel = UsenetRelease { title: "Film.2024.German.1080p.WEB-DL".into(), ..Default::default() };
        let tags = release_tags(&rel, false);
        assert!(tags.contains("de"), "{tags:?}");
    }
}
