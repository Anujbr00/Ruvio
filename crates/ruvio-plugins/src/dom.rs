//! DOM / cheerio bridge (DomBridge.kt port).
//!
//! Kotlin uses Ksoup (jsoup-style) behind `__cheerio_*` host functions and a
//! JS cheerio-shaped wrapper. The Rust port uses the **`scraper`** crate
//! (html5ever + selectors) behind the exact same host-function names, so
//! scraper JS is unchanged. Without the `dom` feature, stub implementations
//! return empty results (cheerio calls degrade to empty wrappers instead of
//! throwing).
//!
//! Element identity: Ksoup caches live `Element` objects. Here elements are
//! addressed by their path of element-child indices from the root element,
//! re-resolved on every call — semantically equivalent for the read-only
//! queries scrapers make (select/find/text/html/attr/next/prev).

use std::collections::{HashMap, VecDeque};

pub const MAX_CACHED_DOCUMENTS: usize = 8;

#[cfg(feature = "dom")]
mod inner {
    use super::MAX_CACHED_DOCUMENTS;
    use scraper::{ElementRef, Html, Selector};
    use std::collections::{HashMap, VecDeque};
    use std::sync::atomic::{AtomicU64, Ordering};

    pub struct DomBridge {
        docs: HashMap<String, Html>,
        order: VecDeque<String>,
        elements: HashMap<String, (String, Vec<usize>)>, // element_id -> (doc_id, path)
        counter: AtomicU64,
    }

    impl Default for DomBridge {
        fn default() -> Self {
            Self::new()
        }
    }

    impl DomBridge {
        pub fn new() -> Self {
            Self {
                docs: HashMap::new(),
                order: VecDeque::new(),
                elements: HashMap::new(),
                counter: AtomicU64::new(0),
            }
        }

        pub fn clear(&mut self) {
            self.docs.clear();
            self.order.clear();
            self.elements.clear();
        }

        pub fn load(&mut self, html: &str) -> String {
            let n = self.counter.fetch_add(1, Ordering::Relaxed);
            let doc_id = format!("doc_{}_{}", n, (n.wrapping_mul(2654435761)) % 1_000_000_000);
            self.docs.insert(doc_id.clone(), Html::parse_document(html));
            self.order.push_back(doc_id.clone());
            self.evict_oldest();
            doc_id
        }

        fn evict_oldest(&mut self) {
            while self.order.len() > MAX_CACHED_DOCUMENTS {
                if let Some(evicted) = self.order.pop_front() {
                    self.docs.remove(&evicted);
                    self.elements.retain(|_, (d, _)| d != &evicted);
                    let _ = &evicted;
                } else {
                    break;
                }
            }
        }

        fn register(&mut self, doc_id: &str, kind: &str, el: ElementRef) -> String {
            let path = element_path(el);
            self.register_path(doc_id, kind, path)
        }

        fn register_path(&mut self, doc_id: &str, kind: &str, path: Vec<usize>) -> String {
            let id = format!("{}:{}:{}", doc_id, kind, path.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("-"));
            self.elements.insert(id.clone(), (doc_id.to_string(), path));
            id
        }

        fn resolve(&self, element_id: &str) -> Option<(String, ElementRef<'_>)> {
            let (doc_id, path) = self.elements.get(element_id)?;
            let doc = self.docs.get(doc_id)?;
            let el = resolve_path(doc, path)?;
            Some((doc_id.clone(), el))
        }

        /// `__cheerio_select(doc_id, selector) -> "[\"id\",...]"`
        pub fn select_json(&mut self, doc_id: &str, selector: &str) -> String {
            let paths: Vec<Vec<usize>> = {
                let Some(doc) = self.docs.get(doc_id) else { return "[]".to_string() };
                let els: Vec<ElementRef> = query_all(doc, selector);
                els.iter().map(|el| element_path(*el)).collect()
            };
            let ids: Vec<String> = paths.into_iter().map(|p| self.register_path(doc_id, "sel", p)).collect();
            ids_json(&ids)
        }

        /// `__cheerio_find(doc_id, element_id, selector) -> "[\"id\",...]"`
        pub fn find_json(&mut self, doc_id: &str, element_id: &str, selector: &str) -> String {
            let paths: Vec<Vec<usize>> = {
                let Some((_, root)) = self.resolve(element_id) else { return "[]".to_string() };
                let els: Vec<ElementRef> = query_descendants(root, selector);
                els.iter().map(|el| element_path(*el)).collect()
            };
            let ids: Vec<String> = paths.into_iter().map(|p| self.register_path(doc_id, "find", p)).collect();
            ids_json(&ids)
        }

