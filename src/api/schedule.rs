//! Wheels-style scheduled-service filtering for the homescreen.
//!
//! The reference app's native `get_homescreen_routes` only keeps a nearby
//! route-variant while its timetable shows a trip in progress, one leaving
//! inside roughly two hours, or one that left inside the last hour — which
//! is why night and special departures never appear at the wrong time of
//! day. The same timetable doubles as the fallback ETA Wheels shows before
//! (or when) live feeds fail, so cards never sit at "—" while the taps
//! through to a detail page still load.
//!
//! All of that data already ships in `data/transit.pack`: per-pattern stop
//! visits, per-service headway/explicit-departure rows and a dated service
//! calendar. This module indexes the pack once per launch and answers one
//! question — is this catalog route serving this stop inside the window
//! right now, and if so when is the next scheduled departure.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use hk_planner::pack::{Calendar, Headway, TransitPack};
use hk_planner::Operator as PackOperator;

use super::catalog;
use super::gmb;
use super::journey::pack;

/// A not-yet-running trip still earns a card while its stop departure is up
/// to ~2h away — the window `get_nearby_routes_static` accepts in Wheels.
const UPCOMING_SECS: i64 = 7_140;
/// A card lingers ~1h after its last departure, matching the same native
/// function's post-service tail.
const JUST_LEFT_SECS: i64 = 3_600;
/// Hong Kong has no daylight saving, so HKT is always UTC+8.
const HK_OFFSET_SECS: i64 = 8 * 3_600;

/// Whether a catalog route serving a nearby stop is currently in service
/// according to the timetable pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceWindow {
    /// No schedule data for this route/stop combination — leave the row
    /// alone rather than guess at its service hours.
    Unknown,
    /// Schedule data exists and nothing departs inside the window — the
    /// route is out of service and the row should be hidden.
    Inactive,
    /// Inside the window. `next_secs` is the fallback ETA in seconds when a
    /// future departure exists within the upcoming window.
    Active { next_secs: Option<i64> },
}

/// One pack pattern reduced to what the window check needs: cumulative
/// travel seconds from the origin to each visit of each stop, the terminus
/// stop id (used to attribute the pattern to a catalog direction), and the
/// pattern's headway/explicit-departure rows.
struct PatternSchedule {
    /// Pack stop id (`"KMB-<hex>"`-style) -> seconds after the pattern's
    /// origin departure at each visit of that stop.
    visits: HashMap<String, Vec<u32>>,
    terminus: String,
    headways: Vec<Headway>,
}

struct ScheduleIndex {
    /// (pack operator, route short name) -> every pattern for that route,
    /// across directions and stop-pattern variants.
    routes: HashMap<(PackOperator, String), Vec<PatternSchedule>>,
}

static INDEX: LazyLock<ScheduleIndex> = LazyLock::new(|| ScheduleIndex::build(pack()));

/// One published GMB service window, normalised to minutes after HKT
/// midnight. Used only for routes the pack does not cover.
#[derive(Clone)]
struct GmbWindow {
    weekdays: Vec<bool>,
    start: i64,
    end: i64,
    headway_min: i64,
}

/// GMB route-endpoint windows keyed by `(region, route_code)` — the pack
/// omits supplementary, dedicated and overnight workings, and this fills
/// that gap so they are still filtered by their real service hours.
type GmbWindowMap = HashMap<(String, String), Vec<GmbWindow>>;

static GMB_WINDOWS: LazyLock<std::sync::Mutex<GmbWindowMap>> =
    LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// `"HH:MM:SS"` -> minutes after midnight.
fn parse_hms(value: &str) -> Option<i64> {
    let mut parts = value.split(':');
    let hours: i64 = parts.next()?.parse().ok()?;
    let minutes: i64 = parts.next()?.parse().ok()?;
    Some(hours * 60 + minutes)
}

/// Whether the pack already carries this GMB route (region-prefixed name).
pub fn gmb_pack_known(region: &str, route: &str) -> bool {
    INDEX
        .routes
        .contains_key(&(PackOperator::Gmb, format!("{region}-{route}")))
}

/// Whether this route's published windows have been fetched already.
pub fn gmb_cached(region: &str, route: &str) -> bool {
    GMB_WINDOWS
        .lock()
        .map(|windows| windows.contains_key(&(region.to_owned(), route.to_owned())))
        .unwrap_or(false)
}

