//! Amenity finder screens — public toilets (ToiletBuddy data) and water
//! dispensers (Water for Free data). One screen component renders both;
//! `AmenityKind` selects the dataset and labels.

use std::collections::HashSet;

use dioxus::prelude::*;

use crate::api::amenities::{self, Fountain, Toilet, ToiletGroup};
use crate::api::shape::haversine_m;
use crate::haptics::{haptic, Haptic};
use crate::i18n::{self, text, Lang, Text};

use super::app::{AssetMaskIcon, BackIcon};
use super::map::{self, MapPin};

const PAGE_SIZE: usize = 60;

/// Pin dropped on the home map by "喺地圖顯示". The home pins effect appends
/// it so it survives the screen transition back to Home.
static AMENITY_MAP_PIN: GlobalSignal<Option<MapPin>> = Signal::global(|| None);

pub(crate) fn amenity_map_pin() -> Option<MapPin> {
    AMENITY_MAP_PIN.read().clone()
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
        format!("★{score:.1}")
    }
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

/// Expandable row state shared by both datasets: `open` holds row ids whose
/// detail panel is expanded.
fn toggle_open(mut open: Signal<HashSet<String>>, id: &str) {
    let mut set = open.write();
    if !set.remove(id) {
        set.insert(id.to_owned());
    }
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
    // A tight bounds fit keeps the device location intact (unlike
    // set_fallback_location) and routeBottomPadding lifts the marker
    // above the results sheet.
    let e = 0.001;
    map::fit_route(&[[lon - e, lat - e], [lon + e, lat + e]], None);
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

/// Filtered rows as (index, distance) pairs, sorted nearest-first.
fn filtered_rows(data: &AmenityData, needle: &str, location: Option<(f64, f64)>) -> Vec<usize> {
    match data {
        AmenityData::Toilets(groups) => {
            let mut idx: Vec<usize> = groups
                .iter()
                .enumerate()
                .filter(|(_, g)| toilet_match(g, needle))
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
                .filter(|(_, f)| fountain_match(f, needle))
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
) -> Element {
    let mut query = use_signal(String::new);
    let mut data = use_signal(|| None::<Result<AmenityData, String>>);
    let mut retry_tick = use_signal(|| 0_u32);
    let open = use_signal(HashSet::<String>::new);
    let mut shown = use_signal(|| PAGE_SIZE);
    // Bumped once per completed fetch so the camera refits when a refetch
    // (retry or a late GPS fix) replaces the pins.
    let mut fetch_gen = use_signal(|| 0_u32);

    // use_reactive re-runs when `location` changes — e.g. the first GPS fix
    // landing after the screen opens — so the fetch uses real coordinates.
    // retry_tick is read inside so bumps re-run it too (a use_reactive dep
    // would compare the signal handle, which never changes).
    use_effect(use_reactive!(|(location,)| {
        let _ = retry_tick();
        spawn(async move {
            let fetched = match kind {
                AmenityKind::Toilet => amenities::toilet_groups(location)
                    .await
                    .map(AmenityData::Toilets),
                AmenityKind::Water => amenities::fountains().await.map(AmenityData::Water),
            };
            data.set(Some(fetched));
            fetch_gen += 1;
        });
    }));

    // Mirror the filtered list onto the shared map — the screen sits over the
    // home map, so the nearest matching amenities show up as pins. On first
    // load fit the camera to the pin cluster so the strip above the sheet
    // actually shows them.
    let mut fitted_gen = use_signal(|| 0_u32);
    use_effect(move || {
        let fetched = (*data.read()).clone();
        let needle = query().trim().to_lowercase();
        let Some(Ok(fetched)) = fetched.as_ref() else {
            map::set_pins(&[]);
            return;
        };
        let pins = match fetched {
            AmenityData::Toilets(groups) => filtered_rows(fetched, &needle, location)
                .into_iter()
                .filter(|i| groups[*i].location.lat() != 0.0 || groups[*i].location.lon() != 0.0)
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
                .collect::<Vec<_>>(),
            AmenityData::Water(fountains) => filtered_rows(fetched, &needle, location)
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
                .collect(),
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
                    .take(80)
                    .filter(|p| p.lat > 22.1 && p.lat < 22.6 && p.lon > 113.8 && p.lon < 114.5)
                    .map(|p| [p.lon, p.lat]),
            );
            if !coords.is_empty() {
                map::fit_route(&coords, None);
            }
        }
    });

    let needle = query().trim().to_lowercase();
    let fetched = (*data.read()).clone();

    // Filter + distance-sort produces row indices into the fetched data.
    let rows: Vec<usize> = match fetched.as_ref() {
        Some(Ok(fetched)) => filtered_rows(fetched, &needle, location),
        _ => Vec::new(),
    };

    let (total_groups, total_items) = match fetched.as_ref() {
        Some(Ok(AmenityData::Toilets(groups))) => {
            (groups.len(), groups.iter().map(|g| g.toilets.len()).sum())
        }
        Some(Ok(AmenityData::Water(fountains))) => (fountains.len(), fountains.len()),
        _ => (0, 0),
    };
    let visible = rows.iter().take(shown()).copied().collect::<Vec<_>>();
    let has_more = rows.len() > shown();

    rsx! {
        section { class: "amenity-screen",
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
                        value: "{query}",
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
                                let gname = groups[i].name.pick(lang).to_owned();
                                rsx! {
                                    ToiletGroupRow {
                                        key: "{gid}",
                                        group: groups[i].clone(),
                                        lang,
                                        dist: dist_label(lang, location, glat, glon),
                                        open: open().contains(&gid),
                                        on_toggle: move |_| {
                                            haptic(Haptic::Light);
                                            toggle_open(open, &gid);
                                        },
                                        on_map: move |_| {
                                            fly_to(glat, glon, &gname, "#0f9d58");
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
                                let fname = fountains[i].name(lang).to_owned();
                                rsx! {
                                    FountainRow {
                                        key: "{fid}",
                                        fountain: fountains[i].clone(),
                                        lang,
                                        dist: dist_label(lang, location, flat, flon),
                                        open: open().contains(&fid),
                                        on_toggle: move |_| {
                                            haptic(Haptic::Light);
                                            toggle_open(open, &fid);
                                        },
                                        on_map: move |_| {
                                            fly_to(flat, flon, &fname, "#4285f4");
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
    open: bool,
    on_toggle: EventHandler<()>,
    on_map: EventHandler<()>,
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
    let photos: Vec<String> = group
        .toilets
        .iter()
        .flat_map(|t| t.images.iter().cloned())
        .take(12)
        .collect();

    rsx! {
        div { class: "amenity-item",
            button {
                class: "amenity-row",
                onclick: move |_| on_toggle.call(()),
                span { class: "amenity-badge toilet",
                    {toilet_glyph()}
                }
                span { class: "amenity-main",
                    span { class: "amenity-name-line",
                        strong { "{name}" }
                        if group.rating > 0.0 {
                            span { class: "amenity-rating", "{star(group.rating)}" }
                        }
                    }
                    span { class: "amenity-sub",
                        if !category.is_empty() {
                            "{category} · "
                        }
                        if !group.district.is_empty() {
                            "{group.district} · "
                        }
                        for (zh, en, count) in &type_counts {
                            "{i18n::name(lang, zh, en)}×{count} "
                        }
                    }
                    span { class: "amenity-sub address", "{address}" }
                }
                span { class: "amenity-right",
                    if let Some(d) = dist {
                        span { class: "amenity-dist", "{d}" }
                    }
                    span { class: if open { "amenity-chev open" } else { "amenity-chev" },
                        AssetMaskIcon { src: asset!("/assets/icons/chevron-down.svg").to_string() }
                    }
                }
            }
            div { class: if open { "amenity-detail open" } else { "amenity-detail" },
                div { class: "amenity-detail-in",
                    dl { class: "amenity-fields",
                        FieldRow { label: "地址 Address", value: both(lang, &group.address.zh, &group.address.en) }
                        if !group.description.zh.is_empty() || !group.description.en.is_empty() {
                            FieldRow { label: "詳細位置 Exact location", value: both(lang, &group.description.zh, &group.description.en) }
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
                                    FieldRow { label: "地區 District", value: (parts.join(" · "), String::new()) }
                                }
                            }
                        }
                        if !group.shareholder.is_empty() {
                            FieldRow { label: "營運機構 Operator", value: (group.shareholder.clone(), String::new()) }
                        }
                        if group.number_of_toilets > 0 {
                            FieldRow { label: "廁所數量 Toilets", value: (format!("{}", group.number_of_toilets), String::new()) }
                        }
                        if !type_counts.is_empty() {
                            FieldRow { label: "廁所類型 Types", value: (
                                type_counts.iter()
                                    .map(|(zh, en, count)| format!("{}×{}", i18n::name(lang, zh, en), count))
                                    .collect::<Vec<_>>()
                                    .join(" · "),
                                String::new(),
                            ) }
                        }
                        {
                            let status = if group.status == "published" {
                                i18n::name(lang, "已刊登", "Published").to_owned()
                            } else {
                                group.status.clone()
                            };
                            rsx! {
                                if !status.is_empty() {
                                    FieldRow { label: "狀態 Status", value: (status, String::new()) }
                                }
                            }
                        }
                        FieldRow { label: "評分 Rating", value: (
                            i18n::rating_overall(lang, &star(group.rating), &star(group.facilities_rating), &star(group.comfort_rating), &star(group.cleanliness_rating)),
                            String::new(),
                        ) }
                    }
                    button {
                        class: "amenity-map-btn",
                        onclick: move |_| on_map.call(()),
                        "{text(lang, Text::ShowOnMap)}"
                    }
                    for toilet in &group.toilets {
                        ToiletCard { toilet: toilet.clone(), lang }
                    }
                    if !photos.is_empty() {
                        div { class: "amenity-photos",
                            for (i, url) in photos.iter().enumerate() {
                                img {
                                    key: "p{i}",
                                    src: "{url}",
                                    loading: "lazy",
                                    alt: "",
                                }
                            }
                        }
                    }
                    if !group.updated_at.is_empty() {
                        div { class: "amenity-updated", "{i18n::updated_at(lang, &group.updated_at)}" }
                    }
                }
            }
        }
    }
}

#[component]
fn ToiletCard(toilet: Toilet, lang: Lang) -> Element {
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
        div { class: "amenity-toilet",
            div { class: "amenity-toilet-head",
                strong { "{name}" }
                if !kind.is_empty() {
                    span { class: "amenity-chip", "{kind}" }
                }
                if toilet.rating.overall > 0.0 {
                    span { class: "amenity-chip rating", "{star(toilet.rating.overall)}" }
                }
            }
            dl { class: "amenity-fields",
                if !toilet.description.zh.is_empty() || !toilet.description.en.is_empty() {
                    FieldRow { label: "詳細位置 Exact location", value: both(lang, &toilet.description.zh, &toilet.description.en) }
                }
                if !hours.is_empty() {
                    FieldRow { label: "開放時間 Hours", value: (hours, String::new()) }
                }
                if !toilet.phone.is_empty() {
                    FieldRow { label: "電話 Phone", value: (toilet.phone.clone(), String::new()) }
                }
                if !counts.is_empty() {
                    FieldRow { label: "數量 Counts", value: (counts.join(" · "), String::new()) }
                }
                if let Some(mins) = toilet.waiting_time {
                    FieldRow { label: "等候時間 Waiting", value: (i18n::waiting_minutes(lang, &mins.to_string()), String::new()) }
                }
                if toilet.rating.facilities > 0.0 || toilet.rating.comfort > 0.0 || toilet.rating.cleanliness > 0.0 {
                    FieldRow { label: "評分 Rating", value: (
                        i18n::rating_detail(lang,
                            &star(toilet.rating.facilities),
                            &star(toilet.rating.comfort),
                            &star(toilet.rating.cleanliness)),
                        String::new(),
                    ) }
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
        }
    }
}

#[component]
fn FountainRow(
    fountain: Fountain,
    lang: Lang,
    dist: Option<String>,
    open: bool,
    on_toggle: EventHandler<()>,
    on_map: EventHandler<()>,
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
        div { class: "amenity-item",
            button {
                class: "amenity-row",
                onclick: move |_| on_toggle.call(()),
                span { class: "amenity-badge water",
                    {water_glyph()}
                }
                span { class: "amenity-main",
                    span { class: "amenity-name-line",
                        strong { "{name}" }
                        if fountain.featured == "2" {
                            span { class: "amenity-rating", "{text(lang, Text::Featured)}" }
                        }
                    }
                    span { class: "amenity-sub",
                        if !venue.is_empty() {
                            "{venue} · "
                        }
                        if !charges.is_empty() {
                            "{charges} · "
                        }
                        for t in &temps {
                            "{t} "
                        }
                    }
                    span { class: "amenity-sub address", "{address}" }
                }
                span { class: "amenity-right",
                    if let Some(d) = dist {
                        span { class: "amenity-dist", "{d}" }
                    }
                    span { class: if open { "amenity-chev open" } else { "amenity-chev" },
                        AssetMaskIcon { src: asset!("/assets/icons/chevron-down.svg").to_string() }
                    }
                }
            }
            div { class: if open { "amenity-detail open" } else { "amenity-detail" },
                div { class: "amenity-detail-in",
                    dl { class: "amenity-fields",
                        FieldRow { label: "地址 Address", value: both(lang, &fountain.address_hk, &fountain.address_en) }
                        if !fountain.exact_location_hk.is_empty() || !fountain.exact_location_en.is_empty() {
                            FieldRow { label: "詳細位置 Exact location", value: both(lang, &fountain.exact_location_hk, &fountain.exact_location_en) }
                        }
                        if !fountain.description_hk.is_empty() || !fountain.description_en.is_empty() {
                            FieldRow { label: "描述 Description", value: both(lang, &fountain.description_hk, &fountain.description_en) }
                        }
                        if !fountain.management_hk.is_empty() || !fountain.management_en.is_empty() {
                            FieldRow { label: "管理 Management", value: both(lang, &fountain.management_hk, &fountain.management_en) }
                        }
                        if !fountain.charges_charge.is_empty() {
                            FieldRow { label: "收費詳情 Charges", value: (fountain.charges_charge.clone(), String::new()) }
                        }
                        if !temps.is_empty() {
                            FieldRow { label: "水溫 Water temperature", value: (temps.join(" "), String::new()) }
                        }
                        if !fountain.area.is_empty() {
                            FieldRow { label: "地區 Area", value: (fountain.area.clone(), String::new()) }
                        }
                        if fountain.is_pending == "2" {
                            FieldRow { label: "狀態 Status", value: (i18n::pending_verification(lang), String::new()) }
                        }
                        if !fountain.lat_lng.is_empty() {
                            FieldRow { label: "座標 Coordinates", value: (fountain.lat_lng.clone(), String::new()) }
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
                    button {
                        class: "amenity-map-btn",
                        onclick: move |_| on_map.call(()),
                        "{text(lang, Text::ShowOnMap)}"
                    }
                    if !photos.is_empty() {
                        div { class: "amenity-photos",
                            for (i, url) in photos.iter().enumerate() {
                                img {
                                    key: "p{i}",
                                    src: "{url}",
                                    loading: "lazy",
                                    alt: "",
                                }
                            }
                        }
                    }
                    if !fountain.last_update.is_empty() {
                        div { class: "amenity-updated", "{i18n::updated_at(lang, &fountain.last_update)}" }
                    }
                }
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
