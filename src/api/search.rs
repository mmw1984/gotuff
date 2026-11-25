use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dioxus::core::{spawn_forever, Runtime};
use futures::lock::Mutex as AsyncMutex;
use futures::stream::{self, StreamExt, TryStreamExt};
use futures_timer::Delay;
use serde::Deserialize;

use super::{catalog, client_builder, ctb, get_response_with, kmb, mtr, rail_data};

const CATALOG: &str = "https://data.hkbus.app/routeFareList.min.json";
const CATALOG_MIRROR: &str = "https://hkbus.github.io/hk-bus-crawling/routeFareList.min.json";
const BUS_METADATA: &str = "https://static.data.gov.hk/td/routes-fares-xml/ROUTE_BUS.xml";
const GMB_METADATA: &str = "https://static.data.gov.hk/td/routes-fares-xml/ROUTE_GMB.xml";
const REFRESH_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);

static INDEX: Mutex<Option<Arc<[SearchRoute]>>> = Mutex::new(None);
static INITIAL_LOAD: AsyncMutex<()> = AsyncMutex::new(());
static REFRESH_TASK: AsyncMutex<()> = AsyncMutex::new(());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRoute {
    pub route: String,
    /// KMB, LWB, CTB, NLB, GMB, MTR, or LRT.
    pub operator: &'static str,
    pub operator_colour: &'static str,
    pub origin: String,
    pub destination: String,
    pub origin_en: String,
    pub destination_en: String,
    /// The presence of a second operator indicates joint service.
    pub joint_operator: Option<&'static str>,
    pub joint_operator_colour: Option<&'static str>,
    pub joint_direction: Option<String>,
    /// Bus/LRT bound (O/I, or OI/IO for CTB loops), GMB sequence (1/2), or MTR direction.
    pub direction: String,
    pub service_type: String,
    /// GMB or NLB provider route ID.
    pub route_id: Option<String>,
    /// GMB region (HKI, KLN, or NT).
    pub region: Option<String>,
}

pub fn bundled_index() -> Arc<[SearchRoute]> {
    static ROUTES: std::sync::LazyLock<Arc<[SearchRoute]>> = std::sync::LazyLock::new(|| {
        catalog::routes()
            .iter()
            .map(|row| {
                let (operator, joint) = match row.operator {
                    catalog::Operator::Kmb => (if row.long_win { "LWB" } else { "KMB" }, "CTB"),
                    catalog::Operator::Ctb => ("CTB", "KMB"),
                    catalog::Operator::Gmb => ("GMB", ""),
                };
                let joint_operator = (!row.joint_direction.is_empty()).then_some(joint);
                SearchRoute {
                    operator,
                    operator_colour: operator_colour(operator, row.number()),
                    route: row.number().to_owned(),
                    origin: row.origin.clone(),
                    destination: row.destination.clone(),
                    origin_en: row.origin_en.clone(),
                    destination_en: row.destination_en.clone(),
                    joint_operator,
                    joint_operator_colour: joint_operator
                        .map(|code| operator_colour(code, row.number())),
                    joint_direction: joint_operator.map(|_| row.joint_direction.clone()),
                    direction: row.direction.clone(),
                    service_type: row.service_type().to_owned(),
                    route_id: (row.operator == catalog::Operator::Gmb).then(|| row.id.clone()),
                    region: (row.operator == catalog::Operator::Gmb).then(|| row.region.clone()),
                }
            })
            .chain(rail_tram_rows())
            .collect()
    });
    Arc::clone(&ROUTES)
}

