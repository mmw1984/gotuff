#![allow(dead_code, reason = "Public API for route and stop list loaders")]

use std::{future::Future, time::Duration};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::{StorageBackend, Store};

#[derive(Deserialize, Serialize)]
struct CacheEntry<T> {
    schema_version: u32,
    expires_at_ms: u64,
    value: T,
}

impl<B: StorageBackend> Store<B> {
    /// Store a serializable payload. Times are Unix epoch milliseconds.
    pub async fn cache_put<T: Serialize + ?Sized>(
        &self,
        key: &str,
        schema_version: u32,
        value: &T,
        ttl: Duration,
        now_ms: u64,
    ) -> Result<(), String> {
        let json = encode_entry(schema_version, value, ttl, now_ms)?;
        self.backend
            .set(&format!("hk-transit:cache:{key}"), &json)
            .await
    }

    /// Missing, expired, schema-incompatible, or unreadable entries are cache misses.
    pub async fn cache_get<T: DeserializeOwned>(
        &self,
        key: &str,
        schema_version: u32,
        now_ms: u64,
    ) -> Result<Option<T>, String> {
        let json = self.backend.get(&format!("hk-transit:cache:{key}")).await?;
        Ok(json.and_then(|json| decode_entry(&json, schema_version, now_ms)))
    }

    /// Return a fresh cached value before polling the network future. On a cache miss
    /// or backend error, fetch and try to persist the result. The caller supplies a
    /// clock so TTL starts when the fetch completes.
    ///
    /// Use a distinct key per list, including the operator, region, route, direction
    /// and service variant where applicable. Bump the schema version when the payload
    /// changes incompatibly.
    pub async fn cache_get_or_fetch<T, E>(
        &self,
        key: &str,
        schema_version: u32,
        ttl: Duration,
        now_ms: impl Fn() -> u64,
        fetch: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E>
    where
        T: Serialize + DeserializeOwned,
    {
        if let Ok(Some(value)) = self.cache_get(key, schema_version, now_ms()).await {
            return Ok(value);
        }
        let value = fetch.await?;
        let _ = self
            .cache_put(key, schema_version, &value, ttl, now_ms())
            .await;
        Ok(value)
    }
}

fn encode_entry<T: Serialize + ?Sized>(
    schema_version: u32,
    value: &T,
    ttl: Duration,
    now_ms: u64,
) -> Result<String, String> {
    let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
    serde_json::to_string(&CacheEntry {
        schema_version,
        expires_at_ms: now_ms.saturating_add(ttl_ms),
        value,
    })
    .map_err(|error| error.to_string())
}

fn decode_entry<T: DeserializeOwned>(json: &str, schema_version: u32, now_ms: u64) -> Option<T> {
    let entry: CacheEntry<T> = serde_json::from_str(json).ok()?;
    (entry.schema_version == schema_version && now_ms < entry.expires_at_ms).then_some(entry.value)
}
