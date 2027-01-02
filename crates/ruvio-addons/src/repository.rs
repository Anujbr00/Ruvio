//! Add-on manager: local list state, manifest refresh jobs,
//! pending-edit queue and the pull → merge → persist → push
//! cycle. Ports `features/addons/AddonRepository.kt` (the
//! `AddonRefreshJobs` included) and the `AddonStorage` expect
//! object (`AddonPlatform.kt` / `.android.kt` formats).
//!
//! Rust shape notes:
//! - The Kotlin singleton object becomes [`AddonRepository`],
//!   a cheaply-cloneable handle over shared state (clone =
//!   same manager, like the object). Generic over the HTTP
//!   transport `H`.
//! - Kotlin fire-and-forget local edits (`removeAddon` etc.)
//!   are async here because persistence is async; storage
//!   failures surface as errors (Kotlin SharedPrefs `apply()`
//!   cannot fail visibly — deliberate divergence).
//! - Push scheduling keeps the 500 ms debounce; a superseded
//!   push task is aborted on reschedule (Kotlin cancels the
//!   previous `Job` and re-checks identity after the delay).
//! - Account/profile providers are synchronous state reads
//!   (Kotlin reads `AuthRepository.state` /
//!   `ProfileRepository.state` inline); the app backs them
//!   with `ruvio-auth` / `ruvio-profiles` state.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::sync::{Mutex, MutexGuard};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;

use ruvio_models::{AddAddonResult, AddonManifest, ManagedAddon};
use ruvio_storage::KeyValueStore;

use crate::sync::{
    apply_edits, decode_pending_edits, encode_pending_edits, AddonAccount, AddonEdit, AddonRow,
    PendingDecode,
    AddonSyncTransport,
};
use crate::{parse_manifest_str, AddonHttpClient};
use ruvio_net::HttpClient;

/// Kotlin `ADDON_PUSH_DEBOUNCE_MS`.
pub const ADDON_PUSH_DEBOUNCE_MS: u64 = 500;

// English `strings.xml` defaults (the app layer localizes UI;
// the manager carries the same message strings Kotlin resolves
// via `getString` at these call sites).
const ERR_ENTER_URL: &str = "Enter an addon URL.";
const ERR_ALREADY_INSTALLED: &str = "That addon is already installed.";
const ERR_LOAD_MANIFEST_FAILED: &str = "Unable to load manifest";
const ERR_PRIMARY_ADDONS_REQUIRED: &str = "This profile uses primary addons.";

// ---------------------------------------------------------------------------
// Storage seam (Kotlin `expect object AddonStorage`)
// ---------------------------------------------------------------------------

/// Installed-addon persistence, per profile. Implementations
/// keep the Kotlin on-device formats (see [`KvAddonStorage`]).
#[async_trait]
pub trait AddonStorage: Send + Sync {
    async fn load_installed_urls(&self, profile_id: i64) -> Result<Vec<String>>;
    async fn save_installed_urls(&self, profile_id: i64, urls: &[String]) -> Result<()>;
    /// Ordered (url, enabled) pairs as stored.
    async fn load_enabled_states(&self, profile_id: i64) -> Result<Vec<(String, bool)>>;
    async fn save_enabled_states(
        &self,
        profile_id: i64,
        states: &[(String, bool)],
    ) -> Result<()>;
    async fn load_pending_edits(&self, profile_id: i64) -> Result<Option<String>>;
    async fn save_pending_edits(
        &self,
        profile_id: i64,
        payload: Option<&str>,
    ) -> Result<()>;
}

/// [`AddonStorage`] over a [`KeyValueStore`] using the exact
/// Kotlin SharedPrefs formats under the `addons_` importer
/// prefix (design §3.2): newline-joined trimmed URLs,
/// `"url\tenabled"` lines, raw pending-edits JSON string.
/// Keys: `addons_installed_manifest_urls_<pid>`,
/// `addons_installed_manifest_enabled_states_<pid>`,
/// `addons_pending_addon_edits_<pid>`.
pub struct KvAddonStorage {
    store: Arc<dyn KeyValueStore>,
}

impl KvAddonStorage {
    pub fn new(store: Arc<dyn KeyValueStore>) -> Self {
        Self { store }
    }

    fn urls_key(profile_id: i64) -> String {
        format!("addons_installed_manifest_urls_{profile_id}")
    }
    fn enabled_key(profile_id: i64) -> String {
        format!("addons_installed_manifest_enabled_states_{profile_id}")
    }
    fn pending_key(profile_id: i64) -> String {
        format!("addons_pending_addon_edits_{profile_id}")
    }
}

#[async_trait]
impl AddonStorage for KvAddonStorage {
    async fn load_installed_urls(&self, profile_id: i64) -> Result<Vec<String>> {
        let raw = self
            .store
            .get(&Self::urls_key(profile_id))
            .await
            .map_err(|e| anyhow!("{e}"))?
            .unwrap_or_default();
        Ok(decode_installed_urls(&raw))
    }

    async fn save_installed_urls(&self, profile_id: i64, urls: &[String]) -> Result<()> {
        self.store
            .put(&Self::urls_key(profile_id), &urls.join("\n"))
            .await
            .map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    async fn load_enabled_states(&self, profile_id: i64) -> Result<Vec<(String, bool)>> {
        let raw = self
            .store
            .get(&Self::enabled_key(profile_id))
            .await
            .map_err(|e| anyhow!("{e}"))?
            .unwrap_or_default();
        Ok(decode_enabled_states(&raw))
    }

    async fn save_enabled_states(
        &self,
        profile_id: i64,
        states: &[(String, bool)],
    ) -> Result<()> {
        let payload = states
            .iter()
            .map(|(url, enabled)| format!("{url}\t{enabled}"))
            .collect::<Vec<_>>()
            .join("\n");
        self.store
            .put(&Self::enabled_key(profile_id), &payload)
            .await
            .map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    async fn load_pending_edits(&self, profile_id: i64) -> Result<Option<String>> {
        Ok(self
            .store
            .get(&Self::pending_key(profile_id))
            .await
            .map_err(|e| anyhow!("{e}"))?)
    }

    async fn save_pending_edits(
        &self,
        profile_id: i64,
        payload: Option<&str>,
    ) -> Result<()> {
        let key = Self::pending_key(profile_id);
        match payload {
            Some(payload) => self
                .store
                .put(&key, payload)
                .await
                .map_err(|e| anyhow!("{e}"))?,
            None => self.store.remove(&key).await.map_err(|e| anyhow!("{e}"))?,
        }
        Ok(())
    }
}

/// Kotlin `loadInstalledAddonUrls`: lines trimmed, blanks dropped.
pub fn decode_installed_urls(raw: &str) -> Vec<String> {
    raw.lines()
        .map(|line| line.trim().to_string())
        .filter(|url| !url.is_empty())
        .collect()
}

/// Kotlin `parseEnabledStateLine`: url before the first tab
/// (trimmed, non-blank required); value after the tab (missing
/// tab → `"true"`), anything other than `"false"` → true.
pub fn parse_enabled_state_line(line: &str) -> Option<(String, bool)> {
    let url = line.split('\t').next().unwrap_or("").trim();
    if url.is_empty() {
        return None;
    }
    let raw_enabled = match line.split_once('\t') {
        Some((_, rest)) => rest.trim().to_lowercase(),
        None => "true".to_string(),
    };
    Some((url.to_string(), raw_enabled != "false"))
}

pub fn decode_enabled_states(raw: &str) -> Vec<(String, bool)> {
    raw.lines().filter_map(parse_enabled_state_line).collect()
}

// ---------------------------------------------------------------------------
// URL helpers (AddonRepository.kt bottom)
// ---------------------------------------------------------------------------

/// Kotlin `ensureManifestSuffix`: trim trailing slashes off the
/// path, append `/manifest.json` unless present, reattach the
/// query after the suffix.
pub fn ensure_manifest_suffix(url: &str) -> String {
    let (path, query) = match url.split_once('?') {
        Some((path, query)) => (path, query),
        None => (url, ""),
    };
    let path = path.trim_end_matches('/');
    let with_suffix = if path.ends_with("/manifest.json") {
        path.to_string()
    } else {
        format!("{path}/manifest.json")
    };
    if query.is_empty() {
        with_suffix
    } else {
        format!("{with_suffix}?{query}")
    }
}

/// Kotlin `dedupeManifestUrls`.
pub fn dedupe_manifest_urls(urls: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    urls.iter()
        .map(|url| ensure_manifest_suffix(url))
        .filter(|url| seen.insert(url.clone()))
        .collect()
}

/// Kotlin `normalizeManifestUrl`: blank → error message;
/// `stremio://` → `https://`, missing scheme → `https://`
/// prepended; fragment dropped; manifest suffix ensured.
pub fn normalize_manifest_url(raw_url: &str) -> std::result::Result<String, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(ERR_ENTER_URL.to_string());
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("stremio://") {
        format!("https://{rest}")
    } else {
        format!("https://{trimmed}")
    };
    let without_fragment = with_scheme.split('#').next().unwrap_or("");
    let (path, query) = match without_fragment.split_once('?') {
        Some((path, query)) => (path, query),
        None => (without_fragment, ""),
    };
    let path = path.trim_end_matches('/');
    let manifest_path = if path.ends_with("/manifest.json") {
        path.to_string()
    } else {
        format!("{path}/manifest.json")
    };
    if query.is_empty() {
        Ok(manifest_path)
    } else {
        Ok(format!("{manifest_path}?{query}"))
    }
}

// ---------------------------------------------------------------------------
// Providers (Kotlin AuthRepository / ProfileRepository state reads)
// ---------------------------------------------------------------------------

/// The account addons may sync to (Kotlin `currentAddonAccount`:
/// authenticated, non-anonymous, non-blank user id + active
/// server URL). `None` = local-only mode.
pub trait AddonAccountProvider: Send + Sync {
    fn current_account(&self) -> Option<AddonAccount>;
}

/// Active profile lookup (Kotlin `ProfileRepository.state`).
pub trait AddonProfileProvider: Send + Sync {
    /// Kotlin `ProfileRepository.activeProfileId`.
    fn active_profile_id(&self) -> i64;
    /// (profileIndex, usesPrimaryAddons) of the active profile,
    /// when one is loaded.
    fn active_profile(&self) -> Option<(i64, bool)>;
}

// ---------------------------------------------------------------------------
// Manager state
// ---------------------------------------------------------------------------

/// Identity of one `AddonSync` incarnation (Kotlin `target`):
/// reference equality becomes generation equality, so a reset
/// (account/profile change) invalidates every captured target.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SyncTarget {
    generation: u64,
    profile_id: i64,
    account: Option<AddonAccount>,
}

/// `AddonRefreshJobs` slot identity: (epoch, sequence). The
/// epoch bumps on `cancelAll`/reset so late completions from a
/// previous generation can never match a replacement job
/// (Kotlin `isCurrent` map check, plus its completed-old-job
/// cleanup race).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RefreshStamp {
    epoch: u64,
    seq: u64,
}

/// §3.3 unreadable-payload gate state, per stored payload.
/// Recomputed from the stored bytes at every load (reset /
/// local load), so the block survives restarts and clears
/// when the bytes are repaired. While any flag is set the
/// manager preserves the stored bytes untouched, reports
/// `payload_unreadable`, and refuses edits and pushes.
#[derive(Debug, Default, Clone, Copy)]
struct Unreadable {
    pending: bool,
    urls: bool,
    enabled: bool,
}

impl Unreadable {
    fn is_active(&self) -> bool {
        self.pending || self.urls || self.enabled
    }