/// MTR, Light Rail and Tram routes synthesized from bundled rail data so they
/// are searchable offline and merged into the fetched catalog snapshot.
fn rail_tram_rows() -> Vec<SearchRoute> {
    let rail_row = |operator: &'static str,
                    colour: &'static str,
                    route: &str,
                    origin: &str,
                    destination: &str,
                    origin_en: &str,
                    destination_en: &str,
                    direction: &str| SearchRoute {
        route: route.to_owned(),
        operator,
        operator_colour: colour,
        origin: origin.to_owned(),
        destination: destination.to_owned(),
        origin_en: origin_en.to_owned(),
        destination_en: destination_en.to_owned(),
        joint_operator: None,
        joint_operator_colour: None,
        joint_direction: None,
        direction: direction.to_owned(),
        service_type: String::new(),
        route_id: None,
        region: None,
    };
    let mut rows = Vec::new();
    for line in rail_data::MTR_LINES {
        let station = |code: &str| {
            rail_data::mtr_station(code)
                .map(|station| (station.name_zh, station.name_en))
                .unwrap_or(("", ""))
        };
        let (origin, origin_en) = line
            .stations
            .first()
            .map(|code| station(code))
            .unwrap_or_default();
        let (destination, destination_en) = line
            .stations
            .last()
            .map(|code| station(code))
            .unwrap_or_default();
        rows.push(rail_row(
            "MTR",
            line.colour,
            line.code,
            origin,
            destination,
            origin_en,
            destination_en,
            "DT",
        ));
        // One row per branch so branch termini (落馬洲, 康城, …) also match.
        for branch in line.branches {
            let (term, term_en) = branch
                .stations
                .last()
                .map(|code| station(code))
                .unwrap_or_default();
            rows.push(rail_row(
                "MTR",
                line.colour,
                line.code,
                origin,
                term,
                origin_en,
                term_en,
                "DT",
            ));
        }
    }
    for route in rail_data::LIGHT_RAIL_ROUTES {
        let terminus = |direction: u8| {
            rail_data::light_rail_stops_on_route(route.route, direction)
                .last()
                .map(|stop| (stop.name_zh, stop.name_en))
                .unwrap_or_default()
        };
        let (origin, origin_en) = terminus(1);
        let (destination, destination_en) = terminus(2);
        rows.push(rail_row(
            "LRT",
            "#D3A809",
            route.route,
            origin,
            destination,
            origin_en,
            destination_en,
            "1",
        ));
    }
    rows.push(rail_row(
        "TRAM",
        "#005a33",
        "TRAM",
        "電車",
        "叮叮",
        "Hong Kong Tramways",
        "Ding Ding",
        "E",
    ));
    rows
}

/// Load the route index once per app process. Calls share the same in-flight
/// initial load and receive a cheap snapshot of all indexed routes.
///
/// In Dioxus, a root-scope task refreshes the cache daily and retries failures.
/// Existing snapshots stay usable. Call again to get the latest snapshot.
pub async fn route_index() -> Result<Arc<[SearchRoute]>, String> {
    let snapshot = if let Some(snapshot) = cached_index() {
        snapshot
    } else {
        let _load = INITIAL_LOAD.lock().await;
        match cached_index() {
            Some(snapshot) => snapshot,
            None => update_index().await?,
        }
    };
    if Runtime::try_current().is_some() {
        if let Some(refresh) = REFRESH_TASK.try_lock() {
            spawn_forever(async move {
                let _refresh = refresh;
                let mut interval = REFRESH_INTERVAL;
                loop {
                    Delay::new(interval).await;
                    interval = if update_index().await.is_ok() {
                        REFRESH_INTERVAL
                    } else {
                        RETRY_INTERVAL
                    };
                }
            });
        }
    }
    Ok(snapshot)
}

fn cached_index() -> Option<Arc<[SearchRoute]>> {
    INDEX.lock().unwrap().clone()
}

async fn update_index() -> Result<Arc<[SearchRoute]>, String> {
    let mut routes = fetch_routes().await?;
    // Keep synthesized rail rows for anything the catalog lacks (e.g. tram),
    // without duplicating MTR/LRT rows the catalog already provides.
    let existing: HashSet<(String, String)> = routes
        .iter()
        .map(|row| (row.operator.to_owned(), row.route.clone()))
        .collect();
    routes.extend(
        rail_tram_rows()
            .into_iter()
            .filter(|row| !existing.contains(&(row.operator.to_owned(), row.route.clone()))),
    );
    let snapshot: Arc<[SearchRoute]> = routes.into();
    *INDEX.lock().unwrap() = Some(Arc::clone(&snapshot));
    Ok(snapshot)
}

