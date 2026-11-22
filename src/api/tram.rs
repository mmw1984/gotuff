//! Mobile ETAs use https://api.hktramways.com/api/v1/tram-eta/{code}/{direction}.
//! Public reads require no authentication. Predictions are cached for 15 seconds.
//! Mobile failures fall back to the website's geteat.php XML, then stale predictions.
//! Definitive mobile rejections never use legacy or stale predictions.
//! Stop metadata still comes from googleMap.js; mobile-only codes are not rejected.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::lock::Mutex;
use serde::{Deserialize, Serialize};

const SITE: &str = "https://www.hktramways.com/";
static STOPS: Mutex<Option<Arc<Vec<Stop>>>> = Mutex::new(None);
const ETA_TTL: Duration = Duration::from_secs(15);
static ETAS: Mutex<Option<EtaCache>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Westbound,
    Eastbound,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Westbound => "westbound",
            Self::Eastbound => "eastbound",
        }
    }
}

/// Directions served at a stop code: `..E`/`..W` codes are single-direction
/// platforms, everything else is a both-directions stop or terminus.
pub fn stop_directions(code: &str) -> &'static [Direction] {
    if code.ends_with('E') {
        &[Direction::Eastbound]
    } else if code.ends_with('W') {
        &[Direction::Westbound]
    } else {
        &[Direction::Eastbound, Direction::Westbound]
    }
}

#[derive(Default)]
struct EtaCache(HashMap<(String, Direction), (Instant, Vec<Departure>)>);

impl EtaCache {
    fn get(&self, code: &str, direction: Direction) -> Option<&(Instant, Vec<Departure>)> {
        self.0.get(&(code.to_owned(), direction))
    }

    fn fresh(&self, code: &str, direction: Direction, now: Instant) -> Option<&[Departure]> {
        self.get(code, direction)
            .filter(|(at, _)| now.saturating_duration_since(*at) < ETA_TTL)
            .map(|(_, rows)| rows.as_slice())
    }

