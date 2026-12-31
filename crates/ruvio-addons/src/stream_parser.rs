//! Stream payload parsing.
//! Port of `features/streams/StreamParser.kt` (+ `StreamClearKeys.kt`).

use serde_json::{Map, Value};

use ruvio_models::*;

/// Content of a primitive JSON value the way kotlinx `contentOrNull`
/// sees it: strings verbatim, numbers/booleans by lexeme, null -> None.
/// (Kotlin throws on non-primitives here; Rust yields None -- accepted
/// deviation, see probe README.)
fn primitive_content(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn s(o: &Map<String, Value>, name: &str) -> Option<String> {
    o.get(name).and_then(primitive_content)
}

/// Kotlin `JsonObject.int`: primitive content parsed as Int, no trim,
/// Int-range only.
fn int_field(o: &Map<String, Value>, name: &str) -> Option<i64> {
    o.get(name)
        .and_then(primitive_content)?
        .parse::<i32>()
        .ok()
        .map(i64::from)
}

/// Kotlin `JsonObject.long`: same shape as `int`, Long range.
fn long_field(o: &Map<String, Value>, name: &str) -> Option<i64> {
    o.get(name).and_then(primitive_content)?.parse::<i64>().ok()
}

fn bool_field(o: &Map<String, Value>, name: &str) -> Option<bool> {
    o.get(name).and_then(|v| v.as_bool())
}

fn string_list(o: &Map<String, Value>, name: &str) -> Vec<String> {
    o.get(name)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| primitive_content(e))
                .filter(|v| !v.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn int_list(o: &Map<String, Value>, name: &str) -> Vec<i64> {
    o.get(name)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|e| e.as_i64()).collect())
        .unwrap_or_default()
}

