//! Time-independent journey planning over static Hong Kong transit data.
//!
//! Walking uses straight-line distances up to 400 m per transfer edge and
//! 800 m at the journey ends, at 1.25 m/s with a 1.5x detour factor.
//! Ride estimates use straight-line distance, an operator-specific speed and
//! dwell time, ninety seconds to board, and two extra minutes per transfer.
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
//! estimates.

pub mod fare;
pub mod pack;

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use futures::lock::Mutex;

const WALK_RADIUS_METRES: f64 = 400.0;
/// How far the origin/destination may be from a stop. Wider than the
/// inter-stop transfer radius so direct services past the destination (e.g. a
/// cross-harbour bus whose stop is a short walk away) still qualify.
const ACCESS_RADIUS_METRES: f64 = 800.0;
/// Straight-line walks ignore streets, slopes and stairs. LandsD PedRoute
/// measurements in built-up Hong Kong run roughly 1.5–2x the crow-fly time;
/// applying a conservative detour factor keeps feeder services competitive
/// against unrealistic "just walk" options.
const WALK_DETOUR: f64 = 1.5;
const EARTH_RADIUS_METRES: f64 = 6_371_000.0;
const BOARDING_SECONDS: u32 = 90;
const TRANSFER_SECONDS: u32 = 120;
/// Static ranking can only see straight-line times; widening the candidate
/// pool lets the live/walk adjustment re-rank genuinely different options.
const MAX_ITINERARIES: usize = 12;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Operator {
    Kmb,
    Citybus,
    Gmb,
    Mtr,
    LightRail,
    Nlb,
    Tram,
    Ferry,
    LongWin,
    JointBus,
    MtrBus,
    DiscoveryBay,
    ParkIsland,
    CrossBoundary,
    PeakTram,
}

