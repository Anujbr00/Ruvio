//! Minimal hardened XML reader for indexer answers.
//! Ports `features/usenet/UsenetXml.kt`: same acceptance rules — no DTDs or
//! entity declarations, well-formedness enforced, attribute/text decoding
//! with XML line-break normalization (&#10;/&#9; references stay literal).

use anyhow::{bail, Result};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub enum XmlNode {
    Element(UsenetXmlElement),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct UsenetXmlElement {
    /// Name as written, prefix included (`newznab:attr`).
    pub qualified_name: String,
    attributes: BTreeMap<String, String>,
    pub nodes: Vec<XmlNode>,
}

impl UsenetXmlElement {
    pub fn new(name: &str, attributes: BTreeMap<String, String>) -> Self {
        Self { qualified_name: name.to_string(), attributes, nodes: Vec::new() }
    }

    pub fn local_name(&self) -> &str {
        self.qualified_name.rsplit(':').next().unwrap_or(&self.qualified_name)
    }

    pub fn attribute(&self, name: &str) -> &str {
        self.attributes.get(name).map(|s| s.as_str()).unwrap_or("")
    }

    pub fn attributes(&self) -> &BTreeMap<String, String> {
        &self.attributes
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        append_text(self, &mut out);
        out
    }

    fn append_text(el: &UsenetXmlElement, out: &mut String) {
        for node in &el.nodes {
            match node {
                XmlNode::Element(child) => append_text(child, out),
                XmlNode::Text(text) => out.push_str(text),
            }
        }
    }

    /// Descendants named exactly as written (getElementsByTagName).
    pub fn elements_named<'a>(&'a self, name: &str) -> Vec<&'a UsenetXmlElement> {
        let mut out = Vec::new();
        collect(self, &mut |el| el.qualified_name == name, &mut out);
        out
    }

    /// Descendants with this local name in any namespace (getElementsByTagNameNS("*", name)).
    pub fn elements_locally_named<'a>(&'a self, name: &str) -> Vec<&'a UsenetXmlElement> {
        let mut out = Vec::new();
        collect(self, &mut |el| el.local_name() == name, &mut out);
        out
    }

    pub fn child_text(&self, tag: &str) -> Option<String> {
        self.nodes.iter().find_map(|n| match n {
            XmlNode::Element(el) if el.qualified_name == tag => Some(el.text_content()),
            _ => None,
        })
    }
}

fn collect<'a>(el: &'a UsenetXmlElement, keep: &mut dyn FnMut(&UsenetXmlElement) -> bool, out: &mut Vec<&'a UsenetXmlElement>) {
    for node in &el.nodes {
        if let XmlNode::Element(child) = node {
            if keep(child) {
                out.push(child);
            }
            collect(child, keep, out);
        }
    }
}

fn append_text(el: &UsenetXmlElement, out: &mut String) {
    for node in &el.nodes {
        match node {
            XmlNode::Element(child) => append_text(child, out),
            XmlNode::Text(text) => out.push_str(text),
        }
    }
}

pub fn parse(xml: &str) -> Result<UsenetXmlElement> {
    Reader::new(xml).document()
}

