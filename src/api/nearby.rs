#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use futures::{lock::Mutex, stream, StreamExt};
use serde::Deserialize;

use super::{deserialize_string, get_json, minutes_until, mtr, DataResponse};

const KMB: &str = "https://data.etabus.gov.hk/v1/transport/kmb";
static STOPS: LazyLock<Mutex<Option<Arc<Vec<NearbyStop>>>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DepartureKind {
    Kmb {
        stop_id: String,
        route: String,
        bound: String,
        service_type: String,
    },
    Mtr {
        line_code: String,
        station_code: String,
        direction: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct NearbyDeparture {
    pub kind: DepartureKind,
    pub route: String,
    pub colour: String,
    pub destination: String,
    pub stop_name: String,
    pub minutes: Option<i64>,
    pub distance_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct NearbyStop {
    pub stop: String,
    pub name_tc: String,
    #[serde(deserialize_with = "deserialize_string")]
    pub lat: String,
    #[serde(rename = "long", deserialize_with = "deserialize_string")]
    pub lon: String,
}

#[derive(Debug, Deserialize)]
struct StopEta {
    route: String,
    dir: String,
    #[serde(deserialize_with = "deserialize_string")]
    service_type: String,
    dest_tc: String,
    eta: Option<String>,
}

#[derive(Deserialize)]
struct StationCoordinate {
    code: String,
    lat: f64,
    lon: f64,
}

pub fn haversine_distance(lat: f64, lon: f64, other_lat: f64, other_lon: f64) -> f64 {
    let dlat = (other_lat - lat).to_radians();
    let dlon = (other_lon - lon).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat.to_radians().cos() * other_lat.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    6_371_000.0 * 2.0 * a.clamp(0.0, 1.0).sqrt().asin()
}

fn valid_location(lat: f64, lon: f64, radius: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
        && radius.is_finite()
        && radius >= 0.0
}

pub fn select_nearby_stops(
    stops: &[NearbyStop],
    lat: f64,
    lon: f64,
    radius_m: f64,
    limit: usize,
) -> Vec<(&NearbyStop, f64)> {
    if !valid_location(lat, lon, radius_m) {
        return Vec::new();
    }
    let mut nearby: Vec<_> = stops
        .iter()
        .filter_map(|stop| {
            let stop_lat = stop.lat.parse().ok()?;
            let stop_lon = stop.lon.parse().ok()?;
            if !valid_location(stop_lat, stop_lon, 0.0) {
                return None;
            }
            let distance = haversine_distance(lat, lon, stop_lat, stop_lon);
            (distance <= radius_m).then_some((stop, distance))
        })
        .collect();
    nearby.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.stop.cmp(&b.0.stop)));
    nearby.dedup_by(|a, b| a.0.stop == b.0.stop);
    nearby.truncate(limit);
    nearby
}

pub fn sort_departures(rows: &mut [NearbyDeparture]) {
    rows.sort_by(|a, b| {
        a.distance_m
            .total_cmp(&b.distance_m)
            .then_with(|| minute_key(a.minutes).cmp(&minute_key(b.minutes)))
            .then_with(|| a.kind.cmp(&b.kind))
    });
}

fn minute_key(minutes: Option<i64>) -> (bool, i64) {
    (minutes.is_none(), minutes.unwrap_or_default())
}

pub fn group_departures(rows: Vec<NearbyDeparture>) -> Vec<NearbyDeparture> {
    let mut grouped = BTreeMap::<(String, String, String, String), NearbyDeparture>::new();
    for row in rows {
        let key = match &row.kind {
            DepartureKind::Kmb {
                route,
                bound,
                service_type,
                ..
            } => (
                "KMB".into(),
                route.clone(),
                bound.clone(),
                service_type.clone(),
            ),
            DepartureKind::Mtr {
                line_code,
                direction,
                ..
            } => (
                "MTR".into(),
                line_code.clone(),
                direction.clone(),
                String::new(),
            ),
        };
        match grouped.get_mut(&key) {
            Some(previous) => {
                if row.distance_m < previous.distance_m
                    || (row.distance_m == previous.distance_m
                        && minute_key(row.minutes) < minute_key(previous.minutes))
                {
                    *previous = row;
                }
            }
            None => {
                grouped.insert(key, row);
            }
        }
    }
    let mut rows: Vec<_> = grouped.into_values().collect();
    sort_departures(&mut rows);
    rows
}

async fn all_stops() -> Result<Arc<Vec<NearbyStop>>, String> {
    let mut cache = STOPS.lock().await;
    if let Some(stops) = cache.as_ref() {
        return Ok(Arc::clone(stops));
    }
    let response: DataResponse<Vec<NearbyStop>> = get_json(&format!("{KMB}/stop")).await?;
    let stops = Arc::new(response.data);
    *cache = Some(Arc::clone(&stops));
    Ok(stops)
}

fn bus_rows(stop: &NearbyStop, distance_m: f64, etas: Vec<StopEta>) -> Vec<NearbyDeparture> {
    etas.into_iter()
        .map(|eta| NearbyDeparture {
            kind: DepartureKind::Kmb {
                stop_id: stop.stop.clone(),
                route: eta.route.clone(),
                bound: eta.dir,
                service_type: eta.service_type,
            },
            route: eta.route,
            colour: "#e8262a".into(),
            destination: eta.dest_tc,
            stop_name: stop.name_tc.clone(),
            minutes: minutes_until(eta.eta.as_deref()),
            distance_m,
        })
        .collect()
}

fn combine(
    results: Vec<Result<Vec<NearbyDeparture>, String>>,
) -> Result<Vec<NearbyDeparture>, String> {
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    let mut succeeded = false;
    for result in results {
        match result {
            Ok(mut values) => {
                succeeded = true;
                rows.append(&mut values);
            }
            Err(error) => errors.push(error),
        }
    }
    if succeeded {
        Ok(group_departures(rows))
    } else {
        Err(errors.join("; "))
    }
}

async fn buses(lat: f64, lon: f64, radius_m: f64) -> Result<Vec<NearbyDeparture>, String> {
    let stops = all_stops().await?;
    let selected = select_nearby_stops(&stops, lat, lon, radius_m, 8);
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let results = stream::iter(selected.into_iter().map(|(stop, distance)| async move {
        let response: DataResponse<Vec<StopEta>> = get_json(&format!(
            "{KMB}/stop-eta/{}",
            urlencoding::encode(&stop.stop)
        ))
        .await?;
        Ok(bus_rows(stop, distance, response.data))
    }))
    .buffer_unordered(6)
    .collect()
    .await;
    combine(results)
}

fn coordinates() -> Result<Vec<StationCoordinate>, String> {
    csv::Reader::from_reader(include_bytes!("../../data/mtr_station_coords.csv").as_slice())
        .deserialize()
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())
}

