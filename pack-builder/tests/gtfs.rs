use std::io::{Cursor, Read, Write};

use chrono::NaiveDate;
use hk_pack_builder::{build_gtfs, cents, gtfs_fares, time_seconds};
use zip::{write::SimpleFileOptions, ZipWriter};

fn tiny() -> Cursor<Vec<u8>> {
    let files = [
        ("stops.txt", "stop_id,stop_name,stop_lat,stop_lon\nA,First,22.3,114.17\nB,Last,22.31,114.17\n"),
        ("routes.txt", "route_id,agency_id,route_short_name\n1,KMB,1A\n"),
        ("trips.txt", "route_id,service_id,trip_id\n1,weekday,1-1-1\n1,weekday,1-1-2\n"),
        ("stop_times.txt", "trip_id,arrival_time,departure_time,stop_id,stop_sequence\n1-1-1,25:00:00,25:00:00,A,1\n1-1-1,25:03:00,25:03:00,B,2\n1-1-2,26:30:00,26:30:00,A,1\n1-1-2,26:33:00,26:33:00,B,2\n"),
        ("frequencies.txt", "trip_id,start_time,end_time,headway_secs\n1-1-1,25:00:00,26:00:00,600\n"),
        ("calendar.txt", "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date\nweekday,1,1,1,1,1,0,0,20260101,20261231\n"),
        ("calendar_dates.txt", "service_id,date,exception_type\nweekday,20261123,2\nweekday,20261122,1\n"),
        ("fare_attributes.txt", "fare_id,price,currency_type\n1-1-1-2,6.7,HKD\n"),
        ("fare_rules.txt", "fare_id,route_id,origin_id,destination_id\n1-1-1-2,1,A,B\n"),
    ];
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in files {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(contents.as_bytes()).unwrap();
    }
    let mut cursor = zip.finish().unwrap();
    cursor.set_position(0);
    cursor
}

#[test]
fn builder_community_feed_smoke() {
    // Real feed smoke test: HK_GTFS=/path/to/hk.gtfs.zip cargo test -p hk-pack-builder
    let Some(path) = std::env::var_os("HK_GTFS") else {
        return;
    };
    let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
    let built = build_gtfs(
        std::fs::File::open(path).unwrap(),
        None::<Cursor<Vec<u8>>>,
        date,
        60,
    )
    .unwrap();
    eprintln!(
        "stops={} patterns={} headways={} services={}",
        built.network.stops.len(),
        built.network.routes.len(),
        built.headways.len(),
        built.calendar.services.len()
    );
    let pack = hk_planner::pack::TransitPack::new(
        date,
        built.network,
        built.segments,
        built.headways,
        built.calendar,
        Default::default(),
    )
    .unwrap();
    let bytes = pack.encode().unwrap();
    let pack = hk_planner::pack::TransitPack::from_bytes(&bytes).unwrap();
    eprintln!("pack: {} bytes", bytes.len());
    if let Some(out) = std::env::var_os("HK_GTFS_PACK") {
        std::fs::write(out, &bytes).unwrap();
    }
    for (index, pattern) in pack.network().routes.iter().enumerate() {
        if pattern.route == "103" || pattern.route == "38M" || pattern.route == "20" {
            let deps = pack.next_departures(index, date, 11 * 60, 5);
            eprintln!(
                "{} {} {} stops={} next_deps={:?}",
                pattern.operator as u8,
                pattern.route,
                pattern.variant,
                pattern.stop_ids.len(),
                deps
            );
        }
    }
}

#[test]
fn builder_frequencies_explicit_departures_after_midnight_and_calendar_exceptions() {
    let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
    let built = build_gtfs(tiny(), None::<Cursor<Vec<u8>>>, date, 5).unwrap();
    assert_eq!(built.network.routes.len(), 1);
    assert_eq!(built.segments, [vec![180, 0]]);
    assert_eq!(built.headways.len(), 2);
    assert_eq!(built.headways[0].start_minute, 1500);
    assert_eq!(built.headways[0].headway_seconds, 600);
    assert_eq!(built.headways[1].start_minute, 1590);
    assert_eq!(built.headways[1].headway_seconds, 0);
    assert!(!built.calendar.active(0, date));
    assert!(built
        .calendar
        .active(0, NaiveDate::from_ymd_opt(2026, 11, 22).unwrap()));
    assert!(!built
        .calendar
        .active(0, NaiveDate::from_ymd_opt(2026, 11, 23).unwrap()));
    assert!(built
        .calendar
        .active(0, NaiveDate::from_ymd_opt(2026, 11, 24).unwrap()));
}

#[test]
fn builder_fare_variants_match_patterns_and_use_integer_cents() {
    let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
    let built = build_gtfs(tiny(), None::<Cursor<Vec<u8>>>, date, 5).unwrap();
    let fares = gtfs_fares(tiny(), &built, date).unwrap();
    assert_eq!(fares.section_fares.len(), 1);
    assert_eq!(
        fares.section_fares[0].variant,
        built.network.routes[0].variant
    );
    assert_eq!(
        fares.section_fares[0].sections[0][&hk_planner::fare::Passenger::Adult],
        670
    );
    assert_eq!(cents("10.60").unwrap(), 1060);
    assert_eq!(cents("0.0000").unwrap(), 0);
    assert!(cents("1.001").is_err());
    assert!(cents("-1").is_err());
    assert_eq!(time_seconds("26:30:00").unwrap(), 95400);
    assert!(time_seconds("26:60:00").is_err());
}

#[test]
fn builder_invalid_zip_returns_error() {
    let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
    assert!(build_gtfs(Cursor::new(b"bad zip"), None::<Cursor<Vec<u8>>>, date, 5).is_err());
}

#[test]
fn builder_circular_stop_fares_keep_visit_indices_distinct() {
    let mut source = zip::ZipArchive::new(tiny()).unwrap();
    let mut output = ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..source.len() {
        let mut file = source.by_index(index).unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        let contents = match file.name() {
            "stop_times.txt" => "trip_id,arrival_time,departure_time,stop_id,stop_sequence\n1-1-1,25:00:00,25:00:00,A,1\n1-1-1,,,B,2\n1-1-1,,,A,3\n1-1-1,,,B,4\n1-1-2,26:30:00,26:30:00,A,1\n1-1-2,,,B,2\n1-1-2,,,A,3\n1-1-2,,,B,4\n",
            "fare_attributes.txt" => "fare_id,price,currency_type\n1-1-1-4,6.7,HKD\n1-1-3-4,4.5,HKD\n",
            "fare_rules.txt" => "fare_id,route_id,origin_id,destination_id\n1-1-1-4,1,A,B\n1-1-3-4,1,A,B\n",
            _ => &contents,
        };
        output
            .start_file(file.name(), SimpleFileOptions::default())
            .unwrap();
        output.write_all(contents.as_bytes()).unwrap();
    }
    let cursor = output.finish().unwrap();
    let bytes = cursor.into_inner();
    let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
    let built = build_gtfs(Cursor::new(&bytes), None::<Cursor<Vec<u8>>>, date, 5).unwrap();
    let fares = gtfs_fares(Cursor::new(bytes), &built, date).unwrap();
    let table = &fares.section_fares[0];
    assert_eq!(table.overrides[0].on_index, 0);
    assert_eq!(table.overrides[0].off_index, 3);
    assert_eq!(
        table.overrides[0].fare[&hk_planner::fare::Passenger::Adult],
        670
    );
    assert_eq!(table.sections[2][&hk_planner::fare::Passenger::Adult], 450);
    assert!(table.sections[0].is_empty());
}
