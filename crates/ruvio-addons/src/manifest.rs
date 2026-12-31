//! Addon manifest parsing.
//! Port of `features/addons/AddonManifestParser.kt` (same defaults/leniency:
//! string-or-object resources, catalog `extra` defaults, `showInHome`).

use anyhow::{anyhow, bail, Result};
use serde_json::{Value, Map};

use ruvio_models::*;

fn obj(v: &Value) -> Result<&Map<String, Value>> {
    v.as_object().ok_or_else(|| anyhow!("expected JSON object"))
}

/// Kotlin `optionalString`: `jsonPrimitive.contentOrNull` -- strings
/// verbatim, numbers/booleans by lexeme, null -> None. (Non-primitives
/// throw in Kotlin; Rust yields None -- accepted deviation, see probe.)
fn opt_string(o: &Map<String, Value>, name: &str) -> Option<String> {
    match o.get(name)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn req_string(o: &Map<String, Value>, name: &str) -> Result<String> {
    opt_string(o, name)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("manifest missing field: {name}"))
}

fn string_list(o: &Map<String, Value>, name: &str) -> Vec<String> {
    o.get(name)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                // Kotlin: jsonPrimitive.contentOrNull per element (lexeme
                // coercion for numbers/booleans; nulls dropped).
                .filter_map(|e| match e {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .filter(|s| !s.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn array<'a>(o: &'a Map<String, Value>, name: &str) -> &'a [Value] {
    o.get(name).and_then(|v| v.as_array()).map(|a| a.as_slice()).unwrap_or(&[])
}

fn bool_field(o: &Map<String, Value>, name: &str) -> bool {
    o.get(name).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// `primitiveContent`: string or number content of a primitive field.
fn primitive_content(o: &Map<String, Value>, name: &str) -> Option<String> {
    match o.get(name)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Kotlin `JsonObject.int`: `contentOrNull?.toIntOrNull()` -- primitive
/// content parsed as Int with NO trim (" 3" -> None, "1.0" -> None,
/// out-of-Int-range -> None).
fn int_field(o: &Map<String, Value>, name: &str) -> Option<i64> {
    match o.get(name)? {
        Value::String(s) => s.parse::<i32>().ok().map(i64::from),
        Value::Number(n) => n.to_string().parse::<i32>().ok().map(i64::from),
        _ => None,
    }
}

pub fn parse_manifest(manifest_url: &str, payload: &Value) -> Result<AddonManifest> {
    let root = obj(payload)?;
    let default_types = string_list(root, "types");
    let default_prefixes = string_list(root, "idPrefixes");

    let resources = array(root, "resources")
        .iter()
        .filter_map(|resource| match resource {
            Value::String(name) => Some(AddonResource {
                name: name.clone(),
                types: default_types.clone(),
                id_prefixes: default_prefixes.clone(),
            }),
            Value::Object(o) => {
                let name = opt_string(o, "name").unwrap_or_default();
                let types = string_list(o, "types");
                let prefixes = string_list(o, "idPrefixes");
                Some(AddonResource {
                    name,
                    types: if types.is_empty() { default_types.clone() } else { types },
                    id_prefixes: if prefixes.is_empty() { default_prefixes.clone() } else { prefixes },
                })
            }
            _ => None,
        })
        .filter(|r| !r.name.trim().is_empty())
        .collect();

    let catalogs = array(root, "catalogs")
        .iter()
        .filter_map(|c| c.as_object())
        .map(|catalog| {
            let catalog_id = opt_string(catalog, "id").unwrap_or_default();
            let extra = array(catalog, "extra")
                .iter()
                .filter_map(|e| e.as_object())
                .filter_map(|extra_obj| {
                    let name = opt_string(extra_obj, "name")?;
                    if name.trim().is_empty() {
                        return None;
                    }
                    Some(AddonExtraProperty {
                        name,
                        is_required: bool_field(extra_obj, "isRequired"),
                        options: string_list(extra_obj, "options"),
                        options_limit: int_field(extra_obj, "optionsLimit"),
                        default_value: primitive_content(extra_obj, "default")
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty()),
                    })
                })
                .collect();
            let extra_required = array(catalog, "extraRequired")
                .iter()
                .filter_map(|e| e.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .collect();
            AddonCatalog {
                media_type: opt_string(catalog, "type").unwrap_or_default(),
                id: catalog_id.clone(),
                name: opt_string(catalog, "name")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(catalog_id),
                extra,
                extra_required,
                show_in_home: catalog.get("showInHome").and_then(|v| v.as_bool()),
            }
        })
        .collect();

    let behavior_hints = match root.get("behaviorHints").and_then(|v| v.as_object()) {
        Some(hints) => AddonBehaviorHints {
            configurable: bool_field(hints, "configurable"),
            configuration_required: bool_field(hints, "configurationRequired"),
            adult: bool_field(hints, "adult"),
            p2p: bool_field(hints, "p2p"),
        },
        None => AddonBehaviorHints::default(),
    };

    let id = req_string(root, "id")?;
    let name = req_string(root, "name")?;
    let version = req_string(root, "version")?;

    Ok(AddonManifest {
        id,
        name,
        description: opt_string(root, "description").unwrap_or_default(),
        version,
        logo_url: opt_string(root, "logo").map(|s| resolve_against_manifest(&s, manifest_url)),
        resources,
        types: default_types,
        id_prefixes: default_prefixes,
        catalogs,
        behavior_hints,
        transport_url: manifest_url.to_string(),
    })
}

pub fn parse_manifest_str(manifest_url: &str, payload: &str) -> Result<AddonManifest> {
    let value: Value = serde_json::from_str(payload)?;
    parse_manifest(manifest_url, &value)
}

/// Ports Kotlin `resolveAgainstManifest` literally -- including its
/// origin-extraction quirk: `origin` is the substring before the first
/// '/', which for an absolute manifest URL is just the scheme ("https:"),
/// so the scheme://host branch never fires in practice and
/// root-relative logos resolve against the manifest's directory. The
/// probe golden files (m5_root_logo) lock in this behavior.
pub fn resolve_against_manifest(value: &str, manifest_url: &str) -> String {
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with("data:") {
        return value.to_string();
    }
    if value.starts_with("//") {
        return format!("https:{value}");
    }
    let manifest_base = manifest_url
        .split('?')
        .next()
        .unwrap_or(manifest_url)
        .rsplit_once('/')
        .map(|(head, _)| head.to_string())
        .unwrap_or_default();
    if value.starts_with('/') {
        let origin = manifest_base.split('/').next().unwrap_or(&manifest_base);
        if origin.contains("://") {
            let scheme = origin.split("://").next().unwrap_or(origin);
            let host = manifest_base
                .split_once("://")
                .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
                .unwrap_or(&manifest_base);
            return format!("{scheme}://{host}{value}");
        }
        return format!("{manifest_base}{value}");
    }
    format!("{manifest_base}/{value}")
}

// ---------- Transport URLs (AddonTransportUrls.kt) ----------

pub fn addon_transport_base_url(manifest_url: &str) -> String {
    manifest_url
        .split('?')
        .next()
        .unwrap_or(manifest_url)
        .trim_end_matches("/manifest.json")
        .to_string()
}

/// Percent-encode one path segment (unreserved kept, everything else %XX
/// uppercase — identical to Kotlin `encodeAddonPathSegment`).
pub fn encode_addon_path_segment(segment: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for byte in segment.as_bytes() {
        let c = *byte as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

pub fn build_resource_url(
    manifest_url: &str,
    resource: &str,
    media_type: &str,
    id: &str,
    extra_path_segment: Option<&str>,
) -> String {
    let encoded_id = encode_addon_path_segment(id);
    let base_url = addon_transport_base_url(manifest_url);
    let query = manifest_url
        .split_once('?')
        .map(|(_, q)| if q.is_empty() { String::new() } else { format!("?{q}") })
        .unwrap_or_default();
    let resource_url = match extra_path_segment {
        Some(extra) if !extra.is_empty() => format!("{base_url}/{resource}/{media_type}/{encoded_id}/{extra}.json"),
        _ => format!("{base_url}/{resource}/{media_type}/{encoded_id}.json"),
    };
    format!("{resource_url}{query}")
}

/// Catalog URL with Stremio `extra` query params (search/genre/skip/...).
pub fn build_catalog_url(
    manifest_url: &str,
    media_type: &str,
    catalog_id: &str,
    extra: &[(String, String)],
) -> String {
    let base = addon_transport_base_url(manifest_url);
    let encoded_id = encode_addon_path_segment(catalog_id);
    let mut url = format!("{base}/catalog/{media_type}/{encoded_id}.json");
    let manifest_query = manifest_url.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut params: Vec<String> = Vec::new();
    for (k, v) in extra {
        params.push(format!(
            "{}={}",
            percent_encode_query(k),
            percent_encode_query(v)
        ));
    }
    if !params.is_empty() {
        url.push('?');
        url.push_str(&params.join("&"));
        if !manifest_query.is_empty() {
            url.push('&');
            url.push_str(manifest_query);
        }
    } else if !manifest_query.is_empty() {
        url.push('?');
        url.push_str(manifest_query);
    }
    url
}

fn percent_encode_query(value: &str) -> String {
    encode_addon_path_segment(value).replace("%20", "+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_defaults_and_resources() {
        let payload = r#"{
          "id":"com.example","name":"Example","version":"1.2.3",
          "types":["movie","series"],"idPrefixes":["tt"],
          "resources":["catalog",{"name":"stream","types":["movie"]}],
          "catalogs":[{"type":"movie","id":"top","extra":[{"name":"genre","options":["Drama"],"default":"Drama"}]}], 
          "behaviorHints":{"p2p":true}
        }"#;
        let m = parse_manifest_str("https://addon.example/manifest.json", payload).unwrap();
        assert_eq!(m.resources.len(), 2);
        assert_eq!(m.resources[0].types, vec!["movie", "series"]);
        assert!(m.supports_resource("stream", "movie", "tt123"));
        assert!(!m.supports_resource("stream", "movie", "tmdb:5"));
        assert_eq!(m.catalogs[0].extra[0].default_value.as_deref(), Some("Drama"));
        assert!(m.behavior_hints.p2p);
    }

    #[test]
    fn transport_urls() {
        assert_eq!(
            addon_transport_base_url("https://a.b/manifest.json?token=x"),
            "https://a.b"
        );
        assert_eq!(
            build_resource_url("https://a.b/manifest.json?token=x", "stream", "movie", "tt 1", None),
            "https://a.b/stream/movie/tt%201.json?token=x"
        );
        assert_eq!(encode_addon_path_segment("a/b:c"), "a%2Fb%3Ac");
    }

    #[test]
    fn resolve_relative_logo() {
        assert_eq!(
            resolve_against_manifest("logo.png", "https://a.b/path/manifest.json"),
            "https://a.b/path/logo.png"
        );
        // Kotlin-literal behavior (probe m5): origin is "https:" (no
        // "://"), so root-relative logos resolve against the manifest dir.
        assert_eq!(
            resolve_against_manifest("/logo.png", "https://a.b/path/manifest.json"),
            "https://a.b/path/logo.png"
        );
    }
}
