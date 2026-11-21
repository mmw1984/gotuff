//! Road-following bus route geometry.
//!
//! # Data source
//!
//! Shapes come from the Transport Department's **"Bus Routes"** dataset
//! (`FB_ROUTE_LINE`, CSDI id `td_rcd_1638844988873_41214`), published through
//! DATA.GOV.HK / the Common Spatial Data Infrastructure portal. It is queried
//! through the public ArcGIS REST `query` endpoint as GeoJSON in WGS 84, so
//! no API key is needed. Each feature is one route variant (`ROUTE_ID`) in one
//! direction (`ROUTE_SEQ` 1 = outbound, 2 = inbound) and its geometry is a
//! `MultiLineString` of consecutive road segments from the first stop to the
//! last stop.
//!
//! Other sources were checked and rejected:
//! * `static.data.gov.hk/td/routes-fares-geojson/JSON_BUS.json` only has stop
//!   points (no road geometry) and is a single ~78 MB file.
//! * KMB / Citybus ETA APIs only give stop coordinates, so lines drawn from
//!   them cut corners between stops.
//!
//! The portal's firewall rejects `where` clauses that contain `(`, `%` or
//! `IN`, so a shape is fetched in two plain-equality queries: first the list
//! of variants for a route number and direction, then the geometry of the
//! main variant (the lowest `ROUTE_ID` run by the operator, which is the
//! regular service; higher ids are short workings and specials).
//!
//! # Coordinates
//!
//! All points in this module are `(lat, lng)` in WGS 84 degrees, the order
//! map widgets use. Distances are metres along the polyline.

use serde::Deserialize;

use super::get_json;

const QUERY_URL: &str = "https://portal.csdi.gov.hk/server/rest/services/common/td_rcd_1638844988873_41214/MapServer/0/query";

const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// When matching an ordered list of stops, a later stretch of road only wins
/// over an earlier one if it is closer by more than this many metres.
const STOP_MATCH_TOLERANCE_M: f64 = 30.0;

/// Fetches the road-following polyline of a route.
///
/// `operator` is `"kmb"`, `"ctb"` or `"nlb"` (case-insensitive; Long Win and
/// jointly operated routes are included under KMB / Citybus). `direction` is
/// `"outbound"`/`"O"` or `"inbound"`/`"I"`, matching the operator APIs.
/// `first_stop` is the operator's first stop in that direction as `(lat, lng)`.
/// Joint-route geometry is corrected when its orientation disagrees with that
/// stop.
pub async fn route_shape(
    operator: &str,
    route: &str,
    direction: &str,
    first_stop: Option<(f64, f64)>,
) -> Result<Vec<(f64, f64)>, String> {
    let companies = company_codes(operator).ok_or_else(|| format!("不支援的營辦商：{operator}"))?;
    let route_seq = route_seq(direction).ok_or_else(|| format!("不支援的方向：{direction}"))?;
    let route = validated_route(route).ok_or_else(|| format!("路線編號無效：{route}"))?;

    let variants: FeatureCollection<VariantProperties> =
        get_json(&variants_url(&route, route_seq)).await?;
    let (route_id, is_joint_route) =
        main_route(&variants, companies).ok_or_else(|| "暫時未有路線走線資料".to_owned())?;

    let shape: FeatureCollection<serde_json::Value> =
        get_json(&shape_url(route_id, route_seq)).await?;
    let points = polyline_from_collection(&shape)?;
    if points.len() < 2 {
        return Err("暫時未有路線走線資料".to_owned());
    }

    if is_joint_route
        && first_stop.is_some_and(|first_stop| needs_other_direction(&points, first_stop))
    {
        let other_seq = if route_seq == 1 { 2 } else { 1 };
        if let Ok(other_shape) =
            get_json::<FeatureCollection<serde_json::Value>>(&shape_url(route_id, other_seq)).await
        {
            if let Ok(other_points) = polyline_from_collection(&other_shape) {
                if other_points.len() >= 2 {
                    return Ok(other_points);
                }
            }
        }
        return Ok(points.into_iter().rev().collect());
    }

    Ok(points)
}

