//! Stream template engine. Ports `DebridStreamTemplateEngine.kt`
//! (Phase 5 step 5) semantics-for-semantics: `{field::op[true||false]}`
//! conditionals, `::`-chained transforms, quote-aware scanning.
//!
//! Differences from Kotlin that cannot be observed through the
//! formatter's value map: none known — `TemplateValue` covers every
//! shape `buildValues` produces (text, ints, bools, string/int lists,
//! byte counts). Floating-point values render via Rust's `Display`
//! where Kotlin uses `Double.toString`; the formatter never puts a
//! `Double` in the map.

use std::collections::BTreeMap;

/// A value a template token can expand to (Kotlin `Any?`).
#[derive(Debug, Clone, PartialEq)]
pub enum TemplateValue {
    Null,
    Text(String),
    Int(i64),
    Double(f64),
    Bool(bool),
    List(Vec<TemplateValue>),
    /// Kotlin `DebridTemplateBytes` wrapper: truthiness/numeric
    /// comparisons see the raw count; plain rendering formats it.
    Bytes(i64),
}

impl TemplateValue {
    pub fn text(s: impl Into<String>) -> Self {
        TemplateValue::Text(s.into())
    }
    pub fn opt_text(s: Option<impl Into<String>>) -> Self {
        match s {
            Some(v) => TemplateValue::Text(v.into()),
            None => TemplateValue::Null,
        }
    }
    pub fn opt_int(v: Option<i64>) -> Self {
        match v {
            Some(i) => TemplateValue::Int(i),
            None => TemplateValue::Null,
        }
    }
    pub fn string_list(items: Vec<String>) -> Self {
        TemplateValue::List(items.into_iter().map(TemplateValue::Text).collect())
    }
    pub fn int_list(items: Vec<i64>) -> Self {
        TemplateValue::List(items.into_iter().map(TemplateValue::Int).collect())
    }
    pub fn opt_bytes(v: Option<i64>) -> Self {
        match v {
            Some(i) => TemplateValue::Bytes(i),
            None => TemplateValue::Null,
        }
    }
}

pub type TemplateValues = BTreeMap<String, TemplateValue>;

/// Ports `DebridStreamTemplateEngine.render`.
pub fn render(template: &str, values: &TemplateValues) -> String {
    if template.is_empty() {
        return String::new();
    }
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut index = 0usize;
    while index < template.len() {
        let start = match find_char_from(bytes, b'{', index) {
            Some(s) => s,
            None => {
                out.push_str(&template[index..]);
                break;
            }
        };
        out.push_str(&template[index..start]);
        let end = match find_placeholder_end(template, start + 1) {
            Some(e) => e,
            None => {
                out.push_str(&template[start..]);
                break;
            }
        };
        let expression = &template[start + 1..end];
        out.push_str(&render_expression(expression, values));
        index = end + 1;
    }
    out
}

fn find_char_from(bytes: &[u8], target: u8, from: usize) -> Option<usize> {
    (from..bytes.len()).find(|&i| bytes[i] == target)
}

fn render_expression(expression: &str, values: &TemplateValues) -> String {
    if let Some(bracket) = find_top_level_char(expression, b'[') {
        if expression.ends_with(']') {
            let condition = &expression[..bracket];
            let inner = &expression[bracket + 1..expression.len() - 1];
            let (first, second) = parse_branches(inner);
            let selected = if evaluate_condition(condition, values) {
                first
            } else {
                second
            };
            return render(&selected, values);
        }
    }

    let tokens = split_ops(expression);
    if tokens.is_empty() {
        return String::new();
    }
    let mut value = values.get(&tokens[0]).cloned().unwrap_or(TemplateValue::Null);
    for op in &tokens[1..] {
        value = apply_transform(&value, op);
    }
    value_to_text(&value)
}

