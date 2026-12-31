//! Stream payload parsing.
//! Port of `features/streams/StreamParser.kt` (+ `StreamClearKeys.kt`).

use anyhow::{anyhow, Result};
use serde_json::{Map, Value};

use ruvio_models::*;

/// Content of a primitive JSON value the way kotlinx `contentOrNull`
/// sees it: strings verbatim, numbers/booleans by lexeme, null -> None.
fn primitive_content(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// kotlinx.serialization element class name, as used in Kotlin's
/// `Element class ... is not a JsonPrimitive` errors (probe s10/s11/s12/
/// s16 lock these messages in verbatim).
fn element_class(v: &Value) -> &'static str {
    match v {
        Value::Object(_) => "kotlinx.serialization.json.JsonObject",
        Value::Array(_) => "kotlinx.serialization.json.JsonArray",
        Value::Null => "kotlinx.serialization.json.JsonNull",
        _ => "kotlinx.serialization.json.JsonLiteral",
    }
}

fn not_primitive_err(v: &Value) -> anyhow::Error {
    anyhow!("Element class {} is not a JsonPrimitive", element_class(v))
}

/// Kotlin string getter: primitive content (lexeme coercion), null ->
/// None; a present non-primitive value throws in Kotlin, so it errors
/// here too (probe s11: object `url` fails the whole parse).
fn s(o: &Map<String, Value>, name: &str) -> Result<Option<String>> {
    match o.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match primitive_content(v) {
            Some(c) => Ok(Some(c)),
            None => Err(not_primitive_err(v)),
        },
    }
}

/// Kotlin `JsonObject.int`: primitive content parsed as Int, no trim,
/// Int-range only. Non-primitive values error (probe s12: array
/// `fileIdx` throws); unparseable primitive content is None.
fn int_field(o: &Map<String, Value>, name: &str) -> Result<Option<i64>> {
    match o.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let c = primitive_content(v).ok_or_else(|| not_primitive_err(v))?;
            Ok(c.parse::<i32>().ok().map(i64::from))
        }
    }
}

/// Kotlin `JsonObject.long`: same shape as `int`, Long range.
fn long_field(o: &Map<String, Value>, name: &str) -> Result<Option<i64>> {
    match o.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let c = primitive_content(v).ok_or_else(|| not_primitive_err(v))?;
            Ok(c.parse::<i64>().ok())
        }
    }
}

fn bool_field(o: &Map<String, Value>, name: &str) -> Option<bool> {
    o.get(name).and_then(|v| v.as_bool())
}

/// Kotlin string-list helper: lexeme coercion per element, nulls and
/// blanks dropped; a non-primitive element errors (probe s10).
fn string_list(o: &Map<String, Value>, name: &str) -> Result<Vec<String>> {
    let Some(arr) = o.get(name).and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for e in arr {
        match primitive_content(e) {
            Some(c) => {
                if !c.trim().is_empty() {
                    out.push(c);
                }
            }
            None => {
                if !e.is_null() {
                    return Err(not_primitive_err(e));
                }
            }
        }
    }
    Ok(out)
}

/// Kotlin int-list helper (clientResolve parsed seasons/episodes):
/// primitive content parsed as Int -- string numbers count (probe
/// s17: ["1","2"] -> [1, 2]); non-primitive elements error (s16).
fn int_list(o: &Map<String, Value>, name: &str) -> Result<Vec<i64>> {
    let Some(arr) = o.get(name).and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for e in arr {
        match primitive_content(e) {
            Some(c) => {
                if let Ok(n) = c.parse::<i32>() {
                    out.push(i64::from(n));
                }
            }
            None => {
                if !e.is_null() {
                    return Err(not_primitive_err(e));
                }
            }
        }
    }
    Ok(out)
}

fn string_map(o: &Map<String, Value>) -> Result<std::collections::BTreeMap<String, String>> {
    let mut out = std::collections::BTreeMap::new();
    for (k, v) in o {
        match primitive_content(v) {
            Some(s) => {
                if !s.trim().is_empty() {
                    out.insert(k.clone(), s);
                }
            }
            None => {
                if !v.is_null() {
                    return Err(not_primitive_err(v));
                }
            }
        }
    }
    Ok(out)
}

