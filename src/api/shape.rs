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

/// Same ArcGIS service shape as [`QUERY_URL`], on the Transport Department's
/// "Green Minibus Route" dataset (`GMB_ROUTE_LINE`, CSDI id
/// `td_rcd_1697082463580_57453`). Field names differ slightly: `ROUTE_NAME`
/// instead of `ROUTE_NAMEE`, plus `ST_STOP_ID`/`ED_STOP_ID` terminus ids in
/// the same id space as the GMB stop API.
const GMB_QUERY_URL: &str = "https://portal.csdi.gov.hk/server/rest/services/common/td_rcd_1697082463580_57453/MapServer/0/query";

const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// When matching an ordered list of stops, a later stretch of road only wins
/// over an earlier one if it is closer by more than this many metres.
const STOP_MATCH_TOLERANCE_M: f64 = 30.0;

/// Session cache — a fetched shape never changes within an app run, and
/// skipping the two portal queries means the straight stop-to-stop
/// placeholder line (and the live-marker suppression that goes with it) is
/// only ever visible on the very first open of a route.
type ShapeCacheMap = std::collections::HashMap<String, Vec<(f64, f64)>>;

static SHAPE_CACHE: std::sync::LazyLock<std::sync::Mutex<ShapeCacheMap>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// A pre-extracted, pre-projected route geometry record decoded on demand from
/// `data/route-geom.bin` (`HKRG2` format, built offline by
/// `tools/build-route-geom.py`).
pub(crate) struct BundledRouteData {
    /// Road/track-following polyline as `(lat, lon)` in WGS 84 degrees.
    pub points: Vec<(f64, f64)>,
    /// Pre-projected catalog stops in stop-sequence order:
    /// `(distance_along_m, snapped_lat, snapped_lon)`.
    pub projected_stops: Vec<(f64, f64, f64)>,
    /// Median scheduled seconds per stop-to-stop segment (GTFS routes).
    pub segment_secs: Vec<Option<u32>>,
    pub stop_to_stop_fallback: bool,
}

pub(crate) fn packed_stops_match(
    stops: impl ExactSizeIterator<Item = (f64, f64)>,
    projected: &[(f64, f64, f64)],
) -> bool {
    const MAX_STOP_PROJECTION_M: f64 = 100.0;
    stops.len() == projected.len()
        && stops
            .zip(projected)
            .all(|(stop, &(_, lat, lon))| haversine_m(stop, (lat, lon)) <= MAX_STOP_PROJECTION_M)
}

/// Zero-startup-cost O(1)-indexed binary pack of all Hong Kong bus, GMB, and
/// Light Rail route geometries + pre-projected stops. Lives in static
/// read-only memory (`mmap`); looking up one route binary-searches the sorted
/// index and inflates only that route (~30 µs, 0 heap for unused routes).
static ROUTE_GEOM_BIN: &[u8] = include_bytes!("../../data/route-geom.bin");

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(off..off + 4)?.try_into().ok()?,
    ))
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(off..off + 2)?.try_into().ok()?,
    ))
}

fn read_uvarint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let (mut result, mut shift) = (0u64, 0u32);
    loop {
        let b = *bytes.get(*pos)?;
        *pos += 1;
        result |= u64::from(b & 0x7f) << shift;
        if b < 0x80 {
            return Some(result);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

fn read_svarint(bytes: &[u8], pos: &mut usize) -> Option<i64> {
    let zz = read_uvarint(bytes, pos)?;
    Some(((zz >> 1) as i64) ^ -((zz & 1) as i64))
}

fn lookup_geom_record(key: &str) -> Option<(u16, &'static [u8])> {
    let bin = ROUTE_GEOM_BIN;
    if bin.len() < 16 || &bin[0..8] != b"HKRG2\0\0\0" {
        return None;
    }
    let count = read_u32_le(bin, 8)? as usize;
    let keys_len = read_u32_le(bin, 12)? as usize;
    let index_base = 16usize;
    let keys_base = index_base.checked_add(count.checked_mul(16)?)?;
    let keys_blob = bin.get(keys_base..keys_base.checked_add(keys_len)?)?;

    let target = key.as_bytes();
    let mut lo = 0usize;
    let mut hi = count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let off = index_base + mid * 16;
        let koff = read_u32_le(bin, off)? as usize;
        let klen = read_u16_le(bin, off + 4)? as usize;
        let entry_key = keys_blob.get(koff..koff.checked_add(klen)?)?;
        match entry_key.cmp(target) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                let flags = read_u16_le(bin, off + 6)?;
                let doff = read_u32_le(bin, off + 8)? as usize;
                let dlen = read_u32_le(bin, off + 12)? as usize;
                let payload = bin.get(doff..doff.checked_add(dlen)?)?;
                return Some((flags, payload));
            }
        }
    }
    None
}