    /// Storage-key suffix of the first blocked payload
    /// (pending > urls > enabled), for reporting.
    fn reason(&self) -> &'static str {
        if self.pending {
            "pending_addon_edits"
        } else if self.urls {
            "installed_manifest_urls"
        } else if self.enabled {
            "installed_manifest_enabled_states"
        } else {
            ""
        }
    }
}

fn unreadable_error(reason: &str) -> anyhow::Error {
    anyhow!(
        "payload_unreadable: stored addon {reason} is unreadable;          edits and sync are refused until the stored data is repaired"
    )
}

#[derive(Debug)]
struct Inner {
    addons: Vec<ManagedAddon>,
    target: SyncTarget,
    pending: Vec<AddonEdit>,
    unreadable: Unreadable,
    initialized: bool,
    pending_tracking_consent: Option<AddonManifest>,
    push_job: Option<JoinHandle<()>>,
    refresh_jobs: HashMap<String, RefreshStamp>,
    refresh_handles: HashMap<String, JoinHandle<()>>,
    next_generation: u64,
    refresh_seq: u64,
    refresh_epoch: u64,
}

impl Inner {
    fn new() -> Self {
        Self {
            addons: Vec::new(),
            target: SyncTarget {
                generation: 0,
                profile_id: 1,
                account: None,
            },
            pending: Vec::new(),
            unreadable: Unreadable::default(),
            initialized: false,
            pending_tracking_consent: None,
            push_job: None,
            refresh_jobs: HashMap::new(),
            refresh_handles: HashMap::new(),
            next_generation: 1,
            refresh_seq: 0,
            refresh_epoch: 0,
        }
    }
}

/// Outcome of the sync cycle's merge phase (see
/// `AddonRepository::merge_phase_locked`).
enum SyncDecision {
    Done,
    Ack(usize),
    Push { rows: Vec<AddonRow>, count: usize },
}

struct MergePhase {
    snapshot_profile: i64,
    snapshot_addons: Vec<ManagedAddon>,
    refresh_urls: Vec<String>,
    decision: SyncDecision,
}

/// The addon manager (Kotlin `object AddonRepository`).
/// Clone-coherent: clones share all state.
pub struct AddonRepository<H: HttpClient + 'static> {
    storage: Arc<dyn AddonStorage>,
    http: AddonHttpClient<H>,
    account_provider: Arc<dyn AddonAccountProvider>,
    profile_provider: Arc<dyn AddonProfileProvider>,
    transport: Arc<dyn AddonSyncTransport>,
    inner: Arc<Mutex<Inner>>,
    sync_mutex: Arc<AsyncMutex<()>>,
    loaded_notify: Arc<Notify>,
}

impl<H: HttpClient + 'static> Clone for AddonRepository<H> {
    fn clone(&self) -> Self {
        Self {
            storage: self.storage.clone(),
            http: self.http.clone(),
            account_provider: self.account_provider.clone(),
            profile_provider: self.profile_provider.clone(),
            transport: self.transport.clone(),
            inner: self.inner.clone(),
            sync_mutex: self.sync_mutex.clone(),
            loaded_notify: self.loaded_notify.clone(),
        }
    }
}