/// Match every route by number, then by terminal or MTR line name.
/// An empty query returns the whole index.
pub fn search_routes<'a>(routes: &'a [SearchRoute], query: &str) -> Vec<&'a SearchRoute> {
    let query = query.trim().to_ascii_uppercase();
    let mut matches: Vec<_> = routes
        .iter()
        .filter_map(|row| {
            let number = &row.route;
            let rank = if number == &query {
                0
            } else if number.starts_with(&query) {
                1
            } else if number.contains(&query) {
                2
            } else if [
                row.origin.as_str(),
                &row.destination,
                &row.origin_en,
                &row.destination_en,
            ]
            .into_iter()
            .any(|name| name.to_ascii_uppercase().contains(&query))
                || (row.operator == "MTR"
                    && rail_data::mtr_line(number).is_some_and(|line| {
                        line.name_zh.contains(&query)
                            || line.name_en.to_ascii_uppercase().contains(&query)
                    }))
            {
                3
            } else {
                return None;
            };
            Some((rank, row))
        })
        .collect();
    matches.sort_by_key(|&(rank, row)| {
        (
            rank,
            row.route.as_str(),
            operator_order(row.operator),
            direction_order(&row.direction),
            row.region.as_deref(),
            row.service_type.as_str(),
        )
    });
    matches.into_iter().map(|(_, row)| row).collect()
}

/// Return the uppercase letters and digits that can extend the route prefix.
pub fn valid_keypad_keys(routes: &[SearchRoute], prefix: &str) -> BTreeSet<char> {
    let prefix = prefix.trim().to_ascii_uppercase();
    routes
        .iter()
        .filter_map(|row| row.route.strip_prefix(&prefix)?.chars().next())
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

fn operator_order(operator: &str) -> u8 {
    match operator {
        "KMB" | "LWB" => 0,
        "CTB" => 1,
        "NLB" => 2,
        "GMB" => 3,
        "MTR" => 4,
        _ => 5,
    }
}

fn operator_colour(operator: &str, route: &str) -> &'static str {
    match operator {
        "KMB" => "#d72638",
        "LWB" => "#e87823",
        "CTB" => "#ffd640",
        "NLB" => "#009b76",
        "GMB" => "#16834c",
        "MTR" => mtr::line_colour(route),
        "LRT" => "#b07b37",
        _ => unreachable!("unknown search operator"),
    }
}

