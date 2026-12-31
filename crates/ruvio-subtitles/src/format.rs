//! SRT / WebVTT / ASS parsing and conversion.
//!
//! Nuvio hands external subtitles to mpv/ExoPlayer natively, but the Rust
//! port needs format knowledge for: SDH stripping, autosync (ruvio-audiosync),
//! and serving normalized cues to players without native ASS support.

use anyhow::Result;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleCue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    /// ASS style name (`Style` field of Dialogue), when present.
    pub style: Option<String>,
}

pub fn parse_timestamp(ts: &str) -> Option<i64> {
    // "00:01:23,456" (SRT) or "00:01:23.456" (VTT) or "0:01:23.45" (ASS, centis)
    let ts = ts.trim();
    let (main, frac) = ts.split_once([',', '.'])?;
    let parts: Vec<i64> = main.split(':').filter_map(|p| p.parse().ok()).collect();
    let frac_ms: i64 = match frac.len() {
        2 => frac.parse::<i64>().ok()? * 10, // centiseconds
        3 => frac.parse().ok()?,
        _ => {
            let mut f = frac.to_string();
            while f.len() < 3 {
                f.push('0');
            }
            f[..3].parse().ok()?
        }
    };
    Some(match parts.len() {
        3 => ((parts[0] * 3600) + (parts[1] * 60) + parts[2]) * 1000 + frac_ms,
        2 => ((parts[0] * 60) + parts[1]) * 1000 + frac_ms,
        1 => parts[0] * 1000 + frac_ms,
        _ => return None,
    })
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

fn clean_html_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

pub fn parse_srt(content: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    for block in content.replace("\r\n", "\n").split("\n\n") {
        let lines: Vec<&str> = block.lines().filter(|l| !l.trim().is_empty()).collect();
        let Some(time_line) = lines.iter().find(|l| l.contains("-->")) else { continue };
        let Some((start, end)) = time_line.split_once("-->") else { continue };
        let (Some(start_ms), Some(end_ms)) = (parse_timestamp(start), parse_timestamp(end)) else { continue };
        let idx = lines.iter().position(|l| *l == *time_line).unwrap_or(0);
        let text = lines[idx + 1..].join("\n");
        cues.push(SubtitleCue { start_ms, end_ms, text: clean_html_tags(&text), style: None });
    }
    cues.sort_by_key(|c| c.start_ms);
    cues
}

pub fn parse_vtt(content: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    for block in content.replace("\r\n", "\n").split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(time_line) = lines.iter().find(|l| l.contains("-->")) else { continue };
        let Some((start, end)) = time_line.split_once("-->") else { continue };
        let end = end.split_whitespace().next().unwrap_or("");
        let (Some(start_ms), Some(end_ms)) = (parse_timestamp(start), parse_timestamp(end)) else { continue };
        let idx = lines.iter().position(|l| *l == *time_line).unwrap_or(0);
        let text = lines[idx + 1..].iter().filter(|l| !l.trim().is_empty()).cloned().collect::<Vec<_>>().join("\n");
        if text.is_empty() {
            continue;
        }
        cues.push(SubtitleCue { start_ms, end_ms, text: clean_html_tags(&text), style: None });
    }
    cues.sort_by_key(|c| c.start_ms);
    cues
}

pub fn parse_ass(content: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    for line in content.lines() {
        let Some(rest) = line.strip_prefix("Dialogue:") else { continue };
        // Dialogue: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
        let fields: Vec<&str> = split_ass_fields(rest.trim());
        if fields.len() < 10 {
            continue;
        }
        let (Some(start_ms), Some(end_ms)) = (parse_timestamp(fields[1]), parse_timestamp(fields[2])) else { continue };
        let text = fields[9..].join(",").replace("\\N", "\n").replace("\\n", "\n");
        cues.push(SubtitleCue {
            start_ms,
            end_ms,
            text: clean_html_tags(&text),
            style: Some(fields[3].trim().to_string()),
        });
    }
    cues.sort_by_key(|c| c.start_ms);
    cues
}

fn split_ass_fields(line: &str) -> Vec<&str> {
    // First 9 commas separate fields; the text may contain commas.
    let mut fields = Vec::new();
    let mut rest = line;
    for _ in 0..9 {
        match rest.find(',') {
            Some(idx) => {
                fields.push(&rest[..idx]);
                rest = &rest[idx + 1..];
            }
            None => break,
        }
    }
    fields.push(rest);
    fields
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
    Unknown,
}

pub fn detect_format(content: &str, file_name: Option<&str>) -> SubtitleFormat {
    if let Some(name) = file_name {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".srt") {
            return SubtitleFormat::Srt;
        }
        if lower.ends_with(".vtt") {
            return SubtitleFormat::Vtt;
        }
        if lower.ends_with(".ass") {
            return SubtitleFormat::Ass;
        }
        if lower.ends_with(".ssa") {
            return SubtitleFormat::Ssa;
        }
    }
    let head = content.trim_start();
    if head.starts_with("WEBVTT") {
        return SubtitleFormat::Vtt;
    }
    if head.starts_with("[Script Info]") {
        return SubtitleFormat::Ass;
    }
    if head.contains("-->") && head.contains(',') {
        return SubtitleFormat::Srt;
    }
    SubtitleFormat::Unknown
}

pub fn parse_any(content: &str, file_name: Option<&str>) -> Result<Vec<SubtitleCue>> {
    Ok(match detect_format(content, file_name) {
        SubtitleFormat::Srt => parse_srt(content),
        SubtitleFormat::Vtt => parse_vtt(content),
        SubtitleFormat::Ass | SubtitleFormat::Ssa => parse_ass(content),
        SubtitleFormat::Unknown => {
            if content.contains("Dialogue:") {
                parse_ass(content)
            } else if content.contains("-->") {
                parse_srt(content)
            } else {
                Vec::new()
            }
        }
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
}
