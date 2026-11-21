use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use futures::{lock::Mutex, stream, StreamExt};
use serde::Deserialize;

use super::{ctb, deserialize_string, get_json, gmb, lrt, minutes_until, mtr, DataResponse};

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
    Ctb {
        stop_id: String,
        route: String,
        direction: String,
    },
    Gmb {
        stop_id: String,
        route_id: String,
        route_seq: String,
        region: String,
    },
    Lrt {
        station_id: String,
        route: String,
        platform: String,
        destination: String,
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
            DepartureKind::Ctb {
                route, direction, ..
            } => (
                "CTB".into(),
                route.clone(),
                direction.clone(),
                String::new(),
            ),
            DepartureKind::Gmb {
                route_id,
                route_seq,
                ..
            } => (
                "GMB".into(),
                route_id.clone(),
                route_seq.clone(),
                String::new(),
            ),
            DepartureKind::Lrt {
                route, destination, ..
            } => (
                "LRT".into(),
                route.clone(),
                destination.clone(),
                String::new(),
            ),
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

const INDEX_CONCURRENCY: usize = 12;
const ETA_CONCURRENCY: usize = 6;
// Cold CTB/GMB indexes retain completed stop requests across cancellation for later refreshes.
const OPERATOR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

#[derive(Clone)]
struct Service {
    route: String,
    id: String,
    direction: String,
    destination: String,
    region: String,
    stops: Option<Vec<(String, String)>>,
}

#[derive(Default)]
struct StopIndex {
    regions: BTreeMap<String, Vec<gmb::RouteSummary>>,
    services: BTreeMap<(String, String), Vec<Service>>,
    citybus_routes_loaded: bool,
    stops: BTreeMap<String, NearbyStop>,
}

static CTB_INDEX: LazyLock<Mutex<StopIndex>> = LazyLock::new(|| Mutex::new(StopIndex::default()));
static GMB_INDEX: LazyLock<Mutex<StopIndex>> = LazyLock::new(|| Mutex::new(StopIndex::default()));

async fn complete_missing<K, V, F, Fut>(
    cache: &mut BTreeMap<K, V>,
    keys: Vec<K>,
    fetch: F,
) -> Result<(), String>
where
    K: Ord + Clone,
    F: Fn(K) -> Fut,
    Fut: std::future::Future<Output = Result<V, String>>,
{
    let missing: Vec<_> = keys
        .into_iter()
        .filter(|key| !cache.contains_key(key))
        .collect();
    let mut pending = stream::iter(missing.into_iter().map(|key| {
        let future = fetch(key.clone());
        async move { (key, future.await) }
    }))
    .buffer_unordered(INDEX_CONCURRENCY);
    while let Some((key, result)) = pending.next().await {
        cache.insert(key, result?);
    }
    Ok(())
}

async fn discover_services(cache: &mut StopIndex, minibus: bool) -> Result<(), String> {
    if minibus {
        complete_missing(
            &mut cache.regions,
            ["HKI", "KLN", "NT"].map(String::from).to_vec(),
            |region| async move { gmb::routes(&region).await },
        )
        .await?;
        let keys = cache
            .regions
            .values()
            .flatten()
            .map(|summary| (summary.region.clone(), summary.route_code.clone()))
            .collect();
        complete_missing(&mut cache.services, keys, |(region, code)| async move {
            let variants = gmb::route(&region, &code).await?;
            Ok(variants
                .into_iter()
                .flat_map(|variant| {
                    let region = region.clone();
                    variant
                        .directions
                        .into_iter()
                        .map(move |direction| Service {
                            route: variant.route_code.clone(),
                            id: variant.route_id.clone(),
                            direction: direction.route_seq,
                            destination: direction.dest_tc,
                            region: region.clone(),
                            stops: None,
                        })
                })
                .collect())
        })
        .await?;
    } else if !cache.citybus_routes_loaded {
        for route in ctb::routes().await? {
            let services = cache
                .services
                .entry(("CTB".into(), route.route.clone()))
                .or_default();
            for (direction, destination) in
                [("outbound", route.dest_tc), ("inbound", route.orig_tc)]
            {
                services.push(Service {
                    route: route.route.clone(),
                    id: route.route.clone(),
                    direction: direction.into(),
                    destination,
                    region: String::new(),
                    stops: None,
                });
            }
        }
        cache.citybus_routes_loaded = true;
    }
    Ok(())
}

async fn road_index(minibus: bool) -> Result<(Vec<NearbyStop>, Vec<Service>), String> {
    let mut cache = if minibus { &GMB_INDEX } else { &CTB_INDEX }.lock().await;
    discover_services(&mut cache, minibus).await?;
    // Completed requests survive cancellation, so a cold-index timeout can resume on retry.
    let services = &mut cache.services;
    let mut pending = stream::iter(
        services
            .values_mut()
            .flatten()
            .filter(|s| s.stops.is_none())
            .map(|service| async move {
                let stops = if minibus {
                    gmb::route_stops(&service.id, &service.direction)
                        .await?
                        .into_iter()
                        .map(|stop| (stop.stop_id, stop.name_tc))
                        .collect()
                } else {
                    ctb::route_stops(&service.route, &service.direction)
                        .await?
                        .into_iter()
                        .map(|stop| (stop.stop, stop.name_tc))
                        .collect()
                };
                service.stops = Some(stops);
                Ok::<_, String>(())
            }),
    )
    .buffer_unordered(INDEX_CONCURRENCY);
    while let Some(result) = pending.next().await {
        result?;
    }
    drop(pending);
    let mut missing = BTreeMap::new();
    for service in cache.services.values().flatten() {
        for (id, name) in service.stops.iter().flatten() {
            if !cache.stops.contains_key(id) {
                missing.insert(id.clone(), name.clone());
            }
        }
    }
    let mut pending = stream::iter(missing.into_iter().map(|(id, name)| async move {
        let stop = if minibus {
            let location = gmb::stop_location(&id).await?.coordinates.wgs84;
            NearbyStop {
                stop: id,
                name_tc: name,
                lat: location.latitude.to_string(),
                lon: location.longitude.to_string(),
            }
        } else {
            let stop = ctb::stop(&id).await?;
            NearbyStop {
                stop: id,
                name_tc: stop.name_tc,
                lat: stop.lat.map(|lat| lat.to_string()).unwrap_or_default(),
                lon: stop.lon.map(|lon| lon.to_string()).unwrap_or_default(),
            }
        };
        Ok::<_, String>(stop)
    }))
    .buffer_unordered(INDEX_CONCURRENCY);
    while let Some(result) = pending.next().await {
        let stop = result?;
        cache.stops.insert(stop.stop.clone(), stop);
    }
    Ok((
        cache.stops.values().cloned().collect(),
        cache.services.values().flatten().cloned().collect(),
    ))
}

fn ctb_rows(
    stop: &NearbyStop,
    distance_m: f64,
    route: &str,
    etas: Vec<ctb::Eta>,
) -> Vec<NearbyDeparture> {
    etas.into_iter()
        .filter_map(|eta| {
            let direction = eta.dir?;
            Some(NearbyDeparture {
                kind: DepartureKind::Ctb {
                    stop_id: stop.stop.clone(),
                    route: route.into(),
                    direction,
                },
                route: route.into(),
                colour: "#e8b500".into(),
                destination: eta.dest_tc.unwrap_or_default(),
                stop_name: stop.name_tc.clone(),
                minutes: minutes_until(eta.eta.as_deref()),
                distance_m,
            })
        })
        .collect()
}

fn gmb_rows(
    stop: &NearbyStop,
    distance_m: f64,
    services: &[Service],
    etas: Vec<gmb::StopEtas>,
) -> Vec<NearbyDeparture> {
    etas.into_iter()
        .filter_map(|eta| {
            let service = services
                .iter()
                .find(|s| s.id == eta.route_id && s.direction == eta.route_seq)?;
            let minutes = eta
                .eta
                .iter()
                .filter_map(|eta| minutes_until(eta.eta.as_deref()))
                .min();
            Some(NearbyDeparture {
                kind: DepartureKind::Gmb {
                    stop_id: stop.stop.clone(),
                    route_id: eta.route_id,
                    route_seq: eta.route_seq,
                    region: service.region.clone(),
                },
                route: service.route.clone(),
                colour: "#198e45".into(),
                destination: service.destination.clone(),
                stop_name: stop.name_tc.clone(),
                minutes,
                distance_m,
            })
        })
        .collect()
}

async fn road_operator(
    minibus: bool,
    lat: f64,
    lon: f64,
    radius_m: f64,
) -> Result<Vec<NearbyDeparture>, String> {
    let (stops, services) = road_index(minibus).await?;
    let selected = select_nearby_stops(&stops, lat, lon, radius_m, 8);
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    if minibus {
        let results = stream::iter(selected.into_iter().map(|(stop, distance)| {
            let services = &services;
            async move {
                Ok(gmb_rows(
                    stop,
                    distance,
                    services,
                    gmb::stop_etas(&stop.stop).await?,
                ))
            }
        }))
        .buffer_unordered(ETA_CONCURRENCY)
        .collect()
        .await;
        combine(results)
    } else {
        let mut jobs = Vec::new();
        for (stop, distance) in selected {
            let routes: std::collections::BTreeSet<_> = services
                .iter()
                .filter(|s| s.stops.iter().flatten().any(|(id, _)| id == &stop.stop))
                .map(|s| s.route.as_str())
                .collect();
            for route in routes {
                jobs.push((stop, distance, route));
            }
        }
        let results = stream::iter(jobs.into_iter().map(|(stop, distance, route)| async move {
            Ok(ctb_rows(
                stop,
                distance,
                route,
                ctb::etas(&stop.stop, route).await?,
            ))
        }))
        .buffer_unordered(ETA_CONCURRENCY)
        .collect()
        .await;
        combine(results)
    }
}

async fn operator_timeout<T>(
    name: &str,
    future: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    with_timeout(name, OPERATOR_TIMEOUT, future).await
}

async fn with_timeout<T>(
    name: &str,
    duration: std::time::Duration,
    future: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    use futures::future::{select, Either};
    let timeout = futures_timer::Delay::new(duration);
    futures::pin_mut!(future, timeout);
    match select(future, timeout).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(format!("{name}: nearby departures timed out")),
    }
}