    fn insert(&mut self, code: &str, direction: Direction, now: Instant, rows: Vec<Departure>) {
        self.0.insert((code.to_owned(), direction), (now, rows));
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Stop {
    pub code: String,
    pub name_en: String,
    pub name_tc: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Departure {
    pub destination_code: String,
    pub destination_en: String,
    pub destination_tc: String,
    pub minutes_until: i64,
    pub scheduled: bool,
    pub estimated_arrival_time: Option<String>,
    pub tram_no: Option<i64>,
}

pub async fn stops() -> Result<Arc<Vec<Stop>>, String> {
    let mut cache = STOPS.lock().await;
    if let Some(stops) = &*cache {
        return Ok(Arc::clone(stops));
    }
    let text = super::get_text(&format!("{SITE}js/googleMap.js?v=1"), SITE).await?;
    let stops = Arc::new(parse_stops(&text)?);
    *cache = Some(Arc::clone(&stops));
    Ok(stops)
}

/// Bundled tram track geometry as `[lng, lat]` polylines for the map.
///
/// Compiled from OpenStreetMap `railway=tram` ways (main running lines and
/// the Happy Valley loop; depot sidings excluded) into
/// `data/tram_track.geojson` — tracks essentially never change, so a static
/// copy beats a live query.
pub fn track() -> &'static [Vec<[f64; 2]>] {
    static TRACK: std::sync::OnceLock<Vec<Vec<[f64; 2]>>> = std::sync::OnceLock::new();
    TRACK
        .get_or_init(|| {
            #[derive(Deserialize)]
            struct TrackFile {
                geometry: TrackGeometry,
            }
            #[derive(Deserialize)]
            struct TrackGeometry {
                coordinates: Vec<Vec<[f64; 2]>>,
            }
            serde_json::from_str::<TrackFile>(include_str!("../../data/tram_track.geojson"))
                .map(|file| file.geometry.coordinates)
                .unwrap_or_default()
        })
        .as_slice()
}

pub async fn upcoming_departures(
    stop_code: &str,
    direction: Direction,
) -> Result<Vec<Departure>, String> {
    let code = mobile_stop_code(stop_code, direction);
    if !(2..=4).contains(&code.len())
        || !code
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(format!("無效電車站代碼：{stop_code}"));
    }
    let stale = {
        let mut cache = ETAS.lock().await;
        let cache = cache.get_or_insert_with(EtaCache::default);
        if let Some(rows) = cache.fresh(code, direction, Instant::now()) {
            return Ok(rows.to_vec());
        }
        cache.get(code, direction).map(|(_, rows)| rows.clone())
    };
    let mut mobile = mobile_departures(code, direction).await;
    let mut received_at = Instant::now();
    if let Err(MobileError::Rejected(error)) = &mobile {
        return Err(error.clone());
    }
    if let Ok(rows) = &mut mobile {
        populate_cached_destination_tc(rows, &STOPS);
    }
    let legacy = if mobile.is_err() && legacy_direction_matches(stop_code, direction) {
        let legacy = legacy_departures(stop_code).await;
        received_at = Instant::now();
        legacy
    } else {
        Ok(Vec::new())
    };
    let (rows, fresh) = resolve_departures(mobile, legacy, stale.as_deref())?;
    if fresh {
        ETAS.lock()
            .await
            .get_or_insert_with(EtaCache::default)
            .insert(code, direction, received_at, rows.clone());
    }
    Ok(rows)
}

fn mobile_stop_code(code: &str, direction: Direction) -> &str {
    match (code, direction) {
        ("WMT", Direction::Westbound) => "WM",
        ("HVT_B" | "HVT_K", _) => "HVT",
        _ => code,
    }
}

fn legacy_direction_matches(code: &str, direction: Direction) -> bool {
    match direction {
        Direction::Westbound => code.ends_with('W'),
        Direction::Eastbound => code.ends_with('E'),
    }
}

fn populate_cached_destination_tc(rows: &mut [Departure], cache: &Mutex<Option<Arc<Vec<Stop>>>>) {
    if let Some(cache) = cache.try_lock() {
        if let Some(stops) = &*cache {
            populate_destination_tc(rows, stops);
        }
    }
}

fn populate_destination_tc(rows: &mut [Departure], stops: &[Stop]) {
    for row in rows {
        let code = match row.destination_code.as_str() {
            "WM" => "WMT",
            "HVT" => "HVT_B",
            code => code,
        };
        if let Some(stop) = stops
            .iter()
            .find(|stop| stop.code == code && !stop.name_tc.is_empty())
        {
            row.destination_tc.clone_from(&stop.name_tc);
        } else if let Some(name_tc) = terminus_tc(code) {
            row.destination_tc = name_tc.to_owned();
        }
    }
}

/// Termini and depots missing from the passenger stop list still get Chinese
/// destination names instead of the API's English fallback.
fn terminus_tc(code: &str) -> Option<&'static str> {
    Some(match code {
        "KTT" => "堅尼地城總站",
        "SKT" => "筲箕灣總站",
        "HVT" => "跑馬地總站",
        "WMT" => "上環總站",
        "WST" => "石塘咀總站",
        "TST" => "銅鑼灣總站",
        "NPT" => "北角總站",
        "WSD" => "屈地街車廠",
        "SWHD" | "SWH" => "西灣河車廠",
        _ => return None,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum MobileError {
    Rejected(String),
    Retryable(String),
}

impl From<String> for MobileError {
    fn from(error: String) -> Self {
        Self::Retryable(error)
    }
}

impl From<&str> for MobileError {
    fn from(error: &str) -> Self {
        Self::Retryable(error.to_owned())
    }
}

fn http_error(status: reqwest::StatusCode) -> MobileError {
    let message = format!("電車 ETA 服務錯誤：{status}");
    if status == reqwest::StatusCode::NOT_FOUND {
        MobileError::Rejected(message)
    } else {
        MobileError::Retryable(message)
    }
}

async fn mobile_departures(
    code: &str,
    direction: Direction,
) -> Result<Vec<Departure>, MobileError> {
    static CLIENT: std::sync::LazyLock<reqwest::Client> =
        std::sync::LazyLock::new(reqwest::Client::new);
    let response = CLIENT
        .get(format!(
            "https://api.hktramways.com/api/v1/tram-eta/{code}/{}",
            direction.as_str()
        ))
        .header(reqwest::header::ACCEPT, "application/json")
        .header(reqwest::header::ACCEPT_LANGUAGE, "en")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| format!("電車 ETA 連線失敗：{error}"))?;
    if !response.status().is_success() {
        return Err(http_error(response.status()));
    }
    let text = response.text().await.map_err(|error| error.to_string())?;
    parse_mobile_departures(&text)
}

fn resolve_departures(
    mobile: Result<Vec<Departure>, MobileError>,
    legacy: Result<Vec<Departure>, String>,
    stale: Option<&[Departure]>,
) -> Result<(Vec<Departure>, bool), String> {
    match mobile {
        Ok(rows) => Ok((rows, true)),
        Err(MobileError::Rejected(error)) => Err(error),
        Err(MobileError::Retryable(mobile_error)) => match legacy {
            Ok(rows) if !rows.is_empty() => Ok((rows, true)),
            legacy => {
                if let Some(rows) = stale {
                    return Ok((rows.to_vec(), false));
                }
                let legacy_error = legacy.err().unwrap_or_else(|| "沒有預測".to_owned());
                Err(format!("{mobile_error}；舊版電車 ETA：{legacy_error}"))
            }
        },
    }
}

#[derive(Deserialize)]
struct MobileResponse {
    success: bool,
    data: Option<MobileData>,
    message: Option<String>,
}

#[derive(Deserialize)]
struct MobileData {
    etas: Vec<MobileDeparture>,
}

#[derive(Deserialize)]
struct MobileDeparture {
    destination_code: String,
    destination: String,
    arriving_in: serde_json::Value,
    eta_type: EtaType,
    estimated_arrival_time: Option<String>,
    tram_no: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum EtaType {
    Actual,
    Scheduled,
}

fn parse_mobile_departures(text: &str) -> Result<Vec<Departure>, MobileError> {
    let response: MobileResponse = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if !response.success {
        return Err(MobileError::Rejected(
            response
                .message
                .unwrap_or_else(|| "電車 ETA 請求失敗".to_owned()),
        ));
    }
    response
        .data
        .ok_or("電車 ETA 缺少 data")?
        .etas
        .into_iter()
        .map(|row| {
            let minutes = match row.arriving_in {
                serde_json::Value::Number(number) => number.as_i64(),
                serde_json::Value::String(text) if text == "ARRIVED" => Some(0),
                serde_json::Value::String(text) => text.parse::<i64>().ok(),
                _ => None,
            }
            .filter(|minutes| *minutes >= 0)
            .ok_or("無效電車到站分鐘數")?;
            Ok(Departure {
                destination_code: row.destination_code,
                destination_en: row.destination.clone(),
                destination_tc: row.destination,
                minutes_until: minutes,
                scheduled: matches!(row.eta_type, EtaType::Scheduled),
                estimated_arrival_time: row.estimated_arrival_time,
                tram_no: row.tram_no,
            })
        })
        .collect()
}

async fn legacy_departures(stop_code: &str) -> Result<Vec<Departure>, String> {
    let xml = super::get_text(
        &format!(
            "{SITE}nextTram/geteat.php?stop_code={}",
            urlencoding::encode(stop_code)
        ),
        SITE,
    )
    .await?;
    parse_departures(&xml)
}

fn parse_stops(js: &str) -> Result<Vec<Stop>, String> {
    let mut stops = Vec::new();
    for name in ["stopsArrayEB", "stopsArrayWB"] {
        let section = js
            .split_once(&format!("var {name} = ["))
            .and_then(|(_, tail)| tail.split_once("];"))
            .map(|(array, _)| array)
            .ok_or("找不到電車站列表")?;
        for line in section
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with('['))
        {
            let line = line.trim_end_matches(',').replace("\\'", "'");
            let (code, name_en, name_tc, _name_sc, lat, lon): (
                String,
                String,
                String,
                String,
                f64,
                f64,
            ) = serde_json::from_str(&line).map_err(|error| error.to_string())?;
            if code.is_empty()
                || !lat.is_finite()
                || !lon.is_finite()
                || !(-90.0..=90.0).contains(&lat)
                || !(-180.0..=180.0).contains(&lon)
            {
                return Err("電車站座標或代碼錯誤".to_owned());
            }
            if !stops.iter().any(|stop: &Stop| stop.code == code) {
                stops.push(Stop {
                    code,
                    name_en,
                    name_tc,
                    lat,
                    lon,
                });
            }
        }
    }
    if stops.is_empty() {
        return Err("電車站列表為空".to_owned());
    }
    Ok(stops)
}

fn decode_xml(value: &str) -> Result<String, String> {
    let mut output = String::new();
    let mut rest = value;
    while let Some((prefix, tail)) = rest.split_once('&') {
        output.push_str(prefix);
        let (entity, tail) = tail.split_once(';').ok_or("XML entity 缺少結尾")?;
        let character = match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            other => {
                let number = if let Some(hex) = other.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    other
                        .strip_prefix('#')
                        .and_then(|number| number.parse().ok())
                };
                number.and_then(char::from_u32).ok_or("無效 XML entity")?
            }
        };
        output.push(character);
        rest = tail;
    }
    output.push_str(rest);
    Ok(output)
}