fn train_rows(
    line: &mtr::Line,
    station: &mtr::Station,
    distance_m: f64,
    schedule: mtr::Schedule,
    names: &BTreeMap<String, String>,
) -> Vec<NearbyDeparture> {
    [("UP", schedule.up), ("DOWN", schedule.down)]
        .into_iter()
        .filter_map(|(direction, trains)| {
            let train = trains
                .iter()
                .min_by_key(|train| minute_key(train.minutes()))?;
            Some(NearbyDeparture {
                kind: DepartureKind::Mtr {
                    line_code: line.code.clone(),
                    station_code: station.code.clone(),
                    direction: direction.into(),
                },
                route: line.code.clone(),
                colour: line.colour.clone(),
                destination: names
                    .get(&train.dest)
                    .cloned()
                    .unwrap_or_else(|| train.dest.clone()),
                stop_name: station.chinese.clone(),
                minutes: train.minutes(),
                distance_m,
            })
        })
        .collect()
}

async fn trains(lat: f64, lon: f64, radius_m: f64) -> Result<Vec<NearbyDeparture>, String> {
    let lines = mtr::lines()?;
    let coords = coordinates()?;
    let names: BTreeMap<_, _> = lines
        .iter()
        .flat_map(|line| line.stations.iter())
        .map(|station| (station.code.clone(), station.chinese.clone()))
        .collect();
    let mut selected = Vec::new();
    for line in &lines {
        for station in &line.stations {
            if let Some(coord) = coords.iter().find(|coord| coord.code == station.code) {
                let distance = haversine_distance(lat, lon, coord.lat, coord.lon);
                if distance <= radius_m {
                    selected.push((line, station, distance));
                }
            }
        }
    }
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let results = stream::iter(selected.into_iter().map(|(line, station, distance)| {
        let names = &names;
        async move {
            let schedule = mtr::schedule(&line.code, &station.code).await?;
            Ok(train_rows(line, station, distance, schedule, names))
        }
    }))
    .buffer_unordered(6)
    .collect()
    .await;
    combine(results)
}