        /// `__cheerio_text(doc_id, "id1,id2")` — joined with a single space.
        pub fn text_of(&self, _doc_id: &str, element_ids_csv: &str) -> String {
            let mut parts: Vec<String> = Vec::new();
            for id in element_ids_csv.split(',').filter(|s| !s.is_empty()) {
                if let Some((_, el)) = self.resolve(id) {
                    let t = el.text().collect::<Vec<_>>().join(" ");
                    let collapsed = t.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !collapsed.is_empty() {
                        parts.push(collapsed);
                    }
                }
            }
            parts.join(" ")
        }

        /// `__cheerio_html(doc_id, element_id_or_empty)`
        pub fn html_of(&self, doc_id: &str, element_id: &str) -> String {
            if element_id.is_empty() {
                let Some(doc) = self.docs.get(doc_id) else { return String::new() };
                return format!("<html>{}</html>", doc.root_element().inner_html());
            }
            match self.resolve(element_id) {
                Some((_, el)) => el.inner_html(),
                None => String::new(),
            }
        }

        /// `__cheerio_inner_html(doc_id, element_id)`
        pub fn inner_html_of(&self, _doc_id: &str, element_id: &str) -> String {
            match self.resolve(element_id) {
                Some((_, el)) => el.inner_html(),
                None => String::new(),
            }
        }

        /// `__cheerio_attr(doc_id, element_id, name)` — "__UNDEFINED__" when absent.
        pub fn attr_of(&self, _doc_id: &str, element_id: &str, name: &str) -> String {
            match self.resolve(element_id) {
                Some((_, el)) => el.value().attr(name).unwrap_or("__UNDEFINED__").to_string(),
                None => "__UNDEFINED__".to_string(),
            }
        }

        /// `__cheerio_next(doc_id, element_id)` — "__NONE__" when no sibling.
        pub fn next_id(&mut self, doc_id: &str, element_id: &str) -> String {
            let path: Option<Vec<usize>> = {
                let Some((_, el)) = self.resolve(element_id) else { return "__NONE__".to_string() };
                next_element_sibling(el).map(element_path)
            };
            match path {
                Some(p) => self.register_path(doc_id, "next", p),
                None => "__NONE__".to_string(),
            }
        }

        /// `__cheerio_prev(doc_id, element_id)`
        pub fn prev_id(&mut self, doc_id: &str, element_id: &str) -> String {
            let path: Option<Vec<usize>> = {
                let Some((_, el)) = self.resolve(element_id) else { return "__NONE__".to_string() };
                prev_element_sibling(el).map(element_path)
            };
            match path {
                Some(p) => self.register_path(doc_id, "prev", p),
                None => "__NONE__".to_string(),
            }
        }
    }

    fn ids_json(ids: &[String]) -> String {
        let escaped: Vec<String> = ids.iter().map(|i| format!("\"{}\"", i.replace('\\', "\\\\").replace('"', "\\\""))).collect();
        format!("[{}]", escaped.join(","))
    }

    fn element_path(el: ElementRef) -> Vec<usize> {
        let mut path = Vec::new();
        let mut current = el;
        loop {
            let Some(parent) = current.parent() else { break };
            // Index among element children of the parent.
            let mut idx = 0usize;
            let mut found = None;
            for child in parent.children() {
                if let Some(child_el) = ElementRef::wrap(child) {
                    if child_el.id() == current.id() {
                        found = Some(idx);
                        break;
                    }
                    idx += 1;
                }
            }
            let Some(i) = found else { break };
            path.push(i);
            match ElementRef::wrap(parent) {
                Some(parent_el) => current = parent_el,
                None => break,
            }
        }
        path.reverse();
        path
    }

