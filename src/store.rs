mod backend;
mod cache;
mod preferences;

#[cfg(test)]
mod tests;

use futures::lock::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

pub use backend::{LocalStorage, StorageBackend};
#[allow(
    unused_imports,
    reason = "Public API for the app's preferences and history callers"
)]
pub use preferences::{Language, QuickPlace, Settings, TransportFilter, ViewedRoute};

const LEGACY_FAVOURITES_KEY: &str = "hk-transit-favourites";
const FAVOURITES_KEY: &str = "hk-transit:favourites:v1";

/// Reuse this instance for localStorage so read-modify-write operations share a lock.
pub static STORE: Store<LocalStorage> = Store::new(LocalStorage);

pub struct Store<B> {
    backend: B,
    updates: Mutex<()>,
    favourites_loaded: AtomicBool,
}

impl<B: StorageBackend> Store<B> {
    pub const fn new(backend: B) -> Self {
        Self {
            backend,
            updates: Mutex::new(()),
            favourites_loaded: AtomicBool::new(false),
        }
    }

    async fn load_favourites(&self) -> Result<Vec<Favourite>, String> {
        let _update = self.updates.lock().await;
        let items = if let Some(json) = self.backend.get(FAVOURITES_KEY).await? {
            decode_favourites(&json)?
        } else if let Some(json) = self.backend.get(LEGACY_FAVOURITES_KEY).await? {
            let items = decode_favourites(&json)?;
            // Copy the original bytes and keep the old key as a recovery copy.
            // If the write fails, the successfully read favourites are still usable.
            let _ = self.backend.set(FAVOURITES_KEY, &json).await;
            items
        } else {
            Vec::new()
        };
        self.favourites_loaded.store(true, Ordering::Release);
        Ok(items)
    }

    fn save_favourites(&self, items: &[Favourite]) {
        if !self.favourites_loaded.load(Ordering::Acquire) {
            return;
        }
        if let Ok(json) = serde_json::to_string(items) {
            // Preserve the synchronous API used by the UI's event handlers.
            drop(self.backend.set(FAVOURITES_KEY, &json));
        }
    }
}

fn decode_favourites(json: &str) -> Result<Vec<Favourite>, String> {
    serde_json::from_str(json).map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Favourite {
    Bus {
        route: String,
        company: String,
        direction: String,
        service_type: String,
        stop_id: String,
        stop_name: String,
    },
    Minibus {
        route_id: String,
        route_code: String,
        route_seq: String,
        stop_seq: String,
        stop_id: String,
        stop_name: String,
    },
    Mtr {
        line: String,
        station: String,
        station_name: String,
    },
    Lrt {
        station_id: String,
        station_name: String,
    },
}

impl Favourite {
    pub fn same_stop(&self, other: &Self) -> bool {
        let citybus_key = |direction: &str| match direction {
            "I" | "IO" | "inbound" => Some('I'),
            "O" | "OI" | "outbound" => Some('O'),
            _ => None,
        };
        match (self, other) {
            (
                Self::Bus {
                    route,
                    company,
                    direction,
                    stop_id,
                    ..
                },
                Self::Bus {
                    route: other_route,
                    company: other_company,
                    direction: other_direction,
                    stop_id: other_stop,
                    ..
                },
            ) if company == "CTB" && other_company == company => {
                route == other_route
                    && stop_id == other_stop
                    && (direction == other_direction
                        || citybus_key(direction)
                            .is_some_and(|bound| Some(bound) == citybus_key(other_direction)))
            }
            _ => self == other,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Bus {
                route, stop_name, ..
            } => format!("{route} · {stop_name}"),
            Self::Minibus {
                route_code,
                stop_name,
                ..
            } => format!("小巴 {route_code} · {stop_name}"),
            Self::Mtr { station_name, .. } => format!("港鐵 · {station_name}"),
            Self::Lrt { station_name, .. } => format!("輕鐵 · {station_name}"),
        }
    }
}

pub fn contains(items: &[Favourite], candidate: &Favourite) -> bool {
    items.iter().any(|item| item.same_stop(candidate))
}

pub async fn load() -> Vec<Favourite> {
    STORE.load_favourites().await.unwrap_or_default()
}

pub fn save(items: &[Favourite]) {
    STORE.save_favourites(items);
}
