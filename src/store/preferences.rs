#![allow(
    dead_code,
    reason = "Public API for settings and recent history callers"
)]

use std::{collections::HashSet, hash::Hash};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::{StorageBackend, Store};

const SEARCHES_KEY: &str = "hk-transit:recent-searches:v1";
const ROUTES_KEY: &str = "hk-transit:recent-routes:v1";
const SETTINGS_KEY: &str = "hk-transit:settings:v1";
const HISTORY_LIMIT: usize = 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "zh-HK")]
    ZhHk,
    #[serde(rename = "en")]
    En,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchAnimation {
    #[default]
    A,
    B,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceMode {
    #[default]
    Auto,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportFilter {
    Bus,
    Minibus,
    Mtr,
    Lrt,
    Tram,
    Ferry,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ViewedRoute {
    pub transport: TransportFilter,
    /// Stable route identity within the mode, including operator and variant if needed.
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickPlace {
    pub lat: f64,
    pub lon: f64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    /// Empty means all modes are visible.
    pub transport_filters: Vec<TransportFilter>,
    pub haptics: bool,
    pub map_style: String,
    /// True once the onboarding flow has been completed or skipped.
    pub onboarded: bool,
    pub search_animation: SearchAnimation,
    pub performance_mode: PerformanceMode,
    /// Include Android thermal pressure in the automatic performance decision.
    pub thermal_optimization: bool,
    /// Use Transitous for cloud journey planning. This sends the requested
    /// origin and destination to the hosted service; disabling it keeps
    /// planning entirely on the bundled offline network.
    pub cloud_routing: bool,
    /// Apply the unified route typography/card design across Home, Search
    /// and Route Detail. Kept as a preference so the classic design remains
    /// available while the new visual language is validated on devices.
    pub unified_route_design: bool,
    /// Saved 屋企 quick-jump location.
    pub home: Option<QuickPlace>,
    /// Saved 公司 quick-jump location.
    pub work: Option<QuickPlace>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::ZhHk,
            transport_filters: Vec::new(),
            haptics: true,
            map_style: "transit".to_owned(),
            onboarded: false,
            search_animation: SearchAnimation::A,
            performance_mode: PerformanceMode::Auto,
            thermal_optimization: true,
            cloud_routing: true,
            unified_route_design: true,
            home: None,
            work: None,
        }
    }
}

impl<B: StorageBackend> Store<B> {
    /// Return up to 20 queries in most-recent-first order.
    pub async fn recent_searches(&self) -> Result<Vec<String>, String> {
        self.read_json(SEARCHES_KEY).await
    }

    /// Trim whitespace, ignore empty queries, and match repeats case-insensitively.
    pub async fn record_search(&self, query: &str) -> Result<(), String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(());
        }
        let _update = self.updates.lock().await;
        let items = merge_recent(self.recent_searches().await?, query.to_owned(), |item| {
            item.to_lowercase()
        });
        self.write_json(SEARCHES_KEY, &items).await
    }

    /// Return up to 20 routes in most-recent-first order.
    pub async fn recent_routes(&self) -> Result<Vec<ViewedRoute>, String> {
        self.read_json(ROUTES_KEY).await
    }

    pub async fn record_route_view(&self, route: ViewedRoute) -> Result<(), String> {
        let _update = self.updates.lock().await;
        let items = merge_recent(self.recent_routes().await?, route, ViewedRoute::clone);
        self.write_json(ROUTES_KEY, &items).await
    }

    pub async fn load_settings(&self) -> Result<Settings, String> {
        self.read_json(SETTINGS_KEY).await
    }

    pub async fn save_settings(&self, settings: &Settings) -> Result<(), String> {
        self.write_json(SETTINGS_KEY, settings).await
    }

    /// Serializes read-modify-write settings changes so rapid taps cannot
    /// overwrite one another.
    pub async fn update_settings(
        &self,
        update: impl FnOnce(&mut Settings),
    ) -> Result<Settings, String> {
        let _guard = self.updates.lock().await;
        let mut settings = self.read_json(SETTINGS_KEY).await?;
        update(&mut settings);
        self.write_json(SETTINGS_KEY, &settings).await?;
        Ok(settings)
    }

    async fn read_json<T: DeserializeOwned + Default>(&self, key: &str) -> Result<T, String> {
        match self.backend.get(key).await? {
            Some(json) => serde_json::from_str(&json).map_err(|error| error.to_string()),
            None => Ok(T::default()),
        }
    }

    async fn write_json<T: Serialize>(&self, key: &str, value: &T) -> Result<(), String> {
        let json = serde_json::to_string(value).map_err(|error| error.to_string())?;
        self.backend.set(key, &json).await
    }
}

fn merge_recent<T, K: Eq + Hash>(
    items: Vec<T>,
    newest: T,
    mut identity: impl FnMut(&T) -> K,
) -> Vec<T> {
    let mut seen = HashSet::new();
    std::iter::once(newest)
        .chain(items)
        .filter(|item| seen.insert(identity(item)))
        .take(HISTORY_LIMIT)
        .collect()
}