fn string_map(o: &Map<String, Value>) -> std::collections::BTreeMap<String, String> {
    o.iter()
        .filter_map(|(k, v)| {
            primitive_content(v)
                .filter(|s| !s.trim().is_empty())
                .map(|s| (k.clone(), s))
        })
        .collect()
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

fn proxy_headers(hints: &Map<String, Value>) -> Option<StreamProxyHeaders> {
    let proxy = hints.get("proxyHeaders")?.as_object()?;
    let request = proxy.get("request").and_then(|v| v.as_object()).map(string_map).filter(|m| !m.is_empty());
    let response = proxy.get("response").and_then(|v| v.as_object()).map(string_map).filter(|m| !m.is_empty());
    if request.is_none() && response.is_none() {
        return None;
    }
    Some(StreamProxyHeaders { request, response })
}

fn client_resolve_of(o: &Map<String, Value>) -> Option<StreamClientResolve> {
    let cr = o.get("clientResolve")?.as_object()?;
    let stream = cr.get("stream").and_then(|v| v.as_object()).map(|stream_obj| {
        let raw = stream_obj.get("raw").and_then(|v| v.as_object()).map(|raw_obj| {
            let parsed = raw_obj.get("parsed").and_then(|v| v.as_object()).map(|p| StreamClientResolveParsed {
                raw_title: s(p, "raw_title"),
                parsed_title: s(p, "parsed_title"),
                year: int_field(p, "year"),
                resolution: s(p, "resolution"),
                seasons: int_list(p, "seasons"),
                episodes: int_list(p, "episodes"),
                quality: s(p, "quality"),
                hdr: string_list(p, "hdr"),
                codec: s(p, "codec"),
                audio: string_list(p, "audio"),
                channels: string_list(p, "channels"),
                languages: string_list(p, "languages"),
                group: s(p, "group"),
                network: s(p, "network"),
                edition: s(p, "edition"),
                duration: long_field(p, "duration"),
                bit_depth: s(p, "bit_depth"),
                extended: bool_field(p, "extended"),
                theatrical: bool_field(p, "theatrical"),
                remastered: bool_field(p, "remastered"),
                unrated: bool_field(p, "unrated"),
            });
            StreamClientResolveRaw {
                torrent_name: s(raw_obj, "torrentName"),
                filename: s(raw_obj, "filename"),
                size: long_field(raw_obj, "size"),
                folder_size: long_field(raw_obj, "folderSize"),
                tracker: s(raw_obj, "tracker"),
                indexer: s(raw_obj, "indexer"),
                network: s(raw_obj, "network"),
                parsed,
            }
        });
        StreamClientResolveStream { raw }
    });
    Some(StreamClientResolve {
        resolve_type: s(cr, "type"),
        info_hash: s(cr, "infoHash"),
        file_idx: int_field(cr, "fileIdx"),
        magnet_uri: s(cr, "magnetUri"),
        sources: string_list(cr, "sources"),
        torrent_name: s(cr, "torrentName"),
        filename: s(cr, "filename"),
        media_type: s(cr, "mediaType"),
        media_id: s(cr, "mediaId"),
        media_only_id: s(cr, "mediaOnlyId"),
        title: s(cr, "title"),
        season: int_field(cr, "season"),
        episode: int_field(cr, "episode"),
        service: s(cr, "service"),
        service_index: int_field(cr, "serviceIndex"),
        service_extension: s(cr, "serviceExtension"),
        is_cached: bool_field(cr, "isCached"),
        stream,
    })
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

pub fn parse_streams(payload: &Value, addon_name: &str, addon_id: &str, addon_logo: Option<&str>) -> Vec<StreamItem> {
    let Some(arr) = payload.get("streams").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|element| element.as_object())
        .filter_map(|obj| {
            let url = s(obj, "url");
            let info_hash = s(obj, "infoHash");
            let external_url = s(obj, "externalUrl");
            let yt_id = s(obj, "ytId").map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
            let client_resolve = client_resolve_of(obj);
            let nzb_url = s(obj, "nzbUrl").map(|v| v.trim().to_string()).filter(|v| !v.is_empty());

            if url.is_none()
                && info_hash.is_none()
                && external_url.is_none()
                && yt_id.is_none()
                && client_resolve.is_none()
                && nzb_url.is_none()
            {
                return None;
            }

            let hints_obj = obj.get("behaviorHints").and_then(|v| v.as_object());
            let proxy = hints_obj.and_then(proxy_headers);
            let hints = match hints_obj {
                Some(h) => StreamBehaviorHints {
                    binge_group: s(h, "bingeGroup"),
                    not_web_ready: bool_field(h, "notWebReady").unwrap_or(false) || proxy.is_some(),
                    video_hash: s(h, "videoHash"),
                    video_size: long_field(h, "videoSize"),
                    filename: s(h, "filename"),
                    proxy_headers: proxy,
                    clear_keys: clear_keys_of(h),
                },
                None => StreamBehaviorHints::default(),
            };

            Some(StreamItem {
                name: s(obj, "name"),
                title: s(obj, "title"),
                description: s(obj, "description").or_else(|| s(obj, "title")),
                url,
                info_hash,
                file_idx: int_field(obj, "fileIdx"),
                external_url,
                yt_id,
                sources: string_list(obj, "sources"),
                source_name: s(obj, "sourceName"),
                addon_name: addon_name.to_string(),
                addon_id: addon_id.to_string(),
                addon_logo: addon_logo.map(|v| v.to_string()),
                stream_type: normalize_stream_type(s(obj, "type").as_deref()),
                behavior_hints: hints,
                client_resolve,
                external_subtitles: subtitles_of(obj),
                nzb_url,
                nzb_servers: string_list(obj, "servers"),
                file_must_include: s(obj, "fileMustInclude"),
                ..Default::default()
            })
        })
        .collect()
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
        let streams = parse_streams(&payload, "Addon", "addon:x", None);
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
            let url = s(sub, "url")?;
            let language = s(sub, "lang")
                .or_else(|| s(sub, "language"))
                .unwrap_or_else(|| "und".to_string());
            Some(StreamSubtitle {
                url,
                language,
                name: s(sub, "label").or_else(|| s(sub, "name")),
                headers: None,
            })
        })
        .collect()
}
