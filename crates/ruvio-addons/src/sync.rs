//! Addon sync shapes: `AddonRow`, `AddonEdit`, `applyEdits`,
//! pending-edit persistence payload, and the sync transport seam.
//! Ports `features/addons/AddonSync.kt` (the pure parts; the
//! Supabase pull/push RPCs sit behind [`AddonSyncTransport`]).
//!
//! Phase 4 step 6 stance (user instruction): push and
//! pull+merge stay DISABLED in the app wiring — the transport
//! there returns errors. The manager flow below (pending edits,
//! exact-count completeness, full-replace push ordering,
//! account/profile revalidation) is implemented and tested
//! against stub transports so it can be enabled by swapping
//! the transport, not by rewriting logic.

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::repository::ensure_manifest_suffix;

/// Kotlin `AddonRow` (AddonSync.kt): one server/local row.
/// `manifestUrl` is transient — derived from `url` via
/// [`ensure_manifest_suffix`] (query kept, suffix appended to the
/// path), never serialized separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonRow {
    pub url: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, rename = "sort_order")]
    pub sort_order: i64,
}

fn default_true() -> bool {
    true
}

impl AddonRow {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            name: None,
            enabled: true,
            sort_order: 0,
        }
    }

    /// Kotlin `@Transient manifestUrl = ensureManifestSuffix(url)`.
    pub fn manifest_url(&self) -> String {
        ensure_manifest_suffix(&self.url)
    }
}

/// Kotlin `sealed AddonEdit`. Serialized with the Kotlin
/// `type` discriminator; kotlinx sealed polymorphism uses the
/// subclass FQCN (no `@SerialName` on the subclasses), proven by
/// the executed-Kotlin parity fixture `addons/sync-apply-edits`
/// (a short `"Install"` discriminator fails Kotlin decode with
/// "Serializer for subclass 'Install' is not found"). This is
/// the format of stored pending-edits payloads.
///
/// Decode also accepts the short variant names via `alias`:
/// the only writer that ever emitted them was pre-fix Rust
/// (`2ed2e48`..`2b36cbb` dev builds), whose persisted pending
/// payloads would otherwise trip the §3.3 unreadable gate.
/// Encoding always emits the FQCN (Kotlin-compatible);
/// queued edits are typed values and never carry a
/// discriminator until persisted through
/// [`encode_pending_edits`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AddonEdit {
    #[serde(
        rename = "com.nuvio.app.features.addons.AddonEdit.Install",
        alias = "Install"
    )]
    Install {
        url: String,
        name: String,
    },
    #[serde(
        rename = "com.nuvio.app.features.addons.AddonEdit.Remove",
        alias = "Remove"
    )]
    Remove {
        url: String,
    },
    #[serde(
        rename = "com.nuvio.app.features.addons.AddonEdit.SetEnabled",
        alias = "SetEnabled"
    )]
    SetEnabled {
        url: String,
        enabled: bool,
    },
    #[serde(
        rename = "com.nuvio.app.features.addons.AddonEdit.Move",
        alias = "Move"
    )]
    Move {
        url: String,
        anchor: String,
        after: bool,
    },
}

impl AddonEdit {
    pub fn install(url: impl Into<String>, name: impl Into<String>) -> Self {
        Self::Install {
            url: url.into(),
            name: name.into(),
        }
    }
    pub fn remove(url: impl Into<String>) -> Self {
        Self::Remove { url: url.into() }
    }
    pub fn set_enabled(url: impl Into<String>, enabled: bool) -> Self {
        Self::SetEnabled {
            url: url.into(),
            enabled,
        }
    }
    pub fn move_(url: impl Into<String>, anchor: impl Into<String>, after: bool) -> Self {
        Self::Move {
            url: url.into(),
            anchor: anchor.into(),
            after,
        }
    }
}