fn decode_geom_payload(flags: u16, payload: &[u8]) -> Option<BundledRouteData> {
    use std::io::Read;
    let raw_owned;
    let buf: &[u8] = if (flags & 1) != 0 {
        let mut out = Vec::with_capacity(payload.len() * 3);
        flate2::read::DeflateDecoder::new(payload)
            .read_to_end(&mut out)
            .ok()?;
        raw_owned = out;
        &raw_owned
    } else {
        payload
    };

    let mut pos = 0usize;
    let pt_count = read_uvarint(buf, &mut pos)? as usize;
    let mut points = Vec::with_capacity(pt_count);
    let (mut lat, mut lon) = (0i64, 0i64);
    for _ in 0..pt_count {
        lat += read_svarint(buf, &mut pos)?;
        lon += read_svarint(buf, &mut pos)?;
        points.push((lat as f64 / 1e5, lon as f64 / 1e5));
    }

    let stop_count = read_uvarint(buf, &mut pos)? as usize;
    let mut projected_stops = Vec::with_capacity(stop_count);
    let mut dist_dm = 0u64;
    let (mut slat, mut slon) = (0i64, 0i64);
    for _ in 0..stop_count {
        dist_dm += read_uvarint(buf, &mut pos)?;
        slat += read_svarint(buf, &mut pos)?;
        slon += read_svarint(buf, &mut pos)?;
        projected_stops.push((dist_dm as f64 / 10.0, slat as f64 / 1e5, slon as f64 / 1e5));
    }

    let seg_count = read_uvarint(buf, &mut pos)? as usize;
    let mut segment_secs = Vec::with_capacity(seg_count);
    for _ in 0..seg_count {
        let s = read_uvarint(buf, &mut pos)? as u32;
        segment_secs.push((s > 0).then_some(s));
    }

    Some(BundledRouteData {
        points,
        projected_stops,
        segment_secs,
        stop_to_stop_fallback: (flags >> 1) & 7 == 4,
    })
}

/// Decodes the pre-extracted polyline, pre-projected stops, and scheduled
/// segment seconds for a single route from `data/route-geom.bin` in O(1).
pub(crate) fn bundled_route(
    operator: &str,
    route: &str,
    bound: &str,
    service_type: &str,
) -> Option<BundledRouteData> {
    let key = format!(
        "{}|{}|{}|{}",
        operator.to_ascii_uppercase(),
        route,
        bound,
        service_type
    );
    let (flags, payload) = lookup_geom_record(&key)?;
    decode_geom_payload(flags, payload)
}

/// The bundled polyline for a route, decoded on demand in microseconds with
/// zero startup decompression cost.
pub(crate) fn bundled_shape(
    operator: &str,
    route: &str,
    bound: &str,
    service_type: &str,
) -> Option<Vec<(f64, f64)>> {
    bundled_route(operator, route, bound, service_type).map(|entry| entry.points)
}

/// Median scheduled seconds per stop-to-stop segment of a bundled route, in
/// catalog stop order. `None` per segment where the GTFS trip's stop list
/// skipped that stop.
pub(crate) fn bundled_segment_secs(
    operator: &str,
    route: &str,
    bound: &str,
    service_type: &str,
) -> Option<Vec<Option<u32>>> {
    let secs = bundled_route(operator, route, bound, service_type)?.segment_secs;
    (!secs.is_empty()).then_some(secs)
}