/// Cumulative great-circle distance in metres at each vertex of `shape`.
///
/// The result has the same length as `shape`; the first entry is `0.0` and
/// the last is the total route length. Repeated points add no distance.
pub fn cumulative_distances(shape: &[(f64, f64)]) -> Vec<f64> {
    let mut distances = Vec::with_capacity(shape.len());
    let mut total = 0.0;
    for (index, point) in shape.iter().enumerate() {
        if index > 0 {
            total += haversine_m(shape[index - 1], *point);
        }
        distances.push(total);
    }
    distances
}

/// Distance along the route (metres) of the point on `shape` nearest `stop`.
///
/// `distances` must come from [`cumulative_distances`] for the same shape.
/// Stops beyond either end clamp to `0.0` or the total length. Returns `0.0`
/// for an empty shape. For a route that passes the same road twice, prefer
/// [`project_stops_onto_shape`], which keeps stop order.
pub fn project_stop_onto_shape(shape: &[(f64, f64)], distances: &[f64], stop: (f64, f64)) -> f64 {
    let candidates = segment_candidates(shape, distances, stop);
    candidates
        .iter()
        .min_by(|left, right| left.offset_m.total_cmp(&right.offset_m))
        .map(|candidate| candidate.along_m)
        .or_else(|| distances.first().copied())
        .unwrap_or(0.0)
}

/// Distances along the route for an ordered list of stops.
///
/// Unlike calling [`project_stop_onto_shape`] per stop, the result never
/// decreases: each stop is matched at or after the previous one, taking the
/// earliest stretch of road that is within a small tolerance of the closest
/// match. This keeps loop routes and roads served in both directions in the
/// right order.
pub fn project_stops_onto_shape(
    shape: &[(f64, f64)],
    distances: &[f64],
    stops: &[(f64, f64)],
) -> Vec<f64> {
    let mut previous = 0.0_f64;
    stops
        .iter()
        .map(|stop| {
            let candidates: Vec<Candidate> = segment_candidates(shape, distances, *stop)
                .into_iter()
                .filter_map(|candidate| {
                    if candidate.end_m < previous {
                        None
                    } else if candidate.along_m < previous {
                        Some(Candidate {
                            along_m: previous,
                            offset_m: candidate.offset_at(previous),
                            ..candidate
                        })
                    } else {
                        Some(candidate)
                    }
                })
                .collect();
            let Some(best) = candidates
                .iter()
                .map(|candidate| candidate.offset_m)
                .min_by(f64::total_cmp)
            else {
                return previous;
            };
            let threshold = best + STOP_MATCH_TOLERANCE_M;
            let first = candidates
                .iter()
                .position(|candidate| candidate.offset_m <= threshold)
                .unwrap_or(0);
            // Any two points within `threshold` of the stop are at most
            // `2 * threshold` apart, so this window covers the true foot of
            // the perpendicular without reaching a later pass of the road.
            let window_end = candidates[first].along_m + 2.0 * threshold;
            let along = candidates[first..]
                .iter()
                .take_while(|candidate| candidate.start_m <= window_end)
                .filter(|candidate| {
                    candidate.offset_m <= threshold && candidate.along_m <= window_end
                })
                .min_by(|left, right| left.offset_m.total_cmp(&right.offset_m))
                .map(|candidate| candidate.along_m)
                .unwrap_or(previous);
            previous = previous.max(along);
            previous
        })
        .collect()
}

/// The point on `shape` that lies `d` metres along the route.
///
/// `distances` must come from [`cumulative_distances`] for the same shape.
/// The segment is found by binary search and `d` is clamped to the route, so
/// negative or too-large values give the first or last point (`NaN` counts as
/// `0.0`). Returns `(NaN, NaN)` for an empty shape.
pub fn point_at_distance(shape: &[(f64, f64)], distances: &[f64], d: f64) -> (f64, f64) {
    let len = shape.len().min(distances.len());
    if len == 0 {
        return (f64::NAN, f64::NAN);
    }
    let (shape, distances) = (&shape[..len], &distances[..len]);
    let d = if d.is_nan() { distances[0] } else { d };
    if d <= distances[0] {
        return shape[0];
    }
    if d >= distances[len - 1] {
        return shape[len - 1];
    }
    // First vertex strictly past `d`; the segment ends there.
    let end = distances.partition_point(|&distance| distance <= d);
    let start = end - 1;
    let span = distances[end] - distances[start];
    if span <= 0.0 {
        return shape[start];
    }
    let t = (d - distances[start]) / span;
    lerp(shape[start], shape[end], t)
}