fn subtitles_of(o: &Map<String, Value>) -> Vec<StreamSubtitle> {
    let Some(arr) = o.get("subtitles").and_then(|v| v.as_array()) else { return Vec::new() };
    let text = |sub: &Map<String, Value>, name: &str| -> Option<String> {
        sub.get(name)
            .and_then(|v| v.as_str())
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    arr.iter()
        .filter_map(|e| e.as_object())
        .filter_map(|sub| {
            let url = text(sub, "url")?;
            Some(StreamSubtitle {
                url,
                language: text(sub, "lang").or_else(|| text(sub, "language")).unwrap_or_else(|| "und".into()),
                name: text(sub, "label").or_else(|| text(sub, "name")),
                headers: None,
            })
        })
        .collect()
}

fn proxy_headers(hints: &Map<String, Value>) -> Result<Option<StreamProxyHeaders>> {
    let Some(proxy) = hints.get("proxyHeaders").and_then(|v| v.as_object()) else {
        return Ok(None);
    };
    let request = match proxy.get("request").and_then(|v| v.as_object()) {
        Some(m) => {
            let mm = string_map(m)?;
            (!mm.is_empty()).then_some(mm)
        }
        None => None,
    };
    let response = match proxy.get("response").and_then(|v| v.as_object()) {
        Some(m) => {
            let mm = string_map(m)?;
            (!mm.is_empty()).then_some(mm)
        }
        None => None,
    };
    if request.is_none() && response.is_none() {
        return Ok(None);
    }
    Ok(Some(StreamProxyHeaders { request, response }))
}

fn client_resolve_of(o: &Map<String, Value>) -> Result<Option<StreamClientResolve>> {
    // A non-object `clientResolve` is treated as absent (probe s15).
    let Some(cr) = o.get("clientResolve").and_then(|v| v.as_object()) else {
        return Ok(None);
    };
    let mut stream = None;
    if let Some(stream_obj) = cr.get("stream").and_then(|v| v.as_object()) {
        let mut raw = None;
        if let Some(raw_obj) = stream_obj.get("raw").and_then(|v| v.as_object()) {
            let mut parsed = None;
            if let Some(p) = raw_obj.get("parsed").and_then(|v| v.as_object()) {
                parsed = Some(StreamClientResolveParsed {
                    raw_title: s(p, "raw_title")?,
                    parsed_title: s(p, "parsed_title")?,
                    year: int_field(p, "year")?,
                    resolution: s(p, "resolution")?,
                    seasons: int_list(p, "seasons")?,
                    episodes: int_list(p, "episodes")?,
                    quality: s(p, "quality")?,
                    hdr: string_list(p, "hdr")?,
                    codec: s(p, "codec")?,
                    audio: string_list(p, "audio")?,
                    channels: string_list(p, "channels")?,
                    languages: string_list(p, "languages")?,
                    group: s(p, "group")?,
                    network: s(p, "network")?,
                    edition: s(p, "edition")?,
                    duration: long_field(p, "duration")?,
                    bit_depth: s(p, "bit_depth")?,
                    extended: bool_field(p, "extended"),
                    theatrical: bool_field(p, "theatrical"),
                    remastered: bool_field(p, "remastered"),
                    unrated: bool_field(p, "unrated"),
                });
            }
            raw = Some(StreamClientResolveRaw {
                torrent_name: s(raw_obj, "torrentName")?,
                filename: s(raw_obj, "filename")?,
                size: long_field(raw_obj, "size")?,
                folder_size: long_field(raw_obj, "folderSize")?,
                tracker: s(raw_obj, "tracker")?,
                indexer: s(raw_obj, "indexer")?,
                network: s(raw_obj, "network")?,
                parsed,
            });
        }
        stream = Some(StreamClientResolveStream { raw });
    }
    Ok(Some(StreamClientResolve {
        resolve_type: s(cr, "type")?,
        info_hash: s(cr, "infoHash")?,
        file_idx: int_field(cr, "fileIdx")?,
        magnet_uri: s(cr, "magnetUri")?,
        sources: string_list(cr, "sources")?,
        torrent_name: s(cr, "torrentName")?,
        filename: s(cr, "filename")?,
        media_type: s(cr, "mediaType")?,
        media_id: s(cr, "mediaId")?,
        media_only_id: s(cr, "mediaOnlyId")?,
        title: s(cr, "title")?,
        season: int_field(cr, "season")?,
        episode: int_field(cr, "episode")?,
        service: s(cr, "service")?,
        service_index: int_field(cr, "serviceIndex")?,
        service_extension: s(cr, "serviceExtension")?,
        is_cached: bool_field(cr, "isCached"),
        stream,
    }))
}

/// Port of `JsonElement?.toStreamClearKeys()` (StreamClearKeys.kt):
/// accepts a `{kid: key}` object, a `[{kid, k}]` array, or a
/// `kid:key,...` string; each side must be hex (UUID dashes allowed) or
/// base64/base64url decoding to 16 bytes. Invalid pairs are dropped,
/// duplicates removed, output is lowercase hex `kid:key,...` or null.
fn clear_keys_of(hints: &Map<String, Value>) -> Option<String> {
    let raw = hints.get("clearKeys")?;
    let pairs: Vec<(Option<String>, Option<String>)> = match raw {
        Value::Object(map) => map
            .iter()
            .map(|(kid, key)| (Some(kid.clone()), primitive_content(key)))
            .collect(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|entry| entry.as_object())
            .map(|o| {
                (
                    o.get("kid").and_then(primitive_content),
                    o.get("k").and_then(primitive_content),
                )
            })
            .collect(),
        // JsonPrimitive (incl. null -> empty): split on ','/';', then on
        // the first ':' (missing ':' -> key is "").
        _ => {
            let text = primitive_content(raw).unwrap_or_default();
            text.split(|c: char| c == ',' || c == ';')
                .map(|pair| match pair.split_once(':') {
                    Some((kid, key)) => (Some(kid.to_string()), Some(key.to_string())),
                    None => (Some(pair.to_string()), Some(String::new())),
                })
                .collect()
        }
    };
    let mut out: Vec<String> = Vec::new();
    for (kid, key) in pairs {
        if let (Some(k), Some(v)) = (
            clear_key_hex(kid.as_deref()),
            clear_key_hex(key.as_deref()),
        ) {
            let pair = format!("{k}:{v}");
            if !out.contains(&pair) {
                out.push(pair);
            }
        }
    }
    (!out.is_empty()).then(|| out.join(","))
}

fn clear_key_hex(value: Option<&str>) -> Option<String> {
    let text = value.unwrap_or("").trim();
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    if hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(hex.to_ascii_lowercase());
    }
    let bytes = base64url_decode(&text.replace('+', "-").replace('/', "_"))?;
    (bytes.len() == 16).then(|| bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Base64url decode with optional padding (Kotlin:
/// `Base64.UrlSafe.withPadding(ABSENT_OPTIONAL)`). None on invalid input.
fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    let mut pad = 0usize;
    while end > 0 && bytes[end - 1] == b'=' {
        end -= 1;
        pad += 1;
        if pad > 2 {
            return None;
        }
    }
    let core = &bytes[..end];
    if core.len() % 4 == 1 || (pad > 0 && (core.len() + pad) % 4 != 0) {
        return None;
    }
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(core.len() * 3 / 4 + 3);
    let mut acc: u32 = 0;
    let mut nbits: u32 = 0;
    for &b in core {
        acc = (acc << 6) | val(b)?;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((acc >> nbits) as u8);
        }
    }
    Some(out)
}

pub fn parse_streams(payload: &Value, addon_name: &str, addon_id: &str, addon_logo: Option<&str>) -> Result<Vec<StreamItem>> {
    let Some(arr) = payload.get("streams").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for element in arr {
        let Some(obj) = element.as_object() else { continue };
        // All throwing getters run before the empty-stream filter,
        // mirroring Kotlin (a malformed field fails the whole parse
        // even on a stream that would be dropped).
        let url = s(obj, "url")?;
        let info_hash = s(obj, "infoHash")?;
        let external_url = s(obj, "externalUrl")?;
        let yt_id = s(obj, "ytId")?.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let file_idx = int_field(obj, "fileIdx")?;
        let sources = string_list(obj, "sources")?;
        let client_resolve = client_resolve_of(obj)?;
        let nzb_url = s(obj, "nzbUrl")?.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let name = s(obj, "name")?;
        let title = s(obj, "title")?;
        let description = match s(obj, "description")? {
            Some(d) => Some(d),
            None => title.clone(),
        };
        let source_name = s(obj, "sourceName")?;
        let stream_type = normalize_stream_type(s(obj, "type")?.as_deref());
        let nzb_servers = string_list(obj, "servers")?;
        let file_must_include = s(obj, "fileMustInclude")?;

        if url.is_none()
            && info_hash.is_none()
            && external_url.is_none()
            && yt_id.is_none()
            && client_resolve.is_none()
            && nzb_url.is_none()
        {
            continue;
        }

        // A non-object `behaviorHints` is treated as absent (probe s14).
        let hints = match obj.get("behaviorHints").and_then(|v| v.as_object()) {
            Some(h) => {
                let proxy = proxy_headers(h)?;
                StreamBehaviorHints {
                    binge_group: s(h, "bingeGroup")?,
                    not_web_ready: bool_field(h, "notWebReady").unwrap_or(false) || proxy.is_some(),
                    video_hash: s(h, "videoHash")?,
                    video_size: long_field(h, "videoSize")?,
                    filename: s(h, "filename")?,
                    proxy_headers: proxy,
                    clear_keys: clear_keys_of(h),
                }
            }
            None => StreamBehaviorHints::default(),
        };

        out.push(StreamItem {
            name,
            title,
            description,
            url,
            info_hash,
            file_idx,
            external_url,
            yt_id,
            sources,
            source_name,
            addon_name: addon_name.to_string(),
            addon_id: addon_id.to_string(),
            addon_logo: addon_logo.map(|v| v.to_string()),
            stream_type,
            behavior_hints: hints,
            client_resolve,
            external_subtitles: subtitles_of(obj),
            nzb_url,
            nzb_servers,
            file_must_include,
            ..Default::default()
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_direct_and_client_resolve_streams() {
        let payload: Value = serde_json::json!({
            "streams": [
                {"name":"720p","url":"https://cdn.example/v.mp4","behaviorHints":{"bingeGroup":"g1","proxyHeaders":{"request":{"User-Agent":"X"}}}},
                {"name":"cr","clientResolve":{"type":"debrid","service":"torbox","isCached":true,"infoHash":"abc"}},
                {"title":"no source here"}
            ]
        });
        let streams = parse_streams(&payload, "Addon", "addon:x", None).unwrap();
        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0].playable_direct_url().as_deref(), Some("https://cdn.example/v.mp4"));
        assert!(streams[0].behavior_hints.not_web_ready);
        assert!(streams[1].is_direct_debrid_stream());
    }
}

/// Parse a `/subtitles/...` payload (Stremio subtitles resource shape).
pub fn parse_subtitles_payload(payload: &Value) -> Vec<StreamSubtitle> {
    let Some(arr) = payload.get("subtitles").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|e| e.as_object())
        .filter_map(|sub| {
            // Lenient primitive getters (this payload shape is not part
            // of the Kotlin probe; keep the previous coercion behavior).
            let text = |name: &str| sub.get(name).and_then(primitive_content);
            let url = text("url")?;
            let language = text("lang")
                .or_else(|| text("language"))
                .unwrap_or_else(|| "und".to_string());
            Some(StreamSubtitle {
                url,
                language,
                name: text("label").or_else(|| text("name")),
                headers: None,
            })
        })
        .collect()
}