    fn resolve_path<'a>(doc: &'a Html, path: &[usize]) -> Option<ElementRef<'a>> {
        let mut current = doc.root_element();
        // Path[0] is the index of <html> among document element children (0).
        for &idx in path.iter().skip(1) {
            current = current.children().filter_map(ElementRef::wrap).nth(idx)?;
        }
        Some(current)
    }

    fn next_element_sibling(el: ElementRef) -> Option<ElementRef<'_>> {
        let mut node = el.next_sibling()?;
        loop {
            if let Some(found) = ElementRef::wrap(node) {
                return Some(found);
            }
            node = node.next_sibling()?;
        }
    }

    fn prev_element_sibling(el: ElementRef) -> Option<ElementRef<'_>> {
        let mut node = el.prev_sibling()?;
        loop {
            if let Some(found) = ElementRef::wrap(node) {
                return Some(found);
            }
            node = node.prev_sibling()?;
        }
    }

    /// Strip jQuery `:contains(text)` pseudos (unsupported by the selectors
    /// crate) and return the needles to AND-filter on.
    fn strip_contains(selector: &str) -> (String, Vec<String>) {
        let mut out = String::new();
        let mut needles = Vec::new();
        let mut rest = selector;
        while let Some(idx) = rest.find(":contains(") {
            out.push_str(&rest[..idx]);
            let after = &rest[idx + ":contains(".len()..];
            match after.find(')') {
                Some(end) => {
                    let inner = after[..end].trim().trim_matches('"').trim_matches('\'');
                    needles.push(inner.to_string());
                    rest = &after[end + 1..];
                }
                None => {
                    rest = after;
                    break;
                }
            }
        }
        out.push_str(rest);
        let cleaned = out.trim().to_string();
        let cleaned = if cleaned.is_empty() { "*".to_string() } else { cleaned };
        (cleaned, needles)
    }

    fn text_contains(el: ElementRef, needles: &[String]) -> bool {
        if needles.is_empty() {
            return true;
        }
        let text: String = el.text().collect::<Vec<_>>().join(" ");
        needles.iter().all(|n| text.contains(n.as_str()))
    }

    fn query_all<'a>(doc: &'a Html, selector: &str) -> Vec<ElementRef<'a>> {
        let (cleaned, needles) = strip_contains(selector);
        let Ok(sel) = Selector::parse(&cleaned) else { return Vec::new() };
        doc.select(&sel).filter(|el| text_contains(*el, &needles)).collect()
    }

    fn query_descendants<'a>(root: ElementRef<'a>, selector: &str) -> Vec<ElementRef<'a>> {
        let (cleaned, needles) = strip_contains(selector);
        let Ok(sel) = Selector::parse(&cleaned) else { return Vec::new() };
        root.select(&sel).filter(|el| text_contains(*el, &needles)).collect()
    }
}

#[cfg(feature = "dom")]
pub use inner::DomBridge;

#[cfg(not(feature = "dom"))]
pub struct DomBridge;

#[cfg(not(feature = "dom"))]
impl DomBridge {
    pub fn new() -> Self {
        Self
    }
    pub fn clear(&mut self) {}
    pub fn load(&mut self, _html: &str) -> String {
        "doc_stub".to_string()
    }
    pub fn select_json(&mut self, _doc_id: &str, _selector: &str) -> String {
        "[]".to_string()
    }
    pub fn find_json(&mut self, _doc_id: &str, _element_id: &str, _selector: &str) -> String {
        "[]".to_string()
    }
    pub fn text_of(&self, _doc_id: &str, _element_ids_csv: &str) -> String {
        String::new()
    }
    pub fn html_of(&self, _doc_id: &str, _element_id: &str) -> String {
        String::new()
    }
    pub fn inner_html_of(&self, _doc_id: &str, _element_id: &str) -> String {
        String::new()
    }
    pub fn attr_of(&self, _doc_id: &str, _element_id: &str, _name: &str) -> String {
        "__UNDEFINED__".to_string()
    }
    pub fn next_id(&mut self, _doc_id: &str, _element_id: &str) -> String {
        "__NONE__".to_string()
    }
    pub fn prev_id(&mut self, _doc_id: &str, _element_id: &str) -> String {
        "__NONE__".to_string()
    }
}

/// JS wrapper mirroring Kotlin's `cheerioPolyfill()` + `requirePolyfill()`:
/// `cheerio.load(html)` returns a `$` function supporting
/// find/text/html/attr/eq/first/last/next/prev/map/filter/children/toArray.
pub const CHEERIO_JS: &str = r####"var cheerio = {
    load: function(html) {
        var docId = __cheerio_load(html);
        var $ = function(selector, context) {
            if (selector && selector._elementIds) return selector;
            if (context && context._elementIds && context._elementIds.length > 0) {
                var allIds = [];
                for (var i = 0; i < context._elementIds.length; i++) {
                    var childIdsJson = __cheerio_find(docId, context._elementIds[i], selector);
                    var childIds = JSON.parse(childIdsJson);
                    allIds = allIds.concat(childIds);
                }
                return createCheerioWrapperFromIds(docId, allIds);
            }
            return createCheerioWrapper(docId, selector);
        };
        $.html = function(el) {
            if (el && el._elementIds && el._elementIds.length > 0) {
                return __cheerio_html(docId, el._elementIds[0]);
            }
            return __cheerio_html(docId, '');
        };
        return $;
    }
};

