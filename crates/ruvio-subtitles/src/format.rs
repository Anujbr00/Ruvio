//! SRT / WebVTT / ASS / TTML parsing and conversion.
//!
//! Parsers are faithful ports of `PlayerSubtitleCueParser.kt` (detection,
//! block/cursor parsing, timestamp forms, cue-text normalization).
//! The `cues_to_*` serializers have no Kotlin counterpart (the app hands
//! cues to mpv/ExoPlayer natively); they exist for autosync re-rendering.

use anyhow::Result;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleCue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    /// ASS style name (`Style` field of Dialogue), when present.
    pub style: Option<String>,
}

fn timestamp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Kotlin: (?:(\d+):)?(\d{1,2}):(\d{2})([.,](\d+))? with matchEntire.
    RE.get_or_init(|| Regex::new(r"^(?:([0-9]+):)?([0-9]{1,2}):([0-9]{2})(?:[.,]([0-9]+))?$").unwrap())
}

fn srt_block_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Kotlin: \n\s*\n (Java \s = [ \t\n\x0B\f\r]).
    RE.get_or_init(|| Regex::new(r"\n[ \t\n\x0B\f\r]*\n").unwrap())
}

fn cue_ts_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<(?:[0-9]+:)?[0-9]{1,2}:[0-9]{2}(?:[.,][0-9]+)?>").unwrap())
}

fn cue_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"</?[a-zA-Z0-9._-]+(?: [^>]*)?>").unwrap())
}

fn cue_ws_run_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[ \t]+").unwrap())
}

