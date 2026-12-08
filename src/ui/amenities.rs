//! Amenity finder screens — public toilets (ToiletBuddy data) and water
//! dispensers (Water for Free data). One screen component renders both;
//! `AmenityKind` selects the dataset and labels.

use std::collections::HashSet;
use std::time::Duration;

use dioxus::core::Task;
use dioxus::prelude::*;
use futures_timer::Delay;

use crate::api::amenities::{self, Fountain, Toilet, ToiletGroup};
use crate::api::shape::haversine_m;
use crate::haptics::{haptic, Haptic};
use crate::i18n::{self, text, Lang, Text};

use super::app::{AssetMaskIcon, BackIcon, CloseIcon};
use super::map::{self, MapPin};

const PAGE_SIZE: usize = 60;

/// Pin dropped on the home map by "喺地圖顯示". The home pins effect appends
/// it so it survives the screen transition back to Home.
static AMENITY_MAP_PIN: GlobalSignal<Option<MapPin>> = Signal::global(|| None);

pub(crate) fn amenity_map_pin() -> Option<MapPin> {
    AMENITY_MAP_PIN.read().clone()
}

pub(crate) fn clear_amenity_map_pin() {
    if AMENITY_MAP_PIN.read().is_some() {
        *AMENITY_MAP_PIN.write() = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmenityKind {
    Toilet,
    Water,
}

impl AmenityKind {
    fn placeholder(self, lang: Lang) -> &'static str {
        match self {
            Self::Toilet => text(lang, Text::ToiletSearchPlaceholder),
            Self::Water => text(lang, Text::WaterSearchPlaceholder),
        }
    }

    fn source_label(self, lang: Lang) -> String {
        match self {
            Self::Toilet => i18n::toilet_buddy_credit(lang),
            Self::Water => i18n::water_for_free_credit(lang),
        }
    }
}

#[derive(Clone)]
enum AmenityData {
    Toilets(Vec<ToiletGroup>),
    Water(Vec<Fountain>),
}

/// The spot pushed onto the navigation stack when a row is tapped — the
/// detail page renders it like a route detail instead of expanding inline.
#[derive(Debug, Clone, PartialEq)]
pub enum AmenitySpot {
    Toilet(ToiletGroup),
    Water(Fountain),
}

fn dist_label(lang: Lang, user: Option<(f64, f64)>, lat: f64, lon: f64) -> Option<String> {
    let here = user?;
    if lat == 0.0 && lon == 0.0 {
        return None;
    }
    let metres = haversine_m(here, (lat, lon)).round() as u32;
    Some(i18n::format_distance(lang, metres))
}

fn dist_m(user: Option<(f64, f64)>, lat: f64, lon: f64) -> f64 {
    match user {
        Some(here) if !(lat == 0.0 && lon == 0.0) => haversine_m(here, (lat, lon)),
        _ => f64::MAX,
    }
}

fn star(score: f64) -> String {
    if score <= 0.0 {
        "—".to_owned()
    } else {
        // Five real stars: only fill a star for each full point so 4.5 does
        // not falsely display five full stars alongside the numeric score.
        let filled = score.floor().clamp(0.0, 5.0) as usize;
        let stars = "★".repeat(filled) + &"☆".repeat(5 - filled);
        format!("{score:.1} {stars}")
    }
}

fn format_updated_at(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        let hkt = chrono::FixedOffset::east_opt(8 * 3600).expect("valid HKT offset");
        return dt.with_timezone(&hkt).format("%Y-%m-%d %H:%M").to_string();
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        return dt.format("%Y-%m-%d %H:%M").to_string();
    }
    trimmed.to_owned()
}

/// Toilet type code → icon asset for the Types chips and toilet cards.
fn toilet_kind_icon(kind: &str) -> String {
    match kind {
        "men" => asset!("/assets/icons/toilet-men.svg"),
        "women" => asset!("/assets/icons/toilet-women.svg"),
        "disabled" => asset!("/assets/icons/toilet-accessible.svg"),
        "nursery" => asset!("/assets/icons/toilet-nursery.svg"),
        _ => asset!("/assets/icons/toilet.svg"),
    }
    .to_string()
}

fn both(lang: Lang, zh: &str, en: &str) -> (String, String) {
    let primary = i18n::name(lang, zh, en).to_owned();
    let alt = match lang {
        Lang::ZhHk => en,
        Lang::En => zh,
    };
    let alt = if alt.trim().is_empty() || alt == primary {
        ""
    } else {
        alt
    };
    (primary, alt.to_owned())
}

fn toilet_glyph() -> Element {
    let src = asset!("/assets/icons/toilet.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

fn water_glyph() -> Element {
    let src = asset!("/assets/icons/droplet.svg").to_string();
    rsx! {
        AssetMaskIcon { src }
    }
}

fn kind_glyph(kind: AmenityKind) -> Element {
    match kind {
        AmenityKind::Toilet => toilet_glyph(),
        AmenityKind::Water => water_glyph(),
    }
}

fn focus_spot(lat: f64, lon: f64) {
    if lat == 0.0 && lon == 0.0 {
        return;
    }
    // A tight bounds fit keeps the device location intact (unlike
    // set_fallback_location) and routeBottomPadding lifts the marker
    // above the results sheet.
    let e = 0.001;
    map::fit_route(&[[lon - e, lat - e], [lon + e, lat + e]], None);
}

fn fly_to(lat: f64, lon: f64, label: &str, colour: &str) {
    if lat == 0.0 && lon == 0.0 {
        return;
    }
    haptic(Haptic::Medium);
    *AMENITY_MAP_PIN.write() = Some(MapPin {
        id: "amenity".to_owned(),
        kind: "pin".to_owned(),
        colour: colour.to_owned(),
        label: label.to_owned(),
        lat,
        lon,
        lines: Vec::new(),
    });
    focus_spot(lat, lon);
}

/// Hand the spot to Google Maps. geo:/intent: URLs clicked inside the WebView
/// never leave the page, so the Android native bridge fires the Intent; on
/// desktop (or if the bridge is missing) open the web URL in a new tab.
fn open_in_google_maps(lat: f64, lon: f64, label: &str) {
    if lat == 0.0 && lon == 0.0 {
        return;
    }
    let label_json = serde_json::to_string(label).unwrap_or_else(|_| "\"\"".to_owned());
    dioxus::document::eval(&format!(
        r#"if (typeof window.HkAndroid?.openMap === "function") {{
    window.HkAndroid.openMap({lat}, {lon}, {label_json});
}} else if (/iPhone|iPad|iPod/.test(navigator.userAgent)) {{
    // wry iOS hands non-http(s) navigations to UIApplication.open, which
    // launches Google Maps; window.open would silently do nothing there.
    // If Google Maps isn't installed fall back to Apple Maps, unless the
    // app already left the foreground (i.e. Google Maps did open).
    const t = setTimeout(() => {{
        window.removeEventListener("visibilitychange", c);
        if (!document.hidden) window.location.href = "maps://?q={lat},{lon}";
    }}, 800);
    const c = () => {{ clearTimeout(t); window.removeEventListener("visibilitychange", c); }};
    window.addEventListener("visibilitychange", c);
    window.location.href = "comgooglemaps://?q={lat},{lon}&center={lat},{lon}";
}} else {{
    window.open("https://www.google.com/maps/search/?api=1&query={lat}%2C{lon}", "_blank");
}}"#
    ));
}

