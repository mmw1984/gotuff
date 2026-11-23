use serde::{Deserialize, Serialize};

use super::{get_json, get_route_json, DataResponse};

const BASE: &str = "https://rt.data.gov.hk/v2/transport/citybus";

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Route {
    pub route: String,
    #[serde(default)]
    pub orig_tc: String,
    #[serde(default)]
    pub dest_tc: String,
    #[serde(default)]
    pub orig_en: String,
    #[serde(default)]
    pub dest_en: String,
    #[serde(default)]
    pub bound: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Stop {
    pub stop: String,
    #[serde(default, deserialize_with = "super::deserialize_u32")]
    pub seq: u32,
    #[serde(default)]
    pub name_tc: String,
    #[serde(default)]
    pub name_en: String,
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
    pub seq: Option<u32>,
    #[serde(default)]
    pub rmk_tc: Option<String>,
    #[serde(default)]
    pub dest_tc: Option<String>,
    #[serde(default)]
    pub dest_en: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
}

pub async fn routes() -> Result<Vec<Route>, String> {
    let response: DataResponse<Vec<Route>> = get_json(&format!("{BASE}/route/ctb")).await?;
    Ok(response.data)
}

pub async fn route_stops(route: &str, direction: &str) -> Result<Vec<Stop>, String> {
    let response: DataResponse<Vec<Stop>> = get_route_json(&format!(
        "{BASE}/route-stop/CTB/{}/{}",
        encode(route),
        direction
    ))
    .await?;
    let mut stops = response.data;
    stops.sort_by_key(|stop| stop.seq);
    Ok(stops)
}

pub async fn stop(stop_id: &str) -> Result<Stop, String> {
    let response: DataResponse<Stop> =
        get_route_json(&format!("{BASE}/stop/{}", encode(stop_id))).await?;
    Ok(response.data)
}

pub async fn etas(stop_id: &str, route: &str) -> Result<Vec<Eta>, String> {
    let response: DataResponse<Vec<Eta>> = get_json(&format!(
        "{BASE}/eta/CTB/{}/{}",
        encode(stop_id),
        encode(route)
    ))
    .await?;
    Ok(response.data)
}

fn encode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_citybus_payloads() {
        let routes: DataResponse<Vec<Route>> =
            serde_json::from_str(include_str!("fixtures/ctb_routes.json")).unwrap();
        assert_eq!(routes.data[0].route, "1");
        assert_eq!(routes.data[0].dest_tc, "跑馬地 (上)");

        let etas: DataResponse<Vec<Eta>> =
            serde_json::from_str(include_str!("fixtures/ctb_eta_1_stop_001027.json")).unwrap();
        assert_eq!(etas.data[0].seq, Some(18));
        assert_eq!(etas.data[0].dir.as_deref(), Some("I"));
        assert!(etas.data[0].eta.is_some());
    }

    #[test]
    fn parses_citybus_stops() {
        let stops: DataResponse<Vec<Stop>> =
            serde_json::from_str(include_str!("fixtures/ctb_route_stops_1_outbound.json")).unwrap();
        assert_eq!(stops.data[0].stop, "001027");
        assert_eq!(stops.data[0].seq, 1);
    }

    #[test]
    fn parses_citybus_stop_coordinates_from_string_fields() {
        let stop: Stop =
            serde_json::from_str(r#"{"stop":"S1","lat":"22.32","long":"114.17"}"#).unwrap();
        assert_eq!(stop.lat, Some(22.32));
        assert_eq!(stop.lon, Some(114.17));
    }
}
