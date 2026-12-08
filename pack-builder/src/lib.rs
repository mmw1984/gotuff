use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::Path;

use chrono::{Datelike, Days, NaiveDate};
use hk_planner::fare::{
    FareRules, Fares, FlatFare, Passenger, RailFare, SectionFare, SectionOverride,
};
use hk_planner::pack::{Calendar, Headway, ServiceDays};
use hk_planner::{Coordinates, Network, Operator, RoutePattern, Stop};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use zip::ZipArchive;

pub type Result<T> = std::result::Result<T, String>;

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn rows<T: DeserializeOwned>(reader: impl Read) -> Result<Vec<T>> {
    csv::Reader::from_reader(reader)
        .deserialize()
        .map(|row| row.map_err(error))
        .collect()
}

fn zip_rows<T: DeserializeOwned>(
    zip: &mut ZipArchive<impl Read + Seek>,
    name: &str,
) -> Result<Vec<T>> {
    rows(zip.by_name(name).map_err(error)?)
}

#[derive(Deserialize)]
struct GStop {
    stop_id: String,
    stop_name: String,
    stop_lat: f64,
    stop_lon: f64,
}
#[derive(Deserialize)]
struct GRoute {
    route_id: String,
    agency_id: String,
    route_short_name: String,
    #[serde(default)]
    route_long_name: String,
}
#[derive(Deserialize)]
struct Trip {
    route_id: String,
    service_id: String,
    trip_id: String,
}
#[derive(Deserialize)]
struct Visit {
    trip_id: String,
    arrival_time: String,
    departure_time: String,
    stop_id: String,
    stop_sequence: u32,
}
#[derive(Deserialize)]
struct Frequency {
    trip_id: String,
    start_time: String,
    end_time: String,
    headway_secs: u32,
}
#[derive(Deserialize)]
struct GCalendar {
    service_id: String,
    monday: u8,
    tuesday: u8,
    wednesday: u8,
    thursday: u8,
    friday: u8,
    saturday: u8,
    sunday: u8,
    start_date: String,
    end_date: String,
}
#[derive(Deserialize)]
struct Exception {
    service_id: String,
    date: String,
    exception_type: u8,
}

pub struct Built {
    pub network: Network,
    pub segments: Vec<Vec<u16>>,
    pub headways: Vec<Headway>,
    pub calendar: Calendar,
    pattern_sources: Vec<(String, String, Vec<String>)>,
}

fn operator(agency: &str) -> Result<Operator> {
    Ok(match agency {
        "KMB" => Operator::Kmb,
        "CTB" => Operator::Citybus,
        "GMB" => Operator::Gmb,
        "LWB" => Operator::LongWin,
        // The TD feed now publishes cross-harbour routes under joint
        // agencies instead of split KMB/CTB rows. The app's timetable
        // lookups expect those patterns on the KMB/LWB side (the CTB leg
        // is evaluated through the joint-stop alias), so map them onto
        // the primary operator — matching what the split rows produced.
        "KMB+CTB" => Operator::Kmb,
        "LWB+CTB" => Operator::LongWin,
        "NLB" => Operator::Nlb,
        "LRTFeeder" | "MTRB" => Operator::MtrBus,
        "LR" => Operator::LightRail,
        "MTRR" => Operator::Mtr,
        "TRAM" => Operator::Tram,
        "FERRY" => Operator::Ferry,
        "PTRAM" => Operator::PeakTram,
        "DB" => Operator::DiscoveryBay,
        "PI" => Operator::ParkIsland,
        "XB" => Operator::CrossBoundary,
        _ => return Err(format!("Unsupported GTFS agency {agency}")),
    })
}

pub fn time_seconds(value: &str) -> Result<u32> {
    let parts = value
        .split(':')
        .map(|part| part.parse::<u32>().map_err(error))
        .collect::<Result<Vec<_>>>()?;
    if parts.len() != 3 || parts[1] >= 60 || parts[2] >= 60 {
        return Err(format!("Invalid GTFS time {value}"));
    }
    parts[0]
        .checked_mul(3600)
        .and_then(|v| v.checked_add(parts[1] * 60 + parts[2]))
        .ok_or_else(|| "Time overflow".into())
}
fn minute(value: &str) -> Result<u16> {
    (time_seconds(value)? / 60).try_into().map_err(error)
}
fn gtfs_date(value: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y%m%d").map_err(error)
}

/// Bundled app catalog stop: `[id, name_tc, name_en, lat, lon]`.
type CatalogStopRow = (String, String, String, f64, f64);
/// Bundled catalog sequence: `[operator, route, direction, service_type,
/// [(seq, stop_index)…]]` — the operator namespace a stop belongs to.
type CatalogSequenceRow = (String, String, String, String, Vec<(u32, usize)>);

type CatalogStopEntry = (String, f64, f64, String, bool);