fn toilet_match(group: &ToiletGroup, needle: &str) -> bool {
    needle.is_empty()
        || [
            &group.name.zh,
            &group.name.en,
            &group.address.zh,
            &group.address.en,
            &group.district,
            &group.description.zh,
            &group.description.en,
        ]
        .iter()
        .any(|s| s.to_lowercase().contains(needle))
        || group.toilets.iter().any(|t| {
            [&t.name.zh, &t.name.en, &t.description.zh, &t.description.en]
                .iter()
                .any(|s| s.to_lowercase().contains(needle))
        })
}

fn fountain_match(fountain: &Fountain, needle: &str) -> bool {
    needle.is_empty()
        || [
            &fountain.name_hk,
            &fountain.name_en,
            &fountain.address_hk,
            &fountain.address_en,
            &fountain.exact_location_hk,
            &fountain.exact_location_en,
            &fountain.management_hk,
            &fountain.management_en,
        ]
        .iter()
        .any(|s| s.to_lowercase().contains(needle))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AmenityFilter {
    All,
    ToiletAccessible,
    ToiletNursery,
    WaterCold,
    WaterHot,
    Water24h,
}

impl AmenityFilter {
    fn choices(kind: AmenityKind) -> &'static [Self] {
        match kind {
            AmenityKind::Toilet => &[Self::All, Self::ToiletAccessible, Self::ToiletNursery],
            AmenityKind::Water => &[Self::All, Self::WaterCold, Self::WaterHot, Self::Water24h],
        }
    }

    fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::All => i18n::name(lang, "全部", "All"),
            Self::ToiletAccessible => i18n::name(lang, "暢通易達", "Accessible"),
            Self::ToiletNursery => i18n::name(lang, "育嬰室", "Nursery"),
            Self::WaterCold => i18n::name(lang, "冷水", "Cold"),
            Self::WaterHot => i18n::name(lang, "熱水", "Hot"),
            Self::Water24h => i18n::name(lang, "24 小時", "24h"),
        }
    }

    fn matches_toilet(self, group: &ToiletGroup) -> bool {
        match self {
            Self::All => true,
            Self::ToiletAccessible => group.toilets.iter().any(|t| t.kind == "disabled"),
            Self::ToiletNursery => group.toilets.iter().any(|t| t.kind == "nursery"),
            _ => true,
        }
    }

    fn matches_water(self, fountain: &Fountain) -> bool {
        match self {
            Self::All => true,
            Self::WaterCold => fountain.temperature.iter().any(|c| c == "2"),
            Self::WaterHot => fountain.temperature.iter().any(|c| c == "1"),
            Self::Water24h => {
                let hours = fountain.opening_hours();
                hours.len() == 7
                    && hours.iter().all(|(_, start, end)| {
                        matches!(start.trim(), "0:00" | "00:00")
                            && matches!(end.trim(), "23:59" | "24:00")
                    })
            }
            _ => true,
        }
    }
}

fn walk_eta_label(lang: Lang, location: Option<(f64, f64)>, lat: f64, lon: f64) -> Option<String> {
    let dist = dist_label(lang, location, lat, lon)?;
    let metres = dist_m(location, lat, lon);
    if !metres.is_finite() {
        return Some(dist);
    }
    let mins = (metres / 75.0).round().max(1.0) as u64;
    let walk = match lang {
        Lang::ZhHk => format!("步行約 {mins} 分鐘"),
        Lang::En => format!("~{mins} min walk"),
    };
    Some(format!("{dist} · {walk}"))
}

/// Filtered rows as (index, distance) pairs, sorted nearest-first. When the
/// toilet dataset came from the API's keyword search (`server_filtered`),
/// the server already matched the query — re-filtering client-side could
/// drop groups whose match lives in fields we don't inspect.
fn filtered_rows(
    data: &AmenityData,
    needle: &str,
    location: Option<(f64, f64)>,
    server_filtered: bool,
    filter: AmenityFilter,
) -> Vec<usize> {
    match data {
        AmenityData::Toilets(groups) => {
            let mut idx: Vec<usize> = groups
                .iter()
                .enumerate()
                .filter(|(_, g)| {
                    (server_filtered || toilet_match(g, needle)) && filter.matches_toilet(g)
                })
                .map(|(i, _)| i)
                .collect();
            idx.sort_by_key(|&i| {
                dist_m(location, groups[i].location.lat(), groups[i].location.lon()) as i64
            });
            idx
        }
        AmenityData::Water(fountains) => {
            let mut idx: Vec<usize> = fountains
                .iter()
                .enumerate()
                .filter(|(_, f)| fountain_match(f, needle) && filter.matches_water(f))
                .map(|(i, _)| i)
                .collect();
            idx.sort_by_key(|&i| dist_m(location, fountains[i].lat(), fountains[i].lon()) as i64);
            idx
        }
    }
}

const MAX_PINS: usize = 150;