#[derive(Debug, Clone, Deserialize)]
struct FeatureCollection<P> {
    #[serde(default = "Vec::new")]
    features: Vec<Feature<P>>,
    #[serde(default)]
    error: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
struct Feature<P> {
    #[serde(default)]
    geometry: Option<Geometry>,
    properties: P,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", content = "coordinates")]
enum Geometry {
    LineString(Vec<[f64; 2]>),
    MultiLineString(Vec<Vec<[f64; 2]>>),
    #[serde(other)]
    Unsupported,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
struct VariantProperties {
    route_id: i64,
    #[serde(default)]
    company_code: String,
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    /// Distance along the route of the segment point closest to the stop.
    along_m: f64,
    /// Distance from the stop to that point.
    offset_m: f64,
    start_m: f64,
    end_m: f64,
    /// Stop and segment end in the segment's local plane, relative to its start.
    stop_xy: (f64, f64),
    segment_xy: (f64, f64),
}

impl Candidate {
    /// Distance from the stop to the segment point `along_m` along the route.
    fn offset_at(&self, along_m: f64) -> f64 {
        let span = self.end_m - self.start_m;
        let t = if span > 0.0 {
            ((along_m - self.start_m) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let point = (self.segment_xy.0 * t, self.segment_xy.1 * t);
        (self.stop_xy.0 - point.0).hypot(self.stop_xy.1 - point.1)
    }
}

fn segment_candidates(shape: &[(f64, f64)], distances: &[f64], stop: (f64, f64)) -> Vec<Candidate> {
    let len = shape.len().min(distances.len());
    if len == 0 {
        return Vec::new();
    }
    if len == 1 {
        let offset_m = haversine_m(shape[0], stop);
        return vec![Candidate {
            along_m: distances[0],
            offset_m,
            start_m: distances[0],
            end_m: distances[0],
            stop_xy: local_xy(shape[0], stop),
            segment_xy: (0.0, 0.0),
        }];
    }
    (0..len - 1)
        .map(|index| {
            let (start, end) = (shape[index], shape[index + 1]);
            let (start_m, end_m) = (distances[index], distances[index + 1]);
            let segment = local_xy(start, end);
            let stop_xy = local_xy(start, stop);
            let length_sq = segment.0 * segment.0 + segment.1 * segment.1;
            let t = if length_sq > 0.0 {
                ((stop_xy.0 * segment.0 + stop_xy.1 * segment.1) / length_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let closest = (segment.0 * t, segment.1 * t);
            let offset_m = (stop_xy.0 - closest.0).hypot(stop_xy.1 - closest.1);
            Candidate {
                along_m: start_m + t * (end_m - start_m),
                offset_m,
                start_m,
                end_m,
                stop_xy,
                segment_xy: segment,
            }
        })
        .collect()
}

/// Equirectangular offset in metres of `point` from `origin` (x east, y north).
/// Accurate to well under a metre over the length of one road segment.
fn local_xy(origin: (f64, f64), point: (f64, f64)) -> (f64, f64) {
    let mean_lat = ((origin.0 + point.0) / 2.0).to_radians();
    let x = (point.1 - origin.1).to_radians() * mean_lat.cos() * EARTH_RADIUS_M;
    let y = (point.0 - origin.0).to_radians() * EARTH_RADIUS_M;
    (x, y)
}

fn haversine_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lat2) = (a.0.to_radians(), b.0.to_radians());
    let d_lat = lat2 - lat1;
    let d_lng = (b.1 - a.1).to_radians();
    let h = (d_lat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (d_lng / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

fn needs_other_direction(shape: &[(f64, f64)], first_stop: (f64, f64)) -> bool {
    match (shape.first(), shape.last()) {
        (Some(first), Some(last)) => {
            haversine_m(*last, first_stop) < haversine_m(*first, first_stop)
        }
        _ => false,
    }
}

fn lerp(a: (f64, f64), b: (f64, f64), t: f64) -> (f64, f64) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn company_codes(operator: &str) -> Option<&'static [&'static str]> {
    match operator.to_ascii_lowercase().as_str() {
        "kmb" | "lwb" => Some(&["KMB", "LWB", "KMB+CTB", "LWB+CTB"]),
        "ctb" | "citybus" => Some(&["CTB", "KMB+CTB", "LWB+CTB"]),
        "nlb" => Some(&["NLB"]),
        _ => None,
    }
}

fn route_seq(direction: &str) -> Option<u8> {
    match direction.to_ascii_lowercase().as_str() {
        "o" | "outbound" | "1" => Some(1),
        "i" | "inbound" | "2" => Some(2),
        _ => None,
    }
}

/// Route numbers are short alphanumeric codes; anything else is rejected so
/// it can never alter the query.
fn validated_route(route: &str) -> Option<String> {
    let route = route.trim();
    (!route.is_empty() && route.len() <= 8 && route.chars().all(|c| c.is_ascii_alphanumeric()))
        .then(|| route.to_ascii_uppercase())
}

fn variants_url(route: &str, route_seq: u8) -> String {
    let filter = format!("ROUTE_NAMEE='{route}' AND ROUTE_SEQ={route_seq}");
    format!(
        "{QUERY_URL}?where={}&outFields=ROUTE_ID%2CCOMPANY_CODE&returnGeometry=false&orderByFields=ROUTE_ID&f=geojson",
        urlencoding::encode(&filter)
    )
}

fn shape_url(route_id: i64, route_seq: u8) -> String {
    let filter = format!("ROUTE_ID={route_id} AND ROUTE_SEQ={route_seq}");
    format!(
        "{QUERY_URL}?where={}&outFields=ROUTE_ID&outSR=4326&geometryPrecision=6&f=geojson",
        urlencoding::encode(&filter)
    )
}

fn main_route(
    variants: &FeatureCollection<VariantProperties>,
    companies: &[&str],
) -> Option<(i64, bool)> {
    variants
        .features
        .iter()
        .filter(|feature| companies.contains(&feature.properties.company_code.as_str()))
        .min_by_key(|feature| feature.properties.route_id)
        .map(|feature| {
            (
                feature.properties.route_id,
                feature.properties.company_code.contains('+'),
            )
        })
}

fn polyline_from_collection<P>(
    collection: &FeatureCollection<P>,
) -> Result<Vec<(f64, f64)>, String> {
    if let Some(error) = &collection.error {
        return Err(format!("服務暫時未能使用（{error}）"));
    }
    let parts = collection
        .features
        .iter()
        .filter_map(|feature| feature.geometry.as_ref())
        .flat_map(|geometry| match geometry {
            Geometry::LineString(line) => vec![line.clone()],
            Geometry::MultiLineString(lines) => lines.clone(),
            Geometry::Unsupported => Vec::new(),
        })
        .collect();
    Ok(stitch_parts(parts))
}

/// Joins GeoJSON `[lng, lat]` line parts into one `(lat, lng)` polyline,
/// dropping repeated junction points and flipping parts drawn backwards.
fn stitch_parts(parts: Vec<Vec<[f64; 2]>>) -> Vec<(f64, f64)> {
    let mut points: Vec<(f64, f64)> = Vec::new();
    for part in parts {
        let mut part: Vec<(f64, f64)> = part.into_iter().map(|[lng, lat]| (lat, lng)).collect();
        if let (Some(&tail), Some(&first), Some(&last)) = (points.last(), part.first(), part.last())
        {
            if first != tail && last == tail {
                part.reverse();
            }
        }
        for point in part {
            if points.last() != Some(&point) {
                points.push(point);
            }
        }
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One thousandth of a degree of latitude, in metres.
    const MILLI_DEG_LAT_M: f64 = 111.195;

    /// KMB route 1 outbound stops (seq 1, 2, 10, 16, 25) from the KMB stop API.
    const KMB_1_STOPS: [(f64, f64); 5] = [
        (22.345415, 114.19264),
        (22.345076, 114.190023),
        (22.328025, 114.187038),
        (22.324126, 114.169855),
        (22.294304, 114.169112),
    ];

    fn assert_close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "expected {expected} ± {tolerance}, got {actual}"
        );
    }

    fn assert_point_close(actual: (f64, f64), expected: (f64, f64)) {
        assert_close(actual.0, expected.0, 1e-9);
        assert_close(actual.1, expected.1, 1e-9);
    }

    /// Straight line due north: 0 m, 111.195 m, 222.39 m.
    fn north_line() -> Vec<(f64, f64)> {
        vec![(22.300, 114.170), (22.301, 114.170), (22.302, 114.170)]
    }

    /// An L shape: 2 × ~111 m north then ~103 m east.
    fn l_shape() -> Vec<(f64, f64)> {
        vec![(22.300, 114.170), (22.302, 114.170), (22.302, 114.171)]
    }

    fn kmb_1_shape() -> Vec<(f64, f64)> {
        let collection: FeatureCollection<serde_json::Value> =
            serde_json::from_str(include_str!("fixtures/td_route_shape_kmb_1_outbound.json"))
                .unwrap();
        polyline_from_collection(&collection).unwrap()
    }

    #[test]
    fn cumulative_distances_of_empty_and_single_point() {
        assert!(cumulative_distances(&[]).is_empty());
        assert_eq!(cumulative_distances(&[(22.3, 114.17)]), vec![0.0]);
    }

    #[test]
    fn cumulative_distances_along_meridian() {
        let distances = cumulative_distances(&north_line());
        assert_eq!(distances.len(), 3);
        assert_eq!(distances[0], 0.0);
        assert_close(distances[1], MILLI_DEG_LAT_M, 0.01);
        assert_close(distances[2], 2.0 * MILLI_DEG_LAT_M, 0.02);
    }

    #[test]
    fn cumulative_distances_scale_longitude_by_latitude() {
        let distances = cumulative_distances(&l_shape());
        let east = distances[2] - distances[1];
        assert_close(east, MILLI_DEG_LAT_M * 22.302_f64.to_radians().cos(), 0.05);
    }

    #[test]
    fn cumulative_distances_ignore_repeated_points() {
        let shape = [(22.300, 114.170), (22.300, 114.170), (22.301, 114.170)];
        let distances = cumulative_distances(&shape);
        assert_eq!(distances[0], 0.0);
        assert_eq!(distances[1], 0.0);
        assert_close(distances[2], MILLI_DEG_LAT_M, 0.01);
    }

    #[test]
    fn haversine_is_symmetric_and_zero_for_same_point() {
        let (a, b) = ((22.3, 114.17), (22.28, 114.16));
        assert_eq!(haversine_m(a, a), 0.0);
        assert_close(haversine_m(a, b), haversine_m(b, a), 1e-9);
    }

    #[test]
    fn joint_shape_orientation_matches_the_operator_first_stop() {
        let shape = north_line();
        assert!(!needs_other_direction(&shape, shape[0]));
        assert!(needs_other_direction(&shape, *shape.last().unwrap()));
    }

    #[test]
    fn projects_stop_on_vertex() {
        let shape = north_line();
        let distances = cumulative_distances(&shape);
        assert_close(
            project_stop_onto_shape(&shape, &distances, shape[1]),
            distances[1],
            1e-6,
        );
    }

    #[test]
    fn projects_stop_mid_segment_and_off_the_line() {
        let shape = north_line();
        let distances = cumulative_distances(&shape);
        assert_close(
            project_stop_onto_shape(&shape, &distances, (22.3005, 114.170)),
            MILLI_DEG_LAT_M / 2.0,
            0.05,
        );
        // ~30 m east of the line at the same latitude projects straight across.
        assert_close(
            project_stop_onto_shape(&shape, &distances, (22.3015, 114.1703)),
            MILLI_DEG_LAT_M * 1.5,
            0.05,
        );
    }

    #[test]
    fn projects_stop_onto_nearest_leg_of_a_corner() {
        let shape = l_shape();
        let distances = cumulative_distances(&shape);
        // Just south of the east leg, halfway along it.
        let along = project_stop_onto_shape(&shape, &distances, (22.3019, 114.1705));
        assert_close(along, (distances[1] + distances[2]) / 2.0, 0.5);
    }

    #[test]
    fn projection_clamps_beyond_the_ends() {
        let shape = north_line();
        let distances = cumulative_distances(&shape);
        assert_eq!(
            project_stop_onto_shape(&shape, &distances, (22.299, 114.170)),
            0.0
        );
        assert_close(
            project_stop_onto_shape(&shape, &distances, (22.305, 114.170)),
            distances[2],
            1e-9,
        );
    }

    #[test]
    fn projection_handles_degenerate_shapes() {
        assert_eq!(project_stop_onto_shape(&[], &[], (22.3, 114.17)), 0.0);
        let single = [(22.3, 114.17)];
        assert_eq!(
            project_stop_onto_shape(&single, &cumulative_distances(&single), (22.31, 114.18)),
            0.0
        );
        let repeated = [(22.300, 114.170), (22.300, 114.170), (22.301, 114.170)];
        let distances = cumulative_distances(&repeated);
        assert_close(
            project_stop_onto_shape(&repeated, &distances, (22.3005, 114.170)),
            MILLI_DEG_LAT_M / 2.0,
            0.05,
        );
    }

    #[test]
    fn point_at_distance_interpolates_within_segments() {
        let shape = north_line();
        let distances = cumulative_distances(&shape);
        assert_point_close(
            point_at_distance(&shape, &distances, distances[1] / 2.0),
            (22.3005, 114.170),
        );
        let quarter = distances[1] + (distances[2] - distances[1]) / 4.0;
        assert_point_close(
            point_at_distance(&shape, &distances, quarter),
            (22.30125, 114.170),
        );
    }

    #[test]
    fn point_at_distance_hits_vertices_exactly() {
        let shape = l_shape();
        let distances = cumulative_distances(&shape);
        for (point, distance) in shape.iter().zip(&distances) {
            assert_point_close(point_at_distance(&shape, &distances, *distance), *point);
        }
    }

    #[test]
    fn point_at_distance_clamps_out_of_range_values() {
        let shape = north_line();
        let distances = cumulative_distances(&shape);
        assert_eq!(point_at_distance(&shape, &distances, -5.0), shape[0]);
        assert_eq!(point_at_distance(&shape, &distances, 1e9), shape[2]);
        assert_eq!(
            point_at_distance(&shape, &distances, f64::INFINITY),
            shape[2]
        );
        assert_eq!(
            point_at_distance(&shape, &distances, f64::NEG_INFINITY),
            shape[0]
        );
        assert_eq!(point_at_distance(&shape, &distances, f64::NAN), shape[0]);
    }

    #[test]
    fn point_at_distance_handles_degenerate_shapes() {
        let empty = point_at_distance(&[], &[], 10.0);
        assert!(empty.0.is_nan() && empty.1.is_nan());
        let single = [(22.3, 114.17)];
        assert_eq!(point_at_distance(&single, &[0.0], 10.0), single[0]);
        let repeated = [(22.300, 114.170), (22.300, 114.170), (22.301, 114.170)];
        let distances = cumulative_distances(&repeated);
        assert_eq!(point_at_distance(&repeated, &distances, 0.0), repeated[0]);
        assert_point_close(
            point_at_distance(&repeated, &distances, MILLI_DEG_LAT_M / 2.0),
            (22.3005, 114.170),
        );
    }

    #[test]
    fn point_at_distance_round_trips_with_projection() {
        let shape = kmb_1_shape();
        let distances = cumulative_distances(&shape);
        let total = *distances.last().unwrap();
        for step in 0..=50 {
            let along = total * f64::from(step) / 50.0;
            let point = point_at_distance(&shape, &distances, along);
            let projected = project_stop_onto_shape(&shape, &distances, point);
            let gap = haversine_m(point, point_at_distance(&shape, &distances, projected));
            assert!(gap < 0.5, "step {step}: {gap} m off the line");
        }
    }

    #[test]
    fn point_at_distance_matches_linear_scan() {
        let shape = kmb_1_shape();
        let distances = cumulative_distances(&shape);
        let total = *distances.last().unwrap();
        for step in 0..200 {
            let along = total * f64::from(step) / 199.0;
            let segment = distances
                .windows(2)
                .position(|pair| along >= pair[0] && along < pair[1])
                .unwrap_or(distances.len() - 2);
            let point = point_at_distance(&shape, &distances, along);
            let (start, end) = (shape[segment], shape[segment + 1]);
            let (lo_lat, hi_lat) = (start.0.min(end.0), start.0.max(end.0));
            let (lo_lng, hi_lng) = (start.1.min(end.1), start.1.max(end.1));
            assert!((lo_lat - 1e-12..=hi_lat + 1e-12).contains(&point.0));
            assert!((lo_lng - 1e-12..=hi_lng + 1e-12).contains(&point.1));
        }
    }

    #[test]
    fn ordered_stops_keep_their_order_on_an_out_and_back_shape() {
        // North 222 m, then back south over the same road.
        let shape = [(22.300, 114.170), (22.302, 114.170), (22.300, 114.1701)];
        let distances = cumulative_distances(&shape);
        let near_start = (22.3005, 114.17005);
        let stops = [near_start, (22.302, 114.17005), near_start];

        let along = project_stops_onto_shape(&shape, &distances, &stops);

        assert!(along[0] < distances[1] / 2.0);
        assert_close(along[1], distances[1], 10.0);
        assert!(along[2] > distances[1] + (distances[2] - distances[1]) / 2.0);
        // Projected on its own, the first stop snaps to the closer return pass.
        let first = project_stop_onto_shape(&shape, &distances, near_start);
        assert!(first > distances[1]);
    }

    #[test]
    fn ordered_stops_never_go_backwards() {
        let shape = north_line();
        let distances = cumulative_distances(&shape);
        let along = project_stops_onto_shape(
            &shape,
            &distances,
            &[(22.3015, 114.170), (22.3005, 114.170), (22.3020, 114.170)],
        );
        assert_close(along[0], MILLI_DEG_LAT_M * 1.5, 0.05);
        assert_eq!(along[1], along[0]);
        assert_close(along[2], distances[2], 1e-6);
    }

    #[test]
    fn ordered_stops_handle_degenerate_input() {
        assert!(project_stops_onto_shape(&north_line(), &[], &[]).is_empty());
        assert_eq!(
            project_stops_onto_shape(&[], &[], &[(22.3, 114.17)]),
            vec![0.0]
        );
    }

    #[test]
    fn real_kmb_1_stops_project_in_order_close_to_the_line() {
        let shape = kmb_1_shape();
        let distances = cumulative_distances(&shape);
        let along = project_stops_onto_shape(&shape, &distances, &KMB_1_STOPS);
        assert!(along.windows(2).all(|pair| pair[0] < pair[1]), "{along:?}");
        for (stop, distance) in KMB_1_STOPS.iter().zip(&along) {
            let on_line = point_at_distance(&shape, &distances, *distance);
            assert!(
                haversine_m(*stop, on_line) < 40.0,
                "{stop:?} is far from the route"
            );
            assert_close(
                project_stop_onto_shape(&shape, &distances, *stop),
                *distance,
                1.0,
            );
        }
    }

    #[test]
    fn projected_stop_coordinate_lies_on_route_instead_of_roadside() {
        let shape = vec![(22.3, 114.1), (22.3, 114.2)];
        let distances = cumulative_distances(&shape);
        let stops = [(22.3001, 114.15)];
        let along = project_stops_onto_shape(&shape, &distances, &stops);
        let point = point_at_distance(&shape, &distances, along[0]);
        assert_close(point.0, 22.3, 1e-9);
        assert_close(point.1, 114.15, 1e-7);
        assert!(haversine_m(stops[0], point) > 10.0);
    }

    #[test]
    fn parses_kmb_1_outbound_fixture_into_one_polyline() {
        let shape = kmb_1_shape();
        assert_eq!(shape.len(), 367);
        assert!(shape.windows(2).all(|pair| pair[0] != pair[1]));
        // (lat, lng) order, inside Hong Kong.
        assert!(shape
            .iter()
            .all(|(lat, lng)| (22.1..22.6).contains(lat) && (113.8..114.5).contains(lng)));
        assert!(haversine_m(shape[0], KMB_1_STOPS[0]) < 40.0);
        assert!(haversine_m(*shape.last().unwrap(), KMB_1_STOPS[4]) < 40.0);
        // TD's own Shape_Length for this variant is 8887.9 m.
        assert_close(*cumulative_distances(&shape).last().unwrap(), 8887.9, 45.0);
    }

    #[test]
    fn stitches_parts_reversing_backwards_ones() {
        let parts = vec![
            vec![[114.0, 22.0], [114.1, 22.0]],
            vec![[114.2, 22.0], [114.1, 22.0]],
            vec![[114.2, 22.0], [114.3, 22.0]],
            vec![[114.5, 22.0], [114.6, 22.0]],
        ];
        assert_eq!(
            stitch_parts(parts),
            vec![
                (22.0, 114.0),
                (22.0, 114.1),
                (22.0, 114.2),
                (22.0, 114.3),
                (22.0, 114.5),
                (22.0, 114.6),
            ]
        );
        assert!(stitch_parts(Vec::new()).is_empty());
    }

    #[test]
    fn reads_line_string_and_reports_service_errors() {
        let line: FeatureCollection<serde_json::Value> = serde_json::from_str(
            r#"{"features":[{"geometry":{"type":"LineString","coordinates":[[114.1,22.3],[114.2,22.4]]},"properties":{}}]}"#,
        )
        .unwrap();
        assert_eq!(
            polyline_from_collection(&line).unwrap(),
            vec![(22.3, 114.1), (22.4, 114.2)]
        );

        let error: FeatureCollection<serde_json::Value> =
            serde_json::from_str(r#"{"error":{"code":400,"message":"Invalid query"}}"#).unwrap();
        assert!(polyline_from_collection(&error).is_err());
    }

    #[test]
    fn picks_lowest_route_and_company_status_for_operator() {
        let variants: FeatureCollection<VariantProperties> =
            serde_json::from_str(include_str!("fixtures/td_route_variants_1_outbound.json"))
                .unwrap();
        assert_eq!(
            main_route(&variants, company_codes("KMB").unwrap()),
            Some((1001, false))
        );
        assert_eq!(
            main_route(&variants, company_codes("ctb").unwrap()),
            Some((1480, false))
        );
        assert_eq!(
            main_route(&variants, company_codes("nlb").unwrap()),
            Some((1723, false))
        );

        let joint: FeatureCollection<VariantProperties> = serde_json::from_str(
            r#"{"features":[{"properties":{"ROUTE_ID":1482,"COMPANY_CODE":"KMB+CTB"}}]}"#,
        )
        .unwrap();
        assert_eq!(
            main_route(&joint, company_codes("kmb").unwrap()),
            Some((1482, true))
        );
        assert_eq!(
            main_route(&joint, company_codes("ctb").unwrap()),
            Some((1482, true))
        );
        assert_eq!(main_route(&joint, company_codes("nlb").unwrap()), None);
    }

    #[test]
    fn maps_operators_directions_and_routes() {
        assert!(company_codes("gmb").is_none());
        assert_eq!(route_seq("outbound"), Some(1));
        assert_eq!(route_seq("O"), Some(1));
        assert_eq!(route_seq("inbound"), Some(2));
        assert_eq!(route_seq("I"), Some(2));
        assert_eq!(route_seq("up"), None);
        assert_eq!(validated_route(" a21 ").as_deref(), Some("A21"));
        assert_eq!(validated_route(""), None);
        assert_eq!(validated_route("1' OR '1'='1"), None);
    }

    #[test]
    fn builds_firewall_friendly_query_urls() {
        let variants = variants_url("A21", 2);
        assert!(variants.starts_with(QUERY_URL));
        assert!(variants.contains("where=ROUTE_NAMEE%3D%27A21%27%20AND%20ROUTE_SEQ%3D2"));
        assert!(variants.contains("returnGeometry=false"));

        let shape = shape_url(1673, 2);
        assert!(shape.contains("where=ROUTE_ID%3D1673%20AND%20ROUTE_SEQ%3D2"));
        assert!(shape.contains("outSR=4326"));
        assert!(shape.contains("f=geojson"));
        for url in [variants, shape] {
            assert!(!url.contains('(') && !url.contains("%28"));
        }
    }
}
