#[cfg(test)]
use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::{get_json, get_route_json, DataResponse};

const BASE: &str = "https://data.etabus.gov.hk/v1/transport/kmb";

static STOPS_CACHE: OnceLock<futures::lock::Mutex<Option<Vec<Stop>>>> = OnceLock::new();

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Route {
    pub route: String,
    pub bound: String,
    #[serde(default = "default_service_type")]
    pub service_type: String,
    #[serde(default)]
    pub orig_tc: String,
    #[serde(default)]
    pub dest_tc: String,
    #[serde(default)]
    pub orig_en: String,
    #[serde(default)]
    pub dest_en: String,
}

fn default_service_type() -> String {
    "1".to_owned()
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Stop {
    #[serde(alias = "stop_id", alias = "stop")]
    pub stop: String,
    #[serde(default)]
    pub name_tc: String,
    #[serde(default)]
    pub name_en: String,
    #[serde(default, deserialize_with = "super::deserialize_u32")]
    pub seq: u32,
    #[serde(default, deserialize_with = "super::deserialize_option_f64")]
    pub lat: Option<f64>,
    #[serde(
        default,
        rename = "long",
        deserialize_with = "super::deserialize_option_f64"
    )]
    pub lon: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Eta {
    #[serde(default)]
    pub eta: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub eta_seq: Option<u32>,
    #[serde(default)]
    pub rmk_tc: Option<String>,
    #[serde(default)]
    pub dest_tc: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct InterchangeEta {
    #[serde(default)]
    pub route: String,
    #[serde(default)]
    pub dir: String,
    #[serde(default)]
    pub dest_tc: String,
}

pub async fn routes() -> Result<Vec<Route>, String> {
    let response: DataResponse<Vec<Route>> = get_json(&format!("{BASE}/route/")).await?;
    Ok(response.data)
}

#[cfg(test)]
fn preferred_routes(routes: &[Route]) -> Vec<Route> {
    let mut preferred = Vec::<Route>::new();
    let mut indexes = HashMap::<(String, String), usize>::new();
    for route in routes {
        let key = (route.route.clone(), route.service_type.clone());
        if let Some(index) = indexes.get(&key).copied() {
            if preferred[index].bound != "O" && route.bound == "O" {
                preferred[index] = route.clone();
            }
        } else {
            indexes.insert(key, preferred.len());
            preferred.push(route.clone());
        }
    }
    preferred
}

pub async fn route_stops(
    route: &str,
    bound: &str,
    service_type: &str,
) -> Result<Vec<Stop>, String> {
    let direction = if bound == "O" { "outbound" } else { "inbound" };
    let response: DataResponse<Vec<Stop>> = get_route_json(&format!(
        "{BASE}/route-stop/{}/{direction}/{}",
        encode(route),
        encode(service_type)
    ))
    .await?;
    let mut stops = response.data;
    stops.sort_by_key(|stop| stop.seq);
    Ok(stops)
}

#[allow(dead_code)]
pub async fn stop(stop_id: &str) -> Result<Stop, String> {
    let response: DataResponse<Stop> =
        get_json(&format!("{BASE}/stop/{}", encode(stop_id))).await?;
    Ok(response.data)
}

pub async fn all_stops() -> Result<Vec<Stop>, String> {
    let cache = STOPS_CACHE.get_or_init(|| futures::lock::Mutex::new(None));
    let mut stops = cache.lock().await;
    if let Some(cached) = stops.as_ref() {
        return Ok(cached.clone());
    }
    let response: DataResponse<Vec<Stop>> = get_json(&format!("{BASE}/stop/")).await?;
    *stops = Some(response.data.clone());
    Ok(response.data)
}

pub async fn stop_eta(stop_id: &str, route: &str, service_type: &str) -> Result<Vec<Eta>, String> {
    let response: DataResponse<Vec<Eta>> = get_json(&format!(
        "{BASE}/eta/{}/{}/{}",
        encode(stop_id),
        encode(route),
        encode(service_type)
    ))
    .await?;
    Ok(response.data)
}

pub async fn stop_etas(stop_id: &str) -> Result<Vec<InterchangeEta>, String> {
    let response: DataResponse<Vec<InterchangeEta>> =
        get_json(&format!("{BASE}/stop-eta/{}", encode(stop_id))).await?;
    Ok(response.data)
}

fn encode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kmb_routes_and_etas() {
        let etas: DataResponse<Vec<Eta>> =
            serde_json::from_str(include_str!("fixtures/kmb_eta_1_stop_1.json")).unwrap();
        assert_eq!(etas.data[0].eta_seq, Some(1));
        assert_eq!(etas.data[0].rmk_tc.as_deref(), Some("原定班次"));
        assert_eq!(etas.data[0].dest_tc.as_deref(), Some("尖沙咀碼頭"));
    }

    #[test]
    fn parses_kmb_stops() {
        let stops: DataResponse<Vec<Stop>> =
            serde_json::from_str(include_str!("fixtures/kmb_route_stops_1_outbound.json")).unwrap();
        assert_eq!(stops.data[0].stop, "18492910339410B1");
        assert_eq!(stops.data[0].seq, 1);
    }

    #[test]
    fn parses_stop_coordinates_from_string_fields() {
        let stop: Stop =
            serde_json::from_str(r#"{"stop":"S1","lat":"22.32","long":"114.17"}"#).unwrap();
        assert_eq!(stop.lat, Some(22.32));
        assert_eq!(stop.lon, Some(114.17));
    }

    #[test]
    fn prefers_outbound_routes_and_keeps_inbound_only_variants() {
        let route = |route: &str, bound: &str, service_type: &str| Route {
            route: route.to_owned(),
            bound: bound.to_owned(),
            service_type: service_type.to_owned(),
            orig_tc: String::new(),
            dest_tc: String::new(),
            orig_en: String::new(),
            dest_en: String::new(),
        };
        let routes = vec![
            route("11", "I", "1"),
            route("11", "O", "1"),
            route("11", "I", "2"),
        ];

        let preferred = preferred_routes(&routes);
        assert_eq!(preferred.len(), 2);
        assert_eq!(preferred[0].bound, "O");
        assert_eq!(preferred[0].service_type, "1");
        assert_eq!(preferred[1].bound, "I");
        assert_eq!(preferred[1].service_type, "2");
    }
}