/// Kotlin `List<AddonRow>.applyEdits` (AddonSync.kt) — replay
/// pending local edits onto the remote rows. Idempotent by
/// construction: Install no-ops when present, Remove/SetEnabled
/// no-op when absent, Move recomputes from current positions.
pub fn apply_edits(rows: &[AddonRow], edits: &[AddonEdit]) -> Vec<AddonRow> {
    if edits.is_empty() {
        return rows.to_vec();
    }
    let mut rows = rows.to_vec();
    for edit in edits {
        match edit {
            AddonEdit::Install { url, name } => {
                let manifest_url = ensure_manifest_suffix(url);
                if rows.iter().all(|r| r.manifest_url() != manifest_url) {
                    rows.push(AddonRow {
                        url: url.clone(),
                        name: Some(name.clone()),
                        enabled: true,
                        sort_order: 0,
                    });
                }
            }
            AddonEdit::Remove { url } => {
                rows.retain(|r| r.manifest_url() != *url);
            }
            AddonEdit::SetEnabled { url, enabled } => {
                if let Some(row) = rows.iter_mut().find(|r| r.manifest_url() == *url) {
                    row.enabled = *enabled;
                }
            }
            AddonEdit::Move { url, anchor, after } => {
                let from = rows.iter().position(|r| r.manifest_url() == *url);
                let anchor_idx = rows.iter().position(|r| r.manifest_url() == *anchor);
                let (Some(from), Some(anchor_idx)) = (from, anchor_idx) else {
                    continue;
                };
                if from == anchor_idx {
                    continue;
                }
                let moving = rows.remove(from);
                let position = if from < anchor_idx {
                    anchor_idx - 1
                } else {
                    anchor_idx
                };
                let insert_at = if *after { position + 1 } else { position };
                rows.insert(insert_at, moving);
            }
        }
    }
    rows
}

/// Kotlin `AddonAccount(userId, server)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonAccount {
    #[serde(rename = "userId")]
    pub user_id: String,
    pub server: String,
}

/// Kotlin `shouldPushAddonsToServer` (AddonSync.kt:66): signed
/// in, not anonymous, non-blank user id. Expressed over the
/// fields the Rust `AuthState` exposes so the app can build an
/// [`AddonAccount`] without depending on auth types here.
pub fn should_push_addons_to_server(
    authenticated: bool,
    is_anonymous: bool,
    user_id: &str,
) -> bool {
    authenticated && !is_anonymous && !user_id.trim().is_empty()
}

/// Kotlin `PendingEdits(account, edits)` — the stored payload
/// (JSON with defaults encoded, unknown keys ignored on read).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingEdits {
    account: AddonAccount,
    edits: Vec<AddonEdit>,
}

/// Encode the pending-edits payload; `None` (empty list) means
/// "remove the stored key" (Kotlin `savePendingEdits(null)`).
pub fn encode_pending_edits(account: &AddonAccount, edits: &[AddonEdit]) -> Option<String> {
    if edits.is_empty() {
        return None;
    }
    let payload = PendingEdits {
        account: account.clone(),
        edits: edits.to_vec(),
    };
    // Serializing this fixed shape cannot fail.
    serde_json::to_string(&payload).ok()
}

/// Outcome of decoding a stored pending-edits payload
/// (design §3.3 unreadable-payload gate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingDecode {
    /// Decodable and owned by `account`.
    Edits(Vec<AddonEdit>),
    /// Decodable but written for another account/server.
    /// Kotlin `loadPending` drops these silently
    /// (`takeIf { it.account == account }`); they are NOT
    /// unreadable and do not block edits.
    ForeignAccount,
    /// Bytes are present but do not decode: the §3.3 gate
    /// applies (preserve untouched, refuse edits/push).
    /// Kotlin's silent drop here is a deliberate divergence.
    Unreadable,
}

/// Decode a stored payload (Kotlin `loadPending`, hardened
/// per §3.3): decode failure is reported, not swallowed.
pub fn decode_pending_edits(payload: &str, account: &AddonAccount) -> PendingDecode {
    match serde_json::from_str::<PendingEdits>(payload) {
        Ok(decoded) if decoded.account == *account => PendingDecode::Edits(decoded.edits),
        Ok(_) => PendingDecode::ForeignAccount,
        Err(_) => PendingDecode::Unreadable,
    }
}

/// Full-replace push ordering (Kotlin `AddonSync.push`):
/// `sort_order` reindexed to the list positions.
pub fn reindex_sort_order(rows: &[AddonRow]) -> Vec<AddonRow> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let mut row = row.clone();
            row.sort_order = index as i64;
            row
        })
        .collect()
}

/// RPC params for `sync_push_addons` (Kotlin `AddonSync.push`):
/// `p_profile_id`, `p_addons` (whole merged list, reindexed),
/// plus the sync-origin client id (added by the caller via the
/// same helper the existing gated push uses).
pub fn push_params(profile_id: i64, rows: &[AddonRow]) -> serde_json::Value {
    serde_json::json!({
        "p_profile_id": profile_id,
        "p_addons": reindex_sort_order(rows),
    })
}