/// Store the GMB route endpoint's published windows for later filtering.
pub fn record_gmb_headways(region: &str, route: &str, seqs: &[(String, Vec<gmb::Headway>)]) {
    let mut windows = Vec::new();
    for (_, headways) in seqs {
        for headway in headways {
            let (Some(start), Some(end)) =
                (parse_hms(&headway.start_time), parse_hms(&headway.end_time))
            else {
                continue;
            };
            windows.push(GmbWindow {
                weekdays: headway.weekdays.clone(),
                start,
                end,
                headway_min: i64::from(headway.frequency.unwrap_or(0)),
            });
        }
    }
    if let Ok(mut map) = GMB_WINDOWS.lock() {
        map.insert((region.to_owned(), route.to_owned()), windows);
    }
}

/// Evaluate the published GMB windows for `route` at `now` — the same
/// service-window rule the pack path uses.
fn gmb_window(region: &str, route: &str, now: DateTime<Utc>) -> ServiceWindow {
    let Ok(map) = GMB_WINDOWS.lock() else {
        return ServiceWindow::Unknown;
    };
    let Some(windows) = map.get(&(region.to_owned(), route.to_owned())) else {
        return ServiceWindow::Unknown;
    };
    let hk = (now + Duration::seconds(HK_OFFSET_SECS)).naive_utc();
    let weekday = chrono::Datelike::weekday(&hk).num_days_from_monday() as usize;
    let minute =
        i64::from(chrono::Timelike::hour(&hk)) * 60 + i64::from(chrono::Timelike::minute(&hk));
    let mut in_window = false;
    let mut next: Option<i64> = None;
    for window in windows {
        if !window.weekdays.get(weekday).copied().unwrap_or(false) {
            continue;
        }
        let headway = window.headway_min.max(1);
        let next_departure = if minute <= window.start {
            window.start
        } else {
            window.start + (minute - window.start + headway - 1) / headway * headway
        };
        let in_service = minute >= window.start && minute <= window.end;
        let just_left = next_departure <= minute + JUST_LEFT_SECS / 60;
        let upcoming = next_departure <= minute + UPCOMING_SECS / 60;
        if in_service || (just_left && next_departure <= window.end) {
            in_window = true;
        }
        if upcoming && next_departure <= window.end {
            in_window = true;
            if next_departure >= minute {
                let secs = (next_departure - minute) * 60;
                next = Some(next.map_or(secs, |earliest| earliest.min(secs)));
            }
        }
        // A window that has already closed today still earns a card while
        // tomorrow's first departure is inside the upcoming window — the
        // overnight case the pack handles by scanning the next service day.
        let tomorrow = 1_440 + window.start;
        if tomorrow <= minute + UPCOMING_SECS / 60 {
            in_window = true;
            let secs = (tomorrow - minute) * 60;
            next = Some(next.map_or(secs, |earliest| earliest.min(secs)));
        }
    }
    if in_window {
        ServiceWindow::Active { next_secs: next }
    } else {
        ServiceWindow::Inactive
    }
}

fn pack_prefix(operator: PackOperator) -> &'static str {
    match operator {
        PackOperator::Kmb => "KMB",
        PackOperator::Citybus => "CTB",
        PackOperator::Gmb => "GMB",
        _ => unreachable!("only bus operators carry catalog routes"),
    }
}

impl ScheduleIndex {
    fn build(pack: &TransitPack) -> Self {
        let mut headways: HashMap<u32, Vec<Headway>> = HashMap::new();
        for row in pack.headways() {
            headways.entry(row.pattern).or_default().push(row.clone());
        }
        let segments = pack.segments();
        let mut routes = HashMap::new();
        for (index, pattern) in pack.network().routes.iter().enumerate() {
            // Pack segments hold the *travel* time between consecutive
            // visits (dwell excluded), so visit k departs roughly
            // sum(segments[..k]) seconds after the origin departure.
            let mut visits: HashMap<String, Vec<u32>> = HashMap::new();
            let mut offset = 0u32;
            for (visit, stop) in pattern.stop_ids.iter().enumerate() {
                visits.entry(stop.clone()).or_default().push(offset);
                offset += segments
                    .get(index)
                    .and_then(|seconds| seconds.get(visit))
                    .copied()
                    .unwrap_or_default() as u32;
            }
            routes
                .entry((pattern.operator, pattern.route.clone()))
                .or_insert_with(Vec::new)
                .push(PatternSchedule {
                    visits,
                    terminus: pattern.stop_ids.last().cloned().unwrap_or_default(),
                    headways: headways.remove(&(index as u32)).unwrap_or_default(),
                });
        }
        Self { routes }
    }

