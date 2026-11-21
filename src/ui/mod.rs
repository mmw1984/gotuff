use std::time::Duration;

use dioxus::core::Task;
use dioxus::prelude::*;
use futures::future::join_all;

use crate::{
    api::{self, ctb, gmb, kmb, lrt, mtr},
    store::{self, Favourite},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Bus,
    Minibus,
    Mtr,
    Lrt,
    Favourites,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Company {
    Kmb,
    Ctb,
}

#[derive(Clone, PartialEq, Eq)]
struct BusRoute {
    route: String,
    company: Company,
    direction: String,
    service_type: String,
    origin: String,
    destination: String,
}

#[derive(Clone, PartialEq, Eq)]
struct GmbRouteChoice {
    summary: gmb::RouteSummary,
    direction: gmb::Direction,
    description_tc: String,
    show_variant: bool,
}

async fn gmb_route_choices(region: &str, route_code: &str) -> Result<Vec<GmbRouteChoice>, String> {
    let variants = gmb::route(region, route_code).await?;
    let show_variant = variants.len() > 1;
    Ok(variants
        .into_iter()
        .flat_map(|variant| {
            let summary = gmb::RouteSummary {
                route_code: variant.route_code,
                route_id: variant.route_id,
                region: region.to_owned(),
            };
            let description_tc = variant.description_tc.trim().to_owned();
            variant
                .directions
                .into_iter()
                .map(move |direction| GmbRouteChoice {
                    summary: summary.clone(),
                    direction,
                    description_tc: description_tc.clone(),
                    show_variant,
                })
        })
        .collect())
}

#[component]
pub fn App() -> Element {
    let mut tab = use_signal(|| Tab::Bus);
    let mut bus_detail = use_signal(|| None::<BusRoute>);
    let available_kmb_routes = use_signal(Vec::<BusRoute>::new);
    let mut favourites = use_signal(Vec::<Favourite>::new);

    use_effect(move || {
        spawn(async move {
            favourites.set(store::load().await);
        });
    });

    let detail = bus_detail();
    let active_tab = tab();
    rsx! {
        document::Link { rel: "stylesheet", href: asset!("/assets/main.css") }
        main { class: "app-shell",
            header { class: "topbar",
                if detail.is_some() {
                    button { class: "back-button", aria_label: "返回", onclick: move |_| bus_detail.set(None), "‹" }
                } else {
                    div { class: "brand-mark", "行" }
                }
                div { class: "brand-copy",
                    strong { "港行 HK Transit" }
                    span { "香港實時交通" }
                }
                div { class: "live-pill", span { class: "live-dot" } "即時" }
            }
            if let Some(route) = detail {
                BusDetail { route, favourites, available_kmb_routes: available_kmb_routes() }
            } else {
                section { class: "page-content",
                    match active_tab {
                        Tab::Bus => rsx! { BusTab { on_open: move |route| bus_detail.set(Some(route)), available_kmb_routes } },
                        Tab::Minibus => rsx! { MinibusTab { favourites } },
                        Tab::Mtr => rsx! { MtrTab { favourites } },
                        Tab::Lrt => rsx! { LrtTab { favourites } },
                        Tab::Favourites => rsx! { FavouritesTab { favourites } },
                    }
                }
                nav { class: "tabbar",
                    TabButton { label: "巴士", icon: "▰", selected: active_tab == Tab::Bus, onclick: move |_| tab.set(Tab::Bus) }
                    TabButton { label: "小巴", icon: "▱", selected: active_tab == Tab::Minibus, onclick: move |_| tab.set(Tab::Minibus) }
                    TabButton { label: "港鐵", icon: "▥", selected: active_tab == Tab::Mtr, onclick: move |_| tab.set(Tab::Mtr) }
                    TabButton { label: "輕鐵", icon: "▤", selected: active_tab == Tab::Lrt, onclick: move |_| tab.set(Tab::Lrt) }
                    TabButton { label: "收藏", icon: "☆", selected: active_tab == Tab::Favourites, onclick: move |_| tab.set(Tab::Favourites) }
                }
            }
        }
    }
}

#[component]
fn TabButton(
    label: &'static str,
    icon: &'static str,
    selected: bool,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        button { class: if selected { "tab active" } else { "tab" }, onclick: move |event| onclick.call(event),
            span { class: "tab-icon", "{icon}" }
            span { "{label}" }
        }
    }
}