/// Google encoded-polyline decode, 1e5 precision — the inverse of the
/// encoder in `tools/build-route-shapes.py`.
fn decode_polyline(encoded: &str) -> Vec<(f64, f64)> {
    fn value(bytes: &[u8], index: &mut usize) -> i64 {
        let (mut result, mut shift) = (0i64, 0u32);
        loop {
            let byte = i64::from(bytes[*index]) - 63;
            *index += 1;
            result |= (byte & 0x1f) << shift;
            shift += 5;
            if byte < 0x20 {
                break;
            }
        }
        if result & 1 == 1 {
            !(result >> 1)
        } else {
            result >> 1
        }
    }
    let bytes = encoded.as_bytes();
    let mut index = 0;
    let (mut lat, mut lon) = (0i64, 0i64);
    let mut points = Vec::new();
    while index < bytes.len() {
        lat += value(bytes, &mut index);
        lon += value(bytes, &mut index);
        points.push((lat as f64 / 1e5, lon as f64 / 1e5));
    }
    points
}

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
    let key = format!(
        "{}|{}|{}|{:?}",
        operator.to_lowercase(),
        route.to_uppercase(),
        direction.to_uppercase(),
        first_stop
    );
    if let Ok(cache) = SHAPE_CACHE.lock() {
        if let Some(hit) = cache.get(&key) {
            return Ok(hit.clone());
        }
    }
    let points = fetch_route_shape(operator, route, direction, first_stop).await?;
    if let Ok(mut cache) = SHAPE_CACHE.lock() {
        cache.insert(key, points.clone());
    }
    Ok(points)
}