#[component]
pub fn AmenityScreen(
    kind: AmenityKind,
    lang: Lang,
    location: Option<(f64, f64)>,
    on_close: EventHandler<()>,
    /// Tapping a row pushes the spot onto the navigation stack like a
    /// route detail instead of expanding the row in place.
    on_open: EventHandler<AmenitySpot>,
    /// Rendered underneath a spot detail page: kept mounted (hidden) so
    /// the query, results and scroll survive the trip back.
    under: bool,
) -> Element {
    let mut query = use_signal(String::new);
    let mut filter = use_signal(|| AmenityFilter::All);
    let mut data = use_signal(|| None::<Result<AmenityData, String>>);
    let mut retry_tick = use_signal(|| 0_u32);
    let mut shown = use_signal(|| PAGE_SIZE);
    // Bumped once per completed fetch so the camera refits when a refetch
    // (retry or a late GPS fix) replaces the pins.
    let mut fetch_gen = use_signal(|| 0_u32);

    // use_reactive re-runs when `location` changes — e.g. the first GPS fix
    // landing after the screen opens — so the fetch uses real coordinates.
    // retry_tick is read inside so bumps re-run it too (a use_reactive dep
    // would compare the signal handle, which never changes). A non-empty
    // query switches toilets to the API's server-side keyword search (the
    // official app's approach) since nearby results only cover ~1.5 km.
    let needle = query().trim().to_lowercase();
    let needle_dep = if kind == AmenityKind::Toilet {
        needle.clone()
    } else {
        String::new()
    };
    let searching = kind == AmenityKind::Toilet && !needle.is_empty();
    let mut fetch_task = use_signal(|| None::<Task>);
    use_effect(use_reactive!(|(location, needle_dep)| {
        let _ = retry_tick();
        if let Some(previous) = fetch_task.write().take() {
            previous.cancel();
        }
        fetch_task.set(Some(spawn(async move {
            let fetched = match kind {
                AmenityKind::Toilet if needle_dep.is_empty() => amenities::toilet_groups(location)
                    .await
                    .map(AmenityData::Toilets),
                AmenityKind::Toilet => {
                    Delay::new(Duration::from_millis(350)).await;
                    match amenities::search_toilet_groups(&needle_dep).await {
                        Err(e) => Err(e),
                        Ok(server) => {
                            let mut merged = server;
                            let mut have: HashSet<String> =
                                merged.iter().map(|g| g.id.clone()).collect();
                            // The keyword index skips district codes, so a
                            // 3-letter query ("tst") must also hit the
                            // official `districts=` filter.
                            if needle_dep.len() == 3
                                && needle_dep.chars().all(|c| c.is_ascii_alphabetic())
                            {
                                if let Ok(district) =
                                    amenities::toilet_groups_in_district(&needle_dep.to_uppercase())
                                        .await
                                {
                                    for g in district {
                                        if have.insert(g.id.clone()) {
                                            merged.push(g);
                                        }
                                    }
                                }
                            }
                            // And the nearby list: the API caps searches at
                            // 100 rows (offset is ignored) and skips
                            // descriptions, so client-side matches fill the
                            // gaps.
                            if let Ok(nearby) = amenities::toilet_groups(location).await {
                                for g in nearby {
                                    if toilet_match(&g, &needle_dep) && have.insert(g.id.clone()) {
                                        merged.push(g);
                                    }
                                }
                            }
                            Ok(AmenityData::Toilets(merged))
                        }
                    }
                }
                AmenityKind::Water => {
                    // Paint the synced snapshot first so reopening the
                    // screen (and cold starts) isn't a multi-second wait;
                    // the network fetch then replaces it below.
                    if data.peek().is_none() {
                        if let Some(cached) = amenities::fountains_cached().await {
                            data.set(Some(Ok(AmenityData::Water(cached))));
                            fetch_gen += 1;
                        }
                    }
                    match amenities::fountains().await {
                        Ok(fresh) => Ok(AmenityData::Water(fresh)),
                        // Offline after a successful sync: keep the
                        // painted snapshot instead of replacing it
                        // with the refresh error.
                        Err(_) if data.peek().is_some() => return,
                        Err(e) => Err(e),
                    }
                }
            };
            data.set(Some(fetched));
            fetch_gen += 1;
        })));
    }));

    // Mirror the filtered list onto the shared map — the screen sits over the
    // home map, so the nearest matching amenities show up as pins. On first
    // load fit the camera to the nearest cluster so the strip above the sheet
    // stays at a readable neighborhood zoom instead of spanning all of HK.
    use_drop(|| {
        map::set_pins(&[]);
        map::recenter();
    });
    let mut fitted_gen = use_signal(|| 0_u32);
    // use_reactive so `under` is a tracked dep — the effect must re-run
    // when Back reveals the finder (a plain prop read never resubscribes).
    use_effect(use_reactive!(|(under,)| {
        // Hidden under a spot page: leave the map alone so only the
        // opened spot's pin (and the user location) shows.
        if under {
            return;
        }
        let fetched = (*data.read()).clone();
        let needle = query().trim().to_lowercase();
        let active_filter = filter();
        let Some(Ok(fetched)) = fetched.as_ref() else {
            map::set_pins(&[]);
            return;
        };
        let pins = match fetched {
            AmenityData::Toilets(groups) => {
                filtered_rows(fetched, &needle, location, searching, active_filter)
                    .into_iter()
                    .filter(|i| {
                        groups[*i].location.lat() != 0.0 || groups[*i].location.lon() != 0.0
                    })
                    .take(MAX_PINS)
                    .map(|i| MapPin {
                        id: format!("tb|{}", groups[i].id),
                        kind: "toilet".to_owned(),
                        colour: "#0f9d58".to_owned(),
                        label: groups[i].name.pick(lang).to_owned(),
                        lat: groups[i].location.lat(),
                        lon: groups[i].location.lon(),
                        lines: Vec::new(),
                    })
                    .collect::<Vec<_>>()
            }
            AmenityData::Water(fountains) => {
                filtered_rows(fetched, &needle, location, false, active_filter)
                    .into_iter()
                    // Blank/unparseable lat_lng parses to 0,0 — never pin Null Island.
                    .filter(|i| fountains[*i].lat() != 0.0 || fountains[*i].lon() != 0.0)
                    .take(MAX_PINS)
                    .map(|i| MapPin {
                        id: format!("wff|{}", fountains[i].id),
                        kind: "water".to_owned(),
                        colour: "#4285f4".to_owned(),
                        label: fountains[i].name(lang).to_owned(),
                        lat: fountains[i].lat(),
                        lon: fountains[i].lon(),
                        lines: Vec::new(),
                    })
                    .collect()
            }
        };
        map::set_pins(&pins);
        if *fitted_gen.peek() != fetch_gen() && !pins.is_empty() {
            fitted_gen.set(fetch_gen());
            let mut coords: Vec<[f64; 2]> = Vec::new();
            if let Some(l) = location {
                coords.push([l.1, l.0]);
            }
            coords.extend(
                pins.iter()
                    .filter(|p| p.lat > 22.1 && p.lat < 22.6 && p.lon > 113.8 && p.lon < 114.5)
                    .take(12)
                    .map(|p| [p.lon, p.lat]),
            );
            if !coords.is_empty() {
                map::fit_results(&coords);
            }
        }
    }));

    let fetched = (*data.read()).clone();

    // Filter + distance-sort produces row indices into the fetched data.
    let active_filter = filter();
    let rows: Vec<usize> = match fetched.as_ref() {
        Some(Ok(fetched)) => filtered_rows(fetched, &needle, location, searching, active_filter),
        _ => Vec::new(),
    };

    let (total_groups, total_items) = match fetched.as_ref() {
        Some(Ok(AmenityData::Toilets(groups))) => (
            rows.len(),
            rows.iter().map(|&i| groups[i].toilets.len()).sum(),
        ),
        Some(Ok(AmenityData::Water(_))) => (rows.len(), rows.len()),
        _ => (0, 0),
    };
    let visible = rows.iter().take(shown()).copied().collect::<Vec<_>>();
    let has_more = rows.len() > shown();

    rsx! {
        section {
            class: if under { "amenity-screen under-spot" } else { "amenity-screen" },
            "inert": under.then_some(""),
            div { class: "amenity-topbar",
                button {
                    class: "round-action amenity-back",
                    aria_label: "{text(lang, Text::Back)}",
                    onclick: move |_| on_close.call(()),
                    BackIcon {}
                }
                label { class: "amenity-pill",
                    span { class: "amenity-title-icon", {kind_glyph(kind)} }
                    input {
                        // Uncontrolled on purpose: filtering a thousand rows
                        // per keystroke makes the re-render slow enough that
                        // a controlled value binding clobbers fast typing —
                        // the render resets the input to stale state and the
                        // keystroke that arrived in between is lost.
                        placeholder: "{kind.placeholder(lang)}",
                        oninput: move |event| {
                            shown.set(PAGE_SIZE);
                            query.set(event.value());
                        },
                    }
                }
            }
            div { class: "amenity-sheet",
                div { class: "nearby-sheet-handle" }
                div { class: "amenity-filters",
                    for choice in AmenityFilter::choices(kind) {
                        {
                            let choice = *choice;
                            let selected = active_filter == choice;
                            rsx! {
                                button {
                                    key: "{choice.label(Lang::En)}",
                                    class: if selected { "amenity-filter-chip selected" } else { "amenity-filter-chip" },
                                    aria_pressed: selected,
                                    onclick: move |_| {
                                        haptic(Haptic::Light);
                                        shown.set(PAGE_SIZE);
                                        filter.set(choice);
                                    },
                                    "{choice.label(lang)}"
                                }
                            }
                        }
                    }
                }
                div { class: "amenity-meta",
                    span { "{kind.source_label(lang)}" }
                    if total_groups > 0 {
                        span { class: "amenity-count",
                            match kind {
                                AmenityKind::Toilet => i18n::amenity_locations(lang, total_groups, total_items),
                                AmenityKind::Water => i18n::water_points(lang, total_items),
                            }
                        }
                    }
                }
                div { class: "amenity-results",
                match fetched.as_ref() {
                    None => rsx! {
                        div { class: "search-loading", "{text(lang, Text::Loading)}" }
                    },
                    Some(Err(error)) => rsx! {
                        div { class: "empty-results",
                            "{error}"
                        }
                        div { class: "amenity-retry-wrap",
                            button {
                                class: "amenity-retry",
                                onclick: move |_| {
                                    data.set(None);
                                    retry_tick.set(retry_tick() + 1);
                                },
                                "{text(lang, Text::Retry)}"
                            }
                        }
                    },
                    Some(Ok(AmenityData::Toilets(groups))) => rsx! {
                        if visible.is_empty() {
                            div { class: "empty-results", "{text(lang, Text::NoMatchingToilets)}" }
                        }
                        for i in visible {
                            {
                                let gid = groups[i].id.clone();
                                let glat = groups[i].location.lat();
                                let glon = groups[i].location.lon();
                                let gspot = AmenitySpot::Toilet(groups[i].clone());
                                rsx! {
                                    ToiletGroupRow {
                                        key: "{gid}",
                                        group: groups[i].clone(),
                                        lang,
                                        dist: dist_label(lang, location, glat, glon),
                                        on_open: move |_| {
                                            haptic(Haptic::Light);
                                            on_open.call(gspot.clone());
                                        },
                                    }
                                }
                            }
                        }
                    },
                    Some(Ok(AmenityData::Water(fountains))) => rsx! {
                        if visible.is_empty() {
                            div { class: "empty-results", "{text(lang, Text::NoMatchingWater)}" }
                        }
                        for i in visible {
                            {
                                let fid = format!("f{}", fountains[i].id);
                                let flat = fountains[i].lat();
                                let flon = fountains[i].lon();
                                let fspot = AmenitySpot::Water(fountains[i].clone());
                                rsx! {
                                    FountainRow {
                                        key: "{fid}",
                                        fountain: fountains[i].clone(),
                                        lang,
                                        dist: dist_label(lang, location, flat, flon),
                                        on_open: move |_| {
                                            haptic(Haptic::Light);
                                            on_open.call(fspot.clone());
                                        },
                                    }
                                }
                            }
                        }
                    },
                }
                if has_more {
                    button {
                        class: "amenity-more",
                        onclick: move |_| shown.set(shown() + PAGE_SIZE),
                        "{i18n::show_more_hidden(lang, rows.len() - shown())}"
                    }
                }
                }
            }
        }
    }
}

