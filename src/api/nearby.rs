use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::task::{Context, Poll, Waker};

use futures::{stream, FutureExt, StreamExt};
use serde::Deserialize;

use super::{
    catalog, ctb, deserialize_string, ferry, get_json, gmb, lrt, minutes_until, mtr, rail_data,
    schedule, tram, DataResponse,
};

const KMB: &str = "https://data.etabus.gov.hk/v1/transport/kmb";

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
    Tram {
        stop_code: String,
        direction: String,
    },
    Ferry {
        pier_id: String,
        route_id: String,
        destination: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct NearbyDeparture {
    pub kind: DepartureKind,
    pub route: String,
    /// English route label for the few modes whose "route" is a name rather
    /// than a number — ferries publish bilingual long names, and rows in
    /// English mode should not carry the Chinese one.
    pub route_en: String,
    pub colour: String,
    pub destination: String,
    pub destination_en: String,
    pub stop_name: String,
    pub stop_name_en: String,
    pub minutes: Option<i64>,
    /// True when `minutes` came from the timetable pack rather than a live
    /// feed — the card shows it dimmed without the live pulse.
    pub scheduled: bool,
    pub distance_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct NearbyStop {
    pub stop: String,
    pub name_tc: String,
    pub name_en: String,
    #[cfg(test)]
    #[serde(deserialize_with = "deserialize_string")]
    pub lat: String,
    #[cfg(test)]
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
    #[serde(default)]
    dest_en: String,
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

#[cfg(test)]
fn select_nearby_stops(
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
            DepartureKind::Tram { direction, .. } => (
                "TRAM".into(),
                "電車".to_owned(),
                direction.clone(),
                String::new(),
            ),
            DepartureKind::Ferry {
                route_id,
                destination,
                ..
            } => (
                "FERRY".into(),
                route_id.clone(),
                destination.clone(),
                String::new(),
            ),
        };
        match grouped.get_mut(&key) {
            Some(previous) => {
                let eta_rank = |row: &NearbyDeparture| {
                    if row.minutes.is_some() && !row.scheduled {
                        2
                    } else if row.minutes.is_some() {
                        1
                    } else {
                        0
                    }
                };
                let row_rank = eta_rank(&row);
                let previous_rank = eta_rank(previous);
                if (row_rank > previous_rank)
                    || (row_rank == previous_rank
                        && (row.distance_m < previous.distance_m
                            || (row.distance_m == previous.distance_m
                                && minute_key(row.minutes) < minute_key(previous.minutes))))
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

impl From<&catalog::Stop> for NearbyStop {
    fn from(stop: &catalog::Stop) -> Self {
        Self {
            stop: stop.id.clone(),
            name_tc: stop.name_tc.clone(),
            name_en: stop.name_en.clone(),
            #[cfg(test)]
            lat: stop.lat.to_string(),
            #[cfg(test)]
            lon: stop.lon.to_string(),
        }
    }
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
            route_en: String::new(),
            destination: eta.dest_tc,
            destination_en: eta.dest_en,
            stop_name: stop.name_tc.clone(),
            stop_name_en: stop.name_en.clone(),
            minutes: minutes_until(eta.eta.as_deref()),
            scheduled: false,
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

async fn buses(
    lat: f64,
    lon: f64,
    radius_m: f64,
    stop_limit: usize,
) -> Result<Vec<NearbyDeparture>, String> {
    let selected = catalog::nearby(catalog::Operator::Kmb, lat, lon, radius_m, stop_limit);
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let results = stream::iter(selected.into_iter().map(|(stop, distance, _)| async move {
        let stop = NearbyStop::from(stop);
        let _slot = eta_slot().await;
        let response: DataResponse<Vec<StopEta>> = with_timeout(
            "KMB ETA",
            ETA_REQUEST_TIMEOUT,
            get_json(&format!(
                "{KMB}/stop-eta/{}",
                urlencoding::encode(&stop.stop)
            )),
        )
        .await?;
        Ok(bus_rows(&stop, distance, response.data))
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
            // After the last train the MTR API serves tomorrow morning's
            // first departure with a multi-hour countdown — the same noise
            // the ferry and tram horizons already filter out.
            if train.minutes().is_some_and(|minutes| minutes > 120) {
                return None;
            }
            Some(NearbyDeparture {
                kind: DepartureKind::Mtr {
                    line_code: line.code.clone(),
                    station_code: station.code.clone(),
                    direction: direction.into(),
                },
                route: line.code.clone(),
                colour: line.colour.clone(),
                route_en: String::new(),
                destination: names
                    .get(&train.dest)
                    .cloned()
                    .unwrap_or_else(|| train.dest.clone()),
                destination_en: rail_data::mtr_station(&train.dest)
                    .map(|station| station.name_en.to_owned())
                    .unwrap_or_else(|| train.dest.clone()),
                stop_name: station.chinese.clone(),
                stop_name_en: station.english.clone(),
                minutes: train.minutes(),
                scheduled: false,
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
            let _slot = eta_slot().await;
            let schedule = with_timeout(
                "MTR ETA",
                ETA_REQUEST_TIMEOUT,
                mtr::schedule(&line.code, &station.code),
            )
            .await?;
            Ok(train_rows(line, station, distance, schedule, names))
        }
    }))
    .buffer_unordered(6)
    .collect()
    .await;
    combine(results)
}

const ETA_CONCURRENCY: usize = 6;
/// Total live-ETA requests in flight across every operator pipeline. The six
/// operators otherwise run at once with six jobs each — a worst-case burst of
/// 36 concurrent HTTPS/TLS/JSON jobs, which saturates low-end Android CPUs.
const ETA_GLOBAL_IN_FLIGHT: usize = 6;
const ETA_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

struct EtaSlotState {
    in_flight: usize,
    waiters: VecDeque<Waker>,
}

static ETA_SLOTS: LazyLock<Mutex<EtaSlotState>> = LazyLock::new(|| {
    Mutex::new(EtaSlotState {
        in_flight: 0,
        waiters: VecDeque::new(),
    })
});

struct EtaSlot;

impl Drop for EtaSlot {
    fn drop(&mut self) {
        let Ok(mut state) = ETA_SLOTS.lock() else {
            return;
        };
        state.in_flight = state.in_flight.saturating_sub(1);
        if state.in_flight < ETA_GLOBAL_IN_FLIGHT {
            // Cancelled waiters are harmless here: every waiter repolls and
            // re-registers, so waking the whole small queue keeps the fair
            // slot handoff correct even when some wakers are stale.
            for waker in state.waiters.drain(..) {
                waker.wake();
            }
        }
    }
}

struct EtaSlotFuture;

impl std::future::Future for EtaSlotFuture {
    type Output = EtaSlot;

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = match ETA_SLOTS.lock() {
            Ok(state) => state,
            Err(_) => return Poll::Ready(EtaSlot),
        };
        if state.in_flight < ETA_GLOBAL_IN_FLIGHT {
            state.in_flight += 1;
            Poll::Ready(EtaSlot)
        } else {
            state.waiters.push_back(cx.waker().clone());
            Poll::Pending
        }
    }
}

fn eta_slot() -> EtaSlotFuture {
    EtaSlotFuture
}
/// Stops per operator covered by the bundled route scan and live ETA
/// fetches. Fixed for the session so the card set never shifts mid-scroll.
pub const NEARBY_STOP_LIMIT: usize = 8;

struct Service {
    route: String,
    id: String,
    direction: String,
    destination: String,
    destination_en: String,
    region: String,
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
                route_en: String::new(),
                destination: eta.dest_tc.unwrap_or_default(),
                destination_en: eta.dest_en.unwrap_or_default(),
                stop_name: stop.name_tc.clone(),
                stop_name_en: stop.name_en.clone(),
                minutes: minutes_until(eta.eta.as_deref()),
                scheduled: false,
                distance_m,
            })
        })
        .collect()
}

fn gmb_service_minutes(etas: &[gmb::StopEtas], service: &Service) -> Option<i64> {
    etas.iter()
        .find(|eta| eta.route_id == service.id && eta.route_seq == service.direction)
        .and_then(|eta| {
            eta.eta
                .iter()
                .filter_map(|eta| minutes_until(eta.eta.as_deref()))
                .min()
        })
}

fn gmb_rows(
    stop: &NearbyStop,
    distance_m: f64,
    services: &[Service],
    etas: Vec<gmb::StopEtas>,
) -> Vec<NearbyDeparture> {
    services
        .iter()
        .map(|service| {
            let minutes = gmb_service_minutes(&etas, service);
            NearbyDeparture {
                kind: DepartureKind::Gmb {
                    stop_id: stop.stop.clone(),
                    route_id: service.id.clone(),
                    route_seq: service.direction.clone(),
                    region: service.region.clone(),
                },
                route: service.route.clone(),
                colour: "#34C759".into(),
                route_en: String::new(),
                destination: service.destination.clone(),
                destination_en: service.destination_en.clone(),
                stop_name: stop.name_tc.clone(),
                stop_name_en: stop.name_en.clone(),
                minutes,
                scheduled: false,
                distance_m,
            }
        })
        .collect()
}

async fn minibus_departures(
    lat: f64,
    lon: f64,
    radius_m: f64,
    stop_limit: usize,
) -> Result<Vec<NearbyDeparture>, String> {
    let selected = catalog::nearby(catalog::Operator::Gmb, lat, lon, radius_m, stop_limit);
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    // Routes the timetable pack does not cover cannot be time-filtered —
    // fetch their published windows once per session so the next refresh
    // can apply the same service-window rule.
    let missing: Vec<(String, String)> = selected
        .iter()
        .flat_map(|(_, _, services)| services.iter())
        .map(|&id| {
            let row = &catalog::routes()[id];
            (row.region.clone(), row.number().to_owned())
        })
        .filter(|(region, route)| {
            !region.is_empty()
                && !schedule::gmb_pack_known(region, route)
                && !schedule::gmb_cached(region, route)
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .take(8)
        .collect();
    stream::iter(missing.into_iter().map(|(region, route)| async move {
        let _slot = eta_slot().await;
        if let Ok(seqs) = with_timeout(
            "GMB headways",
            ETA_REQUEST_TIMEOUT,
            gmb::headways(&region, &route),
        )
        .await
        {
            schedule::record_gmb_headways(&region, &route, &seqs);
        }
    }))
    .buffer_unordered(3)
    .collect::<Vec<_>>()
    .await;
    let results = stream::iter(
        selected
            .into_iter()
            .map(|(stop, distance, routes)| async move {
                let stop = NearbyStop::from(stop);
                let etas = {
                    let _slot = eta_slot().await;
                    with_timeout("GMB ETA", ETA_REQUEST_TIMEOUT, gmb::stop_etas(&stop.stop)).await?
                };
                let services = routes
                    .iter()
                    .filter_map(|&id| {
                        let row = &catalog::routes()[id];
                        let service = Service {
                            route: row.number().to_owned(),
                            id: row.id.clone(),
                            direction: row.direction.clone(),
                            destination: row.destination.clone(),
                            destination_en: row.destination_en.clone(),
                            region: row.region.clone(),
                        };
                        // A live prediction proves the service is running even when
                        // the timetable pack lacks this stop/variant combination.
                        (gmb_service_minutes(&etas, &service).is_some()
                            || !matches!(
                                schedule::service_window(row, &stop.stop),
                                schedule::ServiceWindow::Inactive
                            ))
                        .then_some(service)
                    })
                    .collect::<Vec<_>>();
                Ok(gmb_rows(&stop, distance, &services, etas))
            }),
    )
    .buffer_unordered(ETA_CONCURRENCY)
    .collect()
    .await;
    combine(results)
}

async fn citybus_departures(
    lat: f64,
    lon: f64,
    radius_m: f64,
    stop_limit: usize,
    fetch: impl AsyncFn(&str, &str) -> Result<Vec<ctb::Eta>, String>,
) -> Result<Vec<NearbyDeparture>, String> {
    let selected = catalog::nearby(catalog::Operator::Ctb, lat, lon, radius_m, stop_limit);
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let jobs = selected.into_iter().flat_map(|(stop, distance, routes)| {
        let numbers: std::collections::BTreeSet<_> = routes
            .iter()
            .map(|&id| catalog::routes()[id].number())
            .collect();
        numbers
            .into_iter()
            .map(move |route| (stop, distance, route))
    });
    let results = stream::iter(jobs.map(|(stop, distance, route)| {
        let fetch = &fetch;
        async move {
            let _slot = eta_slot().await;
            let etas = with_timeout(
                "CTB ETA",
                std::time::Duration::from_secs(3),
                fetch(&stop.id, route),
            )
            .await?;
            Ok(ctb_rows(&NearbyStop::from(stop), distance, route, etas))
        }
    }))
    .buffer_unordered(ETA_CONCURRENCY)
    .collect()
    .await;
    combine(results)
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
                    route_en: String::new(),
                    destination: route.dest_ch,
                    destination_en: route.dest_en,
                    stop_name: station.chinese.clone(),
                    stop_name_en: station.english.clone(),
                    minutes: lrt::arrival_minutes(&route.time_ch),
                    scheduled: false,
                    distance_m,
                })
        })
        .collect()
}

