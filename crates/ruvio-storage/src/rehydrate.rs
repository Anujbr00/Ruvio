//! Lossless read-through layer for secret-extracted values.
//!
//! The importer stores secret material only in the [`SecureStore`],
//! leaving [`SECRET_MARKER_PREFIX`] markers /
//! [`SECRET_REF_KEY`] reference objects in kv. [`RehydratingStore`]
//! wraps a base kv store + the secure store and presents the plain
//! [`KeyValueStore`] API: `get` stitches markers back to the exact
//! original values (JSON-value-identical documents; string leaves and
//! URLs byte-exact), and `put` extracts secrets the same way the
//! importer does, so the "secrets never enter kv" invariant (G2)
//! holds for runtime writes through this store too.
//!
//! Composition roots should hand out this wrapper as *the* kv store
//! (see `ruvio-app::open`); the importer writes to the base store.
//!
//! Failure mode: a marker whose secret is missing from the secure
//! store is a hard read **error** (`StoreError::Secure`), never a
//! partially-stitched value — callers (incl. sync payload building)
//! must not proceed with corrupt data, and marker text must never
//! reach a sync payload (`ruvio-sync` also scans/refuses markers as
//! defense in depth). Deletions through this wrapper are recorded as
//! manifest tombstones so importer reruns cannot resurrect them;
//! recreations clear the tombstone.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::migration::{
    is_secret_key, sanitize_value_text, SECRET_MARKER_PREFIX, SECRET_REF_KEY,
};
use crate::{KeyValueStore, SecureStore, StoreResult};

pub struct RehydratingStore {
    inner: Arc<dyn KeyValueStore>,
    secure: Arc<dyn SecureStore>,
}

impl RehydratingStore {
    pub fn new(inner: Arc<dyn KeyValueStore>, secure: Arc<dyn SecureStore>) -> Self {
        Self { inner, secure }
    }

    pub fn inner(&self) -> &Arc<dyn KeyValueStore> {
        &self.inner
    }

    pub fn secure(&self) -> &Arc<dyn SecureStore> {
        &self.secure
    }
}

fn is_marker_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '#' | '.' | ':' | '-')
}

/// Collect every derived secret key referenced by markers in `text`
/// (textual scan; JSON structure handled by the value-level walker).
fn collect_textual_keys(text: &str, out: &mut Vec<String>) {
    let mut rest = text;
    while let Some(pos) = rest.find(SECRET_MARKER_PREFIX) {
        let after = &rest[pos + SECRET_MARKER_PREFIX.len()..];
        let end = after.find(|c| !is_marker_char(c)).unwrap_or(after.len());
        if end > 0 {
            out.push(after[..end].to_string());
        }
        rest = &after[end..];
    }
}

fn collect_value_keys(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            if map.len() == 1 {
                if let Some(serde_json::Value::String(derived)) = map.get(SECRET_REF_KEY) {
                    out.push(derived.clone());
                    return;
                }
            }
            for v in map.values() {
                collect_value_keys(v, out);
            }
        }
        serde_json::Value::Array(items) => {
            for v in items {
                collect_value_keys(v, out);
            }
        }
        serde_json::Value::String(s) => collect_textual_keys(s, out),
        _ => {}
    }
}

async fn fetch_secrets(
    secure: &dyn SecureStore,
    keys: &[String],
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for key in keys {
        if let Ok(Some(secret)) = secure.get(key).await {
            map.insert(key.clone(), secret);
        }
    }
    map
}

fn stitch_text_with(text: &str, secrets: &HashMap<String, String>) -> String {
    if !text.contains(SECRET_MARKER_PREFIX) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let Some(pos) = rest.find(SECRET_MARKER_PREFIX) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        let after = &rest[pos + SECRET_MARKER_PREFIX.len()..];
        let end = after.find(|c| !is_marker_char(c)).unwrap_or(after.len());
        let derived = &after[..end];
        match secrets.get(derived) {
            Some(secret) => out.push_str(secret),
            None => {
                // Missing secret: leave the marker visible rather than
                // silently dropping data.
                out.push_str(SECRET_MARKER_PREFIX);
                out.push_str(derived);
            }
        }
        rest = &after[end..];
    }
    out
}

fn rebuild_value(value: &serde_json::Value, secrets: &HashMap<String, String>) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            if map.len() == 1 {
                if let Some(serde_json::Value::String(derived)) = map.get(SECRET_REF_KEY) {
                    return match secrets.get(derived) {
                        Some(text) => serde_json::from_str(text)
                            .unwrap_or_else(|_| serde_json::Value::String(text.clone())),
                        None => value.clone(),
                    };
                }
            }
            serde_json::Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), rebuild_value(v, secrets)))
                    .collect(),
            )
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(|v| rebuild_value(v, secrets)).collect())
        }
        serde_json::Value::String(s) => {
            if let Some(derived) = s.strip_prefix(SECRET_MARKER_PREFIX) {
                if !derived.is_empty() && derived.chars().all(is_marker_char) {
                    return match secrets.get(derived) {
                        Some(secret) => serde_json::Value::String(secret.clone()),
                        None => value.clone(),
                    };
                }
            }
            serde_json::Value::String(stitch_text_with(s, secrets))
        }
        other => other.clone(),
    }
}

