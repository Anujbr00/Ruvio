//! Debrid settings repository — port of
//! `features/debrid/DebridSettingsRepository.kt` +
//! `DebridSettingsStorage` actuals (Phase 5 step 2, design §3.4),
//! following the Phase 4 `TmdbSettingsRepository` pattern.
//!
//! Storage layout matches the Phase 2 importer exactly:
//! - non-secret fields live in `KeyValueStore` under
//!   `settings_debrid_<field>_<profileId>` (importer `Kv("settings_")`
//!   target over `ProfileScopedKey.of` names), booleans/ints stored
//!   as decimal text (importer `value_to_text`);
//! - provider API keys and pending device-authorization payloads
//!   live **only** in `SecureStore` under the importer whole-key
//!   names (`debrid_<provider>_api_key_<pid>`,
//!   `debrid_pending_device_authorization_<provider>_<pid>`),
//!   never in kv, sync payloads, logs, `Debug` output, or errors
//!   (errors are static strings — store failures are mapped, never
//!   propagated with their source text).
//!
//! Sync stance (Q4, resolved): API keys are excluded from export
//! and preserved on replace (incoming key fields ignored) — a
//! documented divergence from Kotlin's include-and-restore.
//! Credential sync itself remains Phase 6 / RB-3.
//!
//! Stateless like the TMDB repository: every read hits the stores,
//! setters load-then-compare to mirror Kotlin's
//! early-return-on-unchanged semantics. There is no in-memory
//! snapshot publishing (no UI in this phase) and no invalidation
//! callbacks (nothing cross-cache is keyed on debrid credentials).

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use serde_json::{json, Map, Value};

use ruvio_models::{
    DebridProviderCapability, DebridProviders, DebridSettings, DebridStreamCodecFilter,
    DebridStreamFeatureFilter, DebridStreamMinimumQuality, DebridStreamPreferences,
    DebridStreamSortMode, PREMIUMIZE_ID, REAL_DEBRID_ID, TORBOX_ID,
};
use ruvio_storage::{profile_scoped_key, KeyValueStore, SecureStore};

/// `DebridSettingsStorage` base key names (Android/iOS actuals).
pub const KEY_ENABLED: &str = "debrid_enabled";
pub const KEY_CLOUD_LIBRARY_ENABLED: &str = "debrid_cloud_library_enabled";
pub const KEY_PREFERRED_RESOLVER_PROVIDER_ID: &str = "debrid_preferred_resolver_provider_id";
pub const KEY_INSTANT_PLAYBACK_PREPARATION_LIMIT: &str =
    "debrid_instant_playback_preparation_limit";
pub const KEY_STREAM_MAX_RESULTS: &str = "debrid_stream_max_results";
pub const KEY_STREAM_SORT_MODE: &str = "debrid_stream_sort_mode";
pub const KEY_STREAM_MINIMUM_QUALITY: &str = "debrid_stream_minimum_quality";
pub const KEY_STREAM_DOLBY_VISION_FILTER: &str = "debrid_stream_dolby_vision_filter";
pub const KEY_STREAM_HDR_FILTER: &str = "debrid_stream_hdr_filter";
pub const KEY_STREAM_CODEC_FILTER: &str = "debrid_stream_codec_filter";
pub const KEY_STREAM_PREFERENCES: &str = "debrid_stream_preferences";
pub const KEY_STREAM_NAME_TEMPLATE: &str = "debrid_stream_name_template";
pub const KEY_STREAM_DESCRIPTION_TEMPLATE: &str = "debrid_stream_description_template";
pub const KEY_FORMAT_SERVER_RESULTS: &str = "debrid_format_server_results";
/// Phase 5 mutation-gate setting (design §3.3): new persisted Rust
/// key, default `false`, local-only (never synced — a remote
/// payload must not be able to opt this device into account
/// mutations). Enforced by provider clients from step 4.
pub const KEY_ALLOW_ACCOUNT_MUTATIONS: &str = "debrid_allow_account_mutations";
/// Pending device-authorization payload prefix (SecureStore).
pub const KEY_PENDING_DEVICE_AUTHORIZATION_PREFIX: &str =
    "debrid_pending_device_authorization_";

/// Kotlin `DebridStreamFormatterDefaults` (exact strings;
/// `DESCRIPTION_TEMPLATE` is blank).
pub const DEFAULT_STREAM_NAME_TEMPLATE: &str = "{stream.resolution::exists[\"{stream.resolution} \"||\"\"]}{service.shortName::exists[\"{service.shortName}\"||\"Cloud\"]}{stream.type::=usenet::or::stream.type::=server[\"\"||\" Instant\"]}";
pub const PREVIOUS_STREAM_NAME_TEMPLATE: &str = "{stream.resolution::exists[\"{stream.resolution} \"||\"\"]}{service.shortName::exists[\"{service.shortName}\"||\"Cloud\"]} Instant";
pub const DEFAULT_STREAM_DESCRIPTION_TEMPLATE: &str = "";
pub const LEGACY_STREAM_NAME_TEMPLATE: &str = "{stream.resolution::=2160p[\"4K \"||\"\"]}{stream.resolution::=1440p[\"QHD \"||\"\"]}{stream.resolution::=1080p[\"FHD \"||\"\"]}{stream.resolution::=720p[\"HD \"||\"\"]}{service.shortName::exists[\"{service.shortName} \"||\"Debrid \"]}{service.cached::istrue[\"Ready\"||\"Not Ready\"]}";
pub const LEGACY_STREAM_DESCRIPTION_TEMPLATE: &str = "{stream.title::exists[\"{stream.title::title} \"||\"\"]}{stream.year::exists[\"({stream.year})\"||\"\"]}\n{stream.quality::exists[\"{stream.quality} \"||\"\"]}{stream.visualTags::exists[\"{stream.visualTags::join(' | ')} \"||\"\"]}{stream.encode::exists[\"{stream.encode} \"||\"\"]}\n{stream.audioTags::exists[\"{stream.audioTags::join(' | ')}\"||\"\"]}{stream.audioTags::exists::and::stream.audioChannels::exists[\" | \"||\"\"]}{stream.audioChannels::exists[\"{stream.audioChannels::join(' | ')}\"||\"\"]}\n{stream.size::>0[\"{stream.size::bytes} \"||\"\"]}{stream.releaseGroup::exists[\"{stream.releaseGroup} \"||\"\"]}{stream.indexer::exists[\"{stream.indexer}\"||\"\"]}\n{service.cached::istrue[\"Ready\"||\"Not Ready\"]}{service.shortName::exists[\" ({service.shortName})\"||\"\"]}{stream.filename::exists[\"\n{stream.filename}\"||\"\"]}";

const SYNC_BOOL_KEYS: &[&str] = &[
    KEY_ENABLED,
    KEY_CLOUD_LIBRARY_ENABLED,
    KEY_FORMAT_SERVER_RESULTS,
];
const SYNC_INT_KEYS: &[&str] = &[KEY_INSTANT_PLAYBACK_PREPARATION_LIMIT, KEY_STREAM_MAX_RESULTS];
const SYNC_STRING_KEYS: &[&str] = &[
    KEY_PREFERRED_RESOLVER_PROVIDER_ID,
    KEY_STREAM_SORT_MODE,
    KEY_STREAM_MINIMUM_QUALITY,
    KEY_STREAM_DOLBY_VISION_FILTER,
    KEY_STREAM_HDR_FILTER,
    KEY_STREAM_CODEC_FILTER,
    KEY_STREAM_PREFERENCES,
    KEY_STREAM_NAME_TEMPLATE,
    KEY_STREAM_DESCRIPTION_TEMPLATE,
];
/// Every key covered by sync export/replace: the Kotlin `syncKeys`
/// list **minus** provider API keys (Q4) and pending payloads.
const SYNC_KEYS: &[&str] = &[
    KEY_ENABLED,
    KEY_CLOUD_LIBRARY_ENABLED,
    KEY_PREFERRED_RESOLVER_PROVIDER_ID,
    KEY_INSTANT_PLAYBACK_PREPARATION_LIMIT,
    KEY_STREAM_MAX_RESULTS,
    KEY_STREAM_SORT_MODE,
    KEY_STREAM_MINIMUM_QUALITY,
    KEY_STREAM_DOLBY_VISION_FILTER,
    KEY_STREAM_HDR_FILTER,
    KEY_STREAM_CODEC_FILTER,
    KEY_STREAM_PREFERENCES,
    KEY_STREAM_NAME_TEMPLATE,
    KEY_STREAM_DESCRIPTION_TEMPLATE,
    KEY_FORMAT_SERVER_RESULTS,
];

fn kv_unavailable() -> anyhow::Error {
    anyhow!("debrid settings storage unavailable")
}

fn secure_unavailable() -> anyhow::Error {
    anyhow!("debrid secure store unavailable")
}

/// Kotlin `providerApiKeyKey` normalization: registered ids
/// canonicalize through the registry; anything else is trimmed,
/// lowercased, and runs of `[^a-z0-9_]` collapse to one `_`.
pub fn normalize_provider_id(provider_id: &str) -> String {
    if let Some(provider) = DebridProviders::by_id(Some(provider_id)) {
        return provider.id;
    }
    let mut out = String::new();
    let mut in_run = false;
    for ch in provider_id.trim().to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' {
            out.push(ch);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    out
}

/// Base (unscoped) SecureStore key for a provider API key:
/// torbox/realdebrid special cases, generic fallback otherwise.
pub fn provider_api_key_base_key(provider_id: &str) -> String {
    match normalize_provider_id(provider_id).as_str() {
        TORBOX_ID => "debrid_torbox_api_key".to_string(),
        REAL_DEBRID_ID => "debrid_real_debrid_api_key".to_string(),
        normalized => format!("debrid_{normalized}_api_key"),
    }
}

/// Base (unscoped) SecureStore key for a pending device
/// authorization payload.
pub fn pending_device_authorization_base_key(provider_id: &str) -> String {
    format!(
        "{KEY_PENDING_DEVICE_AUTHORIZATION_PREFIX}{}",
        normalize_provider_id(provider_id)
    )
}