#[component]
fn ToiletGroupRow(
    group: ToiletGroup,
    lang: Lang,
    dist: Option<String>,
    on_open: EventHandler<()>,
) -> Element {
    let name = group.name.pick(lang).to_owned();
    let address = group.address.pick(lang).to_owned();
    let (cat_zh, cat_en) = amenities::toilet_category_label(&group.category);
    let category = i18n::name(lang, cat_zh, cat_en);
    let mut type_counts: Vec<(&'static str, &'static str, usize)> = Vec::new();
    for t in &group.toilets {
        let (zh, en) = amenities::toilet_kind_label(&t.kind);
        if zh.is_empty() {
            continue;
        }
        match type_counts.iter_mut().find(|(z, _, _)| *z == zh) {
            Some(entry) => entry.2 += 1,
            None => type_counts.push((zh, en, 1)),
        }
    }

    rsx! {
        div { class: "amenity-item",
            button {
                class: "amenity-row",
                "data-morph-src": "amenity",
                "data-morph-key": "amenity-toilet-{group.id}",
                onclick: move |_| on_open.call(()),
                span { class: "amenity-badge toilet",
                    {toilet_glyph()}
                }
                span { class: "amenity-main",
                    span { class: "amenity-name-line",
                        strong { "{name}" }
                        // Always render the rating slot — an empty span
                        // keeps un-rated rows the same width as rated ones.
                        span { class: "amenity-rating",
                            if group.rating > 0.0 {
                                "{star(group.rating)}"
                            }
                        }
                    }
                    span { class: "amenity-sub",
                        if !category.is_empty() {
                            span { class: "amenity-token", "{category}" }
                        }
                        {
                            let (d_zh, d_en) = amenities::toilet_district_label(&group.sub_area);
                            let district = if !d_zh.is_empty() || !d_en.is_empty() {
                                i18n::name(lang, d_zh, d_en)
                            } else {
                                group.district.as_str()
                            };
                            rsx! {
                                if !district.is_empty() {
                                    span { class: "amenity-token", "· {district}" }
                                }
                            }
                        }
                        for (zh, en, count) in &type_counts {
                            span { class: "amenity-token", "{i18n::name(lang, zh, en)}×{count}" }
                        }
                    }
                    span { class: "amenity-sub address", "{address}" }
                }
                span { class: "amenity-right",
                    span { class: "amenity-dist",
                        if let Some(d) = dist {
                            "{d}"
                        }
                    }
                    span { class: "amenity-chev",
                        AssetMaskIcon { src: asset!("/assets/icons/chevron-down.svg").to_string() }
                    }
                }
            }
        }
    }
}

