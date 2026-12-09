//! Network loaders for the on-device journey planner.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use futures::stream::{self, StreamExt, TryStreamExt};
use serde::Deserialize;

pub use hk_planner::*;

use super::{catalog, ctb, get_json, get_response, gmb, lrt, mtr, DataResponse};

// ---------------------------------------------------------------------------
// Offline timetable pack: bundled GTFS network + headways + service calendar.
// ---------------------------------------------------------------------------

const PACK_BYTES: &[u8] = include_bytes!("../../data/transit.pack");

/// Service date the bundled pack was built for. Keep in sync with
/// `data/transit-manifest.json` whenever the pack is regenerated.
const BUNDLED_PACK_DATE: &str = "2026-11-21";

const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/mmw1984/hk-transit-app/main/data/transit-manifest.json";

/// A pack downloaded by a previous update check, applied at next launch
/// before `pack()` first resolves (see `restore_pack_update`).
static PACK_OVERRIDE: OnceLock<Vec<u8>> = OnceLock::new();

/// PedRoute serves turn-by-turn text in the language asked for; the UI
/// language is a session-wide preference the journey planner otherwise never
/// sees, so the shell publishes it here whenever it changes.
static DIRECTIONS_ENGLISH: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn set_directions_english(english: bool) {
    DIRECTIONS_ENGLISH.store(english, std::sync::atomic::Ordering::Relaxed);
}

fn directions_english() -> bool {
    DIRECTIONS_ENGLISH.load(std::sync::atomic::Ordering::Relaxed)
}

/// The timetable pack covering every scheduled operator in Hong Kong —
/// a validated downloaded update when one was restored, else the bundle.
pub fn pack() -> &'static pack::TransitPack {
    static PACK: OnceLock<pack::TransitPack> = OnceLock::new();
    PACK.get_or_init(|| {
        let bytes: &[u8] = PACK_OVERRIDE.get().map(Vec::as_slice).unwrap_or(PACK_BYTES);
        pack::TransitPack::from_bytes(bytes).unwrap_or_else(|_| {
            pack::TransitPack::from_bytes(PACK_BYTES).expect("bundled transit.pack is valid")
        })
    })
}

#[derive(Deserialize, serde::Serialize)]
struct StoredPack {
    date: chrono::NaiveDate,
    pack_b64: String,
}

/// Restore a previously downloaded pack from the store into `PACK_OVERRIDE`.
/// Must run before `warm()` so the first `pack()` resolution sees it; a pack
/// that fails validation or is not newer than the bundle is ignored.
pub async fn restore_pack_update() {
    use base64::Engine;
    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let Ok(Some(stored)) = crate::store::STORE
        .cache_get::<StoredPack>("pack", 1, now_ms)
        .await
    else {
        return;
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(stored.pack_b64) else {
        return;
    };
    let bundled_date = chrono::NaiveDate::parse_from_str(BUNDLED_PACK_DATE, "%Y-%m-%d")
        .expect("BUNDLED_PACK_DATE is valid");
    let fresh = stored.date > bundled_date && pack::TransitPack::from_bytes(&bytes).is_ok();
    if fresh {
        let _ = PACK_OVERRIDE.set(bytes);
    }
}

/// Check the update manifest for a newer pack; download, validate and store
/// it so `restore_pack_update` can apply it next launch. Failures are silent —
/// the bundled pack always keeps working and the network check runs at most daily.
pub async fn check_pack_update() {
    use base64::Engine;
    #[derive(Deserialize)]
    struct Manifest {
        date: chrono::NaiveDate,
        pack: String,
    }
    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    // The manifest almost never changes within a day. Checking it on every
    // cold start cost a network round trip (and TLS setup) even when the user
    // only opened Home for a nearby ETA.
    if matches!(
        crate::store::STORE
            .cache_get::<bool>("pack-update-check", 1, now_ms)
            .await,
        Ok(Some(true))
    ) {
        return;
    }
    let Ok(manifest) = get_json::<Manifest>(MANIFEST_URL).await else {
        return;
    };
    let mark_checked = || async {
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let _ = crate::store::STORE
            .cache_put(
                "pack-update-check",
                1,
                &true,
                std::time::Duration::from_secs(86_400),
                now_ms,
            )
            .await;
    };
    if manifest.date <= pack().date() {
        mark_checked().await;
        return;
    }
    let Some(base) = MANIFEST_URL.rsplit_once('/').map(|(base, _)| base) else {
        return;
    };
    let Ok(response) = get_response(&format!("{base}/{}", manifest.pack)).await else {
        return;
    };
    let Ok(bytes) = response.bytes().await else {
        return;
    };
    // The pack self-verifies its checksum — a corrupt or hostile payload is
    // never stored.
    if pack::TransitPack::from_bytes(&bytes).is_err() {
        return;
    }
    let stored = StoredPack {
        date: manifest.date,
        pack_b64: base64::engine::general_purpose::STANDARD.encode(&bytes),
    };
    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let _ = crate::store::STORE
        .cache_put(
            "pack",
            1,
            &stored,
            std::time::Duration::from_secs(120 * 86_400),
            now_ms,
        )
        .await;
    mark_checked().await;
}

/// The planning network: pack GTFS topology + bundled trams, with Chinese
/// names joined from the native catalog and rail CSVs. Kept separate from
/// the graph so name/stop lookups do not wait for graph construction.
fn joined() -> &'static Network {
    static JOINED: OnceLock<Network> = OnceLock::new();
    JOINED.get_or_init(|| {
        let mut network = pack().to_network();
        add_tram(&mut network);
        join_tc_names(&mut network);
        network
    })
}

struct JourneyData {
    graph: JourneyGraph,
    /// Ride variant -> pattern index into `pack().headways`.
    pattern_indices: HashMap<String, usize>,
}

static JOURNEY: OnceLock<Result<JourneyData, String>> = OnceLock::new();

