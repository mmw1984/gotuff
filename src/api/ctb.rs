use serde::{Deserialize, Serialize};

use super::{get_json, DataResponse};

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

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Stop {
    pub stop: String,
    #[serde(default)]
    pub seq: u32,
    #[serde(default)]
    pub name_tc: String,
    #[serde(default)]
    pub name_en: String,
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
    pub dir: Option<String>,
}

pub async fn routes() -> Result<Vec<Route>, String> {
    let response: DataResponse<Vec<Route>> = get_json(&format!("{BASE}/route/ctb")).await?;
    Ok(response.data)
}

pub async fn route_stops(route: &str, direction: &str) -> Result<Vec<Stop>, String> {
    let response: DataResponse<Vec<Stop>> = get_json(&format!(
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
        get_json(&format!("{BASE}/stop/{}", encode(stop_id))).await?;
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
        let routes: DataResponse<Vec<Route>> = serde_json::from_str(
            r#"{"data":[{"route":"970","orig_tc":"蘇屋","dest_tc":"數碼港","orig_en":"So Uk","dest_en":"Cyberport"}]}"#,
        )
        .unwrap();
        assert_eq!(routes.data[0].route, "970");
        assert_eq!(routes.data[0].dest_tc, "數碼港");
        let eta: DataResponse<Vec<Eta>> = serde_json::from_str(
            r#"{"data":[{"eta":"2025-01-01T10:00:00+08:00","seq":1,"rmk_tc":"有車到站"}]}"#,
        )
        .unwrap();
        assert_eq!(eta.data[0].seq, Some(1));
        assert_eq!(eta.data[0].rmk_tc.as_deref(), Some("有車到站"));
    }

    #[test]
    fn parses_citybus_stops() {
        let stops: DataResponse<Vec<Stop>> =
            serde_json::from_str(r#"{"data":[{"stop":"CTB1","seq":1,"name_tc":"金鐘"}]}"#).unwrap();
        assert_eq!(stops.data[0].name_tc, "金鐘");
    }
}