/// The spot page's body for a toilet group — what used to live inside the
/// expandable row now fills a route-detail-style screen.
fn has_valid_coords(lat: f64, lon: f64) -> bool {
    lat.is_finite() && lon.is_finite() && lat != 0.0 && lon != 0.0
}

#[component]
fn ToiletGroupDetail(
    group: ToiletGroup,
    lang: Lang,
    can_walk: bool,
    walk_busy: bool,
    walk_error: bool,
    on_map: EventHandler<()>,
    on_walk: EventHandler<()>,
) -> Element {
    let mut type_counts: Vec<(&str, &'static str, &'static str, usize)> = Vec::new();
    for t in &group.toilets {
        let (zh, en) = amenities::toilet_kind_label(&t.kind);
        if zh.is_empty() {
            continue;
        }
        match type_counts
            .iter_mut()
            .find(|(k, _, _, _)| *k == t.kind.as_str())
        {
            Some(entry) => entry.3 += 1,
            None => type_counts.push((t.kind.as_str(), zh, en, 1)),
        }
    }
    rsx! {
        div { class: "amenity-spot-detail",
            dl { class: "amenity-fields",
                        FieldRow { label: i18n::name(lang, "地址", "Address"), value: both(lang, &group.address.zh, &group.address.en) }
                        if !group.description.zh.is_empty() || !group.description.en.is_empty() {
                            FieldRow { label: i18n::name(lang, "詳細位置", "Exact location"), value: both(lang, &group.description.zh, &group.description.en) }
                        }
                        {
                            let (a_zh, a_en) = amenities::toilet_area_label(&group.area);
                            let (d_zh, d_en) = amenities::toilet_district_label(&group.sub_area);
                            let parts: Vec<String> = [
                                i18n::name(lang, a_zh, a_en),
                                i18n::name(lang, d_zh, d_en),
                            ]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect();
                            rsx! {
                                if !parts.is_empty() {
                                    FieldRow { label: i18n::name(lang, "地區", "District"), value: (parts.join(" · "), String::new()) }
                                }
                            }
                        }
                        if !group.shareholder.is_empty() {
                            FieldRow { label: i18n::name(lang, "營運機構", "Operator"), value: (group.shareholder.clone(), String::new()) }
                        }
                        if group.number_of_toilets > 0 {
                            FieldRow { label: i18n::name(lang, "廁所數量", "Toilets"), value: (format!("{}", group.number_of_toilets), String::new()) }
                        }
                        if !type_counts.is_empty() {
                            FieldRowIcons { label: i18n::name(lang, "廁所類型", "Types"), items: type_counts.iter()
                                .map(|(kind_code, zh, en, count)| (toilet_kind_icon(kind_code), format!("{}×{}", i18n::name(lang, zh, en), count)))
                                .collect() }
                        }
                        if !group.status.is_empty() && group.status != "published" {
                            FieldRow { label: i18n::name(lang, "狀態", "Status"), value: (group.status.clone(), String::new()) }
                        }
                        FieldRowChips { label: i18n::name(lang, "評分", "Rating"), items: [
                            ("整體", "Overall", group.rating),
                            ("設施", "Facilities", group.facilities_rating),
                            ("舒適", "Comfort", group.comfort_rating),
                            ("乾淨", "Cleanliness", group.cleanliness_rating),
                        ]
                        .into_iter()
                        .map(|(zh, en, score)| format!("{} {}", i18n::name(lang, zh, en), star(score)))
                        .collect() }
                    }
                    div { class: "amenity-actions",
                        if can_walk && has_valid_coords(group.location.lat(), group.location.lon()) {
                            button {
                                class: "amenity-walk-btn",
                                disabled: walk_busy,
                                onclick: move |_| {
                                    haptic(Haptic::Medium);
                                    on_walk.call(());
                                },
                                AssetMaskIcon { src: asset!("/assets/icons/walk.svg").to_string() }
                                if walk_busy {
                                    "{i18n::name(lang, \"規劃中…\", \"Routing…\")}"
                                } else {
                                    "{text(lang, Text::StartWalkNav)}"
                                }
                            }
                        }
                        button {
                            class: "amenity-map-btn",
                            onclick: move |_| on_map.call(()),
                            "{text(lang, Text::ShowOnMap)}"
                        }
                    }
                    if walk_error {
                        div { class: "amenity-walk-error", "{i18n::name(lang, \"未能規劃步行路線，請稍後再試\", \"Unable to plan walking route\")}" }
                    }
                    {
                        // Group toilets by kind — men, women, accessible,
                        // nursery, then anything else — each a dropdown
                        // section of flat ETA-style rows.
                        let order = ["men", "women", "disabled", "nursery"];
                        let mut buckets: Vec<(&str, Vec<&Toilet>)> = Vec::new();
                        for t in &group.toilets {
                            match buckets.iter_mut().find(|(k, _)| *k == t.kind.as_str()) {
                                Some((_, list)) => list.push(t),
                                None => buckets.push((t.kind.as_str(), vec![t])),
                            }
                        }
                        buckets.sort_by_key(|(k, _)| {
                            order.iter().position(|o| o == k).unwrap_or(order.len())
                        });
                        rsx! {
                            div { class: "amenity-groups",
                                for (kind_code, toilets) in buckets {
                                    {
                                        let (zh, en) = amenities::toilet_kind_label(kind_code);
                                        let label = i18n::name(lang, zh, en);
                                        let icon = toilet_kind_icon(kind_code);
                                        rsx! {
                                            details { key: "g{kind_code}", class: "amenity-group",
                                                summary { class: "amenity-group-head",
                                                    span { class: "amenity-group-icon",
                                                        AssetMaskIcon { src: icon }
                                                    }
                                                    span { class: "amenity-group-name", "{label}" }
                                                    span { class: "amenity-group-count", "×{toilets.len()}" }
                                                    span { class: "amenity-group-chev",
                                                        AssetMaskIcon { src: asset!("/assets/icons/chevron-down.svg").to_string() }
                                                    }
                                                }
                                                div { class: "amenity-group-rows",
                                                    for toilet in toilets {
                                                        ToiletRow { key: "{toilet.id}", toilet: toilet.clone(), lang }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !group.updated_at.is_empty() {
                        div { class: "amenity-updated", "{i18n::updated_at(lang, &format_updated_at(&group.updated_at))}" }
                    }
        }
    }
}

/// One flat ETA-style row inside a kind group — the head row is always
/// visible; tapping it reveals the fields, facilities and photos.
#[component]
fn ToiletRow(toilet: Toilet, lang: Lang) -> Element {
    let name = toilet.name.pick(lang).to_owned();
    let (kind_zh, kind_en) = amenities::toilet_kind_label(&toilet.kind);
    let kind = i18n::name(lang, kind_zh, kind_en);
    let hours = if toilet.open_start.is_empty() && toilet.open_end.is_empty() {
        String::new()
    } else {
        format!("{}–{}", toilet.open_start, toilet.open_end)
    };
    let mut counts = Vec::new();
    if toilet.washbasins > 0 {
        counts.push(i18n::washbasins(lang, toilet.washbasins as usize));
    }
    if toilet.cubicles > 0 {
        counts.push(i18n::cubicles(lang, toilet.cubicles as usize));
    }
    if toilet.urinals > 0 {
        counts.push(i18n::urinals(lang, toilet.urinals as usize));
    }
    rsx! {
        details { class: "amenity-toilet",
            summary { class: "amenity-toilet-head",
                strong { "{name}" }
                if !kind.is_empty() {
                    span { class: "amenity-chip",
                        AssetMaskIcon { src: toilet_kind_icon(&toilet.kind) }
                        "{kind}"
                    }
                }
                if toilet.rating.overall > 0.0 {
                    span { class: "amenity-chip rating", "{star(toilet.rating.overall)}" }
                }
                span { class: "amenity-toilet-chev",
                    AssetMaskIcon { src: asset!("/assets/icons/chevron-down.svg").to_string() }
                }
            }
            div { class: "amenity-toilet-body",
            dl { class: "amenity-fields",
                if !toilet.description.zh.is_empty() || !toilet.description.en.is_empty() {
                    FieldRow { label: i18n::name(lang, "詳細位置", "Exact location"), value: both(lang, &toilet.description.zh, &toilet.description.en) }
                }
                if !hours.is_empty() {
                    FieldRow { label: i18n::name(lang, "開放時間", "Hours"), value: (hours, String::new()) }
                }
                if !toilet.phone.is_empty() {
                    FieldRow { label: i18n::name(lang, "電話", "Phone"), value: (toilet.phone.clone(), String::new()) }
                }
                if !counts.is_empty() {
                    FieldRow { label: i18n::name(lang, "數量", "Counts"), value: (counts.join(" · "), String::new()) }
                }
                if let Some(mins) = toilet.waiting_time {
                    FieldRow { label: i18n::name(lang, "等候時間", "Waiting"), value: (i18n::waiting_minutes(lang, &mins.to_string()), String::new()) }
                }
                if toilet.rating.facilities > 0.0 || toilet.rating.comfort > 0.0 || toilet.rating.cleanliness > 0.0 {
                    FieldRowChips { label: i18n::name(lang, "評分", "Rating"), items: [
                        ("設施", "Facilities", toilet.rating.facilities),
                        ("舒適", "Comfort", toilet.rating.comfort),
                        ("乾淨", "Cleanliness", toilet.rating.cleanliness),
                    ]
                    .into_iter()
                    .map(|(zh, en, score)| format!("{} {}", i18n::name(lang, zh, en), star(score)))
                    .collect() }
                }
            }
            if !toilet.facilities.is_empty() {
                div { class: "amenity-facilities",
                    for code in &toilet.facilities {
                        {
                            let (zh, en) = amenities::toilet_facility_label(code);
                            let label = if zh.is_empty() { code.clone() } else { i18n::name(lang, zh, en).to_owned() };
                            rsx! {
                                span { key: "fac{code}", class: "amenity-fac", "{label}" }
                            }
                        }
                    }
                }
            }
            // ToiletBuddy attaches photos per toilet (men/women/etc), not
            // per venue — show them inside each toilet's own card.
            if !toilet.images.is_empty() {
                div { class: "amenity-photos",
                    for (i, url) in toilet.images.iter().enumerate() {
                        img {
                            key: "p{i}",
                            src: "{url}",
                            "data-photo-src": "{url}",
                            role: "button",
                            aria_label: "{text(lang, Text::EnlargePhoto)}",
                            tabindex: "0",
                            loading: "lazy",
                            decoding: "async",
                            alt: "",
                        }
                    }
                }
            }
            }
        }
    }
}

#[component]
fn FountainRow(
    fountain: Fountain,
    lang: Lang,
    dist: Option<String>,
    on_open: EventHandler<()>,
) -> Element {
    let name = fountain.name(lang).to_owned();
    let address = fountain.address(lang).to_owned();
    let (v_zh, v_en) = amenities::venue_label(&fountain.venue);
    let venue = i18n::name(lang, v_zh, v_en);
    let (c_zh, c_en) = amenities::charges_label(&fountain.charges);
    let charges = i18n::name(lang, c_zh, c_en);
    let temps: Vec<String> = fountain
        .temperature
        .iter()
        .map(|code| {
            let (zh, en) = amenities::temperature_label(code);
            if zh.is_empty() {
                code.clone()
            } else {
                i18n::name(lang, zh, en).to_owned()
            }
        })
        .collect();
    rsx! {
        div { class: "amenity-item",
            button {
                class: "amenity-row",
                "data-morph-src": "amenity",
                "data-morph-key": "amenity-water-{fountain.id}",
                onclick: move |_| on_open.call(()),
                span { class: "amenity-badge water",
                    {water_glyph()}
                }
                span { class: "amenity-main",
                    span { class: "amenity-name-line",
                        strong { "{name}" }
                        span { class: "amenity-rating",
                            if fountain.featured == "2" {
                                "{text(lang, Text::Featured)}"
                            }
                        }
                    }
                    span { class: "amenity-sub",
                        if !venue.is_empty() {
                            span { class: "amenity-token", "{venue}" }
                        }
                        if !charges.is_empty() {
                            span { class: "amenity-token", "· {charges}" }
                        }
                        for t in &temps {
                            span { class: "amenity-token", "{t}" }
                        }
                    }
                    span { class: "amenity-sub address", "{address}" }
                }
                span { class: "amenity-right",
                    span { class: "amenity-dist",
                        if let Some(d) = dist {
                            "{d}"
                        }
                    }
                    span { class: "amenity-chev",
                        AssetMaskIcon { src: asset!("/assets/icons/chevron-down.svg").to_string() }
                    }
                }
            }
        }
    }
}

/// The spot page's body for a fountain — same treatment as the toilet
/// detail: fields, opening hours, map button and photos.
#[component]
fn FountainDetail(
    fountain: Fountain,
    lang: Lang,
    can_walk: bool,
    walk_busy: bool,
    walk_error: bool,
    on_map: EventHandler<()>,
    on_walk: EventHandler<()>,
) -> Element {
    let temps: Vec<String> = fountain
        .temperature
        .iter()
        .map(|code| {
            let (zh, en) = amenities::temperature_label(code);
            if zh.is_empty() {
                code.clone()
            } else {
                i18n::name(lang, zh, en).to_owned()
            }
        })
        .collect();
    let photos: Vec<String> = fountain
        .photos
        .iter()
        .filter_map(|p| {
            p.as_array()
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        })
        .take(12)
        .collect();
    let days = i18n::weekday_initials(lang);
    rsx! {
        div { class: "amenity-spot-detail",
            dl { class: "amenity-fields",
                FieldRow { label: i18n::name(lang, "地址", "Address"), value: both(lang, &fountain.address_hk, &fountain.address_en) }
                        if !fountain.exact_location_hk.is_empty() || !fountain.exact_location_en.is_empty() {
                            FieldRow { label: i18n::name(lang, "詳細位置", "Exact location"), value: both(lang, &fountain.exact_location_hk, &fountain.exact_location_en) }
                        }
                        if !fountain.description_hk.is_empty() || !fountain.description_en.is_empty() {
                            FieldRow { label: i18n::name(lang, "描述", "Description"), value: both(lang, &fountain.description_hk, &fountain.description_en) }
                        }
                        if !fountain.management_hk.is_empty() || !fountain.management_en.is_empty() {
                            FieldRow { label: i18n::name(lang, "管理", "Management"), value: both(lang, &fountain.management_hk, &fountain.management_en) }
                        }
                        if !fountain.charges_charge.is_empty() {
                            FieldRow { label: i18n::name(lang, "收費詳情", "Charges"), value: (fountain.charges_charge.clone(), String::new()) }
                        }
                        if !temps.is_empty() {
                            FieldRow { label: i18n::name(lang, "水溫", "Water temperature"), value: (temps.join(" · "), String::new()) }
                        }
                        if !fountain.area.is_empty() && !fountain.area.chars().all(|c| c.is_ascii_digit()) {
                            FieldRow { label: i18n::name(lang, "地區", "Area"), value: (fountain.area.clone(), String::new()) }
                        }
                        if fountain.is_pending == "2" {
                            FieldRow { label: i18n::name(lang, "狀態", "Status"), value: (i18n::pending_verification(lang), String::new()) }
                        }
                        if fountain.lat() != 0.0 || fountain.lon() != 0.0 {
                            FieldRow { label: i18n::name(lang, "座標", "Coordinates"), value: (format!("{:.5}, {:.5}", fountain.lat(), fountain.lon()), String::new()) }
                        }
                    }
                    if !fountain.opening_hours().is_empty() {
                        div { class: "amenity-hours",
                            for (day, start, end) in fountain.opening_hours() {
                                div { key: "d{day}", class: "amenity-hour",
                                    span { class: "amenity-hour-day", "{days[day as usize]}" }
                                    span { "{start}–{end}" }
                                }
                            }
                        }
                    }
                    if has_valid_coords(fountain.lat(), fountain.lon()) {
                        div { class: "amenity-actions",
                            if can_walk {
                                button {
                                    class: "amenity-walk-btn",
                                    disabled: walk_busy,
                                    onclick: move |_| {
                                        haptic(Haptic::Medium);
                                        on_walk.call(());
                                    },
                                    AssetMaskIcon { src: asset!("/assets/icons/walk.svg").to_string() }
                                    if walk_busy {
                                        "{i18n::name(lang, \"規劃中…\", \"Routing…\")}"
                                    } else {
                                        "{text(lang, Text::StartWalkNav)}"
                                    }
                                }
                            }
                            button {
                                class: "amenity-map-btn",
                                onclick: move |_| on_map.call(()),
                                "{text(lang, Text::ShowOnMap)}"
                            }
                        }
                        if walk_error {
                            div { class: "amenity-walk-error", "{i18n::name(lang, \"未能規劃步行路線，請稍後再試\", \"Unable to plan walking route\")}" }
                        }
                    }
                    if !photos.is_empty() {
                        div { class: "amenity-photos",
                            for (i, url) in photos.iter().enumerate() {
                                img {
                                    key: "p{i}",
                                    src: "{url}",
                                    "data-photo-src": "{url}",
                                    role: "button",
                                    aria_label: "{text(lang, Text::EnlargePhoto)}",
                                    tabindex: "0",
                                    loading: "lazy",
                                    decoding: "async",
                                    alt: "",
                                }
                            }
                        }
                    }
                    if !fountain.last_update.is_empty() {
                        div { class: "amenity-updated", "{i18n::updated_at(lang, &format_updated_at(&fountain.last_update))}" }
                    }
        }
    }
}

/// A label + bilingual value row in a detail panel. The alt line shows the
/// other language only when it carries extra text.
#[component]
fn FieldRow(label: &'static str, value: (String, String)) -> Element {
    let (primary, alt) = value;
    rsx! {
        div { class: "amenity-field",
            dt { "{label}" }
            dd {
                "{primary}"
                if !alt.is_empty() {
                    span { class: "amenity-alt", "{alt}" }
                }
            }
        }
    }
}

/// Same field layout, but the value is a wrap of nowrap chips — dot-joined
/// strings like "整體 ★3.5 · 設施 ★5.0" wrapped mid-item, chips wrap
/// between items instead.
#[component]
fn FieldRowChips(label: &'static str, items: Vec<String>) -> Element {
    rsx! {
        div { class: "amenity-field",
            dt { "{label}" }
            dd { class: "amenity-field-chips",
                for item in items {
                    span { key: "{item}", class: "amenity-field-chip", "{item}" }
                }
            }
        }
    }
}

/// Chip row where each item carries an icon (toilet types).
#[component]
fn FieldRowIcons(label: &'static str, items: Vec<(String, String)>) -> Element {
    rsx! {
        div { class: "amenity-field",
            dt { "{label}" }
            dd { class: "amenity-field-chips",
                for (icon, item) in items {
                    span { key: "{item}", class: "amenity-field-chip",
                        AssetMaskIcon { src: icon }
                        "{item}"
                    }
                }
            }
        }
    }
}

/// Route-detail-style spot page: the map stays visible up top with a big
/// name label over it, and a sheet (coloured summary card, then fields,
/// hours and photos) slides up from the bottom. Opening the page drops the
/// pin on the map like "Show on Map" does from a list row.
#[component]
pub fn AmenitySpotScreen(
    spot: AmenitySpot,
    lang: Lang,
    location: Option<(f64, f64)>,
    can_walk: bool,
    walk_busy: bool,
    walk_error: bool,
    under: bool,
    on_close: EventHandler<()>,
    on_walk: EventHandler<(String, f64, f64)>,
) -> Element {
    let (kind, name, lat, lon, colour) = match &spot {
        AmenitySpot::Toilet(group) => (
            AmenityKind::Toilet,
            group.name.pick(lang).to_owned(),
            group.location.lat(),
            group.location.lon(),
            "#0f9d58",
        ),
        AmenitySpot::Water(fountain) => (
            AmenityKind::Water,
            fountain.name(lang).to_owned(),
            fountain.lat(),
            fountain.lon(),
            "#4285f4",
        ),
    };
    let dist = walk_eta_label(lang, location, lat, lon);
    let subtitle = match &spot {
        AmenitySpot::Toilet(group) => both(lang, &group.address.zh, &group.address.en).0,
        AmenitySpot::Water(fountain) => fountain.address(lang).to_owned(),
    };
    // Pin the spot on the shared map while the page is open — set the pin
    // set directly so the finder's own pins (still mounted underneath)
    // don't linger; the finder's effect rewrites them when it comes back.
    {
        let pin_label = name.clone();
        let pin_kind = match kind {
            AmenityKind::Toilet => "toilet",
            AmenityKind::Water => "water",
        };
        // use_reactive so `under` is a tracked dep — returning from
        // WalkNavigation reveals the kept-alive spot and must refit the
        // map on its destination pin.
        use_effect(use_reactive!(|(under,)| {
            if under {
                return;
            }
            if lat == 0.0 && lon == 0.0 {
                // Some fountains carry blank coordinates — don't drop a
                // false pin at 0,0; clear the finder's pins and keep GPS only.
                map::set_pins(&[]);
                return;
            }
            focus_spot(lat, lon);
            map::set_pins(&[MapPin {
                id: "amenity".to_owned(),
                kind: pin_kind.to_owned(),
                colour: colour.to_owned(),
                label: pin_label.clone(),
                lat,
                lon,
                lines: Vec::new(),
            }]);
        }));
    }
    let map_label = name.clone();
    let map_label2 = name.clone();
    let walk_label = name.clone();
    let walk_label2 = name.clone();

    rsx! {
        section {
            class: if under { "amenity-spot nav-under" } else { "amenity-spot" },
            "inert": under.then_some(""),
            button {
                class: "map-tool close",
                aria_label: "{text(lang, Text::Back)}",
                onclick: move |_| on_close.call(()),
                CloseIcon {}
            }
            div { class: "amenity-spot-sheet",
                div { class: "amenity-spot-label",
                    span { class: "amenity-spot-kind", {kind_glyph(kind)} }
                    strong { "{name}" }
                }
                div { class: "nearby-sheet-handle" }
                div { class: "amenity-spot-card", style: "--spot-colour:{colour}",
                    if let Some(d) = &dist {
                        strong { class: "amenity-spot-card-name", "{d}" }
                    }
                    span { class: "amenity-spot-card-sub", "{subtitle}" }
                }
                match &spot {
                    AmenitySpot::Toilet(group) => rsx! {
                        ToiletGroupDetail {
                            group: group.clone(),
                            lang,
                            can_walk,
                            walk_busy,
                            walk_error,
                            on_map: move |_| {
                                fly_to(lat, lon, &map_label, colour);
                                open_in_google_maps(lat, lon, &map_label);
                            },
                            on_walk: move |_| {
                                on_walk.call((walk_label.clone(), lat, lon));
                            },
                        }
                    },
                    AmenitySpot::Water(fountain) => rsx! {
                        FountainDetail {
                            fountain: fountain.clone(),
                            lang,
                            can_walk,
                            walk_busy,
                            walk_error,
                            on_map: move |_| {
                                fly_to(lat, lon, &map_label2, colour);
                                open_in_google_maps(lat, lon, &map_label2);
                            },
                            on_walk: move |_| {
                                on_walk.call((walk_label2.clone(), lat, lon));
                            },
                        }
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amenity_filters_match_toilet_and_water_attributes() {
        let group: ToiletGroup =
            serde_json::from_str(r#"{"_id":"g1","toilets":[{"_id":"t1","type":"disabled"}]}"#)
                .expect("toilet group");
        assert!(AmenityFilter::All.matches_toilet(&group));
        assert!(AmenityFilter::ToiletAccessible.matches_toilet(&group));
        assert!(!AmenityFilter::ToiletNursery.matches_toilet(&group));

        let single_day_24h: Fountain = serde_json::from_str(
            r#"{"id":"w1","temperature":["2"],"opening_hr":{"0-start":"00:00","0-end":"23:59"}}"#,
        )
        .expect("fountain");
        assert!(AmenityFilter::WaterCold.matches_water(&single_day_24h));
        assert!(!AmenityFilter::WaterHot.matches_water(&single_day_24h));
        assert!(!AmenityFilter::Water24h.matches_water(&single_day_24h));

        let full_week_24h: Fountain = serde_json::from_str(
            r#"{"id":"w2","temperature":["1"],"opening_hr":{
                "0-start":"0:00","0-end":"23:59",
                "1-start":"00:00","1-end":"23:59",
                "2-start":"0:00","2-end":"24:00",
                "3-start":"00:00","3-end":"23:59",
                "4-start":"00:00","4-end":"23:59",
                "5-start":"00:00","5-end":"23:59",
                "6-start":"0:00","6-end":"23:59"
            }}"#,
        )
        .expect("fountain");
        assert!(AmenityFilter::WaterHot.matches_water(&full_week_24h));
        assert!(AmenityFilter::Water24h.matches_water(&full_week_24h));
    }

    #[test]
    fn walk_eta_label_includes_distance_and_minutes() {
        let label = walk_eta_label(Lang::ZhHk, Some((22.2975, 114.1722)), 22.2983, 114.1722)
            .expect("distance label");
        assert!(label.contains("步行約"));
        assert!(label.contains("分鐘"));
    }
}