struct CatalogStops {
    /// operator prefix -> (native id, lat, lon, lowercase english name)
    by_operator: std::collections::HashMap<String, Vec<CatalogStopEntry>>,
    /// (operator prefix, route short name) -> stops that route actually
    /// serves in the catalog. Terminus bays of one physical terminus carry
    /// identical names and near-identical coordinates — only the route's
    /// own stop list can tell the correct bay apart.
    by_route: std::collections::HashMap<(String, String), Vec<CatalogStopEntry>>,
    /// (operator prefix, route, direction) -> stops of that direction only.
    /// GMB numbers its directions the same way in both datasets, so the
    /// return trip must not pool the outbound direction's stops.
    by_route_direction: std::collections::HashMap<(String, String, String), Vec<CatalogStopEntry>>,
}

fn load_catalog() -> CatalogStops {
    use flate2::read::GzDecoder;
    use std::io::Read;
    let mut json = Vec::new();
    GzDecoder::new(&include_bytes!("../../data/route-stops.json.gz")[..])
        .read_to_end(&mut json)
        .expect("bundled route-stops archive");
    let (stops, sequences): (Vec<CatalogStopRow>, Vec<CatalogSequenceRow>) =
        serde_json::from_slice(&json).expect("route-stops json");
    let mut by_operator: std::collections::HashMap<String, Vec<CatalogStopEntry>> =
        std::collections::HashMap::new();
    let mut seen: std::collections::HashSet<(String, usize)> = std::collections::HashSet::new();
    let mut by_route: std::collections::HashMap<(String, String), Vec<CatalogStopEntry>> =
        std::collections::HashMap::new();
    let mut seen_route: std::collections::HashSet<(String, String, usize)> =
        std::collections::HashSet::new();
    // Terminus bays sit metres apart with identical names; only the fact
    // that one of them starts or ends a catalog sequence tells the
    // boarding bay from the alighting one.
    let mut endpoints: std::collections::HashSet<(String, String, usize)> =
        std::collections::HashSet::new();
    for (operator, route, _, _, stop_refs) in &sequences {
        if let Some(prefix) = match operator.as_str() {
            "KMB" => Some("KMB"),
            "CTB" => Some("CTB"),
            "GMB" => Some("GMB"),
            _ => None,
        } {
            if let Some((_, first)) = stop_refs.first() {
                endpoints.insert((prefix.to_owned(), route.clone(), *first));
            }
            if let Some((_, last)) = stop_refs.last() {
                endpoints.insert((prefix.to_owned(), route.clone(), *last));
            }
        }
    }
    let mut by_route_direction: std::collections::HashMap<
        (String, String, String),
        Vec<CatalogStopEntry>,
    > = std::collections::HashMap::new();
    let mut seen_direction: std::collections::HashSet<(String, String, String, usize)> =
        std::collections::HashSet::new();
    for (operator, route, direction, _, stop_refs) in &sequences {
        let prefix = match operator.as_str() {
            "KMB" => "KMB",
            "CTB" => "CTB",
            "GMB" => "GMB",
            _ => continue,
        };
        let key = (prefix.to_owned(), route.clone());
        let dkey = (prefix.to_owned(), route.clone(), direction.clone());
        for (_, index) in stop_refs {
            if let Some(row) = stops.get(*index) {
                let is_endpoint =
                    endpoints.contains(&(prefix.to_owned(), route.clone(), *index));
                let entry: CatalogStopEntry = (
                    row.0.clone(),
                    row.3,
                    row.4,
                    row.2.to_lowercase(),
                    is_endpoint,
                );
                if seen.insert((prefix.to_owned(), *index)) {
                    by_operator
                        .entry(prefix.to_owned())
                        .or_default()
                        .push(entry.clone());
                }
                if seen_route.insert((prefix.to_owned(), route.clone(), *index)) {
                    by_route.entry(key.clone()).or_default().push(entry.clone());
                }
                if seen_direction.insert((prefix.to_owned(), route.clone(), direction.clone(), *index)) {
                    by_route_direction
                        .entry(dkey.clone())
                        .or_default()
                        .push(entry);
                }
            }
        }
    }
    CatalogStops {
        by_operator,
        by_route,
        by_route_direction,
    }
}

