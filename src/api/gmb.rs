use serde::{Deserialize, Serialize};

use super::{get_json, get_route_json};

const BASE: &str = "https://data.etagmb.gov.hk";

#[derive(Debug, Deserialize)]
struct RouteListResponse {
    data: RouteList,
}

#[derive(Debug, Deserialize)]
struct RouteList {
    routes: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RouteResponse {
    data: Vec<RouteRecord>,
}

#[derive(Debug, Deserialize)]
struct RouteRecord {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    route_id: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    route_code: String,
    #[serde(default)]
    description_tc: String,
    #[serde(default)]
    directions: Vec<Direction>,
}

#[derive(Debug, Deserialize)]
struct RouteStopsResponse {
    data: RouteStopsData,
}

#[derive(Debug, Deserialize)]
struct RouteStopsData {
    route_stops: Vec<Stop>,
}

#[derive(Debug, Deserialize)]
struct EtaResponse {
    data: EtaData,
}

#[derive(Debug, Deserialize)]
struct StopResponse {
    data: StopData,
}

#[derive(Debug, Deserialize)]
struct StopData {
    #[serde(default)]
    coordinates: Option<StopCoordinates>,
}

#[derive(Debug, Deserialize)]
struct StopCoordinates {
    #[serde(default)]
    wgs84: Option<Wgs84Coordinates>,
}

#[derive(Debug, Deserialize)]
struct Wgs84Coordinates {
    #[serde(default, deserialize_with = "super::deserialize_option_f64")]
    latitude: Option<f64>,
    #[serde(default, deserialize_with = "super::deserialize_option_f64")]
    longitude: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct EtaData {
    eta: Vec<Eta>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouteSummary {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_code: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_id: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub region: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Direction {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_seq: String,
    #[serde(default)]
    pub orig_tc: String,
    #[serde(default)]
    pub dest_tc: String,
    #[serde(default)]
    pub orig_en: String,
    #[serde(default)]
    pub dest_en: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouteVariant {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_id: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_code: String,
    #[serde(default)]
    pub description_tc: String,
    #[serde(default)]
    pub directions: Vec<Direction>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Stop {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub stop_seq: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub stop_id: String,
    #[serde(default)]
    pub name_tc: String,
    #[serde(default)]
    pub name_en: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Eta {
    #[serde(default, alias = "timestamp")]
    pub eta: Option<String>,
    #[serde(default)]
    pub eta_seq: Option<u32>,
    #[serde(default)]
    pub remarks_tc: Option<String>,
    #[serde(default)]
    pub remarks_en: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EstimatedVehicle {
    pub id: String,
    pub last_stop_id: String,
    pub next_stop_id: String,
    pub progress: f64,
    pub departure_time_from_last_stop: i64,
    pub predicted_arrival_at_next_stop: i64,
    pub last_seen_timestamp: i64,
}

pub fn infer_vehicles(stops: &[(String, Vec<Eta>)], now: i64) -> Vec<EstimatedVehicle> {
    let arrivals = stops
        .iter()
        .map(|(_, etas)| {
            etas.iter()
                .filter(|eta| {
                    ![eta.remarks_en.as_deref(), eta.remarks_tc.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|remark| {
                            let remark = remark.to_lowercase();
                            [
                                "scheduled",
                                "non-real",
                                "非實時",
                                "非实时",
                                "未開出",
                                "未开出",
                                "預定",
                                "原定",
                            ]
                            .iter()
                            .any(|word| remark.contains(word))
                        })
                })
                .filter_map(|eta| chrono::DateTime::parse_from_rfc3339(eta.eta.as_deref()?).ok())
                .map(|time| time.timestamp())
                .filter(|time| *time >= now)
                .min()
        })
        .collect::<Vec<_>>();
    arrivals
        .windows(2)
        .enumerate()
        .filter_map(|(index, pair)| {
            let next = pair[1]?;
            if pair[0].is_some_and(|previous| next >= previous) {
                return None;
            }
            let segment_time = pair[0]
                .map(|previous| (previous - next) as f64)
                .filter(|seconds| *seconds > 0.0)
                .unwrap_or(120.0)
                .max((next - now) as f64);
            Some(EstimatedVehicle {
                id: format!("gmb-segment-{index}"),
                last_stop_id: stops[index].0.clone(),
                next_stop_id: stops[index + 1].0.clone(),
                progress: (1.0 - (next - now) as f64 / segment_time).clamp(0.0, 1.0),
                departure_time_from_last_stop: next - segment_time as i64,
                predicted_arrival_at_next_stop: next,
                last_seen_timestamp: now,
            })
        })
        .collect()
}

#[cfg(test)]
mod vehicle_tests {
    use super::*;

    fn eta(seconds: i64, remark: &str) -> Eta {
        serde_json::from_value(serde_json::json!({
            "timestamp": chrono::DateTime::from_timestamp(seconds, 0).unwrap().to_rfc3339(),
            "remarks_en": remark
        }))
        .unwrap()
    }

    #[test]
    fn infers_one_vehicle_at_eta_drop_and_advances_with_time() {
        let stops = vec![
            ("a".into(), vec![eta(400, ""), eta(500, "")]),
            ("b".into(), vec![eta(160, ""), eta(200, "")]),
            ("c".into(), vec![eta(220, "")]),
        ];
        let vehicles = infer_vehicles(&stops, 100);
        assert_eq!(vehicles.len(), 1);
        assert_eq!(vehicles[0].last_stop_id, "a");
        assert_eq!(vehicles[0].next_stop_id, "b");
        assert_eq!(vehicles[0].progress, 0.75);
        assert_eq!(vehicles[0].predicted_arrival_at_next_stop, 160);
        assert!(infer_vehicles(&stops, 120)[0].progress > vehicles[0].progress);
    }

    #[test]
    fn skips_origin_scheduled_expired_and_invalid_predictions() {
        let invalid: Eta = serde_json::from_value(serde_json::json!({"eta":"bad"})).unwrap();
        let mut chinese = eta(110, "");
        chinese.remarks_tc = Some("非實時班次".into());
        let stops = vec![
            ("a".into(), vec![eta(130, "")]),
            (
                "b".into(),
                vec![
                    eta(110, "Scheduled"),
                    eta(115, "Non-real-time"),
                    chinese,
                    eta(99, ""),
                    invalid,
                ],
            ),
        ];
        assert!(infer_vehicles(&stops, 100).is_empty());
        assert!(infer_vehicles(&[], 100).is_empty());
        assert!(infer_vehicles(&stops[..1], 100).is_empty());
    }

    #[test]
    fn uses_default_after_missing_eta_and_clamps_progress() {
        let stops = vec![("a".into(), vec![]), ("b".into(), vec![eta(160, "")])];
        assert_eq!(infer_vehicles(&stops, 100)[0].progress, 0.5);
        assert_eq!(infer_vehicles(&stops, 0)[0].progress, 0.0);
        assert_eq!(infer_vehicles(&stops, 160)[0].progress, 1.0);
    }

    #[test]
    fn remaining_eta_never_places_departure_in_the_future() {
        let stops = vec![
            ("a".into(), vec![eta(150, "")]),
            ("b".into(), vec![eta(100, "")]),
        ];
        let vehicle = &infer_vehicles(&stops, 0)[0];
        assert_eq!(vehicle.departure_time_from_last_stop, 0);
        assert_eq!(vehicle.progress, 0.0);
        let span = vehicle.predicted_arrival_at_next_stop - vehicle.departure_time_from_last_stop;
        assert_eq!(span, 100);
        assert_eq!(vehicle.progress, 1.0 - 100.0 / span as f64);
    }

    #[test]
    #[ignore = "requires GMB_LIVE_SNAPSHOT containing curl-fetched stop ETA arrays"]
    fn live_snapshot() {
        let path = std::env::var("GMB_LIVE_SNAPSHOT").unwrap();
        let snapshot: (i64, Vec<(String, Vec<Eta>)>) =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        println!(
            "{}",
            serde_json::to_string_pretty(&infer_vehicles(&snapshot.1, snapshot.0)).unwrap()
        );
    }
}

#[derive(Debug, Deserialize)]
pub struct StopEtas {
    #[serde(deserialize_with = "super::deserialize_string")]
    pub route_id: String,
    #[serde(deserialize_with = "super::deserialize_string")]
    pub route_seq: String,
    pub eta: Vec<Eta>,
}

#[cfg(test)]
#[derive(Debug, Deserialize)]
pub struct StopLocation {
    pub coordinates: Coordinates,
}

#[cfg(test)]
#[derive(Debug, Deserialize)]
pub struct Coordinates {
    pub wgs84: Wgs84,
}

#[cfg(test)]
#[derive(Debug, Deserialize)]
pub struct Wgs84 {
    pub latitude: f64,
    pub longitude: f64,
}

pub async fn stop_etas(stop_id: &str) -> Result<Vec<StopEtas>, String> {
    let response: super::DataResponse<Vec<StopEtas>> =
        get_json(&format!("{BASE}/eta/stop/{}", encode(stop_id))).await?;
    Ok(response.data)
}

pub async fn routes(region: &str) -> Result<Vec<RouteSummary>, String> {
    let response: RouteListResponse = get_json(&format!("{BASE}/route/{region}")).await?;
    Ok(response
        .data
        .routes
        .into_iter()
        .map(|route_code| RouteSummary {
            route_code,
            route_id: String::new(),
            region: region.to_owned(),
        })
        .collect())
}

pub async fn route(region: &str, route_code: &str) -> Result<Vec<RouteVariant>, String> {
    let response: RouteResponse = get_route_json(&format!(
        "{BASE}/route/{}/{}",
        encode(region),
        encode(route_code)
    ))
    .await?;
    route_detail(response)
}

pub async fn route_stops(route_id: &str, route_seq: &str) -> Result<Vec<Stop>, String> {
    let response: RouteStopsResponse = get_route_json(&format!(
        "{BASE}/route-stop/{}/{}",
        encode(route_id),
        encode(route_seq)
    ))
    .await?;
    Ok(response.data.route_stops)
}

pub async fn stop_coordinates(stop_id: &str) -> Result<Option<(f64, f64)>, String> {
    let response: StopResponse =
        get_route_json(&format!("{BASE}/stop/{}", encode(stop_id))).await?;
    Ok(response
        .data
        .coordinates
        .and_then(|coordinates| coordinates.wgs84)
        .and_then(|coordinates| Some((coordinates.latitude?, coordinates.longitude?))))
}

pub async fn eta(route_id: &str, route_seq: &str, stop_seq: &str) -> Result<Vec<Eta>, String> {
    let response: EtaResponse = get_json(&format!(
        "{BASE}/eta/route-stop/{}/{}/{}",
        encode(route_id),
        encode(route_seq),
        encode(stop_seq)
    ))
    .await?;
    Ok(response.data.eta)
}

fn route_detail(response: RouteResponse) -> Result<Vec<RouteVariant>, String> {
    let variants = response
        .data
        .into_iter()
        .map(|route| RouteVariant {
            route_id: route.route_id,
            route_code: route.route_code,
            description_tc: route.description_tc,
            directions: route.directions,
        })
        .collect::<Vec<_>>();
    if variants.is_empty() {
        Err("暫時未有路線資料".to_owned())
    } else {
        Ok(variants)
    }
}

fn encode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minibus_data() {
        let routes: RouteListResponse =
            serde_json::from_str(include_str!("fixtures/gmb_routes_hki.json")).unwrap();
        assert!(routes.data.routes.iter().any(|code| code == "1"));

        let route: RouteResponse =
            serde_json::from_str(include_str!("fixtures/gmb_route_hki_1.json")).unwrap();
        let route = route_detail(route).unwrap();
        assert_eq!(route[0].route_id, "2006408");
        assert_eq!(route[0].directions[0].route_seq, "1");
        assert_eq!(route[0].directions[0].dest_tc, "中環(香港站公共運輸交匯處)");

        let variants: RouteResponse =
            serde_json::from_str(include_str!("fixtures/gmb_route_hki_3.json")).unwrap();
        let variants = route_detail(variants).unwrap();
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0].directions.len(), 2);
        assert_eq!(variants[1].directions.len(), 1);
        assert_eq!(variants[0].description_tc, "正常班次");
        assert!(variants[1].description_tc.starts_with("繁忙時段班次"));

        let stops: RouteStopsResponse =
            serde_json::from_str(include_str!("fixtures/gmb_route_stops_hki_1.json")).unwrap();
        assert_eq!(stops.data.route_stops[0].stop_seq, "1");
        assert_eq!(stops.data.route_stops[0].stop_id, "20014489");

        let etas: EtaResponse =
            serde_json::from_str(include_str!("fixtures/gmb_eta_hki_1_stop_1.json")).unwrap();
        assert_eq!(etas.data.eta[0].eta_seq, Some(1));
        assert_eq!(
            etas.data.eta[0].eta.as_deref(),
            Some("2026-11-21T15:35:00.000+08:00")
        );
    }

    #[test]
    fn parses_minibus_wgs84_stop_coordinates() {
        let stop: StopResponse = serde_json::from_str(
            r#"{"data":{"coordinates":{"wgs84":{"latitude":"22.32","longitude":114.17}}}}"#,
        )
        .unwrap();
        let point = stop
            .data
            .coordinates
            .and_then(|coordinates| coordinates.wgs84)
            .map(|coordinates| {
                (
                    coordinates.latitude.unwrap(),
                    coordinates.longitude.unwrap(),
                )
            });
        assert_eq!(point, Some((22.32, 114.17)));
    }
}
