use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::get_json;

const BASE: &str = "https://rt.data.gov.hk/v1/transport/mtr/lrt/getSchedule";
const CSV: &str = include_str!("../../data/light_rail_routes_and_stops.csv");

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Station {
    pub id: String,
    pub chinese: String,
    pub english: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Route {
    #[serde(default)]
    pub route_no: String,
    #[serde(default)]
    pub dest_ch: String,
    #[serde(default)]
    pub time_ch: String,
    #[serde(default)]
    pub train_length: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, Default)]
pub struct Platform {
    #[serde(default)]
    pub platform_id: String,
    #[serde(default)]
    pub route_list: Vec<Route>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Schedule {
    #[serde(default)]
    pub platform_list: Vec<Platform>,
}

pub fn stations() -> Result<Vec<Station>, String> {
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
        result.push(Station {
            id,
            chinese: record.get(zh_col).unwrap_or_default().to_owned(),
            english: record.get(en_col).unwrap_or_default().to_owned(),
        });
    }
    Ok(result)
}

#[cfg(test)]
pub fn parse_schedule(json: &str) -> Result<Schedule, String> {
    serde_json::from_str(json).map_err(|error| error.to_string())
}

pub async fn schedule(station_id: &str) -> Result<Schedule, String> {
    get_json(&format!(
        "{BASE}?station_id={}",
        urlencoding::encode(station_id)
    ))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn parses_light_rail_schedule() {
        let schedule = parse_schedule(
            r#"{"platform_list":[{"platform_id":"1","route_list":[{"route_no":"505","dest_ch":"三聖","time_ch":"2分鐘","train_length":"2卡"}]}]}"#,
        )
        .unwrap();
        assert_eq!(schedule.platform_list[0].route_list[0].route_no, "505");
        assert_eq!(schedule.platform_list[0].route_list[0].time_ch, "2分鐘");
    }
}