fn evaluate_condition(expression: &str, values: &TemplateValues) -> bool {
    let tokens: Vec<String> = split_ops(expression)
        .into_iter()
        .filter(|t| !t.trim().is_empty())
        .collect();
    if tokens.is_empty() {
        return false;
    }
    let mut groups: Vec<Vec<bool>> = Vec::new();
    let mut current_group: Vec<bool> = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        match tokens[index].as_str() {
            "or" => {
                groups.push(std::mem::take(&mut current_group));
                index += 1;
            }
            "and" => {
                index += 1;
            }
            _ => {
                let field = tokens[index].clone();
                index += 1;
                let mut ops: Vec<String> = Vec::new();
                while index < tokens.len()
                    && tokens[index] != "and"
                    && tokens[index] != "or"
                    && !is_field_path(&tokens[index])
                {
                    ops.push(tokens[index].clone());
                    index += 1;
                }
                let value = values.get(&field);
                current_group.push(evaluate_single_condition(value, &ops));
            }
        }
    }
    groups.push(current_group);
    groups
        .iter()
        .any(|g| !g.is_empty() && g.iter().all(|v| *v))
}

fn evaluate_single_condition(value: Option<&TemplateValue>, ops: &[String]) -> bool {
    let null = TemplateValue::Null;
    let value = value.unwrap_or(&null);
    if ops.is_empty() {
        return is_truthy(value);
    }
    let mut result = false;
    let mut has_result = false;
    for op in ops {
        if op == "exists" {
            result = exists(value);
            has_result = true;
        } else if op == "istrue" {
            result = if has_result {
                result
            } else {
                as_bool(value) == Some(true)
            };
            has_result = true;
        } else if op == "isfalse" {
            result = if has_result {
                !result
            } else {
                as_bool(value) == Some(false)
            };
            has_result = true;
        } else if let Some(t) = op.strip_prefix("~=") {
            result = contains_text(value, t.trim());
            has_result = true;
        } else if let Some(t) = op.strip_prefix('~') {
            result = contains_text(value, t.trim());
            has_result = true;
        } else if let Some(t) = op.strip_prefix('=') {
            result = equals_text(value, t.trim());
            has_result = true;
        } else if let Some(t) = op.strip_prefix(">=") {
            result = compare_number(value, t, |l, r| l >= r);
            has_result = true;
        } else if let Some(t) = op.strip_prefix("<=") {
            result = compare_number(value, t, |l, r| l <= r);
            has_result = true;
        } else if let Some(t) = op.strip_prefix('>') {
            result = compare_number(value, t, |l, r| l > r);
            has_result = true;
        } else if let Some(t) = op.strip_prefix('<') {
            result = compare_number(value, t, |l, r| l < r);
            has_result = true;
        }
    }
    result
}

fn apply_transform(value: &TemplateValue, op: &str) -> TemplateValue {
    if op == "title" {
        TemplateValue::Text(title_cased(&value_to_text(value)))
    } else if op == "lower" {
        TemplateValue::Text(value_to_text(value).to_lowercase())
    } else if op == "upper" {
        TemplateValue::Text(value_to_text(value).to_uppercase())
    } else if op == "bytes" {
        TemplateValue::Text(
            as_number(value)
                .map(format_bytes)
                .unwrap_or_default(),
        )
    } else if op == "time" {
        TemplateValue::Text(
            as_number(value)
                .map(format_time)
                .unwrap_or_default(),
        )
    } else if op.starts_with("join(") {
        let separator = parse_args(op).into_iter().next().unwrap_or_else(|| ", ".to_string());
        match value {
            TemplateValue::List(items) => TemplateValue::Text(
                items
                    .iter()
                    .map(value_to_text)
                    .filter(|t| !t.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(&separator),
            ),
            _ => TemplateValue::Text(value_to_text(value)),
        }
    } else if op.starts_with("replace(") {
        let args = parse_args(op);
        if args.len() < 2 {
            TemplateValue::Text(value_to_text(value))
        } else {
            TemplateValue::Text(value_to_text(value).replace(&args[0], &args[1]))
        }
    } else {
        value.clone()
    }
}

/// Byte index of the `}` closing a placeholder starting after `start`,
/// quote-aware (Kotlin `findPlaceholderEnd`).
fn find_placeholder_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = start;
    while index < text.len() {
        let c = bytes[index];
        if let Some(q) = quote {
            if c == q && (index == 0 || bytes[index - 1] != b'\\') {
                quote = None;
            }
        } else {
            match c {
                b'\'' | b'"' => quote = Some(c),
                b'}' => return Some(index),
                _ => {}
            }
        }
        index += 1;
    }
    None
}