/// Kotlin `cleanText`: strip BOMs, normalize CRLF/CR to LF.
fn clean_text(raw: &str) -> String {
    raw.replace('\u{FEFF}', "")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

/// Kotlin `parseTimestampMs`. Overflow of a numeric group yields 0 for
/// that group (toLongOrNull); total arithmetic wraps like JVM Long.
pub fn parse_timestamp(ts: &str) -> Option<i64> {
    let caps = timestamp_re().captures(ts.trim())?;
    let group = |i: usize| -> i64 {
        caps.get(i)
            .and_then(|m| m.as_str().parse::<i64>().ok())
            .unwrap_or(0)
    };
    let hours = group(1);
    let minutes = group(2);
    let seconds = group(3);
    let millis_raw = caps.get(4).map(|m| m.as_str()).unwrap_or("");
    let millis: i64 = match millis_raw.len() {
        0 => 0,
        1 => format!("{millis_raw}00").parse().unwrap_or(0),
        2 => format!("{millis_raw}0").parse().unwrap_or(0),
        _ => millis_raw[..3].parse().unwrap_or(0),
    };
    Some(
        hours
            .wrapping_mul(3600)
            .wrapping_add(minutes.wrapping_mul(60))
            .wrapping_add(seconds)
            .wrapping_mul(1000)
            .wrapping_add(millis),
    )
}

pub fn format_timestamp_srt(ms: i64) -> String {
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
}

pub fn format_timestamp_vtt(ms: i64) -> String {
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
}

pub fn format_timestamp_ass(ms: i64) -> String {
    let centis = (ms % 1000) / 10;
    format!("{}:{:02}:{:02}.{:02}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, centis)
}

/// Kotlin `normalizeCueText`.
fn normalize_cue_text(text: &str) -> String {
    let no_ts_tags = cue_ts_tag_re().replace_all(text, "");
    let no_tags = cue_tag_re().replace_all(&no_ts_tags, "");
    let decoded = no_tags
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"");
    decoded
        .lines()
        .map(|line| cue_ws_run_re().replace_all(line.trim(), " ").to_string())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Kotlin `parseStartEndTimeMs`: exactly one `-->`, each side trimmed and
/// cut at the first space before timestamp parsing.
fn parse_start_end(timing_line: &str) -> Option<(i64, i64)> {
    let parts: Vec<&str> = timing_line.split("-->").collect();
    if parts.len() != 2 {
        return None;
    }
    let start_token = parts[0].trim().split(' ').next().unwrap_or("");
    let end_token = parts[1].trim().split(' ').next().unwrap_or("");
    Some((parse_timestamp(start_token)?, parse_timestamp(end_token)?))
}

pub fn parse_srt(content: &str) -> Vec<SubtitleCue> {
    let text = clean_text(content);
    let mut cues = Vec::new();
    for block in srt_block_split_re().split(&text) {
        let lines: Vec<&str> = block
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let mut index = 0;
        if lines[index].chars().all(|c| c.is_numeric()) && lines.len() > index + 1 {
            index += 1;
        }
        let Some(timing) = lines.get(index) else { continue };
        if !timing.contains("-->") {
            continue;
        }
        let Some((start_ms, end_ms)) = parse_start_end(timing) else { continue };
        if end_ms.wrapping_sub(start_ms) <= 0 {
            continue;
        }
        let cue_text = normalize_cue_text(&lines[index + 1..].join("\n"));
        if cue_text.trim().is_empty() {
            continue;
        }
        cues.push(SubtitleCue { start_ms, end_ms, text: cue_text, style: None });
    }
    cues
}

fn is_webvtt_metadata_block_header(line: &str) -> bool {
    line == "STYLE" || line == "REGION" || line == "NOTE" || line.starts_with("NOTE ") || line.starts_with("NOTE\t")
}

fn skip_webvtt_block(lines: &[&str], mut cursor: usize) -> usize {
    while cursor < lines.len() && !lines[cursor].trim().is_empty() {
        cursor += 1;
    }
    if cursor < lines.len() {
        cursor + 1
    } else {
        cursor
    }
}

pub fn parse_vtt(content: &str) -> Vec<SubtitleCue> {
    let text = clean_text(content);
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end()).collect();
    let mut cues = Vec::new();
    let mut cursor = 0;
    while cursor < lines.len() {
        let line = lines[cursor].trim();
        if line.is_empty() {
            cursor += 1;
            continue;
        }
        if line.starts_with("WEBVTT") {
            cursor += 1;
            continue;
        }
        if is_webvtt_metadata_block_header(line) {
            let next_line = lines.get(cursor + 1).map(|l| l.trim()).unwrap_or("");
            if next_line.is_empty() || !next_line.contains("-->") {
                cursor = skip_webvtt_block(&lines, cursor + 1);
                continue;
            }
        }

        let mut timing_line = line;
        let mut text_start = cursor + 1;
        if !timing_line.contains("-->") {
            timing_line = lines.get(cursor + 1).map(|l| l.trim()).unwrap_or("");
            text_start = cursor + 2;
        }
        if !timing_line.contains("-->") {
            cursor += 1;
            continue;
        }
        let Some((start_ms, end_ms)) = parse_start_end(timing_line) else {
            cursor += 1;
            continue;
        };
        if end_ms.wrapping_sub(start_ms) <= 0 {
            cursor += 1;
            continue;
        }

        let mut text_parts: Vec<&str> = Vec::new();
        let mut i = text_start;
        while i < lines.len() && !lines[i].trim().is_empty() {
            text_parts.push(lines[i].trim());
            i += 1;
        }
        let cue_text = normalize_cue_text(&text_parts.join("\n"));
        if !cue_text.trim().is_empty() {
            cues.push(SubtitleCue { start_ms, end_ms, text: cue_text, style: None });
        }
        cursor = i + 1;
    }
    cues
}

const DEFAULT_ASS_FORMAT_FIELDS: &[&str] = &[
    "Layer", "Start", "End", "Style", "Name", "MarginL", "MarginR", "MarginV", "Effect", "Text",
];

fn ass_field_index(fields: &[String], name: &str) -> Option<usize> {
    fields.iter().position(|f| f.eq_ignore_ascii_case(name))
}

fn parse_ass_dialogue(payload: &str, format_fields: Option<&[String]>) -> Option<SubtitleCue> {
    let fields: &[String] = format_fields.unwrap_or(&[]);
    let limit = if fields.is_empty() {
        DEFAULT_ASS_FORMAT_FIELDS.len()
    } else {
        fields.len()
    };
    let parts: Vec<&str> = payload.splitn(limit, ',').map(|p| p.trim()).collect();
    let start_index = ass_field_index(fields, "Start").unwrap_or(1);
    let end_index = ass_field_index(fields, "End").unwrap_or(2);
    let text_index = ass_field_index(fields, "Text").unwrap_or(9);

    if parts.len() <= start_index || parts.len() <= text_index {
        return None;
    }
    let start_ms = parse_timestamp(parts[start_index])?;
    let end_ms = parts
        .get(end_index)
        .and_then(|p| parse_timestamp(p))
        .unwrap_or_else(|| start_ms.wrapping_add(3000));
    if end_ms.wrapping_sub(start_ms) <= 0 {
        return None;
    }
    let body = {
        static RE: OnceLock<Regex> = OnceLock::new();
        let re = RE.get_or_init(|| Regex::new(r"\{[^}]*\}").unwrap());
        let stripped = re.replace_all(parts[text_index], "");
        normalize_cue_text(
            &stripped
                .replace("\\N", "\n")
                .replace("\\n", "\n")
                .replace("\\h", " "),
        )
    };
    if body.trim().is_empty() {
        return None;
    }
    let style = match ass_field_index(fields, "Style") {
        Some(i) => parts.get(i).map(|s| s.to_string()),
        None if format_fields.is_none() => parts.get(3).map(|s| s.to_string()),
        None => None,
    };
    Some(SubtitleCue { start_ms, end_ms, text: body, style })
}

pub fn parse_ass(content: &str) -> Vec<SubtitleCue> {
    let text = clean_text(content);
    let mut in_events = false;
    let mut format_fields: Option<Vec<String>> = None;
    let mut cues = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.eq_ignore_ascii_case("[Events]") {
            in_events = true;
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_events = false;
            continue;
        }
        if in_events && line.to_lowercase().starts_with("format:") {
            // Kotlin startsWith("Format:", ignoreCase); payload after first ':'.
            let payload = line.split_once(':').map(|(_, rest)| rest).unwrap_or("");
            format_fields = Some(payload.split(',').map(|f| f.trim().to_string()).collect());
            continue;
        }
        if in_events && line.to_lowercase().starts_with("dialogue:") {
            let payload = line.split_once(':').map(|(_, rest)| rest).unwrap_or("");
            if let Some(cue) = parse_ass_dialogue(payload, format_fields.as_deref()) {
                cues.push(cue);
            }
        }
    }
    cues.sort_by_key(|c| c.start_ms);
    cues
}

