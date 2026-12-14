use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock},
    time::Duration,
};

#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use dioxus::core::Task;
use dioxus::prelude::*;
use futures::future::join_all;
use futures::{channel::oneshot, future, stream, StreamExt};
use futures_timer::Delay;

use crate::{
    api::{self, catalog, ctb, gmb, kmb, lrt, mtr, rail_data},
    haptics::{haptic, Haptic},
    i18n::{self, text, Lang, Text},
    store::{self, Favourite},
};

use super::amenities::{self, AmenityKind, AmenityScreen, AmenitySpotScreen};
use super::map::{self, MapEvent, MapPin, MapView};
use super::tram::TramNotice;
use crate::api::tram;

const TRAM_LINE_COLOUR: &str = "#005a33";
const JOINT_ROUTE_NUMBER_STYLE: &str = "background-image: linear-gradient(to bottom right, #0053B9 0%, #0053B9 49.5%, #EE171F 50.5%, #EE171F 100%); background-size: 100% 100%; background-repeat: no-repeat; -webkit-background-clip: text; background-clip: text; color: #0053B9; -webkit-text-fill-color: transparent; text-shadow: none;";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HomeMode {
    Bus,
    Mtr,
    Minibus,
    Lrt,
    Tram,
    Ferry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    All,
    Bus,
    Minibus,
}

/// Which live-bus feed the map shows: real Wheels tracking or ETA inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveSource {
    Wheels,
    Eta,
}

/// Which channel the live-source chip currently describes: real tracked
/// buses take the "Wheels" label while ETA-inferred positions fall back to
/// the prediction disclaimer — driven by `hk-map-event` `live-source`
/// updates from the map layer, not a user toggle.
static LIVE_SOURCE: GlobalSignal<LiveSource> = Signal::global(|| LiveSource::Wheels);

/// User override for which feed the map draws: `None` keeps both channels
/// (tracked markers shadow nearby inferred ones); a forced source hides the
/// other channel entirely.
static LIVE_PREF: GlobalSignal<Option<LiveSource>> = Signal::global(|| None);

/// False while Android reports the activity stopped. Polling loops read this
/// so moving the app to the background does not keep ETA/network work warm.
static APP_FOREGROUND: GlobalSignal<bool> = Signal::global(|| true);

/// Locate-recenter window: while the deadline is live, every *fresh* device
/// fix also flies the camera onto it (plain fixes only move the user dot so
/// late updates never yank the map while browsing). Armed at app start and
/// on every locate-button tap — parallel network/GPS fixes then converge on
/// the real position instead of leaving the camera on a stale last-known.
static LOCATE_RECENTER_UNTIL: GlobalSignal<Option<Instant>> = Signal::global(|| None);

/// Fixes reporting worse accuracy than this (metres) still move the user
/// dot but never pull the camera — cell-tower-only estimates can sit
/// kilometres off and would hop the map away from a better position.
const LOCATE_RECENTER_MAX_ACCURACY_M: f64 = 300.0;

/// Search is still playing the entrance from the home search pill.
static SEARCH_JUST_OPENED: GlobalSignal<bool> = Signal::global(|| false);

static SEARCH_CLOSING: GlobalSignal<bool> = Signal::global(|| false);

/// A page exit animation is in flight — a second Back press must not queue
/// another delayed flip on top of it.
static NAV_EXITING: GlobalSignal<bool> = Signal::global(|| false);

/// Home-family screens stay mounted underneath while a pushed page is open —
/// first as the visible "from" half of the seamless transition, then as
/// hidden stateful backing so Back can reveal the same rows without a remount.
static MORPH_HOME_UNDER: GlobalSignal<bool> = Signal::global(|| false);

static SEARCH_WORD_FLIPPED: GlobalSignal<bool> = Signal::global(|| false);

/// Bumped each time Back reveals the kept-alive Search page — its recents
/// resource restarts so the list reflects routes viewed while it sat under.
static SEARCH_REVEALED: GlobalSignal<u32> = Signal::global(|| 0);

/// Whether the native pinned-departure Live Update is currently active.
/// Android owns the notification itself; this only mirrors the UI state and
/// is cleared by the bridge's `hk-unpinned` event.
static PINNED_DEPARTURE: GlobalSignal<bool> = Signal::global(|| false);

/// Latest native device state reported by the performance-tier script. None
/// means the bridge has not answered yet (or the platform has no bridge).
static PERFORMANCE_TIER_STATE: GlobalSignal<Option<u8>> = Signal::global(|| None);
static THERMAL_STATUS_STATE: GlobalSignal<Option<i64>> = Signal::global(|| None);
static THERMAL_HEADROOM_STATE: GlobalSignal<Option<f64>> = Signal::global(|| None);

fn live_source_label(lang: Lang) -> String {
    match LIVE_PREF() {
        Some(LiveSource::Wheels) => "Wheels".to_owned(),
        Some(LiveSource::Eta) => "ETA".to_owned(),
        // Auto mode still names the feed actually drawing markers so the pill
        // never describes a source that isn't on the map.
        None => match LIVE_SOURCE() {
            LiveSource::Wheels => i18n::live_source_label(lang, "Wheels"),
            LiveSource::Eta => i18n::live_source_label(lang, "ETA"),
        },
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Screen {
    Home,
    Search(SearchMode),
    Route(RouteSelection),
    Journey {
        origin: api::journey::Coordinates,
        destination: api::journey::Coordinates,
        dest_label: Option<String>,
    },
    JourneyDetail {
        option: api::journey::JourneyOption,
        /// Destination name carried through so the last walk leg's navigation
        /// screen can say where it is heading.
        dest_label: Option<String>,
    },
    WalkNavigation(WalkNavRequest),
    PickDestination,

    #[allow(dead_code)]
    MtrStation {
        line: String,
        station: String,
    },
    Favourites,
    Settings,
    Toilets,
    Water,
    /// The amenity a list row tapped into — rendered like a route detail.
    AmenitySpot(Box<amenities::AmenitySpot>),
}

/// Everything walking navigation needs from the latest device fix. One signal
/// instead of a fistful of props, so the screen re-renders once per fix.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NavTelemetry {
    lat: f64,
    lon: f64,
    heading: Option<f64>,
    speed: Option<f64>,
    accuracy: Option<f64>,
    /// `false` marks the native bridge's cached last-known position.
    fresh: bool,
    updated_at: Option<Instant>,
    denied: bool,
    unavailable: bool,
}

impl NavTelemetry {
    /// Seeded on the map's fallback centre so navigation has a position to
    /// draw from before the first fix lands.
    const fn waiting() -> Self {
        Self {
            lat: 22.2976,
            lon: 114.1722,
            heading: None,
            speed: None,
            accuracy: None,
            fresh: false,
            updated_at: None,
            denied: false,
            unavailable: false,
        }
    }
}

/// Screens that drive the camera themselves — a location fix must never pull
/// them back to a flat z17 view. The picker reticle owns the centre, and
/// walking navigation's 55° follow camera would be hijacked mid-walk.
fn camera_owned_by_screen(screen: &Screen) -> bool {
    matches!(
        screen,
        Screen::PickDestination
            | Screen::Journey { .. }
            | Screen::JourneyDetail { .. }
            | Screen::WalkNavigation(_)
            // The amenity screens let the user pan the map to browse pins —
            // a location fix must not yank the camera back to the user.
            | Screen::Toilets
            | Screen::Water
            | Screen::AmenitySpot(_)
    )
}

/// A walk the user asked to navigate: the polyline, its turn-by-turn steps and
/// the totals the ETA card counts down from.
#[derive(Clone, Debug, PartialEq)]
struct WalkNavRequest {
    dest_label: String,
    destination: api::journey::Coordinates,
    path: Arc<[api::journey::Coordinates]>,
    steps: Arc<[api::journey::PedStep]>,
    total_metres: f64,
    total_minutes: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum BusCompany {
    Kmb,
    Ctb,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BusRoute {
    route: String,
    company: BusCompany,
    direction: String,
    service_type: String,
    origin: String,
    destination: String,
    origin_en: String,
    destination_en: String,
    joint: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GmbOption {
    region: String,
    route_code: String,
    route_id: String,
    route_seq: String,
    origin: String,
    destination: String,
    origin_en: String,
    destination_en: String,
    description: String,
    show_variant: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RouteSelection {
    Bus(BusRoute),
    Gmb {
        choice: GmbOption,
        alternatives: Vec<GmbOption>,
    },
    /// MTR line (`light_rail == false`) or Light Rail route, in one direction.
    /// `direction` is 1 or 2 matching the MTR/LRT open-data direction fields.
    Rail {
        code: String,
        light_rail: bool,
        direction: u8,
    },
    Tram {
        direction: tram::Direction,
    },
    Ferry {
        pier_id: String,
        route_id: String,
        destination: String,
    },
}

impl RouteSelection {
    fn route(&self) -> &str {
        match self {
            Self::Bus(route) => &route.route,
            Self::Gmb { choice, .. } => &choice.route_code,
            // Light rail shows its number (615); metro lines show the code
            // (KTL) — the localized name goes through route_display().
            Self::Rail { code, .. } => code,
            Self::Tram { .. } => "電車", // raw label: route-code fallback, display goes through route_display()
            Self::Ferry { route_id, .. } => route_id,
        }
    }

    /// Route label for display; the raw `route()` stays in the operator's own
    /// language for ids and live-bus keys.
    fn route_display(&self, lang: Lang) -> Cow<'_, str> {
        match self {
            Self::Rail {
                code,
                light_rail: false,
                ..
            } => rail_data::mtr_line(code)
                .map(|line| i18n::display_name(lang, line.name_zh, line.name_en))
                .unwrap_or_else(|| Cow::Borrowed(code.as_str())),
            Self::Tram { direction } => Cow::Borrowed(text(
                lang,
                match direction {
                    tram::Direction::Eastbound => Text::Eastbound,
                    tram::Direction::Westbound => Text::Westbound,
                },
            )),
            _ => Cow::Borrowed(self.route()),
        }
    }

    fn colour(&self) -> &'static str {
        match self {
            Self::Bus(route) => match route.company {
                BusCompany::Kmb => "#EE171F",
                BusCompany::Ctb => "#0053B9",
            },
            Self::Gmb { .. } => "#34C759",
            Self::Rail {
                code, light_rail, ..
            } => {
                if *light_rail {
                    "#D3A809"
                } else {
                    rail_data::mtr_line(code)
                        .map(|line| line.colour)
                        .unwrap_or("#d6282d")
                }
            }
            Self::Tram { .. } => TRAM_LINE_COLOUR,
            Self::Ferry { .. } => "#0077BE",
        }
    }

    fn operator(&self) -> &'static str {
        match self {
            Self::Bus(route) => match route.company {
                BusCompany::Kmb => "KMB",
                BusCompany::Ctb => "CTB",
            },
            Self::Gmb { .. } => "GMB",
            Self::Rail { light_rail, .. } => {
                if *light_rail {
                    "LRT"
                } else {
                    "MTR"
                }
            }
            Self::Tram { .. } => "TRAM",
            Self::Ferry { .. } => "FERRY",
        }
    }

    /// Operator wordmark for display. `operator()` stays in English because it
    /// keys live-data lookups; the badge a user reads is localized — KMB/CTB
    /// render as brand logos upstream so they never reach this path.
    fn operator_display(&self, lang: Lang) -> &'static str {
        match self.operator() {
            "GMB" => text(lang, Text::GreenMinibus),
            "LRT" => text(lang, Text::LightRail),
            "MTR" => text(lang, Text::Mtr),
            "TRAM" => text(lang, Text::Tram),
            "FERRY" => text(lang, Text::Ferry),
            raw => raw,
        }
    }

    /// Localized terminus name for display; pick the direction-matching
    /// `destination()` when a raw zh name is needed.
    fn destination(&self, lang: Lang) -> Cow<'_, str> {
        match self {
            Self::Bus(route) => i18n::display_name(lang, &route.destination, &route.destination_en),
            Self::Gmb { choice, .. } => {
                i18n::display_name(lang, &choice.destination, &choice.destination_en)
            }
            Self::Rail {
                code,
                light_rail,
                direction,
            } => {
                if *light_rail {
                    rail_data::light_rail_stops_on_route(code, *direction)
                        .last()
                        .map(|stop| i18n::display_name(lang, stop.name_zh, stop.name_en))
                        .unwrap_or_default()
                } else {
                    rail_data::mtr_line(code)
                        .and_then(|line| {
                            let station = if *direction == 2 {
                                line.stations.first()
                            } else {
                                line.stations.last()
                            };
                            station.and_then(|code| rail_data::mtr_station(code))
                        })
                        .map(|station| i18n::display_name(lang, station.name_zh, station.name_en))
                        .unwrap_or_default()
                }
            }
            Self::Tram { direction } => Cow::Borrowed(text(
                lang,
                match direction {
                    tram::Direction::Eastbound => Text::TramEastTerminus,
                    tram::Direction::Westbound => Text::TramWestTerminus,
                },
            )),
            Self::Ferry { destination, .. } => Cow::Borrowed(destination.as_str()),
        }
    }
}

impl BusCompany {
    fn tag(self) -> &'static str {
        match self {
            Self::Kmb => "KMB",
            Self::Ctb => "CTB",
        }
    }
}

type GmbKey = (String, String);
type GmbDetailCache = HashMap<GmbKey, Result<Vec<gmb::RouteVariant>, String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum SearchEntry {
    Bus(BusRoute),
    Gmb(gmb::RouteSummary),
    Rail(RailRoute),
    Tram(tram::Direction),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RailRoute {
    code: String,
    light_rail: bool,
    origin: String,
    destination: String,
    origin_en: String,
    destination_en: String,
}

impl SearchEntry {
    fn route_code(&self) -> &str {
        match self {
            Self::Bus(route) => &route.route,
            Self::Gmb(route) => &route.route_code,
            Self::Rail(route) => &route.code,
            Self::Tram(..) => "TRAM",
        }
    }

    fn sort_order(&self) -> u8 {
        match self {
            Self::Bus(route) if route.company == BusCompany::Kmb => 0,
            Self::Bus(_) => 1,
            Self::Gmb(_) => 2,
            Self::Rail(route) if route.light_rail => 4,
            Self::Rail(_) => 3,
            Self::Tram(direction) => match direction {
                tram::Direction::Eastbound => 5,
                tram::Direction::Westbound => 6,
            },
        }
    }
}

fn search_entries(
    query: &str,
    mode: SearchMode,
    routes: &[api::search::SearchRoute],
    route_prefix: bool,
) -> Vec<SearchEntry> {
    let current = query.trim().to_uppercase();
    if current.is_empty() && !route_prefix {
        return Vec::new();
    }

    let mut buses = HashMap::<(String, BusCompany, String), BusRoute>::new();
    let mut bus_ranks = HashMap::<(String, BusCompany, String), usize>::new();
    let mut minibuses = HashMap::<(String, String), gmb::RouteSummary>::new();
    let mut rail = HashMap::<(&'static str, String), RailRoute>::new();
    let mut tram = false;
    let mut insert_bus = |route: BusRoute, rank: usize| {
        let key = (
            route.route.clone(),
            route.company,
            route.service_type.clone(),
        );
        bus_ranks
            .entry(key.clone())
            .and_modify(|current| *current = (*current).min(rank))
            .or_insert(rank);
        match buses.entry(key) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(route);
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let current = entry.get();
                let current_rank = if matches!(current.direction.as_str(), "O" | "OI") {
                    0
                } else {
                    1
                };
                let next_rank = if matches!(route.direction.as_str(), "O" | "OI") {
                    0
                } else {
                    1
                };
                if next_rank < current_rank {
                    entry.insert(route);
                }
            }
        }
    };

    let matches = if route_prefix {
        routes
            .iter()
            .filter(|row| row.route.starts_with(&current))
            .collect()
    } else {
        api::search::search_routes(routes, &current)
    };
    // Best-match position per (route, operator) so exact/prefix hits outrank
    // fuzzy name matches when entries are re-sorted for display. Prefix-browse
    // mode keeps plain route ordering instead.
    let mut match_rank = HashMap::<(&str, &str), usize>::new();
    if !route_prefix {
        for (index, row) in matches.iter().enumerate() {
            match_rank
                .entry((row.route.as_str(), row.operator))
                .or_insert(index);
        }
    }
    // KMB joint services keyed by (route, direction) so a joint CTB leg can
    // adopt its counterpart's real service type instead of a guessed "1".
    let mut kmb_joint_services = HashMap::<(String, String), Vec<String>>::new();
    for row in routes.iter() {
        if row.operator == "KMB" && row.joint_operator.is_some() {
            kmb_joint_services
                .entry((row.route.clone(), row.direction.clone()))
                .or_default()
                .push(row.service_type.clone());
        }
    }
    for (match_index, route) in matches.iter().enumerate() {
        let entry_rank_hint = if route_prefix {
            usize::MAX
        } else {
            match_index
        };
        match route.operator {
            "KMB" | "LWB" | "CTB" if mode != SearchMode::Minibus => {
                let joint = route.joint_operator.is_some();
                let ctb_joint = joint && route.operator == "CTB";
                let ctb_direction = route
                    .joint_direction
                    .clone()
                    .unwrap_or_else(|| route.direction.clone());
                let ctb_service = kmb_joint_services
                    .get(&(route.route.clone(), ctb_direction.clone()))
                    .and_then(|services| {
                        services
                            .iter()
                            .find(|service| service.as_str() == "1")
                            .or_else(|| services.iter().min())
                    })
                    .cloned()
                    .unwrap_or_else(|| "1".to_owned());
                insert_bus(
                    BusRoute {
                        route: route.route.clone(),
                        company: if joint || route.operator != "CTB" {
                            BusCompany::Kmb
                        } else {
                            BusCompany::Ctb
                        },
                        direction: if ctb_joint {
                            ctb_direction
                        } else {
                            route.direction.clone()
                        },
                        service_type: if ctb_joint {
                            ctb_service.clone()
                        } else {
                            route.service_type.clone()
                        },
                        origin: route.origin.clone(),
                        destination: route.destination.clone(),
                        origin_en: route.origin_en.clone(),
                        destination_en: route.destination_en.clone(),
                        joint,
                    },
                    entry_rank_hint,
                );
            }
            "GMB" if mode != SearchMode::Bus => {
                if let Some(region) = route.region.as_ref() {
                    let key = (region.clone(), route.route.clone());
                    minibuses.entry(key).or_insert_with(|| gmb::RouteSummary {
                        region: region.clone(),
                        route_code: route.route.clone(),
                        route_id: String::new(),
                    });
                }
            }
            "MTR" | "LRT" if mode != SearchMode::Minibus => {
                let key = (route.operator, route.route.clone());
                rail.entry(key).or_insert_with(|| RailRoute {
                    code: route.route.clone(),
                    light_rail: route.operator == "LRT",
                    origin: route.origin.clone(),
                    destination: route.destination.clone(),
                    origin_en: route.origin_en.clone(),
                    destination_en: route.destination_en.clone(),
                });
            }
            "TRAM" if mode != SearchMode::Minibus => {
                tram = true;
            }
            _ => {}
        }
    }
    let mut entries = buses
        .into_values()
        .map(SearchEntry::Bus)
        .chain(minibuses.into_values().map(SearchEntry::Gmb))
        .chain(rail.into_values().map(SearchEntry::Rail))
        .chain(if tram {
            vec![
                SearchEntry::Tram(tram::Direction::Eastbound),
                SearchEntry::Tram(tram::Direction::Westbound),
            ]
        } else {
            Vec::new()
        })
        .collect::<Vec<_>>();
    let entry_rank = |entry: &SearchEntry| match entry {
        SearchEntry::Bus(route) => bus_ranks
            .get(&(
                route.route.clone(),
                route.company,
                route.service_type.clone(),
            ))
            .copied()
            .unwrap_or(usize::MAX),
        SearchEntry::Gmb(route) => match_rank
            .get(&(route.route_code.as_str(), "GMB"))
            .copied()
            .unwrap_or(usize::MAX),
        SearchEntry::Rail(route) => match_rank
            .get(&(
                route.code.as_str(),
                if route.light_rail { "LRT" } else { "MTR" },
            ))
            .copied()
            .unwrap_or(usize::MAX),
        SearchEntry::Tram(..) => match_rank
            .get(&("TRAM", "TRAM"))
            .copied()
            .unwrap_or(usize::MAX),
    };
    entries.sort_by(|left, right| {
        entry_rank(left)
            .cmp(&entry_rank(right))
            .then_with(|| left.route_code().cmp(right.route_code()))
            .then_with(|| left.sort_order().cmp(&right.sort_order()))
            .then_with(|| match (left, right) {
                (SearchEntry::Bus(left), SearchEntry::Bus(right)) => {
                    left.service_type.cmp(&right.service_type)
                }
                (SearchEntry::Gmb(left), SearchEntry::Gmb(right)) => left.region.cmp(&right.region),
                _ => std::cmp::Ordering::Equal,
            })
    });
    entries
}

fn valid_route_letters(
    query: &str,
    mode: SearchMode,
    routes: &[api::search::SearchRoute],
) -> Vec<char> {
    let query = query.trim().to_ascii_uppercase();
    let keys = routes
        .iter()
        .filter(|row| matches_search_mode(row, mode))
        .filter_map(|row| row.route.strip_prefix(&query)?.chars().next())
        .filter(char::is_ascii_alphabetic)
        .collect::<std::collections::BTreeSet<_>>();
    keys.into_iter().collect()
}

fn valid_route_digits(
    query: &str,
    mode: SearchMode,
    routes: &[api::search::SearchRoute],
) -> HashSet<char> {
    let query = query.trim().to_ascii_uppercase();
    routes
        .iter()
        .filter(|row| matches_search_mode(row, mode))
        .filter_map(|row| row.route.strip_prefix(&query)?.chars().next())
        .filter(char::is_ascii_digit)
        .collect()
}

fn viewed_route(entry: &SearchEntry) -> store::ViewedRoute {
    match entry {
        SearchEntry::Bus(route) => store::ViewedRoute {
            transport: store::TransportFilter::Bus,
            id: format!(
                "{}|{}|{}",
                route.company.tag(),
                route.route,
                route.service_type
            ),
        },
        SearchEntry::Gmb(route) => store::ViewedRoute {
            transport: store::TransportFilter::Minibus,
            id: format!("{}|{}", route.region, route.route_code),
        },
        SearchEntry::Rail(route) => store::ViewedRoute {
            transport: if route.light_rail {
                store::TransportFilter::Lrt
            } else {
                store::TransportFilter::Mtr
            },
            id: route.code.clone(),
        },
        SearchEntry::Tram(direction) => store::ViewedRoute {
            transport: store::TransportFilter::Tram,
            id: format!("TRAM|{}", direction.as_str()),
        },
    }
}

fn default_search_entries(
    mode: SearchMode,
    routes: &[api::search::SearchRoute],
    recent: &[store::ViewedRoute],
) -> Vec<SearchEntry> {
    let all = search_entries("", mode, routes, true);
    let by_id = all
        .iter()
        .map(|entry| (viewed_route(entry), entry))
        .collect::<HashMap<_, _>>();
    let mut recent = recent
        .iter()
        .filter_map(|route| {
            // Legacy recents pre-date the East/West split: an undirected
            // "TRAM" view resolves to the eastbound entry.
            let mut key = route.clone();
            if key.id == "TRAM" {
                key.id = "TRAM|eastbound".to_owned();
            }
            by_id.get(&key).map(|entry| (*entry).clone())
        })
        .collect::<Vec<_>>();
    // A stored view can normalize onto another's entry (e.g. legacy "TRAM"
    // → eastbound): keep each route once, first match wins.
    recent.dedup();
    if recent.is_empty() {
        all
    } else {
        recent
    }
}

fn record_route_view(route: store::ViewedRoute) {
    dioxus::core::spawn_forever(async move {
        let _ = store::STORE.record_route_view(route).await;
    });
}

fn matches_search_mode(row: &api::search::SearchRoute, mode: SearchMode) -> bool {
    match row.operator {
        "KMB" | "LWB" | "CTB" => mode != SearchMode::Minibus,
        "GMB" => mode != SearchMode::Bus,
        "MTR" | "LRT" => mode != SearchMode::Minibus,
        "TRAM" => mode != SearchMode::Minibus,
        _ => false,
    }
}

fn gmb_options(summary: &gmb::RouteSummary, variants: &[gmb::RouteVariant]) -> Vec<GmbOption> {
    gmb_variant_options(summary, variants)
        .into_iter()
        .flatten()
        .collect()
}

fn gmb_variant_options(
    summary: &gmb::RouteSummary,
    variants: &[gmb::RouteVariant],
) -> Vec<Vec<GmbOption>> {
    let show_variant = variants.len() > 1;
    variants
        .iter()
        .map(|variant| {
            variant
                .directions
                .iter()
                .map(|direction| GmbOption {
                    region: summary.region.clone(),
                    route_code: summary.route_code.clone(),
                    route_id: variant.route_id.clone(),
                    route_seq: direction.route_seq.clone(),
                    origin: direction.orig_tc.clone(),
                    destination: direction.dest_tc.clone(),
                    origin_en: direction.orig_en.clone(),
                    destination_en: direction.dest_en.clone(),
                    description: variant.description_tc.trim().to_owned(),
                    show_variant,
                })
                .collect()
        })
        .collect()
}

fn bundled_bus_routes() -> Arc<[BusRoute]> {
    catalog::routes()
        .iter()
        .filter_map(|row| {
            let company = match row.operator {
                catalog::Operator::Kmb => BusCompany::Kmb,
                catalog::Operator::Ctb => BusCompany::Ctb,
                catalog::Operator::Gmb => return None,
            };
            Some(BusRoute {
                route: row.number().to_owned(),
                company,
                direction: row.direction.clone(),
                service_type: row.service_type().to_owned(),
                origin: row.origin.clone(),
                destination: row.destination.clone(),
                origin_en: row.origin_en.clone(),
                destination_en: row.destination_en.clone(),
                joint: !row.joint_direction.is_empty(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct RouteStop {
    id: String,
    sequence: String,
    name_tc: String,
    name_en: String,
    lat: Option<f64>,
    lon: Option<f64>,
}

impl RouteStop {
    fn name(&self, lang: Lang) -> Cow<'_, str> {
        let name = i18n::display_name(lang, &self.name_tc, &self.name_en);
        if name.trim().is_empty() {
            Cow::Borrowed(self.id.as_str())
        } else {
            name
        }
    }
}

const STOP_DWELL_SECONDS: f64 = 60.0;
const BUS_METRES_PER_SECOND: f64 = 4.7;

/// A route opened without an explicit stop (from search) preselects the stop
/// nearest the device — but only inside this straight-line radius, matching
/// the journey planner's walking access range, so a faraway route still
/// lands on its first stop.
const NEARBY_STOP_RADIUS_METRES: f64 = 800.0;

fn nearest_stop_id(stops: &[RouteStop], location: Option<(f64, f64)>) -> Option<&str> {
    let (lat, lon) = location?;
    // The final stop of a directional list is arrival-only — preselecting it
    // would show a stop with no departures. Loop termini repeat the first
    // stop, so dropping the tail never loses a boarding stop there.
    stops
        .iter()
        .take(stops.len().saturating_sub(1))
        .filter_map(|stop| {
            let metres = api::nearby::haversine_distance(lat, lon, stop.lat?, stop.lon?);
            (metres <= NEARBY_STOP_RADIUS_METRES).then_some((stop.id.as_str(), metres))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id)
}

/// Estimated minutes from `from` to each later stop, from straight-line
/// distance plus a fixed dwell per stop (fitted to Wheels' route timeline).
/// Cruise speed and station dwell per mode for the timeline projection.
/// The bus figures (4.7 m/s, 60s) model urban bus-stop spacing; applying
/// them to heavy rail doubled the projected journey — Tiu Keng Leng to
/// Whampoa read as 73 minutes against a real-world half hour.
fn stop_offsets(stops: &[RouteStop], from: usize) -> Vec<Option<i64>> {
    stop_offsets_at_pace(stops, from, BUS_METRES_PER_SECOND, STOP_DWELL_SECONDS)
}

fn stop_offsets_at_pace(
    stops: &[RouteStop],
    from: usize,
    metres_per_second: f64,
    dwell_seconds: f64,
) -> Vec<Option<i64>> {
    let mut seconds = 0.0;
    let mut previous = stops.get(from).and_then(|stop| stop.lat.zip(stop.lon));
    stops
        .iter()
        .enumerate()
        .map(|(index, stop)| {
            if index <= from {
                return None;
            }
            let point = stop.lat.zip(stop.lon);
            seconds += dwell_seconds;
            if let (Some((lat, lon)), Some((next_lat, next_lon))) = (previous, point) {
                seconds += api::nearby::haversine_distance(lat, lon, next_lat, next_lon)
                    / metres_per_second;
            }
            previous = point.or(previous);
            Some((seconds / 60.0).round() as i64)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EtaDisplay {
    label: String,
    clock: String,
    live: bool,
    minutes: Option<i64>,
    departure_epoch_ms: Option<i64>,
    agency: Option<String>,
}

fn visible_route_etas(rows: &[EtaDisplay]) -> impl Iterator<Item = (String, &EtaDisplay)> {
    let mut occurrences = HashMap::new();
    rows.iter()
        .filter(|eta| eta.minutes.is_some())
        .take(3)
        .map(move |eta| {
            let identity = (
                eta.agency.as_deref().unwrap_or_default(),
                eta.departure_epoch_ms,
            );
            let occurrence = occurrences.entry(identity).or_insert(0);
            let key = format!("{}-{:?}-{occurrence}", identity.0, identity.1);
            *occurrence += 1;
            (key, eta)
        })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MotionPresence {
    Closed,
    Open,
    Closing,
}

fn close_presence(
    mut presence: Signal<MotionPresence>,
    selector: &'static str,
    focus: &'static str,
) {
    if *presence.peek() != MotionPresence::Open {
        return;
    }
    presence.set(MotionPresence::Closing);
    let evaluation = document::eval(&format!(
        r#"const node = document.querySelector("{selector}");
document.querySelector("{focus}")?.focus();
if (node) {{
    node.setAttribute("data-presence-exit", "");
    node.inert = true;
    const animations = node.getAnimations?.() || [];
    if (animations.length) await Promise.race([
        Promise.allSettled(animations.map(animation => animation.finished)),
        new Promise(resolve => setTimeout(resolve, 500)),
    ]);
}}
return true;"#
    ));
    spawn(async move {
        let _ = evaluation.join::<bool>().await;
        presence.set(MotionPresence::Closed);
    });
}

static APP_CSS: LazyLock<String> = LazyLock::new(|| {
    let mut css = format!(
        r#"
            @font-face {{ font-family: "Geist"; src: url("{}") format("woff2"); font-weight: 100 900; font-style: normal; font-display: swap; }}
            @font-face {{ font-family: "Glow Sans TC"; src: url("{}") format("woff2"); font-weight: 400; font-style: normal; font-display: swap; }}
            @font-face {{ font-family: "Glow Sans TC"; src: url("{}") format("woff2"); font-weight: 500; font-style: normal; font-display: swap; }}
            @font-face {{ font-family: "Glow Sans TC"; src: url("{}") format("woff2"); font-weight: 700; font-style: normal; font-display: swap; }}
            html, body, #main, #app {{ width: 100%; height: 100%; margin: 0; background: #000; }}
            .app-shell {{ position: relative; width: 100%; height: 100dvh; overflow: hidden; background: #000; }}
            .splash-screen {{ position: fixed; z-index: 9999; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; background: #000; color: #fff; font-family: "Geist", "Glow Sans TC", sans-serif; }}
        "#,
        asset!("/assets/fonts/Geist-Variable.woff2"),
        asset!("/assets/fonts/GlowSansTC-Regular.woff2"),
        asset!("/assets/fonts/GlowSansTC-Medium.woff2"),
        asset!("/assets/fonts/GlowSansTC-Bold.woff2"),
    );
    css.push_str(include_str!("../../assets/main.css"));
    css
});

#[component]
fn PickDestinationScreen(
    label: String,
    center: Option<(f64, f64)>,
    lang: Lang,
    on_close: EventHandler<()>,
    on_plan: EventHandler<(f64, f64, Option<String>)>,
) -> Element {
    let ready = center.is_some();
    rsx! {
        section {
            class: if ready { "destination-picker" } else { "destination-picker moving" },
            header { class: "journey-header",
                button {
                    class: "map-tool journey-back",
                    aria_label: "{text(lang, Text::Back)}",
                    onclick: move |_| on_close.call(()),
                    BackIcon {}
                }
                div { class: "journey-od pick-title", "{text(lang, Text::PickDestination)}" }
            }
            div { class: "pick-reticle", aria_hidden: true,
                svg { view_box: "0 0 24 32",
                    path {
                        d: "M12 31C9 25 1 18 1 12a11 11 0 1 1 22 0c0 6-8 13-11 19z",
                        fill: "#16834c",
                        stroke: "white",
                        stroke_width: "1.5",
                    }
                    circle { cx: "12", cy: "12", r: "3.6", fill: "white" }
                }
            }
            div { class: "pick-bar",
                div { class: "pick-bar-text",
                    span { class: "pick-bar-label", "{text(lang, Text::Nearby)}" }
                    strong {
                        if !ready {
                            "{text(lang, Text::AimMapCentre)}"
                        } else if label.is_empty() {
                            "{text(lang, Text::MapPickedLocation)}"
                        } else {
                            "{label}"
                        }
                    }
                    span { class: "pick-bar-hint", "{text(lang, Text::MoveMapToPin)}" }
                }
                button {
                    class: "pick-bar-go",
                    "data-morph-src": "journey",
                    "data-morph-key": "pick-go",
                    disabled: !ready,
                    onclick: move |_| {
                        if let Some((lat, lon)) = center {
                            haptic(Haptic::Medium);
                            let dest_label = (!label.is_empty()).then(|| label.clone());
                            on_plan.call((lat, lon, dest_label));
                        }
                    },
                    "{text(lang, Text::PlanRoute)}"
                }
            }
        }
    }
}

#[component]
fn AppStyle() -> Element {
    let css = APP_CSS.as_str();
    rsx! {
        style { "{css}" }
    }
}

#[component]
pub fn App() -> Element {
    let screen = use_signal(|| Screen::Home);
    let navigation_stack = use_signal(|| vec![Screen::Home]);
    let home_modes = use_signal(|| None::<HomeMode>);
    let bus_routes = use_signal(bundled_bus_routes);
    let mut search_routes = use_signal(|| Arc::<[api::search::SearchRoute]>::from(Vec::new()));
    // Decompressing and parsing the bundled multi-megabyte route index is
    // useful for Search but must not block the first Home render. Load it on
    // the first spawned task instead; Search normally opens long after this.
    use_future(move || async move {
        // Let the first Home frame commit before the synchronous gzip/JSON
        // parse takes over the WebView's main thread.
        Delay::new(Duration::from_millis(300)).await;
        if search_routes.peek().is_empty() {
            search_routes.set(api::search::bundled_index());
        }
    });
    // The bundled index already drives Search. Refresh the multi-megabyte
    // online catalog at most once a day, after startup has settled and only
    // while Home is idle in the foreground — never as a side effect of the
    // user opening Search.
    use_future(move || async move {
        Delay::new(Duration::from_secs(12)).await;
        while !APP_FOREGROUND() || !matches!(*screen.peek(), Screen::Home) {
            Delay::new(Duration::from_secs(2)).await;
        }
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        if matches!(
            store::STORE
                .cache_get::<bool>("search-index-refresh", 1, now_ms)
                .await,
            Ok(Some(true))
        ) {
            return;
        }
        if let Ok(index) = api::search::route_index().await {
            search_routes.set(index);
            let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
            let _ = store::STORE
                .cache_put(
                    "search-index-refresh",
                    1,
                    &true,
                    Duration::from_secs(86_400),
                    now_ms,
                )
                .await;
        }
    });
    // Timetable pack update channel: restore a downloaded pack before the
    // graph warms so its first resolution sees it. The expensive journey
    // graph build and network update check wait until startup has settled —
    // they are not needed to paint Home.
    use_future(move || async move {
        spawn(async move {
            // The ferry GTFS bundle is ~57MB: the first download+parse takes
            // far longer than the per-operator nearby timeout, so warm it in
            // the background — nearby ticks pick up ferry rows once the
            // dataset is cached. This must fire before anything else in the
            // startup chain can stall, and it must retry: the nearby ticks'
            // own dataset calls time out and restart forever, so this warm
            // is the only caller that can ever finish the first download.
            // No attempt cap: offline-at-launch must not permanently cost
            // the ferries. The tick's own dataset calls time out and die
            // mid-download, so this app-lifetime warm is the only caller
            // whose download can ever finish on a slow or late connection —
            // once it holds the dataset mutex the load is uncancellable.
            loop {
                if api::ferry::piers().await.is_ok() {
                    break;
                }
                Delay::new(Duration::from_secs(30)).await;
            }
        });
        api::journey::restore_pack_update().await;
        Delay::new(Duration::from_secs(4)).await;
        api::journey::warm();
        api::journey::check_pack_update().await;
    });
    let mut language = use_signal(Lang::default);
    let mut search_animation = use_signal(store::SearchAnimation::default);
    let mut performance_mode = use_signal(store::PerformanceMode::default);
    let mut thermal_optimization = use_signal(|| true);
    let mut cloud_routing = use_signal(|| true);
    let mut unified_route_design = use_signal(|| true);
    let mut onboarded = use_signal(|| None::<bool>);
    let mut quick_places = use_signal(|| (None::<store::QuickPlace>, None::<store::QuickPlace>));
    let mut quick_places_open = use_signal(|| false);
    let gmb_detail_cache = use_signal(GmbDetailCache::new);
    let gmb_loading = use_signal(HashSet::<GmbKey>::new);
    let mtr_lines = use_signal(|| mtr::lines().unwrap_or_default());
    let lrt_stations = use_signal(|| lrt::stations().unwrap_or_default());
    let mut favourites = use_signal(Vec::<Favourite>::new);
    let mut favourite_revision = use_signal(|| 0_u64);
    let mut selected_stop = use_signal(|| None::<String>);
    let mut stop_history = use_signal(Vec::<String>::new);
    let mut initial_stop = use_signal(|| None::<String>);
    let mut device_location = use_signal(|| (22.2976_f64, 114.1722_f64));
    let mut device_location_available = use_signal(|| false);
    // Latest fix in navigation shape, and whether the walk camera still
    // follows the arrow (a map pan hands control back to the user).
    let mut nav_telemetry = use_signal(NavTelemetry::waiting);
    let mut walk_nav_following = use_signal(|| true);
    let mut amenity_walk_busy = use_signal(|| false);
    let mut amenity_walk_error = use_signal(|| false);
    let nearby_rows = use_signal(Vec::<api::nearby::NearbyDeparture>::new);
    let mut nearby_refresh_task = use_signal(|| None::<Task>);
    // False until the first live fetch commits — the empty-sheet message is
    // gated on this so cold start never flashes "no departures, tap to retry"
    // while the first batch is still in flight.
    let nearby_published = use_signal(|| false);
    let mut nearby_retry = use_signal(|| 0_u64);
    let mut nearby_sheet_expanded = use_signal(|| false);
    // Latest live batches with the location they were fetched at — reused
    // across effect rebuilds so expanding the sheet keeps numbers warm.
    let nearby_live = use_signal(|| {
        (
            0.0_f64,
            0.0_f64,
            <[Vec<api::nearby::NearbyDeparture>; api::nearby::OPERATOR_COUNT]>::default(),
        )
    });
    // Wheels' InteractionManager boost: recently opened routes pull their
    // cards forward in the nearby list.
    let mut nearby_boost = use_signal(HashSet::<store::ViewedRoute>::new);
    let mut nearby_page_index = use_signal(std::collections::BTreeMap::<String, usize>::new);
    // Wheels-style destination picking: the search sheet's "從地圖中選擇目的地"
    // Latest "map-center" event — only consumed on Screen::PickDestination,
    // where the fixed reticle reads the centre under the pin as destination.
    let mut map_center = use_signal(|| None::<(f64, f64)>);
    let pick_area = use_memo(move || {
        map_center()
            .and_then(|(lat, lon)| {
                api::journey::nearest_stops(api::journey::Coordinates { lat, lon }, 400.0, 1)
                    .into_iter()
                    .next()
                    .map(|(stop, _)| area_label(language(), &stop.name_tc, &stop.name_en))
            })
            .unwrap_or_default()
    });
    let show_splash = use_signal(|| true);
    let splash_fading = use_signal(|| false);
    let main_css_ready = use_signal(|| false);
    let mut warm_search = use_signal(|| None::<bool>);

    // PedRoute turn-by-turn text is fetched deep in the journey layer, which
    // never sees UI state — publish the language there whenever it changes so
    // walking instructions match the UI tongue.
    use_effect(move || {
        api::journey::set_directions_english(language() == Lang::En);
    });

    use_effect(move || {
        if !main_css_ready()
            || onboarded() != Some(true)
            || !matches!(screen(), Screen::Home)
            || warm_search().is_some()
        {
            return;
        }
        spawn(async move {
            let evaluation = document::eval(
                r#"
                    if (document.documentElement.dataset.searchAnim === "b") return false;
                    await new Promise(resolve => {
                        if (window.requestIdleCallback) {
                            requestIdleCallback(resolve, { timeout: 200 });
                        } else {
                            requestAnimationFrame(() => setTimeout(resolve, 0));
                        }
                    });
                    return document.documentElement.dataset.searchAnim !== "b";
                "#,
            );
            if evaluation.join::<bool>().await.unwrap_or(false)
                && matches!(*screen.peek(), Screen::Home)
                && warm_search.peek().is_none()
            {
                warm_search.set(Some(true));
            }
        });
    });

    use_effect(move || {
        let can_go_back =
            navigation_stack().len() > 1 || !stop_history().is_empty() || nearby_sheet_expanded();
        document::eval(if can_go_back {
            "window.HkAndroid?.setBackEnabled(true);"
        } else {
            "window.HkAndroid?.setBackEnabled(false);"
        });
    });

    use_future(|| async move {
        let mut evaluation = document::eval(
            r#"
                document.addEventListener("scroll", (event) => {
                    const row = event.target;
                    if (!row.matches?.(".route-eta-row")) return;
                    const cards = row.querySelectorAll(".route-eta-card");
                    if (cards.length < 2) return;
                    const width = cards[0].getBoundingClientRect().width;
                    const gap = Number.parseFloat(getComputedStyle(row).columnGap) || 0;
                    const index = Math.round(row.scrollLeft / Math.max(width + gap, 1));
                    const previous = row.dataset.hkPagerIndex;
                    row.dataset.hkPagerIndex = String(index);
                    if (previous !== undefined && previous !== String(index)) {
                        dioxus.send({ id: String(index), kind: "eta-page" });
                    }
                }, { capture: true, passive: true });
                await new Promise(() => {});
            "#,
        );
        while let Ok(event) = evaluation.recv::<MapEvent>().await {
            if event.kind == "eta-page" {
                haptic(Haptic::Light);
            }
        }
    });

    use_future(move || async move {
        let settings = store::STORE.load_settings().await.unwrap_or_default();
        onboarded.set(Some(settings.onboarded));
        quick_places.set((settings.home, settings.work));
        search_animation.set(settings.search_animation);
        performance_mode.set(settings.performance_mode);
        thermal_optimization.set(settings.thermal_optimization);
        cloud_routing.set(settings.cloud_routing);
        unified_route_design.set(settings.unified_route_design);
        language.set(match settings.language {
            store::Language::ZhHk => Lang::ZhHk,
            store::Language::En => Lang::En,
        });
    });

    use_future(move || async move {
        favourites.set(store::load().await);
        if let Ok(recent) = store::STORE.recent_routes().await {
            nearby_boost.set(recent.into_iter().collect());
        }
        // Seed the sheet from the last fix so a cold start renders the real
        // neighbourhood before GPS lands, then each fix refines it.
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        if let Ok(Some((lat, lon))) = store::STORE
            .cache_get::<(f64, f64)>("last-location", 1, now_ms)
            .await
        {
            if !device_location_available() {
                device_location.set((lat, lon));
                map::set_user_location(lat, lon, true);
            }
        }
    });

    use_future(|| async move {
        let _ = document::eval(include_str!("../../assets/overscroll.js"));
        let _evaluation = document::eval(
            r#"
                const viewport = document.querySelector('meta[name="viewport"]') || document.createElement("meta");
                viewport.name = "viewport";
                viewport.content = "width=device-width, initial-scale=1, viewport-fit=cover";
                if (!viewport.isConnected) document.head.append(viewport);

                const updateSafeArea = () => {
                    const insets = window.HKTransitInsets;
                    const read = (side) => {
                        try {
                            return Number(insets?.[side]?.()) || 0;
                        } catch {
                            return 0;
                        }
                    };
                    const root = document.documentElement;
                    root.style.setProperty("--sat", `${read("top")}px`);
                    root.style.setProperty("--sab", `${read("bottom")}px`);
                    root.style.setProperty("--sal", `${read("left")}px`);
                    root.style.setProperty("--sar", `${read("right")}px`);
                };
                updateSafeArea();
                window.addEventListener("hk-insets", updateSafeArea);
                window.addEventListener("resize", updateSafeArea);
                window.addEventListener("orientationchange", updateSafeArea);
                // The first inset dispatch can land before this listener is
                // registered — retry briefly so --sab is never stuck at 0.
                for (const ms of [120, 400, 1200]) {
                    setTimeout(updateSafeArea, ms);
                }
                await new Promise(() => {});
            "#,
        );
        std::future::pending::<()>().await;
    });

    use_effect(move || {
        let home_visible = screen() == Screen::Home && APP_FOREGROUND();
        let (lat, lon) = device_location();
        let _retry = nearby_retry();
        // The card set stays fixed for the session — like Wheels, where
        // scrolling expands ETA coverage but never inserts new route cards
        // mid-scroll. Only the 30s tick re-evaluates service windows.
        let stop_limit = api::nearby::NEARBY_STOP_LIMIT;
        if !home_visible {
            return;
        }
        if let Some(previous) = nearby_refresh_task.peek().as_ref() {
            previous.cancel();
        }
        let mut nearby_rows = nearby_rows;
        let mut nearby_live = nearby_live;
        let mut nearby_boost = nearby_boost;
        let mut nearby_published = nearby_published;
        let bundled = api::nearby::bundled_departures_within(lat, lon, 500.0, stop_limit);
        // Live batches survive a rebuild at the same spot (sheet toggle,
        // retry) so widening coverage never blanks numbers already shown;
        // a genuinely new neighbourhood drops them since their stops no longer
        // apply; sub-100m GPS drift must not blank every ETA on Back.
        // peek() — a reactive read would re-run this effect on every set
        // from the spawned task and restart the fetch loop forever.
        let persisted = (*nearby_live.peek()).clone();
        let same_neighbourhood =
            api::nearby::haversine_distance(persisted.0, persisted.1, lat, lon) <= 100.0;
        let batches: [Vec<api::nearby::NearbyDeparture>; api::nearby::OPERATOR_COUNT] = if same_neighbourhood {
            persisted.2
        } else {
            Default::default()
        };
        nearby_rows.set(api::nearby::with_live_departures(&bundled, &batches));
        nearby_refresh_task.set(Some(spawn(async move {
            let mut batches = batches;
            loop {
                if *screen.peek() != Screen::Home || !*APP_FOREGROUND.peek() {
                    // Idle instead of exiting: the effect above is supposed to
                    // respawn this task when Home returns, but if that respawn
                    // is ever missed the nearby sheet freezes forever — rows
                    // were observed stuck for minutes until a lucky navigation
                    // restarted the effect. Sleeping here costs nothing (no
                    // network while hidden) and the loop simply resumes
                    // fetching when Home is visible again.
                    Delay::new(Duration::from_secs(2)).await;
                    continue;
                }
                // Re-evaluate schedule windows + static ETAs each tick so
                // routes appear/disappear as their service windows move.
                let bundled = api::nearby::bundled_departures_within(lat, lon, 500.0, stop_limit);
                let _ = api::nearby::nearby_departures_within(
                    lat,
                    lon,
                    500.0,
                    stop_limit,
                    |operator, rows| {
                        if batches[operator].is_empty() && rows.is_empty() {
                            return;
                        }
                        batches[operator] = rows;
                    },
                )
                .await;
                // Publish operator batches in one commit. Updating per operator
                // made cards appear and reorder several times in a row; the
                // sheet should settle once with the complete live picture.
                nearby_live.set((lat, lon, batches.clone()));
                nearby_rows.set(api::nearby::with_live_departures(&bundled, &batches));
                nearby_published.set(true);
                if let Ok(recent) = store::STORE.recent_routes().await {
                    nearby_boost.set(recent.into_iter().collect());
                }
                Delay::new(Duration::from_secs(30)).await;
            }
        })));
    });

    use_future(move || async move {
        loop {
            Delay::new(Duration::from_secs(30)).await;
            if *APP_FOREGROUND.peek() && matches!(*screen.peek(), Screen::Favourites) {
                favourite_revision += 1;
            }
        }
    });

    use_future(move || async move {
        let mut main_css_ready = main_css_ready;
        let evaluation = document::eval(
            r#"
                window.__hkMainCssReady = true;
                window.dispatchEvent(new Event("hk-main-css-ready"));
                return true;
            "#,
        );
        if evaluation.join::<bool>().await.unwrap_or(false) {
            main_css_ready.set(true);
        }
    });

    use_future(move || async move {
        let mut evaluation = document::eval(
            r#"
                window.history.replaceState(
                    { hkTransit: true, root: true },
                    "",
                    window.location.href
                );
                window.addEventListener("popstate", (event) => {
                    if (window.__hkPhotoPopstate?.(event.state)) return;
                    if (window.__hkSuppressPopstate) {
                        window.__hkSuppressPopstate = false;
                        window.__hkNativeBackPending = false;
                        return;
                    }
                    if (event.state && event.state.hkTransit) {
                        dioxus.send({ id: "", kind: "back" });
                    }
                });
                const retryStaleEta = () => document.querySelector(".route-eta-retry")?.click();
                window.addEventListener("hk-app-resume", () => {
                    // WebView timers/network callbacks can be suspended while the
                    // activity is in the background. If an ETA fetch is waiting
                    // for its retry delay, foregrounding retries it immediately.
                    retryStaleEta();
                    window.setTimeout(retryStaleEta, 250);
                    window.setTimeout(retryStaleEta, 1000);
                    window.__hkRequestLocation?.();
                });
                window.addEventListener("hk-pin-started", () => {
                    dioxus.send({ id: "", kind: "pin-started" });
                });
                window.addEventListener("hk-unpinned", () => {
                    dioxus.send({ id: "", kind: "unpinned" });
                });
                const syncPinnedState = () => {
                    if (typeof window.HkAndroid?.isRoutePinned === "function") {
                        dioxus.send({
                            id: "",
                            kind: window.HkAndroid.isRoutePinned() ? "pin-started" : "unpinned",
                        });
                    }
                };
                syncPinnedState();
                window.addEventListener("hk-foreground", syncPinnedState);
                document.addEventListener("animationend", (event) => {
                    const search = event.target.closest?.(".search-screen");
                    if (!search) return;
                    switch (event.animationName) {
                        case "search-pill-fill-open":
                        case "search-b-shell-rise":
                        case "search-open-no-motion":
                        case "search-open-reduced":
                            if (search.classList.contains("search-fresh")) {
                                dioxus.send({ id: "", kind: "search-opened" });
                            }
                            break;
                        case "search-pill-fill-close":
                        case "search-b-shell-out":
                        case "search-close-no-motion":
                        case "search-close-reduced":
                            if (search.classList.contains("search-closing")) {
                                dioxus.send({ id: "", kind: "search-closed" });
                            }
                            break;
                    }
                }, true);
                window.addEventListener("hk-back-stepped", () => {
                    window.__hkNativeBackPending = false;
                });
                window.addEventListener("hk-back", () => {
                    if (window.__hkPhotoClose?.()) return;
                    if (window.__hkCancelSearchRoutePreview?.()) return;
                    const sourceMenu = document.querySelector(".live-source-toggle[aria-expanded='true']");
                    if (sourceMenu) {
                        sourceMenu.click();
                        return;
                    }
                    const state = window.history.state;
                    if (state && state.hkTransit && !state.root) {
                        // Native Back reaches JS before any browser entry has
                        // moved. Handle it in the same navigation turn as the
                        // close button, then consume exactly one entry silently
                        // from Rust; otherwise popstate pays a second WebView
                        // round trip and the exit visibly starts in jumps.
                        if (!window.__hkNativeBackPending) {
                            window.__hkNativeBackPending = true;
                            window.setTimeout(() => {
                                window.__hkNativeBackPending = false;
                            }, 900);
                            dioxus.send({ id: "", kind: "native-back" });
                        }
                    } else if (document.querySelector(".nearby-sheet.expanded")) {
                        const homeOverlay = document.querySelector(".home-overlay");
                        if (homeOverlay && homeOverlay.scrollTop > 0) {
                            homeOverlay.scrollTo({ top: 0, behavior: "smooth" });
                        }
                        const nearbySheet = document.querySelector(".nearby-sheet");
                        if (nearbySheet) nearbySheet.scrollTo({ top: 0, behavior: "smooth" });
                        dioxus.send({
                            id: "",
                            kind: "home-sheet",
                            expanded: false
                        });
                    } else {
                        window.HkAndroid?.moveToBack?.();
                    }
                });
                await new Promise(() => {});
            "#,
        );
        while let Ok(event) = evaluation.recv::<MapEvent>().await {
            match event.kind.as_str() {
                "back" => {
                    handle_navigation_back(screen, navigation_stack, stop_history, selected_stop);
                }
                "native-back" => {
                    let stepped_through_stop = matches!(screen(), Screen::Route(_))
                        && pop_route_stop(stop_history, selected_stop);
                    if stepped_through_stop {
                        haptic(Haptic::Soft);
                        *SEARCH_JUST_OPENED.write() = false;
                    } else {
                        close_navigation_back(
                            screen,
                            navigation_stack,
                            stop_history,
                            selected_stop,
                        );
                    }
                }
                "pin-started" => {
                    *PINNED_DEPARTURE.write() = true;
                }
                "unpinned" => {
                    *PINNED_DEPARTURE.write() = false;
                }
                "search-opened" => {
                    *SEARCH_JUST_OPENED.write() = false;
                }
                "search-closed" => {
                    *SEARCH_CLOSING.write() = false;
                    // The first open consumes the hidden prewarmed Search tree.
                    // Re-arm it after the close lands or every later open pays
                    // the full list/keypad mount cost inside the morph.
                    warm_search.set(None);
                }
                "home-sheet" => {
                    let expanded = nearby_sheet_expanded();
                    let next = event.expanded.unwrap_or(!expanded);
                    if expanded && !next {
                        haptic(Haptic::Soft);
                    }
                    nearby_sheet_expanded.set(next);
                }
                _ => {}
            }
        }
    });

    use_future(move || async move {
        let mut evaluation = document::eval(
            r#"
                // One fix shape for both the one-shot query and the
                // continuous watch, so navigation never has to care which
                // provider answered. Bearing/speed only pass through when the
                // device actually reported them.
                const sendFix = (coords, fresh) => dioxus.send({
                    id: "",
                    kind: "location",
                    lat: coords.latitude,
                    lon: coords.longitude,
                    fresh,
                    accuracy: Number.isFinite(coords.accuracy) ? coords.accuracy : null,
                    heading: Number.isFinite(coords.heading) && coords.heading >= 0
                        ? coords.heading
                        : null,
                    speed: Number.isFinite(coords.speed) && coords.speed >= 0
                        ? coords.speed
                        : null
                });
                const requestLocation = () => {
                    if (typeof window.HkAndroid?.requestLocation === "function") {
                        window.HkAndroid.requestLocation();
                    } else if (!navigator.geolocation) {
                        dioxus.send({ id: "", kind: "location-denied" });
                    } else {
                        navigator.geolocation.getCurrentPosition(
                            ({ coords }) => sendFix(coords, true),
                            () => dioxus.send({ id: "", kind: "location-denied" }),
                            { enableHighAccuracy: true, timeout: 12000, maximumAge: 30000 }
                        );
                    }
                };
                window.__hkRequestLocation = requestLocation;
                // Walking navigation streams instead of polling: a watch keeps
                // the arrow moving between requests and carries the GNSS
                // bearing/speed a one-shot query rarely has.
                let watchId = null;
                window.__hkStartLocationWatch = () => {
                    if (typeof window.HkAndroid?.startLocationWatch === "function") {
                        window.HkAndroid.startLocationWatch();
                        return;
                    }
                    if (watchId !== null || !navigator.geolocation) return;
                    watchId = navigator.geolocation.watchPosition(
                        ({ coords }) => sendFix(coords, true),
                        () => dioxus.send({ id: "", kind: "location-denied" }),
                        { enableHighAccuracy: true, maximumAge: 1000, timeout: 10000 }
                    );
                };
                window.__hkStopLocationWatch = () => {
                    if (typeof window.HkAndroid?.stopLocationWatch === "function") {
                        window.HkAndroid.stopLocationWatch();
                        return;
                    }
                    if (watchId !== null && navigator.geolocation) {
                        navigator.geolocation.clearWatch(watchId);
                    }
                    watchId = null;
                };
                window.addEventListener("hk-location", (event) => {
                    const detail = event.detail || {};
                    if (Number.isFinite(detail.lat) && Number.isFinite(detail.lon)) {
                        sendFix(
                            {
                                latitude: detail.lat,
                                longitude: detail.lon,
                                accuracy: detail.accuracy,
                                heading: detail.heading,
                                speed: detail.speed
                            },
                            detail.fresh !== false
                        );
                    } else {
                        dioxus.send({
                            id: "",
                            kind: detail.error === "permission_denied"
                                ? "location-denied"
                                : "location-unavailable"
                        });
                    }
                });
                requestLocation();
                await new Promise(() => {});
            "#,
        );
        let mut centered_once = false;
        let mut last_location_saved: Option<(f64, f64, Instant)> = None;
        let mut last_device_location_commit: Option<(f64, f64, Instant)> = None;
        // Startup gets the same recenter window as the locate button: the
        // last-known position paints instantly, then each fresher fix
        // (network → GPS) pulls the camera onto the real position.
        *LOCATE_RECENTER_UNTIL.write() = Some(Instant::now() + Duration::from_secs(12));
        while let Ok(event) = evaluation.recv::<MapEvent>().await {
            match event.kind.as_str() {
                "location" => {
                    if let (Some(lat), Some(lon)) = (event.lat, event.lon) {
                        device_location_available.set(true);
                        // GPS watches can emit once per second even when the
                        // user is stationary. Nearby/journey state only needs
                        // neighbourhood accuracy; committing every jittery fix
                        // restarts the nearby effect and its network loop.
                        // Navigation still receives the precise telemetry below.
                        let should_commit_location =
                            last_device_location_commit.is_none_or(|(slat, slon, at)| {
                                api::nearby::haversine_distance(slat, slon, lat, lon) > 50.0
                                    || at.elapsed() > Duration::from_secs(60)
                            });
                        if should_commit_location {
                            device_location.set((lat, lon));
                            last_device_location_commit = Some((lat, lon, Instant::now()));
                        }
                        // Persist a coarse last-known fix so the next cold
                        // start renders the right neighbourhood instantly.
                        let should_save = last_location_saved.is_none_or(|(slat, slon, at)| {
                            api::nearby::haversine_distance(slat, slon, lat, lon) > 150.0
                                || at.elapsed() > Duration::from_secs(300)
                        });
                        if should_save {
                            let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
                            let _ = store::STORE
                                .cache_put(
                                    "last-location",
                                    1,
                                    &(lat, lon),
                                    Duration::from_secs(30 * 86_400),
                                    now_ms,
                                )
                                .await;
                            last_location_saved = Some((lat, lon, Instant::now()));
                        }
                        // Center on the first fix only — a later, more accurate
                        // update should move the dot without yanking the map.
                        // The recenter window (app start / locate button) is
                        // the exception: every fresh fix inside it re-centres
                        // so parallel providers converge on the true spot.
                        let fresh = event.fresh.unwrap_or(true);
                        let locate_fix = fresh
                            && event
                                .accuracy
                                .is_none_or(|a| a <= LOCATE_RECENTER_MAX_ACCURACY_M)
                            && LOCATE_RECENTER_UNTIL().is_some_and(|until| Instant::now() < until);
                        // Only fresh fixes move the camera — a stale
                        // last-known emit can be kilometres off and the user
                        // sees the map land somewhere they are not.
                        // …and never while a screen owns the camera itself:
                        // the picker reticle and walking navigation would be
                        // yanked back to a flat z17 view mid-gesture.
                        let center = fresh
                            && (!centered_once || locate_fix)
                            && !camera_owned_by_screen(&screen.peek());
                        if center {
                            centered_once = true;
                        }
                        nav_telemetry.set(NavTelemetry {
                            lat,
                            lon,
                            heading: event
                                .heading
                                .filter(|value| value.is_finite() && *value >= 0.0),
                            speed: event
                                .speed
                                .filter(|value| value.is_finite() && *value >= 0.0),
                            accuracy: event.accuracy,
                            fresh,
                            updated_at: Some(Instant::now()),
                            denied: false,
                            unavailable: false,
                        });
                        map::set_user_location(lat, lon, center);
                    }
                }
                "location-denied" | "location-unavailable" => {
                    let denied = event.kind.as_str() == "location-denied";
                    device_location_available.set(false);
                    device_location.set((22.2976, 114.1722));
                    // The fallback overwrites the committed fix. Clear the
                    // throttle state so the first successful retry always
                    // repopulates nearby/journey state, even when it is close
                    // to the fix committed before the temporary error.
                    last_device_location_commit = None;
                    let mut telemetry = nav_telemetry.write();
                    telemetry.denied = denied;
                    telemetry.unavailable = !denied;
                    telemetry.fresh = false;
                    telemetry.updated_at = Some(Instant::now());
                    drop(telemetry);
                    map::set_fallback_location(
                        22.2976,
                        114.1722,
                        !camera_owned_by_screen(&screen.peek()),
                    );
                }
                _ => {}
            }
        }
    });

    use_future(move || async move {
        let mut evaluation = document::eval(
            r#"
                window.addEventListener("hk-home-sheet-change", (event) => {
                    dioxus.send({
                        id: "",
                        kind: "home-sheet",
                        expanded: event.detail?.expanded
                    });
                });
                if (!window.__hkNearbyPagerBound) {
                    window.__hkNearbyPagerBound = true;
                    document.addEventListener("click", (event) => {
                        const row = event.target?.closest?.(".nearby-row");
                        const pager = row?.querySelector?.(".nearby-pager");
                        if (!pager?.dataset.dragged) return;
                        event.preventDefault();
                        event.stopPropagation();
                        delete pager.dataset.dragged;
                    }, { capture: true });
                    document.addEventListener("dragstart", (event) => {
                        if (event.target?.closest?.(".nearby-pager")) {
                            event.preventDefault();
                        }
                    }, { capture: true });
                    document.addEventListener("pointerdown", (event) => {
                        if (event.pointerType === "touch") return;
                        const el = event.target?.closest?.(".nearby-pager");
                        if (!el || el.children.length < 2) return;
                        const startX = event.clientX;
                        const startScroll = el.scrollLeft;
                        let moved = false;
                        el.style.scrollSnapType = "none";
                        const move = (moveEvent) => {
                            const delta = moveEvent.clientX - startX;
                            if (Math.abs(delta) > 4) moved = true;
                            el.scrollLeft = startScroll - delta;
                        };
                        const up = () => {
                            el.style.scrollSnapType = "";
                            if (moved) el.dataset.dragged = "1";
                            document.removeEventListener("pointermove", move, true);
                            document.removeEventListener("pointerup", up, true);
                            document.removeEventListener("pointercancel", up, true);
                        };
                        document.addEventListener("pointermove", move, true);
                        document.addEventListener("pointerup", up, true);
                        document.addEventListener("pointercancel", up, true);
                    }, { capture: true, passive: true });
                    document.addEventListener("scroll", (event) => {
                        const el = event.target;
                        if (!el.matches?.(".nearby-pager")) return;
                        const width = Math.max(el.clientWidth, 1);
                        const position = el.scrollLeft / width;
                        const current = Number(el.dataset.hkPageIndex || "0");
                        // Hysteresis: a deliberate 35% drag moves one page,
                        // while tiny scroll-snap adjustments do not oscillate.
                        let index = Math.round(position);
                        if (index === current) {
                            if (position > current + 0.35) index = current + 1;
                            if (position < current - 0.35) index = current - 1;
                        }
                        index = Math.min(Math.max(el.children.length - 1, 0), Math.max(0, index));
                        const key = el.dataset.rowKey || "";
                        if (el.dataset.hkPageIndex !== String(index)) {
                            el.dataset.hkPageIndex = String(index);
                            dioxus.send({ id: `${key}|${index}`, kind: "nearby-page" });
                        }
                    }, { capture: true, passive: true });
                }
                await new Promise(() => {});
            "#,
        );
        while let Ok(event) = evaluation.recv::<MapEvent>().await {
            if event.kind == "home-sheet" {
                let expanded = nearby_sheet_expanded();
                let next = event.expanded.unwrap_or(!expanded);
                if expanded && !next {
                    haptic(Haptic::Soft);
                }
                nearby_sheet_expanded.set(next);
            } else if event.kind == "nearby-page" {
                if let Some((key, index)) = event.id.rsplit_once('|') {
                    if let Ok(index) = index.parse::<usize>() {
                        nearby_page_index.write().insert(key.to_owned(), index);
                    }
                }
            }
        }
    });

    use_effect(move || {
        let animation = match search_animation() {
            store::SearchAnimation::A => "a",
            store::SearchAnimation::B => "b",
        };
        let performance = match performance_mode() {
            store::PerformanceMode::Auto => "auto",
            store::PerformanceMode::On => "on",
            store::PerformanceMode::Off => "off",
        };
        let thermal_enabled = if thermal_optimization() {
            "true"
        } else {
            "false"
        };
        document::eval(&format!(
            "document.documentElement.dataset.routeDesign = '{}';",
            if unified_route_design() {
                "unified"
            } else {
                "classic"
            }
        ));
        let script = r#"
                window.__hkPerfConfig = {
                    searchAnim: '__ANIMATION__',
                    performanceMode: '__PERFORMANCE__',
                    thermalOptimization: __THERMAL_ENABLED__
                };
                document.documentElement.dataset.searchAnim = window.__hkPerfConfig.searchAnim;
                localStorage.setItem('hk-search-anim', window.__hkPerfConfig.searchAnim);
                if (!window.__hkUpdatePerfMode) {
                    try {
                        if (!window.__hkLongTaskObserver && typeof PerformanceObserver === 'function') {
                            window.__hkLongTaskTimes = [];
                            window.__hkLongTaskObserver = new PerformanceObserver((list) => {
                                if (typeof performance !== 'undefined' && performance.now() < 6000) return;
                                const now = Date.now();
                                const times = window.__hkLongTaskTimes || [];
                                for (const entry of list.getEntries()) {
                                    if (entry.duration < 80) continue;
                                    const entryEnd = entry.startTime + entry.duration;
                                    // longtask and long-animation-frame can describe the same stall with
                                    // different start offsets. Merge overlapping ranges so one busy frame
                                    // counts once instead of immediately satisfying the two-stall threshold.
                                    const duplicate = times.some((item) => {
                                        const itemEnd = item.start + item.duration;
                                        return entry.startTime < itemEnd && entryEnd > item.start;
                                    });
                                    if (!duplicate) times.push({ at: now, start: entry.startTime, duration: entry.duration });
                                }
                                window.__hkLongTaskTimes = times.filter((item) => now - item.at < 5000);
                                if (window.__hkLongTaskTimes.length >= 2) {
                                    const severe = window.__hkLongTaskTimes.length >= 4 ||
                                        window.__hkLongTaskTimes.some((item) => item.duration >= 250);
                                    window.__hkFramePressureTier = severe ? 2 : 1;
                                    window.__hkFramePressureUntil = now + 15000;
                                    window.__hkUpdatePerfMode?.();
                                }
                            });
                            const frameEntryTypes = ['longtask', 'long-animation-frame']
                                .filter((type) => PerformanceObserver.supportedEntryTypes?.includes(type));
                            if (frameEntryTypes.length) {
                                window.__hkLongTaskObserver.observe({ entryTypes: frameEntryTypes, buffered: false });
                            }
                        }
                    } catch {}
                    window.__hkUpdatePerfMode = () => {
                        const config = window.__hkPerfConfig || {};
                        const nativeMemory = Number(window.HkAndroid?.deviceMemoryGb?.() || 0);
                        const memory = nativeMemory || navigator.deviceMemory || 8;
                        const cores = navigator.hardwareConcurrency || 8;
                        const saveData = navigator.connection?.saveData === true;
                        const thermal = Number(window.HkAndroid?.thermalStatus?.() || 0);
                        const rawHeadroom = Number(window.HkAndroid?.thermalHeadroom?.() ?? -1);
                        const headroomAvailable = Number.isFinite(rawHeadroom) && rawHeadroom >= 0;
                        let deviceThresholds = {};
                        try {
                            deviceThresholds = JSON.parse(window.HkAndroid?.thermalThresholds?.() || '{}') || {};
                        } catch {
                            deviceThresholds = {};
                        }
                        const thresholdAt = (status, fallback) => {
                            const value = Number(deviceThresholds?.[status]);
                            return Number.isFinite(value) && value > 0 ? value : fallback;
                        };
                        const lightHeadroom = thresholdAt(1, 0.45);
                        const moderateHeadroom = thresholdAt(2, 0.65);
                        const severeHeadroom = thresholdAt(3, 0.85);
                        const cpuHeadroom = Number(window.HkAndroid?.cpuHeadroom?.() ?? -1);
                        const gpuHeadroom = Number(window.HkAndroid?.gpuHeadroom?.() ?? -1);
                        const resourceHeadrooms = [cpuHeadroom, gpuHeadroom]
                            .filter((value) => Number.isFinite(value) && value >= 0);
                        const lowestResourceHeadroom = resourceHeadrooms.length
                            ? Math.min(...resourceHeadrooms)
                            : -1;
                        // Android's headroom is the thermal envelope in use: 1.0
                        // is severe throttling, so high values mean heat pressure.
                        // Android 16 supplies OEM-calibrated thresholds where
                        // available; the constants remain the cross-version fallback.
                        let thermalTier = 0;
                        if (config.thermalOptimization !== false) {
                            if (thermal >= 3 || (headroomAvailable && rawHeadroom >= severeHeadroom)) {
                                thermalTier = 3;
                            } else if (thermal >= 2 || (headroomAvailable && rawHeadroom >= moderateHeadroom)) {
                                thermalTier = 2;
                            } else if (thermal >= 1 || (headroomAvailable && rawHeadroom >= lightHeadroom)) {
                                thermalTier = 1;
                            }
                        }
                        let resourceTier = 0;
                        if (lowestResourceHeadroom >= 0) {
                            if (lowestResourceHeadroom < 5) {
                                resourceTier = 3;
                            } else if (lowestResourceHeadroom < 15) {
                                resourceTier = 2;
                            } else if (lowestResourceHeadroom < 30) {
                                resourceTier = 1;
                            }
                        }
                        const hardwareTier =
                            memory <= 3 || cores <= 2 ? 2 :
                            memory <= 6 || cores <= 4 || saveData ? 1 :
                            0;
                        const framePressureTier = Number(window.__hkFramePressureUntil || 0) > Date.now()
                            ? Number(window.__hkFramePressureTier || 0)
                            : 0;
                        // Frame pressure is a boost on top of the hardware/thermal
                        // baseline, not an absolute tier: repeated stalls on a
                        // device already in low tier must still reach critical.
                        // On a healthy baseline device (baseTier === 0), cap
                        // transient frame pressure at balanced (1) so normal
                        // web/WASM/map frames do not disable search morphs.
                        const baseTier = Math.max(hardwareTier, thermalTier, resourceTier);
                        const effectiveFramePressure = baseTier === 0
                            ? Math.min(1, framePressureTier)
                            : framePressureTier;
                        const measuredTier = Math.min(3, baseTier + effectiveFramePressure);
                        const controller = window.__hkPerfTierController || (
                            window.__hkPerfTierController = {
                                tier: measuredTier,
                                candidate: measuredTier,
                                since: Date.now()
                            }
                        );
                        // Degrade quickly when pressure appears, but only recover
                        // after the cheaper target has stayed stable. This avoids
                        // resolution/marker/detail oscillation near a threshold.
                        if (measuredTier > controller.tier) {
                            controller.tier = measuredTier;
                            controller.candidate = measuredTier;
                            controller.since = Date.now();
                        } else if (measuredTier < controller.tier) {
                            if (controller.candidate !== measuredTier) {
                                controller.candidate = measuredTier;
                                controller.since = Date.now();
                            } else if (Date.now() - controller.since >= 20000) {
                                controller.tier = measuredTier;
                            }
                        } else {
                            controller.candidate = measuredTier;
                            controller.since = Date.now();
                        }
                        const automaticTier = controller.tier;
                        const tier = config.performanceMode === 'on'
                            ? Math.max(1, automaticTier)
                            : config.performanceMode === 'off'
                                ? 0
                                : automaticTier;
                        const tiers = ['high', 'balanced', 'low', 'critical'];
                        document.documentElement.dataset.thermal = String(thermal);
                        document.documentElement.dataset.perfTier = String(tier);
                        document.documentElement.dataset.perf = tiers[tier];
                        const perfState = {
                            tier,
                            thermal,
                            headroom: headroomAvailable ? rawHeadroom : -1,
                            cpuHeadroom,
                            gpuHeadroom
                        };
                        window.__hkLastPerfState = perfState;
                        window.dispatchEvent(new CustomEvent('hk-perf-state', {
                            detail: perfState
                        }));
                    };
                    window.addEventListener('hk-thermal-status', window.__hkUpdatePerfMode);
                    // Headroom can drift without crossing a whole status level. The
                    // fallback poll is deliberately infrequent and skips hidden pages;
                    // immediate changes still arrive through hk-thermal-status.
                    setInterval(() => {
                        if (document.visibilityState !== 'hidden') window.__hkUpdatePerfMode();
                    }, 30000);
                }
                window.__hkUpdatePerfMode();
            "#
        .replace("__ANIMATION__", animation)
        .replace("__PERFORMANCE__", performance)
        .replace("__THERMAL_ENABLED__", thermal_enabled);
        document::eval(&script);
    });

    // Sheet gestures install document-level listeners; keep them outside the
    // settings-driven effect so changing a preference cannot duplicate them.
    use_effect(|| {
        document::eval(include_str!("../../assets/sheet-drag.js"));
    });

    use_future(move || async move {
        let mut evaluation = document::eval(
            r#"
                const sendVisibility = (foreground) => dioxus.send({
                    id: foreground ? "1" : "0",
                    kind: "app-visibility"
                });
                window.addEventListener("hk-app-visibility", (event) => {
                    sendVisibility(event.detail?.foreground !== false);
                });
                const sendPerfState = (detail) => dioxus.send({
                    id: `${detail?.tier}|${detail?.thermal}|${detail?.headroom}`,
                    kind: "perf-state"
                });
                window.addEventListener("hk-perf-state", (event) => {
                    sendPerfState(event.detail);
                });
                document.addEventListener("visibilitychange", () => {
                    sendVisibility(document.visibilityState !== "hidden");
                });
                if (window.__hkLastPerfState) sendPerfState(window.__hkLastPerfState);
                await new Promise(() => {});
            "#,
        );
        while let Ok(event) = evaluation.recv::<MapEvent>().await {
            if event.kind == "app-visibility" {
                *APP_FOREGROUND.write() = event.id != "0";
            } else if event.kind == "perf-state" {
                let mut parts = event.id.split('|');
                *PERFORMANCE_TIER_STATE.write() = parts.next().and_then(|value| value.parse().ok());
                *THERMAL_STATUS_STATE.write() = parts.next().and_then(|value| value.parse().ok());
                *THERMAL_HEADROOM_STATE.write() = parts
                    .next()
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|value| *value >= 0.0);
            }
        }
    });

    // Entering the picker seeds the reticle with the current centre rather
    // than waiting for the first moveend.
    use_effect(move || {
        if matches!(screen(), Screen::PickDestination) {
            map::report_center();
        }
    });

    let home_map_visible = use_memo(move || matches!(screen(), Screen::Home | Screen::Search(_)));
    use_effect(move || {
        if !home_map_visible() {
            // Route detail draws its own geometry — the home-only MTR/tram
            // overlays must not bleed into it. Amenity finders overlay Home
            // too: leftover tram stops stay tappable and a tap would open
            // the tram route page over the finder, discarding its state.
            map::set_mtr_overlay(
                serde_json::json!({ "type": "FeatureCollection", "features": [] }),
                serde_json::json!({ "type": "FeatureCollection", "features": [] }),
                false,
            );
            map::set_home_track(&[], TRAM_LINE_COLOUR);
            map::set_home_stops(&[]);
            return;
        }
        let modes = home_modes();
        let mut station_lines = std::collections::HashMap::<String, Vec<String>>::new();
        if modes == Some(HomeMode::Mtr) {
            for line in mtr_lines() {
                let Some(line_name) =
                    rail_data::mtr_line(&line.code).map(|line| line.name_en.to_owned())
                else {
                    continue;
                };
                for station in &line.stations {
                    let names = station_lines.entry(station.code.clone()).or_default();
                    if !names.contains(&line_name) {
                        names.push(line_name.clone());
                    }
                }
            }
        }
        let mut pins = Vec::new();
        if modes == Some(HomeMode::Mtr) {
            for line in mtr_lines() {
                let line_code = line.code;
                let line_colour = line.colour;
                for station in line.stations {
                    let (Some(lat), Some(lon)) = (station.lat, station.lon) else {
                        continue;
                    };
                    pins.push(MapPin {
                        id: format!("mtr|{line_code}|{}", station.code),
                        kind: "mtr".to_owned(),
                        colour: line_colour.clone(),
                        label: station.chinese,
                        lat,
                        lon,
                        lines: station_lines
                            .get(&station.code)
                            .cloned()
                            .unwrap_or_default(),
                    });
                }
            }
        }
        if modes == Some(HomeMode::Lrt) {
            pins.extend(lrt_stations().into_iter().filter_map(|station| {
                Some(MapPin {
                    id: format!("lrt|{}", station.id),
                    kind: "lrt".to_owned(),
                    colour: "#6cbb45".to_owned(),
                    label: station.chinese,
                    lat: station.lat?,
                    lon: station.lon?,
                    lines: Vec::new(),
                })
            }));
        }
        if let Some(pin) = amenities::amenity_map_pin() {
            pins.push(pin);
        }
        map::set_pins(&pins);
        {
            let mut line_count = std::collections::HashMap::<String, HashSet<String>>::new();
            for line in mtr_lines() {
                for station in &line.stations {
                    line_count
                        .entry(station.code.clone())
                        .or_default()
                        .insert(line.code.clone());
                }
            }
            let point = |lon: f64, lat: f64, colour: &str, lines: &[String]| {
                serde_json::json!({
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [lon, lat] },
                    "properties": { "color": colour, "lines": lines },
                })
            };
            let mut stations = Vec::new();
            let mut interchanges = Vec::new();
            let mut seen = HashSet::new();
            for line in mtr_lines() {
                for station in &line.stations {
                    let (Some(lat), Some(lon)) = (station.lat, station.lon) else {
                        continue;
                    };
                    let interchange = line_count.get(&station.code).map_or(0, |l| l.len()) > 1;
                    if !seen.insert((interchange, station.code.clone())) {
                        continue;
                    }
                    let codes = line_count
                        .get(&station.code)
                        .map(|codes| {
                            codes
                                .iter()
                                .filter_map(|code| {
                                    rail_data::mtr_line(code).map(|line| line.name_en.to_owned())
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_else(|| {
                            rail_data::mtr_line(&line.code)
                                .map(|line| line.name_en.to_owned())
                                .into_iter()
                                .collect()
                        });
                    if interchange {
                        interchanges.push(point(lon, lat, &line.colour, &codes));
                    } else {
                        stations.push(point(lon, lat, &line.colour, &codes));
                    }
                }
            }
            // Wheels draws the rail overlay on the home map in every mode —
            // bus mode still shows MTR tracks, station rings and exit icons.
            map::set_mtr_overlay(
                serde_json::json!({ "type": "FeatureCollection", "features": stations }),
                serde_json::json!({ "type": "FeatureCollection", "features": interchanges }),
                true,
            );
        }
        // Wheels' home map only ever draws the MTR overlay — the tram
        // track appears only when the 電車 chip is explicitly selected.
        if matches!(modes, Some(HomeMode::Tram)) {
            spawn(async move {
                map::set_home_track(tram::track(), TRAM_LINE_COLOUR);
                if let Ok(stops) = tram::stops().await {
                    map::set_home_stops(
                        &stops
                            .iter()
                            .map(|stop| super::map::MapStop {
                                id: stop.code.clone(),
                                name: i18n::display_name(language(), &stop.name_tc, &stop.name_en)
                                    .into_owned(),
                                lat: stop.lat,
                                lon: stop.lon,
                                distance_along: None,
                            })
                            .collect::<Vec<_>>(),
                    );
                }
            });
        } else {
            map::set_home_track(&[], TRAM_LINE_COLOUR);
            map::set_home_stops(&[]);
        }
    });

    use_effect(move || {
        if main_css_ready() && onboarded().is_some() {
            dismiss_splash(show_splash, splash_fading);
        }
    });

    let mut last_selected_pin = use_signal(|| None::<String>);
    let on_map_event = move |event: MapEvent| match event.kind.as_str() {
        "debug" => eprintln!("[hkmap] {}", event.id),
        "live-source" => {
            *LIVE_SOURCE.write() = if event.id == "eta" {
                LiveSource::Eta
            } else {
                LiveSource::Wheels
            };
        }
        "live-debug" => eprintln!("[live-debug] {}", event.id),
        "near-user" => haptic(Haptic::Soft),
        // The user panned the navigation map: stop chasing the arrow until
        // they tap 回到路線.
        "navigation-pan" => walk_nav_following.set(false),
        // Centre reports only matter on the picker — elsewhere the map is
        // fitted, not reticle-read.
        "map-center" => {
            if matches!(*screen.peek(), Screen::PickDestination) {
                if let (Some(lat), Some(lon)) = (event.lat, event.lon) {
                    map_center.set(Some((lat, lon)));
                }
            }
        }
        "map-center-moving" => {
            if matches!(*screen.peek(), Screen::PickDestination) {
                map_center.set(None);
            }
        }
        "mtr" => {
            let next_pin = event.id.clone();
            let previous = last_selected_pin();
            if previous.as_deref() == Some(next_pin.as_str()) || previous.is_none() {
                haptic(Haptic::Rigid);
            } else {
                haptic(Haptic::Selection);
            }
            last_selected_pin.set(Some(next_pin));
            let mut parts = event.id.split('|');
            let _ = parts.next();
            if let (Some(line), Some(station)) = (parts.next(), parts.next()) {
                // A station pin on this line's own route screen is a
                // selection — same as its timeline row — not a new
                // navigation level. It must not reset the stop history
                // or re-run the whole route load.
                let same_line = matches!(
                    &*screen.peek(),
                    Screen::Route(RouteSelection::Rail {
                        code,
                        light_rail,
                        ..
                    }) if !light_rail && code.as_str() == line
                );
                if same_line {
                    if selected_stop.peek().as_deref() != Some(station) {
                        select_route_stop(selected_stop, stop_history, station.to_owned());
                    }
                    return;
                }
                selected_stop.set(None);
                stop_history.set(Vec::new());
                initial_stop.set((!station.is_empty()).then(|| station.to_owned()));
                // Direction 2 is the UP direction; at its terminus the only
                // departing trains run DOWN, so default the other way.
                let direction = if rail_data::mtr_line(line)
                    .and_then(|line| line.stations.first())
                    .is_some_and(|first| *first == station)
                {
                    1
                } else {
                    2
                };
                push_navigation(
                    screen,
                    navigation_stack,
                    Screen::Route(RouteSelection::Rail {
                        code: line.to_owned(),
                        light_rail: false,
                        direction,
                    }),
                );
            }
        }
        "lrt" => {
            let next_pin = event.id.clone();
            let previous = last_selected_pin();
            if previous.as_deref() == Some(next_pin.as_str()) || previous.is_none() {
                haptic(Haptic::Rigid);
            } else {
                haptic(Haptic::Selection);
            }
            last_selected_pin.set(Some(next_pin));
            if let Some(station) = event.id.strip_prefix("lrt|") {
                // On the LRT route screen a station pin is a selection,
                // not a new navigation level.
                if matches!(
                    &*screen.peek(),
                    Screen::Route(RouteSelection::Rail {
                        light_rail: true,
                        ..
                    })
                ) {
                    if selected_stop.peek().as_deref() != Some(station) {
                        select_route_stop(selected_stop, stop_history, station.to_owned());
                    }
                    return;
                }
                // Same as MTR pins: open the rail route page at this
                // station. Several routes can serve one stop, so fetch the
                // timetable and open the route+direction with the soonest
                // departure; fall back to the first serving route.
                let station_id = station.to_owned();
                spawn(async move {
                    let stop_id = station_id.parse::<u32>().unwrap_or_default();
                    let Some((code, direction)) =
                        light_rail_open_target(&station_id, stop_id).await
                    else {
                        return;
                    };
                    selected_stop.set(None);
                    stop_history.set(Vec::new());
                    initial_stop.set(Some(station_id));
                    push_navigation(
                        screen,
                        navigation_stack,
                        Screen::Route(RouteSelection::Rail {
                            code,
                            light_rail: true,
                            direction,
                        }),
                    );
                });
            }
        }
        "stop" => {
            if !matches!(screen(), Screen::Route(_)) {
                haptic(Haptic::Rigid);
                let code = event.id.clone();
                spawn(async move {
                    let direction = tram::open_direction(&code).await;
                    selected_stop.set(None);
                    stop_history.set(Vec::new());
                    initial_stop.set(Some(code));
                    push_navigation(
                        screen,
                        navigation_stack,
                        Screen::Route(RouteSelection::Tram { direction }),
                    );
                });
                return;
            }
            if selected_stop().as_deref() == Some(event.id.as_str()) {
                return;
            }
            if selected_stop().is_some() {
                haptic(Haptic::Selection);
            } else {
                haptic(Haptic::Rigid);
            }
            select_route_stop(selected_stop, stop_history, event.id);
        }
        _ => {}
    };

    let current_screen = screen();
    let search_mode = match current_screen {
        Screen::Search(mode) => Some(mode),
        _ => None,
    };
    let under_search = if search_mode.is_some() {
        navigation_stack
            .read()
            .iter()
            .rev()
            .nth(1)
            .cloned()
            .filter(|prev| matches!(prev, Screen::Home | Screen::Favourites | Screen::Settings))
    } else {
        None
    };
    let displayed = under_search.unwrap_or_else(|| current_screen.clone());
    let favourites_open = matches!(displayed, Screen::Favourites);
    let settings_open = matches!(displayed, Screen::Settings);
    // Station sheets float over Home the way Favourites does — the home
    // content stays mounted underneath instead of popping out and back.
    let is_home = matches!(
        displayed,
        Screen::Home | Screen::Favourites | Screen::Settings | Screen::MtrStation { .. }
    );
    // A push leaving a Home-family screen keeps the overlay mounted under
    // the morphing page so the clip visibly grows out of the tapped element
    // instead of the home chrome vanishing in the same frame.
    let home_under = *MORPH_HOME_UNDER.read() && !is_home;
    let overlay_screen = if home_under {
        Screen::Home
    } else {
        displayed.clone()
    };
    // Search stays mounted while a page it opened sits on top, so coming
    // back lands on the same list instead of a remount flash — the
    // Home-under-Search contract, one level deeper.
    let under_search_page = if search_mode.is_none() {
        let stack = navigation_stack.read();
        stack.iter().rev().skip(1).find_map(|prev| match prev {
            Screen::Search(mode) => Some(*mode),
            _ => None,
        })
    } else {
        None
    };
    let effective_search_mode = search_mode.or(under_search_page);
    let prewarm_search = warm_search() == Some(true)
        && search_mode.is_none()
        && matches!(current_screen, Screen::Home);
    let search_key = match effective_search_mode {
        Some(SearchMode::Bus) => "search-bus",
        Some(SearchMode::Minibus) => "search-gmb",
        _ => "search-all",
    };

    // Record the search pill's viewport rect into CSS vars while Home is
    // visible so both halves of the morph use the pill's real shape: open
    // grows the page out of it, close shrinks the page back into it.
    // Measuring at tap time races the pill's unmount (evals run after DOM
    // edits), so the vars must already be in place before the tap. The rect
    // and radius (half the pill height — fully rounded ends) are re-measured
    // on resize so rotation keeps the landing shape exact.
    use_effect(move || {
        if matches!(
            screen(),
            Screen::Home | Screen::Favourites | Screen::Settings
        ) {
            document::eval(
                r#"const measurePill = () => {
    const p = document.querySelector('.search-pill');
    if (!p) return;
    // Layout metrics ignore the launch spring's transform on the pill, which
    // would otherwise be captured mid-animation as a shrunken rect.
    const bar = p.offsetParent || p.parentElement;
    const br = bar.getBoundingClientRect();
    const left = br.left + p.offsetLeft;
    const top = br.top + p.offsetTop;
    const w = p.offsetWidth;
    const h = p.offsetHeight;
    const shell = document.querySelector('.app-shell') || document.body;
    const searchEl = document.querySelector('.search-screen');
    const searchRect = searchEl && searchEl.getBoundingClientRect().width > 0
        ? searchEl.getBoundingClientRect()
        : null;
    const shellRect = shell.getBoundingClientRect();
    const sr = searchRect || {
        top: shellRect.top,
        bottom: shellRect.bottom,
        left: br.left,
        right: br.right,
    };
    const s = document.documentElement.style;
    s.setProperty('--search-from-top', (top - sr.top) + 'px');
    s.setProperty('--search-from-right', (sr.right - left - w) + 'px');
    s.setProperty('--search-from-bottom', (sr.bottom - top - h) + 'px');
    s.setProperty('--search-from-left', (left - sr.left) + 'px');
    s.setProperty('--search-from-radius', (h / 2) + 'px');
    const sys = window.HkAndroid?.cornerRadiusPx?.() || 0;
    if (sys > 0) s.setProperty('--search-to-radius', sys + 'px');
};
measurePill();
if (window.__hkMeasurePill !== measurePill) {
    window.removeEventListener('resize', window.__hkMeasurePill);
    window.__hkMeasurePill = measurePill;
    window.addEventListener('resize', measurePill);
}"#,
            );
        }
    });
    // Kept for the overlay ifs after the match — several arms move the
    // screen payload, so they must not leave `displayed` behind.
    let displayed_station = displayed.clone();
    // The journey chain keeps its parents mounted (hidden) under the page
    // it pushed, so going back reveals the same options/detail instead of
    // a remount — the search keep-alive contract, one level deeper.
    let (under_journey, under_detail) = if matches!(
        displayed,
        Screen::JourneyDetail { .. } | Screen::WalkNavigation(_)
    ) {
        let stack = navigation_stack.read();
        (
            stack
                .iter()
                .rev()
                .skip(1)
                .find(|entry| matches!(entry, Screen::Journey { .. }))
                .cloned(),
            stack
                .iter()
                .rev()
                .skip(1)
                .find(|entry| matches!(entry, Screen::JourneyDetail { .. }))
                .cloned(),
        )
    } else {
        (None, None)
    };
    let journey_render = match displayed_station.clone() {
        Screen::Journey {
            origin,
            destination,
            dest_label,
        } => Some((origin, destination, dest_label, false)),
        _ => match under_journey {
            Some(Screen::Journey {
                origin,
                destination,
                dest_label,
            }) => Some((origin, destination, dest_label, true)),
            _ => None,
        },
    };
    let detail_render = match displayed_station.clone() {
        Screen::JourneyDetail { option, dest_label } => Some((option, dest_label, false)),
        _ => match under_detail {
            Some(Screen::JourneyDetail { option, dest_label }) => Some((option, dest_label, true)),
            _ => None,
        },
    };
    // Rows shared by the home sheet and Search's default backdrop —
    // Search fills its empty-query results with the same nearby list so
    // the risen card visibly becomes the page.
    let nearby_departures = use_memo(move || {
        let enabled_modes = home_modes();
        let mut departures =
            api::nearby::into_rows(nearby_for_modes(&nearby_rows.read(), enabled_modes));
        keep_eta_rows(&mut departures);
        let boosted = nearby_boost();
        if !boosted.is_empty() {
            departures.sort_by_key(|row| std::cmp::Reverse(row_boosted(row, &boosted)));
        }
        departures
    });
    // Same navigation target for a nearby row tapped on Home or Search.
    let open_nearby: EventHandler<(Screen, Option<String>)> =
        EventHandler::new(move |(target, initial)| {
            selected_stop.set(None);
            stop_history.set(Vec::new());
            initial_stop.set(initial);
            push_navigation(screen, navigation_stack, target);
        });
    // Kind of the spot page currently pushed over an amenity finder (if
    // any) — the finders render outside the match below so the same
    // instance survives opening a spot: it stays mounted (hidden)
    // underneath and its query/results/scroll are intact when Back
    // reveals it, like Search's keep-alive.
    let spot_kind = match &displayed {
        Screen::AmenitySpot(spot) => match &**spot {
            amenities::AmenitySpot::Toilet(_) => Some(AmenityKind::Toilet),
            amenities::AmenitySpot::Water(_) => Some(AmenityKind::Water),
        },
        Screen::WalkNavigation(_) => {
            navigation_stack
                .read()
                .iter()
                .rev()
                .skip(1)
                .find_map(|s| match s {
                    Screen::AmenitySpot(spot) => match &**spot {
                        amenities::AmenitySpot::Toilet(_) => Some(AmenityKind::Toilet),
                        amenities::AmenitySpot::Water(_) => Some(AmenityKind::Water),
                    },
                    _ => None,
                })
        }
        _ => None,
    };
    let amenity_spot_render = match &displayed {
        Screen::AmenitySpot(spot) => Some(((**spot).clone(), false)),
        Screen::WalkNavigation(_) => {
            navigation_stack
                .read()
                .iter()
                .rev()
                .skip(1)
                .find_map(|s| match s {
                    Screen::AmenitySpot(spot) => Some(((**spot).clone(), true)),
                    _ => None,
                })
        }
        _ => None,
    };
    rsx! {
        document::Link {
            rel: "icon",
            href: "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>",
        }
        AppStyle {}
        main {
            class: if is_home { "app-shell home-page" } else { "app-shell" },
            style: "position: relative; width: 100%; height: 100dvh; overflow: hidden; background: transparent;",
            MapView { on_event: on_map_event, lang: language() }
            match overlay_screen {
                Screen::Home
                | Screen::Favourites
                | Screen::Settings
                | Screen::MtrStation { .. } => {
                    let enabled_modes = home_modes();
                    let departures = nearby_departures.read().clone();
                    let bus_routes_for_nearby = bus_routes();
                    rsx! {
                        div {
                            class: if home_under && NAV_EXITING() && !matches!(displayed, Screen::Route(_)) { "home-overlay morph-under home-returning" } else if home_under { "home-overlay morph-under" } else if nearby_sheet_expanded() { "home-overlay sheet-expanded" } else { "home-overlay" },
                            "inert": (home_under
                                || favourites_open
                                || settings_open
                                || search_mode.is_some()
                                || matches!(displayed, Screen::MtrStation { .. }))
                            .then_some(""),
                            div { class: "home-map-watermark",
                                span { class: "osm-attrib", "© OpenStreetMap" }
                                div { class: "home-wm-brand",
                                    span { class: "home-mark",
                                        img {
                                            class: "home-mark-image",
                                            src: asset!("/assets/logo-going-pin.svg").to_string(),
                                            alt: "",
                                            aria_hidden: "true",
                                        }
                                    }
                                    strong { "{text(language(), Text::BrandShort)}" }
                                }
                            }
                            button {
                                class: "home-locate",
                                aria_label: "{text(language(), Text::Locate)}",
                                onclick: move |_| {
                                    haptic(Haptic::Medium);
                                    *LOCATE_RECENTER_UNTIL.write() =
                                        Some(Instant::now() + Duration::from_secs(10));
                                    request_device_location();
                                    map::recenter();
                                },
                                LocateIcon {}
                            }
                            div { class: "mode-chips",
                                button {
                                    class: if enabled_modes == Some(HomeMode::Bus) { "mode-chip selected bus-filter" } else { "mode-chip bus-filter" },
                                    aria_pressed: enabled_modes == Some(HomeMode::Bus),
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Bus);
                                    },
                                    span { class: "mode-icon bus-mode", BusIcon {} }
                                    span { "{text(language(), Text::Bus)}" }
                                }
                                button {
                                    class: if enabled_modes == Some(HomeMode::Mtr) { "mode-chip selected mtr-filter" } else { "mode-chip mtr-filter" },
                                    aria_pressed: enabled_modes == Some(HomeMode::Mtr),
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Mtr);
                                    },
                                    span { class: "mode-icon mtr-mode", MtrIcon {} }
                                    span { "{text(language(), Text::Metro)}" }
                                }
                                button {
                                    class: if enabled_modes == Some(HomeMode::Minibus) { "mode-chip selected minibus-filter" } else { "mode-chip minibus-filter" },
                                    aria_pressed: enabled_modes == Some(HomeMode::Minibus),
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Minibus);
                                    },
                                    span { class: "mode-icon minibus-mode", MinibusIcon {} }
                                    span { "{text(language(), Text::GreenVan)}" }
                                }
                                button {
                                    class: if enabled_modes == Some(HomeMode::Lrt) { "mode-chip selected lrt-filter" } else { "mode-chip lrt-filter" },
                                    aria_pressed: enabled_modes == Some(HomeMode::Lrt),
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Lrt);
                                    },
                                    span { class: "mode-icon lrt-mode", LrtIcon {} }
                                    span { "{text(language(), Text::LightRail)}" }
                                }
                                button {
                                    class: if enabled_modes == Some(HomeMode::Tram) { "mode-chip selected tram-filter" } else { "mode-chip tram-filter" },
                                    aria_pressed: enabled_modes == Some(HomeMode::Tram),
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Tram);
                                    },
                                    span { class: "mode-icon tram-mode", TramIcon {} }
                                    span { "{text(language(), Text::Tram)}" }
                                }
                                button {
                                    class: if enabled_modes == Some(HomeMode::Ferry) { "mode-chip selected ferry-filter" } else { "mode-chip ferry-filter" },
                                    aria_pressed: enabled_modes == Some(HomeMode::Ferry),
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Ferry);
                                    },
                                    span { class: "mode-icon ferry-mode", FerryIcon {} }
                                    span { "{text(language(), Text::Ferry)}" }
                                }
                                button {
                                    class: "mode-chip",
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        push_navigation(screen, navigation_stack, Screen::Toilets);
                                    },
                                    span { class: "mode-icon toilet-mode",
                                        AssetMaskIcon { src: asset!("/assets/icons/toilet.svg").to_string() }
                                    }
                                    span { "{text(language(), Text::Toilets)}" }
                                }
                                button {
                                    class: "mode-chip",
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        push_navigation(screen, navigation_stack, Screen::Water);
                                    },
                                    span { class: "mode-icon water-mode",
                                        AssetMaskIcon { src: asset!("/assets/icons/droplet.svg").to_string() }
                                    }
                                    span { "{text(language(), Text::WaterPoints)}" }
                                }
                            }
                            section {
                                class: if nearby_sheet_expanded() { "nearby-sheet expanded" } else { "nearby-sheet" },
                                div {
                                    class: "nearby-sheet-handle",
                                    span {}
                                }
                                div { class: "nearby-list",
                                    if departures.is_empty() && nearby_published() {
                                        div { class: "nearby-message",
                                            span { "{text(language(), Text::NoNearbyDepartures)}" }
                                            button {
                                                onclick: move |_| nearby_retry.set(nearby_retry() + 1),
                                                "{text(language(), Text::Retry)}"
                                            }
                                        }
                                    }
                                    NearbyRows {
                                        rows: departures.clone(),
                                        morph_ns: "nearby",
                                        lang: language(),
                                        bus_routes: bus_routes_for_nearby.clone(),
                                        page_index: nearby_page_index,
                                        boost: nearby_boost,
                                        on_navigate: open_nearby,
                                    }
                                }
                                if nearby_sheet_expanded() {
                                    button {
                                        class: "nearby-scroll-top",
                                        aria_label: "{text(language(), Text::BackToTop)}",
                                        onclick: move |_| {
                                            haptic(Haptic::Medium);
                                            let _ = document::eval("(() => { const sheet = document.querySelector('.nearby-sheet'); const overlay = document.querySelector('.home-overlay'); if (!sheet) return; if (overlay && overlay.scrollHeight > overlay.clientHeight + 1) overlay.scrollTo({ top: Math.max(sheet.offsetTop - window.innerHeight * 0.17, 0), behavior: 'smooth' }); else sheet.scrollTo({ top: 0, behavior: 'smooth' }); })()");
                                        },
                                        AssetMaskIcon {
                                            src: asset!("/assets/icons/chevron-up.svg").to_string()
                                        }
                                    }
                                }
                            }
                            div { class: "home-bottom-glass", aria_hidden: "true" }
                            div { class: "home-actions",
                                button {
                                    class: "round-action",
                                    aria_label: "{text(language(), Text::FavouriteAction)}",
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        push_navigation(screen, navigation_stack, Screen::Favourites);
                                    },
                                    BookmarkIcon {}
                                }
                                button {
                                    class: "search-pill",
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        warm_search.set(Some(false));
                                        *SEARCH_JUST_OPENED.write() = true;
                                        *SEARCH_CLOSING.write() = false;
                                        push_navigation(screen, navigation_stack, Screen::Search(SearchMode::All));
                                    },
                                    SearchIcon {}
                                    span { class: "search-prompt",
                                        "{text(language(), Text::SearchPromptPrefix)}"
                                        SearchWord { live: search_mode.is_none() && !SEARCH_CLOSING(), lang: language() }
                                    }
                                }
                                div { class: "quick-anchor",
                                    if quick_places_open() {
                                        div { class: "quick-places",
                                            for (index, label) in [text(language(), Text::Home), text(language(), Text::Work)].into_iter().enumerate() {
                                                {
                                                    let places = quick_places();
                                                    let saved = if index == 0 { places.0 } else { places.1 };
                                                    let has_saved = saved.is_some();
                                                    let jump = saved.map(|p| (p.lat, p.lon));
                                                    rsx! {
                                                        div { class: "quick-place-row",
                                                            button {
                                                                class: "quick-place",
                                                                onclick: move |_| {
                                                                    haptic(Haptic::Medium);
                                                                    if let Some((lat, lon)) = jump {
                                                                        device_location.set((lat, lon));
                                                                        map::set_fallback_location(lat, lon, true);
                                                                        quick_places_open.set(false);
                                                                    } else {
                                                                        let (lat, lon) = device_location();
                                                                        save_quick_place(quick_places, index, Some(store::QuickPlace {
                                                                            lat, lon, name: (*label).to_owned(),
                                                                        }));
                                                                    }
                                                                },
                                                                span { class: "quick-place-label", "{label}" }
                                                                span { class: "quick-place-hint",
                                                                    if has_saved { "{text(language(), Text::QuickPlaceGo)}" } else { "{text(language(), Text::SetToCurrentLocation)}" }
                                                                }
                                                            }
                                                            if has_saved {
                                                                button {
                                                                    class: "quick-place-clear",
                                                                    aria_label: "{i18n::clear_place(language(), label)}",
                                                                    onclick: move |_| {
                                                                        haptic(Haptic::Soft);
                                                                        save_quick_place(quick_places, index, None);
                                                                    },
                                                                    "×"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    button {
                                        class: "round-action home-add",
                                        aria_label: "{text(language(), Text::SettingsTitle)}",
                                        onclick: move |_| {
                                            haptic(Haptic::Light);
                                            push_navigation(screen, navigation_stack, Screen::Settings);
                                        },
                                        AssetMaskIcon { src: asset!("/assets/icons/settings.svg").to_string() }
                                    }
                                }
                            }
                        }
                        if favourites_open {
                            FavouritesSheet {
                                favourites,
                                revision: favourite_revision(),
                                lang: language(),
                                on_close: move |_| {
                                    close_navigation_back(
                                        screen,
                                        navigation_stack,
                                        stop_history,
                                        selected_stop,
                                    );
                                },
                                on_remove: move |item| remove_favourite(favourites, &item),
                                on_open: move |item| {
                                    let routes = bus_routes();
                                    open_favourite(
                                        screen,
                                        navigation_stack,
                                        selected_stop,
                                        stop_history,
                                        initial_stop,
                                        &routes,
                                        item,
                                    );
                                },
                            }
                        }
                        if settings_open {
                            SettingsSheet {
                                language,
                                search_animation,
                                performance_mode,
                                thermal_optimization,
                                cloud_routing,
                                unified_route_design,
                                on_close: move |_| {
                                    close_navigation_back(
                                        screen,
                                        navigation_stack,
                                        stop_history,
                                        selected_stop,
                                    );
                                },
                            }
                        }
                    }
                },
                _ => rsx! {},
            }
            if matches!(displayed, Screen::Toilets) || spot_kind == Some(AmenityKind::Toilet) {
                AmenityScreen {
                    kind: AmenityKind::Toilet,
                    lang: language(),
                    location: device_location_available().then_some(device_location()),
                    on_close: move |_| {
                        close_navigation_back(
                            screen,
                            navigation_stack,
                            stop_history,
                            selected_stop,
                        );
                    },
                    on_open: move |spot| {
                        amenity_walk_busy.set(false);
                        amenity_walk_error.set(false);
                        push_navigation(screen, navigation_stack, Screen::AmenitySpot(Box::new(spot)));
                    },
                    under: spot_kind == Some(AmenityKind::Toilet),
                }
            }
            if matches!(displayed, Screen::Water) || spot_kind == Some(AmenityKind::Water) {
                AmenityScreen {
                    kind: AmenityKind::Water,
                    lang: language(),
                    location: device_location_available().then_some(device_location()),
                    on_close: move |_| {
                        close_navigation_back(
                            screen,
                            navigation_stack,
                            stop_history,
                            selected_stop,
                        );
                    },
                    on_open: move |spot| {
                        amenity_walk_busy.set(false);
                        amenity_walk_error.set(false);
                        push_navigation(screen, navigation_stack, Screen::AmenitySpot(Box::new(spot)));
                    },
                    under: spot_kind == Some(AmenityKind::Water),
                }
            }
            if let Some((spot, under)) = amenity_spot_render.clone() {
                AmenitySpotScreen {
                    spot,
                    lang: language(),
                    location: device_location_available().then_some(device_location()),
                    can_walk: cloud_routing() && device_location_available(),
                    walk_busy: amenity_walk_busy(),
                    walk_error: amenity_walk_error(),
                    under,
                    on_close: move |_| {
                        amenity_walk_busy.set(false);
                        amenity_walk_error.set(false);
                        close_navigation_back(
                            screen,
                            navigation_stack,
                            stop_history,
                            selected_stop,
                        );
                    },
                    on_walk: move |(dest_label, lat, lon): (String, f64, f64)| {
                        if amenity_walk_busy()
                            || !cloud_routing()
                            || !device_location_available()
                            || !lat.is_finite()
                            || !lon.is_finite()
                            || lat == 0.0
                            || lon == 0.0
                        {
                            return;
                        }
                        let origin = device_location();
                        if !origin.0.is_finite() || !origin.1.is_finite() {
                            return;
                        }
                        let expected_spot = screen.peek().clone();
                        amenity_walk_busy.set(true);
                        amenity_walk_error.set(false);
                        spawn(async move {
                            let from = api::journey::Coordinates {
                                lat: origin.0,
                                lon: origin.1,
                            };
                            let destination = api::journey::Coordinates { lat, lon };
                            let walk = api::journey::reroute_walk(from, destination).await;
                            amenity_walk_busy.set(false);
                            if screen.peek().clone() != expected_spot {
                                return;
                            }
                            let Some(walk) = walk else {
                                amenity_walk_error.set(true);
                                return;
                            };
                            let request = WalkNavRequest {
                                dest_label,
                                destination,
                                path: walk.path,
                                steps: walk.steps,
                                total_metres: walk.total_metres,
                                total_minutes: walk.total_minutes,
                            };
                            walk_nav_following.set(true);
                            push_navigation(
                                screen,
                                navigation_stack,
                                Screen::WalkNavigation(request),
                            );
                        });
                    },
                }
            }
            match displayed {
                Screen::Home
                | Screen::Favourites
                | Screen::Settings
                | Screen::MtrStation { .. } => rsx! {},
                Screen::Toilets | Screen::Water | Screen::AmenitySpot(_) => rsx! {},
                Screen::Search(_) => rsx! {},
                Screen::Route(route) if matches!(route, RouteSelection::Ferry { .. }) => rsx! {
                    if let RouteSelection::Ferry { pier_id, route_id, destination } = &route {
                        FerryDetail {
                            pier_id: pier_id.clone(),
                            route_id: route_id.clone(),
                            destination: destination.clone(),
                            lang: language(),
                            on_close: move |_| {
                                stop_history.set(Vec::new());
                                close_navigation_back(
                                    screen,
                                    navigation_stack,
                                    stop_history,
                                    selected_stop,
                                );
                            },
                        }
                    }
                },
                Screen::Route(route) => rsx! {
                    RouteDetail {
                        route,
                        returns_to_search: navigation_stack.read().iter().rev().nth(1).is_some_and(|page| matches!(page, Screen::Search(_))),
                        route_index: search_routes(),
                        bus_routes: bus_routes(),
                        lang: language(),
                        favourites,
                        selected_stop,
                        stop_history,
                        initial_stop: initial_stop(),
                        location: device_location_available().then_some(device_location()),
                        on_close: move |_| {
                            // Close means leave the route, not step back through
                            // the stops the rider inspected inside it.
                            stop_history.set(Vec::new());
                            close_navigation_back(
                                screen,
                                navigation_stack,
                                stop_history,
                                selected_stop,
                            );
                        },
                        on_swap: move |route| {
                            // Keep the station the user was looking at as the
                            // new page's initial stop — the route loader keeps
                            // it when it exists in the swapped direction's
                            // stop list and falls back to the first stop.
                            let current_stop = selected_stop.peek().clone();
                            selected_stop.set(None);
                            stop_history.set(Vec::new());
                            if matches!(route, RouteSelection::Tram { .. }) {
                                // Tram platform codes differ across the
                                // track (34W ↔ 65E): keep the same-named
                                // platform in the new bound.
                                if let Some(code) = current_stop {
                                    spawn(async move {
                                        let paired = tram::paired_stop(&code)
                                            .await
                                            .unwrap_or(code);
                                        initial_stop.set(Some(paired));
                                        replace_navigation(
                                            screen,
                                            navigation_stack,
                                            Screen::Route(route),
                                        );
                                    });
                                    return;
                                }
                            }
                            initial_stop.set(current_stop);
                            replace_navigation(screen, navigation_stack, Screen::Route(route));
                        },
                    }
                },

                Screen::PickDestination => rsx! {
                    PickDestinationScreen {
                        label: pick_area(),
                        center: map_center(),
                        lang: language(),
                        on_close: move |_| {
                            close_navigation_back(
                                screen,
                                navigation_stack,
                                stop_history,
                                selected_stop,
                            );
                        },
                        on_plan: move |(lat, lon, dest_label)| {
                            let (origin_lat, origin_lon) = device_location();
                            replace_navigation(
                                screen,
                                navigation_stack,
                                Screen::Journey {
                                    origin: api::journey::Coordinates {
                                        lat: origin_lat,
                                        lon: origin_lon,
                                    },
                                    destination: api::journey::Coordinates { lat, lon },
                                    dest_label,
                                },
                            );
                        },
                    }
                },

                // Journey screens render in the stable `if`s below the
                // match so the parent stays mounted (hidden) under the
                // page it pushed instead of unmounting on each drill-in.
                Screen::Journey { .. } | Screen::JourneyDetail { .. } => rsx! {},
                Screen::WalkNavigation(request) => rsx! {
                    WalkNavigationScreen {
                        initial: request.clone(),
                        telemetry: nav_telemetry,
                        following: walk_nav_following,
                        lang: language(),
                        on_close: move |_| {
                            stop_location_watch();
                            map::stop_navigation();
                            close_navigation_back(
                                screen,
                                navigation_stack,
                                stop_history,
                                selected_stop,
                            );
                        },
                    }
                },
            }
            // Journey chain: one instance per level, active or hidden under
            // the page it pushed — going back flips `under` off and the same
            // options list/detail is already there.
            if let Some((origin, destination, dest_label, under)) = journey_render.clone() {
                JourneyScreen {
                    origin,
                    destination,
                    dest_label,
                    lang: language(),
                    cloud_routing,
                    under,
                    on_close: move |_| {
                        map::clear();
                        close_navigation_back(
                            screen,
                            navigation_stack,
                            stop_history,
                            selected_stop,
                        );
                    },
                    on_detail: move |(option, dest_label)| {
                        push_navigation(
                            screen,
                            navigation_stack,
                            Screen::JourneyDetail {
                                option,
                                dest_label: Some(dest_label),
                            },
                        );
                    },
                }
            }
            if let Some((option, dest_label, under)) = detail_render.clone() {
                JourneyDetailScreen {
                    key: "journey-detail-{option.itinerary.estimated_minutes.to_bits()}-{option.adjusted_minutes.to_bits()}-{option.itinerary.legs.len()}",
                    option,
                    dest_label,
                    lang: language(),
                    under,
                    on_close: move |_| {
                        close_navigation_back(
                            screen,
                            navigation_stack,
                            stop_history,
                            selected_stop,
                        );
                    },
                    on_start_walk: move |request| {
                        walk_nav_following.set(true);
                        push_navigation(
                            screen,
                            navigation_stack,
                            Screen::WalkNavigation(request),
                        );
                    },
                }
            }
            // Station sheets float over the still-mounted home content — the
            // same under-page contract Favourites has, so opening and closing
            // them never pops the page below.
            if let Screen::MtrStation { line, station } = displayed_station.clone() {
                MtrStationSheet {
                    key: "mtr-{line}-{station}",
                    line,
                    station,
                    lang: language(),
                    lines: mtr_lines(),
                    favourites,
                    on_close: move |_| {
                        close_navigation_back(
                            screen,
                            navigation_stack,
                            stop_history,
                            selected_stop,
                        );
                    },
                }
            }
            // One SearchScreen instance for both states: while open it fills
            // the screen, and after popping to Home it stays
            // mounted (closing) so the real page shrinks back into the pill
            // over the remounted Home — no second copy is drawn.
            if prewarm_search || search_mode.is_some() || SEARCH_CLOSING() || under_search_page.is_some() {
                SearchScreen {
                    key: "{search_key}",
                    mode: effective_search_mode.unwrap_or(SearchMode::All),
                    lang: language(),
                    search_index: search_routes,
                    gmb_detail_cache,
                    gmb_loading,
                    fresh: SEARCH_JUST_OPENED() && search_mode.is_some(),
                    closing: SEARCH_CLOSING(),
                    prewarm: prewarm_search,
                    under: under_search_page.is_some() && !SEARCH_CLOSING(),
                    on_close: move |_| {
                        close_navigation_back(
                            screen,
                            navigation_stack,
                            stop_history,
                            selected_stop,
                        );
                    },
                    on_open: move |route| {
                        let same_route = matches!(screen(), Screen::Route(current) if current == route);
                        if !same_route {
                            selected_stop.set(None);
                            stop_history.set(Vec::new());
                            initial_stop.set(None);
                        }
                        let target = Screen::Route(route);
                        if matches!(screen(), Screen::Route(_)) {
                            replace_navigation(screen, navigation_stack, target);
                        } else {
                            push_navigation(screen, navigation_stack, target);
                        }
                    },
                    on_rail_open: move |(code, light_rail)| {
                        let selection = RouteSelection::Rail {
                            code,
                            light_rail,
                            direction: 1,
                        };
                        let same_route = matches!(screen(), Screen::Route(current) if current == selection);
                        let target = Screen::Route(selection);
                        if !same_route {
                            selected_stop.set(None);
                            stop_history.set(Vec::new());
                            initial_stop.set(None);
                        }
                        if matches!(screen(), Screen::Route(_)) {
                            replace_navigation(screen, navigation_stack, target);
                        } else {
                            push_navigation(screen, navigation_stack, target);
                        }
                    },
                    on_map_pick: move |_| {
                        map_center.set(None);
                        push_navigation(screen, navigation_stack, Screen::PickDestination);
                    },
                    on_place: move |(lat, lon, label)| {
                        let (origin_lat, origin_lon) = device_location();
                        push_navigation(
                            screen,
                            navigation_stack,
                            Screen::Journey {
                                origin: api::journey::Coordinates {
                                    lat: origin_lat,
                                    lon: origin_lon,
                                },
                                destination: api::journey::Coordinates { lat, lon },
                                dest_label: Some(label),
                            },
                        );
                    },
                    nearby_rows: nearby_departures.read().clone(),
                    nearby_page_index,
                    nearby_boost,
                    bus_routes: bus_routes(),
                    on_nearby_navigate: open_nearby,
                }
            }
            if onboarded() == Some(false) {
                super::onboarding::OnboardingFlow {
                    on_finish: move |_| {
                        onboarded.set(Some(true));
                        spawn(async move {
                            let mut settings =
                                store::STORE.load_settings().await.unwrap_or_default();
                            settings.onboarded = true;
                            let _ = store::STORE.save_settings(&settings).await;
                            language.set(match settings.language {
                                store::Language::ZhHk => Lang::ZhHk,
                                store::Language::En => Lang::En,
                            });
                        });
                    },
                }
            }
            if show_splash() {
                Splash { fading: splash_fading(), lang: language() }
            }
        }
    }
}

fn persist_settings_update(update: impl FnOnce(&mut store::Settings) + 'static) {
    spawn(async move {
        let _ = store::STORE.update_settings(update).await;
    });
}

fn dismiss_splash(mut show_splash: Signal<bool>, mut splash_fading: Signal<bool>) {
    if !show_splash() || splash_fading() {
        return;
    }
    splash_fading.set(true);
    spawn(async move {
        Delay::new(Duration::from_millis(300)).await;
        show_splash.set(false);
    });
}

/// Short area name for the 鄰近 bar: stop names read "街道, 近地標" so the
/// landmark tail is the friendlier label ("鳳德道, 近美德樓" -> "美德樓").
fn area_label(lang: Lang, name_tc: &str, name_en: &str) -> String {
    let picked = i18n::display_name(lang, name_tc, name_en);
    let name: &str = &picked;
    let place = name
        .rsplit_once(", 近")
        .map(|(_, place)| place)
        .or_else(|| name.rsplit_once(',').map(|(_, place)| place.trim()))
        .unwrap_or(name);
    place
        .trim_end_matches("對面")
        .trim_end_matches('外')
        .trim()
        .to_owned()
}

fn is_home_family(screen: &Screen) -> bool {
    matches!(
        screen,
        Screen::Home | Screen::Favourites | Screen::Settings | Screen::MtrStation { .. }
    )
}

/// Leaving a Home-family screen keeps the overlay mounted for the whole
/// drill-in, not just the opening morph. Back then reveals the same rows and
/// ETA state instead of remounting Home after the return animation has already
/// finished; the exit path still clears the keep-alive shortly after landing.
fn keep_home_under(previous: Option<Screen>, next: &Screen) {
    if matches!(previous, Some(Screen::Search(_))) && !is_home_family(next) {
        // Search is itself kept alive under the pushed page. Keeping Home
        // mounted below that stack leaves its floating controls visible but
        // inert during a Search-origin route transition.
        *MORPH_HOME_UNDER.write() = false;
        return;
    }
    if previous.as_ref().is_some_and(is_home_family) && !is_home_family(next) {
        *MORPH_HOME_UNDER.write() = true;
    }
}

fn is_amenity_screen(screen: &Screen) -> bool {
    matches!(
        screen,
        Screen::Toilets | Screen::Water | Screen::AmenitySpot(_) | Screen::WalkNavigation(_)
    )
}

fn push_navigation(mut screen: Signal<Screen>, mut stack: Signal<Vec<Screen>>, next: Screen) {
    if stack.peek().last() == Some(&next) {
        return;
    }
    if !is_amenity_screen(&next) {
        amenities::clear_amenity_map_pin();
    }
    let previous = stack.peek().last().cloned();
    stack.write().push(next.clone());
    screen.set(next.clone());
    keep_home_under(previous, &next);
    promote_morph(stack.peek().len().saturating_sub(1));
    push_browser_history();
}

/// Bind the rect the tap started on (captured synchronously by the
/// sheet-drag.js click listener or a map canvas handler) to this stack slot:
/// the freshly mounted page grows out of `--morph-from-*`, and Back later
/// measures the same element in the revealed layer to shrink into. A tap
/// that leads nowhere leaves a stale record, so only records fresher than
/// 800ms promote.
fn promote_morph(depth: usize) {
    document::eval(&format!(
        r#"(() => {{
    const m = window.__hkMorphPending;
    window.__hkMorphPending = null;
    if (m && Date.now() - m.when < 800) {{
        (window.__hkMorphStack = window.__hkMorphStack || {{}})[{depth}] = m;
        if (matchMedia("(prefers-reduced-motion: reduce)").matches) {{
            // No morph-open animation means no animationend event to clear
            // the gate. Leave it latched and Search would stay visible under
            // Route for the whole drill-in; close it immediately instead.
            document.documentElement.dataset.morphDone = m.target || "";
            document.documentElement.dataset.morphActive = "";
        }}
    }} else {{
        // A push the last tap didn't anchor: clear any stale morph target so
        // the new page plays its own entry animation, not a replayed morph.
        // If a morph is still in flight under it, freeze that page instead of
        // letting it fall back to a replayed push-in.
        const done = document.documentElement.dataset.morphActive;
        if (done) document.documentElement.dataset.morphDone = done;
        document.documentElement.dataset.morphActive = "";
    }}
}})()"#
    ));
}

fn replace_navigation(mut screen: Signal<Screen>, mut stack: Signal<Vec<Screen>>, next: Screen) {
    let previous = stack.peek().last().cloned();
    {
        let mut entries = stack.write();
        if let Some(current) = entries.last_mut() {
            *current = next.clone();
        } else {
            entries.push(next.clone());
        }
    }
    screen.set(next.clone());
    keep_home_under(previous, &next);
    promote_morph(stack.peek().len().saturating_sub(1));
    document::eval(
        r##"window.history.replaceState({ hkTransit: true }, "", "#hk-" + Date.now());"##,
    );
}

fn push_browser_history() {
    document::eval(r##"window.history.pushState({ hkTransit: true }, "", "#hk-" + Date.now());"##);
}

async fn wait_for_navigation_paint() {
    let _ = document::eval(
        r#"await new Promise(resolve => {
            const fallback = setTimeout(resolve, 100);
            requestAnimationFrame(() => requestAnimationFrame(() => {
                clearTimeout(fallback);
                resolve();
            }));
        });
        return true;"#,
    )
    .join::<bool>()
    .await;
}

/// Close buttons already know the rider wants to leave the top page. Handle
/// that navigation in the same Rust event turn and consume the matching
/// browser entry silently, instead of paying a second WebView round trip
/// through `history.back()` → `popstate` before the exit animation can start.
fn close_navigation_back(
    screen: Signal<Screen>,
    stack: Signal<Vec<Screen>>,
    stop_history: Signal<Vec<String>>,
    selected_stop: Signal<Option<String>>,
) {
    handle_navigation_back(screen, stack, stop_history, selected_stop);
    document::eval(
        r#"window.__hkSuppressPopstate = true;
window.history.back();"#,
    );
}

fn request_device_location() {
    document::eval("window.__hkRequestLocation?.();");
}

/// Start the continuous fix stream walking navigation follows — the native
/// GPS watch on Android, `watchPosition` on the web.
fn start_location_watch() {
    document::eval("window.__hkStartLocationWatch?.();");
}

fn stop_location_watch() {
    document::eval("window.__hkStopLocationWatch?.();");
}

fn save_quick_place(
    mut quick_places: Signal<(Option<store::QuickPlace>, Option<store::QuickPlace>)>,
    index: usize,
    place: Option<store::QuickPlace>,
) {
    let mut places = quick_places();
    if index == 0 {
        places.0 = place;
    } else {
        places.1 = place;
    }
    let (home, work) = (places.0.clone(), places.1.clone());
    quick_places.set(places);
    spawn(async move {
        let mut settings = store::STORE.load_settings().await.unwrap_or_default();
        settings.home = home;
        settings.work = work;
        let _ = store::STORE.save_settings(&settings).await;
    });
}

fn select_route_stop(
    mut selected_stop: Signal<Option<String>>,
    mut stop_history: Signal<Vec<String>>,
    stop_id: String,
) {
    if selected_stop().as_deref() == Some(stop_id.as_str()) {
        return;
    }
    if let Some(previous) = selected_stop() {
        stop_history.write().push(previous);
    }
    selected_stop.set(Some(stop_id));
    // Stop selection is Rust state only — the route screen keeps exactly one
    // browser entry, re-armed by handle_navigation_back when a back press
    // steps through the stop history instead of leaving the route.
}

/// Kept-alive pages never remount when revealed, so their one-shot mount
/// effects never re-ran — the map would stay framed on the leaving page's
/// geometry (walk nav keeps the leg's zoom/centre). Re-fit it to the page
/// that lands on top.
fn refit_revealed_page(final_next: &Screen, leaving: &Screen) {
    let fit = |option: &api::journey::JourneyOption, redraw: bool| {
        let segments = journey_segments(option);
        let mut points: Vec<_> = segments
            .iter()
            .flat_map(|segment| segment.coordinates.iter().copied())
            .collect();
        points.extend(journey_endpoint_points(option));
        if redraw {
            map::set_journey(&segments);
        }
        map::fit_route(&points, None);
    };
    match (final_next, leaving) {
        (Screen::JourneyDetail { option, .. }, Screen::WalkNavigation(_)) => fit(option, true),
        (Screen::Journey { .. }, Screen::JourneyDetail { option, .. }) => fit(option, false),
        _ => {}
    }
    if matches!(final_next, Screen::Search(_)) {
        *SEARCH_REVEALED.write() += 1;
    }
}

fn pop_route_stop(
    mut stop_history: Signal<Vec<String>>,
    mut selected_stop: Signal<Option<String>>,
) -> bool {
    let Some(previous_stop) = stop_history.write().pop() else {
        return false;
    };
    selected_stop.set(Some(previous_stop));
    // The route sheet stays mounted, so a pull-dismiss or back-slide may have
    // left it parked off-screen — bring it back.
    document::eval(
        r#"document.querySelectorAll('[data-dismissed]').forEach((el) => el.removeAttribute('data-dismissed'));
window.dispatchEvent(new CustomEvent('hk-back-stepped'));"#,
    );
    true
}

fn handle_navigation_back(
    mut screen: Signal<Screen>,
    mut stack: Signal<Vec<Screen>>,
    mut stop_history: Signal<Vec<String>>,
    mut selected_stop: Signal<Option<String>>,
) {
    haptic(Haptic::Soft);
    // Any Back step ends the pill→page morph state — popping into Search must
    // not replay the morph meant for the tap that first opened it.
    *SEARCH_JUST_OPENED.write() = false;
    if matches!(screen(), Screen::Route(_)) && pop_route_stop(stop_history, selected_stop) {
        // Browser-initiated Back already consumed the route's entry; re-arm
        // it so the next back still lands on the route and can step through
        // the remaining stop history instead of exiting outright.
        push_browser_history();
        return;
    }

    let leaving_route = matches!(screen(), Screen::Route(_));
    let leaving_journey = matches!(screen(), Screen::Journey { .. });
    let leaving_search = matches!(screen(), Screen::Search(_));
    // Peek below the top instead of popping: the stack stays intact through
    // the whole exit animation so the keep-alive lookups (under_search_page,
    // under_journey, under_detail) keep their anchor. The pop happens
    // together with the screen flip.
    let peek_next = {
        let entries = stack.read();
        let idx = entries.len().saturating_sub(2);
        entries.get(idx).cloned().unwrap_or(Screen::Home)
    };
    // Arm the closing morph *before* the screen flips so the SearchScreen
    // instance survives the same render and shrinks instead of unmounting.
    if leaving_search
        && matches!(
            peek_next,
            Screen::Home | Screen::Favourites | Screen::Settings
        )
    {
        *SEARCH_CLOSING.write() = true;
    }
    // Seamless exit: mark the leaving page while it is still mounted, then
    // flip the screen once the motion has landed — the same keep-alive
    // contract as the search morph. Route/journey reuse the pull-dismiss
    // slide-down; the rest get a data-closing fade/drop. A press while an
    // exit is already playing flips immediately instead of queueing.
    if !leaving_search && !NAV_EXITING() {
        let exit = match screen() {
            Screen::Route(_) => Some((".route-detail", "data-dismissed")),
            Screen::Journey { .. } | Screen::JourneyDetail { .. } => {
                Some((".journey-screen:not(.nav-under)", "data-dismissed"))
            }
            Screen::WalkNavigation(_) => Some((".walk-nav", "data-closing")),
            Screen::PickDestination => Some((".destination-picker", "data-closing")),
            Screen::MtrStation { .. } | Screen::Favourites | Screen::Settings => {
                Some((".sheet-backdrop", "data-closing"))
            }
            Screen::Toilets | Screen::Water => Some((".amenity-screen", "data-closing")),
            Screen::AmenitySpot(_) => Some((".amenity-spot", "data-closing")),
            Screen::Home | Screen::Search(_) => None,
        };
        if let Some((selector, attr)) = exit {
            *NAV_EXITING.write() = true;
            let leaving_screen = screen().clone();
            let home_landing = is_home_family(&peek_next) && !is_home_family(&leaving_screen);
            // Landing on a Home-family screen: mount the overlay under the
            // leaving page now — the same keep-alive as the open morph, so
            // morph-close shrinks onto the real home content instead of a
            // bare map that pops the sheet back in at the flip.
            if home_landing {
                // Keep Home alive until the navigation flip itself. A fixed
                // timeout can fire while a janky WebView is still waiting for
                // the exit completion fallback, removing the revealed sheet
                // and remounting it a moment later — the visible one-second
                // disappearance after Back.
                *MORPH_HOME_UNDER.write() = true;
            }
            // Reveal only the page directly underneath while the exit
            // plays — deeper keep-alive pages stay hidden.
            let reveal = match peek_next {
                Screen::Search(_) => "nav-exiting-search",
                Screen::Journey { .. } | Screen::JourneyDetail { .. } => "nav-exiting-journey",
                _ => "nav-exiting",
            };
            // The morph source recorded at push: when it matches the leaving
            // screen, the exit shrinks into the element's rect in the layer
            // underneath instead of sliding/dropping — same element that
            // opened it, "to where it came from".
            let morph_target = match leaving_screen {
                Screen::Route(_) => "route",
                Screen::Journey { .. } => "journey",
                Screen::JourneyDetail { .. } => "detail",
                Screen::PickDestination => "picker",
                Screen::MtrStation { .. } => "station",
                Screen::AmenitySpot(_) => "amenity",
                _ => "",
            };
            let leaving_depth = stack.peek().len().saturating_sub(1);
            let morph_close = morph_target != "route"
                || (!home_landing && !matches!(peek_next, Screen::Search(_)));
            let mut evaluation = document::eval(&format!(
                r#"const el = document.querySelector("{selector}");
const m = window.__hkMorphStack && window.__hkMorphStack[{leaving_depth}];
const crossColumn = "{morph_target}" === "route" &&
    matchMedia("(min-width: 1180px) and (min-height: 640px)").matches;
const clipExit = {morph_close} && !crossColumn && m?.target === "{morph_target}";
if (m) delete window.__hkMorphStack[{leaving_depth}];
// Reveal the retained Home for a Route exit. Other Home landings may
// remount the sheet and still use the parked-sheet handoff.
const homeRoute = {home_landing} && "{morph_target}" === "route";
if (homeRoute) el?.setAttribute("data-return-home", "");
window.__hkMorphFlipCancel && window.__hkMorphFlipCancel({home_landing} && !homeRoute ? "hold" : undefined);
if ("{morph_target}" === "route") {{
    if ({home_landing}) {{
        window.hkMap?.restoreHomeCamera?.();
    }} else {{
        window.hkMap?.clearHomeCamera?.();
    }}
}}
if (clipExit) {{
    const src = m.key ? document.querySelector('[data-morph-key="' + CSS.escape(m.key) + '"]') : null;
    const rect = src?.getBoundingClientRect() || m;
    window.__hkMorphVars && window.__hkMorphVars("--morph-to", {{ top: rect.top, left: rect.left, width: rect.width, height: rect.height }}, rect.radius ?? (m.height <= 44 ? m.height / 2 : 14));
    document.body.classList.add("morph-closing");
}}
if (el && !el.hasAttribute("data-dismissed") && !el.hasAttribute("data-closing")) {{
    window.__hkExitingEl = el;
    const gestureRect = clipExit && el.classList.contains("back-dragging")
        ? el.getBoundingClientRect() : null;
    const routeSearchReturn = window.__hkPrepareRouteSearchReturn?.(el);
    el.setAttribute("{attr}", "");
    let frameDrivenNode = null;
    if (clipExit) {{
        const morphEl = el.matches?.(".sheet-backdrop") ? el.firstElementChild : el;
        if (window.__hkMorphCloseMainThread?.(morphEl, undefined, gestureRect)) frameDrivenNode = morphEl;
    }}
    document.body.classList.add("{reveal}");
    if (routeSearchReturn) {{
        const shellStyle = el.parentElement ? getComputedStyle(el.parentElement) : null;
        const durationMs = shellStyle
            ? parseFloat(shellStyle.getPropertyValue("--route-search-duration")) || 0
            : 0;
        const waitMs = Math.min(620, durationMs + 80);
        const exit = el.getAnimations?.().find((animation) => animation.transitionProperty === "transform");
        dioxus.send({{ id: "", kind: waitMs > 20 ? "wait" : "now" }});
        if (waitMs > 20) {{
            let fallback;
            try {{
                const timeout = new Promise((resolve) => {{ fallback = setTimeout(resolve, waitMs); }});
                if (exit) await Promise.race([exit.finished.catch(() => {{}}), timeout]);
                else await timeout;
            }} finally {{
                clearTimeout(fallback);
            }}
            dioxus.send({{ id: "", kind: "done" }});
        }}
        return;
    }}
    const exitTargets = [el];
    if (frameDrivenNode && frameDrivenNode !== el) exitTargets.push(frameDrivenNode);
    if ({home_landing} && !homeRoute) {{
        const returningSheet = document.querySelector(".nearby-sheet");
        if (returningSheet?.style.transition.includes("transform")) {{
            exitTargets.push(returningSheet);
        }}
    }}
    let pendingExitTargets = exitTargets.length;
    for (const node of exitTargets) {{
        let finished = false;
        const listeners = new AbortController();
        const opts = {{ signal: listeners.signal }};
        const finish = () => {{
            if (finished) return;
            finished = true;
            clearTimeout(fallback);
            listeners.abort();
            pendingExitTargets -= 1;
            if (pendingExitTargets <= 0) {{
                dioxus.send({{ id: "", kind: "done" }});
            }}
        }};
        const computed = getComputedStyle(node);
        const exitAnimation = computed.animationName;
        const finishAnimation = (event) => {{
            if (node !== frameDrivenNode && event.target === node &&
                exitAnimation === event.animationName) finish();
        }};
        node.addEventListener("transitionend", finishTransition, opts);
        node.addEventListener("transitioncancel", finishTransition, opts);
        node.addEventListener("animationend", finishAnimation, opts);
        node.addEventListener("animationcancel", finishAnimation, opts);
        node.addEventListener("hk-morph-close-done", (event) => {{
            if (event.target === frameDrivenNode) finish();
        }}, opts);
        function finishTransition(event) {{
            if (node !== frameDrivenNode && event.target === node &&
                event.propertyName === "transform") finish();
        }}
        const hasExitMotion = node === frameDrivenNode ||
            parseFloat(computed.transitionDuration) > 0 ||
            parseFloat(computed.animationDuration) > 0;
        const fallback = setTimeout(finish, hasExitMotion ? 620 : 40);
    }}
    dioxus.send({{ id: "", kind: "wait" }});
}} else {{
    dioxus.send({{ id: "", kind: "now" }});
}}"#
            ));
            spawn(async move {
                let wait = evaluation
                    .recv::<MapEvent>()
                    .await
                    .map(|event| event.kind == "wait")
                    .unwrap_or(false);
                if wait {
                    // Wait for the real visual exit (`transitionend` /
                    // `animationend`, with a browser-side fallback) instead of
                    // cutting the page after a fixed delay. Under WebView
                    // jank the fixed delay elapsed before the animation had
                    // even started, exposing Home while its sheet was still
                    // returning — the bare-map flash.
                    let _ = evaluation.recv::<MapEvent>().await;
                }
                // Pop and flip together — recomputing the landing page so a
                // second back press during the exit can't strand the stack,
                // and only when the leaving page is still the top (a new
                // push during the exit cancels the pop).
                let final_next = {
                    let mut entries = stack.write();
                    if entries.len() > 1 && entries.last() == Some(&leaving_screen) {
                        entries.pop();
                    }
                    entries.last().cloned().unwrap_or(Screen::Home)
                };
                // The page below was never gone — suppress its push-in while
                // the closing page leaves on top of it, and give Home the
                // same reveal bounce a pull-dismiss produces. Keep
                // `nav-exiting*` and `morph-closing` on `body` until after
                // `screen.set(final_next)` has painted so kept-alive layers
                // underneath (e.g. `.amenity-screen.under-spot`) never blink
                // hidden for a frame between class removal and DOM unmount.
                document::eval(
                    r#"window.__hkMorphFlipCancel && window.__hkMorphFlipCancel();
document.body.classList.add("nav-return");
clearTimeout(window.__hkNavReturnTimer);
window.__hkNavReturnTimer = setTimeout(() => document.body.classList.remove("nav-return"), 400);"#,
                );
                if !leaving_route
                    && !is_home_family(&leaving_screen)
                    && matches!(
                        final_next,
                        Screen::Home | Screen::Favourites | Screen::Settings
                    )
                {
                    document::eval("window.dispatchEvent(new Event('hk-spring-back'));");
                }
                if (leaving_route && !matches!(final_next, Screen::Route(_)))
                    || (leaving_journey && !matches!(final_next, Screen::Journey { .. }))
                {
                    // Clear BEFORE the flip: the revealed page redraws its
                    // own pins on show, so a post-flip clear would erase
                    // them (e.g. Home station pins after a route exit).
                    selected_stop.set(None);
                    stop_history.set(Vec::new());
                    map::clear();
                }
                if !is_amenity_screen(&final_next) {
                    amenities::clear_amenity_map_pin();
                }
                screen.set(final_next.clone());
                if home_landing || is_home_family(&final_next) {
                    *MORPH_HOME_UNDER.write() = false;
                }
                refit_revealed_page(&final_next, &leaving_screen);
                *NAV_EXITING.write() = false;
                document::eval(
                    r#"(() => {
const exiting = window.__hkExitingEl;
const clearExitClasses = () => {
    if (window.__hkExitingEl !== exiting) return;
    window.__hkExitingEl = null;
    document.body.classList.remove("nav-exiting", "nav-exiting-search", "nav-exiting-journey", "morph-closing");
    if (!window.__hkMorphPending) {
        document.documentElement.dataset.morphActive = "";
        document.documentElement.dataset.morphDone = "";
    }
};
if (!exiting || !exiting.isConnected) {
    clearExitClasses();
    return;
}
const root = document.querySelector(".app-shell") || document.body;
let timer;
const obs = new MutationObserver(() => {
    if (!exiting.isConnected) {
        clearTimeout(timer);
        obs.disconnect();
        clearExitClasses();
    }
});
obs.observe(root, { childList: true, subtree: true });
timer = setTimeout(() => {
    obs.disconnect();
    clearExitClasses();
}, 250);
})();"#,
                );
            });
            return;
        }
    }
    // Immediate flip — no animated exit surface, or a second press while
    // one is already playing.
    let leaving_screen = screen().clone();
    let final_next = {
        let mut entries = stack.write();
        if entries.len() > 1 {
            entries.pop();
        }
        entries.last().cloned().unwrap_or(Screen::Home)
    };
    // A sheet still parked below the viewport from an earlier tap slides back.
    document::eval("window.__hkMorphFlipCancel && window.__hkMorphFlipCancel();");
    if (leaving_route && !matches!(final_next, Screen::Route(_)))
        || (leaving_journey && !matches!(final_next, Screen::Journey { .. }))
    {
        selected_stop.set(None);
        stop_history.set(Vec::new());
        map::clear();
    }
    if !is_amenity_screen(&final_next) {
        amenities::clear_amenity_map_pin();
    }
    screen.set(final_next.clone());
    *MORPH_HOME_UNDER.write() = false;
    refit_revealed_page(&final_next, &leaving_screen);
}

fn mode_enabled(filter: Option<HomeMode>, mode: HomeMode) -> bool {
    filter.is_none() || filter == Some(mode)
}

fn toggle_home_mode(mut modes: Signal<Option<HomeMode>>, mode: HomeMode) {
    modes.set(if modes() == Some(mode) {
        None
    } else {
        Some(mode)
    });
    document::eval(
        r#"if (!matchMedia("(prefers-reduced-motion: reduce)").matches) {
    requestAnimationFrame(() => {
        const list = document.querySelector(".home-overlay:not([inert]) .nearby-list");
        if (!list?.animate) return;
        list.__hkFilterFade?.cancel();
        list.__hkFilterFade = list.animate([{ opacity: 0.72 }, { opacity: 1 }], {
            duration: 130, easing: "ease-out",
        });
    });
}"#,
    );
}

fn nearby_for_modes(
    rows: &[api::nearby::NearbyDeparture],
    modes: Option<HomeMode>,
) -> Vec<api::nearby::NearbyDeparture> {
    rows.iter()
        .filter(|row| {
            mode_enabled(
                modes,
                match &row.kind {
                    api::nearby::DepartureKind::Kmb { .. }
                    | api::nearby::DepartureKind::Ctb { .. } => HomeMode::Bus,
                    api::nearby::DepartureKind::Mtr { .. } => HomeMode::Mtr,
                    api::nearby::DepartureKind::Gmb { .. } => HomeMode::Minibus,
                    api::nearby::DepartureKind::Lrt { .. } => HomeMode::Lrt,
                    api::nearby::DepartureKind::Tram { .. } => HomeMode::Tram,
                    api::nearby::DepartureKind::Ferry { .. } => HomeMode::Ferry,
                },
            )
        })
        .cloned()
        .collect()
}

/// Drop direction pages without a live ETA. Timetable-derived fallbacks are
/// not predictions, so showing them as grey times makes dead routes look
/// available on Home.
fn keep_eta_rows(rows: &mut Vec<api::nearby::NearbyRow>) {
    for row in rows.iter_mut() {
        // Ferries have no live feed at all — headway-schedule minutes are the
        // best the mode can ever offer, so they stay instead of making every
        // ferry row vanish.
        let ferry_only = row
            .pages
            .iter()
            .all(|page| page.kinds.iter().all(|kind| matches!(kind, api::nearby::DepartureKind::Ferry { .. })));
        if ferry_only {
            row.pages.retain(|page| page.minutes.is_some());
        } else {
            row.pages
                .retain(|page| page.minutes.is_some() && !page.scheduled);
        }
    }
    rows.retain(|row| !row.pages.is_empty());
}

/// Whether a rendered nearby card matches a recently viewed route (the
/// `ViewedRoute` scheme used by `record_route_view` / `viewed_route`).
fn row_boosted(row: &api::nearby::NearbyRow, boosted: &HashSet<store::ViewedRoute>) -> bool {
    use api::nearby::DepartureKind as Kind;
    use store::TransportFilter as Tf;
    row.pages.iter().any(|page| {
        page.kinds.iter().any(|kind| match kind {
            Kind::Kmb {
                route,
                service_type,
                ..
            } => boosted.contains(&store::ViewedRoute {
                transport: Tf::Bus,
                id: format!("KMB|{route}|{service_type}"),
            }),
            Kind::Ctb { route, .. } => boosted
                .iter()
                .any(|view| view.transport == Tf::Bus && view.id == format!("CTB|{route}|")),
            Kind::Gmb { region, .. } => boosted.iter().any(|view| {
                view.transport == Tf::Minibus && view.id == format!("{region}|{}", row.route)
            }),
            Kind::Mtr { line_code, .. } => boosted
                .iter()
                .any(|view| view.transport == Tf::Mtr && view.id == *line_code),
            Kind::Lrt { route, .. } => boosted
                .iter()
                .any(|view| view.transport == Tf::Lrt && view.id == *route),
            Kind::Tram { .. } => boosted.iter().any(|view| view.transport == Tf::Tram),
            Kind::Ferry { route_id, .. } => boosted
                .iter()
                .any(|view| view.transport == Tf::Ferry && &view.id == route_id),
        })
    })
}

fn nearby_row_key(row: &api::nearby::NearbyRow) -> String {
    row.pages
        .first()
        .and_then(|page| page.kinds.first())
        .map(|kind| format!("{:?}", kind))
        .unwrap_or_else(|| row.route.clone())
}

/// Tapping a nearby row — from the home sheet's cards or the search page's
/// result rows — counts toward the route's boost and opens its screen.
fn open_nearby_row(
    row: api::nearby::NearbyRow,
    row_key: String,
    page_index: Signal<std::collections::BTreeMap<String, usize>>,
    bus_routes: Arc<[BusRoute]>,
    mut boost: Signal<HashSet<store::ViewedRoute>>,
    on_navigate: EventHandler<(Screen, Option<String>)>,
) {
    haptic(Haptic::Light);
    let active = page_index.read().get(&row_key).copied().unwrap_or(0);
    let Some(page) = row.pages.get(active).or_else(|| row.pages.first()) else {
        return;
    };
    // Prefer the row's catalogue-derived joint flag (set even
    // while the partner's ETAs are still loading) over the
    // page's raw kind count.
    let joint = row.joint_colour.is_some() || page.kinds.len() > 1;
    let Some(kind) = page.kinds.first() else {
        return;
    };
    // Wheels' InteractionManager: each tap counts
    // toward pulling this route's card forward.
    let viewed = match kind {
        api::nearby::DepartureKind::Kmb {
            route,
            service_type,
            ..
        } => store::ViewedRoute {
            transport: store::TransportFilter::Bus,
            id: format!("KMB|{route}|{service_type}"),
        },
        api::nearby::DepartureKind::Ctb { route, .. } => store::ViewedRoute {
            transport: store::TransportFilter::Bus,
            id: format!("CTB|{route}|"),
        },
        api::nearby::DepartureKind::Gmb { region, .. } => store::ViewedRoute {
            transport: store::TransportFilter::Minibus,
            id: format!("{region}|{}", row.route),
        },
        api::nearby::DepartureKind::Mtr { line_code, .. } => store::ViewedRoute {
            transport: store::TransportFilter::Mtr,
            id: line_code.clone(),
        },
        api::nearby::DepartureKind::Lrt { route, .. } => store::ViewedRoute {
            transport: store::TransportFilter::Lrt,
            id: route.clone(),
        },
        api::nearby::DepartureKind::Tram { direction, .. } => store::ViewedRoute {
            transport: store::TransportFilter::Tram,
            id: format!("TRAM|{direction}"),
        },
        api::nearby::DepartureKind::Ferry { route_id, .. } => store::ViewedRoute {
            transport: store::TransportFilter::Ferry,
            id: route_id.clone(),
        },
    };
    boost.write().insert(viewed.clone());
    record_route_view(viewed);
    match kind {
        api::nearby::DepartureKind::Kmb {
            stop_id,
            route,
            bound,
            service_type,
        } => {
            let route = bus_routes
                .iter()
                .find(|candidate| {
                    candidate.company == BusCompany::Kmb
                        && candidate.route == *route
                        && candidate.direction == *bound
                        && candidate.service_type == *service_type
                })
                .cloned()
                .unwrap_or_else(|| BusRoute {
                    route: route.clone(),
                    company: BusCompany::Kmb,
                    direction: bound.clone(),
                    service_type: service_type.clone(),
                    origin: page.stop_name.clone(),
                    destination: page.destination.clone(),
                    origin_en: page.stop_name_en.clone(),
                    destination_en: page.destination_en.clone(),
                    joint,
                });
            on_navigate.call((
                Screen::Route(RouteSelection::Bus(route)),
                (!stop_id.is_empty()).then(|| stop_id.clone()),
            ));
        }
        api::nearby::DepartureKind::Mtr {
            line_code,
            station_code,
            direction,
        } => {
            on_navigate.call((
                Screen::Route(RouteSelection::Rail {
                    code: line_code.clone(),
                    light_rail: false,
                    direction: if direction == "UP" { 2 } else { 1 },
                }),
                (!station_code.is_empty()).then(|| station_code.clone()),
            ));
        }
        api::nearby::DepartureKind::Ctb {
            stop_id,
            route,
            direction,
        } => {
            let direction = bus_direction_code(direction);
            let route = bus_routes
                .iter()
                .find(|candidate| {
                    candidate.company == BusCompany::Ctb
                        && candidate.route == *route
                        && candidate.direction == direction
                })
                .cloned()
                .unwrap_or_else(|| BusRoute {
                    route: route.clone(),
                    company: BusCompany::Ctb,
                    direction: direction.to_owned(),
                    service_type: String::new(),
                    origin: page.stop_name.clone(),
                    destination: page.destination.clone(),
                    origin_en: page.stop_name_en.clone(),
                    destination_en: page.destination_en.clone(),
                    joint,
                });
            on_navigate.call((
                Screen::Route(RouteSelection::Bus(route)),
                Some(stop_id.clone()),
            ));
        }
        api::nearby::DepartureKind::Gmb {
            stop_id,
            route_id,
            route_seq,
            region,
        } => {
            // Build the full direction list from bundled
            // variants — a single-element `alternatives`
            // hides the 對頭線 switch entirely.
            let summary = gmb::RouteSummary {
                region: region.clone(),
                route_code: row.route.clone(),
                route_id: route_id.clone(),
            };
            let options = gmb_options(&summary, catalog::gmb_variants(region, &row.route));
            let choice = options
                .iter()
                .find(|option| option.route_id == *route_id && option.route_seq == *route_seq)
                .cloned()
                .unwrap_or_else(|| GmbOption {
                    region: region.clone(),
                    route_code: row.route.clone(),
                    route_id: route_id.clone(),
                    route_seq: route_seq.clone(),
                    origin: page.stop_name.clone(),
                    destination: page.destination.clone(),
                    origin_en: page.stop_name_en.clone(),
                    destination_en: page.destination_en.clone(),
                    description: String::new(),
                    show_variant: false,
                });
            let alternatives = if options.is_empty() {
                vec![choice.clone()]
            } else {
                options
            };
            on_navigate.call((
                Screen::Route(RouteSelection::Gmb {
                    alternatives,
                    choice,
                }),
                Some(stop_id.clone()),
            ));
        }
        api::nearby::DepartureKind::Lrt {
            station_id,
            route,
            destination,
            ..
        } => {
            let stop_id = station_id.parse::<u32>().ok();
            let lrt_route = api::rail_data::light_rail_route(route);
            let direction = lrt_route
                .map(|r| {
                    let contains = |d: &api::rail_data::LightRailDirection| {
                        stop_id.is_some_and(|id| {
                            api::rail_data::light_rail_stops_on_route(route, d.direction)
                                .iter()
                                .any(|stop| stop.id == id)
                        })
                    };
                    r.directions
                        .iter()
                        .find(|d| {
                            contains(d)
                                && api::rail_data::light_rail_stops_on_route(route, d.direction)
                                    .last()
                                    .is_some_and(|term| {
                                        term.name_zh == *destination || term.name_en == *destination
                                    })
                        })
                        .or_else(|| r.directions.iter().find(|d| contains(d)))
                        .or_else(|| r.directions.first())
                        .map(|d| d.direction)
                        .unwrap_or(1)
                })
                .unwrap_or(1);
            on_navigate.call((
                Screen::Route(RouteSelection::Rail {
                    code: route.clone(),
                    light_rail: true,
                    direction,
                }),
                (!station_id.is_empty()).then(|| station_id.clone()),
            ));
        }
        api::nearby::DepartureKind::Tram {
            stop_code,
            direction,
        } => {
            on_navigate.call((
                Screen::Route(RouteSelection::Tram {
                    direction: if direction == "westbound" {
                        tram::Direction::Westbound
                    } else {
                        tram::Direction::Eastbound
                    },
                }),
                (!stop_code.is_empty()).then(|| stop_code.clone()),
            ));
        }
        api::nearby::DepartureKind::Ferry {
            pier_id,
            route_id,
            destination,
        } => {
            on_navigate.call((
                Screen::Route(RouteSelection::Ferry {
                    pier_id: pier_id.clone(),
                    route_id: route_id.clone(),
                    destination: destination.clone(),
                }),
                None,
            ));
        }
    }
}

/// One swipeable nearby-departure card: identical markup to the home
/// sheet's rows so the same list can render inside Search as the page's
/// default content.
#[component]
fn NearbyRows(
    rows: Vec<api::nearby::NearbyRow>,
    morph_ns: &'static str,
    lang: Lang,
    bus_routes: Arc<[BusRoute]>,
    page_index: Signal<std::collections::BTreeMap<String, usize>>,
    boost: Signal<HashSet<store::ViewedRoute>>,
    /// Emitted with the screen the tapped row opens and the stop to
    /// pre-select on it.
    on_navigate: EventHandler<(Screen, Option<String>)>,
) -> Element {
    rsx! {
        for row in rows {
            {
                let rep_kind = row
                    .pages
                    .first()
                    .and_then(|page| page.kinds.first())
                    .cloned();
                let row_key = nearby_row_key(&row);
                let row_for_click = row.clone();
                let row_key_for_click = row_key.clone();
                let bus_routes_for_row = bus_routes.clone();
                let active_page = page_index()
                    .get(&row_key)
                    .copied()
                    .unwrap_or(0);
                let row_colour = match &rep_kind {
                    Some(api::nearby::DepartureKind::Kmb { .. }) => "#EE171F",
                    Some(api::nearby::DepartureKind::Mtr { line_code, .. }) => {
                        mtr::line_colour(line_code)
                    }
                    Some(api::nearby::DepartureKind::Ctb { .. }) => "#0053B9",
                    Some(api::nearby::DepartureKind::Gmb { .. }) => "#34C759",
                    _ => row.colour.as_str(),
                };
                // Wheels' line badge fades to a
                // slightly darkened line colour.
                let row_colour_dark = darken_hex(row_colour);
                rsx! {
                    div {
                        key: "{row_key}",
                        class: if row.joint_colour.is_some() { "nearby-row joint" } else { "nearby-row" },
                        style: "--route-color: {row_colour};",
                        "data-morph-src": "route",
                        "data-morph-key": "{morph_ns}-{row_key}",
                        role: "button",
                        tabindex: "0",
                        onclick: move |_| {
                            open_nearby_row(
                                row_for_click.clone(),
                                row_key_for_click.clone(),
                                page_index,
                                bus_routes_for_row.clone(),
                                boost,
                                on_navigate,
                            );
                        },
                        div {
                            class: "nearby-pager",
                            "data-row-key": "{row_key}",
                            for (page_index, page) in row.pages.iter().enumerate() {
                                div {
                                    key: "{row_key}-{page_index}",
                                    class: "nearby-page",
                                    match &rep_kind {
                            Some(api::nearby::DepartureKind::Kmb { .. })
                            | Some(api::nearby::DepartureKind::Ctb { .. })
                            | Some(api::nearby::DepartureKind::Gmb { .. }) => {
                                // Wheels paints joint route numbers with the two-agency
                                // split clipped to the glyphs.
                                let number_style = if row.joint_colour.is_some() {
                                    JOINT_ROUTE_NUMBER_STYLE
                                } else {
                                    ""
                                };
                                rsx! {
                                    strong {
                                        class: "nearby-route-number",
                                        style: "color: {row_colour}; {number_style}",
                                        "{row.route}"
                                    }
                                }
                            },
                            Some(api::nearby::DepartureKind::Lrt { .. }) => rsx! {
                                div { class: "nearby-line-info",
                                    style: "color: {row_colour};",
                                    img {
                                        class: "nearby-mtr-mark",
                                        src: asset!("/assets/logos/mtr.svg"),
                                        alt: "MTR"
                                    }
                                    span {
                                        class: "nearby-line-pill",
                                        style: "background-image: linear-gradient(180deg, currentcolor 0%, {row_colour_dark} 100%);",
                                        span { "{row.route}" }
                                    }
                                }
                            },
                            Some(api::nearby::DepartureKind::Mtr { .. }) => rsx! {
                                div { class: "nearby-line-info",
                                    style: "color: {row_colour};",
                                    img {
                                        class: "nearby-mtr-mark",
                                        src: asset!("/assets/logos/mtr.svg"),
                                        alt: "MTR"
                                    }
                                    span {
                                        class: "nearby-line-pill",
                                        style: "background-image: linear-gradient(180deg, currentcolor 0%, {row_colour_dark} 100%);",
                                        span { "{i18n::mtr_line_name(lang, &row.route)}" }
                                    }
                                }
                            },
                            Some(api::nearby::DepartureKind::Tram { .. }) => rsx! {
                                div { class: "nearby-line-info",
                                    style: "color: {row_colour};",
                                    img {
                                        class: "nearby-mtr-mark",
                                        src: asset!("/assets/icons/tram.svg"),
                                        alt: "{text(lang, Text::Tram)}"
                                    }
                                    span {
                                        class: "nearby-line-pill",
                                        style: "background-image: linear-gradient(180deg, currentcolor 0%, {row_colour_dark} 100%);",
                                        span { "{text(lang, Text::Tram)}" }
                                    }
                                }
                            },
                            Some(api::nearby::DepartureKind::Ferry { .. }) => rsx! {
                                div { class: "nearby-line-info",
                                    style: "color: {row_colour};",
                                    span { class: "nearby-ferry-mark",
                                        AssetMaskIcon { src: asset!("/assets/icons/ferry.svg").to_string() }
                                    }
                                    span {
                                        class: "nearby-line-pill",
                                        style: "background-image: linear-gradient(180deg, currentcolor 0%, {row_colour_dark} 100%);",
                                        span { "{i18n::display_name(lang, &row.route, &row.route_en)}" }
                                    }
                                }
                            },
                            None => rsx! { span {} },
                                    }
                                    div { class: "nearby-description",
                                        span { class: "nearby-destination",
                                            ArrivalArrowIcon {}
                                            span { class: "nearby-destination-text", "{i18n::display_name(lang, &page.destination, &page.destination_en)}" }
                                        }
                                        strong { "{i18n::display_name(lang, &page.stop_name, &page.stop_name_en)}" }
                                    }
                                    div {
                                        class: match (page.scheduled, page.minutes) {
                                            (true, Some(m)) if m <= 0 => "nearby-eta scheduled arriving",
                                            (true, _) => "nearby-eta scheduled",
                                            (false, Some(m)) if m <= 0 => "nearby-eta live arriving",
                                            (false, Some(_)) => "nearby-eta live",
                                            (false, None) => "nearby-eta",
                                        },
                                        if let Some(minutes) = page.minutes {
                                            div { class: "nearby-eta-wrap",
                                                strong {
                                                class: "nearby-eta-num",
                                                if minutes <= 0 {
                                                    // A train standing at the platform is not
                                                    // "0 minutes away" — speak the arrival state
                                                    // like the route detail does.
                                                    span { class: "eta-digit", "{text(lang, Text::ArrivingNow)}" }
                                                } else {
                                                    {
                                                        let label = minutes.to_string();
                                                        let len = label.chars().count();
                                                        let digits = label
                                                            .chars()
                                                            .enumerate()
                                                            .map(|(i, ch)| (i, ch, len.saturating_sub(i + 1) * 30))
                                                            .collect::<Vec<_>>();
                                                        rsx! {
                                                            for (i, ch, delay) in digits {
                                                                span {
                                                                    key: "{i}-{ch}",
                                                                    class: "eta-digit",
                                                                    style: "animation-delay: {delay}ms;",
                                                                    "{ch}"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                }
                                                if !page.scheduled {
                                                    span {
                                                        class: "nearby-signal",
                                                        style: "color: {row_colour};",
                                                        AssetMaskIcon { src: asset!("/assets/icons/live.svg").to_string() }
                                                    }
                                                }
                                            }
                                            if minutes > 0 {
                                                span { "{text(lang, Text::MinutesUnit)}" }
                                            }
                                        } else {
                                            span { class: "nearby-no-eta", "—" }
                                        }
                                    }
                                }
                            }
                        }
                        if row.pages.len() > 1 {
                            div { class: "nearby-page-dots",
                                for dot_index in 0..row.pages.len() {
                                    span {
                                        key: "dot-{dot_index}",
                                        class: if dot_index == active_page { "nearby-page-dot active" } else { "nearby-page-dot" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The search page's empty-query default: nearby departures rendered as
/// `route-result` buttons so the backdrop matches what a search returns.
#[component]
fn NearbyResultRows(
    rows: Vec<api::nearby::NearbyRow>,
    morph_ns: &'static str,
    lang: Lang,
    bus_routes: Arc<[BusRoute]>,
    page_index: Signal<std::collections::BTreeMap<String, usize>>,
    boost: Signal<HashSet<store::ViewedRoute>>,
    on_navigate: EventHandler<(Screen, Option<String>)>,
) -> Element {
    rsx! {
        for row in rows {
            {
                let rep_kind = row
                    .pages
                    .first()
                    .and_then(|page| page.kinds.first())
                    .cloned();
                let row_key = nearby_row_key(&row);
                let row_for_click = row.clone();
                let row_key_for_click = row_key.clone();
                let bus_routes_for_row = bus_routes.clone();
                let joint = row.joint_colour.is_some();
                let row_colour = match &rep_kind {
                    Some(api::nearby::DepartureKind::Kmb { .. }) => "#EE171F",
                    Some(api::nearby::DepartureKind::Mtr { line_code, .. }) => mtr::line_colour(line_code),
                    Some(api::nearby::DepartureKind::Ctb { .. }) => "#0053B9",
                    Some(api::nearby::DepartureKind::Gmb { .. }) => "#34C759",
                    _ => row.colour.as_str(),
                };
                let (background, number, number_class, label) = match &rep_kind {
                    Some(api::nearby::DepartureKind::Kmb { .. }) => (
                        if joint {
                            "linear-gradient(to bottom, rgba(255,255,255,0.16), rgba(0,0,0,0.22)), linear-gradient(to bottom right, #1E5CA8 49.5%, #EE171F 50.5%)".to_owned()
                        } else {
                            "linear-gradient(180deg, #EE171F, #D6141B)".to_owned()
                        },
                        row.route.clone(),
                        "result-number",
                        if joint {
                            format!("{} | {}", i18n::text(lang, i18n::Text::Kmb), i18n::text(lang, i18n::Text::Citybus))
                        } else {
                            i18n::text(lang, i18n::Text::Kmb).to_owned()
                        },
                    ),
                    Some(api::nearby::DepartureKind::Ctb { .. }) => (
                        if joint {
                            "linear-gradient(to bottom, rgba(255,255,255,0.16), rgba(0,0,0,0.22)), linear-gradient(to bottom right, #1E5CA8 49.5%, #EE171F 50.5%)".to_owned()
                        } else {
                            "linear-gradient(180deg, #1E5CA8, #1A5297)".to_owned()
                        },
                        row.route.clone(),
                        "result-number",
                        if joint {
                            format!("{} | {}", i18n::text(lang, i18n::Text::Kmb), i18n::text(lang, i18n::Text::Citybus))
                        } else {
                            i18n::text(lang, i18n::Text::Citybus).to_owned()
                        },
                    ),
                    Some(api::nearby::DepartureKind::Mtr { line_code, .. }) => {
                        let colour = mtr::line_colour(line_code);
                        (
                            format!(
                                "linear-gradient(180deg, {colour}, {})",
                                darken_hex(colour)
                            ),
                            // Compact badge keeps the line code — a full
                            // name like "Disneyland Resort Line" leaves the
                            // destination ~23px on a 360px screen.
                            line_code.to_owned(),
                            "result-number rail",
                            "MTR".to_owned(),
                        )
                    }
                    Some(api::nearby::DepartureKind::Lrt { .. }) => (
                        "linear-gradient(180deg, #CDA410, #B6930E)".to_owned(),
                        row.route.clone(),
                        "result-number",
                        i18n::text(lang, i18n::Text::LightRail).to_owned(),
                    ),
                    Some(api::nearby::DepartureKind::Gmb { .. }) => (
                        "linear-gradient(180deg, #34C759, #2EB350)".to_owned(),
                        row.route.clone(),
                        "result-number",
                        i18n::text(lang, i18n::Text::GreenVan).to_owned(),
                    ),
                    Some(api::nearby::DepartureKind::Tram { .. }) => (
                        "linear-gradient(180deg, #00693E, #005E37)".to_owned(),
                        i18n::text(lang, i18n::Text::Tram).to_owned(),
                        "result-number",
                        i18n::text(lang, i18n::Text::Tram).to_owned(),
                    ),
                    Some(api::nearby::DepartureKind::Ferry { .. }) => (
                        "linear-gradient(180deg, #0077BE, #00629E)".to_owned(),
                        row.route.clone(),
                        "result-number ferry",
                        i18n::text(lang, i18n::Text::Ferry).to_owned(),
                    ),
                    None => (
                        format!(
                            "linear-gradient(180deg, {}, {})",
                            row.colour,
                            darken_hex(&row.colour)
                        ),
                        row.route.clone(),
                        "result-number",
                        String::new(),
                    ),
                };
                let mut termini: Vec<String> = Vec::new();
                for page in &row.pages {
                    let name = i18n::display_name(
                        lang,
                        &page.destination,
                        &page.destination_en,
                    )
                    .into_owned();
                    if !name.is_empty() && !termini.contains(&name) {
                        termini.push(name);
                    }
                }
                termini.sort();
                let direction = match termini.len() {
                    0 => i18n::display_name(lang, &row.stop_name, &row.stop_name_en)
                        .into_owned(),
                    1 => i18n::destination(lang, &termini[0]).to_owned(),
                    _ => format!("{} ⇔ {}", termini[0], termini[1]),
                };
                rsx! {
                    button {
                        key: "{row_key}",
                        class: if joint { "route-result joint" } else { "route-result" },
                        "data-morph-src": "route",
                        "data-morph-key": "{morph_ns}-{row_key}",
                        style: "--result-bg: {background}; --route-color: {row_colour};",
                        onclick: move |_| {
                            open_nearby_row(
                                row_for_click.clone(),
                                row_key_for_click.clone(),
                                page_index,
                                bus_routes_for_row.clone(),
                                boost,
                                on_navigate,
                            );
                        },
                        span { class: if joint { "{number_class} joint" } else { "{number_class}" }, "{number}" }
                        span { class: "result-detail",
                            strong { "{label}" }
                            span { class: "result-direction", "{direction}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn SearchScreen(
    mode: SearchMode,
    lang: Lang,
    search_index: Signal<Arc<[api::search::SearchRoute]>>,
    gmb_detail_cache: Signal<GmbDetailCache>,
    gmb_loading: Signal<HashSet<GmbKey>>,
    fresh: bool,
    closing: bool,
    prewarm: bool,
    /// Mounted beneath a page it opened: rendered inert and below the
    /// active page's stacking layer so coming back is a reveal, not a
    /// remount.
    under: bool,
    on_close: EventHandler<()>,
    on_open: EventHandler<RouteSelection>,
    on_rail_open: EventHandler<(String, bool)>,
    on_map_pick: EventHandler<()>,
    on_place: EventHandler<(f64, f64, String)>,
    nearby_rows: Vec<api::nearby::NearbyRow>,
    nearby_page_index: Signal<std::collections::BTreeMap<String, usize>>,
    nearby_boost: Signal<HashSet<store::ViewedRoute>>,
    bus_routes: Arc<[BusRoute]>,
    on_nearby_navigate: EventHandler<(Screen, Option<String>)>,
) -> Element {
    let mut query = use_signal(String::new);
    let mut keyboard_enabled = use_signal(|| false);
    let mut backspace_hold = use_signal(|| None::<Task>);
    let mut long_pressed_backspace = use_signal(|| false);
    const PAGE_SIZE: usize = 48;
    let mut shown = use_signal(|| PAGE_SIZE);
    let mut prefix_only = use_signal(|| true);
    let current = query().trim().to_uppercase();
    let route_index = search_index();
    let results = use_memo(move || {
        let query = query.read();
        if query.trim().is_empty() {
            Vec::new()
        } else {
            search_entries(&query, mode, &search_index.read(), prefix_only())
        }
    });
    // Pack stop search runs alongside route search so a place name can jump
    // straight to journey planning.
    let stop_results = use_memo(move || api::journey::search_stops(&query.read(), 6));
    let mut recent_routes =
        use_resource(|| async { store::STORE.recent_routes().await.unwrap_or_default() });
    // Kept alive under pushed pages, this instance never remounts — refetch
    // recents whenever Back reveals it again.
    use_effect(move || {
        SEARCH_REVEALED();
        recent_routes.restart();
    });
    let default_entries = use_memo(move || {
        let recent = recent_routes.read().clone().unwrap_or_default();
        default_search_entries(mode, &search_index.read(), &recent)
    });
    let results = if current.is_empty() {
        default_entries.read()
    } else {
        results.read()
    };
    let entries = results.iter().take(shown());
    let has_more = results.len() > shown();
    // Hidden Gmb entries expand to one row per variant/direction, so count
    // remaining rendered rows — not remaining entries — or the button's
    // "(N)" undercounts what tapping it will reveal.
    let remaining = if has_more {
        let details = gmb_detail_cache.read();
        results
            .iter()
            .skip(shown())
            .map(|entry| match entry {
                SearchEntry::Gmb(summary) => {
                    let key = (summary.region.clone(), summary.route_code.clone());
                    let variants = details
                        .get(&key)
                        .and_then(|result| result.as_ref().ok())
                        .map(Vec::as_slice)
                        .unwrap_or_else(|| catalog::gmb_variants(&key.0, &key.1));
                    gmb_variant_options(summary, variants).len().max(1)
                }
                _ => 1,
            })
            .sum::<usize>()
    } else {
        0
    };
    let valid_letters = valid_route_letters(&current, mode, &route_index);
    let valid_digits =
        (!current.is_empty()).then(|| valid_route_digits(&current, mode, &route_index));
    let digit_class = |digit: char| {
        if valid_digits
            .as_ref()
            .is_none_or(|digits| digits.contains(&digit))
        {
            ""
        } else {
            "keypad-disabled"
        }
    };

    rsx! {
        section {
            class: if closing {
                "search-screen search-closing"
            } else if fresh {
                "search-screen search-fresh"
            } else if under {
                "search-screen search-under"
            } else if prewarm {
                "search-screen search-prewarm"
            } else {
                "search-screen"
            },
            "data-draggable-sheet": "search",
            "inert": prewarm.then_some(""),
            div { class: "search-morph-pill", aria_hidden: "true",
                div { class: "search-morph-pill-mask",
                div { class: "search-morph-pill-anchor",
                span { class: "search-morph-pill-label",
                    SearchIcon {}
                    span { class: "search-prompt",
                        "{text(lang, Text::SearchPromptPrefix)}"
                        SearchWord { lang }
                    }
                }
                }
                }
            }
            div { class: "search-morph-clip",
            div { class: "search-surface",
            header { class: "search-header", "data-sheet-grip": true,
                button {
                    class: "back-button",
                    "data-sheet-action": true,
                    aria_label: "{text(lang, Text::Back)}",
                    onclick: move |_| on_close.call(()),
                    BackIcon {}
                }
                div { class: "search-heading",
                    input {
                        id: "hk-route-query",
                        value: "{query}",
                        placeholder: "{text(lang, Text::SearchRoutesOrPlaces)}",
                        readonly: !keyboard_enabled(),
                        onmousedown: move |event| {
                            if !keyboard_enabled() {
                                event.prevent_default();
                            }
                        },
                        onblur: move |_| keyboard_enabled.set(false),
                        oninput: move |event| {
                            shown.set(PAGE_SIZE);
                            let value = event.value().to_uppercase();
                            prefix_only.set(value.len() == 1 && value.as_bytes()[0].is_ascii_alphanumeric());
                            query.set(value);
                        },
                    }
                }
            }
            div { class: "search-results",
                if current.is_empty() {
                    button {
                        class: "map-destination-row",
                        "data-morph-src": "picker",
                        "data-morph-key": "pick-destination",
                        onclick: move |_| {
                            haptic(Haptic::Light);
                            on_map_pick.call(());
                        },
                        svg {
                            class: "map-destination-pin",
                            view_box: "0 0 24 24",
                            path {
                                d: "M12 22s-7.5-7-7.5-12.5a7.5 7.5 0 0 1 15 0C19.5 15 12 22 12 22z",
                                fill: "#34C759",
                            }
                            circle { cx: "12", cy: "9.5", r: "2.8", fill: "#fff" }
                        }
                        span { class: "map-destination-text",
                            strong { "{text(lang, Text::PickDestinationOnMap)}" }
                            span { "{text(lang, Text::PickDestinationOnMapHint)}" }
                        }
                        ChevronRightIcon {}
                    }
                }
                if !current.is_empty() && results.is_empty() && stop_results.read().is_empty() {
                    div { class: "empty-results", "{text(lang, Text::NoMatchingRoutes)}" }
                }
                for entry in entries {
                        {
                            let viewed = viewed_route(entry);
                            match entry {
                                SearchEntry::Bus(route) => {
                                    let selection = RouteSelection::Bus(route.clone());
                                    let key = format!(
                                        "bus-{}-{}-{}",
                                        route.route,
                                        route.company.tag(),
                                        route.service_type
                                    );
                                    let label = if route.joint {
                                        format!(
                                            "{} | {}",
                                            text(lang, Text::Kmb),
                                            text(lang, Text::Citybus)
                                        )
                                    } else {
                                        match route.company {
                                            BusCompany::Kmb => text(lang, Text::Kmb),
                                            BusCompany::Ctb => text(lang, Text::Citybus),
                                        }
                                        .to_owned()
                                    };
                                    let background = if route.joint {
                                        "linear-gradient(to bottom, rgba(255,255,255,0.16), rgba(0,0,0,0.22)), linear-gradient(to bottom right, #1E5CA8 49.5%, #EE171F 50.5%)"
                                    } else {
                                        match route.company {
                                            BusCompany::Kmb => {
                                                "linear-gradient(180deg, #EE171F, #D6141B)"
                                            }
                                            BusCompany::Ctb => {
                                                "linear-gradient(180deg, #1E5CA8, #1A5297)"
                                            }
                                        }
                                    };
                                    let route_colour = match route.company {
                                        BusCompany::Kmb => "#EE171F",
                                        BusCompany::Ctb => "#0053B9",
                                    };
                                        rsx! {
                                            button {
                                                key: "{key}",
                                                class: if route.joint { "route-result joint" } else { "route-result" },
                                                "data-morph-src": "route",
                                                "data-morph-key": "search-{key}",
                                                style: "--result-bg: {background}; --route-color: {route_colour};",
                                                onclick: move |_| {
                                                    haptic(Haptic::Light);
                                                    record_route_view(viewed.clone());
                                                    on_open.call(selection.clone());
                                                },
                                            span { class: if route.joint { "result-number joint" } else { "result-number" }, "{route.route}" }
                                            span { class: "result-detail",
                                                strong { "{label}" }
                                                span { class: "result-direction",
                                                    "{i18n::display_name(lang, &route.origin, &route.origin_en)} ⇔ {i18n::display_name(lang, &route.destination, &route.destination_en)}"
                                                }
                                            }
                                        }
                                    }
                                }
                                SearchEntry::Rail(route) => {
                                    let key = format!(
                                        "rail-{}-{}",
                                        if route.light_rail { "lrt" } else { "mtr" },
                                        route.code
                                    );
                                    let (label, background) = if route.light_rail {
                                        (text(lang, Text::LightRail).to_owned(), "linear-gradient(180deg, #CDA410, #B6930E)".to_owned())
                                    } else {
                                        let colour = mtr::line_colour(&route.code);
                                        (text(lang, Text::Mtr).to_owned(), format!("linear-gradient(180deg, {colour}, {})", darken_hex(colour)))
                                    };
                                    let destination = route.destination.clone();
                                    let code = route.code.clone();
                                    let light_rail = route.light_rail;
                                    let rail_label = if light_rail {
                                        route.code.clone()
                                    } else {
                                        rail_data::mtr_line(&route.code)
                                            .map(|line| i18n::display_name(lang, line.name_zh, line.name_en))
                                            .unwrap_or_else(|| Cow::Borrowed(route.code.as_str()))
                                            .into_owned()
                                    };
                                    let rail_number_class = if light_rail {
                                        "result-number"
                                    } else if rail_label.chars().count() > 8 {
                                        "result-number rail long"
                                    } else {
                                        "result-number rail"
                                    };
                                    let route_colour = if light_rail { "#CDA410" } else { mtr::line_colour(&route.code) };
                                    rsx! {
                                        button {
                                            key: "{key}",
                                            class: "route-result",
                                            "data-morph-src": "route",
                                            "data-morph-key": "search-{key}",
                                            style: "--result-bg: {background}; --route-color: {route_colour};",
                                            onclick: move |_| {
                                                haptic(Haptic::Light);
                                                record_route_view(viewed.clone());
                                                on_rail_open.call((code.clone(), light_rail));
                                            },
                                            span { class: "{rail_number_class}", "{rail_label}" }
                                            span { class: "result-detail",
                                                strong { "{label}" }
                                                span { class: "result-direction",
                                                    "{i18n::display_name(lang, &route.origin, &route.origin_en)} ⇔ {i18n::display_name(lang, &destination, &route.destination_en)}"
                                                }
                                            }
                                        }
                                    }
                                }
                                SearchEntry::Tram(direction) => {
                                    let key = viewed.id.clone();
                                    let direction = *direction;
                                    let (bound_text, terminus_text) = match direction {
                                        tram::Direction::Eastbound => {
                                            (text(lang, Text::Eastbound), text(lang, Text::TramEastTerminus))
                                        }
                                        tram::Direction::Westbound => {
                                            (text(lang, Text::Westbound), text(lang, Text::TramWestTerminus))
                                        }
                                    };
                                    rsx! {
                                        button {
                                            key: "tram-{key}-{direction.as_str()}",
                                            class: "route-result",
                                            "data-morph-src": "route",
                                            "data-morph-key": "search-tram-{key}-{direction.as_str()}",
                                            style: "--result-bg: linear-gradient(180deg, #00693E, #005E37); --route-color: #00693E;",
                                            onclick: move |_| {
                                                haptic(Haptic::Light);
                                                record_route_view(viewed.clone());
                                                on_open.call(RouteSelection::Tram { direction });
                                            },
                                            span { class: "result-number", "{bound_text}" }
                                            span { class: "result-detail",
                                                strong { "{text(lang, Text::Tram)}" }
                                                span { class: "result-direction",
                                                    "{i18n::destination(lang, terminus_text)}"
                                                }
                                            }
                                        }
                                    }
                                }
                                SearchEntry::Gmb(summary) => {
                                    let key = (summary.region.clone(), summary.route_code.clone());
                                    let details = gmb_detail_cache.read();
                                    let variants = details
                                        .get(&key)
                                        .and_then(|result| result.as_ref().ok())
                                        .map(Vec::as_slice)
                                        .unwrap_or_else(|| catalog::gmb_variants(&key.0, &key.1));
                                    let mut variant_rows = gmb_variant_options(summary, variants);
                                    if variant_rows.is_empty() {
                                        variant_rows.push(Vec::new());
                                    }
                                    rsx! {
                                        for (variant_index, options) in variant_rows.into_iter().enumerate() {
                                            GmbSearchRow {
                                                key: "{summary.region}-{summary.route_code}-{variant_index}",
                                                lang,
                                                summary: summary.clone(),
                                                options,
                                                details: gmb_detail_cache,
                                                loading: gmb_loading,
                                                on_open: {
                                                    let viewed = viewed.clone();
                                                    move |selection| {
                                                        record_route_view(viewed.clone());
                                                        on_open.call(selection);
                                                    }
                                                },
                                            }
                                        }
                                    }
                                    }
                                }
                            }
                        }
                if has_more {
                    button {
                        class: "search-show-more",
                        onclick: move |_| {
                            haptic(Haptic::Light);
                            shown += PAGE_SIZE
                        },
                        "{text(lang, Text::ShowMoreRoutes)}"
                        span { class: "search-show-more-count", "({remaining})" }
                        ChevronDownIcon {}
                    }
                }
                if !current.is_empty() {
                    for stop in stop_results.iter() {
                        {
                            let lat = stop.coordinates.lat;
                            let lon = stop.coordinates.lon;
                            let label = stop_label(*stop, lang);
                            rsx! {
                                button {
                                    key: "place-{stop.id}",
                                    class: "map-destination-row",
                                    "data-morph-src": "journey",
                                    "data-morph-key": "place-{stop.id}",
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        on_place.call((lat, lon, label.clone()));
                                    },
                                    svg {
                                        class: "map-destination-pin",
                                        view_box: "0 0 24 24",
                                        path {
                                            d: "M12 22s-7.5-7-7.5-12.5a7.5 7.5 0 0 1 15 0C19.5 15 12 22 12 22z",
                                            fill: "#34C759",
                                        }
                                        circle { cx: "12", cy: "9.5", r: "2.8", fill: "#fff" }
                                    }
                                    span { class: "map-destination-text",
                                        strong { "{label}" }
                                        span { "{text(lang, Text::PlanRouteHere)}" }
                                    }
                                    ChevronRightIcon {}
                                }
                            }
                        }
                    }
                }
                if current.is_empty() && !nearby_rows.is_empty() {
                    NearbyResultRows {
                        rows: nearby_rows.clone(),
                        morph_ns: "search-nearby",
                        lang,
                        bus_routes: bus_routes.clone(),
                        page_index: nearby_page_index,
                        boost: nearby_boost,
                        on_navigate: on_nearby_navigate,
                    }
                }
            }
            }
            if !keyboard_enabled() {
            div { class: "search-keypad-fill", aria_hidden: "true" }
            div { class: "search-keypad-clip",
            div { class: "route-keypad",
                if !valid_letters.is_empty() {
                    div { class: "keypad-letters",
                        for letter in valid_letters {
                            button {
                                key: "{letter}",
                                onclick: {
                                    let routes = Arc::clone(&route_index);
                                    move |_| {
                                        if insert_search_key(query, letter, mode, &routes) {
                                            shown.set(PAGE_SIZE);
                                            prefix_only.set(true);
                                        }
                                    }
                                },
                                "{letter}"
                            }
                        }
                    }
                }
                div { class: "keypad-digits",
                    for digit in ['1', '2', '3', '4', '5', '6', '7', '8', '9'] {
                        button {
                            key: "{digit}",
                            class: digit_class(digit),
                            onclick: {
                                let routes = Arc::clone(&route_index);
                                move |_| {
                                    if insert_search_key(query, digit, mode, &routes) {
                                        shown.set(PAGE_SIZE);
                                        prefix_only.set(true);
                                    }
                                }
                            },
                            "{digit}"
                        }
                    }
                    button {
                        class: "keypad-special",
                        aria_label: "{text(lang, Text::UseKeyboard)}",
                        onclick: move |_| {
                            keyboard_enabled.set(true);
                            document::eval(
                                r#"const input = document.getElementById('hk-route-query'); if (input) { input.readOnly = false; input.focus(); }
if (window.visualViewport && !window.__hkImeWatch) {
    window.__hkImeWatch = true;
    let base = window.visualViewport.height, imeOpen = false;
    window.visualViewport.addEventListener('resize', () => {
        const el = document.getElementById('hk-route-query');
        if (!el) return;
        if (window.visualViewport.height < base - 100) { imeOpen = true; return; }
        if (imeOpen && window.visualViewport.height >= base - 60 && !el.readOnly && document.activeElement === el) {
            imeOpen = false;
            el.blur();
        }
        if (!imeOpen) base = Math.max(base, window.visualViewport.height);
    });
}"#,
                            );
                        },
                        KeyboardIcon {}
                    }
                    button {
                        class: digit_class('0'),
                        onclick: {
                            let routes = Arc::clone(&route_index);
                            move |_| {
                                if insert_search_key(query, '0', mode, &routes) {
                                    shown.set(PAGE_SIZE);
                                    prefix_only.set(true);
                                }
                            }
                        },
                        "0"
                    }
                    button {
                        class: "keypad-special",
                        aria_label: "{text(lang, Text::Delete)}",
                        onpointerdown: move |_| {
                            if let Some(task) = backspace_hold.write().take() {
                                task.cancel();
                            }
                            long_pressed_backspace.set(false);
                            let mut query = query;
                            let mut long_pressed_backspace = long_pressed_backspace;
                            backspace_hold.set(Some(spawn(async move {
                                Delay::new(Duration::from_millis(400)).await;
                                query.set(String::new());
                                long_pressed_backspace.set(true);
                                haptic(Haptic::Soft);
                            })));
                        },
                        onpointerup: move |_| {
                            if let Some(task) = backspace_hold.write().take() {
                                task.cancel();
                            }
                        },
                        onpointercancel: move |_| {
                            if let Some(task) = backspace_hold.write().take() {
                                task.cancel();
                            }
                        },
                        onclick: move |_| {
                            if long_pressed_backspace() {
                                long_pressed_backspace.set(false);
                                return;
                            }
                            let mut value = query();
                            if value.is_empty() {
                                invalid_key_feedback();
                                return;
                            }
                            value.pop();
                            shown.set(PAGE_SIZE);
                            query.set(value);
                            haptic(Haptic::Soft);
                        },
                        BackspaceIcon {}
                    }
                }
            }
            }
            }
            }
        }
    }
}

fn insert_search_key(
    mut query: Signal<String>,
    key: char,
    mode: SearchMode,
    routes: &[api::search::SearchRoute],
) -> bool {
    let next = format!("{}{key}", query.peek().trim());
    let has_match = routes
        .iter()
        .any(|route| matches_search_mode(route, mode) && route.route.starts_with(&next));
    if !has_match {
        invalid_key_feedback();
        return false;
    }
    query.set(next);
    haptic(Haptic::Rigid);
    true
}

/// Wheels' `darkenColor(hex, 0.1)` — 10% darker per channel, floor.
pub(crate) fn darken_hex(hex: &str) -> String {
    let Some(raw) = hex.strip_prefix('#').filter(|raw| raw.len() == 6) else {
        return hex.to_owned();
    };
    let channel = |at: usize| {
        u8::from_str_radix(&raw[at..at + 2], 16)
            .map(|value| (value as f64 * 0.9).floor() as u8)
            .unwrap_or(0)
    };
    format!("#{:02X}{:02X}{:02X}", channel(0), channel(2), channel(4))
}

fn invalid_key_feedback() {
    haptic(Haptic::Error);
    let _ = document::eval(
        r#"
            for (const selector of [".route-keypad", ".search-header"]) {
                const element = document.querySelector(selector);
                if (!element) continue;
                element.classList.remove("keypad-shake");
                void element.offsetWidth;
                element.classList.add("keypad-shake");
                window.setTimeout(() => element.classList.remove("keypad-shake"), 320);
            }
        "#,
    );
}

#[component]
fn GmbSearchRow(
    lang: Lang,
    summary: gmb::RouteSummary,
    options: Vec<GmbOption>,
    details: Signal<GmbDetailCache>,
    loading: Signal<HashSet<GmbKey>>,
    on_open: EventHandler<RouteSelection>,
) -> Element {
    let key = (summary.region.clone(), summary.route_code.clone());
    let detail_error = details
        .peek()
        .get(&key)
        .is_some_and(|result| result.is_err());
    let direction = options.first().map_or_else(
        || {
            if detail_error {
                text(lang, Text::LoadFailedRetry).to_owned()
            } else {
                text(lang, Text::LoadingRoute).to_owned()
            }
        },
        |choice| {
            format!(
                "{} ⇔ {}",
                i18n::display_name(lang, &choice.origin, &choice.origin_en),
                i18n::display_name(lang, &choice.destination, &choice.destination_en)
            )
        },
    );
    let selection = options.first().cloned();
    let alternatives = match details.peek().get(&key) {
        Some(Ok(variants)) => gmb_options(&summary, variants),
        _ => gmb_options(
            &summary,
            catalog::gmb_variants(&summary.region, &summary.route_code),
        ),
    };
    let alternatives = if alternatives.is_empty() {
        options.clone()
    } else {
        alternatives
    };
    let region_label = region_name(&summary.region, lang);
    let visible_id = format!("gmb-visible-{}|{}", summary.region, summary.route_code);

    rsx! {
        button {
            id: visible_id,
            class: "route-result gmb-route-result",
            "data-gmb-key": "{summary.region}|{summary.route_code}",
            "data-morph-src": "route",
            "data-morph-key": "search-gmb-{summary.region}-{summary.route_code}",
            style: "--result-bg: linear-gradient(180deg, #34C759, #2EB350); --route-color: #34C759;",
            onclick: move |_| {
                haptic(Haptic::Light);
                if let Some(choice) = selection.clone() {
                    on_open.call(RouteSelection::Gmb {
                        choice,
                        alternatives: alternatives.clone(),
                    });
                } else {
                    open_gmb_route(summary.clone(), details, loading, on_open);
                }
            },
            span { class: "result-number", "{summary.route_code}" }
            span { class: "result-detail",
                span { class: "result-operator",
                    strong { "{text(lang, Text::GreenVan)}" }
                    span { class: "result-region", "{region_label}" }
                }
                span {
                    class: if detail_error { "result-direction gmb-detail-error" } else { "result-direction" },
                    "{direction}"
                }
            }
        }
    }
}

fn bus_direction_code(direction: &str) -> &'static str {
    if direction.starts_with('I') || direction.starts_with("inbound") {
        "I"
    } else {
        "O"
    }
}

fn kmb_eta_to_inferred(eta: kmb::Eta) -> gmb::Eta {
    gmb::Eta {
        eta: eta.eta,
        eta_seq: eta.eta_seq,
        remarks_tc: eta.rmk_tc,
        remarks_en: None,
    }
}

fn ctb_eta_to_inferred(eta: ctb::Eta) -> gmb::Eta {
    gmb::Eta {
        eta: eta.eta,
        eta_seq: eta.seq,
        remarks_tc: eta.rmk_tc,
        remarks_en: None,
    }
}

async fn kmb_stop_arrivals(
    route: &str,
    service_type: &str,
    direction: &str,
    stop_ids: &[String],
) -> Vec<(String, Vec<gmb::Eta>)> {
    join_all(stop_ids.iter().map(|id| async {
        let etas = kmb::stop_eta(id, route, service_type)
            .await
            .unwrap_or_default();
        (
            id.clone(),
            api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                .into_iter()
                .map(kmb_eta_to_inferred)
                .collect(),
        )
    }))
    .await
}

async fn ctb_stop_arrivals(
    route: &str,
    direction: &str,
    stop_ids: &[String],
) -> Vec<(String, Vec<gmb::Eta>)> {
    join_all(stop_ids.iter().map(|id| async {
        let etas = ctb::etas(id, route).await.unwrap_or_default();
        (
            id.clone(),
            api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                .into_iter()
                .map(ctb_eta_to_inferred)
                .collect(),
        )
    }))
    .await
}

/// Fetches every stop's upcoming ETAs for `route` so vehicle positions can
/// be inferred between consecutive stops (the same input `infer_vehicles`
/// uses for green minibus routes). Joint routes return one ordered arrival
/// list per operator — a KMB bus and a Citybus can be mid-route at the same
/// time, so each company's own stop sequence is inferred separately.
/// One direction's worth of per-stop ETA arrays plus the straight-line
/// metres between consecutive stops — the lengths let the inference scale
/// its missing-ETA fallback by how far the bus actually has to travel.
/// `segment_secs` carries the bundled GTFS scheduled runtime per segment,
/// which the fallback prefers over the pace estimate when present.
struct ArrivalSet {
    stops: Vec<(String, Vec<gmb::Eta>)>,
    segment_metres: Vec<Option<f64>>,
    segment_secs: Vec<Option<u32>>,
}

/// Buses and minibuses feed `infer_vehicles` one free-text ETA feed per stop;
/// rail and trams feed `infer_ranked_vehicles` sorted arrival timestamps —
/// every rank on a fixed-guideway service is a distinct real vehicle.
enum InferredSet {
    Eta(ArrivalSet),
    Ranked {
        stops: Vec<(String, Vec<i64>)>,
        segment_metres: Vec<Option<f64>>,
        segment_secs: Vec<Option<u32>>,
    },
}

/// Contiguous travel paths through a rail line in the selected direction —
/// one leg for the main line plus one per branch (the branch legs splice
/// into/out of the main path at their junction so every listed station sits
/// on a physically connected sequence).
fn rail_legs(code: &str, direction: u8) -> Vec<Vec<&'static str>> {
    let Some(line) = rail_data::mtr_line(code) else {
        return Vec::new();
    };
    let reverse = direction == 2;
    let main: Vec<&'static str> = line.stations.to_vec();
    let main_t: Vec<&'static str> = if reverse {
        main.into_iter().rev().collect()
    } else {
        main
    };
    let main_pos: HashMap<&'static str, usize> = main_t
        .iter()
        .enumerate()
        .map(|(index, code)| (*code, index))
        .collect();
    let mut legs = vec![main_t.clone()];
    for branch in line.branches {
        let mut branch_t: Vec<&'static str> = branch.stations.to_vec();
        if reverse {
            branch_t.reverse();
        }
        // The junction is the last station the branch shares with the main
        // line in travel order.
        let Some(junction_index) = branch_t
            .iter()
            .rposition(|code| main_pos.contains_key(code))
        else {
            continue;
        };
        let junction = branch_t[junction_index];
        let main_index = main_pos[junction];
        let leg: Vec<&'static str> = if junction_index + 1 < branch_t.len() {
            // Main line reaches the junction, then the branch continues to
            // its own terminus (e.g. NOP→…→TKO→LHP).
            main_t[..=main_index]
                .iter()
                .chain(&branch_t[junction_index + 1..])
                .copied()
                .collect()
        } else {
            // The branch feeds the junction, then joins the main line for
            // the rest of the trip (e.g. LHP→TKO→TIK→…→NOP).
            branch_t[..junction_index]
                .iter()
                .chain(&main_t[main_index..])
                .copied()
                .collect()
        };
        legs.push(leg);
    }
    legs
}

/// Absolute unix timestamp of an MTR arrival — `time` is local Hong Kong
/// clock time ("YYYY-MM-DD HH:MM:SS"), always UTC+8.
fn mtr_arrival_ts(time: &str) -> Option<i64> {
    chrono::NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M:%S")
        .ok()
        .and_then(|naive| {
            naive
                .and_local_timezone(chrono::FixedOffset::east_opt(8 * 3600)?)
                .single()
        })
        .map(|time| time.timestamp())
}

/// Whether a special-service station's branch is live: it has upcoming
/// arrivals now, or had some within the time a just-departed train takes to
/// reach the next station (the API only lists upcoming arrivals, so the last
/// train would otherwise drop off the branch the moment it leaves).
fn special_service_active(station: &str, arrivals: &HashMap<String, Vec<i64>>, now: i64) -> bool {
    use std::sync::{Mutex, OnceLock};
    const GRACE_SECS: i64 = 240;
    static LAST_SEEN: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    let mut last_seen = LAST_SEEN
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    if arrivals.get(station).is_some_and(|times| !times.is_empty()) {
        last_seen.insert(station.to_owned(), now);
        return true;
    }
    last_seen
        .get(station)
        .is_some_and(|&seen| now - seen < GRACE_SECS)
}

async fn mtr_ranked_sets(code: &str, direction: u8, now: i64) -> Vec<InferredSet> {
    let legs = rail_legs(code, direction);
    if legs.is_empty() {
        return Vec::new();
    }
    let mut unique: Vec<&'static str> = Vec::new();
    for station in legs.iter().flatten() {
        if !unique.contains(station) {
            unique.push(station);
        }
    }
    // API "UP" runs toward the first down-track station and "DOWN" toward the
    // last; app direction 1 heads toward the last station, direction 2 the first.
    let up = direction == 2;
    let mut arrivals: HashMap<String, Vec<i64>> = HashMap::new();
    for (station, schedule) in join_all(
        unique
            .iter()
            .map(|station| async move { (station, mtr::schedule(code, station).await) }),
    )
    .await
    {
        let Ok(schedule) = schedule else {
            continue;
        };
        let trains = if up { &schedule.up } else { &schedule.down };
        let mut times: Vec<i64> = trains
            .iter()
            .filter_map(|train| mtr_arrival_ts(&train.time))
            .filter(|time| *time >= now - 30)
            .collect();
        times.sort_unstable();
        arrivals.insert(station.to_string(), times);
    }
    let specials: &[&'static str] = rail_data::mtr_line(code)
        .map(|line| line.special_service_stations)
        .unwrap_or(&[]);
    legs.iter()
        .filter(|leg| {
            // A leg serving a special-service station only runs while that
            // station is open — otherwise regular trains get projected
            // onto its alignment and duplicate (e.g. Fo Tan trains on the
            // 馬場 loop off race days). Once it reports arrivals the leg
            // stays live a few minutes more, so the last train keeps its
            // branch tracking while it runs to the next station.
            leg.iter().all(|code| {
                !specials.contains(code) || special_service_active(code, &arrivals, now)
            })
        })
        .map(|leg| {
            let coords: Vec<Option<(f64, f64)>> = leg
                .iter()
                .map(|code| rail_data::mtr_station(code).map(|station| (station.lat, station.lon)))
                .collect();
            InferredSet::Ranked {
                stops: leg
                    .iter()
                    .map(|code| {
                        (
                            (*code).to_owned(),
                            arrivals.get(*code).cloned().unwrap_or_default(),
                        )
                    })
                    .collect(),
                segment_metres: straight_segment_metres(&coords),
                segment_secs: vec![None; leg.len().saturating_sub(1)],
            }
        })
        .collect()
}

async fn tram_ranked_set(direction: tram::Direction, stops: &[RouteStop], now: i64) -> InferredSet {
    let coords: Vec<Option<(f64, f64)>> = stops.iter().map(|stop| stop.lat.zip(stop.lon)).collect();
    let arrivals = join_all(stops.iter().map(|stop| {
        let id = stop.id.clone();
        async move {
            let departures = tram::upcoming_departures(&id, direction)
                .await
                .unwrap_or_default();
            let mut times: Vec<i64> = departures
                .iter()
                .filter_map(|departure| {
                    departure
                        .estimated_arrival_time
                        .as_deref()
                        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                        .map(|time| time.timestamp())
                        .or(Some(now + departure.minutes_until * 60))
                })
                .filter(|time| *time >= now - 30)
                .collect();
            times.sort_unstable();
            (id, times)
        }
    }))
    .await;
    InferredSet::Ranked {
        stops: arrivals,
        segment_metres: straight_segment_metres(&coords),
        segment_secs: vec![None; stops.len().saturating_sub(1)],
    }
}

fn scheduled_segment_secs(
    operator: &str,
    route: &str,
    bound: &str,
    service_type: &str,
    count: usize,
) -> Vec<Option<u32>> {
    api::shape::bundled_segment_secs(operator, route, bound, service_type)
        .unwrap_or_else(|| vec![None; count.saturating_sub(1)])
}

fn straight_segment_metres(coords: &[Option<(f64, f64)>]) -> Vec<Option<f64>> {
    coords
        .windows(2)
        .map(|pair| match (pair[0], pair[1]) {
            (Some(a), Some(b)) => Some(api::shape::haversine_m(a, b)),
            _ => None,
        })
        .collect()
}

async fn inferred_arrivals(route: &RouteSelection, stops: &[RouteStop]) -> Vec<InferredSet> {
    match route {
        RouteSelection::Bus(bus) => {
            let direction = bus_direction_code(&bus.direction);
            let stop_ids: Vec<String> = stops.iter().map(|stop| stop.id.clone()).collect();
            let coords: Vec<Option<(f64, f64)>> =
                stops.iter().map(|stop| stop.lat.zip(stop.lon)).collect();
            let operator = match bus.company {
                BusCompany::Kmb => "kmb",
                BusCompany::Ctb => "ctb",
            };
            let mut sets = vec![InferredSet::Eta(ArrivalSet {
                stops: match bus.company {
                    BusCompany::Kmb => {
                        kmb_stop_arrivals(&bus.route, &bus.service_type, direction, &stop_ids).await
                    }
                    BusCompany::Ctb => ctb_stop_arrivals(&bus.route, direction, &stop_ids).await,
                },
                segment_metres: straight_segment_metres(&coords),
                segment_secs: scheduled_segment_secs(
                    operator,
                    &bus.route,
                    direction,
                    &bus.service_type,
                    stops.len(),
                ),
            })];
            if bus.joint {
                if let Some((other, other_bound)) = joint_counterpart(bus) {
                    let other_operator = if other == "kmb" {
                        api::catalog::Operator::Kmb
                    } else {
                        api::catalog::Operator::Ctb
                    };
                    if let Some(partner) =
                        api::catalog::route_stops(other_operator, &bus.route, other_bound, "1")
                    {
                        let partner_stops: Vec<api::catalog::Stop> =
                            partner.map(|(_, stop)| stop.clone()).collect();
                        let partner_ids: Vec<String> =
                            partner_stops.iter().map(|stop| stop.id.clone()).collect();
                        let partner_coords: Vec<Option<(f64, f64)>> = partner_stops
                            .iter()
                            .map(|stop| Some((stop.lat, stop.lon)))
                            .collect();
                        let arrivals = match other {
                            "kmb" => {
                                kmb_stop_arrivals(&bus.route, "1", other_bound, &partner_ids).await
                            }
                            _ => ctb_stop_arrivals(&bus.route, other_bound, &partner_ids).await,
                        };
                        sets.push(InferredSet::Eta(ArrivalSet {
                            stops: arrivals,
                            segment_metres: straight_segment_metres(&partner_coords),
                            segment_secs: scheduled_segment_secs(
                                other,
                                &bus.route,
                                other_bound,
                                "1",
                                partner_ids.len(),
                            ),
                        }));
                    }
                }
            }
            sets
        }
        RouteSelection::Gmb { choice, .. } => {
            let coords: Vec<Option<(f64, f64)>> =
                stops.iter().map(|stop| stop.lat.zip(stop.lon)).collect();
            vec![InferredSet::Eta(ArrivalSet {
                stops: join_all(stops.iter().map(|stop| {
                    let choice = &choice;
                    async move {
                        (
                            stop.id.clone(),
                            gmb::eta(&choice.route_id, &choice.route_seq, &stop.sequence)
                                .await
                                .unwrap_or_default(),
                        )
                    }
                }))
                .await,
                segment_metres: straight_segment_metres(&coords),
                segment_secs: scheduled_segment_secs(
                    "gmb",
                    &choice.route_id,
                    &choice.route_seq,
                    "",
                    stops.len(),
                ),
            })]
        }
        RouteSelection::Rail {
            code,
            light_rail,
            direction,
        } => {
            if *light_rail {
                Vec::new()
            } else {
                mtr_ranked_sets(code, *direction, chrono::Utc::now().timestamp()).await
            }
        }
        RouteSelection::Tram { direction } => {
            let now = chrono::Utc::now().timestamp();
            let mut sets = vec![tram_ranked_set(*direction, stops, now).await];
            // Trams run both bounds on the one map — infer the opposite
            // direction too; its marker stops carry the "#1" leg suffix.
            let other = match direction {
                tram::Direction::Eastbound => tram::Direction::Westbound,
                tram::Direction::Westbound => tram::Direction::Eastbound,
            };
            if let Ok(other_stops) =
                load_route_stops(&RouteSelection::Tram { direction: other }).await
            {
                sets.push(tram_ranked_set(other, &other_stops, now).await);
            }
            sets
        }
        RouteSelection::Ferry { .. } => Vec::new(),
    }
}

fn gmb_opposite_choice(choice: &GmbOption, alternatives: &[GmbOption]) -> Option<GmbOption> {
    alternatives
        .iter()
        .find(|item| item.route_id == choice.route_id && item.route_seq != choice.route_seq)
        .cloned()
}

fn gmb_variant_choice(
    route_id: &str,
    current: &GmbOption,
    alternatives: &[GmbOption],
) -> Option<GmbOption> {
    alternatives
        .iter()
        .find(|item| {
            item.route_id == route_id
                && item.destination == current.destination
                && item.origin == current.origin
        })
        .or_else(|| {
            alternatives
                .iter()
                .find(|item| item.route_id == route_id && item.destination == current.destination)
        })
        .or_else(|| alternatives.iter().find(|item| item.route_id == route_id))
        .cloned()
}

#[component]
fn FerryDetail(
    pier_id: String,
    route_id: String,
    destination: String,
    lang: Lang,
    on_close: EventHandler<()>,
) -> Element {
    let mut sailings = use_signal(|| None::<Result<Vec<api::ferry::Departure>, String>>);
    let mut pier_name = use_signal(String::new);
    let pier_lookup = pier_id.clone();
    let pier_fetch = pier_id.clone();
    let route_fetch = route_id.clone();
    let dest_fetch = destination.clone();
    use_future(move || {
        let pier_lookup = pier_lookup.clone();
        let pier_fetch = pier_fetch.clone();
        let route_fetch = route_fetch.clone();
        let dest_fetch = dest_fetch.clone();
        async move {
            if let Ok(piers) = api::ferry::piers().await {
                if let Some(pier) = piers.iter().find(|pier| pier.stop_id == pier_lookup) {
                    let name = if lang == Lang::ZhHk && !pier.stop_name_zh.is_empty() {
                        pier.stop_name_zh.clone()
                    } else {
                        pier.stop_name.clone()
                    };
                    pier_name.set(name);
                }
            }
            loop {
                let result = api::ferry::upcoming_departures(&pier_fetch, chrono::Utc::now(), 40)
                    .await
                    .map(|deps| {
                        // The row passes whichever language the user saw — match
                        // both destination spellings; fall back to route-only if
                        // neither matches (dataset drift).
                        let narrowed: Vec<_> = deps
                            .iter()
                            .filter(|dep| {
                                dep.route_id == route_fetch
                                    && (dep.destination == dest_fetch
                                        || dep.destination_zh == dest_fetch)
                            })
                            .cloned()
                            .collect();
                        let chosen = if narrowed.is_empty() {
                            deps.into_iter()
                                .filter(|dep| dep.route_id == route_fetch)
                                .collect()
                        } else {
                            narrowed
                        };
                        chosen.into_iter().take(8).collect::<Vec<_>>()
                    });
                sailings.set(Some(result));
                Delay::new(Duration::from_secs(30)).await;
                while !APP_FOREGROUND() {
                    Delay::new(Duration::from_secs(2)).await;
                }
            }
        }
    });

    let hkt = chrono::FixedOffset::east_opt(8 * 3600).expect("valid offset");
    let heading = match sailings().as_ref().and_then(|result| result.as_ref().ok()).and_then(|deps| deps.first()) {
        Some(dep) => {
            if lang == Lang::ZhHk && !dep.route_name_zh.is_empty() {
                dep.route_name_zh.clone()
            } else {
                // Rows title-case the all-caps feed spelling — match them.
                crate::i18n::display_en(&dep.route_name).into_owned()
            }
        }
        None => destination.clone(),
    };
    let toward = match sailings().as_ref().and_then(|result| result.as_ref().ok()).and_then(|deps| deps.first()) {
        Some(dep) => {
            if lang == Lang::ZhHk && !dep.destination_zh.is_empty() {
                dep.destination_zh.clone()
            } else {
                dep.destination.clone()
            }
        }
        None => destination.clone(),
    };

    rsx! {
        div { class: "ferry-detail",
            div { class: "ferry-detail-head",
                button {
                    class: "sheet-close ferry-detail-back",
                    aria_label: text(lang, Text::Back),
                    onclick: move |_| on_close.call(()),
                    BackIcon {}
                }
                div { class: "ferry-detail-titles",
                    div { class: "ferry-detail-route",
                        span { class: "nearby-ferry-mark ferry-detail-mark", AssetMaskIcon { src: asset!("/assets/icons/ferry.svg").to_string() } }
                        span { class: "ferry-detail-route-name", "{heading}" }
                    }
                    div { class: "ferry-detail-dest", "{crate::i18n::destination(lang, &toward)}" }
                    if !pier_name().is_empty() {
                        div { class: "ferry-detail-pier", "{pier_name()}" }
                    }
                }
            }
            div { class: "ferry-detail-body",
                div { class: "ferry-detail-section", {text(lang, Text::NextSailings)} }
                match sailings() {
                    None => rsx! {
                        div { class: "ferry-detail-note", {text(lang, Text::LoadingDepartures)} }
                    },
                    Some(Err(_)) => rsx! {
                        div { class: "ferry-detail-note", {text(lang, Text::NoDepartures)} }
                    },
                    Some(Ok(deps)) if deps.is_empty() => rsx! {
                        div { class: "ferry-detail-note", {text(lang, Text::NoDepartures)} }
                    },
                    Some(Ok(deps)) => rsx! {
                        for dep in deps.iter() {
                            {
                                let clock = dep
                                    .departure_time
                                    .with_timezone(&hkt)
                                    .format("%H:%M")
                                    .to_string();
                                rsx! {
                            // Frequency-based trips share one trip_id across
                            // every sailing they spawn — the key needs the
                            // departure time or rows reconcile onto each other.
                            div { class: "ferry-sailing", key: "{dep.trip_id}-{dep.departure_time.timestamp()}",
                                span { class: "ferry-sailing-clock",
                                    "{clock}"
                                }
                                span { class: "ferry-sailing-count",
                                    if dep.minutes_until <= 0 {
                                        {text(lang, Text::Arriving)}
                                    } else if dep.minutes_until >= 60 {
                                        "{format_route_minutes(dep.minutes_until, lang)}"
                                    } else {
                                        "{dep.minutes_until} {text(lang, Text::MinutesUnit)}"
                                    }
                                }
                            }
                                }
                            }
                        }
                    },
                }
                div { class: "ferry-detail-disclaimer", {text(lang, Text::FerryScheduledNote)} }
            }
        }
    }
}

/// Canonical left→right order of the two direction pages on the route card,
/// independent of which direction is currently selected: outbound/first
/// direction is page 0, inbound/second is page 1 (Wheels ordering).
fn direction_page_index(route: &RouteSelection) -> usize {
    match route {
        RouteSelection::Bus(route) => match route.direction.as_str() {
            "O" | "OI" | "outbound" => 0,
            _ => 1,
        },
        RouteSelection::Gmb { choice, .. } => {
            if choice.route_seq == "1" {
                0
            } else {
                1
            }
        }
        RouteSelection::Rail { direction, .. } => usize::from(*direction != 1),
        RouteSelection::Tram { direction } => match direction {
            tram::Direction::Eastbound => 0,
            tram::Direction::Westbound => 1,
        },
        RouteSelection::Ferry { .. } => 0,
    }
}

#[component]
fn RouteTimelineStop(
    stop: RouteStop,
    lang: Lang,
    is_tram: bool,
    selected: bool,
    passed: bool,
    line_a: f64,
    line_b: f64,
    selected_clock: String,
    offset_clock: Option<String>,
    interchange_rows: Vec<kmb::InterchangeEta>,
    selected_stop: Signal<Option<String>>,
    stop_history: Signal<Vec<String>>,
) -> Element {
    let stop_id = stop.id.clone();
    rsx! {
        button {
            class: if selected { "timeline-stop selected" } else if passed { "timeline-stop passed" } else { "timeline-stop" },
            style: "--line-a: color-mix(in srgb, var(--route-color) {line_a}%, white); --line-b: color-mix(in srgb, var(--route-color) {line_b}%, white);",
            onclick: move |_| {
                if selected_stop().as_deref() != Some(stop_id.as_str()) {
                    haptic(Haptic::Light);
                }
                select_route_stop(
                    selected_stop,
                    stop_history,
                    stop_id.clone(),
                );
            },
            span { class: "timeline-marker" }
            span { class: "timeline-name",
                if is_tram {
                    span { class: "timeline-stop-code", "{stop.id}" }
                }
                "{stop.name(lang)}"
                if selected && !interchange_rows.is_empty() {
                    span { class: "timeline-interchanges",
                        for item in interchange_rows.iter().take(8) {
                            span { class: "interchange-chip", key: "{item.route}", "{item.route}" }
                        }
                    }
                }
            }
            if selected && !selected_clock.is_empty() {
                span { class: "timeline-sequence", "{selected_clock}" }
            } else if let Some(clock) = offset_clock {
                span { class: "timeline-offset", "{clock}" }
            }
        }
    }
}

#[component]
fn RouteDetail(
    route: RouteSelection,
    returns_to_search: bool,
    route_index: Arc<[api::search::SearchRoute]>,
    bus_routes: Arc<[BusRoute]>,
    lang: Lang,
    favourites: Signal<Vec<Favourite>>,
    mut selected_stop: Signal<Option<String>>,
    stop_history: Signal<Vec<String>>,
    initial_stop: Option<String>,
    location: Option<(f64, f64)>,
    on_close: EventHandler<()>,
    on_swap: EventHandler<RouteSelection>,
) -> Element {
    let app_foreground = APP_FOREGROUND();
    let mut route_stops = use_signal(|| None::<Result<Vec<RouteStop>, String>>);
    let mut route_stops_selection = use_signal(|| None::<RouteSelection>);
    let mut eta_rows = use_signal(|| None::<Result<Vec<EtaDisplay>, ()>>);
    let mut retry_eta = use_signal(|| None::<oneshot::Sender<()>>);
    let mut interchanges = use_signal(Vec::<kmb::InterchangeEta>::new);
    let mut retry_stops = use_signal(|| 0_u32);
    let mut route_load_task = use_signal(|| None::<Task>);
    let mut refresh_task = use_signal(|| None::<Task>);
    let mut expanded = use_signal(|| false);
    let mut earlier_expanded = use_signal(|| false);
    let mut timeline_limit = use_signal(|| 12_usize);
    use_effect(move || {
        spawn(async move {
            // The compact sheet only shows a handful of stops. Appending the
            // rest in small post-transition batches avoids one large DOM/layout
            // invalidation landing on the last frames of the entrance motion.
            Delay::new(Duration::from_millis(650)).await;
            for _ in 0..12 {
                let next = timeline_limit().saturating_add(12);
                timeline_limit.set(next);
                Delay::new(Duration::from_millis(90)).await;
            }
            timeline_limit.set(usize::MAX);
        });
    });
    let mut source_menu = use_signal(|| MotionPresence::Closed);
    let dismiss_source_menu = move || {
        close_presence(source_menu, ".live-source-menu", ".live-source-toggle");
    };
    let mut dir_page_target = use_signal(|| None::<RouteSelection>);
    let route_for_target = route.clone();
    let bus_routes_for_target = bus_routes.clone();
    use_effect(use_reactive!(|(route_for_target,)| {
        let target = match &route_for_target {
            RouteSelection::Bus(_) => opposite_bus_route(&route_for_target, &bus_routes_for_target)
                .map(RouteSelection::Bus),
            RouteSelection::Gmb {
                choice,
                alternatives,
            } => gmb_opposite_choice(choice, alternatives).map(|alternative| RouteSelection::Gmb {
                choice: alternative,
                alternatives: alternatives.clone(),
            }),
            RouteSelection::Rail {
                code,
                light_rail,
                direction,
            } => Some(RouteSelection::Rail {
                code: code.clone(),
                light_rail: *light_rail,
                direction: if *direction == 1 { 2 } else { 1 },
            }),
            RouteSelection::Tram { direction } => Some(RouteSelection::Tram {
                direction: match direction {
                    tram::Direction::Eastbound => tram::Direction::Westbound,
                    tram::Direction::Westbound => tram::Direction::Eastbound,
                },
            }),
            RouteSelection::Ferry { .. } => None,
        };
        dir_page_target.set(target);
    }));
    use_future(move || async move {
        let mut evaluation = document::eval(
            r#"
                window.__hkWrcDepth = (el) => {
                    const width = Math.max(el.clientWidth, 1);
                    Array.from(el.children).forEach((page, index) => {
                        const card = page.querySelector?.(".wrc-card");
                        if (!card) return;
                        const distance = Math.min(Math.abs(index * width - el.scrollLeft) / width, 1);
                        card.style.opacity = String(1 - distance * 0.24);
                        card.style.transform = `scale(${1 - distance * 0.035})`;
                    });
                };
                if (!window.__hkDirPagerBound) {
                    window.__hkDirPagerBound = true;
                    document.addEventListener("scroll", (event) => {
                        const el = event.target;
                        if (!el.matches?.(".wrc-scroll")) return;
                        window.__hkWrcDepth?.(el);
                        const width = Math.max(el.clientWidth, 1);
                        window.clearTimeout(el.hkDirSettle);
                        el.hkDirSettle = window.setTimeout(() => {
                            // Only commit a direction swipe after scrolling
                            // settles; switching mid-drag can reverse the
                            // direction while the finger/mouse is still moving
                            // the same way.
                            const position = el.scrollLeft / width;
                            const index = Math.min(
                                Math.max(el.children.length - 1, 0),
                                Math.max(0, Math.round(position)),
                            );
                            if (el.dataset.hkDirIndex !== String(index)) {
                                el.dataset.hkDirIndex = String(index);
                                const active = Number(el.dataset.activeIndex || 0);
                                if (index !== active) window.__hkDirPagerSend?.(index);
                            }
                        }, 120);
                    }, { capture: true, passive: true });
                }
                if (!window.__hkWrcMouseDragBound) {
                    window.__hkWrcMouseDragBound = true;
                    document.addEventListener("pointerdown", (event) => {
                        if (event.pointerType === "touch") return;
                        const el = event.target?.closest?.(".wrc-scroll");
                        if (!el) return;
                        const startX = event.clientX;
                        const startScroll = el.scrollLeft;
                        // Mandatory scroll-snap treats programmatic mouse-drag
                        // scrolling as something to correct immediately. Snap
                        // only after release so the drag can actually travel.
                        el.style.scrollSnapType = "none";
                        const move = (moveEvent) => {
                            el.scrollLeft = startScroll - (moveEvent.clientX - startX);
                        };
                        const up = () => {
                            el.style.scrollSnapType = "";
                            window.__hkWrcDepth?.(el);
                            document.removeEventListener("pointermove", move, true);
                            document.removeEventListener("pointerup", up, true);
                            document.removeEventListener("pointercancel", up, true);
                        };
                        document.addEventListener("pointermove", move, true);
                        document.addEventListener("pointerup", up, true);
                        document.addEventListener("pointercancel", up, true);
                    }, { capture: true, passive: true });
                }
                window.__hkDirPagerSend = (index) => dioxus.send({ id: String(index), kind: "dir-page" });
                await new Promise(() => {});
            "#,
        );
        while let Ok(event) = evaluation.recv::<MapEvent>().await {
            if event.kind != "dir-page" {
                continue;
            }
            if let Some(target) = dir_page_target.peek().clone() {
                haptic(Haptic::Light);
                if let Some(task) = refresh_task.write().take() {
                    task.cancel();
                }
                on_swap.call(target);
            }
        }
    });
    // Keep the pager on the active direction's page when the selection changes
    // programmatically (swap button, remount, or a different route entirely).
    let pager_route = route.clone();
    use_effect(use_reactive!(|(pager_route,)| {
        let active_page = direction_page_index(&pager_route);
        let _ = document::eval(&format!(
            "document.querySelectorAll('.wrc-scroll').forEach((el) => requestAnimationFrame(() => {{ el.scrollTo({{ left: {active_page} * el.clientWidth, behavior: 'instant' }}); window.__hkWrcDepth?.(el); }}));"
        ));
    }));
    let route_for_load = route.clone();
    let initial_stop_for_load = initial_stop.clone();
    use_effect(use_reactive!(|(route_for_load, initial_stop_for_load)| {
        let _retry = retry_stops();
        if let Some(previous) = route_load_task.write().take() {
            previous.cancel();
        }
        if let Some(previous) = refresh_task.write().take() {
            previous.cancel();
        }
        route_stops_selection.set(None);
        route_stops.set(None);
        eta_rows.set(None);
        interchanges.set(Vec::new());
        selected_stop.set(None);
        earlier_expanded.set(false);
        let route = route_for_load.clone();
        let initial_stop = initial_stop_for_load.clone();
        let mut route_stops = route_stops;
        let mut selected_stop = selected_stop;
        let mut select_initial_stop = move |stops: &[RouteStop]| {
            selected_stop.set(
                initial_stop
                    .as_deref()
                    .filter(|id| stops.iter().any(|stop| stop.id == *id))
                    .map(str::to_owned)
                    .or_else(|| nearest_stop_id(stops, location).map(str::to_owned))
                    .or_else(|| stops.first().map(|stop| stop.id.clone())),
            );
        };
        let task = spawn(async move {
            wait_for_navigation_paint().await;
            let result = match bundled_route_stops(&route) {
                Some(stops) => Ok(stops),
                None => match load_route_stops(&route).await {
                    Ok(stops) if stops.is_empty() => Err(text(lang, Text::NoRouteStops).to_owned()),
                    result => result,
                },
            };
            if let Ok(stops) = &result {
                select_initial_stop(stops);
            }
            route_stops_selection.set(Some(route.clone()));
            route_stops.set(Some(result));
        });
        route_load_task.set(Some(task));
    }));

    let mut map_task = use_signal(|| None::<Task>);
    let initial_location = use_hook(|| location);
    let initial_stop_for_map = initial_stop.clone();
    let mut projected_map_stops = use_signal(Vec::<super::map::MapStop>::new);
    let route_colour = route.colour().to_owned();
    let is_tram = matches!(route, RouteSelection::Tram { .. });
    let route_for_map = route.clone();
    use_effect(use_reactive!(|(
        route_for_map,
        route_colour,
        lang,
        initial_stop_for_map,
        returns_to_search,
        route_stops,
        route_stops_selection,
    )| {
        if let Some(previous) = map_task.write().take() {
            previous.cancel();
        }
        if route_stops_selection().as_ref() != Some(&route_for_map) {
            projected_map_stops.set(Vec::new());
            map::clear();
            return;
        }
        match route_stops() {
            Some(Ok(stops)) => {
                let map_stops = stops
                    .iter()
                    .filter_map(|stop| {
                        Some(super::map::MapStop {
                            id: stop.id.clone(),
                            name: stop.name(lang).into_owned(),
                            lat: stop.lat?,
                            lon: stop.lon?,
                            distance_along: None,
                        })
                    })
                    .collect::<Vec<_>>();
                map::set_stops(&map_stops);
                projected_map_stops.set(map_stops.clone());
                let focus = map::route_focus(
                    &map_stops,
                    initial_stop_for_map.as_deref(),
                    initial_location,
                );

                let fallback = map_stops
                    .iter()
                    .map(|stop| [stop.lon, stop.lat])
                    .collect::<Vec<_>>();
                if matches!(route_for_map, RouteSelection::Tram { .. }) {
                    map::set_track(tram::track(), &route_colour);
                }
                map::fit_route(&fallback, focus);
                let first_stop = map_stops.first().map(|stop| (stop.lat, stop.lon));
                let route = route_for_map.clone();
                let colour = route_colour.clone();
                let mut projected_map_stops = projected_map_stops;
                if returns_to_search && !is_tram {
                    map::set_route(&fallback, &colour, true);
                }
                let task = spawn(async move {
                    if returns_to_search {
                        let _ = document::eval(
                            r#"const route = document.querySelector(".route-detail");
                                const entrance = route?.getAnimations?.().find(animation =>
                                    animation.id === "route-entry-adopted" ||
                                    ["morph-open", "screen-push-in", "route-column-in"].includes(animation.animationName)
                                );
                                if (entrance) await Promise.race([
                                    entrance.finished.catch(() => {}),
                                    new Promise((resolve) => setTimeout(resolve, 700)),
                                ]);
                                return true;"#,
                        )
                        .join::<bool>()
                        .await;
                    }
                    let bundled_route = match &route {
                        RouteSelection::Bus(bus) => {
                            let operator = match bus.company {
                                BusCompany::Kmb => "kmb",
                                BusCompany::Ctb => "ctb",
                            };
                            api::shape::bundled_route(
                                operator,
                                &bus.route,
                                bus_direction_code(&bus.direction),
                                &bus.service_type,
                            )
                        }
                        RouteSelection::Gmb { choice, .. } => api::shape::bundled_route(
                            "gmb",
                            &choice.route_id,
                            &choice.route_seq,
                            "",
                        ),
                        RouteSelection::Rail {
                            code,
                            light_rail: true,
                            direction,
                        } => {
                            let bound = direction.to_string();
                            api::shape::bundled_route("lrt", code, &bound, "")
                        }
                        RouteSelection::Rail { .. } | RouteSelection::Tram { .. } | RouteSelection::Ferry { .. } => None,
                    };
                    // Rail and trams interpolate markers on their own
                    // geometry: rail rides one track polyline per travel
                    // leg (branch stops carry a `#leg` id suffix), trams
                    // ride the bundled network already drawn by set_track.
                    match &route {
                        RouteSelection::Rail {
                            code,
                            light_rail: false,
                            direction,
                        } => {
                            if let Some((lines, markers)) =
                                rail_marker_geometry(code, *direction, &map_stops)
                            {
                                let track: Vec<Vec<[f64; 2]>> = lines
                                    .iter()
                                    .map(|line| line.iter().map(|&(lat, lon)| [lon, lat]).collect())
                                    .collect();
                                map::set_track(&track, &colour);
                                projected_map_stops.set(markers);
                            } else {
                                map::set_route(&fallback, &colour, true);
                            }
                            return;
                        }
                        RouteSelection::Tram { direction } => {
                            // Draw the direction's own track, not the whole
                            // network: the flattened route is also the marker
                            // interpolation space, and the unordered bundled
                            // pieces would send trams through unrelated
                            // fragments.
                            let (path, mut markers) = tram_route_geometry(&map_stops);
                            let mut track: Vec<Vec<[f64; 2]>> =
                                vec![path.iter().map(|&(lat, lon)| [lon, lat]).collect()];
                            // Both bounds ride the same map: the opposite
                            // direction's track becomes the second drawn
                            // part and its marker stops carry the "#1" leg
                            // suffix, matching the "eta" channel sets. The
                            // JS flattens the MultiLineString into
                            // path + junction chord + other path, so the
                            // along offsets shift by that prefix length.
                            let other = match direction {
                                tram::Direction::Eastbound => tram::Direction::Westbound,
                                tram::Direction::Westbound => tram::Direction::Eastbound,
                            };
                            if let Some(other_stops) =
                                bundled_route_stops(&RouteSelection::Tram { direction: other })
                            {
                                let other_map_stops: Vec<super::map::MapStop> = other_stops
                                    .iter()
                                    .filter_map(|stop| {
                                        Some(super::map::MapStop {
                                            id: stop.id.clone(),
                                            name: stop.name(lang).into_owned(),
                                            lat: stop.lat?,
                                            lon: stop.lon?,
                                            distance_along: None,
                                        })
                                    })
                                    .collect();
                                let (other_path, other_markers) =
                                    tram_route_geometry(&other_map_stops);
                                if let (Some(&tail), Some(&head)) =
                                    (path.last(), other_path.first())
                                {
                                    let base = api::shape::cumulative_distances(&path)
                                        .last()
                                        .copied()
                                        .unwrap_or(0.0)
                                        + api::shape::haversine_m(tail, head);
                                    track.push(
                                        other_path.iter().map(|&(lat, lon)| [lon, lat]).collect(),
                                    );
                                    for mut marker in other_markers {
                                        marker.id = format!("{}#1", marker.id);
                                        marker.distance_along =
                                            marker.distance_along.map(|d| d + base);
                                        markers.push(marker);
                                    }
                                }
                            }
                            map::set_track(&track, &colour);
                            projected_map_stops.set(markers);
                            return;
                        }
                        _ => {}
                    }
                    let (shape, preprojected, provisional) = match bundled_route {
                        Some(data)
                            if !api::shape::packed_stops_match(
                                map_stops.iter().map(|stop| (stop.lat, stop.lon)),
                                &data.projected_stops,
                            ) =>
                        {
                            (None, None, true)
                        }
                        Some(data) if data.points.len() >= 2 => (
                            Some(data.points),
                            Some(data.projected_stops),
                            data.stop_to_stop_fallback,
                        ),
                        _ => {
                            let fetched = match &route {
                                RouteSelection::Bus(bus) => {
                                    let operator = match bus.company {
                                        BusCompany::Kmb => "kmb",
                                        BusCompany::Ctb => "ctb",
                                    };
                                    let bound = bus_direction_code(&bus.direction);
                                    api::shape::route_shape(operator, &bus.route, bound, first_stop)
                                        .await
                                        .ok()
                                        .filter(|shape| shape.len() >= 2)
                                }
                                RouteSelection::Gmb { choice, .. } => {
                                    let stop_id = |index: usize| {
                                        map_stops.get(index).and_then(|stop| stop.id.parse().ok())
                                    };
                                    api::shape::gmb_route_shape(
                                        &choice.route_code,
                                        &choice.route_seq,
                                        first_stop,
                                        stop_id(0),
                                        stop_id(map_stops.len().saturating_sub(1)),
                                    )
                                    .await
                                    .ok()
                                    .filter(|shape| shape.len() >= 2)
                                }
                                RouteSelection::Rail { .. } | RouteSelection::Tram { .. } | RouteSelection::Ferry { .. } => None,
                            };
                            (fetched, None, false)
                        }
                    };
                    let Some(shape) = shape else {
                        map::set_route(&fallback, &colour, true);
                        return;
                    };
                    let coordinates = shape
                        .iter()
                        .map(|(lat, lon)| [*lon, *lat])
                        .collect::<Vec<_>>();
                    let mut map_stops = map_stops;
                    if let Some(projected) = preprojected {
                        for (stop, (distance, lat, lon)) in
                            map_stops.iter_mut().zip(projected.into_iter())
                        {
                            stop.distance_along = Some(distance);
                            stop.lat = lat;
                            stop.lon = lon;
                        }
                    } else {
                        let distances = api::shape::cumulative_distances(&shape);
                        let stop_coordinates = map_stops
                            .iter()
                            .map(|stop| (stop.lat, stop.lon))
                            .collect::<Vec<_>>();
                        for (stop, distance) in
                            map_stops
                                .iter_mut()
                                .zip(api::shape::project_stops_onto_shape(
                                    &shape,
                                    &distances,
                                    &stop_coordinates,
                                ))
                        {
                            stop.distance_along = Some(distance);
                            (stop.lat, stop.lon) =
                                api::shape::point_at_distance(&shape, &distances, distance);
                        }
                    }
                    map::set_route_stops_fit(&coordinates, &colour, &map_stops, focus, provisional);
                    projected_map_stops.set(map_stops);
                });
                map_task.set(Some(task));
            }
            _ => {
                projected_map_stops.set(Vec::new());
                map::clear();
            }
        }
    }));

    let route_for_live_buses = route.clone();
    let mut eta_live_task = use_signal(|| None::<Task>);
    use_drop(move || {
        // Kill the inferred-vehicle loop and the shape loader first — a
        // stale set_gmb_vehicles/set_route arriving after the map is
        // cleared would resurrect liveConfig and paint markers against
        // whatever geometry (or none) is on screen.
        if let Some(task) = eta_live_task.write().take() {
            task.cancel();
        }
        if let Some(task) = map_task.write().take() {
            task.cancel();
        }
        map::set_live_buses("", "", &[], &[], &[], "");
    });
    use_effect(use_reactive!(|(
        route_for_live_buses,
        route_stops,
        projected_map_stops,
        app_foreground,
    )| {
        if let Some(previous) = eta_live_task.write().take() {
            previous.cancel();
        }
        if !app_foreground {
            map::set_live_buses("", "", &[], &[], &[], "");
            return;
        }
        let mut stops = projected_map_stops();
        let selection = route_for_live_buses;
        // Partner sockets and partner-inferred vehicles report the partner's
        // own stop ids — include those stops (unprojected) so their markers
        // interpolate onto the drawn line instead of indexing the wrong list.
        if let RouteSelection::Bus(bus) = &selection {
            if bus.joint {
                if let Some((other, other_bound)) = joint_counterpart(bus) {
                    let other_operator = if other == "kmb" {
                        api::catalog::Operator::Kmb
                    } else {
                        api::catalog::Operator::Ctb
                    };
                    if let Some(partner) =
                        api::catalog::route_stops(other_operator, &bus.route, other_bound, "1")
                    {
                        stops.extend(partner.map(|(_, stop)| super::map::MapStop {
                            id: stop.id.clone(),
                            name:
                                i18n::display_name(lang, &stop.name_tc, &stop.name_en).into_owned(),
                            lat: stop.lat,
                            lon: stop.lon,
                            distance_along: None,
                        }));
                    }
                }
            }
        }
        let pref = LIVE_PREF();
        let live_direction = match &selection {
            RouteSelection::Bus(bus) => bus_direction_code(&bus.direction),
            _ => "",
        };
        match &selection {
            RouteSelection::Bus(bus) => {
                let agency = match bus.company {
                    BusCompany::Kmb => "kmb",
                    BusCompany::Ctb => "ctb",
                };
                let direction = live_direction;
                let (mut agencies, mut bounds) = (vec![agency], vec![(agency, direction)]);
                if bus.joint {
                    if let Some((other, other_bound)) = joint_counterpart(bus) {
                        agencies.push(other);
                        bounds.push((other, other_bound));
                    }
                }
                if matches!(pref, Some(LiveSource::Eta)) {
                    agencies.clear();
                }
                map::set_live_buses(&bus.route, direction, &agencies, &stops, &bounds, "bus");
            }
            RouteSelection::Gmb { .. } => {
                map::set_live_buses(selection.route(), "", &[], &stops, &[], "gmb")
            }
            RouteSelection::Rail { .. } | RouteSelection::Tram { .. } => {
                // Rail and trams run on ranked-ETA inference only — register
                // a live session like GMB so set_gmb_vehicles accepts pushes.
                let kind = if matches!(selection, RouteSelection::Tram { .. }) {
                    "tram"
                } else {
                    "rail"
                };
                map::set_live_buses(selection.route(), "", &[], &stops, &[], kind)
            }
            RouteSelection::Ferry { .. } => {}
        }
        // Light rail has no ranked-ETA inference yet — every other selection
        // (including metro lines and trams) runs the position loop.
        if matches!(
            selection,
            RouteSelection::Rail {
                light_rail: true,
                ..
            }
        ) {
            return;
        }
        if let Some(Ok(route_stops)) = route_stops() {
            let selection = selection.clone();
            let colour = selection.colour().to_owned();
            let label = selection.route().to_owned();
            if matches!(pref, Some(LiveSource::Wheels)) {
                // Forced to the tracker feed — wipe any inferred markers and
                // don't run the ETA inference loop at all.
                map::set_gmb_vehicles(&label, live_direction, &stops, &[], &colour);
                return;
            }
            let task = spawn(async move {
                // The previous poll's inference, kept per arrival set so a
                // vehicle's id can follow it over stop boundaries instead of
                // every refresh redrawing every marker. Memory only.
                let mut previous: Vec<Vec<gmb::EstimatedVehicle>> = Vec::new();
                loop {
                    let now = chrono::Utc::now().timestamp();
                    let mut vehicles: Vec<(usize, gmb::EstimatedVehicle)> = Vec::new();
                    let mut next_previous = Vec::new();
                    for (index, set) in inferred_arrivals(&selection, &route_stops)
                        .await
                        .into_iter()
                        .enumerate()
                    {
                        let previous_set = previous.get(index).map(Vec::as_slice).unwrap_or(&[]);
                        let inferred = match &set {
                            InferredSet::Eta(set) => gmb::infer_vehicles(
                                &set.stops,
                                now,
                                previous_set,
                                &set.segment_metres,
                                &set.segment_secs,
                            ),
                            InferredSet::Ranked {
                                stops,
                                segment_metres,
                                segment_secs,
                            } => gmb::infer_ranked_vehicles(
                                stops,
                                now,
                                previous_set,
                                segment_metres,
                                segment_secs,
                            ),
                        };
                        vehicles.extend(inferred.iter().cloned().map(|v| (index, v)));
                        next_previous.push(inferred);
                    }
                    previous = next_previous;
                    // Rail legs share the trunk: a train on the shared
                    // section is inferred once per leg — collapse projections
                    // that name the same stop pair with the same arrival
                    // (on raw ids, before the leg suffix is applied below).
                    vehicles.sort_by(|left, right| {
                        left.1
                            .predicted_arrival_at_next_stop
                            .cmp(&right.1.predicted_arrival_at_next_stop)
                    });
                    vehicles.dedup_by(|left, right| {
                        left.1.last_stop_id == right.1.last_stop_id
                            && left.1.next_stop_id == right.1.next_stop_id
                            && (left.1.predicted_arrival_at_next_stop
                                - right.1.predicted_arrival_at_next_stop)
                                .abs()
                                <= 30
                    });
                    // Rail branch legs and the tram's opposite direction
                    // interpolate on their own polyline: their marker stops
                    // carry a `#leg` suffix, so the vehicles do too — leg 0
                    // keeps raw ids shared with the trunk. Bus joint sets
                    // don't suffix: the partner's stops are registered
                    // under raw ids.
                    let leg_suffix = matches!(
                        selection,
                        RouteSelection::Rail { .. } | RouteSelection::Tram { .. }
                    );
                    let vehicles: Vec<gmb::EstimatedVehicle> = vehicles
                        .into_iter()
                        .map(|(index, mut vehicle)| {
                            if leg_suffix && index > 0 {
                                let suffix = format!("#{index}");
                                vehicle.id.push_str(&suffix);
                                vehicle.last_stop_id.push_str(&suffix);
                                vehicle.next_stop_id.push_str(&suffix);
                            }
                            vehicle
                        })
                        .collect();
                    map::set_gmb_vehicles(&label, live_direction, &stops, &vehicles, &colour);
                    Delay::new(Duration::from_secs(30)).await;
                }
            });
            eta_live_task.set(Some(task));
        }
    }));

    let route_for_refresh = route.clone();
    use_effect(use_reactive!(|(route_for_refresh, app_foreground)| {
        let loaded_stops = route_stops();
        let selected_id = selected_stop();
        if let Some(previous) = refresh_task.write().take() {
            previous.cancel();
        }
        if !app_foreground {
            retry_eta.set(None);
            return;
        }
        retry_eta.set(None);
        map::select_stop(selected_id.as_deref());
        let Some(Ok(stops)) = loaded_stops else {
            eta_rows.set(None);
            interchanges.set(Vec::new());
            return;
        };
        let Some(stop) = selected_id
            .as_deref()
            .and_then(|id| stops.iter().find(|stop| stop.id == id))
            .cloned()
        else {
            eta_rows.set(Some(Ok(Vec::new())));
            interchanges.set(Vec::new());
            return;
        };
        let route = route_for_refresh.clone();
        let mut eta_rows = eta_rows;
        let mut interchanges = interchanges;
        eta_rows.set(None);
        interchanges.set(Vec::new());
        let task = spawn(async move {
            let load_interchanges = async {
                if let RouteSelection::Bus(BusRoute {
                    company: BusCompany::Kmb,
                    route,
                    ..
                }) = &route
                {
                    let mut items = kmb::stop_etas(&stop.id).await.unwrap_or_default();
                    let mut seen = HashSet::new();
                    items.retain(|item| item.route != *route && seen.insert(item.route.clone()));
                    interchanges.set(items);
                }
            };
            let refresh_etas = async {
                let interval = Duration::from_secs(30);
                let mut retry_delay = Duration::from_secs(5);
                loop {
                    match fetch_route_etas(&route, &stop, lang).await {
                        Ok(rows) => {
                            retry_delay = Duration::from_secs(5);
                            eta_rows.set(Some(Ok(rows)));
                            Delay::new(interval).await;
                        }
                        Err(_) => {
                            let (retry, requested) = oneshot::channel();
                            retry_eta.set(Some(retry));
                            eta_rows.set(Some(Err(())));
                            let _ = future::select(requested, Delay::new(retry_delay)).await;
                            retry_eta.set(None);
                            eta_rows.set(None);
                            retry_delay = (retry_delay + Duration::from_secs(5)).min(interval);
                        }
                    }
                }
            };
            futures::join!(refresh_etas, load_interchanges);
        });
        refresh_task.set(Some(task));
    }));

    let loaded_stops = route_stops();
    let stops = loaded_stops
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let selected_id = selected_stop();
    let active_stop = selected_id
        .as_deref()
        .and_then(|id| stops.iter().find(|stop| stop.id == id))
        .cloned();
    let favorite_candidate = active_stop
        .as_ref()
        .and_then(|stop| route_favourite(&route, stop));
    let is_favourite = favorite_candidate
        .as_ref()
        .is_some_and(|item| store::contains(&favourites(), item));

    // At a tram terminus the API returns the same departures for both
    // bounds, so a 往X title can lie — show 總站出發 instead. A stop that is
    // first or last in one bound's track order is a terminus in both.
    let tram_terminus = is_tram
        && active_stop.as_ref().is_some_and(|stop| {
            stops.first().map(|s| s.id.as_str()) == Some(stop.id.as_str())
                || stops.last().map(|s| s.id.as_str()) == Some(stop.id.as_str())
        });

    let active_page_index = direction_page_index(&route);
    // 正常班次/特別班次 picker only makes sense when alternatives span more
    // than one GMB variant — plain two-direction routes use 對頭線.
    let gmb_multi_variant = match &route {
        RouteSelection::Gmb {
            choice,
            alternatives,
        } => alternatives
            .iter()
            .any(|item| item.route_id != choice.route_id),
        _ => false,
    };
    let mut seen_variant_ids = std::collections::HashSet::new();
    let gmb_variant_targets = match &route {
        RouteSelection::Gmb {
            choice,
            alternatives,
        } if gmb_multi_variant => alternatives
            .iter()
            .filter(|item| item.route_id != choice.route_id)
            .filter(|item| seen_variant_ids.insert(item.route_id.clone()))
            .filter_map(|item| {
                gmb_variant_choice(&item.route_id, choice, alternatives)
                    .map(|target| (item.route_id.clone(), target))
            })
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    #[allow(unused_variables)]
    let route_card_key = match &route {
        RouteSelection::Bus(bus) => format!(
            "bus-{:?}-{}-{}-{}",
            bus.company, bus.route, bus.direction, bus.service_type
        ),
        RouteSelection::Gmb { choice, .. } => {
            format!("gmb-{}-{}", choice.route_id, choice.route_seq)
        }
        RouteSelection::Rail {
            code,
            light_rail,
            direction,
        } => format!("rail-{code}-{light_rail}-{direction}"),
        RouteSelection::Tram { direction } => format!("tram-{direction:?}"),
        RouteSelection::Ferry { route_id, .. } => format!("ferry-{route_id}"),
    };
    let eta_data = eta_rows();
    let _has_eta_rows = eta_data
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|rows| !rows.is_empty());
    let selected_clock = eta_data
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|rows| rows.first())
        .map(|eta| eta.clock.clone())
        .unwrap_or_default();
    let base_minutes = eta_data
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|rows| rows.first())
        .and_then(|eta| eta.minutes);
    let pin_stop_name = active_stop
        .as_ref()
        .map(|stop| stop.name(lang).into_owned());
    let pin_rows = eta_data.clone();
    let pin_target = pin_rows
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|rows| pin_eta_candidate(rows, chrono::Utc::now().timestamp_millis()));
    let pin_is_tram = matches!(&route, RouteSelection::Tram { .. });
    let pin_route_label = route.route_display(lang).to_string();
    let floating_route_label = route.route_display(lang).into_owned();
    let floating_route_len = floating_route_label.chars().count();
    let floating_route_class = if floating_route_len > 7 {
        "wrc-route-number long"
    } else if floating_route_len > 4 {
        "wrc-route-number medium"
    } else {
        "wrc-route-number"
    };
    let floating_route_style = if matches!(&route, RouteSelection::Bus(bus) if bus.joint) {
        JOINT_ROUTE_NUMBER_STYLE.to_owned()
    } else {
        format!("color: {};", route.colour())
    };
    let pin_destination = route.destination(lang).to_string();
    let interchange_rows = interchanges();
    let selected_index = selected_id
        .as_deref()
        .and_then(|id| stops.iter().position(|stop| stop.id == id));
    let (pace, dwell) = match &route {
        // Urban metro averages ~40km/h between stations once acceleration
        // is priced in, with dwells well under a minute; light rail runs
        // street-tram speeds with short stops.
        RouteSelection::Rail { light_rail: true, .. } => (7.0, 30.0),
        RouteSelection::Rail { .. } => (11.0, 35.0),
        _ => (BUS_METRES_PER_SECOND, STOP_DWELL_SECONDS),
    };
    let offsets = selected_index
        .map(|index| stop_offsets_at_pace(&stops, index, pace, dwell))
        .unwrap_or_default();
    let render_stop = {
        let selected_id = selected_id.clone();
        let selected_clock = selected_clock.clone();
        move |index: usize, stop: &RouteStop| -> Element {
            let stop_id = stop.id.clone();
            let selected = selected_id.as_deref() == Some(stop_id.as_str());
            let passed = selected_index.is_some_and(|current| index < current);
            // Connector gradient: the line stays semi-transparent over the
            // passed section (fading in gently from the route's origin),
            // ramps up through the selected stop, and holds full route
            // colour for the stops ahead. Passed rows render at 45%
            // opacity, so their colour stops are pre-compensated to land
            // at the same effective mix.
            let (line_a, line_b) = match selected_index {
                Some(current) if index < current => {
                    let steps = current as f64;
                    let a = (15.0 + 29.0 * index as f64 / steps) / 0.45;
                    let b = (15.0 + 29.0 * (index + 1) as f64 / steps) / 0.45;
                    (a.min(100.0), b.min(100.0))
                }
                Some(current) if index == current => (44.0, 100.0),
                Some(current) if index > current => (100.0, 100.0),
                _ => (44.0, 44.0),
            };
            let offset_clock = offsets
                .get(index)
                .copied()
                .flatten()
                .and_then(|offset| base_minutes.map(|base| clock_from_minutes(base + offset)));
            rsx! {
                RouteTimelineStop {
                    key: "{stop.sequence}-{stop.id}",
                    stop: stop.clone(),
                    lang,
                    is_tram,
                    selected,
                    passed,
                    line_a,
                    line_b,
                    selected_clock: if selected { selected_clock.clone() } else { String::new() },
                    offset_clock,
                    interchange_rows: if selected { interchange_rows.clone() } else { Vec::new() },
                    selected_stop,
                    stop_history,
                }
            }
        }
    };
    rsx! {
        button {
            class: "map-tool close",
            aria_label: "{text(lang, Text::Close)}",
            onclick: move |_| {
                if let Some(task) = refresh_task.write().take() {
                    task.cancel();
                }
                if let Some(task) = route_load_task.write().take() {
                    task.cancel();
                }
                on_close.call(());
            },
            CloseIcon {}
        }
        div { class: "route-map-tools",
            button {
                class: if PINNED_DEPARTURE() { "map-tool saved" } else { "map-tool" },
                aria_label: if PINNED_DEPARTURE() { "{text(lang, Text::UnpinDeparture)}" } else { "{text(lang, Text::PinDeparture)}" },
                disabled: !PINNED_DEPARTURE() && pin_target.is_none(),
                onclick: move |_| {
                    haptic(Haptic::Medium);
                    if PINNED_DEPARTURE() {
                        *PINNED_DEPARTURE.write() = false;
                        let _ = document::eval("window.HkAndroid?.unpinRoute?.();");
                    } else if let Some(stop_name) = pin_stop_name.clone() {
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        let click_target = pin_rows
                            .as_ref()
                            .and_then(|result| result.as_ref().ok())
                            .and_then(|rows| pin_eta_candidate(rows, now_ms));
                        let Some((minutes, departure_epoch_ms, short_destination)) = click_target else {
                            return;
                        };
                        let wait_ms = departure_wait_ms(minutes, departure_epoch_ms, now_ms);
                        let destination = if pin_is_tram {
                            short_destination.unwrap_or_else(|| pin_destination.clone())
                        } else {
                            pin_destination.clone()
                        };
                        let payload = serde_json::json!({
                            "route": pin_route_label,
                            "destination": destination,
                            "stop": stop_name,
                            "departureEpochMs": now_ms + wait_ms,
                            "windowMs": wait_ms,
                            "lang": match lang {
                                Lang::En => "en",
                                Lang::ZhHk => "zh",
                            },
                        });
                        let script = format!(
                            "if (typeof window.HkAndroid?.pinRoute === 'function') {{ window.HkAndroid.pinRoute(JSON.stringify({payload})); window.dispatchEvent(new Event('hk-pin-started')); }} else {{ window.dispatchEvent(new Event('hk-unpinned')); }}"
                        );
                        let _ = document::eval(&script);
                    }
                },
                AssetMaskIcon { src: asset!("/assets/icons/pin.svg").to_string() }
            }
            button {
                class: if is_favourite { "map-tool saved" } else { "map-tool" },
                aria_label: "{text(lang, Text::SaveThisStop)}",
                disabled: favorite_candidate.is_none(),
                onclick: move |_| {
                    if let Some(candidate) = favorite_candidate.clone() {
                        toggle_favourite(favourites, candidate);
                    }
                },
                BookmarkIcon {}
            }
            button {
                class: "map-tool locate",
                aria_label: "{text(lang, Text::Relocate)}",
                onclick: move |_| {
                    haptic(Haptic::Medium);
                    *LOCATE_RECENTER_UNTIL.write() =
                        Some(Instant::now() + Duration::from_secs(10));
                    request_device_location();
                    map::recenter();
                },
                LocateIcon {}
            }
        }
        section {
            class: "route-detail",
            "data-draggable-sheet": "route",
            "data-back-step": (!stop_history().is_empty()).then_some(""),
            "data-return-to-search": returns_to_search.then_some(""),
            div {
                class: if matches!(&route, RouteSelection::Bus(bus) if bus.joint) { "route-map-label joint" } else { "route-map-label" },
                style: "--route-color: {route.colour()};",
                div { class: "route-operator-logos",
                    if matches!(&route, RouteSelection::Bus(bus) if bus.joint) {
                        img {
                            class: "route-operator-logo",
                            src: asset!("/assets/logos/kmb.svg"),
                            alt: "KMB",
                        }
                        img {
                            class: "route-operator-logo",
                            src: asset!("/assets/logos/ctb.svg"),
                            alt: "Citybus",
                        }
                    } else if route.operator() == "KMB" {
                        img {
                            class: "route-operator-logo",
                            src: asset!("/assets/logos/kmb.svg"),
                            alt: "KMB",
                        }
                    } else if route.operator() == "CTB" {
                        img {
                            class: "route-operator-logo",
                            src: asset!("/assets/logos/ctb.svg"),
                            alt: "Citybus",
                        }
                    } else {
                        span {
                            class: "route-wordmark",
                            style: "color: {route.colour()};",
                            "{route.operator_display(lang)}"
                        }
                    }
                }
                strong {
                    class: "route-map-label-number",
                    style: if matches!(&route, RouteSelection::Bus(bus) if bus.joint) {
                        JOINT_ROUTE_NUMBER_STYLE.to_owned()
                    } else {
                        format!("color: {};", route.colour())
                    },
                    "{route.route_display(lang)}"
                }
                strong { class: "{floating_route_class}", style: "{floating_route_style}", "{floating_route_label}" }
            }
            if matches!(route, RouteSelection::Bus(_) | RouteSelection::Gmb { .. }) {
                div {
                    class: "live-source-chip",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape && source_menu() == MotionPresence::Open {
                            event.prevent_default();
                            dismiss_source_menu();
                        }
                    },
                    if source_menu() == MotionPresence::Open {
                        div {
                            class: "live-source-backdrop",
                            onclick: move |_| dismiss_source_menu(),
                        }
                    }
                    if source_menu() != MotionPresence::Closed {
                        div { class: "live-source-menu", role: "listbox",
                            for (value, label) in [
                                (None, text(lang, Text::AutoSource)),
                                (Some(LiveSource::Wheels), "Wheels"),
                                (Some(LiveSource::Eta), "ETA"),
                            ] {
                                button {
                                    class: if value == LIVE_PREF() {
                                        "live-source-option selected"
                                    } else {
                                        "live-source-option"
                                    },
                                    role: "option",
                                    aria_selected: if value == LIVE_PREF() { "true" } else { "false" },
                                    onclick: move |event| {
                                        event.stop_propagation();
                                        *LIVE_PREF.write() = value;
                                        dismiss_source_menu();
                                    },
                                    span { "{label}" }
                                    if value == LIVE_PREF() {
                                        span { class: "live-source-check", "✓" }
                                    }
                                }
                            }
                        }
                    }
                    button {
                        class: "live-source-toggle",
                        aria_haspopup: "listbox",
                        aria_expanded: if source_menu() == MotionPresence::Open { "true" } else { "false" },
                        onclick: move |event| {
                            event.stop_propagation();
                            match source_menu() {
                                MotionPresence::Closed => source_menu.set(MotionPresence::Open),
                                MotionPresence::Open => dismiss_source_menu(),
                                MotionPresence::Closing => {}
                            }
                        },
                        span {
                            class: "live-source-value",
                            "{live_source_label(lang)}"
                        }
                        span { class: "live-source-caret" }
                    }
                }
            }
            div {
                class: if expanded() { "route-sheet timeline-expanded" } else { "route-sheet" },
                style: "--route-color: {route.colour()};",
                // The service notice only earns the popup when the open stop
                // can't offer a departure — while ETAs are flowing it is
                // just covering live data.
                if is_tram
                    && match &eta_data {
                        Some(Ok(rows)) => rows.iter().all(|eta| eta.minutes.is_none()),
                        Some(Err(())) => true,
                        None => false,
                    }
                {
                    TramNotice { lang }
                }
                div { class: "card-grip", "data-sheet-grip": "", aria_hidden: true }
                div {
                    class: if matches!(&route, RouteSelection::Bus(bus) if bus.joint) { "route-arrival-card joint" } else { "route-arrival-card" },
                    style: "--route-color: {route.colour()};",
                    div {
                        class: "wrc-scroll",
                        "data-active-index": "{active_page_index}",
                        if active_page_index == 1 {
                            if let Some(ref target) = dir_page_target() {
                                div { class: "wrc-page wrc-preview",
                                    div { class: "wrc-card",
                                        div { class: "wrc-head",
                                            DirectionArrowIcon { up: true }
                                            if tram_terminus {
                                                span { "{text(lang, Text::TerminusDepartures)}" }
                                            } else {
                                                span { {i18n::destination(lang, target.destination(lang).as_ref())} }
                                            }
                                        }
                                        div { class: "wrc-station",
                                            "{station_label(active_stop.as_ref(), is_tram, lang).unwrap_or_else(|| Cow::Borrowed(text(lang, Text::PickBoardingStop)))}"
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "wrc-page",
                            div { class: "wrc-card",
                                key: "current-{route_card_key}",
                                div { class: "wrc-head",
                                    DirectionArrowIcon { up: true }
                                    if tram_terminus {
                                        span { "{text(lang, Text::TerminusDepartures)}" }
                                    } else {
                                        span { {i18n::destination(lang, route.destination(lang).as_ref())} }
                                    }
                                }
                                div { class: "wrc-station",
                                    "{station_label(active_stop.as_ref(), is_tram, lang).unwrap_or_else(|| Cow::Borrowed(text(lang, Text::PickBoardingStop)))}"
                                }
                                match eta_data {
                                    Some(Ok(ref rows)) if rows.iter().any(|eta| eta.minutes.is_some()) => rsx! {
                                        div { class: "wrc-etas",
                                            for (key, eta) in visible_route_etas(rows) {
                                                div {
                                                    key: "{key}",
                                                    class: "wrc-eta",
                                                    span {
                                                        class: "{eta_num_class(&eta.label, eta.live, eta.minutes)}",
                                                        span { class: "eta-digits",
                                                        {
                                                            let label = eta.label.as_str();
                                                            let len = label.chars().count();
                                                            let digits = label
                                                                .chars()
                                                                .enumerate()
                                                                .map(|(i, ch)| (i, ch, len.saturating_sub(i + 1) * 30))
                                                                .collect::<Vec<_>>();
                                                            rsx! {
                                                                for (i, ch, delay) in digits {
                                                                    span {
                                                                        key: "{i}-{ch}",
                                                                        class: "eta-digit",
                                                                        style: "animation-delay: {delay}ms;",
                                                                        "{ch}"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        }
                                                    }
                                                    if !eta.clock.is_empty() {
                                                        span { class: "wrc-eta-clock", "{eta.clock}" }
                                                    }
                                                    if eta.agency.is_some() || (is_tram && !eta.live) {
                                                        div { class: "wrc-eta-tags",
                                                            if let Some(ref agency) = eta.agency {
                                                                span {
                                                                    class: if is_tram { "wrc-eta-agency tram-dest" } else { "wrc-eta-agency" },
                                                                    {match agency.as_str() {
                                                                        "KMB" => text(lang, Text::Kmb),
                                                                        "CTB" => text(lang, Text::Citybus),
                                                                        "LWB" => text(lang, Text::LongWin),
                                                                        other => other,
                                                                    }}
                                                                }
                                                            }
                                                            if is_tram && !eta.live {
                                                                span { class: "wrc-eta-agency sched", "{text(lang, Text::TramScheduled)}" }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    Some(Err(())) => rsx! {
                                        div { class: "wrc-eta-message", role: "status", {text(lang, Text::LoadingArrivals)} }
                                        button {
                                            class: "route-eta-retry",
                                            style: "position: absolute; width: 1px; height: 1px; opacity: 0; pointer-events: none;",
                                            tabindex: "-1",
                                            aria_hidden: "true",
                                            onclick: move |_| {
                                                eta_rows.set(None);
                                                if let Some(retry) = retry_eta.write().take() {
                                                    let _ = retry.send(());
                                                }
                                            },
                                            {text(lang, Text::Retry)}
                                        }
                                    },
                                    None if active_stop.is_some() => rsx! {
                                        div { class: "wrc-eta-message", role: "status", {text(lang, Text::LoadingArrivals)} }
                                    },
                                    _ => rsx! {
                                        div { class: "wrc-eta-empty", "—" }
                                    },
                                }
                            }
                        }
                        if active_page_index == 0 {
                            if let Some(ref target) = dir_page_target() {
                                div { class: "wrc-page wrc-preview",
                                    div { class: "wrc-card",
                                        div { class: "wrc-head",
                                            DirectionArrowIcon { up: true }
                                            if tram_terminus {
                                                span { "{text(lang, Text::TerminusDepartures)}" }
                                            } else {
                                                span { {i18n::destination(lang, target.destination(lang).as_ref())} }
                                            }
                                        }
                                        div { class: "wrc-station",
                                            "{station_label(active_stop.as_ref(), is_tram, lang).unwrap_or_else(|| Cow::Borrowed(text(lang, Text::PickBoardingStop)))}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // The 對頭線 switch looks the same for every mode — bus, GMB,
                // rail and tram all get the identical swap row driving the
                // same pager target instead of a mode-specific control.
                if let Some(swap_target) = dir_page_target() {
                    div { class: "route-swap-row",
                        button {
                            class: "route-swap",
                            onclick: move |_| {
                                haptic(Haptic::Light);
                                if let Some(task) = refresh_task.write().take() {
                                    task.cancel();
                                }
                                on_swap.call(swap_target.clone());
                            },
                            DirectionSwapIcon {}
                            span { "{text(lang, Text::OppositeDirection)}" }
                        }
                        div { class: "route-direction-dots", aria_hidden: true,
                            span { class: if active_page_index == 0 { "active" } else { "" } }
                            span { class: if active_page_index == 1 { "active" } else { "" } }
                        }
                    }
                }
                // Invisible bridge element: sheet-drag.js clicks this to keep
                // `expanded` in sync with gesture-driven sheet snaps. The
                // route sheet no longer shows a manual toggle — swiping up
                // expands it like Wheels/Maps bottom sheets.
                button {
                    class: "timeline-toggle",
                    "data-sheet-action": "",
                    aria_expanded: expanded(),
                    hidden: true,
                    onclick: move |_| {
                        if expanded() {
                            haptic(Haptic::Soft);
                        }
                        expanded.toggle();
                    },
                }
                // Variant picker (正常班次/特別班次) — only when the route
                // actually has more than one service variant. A plain
                // two-direction GMB route switches via 對頭線 like a bus.
                if let RouteSelection::Gmb { alternatives, .. } = &route {
                    if gmb_multi_variant {
                        div { class: "gmb-direction-options",
                            for (variant_id, target) in gmb_variant_targets.iter() {
                                {
                                    let selection = RouteSelection::Gmb {
                                        choice: target.clone(),
                                        alternatives: alternatives.clone(),
                                    };
                                    rsx! {
                                        button {
                                            key: "variant-{variant_id}-{target.route_seq}",
                                            onclick: move |_| {
                                                if let Some(task) = refresh_task.write().take() {
                                                    task.cancel();
                                                }
                                                haptic(Haptic::Light);
                                                on_swap.call(selection.clone());
                                            },
                                            "{i18n::gmb_alternative(lang, &i18n::gmb_variant_description(lang, &target.description), &i18n::display_name(lang, &target.destination, &target.destination_en))}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: if expanded() { "route-timeline expanded" } else { "route-timeline" },
                    match loaded_stops {
                        Some(Ok(ref route_stops)) => rsx! {
                            if selected_index.is_some_and(|current| current > 0) {
                                // Earlier stops fold into a dropdown so a route
                                // opened mid-way shows only what's ahead.
                                button {
                                    class: "timeline-earlier-toggle",
                                    aria_expanded: earlier_expanded(),
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        earlier_expanded.toggle();
                                    },
                                    AssetMaskIcon { src: asset!("/assets/icons/chevron-down.svg").to_string() }
                                    if earlier_expanded() {
                                        {text(lang, Text::CollapseRoute)}
                                    } else {
                                        {text(lang, Text::FullRoute)}
                                    }
                                    span { class: "timeline-earlier-count", "{selected_index.unwrap_or(0)}" }
                                }
                                div { class: if earlier_expanded() { "timeline-earlier open" } else { "timeline-earlier" },
                                    div { class: "timeline-earlier-in",
                                        // Earlier stops stay mounted while collapsed: unmounting them
                                        // on close made the rows vanish instantly and left an empty
                                        // box shrinking behind them. visibility:hidden in the
                                        // collapsed state keeps them out of hit-testing, keyboard
                                        // and the a11y tree.
                                        for (index, stop) in route_stops.iter().enumerate().take(selected_index.unwrap_or(0)) {
                                            {render_stop(index, stop)}
                                        }
                                    }
                                }
                            }
                            for (index, stop) in route_stops.iter().enumerate().skip(selected_index.unwrap_or(0)).take(timeline_limit()) {
                                {render_stop(index, stop)}
                            }
                        },
                        Some(Err(ref error)) => rsx! {
                            div { class: "empty-results",
                                "{error}"
                                button { class: "gmb-retry", onclick: move |_| retry_stops += 1, "{text(lang, Text::Retry)}" }
                            }
                        },
                        None => rsx! { div { class: "search-loading", "{text(lang, Text::LoadingRoute)}" } },
                    }
                }
            }
        }
    }
}

fn open_gmb_route(
    summary: gmb::RouteSummary,
    details: Signal<GmbDetailCache>,
    loading: Signal<HashSet<GmbKey>>,
    on_open: EventHandler<RouteSelection>,
) {
    let key = (summary.region.clone(), summary.route_code.clone());
    if let Some(Ok(variants)) = details.peek().get(&key).cloned() {
        emit_gmb_selection(&summary, &variants, on_open);
        return;
    }

    if !loading.peek().contains(&key) {
        fetch_gmb_route(summary, details, loading, on_open);
    }
}

fn fetch_gmb_route(
    summary: gmb::RouteSummary,
    mut details: Signal<GmbDetailCache>,
    mut loading: Signal<HashSet<GmbKey>>,
    on_open: EventHandler<RouteSelection>,
) {
    let key = (summary.region.clone(), summary.route_code.clone());
    loading.write().insert(key.clone());
    spawn(async move {
        let result = gmb::route(&summary.region, &summary.route_code).await;
        details.write().insert(key.clone(), result.clone());
        loading.write().remove(&key);
        if let Ok(variants) = result {
            emit_gmb_selection(&summary, &variants, on_open);
        }
    });
}

fn emit_gmb_selection(
    summary: &gmb::RouteSummary,
    variants: &[gmb::RouteVariant],
    on_open: EventHandler<RouteSelection>,
) {
    let options = gmb_options(summary, variants);
    if let Some(choice) = options.first().cloned() {
        on_open.call(RouteSelection::Gmb {
            choice,
            alternatives: options,
        });
    }
}

fn bundled_route_stops(route: &RouteSelection) -> Option<Vec<RouteStop>> {
    let (operator, id, direction, service_type) = match route {
        RouteSelection::Ferry { .. } => return None,
        RouteSelection::Bus(bus) if bus.company == BusCompany::Kmb => (
            catalog::Operator::Kmb,
            bus.route.as_str(),
            bus_direction_code(&bus.direction),
            bus.service_type.as_str(),
        ),
        RouteSelection::Bus(bus) => (
            catalog::Operator::Ctb,
            bus.route.as_str(),
            bus_direction_code(&bus.direction),
            "1",
        ),
        RouteSelection::Gmb { choice, .. } => (
            catalog::Operator::Gmb,
            choice.route_id.as_str(),
            choice.route_seq.as_str(),
            "",
        ),
        RouteSelection::Rail {
            code,
            light_rail,
            direction,
        } => {
            if *light_rail {
                return Some(
                    rail_data::light_rail_stops_on_route(code, *direction)
                        .into_iter()
                        .enumerate()
                        .map(|(index, stop)| RouteStop {
                            id: stop.id.to_string(),
                            sequence: (index + 1).to_string(),
                            name_tc: stop.name_zh.to_owned(),
                            name_en: stop.name_en.to_owned(),
                            lat: Some(stop.lat),
                            lon: Some(stop.lon),
                        })
                        .collect(),
                );
            }
            let mut stations = rail_data::mtr_stations_on_line(code);
            if *direction == 2 {
                stations.reverse();
            }
            return Some(
                stations
                    .into_iter()
                    .enumerate()
                    .map(|(index, station)| RouteStop {
                        id: station.code.to_owned(),
                        sequence: (index + 1).to_string(),
                        name_tc: station.name_zh.to_owned(),
                        name_en: station.name_en.to_owned(),
                        lat: Some(station.lat),
                        lon: Some(station.lon),
                    })
                    .collect(),
            );
        }
        RouteSelection::Tram { direction } => {
            let stops = tram::bundled_stops().ok()?;
            let order = tram::bundled_direction_order(*direction).ok()?;
            return Some(
                order
                    .iter()
                    .enumerate()
                    .filter_map(|(index, code)| {
                        stops
                            .iter()
                            .find(|stop| &stop.code == code)
                            .map(|stop| RouteStop {
                                id: stop.code.clone(),
                                sequence: (index + 1).to_string(),
                                name_tc: stop.name_tc.clone(),
                                name_en: stop.name_en.clone(),
                                lat: Some(stop.lat),
                                lon: Some(stop.lon),
                            })
                    })
                    .collect(),
            );
        }
    };
    Some(
        catalog::route_stops(operator, id, direction, service_type)?
            .map(|(sequence, stop)| RouteStop {
                id: stop.id.clone(),
                sequence: sequence.to_string(),
                name_tc: stop.name_tc.clone(),
                name_en: stop.name_en.clone(),
                lat: Some(stop.lat),
                lon: Some(stop.lon),
            })
            .collect(),
    )
}

/// All bundled track polylines for an MTR line — every feature named for it
/// in `mtr_routes.geojson` (a main run and its branch routings alike), each
/// as `(lat, lon)` points.
fn mtr_line_shape_parts(code: &str) -> Vec<Vec<(f64, f64)>> {
    use std::sync::OnceLock;
    static GEOJSON: OnceLock<Option<serde_json::Value>> = OnceLock::new();
    let Some(name_en) = rail_data::mtr_line(code).map(|line| line.name_en) else {
        return Vec::new();
    };
    let Some(document) = GEOJSON
        .get_or_init(|| {
            serde_json::from_str(include_str!("../../assets/datasets/mtr_routes.geojson")).ok()
        })
        .as_ref()
    else {
        return Vec::new();
    };
    let Some(features) = document
        .get("features")
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    features
        .iter()
        .filter(|feature| {
            feature
                .pointer("/properties/line_name")
                .and_then(serde_json::Value::as_str)
                == Some(name_en)
        })
        .flat_map(|feature| {
            let lines: Vec<&serde_json::Value> =
                match feature.pointer("/geometry/type").and_then(|t| t.as_str()) {
                    Some("LineString") => feature
                        .pointer("/geometry/coordinates")
                        .into_iter()
                        .collect(),
                    Some("MultiLineString") => feature
                        .pointer("/geometry/coordinates")
                        .and_then(serde_json::Value::as_array)
                        .map(|lines| lines.iter().collect())
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
            lines
                .into_iter()
                .filter_map(serde_json::Value::as_array)
                .map(|line| {
                    line.iter()
                        .filter_map(|point| {
                            let pair = point.as_array()?;
                            Some((pair.get(1)?.as_f64()?, pair.first()?.as_f64()?))
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|line| line.len() >= 2)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn polyline_covers(part: &[(f64, f64)], stop: (f64, f64), metres: f64) -> bool {
    part.iter()
        .any(|&p| api::shape::haversine_m(p, stop) <= metres)
}

/// The stretch of `shape` between two along-track distances, with the exact
/// cut points interpolated at both ends.
fn slice_polyline(shape: &[(f64, f64)], distances: &[f64], from: f64, to: f64) -> Vec<(f64, f64)> {
    let total = distances.last().copied().unwrap_or(0.0);
    let (from, to) = (from.clamp(0.0, total), to.clamp(0.0, total));
    if to <= from {
        return Vec::new();
    }
    let mut out = vec![api::shape::point_at_distance(shape, distances, from)];
    for (point, &d) in shape.iter().zip(distances) {
        if d > from && d < to {
            out.push(*point);
        }
    }
    out.push(api::shape::point_at_distance(shape, distances, to));
    out
}

/// Flip `part` so the projection of `stops[0]` comes before that of the
/// last stop — bundled track is stored in one canonical direction.
fn orient_polyline(mut part: Vec<(f64, f64)>, stops: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if stops.len() < 2 {
        return part;
    }
    let distances = api::shape::cumulative_distances(&part);
    let first = api::shape::project_stop_onto_shape(&part, &distances, stops[0]);
    let last = api::shape::project_stop_onto_shape(&part, &distances, *stops.last().unwrap());
    if last < first {
        part.reverse();
    }
    part
}

/// The path one travel leg follows, spliced from bundled track polylines:
/// the part covering most of the leg's stops trimmed to them, extended at
/// either end with the part covering an uncovered branch tail (e.g. the
/// LHP spur or the LMC approach). Falls back to the stop-to-stop chord when
/// nothing covers the leg.
fn leg_track_shape(parts: &[Vec<(f64, f64)>], stops: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if stops.len() < 2 {
        return stops.to_vec();
    }
    const COVER: f64 = 300.0;
    // Rank a part by how many of the leg's stops it covers, breaking ties by
    // total distance to the covered stops — a branch alignment hugging the
    // main line (e.g. the 馬場 loop passing ~80m from 火炭) covers the same
    // stations but sits farther from them than the real track.
    let cover = |part: &Vec<(f64, f64)>| {
        let mut count = 0_i64;
        let mut metres = 0.0_f64;
        for &s in stops {
            let d = part
                .iter()
                .map(|&p| api::shape::haversine_m(p, s))
                .fold(f64::MAX, f64::min);
            if d <= COVER {
                count += 1;
                metres += d;
            }
        }
        (count, -(metres * 1000.0) as i64)
    };
    let Some((base_i, base)) = parts.iter().enumerate().max_by_key(|(_, part)| cover(part)) else {
        return stops.to_vec();
    };
    let base = orient_polyline(base.clone(), stops);
    let Some(fc) = stops.iter().position(|&s| polyline_covers(&base, s, COVER)) else {
        return stops.to_vec();
    };
    let lc = stops
        .iter()
        .rposition(|&s| polyline_covers(&base, s, COVER))
        .unwrap_or(fc);
    let distances = api::shape::cumulative_distances(&base);
    let a0 = api::shape::project_stop_onto_shape(&base, &distances, stops[fc]);
    let a1 = api::shape::project_stop_onto_shape(&base, &distances, stops[lc]);
    let mut out = slice_polyline(&base, &distances, a0.min(a1), a0.max(a1));
    // An uncovered run at either end rides on a different part — find it,
    // orient it, and attach it at the vertex nearest the cut point.
    for (at_start, run) in [(true, &stops[..fc]), (false, &stops[lc + 1..])] {
        if run.is_empty() {
            continue;
        }
        let Some(tail) = parts
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != base_i)
            .max_by_key(|(_, part)| {
                run.iter()
                    .filter(|&&s| polyline_covers(part, s, COVER))
                    .count()
            })
            .map(|(_, part)| part)
        else {
            continue;
        };
        let mut tail = orient_polyline(tail.clone(), run);
        let anchor = if at_start {
            *out.first().unwrap()
        } else {
            *out.last().unwrap()
        };
        let locate = |tail: &[(f64, f64)]| {
            let junction = tail
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    api::shape::haversine_m(**a, anchor)
                        .partial_cmp(&api::shape::haversine_m(**b, anchor))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            let tail_dists = api::shape::cumulative_distances(tail);
            let edge = api::shape::project_stop_onto_shape(
                tail,
                &tail_dists,
                if at_start {
                    run[0]
                } else {
                    *run.last().unwrap()
                },
            );
            (junction, tail_dists, edge)
        };
        // The tail must run from the leg into the uncovered run: junction
        // before edge for a suffix, after it for a prefix. Flip otherwise.
        let (mut junction, mut tail_dists, mut edge) = locate(&tail);
        if (at_start && tail_dists[junction] < edge) || (!at_start && edge < tail_dists[junction]) {
            tail.reverse();
            (junction, tail_dists, edge) = locate(&tail);
        }
        let piece = if at_start {
            slice_polyline(&tail, &tail_dists, 0.0, tail_dists[junction] + f64::EPSILON)
        } else {
            slice_polyline(
                &tail,
                &tail_dists,
                tail_dists[junction],
                edge.max(tail_dists[junction]),
            )
        };
        if at_start {
            let mut joined = piece;
            joined.extend(out.iter().copied());
            out = joined;
        } else {
            out.extend(piece);
        }
    }
    out
}

type RailMarkerGeometry = (Vec<Vec<(f64, f64)>>, Vec<super::map::MapStop>);

/// Marker interpolation space for a rail direction: one track polyline per
/// travel leg (main plus each branch leg), drawn as a MultiLineString, and
/// one marker stop list where branch-leg stations get a `#leg` id suffix so
/// each leg's trains interpolate on their own geometry.
fn rail_marker_geometry(
    code: &str,
    direction: u8,
    map_stops: &[super::map::MapStop],
) -> Option<RailMarkerGeometry> {
    let legs = rail_legs(code, direction);
    if legs.is_empty() {
        return None;
    }
    let by_code = |code: &str| map_stops.iter().find(|stop| stop.id == code);
    let parts = mtr_line_shape_parts(code);
    let leg_shapes: Vec<Vec<(f64, f64)>> = legs
        .iter()
        .map(|leg| {
            let lls: Vec<(f64, f64)> = leg
                .iter()
                .filter_map(|c| by_code(c).map(|s| (s.lat, s.lon)))
                .collect();
            leg_track_shape(&parts, &lls)
        })
        .collect();
    // Mirror map.js flattenRouteCoords on the drawn leg shapes so marker
    // alongs index the same flattened polyline the JS interpolates over:
    // a leg whose END meets the accumulated tail is reversed and joined.
    let mut glued_parts: Vec<Vec<(f64, f64)>> = Vec::new();
    // `flattened` is the array map.js interpolates over, including the
    // chord it draws between two disconnected parts — marker offsets must
    // come from ITS cumulative distances or a leg after a gap (e.g. the
    // Admiralty→Lok Ma Chau jump) lands kilometres early.
    let mut flattened: Vec<(f64, f64)> = Vec::new();
    let mut part_starts: Vec<usize> = Vec::new();
    for part in &leg_shapes {
        let mut part = part.clone();
        if let (Some(&tail), Some(&first), Some(&last)) =
            (flattened.last(), part.first(), part.last())
        {
            if first != tail && last == tail {
                part.reverse();
            }
        }
        // When the leg's first vertex is the shared junction, the dedup
        // below drops it — the leg's along-0 then maps to the vertex the
        // tail already holds, one index before this part's first pushed
        // point, not the vertex after it.
        let dedup_head = flattened.last() == part.first();
        part_starts.push(flattened.len() - dedup_head as usize);
        for &point in &part {
            if flattened.last() != Some(&point) {
                flattened.push(point);
            }
        }
        glued_parts.push(part);
    }
    let flat_distances = api::shape::cumulative_distances(&flattened);
    let mut markers = Vec::new();
    for (index, (leg, shape)) in legs.iter().zip(glued_parts.iter()).enumerate() {
        let offset = flat_distances
            .get(part_starts[index])
            .copied()
            .unwrap_or(0.0);
        let distances = api::shape::cumulative_distances(shape);
        for code in leg {
            let Some(stop) = by_code(code) else {
                continue;
            };
            let along =
                api::shape::project_stop_onto_shape(shape, &distances, (stop.lat, stop.lon));
            markers.push(super::map::MapStop {
                id: if index == 0 {
                    (*code).to_string()
                } else {
                    format!("{code}#{index}")
                },
                name: stop.name.clone(),
                lat: stop.lat,
                lon: stop.lon,
                distance_along: Some(offset + along),
            });
        }
    }
    Some((leg_shapes, markers))
}

/// The track a tram direction actually rides: walk the stop list in order,
/// splicing in the best-covering bundled piece for each uncovered stretch.
/// The bundled `tram_track.geojson` parts are unordered, so indexing the
/// whole-network concatenation sends markers through unrelated fragments —
/// the marker space must be this connected path instead.
fn tram_route_track(stops: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if stops.len() < 2 {
        return stops.to_vec();
    }
    let parts: Vec<Vec<(f64, f64)>> = tram::track()
        .iter()
        .map(|line| line.iter().map(|&[lon, lat]| (lat, lon)).collect())
        .collect();
    const COVER: f64 = 120.0;
    let mut out: Vec<(f64, f64)> = Vec::new();
    let mut uncovered = 0usize;
    let mut guard = 0usize;
    while uncovered < stops.len() && guard < parts.len() + 2 {
        guard += 1;
        // The piece riding the longest contiguous covered run from the
        // earliest uncovered stop wins — a piece that reaches a later
        // stop while skipping one in between can't be the track here.
        let best = parts
            .iter()
            .filter(|part| polyline_covers(part, stops[uncovered], COVER))
            .map(|part| {
                let last = (uncovered + 1..stops.len())
                    .take_while(|&i| polyline_covers(part, stops[i], COVER))
                    .last()
                    .unwrap_or(uncovered);
                (part, last)
            })
            .max_by_key(|(_, last)| *last);
        let Some((part, last)) = best else {
            // No track near this stop — keep a chord vertex so the marker
            // still progresses past it.
            out.push(stops[uncovered]);
            uncovered += 1;
            continue;
        };
        let seg = &stops[uncovered..=last];
        let part = orient_polyline(part.clone(), seg);
        let dists = api::shape::cumulative_distances(&part);
        let a0 = api::shape::project_stop_onto_shape(&part, &dists, seg[0]);
        let a1 = api::shape::project_stop_onto_shape(&part, &dists, *seg.last().unwrap());
        let mut lo = a0.min(a1);
        let hi = a0.max(a1);
        if let Some(&tail) = out.last() {
            // Splice at the shared rail junction BEFORE trimming to the
            // covered range: among the vertices at or before the covered
            // start, the one nearest the accumulated tail is where this
            // piece continues the path. Only look there — a vertex past
            // the stretch is the rail's far end; splicing to it either
            // reverses the piece out of travel order or draws a shortcut
            // chord across the streets.
            let junction = part
                .iter()
                .enumerate()
                .take_while(|(index, _)| dists[*index] <= lo + f64::EPSILON)
                .min_by(|(_, a), (_, b)| {
                    api::shape::haversine_m(**a, tail)
                        .partial_cmp(&api::shape::haversine_m(**b, tail))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| dists[i]);
            if let Some(junction) = junction {
                lo = lo.min(junction);
            }
        }
        let mut piece = slice_polyline(&part, &dists, lo, hi);
        if piece.is_empty() {
            // Degenerate slice (junction coincides with the covered end):
            // keep the last covered stop's on-rail point so the marker
            // still progresses past it.
            piece.push(api::shape::point_at_distance(&part, &dists, a0.max(a1)));
        }
        out.extend(piece);
        uncovered = last + 1;
    }
    out
}

/// Marker interpolation space for a tram direction: the direction's own
/// track path (see `tram_route_track`) to draw, plus each stop's along onto
/// it, so trams interpolate along real rails in travel order.
fn tram_route_geometry(
    map_stops: &[super::map::MapStop],
) -> (Vec<(f64, f64)>, Vec<super::map::MapStop>) {
    let lls: Vec<(f64, f64)> = map_stops.iter().map(|stop| (stop.lat, stop.lon)).collect();
    let path = tram_route_track(&lls);
    let distances = api::shape::cumulative_distances(&path);
    let markers = map_stops
        .iter()
        .map(|stop| {
            let mut stop = stop.clone();
            stop.distance_along = Some(api::shape::project_stop_onto_shape(
                &path,
                &distances,
                (stop.lat, stop.lon),
            ));
            stop
        })
        .collect();
    (path, markers)
}

async fn load_route_stops(route: &RouteSelection) -> Result<Vec<RouteStop>, String> {
    match route {
        // Ferries render through FerryDetail, which reads sailings straight
        // from the GTFS headway dataset — there is no stop list to preload.
        RouteSelection::Ferry { .. } => Ok(Vec::new()),
        RouteSelection::Bus(route) if route.company == BusCompany::Kmb => {
            let (stops_result, all_stops_result) = futures::join!(
                kmb::route_stops(&route.route, &route.direction, &route.service_type),
                kmb::all_stops()
            );
            let stops = stops_result?;
            let all_stops = all_stops_result.unwrap_or_default();
            let all_by_id = all_stops
                .into_iter()
                .map(|stop| (stop.stop.clone(), stop))
                .collect::<HashMap<_, _>>();
            Ok(stops
                .into_iter()
                .map(|stop| {
                    let cached = all_by_id.get(&stop.stop);
                    RouteStop {
                        id: stop.stop,
                        sequence: stop.seq.to_string(),
                        name_tc: if stop.name_tc.is_empty() {
                            cached.map(|item| item.name_tc.clone()).unwrap_or_default()
                        } else {
                            stop.name_tc
                        },
                        name_en: if stop.name_en.is_empty() {
                            cached.map(|item| item.name_en.clone()).unwrap_or_default()
                        } else {
                            stop.name_en
                        },
                        lat: stop.lat.or_else(|| cached.and_then(|item| item.lat)),
                        lon: stop.lon.or_else(|| cached.and_then(|item| item.lon)),
                    }
                })
                .collect())
        }
        RouteSelection::Bus(route) => {
            let direction = if bus_direction_code(&route.direction) == "I" {
                "inbound"
            } else {
                "outbound"
            };
            let stops = ctb::route_stops(&route.route, direction).await?;
            let details = stream::iter(stops.iter().map(|stop| {
                let id = stop.stop.clone();
                async move {
                    if let Some(stop) = catalog::stop(catalog::Operator::Ctb, &id) {
                        return (
                            id.clone(),
                            Some(ctb::Stop {
                                stop: id,
                                seq: 0,
                                name_tc: stop.name_tc.clone(),
                                name_en: stop.name_en.clone(),
                                lat: Some(stop.lat),
                                lon: Some(stop.lon),
                            }),
                        );
                    }
                    (id.clone(), ctb::stop(&id).await.ok())
                }
            }))
            .buffer_unordered(8)
            .filter_map(|(id, detail)| async { detail.map(|detail| (id, detail)) })
            .collect::<HashMap<_, _>>()
            .await;
            Ok(stops
                .into_iter()
                .map(|stop| {
                    let detail = details.get(&stop.stop);
                    RouteStop {
                        id: stop.stop,
                        sequence: stop.seq.to_string(),
                        name_tc: if stop.name_tc.is_empty() {
                            detail.map(|item| item.name_tc.clone()).unwrap_or_default()
                        } else {
                            stop.name_tc
                        },
                        name_en: if stop.name_en.is_empty() {
                            detail.map(|item| item.name_en.clone()).unwrap_or_default()
                        } else {
                            stop.name_en
                        },
                        lat: stop.lat.or_else(|| detail.and_then(|item| item.lat)),
                        lon: stop.lon.or_else(|| detail.and_then(|item| item.lon)),
                    }
                })
                .collect())
        }
        RouteSelection::Gmb { choice, .. } => {
            let stops = gmb::route_stops(&choice.route_id, &choice.route_seq).await?;
            let coordinates = stream::iter(stops.iter().map(|stop| {
                let id = stop.stop_id.clone();
                async move {
                    let coordinates = if let Some(stop) = catalog::stop(catalog::Operator::Gmb, &id)
                    {
                        Some((stop.lat, stop.lon))
                    } else {
                        gmb::stop_coordinates(&id).await.ok().flatten()
                    };
                    (id, coordinates)
                }
            }))
            .buffer_unordered(8)
            .collect::<HashMap<_, _>>()
            .await;
            let mut stops = stops
                .into_iter()
                .map(|stop| {
                    let coordinate = coordinates.get(&stop.stop_id).copied().flatten();
                    RouteStop {
                        id: stop.stop_id.clone(),
                        sequence: stop.stop_seq,
                        name_tc: stop.name_tc,
                        name_en: stop.name_en,
                        lat: coordinate.map(|point| point.0),
                        lon: coordinate.map(|point| point.1),
                    }
                })
                .collect::<Vec<_>>();
            stops.sort_by_key(|stop| stop.sequence.parse::<u32>().unwrap_or(u32::MAX));
            Ok(stops)
        }
        RouteSelection::Rail { .. } => Ok(bundled_route_stops(route).unwrap_or_default()),
        RouteSelection::Tram { direction } => {
            let directory = tram::stops().await?;
            let order = tram::direction_order(*direction).await?;
            Ok(order
                .iter()
                .enumerate()
                .filter_map(|(index, code)| {
                    directory
                        .iter()
                        .find(|stop| &stop.code == code)
                        .map(|stop| RouteStop {
                            id: stop.code.clone(),
                            sequence: (index + 1).to_string(),
                            name_tc: stop.name_tc.clone(),
                            name_en: stop.name_en.clone(),
                            lat: Some(stop.lat),
                            lon: Some(stop.lon),
                        })
                })
                .collect())
        }
    }
}

fn tram_route_eta_label(departure: &tram::Departure, _lang: Lang) -> String {
    format_route_minutes(departure.minutes_until, _lang)
}

async fn fetch_route_etas(
    route: &RouteSelection,
    stop: &RouteStop,
    lang: Lang,
) -> Result<Vec<EtaDisplay>, String> {
    match route {
        RouteSelection::Ferry { .. } => Ok(Vec::new()),
        RouteSelection::Bus(route) if route.company == BusCompany::Kmb => {
            let direction = route.direction.as_str();
            let etas = kmb::stop_eta(&stop.id, &route.route, &route.service_type).await?;
            if !route.joint {
                let mut displays: Vec<_> =
                    api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                        .into_iter()
                        .map(|eta| eta_display(eta.eta.as_deref(), lang))
                        .collect();
                // The API answers in insertion order, not chronologically —
                // mixed service types interleave and display out of order.
                displays.sort_by_key(|eta| eta.minutes.unwrap_or(i64::MAX));
                displays.truncate(3);
                return Ok(displays);
            }
            let mut merged: Vec<EtaDisplay> =
                api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                    .into_iter()
                    .map(|eta| EtaDisplay {
                        agency: Some("KMB".to_owned()),
                        ..eta_display(eta.eta.as_deref(), lang)
                    })
                    .collect();
            if let Some(ctb_direction) = joint_ctb_direction(route) {
                // Citybus answers ETAs by ITS own stop ids — the opened
                // variant's KMB id returns nothing. Joint stop sequences
                // line up by seq, so resolve the matching CTB stop first,
                // falling back to the closest stop by coordinates.
                let ctb_stop_id =
                    catalog::route_stops(catalog::Operator::Ctb, &route.route, &ctb_direction, "1")
                        .and_then(|stops| {
                            let stops: Vec<(u32, &catalog::Stop)> = stops.collect();
                            let by_coords = stop
                                .lat
                                .zip(stop.lon)
                                .filter(|(lat, lon)| lat.is_finite() && lon.is_finite())
                                .and_then(|(lat, lon)| {
                                    stops
                                        .iter()
                                        .filter(|(_, s)| s.lat.is_finite() && s.lon.is_finite())
                                        .min_by(|(_, a), (_, b)| {
                                            let da = (a.lat - lat).hypot(a.lon - lon);
                                            let db = (b.lat - lat).hypot(b.lon - lon);
                                            da.total_cmp(&db)
                                        })
                                        .filter(|(_, s)| {
                                            api::shape::haversine_m((lat, lon), (s.lat, s.lon))
                                                <= 250.0
                                        })
                                });
                            by_coords
                                .or_else(|| {
                                    stops
                                        .iter()
                                        .find(|(seq, _)| seq.to_string() == stop.sequence)
                                })
                                .map(|(_, stop)| stop.id.clone())
                        });
                if let Some(ctb_stop_id) = ctb_stop_id {
                    if let Ok(ctb_etas) = ctb::etas(&ctb_stop_id, &route.route).await {
                        merged.extend(
                            api::filter_direction(ctb_etas, &ctb_direction, |eta| {
                                eta.dir.as_deref()
                            })
                            .into_iter()
                            .map(|eta| EtaDisplay {
                                agency: Some("CTB".to_owned()),
                                ..eta_display(eta.eta.as_deref(), lang)
                            }),
                        );
                    }
                }
            }
            merged.sort_by_key(|eta| eta.minutes.unwrap_or(i64::MAX));
            merged.dedup_by_key(|eta| (eta.minutes, eta.agency.clone()));
            merged.truncate(3);
            Ok(merged)
        }
        RouteSelection::Bus(route) => {
            let etas = ctb::etas(&stop.id, &route.route).await?;
            let direction = if route.direction == "I" { "I" } else { "O" };
            if !route.joint {
                let mut displays: Vec<_> =
                    api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                        .into_iter()
                        .map(|eta| eta_display(eta.eta.as_deref(), lang))
                        .collect();
                displays.sort_by_key(|eta| eta.minutes.unwrap_or(i64::MAX));
                displays.truncate(3);
                return Ok(displays);
            }
            let mut merged: Vec<EtaDisplay> =
                api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                    .into_iter()
                    .map(|eta| EtaDisplay {
                        agency: Some("CTB".to_owned()),
                        ..eta_display(eta.eta.as_deref(), lang)
                    })
                    .collect();
            // Joint counterpart is KMB — resolve the matching KMB stop by
            // seq/coordinate the same way, then merge its ETAs too.
            if let Some(("kmb", kmb_direction)) = joint_counterpart(route) {
                let kmb_stop_id =
                    catalog::route_stops(catalog::Operator::Kmb, &route.route, kmb_direction, "1")
                        .and_then(|stops| {
                            let stops: Vec<(u32, &catalog::Stop)> = stops.collect();
                            let by_coords = stop
                                .lat
                                .zip(stop.lon)
                                .filter(|(lat, lon)| lat.is_finite() && lon.is_finite())
                                .and_then(|(lat, lon)| {
                                    stops
                                        .iter()
                                        .filter(|(_, s)| s.lat.is_finite() && s.lon.is_finite())
                                        .min_by(|(_, a), (_, b)| {
                                            let da = (a.lat - lat).hypot(a.lon - lon);
                                            let db = (b.lat - lat).hypot(b.lon - lon);
                                            da.total_cmp(&db)
                                        })
                                        .filter(|(_, s)| {
                                            api::shape::haversine_m((lat, lon), (s.lat, s.lon))
                                                <= 250.0
                                        })
                                });
                            by_coords
                                .or_else(|| {
                                    stops
                                        .iter()
                                        .find(|(seq, _)| seq.to_string() == stop.sequence)
                                })
                                .map(|(_, stop)| stop.id.clone())
                        });
                if let Some(kmb_stop_id) = kmb_stop_id {
                    if let Ok(kmb_etas) = kmb::stop_eta(&kmb_stop_id, &route.route, "1").await {
                        merged.extend(
                            api::filter_direction(kmb_etas, kmb_direction, |eta| {
                                eta.dir.as_deref()
                            })
                            .into_iter()
                            .map(|eta| EtaDisplay {
                                agency: Some("KMB".to_owned()),
                                ..eta_display(eta.eta.as_deref(), lang)
                            }),
                        );
                    }
                }
            }
            merged.sort_by_key(|eta| eta.minutes.unwrap_or(i64::MAX));
            merged.dedup_by_key(|eta| (eta.minutes, eta.agency.clone()));
            merged.truncate(3);
            Ok(merged)
        }
        RouteSelection::Gmb { choice, .. } => {
            let etas = gmb::eta(&choice.route_id, &choice.route_seq, &stop.sequence).await?;
            let mut displays: Vec<_> = etas
                .into_iter()
                .map(|eta| eta_display(eta.eta.as_deref(), lang))
                .collect();
            displays.sort_by_key(|eta| eta.minutes.unwrap_or(i64::MAX));
            displays.truncate(3);
            Ok(displays)
        }
        RouteSelection::Rail {
            code,
            light_rail,
            direction,
        } => {
            if *light_rail {
                let schedule = lrt::schedule(&stop.id).await?;
                let terminus = rail_data::light_rail_stops_on_route(code, *direction)
                    .last()
                    .map(|stop| stop.name_zh)
                    .unwrap_or_default();
                let mut rows = schedule
                    .platform_list
                    .iter()
                    .flat_map(|platform| platform.route_list.iter())
                    .filter(|route| route.route_no == *code)
                    .filter(|route| terminus.is_empty() || route.dest_ch.contains(terminus))
                    .filter_map(|route| lrt::arrival_minutes(&route.time_ch))
                    .collect::<Vec<_>>();
                rows.sort_unstable();
                rows.dedup();
                return Ok(rows
                    .into_iter()
                    .take(3)
                    .map(|minutes| EtaDisplay {
                        label: format_route_minutes(minutes, lang),
                        clock: clock_from_minutes(minutes),
                        live: true,
                        minutes: Some(minutes),
                        departure_epoch_ms: None,
                        agency: None,
                    })
                    .collect());
            }
            let schedule = mtr::schedule(code, &stop.id).await?;
            let trains = if *direction == 2 {
                &schedule.up
            } else {
                &schedule.down
            };
            Ok(trains
                .iter()
                .filter_map(|train| {
                    train
                        .minutes()
                        .map(|minutes| (minutes, api::eta_epoch_ms(Some(&train.time))))
                })
                .take(3)
                .map(|(minutes, departure_epoch_ms)| EtaDisplay {
                    label: format_route_minutes(minutes, lang),
                    clock: clock_from_minutes(minutes),
                    live: true,
                    minutes: Some(minutes),
                    departure_epoch_ms,
                    agency: None,
                })
                .collect())
        }
        RouteSelection::Tram { direction } => {
            let departures = tram::upcoming_departures(&stop.id, *direction).await?;
            Ok(departures
                .iter()
                .take(3)
                .map(|departure| {
                    let name = i18n::display_name(
                        lang,
                        &departure.destination_tc,
                        &departure.destination_en,
                    );
                    EtaDisplay {
                        label: tram_route_eta_label(departure, lang),
                        clock: clock_from_minutes(departure.minutes_until),
                        live: !departure.scheduled,
                        minutes: Some(departure.minutes_until),
                        departure_epoch_ms: api::eta_epoch_ms(
                            departure
                                .estimated_dep_time
                                .as_deref()
                                .or(departure.estimated_arrival_time.as_deref()),
                        ),
                        // Abbreviated terminus keeps the pill narrow enough
                        // for three columns on a 360px card ("往/To" is
                        // already in the sheet header).
                        agency: Some(tram_pill_dest(&name)),
                    }
                })
                .collect())
        }
    }
}

fn pin_eta_candidate(
    rows: &[EtaDisplay],
    now_ms: i64,
) -> Option<(i64, Option<i64>, Option<String>)> {
    rows.iter()
        .find(|eta| match eta.departure_epoch_ms {
            Some(epoch) => epoch > now_ms,
            None => eta.minutes.is_some_and(|minutes| minutes > 0),
        })
        .map(|eta| {
            (
                eta.minutes.unwrap_or_default(),
                eta.departure_epoch_ms,
                eta.agency.clone(),
            )
        })
}

fn departure_wait_ms(rounded_minutes: i64, departure_epoch_ms: Option<i64>, now_ms: i64) -> i64 {
    departure_epoch_ms
        .map(|epoch| epoch - now_ms)
        .unwrap_or(rounded_minutes * 60_000)
        .max(1_000)
}

/// Big ETA number cell: any unexpected long word label gets the smaller .text
/// variant so it stays on one line inside the narrow cell.
fn eta_num_class(label: &str, live: bool, minutes: Option<i64>) -> String {
    let mut class = String::from("wrc-eta-num");
    if live {
        class.push_str(" live");
    }
    // The zero-minute state is the primary readout and keeps the big
    // numeric size in either language; longer word labels use the compact
    // text variant.
    let is_word = !label.chars().next().is_some_and(|c| c.is_ascii_digit());
    let is_now = minutes.is_some_and(|minutes| minutes <= 0);
    if is_word && !is_now {
        class.push_str(" text");
    }
    class
}

/// Abbreviate a tram destination for the narrow ETA pill
/// ("Whitty Street" → "Whitty St", "筲箕灣總站" → "筲箕灣").
fn tram_pill_dest(name: &str) -> String {
    name.replace(" & Terminus", "")
        .replace(" Terminus", "")
        .replace("Street", "St")
        .replace("Market", "Mkt")
        .trim_end_matches('站')
        .trim_end_matches('總')
        .to_owned()
}

/// The CTB direction code serving the same physical direction as a joint KMB
/// route, looked up from the bundled catalogue.
fn joint_ctb_direction(route: &BusRoute) -> Option<String> {
    crate::api::catalog::routes()
        .iter()
        .find(|row| {
            matches!(row.operator, crate::api::catalog::Operator::Kmb)
                && row.id == route.route
                && row.direction == route.direction
                && row.service_type() == route.service_type
        })
        .map(|row| row.joint_direction.clone())
        .filter(|direction| !direction.is_empty())
}

/// The counterpart operator's socket channel and bound letter for the same
/// physical direction on a joint route — e.g. KMB `O` ↔ CTB `I`.
fn joint_counterpart(route: &BusRoute) -> Option<(&'static str, &'static str)> {
    let (operator, other) = match route.company {
        BusCompany::Kmb => (crate::api::catalog::Operator::Kmb, "ctb"),
        BusCompany::Ctb => (crate::api::catalog::Operator::Ctb, "kmb"),
    };
    let direction = crate::api::catalog::routes()
        .iter()
        .find(|row| {
            row.operator == operator
                && row.id == route.route
                && row.direction == route.direction
                && (route.service_type.is_empty() || row.service_type() == route.service_type)
        })?
        .joint_direction
        .clone();
    if direction.is_empty() {
        return None;
    }
    Some((other, if direction == "I" { "I" } else { "O" }))
}

fn eta_display(value: Option<&str>, lang: Lang) -> EtaDisplay {
    let minutes = value.and_then(|value| api::minutes_until(Some(value)));
    let label = minutes
        .map(|minutes| format_route_minutes(minutes, lang))
        .unwrap_or_else(|| text(lang, Text::NoData).to_owned());
    EtaDisplay {
        label,
        clock: clock_time(value),
        live: true,
        minutes,
        departure_epoch_ms: api::eta_epoch_ms(value),
        agency: None,
    }
}

fn opposite_bus_route(route: &RouteSelection, routes: &[BusRoute]) -> Option<BusRoute> {
    let RouteSelection::Bus(route) = route else {
        return None;
    };
    let opposite = if route.direction == "O" { "I" } else { "O" };
    routes
        .iter()
        .find(|candidate| {
            candidate.company == route.company
                && candidate.route == route.route
                && candidate.direction == opposite
                && (candidate.company == BusCompany::Ctb
                    || candidate.service_type == route.service_type)
        })
        .cloned()
}

/// Card station line: tram platforms lead with their official platform
/// code (34W · 炮台山) since riders navigate by it.
fn station_label<'a>(stop: Option<&'a RouteStop>, tram: bool, lang: Lang) -> Option<Cow<'a, str>> {
    let stop = stop?;
    if tram {
        Some(Cow::Owned(format!("{} · {}", stop.id, stop.name(lang))))
    } else {
        Some(stop.name(lang))
    }
}

fn route_favourite(route: &RouteSelection, stop: &RouteStop) -> Option<Favourite> {
    match route {
        RouteSelection::Ferry { .. } => None,
        RouteSelection::Bus(route) => Some(Favourite::Bus {
            route: route.route.clone(),
            company: route.company.tag().to_owned(),
            direction: route.direction.clone(),
            service_type: route.service_type.clone(),
            stop_id: stop.id.clone(),
            stop_name: stop.name_tc.clone(),
            stop_name_en: stop.name_en.clone(),
        }),
        RouteSelection::Gmb { choice, .. } => Some(Favourite::Minibus {
            route_id: choice.route_id.clone(),
            route_code: choice.route_code.clone(),
            route_seq: choice.route_seq.clone(),
            stop_seq: stop.sequence.clone(),
            stop_id: stop.id.clone(),
            stop_name: stop.name_tc.clone(),
            stop_name_en: stop.name_en.clone(),
        }),
        RouteSelection::Rail {
            code,
            light_rail,
            direction,
        } => {
            if *light_rail {
                // Station bookmark, not a route bookmark: an LRT stop is
                // served by several routes, and the favourite preview shows
                // the soonest departures across all of them (the deleted
                // station sheet behaved the same way).
                Some(Favourite::Lrt {
                    station_id: stop.id.clone(),
                    station_name: stop.name_tc.clone(),
                    station_name_en: stop.name_en.clone(),
                    route: None,
                    direction: None,
                })
            } else {
                Some(Favourite::Mtr {
                    line: code.clone(),
                    station: stop.id.clone(),
                    station_name: stop.name_tc.clone(),
                    station_name_en: stop.name_en.clone(),
                    direction: Some(*direction),
                })
            }
        }
        RouteSelection::Tram { .. } => Some(Favourite::Tram {
            code: stop.id.clone(),
            stop_name: stop.name_tc.clone(),
            stop_name_en: stop.name_en.clone(),
        }),
    }
}

pub(crate) fn toggle_favourite(mut favourites: Signal<Vec<Favourite>>, candidate: Favourite) {
    let mut items = favourites();
    let previous_len = items.len();
    items.retain(|item| !item.same_stop(&candidate));
    if items.len() == previous_len {
        items.push(candidate);
    }
    store::save(&items);
    favourites.set(items);
}

fn remove_favourite(mut favourites: Signal<Vec<Favourite>>, item: &Favourite) {
    let mut items = favourites();
    items.retain(|candidate| candidate != item);
    store::save(&items);
    favourites.set(items);
}

pub fn format_route_minutes(minutes: i64, lang: Lang) -> String {
    if minutes <= 0 {
        text(lang, Text::ArrivingNow).to_owned()
    } else if minutes < 60 {
        format!("{minutes}m")
    } else {
        format!("{}h{:02}m", minutes / 60, minutes % 60)
    }
}

fn clock_time(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if let Ok(time) = chrono::DateTime::parse_from_rfc3339(value) {
        return time.format("%-I:%M %p").to_string();
    }
    chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
        .map(|time| time.format("%-I:%M %p").to_string())
        .unwrap_or_default()
}

fn hkt_now() -> chrono::DateTime<chrono::FixedOffset> {
    let hkt = chrono::FixedOffset::east_opt(8 * 3600).expect("valid HKT offset");
    chrono::Utc::now().with_timezone(&hkt)
}

fn clock_from_minutes(minutes: i64) -> String {
    (hkt_now() + chrono::Duration::minutes(minutes))
        .format("%-I:%M %p")
        .to_string()
}

fn region_name(region: &str, lang: Lang) -> &'static str {
    match region {
        "HKI" => text(lang, Text::HongKongIsland),
        "KLN" => text(lang, Text::Kowloon),
        "NT" => text(lang, Text::NewTerritories),
        _ => text(lang, Text::HongKong),
    }
}

#[component]
fn MtrStationSheet(
    line: String,
    station: String,
    lang: Lang,
    lines: Vec<mtr::Line>,
    favourites: Signal<Vec<Favourite>>,
    on_close: EventHandler<()>,
) -> Element {
    let schedule = use_signal(|| None::<Result<mtr::Schedule, String>>);
    let request_line = line.clone();
    let request_station = station.clone();
    use_future(move || {
        let request_line = request_line.clone();
        let request_station = request_station.clone();
        let mut schedule = schedule;
        async move {
            loop {
                schedule.set(Some(
                    mtr::schedule(&request_line, &request_station)
                        .await
                        .map_err(|error| error.to_string()),
                ));
                Delay::new(Duration::from_secs(30)).await;
                while !*APP_FOREGROUND.peek() {
                    Delay::new(Duration::from_secs(1)).await;
                }
            }
        }
    });

    let selected_line = lines.iter().find(|line_data| line_data.code == line);
    let station_line_colour = selected_line
        .map(|line_data| line_data.colour.as_str())
        .unwrap_or("#d6282d");
    let station_data = selected_line.and_then(|line_data| {
        line_data
            .stations
            .iter()
            .find(|station_data| station_data.code == station)
    });
    let station_name_zh = station_data
        .map(|station_data| station_data.chinese.clone())
        .unwrap_or_else(|| station.clone());
    let station_name_en = station_data
        .map(|station_data| station_data.english.clone())
        .unwrap_or_else(|| station.clone());
    let station_name = i18n::display_name(lang, &station_name_zh, &station_name_en).into_owned();
    let favourite = Favourite::Mtr {
        line: line.clone(),
        station: station.clone(),
        station_name: station_name_zh.clone(),
        station_name_en: station_name_en.clone(),
        direction: None,
    };
    let is_favourite = store::contains(&favourites(), &favourite);
    let schedule_data = schedule();

    rsx! {
        div { class: "sheet-backdrop", onclick: move |_| on_close.call(()),
            section {
                class: "station-sheet",
                onclick: move |event| event.stop_propagation(),
                div { class: "sheet-handle" }
                header { class: "station-sheet-header",
                    div {
                        div { class: "station-line-badges",
                            for station_line in lines.iter().filter(|line_data| line_data.stations.iter().any(|item| item.code == station)) {
                                span {
                                    key: "{station_line.code}",
                                    class: "line-badge",
                                    style: "background-color: {station_line.colour}; background-image: linear-gradient(180deg, {station_line.colour} 0%, {darken_hex(&station_line.colour)} 100%);",
                                    "{rail_data::mtr_line(&station_line.code).map(|line| i18n::display_name(lang, line.name_zh, line.name_en)).unwrap_or_else(|| Cow::Borrowed(station_line.name.as_str()))}"
                                }
                            }
                        }
                        h2 { "{station_name}" }
                        if lang != Lang::En {
                            if let Some(data) = station_data {
                                p { "{data.english}" }
                            }
                        }
                    }
                    div { class: "station-sheet-actions",
                        button {
                            class: if is_favourite { "sheet-icon saved" } else { "sheet-icon" },
                            aria_label: "{text(lang, Text::SaveStation)}",
                            onclick: move |_| toggle_favourite(favourites, favourite.clone()),
                            BookmarkIcon {}
                        }
                        button {
                            class: "sheet-icon close",
                            aria_label: "{text(lang, Text::Close)}",
                            onclick: move |_| on_close.call(()),
                            CloseIcon {}
                        }
                    }
                }
                div { class: "mtr-directions",
                    match schedule_data {
                        Some(Ok(ref current)) => rsx! {
                            for (direction, trains) in [(text(lang, Text::Upbound), &current.up), (text(lang, Text::Downbound), &current.down)] {
                                if !trains.is_empty() {
                                    section { class: "mtr-direction",
                                        h3 {
                                            DirectionArrowIcon { up: direction == text(lang, Text::Upbound) }
                                            "{direction}"
                                        }
                                        for train in trains.iter().take(3) {
                                            div {
                                                class: "train-card",
                                                style: "--line-color: {station_line_colour};",
                                                div { class: "train-icon", DirectionArrowIcon { up: direction == text(lang, Text::Upbound) } }
                                                div { class: "train-name",
                                                    "{mtr_station_name(&lines, &train.dest, lang)}"
                                                    small { "{i18n::platform(lang, &train.plat)}" }
                                                }
                                                div { class: "train-eta",
                                                    match train.minutes() {
                                                        Some(minutes) => rsx! {
                                                            strong { "{format_route_minutes(minutes, lang)}" }
                                                            span { "{text(lang, Text::MinutesUnit)}" }
                                                            LiveEtaIcon {}
                                                        },
                                                        None => rsx! { span { class: "train-eta-empty", "{text(lang, Text::NoArrivalData)}" } },
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                        Some(Err(ref error)) => rsx! { div { class: "sheet-message", "{error}" } },
                        None => rsx! { div { class: "sheet-message", "{text(lang, Text::LoadingDepartures)}" } },
                    }
                }
            }
        }
    }
}

/// Route+direction to open for an LRT stop: the timetable entry with the
/// soonest departure (direction read off its destination against each
/// direction's terminus), else the stop's first listed route with a
/// departing direction. `None` when the stop serves no routes at all.
async fn light_rail_open_target(station_id: &str, stop_id: u32) -> Option<(String, u8)> {
    if let Ok(schedule) = lrt::schedule(station_id).await {
        let mut best: Option<(String, u8, i64)> = None;
        for platform in &schedule.platform_list {
            for entry in &platform.route_list {
                let Some(minutes) = lrt::arrival_minutes(&entry.time_ch) else {
                    continue;
                };
                let Some(direction) = api::rail_data::light_rail_route(&entry.route_no)
                    .and_then(|route| {
                        route.directions.iter().find(|direction| {
                            direction
                                .stops
                                .last()
                                .and_then(|id| api::rail_data::light_rail_stop(*id))
                                .is_some_and(|stop| entry.dest_ch.contains(stop.name_zh))
                        })
                    })
                    .map(|direction| direction.direction)
                else {
                    continue;
                };
                if best
                    .as_ref()
                    .is_none_or(|(_, _, soonest)| minutes < *soonest)
                {
                    best = Some((entry.route_no.clone(), direction, minutes));
                }
            }
        }
        if let Some((code, direction, _)) = best {
            return Some((code, direction));
        }
    }
    api::rail_data::light_rail_stop(stop_id)
        .and_then(|stop| stop.routes.first().map(|route| route.to_string()))
        .map(|code| (code.clone(), light_rail_direction(&code, stop_id)))
}

/// Direction to open an LRT route page at `stop_id`: the direction whose
/// stop list still has departures from it (the stop is not the terminus),
/// else any direction containing it, else the route's first direction.
fn light_rail_direction(code: &str, stop_id: u32) -> u8 {
    api::rail_data::light_rail_route(code)
        .and_then(|route| {
            route
                .directions
                .iter()
                .find(|direction| {
                    direction.stops.contains(&stop_id) && direction.stops.last() != Some(&stop_id)
                })
                .or_else(|| {
                    route
                        .directions
                        .iter()
                        .find(|direction| direction.stops.contains(&stop_id))
                })
                .or_else(|| route.directions.first())
                .map(|direction| direction.direction)
        })
        .unwrap_or(1)
}

fn mtr_station_name(lines: &[mtr::Line], code: &str, lang: Lang) -> String {
    lines
        .iter()
        .flat_map(|line| &line.stations)
        .find(|station| station.code == code)
        .map(|station| i18n::display_name(lang, &station.chinese, &station.english).into_owned())
        .unwrap_or_else(|| code.to_owned())
}

/// One grip-drag in progress on the favourites list: the row height measured
/// at drag start plus the item's logical position, so each move recomputes
/// the target index from total displacement instead of accumulating drift.
#[derive(Clone, Copy)]
struct FavouriteDrag {
    pointer_id: i32,
    start_y: f64,
    row_height: f64,
    from: usize,
    current: usize,
}

fn performance_status_summary(lang: Lang) -> String {
    let Some(tier) = PERFORMANCE_TIER_STATE() else {
        return text(lang, Text::PerformanceStatusPending).to_owned();
    };
    let tier_label = match tier {
        0 => text(lang, Text::PerformanceTierHigh),
        1 => text(lang, Text::PerformanceTierBalanced),
        2 => text(lang, Text::PerformanceTierLow),
        _ => text(lang, Text::PerformanceTierCritical),
    };
    let thermal_label = match THERMAL_STATUS_STATE().unwrap_or(0) {
        0 => text(lang, Text::ThermalLevelNone),
        1 => text(lang, Text::ThermalLevelLight),
        2 => text(lang, Text::ThermalLevelModerate),
        3 => text(lang, Text::ThermalLevelSevere),
        4 => text(lang, Text::ThermalLevelCritical),
        5 => text(lang, Text::ThermalLevelEmergency),
        _ => text(lang, Text::ThermalLevelShutdown),
    };
    let mut summary = format!("{tier_label} · {thermal_label}");
    if let Some(headroom) = THERMAL_HEADROOM_STATE() {
        summary.push_str(&format!(
            " · {} {:.0}%",
            text(lang, Text::ThermalHeadroomLabel),
            headroom * 100.0
        ));
    }
    summary
}

#[component]
fn SettingsSheet(
    mut language: Signal<Lang>,
    mut search_animation: Signal<store::SearchAnimation>,
    mut performance_mode: Signal<store::PerformanceMode>,
    mut thermal_optimization: Signal<bool>,
    mut cloud_routing: Signal<bool>,
    mut unified_route_design: Signal<bool>,
    on_close: EventHandler<()>,
) -> Element {
    let lang = language();
    rsx! {
        div { class: "sheet-backdrop favourites-backdrop settings-backdrop",
            section {
                class: "favourites-sheet settings-sheet",
                role: "dialog",
                aria_modal: true,
                aria_label: text(lang, Text::SettingsTitle),
                "data-draggable-sheet": "settings",
                div { class: "card-grip", "data-sheet-grip": "", aria_hidden: true }
                header { class: "favourites-header", "data-sheet-grip": "",
                    div { class: "favourites-header-side" }
                    h2 { "{text(lang, Text::SettingsTitle)}" }
                    div { class: "favourites-header-side end",
                        button {
                            class: "sheet-icon close favourites-close",
                            "data-sheet-action": "",
                            aria_label: text(lang, Text::Close),
                            onclick: move |_| on_close.call(()),
                            CloseIcon {}
                        }
                    }
                }
                div { class: "settings-list",
                    section { class: "settings-row",
                        div { class: "settings-copy",
                            strong { "{text(lang, Text::SearchAnimationSetting)}" }
                        }
                        div {
                            class: "settings-segments settings-search-segments",
                            "data-selection": if search_animation() == store::SearchAnimation::A { "a" } else { "b" },
                            span { class: "settings-selection-pill", aria_hidden: "true" }
                            button {
                                class: if search_animation() == store::SearchAnimation::A { "settings-segment selected" } else { "settings-segment" },
                                aria_pressed: search_animation() == store::SearchAnimation::A,
                                onclick: move |_| {
                                    haptic(Haptic::Light);
                                    search_animation.set(store::SearchAnimation::A);
                                    persist_settings_update(|settings| {
                                        settings.search_animation = store::SearchAnimation::A;
                                    });
                                },
                                "{text(lang, Text::AnimationA)}"
                            }
                            button {
                                class: if search_animation() == store::SearchAnimation::B { "settings-segment selected" } else { "settings-segment" },
                                aria_pressed: search_animation() == store::SearchAnimation::B,
                                onclick: move |_| {
                                    haptic(Haptic::Light);
                                    search_animation.set(store::SearchAnimation::B);
                                    persist_settings_update(|settings| {
                                        settings.search_animation = store::SearchAnimation::B;
                                    });
                                },
                                "{text(lang, Text::AnimationB)}"
                            }
                        }
                    }
                    section { class: "settings-row",
                        div { class: "settings-copy",
                            strong { "{text(lang, Text::PerformanceModeSetting)}" }
                            p { "{text(lang, Text::PerformanceModeHint)}" }
                        }
                        div { class: "settings-segments",
                            for (mode, label) in [
                                (store::PerformanceMode::Auto, text(lang, Text::PerformanceAuto)),
                                (store::PerformanceMode::On, text(lang, Text::PerformanceOn)),
                                (store::PerformanceMode::Off, text(lang, Text::PerformanceOff)),
                            ] {
                                button {
                                    key: "{label}",
                                    class: if performance_mode() == mode { "settings-segment selected" } else { "settings-segment" },
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        performance_mode.set(mode);
                                        persist_settings_update(move |settings| {
                                            settings.performance_mode = mode;
                                        });
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                    section { class: "settings-row",
                        div { class: "settings-copy",
                            strong { "{text(lang, Text::CloudRoutingSetting)}" }
                            p { "{text(lang, Text::CloudRoutingHint)}" }
                        }
                        button {
                            class: if cloud_routing() { "settings-toggle selected" } else { "settings-toggle" },
                            role: "switch",
                            aria_label: text(lang, Text::CloudRoutingSetting),
                            aria_checked: cloud_routing(),
                            onclick: move |_| {
                                haptic(Haptic::Light);
                                let next = !cloud_routing();
                                cloud_routing.set(next);
                                persist_settings_update(move |settings| {
                                    settings.cloud_routing = next;
                                });
                            },
                            span { class: "settings-toggle-thumb" }
                        }
                    }
                    section { class: "settings-row",
                        div { class: "settings-copy",
                            strong { "{text(lang, Text::UnifiedRouteDesignSetting)}" }
                            p { "{text(lang, Text::UnifiedRouteDesignHint)}" }
                        }
                        button {
                            class: if unified_route_design() { "settings-toggle selected" } else { "settings-toggle" },
                            role: "switch",
                            aria_label: text(lang, Text::UnifiedRouteDesignSetting),
                            aria_checked: unified_route_design(),
                            onclick: move |_| {
                                haptic(Haptic::Light);
                                let next = !unified_route_design();
                                unified_route_design.set(next);
                                persist_settings_update(move |settings| {
                                    settings.unified_route_design = next;
                                });
                            },
                            span { class: "settings-toggle-thumb" }
                        }
                    }
                    section { class: "settings-row",
                        div { class: "settings-copy",
                            strong { "{text(lang, Text::ThermalOptimizationSetting)}" }
                            p { "{text(lang, Text::ThermalOptimizationHint)}" }
                        }
                        button {
                            class: if thermal_optimization() { "settings-toggle selected" } else { "settings-toggle" },
                            role: "switch",
                            aria_label: text(lang, Text::ThermalOptimizationSetting),
                            aria_checked: thermal_optimization(),
                            onclick: move |_| {
                                haptic(Haptic::Light);
                                let next = !thermal_optimization();
                                thermal_optimization.set(next);
                                persist_settings_update(move |settings| {
                                    settings.thermal_optimization = next;
                                });
                            },
                            span { class: "settings-toggle-thumb" }
                        }
                    }
                    section { class: "settings-row",
                        div { class: "settings-copy",
                            strong { "{text(lang, Text::PerformanceStatusSetting)}" }
                            p { "{performance_status_summary(lang)}" }
                        }
                    }
                    section { class: "settings-row",
                        div { class: "settings-copy",
                            strong { "{text(lang, Text::LanguageSetting)}" }
                        }
                        div { class: "settings-segments",
                            button {
                                class: if lang == Lang::ZhHk { "settings-segment selected" } else { "settings-segment" },
                                onclick: move |_| {
                                    haptic(Haptic::Light);
                                    language.set(Lang::ZhHk);
                                    persist_settings_update(|settings| {
                                        settings.language = store::Language::ZhHk;
                                    });
                                },
                                "中文"
                            }
                            button {
                                class: if lang == Lang::En { "settings-segment selected" } else { "settings-segment" },
                                onclick: move |_| {
                                    haptic(Haptic::Light);
                                    language.set(Lang::En);
                                    persist_settings_update(|settings| {
                                        settings.language = store::Language::En;
                                    });
                                },
                                "English"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn FavouritesSheet(
    favourites: Signal<Vec<Favourite>>,
    revision: u64,
    lang: Lang,
    on_close: EventHandler<()>,
    on_remove: EventHandler<Favourite>,
    on_open: EventHandler<Favourite>,
) -> Element {
    let items = favourites();
    let item_count = items.len();
    let mut editing = use_signal(|| false);
    let mut drag = use_signal(|| None::<FavouriteDrag>);
    let mut finish_drag = move || {
        if drag.write().take().is_some() {
            store::save(&favourites.peek());
        }
    };
    rsx! {
        div {
            class: "sheet-backdrop favourites-backdrop",
            onpointerdown: move |event| {
                // A fresh pointerdown while a drag is still active can only
                // mean the old drag's release was lost in the reordered DOM
                // — a single pointer cannot press twice, and reorder is a
                // one-handed gesture. Finish it instead of leaving the card
                // lifted in the dragging state forever.
                if drag().is_some_and(|state| state.pointer_id != event.pointer_id()) {
                    finish_drag();
                }
            },
            onpointermove: move |event| {
                let Some(state) = drag() else {
                    return;
                };
                if event.pointer_id() != state.pointer_id {
                    return;
                }
                let travelled = event.client_coordinates().y - state.start_y;
                let steps = (travelled / state.row_height).round() as isize;
                let last = item_count.saturating_sub(1) as isize;
                let target = (state.from as isize + steps).clamp(0, last) as usize;
                if target != state.current {
                    store::reorder(&mut favourites.write(), state.current, target);
                    if let Some(state) = drag.write().as_mut() {
                        state.current = target;
                    }
                    // Save on every step, not just at release: a lost
                    // pointerup must not roll the order back on restart.
                    store::save(&favourites.peek());
                }
            },
            onpointerup: move |event| {
                if drag().is_some_and(|state| state.pointer_id == event.pointer_id()) {
                    finish_drag();
                }
            },
            onpointercancel: move |_| finish_drag(),
            section {
                class: "favourites-sheet",
                "data-editing": editing().then_some(""),
                role: "dialog",
                aria_modal: true,
                aria_label: text(lang, Text::Favourites),
                "data-draggable-sheet": "favourites",
                div { class: "card-grip", "data-sheet-grip": "", aria_hidden: true }
                header { class: "favourites-header", "data-sheet-grip": "",
                    div { class: "favourites-header-side",
                        if item_count > 0 {
                            button {
                                class: "favourites-edit",
                                aria_label: text(lang, if editing() { Text::Done } else { Text::Edit }),
                                onclick: move |_| {
                                    haptic(Haptic::Light);
                                    if editing() {
                                        finish_drag();
                                    }
                                    editing.toggle();
                                },
                                {text(lang, if editing() { Text::Done } else { Text::Edit })}
                            }
                        }
                    }
                    h2 { "{text(lang, Text::Favourites)}" }
                    div { class: "favourites-header-side end",
                        button {
                            class: "sheet-icon close favourites-close",
                            "data-sheet-action": "",
                            aria_label: text(lang, Text::Close),
                            onclick: move |_| on_close.call(()),
                            CloseIcon {}
                        }
                    }
                }
                if items.is_empty() {
                    div { class: "favourites-empty", "data-sheet-grip": "",
                        BookmarkIcon {}
                        strong { "{text(lang, Text::NoFavourites)}" }
                        p { "{text(lang, Text::SaveFrequentStops)}" }
                        p { class: "favourites-empty-hint", "{text(lang, Text::FavouritesHelp)}" }
                    }
                } else {
                    div { class: "favourites-list",
                        for (index, item) in items.iter().enumerate() {
                            {
                                let key = serde_json::to_string(&item).unwrap_or_else(|_| item.title(lang));
                                rsx! {
                                    FavouriteCard {
                                        key: "{key}",
                                        index,
                                        item: item.clone(),
                                        revision,
                                        lang,
                                        editing: editing(),
                                        drag,
                                        on_open: move |item| on_open.call(item),
                                        on_remove: move |item| on_remove.call(item),
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn FavouriteCardBody(item: Favourite, lang: Lang) -> Element {
    let badge = favourite_badge(&item, lang);
    let colour = favourite_colour(&item);
    let colour_dark = darken_hex(colour);
    let name = favourite_stop_name(&item, lang);
    rsx! {
        match &item {
            Favourite::Mtr { line, .. } => rsx! {
                div { class: "nearby-line-info",
                    style: "color: {colour};",
                    img {
                        class: "nearby-mtr-mark",
                        src: asset!("/assets/logos/mtr.svg"),
                        alt: "MTR",
                    }
                    span {
                        class: "nearby-line-pill",
                        style: "background-image: linear-gradient(180deg, currentcolor 0%, {colour_dark} 100%);",
                        span { "{i18n::mtr_line_name(lang, line)}" }
                    }
                }
            },
            Favourite::Lrt { route, .. } => rsx! {
                div { class: "nearby-line-info",
                    style: "color: {colour};",
                    img {
                        class: "nearby-mtr-mark",
                        src: asset!("/assets/logos/mtr.svg"),
                        alt: "MTR",
                    }
                    // Route-page saves show their bound route like an MTR
                    // line pill. Station bookmarks carry no route, and a
                    // plain "輕鐵" pill would repeat the mode label right
                    // beside it — so they show the roundel on its own.
                    if let Some(route) = route {
                        span {
                            class: "nearby-line-pill",
                            style: "background-image: linear-gradient(180deg, currentcolor 0%, {colour_dark} 100%);",
                            span { "{route}" }
                        }
                    }
                }
            },
            _ => rsx! {
                strong {
                    class: "nearby-route-number",
                    style: "color: {colour};",
                    "{badge}"
                }
            },
        }
        div { class: "nearby-description",
            span { class: "nearby-destination",
                ArrivalArrowIcon {}
                span { class: "nearby-destination-text", "{favourite_mode_label(&item, lang)}" }
            }
            strong { "{name}" }
        }
    }
}

#[component]
fn FavouriteCard(
    index: usize,
    item: Favourite,
    revision: u64,
    lang: Lang,
    editing: bool,
    mut drag: Signal<Option<FavouriteDrag>>,
    on_open: EventHandler<Favourite>,
    on_remove: EventHandler<Favourite>,
) -> Element {
    let etas = use_signal(|| vec![text(lang, Text::Loading).to_owned()]);
    let mut refresh_task = use_signal(|| None::<Task>);
    let item_for_refresh = item.clone();
    use_effect(use_reactive!(|(item_for_refresh, revision)| {
        let _ = revision;
        if let Some(previous) = refresh_task.write().take() {
            previous.cancel();
        }
        let item = item_for_refresh.clone();
        let mut etas = etas;
        refresh_task.set(Some(spawn(async move {
            etas.set(favourite_etas(&item, lang).await);
        })));
    }));
    let title = item.title(lang);
    let dragging = drag().is_some_and(|state| state.current == index);
    if editing {
        rsx! {
            article {
                class: if dragging { "favourite-card editing dragging" } else { "favourite-card editing" },
                button {
                    class: "favourite-remove",
                    aria_label: "{text(lang, Text::RemoveFavourite)} · {title}",
                    onclick: move |_| {
                        haptic(Haptic::Soft);
                        on_remove.call(item.clone());
                    },
                    AssetMaskIcon {
                        src: asset!("/assets/icons/minus.svg").to_string()
                    }
                }
                FavouriteCardBody { item: item.clone(), lang }
                button {
                    class: "favourite-grip",
                    aria_label: text(lang, Text::ReorderFavourite),
                    onpointerdown: move |event| {
                        if !event.is_primary() {
                            return;
                        }
                        let start_y = event.client_coordinates().y;
                        let pointer_id = event.pointer_id();
                        haptic(Haptic::Light);
                        // The drag state must exist from the very first
                        // frame: the pointerup ending a quick drag can land
                        // before the async measurement roundtrip finishes,
                        // and a state that appears after its own release is
                        // never cleared — the card stayed lifted in the
                        // dragging state forever.
                        drag.set(Some(FavouriteDrag {
                            pointer_id,
                            start_y,
                            row_height: 64.0,
                            from: index,
                            current: index,
                        }));
                        spawn(async move {
                            let evaluation = document::eval(&format!(
                                "try {{ document.querySelectorAll(\".favourite-grip\")[{index}].setPointerCapture({pointer_id}); }} catch (_) {{}}\
                                 const card = document.querySelector(\".favourites-list .favourite-card\");\
                                 return card ? card.getBoundingClientRect().height + 9 : 0;"
                            ));
                            let Ok(height) = evaluation.join::<f64>().await else {
                                return;
                            };
                            if height < 8.0 {
                                return;
                            }
                            // Refine the measurement only while this drag is
                            // still active — writing into a later drag (or
                            // resurrecting a finished one) corrupts the state.
                            if let Some(state) = drag.write().as_mut() {
                                if state.pointer_id == pointer_id {
                                    state.row_height = height;
                                }
                            }
                        });
                    },
                    AssetMaskIcon {
                        src: asset!("/assets/icons/list.svg").to_string()
                    }
                }
            }
        }
    } else {
        rsx! {
            button {
                class: "favourite-card",
                aria_label: "{title}",
                onclick: move |_| {
                    haptic(Haptic::Light);
                    on_open.call(item.clone());
                },
                FavouriteCardBody { item: item.clone(), lang }
                span { class: "favourite-etas",
                    for (eta_index, label) in etas().into_iter().enumerate() {
                        span {
                            key: "eta-{eta_index}",
                            class: if eta_index == 0 { "favourite-eta" } else { "favourite-eta next" },
                            "{label}"
                        }
                    }
                }
            }
        }
    }
}

fn favourite_badge(item: &Favourite, lang: Lang) -> String {
    match item {
        Favourite::Bus { route, .. } => route.clone(),
        Favourite::Minibus { route_code, .. } => route_code.clone(),
        Favourite::Mtr { line, .. } => line.clone(),
        Favourite::Lrt { .. } => text(lang, Text::LightRail).to_owned(),
        Favourite::Tram { .. } => text(lang, Text::Tram).to_owned(),
    }
}

fn favourite_colour(item: &Favourite) -> &'static str {
    match item {
        Favourite::Bus { company, .. } if company == "KMB" => "#EE171F",
        Favourite::Bus { .. } => "#0053B9",
        Favourite::Minibus { .. } => "#34C759",
        Favourite::Mtr { line, .. } => mtr::line_colour(line),
        // Same gold the LRT route page and search cards use — the card now
        // matches the page it opens instead of the old green pin colour.
        Favourite::Lrt { .. } => "#B6930E",
        Favourite::Tram { .. } => TRAM_LINE_COLOUR,
    }
}

fn favourite_stop_name(item: &Favourite, lang: Lang) -> String {
    match item {
        Favourite::Bus {
            route,
            stop_name,
            stop_name_en,
            ..
        } => format!(
            "{route} · {}",
            i18n::display_name(lang, stop_name, stop_name_en)
        ),
        Favourite::Minibus {
            stop_name,
            stop_name_en,
            ..
        } => i18n::display_name(lang, stop_name, stop_name_en).into_owned(),
        Favourite::Mtr {
            station_name,
            station_name_en,
            ..
        }
        | Favourite::Lrt {
            station_name,
            station_name_en,
            ..
        } => i18n::display_name(lang, station_name, station_name_en).into_owned(),
        Favourite::Tram {
            stop_name,
            stop_name_en,
            ..
        } => i18n::display_name(lang, stop_name, stop_name_en).into_owned(),
    }
}

fn favourite_mode_label(item: &Favourite, lang: Lang) -> &'static str {
    if let Favourite::Tram { .. } = item {
        return text(lang, Text::Tram);
    }
    i18n::operator_name(
        lang,
        match item {
            Favourite::Bus { company, .. } if company == "KMB" => i18n::Operator::Kmb,
            Favourite::Bus { .. } => i18n::Operator::Citybus,
            Favourite::Minibus { .. } => i18n::Operator::GreenMinibus,
            Favourite::Mtr { .. } => i18n::Operator::Mtr,
            Favourite::Lrt { .. } => i18n::Operator::LightRail,
            Favourite::Tram { .. } => unreachable!("handled above"),
        },
    )
}

/// Upcoming departure minutes for a bus bookmark, merged across both
/// operators on joint routes. A bookmark pins one company, but either
/// operator's feed only covers its own departures — the partner often
/// operates every upcoming sailing on a cross-harbour route, and a
/// single-operator lookup then sat on "no data" while buses were in fact
/// on their way. The counterpart's stop id comes from the joint alias
/// table (the operators number the same physical stop differently).
async fn bus_favourite_minutes(
    route: &str,
    company: &str,
    direction: &str,
    service_type: &str,
    stop_id: &str,
) -> Vec<i64> {
    use crate::api::catalog::{self, Operator};
    let mut minutes: Vec<i64> = Vec::new();
    let joint = catalog::routes()
        .iter()
        .any(|row| row.id == route && !row.joint_direction.is_empty());
    if company == "KMB" {
        if let Ok(etas) = kmb::stop_eta(stop_id, route, service_type).await {
            minutes.extend(
                api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                    .into_iter()
                    .filter_map(|eta| api::minutes_until(eta.eta.as_deref())),
            );
        }
        if joint {
            let ctb_direction = catalog::routes()
                .iter()
                .find(|row| {
                    row.operator == Operator::Kmb
                        && row.id == route
                        && row.direction == direction
                        && row.service_type() == service_type
                })
                .map(|row| row.joint_direction.clone())
                .filter(|direction| !direction.is_empty());
            let ctb_stop = ctb_direction.as_deref().and_then(|ctb_direction| {
                resolve_joint_counterpart_stop(
                    route,
                    direction,
                    service_type,
                    stop_id,
                    Operator::Kmb,
                    ctb_direction,
                )
            });
            if let (Some(ctb_stop), Some(ctb_direction)) = (ctb_stop, ctb_direction) {
                if let Ok(ctb_etas) = ctb::etas(&ctb_stop, route).await {
                    minutes.extend(
                        api::filter_direction(ctb_etas, &ctb_direction, |eta| {
                            eta.dir.as_deref()
                        })
                        .into_iter()
                        .filter_map(|eta| api::minutes_until(eta.eta.as_deref())),
                    );
                }
            }
        }
    } else {
        if let Ok(etas) = ctb::etas(stop_id, route).await {
            minutes.extend(
                api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                    .into_iter()
                    .filter_map(|eta| api::minutes_until(eta.eta.as_deref())),
            );
        }
        if joint {
            let kmb_direction = catalog::routes()
                .iter()
                .find(|row| {
                    row.operator == Operator::Ctb
                        && row.id == route
                        && row.direction == direction
                        && row.service_type() == service_type
                })
                .map(|row| row.joint_direction.clone())
                .filter(|direction| !direction.is_empty());
            let kmb_stop = kmb_direction.as_deref().and_then(|kmb_direction| {
                resolve_joint_counterpart_stop(
                    route,
                    direction,
                    service_type,
                    stop_id,
                    Operator::Ctb,
                    kmb_direction,
                )
            });
            if let (Some(kmb_stop), Some(kmb_direction)) = (kmb_stop, kmb_direction) {
                if let Ok(kmb_etas) = kmb::stop_eta(&kmb_stop, route, service_type).await {
                    minutes.extend(
                        api::filter_direction(kmb_etas, &kmb_direction, |eta| {
                            eta.dir.as_deref()
                        })
                        .into_iter()
                        .filter_map(|eta| api::minutes_until(eta.eta.as_deref())),
                    );
                }
            }
        }
    }
    minutes.sort_unstable();
    minutes.truncate(2);
    minutes
}

/// The stop the partner operator uses for the same boarding point on a joint
/// route. The alias table cannot answer this: it keeps one entry per Citybus
/// stop across every route and its sequence pairing breaks when variants
/// skip stops. Matching inside the same route, direction and service type —
/// by coordinates first, then by sequence number — mirrors the detail page.
fn resolve_joint_counterpart_stop(
    route: &str,
    direction: &str,
    service_type: &str,
    stop_id: &str,
    own: crate::api::catalog::Operator,
    counterpart_direction: &str,
) -> Option<String> {
    use crate::api::catalog::Operator;
    let other = match own {
        Operator::Kmb => Operator::Ctb,
        _ => Operator::Kmb,
    };
    let mine: Vec<(u32, &catalog::Stop)> =
        catalog::route_stops(own, route, direction, service_type)?.collect();
    let own_stop = mine.iter().find(|(_, stop)| stop.id == stop_id)?.1;
    if !own_stop.lat.is_finite() || !own_stop.lon.is_finite() {
        return None;
    }
    // The operators number their variants independently — a KMB service
    // type 1 can be the CTB service type 2 — so no single counterpart
    // service type is ever right, and sequence numbers only align inside
    // one. Every variant's stops form the candidate pool and coordinates
    // alone decide: a sequence fallback across variants can pair the
    // boarding point with a stop some sailings skip entirely.
    // Nearby but distinct stops crowd the same corridor (Yan Shing Court
    // vs King Shing Court), so distance alone is not enough evidence: a
    // shared stop name is the pairing signal, and a bare coordinate match
    // only counts inside same-pole range.
    let normalize = |name: &str| {
        name.chars()
            .filter(|ch| ch.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let own_en = normalize(&own_stop.name_en);
    let own_tc = normalize(&own_stop.name_tc);
    // Operators suffix the same physical stop differently — Citybus
    // appends the road ("Hong Fu House Cheung Hong Estate, Chung Mei
    // Road") where KMB stops at the estate name — so a shared name is
    // equality or a decent-length prefix either way round.
    let name_match = |a: &str, b: &str| {
        !a.is_empty()
            && !b.is_empty()
            && (a == b
                || (a.len().min(b.len()) >= 5 && (a.starts_with(b) || b.starts_with(a))))
    };
    let mut candidates: Vec<(f64, bool, String)> = Vec::new();
    for row in catalog::routes().iter().filter(|row| {
        row.operator == other && row.id == route && row.direction == counterpart_direction
    }) {
        let Some(stops) =
            catalog::route_stops(other, route, counterpart_direction, &row.service_type())
        else {
            continue;
        };
        for (_, stop) in stops {
            if !stop.lat.is_finite() || !stop.lon.is_finite() {
                continue;
            }
            let distance = api::shape::haversine_m(
                (own_stop.lat, own_stop.lon),
                (stop.lat, stop.lon),
            );
            if distance > 250.0 {
                continue;
            }
            let shared_name = name_match(&normalize(&stop.name_en), &own_en)
                || name_match(&normalize(&stop.name_tc), &own_tc);
            candidates.push((distance, shared_name, stop.id.clone()));
        }
    }
    // Distance tiers dominate; the name signal only breaks ties inside a
    // tier. A weak prefix hit further out (Shun Lee Estate vs Lee Ming
    // House, 170m) must never beat the co-located terminus at 0m.
    let nearest = |pool: &mut Vec<(f64, bool, String)>| {
        pool.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then(a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        });
        pool.first().map(|(_, _, id)| id.clone())
    };
    let mut pole: Vec<(f64, bool, String)> =
        candidates.iter().filter(|c| c.0 <= 80.0).cloned().collect();
    if !pole.is_empty() {
        return nearest(&mut pole);
    }
    let mut named: Vec<(f64, bool, String)> =
        candidates.into_iter().filter(|c| c.1).collect();
    nearest(&mut named)
}

/// Up to two upcoming departures for a bookmark card; a lone fallback label
/// keeps the slot honest when the feed has nothing.
async fn favourite_etas(item: &Favourite, lang: Lang) -> Vec<String> {
    let fallback = || vec![i18n::format_minutes(lang, None)];
    match item {
        Favourite::Bus {
            route,
            company,
            direction,
            service_type,
            stop_id,
            ..
        } => {
            let minutes =
                bus_favourite_minutes(route, company, direction, service_type, stop_id).await;
            let labels = minutes
                .into_iter()
                .map(|minutes| i18n::format_minutes(lang, Some(minutes)))
                .collect::<Vec<_>>();
            if labels.is_empty() {
                fallback()
            } else {
                labels
            }
        }
        Favourite::Minibus {
            route_id,
            route_seq,
            stop_seq,
            ..
        } => gmb::eta(route_id, route_seq, stop_seq)
            .await
            .ok()
            .map(|etas| {
                let labels = etas
                    .into_iter()
                    .take(2)
                    .map(|eta| i18n::format_minutes(lang, api::minutes_until(eta.eta.as_deref())))
                    .collect::<Vec<_>>();
                if labels.is_empty() {
                    fallback()
                } else {
                    labels
                }
            })
            .unwrap_or_else(fallback),
        // Route-page saves keep their bound: the card shows the next trains
        // in that direction only. Older station-level saves keep one label
        // per platform.
        Favourite::Mtr {
            line,
            station,
            direction,
            ..
        } => mtr::schedule(line, station)
            .await
            .ok()
            .map(|schedule| {
                // `up` lists the direction-2 bound, `down` direction-1 — the
                // same mapping the route timetable uses. Station-sheet and
                // older saves keep one row per direction.
                let trains = match *direction {
                    Some(2) => schedule.up.iter().take(2).collect::<Vec<_>>(),
                    Some(_) => schedule.down.iter().take(2).collect::<Vec<_>>(),
                    None => [schedule.up.first(), schedule.down.first()]
                        .into_iter()
                        .flatten()
                        .collect(),
                };
                let labels = trains
                    .into_iter()
                    .map(|train| i18n::format_minutes(lang, train.minutes()))
                    .collect::<Vec<_>>();
                if labels.is_empty() {
                    vec![i18n::format_minutes(lang, None)]
                } else {
                    labels
                }
            })
            .unwrap_or_else(|| vec![i18n::format_minutes(lang, None)]),
        Favourite::Lrt {
            station_id,
            route,
            direction,
            ..
        } => lrt::schedule(station_id)
            .await
            .ok()
            .map(|schedule| {
                // Route-page saves keep their route and bound: match the
                // timetable's route + destination filter so the card only
                // advertises trains it opens.
                let terminus = match (route.as_deref(), *direction) {
                    (Some(code), Some(bound)) => api::rail_data::light_rail_route(code)
                        .and_then(|route| {
                            route
                                .directions
                                .iter()
                                .find(|candidate| candidate.direction == bound)
                        })
                        .and_then(|bound| bound.stops.last())
                        .and_then(|stop| api::rail_data::light_rail_stop(*stop))
                        .map(|stop| stop.name_zh),
                    _ => None,
                };
                let mut minutes = schedule
                    .platform_list
                    .iter()
                    .flat_map(|platform| platform.route_list.iter())
                    .filter(|lrt_route| {
                        route
                            .as_deref()
                            .is_none_or(|code| lrt_route.route_no == code)
                    })
                    .filter(|lrt_route| {
                        terminus.is_none_or(|name| lrt_route.dest_ch.contains(name))
                    })
                    .filter_map(|lrt_route| lrt::arrival_minutes(&lrt_route.time_ch))
                    .collect::<Vec<_>>();
                minutes.sort_unstable();
                minutes.dedup();
                let labels = minutes
                    .into_iter()
                    .take(2)
                    .map(|minutes| i18n::format_minutes(lang, Some(minutes)))
                    .collect::<Vec<_>>();
                if labels.is_empty() {
                    fallback()
                } else {
                    labels
                }
            })
            .unwrap_or_else(fallback),
        Favourite::Tram { code, .. } => {
            // Termini/loop stops return the same rows for both bounds: drop a
            // later-bound row only when an identical one was already kept, so
            // genuinely tied departures within a bound still show.
            let fetches = tram::stop_directions(code)
                .iter()
                .copied()
                .map(|direction| {
                    let code = code.clone();
                    async move { tram::upcoming_departures(&code, direction).await }
                });
            let mut kept: Vec<(i64, String, bool, Option<i64>)> = Vec::new();
            for result in join_all(fetches).await {
                for departure in result.unwrap_or_default() {
                    let key = (
                        departure.minutes_until,
                        departure.destination_code,
                        departure.scheduled,
                        departure.tram_no,
                    );
                    if !kept.contains(&key) {
                        kept.push(key);
                    }
                }
            }
            kept.sort_unstable();
            let labels = kept
                .into_iter()
                .take(2)
                .map(|(minutes, ..)| i18n::format_minutes(lang, Some(minutes)))
                .collect::<Vec<_>>();
            if labels.is_empty() {
                vec![i18n::format_minutes(lang, None)]
            } else {
                labels
            }
        }
    }
}

/// Opens the detail surface a bookmark points at: every mode goes to the same
/// route page a nearby/search row would open, on the saved stop. Bookmarks
/// saved before directions were stored (or on a station sheet) fall back to a
/// bundled default bound.
fn open_favourite(
    screen: Signal<Screen>,
    navigation_stack: Signal<Vec<Screen>>,
    mut selected_stop: Signal<Option<String>>,
    mut stop_history: Signal<Vec<String>>,
    mut initial_stop: Signal<Option<String>>,
    bus_routes: &[BusRoute],
    item: Favourite,
) {
    haptic(Haptic::Light);
    selected_stop.set(None);
    stop_history.set(Vec::new());
    let next = match item {
        Favourite::Bus {
            route,
            company,
            direction,
            service_type,
            stop_id,
            stop_name,
            stop_name_en,
        } => {
            let company = if company == "KMB" {
                BusCompany::Kmb
            } else {
                BusCompany::Ctb
            };
            let selection = bus_routes
                .iter()
                .find(|candidate| {
                    candidate.company == company
                        && candidate.route == route
                        && candidate.direction == direction
                        && candidate.service_type == service_type
                })
                .cloned()
                .unwrap_or_else(|| {
                    let operator = if company == BusCompany::Kmb {
                        catalog::Operator::Kmb
                    } else {
                        catalog::Operator::Ctb
                    };
                    BusRoute {
                        route: route.clone(),
                        company,
                        direction: direction.clone(),
                        service_type: service_type.clone(),
                        origin: stop_name.clone(),
                        destination: catalog::direction_destination(operator, &route, &direction)
                            .unwrap_or_default()
                            .to_owned(),
                        origin_en: stop_name_en.clone(),
                        destination_en: catalog::direction_destination_en(
                            operator, &route, &direction,
                        )
                        .unwrap_or_default()
                        .to_owned(),
                        joint: false,
                    }
                });
            initial_stop.set((!stop_id.is_empty()).then_some(stop_id));
            Screen::Route(RouteSelection::Bus(selection))
        }
        Favourite::Minibus {
            route_id,
            route_code,
            route_seq,
            stop_id,
            stop_name,
            stop_name_en,
            ..
        } => {
            // Saved favourites carry no region: find the region whose bundled
            // variants contain this route_id, then rebuild the same
            // choice/alternatives pair the nearby departures handler makes.
            let mut region = "HKI";
            let mut options = Vec::new();
            for candidate in ["HKI", "KLN", "NT"] {
                let variants = catalog::gmb_variants(candidate, &route_code);
                if variants.is_empty() {
                    continue;
                }
                let summary = gmb::RouteSummary {
                    region: candidate.to_owned(),
                    route_code: route_code.clone(),
                    route_id: route_id.clone(),
                };
                let candidates = gmb_options(&summary, variants);
                if candidates.iter().any(|option| option.route_id == route_id) {
                    region = candidate;
                    options = candidates;
                    break;
                }
                if options.is_empty() {
                    region = candidate;
                    options = candidates;
                }
            }
            let choice = options
                .iter()
                .find(|option| option.route_id == route_id && option.route_seq == route_seq)
                .or_else(|| options.iter().find(|option| option.route_id == route_id))
                .cloned()
                .unwrap_or_else(|| GmbOption {
                    region: region.to_owned(),
                    route_code: route_code.clone(),
                    route_id,
                    route_seq,
                    origin: stop_name.clone(),
                    destination: String::new(),
                    origin_en: stop_name_en.clone(),
                    destination_en: String::new(),
                    description: String::new(),
                    show_variant: false,
                });
            let alternatives = if options.is_empty() {
                vec![choice.clone()]
            } else {
                options
            };
            initial_stop.set((!stop_id.is_empty()).then_some(stop_id));
            Screen::Route(RouteSelection::Gmb {
                choice,
                alternatives,
            })
        }
        Favourite::Mtr {
            line,
            station,
            direction,
            ..
        } => {
            let direction = direction.unwrap_or_else(|| {
                // Direction-1 (down-track) sequences end at their termini, so a
                // bookmark there would open an arrival-only bound. Branch
                // sequences count too: on TKL the LOHAS Park branch ends at
                // Tiu Keng Leng, not LOHAS Park, which is a down-track origin.
                let arrival_only = api::rail_data::mtr_line(&line).is_some_and(|line| {
                    let is_terminus =
                        |stops: &[&'static str]| stops.last().copied() == Some(station.as_str());
                    is_terminus(line.stations)
                        || line
                            .branches
                            .iter()
                            .any(|branch| is_terminus(branch.stations))
                });
                if arrival_only {
                    2
                } else {
                    1
                }
            });
            initial_stop.set((!station.is_empty()).then_some(station));
            Screen::Route(RouteSelection::Rail {
                code: line,
                light_rail: false,
                direction,
            })
        }
        Favourite::Lrt {
            station_id,
            route,
            direction,
            ..
        } => {
            let stop_id = station_id.parse::<u32>().unwrap_or_default();
            match route {
                Some(code) => {
                    let direction =
                        direction.unwrap_or_else(|| light_rail_direction(&code, stop_id));
                    initial_stop.set((!station_id.is_empty()).then_some(station_id));
                    Screen::Route(RouteSelection::Rail {
                        code,
                        light_rail: true,
                        direction,
                    })
                }
                None => {
                    // Station bookmark: its preview lists the soonest
                    // departures across every route, so open the route the
                    // live timetable says leaves first — same pick a map
                    // pin tap makes.
                    spawn(async move {
                        let Some((code, direction)) =
                            light_rail_open_target(&station_id, stop_id).await
                        else {
                            return;
                        };
                        initial_stop.set(Some(station_id));
                        push_navigation(
                            screen,
                            navigation_stack,
                            Screen::Route(RouteSelection::Rail {
                                code,
                                light_rail: true,
                                direction,
                            }),
                        );
                    });
                    return;
                }
            }
        }
        Favourite::Tram { code, .. } => {
            spawn(async move {
                let direction = tram::open_direction(&code).await;
                initial_stop.set(Some(code));
                push_navigation(
                    screen,
                    navigation_stack,
                    Screen::Route(RouteSelection::Tram { direction }),
                );
            });
            return;
        }
    };
    push_navigation(screen, navigation_stack, next);
}

/// Line colour for a journey leg, matching the operator colours used by the
/// rest of the app (nearby rows, search results).
/// Picker/detail label for a ride leg. `route_label` is empty for operators
/// whose GTFS feed publishes no short name (every ferry, tram and the Peak
/// Tram) — the bundled pack is built from short names only — so fall back to
/// the localized operator name rather than rendering a bare dash.
fn journey_leg_label(operator: api::journey::Operator, route: &str, lang: Lang) -> Cow<'_, str> {
    use api::journey::Operator;
    // `route_label` names MTR lines in Chinese for Wheels parity; in an
    // English UI the line's English name is the readable label instead.
    if operator == Operator::Mtr && lang != Lang::ZhHk {
        if let Some(line) = crate::api::rail_data::mtr_line(route) {
            if !line.name_en.is_empty() {
                return Cow::Borrowed(line.name_en);
            }
        }
    }
    let label = api::journey::route_label(operator, route);
    // Ferries, trams and the Peak Tram have no public route number — the GTFS
    // feed only carries the English long name ("TSIM SHA TSUI - CENTRAL"). In
    // a Chinese UI that English string is noise: the leg already names the
    // piers/stops in Chinese below, so the pill speaks the operator instead.
    let foreign = matches!(
        operator,
        Operator::Ferry | Operator::Tram | Operator::PeakTram
    ) && lang == Lang::ZhHk
        && label.chars().all(|ch| ch.is_ascii());
    // Trams are the exception: the GTFS long name is the service's terminus
    // pairing ("SHAU KEI WAN - KENNEDY TOWN ($2 FOR JOYYOU …)"), which is how
    // riders tell apart the six overlapping services — translate it rather
    // than dropping it.
    if foreign && operator == Operator::Tram {
        if let Some(pairing) = tram_termini_tc(label) {
            return Cow::Owned(pairing);
        }
    }
    if label.is_empty() || foreign {
        return Cow::Borrowed(match operator {
            Operator::Ferry => text(lang, Text::Ferry),
            Operator::Tram | Operator::PeakTram => text(lang, Text::Tram),
            Operator::Mtr => text(lang, Text::Mtr),
            Operator::LightRail => text(lang, Text::LightRail),
            Operator::Gmb => text(lang, Text::GreenMinibus),
            _ => label,
        });
    }
    Cow::Borrowed(label)
}

/// The GTFS tram routes are the six fixed terminus pairings; their long names
/// carry fare-promotion noise ("… ($2 FOR JOYYOU CARD HOLDER AGED 60 TO 64)").
/// Translate the pairing into the terminus names riders see on the tram itself.
fn tram_termini_tc(label: &str) -> Option<String> {
    let base = label.split('(').next()?.trim();
    let (from, to) = base.split_once(" - ")?;
    let terminus = |name: &str| -> Option<&'static str> {
        Some(match name.trim() {
            "KENNEDY TOWN" => "堅尼地城",
            "SHEK TONG TSUI" => "石塘咀",
            "WESTERN MARKET" => "上環(西港城)",
            "CAUSEWAY BAY" => "銅鑼灣",
            "HAPPY VALLEY" => "跑馬地",
            "NORTH POINT" => "北角",
            "SHAU KEI WAN" => "筲箕灣",
            _ => return None,
        })
    };
    Some(format!("{} - {}", terminus(from)?, terminus(to)?))
}

fn journey_operator_colour(operator: api::journey::Operator, route: &str) -> &'static str {
    use api::journey::Operator;
    match operator {
        Operator::Kmb => "#EE171F",
        Operator::Citybus | Operator::JointBus => "#0053B9",
        Operator::Gmb => "#16834c",
        Operator::Mtr => mtr::line_colour(route),
        Operator::LightRail => "#B6930E",
        Operator::Tram | Operator::PeakTram => TRAM_LINE_COLOUR,
        Operator::Nlb => "#009b76",
        Operator::Ferry => "#3a87cf",
        Operator::LongWin => "#e87823",
        _ => "#536064",
    }
}

fn operator_icon(operator: api::journey::Operator) -> Element {
    use api::journey::Operator;
    match operator {
        Operator::Gmb => rsx! { MinibusIcon {} },
        Operator::Mtr => rsx! { MtrIcon {} },
        Operator::LightRail => rsx! { LrtIcon {} },
        Operator::Tram | Operator::PeakTram => rsx! { TramIcon {} },
        Operator::Ferry
        | Operator::DiscoveryBay
        | Operator::ParkIsland
        | Operator::CrossBoundary => rsx! {
            AssetMaskIcon { src: asset!("/assets/icons/ferry.svg").to_string() }
        },
        _ => rsx! {
            AssetMaskIcon { src: asset!("/assets/icons/chip-bus.svg").to_string() }
        },
    }
}

fn journey_segments(option: &api::journey::JourneyOption) -> Vec<map::JourneySegment> {
    option
        .itinerary
        .legs
        .iter()
        .enumerate()
        .flat_map(|(index, leg)| match leg {
            api::journey::Leg::Walk { from, to, .. } => option.adjusts[index]
                .walk_path
                .as_ref()
                .map(|paths| {
                    paths
                        .iter()
                        .map(|part| map::JourneySegment {
                            coordinates: part.iter().map(|point| [point.lon, point.lat]).collect(),
                            colour: "#17668b".to_owned(),
                            walk: true,
                            estimated: false,
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_else(|| {
                    vec![map::JourneySegment {
                        coordinates: vec![[from.lon, from.lat], [to.lon, to.lat]],
                        colour: "#657477".to_owned(),
                        walk: true,
                        estimated: true,
                    }]
                }),
            api::journey::Leg::Ride {
                operator,
                route,
                path,
                ..
            } => vec![map::JourneySegment {
                coordinates: path.iter().map(|point| [point.lon, point.lat]).collect(),
                colour: journey_operator_colour(*operator, route).to_owned(),
                walk: false,
                estimated: false,
            }],
        })
        .collect()
}

/// Fit bounds must include the true journey endpoints: walking paths snap
/// to the pedestrian network, but the pins stay where the user dropped
/// them — a destination in a park or off the road network otherwise falls
/// outside the fitted bounds and hides behind the sheet.
fn journey_endpoint_points(option: &api::journey::JourneyOption) -> Vec<[f64; 2]> {
    let mut points = Vec::new();
    if let Some(api::journey::Leg::Walk { from, .. }) = option.itinerary.legs.first() {
        points.push([from.lon, from.lat]);
    }
    if let Some(api::journey::Leg::Walk { to, .. }) = option.itinerary.legs.last() {
        points.push([to.lon, to.lat]);
    }
    points
}

/// Boarding/alighting dots along the selected itinerary.
fn journey_stops(option: &api::journey::JourneyOption) -> Vec<map::MapStop> {
    option
        .itinerary
        .legs
        .iter()
        .enumerate()
        .flat_map(|(index, leg)| {
            let api::journey::Leg::Ride {
                boarding_stop,
                alighting_stop,
                ..
            } = leg
            else {
                return Vec::new();
            };
            let name = |stop: &api::journey::Stop| {
                if stop.name_tc.is_empty() {
                    stop.name_en.clone()
                } else {
                    stop.name_tc.clone()
                }
            };
            vec![
                map::MapStop {
                    id: format!("j{index}-b"),
                    name: name(boarding_stop),
                    lat: boarding_stop.coordinates.lat,
                    lon: boarding_stop.coordinates.lon,
                    distance_along: None,
                },
                map::MapStop {
                    id: format!("j{index}-a"),
                    name: name(alighting_stop),
                    lat: alighting_stop.coordinates.lat,
                    lon: alighting_stop.coordinates.lon,
                    distance_along: None,
                },
            ]
        })
        .collect()
}

/// Group options by their sequence of ride operators (e.g. "Gmb>Gmb",
/// "Kmb", "Mtr>Citybus") — each family gets one card, siblings expand.
/// Options arrive pre-sorted by adjusted time so the first member is the
/// family's best.
fn journey_families(options: &[api::journey::JourneyOption]) -> Vec<Vec<usize>> {
    let mut order: Vec<Vec<usize>> = Vec::new();
    let mut keys: HashMap<String, usize> = HashMap::new();
    for (index, option) in options.iter().enumerate() {
        let key = option
            .itinerary
            .legs
            .iter()
            .filter_map(|leg| match leg {
                api::journey::Leg::Ride { operator, .. } => Some(format!("{operator:?}")),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(">");
        match keys.get(&key) {
            Some(&group) => order[group].push(index),
            None => {
                keys.insert(key, order.len());
                order.push(vec![index]);
            }
        }
    }
    order
}

/// Journey results: the offline planner's options corrected by live ETAs and
/// real pedestrian routes, grouped into families so genuinely different
/// journeys each get a card.
#[component]
fn JourneyScreen(
    origin: api::journey::Coordinates,
    destination: api::journey::Coordinates,
    dest_label: Option<String>,
    lang: Lang,
    cloud_routing: Signal<bool>,
    /// Mounted beneath the page it pushed (detail/walk nav): hidden but
    /// kept alive so coming back is a reveal, not a remount.
    under: bool,
    on_close: EventHandler<()>,
    on_detail: EventHandler<(api::journey::JourneyOption, String)>,
) -> Element {
    // Picking your own location as the destination is degenerate: every
    // option collapses to a zero-minute walk. Skip planning entirely and
    // tell the user they're already here instead of showing a useless card.
    // 50m covers GPS jitter and pin placement error while leaving genuinely
    // short walks (~1 minute and up) plannable with walking directions.
    let already_here =
        api::nearby::haversine_distance(origin.lat, origin.lon, destination.lat, destination.lon)
            < 50.0;
    let options = use_resource(move || async move {
        if already_here {
            return Vec::new();
        }
        let use_cloud = cloud_routing();
        wait_for_navigation_paint().await;
        api::journey::plan(origin, destination, use_cloud).await
    });
    let mut selected = use_signal(|| 0usize);
    let mut itinerary_fit_requested = use_signal(|| false);
    let mut expanded_family = use_signal(|| None::<usize>);
    let mut sheet_expanded = use_signal(|| false);

    let mut select_itinerary = move |index| {
        itinerary_fit_requested.set(true);
        selected.set(index);
    };

    // Redraw the selected itinerary whenever options or selection change.
    use_effect(move || {
        let options_guard = options.read();
        let Some(options) = options_guard.as_ref() else {
            return;
        };
        let Some(option) = options.get(selected().min(options.len().saturating_sub(1))) else {
            return;
        };
        let segments = journey_segments(option);
        let mut points: Vec<_> = segments
            .iter()
            .flat_map(|segment| segment.coordinates.iter().copied())
            .collect();
        points.extend(journey_endpoint_points(option));
        map::set_journey(&segments);
        map::set_stops(&journey_stops(option));
        map::set_pins(&[
            MapPin {
                id: "journey-origin".to_owned(),
                kind: "stop".to_owned(),
                colour: "#16834c".to_owned(),
                label: text(lang, Text::Origin).to_owned(),
                lat: origin.lat,
                lon: origin.lon,
                lines: Vec::new(),
            },
            MapPin {
                id: "journey-dest".to_owned(),
                kind: "stop".to_owned(),
                colour: "#e73337".to_owned(),
                label: text(lang, Text::EndPoint).to_owned(),
                lat: destination.lat,
                lon: destination.lon,
                lines: Vec::new(),
            },
        ]);
        if std::mem::take(&mut *itinerary_fit_requested.write()) {
            map::fit_route(&points, None);
        } else {
            map::fit_results(&points);
        }
    });

    let dest_text = dest_label.unwrap_or_else(|| {
        api::journey::nearest_stops(destination, 400.0, 1)
            .first()
            .map(|(stop, _)| area_label(lang, &stop.name_tc, &stop.name_en))
            .unwrap_or_else(|| text(lang, Text::Destination).to_owned())
    });
    let options_guard = options.read();
    let list: &[api::journey::JourneyOption] =
        options_guard.as_ref().map(Vec::as_slice).unwrap_or(&[]);
    let loading = options_guard.is_none();
    let families = journey_families(list);
    rsx! {
        // The screen is the scroll container, so the back button stays a
        // sibling outside it — scrolling or pulling the sheet down must
        // never drag it off screen. The OD summary lives inside the sheet
        // heading like the other sheets' titles, not floating over the map.
        header {
            class: if under { "journey-header nav-under" } else { "journey-header" },
            "inert": under.then_some(""),
            button {
                class: "map-tool journey-back",
                aria_label: "{text(lang, Text::Back)}",
                onclick: move |_| on_close.call(()),
                BackIcon {}
            }
        }
        section {
            class: if under { "journey-screen nav-under" } else { "journey-screen" },
            "inert": under.then_some(""),
            "data-draggable-sheet": "route",
            section {
                class: if sheet_expanded() { "journey-sheet timeline-expanded" } else { "journey-sheet" },
                div { class: "journey-sheet-grip" }
                div { class: "journey-sheet-heading",
                    div { class: "journey-heading-copy",
                        span { class: "journey-heading-title", "{text(lang, Text::RouteOptions)}" }
                        span { class: "journey-heading-od",
                            span { class: "journey-od-dot origin" }
                            span { class: "journey-od-name", "{text(lang, Text::CurrentLocation)}" }
                            span { class: "journey-od-sep" }
                            span { class: "journey-od-dot dest" }
                            span { class: "journey-od-name", "{dest_text}" }
                        }
                    }
                }
                div { class: "journey-results",
                    if loading {
                        div {
                            class: "journey-loading",
                            role: "status",
                            aria_label: "{text(lang, Text::PlanningRoute)}",
                            for index in 0..3 {
                                div { key: "skeleton-{index}", class: "journey-skeleton",
                                    span { class: "journey-skeleton-time" }
                                    span { class: "journey-skeleton-legs" }
                                }
                            }
                        }
                    } else if already_here {
                        div { class: "journey-message",
                            "{text(lang, Text::AlreadyHere)}"
                        }
                    } else if list.is_empty() {
                        div { class: "journey-message",
                            "{text(lang, Text::NoTransitRoute)}"
                            span { class: "journey-message-sub", "{text(lang, Text::MoveDestinationCloser)}" }
                        }
                    } else {
                        for (family_index, members) in families.iter().enumerate() {
                            {
                                let best = &list[members[0]];
                                let first = members[0];
                                let family_selected = members.contains(&selected());
                                let family_open = expanded_family() == Some(family_index);
                                let rides = best
                                    .itinerary
                                    .legs
                                    .iter()
                                    .filter(|leg| matches!(leg, api::journey::Leg::Ride { .. }))
                                    .count();
                                rsx! {
                                    div {
                                        key: "family-{family_index}",
                                        class: if family_selected { "journey-card selected" } else { "journey-card" },
                                        "data-morph-src": "detail",
                                        "data-morph-key": "family-{family_index}",
                                        button {
                                            class: "journey-card-main",
                                            onclick: move |_| {
                                                haptic(Haptic::Light);
                                                select_itinerary(first);
                                            },
                                            div { class: "journey-card-head",
                                                span { class: "journey-time",
                                                    "{best.adjusted_minutes:.0}"
                                                    span { class: "journey-time-unit", "{text(lang, Text::MinutesUnit)}" }
                                                }
                                                span { class: "journey-meta",
                                                    if rides == 0 {
                                                        "{text(lang, Text::Walk)}"
                                                    } else if rides > 1 {
                                                        "{i18n::transfers(lang, rides - 1)}"
                                                    } else {
                                                        "{text(lang, Text::Direct)}"
                                                    }
                                                }
                                            }
                                            div { class: "journey-legs",
                                                for (leg_index, leg) in best.itinerary.legs.iter().enumerate() {
                                                    match leg {
                                                        api::journey::Leg::Walk {
                                                            estimated_minutes,
                                                            ..
                                                        } => {
                                                            let minutes = best.adjusts[leg_index]
                                                                .walk_minutes
                                                                .unwrap_or(f64::from(*estimated_minutes));
                                                            rsx! {
                                                                span {
                                                                    key: "leg-{leg_index}",
                                                                    class: "journey-leg walk",
                                                                    AssetMaskIcon { src: asset!("/assets/icons/walk.svg").to_string() }
                                                                    span { "{i18n::walk_minutes(lang, minutes)}" }
                                                                }
                                                            }
                                                        }
                                                        api::journey::Leg::Ride {
                                                            operator,
                                                            route,
                                                            ..
                                                        } => {
                                                            let wait = best.adjusts[leg_index].wait;
                                                            rsx! {
                                                                span {
                                                                    key: "leg-{leg_index}",
                                                                    class: "journey-leg",
                                                                    span { class: "journey-leg-icon",
                                                                        {operator_icon(*operator)}
                                                                    }
                                                                    span {
                                                                        class: "journey-leg-route",
                                                                        style: "--operator-color: {journey_operator_colour(*operator, route)};",
                                                                        "{journey_leg_label(*operator, route, lang)}"
                                                                    }
                                                                    if let Some(wait) = wait {
                                                                        span {
                                                                            class: match wait.source {
                                                                                api::journey::WaitSource::Live => "journey-wait live",
                                                                                api::journey::WaitSource::Scheduled => "journey-wait sched",
                                                                            },
                                                                            "{wait.minutes:.0}′"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        if members.len() > 1 {
                                            button {
                                                class: "journey-family-toggle",
                                                aria_expanded: family_open,
                                                onclick: move |_| {
                                                    haptic(Haptic::Selection);
                                                    expanded_family.set(if family_open {
                                                        None
                                                    } else {
                                                        Some(family_index)
                                                    });
                                                },
                                                if family_open {
                                                    "{text(lang, Text::Collapse)}"
                                                } else {
                                                    "{i18n::similar_options(lang, members.len())}"
                                                }
                                                AssetMaskIcon { src: asset!("/assets/icons/chevron-down.svg").to_string() }
                                            }
                                        }
                                        if family_open {
                                            for &member in members.iter().skip(1) {
                                                {
                                                    let option = &list[member];
                                                    let member_selected = selected() == member;
                                                    rsx! {
                                                        button {
                                                            key: "member-{member}",
                                                            class: if member_selected { "journey-sibling selected" } else { "journey-sibling" },
                                                            aria_pressed: member_selected,
                                                            onclick: move |_| {
                                                                haptic(Haptic::Light);
                                                                select_itinerary(member);
                                                            },
                                                            span { class: "journey-time small",
                                                                "{option.adjusted_minutes:.0}"
                                                                span { class: "journey-time-unit", "{text(lang, Text::MinutesUnit)}" }
                                                            }
                                                            span { class: "journey-sibling-routes",
                                                                for (leg_index, leg) in option.itinerary.legs.iter().enumerate() {
                                                                    if let api::journey::Leg::Ride { operator, route, .. } = leg {
                                                                        span {
                                                                            key: "sib-{leg_index}",
                                                                            class: "journey-sibling-route",
                                                                            style: "--operator-color: {journey_operator_colour(*operator, route)};",
                                                                            "{journey_leg_label(*operator, route, lang)}"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        if family_selected {
                                            {
                                                let chosen =
                                                    list.get(selected()).unwrap_or(best);
                                                let option = chosen.clone();
                                                // The resolved destination name
                                                // rides along so the detail
                                                // screen's walk navigation can
                                                // name where it ends.
                                                let dest_text = dest_text.clone();
                                                rsx! {
                                                    button {
                                                        class: "journey-detail-link",
                                                        onclick: move |_| {
                                                            haptic(Haptic::Light);
                                                            on_detail
                                                                .call((option.clone(), dest_text.clone()));
                                                        },
                                                        "{text(lang, Text::RouteDetails)}"
                                                        ChevronRightIcon {}
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // Invisible bridge: sheet-drag.js clicks this so the
                // `timeline-expanded` class follows the scroll position.
                button {
                    class: "journey-sheet-action",
                    "data-sheet-action": "",
                    hidden: true,
                    onclick: move |_| sheet_expanded.set(!sheet_expanded()),
                }
            }
        }
    }
}

fn stop_label(stop: &api::journey::Stop, lang: Lang) -> String {
    if matches!(lang, Lang::ZhHk) {
        let tc = stop.name_tc.trim();
        let en = stop.name_en.trim();
        let needs_zh = tc.is_empty() || tc.eq_ignore_ascii_case(en) || tc.is_ascii();
        if needs_zh {
            if let Some(zh) = rail_data::mtr_station_zh_by_en(en) {
                return zh.to_owned();
            }
        }
    }
    i18n::display_name(lang, &stop.name_tc, &stop.name_en).into_owned()
}

/// PedRoute splits a walk at barriers into disconnected parts; navigation
/// draws one polyline, so concatenate them in order and drop the duplicated
/// vertices where the parts meet.
fn walk_nav_path(parts: &[Vec<api::journey::Coordinates>]) -> Vec<api::journey::Coordinates> {
    let mut joined: Vec<api::journey::Coordinates> = Vec::new();
    for point in parts.iter().flatten() {
        let duplicate = joined.last().is_some_and(|last| {
            api::nearby::haversine_distance(last.lat, last.lon, point.lat, point.lon) < 0.5
        });
        if !duplicate {
            joined.push(*point);
        }
    }
    joined
}

/// Where a walk leg is heading: the journey's own destination for the last
/// walk, the boarding stop when a ride follows, else the nearest stop.
fn walk_leg_label(
    lang: Lang,
    option: &api::journey::JourneyOption,
    leg_index: usize,
    to: api::journey::Coordinates,
    dest_label: Option<&str>,
) -> String {
    let later_walk = option.itinerary.legs[leg_index + 1..]
        .iter()
        .any(|leg| matches!(leg, api::journey::Leg::Walk { .. }));
    if !later_walk {
        if let Some(label) = dest_label {
            return label.to_owned();
        }
    }
    if let Some(api::journey::Leg::Ride { boarding_stop, .. }) =
        option.itinerary.legs.get(leg_index + 1)
    {
        return stop_label(boarding_stop, lang);
    }
    api::journey::nearest_stops(to, 150.0, 1)
        .first()
        .map(|(stop, _)| stop_label(stop, lang))
        .unwrap_or_else(|| text(lang, Text::Destination).to_owned())
}

/// Full leg-by-leg breakdown of one journey option: PedRoute walk times and
/// distances, boarding/alighting names, wait sources, next departures and
/// sibling routes covering the same stretch.
#[component]
fn JourneyDetailScreen(
    option: api::journey::JourneyOption,
    dest_label: Option<String>,
    /// Mounted beneath walk navigation: hidden but kept alive so coming
    /// back is a reveal, not a remount.
    under: bool,
    lang: Lang,
    on_close: EventHandler<()>,
    on_start_walk: EventHandler<WalkNavRequest>,
) -> Element {
    let mut sheet_expanded = use_signal(|| false);
    let segments = journey_segments(&option);
    let mut points: Vec<_> = segments
        .iter()
        .flat_map(|segment| segment.coordinates.iter().copied())
        .collect();
    points.extend(journey_endpoint_points(&option));
    use_effect(move || {
        map::set_journey(&segments);
        map::fit_route(&points, None);
    });
    rsx! {
        // Same structure as the results screen: the back button stays
        // outside the scroller so the sheet can scroll under it.
        header {
            class: if under { "journey-header detail-header nav-under" } else { "journey-header detail-header" },
            "inert": under.then_some(""),
            button {
                class: "map-tool journey-back",
                aria_label: "{text(lang, Text::Back)}",
                onclick: move |_| on_close.call(()),
                BackIcon {}
            }
        }
        section {
            class: if under {
                "journey-screen detail-screen nav-under"
            } else {
                "journey-screen detail-screen"
            },
            "inert": under.then_some(""),
            "data-draggable-sheet": "route",
            section {
                class: if sheet_expanded() { "journey-sheet timeline-expanded" } else { "journey-sheet" },
                div { class: "journey-sheet-grip" }
                div { class: "journey-sheet-heading",
                    div { class: "journey-heading-copy",
                        span { class: "journey-heading-title", "{text(lang, Text::RouteDetails)}" }
                        span { class: "journey-heading-sub",
                            "{option.adjusted_minutes:.0} {text(lang, Text::MinutesUnit)}"
                        }
                    }
                }
                div { class: "journey-results",
                    for (leg_index, leg) in option.itinerary.legs.iter().enumerate() {
                        match leg {
                            api::journey::Leg::Walk {
                                estimated_minutes,
                                to,
                                ..
                            } => {
                                let adjust = &option.adjusts[leg_index];
                                let minutes = adjust
                                    .walk_minutes
                                    .unwrap_or(f64::from(*estimated_minutes));
                                // Only a verified pedestrian route can be
                                // navigated — a straight endpoint estimate has
                                // no turns to follow.
                                let walk_path = adjust
                                    .walk_path
                                    .as_deref()
                                    .map(walk_nav_path)
                                    .filter(|path| path.len() >= 2);
                                let request = walk_path.map(|path| WalkNavRequest {
                                    dest_label: walk_leg_label(
                                        lang,
                                        &option,
                                        leg_index,
                                        *to,
                                        dest_label.as_deref(),
                                    ),
                                    destination: *to,
                                    total_metres: adjust
                                        .walk_metres
                                        .unwrap_or_else(|| api::journey::walk_path_length(&path)),
                                    total_minutes: minutes,
                                    steps: adjust
                                        .walk_steps
                                        .clone()
                                        .unwrap_or_else(|| Arc::from(Vec::new())),
                                    path: Arc::from(path),
                                });
                                rsx! {
                                    div { key: "dleg-{leg_index}", class: "journey-detail-leg walk",
                                        span { class: "journey-detail-icon",
                                            AssetMaskIcon { src: asset!("/assets/icons/walk.svg").to_string() }
                                        }
                                        div { class: "journey-detail-body",
                                            strong { "{i18n::walk_minutes(lang, minutes)}" }
                                            if let Some(metres) = adjust.walk_metres {
                                                span { class: "journey-detail-sub",
                                                    "{i18n::walk_map_distance(lang, metres)}"
                                                }
                                            }
                                            if adjust.walk_path.is_none() {
                                                span { class: "journey-detail-sub",
                                                    "{text(lang, Text::WalkEstimateNote)}"
                                                }
                                            }
                                            if let Some(request) = request {
                                                button {
                                                    class: "walk-nav-start",
                                                    onclick: move |_| {
                                                        haptic(Haptic::Medium);
                                                        on_start_walk.call(request.clone());
                                                    },
                                                    "{text(lang, Text::StartWalkNav)}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            api::journey::Leg::Ride {
                                operator,
                                route,
                                variant,
                                boarding_stop,
                                alighting_stop,
                                stops,
                                estimated_minutes,
                                ..
                            } => {
                                let adjust = &option.adjusts[leg_index];
                                let sibling_patterns = api::journey::sibling_routes(
                                    boarding_stop,
                                    alighting_stop,
                                    variant,
                                    250.0,
                                );
                                // Departure times merge every same-label variant
                                // serving this pass: riders think in route
                                // numbers, and the graph edge can bind to a
                                // variant whose own trips are done for the day
                                // (specials) while the regular service still
                                // runs — or vice versa.
                                let own_label = api::journey::route_label(*operator, route).to_owned();
                                let close_boarding_ids: HashSet<String> = api::journey::nearest_stops(
                                    boarding_stop.coordinates,
                                    10.0,
                                    8,
                                )
                                .into_iter()
                                .filter(|(stop, _)| stop.operator == *operator)
                                .map(|(stop, _)| stop.id.clone())
                                .collect();
                                let mut dep_minutes: Vec<u16> = api::journey::departures_for_leg(
                                    variant,
                                    boarding_stop,
                                    alighting_stop,
                                    *stops,
                                    3,
                                );
                                for pattern in &sibling_patterns {
                                    if pattern.operator != *operator
                                        || route_label_key(pattern) != own_label
                                    {
                                        continue;
                                    }
                                    // The sibling match radius reaches 250 m:
                                    // a variant boarding two poles away would
                                    // lend its departures to this stop's list,
                                    // and the rider watches that bus leave
                                    // from the wrong stop. But exact-id
                                    // matching is too strict as well: feeds
                                    // file the same physical stop under
                                    // duplicate records (277X at Wah Ming:
                                    // same name, same coordinates). Keep the
                                    // radius tiny: at 50 m the opposite-side
                                    // pole across the road qualifies, and on
                                    // circular routes its loop-around pass
                                    // then lends bogus times to this stop.
                                    if !pattern.stop_ids.iter().any(|id| {
                                        id == &boarding_stop.id
                                            || close_boarding_ids.contains(id.as_str())
                                    }) {
                                        continue;
                                    }
                                    dep_minutes.extend(api::journey::departures_for_leg(
                                        &pattern.variant,
                                        boarding_stop,
                                        alighting_stop,
                                        *stops,
                                        3,
                                    ));
                                }
                                dep_minutes.sort_unstable();
                                dep_minutes.dedup();
                                dep_minutes.truncate(3);
                                let deps = dep_minutes;
                                // Seed the dedupe set with the leg's own route:
                                // multi-variant services (e.g. 973 has four
                                // pack variants) otherwise list the ridden
                                // route itself as a "同段可搭" alternative.
                                let mut seen = HashSet::new();
                                seen.insert((*operator, own_label.clone()));
                                let mut siblings = sibling_patterns
                                    .into_iter()
                                    .filter_map(|pattern| {
                                        let next = api::journey::departures_for_leg(
                                            &pattern.variant,
                                            boarding_stop,
                                            alighting_stop,
                                            *stops,
                                            1,
                                        )
                                        .first()
                                        .copied();
                                        // Hide out-of-service / overnight routes (e.g. N21 during
                                        // daytime) when the timetable proves no departure within
                                        // 90 min, while keeping unscheduled modes and operating
                                        // cross-operator alternatives.
                                        let operating = match next {
                                            Some(mins) => mins <= 90,
                                            None => {
                                                api::journey::variant_operating_within(
                                                    &pattern.variant,
                                                    90,
                                                ) != Some(false)
                                            }
                                        };
                                        if !operating {
                                            return None;
                                        }
                                        if !seen.insert((pattern.operator, route_label_key(pattern))) {
                                            return None;
                                        }
                                        Some((pattern, next))
                                    })
                                    .collect::<Vec<_>>();
                                siblings.sort_by_key(|(_, next)| next.unwrap_or(u16::MAX));
                                rsx! {
                                    div { key: "dleg-{leg_index}", class: "journey-detail-leg",
                                        span { class: "journey-detail-icon",
                                            {operator_icon(*operator)}
                                        }
                                        div { class: "journey-detail-body",
                                            div { class: "journey-detail-route",
                                                strong {
                                                    style: "--operator-color: {journey_operator_colour(*operator, route)};",
                                                    "{journey_leg_label(*operator, route, lang)}"
                                                }
                                                if let Some(wait) = adjust.wait {
                                                    span {
                                                        class: match wait.source {
                                                            api::journey::WaitSource::Live => "journey-wait live",
                                                            api::journey::WaitSource::Scheduled => "journey-wait sched",
                                                        },
                                                        "{i18n::in_minutes(lang, wait.minutes)}"
                                                    }
                                                }
                                            }
                                            span { class: "journey-detail-sub",
                                                "{stop_label(boarding_stop, lang)} → {stop_label(alighting_stop, lang)}"
                                            }
                                            span { class: "journey-detail-sub",
                                                "{i18n::ride_summary(lang, *stops, (*estimated_minutes).into())}"
                                            }
                                            if !deps.is_empty() {
                                                span { class: "journey-detail-sub",
                                                    "{i18n::departures_label(lang, &format_departures(&deps))}"
                                                }
                                            }
                                            if !siblings.is_empty() {
                                                div { class: "journey-detail-siblings",
                                                    "{text(lang, Text::AlsoAvailable)}"
                                                    for (pattern, next) in siblings.iter() {
                                                        span {
                                                            key: "sib-{pattern.operator:?}-{pattern.route}-{pattern.variant}",
                                                            class: "journey-leg",
                                                            span {
                                                                class: "journey-leg-route",
                                                                style: "--operator-color: {journey_operator_colour(pattern.operator, &pattern.route)};",
                                                                "{journey_leg_label(pattern.operator, &pattern.route, lang)}"
                                                            }
                                                            if let Some(next) = next {
                                                                span { class: "journey-wait sched", "{next}′" }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // Invisible bridge: sheet-drag.js clicks this so the
                // `timeline-expanded` class follows the scroll position.
                button {
                    class: "journey-sheet-action",
                    "data-sheet-action": "",
                    hidden: true,
                    onclick: move |_| sheet_expanded.set(!sheet_expanded()),
                }
            }
        }
    }
}

fn route_label_key(pattern: &api::journey::RoutePattern) -> String {
    api::journey::route_label(pattern.operator, &pattern.route).to_owned()
}

/// Coordinates as MapLibre `[lon, lat]` pairs.
fn nav_points(path: &[api::journey::Coordinates]) -> Vec<[f64; 2]> {
    path.iter().map(|point| [point.lon, point.lat]).collect()
}

/// Below a kilometre the metres read better; above it they stop fitting.
fn nav_distance_text(metres: f64, lang: Lang) -> String {
    i18n::format_distance(lang, metres.max(0.0).round() as u32)
}

const WALK_ARRIVAL_RADIUS_M: f64 = 22.0;

/// Arrival needs a fix at least as precise as the arrival radius; coarse
/// network fixes can otherwise end guidance while the walker is still a
/// block away. Once arrived, only a precise fix clearly back outside the
/// radius clears the latch, so ordinary GPS jitter does not flash the card.
fn walk_arrival_state(arrived: bool, distance_m: f64, accuracy: Option<f64>) -> (bool, bool) {
    let precise = accuracy.is_some_and(|accuracy| accuracy <= WALK_ARRIVAL_RADIUS_M);
    if precise && distance_m < WALK_ARRIVAL_RADIUS_M {
        (true, !arrived)
    } else if precise && distance_m > WALK_ARRIVAL_RADIUS_M * 1.5 {
        (false, false)
    } else {
        (arrived, false)
    }
}

/// Full-screen walking navigation: a tilted follow camera with the arrow in
/// the lower third, the next manoeuvre carded at the top and the ETA at the
/// bottom. The map itself stays visible (and pannable) through the overlay.
#[component]
fn WalkNavigationScreen(
    initial: WalkNavRequest,
    telemetry: Signal<NavTelemetry>,
    following: Signal<bool>,
    lang: Lang,
    on_close: EventHandler<()>,
) -> Element {
    // The active plan can be replaced mid-walk by 重新規劃.
    let mut active_plan = use_signal(|| initial);
    let mut step_index = use_signal(|| 0usize);
    let mut travelled = use_signal(|| 0.0_f64);
    let mut next_step_metres = use_signal(|| 0.0_f64);
    let mut off_route_since = use_signal(|| None::<Instant>);
    let mut off_route = use_signal(|| false);
    let mut rerouting = use_signal(|| false);
    let mut arrived = use_signal(|| false);
    // The native bridge emits its cached last-known position first; once a
    // fresh fix has landed those stale echoes must not move the arrow back.
    let mut had_fresh_fix = use_signal(|| false);
    let mut following = following;

    use_effect(move || {
        // peek: the mount camera must not re-run when the plan is replaced.
        let path = active_plan.peek().path.clone();
        start_location_watch();
        map::start_navigation(&nav_points(&path), None);
        map::set_navigation_progress(&[], &nav_points(&path));
    });

    // Gesture Back and the browser's own popstate never reach the exit
    // button, so the watch and the 55° camera are torn down here too —
    // `stop_navigation` is idempotent for exactly this reason.
    use_drop(move || {
        stop_location_watch();
        map::stop_navigation();
    });

    use_effect(move || {
        let fix = telemetry();
        if fix.updated_at.is_none() {
            return;
        }
        let fresh_seen = *had_fresh_fix.peek();
        if fresh_seen && !fix.fresh {
            return;
        }
        if fix.fresh {
            had_fresh_fix.set(true);
        }
        let plan = active_plan.peek().clone();
        let current = api::journey::Coordinates {
            lat: fix.lat,
            lon: fix.lon,
        };
        let progress = api::journey::walk_progress(&plan.path, current);
        // A real walking pace (0.6 m/s ≈ 2.2 km/h) means the device bearing
        // is worth trusting; standing still it is noise, so the route tangent
        // takes over.
        let heading = fix
            .heading
            .filter(|_| fix.speed.is_some_and(|speed| speed >= 0.6))
            .or_else(|| progress.as_ref().map(|progress| progress.bearing_deg));
        map::update_navigation(fix.lat, fix.lon, heading, fix.accuracy);
        // A 50m+ fix inside a building or a street canyon would drag the
        // progress line metres off the route — move the arrow, nothing else.
        if fix.accuracy.is_some_and(|accuracy| accuracy > 50.0) {
            return;
        }
        let Some(progress) = progress else {
            return;
        };
        travelled.set(progress.along_metres);
        let (done, todo) = api::journey::split_walk_path(&plan.path, &progress);
        map::set_navigation_progress(&nav_points(&done), &nav_points(&todo));
        // PedRoute step lengths are 3D (footbridges, lifts) while the drawn
        // polyline is 2D, so scale the step boundaries onto the path before
        // asking which step the walker is on.
        let path_len = api::journey::walk_path_length(&plan.path);
        let step_sum: f64 = plan.steps.iter().map(|step| step.metres).sum();
        let scale = if step_sum > 1.0 {
            path_len / step_sum
        } else {
            1.0
        };
        let mut cumulative = 0.0;
        let mut index = plan.steps.len().saturating_sub(1);
        let mut remaining = 0.0;
        for (number, step) in plan.steps.iter().enumerate() {
            cumulative += step.metres * scale;
            if cumulative > progress.along_metres + 2.0 {
                index = number;
                remaining = (cumulative - progress.along_metres).max(0.0) / scale;
                break;
            }
        }
        step_index.set(index);
        next_step_metres.set(remaining);
        let to_destination = api::nearby::haversine_distance(
            fix.lat,
            fix.lon,
            plan.destination.lat,
            plan.destination.lon,
        );
        let (next_arrived, just_arrived) =
            walk_arrival_state(*arrived.peek(), to_destination, fix.accuracy);
        if next_arrived != *arrived.peek() {
            arrived.set(next_arrived);
        }
        if just_arrived {
            haptic(Haptic::Medium);
        }
        // Off route only after three seconds of being off it, and back only
        // under 25m, so a single reflected fix cannot flip the card.
        if progress.offset_metres > 35.0 {
            let recorded = *off_route_since.peek();
            let since = if let Some(since) = recorded {
                since
            } else {
                let now = Instant::now();
                off_route_since.set(Some(now));
                now
            };
            if since.elapsed() >= Duration::from_secs(3) {
                off_route.set(true);
            }
        } else if progress.offset_metres <= 25.0 {
            off_route_since.set(None);
            off_route.set(false);
        }
    });

    let reroute = move |_| {
        let fix = telemetry();
        if rerouting() || fix.unavailable || fix.denied {
            return;
        }
        haptic(Haptic::Light);
        rerouting.set(true);
        let plan = active_plan();
        spawn(async move {
            let from = api::journey::Coordinates {
                lat: fix.lat,
                lon: fix.lon,
            };
            if let Some(walk) = api::journey::reroute_walk(from, plan.destination).await {
                let next = WalkNavRequest {
                    dest_label: plan.dest_label.clone(),
                    destination: plan.destination,
                    path: walk.path,
                    steps: walk.steps,
                    total_metres: walk.total_metres,
                    total_minutes: walk.total_minutes,
                };
                map::set_navigation_progress(&[], &nav_points(&next.path));
                active_plan.set(next);
                travelled.set(0.0);
                step_index.set(0);
                next_step_metres.set(0.0);
                off_route_since.set(None);
                off_route.set(false);
            }
            rerouting.set(false);
        });
    };

    let plan = active_plan();
    let path_len = api::journey::walk_path_length(&plan.path).max(1.0);
    let walked = travelled().min(path_len);
    // Arrival is a straight-line check while the remaining distance follows
    // the street path — near the destination the walker can arrive with
    // route metres still on the clock (a circuitous footbridge approach).
    // Once arrived, the ETA card must not keep quoting those stale metres
    // against the arrival banner.
    let is_arrived = arrived();
    let remaining_metres = if is_arrived {
        0.0
    } else {
        (path_len - walked).max(0.0)
    };
    let remaining_minutes = if is_arrived {
        0.0
    } else {
        (plan.total_minutes * (1.0 - walked / path_len)).max(0.0)
    };
    let percent = if is_arrived {
        100.0
    } else {
        (walked / path_len * 100.0).clamp(0.0, 100.0)
    };
    let progress = percent / 100.0;
    let eta = (hkt_now() + chrono::Duration::seconds((remaining_minutes * 60.0).round() as i64))
        .format("%H:%M")
        .to_string();
    let fix = telemetry();
    let weak_gps = fix.accuracy.is_some_and(|accuracy| accuracy > 50.0);
    let instruction = plan
        .steps
        .get(step_index())
        .or_else(|| plan.steps.last())
        .map(|step| {
            step.text
                .replace("目的地", &plan.dest_label)
                .replace("Destination", &plan.dest_label)
        })
        .unwrap_or_else(|| i18n::walk_towards(lang, &plan.dest_label));
    let maneuver = plan
        .steps
        .get(step_index())
        .or_else(|| plan.steps.last())
        .map(|step| step.maneuver.clone())
        .unwrap_or_default();
    let next_text = plan.steps.get(step_index() + 1).map(|step| {
        step.text
            .replace("目的地", &plan.dest_label)
            .replace("Destination", &plan.dest_label)
    });
    let location_blocked = fix.unavailable || fix.denied;
    let card_class = if arrived() {
        "walk-nav-instruction arrived"
    } else if off_route() && !location_blocked {
        "walk-nav-instruction off-route"
    } else {
        "walk-nav-instruction"
    };
    rsx! {
        div { class: "walk-nav",
            div { class: "{card_class}",
                if arrived() {
                    div { class: "walk-nav-instruction-body",
                        strong { class: "walk-nav-distance", "{text(lang, Text::Arrived)}" }
                        span { class: "walk-nav-text", "{plan.dest_label}" }
                    }
                } else if fix.unavailable {
                    div { class: "walk-nav-instruction-body",
                        strong { class: "walk-nav-distance", "{text(lang, Text::LocationUnavailable)}" }
                        span { class: "walk-nav-text", "{text(lang, Text::EnableLocationHint)}" }
                    }
                } else if fix.denied {
                    div { class: "walk-nav-instruction-body",
                        strong { class: "walk-nav-distance", "{text(lang, Text::NoLocationPermission)}" }
                        span { class: "walk-nav-text", "{text(lang, Text::GrantLocationHint)}" }
                    }
                } else if off_route() {
                    div { class: "walk-nav-instruction-body",
                        strong { class: "walk-nav-distance", "{text(lang, Text::OffRoute)}" }
                        span { class: "walk-nav-text",
                            if rerouting() {
                                "{text(lang, Text::Replanning)}"
                            } else {
                                "{text(lang, Text::ReplanHint)}"
                            }
                        }
                    }
                    button {
                        class: "walk-nav-reroute",
                        disabled: rerouting(),
                        onclick: reroute,
                        "{text(lang, Text::Replan)}"
                    }
                } else {
                    ManeuverIcon { maneuver }
                    div { class: "walk-nav-instruction-body",
                        strong { class: "walk-nav-distance",
                            "{nav_distance_text(next_step_metres(), lang)}"
                        }
                        span { class: "walk-nav-text", "{instruction}" }
                        span { class: "walk-nav-steps",
                            "{i18n::step_progress(lang, step_index() + 1, plan.steps.len())}"
                        }
                        if let Some(next) = next_text {
                            span { class: "walk-nav-next", "{i18n::then_step(lang, &next)}" }
                        }
                        if weak_gps {
                            span { class: "walk-nav-weak", "{text(lang, Text::GpsWeak)}" }
                        }
                    }
                }
            }
            if !following() && !arrived() {
                button {
                    class: "walk-nav-recenter",
                    aria_label: "{text(lang, Text::BackToRoute)}",
                    onclick: move |_| {
                        haptic(Haptic::Light);
                        following.set(true);
                        map::resume_navigation();
                    },
                    LocateIcon {}
                }
            }
            div { class: "walk-nav-eta",
                div { class: "walk-nav-eta-main",
                    strong { class: "walk-nav-eta-minutes",
                        if remaining_minutes < 1.0 {
                            "<1"
                        } else {
                            "{remaining_minutes:.0}"
                        }
                        span { class: "walk-nav-eta-unit", "{text(lang, Text::MinutesUnit)}" }
                    }
                    span { class: "walk-nav-eta-arrival", "{i18n::arrive_at(lang, &eta)}" }
                }
                div { class: "walk-nav-eta-detail",
                    span { class: "walk-nav-eta-distance",
                        "{i18n::distance_left(lang, &nav_distance_text(remaining_metres, lang))}"
                    }
                    div {
                        class: "walk-nav-progress",
                        style: "--progress: {progress:.4}",
                    }
                }
                button {
                    class: if arrived() { "walk-nav-exit done" } else { "walk-nav-exit" },
                    aria_label: if arrived() { "{text(lang, Text::Done)}" } else { "{text(lang, Text::EndNavigation)}" },
                    onclick: move |_| on_close.call(()),
                    if arrived() { "{text(lang, Text::Done)}" } else { "✕" }
                }
            }
        }
    }
}

/// Turn glyph for one PedRoute `maneuverType`. An empty type is a lift,
/// stairs or a passage step, which carries no turn at all.
#[component]
fn ManeuverIcon(maneuver: String) -> Element {
    let (glyph, rotation) = match maneuver.as_str() {
        "esriDMTDepart" => ("flag", 0),
        "esriDMTStop" => ("stop", 0),
        "esriDMTStraight" => ("arrow", 0),
        "esriDMTBearLeft" => ("arrow", -45),
        "esriDMTBearRight" => ("arrow", 45),
        "esriDMTTurnLeft" => ("arrow", -90),
        "esriDMTTurnRight" => ("arrow", 90),
        "esriDMTSharpLeft" => ("arrow", -135),
        "esriDMTSharpRight" => ("arrow", 135),
        "esriDMTUturn" => ("uturn", 0),
        "esriDMTRoundabout" => ("roundabout", 0),
        "esriDMTFerry" => ("ferry", 0),
        _ => ("lift", 0),
    };
    rsx! {
        span { class: "walk-nav-maneuver", aria_hidden: "true",
            svg {
                view_box: "0 0 24 24",
                fill: "none",
                stroke: "currentColor",
                stroke_width: "2.4",
                stroke_linecap: "round",
                stroke_linejoin: "round",
                style: "transform: rotate({rotation}deg);",
                {match glyph {
                    "arrow" => rsx! {
                        path { d: "M12 20V5M12 5l-5.5 5.5M12 5l5.5 5.5" }
                    },
                    "uturn" => rsx! {
                        path { d: "M8 20v-9a4 4 0 0 1 8 0v4M16 15l-3-3M16 15l3-3" }
                    },
                    "roundabout" => rsx! {
                        path { d: "M12 20v-6M12 14a4 4 0 1 1 4-4" }
                        circle { cx: "16", cy: "6", r: "1.6", fill: "currentColor", stroke: "none" }
                    },
                    "flag" => rsx! {
                        path { d: "M6 20V4M6 4h9l-2 4 2 4H6" }
                    },
                    "stop" => rsx! {
                        circle { cx: "12", cy: "12", r: "7" }
                    },
                    "ferry" => rsx! {
                        path { d: "M4 15l2-6h12l2 6M8 9V6h8v3M4 15c2 3 4 3 6 0 2 3 4 3 6 0" }
                    },
                    _ => rsx! {
                        rect { x: "6", y: "4", width: "12", height: "16", rx: "2" }
                        path { d: "M12 9v6M9 12h6" }
                    },
                }}
            }
        }
    }
}

/// Format upcoming departures (minutes from now) as HKT HH:MM.
fn format_departures(departures: &[u16]) -> String {
    let now = hkt_now();
    departures
        .iter()
        .map(|minutes| {
            (now + chrono::Duration::minutes(i64::from(*minutes)))
                .format("%H:%M")
                .to_string()
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[component]
fn Splash(fading: bool, lang: Lang) -> Element {
    let opacity = if fading { "0" } else { "1" };
    rsx! {
        div {
            class: "splash-screen",
            style: "position: fixed; z-index: 9999; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; background: #000; color: #fff; opacity: {opacity}; transition: opacity 260ms ease-out;",
            svg {
                class: "splash-mark",
                view_box: "0 0 72 72",
                style: "width: 72px; height: 72px; margin-bottom: 16px;",
                fill: "none",
                path {
                    d: "M18 50V22L36 42L54 22V50",
                    stroke: "white",
                    stroke_width: "6",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                }
                circle { cx: "18", cy: "50", r: "5", fill: "white" }
                circle { cx: "54", cy: "50", r: "5", fill: "white" }
            }
            strong { style: "font-size: 30px; font-weight: 700; letter-spacing: 0.04em;", "{text(lang, Text::BrandShort)}" }
            span { style: "margin-top: 7px; font-size: 10px; font-weight: 600; letter-spacing: 0.22em;", "HK TRANSIT" }
        }
    }
}

#[component]
pub(crate) fn BookmarkIcon() -> Element {
    let src = asset!("/assets/icons/bookmark.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
pub(crate) fn SearchIcon() -> Element {
    let src = asset!("/assets/icons/search.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn SearchWord(#[props(default = false)] live: bool, lang: Lang) -> Element {
    let mut is_live = use_signal(|| live);
    is_live.set(live);
    use_future(move || async move {
        loop {
            Delay::new(Duration::from_secs(5)).await;
            if is_live() && *APP_FOREGROUND.peek() {
                let current = *SEARCH_WORD_FLIPPED.peek();
                *SEARCH_WORD_FLIPPED.write() = !current;
            }
        }
    });
    let active = SEARCH_WORD_FLIPPED();
    let words = i18n::search_words(lang);
    // Whole-word layers rather than per-letter absolute positioning: Latin
    // letters are not 1em wide, so character slots overlap/clip English text.
    // Both layers share one grid cell, so the animated word is as wide as the
    // wider phrase even when same-length phrases render at different widths.
    rsx! {
        span { class: "search-word",
            span { class: if active { "search-word-layer off" } else { "search-word-layer" }, "{words[0]}" }
            span { class: if active { "search-word-layer" } else { "search-word-layer off" }, "{words[1]}" }
        }
    }
}

#[component]
pub(crate) fn BackIcon() -> Element {
    let src = asset!("/assets/icons/back.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
pub(crate) fn CloseIcon() -> Element {
    let src = asset!("/assets/icons/close.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
pub(crate) fn AssetMaskIcon(src: String) -> Element {
    let style = format!("--icon-mask: url(\"{src}\")");
    rsx! {
        span { class: "asset-mask-icon", style, aria_hidden: "true" }
    }
}

#[component]
fn BusIcon() -> Element {
    let src = asset!("/assets/icons/categories/Bus.png");
    rsx! {
        img { class: "asset-image", src, alt: "", width: "22", height: "22" }
    }
}

#[component]
fn MtrIcon() -> Element {
    let src = asset!("/assets/logos/mtr.svg");
    rsx! {
        img { class: "asset-image", src, alt: "MTR", width: "23", height: "23" }
    }
}

#[component]
fn MinibusIcon() -> Element {
    let src = asset!("/assets/icons/categories/GMB.png");
    rsx! {
        img { class: "asset-image", src, alt: "", width: "22", height: "22" }
    }
}

#[component]
fn LrtIcon() -> Element {
    let src = asset!("/assets/icons/categories/LRT.png");
    rsx! {
        img { class: "asset-image", src, alt: "", width: "22", height: "22" }
    }
}

#[component]
fn TramIcon() -> Element {
    let src = asset!("/assets/icons/tram.svg");
    rsx! {
        img { class: "asset-image", src, alt: "", width: "22", height: "22" }
    }
}

#[component]
fn FerryIcon() -> Element {
    let src = asset!("/assets/icons/ferry.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn HomeAddIcon() -> Element {
    let src = asset!("/assets/icons/home-add.svg");
    rsx! {
        img { class: "asset-image", src, alt: "" }
    }
}

#[component]
fn LocateIcon() -> Element {
    let src = asset!("/assets/icons/locate.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
pub(crate) fn ChevronRightIcon() -> Element {
    let src = asset!("/assets/icons/chevron-right.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn ChevronDownIcon() -> Element {
    let src = asset!("/assets/icons/chevron-down.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn KeyboardIcon() -> Element {
    let src = asset!("/assets/icons/keyboard.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn BackspaceIcon() -> Element {
    let src = asset!("/assets/icons/backspace.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn ArrivalArrowIcon() -> Element {
    let src = asset!("/assets/icons/arrow-circle.svg");
    rsx! {
        img { class: "asset-image", src, alt: "" }
    }
}

#[component]
fn DirectionSwapIcon() -> Element {
    let src = asset!("/assets/icons/swap.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
pub(crate) fn DirectionArrowIcon(up: bool) -> Element {
    let _ = up;
    rsx! {
        svg {
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "2",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            circle { cx: "12", cy: "12", r: "9" }
            path { d: "M12 8l4 4-4 4M8 12h8" }
        }
    }
}

/// Wheels live-ETA sonar arcs shown beside live predictions.
#[component]
pub(crate) fn LiveEtaIcon() -> Element {
    rsx! {
        svg {
            class: "live-eta-icon",
            width: "15",
            height: "15",
            view_box: "0 0 15 15",
            fill: "none",
            path {
                d: "M2.29868 8.32751C3.0767 8.19943 3.87233 8.22595 4.6401 8.40557C5.40786 8.58519 6.13269 8.91437 6.77315 9.3743C7.4136 9.83423 7.95712 10.4159 8.37263 11.086C8.78814 11.7562 9.06749 12.5016 9.19471 13.2798",
                stroke: "currentColor",
                stroke_width: "2",
                stroke_linecap: "round",
                opacity: "0.4",
            }
            path {
                d: "M1.65075 4.37808C4.26748 3.9492 6.94742 4.57717 9.10122 6.12388C11.255 7.6706 12.7063 10.0094 13.136 12.626",
                stroke: "currentColor",
                stroke_width: "2",
                stroke_linecap: "round",
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn joint_948_road_suffix_pairs() {
        let resolved = super::resolve_joint_counterpart_stop(
            "948", "O", "1", "D0BE5E470FE2AD0B",
            crate::api::catalog::Operator::Kmb, "O",
        );
        // Citybus suffixes the road name where KMB does not; the stops are
        // one pole apart and must pair in both directions.
        assert_eq!(resolved.as_deref(), Some("003114"));
        let back = super::resolve_joint_counterpart_stop(
            "948", "O", "1", "003114",
            crate::api::catalog::Operator::Ctb, "O",
        );
        assert_eq!(back.as_deref(), Some("D0BE5E470FE2AD0B"));
        // The co-located terminus must beat a further-out prefix hit:
        // Lee Ming House Shun Lee Estate extends the Shun Lee Estate name
        // but sits 170m away, while the true pair shares the exact
        // terminus coordinates.
        let terminus = super::resolve_joint_counterpart_stop(
            "619", "I", "1", "001664",
            crate::api::catalog::Operator::Ctb, "I",
        );
        assert_eq!(terminus.as_deref(), Some("ECCCAB1120D6B6C6"));
        let terminus_back = super::resolve_joint_counterpart_stop(
            "619", "I", "1", "ECCCAB1120D6B6C6",
            crate::api::catalog::Operator::Kmb, "I",
        );
        assert_eq!(terminus_back.as_deref(), Some("001664"));
    }

    #[test]
    fn tram_termini_pairing_translates_to_chinese() {
        use crate::api::journey::Operator;
        use crate::i18n::Lang;
        let label = super::journey_leg_label(
            Operator::Tram,
            "SHAU KEI WAN - KENNEDY TOWN ($2 FOR JOYYOU CARD HOLDER AGED 60 TO 64)",
            Lang::ZhHk,
        );
        assert_eq!(label, "筲箕灣 - 堅尼地城");
        // Unknown pairings fall back to the operator name.
        let unknown = super::journey_leg_label(Operator::Tram, "SOMETHING ELSE", Lang::ZhHk);
        assert_eq!(unknown, "電車");
        // English UI keeps the feed's long name.
        let en = super::journey_leg_label(
            Operator::Tram,
            "SHAU KEI WAN - KENNEDY TOWN ($2 FOR JOYYOU CARD HOLDER AGED 60 TO 64)",
            Lang::En,
        );
        assert!(en.contains("SHAU KEI WAN"));
    }

    #[test]
    fn walk_arrival_requires_a_precise_fix_and_clears_false_latches() {
        assert_eq!(
            super::walk_arrival_state(false, 10.0, Some(50.0)),
            (false, false)
        );
        assert_eq!(super::walk_arrival_state(false, 10.0, None), (false, false));
        assert_eq!(
            super::walk_arrival_state(false, 10.0, Some(12.0)),
            (true, true)
        );
        assert_eq!(
            super::walk_arrival_state(true, 25.0, Some(12.0)),
            (true, false)
        );
        assert_eq!(
            super::walk_arrival_state(true, 40.0, Some(12.0)),
            (false, false)
        );
    }

    #[test]
    fn route_eta_keys_survive_countdown_and_rank_changes() {
        let row = |label: &str, departure_epoch_ms| super::EtaDisplay {
            label: label.into(),
            clock: "12:34".into(),
            live: true,
            minutes: Some(1),
            departure_epoch_ms,
            agency: Some("KMB".into()),
        };
        let first = [row("12", Some(100_000)), row("13", Some(160_000))];
        let next = [row("Now", Some(160_000)), row("11", Some(100_000))];
        let keys = |rows: &[super::EtaDisplay]| {
            super::visible_route_etas(rows)
                .map(|(key, _)| key)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(&first),
            keys(&next).into_iter().rev().collect::<Vec<_>>()
        );
        let fallback = [row("12", None), row("11", None)];
        assert_ne!(keys(&fallback)[0], keys(&fallback)[1]);
    }

    use std::collections::HashSet;

    use crate::i18n::Lang;
    use super::{
        default_search_entries, departure_wait_ms, eta_num_class, format_route_minutes,
        pin_eta_candidate, search_entries, tram_route_eta_label,
        valid_route_digits, valid_route_letters, viewed_route, BusCompany, EtaDisplay, SearchEntry,
        SearchMode,
    };
    use crate::api::gmb::RouteSummary;
    use crate::api::rail_data;

    #[test]
    fn stop_offsets_follow_wheels_timeline_for_kmb_7m() {
        let stops =
            crate::api::catalog::route_stops(crate::api::catalog::Operator::Kmb, "7M", "O", "1")
                .expect("bundled 7M stops")
                .map(|(sequence, stop)| super::RouteStop {
                    id: stop.id.clone(),
                    sequence: sequence.to_string(),
                    name_tc: stop.name_tc.clone(),
                    name_en: stop.name_en.clone(),
                    lat: Some(stop.lat),
                    lon: Some(stop.lon),
                })
                .collect::<Vec<_>>();
        let offsets = super::stop_offsets(&stops, 0);
        assert_eq!(offsets[0], None);
        assert_eq!(offsets[1], Some(3));
        assert!(offsets.windows(2).skip(1).all(|pair| pair[0] <= pair[1]));
        assert!(matches!(offsets.last().copied().flatten(), Some(14..=16)));
        assert!(super::stop_offsets(&stops, 3)[..=3]
            .iter()
            .all(Option::is_none));
    }

    #[test]
    fn nearest_stop_picks_closest_within_radius() {
        let stop = |id: &str, lat: f64, lon: f64| super::RouteStop {
            id: id.into(),
            sequence: String::new(),
            name_tc: String::new(),
            name_en: String::new(),
            lat: Some(lat),
            lon: Some(lon),
        };
        let mut coordless = stop("NOCOORDS", 22.4, 114.2);
        coordless.lat = None;
        coordless.lon = None;
        // ~30 m away, ~400 m away, ~10 km away, and one without coordinates.
        let stops = [
            stop("NEAR", 22.4001, 114.2001),
            stop("MID", 22.404, 114.2),
            coordless,
            stop("FAR", 22.5, 114.2),
        ];
        let here = Some((22.4, 114.2));
        assert_eq!(super::nearest_stop_id(&stops, here), Some("NEAR"));
        // The last stop is arrival-only: when it is the closest, the
        // next-nearest boardable stop wins instead.
        let stops = [stop("MID", 22.404, 114.2), stop("NEAR", 22.4001, 114.2001)];
        assert_eq!(super::nearest_stop_id(&stops, here), Some("MID"));
        // A device beyond the radius keeps the first-stop default (None).
        assert_eq!(super::nearest_stop_id(&stops, Some((22.3, 114.2))), None);
        assert_eq!(super::nearest_stop_id(&stops, None), None);
    }

    #[test]
    fn route_stop_names_fall_back_to_the_other_language() {
        let stop = super::RouteStop {
            id: "X1".into(),
            sequence: "1".into(),
            name_tc: String::new(),
            name_en: "Lok Fu".into(),
            lat: None,
            lon: None,
        };
        assert_eq!(stop.name(super::Lang::ZhHk), "Lok Fu");
    }

    #[test]
    fn route_minutes_are_formatted_for_the_map_sheet() {
        assert_eq!(format_route_minutes(0, Lang::En), "Now");
        assert_eq!(format_route_minutes(0, Lang::ZhHk), "Now");
        assert_eq!(format_route_minutes(7, Lang::En), "7m");
        assert_eq!(format_route_minutes(60, Lang::En), "1h00m");
        assert_eq!(format_route_minutes(70, Lang::En), "1h10m");
    }

    #[test]
    fn now_keeps_the_big_eta_size() {
        assert_eq!(eta_num_class("Now", true, Some(0)), "wrc-eta-num live");
        assert_eq!(eta_num_class("7m", true, Some(7)), "wrc-eta-num live");
        assert_eq!(eta_num_class("即將開出", true, None), "wrc-eta-num live text");
        assert_eq!(crate::i18n::format_minutes(crate::i18n::Lang::ZhHk, Some(0)), "Now");
        assert_eq!(crate::i18n::format_minutes(crate::i18n::Lang::En, Some(0)), "Now");
        assert_eq!(crate::i18n::format_minutes(crate::i18n::Lang::ZhHk, Some(3)), "3 分鐘");
        assert_eq!(crate::i18n::format_minutes(crate::i18n::Lang::En, Some(3)), "3 min");
        assert_eq!(crate::i18n::format_minutes(crate::i18n::Lang::En, None), "No data available");
    }

    #[test]
    fn pinned_departure_uses_exact_eta_epoch_when_available() {
        let now_ms = 100_000;
        assert_eq!(departure_wait_ms(1, Some(now_ms + 45_000), now_ms), 45_000);
        assert_eq!(departure_wait_ms(1, None, now_ms), 60_000);
        assert_eq!(departure_wait_ms(1, Some(now_ms - 1), now_ms), 1_000);
    }

    #[test]
    fn pin_candidate_skips_expired_exact_departures() {
        let now_ms = 100_000;
        let row = |minutes, departure_epoch_ms| EtaDisplay {
            label: format!("{minutes}m"),
            clock: String::new(),
            live: true,
            minutes: Some(minutes),
            departure_epoch_ms,
            agency: None,
        };
        let rows = vec![row(1, Some(now_ms - 5_000)), row(24, Some(now_ms + 45_000))];
        assert_eq!(
            pin_eta_candidate(&rows, now_ms),
            Some((24, Some(now_ms + 45_000), None))
        );
        assert_eq!(pin_eta_candidate(&rows[..1], now_ms), None);
    }

    #[test]
    fn tram_arrivals_and_terminus_departures_use_now() {
        let departure = crate::api::tram::Departure {
            destination_code: "SKT".into(),
            destination_en: "Shau Kei Wan".into(),
            destination_tc: "筲箕灣".into(),
            minutes_until: 0,
            scheduled: false,
            estimated_arrival_time: None,
            estimated_dep_time: None,
            route_stations: Vec::new(),
            route_code: None,
            tram_no: None,
        };
        assert_eq!(tram_route_eta_label(&departure, super::Lang::ZhHk), "Now");

        let departing = crate::api::tram::Departure {
            estimated_dep_time: Some("2026-11-26T22:00:00+08:00".into()),
            ..departure
        };
        assert_eq!(tram_route_eta_label(&departing, super::Lang::ZhHk), "Now");
    }

    #[test]
    fn rail_rows_become_searchable_entries() {
        let rows = vec![
            crate::api::search::SearchRoute {
                route: "TCL".into(),
                operator: "MTR",
                operator_colour: "#F7943E",
                origin: "香港".into(),
                destination: "東涌".into(),
                origin_en: "Hong Kong".into(),
                destination_en: "Tung Chung".into(),
                joint_operator: None,
                joint_operator_colour: None,
                joint_direction: None,
                direction: "UT".into(),
                service_type: "1".into(),
                route_id: None,
                region: None,
            },
            crate::api::search::SearchRoute {
                route: "614P".into(),
                operator: "LRT",
                operator_colour: "#D3A809",
                origin: "屯門碼頭".into(),
                destination: "兆康".into(),
                origin_en: "Tuen Mun Ferry Pier".into(),
                destination_en: "Siu Hong".into(),
                joint_operator: None,
                joint_operator_colour: None,
                joint_direction: None,
                direction: "O".into(),
                service_type: "1".into(),
                route_id: None,
                region: None,
            },
        ];
        let entries = search_entries("T", SearchMode::All, &rows, true);
        assert!(entries
            .iter()
            .any(|entry| matches!(entry, SearchEntry::Rail(route) if route.code == "TCL" && !route.light_rail)));
        let entries = search_entries("614", SearchMode::All, &rows, true);
        assert!(entries
            .iter()
            .any(|entry| matches!(entry, SearchEntry::Rail(route) if route.code == "614P" && route.light_rail)));
        // Rail rows stay out of minibus search but appear in bus-mode search.
        assert!(search_entries("T", SearchMode::Minibus, &rows, true).is_empty());
        assert!(search_entries("T", SearchMode::Bus, &rows, true)
            .iter()
            .any(|entry| matches!(entry, SearchEntry::Rail(_))));
    }

    #[test]
    fn bundled_letter_search_returns_only_routes_with_that_prefix() {
        let routes = crate::api::search::bundled_index();
        let letters = valid_route_letters("", SearchMode::Bus, &routes);
        for letter in ["A", "O"] {
            assert!(letters.contains(&letter.chars().next().unwrap()));
            let rows = search_entries(letter, SearchMode::Bus, &routes, true);
            assert!(!rows.is_empty());
            assert!(rows.iter().all(|row| row.route_code().starts_with(letter)));
        }
    }

    #[test]
    fn joint_search_uses_each_operators_own_service_type() {
        let routes = crate::api::search::bundled_index();
        let results = search_entries("富蝶", SearchMode::Bus, &routes, false);
        let services = results
            .iter()
            .filter_map(|entry| match entry {
                SearchEntry::Bus(row) if row.company == BusCompany::Kmb && row.route == "307P" => {
                    Some(row.service_type.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(services, ["2"]);
    }

    #[test]
    fn bundled_tram_route_details_are_available_without_a_network_wait() {
        use super::{bundled_route_stops, RouteSelection};

        let stops = bundled_route_stops(&RouteSelection::Tram {
            direction: crate::api::tram::Direction::Eastbound,
        })
        .expect("bundled eastbound tram stops");
        assert!(stops.len() > 50);
        assert!(stops
            .iter()
            .all(|stop| stop.lat.is_some() && stop.lon.is_some()));
        assert_eq!(stops.first().map(|stop| stop.id.as_str()), Some("KTT"));
    }

    #[test]
    fn bundled_kmb_route_details_keep_stop_order_and_use_one_language() {
        use super::{bundled_bus_routes, bundled_route_stops, Lang, RouteSelection};

        let routes = bundled_bus_routes();
        let bus = routes
            .iter()
            .find(|row| {
                row.company == BusCompany::Kmb
                    && row.route == "1"
                    && row.direction == "O"
                    && row.service_type == "1"
            })
            .unwrap();
        let stops = bundled_route_stops(&RouteSelection::Bus(bus.clone())).unwrap();
        assert_eq!(stops[0].name(Lang::ZhHk), "竹園邨總站");
        assert_eq!(stops[0].name(Lang::En), "Chuk Yuen Estate Bus Terminus");
        assert!(stops
            .last()
            .unwrap()
            .name(Lang::ZhHk)
            .starts_with("尖沙咀碼頭"));
        assert!(stops.windows(2).all(|pair| {
            pair[0].sequence.parse::<u32>().unwrap() < pair[1].sequence.parse::<u32>().unwrap()
        }));
    }

    #[test]
    fn unified_search_merges_bus_and_gmb_routes_and_letters() {
        let route = |route: &str,
                     operator: &'static str,
                     direction: &str,
                     service_type: &str,
                     region: Option<&str>| {
            crate::api::search::SearchRoute {
                route: route.to_owned(),
                operator,
                operator_colour: "#000000",
                origin: "尖沙咀".to_owned(),
                destination: "竹園邨".to_owned(),
                origin_en: "Tsim Sha Tsui".to_owned(),
                destination_en: "Chuk Yuen".to_owned(),
                joint_operator: None,
                joint_operator_colour: None,
                joint_direction: None,
                direction: direction.to_owned(),
                service_type: service_type.to_owned(),
                route_id: None,
                region: region.map(str::to_owned),
            }
        };
        let routes = vec![
            route("1", "KMB", "I", "1", None),
            route("1", "KMB", "O", "1", None),
            route("1", "KMB", "O", "2", None),
            route("1", "CTB", "O", "1", None),
            route("1", "GMB", "1", "", Some("HKI")),
            route("1", "GMB", "2", "", Some("HKI")),
            route("1", "GMB", "1", "", Some("KLN")),
            route("14M", "GMB", "1", "", Some("HKI")),
        ];
        let results = search_entries("1", SearchMode::All, &routes, true);
        assert_eq!(results.len(), 6);
        assert_eq!(
            results
                .iter()
                .filter(|entry| matches!(entry, SearchEntry::Bus(route) if route.company == BusCompany::Kmb))
                .count(),
            2
        );
        assert_eq!(
            results
                .iter()
                .filter(|entry| matches!(entry, SearchEntry::Bus(route) if route.company == BusCompany::Ctb))
                .count(),
            1
        );
        assert!(results
            .iter()
            .any(|entry| matches!(entry, SearchEntry::Bus(route) if route.route == "1")));
        assert!(results.iter().any(
            |entry| matches!(entry, SearchEntry::Gmb(route) if route.route_code == "1" && route.region == "HKI")
        ));
        assert!(valid_route_letters("14", SearchMode::All, &routes).contains(&'M'));
        assert!(valid_route_letters("14", SearchMode::Bus, &routes).is_empty());
        assert_eq!(
            valid_route_digits("1", SearchMode::All, &routes),
            HashSet::from(['4'])
        );
        assert!(valid_route_digits("14", SearchMode::All, &routes).is_empty());

        let all = default_search_entries(SearchMode::All, &routes, &[]);
        assert_eq!(all.len(), 6);
        let recent = viewed_route(&all[all.len() - 1]);
        let defaults =
            default_search_entries(SearchMode::All, &routes, std::slice::from_ref(&recent));
        assert_eq!(defaults.len(), 1);
        assert_eq!(viewed_route(&defaults[0]), recent);
    }

    #[test]
    fn gmb_search_rows_keep_route_variants_separate_and_directions_together() {
        use crate::api::gmb::{Direction, RouteVariant};

        let summary = RouteSummary {
            route_code: "1".to_owned(),
            route_id: String::new(),
            region: "HKI".to_owned(),
        };
        let variants = vec![
            RouteVariant {
                route_id: "normal".to_owned(),
                route_code: "1".to_owned(),
                description_tc: "正常班次".to_owned(),
                directions: vec![
                    Direction {
                        route_seq: "1".to_owned(),
                        orig_tc: "甲".to_owned(),
                        dest_tc: "乙".to_owned(),
                        orig_en: String::new(),
                        dest_en: String::new(),
                        headways: Vec::new(),
                    },
                    Direction {
                        route_seq: "2".to_owned(),
                        orig_tc: "乙".to_owned(),
                        dest_tc: "甲".to_owned(),
                        orig_en: String::new(),
                        dest_en: String::new(),
                        headways: Vec::new(),
                    },
                ],
            },
            RouteVariant {
                route_id: "special".to_owned(),
                route_code: "1".to_owned(),
                description_tc: "特別班次".to_owned(),
                directions: vec![Direction {
                    route_seq: "3".to_owned(),
                    orig_tc: "丙".to_owned(),
                    dest_tc: "丁".to_owned(),
                    orig_en: String::new(),
                    dest_en: String::new(),
                    headways: Vec::new(),
                }],
            },
        ];

        let groups = super::gmb_variant_options(&summary, &variants);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].len(), 2);
        assert!(groups.iter().all(|group| group[0].show_variant));
    }

    fn gmb_test_option(route_id: &str, route_seq: &str) -> super::GmbOption {
        super::GmbOption {
            region: "HKI".to_owned(),
            route_code: "3".to_owned(),
            route_id: route_id.to_owned(),
            route_seq: route_seq.to_owned(),
            origin: if route_seq == "1" { "甲" } else { "乙" }.to_owned(),
            destination: if route_seq == "1" { "乙" } else { "甲" }.to_owned(),
            origin_en: String::new(),
            destination_en: String::new(),
            description: if route_id == "special" {
                "特別班次"
            } else {
                "正常班次"
            }
            .to_owned(),
            show_variant: true,
        }
    }

    #[test]
    fn gmb_opposite_direction_stays_inside_the_selected_variant() {
        let alternatives = vec![
            gmb_test_option("normal", "1"),
            gmb_test_option("normal", "2"),
            gmb_test_option("special", "1"),
        ];
        let normal_one = gmb_test_option("normal", "1");
        let special_one = gmb_test_option("special", "1");
        assert_eq!(
            super::gmb_opposite_choice(&normal_one, &alternatives).map(|choice| choice.route_seq),
            Some("2".to_owned())
        );
        assert!(super::gmb_opposite_choice(&special_one, &alternatives).is_none());
    }

    #[test]
    fn gmb_variant_switch_prefers_the_same_direction_when_available() {
        let alternatives = vec![
            gmb_test_option("normal", "1"),
            gmb_test_option("normal", "2"),
            gmb_test_option("special", "1"),
            gmb_test_option("special", "2"),
        ];
        let choice =
            super::gmb_variant_choice("special", &gmb_test_option("normal", "2"), &alternatives)
                .expect("matching special direction");
        assert_eq!(choice.route_id, "special");
        assert_eq!(choice.route_seq, "2");
    }

    fn rail_test_stops(codes: &[&str]) -> Vec<super::map::MapStop> {
        codes
            .iter()
            .filter_map(|code| {
                rail_data::mtr_station(code).map(|station| super::map::MapStop {
                    id: (*code).to_owned(),
                    name: station.name_en.to_owned(),
                    lat: station.lat,
                    lon: station.lon,
                    distance_along: None,
                })
            })
            .collect()
    }

    #[test]
    fn rail_marker_geometry_gives_each_branch_leg_its_own_track() {
        let codes: Vec<&str> = rail_data::mtr_line("EAL").unwrap().all_station_codes();
        let stops = rail_test_stops(&codes);
        let (shapes, markers) = super::rail_marker_geometry("EAL", 1, &stops).unwrap();
        // Main leg plus the Lok Ma Chau and race-day Racecourse branch legs.
        assert_eq!(shapes.len(), 3);
        // Every leg station gets a marker; branch-leg ids carry the suffix.
        assert!(markers.iter().any(|stop| stop.id == "ADM"));
        assert!(markers.iter().any(|stop| stop.id == "LMC#1"));
        assert!(markers.iter().any(|stop| stop.id == "ADM#1"));
        // The race-day leg calls at Racecourse (大學 → 馬場 → 沙田) and its
        // track actually runs through the station, not via Fo Tan.
        assert!(markers.iter().any(|stop| stop.id == "RAC#2"));
        let rac = rail_data::mtr_station("RAC").unwrap();
        let near_rac = shapes[2]
            .iter()
            .any(|&p| crate::api::shape::haversine_m(p, (rac.lat, rac.lon)) < 100.0);
        assert!(near_rac, "race-day leg shape must pass through RAC");
        assert!(markers
            .iter()
            .all(|stop| stop.distance_along.unwrap_or(-1.0) >= 0.0));
        // The branch leg's track actually reaches Lok Ma Chau.
        let lmc = rail_data::mtr_station("LMC").unwrap();
        let near_terminus = shapes[1]
            .iter()
            .any(|&p| crate::api::shape::haversine_m(p, (lmc.lat, lmc.lon)) < 300.0);
        assert!(near_terminus, "branch leg shape must reach LMC");
    }

    #[test]
    fn rail_marker_geometry_reverses_direction_and_covers_spur() {
        let codes: Vec<&str> = rail_data::mtr_line("TKL").unwrap().all_station_codes();
        let stops = rail_test_stops(&codes);
        let (shapes, markers) = super::rail_marker_geometry("TKL", 2, &stops).unwrap();
        assert_eq!(shapes.len(), 2);
        // Direction 2's branch leg runs NOP…TIK then out the spur to LHP.
        assert!(markers.iter().any(|stop| stop.id == "LHP#1"));
        let lhp = rail_data::mtr_station("LHP").unwrap();
        let near_terminus = shapes[1]
            .iter()
            .any(|&p| crate::api::shape::haversine_m(p, (lhp.lat, lhp.lon)) < 300.0);
        assert!(near_terminus, "spur leg shape must reach LHP");
    }

    #[test]
    fn tram_marker_stops_gain_track_alongs() {
        let stops = vec![super::map::MapStop {
            id: "x".to_owned(),
            name: "x".to_owned(),
            lat: 22.2866,
            lon: 114.1417,
            distance_along: None,
        }];
        let (path, markers) = super::tram_route_geometry(&stops);
        assert!(markers[0].distance_along.is_some());
        assert!(!path.is_empty());
    }
}
