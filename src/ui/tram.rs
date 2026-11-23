use std::{sync::Arc, time::Duration};

use dioxus::prelude::*;
use futures::future::join_all;
use futures_timer::Delay;

use crate::api::tram::{self, Departure, Direction, Stop};
use crate::i18n::{display_name, text, Lang, Text};

use super::app::{darken_hex, format_route_minutes, DirectionArrowIcon, LiveEtaIcon};
use super::map::{self, MapStop};

const TRACK_COLOUR: &str = "#005a33";

fn mobile_code(code: &str) -> &str {
    match code {
        "HVT_B" | "HVT_K" => "HVT",
        code => code,
    }
}

fn not_found(error: &str) -> bool {
    error.contains("404 Not Found")
        || (error.starts_with("Station code '") && error.contains("not found"))
}

type Predictions = Vec<(Direction, Result<Vec<Departure>, String>)>;

#[component]
pub(super) fn TramStopSheet(code: String, lang: Lang, on_close: EventHandler<()>) -> Element {
    let mut stops = use_signal(|| None::<Arc<Vec<Stop>>>);
    let mut predictions = use_signal(|| None::<Predictions>);
    let request_code = code.clone();
    use_drop(move || {
        map::clear();
    });
    use_future(move || {
        let code = request_code.clone();
        async move {
            let loaded = tram::stops().await.ok();
            stops.set(loaded.clone());
            map::set_track(tram::track(), TRACK_COLOUR);
            if let Some(loaded) = &loaded {
                map::set_stops(
                    &loaded
                        .iter()
                        .map(|stop| MapStop {
                            id: stop.code.clone(),
                            name: stop.name_tc.clone(),
                            lat: stop.lat,
                            lon: stop.lon,
                            distance_along: None,
                        })
                        .collect::<Vec<_>>(),
                );
                map::select_stop(Some(&code));
            }
            loop {
                let requests = tram::stop_directions(&code).iter().copied().map(|direction| {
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
    let english = station.map(|stop| stop.name_en.as_str()).unwrap_or("");
    let name = station
        .map(|stop| display_name(lang, &stop.name_tc, &stop.name_en).into_owned())
        .unwrap_or_else(|| code.clone());
    rsx! {
        div { class: "sheet-backdrop", onclick: move |_| on_close.call(()),
            section {
                class: "station-sheet",
                onclick: move |event| event.stop_propagation(),
                div { class: "sheet-handle" }
                header { class: "station-sheet-header",
                    div {
                        div { class: "station-line-badges",
                            span {
                                class: "line-badge",
                                style: "background-color: {TRACK_COLOUR}; background-image: linear-gradient(180deg, {TRACK_COLOUR} 0%, {darken_hex(TRACK_COLOUR)} 100%);",
                                "{text(lang, Text::Tram)}"
                            }
                        }
                        h2 { "{name}" }
                        if lang == Lang::En {
                            p { "{code}" }
                        } else {
                            p { "{english} · {code}" }
                        }
                    }
                    button {
                        class: "sheet-icon close",
                        aria_label: "{text(lang, Text::Close)}",
                        onclick: move |_| on_close.call(()),
                        "×"
                    }
                }
                div { class: "mtr-directions",
                    match predictions() {
                        None => rsx! { div { class: "sheet-message", "{text(lang, Text::LoadingDepartures)}" } },
                        Some(groups) => rsx! {
                            if groups.iter().all(|(_, result)| matches!(result, Err(error) if not_found(error))) {
                                div { class: "sheet-message", "{text(lang, Text::NoDepartures)}" }
                            }
                            for (direction, result) in groups {
                                if !matches!(&result, Err(error) if not_found(error)) {
                                    section { class: "mtr-direction",
                                        h3 {
                                            DirectionArrowIcon { up: direction == Direction::Eastbound }
                                            if direction == Direction::Eastbound { "{text(lang, Text::Eastbound)}" } else { "{text(lang, Text::Westbound)}" }
                                        }
                                        match result {
                                            Ok(rows) => rsx! {
                                                if rows.is_empty() { div { class: "sheet-message", "{text(lang, Text::NoDepartures)}" } }
                                                for row in rows.iter().take(3) {
                                                    div {
                                                        class: "train-card",
                                                        style: "--line-color: {TRACK_COLOUR};",
                                                        div { class: "train-icon", DirectionArrowIcon { up: direction == Direction::Eastbound } }
                                                        div { class: "train-name",
                                                            "{display_name(lang, &row.destination_tc, &row.destination_en)}"
                                                            if row.scheduled { small { "{text(lang, Text::ScheduledDeparture)}" } }
                                                        }
                                                        div { class: "train-eta",
                                                            strong { "{format_route_minutes(row.minutes_until)}" }
                                                            span { "{text(lang, Text::MinutesUnit)}" }
                                                            if !row.scheduled { LiveEtaIcon {} }
                                                        }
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
        assert_eq!(tram::stop_directions("01E"), &[Direction::Eastbound]);
        assert_eq!(tram::stop_directions("10W"), &[Direction::Westbound]);
        for code in ["KTT", "SKT", "WMT", "105", "HVT"] {
            assert_eq!(
                tram::stop_directions(code),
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
}