/// Transport seam for the manager's pull/push cycle (Kotlin
/// `AddonSync.pull`/`push` over PostgREST). The exact-count
/// completeness check and the account/profile revalidation live
/// in the manager (`repository.rs`), mirroring Kotlin where
/// `pull` checks the count and `push` revalidates before the
/// RPC; the transport only moves rows.
#[async_trait]
pub trait AddonSyncTransport: Send + Sync {
    /// Remote rows for the profile (ordered by `sort_order`),
    /// plus the server's exact total count when it reports one
    /// (Kotlin `Count.EXACT`).
    async fn pull_rows(&self, profile_id: i64) -> Result<(Vec<AddonRow>, Option<usize>)>;
    /// Full-replace push of the whole list (`sync_push_addons`).
    async fn push_rows(&self, profile_id: i64, rows: &[AddonRow]) -> Result<()>;
}

/// Transport that refuses both directions. The app wires this
/// while push/pull+merge are disabled (step-6 scope guard):
/// local edits still persist and pend; nothing leaves or
/// overwrites the device.
pub struct DisabledAddonSyncTransport;

#[async_trait]
impl AddonSyncTransport for DisabledAddonSyncTransport {
    async fn pull_rows(&self, _profile_id: i64) -> Result<(Vec<AddonRow>, Option<usize>)> {
        anyhow::bail!("addon sync pull is disabled")
    }