fn direction_order(direction: &str) -> (u8, &str) {
    let rank = match direction {
        "O" | "OI" | "1" | "DT" => 0,
        "I" | "IO" | "2" | "UT" => 1,
        _ => 2,
    };
    (rank, direction)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    route_list: BTreeMap<String, CatalogRoute>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogRoute {
    route: String,
    co: Vec<String>,
    bound: BTreeMap<String, String>,
    orig: Terminal,
    dest: Terminal,
    #[serde(deserialize_with = "super::deserialize_string")]
    service_type: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    gtfs_id: String,
    #[serde(default, deserialize_with = "super::deserialize_string")]
    nlb_id: String,
}

#[derive(Deserialize)]
struct Terminal {
    zh: String,
    en: String,
}

impl Catalog {
    fn into_routes(
        self,
        long_win: &HashSet<&str>,
        regions: &BTreeMap<&str, &str>,
    ) -> Vec<SearchRoute> {
        self.route_list
            .into_values()
            .filter_map(|row| row.into_route(long_win, regions))
            .collect()
    }
}

impl CatalogRoute {
    fn into_route(
        self,
        long_win: &HashSet<&str>,
        regions: &BTreeMap<&str, &str>,
    ) -> Option<SearchRoute> {
        let route = self.route.trim().to_ascii_uppercase();
        if route.is_empty() {
            return None;
        }
        let operator_code = |code: &str| match code {
            "kmb" if long_win.contains(route.as_str()) => Some("LWB"),
            "kmb" => Some("KMB"),
            "ctb" => Some("CTB"),
            "nlb" => Some("NLB"),
            "gmb" => Some("GMB"),
            "mtr" => Some("MTR"),
            "lightRail" => Some("LRT"),
            _ => None,
        };
        // The catalog can name two operators on a route variant whose bound
        // exists in only one operator's ETA feed. Use that operator to open it.
        let primary = self.co.iter().find(|code| self.bound.contains_key(*code))?;
        let operator = operator_code(primary)?;
        let joint = self.co.iter().find(|code| *code != primary);
        let joint_operator = joint.and_then(|code| operator_code(code));
        let mut direction = self.bound[primary].clone();
        let region = if operator == "GMB" {
            direction = if direction == "O" { "1" } else { "2" }.to_owned();
            regions
                .get(self.gtfs_id.as_str())
                .map(|region| (*region).to_owned())
        } else {
            None
        };
        let route_id = match operator {
            "GMB" if !self.gtfs_id.is_empty() => Some(self.gtfs_id),
            "NLB" if !self.nlb_id.is_empty() => Some(self.nlb_id),
            _ => None,
        };

        Some(SearchRoute {
            operator_colour: operator_colour(operator, &route),
            joint_operator_colour: joint_operator.map(|code| operator_colour(code, &route)),
            joint_direction: joint.and_then(|code| self.bound.get(code)).cloned(),
            route,
            operator,
            joint_operator,
            origin: self.orig.zh,
            destination: self.dest.zh,
            origin_en: self.orig.en,
            destination_en: self.dest.en,
            direction,
            service_type: self.service_type,
            region,
            route_id,
        })
    }
}

fn long_win_routes(xml: &str) -> HashSet<&str> {
    xml.split("<ROUTE>")
        .skip(1)
        .filter_map(|record| {
            let record = record.split_once("</ROUTE>")?.0;
            let operators = xml_field(record, "COMPANY_CODE")?;
            operators
                .split('+')
                .any(|code| code == "LWB")
                .then(|| xml_field(record, "ROUTE_NAMEE"))
                .flatten()
        })
        .collect()
}

fn gmb_regions(xml: &str) -> BTreeMap<&str, &str> {
    xml.split("<ROUTE>")
        .skip(1)
        .filter_map(|record| {
            let record = record.split_once("</ROUTE>")?.0;
            let route_id = xml_field(record, "ROUTE_ID")?;
            let region = xml_field(record, "DISTRICT")?;
            matches!(region, "HKI" | "KLN" | "NT").then_some((route_id, region))
        })
        .collect()
}

// The TD master tables are flat XML records. Read only the ASCII identifier
// fields, which do not contain XML entities.
fn xml_field<'a>(record: &'a str, field: &str) -> Option<&'a str> {
    let value = record.split_once(&format!("<{field}>"))?.1;
    Some(value.split_once(&format!("</{field}>"))?.0.trim())
}

async fn fetch_routes() -> Result<Vec<SearchRoute>, String> {
    let client = client_builder(Duration::from_secs(10), Duration::from_secs(30))
        .build()
        .map_err(|error| error.to_string())?;
    let (catalog, bus_xml, gmb_xml, kmb_routes, ctb_routes) = futures::try_join!(
        fetch_catalog(&client),
        fetch_text(&client, BUS_METADATA),
        fetch_text(&client, GMB_METADATA),
        kmb::routes(),
        ctb::routes(),
    )?;
    let long_win = long_win_routes(&bus_xml);
    let regions = gmb_regions(&gmb_xml);
    if long_win.is_empty() || regions.is_empty() || catalog.route_list.is_empty() {
        return Err("路線索引資料不完整".to_owned());
    }
    let mut rows = catalog.into_routes(&long_win, &regions);
    add_new_kmb_routes(&mut rows, kmb_routes, &long_win);
    add_new_ctb_routes(&mut rows, ctb_routes).await?;
    Ok(rows)
}

async fn fetch_text(client: &reqwest::Client, url: &str) -> Result<String, String> {
    get_response_with(client, url)
        .await?
        .text()
        .await
        .map_err(|error| error.to_string())
}

