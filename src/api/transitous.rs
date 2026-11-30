//! Transitous (hosted MOTIS) multimodal routing client.
//!
//! The public service is a best-effort community API. KongGo uses it as the
//! cloud planner only, keeps the bundled pack as an offline fallback, and
//! continues correcting waits against the official Hong Kong ETA feeds.

use hk_planner::Coordinates;
use serde::Deserialize;

const BASE: &str = "https://api.transitous.org/api/v6";
const USER_AGENT: &str = "KongGo/0.1 (+https://github.com/mmw1984/hk-transit-app)";

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        super::client_builder(
            std::time::Duration::from_secs(4),
            std::time::Duration::from_secs(8),
        )
        .build()
        .expect("HTTP client")
    });
    &CLIENT
}

async fn get_json<T: serde::de::DeserializeOwned>(url: &str) -> Result<T, String> {
    client()
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()
        .await
        .map_err(|error| format!("網絡連線失敗：{error}"))?
        .error_for_status()
        .map_err(|error| format!("Transitous 服務暫時未能使用：{error}"))?
        .json()
        .await
        .map_err(|error| format!("Transitous 資料格式錯誤：{error}"))
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlanResponse {
    #[serde(default)]
    pub itineraries: Vec<PlanItinerary>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanItinerary {
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub end_time: String,
    #[serde(default)]
    pub legs: Vec<PlanLeg>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanLeg {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub from: PlanPlace,
    #[serde(default)]
    pub to: PlanPlace,
    /// Seconds.
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub end_time: String,
    #[serde(default)]
    pub route_short_name: Option<String>,
    #[serde(default)]
    pub route_long_name: Option<String>,
    #[serde(default)]
    pub agency_id: Option<String>,
    #[serde(default)]
    pub agency_name: Option<String>,
    #[serde(default)]
    pub route_id: Option<String>,
    #[serde(default)]
    pub intermediate_stops: Vec<PlanPlace>,
    #[serde(default)]
    pub leg_geometry: Option<PlanGeometry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPlace {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub stop_id: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub lat: f64,
    #[serde(default)]
    pub lon: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlanGeometry {
    #[serde(default)]
    pub points: String,
    #[serde(default)]
    pub precision: u8,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopRoutesResponse {
    #[serde(default)]
    pub routes: Vec<StopRoute>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopRoute {
    #[serde(default)]
    pub route_id: String,
    #[serde(default)]
    pub route_short_name: Option<String>,
    #[serde(default)]
    pub route_long_name: Option<String>,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub agency_id: Option<String>,
    #[serde(default)]
    pub agency_name: Option<String>,
    #[serde(default)]
    pub route_color: Option<String>,
    #[serde(default)]
    pub route_text_color: Option<String>,
}

/// Time-aware multimodal planning for one origin/destination pair.
pub async fn plan(origin: Coordinates, destination: Coordinates) -> Result<PlanResponse, String> {
    // MOTIS silently ignores fractional seconds and can fall back to a stale
    // service day, so the departure timestamp must be whole-second RFC3339.
    let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    get_json(&format!(
        "{BASE}/plan?fromPlace={},{}&toPlace={},{}&time={}&arriveBy=false&numItineraries=6&minTransferTime=120&language=zh-HK",
        origin.lat,
        origin.lon,
        destination.lat,
        destination.lon,
        urlencoding::encode(&time),
    ))
    .await
}

/// Routes serving stops near a coordinate. Transitous currently exposes this
/// as a coordinate/radius lookup rather than an operator-native stop lookup.
#[allow(dead_code)]
pub async fn routes_near(
    center: Coordinates,
    radius_metres: u32,
) -> Result<Vec<StopRoute>, String> {
    let response: StopRoutesResponse = get_json(&format!(
        "{BASE}/stop?center={},{}&radius={radius_metres}",
        center.lat, center.lon,
    ))
    .await?;
    Ok(response.routes)
}

/// Remove the feed/operator prefix (`hk-Hong-Kong-Transit_KMB-…`) so IDs can
/// be matched back to official KMB/Citybus/GMB/MTR stop identifiers.
pub fn native_stop_id(place: &PlanPlace) -> Option<&str> {
    let id = place.parent_id.as_deref().or(place.stop_id.as_deref())?;
    Some(id.rsplit_once('_').map(|(_, id)| id).unwrap_or(id))
}

/// Decode Google's encoded-polyline format. Transitous/MOTIS uses precision
/// 6 for itinerary geometry (rather than the more common precision 5).
pub fn decode_polyline(points: &str, precision: u8) -> Vec<Coordinates> {
    let scale = 10_f64.powi(i32::from(precision));
    let bytes = points.as_bytes();
    let mut index = 0;
    let mut lat = 0_i64;
    let mut lon = 0_i64;
    let mut decoded = Vec::new();

    while index < bytes.len() {
        let Some(delta_lat) = decode_value(bytes, &mut index) else {
            break;
        };
        let Some(delta_lon) = decode_value(bytes, &mut index) else {
            break;
        };
        lat += delta_lat;
        lon += delta_lon;
        decoded.push(Coordinates {
            lat: lat as f64 / scale,
            lon: lon as f64 / scale,
        });
    }
    decoded
}

fn decode_value(bytes: &[u8], index: &mut usize) -> Option<i64> {
    let mut result = 0_i64;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*index)? as i64 - 63;
        *index += 1;
        result |= (byte & 0x1f) << shift;
        shift += 5;
        if byte < 0x20 {
            break;
        }
        if shift > 60 {
            return None;
        }
    }
    Some(if result & 1 == 0 {
        result >> 1
    } else {
        !(result >> 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_precision_six_polyline() {
        let decoded = decode_polyline("yggqi@a~iwxE_BP??yCb@y@J", 6);
        let first = decoded[0];
        assert!((first.lat - 22.319245).abs() < 0.000_001);
        assert!((first.lon - 114.169329).abs() < 0.000_001);
    }

    #[test]
    fn strips_transitous_operator_prefixes() {
        let place = PlanPlace {
            name: "Mong Kok".to_owned(),
            stop_id: Some("hk-Hong-Kong-Transit_MTR-PLATFORM-MOK-2".to_owned()),
            parent_id: Some("hk-Hong-Kong-Transit_MTR-MOK".to_owned()),
            lat: 0.0,
            lon: 0.0,
        };
        assert_eq!(native_stop_id(&place), Some("MTR-MOK"));
    }

    #[test]
    fn parses_minimal_plan_payload() {
        let response: PlanResponse = serde_json::from_str(
            r#"{"itineraries":[{"duration":600,"startTime":"2026-11-30T07:35:00Z","endTime":"2026-11-30T07:45:00Z","legs":[{"mode":"WALK","duration":60,"from":{"lat":22.3,"lon":114.1},"to":{"lat":22.31,"lon":114.11},"legGeometry":{"points":"","precision":6}}]}]}"#,
        )
        .unwrap();
        assert_eq!(response.itineraries.len(), 1);
        assert_eq!(response.itineraries[0].legs[0].mode, "WALK");
    }
}
