//! URL validation/canonicalization for indexer endpoints and NZB links.
//! Ports `features/usenet/UsenetUrls.kt` acceptance rules on top of the
//! `url` crate (RFC 3986 resolution included): http/https only, valid host
//! and port, credentials tolerated only where the Kotlin code tolerates
//! them (links, not endpoints).

use anyhow::{anyhow, Result};
use regex::Regex;
use std::sync::OnceLock;

fn host_label_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\p{L}\p{N}_-]+$").unwrap())
}

fn ipv6_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9A-Fa-f:.]+(%[\w.]+)?$").unwrap())
}

/// Host name, IPv4, or bracketed IPv6.
pub fn is_valid_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.is_empty() || bare.len() > 253 {
        return false;
    }
    if bare.contains(':') {
        return ipv6_re().is_match(bare);
    }
    let fqdn = bare.strip_suffix('.').unwrap_or(bare);
    fqdn.split('.')
        .all(|label| !label.is_empty() && label.len() <= 63 && host_label_re().is_match(label))
}

/// Parse as http/https URL with valid host/port; None otherwise.
pub fn http_url_or_null(value: &str) -> Option<url::Url> {
    let text = http_link_or_null(value)?;
    let parsed = url::Url::parse(&text).ok()?;
    match parsed.scheme() {
        "http" | "https" => {}
        _ => return None,
    }
    let host = parsed.host_str()?;
    // url crate reports IPv6 without brackets.
    let host_check = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    if !is_valid_host(&host_check) {
        return None;
    }
    if let Some(port) = parsed.port() {
        if port == 0 {
            return None;
        }
    }
    Some(parsed)
}

/// Like `http_url_or_null` but returns canonical text and tolerates
/// credentials in the authority (NZB links carry them in query usually;
/// the authority check mirrors Kotlin).
pub fn http_link_or_null(value: &str) -> Option<String> {
    canonical_url(value.trim())
}

fn canonical_url(value: &str) -> Option<String> {
    // scheme://authority/path?query#fragment — scheme and host lowercase,
    // default port dropped, dot segments removed, empty path becomes "/".
    let Some((scheme, rest)) = value.split_once("://") else {
        return None;
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let (authority, path_query_frag) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    // Split fragment, then query.
    let (path_q, fragment) = match path_query_frag.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (path_query_frag, None),
    };
    let (path, query) = match path_q.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_q, None),
    };
    let path = if path.is_empty() { "/".to_string() } else { remove_dot_segments(path).replace('\\', "/") };
    let path = path
        .split('/')
        .map(encode_path_segment)
        .collect::<Vec<_>>()
        .join("/");
    let authority = canonical_authority(authority, &scheme)?;
    let mut out = format!("{scheme}://{authority}{path}");
    if let Some(q) = query {
        out.push('?');
        out.push_str(&encode_query(q));
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(&encode_fragment(f));
    }
    Some(out)
}

fn canonical_authority(authority: &str, scheme: &str) -> Option<String> {
    let at = authority.rfind('@');
    let (userinfo, host_and_port) = match at {
        Some(i) => (&authority[..=i], &authority[i + 1..]),
        None => ("", authority),
    };
    let (host, port) = if host_and_port.starts_with('[') {
        let close = host_and_port.find(']')?;
        let h = &host_and_port[..=close];
        let rest = &host_and_port[close + 1..];
        if rest.is_empty() {
            (h.to_string(), String::new())
        } else if let Some(p) = rest.strip_prefix(':') {
            (h.to_string(), p.to_string())
        } else {
            return None;
        }
    } else {
        match host_and_port.rfind(':') {
            Some(i) => (host_and_port[..i].to_string(), host_and_port[i + 1..].to_string()),
            None => (host_and_port.to_string(), String::new()),
        }
    };
    if !is_valid_host(&host) {
        return None;
    }
    if !port.is_empty() {
        let p: u32 = port.parse().ok()?;
        if !(1..=65535).contains(&p) {
            return None;
        }
    }
    let default_port = if scheme == "http" { "80" } else { "443" };
    let port_part = if port.is_empty() || port == default_port { String::new() } else { format!(":{port}") };
    Some(format!("{userinfo}{}{port_part}", host.to_ascii_lowercase()))
}