async fn light_rail(
    lat: f64,
    lon: f64,
    radius_m: f64,
    stop_limit: usize,
) -> Result<Vec<NearbyDeparture>, String> {
    let stations = lrt::stations()?;
    let mut selected: Vec<_> = stations
        .iter()
        .filter_map(|station| {
            let distance = haversine_distance(lat, lon, station.lat?, station.lon?);
            (distance <= radius_m).then_some((station, distance))
        })
        .collect();
    selected.sort_by(|a, b| a.1.total_cmp(&b.1));
    selected.truncate(stop_limit);
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let results = stream::iter(selected.into_iter().map(|(station, distance)| async move {
        let _slot = eta_slot().await;
        Ok(lrt_rows(
            station,
            distance,
            with_timeout("LRT ETA", ETA_REQUEST_TIMEOUT, lrt::schedule(&station.id)).await?,
        ))
    }))
    .buffer_unordered(ETA_CONCURRENCY)
    .collect()
    .await;
    combine(results)
}

/// Ferry rows mirror the rail pattern: piers are the stops, one row per
/// route at each nearby pier with a direction page per destination pier.
/// GTFS headway data is a schedule, not a live feed, so minutes always
/// carry `scheduled: true` and render dimmed.
/// Approximate coordinates of every pier in the ferry GTFS feed (lon, lat),
/// captured from the 2026-12 dataset. `ferries` uses them as a cheap gate:
/// a user nowhere near any pier skips the multi-megabyte timetable download
/// entirely instead of blocking the nearby commit behind it. A newly opened
/// pier missing here only means its rows appear once the app updates — the
/// 150m margin absorbs small berth relocations.
const PIER_GATES: &[(f64, f64)] = &[
    (113.8607, 22.2524), (113.904, 22.2937), (113.9404, 22.2942), (113.9661, 22.3721),
    (114.0003, 22.2397), (114.002, 22.2644), (114.0022, 22.265), (114.0169, 22.3063),
    (114.0178, 22.2969), (114.0218, 22.293), (114.023, 22.282), (114.0277, 22.258),
    (114.0285, 22.2086), (114.0371, 22.2845), (114.0377, 22.2841), (114.0643, 22.3529),
    (114.1089, 22.2263), (114.1099, 22.2366), (114.1107, 22.3667), (114.1309, 22.2056),
    (114.1311, 22.2063), (114.1456, 22.2092), (114.1526, 22.2474), (114.1542, 22.2447),
    (114.1543, 22.2471), (114.1555, 22.2466), (114.1565, 22.2883), (114.1575, 22.288),
    (114.1584, 22.2879), (114.1587, 22.2996), (114.1594, 22.2876), (114.1603, 22.2873),
    (114.1611, 22.2869), (114.1621, 22.2866), (114.1626, 22.286), (114.1686, 22.2938),
    (114.174, 22.2847), (114.1763, 22.283), (114.1764, 22.2952), (114.1893, 22.3003),
    (114.1903, 22.3011), (114.1943, 22.3179), (114.1999, 22.2938), (114.2009, 22.2942),
    (114.2101, 22.2174), (114.213, 22.3098), (114.2144, 22.4172), (114.2147, 22.4147),
    (114.2213, 22.4111), (114.2214, 22.3062), (114.2241, 22.2864), (114.2252, 22.2846),
    (114.2275, 22.5413), (114.2365, 22.2908), (114.253, 22.1633), (114.261, 22.3012),
    (114.2631, 22.5297), (114.2698, 22.5504), (114.2755, 22.3814), (114.2814, 22.4408),
    (114.2887, 22.2548), (114.29, 22.5501), (114.2932, 22.2585), (114.2999, 22.4569),
    (114.3206, 22.3424), (114.3372, 22.4356), (114.353, 22.3504), (114.3536, 22.4249),
    (114.3586, 22.4704), (114.3605, 22.4585), (114.3608, 22.3334), (114.4335, 22.5451),
];