fn journey() -> Result<&'static JourneyData, String> {
    JOURNEY
        .get_or_init(|| {
            let pattern_indices = pack()
                .network()
                .routes
                .iter()
                .enumerate()
                .map(|(index, pattern)| (pattern.variant.clone(), index))
                .collect();
            JourneyGraph::build((*joined()).clone()).map(|graph| JourneyData {
                graph,
                pattern_indices,
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// The journey graph for offline OD planning (pack network + trams).
pub fn graph() -> Result<&'static JourneyGraph, String> {
    journey().map(|data| &data.graph)
}

/// Start building the graph off the calling thread so the first journey
/// request does not stall the UI (~1.6s debug, faster in release).
#[cfg(not(target_arch = "wasm32"))]
pub fn warm() {
    std::thread::spawn(|| {
        let _ = journey();
    });
}

/// WebAssembly cannot spawn native threads; the graph is built lazily on first use.
#[cfg(target_arch = "wasm32")]
pub fn warm() {}

/// Strip the GTFS "OPERATOR-" prefix to recover the operator-native id used
/// by live ETA APIs (e.g. KMB-2BF4… -> 2BF4…).
fn native_id(id: &str) -> &str {
    id.split_once('-').map(|(_, native)| native).unwrap_or(id)
}

/// Operator-native station/stop code used when comparing community-GTFS
/// identifiers with the pack. MTR GTFS stop IDs are per-platform
/// (`MTR-PLATFORM-MOK-2`), while Transitous usually references the parent
/// station (`MTR-MOK`); both reduce to `MOK`.
fn operator_stop_code(operator: Operator, id: &str) -> &str {
    let native = native_id(id);
    match operator {
        Operator::Mtr => native
            .strip_prefix("PLATFORM-")
            .and_then(|rest| rest.rsplit_once('-').map(|(code, _)| code))
            .unwrap_or(native),
        Operator::LightRail => native.strip_prefix("LR").unwrap_or(native),
        _ => native,
    }
}

/// A catalog route row resolved for a ride leg.
struct CatalogLeg {
    route: &'static catalog::Route,
    /// The boarding stop also appears earlier in this direction's published
    /// sequence (a loop visiting it twice): the live ETA feed cannot tell
    /// which pass a vehicle is arriving for, so the wait may belong to the
    /// other pass.
    boarding_pass_ambiguous: bool,
}

/// The catalog route row whose published stop sequence carries `boarding`
/// before `alighting` — the direction this leg actually travels. The pack's
/// `td:` variants carry no bound info, so sequence order is the reliable
/// source. When several rows still fit (shared corridors, loops that pass the
/// same pair in both bounds), the row whose boarding→alighting span matches
/// the leg's travelled segment count wins; remaining ties prefer the regular
/// service ("1", not special).
fn leg_catalog_route(
    operator: catalog::Operator,
    route: &str,
    boarding: &str,
    alighting: &str,
    stops: usize,
) -> Option<CatalogLeg> {
    catalog::routes()
        .iter()
        .filter(|row| {
            if row.operator != operator {
                return false;
            }
            match operator {
                catalog::Operator::Gmb => route
                    .rsplit_once('-')
                    .map(|(region, number)| row.region == region && row.number() == number)
                    .unwrap_or(false),
                _ => row.id == route,
            }
        })
        .filter_map(|row| {
            let ids: Vec<&str> = catalog::route_stops(
                row.operator,
                row.id.as_str(),
                row.direction.as_str(),
                row.service_type(),
            )?
            .map(|(_, stop)| stop.id.as_str())
            .collect();
            // Closest boarding→alighting span to the leg's travelled segment
            // count — separates directions that share the same endpoints.
            let (boarding_idx, span) = ids
                .iter()
                .enumerate()
                .filter(|(_, id)| *id == &boarding)
                .flat_map(|(i, _)| {
                    ids.iter()
                        .enumerate()
                        .skip(i + 1)
                        .filter(move |(_, id)| *id == &alighting)
                        .map(move |(j, _)| (i, j - i))
                })
                .min_by_key(|(_, span)| span.abs_diff(stops))?;
            Some((row, span, ids[..boarding_idx].contains(&boarding)))
        })
        .min_by_key(|(row, span, _)| (span.abs_diff(stops), row.service_type() != "1", row.special))
        .map(|(route, _, boarding_pass_ambiguous)| CatalogLeg {
            route,
            boarding_pass_ambiguous,
        })
}

/// Fill empty `name_tc` fields from authoritative sources: the native
/// catalog for KMB/Citybus/GMB and the bundled rail CSVs for MTR/Light Rail.
/// The GTFS feed is English-first so uncovered operators keep their names.
fn join_tc_names(network: &mut Network) {
    let rail: HashMap<(Operator, String), String> = load_rail()
        .map(|network| {
            network
                .stops
                .into_iter()
                .filter(|stop| !stop.name_tc.is_empty())
                .map(|stop| ((stop.operator, stop.id), stop.name_tc))
                .collect()
        })
        .unwrap_or_default();
    for stop in &mut network.stops {
        if !stop.name_tc.is_empty() {
            continue;
        }
        let native = native_id(&stop.id);
        // GTFS mints station ids that differ from the operator-native codes:
        // MTR stops are per-platform (`MTR-PLATFORM-AWE-1` -> `AWE`) and the
        // Light Rail feed has no dash (`LR100` -> `100`).
        let rail_code = match stop.operator {
            Operator::Mtr => native
                .strip_prefix("PLATFORM-")
                .and_then(|rest| rest.rsplit_once('-').map(|(code, _)| code))
                .unwrap_or(native),
            Operator::LightRail => native.strip_prefix("LR").unwrap_or(native),
            _ => native,
        };
        let catalog_operator = match stop.operator {
            Operator::Kmb => Some(catalog::Operator::Kmb),
            Operator::Citybus => Some(catalog::Operator::Ctb),
            Operator::Gmb => Some(catalog::Operator::Gmb),
            _ => None,
        };
        let name = catalog_operator
            .and_then(|operator| catalog::stop(operator, native))
            .map(|stop| stop.name_tc.as_str())
            .or_else(|| {
                rail.get(&(stop.operator, rail_code.to_owned()))
                    .map(String::as_str)
            });
        if let Some(name) = name {
            stop.name_tc = name.to_owned();
        }
    }
}

/// Tram stop sequences baked from the official tram site's `googleMap.js`
/// (`stopsArrayEB`/`stopsArrayWB`) into `data/tram_stops.json`. The community
/// GTFS feed has no tram operator, so trams merge in from bundled data.
fn add_tram(network: &mut Network) {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../../data/tram_stops.json")).unwrap();
    let mut stops = HashMap::new();
    // The pack now carries GTFS tram stops rewritten onto these same letter
    // codes — re-adding them would collide in the graph build.
    let existing: std::collections::HashSet<&str> = network
        .stops
        .iter()
        .filter(|stop| stop.operator == Operator::Tram)
        .map(|stop| stop.id.as_str())
        .collect();
    for (variant, key) in [("EB", "eastbound"), ("WB", "westbound")] {
        let mut stop_ids = Vec::new();
        for row in data[key].as_array().unwrap() {
            let code = row[0].as_str().unwrap().to_owned();
            if existing.contains(code.as_str()) {
                stop_ids.push(code);
                continue;
            }
            stops.entry(code.clone()).or_insert_with(|| Stop {
                operator: Operator::Tram,
                id: code.clone(),
                name_tc: row[2].as_str().unwrap().to_owned(),
                name_en: row[1].as_str().unwrap().to_owned(),
                coordinates: Coordinates {
                    lat: row[3].as_f64().unwrap(),
                    lon: row[4].as_f64().unwrap(),
                },
            });
            stop_ids.push(code);
        }
        network.routes.push(RoutePattern {
            operator: Operator::Tram,
            route: "電車".to_owned(),
            variant: variant.to_owned(),
            stop_ids,
        });
    }
    network.stops.extend(stops.into_values());
}

/// Joint services (KMB 103 / CTB 103 — same physical bus) and same-corridor
/// alternatives (CTB 101 / 111 / 111P through the same stops) all surface as
/// separate itineraries. Group rides by boarding/alighting corridor so the
/// candidate pool is spent on genuinely different journeys.
fn ride_signature(itinerary: &Itinerary) -> String {
    itinerary
        .legs
        .iter()
        .filter_map(|leg| match leg {
            Leg::Ride {
                boarding_stop,
                alighting_stop,
                ..
            } => Some(format!(
                "{:.3},{:.3}|{:.3},{:.3}",
                boarding_stop.coordinates.lat,
                boarding_stop.coordinates.lon,
                alighting_stop.coordinates.lat,
                alighting_stop.coordinates.lon,
            )),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(">")
}

/// Where a wait estimate came from: a live operator ETA or the bundled
/// timetable (headways + service calendar).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitSource {
    Live,
    Scheduled,
}

/// Real "minutes until departure" replacing a leg's static boarding penalty.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaitEstimate {
    pub minutes: f64,
    pub source: WaitSource,
}

/// Live/scheduled/walk adjustment for one leg of an itinerary.
#[derive(Clone, Debug, PartialEq)]
pub struct LegAdjust {
    /// Change vs the static estimate (may be negative).
    pub delta_minutes: f32,
    /// Ride legs: departure wait when a live or scheduled source matched.
    pub wait: Option<WaitEstimate>,
    /// Walk legs: real PedRoute walking time.
    pub walk_minutes: Option<f64>,
    /// Walk legs: real PedRoute distance.
    pub walk_metres: Option<f64>,
    /// Walk legs: PedRoute's true street geometry for map drawing —
    /// multipart paths (disconnected parts stay separate).
    pub walk_path: Option<Arc<[Vec<Coordinates>]>>,
    /// Walk legs: PedRoute's turn-by-turn instructions for the same walk.
    pub walk_steps: Option<Arc<[PedStep]>>,
}

/// One journey option after live/scheduled/walk re-ranking.
#[derive(Clone, Debug, PartialEq)]
pub struct JourneyOption {
    pub itinerary: Itinerary,
    /// `itinerary.estimated_minutes` corrected for real waits and walk times.
    pub adjusted_minutes: f32,
    /// Per-leg adjustments, parallel to `itinerary.legs`.
    pub adjusts: Vec<LegAdjust>,
}

/// Plan a journey with Transitous/MOTIS when the cloud service is reachable,
/// then correct walks with PedRoute and waits with the official ETA feeds.
/// The bundled offline pack remains the fallback for connectivity failures,
/// quota errors and empty cloud results.
pub async fn plan(
    origin: Coordinates,
    destination: Coordinates,
    cloud_routing: bool,
) -> Vec<JourneyOption> {
    if cloud_routing {
        if let Some(mut options) = plan_transitous(origin, destination).await {
            // Transitous carries no Hong Kong ferry GTFS, so the cloud never
            // offers the boat — not even for pier-to-pier harbour crossings.
            // Merge the internal engine's ferry options in: the bundled pack
            // models ferry routes with correct speeds and dwell times.
            let has_ferry = |option: &JourneyOption| {
                option.itinerary.legs.iter().any(|leg| {
                    matches!(leg, Leg::Ride { operator: Operator::Ferry, .. })
                })
            };
            if !options.iter().any(has_ferry) {
                let offline = plan_offline(origin, destination, true).await;
                let mut signatures: HashSet<String> = options
                    .iter()
                    .map(|option| ride_signature(&option.itinerary))
                    .collect();
                for option in offline {
                    if !has_ferry(&option) {
                        continue;
                    }
                    if signatures.insert(ride_signature(&option.itinerary)) {
                        options.push(option);
                    }
                }
                options.sort_by(|a, b| {
                    a.adjusted_minutes
                        .partial_cmp(&b.adjusted_minutes)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                options.truncate(6);
            }
            return with_walk_option(options, origin, destination, cloud_routing).await;
        }
    }
    let options = plan_offline(origin, destination, cloud_routing).await;
    with_walk_option(options, origin, destination, cloud_routing).await
}

/// Walking is always an option for short trips, but neither source reliably
/// offers one: MOTIS stops returning direct walks past a distance threshold,
/// and the offline graph is transit-only. Without a synthesized walk the
/// picker can rank a two-hour night-bus detour for a trip walkable in half
/// an hour — or a one-hour bus loop for a three-minute walk.
async fn with_walk_option(
    mut options: Vec<JourneyOption>,
    origin: Coordinates,
    destination: Coordinates,
    cloud_routing: bool,
) -> Vec<JourneyOption> {
    let walk_only = |option: &JourneyOption| {
        option
            .itinerary
            .legs
            .iter()
            .all(|leg| matches!(leg, Leg::Walk { .. }))
    };
    if options.iter().any(walk_only) {
        return options;
    }
    // Past a few kilometres walking is never the helpful answer, and solving
    // it costs a PedRoute roundtrip on every plan.
    let straight = distance_metres(origin, destination);
    if straight > 4_000.0 {
        return options;
    }
    // Offline mode is the privacy opt-out: plan_offline deliberately skips
    // every network correction there, so estimate the walk locally rather
    // than disclosing the endpoints to PedRoute. With cloud routing on, the
    // real footpath solve gives both the time and the navigation geometry.
    if !cloud_routing && crosses_harbour_water(origin, destination) {
        return options;
    }
    let (minutes, adjust) = if cloud_routing {
        let Some(ped) = pedroute(origin, destination).await else {
            return options;
        };
        (
            ped.minutes.max(1.0) as f32,
            LegAdjust {
                delta_minutes: 0.0,
                wait: None,
                walk_minutes: Some(ped.minutes),
                walk_metres: Some(ped.metres),
                walk_path: ped.path.clone(),
                walk_steps: Some(ped.steps.clone()),
            },
        )
    } else {
        let minutes = (straight / WALK_METRES_PER_MINUTE).max(1.0) as f32;
        (
            minutes,
            LegAdjust {
                delta_minutes: 0.0,
                wait: None,
                walk_minutes: Some(f64::from(minutes)),
                walk_metres: Some(straight),
                walk_path: None,
                walk_steps: None,
            },
        )
    };
    // Never let the extra card push out transit choices that were already
    // offered: the walk adds one slot on top of everything we were handed.
    let keep = (options.len() + 1).max(6);
    options.push(JourneyOption {
        adjusted_minutes: minutes,
        itinerary: Itinerary {
            legs: vec![Leg::Walk {
                from: origin,
                to: destination,
                estimated_minutes: minutes,
            }],
            estimated_minutes: minutes,
        },
        adjusts: vec![adjust],
    });
    options.sort_by(|a, b| a.adjusted_minutes.total_cmp(&b.adjusted_minutes));
    options.truncate(keep);
    options
}

fn uncorrected_options(itineraries: Vec<Itinerary>) -> Vec<JourneyOption> {
    itineraries
        .into_iter()
        .map(|itinerary| {
            let adjusted_minutes = itinerary.estimated_minutes;
            let adjusts = itinerary
                .legs
                .iter()
                .map(|_| LegAdjust {
                    delta_minutes: 0.0,
                    wait: None,
                    walk_minutes: None,
                    walk_metres: None,
                    walk_steps: None,
                    walk_path: None,
                })
                .collect();
            JourneyOption {
                adjusted_minutes,
                itinerary,
                adjusts,
            }
        })
        .collect()
}

async fn plan_offline(
    origin: Coordinates,
    destination: Coordinates,
    correct: bool,
) -> Vec<JourneyOption> {
    let Ok(data) = journey() else {
        return Vec::new();
    };
    let itineraries = data.graph.plan(origin, destination);
    let mut seen = HashSet::new();
    let unique: Vec<Itinerary> = itineraries
        .into_iter()
        .filter(|itinerary| seen.insert(ride_signature(itinerary)))
        .collect();
    if !correct {
        return uncorrected_options(unique);
    }
    let all_adjusts = futures::future::join_all(unique.iter().map(adjust)).await;
    let mut options: Vec<JourneyOption> = unique
        .into_iter()
        .zip(all_adjusts)
        .map(|(itinerary, adjusts)| {
            let delta: f32 = adjusts.iter().map(|leg| leg.delta_minutes).sum();
            JourneyOption {
                adjusted_minutes: itinerary.estimated_minutes + delta,
                itinerary,
                adjusts,
            }
        })
        .collect();
    // Re-rank: live waits and real walk times can reorder the static order.
    options.sort_by(|a, b| a.adjusted_minutes.total_cmp(&b.adjusted_minutes));
    options
}

async fn plan_transitous(
    origin: Coordinates,
    destination: Coordinates,
) -> Option<Vec<JourneyOption>> {
    let requested_at = chrono::Utc::now();
    let response = super::transitous::plan(origin, destination).await.ok()?;
    let mut seen = HashSet::new();
    let converted: Vec<_> = response
        .itineraries
        .into_iter()
        // MOTIS returns direct walking itineraries outside the transit list.
        .chain(response.direct)
        .filter_map(|raw| convert_transitous_itinerary(raw, requested_at))
        .filter(|(itinerary, _)| seen.insert(ride_signature(itinerary)))
        .collect();
    if converted.is_empty() {
        return None;
    }
    let mut options =
        futures::future::join_all(converted.into_iter().map(|(itinerary, scheduled_waits)| {
            correct_transitous(itinerary, scheduled_waits, requested_at)
        }))
        .await;
    options.sort_by(|a: &JourneyOption, b: &JourneyOption| {
        a.adjusted_minutes.total_cmp(&b.adjusted_minutes)
    });
    Some(options)
}

fn parse_time(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.with_timezone(&chrono::Utc))
}

fn transitous_operator(
    agency_id: Option<&str>,
    agency_name: Option<&str>,
    mode: &str,
) -> Option<Operator> {
    let id = agency_id.unwrap_or_default().to_ascii_uppercase();
    let name = agency_name.unwrap_or_default().to_ascii_uppercase();
    if id == "KMB" || name.contains("KOWLOON MOTOR BUS") {
        Some(Operator::Kmb)
    } else if id == "CTB" || name.contains("CITYBUS") {
        Some(Operator::Citybus)
    } else if id == "GMB" || name.contains("GREEN MINIBUS") {
        Some(Operator::Gmb)
    } else if id == "MTRR" || mode == "SUBWAY" {
        Some(Operator::Mtr)
    } else if id == "LWB" || name.contains("LONG WIN") {
        Some(Operator::LongWin)
    } else if id == "NLB" || name.contains("NEW LANTAO") {
        Some(Operator::Nlb)
    } else if mode == "LIGHT_RAIL" || id == "LR" || id == "LRT" {
        Some(Operator::LightRail)
    } else if id == "MTRB" || name.contains("MTR BUS") {
        Some(Operator::MtrBus)
    } else if mode == "FERRY" || id == "FERRY" {
        Some(Operator::Ferry)
    } else if mode == "TRAM" || id == "TRAM" {
        Some(Operator::Tram)
    } else if id == "PTRAM" {
        Some(Operator::PeakTram)
    } else if id == "DB" {
        Some(Operator::DiscoveryBay)
    } else if id == "PI" {
        Some(Operator::ParkIsland)
    } else if id == "XB" {
        Some(Operator::CrossBoundary)
    } else {
        None
    }
}

fn transitous_stop(operator: Operator, place: &super::transitous::PlanPlace) -> Option<Arc<Stop>> {
    let id = super::transitous::native_stop_id(place)?.to_owned();
    let native = native_id(&id);
    let catalog_operator = match operator {
        Operator::Kmb => Some(catalog::Operator::Kmb),
        Operator::Citybus => Some(catalog::Operator::Ctb),
        Operator::Gmb => Some(catalog::Operator::Gmb),
        _ => None,
    };
    let catalog_stop = catalog_operator.and_then(|operator| catalog::stop(operator, native));
    let local = joined()
        .stops
        .iter()
        .find(|stop| stop.operator == operator && native_id(&stop.id) == native);
    Some(Arc::new(Stop {
        id,
        operator,
        name_tc: catalog_stop
            .map(|stop| stop.name_tc.clone())
            .or_else(|| local.map(|stop| stop.name_tc.clone()))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| place.name.clone()),
        name_en: catalog_stop
            .map(|stop| stop.name_en.clone())
            .or_else(|| local.map(|stop| stop.name_en.clone()))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| place.name.clone()),
        coordinates: Coordinates {
            lat: place.lat,
            lon: place.lon,
        },
    }))
}

fn transitous_pack_variant(
    operator: Operator,
    route: &str,
    boarding_stop: &Stop,
    alighting_stop: &Stop,
    stops: usize,
) -> Option<String> {
    let boarding = operator_stop_code(operator, &boarding_stop.id);
    let alighting = operator_stop_code(operator, &alighting_stop.id);
    joined()
        .routes
        .iter()
        .filter(|pattern| {
            pattern.operator == operator
                && match operator {
                    Operator::Gmb => {
                        pattern.route == route
                            || pattern
                                .route
                                .rsplit_once('-')
                                .map(|(_, number)| number == route)
                                .unwrap_or(false)
                    }
                    _ => pattern.route == route,
                }
        })
        .filter_map(|pattern| {
            let ids: Vec<&str> = pattern.stop_ids.iter().map(String::as_str).collect();
            let (_, span) = ids
                .iter()
                .enumerate()
                .filter(|(_, id)| operator_stop_code(operator, id) == boarding)
                .flat_map(|(i, _)| {
                    ids.iter()
                        .enumerate()
                        .skip(i + 1)
                        .filter(move |(_, id)| operator_stop_code(operator, id) == alighting)
                        .map(move |(j, _)| (i, j - i))
                })
                .min_by_key(|(_, span)| span.abs_diff(stops))?;
            Some((pattern, span))
        })
        .min_by_key(|(_, span)| span.abs_diff(stops))
        .map(|(pattern, _)| pattern.variant.clone())
}

fn transitous_leg(raw: &super::transitous::PlanLeg, wait_minutes: f64) -> Option<Leg> {
    let from = Coordinates {
        lat: raw.from.lat,
        lon: raw.from.lon,
    };
    let to = Coordinates {
        lat: raw.to.lat,
        lon: raw.to.lon,
    };
    if raw.mode == "WALK" {
        return Some(Leg::Walk {
            from,
            to,
            estimated_minutes: (raw.duration / 60.0) as f32,
        });
    }
    let operator = transitous_operator(
        raw.agency_id.as_deref(),
        raw.agency_name.as_deref(),
        &raw.mode,
    )?;
    let route = raw
        .route_short_name
        .clone()
        .filter(|route| !route.is_empty())
        .or(raw.route_long_name.clone())
        .filter(|route| !route.is_empty())?;
    let boarding_stop = transitous_stop(operator, &raw.from)?;
    let alighting_stop = transitous_stop(operator, &raw.to)?;
    let mut path = raw
        .leg_geometry
        .as_ref()
        .map(|geometry| super::transitous::decode_polyline(&geometry.points, geometry.precision))
        .unwrap_or_default();
    if path.len() < 2 {
        path = std::iter::once(boarding_stop.coordinates)
            .chain(raw.intermediate_stops.iter().map(|stop| Coordinates {
                lat: stop.lat,
                lon: stop.lon,
            }))
            .chain(std::iter::once(alighting_stop.coordinates))
            .collect();
    }
    let stops = raw.intermediate_stops.len() + 1;
    let variant = transitous_pack_variant(operator, &route, &boarding_stop, &alighting_stop, stops)
        .or_else(|| raw.route_id.clone().map(|id| format!("transitous:{id}")))
        .unwrap_or_else(|| "transitous".to_owned());
    Some(Leg::Ride {
        operator,
        route,
        variant,
        boarding_stop,
        alighting_stop,
        stops,
        estimated_minutes: ((raw.duration / 60.0) + wait_minutes) as f32,
        path,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TransitousRideTiming {
    /// Leave-now arrival time at the boarding stop.
    arrival: chrono::DateTime<chrono::Utc>,
    /// Gap between that arrival and this departure.
    wait_minutes: f64,
    departure: chrono::DateTime<chrono::Utc>,
}

fn convert_transitous_itinerary(
    raw: super::transitous::PlanItinerary,
    requested_at: chrono::DateTime<chrono::Utc>,
) -> Option<(Itinerary, Vec<Option<TransitousRideTiming>>)> {
    let raw_start = parse_time(&raw.start_time);
    let initial_shift = raw_start
        .map(|start| (start - requested_at).max(chrono::Duration::zero()))
        .unwrap_or_else(chrono::Duration::zero);
    let mut previous_end = raw_start;
    let mut ridden = false;
    let mut legs = Vec::new();
    let mut scheduled_waits = Vec::new();
    for raw_leg in &raw.legs {
        let start = parse_time(&raw_leg.start_time);
        let arrival = start
            .and_then(|_| previous_end.map(|end| if ridden { end } else { end - initial_shift }));
        let wait_minutes = match (start, arrival) {
            (Some(start), Some(arrival)) if raw_leg.mode != "WALK" => {
                (start - arrival).num_seconds().max(0) as f64 / 60.0
            }
            _ => 0.0,
        };
        legs.push(transitous_leg(raw_leg, wait_minutes)?);
        scheduled_waits.push((raw_leg.mode != "WALK").then_some(()).and_then(|()| {
            start
                .zip(arrival)
                .map(|(departure, arrival)| TransitousRideTiming {
                    arrival,
                    wait_minutes,
                    departure,
                })
        }));
        ridden |= raw_leg.mode != "WALK";
        previous_end = parse_time(&raw_leg.end_time).or(previous_end);
    }
    if legs.is_empty() {
        return None;
    }
    let end = parse_time(&raw.end_time)?;
    let leave_now_seconds = (end - requested_at).num_seconds();
    if leave_now_seconds <= 0 {
        return None;
    }
    Some((
        Itinerary {
            legs,
            // Count leave-now waiting before the optimised departure time as
            // journey time. Transitous `duration` starts only at the first
            // leg, which can be minutes after the requested departure time.
            estimated_minutes: (leave_now_seconds as f64 / 60.0) as f32,
        },
        scheduled_waits,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TimedWait {
    wait: WaitEstimate,
    /// Absolute departure instant represented by `wait.minutes` at the moment
    /// that lookup completed. Keeping the instant prevents slower lookups
    /// from shifting already-selected departures during final ranking.
    departure: chrono::DateTime<chrono::Utc>,
}

fn timetable_wait_minutes(
    leg: &Leg,
    earliest: Option<chrono::DateTime<chrono::Utc>>,
) -> Option<TimedWait> {
    let Leg::Ride {
        variant,
        boarding_stop,
        alighting_stop,
        stops,
        ..
    } = leg
    else {
        return None;
    };
    let now = chrono::Utc::now();
    departure_times_for_leg(variant, boarding_stop, alighting_stop, *stops, 1, earliest)
        .into_iter()
        .find(|departure| earliest.is_none_or(|earliest| *departure >= earliest))
        .map(|departure| TimedWait {
            wait: WaitEstimate {
                minutes: (departure - now).num_seconds().max(0) as f64 / 60.0,
                source: WaitSource::Scheduled,
            },
            departure,
        })
}

async fn cloud_wait_minutes(
    leg: &Leg,
    earliest: Option<chrono::DateTime<chrono::Utc>>,
) -> Option<TimedWait> {
    if let Some(minutes) = live_wait_minutes(leg, earliest).await {
        let completed_at = chrono::Utc::now();
        return Some(TimedWait {
            wait: WaitEstimate {
                minutes,
                source: WaitSource::Live,
            },
            departure: completed_at + chrono::Duration::seconds((minutes * 60.0) as i64),
        });
    }
    timetable_wait_minutes(leg, earliest)
}

fn transitous_corrected_earliest(
    itinerary: &Itinerary,
    ride_timings: &[Option<TransitousRideTiming>],
    walk_deltas: &[f32],
    live_waits: &[Option<TimedWait>],
) -> Vec<Option<chrono::DateTime<chrono::Utc>>> {
    let mut corrected = Vec::with_capacity(itinerary.legs.len());
    let mut ride_shift = chrono::Duration::zero();
    let mut walk_shift = chrono::Duration::zero();
    for (index, leg) in itinerary.legs.iter().enumerate() {
        match leg {
            Leg::Walk { .. } => {
                corrected.push(None);
                walk_shift += chrono::Duration::milliseconds(
                    (f64::from(walk_deltas.get(index).copied().unwrap_or(0.0)) * 60_000.0) as i64,
                );
            }
            Leg::Ride { .. } => {
                corrected.push(
                    ride_timings[index].map(|timing| timing.arrival + ride_shift + walk_shift),
                );
                // Once a timed departure is caught, walking slack before it is
                // absorbed: only a changed departure time shifts downstream legs.
                walk_shift = chrono::Duration::zero();
                let Some(timing) = ride_timings[index] else {
                    ride_shift = chrono::Duration::zero();
                    continue;
                };
                let Some(wait) = live_waits.get(index).copied().flatten() else {
                    ride_shift = chrono::Duration::zero();
                    continue;
                };
                ride_shift = wait.departure - timing.departure;
            }
        }
    }
    corrected
}

fn same_corrected_earliest(
    a: &[Option<chrono::DateTime<chrono::Utc>>],
    b: &[Option<chrono::DateTime<chrono::Utc>>],
) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => (*a - *b).num_seconds().abs() <= 20,
            (None, None) => true,
            _ => false,
        })
}

fn transitous_adjusted_minutes(
    itinerary: &Itinerary,
    ride_timings: &[Option<TransitousRideTiming>],
    walk_deltas: &[f32],
    waits: &[Option<TimedWait>],
    requested_at: chrono::DateTime<chrono::Utc>,
) -> f32 {
    let mut clock = requested_at;
    for (index, leg) in itinerary.legs.iter().enumerate() {
        match leg {
            Leg::Walk {
                estimated_minutes, ..
            } => {
                let corrected = f64::from(*estimated_minutes)
                    + f64::from(walk_deltas.get(index).copied().unwrap_or(0.0));
                clock += chrono::Duration::seconds((corrected.max(0.0) * 60.0) as i64);
            }
            Leg::Ride {
                estimated_minutes, ..
            } => {
                let timing = ride_timings.get(index).copied().flatten();
                let departure = waits
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|wait| wait.departure)
                    .or_else(|| timing.map(|timing| timing.departure));
                if let Some(departure) = departure {
                    if departure > clock {
                        clock = departure;
                    }
                }
                let ride_minutes = timing
                    .map(|timing| f64::from(*estimated_minutes) - timing.wait_minutes)
                    .unwrap_or_else(|| f64::from(*estimated_minutes));
                clock += chrono::Duration::seconds((ride_minutes.max(0.0) * 60.0) as i64);
            }
        }
    }
    ((clock - requested_at).num_seconds().max(0) as f64 / 60.0) as f32
}

async fn correct_transitous(
    itinerary: Itinerary,
    ride_timings: Vec<Option<TransitousRideTiming>>,
    requested_at: chrono::DateTime<chrono::Utc>,
) -> JourneyOption {
    let earliest: Vec<_> = ride_timings
        .iter()
        .map(|timing| timing.map(|timing| timing.arrival))
        .collect();
    let corrections = adjust_timed(&itinerary, &earliest).await;

    // PedRoute can make an access or transfer walk longer than MOTIS assumed,
    // and a later live departure shifts everything after it. Re-filter live
    // ETAs against those corrected boarding times instead of the original
    // Transitous timetable. Iterate until stable (bounded by the number of
    // legs): one replacement departure can make the next transfer unreachable,
    // so a fixed two-pass search is not enough for a multi-transfer cascade.
    let walk_deltas: Vec<f32> = corrections
        .iter()
        .map(|correction| correction.delta_minutes)
        .collect();
    let wait_lookup_started = chrono::Utc::now();
    let mut live_waits: Vec<Option<TimedWait>> = corrections
        .iter()
        .map(|correction| {
            correction
                .wait
                .filter(|wait| wait.source == WaitSource::Live)
                .map(|wait| TimedWait {
                    wait,
                    departure: wait_lookup_started
                        + chrono::Duration::seconds((wait.minutes * 60.0) as i64),
                })
        })
        .collect();
    let mut corrected_earliest =
        transitous_corrected_earliest(&itinerary, &ride_timings, &walk_deltas, &live_waits);
    for _ in 0..itinerary.legs.len().max(1) {
        let queried: Vec<Option<TimedWait>> =
            futures::future::join_all(itinerary.legs.iter().enumerate().map(|(index, leg)| {
                let earliest = corrected_earliest.get(index).copied().flatten();
                async move {
                    match leg {
                        Leg::Walk { .. } => None,
                        Leg::Ride { .. } => cloud_wait_minutes(leg, earliest).await,
                    }
                }
            }))
            .await;
        let next_corrected =
            transitous_corrected_earliest(&itinerary, &ride_timings, &walk_deltas, &queried);
        live_waits = queried;
        if same_corrected_earliest(&corrected_earliest, &next_corrected) {
            break;
        }
        corrected_earliest = next_corrected;
    }

    let adjusts: Vec<LegAdjust> = itinerary
        .legs
        .iter()
        .zip(corrections)
        .zip(ride_timings.clone())
        .zip(live_waits.clone())
        .map(|(((leg, correction), timing), wait_estimate)| match leg {
            Leg::Walk { .. } => correction,
            Leg::Ride { .. } => {
                let now = chrono::Utc::now();
                let timing = timing.unwrap_or(TransitousRideTiming {
                    arrival: now,
                    wait_minutes: 0.0,
                    departure: now,
                });
                if let Some(timed_wait) = wait_estimate {
                    LegAdjust {
                        // Correct the scheduled departure by the actual departure
                        // shift. Using the raw "minutes from now" ETA directly
                        // would count the access walk a second time.
                        delta_minutes: (timed_wait.departure - timing.departure).num_seconds()
                            as f32
                            / 60.0,
                        wait: Some(timed_wait.wait),
                        walk_minutes: None,
                        walk_metres: None,
                        walk_path: None,
                        walk_steps: None,
                    }
                } else {
                    LegAdjust {
                        delta_minutes: 0.0,
                        wait: Some(WaitEstimate {
                            minutes: timing.wait_minutes,
                            source: WaitSource::Scheduled,
                        }),
                        walk_minutes: None,
                        walk_metres: None,
                        walk_path: None,
                        walk_steps: None,
                    }
                }
            }
        })
        .collect();
    JourneyOption {
        // Simulate one departure chain instead of summing per-leg deltas: a
        // downstream replacement departure already contains the upstream
        // delay that caused the missed connection, so adding both would count
        // that delay twice.
        adjusted_minutes: transitous_adjusted_minutes(
            &itinerary,
            &ride_timings,
            &walk_deltas,
            &live_waits,
            requested_at,
        ),
        itinerary,
        adjusts,
    }
}

/// Display name for a ride route: GMB patterns carry the GTFS region prefix
/// (`KLN-73` -> `73`); every other operator displays verbatim. The raw
/// `route` value is unchanged since it keys service identity.
pub fn route_label(operator: Operator, route: &str) -> &str {
    match operator {
        Operator::Gmb => route.rsplit_once('-').map(|(_, n)| n).unwrap_or(route),
        // Wheels shows the Chinese line name (觀塘線), not the code (KTL).
        Operator::Mtr => super::rail_data::mtr_line(route)
            .map(|line| line.name_zh)
            .unwrap_or(route),
        _ => route,
    }
}

fn segment_offset_minutes(pattern_index: usize, stop_index: usize) -> Option<u16> {
    if stop_index == 0 {
        return Some(0);
    }
    let segments = pack().segments().get(pattern_index)?;
    let segments = segments
        .iter()
        .take(stop_index)
        .copied()
        .collect::<Vec<_>>();
    // Zero means the GTFS feed did not provide this segment time. Treating it
    // as a real zero-minute ride would silently slide the terminus departure
    // times back into the intermediate-stop list.
    if segments.contains(&0) {
        return None;
    }
    let seconds: u32 = segments.iter().map(|seconds| u32::from(*seconds)).sum();
    u16::try_from(seconds.div_ceil(60)).ok()
}

fn departure_stop_index(
    pattern: &RoutePattern,
    boarding: &Stop,
    alighting: &Stop,
    stops: usize,
) -> Option<usize> {
    let nearby_codes = |point: Coordinates, target: &Stop| -> HashSet<String> {
        let mut codes: HashSet<String> = nearest_stops(point, 250.0, 24)
            .into_iter()
            .filter(|(stop, _)| stop.operator == pattern.operator)
            .map(|(stop, _)| operator_stop_code(pattern.operator, stop.id.as_str()).to_owned())
            .collect();
        if target.operator == pattern.operator {
            codes.insert(operator_stop_code(pattern.operator, &target.id).to_owned());
        }
        codes
    };
    let boarding_codes = nearby_codes(boarding.coordinates, boarding);
    let alighting_codes = nearby_codes(alighting.coordinates, alighting);
    if boarding_codes.is_empty() || alighting_codes.is_empty() {
        return None;
    }
    let boarding_target = (boarding.operator == pattern.operator)
        .then(|| operator_stop_code(pattern.operator, &boarding.id));
    let alighting_target = (alighting.operator == pattern.operator)
        .then(|| operator_stop_code(pattern.operator, &alighting.id));
    let mut best: Option<(usize, usize, usize)> = None;
    for (board, boarding_id) in pattern.stop_ids.iter().enumerate() {
        let boarding_code = operator_stop_code(pattern.operator, boarding_id);
        if !boarding_codes.contains(boarding_code) {
            continue;
        }
        for (alight, alighting_id) in pattern.stop_ids.iter().enumerate().skip(board + 1) {
            let alighting_code = operator_stop_code(pattern.operator, alighting_id);
            if !alighting_codes.contains(alighting_code) {
                continue;
            }
            let span = alight - board;
            // Nearby stops are only fallbacks. When the exact boarding and
            // alighting pair exists later in a repeated-stop pattern, it must
            // win over an equally long pair that merely boards nearby.
            let exact = usize::from(boarding_target == Some(boarding_code))
                + usize::from(alighting_target == Some(alighting_code));
            let better = best
                .map(|(_, best_span, best_exact)| {
                    exact > best_exact
                        || (exact == best_exact && span.abs_diff(stops) < best_span.abs_diff(stops))
                })
                .unwrap_or(true);
            if better {
                best = Some((board, span, exact));
            }
        }
    }
    best.map(|(board, _, _)| board)
}

/// Minutes until upcoming departures for a ride variant at the boarding pass
/// used by this leg, scheduled from the pack's headways/calendar. Nearby-stop
/// matching lets alternative routes use their own boarding stop rather than
/// the selected ride's stop; choosing the boarding/alighting pair also keeps
/// loop routes on the correct pass. Empty for unscheduled variants (trams) or
/// when segment-time data is unknown.
fn departure_times_for_leg(
    variant: &str,
    boarding: &Stop,
    alighting: &Stop,
    stops: usize,
    limit: usize,
    earliest: Option<chrono::DateTime<chrono::Utc>>,
) -> Vec<chrono::DateTime<chrono::Utc>> {
    use chrono::Timelike;
    let Some(index) = journey()
        .ok()
        .and_then(|data| data.pattern_indices.get(variant).copied())
    else {
        return Vec::new();
    };
    let Some(pattern) = pack().network().routes.get(index) else {
        return Vec::new();
    };
    let Some(stop_index) = departure_stop_index(pattern, boarding, alighting, stops) else {
        return Vec::new();
    };
    let Some(offset) = segment_offset_minutes(index, stop_index) else {
        return Vec::new();
    };

    let now_utc = chrono::Utc::now();
    let hkt = now_utc + chrono::Duration::hours(8);
    let today = hkt.date_naive();
    let now = (hkt.time().num_seconds_from_midnight() / 60) as i32;
    let lead_minutes = earliest
        .map(|earliest| ((earliest - now_utc).num_seconds().max(0) / 60) as usize)
        .unwrap_or(0);
    // One result per minute is the densest representable timetable, so asking
    // beyond the transfer horizon guarantees that early frequent departures
    // cannot consume every result before the rider reaches the stop.
    let query_limit = limit + lead_minutes + 4;
    let mut departures = Vec::new();
    // GTFS service after midnight belongs to yesterday's service date with
    // minute values past 1440. Query both service dates so a night bus that
    // left the terminus before midnight but has not reached this stop yet is
    // still included.
    for (date, day_offset) in [(today, 0), (today - chrono::Duration::days(1), 1440)] {
        let service_now = now + day_offset;
        let query_minute = (service_now - i32::from(offset)).max(0) as u16;
        let service_midnight =
            date.and_time(chrono::NaiveTime::MIN).and_utc() - chrono::Duration::hours(8);
        for departure in pack().next_departures(index, date, query_minute, query_limit) {
            let boarding_time = service_midnight
                + chrono::Duration::minutes(i64::from(departure) + i64::from(offset));
            if boarding_time >= now_utc {
                departures.push(boarding_time);
            }
        }
    }
    departures.sort_unstable();
    departures.dedup();
    departures.truncate(query_limit);
    departures
}

/// Minutes until upcoming departures for a ride variant at the boarding pass
/// used by this leg, scheduled from the pack's headways/calendar. Nearby-stop
/// matching lets alternative routes use their own boarding stop rather than
/// the selected ride's stop; choosing the boarding/alighting pair also keeps
/// loop routes on the correct pass. Empty for unscheduled variants (trams) or
/// when segment-time data is unknown.
pub fn departures_for_leg(
    variant: &str,
    boarding: &Stop,
    alighting: &Stop,
    stops: usize,
    limit: usize,
) -> Vec<u16> {
    let now = chrono::Utc::now().timestamp();
    let minute_start = now - now.rem_euclid(60);
    departure_times_for_leg(variant, boarding, alighting, stops, limit, None)
        .into_iter()
        .take(limit)
        .filter_map(|departure| u16::try_from((departure.timestamp() - minute_start) / 60).ok())
        .collect()
}

/// Checks whether a variant's pack timetable has a scheduled departure within
/// `max_minutes` of now. Returns `None` for unscheduled modes (e.g. trams)
/// whose timetable is absent from the pack.
pub fn variant_operating_within(variant: &str, max_minutes: u16) -> Option<bool> {
    use chrono::Timelike;
    let index = journey().ok()?.pattern_indices.get(variant).copied()?;
    let now_utc = chrono::Utc::now();
    let hkt = now_utc + chrono::Duration::hours(8);
    let today = hkt.date_naive();
    let now = (hkt.time().num_seconds_from_midnight() / 60) as u16;
    // Check all 7 days of the week so a weekday-only or Sunday-only route on
    // its off-day is recognized as scheduled (returning Some(false)) rather
    // than treated as an unscheduled mode (None).
    let has_any = (0..7_i64).any(|offset| {
        !pack()
            .next_departures(index, today - chrono::Duration::days(offset), 0, 1)
            .is_empty()
    });
    if !has_any {
        return None;
    }
    let soonest = [(today, 0_i32), (today - chrono::Duration::days(1), 1440)]
        .into_iter()
        .flat_map(|(date, day_offset)| {
            let service_now = i32::from(now) + day_offset;
            pack()
                .next_departures(index, date, service_now.max(0) as u16, 1)
                .into_iter()
                .filter_map(move |dep| u16::try_from(i32::from(dep) - service_now).ok())
        })
        .min();
    Some(soonest.is_some_and(|mins| mins <= max_minutes))
}

/// Minutes until upcoming terminus departures for diagnostics. Journey detail
/// should use `departures_for_leg` because intermediate stops are offset from the
/// pack's first-stop timetable.
#[cfg(test)]
fn departures(variant: &str, limit: usize) -> Vec<u16> {
    use chrono::Timelike;
    let Some(index) = journey()
        .ok()
        .and_then(|data| data.pattern_indices.get(variant))
    else {
        return Vec::new();
    };
    let hkt = chrono::Utc::now() + chrono::Duration::hours(8);
    let now = hkt.time().num_seconds_from_midnight() / 60;
    pack()
        .next_departures(*index, hkt.date_naive(), now as u16, limit)
        .into_iter()
        .map(|departure| departure.saturating_sub(now as u16))
        .collect()
}

/// The closest stops to a point (e.g. the map-pan centre) so the lower bar
/// can name the area. Returns (stop, metres) sorted by distance.
pub fn nearest_stops(
    point: Coordinates,
    radius_metres: f64,
    limit: usize,
) -> Vec<(&'static Stop, f64)> {
    let mut stops: Vec<_> = joined()
        .stops
        .iter()
        .filter_map(|stop| {
            let metres = super::nearby::haversine_distance(
                point.lat,
                point.lon,
                stop.coordinates.lat,
                stop.coordinates.lon,
            );
            (metres <= radius_metres).then_some((stop, metres))
        })
        .collect();
    stops.sort_by(|a, b| a.1.total_cmp(&b.1));
    stops.truncate(limit);
    stops
}

/// Free-text stop search over the joined network for journey origin or
/// destination picking. Matches both Chinese and English names and collapses
/// same-named stops (a bus terminus and its roadside stops are one place).
pub fn search_stops(query: &str, limit: usize) -> Vec<&'static Stop> {
    let query = query.trim();
    if query.len() < 2 {
        return Vec::new();
    }
    let lower = query.to_lowercase();
    let mut seen = HashSet::new();
    let mut stops: Vec<&'static Stop> = joined()
        .stops
        .iter()
        .filter(|stop| {
            (stop.name_tc.contains(query) || stop.name_en.to_lowercase().contains(&lower))
                && seen.insert(if stop.name_tc.is_empty() {
                    &stop.name_en
                } else {
                    &stop.name_tc
                })
        })
        .collect();
    // Exact/prefix matches first — "太和" should surface 太和站 before 太和廣場.
    stops.sort_by_key(|stop| {
        let name = if stop.name_tc.is_empty() {
            &stop.name_en
        } else {
            &stop.name_tc
        };
        u8::from(!name.starts_with(query))
    });
    stops.truncate(limit);
    stops
}

/// Patterns serving the same boarding/alighting corridor as a ride leg —
/// the "other routes for this stretch" list in the journey detail. Stops
/// within `radius_metres` of either endpoint count as the same point, so
/// sister stops around an interchange all match.
pub fn sibling_routes(
    boarding: &Stop,
    alighting: &Stop,
    exclude_variant: &str,
    radius_metres: f64,
) -> Vec<&'static RoutePattern> {
    let near = |point: Coordinates| -> HashSet<&'static str> {
        // Dense termini pack more than a dozen platform records into a few
        // metres (Sha Tin Central, bus interchanges): a twelve-stop cap fills
        // with co-located poles and the duplicate record of the same physical
        // stop falls outside it, dropping variants that board right there.
        nearest_stops(point, radius_metres, 64)
            .into_iter()
            .map(|(stop, _)| stop.id.as_str())
            .collect()
    };
    let boarding_ids = near(boarding.coordinates);
    let alighting_ids = near(alighting.coordinates);
    joined()
        .routes
        .iter()
        .filter(|pattern| {
            if pattern.variant == exclude_variant {
                return false;
            }
            let Some(board) = pattern
                .stop_ids
                .iter()
                .position(|id| boarding_ids.contains(id.as_str()))
            else {
                return false;
            };
            pattern.stop_ids[board + 1..]
                .iter()
                .any(|id| alighting_ids.contains(id.as_str()))
        })
        .collect()
}

/// Scheduled fallback when no live ETA exists: real departure minutes from
/// the pack's headways/calendar (covers MTR, ferries and every bus/minibus
/// without a live match).
fn scheduled_wait(
    variant: &str,
    boarding: &Stop,
    alighting: &Stop,
    stops: usize,
) -> Option<(f64, &'static str)> {
    use chrono::Timelike;
    // Offset-corrected scan over today's service date (plus yesterday's
    // overnight remainder): a vehicle that already left the terminus but has
    // not reached the boarding stop yet is still catchable, so the last
    // ferry or bus of the day must not read as an overnight wait.
    if let Some(first) = departure_times_for_leg(variant, boarding, alighting, stops, 1, None)
        .first()
    {
        let minutes = (*first - chrono::Utc::now()).num_seconds().max(0) as f64 / 60.0;
        return Some((minutes, "sched"));
    }
    let index = *journey().ok()?.pattern_indices.get(variant)?;
    let hkt = chrono::Utc::now() + chrono::Duration::hours(8);
    let minute = (hkt.time().num_seconds_from_midnight() / 60) as u16;
    // Nothing catchable today: the next trip may open tomorrow's service
    // date — overnight routes starting after midnight and peak-only routes
    // alike. Without this scan the wait collapses to "no data", which the
    // adjuster reads as free boarding and a night bus can rank as a
    // 40-minute trip in the middle of the afternoon.
    let tomorrow = hkt.date_naive() + chrono::Duration::days(1);
    pack()
        .next_departures(index, tomorrow, 0, 1)
        .first()
        .map(|departure| {
            (
                f64::from(1440 - minute) + f64::from(*departure),
                "sched",
            )
        })
}

/// Real "minutes until departure" for a ride leg, replacing the static
/// boarding/transfer penalty. `None` means no live source — keep the
/// static estimate.
async fn live_wait_minutes(
    leg: &Leg,
    earliest: Option<chrono::DateTime<chrono::Utc>>,
) -> Option<f64> {
    let Leg::Ride {
        operator,
        route,
        variant,
        boarding_stop,
        alighting_stop,
        stops,
        ..
    } = leg
    else {
        return None;
    };
    let minutes_until = |iso: &Option<String>| {
        let eta = chrono::DateTime::parse_from_rfc3339(iso.as_deref()?).ok()?;
        let minutes = eta
            .signed_duration_since(chrono::Utc::now())
            .num_seconds()
            .max(0) as f64
            / 60.0;
        let feasible = earliest.is_none_or(|earliest| {
            chrono::Utc::now() + chrono::Duration::seconds((minutes * 60.0) as i64) >= earliest
        });
        feasible.then_some(minutes)
    };
    match operator {
        Operator::Kmb => {
            let boarding = native_id(&boarding_stop.id);
            let alighting = native_id(&alighting_stop.id);
            let catalog_leg =
                leg_catalog_route(catalog::Operator::Kmb, route, boarding, alighting, *stops);
            if catalog_leg
                .as_ref()
                .is_some_and(|m| m.boarding_pass_ambiguous)
            {
                return None;
            }
            let service_type = catalog_leg
                .as_ref()
                .map(|m| m.route.service_type())
                .unwrap_or("1");
            let etas = super::kmb::stop_eta(boarding, route, service_type)
                .await
                .ok()?;
            match catalog_leg {
                Some(m) => etas
                    .iter()
                    .filter(|e| e.dir.as_deref() == Some(m.route.direction.as_str()))
                    .find_map(|e| minutes_until(&e.eta)),
                // Direction unresolved: a first-row fallback can easily be the
                // opposite direction at a two-way stop. Trust it only when the
                // feed itself carries one direction.
                None => {
                    let directions: HashSet<_> =
                        etas.iter().filter_map(|e| e.dir.as_deref()).collect();
                    (directions.len() == 1)
                        .then(|| etas.iter().find_map(|e| minutes_until(&e.eta)))
                        .flatten()
                }
            }
        }
        Operator::Citybus => {
            let boarding = native_id(&boarding_stop.id);
            let alighting = native_id(&alighting_stop.id);
            let catalog_leg =
                leg_catalog_route(catalog::Operator::Ctb, route, boarding, alighting, *stops);
            if catalog_leg
                .as_ref()
                .is_some_and(|m| m.boarding_pass_ambiguous)
            {
                return None;
            }
            let etas = ctb::etas(boarding, route).await.ok()?;
            match catalog_leg {
                Some(m) => etas
                    .iter()
                    .filter(|e| e.dir.as_deref() == Some(m.route.direction.as_str()))
                    .find_map(|e| minutes_until(&e.eta)),
                // Direction unresolved: a first-row fallback can easily be the
                // opposite direction at a two-way stop. Trust it only when the
                // feed itself carries one direction.
                None => {
                    let directions: HashSet<_> =
                        etas.iter().filter_map(|e| e.dir.as_deref()).collect();
                    (directions.len() == 1)
                        .then(|| etas.iter().find_map(|e| minutes_until(&e.eta)))
                        .flatten()
                }
            }
        }
        Operator::Gmb => {
            let boarding = native_id(&boarding_stop.id);
            let alighting = native_id(&alighting_stop.id);
            let (region, number) = route.rsplit_once('-')?;
            let groups = gmb::stop_etas(boarding).await.ok()?;
            let group =
                match leg_catalog_route(catalog::Operator::Gmb, route, boarding, alighting, *stops)
                {
                    Some(m) if m.boarding_pass_ambiguous => return None,
                    Some(m) => groups
                        .iter()
                        .find(|g| g.route_id == m.route.id && g.route_seq == m.route.direction),
                    None => {
                        // Direction unresolved — only trust a group when it is the
                        // sole candidate for this route at the stop.
                        let route_ids: HashSet<&str> = catalog::routes()
                            .iter()
                            .filter(|row| {
                                row.operator == catalog::Operator::Gmb
                                    && row.region == region
                                    && row.number() == number
                            })
                            .map(|row| row.id.as_str())
                            .collect();
                        let mut hits = groups
                            .iter()
                            .filter(|g| route_ids.contains(g.route_id.as_str()));
                        match (hits.next(), hits.next()) {
                            (Some(group), None) => Some(group),
                            _ => None,
                        }
                    }
                };
            group.and_then(|g| g.eta.iter().find_map(|e| minutes_until(&e.eta)))
        }
        Operator::Tram => {
            let direction = if variant == "EB" {
                super::tram::Direction::Eastbound
            } else {
                super::tram::Direction::Westbound
            };
            super::tram::upcoming_departures(&boarding_stop.id, direction)
                .await
                .ok()?
                .iter()
                .find(|d| {
                    earliest.is_none_or(|earliest| {
                        chrono::Utc::now() + chrono::Duration::minutes(d.minutes_until) >= earliest
                    })
                })
                .map(|d| d.minutes_until.max(0) as f64)
        }
        _ => None,
    }
}

/// One turn-by-turn instruction from PedRoute directions.
#[derive(Clone, Debug, PartialEq)]
pub struct PedStep {
    /// Chinese instruction, with PedRoute's `Location 1`/`Location 2`
    /// placeholders already replaced by 起點/目的地.
    pub text: String,
    /// Raw Esri maneuver type (`esriDMTTurnLeft` …); empty for lifts,
    /// stairs and footbridges, which carry no turn.
    pub maneuver: String,
    /// Step length in metres (`attributes.length`).
    pub metres: f64,
    /// Step time in minutes (`attributes.time`).
    pub minutes: f64,
}

/// Where a live position sits relative to a walk polyline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WalkProgress {
    /// Metres already walked along the 2D polyline.
    pub along_metres: f64,
    /// Perpendicular distance from the polyline.
    pub offset_metres: f64,
    /// Forward bearing of the projected segment (0..360°, north = 0).
    pub bearing_deg: f64,
    /// Exact point on the polyline, so the done and todo lines meet under
    /// the arrow instead of jumping a vertex.
    pub projected: Coordinates,
    /// Index of the segment start vertex holding the projection.
    pub segment_index: usize,
}

