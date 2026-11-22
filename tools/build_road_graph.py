#!/usr/bin/env python3
"""Extract a routable road graph from the bundled hong-kong.pmtiles.

Decodes the `roads` layer of the finest tile covering each z14 cell
(the archive mixes z13/z14/z15 by density), keeps drivable kinds
(minor_road / major_road), and emits a compact binary graph:

    magic  "HKRG" (4B)
    u32    node_count
    nodes  node_count x (i32 lat_e5, i32 lon_e5)      ~1 m grid
    u32    edge_count
    edges  edge_count x (u32 a, u32 b, u32 len_mm)    undirected

The whole blob is gzip-compressed: assets/datasets/road-graph.bin.gz
"""
import gzip
import math
import struct
import sys

import mapbox_vector_tile

PMTILES = "assets/hong-kong.pmtiles"
OUT = "assets/datasets/road-graph.bin.gz"
DRIVABLE = {"minor_road", "major_road", "highway"}
# Nodes closer than ~1 m are merged so tile-boundary clips and
# junction-shared OSM vertices collapse into one graph node.
QUANT = 1e-5


def read_varint(b, i):
    r = s = 0
    while True:
        r |= (b[i] & 0x7F) << s
        if not b[i] & 0x80:
            return r, i + 1
        s += 7
        i += 1


