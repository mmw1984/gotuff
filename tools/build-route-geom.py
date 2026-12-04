#!/usr/bin/env python3
"""Build data/route-geom.bin: O(1)-indexed binary route geometry & pre-projected stops.

Combines:
  1. Community GTFS shapes (data/route-shapes.json.gz) — priority 1 for Wheels
     live-tracker progress alignment and scheduled segment_secs.
  2. Official Transport Department CSDI GeoJSON dumps (FB_ROUTE_LINE and
     GMB_ROUTE_LINE) — fills missing KMB/CTB/GMB routes.
  3. Build-time road-graph shortest path (assets/datasets/road-graph.bin.gz) —
     fills any remaining rare/special routes offline so the app never ships the
     5.8 MB road graph or runs A* on the UI thread.
  4. Light Rail routes from the app's Rust catalog, connected in stop order.

Every route's ordered stops are pre-projected onto its polyline at build time
(monotonic distance_along + snapped lat/lon), eliminating runtime O(stops*verts)
projection in both Rust and JS.

Binary format (HKRG2):
  Header (16B):
    magic         8B   b"HKRG2\\0\\0\\0"
    route_count   u32  little-endian
    keys_blob_len u32  little-endian
  Index (route_count * 16B, sorted by UTF-8 key):
    key_off       u32
    key_len       u16
    flags         u16  bit0=deflate, bits1..3=source (0=GTFS,1=CSDI,2=RoadGraph,3=Rail,4=StopToStop)
    data_off      u32
    data_len      u32
  Keys blob (keys_blob_len bytes): concatenated UTF-8 keys
  Payloads: per-route raw deflate stream containing:
    uvarint  point_count
    zigzag   delta (lat_e5, lon_e5) * point_count
    uvarint  stop_count
    for each stop:
      uvarint delta distance_along_dm (metres * 10, monotonic)
      zigzag  delta snapped_lat_e5
      zigzag  delta snapped_lon_e5
    uvarint  seg_secs_count
    for each seg:
      uvarint secs (0 = None, >0 = Some(secs))
"""

import argparse
import gzip
import heapq
import json
import math
import struct
import subprocess
import tempfile
import urllib.request
import zlib
from collections import defaultdict
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DATA = REPO / "data"

EARTH_RADIUS_M = 6_371_008.8
STOP_MATCH_TOLERANCE_M = 30.0
MAX_STOP_PROJECTION_M = 100.0
MAX_STOP_DISTANCE_ERROR_M = 2.0
QUANT = 1e5

CSDI_BUS_URL = "https://portal.csdi.gov.hk/server/rest/services/common/td_rcd_1638844988873_41214/MapServer/0/query"
CSDI_GMB_URL = "https://portal.csdi.gov.hk/server/rest/services/common/td_rcd_1697082463580_57453/MapServer/0/query"


def haversine_m(a, b):
    lat1, lat2 = math.radians(a[0]), math.radians(b[0])
    dlat = lat2 - lat1
    dlon = math.radians(b[1] - a[1])
    h = math.sin(dlat / 2) ** 2 + math.cos(lat1) * math.cos(lat2) * math.sin(dlon / 2) ** 2
    return 2.0 * EARTH_RADIUS_M * math.asin(min(1.0, math.sqrt(h)))


def local_xy(origin, pt):
    mean_lat = math.radians((origin[0] + pt[0]) / 2.0)
    x = math.radians(pt[1] - origin[1]) * math.cos(mean_lat) * EARTH_RADIUS_M
    y = math.radians(pt[0] - origin[0]) * EARTH_RADIUS_M
    return x, y


def decode_polyline(encoded):
    pts = []
    idx = 0
    lat = lon = 0
    b = encoded.encode("ascii")
    n = len(b)
    while idx < n:
        for is_lon in (False, True):
            res = shift = 0
            while True:
                v = b[idx] - 63
                idx += 1
                res |= (v & 0x1F) << shift
                shift += 5
                if v < 0x20:
                    break
            delta = ~(res >> 1) if (res & 1) else (res >> 1)
            if is_lon:
                lon += delta
            else:
                lat += delta
        pts.append((lat / QUANT, lon / QUANT))
    return pts


