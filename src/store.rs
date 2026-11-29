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
pub use preferences::{
    Language, PerformanceMode, QuickPlace, SearchAnimation, Settings, TransportFilter, ViewedRoute,
};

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
        /// Filled for new saves; older entries keep the zh name only.
        #[serde(default)]
        stop_name_en: String,
    },
    Minibus {
        route_id: String,
        route_code: String,
        route_seq: String,
        stop_seq: String,
        stop_id: String,
        stop_name: String,
        #[serde(default)]
        stop_name_en: String,
    },
    Mtr {
        line: String,
        station: String,
        station_name: String,
        #[serde(default)]
        station_name_en: String,
        /// Route-page bookmarks carry the bound they were saved from; station
        /// sheet bookmarks and older saves have none.
        #[serde(default)]
        direction: Option<u8>,
    },
    Lrt {
        station_id: String,
        station_name: String,
        #[serde(default)]
        station_name_en: String,
        /// Route-page bookmarks carry the route/direction they were saved
        /// from; station sheet bookmarks and older saves have none.
        #[serde(default)]
        route: Option<String>,
        #[serde(default)]
        direction: Option<u8>,
    },
    Tram {
        /// Mobile ETA code (e.g. "51E", "KTT"), as used by Screen::TramStop.
        code: String,
        stop_name: String,
        #[serde(default)]
        stop_name_en: String,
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
            (
                Self::Mtr { line, station, .. },
                Self::Mtr {
                    line: other_line,
                    station: other_station,
                    ..
                },
            ) => line == other_line && station == other_station,
            (
                Self::Lrt { station_id, .. },
                Self::Lrt {
                    station_id: other_station,
                    ..
                },
            ) => station_id == other_station,
            (
                Self::Bus {
                    route,
                    company,
                    direction,
                    service_type,
                    stop_id,
                    ..
                },
                Self::Bus {
                    route: other_route,
                    company: other_company,
                    direction: other_direction,
                    service_type: other_service_type,
                    stop_id: other_stop,
                    ..
                },
            ) => {
                route == other_route
                    && company == other_company
                    && direction == other_direction
                    && service_type == other_service_type
                    && stop_id == other_stop
            }
            (
                Self::Minibus {
                    route_id,
                    route_seq,
                    stop_seq,
                    stop_id,
                    ..
                },
                Self::Minibus {
                    route_id: other_route_id,
                    route_seq: other_route_seq,
                    stop_seq: other_stop_seq,
                    stop_id: other_stop,
                    ..
                },
            ) => {
                route_id == other_route_id
                    && route_seq == other_route_seq
                    && stop_seq == other_stop_seq
                    && stop_id == other_stop
            }
            (
                Self::Tram { code, .. },
                Self::Tram {
                    code: other_code, ..
                },
            ) => code == other_code,
            _ => self == other,
        }
    }

    pub fn title(&self, lang: crate::i18n::Lang) -> String {
        let pick = |zh: &str, en: &str| crate::i18n::display_name(lang, zh, en).into_owned();
        match self {
            Self::Bus {
                route,
                stop_name,
                stop_name_en,
                ..
            } => format!("{route} · {}", pick(stop_name, stop_name_en)),
            Self::Minibus {
                route_code,
                stop_name,
                stop_name_en,
                ..
            } => crate::i18n::favourite_minibus_title(
                lang,
                route_code,
                &pick(stop_name, stop_name_en),
            ),
            Self::Mtr {
                station_name,
                station_name_en,
                ..
            } => crate::i18n::favourite_mtr_title(lang, &pick(station_name, station_name_en)),
            Self::Lrt {
                station_name,
                station_name_en,
                ..
            } => crate::i18n::favourite_lrt_title(lang, &pick(station_name, station_name_en)),
            Self::Tram {
                stop_name,
                stop_name_en,
                ..
            } => crate::i18n::favourite_tram_title(lang, &pick(stop_name, stop_name_en)),
        }
    }
}

pub fn contains(items: &[Favourite], candidate: &Favourite) -> bool {
    items.iter().any(|item| item.same_stop(candidate))
}

/// Moves the favourite at `from` to `to`, clamped into range.
pub fn reorder(items: &mut Vec<Favourite>, from: usize, to: usize) {
    if from >= items.len() {
        return;
    }
    let item = items.remove(from);
    items.insert(to.min(items.len()), item);
}

pub async fn load() -> Vec<Favourite> {
    STORE.load_favourites().await.unwrap_or_default()
}

pub fn save(items: &[Favourite]) {
    STORE.save_favourites(items);
}
