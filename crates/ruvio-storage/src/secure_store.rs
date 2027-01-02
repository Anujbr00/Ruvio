//! [`SecureStore`] implementations (moved from `ruvio-app`, Phase 2
//! §1.3). The trait lives in the crate root; these are the portable
//! impls available to core trusts.
//!
//! ⚠️ **Development-only:** [`FileSecureStore`] persists secrets as
//! plaintext JSON (owner-only file permissions where the OS supports
//! them). Per decision **D6** it must not back real credentials in a
//! release build — desktop OS keyring / Android Keystore / iOS Keychain
//! impls are required before release.

use std::collections::BTreeMap;
use std::path::PathBuf;

use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::{SecureStore, StoreResult};

/// File-backed secure store fallback (owner-only file where supported).
/// PLAINTEXT at rest — development only (D6).
pub struct FileSecureStore {
    path: PathBuf,
    entries: RwLock<BTreeMap<String, String>>,
}

impl FileSecureStore {
    pub async fn open(path: PathBuf) -> StoreResult<Self> {
        let mut entries = BTreeMap::new();
        if let Ok(text) = tokio::fs::read_to_string(&path).await {
            if let Ok(parsed) = serde_json::from_str::<BTreeMap<String, String>>(&text) {
                entries = parsed;
            }
        }
        Ok(Self { path, entries: RwLock::new(entries) })
    }

    async fn persist(&self) -> StoreResult<()> {
        let snapshot = self.entries.read().await.clone();
        let text = serde_json::to_string(&snapshot)?;
        if let Some(parent) = self.path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = self.path.with_extension("tmp");
        tokio::fs::write(&tmp, &text).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await;
        }
        tokio::fs::rename(&tmp, &self.path).await?;
        Ok(())
    }
}

#[async_trait]
impl SecureStore for FileSecureStore {
    async fn get(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self.entries.read().await.get(key).cloned())
    }

    async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
        self.entries.write().await.insert(key.to_string(), value.to_string());
        self.persist().await
    }

    async fn remove(&self, key: &str) -> StoreResult<()> {
        self.entries.write().await.remove(key);
        self.persist().await
    }

    async fn clear_all(&self, keys: &[&str]) -> StoreResult<()> {
        {
            let mut entries = self.entries.write().await;
            for key in keys {
                entries.remove(*key);
            }
        }
        self.persist().await
    }
}

/// In-memory secure store for headless/test opens.
#[derive(Default)]
pub struct InMemorySecureStore {
    entries: RwLock<BTreeMap<String, String>>,
}

#[async_trait]
impl SecureStore for InMemorySecureStore {
    async fn get(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self.entries.read().await.get(key).cloned())
    }

    async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
        self.entries.write().await.insert(key.to_string(), value.to_string());
        Ok(())
    }

    async fn remove(&self, key: &str) -> StoreResult<()> {
        self.entries.write().await.remove(key);
        Ok(())
    }

    async fn clear_all(&self, keys: &[&str]) -> StoreResult<()> {
        let mut entries = self.entries.write().await;
        for key in keys {
            entries.remove(*key);
        }
        Ok(())
    }
}