fn near_any_pier_gate(lat: f64, lon: f64, radius_m: f64) -> bool {
    PIER_GATES
        .iter()
        .any(|(pier_lon, pier_lat)| haversine_distance(lat, lon, *pier_lat, *pier_lon) <= radius_m + 150.0)
}

async fn ferries(
    lat: f64,
    lon: f64,
    radius_m: f64,
    stop_limit: usize,
) -> Result<Vec<NearbyDeparture>, String> {
    if !near_any_pier_gate(lat, lon, radius_m) {
        return Ok(Vec::new());
    }
    let piers = ferry::piers().await.map_err(|e| {
        e
    })?;
    let mut selected: Vec<_> = piers
        .iter()
        .filter_map(|pier| {
            let distance = haversine_distance(lat, lon, pier.lat, pier.lon);
            (distance <= radius_m).then_some((pier, distance))
        })
        .collect();
    selected.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.stop_id.cmp(&b.0.stop_id)));
    selected.truncate(stop_limit);
    let now = chrono::Utc::now();
    let mut rows = Vec::new();
    for (pier, distance_m) in selected {
        let departures = with_timeout(
            "ferry departures",
            ETA_REQUEST_TIMEOUT,
            ferry::upcoming_departures(&pier.stop_id, now, 24),
        )
        .await
        .unwrap_or_default();
        // One row per route+direction; the nearest sailing carries the minutes.
        let mut groups = std::collections::BTreeMap::<(String, String), (i64, &ferry::Departure)>::new();
        for departure in &departures {
            let key = (departure.route_id.clone(), departure.destination.clone());
            groups
                .entry(key)
                .and_modify(|existing| {
                    if departure.minutes_until < existing.0 {
                        *existing = (departure.minutes_until, departure);
                    }
                })
                .or_insert((departure.minutes_until, departure));
        }
        for ((route_id, _), (minutes, departure)) in groups {
            // Out-of-service hours: the next sailing can be five-plus hours
            // away, and buses/rail vanish from the nearby list overnight —
            // a timetable row that far out is noise, not a departure.
            if minutes > 120 {
                continue;
            }
            rows.push(NearbyDeparture {
                kind: DepartureKind::Ferry {
                    pier_id: pier.stop_id.clone(),
                    route_id: route_id.clone(),
                    destination: departure.destination.clone(),
                },
                route: if departure.route_name_zh.is_empty() {
                    departure.route_name.clone()
                } else {
                    departure.route_name_zh.clone()
                },
                colour: "#0077BE".into(),
                route_en: departure.route_name.clone(),
                destination: if departure.destination_zh.is_empty() {
                    departure.destination.clone()
                } else {
                    departure.destination_zh.clone()
                },
                destination_en: departure.destination.clone(),
                stop_name: if pier.stop_name_zh.is_empty() {
                    pier.stop_name.clone()
                } else {
                    pier.stop_name_zh.clone()
                },
                stop_name_en: pier.stop_name.clone(),
                minutes: Some(minutes),
                scheduled: true,
                distance_m,
            });
        }
    }
    Ok(rows)
}