    /// Evaluate a pattern's stop-time windows at `stop` for the service
    /// dates in `dates` (each paired with its HKT midnight as a unix
    /// timestamp). Returns `(inside_window, next_departure_unix)`.
    fn pattern_window(
        pattern: &PatternSchedule,
        stop: &str,
        calendar: &Calendar,
        dates: &[(NaiveDate, i64)],
        now: i64,
    ) -> (bool, Option<i64>) {
        let Some(offsets) = pattern.visits.get(stop) else {
            return (false, None);
        };
        let mut in_window = false;
        let mut next: Option<i64> = None;
        let mut consider = |departure: i64| {
            next = Some(next.map_or(departure, |earliest| earliest.min(departure)));
        };
        for row in &pattern.headways {
            for &(date, midnight) in dates {
                if !calendar.active(row.service as usize, date) {
                    continue;
                }
                // Seconds into this service date's clock — negative for
                // tomorrow's service, >86400 for yesterday's late trips.
                let t = now - midnight;
                for &offset in offsets {
                    let start = i64::from(row.start_minute) * 60 + i64::from(offset);
                    let end = i64::from(row.end_minute) * 60 + i64::from(offset);
                    if row.headway_seconds == 0 {
                        if start >= t - JUST_LEFT_SECS && start <= t + UPCOMING_SECS {
                            in_window = true;
                            if start >= t {
                                consider(midnight + start);
                            }
                        }
                        continue;
                    }
                    if end >= t - JUST_LEFT_SECS && start <= t + UPCOMING_SECS {
                        in_window = true;
                    }
                    let headway = i64::from(row.headway_seconds);
                    let departure = if t <= start {
                        start
                    } else {
                        // div_ceil for positive operands (toolchain predates
                        // `int_roundings`): ceil(a/b) = (a + b - 1) / b.
                        start + (t - start + headway - 1) / headway * headway
                    };
                    if departure <= end && departure <= t + UPCOMING_SECS {
                        consider(midnight + departure);
                    }
                }
            }
        }
        (in_window, next)
    }