impl<H: HttpClient + 'static> AddonRepository<H> {
    pub fn new(
        storage: Arc<dyn AddonStorage>,
        http: AddonHttpClient<H>,
        account_provider: Arc<dyn AddonAccountProvider>,
        profile_provider: Arc<dyn AddonProfileProvider>,
        transport: Arc<dyn AddonSyncTransport>,
    ) -> Self {
        Self {
            storage,
            http,
            account_provider,
            profile_provider,
            transport,
            inner: Arc::new(Mutex::new(Inner::new())),
            sync_mutex: Arc::new(AsyncMutex::new(())),
            loaded_notify: Arc::new(Notify::new()),
        }
    }

    // -- state reads ---------------------------------------------------------

    /// Current addon list snapshot (Kotlin `uiState.value.addons`).
    /// Lock the shared state. A plain `std` mutex (not tokio's):
    /// Kotlin reads `uiState` synchronously everywhere, and the
    /// only awaits under the lock are storage calls that never
    /// re-enter the manager, so holding it across them cannot
    /// deadlock (worst case a brief thread park). Poison is
    /// recovered rather than propagated.
    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Current addon list snapshot (Kotlin `uiState.value.addons`).
    pub fn addons(&self) -> Vec<ManagedAddon> {
        self.lock_inner().addons.clone()
    }

    /// Async-context alias for [`Self::addons`].
    pub async fn addons_async(&self) -> Vec<ManagedAddon> {
        self.addons()
    }

    /// Kotlin `pendingTrackingConsent`.
    pub async fn pending_tracking_consent(&self) -> Option<AddonManifest> {
        self.lock_inner().pending_tracking_consent.clone()
    }

    /// Pending (unacknowledged) edits of the current sync target.
    pub async fn pending_edits(&self) -> Vec<AddonEdit> {
        self.lock_inner().pending.clone()
    }

    /// §3.3: true while any stored addon payload (pending
    /// edits, installed URLs, enabled states) is unreadable.
    /// Edits and pushes are refused and the stored bytes are
    /// preserved until they are repaired.
    pub fn is_payload_unreadable(&self) -> bool {
        self.lock_inner().unreadable.is_active()
    }

    /// §3.3: storage-key suffix of the blocked payload
    /// (`pending_addon_edits`, `installed_manifest_urls` or
    /// `installed_manifest_enabled_states`), if blocked.
    pub fn unreadable_reason(&self) -> Option<&'static str> {
        let unreadable = self.lock_inner().unreadable;
        unreadable.is_active().then(|| unreadable.reason())
    }

    fn check_editable_locked(&self, inner: &Inner) -> Result<()> {
        if inner.unreadable.is_active() {
            return Err(unreadable_error(inner.unreadable.reason()));
        }
        Ok(())
    }

    fn notify_loaded(&self) {
        self.loaded_notify.notify_one();
    }

    // -- profile/account resolution ------------------------------------------

    fn resolve_effective_profile_id(&self, profile_id: i64) -> i64 {
        if self.is_using_primary_addons() {
            1
        } else {
            profile_id
        }
    }

    /// Kotlin `isUsingPrimaryAddonsFromSecondaryProfile`.
    fn is_using_primary_addons(&self) -> bool {
        self.profile_provider
            .active_profile()
            .is_some_and(|(index, uses_primary)| index != 1 && uses_primary)
    }

    /// Kotlin `isCurrent(target)`.
    fn is_current_locked(&self, inner: &Inner, target: &SyncTarget) -> bool {
        target.generation == inner.target.generation
            && target.account == self.account_provider.current_account()
            && target.profile_id
                == self.resolve_effective_profile_id(self.profile_provider.active_profile_id())
    }

    /// Kotlin `canEdit()`.
    fn can_edit_locked(&self, inner: &Inner) -> bool {
        let current = inner.target.clone();
        self.is_current_locked(inner, &current)
            && !self.is_using_primary_addons()
            && !inner.unreadable.is_active()
    }

    // -- lifecycle -------------------------------------------------------------

    /// Kotlin `initialize` → `loadLocalAddons`.
    pub async fn initialize(&self) -> Result<()> {
        let refresh_urls = self.load_local_addons().await?;
        self.spawn_refreshes(&refresh_urls, false);
        Ok(())
    }

    /// Kotlin `onProfileChanged`.
    pub async fn on_profile_changed(&self, profile_id: i64) -> Result<()> {
        let effective = self.resolve_effective_profile_id(profile_id);
        self.select_sync(effective).await
    }

    /// Kotlin `clearLocalState` → `reset(AddonSync(1, null))`.
    pub async fn clear_local_state(&self) {
        self.reset(1, None).await;
    }

    /// Kotlin `loadLocalAddons`, phased so no state guard is
    /// held across a storage await (spawned pull futures must
    /// stay `Send`; Kotlin's synchronized block is atomic
    /// instead — the apply phase re-checks currency and drops
    /// stale loads, matching its observable outcomes).
    async fn load_local_addons(&self) -> Result<Vec<String>> {
        let profile_id =
            self.resolve_effective_profile_id(self.profile_provider.active_profile_id());
        self.select_sync(profile_id).await?;
        let (initialized, effective_profile, generation) = {
            let inner = self.lock_inner();
            (
                inner.initialized,
                inner.target.profile_id,
                inner.target.generation,
            )
        };
        if initialized {
            // Re-derive the pending block from the stored
            // bytes so an external repair clears it without a
            // restart (and corruption still blocks).
            self.reload_pending().await;
            return Ok(Vec::new());
        }
        let stored_urls = match self.storage.load_installed_urls(effective_profile).await {
            Ok(urls) => urls,
            Err(_) => {
                // §3.3: preserve bytes, report, refuse edits.
                let mut inner = self.lock_inner();
                if inner.target.generation == generation {
                    inner.unreadable.urls = true;
                }
                return Err(unreadable_error("installed_manifest_urls"));
            }
        };
        let stored_urls = dedupe_manifest_urls(&stored_urls);
        let enabled_pairs = match self
            .storage
            .load_enabled_states(effective_profile)
            .await
        {
            Ok(pairs) => pairs,
            Err(_) => {
                let mut inner = self.lock_inner();
                if inner.target.generation == generation {
                    inner.unreadable.enabled = true;
                }
                return Err(unreadable_error("installed_manifest_enabled_states"));
            }
        };
        let enabled: HashMap<String, bool> = enabled_pairs
            .into_iter()
            .map(|(url, enabled)| (ensure_manifest_suffix(&url), enabled))
            .collect();
        let rows = stored_urls
            .iter()
            .map(|url| AddonRow {
                url: url.clone(),
                name: None,
                enabled: enabled.get(url).copied().unwrap_or(true),
                sort_order: 0,
            })
            .collect();
        // Apply phase: drop the load if a reset/profile switch
        // superseded it, or another load already applied.
        let mut inner = self.lock_inner();
        if inner.target.generation != generation || inner.initialized {
            return Ok(Vec::new());
        }
        inner.unreadable.urls = false;
        inner.unreadable.enabled = false;
        Ok(Self::apply_rows_locked(&mut inner, rows))
    }

    async fn select_sync(&self, profile_id: i64) -> Result<()> {
        let account = self.account_provider.current_account();
        let needs_reset = {
            let inner = self.lock_inner();
            inner.target.profile_id != profile_id || inner.target.account != account
        };
        if needs_reset {
            self.reset(profile_id, account).await;
        }
        Ok(())
    }

    /// Kotlin `reset`: cancel children + refresh jobs, swap the
    /// sync target (loading its pending edits), clear state.
    async fn reset(&self, profile_id: i64, account: Option<AddonAccount>) {
        {
            let mut inner = self.lock_inner();
            if let Some(job) = inner.push_job.take() {
                job.abort();
            }
            self.cancel_all_refresh_jobs_locked(&mut inner);
            let generation = inner.next_generation;
            inner.next_generation += 1;
            inner.target = SyncTarget {
                generation,
                profile_id,
                account: account.clone(),
            };
            inner.pending = Vec::new();
            inner.unreadable.pending = false;
            inner.initialized = false;
            inner.addons.clear();
            inner.pending_tracking_consent = None;
        }
        self.load_pending_into(profile_id, &account).await;
        self.notify_loaded();
    }

    /// Load the pending-edits payload for `account` and store
    /// the outcome (pending list + §3.3 pending block), unless
    /// the sync target changed meanwhile. Undecodable bytes
    /// (or a failed read) block edits/push and are preserved
    /// untouched; a readable payload for another account is
    /// dropped silently (Kotlin parity, not blocked).
    async fn load_pending_into(&self, profile_id: i64, account: &Option<AddonAccount>) {
        let generation = {
            let inner = self.lock_inner();
            if inner.target.profile_id != profile_id || inner.target.account != *account {
                return;
            }
            inner.target.generation
        };
        let (pending, blocked) = match account {
            None => (Vec::new(), false),
            Some(account) => match self.storage.load_pending_edits(profile_id).await {
                Ok(Some(payload)) => match decode_pending_edits(&payload, account) {
                    PendingDecode::Edits(edits) => (edits, false),
                    PendingDecode::ForeignAccount => (Vec::new(), false),
                    PendingDecode::Unreadable => (Vec::new(), true),
                },
                Ok(None) => (Vec::new(), false),
                Err(_) => (Vec::new(), true),
            },
        };
        let mut inner = self.lock_inner();
        if inner.target.generation != generation {
            return;
        }
        inner.pending = pending;
        inner.unreadable.pending = blocked;
    }

    async fn reload_pending(&self) {
        let (profile_id, account) = {
            let inner = self.lock_inner();
            (inner.target.profile_id, inner.target.account.clone())
        };
        self.load_pending_into(profile_id, &account).await;
    }

    /// Kotlin `applyRows`: distinct by manifestUrl, keep loaded
    /// manifests, userSetName only when non-blank; returns the
    /// URLs needing a manifest refresh (enabled + unresolved).
    fn apply_rows_locked(inner: &mut Inner, rows: Vec<AddonRow>) -> Vec<String> {
        let mut seen = HashSet::new();
        let existing: HashMap<String, Option<AddonManifest>> = inner
            .addons
            .iter()
            .map(|a| (a.manifest_url.clone(), a.manifest.clone()))
            .collect();
        let mut addons = Vec::new();
        for row in rows {
            let manifest_url = row.manifest_url();
            if !seen.insert(manifest_url.clone()) {
                continue;
            }
            let manifest = existing.get(&manifest_url).cloned().unwrap_or(None);
            let is_refreshing = row.enabled && manifest.is_none();
            addons.push(ManagedAddon {
                manifest_url,
                manifest,
                user_set_name: row.name.filter(|name| !name.trim().is_empty()),
                enabled: row.enabled,
                is_refreshing,
                error_message: None,
            });
        }
        inner.addons = addons;
        inner.initialized = true;
        inner
            .addons
            .iter()
            .filter(|a| a.enabled && a.manifest.is_none())
            .map(|a| a.manifest_url.clone())
            .collect()
    }

    // -- persistence -----------------------------------------------------------

    async fn persist_locked(&self, inner: &Inner) -> Result<()> {
        self.persist_snapshot(inner.target.profile_id, &inner.addons)
            .await
    }

    /// Persist a state snapshot (no lock held by the caller).
    /// The edit paths call this via `persist_locked` under the
    /// lock (Kotlin's synchronized persist); the sync cycle
    /// snapshots and persists lock-free so its spawned future
    /// stays `Send`.
    async fn persist_snapshot(
        &self,
        profile_id: i64,
        addons: &[ManagedAddon],
    ) -> Result<()> {
        let urls = dedupe_manifest_urls(
            &addons.iter().map(|a| a.manifest_url.clone()).collect::<Vec<_>>(),
        );
        self.storage.save_installed_urls(profile_id, &urls).await?;
        let states: Vec<(String, bool)> = addons
            .iter()
            .map(|a| (a.manifest_url.clone(), a.enabled))
            .collect();
        self.storage.save_enabled_states(profile_id, &states).await
    }

    async fn save_pending_locked(&self, inner: &Inner) -> Result<()> {
        let Some(account) = &inner.target.account else {
            return Ok(());
        };
        let payload = encode_pending_edits(account, &inner.pending);
        self.storage
            .save_pending_edits(inner.target.profile_id, payload.as_deref())
            .await
    }

    /// Drop the first `count` pending edits and persist the
    /// remainder — without holding the state lock across the
    /// storage await (the sync cycle runs in a spawned task,
    /// whose future must be `Send`; `std` guards are not).
    /// Kotlin acknowledges inside its synchronized block; the
    /// drop is count-based either way, so edits appended in
    /// the meantime stay pending for the next cycle.
    async fn acknowledge(&self, target: &SyncTarget, count: usize) -> Result<()> {
        let snapshot = {
            let mut inner = self.lock_inner();
            if !self.is_current_locked(&inner, target) {
                return Ok(());
            }
            let drop_count = count.min(inner.pending.len());
            inner.pending.drain(..drop_count);
            (
                inner.target.profile_id,
                inner.target.account.clone(),
                inner.pending.clone(),
            )
        };
        let (profile_id, Some(account), pending) = snapshot else {
            return Ok(());
        };
        let payload = encode_pending_edits(&account, &pending);
        self.storage
            .save_pending_edits(profile_id, payload.as_deref())
            .await
    }

    /// Kotlin `edited`: persist, enqueue (account-bound), schedule push.
    /// Kotlin `edited`, called with the state lock held (as in
    /// Kotlin's synchronized block): persists, enqueues and
    /// schedules. Futures through here are not `Send` (guard
    /// held across storage awaits) — never spawn them; the
    /// sync cycle uses the snapshot paths instead.
    async fn edited_locked(&self, inner: &mut Inner, edit: AddonEdit) -> Result<()> {
        // Defense in depth (§3.3): never persist over blocked
        // bytes, even if a caller skipped its entry check.
        self.check_editable_locked(inner)?;
        self.persist_locked(inner).await?;
        if inner.target.account.is_none() {
            return Ok(());
        }
        inner.pending.push(edit);
        self.save_pending_locked(inner).await?;
        let target = inner.target.clone();
        self.schedule_push_locked(inner, target);
        Ok(())
    }

    /// Kotlin `schedulePush` (500 ms debounce, superseding).
    fn schedule_push_locked(&self, inner: &mut Inner, target: SyncTarget) {
        if let Some(job) = inner.push_job.take() {
            job.abort();
        }
        let this = self.clone();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ADDON_PUSH_DEBOUNCE_MS)).await;
            {
                let mut inner = this.lock_inner();
                inner.push_job = None;
            }
            // Kotlin catches Throwable here and logs; the push
            // is retried on the next edit / retryPendingEdits.
            let _ = this.sync_addons(&target, true).await;
        });
        inner.push_job = Some(handle);
    }

    /// Kotlin `retryPendingEdits`.
    pub async fn retry_pending_edits(&self, profile_id: i64) {
        let mut inner = self.lock_inner();
        if profile_id == inner.target.profile_id
            && self.can_edit_locked(&inner)
            && !inner.pending.is_empty()
            && inner.push_job.is_none()
        {
            let target = inner.target.clone();
            self.schedule_push_locked(&mut inner, target);
        }
    }

    // -- sync cycle --------------------------------------------------------------

    /// Kotlin `pullFromServer`.
    pub async fn pull_from_server(&self, profile_id: i64) -> Result<()> {
        if profile_id != self.profile_provider.active_profile_id() {
            return Ok(());
        }
        let refresh_urls = self.load_local_addons().await?;
        let target = self.lock_inner().target.clone();
        self.spawn_refreshes(&refresh_urls, false);
        self.sync_addons(&target, false).await
    }


    /// Kotlin `syncAddons(target, pendingOnly)`.
    ///
    /// Locking shape differs from Kotlin's single synchronized
    /// section in one respect: the state lock is released
    /// around storage awaits (snapshots instead), because this
    /// cycle runs in a spawned task and `std` mutex guards are
    /// not `Send`. `isCurrent` is re-checked at every phase
    /// boundary and the acknowledge is count-based, matching
    /// Kotlin's observable outcomes (stale completions dropped,
    /// edits made mid-cycle stay pending).
    async fn sync_addons(&self, target: &SyncTarget, pending_only: bool) -> Result<()> {
        let _sync_guard = self.sync_mutex.lock().await;
        {
            let inner = self.lock_inner();
            if !self.is_current_locked(&inner, target)
                || (pending_only && inner.pending.is_empty())
            {
                return Ok(());
            }
        }
        let (remote, total) = self.transport.pull_rows(target.profile_id).await?;
        if let Some(total) = total {
            if total != remote.len() {
                anyhow::bail!(
                    "Incomplete add-on list for profile {}",
                    target.profile_id
                );
            }
        }

        // §3.3: the pull above still fetched, but applying
        // rows (and any push) is refused while a local payload
        // is unreadable — surface the block, touch nothing.
        {
            let inner = self.lock_inner();
            if inner.unreadable.is_active() {
                return Err(unreadable_error(inner.unreadable.reason()));
            }
        }

        // Merge phase (synchronous, lock held only inside):
        // re-read pending, apply rows, snapshot for persistence.
        let Some(phase) = self.merge_phase_locked(target, &remote) else {
            return Ok(());
        };
        self.persist_snapshot(phase.snapshot_profile, &phase.snapshot_addons)
            .await?;
        self.spawn_refreshes(&phase.refresh_urls, false);

        match phase.decision {
            SyncDecision::Done => Ok(()),
            SyncDecision::Ack(count) => self.acknowledge(target, count).await,
            SyncDecision::Push { rows, count } => {
                // Kotlin `AddonSync.push` revalidation (account
                // + raw active profile), before anything sent.
                if target.account.is_none()
                    || target.account != self.account_provider.current_account()
                    || self.profile_provider.active_profile_id() != target.profile_id
                {
                    return Ok(());
                }
                self.transport.push_rows(target.profile_id, &rows).await?;
                self.acknowledge(target, count).await
            }
        }
    }

    /// The merge step of `sync_addons`, fully synchronous so
    /// the state guard never crosses an await: re-check
    /// currency, replay pending edits onto the remote rows,
    /// apply them to the UI state and snapshot everything the
    /// persistence step needs. `None` = target no longer
    /// current (Kotlin returns from inside the locked section).
    fn merge_phase_locked(
        &self,
        target: &SyncTarget,
        remote: &[AddonRow],
    ) -> Option<MergePhase> {
        let mut inner = self.lock_inner();
        if !self.is_current_locked(&inner, target) {
            return None;
        }
        let edits = inner.pending.clone();
        let merged = apply_edits(remote, &edits);
        let refresh_urls = Self::apply_rows_locked(&mut inner, merged.clone());
        let snapshot_profile = inner.target.profile_id;
        let snapshot_addons = inner.addons.clone();
        let decision = if edits.is_empty() || self.is_using_primary_addons() {
            SyncDecision::Done
        } else if merged == remote {
            SyncDecision::Ack(edits.len())
        } else {
            SyncDecision::Push {
                rows: merged,
                count: edits.len(),
            }
        };
        Some(MergePhase {
            snapshot_profile,
            snapshot_addons,
            refresh_urls,
            decision,
        })
    }

    // -- tracking consent --------------------------------------------------------

    pub async fn request_tracking_consent(&self, manifest: AddonManifest) {
        self.lock_inner().pending_tracking_consent = Some(manifest);
    }

    pub async fn dismiss_tracking_consent(&self) {
        self.lock_inner().pending_tracking_consent = None;
    }

    /// Kotlin `installWithTrackingConsent`.
    pub async fn install_with_tracking_consent(
        &self,
        manifest: AddonManifest,
    ) -> Result<AddAddonResult> {
        let target = {
            let mut inner = self.lock_inner();
            inner.pending_tracking_consent = None;
            inner.target.clone()
        };
        self.install_manifest(&target, manifest).await
    }

    // -- add / install -------------------------------------------------------------

    /// Kotlin `addAddon`.
    pub async fn add_addon(&self, raw_url: &str) -> Result<AddAddonResult> {
        {
            let inner = self.lock_inner();
            self.check_editable_locked(&inner)?;
        }
        if self.is_using_primary_addons() {
            return Ok(AddAddonResult::Error(
                ERR_PRIMARY_ADDONS_REQUIRED.to_string(),
            ));
        }
        let target = self.lock_inner().target.clone();
        let manifest_url = match normalize_manifest_url(raw_url) {
            Ok(url) => url,
            Err(message) => return Ok(AddAddonResult::Error(message)),
        };
        {
            let inner = self.lock_inner();
            if inner.addons.iter().any(|a| a.manifest_url == manifest_url) {
                return Ok(AddAddonResult::Error(
                    ERR_ALREADY_INSTALLED.to_string(),
                ));
            }
        }
        let manifest = match async {
            let text = self.http.fetch_text(&manifest_url, false).await?;
            parse_manifest_str(&manifest_url, &text)
        }
        .await
        {
            Ok(manifest) => manifest,
            Err(error) => return Ok(AddAddonResult::Error(error_message(&error))),
        };
        if manifest.is_tracking_addon() {
            return Ok(AddAddonResult::TrackingConsentRequired(manifest));
        }
        self.install_manifest(&target, manifest).await
    }

    /// Kotlin `installManifest`.
    async fn install_manifest(
        &self,
        target: &SyncTarget,
        manifest: AddonManifest,
    ) -> Result<AddAddonResult> {
        let url = manifest.transport_url.clone();
        let mut inner = self.lock_inner();
        self.check_editable_locked(&inner)?;
        if !self.is_current_locked(&inner, target) {
            return Ok(AddAddonResult::Error(
                ERR_LOAD_MANIFEST_FAILED.to_string(),
            ));
        }
        if self.is_using_primary_addons() {
            return Ok(AddAddonResult::Error(
                ERR_PRIMARY_ADDONS_REQUIRED.to_string(),
            ));
        }
        if inner.addons.iter().any(|a| a.manifest_url == url) {
            return Ok(AddAddonResult::Error(
                ERR_ALREADY_INSTALLED.to_string(),
            ));
        }
        inner.addons.push(ManagedAddon {
            manifest_url: url.clone(),
            manifest: Some(manifest.clone()),
            user_set_name: None,
            enabled: true,
            is_refreshing: false,
            error_message: None,
        });
        self.edited_locked(&mut inner, AddonEdit::install(url, manifest.name.clone()))
            .await?;
        Ok(AddAddonResult::Success(manifest))
    }

    // -- local edits ---------------------------------------------------------------

    /// Kotlin `removeAddon`.
    pub async fn remove_addon(&self, manifest_url: &str) -> Result<()> {
        let mut inner = self.lock_inner();
        self.check_editable_locked(&inner)?;
        if !self.can_edit_locked(&inner)
            || !inner.addons.iter().any(|a| a.manifest_url == manifest_url)
        {
            return Ok(());
        }
        inner.addons.retain(|a| a.manifest_url != manifest_url);
        self.edited_locked(&mut inner, AddonEdit::remove(manifest_url.to_string()))
            .await
    }

    /// Kotlin `moveAddon`. Returns whether the move happened.
    pub async fn move_addon(&self, from_index: usize, to_index: usize) -> Result<bool> {
        let mut inner = self.lock_inner();
        self.check_editable_locked(&inner)?;
        if !self.can_edit_locked(&inner)
            || from_index >= inner.addons.len()
            || to_index >= inner.addons.len()
            || from_index == to_index
        {
            return Ok(false);
        }
        let edit = AddonEdit::move_(
            inner.addons[from_index].manifest_url.clone(),
            inner.addons[to_index].manifest_url.clone(),
            from_index < to_index,
        );
        let moving = inner.addons.remove(from_index);
        inner.addons.insert(to_index, moving);
        self.edited_locked(&mut inner, edit).await?;
        Ok(true)
    }

    /// Kotlin `setAddonEnabled`.
    pub async fn set_addon_enabled(&self, manifest_url: &str, enabled: bool) -> Result<()> {
        let should_refresh = {
            let mut inner = self.lock_inner();
            self.check_editable_locked(&inner)?;
            if !self.can_edit_locked(&inner) {
                return Ok(());
            }
            let Some(index) = inner
                .addons
                .iter()
                .position(|a| a.manifest_url == manifest_url)
            else {
                return Ok(());
            };
            if inner.addons[index].enabled == enabled {
                return Ok(());
            }
            let should_refresh = enabled
                && inner.addons[index].manifest.is_none()
                && !inner.addons[index].is_refreshing;
            inner.addons[index].enabled = enabled;
            self.edited_locked(
                &mut inner,
                AddonEdit::set_enabled(manifest_url.to_string(), enabled),
            )
            .await?;
            should_refresh
        };
        if should_refresh {
            self.refresh_addon(manifest_url, false);
        }
        Ok(())
    }

    // -- manifest refresh ------------------------------------------------------------

    /// Kotlin `awaitManifestsLoaded`: resolves when the list is
    /// empty, any manifest has loaded, or nothing is refreshing.
    pub async fn await_manifests_loaded(&self) {
        loop {
            {
                let inner = self.lock_inner();
                let done = inner.addons.is_empty()
                    || inner.addons.iter().any(|a| a.manifest.is_some())
                    || inner.addons.iter().all(|a| !a.is_refreshing);
                if done {
                    return;
                }
            }
            self.loaded_notify.notified().await;
        }
    }

    /// Kotlin `refreshAll` (enabled addons, forced).
    pub fn refresh_all(&self) {
        let urls: Vec<String> = {
            let inner = self.lock_inner();
            let mut seen = HashSet::new();
            inner
                .addons
                .iter()
                .filter(|a| a.enabled)
                .map(|a| a.manifest_url.clone())
                .filter(|url| seen.insert(url.clone()))
                .collect()
        };
        for url in urls {
            self.refresh_addon(&url, true);
        }
    }

    /// Kotlin `refreshAddon`: at most one in-flight refresh per
    /// manifest URL (later requests for an active URL are
    /// dropped, `AddonRefreshJobs.start`); the fetch itself runs
    /// in a spawned task and applies only while still current.
    pub fn refresh_addon(&self, manifest_url: &str, force_refresh: bool) {
        let stamp = {
            let mut inner = self.lock_inner();
            if inner.refresh_jobs.contains_key(manifest_url) {
                return;
            }
            inner.refresh_seq += 1;
            let stamp = RefreshStamp {
                epoch: inner.refresh_epoch,
                seq: inner.refresh_seq,
            };
            inner.refresh_jobs.insert(manifest_url.to_string(), stamp);
            stamp
        };
        let this = self.clone();
        let url = manifest_url.to_string();
        let handle = tokio::spawn(async move {
            {
                let mut inner = this.lock_inner();
                if Self::stamp_current(&inner, &url, stamp) {
                    for addon in inner
                        .addons
                        .iter_mut()
                        .filter(|a| a.manifest_url == url)
                    {
                        addon.is_refreshing = true;
                        addon.error_message = None;
                    }
                }
            }
            this.notify_loaded();

            let result = async {
                let text = this.http.fetch_text(&url, force_refresh).await?;
                parse_manifest_str(&url, &text)
            }
            .await;

            {
                let mut inner = this.lock_inner();
                if Self::stamp_current(&inner, &url, stamp) {
                    for addon in inner
                        .addons
                        .iter_mut()
                        .filter(|a| a.manifest_url == url)
                    {
                        match &result {
                            Ok(manifest) => {
                                addon.manifest = Some(manifest.clone());
                                addon.is_refreshing = false;
                                addon.error_message = None;
                            }
                            Err(error) => {
                                addon.is_refreshing = false;
                                addon.error_message = Some(error_message(error));
                            }
                        }
                    }
                }
                if inner.refresh_jobs.get(&url) == Some(&stamp) {
                    inner.refresh_jobs.remove(&url);
                    inner.refresh_handles.remove(&url);
                }
            }
            this.notify_loaded();
        });
        let mut inner = self.lock_inner();
        if inner.refresh_jobs.get(manifest_url) == Some(&stamp) {
            inner.refresh_handles.insert(manifest_url.to_string(), handle);
        } else {
            handle.abort();
        }
    }

    fn stamp_current(inner: &Inner, manifest_url: &str, stamp: RefreshStamp) -> bool {
        inner.refresh_jobs.get(manifest_url) == Some(&stamp)
    }

    fn spawn_refreshes(&self, urls: &[String], force_refresh: bool) {
        for url in urls {
            self.refresh_addon(url, force_refresh);
        }
    }

    /// Kotlin `AddonRefreshJobs.cancelAll`.
    fn cancel_all_refresh_jobs_locked(&self, inner: &mut Inner) {
        inner.refresh_epoch += 1;
        inner.refresh_jobs.clear();
        for (_, handle) in inner.refresh_handles.drain() {
            handle.abort();
        }
        self.notify_loaded();
    }
}