struct Reader<'a> {
    text: &'a [u8],
    source: &'a str,
    i: usize,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        let start = if text.starts_with('\u{FEFF}') { '\u{FEFF}'.len_utf8() } else { 0 };
        Self { text: &text.as_bytes()[start..], source: &text[start..], i: 0 }
    }

    fn starts_with(&self, pat: &str) -> bool {
        self.source[self.i..].starts_with(pat)
    }

    fn document(&mut self) -> Result<UsenetXmlElement> {
        let mut root: Option<UsenetXmlElement> = None;
        // Index-based stack: elements are moved into parents at close time
        // via a Vec stack of (name, attrs, nodes).
        #[allow(clippy::type_complexity)]
        let mut stack: Vec<(String, BTreeMap<String, String>, Vec<XmlNode>)> = Vec::new();
        while self.i < self.source.len() {
            if self.peek() != '<' {
                let end = self.source[self.i..].find('<').map(|p| self.i + p).unwrap_or(self.source.len());
                let chunk = decode(&self.source, self.i, end, false)?;
                if stack.is_empty() {
                    if !chunk.trim().is_empty() {
                        bail!("Text outside the root element");
                    }
                } else {
                    stack.last_mut().unwrap().2.push(XmlNode::Text(chunk));
                }
                self.i = end;
                continue;
            }
            if self.starts_with("<?") {
                self.after("?>")?;
            } else if self.starts_with("<!--") {
                self.after("-->")?;
            } else if self.starts_with("<![CDATA[") {
                if stack.is_empty() {
                    bail!("CDATA outside the root element");
                }
                let end = self.source[self.i + 9..]
                    .find("]]>")
                    .map(|p| self.i + 9 + p)
                    .ok_or_else(|| anyhow::anyhow!("Unterminated CDATA section"))?;
                let content = self.source[self.i + 9..end].replace("\r\n", "\n").replace('\r', "\n");
                stack.last_mut().unwrap().2.push(XmlNode::Text(content));
                self.i = end + 3;
            } else if self.starts_with("<!") {
                bail!("Document types are not accepted");
            } else if self.starts_with("</") {
                let end = self.source[self.i..]
                    .find('>')
                    .map(|p| self.i + p)
                    .ok_or_else(|| anyhow::anyhow!("Unterminated end tag"))?;
                let name = self.source[self.i + 2..end].trim().to_string();
                let (open_name, attrs, nodes) = stack.pop().ok_or_else(|| anyhow::anyhow!("Mismatched end tag"))?;
                if open_name != name {
                    bail!("Mismatched end tag");
                }
                let element = UsenetXmlElement { qualified_name: open_name, attributes: attrs, nodes };
                self.attach(element, &mut stack, &mut root);
                self.i = end + 1;
            } else {
                let (name, attrs, empty) = self.start_tag()?;
                if empty {
                    let element = UsenetXmlElement::new(&name, attrs);
                    self.attach(element, &mut stack, &mut root);
                } else {
                    stack.push((name, attrs, Vec::new()));
                }
            }
        }
        if !stack.is_empty() {
            bail!("Unclosed element");
        }
        root.ok_or_else(|| anyhow::anyhow!("No root element"))
    }

    fn attach(
        &self,
        element: UsenetXmlElement,
        stack: &mut Vec<(String, BTreeMap<String, String>, Vec<XmlNode>)>,
        root: &mut Option<UsenetXmlElement>,
    ) {
        match stack.last_mut() {
            Some((_, _, nodes)) => nodes.push(XmlNode::Element(element)),
            None => *root = Some(element),
        }
    }

    fn peek(&self) -> char {
        self.source[self.i..].chars().next().unwrap_or('\0')
    }

    fn after(&mut self, terminator: &str) -> Result<()> {
        let end = self.source[self.i..]
            .find(terminator)
            .map(|p| self.i + p)
            .ok_or_else(|| anyhow::anyhow!("Unterminated markup"))?;
        self.i = end + terminator.len();
        Ok(())
    }

    fn start_tag(&mut self) -> Result<(String, BTreeMap<String, String>, bool)> {
        self.i += 1; // '<'
        let name = self.name()?;
        let mut attributes = BTreeMap::new();
        loop {
            self.skip_space();
            if self.i >= self.source.len() {
                bail!("Unterminated start tag");
            }
            if self.starts_with("/>") {
                self.i += 2;
                return Ok((name, attributes, true));
            }
            if self.peek() == '>' {
                self.i += 1;
                return Ok((name, attributes, false));
            }
            let attribute = self.name()?;
            self.skip_space();
            if self.i >= self.source.len() || self.peek() != '=' {
                bail!("Attribute without a value");
            }
            self.i += 1;
            self.skip_space();
            if self.i >= self.source.len() || (self.peek() != '"' && self.peek() != '\'') {
                bail!("Unquoted attribute value");
            }
            let quote = self.peek();
            let value_start = self.i + 1;
            let end = self.source[value_start..]
                .find(quote)
                .map(|p| value_start + p)
                .ok_or_else(|| anyhow::anyhow!("Unterminated attribute value"))?;
            if let Some(lt) = self.source[value_start..end].find('<') {
                let _ = lt;
                bail!("Invalid attribute value");
            }
            attributes.insert(attribute, decode(&self.source, value_start, end, true)?);
            self.i = end + 1;
        }
    }

    fn name(&mut self) -> Result<String> {
        let start = self.i;
        while self.i < self.source.len() {
            let c = self.peek();
            if c.is_whitespace() || "/>=<\"'".contains(c) {
                break;
            }
            self.i += c.len_utf8();
        }
        if self.i == start {
            bail!("Missing name");
        }
        Ok(self.source[start..self.i].to_string())
    }

    fn skip_space(&mut self) {
        while self.i < self.source.len() && self.peek().is_whitespace() {
            self.i = self.peek_len() + self.i;
        }
    }

    fn peek_len(&self) -> usize {
        self.peek().len_utf8()
    }
}

