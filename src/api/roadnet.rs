//! Locally estimated road-following paths between a route's stops.
//!
//! The graph comes from `assets/datasets/road-graph.bin.gz`, extracted out of
//! the bundled PMTiles archive by `tools/build_road_graph.py` (z14 `roads`
//! layer, drivable kinds only). A provisional polyline drawn from this graph
//! already hugs real roads, so the route page shows something sensible in the
//! ~1 s before the true CSDI geometry lands — and still has a sane line when
//! no official shape exists at all.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::OnceLock;

const QUANT: f64 = 1e-5;
const SNAP_RADIUS_M: f64 = 600.0;
const CELL_DEG: f64 = 0.002;
const GRAPH_GZ: &[u8] = include_bytes!("../../assets/datasets/road-graph.bin.gz");

struct Graph {
    nodes: Vec<(f64, f64)>,
    offsets: Vec<u32>,
    targets: Vec<u32>,
    costs_mm: Vec<u32>,
    grid: HashMap<(i32, i32), Vec<u32>>,
}

fn haversine_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dlat, dlon) = ((b.0 - a.0).to_radians(), (b.1 - a.1).to_radians());
    let h = (dlat / 2.0).sin().powi(2)
        + a.0.to_radians().cos() * b.0.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6_371_008.8 * h.sqrt().asin()
}

fn graph() -> Option<&'static Graph> {
    static GRAPH: OnceLock<Option<Graph>> = OnceLock::new();
    GRAPH
        .get_or_init(|| {
            let raw = {
                use std::io::Read;
                let mut out = Vec::with_capacity(GRAPH_GZ.len() * 2);
                flate2::read::GzDecoder::new(GRAPH_GZ)
                    .read_to_end(&mut out)
                    .ok()?;
                out
            };
            let mut pos = 4usize;
            let take_u32 = |p: &mut usize| -> Option<u32> {
                let v = u32::from_le_bytes(raw.get(*p..*p + 4)?.try_into().ok()?);
                *p += 4;
                Some(v)
            };
            if raw.get(0..4)? != b"HKRG" {
                return None;
            }
            let n = take_u32(&mut pos)? as usize;
            let mut nodes = Vec::with_capacity(n);
            for _ in 0..n {
                let la = i32::from_le_bytes(raw.get(pos..pos + 4)?.try_into().ok()?);
                let lo = i32::from_le_bytes(raw.get(pos + 4..pos + 8)?.try_into().ok()?);
                pos += 8;
                nodes.push((la as f64 * QUANT, lo as f64 * QUANT));
            }
            let e = take_u32(&mut pos)? as usize;
            let mut degree = vec![0u32; n + 1];
            let mut flat = Vec::with_capacity(e * 2);
            for _ in 0..e {
                let a = take_u32(&mut pos)? as usize;
                let b = take_u32(&mut pos)? as usize;
                let len = take_u32(&mut pos)?;
                if a >= n || b >= n {
                    return None;
                }
                degree[a] += 1;
                degree[b] += 1;
                flat.push((a as u32, b as u32, len));
            }
            let mut offsets = vec![0u32; n + 1];
            for i in 0..n {
                offsets[i + 1] = offsets[i] + degree[i];
            }
            let mut fill = offsets.clone();
            let mut targets = vec![0u32; flat.len() * 2];
            let mut costs = vec![0u32; flat.len() * 2];
            for (a, b, len) in flat {
                let i = fill[a as usize] as usize;
                targets[i] = b;
                costs[i] = len;
                fill[a as usize] += 1;
                let j = fill[b as usize] as usize;
                targets[j] = a;
                costs[j] = len;
                fill[b as usize] += 1;
            }
            let mut grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
            for (i, &(la, lo)) in nodes.iter().enumerate() {
                grid.entry(((la / CELL_DEG) as i32, (lo / CELL_DEG) as i32))
                    .or_default()
                    .push(i as u32);
            }
            Some(Graph {
                nodes,
                offsets,
                targets,
                costs_mm: costs,
                grid,
            })
        })
        .as_ref()
}

impl Graph {
    /// Up to `k` nearest nodes within the snap radius, closest first. Tile
    /// road geometry is not a perfect routable network, so the absolute
    /// nearest node can sit on an isolated fragment — callers retry with
    /// the alternates before falling back to a chord.
    fn snap(&self, lat: f64, lon: f64, k: usize) -> Vec<u32> {
        let (cx, cy) = ((lat / CELL_DEG) as i32, (lon / CELL_DEG) as i32);
        let mut best: Vec<(u32, f64)> = Vec::with_capacity(k + 1);
        for ring in 0..=4i32 {
            for dx in -ring..=ring {
                for dy in -ring..=ring {
                    if dx.abs().max(dy.abs()) != ring {
                        continue;
                    }
                    let Some(ids) = self.grid.get(&(cx + dx, cy + dy)) else {
                        continue;
                    };
                    for &id in ids {
                        let d = haversine_m((lat, lon), self.nodes[id as usize]);
                        if d < SNAP_RADIUS_M && best.last().is_none_or(|&(_, bd)| d < bd) {
                            let pos = best.partition_point(|&(_, bd)| bd <= d);
                            best.insert(pos, (id, d));
                            best.truncate(k);
                        }
                    }
                }
            }
            if best.len() >= k && ring >= 2 {
                break;
            }
        }
        best.into_iter().map(|(id, _)| id).collect()
    }

