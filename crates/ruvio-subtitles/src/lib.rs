//! Subtitles pipeline.
//!
//! Ports: `AddonSubtitleLoader.kt` (addon subtitle requests + parsing),
//! `PlayerLanguagePreferences.kt` (language codes), `SubtitlesDownloader.kt` (fetch),
//! SDH stripping (player style `strip_sdh`), OpenSubtitles video hash
//! (classic size + LE-word-sum sampled hash), plus SRT/VTT/ASS
//! conversion helpers the player needs for downloader/external subs.

use anyhow::Result;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use ruvio_models::*;
use std::sync::Arc;
use std::time::Duration;

use ruvio_net::{
    HttpClient, HttpError, RequestOptions, ReqwestHttpClient, TEXT_MAX_BYTES,
};

pub mod format;

// ---------- Addon subtitle requests (AddonSubtitleLoader.kt) ----------

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleAddonRequest {
    pub url: String,
    pub addon_id: String,
    pub addon_name: String,
}

pub fn canonical_subtitle_type(media_type: &str) -> String {
    if media_type.eq_ignore_ascii_case("tv") {
        "series".to_string()
    } else {
        media_type.to_ascii_lowercase()
    }
}

fn resource_supports_subtitle_type(resource: &AddonResource, media_type: &str, video_id: &str) -> bool {
    let canonical = canonical_subtitle_type(media_type);
    let type_matches = resource.types.is_empty()
        || resource.types.iter().any(|t| canonical_subtitle_type(t).eq_ignore_ascii_case(&canonical));
    type_matches
        && (resource.id_prefixes.is_empty() || resource.id_prefixes.iter().any(|p| video_id.starts_with(p)))
}