    async fn push_rows(&self, _profile_id: i64, _rows: &[AddonRow]) -> Result<()> {
        anyhow::bail!("addon sync push is disabled")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mirrors commonTest AddonEditTest.kt.
    fn remote() -> Vec<AddonRow> {
        vec![
            AddonRow {
                url: "https://one.test/?id=42".into(),
                name: Some("Custom".into()),
                enabled: false,
                sort_order: 0,
            },
            AddonRow::new("https://two.test/manifest.json"),
            AddonRow::new("https://three.test/manifest.json"),
        ]
    }

    fn urls(rows: &[AddonRow]) -> Vec<String> {
        rows.iter().map(|r| r.manifest_url()).collect()
    }

    #[test]
    fn repeated_install_preserves_remote_url_name_and_enabled_state() {
        let remote = remote();
        let install = AddonEdit::install("https://one.test/manifest.json?id=42", "New name");
        assert_eq!(remote, apply_edits(&remote, &[install]));
    }

    #[test]
    fn moves_use_the_destination_url_and_preserve_unseen_rows() {
        let remote = remote();
        let (first, second, third) = (
            remote[0].manifest_url(),
            remote[1].manifest_url(),
            remote[2].manifest_url(),
        );
        let after = AddonEdit::move_(first.clone(), third.clone(), true);
        assert_eq!(
            vec![second.clone(), third.clone(), first.clone()],
            urls(&apply_edits(&remote, &[after.clone(), after]))
        );
        let before = AddonEdit::move_(third.clone(), first.clone(), false);
        assert_eq!(
            vec![third.clone(), first.clone(), second.clone()],
            urls(&apply_edits(&remote, &[before.clone(), before]))
        );
    }

    #[test]
    fn edits_cannot_restore_an_addon_removed_on_another_device() {
        let remote = remote();
        let (first, second, third) = (
            remote[0].manifest_url(),
            remote[1].manifest_url(),
            remote[2].manifest_url(),
        );
        let edits = vec![
            AddonEdit::set_enabled(third.clone(), false),
            AddonEdit::move_(first.clone(), third.clone(), true),
            AddonEdit::move_(third.clone(), second.clone(), false),
        ];
        assert_eq!(remote[..2], apply_edits(&remote[..2], &edits)[..]);
    }

    #[test]
    fn a_batch_can_install_toggle_move_and_remove_without_changing_other_rows() {
        let remote = remote();
        let (first, second, third) = (
            remote[0].manifest_url(),
            remote[1].manifest_url(),
            remote[2].manifest_url(),
        );
        let edits = vec![
            AddonEdit::install(third.clone(), "New"),
            AddonEdit::set_enabled(third.clone(), false),
            AddonEdit::move_(third.clone(), first.clone(), false),
            AddonEdit::remove(second.clone()),
        ];
        let merged = apply_edits(&remote[..2], &edits);
        let expected_third = AddonRow {
            url: third.clone(),
            name: Some("New".into()),
            enabled: false,
            sort_order: 0,
        };
        assert_eq!(vec![expected_third, remote[0].clone()], merged);
        assert_eq!(merged, apply_edits(&merged, &edits));
    }

    #[test]
    fn pending_edits_roundtrip_and_account_mismatch() {
        let account = AddonAccount {
            user_id: "u1".into(),
            server: "https://api.example".into(),
        };
        let other = AddonAccount {
            user_id: "u2".into(),
            server: "https://api.example".into(),
        };
        let edits = vec![AddonEdit::set_enabled("https://a/manifest.json", false)];
        let payload = encode_pending_edits(&account, &edits).expect("payload");
        assert_eq!(
            decode_pending_edits(&payload, &account),
            PendingDecode::Edits(edits)
        );
        assert_eq!(
            decode_pending_edits(&payload, &other),
            PendingDecode::ForeignAccount
        );
        assert_eq!(
            decode_pending_edits("{not json", &account),
            PendingDecode::Unreadable
        );
        assert_eq!(
            decode_pending_edits(r#"{"account":{"userId":"u1"},"edits":[]}"#, &account),
            PendingDecode::Unreadable,
            "schema-incomplete payload is unreadable, not empty"
        );
        assert_eq!(None, encode_pending_edits(&account, &[]));
    }

    /// Encoder always emits the Kotlin FQCN discriminator
    /// (never the short form); decoder accepts the short form
    /// written by pre-fix Rust dev builds (step-6 window) so
    /// those persisted payloads do not trip the §3.3 gate.
    #[test]
    fn pending_edits_encode_fqcn_and_decode_short_alias() {
        let account = AddonAccount {
            user_id: "u1".into(),
            server: "https://api.example".into(),
        };
        let edits = vec![
            AddonEdit::Install {
                url: "https://a/manifest.json".into(),
                name: "A".into(),
            },
            AddonEdit::Remove {
                url: "https://b/manifest.json".into(),
            },
            AddonEdit::SetEnabled {
                url: "https://c/manifest.json".into(),
                enabled: false,
            },
            AddonEdit::Move {
                url: "https://d/manifest.json".into(),
                anchor: "https://e/manifest.json".into(),
                after: true,
            },
        ];
        let payload = encode_pending_edits(&account, &edits).expect("payload");
        for fqcn in [
            "com.nuvio.app.features.addons.AddonEdit.Install",
            "com.nuvio.app.features.addons.AddonEdit.Remove",
            "com.nuvio.app.features.addons.AddonEdit.SetEnabled",
            "com.nuvio.app.features.addons.AddonEdit.Move",
        ] {
            assert!(payload.contains(fqcn), "missing {fqcn} in {payload}");
        }
        assert!(
            !payload.contains("\"type\":\"Install\"")
                && !payload.contains("\"type\":\"Remove\"")
                && !payload.contains("\"type\":\"SetEnabled\"")
                && !payload.contains("\"type\":\"Move\""),
            "encoder must never emit the short discriminator: {payload}"
        );

        let short_form = r#"{"account":{"userId":"u1","server":"https://api.example"},"edits":[{"type":"Install","url":"https://a/manifest.json","name":"A"},{"type":"Remove","url":"https://b/manifest.json"},{"type":"SetEnabled","url":"https://c/manifest.json","enabled":false},{"type":"Move","url":"https://d/manifest.json","anchor":"https://e/manifest.json","after":true}]}"#;
        assert_eq!(
            decode_pending_edits(short_form, &account),
            PendingDecode::Edits(edits)
        );
    }

    #[test]
    fn push_params_reindex_sort_order() {
        let rows = vec![
            AddonRow {
                sort_order: 7,
                ..AddonRow::new("https://a/manifest.json")
            },
            AddonRow {
                sort_order: 3,
                ..AddonRow::new("https://b/manifest.json")
            },
        ];
        let params = push_params(2, &rows);
        assert_eq!(params["p_profile_id"], 2);
        let pushed = params["p_addons"].as_array().unwrap();
        assert_eq!(pushed[0]["sort_order"], 0);
        assert_eq!(pushed[1]["sort_order"], 1);
    }

    #[test]
    fn account_eligibility_mirrors_should_push() {
        assert!(should_push_addons_to_server(true, false, "u1"));
        assert!(!should_push_addons_to_server(false, false, "u1"));
        assert!(!should_push_addons_to_server(true, true, "u1"));
        assert!(!should_push_addons_to_server(true, false, "  "));
    }
}
