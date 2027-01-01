//! `KeyValueStore` contract suite (Phase 2 §3.4): the same suite runs
//! against Memory, JsonFile and Sqlite backends. JSON remains the
//! default backend (D7); SQLite is validated behind the same trait.

mod common;

use serde::{Deserialize, Serialize};

use ruvio_storage::{JsonFileStore, KeyValueStore, LocalAccountDataCleaner, MemoryStore, SqliteStore};

use common::TempDir;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Sample {
    n: i64,
    s: String,
}

async fn contract<S: KeyValueStore>(store: &S) {
    // Missing key reads as None; removing a missing key is fine.
    assert_eq!(store.get("nope").await.unwrap(), None);
    store.remove("nope").await.unwrap();

    // Roundtrip + overwrite.
    store.put("k1", "v1").await.unwrap();
    assert_eq!(store.get("k1").await.unwrap().as_deref(), Some("v1"));
    store.put("k1", "v2").await.unwrap();
    assert_eq!(store.get("k1").await.unwrap().as_deref(), Some("v2"));

    // Empty and unicode values are ordinary values.
    store.put("empty", "").await.unwrap();
    assert_eq!(store.get("empty").await.unwrap().as_deref(), Some(""));
    store.put("uni", "héllo — ünïcode ✓").await.unwrap();
    assert_eq!(
        store.get("uni").await.unwrap().as_deref(),
        Some("héllo — ünïcode ✓")
    );

    // Large-ish value (256 KiB) roundtrips byte-exact.
    let big = "x".repeat(256 * 1024);
    store.put("big", &big).await.unwrap();
    assert_eq!(store.get("big").await.unwrap(), Some(big.clone()));

    // keys() sorted; keys_with_prefix filters.
    store.put("library_2", "[2]").await.unwrap();
    store.put("library_1", "[1]").await.unwrap();
    store.put("watched_1", "true").await.unwrap();
    let keys = store.keys().await.unwrap();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted, "keys() must be sorted");
    assert_eq!(
        store.keys_with_prefix("library_").await.unwrap(),
        ["library_1", "library_2"]
    );
    assert!(store.keys_with_prefix("zzz_").await.unwrap().is_empty());

    // put_many writes all pairs.
    store
        .put_many(&[
            ("many_a".to_string(), "1".to_string()),
            ("many_b".to_string(), "2".to_string()),
        ])
        .await
        .unwrap();
    assert_eq!(store.get("many_a").await.unwrap().as_deref(), Some("1"));
    assert_eq!(store.get("many_b").await.unwrap().as_deref(), Some("2"));

    // JSON helpers (typed + object-safe value variants).
    let sample = Sample { n: 7, s: "seven".to_string() };
    store.put_json("sample", &sample).await.unwrap();
    assert_eq!(store.get_json::<Sample>("sample").await.unwrap(), Some(sample));
    assert_eq!(store.get_json::<Sample>("missing").await.unwrap(), None);
    store
        .put_json_value("sample_value", &serde_json::json!({"a": [1, 2]}))
        .await
        .unwrap();
    assert_eq!(
        store.get_json_value("sample_value").await.unwrap(),
        Some(serde_json::json!({"a": [1, 2]}))
    );

    // transact applies removals + puts together; a key in both
    // lists ends with the put value.
    store.put("tx_drop", "drop").await.unwrap();
    store.put("tx_over", "old").await.unwrap();
    store
        .transact(
            &["tx_drop".to_string(), "tx_over".to_string()],
            &[
                ("tx_new".to_string(), "new".to_string()),
                ("tx_over".to_string(), "over".to_string()),
            ],
        )
        .await
        .unwrap();
    assert_eq!(store.get("tx_drop").await.unwrap(), None);
    assert_eq!(store.get("tx_new").await.unwrap().as_deref(), Some("new"));
    assert_eq!(store.get("tx_over").await.unwrap().as_deref(), Some("over"));

    // remove().
    store.remove("k1").await.unwrap();
    assert_eq!(store.get("k1").await.unwrap(), None);

    // Cleaner wipes account prefixes only.
    let removed = LocalAccountDataCleaner::new().wipe(store).await.unwrap();
    assert_eq!(removed, 3, "library_1, library_2, watched_1");
    assert_eq!(store.get("library_1").await.unwrap(), None);
    assert_eq!(store.get("watched_1").await.unwrap(), None);
    assert_eq!(store.get("many_a").await.unwrap().as_deref(), Some("1"));

    // clear() empties everything.
    store.clear().await.unwrap();
    assert!(store.keys().await.unwrap().is_empty());
    assert_eq!(store.get("many_a").await.unwrap(), None);
}

#[tokio::test]
async fn contract_memory() {
    contract(&MemoryStore::new()).await;
}

#[tokio::test]
async fn contract_json_file() {
    let tmp = TempDir::new();
    let store = JsonFileStore::open(tmp.file("kv.json")).await.unwrap();
    contract(&store).await;
}

#[tokio::test]
async fn contract_sqlite_file() {
    let tmp = TempDir::new();
    let store = SqliteStore::open(tmp.file("kv.sqlite3")).await.unwrap();
    contract(&store).await;
}

#[tokio::test]
async fn contract_sqlite_memory() {
    let store = SqliteStore::open_in_memory().unwrap();
    contract(&store).await;
}

#[tokio::test]
async fn json_file_survives_reopen() {
    let tmp = TempDir::new();
    let path = tmp.file("kv.json");
    {
        let store = JsonFileStore::open(path.clone()).await.unwrap();
        store.put("persisted", "yes").await.unwrap();
    }
    let reopened = JsonFileStore::open(path).await.unwrap();
    assert_eq!(
        reopened.get("persisted").await.unwrap().as_deref(),
        Some("yes")
    );
}

#[tokio::test]
async fn sqlite_survives_reopen() {
    let tmp = TempDir::new();
    let path = tmp.file("kv.sqlite3");
    {
        let store = SqliteStore::open(path.clone()).await.unwrap();
        store.put("persisted", "yes").await.unwrap();
        store.put("library_1", "[1]").await.unwrap();
    }
    let reopened = SqliteStore::open(path).await.unwrap();
    assert_eq!(
        reopened.get("persisted").await.unwrap().as_deref(),
        Some("yes")
    );
    assert_eq!(
        reopened.keys_with_prefix("library_").await.unwrap(),
        ["library_1"]
    );
}
