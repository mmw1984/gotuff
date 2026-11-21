//! Time-independent journey planning over static Hong Kong transit data.
//!
//! Walking uses straight-line distances up to 400 m per edge at 1.25 m/s.
//! Ride estimates use straight-line distance, an operator-specific speed and
//! dwell time, two minutes to board, and three extra minutes per transfer.
//! Walking links represent proximity. The estimates assume all listed
//! services are available and use fixed speeds and boarding times.
//!
//! A spatial grid makes graph construction O(S + V + P) on average, where S
//! is the number of stops, V is the number of route visits, and P is the number
//! of nearby candidate pairs. Dijkstra uses O(N + E) scratch space including
//! the heap, and O((N + E) log N) time per search on the expanded graph.
//! For roughly 15k stops, 70k route visits, and 300k directed walking links,
//! budget around 10–20 MB for the cached graph and a few more MB during search.
//! Expect sub-second to a few seconds for construction and tens to hundreds
//! of milliseconds per warm query on a midrange phone. These are size-based
//! estimates. A cold load can take minutes because Citybus and GMB require
//! per-route requests and Citybus also requires a request per unique stop.
//! The GMB fallback temporarily holds the ~20 MB government GeoJSON snapshot.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use futures::lock::Mutex;
use futures::stream::{self, StreamExt, TryStreamExt};
use serde::Deserialize;

use super::{ctb, get_json, get_response, gmb, lrt, mtr, DataResponse};

const WALK_RADIUS_METRES: f64 = 400.0;
const EARTH_RADIUS_METRES: f64 = 6_371_000.0;
const BOARDING_SECONDS: u32 = 120;
const TRANSFER_SECONDS: u32 = 180;
const MAX_ITINERARIES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coordinates {
    pub lat: f64,
    pub lon: f64,
}

impl Coordinates {
    fn is_valid(self) -> bool {
        (-90.0..=90.0).contains(&self.lat) && (-180.0..=180.0).contains(&self.lon)
    }

