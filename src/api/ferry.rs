//! Transport Department DATA.GOV.HK static GTFS, verified November 2026:
//! https://static.data.gov.hk/td/pt-headway-en/gtfs.zip and the individual UTF-8
//! CSV files at https://static.data.gov.hk/td/pt-headway-en/{file}.txt work:
//! routes, stops, trips, stop_times, calendar, calendar_dates, frequencies.
//! routes.route_type=4 selects ferries (agency_id=FERRY); stops includes WGS84
//! stop_lat/stop_lon. trips joins route_id/service_id/trip_id; stop_times supplies
//! departure_time and pickup_type. Calendar exceptions override weekday service.
//! Frequencies expand template trips with stop offsets; these are scheduled,
//! approximate headway departures, NOT real-time predictions. Missing departure
//! times and non-regular pickup (including pickup_type=1) are not advertised.
//! GTFS service times may exceed 24:00:00 and belong to the previous service day.
//! Successful parsed data is fetched once per process, without a ZIP dependency;
//! restart to refresh it. Fixtures are small, linked subsets of the real CSVs.
//! Queries cover the next 24 hours in Hong Kong (UTC+8), including earlier service
//! days for after-midnight trips. Invalid times/calendars fail rather than panic.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Utc};
use futures::lock::Mutex;
use serde::{Deserialize, Serialize};

const BASE: &str = "https://static.data.gov.hk/td/pt-headway-en/";
const ZH_BASE: &str = "https://static.data.gov.hk/td/pt-headway-tc/";
static DATA: Mutex<Option<Arc<Dataset>>> = Mutex::new(None);

