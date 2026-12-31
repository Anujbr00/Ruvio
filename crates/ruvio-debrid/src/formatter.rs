//! Stream name/description template engine.
//! Ports `DebridStreamFormatter.kt`, `DebridStreamTemplateEngine.kt`,
//! `DebridStreamFormatterDefaults.kt`, `DebridStreamPresentation.kt`.

use std::collections::BTreeMap;

use ruvio_models::*;

/// All values a template token can expand to.
#[derive(Debug, Clone, Default)]
pub struct StreamFormatFields {
    pub provider: String,
    pub source: String,
    pub addon: String,
    pub title: String,
    pub filename: String,
    pub resolution: String,
    pub quality: String,
    pub codec: String,
    pub size: String,
    pub size_bytes: i64,
    pub audio: String,
    pub hdr: String,
    pub group: String,
    pub season: String,
    pub episode: String,
    pub year: String,
}

impl StreamFormatFields {
    pub fn to_map(&self) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        m.insert("provider".into(), self.provider.clone());
        m.insert("source".into(), self.source.clone());
        m.insert("addon".into(), self.addon.clone());
        m.insert("title".into(), self.title.clone());
        m.insert("filename".into(), self.filename.clone());
        m.insert("name".into(), self.filename.clone());
        m.insert("resolution".into(), self.resolution.clone());
        m.insert("quality".into(), self.quality.clone());
        m.insert("codec".into(), self.codec.clone());
        m.insert("size".into(), self.size.clone());
        m.insert("audio".into(), self.audio.clone());
        m.insert("hdr".into(), self.hdr.clone());
        m.insert("group".into(), self.group.clone());
        m.insert("season".into(), self.season.clone());
        m.insert("episode".into(), self.episode.clone());
        m.insert("year".into(), self.year.clone());
        m
    }
}

pub fn format_size(bytes: i64) -> String {
    if bytes <= 0 {
        return String::new();
    }
    let gb = bytes as f64 / 1_073_741_824.0;
    if gb >= 1.0 {
        format!("{gb:.2} GB")
    } else {
        let mb = bytes as f64 / 1_048_576.0;
        format!("{mb:.0} MB")
    }
}

/// Replace `{token}` occurrences; unknown tokens are left untouched.
pub fn apply_template(template: &str, fields: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            let mut key = String::new();
            let mut closed = false;
            for inner in chars.by_ref() {
                if inner == '}' {
                    closed = true;
                    break;
                }
                key.push(inner);
            }
            if closed {
                if let Some(value) = fields.get(key.trim()) {
                    out.push_str(value);
                } else {
                    out.push('{');
                    out.push_str(&key);
                    out.push('}');
                }
                continue;
            }
            out.push('{');
            out.push_str(&key);
            break;
        }
        out.push(c);
    }
    // Collapse runs of whitespace left by empty substitutions, like Kotlin's trim+collapse.
    collapse_whitespace(&out)
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for c in input.chars() {
        if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

/// Extract format fields from a parsed stream (clientResolve parsed info or
/// filename heuristics — DebridStreamPresenter).
pub fn fields_from_stream(stream: &StreamItem) -> StreamFormatFields {
    let parsed = stream.client_resolve.as_ref().and_then(|c| c.stream.as_ref()).and_then(|s| s.raw.as_ref()).and_then(|r| r.parsed.as_ref());
    let filename = stream
        .behavior_hints
        .filename
        .clone()
        .or_else(|| stream.client_resolve.as_ref().and_then(|c| c.filename.clone()))
        .or_else(|| stream.name.clone())
        .unwrap_or_default();
    let size_bytes = stream.behavior_hints.video_size.unwrap_or(0);
    StreamFormatFields {
        provider: stream.addon_name.clone(),
        source: stream.source_name.clone().unwrap_or_else(|| stream.addon_name.clone()),
        addon: stream.addon_name.clone(),
        title: stream.title.clone().or_else(|| stream.name.clone()).unwrap_or_default(),
        filename: filename.clone(),
        resolution: parsed.and_then(|p| p.resolution.clone()).unwrap_or_default(),
        quality: parsed.and_then(|p| p.quality.clone()).unwrap_or_else(|| guess_quality(&filename)),
        codec: parsed.and_then(|p| p.codec.clone()).unwrap_or_default(),
        size: format_size(size_bytes),
        size_bytes,
        audio: parsed.map(|p| p.audio.join(" ")).unwrap_or_default(),
        hdr: parsed.map(|p| p.hdr.join(" ")).unwrap_or_default(),
        group: parsed.and_then(|p| p.group.clone()).unwrap_or_default(),
        season: stream.client_resolve.as_ref().and_then(|c| c.season).map(|v| v.to_string()).unwrap_or_default(),
        episode: stream.client_resolve.as_ref().and_then(|c| c.episode).map(|v| v.to_string()).unwrap_or_default(),
        year: parsed.and_then(|p| p.year).map(|v| v.to_string()).unwrap_or_default(),
    }
}

fn guess_quality(filename: &str) -> String {
    let lower = filename.to_ascii_lowercase();
    for q in ["2160p", "4k", "1080p", "720p", "480p"] {
        if lower.contains(q) {
            return q.to_string();
        }
    }
    String::new()
}

/// Apply the user's configured templates to a stream's display name/subtitle.
pub fn format_stream_title(stream: &StreamItem, settings: &DebridSettings) -> (String, String) {
    let fields = fields_from_stream(stream).to_map();
    let name = apply_template(&settings.stream_name_template, &fields);
    let description = apply_template(&settings.stream_description_template, &fields);
    (
        if name.is_empty() { stream.stream_label().to_string() } else { name },
        if description.is_empty() { stream.description.clone().unwrap_or_default() } else { description },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_expansion() {
        let mut fields = StreamFormatFields::default();
        fields.source = "TorBox Instant".into();
        fields.quality = "1080p".into();
        fields.size = format_size(2_147_483_648);
        let out = apply_template("{source} {quality} {size} {unknown}", &fields.to_map());
        assert_eq!(out, "TorBox Instant 1080p 2.00 GB {unknown}");
    }
}