fn find_top_level_char(text: &str, target: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0i32;
    for (index, &c) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if c == q && (index == 0 || bytes[index - 1] != b'\\') {
                quote = None;
            }
            continue;
        }
        match c {
            b'\'' | b'"' => quote = Some(c),
            b'(' => paren_depth += 1,
            b')' => paren_depth = (paren_depth - 1).max(0),
            c if c == target => {
                if paren_depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits on top-level `::` (quote/paren aware), trims tokens, drops
/// empties (Kotlin `splitOps`).
fn split_ops(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut tokens: Vec<String> = Vec::new();
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0i32;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < text.len() {
        let c = bytes[index];
        if let Some(q) = quote {
            if c == q && (index == 0 || bytes[index - 1] != b'\\') {
                quote = None;
            }
            index += 1;
            continue;
        }
        match c {
            b'\'' | b'"' => quote = Some(c),
            b'(' => paren_depth += 1,
            b')' => paren_depth = (paren_depth - 1).max(0),
            b':' => {
                if paren_depth == 0 && bytes.get(index + 1) == Some(&b':') {
                    tokens.push(text[start..index].trim().to_string());
                    index += 2;
                    start = index;
                    continue;
                }
            }
            _ => {}
        }
        index += 1;
    }
    tokens.push(text[start..].trim().to_string());
    tokens.into_iter().filter(|t| !t.is_empty()).collect()
}

fn parse_branches(text: &str) -> (String, String) {
    match find_branch_separator(text) {
        None => (parse_quoted(text), String::new()),
        Some(split) => (
            parse_quoted(&text[..split]),
            parse_quoted(&text[split + 2..]),
        ),
    }
}

/// Index of the first top-level `||` (Kotlin `findBranchSeparator`).
fn find_branch_separator(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    for (index, &c) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if c == q && (index == 0 || bytes[index - 1] != b'\\') {
                quote = None;
            }
            continue;
        }
        match c {
            b'\'' | b'"' => quote = Some(c),
            b'|' if bytes.get(index + 1) == Some(&b'|') => return Some(index),
            _ => {}
        }
    }
    None
}

fn parse_args(op: &str) -> Vec<String> {
    let Some(start) = op.find('(') else {
        return Vec::new();
    };
    let Some(end) = op.rfind(')') else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    let body = &op[start + 1..end];
    let bytes = body.as_bytes();
    let mut args: Vec<String> = Vec::new();
    let mut quote: Option<u8> = None;
    let mut arg_start = 0usize;
    for (index, &c) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if c == q && (index == 0 || bytes[index - 1] != b'\\') {
                quote = None;
            }
            continue;
        }
        match c {
            b'\'' | b'"' => quote = Some(c),
            b',' => {
                args.push(parse_quoted(&body[arg_start..index]));
                arg_start = index + 1;
            }
            _ => {}
        }
    }
    args.push(parse_quoted(&body[arg_start..]));
    args
}

/// Kotlin `parseQuoted`: trim, strip one matching quote pair, then
/// sequential unescapes `\n`, `\"`, `\'`, `\\` (order matters).
fn parse_quoted(raw: &str) -> String {
    let trimmed = raw.trim();
    let unquoted = if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    unquoted
        .replace("\\n", "\n")
        .replace("\\\"", "\"")
        .replace("\\'", "'")
        .replace("\\\\", "\\")
}

fn is_field_path(token: &str) -> bool {
    token.starts_with("stream.") || token.starts_with("service.") || token.starts_with("addon.")
}

fn exists(value: &TemplateValue) -> bool {
    match value {
        TemplateValue::Null => false,
        TemplateValue::Text(s) => !s.trim().is_empty(),
        TemplateValue::List(items) => !items.is_empty(),
        _ => true,
    }
}

fn is_truthy(value: &TemplateValue) -> bool {
    match value {
        TemplateValue::Bool(b) => *b,
        TemplateValue::Bytes(v) => *v != 0,
        TemplateValue::Int(v) => *v != 0,
        TemplateValue::Double(v) => *v != 0.0,
        _ => exists(value),
    }
}

