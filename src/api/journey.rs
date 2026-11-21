//! Network loaders for the on-device journey planner.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use futures::stream::{self, StreamExt, TryStreamExt};
use serde::Deserialize;

pub use hk_planner::*;

use super::{ctb, get_json, get_response, gmb, lrt, mtr, DataResponse};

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
}