fn lrt_rows(
    station: &lrt::Station,
    distance_m: f64,
    schedule: lrt::Schedule,
) -> Vec<NearbyDeparture> {
    schedule
        .platform_list
        .into_iter()
        .flat_map(|platform| {
            platform
                .route_list
                .into_iter()
                .map(move |route| NearbyDeparture {
                    kind: DepartureKind::Lrt {
                        station_id: station.id.clone(),
                        route: route.route_no.clone(),
                        platform: platform.platform_id.clone(),
                        destination: route.dest_ch.clone(),
                    },
                    route: route.route_no,
                    colour: "#d3a809".into(),
                    destination: route.dest_ch,
                    stop_name: station.chinese.clone(),
                    minutes: lrt::arrival_minutes(&route.time_ch),
                    distance_m,
                })
        })
        .collect()
}

async fn light_rail(lat: f64, lon: f64, radius_m: f64) -> Result<Vec<NearbyDeparture>, String> {
    let stations = lrt::stations()?;
    let mut selected: Vec<_> = stations
        .iter()
        .filter_map(|station| {
            let distance = haversine_distance(lat, lon, station.lat?, station.lon?);
            (distance <= radius_m).then_some((station, distance))
        })
        .collect();
    selected.sort_by(|a, b| a.1.total_cmp(&b.1));
    selected.truncate(8);
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let results = stream::iter(selected.into_iter().map(|(station, distance)| async move {
        Ok(lrt_rows(
            station,
            distance,
            lrt::schedule(&station.id).await?,
        ))
    }))
    .buffer_unordered(ETA_CONCURRENCY)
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
    let (bus, train, citybus, minibus, light_rail) = futures::join!(
        operator_timeout("KMB", buses(lat, lon, radius_m)),
        operator_timeout("MTR", trains(lat, lon, radius_m)),
        operator_timeout("CTB", road_operator(false, lat, lon, radius_m)),
        operator_timeout("GMB", road_operator(true, lat, lon, radius_m)),
        operator_timeout("LRT", light_rail(lat, lon, radius_m)),
    );
    combine(vec![bus, train, citybus, minibus, light_rail])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_keeps_completed_requests_and_retries_only_missing_entries() {
        futures::executor::block_on(async {
            let mut cache = BTreeMap::new();
            let result = with_timeout(
                "discovery",
                std::time::Duration::from_millis(1),
                complete_missing(&mut cache, vec![1, 2], |key| async move {
                    if key == 1 {
                        Ok(vec!["completed"])
                    } else {
                        futures::future::pending().await
                    }
                }),
            )
            .await;
            assert!(result.is_err());
            assert_eq!(cache.get(&1), Some(&vec!["completed"]));
            assert!(!cache.contains_key(&2));

            let calls = std::cell::RefCell::new(Vec::new());
            let result = complete_missing(&mut cache, vec![1, 2], |key| {
                calls.borrow_mut().push(key);
                futures::future::ready(Err("offline".into()))
            })
            .await;
            assert_eq!(result.unwrap_err(), "offline");
            assert_eq!(*calls.borrow(), vec![2]);
            assert!(!cache.contains_key(&2));

            complete_missing(&mut cache, vec![1, 2], |key| {
                calls.borrow_mut().push(key);
                futures::future::ready(Ok(Vec::new()))
            })
            .await
            .unwrap();
            assert_eq!(*calls.borrow(), vec![2, 2]);
            assert_eq!(cache.get(&2), Some(&Vec::new()));
            complete_missing(&mut cache, vec![1, 2], |_| {
                panic!("completed discovery must not be fetched again");
                #[allow(unreachable_code)]
                futures::future::ready(Ok(Vec::new()))
            })
            .await
            .unwrap();
        });
    }

    fn citybus_rows(distance: f64) -> Vec<NearbyDeparture> {
        let stop: DataResponse<NearbyStop> =
            serde_json::from_str(include_str!("fixtures/nearby_ctb_stop.json")).unwrap();
        let etas: DataResponse<Vec<ctb::Eta>> = serde_json::from_str(include_str!(
            "fixtures/ctb_eta_route_1_stop_001027_both_directions.json"
        ))
        .unwrap();
        ctb_rows(&stop.data, distance, "1", etas.data)
    }

    fn minibus_rows(distance: f64) -> Vec<NearbyDeparture> {
        let variants: DataResponse<Vec<gmb::RouteVariant>> =
            serde_json::from_str(include_str!("fixtures/nearby_gmb_route.json")).unwrap();
        let services: Vec<_> = variants
            .data
            .into_iter()
            .flat_map(|variant| {
                variant
                    .directions
                    .into_iter()
                    .map(move |direction| Service {
                        route: variant.route_code.clone(),
                        id: variant.route_id.clone(),
                        direction: direction.route_seq,
                        destination: direction.dest_tc,
                        region: "HKI".into(),
                        stops: None,
                    })
            })
            .collect();
        let location: DataResponse<gmb::StopLocation> =
            serde_json::from_str(include_str!("fixtures/nearby_gmb_stop.json")).unwrap();
        let location = location.data.coordinates.wgs84;
        let stop = NearbyStop {
            stop: "20014489".into(),
            name_tc: "山頂廣場".into(),
            lat: location.latitude.to_string(),
            lon: location.longitude.to_string(),
        };
        assert_eq!(
            select_nearby_stops(
                std::slice::from_ref(&stop),
                location.latitude,
                location.longitude,
                10.0,
                1
            )
            .len(),
            1
        );
        let etas: DataResponse<Vec<gmb::StopEtas>> =
            serde_json::from_str(include_str!("fixtures/nearby_gmb_stop_eta.json")).unwrap();
        gmb_rows(&stop, distance, &services, etas.data)
    }

    fn light_rail_rows(distance: f64) -> Vec<NearbyDeparture> {
        let station = lrt::stations()
            .unwrap()
            .into_iter()
            .find(|s| s.id == "1")
            .unwrap();
        let schedule =
            lrt::parse_schedule(include_str!("fixtures/nearby_lrt_schedule.json")).unwrap();
        lrt_rows(&station, distance, schedule)
    }

    #[test]
    fn builds_citybus_minibus_and_light_rail_rows() {
        let citybus = citybus_rows(25.0);
        assert_eq!(citybus.len(), 6);
        assert!(citybus
            .iter()
            .all(|r| r.route == "1" && r.stop_name == "中環 (港澳碼頭)"));
        assert_eq!(group_departures(citybus).len(), 2);

        let minibus = minibus_rows(50.0);
        assert_eq!(minibus.len(), 2);
        assert_eq!(minibus[0].route, "1");
        assert_eq!(minibus[0].destination, "中環(香港站公共運輸交匯處)");
        assert!(minibus[0].minutes.is_some());
        assert_eq!(minibus[1].minutes, None);
        assert!(
            matches!(&minibus[0].kind, DepartureKind::Gmb { route_id, route_seq, .. } if route_id == "2006408" && route_seq == "1")
        );
        assert!(matches!(&minibus[0].kind, DepartureKind::Gmb { region, .. } if region == "HKI"));

        let light_rail = light_rail_rows(75.0);
        assert_eq!(light_rail.len(), 4);
        assert_eq!(light_rail[0].minutes, Some(0));
        assert_eq!(light_rail[1].minutes, Some(5));
        assert_eq!(light_rail[2].minutes, Some(14));
        assert_eq!(light_rail[3].minutes, None);
        assert_eq!(group_departures(light_rail).len(), 3);
    }

    #[test]
    fn new_operator_rows_handle_empty_and_invalid_data() {
        let stop = &stops()[0];
        assert!(ctb_rows(stop, 0.0, "1", vec![]).is_empty());
        let unknown = ctb::Eta {
            eta: None,
            seq: None,
            rmk_tc: None,
            dest_tc: None,
            dir: None,
        };
        assert!(ctb_rows(stop, 0.0, "1", vec![unknown.clone()]).is_empty());
        let invalid_eta = ctb::Eta {
            dir: Some("O".into()),
            eta: Some("invalid".into()),
            ..unknown
        };
        assert_eq!(ctb_rows(stop, 0.0, "1", vec![invalid_eta])[0].minutes, None);
        assert!(gmb_rows(stop, 0.0, &[], vec![]).is_empty());
        assert!(gmb_rows(
            stop,
            0.0,
            &[],
            vec![gmb::StopEtas {
                route_id: "unknown".into(),
                route_seq: "1".into(),
                eta: vec![]
            }]
        )
        .is_empty());
        assert!(serde_json::from_str::<DataResponse<gmb::StopLocation>>(
            r#"{"data":{"coordinates":{}}}"#
        )
        .is_err());
        assert!(lrt::parse_schedule("invalid").is_err());
        assert!(lrt_rows(&lrt::stations().unwrap()[0], 0.0, lrt::Schedule::default()).is_empty());
    }

    #[test]
    fn groups_new_operators_at_nearest_stop_without_merging_directions_or_variants() {
        let mut input = citybus_rows(200.0);
        input.extend(minibus_rows(200.0));
        input.extend(light_rail_rows(200.0));
        let mut near = input.clone();
        for row in &mut near {
            row.distance_m = 10.0;
            row.minutes = None;
        }
        input.extend(near);
        let mut variant = minibus_rows(100.0)[0].clone();
        if let DepartureKind::Gmb { route_id, .. } = &mut variant.kind {
            *route_id = "another variant".into();
        }
        input.push(variant);
        let mut other_platform = light_rail_rows(200.0)[0].clone();
        if let DepartureKind::Lrt { platform, .. } = &mut other_platform.kind {
            *platform = "2".into();
        }
        input.push(other_platform);
        let grouped = group_departures(input);
        assert_eq!(grouped.len(), 8);
        assert_eq!(grouped.iter().filter(|r| r.distance_m == 10.0).count(), 7);
        assert!(grouped[..7].iter().all(|r| r.minutes.is_none()));
        let mut mixed = rows(10.0);
        mixed.extend(citybus_rows(10.0));
        mixed.extend(minibus_rows(10.0));
        assert_eq!(group_departures(mixed).len(), 6);
    }

    #[test]
    fn five_operators_degrade_on_failure_and_timeout() {
        futures::executor::block_on(async {
            let duration = std::time::Duration::from_millis(1);
            let mutex = Mutex::new(());
            let timed_out = with_timeout("CTB", duration, async {
                let _guard = mutex.lock().await;
                futures::future::pending::<Result<Vec<NearbyDeparture>, String>>().await
            })
            .await;
            assert_eq!(
                timed_out.as_ref().unwrap_err(),
                "CTB: nearby departures timed out"
            );
            assert!(mutex.try_lock().is_some());
            let result = combine(vec![
                Err("KMB".into()),
                Err("MTR".into()),
                timed_out.clone(),
                Ok(minibus_rows(10.0)),
                Err("LRT".into()),
            ])
            .unwrap();
            assert_eq!(result.len(), 2);
            assert!(combine(vec![
                Err("KMB".into()),
                Err("MTR".into()),
                timed_out,
                Err("GMB".into()),
                Err("LRT".into())
            ])
            .is_err());
            assert!(with_timeout("GMB", duration, async {
                Ok::<_, String>(Vec::<NearbyDeparture>::new())
            })
            .await
            .unwrap()
            .is_empty());
            assert_eq!(
                with_timeout::<()>("LRT", duration, async { Err("offline".into()) })
                    .await
                    .unwrap_err(),
                "offline"
            );
        });
    }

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
