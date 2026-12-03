use dioxus::prelude::*;
use manganis::AssetOptions;
use serde::{Deserialize, Serialize};

const MAP_ID: &str = "hk-transit-map";

include!(concat!(env!("OUT_DIR"), "/map_assets.rs"));

fn local_assets_json() -> serde_json::Value {
    LOCAL_MAP_ASSETS
        .iter()
        .map(|(logical, asset)| {
            (
                (*logical).to_owned(),
                serde_json::Value::String(asset.to_string()),
            )
        })
        .collect::<serde_json::Map<String, serde_json::Value>>()
        .into()
}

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
    /// `false` marks the native bridge's cached last-known position; fresh
    /// fixes (and the web geolocation fallback, which sends no flag) report
    /// `true`/`None`.
    #[serde(default)]
    pub fresh: Option<bool>,
    /// Horizontal accuracy in metres when the provider reports it.
    #[serde(default)]
    pub accuracy: Option<f64>,
    /// Device heading in degrees (north = 0) when the provider reports one.
    #[serde(default)]
    pub heading: Option<f64>,
    /// Device speed in metres per second when the provider reports one.
    #[serde(default)]
    pub speed: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MapPin {
    pub id: String,
    pub kind: String,
    pub colour: String,
    pub label: String,
    pub lat: f64,
    pub lon: f64,
    /// GeoJSON `line_name` values of the lines serving this pin, used to snap
    /// the pin onto the drawn track geometry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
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
pub fn MapView(on_event: EventHandler<MapEvent>, lang: crate::i18n::Lang) -> Element {
    use_future(move || async move {
        let marker_icons = serde_json::json!({
            "stopDot": asset!("/assets/icons/stop-dot.svg").to_string(),
            "liveBus": asset!("/assets/icons/chip-bus.svg").to_string(),
            "kmbLogo": asset!("/assets/logos/kmb.svg").to_string(),
            "ctbLogo": asset!("/assets/logos/ctb.svg").to_string(),
            "lrt": asset!("/assets/icons/chip-lightrail.svg").to_string(),
            "liveTrain": asset!("/assets/icons/chip-train.svg").to_string(),
            "liveTram": asset!("/assets/icons/chip-tram.svg").to_string(),
            "toilet": asset!("/assets/icons/toilet.svg").to_string(),
            "droplet": asset!("/assets/icons/droplet.svg").to_string(),
            "userLocation": asset!("/assets/icons/user-location.svg").to_string(),
            "styleUrl": asset!("/assets/mapstyles.json").to_string(),
            "pmtilesUrl": asset!("/assets/hong-kong.pmtiles").to_string(),
            "fontsPak": asset!("/assets/fonts.pak").to_string(),
            "fontsIdx": asset!("/assets/fonts-idx.json").to_string(),
            "localAssets": local_assets_json(),
        });
        let marker_icons = serde_json::to_string(&marker_icons).unwrap_or_else(|_| "{}".to_owned());
        let pmtiles_url = asset!("/assets/hong-kong.pmtiles").to_string();
        let mut evaluation = document::eval(&format!(
            r#"
                (async function() {{
                    // Location is the top-priority request: firing it here —
                    // ahead of the tile/style fetches — means the network fix
                    // (~1s) races the map boot instead of queueing behind it.
                    try {{ window.HkAndroid?.requestLocation?.(); }} catch {{}}
                    // Stash the first fresh fix where map.js init can read it;
                    // fixes emitted while the pmtiles fetch is still running
                    // would otherwise arrive before any listener exists.
                    window.addEventListener("hk-location", (event) => {{
                        const d = event.detail || {{}};
                        if (Number.isFinite(d.lat) && Number.isFinite(d.lon) &&
                            d.fresh !== false && !window.__hkFreshFix) {{
                            window.__hkFreshFix = [d.lon, d.lat];
                        }}
                    }});
                    // Kick the 27MB pmtiles fetch off immediately — it used to
                    // start only after maplibre+pmtiles scripts loaded AND
                    // hkMap.init ran, serialising ~650ms behind script loading.
                    // Skipped entirely when the native bridge can lseek the
                    // uncompressed APK asset for just the bytes each tile
                    // needs — then nothing has to land in the JS heap at all.
                    const nativeRange = typeof window.HkAndroid?.readAssetRange === "function";
                    if (!nativeRange && !window.__hkPmtilesPreload) {{
                        window.__hkPmtilesPreload = fetch("{pmtiles_url}")
                            .then((r) => r.ok ? r.arrayBuffer() : Promise.reject(new Error(String(r.status))));
                    }}
                    // Glyph pak rides the same fast lane — it used to start
                    // only when the first tile wanted a label, so text always
                    // trailed geometry by a beat.
                    const FMI = {1};
                    if (!window.__hkFontsIdxPreload && FMI.fontsIdx) {{
                        window.__hkFontsIdxPreload = fetch(FMI.fontsIdx)
                            .then((r) => r.ok ? r.json() : Promise.reject(new Error(String(r.status))));
                    }}
                    if (!nativeRange && !window.__hkFontsPakPreload && FMI.fontsPak) {{
                        window.__hkFontsPakPreload = fetch(FMI.fontsPak)
                            .then((r) => r.ok ? r.arrayBuffer() : Promise.reject(new Error(String(r.status))));
                    }}
                    while (!window.hkMap) {{
                        await new Promise((resolve) => setTimeout(resolve, 50));
                    }}
                    window.addEventListener("hk-map-event", (event) => {{
                        dioxus.send(event.detail);
                    }});
                    window.addEventListener("hk-map-ready", () => {{
                        dioxus.send({{ id: "", kind: "ready" }});
                    }});
                    window.hkMap.init({0}, {1});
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
            src: asset!("/assets/vendor/pmtiles.js"),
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
            aria_label: "{crate::i18n::text(lang, crate::i18n::Text::HongKongMap)}",
        }
    }
}

/// `provisional` marks the straight stop-to-stop placeholder drawn while the
/// real road-following shape is still loading; live markers are suppressed
/// until a non-provisional route replaces it.
pub fn set_route(coordinates: &[[f64; 2]], colour: &str, provisional: bool) {
    let Ok(coordinates) = serde_json::to_string(coordinates) else {
        return;
    };
    let Ok(colour) = serde_json::to_string(colour) else {
        return;
    };
    invoke(&format!("setRoute({coordinates}, {colour}, {provisional})"));
}

pub fn set_track(lines: &[Vec<[f64; 2]>], colour: &str) {
    let Ok(lines) = serde_json::to_string(lines) else {
        return;
    };
    let Ok(colour) = serde_json::to_string(colour) else {
        return;
    };
    invoke(&format!("setTrack({lines}, {colour})"));
}

pub fn set_stops(stops: &[MapStop]) {
    let Ok(stops) = serde_json::to_string(stops) else {
        return;
    };
    invoke(&format!("setStops({stops})"));
}

pub fn set_route_stops_fit(
    coordinates: &[[f64; 2]],
    colour: &str,
    stops: &[MapStop],
    focus: Option<[f64; 2]>,
) {
    let payload = serde_json::json!([coordinates, colour, stops, focus]);
    invoke(&format!("setRouteStopsFit(...{payload})"));
}

/// Home-only track overlay, kept on separate map sources from route detail so
/// hiding Home cannot erase a detail polyline when bridge evals race.
pub fn set_home_track(lines: &[Vec<[f64; 2]>], colour: &str) {
    let Ok(lines) = serde_json::to_string(lines) else {
        return;
    };
    let Ok(colour) = serde_json::to_string(colour) else {
        return;
    };
    invoke(&format!("setHomeTrack({lines}, {colour})"));
}

pub fn set_home_stops(stops: &[MapStop]) {
    let Ok(stops) = serde_json::to_string(stops) else {
        return;
    };
    invoke(&format!("setHomeStops({stops})"));
}

/// One drawable segment of a planned journey: `walk` renders as a dashed
/// pedestrian line, everything else as a solid line in `colour`.
#[derive(Debug, Clone, Serialize)]
pub struct JourneySegment {
    /// [lon, lat] pairs — MapLibre's GeoJSON ordering.
    pub coordinates: Vec<[f64; 2]>,
    pub colour: String,
    pub walk: bool,
    /// True when a walk leg has no verified street geometry and renders as a
    /// straight endpoint estimate.
    pub estimated: bool,
}

/// Draw a multi-leg journey: each ride leg gets its own operator colour and
/// walk legs render dashed. Cleared by `clear()`.
pub fn set_journey(segments: &[JourneySegment]) {
    let Ok(segments) = serde_json::to_string(segments) else {
        return;
    };
    invoke(&format!("setJourney({segments})"));
}

/// `bounds` maps each agency to the bound letter it uses for this direction —
/// joint operators count direction codes oppositely (a KMB `O` leg is a CTB
/// `I` leg), so each socket needs its own expected bound. `kind` names the
/// vehicle family ("bus", "gmb", "rail", "tram") so the JS side can pick the
/// marker figure.
pub fn set_live_buses(
    route: &str,
    direction: &str,
    agencies: &[&str],
    stops: &[MapStop],
    bounds: &[(&str, &str)],
    kind: &str,
) {
    let bounds: serde_json::Map<String, serde_json::Value> = bounds
        .iter()
        .map(|(agency, bound)| (agency.to_string(), serde_json::Value::from(*bound)))
        .collect();
    let payload = serde_json::json!({
        "route": route,
        "direction": direction,
        "agencies": agencies,
        "bounds": bounds,
        "stops": stops,
        "kind": kind,
    });
    let Ok(payload) = serde_json::to_string(&payload) else {
        return;
    };
    invoke(&format!("setLiveBuses({payload})"));
}

pub fn set_gmb_vehicles(
    route: &str,
    direction: &str,
    stops: &[MapStop],
    vehicles: &[crate::api::gmb::EstimatedVehicle],
    colour: &str,
) {
    let payload = serde_json::json!({
        "route": route,
        "direction": direction,
        "stops": stops,
        "vehicles": vehicles,
        "colour": colour,
    });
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

pub fn set_mtr_overlay(
    stations: serde_json::Value,
    interchanges: serde_json::Value,
    enabled: bool,
) {
    let payload = serde_json::json!({
        "routesUrl": asset!("/assets/datasets/mtr_routes.geojson").to_string(),
        "exitsUrl": asset!("/assets/datasets/mtr_exits.json").to_string(),
        "exitIconUrl": asset!("/assets/icons/ExitMarker.svg").to_string(),
        "stations": stations,
        "interchanges": interchanges,
        "enabled": enabled,
    });
    let Ok(payload) = serde_json::to_string(&payload) else {
        return;
    };
    invoke(&format!("setMtrOverlay({payload})"));
}

pub fn clear() {
    invoke("clear()");
}

pub fn recenter() {
    invoke("recenter()");
}

/// Ask the JS map to emit the current centre — used when the destination
/// picker mounts so the reticle has coordinates without a first gesture.
pub fn report_center() {
    invoke("reportCenter()");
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

pub fn fit_amenity_results(coordinates: &[[f64; 2]]) {
    let payload = serde_json::json!(coordinates);
    invoke(&format!(r#"fit({payload}, null, "layout")"#));
}

pub fn fit_route_wide(coordinates: &[[f64; 2]]) {
    let Ok(payload) = serde_json::to_string(coordinates) else {
        return;
    };
    invoke(&format!("fitWide({payload})"));
}

pub fn set_user_location(lat: f64, lon: f64, center: bool) {
    invoke(&format!("setUserLocation({lat}, {lon}, {center})"));
}

/// Walking navigation: tilt into a follow camera and draw the walk as a
/// walked/remaining pair under a rotating arrow. `heading` is the device
/// bearing when known, else JS derives it from the polyline.
pub fn start_navigation(coordinates: &[[f64; 2]], heading: Option<f64>) {
    let Ok(coordinates) = serde_json::to_string(coordinates) else {
        return;
    };
    let heading = json_number(heading);
    invoke(&format!("startNavigation({coordinates}, {heading})"));
}

/// Move (and rotate) the navigation arrow; the camera only follows while the
/// user has not panned away. `accuracy` draws the Google-style uncertainty
/// halo under the arrow.
pub fn update_navigation(lat: f64, lon: f64, heading: Option<f64>, accuracy: Option<f64>) {
    let heading = json_number(heading);
    let accuracy = json_number(accuracy);
    invoke(&format!(
        "updateNavigation({lat}, {lon}, {heading}, {accuracy})"
    ));
}

/// Repaint the walked and remaining halves of the walk polyline.
pub fn set_navigation_progress(done: &[[f64; 2]], todo: &[[f64; 2]]) {
    let (Ok(done), Ok(todo)) = (serde_json::to_string(done), serde_json::to_string(todo)) else {
        return;
    };
    invoke(&format!("setNavigationProgress({done}, {todo})"));
}

/// Fly the camera back onto the arrow after the user panned away.
pub fn resume_navigation() {
    invoke("resumeNavigation()");
}

/// Leave navigation mode: the JS side resets pitch/bearing synchronously so
/// the detail screen's route fit cannot inherit a 55° camera.
pub fn stop_navigation() {
    invoke("stopNavigation()");
}

pub fn set_fallback_location(lat: f64, lon: f64, center: bool) {
    invoke(&format!("setFallbackLocation({lat}, {lon}, {center})"));
}

fn json_number(value: Option<f64>) -> String {
    value
        .filter(|value| value.is_finite())
        .map_or_else(|| "null".to_owned(), |value| value.to_string())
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