def d2xy(n, d):
    """Hilbert-curve index -> (x, y); mirrors pmtiles tile ids."""
    x = y = 0
    t = d
    s = 1
    while s < n:
        rx = 1 & (t // 2)
        ry = 1 & (t ^ rx)
        if ry == 0:
            if rx == 1:
                x = s - 1 - x
                y = s - 1 - y
            x, y = y, x
        x += s * rx
        y += s * ry
        t //= 4
        s *= 2
    return x, y


def tileid_to_zxy(tid):
    z = 0
    while ((1 << (2 * z + 2)) - 1) // 3 <= tid:
        z += 1
    acc = ((1 << (2 * z)) - 1) // 3
    x, y = d2xy(1 << z, tid - acc)
    return z, x, y


def tile_bounds(z, x, y):
    n = 2 ** z
    lon0 = x / n * 360.0 - 180.0
    lon1 = (x + 1) / n * 360.0 - 180.0
    # Web-Mercator latitude edges (y axis points down)
    lat_top = math.degrees(math.atan(math.sinh(math.pi * (1 - 2 * y / n))))
    lat_bot = math.degrees(math.atan(math.sinh(math.pi * (1 - 2 * (y + 1) / n))))
    return lon0, lon1, lat_top, lat_bot


def parse_dir(d):
    """One pmtiles directory -> [(tileid, run_length, length, offset)]."""
    i = 0
    num, i = read_varint(d, i)
    ids = []
    last = 0
    for _ in range(num):
        v, i = read_varint(d, i)
        last += v
        ids.append(last)
    runs = []
    for _ in range(num):
        v, i = read_varint(d, i)
        runs.append(v)
    lens = []
    for _ in range(num):
        v, i = read_varint(d, i)
        lens.append(v)
    offs = []
    last_end = 0
    for k in range(num):
        v, i = read_varint(d, i)
        real = last_end if v == 0 else v - 1
        last_end = real + lens[k]
        offs.append(real)
    return list(zip(ids, runs, lens, offs))


def load_entries(f):
    """Every tile entry in the archive, root + leaf directories.

    Entries with run_length == 0 point to leaf directories (offsets are
    relative to the leaf-directories section); their inner entries are
    ordinary tiles with offsets relative to the tile-data section.
    run_length > 1 means consecutive tileids share one blob; the caller
    expands the run.
    """
    h = f.read(127)
    root_off, root_len = struct.unpack("<QQ", h[8:24])
    leaf_off = struct.unpack("<Q", h[40:48])[0]
    tdo = struct.unpack("<Q", h[56:64])[0]
    f.seek(root_off)
    tiles = []
    for tid, run, ln, off in parse_dir(gzip.decompress(f.read(root_len))):
        if run > 0:
            tiles.append((tid, run, ln, off))
            continue
        f.seek(leaf_off + off)
        tiles.extend(parse_dir(gzip.decompress(f.read(ln))))
    return tdo, tiles


def collect_lines(feature):
    g = feature["geometry"]
    if g["type"] == "LineString":
        yield g["coordinates"]
    elif g["type"] == "MultiLineString":
        yield from g["coordinates"]


EXT = 4096.0


def clip_polyline(line):
    """Clip a tile-space polyline to [0, EXT]^2, dropping buffer overshoot.

    PMTiles road features carry a 64-unit buffer past each tile edge, and
    neighbouring tiles' copies of the same road then dangle as parallel
    stubs that never touch — the graph shatters per-tile. Clipping each
    copy at the exact tile boundary makes both sides end on the same
    crossing point, so the shared node merges the graph back together.
    """
    out = []
    cur = []
    for i in range(len(line)):
        px, py = line[i]
        inside = 0.0 <= px <= EXT and 0.0 <= py <= EXT
        if i > 0:
            ax, ay = line[i - 1]
            a_in = 0.0 <= ax <= EXT and 0.0 <= ay <= EXT
            # Crossing the box edge — Liang-Barsky on this segment.
            dx, dy = px - ax, py - ay
            t0, t1 = 0.0, 1.0
            for p, q in ((-dx, ax), (dx, EXT - ax), (-dy, ay), (dy, EXT - ay)):
                if p == 0:
                    if q < 0:
                        t0 = 2.0
                        break
                    continue
                t = q / p
                if p < 0:
                    t0 = max(t0, t)
                else:
                    t1 = min(t1, t)
            if a_in and not inside:
                if t1 < 1.0:
                    cur.append((ax + dx * t1, ay + dy * t1))
                    if len(cur) > 1:
                        out.append(cur)
                    cur = []
            elif not a_in and inside:
                if t0 > 0.0:
                    cur = [(ax + dx * t0, ay + dy * t0)]
            elif not a_in and not inside and t0 < t1:
                # Corner cut: out-of-bounds segment passing through the box.
                cur = [
                    (ax + dx * t0, ay + dy * t0),
                    (ax + dx * t1, ay + dy * t1),
                ]
        if inside:
            cur.append((px, py))
    if len(cur) > 1:
        out.append(cur)
    return out


def main():
    f = open(PMTILES, "rb")
    tdo, entries = load_entries(f)

    # The archive is a variable-zoom pyramid: dense areas carry z15 tiles,
    # sparse ones only z13/z14 — so a z14-only pass leaves whole districts
    # empty and the graph shatters. Index every entry by (z, x, y), then for
    # each z14-cell pick the finest covering tile(s).
    tiles = {}  # (z, x, y) -> (length, offset)
    for tid, run, ln, off in entries:
        for t in range(tid, tid + run):
            z, x, y = tileid_to_zxy(t)
            if 13 <= z <= 15:
                tiles.setdefault((z, x, y), (ln, off))

    s13 = {k[1:] for k in tiles if k[0] == 13}
    s14 = {k[1:] for k in tiles if k[0] == 14}
    s15 = {k[1:] for k in tiles if k[0] == 15}
    cells = set(s14)
    cells.update((x // 2, y // 2) for x, y in s15)
    for x, y in s13:
        cells.update((2 * x + dx, 2 * y + dy) for dx in (0, 1) for dy in (0, 1))

    chosen = []  # (z, x, y)
    for cx, cy in cells:
        kids = [
            (2 * cx + dx, 2 * cy + dy)
            for dx in (0, 1)
            for dy in (0, 1)
            if (2 * cx + dx, 2 * cy + dy) in s15
        ]
        if kids:
            chosen += [(15, x, y) for x, y in kids]
        elif (cx, cy) in s14:
            chosen.append((14, cx, cy))
        elif (cx // 2, cy // 2) in s13:
            chosen.append((13, cx // 2, cy // 2))
    chosen = sorted(set(chosen))

    node_ids = {}          # (lat_q, lon_q) -> index
    nodes = []             # (lat_q, lon_q)
    edges = set()          # (min_idx, max_idx)
    tiles_done = 0

    def node_at(lat, lon):
        q = (int(round(lat / QUANT)), int(round(lon / QUANT)))
        idx = node_ids.get(q)
        if idx is None:
            idx = len(nodes)
            node_ids[q] = idx
            nodes.append(q)
        return idx

    for z, x, y in chosen:
        ln, off = tiles[(z, x, y)]
        f.seek(tdo + off)
        try:
            tile = mapbox_vector_tile.decode(gzip.decompress(f.read(ln)))
        except Exception:
            continue
        feats = tile.get("roads", {}).get("features", [])
        if not feats:
            continue
        tiles_done += 1
        lon0, lon1, lat_top, lat_bot = tile_bounds(z, x, y)
        extent = tile["roads"].get("extent", 4096)
        for ft in feats:
            if ft["properties"].get("kind") not in DRIVABLE:
                continue
            for line in collect_lines(ft):
                for clipped in clip_polyline(line):
                    pts = [
                        (
                            lon0 + (px / extent) * (lon1 - lon0),
                            lat_top + (py / extent) * (lat_bot - lat_top),
                        )
                        for px, py in clipped
                    ]
                    # Render geometry lacks vertices at many junctions;
                    # densifying to ~15 m gives the 10 m spatial merge
                    # below a node to catch on every passing road.
                    densified = [pts[0]]
                    for (ax, ay), (bx, by) in zip(pts, pts[1:]):
                        span_m = math.hypot(
                            (bx - ax) * 111_320.0 * math.cos(math.radians(ay)),
                            (by - ay) * 111_320.0,
                        )
                        div = max(1, int(span_m / 15.0))
                        for k in range(1, div + 1):
                            densified.append(
                                (ax + (bx - ax) * k / div, ay + (by - ay) * k / div)
                            )
                    prev = None
                    for lon, lat in densified:
                        idx = node_at(lat, lon)
                        if prev is not None and prev != idx:
                            edges.add((min(prev, idx), max(prev, idx)))
                        prev = idx

    print(f"tiles: {tiles_done}  nodes: {len(nodes)}  edges: {len(edges)}")

    # Tile road lines are render geometry, not a routable network: junction
    # vertices rarely coincide exactly, so without stitching every street
    # ends up an isolated component. Union-find merge node pairs within
    # ~10 m — covers junction tolerance, tile-boundary clips and
    # cross-zoom vertex-grid differences.
    merge_m = 10.0
    merge_deg = merge_m / 111_320.0
    parent = list(range(len(nodes)))

    def find(i):
        while parent[i] != i:
            parent[i] = parent[parent[i]]
            i = parent[i]
        return i

    # `nodes` holds quantized ints (degrees / QUANT) — convert to degrees
    # for the spatial grid and to metres for the distance test.
    grid = {}
    for i, (la, lo) in enumerate(nodes):
        grid.setdefault(
            (int(la * QUANT / merge_deg), int(lo * QUANT / merge_deg)), []
        ).append(i)
    for i, (la, lo) in enumerate(nodes):
        ca, co = int(la * QUANT / merge_deg), int(lo * QUANT / merge_deg)
        for da in (-1, 0, 1):
            for do in (-1, 0, 1):
                for j in grid.get((ca + da, co + do), ()):
                    if j <= i:
                        continue
                    dla = (la - nodes[j][0]) * QUANT * 111_320.0
                    dlo = (lo - nodes[j][1]) * QUANT * 111_320.0 * math.cos(
                        math.radians(la * QUANT)
                    )
                    if dla * dla + dlo * dlo <= merge_m * merge_m:
                        parent[find(i)] = find(j)

    # Second pass: degree-1 dead ends are junction stubs the render clip
    # dropped short of the main road — stitch each to its nearest node
    # within ~30 m. Restricting to dead ends avoids merging parallel
    # carriageways, whose nodes all have degree >= 2.
    degree = [0] * len(nodes)
    for a, b in edges:
        degree[a] += 1
        degree[b] += 1
    stub_m = 30.0
    stubs = [i for i in range(len(nodes)) if degree[i] == 1]
    ring = math.ceil(stub_m / merge_m)
    for i in stubs:
        la, lo = nodes[i]
        ca, co = int(la * QUANT / merge_deg), int(lo * QUANT / merge_deg)
        best = None
        for da in range(-ring, ring + 1):
            for do in range(-ring, ring + 1):
                for j in grid.get((ca + da, co + do), ()):
                    if j == i:
                        continue
                    dla = (la - nodes[j][0]) * QUANT * 111_320.0
                    dlo = (lo - nodes[j][1]) * QUANT * 111_320.0 * math.cos(
                        math.radians(la * QUANT)
                    )
                    d2 = dla * dla + dlo * dlo
                    if d2 <= stub_m * stub_m and (best is None or d2 < best[0]):
                        best = (d2, j)
        if best is not None:
            parent[find(i)] = find(best[1])

    remap = {}
    merged = []
    for i in range(len(nodes)):
        r = find(i)
        idx = remap.get(r)
        if idx is None:
            idx = len(merged)
            remap[r] = idx
            merged.append(nodes[i])
    node_index = [remap[find(i)] for i in range(len(nodes))]
    nodes = merged
    edges = {
        (min(node_index[a], node_index[b]), max(node_index[a], node_index[b]))
        for a, b in edges
        if node_index[a] != node_index[b]
    }
    print(f"merged: nodes {len(nodes)} edges {len(edges)}")

    # Edge lengths in millimetres (haversine on quantized coords).
    def dist_mm(a, b):
        (la1, lo1), (la2, lo2) = nodes[a], nodes[b]
        p1, p2 = la1 * QUANT, la2 * QUANT
        o1, o2 = lo1 * QUANT, lo2 * QUANT
        dp, do = math.radians(p2 - p1), math.radians(o2 - o1)
        h_ = math.sin(dp / 2) ** 2 + math.cos(math.radians(p1)) * math.cos(
            math.radians(p2)
        ) * math.sin(do / 2) ** 2
        return int(2 * 6_371_008.8 * math.asin(math.sqrt(h_)) * 1000)

    blob = bytearray(b"HKRG")
    blob += struct.pack("<I", len(nodes))
    for la, lo in nodes:
        blob += struct.pack("<ii", la, lo)
    blob += struct.pack("<I", len(edges))
    for a, b in sorted(edges):
        blob += struct.pack("<III", a, b, dist_mm(a, b))

    out = gzip.compress(bytes(blob), compresslevel=9)
    with open(OUT, "wb") as w:
        w.write(out)
    print(f"wrote {OUT}: {len(out)} bytes (raw {len(blob)})")


if __name__ == "__main__":
    main()