    fn window(
        &self,
        calendar: &Calendar,
        route: &catalog::Route,
        stop_id: &str,
        now: DateTime<Utc>,
    ) -> ServiceWindow {
        // Cross-harbour CTB legs exist only on the KMB side of the pack —
        // evaluate the KMB catalogue entry through the CTB->KMB stop alias
        // so a filtered joint route hides both operator rows together.
        if route.operator == catalog::Operator::Ctb && !route.joint_direction.is_empty() {
            let counterpart = catalog::routes()
                .iter()
                .filter(|row| {
                    row.operator == catalog::Operator::Kmb
                        && row.id == route.id
                        && row.direction == route.joint_direction
                })
                .min_by_key(|row| row.service_type() != "1");
            let aliased = catalog::joint_stop_alias().get(stop_id);
            return match (counterpart, aliased) {
                (Some(counterpart), Some(aliased)) => {
                    self.window(calendar, counterpart, aliased.as_str(), now)
                }
                _ => ServiceWindow::Unknown,
            };
        }
        let (operator, route_name) = match route.operator {
            catalog::Operator::Kmb => (PackOperator::Kmb, route.id.clone()),
            catalog::Operator::Ctb => (PackOperator::Citybus, route.id.clone()),
            // Pack GMB routes are named by region prefix and displayed
            // number (`HKI-1`) rather than the numeric route id.
            catalog::Operator::Gmb => (
                PackOperator::Gmb,
                format!("{}-{}", route.region, route.number()),
            ),
        };
        let now_ts = now.timestamp();
        let hk_today = (now + Duration::seconds(HK_OFFSET_SECS)).date_naive();
        let end = calendar.start + Duration::days(i64::from(calendar.n_days));
        // Yesterday carries the after-midnight tail of tonight's service;
        // tomorrow covers routes whose first departure crosses midnight.
        let dates: Vec<(NaiveDate, i64)> = (-1..=1)
            .filter_map(|day| {
                let date = hk_today + Duration::days(day);
                (calendar.start <= date && date < end).then(|| {
                    let midnight = date
                        .and_hms_opt(0, 0, 0)
                        .expect("midnight exists")
                        .and_utc()
                        .timestamp()
                        - HK_OFFSET_SECS;
                    (date, midnight)
                })
            })
            .collect();
        // A pack whose calendar window has lapsed knows nothing about
        // today — degrade to showing everything rather than hiding all.
        if dates.is_empty() {
            return ServiceWindow::Unknown;
        }
        let Some(candidates) = self.routes.get(&(operator, route_name)) else {
            // The pack omits some GMB workings (overnight, extra and
            // dedicated services); their published route-endpoint windows
            // stand in so those cards still obey their service hours.
            return if operator == PackOperator::Gmb {
                gmb_window(&route.region, route.number(), now)
            } else {
                ServiceWindow::Unknown
            };
        };
        let prefix = pack_prefix(operator);
        let stop = format!("{prefix}-{stop_id}");
        // The catalog variant's own terminus attributes a pack pattern to
        // this direction; without it any pattern serving the stop counts.
        let terminus = catalog::route_stops(
            route.operator,
            &route.id,
            &route.direction,
            route.service_type(),
        )
        .and_then(|stops| {
            stops
                .last()
                .map(|(_, stop)| format!("{prefix}-{}", stop.id))
        });
        let mut matched: Vec<&PatternSchedule> = candidates
            .iter()
            .filter(|pattern| pattern.visits.contains_key(&stop))
            .collect();
        if let Some(terminus) = &terminus {
            let directional: Vec<_> = matched
                .iter()
                .copied()
                .filter(|pattern| &pattern.terminus == terminus)
                .collect();
            if !directional.is_empty() {
                matched = directional;
            }
        }
        if matched.is_empty() {
            // The route is in the pack but no pattern serves this stop —
            // the catalog entry is a variant the timetable never runs here.
            return ServiceWindow::Inactive;
        }
        let mut in_window = false;
        let mut next: Option<i64> = None;
        for pattern in matched {
            let (active, departure) =
                Self::pattern_window(pattern, &stop, calendar, &dates, now_ts);
            in_window |= active;
            if let Some(departure) = departure {
                next = Some(next.map_or(departure, |earliest| earliest.min(departure)));
            }
        }
        if in_window {
            ServiceWindow::Active {
                next_secs: next.map(|departure| departure - now_ts),
            }
        } else {
            ServiceWindow::Inactive
        }
    }
}

/// The scheduled-service state of `route` at `stop_id` right now.
pub fn service_window(route: &catalog::Route, stop_id: &str) -> ServiceWindow {
    INDEX.window(pack().calendar(), route, stop_id, Utc::now())
}

#[cfg(test)]
pub(super) fn service_window_at(
    route: &catalog::Route,
    stop_id: &str,
    now: DateTime<Utc>,
) -> ServiceWindow {
    INDEX.window(pack().calendar(), route, stop_id, now)
}

/// Build the pack index on a background thread at startup.
pub fn warm() {
    LazyLock::force(&INDEX);
}

#[cfg(test)]
mod tests {
    use super::*;
    use hk_planner::pack::ServiceDays;
    use hk_planner::{Coordinates, Network, RoutePattern, Stop};
    use std::collections::BTreeMap;

    fn test_pack() -> TransitPack {
        let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
        let stop = |id: &str| Stop {
            id: id.into(),
            operator: PackOperator::Kmb,
            name_tc: id.into(),
            name_en: id.into(),
            coordinates: Coordinates {
                lat: 22.3,
                lon: 114.17,
            },
        };
        let pattern = |variant: &str, stops: &[&str]| RoutePattern {
            operator: PackOperator::Kmb,
            route: "99".into(),
            variant: variant.into(),
            stop_ids: stops.iter().map(|id| id.to_string()).collect(),
        };
        TransitPack::new(
            date,
            Network {
                stops: vec![stop("KMB-A"), stop("KMB-B"), stop("KMB-C"), stop("KMB-D")],
                routes: vec![
                    // Day route: 06:00-24:00 every 15 min, A -> C.
                    pattern("o", &["KMB-A", "KMB-B", "KMB-C"]),
                    // Night route sharing the display number: 01:00-05:00, C -> A.
                    pattern("i", &["KMB-C", "KMB-D", "KMB-A"]),
                ],
            },
            vec![vec![600, 300, 0], vec![900, 120, 0]],
            vec![
                Headway {
                    pattern: 0,
                    service: 0,
                    start_minute: 360,
                    end_minute: 1440,
                    headway_seconds: 900,
                },
                Headway {
                    pattern: 1,
                    service: 0,
                    start_minute: 60,
                    end_minute: 300,
                    headway_seconds: 1200,
                },
                // Explicit one-off departure on the day pattern at 25:30.
                Headway {
                    pattern: 0,
                    service: 0,
                    start_minute: 1530,
                    end_minute: 1530,
                    headway_seconds: 0,
                },
            ],
            Calendar {
                start: date,
                n_days: 60,
                services: vec![ServiceDays {
                    id: "daily".into(),
                    days: vec![0xFF; 8],
                }],
            },
            BTreeMap::from([("fixture".into(), [7; 32])]),
        )
        .unwrap()
    }

