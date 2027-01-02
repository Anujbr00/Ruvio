//! SQLite-backed [`KeyValueStore`] (Phase 2 §3, decision D1: rusqlite
//! with the `bundled` feature — SQLite compiled from source, so the
//! Android `cargo-ndk` job needs no system library).
//!
//! Schema v1 mirrors the trait 1:1 (`docs/phase2-design.md` §3.2):
//! `kv(key, value)` holds exactly what `JsonFileStore` holds, and `meta`
//! carries `schema_version` plus a mirror of the migration state. The
//! authoritative migration state lives in `kv` under
//! [`MIGRATION_STATE_KEY`] so the sync gate can read it through the trait
//! on any backend (JSON default included, D7); the `meta` copy exists
//! for inspection/SQLite-native tooling.
//!
//! Concurrency: a single [`Connection`] behind a `Mutex` (design §3.1
//! v1 choice). rusqlite is synchronous; every operation here is a short
//! local statement, so holding the lock inside the async trait methods
//! is fine (no awaits while locked).

use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;
use rusqlite::{params, Connection, OptionalExtension};

use crate::migration::MIGRATION_STATE_KEY;
use crate::{KeyValueStore, StoreError, StoreResult};

pub const SCHEMA_VERSION: &str = "1";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

pub struct SqliteStore {
    path: Option<PathBuf>,
    conn: Mutex<Connection>,
}

impl SqliteStore {
    /// Open (creating if needed) the store at `path`, initializing the
    /// schema. Parent directories are created.
    pub async fn open(path: PathBuf) -> StoreResult<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(StoreError::Io)?;
            }
        }
        let conn = Connection::open(&path).map_err(|e| StoreError::Sqlite(e.to_string()))?;
        Self::init(&conn)?;
        Ok(Self { path: Some(path), conn: Mutex::new(conn) })
    }

    /// In-memory database (tests, ephemeral use).
    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()
            .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        Self::init(&conn)?;
        Ok(Self { path: None, conn: Mutex::new(conn) })
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    fn init(conn: &Connection) -> StoreResult<()> {
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;\
             PRAGMA busy_timeout=5000;\
             PRAGMA synchronous=NORMAL;",
        )
        .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', ?1)",
            params![SCHEMA_VERSION],
        )
        .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A poisoned mutex means a previous holder panicked mid-statement;
        // the connection is still usable, so recover the guard.
        self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[async_trait]
impl KeyValueStore for SqliteStore {
    async fn get(&self, key: &str) -> StoreResult<Option<String>> {
        let conn = self.lock();
        conn.query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(|e| StoreError::Sqlite(e.to_string()))
    }

    async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
            params![key, value],
        )
        .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        if key == MIGRATION_STATE_KEY {
            // Mirror for inspection (design G1 names meta.migration_state);
            // the kv entry remains the gate's source of truth.
            let _ = conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('migration_state', ?1)",
                params![value],
            );
        }
        Ok(())
    }

    async fn remove(&self, key: &str) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM kv WHERE key = ?1", params![key])
            .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        Ok(())
    }

    async fn clear(&self) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM kv", [])
            .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        Ok(())
    }

    async fn transact(
        &self,
        removals: &[String],
        puts: &[(String, String)],
    ) -> StoreResult<()> {
        // One SQL transaction: crash/rollback leaves either the
        // complete old or the complete new state (BL-5).
        let conn = self.lock();
        conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")
            .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        let apply = |conn: &Connection| -> StoreResult<()> {
            for key in removals {
                conn.execute("DELETE FROM kv WHERE key = ?1", params![key])
                    .map_err(|e| StoreError::Sqlite(e.to_string()))?;
            }
            for (key, value) in puts {
                conn.execute(
                    "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
                    params![key, value],
                )
                .map_err(|e| StoreError::Sqlite(e.to_string()))?;
                if key == MIGRATION_STATE_KEY {
                    let _ = conn.execute(
                        "INSERT OR REPLACE INTO meta (key, value) VALUES ('migration_state', ?1)",
                        params![value],
                    );
                }
            }
            Ok(())
        };
        match apply(&conn) {
            Ok(()) => conn
                .execute_batch("COMMIT")
                .map_err(|e| StoreError::Sqlite(e.to_string())),
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    }

    async fn keys(&self) -> StoreResult<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT key FROM kv ORDER BY key ASC")
            .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| StoreError::Sqlite(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StoreError::Sqlite(e.to_string()))?);
        }
        Ok(out)
    }
}
