use serde::{Deserialize, Serialize};

use super::{get_json, DataResponse};

const BASE: &str = "https://data.etagmb.gov.hk";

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
pub struct RouteDetail {
    #[serde(default)]
    pub route_id: String,
    #[serde(default)]
    pub route_code: String,
    #[serde(default)]
    pub route_seq: Vec<Direction>,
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
    #[serde(default)]
    pub eta: Option<String>,
    #[serde(default)]
    pub eta_seq: Option<u32>,
    #[serde(default)]
    pub remarks_tc: Option<String>,
}

pub async fn routes(region: &str) -> Result<Vec<RouteSummary>, String> {
    let response: DataResponse<Vec<RouteSummary>> =
        get_json(&format!("{BASE}/route/{region}")).await?;
    Ok(response.data)
}

pub async fn route(route_id: &str) -> Result<RouteDetail, String> {
    let response: DataResponse<RouteDetail> =
        get_json(&format!("{BASE}/route/{}", encode(route_id))).await?;
    Ok(response.data)
}

pub async fn route_stops(route_id: &str, route_seq: &str) -> Result<Vec<Stop>, String> {
    let response: DataResponse<Vec<Stop>> = get_json(&format!(
        "{BASE}/route-stop/{}/{}",
        encode(route_id),
        encode(route_seq)
    ))
    .await?;
    Ok(response.data)
}

pub async fn eta(route_id: &str, route_seq: &str, stop_seq: &str) -> Result<Vec<Eta>, String> {
    let response: DataResponse<Vec<Eta>> = get_json(&format!(
        "{BASE}/eta/route-stop/{}/{}/{}",
        encode(route_id),
        encode(route_seq),
        encode(stop_seq)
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
    fn parses_minibus_data() {
        let routes: DataResponse<Vec<RouteSummary>> = serde_json::from_str(
            r#"{"data":[{"route_code":"1","route_id":"HKI-1","region":"HKI"}]}"#,
        )
        .unwrap();
        assert_eq!(routes.data[0].route_id, "HKI-1");
        let detail: DataResponse<RouteDetail> = serde_json::from_str(
            r#"{"data":{"route_id":"HKI-1","route_code":"1","route_seq":[{"route_seq":"1","orig_tc":"中環","dest_tc":"山頂"}]}}"#,
        )
        .unwrap();
        assert_eq!(detail.data.route_seq[0].dest_tc, "山頂");
        let stops: DataResponse<Vec<Stop>> =
            serde_json::from_str(r#"{"data":[{"stop_seq":"1","stop_id":"100","name_tc":"中環"}]}"#)
                .unwrap();
        assert_eq!(stops.data[0].name_tc, "中環");
        let etas: DataResponse<Vec<Eta>> =
            serde_json::from_str(r#"{"data":[{"eta":"2025-01-01T10:00:00+08:00"}]}"#).unwrap();
        assert!(etas.data[0].eta.is_some());
    }
}