/// GTFS merges the berths of one pier as "A (West Berth)|A (East Berth)".
/// Drops operator tags and the trailing berth note, then joins what differs.
pub fn clean_pier_name(raw: &str) -> String {
    let mut names: Vec<String> = Vec::new();
    for part in raw.split('|') {
        let mut name = part.replace("<BR>", " ");
        while let (Some(open), Some(close)) = (name.find('['), name.find(']')) {
            if close < open {
                break;
            }
            name.replace_range(open..=close, "");
        }
        let mut name = name.trim().to_owned();
        if name.ends_with(')') || name.ends_with('）') {
            if let Some(open) = name.rfind(|c| c == '(' || c == '（') {
                name.truncate(open);
            }
        }
        let name = name.trim().to_owned();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(" / ")
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Pier {
    pub stop_id: String,
    pub stop_name: String,
    #[serde(rename = "stop_lat")]
    pub lat: f64,
    #[serde(rename = "stop_lon")]
    pub lon: f64,
    /// Traditional Chinese pier name merged from the pt-headway-tc feed —
    /// empty when the TC dataset has no matching stop id.
    #[serde(default)]
    pub stop_name_zh: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Departure {
    pub route_id: String,
    pub route_name: String,
    pub trip_id: String,
    pub destination: String,
    pub departure_time: DateTime<Utc>,
    pub minutes_until: i64,
    pub approximate: bool,
    /// Traditional Chinese names merged from the pt-headway-tc dataset —
    /// empty when the TC feed has no matching id.
    #[serde(default)]
    pub route_name_zh: String,
    #[serde(default)]
    pub destination_zh: String,
}

#[derive(Debug, Deserialize)]
struct Route {
    route_id: String,
    route_long_name: String,
    route_type: String,
}

#[derive(Debug, Deserialize)]
struct TripRow {
    route_id: String,
    service_id: String,
    trip_id: String,
}

#[derive(Debug, Deserialize)]
struct StopTime {
    trip_id: String,
    departure_time: String,
    stop_id: String,
    stop_sequence: u32,
    #[serde(default)]
    pickup_type: String,
}

#[derive(Debug)]
struct Call {
    stop_id: String,
    seconds: Option<i64>,
    sequence: u32,
    pickup: bool,
}

#[derive(Debug, Deserialize)]
struct FrequencyRow {
    trip_id: String,
    start_time: String,
    end_time: String,
    headway_secs: i64,
    #[serde(default)]
    exact_times: String,
}

#[derive(Debug)]
struct Frequency {
    start: i64,
    end: i64,
    headway: i64,
    approximate: bool,
}

#[derive(Debug)]
struct Trip {
    route_id: String,
    service_id: String,
    calls: Vec<Call>,
    frequencies: Vec<Frequency>,
}

#[derive(Debug)]
struct Calendar {
    start: NaiveDate,
    end: NaiveDate,
    weekdays: [bool; 7],
}

#[derive(Debug, Deserialize)]
struct Exception {
    service_id: String,
    date: String,
    exception_type: String,
}

#[derive(Debug)]
struct Dataset {
    piers: Arc<Vec<Pier>>,
    routes: HashMap<String, String>,
    trips: BTreeMap<String, Trip>,
    calendars: HashMap<String, Calendar>,
    exceptions: HashMap<(String, NaiveDate), bool>,
    max_seconds: i64,
    routes_zh: HashMap<String, String>,
    piers_zh: HashMap<String, String>,
}

pub async fn piers() -> Result<Arc<Vec<Pier>>, String> {
    Ok(Arc::clone(&dataset().await?.piers))
}

/// Scheduled departures within [now, now + 24h], sorted and limited.
/// `now` is explicit for deterministic callers; use `chrono::Utc::now()` for live use.
pub async fn upcoming_departures(
    pier_id: &str,
    now: DateTime<Utc>,
    limit: usize,
) -> Result<Vec<Departure>, String> {
    dataset().await?.departures(pier_id, now, limit)
}

async fn dataset() -> Result<Arc<Dataset>, String> {
    let mut cache = DATA.lock().await;
    if let Some(data) = &*cache {
        return Ok(Arc::clone(data));
    }
    let fetch = |file: &str| {
        let url = format!("{BASE}{file}.txt");
        async move { super::get_text(&url, BASE).await }
    };
    let fetch_zh = |file: &str| {
        let url = format!("{ZH_BASE}{file}.txt");
        async move { super::get_text(&url, ZH_BASE).await }
    };
    let (routes, stops, trips, calendar, exceptions, frequencies) = futures::try_join!(
        fetch("routes"),
        fetch("stops"),
        fetch("trips"),
        fetch("calendar"),
        fetch("calendar_dates"),
        fetch("frequencies"),
    )?;
    // The TC mirror only carries display names — a failure must not cost
    // the whole timetable; fall back to the English names.
    let routes_zh = fetch_zh("routes").await.unwrap_or_default();
    let stops_zh = fetch_zh("stops").await.unwrap_or_default();
    let times = fetch("stop_times").await?;
    let mut parsed = Dataset::parse([
        &routes,
        &stops,
        &trips,
        &times,
        &calendar,
        &exceptions,
        &frequencies,
    ])?;
    // The English feed ships uppercase-only names; the TC mirror carries the
    // same ids with Chinese names, so nearby rows can render both languages.
    // A missing/partial TC file must never break departures — merge what parses.
    for row in reader(&routes_zh).deserialize::<Route>() {
        if let Ok(row) = row {
            if row.route_type == "4" {
                parsed.routes_zh.insert(row.route_id, row.route_long_name);
            }
        }
    }
    for row in reader(&stops_zh).deserialize::<Pier>() {
        if let Ok(row) = row {
            parsed.piers_zh.insert(row.stop_id, clean_pier_name(&row.stop_name));
        }
    }
    let piers: Vec<Pier> = parsed
        .piers
        .iter()
        .map(|pier| {
            let mut pier = pier.clone();
            pier.stop_name_zh = parsed
                .piers_zh
                .get(&pier.stop_id)
                .cloned()
                .unwrap_or_default();
            pier
        })
        .collect();
    parsed.piers = Arc::new(piers);
    let data = Arc::new(parsed);
    *cache = Some(Arc::clone(&data));
    Ok(data)
}

fn reader(text: &str) -> csv::Reader<&[u8]> {
    csv::Reader::from_reader(text.trim_start_matches('\u{feff}').as_bytes())
}

fn csv_error(error: csv::Error) -> String {
    format!("GTFS CSV 錯誤：{error}")
}

fn date(text: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(text, "%Y%m%d").map_err(|error| format!("GTFS 日期錯誤：{error}"))
}

fn seconds(text: &str) -> Result<i64, String> {
    let parts: Vec<_> = text.split(':').collect();
    if parts.len() != 3 {
        return Err(format!("GTFS 時間錯誤：{text}"));
    }
    let parse = |part: &str| {
        part.parse::<i64>()
            .map_err(|_| format!("GTFS 時間錯誤：{text}"))
    };
    let (hour, minute, second) = (parse(parts[0])?, parse(parts[1])?, parse(parts[2])?);
    if !(0..=167).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) {
        return Err(format!("GTFS 時間超出範圍：{text}"));
    }
    Ok(hour * 3600 + minute * 60 + second)
}

impl Dataset {
    fn parse(files: [&str; 7]) -> Result<Self, String> {
        let [routes, stops, trips, times, calendar, exceptions, frequencies] = files;
        let mut data = Self {
            piers: Arc::new(Vec::new()),
            routes: HashMap::new(),
            trips: BTreeMap::new(),
            calendars: HashMap::new(),
            exceptions: HashMap::new(),
            max_seconds: 0,
            routes_zh: HashMap::new(),
            piers_zh: HashMap::new(),
        };
        for row in reader(routes).deserialize::<Route>() {
            let row = row.map_err(csv_error)?;
            if row.route_type == "4" {
                data.routes.insert(row.route_id, row.route_long_name);
            }
        }
        for row in reader(trips).deserialize::<TripRow>() {
            let row = row.map_err(csv_error)?;
            if data.routes.contains_key(&row.route_id) {
                data.trips.insert(
                    row.trip_id,
                    Trip {
                        route_id: row.route_id,
                        service_id: row.service_id,
                        calls: Vec::new(),
                        frequencies: Vec::new(),
                    },
                );
            }
        }
        let mut pier_ids = std::collections::HashSet::new();
        // stop_times.txt is ~51MB and over 95% of its rows belong to road
        // routes this dataset never uses — deserializing every row through
        // serde costs seconds of main-thread time in the WebView. Scan lines
        // manually and skip non-ferry trips after reading only the trip id.
        // The feed never quotes fields (verified against the published CSV).
        for line in times.lines().skip(1) {
            let trip_end = match line.find(',') {
                Some(end) => end,
                None => continue,
            };
            let trip_id = &line[..trip_end];
            if !data.trips.contains_key(trip_id) {
                continue;
            }
            let mut fields = line.split(',');
            let trip_id = fields.next().unwrap_or_default();
            let _arrival = fields.next();
            let departure_time = fields.next().unwrap_or_default();
            let stop_id = fields.next().unwrap_or_default();
            let sequence: u32 = fields
                .next()
                .unwrap_or_default()
                .parse()
                .map_err(|_| format!("GTFS 站序錯誤：{line}"))?;
            let pickup_type = fields.next().unwrap_or_default();
            let time = if departure_time.is_empty() {
                None
            } else {
                Some(seconds(departure_time)?)
            };
            data.max_seconds = data.max_seconds.max(time.unwrap_or_default());
            pier_ids.insert(stop_id.to_owned());
            if let Some(trip) = data.trips.get_mut(trip_id) {
                trip.calls.push(Call {
                    stop_id: stop_id.to_owned(),
                    seconds: time,
                    sequence,
                    pickup: pickup_type.is_empty() || pickup_type == "0",
                });
            }
        }
        let mut piers = Vec::new();
        for row in reader(stops).deserialize::<Pier>() {
            let row = row.map_err(csv_error)?;
            if pier_ids.contains(&row.stop_id) {
                if !row.lat.is_finite()
                    || !row.lon.is_finite()
                    || !(-90.0..=90.0).contains(&row.lat)
                    || !(-180.0..=180.0).contains(&row.lon)
                {
                    return Err("GTFS 碼頭座標錯誤".to_owned());
                }
                let mut row = row;
                row.stop_name = clean_pier_name(&row.stop_name);
                piers.push(row);
            }
        }
        if piers.len() != pier_ids.len() {
            return Err("GTFS 缺少碼頭資料".to_owned());
        }
        piers.sort_by(|a, b| a.stop_id.cmp(&b.stop_id));
        data.piers = Arc::new(piers);
        for trip in data.trips.values_mut() {
            trip.calls.sort_by_key(|call| call.sequence);
        }
        for row in reader(frequencies).deserialize::<FrequencyRow>() {
            let row = row.map_err(csv_error)?;
            if let Some(trip) = data.trips.get_mut(&row.trip_id) {
                let start = seconds(&row.start_time)?;
                let end = seconds(&row.end_time)?;
                if row.headway_secs <= 0
                    || start >= end
                    || !matches!(row.exact_times.as_str(), "" | "0" | "1")
                {
                    return Err("GTFS 班次間隔錯誤".to_owned());
                }
                let base = trip
                    .calls
                    .first()
                    .and_then(|call| call.seconds)
                    .ok_or("GTFS 班次缺少起點時間")?;
                let last = trip
                    .calls
                    .iter()
                    .filter_map(|call| call.seconds)
                    .max()
                    .unwrap_or(base);
                data.max_seconds = data.max_seconds.max(end + last - base);
                trip.frequencies.push(Frequency {
                    start,
                    end,
                    headway: row.headway_secs,
                    approximate: row.exact_times != "1",
                });
            }
        }
        let mut csv = reader(calendar);
        let headers = csv.headers().map_err(csv_error)?.clone();
        let column = |name: &str| {
            headers
                .iter()
                .position(|header| header == name)
                .ok_or_else(|| format!("GTFS 缺少欄位：{name}"))
        };
        let id = column("service_id")?;
        let start = column("start_date")?;
        let end = column("end_date")?;
        let days = [
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday",
        ]
        .map(column)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
        for row in csv.records() {
            let row = row.map_err(csv_error)?;
            let mut weekdays = [false; 7];
            for (day, &index) in days.iter().enumerate() {
                weekdays[day] = match &row[index] {
                    "1" => true,
                    "0" => false,
                    _ => return Err("GTFS 星期資料錯誤".to_owned()),
                };
            }
            data.calendars.insert(
                row[id].to_owned(),
                Calendar {
                    start: date(&row[start])?,
                    end: date(&row[end])?,
                    weekdays,
                },
            );
        }
        for row in reader(exceptions).deserialize::<Exception>() {
            let row = row.map_err(csv_error)?;
            let active = match row.exception_type.as_str() {
                "1" => true,
                "2" => false,
                _ => return Err("GTFS 日期例外錯誤".to_owned()),
            };
            data.exceptions
                .insert((row.service_id, date(&row.date)?), active);
        }
        for trip in data.trips.values() {
            if !data.calendars.contains_key(&trip.service_id)
                && !data
                    .exceptions
                    .keys()
                    .any(|(service, _)| service == &trip.service_id)
            {
                return Err(format!("GTFS 缺少服務日期：{}", trip.service_id));
            }
        }
        Ok(data)
    }

    fn active(&self, service: &str, day: NaiveDate) -> bool {
        if let Some(active) = self.exceptions.get(&(service.to_owned(), day)) {
            return *active;
        }
        self.calendars.get(service).is_some_and(|calendar| {
            day >= calendar.start
                && day <= calendar.end
                && calendar.weekdays[day.weekday().num_days_from_monday() as usize]
        })
    }

    fn departures(
        &self,
        pier: &str,
        now: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<Departure>, String> {
        if !self.piers.iter().any(|p| p.stop_id == pier) {
            return Err(format!("找不到碼頭：{pier}"));
        }
        if limit == 0 {
            return Ok(Vec::new());
        }
        let hk = FixedOffset::east_opt(8 * 3600).ok_or("香港時區錯誤")?;
        let today = now.with_timezone(&hk).date_naive();
        let horizon = now
            .checked_add_signed(Duration::hours(24))
            .ok_or("查詢日期超出範圍")?;
        let mut result = Vec::new();
        for offset in -(self.max_seconds / 86400)..=1 {
            let day = today
                .checked_add_signed(Duration::days(offset))
                .ok_or("服務日期超出範圍")?;
            let midnight = day
                .and_hms_opt(0, 0, 0)
                .and_then(|local| hk.from_local_datetime(&local).single())
                .ok_or("服務日期錯誤")?
                .with_timezone(&Utc);
            for (trip_id, trip) in &self.trips {
                if !self.active(&trip.service_id, day) {
                    continue;
                }
                let destination = trip
                    .calls
                    .last()
                    .and_then(|last| self.piers.iter().find(|p| p.stop_id == last.stop_id))
                    .map(|p| p.stop_name.clone())
                    .unwrap_or_default();
                for call in trip
                    .calls
                    .iter()
                    .filter(|call| call.stop_id == pier && call.pickup)
                {
                    let Some(seconds) = call.seconds else {
                        continue;
                    };
                    let mut push = |seconds: i64, approximate| -> Result<(), String> {
                        let departure = midnight
                            .checked_add_signed(Duration::seconds(seconds))
                            .ok_or("班次日期超出範圍")?;
                        if departure >= now && departure <= horizon {
                            result.push(Departure {
                                route_id: trip.route_id.clone(),
                                route_name: self
                                    .routes
                                    .get(&trip.route_id)
                                    .cloned()
                                    .unwrap_or_default(),
                                trip_id: trip_id.clone(),
                                destination: destination.clone(),
                                departure_time: departure,
                                minutes_until: super::minutes_until_at(departure, now),
                                approximate,
                                route_name_zh: self
                                    .routes_zh
                                    .get(&trip.route_id)
                                    .cloned()
                                    .unwrap_or_default(),
                                destination_zh: trip
                                    .calls
                                    .last()
                                    .and_then(|last| self.piers_zh.get(&last.stop_id))
                                    .cloned()
                                    .unwrap_or_default(),
                            });
                        }
                        Ok(())
                    };
                    if trip.frequencies.is_empty() {
                        push(seconds, false)?;
                    } else {
                        let base = trip
                            .calls
                            .first()
                            .and_then(|call| call.seconds)
                            .ok_or("GTFS 缺少起點時間")?;
                        for frequency in &trip.frequencies {
                            let mut departure = frequency.start;
                            while departure < frequency.end {
                                push(departure + seconds - base, frequency.approximate)?;
                                departure = departure
                                    .checked_add(frequency.headway)
                                    .ok_or("GTFS 班次間隔超出範圍")?;
                            }
                        }
                    }
                }
            }
        }
        result.sort_by(|a, b| {
            a.departure_time
                .cmp(&b.departure_time)
                .then(a.trip_id.cmp(&b.trip_id))
        });
        result.dedup_by(|a, b| a.trip_id == b.trip_id && a.departure_time == b.departure_time);
        // Cap per route+destination rather than globally: a frequent
        // service sharing the pier must not crowd other routes out of
        // the window before they even appear.
        let mut counts: HashMap<(String, String), usize> = HashMap::new();
        result.retain(|departure| {
            let count = counts
                .entry((departure.route_id.clone(), departure.destination.clone()))
                .or_insert(0);
            *count += 1;
            *count <= limit
        });
        Ok(result)
    }
}

#[cfg(test)]
mod pier_name_tests {
    use super::clean_pier_name;

    #[test]
    fn merges_berths_of_one_pier() {
        assert_eq!(
            clean_pier_name("民光街中環六號碼頭 (西面泊位）|民光街中環六號碼頭 (東面泊位）"),
            "民光街中環六號碼頭"
        );
        assert_eq!(clean_pier_name("Central Pier 5"), "Central Pier 5");
        assert_eq!(clean_pier_name("[CTB] A|[KMB] B"), "A / B");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> [&'static str; 7] {
        [
            include_str!("fixtures/ferry_routes.csv"),
            include_str!("fixtures/ferry_stops.csv"),
            include_str!("fixtures/ferry_trips.csv"),
            include_str!("fixtures/ferry_stop_times.csv"),
            include_str!("fixtures/ferry_calendar.csv"),
            include_str!("fixtures/ferry_calendar_dates.csv"),
            include_str!("fixtures/ferry_frequencies.csv"),
        ]
    }

    fn now(time: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(time)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn real_piers_and_weekday_departures() {
        let data = Dataset::parse(files()).unwrap();
        assert_eq!(data.piers.len(), 4);
        assert_eq!(data.piers[1].lat, 22.28764);
        let rows = data
            .departures("101102", now("2026-11-23T18:00:00+08:00"), 10)
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].minutes_until, 30);
        assert_eq!(
            rows[0].destination,
            "Cheung Chau Ferry Pier at San Hing Praya Street"
        );
        assert!(!rows[0].approximate);
        assert!(data
            .departures("101101", now("2026-11-23T18:00:00+08:00"), 10)
            .unwrap()
            .is_empty());
        assert!(data
            .departures("101102", now("2026-11-21T12:00:00+08:00"), 10)
            .unwrap()
            .is_empty());
        assert!(data.departures("unknown", Utc::now(), 10).is_err());
    }

    #[test]
    fn expands_real_headways_excludes_end_and_limits() {
        let data = Dataset::parse(files()).unwrap();
        let rows = data
            .departures("80000003", now("2026-11-23T08:10:00+08:00"), 20)
            .unwrap();
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0].minutes_until, 20);
        assert!(rows.iter().all(|row| row.approximate));
        assert_eq!(
            rows.last().unwrap().departure_time,
            now("2026-11-24T08:00:00+08:00")
        );
        assert!(!rows
            .iter()
            .any(|row| row.departure_time == now("2026-11-23T12:00:00+08:00")));
        assert_eq!(
            data.departures("80000003", now("2026-11-23T08:10:00+08:00"), 2)
                .unwrap()
                .len(),
            2
        );
        assert!(data
            .departures("80000003", Utc::now(), 0)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn uses_previous_service_day_after_midnight() {
        let data = Dataset::parse(files()).unwrap();
        let rows = data
            .departures("101102", now("2026-11-23T01:00:00+08:00"), 10)
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].trip_id, "7005-1-448-2530");
        assert_eq!(rows[0].minutes_until, 30);
        assert_eq!(rows[1].minutes_until, 1050);
        assert_eq!(
            data.departures("101102", now("2026-11-23T01:30:00+08:00"), 1)
                .unwrap()[0]
                .minutes_until,
            0
        );
    }

    #[test]
    fn calendar_exceptions_override_weekdays_and_expired_dates() {
        let data = Dataset::parse(files()).unwrap();
        assert!(!data.active("287", date("20260101").unwrap()));
        assert!(!data.active("287", date("21000101").unwrap()));
        let mut input = files();
        input[5] = "service_id,date,exception_type\n287,20261121,1\n448,20261122,2\n";
        let data = Dataset::parse(input).unwrap();
        assert!(data.active("287", date("20261121").unwrap()));
        assert!(!data.active("448", date("20261122").unwrap()));
        assert_eq!(
            data.departures("101102", now("2026-11-21T18:00:00+08:00"), 10)
                .unwrap()[0]
                .minutes_until,
            30
        );
    }

    #[test]
    fn handles_quoted_fields_missing_times_and_frequency_stop_offsets() {
        let mut input = files();
        let stops = input[1].replace("Central Pier No. 9", "\"Central, Pier \"\"Nine\"\"\"");
        input[1] = &stops;
        let times = input[3].replace("80000025,2,1,0,1", "80000025,2,0,0,1");
        input[3] = &times;
        let data = Dataset::parse(input).unwrap();
        assert_eq!(data.piers[2].stop_name, "Central, Pier \"Nine\"");
        let rows = data
            .departures("80000025", now("2026-11-23T08:00:00+08:00"), 20)
            .unwrap();
        assert_eq!(rows[0].minutes_until, 8);
        assert_eq!(rows.len(), 8);
        let mut input = files();
        let times = input[3].replace("18:30:00,18:30:00", "18:30:00,");
        input[3] = &times;
        let data = Dataset::parse(input).unwrap();
        assert!(data
            .departures("101102", now("2026-11-23T18:00:00+08:00"), 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn rejects_invalid_csv_times_calendars_and_headways() {
        for value in ["", "24:60:00", "-1:00:00", "168:00:00", "12:00", "oops"] {
            assert!(seconds(value).is_err());
        }
        assert_eq!(seconds("25:30:00").unwrap(), 91800);
        for (index, invalid) in [
            (0, "route_id\n1\n"),
            (4, "service_id\n287\n"),
            (5, "service_id,date,exception_type\n287,bad,1\n"),
            (6, "trip_id,start_time,end_time,headway_secs\n7000037-1-287-0800,08:00:00,12:00:00,0\n"),
        ] {
            let mut input = files(); input[index] = invalid;
            assert!(Dataset::parse(input).is_err());
        }
        let mut input = files();
        input[0] = "route_id,route_long_name,route_type\n";
        let data = Dataset::parse(input).unwrap();
        assert!(data.piers.is_empty());
        assert!(data.departures("101102", Utc::now(), 1).is_err());
    }

    #[test]
    #[ignore = "requires HK_GTFS_DIR containing the downloaded TD GTFS CSV files"]
    fn parses_full_downloaded_gtfs() -> Result<(), String> {
        let dir = std::env::var("HK_GTFS_DIR").map_err(|error| error.to_string())?;
        let files = [
            "routes",
            "stops",
            "trips",
            "stop_times",
            "calendar",
            "calendar_dates",
            "frequencies",
        ]
        .map(|name| {
            std::fs::read_to_string(format!("{dir}/{name}.txt")).map_err(|error| error.to_string())
        })
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
        let data = Dataset::parse([
            &files[0], &files[1], &files[2], &files[3], &files[4], &files[5], &files[6],
        ])?;
        assert!(data.piers.len() > 10);
        assert!(!data
            .departures("101102", now("2026-11-23T12:00:00+08:00"), 10)?
            .is_empty());
        println!(
            "Full real GTFS: {} piers, {} ferry trips",
            data.piers.len(),
            data.trips.len()
        );
        Ok(())
    }
}