/// Reconstruct the original text for a stored kv value (markers →
/// SecureStore values). Values without markers pass through unchanged.
/// A marker whose secret is missing is an error — never a partial
/// stitch and never marker text leaking into the result.
pub async fn stitch_value_text(text: &str, secure: &dyn SecureStore) -> crate::StoreResult<String> {
    if !text.contains(SECRET_MARKER_PREFIX) && !text.contains(SECRET_REF_KEY) {
        return Ok(text.to_string());
    }
    let mut keys = Vec::new();
    let parsed = serde_json::from_str::<serde_json::Value>(text).ok();
    match &parsed {
        Some(v) => collect_value_keys(v, &mut keys),
        None => collect_textual_keys(text, &mut keys),
    }
    let secrets = fetch_secrets(secure, &keys).await;
    for key in &keys {
        if !secrets.contains_key(key) {
            return Err(crate::StoreError::Secure(format!(
                "missing secret for derived key '{key}' referenced by marker"
            )));
        }
    }
    Ok(match parsed {
        Some(v) => rebuild_value(&v, &secrets).to_string(),
        None => stitch_text_with(text, &secrets),
    })
}

#[async_trait]
impl KeyValueStore for RehydratingStore {
    async fn get(&self, key: &str) -> StoreResult<Option<String>> {
        match self.inner.get(key).await? {
            Some(text) => Ok(Some(stitch_value_text(&text, self.secure.as_ref()).await?)),
            None => Ok(None),
        }
    }

    async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
        if is_secret_key(key) {
            // Whole-value secret: SecureStore holds it; kv holds only a
            // marker so `get` through this wrapper reconstructs it.
            self.secure.put(key, value).await?;
            self.inner.put(key, &format!("{SECRET_MARKER_PREFIX}{key}")).await?;
        } else {
            let (kv_text, found) = sanitize_value_text(key, value);
            for (suffix, secret) in &found {
                self.secure.put(&format!("{key}#{suffix}"), secret).await?;
            }
            self.inner.put(key, &kv_text).await?;
        }
        // Fresh write supersedes any earlier deletion tombstone.
        crate::migration::clear_tombstones(self.inner.as_ref(), key).await
    }

    async fn remove(&self, key: &str) -> StoreResult<()> {
        self.inner.remove(key).await?;
        // Record the deletion so importer reruns cannot resurrect
        // this key (or its derived secrets).
        crate::migration::tombstone_removed_key(
            self.inner.as_ref(),
            self.secure.as_ref(),
            key,
        )
        .await
    }

    async fn clear(&self) -> StoreResult<()> {
        self.inner.clear().await
    }

    async fn keys(&self) -> StoreResult<Vec<String>> {
        self.inner.keys().await
    }

    async fn transact(
        &self,
        removals: &[String],
        puts: &[(String, String)],
    ) -> StoreResult<()> {
        // Secret extraction mirrors `put` exactly (SecureStore
        // writes first, as sequential puts do today); the kv
        // mutations then land as ONE inner transaction, so a
        // crash leaves the complete old kv state or the
        // complete new one (BL-5). Keys being put are not
        // tombstoned for their removal half (put wins).
        let mut inner_puts: Vec<(String, String)> = Vec::with_capacity(puts.len());
        for (key, value) in puts {
            if is_secret_key(key) {
                self.secure.put(key, value).await?;
                inner_puts.push((key.clone(), format!("{SECRET_MARKER_PREFIX}{key}")));
            } else {
                let (kv_text, found) = sanitize_value_text(key, value);
                for (suffix, secret) in &found {
                    self.secure.put(&format!("{key}#{suffix}"), secret).await?;
                }
                inner_puts.push((key.clone(), kv_text));
            }
        }
        self.inner.transact(removals, &inner_puts).await?;
        let put_keys: std::collections::HashSet<&str> =
            puts.iter().map(|(k, _)| k.as_str()).collect();
        for key in removals {
            if !put_keys.contains(key.as_str()) {
                crate::migration::tombstone_removed_key(
                    self.inner.as_ref(),
                    self.secure.as_ref(),
                    key,
                )
                .await?;
            }
        }
        for (key, _) in puts {
            crate::migration::clear_tombstones(self.inner.as_ref(), key).await?;
        }
        Ok(())
    }
}
