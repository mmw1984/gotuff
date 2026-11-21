#!/usr/bin/env python3
"""Regenerate the install-time route and stop data from published bulk feeds."""

import argparse
from collections import defaultdict
import gzip
import json
from pathlib import Path
import urllib.request
import xml.etree.ElementTree as ET

KMB = "https://data.etabus.gov.hk/v1/transport/kmb"
TD = "https://static.data.gov.hk/td"
SOURCES = {
    "kmb-routes": f"{KMB}/route/",
    "kmb-stops": f"{KMB}/stop",
    "kmb-route-stops": f"{KMB}/route-stop",
    "long-win": f"{TD}/routes-fares-xml/ROUTE_BUS.xml",
    "gmb": f"{TD}/routes-fares-geojson/JSON_GMB.json",
    "citybus-routes": "https://rt.data.gov.hk/v2/transport/citybus/route/CTB",
    "citybus-stops": "https://data.hkbus.app/routeFareList.min.json",
}


def generate(source):
    def data(key):
        return json.loads(source(key).decode("utf-8-sig"))["data"]

    routes, sequences, stops = {}, {}, {}
    long_win = {
        row.findtext("ROUTE_NAMEE")
        for row in ET.fromstring(source("long-win"))
        if "LWB" in row.findtext("COMPANY_CODE", "").split("+")
    }
    for row in data("kmb-routes"):
        key = ("KMB", row["route"], row["bound"], row["service_type"])
        routes[key] = [
            row["orig_tc"], row["dest_tc"], row["orig_en"], row["dest_en"],
            "", "", row["route"] in long_win, False,
        ]
    for row in data("kmb-stops"):
        stops["KMB", row["stop"]] = [
            row["name_tc"], row["name_en"], float(row["lat"]), float(row["long"]),
        ]
    for row in data("kmb-route-stops"):
        key = ("KMB", row["route"], row["bound"], row["service_type"])
        if key in routes:
            sequences.setdefault(key, []).append((int(row["seq"]), row["stop"]))

    ctb_routes = {row["route"]: row for row in data("citybus-routes")}
    ctb_catalog = json.loads(source("citybus-stops").decode("utf-8-sig"))
    ctb_candidates = defaultdict(list)
    for row in ctb_catalog["routeList"].values():
        code = row["route"]
        bound = row["bound"].get("ctb", "")
        ids = row["stops"].get("ctb")
        # OI/IO combine both legs, but the operator reports ETAs per bound.
        if code not in ctb_routes or bound not in ("O", "I") or not ids:
            continue
        key = ("CTB", code, bound, "1")
        official = ctb_routes[code]
        orig, dest = ("orig", "dest") if bound == "O" else ("dest", "orig")
        matches = sum(
            row[field]["zh"] == official[expected + "_tc"]
            for field, expected in (("orig", orig), ("dest", dest))
        )
        ctb_candidates[key].append((matches, len(ids), tuple(ids), row))

    for key, candidates in ctb_candidates.items():
        _, _, ids, row = max(candidates, key=lambda candidate: candidate[:3])
        joint_bound = row["bound"].get("kmb", "")
        if joint_bound:
            kmb_key = ("KMB", key[1], joint_bound, str(row["serviceType"]))
            if kmb_key in routes:
                routes[kmb_key][5] = key[2]
            else:
                joint_bound = ""
        routes[key] = [
            row["orig"]["zh"], row["dest"]["zh"],
            row["orig"]["en"], row["dest"]["en"],
            "", joint_bound, False, False,
        ]
        sequences[key] = list(enumerate(ids, start=1))
        for stop_id in ids:
            stop = ctb_catalog["stopList"][stop_id]
            stops["CTB", stop_id] = [
                stop["name"]["zh"], stop["name"]["en"],
                stop["location"]["lat"], stop["location"]["lng"],
            ]

    for code, row in ctb_routes.items():
        if code not in {key[1] for key in ctb_candidates}:
            # New routes without a published stop table use the operator API on open.
            routes["CTB", code, "O", "1"] = [
                row["orig_tc"], row["dest_tc"], row["orig_en"], row["dest_en"],
                "", "", False, False,
            ]

    for feature in json.loads(source("gmb").decode("utf-8-sig"))["features"]:
        p = feature["properties"]
        region = p["district"]
        if region not in ("HKI", "KLN", "NT"):
            continue
        stop_id = str(p["stopId"])
        key = ("GMB", str(p["routeId"]), str(p["routeSeq"]), p["routeNameE"])
        # The TD GeoJSON uses the same route IDs and sequence numbers as the GMB ETA API.
        reverse = p["routeSeq"] == 2
        orig, dest = ("locEnd", "locStart") if reverse else ("locStart", "locEnd")
        routes[key] = [
            p[orig + "NameC"], p[dest + "NameC"], p[orig + "NameE"], p[dest + "NameE"],
            region, "", False, p["specialType"] != 0,
        ]
        lon, lat = feature["geometry"]["coordinates"]
        stops.setdefault(("GMB", stop_id), [p["stopNameC"], p["stopNameE"], lat, lon])
        sequences.setdefault(key, []).append((p["stopSeq"], stop_id))

    for operator, min_routes, min_stops in [("KMB", 1400, 30000), ("CTB", 600, 15000), ("GMB", 900, 10000)]:
        assert sum(key[0] == operator for key in routes) >= min_routes, operator
        assert sum(len(rows) for key, rows in sequences.items() if key[0] == operator) >= min_stops, operator
    stop_ids = {key: i for i, key in enumerate(sorted(stops))}
    return (
        [[*key, *row] for key, row in sorted(routes.items())],
        (
            [[key[1], *stops[key]] for key in sorted(stops)],
            [
                [*key[:3], key[3] if key[0] != "GMB" else "",
                 [[seq, stop_ids[key[0], stop]] for seq, stop in sorted(set(rows))]]
                for key, rows in sorted(sequences.items())
            ],
        ),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-dir", type=Path,
                        help="Read saved responses named after the keys in SOURCES")
    args = parser.parse_args()

    def source(key):
        if args.source_dir:
            return (args.source_dir / key).read_bytes()
        request = urllib.request.Request(SOURCES[key], headers={"User-Agent": "HKTransit/data-build"})
        with urllib.request.urlopen(request, timeout=45) as response:
            return response.read()

    root = Path(__file__).resolve().parents[2]
    for name, data in zip(("route-index", "route-stops"), generate(source)):
        raw = json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode()
        (root / "data" / f"{name}.json.gz").write_bytes(gzip.compress(raw, compresslevel=9, mtime=0))


if __name__ == "__main__":
    main()