    fn point(self) -> Point {
        let (sin_lat, cos_lat) = self.lat.to_radians().sin_cos();
        let (sin_lon, cos_lon) = self.lon.to_radians().sin_cos();
        Point([
            EARTH_RADIUS_METRES * cos_lat * cos_lon,
            EARTH_RADIUS_METRES * cos_lat * sin_lon,
            EARTH_RADIUS_METRES * sin_lat,
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operator {
    Kmb,
    Citybus,
    Gmb,
    Mtr,
    LightRail,
}

impl Operator {
    fn ride_seconds(self, metres: f64) -> u32 {
        let (kilometres_per_hour, dwell_seconds) = match self {
            Self::Kmb | Self::Citybus => (24.0, 25.0),
            Self::Gmb => (28.0, 15.0),
            Self::Mtr => (52.0, 30.0),
            Self::LightRail => (30.0, 20.0),
        };
        (metres / (kilometres_per_hour / 3.6) + dwell_seconds).ceil() as u32
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    /// Stop IDs are scoped to their operator.
    pub id: String,
    pub operator: Operator,
    pub name_tc: String,
    pub name_en: String,
    pub coordinates: Coordinates,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePattern {
    pub operator: Operator,
    pub route: String,
    /// Direction and variant identifier, unique within this operator and route.
    pub variant: String,
    /// Ordered visits in one direction. Repeated stops are allowed.
    pub stop_ids: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Network {
    pub stops: Vec<Stop>,
    pub routes: Vec<RoutePattern>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Leg {
    Walk {
        from: Coordinates,
        to: Coordinates,
        estimated_minutes: f32,
    },
    Ride {
        operator: Operator,
        route: String,
        variant: String,
        boarding_stop: Arc<Stop>,
        alighting_stop: Arc<Stop>,
        /// Number of stop-to-stop segments travelled.
        stops: usize,
        /// Includes the boarding estimate and any transfer penalty.
        estimated_minutes: f32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Itinerary {
    pub legs: Vec<Leg>,
    pub estimated_minutes: f32,
}

pub trait JourneyDataSource {
    fn load(&self) -> impl Future<Output = Result<Network, String>> + Send;
}

/// Process-local cache. Concurrent requests share one build, and a failed or
/// cancelled load may be retried. Use a separate cache for each data source.
#[derive(Default)]
pub struct GraphCache {
    graph: Mutex<Option<Arc<JourneyGraph>>>,
}

impl GraphCache {
    pub async fn get_or_load(
        &self,
        source: &impl JourneyDataSource,
    ) -> Result<Arc<JourneyGraph>, String> {
        let mut graph = self.graph.lock().await;
        if let Some(cached) = &*graph {
            return Ok(Arc::clone(cached));
        }
        let built = Arc::new(JourneyGraph::build(source.load().await?)?);
        *graph = Some(Arc::clone(&built));
        Ok(built)
    }
}

/// Load the official Hong Kong network once per app process.
pub async fn cached_graph() -> Result<Arc<JourneyGraph>, String> {
    static CACHE: std::sync::LazyLock<GraphCache> = std::sync::LazyLock::new(GraphCache::default);
    CACHE.get_or_load(&OfficialData).await
}

#[derive(Clone, Copy)]
struct Point([f64; 3]);

type Cell = (i32, i32, i32);

impl Point {
    fn cell(self) -> Cell {
        let [x, y, z] = self
            .0
            .map(|value| (value / WALK_RADIUS_METRES).floor() as i32);
        (x, y, z)
    }

    fn chord_squared(self, other: Self) -> f64 {
        let [x, y, z] = self.0;
        let [a, b, c] = other.0;
        (x - a).powi(2) + (y - b).powi(2) + (z - c).powi(2)
    }

    fn distance(self, other: Self) -> f64 {
        let half_chord = self.chord_squared(other).sqrt() / (2.0 * EARTH_RADIUS_METRES);
        2.0 * EARTH_RADIUS_METRES * half_chord.min(1.0).asin()
    }

    fn walking_seconds(self, other: Self) -> Option<u32> {
        if self.chord_squared(other) > WALK_RADIUS_METRES.powi(2) {
            return None;
        }
        let distance = self.distance(other);
        (distance <= WALK_RADIUS_METRES).then(|| (distance / 1.25).ceil() as u32)
    }
}

#[derive(Clone, Copy)]
struct Edge {
    to: usize,
    seconds: u32,
}

struct Visit {
    stop: usize,
    pattern: usize,
    next: Option<Edge>,
}

struct Pattern {
    service: usize,
    variant: String,
}

struct Service {
    operator: Operator,
    route: String,
}

/// Immutable graph. Each route occurrence preserves the vehicle's next stop,
/// including direction, branch and repeated-stop order.
pub struct JourneyGraph {
    stops: Vec<Arc<Stop>>,
    points: Vec<Point>,
    grid: HashMap<Cell, Vec<usize>>,
    walks: Vec<Vec<Edge>>,
    boarding: Vec<Vec<Edge>>,
    visits: Vec<Visit>,
    patterns: Vec<Pattern>,
    services: Vec<Service>,
}

impl JourneyGraph {
    /// Build without I/O. Duplicate stops, invalid coordinates and unknown
    /// stop references are rejected rather than creating incomplete rides.
    pub fn build(network: Network) -> Result<Self, String> {
        let mut grid = HashMap::<Cell, Vec<usize>>::new();
        let mut stop_index = HashMap::new();
        let mut points = Vec::with_capacity(network.stops.len());
        for (index, stop) in network.stops.iter().enumerate() {
            if !stop.coordinates.is_valid() {
                return Err(format!(
                    "Invalid coordinates for {:?} stop {}",
                    stop.operator, stop.id
                ));
            }
            if stop_index
                .insert((stop.operator, stop.id.as_str()), index)
                .is_some()
            {
                return Err(format!("Duplicate {:?} stop {}", stop.operator, stop.id));
            }
            let point = stop.coordinates.point();
            points.push(point);
            grid.entry(point.cell()).or_default().push(index);
        }

        let walks = points
            .iter()
            .enumerate()
            .map(|(stop, &point)| {
                nearby(&grid, &points, point)
                    .filter(|edge| edge.to != stop)
                    .collect()
            })
            .collect();
        let stop_count = network.stops.len();
        let mut boarding = vec![Vec::new(); stop_count];
        let mut services = Vec::new();
        let mut service_index = HashMap::new();
        let mut patterns = Vec::new();
        let mut visits = Vec::new();
        for route in &network.routes {
            let service = *service_index
                .entry((route.operator, route.route.as_str()))
                .or_insert_with(|| {
                    services.push(Service {
                        operator: route.operator,
                        route: route.route.clone(),
                    });
                    services.len() - 1
                });
            let stops = route
                .stop_ids
                .iter()
                .map(|id| {
                    stop_index
                        .get(&(route.operator, id.as_str()))
                        .copied()
                        .ok_or_else(|| {
                            format!(
                                "Unknown {:?} stop {id} on route {}",
                                route.operator, route.route
                            )
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let pattern = patterns.len();
            patterns.push(Pattern {
                service,
                variant: route.variant.clone(),
            });
            for (index, &stop) in stops.iter().enumerate() {
                let next = stops.get(index + 1).map(|&next| Edge {
                    to: 2 * stop_count + visits.len() + 1,
                    seconds: route
                        .operator
                        .ride_seconds(points[stop].distance(points[next])),
                });
                boarding[stop].extend(next);
                visits.push(Visit {
                    stop,
                    pattern,
                    next,
                });
            }
        }
        Ok(Self {
            stops: network.stops.into_iter().map(Arc::new).collect(),
            points,
            grid,
            walks,
            boarding,
            visits,
            patterns,
            services,
        })
    }

    /// Return up to three itineraries in increasing estimated time. The first
    /// is the shortest path. Alternatives use Dijkstra with individual
    /// services excluded to find different ride choices, so walking to a
    /// different stop for the same set of rides does not count as an option.
    /// Invalid coordinates or unreachable destinations return an empty list.
    pub fn plan(&self, origin: Coordinates, destination: Coordinates) -> Vec<Itinerary> {
        if !origin.is_valid() || !destination.is_valid() {
            return Vec::new();
        }
        let start = origin.point();
        let end = destination.point();
        let query = Query {
            origin,
            destination,
            access: nearby(&self.grid, &self.points, start).collect(),
            egress: nearby(&self.grid, &self.points, end)
                .map(|edge| (edge.to, edge.seconds))
                .collect(),
            direct: start.walking_seconds(end),
        };
        let Some(first) = self.shortest(&query, &[]) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut candidates = vec![(Vec::new(), first)];
        let mut returned_services = HashSet::new();
        let mut itineraries = Vec::new();
        while !candidates.is_empty() {
            let best = candidates
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, path))| path.seconds)
                .map(|(index, _)| index)
                .expect("nonempty candidates");
            let (excluded, path) = candidates.swap_remove(best);
            if !returned_services.insert(path.services.clone()) {
                continue;
            }
            itineraries.push(self.itinerary(&query, &path));
            if itineraries.len() == MAX_ITINERARIES {
                break;
            }
            for service in path.services {
                let mut blocked = excluded.clone();
                blocked.push(service);
                blocked.sort_unstable();
                if seen.insert(blocked.clone()) {
                    if let Some(next) = self.shortest(&query, &blocked) {
                        candidates.push((blocked, next));
                    }
                }
            }
        }
        itineraries
    }

    fn shortest(&self, query: &Query, excluded: &[usize]) -> Option<Path> {
        let stop_count = self.stops.len();
        let start = 2 * stop_count + self.visits.len();
        let end = start + 1;
        let mut search = Search::new(end + 1);
        search.distance[start] = 0;
        for &edge in &query.access {
            search.relax(start, edge, Step::Walk);
        }
        if let Some(seconds) = query.direct {
            search.relax(start, Edge { to: end, seconds }, Step::Walk);
        }
        while let Some(Reverse((seconds, node))) = search.queue.pop() {
            if seconds != search.distance[node] {
                continue;
            }
            if node == end {
                return Some(search.path(start, end, self));
            }
            if node >= 2 * stop_count {
                let visit = self.visit(node);
                if let Some(edge) = visit.next {
                    search.relax(node, edge, Step::ContinueRide);
                }
                search.relax(
                    node,
                    Edge {
                        to: stop_count + visit.stop,
                        seconds: 0,
                    },
                    Step::Alight,
                );
                continue;
            }
            let stop = node % stop_count;
            let ridden = node >= stop_count;
            // Origin access already includes all stops within walking range.
            if ridden {
                for &edge in &self.walks[stop] {
                    search.relax(
                        node,
                        Edge {
                            to: stop_count + edge.to,
                            ..edge
                        },
                        Step::Walk,
                    );
                }
            }
            if let Some(&seconds) = query.egress.get(&stop) {
                search.relax(node, Edge { to: end, seconds }, Step::Walk);
            }
            for &edge in &self.boarding[stop] {
                let service = self.patterns[self.visit(edge.to).pattern].service;
                if !excluded.contains(&service) {
                    let penalty = BOARDING_SECONDS + if ridden { TRANSFER_SECONDS } else { 0 };
                    search.relax(
                        node,
                        Edge {
                            seconds: edge.seconds + penalty,
                            ..edge
                        },
                        Step::Board,
                    );
                }
            }
        }
        None
    }

    fn visit(&self, node: usize) -> &Visit {
        &self.visits[node - 2 * self.stops.len()]
    }

    fn itinerary(&self, query: &Query, path: &Path) -> Itinerary {
        let stop_count = self.stops.len();
        let start = 2 * stop_count + self.visits.len();
        let coordinate = |node: usize| {
            if node == start {
                query.origin
            } else if node == start + 1 {
                query.destination
            } else {
                self.stops[node % stop_count].coordinates
            }
        };
        let mut legs = Vec::new();
        for &(link, to) in &path.links {
            let minutes = link.seconds as f32 / 60.0;
            match link.step {
                Step::Walk if link.seconds > 0 => {
                    if let Some(Leg::Walk {
                        to: end,
                        estimated_minutes,
                        ..
                    }) = legs.last_mut()
                    {
                        *end = coordinate(to);
                        *estimated_minutes += minutes;
                    } else {
                        legs.push(Leg::Walk {
                            from: coordinate(link.from),
                            to: coordinate(to),
                            estimated_minutes: minutes,
                        });
                    }
                }
                Step::Board => {
                    let visit = self.visit(to);
                    let pattern = &self.patterns[visit.pattern];
                    let service = &self.services[pattern.service];
                    legs.push(Leg::Ride {
                        operator: service.operator,
                        route: service.route.clone(),
                        variant: pattern.variant.clone(),
                        boarding_stop: Arc::clone(&self.stops[link.from % stop_count]),
                        alighting_stop: Arc::clone(&self.stops[visit.stop]),
                        stops: 1,
                        estimated_minutes: minutes,
                    });
                }
                Step::ContinueRide => {
                    let Some(Leg::Ride {
                        alighting_stop,
                        stops,
                        estimated_minutes,
                        ..
                    }) = legs.last_mut()
                    else {
                        unreachable!("continuing a visit requires an active ride");
                    };
                    *alighting_stop = Arc::clone(&self.stops[self.visit(to).stop]);
                    *stops += 1;
                    *estimated_minutes += minutes;
                }
                Step::Walk | Step::Alight => {}
            }
        }
        Itinerary {
            legs,
            estimated_minutes: path.seconds as f32 / 60.0,
        }
    }
}

fn nearby<'a>(
    grid: &'a HashMap<Cell, Vec<usize>>,
    points: &'a [Point],
    point: Point,
) -> impl Iterator<Item = Edge> + 'a {
    let (x, y, z) = point.cell();
    (-1..=1)
        .flat_map(move |dx| {
            (-1..=1).flat_map(move |dy| (-1..=1).map(move |dz| (x + dx, y + dy, z + dz)))
        })
        .filter_map(|cell| grid.get(&cell))
        .flatten()
        .filter_map(move |&to| {
            Some(Edge {
                to,
                seconds: point.walking_seconds(points[to])?,
            })
        })
}

struct Query {
    origin: Coordinates,
    destination: Coordinates,
    access: Vec<Edge>,
    egress: HashMap<usize, u32>,
    direct: Option<u32>,
}

#[derive(Clone, Copy)]
enum Step {
    Walk,
    Board,
    ContinueRide,
    Alight,
}

#[derive(Clone, Copy)]
struct Link {
    from: usize,
    seconds: u32,
    step: Step,
}

struct Path {
    seconds: u32,
    links: Vec<(Link, usize)>,
    services: Vec<usize>,
}

struct Search {
    distance: Vec<u32>,
    parent: Vec<Option<Link>>,
    queue: BinaryHeap<Reverse<(u32, usize)>>,
}

impl Search {
    fn new(nodes: usize) -> Self {
        Self {
            distance: vec![u32::MAX; nodes],
            parent: vec![None; nodes],
            queue: BinaryHeap::new(),
        }
    }

    fn relax(&mut self, from: usize, edge: Edge, step: Step) {
        let seconds = self.distance[from].saturating_add(edge.seconds);
        if seconds < self.distance[edge.to] {
            self.distance[edge.to] = seconds;
            self.parent[edge.to] = Some(Link {
                from,
                seconds: edge.seconds,
                step,
            });
            self.queue.push(Reverse((seconds, edge.to)));
        }
    }

    fn path(&self, start: usize, end: usize, graph: &JourneyGraph) -> Path {
        let mut links = Vec::new();
        let mut services = Vec::new();
        let mut node = end;
        while node != start {
            let link = self.parent[node].expect("a reached node has a predecessor");
            if matches!(link.step, Step::Board) {
                services.push(graph.patterns[graph.visit(node).pattern].service);
            }
            links.push((link, node));
            node = link.from;
        }
        links.reverse();
        services.reverse();
        Path {
            seconds: self.distance[end],
            links,
            services,
        }
    }
}

struct OfficialData;

impl JourneyDataSource for OfficialData {
    async fn load(&self) -> Result<Network, String> {
        let mut network = load_rail()?;
        let (kmb, citybus, gmb) = futures::try_join!(load_kmb(), load_citybus(), load_gmb())?;
        for other in [kmb, citybus, gmb] {
            network.stops.extend(other.stops);
            network.routes.extend(other.routes);
        }
        Ok(network)
    }
}

const KMB_STOPS: &str = "https://data.etabus.gov.hk/v1/transport/kmb/stop";
const KMB_ROUTE_STOPS: &str = "https://data.etabus.gov.hk/v1/transport/kmb/route-stop";
const CTB_BASE: &str = "https://rt.data.gov.hk/v2/transport/citybus";
const GMB_BASE: &str = "https://data.etagmb.gov.hk";
// Keep each operator's point lookups and per-route requests bounded.
const PARALLEL_REQUESTS: usize = 12;

#[derive(Deserialize)]
struct BusStop {
    stop: String,
    name_tc: String,
    name_en: String,
    #[serde(deserialize_with = "super::deserialize_string")]
    lat: String,
    #[serde(deserialize_with = "super::deserialize_string")]
    long: String,
}

impl BusStop {
    fn into_stop(self, operator: Operator) -> Result<Stop, String> {
        let coordinates = self
            .lat
            .parse()
            .and_then(|lat| self.long.parse().map(|lon| Coordinates { lat, lon }))
            .map_err(|_| format!("Invalid {operator:?} coordinates for stop {}", self.stop))?;
        Ok(Stop {
            operator,
            id: self.stop,
            name_tc: self.name_tc,
            name_en: self.name_en,
            coordinates,
        })
    }
}

#[derive(Deserialize)]
struct KmbRouteStop {
    route: String,
    bound: String,
    service_type: String,
    stop: String,
    #[serde(deserialize_with = "super::deserialize_u32")]
    seq: u32,
}

async fn load_kmb() -> Result<Network, String> {
    // KMB exposes both endpoints in bulk, including all service types and bounds.
    let (stops, rows) = futures::try_join!(
        get_json::<DataResponse<Vec<BusStop>>>(KMB_STOPS),
        get_json::<DataResponse<Vec<KmbRouteStop>>>(KMB_ROUTE_STOPS),
    )
    .map_err(|error| format!("KMB: {error}"))?;
    Ok(Network {
        stops: stops
            .data
            .into_iter()
            .map(|stop| stop.into_stop(Operator::Kmb))
            .collect::<Result<_, _>>()?,
        routes: group_rows(
            Operator::Kmb,
            rows.data.into_iter().map(|row| {
                (
                    row.route,
                    format!("{}/{}", row.bound, row.service_type),
                    row.seq,
                    row.stop,
                )
            }),
        ),
    })
}

async fn load_citybus() -> Result<Network, String> {
    let load = async {
        let routes = ctb::routes().await?;
        let directions = routes
            .into_iter()
            .flat_map(|route| [(route.route.clone(), false), (route.route, true)])
            .collect::<BTreeSet<_>>();
        let routes: Vec<_> = stream::iter(directions)
            .map(|(route, inbound)| async move {
                let variant = if inbound { "inbound" } else { "outbound" };
                let stops = ctb::route_stops(&route, variant)
                    .await
                    .map_err(|error| format!("route {route} {variant}: {error}"))?;
                Ok::<_, String>(RoutePattern {
                    operator: Operator::Citybus,
                    route,
                    variant: variant.to_owned(),
                    stop_ids: stops.into_iter().map(|stop| stop.stop).collect(),
                })
            })
            .buffered(PARALLEL_REQUESTS)
            .try_filter(|route| std::future::ready(route.stop_ids.len() >= 2))
            .try_collect()
            .await?;
        let ids: BTreeSet<_> = routes
            .iter()
            .flat_map(|route| route.stop_ids.iter().cloned())
            .collect();
        let stops = stream::iter(ids)
            .map(|id| async move {
                // The ETA view uses the same endpoint but discards latitude and longitude.
                let response: DataResponse<BusStop> =
                    get_json(&format!("{CTB_BASE}/stop/{}", urlencoding::encode(&id)))
                        .await
                        .map_err(|error| format!("stop {id}: {error}"))?;
                response.data.into_stop(Operator::Citybus)
            })
            .buffered(PARALLEL_REQUESTS)
            .try_collect()
            .await?;
        Ok::<_, String>(Network { stops, routes })
    };
    load.await.map_err(|error| format!("Citybus: {error}"))
}

#[derive(Deserialize)]
struct HeadwayStop {
    stop_id: String,
    stop_lat: f64,
    stop_lon: f64,
}

async fn gmb_coordinates() -> Result<HashMap<String, Coordinates>, String> {
    // The Transport Department's public transport headway feed (DATA.GOV.HK)
    // uses the same stop IDs as the GMB ETA API. Use its bulk coordinates
    // first, then look up any new stops that have yet to reach the snapshot.
    let response = get_response("https://static.data.gov.hk/td/pt-headway-en/stops.txt").await?;
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    csv::Reader::from_reader(bytes.as_ref())
        .deserialize::<HeadwayStop>()
        .map(|row| {
            row.map(|row| {
                (
                    row.stop_id,
                    Coordinates {
                        lat: row.stop_lat,
                        lon: row.stop_lon,
                    },
                )
            })
        })
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())
}

#[derive(Deserialize)]
struct GmbLocation {
    coordinates: GmbSystems,
}

#[derive(Deserialize)]
struct GmbSystems {
    wgs84: GmbWgs84,
}

#[derive(Deserialize)]
struct GmbWgs84 {
    latitude: f64,
    longitude: f64,
}

async fn gmb_stop_coordinates(id: &str) -> Result<Coordinates, String> {
    let response: DataResponse<GmbLocation> =
        get_json(&format!("{GMB_BASE}/stop/{}", urlencoding::encode(id))).await?;
    let point = response.data.coordinates.wgs84;
    Ok(Coordinates {
        lat: point.latitude,
        lon: point.longitude,
    })
}

async fn load_gmb() -> Result<Network, String> {
    match load_gmb_live().await {
        Ok(network) => Ok(network),
        Err(live_error) => async {
            let response =
                get_response("https://static.data.gov.hk/td/routes-fares-geojson/JSON_GMB.json")
                    .await?;
            let bytes = response.bytes().await.map_err(|error| error.to_string())?;
            gmb_snapshot(&bytes)
        }
        .await
        .map_err(|error| format!("GMB live: {live_error}. GMB snapshot: {error}")),
    }
}

#[derive(Deserialize)]
struct GmbSnapshot {
    features: Vec<GmbFeature>,
}

#[derive(Deserialize)]
struct GmbFeature {
    geometry: GmbPoint,
    properties: GmbProperties,
}

#[derive(Deserialize)]
struct GmbPoint {
    coordinates: [f64; 2],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmbProperties {
    district: String,
    route_id: u32,
    route_seq: u32,
    route_name_e: String,
    stop_id: u32,
    stop_seq: u32,
    stop_name_c: String,
    stop_name_e: String,
}

fn gmb_snapshot(bytes: &[u8]) -> Result<Network, String> {
    // Transport Department's Routes and fares of public transport (GeoJSON), DATA.GOV.HK.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let snapshot: GmbSnapshot = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let mut unique = BTreeMap::new();
    let routes = group_rows(
        Operator::Gmb,
        snapshot.features.into_iter().map(|feature| {
            let props = feature.properties;
            let id = props.stop_id.to_string();
            let [lon, lat] = feature.geometry.coordinates;
            unique.entry(props.stop_id).or_insert_with(|| Stop {
                id: id.clone(),
                operator: Operator::Gmb,
                name_tc: props.stop_name_c,
                name_en: props.stop_name_e,
                coordinates: Coordinates { lat, lon },
            });
            (
                props.route_name_e,
                format!("{}/{}/{}", props.district, props.route_id, props.route_seq),
                props.stop_seq,
                id,
            )
        }),
    );
    if routes.is_empty() {
        return Err("GMB snapshot contains no route sequences".to_owned());
    }
    Ok(Network {
        stops: unique.into_values().collect(),
        routes,
    })
}

async fn load_gmb_live() -> Result<Network, String> {
    let load = async {
        let (coordinates, hki, kln, nt) = futures::try_join!(
            gmb_coordinates(),
            gmb::routes("HKI"),
            gmb::routes("KLN"),
            gmb::routes("NT"),
        )?;
        let details: Vec<_> = stream::iter(hki.into_iter().chain(kln).chain(nt))
            .map(|summary| async move {
                let variants = gmb::route(&summary.region, &summary.route_code)
                    .await
                    .map_err(|error| {
                        format!("route {}/{}: {error}", summary.region, summary.route_code)
                    })?;
                Ok::<_, String>((summary.region, variants))
            })
            .buffered(PARALLEL_REQUESTS)
            .try_collect()
            .await?;
        let directions = details.into_iter().flat_map(|(region, variants)| {
            variants.into_iter().flat_map(move |variant| {
                let region = region.clone();
                variant.directions.into_iter().map(move |direction| {
                    (
                        region.clone(),
                        variant.route_code.clone(),
                        variant.route_id.clone(),
                        direction.route_seq,
                    )
                })
            })
        });
        let route_stops: Vec<_> = stream::iter(directions)
            .map(|(region, route, id, direction)| async move {
                let mut stops = gmb::route_stops(&id, &direction)
                    .await
                    .map_err(|error| format!("route {id}/{direction}: {error}"))?;
                stops.sort_by_key(|stop| stop.stop_seq.parse::<u32>().unwrap_or(u32::MAX));
                Ok::<_, String>((route, format!("{region}/{id}/{direction}"), stops))
            })
            .buffered(PARALLEL_REQUESTS)
            .try_collect()
            .await?;
        let mut unique = BTreeMap::new();
        let routes = route_stops
            .into_iter()
            .filter(|(_, _, stops)| stops.len() >= 2)
            .map(|(route, variant, stops)| RoutePattern {
                operator: Operator::Gmb,
                route,
                variant,
                stop_ids: stops
                    .into_iter()
                    .map(|stop| {
                        let id = stop.stop_id.clone();
                        unique.entry(id.clone()).or_insert(stop);
                        id
                    })
                    .collect(),
            })
            .collect();
        let stops = stream::iter(unique.into_values())
            .map(|stop| {
                let coord = coordinates.get(&stop.stop_id).copied();
                async move {
                    Ok::<_, String>(Stop {
                        operator: Operator::Gmb,
                        coordinates: match coord {
                            Some(coord) => coord,
                            None => gmb_stop_coordinates(&stop.stop_id).await?,
                        },
                        id: stop.stop_id,
                        name_tc: stop.name_tc,
                        name_en: stop.name_en,
                    })
                }
            })
            .buffered(PARALLEL_REQUESTS)
            .try_collect()
            .await?;
        Ok::<_, String>(Network { stops, routes })
    };
    load.await.map_err(|error| format!("GMB: {error}"))
}

fn group_rows(
    operator: Operator,
    rows: impl IntoIterator<Item = (String, String, u32, String)>,
) -> Vec<RoutePattern> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (route, variant, seq, id) in rows {
        groups.entry((route, variant)).or_default().push((seq, id));
    }
    groups
        .into_iter()
        .filter_map(|((route, variant), mut stops)| {
            stops.sort_by_key(|(seq, _)| *seq);
            stops.dedup_by(|(_, a), (_, b)| a == b);
            (stops.len() >= 2).then(|| RoutePattern {
                operator,
                route,
                variant,
                stop_ids: stops.into_iter().map(|(_, id)| id).collect(),
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct RailVisit {
    #[serde(rename = "Line Code")]
    route: String,
    #[serde(rename = "Direction")]
    direction: String,
    #[serde(rename = "Station Code", alias = "Stop ID")]
    id: String,
    #[serde(rename = "Sequence")]
    sequence: Option<f64>,
}

fn rail_patterns(operator: Operator, csv: &str) -> Result<Vec<RoutePattern>, String> {
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let rows = reader
        .deserialize::<RailVisit>()
        .map(|row| {
            row.map(|row| {
                row.sequence
                    .map(|seq| (row.route, row.direction, seq as u32, row.id))
            })
            .map_err(|error| error.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut patterns = group_rows(operator, rows.into_iter().flatten());
    if operator == Operator::LightRail {
        // Circular services have two sequence runs with a shared midpoint.
        for route in ["705", "706"] {
            let mut parts = patterns.iter().filter(|pattern| pattern.route == route);
            if let (Some(first), Some(second)) = (parts.next(), parts.next()) {
                if first.stop_ids.last() == second.stop_ids.first() {
                    let mut joined = first.clone();
                    joined.variant = "circular".to_owned();
                    joined
                        .stop_ids
                        .extend(second.stop_ids.iter().skip(1).cloned());
                    patterns.retain(|pattern| pattern.route != route);
                    patterns.push(joined);
                }
            }
        }
    }
    Ok(patterns)
}

#[derive(Deserialize)]
struct RailLocation {
    operator: String,
    id: String,
    lat: f64,
    lon: f64,
}

fn load_rail() -> Result<Network, String> {
    // The MTR Corporation's bundled CSVs publish route order and names.
    // Use their raw direction rows because the ETA screens flatten branches.
    let mut routes = rail_patterns(
        Operator::Mtr,
        include_str!("../../data/mtr_lines_and_stations.csv"),
    )?;
    routes.extend(rail_patterns(
        Operator::LightRail,
        include_str!("../../data/light_rail_routes_and_stops.csv"),
    )?);
    let mut coordinates = HashMap::new();
    for row in csv::ReaderBuilder::new()
        .comment(Some(b'#'))
        .from_reader(include_bytes!("fixtures/journey_rail_coordinates.csv").as_slice())
        .deserialize::<RailLocation>()
    {
        let row = row.map_err(|error| error.to_string())?;
        let operator = if row.operator == "MTR" {
            Operator::Mtr
        } else {
            Operator::LightRail
        };
        coordinates.insert(
            (operator, row.id),
            Coordinates {
                lat: row.lat,
                lon: row.lon,
            },
        );
    }
    let records = mtr::lines()?
        .into_iter()
        .flat_map(|line| {
            line.stations.into_iter().map(|station| {
                (
                    Operator::Mtr,
                    station.code,
                    station.chinese,
                    station.english,
                )
            })
        })
        .chain(lrt::stations()?.into_iter().map(|station| {
            (
                Operator::LightRail,
                station.id,
                station.chinese,
                station.english,
            )
        }));
    let mut stops = Vec::new();
    let mut seen = HashSet::new();
    for (operator, id, name_tc, name_en) in records {
        if seen.insert((operator, id.clone())) {
            let coordinates = coordinates
                .remove(&(operator, id.clone()))
                .ok_or_else(|| format!("Missing coordinates for {operator:?} station {id}"))?;
            stops.push(Stop {
                operator,
                id,
                name_tc,
                name_en,
                coordinates,
            });
        }
    }
    Ok(Network { stops, routes })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn point(lat: f64) -> Coordinates {
        Coordinates { lat, lon: 114.17 }
    }

    fn stop(operator: Operator, id: &str, lat: f64) -> Stop {
        Stop {
            id: id.to_owned(),
            operator,
            name_tc: id.to_owned(),
            name_en: id.to_owned(),
            coordinates: point(lat),
        }
    }

    fn pattern(operator: Operator, route: &str, variant: &str, ids: &[&str]) -> RoutePattern {
        RoutePattern {
            operator,
            route: route.to_owned(),
            variant: variant.to_owned(),
            stop_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    #[test]
    fn groups_a_directed_ride_and_keeps_access_and_egress_walks() {
        let graph = JourneyGraph::build(Network {
            stops: vec![
                stop(Operator::Kmb, "A", 22.30),
                stop(Operator::Kmb, "B", 22.31),
                stop(Operator::Kmb, "C", 22.32),
            ],
            routes: vec![pattern(Operator::Kmb, "1", "O/1", &["A", "B", "C"])],
        })
        .unwrap();
        let origin = point(22.2995);
        let destination = point(22.3205);
        let paths = graph.plan(origin, destination);
        assert_eq!(paths.len(), 1);
        let [Leg::Walk { from, .. }, Leg::Ride {
            operator,
            route,
            variant,
            boarding_stop,
            alighting_stop,
            stops,
            ..
        }, Leg::Walk { to, .. }] = paths[0].legs.as_slice()
        else {
            panic!("expected walk, ride, walk");
        };
        assert_eq!((*from, *to), (origin, destination));
        assert_eq!(
            (*operator, route.as_str(), variant.as_str()),
            (Operator::Kmb, "1", "O/1")
        );
        assert_eq!(
            (
                boarding_stop.id.as_str(),
                alighting_stop.id.as_str(),
                *stops
            ),
            ("A", "C", 2)
        );
        assert!(graph.plan(destination, origin).is_empty());
    }

    #[test]
    fn transfers_between_operators_by_walking_and_adds_the_penalty() {
        let graph = JourneyGraph::build(Network {
            stops: vec![
                stop(Operator::Kmb, "A", 22.30),
                stop(Operator::Kmb, "B", 22.31),
                stop(Operator::Mtr, "B", 22.311),
                stop(Operator::Mtr, "C", 22.32),
            ],
            routes: vec![
                pattern(Operator::Kmb, "1", "O/1", &["A", "B"]),
                pattern(Operator::Mtr, "TWL", "DT", &["B", "C"]),
            ],
        })
        .unwrap();
        let itinerary = &graph.plan(point(22.30), point(22.32))[0];
        let [Leg::Ride {
            operator: Operator::Kmb,
            ..
        }, Leg::Walk {
            from,
            to,
            estimated_minutes: walk_minutes,
        }, Leg::Ride {
            operator: Operator::Mtr,
            estimated_minutes: mtr_minutes,
            ..
        }] = itinerary.legs.as_slice()
        else {
            panic!("expected KMB, a transfer walk, and MTR");
        };
        assert_eq!((*from, *to), (point(22.31), point(22.311)));
        assert!(*walk_minutes > 0.0);
        let independent_ride = &graph.plan(point(22.311), point(22.32))[0];
        assert!((mtr_minutes - independent_ride.estimated_minutes - 3.0).abs() < 0.001);
    }

    #[test]
    fn changing_branches_of_the_same_line_requires_reboarding() {
        let graph = JourneyGraph::build(Network {
            stops: vec![
                stop(Operator::Mtr, "A", 22.30),
                stop(Operator::Mtr, "X", 22.31),
                stop(Operator::Mtr, "B", 22.32),
                stop(Operator::Mtr, "C", 22.33),
            ],
            routes: vec![
                pattern(Operator::Mtr, "TWL", "DT", &["A", "X", "B"]),
                pattern(Operator::Mtr, "TWL", "branch", &["X", "C"]),
            ],
        })
        .unwrap();
        let paths = graph.plan(point(22.30), point(22.33));
        assert!(matches!(paths[0].legs.as_slice(), [
            Leg::Ride { variant: first, stops: 1, .. },
            Leg::Ride { variant: second, stops: 1, .. },
        ] if first == "DT" && second == "branch"));
    }

    #[test]
    fn returns_three_distinct_services_in_estimated_time_order() {
        let operators = [
            Operator::Kmb,
            Operator::Citybus,
            Operator::Gmb,
            Operator::Mtr,
        ];
        let graph = JourneyGraph::build(Network {
            stops: operators
                .into_iter()
                .flat_map(|op| [stop(op, "A", 22.30), stop(op, "B", 22.32)])
                .collect(),
            routes: operators
                .into_iter()
                .flat_map(|op| {
                    [
                        pattern(op, "1", "outbound", &["A", "B"]),
                        pattern(op, "1", "duplicate", &["A", "B"]),
                    ]
                })
                .collect(),
        })
        .unwrap();
        let paths = graph.plan(point(22.30), point(22.32));
        assert_eq!(paths.len(), 3);
        assert!(paths
            .windows(2)
            .all(|pair| pair[0].estimated_minutes <= pair[1].estimated_minutes));
        let choices: HashSet<_> = paths
            .iter()
            .map(|path| {
                let [Leg::Ride { operator, .. }] = path.legs.as_slice() else {
                    panic!("expected one direct ride");
                };
                *operator
            })
            .collect();
        assert_eq!(choices.len(), 3);
        assert!(matches!(
            paths[0].legs[0],
            Leg::Ride {
                operator: Operator::Mtr,
                ..
            }
        ));
    }

    #[test]
    fn supports_direct_walks_and_rejects_bad_coordinates_and_unknown_stops() {
        let graph = JourneyGraph::build(Network::default()).unwrap();
        let origin = point(22.30);
        let north = |metres: f64| point(origin.lat + (metres / EARTH_RADIUS_METRES).to_degrees());
        let close = graph.plan(origin, north(399.0));
        assert!(matches!(close[0].legs.as_slice(), [Leg::Walk { .. }]));
        assert!(graph.plan(origin, north(401.0)).is_empty());
        assert!(graph.plan(origin, point(f64::NAN)).is_empty());
        assert_eq!(graph.plan(origin, origin)[0].estimated_minutes, 0.0);
        assert!(JourneyGraph::build(Network {
            stops: vec![stop(Operator::Kmb, "A", 22.30)],
            routes: vec![pattern(Operator::Kmb, "1", "O/1", &["A", "B"])],
        })
        .is_err());
    }

    #[test]
    fn bundled_rail_data_connects_all_stops_and_preserves_branch_topology() {
        let network = load_rail().unwrap();
        let east = network
            .routes
            .iter()
            .find(|route| route.route == "EAL" && route.variant == "LMC-DT")
            .unwrap();
        assert_eq!(&east.stop_ids[..2], &["LMC", "SHS"]);
        let tkl = network
            .routes
            .iter()
            .find(|route| route.route == "TKL" && route.variant == "TKS-DT")
            .unwrap();
        assert_eq!(tkl.stop_ids, ["LHP", "TKO", "TIK"]);
        let circular = network
            .routes
            .iter()
            .find(|route| route.route == "705")
            .unwrap();
        assert_eq!(circular.stop_ids.first(), circular.stop_ids.last());
        assert!(circular
            .stop_ids
            .windows(3)
            .any(|ids| ids == ["455", "500", "510"]));
        JourneyGraph::build(network).unwrap();
    }

    #[test]
    fn reads_gmb_snapshot_in_stop_sequence_order() {
        let input = include_bytes!("fixtures/journey_gmb_snapshot.json");
        let network = gmb_snapshot(input).unwrap();
        assert_eq!(network.stops.len(), 2);
        assert_eq!(network.routes[0].variant, "HKI/2000001/2");
        assert_eq!(network.routes[0].stop_ids, ["20000002", "20000001"]);
        assert_eq!(network.stops[0].coordinates, point(22.30));
        JourneyGraph::build(network).unwrap();
    }

    #[test]
    fn cache_retries_failures_and_reuses_the_same_graph() {
        struct FlakySource(AtomicUsize);
        impl JourneyDataSource for FlakySource {
            async fn load(&self) -> Result<Network, String> {
                if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                    Err("synthetic load error".to_owned())
                } else {
                    Ok(Network::default())
                }
            }
        }
        let source = FlakySource(AtomicUsize::new(0));
        let cache = GraphCache::default();
        futures::executor::block_on(async {
            assert!(cache.get_or_load(&source).await.is_err());
            let (a, b) =
                futures::try_join!(cache.get_or_load(&source), cache.get_or_load(&source)).unwrap();
            assert!(Arc::ptr_eq(&a, &b));
            assert_eq!(source.0.load(Ordering::Relaxed), 2);
        });
    }
}