/// Lands Department (gov.hk) 3D pedestrian routing — real road-following
/// walk distance and time including footbridges and station interiors.
/// Returns (minutes, metres). Results are memoised per session.
/// What PedRoute returns for one walk leg.
#[derive(Clone, Debug)]
struct PedResult {
    minutes: f64,
    metres: f64,
    path: Option<Arc<[Vec<Coordinates>]>>,
    steps: Arc<[PedStep]>,
}

type PedKey = ([u64; 2], [u64; 2], bool);

async fn pedroute(from: Coordinates, to: Coordinates) -> Option<PedResult> {
    static CACHE: OnceLock<Mutex<HashMap<PedKey, PedResult>>> = OnceLock::new();
    let key = (
        [from.lat.to_bits(), from.lon.to_bits()],
        [to.lat.to_bits(), to.lon.to_bits()],
        // Directions text is baked into the memoised result — a language
        // switch must not be served the other language's instructions.
        directions_english(),
    );
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().ok().and_then(|cache| cache.get(&key).cloned()) {
        return Some(hit);
    }
    let solved = pedroute_solve(from, to).await;
    // Only a solved response carrying real geometry is memoised — a
    // transient outage or payload without drawable paths retries next time
    // instead of pinning a permanent miss.
    if let Some(result) = solved.as_ref().filter(|result| result.path.is_some()) {
        if let Ok(mut cache) = cache.lock() {
            cache.insert(key, result.clone());
        }
    }
    solved
}

