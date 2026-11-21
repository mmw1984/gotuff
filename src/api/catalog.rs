use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    sync::LazyLock,
};

use flate2::read::GzDecoder;
use serde::{de::DeserializeOwned, Deserialize};

use super::{gmb, nearby::haversine_distance};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "UPPERCASE")]
pub enum Operator {
    Kmb,
    Ctb,
    Gmb,
}

#[derive(Debug, Deserialize)]
pub struct Route {
    pub operator: Operator,
    // The GMB API identifies a variant by its route ID, not its displayed number.
    pub id: String,
    pub direction: String,
    pub variant: String,
    pub origin: String,
    pub destination: String,
    pub origin_en: String,
    pub destination_en: String,
    pub region: String,
    pub joint_direction: String,
    pub long_win: bool,
    pub special: bool,
}

impl Route {
    pub fn number(&self) -> &str {
        if self.operator == Operator::Gmb {
            &self.variant
        } else {
            &self.id
        }
    }

    pub fn service_type(&self) -> &str {
        if self.operator == Operator::Gmb {
            ""
        } else {
            &self.variant
        }
    }

    fn key(&self) -> RouteKey {
        RouteKey {
            operator: self.operator,
            id: self.id.clone(),
            direction: self.direction.clone(),
            service_type: self.service_type().to_owned(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Stop {
    pub id: String,
    pub name_tc: String,
    pub name_en: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Deserialize, Eq, Hash, PartialEq)]
struct RouteKey {
    operator: Operator,
    id: String,
    direction: String,
    service_type: String,
}

type Sequences = HashMap<RouteKey, Vec<(u32, usize)>>;
type PackedSequence = (Operator, String, String, String, Vec<(u32, usize)>);
type PackedStops = (Vec<Stop>, Vec<PackedSequence>);
type StopServices = Vec<(usize, Vec<usize>)>;

struct Stops {
    stops: Vec<Stop>,
    sequences: Sequences,
    by_operator: HashMap<Operator, StopServices>,
}

static ROUTES: LazyLock<Vec<Route>> =
    LazyLock::new(|| unpack(include_bytes!("../../data/route-index.json.gz")));
type GmbVariants = HashMap<&'static str, HashMap<&'static str, Vec<gmb::RouteVariant>>>;
static GMB_VARIANTS: LazyLock<GmbVariants> = LazyLock::new(|| {
    let mut variants = BTreeMap::<_, BTreeMap<_, _>>::new();
    for route in ROUTES.iter().filter(|row| row.operator == Operator::Gmb) {
        let variant = variants
            .entry((route.region.as_str(), route.number()))
            .or_default()
            .entry((route.special, route.id.as_str()))
            .or_insert_with(|| gmb::RouteVariant {
                route_id: route.id.clone(),
                route_code: route.number().to_owned(),
                description_tc: if route.special {
                    "特別班次"
                } else {
                    "正常班次"
                }
                .to_owned(),
                directions: Vec::new(),
            });
        variant.directions.push(gmb::Direction {
            route_seq: route.direction.clone(),
            orig_tc: route.origin.clone(),
            dest_tc: route.destination.clone(),
            orig_en: route.origin_en.clone(),
            dest_en: route.destination_en.clone(),
        });
    }
    let mut by_region = GmbVariants::new();
    for ((region, number), variants) in variants {
        by_region
            .entry(region)
            .or_default()
            .insert(number, variants.into_values().collect());
    }
    by_region
});

static STOPS: LazyLock<Stops> = LazyLock::new(|| {
    let (stops, sequences): PackedStops = unpack(include_bytes!("../../data/route-stops.json.gz"));
    let sequences: Sequences = sequences
        .into_iter()
        .map(|(operator, id, direction, service_type, stops)| {
            (
                RouteKey {
                    operator,
                    id,
                    direction,
                    service_type,
                },
                stops,
            )
        })
        .collect();
    let mut memberships = HashMap::<Operator, BTreeMap<usize, Vec<usize>>>::new();
    for (index, route) in ROUTES.iter().enumerate() {
        if let Some(sequence) = sequences.get(&route.key()) {
            let memberships = memberships.entry(route.operator).or_default();
            for &(_, stop) in sequence {
                let routes = memberships.entry(stop).or_default();
                if routes.last() != Some(&index) {
                    routes.push(index);
                }
            }
        }
    }
    let by_operator = memberships
        .into_iter()
        .map(|(operator, stops)| (operator, stops.into_iter().collect()))
        .collect();
    Stops {
        stops,
        sequences,
        by_operator,
    }
});

fn unpack<T: DeserializeOwned>(snapshot: &[u8]) -> T {
    let mut json = Vec::new();
    GzDecoder::new(snapshot)
        .read_to_end(&mut json)
        .expect("valid bundled route archive");
    serde_json::from_slice(&json).expect("valid bundled route data")
}

pub fn routes() -> &'static [Route] {
    &ROUTES
}

pub fn gmb_variants(region: &str, number: &str) -> &'static [gmb::RouteVariant] {
    GMB_VARIANTS
        .get(region)
        .and_then(|region| region.get(number))
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub fn initialise_stops() {
    LazyLock::force(&STOPS);
    LazyLock::force(&GMB_VARIANTS);
}

pub fn route_stops(
    operator: Operator,
    id: &str,
    direction: &str,
    service_type: &str,
) -> Option<impl Iterator<Item = (u32, &'static Stop)>> {
    let key = RouteKey {
        operator,
        id: id.to_owned(),
        direction: direction.to_owned(),
        service_type: service_type.to_owned(),
    };
    let rows = STOPS.sequences.get(&key)?;
    Some(rows.iter().map(|&(seq, index)| (seq, &STOPS.stops[index])))
}

pub fn stop(operator: Operator, id: &str) -> Option<&'static Stop> {
    let entries = STOPS.by_operator.get(&operator)?;
    let index = entries
        .binary_search_by_key(&id, |&(index, _)| STOPS.stops[index].id.as_str())
        .ok()?;
    Some(&STOPS.stops[entries[index].0])
}

pub type NearbyStop = (&'static Stop, f64, &'static [usize]);

pub fn nearby(
    operator: Operator,
    lat: f64,
    lon: f64,
    radius: f64,
    limit: usize,
) -> Vec<NearbyStop> {
    let mut selected: Vec<_> = STOPS
        .by_operator
        .get(&operator)
        .into_iter()
        .flatten()
        .filter_map(|(id, services)| {
            let stop = &STOPS.stops[*id];
            let distance = haversine_distance(lat, lon, stop.lat, stop.lon);
            (distance <= radius).then_some((stop, distance, services.as_slice()))
        })
        .collect();
    selected.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.id.cmp(&b.0.id)));
    selected.truncate(limit);
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_routes_have_the_real_operator_stop_ids_and_sequences() {
        for (operator, id, direction, service, first, terminal, minimum) in [
            (
                Operator::Kmb,
                "1",
                "O",
                "1",
                "18492910339410B1",
                "竹園邨總站",
                20,
            ),
            (
                Operator::Ctb,
                "1",
                "O",
                "1",
                "001027",
                "中環 (港澳碼頭)",
                15,
            ),
            (Operator::Gmb, "2006408", "1", "", "20014489", "山頂", 5),
        ] {
            let stops: Vec<_> = route_stops(operator, id, direction, service)
                .unwrap()
                .collect();
            assert!(stops.len() >= minimum, "{operator:?} {id}");
            assert_eq!(stops[0].0, 1);
            assert_eq!(stops[0].1.id, first);
            assert!(stops[0].1.name_tc.contains(terminal), "{:?}", stops[0].1);
            assert!(!stops[0].1.name_en.is_empty());
            assert!(stops.windows(2).all(|pair| pair[0].0 < pair[1].0));
        }
    }

    #[test]
    fn citybus_return_leg_does_not_appear_in_outbound_timeline() {
        let stops = |bound| {
            route_stops(Operator::Ctb, "720", bound, "1")
                .unwrap()
                .map(|(_, stop)| stop.id.as_str())
                .collect::<Vec<_>>()
        };
        let outbound = stops("O");
        let inbound = stops("I");
        assert_eq!(outbound.first(), Some(&"003155"));
        assert_eq!(inbound.last(), Some(&"003155"));
        assert!(!outbound.contains(&"001030"));
        assert!(inbound.contains(&"001030"));
    }

    #[test]
    fn nearby_stops_include_routes_without_contacting_operators() {
        for operator in [Operator::Kmb, Operator::Ctb, Operator::Gmb] {
            let stops = nearby(operator, 22.285, 114.157, 500.0, 8);
            assert!(!stops.is_empty(), "{operator:?}");
            for (stop, distance, routes) in stops {
                assert!(distance <= 500.0);
                assert!(!routes.is_empty());
                assert_eq!(self::stop(operator, &stop.id).unwrap().id, stop.id);
            }
        }
    }

    #[test]
    fn gmb_variants_keep_region_and_numeric_service_identity() {
        let variants = gmb_variants("HKI", "1");
        assert!(variants.iter().any(|v| v.route_id == "2006408"));
        assert!(!gmb_variants("NT", "1")
            .iter()
            .any(|v| v.route_id == "2006408"));
    }
}
