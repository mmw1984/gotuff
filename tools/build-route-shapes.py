#!/usr/bin/env python3
"""Build data/route-shapes.json.gz from the Hong Kong Community GTFS feed.

Each entry keys on the app's catalog route key (`OPERATOR|route|bound|service`
for KMB/CTB, `GMB|gov_route_id|direction_seq|` for green minibuses) and stores
the GTFS shape as a Google-encoded polyline plus, where the GTFS stop
sequence lines up with the catalog one, the median scheduled seconds for each
stop-to-stop segment. The app prefers these shapes (the same geometry the
Wheels tracker interpolates on) over the live Transport Department fetch.

Usage: tools/build-route-shapes.py hk.gtfs.zip
"""

import csv
import gzip
import io
import json
import math
import sys
import zipfile
from collections import defaultdict
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DATA = REPO / "data"


def load_catalog():
    stops, seqs = json.load(gzip.open(DATA / "route-stops.json.gz"))
    index = json.load(gzip.open(DATA / "route-index.json.gz"))
    return stops, seqs, index


def encode_polyline(points, precision=5):
    """Google encoded polyline of (lat, lon) tuples."""
    out = []
    last_lat = last_lon = 0
    factor = 10**precision
    for lat, lon in points:
        for value in (int(round(lat * factor)) - last_lat,
                      int(round(lon * factor)) - last_lon):
            value = ~(value << 1) if value < 0 else value << 1
            while value >= 0x20:
                out.append(chr((0x20 | (value & 0x1F)) + 63))
                value >>= 5
            out.append(chr(value + 63))
        last_lat = int(round(lat * factor))
        last_lon = int(round(lon * factor))
    return "".join(out)


def hhmmss(value):
    try:
        h, m, s = (int(part) for part in value.split(":"))
        return h * 3600 + m * 60 + s
    except (ValueError, AttributeError):
        return None


def ordered_match(ours, theirs):
    """Count of our stops that appear in the trip's stop list, in order."""
    remaining = list(theirs)
    matched = 0
    for stop in ours:
        try:
            at = remaining.index(stop)
            remaining = remaining[at + 1:]
            matched += 1
        except ValueError:
            pass
    return matched