async fn pedroute_solve(from: Coordinates, to: Coordinates) -> Option<PedResult> {
    let lang = if directions_english() { "en" } else { "zh-HK" };
    let value: serde_json::Value = get_json(&format!(
        "https://mapapi.hkmapservice.gov.hk/PedRoute/NAServer/route/solve?stops={},{};{},{}&outSR=4326&returnDirections=true&lang={lang}&directionsLanguage={lang}&outputLines=esriNAOutputLineTrueShape&f=json",
        from.lon, from.lat, to.lon, to.lat
    ))
    .await
    .ok()?;
    parse_pedroute(value)
}

/// Decode one PedRoute solve response. Directions (turn-by-turn text,
/// time/distance) and the true-shape geometry are parsed independently so a
/// malformed optional block can never erase the other: a broken `routes`
/// keeps the summary, and a broken `directions` keeps the real walk shape.
/// Each geometry part is kept whole or dropped whole — removing a bad
/// interior point would draw a straight bridge across a gap PedRoute never
/// walked — and each direction feature is decoded on its own so one bad step
/// cannot drop the summary or the other steps.
fn parse_pedroute(value: serde_json::Value) -> Option<PedResult> {
    #[derive(Deserialize)]
    struct Direction {
        summary: Summary,
        // Decoded feature by feature below.
        #[serde(default)]
        features: Vec<serde_json::Value>,
    }
    #[derive(Deserialize)]
    struct Summary {
        #[serde(rename = "totalTime")]
        total_time: f64,
        #[serde(rename = "totalLength")]
        total_length: f64,
    }
    #[derive(Deserialize)]
    struct DirFeature {
        attributes: DirAttributes,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct DirAttributes {
        length: f64,
        time: f64,
        text: String,
        // Empty for lifts, stairs and footbridges.
        #[serde(default)]
        maneuver_type: String,
    }
    #[derive(Deserialize)]
    struct Routes {
        features: Vec<RouteFeature>,
    }
    #[derive(Deserialize)]
    struct RouteFeature {
        geometry: RouteGeometry,
    }
    #[derive(Deserialize)]
    struct RouteGeometry {
        // PedRoute emits [lon, lat, z] points; fixed-width [f64; 2] decoding
        // rejects every 3D point and drops the whole path.
        paths: Vec<Vec<Vec<f64>>>,
    }
    let path: Option<Arc<[Vec<Coordinates>]>> = value
        .get("routes")
        .and_then(|routes| serde_json::from_value::<Routes>(routes.clone()).ok())
        .and_then(|routes| {
            let parts: Vec<Vec<Coordinates>> = routes
                .features
                .into_iter()
                .next()?
                .geometry
                .paths
                .iter()
                .filter_map(|part| {
                    part.iter()
                        .map(|point| {
                            let [lon, lat, ..] = point.as_slice() else {
                                return None;
                            };
                            (lon.is_finite()
                                && lat.is_finite()
                                && (-180.0..=180.0).contains(lon)
                                && (-90.0..=90.0).contains(lat))
                            .then_some(Coordinates {
                                lat: *lat,
                                lon: *lon,
                            })
                        })
                        .collect::<Option<Vec<Coordinates>>>()
                        .filter(|points| points.len() >= 2)
                })
                .collect();
            (!parts.is_empty()).then(|| Arc::from(parts))
        });
    let direction = value
        .get("directions")
        .and_then(|directions| serde_json::from_value::<Vec<Direction>>(directions.clone()).ok())
        .and_then(|directions| directions.into_iter().next());
    let steps: Arc<[PedStep]> = direction
        .as_ref()
        .map(|direction| {
            direction
                .features
                .iter()
                .filter_map(|feature| serde_json::from_value::<DirFeature>(feature.clone()).ok())
                .filter_map(|feature| {
                    let attributes = feature.attributes;
                    (attributes.length.is_finite() && attributes.time.is_finite()).then(|| {
                        PedStep {
                            // PedRoute's placeholder stop names would otherwise
                            // leak into the instruction text.
                            text: attributes
                                .text
                                .replace("Location 1", "起點")
                                .replace("Location 2", "目的地"),
                            maneuver: attributes.maneuver_type,
                            metres: attributes.length,
                            minutes: attributes.time,
                        }
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
        .into();
    let (minutes, metres) = match direction {
        Some(direction) => (direction.summary.total_time, direction.summary.total_length),
        // No usable directions: keep the real walk shape and estimate from
        // its length instead of discarding a route PedRoute did solve.
        None => {
            let metres: f64 = path
                .as_deref()?
                .iter()
                .map(|part| walk_path_length(part))
                .sum();
            (metres / WALK_METRES_PER_MINUTE, metres)
        }
    };
    Some(PedResult {
        minutes,
        metres,
        path,
        steps,
    })
}

/// Metres per degree of latitude — PedRoute walk legs are a few hundred
/// metres, so a local equirectangular plane is accurate to centimetres.
const METRES_PER_DEGREE: f64 = 111_194.9;

/// Walking speed used when PedRoute returns a path but no usable directions.
const WALK_METRES_PER_MINUTE: f64 = 75.0;

/// Open water in and around Victoria Harbour, traced conservatively inside
/// the shoreline so waterfront promenades and piers stay outside. There is
/// no pedestrian harbour crossing at all, so a straight line through this
/// water cannot be walked — and any real footpath detouring around the
/// harbour is nothing like the straight-line estimate the offline walk
/// synthesis uses, so offering it would strand the rider.
/// (lon, lat) vertices per polygon, clockwise.
const HARBOUR_WATER: &[&[(f64, f64)]] = &[
    // Central harbour core, south of the Tsim Sha Tsui peninsula tip and
    // north of the island piers. East of Hung Hom the harbour widens
    // northwards, so the north edge rises towards the Kowloon shore —
    // pier-to-pier trips like North Point to Hung Hom cross open water
    // there — while the south edge stays clear of the island shore bulge.
    // The western end reaches north towards the West Kowloon shore so the
    // corridor out of the Macao Ferry Terminal is wet all the way across —
    // but the north edge notches back down east of the harbour entrance so
    // the Harbour City and West Kowloon Cultural District shore stays dry:
    // a K11 Musea to Palace Museum walk hugs that shore the whole way.
    &[
        (114.148, 22.2890),
        (114.150, 22.2922),
        (114.152, 22.2945),
        (114.156, 22.2972),
        (114.1605, 22.2978),
        (114.1635, 22.2960),
        (114.170, 22.2948),
        (114.182, 22.2932),
        (114.188, 22.2960),
        (114.196, 22.2972),
        (114.205, 22.2965),
        (114.222, 22.2935),
        (114.222, 22.2915),
        (114.205, 22.2925),
        (114.190, 22.2910),
        (114.175, 22.2895),
        (114.160, 22.2890),
    ],
    // Western harbour and Sulphur Channel, south of the West Kowloon
    // reclamation and north of the Kennedy Town shore. The eastern end of
    // the south edge hugs the channel centre so promenade walks along the
    // Sun Yat Sen Memorial Park shore stay outside it.
    &[
        (114.118, 22.2870),
        (114.122, 22.2935),
        (114.140, 22.2955),
        (114.1465, 22.2930),
        (114.1462, 22.2905),
        (114.140, 22.2893),
        (114.134, 22.2882),
        (114.130, 22.2878),
    ],
    // The junction water west of the central core, reaching north towards
    // the West Kowloon shore — a Sun Yat Sen Park to West Kowloon crossing
    // passes east of the western polygon and north of the central one.
    &[
        (114.1465, 22.2905),
        (114.1485, 22.2975),
        (114.1535, 22.2998),
        (114.1560, 22.2985),
        (114.1520, 22.2925),
        (114.1480, 22.2892),
    ],
    // Lei Yue Mun channel, between the Shau Kei Wan shore and Yau Tong.
    // The east end tapers sharply: Sam Ka Tsuen village sits immediately
    // south of the channel mouth and Yau Tong immediately north, so the
    // polygon keeps to the water between them.
    &[
        (114.222, 22.2885),
        (114.2265, 22.2900),
        (114.232, 22.2902),
        (114.238, 22.2908),
        (114.243, 22.2910),
        (114.241, 22.2902),
        (114.2365, 22.2872),
        (114.232, 22.2862),
        (114.228, 22.2863),
    ],
    // Tathong Channel east of the channel mouth, out towards Tseung Kwan O.
    &[
        (114.243, 22.2910),
        (114.2435, 22.2935),
        (114.252, 22.2940),
        (114.258, 22.2925),
        (114.256, 22.2870),
        (114.248, 22.2835),
        (114.243, 22.2865),
    ],
];

fn point_in_harbour_water(lon: f64, lat: f64) -> bool {
    HARBOUR_WATER.iter().any(|polygon| {
        let mut inside = false;
        let n = polygon.len();
        let mut j = n - 1;
        for i in 0..n {
            let (xi, yi) = polygon[i];
            let (xj, yj) = polygon[j];
            if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
                inside = !inside;
            }
            j = i;
        }
        inside
    })
}

/// Does the straight line between the endpoints cross harbour water?
/// The discriminator is the longest unbroken run of water along the line:
/// a genuine crossing traverses hundreds of metres of open harbour in one
/// go, while a shore-hugging walk that grazes a corner of a polygon — the
/// way a Yau Tong to Lam Tin walk clips the channel mouth — dips in and
/// back out within a couple of hundred metres. Validated against thirty
/// Hong Kong OD pairs: every real crossing runs at least 470 m wet, no
/// shore walk exceeds 290 m. A positional rule (water in the middle half)
/// was tried first and abandoned: crossings that start on a pier and end
/// deep inland — Central's Star Ferry waterfront to Mong Kok — leave the
/// water before the first quarter of the line, so any window fixed to the
/// line's geometry misses them.
fn crosses_harbour_water(from: Coordinates, to: Coordinates) -> bool {
    /// Minimum unbroken wet run that only a genuine crossing can produce.
    const CROSSING_RUN_METRES: f64 = 350.0;
    // Sample density scales with the line: a fixed count strides so far on
    // a long line that even a wide crossing catches only a couple of
    // samples — Causeway Bay to Yau Ma Tei measured 320 m of a 450 m wet
    // segment at 24 samples, slipping under the gate. One sample every
    // 25 m measures the run honestly on any line length.
    let total_metres = distance_metres(from, to);
    let samples = ((total_metres / 25.0).ceil() as usize).clamp(24, 240);
    let step_metres = total_metres / samples as f64;
    let mut longest_run = 0usize;
    let mut run = 0usize;
    for step in 1..samples {
        let t = step as f64 / samples as f64;
        if point_in_harbour_water(
            from.lon + (to.lon - from.lon) * t,
            from.lat + (to.lat - from.lat) * t,
        ) {
            run += 1;
            longest_run = longest_run.max(run);
        } else {
            run = 0;
        }
    }
    longest_run as f64 * step_metres >= CROSSING_RUN_METRES
}

/// Ground distance between two nearby points, measured in the local
/// equirectangular plane centred on `from`.
fn distance_metres(from: Coordinates, to: Coordinates) -> f64 {
    let east = (to.lon - from.lon) * from.lat.to_radians().cos() * METRES_PER_DEGREE;
    let north = (to.lat - from.lat) * METRES_PER_DEGREE;
    east.hypot(north)
}

/// Length of one walk polyline in metres.
pub fn walk_path_length(path: &[Coordinates]) -> f64 {
    path.windows(2)
        .map(|pair| distance_metres(pair[0], pair[1]))
        .sum()
}

/// Forward bearing of the segment starting at `index`, measured to the first
/// following vertex more than 0.5 m away so duplicate vertices in the
/// geometry never produce a meaningless 0°.
fn segment_bearing(path: &[Coordinates], index: usize) -> f64 {
    let start = path[index];
    let Some(end) = path[index + 1..]
        .iter()
        .find(|point| distance_metres(start, **point) > 0.5)
    else {
        return 0.0;
    };
    let east = (end.lon - start.lon) * start.lat.to_radians().cos();
    let north = end.lat - start.lat;
    east.atan2(north).to_degrees().rem_euclid(360.0)
}

/// Project `at` onto the walk polyline: how far along it the user is, how far
/// off it they are, and the exact point and heading of the nearest segment.
pub fn walk_progress(path: &[Coordinates], at: Coordinates) -> Option<WalkProgress> {
    let mut along = 0.0;
    let mut best: Option<WalkProgress> = None;
    for (segment_index, pair) in path.windows(2).enumerate() {
        let (start, end) = (pair[0], pair[1]);
        let start_east = (start.lon - at.lon) * at.lat.to_radians().cos() * METRES_PER_DEGREE;
        let start_north = (start.lat - at.lat) * METRES_PER_DEGREE;
        let span_east = (end.lon - start.lon) * at.lat.to_radians().cos() * METRES_PER_DEGREE;
        let span_north = (end.lat - start.lat) * METRES_PER_DEGREE;
        let span_squared = span_east * span_east + span_north * span_north;
        let span = span_squared.sqrt();
        // A zero-length segment has no direction — skip it so it can never
        // win the nearest-segment test or report a bogus bearing.
        if span > 0.0 {
            let t = (-(start_east * span_east + start_north * span_north) / span_squared)
                .clamp(0.0, 1.0);
            let offset_east = start_east + span_east * t;
            let offset_north = start_north + span_north * t;
            let offset = offset_east.hypot(offset_north);
            if best.as_ref().is_none_or(|best| offset < best.offset_metres) {
                best = Some(WalkProgress {
                    along_metres: along + span * t,
                    offset_metres: offset,
                    bearing_deg: segment_bearing(path, segment_index),
                    projected: Coordinates {
                        lat: at.lat + offset_north / METRES_PER_DEGREE,
                        lon: at.lon + offset_east / (at.lat.to_radians().cos() * METRES_PER_DEGREE),
                    },
                    segment_index,
                });
            }
        }
        along += span;
    }
    best
}

/// Split the polyline at the projected point so the walked and remaining
/// lines meet exactly under the arrow instead of jumping a vertex.
pub fn split_walk_path(
    path: &[Coordinates],
    progress: &WalkProgress,
) -> (Vec<Coordinates>, Vec<Coordinates>) {
    if path.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let segment_index = progress.segment_index.min(path.len() - 1);
    let mut done: Vec<Coordinates> = path[..=segment_index].to_vec();
    done.push(progress.projected);
    // Under a metre the walked line would be a dot — draw none of it.
    if walk_path_length(&done) < 1.0 {
        done.clear();
    }
    let mut todo = vec![progress.projected];
    todo.extend_from_slice(&path[segment_index + 1..]);
    (done, todo)
}

/// A freshly planned walk for navigation — consumed by the walk navigation
/// screen, which lands separately.
pub struct WalkPlan {
    pub path: Arc<[Coordinates]>,
    pub steps: Arc<[PedStep]>,
    pub total_metres: f64,
    pub total_minutes: f64,
}

/// Re-plan a walk from the user's live position. Deliberately bypasses the
/// origin-keyed `pedroute` cache: the start point moves every few metres, so
/// a hit is impossible and a stale route is worse than a fresh request.
pub async fn reroute_walk(from: Coordinates, to: Coordinates) -> Option<WalkPlan> {
    let result = pedroute_solve(from, to).await?;
    Some(WalkPlan {
        path: join_walk_parts(result.path.as_deref()?),
        steps: result.steps,
        total_metres: result.metres,
        total_minutes: result.minutes,
    })
}

/// PedRoute splits a walk at barriers into disconnected parts; navigation
/// draws one polyline, so concatenate them in order and drop the duplicated
/// vertices where parts meet.
fn join_walk_parts(parts: &[Vec<Coordinates>]) -> Arc<[Coordinates]> {
    let mut joined: Vec<Coordinates> = Vec::new();
    for point in parts.iter().flatten() {
        if joined
            .last()
            .is_none_or(|last| distance_metres(*last, *point) >= 0.5)
        {
            joined.push(*point);
        }
    }
    Arc::from(joined)
}

/// Static plan legs embed a +2 min boarding assumption (and +3 min more on
/// transfers), and straight-line walk times. Replace each with the live
/// wait / real pedestrian route so displayed totals reflect "leave now"
/// reality. All leg lookups run concurrently.
async fn adjust(itinerary: &Itinerary) -> Vec<LegAdjust> {
    adjust_timed(itinerary, &[]).await
}

async fn adjust_timed(
    itinerary: &Itinerary,
    earliest: &[Option<chrono::DateTime<chrono::Utc>>],
) -> Vec<LegAdjust> {
    let fetched = futures::future::join_all(itinerary.legs.iter().enumerate().map(
        |(index, leg)| async move {
            let earliest = earliest.get(index).copied().flatten();
            match leg {
                Leg::Walk { from, to, .. } => (pedroute(*from, *to).await, None),
                Leg::Ride { .. } => (
                    None,
                    live_wait_minutes(leg, earliest)
                        .await
                        .map(|minutes| (minutes, "live"))
                        .or_else(|| {
                            let Leg::Ride {
                                variant,
                                boarding_stop,
                                alighting_stop,
                                stops,
                                ..
                            } = leg
                            else {
                                return None;
                            };
                            scheduled_wait(variant, boarding_stop, alighting_stop, *stops)
                        }),
                ),
            }
        },
    ))
    .await;
    let mut ridden = false;
    itinerary
        .legs
        .iter()
        .zip(fetched)
        .map(|(leg, (ped, wait))| match leg {
            Leg::Walk {
                estimated_minutes, ..
            } => LegAdjust {
                delta_minutes: ped
                    .as_ref()
                    .map(|ped| ped.minutes - f64::from(*estimated_minutes))
                    .unwrap_or(0.0)
                    .max(-f64::from(*estimated_minutes)) as f32,
                wait: None,
                walk_minutes: ped.as_ref().map(|ped| ped.minutes),
                walk_metres: ped.as_ref().map(|ped| ped.metres),
                walk_steps: ped
                    .as_ref()
                    .map(|ped| Arc::clone(&ped.steps))
                    .filter(|steps| !steps.is_empty()),
                walk_path: ped.and_then(|ped| ped.path),
            },
            Leg::Ride {
                estimated_minutes, ..
            } => {
                let static_penalty = if ridden { 3.5 } else { 1.5 };
                ridden = true;
                LegAdjust {
                    delta_minutes: wait
                        .map(|(w, _)| w - static_penalty)
                        .unwrap_or(0.0)
                        .max(-f64::from(*estimated_minutes))
                        as f32,
                    wait: wait.map(|(minutes, source)| WaitEstimate {
                        minutes,
                        source: if source == "live" {
                            WaitSource::Live
                        } else {
                            WaitSource::Scheduled
                        },
                    }),
                    walk_minutes: None,
                    walk_metres: None,
                    walk_steps: None,
                    walk_path: None,
                }
            }
        })
        .collect()
}

/// Load the official Hong Kong network once per app process.
pub async fn cached_graph() -> Result<Arc<JourneyGraph>, String> {
    static CACHE: std::sync::LazyLock<GraphCache> = std::sync::LazyLock::new(GraphCache::default);
    CACHE.get_or_load(&OfficialData).await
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
    use super::*;


    fn point(lat: f64) -> Coordinates {
        Coordinates { lat, lon: 114.17 }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn walk_synthesis_never_displaces_transit_options() {
        let stop = || {
            Arc::new(Stop {
                operator: Operator::Kmb,
                id: "stop".to_owned(),
                name_tc: String::new(),
                name_en: String::new(),
                coordinates: point(22.3),
            })
        };
        let option = |minutes: f32| JourneyOption {
            adjusted_minutes: minutes,
            itinerary: Itinerary {
                legs: vec![Leg::Ride {
                    operator: Operator::Kmb,
                    route: "1".to_owned(),
                    variant: "test".to_owned(),
                    boarding_stop: stop(),
                    alighting_stop: stop(),
                    stops: 1,
                    estimated_minutes: minutes,
                    path: vec![point(22.3), point(22.31)],
                }],
                estimated_minutes: minutes,
            },
            adjusts: vec![],
        };
        // A full picker plus a walk that beats everything: every transit
        // choice must survive, the walk joins on top.
        let origin = Coordinates {
            lat: 22.3193,
            lon: 114.1694,
        };
        let destination = Coordinates {
            lat: 22.3225,
            lon: 114.1715,
        };
        let handed = vec![
            option(10.0),
            option(11.0),
            option(12.0),
            option(13.0),
            option(14.0),
            option(15.0),
        ];
        let planned = with_walk_option(handed, origin, destination, false).await;
        let transit = planned
            .iter()
            .filter(|option| {
                option
                    .itinerary
                    .legs
                    .iter()
                    .any(|leg| matches!(leg, Leg::Ride { .. }))
            })
            .count();
        assert_eq!(transit, 6, "all six transit options survive the walk card");
        assert!(
            planned.iter().any(|option| {
                option
                    .itinerary
                    .legs
                    .iter()
                    .all(|leg| matches!(leg, Leg::Walk { .. }))
            }),
            "the walk-only card is present"
        );
    }

    #[test]
    fn internal_planner_offers_ferry_cross_harbour() {
        // Star Ferry Pier (TST) to Tamar: the harbour crossing should surface
        // a ferry ride among the internal engine's options.
        let data = journey().expect("journey graph");
        let tst = Coordinates {
            lat: 22.2938,
            lon: 114.1685,
        };
        let tamar = Coordinates {
            lat: 22.2810,
            lon: 114.1656,
        };
        let itineraries = data.graph.plan(tst, tamar);
        for itinerary in &itineraries {
            let modes: Vec<String> = itinerary
                .legs
                .iter()
                .map(|leg| match leg {
                    Leg::Ride { operator, route, .. } => format!("{operator:?}:{route}"),
                    Leg::Walk { .. } => "walk".to_owned(),
                })
                .collect();
            println!("{:.0} min {:?}", itinerary.estimated_minutes, modes);
        }
        assert!(
            itineraries.iter().any(|itinerary| itinerary.legs.iter().any(
                |leg| matches!(leg, Leg::Ride { operator: Operator::Ferry, .. })
            )),
            "internal planner must offer a ferry option for the harbour crossing"
        );
    }

    #[test]
    fn leg_catalog_route_resolves_direction_from_stop_order() {
        // KMB 1 outbound (往竹園邨): its first and last published stops
        // must resolve to direction "O", service type "1".
        let outbound: Vec<&catalog::Stop> =
            catalog::route_stops(catalog::Operator::Kmb, "1", "O", "1")
                .unwrap()
                .map(|(_, stop)| stop)
                .collect();
        let row = leg_catalog_route(
            catalog::Operator::Kmb,
            "1",
            &outbound.first().unwrap().id,
            &outbound.last().unwrap().id,
            outbound.len() - 1,
        )
        .unwrap();
        assert_eq!(row.route.direction, "O");
        assert_eq!(row.route.service_type(), "1");
        assert!(!row.boarding_pass_ambiguous);
        // The same pair reversed can never claim the outbound direction.
        assert_ne!(
            leg_catalog_route(
                catalog::Operator::Kmb,
                "1",
                &outbound.last().unwrap().id,
                &outbound.first().unwrap().id,
                outbound.len() - 1,
            )
            .map(|m| m.route.direction.as_str()),
            Some("O")
        );

        // GMB HKI-1 direction 1 (catalog route_id 2006408).
        let gmb_stops: Vec<&catalog::Stop> =
            catalog::route_stops(catalog::Operator::Gmb, "2006408", "1", "")
                .unwrap()
                .map(|(_, stop)| stop)
                .collect();
        let gmb_row = leg_catalog_route(
            catalog::Operator::Gmb,
            "HKI-1",
            &gmb_stops.first().unwrap().id,
            &gmb_stops.last().unwrap().id,
            gmb_stops.len() - 1,
        )
        .unwrap();
        assert_eq!(gmb_row.route.id, "2006408");
        assert_eq!(gmb_row.route.direction, "1");

        // A leg boarding at a stop the direction already visited earlier in
        // its loop is flagged: its live wait could be for the other pass.
        if let Some(repeat) = gmb_stops.iter().enumerate().find_map(|(i, stop)| {
            gmb_stops[..i]
                .iter()
                .any(|earlier| earlier.id == stop.id)
                .then_some(i)
        }) {
            let span = gmb_stops.len() - 1 - repeat;
            let m = leg_catalog_route(
                catalog::Operator::Gmb,
                "HKI-1",
                &gmb_stops[repeat].id,
                &gmb_stops.last().unwrap().id,
                span,
            );
            if let Some(m) = m {
                assert!(m.boarding_pass_ambiguous);
            }
        }
    }

    #[test]
    fn pedroute_parses_altitude_and_preserves_separate_parts() {
        // Real PedRoute points are [lon, lat, z] — the decoder must accept
        // variable ordinates, keep disconnected parts separate and drop a
        // malformed part whole.
        let value = serde_json::json!({
            "directions": [{
                "summary": { "totalTime": 8.43, "totalLength": 505.79 }
            }],
            "routes": {
                "features": [{
                    "geometry": {
                        "paths": [
                            [
                                [114.1578, 22.2870, 15.2],
                                [114.1580, 22.2866, 15.0, 0],
                                [114.1590, 22.2860],
                            ],
                            [
                                [114.1600, 22.2855, 13.1],
                                [114.1618, 22.2849, 12.9],
                            ],
                            // One truncated point invalidates its whole part.
                            [[114.0], [114.0001, 22.2]],
                            // Out-of-range coordinates also drop a part.
                            [[999.0, 999.0], [114.1, 22.3]],
                        ]
                    }
                }]
            }
        });
        let result = parse_pedroute(value).unwrap();
        assert_eq!(result.minutes, 8.43);
        assert_eq!(result.metres, 505.79);
        let parts = result.path.unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].len(), 3);
        assert_eq!(parts[1].len(), 2);
        assert_eq!(
            parts[0][0],
            Coordinates {
                lat: 22.2870,
                lon: 114.1578,
            }
        );
        assert_eq!(
            parts[1][1],
            Coordinates {
                lat: 22.2849,
                lon: 114.1618,
            }
        );
    }

    #[test]
    fn pedroute_keeps_summary_without_valid_geometry() {
        for routes in [
            // Whole routes block malformed.
            serde_json::json!({ "features": [{ "geometry": { "paths": "oops" } }] }),
            // Every part collapsed below two points.
            serde_json::json!({ "features": [{ "geometry": { "paths": [[[114.1, 22.3]]] } }] }),
        ] {
            let value = serde_json::json!({
                "directions": [{ "summary": { "totalTime": 8.43, "totalLength": 505.79 } }],
                "routes": routes,
            });
            let result = parse_pedroute(value).unwrap();
            assert_eq!(result.minutes, 8.43);
            assert_eq!(result.metres, 505.79);
            assert!(result.path.is_none());
        }
        // Missing `routes` behaves the same.
        let value = serde_json::json!({
            "directions": [{ "summary": { "totalTime": 8.43, "totalLength": 505.79 } }],
        });
        let result = parse_pedroute(value).unwrap();
        assert_eq!(result.minutes, 8.43);
        assert!(result.path.is_none());
    }

    #[test]
    fn pedroute_steps_keep_chinese_instructions_and_maneuvers() {
        let value = serde_json::json!({
            "directions": [{
                "summary": { "totalTime": 12.5, "totalLength": 780.0 },
                "features": [
                    { "attributes": { "length": 0.0, "time": 0.0, "text": "由 Location 1 出發", "maneuverType": "esriDMTDepart" } },
                    { "attributes": { "length": 320.5, "time": 5.1, "text": "左轉，然後沿 天橋 行走", "maneuverType": "esriDMTTurnLeft" } },
                    { "attributes": { "length": 40.0, "time": 0.7, "text": "搭乘電梯", "maneuverType": "" } },
                    { "attributes": { "length": 419.5, "time": 6.7, "text": "到達 Location 2", "maneuverType": "esriDMTStop" } },
                    // One malformed step must not cost the others.
                    { "attributes": { "length": "oops" } },
                ]
            }],
            "routes": {
                "features": [{ "geometry": { "paths": [[[114.17, 22.30], [114.18, 22.31]]] } }]
            }
        });
        let result = parse_pedroute(value).unwrap();
        assert_eq!(result.minutes, 12.5);
        assert_eq!(result.metres, 780.0);
        let steps = result.steps;
        assert_eq!(steps.len(), 4);
        // PedRoute's placeholder stop names become the Chinese endpoints.
        assert_eq!(steps[0].text, "由 起點 出發");
        assert_eq!(steps[0].maneuver, "esriDMTDepart");
        assert_eq!(steps[1].text, "左轉，然後沿 天橋 行走");
        assert_eq!(steps[1].maneuver, "esriDMTTurnLeft");
        assert_eq!(steps[1].metres, 320.5);
        assert_eq!(steps[1].minutes, 5.1);
        // Lifts carry no maneuver type and must survive the empty string.
        assert_eq!(steps[2].text, "搭乘電梯");
        assert_eq!(steps[2].maneuver, "");
        assert_eq!(steps[3].text, "到達 目的地");
        assert_eq!(steps[3].maneuver, "esriDMTStop");
    }

    #[test]
    fn pedroute_steps_missing_when_directions_absent() {
        let routes = serde_json::json!({
            "features": [{ "geometry": { "paths": [[[114.17, 22.30], [114.18, 22.31]]] } }]
        });
        for value in [
            // No `directions` block at all.
            serde_json::json!({ "routes": routes }),
            // `directions` present but unusable.
            serde_json::json!({ "directions": "oops", "routes": routes }),
            serde_json::json!({
                "directions": [{ "summary": { "totalTime": 1.0, "totalLength": 1.0 }, "features": "oops" }],
                "routes": routes,
            }),
        ] {
            let result = parse_pedroute(value).unwrap();
            assert!(result.path.is_some());
            assert!(result.steps.is_empty());
            // The real walk shape survives: length and a 75 m/min estimate.
            assert!((result.metres - 1516.0).abs() < 5.0);
            assert!((result.minutes - result.metres / 75.0).abs() < 0.01);
        }
        // Neither block usable — there is nothing left to draw.
        assert!(parse_pedroute(serde_json::json!({})).is_none());
    }

    #[test]
    fn walk_progress_projects_along_and_splits_cleanly() {
        // L-shaped walk: ~1030 m east, then ~1112 m north.
        let path = [
            Coordinates {
                lat: 22.30,
                lon: 114.17,
            },
            Coordinates {
                lat: 22.30,
                lon: 114.18,
            },
            Coordinates {
                lat: 22.31,
                lon: 114.18,
            },
        ];
        let east = walk_path_length(&path[..2]);
        let north = walk_path_length(&path[1..]);

        // Halfway along the eastbound leg, a few metres off the line.
        let progress = walk_progress(
            &path,
            Coordinates {
                lat: 22.3001,
                lon: 114.175,
            },
        )
        .unwrap();
        assert!((progress.along_metres - east / 2.0).abs() < 2.0);
        assert!((progress.offset_metres - 11.1).abs() < 1.0);
        assert!((progress.bearing_deg - 90.0).abs() < 1.0);
        assert_eq!(progress.segment_index, 0);
        let (done, todo) = split_walk_path(&path, &progress);
        assert_eq!(done.len(), 2);
        assert_eq!(done[1], progress.projected);
        assert_eq!(todo[0], progress.projected);
        assert_eq!(todo.len(), 3);

        // On the northbound leg the bearing flips to due north.
        let progress = walk_progress(
            &path,
            Coordinates {
                lat: 22.305,
                lon: 114.18,
            },
        )
        .unwrap();
        assert!((progress.along_metres - (east + north / 2.0)).abs() < 2.0);
        assert!(progress.offset_metres < 0.5);
        assert!(progress.bearing_deg < 1.0 || progress.bearing_deg > 359.0);
        assert_eq!(progress.segment_index, 1);
        let (done, todo) = split_walk_path(&path, &progress);
        assert_eq!(done.len(), 3);
        assert_eq!(todo.len(), 2);
        assert_eq!(done.last(), todo.first());

        // Standing on the start point leaves nothing walked to draw.
        let start = walk_progress(&path, path[0]).unwrap();
        assert!(split_walk_path(&path, &start).0.is_empty());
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

    /// Prototype of the bundled loader: everything the offline planner needs
    /// is already in `data/` (catalog stop sequences + rail CSVs). Prints real
    /// itineraries — run with `--nocapture` to inspect them.
    #[allow(dead_code)]
    fn bundled_network() -> Network {
        use super::super::catalog;
        let mut network = load_rail().unwrap();
        let mut stops = HashMap::new();
        for route in catalog::routes() {
            // Night and limited-time services should not be offered all day:
            // N-prefixed buses/minibuses, names marked 通宵 (e.g. GMB 66S runs
            // overnight but is not flagged special), and special-flag rows.
            if route.number().starts_with('N')
                || route.special
                || route.origin.contains("通宵")
                || route.destination.contains("通宵")
            {
                continue;
            }
            let operator = match route.operator {
                catalog::Operator::Kmb => Operator::Kmb,
                catalog::Operator::Ctb => Operator::Citybus,
                catalog::Operator::Gmb => Operator::Gmb,
            };
            let Some(rows) = catalog::route_stops(
                route.operator,
                &route.id,
                &route.direction,
                route.service_type(),
            ) else {
                continue;
            };
            let stop_ids: Vec<String> = rows
                .map(|(_, stop)| {
                    stops
                        .entry((operator, stop.id.clone()))
                        .or_insert_with(|| Stop {
                            operator,
                            id: stop.id.clone(),
                            name_tc: stop.name_tc.clone(),
                            name_en: stop.name_en.clone(),
                            coordinates: Coordinates {
                                lat: stop.lat,
                                lon: stop.lon,
                            },
                        });
                    stop.id.clone()
                })
                .collect();
            if stop_ids.len() >= 2 {
                network.routes.push(RoutePattern {
                    operator,
                    route: route.number().to_owned(),
                    variant: format!("{}/{}/{}", route.id, route.direction, route.service_type()),
                    stop_ids,
                });
            }
        }
        network.stops.extend(stops.into_values());
        add_tram(&mut network);
        network
    }

    #[test]
    fn boarding_offset_moves_intermediate_departures_forward() {
        let (index, _) = pack()
            .network()
            .routes
            .iter()
            .enumerate()
            .find(|(index, pattern)| {
                pattern.operator == Operator::Kmb
                    && pattern.stop_ids.len() > 2
                    && pack().segments()[*index].iter().take(2).all(|s| *s > 0)
            })
            .expect("KMB pattern with segment times");
        let expected = (u32::from(pack().segments()[index][0])
            + u32::from(pack().segments()[index][1]))
        .div_ceil(60) as u16;
        assert_eq!(segment_offset_minutes(index, 2), Some(expected));
        assert_eq!(segment_offset_minutes(index, 0), Some(0));
    }

    #[test]
    fn departure_stop_index_uses_the_matching_loop_pass() {
        let pattern = RoutePattern {
            operator: Operator::Kmb,
            route: "1".to_owned(),
            variant: "test".to_owned(),
            stop_ids: ["KMB-A", "KMB-B", "KMB-A", "KMB-C"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        };
        let stop = |id: &str| Stop {
            operator: Operator::Kmb,
            id: id.to_owned(),
            name_tc: String::new(),
            name_en: String::new(),
            coordinates: point(22.3),
        };
        assert_eq!(
            departure_stop_index(&pattern, &stop("KMB-A"), &stop("KMB-C"), 1),
            Some(2)
        );
        assert_eq!(
            departure_stop_index(&pattern, &stop("KMB-A"), &stop("KMB-B"), 1),
            Some(0)
        );
    }

    #[test]
    fn boarding_offset_hides_unknown_intermediate_times() {
        let Some((index, stop_index)) =
            pack()
                .network()
                .routes
                .iter()
                .enumerate()
                .find_map(|(index, pattern)| {
                    let stop_index = (2..pattern.stop_ids.len()).find(|stop_index| {
                        pack().segments()[index]
                            .iter()
                            .take(*stop_index)
                            .any(|seconds| *seconds == 0)
                    })?;
                    Some((index, stop_index))
                })
        else {
            return;
        };
        assert_eq!(segment_offset_minutes(index, stop_index), None);
    }

    #[test]
    fn departure_stop_index_prefers_the_exact_pair_over_a_nearby_tie() {
        let Some((target, nearby)) = joined().stops.iter().find_map(|target| {
            nearest_stops(target.coordinates, 200.0, 8)
                .into_iter()
                .find(|(nearby, _)| nearby.operator == target.operator && nearby.id != target.id)
                .map(|(nearby, _)| (target.clone(), nearby))
        }) else {
            return;
        };
        let pattern = RoutePattern {
            operator: target.operator,
            route: "1".to_owned(),
            variant: "test".to_owned(),
            stop_ids: vec![
                nearby.id.clone(),
                "KMB-C".to_owned(),
                target.id.clone(),
                "KMB-C".to_owned(),
            ],
        };
        let alighting = Stop {
            operator: target.operator,
            id: "KMB-C".to_owned(),
            name_tc: String::new(),
            name_en: String::new(),
            coordinates: point(22.3),
        };
        assert_eq!(
            departure_stop_index(&pattern, &target, &alighting, 1),
            Some(2)
        );
    }

    #[test]
    fn corrected_earliest_propagates_scheduled_transfer_delay() {
        let stop = |id: &str| {
            Arc::new(Stop {
                operator: Operator::Kmb,
                id: id.to_owned(),
                name_tc: String::new(),
                name_en: String::new(),
                coordinates: point(22.3),
            })
        };
        let leg = |id: &str| Leg::Ride {
            operator: Operator::Kmb,
            route: "1".to_owned(),
            variant: "test".to_owned(),
            boarding_stop: stop(id),
            alighting_stop: stop("end"),
            stops: 1,
            estimated_minutes: 10.0,
            path: vec![point(22.3), point(22.31)],
        };
        let itinerary = Itinerary {
            legs: vec![leg("a"), leg("b"), leg("c")],
            estimated_minutes: 30.0,
        };
        let now = chrono::Utc::now();
        let at = |minutes: i64| now + chrono::Duration::minutes(minutes);
        let ride_timings = vec![
            Some(TransitousRideTiming {
                arrival: at(0),
                wait_minutes: 5.0,
                departure: at(5),
            }),
            Some(TransitousRideTiming {
                arrival: at(20),
                wait_minutes: 10.0,
                departure: at(30),
            }),
            Some(TransitousRideTiming {
                arrival: at(40),
                wait_minutes: 10.0,
                departure: at(50),
            }),
        ];
        let walk_deltas = vec![0.0; itinerary.legs.len()];
        let timed = |minutes: i64, source| {
            Some(TimedWait {
                wait: WaitEstimate {
                    minutes: minutes as f64,
                    source,
                },
                departure: at(minutes),
            })
        };
        let delayed_first = timed(10, WaitSource::Live);
        let without_connection = vec![delayed_first, None, None];
        let with_connection = vec![delayed_first, timed(35, WaitSource::Scheduled), None];
        let without = transitous_corrected_earliest(
            &itinerary,
            &ride_timings,
            &walk_deltas,
            &without_connection,
        );
        let with = transitous_corrected_earliest(
            &itinerary,
            &ride_timings,
            &walk_deltas,
            &with_connection,
        );
        let downstream_shift =
            (*with[2].as_ref().unwrap() - *without[2].as_ref().unwrap()).num_seconds();
        assert!(
            downstream_shift > 240,
            "scheduled replacement departure should shift later legs, got {downstream_shift}s"
        );
    }

    #[test]
    fn transitous_adjusted_minutes_does_not_double_count_upstream_delay() {
        let stop = |id: &str| {
            Arc::new(Stop {
                operator: Operator::Kmb,
                id: id.to_owned(),
                name_tc: String::new(),
                name_en: String::new(),
                coordinates: point(22.3),
            })
        };
        let leg = |id: &str, wait: f32| Leg::Ride {
            operator: Operator::Kmb,
            route: "1".to_owned(),
            variant: "test".to_owned(),
            boarding_stop: stop(id),
            alighting_stop: stop("end"),
            stops: 1,
            // Ten minutes in the vehicle plus the static wait.
            estimated_minutes: 10.0 + wait,
            path: vec![point(22.3), point(22.31)],
        };
        let itinerary = Itinerary {
            legs: vec![leg("a", 5.0), leg("b", 0.0)],
            estimated_minutes: 30.0,
        };
        let requested_at = chrono::Utc::now();
        let at = |minutes: i64| requested_at + chrono::Duration::minutes(minutes);
        let ride_timings = vec![
            Some(TransitousRideTiming {
                arrival: at(5),
                wait_minutes: 5.0,
                departure: at(10),
            }),
            Some(TransitousRideTiming {
                arrival: at(20),
                wait_minutes: 0.0,
                departure: at(20),
            }),
        ];
        let timed = |minutes: i64, source| {
            Some(TimedWait {
                wait: WaitEstimate {
                    minutes: minutes as f64,
                    source,
                },
                departure: at(minutes),
            })
        };
        let waits = vec![
            timed(15, WaitSource::Live),
            timed(30, WaitSource::Scheduled),
        ];
        let baseline = transitous_adjusted_minutes(
            &itinerary,
            &ride_timings,
            &[0.0, 0.0],
            &[None, None],
            requested_at,
        );
        assert!(
            (baseline - 30.0).abs() < 0.2,
            "uncorrected chain should preserve the static journey time: {baseline}"
        );
        let adjusted = transitous_adjusted_minutes(
            &itinerary,
            &ride_timings,
            &[0.0, 0.0],
            &waits,
            requested_at,
        );
        assert!(
            (adjusted - 40.0).abs() < 0.2,
            "upstream delay must not be added again to the replacement transfer: {adjusted}"
        );
    }

    #[test]
    fn transitous_adjusted_minutes_uses_absolute_departure_time() {
        let stop = |id: &str| {
            Arc::new(Stop {
                operator: Operator::Kmb,
                id: id.to_owned(),
                name_tc: String::new(),
                name_en: String::new(),
                coordinates: point(22.3),
            })
        };
        let itinerary = Itinerary {
            legs: vec![Leg::Ride {
                operator: Operator::Kmb,
                route: "1".to_owned(),
                variant: "test".to_owned(),
                boarding_stop: stop("a"),
                alighting_stop: stop("b"),
                stops: 1,
                estimated_minutes: 15.0,
                path: vec![point(22.3), point(22.31)],
            }],
            estimated_minutes: 20.0,
        };
        let requested_at = chrono::Utc::now();
        let at = |minutes: i64| requested_at + chrono::Duration::minutes(minutes);
        let ride_timings = vec![Some(TransitousRideTiming {
            arrival: at(5),
            wait_minutes: 5.0,
            departure: at(10),
        })];
        // The wait was measured before a slow sibling lookup completed. Its
        // minute value is stale by then, but the absolute departure is not.
        let waits = vec![Some(TimedWait {
            wait: WaitEstimate {
                minutes: 30.0,
                source: WaitSource::Live,
            },
            departure: at(15),
        })];
        let adjusted =
            transitous_adjusted_minutes(&itinerary, &ride_timings, &[0.0], &waits, requested_at);
        assert!(
            (adjusted - 25.0).abs() < 0.2,
            "ranking must use the selected absolute departure, not stale minutes: {adjusted}"
        );
    }

    #[test]
    fn transitous_operator_ids_cover_light_rail_and_mtr_bus() {
        assert_eq!(
            transitous_operator(Some("LR"), Some("Light Rail"), "TRAM"),
            Some(Operator::LightRail)
        );
        assert_eq!(
            transitous_operator(Some("MTRB"), Some("MTR Bus"), "BUS"),
            Some(Operator::MtrBus)
        );
    }

    #[test]
    fn transitous_conversion_preserves_timetabled_transfer_wait() {
        let raw: super::super::transitous::PlanItinerary = serde_json::from_str(
            r#"{
              "startTime":"2026-11-30T07:35:00Z",
              "endTime":"2026-11-30T07:57:00Z",
              "legs":[
                {"mode":"WALK","duration":60,"startTime":"2026-11-30T07:35:00Z","endTime":"2026-11-30T07:36:00Z","from":{"name":"origin","lat":22.3193,"lon":114.1694},"to":{"name":"Mong Kok","stopId":"hk-Hong-Kong-Transit_MTR-PLATFORM-MOK-2","parentId":"hk-Hong-Kong-Transit_MTR-MOK","lat":22.3194,"lon":114.1693}},
                {"mode":"SUBWAY","duration":540,"startTime":"2026-11-30T07:36:00Z","endTime":"2026-11-30T07:45:00Z","routeShortName":"TWL","agencyId":"MTRR","routeId":"hk-Hong-Kong-Transit_MTRR-TWL","from":{"name":"Mong Kok","stopId":"hk-Hong-Kong-Transit_MTR-PLATFORM-MOK-2","parentId":"hk-Hong-Kong-Transit_MTR-MOK","lat":22.3194,"lon":114.1693},"to":{"name":"Admiralty","stopId":"hk-Hong-Kong-Transit_MTR-PLATFORM-ADM-4","parentId":"hk-Hong-Kong-Transit_MTR-ADM","lat":22.2793,"lon":114.1655}},
                {"mode":"WALK","duration":120,"startTime":"2026-11-30T07:45:00Z","endTime":"2026-11-30T07:47:00Z","from":{"name":"Admiralty","stopId":"hk-Hong-Kong-Transit_MTR-PLATFORM-ADM-4","parentId":"hk-Hong-Kong-Transit_MTR-ADM","lat":22.2793,"lon":114.1655},"to":{"name":"Admiralty","stopId":"hk-Hong-Kong-Transit_MTR-PLATFORM-ADM-4","parentId":"hk-Hong-Kong-Transit_MTR-ADM","lat":22.2793,"lon":114.1655}},
                {"mode":"SUBWAY","duration":420,"startTime":"2026-11-30T07:50:00Z","endTime":"2026-11-30T07:57:00Z","routeShortName":"TWL","agencyId":"MTRR","routeId":"hk-Hong-Kong-Transit_MTRR-TWL","from":{"name":"Admiralty","stopId":"hk-Hong-Kong-Transit_MTR-PLATFORM-ADM-4","parentId":"hk-Hong-Kong-Transit_MTR-ADM","lat":22.2793,"lon":114.1655},"to":{"name":"Central","stopId":"hk-Hong-Kong-Transit_MTR-PLATFORM-CEN-2","parentId":"hk-Hong-Kong-Transit_MTR-CEN","lat":22.2819,"lon":114.1581}}
              ]
            }"#,
        )
        .unwrap();
        let (itinerary, waits) = convert_transitous_itinerary(
            raw,
            chrono::DateTime::parse_from_rfc3339("2026-11-30T07:35:00Z")
                .unwrap()
                .with_timezone(&chrono::Utc),
        )
        .unwrap();
        assert_eq!(itinerary.legs.len(), 4);
        assert_eq!(itinerary.estimated_minutes, 22.0);
        let wait_minutes: Vec<_> = waits
            .iter()
            .map(|timing| timing.map(|timing| timing.wait_minutes))
            .collect();
        assert_eq!(wait_minutes, vec![None, Some(0.0), None, Some(3.0)]);
        let Leg::Ride {
            operator,
            route,
            variant,
            boarding_stop,
            ..
        } = &itinerary.legs[1]
        else {
            panic!("second leg is a ride");
        };
        assert_eq!(*operator, Operator::Mtr);
        assert_eq!(route, "TWL");
        // Rail patterns in the pack come from the bundled CSVs (the TD feed
        // no longer carries heavy rail), keyed by direction variant — the
        // important binding is that the cloud leg resolves onto a real pack
        // pattern so the stop ids align.
        assert!(
            pack().network()
                .routes
                .iter()
                .any(|pattern| pattern.operator == Operator::Mtr
                    && pattern.route == "TWL"
                    && pattern.variant == *variant),
            "cloud ride resolves to a pack TWL pattern: {variant}"
        );
        assert_eq!(boarding_stop.id, "MTR-MOK");
    }

    #[test]
    fn transitous_conversion_accepts_direct_walk() {
        let raw: super::super::transitous::PlanItinerary = serde_json::from_str(
            r#"{
              "startTime":"2026-11-30T07:35:00Z",
              "endTime":"2026-11-30T07:38:00Z",
              "legs":[{"mode":"WALK","duration":180,"startTime":"2026-11-30T07:35:00Z","endTime":"2026-11-30T07:38:00Z","from":{"name":"origin","lat":22.3193,"lon":114.1694},"to":{"name":"destination","lat":22.3200,"lon":114.1710}}]
            }"#,
        )
        .unwrap();
        let (itinerary, waits) = convert_transitous_itinerary(
            raw,
            chrono::DateTime::parse_from_rfc3339("2026-11-30T07:35:00Z")
                .unwrap()
                .with_timezone(&chrono::Utc),
        )
        .unwrap();
        assert_eq!(itinerary.legs.len(), 1);
        assert!(matches!(itinerary.legs[0], Leg::Walk { .. }));
        assert_eq!(itinerary.estimated_minutes, 3.0);
        assert_eq!(waits, vec![None]);
    }

    #[test]
    fn harbour_water_catches_cross_harbour_pairs_only() {
        let pt = |lat: f64, lon: f64| Coordinates { lat, lon };
        let tst = pt(22.2937, 114.1686);
        // No pedestrian crossing exists across the harbour, however short.
        for destination in [
            pt(22.2864, 114.1583), // Central Star Ferry pier
            pt(22.2810, 114.1655), // Tamar
            pt(22.2800, 114.1720), // Wan Chai
        ] {
            assert!(
                crosses_harbour_water(tst, destination),
                "TST to {destination:?} crosses the harbour"
            );
        }
        // The western harbour and Lei Yue Mun channel are just as uncrossable.
        for (from, to) in [
            (pt(22.2835, 114.1350), pt(22.3020, 114.1550)), // HKU to West Kowloon
            (pt(22.2815, 114.1280), tst),                   // Kennedy Town to TST
            (pt(22.2850, 114.2220), pt(22.2970, 114.2370)), // Sai Wan Ho to Yau Tong
            (pt(22.2910, 114.2000), pt(22.3100, 114.2250)), // North Point to Kwun Tong
            (pt(22.2940, 114.1995), pt(22.3000, 114.1870)), // North Point pier to Hung Hom pier
            (pt(22.2896, 114.1435), pt(22.3035, 114.1545)), // Sun Yat Sen Park to West Kowloon
            (pt(22.2794, 114.2289), pt(22.3050, 114.2600)), // Shau Kei Wan to Tseung Kwan O
            (pt(22.2877, 114.1525), pt(22.3048, 114.1614)), // Macao Ferry Terminal to Kowloon Station
            (pt(22.2868, 114.1585), pt(22.3193, 114.1694)), // Central Star Ferry waterfront to Mong Kok
            (pt(22.2805, 114.1835), pt(22.3125, 114.1700)), // Causeway Bay to Yau Ma Tei
            (pt(22.2879, 114.2126), pt(22.2880, 114.2370)), // Quarry Bay to Yau Tong
        ] {
            assert!(
                crosses_harbour_water(from, to),
                "{from:?} to {to:?} crosses unwalkable water"
            );
        }
        // Land-side trips must never be suppressed — including walks along
        // the island north shore, where the water bulges close, and the
        // villages squeezed against the Lei Yue Mun channel mouth.
        for (from, to) in [
            (pt(22.3193, 114.1694), pt(22.3380, 114.1750)), // Mong Kok to Cornwall St
            (tst, pt(22.3030, 114.1820)),                   // TST to Hung Hom
            (pt(22.2815, 114.1580), pt(22.2790, 114.1720)), // Central to Wan Chai
            (pt(22.2910, 114.2000), pt(22.2880, 114.2120)), // North Point to Quarry Bay
            (pt(22.2915, 114.1980), pt(22.2895, 114.2100)), // island shore promenade
            (pt(22.2880, 114.2385), pt(22.2895, 114.2410)), // within Sam Ka Tsuen
            (pt(22.2896, 114.1435), pt(22.2883, 114.1470)), // Sun Yat Sen promenade
            (pt(22.2880, 114.2370), pt(22.3100, 114.2250)), // Yau Tong to Kwun Tong
            (pt(22.2880, 114.2370), pt(22.2995, 114.2320)), // Yau Tong to Lam Tin
            (pt(22.3030, 114.1825), pt(22.3010, 114.1900)), // Hung Hom promenade
            (pt(22.2949, 114.1744), pt(22.3045, 114.1546)), // K11 Musea to Palace Museum
            (pt(22.2940, 114.1730), pt(22.3045, 114.1546)), // K11 west door to Palace Museum
        ] {
            assert!(
                !crosses_harbour_water(from, to),
                "{from:?} to {to:?} stays on land"
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn offline_walk_synthesis_respects_the_harbour_end_to_end() {
        let walk_only = |option: &JourneyOption| {
            option
                .itinerary
                .legs
                .iter()
                .all(|leg| matches!(leg, Leg::Walk { .. }))
        };
        // Genuine crossings: the full offline pipeline must not offer a walk.
        for (origin, destination, label) in [
            (
                Coordinates {
                    lat: 22.2794,
                    lon: 114.2289,
                },
                Coordinates {
                    lat: 22.3050,
                    lon: 114.2600,
                },
                "Shau Kei Wan to Tseung Kwan O",
            ),
            (
                Coordinates {
                    lat: 22.2940,
                    lon: 114.1995,
                },
                Coordinates {
                    lat: 22.3000,
                    lon: 114.1870,
                },
                "North Point pier to Hung Hom pier",
            ),
            (
                Coordinates {
                    lat: 22.2877,
                    lon: 114.1525,
                },
                Coordinates {
                    lat: 22.3048,
                    lon: 114.1614,
                },
                "Macao Ferry Terminal to Kowloon Station",
            ),
        ] {
            let options = plan(origin, destination, false).await;
            assert!(
                !options.iter().any(walk_only),
                "{label}: offline planner must not offer a harbour walk"
            );
        }
        // Positive control: a short land-side hop keeps its walk card.
        let options = plan(
            Coordinates {
                lat: 22.3193,
                lon: 114.1694,
            },
            Coordinates {
                lat: 22.3225,
                lon: 114.1715,
            },
            false,
        )
        .await;
        assert!(
            options.iter().any(walk_only),
            "Mong Kok short hop: offline planner must offer the walk"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "live Transitous/PedRoute/operator-ETA smoke test"]
    async fn transitous_cloud_plans_mong_kok_to_causeway_bay() {
        let options = plan(
            Coordinates {
                lat: 22.3193,
                lon: 114.1694,
            },
            Coordinates {
                lat: 22.2801,
                lon: 114.1821,
            },
            true,
        )
        .await;
        assert!(!options.is_empty());
        let best = &options[0];
        eprintln!(
            "best {:.1} min static -> {:.1} adjusted, {} legs",
            best.itinerary.estimated_minutes,
            best.adjusted_minutes,
            best.itinerary.legs.len()
        );
        for (leg, adjust) in best.itinerary.legs.iter().zip(&best.adjusts) {
            match leg {
                Leg::Walk {
                    estimated_minutes,
                    ..
                } => eprintln!(
                    "walk static={estimated_minutes:.1} delta={:.1} real={:?}",
                    adjust.delta_minutes, adjust.walk_minutes
                ),
                Leg::Ride {
                    route,
                    variant,
                    estimated_minutes,
                    ..
                } => eprintln!(
                    "ride {route} variant={variant} static={estimated_minutes:.1} delta={:.1} wait={:?}",
                    adjust.delta_minutes, adjust.wait
                ),
            }
        }
        assert!(best
            .itinerary
            .legs
            .iter()
            .any(|leg| matches!(leg, Leg::Ride { .. })));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn bundled_catalog_plans_chuk_yuen_to_heep_woh() {
        demo(
            // 竹園北邨桃園樓 → 蒲崗村道（中華基督教會協和書院）
            Coordinates {
                lat: 22.3459,
                lon: 114.1935,
            },
            Coordinates {
                lat: 22.3468,
                lon: 114.2047,
            },
        )
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn bundled_catalog_plans_chuk_yuen_to_scout_centennial() {
        demo(
            // 竹園北邨桃園樓 → 灣仔日善街23號（香港童軍百周年紀念大樓）
            Coordinates {
                lat: 22.3459,
                lon: 114.1935,
            },
            Coordinates {
                lat: 22.2774,
                lon: 114.1795,
            },
        )
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn offline_privacy_mode_uses_static_adjustments() {
        let options = plan_offline(
            Coordinates {
                lat: 22.3459,
                lon: 114.1935,
            },
            Coordinates {
                lat: 22.2774,
                lon: 114.1795,
            },
            false,
        )
        .await;
        assert!(!options.is_empty());
        for option in &options {
            assert_eq!(option.adjusted_minutes, option.itinerary.estimated_minutes);
            assert_eq!(option.adjusts.len(), option.itinerary.legs.len());
            assert!(option.adjusts.iter().all(|adjust| adjust.wait.is_none()
                && adjust.walk_minutes.is_none()
                && adjust.walk_path.is_none()));
        }
    }

    async fn demo(origin: Coordinates, destination: Coordinates) {
        eprintln!(
            "pack: {} stops, {} patterns, {} headways",
            pack().network().stops.len(),
            pack().network().routes.len(),
            pack().headways().len()
        );
        let options = plan_offline(origin, destination, true).await;
        assert!(!options.is_empty());
        for (shown, option) in options.iter().enumerate() {
            eprintln!(
                "=== itinerary {}: {:.1} min static -> {:.1} min live+walk ===",
                shown + 1,
                option.itinerary.estimated_minutes,
                option.adjusted_minutes
            );
            for (leg_index, leg) in option.itinerary.legs.iter().enumerate() {
                match leg {
                    Leg::Walk {
                        from,
                        to,
                        estimated_minutes,
                    } => eprintln!(
                        "  walk {estimated_minutes:.1} min -> {}  ({:.4},{:.4}) -> ({:.4},{:.4})",
                        option.adjusts[leg_index]
                            .walk_minutes
                            .map(|m| format!("{m:.1} min PedRoute"))
                            .unwrap_or_else(|| "static".to_owned()),
                        from.lat,
                        from.lon,
                        to.lat,
                        to.lon
                    ),
                    Leg::Ride {
                        operator,
                        route,
                        variant,
                        boarding_stop,
                        alighting_stop,
                        stops,
                        estimated_minutes,
                        path,
                    } => {
                        eprintln!(
                            "  {operator:?} {route} [{variant}] {stops} stops {estimated_minutes:.1} min  {} -> {}  ({} path pts, wait {}, deps {:?})",
                            boarding_stop.name_tc,
                            alighting_stop.name_tc,
                            path.len(),
                            option.adjusts[leg_index]
                                .wait
                                .map(|wait| format!(
                                    "{:.1} min {}",
                                    wait.minutes,
                                    match wait.source {
                                        WaitSource::Live => "live",
                                        WaitSource::Scheduled => "sched",
                                    }
                                ))
                                .unwrap_or_else(|| "static".to_owned()),
                            departures_for_leg(variant, boarding_stop, alighting_stop, *stops, 3),
                        );
                        assert_eq!(path.len(), stops + 1);
                    }
                }
            }
        }
    }
    #[test]
    fn transitous_tst_tsw_subway_itineraries_convert() {
        let raw: super::super::transitous::PlanResponse =
            serde_json::from_str(include_str!("fixtures/transitous_tst_tsw.json")).unwrap();
        let requested_at = chrono::Utc::now();
        for (index, itin) in raw.itineraries.iter().enumerate() {
            let modes: Vec<&str> = itin.legs.iter().map(|l| l.mode.as_str()).collect();
            let converted = convert_transitous_itinerary(itin.clone(), requested_at);
            eprintln!("itin{index} modes={modes:?} converted={}", converted.is_some());
        }
    }

}