#[component]
fn BusTab(
    on_open: EventHandler<BusRoute>,
    mut available_kmb_routes: Signal<Vec<BusRoute>>,
) -> Element {
    let mut search = use_signal(String::new);
    let mut routes = use_signal(|| None::<Result<Vec<BusRoute>, String>>);
    let mut retry = use_signal(|| 0_u32);
    use_effect(move || {
        let _attempt = retry();
        spawn(async move {
            let (kmb_result, ctb_result) = futures::join!(kmb::routes(), ctb::routes());
            let mut merged = Vec::new();
            let mut all_kmb_routes = Vec::new();
            if let Ok(routes) = &kmb_result {
                all_kmb_routes.extend(routes.iter().map(|route| BusRoute {
                    route: route.route.clone(),
                    company: Company::Kmb,
                    direction: route.bound.clone(),
                    service_type: route.service_type.clone(),
                    origin: route.orig_tc.clone(),
                    destination: route.dest_tc.clone(),
                }));
                merged.extend(
                    kmb::preferred_routes(routes)
                        .into_iter()
                        .map(|route| BusRoute {
                            route: route.route.clone(),
                            company: Company::Kmb,
                            direction: route.bound.clone(),
                            service_type: route.service_type.clone(),
                            origin: route.orig_tc.clone(),
                            destination: route.dest_tc.clone(),
                        }),
                );
            }
            available_kmb_routes.set(all_kmb_routes);
            if let Ok(routes) = &ctb_result {
                let mut seen = std::collections::HashSet::new();
                merged.extend(
                    routes
                        .iter()
                        .filter(|route| seen.insert(route.route.clone()))
                        .map(|route| BusRoute {
                            route: route.route.clone(),
                            company: Company::Ctb,
                            direction: "outbound".to_owned(),
                            service_type: String::new(),
                            origin: route.orig_tc.clone(),
                            destination: route.dest_tc.clone(),
                        }),
                );
            }
            merged.sort_by(|a, b| {
                a.route
                    .cmp(&b.route)
                    .then_with(|| match (a.company, b.company) {
                        (Company::Kmb, Company::Ctb) => std::cmp::Ordering::Less,
                        (Company::Ctb, Company::Kmb) => std::cmp::Ordering::Greater,
                        _ => std::cmp::Ordering::Equal,
                    })
            });
            if merged.is_empty() {
                let message = kmb_result
                    .err()
                    .or_else(|| ctb_result.err())
                    .unwrap_or_else(|| "暫時未有資料".to_owned());
                routes.set(Some(Err(message)));
            } else {
                routes.set(Some(Ok(merged)));
            }
        });
    });

    let query = search().trim().to_lowercase();
    let route_data = routes();
    let matching = match &route_data {
        Some(Ok(routes)) => routes
            .iter()
            .filter(|route| {
                query.is_empty()
                    || route.route.to_lowercase().starts_with(&query)
                    || route.destination.to_lowercase().contains(&query)
                    || route.origin.to_lowercase().contains(&query)
            })
            .cloned()
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let match_count = matching.len();
    let filtered = matching.into_iter().take(70).collect::<Vec<_>>();
    let keys = [
        "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "A", "B", "C", "E", "K", "M", "N", "P",
        "R", "S", "T", "X",
    ];
    let keypad = keys
        .iter()
        .map(|key| {
            let enabled = match &route_data {
                Some(Ok(routes)) => routes.iter().any(|route| {
                    route
                        .route
                        .to_lowercase()
                        .starts_with(&format!("{query}{}", key.to_lowercase()))
                }),
                _ => false,
            };
            ((*key).to_owned(), enabled)
        })
        .collect::<Vec<_>>();
    rsx! {
        section { class: "section-heading",
            div {
                p { class: "eyebrow", "即時路線搜尋" }
                h1 { "巴士" }
            }
            span { class: "section-count", "九巴 · 城巴" }
        }
        label { class: "search-box",
            span { class: "search-icon", "⌕" }
            input { value: "{search}", placeholder: "搜尋路線或目的地", oninput: move |event| search.set(event.value()) }
            if !search().is_empty() {
                button { class: "clear-search", onclick: move |_| search.set(String::new()), "×" }
            }
        }
        div { class: "keypad",
            for key in keypad {
                KeyButton { label: key.0, enabled: key.1, search }
            }
            button { class: "key key-action", onclick: move |_| search.with_mut(|value| { value.pop(); }), "⌫" }
            button { class: "key key-action", onclick: move |_| search.set(String::new()), "清除" }
        }
        match route_data {
            None => rsx! { Loading {} },
            Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| retry.with_mut(|attempt| *attempt += 1) } },
            Some(Ok(_)) if filtered.is_empty() => rsx! { EmptyState { message: "搵唔到符合嘅路線" } },
            Some(Ok(_)) => rsx! {
                div { class: "list-label", "路線", span { "{match_count} 條" } }
                div { class: "route-list",
                    for route in filtered {
                        BusRouteCard { route, on_open }
                    }
                }
            }
        }
    }
}

#[component]
fn KeyButton(label: String, enabled: bool, mut search: Signal<String>) -> Element {
    let key_value = label.clone();
    rsx! {
        button {
            class: if enabled { "key" } else { "key disabled" },
            disabled: !enabled,
            onclick: move |_| search.with_mut(|value| value.push_str(&key_value)),
            "{label}"
        }
    }
}

#[component]
fn BusRouteCard(route: BusRoute, on_open: EventHandler<BusRoute>) -> Element {
    let route_click = route.clone();
    rsx! {
        button { class: "route-card", onclick: move |_| on_open.call(route_click.clone()),
            div { class: "route-number", "{route.route}" }
            div { class: "route-copy",
                div { class: "route-dest", "往 {route.destination}" }
                div { class: "route-origin", "由 {route.origin}" }
            }
            span { class: if route.company == Company::Kmb { "company-badge kmb" } else { "company-badge ctb" },
                if route.company == Company::Kmb { "九巴" } else { "城巴" }
            }
            span { class: "card-arrow", "›" }
        }
    }
}