def cumulative_distances(shape):
    dists = []
    total = 0.0
    for i, pt in enumerate(shape):
        if i > 0:
            total += haversine_m(shape[i - 1], pt)
        dists.append(total)
    return dists


def point_at_distance(shape, dists, d):
    if not shape:
        return (0.0, 0.0)
    if d <= dists[0]:
        return shape[0]
    if d >= dists[-1]:
        return shape[-1]
    lo, hi = 0, len(dists) - 1
    while lo < hi:
        mid = (lo + hi) // 2
        if dists[mid] <= d:
            lo = mid + 1
        else:
            hi = mid
    end = lo
    start = end - 1
    span = dists[end] - dists[start]
    if span <= 0.0:
        return shape[start]
    t = (d - dists[start]) / span
    return (
        shape[start][0] + (shape[end][0] - shape[start][0]) * t,
        shape[start][1] + (shape[end][1] - shape[start][1]) * t,
    )


def project_stops_onto_shape(shape, dists, stops):
    """Exact port of src/api/shape.rs::project_stops_onto_shape."""
    n = min(len(shape), len(dists))
    if n == 0:
        return [(0.0, s) for s in stops]
    # Precompute segment local vectors
    segs = []
    for i in range(n - 1):
        a, b = shape[i], shape[i + 1]
        sx, sy = local_xy(a, b)
        segs.append((a, dists[i], dists[i + 1], sx, sy, sx * sx + sy * sy))

    previous = 0.0
    out = []
    for stop in stops:
        cands = []
        if n == 1:
            off = haversine_m(shape[0], stop)
            cands.append((dists[0], off, dists[0], dists[0]))
        else:
            for a, start_m, end_m, sx, sy, lsq in segs:
                if end_m < previous:
                    continue
                px, py = local_xy(a, stop)
                t = max(0.0, min(1.0, (px * sx + py * sy) / lsq)) if lsq > 0.0 else 0.0
                along = start_m + t * (end_m - start_m)
                if along < previous:
                    span = end_m - start_m
                    t2 = max(0.0, min(1.0, (previous - start_m) / span)) if span > 0.0 else 0.0
                    off = math.hypot(px - sx * t2, py - sy * t2)
                    cands.append((previous, off, start_m, end_m))
                else:
                    off = math.hypot(px - sx * t, py - sy * t)
                    cands.append((along, off, start_m, end_m))
        if not cands:
            snapped = point_at_distance(shape, dists, previous)
            out.append((previous, snapped))
            continue
        best_off = min(c[1] for c in cands)
        threshold = best_off + STOP_MATCH_TOLERANCE_M
        first = 0
        for idx, c in enumerate(cands):
            if c[1] <= threshold:
                first = idx
                break
        window_end = cands[first][0] + 2.0 * threshold
        best_along = previous
        best_win_off = float("inf")
        for c in cands[first:]:
            if c[2] > window_end:
                break
            if c[1] <= threshold and c[0] <= window_end and c[1] < best_win_off:
                best_win_off = c[1]
                best_along = c[0]
        previous = max(previous, best_along)
        snapped = point_at_distance(shape, dists, previous)
        out.append((previous, snapped))
    return out


def fetch_arcgis_all(url, cache_path, page_size=500):
    if cache_path.exists():
        return json.load(gzip.open(cache_path, "rt", encoding="utf-8"))["features"]
    feats = []
    offset = 0
    while True:
        q = f"{url}?where=1%3D1&outFields=*&outSR=4326&f=geojson&resultOffset={offset}&resultRecordCount={page_size}"
        req = urllib.request.Request(q, headers={"User-Agent": "hk-transit-app-builder/1.0"})
        with urllib.request.urlopen(req, timeout=60) as r:
            data = json.loads(r.read().decode("utf-8"))
        batch = data.get("features", [])
        feats.extend(batch)
        if len(batch) < page_size:
            break
        offset += page_size
    with gzip.open(cache_path, "wt", encoding="utf-8") as f:
        json.dump({"type": "FeatureCollection", "features": feats}, f)
    return feats