def main():
    gtfs_path = sys.argv[1] if len(sys.argv) > 1 else "hk.gtfs.zip"
    catalog_stops, seqs, index = load_catalog()

    zf = zipfile.ZipFile(gtfs_path)
    trips = list(csv.DictReader(io.TextIOWrapper(zf.open("trips.txt"), "utf-8")))
    shapes = defaultdict(list)
    for row in csv.DictReader(io.TextIOWrapper(zf.open("shapes.txt"), "utf-8")):
        shapes[row["shape_id"]].append(
            (int(row["shape_pt_sequence"]),
             float(row["shape_pt_lat"]), float(row["shape_pt_lon"])))
    stop_times = defaultdict(list)
    for row in csv.DictReader(io.TextIOWrapper(zf.open("stop_times.txt"), "utf-8")):
        stop_times[row["trip_id"]].append(row)
    for rows in stop_times.values():
        rows.sort(key=lambda row: int(row["stop_sequence"]))

    trips_by_route = defaultdict(list)
    for trip in trips:
        if trip["shape_id"] in shapes:
            trips_by_route[trip["route_id"]].append(trip)

    # GMB catalog rows carry the display number + region the GTFS route id
    # needs (`GMB-NT-501C`), keyed by the gov route id the catalog uses.
    gmb_names = {}
    for row in index:
        if row[0] == "GMB":
            gmb_names.setdefault((row[1], row[2]), (row[8], row[3]))

    def hav(a, b):
        r = 6371008.8
        p1, p2 = math.radians(a[0]), math.radians(b[0])
        dl, dg = math.radians(b[0] - a[0]), math.radians(b[1] - a[1])
        h = math.sin(dl / 2) ** 2 + math.cos(p1) * math.cos(p2) * math.sin(dg / 2) ** 2
        return 2 * r * math.asin(min(1.0, math.sqrt(h)))

    out = {}
    stats = defaultdict(lambda: [0, 0])
    report = []

    def emit(key, stop_ids, route_ids, bound):
        stats_key = key.split("|")[0]
        stats[stats_key][0] += 1
        ours = list(stop_ids)
        prefix = {"KMB": "KMB-", "CTB": "CTB-", "GMB": "GMB-"}[key.split("|")[0]]
        mapped = [prefix + stop for stop in ours]
        best = None
        for route_id in route_ids:
            for trip in trips_by_route.get(route_id, []):
                stops_seq = [row["stop_id"] for row in stop_times.get(trip["trip_id"], [])]
                score = ordered_match(mapped, stops_seq)
                if best is None or score > best[0]:
                    best = (score, trip, stops_seq)
        if best is None or best[0] < max(3, int(len(ours) * 0.6)):
            report.append(f"miss {key} best={best[0] if best else 0}/{len(ours)}")
            return
        score, trip, stops_seq = best
        polyline = [(lat, lon) for _, lat, lon in sorted(shapes[trip["shape_id"]])]
        # The catalog first/last stops must sit at the shape's matching ends
        # — a feed trip sometimes runs our stop sequence backwards (circular
        # workings, the odd CTB/KMB leg convention), and an ordered stop
        # projection on a backwards line collapses to its far end.
        first = catalog_stops_by_id[ours[0]]
        last = catalog_stops_by_id[ours[-1]]
        fwd = hav(first, polyline[0]) + hav(last, polyline[-1])
        rev = hav(first, polyline[-1]) + hav(last, polyline[0])
        if rev < fwd:
            polyline.reverse()
        if min(fwd, rev) > 1200:
            report.append(f"far  {key} ends={min(fwd, rev):.0f}m")
            return
        # Scheduled seconds per catalog segment: walk the trip's stop_times
        # alongside our stop list, taking arrival diffs where consecutive
        # catalog stops both appear (in order) in the trip.
        secs = [None] * (len(ours) - 1)
        arrival = {row["stop_id"]: hhmmss(row["arrival_time"]) for row in stop_times[trip["trip_id"]]}
        pos = []
        cursor = 0
        for stop in mapped:
            try:
                at = stops_seq.index(stop, cursor)
                pos.append(at)
                cursor = at + 1
            except ValueError:
                pos.append(None)
        for i in range(len(ours) - 1):
            if pos[i] is not None and pos[i + 1] is not None:
                a = arrival.get(stops_seq[pos[i]])
                b = arrival.get(stops_seq[pos[i + 1]])
                if a is not None and b is not None and b > a:
                    secs[i] = b - a
        out[key] = (polyline, secs)
        stats[stats_key][1] += 1
        if bound:
            report.append(f"ok   {key} score={score}/{len(ours)} pts={len(polyline)}")

    catalog_stops_by_id = {row[0]: (row[3], row[4]) for row in catalog_stops}

    for op, route, bound, st, pairs in seqs:
        stop_ids = [catalog_stops[i][0] for _, i in pairs]
        if op in ("KMB", "CTB"):
            route_ids = [f"{op}-{route}"]
            if op == "CTB":
                route_ids.append(f"KMB-{route}")  # joint routes live under KMB-*
            key = f"{op}|{route}|{bound}|{st}"
            emit(key, stop_ids, route_ids, bound)
        elif op == "GMB":
            names = gmb_names.get((route, bound))
            if names is None:
                continue
            region, number = names
            emit(f"GMB|{route}|{bound}|", stop_ids, [f"GMB-{region}-{number}"], bound)

    # CTB joint fallback: emit CTB keys for routes the feed only carries as
    # KMB-*. The operators' bound letters need not agree (a CTB I leg can be
    # a KMB O leg), so both KMB shapes are scored against the CTB catalog
    # endpoints and the closer orientation wins. `secs` cannot be copied —
    # they index KMB's stop list, not CTB's — so they stay empty.
    joint_shapes = {}
    for key, (polyline, _) in out.items():
        if key.startswith("KMB|"):
            route, bound = key.split("|")[1:3]
            joint_shapes.setdefault(route, {})[bound] = polyline

    for op, route, bound, st, pairs in seqs:
        if op != "CTB":
            continue
        key = f"CTB|{route}|{bound}|{st}"
        if key in out or route not in joint_shapes:
            continue
        stop_ids = [catalog_stops[i][0] for _, i in pairs]
        first, last = catalog_stops_by_id[stop_ids[0]], catalog_stops_by_id[stop_ids[-1]]
        best = None
        for kmb_bound, polyline in joint_shapes[route].items():
            fwd = hav(first, polyline[0]) + hav(last, polyline[-1])
            rev = hav(first, polyline[-1]) + hav(last, polyline[0])
            candidate = min(fwd, rev)
            if best is None or candidate < best[0]:
                best = (candidate, polyline if fwd <= rev else polyline[::-1])
        if best is None or best[0] > 1200:
            report.append(f"far  {key} joint ends={best[0] if best else -1:.0f}m")
            continue
        out[key] = (best[1], [None] * (len(stop_ids) - 1))
        report.append(f"joint {key} ends={best[0]:.0f}m")

    payload = json.dumps(
        {key: [encode_polyline(points), secs] for key, (points, secs) in out.items()},
        separators=(",", ":"),
    ).encode()
    target = DATA / "route-shapes.json"
    target.write_bytes(payload)
    with gzip.open(f"{target}.gz", "wb", compresslevel=9) as fh:
        fh.write(payload)
    print(f"entries={len(out)} raw={len(payload)} gz={Path(str(target) + '.gz').stat().st_size}")
    for op in sorted(stats):
        print(f"  {op}: {stats[op][1]}/{stats[op][0]}")
    misses = [line for line in report if line.startswith(("miss", "far"))]
    print(f"unresolved: {len(misses)}")
    for line in report:
        if not line.startswith("ok"):
            print(" ", line)


if __name__ == "__main__":
    main()