fn remove_dot_segments(path: &str) -> String {
    // Simplified RFC 3986 5.2.4 for absolute-ish paths.
    let mut out: Vec<&str> = Vec::new();
    let absolute = path.starts_with('/');
    for segment in path.split('/') {
        match segment {
            "." => {}
            ".." => {
                out.pop();
            }
            _ => out.push(segment),
        }
    }
    let mut joined = out.join("/");
    if absolute && !joined.starts_with('/') {
        joined = format!("/{joined}");
    }
    if path.ends_with("/.") || path.ends_with("/..") {
        if !joined.ends_with('/') {
            joined.push('/');
        }
    }
    if joined.is_empty() {
        "/".to_string()
    } else {
        joined
    }
}

fn needs_encode(c: char, in_query: bool) -> bool {
    if c < ' ' || c == '\u{7f}' || c > '\u{7f}' {
        return true;
    }
    if in_query {
        matches!(c, '"' | '<' | '>' | '\'')
    } else {
        matches!(c, '"' | '<' | '>' | '\'' | '^' | '`' | '{' | '}' | '|' | '\\')
    }
}

fn encode_part(part: &str, in_query: bool) -> String {
    if !part.chars().any(|c| needs_encode(c, in_query)) {
        return part.to_string();
    }
    let mut out = String::new();
    for c in part.chars() {
        if needs_encode(c, in_query) {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).as_bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn encode_path_segment(segment: &str) -> String {
    encode_part(segment, false)
}

fn encode_query(query: &str) -> String {
    encode_part(query, true)
}

fn encode_fragment(fragment: &str) -> String {
    // Kotlin encodes controls/non-ASCII/space/"<>' in fragments too.
    encode_part(fragment, true)
}

/// Resolve `reference` against `base` as RFC 3986 does (UsenetUrls.resolveLink).
pub fn resolve_link(base: &url::Url, reference: &str) -> Option<String> {
    let reference = reference.trim();
    // Absolute URL stands alone.
    if reference.contains("://") {
        return http_link_or_null(reference);
    }
    base.join(reference).ok().and_then(|u| http_link_or_null(u.as_str()))
}

/// Endpoint for an indexer: `[apiUrl]` with `[apiPath]` appended unless the
/// URL already ends with it; an empty path means the URL is the endpoint.
/// (UsenetIndexer.endpoint — see UsenetSources.kt.)
pub fn indexer_endpoint(api_url: &str, api_path: &str) -> Option<url::Url> {
    let base = http_url_or_null(api_url)?;
    let path = api_path.trim();
    if path.is_empty() {
        return Some(base);
    }
    let clean = path.trim_start_matches('/');
    let current = base.path().trim_end_matches('/');
    let joined_path = if current.ends_with(&format!("/{clean}")) || current == format!("/{clean}") {
        current.to_string()
    } else {
        format!("{current}/{clean}")
    };
    let mut endpoint = base.clone();
    endpoint.set_path(&joined_path);
    endpoint.set_query(None);
    endpoint.set_fragment(None);
    Some(endpoint)
}

pub fn percent_encode_component(value: &str) -> String {
    // encodeUrlComponent (UsenetSources.serverUrl): strict component encoding.
    let mut out = String::new();
    for b in value.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn ensure_http_url(value: &str) -> Result<url::Url> {
    http_url_or_null(value).ok_or_else(|| anyhow!("Invalid indexer endpoint"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_hosts() {
        assert!(is_valid_host("indexer.example.com"));
        assert!(is_valid_host("[::1]"));
        assert!(is_valid_host("192.168.1.1"));
        assert!(!is_valid_host(""));
        assert!(!is_valid_host("-bad host-"));
    }

    #[test]
    fn canonicalizes() {
        assert_eq!(
            http_link_or_null("HTTPS://Example.COM:443/a/../b?x=1").as_deref(),
            Some("https://example.com/b?x=1")
        );
        assert_eq!(http_link_or_null("ftp://example.com/x"), None);
        assert_eq!(http_url_or_null("not a url"), None);
    }

    #[test]
    fn endpoint_joining() {
        let ep = indexer_endpoint("https://idx.example", "/api").unwrap();
        assert_eq!(ep.as_str(), "https://idx.example/api");
        let ep2 = indexer_endpoint("https://idx.example/api", "/api").unwrap();
        assert_eq!(ep2.as_str(), "https://idx.example/api");
    }
}
