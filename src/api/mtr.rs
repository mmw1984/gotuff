use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::get_json;

const BASE: &str = "https://rt.data.gov.hk/v1/transport/mtr/getSchedule.php";
const CSV: &str = include_str!("../../data/mtr_lines_and_stations.csv");
const COORDINATES: &str = include_str!("../../data/mtr_station_coords.csv");

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Station {
    pub code: String,
    pub chinese: String,
    pub english: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Line {
    pub code: String,
    pub name: String,
    pub colour: String,
    pub stations: Vec<Station>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Train {
    #[serde(default)]
    pub dest: String,
    #[serde(default)]
    pub plat: String,
    #[serde(default)]
    pub time: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub ttnt: String,
}

impl Train {
    pub fn minutes(&self) -> Option<i64> {
        self.ttnt
            .parse::<i64>()
            .ok()
            .map(|minutes| minutes.max(0))
            .or_else(|| super::minutes_until(Some(&self.time)))
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Schedule {
    #[serde(default, rename = "UP")]
    pub up: Vec<Train>,
    #[serde(default, rename = "DOWN")]
    pub down: Vec<Train>,
}

#[derive(Debug, Deserialize)]
struct Response {
    #[serde(default)]
    data: HashMap<String, Schedule>,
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

fn station_coordinates() -> Result<HashMap<String, (f64, f64)>, String> {
    csv::Reader::from_reader(COORDINATES.as_bytes())
        .deserialize()
        .map(|row| {
            let row: CoordinateRow = row.map_err(|error| error.to_string())?;
            Ok((row.code, (row.lat, row.lon)))
        })
        .collect()
}

pub fn lines() -> Result<Vec<Line>, String> {
    let coordinates = station_coordinates()?;
    let mut records: csv::Reader<&[u8]> = csv::ReaderBuilder::new().from_reader(CSV.as_bytes());
    let headers = records
        .headers()
        .map_err(|error| error.to_string())?
        .clone();
    let column = |name: &str| {
        headers.iter().position(|header| {
            header
                .trim_start_matches('\u{feff}')
                .eq_ignore_ascii_case(name)
        })
    };
    let line_col = column("Line Code").ok_or("找不到路線欄位")?;
    let dir_col = column("Direction").ok_or("找不到方向欄位")?;
    let code_col = column("Station Code").ok_or("找不到車站代碼欄位")?;
    let zh_col = column("Chinese Name").ok_or("找不到中文站名欄位")?;
    let en_col = column("English Name").ok_or("找不到英文站名欄位")?;
    let mut grouped: BTreeMap<String, Vec<Station>> = BTreeMap::new();
    let mut seen = HashSet::new();
    for record in records.records() {
        let record = record.map_err(|error| error.to_string())?;
        let direction = record.get(dir_col).unwrap_or_default();
        if direction != "DT" && !direction.ends_with("-DT") {
            continue;
        }
        let line = record.get(line_col).unwrap_or_default().to_owned();
        let code = record.get(code_col).unwrap_or_default().to_owned();
        if code.is_empty() || !seen.insert((line.clone(), code.clone())) {
            continue;
        }
        let coordinate = coordinates.get(&code).copied();
        grouped.entry(line).or_default().push(Station {
            code,
            chinese: record.get(zh_col).unwrap_or_default().to_owned(),
            english: record.get(en_col).unwrap_or_default().to_owned(),
            lat: coordinate.map(|coordinate| coordinate.0),
            lon: coordinate.map(|coordinate| coordinate.1),
        });
    }
    Ok(grouped
        .into_iter()
        .map(|(code, stations)| Line {
            name: line_name(&code).to_owned(),
            colour: line_colour(&code).to_owned(),
            code,
            stations,
        })
        .collect())
}

#[cfg(test)]
pub fn parse_schedule(json: &str, line: &str, station: &str) -> Result<Schedule, String> {
    let response: Response = serde_json::from_str(json).map_err(|error| error.to_string())?;
    response
        .data
        .get(&format!("{line}-{station}"))
        .cloned()
        .ok_or_else(|| "暫時未有班次資料".to_owned())
}

pub async fn schedule(line: &str, station: &str) -> Result<Schedule, String> {
    let response: Response = get_json(&format!("{BASE}?line={line}&sta={station}")).await?;
    response
        .data
        .get(&format!("{line}-{station}"))
        .cloned()
        .ok_or_else(|| "暫時未有班次資料".to_owned())
}

pub fn line_name(code: &str) -> &str {
    match code {
        "AEL" => "機場快綫",
        "TCL" => "東涌線",
        "TML" => "屯馬線",
        "TKL" => "將軍澳線",
        "TWL" => "荃灣線",
        "ISL" => "港島線",
        "KTL" => "觀塘線",
        "EAL" => "東鐵線",
        "SIL" => "南港島線",
        "DRL" => "迪士尼綫",
        _ => code,
    }
}

pub fn line_colour(code: &str) -> &'static str {
    let name = code.trim().replace('綫', "線");
    super::rail_data::MTR_LINES
        .iter()
        .find(|line| {
            line.code.eq_ignore_ascii_case(&name) || line.name_zh.replace('綫', "線") == name
        })
        .map_or("#64748b", |line| line.colour)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_line_colours_support_codes_and_chinese_variants() {
        for (code, name, colour) in [
            ("KTL", "觀塘線", "#00AB4E"),
            ("TWL", "荃灣線", "#ED1D24"),
            ("ISL", "港島線", "#007DC5"),
            ("TKL", "將軍澳線", "#7D499D"),
            ("TCL", "東涌線", "#F7943E"),
            ("AEL", "機場快綫", "#00888A"),
            ("DRL", "迪士尼綫", "#F173AC"),
            ("EAL", "東鐵線", "#5EB7E8"),
            ("TML", "屯馬線", "#923011"),
            ("SIL", "南港島線", "#BAC429"),
        ] {
            for alias in [
                code.to_owned(),
                code.to_lowercase(),
                name.to_owned(),
                name.replace('綫', "線"),
                format!(" {code} "),
            ] {
                assert_eq!(line_colour(&alias), colour, "{alias}");
            }
        }
    }

    #[test]
    fn unknown_and_empty_lines_use_fallback_colour() {
        for name in ["", " ", "UNKNOWN", "未知線"] {
            assert_eq!(line_colour(name), "#64748b");
        }
    }

    #[test]
    fn parses_station_csv_and_deduplicates_each_line() {
        let lines = lines().unwrap();
        let tko = lines.iter().find(|line| line.code == "TKL").unwrap();
        assert_eq!(
            tko.stations
                .iter()
                .filter(|station| station.code == "TKO")
                .count(),
            1
        );
        assert_eq!(
            tko.stations
                .iter()
                .find(|station| station.code == "TKO")
                .unwrap()
                .chinese,
            "將軍澳"
        );
        let main_line_end = tko
            .stations
            .iter()
            .position(|station| station.code == "TKO")
            .unwrap();
        let branch_station = tko
            .stations
            .iter()
            .position(|station| station.code == "LHP")
            .unwrap();
        assert!(branch_station > main_line_end);
        assert_eq!(tko.stations[branch_station].chinese, "康城");

        let east_rail = lines.iter().find(|line| line.code == "EAL").unwrap();
        let lok_ma_chau = east_rail
            .stations
            .iter()
            .find(|station| station.code == "LMC")
            .unwrap();
        assert_eq!(lok_ma_chau.chinese, "落馬洲");
    }

    #[test]
    fn every_mtr_station_has_coordinates() {
        let missing = lines()
            .unwrap()
            .into_iter()
            .flat_map(|line| line.stations)
            .filter(|station| station.lat.is_none() || station.lon.is_none())
            .map(|station| station.code)
            .collect::<Vec<_>>();
        assert!(
            missing.is_empty(),
            "MTR stations missing coordinates: {missing:?}"
        );
    }

    #[test]
    fn parses_mtr_train_schedule() {
        let schedule =
            parse_schedule(include_str!("fixtures/mtr_tkl_tko.json"), "TKL", "TKO").unwrap();
        assert_eq!(schedule.up[0].dest, "POA");
        assert_eq!(schedule.up[0].plat, "1");
        assert_eq!(schedule.up[0].minutes(), Some(0));
    }

    #[test]
    fn train_minutes_prefers_ttnt() {
        let train: Train = serde_json::from_str(r#"{"time":"invalid","ttnt":"3"}"#).unwrap();
        assert_eq!(train.minutes(), Some(3));
    }

    #[test]
    fn train_minutes_falls_back_to_hong_kong_time() {
        let hong_kong = chrono::FixedOffset::east_opt(8 * 60 * 60).unwrap();
        let time = (chrono::Utc::now() + chrono::Duration::minutes(5))
            .with_timezone(&hong_kong)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let train = Train {
            dest: String::new(),
            plat: String::new(),
            time,
            ttnt: String::new(),
        };
        assert!(matches!(train.minutes(), Some(4 | 5)));
    }
}