/// Kotlin `normalizeDebridInstantPlaybackPreparationLimit`:
/// clamp to `0..=5`.
pub fn normalize_instant_playback_preparation_limit(value: i64) -> i64 {
    value.clamp(0, ruvio_models::DEBRID_PREPARE_INSTANT_PLAYBACK_MAX_LIMIT)
}

/// Kotlin `normalizeDebridStreamMaxResults`: `<= 0` → 0, else
/// clamp to `1..=100`.
pub fn normalize_stream_max_results(value: i64) -> i64 {
    if value <= 0 {
        0
    } else {
        value.clamp(1, 100)
    }
}

/// Full Kotlin `DebridStreamPreferences.normalized()` (Phase 5
/// step 5): numeric clamps, empty preferred lists -> default order,
/// release-group lists trimmed/filtered/deduped.
pub fn normalize_stream_preferences(prefs: &DebridStreamPreferences) -> DebridStreamPreferences {
    prefs.normalized()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TemplateKind {
    Name,
    Description,
}

/// Kotlin `normalizeStreamTemplate`: blank → `""`; legacy name →
/// `""`; previous name → current default; legacy description →
/// `""`; anything else verbatim (untrimmed).
fn normalize_stream_template(value: &str, kind: TemplateKind) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match kind {
        TemplateKind::Name if trimmed == LEGACY_STREAM_NAME_TEMPLATE => String::new(),
        TemplateKind::Name if trimmed == PREVIOUS_STREAM_NAME_TEMPLATE => {
            DEFAULT_STREAM_NAME_TEMPLATE.to_string()
        }
        TemplateKind::Description if trimmed == LEGACY_STREAM_DESCRIPTION_TEMPLATE => {
            String::new()
        }
        _ => value.to_string(),
    }
}

pub fn normalize_stream_name_template(value: &str) -> String {
    normalize_stream_template(value, TemplateKind::Name)
}

pub fn normalize_stream_description_template(value: &str) -> String {
    normalize_stream_template(value, TemplateKind::Description)
}

fn sort_mode_to_storage(mode: DebridStreamSortMode) -> &'static str {
    match mode {
        DebridStreamSortMode::Default => "DEFAULT",
        DebridStreamSortMode::QualityDesc => "QUALITY_DESC",
        DebridStreamSortMode::SizeDesc => "SIZE_DESC",
        DebridStreamSortMode::SizeAsc => "SIZE_ASC",
    }
}

fn sort_mode_from_storage(value: &str) -> DebridStreamSortMode {
    match value.trim().to_ascii_uppercase().as_str() {
        "QUALITY_DESC" | "QUALITYDESC" => DebridStreamSortMode::QualityDesc,
        "SIZE_DESC" | "SIZEDESC" => DebridStreamSortMode::SizeDesc,
        "SIZE_ASC" | "SIZEASC" => DebridStreamSortMode::SizeAsc,
        _ => DebridStreamSortMode::Default,
    }
}

fn minimum_quality_to_storage(quality: DebridStreamMinimumQuality) -> &'static str {
    match quality {
        DebridStreamMinimumQuality::Any => "ANY",
        DebridStreamMinimumQuality::P720 => "P720",
        DebridStreamMinimumQuality::P1080 => "P1080",
        DebridStreamMinimumQuality::P2160 => "P2160",
    }
}

fn minimum_quality_from_storage(value: &str) -> DebridStreamMinimumQuality {
    match value.trim().to_ascii_uppercase().as_str() {
        "P720" => DebridStreamMinimumQuality::P720,
        "P1080" => DebridStreamMinimumQuality::P1080,
        "P2160" => DebridStreamMinimumQuality::P2160,
        _ => DebridStreamMinimumQuality::Any,
    }
}

fn feature_filter_to_storage(filter: DebridStreamFeatureFilter) -> &'static str {
    match filter {
        DebridStreamFeatureFilter::Any => "ANY",
        DebridStreamFeatureFilter::Exclude => "EXCLUDE",
        DebridStreamFeatureFilter::Only => "ONLY",
    }
}

fn feature_filter_from_storage(value: &str) -> DebridStreamFeatureFilter {
    match value.trim().to_ascii_uppercase().as_str() {
        "EXCLUDE" => DebridStreamFeatureFilter::Exclude,
        "ONLY" => DebridStreamFeatureFilter::Only,
        _ => DebridStreamFeatureFilter::Any,
    }
}

fn codec_filter_to_storage(filter: DebridStreamCodecFilter) -> &'static str {
    match filter {
        DebridStreamCodecFilter::Any => "ANY",
        DebridStreamCodecFilter::H264 => "H264",
        DebridStreamCodecFilter::Hevc => "HEVC",
        DebridStreamCodecFilter::Av1 => "AV1",
    }
}

fn codec_filter_from_storage(value: &str) -> DebridStreamCodecFilter {
    match value.trim().to_ascii_uppercase().as_str() {
        "H264" => DebridStreamCodecFilter::H264,
        "HEVC" => DebridStreamCodecFilter::Hevc,
        "AV1" => DebridStreamCodecFilter::Av1,
        _ => DebridStreamCodecFilter::Any,
    }
}

// ---- SyncPreferenceJson typed values (core/sync) ----

const TYPE_KEY: &str = "type";
const VALUE_KEY: &str = "value";
const TYPE_STRING: &str = "string";
const TYPE_BOOLEAN: &str = "boolean";
const TYPE_INT: &str = "int";

pub fn encode_sync_string(value: &str) -> Value {
    json!({ TYPE_KEY: TYPE_STRING, VALUE_KEY: value })
}

pub fn encode_sync_boolean(value: bool) -> Value {
    json!({ TYPE_KEY: TYPE_BOOLEAN, VALUE_KEY: value })
}

pub fn encode_sync_int(value: i64) -> Value {
    json!({ TYPE_KEY: TYPE_INT, VALUE_KEY: value })
}