/// Tram rows behave like MTR rows: one row per direction at the nearest
/// stop, showing the next departure's terminus and ETA.
async fn trams(
    lat: f64,
    lon: f64,
    radius_m: f64,
    stop_limit: usize,
) -> Result<Vec<NearbyDeparture>, String> {
    // Nearby only needs static coordinates/names; using the bundled copy keeps
    // a slow tram metadata site from stalling the whole refresh loop.
    let stops = tram::bundled_stops()?;
    let mut selected: Vec<_> = stops
        .iter()
        .map(|stop| (stop, haversine_distance(lat, lon, stop.lat, stop.lon)))
        .filter(|(_, distance)| *distance <= radius_m)
        .collect();
    selected.sort_by(|a, b| a.1.total_cmp(&b.1));
    selected.truncate(stop_limit);
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    type TramResult = Result<
        (
            String,
            tram::Direction,
            String,
            String,
            f64,
            Vec<tram::Departure>,
        ),
        String,
    >;
    let results: Vec<TramResult> =
        stream::iter(selected.into_iter().flat_map(|(stop, distance)| {
            tram::stop_directions(&stop.code)
                .iter()
                .map(move |direction| {
                    let code = stop.code.clone();
                    let name = stop.name_tc.clone();
                    let name_en = stop.name_en.clone();
                    async move {
                        let _slot = eta_slot().await;
                        // The tram client budgets its primary and fallback feeds separately;
                        // wrapping both in one nearby deadline would starve the fallback.
                        let rows = tram::upcoming_departures(&code, *direction).await?;
                        Ok((code, *direction, name, name_en, distance, rows))
                    }
                })
                .collect::<Vec<_>>()
        }))
        .buffer_unordered(ETA_CONCURRENCY)
        .collect()
        .await;
    let mut rows = Vec::new();
    for result in results {
        let Ok((code, direction, name, name_en, distance, departures)) = result else {
            continue;
        };
        let Some(next) = departures.iter().min_by_key(|row| row.minutes_until) else {
            continue;
        };
        // Tram times are computed from the timetable regardless of the
        // service day — after the last tram the "next" one is tomorrow
        // morning, hours away, and the row is noise beside live night
        // buses. Same two-hour horizon as the ferries.
        if next.minutes_until > 120 {
            continue;
        }
        rows.push(NearbyDeparture {
            kind: DepartureKind::Tram {
                stop_code: code,
                direction: direction.as_str().to_owned(),
            },
            route: "電車".into(),
            colour: TRAM_COLOUR.into(),
            route_en: String::new(),
            destination: next.destination_tc.clone(),
            destination_en: next.destination_en.clone(),
            stop_name: name,
            stop_name_en: name_en,
            minutes: Some(next.minutes_until.max(0)),
            scheduled: false,
            distance_m: distance,
        });
    }
    Ok(rows)
}

const TRAM_COLOUR: &str = "#005a33";

/// Nearby catalog rows within `radius`, covering up to `stop_limit` stops
/// per operator. Each catalog route-variant first passes the timetable
/// window check from [`schedule`] — the Wheels rule that keeps night and
/// special departures off the daytime homescreen — and carries a scheduled
/// ETA so the card never waits on live feeds to show a time.
pub fn bundled_departures_within(
    lat: f64,
    lon: f64,
    radius: f64,
    stop_limit: usize,
) -> Vec<NearbyDeparture> {
    bundled_departures_with_schedule(lat, lon, radius, stop_limit, schedule::service_window)
}