/// Entity/line-break decoding (UsenetXml.decode port).
fn decode(text: &str, start: usize, end: usize, attribute: bool) -> Result<String> {
    let slice = &text[start..end];
    let has_amp = slice.contains('&');
    let has_cr = slice.contains('\r');
    let has_attr_break = attribute && (slice.contains('\n') || slice.contains('\t'));
    if !has_amp && !has_cr && !has_attr_break {
        return Ok(slice.to_string());
    }
    let mut out = String::with_capacity(slice.len());
    let mut chars: Vec<(usize, char)> = slice.char_indices().collect();
    chars.push((slice.len(), '\0'));
    let mut idx = 0usize;
    // Work on byte positions within the slice.
    while idx < slice.len() {
        let rel = idx;
        let c = slice[rel..].chars().next().unwrap();
        if c == '\r' {
            out.push(if attribute { ' ' } else { '\n' });
            idx += 1;
            if idx < slice.len() && slice[idx..].starts_with('\n') {
                idx += 1;
            }
            continue;
        }
        if c != '&' {
            out.push(if attribute && (c == '\n' || c == '\t') { ' ' } else { c });
            idx += c.len_utf8();
            continue;
        }
        let Some(semi_rel) = slice[idx..].find(';') else {
            bail!("Unterminated entity reference");
        };
        let semi = idx + semi_rel;
        if semi >= slice.len() {
            bail!("Unterminated entity reference");
        }
        let entity = &slice[idx + 1..semi];
        if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
            let cp = i64::from_str_radix(hex, 16).map_err(|_| anyhow::anyhow!("Invalid character reference"))?;
            append_code_point(&mut out, cp)?;
        } else if let Some(dec) = entity.strip_prefix('#') {
            let cp: i64 = dec.parse().map_err(|_| anyhow::anyhow!("Invalid character reference"))?;
            append_code_point(&mut out, cp)?;
        } else {
            out.push(match entity {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => bail!("Undefined entity"),
            });
        }
        idx = semi + 1;
    }
    Ok(out)
}

fn append_code_point(out: &mut String, code_point: i64) -> Result<()> {
    if !(1..=0x10FFFF).contains(&code_point) || (0xD800..=0xDFFF).contains(&code_point) {
        bail!("Invalid character reference");
    }
    out.push(char::from_u32(code_point as u32).ok_or_else(|| anyhow::anyhow!("Invalid character reference"))?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rss_with_namespaced_attrs() {
        let xml = r#"<rss version="2.0" xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><item><title>Film &amp; More</title><enclosure url="https://idx.example/getnzb/1" type="application/x-nzb"/><newznab:attr name="size" value="123"/></item></channel></rss>"#;
        let root = parse(xml).unwrap();
        assert_eq!(root.local_name(), "rss");
        let items = root.elements_named("item");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].elements_named("title")[0].text_content(), "Film & More");
        let attrs = items[0].elements_locally_named("attr");
        assert_eq!(attrs[0].attribute("value"), "123");
    }

    #[test]
    fn rejects_doctype() {
        assert!(parse("<!DOCTYPE rss><rss/>").is_err());
    }

    #[test]
    fn cdata_and_entities() {
        let root = parse("<a><![CDATA[x < y]]> &#65;&#x42;</a>").unwrap();
        assert_eq!(root.text_content(), "x < y AB");
    }
}
