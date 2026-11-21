use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use dioxus::core::Task;
use dioxus::prelude::*;
use futures::future::join_all;
use futures::{channel::oneshot, future, stream, StreamExt};
use futures_timer::Delay;

use crate::{
    api::{self, catalog, ctb, gmb, kmb, lrt, mtr},
    haptics::{haptic, Haptic},
    i18n::{self, text, Lang, Text},
    live_update,
    store::{self, Favourite},
};

use super::map::{self, MapEvent, MapPin, MapView};
use super::tram::{TramStopList, TramStopSheet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HomeMode {
    Bus,
    Mtr,
    Minibus,
    Lrt,
    Tram,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    All,
    Bus,
    Minibus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Screen {
    Home,
    Search(SearchMode),
    Route(RouteSelection),
    MtrStation { line: String, station: String },
    LrtStation { station: String },
    TramStop { code: String },
    Favourites,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GmbOption {
    region: String,
    route_code: String,
    route_id: String,
    route_seq: String,
    origin: String,
    destination: String,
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
}

impl RouteSelection {
    fn route(&self) -> &str {
        match self {
            Self::Bus(route) => &route.route,
            Self::Gmb { choice, .. } => &choice.route_code,
        }
    }

    fn colour(&self) -> &'static str {
        match self {
            Self::Bus(route) => match route.company {
                BusCompany::Kmb => "#EF4444",
                BusCompany::Ctb => "#0053B9",
            },
            Self::Gmb { .. } => "#34C759",
        }
    }

    fn operator(&self) -> &'static str {
        match self {
            Self::Bus(route) => match route.company {
                BusCompany::Kmb => "KMB",
                BusCompany::Ctb => "CTB",
            },
            Self::Gmb { .. } => "GMB",
        }
    }

    fn destination(&self) -> &str {
        match self {
            Self::Bus(route) => &route.destination,
            Self::Gmb { choice, .. } => &choice.destination,
        }
    }

    fn key(&self) -> String {
        match self {
            Self::Bus(route) => format!(
                "{}-{}-{}-{}",
                route.route,
                route.company.tag(),
                route.direction,
                route.service_type
            ),
            Self::Gmb { choice, .. } => format!(
                "{}-{}-{}-{}",
                choice.region, choice.route_id, choice.route_seq, choice.description
            ),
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
}

impl SearchEntry {
    fn route_code(&self) -> &str {
        match self {
            Self::Bus(route) => &route.route,
            Self::Gmb(route) => &route.route_code,
        }
    }

    fn sort_order(&self) -> u8 {
        match self {
            Self::Bus(route) if route.company == BusCompany::Kmb => 0,
            Self::Bus(_) => 1,
            Self::Gmb(_) => 2,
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
    let mut minibuses = HashMap::<(String, String), gmb::RouteSummary>::new();
    let mut insert_bus = |route: BusRoute| {
        let key = (
            route.route.clone(),
            route.company,
            route.service_type.clone(),
        );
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
    for route in matches {
        match route.operator {
            "KMB" | "LWB" | "CTB" if mode != SearchMode::Minibus => {
                insert_bus(BusRoute {
                    route: route.route.clone(),
                    company: if route.operator == "CTB" {
                        BusCompany::Ctb
                    } else {
                        BusCompany::Kmb
                    },
                    direction: route.direction.clone(),
                    service_type: route.service_type.clone(),
                    origin: route.origin.clone(),
                    destination: route.destination.clone(),
                    origin_en: route.origin_en.clone(),
                    destination_en: route.destination_en.clone(),
                });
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
            _ => {}
        }
    }
    let mut entries = buses
        .into_values()
        .map(SearchEntry::Bus)
        .chain(minibuses.into_values().map(SearchEntry::Gmb))
        .collect::<Vec<_>>();
    entries.sort_by(|left, right| {
        left.route_code()
            .cmp(right.route_code())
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
    let recent = recent
        .iter()
        .filter_map(|route| by_id.get(route).map(|entry| (*entry).clone()))
        .collect::<Vec<_>>();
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
    fn name(&self, lang: Lang) -> &str {
        let name = i18n::name(lang, &self.name_tc, &self.name_en);
        if name.trim().is_empty() {
            &self.id
        } else {
            name
        }
    }
}

const STOP_DWELL_SECONDS: f64 = 60.0;
const BUS_METRES_PER_SECOND: f64 = 4.7;

/// Estimated minutes from `from` to each later stop, from straight-line
/// distance plus a fixed dwell per stop (fitted to Wheels' route timeline).
fn stop_offsets(stops: &[RouteStop], from: usize) -> Vec<Option<i64>> {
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
            seconds += STOP_DWELL_SECONDS;
            if let (Some((lat, lon)), Some((next_lat, next_lon))) = (previous, point) {
                seconds += api::nearby::haversine_distance(lat, lon, next_lat, next_lon)
                    / BUS_METRES_PER_SECOND;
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
    remark: String,
    departure_ms: Option<i64>,
}

#[component]
pub fn App() -> Element {
    let screen = use_signal(|| Screen::Home);
    let navigation_stack = use_signal(|| vec![Screen::Home]);
    let home_modes = use_signal(|| {
        HashSet::from([
            HomeMode::Bus,
            HomeMode::Mtr,
            HomeMode::Minibus,
            HomeMode::Lrt,
        ])
    });
    let bus_routes = use_signal(bundled_bus_routes);
    let search_routes = use_signal(api::search::bundled_index);
    let mut language = use_signal(Lang::default);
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
    let nearby_rows = use_signal(Vec::<api::nearby::NearbyDeparture>::new);
    let mut nearby_refresh_task = use_signal(|| None::<Task>);
    let mut nearby_retry = use_signal(|| 0_u64);
    let mut nearby_sheet_expanded = use_signal(|| false);
    let show_splash = use_signal(|| true);
    let splash_fading = use_signal(|| false);
    let main_css_ready = use_signal(|| false);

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

    use_future(live_update::listen_for_native_unpin);

    use_future(move || async move {
        let settings = store::STORE.load_settings().await.unwrap_or_default();
        language.set(match settings.language {
            store::Language::ZhHk => Lang::ZhHk,
            store::Language::En => Lang::En,
        });
    });

    use_future(move || async move {
        favourites.set(store::load().await);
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
                window.addEventListener("resize", updateSafeArea);
                window.addEventListener("orientationchange", updateSafeArea);
                await new Promise(() => {});
            "#,
        );
        std::future::pending::<()>().await;
    });

    use_effect(move || {
        let home_visible = screen() == Screen::Home;
        let (lat, lon) = device_location();
        let _retry = nearby_retry();
        if let Some(previous) = nearby_refresh_task.peek().as_ref() {
            previous.cancel();
        }
        if !home_visible {
            return;
        }
        let mut nearby_rows = nearby_rows;
        let bundled = api::nearby::bundled_departures(lat, lon, 500.0);
        nearby_rows.set(bundled.clone());
        nearby_refresh_task.set(Some(spawn(async move {
            let mut batches: [Vec<_>; 5] = Default::default();
            loop {
                let _ = api::nearby::nearby_departures(lat, lon, 500.0, |operator, rows| {
                    if batches[operator].is_empty() && rows.is_empty() {
                        return;
                    }
                    batches[operator] = rows;
                    nearby_rows.set(api::nearby::with_live_departures(&bundled, &batches));
                })
                .await;
                Delay::new(Duration::from_secs(30)).await;
            }
        })));
    });

    use_future(move || async move {
        loop {
            Delay::new(Duration::from_secs(30)).await;
            favourite_revision += 1;
        }
    });

    use_future(move || async move {
        Delay::new(Duration::from_millis(750)).await;
        dismiss_splash(show_splash, splash_fading);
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
                    if (event.state && event.state.hkTransit) {
                        dioxus.send({ id: "", kind: "back" });
                    }
                });
                window.addEventListener("hk-back", () => {
                    const state = window.history.state;
                    if (state && state.hkTransit && !state.root) {
                        window.history.back();
                    } else if (document.querySelector(".nearby-sheet.expanded")) {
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
                const requestLocation = () => {
                    if (typeof window.HkAndroid?.requestLocation === "function") {
                        window.HkAndroid.requestLocation();
                    } else if (!navigator.geolocation) {
                        dioxus.send({ id: "", kind: "location-denied" });
                    } else {
                        navigator.geolocation.getCurrentPosition(
                            ({ coords }) => dioxus.send({
                                id: "",
                                kind: "location",
                                lat: coords.latitude,
                                lon: coords.longitude
                            }),
                            () => dioxus.send({ id: "", kind: "location-denied" }),
                            { enableHighAccuracy: true, timeout: 12000, maximumAge: 30000 }
                        );
                    }
                };
                window.__hkRequestLocation = requestLocation;
                window.addEventListener("hk-location", (event) => {
                    const detail = event.detail || {};
                    if (Number.isFinite(detail.lat) && Number.isFinite(detail.lon)) {
                        dioxus.send({
                            id: "",
                            kind: "location",
                            lat: detail.lat,
                            lon: detail.lon
                        });
                    } else {
                        dioxus.send({ id: "", kind: "location-denied" });
                    }
                });
                requestLocation();
                await new Promise(() => {});
            "#,
        );
        while let Ok(event) = evaluation.recv::<MapEvent>().await {
            match event.kind.as_str() {
                "location" => {
                    if let (Some(lat), Some(lon)) = (event.lat, event.lon) {
                        device_location_available.set(true);
                        device_location.set((lat, lon));
                        map::set_user_location(lat, lon, true);
                    }
                }
                "location-denied" => {
                    device_location_available.set(false);
                    device_location.set((22.2976, 114.1722));
                    map::set_fallback_location(22.2976, 114.1722, true);
                }
                _ => {}
            }
        }
    });

    use_future(move || async move {
        let mut evaluation = document::eval(
            r#"
                let listStartY = null;
                let homeDrag = null;
                const sendHomeSheetSwipe = (startY, endY) => {
                    const delta = endY - startY;
                    const expanded = delta < -24 ? true : delta > 24 ? false : null;
                    if (expanded !== null) {
                        if (expanded) {
                            document.querySelector(".nearby-list")?.scrollTo({ top: 0 });
                        }
                        dioxus.send({
                            id: "",
                            kind: "home-sheet",
                            expanded
                        });
                    }
                };
                const beginSheetDrag = (event, handle, sheetSelector, expandedRatio, collapsedRatio) => {
                    const sheet = handle.closest(sheetSelector);
                    if (!sheet) return null;
                    const overlay = sheet.closest(".home-overlay");
                    const chips = overlay?.querySelector(".mode-chips");
                    if (!overlay || !chips) return null;
                    const min = window.innerHeight * expandedRatio;
                    const max = window.innerHeight * collapsedRatio;
                    const position = sheet.getBoundingClientRect().top;
                    overlay.style.setProperty("--home-sheet-top", `${position}px`);
                    sheet.style.transition = "none";
                    chips.style.transition = "none";
                    try {
                        handle.setPointerCapture(event.pointerId);
                    } catch {}
                    return {
                        pointerId: event.pointerId,
                        handle,
                        sheet,
                        overlay,
                        chips,
                        lastY: event.clientY,
                        lastTime: event.timeStamp,
                        position,
                        min,
                        max,
                        velocity: 0
                    };
                };
                const updateSheetDrag = (drag, event) => {
                    const delta = event.clientY - drag.lastY;
                    const elapsed = event.timeStamp - drag.lastTime;
                    if (delta !== 0) {
                        if (elapsed > 0) drag.velocity = delta / elapsed;
                        drag.position = Math.max(drag.min, Math.min(drag.max, drag.position + delta));
                        drag.overlay.style.setProperty("--home-sheet-top", `${drag.position}px`);
                        drag.lastY = event.clientY;
                        drag.lastTime = event.timeStamp;
                    }
                };
                const clearSheetDrag = (drag) => {
                    drag.sheet.style.transition = "";
                    drag.chips.style.transition = "";
                    requestAnimationFrame(() => {
                        drag.overlay.style.removeProperty("--home-sheet-top");
                    });
                };
                const finishHomeDrag = (drag, event) => {
                    if (event.clientY !== drag.lastY) updateSheetDrag(drag, event);
                    if (event.timeStamp - drag.lastTime > 100) drag.velocity = 0;
                    const expanded = Math.abs(drag.velocity) > 0.5
                        ? drag.velocity < 0
                        : drag.position < (drag.min + drag.max) / 2;
                    drag.overlay.classList.toggle("sheet-expanded", expanded);
                    drag.sheet.classList.toggle("expanded", expanded);
                    clearSheetDrag(drag);
                    if (expanded) {
                        document.querySelector(".nearby-list")?.scrollTo({ top: 0 });
                    }
                    dioxus.send({
                        id: "",
                        kind: "home-sheet",
                        expanded
                    });
                };
                const cancelSheetDrag = (drag) => {
                    if (drag) clearSheetDrag(drag);
                };
                document.addEventListener("pointerdown", (event) => {
                    const homeHandle = event.target.closest(".nearby-sheet-handle");
                    if (homeHandle) {
                        homeDrag = beginSheetDrag(
                            event,
                            homeHandle,
                            ".nearby-sheet",
                            0.17,
                            0.575
                        );
                        return;
                    }
                }, { passive: true });
                document.addEventListener("pointermove", (event) => {
                    if (homeDrag && homeDrag.pointerId === event.pointerId) {
                        updateSheetDrag(homeDrag, event);
                    }
                }, { passive: true });
                document.addEventListener("pointerup", (event) => {
                    if (homeDrag && homeDrag.pointerId === event.pointerId) {
                        finishHomeDrag(homeDrag, event);
                        homeDrag = null;
                    }
                }, { passive: true });
                document.addEventListener("pointercancel", () => {
                    cancelSheetDrag(homeDrag);
                    homeDrag = null;
                }, { passive: true });
                document.addEventListener("touchstart", (event) => {
                    const nearbyList = event.target.closest(".nearby-list");
                    if (
                        !event.target.closest(".nearby-sheet-handle") &&
                        nearbyList &&
                        nearbyList.scrollTop === 0
                    ) {
                        listStartY = event.touches[0]?.clientY ?? null;
                    }
                }, { passive: true });
                document.addEventListener("touchend", (event) => {
                    if (listStartY !== null) {
                        const touch = event.changedTouches[0];
                        if (touch) {
                            sendHomeSheetSwipe(listStartY, touch.clientY);
                        }
                        listStartY = null;
                    }
                }, { passive: true });
                document.addEventListener("touchcancel", () => {
                    listStartY = null;
                }, { passive: true });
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
            }
        }
    });

    use_effect(|| {
        document::eval(include_str!("../../assets/sheet-drag.js"));
    });

    use_effect(move || {
        if screen() != Screen::Home {
            return;
        }
        let modes = home_modes();
        let mut pins = if modes.contains(&HomeMode::Mtr) {
            mtr_lines()
                .into_iter()
                .flat_map(|line| {
                    let line_code = line.code;
                    let line_colour = line.colour;
                    line.stations.into_iter().filter_map(move |station| {
                        Some(MapPin {
                            id: format!("mtr|{line_code}|{}", station.code),
                            kind: "mtr".to_owned(),
                            colour: line_colour.clone(),
                            label: station.chinese,
                            lat: station.lat?,
                            lon: station.lon?,
                        })
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if modes.contains(&HomeMode::Lrt) {
            pins.extend(lrt_stations().into_iter().filter_map(|station| {
                Some(MapPin {
                    id: format!("lrt|{}", station.id),
                    kind: "lrt".to_owned(),
                    colour: "#6cbb45".to_owned(),
                    label: station.chinese,
                    lat: station.lat?,
                    lon: station.lon?,
                })
            }));
        }
        map::set_pins(&pins);
    });

    use_effect(move || {
        if main_css_ready() {
            dismiss_splash(show_splash, splash_fading);
        }
    });

    let mut last_selected_pin = use_signal(|| None::<String>);
    let on_map_event = move |event: MapEvent| match event.kind.as_str() {
        "near-user" => haptic(Haptic::Soft),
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
                push_navigation(
                    screen,
                    navigation_stack,
                    Screen::MtrStation {
                        line: line.to_owned(),
                        station: station.to_owned(),
                    },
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
                push_navigation(
                    screen,
                    navigation_stack,
                    Screen::LrtStation {
                        station: station.to_owned(),
                    },
                );
            }
        }
        "stop" => {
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

    let main_css = include_str!("../../assets/main.css");
    let critical_css = format!(
        r#"
            @font-face {{ font-family: "Geist"; src: url("{}") format("woff2"); font-weight: 100 900; font-style: normal; font-display: block; }}
            @font-face {{ font-family: "Glow Sans TC"; src: url("{}") format("woff2"); font-weight: 400; font-style: normal; font-display: block; }}
            @font-face {{ font-family: "Glow Sans TC"; src: url("{}") format("woff2"); font-weight: 500; font-style: normal; font-display: block; }}
            @font-face {{ font-family: "Glow Sans TC"; src: url("{}") format("woff2"); font-weight: 700; font-style: normal; font-display: block; }}
            html, body, #main, #app {{ width: 100%; height: 100%; margin: 0; background: #000; }}
            .app-shell {{ position: relative; width: 100%; height: 100dvh; overflow: hidden; background: #000; }}
            .splash-screen {{ position: fixed; z-index: 9999; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; background: #000; color: #fff; font-family: "Geist", "Glow Sans TC", sans-serif; }}
        "#,
        asset!("/assets/fonts/Geist-Variable.woff2"),
        asset!("/assets/fonts/GlowSansTC-Regular.woff2"),
        asset!("/assets/fonts/GlowSansTC-Medium.woff2"),
        asset!("/assets/fonts/GlowSansTC-Bold.woff2"),
    );
    let favourites_open = matches!(screen(), Screen::Favourites);
    let is_home = matches!(screen(), Screen::Home | Screen::Favourites);
    rsx! {
        style { "{critical_css}{main_css}" }
        main {
            class: if is_home { "app-shell home-page" } else { "app-shell" },
            style: "position: relative; width: 100%; height: 100dvh; overflow: hidden; background: transparent;",
            MapView { on_event: on_map_event }
            match screen() {
                Screen::Home | Screen::Favourites => {
                    let enabled_modes = home_modes();
                    let departures = nearby_for_modes(&nearby_rows.read(), &enabled_modes);
                    let bus_routes_for_nearby = bus_routes();
                    rsx! {
                        div {
                            class: if nearby_sheet_expanded() { "home-overlay sheet-expanded" } else { "home-overlay" },
                            "inert": favourites_open.then_some(""),
                            div { class: "home-map-watermark",
                                span { class: "home-mark", "港" }
                                strong { "港行" }
                            }
                            button {
                                class: "home-locate",
                                aria_label: "定位",
                                onclick: move |_| {
                                    haptic(Haptic::Medium);
                                    request_device_location();
                                },
                                LocateIcon {}
                            }
                            div { class: "mode-chips",
                                button {
                                    class: if enabled_modes.contains(&HomeMode::Bus) { "mode-chip selected bus-filter" } else { "mode-chip bus-filter" },
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Bus);
                                    },
                                    span { class: "mode-icon bus-mode", BusIcon {} }
                                    span { "巴士" }
                                }
                                button {
                                    class: if enabled_modes.contains(&HomeMode::Mtr) { "mode-chip selected mtr-filter" } else { "mode-chip mtr-filter" },
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Mtr);
                                    },
                                    span { class: "mode-icon mtr-mode", MtrIcon {} }
                                    span { "地鐵" }
                                }
                                button {
                                    class: if enabled_modes.contains(&HomeMode::Minibus) { "mode-chip selected minibus-filter" } else { "mode-chip minibus-filter" },
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Minibus);
                                    },
                                    span { class: "mode-icon minibus-mode", MinibusIcon {} }
                                    span { "綠van" }
                                }
                                button {
                                    class: if enabled_modes.contains(&HomeMode::Lrt) { "mode-chip selected lrt-filter" } else { "mode-chip lrt-filter" },
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Lrt);
                                    },
                                    span { class: "mode-icon lrt-mode", LrtIcon {} }
                                    span { "輕鐵" }
                                }
                                button {
                                    class: if enabled_modes.contains(&HomeMode::Tram) { "mode-chip selected lrt-filter" } else { "mode-chip lrt-filter" },
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        toggle_home_mode(home_modes, HomeMode::Tram);
                                    },
                                    span { "電車" }
                                }
                            }
                            section {
                                class: if nearby_sheet_expanded() { "nearby-sheet expanded" } else { "nearby-sheet" },
                                div {
                                    class: "nearby-sheet-handle",
                                    span {}
                                }
                                div { class: "nearby-list",
                                    if enabled_modes.contains(&HomeMode::Tram) {
                                        TramStopList {
                                            device_location,
                                            device_location_available,
                                            on_open: move |code| push_navigation(screen, navigation_stack, Screen::TramStop { code }),
                                        }
                                    }
                                    if departures.is_empty() && !enabled_modes.contains(&HomeMode::Tram) {
                                        div { class: "nearby-message",
                                            span { "附近暫時未有班次" }
                                            button {
                                                onclick: move |_| nearby_retry.set(nearby_retry() + 1),
                                                "重試"
                                            }
                                        }
                                    }
                                    for departure in departures {
                                        {
                                            let row_key = format!("{:?}", departure.kind);
                                            let row_for_click = departure.clone();
                                            let bus_routes_for_row = bus_routes_for_nearby.clone();
                                            let row_colour = match &departure.kind {
                                                api::nearby::DepartureKind::Kmb { .. } => "#EF4444",
                                                api::nearby::DepartureKind::Mtr { line_code, .. } => {
                                                    mtr::line_colour(line_code)
                                                }
                                                api::nearby::DepartureKind::Ctb { .. } => "#0053B9",
                                                api::nearby::DepartureKind::Gmb { .. } => "#34C759",
                                                _ => departure.colour.as_str(),
                                            };
                                            rsx! {
                                                button {
                                                    key: "{row_key}",
                                                    class: "nearby-row",
                                                    onclick: move |_| {
                                                        haptic(Haptic::Light);
                                                        match &row_for_click.kind {
                                                        api::nearby::DepartureKind::Kmb {
                                                            stop_id,
                                                            route,
                                                            bound,
                                                            service_type,
                                                        } => {
                                                            let route = bus_routes_for_row.iter()
                                                                .find(|candidate| candidate.company == BusCompany::Kmb
                                                                    && candidate.route == *route
                                                                    && candidate.direction == *bound
                                                                    && candidate.service_type == *service_type)
                                                                .cloned()
                                                                .unwrap_or_else(|| BusRoute {
                                                                    route: route.clone(),
                                                                    company: BusCompany::Kmb,
                                                                    direction: bound.clone(),
                                                                    service_type: service_type.clone(),
                                                                    origin: row_for_click.stop_name.clone(),
                                                                    destination: row_for_click.destination.clone(),
                                                                    origin_en: String::new(),
                                                                    destination_en: String::new(),
                                                                });
                                                            selected_stop.set(None);
                                                            stop_history.set(Vec::new());
                                                            initial_stop.set(
                                                                (!stop_id.is_empty()).then(|| stop_id.clone()),
                                                            );
                                                            push_navigation(
                                                                screen,
                                                                navigation_stack,
                                                                Screen::Route(RouteSelection::Bus(route)),
                                                            );
                                                        }
                                                        api::nearby::DepartureKind::Mtr {
                                                            line_code,
                                                            station_code,
                                                            ..
                                                        } => {
                                                            push_navigation(
                                                                screen,
                                                                navigation_stack,
                                                                Screen::MtrStation {
                                                                    line: line_code.clone(),
                                                                    station: station_code.clone(),
                                                                },
                                                            );
                                                        }
                                                        api::nearby::DepartureKind::Ctb { stop_id, route, direction } => {
                                                            let direction = bus_direction_code(direction);
                                                            let route = bus_routes_for_row.iter()
                                                                .find(|candidate| candidate.company == BusCompany::Ctb
                                                                    && candidate.route == *route
                                                                    && candidate.direction == direction)
                                                                .cloned()
                                                                .unwrap_or_else(|| BusRoute {
                                                                    route: route.clone(),
                                                                    company: BusCompany::Ctb,
                                                                    direction: direction.to_owned(),
                                                                    service_type: String::new(),
                                                                    origin: row_for_click.stop_name.clone(),
                                                                    destination: row_for_click.destination.clone(),
                                                                    origin_en: String::new(),
                                                                    destination_en: String::new(),
                                                                });
                                                            selected_stop.set(None);
                                                            stop_history.set(Vec::new());
                                                            initial_stop.set(Some(stop_id.clone()));
                                                            push_navigation(
                                                                screen,
                                                                navigation_stack,
                                                                Screen::Route(RouteSelection::Bus(route)),
                                                            );
                                                        }
                                                        api::nearby::DepartureKind::Gmb { stop_id, route_id, route_seq, region } => {
                                                            let choice = GmbOption {
                                                                region: region.clone(),
                                                                route_code: row_for_click.route.clone(),
                                                                route_id: route_id.clone(),
                                                                route_seq: route_seq.clone(),
                                                                origin: row_for_click.stop_name.clone(),
                                                                destination: row_for_click.destination.clone(),
                                                                description: String::new(),
                                                                show_variant: false,
                                                            };
                                                            selected_stop.set(None);
                                                            stop_history.set(Vec::new());
                                                            initial_stop.set(Some(stop_id.clone()));
                                                            push_navigation(
                                                                screen,
                                                                navigation_stack,
                                                                Screen::Route(RouteSelection::Gmb {
                                                                    alternatives: vec![choice.clone()],
                                                                    choice,
                                                                }),
                                                            );
                                                        }
                                                        api::nearby::DepartureKind::Lrt { station_id, .. } => {
                                                            push_navigation(
                                                                screen,
                                                                navigation_stack,
                                                                Screen::LrtStation { station: station_id.clone() },
                                                            );
                                                        }
                                                        }
                                                    },
                                                    match &departure.kind {
                                                        api::nearby::DepartureKind::Kmb { .. }
                                                        | api::nearby::DepartureKind::Ctb { .. }
                                                        | api::nearby::DepartureKind::Gmb { .. } => rsx! {
                                                            strong {
                                                                class: "nearby-route-number",
                                                                style: "color: {row_colour};",
                                                                "{departure.route}"
                                                            }
                                                            div { class: "nearby-description",
                                                                span { class: "nearby-destination",
                                                                    ArrivalArrowIcon {}
                                                                    span { class: "nearby-destination-text", "{departure.destination}" }
                                                                }
                                                                strong { "{departure.stop_name}" }
                                                            }
                                                        },
                                                        api::nearby::DepartureKind::Lrt { .. } => rsx! {
                                                            div { class: "nearby-line-info",
                                                                img {
                                                                    class: "nearby-mtr-mark",
                                                                    src: asset!("/assets/logos/mtr.svg"),
                                                                    alt: "MTR"
                                                                }
                                                                span {
                                                                    class: "nearby-line-pill",
                                                                    style: "background-color: {row_colour};",
                                                                    "{departure.route}"
                                                                }
                                                            }
                                                            div { class: "nearby-description",
                                                                span { class: "nearby-destination",
                                                                    ArrivalArrowIcon {}
                                                                    span { class: "nearby-destination-text", "{departure.destination}" }
                                                                }
                                                                strong { "{departure.stop_name}" }
                                                            }
                                                        },
                                                        api::nearby::DepartureKind::Mtr { .. } => rsx! {
                                                            div { class: "nearby-line-info",
                                                                img {
                                                                    class: "nearby-mtr-mark",
                                                                    src: asset!("/assets/logos/mtr.svg"),
                                                                    alt: "MTR"
                                                                }
                                                                span {
                                                                    class: "nearby-line-pill",
                                                                    style: "background-color: {row_colour};",
                                                                    "{mtr::line_name(&departure.route)}"
                                                                }
                                                            }
                                                            div { class: "nearby-description",
                                                                span { class: "nearby-destination",
                                                                    ArrivalArrowIcon {}
                                                                    span { class: "nearby-destination-text", "{departure.destination}" }
                                                                }
                                                                strong { "{departure.stop_name}" }
                                                            }
                                                        },
                                                    }
                                                    div { class: "nearby-eta",
                                                        span {
                                                            class: "nearby-signal",
                                                            style: "color: {row_colour};",
                                                            AssetMaskIcon { src: asset!("/assets/icons/live.svg").to_string() }
                                                        }
                                                        if let Some(minutes) = departure.minutes {
                                                            strong { "{minutes}" }
                                                            span { "分鐘" }
                                                        } else {
                                                            span { class: "nearby-no-eta", "暫無" }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if nearby_sheet_expanded() {
                                    button {
                                        class: "nearby-scroll-top",
                                        aria_label: "返回頂部",
                                        onclick: move |_| {
                                            haptic(Haptic::Medium);
                                            let _ = document::eval("document.querySelector('.nearby-list')?.scrollTo({ top: 0, behavior: 'smooth' })");
                                        },
                                        AssetMaskIcon {
                                            src: asset!("/assets/icons/chevron-up.svg").to_string()
                                        }
                                    }
                                }
                            }
                            div { class: "home-bottom-glass", aria_hidden: "true",
                                div { class: "home-bottom-glass-blur" }
                            }
                            div { class: "home-actions",
                                button {
                                    class: "round-action",
                                    aria_label: "收藏",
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
                                        push_navigation(screen, navigation_stack, Screen::Search(SearchMode::All));
                                    },
                                    SearchIcon {}
                                    span { "想搭咩車?" }
                                }
                                button {
                                    class: "round-action home-add",
                                    aria_label: "設定屋企位置",
                                    onclick: move |_| {
                                        haptic(Haptic::Medium);
                                        let (lat, lon) = device_location();
                                        if device_location_available() {
                                            map::set_user_location(lat, lon, true);
                                        } else {
                                            map::set_fallback_location(lat, lon, true);
                                        }
                                    },
                                    HomeAddIcon {}
                                }
                            }
                        }
                        if favourites_open {
                            FavouritesSheet {
                                favourites,
                                revision: favourite_revision(),
                                on_close: move |_| request_navigation_back(),
                                on_remove: move |item| remove_favourite(favourites, &item),
                            }
                        }
                    }
                },
                Screen::Search(mode) => {
                    let key = match mode {
                        SearchMode::All => "search-all",
                        SearchMode::Bus => "search-bus",
                        SearchMode::Minibus => "search-gmb",
                    };
                    rsx! {
                        SearchScreen {
                            key: "{key}",
                            mode,
                            route_index: search_routes(),
                            gmb_detail_cache,
                            gmb_loading,
                            on_close: move |_| request_navigation_back(),
                            on_open: move |route| {
                                selected_stop.set(None);
                                stop_history.set(Vec::new());
                                initial_stop.set(None);
                                push_navigation(screen, navigation_stack, Screen::Route(route));
                            },
                        }
                    }
                },
                Screen::Route(route) => rsx! {
                    RouteDetail {
                        key: "{route.key()}",
                        route,
                        route_index: search_routes(),
                        bus_routes: bus_routes(),
                        lang: language(),
                        favourites,
                        selected_stop,
                        stop_history,
                        initial_stop: initial_stop(),
                        location: device_location_available().then_some(device_location()),
                        on_close: move |_| {
                            request_navigation_back();
                        },
                        on_swap: move |route| {
                            selected_stop.set(None);
                            stop_history.set(Vec::new());
                            initial_stop.set(None);
                            replace_navigation(screen, navigation_stack, Screen::Route(route));
                        },
                    }
                },
                Screen::MtrStation { line, station } => rsx! {
                    MtrStationSheet {
                        key: "mtr-{line}-{station}",
                        line,
                        station,
                        lines: mtr_lines(),
                        favourites,
                        on_close: move |_| request_navigation_back(),
                    }
                },
                Screen::LrtStation { station } => rsx! {
                    LrtStationSheet {
                        key: "lrt-{station}",
                        station,
                        stations: lrt_stations(),
                        favourites,
                        on_close: move |_| request_navigation_back(),
                    }
                },
                Screen::TramStop { code } => rsx! {
                    TramStopSheet {
                        key: "tram-{code}",
                        code,
                        on_close: move |_| request_navigation_back(),
                    }
                },
            }
            if show_splash() {
                Splash { fading: splash_fading() }
            }
        }
    }
}

fn dismiss_splash(mut show_splash: Signal<bool>, mut splash_fading: Signal<bool>) {
    if !show_splash() || splash_fading() {
        return;
    }
    splash_fading.set(true);
    spawn(async move {
        Delay::new(Duration::from_millis(260)).await;
        show_splash.set(false);
    });
}

fn push_navigation(mut screen: Signal<Screen>, mut stack: Signal<Vec<Screen>>, next: Screen) {
    if stack.peek().last() == Some(&next) {
        return;
    }
    stack.write().push(next.clone());
    screen.set(next);
    push_browser_history();
}

fn replace_navigation(mut screen: Signal<Screen>, mut stack: Signal<Vec<Screen>>, next: Screen) {
    {
        let mut entries = stack.write();
        if let Some(current) = entries.last_mut() {
            *current = next.clone();
        } else {
            entries.push(next.clone());
        }
    }
    screen.set(next);
    document::eval(
        r##"window.history.replaceState({ hkTransit: true }, "", "#hk-" + Date.now());"##,
    );
}

fn push_browser_history() {
    document::eval(r##"window.history.pushState({ hkTransit: true }, "", "#hk-" + Date.now());"##);
}

fn request_navigation_back() {
    document::eval("window.history.back();");
}

fn request_device_location() {
    document::eval("window.__hkRequestLocation?.();");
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
    push_browser_history();
}

fn handle_navigation_back(
    mut screen: Signal<Screen>,
    mut stack: Signal<Vec<Screen>>,
    mut stop_history: Signal<Vec<String>>,
    mut selected_stop: Signal<Option<String>>,
) {
    haptic(Haptic::Soft);
    if matches!(screen(), Screen::Route(_)) {
        if let Some(previous_stop) = stop_history.write().pop() {
            selected_stop.set(Some(previous_stop));
            return;
        }
    }

    let leaving_route = matches!(screen(), Screen::Route(_));
    let next = {
        let mut entries = stack.write();
        if entries.len() > 1 {
            entries.pop();
        }
        entries.last().cloned().unwrap_or(Screen::Home)
    };
    screen.set(next.clone());
    if leaving_route && !matches!(next, Screen::Route(_)) {
        selected_stop.set(None);
        stop_history.set(Vec::new());
        map::clear();
    }
}

fn toggle_home_mode(mut modes: Signal<HashSet<HomeMode>>, mode: HomeMode) {
    let mut enabled = modes.write();
    if !enabled.remove(&mode) {
        enabled.insert(mode);
    }
}

fn nearby_for_modes(
    rows: &[api::nearby::NearbyDeparture],
    modes: &HashSet<HomeMode>,
) -> Vec<api::nearby::NearbyDeparture> {
    rows.iter()
        .filter(|row| match &row.kind {
            api::nearby::DepartureKind::Kmb { .. } | api::nearby::DepartureKind::Ctb { .. } => {
                modes.contains(&HomeMode::Bus)
            }
            api::nearby::DepartureKind::Mtr { .. } => modes.contains(&HomeMode::Mtr),
            api::nearby::DepartureKind::Gmb { .. } => modes.contains(&HomeMode::Minibus),
            api::nearby::DepartureKind::Lrt { .. } => modes.contains(&HomeMode::Lrt),
        })
        .cloned()
        .collect()
}

#[component]
fn SearchScreen(
    mode: SearchMode,
    route_index: Arc<[api::search::SearchRoute]>,
    gmb_detail_cache: Signal<GmbDetailCache>,
    gmb_loading: Signal<HashSet<GmbKey>>,
    on_close: EventHandler<()>,
    on_open: EventHandler<RouteSelection>,
) -> Element {
    let mut query = use_signal(String::new);
    let mut keyboard_enabled = use_signal(|| false);
    let mut backspace_hold = use_signal(|| None::<Task>);
    let mut long_pressed_backspace = use_signal(|| false);
    const PAGE_SIZE: usize = 48;
    let mut shown = use_signal(|| PAGE_SIZE);
    let mut prefix_only = use_signal(|| true);
    let current = query().trim().to_uppercase();
    let index = Arc::clone(&route_index);
    let results = use_memo(move || search_entries(&query.read(), mode, &index, prefix_only()));
    let recent_routes =
        use_resource(|| async { store::STORE.recent_routes().await.unwrap_or_default() });
    let default_index = Arc::clone(&route_index);
    let default_entries = use_memo(move || {
        let recent = recent_routes.read().clone().unwrap_or_default();
        default_search_entries(mode, &default_index, &recent)
    });
    let results = if current.is_empty() {
        default_entries.read()
    } else {
        results.read()
    };
    let entries = results.iter().take(shown());
    let has_more = results.len() > shown();
    let valid_letters = valid_route_letters(&current, mode, &route_index);
    let valid_digits = valid_route_digits(&current, mode, &route_index);
    let digit_class = |digit: char| {
        if current.is_empty() || valid_digits.contains(&digit) {
            ""
        } else {
            "keypad-disabled"
        }
    };

    rsx! {
        section { class: "search-screen",
            header { class: "search-header",
                button {
                    class: "back-button",
                    aria_label: "返回",
                    onclick: move |_| on_close.call(()),
                    BackIcon {}
                }
                div { class: "search-heading",
                    input {
                        id: "hk-route-query",
                        value: "{query}",
                        placeholder: "搵路線或者地方...",
                        readonly: !keyboard_enabled(),
                        onfocus: move |_| keyboard_enabled.set(true),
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
                        onclick: move |_| on_close.call(()),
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
                            strong { "從地圖中選擇目的地" }
                            span { "在地圖上揀選你想去嘅地方" }
                        }
                        ChevronRightIcon {}
                    }
                }
                if !current.is_empty() && results.is_empty() {
                    div { class: "empty-results", "暫時未有符合路線" }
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
                                    let label = match route.company {
                                        BusCompany::Kmb => "九巴",
                                        BusCompany::Ctb => "城巴",
                                    };
                                    let background = match route.company {
                                        BusCompany::Kmb => {
                                            "linear-gradient(180deg, #EF4444, #d93c3c)"
                                        }
                                        BusCompany::Ctb => {
                                            "linear-gradient(180deg, #1E5CA8, #1a529a)"
                                        }
                                    };
                                        rsx! {
                                            button {
                                                key: "{key}",
                                                class: "route-result",
                                                style: "background: {background};",
                                                onclick: move |_| {
                                                    haptic(Haptic::Light);
                                                    record_route_view(viewed.clone());
                                                    on_open.call(selection.clone());
                                                },
                                            span { class: "result-number", "{route.route}" }
                                            span { class: "result-detail",
                                                strong { "{label}" }
                                                span { class: "result-direction",
                                                    "{route.origin} ⇔ {route.destination}"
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
                        class: "gmb-retry",
                        onclick: move |_| shown += PAGE_SIZE,
                        "顯示更多路線"
                    }
                }
            }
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
                        aria_label: "使用鍵盤",
                        onclick: move |_| {
                            keyboard_enabled.set(true);
                            document::eval("document.getElementById('hk-route-query')?.focus();");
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
                        aria_label: "刪除",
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
                "載入失敗・點擊重試".to_owned()
            } else {
                "載入路線…".to_owned()
            }
        },
        |choice| format!("{} ⇔ {}", choice.origin, choice.destination),
    );
    let selection = options.first().cloned();
    let alternatives = options.clone();
    let region_label = region_name(&summary.region);
    let visible_id = format!("gmb-visible-{}|{}", summary.region, summary.route_code);

    rsx! {
        button {
            id: visible_id,
            class: "route-result gmb-route-result",
            "data-gmb-key": "{summary.region}|{summary.route_code}",
            style: "background: linear-gradient(180deg, #34C759, #2ab44c);",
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
                    strong { "綠van" }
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

fn live_tracker_agencies(
    route: &RouteSelection,
    route_index: &[api::search::SearchRoute],
) -> Vec<&'static str> {
    let RouteSelection::Bus(bus) = route else {
        return Vec::new();
    };
    let agency = match bus.company {
        BusCompany::Kmb => "kmb",
        BusCompany::Ctb => "ctb",
    };
    let is_joint_kmb_ctb = route_index.iter().any(|candidate| {
        candidate.route.eq_ignore_ascii_case(&bus.route)
            && (bus.company == BusCompany::Ctb || candidate.service_type == bus.service_type)
            && matches!(
                (candidate.operator, candidate.joint_operator),
                ("KMB" | "LWB", Some("CTB")) | ("CTB", Some("KMB"))
            )
    });
    if is_joint_kmb_ctb {
        vec!["kmb", "ctb"]
    } else {
        vec![agency]
    }
}

fn bus_direction_code(direction: &str) -> &'static str {
    if direction.starts_with('I') || direction.starts_with("inbound") {
        "I"
    } else {
        "O"
    }
}

#[component]
fn RouteDetail(
    route: RouteSelection,
    route_index: Arc<[api::search::SearchRoute]>,
    bus_routes: Arc<[BusRoute]>,
    lang: Lang,
    favourites: Signal<Vec<Favourite>>,
    selected_stop: Signal<Option<String>>,
    stop_history: Signal<Vec<String>>,
    initial_stop: Option<String>,
    location: Option<(f64, f64)>,
    on_close: EventHandler<()>,
    on_swap: EventHandler<RouteSelection>,
) -> Element {
    let mut route_stops = use_signal(|| None::<Result<Vec<RouteStop>, String>>);
    let mut eta_rows = use_signal(|| None::<Result<Vec<EtaDisplay>, ()>>);
    let mut retry_eta = use_signal(|| None::<oneshot::Sender<()>>);
    let mut interchanges = use_signal(Vec::<kmb::InterchangeEta>::new);
    let mut expanded = use_signal(|| false);
    let mut retry_stops = use_signal(|| 0_u32);
    let mut route_load_task = use_signal(|| None::<Task>);
    let mut refresh_task = use_signal(|| None::<Task>);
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
        route_stops.set(None);
        eta_rows.set(None);
        interchanges.set(Vec::new());
        selected_stop.set(None);
        let route = route_for_load.clone();
        let initial_stop = initial_stop_for_load.clone();
        let mut route_stops = route_stops;
        let mut selected_stop = selected_stop;
        let task = spawn(async move {
            let result = match bundled_route_stops(&route) {
                Some(stops) => Ok(stops),
                None => match load_route_stops(&route).await {
                    Ok(stops) if stops.is_empty() => Err("暫時未有路線站點".to_owned()),
                    result => result,
                },
            };
            if let Ok(stops) = &result {
                selected_stop.set(
                    initial_stop
                        .as_deref()
                        .filter(|id| stops.iter().any(|stop| stop.id == *id))
                        .map(str::to_owned)
                        .or_else(|| stops.first().map(|stop| stop.id.clone())),
                );
            }
            route_stops.set(Some(result));
        });
        route_load_task.set(Some(task));
    }));

    let mut map_task = use_signal(|| None::<Task>);
    let initial_location = use_hook(|| location);
    let initial_stop_for_map = initial_stop.clone();
    let mut projected_map_stops = use_signal(Vec::<super::map::MapStop>::new);
    let route_colour = route.colour().to_owned();
    let route_for_map = route.clone();
    use_effect(use_reactive!(|(
        route_for_map,
        route_colour,
        lang,
        initial_stop_for_map,
    )| {
        if let Some(previous) = map_task.write().take() {
            previous.cancel();
        }
        match route_stops() {
            Some(Ok(stops)) => {
                let map_stops = stops
                    .iter()
                    .filter_map(|stop| {
                        Some(super::map::MapStop {
                            id: stop.id.clone(),
                            name: stop.name(lang).to_owned(),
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
                map::set_route(&fallback, &route_colour);
                map::fit_route(&fallback, focus);
                let first_stop = map_stops.first().map(|stop| (stop.lat, stop.lon));
                let route = route_for_map.clone();
                let colour = route_colour.clone();
                let mut projected_map_stops = projected_map_stops;
                let task = spawn(async move {
                    let shape = match &route {
                        RouteSelection::Bus(bus) => {
                            let operator = match bus.company {
                                BusCompany::Kmb => "kmb",
                                BusCompany::Ctb => "ctb",
                            };
                            api::shape::route_shape(
                                operator,
                                &bus.route,
                                bus_direction_code(&bus.direction),
                                first_stop,
                            )
                            .await
                            .ok()
                            .filter(|shape| shape.len() >= 2)
                        }
                        RouteSelection::Gmb { .. } => None,
                    };
                    let Some(shape) = shape else {
                        return;
                    };
                    let coordinates = shape
                        .iter()
                        .map(|(lat, lon)| [*lon, *lat])
                        .collect::<Vec<_>>();
                    let mut map_stops = map_stops;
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
                    map::set_route(&coordinates, &colour);
                    map::set_stops(&map_stops);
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
    let mut gmb_live_task = use_signal(|| None::<Task>);
    use_drop(move || {
        map::set_live_buses("", "", &[], &[]);
    });
    use_effect(use_reactive!(|(route_for_live_buses, route_index)| {
        if let Some(previous) = gmb_live_task.write().take() {
            previous.cancel();
        }
        let stops = projected_map_stops();
        if let RouteSelection::Bus(bus) = &route_for_live_buses {
            let agencies = live_tracker_agencies(&route_for_live_buses, &route_index);
            map::set_live_buses(
                &bus.route,
                bus_direction_code(&bus.direction),
                &agencies,
                &stops,
            );
        } else {
            map::set_live_buses("", "", &[], &stops);
            if let (RouteSelection::Gmb { choice, .. }, Some(Ok(route_stops))) =
                (&route_for_live_buses, route_stops())
            {
                let choice = choice.clone();
                let task = spawn(async move {
                    loop {
                        let arrivals = join_all(route_stops.iter().map(|stop| {
                            let choice = &choice;
                            async move {
                                (
                                    stop.id.clone(),
                                    gmb::eta(&choice.route_id, &choice.route_seq, &stop.sequence)
                                        .await,
                                )
                            }
                        }))
                        .await;
                        let vehicles = arrivals
                            .into_iter()
                            .map(|(id, result)| result.map(|etas| (id, etas)))
                            .collect::<Result<Vec<_>, _>>()
                            .map(|arrivals| {
                                gmb::infer_vehicles(&arrivals, chrono::Utc::now().timestamp())
                            })
                            .unwrap_or_default();
                        map::set_gmb_vehicles(&stops, &vehicles);
                        Delay::new(Duration::from_secs(30)).await;
                    }
                });
                gmb_live_task.set(Some(task));
            }
        }
    }));

    let route_for_refresh = route.clone();
    use_effect(use_reactive!(|(route_for_refresh,)| {
        let loaded_stops = route_stops();
        let selected_id = selected_stop();
        if let Some(previous) = refresh_task.write().take() {
            previous.cancel();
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
                loop {
                    match fetch_route_etas(&route, &stop).await {
                        Ok(rows) => {
                            eta_rows.set(Some(Ok(rows)));
                            Delay::new(interval).await;
                        }
                        Err(_) => {
                            let (retry, requested) = oneshot::channel();
                            retry_eta.set(Some(retry));
                            eta_rows.set(Some(Err(())));
                            let _ = future::select(requested, Delay::new(interval)).await;
                            retry_eta.set(None);
                            eta_rows.set(None);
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
    let opposite = opposite_bus_route(&route, &bus_routes);
    let eta_data = eta_rows();
    let has_eta_rows = eta_data
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|rows| !rows.is_empty());
    let selected_clock = eta_data
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|rows| rows.first())
        .map(|eta| eta.clock.clone())
        .unwrap_or_default();
    let interchange_rows = interchanges();
    let selected_index = selected_id
        .as_deref()
        .and_then(|id| stops.iter().position(|stop| stop.id == id));
    let offsets = selected_index
        .map(|index| stop_offsets(&stops, index))
        .unwrap_or_default();
    let pin_key = active_stop
        .as_ref()
        .map(|stop| format!("{}|{}", route.key(), stop.id));
    let is_pinned = pin_key.is_some() && live_update::PINNED() == pin_key;
    let next_departure = eta_data
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|rows| rows.iter().find_map(|eta| eta.departure_ms));
    let pin_request = pin_key
        .clone()
        .zip(active_stop.as_ref())
        .zip(next_departure)
        .map(|((key, stop), departure)| {
            (
                key,
                route.route().to_owned(),
                route.destination().to_owned(),
                stop.name_tc.clone(),
                departure,
            )
        });

    rsx! {
        div { class: "route-map-tools",
            button {
                class: "map-tool close",
                aria_label: "關閉",
                onclick: move |_| {
                    if let Some(task) = refresh_task.write().take() {
                        task.cancel();
                    }
                    if let Some(task) = route_load_task.write().take() {
                        task.cancel();
                    }
                    map::clear();
                    on_close.call(());
                },
                CloseIcon {}
            }
            button {
                class: if is_favourite { "map-tool saved" } else { "map-tool" },
                aria_label: "收藏此站",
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
                aria_label: "重新定位",
                onclick: move |_| {
                    haptic(Haptic::Medium);
                    request_device_location();
                    map::recenter();
                },
                LocateIcon {}
            }
        }
        section {
            class: "route-detail",
            "data-draggable-sheet": "route",
            div { class: "route-map-label",
                if route.operator() == "KMB" {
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
                        "{route.operator()}"
                    }
                }
                strong {
                    style: "color: {route.colour()};",
                    "{route.route()}"
                }
            }
            div {
                class: if expanded() { "route-sheet timeline-expanded" } else { "route-sheet" },
                style: "--route-color: {route.colour()};",
                div { class: "card-grip", "data-sheet-grip": "", aria_hidden: true }
                div {
                    class: "route-arrival-card",
                    style: "background-color: {route.colour()};",
                    div { class: "route-destination-card",
                        ArrivalArrowIcon {}
                        div {
                            span { class: "route-destination", "{route.destination()}" }
                            span { class: "selected-stop-name",
                                "{active_stop.as_ref().map(|stop| stop.name(lang)).unwrap_or(\"選擇上車站\")}"
                            }
                        }
                    }
                    div {
                        class: if has_eta_rows {
                            "route-eta-row"
                        } else {
                            "route-eta-row eta-empty"
                        },
                        match eta_data {
                            Some(Ok(ref rows)) if !rows.is_empty() => rsx! {
                                for eta in rows {
                                    div { class: "route-eta-card",
                                        strong { "{eta.label}" }
                                        span { "{eta.clock}" }
                                        if !eta.remark.is_empty() {
                                            small { "{eta.remark}" }
                                        }
                                    }
                                }
                            },
                            Some(Err(())) => rsx! {
                                div { class: "eta-message eta-message-with-action",
                                    span { role: "status", {text(lang, Text::LiveArrivalsUnavailable)} }
                                    button {
                                        class: "route-eta-retry",
                                        onclick: move |_| {
                                            if let Some(retry) = retry_eta.write().take() {
                                                let _ = retry.send(());
                                            }
                                        },
                                        {text(lang, Text::Retry)}
                                    }
                                }
                            },
                            None if active_stop.is_some() => rsx! {
                                div { class: "eta-message", role: "status", {text(lang, Text::LoadingArrivals)} }
                            },
                            _ => rsx! {
                                div { class: "eta-message", {text(lang, Text::NoArrivalData)} }
                            },
                        }
                    }
                }
                if let Some(opposite_route) = opposite {
                    button {
                        class: "route-swap",
                        onclick: move |_| {
                            haptic(Haptic::Light);
                            if let Some(task) = refresh_task.write().take() {
                                task.cancel();
                            }
                            on_swap.call(RouteSelection::Bus(opposite_route.clone()));
                        },
                        DirectionSwapIcon {}
                        span { "對頭線" }
                    }
                }
                if let RouteSelection::Gmb { choice, alternatives } = &route {
                    if alternatives.len() > 1 {
                        div { class: "gmb-direction-options",
                            for alternative in alternatives.iter().filter(|item| item != &choice) {
                                {
                                    let selection = RouteSelection::Gmb {
                                        choice: alternative.clone(),
                                        alternatives: alternatives.clone(),
                                    };
                                    rsx! {
                                        button {
                                            key: "{alternative.route_id}-{alternative.route_seq}-{alternative.description}",
                                            onclick: move |_| {
                                                if let Some(task) = refresh_task.write().take() {
                                                    task.cancel();
                                                }
                                                haptic(Haptic::Light);
                                                on_swap.call(selection.clone());
                                            },
                                            "{alternative.description} · 往{alternative.destination}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if live_update::available() && (is_pinned || pin_request.is_some()) {
                    button {
                        class: "route-swap",
                        aria_pressed: is_pinned,
                        onclick: move |_| {
                            haptic(Haptic::Light);
                            if is_pinned {
                                live_update::unpin();
                            } else if let Some((key, route, destination, stop, departure)) =
                                pin_request.clone()
                            {
                                live_update::pin(key, &route, &destination, &stop, departure);
                            }
                        },
                        if is_pinned { "取消釘選" } else { "釘選班次" }
                    }
                }
                button {
                    class: "timeline-toggle",
                    "data-sheet-action": "",
                    aria_expanded: expanded(),
                    onclick: move |_| {
                        if expanded() {
                            haptic(Haptic::Soft);
                        }
                        expanded.toggle();
                    },
                    TimelineIcon { expanded: expanded() }
                    if expanded() { {text(lang, Text::CollapseRoute)} } else { {text(lang, Text::FullRoute)} }
                }
                div { class: if expanded() { "route-timeline expanded" } else { "route-timeline" },
                    match loaded_stops {
                        Some(Ok(ref route_stops)) => rsx! {
                            for (index, stop) in route_stops.iter().enumerate().filter(|(_, stop)| expanded() || selected_id.as_deref() == Some(stop.id.as_str())) {
                                {
                                    let stop_id = stop.id.clone();
                                    let selected = selected_id.as_deref() == Some(stop_id.as_str());
                                    let passed = selected_index.is_some_and(|current| index < current);
                                    let offset = offsets.get(index).copied().flatten();
                                    rsx! {
                                        button {
                                            key: "{stop.sequence}-{stop.id}",
                                            class: if selected { "timeline-stop selected" } else if passed { "timeline-stop passed" } else { "timeline-stop" },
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
                                            } else if let Some(minutes) = offset {
                                                span { class: "timeline-offset", {i18n::stop_offset(lang, minutes)} }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                        Some(Err(ref error)) => rsx! {
                            div { class: "empty-results",
                                "{error}"
                                button { class: "gmb-retry", onclick: move |_| retry_stops += 1, "重試" }
                            }
                        },
                        None => rsx! { div { class: "search-loading", "載入路線…" } },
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

async fn load_route_stops(route: &RouteSelection) -> Result<Vec<RouteStop>, String> {
    match route {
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
    }
}

async fn fetch_route_etas(
    route: &RouteSelection,
    stop: &RouteStop,
) -> Result<Vec<EtaDisplay>, String> {
    match route {
        RouteSelection::Bus(route) if route.company == BusCompany::Kmb => {
            let direction = route.direction.as_str();
            let etas = kmb::stop_eta(&stop.id, &route.route, &route.service_type).await?;
            Ok(
                api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                    .into_iter()
                    .take(3)
                    .map(|eta| eta_display(eta.eta.as_deref(), eta.rmk_tc.as_deref()))
                    .collect(),
            )
        }
        RouteSelection::Bus(route) => {
            let etas = ctb::etas(&stop.id, &route.route).await?;
            let direction = if route.direction == "I" { "I" } else { "O" };
            Ok(
                api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                    .into_iter()
                    .take(3)
                    .map(|eta| eta_display(eta.eta.as_deref(), eta.rmk_tc.as_deref()))
                    .collect(),
            )
        }
        RouteSelection::Gmb { choice, .. } => {
            let etas = gmb::eta(&choice.route_id, &choice.route_seq, &stop.sequence).await?;
            Ok(etas
                .into_iter()
                .take(3)
                .map(|eta| eta_display(eta.eta.as_deref(), eta.remarks_tc.as_deref()))
                .collect())
        }
    }
}

fn eta_display(value: Option<&str>, remark: Option<&str>) -> EtaDisplay {
    let minutes = value.and_then(|value| api::minutes_until(Some(value)));
    let label = minutes
        .map(format_route_minutes)
        .unwrap_or_else(|| "暫時未有資料".to_owned());
    EtaDisplay {
        label,
        clock: clock_time(value),
        remark: remark.unwrap_or_default().to_owned(),
        departure_ms: live_update::departure_epoch_ms(value),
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

fn route_favourite(route: &RouteSelection, stop: &RouteStop) -> Option<Favourite> {
    match route {
        RouteSelection::Bus(route) => Some(Favourite::Bus {
            route: route.route.clone(),
            company: route.company.tag().to_owned(),
            direction: route.direction.clone(),
            service_type: route.service_type.clone(),
            stop_id: stop.id.clone(),
            stop_name: stop.name_tc.clone(),
        }),
        RouteSelection::Gmb { choice, .. } => Some(Favourite::Minibus {
            route_id: choice.route_id.clone(),
            route_code: choice.route_code.clone(),
            route_seq: choice.route_seq.clone(),
            stop_seq: stop.sequence.clone(),
            stop_id: stop.id.clone(),
            stop_name: stop.name_tc.clone(),
        }),
    }
}

fn toggle_favourite(mut favourites: Signal<Vec<Favourite>>, candidate: Favourite) {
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

pub fn format_route_minutes(minutes: i64) -> String {
    if minutes <= 0 {
        "Now".to_owned()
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

fn region_name(region: &str) -> &'static str {
    match region {
        "HKI" => "港島",
        "KLN" => "九龍",
        "NT" => "新界",
        _ => "香港",
    }
}

#[component]
fn MtrStationSheet(
    line: String,
    station: String,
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
    let station_name = station_data
        .map(|station_data| station_data.chinese.clone())
        .unwrap_or_else(|| station.clone());
    let favourite = Favourite::Mtr {
        line: line.clone(),
        station: station.clone(),
        station_name: station_name.clone(),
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
                                    style: "background-color: {station_line.colour};",
                                    "{station_line.name}"
                                }
                            }
                        }
                        h2 { "{station_name}" }
                        if let Some(data) = station_data {
                            p { "{data.english}" }
                        }
                    }
                    div { class: "station-sheet-actions",
                        button {
                            class: if is_favourite { "sheet-icon saved" } else { "sheet-icon" },
                            aria_label: "收藏車站",
                            onclick: move |_| toggle_favourite(favourites, favourite.clone()),
                            BookmarkIcon {}
                        }
                        button {
                            class: "sheet-icon close",
                            aria_label: "關閉",
                            onclick: move |_| on_close.call(()),
                            CloseIcon {}
                        }
                    }
                }
                div { class: "mtr-directions",
                    match schedule_data {
                        Some(Ok(ref current)) => rsx! {
                            for (direction, trains) in [("上行", &current.up), ("下行", &current.down)] {
                                if !trains.is_empty() {
                                    section { class: "mtr-direction",
                                        h3 { "{direction}" }
                                        for train in trains.iter().take(2) {
                                            {
                                                let eta_label = train
                                                    .minutes()
                                                    .map(format_route_minutes)
                                                    .unwrap_or_else(|| "暫時未有資料".to_owned());
                                                rsx! {
                                                    div {
                                                        class: "train-card",
                                                        style: "--line-color: {station_line_colour};",
                                                        div { class: "train-destination",
                                                            DirectionArrowIcon { up: direction == "上行" }
                                                            div {
                                                                strong { "{mtr_station_name(&lines, &train.dest)}" }
                                                                small { "月台 {train.plat} · 往 {train.dest}" }
                                                            }
                                                        }
                                                        div {
                                                            class: "train-time",
                                                            strong { "{eta_label}" }
                                                            span { "{clock_time(Some(&train.time))}" }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                        Some(Err(ref error)) => rsx! { div { class: "sheet-message", "{error}" } },
                        None => rsx! { div { class: "sheet-message", "載入班次…" } },
                    }
                }
            }
        }
    }
}

fn mtr_station_name(lines: &[mtr::Line], code: &str) -> String {
    lines
        .iter()
        .flat_map(|line| &line.stations)
        .find(|station| station.code == code)
        .map(|station| station.chinese.clone())
        .unwrap_or_else(|| code.to_owned())
}

#[component]
fn LrtStationSheet(
    station: String,
    stations: Vec<lrt::Station>,
    favourites: Signal<Vec<Favourite>>,
    on_close: EventHandler<()>,
) -> Element {
    let schedule = use_signal(|| None::<Result<lrt::Schedule, String>>);
    let request_station = station.clone();
    use_future(move || {
        let request_station = request_station.clone();
        let mut schedule = schedule;
        async move {
            loop {
                schedule.set(Some(
                    lrt::schedule(&request_station)
                        .await
                        .map_err(|error| error.to_string()),
                ));
                Delay::new(Duration::from_secs(30)).await;
            }
        }
    });

    let station_data = stations.iter().find(|item| item.id == station);
    let station_name = station_data
        .map(|item| item.chinese.clone())
        .unwrap_or_else(|| station.clone());
    let favourite = Favourite::Lrt {
        station_id: station.clone(),
        station_name: station_name.clone(),
    };
    let is_favourite = store::contains(&favourites(), &favourite);
    let schedule_data = schedule();

    rsx! {
        div { class: "sheet-backdrop", onclick: move |_| on_close.call(()),
            section {
                class: "station-sheet lrt-sheet",
                onclick: move |event| event.stop_propagation(),
                div { class: "sheet-handle" }
                header { class: "station-sheet-header",
                    div {
                        span { class: "lrt-line-badge", "輕鐵" }
                        h2 { "{station_name}" }
                        if let Some(data) = station_data {
                            p { "{data.english}" }
                        }
                    }
                    div { class: "station-sheet-actions",
                        button {
                            class: if is_favourite { "sheet-icon saved" } else { "sheet-icon" },
                            aria_label: "收藏車站",
                            onclick: move |_| toggle_favourite(favourites, favourite.clone()),
                            BookmarkIcon {}
                        }
                        button {
                            class: "sheet-icon close",
                            aria_label: "關閉",
                            onclick: move |_| on_close.call(()),
                            CloseIcon {}
                        }
                    }
                }
                div { class: "lrt-platform-list",
                    match schedule_data {
                        Some(Ok(ref current)) => rsx! {
                            if current.platform_list.iter().all(|platform| platform.route_list.is_empty()) {
                                div { class: "sheet-message", "暫時未有班次" }
                            }
                            for platform in current.platform_list.iter().filter(|platform| !platform.route_list.is_empty()) {
                                section { class: "lrt-platform",
                                    h3 { "月台 {platform.platform_id}" }
                                    for route in &platform.route_list {
                                        div { class: "lrt-train-row",
                                            span { class: "lrt-route-number", "{route.route_no}" }
                                            span { class: "lrt-route-destination", "往 {route.dest_ch}" }
                                            strong { "{route.time_ch}" }
                                        }
                                    }
                                }
                            }
                        },
                        Some(Err(ref error)) => rsx! { div { class: "sheet-message", "{error}" } },
                        None => rsx! { div { class: "sheet-message", "載入班次…" } },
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
    on_close: EventHandler<()>,
    on_remove: EventHandler<Favourite>,
) -> Element {
    let items = favourites();
    rsx! {
        div { class: "sheet-backdrop favourites-backdrop",
            section {
                class: "favourites-sheet",
                role: "dialog",
                aria_modal: true,
                aria_label: "收藏",
                "data-draggable-sheet": "favourites",
                div { class: "card-grip", "data-sheet-grip": "", aria_hidden: true }
                header { class: "favourites-header", "data-sheet-grip": "",
                    button {
                        class: "favourites-done",
                        "data-sheet-action": "",
                        aria_label: "完成",
                        onclick: move |_| on_close.call(()),
                        "完成"
                    }
                }
                if items.is_empty() {
                    div { class: "favourites-empty", "data-sheet-grip": "",
                        BookmarkIcon {}
                        strong { "未有收藏" }
                        p { "收藏常用車站，方便快速查看" }
                    }
                } else {
                    div { class: "favourites-list",
                        for item in items {
                            {
                                let key = serde_json::to_string(&item).unwrap_or_else(|_| item.title());
                                rsx! {
                                    FavouriteCard {
                                        key: "{key}",
                                        item: item.clone(),
                                        revision,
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
fn FavouriteCard(item: Favourite, revision: u64, on_remove: EventHandler<Favourite>) -> Element {
    let eta = use_signal(|| "載入中".to_owned());
    let mut refresh_task = use_signal(|| None::<Task>);
    let item_for_refresh = item.clone();
    use_effect(use_reactive!(|(item_for_refresh, revision)| {
        let _ = revision;
        if let Some(previous) = refresh_task.write().take() {
            previous.cancel();
        }
        let item = item_for_refresh.clone();
        let mut eta = eta;
        refresh_task.set(Some(spawn(async move {
            eta.set(favourite_eta_label(&item).await);
        })));
    }));
    rsx! {
        article { class: "favourite-card",
            div { class: "favourite-card-copy",
                span { class: "favourite-mode", "{favourite_mode_label(&item)}" }
                strong { "{item.title()}" }
                span { class: "favourite-eta", "{eta}" }
            }
            button {
                class: "remove-favourite",
                aria_label: "移除收藏",
                onclick: move |_| on_remove.call(item.clone()),
                CloseIcon {}
            }
        }
    }
}

fn favourite_mode_label(item: &Favourite) -> &'static str {
    match item {
        Favourite::Bus { company, .. } if company == "KMB" => "九巴",
        Favourite::Bus { .. } => "城巴",
        Favourite::Minibus { .. } => "綠van",
        Favourite::Mtr { .. } => "港鐵",
        Favourite::Lrt { .. } => "輕鐵",
    }
}

async fn favourite_eta_label(item: &Favourite) -> String {
    match item {
        Favourite::Bus {
            route,
            company,
            direction,
            service_type,
            stop_id,
            ..
        } if company == "KMB" => kmb::stop_eta(stop_id, route, service_type)
            .await
            .ok()
            .map(|etas| {
                api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                    .into_iter()
                    .next()
                    .and_then(|eta| eta.eta.as_deref().map(|value| api::eta_label(Some(value))))
                    .unwrap_or_else(|| api::eta_label(None))
            })
            .unwrap_or_else(|| api::eta_label(None)),
        Favourite::Bus {
            route,
            direction,
            stop_id,
            ..
        } => ctb::etas(stop_id, route)
            .await
            .ok()
            .map(|etas| {
                api::filter_direction(etas, direction, |eta| eta.dir.as_deref())
                    .into_iter()
                    .next()
                    .and_then(|eta| eta.eta.as_deref().map(|value| api::eta_label(Some(value))))
                    .unwrap_or_else(|| api::eta_label(None))
            })
            .unwrap_or_else(|| api::eta_label(None)),
        Favourite::Minibus {
            route_id,
            route_seq,
            stop_seq,
            ..
        } => gmb::eta(route_id, route_seq, stop_seq)
            .await
            .ok()
            .and_then(|etas| etas.into_iter().next())
            .and_then(|eta| eta.eta)
            .map(|eta| api::eta_label(Some(&eta)))
            .unwrap_or_else(|| api::eta_label(None)),
        Favourite::Mtr { line, station, .. } => mtr::schedule(line, station)
            .await
            .ok()
            .and_then(|schedule| schedule.up.first().or(schedule.down.first()).cloned())
            .map(|train| api::minutes_label(train.minutes()))
            .unwrap_or_else(|| api::minutes_label(None)),
        Favourite::Lrt { station_id, .. } => lrt::schedule(station_id)
            .await
            .ok()
            .and_then(|schedule| {
                schedule
                    .platform_list
                    .into_iter()
                    .find_map(|platform| platform.route_list.into_iter().next())
            })
            .map(|route| route.time_ch)
            .filter(|time| !time.is_empty())
            .unwrap_or_else(|| "暫時未有資料".to_owned()),
    }
}

#[component]
fn Splash(fading: bool) -> Element {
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
            strong { style: "font-size: 30px; font-weight: 700; letter-spacing: 0.04em;", "港行" }
            span { style: "margin-top: 7px; font-size: 10px; font-weight: 600; letter-spacing: 0.22em;", "HK TRANSIT" }
        }
    }
}

#[component]
fn BookmarkIcon() -> Element {
    let src = asset!("/assets/icons/bookmark.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn SearchIcon() -> Element {
    let src = asset!("/assets/icons/search.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn BackIcon() -> Element {
    let src = asset!("/assets/icons/back.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn CloseIcon() -> Element {
    let src = asset!("/assets/icons/close.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

#[component]
fn AssetMaskIcon(src: String) -> Element {
    let style = format!("--icon-mask: url(\"{src}\")");
    rsx! {
        span { class: "asset-mask-icon", style, aria_hidden: "true" }
    }
}

#[component]
fn BusIcon() -> Element {
    let src = asset!("/assets/icons/chip-bus.svg");
    rsx! {
        img { class: "asset-image", src, alt: "" }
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
    let src = asset!("/assets/icons/chip-minibus.svg");
    rsx! {
        img { class: "asset-image", src, alt: "" }
    }
}

#[component]
fn LrtIcon() -> Element {
    let src = asset!("/assets/logos/mtr.svg");
    rsx! {
        img { class: "asset-image", src, alt: "", width: "23", height: "23" }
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
fn ChevronRightIcon() -> Element {
    let src = asset!("/assets/icons/chevron-right.svg").to_string();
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
fn TimelineIcon(expanded: bool) -> Element {
    let path = if expanded {
        "m6 15 6-6 6 6"
    } else {
        "m6 9 6 6 6-6"
    };
    rsx! {
        svg {
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.8",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            path { d: "{path}" }
        }
    }
}

#[component]
fn DirectionArrowIcon(up: bool) -> Element {
    let path = if up {
        "M12 20V4m0 0-6 6m6-6 6 6"
    } else {
        "M12 4v16m0 0 6-6m-6 6-6-6"
    };
    rsx! {
        svg {
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.8",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            path { d: "{path}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        default_search_entries, format_route_minutes, search_entries, valid_route_digits,
        valid_route_letters, viewed_route, BusCompany, SearchEntry, SearchMode,
    };
    use crate::api::gmb::RouteSummary;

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
        assert_eq!(format_route_minutes(0), "Now");
        assert_eq!(format_route_minutes(7), "7m");
        assert_eq!(format_route_minutes(60), "1h00m");
        assert_eq!(format_route_minutes(70), "1h10m");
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
        assert_eq!(stops[0].name(Lang::En), "CHUK YUEN ESTATE BUS TERMINUS");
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
                    },
                    Direction {
                        route_seq: "2".to_owned(),
                        orig_tc: "乙".to_owned(),
                        dest_tc: "甲".to_owned(),
                        orig_en: String::new(),
                        dest_en: String::new(),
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
                }],
            },
        ];

        let groups = super::gmb_variant_options(&summary, &variants);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].len(), 2);
        assert!(groups.iter().all(|group| group[0].show_variant));
    }
}
