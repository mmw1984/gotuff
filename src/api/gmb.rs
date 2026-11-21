use serde::{Deserialize, Serialize};

use super::get_json;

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
}

#[derive(Debug, Deserialize)]
pub struct StopEtas {
    #[serde(deserialize_with = "super::deserialize_string")]
    pub route_id: String,
    #[serde(deserialize_with = "super::deserialize_string")]
    pub route_seq: String,
    pub eta: Vec<Eta>,
}

#[derive(Debug, Deserialize)]
pub struct StopLocation {
    pub coordinates: Coordinates,
}

#[derive(Debug, Deserialize)]
pub struct Coordinates {
    pub wgs84: Wgs84,
}

#[derive(Debug, Deserialize)]
pub struct Wgs84 {
    pub latitude: f64,
    pub longitude: f64,
}

pub async fn stop_location(stop_id: &str) -> Result<StopLocation, String> {
    let response: super::DataResponse<StopLocation> =
        get_json(&format!("{BASE}/stop/{}", encode(stop_id))).await?;
    Ok(response.data)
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
    let response: RouteResponse = get_json(&format!(
        "{BASE}/route/{}/{}",
        encode(region),
        encode(route_code)
    ))
    .await?;
    route_detail(response)
}

pub async fn route_stops(route_id: &str, route_seq: &str) -> Result<Vec<Stop>, String> {
    let response: RouteStopsResponse = get_json(&format!(
        "{BASE}/route-stop/{}/{}",
        encode(route_id),
        encode(route_seq)
    ))
    .await?;
    Ok(response.data.route_stops)
}

pub async fn stop_coordinates(stop_id: &str) -> Result<Option<(f64, f64)>, String> {
    let response: StopResponse = get_json(&format!("{BASE}/stop/{}", encode(stop_id))).await?;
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