def geometry_to_polyline(geom):
    if not geom:
        return []
    gtype = geom.get("type")
    coords = geom.get("coordinates") or []
    pts = []
    if gtype == "LineString":
        for c in coords:
            pts.append((float(c[1]), float(c[0])))
    elif gtype == "MultiLineString":
        for seg in coords:
            for c in seg:
                pt = (float(c[1]), float(c[0]))
                if not pts or pts[-1] != pt:
                    pts.append(pt)
    return pts


def orient_polyline(pts, stop_coords):
    if len(pts) < 2 or len(stop_coords) < 2:
        return pts
    first, last = stop_coords[0], stop_coords[-1]
    fwd = haversine_m(first, pts[0]) + haversine_m(last, pts[-1])
    rev = haversine_m(first, pts[-1]) + haversine_m(last, pts[0])
    if rev < fwd:
        return list(reversed(pts))
    return pts


def score_candidate(pts, stop_coords):
    if len(pts) < 2 or not stop_coords:
        return float("inf")
    # Sample up to 6 evenly spaced stops + endpoints
    n = len(stop_coords)
    sample_idx = sorted(set([0, n - 1] + [int(i * (n - 1) / 5) for i in range(1, 5)]))
    # Endpoints weighted extra
    score = haversine_m(stop_coords[0], pts[0]) + haversine_m(stop_coords[-1], pts[-1])
    for si in sample_idx:
        s = stop_coords[si]
        best = min(haversine_m(s, p) for p in pts[::max(1, len(pts) // 80)])
        score += best
    return score


def quantized_point(point):
    return tuple(round(coord * QUANT) / QUANT for coord in point)


def has_merged_pins(stops, pins):
    by_pin = {}
    for stop, pin in zip(stops, pins):
        if haversine_m(stop, by_pin.setdefault(pin, stop)) > 2.0:
            return True
    return False


def checked_geometry(pts, stops):
    if len(pts) < 2 or len(stops) < 2:
        return None
    pts = [quantized_point(pt) for pt in pts]
    dists = cumulative_distances(pts)
    projected = project_stops_onto_shape(pts, dists, stops)
    pins = [quantized_point(snap) for _, snap in projected]
    if any(haversine_m(stop, pin) > MAX_STOP_PROJECTION_M for stop, pin in zip(stops, pins)):
        return None
    if has_merged_pins(stops, pins):
        return None
    last_distance, _ = projected[-1]
    if last_distance <= 0:
        return None
    trimmed = [pt for pt, dist in zip(pts, dists) if dist < last_distance]
    segment_start = dists[len(trimmed) - 1]
    final_span = haversine_m(trimmed[-1], pins[-1])
    trimmed.append(pins[-1])
    projected = [
        (segment_start + final_span * ((dist - segment_start) / (last_distance - segment_start))
         if dist > segment_start else dist, pin)
        for (dist, _), pin in zip(projected, pins)
    ]
    return trimmed, projected


def best_candidate(candidates, stops):
    if not stops:
        return None
    oriented = [orient_polyline(pts, stops) for pts in candidates]
    for pts in sorted(oriented, key=lambda pts: score_candidate(pts, stops)):
        if geometry := checked_geometry(pts, stops):
            return geometry
    return None


def stop_to_stop(stops):
    stops = [quantized_point(stop) for stop in stops]
    return stops, list(zip(cumulative_distances(stops), stops))


class RoadGraph:
    """Offline loader for assets/datasets/road-graph.bin.gz (build-time only)."""

    def __init__(self, path):
        raw = gzip.open(path, "rb").read()
        assert raw[:4] == b"HKRG"
        pos = 4
        (n,) = struct.unpack_from("<I", raw, pos)
        pos += 4
        self.nodes = []
        for _ in range(n):
            la, lo = struct.unpack_from("<ii", raw, pos)
            pos += 8
            self.nodes.append((la / QUANT, lo / QUANT))
        (e,) = struct.unpack_from("<I", raw, pos)
        pos += 4
        self.adj = [[] for _ in range(n)]
        for _ in range(e):
            a, b, length = struct.unpack_from("<III", raw, pos)
            pos += 12
            self.adj[a].append((b, length))
            self.adj[b].append((a, length))
        self.grid = defaultdict(list)
        self.cell = 0.002
        for i, (la, lo) in enumerate(self.nodes):
            self.grid[(int(la / self.cell), int(lo / self.cell))].append(i)

    def snap(self, lat, lon, k=4):
        cx, cy = int(lat / self.cell), int(lon / self.cell)
        best = []
        for ring in range(5):
            for dx in range(-ring, ring + 1):
                for dy in range(-ring, ring + 1):
                    if ring > 0 and abs(dx) < ring and abs(dy) < ring:
                        continue
                    for idx in self.grid.get((cx + dx, cy + dy), ()):
                        d = haversine_m((lat, lon), self.nodes[idx])
                        if d <= 600.0:
                            best.append((d, idx))
            if len(best) >= k:
                break
        best.sort()
        return [idx for _, idx in best[:k]]

    def shortest_path(self, start, goal):
        if start == goal:
            return [self.nodes[start]]
        goal_pt = self.nodes[goal]
        budget = max(haversine_m(self.nodes[start], goal_pt) * 4.5, 2500.0) * 1000.0
        pq = [(0.0, 0, start)]
        dist = {start: 0}
        prev = {}
        popped = 0
        while pq and popped < 40000:
            _, g, u = heapq.heappop(pq)
            popped += 1
            if u == goal:
                path = []
                cur = u
                while cur in prev:
                    path.append(self.nodes[cur])
                    cur = prev[cur]
                path.append(self.nodes[start])
                path.reverse()
                return path
            if g > dist.get(u, 1 << 60):
                continue
            for v, w in self.adj[u]:
                ng = g + w
                if ng > budget:
                    continue
                if ng < dist.get(v, 1 << 60):
                    dist[v] = ng
                    prev[v] = u
                    h = haversine_m(self.nodes[v], goal_pt) * 1000.0
                    heapq.heappush(pq, (ng + h, ng, v))
        return None

    def estimate_path(self, stops):
        if len(stops) < 2:
            return list(stops)
        snapped = [self.snap(lat, lon, 4) for lat, lon in stops]
        out = []
        for i in range(len(stops) - 1):
            seg = None
            for s in snapped[i]:
                for t in snapped[i + 1]:
                    seg = self.shortest_path(s, t)
                    if seg:
                        break
                if seg:
                    break
            if not seg:
                return []
            for pt in seg:
                if not out or out[-1] != pt:
                    out.append(pt)
        return out


def encode_uvarint(buf, v):
    assert v >= 0
    while v >= 0x80:
        buf.append((v & 0x7F) | 0x80)
        v >>= 7
    buf.append(v)


def encode_svarint(buf, v):
    zz = (v << 1) ^ (v >> 63)
    encode_uvarint(buf, zz)


def encode_route_payload(pts, projected_stops, seg_secs):
    buf = bytearray()
    encode_uvarint(buf, len(pts))
    prev_la = prev_lo = 0
    for lat, lon in pts:
        la = int(round(lat * QUANT))
        lo = int(round(lon * QUANT))
        encode_svarint(buf, la - prev_la)
        encode_svarint(buf, lo - prev_lo)
        prev_la, prev_lo = la, lo

    encode_uvarint(buf, len(projected_stops))
    prev_dm = 0
    prev_sla = prev_slo = 0
    for dist_m, (slat, slon) in projected_stops:
        dm = max(prev_dm, int(round(dist_m * 10.0)))
        encode_uvarint(buf, dm - prev_dm)
        prev_dm = dm
        sla = int(round(slat * QUANT))
        slo = int(round(slon * QUANT))
        encode_svarint(buf, sla - prev_sla)
        encode_svarint(buf, slo - prev_slo)
        prev_sla, prev_slo = sla, slo

    encode_uvarint(buf, len(seg_secs))
    for s in seg_secs:
        encode_uvarint(buf, int(s) if s is not None and s > 0 else 0)

    comp = zlib.compressobj(level=9, wbits=-15)
    return comp.compress(bytes(buf)) + comp.flush()


def route_stop_coordinates():
    stops_list, seqs = json.load(gzip.open(DATA / "route-stops.json.gz"))
    stop_coords_by_idx = [(float(s[3]), float(s[4])) for s in stops_list]
    return {
        f"{op}|{rid}|{direction}|{svc}": [stop_coords_by_idx[idx] for _, idx in stop_seq]
        for op, rid, direction, svc, stop_seq in seqs
    }


def light_rail_stop_coordinates():
    with tempfile.TemporaryDirectory() as tmp:
        exporter = Path(tmp) / "export-light-rail-stops"
        subprocess.run(
            ["rustc", "--edition=2021", str(REPO / "tools/export-light-rail-stops.rs"),
             "-o", str(exporter)],
            cwd=REPO,
            check=True,
        )
        exported = subprocess.check_output([str(exporter)], text=True)
    routes = defaultdict(list)
    for line in exported.splitlines():
        key, lat, lon = line.split("\t")
        routes[key].append((float(lat), float(lon)))
    return dict(routes)


def packed_geometry(path):
    raw = path.read_bytes()
    if raw[:8] != b"HKRG2\x00\x00\x00":
        raise ValueError("Invalid geometry pack header")
    count, _ = struct.unpack_from("<II", raw, 8)
    keys_start = 16 + count * 16
    for i in range(count):
        key_off, key_len, flags, data_off, data_len = struct.unpack_from("<IHHII", raw, 16 + i * 16)
        key = raw[keys_start + key_off:keys_start + key_off + key_len].decode()
        data = raw[data_off:data_off + data_len]
        if flags & 1:
            data = zlib.decompress(data, wbits=-15)
        pos = 0

        def uint():
            nonlocal pos
            value = shift = 0
            while True:
                byte = data[pos]
                pos += 1
                value |= (byte & 127) << shift
                if byte < 128:
                    return value
                shift += 7

        def sint():
            value = uint()
            return (value >> 1) ^ -(value & 1)

        points = []
        lat = lon = 0
        for _ in range(uint()):
            lat += sint()
            lon += sint()
            points.append((lat / QUANT, lon / QUANT))
        stops = []
        stop_distances = []
        lat = lon = 0
        distance_dm = 0
        for _ in range(uint()):
            distance_dm += uint()
            lat += sint()
            lon += sint()
            stops.append((lat / QUANT, lon / QUANT))
            stop_distances.append(distance_dm / 10)
        yield key, (flags >> 1) & 7, points, stops, stop_distances


def validate_pack(path, stops_by_key):
    ranked = []
    count = total_stops = missing = mismatched = violations = 0
    tails = distance_mismatches = 0
    worst_distance_error = 0.0
    fallbacks = invalid_fallbacks = merged = 0
    for key, source, points, snapped, stop_distances in packed_geometry(path):
        count += 1
        stops = stops_by_key.get(key)
        if not stops and not snapped:
            missing += 1
            continue
        if stops is None or len(stops) != len(snapped):
            print(f"{key}: incompatible stop counts ({len(stops or [])} vs {len(snapped)})")
            mismatched += 1
            continue
        total_stops += len(stops)
        offset, i = max((haversine_m(stop, snap), idx)
                        for idx, (stop, snap) in enumerate(zip(stops, snapped)))
        ranked.append((offset, key, i + 1))
        violations += offset > MAX_STOP_PROJECTION_M
        merged += has_merged_pins(stops, snapped)
        if source == 4:
            fallbacks += 1
            invalid_fallbacks += points != snapped
        elif not key.startswith("LRT|") and points == snapped:
            invalid_fallbacks += 1
        distances = cumulative_distances(points)
        if (not points or points[-1] != snapped[-1]
                or abs(distances[-1] - stop_distances[-1]) > 0.051):
            tails += 1
        if points:
            error = max(haversine_m(pin, point_at_distance(points, distances, dist))
                        for pin, dist in zip(snapped, stop_distances))
            worst_distance_error = max(worst_distance_error, error)
            distance_mismatches += error > MAX_STOP_DISTANCE_ERROR_M
    print(f"{path}: {count} routes, {total_stops} stops checked, {missing} routes without stops, "
          f"{mismatched} count mismatches, {violations} routes over {MAX_STOP_PROJECTION_M:g} m, "
          f"{tails} terminal geometry mismatches, {fallbacks} bus fallbacks, "
          f"{invalid_fallbacks} fallback flag mismatches, {merged} routes with merged pins, "
          f"{distance_mismatches} routes with stop distance errors "
          f"over {MAX_STOP_DISTANCE_ERROR_M:g} m (worst {worst_distance_error:.2f} m)")
    for offset, key, ordinal in sorted(ranked, reverse=True)[:10]:
        print(f"  {offset:8.2f} m  {key}  stop {ordinal}")
    return not (mismatched or violations or tails or invalid_fallbacks or merged or distance_mismatches)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gtfs-shapes", type=Path)
    parser.add_argument("--road-graph", type=Path)
    parser.add_argument("--cache-dir", type=Path)
    parser.add_argument("--output", type=Path, default=DATA / "route-geom.bin")
    parser.add_argument("--check", type=Path, metavar="PACK")
    args = parser.parse_args()
    seq_by_key = route_stop_coordinates()
    lrt_routes = light_rail_stop_coordinates()
    stops_by_key = seq_by_key | lrt_routes
    if args.check is not None:
        return 0 if validate_pack(args.check, stops_by_key) else 1
    if not all((args.gtfs_shapes, args.road_graph, args.cache_dir)):
        parser.error("building requires --gtfs-shapes, --road-graph and --cache-dir")
    index = json.load(gzip.open(DATA / "route-index.json.gz"))
    gtfs_shapes = json.load(gzip.open(args.gtfs_shapes))
    args.cache_dir.mkdir(parents=True, exist_ok=True)

    csdi_bus = fetch_arcgis_all(CSDI_BUS_URL, args.cache_dir / "csdi_bus.geojson.gz")
    csdi_gmb = fetch_arcgis_all(CSDI_GMB_URL, args.cache_dir / "csdi_gmb.geojson.gz")

    bus_by_name = defaultdict(list)
    for f in csdi_bus:
        p = f.get("properties") or {}
        pts = geometry_to_polyline(f.get("geometry"))
        if len(pts) < 2:
            continue
        rname = str(p.get("ROUTE_NAMEE") or "").strip().upper()
        co = str(p.get("COMPANY_CODE") or "").strip().upper()
        seq = str(p.get("ROUTE_SEQ") or "")
        bus_by_name[rname].append((co, seq, pts))

    gmb_by_id = defaultdict(list)
    gmb_by_name = defaultdict(list)
    for f in csdi_gmb:
        p = f.get("properties") or {}
        pts = geometry_to_polyline(f.get("geometry"))
        if len(pts) < 2:
            continue
        rid = str(p.get("ROUTE_ID") or "")
        rname = str(p.get("ROUTE_NAME") or "").strip().upper()
        seq = str(p.get("ROUTE_SEQ") or "")
        gmb_by_id[(rid, seq)].append(pts)
        gmb_by_id[(rid, "*")].append(pts)
        gmb_by_name[(rname, seq)].append(pts)
        gmb_by_name[(rname, "*")].append(pts)

    road_graph = None
    def get_road_graph():
        nonlocal road_graph
        if road_graph is None:
            print("Loading road-graph.bin.gz for build-time fallback...")
            road_graph = RoadGraph(args.road_graph)
        return road_graph

    entries = {}  # key -> (source_code, pts, projected_stops, seg_secs)
    counts = defaultdict(int)

    for row in index:
        op = row[0]
        if op == "GMB":
            rid, seq, num = row[1], row[2], row[3].upper()
            key = f"GMB|{rid}|{seq}|"
        else:
            num, bound, svc = row[1], row[2], row[3]
            key = f"{op}|{num}|{bound}|{svc}"

        stop_coords = seq_by_key.get(key, [])

        # Priority 1: Community GTFS
        seg_secs = []
        if key in gtfs_shapes:
            enc, seg_secs = gtfs_shapes[key]
            seg_secs = seg_secs or []
            pts = decode_polyline(enc)
            if geometry := checked_geometry(pts, stop_coords):
                pts, projected = geometry
                entries[key] = (0, pts, projected, seg_secs)
                counts["gtfs"] += 1
                continue

        # Priority 2: Official CSDI
        if op == "GMB":
            groups = (
                gmb_by_id.get((rid, seq), []),
                gmb_by_id.get((rid, "*"), []),
                gmb_by_name.get((num, seq), []),
                gmb_by_name.get((num, "*"), []),
            )
        else:
            want_seq = "1" if bound == "O" else "2"
            co_codes = {"KMB": ("KMB", "LWB", "KMB+CTB", "KMB+NWFB"), "CTB": ("CTB", "NWFB", "KMB+CTB", "KMB+NWFB")}[op]
            all_for_route = bus_by_name.get(num.upper(), [])
            # Prefer matching company + seq, then matching company, then any matching route
            groups = (
                [pts for co, s, pts in all_for_route if predicate(co, s)]
                for predicate in (
                    lambda co, s: any(c in co for c in co_codes) and s == want_seq,
                    lambda co, s: any(c in co for c in co_codes),
                    lambda co, s: s == want_seq,
                    lambda co, s: True,
                )
            )
        tried = set()
        for group in groups:
            candidates = [pts for pts in group if id(pts) not in tried]
            tried.update(map(id, candidates))
            if match := best_candidate(candidates, stop_coords):
                pts, projected = match
                entries[key] = (1, pts, projected, seg_secs)
                counts["csdi"] += 1
                break
        if key in entries:
            continue

        # Priority 3: Build-time road graph fallback
        if len(stop_coords) >= 2:
            est = get_road_graph().estimate_path(stop_coords)
            if geometry := checked_geometry(est, stop_coords):
                pts, projected = geometry
                entries[key] = (2, pts, projected, seg_secs)
                counts["roadgraph"] += 1
            else:
                pts, projected = stop_to_stop(stop_coords)
                entries[key] = (4, pts, projected, seg_secs)
                counts["stop_to_stop"] += 1
            continue

        counts["skipped"] += 1

    # Also include any GTFS shapes whose keys weren't in route-index (just in case)
    for key, (enc, seg_secs) in gtfs_shapes.items():
        if key not in entries:
            pts = decode_polyline(enc)
            if geometry := checked_geometry(pts, seq_by_key.get(key, [])):
                pts, projected = geometry
                entries[key] = (0, pts, projected, seg_secs or [])
                counts["gtfs_extra"] += 1

    # Light Rail has no bundled track geometry; connect the stations directly.
    for key, coords in lrt_routes.items():
        pts, projected = stop_to_stop(coords)
        entries[key] = (3, pts, projected, [])
        counts["lrt"] += 1

    print(f"Prepared {len(entries)} routes: {dict(counts)}")

    # Project stops and encode payloads
    sorted_keys = sorted(entries.keys())
    encoded_records = []
    keys_blob = bytearray()
    for i, key in enumerate(sorted_keys):
        src_code, pts, projected, seg_secs = entries[key]
        payload = encode_route_payload(pts, projected, seg_secs)
        kb = key.encode("utf-8")
        koff = len(keys_blob)
        keys_blob.extend(kb)
        flags = 1 | ((src_code & 0x7) << 1)  # bit 0 = raw deflate
        encoded_records.append((koff, len(kb), flags, payload))
        if (i + 1) % 500 == 0:
            print(f"  encoded {i + 1}/{len(sorted_keys)} routes...")

    header_size = 16
    index_size = len(encoded_records) * 16
    data_start = header_size + index_size + len(keys_blob)

    out_path = args.output
    with open(out_path, "wb") as f:
        f.write(b"HKRG2\x00\x00\x00")
        f.write(struct.pack("<II", len(encoded_records), len(keys_blob)))
        cur_off = data_start
        for koff, klen, flags, payload in encoded_records:
            f.write(struct.pack("<IHHI", koff, klen, flags, cur_off))
            # Wait: 4+2+2+4 = 12 bytes, add data_len u32 -> 16 bytes
            f.write(struct.pack("<I", len(payload)))
            cur_off += len(payload)
        f.write(keys_blob)
        for _, _, _, payload in encoded_records:
            f.write(payload)

    size_kb = out_path.stat().st_size / 1024
    print(f"Wrote {out_path}: {size_kb:.1f} KB ({len(encoded_records)} routes)")


if __name__ == "__main__":
    raise SystemExit(main())