    fn route(direction: &str) -> catalog::Route {
        serde_json::from_value(serde_json::json!({
            "operator": "KMB",
            "id": "99",
            "direction": direction,
            "variant": "1",
            "origin": "A",
            "destination": "C",
            "origin_en": "A",
            "destination_en": "C",
            "region": "",
            "joint_direction": "",
            "long_win": false,
            "special": false,
        }))
        .unwrap()
    }

    fn window(
        pack: &TransitPack,
        index: &ScheduleIndex,
        route: &catalog::Route,
        stop: &str,
        at: &str,
    ) -> ServiceWindow {
        let now = DateTime::parse_from_rfc3339(at)
            .unwrap()
            .with_timezone(&Utc);
        index.window(pack.calendar(), route, stop, now)
    }

    // The catalog-sequence terminus lookup needs a real bundled route, so
    // these tests exercise pattern_window directly at both directions'
    // patterns as well as window() fallback behaviour.
    #[test]
    fn active_during_day_window() {
        let pack = test_pack();
        let index = ScheduleIndex::build(&pack);
        let pattern = &index.routes[&(PackOperator::Kmb, "99".to_owned())][0];
        let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
        let midnight = date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - HK_OFFSET_SECS;
        // 12:00 HKT = 04:00 UTC. At B (offset 600s) next dep from pattern 0.
        let now = DateTime::parse_from_rfc3339("2026-11-21T04:00:00Z")
            .unwrap()
            .timestamp();
        let (active, next) = ScheduleIndex::pattern_window(
            pattern,
            "KMB-B",
            pack.calendar(),
            &[(date, midnight)],
            now,
        );
        assert!(active);
        // 12:00 at origin -> 12:10 at B; 12:15 origin dep is next -> 25min
        let secs = next.unwrap() - now;
        assert!((0..=40 * 60).contains(&secs), "{secs}");
    }

    #[test]
    fn inactive_outside_window() {
        let pack = test_pack();
        let index = ScheduleIndex::build(&pack);
        let day = &index.routes[&(PackOperator::Kmb, "99".to_owned())][0];
        let night = &index.routes[&(PackOperator::Kmb, "99".to_owned())][1];
        let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
        let midnight = date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - HK_OFFSET_SECS;
        // 14:00 HKT — day pattern runs but its stop-time at B ends 24:10;
        // check 03:00 HKT the next day instead for Inactive on day pattern.
        let night_now = DateTime::parse_from_rfc3339("2026-11-21T19:00:00Z")
            .unwrap()
            .timestamp(); // 03:00 HKT on the 22nd
        let (day_active, _) = ScheduleIndex::pattern_window(
            day,
            "KMB-B",
            pack.calendar(),
            &[
                (date, midnight),
                (date + Duration::days(1), midnight + 86400),
                (date - Duration::days(1), midnight - 86400),
            ],
            night_now,
        );
        assert!(!day_active);
        let (night_active, _) = ScheduleIndex::pattern_window(
            night,
            "KMB-D",
            pack.calendar(),
            &[
                (date, midnight),
                (date + Duration::days(1), midnight + 86400),
                (date - Duration::days(1), midnight - 86400),
            ],
            night_now,
        );
        // Night pattern (01:00-05:00 HKT) is active at 03:00 HKT.
        assert!(night_active);
    }