pub fn decode_sync_string(payload: &Value, key: &str) -> Option<String> {
    let entry = payload.get(key)?.as_object()?;
    if entry.get(TYPE_KEY)?.as_str()? != TYPE_STRING {
        return None;
    }
    match entry.get(VALUE_KEY)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub fn decode_sync_boolean(payload: &Value, key: &str) -> Option<bool> {
    let entry = payload.get(key)?.as_object()?;
    if entry.get(TYPE_KEY)?.as_str()? != TYPE_BOOLEAN {
        return None;
    }
    entry.get(VALUE_KEY)?.as_bool()
}

pub fn decode_sync_int(payload: &Value, key: &str) -> Option<i64> {
    let entry = payload.get(key)?.as_object()?;
    if entry.get(TYPE_KEY)?.as_str()? != TYPE_INT {
        return None;
    }
    match entry.get(VALUE_KEY)? {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

// ---- Repository ----

/// Visible providers with a configured key that can resolve
/// (Kotlin `connectedResolverProviderIds`).
fn connected_resolver_ids(keys: &BTreeMap<String, String>) -> Vec<String> {
    DebridProviders::visible()
        .into_iter()
        .filter(|provider| {
            (provider.supports(DebridProviderCapability::ClientResolve)
                || provider.supports(DebridProviderCapability::LocalTorrentResolve))
                && keys
                    .get(&provider.id)
                    .is_some_and(|k| !k.trim().is_empty())
        })
        .map(|provider| provider.id)
        .collect()
}

fn has_cloud_library_provider(keys: &BTreeMap<String, String>) -> bool {
    DebridProviders::visible().into_iter().any(|provider| {
        provider.supports(DebridProviderCapability::CloudLibrary)
            && keys
                .get(&provider.id)
                .is_some_and(|k| !k.trim().is_empty())
    })
}

/// Kotlin `normalizePreferredResolverProviderId` (in-memory part):
/// keep the saved provider when connected, else first connected.
fn normalize_preferred_id(raw: &str, keys: &BTreeMap<String, String>) -> String {
    let canonical = DebridProviders::by_id(Some(raw))
        .map(|provider| provider.id)
        .unwrap_or_default();
    let connected = connected_resolver_ids(keys);
    if connected.contains(&canonical) {
        return canonical;
    }
    connected.into_iter().next().unwrap_or_default()
}

/// Per-profile debrid settings over kv + SecureStore.
#[derive(Clone)]
pub struct DebridSettingsRepository {
    kv: Arc<dyn KeyValueStore>,
    secure: Arc<dyn SecureStore>,
    profile_id: i64,
}

impl DebridSettingsRepository {
    pub fn new(
        kv: Arc<dyn KeyValueStore>,
        secure: Arc<dyn SecureStore>,
        profile_id: i64,
    ) -> Self {
        Self {
            kv,
            secure,
            profile_id,
        }
    }

    pub fn profile_id(&self) -> i64 {
        self.profile_id
    }

    fn kv_key(&self, base_key: &str) -> String {
        format!(
            "settings_{}",
            profile_scoped_key(base_key, &self.profile_id.to_string())
        )
    }

    fn secure_key(&self, base_key: &str) -> String {
        profile_scoped_key(base_key, &self.profile_id.to_string())
    }

    fn provider_secure_key(&self, provider_id: &str) -> String {
        self.secure_key(&provider_api_key_base_key(provider_id))
    }

    fn pending_secure_key(&self, provider_id: &str) -> String {
        self.secure_key(&pending_device_authorization_base_key(provider_id))
    }

    async fn kv_get(&self, key: &str) -> Result<Option<String>> {
        self.kv.get(key).await.map_err(|_| kv_unavailable())
    }

    async fn kv_put(&self, key: &str, value: &str) -> Result<()> {
        self.kv.put(key, value).await.map_err(|_| kv_unavailable())
    }

    async fn kv_remove(&self, key: &str) -> Result<()> {
        self.kv.remove(key).await.map_err(|_| kv_unavailable())
    }

    async fn secure_get(&self, key: &str) -> Result<Option<String>> {
        self.secure.get(key).await.map_err(|_| secure_unavailable())
    }

    async fn secure_put(&self, key: &str, value: &str) -> Result<()> {
        self.secure.put(key, value).await.map_err(|_| secure_unavailable())
    }

    async fn secure_remove(&self, key: &str) -> Result<()> {
        self.secure.remove(key).await.map_err(|_| secure_unavailable())
    }

    async fn load_bool_option(&self, base_key: &str) -> Result<Option<bool>> {
        Ok(match self.kv_get(&self.kv_key(base_key)).await? {
            Some(text) if text.trim() == "true" => Some(true),
            Some(text) if text.trim() == "false" => Some(false),
            _ => None,
        })
    }

    async fn save_bool(&self, base_key: &str, value: bool) -> Result<()> {
        self.kv_put(
            &self.kv_key(base_key),
            if value { "true" } else { "false" },
        )
        .await
    }

    async fn load_int_option(&self, base_key: &str) -> Result<Option<i64>> {
        Ok(self
            .kv_get(&self.kv_key(base_key))
            .await?
            .and_then(|text| text.trim().parse::<i64>().ok()))
    }

    async fn save_int(&self, base_key: &str, value: i64) -> Result<()> {
        self.kv_put(&self.kv_key(base_key), &value.to_string()).await
    }

    async fn load_stream_preferences(
        &self,
        legacy_max_results: i64,
    ) -> Result<DebridStreamPreferences> {
        let legacy = DebridStreamPreferences {
            max_results: legacy_max_results,
            ..DebridStreamPreferences::default()
        };
        let Some(raw) = self.kv_get(&self.kv_key(KEY_STREAM_PREFERENCES)).await? else {
            return Ok(legacy);
        };
        if raw.trim().is_empty() {
            return Ok(legacy);
        }
        Ok(match serde_json::from_str::<DebridStreamPreferences>(&raw) {
            Ok(prefs) => normalize_stream_preferences(&prefs),
            Err(_) => legacy,
        })
    }

    /// Persist the numeric preferences subset, merging into any
    /// existing JSON object so fields this port does not model yet
    /// (full Kotlin preference lists, step 5) are preserved.
    async fn save_stream_preferences(&self, prefs: &DebridStreamPreferences) -> Result<()> {
        let normalized = normalize_stream_preferences(prefs);
        let mut object: Map<String, Value> =
            match self.kv_get(&self.kv_key(KEY_STREAM_PREFERENCES)).await? {
                Some(raw) => serde_json::from_str::<Value>(&raw)
                    .ok()
                    .and_then(|value| value.as_object().cloned())
                    .unwrap_or_default(),
                None => Map::new(),
            };
        let value = serde_json::to_value(&normalized)
            .map_err(|_| anyhow!("invalid debrid stream preferences"))?;
        if let Some(fields) = value.as_object() {
            for (key, field_value) in fields {
                object.insert(key.clone(), field_value.clone());
            }
        }
        self.kv_put(
            &self.kv_key(KEY_STREAM_PREFERENCES),
            &Value::Object(object).to_string(),
        )
        .await
    }

    /// Kotlin `snapshot()` (loadFromDisk semantics): importer-name
    /// secure keys populate `provider_api_keys` in memory (never
    /// persisted whole; `Debug` redacts them), preferred resolver
    /// and `enabled` are gated on connected visible providers,
    /// numeric/enum/template fields normalize like Kotlin.
    pub async fn snapshot(&self) -> Result<DebridSettings> {
        let defaults = DebridSettings::default();

        let mut provider_api_keys: BTreeMap<String, String> = BTreeMap::new();
        for provider in DebridProviders::all() {
            if let Some(raw) = self.secure_get(&self.provider_secure_key(&provider.id)).await? {
                let key = raw.trim();
                if !key.is_empty() {
                    provider_api_keys.insert(provider.id.clone(), key.to_string());
                }
            }
        }

        let connected = connected_resolver_ids(&provider_api_keys);
        let preferred_raw = self
            .kv_get(&self.kv_key(KEY_PREFERRED_RESOLVER_PROVIDER_ID))
            .await?
            .unwrap_or_default();
        let preferred_resolver_provider_id =
            normalize_preferred_id(&preferred_raw, &provider_api_keys);
        let stored_enabled = self
            .load_bool_option(KEY_ENABLED)
            .await?
            .unwrap_or(defaults.enabled);
        let enabled = stored_enabled && !connected.is_empty();

        let stream_max_results = normalize_stream_max_results(
            self.load_int_option(KEY_STREAM_MAX_RESULTS)
                .await?
                .unwrap_or(defaults.stream_max_results),
        );
        let stream_preferences = self.load_stream_preferences(stream_max_results).await?;

        let sort_mode = match self.kv_get(&self.kv_key(KEY_STREAM_SORT_MODE)).await? {
            Some(raw) => sort_mode_from_storage(&raw),
            None => defaults.stream_sort_mode,
        };
        let minimum_quality =
            match self.kv_get(&self.kv_key(KEY_STREAM_MINIMUM_QUALITY)).await? {
                Some(raw) => minimum_quality_from_storage(&raw),
                None => defaults.stream_minimum_quality,
            };
        let dolby_vision_filter = match self
            .kv_get(&self.kv_key(KEY_STREAM_DOLBY_VISION_FILTER))
            .await?
        {
            Some(raw) => feature_filter_from_storage(&raw),
            None => defaults.stream_dolby_vision_filter,
        };
        let hdr_filter = match self.kv_get(&self.kv_key(KEY_STREAM_HDR_FILTER)).await? {
            Some(raw) => feature_filter_from_storage(&raw),
            None => defaults.stream_hdr_filter,
        };
        let codec_filter = match self.kv_get(&self.kv_key(KEY_STREAM_CODEC_FILTER)).await? {
            Some(raw) => codec_filter_from_storage(&raw),
            None => defaults.stream_codec_filter,
        };

        let stream_name_template =
            match self.kv_get(&self.kv_key(KEY_STREAM_NAME_TEMPLATE)).await? {
                Some(raw) => normalize_stream_name_template(&raw),
                None => DEFAULT_STREAM_NAME_TEMPLATE.to_string(),
            };
        let stream_description_template = match self
            .kv_get(&self.kv_key(KEY_STREAM_DESCRIPTION_TEMPLATE))
            .await?
        {
            Some(raw) => normalize_stream_description_template(&raw),
            None => DEFAULT_STREAM_DESCRIPTION_TEMPLATE.to_string(),
        };

        Ok(DebridSettings {
            enabled,
            cloud_library_enabled: self
                .load_bool_option(KEY_CLOUD_LIBRARY_ENABLED)
                .await?
                .unwrap_or(defaults.cloud_library_enabled),
            provider_api_keys,
            preferred_resolver_provider_id,
            instant_playback_preparation_limit: normalize_instant_playback_preparation_limit(
                self.load_int_option(KEY_INSTANT_PLAYBACK_PREPARATION_LIMIT)
                    .await?
                    .unwrap_or(defaults.instant_playback_preparation_limit),
            ),
            stream_max_results,
            stream_sort_mode: sort_mode,
            stream_minimum_quality: minimum_quality,
            stream_dolby_vision_filter: dolby_vision_filter,
            stream_hdr_filter: hdr_filter,
            stream_codec_filter: codec_filter,
            stream_preferences,
            stream_name_template,
            stream_description_template,
            format_server_results: self
                .load_bool_option(KEY_FORMAT_SERVER_RESULTS)
                .await?
                .unwrap_or(defaults.format_server_results),
        })
    }

    /// The stored API key for a provider (trimmed; `""` when
    /// absent), read from SecureStore per call under the importer
    /// whole-key name — the credential accessor provider clients
    /// use. Unknown ids resolve through the generic normalization.
    pub async fn api_key_for(&self, provider_id: &str) -> Result<String> {
        Ok(self
            .secure_get(&self.provider_secure_key(provider_id))
            .await?
            .map(|key| key.trim().to_string())
            .unwrap_or_default())
    }

    /// Kotlin `setProviderApiKey`: registered providers only
    /// (unknown ids are a no-op), trimmed, blank clears. Writes
    /// SecureStore only — kv is never touched with key material —
    /// then re-normalizes the preferred resolver and disables
    /// link resolving when no resolver provider remains.
    /// An unchanged (trimmed) key is a complete no-op.
    pub async fn set_provider_api_key(&self, provider_id: &str, value: &str) -> Result<()> {
        let Some(provider) = DebridProviders::by_id(Some(provider_id)) else {
            return Ok(());
        };
        let normalized = value.trim();
        if self.api_key_for(&provider.id).await? == normalized {
            return Ok(());
        }
        if normalized.is_empty() {
            self.secure_remove(&self.provider_secure_key(&provider.id))
                .await?;
        } else {
            self.secure_put(&self.provider_secure_key(&provider.id), normalized)
                .await?;
        }

        let snap = self.snapshot().await?;
        let next_preferred =
            normalize_preferred_id(&snap.preferred_resolver_provider_id, &snap.provider_api_keys);
        let raw_preferred = self
            .kv_get(&self.kv_key(KEY_PREFERRED_RESOLVER_PROVIDER_ID))
            .await?
            .unwrap_or_default();
        let raw_canonical = DebridProviders::by_id(Some(&raw_preferred))
            .map(|provider| provider.id)
            .unwrap_or_default();
        if raw_canonical != next_preferred {
            self.kv_put(
                &self.kv_key(KEY_PREFERRED_RESOLVER_PROVIDER_ID),
                &next_preferred,
            )
            .await?;
        }
        if connected_resolver_ids(&snap.provider_api_keys).is_empty()
            && self.load_bool_option(KEY_ENABLED).await? == Some(true)
        {
            self.save_bool(KEY_ENABLED, false).await?;
        }
        Ok(())
    }

    pub async fn set_torbox_api_key(&self, value: &str) -> Result<()> {
        self.set_provider_api_key(TORBOX_ID, value).await
    }

    pub async fn set_real_debrid_api_key(&self, value: &str) -> Result<()> {
        self.set_provider_api_key(REAL_DEBRID_ID, value).await
    }

    pub async fn set_premiumize_api_key(&self, value: &str) -> Result<()> {
        self.set_provider_api_key(PREMIUMIZE_ID, value).await
    }

    /// Kotlin `setEnabled`: refuses to enable with no connected
    /// resolver provider; unchanged is a no-op.
    pub async fn set_enabled(&self, value: bool) -> Result<()> {
        let snap = self.snapshot().await?;
        if value && connected_resolver_ids(&snap.provider_api_keys).is_empty() {
            return Ok(());
        }
        if snap.enabled == value {
            return Ok(());
        }
        self.save_bool(KEY_ENABLED, value).await
    }

    /// Kotlin `setCloudLibraryEnabled`: refuses to enable with no
    /// cloud-library provider connected; unchanged is a no-op.
    pub async fn set_cloud_library_enabled(&self, value: bool) -> Result<()> {
        let snap = self.snapshot().await?;
        if value && !has_cloud_library_provider(&snap.provider_api_keys) {
            return Ok(());
        }
        if snap.cloud_library_enabled == value {
            return Ok(());
        }
        self.save_bool(KEY_CLOUD_LIBRARY_ENABLED, value).await
    }

    /// Kotlin `setPreferredResolverProviderId`: keeps the
    /// requested provider when connected, else the first connected
    /// resolver (or `""`); unchanged is a no-op.
    pub async fn set_preferred_resolver_provider_id(&self, provider_id: &str) -> Result<()> {
        let snap = self.snapshot().await?;
        let connected = connected_resolver_ids(&snap.provider_api_keys);
        let requested = DebridProviders::by_id(Some(provider_id))
            .map(|provider| provider.id)
            .unwrap_or_default();
        let next = connected
            .iter()
            .find(|id| **id == requested)
            .cloned()
            .or_else(|| connected.first().cloned())
            .unwrap_or_default();
        if snap.preferred_resolver_provider_id == next {
            return Ok(());
        }
        self.kv_put(&self.kv_key(KEY_PREFERRED_RESOLVER_PROVIDER_ID), &next)
            .await
    }

    pub async fn set_instant_playback_preparation_limit(&self, value: i64) -> Result<()> {
        let normalized = normalize_instant_playback_preparation_limit(value);
        if self.snapshot().await?.instant_playback_preparation_limit == normalized {
            return Ok(());
        }
        self.save_int(KEY_INSTANT_PLAYBACK_PREPARATION_LIMIT, normalized)
            .await
    }

    pub async fn set_stream_max_results(&self, value: i64) -> Result<()> {
        let normalized = normalize_stream_max_results(value);
        let snap = self.snapshot().await?;
        if snap.stream_max_results == normalized && snap.stream_preferences.max_results == normalized
        {
            return Ok(());
        }
        self.save_int(KEY_STREAM_MAX_RESULTS, normalized).await?;
        let mut prefs = snap.stream_preferences;
        prefs.max_results = normalized;
        self.save_stream_preferences(&prefs).await
    }

    pub async fn set_stream_sort_mode(&self, value: DebridStreamSortMode) -> Result<()> {
        if self.snapshot().await?.stream_sort_mode == value {
            return Ok(());
        }
        self.kv_put(&self.kv_key(KEY_STREAM_SORT_MODE), sort_mode_to_storage(value))
            .await
    }

    pub async fn set_stream_minimum_quality(
        &self,
        value: DebridStreamMinimumQuality,
    ) -> Result<()> {
        if self.snapshot().await?.stream_minimum_quality == value {
            return Ok(());
        }
        self.kv_put(
            &self.kv_key(KEY_STREAM_MINIMUM_QUALITY),
            minimum_quality_to_storage(value),
        )
        .await
    }

    pub async fn set_stream_dolby_vision_filter(
        &self,
        value: DebridStreamFeatureFilter,
    ) -> Result<()> {
        if self.snapshot().await?.stream_dolby_vision_filter == value {
            return Ok(());
        }
        self.kv_put(
            &self.kv_key(KEY_STREAM_DOLBY_VISION_FILTER),
            feature_filter_to_storage(value),
        )
        .await
    }

    pub async fn set_stream_hdr_filter(&self, value: DebridStreamFeatureFilter) -> Result<()> {
        if self.snapshot().await?.stream_hdr_filter == value {
            return Ok(());
        }
        self.kv_put(
            &self.kv_key(KEY_STREAM_HDR_FILTER),
            feature_filter_to_storage(value),
        )
        .await
    }

    pub async fn set_stream_codec_filter(&self, value: DebridStreamCodecFilter) -> Result<()> {
        if self.snapshot().await?.stream_codec_filter == value {
            return Ok(());
        }
        self.kv_put(
            &self.kv_key(KEY_STREAM_CODEC_FILTER),
            codec_filter_to_storage(value),
        )
        .await
    }

    /// Kotlin `setStreamPreferences` (numeric subset): persists
    /// the normalized preferences and mirrors `maxResults` into
    /// the legacy stream-max-results key.
    pub async fn set_stream_preferences(&self, value: &DebridStreamPreferences) -> Result<()> {
        let normalized = normalize_stream_preferences(value);
        let snap = self.snapshot().await?;
        if snap.stream_preferences == normalized
            && snap.stream_max_results == normalized.max_results
        {
            return Ok(());
        }
        self.save_int(KEY_STREAM_MAX_RESULTS, normalized.max_results)
            .await?;
        self.save_stream_preferences(&normalized).await
    }

    pub async fn set_stream_name_template(&self, value: &str) -> Result<()> {
        let normalized = normalize_stream_name_template(value);
        if self.snapshot().await?.stream_name_template == normalized {
            return Ok(());
        }
        self.kv_put(&self.kv_key(KEY_STREAM_NAME_TEMPLATE), &normalized)
            .await
    }

    pub async fn set_stream_description_template(&self, value: &str) -> Result<()> {
        let normalized = normalize_stream_description_template(value);
        if self.snapshot().await?.stream_description_template == normalized {
            return Ok(());
        }
        self.kv_put(&self.kv_key(KEY_STREAM_DESCRIPTION_TEMPLATE), &normalized)
            .await
    }

    pub async fn set_stream_templates(&self, name_template: &str, description_template: &str) -> Result<()> {
        self.kv_put(
            &self.kv_key(KEY_STREAM_NAME_TEMPLATE),
            &normalize_stream_name_template(name_template),
        )
        .await?;
        self.kv_put(
            &self.kv_key(KEY_STREAM_DESCRIPTION_TEMPLATE),
            &normalize_stream_description_template(description_template),
        )
        .await
    }

    pub async fn reset_stream_templates(&self) -> Result<()> {
        self.set_stream_templates(DEFAULT_STREAM_NAME_TEMPLATE, DEFAULT_STREAM_DESCRIPTION_TEMPLATE)
            .await
    }

    pub async fn set_format_server_results(&self, value: bool) -> Result<()> {
        if self.snapshot().await?.format_server_results == value {
            return Ok(());
        }
        self.save_bool(KEY_FORMAT_SERVER_RESULTS, value).await
    }

    /// Mutation-gate opt-in (design §3.3): default `false`.
    /// Local-only: never exported, never replaced from sync.
    pub async fn allow_account_mutations(&self) -> Result<bool> {
        Ok(self
            .load_bool_option(KEY_ALLOW_ACCOUNT_MUTATIONS)
            .await?
            .unwrap_or(false))
    }

    pub async fn set_allow_account_mutations(&self, value: bool) -> Result<()> {
        if self.allow_account_mutations().await? == value {
            return Ok(());
        }
        self.save_bool(KEY_ALLOW_ACCOUNT_MUTATIONS, value).await
    }

    /// Pending device-authorization payload (SecureStore only,
    /// importer whole-key name). Raw stored text, untrimmed —
    /// provider filtering happens in the device-auth flow (step 6).
    pub async fn load_pending_device_authorization(
        &self,
        provider_id: &str,
    ) -> Result<Option<String>> {
        self.secure_get(&self.pending_secure_key(provider_id)).await
    }

    /// Persist a pending payload to SecureStore; blank clears.
    pub async fn save_pending_device_authorization(
        &self,
        provider_id: &str,
        payload: &str,
    ) -> Result<()> {
        if payload.trim().is_empty() {
            return self.clear_pending_device_authorization(provider_id).await;
        }
        self.secure_put(&self.pending_secure_key(provider_id), payload)
            .await
    }

    pub async fn clear_pending_device_authorization(&self, provider_id: &str) -> Result<()> {
        self.secure_remove(&self.pending_secure_key(provider_id)).await
    }

    /// Export stored non-secret fields only, typed values. Secure
    /// credentials are never read here (Q4): the payload
    /// structurally cannot contain an API key or pending payload.
    pub async fn export_to_sync_payload(&self) -> Result<Value> {
        let mut out = Map::new();
        for key in SYNC_BOOL_KEYS {
            if let Some(value) = self.load_bool_option(key).await? {
                out.insert(key.to_string(), encode_sync_boolean(value));
            }
        }
        for key in SYNC_INT_KEYS {
            if let Some(value) = self.load_int_option(key).await? {
                out.insert(key.to_string(), encode_sync_int(value));
            }
        }
        for key in SYNC_STRING_KEYS {
            if let Some(value) = self.kv_get(&self.kv_key(key)).await? {
                out.insert(key.to_string(), encode_sync_string(&value));
            }
        }
        Ok(Value::Object(out))
    }

    /// Replace non-secret fields from a sync payload (remove-all
    /// then apply, Kotlin shape). Provider API key fields and the
    /// mutation gate in the payload are **ignored**; local
    /// SecureStore keys are preserved untouched (Q4).
    ///
    /// Atomic (BL-5): the apply runs as ONE storage transaction
    /// (`KeyValueStore::transact`) — crash-atomic on atomic
    /// backends (Memory/JsonFile/Sqlite/Rehydrating); current
    /// sync-key values are also snapshotted first so a runtime
    /// failure on sequential-default backends restores them
    /// (best-effort) and returns the original sanitized error.
    pub async fn replace_from_sync_payload(&self, payload: &Value) -> Result<()> {
        if !payload.is_object() {
            return Err(anyhow!("invalid debrid sync payload"));
        }
        let mut backup: Vec<(&str, Option<String>)> = Vec::with_capacity(SYNC_KEYS.len());
        for key in SYNC_KEYS {
            backup.push((key, self.kv_get(&self.kv_key(key)).await?));
        }
        match self.apply_replace(payload).await {
            Ok(()) => Ok(()),
            Err(err) => {
                for (key, old) in backup {
                    let kv_key = self.kv_key(key);
                    match old {
                        Some(value) => {
                            let _ = self.kv_put(&kv_key, &value).await;
                        }
                        None => {
                            let _ = self.kv_remove(&kv_key).await;
                        }
                    }
                }
                Err(err)
            }
        }
    }

    async fn apply_replace(&self, payload: &Value) -> Result<()> {
        // Single storage transaction (BL-5, mirrors the TMDB
        // repository): atomic backends leave the complete old
        // or complete new state on crash; sequential-default
        // backends roll back via the caller's backup on a
        // runtime error. SecureStore and the local-only
        // mutations gate are never part of this operation.
        let removals: Vec<String> = SYNC_KEYS.iter().map(|k| self.kv_key(k)).collect();
        let mut puts: Vec<(String, String)> = Vec::new();
        for key in SYNC_BOOL_KEYS {
            if let Some(value) = decode_sync_boolean(payload, key) {
                puts.push((
                    self.kv_key(key),
                    if value { "true" } else { "false" }.to_string(),
                ));
            }
        }
        for key in SYNC_INT_KEYS {
            if let Some(value) = decode_sync_int(payload, key) {
                puts.push((self.kv_key(key), value.to_string()));
            }
        }
        for key in SYNC_STRING_KEYS {
            if let Some(value) = decode_sync_string(payload, key) {
                puts.push((self.kv_key(key), value));
            }
        }
        self.kv
            .transact(&removals, &puts)
            .await
            .map_err(|_| kv_unavailable())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_storage::{import_legacy_dir, InMemorySecureStore, MemoryStore, StoreError};

    const TB: &str = "TB-SENTINEL-SECRET";
    const PM: &str = "PM-SENTINEL-SECRET";
    const RD: &str = "RD-SENTINEL-SECRET";
    const DEVICE: &str = "DEVICE-CODE-SENTINEL";
    const REMOTE: &str = "REMOTE-SENTINEL-SECRET";

    struct Stores {
        kv: Arc<dyn KeyValueStore>,
        secure: Arc<dyn SecureStore>,
    }

    fn stores() -> Stores {
        let kv: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        Stores { kv, secure }
    }

    fn repo(s: &Stores, profile_id: i64) -> DebridSettingsRepository {
        DebridSettingsRepository::new(s.kv.clone(), s.secure.clone(), profile_id)
    }

    fn kv_key(profile_id: i64, base: &str) -> String {
        format!("settings_{base}_{profile_id}")
    }

    /// No sentinel (API key or device code) may appear in any raw
    /// kv key or value. (The raw `MemoryStore` is used directly —
    /// no rehydrating extraction layer can mask a repository leak.)
    async fn assert_kv_sentinel_free(s: &Stores, sentinels: &[&str]) {
        for key in s.kv.keys().await.unwrap() {
            for sentinel in sentinels {
                assert!(!key.contains(sentinel), "kv key leaks {sentinel}: {key}");
            }
            let value = s.kv.get(&key).await.unwrap().unwrap_or_default();
            for sentinel in sentinels {
                assert!(!value.contains(sentinel), "kv[{key}] leaks {sentinel}");
            }
        }
    }

    struct FailingSecure;
    #[async_trait::async_trait]
    impl SecureStore for FailingSecure {
        async fn get(&self, _key: &str) -> ruvio_storage::StoreResult<Option<String>> {
            Err(StoreError::Secure("vault unavailable".to_string()))
        }
        async fn put(&self, _key: &str, _value: &str) -> ruvio_storage::StoreResult<()> {
            Err(StoreError::Secure("vault unavailable".to_string()))
        }
        async fn remove(&self, _key: &str) -> ruvio_storage::StoreResult<()> {
            Err(StoreError::Secure("vault unavailable".to_string()))
        }
        async fn clear_all(&self, _keys: &[&str]) -> ruvio_storage::StoreResult<()> {
            Err(StoreError::Secure("vault unavailable".to_string()))
        }
    }

    struct FailingKv;
    #[async_trait::async_trait]
    impl KeyValueStore for FailingKv {
        async fn get(&self, _key: &str) -> ruvio_storage::StoreResult<Option<String>> {
            Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "disk unavailable",
            )))
        }
        async fn put(&self, _key: &str, _value: &str) -> ruvio_storage::StoreResult<()> {
            Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "disk unavailable",
            )))
        }
        async fn remove(&self, _key: &str) -> ruvio_storage::StoreResult<()> {
            Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "disk unavailable",
            )))
        }
        async fn clear(&self) -> ruvio_storage::StoreResult<()> {
            Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "disk unavailable",
            )))
        }
        async fn keys(&self) -> ruvio_storage::StoreResult<Vec<String>> {
            Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "disk unavailable",
            )))
        }
    }

    /// KV that succeeds `succeed_writes` writes, fails exactly
    /// one write, then succeeds again — so a replace failure
    /// mid-apply must roll back cleanly (TMDB precedent).
    struct FailOnceKv {
        inner: Arc<MemoryStore>,
        succeed_writes: std::sync::atomic::AtomicUsize,
        failed: std::sync::atomic::AtomicBool,
    }

    impl FailOnceKv {
        fn gate_write(&self) -> ruvio_storage::StoreResult<()> {
            use std::sync::atomic::Ordering;
            if self.failed.load(Ordering::SeqCst) {
                return Ok(());
            }
            if self.succeed_writes.fetch_sub(1, Ordering::SeqCst) == 0 {
                self.failed.store(true, Ordering::SeqCst);
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "injected write failure",
                )));
            }
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl KeyValueStore for FailOnceKv {
        async fn get(&self, key: &str) -> ruvio_storage::StoreResult<Option<String>> {
            self.inner.get(key).await
        }
        async fn put(&self, key: &str, value: &str) -> ruvio_storage::StoreResult<()> {
            self.gate_write()?;
            self.inner.put(key, value).await
        }
        async fn remove(&self, key: &str) -> ruvio_storage::StoreResult<()> {
            self.gate_write()?;
            self.inner.remove(key).await
        }
        async fn clear(&self) -> ruvio_storage::StoreResult<()> {
            self.inner.clear().await
        }
        async fn keys(&self) -> ruvio_storage::StoreResult<Vec<String>> {
            self.inner.keys().await
        }
    }

    /// Provider keys land in SecureStore under the exact importer
    /// names (trimmed), blank clears, and no kv entry ever carries
    /// key material or even a provider-key name.
    #[tokio::test]
    async fn provider_keys_stay_secure_only_and_blank_clears() {
        let s = stores();
        let r = repo(&s, 1);
        r.set_torbox_api_key(&format!("  {TB}  ")).await.unwrap();
        r.set_premiumize_api_key(PM).await.unwrap();
        r.set_real_debrid_api_key(RD).await.unwrap();

        assert_eq!(s.secure.get("debrid_torbox_api_key_1").await.unwrap().as_deref(), Some(TB));
        assert_eq!(s.secure.get("debrid_premiumize_api_key_1").await.unwrap().as_deref(), Some(PM));
        assert_eq!(s.secure.get("debrid_real_debrid_api_key_1").await.unwrap().as_deref(), Some(RD));

        assert_eq!(r.api_key_for("TORBOX").await.unwrap(), TB);
        assert_eq!(r.api_key_for("torbox").await.unwrap(), TB);
        assert_eq!(r.api_key_for("Premiumize").await.unwrap(), PM);
        assert_eq!(r.api_key_for("realdebrid").await.unwrap(), RD);
        assert_eq!(r.api_key_for("unknown").await.unwrap(), "");

        for key in s.kv.keys().await.unwrap() {
            assert!(!key.contains("api_key"), "kv must not hold provider key names: {key}");
        }
        assert_kv_sentinel_free(&s, &[TB, PM, RD]).await;

        r.set_torbox_api_key("   ").await.unwrap();
        assert!(s.secure.get("debrid_torbox_api_key_1").await.unwrap().is_none());
        assert_eq!(r.api_key_for(TORBOX_ID).await.unwrap(), "");
    }

    /// Snapshot Debug, configured-credential Debug, and error
    /// strings (Display and Debug) never contain a key sentinel.
    #[tokio::test]
    async fn keys_never_appear_in_debug_output_or_errors() {
        let s = stores();
        let r = repo(&s, 1);
        r.set_torbox_api_key(TB).await.unwrap();
        r.set_premiumize_api_key(PM).await.unwrap();

        let snap = r.snapshot().await.unwrap();
        let debug = format!("{snap:?}");
        assert!(debug.contains("torbox"), "provider ids still print: {debug}");
        assert!(!debug.contains(TB), "snapshot Debug leaks key: {debug}");
        assert!(!debug.contains(PM), "snapshot Debug leaks key: {debug}");

        for credential in snap.configured_services() {
            let text = format!("{credential:?}");
            assert!(!text.contains(TB) && !text.contains(PM), "credential Debug leaks: {text}");
        }

        // SecureStore failure: errors are static, sentinel-free.
        let failing = DebridSettingsRepository::new(
            s.kv.clone(),
            Arc::new(FailingSecure),
            1,
        );
        let err = failing.set_torbox_api_key(TB).await.unwrap_err();
        assert!(!err.to_string().contains(TB), "{err}");
        assert!(!format!("{err:?}").contains(TB), "{err:?}");
        let err = failing.api_key_for(TORBOX_ID).await.unwrap_err();
        assert!(!err.to_string().contains(TB), "{err}");
        let payload = format!(r#"{{"deviceCode":"{DEVICE}"}}"#);
        let err = failing
            .save_pending_device_authorization(TORBOX_ID, &payload)
            .await
            .unwrap_err();
        assert!(!err.to_string().contains(DEVICE), "{err}");
        assert!(!format!("{err:?}").contains(DEVICE), "{err:?}");

        // KV failure: same guarantee on the kv side.
        let failing_kv = DebridSettingsRepository::new(
            Arc::new(FailingKv),
            s.secure.clone(),
            1,
        );
        let err = failing_kv.snapshot().await.unwrap_err();
        assert!(!err.to_string().contains(TB), "{err}");
        assert!(!format!("{err:?}").contains(TB), "{err:?}");
    }

    /// Pending device-authorization payloads round-trip through
    /// SecureStore only (importer name, provider normalization)
    /// and clear on blank/removal.
    #[tokio::test]
    async fn pending_authorization_round_trips_secure_only() {
        let s = stores();
        let r = repo(&s, 2);
        let payload = format!(r#"{{"providerId":"torbox","deviceCode":"{DEVICE}"}}"#);
        r.save_pending_device_authorization("TORBOX", &payload).await.unwrap();

        assert_eq!(
            s.secure
                .get("debrid_pending_device_authorization_torbox_2")
                .await
                .unwrap()
                .as_deref(),
            Some(payload.as_str())
        );
        assert_eq!(
            r.load_pending_device_authorization("torbox").await.unwrap().as_deref(),
            Some(payload.as_str())
        );
        assert_kv_sentinel_free(&s, &[DEVICE]).await;

        r.save_pending_device_authorization(TORBOX_ID, "  ").await.unwrap();
        assert!(r.load_pending_device_authorization(TORBOX_ID).await.unwrap().is_none());

        r.save_pending_device_authorization(TORBOX_ID, &payload).await.unwrap();
        r.clear_pending_device_authorization(TORBOX_ID).await.unwrap();
        assert!(s
            .secure
            .get("debrid_pending_device_authorization_torbox_2")
            .await
            .unwrap()
            .is_none());
    }

    /// Snapshot load: importer-shaped kv/secure state, Kotlin
    /// normalization (clamps, enum names, camelCase preferences,
    /// previous-name template upgrade, resolver gating).
    #[tokio::test]
    async fn snapshot_loads_importer_state_with_kotlin_normalization() {
        let s = stores();
        s.kv.put(&kv_key(1, KEY_ENABLED), "true").await.unwrap();
        s.kv.put(&kv_key(1, KEY_CLOUD_LIBRARY_ENABLED), "false").await.unwrap();
        s.kv.put(&kv_key(1, KEY_PREFERRED_RESOLVER_PROVIDER_ID), "PREMIUMIZE").await.unwrap();
        s.kv.put(&kv_key(1, KEY_INSTANT_PLAYBACK_PREPARATION_LIMIT), "9").await.unwrap();
        s.kv.put(&kv_key(1, KEY_STREAM_MAX_RESULTS), "250").await.unwrap();
        s.kv.put(&kv_key(1, KEY_STREAM_SORT_MODE), "QUALITY_DESC").await.unwrap();
        s.kv.put(&kv_key(1, KEY_STREAM_MINIMUM_QUALITY), "P1080").await.unwrap();
        s.kv.put(&kv_key(1, KEY_STREAM_DOLBY_VISION_FILTER), "EXCLUDE").await.unwrap();
        s.kv.put(&kv_key(1, KEY_STREAM_HDR_FILTER), "ONLY").await.unwrap();
        s.kv.put(&kv_key(1, KEY_STREAM_CODEC_FILTER), "HEVC").await.unwrap();
        s.kv.put(
            &kv_key(1, KEY_STREAM_PREFERENCES),
            r#"{"maxResults":12,"maxPerResolution":3,"futureField":true}"#,
        )
        .await
        .unwrap();
        s.kv.put(&kv_key(1, KEY_STREAM_NAME_TEMPLATE), PREVIOUS_STREAM_NAME_TEMPLATE).await.unwrap();
        s.kv.put(&kv_key(1, KEY_FORMAT_SERVER_RESULTS), "true").await.unwrap();
        s.secure.put("debrid_torbox_api_key_1", &format!(" {TB} ")).await.unwrap();
        s.secure.put("debrid_premiumize_api_key_1", PM).await.unwrap();
        s.secure.put("debrid_real_debrid_api_key_1", RD).await.unwrap();

        let snap = repo(&s, 1).snapshot().await.unwrap();
        assert!(snap.enabled);
        assert!(!snap.cloud_library_enabled);
        assert_eq!(snap.provider_api_keys.get(TORBOX_ID).map(String::as_str), Some(TB));
        assert_eq!(snap.provider_api_keys.get(PREMIUMIZE_ID).map(String::as_str), Some(PM));
        assert_eq!(snap.preferred_resolver_provider_id, PREMIUMIZE_ID);
        assert_eq!(snap.instant_playback_preparation_limit, 5);
        assert_eq!(snap.stream_max_results, 100);
        assert_eq!(snap.stream_sort_mode, DebridStreamSortMode::QualityDesc);
        assert_eq!(snap.stream_minimum_quality, DebridStreamMinimumQuality::P1080);
        assert_eq!(snap.stream_dolby_vision_filter, DebridStreamFeatureFilter::Exclude);
        assert_eq!(snap.stream_hdr_filter, DebridStreamFeatureFilter::Only);
        assert_eq!(snap.stream_codec_filter, DebridStreamCodecFilter::Hevc);
        assert_eq!(snap.stream_preferences.max_results, 12);
        assert_eq!(snap.stream_preferences.max_per_resolution, 3);
        assert_eq!(snap.stream_name_template, DEFAULT_STREAM_NAME_TEMPLATE);
        assert_eq!(snap.stream_description_template, "");
        assert!(snap.format_server_results);
        // RD is hidden: never a configured/resolver service.
        assert!(!snap.configured_services().iter().any(|c| c.provider.id == REAL_DEBRID_ID));
    }

    /// Importer round-trip: a legacy `nuvio_debrid_settings`
    /// document lands keys in SecureStore under the exact names
    /// this repository reads, settings in kv, and no token
    /// substring anywhere in kv.
    #[tokio::test]
    async fn importer_round_trip_places_keys_only_in_secure_store() {
        let dir = std::env::temp_dir().join(format!(
            "ruvio-debrid-import-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nuvio_debrid_settings.json"),
            &format!(
                r#"{{"debrid_enabled_1": true, "debrid_torbox_api_key_1": "{TB}", "debrid_real_debrid_api_key_1": "{RD}", "debrid_pending_device_authorization_premiumize_1": "{{\"providerId\":\"premiumize\",\"deviceCode\":\"{DEVICE}\"}}", "debrid_stream_max_results_1": 25, "debrid_stream_sort_mode_1": "SIZE_DESC"}}"#
            ),
        )
        .unwrap();

        let s = stores();
        let report = import_legacy_dir(&dir, s.kv.as_ref(), s.secure.as_ref())
            .await
            .unwrap();
        assert!(report.complete, "{report:?}");

        let r = repo(&s, 1);
        let snap = r.snapshot().await.unwrap();
        assert!(snap.enabled);
        assert_eq!(r.api_key_for(TORBOX_ID).await.unwrap(), TB);
        assert_eq!(r.api_key_for(REAL_DEBRID_ID).await.unwrap(), RD);
        assert_eq!(snap.stream_max_results, 25);
        assert_eq!(snap.stream_sort_mode, DebridStreamSortMode::SizeDesc);
        let pending = r
            .load_pending_device_authorization(PREMIUMIZE_ID)
            .await
            .unwrap()
            .unwrap();
        assert!(pending.contains(DEVICE));
        assert_kv_sentinel_free(&s, &[TB, RD, DEVICE]).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Setter gating/normalization mirrors Kotlin: enable refused
    /// without a resolver, preferred falls back to first connected,
    /// clamps apply, clearing the last key disables resolving.
    #[tokio::test]
    async fn setters_gate_and_normalize_like_kotlin() {
        let s = stores();
        let r = repo(&s, 1);

        r.set_enabled(true).await.unwrap();
        assert!(!r.snapshot().await.unwrap().enabled);
        assert!(s.kv.get(&kv_key(1, KEY_ENABLED)).await.unwrap().is_none());

        r.set_cloud_library_enabled(false).await.unwrap();
        r.set_cloud_library_enabled(true).await.unwrap();
        assert!(!r.snapshot().await.unwrap().cloud_library_enabled);

        r.set_torbox_api_key(TB).await.unwrap();
        r.set_enabled(true).await.unwrap();
        assert!(r.snapshot().await.unwrap().enabled);
        r.set_cloud_library_enabled(true).await.unwrap();
        assert!(r.snapshot().await.unwrap().cloud_library_enabled);

        r.set_preferred_resolver_provider_id(PREMIUMIZE_ID).await.unwrap();
        assert_eq!(r.snapshot().await.unwrap().preferred_resolver_provider_id, TORBOX_ID);

        r.set_instant_playback_preparation_limit(99).await.unwrap();
        assert_eq!(r.snapshot().await.unwrap().instant_playback_preparation_limit, 5);
        assert_eq!(
            s.kv.get(&kv_key(1, KEY_INSTANT_PLAYBACK_PREPARATION_LIMIT)).await.unwrap().as_deref(),
            Some("5")
        );

        r.set_stream_max_results(250).await.unwrap();
        let snap = r.snapshot().await.unwrap();
        assert_eq!(snap.stream_max_results, 100);
        assert_eq!(snap.stream_preferences.max_results, 100);

        r.set_torbox_api_key("").await.unwrap();
        let snap = r.snapshot().await.unwrap();
        assert!(!snap.enabled);
        assert_eq!(snap.preferred_resolver_provider_id, "");
        assert_eq!(s.kv.get(&kv_key(1, KEY_ENABLED)).await.unwrap().as_deref(), Some("false"));
    }

    /// Stream preferences writes merge into the existing JSON
    /// object: unknown (full-port) fields survive a subset write.
    #[tokio::test]
    async fn stream_preferences_writes_preserve_unknown_fields() {
        let s = stores();
        let r = repo(&s, 1);
        s.kv
            .put(
                &kv_key(1, KEY_STREAM_PREFERENCES),
                r#"{"maxResults":3,"futureField":{"x":1}}"#,
            )
            .await
            .unwrap();

        r.set_stream_max_results(7).await.unwrap();
        let raw = s.kv.get(&kv_key(1, KEY_STREAM_PREFERENCES)).await.unwrap().unwrap();
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["maxResults"], json!(7));
        assert_eq!(value["futureField"]["x"], json!(1));
        assert_eq!(r.snapshot().await.unwrap().stream_preferences.max_results, 7);
    }

    /// Template normalization matches Kotlin exactly.
    #[tokio::test]
    async fn template_normalization_matches_kotlin() {
        let s = stores();
        let r = repo(&s, 1);

        r.set_stream_name_template(PREVIOUS_STREAM_NAME_TEMPLATE).await.unwrap();
        assert_eq!(r.snapshot().await.unwrap().stream_name_template, DEFAULT_STREAM_NAME_TEMPLATE);

        r.set_stream_name_template(LEGACY_STREAM_NAME_TEMPLATE).await.unwrap();
        assert_eq!(r.snapshot().await.unwrap().stream_name_template, "");

        r.set_stream_name_template("   ").await.unwrap();
        assert_eq!(r.snapshot().await.unwrap().stream_name_template, "");

        r.set_stream_description_template(LEGACY_STREAM_DESCRIPTION_TEMPLATE).await.unwrap();
        assert_eq!(r.snapshot().await.unwrap().stream_description_template, "");

        // Non-special values are verbatim (untrimmed) in Kotlin.
        r.set_stream_templates("  custom {x}  ", " desc ").await.unwrap();
        let snap = r.snapshot().await.unwrap();
        assert_eq!(snap.stream_name_template, "  custom {x}  ");
        assert_eq!(snap.stream_description_template, " desc ");

        r.reset_stream_templates().await.unwrap();
        let snap = r.snapshot().await.unwrap();
        assert_eq!(snap.stream_name_template, DEFAULT_STREAM_NAME_TEMPLATE);
        assert_eq!(snap.stream_description_template, "");
    }

    /// Q4: export contains no key material (and never reads the
    /// SecureStore — it succeeds against a failing one); replace
    /// preserves local keys, ignores incoming key fields and the
    /// local-only mutation gate, and applies non-secret fields.
    #[tokio::test]
    async fn sync_export_replace_exclude_and_preserve_keys() {
        let s = stores();
        let r = repo(&s, 1);
        r.set_torbox_api_key(TB).await.unwrap();
        r.set_premiumize_api_key(PM).await.unwrap();
        r.set_enabled(true).await.unwrap();
        r.set_instant_playback_preparation_limit(2).await.unwrap();
        r.set_allow_account_mutations(true).await.unwrap();
        let payload = format!(r#"{{"deviceCode":"{DEVICE}"}}"#);
        r.save_pending_device_authorization(TORBOX_ID, &payload).await.unwrap();

        let export = r.export_to_sync_payload().await.unwrap();
        let exported = export.to_string();
        for sentinel in [TB, PM, RD, DEVICE] {
            assert!(!exported.contains(sentinel), "export leaks {sentinel}: {exported}");
        }
        for base_key in [
            "debrid_torbox_api_key",
            "debrid_premiumize_api_key",
            "debrid_real_debrid_api_key",
            "debrid_pending_device_authorization",
            KEY_ALLOW_ACCOUNT_MUTATIONS,
        ] {
            assert!(export.get(base_key).is_none(), "export carries {base_key}");
        }
        assert_eq!(export["debrid_enabled"], encode_sync_boolean(true));
        assert_eq!(export["debrid_instant_playback_preparation_limit"], encode_sync_int(2));

        // Export never touches the SecureStore.
        let export_failing_secure = DebridSettingsRepository::new(
            s.kv.clone(),
            Arc::new(FailingSecure),
            1,
        )
        .export_to_sync_payload()
        .await
        .unwrap();
        assert_eq!(export_failing_secure, export);

        r.replace_from_sync_payload(&json!({
            "debrid_enabled": encode_sync_boolean(false),
            "debrid_torbox_api_key": encode_sync_string(REMOTE),
            "debrid_premiumize_api_key": encode_sync_string(REMOTE),
            "debrid_real_debrid_api_key": encode_sync_string(REMOTE),
            "debrid_pending_device_authorization_torbox": encode_sync_string(REMOTE),
            "debrid_allow_account_mutations": encode_sync_boolean(false),
            "debrid_stream_name_template": encode_sync_string("remote-name"),
        }))
        .await
        .unwrap();

        let snap = r.snapshot().await.unwrap();
        assert!(!snap.enabled);
        assert_eq!(snap.stream_name_template, "remote-name");
        assert_eq!(r.api_key_for(TORBOX_ID).await.unwrap(), TB);
        assert_eq!(r.api_key_for(PREMIUMIZE_ID).await.unwrap(), PM);
        assert_eq!(
            r.load_pending_device_authorization(TORBOX_ID).await.unwrap().as_deref(),
            Some(payload.as_str())
        );
        assert!(r.allow_account_mutations().await.unwrap());
        let exported_after = r.export_to_sync_payload().await.unwrap().to_string();
        assert!(!exported_after.contains(REMOTE), "{exported_after}");
        assert!(!exported_after.contains(TB), "{exported_after}");

        // Empty replace clears non-secret fields, keys survive.
        r.replace_from_sync_payload(&json!({})).await.unwrap();
        let snap = r.snapshot().await.unwrap();
        assert!(!snap.enabled);
        assert_eq!(snap.stream_name_template, DEFAULT_STREAM_NAME_TEMPLATE);
        assert_eq!(r.api_key_for(TORBOX_ID).await.unwrap(), TB);
    }

    /// Mutation gate: default false, local-only (excluded above),
    /// stored under its own kv key.
    #[tokio::test]
    async fn allow_account_mutations_defaults_false_and_is_local() {
        let s = stores();
        let r = repo(&s, 3);
        assert!(!r.allow_account_mutations().await.unwrap());

        r.set_allow_account_mutations(true).await.unwrap();
        assert!(r.allow_account_mutations().await.unwrap());
        assert_eq!(
            s.kv.get(&kv_key(3, KEY_ALLOW_ACCOUNT_MUTATIONS)).await.unwrap().as_deref(),
            Some("true")
        );

        // Unchanged set is a no-op (still stored once, same value).
        r.set_allow_account_mutations(true).await.unwrap();
        assert!(r.allow_account_mutations().await.unwrap());
    }

    /// Step 8 atomicity: a write failure partway through apply
    /// rolls the kv sync fields back to their exact prior state;
    /// SecureStore contents are untouched either way.
    #[tokio::test]
    async fn sync_replace_rolls_back_on_write_failure() {
        let kv = Arc::new(MemoryStore::new());
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        let seed = DebridSettingsRepository::new(kv.clone(), secure.clone(), 1);
        seed.set_torbox_api_key(TB).await.unwrap();
        seed.set_enabled(true).await.unwrap();
        seed.set_instant_playback_preparation_limit(2).await.unwrap();
        seed.set_stream_name_template("seed-name").await.unwrap();
        let before = seed.export_to_sync_payload().await.unwrap();

        let failing = DebridSettingsRepository::new(
            Arc::new(FailOnceKv {
                inner: kv.clone(),
                succeed_writes: std::sync::atomic::AtomicUsize::new(2),
                failed: std::sync::atomic::AtomicBool::new(false),
            }),
            secure.clone(),
            1,
        );
        let err = failing
            .replace_from_sync_payload(&json!({
                "debrid_enabled": encode_sync_boolean(false),
                "debrid_stream_name_template": encode_sync_string("remote-name"),
            }))
            .await
            .unwrap_err();
        assert!(!err.to_string().contains(TB), "{err}");

        // Rollback restored the exact prior sync state.
        let after = seed.export_to_sync_payload().await.unwrap();
        assert_eq!(after, before);
        let snap = seed.snapshot().await.unwrap();
        assert!(snap.enabled);
        assert_eq!(snap.stream_name_template, "seed-name");
        assert_eq!(seed.api_key_for(TORBOX_ID).await.unwrap(), TB);
    }

    /// Step 8: a hostile payload can never turn on account
    /// mutations (the gate key is local-only and not a sync key).
    #[tokio::test]
    async fn sync_replace_never_turns_on_mutations() {
        let s = stores();
        let r = repo(&s, 1);
        r.set_torbox_api_key(TB).await.unwrap();
        assert!(!r.allow_account_mutations().await.unwrap());

        r.replace_from_sync_payload(&json!({
            "debrid_allow_account_mutations": encode_sync_boolean(true),
            "debrid_enabled": encode_sync_boolean(true),
            "debrid_stream_name_template": encode_sync_string("remote-name"),
        }))
        .await
        .unwrap();

        assert!(
            !r.allow_account_mutations().await.unwrap(),
            "remote payload must not enable account mutations"
        );
        assert_eq!(
            s.kv.get(&kv_key(1, KEY_ALLOW_ACCOUNT_MUTATIONS)).await.unwrap(),
            None
        );
        assert!(!r
            .export_to_sync_payload()
            .await
            .unwrap()
            .to_string()
            .contains(KEY_ALLOW_ACCOUNT_MUTATIONS));
        // The replace itself applied its legitimate fields.
        assert_eq!(
            r.snapshot().await.unwrap().stream_name_template,
            "remote-name"
        );
    }

    /// Step 8: empty and malformed payloads never read, write,
    /// or delete SecureStore keys — proven by running them
    /// against an always-failing SecureStore.
    #[tokio::test]
    async fn sync_replace_empty_and_malformed_never_touch_secure() {
        let s = stores();
        let r = repo(&s, 1);
        r.set_torbox_api_key(TB).await.unwrap();
        let payload = format!(r#"{{"deviceCode":"{DEVICE}"}}"#);
        r.save_pending_device_authorization(TORBOX_ID, &payload)
            .await
            .unwrap();
        r.set_stream_name_template("seed").await.unwrap();

        // Non-object payloads are rejected with storage untouched.
        for bad in [json!([1, 2]), json!("x"), json!(42), Value::Null] {
            assert!(r.replace_from_sync_payload(&bad).await.is_err(), "{bad}");
        }
        assert_eq!(r.snapshot().await.unwrap().stream_name_template, "seed");

        // Empty payload through a repo whose SecureStore always
        // fails: succeeds, proving replace never touches it.
        let blind =
            DebridSettingsRepository::new(s.kv.clone(), Arc::new(FailingSecure), 1);
        blind.replace_from_sync_payload(&json!({})).await.unwrap();

        // Secure contents survived every replace above; only kv
        // sync fields reset to defaults.
        assert_eq!(r.api_key_for(TORBOX_ID).await.unwrap(), TB);
        assert_eq!(
            r.load_pending_device_authorization(TORBOX_ID)
                .await
                .unwrap()
                .as_deref(),
            Some(payload.as_str())
        );
        assert_eq!(
            r.snapshot().await.unwrap().stream_name_template,
            DEFAULT_STREAM_NAME_TEMPLATE
        );
    }

    /// KV wrapper simulating process death after a budget of
    /// write calls (mirrors the TMDB repository double): once
    /// spent, every write fails forever. Dropping the wrapper +
    /// repo and reopening the inner store models a restart.
    struct CrashKv {
        inner: Arc<dyn KeyValueStore>,
        writes_left: std::sync::atomic::AtomicUsize,
        dead: std::sync::atomic::AtomicBool,
    }

    impl CrashKv {
        fn new(inner: Arc<dyn KeyValueStore>, writes_left: usize) -> Self {
            Self {
                inner,
                writes_left: std::sync::atomic::AtomicUsize::new(writes_left),
                dead: std::sync::atomic::AtomicBool::new(false),
            }
        }
        fn gate(&self) -> ruvio_storage::StoreResult<()> {
            use std::sync::atomic::Ordering;
            if self.dead.load(Ordering::SeqCst) {
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "simulated crash",
                )));
            }
            if self.writes_left.fetch_sub(1, Ordering::SeqCst) == 0 {
                self.dead.store(true, Ordering::SeqCst);
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "simulated crash",
                )));
            }
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl KeyValueStore for CrashKv {
        async fn get(&self, key: &str) -> ruvio_storage::StoreResult<Option<String>> {
            self.inner.get(key).await
        }
        async fn put(&self, key: &str, value: &str) -> ruvio_storage::StoreResult<()> {
            self.gate()?;
            self.inner.put(key, value).await
        }
        async fn remove(&self, key: &str) -> ruvio_storage::StoreResult<()> {
            self.gate()?;
            self.inner.remove(key).await
        }
        async fn clear(&self) -> ruvio_storage::StoreResult<()> {
            self.gate()?;
            self.inner.clear().await
        }
        async fn keys(&self) -> ruvio_storage::StoreResult<Vec<String>> {
            self.inner.keys().await
        }
        async fn transact(
            &self,
            removals: &[String],
            puts: &[(String, String)],
        ) -> ruvio_storage::StoreResult<()> {
            self.gate()?;
            self.inner.transact(removals, puts).await
        }
    }

    fn crash_test_dir(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ruvio-{tag}-crash-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// BL-5: sync replace is crash-atomic (mirrors the TMDB
    /// repository test). Simulated process death mid-apply +
    /// reopen yields the complete old state or the complete
    /// new state — never a partial mix. SecureStore keys and
    /// the mutations gate are untouched throughout.
    #[tokio::test]
    async fn sync_replace_is_crash_atomic_across_reopen() {
        let dir = crash_test_dir("debrid");
        let path = dir.join("kv.json");
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        let pending = format!(r#"{{"deviceCode":"{DEVICE}"}}"#);
        let new_payload = json!({
            "debrid_enabled": encode_sync_boolean(false),
            "debrid_stream_name_template": encode_sync_string("remote-name"),
        });
        let expected_new = json!({
            "debrid_enabled": encode_sync_boolean(false),
            "debrid_stream_name_template": encode_sync_string("remote-name"),
        });

        // Seed the complete OLD state on disk.
        let old_export;
        {
            let store =
                ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let seed = DebridSettingsRepository::new(
                Arc::new(store),
                secure.clone(),
                1,
            );
            seed.set_torbox_api_key(TB).await.unwrap();
            seed.set_enabled(true).await.unwrap();
            seed.set_instant_playback_preparation_limit(2).await.unwrap();
            seed.set_stream_name_template("seed-name").await.unwrap();
            seed.save_pending_device_authorization(TORBOX_ID, &pending)
                .await
                .unwrap();
            old_export = seed.export_to_sync_payload().await.unwrap();
        }

        // Crash BEFORE the transaction write lands.
        {
            let store =
                ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = DebridSettingsRepository::new(
                Arc::new(CrashKv::new(Arc::new(store), 0)),
                secure.clone(),
                1,
            );
            assert!(repo.replace_from_sync_payload(&new_payload).await.is_err());
        }
        // Reopen: complete OLD state (or complete new — never partial).
        {
            let store =
                ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = DebridSettingsRepository::new(
                Arc::new(store),
                secure.clone(),
                1,
            );
            let reopened = repo.export_to_sync_payload().await.unwrap();
            assert!(
                reopened == old_export || reopened == expected_new,
                "partial state after crash: {reopened}"
            );
            assert_eq!(reopened, old_export);
            assert_eq!(repo.api_key_for(TORBOX_ID).await.unwrap(), TB);
            assert_eq!(
                repo.load_pending_device_authorization(TORBOX_ID)
                    .await
                    .unwrap()
                    .as_deref(),
                Some(pending.as_str())
            );
            assert!(!repo.allow_account_mutations().await.unwrap());
        }

        // A replace allowed to land, then reopen: complete NEW state.
        {
            let store =
                ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = DebridSettingsRepository::new(
                Arc::new(CrashKv::new(Arc::new(store), 1)),
                secure.clone(),
                1,
            );
            repo.replace_from_sync_payload(&new_payload).await.unwrap();
        }
        {
            let store =
                ruvio_storage::JsonFileStore::open(path.clone()).await.unwrap();
            let repo = DebridSettingsRepository::new(
                Arc::new(store),
                secure.clone(),
                1,
            );
            assert_eq!(repo.export_to_sync_payload().await.unwrap(), expected_new);
            assert_eq!(repo.api_key_for(TORBOX_ID).await.unwrap(), TB);
            assert!(!repo.allow_account_mutations().await.unwrap());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BL-5 through the production wrapper stack:
    /// RehydratingStore over JsonFileStore (the `ruvio-app::open`
    /// composition). Crash before the inner transaction lands →
    /// reopen → complete old state; landed transaction → complete
    /// new state. SecureStore keys and the gate stay untouched.
    #[tokio::test]
    async fn sync_replace_crash_atomic_through_rehydrating_store() {
        use ruvio_storage::RehydratingStore;
        let dir = crash_test_dir("debrid-rehydrating");
        let path = dir.join("kv.json");
        let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
        let pending = format!(r#"{{"deviceCode":"{DEVICE}"}}"#);
        let new_payload = json!({
            "debrid_enabled": encode_sync_boolean(false),
            "debrid_stream_name_template": encode_sync_string("remote-name"),
        });
        let expected_new = json!({
            "debrid_enabled": encode_sync_boolean(false),
            "debrid_stream_name_template": encode_sync_string("remote-name"),
        });

        async fn repo_over(
            path: &std::path::Path,
            secure: Arc<dyn SecureStore>,
            crash_budget: Option<usize>,
        ) -> DebridSettingsRepository {
            let store = ruvio_storage::JsonFileStore::open(path.to_path_buf())
                .await
                .unwrap();
            let inner: Arc<dyn KeyValueStore> = match crash_budget {
                Some(budget) => Arc::new(CrashKv::new(Arc::new(store), budget)),
                None => Arc::new(store),
            };
            let kv: Arc<dyn KeyValueStore> =
                Arc::new(RehydratingStore::new(inner, secure.clone()));
            DebridSettingsRepository::new(kv, secure, 1)
        }

        // Seed OLD state through the wrapper stack.
        let old_export;
        {
            let seed = repo_over(&path, secure.clone(), None).await;
            seed.set_torbox_api_key(TB).await.unwrap();
            seed.set_enabled(true).await.unwrap();
            seed.set_instant_playback_preparation_limit(2).await.unwrap();
            seed.set_stream_name_template("seed-name").await.unwrap();
            seed.save_pending_device_authorization(TORBOX_ID, &pending)
                .await
                .unwrap();
            old_export = seed.export_to_sync_payload().await.unwrap();
        }

        // Crash inside the wrapper, before the inner transaction.
        {
            let repo = repo_over(&path, secure.clone(), Some(0)).await;
            assert!(repo.replace_from_sync_payload(&new_payload).await.is_err());
        }
        {
            let repo = repo_over(&path, secure.clone(), None).await;
            let reopened = repo.export_to_sync_payload().await.unwrap();
            assert!(
                reopened == old_export || reopened == expected_new,
                "partial state after crash: {reopened}"
            );
            assert_eq!(reopened, old_export);
            assert_eq!(repo.api_key_for(TORBOX_ID).await.unwrap(), TB);
            assert_eq!(
                repo.load_pending_device_authorization(TORBOX_ID)
                    .await
                    .unwrap()
                    .as_deref(),
                Some(pending.as_str())
            );
            assert!(!repo.allow_account_mutations().await.unwrap());
        }

        // Landed transaction + reopen: complete NEW state.
        {
            let repo = repo_over(&path, secure.clone(), Some(1)).await;
            repo.replace_from_sync_payload(&new_payload).await.unwrap();
        }
        {
            let repo = repo_over(&path, secure.clone(), None).await;
            assert_eq!(repo.export_to_sync_payload().await.unwrap(), expected_new);
            assert_eq!(repo.api_key_for(TORBOX_ID).await.unwrap(), TB);
            assert!(!repo.allow_account_mutations().await.unwrap());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