fn as_bool(value: &TemplateValue) -> Option<bool> {
    match value {
        TemplateValue::Bool(b) => Some(*b),
        TemplateValue::Text(s) => {
            if s.eq_ignore_ascii_case("true") {
                Some(true)
            } else if s.eq_ignore_ascii_case("false") {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn as_number(value: &TemplateValue) -> Option<f64> {
    match value {
        TemplateValue::Int(v) => Some(*v as f64),
        TemplateValue::Double(v) => Some(*v),
        TemplateValue::Bytes(v) => Some(*v as f64),
        TemplateValue::Text(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn compare_number(value: &TemplateValue, raw_target: &str, compare: impl Fn(f64, f64) -> bool) -> bool {
    let Some(left) = as_number(value) else {
        return false;
    };
    let Ok(right) = raw_target.trim().parse::<f64>() else {
        return false;
    };
    compare(left, right)
}

fn equals_text(value: &TemplateValue, target: &str) -> bool {
    match value {
        TemplateValue::List(items) => items
            .iter()
            .any(|it| value_to_text(it).trim().to_lowercase() == target.to_lowercase()),
        _ => value_to_text(value).trim().to_lowercase() == target.to_lowercase(),
    }
}

fn contains_text(value: &TemplateValue, target: &str) -> bool {
    match value {
        TemplateValue::List(items) => items
            .iter()
            .any(|it| value_to_text(it).to_lowercase().contains(&target.to_lowercase())),
        _ => value_to_text(value).to_lowercase().contains(&target.to_lowercase()),
    }
}

fn value_to_text(value: &TemplateValue) -> String {
    match value {
        TemplateValue::Null => String::new(),
        TemplateValue::Text(s) => s.clone(),
        TemplateValue::Int(v) => v.to_string(),
        TemplateValue::Double(v) => {
            if v % 1.0 == 0.0 {
                format!("{}", *v as i64)
            } else {
                format!("{v}")
            }
        }
        TemplateValue::Bool(b) => b.to_string(),
        TemplateValue::Bytes(v) => format_bytes(*v as f64),
        TemplateValue::List(items) => items
            .iter()
            .map(value_to_text)
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// Kotlin `String.titleCased`: split on `\s+` (ASCII whitespace),
/// lowercase each word, titlecase its first char when lowercase.
fn title_cased(input: &str) -> String {
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r');
    // Java Regex.split semantics: leading empty kept, trailing removed.
    let mut segments: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_run = false;
    for c in input.chars() {
        if is_space(c) {
            if !in_run {
                segments.push(std::mem::take(&mut current));
                in_run = true;
            }
        } else {
            in_run = false;
            current.push(c);
        }
    }
    segments.push(current);
    if segments.len() > 1 {
        if let Some(last) = segments.last() {
            if last.is_empty() {
                segments.pop();
            }
        }
    }
    segments
        .iter()
        .map(|word| {
            if word.trim().is_empty() {
                word.clone()
            } else {
                let lowered = word.to_lowercase();
                let mut chars = lowered.chars();
                match chars.next() {
                    Some(first) if first.is_lowercase() => {
                        let mut s: String = first.to_uppercase().collect();
                        s.push_str(chars.as_str());
                        s
                    }
                    _ => lowered,
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Kotlin `formatBytes` (template `::bytes` and `Bytes` rendering).
pub fn format_bytes(value: f64) -> String {
    let bytes = value.abs();
    if bytes < 1024.0 {
        return format!("{} B", value as i64);
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut current = bytes;
    let mut unit_index: i32 = -1;
    while current >= 1024.0 && unit_index < (units.len() as i32 - 1) {
        current /= 1024.0;
        unit_index += 1;
    }
    let signed = if value < 0.0 { -current } else { current };
    let unit = units[unit_index.max(0) as usize];
    if signed >= 10.0 || signed % 1.0 == 0.0 {
        format!("{} {}", signed as i64, unit)
    } else {
        let tenths = (signed * 10.0).round_ties_even() as i64;
        format!("{}.{} {}", tenths / 10, (tenths % 10).abs(), unit)
    }
}

/// Kotlin `formatTime` (template `::time`).
pub fn format_time(value: f64) -> String {
    let seconds = value as i64;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let remaining = seconds % 60;
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {remaining}s")
    } else {
        format!("{remaining}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(pairs: &[(&str, TemplateValue)]) -> TemplateValues {
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn plain_and_simple() {
        let v = vals(&[("stream.title", TemplateValue::text("Dune"))]);
        assert_eq!(render("no placeholders", &v), "no placeholders");
        assert_eq!(render("Title: {stream.title}!", &v), "Title: Dune!");
        assert_eq!(render("{missing}", &v), "");
        assert_eq!(render("", &v), "");
    }

    #[test]
    fn unclosed_brace_renders_literally() {
        let v = vals(&[("a", TemplateValue::text("x"))]);
        assert_eq!(render("hi {a", &v), "hi {a");
    }

    #[test]
    fn conditional_exists_and_nested() {
        let v = vals(&[("stream.resolution", TemplateValue::text("1080p"))]);
        assert_eq!(
            render("{stream.resolution::exists[\"{stream.resolution} \"||\"\"]}", &v),
            "1080p "
        );
        assert_eq!(render("{stream.resolution::exists[\"y\"||\"n\"]}", &vals(&[])), "n");
    }

    #[test]
    fn equality_contains_or_and() {
        let v = vals(&[
            ("stream.type", TemplateValue::text("usenet")),
            ("stream.quality", TemplateValue::text("WEB-DL")),
            ("stream.regexMatched", TemplateValue::string_list(vec!["TRUEHD".into()])),
        ]);
        assert_eq!(
            render("{stream.type::=usenet::or::stream.type::=server[\"\"||\" Instant\"]}", &v),
            ""
        );
        assert_eq!(
            render("{stream.type::=server[\"\"||\" Instant\"]}", &v),
            " Instant"
        );
        assert_eq!(render("{stream.quality::~web[\"y\"||\"n\"]}", &v), "y");
        assert_eq!(render("{stream.regexMatched::~TRUEHD[\"has\"||\"missing\"]}", &v), "has");
        assert_eq!(
            render("{stream.type::=usenet::and::stream.quality::exists[\"both\"||\"no\"]}", &v),
            "both"
        );
    }

    #[test]
    fn numeric_and_bool_conditions() {
        let v = vals(&[
            ("stream.size", TemplateValue::Bytes(2_048)),
            ("service.cached", TemplateValue::Bool(true)),
        ]);
        assert_eq!(render("{stream.size::>0[\"big\"||\"small\"]}", &v), "big");
        assert_eq!(render("{stream.size::>4096[\"big\"||\"small\"]}", &v), "small");
        assert_eq!(render("{service.cached::istrue[\"Ready\"||\"Not Ready\"]}", &v), "Ready");
        assert_eq!(render("{stream.size}", &v), "2 KB");
    }

    #[test]
    fn transforms() {
        let v = vals(&[
            ("stream.title", TemplateValue::text("the DUNE part two")),
            ("stream.size", TemplateValue::Bytes(8_589_934_592)),
            ("stream.duration", TemplateValue::Int(7565)),
            ("stream.visualTags", TemplateValue::string_list(vec!["HDR".into(), "DV".into()])),
            ("stream.filename", TemplateValue::text("a.mkv")),
        ]);
        assert_eq!(render("{stream.title::title}", &v), "The Dune Part Two");
        assert_eq!(render("{stream.title::lower}", &v), "the dune part two");
        assert_eq!(render("{stream.title::upper}", &v), "THE DUNE PART TWO");
        assert_eq!(render("{stream.size::bytes}", &v), "8 GB");
        assert_eq!(render("{stream.duration::time}", &v), "2h 6m");
        assert_eq!(render("{stream.visualTags::join(' | ')}", &v), "HDR | DV");
        assert_eq!(render("{stream.visualTags}", &v), "HDR, DV");
        assert_eq!(render("{stream.filename::replace(.mkv,.mp4)}", &v), "a.mp4");
        assert_eq!(render("{stream.title::bogus}", &v), "the DUNE part two");
    }

    #[test]
    fn branch_escapes() {
        let v = vals(&[("x", TemplateValue::text("1"))]);
        assert_eq!(render("{x::exists[\"a\\nb\"||\"\"]}", &v), "a\nb");
    }

    #[test]
    fn format_bytes_cases() {
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_bytes(512.0), "512 B");
        assert_eq!(format_bytes(1024.0), "1 KB");
        assert_eq!(format_bytes(1536.0), "1.5 KB");
        assert_eq!(format_bytes(2_500_000.0), "2.4 MB");
        assert_eq!(format_bytes(8_589_934_592.0), "8 GB");
        assert_eq!(format_bytes(40_000_000_000.0), "37 GB");
    }

    #[test]
    fn format_time_cases() {
        assert_eq!(format_time(45.0), "45s");
        assert_eq!(format_time(125.0), "2m 5s");
        assert_eq!(format_time(3661.0), "1h 1m");
    }
}