#[component]
fn BusDetail(
    route: BusRoute,
    favourites: Signal<Vec<Favourite>>,
    available_kmb_routes: Vec<BusRoute>,
) -> Element {
    let mut active_route = use_signal(|| route.clone());
    let mut stops = use_signal(|| None::<Result<Vec<kmb::Stop>, String>>);
    let mut stops_retry = use_signal(|| 0_u32);
    let mut expanded = use_signal(|| None::<String>);
    let mut etas = use_signal(|| None::<Result<Vec<api::EtaView>, String>>);
    let mut refresh = use_signal(|| 0_u64);
    let mut refresh_task = use_signal(|| None::<Task>);

    let current_route = active_route();
    let opposite_bound = if current_route.direction == "O" {
        "I"
    } else {
        "O"
    };
    let can_swap = current_route.company == Company::Ctb
        || available_kmb_routes.iter().any(|candidate| {
            candidate.company == Company::Kmb
                && candidate.route == current_route.route
                && candidate.service_type == current_route.service_type
                && candidate.direction == opposite_bound
        });
    let routes_for_swap = available_kmb_routes.clone();
    use_effect(move || {
        let route = active_route();
        let _attempt = stops_retry();
        stops.set(None);
        expanded.set(None);
        spawn(async move {
            let result = match route.company {
                Company::Kmb => {
                    kmb::route_stops(&route.route, &route.direction, &route.service_type)
                        .await
                        .map(|mut items| {
                            items.sort_by_key(|stop| stop.seq);
                            items
                        })
                }
                Company::Ctb => {
                    ctb::route_stops(&route.route, &route.direction)
                        .await
                        .map(|items| {
                            items
                                .into_iter()
                                .map(|stop| kmb::Stop {
                                    stop: stop.stop,
                                    name_tc: stop.name_tc,
                                    name_en: stop.name_en,
                                    seq: stop.seq,
                                })
                                .collect()
                        })
                }
            };
            let result = match result {
                Ok(mut items) => {
                    let names = join_all(
                        items
                            .iter()
                            .enumerate()
                            .filter(|(_, stop)| stop.name_tc.is_empty())
                            .map(|(index, stop)| {
                                let id = stop.stop.clone();
                                async move {
                                    let named = if matches!(route.company, Company::Kmb) {
                                        kmb::stop(&id).await.ok()
                                    } else {
                                        ctb::stop(&id).await.ok().map(|stop| kmb::Stop {
                                            stop: stop.stop,
                                            name_tc: stop.name_tc,
                                            name_en: stop.name_en,
                                            seq: stop.seq,
                                        })
                                    };
                                    (index, named)
                                }
                            }),
                    )
                    .await;
                    for (index, named) in names {
                        if let Some(named) = named {
                            items[index].name_tc = named.name_tc;
                            items[index].name_en = named.name_en;
                        }
                    }
                    Ok(items)
                }
                Err(error) => Err(error),
            };
            stops.set(Some(result));
        });
    });

    let expanded_stop = expanded();
    let revision = refresh();
    use_effect(move || {
        let route = active_route();
        let selected = expanded();
        let _revision = refresh();
        etas.set(None);
        if let Some(stop_id) = selected.clone() {
            spawn(async move {
                let selected_stop = match stops() {
                    Some(Ok(items)) => items.into_iter().find(|stop| stop.stop == stop_id),
                    _ => None,
                };
                let Some(stop) = selected_stop else {
                    etas.set(Some(Err("暫時未有資料".to_owned())));
                    return;
                };
                let result = match route.company {
                    Company::Kmb => kmb::stop_eta(&stop.stop, &route.route, &route.service_type)
                        .await
                        .map(|items| {
                            api::filter_direction(items, &route.direction, |eta| eta.dir.as_deref())
                                .into_iter()
                                .filter_map(|eta| {
                                    eta.eta.map(|time| (time, eta.rmk_tc.unwrap_or_default()))
                                })
                                .take(3)
                                .collect()
                        }),
                    Company::Ctb => ctb::etas(&stop.stop, &route.route).await.map(|items| {
                        api::filter_direction(items, &route.direction, |eta| eta.dir.as_deref())
                            .into_iter()
                            .filter_map(|eta| {
                                eta.eta.map(|time| (time, eta.rmk_tc.unwrap_or_default()))
                            })
                            .take(3)
                            .collect()
                    }),
                };
                etas.set(Some(result));
            });
        }
    });
    use_effect(move || {
        let selected = expanded();
        refresh_task.with_mut(|task| {
            if let Some(task) = task.take() {
                task.cancel();
            }
        });
        if selected.is_some() {
            let task = spawn(async move {
                loop {
                    futures_timer::Delay::new(Duration::from_secs(30)).await;
                    refresh.with_mut(|tick| *tick += 1);
                }
            });
            refresh_task.set(Some(task));
        }
    });

    let current_eta = etas();
    let stop_data = stops();
    let favourite_values = favourites();
    rsx! {
        section { class: "detail-heading",
            div { class: "detail-route-number", "{current_route.route}" }
            div { class: "detail-route-copy",
                p { class: "eyebrow", if current_route.company == Company::Kmb { "九巴 · 實時到站" } else { "城巴 · 實時到站" } }
                h1 { "往 {current_route.destination}" }
                span { "由 {current_route.origin}" }
            }
            if can_swap {
                button { class: "swap-button", aria_label: "轉換方向",
                onclick: move |_| {
                    active_route.with_mut(|value| {
                        if value.company == Company::Kmb {
                            let opposite = if value.direction == "O" { "I" } else { "O" };
                            let exists = routes_for_swap.iter().any(|candidate| {
                                candidate.company == Company::Kmb
                                    && candidate.route == value.route
                                    && candidate.service_type == value.service_type
                                    && candidate.direction == opposite
                            });
                            if !exists {
                                return;
                            }
                            value.direction = opposite.to_owned();
                        } else {
                            value.direction = if value.direction == "outbound" { "inbound" } else { "outbound" }.to_owned();
                        }
                        std::mem::swap(&mut value.origin, &mut value.destination);
                    });
                }, "⇄"
                }
            }
        }
        if revision > 0 {
            div { class: "refresh-note", "每 30 秒更新 · 已更新" }
        } else {
            div { class: "refresh-note", "撳選車站查看到站時間" }
        }
        match stop_data {
            None => rsx! { Loading {} },
            Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| stops_retry.with_mut(|attempt| *attempt += 1) } },
            Some(Ok(items)) if items.is_empty() => rsx! { EmptyState { message: "暫時未有車站資料" } },
            Some(Ok(items)) => rsx! {
                div { class: "stop-list",
                    for stop in items {
                        BusStopCard {
                            stop,
                            route: current_route.clone(),
                            selected_stop: expanded_stop.clone(),
                            expanded,
                            favourites,
                            favourite_values: favourite_values.clone(),
                            etas: current_eta.clone(),
                            refresh,
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn BusStopCard(
    stop: kmb::Stop,
    route: BusRoute,
    selected_stop: Option<String>,
    mut expanded: Signal<Option<String>>,
    mut favourites: Signal<Vec<Favourite>>,
    favourite_values: Vec<Favourite>,
    etas: Option<Result<Vec<api::EtaView>, String>>,
    mut refresh: Signal<u64>,
) -> Element {
    let is_expanded = selected_stop.as_deref() == Some(stop.stop.as_str());
    let stop_for_expand = stop.clone();
    let favorite = Favourite::Bus {
        route: route.route.clone(),
        company: if route.company == Company::Kmb {
            "KMB"
        } else {
            "CTB"
        }
        .to_owned(),
        direction: route.direction.clone(),
        service_type: route.service_type.clone(),
        stop_id: stop.stop.clone(),
        stop_name: stop.name_tc.clone(),
    };
    let is_favourite = store::contains(&favourite_values, &favorite);
    rsx! {
        article { class: if is_expanded { "stop-card expanded" } else { "stop-card" },
            button { class: "stop-main",
                onclick: move |_| {
                    if is_expanded { expanded.set(None); }
                    else { expanded.set(Some(stop_for_expand.stop.clone())); }
                },
                span { class: "stop-seq", "{stop.seq}" }
                span { class: "stop-name",
                    strong { "{stop.name_tc}" }
                    if !stop.name_en.is_empty() { span { "{stop.name_en}" } }
                }
                span { class: "stop-chevron", if is_expanded { "⌃" } else { "⌄" } }
            }
            if is_expanded {
                div { class: "eta-panel",
                    button { class: if is_favourite { "star-button saved" } else { "star-button" },
                        onclick: move |_| {
                            favourites.with_mut(|items| {
                                if let Some(index) = items.iter().position(|item| item == &favorite) {
                                    items.remove(index);
                                } else {
                                    items.push(favorite.clone());
                                }
                                store::save(items);
                            });
                        },
                        if is_favourite { "★ 已收藏" } else { "☆ 收藏車站" }
                    }
                    match etas {
                        None => rsx! { Loading {} },
                        Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| refresh.with_mut(|tick| *tick += 1) } },
                        Some(Ok(values)) if values.is_empty() => rsx! { EmptyState { message: "暫時未有到站資料" } },
                        Some(Ok(values)) => rsx! {
                            div { class: "eta-list",
                                for value in values {
                                    EtaRow { label: api::eta_label(Some(&value.0)), remark: value.1 }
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
fn EtaRow(label: String, remark: String) -> Element {
    rsx! {
        div { class: "eta-row",
            span { class: "eta-index", "•" }
            strong { class: "eta-time", "{label}" }
            if !remark.is_empty() { span { class: "eta-remark", "{remark}" } }
        }
    }
}

#[component]
fn MinibusTab(favourites: Signal<Vec<Favourite>>) -> Element {
    let mut region = use_signal(|| "HKI".to_owned());
    let mut search = use_signal(String::new);
    let mut routes = use_signal(|| None::<Result<Vec<gmb::RouteSummary>, String>>);
    let mut routes_retry = use_signal(|| 0_u32);
    let mut selected = use_signal(|| None::<(gmb::RouteSummary, gmb::Direction)>);
    let mut route_choice_code = use_signal(|| None::<String>);
    let mut route_choices = use_signal(|| None::<Result<Vec<GmbRouteChoice>, String>>);
    let mut route_retry = use_signal(|| 0_u32);
    let mut stops = use_signal(|| None::<Result<Vec<gmb::Stop>, String>>);
    let mut stops_retry = use_signal(|| 0_u32);
    let mut expanded = use_signal(|| None::<String>);
    let mut etas = use_signal(|| None::<Result<Vec<gmb::Eta>, String>>);
    let mut eta_retry = use_signal(|| 0_u32);
    let mut refresh_task = use_signal(|| None::<Task>);

    use_effect(move || {
        let current_region = region();
        let _attempt = routes_retry();
        routes.set(None);
        selected.set(None);
        route_choice_code.set(None);
        route_choices.set(None);
        spawn(async move {
            routes.set(Some(gmb::routes(&current_region).await));
        });
    });
    use_effect(move || {
        let current_region = region();
        let code = route_choice_code();
        let _attempt = route_retry();
        route_choices.set(None);
        if let Some(code) = code {
            spawn(async move {
                route_choices.set(Some(gmb_route_choices(&current_region, &code).await));
            });
        }
    });
    let selected_route = selected();
    use_effect(move || {
        let active = selected();
        if let Some((route, direction)) = active {
            let _attempt = stops_retry();
            stops.set(None);
            expanded.set(None);
            let route_id = route.route_id;
            let route_seq = direction.route_seq;
            spawn(async move {
                stops.set(Some(gmb::route_stops(&route_id, &route_seq).await));
            });
        }
    });
    let selected_stop = expanded();
    use_effect(move || {
        let active = selected();
        let stop_seq = expanded();
        let _attempt = eta_retry();
        etas.set(None);
        if let (Some((route, direction)), Some(stop_seq)) = (active, stop_seq) {
            spawn(async move {
                etas.set(Some(
                    gmb::eta(&route.route_id, &direction.route_seq, &stop_seq).await,
                ));
            });
        }
    });
    use_effect(move || {
        let selected = expanded();
        refresh_task.with_mut(|task| {
            if let Some(task) = task.take() {
                task.cancel();
            }
        });
        if selected.is_some() {
            let task = spawn(async move {
                loop {
                    futures_timer::Delay::new(Duration::from_secs(30)).await;
                    eta_retry.with_mut(|attempt| *attempt += 1);
                }
            });
            refresh_task.set(Some(task));
        }
    });

    let matching = match routes() {
        Some(Ok(items)) => {
            let query = search().to_lowercase();
            items
                .into_iter()
                .filter(|item| item.route_code.to_lowercase().contains(&query))
                .collect::<Vec<_>>()
        }
        _ => Vec::new(),
    };
    let match_count = matching.len();
    let filtered = matching.into_iter().take(100).collect::<Vec<_>>();
    let region_name = match region().as_str() {
        "HKI" => "港島",
        "KLN" => "九龍",
        _ => "新界",
    };
    rsx! {
        section { class: "section-heading",
            div { p { class: "eyebrow", "地區專線" } h1 { "小巴" } }
            span { class: "section-count", "{region_name}" }
        }
        div { class: "chip-row",
            RegionChip { label: "港島", active: region() == "HKI", onclick: move |_| { region.set("HKI".to_owned()); search.set(String::new()); } }
            RegionChip { label: "九龍", active: region() == "KLN", onclick: move |_| { region.set("KLN".to_owned()); search.set(String::new()); } }
            RegionChip { label: "新界", active: region() == "NT", onclick: move |_| { region.set("NT".to_owned()); search.set(String::new()); } }
        }
        label { class: "search-box",
            span { class: "search-icon", "⌕" }
            input { value: "{search}", placeholder: "搜尋小巴路線", oninput: move |event| search.set(event.value()) }
        }
        if let Some((route, direction)) = selected_route {
            section { class: "subview-heading",
                button { class: "text-back", onclick: move |_| selected.set(None), "‹ 方向選擇" }
                h2 { "小巴 {route.route_code}" }
                p { "{direction.orig_tc}　→　{direction.dest_tc}" }
            }
            match stops() {
                None => rsx! { Loading {} },
                Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| stops_retry.with_mut(|attempt| *attempt += 1) } },
                Some(Ok(items)) => rsx! {
                    div { class: "stop-list",
                        for stop in items {
                            GmbStopCard {
                                stop,
                                route: route.clone(),
                                direction: direction.clone(),
                                selected_stop: selected_stop.clone(),
                                expanded,
                                favourites,
                                favourite_values: favourites(),
                                etas: etas(),
                                eta_retry,
                            }
                        }
                    }
                }
            }
        } else if let Some(route_code) = route_choice_code() {
            section { class: "subview-heading",
                button { class: "text-back", onclick: move |_| {
                    route_choice_code.set(None);
                    route_choices.set(None);
                }, "‹ 路線列表" }
                h2 { "小巴 {route_code}" }
                p { "選擇班次及方向" }
            }
            match route_choices() {
                None => rsx! { Loading {} },
                Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| route_retry.with_mut(|attempt| *attempt += 1) } },
                Some(Ok(choices)) if choices.is_empty() => rsx! { EmptyState { message: "暫時未有路線方向" } },
                Some(Ok(choices)) => rsx! {
                    div { class: "route-list",
                        for choice in choices {
                            GmbDirectionCard {
                                key: "{choice.summary.route_id}-{choice.direction.route_seq}",
                                choice,
                                selected,
                            }
                        }
                    }
                }
            }
        } else {
            match routes() {
                None => rsx! { Loading {} },
                Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| routes_retry.with_mut(|attempt| *attempt += 1) } },
                Some(Ok(_)) if filtered.is_empty() => rsx! { EmptyState { message: "暫時未有小巴路線" } },
                Some(Ok(_)) => rsx! {
                    div { class: "list-label", "路線", span { "{match_count} 條" } }
                    div { class: "route-list",
                        for route in filtered {
                            GmbRouteCard { route, route_choice_code }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn GmbRouteCard(
    route: gmb::RouteSummary,
    mut route_choice_code: Signal<Option<String>>,
) -> Element {
    let code = route.route_code.clone();
    rsx! {
        button { class: "route-card", onclick: move |_| route_choice_code.set(Some(code.clone())),
            div { class: "route-number small-route-number", "{route.route_code}" }
            div { class: "route-copy", div { class: "route-dest", "公共小巴" }, div { class: "route-origin", "{route.region}" } }
            span { class: "card-arrow", "›" }
        }
    }
}

#[component]
fn GmbDirectionCard(
    choice: GmbRouteChoice,
    mut selected: Signal<Option<(gmb::RouteSummary, gmb::Direction)>>,
) -> Element {
    let summary = choice.summary.clone();
    let direction = choice.direction.clone();
    rsx! {
        button { class: "route-card", onclick: move |_| selected.set(Some((summary.clone(), direction.clone()))),
            div { class: "route-number small-route-number", "{choice.summary.route_code}" }
            div { class: "route-copy",
                div { class: "route-dest", "{choice.direction.orig_tc} → {choice.direction.dest_tc}" }
                if choice.show_variant {
                    div { class: "route-origin", "{choice.description_tc}" }
                } else {
                    div { class: "route-origin", "方向 {choice.direction.route_seq}" }
                }
            }
            span { class: "card-arrow", "›" }
        }
    }
}

#[component]
fn GmbStopCard(
    stop: gmb::Stop,
    route: gmb::RouteSummary,
    direction: gmb::Direction,
    selected_stop: Option<String>,
    mut expanded: Signal<Option<String>>,
    mut favourites: Signal<Vec<Favourite>>,
    favourite_values: Vec<Favourite>,
    etas: Option<Result<Vec<gmb::Eta>, String>>,
    mut eta_retry: Signal<u32>,
) -> Element {
    let is_expanded = selected_stop.as_deref() == Some(stop.stop_seq.as_str());
    let stop_seq = stop.stop_seq.clone();
    let favourite = Favourite::Minibus {
        route_id: route.route_id.clone(),
        route_code: route.route_code.clone(),
        route_seq: direction.route_seq.clone(),
        stop_seq: stop.stop_seq.clone(),
        stop_id: stop.stop_id.clone(),
        stop_name: stop.name_tc.clone(),
    };
    let is_saved = store::contains(&favourite_values, &favourite);
    rsx! {
        article { class: if is_expanded { "stop-card expanded" } else { "stop-card" },
            button { class: "stop-main", onclick: move |_| {
                if is_expanded { expanded.set(None); } else { expanded.set(Some(stop_seq.clone())); }
            },
                span { class: "stop-seq", "{stop.stop_seq}" }
                span { class: "stop-name", strong { "{stop.name_tc}" }, span { "{stop.name_en}" } }
                span { class: "stop-chevron", if is_expanded { "⌃" } else { "⌄" } }
            }
            if is_expanded {
                div { class: "eta-panel",
                    button { class: if is_saved { "star-button saved" } else { "star-button" }, onclick: move |_| {
                        favourites.with_mut(|items| {
                            if let Some(index) = items.iter().position(|item| item == &favourite) { items.remove(index); }
                            else { items.push(favourite.clone()); }
                            store::save(items);
                        });
                    }, if is_saved { "★ 已收藏" } else { "☆ 收藏車站" } }
                    match etas {
                        None => rsx! { Loading {} },
                        Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| eta_retry.with_mut(|attempt| *attempt += 1) } },
                        Some(Ok(items)) if items.is_empty() => rsx! { EmptyState { message: "暫時未有到站資料" } },
                        Some(Ok(items)) => rsx! {
                            div { class: "eta-list",
                                for item in items.into_iter().take(3) {
                                    EtaRow { label: api::eta_label(item.eta.as_deref()), remark: item.remarks_tc.unwrap_or_default() }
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
fn RegionChip(label: &'static str, active: bool, onclick: EventHandler<MouseEvent>) -> Element {
    rsx! { button { class: if active { "chip selected" } else { "chip" }, onclick: move |event| onclick.call(event), "{label}" } }
}

#[component]
fn MtrTab(mut favourites: Signal<Vec<Favourite>>) -> Element {
    let lines = use_memo(|| mtr::lines().unwrap_or_default());
    let selected_line = use_signal(|| "TKL".to_owned());
    let mut search = use_signal(String::new);
    let mut selected_station = use_signal(|| None::<mtr::Station>);
    let mut schedule = use_signal(|| None::<Result<mtr::Schedule, String>>);
    let mut schedule_retry = use_signal(|| 0_u32);
    let mut refresh = use_signal(|| 0_u64);
    use_effect(move || {
        spawn(async move {
            loop {
                futures_timer::Delay::new(Duration::from_secs(30)).await;
                refresh.with_mut(|tick| *tick += 1);
            }
        });
    });
    let active_line = lines()
        .into_iter()
        .find(|line| line.code == selected_line())
        .or_else(|| mtr::lines().ok()?.into_iter().next());
    use_effect(move || {
        let selected = selected_station();
        let line = selected_line();
        let _attempt = schedule_retry();
        let _revision = refresh();
        schedule.set(None);
        if let Some(station) = selected {
            spawn(async move {
                schedule.set(Some(mtr::schedule(&line, &station.code).await));
            });
        }
    });
    let chosen = selected_station();
    let schedule_data = schedule();
    let line_items = lines();
    let stations = active_line
        .as_ref()
        .map(|line| {
            let query = search().to_lowercase();
            line.stations
                .iter()
                .filter(|station| {
                    station.chinese.contains(&query)
                        || station.english.to_lowercase().contains(&query)
                })
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    rsx! {
        section { class: "section-heading", div { p { class: "eyebrow", "列車即時資訊" } h1 { "港鐵" } } span { class: "section-count", "港鐵公司" } }
        div { class: "line-list",
            for line in line_items {
                MtrLineChip { line, selected_line, selected_station }
            }
        }
        label { class: "search-box",
            span { class: "search-icon", "⌕" }
            input { value: "{search}", placeholder: "搜尋港鐵車站", oninput: move |event| search.set(event.value()) }
        }
        if let Some(station) = chosen {
            div { class: "subview-heading",
                button { class: "text-back", onclick: move |_| selected_station.set(None), "‹ 車站列表" }
                h2 { "{station.chinese}" }
                p { "{station.english} · {mtr::line_name(&selected_line())}" }
                button { class: "star-button", onclick: move |_| {
                    let fav = Favourite::Mtr { line: selected_line(), station: station.code.clone(), station_name: station.chinese.clone() };
                    favourites.with_mut(|items| { if !store::contains(items, &fav) { items.push(fav); store::save(items); } });
                }, "☆ 收藏車站" }
            }
            match schedule_data {
                None => rsx! { Loading {} },
                Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| schedule_retry.with_mut(|attempt| *attempt += 1) } },
                Some(Ok(data)) => rsx! {
                    div { class: "train-columns",
                        TrainDirection { title: "往市區", trains: data.up, all_lines: lines() }
                        TrainDirection { title: "往郊區", trains: data.down, all_lines: lines() }
                    }
                }
            }
        } else {
            div { class: "list-label", "{mtr::line_name(&selected_line())}車站", span { "{stations.len()} 個" } }
            div { class: "station-grid",
                for station in stations {
                    MtrStationCard { station, selected_station }
                }
            }
        }
    }
}

#[component]
fn TrainDirection(
    title: &'static str,
    trains: Vec<mtr::Train>,
    all_lines: Vec<mtr::Line>,
) -> Element {
    let rows = trains
        .into_iter()
        .take(4)
        .map(|train| {
            let destination = all_lines
                .iter()
                .flat_map(|line| line.stations.iter())
                .find(|station| station.code == train.dest)
                .map(|station| station.chinese.clone())
                .unwrap_or_else(|| train.dest.clone());
            (train, destination)
        })
        .collect::<Vec<_>>();
    rsx! {
        section { class: "train-direction",
            h3 { "{title}" }
            if rows.is_empty() {
                p { class: "muted-message", "暫時未有班次資料" }
            }
            for row in rows {
                TrainRow { train: row.0, destination: row.1 }
            }
        }
    }
}

#[component]
fn MtrLineChip(
    line: mtr::Line,
    mut selected_line: Signal<String>,
    mut selected_station: Signal<Option<mtr::Station>>,
) -> Element {
    let code = line.code.clone();
    rsx! {
        button { class: if selected_line() == code { "line-chip active" } else { "line-chip" },
            style: "border-color:{line.colour};--line-colour:{line.colour}",
            onclick: move |_| { selected_line.set(code.clone()); selected_station.set(None); },
            span { class: "line-dot" }
            "{line.name}"
        }
    }
}

#[component]
fn MtrStationCard(
    station: mtr::Station,
    mut selected_station: Signal<Option<mtr::Station>>,
) -> Element {
    let station_value = station.clone();
    rsx! {
        button { class: "station-card", onclick: move |_| selected_station.set(Some(station_value.clone())),
            strong { "{station.chinese}" }
            span { "{station.english}" }
            span { class: "card-arrow", "›" }
        }
    }
}

#[component]
fn TrainRow(train: mtr::Train, destination: String) -> Element {
    rsx! {
        div { class: "train-row",
            div { class: "train-time",
                strong { "{api::minutes_label(train.minutes())}" }
                span { "月台 {train.plat}" }
            }
            div { class: "train-destination", "往 {destination}" }
        }
    }
}

#[component]
fn LrtTab(mut favourites: Signal<Vec<Favourite>>) -> Element {
    let stations = use_memo(|| lrt::stations().unwrap_or_default());
    let mut search = use_signal(String::new);
    let mut selected = use_signal(|| None::<lrt::Station>);
    let mut schedule = use_signal(|| None::<Result<lrt::Schedule, String>>);
    let mut schedule_retry = use_signal(|| 0_u32);
    let mut refresh = use_signal(|| 0_u64);
    use_effect(move || {
        spawn(async move {
            loop {
                futures_timer::Delay::new(Duration::from_secs(30)).await;
                refresh.with_mut(|tick| *tick += 1);
            }
        });
    });
    use_effect(move || {
        let station = selected();
        let _attempt = schedule_retry();
        let _revision = refresh();
        schedule.set(None);
        if let Some(station) = station {
            spawn(async move {
                schedule.set(Some(lrt::schedule(&station.id).await));
            });
        }
    });
    let selected_station = selected();
    let data = schedule();
    let query = search().to_lowercase();
    let filtered = stations()
        .into_iter()
        .filter(|station| {
            station.chinese.contains(&query) || station.english.to_lowercase().contains(&query)
        })
        .collect::<Vec<_>>();
    rsx! {
        section { class: "section-heading", div { p { class: "eyebrow", "新界北西區" } h1 { "輕鐵" } } span { class: "section-count", "港鐵公司" } }
        label { class: "search-box",
            span { class: "search-icon", "⌕" }
            input { value: "{search}", placeholder: "搜尋輕鐵車站", oninput: move |event| search.set(event.value()) }
        }
        if let Some(station) = selected_station {
            div { class: "subview-heading",
                button { class: "text-back", onclick: move |_| selected.set(None), "‹ 車站列表" }
                h2 { "{station.chinese}" }
                p { "{station.english} · 輕鐵實時班次" }
                button { class: "star-button", onclick: move |_| {
                    let fav = Favourite::Lrt { station_id: station.id.clone(), station_name: station.chinese.clone() };
                    favourites.with_mut(|items| { if !store::contains(items, &fav) { items.push(fav); store::save(items); } });
                }, "☆ 收藏車站" }
            }
            match data {
                None => rsx! { Loading {} },
                Some(Err(error)) => rsx! { ErrorState { message: error, on_retry: move |_| schedule_retry.with_mut(|attempt| *attempt += 1) } },
                Some(Ok(schedule)) if schedule.platform_list.is_empty() => rsx! { EmptyState { message: "暫時未有班次資料" } },
                Some(Ok(schedule)) => rsx! {
                    for platform in schedule.platform_list {
                        LrtPlatform { platform }
                    }
                }
            }
        } else {
            div { class: "list-label", "車站", span { "{filtered.len()} 個" } }
            div { class: "station-grid",
                for station in filtered {
                    LrtStationCard { station, selected }
                }
            }
        }
    }
}

#[component]
fn LrtPlatform(platform: lrt::Platform) -> Element {
    rsx! {
        section { class: "train-direction",
            h3 { "月台 {platform.platform_id}" }
            if platform.route_list.is_empty() { p { class: "muted-message", "暫時未有班次資料" } }
            for route in platform.route_list {
                div { class: "train-row",
                    div { class: "lrt-route-no", "{route.route_no}" }
                    div { class: "train-destination", "往 {route.dest_ch}" }
                    strong { class: "eta-time", "{route.time_ch}" }
                    if !route.train_length.is_empty() { span { class: "eta-remark", "{route.train_length}" } }
                }
            }
        }
    }
}

#[component]
fn LrtStationCard(station: lrt::Station, mut selected: Signal<Option<lrt::Station>>) -> Element {
    let station_value = station.clone();
    rsx! {
        button { class: "station-card", onclick: move |_| selected.set(Some(station_value.clone())),
            strong { "{station.chinese}" }
            span { "{station.english}" }
            span { class: "card-arrow", "›" }
        }
    }
}

#[component]
fn FavouritesTab(favourites: Signal<Vec<Favourite>>) -> Element {
    let items = favourites()
        .into_iter()
        .map(|item| {
            let item_id = serde_json::to_string(&item).unwrap_or_default();
            (item_id, item)
        })
        .collect::<Vec<_>>();
    let mut refresh = use_signal(|| 0_u64);
    use_effect(move || {
        spawn(async move {
            loop {
                futures_timer::Delay::new(Duration::from_secs(30)).await;
                refresh.with_mut(|tick| *tick += 1);
            }
        });
    });
    let revision = refresh();
    if items.is_empty() {
        return rsx! {
            section { class: "section-heading", div { p { class: "eyebrow", "常用車站" } h1 { "收藏" } } }
            div { class: "empty-favourites",
                span { class: "empty-star", "☆" }
                h2 { "收藏你常用嘅車站" }
                p { "喺巴士、小巴、港鐵或輕鐵路線入面撳「收藏」，就可以喺呢度睇即時資訊。" }
            }
        };
    }
    rsx! {
        section { class: "section-heading", div { p { class: "eyebrow", "常用車站" } h1 { "收藏" } } span { class: "section-count", "{items.len()} 個車站" } }
        div { class: "route-list",
            for (item_id, item) in items {
                FavouriteCard { key: "{item_id}", item, favourites, revision }
            }
        }
    }
}

#[component]
fn FavouriteCard(
    item: Favourite,
    mut favourites: Signal<Vec<Favourite>>,
    revision: u64,
) -> Element {
    let mut result = use_signal(|| None::<Result<Vec<api::EtaView>, String>>);
    use_effect(use_reactive!(|item, revision| {
        let _revision = revision;
        let favourite = item.clone();
        spawn(async move {
            let value = match favourite {
                Favourite::Bus {
                    route,
                    company,
                    direction,
                    service_type,
                    stop_id,
                    ..
                } => {
                    if company == "KMB" {
                        kmb::stop_eta(&stop_id, &route, &service_type)
                            .await
                            .map(|items| {
                                api::filter_direction(items, &direction, |eta| eta.dir.as_deref())
                                    .into_iter()
                                    .filter_map(|eta| {
                                        eta.eta.map(|time| {
                                            (
                                                api::eta_label(Some(&time)),
                                                eta.rmk_tc.unwrap_or_default(),
                                            )
                                        })
                                    })
                                    .take(3)
                                    .collect()
                            })
                    } else {
                        ctb::etas(&stop_id, &route).await.map(|items| {
                            api::filter_direction(items, &direction, |eta| eta.dir.as_deref())
                                .into_iter()
                                .filter_map(|eta| {
                                    eta.eta.map(|time| {
                                        (
                                            api::eta_label(Some(&time)),
                                            eta.rmk_tc.unwrap_or_default(),
                                        )
                                    })
                                })
                                .take(3)
                                .collect()
                        })
                    }
                }
                Favourite::Minibus {
                    route_id,
                    route_seq,
                    stop_seq,
                    ..
                } => gmb::eta(&route_id, &route_seq, &stop_seq)
                    .await
                    .map(|items| {
                        items
                            .into_iter()
                            .filter_map(|eta| {
                                eta.eta.map(|time| {
                                    (
                                        api::eta_label(Some(&time)),
                                        eta.remarks_tc.unwrap_or_default(),
                                    )
                                })
                            })
                            .take(3)
                            .collect()
                    }),
                Favourite::Mtr { line, station, .. } => {
                    mtr::schedule(&line, &station).await.map(|schedule| {
                        schedule
                            .up
                            .into_iter()
                            .chain(schedule.down)
                            .take(3)
                            .map(|train| {
                                (
                                    api::minutes_label(train.minutes()),
                                    format!("往 {}", train.dest),
                                )
                            })
                            .collect()
                    })
                }
                Favourite::Lrt { station_id, .. } => {
                    lrt::schedule(&station_id).await.map(|schedule| {
                        schedule
                            .platform_list
                            .into_iter()
                            .flat_map(|platform| platform.route_list)
                            .take(3)
                            .map(|route| {
                                (
                                    route.time_ch,
                                    format!("{} 往 {}", route.route_no, route.dest_ch),
                                )
                            })
                            .collect()
                    })
                }
            };
            result.set(Some(value));
        });
    }));
    let title = item.title();
    rsx! {
        article { class: "favorite-card",
            div { class: "favorite-card-title", "☆ {title}" }
            match result() {
                None => rsx! { p { class: "muted-message", "載入即時到站…" } },
                Some(Err(error)) => rsx! { p { class: "error-inline", "{error}" } },
                Some(Ok(values)) if values.is_empty() => rsx! { p { class: "muted-message", "暫時未有到站資料" } },
                Some(Ok(values)) => rsx! { div { class: "favorite-etas",
                    for value in values {
                        FavouriteEtaRow { label: value.0, remark: value.1 }
                    }
                } },
            }
            button { class: "remove-fav", aria_label: "移除收藏", onclick: move |_| {
                favourites.with_mut(|saved| {
                    if let Some(index) = saved.iter().position(|entry| entry == &item) { saved.remove(index); }
                    store::save(saved);
                });
            }, "移除" }
        }
    }
}

#[component]
fn FavouriteEtaRow(label: String, remark: String) -> Element {
    rsx! {
        span { class: "favorite-eta",
            strong { "{label}" }
            if !remark.is_empty() { span { "{remark}" } }
        }
    }
}

#[component]
fn Loading() -> Element {
    rsx! { div { class: "state-card", div { class: "spinner" }, p { "載入中…" } } }
}

#[component]
fn ErrorState(message: String, on_retry: EventHandler<MouseEvent>) -> Element {
    rsx! {
        div { class: "state-card error-state",
            span { class: "state-icon", "!" }
            p { "{message}" }
            button { class: "retry-button", onclick: move |event| on_retry.call(event), "再試一次" }
        }
    }
}

#[component]
fn EmptyState(message: &'static str) -> Element {
    rsx! { div { class: "state-card", span { class: "state-icon quiet", "⌕" } p { "{message}" } } }
}