/// Kotlin: `error.message ?: getString(addon_load_manifest_failed)`.
fn error_message(error: &anyhow::Error) -> String {
    let message = error.to_string();
    if message.trim().is_empty() {
        ERR_LOAD_MANIFEST_FAILED.to_string()
    } else {
        message
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::AddonSyncTransport;
    use ruvio_net::{CannedResponse, MockHttpClient};
    use ruvio_storage::MemoryStore;
    use serde_json::json;
    use std::sync::Mutex as StdMutex;

    // ---- providers / transport stubs ---------------------------------------

    #[derive(Clone)]
    struct StubProfiles {
        active: Arc<StdMutex<(i64, Option<(i64, bool)>)>>,
    }
    impl StubProfiles {
        fn new(id: i64, active: Option<(i64, bool)>) -> Self {
            Self {
                active: Arc::new(StdMutex::new((id, active))),
            }
        }
        fn set(&self, id: i64, active: Option<(i64, bool)>) {
            *self.active.lock().unwrap() = (id, active);
        }
    }
    impl AddonProfileProvider for StubProfiles {
        fn active_profile_id(&self) -> i64 {
            self.active.lock().unwrap().0
        }
        fn active_profile(&self) -> Option<(i64, bool)> {
            self.active.lock().unwrap().1
        }
    }

    #[derive(Clone)]
    struct StubAccount {
        account: Arc<StdMutex<Option<AddonAccount>>>,
    }
    impl StubAccount {
        fn new(account: Option<AddonAccount>) -> Self {
            Self {
                account: Arc::new(StdMutex::new(account)),
            }
        }
        fn set(&self, account: Option<AddonAccount>) {
            *self.account.lock().unwrap() = account;
        }
    }
    impl AddonAccountProvider for StubAccount {
        fn current_account(&self) -> Option<AddonAccount> {
            self.account.lock().unwrap().clone()
        }
    }

    /// Release gate for held reads/writes (AddonSyncTest's
    /// `holdRead`/`holdWrite` latches).
    struct Gate {
        open: std::sync::atomic::AtomicBool,
        notify: Notify,
    }
    impl Gate {
        fn open() -> Self {
            Self {
                open: std::sync::atomic::AtomicBool::new(true),
                notify: Notify::new(),
            }
        }
        fn closed() -> Self {
            Self {
                open: std::sync::atomic::AtomicBool::new(false),
                notify: Notify::new(),
            }
        }
        async fn wait(&self) {
            while !self.open.load(std::sync::atomic::Ordering::SeqCst) {
                self.notify.notified().await;
            }
        }
        fn release(&self) {
            self.open.store(true, std::sync::atomic::Ordering::SeqCst);
            self.notify.notify_waiters();
        }
        fn close(&self) {
            self.open.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// In-memory "server": holds the remote row list, records
    /// every push attempt (reindexed, as on the wire), applies
    /// successful pushes to the remote list, and can hold or
    /// fail reads/writes — mirroring AddonSyncTest's dispatcher.
    struct StubTransport {
        remote: StdMutex<(Vec<AddonRow>, Option<usize>)>,
        pulls: StdMutex<Vec<i64>>,
        pushes: StdMutex<Vec<(i64, Vec<AddonRow>)>>,
        fail_pull: std::sync::atomic::AtomicBool,
        fail_push: std::sync::atomic::AtomicBool,
        pull_gate: Arc<Gate>,
        push_gate: Arc<Gate>,
    }
    impl StubTransport {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                remote: StdMutex::new((Vec::new(), None)),
                pulls: StdMutex::new(Vec::new()),
                pushes: StdMutex::new(Vec::new()),
                fail_pull: std::sync::atomic::AtomicBool::new(false),
                fail_push: std::sync::atomic::AtomicBool::new(false),
                pull_gate: Arc::new(Gate::open()),
                push_gate: Arc::new(Gate::open()),
            })
        }
        fn set_remote(&self, rows: Vec<AddonRow>, total: Option<usize>) {
            *self.remote.lock().unwrap() = (rows, total);
        }
        fn remote_rows(&self) -> Vec<AddonRow> {
            self.remote.lock().unwrap().0.clone()
        }
        fn pushes(&self) -> Vec<(i64, Vec<AddonRow>)> {
            self.pushes.lock().unwrap().clone()
        }
        fn pull_count(&self) -> usize {
            self.pulls.lock().unwrap().len()
        }
    }

    #[async_trait]
    impl AddonSyncTransport for StubTransport {
        async fn pull_rows(&self, profile_id: i64) -> Result<(Vec<AddonRow>, Option<usize>)> {
            self.pulls.lock().unwrap().push(profile_id);
            self.pull_gate.wait().await;
            if self.fail_pull.load(std::sync::atomic::Ordering::SeqCst) {
                anyhow::bail!("injected pull failure");
            }
            Ok(self.remote.lock().unwrap().clone())
        }
        async fn push_rows(&self, profile_id: i64, rows: &[AddonRow]) -> Result<()> {
            let recorded = crate::sync::reindex_sort_order(rows);
            self.pushes.lock().unwrap().push((profile_id, recorded.clone()));
            self.push_gate.wait().await;
            if self.fail_push.load(std::sync::atomic::Ordering::SeqCst) {
                anyhow::bail!("injected push failure");
            }
            let len = recorded.len();
            *self.remote.lock().unwrap() = (recorded, Some(len));
            Ok(())
        }
    }

    fn account() -> AddonAccount {
        AddonAccount {
            user_id: "u1".into(),
            server: "https://api.example.test".into(),
        }
    }

    fn manifest_json(name: &str, resources: &[&str]) -> serde_json::Value {
        json!({
            "id": format!("org.{name}"),
            "name": name,
            "version": "1.0.0",
            "types": ["movie"],
            "resources": resources.iter().map(|r| json!({"name": r, "types": ["movie"]})).collect::<Vec<_>>(),
        })
    }

    async fn wait_until<F: Fn() -> bool>(what: &str, f: F) {
        for _ in 0..400 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}");
    }

    struct Rig {
        repo: AddonRepository<Arc<MockHttpClient>>,
        mock: Arc<MockHttpClient>,
        store: Arc<dyn KeyValueStore>,
        storage: Arc<KvAddonStorage>,
        profiles: StubProfiles,
        accounts: StubAccount,
        transport: Arc<StubTransport>,
    }

    fn rig(mock: Arc<MockHttpClient>, account: Option<AddonAccount>) -> Rig {
        let store: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        let storage = Arc::new(KvAddonStorage::new(store.clone()));
        let profiles = StubProfiles::new(1, Some((1, false)));
        let accounts = StubAccount::new(account);
        let transport = StubTransport::new();
        let repo = AddonRepository::new(
            storage.clone(),
            AddonHttpClient::with_http(mock.clone()),
            Arc::new(accounts.clone()),
            Arc::new(profiles.clone()),
            transport.clone(),
        );
        Rig {
            repo,
            mock,
            store,
            storage,
            profiles,
            accounts,
            transport,
        }
    }

    // ---- URL helpers (AddonRepository.kt) -----------------------------------

    #[test]
    fn ensure_suffix_cases() {
        assert_eq!(
            ensure_manifest_suffix("https://one.test/?id=42"),
            "https://one.test/manifest.json?id=42"
        );
        assert_eq!(
            ensure_manifest_suffix("https://two.test/manifest.json"),
            "https://two.test/manifest.json"
        );
        assert_eq!(
            ensure_manifest_suffix("https://x.test/api///"),
            "https://x.test/api/manifest.json"
        );
        assert_eq!(
            ensure_manifest_suffix("https://x.test/?"),
            "https://x.test/manifest.json"
        );
    }

    #[test]
    fn normalize_cases() {
        assert_eq!(normalize_manifest_url("  "), Err(ERR_ENTER_URL.to_string()));
        assert_eq!(
            normalize_manifest_url("example.com/addon").unwrap(),
            "https://example.com/addon/manifest.json"
        );
        assert_eq!(
            normalize_manifest_url("stremio://example.com/a?k=1#frag").unwrap(),
            "https://example.com/a/manifest.json?k=1"
        );
        assert_eq!(
            normalize_manifest_url("http://192.168.1.2:7000/manifest.json").unwrap(),
            "http://192.168.1.2:7000/manifest.json"
        );
    }

    #[test]
    fn dedupe_ensures_suffix_and_keeps_first() {
        let urls = vec![
            "https://a.test".to_string(),
            "https://a.test/manifest.json".to_string(),
            "https://b.test/x".to_string(),
        ];
        assert_eq!(
            dedupe_manifest_urls(&urls),
            vec![
                "https://a.test/manifest.json",
                "https://b.test/x/manifest.json"
            ]
        );
    }

    // ---- storage formats ------------------------------------------------------

    #[tokio::test]
    async fn kv_storage_formats_match_kotlin() {
        let store: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        let storage = KvAddonStorage::new(store.clone());
        storage
            .save_installed_urls(
                2,
                &["https://a/manifest.json".into(), "https://b/manifest.json".into()],
            )
            .await
            .unwrap();
        assert_eq!(
            store
                .get("addons_installed_manifest_urls_2")
                .await
                .unwrap()
                .as_deref(),
            Some("https://a/manifest.json\nhttps://b/manifest.json")
        );
        storage
            .save_enabled_states(
                2,
                &[("https://a/manifest.json".into(), true), ("https://b/manifest.json".into(), false)],
            )
            .await
            .unwrap();
        assert_eq!(
            store
                .get("addons_installed_manifest_enabled_states_2")
                .await
                .unwrap()
                .as_deref(),
            Some("https://a/manifest.json\ttrue\nhttps://b/manifest.json\tfalse")
        );
        // Load side: trimmed lines, blanks dropped, tab rules.
        store
            .put(
                "addons_installed_manifest_urls_2",
                "  https://a/manifest.json \n\nhttps://b/manifest.json\n",
            )
            .await
            .unwrap();
        assert_eq!(
            storage.load_installed_urls(2).await.unwrap(),
            vec!["https://a/manifest.json", "https://b/manifest.json"]
        );
        assert_eq!(
            parse_enabled_state_line("https://a/manifest.json\tfalse"),
            Some(("https://a/manifest.json".into(), false))
        );
        assert_eq!(
            parse_enabled_state_line("https://a/manifest.json"),
            Some(("https://a/manifest.json".into(), true))
        );
        assert_eq!(
            parse_enabled_state_line("https://a/manifest.json\tFALSE "),
            Some(("https://a/manifest.json".into(), false))
        );
        assert_eq!(
            parse_enabled_state_line("https://a/manifest.json\tjunk"),
            Some(("https://a/manifest.json".into(), true))
        );
        assert_eq!(parse_enabled_state_line("  \tfalse"), None);
        assert_eq!(parse_enabled_state_line(""), None);
    }

    // ---- manager local flow -----------------------------------------------------

    #[tokio::test]
    async fn initialize_loads_stored_addons_and_refreshes_enabled_only() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://a.example/manifest.json",
            CannedResponse::json(200, &manifest_json("A", &["catalog"])),
        );
        let rig = rig(mock.clone(), None);
        rig.storage
            .save_installed_urls(
                1,
                &["https://a.example/manifest.json".into(), "https://b.example/manifest.json".into()],
            )
            .await
            .unwrap();
        rig.storage
            .save_enabled_states(1, &[("https://b.example/manifest.json".into(), false)])
            .await
            .unwrap();

        rig.repo.initialize().await.unwrap();
        rig.repo.await_manifests_loaded().await;

        let addons = rig.repo.addons_async().await;
        assert_eq!(addons.len(), 2);
        assert!(addons[0].manifest.is_some(), "enabled addon manifest loaded");
        assert!(!addons[1].enabled);
        assert!(addons[1].manifest.is_none(), "disabled addon not refreshed");
        assert_eq!(rig.mock.requests().len(), 1, "only the enabled addon fetched");
    }

    #[tokio::test]
    async fn add_installs_persists_and_rejects_duplicates() {
        let url = "https://new.example/manifest.json";
        let mock = Arc::new(MockHttpClient::new());
        mock.get(url, CannedResponse::json(200, &manifest_json("New", &["catalog"])));
        let rig = rig(mock.clone(), None);
        rig.repo.initialize().await.unwrap();

        let result = rig.repo.add_addon("new.example").await.unwrap();
        assert!(matches!(result, AddAddonResult::Success(_)), "{result:?}");
        let addons = rig.repo.addons_async().await;
        assert_eq!(addons.len(), 1);
        assert_eq!(addons[0].manifest_url, url);
        assert!(addons[0].manifest.is_some());
        assert_eq!(
            rig.storage.load_installed_urls(1).await.unwrap(),
            vec![url.to_string()]
        );
        assert!(
            rig.repo.pending_edits().await.is_empty(),
            "no account -> edits are not enqueued"
        );

        let dup = rig.repo.add_addon(url).await.unwrap();
        assert_eq!(
            dup,
            AddAddonResult::Error(ERR_ALREADY_INSTALLED.to_string())
        );
        assert_eq!(rig.mock.requests().len(), 1, "duplicate never re-fetched");

        let blank = rig.repo.add_addon("   ").await.unwrap();
        assert_eq!(blank, AddAddonResult::Error(ERR_ENTER_URL.to_string()));
    }

    #[tokio::test]
    async fn tracking_addon_requires_consent_then_installs() {
        let url = "https://track.example/manifest.json";
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            url,
            CannedResponse::json(200, &manifest_json("Track", &["player"])),
        );
        let rig = rig(mock, None);
        rig.repo.initialize().await.unwrap();

        let result = rig.repo.add_addon(url).await.unwrap();
        let AddAddonResult::TrackingConsentRequired(manifest) = result else {
            panic!("expected consent, got {result:?}");
        };
        assert!(rig.repo.addons_async().await.is_empty(), "not installed yet");

        rig.repo.request_tracking_consent(manifest.clone()).await;
        assert!(rig.repo.pending_tracking_consent().await.is_some());
        let installed = rig.repo.install_with_tracking_consent(manifest).await.unwrap();
        assert!(matches!(installed, AddAddonResult::Success(_)));
        assert!(rig.repo.pending_tracking_consent().await.is_none());
        assert_eq!(rig.repo.addons_async().await.len(), 1);
    }

    #[tokio::test]
    async fn local_edits_persist_and_primary_profile_blocks_edits() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://a.example/manifest.json",
            CannedResponse::json(200, &manifest_json("A", &["catalog"])),
        );
        mock.get(
            "https://b.example/manifest.json",
            CannedResponse::json(200, &manifest_json("B", &["catalog"])),
        );
        let rig = rig(mock, None);
        rig.storage
            .save_installed_urls(
                1,
                &["https://a.example/manifest.json".into(), "https://b.example/manifest.json".into()],
            )
            .await
            .unwrap();
        rig.repo.initialize().await.unwrap();
        rig.repo.await_manifests_loaded().await;

        assert!(rig.repo.move_addon(0, 1).await.unwrap());
        assert!(!rig.repo.move_addon(0, 0).await.unwrap());
        assert!(!rig.repo.move_addon(0, 5).await.unwrap());
        let urls: Vec<String> = rig
            .repo
            .addons_async()
            .await
            .iter()
            .map(|a| a.manifest_url.clone())
            .collect();
        assert_eq!(urls[0], "https://b.example/manifest.json");
        assert_eq!(
            rig.storage.load_installed_urls(1).await.unwrap()[0],
            "https://b.example/manifest.json"
        );

        rig.repo
            .set_addon_enabled("https://b.example/manifest.json", false)
            .await
            .unwrap();
        let states = rig.storage.load_enabled_states(1).await.unwrap();
        assert!(states
            .iter()
            .any(|(u, e)| u == "https://b.example/manifest.json" && !e));

        // Secondary profile using primary addons: reads profile
        // 1's list, edits blocked.
        rig.profiles.set(2, Some((2, true)));
        rig.repo.on_profile_changed(2).await.unwrap();
        rig.repo.remove_addon("https://b.example/manifest.json").await.unwrap();
        assert_eq!(rig.repo.addons_async().await.len(), 2, "edit blocked");
        let add = rig.repo.add_addon("https://c.example").await.unwrap();
        assert_eq!(
            add,
            AddAddonResult::Error(ERR_PRIMARY_ADDONS_REQUIRED.to_string())
        );
    }

    #[tokio::test]
    async fn refresh_failure_surfaces_error_message() {
        let mock = Arc::new(MockHttpClient::new()); // no routes: fetch fails
        let rig = rig(mock, None);
        rig.storage
            .save_installed_urls(1, &["https://down.example/manifest.json".into()])
            .await
            .unwrap();
        rig.repo.initialize().await.unwrap();
        rig.repo.await_manifests_loaded().await;
        let addons = rig.repo.addons_async().await;
        assert!(addons[0].manifest.is_none());
        assert!(addons[0].error_message.is_some());
        assert!(ruvio_models::first_enabled_manifest_error(&addons).is_some());
    }

    #[tokio::test]
    async fn duplicate_refresh_shares_the_inflight_slot() {
        let url = "https://slow.example/manifest.json";
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            url,
            CannedResponse::json(200, &manifest_json("Slow", &["catalog"]))
                .delay(Duration::from_millis(200)),
        );
        let rig = rig(mock.clone(), None);
        rig.storage
            .save_installed_urls(1, &[url.to_string()])
            .await
            .unwrap();
        rig.repo.initialize().await.unwrap();
        // Second refresh request while the first is in flight.
        rig.repo.refresh_addon(url, true);
        rig.repo.await_manifests_loaded().await;
        let count = mock
            .requests()
            .iter()
            .filter(|r| r.url == url)
            .count();
        assert_eq!(count, 1, "one in-flight fetch per manifest URL");
        assert!(rig.repo.addons_async().await[0].manifest.is_some());
    }

    // ---- sync cycle (stub transport) -------------------------------------------

    #[tokio::test]
    async fn pending_edit_pushes_full_replace_then_acknowledges() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://a.example/manifest.json",
            CannedResponse::json(200, &manifest_json("A", &["catalog"])),
        );
        let rig = rig(mock, Some(account()));
        rig.storage
            .save_installed_urls(1, &["https://a.example/manifest.json".into()])
            .await
            .unwrap();
        rig.transport.set_remote(
            vec![AddonRow::new("https://a.example/manifest.json")],
            Some(1),
        );
        rig.repo.initialize().await.unwrap();
        rig.repo.await_manifests_loaded().await;

        rig.repo
            .set_addon_enabled("https://a.example/manifest.json", false)
            .await
            .unwrap();
        assert_eq!(rig.repo.pending_edits().await.len(), 1);
        let stored = rig
            .storage
            .load_pending_edits(1)
            .await
            .unwrap()
            .expect("pending payload stored");
        assert_eq!(
            decode_pending_edits(&stored, &account()),
            PendingDecode::Edits(vec![AddonEdit::set_enabled(
                "https://a.example/manifest.json",
                false
            )]),
            "pending payload round-trips for the same account"
        );

        // Debounced push fires ~500 ms later.
        let transport = rig.transport.clone();
        wait_until("push", move || !transport.pushes().is_empty()).await;
        let pushes = rig.transport.pushes();
        assert_eq!(pushes.len(), 1);
        assert_eq!(pushes[0].0, 1);
        assert_eq!(pushes[0].1.len(), 1);
        assert!(!pushes[0].1[0].enabled, "merged state pushed");
        assert_eq!(pushes[0].1[0].sort_order, 0, "sort reindexed");
        for _ in 0..300 {
            if rig.repo.pending_edits().await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            rig.repo.pending_edits().await.is_empty(),
            "pending acknowledged after push"
        );
    }

    #[tokio::test]
    async fn merged_equals_remote_acknowledges_without_pushing() {
        // Another device already applied the same edit: pull
        // returns the row disabled, pending SetEnabled(false)
        // merges to the same list -> ack, no push.
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://a.example/manifest.json",
            CannedResponse::json(200, &manifest_json("A", &["catalog"])),
        );
        let rig = rig(mock, Some(account()));
        rig.storage
            .save_installed_urls(1, &["https://a.example/manifest.json".into()])
            .await
            .unwrap();
        rig.repo.initialize().await.unwrap();
        rig.repo.await_manifests_loaded().await;
        rig.repo
            .set_addon_enabled("https://a.example/manifest.json", false)
            .await
            .unwrap();
        assert_eq!(rig.repo.pending_edits().await.len(), 1);

        rig.transport.set_remote(
            vec![AddonRow {
                url: "https://a.example/manifest.json".into(),
                name: None,
                enabled: false,
                sort_order: 0,
            }],
            Some(1),
        );
        rig.repo.pull_from_server(1).await.unwrap();
        assert!(rig.transport.pushes().is_empty(), "no push when merged == remote");
        assert!(rig.repo.pending_edits().await.is_empty(), "acknowledged");
        assert!(rig.storage.load_pending_edits(1).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn incomplete_pull_aborts_before_merge() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        rig.transport.set_remote(
            vec![AddonRow::new("https://a.example/manifest.json")],
            Some(2), // server says 2, delivered 1
        );
        let err = rig.repo.pull_from_server(1).await.unwrap_err();
        assert!(err.to_string().contains("Incomplete add-on list"), "{err}");
    }


    // ---- phase 4 step 7: AddonSyncTest mirrors -----------------------------
    // Mirrors androidFullHostTest AddonSyncTest.kt scenarios over
    // StubTransport (remote list + hold/fail gates).

    fn sync_url(i: i64) -> String {
        format!("https://server.test/{i}/manifest.json")
    }

    fn remote74() -> Vec<AddonRow> {
        (1..=74)
            .map(|i| AddonRow {
                url: sync_url(i),
                name: Some(format!("Custom {i}")),
                enabled: false,
                sort_order: i - 1,
            })
            .collect()
    }

    async fn seed_local(rig: &Rig, urls: &[String]) {
        rig.storage.save_installed_urls(1, urls).await.unwrap();
        let states: Vec<(String, bool)> = urls.iter().map(|u| (u.clone(), false)).collect();
        rig.storage.save_enabled_states(1, &states).await.unwrap();
    }

    async fn wait_pending_empty(rig: &Rig) {
        for _ in 0..400 {
            if rig.repo.pending_edits().await.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("pending edits never acknowledged");
    }

    async fn wait_pulls(rig: &Rig, at_least: usize) {
        let transport = rig.transport.clone();
        wait_until("pull started", move || transport.pull_count() >= at_least).await;
    }

    async fn wait_pushes(rig: &Rig, at_least: usize) {
        let transport = rig.transport.clone();
        wait_until("push recorded", move || transport.pushes().len() >= at_least).await;
    }

    #[tokio::test]
    async fn install_existing_during_slow_read_keeps_list_without_uploading() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            &sync_url(70),
            CannedResponse::json(200, &manifest_json("Demo", &["catalog"])),
        );
        let rig = rig(mock, Some(account()));
        rig.transport.set_remote(remote74(), Some(74));
        rig.repo.initialize().await.unwrap();

        rig.transport.pull_gate.close();
        let repo = rig.repo.clone();
        let pull = tokio::spawn(async move { repo.pull_from_server(1).await });
        wait_pulls(&rig, 1).await;

        let installed = rig.repo.add_addon(&sync_url(70)).await.unwrap();
        assert!(matches!(installed, AddAddonResult::Success(_)), "{installed:?}");
        rig.transport.pull_gate.release();
        pull.await.unwrap().unwrap();

        assert!(rig.transport.pushes().is_empty(), "merged == remote: no upload");
        wait_pending_empty(&rig).await;
        assert!(rig.storage.load_pending_edits(1).await.unwrap().is_none());
        let stored = rig.storage.load_installed_urls(1).await.unwrap();
        assert_eq!(stored, remote74().iter().map(|r| r.manifest_url()).collect::<Vec<_>>());
        let addons = rig.repo.addons_async().await;
        assert_eq!(addons.len(), 74);
        assert_eq!(addons[69].user_set_name.as_deref(), Some("Custom 70"));
        assert!(!addons[69].enabled, "remote enabled state preserved");
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(rig.transport.pushes().is_empty(), "debounced cycle must not push");
    }

    #[tokio::test]
    async fn remove_cached_during_slow_read_preserves_unseen_rows() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        seed_local(&rig, &[sync_url(70)]).await;
        rig.transport.set_remote(remote74(), Some(74));
        rig.repo.initialize().await.unwrap();

        rig.transport.pull_gate.close();
        let repo = rig.repo.clone();
        let pull = tokio::spawn(async move { repo.pull_from_server(1).await });
        wait_pulls(&rig, 1).await;
        rig.repo.remove_addon(&sync_url(70)).await.unwrap();
        assert!(rig.transport.pushes().is_empty());
        rig.transport.pull_gate.release();
        pull.await.unwrap().unwrap();

        wait_pending_empty(&rig).await;
        let expected: Vec<AddonRow> = remote74()
            .into_iter()
            .filter(|r| r.url != sync_url(70))
            .enumerate()
            .map(|(i, r)| AddonRow {
                sort_order: i as i64,
                ..r
            })
            .collect();
        assert_eq!(rig.transport.pushes()[0].1, expected);
        let stored = rig.storage.load_installed_urls(1).await.unwrap();
        assert_eq!(stored, expected.iter().map(|r| r.manifest_url()).collect::<Vec<_>>());
        assert!(rig.storage.load_pending_edits(1).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn failed_read_keeps_install_for_next_session() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            &sync_url(75),
            CannedResponse::json(200, &manifest_json("Demo", &["catalog"])),
        );
        let rig = rig(mock, Some(account()));
        rig.transport.set_remote(remote74(), Some(74));
        rig.repo.initialize().await.unwrap();

        rig.transport.fail_pull.store(true, std::sync::atomic::Ordering::SeqCst);
        let installed = rig.repo.add_addon(&sync_url(75)).await.unwrap();
        assert!(matches!(installed, AddAddonResult::Success(_)));
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(rig.transport.pushes().is_empty(), "failed read: nothing uploaded");
        assert!(
            rig.storage.load_pending_edits(1).await.unwrap().is_some(),
            "install stays pending"
        );

        rig.transport.fail_pull.store(false, std::sync::atomic::Ordering::SeqCst);
        rig.repo.clear_local_state().await;
        rig.repo.initialize().await.unwrap();
        rig.repo.pull_from_server(1).await.unwrap();
        let uploaded = &rig.transport.pushes()[0].1;
        assert_eq!(uploaded.len(), 75);
        assert_eq!(uploaded[74].url, sync_url(75));
        assert_eq!(uploaded[74].name.as_deref(), Some("Demo"));
        assert!(rig.storage.load_pending_edits(1).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn partial_read_cannot_replace_list_and_foreground_retries_toggle() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        seed_local(&rig, &[sync_url(1)]).await;
        rig.transport.set_remote(vec![remote74()[0].clone()], Some(74));
        rig.repo.initialize().await.unwrap();

        rig.repo.set_addon_enabled(&sync_url(1), true).await.unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(rig.transport.pushes().is_empty(), "partial read must not push");
        assert!(rig.storage.load_pending_edits(1).await.unwrap().is_some());
        assert_eq!(
            rig.storage.load_installed_urls(1).await.unwrap(),
            vec![sync_url(1)],
            "partial read must not replace the local list"
        );

        rig.transport.set_remote(remote74(), Some(74));
        rig.repo.retry_pending_edits(1).await;
        wait_pushes(&rig, 1).await;
        let pushed = rig.transport.pushes()[0].1.clone();
        assert_eq!(pushed.len(), 74);
        assert!(pushed[0].enabled, "toggle applied on retry");
        wait_pending_empty(&rig).await;
    }

    #[tokio::test]
    async fn editing_during_upload_keeps_new_edit_for_next_write() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        let two: Vec<AddonRow> = remote74().into_iter().take(2).collect();
        rig.transport.set_remote(two, Some(2));
        rig.repo.initialize().await.unwrap();
        rig.repo.pull_from_server(1).await.unwrap();
        assert_eq!(rig.repo.addons().len(), 2);
        assert!(rig.transport.pushes().is_empty());

        rig.transport.push_gate.close();
        rig.repo.remove_addon(&sync_url(1)).await.unwrap();
        wait_pushes(&rig, 1).await;
        assert_eq!(
            rig.transport.pushes()[0].1.iter().map(|r| r.url.clone()).collect::<Vec<_>>(),
            vec![sync_url(2)]
        );
        rig.repo.remove_addon(&sync_url(2)).await.unwrap();
        rig.transport.push_gate.release();

        wait_pushes(&rig, 2).await;
        assert!(rig.transport.pushes()[1].1.is_empty(), "second write is empty");
        wait_pending_empty(&rig).await;
        assert!(rig.transport.remote_rows().is_empty());
        assert!(rig.storage.load_installed_urls(1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_upload_retries_edit_against_new_remote_addons() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        rig.transport.set_remote(remote74().into_iter().take(2).collect(), Some(2));
        rig.repo.initialize().await.unwrap();
        rig.repo.pull_from_server(1).await.unwrap();

        rig.transport.fail_push.store(true, std::sync::atomic::Ordering::SeqCst);
        rig.repo.remove_addon(&sync_url(1)).await.unwrap();
        wait_pushes(&rig, 1).await;

        let mut grown = remote74().into_iter().take(2).collect::<Vec<_>>();
        grown.push(AddonRow {
            url: sync_url(3),
            name: Some("Other device".into()),
            enabled: false,
            sort_order: 2,
        });
        rig.transport.set_remote(grown, Some(3));
        rig.transport.fail_push.store(false, std::sync::atomic::Ordering::SeqCst);
        rig.repo.pull_from_server(1).await.unwrap();

        wait_pending_empty(&rig).await;
        let last = rig.transport.pushes().last().unwrap().1.clone();
        assert_eq!(
            last.iter().map(|r| r.url.clone()).collect::<Vec<_>>(),
            vec![sync_url(2), sync_url(3)]
        );
        assert!(rig.storage.load_pending_edits(1).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn stale_reorder_cannot_restore_deleted_list() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        let urls: Vec<String> = remote74().iter().map(|r| r.manifest_url()).collect();
        seed_local(&rig, &urls).await;
        rig.transport.set_remote(Vec::new(), Some(0));
        rig.repo.initialize().await.unwrap();

        assert!(rig.repo.move_addon(0, 1).await.unwrap());
        wait_pending_empty(&rig).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rig.repo.addons().is_empty());
        assert!(rig.transport.pushes().is_empty(), "merged == remote: no write");
    }

    #[tokio::test]
    async fn guest_edits_stay_local_and_foreign_pending_is_ignored() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        let foreign = AddonAccount {
            user_id: "another-user".into(),
            server: "https://api.example.test".into(),
        };
        let payload = crate::sync::encode_pending_edits(
            &foreign,
            &[AddonEdit::remove(sync_url(1))],
        )
        .unwrap();
        rig.store
            .put("addons_pending_addon_edits_1", &payload)
            .await
            .unwrap();
        rig.transport.set_remote(remote74(), Some(74));
        rig.repo.initialize().await.unwrap();
        rig.repo.pull_from_server(1).await.unwrap();
        assert_eq!(rig.repo.addons().len(), 74, "foreign remove ignored");
        assert!(rig.transport.pushes().is_empty());
        assert_eq!(
            rig.store.get("addons_pending_addon_edits_1").await.unwrap().as_deref(),
            Some(payload.as_str())
        );

        // Guest (anonymous -> no account): edits stay local and
        // must not overwrite the foreign pending payload.
        rig.accounts.set(None);
        rig.repo.initialize().await.unwrap();
        rig.repo.remove_addon(&sync_url(2)).await.unwrap();
        assert_eq!(rig.storage.load_installed_urls(1).await.unwrap().len(), 73);
        assert_eq!(
            rig.store.get("addons_pending_addon_edits_1").await.unwrap().as_deref(),
            Some(payload.as_str())
        );
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(rig.transport.pushes().is_empty());
    }

    #[tokio::test]
    async fn profile_change_discards_stale_read_and_defers_edit() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        seed_local(&rig, &[sync_url(1)]).await;
        rig.transport.set_remote(remote74(), Some(74));
        rig.repo.initialize().await.unwrap();

        rig.transport.pull_gate.close();
        let repo = rig.repo.clone();
        let pull = tokio::spawn(async move { repo.pull_from_server(1).await });
        wait_pulls(&rig, 1).await;
        rig.repo.remove_addon(&sync_url(1)).await.unwrap();

        rig.profiles.set(2, Some((2, false)));
        rig.repo.on_profile_changed(2).await.unwrap();
        rig.repo.initialize().await.unwrap();
        rig.transport.pull_gate.release();
        pull.await.unwrap().unwrap();

        assert!(rig.repo.addons().is_empty(), "stale read discarded");
        assert!(rig.storage.load_installed_urls(2).await.unwrap().is_empty());
        assert!(rig.storage.load_pending_edits(2).await.unwrap().is_none());
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(rig.transport.pushes().is_empty());

        rig.profiles.set(1, Some((1, false)));
        rig.repo.on_profile_changed(1).await.unwrap();
        rig.repo.pull_from_server(1).await.unwrap();
        wait_pushes(&rig, 1).await;
        let pushed_urls: Vec<String> = rig.transport.pushes()[0]
            .1
            .iter()
            .map(|r| r.url.clone())
            .collect();
        assert_eq!(pushed_urls, (2..=74).map(sync_url).collect::<Vec<_>>());
        wait_pending_empty(&rig).await;
    }

    #[tokio::test]
    async fn rapid_edits_coalesce_into_one_debounced_push() {
        let rig = rig(Arc::new(MockHttpClient::new()), Some(account()));
        rig.transport.set_remote(remote74().into_iter().take(2).collect(), Some(2));
        rig.repo.initialize().await.unwrap();
        rig.repo.pull_from_server(1).await.unwrap();

        rig.repo.set_addon_enabled(&sync_url(1), true).await.unwrap();
        rig.repo.set_addon_enabled(&sync_url(2), true).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let pushes = rig.transport.pushes();
        assert_eq!(pushes.len(), 1, "debounce coalesces rapid edits");
        assert!(pushes[0].1.iter().all(|r| r.enabled));
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(rig.transport.pushes().len(), 1, "no follow-up push");
        wait_pending_empty(&rig).await;
    }

    #[tokio::test]
    async fn profile_reset_cancels_scheduled_push() {
        let mock = Arc::new(MockHttpClient::new());
        mock.get(
            "https://a.example/manifest.json",
            CannedResponse::json(200, &manifest_json("A", &["catalog"])),
        );
        let rig = rig(mock, Some(account()));
        rig.storage
            .save_installed_urls(1, &["https://a.example/manifest.json".into()])
            .await
            .unwrap();
        rig.repo.initialize().await.unwrap();
        rig.repo.await_manifests_loaded().await;
        rig.repo
            .set_addon_enabled("https://a.example/manifest.json", false)
            .await
            .unwrap();
        // Switch profile before the 500 ms debounce fires.
        rig.profiles.set(2, Some((2, false)));
        rig.repo.on_profile_changed(2).await.unwrap();
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(rig.transport.pushes().is_empty(), "stale push cancelled by reset");
    }
}