fn ttml_attribute_value(attrs: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?i)\b{name}\s*=\s*["']([^"']+)["']"#)).ok()?;
    let value = re.captures(attrs)?.get(1)?.as_str();
    if value.trim().is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn parse_clock_time_with_frames(raw: &str) -> Option<i64> {
    let parts: Vec<&str> = raw.split(':').collect();
    if parts.len() != 4 {
        return None;
    }
    let hours: i64 = parts[0].parse().ok()?;
    let minutes: i64 = parts[1].parse().ok()?;
    let seconds: i64 = parts[2].parse().ok()?;
    let frames_str = parts[3].split('.').next().unwrap_or("");
    let frames: i64 = frames_str.parse().ok()?;
    Some(
        hours
            .wrapping_mul(3_600_000)
            .wrapping_add(minutes.wrapping_mul(60_000))
            .wrapping_add(seconds.wrapping_mul(1_000))
            .wrapping_add(frames.wrapping_mul(1_000) / 30)
            .max(0),
    )
}

fn parse_ttml_timestamp(raw: &str) -> Option<i64> {
    let cleaned = raw.trim().split(' ').next().unwrap_or("");
    if cleaned.is_empty() {
        return None;
    }
    if let Some(ms) = parse_clock_time_with_frames(cleaned) {
        return Some(ms);
    }
    if let Some(ms) = parse_timestamp(cleaned) {
        return Some(ms);
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^([0-9]+(?:\.[0-9]+)?)(ms|h|m|s)$").unwrap());
    let caps = re.captures(cleaned)?;
    let value: f64 = caps.get(1)?.as_str().parse().ok()?;
    let multiplier = match caps.get(2)?.as_str().to_lowercase().as_str() {
        "h" => 3_600_000.0,
        "m" => 60_000.0,
        "s" => 1_000.0,
        "ms" => 1.0,
        _ => return None,
    };
    Some(((value * multiplier) as i64).max(0))
}

fn ttml_p_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<p\b([^>]*)>(.*?)</p>").unwrap())
}