function createCheerioWrapper(docId, selector) {
    var elementIds;
    if (typeof selector === 'string') {
        var idsJson = __cheerio_select(docId, selector);
        elementIds = JSON.parse(idsJson);
    } else {
        elementIds = [];
    }
    return createCheerioWrapperFromIds(docId, elementIds);
}

function createCheerioWrapperFromIds(docId, ids) {
    var wrapper = {
        _docId: docId,
        _elementIds: ids,
        length: ids.length,
        each: function(callback) {
            for (var i = 0; i < ids.length; i++) {
                var elWrapper = createCheerioWrapperFromIds(docId, [ids[i]]);
                callback.call(elWrapper, i, elWrapper);
            }
            return wrapper;
        },
        find: function(sel) {
            var allIds = [];
            for (var i = 0; i < ids.length; i++) {
                var childIdsJson = __cheerio_find(docId, ids[i], sel);
                var childIds = JSON.parse(childIdsJson);
                allIds = allIds.concat(childIds);
            }
            return createCheerioWrapperFromIds(docId, allIds);
        },
        text: function() {
            if (ids.length === 0) return '';
            return __cheerio_text(docId, ids.join(','));
        },
        html: function() {
            if (ids.length === 0) return '';
            return __cheerio_inner_html(docId, ids[0]);
        },
        attr: function(name) {
            if (ids.length === 0) return undefined;
            var val = __cheerio_attr(docId, ids[0], name);
            return val === '__UNDEFINED__' ? undefined : val;
        },
        first: function() { return createCheerioWrapperFromIds(docId, ids.length > 0 ? [ids[0]] : []); },
        last: function() { return createCheerioWrapperFromIds(docId, ids.length > 0 ? [ids[ids.length - 1]] : []); },
        next: function() {
            var nextIds = [];
            for (var i = 0; i < ids.length; i++) {
                var nextId = __cheerio_next(docId, ids[i]);
                if (nextId && nextId !== '__NONE__') nextIds.push(nextId);
            }
            return createCheerioWrapperFromIds(docId, nextIds);
        },
        prev: function() {
            var prevIds = [];
            for (var i = 0; i < ids.length; i++) {
                var prevId = __cheerio_prev(docId, ids[i]);
                if (prevId && prevId !== '__NONE__') prevIds.push(prevId);
            }
            return createCheerioWrapperFromIds(docId, prevIds);
        },
        eq: function(index) {
            if (index >= 0 && index < ids.length) return createCheerioWrapperFromIds(docId, [ids[index]]);
            return createCheerioWrapperFromIds(docId, []);
        },
        get: function(index) {
            if (typeof index === 'number') {
                if (index >= 0 && index < ids.length) return createCheerioWrapperFromIds(docId, [ids[index]]);
                return undefined;
            }
            return ids.map(function(id) { return createCheerioWrapperFromIds(docId, [id]); });
        },
        map: function(callback) {
            var results = [];
            for (var i = 0; i < ids.length; i++) {
                var elWrapper = createCheerioWrapperFromIds(docId, [ids[i]]);
                var result = callback.call(elWrapper, i, elWrapper);
                if (result !== undefined && result !== null) results.push(result);
            }
            return {
                length: results.length,
                get: function(index) { return typeof index === 'number' ? results[index] : results; },
                toArray: function() { return results; }
            };
        },
        filter: function(selectorOrCallback) {
            if (typeof selectorOrCallback === 'function') {
                var filteredIds = [];
                for (var i = 0; i < ids.length; i++) {
                    var elWrapper = createCheerioWrapperFromIds(docId, [ids[i]]);
                    var result = selectorOrCallback.call(elWrapper, i, elWrapper);
                    if (result) filteredIds.push(ids[i]);
                }
                return createCheerioWrapperFromIds(docId, filteredIds);
            }
            return wrapper;
        },
        children: function(sel) { return this.find(sel || '*'); },
        parent: function() { return createCheerioWrapperFromIds(docId, []); },
        toArray: function() { return ids.map(function(id) { return createCheerioWrapperFromIds(docId, [id]); }); }
    };
    return wrapper;
}
    
var require = function(moduleName) {
    if (moduleName === 'cheerio' || moduleName === 'cheerio-without-node-native' || moduleName === 'react-native-cheerio') {
        return cheerio;
    }
    if (moduleName === 'crypto-js') {
        return CryptoJS;
    }
    throw new Error("Module '" + moduleName + "' is not available");
};
    "####;
