use std::{sync::Arc, time::Duration};

use dioxus::prelude::*;
use futures::future::join_all;
use futures_timer::Delay;

use crate::{
    api::{
        nearby::haversine_distance,
        tram::{self, Departure, Direction, Stop},
    },
    haptics::{haptic, Haptic},
};

use super::app::format_route_minutes;

fn directions(code: &str) -> &'static [Direction] {
    if code.ends_with('E') {
        &[Direction::Eastbound]
    } else if code.ends_with('W') {
        &[Direction::Westbound]
    } else {
        &[Direction::Eastbound, Direction::Westbound]
    }
}

fn mobile_code(code: &str) -> &str {
    match code {
        "HVT_B" | "HVT_K" => "HVT",
        code => code,
    }
}

fn nearest_stops(stops: &[Stop], location: (f64, f64)) -> Vec<(Stop, f64)> {
    let mut rows: Vec<_> = stops
        .iter()
        .map(|stop| {
            let distance = haversine_distance(location.0, location.1, stop.lat, stop.lon);
            let mut stop = stop.clone();
            stop.code = mobile_code(&stop.code).to_owned();
            (stop, distance)
        })
        .collect();
    rows.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.code.cmp(&b.0.code)));
    let mut seen = std::collections::HashSet::new();
    rows.retain(|(stop, _)| seen.insert(stop.code.clone()));
    rows
}

fn not_found(error: &str) -> bool {
    error.contains("404 Not Found")
        || (error.starts_with("Station code '") && error.contains("not found"))
}

#[component]
pub(super) fn TramStopList(
    device_location: Signal<(f64, f64)>,
    device_location_available: Signal<bool>,
    on_open: EventHandler<String>,
) -> Element {
    let mut stops = use_signal(|| None::<Result<Arc<Vec<Stop>>, String>>);
    use_future(move || async move {
        stops.set(Some(tram::stops().await));
    });
    let location = if device_location_available() {
        device_location()
    } else {
        (22.2976, 114.1722)
    };
    rsx! {
        match stops() {
            Some(Ok(stops)) => rsx! {
                div { class: "sheet-message", "電車站 · 按距離排序" }
                for (stop, distance) in nearest_stops(&stops, location).into_iter().take(8) {
                    button {
                        key: "{stop.code}",
                        class: "nearby-row",
                        onclick: move |_| {
                            haptic(Haptic::Light);
                            on_open.call(stop.code.clone());
                        },
                        strong { class: "lrt-route-number", "電車" }
                        div { class: "nearby-description",
                            span { class: "nearby-destination", "{stop.code} · {stop.name_en}" }
                            strong { "{stop.name_tc}" }
                        }
                        div { class: "nearby-eta", small { "{distance:.0} m" } }
                    }
                }
                if stops.is_empty() { div { class: "sheet-message", "暫時未有電車站" } }
            },
            Some(Err(error)) => rsx! { div { class: "sheet-message", "{error}" } },
            None => rsx! { div { class: "sheet-message", "載入電車站…" } },
        }
    }
}

type Predictions = Vec<(Direction, Result<Vec<Departure>, String>)>;