fn ttml_br_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<br\s*/?>").unwrap())
}

pub fn parse_ttml(content: &str) -> Vec<SubtitleCue> {
    let text = clean_text(content);
    let mut cues = Vec::new();
    for caps in ttml_p_re().captures_iter(&text) {
        let attrs = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let start_raw = match ttml_attribute_value(attrs, "begin")
            .or_else(|| ttml_attribute_value(attrs, "start"))
        {
            Some(v) => v,
            None => continue,
        };
        let end_raw = ttml_attribute_value(attrs, "end");
        let Some(start_ms) = parse_ttml_timestamp(&start_raw) else { continue };
        let end_ms = end_raw
            .as_deref()
            .and_then(parse_ttml_timestamp)
            .unwrap_or_else(|| start_ms.wrapping_add(3000));
        if end_ms.wrapping_sub(start_ms) <= 0 {
            continue;
        }
        let body_html = ttml_br_re().replace_all(caps.get(2).map(|m| m.as_str()).unwrap_or(""), "\n");
        let body = normalize_cue_text(&body_html);
        if body.trim().is_empty() {
            continue;
        }
        cues.push(SubtitleCue { start_ms, end_ms, text: body, style: None });
    }
    cues.sort_by_key(|c| c.start_ms);
    cues
}

pub fn cues_to_srt(cues: &[SubtitleCue]) -> String {
    let mut out = String::new();
    for (i, cue) in cues.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            i + 1,
            format_timestamp_srt(cue.start_ms),
            format_timestamp_srt(cue.end_ms),
            cue.text
        ));
    }
    out
}

pub fn cues_to_vtt(cues: &[SubtitleCue]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for cue in cues {
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_timestamp_vtt(cue.start_ms),
            format_timestamp_vtt(cue.end_ms),
            cue.text
        ));
    }
    out
}