fn bundled_departures_with_schedule(
    lat: f64,
    lon: f64,
    radius: f64,
    stop_limit: usize,
    service_window: impl Fn(&catalog::Route, &str) -> schedule::ServiceWindow,
) -> Vec<NearbyDeparture> {
    if !valid_location(lat, lon, radius) {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for operator in [
        catalog::Operator::Kmb,
        catalog::Operator::Ctb,
        catalog::Operator::Gmb,
    ] {
        for (stop, distance_m, services) in catalog::nearby(operator, lat, lon, radius, stop_limit)
        {
            for &service in services {
                let route = &catalog::routes()[service];
                let (minutes, scheduled) = match service_window(route, &stop.id) {
                    schedule::ServiceWindow::Inactive => continue,
                    schedule::ServiceWindow::Active { next_secs } => (
                        next_secs.map(|secs| ((secs.max(0) as f64) / 60.0).round() as i64),
                        true,
                    ),
                    schedule::ServiceWindow::Unknown => (None, false),
                };
                let (kind, colour) = match operator {
                    catalog::Operator::Kmb => (
                        DepartureKind::Kmb {
                            stop_id: stop.id.clone(),
                            route: route.id.clone(),
                            bound: route.direction.clone(),
                            service_type: route.service_type().to_owned(),
                        },
                        "#e8262a",
                    ),
                    catalog::Operator::Ctb => (
                        DepartureKind::Ctb {
                            stop_id: stop.id.clone(),
                            route: route.id.clone(),
                            direction: route.direction.clone(),
                        },
                        "#e8b500",
                    ),
                    catalog::Operator::Gmb => (
                        DepartureKind::Gmb {
                            stop_id: stop.id.clone(),
                            route_id: route.id.clone(),
                            route_seq: route.direction.clone(),
                            region: route.region.clone(),
                        },
                        "#34C759",
                    ),
                };
                rows.push(NearbyDeparture {
                    kind,
                    route: route.number().to_owned(),
                    colour: colour.to_owned(),
                    route_en: String::new(),
                    destination: route.destination.clone(),
                    destination_en: route.destination_en.clone(),
                    stop_name: stop.name_tc.clone(),
                    stop_name_en: stop.name_en.clone(),
                    minutes,
                    scheduled,
                    distance_m,
                });
            }
        }
    }
    for (station, distance_m) in rail_data::nearest_mtr_stations(lat, lon, stop_limit) {
        if distance_m > radius {
            continue;
        }
        for &line_code in station.lines {
            let line = rail_data::mtr_line(line_code);
            let terminus = |last: bool| {
                line.and_then(|line| {
                    let station = if last {
                        line.stations.last()
                    } else {
                        line.stations.first()
                    };
                    station.and_then(|code| rail_data::mtr_station(code))
                })
            };
            for (direction, terminus_station) in [("UP", terminus(false)), ("DOWN", terminus(true))]
            {
                rows.push(NearbyDeparture {
                    kind: DepartureKind::Mtr {
                        line_code: line_code.to_owned(),
                        station_code: station.code.to_owned(),
                        direction: direction.to_owned(),
                    },
                    route: line_code.to_owned(),
                    colour: mtr::line_colour(line_code).to_owned(),
                    route_en: String::new(),
                    destination: terminus_station
                        .map(|station| station.name_zh.to_owned())
                        .unwrap_or_else(|| mtr::line_name(line_code).to_owned()),
                    destination_en: terminus_station
                        .map(|station| station.name_en.to_owned())
                        .unwrap_or_else(|| mtr::line_name(line_code).to_owned()),
                    stop_name: station.name_zh.to_owned(),
                    stop_name_en: station.name_en.to_owned(),
                    minutes: None,
                    scheduled: false,
                    distance_m,
                });
            }
        }
    }
    for (station, distance_m) in rail_data::nearest_light_rail_stops(lat, lon, stop_limit) {
        if distance_m > radius {
            continue;
        }
        for &route in station.routes {
            rows.push(NearbyDeparture {
                kind: DepartureKind::Lrt {
                    station_id: station.id.to_string(),
                    route: route.to_owned(),
                    platform: String::new(),
                    destination: String::new(),
                },
                route: route.to_owned(),
                colour: "#d3a809".to_owned(),
                route_en: String::new(),
                destination: station.name_zh.to_owned(),
                destination_en: station.name_en.to_owned(),
                stop_name: station.name_zh.to_owned(),
                stop_name_en: station.name_en.to_owned(),
                minutes: None,
                scheduled: false,
                distance_m,
            });
        }
    }
    group_departures(rows)
}

/// One direction page inside a [`NearbyRow`]: for joint (cross-harbour)
/// services the KMB and CTB legs of the same physical direction are merged,
/// so `kinds` can hold both operators' identifiers. Wheels shows the
/// nearest stop of each direction, so the page tracks its stop's canonical
/// id and distance to let a nearer stop replace a further one.
#[derive(Clone, Debug, PartialEq)]
pub struct NearbyPage {
    pub kinds: Vec<DepartureKind>,
    pub destination: String,
    pub destination_en: String,
    pub stop_name: String,
    pub stop_name_en: String,
    pub minutes: Option<i64>,
    /// True while `minutes` still comes from the timetable fallback rather
    /// than a live ETA — rendered dimmed and without the pulse icon.
    pub scheduled: bool,
    pub stop: String,
    pub stop_distance: f64,
}

/// A swipeable nearby row: one route/variant at one stop with a horizontal
/// page per direction, matching the reference app's `RouteCard` pager.
#[derive(Clone, Debug, PartialEq)]
pub struct NearbyRow {
    pub route: String,
    pub route_en: String,
    pub colour: String,
    pub joint_colour: Option<String>,
    pub stop_name: String,
    pub stop_name_en: String,
    pub distance_m: f64,
    pub pages: Vec<NearbyPage>,
}

type JointMap = std::collections::HashMap<(String, String, String), String>;

fn joint_directions() -> &'static JointMap {
    static MAP: std::sync::LazyLock<JointMap> = std::sync::LazyLock::new(|| {
        catalog::routes()
            .iter()
            .filter(|row| !row.joint_direction.is_empty())
            .map(|row| {
                let operator = match row.operator {
                    catalog::Operator::Kmb => "KMB",
                    catalog::Operator::Ctb => "CTB",
                    catalog::Operator::Gmb => "GMB",
                };
                (
                    (operator.to_owned(), row.id.clone(), row.direction.clone()),
                    row.joint_direction.clone(),
                )
            })
            .collect()
    });
    &MAP
}