#[cfg(test)]
mod unreadable_gate_tests {
    //! Design §3.3: unreadable local payloads are preserved
    //! untouched, edits and pushes are refused (including
    //! after a restart), and repairing the bytes clears the
    //! block. Kotlin's silent pending-drop / tolerant parsing
    //! are deliberate divergences here.

    use super::*;
    use crate::sync::{encode_pending_edits, AddonSyncTransport};
    use ruvio_net::MockHttpClient;
    use ruvio_storage::{KeyValueStore, MemoryStore};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Clone)]
    struct StubProfiles;
    impl AddonProfileProvider for StubProfiles {
        fn active_profile_id(&self) -> i64 {
            1
        }
        fn active_profile(&self) -> Option<(i64, bool)> {
            Some((1, false))
        }
    }

    #[derive(Clone)]
    struct StubAccount(Option<AddonAccount>);
    impl AddonAccountProvider for StubAccount {
        fn current_account(&self) -> Option<AddonAccount> {
            self.0.clone()
        }
    }

    #[derive(Default)]
    struct CountingTransport {
        pull: Mutex<Option<(Vec<AddonRow>, Option<usize>)>>,
        pulls: AtomicUsize,
        pushes: AtomicUsize,
    }

    #[async_trait]
    impl AddonSyncTransport for CountingTransport {
        async fn pull_rows(
            &self,
            _profile_id: i64,
        ) -> Result<(Vec<AddonRow>, Option<usize>)> {
            self.pulls.fetch_add(1, Ordering::SeqCst);
            Ok(self.pull.lock().unwrap().clone().unwrap_or_default())
        }
        async fn push_rows(&self, _profile_id: i64, _rows: &[AddonRow]) -> Result<()> {
            self.pushes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// Storage whose URL/enabled reads can be switched to
    /// failing, counting every save (to prove blocked flows
    /// never overwrite the stored bytes).
    struct FlakyStorage {
        inner: KvAddonStorage,
        fail_urls: Arc<AtomicBool>,
        fail_enabled: Arc<AtomicBool>,
        saves: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl AddonStorage for FlakyStorage {
        async fn load_installed_urls(&self, profile_id: i64) -> Result<Vec<String>> {
            if self.fail_urls.load(Ordering::SeqCst) {
                anyhow::bail!("injected urls read failure");
            }
            self.inner.load_installed_urls(profile_id).await
        }
        async fn save_installed_urls(&self, profile_id: i64, urls: &[String]) -> Result<()> {
            self.saves.fetch_add(1, Ordering::SeqCst);
            self.inner.save_installed_urls(profile_id, urls).await
        }
        async fn load_enabled_states(&self, profile_id: i64) -> Result<Vec<(String, bool)>> {
            if self.fail_enabled.load(Ordering::SeqCst) {
                anyhow::bail!("injected enabled read failure");
            }
            self.inner.load_enabled_states(profile_id).await
        }
        async fn save_enabled_states(
            &self,
            profile_id: i64,
            states: &[(String, bool)],
        ) -> Result<()> {
            self.saves.fetch_add(1, Ordering::SeqCst);
            self.inner.save_enabled_states(profile_id, states).await
        }
        async fn load_pending_edits(&self, profile_id: i64) -> Result<Option<String>> {
            self.inner.load_pending_edits(profile_id).await
        }
        async fn save_pending_edits(
            &self,
            profile_id: i64,
            payload: Option<&str>,
        ) -> Result<()> {
            self.saves.fetch_add(1, Ordering::SeqCst);
            self.inner.save_pending_edits(profile_id, payload).await
        }
    }

    fn account() -> AddonAccount {
        AddonAccount {
            user_id: "u1".into(),
            server: "https://api.example.test".into(),
        }
    }

    fn repo_over(
        storage: Arc<dyn AddonStorage>,
        account: Option<AddonAccount>,
        transport: Arc<CountingTransport>,
    ) -> AddonRepository<Arc<MockHttpClient>> {
        AddonRepository::new(
            storage,
            AddonHttpClient::with_http(Arc::new(MockHttpClient::new())),
            Arc::new(StubAccount(account)),
            Arc::new(StubProfiles),
            transport,
        )
    }

    const URL_A: &str = "https://a.example/manifest.json";
    const URL_B: &str = "https://b.example/manifest.json";
    const PENDING_KEY: &str = "addons_pending_addon_edits_1";
    const URLS_KEY: &str = "addons_installed_manifest_urls_1";

    #[tokio::test]
    async fn unreadable_pending_blocks_edits_and_push_across_restart_until_repaired() {
        let store: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        let storage: Arc<dyn AddonStorage> =
            Arc::new(KvAddonStorage::new(store.clone()));
        storage
            .save_installed_urls(1, &[URL_A.to_string(), URL_B.to_string()])
            .await
            .unwrap();
        storage
            .save_enabled_states(
                1,
                &[(URL_A.into(), false), (URL_B.into(), false)],
            )
            .await
            .unwrap();
        let corrupt = "{not json at all";
        store.put(PENDING_KEY, corrupt).await.unwrap();
        let urls_before = store.get(URLS_KEY).await.unwrap();

        let transport = Arc::new(CountingTransport::default());
        *transport.pull.lock().unwrap() = Some((
            vec![AddonRow::new(URL_A), AddonRow::new(URL_B)],
            Some(2),
        ));
        let repo = repo_over(storage.clone(), Some(account()), transport.clone());

        // Load: rows read fine, pending payload is unreadable.
        repo.initialize().await.unwrap();
        assert!(repo.is_payload_unreadable());
        assert_eq!(repo.unreadable_reason(), Some("pending_addon_edits"));
        assert_eq!(repo.addons().len(), 2);
        assert!(repo.pending_edits().await.is_empty());

        // Attempted edits all refuse with payload_unreadable.
        for attempt in [
            repo.set_addon_enabled(URL_A, true).await.unwrap_err(),
            repo.remove_addon(URL_A).await.unwrap_err(),
            repo.move_addon(0, 1).await.unwrap_err(),
            repo.add_addon("https://c.example").await.unwrap_err(),
        ] {
            assert!(
                attempt.to_string().contains("payload_unreadable"),
                "edit must refuse with payload_unreadable: {attempt}"
            );
        }

        // Pull still fetches, but applying/pushing is refused.
        let err = repo.pull_from_server(1).await.unwrap_err();
        assert!(err.to_string().contains("payload_unreadable"), "{err}");
        assert_eq!(transport.pulls.load(Ordering::SeqCst), 1, "pull fetched");
        assert_eq!(transport.pushes.load(Ordering::SeqCst), 0, "push refused");

        // Stored bytes untouched.
        assert_eq!(
            store.get(PENDING_KEY).await.unwrap().as_deref(),
            Some(corrupt)
        );
        assert_eq!(store.get(URLS_KEY).await.unwrap(), urls_before);

        // Restart (fresh manager, same storage): still blocked.
        let transport2 = Arc::new(CountingTransport::default());
        *transport2.pull.lock().unwrap() = Some((
            vec![AddonRow::new(URL_A), AddonRow::new(URL_B)],
            Some(2),
        ));
        let repo2 = repo_over(storage.clone(), Some(account()), transport2.clone());
        repo2.initialize().await.unwrap();
        assert!(repo2.is_payload_unreadable(), "block survives restart");
        assert!(repo2
            .set_addon_enabled(URL_A, true)
            .await
            .unwrap_err()
            .to_string()
            .contains("payload_unreadable"));
        assert_eq!(
            store.get(PENDING_KEY).await.unwrap().as_deref(),
            Some(corrupt),
            "bytes still preserved after restart attempts"
        );

        // Repair the stored bytes: the block clears and the
        // repaired pending edits load.
        let repaired_edit = AddonEdit::set_enabled(URL_B, true);
        let repaired = encode_pending_edits(
            &account(),
            std::slice::from_ref(&repaired_edit),
        )
        .expect("payload");
        store.put(PENDING_KEY, &repaired).await.unwrap();
        repo2.initialize().await.unwrap();
        assert!(!repo2.is_payload_unreadable(), "repair clears the block");
        assert_eq!(repo2.unreadable_reason(), None);
        assert_eq!(repo2.pending_edits().await, vec![repaired_edit]);

        // Edits work again.
        repo2.set_addon_enabled(URL_A, true).await.unwrap();
        assert_eq!(repo2.pending_edits().await.len(), 2);
    }

    #[tokio::test]
    async fn unreadable_url_list_blocks_until_repaired() {
        let store: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        store
            .put(URLS_KEY, URL_A)
            .await
            .unwrap();
        let flaky = Arc::new(FlakyStorage {
            inner: KvAddonStorage::new(store.clone()),
            fail_urls: Arc::new(AtomicBool::new(true)),
            fail_enabled: Arc::new(AtomicBool::new(false)),
            saves: Arc::new(AtomicUsize::new(0)),
        });
        let transport = Arc::new(CountingTransport::default());
        let repo = repo_over(flaky.clone(), Some(account()), transport);

        let err = repo.initialize().await.unwrap_err();
        assert!(
            err.to_string().contains("payload_unreadable"),
            "load reports unreadable: {err}"
        );
        assert_eq!(repo.unreadable_reason(), Some("installed_manifest_urls"));
        assert!(repo
            .set_addon_enabled(URL_A, false)
            .await
            .unwrap_err()
            .to_string()
            .contains("payload_unreadable"));
        assert!(repo
            .add_addon("https://c.example")
            .await
            .unwrap_err()
            .to_string()
            .contains("payload_unreadable"));
        assert_eq!(flaky.saves.load(Ordering::SeqCst), 0, "nothing overwritten");
        assert_eq!(
            store.get(URLS_KEY).await.unwrap().as_deref(),
            Some(URL_A),
            "stored bytes preserved"
        );

        // Repair (reads succeed again) + restart: loads, edits.
        flaky.fail_urls.store(false, Ordering::SeqCst);
        let repo2 = repo_over(
            flaky.clone(),
            Some(account()),
            Arc::new(CountingTransport::default()),
        );
        repo2.initialize().await.unwrap();
        assert!(!repo2.is_payload_unreadable());
        assert_eq!(repo2.addons().len(), 1);
        repo2.set_addon_enabled(URL_A, false).await.unwrap();
    }

    #[tokio::test]
    async fn unreadable_enabled_states_block_until_repaired() {
        let store: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        store.put(URLS_KEY, URL_A).await.unwrap();
        let flaky = Arc::new(FlakyStorage {
            inner: KvAddonStorage::new(store.clone()),
            fail_urls: Arc::new(AtomicBool::new(false)),
            fail_enabled: Arc::new(AtomicBool::new(true)),
            saves: Arc::new(AtomicUsize::new(0)),
        });
        let repo = repo_over(
            flaky.clone(),
            Some(account()),
            Arc::new(CountingTransport::default()),
        );

        let err = repo.initialize().await.unwrap_err();
        assert!(err.to_string().contains("payload_unreadable"), "{err}");
        assert_eq!(
            repo.unreadable_reason(),
            Some("installed_manifest_enabled_states")
        );
        assert!(repo
            .remove_addon(URL_A)
            .await
            .unwrap_err()
            .to_string()
            .contains("payload_unreadable"));
        assert_eq!(flaky.saves.load(Ordering::SeqCst), 0);
        assert_eq!(store.get(URLS_KEY).await.unwrap().as_deref(), Some(URL_A));

        flaky.fail_enabled.store(false, Ordering::SeqCst);
        let repo2 = repo_over(
            flaky.clone(),
            Some(account()),
            Arc::new(CountingTransport::default()),
        );
        repo2.initialize().await.unwrap();
        assert!(!repo2.is_payload_unreadable());
        repo2.remove_addon(URL_A).await.unwrap();
    }

    #[tokio::test]
    async fn foreign_account_pending_is_readable_and_does_not_block() {
        // Decodable payload owned by another account: Kotlin
        // drops it silently — NOT the §3.3 unreadable case.
        let store: Arc<dyn KeyValueStore> = Arc::new(MemoryStore::new());
        let storage: Arc<dyn AddonStorage> =
            Arc::new(KvAddonStorage::new(store.clone()));
        storage
            .save_installed_urls(1, &[URL_A.into()])
            .await
            .unwrap();
        let foreign = AddonAccount {
            user_id: "someone-else".into(),
            server: "https://api.example.test".into(),
        };
        let payload = encode_pending_edits(
            &foreign,
            &[AddonEdit::remove(URL_A)],
        )
        .expect("payload");
        store.put(PENDING_KEY, &payload).await.unwrap();

        let transport = Arc::new(CountingTransport::default());
        *transport.pull.lock().unwrap() =
            Some((vec![AddonRow::new(URL_A)], Some(1)));
        let repo = repo_over(storage, Some(account()), transport.clone());

        repo.initialize().await.unwrap();
        assert!(!repo.is_payload_unreadable());
        assert!(repo.pending_edits().await.is_empty(), "foreign edits dropped");

        repo.pull_from_server(1).await.unwrap();
        assert_eq!(repo.addons().len(), 1, "foreign remove not applied");
        assert_eq!(transport.pushes.load(Ordering::SeqCst), 0);
        repo.set_addon_enabled(URL_A, false).await.unwrap();
    }
}
