use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::get_json;

const BASE: &str = "https://rt.data.gov.hk/v1/transport/mtr/lrt/getSchedule";
const CSV: &str = include_str!("../../data/light_rail_routes_and_stops.csv");
const COORDINATES: &str = include_str!("../../data/lrt_stop_coords.csv");

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Station {
    pub id: String,
    pub chinese: String,
    pub english: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Route {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_no: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub dest_ch: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub dest_en: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub time_ch: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub train_length: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, Default)]
pub struct Platform {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub platform_id: String,
    #[serde(default)]
    pub route_list: Vec<Route>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Schedule {
    #[serde(default)]
    pub platform_list: Vec<Platform>,
}

#[derive(Debug, Deserialize)]
struct CoordinateRow {
    code: String,
    #[serde(rename = "zh")]
    _zh: String,
    #[serde(rename = "en")]
    _en: String,
    lat: f64,
    lon: f64,
}

pub fn coordinates() -> Result<BTreeMap<String, (f64, f64)>, String> {
    csv::Reader::from_reader(COORDINATES.as_bytes())
        .deserialize()
        .map(|row| {
            let row: CoordinateRow = row.map_err(|error| error.to_string())?;
            Ok((row.code, (row.lat, row.lon)))
        })
        .collect()
}

pub fn stations() -> Result<Vec<Station>, String> {
    let coordinates = coordinates()?;
    let mut reader = csv::ReaderBuilder::new().from_reader(CSV.as_bytes());
    let headers = reader.headers().map_err(|error| error.to_string())?.clone();
    let col = |name: &str| {
        headers.iter().position(|header| {
            header
                .trim_start_matches('\u{feff}')
                .eq_ignore_ascii_case(name)
        })
    };
    let id_col = col("Stop ID").ok_or("找不到輕鐵車站代碼欄位")?;
    let zh_col = col("Chinese Name").ok_or("找不到輕鐵中文站名欄位")?;
    let en_col = col("English Name").ok_or("找不到輕鐵英文站名欄位")?;
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|error| error.to_string())?;
        let id = record.get(id_col).unwrap_or_default().to_owned();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let coordinate = coordinates.get(&id).copied();
        result.push(Station {
            id,
            chinese: record.get(zh_col).unwrap_or_default().to_owned(),
            english: record.get(en_col).unwrap_or_default().to_owned(),
            lat: coordinate.map(|coordinate| coordinate.0),
            lon: coordinate.map(|coordinate| coordinate.1),
        });
    }
    Ok(result)
}

pub fn arrival_minutes(time: &str) -> Option<i64> {
    match time.trim() {
        "即將抵達" | "即將到達" | "正在離開" => Some(0),
        time => time
            .strip_suffix("分鐘")?
            .trim()
            .parse()
            .ok()
            .filter(|minutes| *minutes >= 0),
    }
}

#[cfg(test)]
pub fn parse_schedule(json: &str) -> Result<Schedule, String> {
    serde_json::from_str(json)
        .map(filter_schedule)
        .map_err(|error| error.to_string())
}

pub async fn schedule(station_id: &str) -> Result<Schedule, String> {
    get_json(&format!(
        "{BASE}?station_id={}",
        urlencoding::encode(station_id)
    ))
    .await
    .map(filter_schedule)
}

fn filter_schedule(mut schedule: Schedule) -> Schedule {
    for platform in &mut schedule.platform_list {
        platform
            .route_list
            .retain(|route| !route.time_ch.trim().is_empty());
    }
    schedule
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_stations_have_plausible_coordinates() {
        let stations = stations().unwrap();
        let coordinates = coordinates().unwrap();
        assert_eq!(stations.len(), 68);
        assert_eq!(coordinates.len(), stations.len());
        for station in stations {
            let (lat, lon) = coordinates.get(&station.id).expect(&station.english);
            assert!((22.35..22.48).contains(lat));
            assert!((113.94..114.05).contains(lon));
        }
        assert!(!coordinates.contains_key("unknown"));
    }

    #[test]
    fn parses_arrival_minutes_and_unknown_status() {
        assert_eq!(arrival_minutes(" 5 分鐘 "), Some(5));
        assert_eq!(arrival_minutes("即將抵達"), Some(0));
        assert_eq!(arrival_minutes("正在離開"), Some(0));
        assert_eq!(arrival_minutes(""), None);
        assert_eq!(arrival_minutes("服務暫停"), None);
    }

    #[test]
    fn parses_and_deduplicates_light_rail_stations() {
        let stations = stations().unwrap();
        assert_eq!(
            stations
                .iter()
                .filter(|station| station.id == "920")
                .count(),
            1
        );
        assert_eq!(stations[0].chinese, "三聖");
    }

    #[test]
    fn every_light_rail_stop_has_coordinates() {
        let missing = stations()
            .unwrap()
            .into_iter()
            .filter(|station| station.lat.is_none() || station.lon.is_none())
            .map(|station| station.id)
            .collect::<Vec<_>>();
        assert!(
            missing.is_empty(),
            "LRT stops missing coordinates: {missing:?}"
        );
    }

    #[test]
    fn parses_light_rail_schedule() {
        let schedule = parse_schedule(include_str!("fixtures/lrt_station_1.json")).unwrap();
        let platform = schedule
            .platform_list
            .iter()
            .find(|platform| platform.platform_id == "3")
            .unwrap();
        let route = platform
            .route_list
            .iter()
            .find(|route| route.route_no == "615")
            .unwrap();
        assert_eq!(route.time_ch, "5 分鐘");
        assert_eq!(route.train_length, "1");
        assert!(schedule
            .platform_list
            .iter()
            .flat_map(|platform| &platform.route_list)
            .all(|route| !route.time_ch.is_empty()));
        assert!(schedule
            .platform_list
            .iter()
            .find(|platform| platform.platform_id == "2")
            .unwrap()
            .route_list
            .is_empty());
    }
}