/// Group flat departures into swipeable rows. Mirroring Wheels'
/// `get_homescreen_routes`, a row is one *route* — not one route at one
/// stop — so a route serving several nearby stops still renders a single
/// card. Each direction page shows that direction's nearest stop; the KMB
/// and CTB legs of a joint route fold into the same page through the
/// canonical (KMB) direction codes.
pub fn into_rows(rows: Vec<NearbyDeparture>) -> Vec<NearbyRow> {
    let joints = joint_directions();
    // A CTB route with a KMB counterpart joins the shared "BUS" group;
    // standalone CTB routes keep their own group so e.g. CTB "2" never
    // merges with the unrelated KMB "2".
    let joint_ctb: std::collections::HashSet<&String> = joints
        .keys()
        .filter(|(operator, _, _)| operator == "CTB")
        .map(|(_, route, _)| route)
        .collect();
    let mut out: Vec<NearbyRow> = Vec::new();
    let mut index = std::collections::HashMap::<(&'static str, String), usize>::new();
    let mut page_keys = std::collections::HashMap::<(usize, String), usize>::new();
    for row in rows {
        // KMB and Citybus use different ids for the same physical stop —
        // KMB alone mints several ids for one point — so canonical ids keep
        // both operators' departures on the same page.
        let alias_stop = |stop_id: &String| -> String {
            let id = crate::api::catalog::joint_stop_alias()
                .get(stop_id)
                .map_or(stop_id.as_str(), String::as_str);
            crate::api::catalog::stop_cluster()
                .get(id)
                .cloned()
                .unwrap_or_else(|| id.to_owned())
        };
        let (row_key, page_key, canonical_stop) = match &row.kind {
            DepartureKind::Kmb {
                stop_id,
                route,
                bound,
                ..
            } => (("BUS", route.clone()), bound.clone(), alias_stop(stop_id)),
            DepartureKind::Ctb {
                stop_id,
                route,
                direction,
            } => {
                let canonical = joints
                    .get(&("CTB".to_owned(), route.clone(), direction.clone()))
                    .cloned()
                    .unwrap_or_else(|| direction.clone());
                (
                    (
                        if joint_ctb.contains(route) {
                            "BUS"
                        } else {
                            "CTB"
                        },
                        route.clone(),
                    ),
                    canonical,
                    alias_stop(stop_id),
                )
            }
            DepartureKind::Gmb {
                stop_id,
                route_id,
                route_seq,
                ..
            } => (
                ("GMB", route_id.clone()),
                route_seq.clone(),
                stop_id.clone(),
            ),
            DepartureKind::Mtr {
                line_code,
                station_code,
                direction,
            } => (
                ("MTR", line_code.clone()),
                direction.clone(),
                station_code.clone(),
            ),
            DepartureKind::Lrt {
                station_id,
                route,
                destination,
                ..
            } => (
                ("LRT", route.clone()),
                destination.clone(),
                station_id.clone(),
            ),
            DepartureKind::Tram {
                stop_code,
                direction,
            } => (
                ("TRAM", String::new()),
                direction.clone(),
                stop_code.clone(),
            ),
            DepartureKind::Ferry {
                pier_id,
                route_id,
                destination,
            } => (
                ("FERRY", route_id.clone()),
                destination.clone(),
                pier_id.clone(),
            ),
        };
        let row_index = *index.entry(row_key).or_insert_with(|| {
            out.push(NearbyRow {
                route: row.route.clone(),
                colour: row.colour.clone(),
                route_en: row.route_en.clone(),
                joint_colour: None,
                stop_name: row.stop_name.clone(),
                stop_name_en: row.stop_name_en.clone(),
                distance_m: row.distance_m,
                pages: Vec::new(),
            });
            out.len() - 1
        });
        // Live ETA payloads sometimes omit the destination — fall back to
        // the catalog terminus so the card never renders a bare arrow.
        let row_destination = if row.destination.is_empty() {
            match &row.kind {
                DepartureKind::Kmb { route, bound, .. } => {
                    crate::api::catalog::direction_destination(
                        crate::api::catalog::Operator::Kmb,
                        route,
                        bound,
                    )
                    .unwrap_or_default()
                    .to_owned()
                }
                DepartureKind::Ctb {
                    route, direction, ..
                } => crate::api::catalog::direction_destination(
                    crate::api::catalog::Operator::Ctb,
                    route,
                    direction,
                )
                .unwrap_or_default()
                .to_owned(),
                _ => row.destination.clone(),
            }
        } else {
            row.destination.clone()
        };
        let row_destination_en = if row.destination_en.is_empty() {
            match &row.kind {
                DepartureKind::Kmb { route, bound, .. } => {
                    crate::api::catalog::direction_destination_en(
                        crate::api::catalog::Operator::Kmb,
                        route,
                        bound,
                    )
                    .unwrap_or_default()
                    .to_owned()
                }
                DepartureKind::Ctb {
                    route, direction, ..
                } => crate::api::catalog::direction_destination_en(
                    crate::api::catalog::Operator::Ctb,
                    route,
                    direction,
                )
                .unwrap_or_default()
                .to_owned(),
                _ => row.destination_en.clone(),
            }
        } else {
            row.destination_en.clone()
        };
        let entry = &mut out[row_index];
        if row.distance_m < entry.distance_m {
            entry.distance_m = row.distance_m;
            entry.stop_name = row.stop_name.clone();
            entry.stop_name_en = row.stop_name_en.clone();
        }
        let page_index = *page_keys.entry((row_index, page_key)).or_insert_with(|| {
            entry.pages.push(NearbyPage {
                kinds: Vec::new(),
                destination: row_destination.clone(),
                destination_en: row_destination_en.clone(),
                stop_name: row.stop_name.clone(),
                stop_name_en: row.stop_name_en.clone(),
                minutes: None,
                scheduled: false,
                stop: canonical_stop.clone(),
                stop_distance: row.distance_m,
            });
            entry.pages.len() - 1
        });
        let page = &mut entry.pages[page_index];
        if page.stop != canonical_stop {
            // A further stop in the same direction stays off the card —
            // Wheels' direction object carries only the nearest stop.
            if row.distance_m >= page.stop_distance {
                continue;
            }
            page.stop = canonical_stop;
            page.stop_distance = row.distance_m;
            page.stop_name = row.stop_name.clone();
            page.stop_name_en = row.stop_name_en.clone();
            page.destination = row_destination.clone();
            page.destination_en = row.destination_en.clone();
            page.minutes = row.minutes;
            page.scheduled = row.scheduled;
            page.kinds.clear();
            page.kinds.push(row.kind.clone());
            continue;
        }
        // Regular-service KMB variants sort first so a page tap opens the
        // main service rather than a special working.
        let insert_at = match &row.kind {
            DepartureKind::Kmb { service_type, .. } if service_type == "1" => 0,
            DepartureKind::Kmb { .. } => page
                .kinds
                .iter()
                .position(|kind| {
                    !matches!(kind, DepartureKind::Kmb { service_type, .. } if service_type == "1")
                })
                .unwrap_or(page.kinds.len()),
            _ => page.kinds.len(),
        };
        if !page.kinds.contains(&row.kind) {
            page.kinds.insert(insert_at, row.kind.clone());
        }
        let replace_minutes = match (row.scheduled, page.scheduled) {
            _ if page.minutes.is_none() && row.minutes.is_some() => true,
            (false, true) => true,
            (true, false) => false,
            _ => minute_key(row.minutes) < minute_key(page.minutes),
        };
        if replace_minutes {
            page.minutes = row.minutes;
            page.scheduled = row.scheduled;
        }
        // The page label is the canonical direction name — the regular
        // service's terminus — not whichever special working happens to
        // depart first (Wheels' direction_name behaves the same way).
        let canonical_label = match &row.kind {
            DepartureKind::Kmb { service_type, .. } => service_type == "1",
            _ => false,
        };
        if !row_destination.is_empty() && (page.destination.is_empty() || canonical_label) {
            page.destination = row_destination.clone();
            page.destination_en = row_destination_en.clone();
        }
        if matches!(row.kind, DepartureKind::Kmb { .. }) {
            entry.colour = row.colour.clone();
        }
    }
    for row in &mut out {
        // Wheels lists inbound before outbound on route cards.
        let is_bus = row
            .pages
            .iter()
            .flat_map(|page| page.kinds.iter())
            .any(|kind| matches!(kind, DepartureKind::Kmb { .. } | DepartureKind::Ctb { .. }));
        if is_bus {
            row.pages.sort_by_key(|page| {
                page.kinds
                    .first()
                    .map(|kind| match kind {
                        DepartureKind::Kmb { bound, .. } => bound != "I",
                        // Citybus direction letters live in CTB space — a
                        // CTB "O" leg can be the joint route's "I" page.
                        DepartureKind::Ctb {
                            route, direction, ..
                        } => {
                            joints
                                .get(&("CTB".to_owned(), route.clone(), direction.clone()))
                                .map_or(direction.as_str(), String::as_str)
                                != "I"
                        }
                        _ => true,
                    })
                    .unwrap_or(true)
            });
        }
        // A route is joint whenever the catalogue says it is — not only when
        // both operators' departures happen to be present on the page (the
        // partner's ETAs may not have landed yet, which would flip the number
        // back to a single colour until they do).
        let joint = row.pages.iter().any(|page| {
            page.kinds
                .iter()
                .any(|kind| matches!(kind, DepartureKind::Kmb { .. }))
                && page
                    .kinds
                    .iter()
                    .any(|kind| matches!(kind, DepartureKind::Ctb { .. }))
        }) || (row.pages.iter().any(|page| {
            page.kinds
                .iter()
                .any(|kind| matches!(kind, DepartureKind::Kmb { .. } | DepartureKind::Ctb { .. }))
        }) && joints.keys().any(|(_, route, _)| route == &row.route));
        if joint {
            row.joint_colour = Some("#e8b500".to_owned());
        }
    }
    out
}

pub fn with_live_departures(
    bundled: &[NearbyDeparture],
    batches: &[Vec<NearbyDeparture>],
) -> Vec<NearbyDeparture> {
    // A live row whose feed returned no prediction keeps the timetable
    // fallback — "no live ETA" is not "no service", and a scheduled time
    // beats a bare dash until the feed says otherwise.
    let scheduled: std::collections::BTreeMap<_, _> = bundled
        .iter()
        .filter(|row| row.minutes.is_some() && row.scheduled)
        .map(|row| (row.kind.clone(), row.minutes))
        .collect();
    let mut live: Vec<NearbyDeparture> = batches.iter().flatten().cloned().collect();
    for row in &mut live {
        if row.minutes.is_none() {
            if let Some(&minutes) = scheduled.get(&row.kind) {
                row.minutes = minutes;
                row.scheduled = true;
            }
        }
    }
    let live_kinds: std::collections::BTreeSet<_> =
        live.iter().map(|row| row.kind.clone()).collect();
    let live_lrt: std::collections::BTreeSet<_> = live
        .iter()
        .filter_map(|row| match &row.kind {
            DepartureKind::Lrt {
                station_id, route, ..
            } => Some((station_id.clone(), route.clone())),
            _ => None,
        })
        .collect();
    let missing = bundled.iter().filter(|row| match &row.kind {
        DepartureKind::Lrt {
            station_id, route, ..
        } => !live_lrt.contains(&(station_id.clone(), route.clone())),
        _ => !live_kinds.contains(&row.kind),
    });
    group_departures(live.into_iter().chain(missing.cloned()).collect())
}

#[cfg(test)]
pub async fn nearby_departures(
    lat: f64,
    lon: f64,
    radius_m: f64,
    publish: impl FnMut(usize, Vec<NearbyDeparture>),
) -> Result<(), String> {
    nearby_departures_within(lat, lon, radius_m, NEARBY_STOP_LIMIT, publish).await
}

/// Number of operator futures in `nearby_departures_within` — the UI
/// indexes live batches by operator position and must size its array with
/// this constant so adding an operator can never panic at runtime.
pub const OPERATOR_COUNT: usize = 7;

/// Live nearby ETA batches for up to `stop_limit` stops per operator —
/// wider coverage when the sheet is expanded, like Wheels'
/// `expand_eta_coverage`.
pub async fn nearby_departures_within(
    lat: f64,
    lon: f64,
    radius_m: f64,
    stop_limit: usize,
    mut publish: impl FnMut(usize, Vec<NearbyDeparture>),
) -> Result<(), String> {
    if !valid_location(lat, lon, radius_m) {
        return Err("Invalid location or radius".into());
    }
    let operators = [
        buses(lat, lon, radius_m, stop_limit).boxed_local(),
        trains(lat, lon, radius_m).boxed_local(),
        citybus_departures(lat, lon, radius_m, stop_limit, ctb::etas).boxed_local(),
        minibus_departures(lat, lon, radius_m, stop_limit).boxed_local(),
        light_rail(lat, lon, radius_m, stop_limit).boxed_local(),
        trams(lat, lon, radius_m, stop_limit).boxed_local(),
        with_timeout(
            "ferries",
            std::time::Duration::from_secs(10),
            ferries(lat, lon, radius_m, stop_limit),
        )
        .boxed_local(),
    ];
    let mut pending = operators
        .into_iter()
        .enumerate()
        .map(|(operator, request)| async move { (operator, request.await) })
        .collect::<stream::FuturesUnordered<_>>();
    while let Some((operator, result)) = pending.next().await {
        publish(operator, result.unwrap_or_default());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citybus_requests_every_nearby_stop_route_pair() {
        let requests = std::cell::RefCell::new(std::collections::BTreeSet::new());
        let fetch = async |stop: &str, route: &str| {
            assert!(requests
                .borrow_mut()
                .insert((stop.to_owned(), route.to_owned())));
            Ok(Vec::new())
        };
        let (lat, lon, radius) = (22.2976, 114.1722, 500.0);
        futures::executor::block_on(citybus_departures(lat, lon, radius, 8, fetch)).unwrap();
        let expected = catalog::nearby(catalog::Operator::Ctb, lat, lon, radius, 8)
            .into_iter()
            .flat_map(|(stop, _, services)| {
                services
                    .iter()
                    .map(move |&id| (stop.id.clone(), catalog::routes()[id].number().to_owned()))
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert!(expected.len() > 18);
        assert_eq!(requests.into_inner(), expected);
    }

    #[test]
    fn bundled_home_shows_nearby_routes_without_etas() {
        let noon_hkt = "2026-11-21T04:00:00Z"
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap();
        let bundled_departures = |lat, lon, radius| {
            bundled_departures_with_schedule(lat, lon, radius, NEARBY_STOP_LIMIT, |route, stop| {
                schedule::service_window_at(route, stop, noon_hkt)
            })
        };
        let rows = bundled_departures(22.285, 114.157, 500.0);
        assert!(rows
            .iter()
            .any(|row| matches!(row.kind, DepartureKind::Ctb { .. })));
        assert!(rows
            .iter()
            .any(|row| matches!(row.kind, DepartureKind::Kmb { .. })));
        assert!(rows
            .iter()
            .any(|row| matches!(row.kind, DepartureKind::Gmb { .. })));
        assert!(rows
            .iter()
            .all(|row| row.distance_m <= 500.0 && (row.minutes.is_none() || row.scheduled)));

        // A joint route's KMB and Citybus legs at the same physical stop
        // collapse into one card even though the operators use different
        // stop ids.
        let grouped = into_rows(bundled_departures(22.2847, 114.1565, 200.0));
        let joint_101 = grouped
            .iter()
            .filter(|row| row.route == "101")
            .flat_map(|row| row.pages.iter())
            .filter(|page| {
                page.kinds
                    .iter()
                    .any(|kind| matches!(kind, DepartureKind::Kmb { .. }))
                    && page
                        .kinds
                        .iter()
                        .any(|kind| matches!(kind, DepartureKind::Ctb { .. }))
            })
            .count();
        assert!(joint_101 > 0, "{grouped:#?}");

        let mut live = rows[0].clone();
        live.minutes = Some(3);
        live.scheduled = false;
        let merged = with_live_departures(&rows, &[vec![live.clone()]]);
        assert_eq!(merged.len(), rows.len());
        assert_eq!(
            merged
                .iter()
                .find(|row| row.kind == live.kind)
                .unwrap()
                .minutes,
            live.minutes,
        );
        assert_eq!(
            merged
                .iter()
                .filter(|row| row.minutes.is_some() && !row.scheduled)
                .count(),
            1
        );
    }

    #[test]
    fn live_row_without_prediction_keeps_timetable_minutes() {
        let mut bundled = rows(100.0);
        let live_kind = bundled[0].kind.clone();
        bundled[0].minutes = Some(12);
        bundled[0].scheduled = true;
        let mut live = bundled[0].clone();
        live.minutes = None;
        live.scheduled = false;
        let merged = with_live_departures(&bundled, &[vec![live]]);
        let row = merged.iter().find(|row| row.kind == live_kind).unwrap();
        assert_eq!(row.minutes, Some(12));
        assert!(row.scheduled);
    }

    #[test]
    fn live_row_with_prediction_overrides_timetable_minutes() {
        let mut bundled = rows(100.0);
        let live_kind = bundled[0].kind.clone();
        bundled[0].minutes = Some(12);
        bundled[0].scheduled = true;
        let mut live = bundled[0].clone();
        live.minutes = Some(4);
        live.scheduled = false;
        let merged = with_live_departures(&bundled, &[vec![live]]);
        let row = merged.iter().find(|row| row.kind == live_kind).unwrap();
        assert_eq!(row.minutes, Some(4));
        assert!(!row.scheduled);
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
                        destination_en: direction.dest_en,
                        region: "HKI".into(),
                    })
            })
            .collect();
        let location: DataResponse<gmb::StopLocation> =
            serde_json::from_str(include_str!("fixtures/nearby_gmb_stop.json")).unwrap();
        let location = location.data.coordinates.wgs84;
        let stop = NearbyStop {
            stop: "20014489".into(),
            name_tc: "山頂廣場".into(),
            name_en: "The Peak Galleria".into(),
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

        let service = Service {
            route: "15".into(),
            id: "route-15".into(),
            direction: "1".into(),
            destination: "山頂".into(),
            destination_en: "The Peak".into(),
            region: "HKI".into(),
        };
        let stop = NearbyStop {
            stop: "stop-15".into(),
            name_tc: "中環站".into(),
            name_en: "Central Station".into(),
            lat: "22.282".into(),
            lon: "114.158".into(),
        };
        let without_eta = gmb_rows(&stop, 0.0, &[service], vec![]);
        assert_eq!(without_eta.len(), 1);
        assert_eq!(without_eta[0].route, "15");
        assert_eq!(without_eta[0].minutes, None);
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
            dest_en: None,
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
    fn grouping_prefers_a_farther_eta_over_a_nearer_empty_row() {
        let base = minibus_rows(10.0)[0].clone();
        let mut nearer_empty = base.clone();
        nearer_empty.distance_m = 10.0;
        nearer_empty.minutes = None;
        let mut farther_live = base;
        farther_live.distance_m = 200.0;
        farther_live.minutes = Some(4);
        let grouped = group_departures(vec![nearer_empty, farther_live]);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].distance_m, 200.0);
        assert_eq!(grouped[0].minutes, Some(4));
    }

    #[test]
    fn keeps_minibus_variants_as_separate_nearby_rows() {
        let direct = minibus_rows(100.0)
            .into_iter()
            .find(
                |row| matches!(&row.kind, DepartureKind::Gmb { route_seq, .. } if route_seq == "1"),
            )
            .unwrap();
        let mut variant = direct.clone();
        variant.destination = "經華富".into();
        if let DepartureKind::Gmb { route_id, .. } = &mut variant.kind {
            *route_id = "variant-via-wah-fu".into();
        }
        let rows = into_rows(vec![direct, variant]);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.pages.len() == 1));
        assert!(rows.iter().any(|row| row.pages[0].destination == "經華富"));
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
        assert_eq!(grouped.iter().filter(|r| r.distance_m == 10.0).count(), 2);
        assert!(grouped.iter().any(|r| r.minutes.is_some()));
        let mut mixed = rows(10.0);
        mixed.extend(citybus_rows(10.0));
        mixed.extend(minibus_rows(10.0));
        assert_eq!(group_departures(mixed).len(), 6);
    }

    #[test]
    fn five_operators_degrade_on_failure_and_timeout() {
        futures::executor::block_on(async {
            let duration = std::time::Duration::from_millis(1);
            let mutex = futures::lock::Mutex::new(());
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
        assert_eq!(grouped[0].distance_m, 200.0);
        assert!(grouped[0].minutes.is_some());
        assert!(
            matches!(&grouped[0].kind, DepartureKind::Kmb { stop_id, .. } if stop_id != "nearest")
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
        assert!(
            futures::executor::block_on(nearby_departures(91.0, 114.0, 500.0, |_, _| {})).is_err()
        );
        assert!(
            futures::executor::block_on(nearby_departures(22.0, 114.0, -1.0, |_, _| {})).is_err()
        );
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
