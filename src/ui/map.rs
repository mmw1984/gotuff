use dioxus::prelude::*;
use manganis::AssetOptions;
use serde::{Deserialize, Serialize};

const MAP_ID: &str = "hk-transit-map";

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct MapEvent {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    #[serde(default)]
    pub expanded: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MapPin {
    pub id: String,
    pub kind: String,
    pub colour: String,
    pub label: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MapStop {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_along: Option<f64>,
}

#[component]
pub fn MapView(on_event: EventHandler<MapEvent>) -> Element {
    use_future(move || async move {
        let marker_icons = serde_json::json!({
            "stopDot": asset!("/assets/icons/stop-dot.svg").to_string(),
            "liveBus": asset!("/assets/icons/chip-bus.svg").to_string(),
            "lrt": asset!("/assets/icons/chip-lightrail.svg").to_string(),
            "userLocation": asset!("/assets/icons/user-location.svg").to_string(),
        });
        let marker_icons = serde_json::to_string(&marker_icons).unwrap_or_else(|_| "{}".to_owned());
        let mut evaluation = document::eval(&format!(
            r#"
                (async function() {{
                    while (!window.hkMap) {{
                        await new Promise((resolve) => setTimeout(resolve, 50));
                    }}
                    window.addEventListener("hk-map-event", (event) => {{
                        dioxus.send(event.detail);
                    }});
                    window.addEventListener("hk-map-ready", () => {{
                        dioxus.send({{ id: "", kind: "ready" }});
                    }});
                    window.hkMap.init({}, {});
                    await new Promise(() => {{}});
                }})();
            "#,
            serde_json::to_string(MAP_ID).unwrap_or_else(|_| "\"hk-transit-map\"".to_owned()),
            marker_icons
        ));
        while let Ok(event) = evaluation.recv::<MapEvent>().await {
            on_event.call(event);
        }
    });

    rsx! {
        document::Link {
            rel: "stylesheet",
            href: asset!("/assets/vendor/maplibre-gl.css"),
            onload: "window.__hkMapLibreCssReady = true; window.dispatchEvent(new Event('hk-maplibre-css-ready'))",
        }
        document::Script {
            src: asset!("/assets/vendor/maplibre-gl.js"),
        }
        document::Script {
            src: asset!("/assets/map-style.js", AssetOptions::js().with_minify(false)),
        }
        document::Script {
            src: asset!("/assets/map-live-buses.js", AssetOptions::js().with_minify(false)),
        }
        document::Script {
            src: asset!("/assets/map.js", AssetOptions::js().with_minify(false)),
        }
        div {
            id: MAP_ID,
            class: "map-root",
            aria_label: "香港地圖",
        }
    }
}

pub fn set_route(coordinates: &[[f64; 2]], colour: &str) {
    let Ok(coordinates) = serde_json::to_string(coordinates) else {
        return;
    };
    let Ok(colour) = serde_json::to_string(colour) else {
        return;
    };
    invoke(&format!("setRoute({coordinates}, {colour})"));
}

pub fn set_stops(stops: &[MapStop]) {
    let Ok(stops) = serde_json::to_string(stops) else {
        return;
    };
    invoke(&format!("setStops({stops})"));
}

pub fn set_live_buses(route: &str, direction: &str, agencies: &[&str], stops: &[MapStop]) {
    let payload = serde_json::json!({
        "route": route,
        "direction": direction,
        "agencies": agencies,
        "stops": stops,
    });
    let Ok(payload) = serde_json::to_string(&payload) else {
        return;
    };
    invoke(&format!("setLiveBuses({payload})"));
}

pub fn set_gmb_vehicles(stops: &[MapStop], vehicles: &[crate::api::gmb::EstimatedVehicle]) {
    let payload = serde_json::json!({ "stops": stops, "vehicles": vehicles });
    invoke(&format!("setGmbVehicles({payload})"));
}

pub fn select_stop(id: Option<&str>) {
    let Ok(id) = serde_json::to_string(&id) else {
        return;
    };
    invoke(&format!("selectStop({id})"));
}

pub fn set_pins(pins: &[MapPin]) {
    let Ok(pins) = serde_json::to_string(pins) else {
        return;
    };
    invoke(&format!("setPins({pins})"));
}

pub fn clear() {
    invoke("clear()");
}

pub fn recenter() {
    invoke("recenter()");
}

pub fn route_focus(
    stops: &[MapStop],
    selected: Option<&str>,
    location: Option<(f64, f64)>,
) -> Option<[f64; 2]> {
    let valid_stops = || {
        stops
            .iter()
            .filter(|stop| stop.lat.is_finite() && stop.lon.is_finite())
    };
    let stop = selected
        .and_then(|id| valid_stops().find(|stop| stop.id == id))
        .or_else(|| {
            let (lat, lon) = location.filter(|(lat, lon)| lat.is_finite() && lon.is_finite())?;
            valid_stops().min_by(|a, b| {
                crate::api::nearby::haversine_distance(lat, lon, a.lat, a.lon).total_cmp(
                    &crate::api::nearby::haversine_distance(lat, lon, b.lat, b.lon),
                )
            })
        })?;
    Some([stop.lon, stop.lat])
}

pub fn fit_route(coordinates: &[[f64; 2]], focus: Option<[f64; 2]>) {
    let payload = serde_json::json!([coordinates, focus]);
    invoke(&format!("fit(...{payload})"));
}

pub fn set_user_location(lat: f64, lon: f64, center: bool) {
    invoke(&format!("setUserLocation({lat}, {lon}, {center})"));
}

pub fn set_fallback_location(lat: f64, lon: f64, center: bool) {
    invoke(&format!("setFallbackLocation({lat}, {lon}, {center})"));
}

fn invoke(command: &str) {
    document::eval(&format!(
        r#"
            if (window.hkMap) {{
                window.hkMap.{command};
            }} else {{
                window.__hkMapCommandQueue = window.__hkMapCommandQueue || [];
                window.__hkMapCommandQueue.push((api) => api.{command});
            }}
        "#
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_camera_prefers_explicit_stop_then_nearest_location() {
        let stops = [
            MapStop {
                id: "a".into(),
                name: String::new(),
                lat: 22.3,
                lon: 114.1,
                distance_along: None,
            },
            MapStop {
                id: "b".into(),
                name: String::new(),
                lat: 22.4,
                lon: 114.2,
                distance_along: None,
            },
        ];
        assert_eq!(
            route_focus(&stops, None, Some((22.401, 114.2))),
            Some([114.2, 22.4])
        );
        assert_eq!(
            route_focus(&stops, Some("a"), Some((22.401, 114.2))),
            Some([114.1, 22.3])
        );
        assert_eq!(route_focus(&stops, Some("b"), None), Some([114.2, 22.4]));
        assert_eq!(route_focus(&stops, None, None), None);
        assert_eq!(route_focus(&[], None, Some((22.3, 114.1))), None);
        assert_eq!(route_focus(&stops, Some("missing"), None), None);
        assert_eq!(route_focus(&stops, None, Some((f64::NAN, 114.1))), None);
    }
}
