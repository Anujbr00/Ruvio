//! Addon manifest parsing.
//! Port of `features/addons/AddonManifestParser.kt` (same defaults/leniency:
//! string-or-object resources, catalog `extra` defaults, `showInHome`).

use anyhow::{anyhow, bail, Result};
use serde_json::{Value, Map};

use ruvio_models::*;

fn obj(v: &Value) -> Result<&Map<String, Value>> {
    v.as_object().ok_or_else(|| anyhow!("expected JSON object"))
}

/// kotlinx.serialization element class name, as used in Kotlin's
/// `Element class ... is not a JsonObject/JsonPrimitive` errors (probe
/// cases m9/m11/m12/m14 lock these messages in verbatim).
fn element_class(v: &Value) -> &'static str {
    match v {
        Value::Object(_) => "kotlinx.serialization.json.JsonObject",
        Value::Array(_) => "kotlinx.serialization.json.JsonArray",
        Value::Null => "kotlinx.serialization.json.JsonNull",
        _ => "kotlinx.serialization.json.JsonLiteral",
    }
}

fn not_object_err(v: &Value) -> anyhow::Error {
    anyhow!("Element class {} is not a JsonObject", element_class(v))
}

fn not_primitive_err(v: &Value) -> anyhow::Error {
    anyhow!("Element class {} is not a JsonPrimitive", element_class(v))
}

/// Kotlin `optionalString`: `jsonPrimitive.contentOrNull` -- strings
/// verbatim, numbers/booleans by lexeme, null -> None. A present
/// non-primitive value throws in Kotlin, so it errors here too.
fn opt_string(o: &Map<String, Value>, name: &str) -> Result<Option<String>> {
    match o.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(Value::Bool(b)) => Ok(Some(b.to_string())),
        Some(other) => Err(not_primitive_err(other)),
    }
}

fn req_string(o: &Map<String, Value>, name: &str) -> Result<String> {
    opt_string(o, name)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("manifest missing field: {name}"))
}

/// Kotlin string-list helper: `jsonPrimitive.contentOrNull` per element
/// (lexeme coercion for numbers/booleans; nulls dropped; blank entries
/// dropped). A non-primitive element throws (probe m12).
fn string_list(o: &Map<String, Value>, name: &str) -> Result<Vec<String>> {
    let Some(arr) = o.get(name).and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for e in arr {
        match e {
            Value::String(s) => out.push(s.clone()),
            Value::Number(n) => out.push(n.to_string()),
            Value::Bool(b) => out.push(b.to_string()),
            Value::Null => {}
            other => return Err(not_primitive_err(other)),
        }
    }
    Ok(out.into_iter().filter(|s| !s.trim().is_empty()).collect())
}

fn array<'a>(o: &'a Map<String, Value>, name: &str) -> &'a [Value] {
    o.get(name).and_then(|v| v.as_array()).map(|a| a.as_slice()).unwrap_or(&[])
}

fn bool_field(o: &Map<String, Value>, name: &str) -> bool {
    o.get(name).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// `primitiveContent`: string or number content of a primitive field.
/// Booleans/null -> None; a present non-primitive errors (Kotlin throws).
fn primitive_content(o: &Map<String, Value>, name: &str) -> Result<Option<String>> {
    match o.get(name) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(Value::Bool(_)) | Some(Value::Null) => Ok(None),
        // Kotlin: `(this[name] as? JsonPrimitive)` — objects/arrays
        // are not primitives, so the content is null, not an error
        // (AddonManifestParserCatalogTest: "default": {"x": 1} -> null).
        Some(Value::Object(_)) | Some(Value::Array(_)) => Ok(None),
    }
}

/// Kotlin `JsonObject.int`: `contentOrNull?.toIntOrNull()` -- primitive
/// content parsed as Int with NO trim (" 3" -> None, "1.0" -> None,
/// out-of-Int-range -> None). Non-primitive values error (Kotlin throws).
fn int_field(o: &Map<String, Value>, name: &str) -> Result<Option<i64>> {
    match o.get(name) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(s.parse::<i32>().ok().map(i64::from)),
        Some(Value::Number(n)) => Ok(n.to_string().parse::<i32>().ok().map(i64::from)),
        Some(Value::Bool(_)) | Some(Value::Null) => Ok(None),
        Some(other) => Err(not_primitive_err(other)),
    }
}