    #[test]
    fn after_midnight_tail_reads_yesterdays_service() {
        let pack = test_pack();
        let index = ScheduleIndex::build(&pack);
        let pattern = &index.routes[&(PackOperator::Kmb, "99".to_owned())][0];
        let date = NaiveDate::from_ymd_opt(2026, 11, 22).unwrap();
        let midnight = date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - HK_OFFSET_SECS;
        // 01:00 HKT on the 22nd == 25:00 on the 21st's service day: the
        // 25:30 explicit departure at origin -> 25:40 at B.
        let now = DateTime::parse_from_rfc3339("2026-11-21T17:00:00Z")
            .unwrap()
            .timestamp();
        let (active, next) = ScheduleIndex::pattern_window(
            pattern,
            "KMB-B",
            pack.calendar(),
            &[
                (date, midnight),
                (date - Duration::days(1), midnight - 86400),
                (date + Duration::days(1), midnight + 86400),
            ],
            now,
        );
        assert!(active);
        assert_eq!(next.unwrap() - now, 40 * 60);
    }

    #[test]
    fn unknown_route_and_expired_pack_stay_visible() {
        let pack = test_pack();
        let index = ScheduleIndex::build(&pack);
        let mut gone = route("O");
        gone.id = "NOPE".into();
        assert_eq!(
            window(&pack, &index, &gone, "whatever", "2026-11-22T04:00:00Z"),
            ServiceWindow::Unknown
        );
        // Far past the 60-day calendar the pack proves nothing.
        assert_eq!(
            window(
                &pack,
                &index,
                &route("O"),
                "18492910339410B1",
                "2028-06-01T04:00:00Z"
            ),
            ServiceWindow::Unknown
        );
    }

    #[test]
    fn gmb_published_windows_cover_routes_missing_from_the_pack() {
        record_gmb_headways(
            "KLN",
            "66S",
            &[(
                "1".to_owned(),
                vec![gmb::Headway {
                    weekdays: vec![true; 7],
                    public_holiday: true,
                    start_time: "00:00:00".into(),
                    end_time: "06:00:00".into(),
                    frequency: Some(30),
                }],
            )],
        );
        assert!(gmb_cached("KLN", "66S"));
        // 23:03 HKT — tomorrow's first overnight departure is 57 min away.
        let evening = DateTime::parse_from_rfc3339("2026-11-22T15:03:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            gmb_window("KLN", "66S", evening),
            ServiceWindow::Active {
                next_secs: Some(57 * 60)
            }
        );
        // 03:05 HKT — inside the running window, next at 03:30.
        let overnight = DateTime::parse_from_rfc3339("2026-11-22T19:05:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            gmb_window("KLN", "66S", overnight),
            ServiceWindow::Active {
                next_secs: Some(25 * 60)
            }
        );
        // Noon — nothing until the next midnight, far outside the window.
        let noon = DateTime::parse_from_rfc3339("2026-11-22T04:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(gmb_window("KLN", "66S", noon), ServiceWindow::Inactive);
        assert_eq!(gmb_window("KLN", "unknown", noon), ServiceWindow::Unknown);
    }


    #[test]
    fn real_pack_maps_bundled_catalog_routes() {
        let pack = pack();
        let index = ScheduleIndex::build(pack);
        for id in ["1A", "N216", "91S", "101"] {
            assert!(
                index
                    .routes
                    .contains_key(&(PackOperator::Kmb, id.to_owned())),
                "KMB {id} missing from pack"
            );
        }
        assert!(index
            .routes
            .contains_key(&(PackOperator::Citybus, "788".to_owned())));
        assert!(index
            .routes
            .contains_key(&(PackOperator::Gmb, "HKI-1".to_owned())));
    }

    #[test]
    fn real_pack_stop_windows_match_catalog_stops() {
        // The whole stop-id chain end to end: a catalog KMB route queried
        // at its own terminus during service hours must resolve to an
        // active pack pattern — this is what upstream's stop-renumbering
        // broke. 1A's Sau Mau Ping terminus, mid-day mid-week.
        let route = catalog::routes()
            .iter()
            .find(|row| {
                row.operator == catalog::Operator::Kmb && row.id == "1A" && row.direction == "O"
            })
            .expect("catalog 1A outbound");
        let (_, terminus) = catalog::route_stops(catalog::Operator::Kmb, "1A", "O", "1")
            .and_then(|mut stops| stops.next())
            .expect("1A origin");
        // Noon HKT on the first Wednesday inside the pack calendar.
        let noon = pack()
            .calendar()
            .start
            .and_hms_opt(4, 0, 0)
            .unwrap()
            .and_utc()
            + chrono::Duration::days(2);
        assert!(
            matches!(
                service_window_at(route, &terminus.id, noon),
                ServiceWindow::Active { .. }
            ),
            "1A at its origin must be active mid-day: {:?}",
            service_window_at(route, &terminus.id, noon)
        );
    }
}