/// Build one request per enabled addon exposing a `subtitles` resource.
pub fn addon_subtitle_requests(
    addons: &[ManagedAddon],
    media_type: &str,
    video_id: &str,
    extras: Option<&ruvio_player::SubtitleRequestExtras>,
) -> Vec<SubtitleAddonRequest> {
    if video_id.starts_with("srv1:") {
        return Vec::new(); // ServerItemRef.isServerId guard
    }
    let request_type = canonical_subtitle_type(media_type);
    addons
        .iter()
        .filter(|a| a.enabled)
        .filter_map(|addon| {
            let manifest = addon.manifest.as_ref()?;
            let supported = manifest.resources.iter().any(|r| {
                (r.name.eq_ignore_ascii_case("subtitles") || r.name.eq_ignore_ascii_case("subtitle"))
                    && resource_supports_subtitle_type(r, &request_type, video_id)
            });
            if !supported {
                return None;
            }
            let base = manifest.transport_url.clone();
            let url = ruvio_addons::build_resource_url(
                &base,
                "subtitles",
                &request_type,
                video_id,
                extras.and_then(|e| e.to_path_segment()).as_deref(),
            );
            Some(SubtitleAddonRequest {
                url,
                addon_id: manifest.id.clone(),
                addon_name: addon.display_title(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct AddonSubtitle {
    pub id: String,
    pub url: String,
    pub language: String,
    pub display: String,
    pub addon_name: String,
    pub label: Option<String>,
    pub title: Option<String>,
}

/// Kotlin `JsonObject.stringValue`: primitive content (numbers/booleans by
/// lexeme), trimmed and blank-filtered; None for missing/null. `Err(())`
/// mirrors `jsonPrimitive` throwing on object/array values; the caller
/// (loadAddonSubtitles) catches that and yields an empty list.
fn subtitle_string_value(
    obj: &serde_json::Map<String, serde_json::Value>,
    name: &str,
) -> Result<Option<String>, ()> {
    let value = match obj.get(name) {
        None | Some(serde_json::Value::Null) => return Ok(None),
        Some(v) => v,
    };
    let text = match value {
        serde_json::Value::Null => return Ok(None),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Object(_) | serde_json::Value::Array(_) => return Err(()),
    };
    let trimmed = text.trim();
    Ok(if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    })
}

pub fn parse_addon_subtitles(value: &serde_json::Value, request: &SubtitleAddonRequest) -> Vec<AddonSubtitle> {
    let Some(arr) = value.get("subtitles").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, element) in arr.iter().enumerate() {
        let Some(obj) = element.as_object() else { continue };
        let url = match subtitle_string_value(obj, "url") {
            Ok(Some(u)) => u,
            Ok(None) => continue,
            Err(()) => return Vec::new(),
        };
        let mut language: Option<String> = None;
        for field in ["lang", "language", "languageCode", "locale", "label"] {
            match subtitle_string_value(obj, field) {
                Ok(Some(v)) => {
                    language = Some(v);
                    break;
                }
                Ok(None) => {}
                Err(()) => return Vec::new(),
            }
        }
        let language = language.unwrap_or_else(|| "unknown".to_string());
        let addon_provided_id = match subtitle_string_value(obj, "id") {
            Ok(v) => v,
            Err(()) => return Vec::new(),
        };
        let title = match subtitle_string_value(obj, "label") {
            Ok(v) => v,
            Err(()) => return Vec::new(),
        };
        let label = addon_provided_id
            .clone()
            .filter(|id| id != &language && id != &url);
        out.push(AddonSubtitle {
            id: addon_provided_id.unwrap_or_else(|| format!("{}_{index}", request.addon_id)),
            url,
            language: normalize_language_code(&language).unwrap_or_else(|| language.clone()),
            display: format!("{} ({})", language_label_for_code(&language), request.addon_name),
            addon_name: request.addon_name.clone(),
            label,
            title,
        });
    }
    out
}

/// Fetch all addon subtitle lists concurrently (10s per-request timeout,
/// mirroring loadAddonSubtitles).
pub async fn load_addon_subtitles(
    requests: &[SubtitleAddonRequest],
    http: &dyn HttpClient,
) -> Vec<AddonSubtitle> {
    // Kotlin: withTimeoutOrNull(10_000L) per request
    // (AddonSubtitleLoader.kt:118) over `fetchAddonResponseText`
    // (features/addons/AddonHttpClient.kt:3) → `httpGetText` text path,
    // capped on Android at API_RESPONSE_MAX_BYTES = 16 MiB
    // (core/network/ApiHttpClient.kt:10 via AddonPlatform.android.kt
    // :201-202). Over-cap bodies fail this request (Kotlin truncates +
    // appends "\n...[truncated]", which then fails JSON parse — same
    // empty-result outcome). iOS text is uncapped (AddonPlatform.ios.kt
    // :99-113 `bodyAsText()`); we follow the Android ceiling.
    let opts = RequestOptions::new(Duration::from_secs(10)).with_max_bytes(TEXT_MAX_BYTES);
    let pending = requests.iter().map(|request| {
        let request = request.clone();
        let opts = opts.clone();
        async move {
            let parsed: Option<Vec<AddonSubtitle>> = async {
                let bytes = http.get_bytes(&request.url, &opts).await.ok()?;
                let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
                Some(parse_addon_subtitles(&value, &request))
            }
            .await;
            parsed.unwrap_or_default()
        }
    });
    let mut out = Vec::new();
    for subs in futures_util::future::join_all(pending).await {
        out.extend(subs);
    }
    out
}

// ---------- Language codes (PlayerLanguagePreferences.kt ports) ----------

fn whitespace_run_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[ \t\n\x0B\f\r]+").unwrap())
}

/// `normalizeLanguageCode`: trim, `_`->`-`, lowercase; blank -> None.
/// Portuguese/Spanish regional variants, code/name alias tables,
/// longest-first contained-name match, then primary/suffix recombination.
/// Unrecognized non-blank input returns its primary form (never None).
pub fn normalize_language_code(language: &str) -> Option<String> {
    let raw = language.trim().replace('_', "-").to_lowercase();
    if raw.is_empty() {
        return None;
    }
    let tokenized = whitespace_run_re()
        .replace_all(&raw.replace('-', " ").replace('.', " ").replace('/', " "), " ")
        .trim()
        .to_string();
    let contains_any = |values: &[&str]| values.iter().any(|v| tokenized.contains(v));

    if contains_any(&["portuguese", "portugues"]) {
        return Some(
            if contains_any(&[
                "brazil", "brasil", "brazilian", "brasileiro", "pt br", "ptbr", "pob", "(br)",
            ]) {
                "pt-br"
            } else {
                "pt"
            }
            .to_string(),
        );
    }
    if contains_any(&["spanish", "espanol", "castellano"]) {
        return Some(
            if contains_any(&[
                "latin", "latino", "latinoamerica", "latinoamericano", "lat am", "latam",
                "es 419", "es419", "(419)",
            ]) {
                "es-419"
            } else {
                "es"
            }
            .to_string(),
        );
    }
    if let Some(alias) = language_code_alias(&raw) {
        return Some(alias.replace('_', "-").to_lowercase());
    }
    if let Some(alias) = language_name_alias(&tokenized) {
        return Some(alias.to_string());
    }
    if tokenized.contains(' ') {
        for (name, code) in LANGUAGE_NAME_ALIASES_LONGEST_FIRST {
            if tokenized.starts_with(&format!("{name} "))
                || tokenized.ends_with(&format!(" {name}"))
                || tokenized.contains(&format!(" {name} "))
            {
                return Some(code.to_string());
            }
        }
    }

    let primary = raw.split('-').next().unwrap_or("");
    let primary_alias =
        language_code_alias(primary).map(|a| a.replace('_', "-").to_lowercase());
    let suffix = raw.split_once('-').map(|(_, s)| s).unwrap_or("");
    if suffix.chars().all(|c| c.is_whitespace()) {
        Some(primary_alias.unwrap_or_else(|| primary.to_string()))
    } else if let Some(alias) = &primary_alias {
        if alias.contains('-') {
            Some(alias.clone())
        } else {
            Some(format!("{alias}-{suffix}"))
        }
    } else {
        Some(format!("{primary}-{suffix}"))
    }
}

/// `getLanguageLabelForCode` with the default (English) string resources.
pub fn language_label_for_code(code: &str) -> String {
    if code.trim().is_empty() || code.eq_ignore_ascii_case("none") {
        return "None".to_string();
    }
    if code.eq_ignore_ascii_case("forced") {
        return "Forced".to_string();
    }
    if code.eq_ignore_ascii_case("default") {
        return "Default (media file)".to_string();
    }
    if code.eq_ignore_ascii_case("device") {
        return "Device language".to_string();
    }
    if code.eq_ignore_ascii_case("original") {
        return "Original language".to_string();
    }
    language_label_for_normalized(code).unwrap_or_else(|| "Unknown".to_string())
}

fn language_label_for_normalized(code: &str) -> Option<String> {
    let normalized = normalize_language_code(code)?;
    LANGUAGE_LABELS
        .iter()
        .find(|(known, _)| *known == normalized)
        .map(|(_, label)| label.to_string())
}

/// True when `code` is a normalized AvailableLanguageOptions code
/// (Kotlin NewznabLanguages' known set).
pub fn is_available_language_code(code: &str) -> bool {
    // Kotlin's availability check goes through normalizeLanguageCode
    // (languageLabelResForCode): AvailableLanguageOptions contains the
    // mixed-case codes zh-CN/zh-TW/pt-BR, whose normalized forms are
    // the LANGUAGE_LABELS keys. Normalizing here makes "pt-BR" (and
    // aliases like "pob") available, matching Kotlin; already-normalized
    // inputs are unaffected (normalization is idempotent on label keys).
    match normalize_language_code(code) {
        Some(normalized) => LANGUAGE_LABELS.iter().any(|(known, _)| *known == normalized),
        None => false,
    }
}

/// `languageMatchesPreference`: normalized equality, or equal primary
/// subtag of the normalized forms.
pub fn language_matches_preference(track_language: Option<&str>, target: &str) -> bool {
    let (Some(track), Some(goal)) = (
        track_language.and_then(normalize_language_code),
        normalize_language_code(target),
    ) else {
        return false;
    };
    track == goal
        || track.split('-').next().unwrap_or("") == goal.split('-').next().unwrap_or("")
}

/// LanguageCodeAliases (PlayerLanguagePreferences.kt), verbatim.
fn language_code_alias(key: &str) -> Option<&'static str> {
    Some(match key {
        "pt-pt" => "pt",
        "pt_br" => "pt-BR",
        "pt-br" => "pt-BR",
        "br" => "pt-BR",
        "pob" => "pt-BR",
        "eng" => "en",
        "spa" => "es",
        "es-419" => "es-419",
        "es_419" => "es-419",
        "es-la" => "es-419",
        "es-lat" => "es-419",
        "fra" => "fr",
        "fre" => "fr",
        "deu" => "de",
        "ger" => "de",
        "ita" => "it",
        "por" => "pt",
        "rus" => "ru",
        "jpn" => "ja",
        "kor" => "ko",
        "zho" => "zh",
        "chi" => "zh",
        "zht" => "zh-TW",
        "zhs" => "zh-CN",
        "chi-tw" => "zh-TW",
        "chi-cn" => "zh-CN",
        "zh-tw" => "zh-TW",
        "zh_tw" => "zh-TW",
        "zh-cn" => "zh-CN",
        "zh_cn" => "zh-CN",
        "ara" => "ar",
        "hin" => "hi",
        "nld" => "nl",
        "dut" => "nl",
        "pol" => "pl",
        "swe" => "sv",
        "nor" => "no",
        "dan" => "da",
        "fin" => "fi",
        "tur" => "tr",
        "ell" => "el",
        "gre" => "el",
        "heb" => "he",
        "tha" => "th",
        "vie" => "vi",
        "ind" => "id",
        "msa" => "ms",
        "may" => "ms",
        "ces" => "cs",
        "cze" => "cs",
        "hun" => "hu",
        "ron" => "ro",
        "rum" => "ro",
        "ukr" => "uk",
        "bul" => "bg",
        "hrv" => "hr",
        "srp" => "sr",
        "slk" => "sk",
        "slo" => "sk",
        "slv" => "sl",
        "cat" => "ca",
        "alb" => "sq",
        "sqi" => "sq",
        "bos" => "bs",
        "mac" => "mk",
        "mkd" => "mk",
        "lav" => "lv",
        "lit" => "lt",
        "est" => "et",
        "isl" => "is",
        "ice" => "is",
        "glg" => "gl",
        "baq" => "eu",
        "eus" => "eu",
        "wel" => "cy",
        "cym" => "cy",
        "gle" => "ga",
        "ben" => "bn",
        "tam" => "ta",
        "tel" => "te",
        "mal" => "ml",
        "kan" => "kn",
        "mar" => "mr",
        "pan" => "pa",
        "guj" => "gu",
        "urd" => "ur",
        "fas" => "fa",
        "per" => "fa",
        "amh" => "am",
        "swa" => "sw",
        "zul" => "zu",
        "afr" => "af",
        "mlt" => "mt",
        "bel" => "be",
        "geo" => "ka",
        "kat" => "ka",
        "arm" => "hy",
        "hye" => "hy",
        "aze" => "az",
        "kaz" => "kk",
        "uzb" => "uz",
        "mon" => "mn",
        "khm" => "km",
        "lao" => "lo",
        "mya" => "my",
        "bur" => "my",
        "sin" => "si",
        "nep" => "ne",
        "tgl" => "tl",
        "fil" => "tl",
        _ => return None,
    })
}

/// LanguageNameAliases (PlayerLanguagePreferences.kt), verbatim.
fn language_name_alias(key: &str) -> Option<&'static str> {
    Some(match key {
        "afrikaans" => "af",
        "albanian" => "sq",
        "amharic" => "am",
        "arabic" => "ar",
        "armenian" => "hy",
        "azerbaijani" => "az",
        "basque" => "eu",
        "belarusian" => "be",
        "bengali" => "bn",
        "bosnian" => "bs",
        "bulgarian" => "bg",
        "burmese" => "my",
        "catalan" => "ca",
        "chinese" => "zh",
        "mandarin" => "zh",
        "croatian" => "hr",
        "czech" => "cs",
        "danish" => "da",
        "dutch" => "nl",
        "english" => "en",
        "estonian" => "et",
        "filipino" => "tl",
        "finnish" => "fi",
        "french" => "fr",
        "galician" => "gl",
        "georgian" => "ka",
        "german" => "de",
        "greek" => "el",
        "gujarati" => "gu",
        "hebrew" => "he",
        "hindi" => "hi",
        "hungarian" => "hu",
        "icelandic" => "is",
        "indonesian" => "id",
        "irish" => "ga",
        "italian" => "it",
        "japanese" => "ja",
        "kannada" => "kn",
        "kazakh" => "kk",
        "khmer" => "km",
        "korean" => "ko",
        "lao" => "lo",
        "latvian" => "lv",
        "lithuanian" => "lt",
        "macedonian" => "mk",
        "malay" => "ms",
        "malayalam" => "ml",
        "maltese" => "mt",
        "marathi" => "mr",
        "mongolian" => "mn",
        "nepali" => "ne",
        "norwegian" => "no",
        "persian" => "fa",
        "polish" => "pl",
        "punjabi" => "pa",
        "romanian" => "ro",
        "russian" => "ru",
        "serbian" => "sr",
        "sinhala" => "si",
        "slovak" => "sk",
        "slovenian" => "sl",
        "swahili" => "sw",
        "swedish" => "sv",
        "tamil" => "ta",
        "telugu" => "te",
        "thai" => "th",
        "turkish" => "tr",
        "ukrainian" => "uk",
        "urdu" => "ur",
        "uzbek" => "uz",
        "vietnamese" => "vi",
        "welsh" => "cy",
        "zulu" => "zu",
        _ => return None,
    })
}

/// LanguageNameAliases sorted longest-first (stable), as
/// LanguageNameAliasesLongestFirst.
const LANGUAGE_NAME_ALIASES_LONGEST_FIRST: &[(&str, &str)] = &[
    ("azerbaijani", "az"),
    ("belarusian", "be"),
    ("indonesian", "id"),
    ("lithuanian", "lt"),
    ("macedonian", "mk"),
    ("vietnamese", "vi"),
    ("afrikaans", "af"),
    ("bulgarian", "bg"),
    ("hungarian", "hu"),
    ("icelandic", "is"),
    ("malayalam", "ml"),
    ("mongolian", "mn"),
    ("norwegian", "no"),
    ("slovenian", "sl"),
    ("ukrainian", "uk"),
    ("albanian", "sq"),
    ("armenian", "hy"),
    ("mandarin", "zh"),
    ("croatian", "hr"),
    ("estonian", "et"),
    ("filipino", "tl"),
    ("galician", "gl"),
    ("georgian", "ka"),
    ("gujarati", "gu"),
    ("japanese", "ja"),
    ("romanian", "ro"),
    ("amharic", "am"),
    ("bengali", "bn"),
    ("bosnian", "bs"),
    ("burmese", "my"),
    ("catalan", "ca"),
    ("chinese", "zh"),
    ("english", "en"),
    ("finnish", "fi"),
    ("italian", "it"),
    ("kannada", "kn"),
    ("latvian", "lv"),
    ("maltese", "mt"),
    ("marathi", "mr"),
    ("persian", "fa"),
    ("punjabi", "pa"),
    ("russian", "ru"),
    ("serbian", "sr"),
    ("sinhala", "si"),
    ("swahili", "sw"),
    ("swedish", "sv"),
    ("turkish", "tr"),
    ("arabic", "ar"),
    ("basque", "eu"),
    ("danish", "da"),
    ("french", "fr"),
    ("german", "de"),
    ("hebrew", "he"),
    ("kazakh", "kk"),
    ("korean", "ko"),
    ("nepali", "ne"),
    ("polish", "pl"),
    ("slovak", "sk"),
    ("telugu", "te"),
    ("czech", "cs"),
    ("dutch", "nl"),
    ("greek", "el"),
    ("hindi", "hi"),
    ("irish", "ga"),
    ("khmer", "km"),
    ("malay", "ms"),
    ("tamil", "ta"),
    ("uzbek", "uz"),
    ("welsh", "cy"),
    ("thai", "th"),
    ("urdu", "ur"),
    ("zulu", "zu"),
    ("lao", "lo"),
];

/// (normalized code, English label) pairs built from
/// AvailableLanguageOptions the way LanguageLabelResByNormalizedCode
/// does (first option wins per normalized code), with
/// values/strings.xml texts.
const LANGUAGE_LABELS: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("sq", "Albanian"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("hy", "Armenian"),
    ("az", "Azerbaijani"),
    ("eu", "Basque"),
    ("be", "Belarusian"),
    ("bn", "Bengali"),
    ("bs", "Bosnian"),
    ("bg", "Bulgarian"),
    ("my", "Burmese"),
    ("ca", "Catalan"),
    ("zh", "Chinese"),
    ("zh-cn", "Chinese (Simplified)"),
    ("zh-tw", "Chinese (Traditional)"),
    ("hr", "Croatian"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("nl", "Dutch"),
    ("en", "English"),
    ("et", "Estonian"),
    ("tl", "Filipino"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("gl", "Galician"),
    ("ka", "Georgian"),
    ("de", "German"),
    ("el", "Greek"),
    ("gu", "Gujarati"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hu", "Hungarian"),
    ("is", "Icelandic"),
    ("id", "Indonesian"),
    ("ga", "Irish"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("kn", "Kannada"),
    ("kk", "Kazakh"),
    ("km", "Khmer"),
    ("ko", "Korean"),
    ("lo", "Lao"),
    ("lv", "Latvian"),
    ("lt", "Lithuanian"),
    ("mk", "Macedonian"),
    ("ms", "Malay"),
    ("ml", "Malayalam"),
    ("mt", "Maltese"),
    ("mr", "Marathi"),
    ("mn", "Mongolian"),
    ("ne", "Nepali"),
    ("no", "Norwegian"),
    ("pa", "Punjabi"),
    ("fa", "Persian"),
    ("pl", "Polish"),
    ("pt", "Portuguese (Portugal)"),
    ("pt-br", "Portuguese (Brazil)"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sr", "Serbian"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("es", "Spanish"),
    ("es-419", "Spanish (Latin America)"),
    ("sw", "Swahili"),
    ("sv", "Swedish"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("uz", "Uzbek"),
    ("vi", "Vietnamese"),
    ("cy", "Welsh"),
    ("zu", "Zulu"),
];

/// Preferred-language ordering for auto-selection: first track matching
/// the preferred language (forced tracks only when `use_forced`), else
/// the secondary language, else None.
pub fn pick_preferred_subtitle<'a>(
    tracks: &'a [ruvio_player::SubtitleTrack],
    preferred: &str,
    secondary: Option<&str>,
    use_forced: bool,
) -> Option<&'a ruvio_player::SubtitleTrack> {
    let find = |target: &str| {
        tracks.iter().find(|t| {
            language_matches_preference(t.language.as_deref(), target)
                && (!t.is_forced || use_forced)
        })
    };
    if !preferred.trim().is_empty() {
        if let Some(track) = find(preferred) {
            return Some(track);
        }
    }
    if let Some(secondary) = secondary {
        if let Some(track) = find(secondary) {
            return Some(track);
        }
    }
    None
}

// ---------- SDH stripping ----------

fn sdh_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?im)^[^\n:]{0,60}:\s*").unwrap())
}

/// Remove SDH cues: leading "SPEAKER:" labels and [sound description] lines.
/// Applied by the player when `strip_sdh` is on (mpv sid=N + sub-filter).
pub fn strip_sdh(text: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            continue;
        }
        if trimmed.starts_with('(') && trimmed.ends_with(')') {
            continue;
        }
        let stripped = sdh_re().replace(line, "");
        out_lines.push(stripped.to_string());
    }
    out_lines.join("\n")
}

// ---------- OpenSubtitles video hash ----------

/// OpenSubtitles video hash (`OpenSubtitlesHasher.compute`, Android):
/// `fileSize + sum(first 64 KiB as LE u64 words) + sum(last 64 KiB as
/// LE u64 words)`, wrapping arithmetic, formatted as `%016x`. Returns
/// `None` for files smaller than 128 KiB (Kotlin bails below
/// `2 * 64 KiB`; iOS does not implement the hash at all). Trailing
/// partial words in the sampled chunks are ignored, matching the
/// Kotlin 8-byte read loop.
pub fn video_hash_sample(first_chunk: &[u8], last_chunk: &[u8], file_size: u64) -> Option<String> {
    const CHUNK_SIZE: u64 = 65536;
    if file_size < CHUNK_SIZE * 2 {
        return None;
    }
    let mut sum = file_size;
    for chunk in [first_chunk, last_chunk] {
        for word in chunk.chunks_exact(8) {
            let bytes: [u8; 8] = word.try_into().unwrap();
            sum = sum.wrapping_add(u64::from_le_bytes(bytes));
        }
    }
    Some(format!("{sum:016x}"))
}

// ---------- Subtitle downloading ----------

pub struct SubtitleDownloader {
    http: Arc<dyn HttpClient>,
}

impl Default for SubtitleDownloader {
    fn default() -> Self {
        Self::new()
    }
}

/// Download options mirroring Kotlin: no downloader-specific timeout
/// exists there, so the 60s transport default applies
/// (AddonPlatform.android.kt:117-119).
///
/// In-memory `download()` cap: no Kotlin in-memory counterpart exists —
/// Kotlin streams subtitle files to disk uncapped (SubtitleFileCache
/// .android.kt:88-97 `body.byteStream().copyTo(output)`), so this cap
/// is **proposed**, reusing the text-path ceiling (16 MiB,
/// ApiHttpClient.kt:10) to bound memory. `download_to_file` keeps the
/// Kotlin behavior: uncapped streaming (timeout still applies).
fn download_options() -> RequestOptions {
    RequestOptions::new(Duration::from_secs(60)).with_max_bytes(TEXT_MAX_BYTES)
}

fn download_file_options() -> RequestOptions {
    // Uncapped, matching SubtitleFileCache.android.kt:91-96 streaming.
    RequestOptions::new(Duration::from_secs(60)).with_max_bytes(usize::MAX)
}

fn map_download_error(err: HttpError) -> anyhow::Error {
    match err {
        HttpError::Status(status) => anyhow::anyhow!("subtitle download HTTP {status}"),
        other => anyhow::anyhow!(other),
    }
}

impl SubtitleDownloader {
    pub fn new() -> Self {
        Self::with_http(Arc::new(ReqwestHttpClient::new()))
    }

    pub fn with_http(http: Arc<dyn HttpClient>) -> Self {
        Self { http }
    }

    pub async fn download(&self, url: &str) -> Result<Vec<u8>> {
        self.http
            .get_bytes(url, &download_options())
            .await
            .map_err(map_download_error)
    }

    pub async fn download_to_file(&self, url: &str, path: &std::path::Path) -> Result<std::path::PathBuf> {
        self.http
            .download_to_file(url, path, &download_file_options())
            .await
            .map_err(map_download_error)?;
        Ok(path.to_path_buf())
    }
}

/// Filename for a downloaded subtitle sidecar: `video.en.srt`.
pub fn subtitle_sidecar_name(video_file_name: &str, language: &str, ext: &str) -> String {
    let stem = video_file_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(video_file_name);
    format!("{stem}.{language}.{ext}")
}

/// Group addon subtitles by normalized language for the picker UI.
pub fn group_by_language(subs: &[AddonSubtitle]) -> BTreeMap<String, Vec<AddonSubtitle>> {
    let mut map: BTreeMap<String, Vec<AddonSubtitle>> = BTreeMap::new();
    for sub in subs {
        map.entry(sub.language.clone()).or_default().push(sub.clone());
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addon_subtitles() {
        let request = SubtitleAddonRequest { url: "x".into(), addon_id: "os".into(), addon_name: "OpenSubtitles".into() };
        let value = serde_json::json!({
            "subtitles": [
                {"id": "en1", "url": "https://x/en.srt", "lang": "English"},
                {"url": "https://x/es.srt", "language": "es"}
            ]
        });
        let parsed = parse_addon_subtitles(&value, &request);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].language, "en");
        assert_eq!(parsed[0].id, "en1");
        assert_eq!(parsed[1].id, "os_1");
    }

    #[test]
    fn sdh_stripping() {
        let text = "[door creaks]\nJOHN: Hello there.\n(gasps)";
        let out = strip_sdh(text);
        assert!(!out.contains("door"));
        assert!(!out.contains("JOHN:"));
        assert!(out.contains("Hello there."));
    }

    #[test]
    fn language_normalization() {
        assert_eq!(normalize_language_code("English").as_deref(), Some("en"));
        assert_eq!(normalize_language_code("pt-BR").as_deref(), Some("pt-br"));
        assert_eq!(normalize_language_code("unknown").as_deref(), Some("unknown"));
    }

    #[test]
    fn language_normalization_kotlin_semantics() {
        assert_eq!(normalize_language_code("").as_deref(), None);
        assert_eq!(normalize_language_code("  ").as_deref(), None);
        assert_eq!(normalize_language_code("Portuguese (Brazil)").as_deref(), Some("pt-br"));
        assert_eq!(normalize_language_code("Brazilian Portuguese").as_deref(), Some("pt-br"));
        assert_eq!(normalize_language_code("Portuguese").as_deref(), Some("pt"));
        assert_eq!(normalize_language_code("Spanish (Latin America)").as_deref(), Some("es-419"));
        assert_eq!(normalize_language_code("Spanish").as_deref(), Some("es"));
        assert_eq!(normalize_language_code("ger").as_deref(), Some("de"));
        assert_eq!(normalize_language_code("eng").as_deref(), Some("en"));
        assert_eq!(normalize_language_code("EN_us").as_deref(), Some("en-us"));
        assert_eq!(normalize_language_code("zh_TW").as_deref(), Some("zh-tw"));
        assert_eq!(normalize_language_code("pt-pt").as_deref(), Some("pt"));
        assert_eq!(normalize_language_code("American English").as_deref(), Some("en"));
        assert_eq!(normalize_language_code("klingon").as_deref(), Some("klingon"));
    }

    #[test]
    fn language_labels_kotlin_semantics() {
        assert_eq!(language_label_for_code("en"), "English");
        assert_eq!(language_label_for_code("uk"), "Ukrainian");
        assert_eq!(language_label_for_code("unknown"), "Unknown");
        assert_eq!(language_label_for_code("xx"), "Unknown");
        assert_eq!(language_label_for_code(""), "None");
        assert_eq!(language_label_for_code("none"), "None");
        assert_eq!(language_label_for_code("forced"), "Forced");
        assert_eq!(language_label_for_code("default"), "Default (media file)");
        assert_eq!(language_label_for_code("device"), "Device language");
        assert_eq!(language_label_for_code("original"), "Original language");
        assert_eq!(language_label_for_code("pt-br"), "Portuguese (Brazil)");
    }

    #[test]
    fn parse_addon_subtitles_kotlin_semantics() {
        let request = SubtitleAddonRequest { url: "x".into(), addon_id: "os".into(), addon_name: "OpenSubtitles".into() };
        let value = serde_json::json!({
            "subtitles": [
                {"id": "en1", "url": "https://x/en.srt", "lang": "English"},
                {"url": "https://x/fr.srt"},
                {"url": 123, "lang": "de"},
                {"id": "m1", "url": "https://x/pt.srt", "label": "Portuguese (Brazil)"}
            ]
        });
        let parsed = parse_addon_subtitles(&value, &request);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].display, "English (OpenSubtitles)");
        assert_eq!(parsed[0].label.as_deref(), Some("en1"));
        assert_eq!(parsed[0].title, None);
        assert_eq!(parsed[1].language, "unknown");
        assert_eq!(parsed[1].display, "Unknown (OpenSubtitles)");
        assert_eq!(parsed[1].id, "os_1");
        // Numeric url coerces by lexeme (Kotlin jsonPrimitive content).
        assert_eq!(parsed[2].url, "123");
        assert_eq!(parsed[2].language, "de");
        assert_eq!(parsed[3].language, "pt-br");
        assert_eq!(parsed[3].title.as_deref(), Some("Portuguese (Brazil)"));
        assert_eq!(parsed[3].label.as_deref(), Some("m1"));
        assert_eq!(parsed[3].display, "Portuguese (Brazil) (OpenSubtitles)");
    }

    #[test]
    fn parse_addon_subtitles_non_primitive_aborts() {
        let request = SubtitleAddonRequest { url: "x".into(), addon_id: "os".into(), addon_name: "A".into() };
        let value = serde_json::json!({
            "subtitles": [
                {"url": "https://x/en.srt", "lang": "en"},
                {"url": {"bad": 1}, "lang": "de"}
            ]
        });
        // Kotlin jsonPrimitive throws on the object url -> whole list empty.
        assert!(parse_addon_subtitles(&value, &request).is_empty());
    }

    #[test]
    fn subtitle_requests_skip_server_items() {
        let manifest: ruvio_models::AddonManifest = serde_json::from_value(serde_json::json!({
            "id": "a1", "name": "A", "version": "1.0.0", "transport_url": "https://a.test/manifest.json",
            "resources": [{"name": "subtitles", "types": ["movie"]}]
        }))
        .unwrap();
        let addon = ruvio_models::ManagedAddon {
            manifest_url: "https://a.test/manifest.json".into(),
            manifest: Some(manifest),
            user_set_name: None,
            enabled: true,
            is_refreshing: false,
            error_message: None,
        };
        // ServerItemRef prefix is "srv1:" (ServerModels.kt).
        assert!(addon_subtitle_requests(&[addon.clone()], "movie", "srv1:item", None).is_empty());
        assert_eq!(addon_subtitle_requests(&[addon], "movie", "tt123", None).len(), 1);
    }

    #[test]
    fn video_hash_opensubtitles_vectors() {
        // Expected values computed with the Kotlin OpenSubtitlesHasher
        // algorithm: size + LE-word sums of first/last 64 KiB, %016x.
        let first: Vec<u8> = (0..65536).map(|i| (i % 251) as u8).collect();
        let last: Vec<u8> = (0..65536).map(|i| 255 - (i % 251) as u8).collect();
        assert_eq!(
            video_hash_sample(&first, &last, 200_000).as_deref(),
            Some("000000000002ed40")
        );
        // Zero chunks: hash is just the file size.
        assert_eq!(
            video_hash_sample(&[0u8; 65536], &[0u8; 65536], 131_072).as_deref(),
            Some("0000000000020000")
        );
        // Trailing partial word ignored (8-byte word loop).
        let mut first = vec![1u8; 8];
        first.extend_from_slice(&[9, 9]);
        assert_eq!(
            video_hash_sample(&first, &[], 131_072).as_deref(),
            Some("0101010101030101")
        );
        // Below 128 KiB Kotlin bails out (null).
        assert_eq!(video_hash_sample(&first, &first, 131_071), None);
        assert_eq!(video_hash_sample(&[], &[], 0), None);
    }
}

