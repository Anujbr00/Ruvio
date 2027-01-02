//! Minimal Matroska (EBML) chapter reader.
//!
//! Ports `features/player/MatroskaChapterParser.kt`: instead of pulling the
//! whole file, Nuvio reads the EBML header + Segment>Info/Chapters region.
//! This implementation walks elements generically (depth-limited recursion)
//! collecting `ChapterTimeStart` + `ChapterDisplay/ChapString` from every
//! `ChapterAtom`, scaled by `TimestampScale` (default 1_000_000 ns).

use super::PlayerChapter;

const ID_SEGMENT: u32 = 0x1853_8067;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMESTAMP_SCALE: u32 = 0x2AD7_B1;
const ID_CHAPTERS: u32 = 0x1043_A770;
const ID_CHAPTER_ATOM: u32 = 0xB6;
const ID_CHAPTER_TIME_START: u32 = 0x91;
const ID_CHAPTER_DISPLAY: u32 = 0x80;
const ID_CHAP_STRING: u32 = 0x85;

struct Element {
    id: u32,
    header_len: usize,
    size: Option<u64>, // None = unknown (streaming)
    content_len: usize,
}

fn read_id(data: &[u8]) -> Option<(u32, usize)> {
    let first = *data.first()?;
    if first == 0 {
        return None;
    }
    let leading = first.leading_zeros() as usize; // 0..=7
    let len = leading + 1;
    if len > 4 || data.len() < len {
        return None;
    }
    let mut id: u32 = 0;
    for i in 0..len {
        id = (id << 8) | data[i] as u32;
    }
    Some((id, len))
}

fn read_size(data: &[u8]) -> Option<(Option<u64>, usize)> {
    let first = *data.first()?;
    if first == 0 {
        return None;
    }
    let leading = first.leading_zeros() as usize;
    let len = leading + 1;
    if len > 8 || data.len() < len {
        return None;
    }
    // Value bits: strip the marker bit.
    let mut value: u64 = (first as u64) & ((1u64 << (7 - leading)) - 1);
    for i in 1..len {
        value = (value << 8) | data[i] as u64;
    }
    let all_ones = (1u128 << (7 * len as u32)) - 1;
    let unknown = (value as u128) == all_ones;
    Some((if unknown { None } else { Some(value) }, len))
}

fn read_element(data: &[u8]) -> Option<Element> {
    let (id, id_len) = read_id(data)?;
    let (size, size_len) = read_size(&data[id_len..])?;
    let header_len = id_len + size_len;
    let content_len = size.map(|s| s as usize).unwrap_or(data.len().saturating_sub(header_len));
    Some(Element { id, header_len, size, content_len })
}

fn read_uint(data: &[u8]) -> u64 {
    let mut v: u64 = 0;
    for &b in data {
        v = (v << 8) | b as u64;
    }
    v
}

struct WalkState {
    timestamp_scale_ns: u64,
    chapters: Vec<PlayerChapter>,
}

fn walk(data: &[u8], state: &mut WalkState, depth: usize) {
    if depth > 8 {
        return;
    }
    let mut offset = 0usize;
    while offset < data.len() {
        let Some(element) = read_element(&data[offset..]) else { break };
        let content_start = offset + element.header_len;
        let content_end = (content_start + element.content_len).min(data.len());
        if content_end <= content_start && element.size.is_some() {
            offset = content_end.max(offset + element.header_len);
            continue;
        }
        let content = &data[content_start..content_end];
        match element.id {
            ID_TIMESTAMP_SCALE => {
                let v = read_uint(content);
                if v > 0 {
                    state.timestamp_scale_ns = v;
                }
            }
            ID_CHAPTER_ATOM => {
                if let Some(chapter) = parse_chapter_atom(content, state.timestamp_scale_ns) {
                    state.chapters.push(chapter);
                }
            }
            ID_SEGMENT | ID_INFO | ID_CHAPTERS => {
                walk(content, state, depth + 1);
            }
            _ => {
                // EditionEntry and other master elements: descend generically
                // when the content parses as child elements.
                if element.size.is_some() && depth < 6 {
                    walk(content, state, depth + 1);
                }
            }
        }
        if element.size.is_none() {
            break; // unknown-size master (live segment): stop at first cluster etc.
        }
        offset = content_end;
    }
}

fn parse_chapter_atom(data: &[u8], scale_ns: u64) -> Option<PlayerChapter> {
    let mut start_ticks: Option<u64> = None;
    let mut title: Option<String> = None;
    let mut offset = 0usize;
    while offset < data.len() {
        let Some(element) = read_element(&data[offset..]) else { break };
        let content_start = offset + element.header_len;
        let content_end = (content_start + element.content_len).min(data.len());
        let content = &data[content_start..content_end];
        match element.id {
            ID_CHAPTER_TIME_START => start_ticks = Some(read_uint(content)),
            ID_CHAPTER_DISPLAY => {
                // Find ChapString inside.
                let mut inner = 0usize;
                while inner < content.len() {
                    let Some(child) = read_element(&content[inner..]) else { break };
                    let cs = inner + child.header_len;
                    let ce = (cs + child.content_len).min(content.len());
                    if child.id == ID_CHAP_STRING {
                        title = Some(String::from_utf8_lossy(&content[cs..ce]).trim().to_string());
                        break;
                    }
                    inner = ce.max(inner + child.header_len);
                    if child.size.is_none() {
                        break;
                    }
                }
            }
            _ => {}
        }
        if element.size.is_none() {
            break;
        }
        offset = content_end;
    }
    let ticks = start_ticks?;
    let start_ms = ((ticks as u128 * scale_ns as u128) / 1_000_000) as i64;
    Some(PlayerChapter { start_ms, title: title.filter(|t| !t.is_empty()) })
}

/// Parse chapters from a Matroska file's leading bytes (header region).
/// Callers pass the first chunk(s) of the file — like Kotlin, which reads
/// a bounded prefix rather than the whole media.
pub fn parse_matroska_chapters(data: &[u8]) -> Vec<PlayerChapter> {
    if data.len() < 4 || &data[0..4] != &[0x1A, 0x45, 0xDF, 0xA3] {
        return Vec::new(); // not EBML
    }
    let mut state = WalkState { timestamp_scale_ns: 1_000_000, chapters: Vec::new() };
    walk(data, &mut state, 0);
    state.chapters
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(id: &[u8], content: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        // 1-byte size (< 127).
        out.push(0x80 | content.len() as u8);
        out.extend_from_slice(content);
        out
    }

    fn uint_element(id: &[u8], value: u64) -> Vec<u8> {
        element(id, &value.to_be_bytes())
    }

    #[test]
    fn parses_chapters_from_synthetic_ebml() {
        // ChapterAtom( TimeStart=5000ms(scale 1ms? default scale=1_000_000ns=1ms/unit) , Display(ChapString "OP") )
        let display = element(&[0x80], &element(&[0x85], b"OP"));
        let atom = element(&[0xB6], &{
            let mut v = uint_element(&[0x91], 5000);
            v.extend(display);
            v
        });
        let chapters_el = element(&[0x10, 0x43, 0xA7, 0x70], &atom);
        let mut file = vec![0x1A, 0x45, 0xDF, 0xA3, 0x80]; // EBML header stub (size 0)
        file.extend(chapters_el);
        let chapters = parse_matroska_chapters(&file);
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].start_ms, 5000);
        assert_eq!(chapters[0].title.as_deref(), Some("OP"));
    }

    #[test]
    fn rejects_non_ebml() {
        assert!(parse_matroska_chapters(b"not a matroska file").is_empty());
    }
}