async fn fetch_catalog(client: &reqwest::Client) -> Result<Catalog, String> {
    async fn fetch(client: &reqwest::Client, url: &str) -> Result<Catalog, String> {
        get_response_with(client, url)
            .await?
            .json()
            .await
            .map_err(|error| error.to_string())
    }
    match fetch(client, CATALOG).await {
        Ok(catalog) => Ok(catalog),
        Err(_) => fetch(client, CATALOG_MIRROR).await,
    }
}

// Fill gaps between the operator lists and the daily consolidated catalog.
fn add_new_kmb_routes(
    rows: &mut Vec<SearchRoute>,
    routes: Vec<kmb::Route>,
    long_win: &HashSet<&str>,
) {
    let indexed: HashSet<_> = rows
        .iter()
        .filter_map(|row| {
            if matches!(row.operator, "KMB" | "LWB") {
                Some((
                    row.route.clone(),
                    row.direction.clone(),
                    row.service_type.clone(),
                ))
            } else {
                row.joint_operator
                    .filter(|code| matches!(*code, "KMB" | "LWB"))
                    .zip(row.joint_direction.as_ref())
                    .map(|(_, direction)| {
                        (
                            row.route.clone(),
                            direction.clone(),
                            row.service_type.clone(),
                        )
                    })
            }
        })
        .collect();
    rows.extend(routes.into_iter().filter_map(|row| {
        let key = (
            row.route.clone(),
            row.bound.clone(),
            row.service_type.clone(),
        );
        if indexed.contains(&key) {
            return None;
        }
        let operator = if long_win.contains(row.route.as_str()) {
            "LWB"
        } else {
            "KMB"
        };
        Some(SearchRoute {
            operator_colour: operator_colour(operator, &row.route),
            route: row.route,
            operator,
            origin: row.orig_tc,
            destination: row.dest_tc,
            origin_en: row.orig_en,
            destination_en: row.dest_en,
            joint_operator: None,
            joint_operator_colour: None,
            joint_direction: None,
            direction: row.bound,
            service_type: row.service_type,
            route_id: None,
            region: None,
        })
    }));
}