#[component]
pub(super) fn TramStopSheet(code: String, on_close: EventHandler<()>) -> Element {
    let mut stops = use_signal(|| None::<Arc<Vec<Stop>>>);
    let mut predictions = use_signal(|| None::<Predictions>);
    let request_code = code.clone();
    use_future(move || {
        let code = request_code.clone();
        async move {
            stops.set(tram::stops().await.ok());
            loop {
                let requests = directions(&code).iter().copied().map(|direction| {
                    let code = code.clone();
                    async move { (direction, tram::upcoming_departures(&code, direction).await) }
                });
                predictions.set(Some(join_all(requests).await));
                Delay::new(Duration::from_secs(30)).await;
            }
        }
    });
    let metadata = stops();
    let station = metadata
        .as_ref()
        .and_then(|stops| stops.iter().find(|stop| mobile_code(&stop.code) == code));
    let name = station.map(|stop| stop.name_tc.as_str()).unwrap_or(&code);
    let english = station.map(|stop| stop.name_en.as_str()).unwrap_or("");
    rsx! {
        div { class: "sheet-backdrop", onclick: move |_| on_close.call(()),
            section {
                class: "station-sheet lrt-sheet",
                onclick: move |event| event.stop_propagation(),
                div { class: "sheet-handle" }
                header { class: "station-sheet-header",
                    div {
                        span { class: "lrt-line-badge", "電車 · {code}" }
                        h2 { "{name}" }
                        p { "{english}" }
                    }
                    button {
                        class: "sheet-icon close",
                        aria_label: "關閉",
                        onclick: move |_| on_close.call(()),
                        "×"
                    }
                }
                div { class: "lrt-platform-list",
                    match predictions() {
                        None => rsx! { div { class: "sheet-message", "載入班次…" } },
                        Some(groups) => rsx! {
                            if groups.iter().all(|(_, result)| matches!(result, Err(error) if not_found(error))) {
                                div { class: "sheet-message", "暫時未有班次" }
                            }
                            for (direction, result) in groups {
                                if !matches!(&result, Err(error) if not_found(error)) {
                                    section { class: "lrt-platform",
                                        h3 { if direction == Direction::Eastbound { "往東" } else { "往西" } }
                                        match result {
                                            Ok(rows) => rsx! {
                                                if rows.is_empty() { div { class: "sheet-message", "暫時未有班次" } }
                                                for row in rows {
                                                    div { class: "lrt-train-row",
                                                        span { class: "lrt-route-destination", "往 {row.destination_tc}" }
                                                        if row.scheduled { small { "預定" } }
                                                        strong { "{format_route_minutes(row.minutes_until)}" }
                                                    }
                                                }
                                            },
                                            Err(error) => rsx! { div { class: "sheet-message", "{error}" } },
                                        }
                                    }
                                }
                            }
                        },
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_directions_and_mobile_terminus_codes() {
        assert_eq!(directions("01E"), &[Direction::Eastbound]);
        assert_eq!(directions("10W"), &[Direction::Westbound]);
        for code in ["KTT", "SKT", "WMT", "105", "HVT"] {
            assert_eq!(
                directions(code),
                &[Direction::Eastbound, Direction::Westbound]
            );
        }
        assert_eq!(mobile_code("HVT_B"), "HVT");
        assert_eq!(mobile_code("HVT_K"), "HVT");
        assert_eq!(mobile_code("01E"), "01E");
    }

    #[test]
    fn only_definitive_not_found_is_hidden() {
        assert!(not_found("電車 ETA 服務錯誤：404 Not Found"));
        assert!(not_found(
            "Station code 'WMT' not found in westbound routes"
        ));
        assert!(!not_found("電車 ETA 服務錯誤：503 Service Unavailable"));
        assert!(!not_found("網絡連線失敗"));
        assert!(!not_found(""));
    }

    #[test]
    fn sorts_stops_by_distance_and_deduplicates_mobile_codes() {
        let stops = vec![
            Stop {
                code: "01E".into(),
                name_en: "North Street".into(),
                name_tc: "北街".into(),
                lat: 22.3,
                lon: 114.1,
            },
            Stop {
                code: "HVT_B".into(),
                name_en: "Happy Valley".into(),
                name_tc: "跑馬地".into(),
                lat: 22.28,
                lon: 114.18,
            },
            Stop {
                code: "HVT_K".into(),
                name_en: "Happy Valley".into(),
                name_tc: "跑馬地".into(),
                lat: 22.281,
                lon: 114.18,
            },
        ];
        let rows = nearest_stops(&stops, (22.28, 114.18));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0.code, "HVT");
        assert_eq!(rows[0].1, 0.0);
        assert!(rows[1].1 > rows[0].1);
        assert!(nearest_stops(&[], (22.28, 114.18)).is_empty());
    }
}