/// The feed renumbered every stop into a sequential integer namespace,
/// cutting the link to the operator-native ids the app catalog uses
/// (`KMB-A3ADFC…`). Recover the native id by proximity: the same physical
/// pole sits within a few metres in both datasets. `operator` selects the
/// catalog namespace because one pole carries a different native id per
/// operator.
fn native_stop_id(
    catalog: &CatalogStops,
    operator: Operator,
    route: &str,
    direction: &str,
    lat: f64,
    lon: f64,
    name_en: &str,
    prefer_endpoint: bool,
) -> Option<String> {
    let prefix = match operator {
        Operator::Kmb => "KMB",
        Operator::Citybus => "CTB",
        Operator::Gmb => "GMB",
        _ => return None,
    };
    let scoped = catalog
        .by_route
        .get(&(prefix.to_owned(), route.to_owned()));
    let candidates = match scoped {
        Some(list) if !list.is_empty() => list,
        _ => catalog.by_operator.get(prefix)?,
    };
    // GMB shares the direction numbering across both datasets (verified on
    // route 2000410 endpoints) — the return trip must not pool outbound
    // stops, or a roadside pole resolves to the opposite direction's id.
    let directional: Option<&Vec<CatalogStopEntry>> = if operator == Operator::Gmb {
        catalog
            .by_route_direction
            .get(&(prefix.to_owned(), route.to_owned(), direction.to_owned()))
            .filter(|list| !list.is_empty())
    } else {
        None
    };
    let candidates = directional.unwrap_or(candidates);
    let wanted = name_en.to_lowercase();
    let mut best: Option<(&String, f64, bool, bool)> = None;
    for (id, clat, clon, cname, is_endpoint) in candidates {
        let distance = haversine_metres(lat, lon, *clat, *clon);
        if distance > 80.0 {
            continue;
        }
        // Shared road names dominate both feeds; matching the first word
        // of the stop name is a cheap guard against the opposite-direction
        // pole across the street.
        let head = wanted.split(',').next().unwrap_or("").trim();
        let chead = cname.split(',').next().unwrap_or("").trim();
        let name_hit = !head.is_empty() && !chead.is_empty() && (chead == head || chead.contains(head) || head.contains(chead));
        // Boarding at a terminus must land on the bay that actually starts
        // the route — the alighting bay beside it is otherwise just as
        // close and carries the same name.
        let endpoint_hit = !prefer_endpoint || *is_endpoint;
        let rank = (endpoint_hit, name_hit);
        let better = match best {
            None => true,
            Some((_, best_d, best_hit, best_endpoint)) => {
                let best_rank = (best_endpoint, best_hit);
                rank > best_rank || (rank == best_rank && distance < best_d)
            }
        };
        if better {
            best = Some((id, distance, name_hit, endpoint_hit));
        }
    }
    best.map(|(id, _, _, _)| id.clone())
}


/// Tram stop catalog: (code, lowercase english name, lat, lon) per direction.
/// The live tram API only accepts these letter codes, and the feed's
/// renumbered integer ids must be rewritten onto them for
/// `upcoming_departures` to resolve a leg's boarding stop.
fn load_tram_stops() -> (Vec<(String, f64, f64)>, Vec<(String, f64, f64)>) {
    let json: serde_json::Value =
        serde_json::from_str(include_str!("../../data/tram_stops.json")).expect("tram stops json");
    let parse = |key: &str| -> Vec<(String, f64, f64)> {
        json[key]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|row| {
                let arr = row.as_array()?;
                Some((
                    arr[0].as_str()?.to_owned(),
                    arr[3].as_f64()?,
                    arr[4].as_f64()?,
                ))
            })
            .collect()
    };
    (parse("eastbound"), parse("westbound"))
}

/// The feed mashes every operator's variant of a joint stop into one
/// string: "[CTB] 曉翠街, 小西灣道|[KMB+CTB] 曉翠街/<BR>曉翠街, 小西灣道…".
/// Keep the first variant — the richest, with the street name — and drop
/// the agency prefix.
fn clean_stop_name(raw: &str) -> String {
    let first = raw
        .split('|')
        .next()
        .unwrap_or(raw)
        .split("<BR>")
        .next()
        .unwrap_or(raw)
        .trim();
    let stripped = if first.starts_with('[') {
        match first.find(']') {
            Some(end) => first[end + 1..].trim(),
            None => first,
        }
    } else {
        first
    };
    if stripped.is_empty() {
        first.to_owned()
    } else {
        stripped.to_owned()
    }
}

/// Curated GTFS route_id -> GMB region mapping, captured from the
/// etagmb API (the GTFS feed itself publishes no region, and route
/// numbers collide across HKI/KLN/NT). Refresh by re-fetching
/// `/route/{region}` then `/route/{region}/{code}` per code.
fn gmb_regions() -> std::collections::HashMap<&'static str, &'static str> {
    let mut map = std::collections::HashMap::new();
    for line in include_str!("../data/gmb_regions.csv").lines().skip(1) {
        let mut parts = line.split(',');
        if let (Some(id), Some(region), _) = (parts.next(), parts.next(), parts.next()) {
            map.insert(id, region);
        }
    }
    map
}

/// Great-circle distance in metres — used only to spread a trip's
/// published end-to-end duration across untimed intermediate segments.
fn haversine_metres(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6_371_000.0_f64;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().asin()
}