async fn add_new_ctb_routes(
    rows: &mut Vec<SearchRoute>,
    routes: Vec<ctb::Route>,
) -> Result<(), String> {
    let indexed: HashSet<_> = rows
        .iter()
        .filter(|row| {
            row.operator == "CTB"
                || row.joint_direction.is_some() && row.joint_operator == Some("CTB")
        })
        .map(|row| row.route.as_str())
        .collect();
    let missing: Vec<_> = routes
        .into_iter()
        .filter(|row| !indexed.contains(row.route.as_str()))
        .collect();
    let mut new_rows = stream::iter(missing)
        .map(|route| async move {
            let (outbound, inbound) = futures::try_join!(
                ctb::route_stops(&route.route, "outbound"),
                ctb::route_stops(&route.route, "inbound"),
            )?;
            let mut row = SearchRoute {
                operator_colour: operator_colour("CTB", &route.route),
                route: route.route,
                operator: "CTB",
                origin: route.orig_tc,
                destination: route.dest_tc,
                origin_en: route.orig_en,
                destination_en: route.dest_en,
                joint_operator: None,
                joint_operator_colour: None,
                joint_direction: None,
                direction: "O".to_owned(),
                service_type: "1".to_owned(),
                route_id: None,
                region: None,
            };
            let mut result = Vec::new();
            if !outbound.is_empty() || inbound.is_empty() {
                result.push(row.clone());
            }
            if !inbound.is_empty() {
                row.direction = "I".to_owned();
                std::mem::swap(&mut row.origin, &mut row.destination);
                std::mem::swap(&mut row.origin_en, &mut row.destination_en);
                result.push(row);
            }
            Ok::<_, String>(result)
        })
        .buffer_unordered(8)
        .try_collect::<Vec<_>>()
        .await?;
    rows.extend(new_rows.drain(..).flatten());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes() -> Vec<SearchRoute> {
        let catalog: Catalog =
            serde_json::from_str(include_str!("fixtures/search_catalog.json")).unwrap();
        let bus = "<ROUTE><COMPANY_CODE>LWB</COMPANY_CODE><ROUTE_NAMEE>A31</ROUTE_NAMEE></ROUTE>";
        let gmb = concat!(
            "<ROUTE><ROUTE_ID>2006408</ROUTE_ID><DISTRICT>HKI</DISTRICT></ROUTE>",
            "<ROUTE><ROUTE_ID>2002289</ROUTE_ID><DISTRICT>HKI</DISTRICT></ROUTE>",
            "<ROUTE><ROUTE_ID>2000001</ROUTE_ID><DISTRICT>KLN</DISTRICT></ROUTE>",
            "<ROUTE><ROUTE_ID>2002337</ROUTE_ID><DISTRICT>NT</DISTRICT></ROUTE>",
        );
        catalog.into_routes(&long_win_routes(bus), &gmb_regions(gmb))
    }

    #[test]
    fn returns_all_exact_matches_before_prefix_and_contains_matches() {
        let routes = routes();
        let matches = search_routes(&routes, " 1 ");
        let rows: Vec<_> = matches
            .iter()
            .map(|row| (row.route.as_str(), row.operator, row.direction.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("1", "KMB", "O"),
                ("1", "KMB", "I"),
                ("1", "CTB", "O"),
                ("1", "NLB", "O"),
                ("1", "GMB", "1"),
                ("1", "GMB", "2"),
                ("101", "KMB", "O"),
                ("16M", "GMB", "1"),
                ("1M", "CTB", "OI"),
                ("614P", "LRT", "O"),
                ("A31", "LWB", "O"),
            ],
        );
        assert_eq!(matches[4].region.as_deref(), Some("HKI"));
        assert_eq!(matches[4].origin, "山頂");
        assert_eq!(matches[4].route_id.as_deref(), Some("2006408"));
        assert_eq!(matches[5].region.as_deref(), Some("NT"));
        assert_eq!(
            search_routes(&routes, "2")[0].region.as_deref(),
            Some("KLN")
        );
        assert_eq!(matches[3].route_id.as_deref(), Some("1"));
    }

    #[test]
    fn preserves_joint_operators_and_rail_rows() {
        let routes = routes();
        let joint = search_routes(&routes, "101")[0];
        assert_eq!(joint.operator, "KMB");
        assert_eq!(joint.joint_operator, Some("CTB"));
        assert_eq!(joint.joint_direction.as_deref(), Some("I"));
        assert_eq!(
            joint.joint_operator_colour,
            Some(operator_colour("CTB", &joint.route))
        );
        assert_ne!(Some(joint.operator_colour), joint.joint_operator_colour);
        let mtr = search_routes(&routes, "tcl")[0];
        assert_eq!(mtr.operator, "MTR");
        assert_eq!(mtr.operator_colour, mtr::line_colour("TCL"));
        assert_eq!(search_routes(&routes, "東涌線"), vec![mtr]);
        assert_eq!(search_routes(&routes, "614p")[0].operator, "LRT");
        assert_eq!(search_routes(&routes, "a31")[0].operator, "LWB");
    }

    #[test]
    fn keypad_offers_only_valid_extensions_including_gmb_suffixes() {
        let routes = routes();
        assert_eq!(
            valid_keypad_keys(&routes, "1"),
            BTreeSet::from(['0', '6', 'M'])
        );
        assert_eq!(valid_keypad_keys(&routes, " 16 "), BTreeSet::from(['M']));
        assert_eq!(valid_keypad_keys(&routes, "a"), BTreeSet::from(['3']));
        assert!(valid_keypad_keys(&routes, "1m").is_empty());
        assert!(valid_keypad_keys(&routes, "99").is_empty());
    }

    #[test]
    fn search_has_no_result_cap() {
        let rows = routes();
        let routes = vec![search_routes(&rows, "1")[0].clone(); 2_048];
        assert_eq!(search_routes(&routes, "1").len(), routes.len());
        assert_eq!(search_routes(&routes, "").len(), routes.len());
    }
}