    fn astar(&self, from: u32, to: u32, dist: &mut [f64], parent: &mut [u32]) -> Option<Vec<u32>> {
        struct State {
            est: f64,
            node: u32,
        }
        impl PartialEq for State {
            fn eq(&self, other: &Self) -> bool {
                self.est == other.est
            }
        }
        impl Eq for State {}
        impl PartialOrd for State {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for State {
            fn cmp(&self, other: &Self) -> Ordering {
                other
                    .est
                    .partial_cmp(&self.est)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| self.node.cmp(&other.node))
            }
        }
        if from == to {
            return Some(vec![from]);
        }
        let goal = self.nodes[to as usize];
        let mut heap = BinaryHeap::new();
        dist[from as usize] = 0.0;
        heap.push(State {
            est: 0.0,
            node: from,
        });
        while let Some(State { node, .. }) = heap.pop() {
            if node == to {
                let mut path = vec![to];
                let mut cur = to;
                while cur != from {
                    cur = parent[cur as usize];
                    path.push(cur);
                }
                path.reverse();
                return Some(path);
            }
            let base = dist[node as usize];
            for i in self.offsets[node as usize] as usize..self.offsets[node as usize + 1] as usize
            {
                let next = self.targets[i];
                let nd = base + self.costs_mm[i] as f64 / 1000.0;
                if nd + 1e-6 < dist[next as usize] {
                    dist[next as usize] = nd;
                    parent[next as usize] = node;
                    heap.push(State {
                        est: nd + haversine_m(self.nodes[next as usize], goal),
                        node: next,
                    });
                }
            }
        }
        None
    }
}

/// Estimated road-following polyline through `stops` (`(lat, lon)` pairs),
/// returned as `[lon, lat]` coordinates for the map. Consecutive stops are
/// snapped to the nearest road node and joined by shortest paths; pairs that
/// cannot be routed (disconnected graph, snap miss) fall back to a straight
/// chord so the line never disappears entirely.
pub fn estimate_path(stops: &[(f64, f64)]) -> Option<Vec<[f64; 2]>> {
    if stops.len() < 2 {
        return None;
    }
    let graph = graph()?;
    let mut dist = vec![f64::INFINITY; graph.nodes.len()];
    let mut parent = vec![u32::MAX; graph.nodes.len()];
    let mut out: Vec<[f64; 2]> = Vec::new();
    let snapped: Vec<Vec<u32>> = stops
        .iter()
        .map(|&(lat, lon)| graph.snap(lat, lon, 4))
        .collect();
    for (pair, snap_pair) in stops.windows(2).zip(snapped.windows(2)) {
        let (a, b) = (pair[0], pair[1]);
        let mut coords: Option<Vec<(f64, f64)>> = None;
        'snaps: for &sa in &snap_pair[0] {
            for &sb in &snap_pair[1] {
                dist.iter_mut().for_each(|d| *d = f64::INFINITY);
                if let Some(path) = graph.astar(sa, sb, &mut dist, &mut parent) {
                    coords = Some(path.iter().map(|&i| graph.nodes[i as usize]).collect());
                    break 'snaps;
                }
            }
        }
        for (i, (la, lo)) in coords.unwrap_or_else(|| vec![a, b]).into_iter().enumerate() {
            if i == 0 && !out.is_empty() {
                continue;
            }
            out.push([lo, la]);
        }
    }
    (out.len() >= 2).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_loads_and_has_hk_coverage() {
        let g = graph().expect("graph should decode");
        assert!(g.nodes.len() > 100_000);
        assert!(g.targets.len() > 100_000);
    }

    #[test]
    fn routes_between_two_wts_stops() {
        // Wong Tai Sin area: two stops ~1.5 km apart must produce a path that
        // follows roads — length should exceed the crow-flies distance but
        // stay within a sane multiple of it.
        let path = estimate_path(&[(22.3419, 114.1936), (22.3360, 114.2050)])
            .expect("a path should exist");
        assert!(path.len() > 10);
        let mut metres = 0.0;
        for w in path.windows(2) {
            metres += haversine_m((w[0][1], w[0][0]), (w[1][1], w[1][0]));
        }
        assert!(metres > 900.0 && metres < 6000.0, "path length {metres}m");
    }

    #[test]
    fn single_stop_returns_none() {
        assert!(estimate_path(&[(22.34, 114.19)]).is_none());
    }
}