pub fn parse_manifest(manifest_url: &str, payload: &Value) -> Result<AddonManifest> {
    let root = obj(payload)?;
    let default_types = string_list(root, "types")?;
    let default_prefixes = string_list(root, "idPrefixes")?;

    // Resource elements (probe m9/m10/m15): primitives become name-only
    // resources (lexeme coercion; null dropped), objects must carry a
    // non-blank `name` (requiredString) and inherit manifest defaults,
    // arrays error with Kotlin's "is not a JsonObject" message.
    let mut resources = Vec::new();
    for resource in array(root, "resources") {
        match resource {
            Value::Null => {}
            Value::String(name) => resources.push(AddonResource {
                name: name.clone(),
                types: default_types.clone(),
                id_prefixes: default_prefixes.clone(),
            }),
            Value::Number(n) => resources.push(AddonResource {
                name: n.to_string(),
                types: default_types.clone(),
                id_prefixes: default_prefixes.clone(),
            }),
            Value::Bool(b) => resources.push(AddonResource {
                name: b.to_string(),
                types: default_types.clone(),
                id_prefixes: default_prefixes.clone(),
            }),
            Value::Object(o) => {
                let name = req_string(o, "name")?;
                let types = string_list(o, "types")?;
                let prefixes = string_list(o, "idPrefixes")?;
                resources.push(AddonResource {
                    name,
                    types: if types.is_empty() { default_types.clone() } else { types },
                    id_prefixes: if prefixes.is_empty() { default_prefixes.clone() } else { prefixes },
                });
            }
            other => return Err(not_object_err(other)),
        }
    }
    let resources: Vec<AddonResource> = resources
        .into_iter()
        .filter(|r| !r.name.trim().is_empty())
        .collect();

    // Catalog elements and catalog `extra` elements must be objects
    // (probe m11/m14: string elements throw "is not a JsonObject").
    let mut catalogs = Vec::new();
    for c in array(root, "catalogs") {
        let Some(catalog) = c.as_object() else {
            return Err(not_object_err(c));
        };
        let catalog_id = opt_string(catalog, "id")?.unwrap_or_default();
        let mut extra = Vec::new();
        for e in array(catalog, "extra") {
            let Some(extra_obj) = e.as_object() else {
                return Err(not_object_err(e));
            };
            let Some(name) = opt_string(extra_obj, "name")? else { continue };
            if name.trim().is_empty() {
                continue;
            }
            extra.push(AddonExtraProperty {
                name,
                is_required: bool_field(extra_obj, "isRequired"),
                options: string_list(extra_obj, "options")?,
                options_limit: int_field(extra_obj, "optionsLimit")?,
                default_value: primitive_content(extra_obj, "default")?
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            });
        }
        // Kotlin reads extraRequired string-only: numbers/nulls are
        // dropped, not lexeme-coerced (probe m3: [1,"x",null,"  "] -> ["x"]).
        let extra_required = array(catalog, "extraRequired")
            .iter()
            .filter_map(|e| e.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .collect();
        catalogs.push(AddonCatalog {
            media_type: opt_string(catalog, "type")?.unwrap_or_default(),
            id: catalog_id.clone(),
            name: opt_string(catalog, "name")?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(catalog_id),
            extra,
            extra_required,
            show_in_home: catalog.get("showInHome").and_then(|v| v.as_bool()),
        });
    }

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
        description: opt_string(root, "description")?.unwrap_or_default(),
        version,
        logo_url: opt_string(root, "logo")?.map(|s| resolve_against_manifest(&s, manifest_url)),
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
    // Kotlin: substringBefore("?").removeSuffix("/manifest.json") --
    // the suffix is stripped at most once.
    let base = manifest_url.split('?').next().unwrap_or(manifest_url);
    base.strip_suffix("/manifest.json").unwrap_or(base).to_string()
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
    // Kotlin: query kept only when not blank (empty or all-whitespace
    // queries are dropped).
    let query = manifest_url
        .split_once('?')
        .map(|(_, q)| if q.trim().is_empty() { String::new() } else { format!("?{q}") })
        .unwrap_or_default();
    let resource_url = match extra_path_segment {
        Some(extra) if !extra.is_empty() => format!("{base_url}/{resource}/{media_type}/{encoded_id}/{extra}.json"),
        _ => format!("{base_url}/{resource}/{media_type}/{encoded_id}.json"),
    };
    format!("{resource_url}{query}")
}

/// Catalog URL with Stremio `extra` query params (search/genre/skip/...).
/// Kotlin `buildCatalogUrl` (CatalogData.kt) delegates to
/// `buildAddonResourceUrl` with resource="catalog" and the joined
/// `search=…&genre=…&skip=…` as the extra *path segment* (before
/// `.json`), so the wire shape is
/// `{base}/catalog/{type}/{id}/{extra}.json?{manifestQuery}`. Keys and
/// values are percent-encoded with the addon path-segment encoder
/// (space → `%20`, never `+`).
pub fn build_catalog_url(
    manifest_url: &str,
    media_type: &str,
    catalog_id: &str,
    extra: &[(String, String)],
) -> String {
    let base = addon_transport_base_url(manifest_url);
    let encoded_id = encode_addon_path_segment(catalog_id);
    let mut url = format!("{base}/catalog/{media_type}/{encoded_id}");
    if !extra.is_empty() {
        let segment = extra
            .iter()
            .map(|(k, v)| {
                format!(
                    "{}={}",
                    encode_addon_path_segment(k),
                    encode_addon_path_segment(v)
                )
            })
            .collect::<Vec<_>>()
            .join("&");
        url.push('/');
        url.push_str(&segment);
    }
    url.push_str(".json");
    let manifest_query = manifest_url.split_once('?').map(|(_, q)| q).unwrap_or("");
    if !manifest_query.trim().is_empty() {
        url.push('?');
        url.push_str(manifest_query);
    }
    url
}

/// Kotlin `buildCatalogUrl` extra-part selection: `search` then
/// `genre` (each skipped when null/blank), then `skip` (skipped when
/// null or ≤ 0), in that fixed order.
pub fn catalog_extra_params(
    search: Option<&str>,
    genre: Option<&str>,
    skip: Option<i64>,
) -> Vec<(String, String)> {
    let mut extra = Vec::new();
    if let Some(search) = search.filter(|s| !s.trim().is_empty()) {
        extra.push(("search".to_string(), search.to_string()));
    }
    if let Some(genre) = genre.filter(|s| !s.trim().is_empty()) {
        extra.push(("genre".to_string(), genre.to_string()));
    }
    if let Some(skip) = skip.filter(|s| *s > 0) {
        extra.push(("skip".to_string(), skip.to_string()));
    }
    extra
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
        // Kotlin removeSuffix strips "/manifest.json" at most once.
        assert_eq!(
            addon_transport_base_url("https://a.b/manifest.json/manifest.json"),
            "https://a.b/manifest.json"
        );
        // Kotlin drops blank (whitespace-only) manifest queries.
        assert_eq!(
            build_resource_url("https://a.b/manifest.json?  ", "stream", "movie", "tt1", None),
            "https://a.b/stream/movie/tt1.json"
        );
        // UTF-8 ids encode per byte.
        assert_eq!(
            build_resource_url("https://a.b/manifest.json", "meta", "series", "ttü", None),
            "https://a.b/meta/series/tt%C3%BC.json"
        );
    }

    #[test]
    fn catalog_urls() {
        // Kotlin shape: extra params are a path segment before .json,
        // values percent-encoded (space -> %20, never '+').
        let extra = catalog_extra_params(Some("a b"), Some("Drama"), Some(10));
        assert_eq!(
            build_catalog_url("https://a.b/manifest.json?token=x", "movie", "top", &extra),
            "https://a.b/catalog/movie/top/search=a%20b&genre=Drama&skip=10.json?token=x"
        );
        // No extras: plain catalog URL plus manifest query.
        assert_eq!(
            build_catalog_url("https://a.b/manifest.json?token=x", "movie", "top", &[]),
            "https://a.b/catalog/movie/top.json?token=x"
        );
        // Blank search/genre and non-positive skip are dropped (Kotlin
        // buildCatalogUrl), order is search, genre, skip.
        assert_eq!(
            catalog_extra_params(Some("  "), Some("Drama"), Some(0)),
            vec![("genre".to_string(), "Drama".to_string())]
        );
        assert_eq!(
            catalog_extra_params(None, None, Some(-3)),
            Vec::<(String, String)>::new()
        );
        assert_eq!(
            catalog_extra_params(Some("x"), None, Some(2)),
            vec![
                ("search".to_string(), "x".to_string()),
                ("skip".to_string(), "2".to_string())
            ]
        );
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

#[cfg(test)]
mod step6_catalog_tests {
    //! Re-verification of catalog edge cases (phase 4 design
    //! step 6), mirroring commonTest
    //! `AddonManifestParserCatalogTest.kt`.

    use super::*;

    fn parse_catalogs(catalogs_json: &str) -> Vec<ruvio_models::AddonCatalog> {
        let payload = format!(
            r#"{{
              "id": "test.addon",
              "name": "Test",
              "version": "1.0.0",
              "resources": ["catalog"],
              "types": ["movie"],
              "catalogs": {catalogs_json}
            }}"#
        );
        parse_manifest_str("https://example.test/manifest.json", &payload)
            .unwrap()
            .catalogs
    }

    #[test]
    fn parses_showinhome_extrarequired_and_extra_defaults() {
        let catalogs = parse_catalogs(
            r#"[
              {
                "type": "movie", "id": "by-genre", "name": "By genre", "showInHome": true,
                "extra": [{ "name": "genre", "options": ["Action"], "isRequired": true, "default": "Action" }],
                "extraRequired": ["genre"]
              },
              {
                "type": "movie", "id": "by-year", "name": "By year", "showInHome": false,
                "extra": [{ "name": "year", "isRequired": true, "default": 2025 }]
              },
              {
                "type": "movie", "id": "plain", "name": "Plain",
                "extra": [
                  { "name": "genre", "default": " " },
                  { "name": "skip", "default": {"x": 1} },
                  { "name": "year", "default": false },
                  { "name": "rating", "default": null }
                ]
              }
            ]"#,
        );

        let by_genre = &catalogs[0];
        assert_eq!(by_genre.show_in_home, Some(true));
        assert_eq!(by_genre.extra_required, vec!["genre".to_string()]);
        assert_eq!(
            by_genre.extra[0].default_value.as_deref(),
            Some("Action")
        );

        let by_year = &catalogs[1];
        assert_eq!(by_year.show_in_home, Some(false));
        assert!(by_year.extra_required.is_empty());
        assert_eq!(by_year.extra[0].default_value.as_deref(), Some("2025"));

        let plain = &catalogs[2];
        assert_eq!(plain.show_in_home, None);
        assert!(plain.extra_required.is_empty());
        assert_eq!(
            plain
                .extra
                .iter()
                .map(|e| e.default_value.clone())
                .collect::<Vec<_>>(),
            vec![None, None, None, None]
        );
    }

    #[test]
    fn malformed_extrarequired_entries_are_ignored() {
        let catalogs = parse_catalogs(
            r#"[{ "type": "movie", "id": "odd", "name": "Odd",
                  "extraRequired": [{ "name": "genre" }, true, 1, null, "genre", " "] }]"#,
        );
        assert_eq!(catalogs[0].extra_required, vec!["genre".to_string()]);
    }

    #[test]
    fn non_object_behavior_hints_are_ignored() {
        for hints in ["null", "[]"] {
            let payload = format!(
                r#"{{
                  "id": "test.addon", "name": "Test", "version": "1.0.0",
                  "resources": ["stream"], "types": ["movie"], "behaviorHints": {hints}
                }}"#
            );
            let manifest =
                parse_manifest_str("https://example.test/manifest.json", &payload).unwrap();
            assert_eq!(
                manifest.behavior_hints,
                ruvio_models::AddonBehaviorHints::default()
            );
        }
    }
}