#[cfg(test)]
mod phase1_closure_tests {
    use super::*;

    #[test]
    fn canonical_subtitle_type_cases() {
        assert_eq!(canonical_subtitle_type("tv"), "series");
        assert_eq!(canonical_subtitle_type("TV"), "series");
        assert_eq!(canonical_subtitle_type("Movie"), "movie");
        assert_eq!(canonical_subtitle_type("SERIES"), "series");
    }

    #[test]
    fn subtitle_sidecar_name_cases() {
        assert_eq!(subtitle_sidecar_name("Movie.2024.mkv", "en", "srt"), "Movie.2024.en.srt");
        assert_eq!(subtitle_sidecar_name("movie", "pt-br", "vtt"), "movie.pt-br.vtt");
        assert_eq!(subtitle_sidecar_name("a.b.c.mp4", "es", "ass"), "a.b.c.es.ass");
    }

    #[test]
    fn group_by_language_groups() {
        let mk = |language: &str, id: &str| AddonSubtitle {
            id: id.into(),
            url: "u".into(),
            language: language.into(),
            display: "d".into(),
            addon_name: "a".into(),
            label: None,
            title: None,
        };
        let subs = vec![mk("en", "1"), mk("pt-br", "2"), mk("en", "3")];
        let grouped = group_by_language(&subs);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped["en"].len(), 2);
        assert_eq!(grouped["en"][1].id, "3");
        assert_eq!(grouped["pt-br"][0].id, "2");
    }

    #[test]
    fn pick_preferred_subtitle_selection() {
        let track = |language: Option<&str>, is_forced: bool, id: &str| {
            ruvio_player::SubtitleTrack {
                index: 0,
                id: id.into(),
                label: id.into(),
                language: language.map(|s| s.to_string()),
                is_selected: false,
                is_forced,
                format_badge: None,
            }
        };
        let tracks = vec![
            track(Some("es"), false, "es"),
            track(Some("en"), true, "en-forced"),
            track(Some("en"), false, "en"),
        ];
        // Forced tracks skipped unless use_forced.
        let picked = pick_preferred_subtitle(&tracks, "en", Some("es"), false).expect("en");
        assert_eq!(picked.id, "en");
        let picked = pick_preferred_subtitle(&tracks, "en", None, true).expect("en forced");
        assert_eq!(picked.id, "en-forced");
        // Secondary fallback.
        let picked = pick_preferred_subtitle(&tracks, "fr", Some("es"), false).expect("es");
        assert_eq!(picked.id, "es");
        // No match / blank preferred with no secondary.
        assert!(pick_preferred_subtitle(&tracks, "fr", None, false).is_none());
        assert!(pick_preferred_subtitle(&tracks, "", None, false).is_none());
    }

    #[test]
    fn format_timestamp_cases() {
        use crate::format::{
            cues_to_ass, cues_to_srt, format_timestamp_ass, format_timestamp_srt,
            format_timestamp_vtt, SubtitleCue,
        };
        assert_eq!(format_timestamp_srt(3_723_456), "01:02:03,456");
        assert_eq!(format_timestamp_vtt(3_723_456), "01:02:03.456");
        assert_eq!(format_timestamp_ass(3_723_456), "1:02:03.45");
        assert_eq!(format_timestamp_ass(0), "0:00:00.00");
    }

    #[test]
    fn cues_to_srt_and_ass_cases() {
        use crate::format::{cues_to_ass, cues_to_srt, SubtitleCue};
        let cues = vec![
            SubtitleCue { start_ms: 1000, end_ms: 4500, text: "Hello".into(), style: None },
            SubtitleCue { start_ms: 5000, end_ms: 8000, text: "Wor\nld".into(), style: None },
        ];
        assert_eq!(
            cues_to_srt(&cues),
            "1\n00:00:01,000 --> 00:00:04,500\nHello\n\n2\n00:00:05,000 --> 00:00:08,000\nWor\nld\n\n"
        );
        let ass = cues_to_ass(&cues, "T");
        assert!(ass.contains("Title: T"), "{ass}");
        assert!(ass.contains("Style: Default,"), "{ass}");
        assert!(
            ass.contains("Dialogue: 0,0:00:01.00,0:00:04.50,Default,,0,0,0,,Hello"),
            "{ass}"
        );
        assert!(ass.contains("Wor\\Nld"), "{ass}");
    }
}
