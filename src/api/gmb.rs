use serde::{Deserialize, Serialize};

use super::{get_json, get_route_json};

const BASE: &str = "https://data.etagmb.gov.hk";

#[derive(Debug, Deserialize)]
struct RouteListResponse {
    data: RouteList,
}

#[derive(Debug, Deserialize)]
struct RouteList {
    routes: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RouteResponse {
    data: Vec<RouteRecord>,
}

#[derive(Debug, Deserialize)]
struct RouteRecord {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    route_id: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    route_code: String,
    #[serde(default)]
    description_tc: String,
    #[serde(default)]
    directions: Vec<Direction>,
}

#[derive(Debug, Deserialize)]
struct RouteStopsResponse {
    data: RouteStopsData,
}

#[derive(Debug, Deserialize)]
struct RouteStopsData {
    route_stops: Vec<Stop>,
}

#[derive(Debug, Deserialize)]
struct EtaResponse {
    data: EtaData,
}

#[derive(Debug, Deserialize)]
struct StopResponse {
    data: StopData,
}

#[derive(Debug, Deserialize)]
struct StopData {
    #[serde(default)]
    coordinates: Option<StopCoordinates>,
}

#[derive(Debug, Deserialize)]
struct StopCoordinates {
    #[serde(default)]
    wgs84: Option<Wgs84Coordinates>,
}

#[derive(Debug, Deserialize)]
struct Wgs84Coordinates {
    #[serde(default, deserialize_with = "super::deserialize_option_f64")]
    latitude: Option<f64>,
    #[serde(default, deserialize_with = "super::deserialize_option_f64")]
    longitude: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct EtaData {
    eta: Vec<Eta>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouteSummary {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_code: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_id: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub region: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Direction {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_seq: String,
    #[serde(default)]
    pub orig_tc: String,
    #[serde(default)]
    pub dest_tc: String,
    #[serde(default)]
    pub orig_en: String,
    #[serde(default)]
    pub dest_en: String,
    /// Published service windows — the fallback for routes the bundled
    /// timetable pack does not cover.
    #[serde(default)]
    pub headways: Vec<Headway>,
}

/// One published GMB service window: `start_time`–`end_time` (`HH:MM:SS`)
/// with a departure every `frequency` minutes on the enabled weekdays.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Headway {
    #[serde(default)]
    pub weekdays: Vec<bool>,
    #[serde(default)]
    pub public_holiday: bool,
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub end_time: String,
    #[serde(default)]
    pub frequency: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouteVariant {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_id: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub route_code: String,
    #[serde(default)]
    pub description_tc: String,
    #[serde(default)]
    pub directions: Vec<Direction>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Stop {
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub stop_seq: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    pub stop_id: String,
    #[serde(default)]
    pub name_tc: String,
    #[serde(default)]
    pub name_en: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Eta {
    #[serde(default, alias = "timestamp")]
    pub eta: Option<String>,
    #[serde(default)]
    pub eta_seq: Option<u32>,
    #[serde(default)]
    pub remarks_tc: Option<String>,
    #[serde(default)]
    pub remarks_en: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EstimatedVehicle {
    pub id: String,
    pub last_stop_id: String,
    pub next_stop_id: String,
    pub progress: f64,
    pub departure_time_from_last_stop: i64,
    pub predicted_arrival_at_next_stop: i64,
    pub last_seen_timestamp: i64,
}

/// Travel-time estimate for a segment where only the next stop reports an ETA.
const FALLBACK_SEGMENT_SECONDS: f64 = 120.0;

/// An earliest ETA further out than this is a timetable artifact rather than a
/// live prediction when a neighbouring stop still reports a near-term arrival.
const MAX_RELIABLE_ETA_SECONDS: i64 = 45 * 60;

/// How many segments upstream an ETA may be back-projected through before
/// the extrapolation is too stale to trust.
const MAX_BACKTRACK_SEGMENTS: usize = 6;

/// Two back-projected positions closer than this describe the same vehicle —
/// per-stop ETAs can't resolve vehicles bunched tighter than a segment.
const MIN_VEHICLE_SEPARATION_SEGMENTS: f64 = 1.0;

pub fn infer_vehicles(
    stops: &[(String, Vec<Eta>)],
    now: i64,
    previous: &[EstimatedVehicle],
    segment_metres: &[Option<f64>],
    segment_secs: &[Option<u32>],
) -> Vec<EstimatedVehicle> {
    let mut arrivals = stops
        .iter()
        .map(|(_, etas)| {
            etas.iter()
                .filter(|eta| {
                    ![eta.remarks_en.as_deref(), eta.remarks_tc.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|remark| {
                            let remark = remark.to_lowercase();
                            [
                                "scheduled",
                                "non-real",
                                "非實時",
                                "非实时",
                                "未開出",
                                "未开出",
                                "預定",
                                "原定",
                            ]
                            .iter()
                            .any(|word| remark.contains(word))
                        })
                })
                .filter_map(|eta| chrono::DateTime::parse_from_rfc3339(eta.eta.as_deref()?).ok())
                .map(|time| time.timestamp())
                .filter(|time| *time >= now)
                .min()
        })
        .collect::<Vec<_>>();
    drop_unreliable_arrivals(&mut arrivals, now);
    let mut claimed_ids = std::collections::HashSet::new();
    let mut vehicles = Vec::new();
    // One vehicle leaves a chain of ETAs at consecutive stops: its earliest
    // arrival at each downstream stop is that same vehicle's own schedule,
    // so consecutive earliest ETAs spaced by about a segment's travel time
    // are a single vehicle — not one vehicle per stop. Emit only at run
    // boundaries: a drop (a closer vehicle's arrival) or a gap far wider
    // than the travel time (the vehicle ahead isn't reported here, so this
    // earliest belongs to a following one). The boundary vehicle is then
    // back-projected through scheduled segment times to where it is now.
    let mut last_position = f64::NEG_INFINITY;
    let mut last_eta_stop: Option<usize> = None;
    for (j, arrival) in arrivals.iter().enumerate() {
        let Some(next) = *arrival else {
            continue;
        };
        let continues_previous = last_eta_stop.is_some_and(|previous| {
            let expected_gap = (previous..j)
                .map(|k| segment_seconds(&arrivals, segment_metres, segment_secs, k))
                .sum::<f64>();
            let tolerance = (expected_gap * 0.4).max(60.0);
            ((next - arrivals[previous].unwrap()) as f64 - expected_gap).abs() <= tolerance
        });
        last_eta_stop = Some(j);
        if j == 0 || continues_previous {
            continue;
        }
        let mut remaining = (next - now) as f64;
        let mut k = j;
        let mut backtracked = 0;
        while k > 0 && backtracked < MAX_BACKTRACK_SEGMENTS {
            let segment = segment_seconds(&arrivals, segment_metres, segment_secs, k - 1);
            if remaining < segment {
                break;
            }
            remaining -= segment;
            k -= 1;
            backtracked += 1;
        }
        let (progress, departure, arrival_at_next, position) = if k == 0 {
            // Still `remaining` seconds short of the terminus stop — render
            // it waiting there, easing in once its departure falls due.
            let segment = segment_seconds(&arrivals, segment_metres, segment_secs, 0);
            (0.0, now, now + remaining as i64 + segment as i64, -1.0)
        } else {
            let segment = segment_seconds(&arrivals, segment_metres, segment_secs, k - 1);
            let fraction = (1.0 - remaining / segment).clamp(0.0, 1.0);
            (
                eased_progress(segment - remaining, segment),
                now + remaining as i64 - segment as i64,
                now + remaining as i64,
                (k - 1) as f64 + fraction,
            )
        };
        // Per-stop ETAs can't resolve vehicles bunched tighter than a
        // segment: projections landing within a segment of the last kept
        // vehicle are the same vehicle seen through noisier data.
        if position < last_position + MIN_VEHICLE_SEPARATION_SEGMENTS {
            continue;
        }
        last_position = position;
        let (last_stop_id, next_stop_id) = if k == 0 {
            (stops[0].0.clone(), stops[1].0.clone())
        } else {
            (stops[k - 1].0.clone(), stops[k].0.clone())
        };
        // A vehicle still reporting the same stop pair with a near arrival is
        // the same bus seen again; one that was approaching this segment's
        // first stop and has since consumed that ETA has hopped a segment.
        // Keeping its id across polls lets markers follow the bus instead of
        // despawning and respawning one stop down the road.
        let id = previous
            .iter()
            .find(|vehicle| {
                !claimed_ids.contains(&vehicle.id)
                    && vehicle.last_stop_id == last_stop_id
                    && vehicle.next_stop_id == next_stop_id
                    && (vehicle.predicted_arrival_at_next_stop - arrival_at_next).abs() <= 90
            })
            .or_else(|| {
                previous.iter().find(|vehicle| {
                    !claimed_ids.contains(&vehicle.id)
                        && vehicle.next_stop_id == last_stop_id
                        && vehicle.predicted_arrival_at_next_stop <= now
                })
            })
            .map(|vehicle| vehicle.id.clone())
            .unwrap_or_else(|| format!("gmb-{}-{}", k.saturating_sub(1), arrival_at_next));
        claimed_ids.insert(id.clone());
        vehicles.push(EstimatedVehicle {
            id,
            last_stop_id,
            next_stop_id,
            progress,
            departure_time_from_last_stop: departure,
            predicted_arrival_at_next_stop: arrival_at_next,
            last_seen_timestamp: now,
        });
    }
    vehicles
}

/// A vehicle whose arrival is still pending is rendered approaching the
/// stop, never parked on it — the map-side advance (`advancedProgress`)
/// caps at the same value until the segment actually turns over.
const APPROACH_PROGRESS: f64 = 0.97;

/// Segment fraction covered `elapsed` seconds into a `segment_time`-second
/// trip, on the same accelerate–cruise–brake curve the tracker feed uses
/// (sine ease-in-out — within ~0.05 RMSE of its live `progress` stream,
/// versus ~0.1 for a constant-speed drift).
fn eased_progress(elapsed: f64, segment_time: f64) -> f64 {
    let fraction = (elapsed / segment_time).clamp(0.0, 1.0);
    ((1.0 - (std::f64::consts::PI * fraction).cos()) / 2.0).min(APPROACH_PROGRESS)
}

/// Travel-time estimate for a segment missing the previous stop's ETA. A
/// bundled GTFS scheduled runtime for this exact segment wins — the
/// timetable knows this stretch's speed better than a route-wide median.
/// Otherwise, when stop coordinates are known, explicit gaps elsewhere on
/// the route become a median pace (seconds per metre) scaled by this
/// segment's length — a long segment deserves a longer estimate than the
/// route median. Without coordinates, falls back to the flat median gap.
fn segment_seconds(
    arrivals: &[Option<i64>],
    segment_metres: &[Option<f64>],
    segment_secs: &[Option<u32>],
    index: usize,
) -> f64 {
    if let Some(seconds) = segment_secs.get(index).copied().flatten() {
        return f64::from(seconds);
    }
    let explicit_gap = |pair: &[Option<i64>]| match (pair[0], pair[1]) {
        (Some(previous), Some(next)) if previous > next => Some(previous - next),
        _ => None,
    };
    if let Some(metres) = segment_metres.get(index).copied().flatten() {
        let mut paces = arrivals
            .windows(2)
            .enumerate()
            .filter_map(|(gap, pair)| {
                let seconds = explicit_gap(pair)?;
                let metres = segment_metres.get(gap).copied().flatten()?;
                (metres > 0.0).then(|| seconds as f64 / metres)
            })
            .collect::<Vec<_>>();
        if !paces.is_empty() {
            paces.sort_unstable_by(f64::total_cmp);
            let middle = paces.len() / 2;
            let pace = if paces.len() % 2 == 0 {
                (paces[middle - 1] + paces[middle]) / 2.0
            } else {
                paces[middle]
            };
            return pace * metres;
        }
    }
    let mut gaps = arrivals
        .windows(2)
        .filter_map(explicit_gap)
        .collect::<Vec<_>>();
    if gaps.is_empty() {
        return FALLBACK_SEGMENT_SECONDS;
    }
    gaps.sort_unstable();
    let middle = gaps.len() / 2;
    if gaps.len() % 2 == 0 {
        (gaps[middle - 1] + gaps[middle]) as f64 / 2.0
    } else {
        gaps[middle] as f64
    }
}

/// Drops a stop's earliest ETA when it is implausibly far in the future while
/// an adjacent stop still reports a near-term arrival: such lone spikes are
/// timetable artifacts rather than evidence of a vehicle.
fn drop_unreliable_arrivals(arrivals: &mut [Option<i64>], now: i64) {
    let near_term =
        |arrival: Option<i64>| arrival.is_some_and(|time| time - now <= MAX_RELIABLE_ETA_SECONDS);
    for index in 0..arrivals.len() {
        let Some(arrival) = arrivals[index] else {
            continue;
        };
        if arrival - now <= MAX_RELIABLE_ETA_SECONDS {
            continue;
        }
        let has_near_term_neighbour = (index > 0 && near_term(arrivals[index - 1]))
            || (index + 1 < arrivals.len() && near_term(arrivals[index + 1]));
        if has_near_term_neighbour {
            arrivals[index] = None;
        }
    }
}

#[cfg(test)]
mod vehicle_tests {
    use super::*;

    fn eta(seconds: i64, remark: &str) -> Eta {
        serde_json::from_value(serde_json::json!({
            "timestamp": chrono::DateTime::from_timestamp(seconds, 0).unwrap().to_rfc3339(),
            "remarks_en": remark
        }))
        .unwrap()
    }

    #[test]
    fn infers_one_vehicle_at_eta_drop_and_advances_with_time() {
        let stops = vec![
            ("a".into(), vec![eta(400, ""), eta(500, "")]),
            ("b".into(), vec![eta(160, ""), eta(200, "")]),
            ("c".into(), vec![eta(220, "")]),
        ];
        let vehicles = infer_vehicles(&stops, 100, &[], &[], &[]);
        assert_eq!(vehicles.len(), 1);
        assert_eq!(vehicles[0].last_stop_id, "a");
        assert_eq!(vehicles[0].next_stop_id, "b");
        // elapsed=180 of a 240s segment → sine(0.75) = (1-cos(135°))/2 ≈ 0.854
        assert!((vehicles[0].progress - 0.8535534).abs() < 1e-6);
        assert_eq!(vehicles[0].predicted_arrival_at_next_stop, 160);
        assert!(infer_vehicles(&stops, 120, &[], &[], &[])[0].progress > vehicles[0].progress);
    }

    #[test]
    fn skips_origin_scheduled_expired_and_invalid_predictions() {
        let invalid: Eta = serde_json::from_value(serde_json::json!({"eta":"bad"})).unwrap();
        let mut chinese = eta(110, "");
        chinese.remarks_tc = Some("非實時班次".into());
        let stops = vec![
            ("a".into(), vec![eta(130, "")]),
            (
                "b".into(),
                vec![
                    eta(110, "Scheduled"),
                    eta(115, "Non-real-time"),
                    chinese,
                    eta(99, ""),
                    invalid,
                ],
            ),
        ];
        assert!(infer_vehicles(&stops, 100, &[], &[], &[]).is_empty());
        assert!(infer_vehicles(&[], 100, &[], &[], &[]).is_empty());
        assert!(infer_vehicles(&stops[..1], 100, &[], &[], &[]).is_empty());
    }

    #[test]
    fn uses_default_after_missing_eta_and_clamps_progress() {
        let stops = vec![("a".into(), vec![]), ("b".into(), vec![eta(160, "")])];
        assert!((infer_vehicles(&stops, 100, &[], &[], &[])[0].progress - 0.5).abs() < 1e-9);
        assert_eq!(infer_vehicles(&stops, 0, &[], &[], &[])[0].progress, 0.0);
        assert_eq!(
            infer_vehicles(&stops, 160, &[], &[], &[])[0].progress,
            APPROACH_PROGRESS
        );
    }

    #[test]
    fn remaining_eta_never_places_departure_in_the_future() {
        let stops = vec![
            ("a".into(), vec![eta(150, "")]),
            ("b".into(), vec![eta(100, "")]),
        ];
        let vehicle = &infer_vehicles(&stops, 0, &[], &[], &[])[0];
        assert_eq!(vehicle.departure_time_from_last_stop, 0);
        assert_eq!(vehicle.progress, 0.0);
        let span = vehicle.predicted_arrival_at_next_stop - vehicle.departure_time_from_last_stop;
        assert_eq!(span, 100);
        assert_eq!(vehicle.progress, eased_progress(0.0, span as f64));
    }

    #[test]
    fn defaults_segment_time_to_median_of_explicit_gaps() {
        // Explicit 300s (a->b) and 400s (c->d) gaps yield a 350s median, used
        // for e->f where only the next stop reports an ETA.
        let stops = vec![
            ("a".into(), vec![eta(500, "")]),
            ("b".into(), vec![eta(200, "")]),
            ("c".into(), vec![eta(700, "")]),
            ("d".into(), vec![eta(300, "")]),
            ("e".into(), vec![]),
            ("f".into(), vec![eta(100, "")]),
        ];
        let vehicles = infer_vehicles(&stops, 0, &[], &[], &[]);
        assert_eq!(vehicles.len(), 3);
        let vehicle = vehicles
            .iter()
            .find(|vehicle| vehicle.next_stop_id == "f")
            .unwrap();
        assert_eq!(vehicle.progress, eased_progress(250.0, 350.0));
        assert_eq!(vehicle.departure_time_from_last_stop, -250);
    }

    #[test]
    fn fallback_scales_median_pace_by_segment_length() {
        // Explicit gaps: a->b covers 300s over 1500m, c->d 400s over 4000m —
        // paces 0.2 and 0.1 s/m, median 0.15. The e->f fallback for a 2000m
        // gap is therefore 300s rather than the flat 350s median.
        let stops = vec![
            ("a".into(), vec![eta(500, "")]),
            ("b".into(), vec![eta(200, "")]),
            ("c".into(), vec![eta(700, "")]),
            ("d".into(), vec![eta(300, "")]),
            ("e".into(), vec![]),
            ("f".into(), vec![eta(100, "")]),
        ];
        let metres = vec![
            Some(1500.0),
            Some(2500.0),
            Some(4000.0),
            Some(1800.0),
            Some(2000.0),
        ];
        let vehicles = infer_vehicles(&stops, 0, &[], &metres, &[]);
        let vehicle = vehicles
            .iter()
            .find(|vehicle| vehicle.next_stop_id == "f")
            .unwrap();
        assert_eq!(vehicle.departure_time_from_last_stop, -200);
        assert!((vehicle.progress - eased_progress(200.0, 300.0)).abs() < 1e-9);
    }

    #[test]
    fn keeps_vehicle_identity_across_polls_and_segment_hops() {
        let first = infer_vehicles(
            &[
                ("a".into(), vec![eta(400, "")]),
                ("b".into(), vec![eta(160, "")]),
                ("c".into(), vec![eta(240, "")]),
            ],
            100,
            &[],
            &[],
            &[],
        );
        // Same segment, same arrival — the same bus reporting again.
        let still = infer_vehicles(
            &[
                ("a".into(), vec![eta(400, "")]),
                ("b".into(), vec![eta(165, "")]),
                ("c".into(), vec![eta(240, "")]),
            ],
            130,
            &first,
            &[],
            &[],
        );
        assert_eq!(still[0].id, first[0].id);
        // The bus passed b: b's earliest ETA moved to a later trip and a
        // vehicle now approaches c — it is the same physical bus, so the id
        // must follow it over the boundary. (a->b now holds the NEXT bus,
        // whose arrival b at t=260 no longer matches the old bus's 160.)
        let hopped = infer_vehicles(
            &[
                ("a".into(), vec![eta(400, "")]),
                ("b".into(), vec![eta(260, "")]),
                ("c".into(), vec![eta(240, "")]),
            ],
            200,
            &first,
            &[],
            &[],
        );
        assert_eq!(hopped.len(), 2);
        assert_ne!(hopped[0].id, first[0].id);
        assert_eq!(hopped[1].last_stop_id, "b");
        assert_eq!(hopped[1].next_stop_id, "c");
        assert_eq!(hopped[1].id, first[0].id);
        // A brand-new vehicle with no predecessor gets its own id. With a
        // spare segment the c->d vehicle back-projects onto c->d itself —
        // and its hop candidate was already claimed by the b->c match above.
        let fresh = infer_vehicles(
            &[
                ("a".into(), vec![eta(400, "")]),
                ("b".into(), vec![eta(260, "")]),
                ("c".into(), vec![eta(240, "")]),
                ("d".into(), vec![eta(240, "")]),
            ],
            200,
            &hopped,
            &[],
            &[],
        );
        let new_bus = fresh.iter().find(|v| v.next_stop_id == "d").unwrap();
        assert_ne!(new_bus.id, first[0].id);
        assert!(new_bus.id.starts_with("gmb-"));
    }

    #[test]
    fn ignores_lone_far_future_eta_when_neighbour_is_near_term() {
        // b's ETA is past the 45-minute reliability window while a reports a
        // near-term one, so b is treated as missing instead of producing a
        // huge bogus segment gap.
        let stops = vec![
            ("a".into(), vec![eta(100, "")]),
            ("b".into(), vec![eta(4000, "")]),
            ("c".into(), vec![eta(200, "")]),
        ];
        let vehicles = infer_vehicles(&stops, 0, &[], &[], &[]);
        assert_eq!(vehicles.len(), 1);
        // The c-bound vehicle reaches b in 80s at the median 120s pace, so
        // back-projection places it a third of the way through a->b rather
        // than waiting at b.
        assert_eq!(vehicles[0].last_stop_id, "a");
        assert_eq!(vehicles[0].next_stop_id, "b");
        assert_eq!(vehicles[0].progress, eased_progress(40.0, 120.0));
        assert_eq!(vehicles[0].departure_time_from_last_stop, -40);
    }

    #[test]
    fn keeps_far_future_eta_without_near_term_neighbour() {
        // With no near-term neighbour there is no evidence the ETA is wrong.
        let stops = vec![("a".into(), vec![]), ("b".into(), vec![eta(4000, "")])];
        let vehicles = infer_vehicles(&stops, 0, &[], &[], &[]);
        assert_eq!(vehicles.len(), 1);
        assert_eq!(vehicles[0].next_stop_id, "b");
    }

    #[test]
    #[ignore = "requires GMB_LIVE_SNAPSHOT containing curl-fetched stop ETA arrays"]
    fn live_snapshot() {
        let path = std::env::var("GMB_LIVE_SNAPSHOT").unwrap();
        let snapshot: (i64, Vec<(String, Vec<Eta>)>) =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        println!(
            "{}",
            serde_json::to_string_pretty(&infer_vehicles(&snapshot.1, snapshot.0, &[], &[], &[]))
                .unwrap()
        );
    }
}

#[derive(Debug, Deserialize)]
pub struct StopEtas {
    #[serde(deserialize_with = "super::deserialize_string")]
    pub route_id: String,
    #[serde(deserialize_with = "super::deserialize_string")]
    pub route_seq: String,
    pub eta: Vec<Eta>,
}

#[cfg(test)]
#[derive(Debug, Deserialize)]
pub struct StopLocation {
    pub coordinates: Coordinates,
}

#[cfg(test)]
#[derive(Debug, Deserialize)]
pub struct Coordinates {
    pub wgs84: Wgs84,
}

#[cfg(test)]
#[derive(Debug, Deserialize)]
pub struct Wgs84 {
    pub latitude: f64,
    pub longitude: f64,
}

pub async fn stop_etas(stop_id: &str) -> Result<Vec<StopEtas>, String> {
    let response: super::DataResponse<Vec<StopEtas>> =
        get_json(&format!("{BASE}/eta/stop/{}", encode(stop_id))).await?;
    Ok(response.data)
}

pub async fn routes(region: &str) -> Result<Vec<RouteSummary>, String> {
    let response: RouteListResponse = get_json(&format!("{BASE}/route/{region}")).await?;
    Ok(response
        .data
        .routes
        .into_iter()
        .map(|route_code| RouteSummary {
            route_code,
            route_id: String::new(),
            region: region.to_owned(),
        })
        .collect())
}

pub async fn route(region: &str, route_code: &str) -> Result<Vec<RouteVariant>, String> {
    let response: RouteResponse = get_route_json(&format!(
        "{BASE}/route/{}/{}",
        encode(region),
        encode(route_code)
    ))
    .await?;
    route_detail(response)
}

/// Direction service windows for a route, as `(route_seq, headways)`.
pub async fn headways(
    region: &str,
    route_code: &str,
) -> Result<Vec<(String, Vec<Headway>)>, String> {
    Ok(route(region, route_code)
        .await?
        .into_iter()
        .flat_map(|variant| {
            variant
                .directions
                .into_iter()
                .map(|direction| (direction.route_seq, direction.headways))
        })
        .filter(|(_, headways)| !headways.is_empty())
        .collect())
}

pub async fn route_stops(route_id: &str, route_seq: &str) -> Result<Vec<Stop>, String> {
    let response: RouteStopsResponse = get_route_json(&format!(
        "{BASE}/route-stop/{}/{}",
        encode(route_id),
        encode(route_seq)
    ))
    .await?;
    Ok(response.data.route_stops)
}

pub async fn stop_coordinates(stop_id: &str) -> Result<Option<(f64, f64)>, String> {
    let response: StopResponse =
        get_route_json(&format!("{BASE}/stop/{}", encode(stop_id))).await?;
    Ok(response
        .data
        .coordinates
        .and_then(|coordinates| coordinates.wgs84)
        .and_then(|coordinates| Some((coordinates.latitude?, coordinates.longitude?))))
}

pub async fn eta(route_id: &str, route_seq: &str, stop_seq: &str) -> Result<Vec<Eta>, String> {
    let response: EtaResponse = get_json(&format!(
        "{BASE}/eta/route-stop/{}/{}/{}",
        encode(route_id),
        encode(route_seq),
        encode(stop_seq)
    ))
    .await?;
    Ok(response.data.eta)
}

fn route_detail(response: RouteResponse) -> Result<Vec<RouteVariant>, String> {
    let variants = response
        .data
        .into_iter()
        .map(|route| RouteVariant {
            route_id: route.route_id,
            route_code: route.route_code,
            description_tc: route.description_tc,
            directions: route.directions,
        })
        .collect::<Vec<_>>();
    if variants.is_empty() {
        Err("暫時未有路線資料".to_owned())
    } else {
        Ok(variants)
    }
}

fn encode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minibus_data() {
        let routes: RouteListResponse =
            serde_json::from_str(include_str!("fixtures/gmb_routes_hki.json")).unwrap();
        assert!(routes.data.routes.iter().any(|code| code == "1"));

        let route: RouteResponse =
            serde_json::from_str(include_str!("fixtures/gmb_route_hki_1.json")).unwrap();
        let route = route_detail(route).unwrap();
        assert_eq!(route[0].route_id, "2006408");
        assert_eq!(route[0].directions[0].route_seq, "1");
        assert_eq!(route[0].directions[0].dest_tc, "中環(香港站公共運輸交匯處)");

        let variants: RouteResponse =
            serde_json::from_str(include_str!("fixtures/gmb_route_hki_3.json")).unwrap();
        let variants = route_detail(variants).unwrap();
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0].directions.len(), 2);
        assert_eq!(variants[1].directions.len(), 1);
        assert_eq!(variants[0].description_tc, "正常班次");
        assert!(variants[1].description_tc.starts_with("繁忙時段班次"));

        let stops: RouteStopsResponse =
            serde_json::from_str(include_str!("fixtures/gmb_route_stops_hki_1.json")).unwrap();
        assert_eq!(stops.data.route_stops[0].stop_seq, "1");
        assert_eq!(stops.data.route_stops[0].stop_id, "20014489");

        let etas: EtaResponse =
            serde_json::from_str(include_str!("fixtures/gmb_eta_hki_1_stop_1.json")).unwrap();
        assert_eq!(etas.data.eta[0].eta_seq, Some(1));
        assert_eq!(
            etas.data.eta[0].eta.as_deref(),
            Some("2026-11-21T15:35:00.000+08:00")
        );
    }

    #[test]
    fn parses_minibus_wgs84_stop_coordinates() {
        let stop: StopResponse = serde_json::from_str(
            r#"{"data":{"coordinates":{"wgs84":{"latitude":"22.32","longitude":114.17}}}}"#,
        )
        .unwrap();
        let point = stop
            .data
            .coordinates
            .and_then(|coordinates| coordinates.wgs84)
            .map(|coordinates| {
                (
                    coordinates.latitude.unwrap(),
                    coordinates.longitude.unwrap(),
                )
            });
        assert_eq!(point, Some((22.32, 114.17)));
    }
}