async fn fetch_route_shape(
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

/// Fetches the road-following polyline of a green minibus route.
///
/// `route` is the route code (`"5M"`), `route_seq` the direction index
/// (`"1"`/`"2"`) from the GMB API. `first_stop` is the route's first stop as
/// `(lat, lng)`; `first_stop_id`/`last_stop_id` are its terminus stop ids,
/// used to pick the right variant when several `ROUTE_ID`s share the route
/// number (different regions or special departures). Geometry drawn the
/// wrong way around is reversed so it always runs first stop → last stop.
pub async fn gmb_route_shape(
    route: &str,
    route_seq: &str,
    first_stop: Option<(f64, f64)>,
    first_stop_id: Option<i64>,
    last_stop_id: Option<i64>,
) -> Result<Vec<(f64, f64)>, String> {
    let key = format!(
        "gmb|{}|{}|{:?}|{:?}",
        route.to_uppercase(),
        route_seq,
        first_stop_id,
        last_stop_id
    );
    if let Ok(cache) = SHAPE_CACHE.lock() {
        if let Some(hit) = cache.get(&key) {
            return Ok(hit.clone());
        }
    }
    let route_seq: u8 = route_seq
        .trim()
        .parse()
        .map_err(|_| format!("不支援的方向：{route_seq}"))?;
    let route = validated_route(route).ok_or_else(|| format!("路線編號無效：{route}"))?;

    let variants: FeatureCollection<GmbVariantProperties> =
        get_json(&gmb_variants_url(&route, route_seq)).await?;
    let route_id = gmb_main_route(&variants, first_stop_id, last_stop_id)
        .ok_or_else(|| "暫時未有路線走線資料".to_owned())?;

    let shape: FeatureCollection<serde_json::Value> =
        get_json(&gmb_shape_url(route_id, route_seq)).await?;
    let mut points = polyline_from_collection(&shape)?;
    if points.len() < 2 {
        return Err("暫時未有路線走線資料".to_owned());
    }
    if first_stop.is_some_and(|first_stop| needs_other_direction(&points, first_stop)) {
        points.reverse();
    }
    if let Ok(mut cache) = SHAPE_CACHE.lock() {
        cache.insert(key, points.clone());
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
struct GmbVariantProperties {
    route_id: i64,
    #[serde(default)]
    st_stop_id: i64,
    #[serde(default)]
    ed_stop_id: i64,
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

pub(crate) fn haversine_m(a: (f64, f64), b: (f64, f64)) -> f64 {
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

fn gmb_variants_url(route: &str, route_seq: u8) -> String {
    let filter = format!("ROUTE_NAME='{route}' AND ROUTE_SEQ={route_seq}");
    format!(
        "{GMB_QUERY_URL}?where={}&outFields=ROUTE_ID%2CST_STOP_ID%2CED_STOP_ID&returnGeometry=false&orderByFields=ROUTE_ID&f=geojson",
        urlencoding::encode(&filter)
    )
}

fn gmb_shape_url(route_id: i64, route_seq: u8) -> String {
    let filter = format!("ROUTE_ID={route_id} AND ROUTE_SEQ={route_seq}");
    format!(
        "{GMB_QUERY_URL}?where={}&outFields=ROUTE_ID&outSR=4326&geometryPrecision=6&f=geojson",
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

/// Picks the minibus variant whose terminus stop ids match the route's own
/// stop list; with no id match the lowest `ROUTE_ID` (regular service) wins.
fn gmb_main_route(
    variants: &FeatureCollection<GmbVariantProperties>,
    first_stop_id: Option<i64>,
    last_stop_id: Option<i64>,
) -> Option<i64> {
    let score = |feature: &Feature<GmbVariantProperties>| {
        u8::from(Some(feature.properties.st_stop_id) == first_stop_id) * 2
            + u8::from(Some(feature.properties.ed_stop_id) == last_stop_id)
    };
    let best = variants
        .features
        .iter()
        .max_by_key(|feature| (score(feature), -feature.properties.route_id))?;
    if score(best) > 0 {
        Some(best.properties.route_id)
    } else {
        variants
            .features
            .iter()
            .map(|feature| feature.properties.route_id)
            .min()
    }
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
    fn decodes_google_polyline_reference_string() {
        // Google's documented example: (38.5, -120.2), (40.7, -120.95),
        // (43.252, -126.453).
        let points = decode_polyline("_p~iF~ps|U_ulLnnqC_mqNvxq`@");
        assert_eq!(points.len(), 3);
        assert_point_close(points[0], (38.5, -120.2));
        assert_point_close(points[1], (40.7, -120.95));
        assert_point_close(points[2], (43.252, -126.453));
    }

    #[test]
    fn bundled_shapes_resolve_for_known_routes() {
        // KMB 1 inbound is in the community GTFS; a made-up key is not.
        let data = bundled_route("kmb", "1", "I", "1").expect("KMB 1 I bundled");
        assert!(data.points.len() > 50);
        assert!(data.projected_stops.len() > 10);
        // Pre-projected stop distances are monotonic along the route.
        assert!(data
            .projected_stops
            .windows(2)
            .all(|pair| pair[1].0 >= pair[0].0));
        assert!(bundled_shape("kmb", "NO_SUCH_ROUTE", "I", "1").is_none());
        // Scheduled seconds arrive in catalog stop order, one slot short of
        // the stop count.
        let secs = bundled_segment_secs("kmb", "1", "I", "1").unwrap();
        assert!(!secs.is_empty() && secs.iter().any(|sec| sec.is_some()));
        // Light Rail routes are now also bundled offline in route-geom.bin.
        let lrt = bundled_route("lrt", "505", "1", "").expect("LRT 505 bundled");
        assert_eq!(lrt.points.len(), lrt.projected_stops.len());
        assert!(lrt.projected_stops.len() >= 10);
    }

    #[test]
    fn bundled_light_rail_connects_catalog_stations_in_order() {
        use crate::api::rail_data::{light_rail_stops_on_route, LIGHT_RAIL_ROUTES};

        for route in LIGHT_RAIL_ROUTES {
            for direction in route.directions {
                let stations = light_rail_stops_on_route(route.route, direction.direction);
                let bound = direction.direction.to_string();
                let bundled = bundled_route("lrt", route.route, &bound, "").unwrap();
                assert_eq!(bundled.points.len(), stations.len());
                assert!(packed_stops_match(
                    stations.iter().map(|station| (station.lat, station.lon)),
                    &bundled.projected_stops,
                ));
                for ((point, &(_, lat, lon)), station) in bundled
                    .points
                    .iter()
                    .zip(&bundled.projected_stops)
                    .zip(stations)
                {
                    assert_eq!(*point, (lat, lon));
                    assert!(haversine_m(*point, (station.lat, station.lon)) < 1.0);
                }
            }
        }
    }

    #[test]
    fn bundled_n796_outbound_ends_at_the_last_boarding_pin() {
        let bundled = bundled_route("ctb", "N796", "O", "1").unwrap();
        let &(distance, lat, lon) = bundled.projected_stops.last().unwrap();
        assert_eq!(bundled.points.last(), Some(&(lat, lon)));
        let line_length = cumulative_distances(&bundled.points);
        assert!((line_length.last().unwrap() - distance).abs() < 100.0);
    }

    #[test]
    fn bundled_106p_inbound_distances_land_on_boarding_pins() {
        let bundled = bundled_route("ctb", "106P", "I", "1").unwrap();
        assert!(!bundled.stop_to_stop_fallback);
        let distances = cumulative_distances(&bundled.points);
        for (along, lat, lon) in bundled.projected_stops {
            let on_line = point_at_distance(&bundled.points, &distances, along);
            let error = haversine_m(on_line, (lat, lon));
            assert!(
                error <= 2.0,
                "boarding pin is {error:.2} m off its distance"
            );
        }
    }

    #[test]
    fn packed_stops_reject_distant_pins_and_keep_matching_pins() {
        let stops = [(22.300, 114.170), (22.301, 114.170)];
        let mut projected = [(0.0, 22.300, 114.170), (120.0, 22.301, 114.170)];
        assert!(packed_stops_match(stops.into_iter(), &projected));
        projected[1].1 = 22.302;
        assert!(!packed_stops_match(stops.into_iter(), &projected));
        projected[1].1 = 22.304;
        assert!(!packed_stops_match(stops.into_iter(), &projected));
        assert!(!packed_stops_match(stops.into_iter(), &projected[..1]));
    }

    #[test]
    fn bundled_na21_outbound_pins_match_catalog() {
        use crate::api::catalog::{self, Operator};
        let stops: Vec<_> = catalog::route_stops(Operator::Ctb, "NA21", "O", "1")
            .unwrap()
            .map(|(_, stop)| (stop.lat, stop.lon))
            .collect();
        let bundled = bundled_route("ctb", "NA21", "O", "1").unwrap();
        assert!(packed_stops_match(
            stops.into_iter(),
            &bundled.projected_stops
        ));
    }

    #[test]
    fn bundled_94a_inbound_pins_are_distinct() {
        let data = bundled_route("ctb", "94A", "I", "1").unwrap();
        let pins = &data.projected_stops;
        assert!(haversine_m((pins[0].1, pins[0].2), (pins[1].1, pins[1].2)) > 2.0);
    }

    #[test]
    fn replacement_geometry_keeps_boarding_pins_within_100_metres() {
        use crate::api::catalog::{self, Operator};
        for (operator, agency, route, bound) in [
            (Operator::Ctb, "ctb", "702A", "I"),
            (Operator::Ctb, "ctb", "702A", "O"),
            (Operator::Kmb, "kmb", "40B", "O"),
        ] {
            let stops: Vec<_> = catalog::route_stops(operator, route, bound, "1")
                .unwrap()
                .map(|(_, stop)| (stop.lat, stop.lon))
                .collect();
            let bundled = bundled_route(agency, route, bound, "1").unwrap();
            assert!(packed_stops_match(
                stops.into_iter(),
                &bundled.projected_stops
            ));
        }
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

    /// Replays a captured Wheels tracker feed through the real projection
    /// path: catalog stops → `project_stops_onto_shape` → `point_at_distance`,
    /// and reports how far each marker lands from the straight stop-to-stop
    /// chord, how long each on-shape segment runs vs the chord, and where
    /// projected order inverts. Run with `cargo test live_gap_probe --
    /// --ignored --nocapture` after fetching shapes into /tmp/shapes and a
    /// capture into /tmp/cap-*.ndjson.
    #[test]
    #[ignore]
    fn live_gap_probe() {
        use crate::api::catalog::{self, Operator};
        let cases: &[(&str, Operator, &str, &str, u8)] = &[
            ("/tmp/cap-kmb-1.ndjson", Operator::Kmb, "1", "I", 2),
            ("/tmp/cap-kmb-1.ndjson", Operator::Kmb, "1", "O", 1),
            ("/tmp/cap-kmb-103.ndjson", Operator::Kmb, "103", "I", 2),
            ("/tmp/cap-ctb-103.ndjson", Operator::Ctb, "103", "O", 1),
            ("/tmp/cap-kmb-11c.ndjson", Operator::Kmb, "11C", "I", 2),
            ("/tmp/cap-kmb-11c.ndjson", Operator::Kmb, "11C", "O", 1),
            ("/tmp/cap-kmb-11k.ndjson", Operator::Kmb, "11K", "I", 2),
            ("/tmp/cap-kmb-11k.ndjson", Operator::Kmb, "11K", "O", 1),
        ];
        for (capture, operator, route, bound, seq) in cases {
            let shape_path = format!(
                "/tmp/shapes/{}-{route}-{seq}.json",
                match operator {
                    Operator::Kmb => "kmb",
                    Operator::Ctb => "ctb",
                    _ => "?",
                }
            );
            let (Ok(parts), Ok(feed)) = (
                std::fs::read_to_string(&shape_path),
                std::fs::read_to_string(capture),
            ) else {
                continue;
            };
            let parts: Vec<Vec<[f64; 2]>> = serde_json::from_str(&parts).unwrap();
            let mut shape = stitch_parts(parts);
            let Some(stops) = catalog::route_stops(*operator, route, bound, "1") else {
                println!("{route} {bound}: no catalog stops");
                continue;
            };
            let stops: Vec<(String, (f64, f64))> = stops
                .map(|(_, stop)| (stop.id.clone(), (stop.lat, stop.lon)))
                .collect();
            if stops.is_empty() {
                continue;
            }
            // Joint shapes may be stored tail-first; flip like fetch does.
            if shape.len() >= 2 && needs_other_direction(&shape, stops[0].1) {
                let other_seq = if *seq == 1 { 2 } else { 1 };
                let other_path =
                    shape_path.replace(&format!("-{seq}.json"), &format!("-{other_seq}.json"));
                let flipped = std::fs::read_to_string(&other_path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<Vec<Vec<[f64; 2]>>>(&text).ok())
                    .map(stitch_parts)
                    .filter(|candidate: &Vec<(f64, f64)>| candidate.len() >= 2)
                    .unwrap_or_else(|| {
                        let mut reversed = shape.clone();
                        reversed.reverse();
                        reversed
                    });
                shape = flipped;
            }
            let distances = cumulative_distances(&shape);
            let coords: Vec<(f64, f64)> = stops.iter().map(|stop| stop.1).collect();
            let alongs = project_stops_onto_shape(&shape, &distances, &coords);
            let find = |id: &str| {
                stops
                    .iter()
                    .position(|(stop_id, _)| stop_id == id || id.ends_with(&format!("-{stop_id}")))
            };
            let mut n = 0;
            let mut unresolved = 0;
            let mut backward = 0;
            let mut sum_dev = 0.0;
            let mut max_dev = 0.0;
            let mut detours = Vec::new();
            let mut worst: Option<(f64, String, usize, f64)> = None;
            for line in feed.lines() {
                let Ok(rec) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                let Some(buses) = rec
                    .get("msg")
                    .and_then(|msg| msg.get("active_buses"))
                    .and_then(|buses| buses.as_array())
                else {
                    continue;
                };
                for bus in buses {
                    if bus.get("bound").and_then(|v| v.as_str()) != Some(*bound) {
                        continue;
                    }
                    n += 1;
                    let last_id = bus["last_stop_id"].as_str().unwrap_or("");
                    let next_id = bus["next_stop_id"].as_str().unwrap_or("");
                    let (Some(li), Some(ni)) = (find(last_id), find(next_id)) else {
                        unresolved += 1;
                        continue;
                    };
                    let (start, end) = (alongs[li], alongs[ni]);
                    if end < start {
                        backward += 1;
                    }
                    let progress = bus["progress"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
                    let ours =
                        point_at_distance(&shape, &distances, start + (end - start) * progress);
                    let (a, b) = (stops[li].1, stops[ni].1);
                    let chord = lerp(a, b, progress);
                    let dev = haversine_m(ours, chord);
                    sum_dev += dev;
                    if dev > max_dev {
                        max_dev = dev;
                        worst = Some((dev, format!("{last_id}->{next_id}"), ni, progress));
                    }
                    let span = end - start;
                    let chord_len = haversine_m(a, b).max(1.0);
                    detours.push(span / chord_len);
                }
            }
            detours.sort_by(f64::total_cmp);
            let med = detours.get(detours.len() / 2).copied().unwrap_or(0.0);
            let p95 = detours
                .get((detours.len() as f64 * 0.95) as usize)
                .copied()
                .unwrap_or(0.0);
            println!(
                "{route} {bound}: n={n} unresolved={unresolved} backward={backward} \
                 mean_dev={:.0}m max_dev={:.0}m seg_detour med={med:.2} p95={p95:.2} \
                 worst={worst:?}",
                sum_dev / n.max(1) as f64,
                max_dev
            );
        }
    }
}