impl Operator {
    fn ride_seconds(self, metres: f64) -> u32 {
        let (kilometres_per_hour, dwell_seconds) = match self {
            Self::Kmb
            | Self::Citybus
            | Self::Nlb
            | Self::LongWin
            | Self::JointBus
            | Self::MtrBus
            | Self::DiscoveryBay
            | Self::ParkIsland
            | Self::CrossBoundary => (24.0, 25.0),
            Self::Gmb => (28.0, 15.0),
            Self::Mtr => (52.0, 30.0),
            Self::LightRail => (30.0, 20.0),
            Self::Tram | Self::PeakTram => (14.0, 20.0),
            Self::Ferry => (25.0, 120.0),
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

#[derive(Debug, Default, Clone)]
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
        /// Stop coordinates along the ride, boarding stop first.
        path: Vec<Coordinates>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Itinerary {
    pub legs: Vec<Leg>,
    pub estimated_minutes: f32,
}

pub trait JourneyDataSource {
    #[cfg(not(target_arch = "wasm32"))]
    fn load(&self) -> impl Future<Output = Result<Network, String>> + Send;

    #[cfg(target_arch = "wasm32")]
    fn load(&self) -> impl Future<Output = Result<Network, String>>;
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

    fn walking_seconds_within(self, other: Self, radius: f64) -> Option<u32> {
        if self.chord_squared(other) > radius.powi(2) {
            return None;
        }
        let distance = self.distance(other);
        (distance <= radius).then(|| (distance * WALK_DETOUR / 1.25).ceil() as u32)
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

    /// Return up to twelve itineraries in increasing estimated time,
    /// deduplicated by ride corridor. The first is the shortest path.
    /// Alternatives use Dijkstra with individual services excluded to find
    /// different ride choices, so walking to a different stop for the same
    /// set of rides does not count as an option.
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
            access: nearby_within(&self.grid, &self.points, start, ACCESS_RADIUS_METRES).collect(),
            egress: nearby_within(&self.grid, &self.points, end, ACCESS_RADIUS_METRES)
                .map(|edge| (edge.to, edge.seconds))
                .collect(),
            direct: start.walking_seconds_within(end, ACCESS_RADIUS_METRES),
        };
        let Some(first) = self.shortest(&query, &[]) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut returned_services = HashSet::new();
        let mut returned_corridors = HashSet::new();
        let mut itineraries = Vec::new();
        // Direct A→B rides never compete for pool slots: emit them up front
        // so a slower direct bus cannot be crowded out by transfers.
        for path in self.direct_candidates(&query) {
            returned_services.insert(path.services.clone());
            let itinerary = self.itinerary(&query, &path);
            if returned_corridors.insert(corridor(&itinerary)) {
                itineraries.push(itinerary);
            }
        }
        let mut candidates: Vec<(Vec<usize>, Path)> = vec![(Vec::new(), first)];
        let mut counted = 0usize;
        for _ in 0..MAX_ITINERARIES * 4 {
            if candidates.is_empty() {
                break;
            }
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
            // Spawn exclusion candidates from every path, even corridor
            // duplicates — their services may still unlock unseen corridors.
            for &service in &path.services {
                let mut blocked = excluded.clone();
                blocked.push(service);
                blocked.sort_unstable();
                if seen.insert(blocked.clone()) {
                    if let Some(next) = self.shortest(&query, &blocked) {
                        candidates.push((blocked, next));
                    }
                }
            }
            let itinerary = self.itinerary(&query, &path);
            // Same-corridor alternatives (e.g. CTB 101/111/111P, or joint
            // KMB/CTB services stopping at the same pair of stops) are not
            // genuinely different journeys — spend the candidate pool on
            // itineraries whose ride corridors differ.
            if !returned_corridors.insert(corridor(&itinerary)) {
                continue;
            }
            itineraries.push(itinerary);
            counted += 1;
            if counted >= MAX_ITINERARIES {
                break;
            }
        }
        itineraries.sort_by(|a, b| a.estimated_minutes.total_cmp(&b.estimated_minutes));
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

    /// Best direct ride for each service serving both the access and egress
    /// areas, regardless of how it ranks against transfers in the static
    /// model. Fed into the same corridor-dedupe pipeline as searched paths.
    fn direct_candidates(&self, query: &Query) -> Vec<Path> {
        let stop_count = self.stops.len();
        let start = 2 * stop_count + self.visits.len();
        let end = start + 1;
        let access: HashMap<usize, u32> = query
            .access
            .iter()
            .map(|edge| (edge.to, edge.seconds))
            .collect();
        if access.is_empty() || query.egress.is_empty() {
            return Vec::new();
        }
        let mut by_pattern = vec![Vec::new(); self.patterns.len()];
        for (index, visit) in self.visits.iter().enumerate() {
            by_pattern[visit.pattern].push(index);
        }
        let mut best: HashMap<usize, Path> = HashMap::new();
        for visits in &by_pattern {
            // cum[i] is the ride time from visit 0 to visit i.
            let mut cum = Vec::with_capacity(visits.len() + 1);
            cum.push(0u32);
            for &visit in visits {
                cum.push(
                    cum.last().copied().unwrap_or(0)
                        + self.visits[visit].next.map_or(0, |edge| edge.seconds),
                );
            }
            for i in 0..visits.len() {
                let Some(&access_seconds) = access.get(&self.visits[visits[i]].stop) else {
                    continue;
                };
                for j in (i + 1)..visits.len() {
                    let stop_j = self.visits[visits[j]].stop;
                    let Some(&egress_seconds) = query.egress.get(&stop_j) else {
                        continue;
                    };
                    let seconds =
                        access_seconds + BOARDING_SECONDS + (cum[j] - cum[i]) + egress_seconds;
                    let service = self.patterns[self.visits[visits[i]].pattern].service;
                    if best
                        .get(&service)
                        .is_some_and(|path: &Path| path.seconds <= seconds)
                    {
                        continue;
                    }
                    let node = |index: usize| 2 * stop_count + visits[index];
                    let mut links = vec![
                        (
                            Link {
                                from: start,
                                seconds: access_seconds,
                                step: Step::Walk,
                            },
                            self.visits[visits[i]].stop,
                        ),
                        (
                            Link {
                                from: self.visits[visits[i]].stop,
                                seconds: self.visits[visits[i]].next.map_or(0, |edge| edge.seconds)
                                    + BOARDING_SECONDS,
                                step: Step::Board,
                            },
                            node(i + 1),
                        ),
                    ];
                    links.extend(visits.iter().enumerate().take(j).skip(i + 1).map(
                        |(k, visit)| {
                            (
                                Link {
                                    from: node(k),
                                    seconds: self.visits[*visit]
                                        .next
                                        .map_or(0, |edge| edge.seconds),
                                    step: Step::ContinueRide,
                                },
                                node(k + 1),
                            )
                        },
                    ));
                    links.push((
                        Link {
                            from: node(j),
                            seconds: 0,
                            step: Step::Alight,
                        },
                        stop_count + stop_j,
                    ));
                    links.push((
                        Link {
                            from: stop_count + stop_j,
                            seconds: egress_seconds,
                            step: Step::Walk,
                        },
                        end,
                    ));
                    best.insert(
                        service,
                        Path {
                            seconds,
                            links,
                            services: vec![service],
                        },
                    );
                }
            }
        }
        best.into_values().collect()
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
                        path: vec![
                            self.stops[link.from % stop_count].coordinates,
                            self.stops[visit.stop].coordinates,
                        ],
                    });
                }
                Step::ContinueRide => {
                    let Some(Leg::Ride {
                        alighting_stop,
                        stops,
                        estimated_minutes,
                        path,
                        ..
                    }) = legs.last_mut()
                    else {
                        unreachable!("continuing a visit requires an active ride");
                    };
                    *alighting_stop = Arc::clone(&self.stops[self.visit(to).stop]);
                    *stops += 1;
                    *estimated_minutes += minutes;
                    path.push(self.stops[self.visit(to).stop].coordinates);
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
    nearby_within(grid, points, point, WALK_RADIUS_METRES)
}

fn nearby_within<'a>(
    grid: &'a HashMap<Cell, Vec<usize>>,
    points: &'a [Point],
    point: Point,
    radius: f64,
) -> impl Iterator<Item = Edge> + 'a {
    let (x, y, z) = point.cell();
    let range = (radius / WALK_RADIUS_METRES).ceil() as i32;
    (-range..=range)
        .flat_map(move |dx| {
            (-range..=range)
                .flat_map(move |dy| (-range..=range).map(move |dz| (x + dx, y + dy, z + dz)))
        })
        .filter_map(|cell| grid.get(&cell))
        .flatten()
        .filter_map(move |&to| {
            Some(Edge {
                to,
                seconds: point.walking_seconds_within(points[to], radius)?,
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

/// Ride corridors of an itinerary, ignoring service identity, so joint
/// services and same-stop route variants share a signature.
fn corridor(itinerary: &Itinerary) -> Vec<(i32, i32, i32, i32)> {
    itinerary
        .legs
        .iter()
        .filter_map(|leg| match leg {
            Leg::Ride {
                boarding_stop,
                alighting_stop,
                ..
            } => Some((
                (boarding_stop.coordinates.lat * 1000.0) as i32,
                (boarding_stop.coordinates.lon * 1000.0) as i32,
                (alighting_stop.coordinates.lat * 1000.0) as i32,
                (alighting_stop.coordinates.lon * 1000.0) as i32,
            )),
            _ => None,
        })
        .collect()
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
        // Reboarding after a ridden leg adds TRANSFER_SECONDS (120 s = 2 min)
        // on top of the same ride's standalone estimate.
        assert!((mtr_minutes - independent_ride.estimated_minutes - 2.0).abs() < 0.001);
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
        // Each operator serves its own stop pair so the ride corridors do not
        // collapse under corridor() de-duplication. Every boarding stop stays
        // within the 800 m access radius of the origin and every alighting
        // stop within 800 m of the destination, while no boarding stop is
        // reachable on foot from an alighting stop, so only single-ride
        // itineraries exist.
        let operators = [Operator::Kmb, Operator::Mtr, Operator::Citybus];
        let stop_lats =
            |index: usize| (22.299 + 0.001 * index as f64, 22.318 + 0.001 * index as f64);
        let graph = JourneyGraph::build(Network {
            stops: operators
                .into_iter()
                .enumerate()
                .flat_map(|(index, op)| {
                    let (a, b) = stop_lats(index);
                    [stop(op, "A", a), stop(op, "B", b)]
                })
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
                let rides: Vec<_> = path
                    .legs
                    .iter()
                    .filter_map(|leg| match leg {
                        Leg::Ride { operator, .. } => Some(*operator),
                        _ => None,
                    })
                    .collect();
                let [operator] = rides.as_slice() else {
                    panic!("expected exactly one ride per itinerary");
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
        // Direct walks are allowed up to ACCESS_RADIUS_METRES (800 m).
        let close = graph.plan(origin, north(799.0));
        assert!(matches!(close[0].legs.as_slice(), [Leg::Walk { .. }]));
        assert!(graph.plan(origin, north(801.0)).is_empty());
        assert!(graph.plan(origin, point(f64::NAN)).is_empty());
        assert_eq!(graph.plan(origin, origin)[0].estimated_minutes, 0.0);
        assert!(JourneyGraph::build(Network {
            stops: vec![stop(Operator::Kmb, "A", 22.30)],
            routes: vec![pattern(Operator::Kmb, "1", "O/1", &["A", "B"])],
        })
        .is_err());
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