pub fn cues_to_ass(cues: &[SubtitleCue], title: &str) -> String {
    let mut styles: BTreeMap<String, ()> = BTreeMap::new();
    for cue in cues {
        if let Some(style) = &cue.style {
            styles.insert(style.clone(), ());
        }
    }
    let mut out = format!(
        "[Script Info]\nTitle: {title}\nScriptType: v4.00+\nPlayResX: 384\nPlayResY: 288\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n"
    );
    if styles.is_empty() {
        out.push_str("Style: Default,Arial,16,&H00FFFFFF,&H0000FFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1\n");
    }
    for style in styles.keys() {
        out.push_str(&format!(
            "Style: {style},Arial,16,&H00FFFFFF,&H0000FFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1\n"
        ));
    }
    out.push_str("\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    for cue in cues {
        let text = cue.text.replace('\n', "\\N");
        out.push_str(&format!(
            "Dialogue: 0,{},{},{},,0,0,0,,{}\n",
            format_timestamp_ass(cue.start_ms),
            format_timestamp_ass(cue.end_ms),
            cue.style.as_deref().unwrap_or("Default"),
            text
        ));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleFormat {
    Srt,
    Vtt,
    Ass,
    Ssa,
    Ttml,
    Unknown,
}

fn ttml_sample_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<tt[\s>]").unwrap())
}

/// Kotlin `detectSubtitleFormat` (text must already be cleaned).
fn detect_format_inner(source_url: Option<&str>, text: &str) -> SubtitleFormat {
    let source_path = source_url
        .map(|u| u.split('?').next().unwrap_or(""))
        .map(|u| u.split('#').next().unwrap_or(""))
        .map(|u| u.to_lowercase())
        .unwrap_or_default();
    let sample: String = text.chars().take(4096).collect::<String>().to_lowercase();

    if source_path.ends_with(".vtt")
        || source_path.ends_with(".webvtt")
        || text.trim_start().starts_with("WEBVTT")
    {
        return SubtitleFormat::Vtt;
    }
    if source_path.ends_with(".ass")
        || source_path.ends_with(".ssa")
        || (sample.contains("[events]") && sample.contains("dialogue:"))
    {
        return SubtitleFormat::Ass;
    }
    let head512: String = text.chars().take(512).collect();
    if source_path.ends_with(".ttml")
        || source_path.ends_with(".dfxp")
        || source_path.ends_with(".xml")
        || ttml_sample_re().is_match(&head512)
    {
        return SubtitleFormat::Ttml;
    }
    SubtitleFormat::Srt
}

pub fn detect_format(content: &str, file_name: Option<&str>) -> SubtitleFormat {
    let cleaned = clean_text(content);
    detect_format_inner(file_name, &cleaned)
}

pub fn parse_any(content: &str, file_name: Option<&str>) -> Result<Vec<SubtitleCue>> {
    let cleaned = clean_text(content);
    Ok(match detect_format_inner(file_name, &cleaned) {
        SubtitleFormat::Vtt => parse_vtt(&cleaned),
        SubtitleFormat::Ass | SubtitleFormat::Ssa => parse_ass(&cleaned),
        SubtitleFormat::Ttml => parse_ttml(&cleaned),
        SubtitleFormat::Srt => parse_srt(&cleaned),
        SubtitleFormat::Unknown => Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SRT: &str = "1\n00:00:01,000 --> 00:00:04,000\nHello <i>world</i>\n\n2\n00:00:05,500 --> 00:00:07,000\nSecond line\n";

    #[test]
    fn parses_srt() {
        let cues = parse_srt(SAMPLE_SRT);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start_ms, 1000);
        assert_eq!(cues[0].text, "Hello world");
    }

    #[test]
    fn round_trips() {
        let cues = parse_srt(SAMPLE_SRT);
        let vtt = cues_to_vtt(&cues);
        assert!(vtt.starts_with("WEBVTT"));
        let back = parse_vtt(&vtt);
        assert_eq!(back.len(), 2);
        assert_eq!(back[1].start_ms, 5500);
    }

    #[test]
    fn parses_ass_dialogue() {
        let ass = "[Script Info]\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:04.00,Default,,0,0,0,,Hello, world\\Nsecond\n";
        let cues = parse_ass(ass);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].start_ms, 1000);
        assert!(cues[0].text.contains("Hello, world"));
        assert!(cues[0].text.contains("second"));
    }

    #[test]
    fn detects_formats() {
        assert_eq!(detect_format("WEBVTT\n\n00:00.000 --> 00:01.000\nx", None), SubtitleFormat::Vtt);
        assert_eq!(detect_format("1\n00:00:01,000 --> 00:00:02,000\nx", None), SubtitleFormat::Srt);
    }

    #[test]
    fn timestamp_kotlin_forms() {
        assert_eq!(parse_timestamp("01:02"), Some(62_000));
        assert_eq!(parse_timestamp("00:01:02.5"), Some(62_500));
        assert_eq!(parse_timestamp("00:01:02.45"), Some(62_450));
        assert_eq!(parse_timestamp("1:02:03,456"), Some(3_723_456));
        assert_eq!(parse_timestamp("00:01:02,4567"), Some(62_456));
        assert_eq!(parse_timestamp("00:01:2"), None);
        assert_eq!(parse_timestamp("62"), None);
        assert_eq!(parse_timestamp("ab:01:02"), None);
    }

    #[test]
    fn srt_whitespace_blocks_align_and_duration_gate() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000 align:start\nFirst\n   \n2\n00:00:05,000 --> 00:00:05,000\nZero duration\n\n3\n00:00:06,000 --> 00:00:08,000\nThird\n";
        let cues = parse_srt(srt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "First");
        assert_eq!(cues[0].end_ms, 4000);
        assert_eq!(cues[1].text, "Third");
    }

    #[test]
    fn vtt_metadata_blocks_and_cue_ids() {
        let vtt = "WEBVTT\n\nNOTE this is a comment\nspanning two lines\n\nSTYLE\n::cue { color: lime }\n\ncue-1\n00:00:01.000 --> 00:00:04.000 align:center\nHello\n\n00:00:05.000 --> 00:00:06.000\nWorld\n";
        let cues = parse_vtt(vtt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello");
        assert_eq!(cues[0].end_ms, 4000);
        assert_eq!(cues[1].start_ms, 5000);
        assert_eq!(cues[1].text, "World");
    }

    #[test]
    fn ass_custom_format_overrides_and_default_end() {
        let ass = "[Events]\nFormat: Start, End, Text\nDialogue: 0:00:01.00,0:00:04.00,{\\an8}Top\\hLine, with comma\nDialogue: 0:00:10.00,bad,Second\n";
        let cues = parse_ass(ass);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Top Line, with comma");
        // Unparseable End falls back to start + 3000 (Kotlin elvis).
        assert_eq!(cues[1].end_ms, 13_000);
    }

    #[test]
    fn ttml_parsing() {
        let ttml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<tt xmlns=\"http://www.w3.org/ns/ttml\"><body><div>\n<p begin=\"00:00:01.000\" end=\"00:00:04.000\">Hello<br/>World</p>\n<p begin=\"00:00:05:15\" end=\"00:00:09:00\">Frames</p>\n<p begin=\"1.5s\" end=\"3s\">Offset</p>\n</div></body></tt>\n";
        let cues = parse_ttml(ttml);
        assert_eq!(cues.len(), 3);
        assert_eq!((cues[0].start_ms, cues[0].end_ms, cues[0].text.as_str()), (1000, 4000, "Hello\nWorld"));
        // Sorted by start: offset cue (1500) before frames cue (5500).
        assert_eq!((cues[1].start_ms, cues[1].end_ms, cues[1].text.as_str()), (1500, 3000, "Offset"));
        assert_eq!((cues[2].start_ms, cues[2].text.as_str()), (5500, "Frames"));
        assert_eq!(cues[2].end_ms, 9000);
        assert_eq!(detect_format(ttml, None), SubtitleFormat::Ttml);
    }

    #[test]
    fn cue_text_entities_and_tags() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000\n&amp;lt; &nbsp;<b>bold</b> a < b <00:00:01.000>karaoke\n";
        let cues = parse_srt(srt);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "< bold a < b karaoke");
    }

    #[test]
    fn detect_kotlin_rules() {
        assert_eq!(detect_format("anything", Some("x.webvtt")), SubtitleFormat::Vtt);
        assert_eq!(detect_format("anything", Some("subs.XML")), SubtitleFormat::Ttml);
        assert_eq!(detect_format("anything", Some("subs.dfxp")), SubtitleFormat::Ttml);
        assert_eq!(
            detect_format("[Script Info]\n[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hi\n", None),
            SubtitleFormat::Ass
        );
        assert_eq!(detect_format("plain text", None), SubtitleFormat::Srt);
        assert_eq!(detect_format("x", Some("a.srt?dl=1")), SubtitleFormat::Srt);
    }
}