fn attributes(mut text: &str) -> Result<HashMap<String, String>, String> {
    let mut result = HashMap::new();
    while !text.trim().is_empty() {
        text = text.trim_start();
        let end = text
            .find(|c: char| c == '=' || c.is_whitespace())
            .ok_or("XML attribute 缺少值")?;
        let name = &text[..end];
        text = text[end..]
            .trim_start()
            .strip_prefix('=')
            .ok_or("XML attribute 缺少等號")?
            .trim_start();
        let quote = text.chars().next().ok_or("XML attribute 缺少引號")?;
        if quote != '\'' && quote != '"' {
            return Err("XML attribute 缺少引號".to_owned());
        }
        text = &text[1..];
        let end = text.find(quote).ok_or("XML attribute 缺少結尾引號")?;
        if name.is_empty()
            || result
                .insert(name.to_owned(), decode_xml(&text[..end])?)
                .is_some()
        {
            return Err("無效或重複 XML attribute".to_owned());
        }
        text = &text[end + 1..];
    }
    Ok(result)
}

fn parse_departures(xml: &str) -> Result<Vec<Departure>, String> {
    let mut xml = xml.trim().trim_start_matches('\u{feff}');
    if xml.starts_with("<?xml ") {
        xml = xml.split_once("?>").ok_or("XML declaration 錯誤")?.1.trim();
    }
    if xml == "<root/>" || xml == "<root />" {
        return Ok(Vec::new());
    }
    let mut body = xml
        .strip_prefix("<root>")
        .and_then(|s| s.strip_suffix("</root>"))
        .ok_or("無效電車 XML root")?
        .trim();
    let mut departures = Vec::new();
    while !body.is_empty() {
        let tail = body
            .strip_prefix("<metadata")
            .ok_or("無效電車 XML metadata")?;
        if !tail.starts_with(char::is_whitespace) {
            return Err("無效電車 XML metadata".to_owned());
        }
        let mut quote = None;
        let end = tail
            .char_indices()
            .find_map(|(index, c)| {
                if let Some(q) = quote {
                    if c == q {
                        quote = None;
                    }
                } else if c == '\'' || c == '"' {
                    quote = Some(c);
                } else if c == '>' {
                    return Some(index);
                }
                None
            })
            .ok_or("XML metadata 缺少結尾")?;
        let tag = tail[..end].trim_end();
        let attrs = attributes(tag.trim_end_matches('/'))?;
        body = tail[end + 1..].trim_start();
        if !tag.ends_with('/') {
            body = body
                .strip_prefix("</metadata>")
                .ok_or("XML metadata 缺少 closing tag")?
                .trim_start();
        }
        let get = |name: &str| {
            attrs
                .get(name)
                .cloned()
                .ok_or_else(|| format!("XML 缺少 {name}"))
        };
        let seconds: i64 = get("arrive_in_second")?
            .parse()
            .map_err(|_| "無效電車到站秒數")?;
        let arrived = get("is_arrived")?;
        if arrived != "0" && arrived != "1" {
            return Err("無效電車到站狀態".to_owned());
        }
        departures.push(Departure {
            scheduled: false,
            estimated_arrival_time: None,
            tram_no: None,
            destination_code: get("dest_stop_code")?,
            destination_en: get("tram_dest_en")?,
            destination_tc: get("tram_dest_tc")?,
            minutes_until: if arrived == "1" {
                0
            } else {
                ((seconds as f64 / 60.0).round() as i64).max(1)
            },
        });
    }
    Ok(departures)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actual() -> Vec<Departure> {
        parse_mobile_departures(include_str!("fixtures/tram_mobile_actual.json")).unwrap()
    }

    #[test]
    fn maps_website_codes_to_directional_mobile_cache_keys() {
        assert_eq!(mobile_stop_code("WMT", Direction::Westbound), "WM");
        assert_eq!(mobile_stop_code("WMT", Direction::Eastbound), "WMT");
        for direction in [Direction::Eastbound, Direction::Westbound] {
            for code in ["HVT_B", "HVT_K", "HVT"] {
                assert_eq!(mobile_stop_code(code, direction), "HVT");
            }
            for code in ["WM", "01E", "10W", "KTT", "SKT", "105", ""] {
                assert_eq!(mobile_stop_code(code, direction), code);
            }
        }
        let mut cache = EtaCache::default();
        let now = Instant::now();
        cache.insert(
            mobile_stop_code("WMT", Direction::Westbound),
            Direction::Westbound,
            now,
            actual(),
        );
        assert!(cache.fresh("WM", Direction::Westbound, now).is_some());
        assert!(cache.fresh("WMT", Direction::Eastbound, now).is_none());
    }

    #[test]
    fn parses_captured_mobile_predictions() {
        let rows = actual();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].minutes_until, 0);
        assert!(!rows[0].scheduled);
        assert_eq!(rows[0].destination_code, "WST");
        assert_eq!(rows[0].destination_en, "Shek Tong Tsui");
        assert_eq!(rows[0].destination_tc, rows[0].destination_en);
        assert!(rows[0].estimated_arrival_time.is_some());
        assert_eq!(rows[0].tram_no, None);
        let rows =
            parse_mobile_departures(include_str!("fixtures/tram_mobile_scheduled.json")).unwrap();
        assert_eq!(rows[0].minutes_until, 1);
        assert!(rows[0].scheduled);
        assert_eq!(rows[0].estimated_arrival_time, None);
        assert_eq!(rows[0].tram_no, Some(911));
    }

    #[test]
    fn traditional_chinese_destinations_use_stop_metadata_or_english() {
        let mut rows = actual();
        let mut stops = parse_stops(include_str!("fixtures/tram_stops_sample.js")).unwrap();
        stops.push(Stop {
            code: "WMT".to_owned(),
            name_en: "Western Market".to_owned(),
            name_tc: "上環總站".to_owned(),
            lat: 22.0,
            lon: 114.0,
        });
        stops.push(Stop {
            code: "HVT_B".to_owned(),
            name_en: "Happy Valley".to_owned(),
            name_tc: "跑馬地總站".to_owned(),
            lat: 22.0,
            lon: 114.0,
        });
        rows[0].destination_code = "SKT".to_owned();
        rows[1].destination_code = "WM".to_owned();
        rows[2].destination_code = "HVT".to_owned();
        populate_destination_tc(&mut rows, &stops);
        assert_eq!(rows[0].destination_tc, "筲箕灣總站");
        assert_eq!(rows[1].destination_tc, "上環總站");
        assert_eq!(rows[2].destination_tc, "跑馬地總站");
        assert_eq!(rows[0].destination_en, "Shek Tong Tsui");
        // Termini absent from the passenger stop list use the static table.
        let mut depot = actual();
        depot[0].destination_code = "WSD".to_owned();
        populate_destination_tc(&mut depot, &[]);
        assert_eq!(depot[0].destination_tc, "屈地街車廠");
        let mut unknown = actual();
        unknown[0].destination_code = "XXX".to_owned();
        populate_destination_tc(&mut unknown, &[]);
        assert_eq!(unknown[0].destination_tc, unknown[0].destination_en);
        populate_destination_tc(&mut [], &stops);
    }

    #[test]
    fn cold_or_busy_metadata_cache_does_not_block_predictions() {
        let cache = Mutex::new(None);
        let mut rows = actual();
        populate_cached_destination_tc(&mut rows, &cache);
        assert_eq!(rows[0].destination_tc, rows[0].destination_en);
        let mut guard = cache.try_lock().unwrap();
        *guard = Some(Arc::new(vec![Stop {
            code: "WST".to_owned(),
            name_en: "Shek Tong Tsui".to_owned(),
            name_tc: "石塘咀總站".to_owned(),
            lat: 22.0,
            lon: 114.0,
        }]));
        populate_cached_destination_tc(&mut rows, &cache);
        assert_eq!(rows[0].destination_tc, rows[0].destination_en);
        drop(guard);
        populate_cached_destination_tc(&mut rows, &cache);
        assert_eq!(rows[0].destination_tc, "石塘咀總站");
    }

    #[test]
    fn mobile_empty_optional_and_invalid_payloads() {
        assert!(
            parse_mobile_departures(r#"{"success":true,"data":{"etas":[]}}"#)
                .unwrap()
                .is_empty()
        );
        let mut value: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/tram_mobile_actual.json")).unwrap();
        let row = &mut value["data"]["etas"][0];
        row.as_object_mut()
            .unwrap()
            .remove("estimated_arrival_time");
        row["unknown_field"] = serde_json::json!(true);
        row["arriving_in"] = serde_json::json!("7");
        let rows = parse_mobile_departures(&value.to_string()).unwrap();
        assert_eq!(rows[0].minutes_until, 7);
        assert_eq!(rows[0].estimated_arrival_time, None);
        for invalid in [
            serde_json::json!(null),
            serde_json::json!(true),
            serde_json::json!(1.5),
            serde_json::json!(-1),
            serde_json::json!("soon"),
            serde_json::json!("-2"),
            serde_json::json!(18446744073709551615_u64),
        ] {
            value["data"]["etas"][0]["arriving_in"] = invalid;
            assert!(parse_mobile_departures(&value.to_string()).is_err());
        }
        for invalid in [
            "",
            "<html>error</html>",
            r#"{"success":true}"#,
            r#"{"success":false}"#,
            r#"{"success":true,"data":{"etas":[{}]}}"#,
        ] {
            assert!(parse_mobile_departures(invalid).is_err());
        }
        assert_eq!(
            parse_mobile_departures(include_str!("fixtures/tram_mobile_not_found.json"))
                .unwrap_err(),
            MobileError::Rejected("Station code '10W' not found in eastbound routes".to_owned())
        );
    }

    #[test]
    fn definitive_rejections_never_fall_back() {
        let rows = actual();
        let rejection =
            parse_mobile_departures(include_str!("fixtures/tram_mobile_not_found.json"));
        assert!(matches!(&rejection, Err(MobileError::Rejected(_))));
        assert_eq!(
            resolve_departures(rejection, Ok(rows.clone()), Some(&rows)),
            Err("Station code '10W' not found in eastbound routes".to_owned())
        );
        let error = http_error(reqwest::StatusCode::NOT_FOUND);
        assert!(matches!(&error, MobileError::Rejected(_)));
        assert!(resolve_departures(Err(error), Ok(rows.clone()), Some(&rows)).is_err());
        assert!(matches!(
            http_error(reqwest::StatusCode::INTERNAL_SERVER_ERROR),
            MobileError::Retryable(_)
        ));
        assert!(matches!(
            parse_mobile_departures("invalid JSON"),
            Err(MobileError::Retryable(_))
        ));
    }

    #[test]
    fn transient_http_failures_use_legacy_then_stale() {
        let rows = actual();
        for status in [
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            reqwest::StatusCode::REQUEST_TIMEOUT,
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
        ] {
            assert!(matches!(http_error(status), MobileError::Retryable(_)));
            assert_eq!(
                resolve_departures(Err(http_error(status)), Ok(rows.clone()), None),
                Ok((rows.clone(), true))
            );
            assert_eq!(
                resolve_departures(Err(http_error(status)), Ok(Vec::new()), Some(&rows)),
                Ok((rows.clone(), false))
            );
        }
    }

    #[test]
    fn legacy_requires_a_matching_direction_suffix() {
        assert!(legacy_direction_matches("01E", Direction::Eastbound));
        assert!(legacy_direction_matches("10W", Direction::Westbound));
        assert!(!legacy_direction_matches("01E", Direction::Westbound));
        assert!(!legacy_direction_matches("10W", Direction::Eastbound));
        for code in ["KTT", "WMT", "SKT", "105", "HVT", "WM", ""] {
            for direction in [Direction::Westbound, Direction::Eastbound] {
                assert!(!legacy_direction_matches(code, direction));
            }
        }
        let rows = actual();
        assert_eq!(
            resolve_departures(Err("mobile".into()), Ok(Vec::new()), Some(&rows)),
            Ok((rows, false))
        );
    }

    #[test]
    fn cache_expires_and_isolates_codes_and_directions() {
        let mut cache = EtaCache::default();
        let now = Instant::now();
        assert!(cache.fresh("WM", Direction::Westbound, now).is_none());
        cache.insert("WM", Direction::Westbound, now, actual());
        assert_eq!(
            cache.fresh("WM", Direction::Westbound, now).unwrap().len(),
            3
        );
        assert!(cache.fresh("WM", Direction::Eastbound, now).is_none());
        assert!(cache.fresh("HVT", Direction::Westbound, now).is_none());
        assert!(cache
            .fresh(
                "WM",
                Direction::Westbound,
                now + ETA_TTL - Duration::from_nanos(1)
            )
            .is_some());
        assert!(cache
            .fresh("WM", Direction::Westbound, now + ETA_TTL)
            .is_none());
        assert!(cache.get("WM", Direction::Westbound).is_some());
        cache.insert("HVT", Direction::Eastbound, now, Vec::new());
        assert_eq!(
            cache.fresh("HVT", Direction::Eastbound, now),
            Some([].as_slice())
        );
        cache.insert("WM", Direction::Westbound, now + ETA_TTL, Vec::new());
        assert_eq!(
            cache.fresh("WM", Direction::Westbound, now + ETA_TTL),
            Some([].as_slice())
        );
    }

    #[test]
    fn fallback_prefers_mobile_then_legacy_then_stale() {
        let mobile = actual();
        let legacy = parse_departures(include_str!(
            "fixtures/tram_eta_synthetic_from_client_js.xml"
        ))
        .unwrap();
        assert_eq!(
            resolve_departures(Ok(mobile.clone()), Ok(legacy.clone()), Some(&[])),
            Ok((mobile.clone(), true))
        );
        assert_eq!(
            resolve_departures(Ok(Vec::new()), Ok(legacy.clone()), Some(&mobile)),
            Ok((Vec::new(), true))
        );
        assert_eq!(
            resolve_departures(Err("mobile".into()), Ok(legacy.clone()), Some(&mobile)),
            Ok((legacy, true))
        );
        for legacy in [Ok(Vec::new()), Err("legacy".into())] {
            assert_eq!(
                resolve_departures(Err("mobile".into()), legacy.clone(), Some(&mobile)),
                Ok((mobile.clone(), false))
            );
            assert_eq!(
                resolve_departures(Err("mobile".into()), legacy.clone(), Some(&[])),
                Ok((Vec::new(), false))
            );
            let error = resolve_departures(Err("mobile".into()), legacy, None).unwrap_err();
            assert!(error.contains("mobile"));
            assert!(error.contains("legacy") || error.contains("沒有預測"));
        }
        assert_eq!(Direction::Westbound.as_str(), "westbound");
        assert_eq!(Direction::Eastbound.as_str(), "eastbound");
    }

    #[test]
    fn parses_real_stops_and_empty_predictions() {
        let stops = parse_stops(include_str!("fixtures/tram_stops_sample.js")).unwrap();
        assert_eq!(stops.len(), 3);
        assert_eq!(stops[0].code, "SKT");
        assert_eq!(stops[0].lat, 22.277781);
        assert!(
            parse_departures(include_str!("fixtures/tram_eta_real_empty.xml"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parses_synthetic_client_schema() {
        let rows = parse_departures(include_str!(
            "fixtures/tram_eta_synthetic_from_client_js.xml"
        ))
        .unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].minutes_until, 2);
        assert_eq!(rows[0].destination_en, "Western Market & Terminus");
        assert_eq!(rows[1].minutes_until, 0);
        assert_eq!(rows[2].minutes_until, 1);
    }

    #[test]
    fn rejects_bad_payloads() {
        for xml in [
            "",
            "<html>403</html>",
            "<root><metadata /></root>",
            "<root><metadata arrive_in_second='oops'/></root>",
            "<root><metadata x='1></root>",
        ] {
            assert!(parse_departures(xml).is_err(), "{xml}");
        }
        assert!(parse_stops("").is_err());
        assert!(parse_stops("var stopsArrayEB = [];var stopsArrayWB = [];").is_err());
        assert_eq!(
            decode_xml("&#x9999;&#28207;&apos;&quot;").unwrap(),
            "香港'\""
        );
        assert!(decode_xml("&unknown;").is_err());
    }

    #[test]
    #[ignore = "requires HK_TRAM_STOPS pointing to the downloaded googleMap.js"]
    fn parses_full_downloaded_stop_list() -> Result<(), String> {
        let path = std::env::var("HK_TRAM_STOPS").map_err(|error| error.to_string())?;
        let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        let stops = parse_stops(&text)?;
        assert!(stops.len() > 100);
        assert!(stops.iter().any(|stop| stop.code == "70W"));
        println!("Full real tram list: {} stops", stops.len());
        Ok(())
    }
}