pub fn build_gtfs(
    en: impl Read + Seek,
    tc: Option<impl Read + Seek>,
    start: NaiveDate,
    n_days: u16,
) -> Result<Built> {
    let mut zip = ZipArchive::new(en).map_err(error)?;
    let stops: BTreeMap<_, _> = zip_rows::<GStop>(&mut zip, "stops.txt")?
        .into_iter()
        .map(|mut stop| {
            stop.stop_name = clean_stop_name(&stop.stop_name);
            (stop.stop_id.clone(), stop)
        })
        .collect();
    let chinese: HashMap<_, _> = if let Some(tc) = tc {
        zip_rows::<GStop>(&mut ZipArchive::new(tc).map_err(error)?, "stops.txt")?
            .into_iter()
            .map(|stop| {
                let name = clean_stop_name(&stop.stop_name);
                (stop.stop_id, name)
            })
            .collect()
    } else {
        HashMap::new()
    };
    let routes: BTreeMap<_, _> = zip_rows::<GRoute>(&mut zip, "routes.txt")?
        .into_iter()
        .map(|route| (route.route_id.clone(), route))
        .collect();
    let trips = zip_rows::<Trip>(&mut zip, "trips.txt")?;
    let mut visits: HashMap<String, Vec<Visit>> = HashMap::new();
    for visit in zip_rows::<Visit>(&mut zip, "stop_times.txt")? {
        visits.entry(visit.trip_id.clone()).or_default().push(visit);
    }
    for rows in visits.values_mut() {
        rows.sort_by_key(|row| row.stop_sequence);
    }
    let calendars = zip_rows::<GCalendar>(&mut zip, "calendar.txt")?;
    let exceptions = zip_rows::<Exception>(&mut zip, "calendar_dates.txt")?;
    let mut service_ids: BTreeSet<String> =
        trips.iter().map(|trip| trip.service_id.clone()).collect();
    service_ids.extend(
        exceptions
            .iter()
            .map(|exception| exception.service_id.clone()),
    );
    let service_indices: HashMap<_, _> = service_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), i as u32))
        .collect();
    let mut calendar = Calendar {
        start,
        n_days,
        services: service_ids
            .into_iter()
            .map(|id| ServiceDays {
                id,
                days: vec![0; usize::from(n_days).div_ceil(8)],
            })
            .collect(),
    };
    for row in calendars {
        let Some(index) = service_indices.get(&row.service_id) else {
            continue;
        };
        let first = gtfs_date(&row.start_date)?;
        let last = gtfs_date(&row.end_date)?;
        let weekdays = [
            row.monday,
            row.tuesday,
            row.wednesday,
            row.thursday,
            row.friday,
            row.saturday,
            row.sunday,
        ];
        for day in 0..n_days {
            let date = start
                .checked_add_days(Days::new(u64::from(day)))
                .ok_or("Calendar overflow")?;
            if date >= first
                && date <= last
                && weekdays[date.weekday().num_days_from_monday() as usize] == 1
            {
                calendar.services[*index as usize].days[usize::from(day) / 8] |= 1 << (day % 8);
            }
        }
    }
    for row in exceptions {
        let day = gtfs_date(&row.date)?
            .signed_duration_since(start)
            .num_days();
        if day < 0 || day >= i64::from(n_days) {
            continue;
        }
        let bits = &mut calendar.services[service_indices[&row.service_id] as usize].days
            [day as usize / 8];
        match row.exception_type {
            1 => *bits |= 1 << (day % 8),
            2 => *bits &= !(1 << (day % 8)),
            _ => return Err("Unknown calendar exception".into()),
        }
    }
    let mut network = Network::default();
    let mut segments = Vec::new();
    let mut pattern_sources = Vec::new();
    let mut patterns = BTreeMap::new();
    let mut trip_patterns = HashMap::new();
    let mut used_stops = HashSet::new();
    let catalog_stops = load_catalog();
    let (tram_east, tram_west) = load_tram_stops();
    let mut native_cache: std::collections::HashMap<(Operator, String, String, String, bool), Option<String>> =
        std::collections::HashMap::new();
    let mut native_hits = 0usize;
    let mut native_misses = 0usize;
    let regions = gmb_regions();
    let frequencies = zip_rows::<Frequency>(&mut zip, "frequencies.txt")?;
    let frequency_trips: HashSet<_> = frequencies.iter().map(|row| row.trip_id.as_str()).collect();
    let mut headways = Vec::new();
    for trip in &trips {
        let route = routes.get(&trip.route_id).ok_or("Unresolved trip route")?;
        let operator = operator(&route.agency_id)?;
        let visits = visits.get(&trip.trip_id).ok_or("Trip has no stop visits")?;
        let direction = trip
            .trip_id
            .split('-')
            .nth(1)
            .ok_or("TD trip has no direction component")?
            .to_owned();
        // GMB catalog sequences key by the etagmb numeric route id, which
        // the feed carries verbatim as its own route_id — the display
        // number ("69") would never match and collapses the scope to every
        // minibus stop in the catalogue.
        let route_short = if operator == Operator::Gmb {
            trip.route_id.clone()
        } else {
            route.route_short_name.clone()
        };
        // Tram direction: a long haul's net longitude is authoritative
        // (the Happy Valley services number some eastbound trips "1"), while
        // short loop workings with no real displacement fall back to the
        // trip id's direction component ("2" eastbound, "1" westbound).
        let tram_direction_east = if operator == Operator::Tram && visits.len() > 1 {
            let first = visits.first().and_then(|row| stops.get(&row.stop_id));
            let last = visits.last().and_then(|row| stops.get(&row.stop_id));
            let displacement = match (first, last) {
                (Some(first), Some(last)) => last.stop_lon - first.stop_lon,
                _ => 0.0,
            };
            if displacement > 0.015 {
                Some(true)
            } else if displacement < -0.015 {
                Some(false)
            } else {
                match direction.as_str() {
                    "2" => Some(true),
                    "1" => Some(false),
                    _ => None,
                }
            }
        } else {
            None
        };
        let first_seq = visits.first().map(|row| row.stop_sequence).unwrap_or(0);
        let last_seq = visits.last().map(|row| row.stop_sequence).unwrap_or(0);
        let ids: Vec<String> = visits
            .iter()
            .map(|row| {
                let gtfs_id = row.stop_id.clone();
                if operator == Operator::Tram {
                    if let (Some(east), Some(stop)) = (tram_direction_east, stops.get(&row.stop_id)) {
                        let candidates = if east { &tram_east } else { &tram_west };
                        let mut best: Option<(&String, f64)> = None;
                        for (code, clat, clon) in candidates {
                            let distance =
                                haversine_metres(stop.stop_lat, stop.stop_lon, *clat, *clon);
                            if distance < 80.0 && best.map_or(true, |(_, bd)| distance < bd) {
                                best = Some((code, distance));
                            }
                        }
                        if let Some((code, _)) = best {
                            return code.clone();
                        }
                    }
                    return gtfs_id;
                }
                let position_endpoints = row.stop_sequence == first_seq || row.stop_sequence == last_seq;
                let cache_key = (
                    operator,
                    route_short.clone(),
                    direction.clone(),
                    gtfs_id.clone(),
                    position_endpoints,
                );
                if let Some(cached) = native_cache.get(&cache_key) {
                    if cached.is_some() {
                        native_hits += 1;
                    } else {
                        native_misses += 1;
                    }
                    return cached.clone().unwrap_or(gtfs_id);
                }
                let rewritten = stops
                    .get(&row.stop_id)
                    .and_then(|stop| {
                        native_stop_id(
                            &catalog_stops,
                            operator,
                            &route_short,
                            &direction,
                            stop.stop_lat,
                            stop.stop_lon,
                            &stop.stop_name,
                            position_endpoints,
                        )
                    })
                    .map(|native| {
                        let prefix = match operator {
                            Operator::Kmb => "KMB",
                            Operator::Citybus => "CTB",
                            Operator::Gmb => "GMB",
                            _ => "",
                        };
                        format!("{prefix}-{native}")
                    });
                if rewritten.is_some() {
                    native_hits += 1;
                } else {
                    native_misses += 1;
                }
                native_cache.insert(cache_key, rewritten.clone());
                rewritten.unwrap_or(gtfs_id)
            })
            .collect();
        let key = (trip.route_id.clone(), direction.clone(), ids.clone());
        let pattern = if let Some(pattern) = patterns.get(&key) {
            *pattern
        } else {
            let index = network.routes.len() as u32;
            let mut seconds = vec![0; ids.len()];
            for (i, pair) in visits.windows(2).enumerate() {
                if !pair[0].departure_time.is_empty() && !pair[1].arrival_time.is_empty() {
                    let from = time_seconds(&pair[0].departure_time)?;
                    let to = time_seconds(&pair[1].arrival_time)?;
                    seconds[i] = to
                        .checked_sub(from)
                        .and_then(|seconds| seconds.try_into().ok())
                        .unwrap_or(0);
                }
            }
            // The feed no longer times intermediate stops — only the
            // origin departure and terminus arrival are published. With
            // every segment zero the intermediate-stop timetable layer
            // goes blind, so distribute the published end-to-end duration
            // across segments in proportion to the distance between
            // consecutive stops. Imperfect (buses do not hold constant
            // speed) but grounded in the real total and the real geometry.
            if seconds.iter().all(|s| *s == 0) && ids.len() > 2 {
                let first = visits.first();
                let last = visits.last();
                if let (Some(first), Some(last)) = (first, last) {
                    if !first.departure_time.is_empty() && !last.arrival_time.is_empty() {
                        let total = time_seconds(&last.arrival_time)?
                            .checked_sub(time_seconds(&first.departure_time)?)
                            .unwrap_or(0);
                        if total > 0 {
                            // Distances must come from the raw GTFS rows —
                            // `ids` are already rewritten onto the catalog
                            // namespace and never resolve in `stops`.
                            let leg_distances: Vec<f64> = visits
                                .windows(2)
                                .map(|pair| {
                                    let a = stops.get(&pair[0].stop_id);
                                    let b = stops.get(&pair[1].stop_id);
                                    match (a, b) {
                                        (Some(a), Some(b)) => {
                                            haversine_metres(a.stop_lat, a.stop_lon, b.stop_lat, b.stop_lon)
                                        }
                                        _ => 0.0,
                                    }
                                })
                                .collect();
                            let distance_sum: f64 = leg_distances.iter().sum();
                            if distance_sum > 0.0 {
                                // Largest-remainder rounding: truncating
                                // every share would pull each intermediate
                                // departure systematically early by the
                                // accumulated fractions.
                                let mut shares: Vec<(usize, u32, f64)> = leg_distances
                                    .iter()
                                    .enumerate()
                                    .map(|(i, distance)| {
                                        let exact = f64::from(total) * distance / distance_sum;
                                        (i, exact.floor() as u32, exact.fract())
                                    })
                                    .collect();
                                let floored: u32 = shares.iter().map(|(_, f, _)| *f).sum();
                                let mut remainder = total.saturating_sub(floored) as usize;
                                shares.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
                                for (_, floor, _) in shares.iter_mut() {
                                    if remainder == 0 {
                                        break;
                                    }
                                    if *floor > 0 {
                                        *floor += 1;
                                        remainder -= 1;
                                    }
                                }
                                for (i, floor, _) in shares {
                                    seconds[i] = floor.min(u32::from(u16::MAX)) as u16;
                                }
                                // Zero-fill guard: a segment rounded down to
                                // zero would read as "no data" downstream.
                                for s in seconds.iter_mut() {
                                    if *s == 0 {
                                        *s = 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            segments.push(seconds);
            pattern_sources.push((
                trip.route_id.clone(),
                direction.clone(),
                visits.iter().map(|row| row.stop_id.clone()).collect(),
            ));
            network.routes.push(RoutePattern {
                operator,
                // Ferries, trams and the Peak Tram publish no short name —
                // the route identity lives in the long name ("CENTRAL -
                // CHEUNG CHAU"). Empty short names rendered as a bare dash
                // in the journey picker.
                route: if route.route_short_name.is_empty() {
                    route.route_long_name.clone()
                } else if operator == Operator::Gmb {
                    // GMB numbers collide across regions — the app keys
                    // them "HKI-1"-style. The feed dropped the region
                    // prefix from short names, so restore it from the
                    // curated route_id mapping.
                    match regions.get(route.route_id.as_str()) {
                        Some(region) => format!("{region}-{}", route.route_short_name),
                        None => route.route_short_name.clone(),
                    }
                } else {
                    route.route_short_name.clone()
                },
                variant: format!("td:{}:{}:{}", trip.route_id, direction, index),
                stop_ids: ids.clone(),
            });
            patterns.insert(key, index);
            for (id, visit) in ids.iter().zip(visits.iter()) {
                if used_stops.insert((operator, id.clone())) {
                    let stop = stops
                        .get(&visit.stop_id)
                        .ok_or_else(|| format!("Missing GTFS stop {}", visit.stop_id))?;
                    network.stops.push(Stop {
                        operator,
                        id: id.clone(),
                        name_en: stop.stop_name.clone(),
                        name_tc: chinese.get(&visit.stop_id).cloned().unwrap_or_default(),
                        coordinates: Coordinates {
                            lat: stop.stop_lat,
                            lon: stop.stop_lon,
                        },
                    });
                }
            }
            index
        };
        trip_patterns.insert(
            trip.trip_id.clone(),
            (pattern, service_indices[&trip.service_id]),
        );
        if !frequency_trips.contains(trip.trip_id.as_str()) {
            let departure = minute(&visits[0].departure_time)?;
            headways.push(Headway {
                pattern,
                service: service_indices[&trip.service_id],
                start_minute: departure,
                end_minute: departure,
                headway_seconds: 0,
            });
        }
    }
    for row in frequencies {
        let (pattern, service) = *trip_patterns
            .get(&row.trip_id)
            .ok_or("Frequency references missing trip")?;
        if row.headway_secs == 0 {
            return Err("Frequency headway must be positive".into());
        }
        headways.push(Headway {
            pattern,
            service,
            start_minute: minute(&row.start_time)?,
            end_minute: minute(&row.end_time)?,
            headway_seconds: row.headway_secs,
        });
    }
    headways.sort_by_key(|row| {
        (
            row.pattern,
            row.service,
            row.start_minute,
            row.end_minute,
            row.headway_seconds,
        )
    });
    headways.dedup();
        println!("Native stop ids: {native_hits} matched, {native_misses} unmatched");
Ok(Built {
        network,
        segments,
        headways,
        calendar,
        pattern_sources,
    })
}

#[derive(Deserialize)]
struct Attribute {
    fare_id: String,
    price: String,
    currency_type: String,
}
#[derive(Deserialize)]
struct GRule {
    fare_id: String,
    route_id: String,
    origin_id: String,
    destination_id: String,
}

type IndexedFares = HashMap<(usize, usize), (String, String, u32)>;

pub fn cents(value: &str) -> Result<u32> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > 2 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid money {value}"));
    }
    let whole = whole.parse::<u32>().map_err(error)?;
    let fraction = format!("{fraction:0<2}").parse::<u32>().map_err(error)?;
    whole
        .checked_mul(100)
        .and_then(|whole| whole.checked_add(fraction))
        .ok_or_else(|| "Money overflow".into())
}
fn adult(cents: u32) -> Fares {
    [(Passenger::Adult, cents)].into()
}

pub fn gtfs_fares(en: impl Read + Seek, built: &Built, start: NaiveDate) -> Result<FareRules> {
    let mut zip = ZipArchive::new(en).map_err(error)?;
    let mut attributes = HashMap::new();
    for row in zip_rows::<Attribute>(&mut zip, "fare_attributes.txt")? {
        if row.currency_type != "HKD" {
            return Err("Non-HKD fare in TD feed".into());
        }
        attributes.insert(row.fare_id, cents(&row.price)?);
    }
    let mut fares: HashMap<(String, String), IndexedFares> = HashMap::new();
    for row in zip_rows::<GRule>(&mut zip, "fare_rules.txt")? {
        let parts: Vec<_> = row.fare_id.split('-').collect();
        if parts.len() != 4 {
            return Err("Unrecognised TD fare ID".into());
        }
        let direction = parts[1].to_owned();
        let on = parts[2]
            .parse::<usize>()
            .map_err(error)?
            .checked_sub(1)
            .ok_or("Zero TD boarding index")?;
        let off = parts[3]
            .parse::<usize>()
            .map_err(error)?
            .checked_sub(1)
            .ok_or("Zero TD alighting index")?;
        let price = *attributes
            .get(&row.fare_id)
            .ok_or("Missing fare attribute")?;
        let entry = (row.origin_id, row.destination_id, price);
        let previous = fares
            .entry((row.route_id, direction))
            .or_default()
            .insert((on, off), entry.clone());
        if previous.is_some_and(|previous| previous != entry) {
            return Err("Conflicting TD indexed fares".into());
        }
    }
    let mut section_fares = Vec::new();
    for (pattern, source) in built.network.routes.iter().zip(&built.pattern_sources) {
        let Some(matrix) = fares.get(&(source.0.clone(), source.1.clone())) else {
            continue;
        };
        // `origin`/`destination` in the fare matrix are raw GTFS ids while
        // pattern stops are rewritten onto the catalog namespace — verify
        // against the original ids captured when the pattern was built.
        let original_ids = &source.2;
        let mut sections = Vec::new();
        let mut overrides = Vec::new();
        for (on, _) in pattern.stop_ids.iter().enumerate() {
            let values: Vec<_> = pattern
                .stop_ids
                .iter()
                .enumerate()
                .skip(on + 1)
                .map(|(off, _)| {
                    (
                        off,
                        matrix
                            .get(&(on, off))
                            .filter(|(origin, destination, _)| {
                                original_ids.get(on) == Some(origin)
                                    && original_ids.get(off) == Some(destination)
                            })
                            .map(|(_, _, price)| *price),
                    )
                })
                .collect();
            // A section fallback is safe only if every downstream O/D is known.
            let mut counts = BTreeMap::<u32, usize>::new();
            for (_, price) in &values {
                if let Some(price) = price {
                    *counts.entry(*price).or_default() += 1;
                }
            }
            let base = if !values.is_empty() && values.iter().all(|(_, price)| price.is_some()) {
                counts
                    .into_iter()
                    .max_by_key(|(price, count)| (*count, std::cmp::Reverse(*price)))
                    .map(|(price, _)| price)
            } else {
                None
            };
            sections.push(base.map(adult).unwrap_or_default());
            for (off, price) in values {
                if let Some(price) = price {
                    if Some(price) != base {
                        overrides.push(SectionOverride {
                            on_index: on,
                            off_index: off,
                            fare: adult(price),
                        });
                    }
                }
            }
        }
        section_fares.push(SectionFare {
            operator: pattern.operator,
            route: pattern.route.clone(),
            variant: pattern.variant.clone(),
            sections,
            overrides,
        });
    }
    Ok(FareRules {
        schema_version: 1,
        version: format!("td-{start}"),
        valid_from: start,
        section_fares,
        flat_fares: Vec::<FlatFare>::new(),
        rail_fares: Vec::new(),
        concession_caps: Vec::new(),
        rail_merge: Vec::new(),
        interchange_rules: Vec::new(),
    })
}

#[derive(Deserialize)]
struct RailRow {
    #[serde(rename = "Line Code")]
    route: String,
    #[serde(rename = "Direction")]
    direction: String,
    #[serde(rename = "Station Code", alias = "Stop Code")]
    code: String,
    #[serde(rename = "Station ID", alias = "Stop ID")]
    id: String,
    #[serde(rename = "Chinese Name")]
    tc: String,
    #[serde(rename = "English Name")]
    en: String,
    #[serde(rename = "Sequence")]
    sequence: Option<f64>,
}
#[derive(Deserialize)]
struct RailCoord {
    code: String,
    lat: f64,
    lon: f64,
}

/// Pure parsing of the bundled rail direction/branch CSVs, without app modules.
pub fn add_rail(
    built: &mut Built,
    data: &Path,
    inputs: &Path,
    fares: &mut FareRules,
) -> Result<()> {
    for (operator, rows_name, coords_name, fares_name) in [
        (
            Operator::Mtr,
            "mtr_lines_and_stations.csv",
            "mtr_station_coords.csv",
            "mtr_fares.csv",
        ),
        (
            Operator::LightRail,
            "light_rail_routes_and_stops.csv",
            "lrt_stop_coords.csv",
            "lr_fares.csv",
        ),
    ] {
        let coordinates: HashMap<_, _> =
            rows::<RailCoord>(std::fs::File::open(data.join(coords_name)).map_err(error)?)?
                .into_iter()
                .map(|row| (row.code.clone(), row))
                .collect();
        let mut patterns = BTreeMap::<(String, String), BTreeMap<u32, String>>::new();
        let mut ids = HashMap::new();
        let mut seen = HashSet::new();
        for row in rows::<RailRow>(std::fs::File::open(data.join(rows_name)).map_err(error)?)? {
            let Some(sequence) = row.sequence else {
                continue;
            };
            let id = if operator == Operator::Mtr {
                row.code.clone()
            } else {
                row.id.clone()
            };
            ids.insert(row.id.clone(), id.clone());
            let coordinates = coordinates
                .get(if operator == Operator::Mtr {
                    &row.code
                } else {
                    &row.id
                })
                .ok_or_else(|| format!("Missing rail coordinates {}", row.id))?;
            if seen.insert(id.clone()) {
                built.network.stops.push(Stop {
                    operator,
                    id: id.clone(),
                    name_tc: row.tc,
                    name_en: row.en,
                    coordinates: Coordinates {
                        lat: coordinates.lat,
                        lon: coordinates.lon,
                    },
                });
            }
            patterns
                .entry((row.route, row.direction))
                .or_default()
                .insert(sequence as u32, id);
        }
        let mut patterns: Vec<_> = patterns
            .into_iter()
            .map(|((route, variant), stops)| RoutePattern {
                operator,
                route,
                variant,
                stop_ids: stops.into_values().collect(),
            })
            .collect();
        if operator == Operator::LightRail {
            for route in ["705", "706"] {
                let parts: Vec<_> = patterns
                    .iter()
                    .filter(|pattern| pattern.route == route)
                    .cloned()
                    .collect();
                if parts.len() == 2 && parts[0].stop_ids.last() == parts[1].stop_ids.first() {
                    let mut joined = parts[0].clone();
                    joined.variant = "circular".into();
                    joined
                        .stop_ids
                        .extend(parts[1].stop_ids.iter().skip(1).cloned());
                    patterns.retain(|pattern| pattern.route != route);
                    patterns.push(joined);
                }
            }
        }
        for pattern in patterns {
            built.segments.push(vec![0; pattern.stop_ids.len()]);
            built.network.routes.push(pattern);
        }
        let mut reader = csv::Reader::from_path(inputs.join(fares_name)).map_err(error)?;
        let headers = reader.headers().map_err(error)?.clone();
        for record in reader.records() {
            let record = record.map_err(error)?;
            let get = |name: &str| -> Result<&str> {
                let index = headers
                    .iter()
                    .position(|header| header == name)
                    .ok_or_else(|| format!("Missing rail fare column {name}"))?;
                record
                    .get(index)
                    .ok_or_else(|| "Missing rail fare field".into())
            };
            let (
                from,
                to,
                adult_col,
                child_col,
                student_col,
                elderly_col,
                cash_adult,
                cash_child,
                cash_elderly,
            ) = if operator == Operator::Mtr {
                (
                    "SRC_STATION_ID",
                    "DEST_STATION_ID",
                    "OCT_ADT_FARE",
                    "OCT_CON_CHILD_FARE",
                    "OCT_STD_FARE",
                    "OCT_JOYYOU_SIXTY_FARE",
                    "SINGLE_ADT_FARE",
                    "SINGLE_CON_CHILD_FARE",
                    "SINGLE_CON_ELDERLY_FARE",
                )
            } else {
                (
                    "from_station_id",
                    "to_station_id",
                    "fare_octo_adult",
                    "fare_octo_child",
                    "fare_octo_student",
                    "fare_octo_joyyou_sixty",
                    "fare_single_adult",
                    "fare_single_child",
                    "fare_single_elderly",
                )
            };
            let (Some(from), Some(to)) = (ids.get(get(from)?), ids.get(get(to)?)) else {
                continue;
            };
            fares.rail_fares.push(RailFare {
                operator,
                from_stop_id: from.clone(),
                to_stop_id: to.clone(),
                fare: [
                    (Passenger::Adult, cents(get(adult_col)?)?),
                    (Passenger::Child, cents(get(child_col)?)?),
                    (Passenger::Student, cents(get(student_col)?)?),
                    (Passenger::Elderly, cents(get(elderly_col)?)?),
                ]
                .into(),
                cash_fare: Some(
                    [
                        (Passenger::Adult, cents(get(cash_adult)?)?),
                        (Passenger::Child, cents(get(cash_child)?)?),
                        (Passenger::Elderly, cents(get(cash_elderly)?)?),
                    ]
                    .into(),
                ),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_duplicate_tram_stops() {
        let bytes = std::fs::read("../data/transit.pack").expect("pack");
        let pack = hk_planner::pack::TransitPack::from_bytes(&bytes).expect("parse");
        let mut seen = std::collections::HashSet::new();
        let mut dups = Vec::new();
        for stop in &pack.network().stops {
            if !seen.insert((stop.operator, stop.id.clone())) {
                dups.push((stop.operator, stop.id.clone()));
            }
        }
        assert!(
            dups.is_empty(),
            "duplicate stops in pack: {:?}",
            dups.iter().take(5).collect::<Vec<_>>()
        );
    }
}
