use serde::{Deserialize, Serialize};

use super::{get_json, DataResponse};

const BASE: &str = "https://data.etabus.gov.hk/v1/transport/kmb";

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

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Stop {
    #[serde(alias = "stop_id", alias = "stop")]
    pub stop: String,
    #[serde(default)]
    pub name_tc: String,
    #[serde(default)]
    pub name_en: String,
    #[serde(default)]
    pub seq: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Eta {
    #[serde(default)]
    pub eta: Option<String>,
    #[serde(default)]
    pub eta_seq: Option<u32>,
    #[serde(default)]
    pub rmk_tc: Option<String>,
    #[serde(default)]
    pub dest_tc: Option<String>,
}

pub async fn routes() -> Result<Vec<Route>, String> {
    let response: DataResponse<Vec<Route>> = get_json(&format!("{BASE}/route/")).await?;
    Ok(response.data)
}

pub async fn route_stops(
    route: &str,
    bound: &str,
    service_type: &str,
) -> Result<Vec<Stop>, String> {
    let direction = if bound == "O" { "outbound" } else { "inbound" };
    let response: DataResponse<Vec<Stop>> = get_json(&format!(
        "{BASE}/route-stop/{}/{direction}/{}",
        encode(route),
        encode(service_type)
    ))
    .await?;
    let mut stops = response.data;
    stops.sort_by_key(|stop| stop.seq);
    Ok(stops)
}

pub async fn stop(stop_id: &str) -> Result<Stop, String> {
    let response: DataResponse<Stop> =
        get_json(&format!("{BASE}/stop/{}", encode(stop_id))).await?;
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

fn encode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kmb_routes_and_etas() {
        let routes: DataResponse<Vec<Route>> = serde_json::from_str(
            r#"{"data":[{"route":"1A","bound":"O","service_type":"1","orig_tc":"尖沙咀","dest_tc":"中秀茂坪"}]}"#,
        )
        .unwrap();
        assert_eq!(routes.data[0].route, "1A");
        assert_eq!(routes.data[0].dest_tc, "中秀茂坪");
        let etas: DataResponse<Vec<Eta>> = serde_json::from_str(
            r#"{"data":[{"eta":"2025-01-01T10:00:00+08:00","eta_seq":1,"rmk_tc":"原定班次"}]}"#,
        )
        .unwrap();
        assert_eq!(etas.data[0].eta_seq, Some(1));
        assert_eq!(etas.data[0].rmk_tc.as_deref(), Some("原定班次"));
    }

    #[test]
    fn parses_kmb_stops() {
        let stops: DataResponse<Vec<Stop>> =
            serde_json::from_str(r#"{"data":[{"stop":"S1","name_tc":"中環","seq":2}]}"#).unwrap();
        assert_eq!(stops.data[0].name_tc, "中環");
    }
}