pub async fn nearby_departures(
    lat: f64,
    lon: f64,
    radius_m: f64,
) -> Result<Vec<NearbyDeparture>, String> {
    if !valid_location(lat, lon, radius_m) {
        return Err("Invalid location or radius".into());
    }
    let (bus, train) = futures::join!(buses(lat, lon, radius_m), trains(lat, lon, radius_m));
    combine(vec![bus, train])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops() -> Vec<NearbyStop> {
        serde_json::from_str::<DataResponse<Vec<NearbyStop>>>(include_str!(
            "fixtures/nearby_kmb_stops.json"
        ))
        .unwrap()
        .data
    }

    fn rows(distance: f64) -> Vec<NearbyDeparture> {
        let etas: DataResponse<Vec<StopEta>> =
            serde_json::from_str(include_str!("fixtures/nearby_kmb_stop_eta.json")).unwrap();
        bus_rows(&stops()[0], distance, etas.data)
    }

    #[test]
    fn distance_and_selection() {
        assert_eq!(haversine_distance(22.3, 114.1, 22.3, 114.1), 0.0);
        assert!((haversine_distance(0.0, 0.0, 1.0, 0.0) - 111_195.0).abs() < 1.0);
        let stops = stops();
        let lat = stops[0].lat.parse().unwrap();
        let lon = stops[0].lon.parse().unwrap();
        let selected = select_nearby_stops(&stops, lat, lon, 500.0, 2);
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].0.stop, stops[0].stop);
        assert!(selected.windows(2).all(|s| s[0].1 <= s[1].1));
        assert!(select_nearby_stops(&[], lat, lon, 500.0, 8).is_empty());
        assert!(select_nearby_stops(&stops, 0.0, 0.0, 1.0, 8).is_empty());
        assert!(select_nearby_stops(&stops, f64::NAN, lon, 500.0, 8).is_empty());
        let mut invalid = stops.clone();
        invalid[0].lat = "bad".into();
        invalid[1].lon = "NaN".into();
        assert!(select_nearby_stops(&invalid[..2], lat, lon, 500.0, 8).is_empty());
    }

    #[test]
    fn groups_by_route_direction_and_service_at_nearest_stop() {
        let mut input = rows(200.0);
        let mut near = rows(100.0);
        for row in &mut near {
            row.minutes = None;
            if let DepartureKind::Kmb { stop_id, .. } = &mut row.kind {
                *stop_id = "nearest".into();
            }
        }
        input.extend(near);
        let mut variant = input[0].clone();
        if let DepartureKind::Kmb { service_type, .. } = &mut variant.kind {
            *service_type = "2".into();
        }
        input.push(variant);
        let grouped = group_departures(input);
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0].distance_m, 100.0);
        assert_eq!(grouped[0].minutes, None);
        assert!(
            matches!(&grouped[0].kind, DepartureKind::Kmb { stop_id, .. } if stop_id == "nearest")
        );
        assert!(group_departures(Vec::new()).is_empty());
    }

    #[test]
    fn sorting_distance_then_minutes_none_last() {
        let mut input = vec![rows(100.0)[0].clone(); 4];
        input[0].minutes = None;
        input[1].minutes = Some(5);
        input[2].minutes = Some(1);
        input[3].distance_m = 50.0;
        sort_departures(&mut input);
        assert_eq!(input[0].distance_m, 50.0);
        assert_eq!(input[1].minutes, Some(1));
        assert_eq!(input[2].minutes, Some(5));
        assert_eq!(input[3].minutes, None);
        sort_departures(&mut []);
    }

    #[test]
    fn partial_failures_and_empty_success() {
        assert!(combine(vec![Err("bus".into()), Err("rail".into())])
            .unwrap_err()
            .contains("rail"));
        assert!(combine(vec![Err("bus".into()), Ok(vec![])])
            .unwrap()
            .is_empty());
        assert!(!combine(vec![Ok(rows(100.0)), Err("rail".into())])
            .unwrap()
            .is_empty());
        assert!(futures::executor::block_on(nearby_departures(91.0, 114.0, 500.0)).is_err());
        assert!(futures::executor::block_on(nearby_departures(22.0, 114.0, -1.0)).is_err());
    }

    #[test]
    fn all_mtr_stations_have_coordinates_and_schedule_rows() {
        let coords = coordinates().unwrap();
        let lines = mtr::lines().unwrap();
        let names = lines
            .iter()
            .flat_map(|line| &line.stations)
            .map(|station| (station.code.clone(), station.chinese.clone()))
            .collect();
        for line in &lines {
            for station in &line.stations {
                assert!(coords.iter().any(|coord| coord.code == station.code));
            }
        }
        let line = lines.iter().find(|line| line.code == "TKL").unwrap();
        let station = line
            .stations
            .iter()
            .find(|station| station.code == "TKO")
            .unwrap();
        let schedule =
            mtr::parse_schedule(include_str!("fixtures/nearby_mtr_tko.json"), "TKL", "TKO")
                .unwrap();
        let rows = train_rows(line, station, 20.0, schedule, &names);
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .all(|row| row.colour == line.colour && row.stop_name == "將軍澳"));
        assert!(rows
            .iter()
            .all(|row| row.destination != "POA" && row.destination != "NOP"));
        assert!(train_rows(line, station, 20.0, mtr::Schedule::default(), &names).is_empty());
        let mut doubled = rows.clone();
        doubled.extend(rows);
        assert_eq!(group_departures(doubled).len(), 2);
    }
}
