use std::sync::Arc;

use ed25519_dalek::{Signer, SigningKey};
use hk_planner::fare::*;
use hk_planner::*;

fn rules() -> FareRules {
    FareRules::from_json(include_bytes!("../fixtures/sample-fares.json")).unwrap()
}

fn context() -> FareContext {
    FareContext {
        passenger: Passenger::Adult,
        payment: Payment::Octopus,
    }
}

fn stop(operator: Operator, id: &str, lat: f64) -> Stop {
    Stop {
        operator,
        id: id.into(),
        name_tc: id.into(),
        name_en: id.into(),
        coordinates: Coordinates { lat, lon: 114.17 },
    }
}

fn ride(operator: Operator, route: &str, from: &str, to: &str) -> Leg {
    Leg::Ride {
        operator,
        route: route.into(),
        variant: "O".into(),
        boarding_stop: Arc::new(stop(operator, from, 22.30)),
        alighting_stop: Arc::new(stop(operator, to, 22.32)),
        stops: 1,
        estimated_minutes: 10.0,
        path: Vec::new(),
    }
}

fn itinerary(legs: Vec<Leg>) -> Itinerary {
    let estimated_minutes = legs
        .iter()
        .map(|leg| match leg {
            Leg::Ride {
                estimated_minutes, ..
            }
            | Leg::Walk {
                estimated_minutes, ..
            } => estimated_minutes,
        })
        .sum();
    Itinerary {
        legs,
        estimated_minutes,
    }
}

fn walk(minutes: f32) -> Leg {
    Leg::Walk {
        from: Coordinates {
            lat: 22.30,
            lon: 114.17,
        },
        to: Coordinates {
            lat: 22.30,
            lon: 114.17,
        },
        estimated_minutes: minutes,
    }
}

fn pair() -> Itinerary {
    itinerary(vec![
        ride(Operator::Kmb, "1A", "A", "B"),
        walk(2.0),
        ride(Operator::Citybus, "1", "B", "C"),
    ])
}

#[test]
fn fare_section_by_boarding_index_and_alighting_override() {
    let mut rules = rules();
    rules.interchange_rules.clear();
    let network = Network {
        stops: vec![],
        routes: vec![RoutePattern {
            operator: Operator::Kmb,
            route: "1A".into(),
            variant: "O".into(),
            stop_ids: vec!["A".into(), "B".into(), "C".into()],
        }],
    };
    let a = itinerary(vec![ride(Operator::Kmb, "1A", "A", "B")]);
    let b = itinerary(vec![ride(Operator::Kmb, "1A", "B", "C")]);
    assert_eq!(rules.price(&a, &context(), &network).total_cents, 680);
    assert_eq!(rules.price(&b, &context(), &network).total_cents, 520);
    rules.section_fares[0].overrides.push(SectionOverride {
        on_index: 1,
        off_index: 2,
        fare: [(Passenger::Adult, 400)].into(),
    });
    assert_eq!(rules.price(&b, &context(), &network).total_cents, 400);
    assert!(!rules.price(&b, &context(), &Network::default()).complete);
}

#[test]
fn fare_mtr_two_leg_merge_and_out_of_station_pair() {
    let rules = rules();
    let legs = itinerary(vec![
        ride(Operator::Mtr, "TWL", "TST", "ADM"),
        walk(1.0),
        ride(Operator::Mtr, "ISL", "ADM", "CEN"),
    ]);
    let quote = rules.price(&legs, &context(), &Network::default());
    assert!(quote.complete);
    assert_eq!(quote.total_cents, 1200);
    assert_eq!(quote.legs[2].payable, Some(0));
    assert!(quote.legs[0].rule_ids.contains(&"mtr-paid-area".into()));
    let out = itinerary(vec![
        ride(Operator::Mtr, "TWL", "TST", "CEN"),
        walk(5.0),
        ride(Operator::Mtr, "TCL", "HOK", "TUC"),
    ]);
    assert_eq!(
        rules
            .price(&out, &context(), &Network::default())
            .total_cents,
        2300
    );
    let too_long = itinerary(vec![
        ride(Operator::Mtr, "TWL", "TST", "CEN"),
        walk(31.0),
        ride(Operator::Mtr, "TCL", "HOK", "TUC"),
    ]);
    assert!(
        !rules
            .price(&too_long, &context(), &Network::default())
            .complete
    );
}

#[test]
fn fare_light_rail_merge_and_long_gap_separation() {
    let rules = rules();
    let trip = itinerary(vec![
        ride(Operator::LightRail, "610", "001", "002"),
        walk(1.0),
        ride(Operator::LightRail, "615", "002", "003"),
    ]);
    let quote = rules.price(&trip, &context(), &Network::default());
    assert!(quote.complete);
    assert_eq!(quote.total_cents, 650);
    let mut separated = trip;
    separated.legs[1] = walk(4.0);
    assert!(
        !rules
            .price(&separated, &context(), &Network::default())
            .complete
    );
}

#[test]
fn fare_best_rule_wins_and_discount_cannot_make_negative_fare() {
    let mut rules = flat_rules();
    let mut best = rules.interchange_rules[0].clone();
    rules.interchange_rules[0].discount = Discount::AmountOff(1);
    best.id = "best".into();
    best.discount = Discount::AmountOff(u32::MAX);
    rules.interchange_rules.push(best);
    let quote = rules.price(&pair(), &context(), &Network::default());
    assert_eq!(quote.total_cents, 680);
    assert_eq!(quote.legs[2].rule_ids, ["best"]);
}

fn flat_rules() -> FareRules {
    let mut rules = rules();
    rules.section_fares.clear();
    rules
}

#[test]
fn fare_each_discount_kind() {
    for (discount, expected) in [
        (Discount::AmountOff(200), 1100),
        (Discount::FixedFare(300), 980),
        (Discount::Free, 680),
        (Discount::PayDifference, 680),
        (Discount::TotalCap(1000), 1000),
    ] {
        let mut rules = flat_rules();
        rules.interchange_rules.truncate(1);
        rules.interchange_rules[0].discount = discount;
        let quote = rules.price(&pair(), &context(), &Network::default());
        assert!(quote.complete);
        assert_eq!(quote.total_cents, expected);
        assert_eq!(quote.legs[2].rule_ids, ["kmb-ctb-bbi"]);
    }
}

#[test]
fn fare_chain_uses_global_optimum_and_rule_order_tie_break() {
    let mut rules = flat_rules();
    let mut first = rules.interchange_rules[0].clone();
    first.discount = Discount::Free;
    let mut second = first.clone();
    second.id = "second-rule".into();
    rules.interchange_rules = vec![first.clone(), second];
    let quote = rules.price(&pair(), &context(), &Network::default());
    assert_eq!(quote.legs[2].rule_ids, ["kmb-ctb-bbi"]);
    // Equal total discounts retain the earlier rule application deterministically.
    first.first.operators = vec![Operator::Citybus];
    first.second.operators = vec![Operator::Gmb];
    first.discount = Discount::PayDifference;
    rules.interchange_rules.push(first);
    rules.flat_fares.push(FlatFare {
        operator: Operator::Gmb,
        route: "99".into(),
        fare: [(Passenger::Adult, 2000)].into(),
    });
    let trip = itinerary(vec![
        ride(Operator::Kmb, "1A", "A", "B"),
        ride(Operator::Citybus, "1", "B", "C"),
        ride(Operator::Gmb, "99", "C", "D"),
    ]);
    let quote = rules.price(&trip, &context(), &Network::default());
    assert_eq!(quote.total_cents, 2680);
    assert_eq!(quote.legs[2].payable, Some(2000));
    rules.interchange_rules[0].discount = Discount::AmountOff(200);
    rules.interchange_rules[1].discount = Discount::AmountOff(200);
    rules.interchange_rules[2].discount = Discount::AmountOff(100);
    let quote = rules.price(&trip, &context(), &Network::default());
    assert_eq!(quote.total_cents, 3000);
    assert_eq!(quote.legs[1].discount, 200);
    assert_eq!(quote.legs[2].discount, 100);
}

#[test]
fn fare_gap_cash_and_location_restrict_discounts() {
    let mut rules = flat_rules();
    rules.interchange_rules.truncate(1);
    let mut trip = pair();
    trip.legs[1] = walk(61.0);
    assert_eq!(
        rules
            .price(&trip, &context(), &Network::default())
            .total_cents,
        1300
    );
    let cash = FareContext {
        payment: Payment::Cash,
        ..context()
    };
    assert_eq!(
        rules.price(&pair(), &cash, &Network::default()).total_cents,
        1300
    );
    rules.interchange_rules[0].at = Some(Location::StopIds(["elsewhere".into()].into()));
    assert_eq!(
        rules
            .price(&pair(), &context(), &Network::default())
            .total_cents,
        1300
    );
    rules.interchange_rules[0].at = Some(Location::Radius {
        lat: 22.31,
        lon: 114.17,
        radius_m: 2000.0,
    });
    assert_eq!(
        rules
            .price(&pair(), &context(), &Network::default())
            .total_cents,
        680
    );
}

#[test]
fn fare_elderly_cap_and_missing_passenger_falls_back_to_adult() {
    let rules = flat_rules();
    let trip = itinerary(vec![ride(Operator::Kmb, "1A", "A", "B")]);
    let elderly = FareContext {
        passenger: Passenger::Elderly,
        ..context()
    };
    assert_eq!(
        rules
            .price(&trip, &elderly, &Network::default())
            .total_cents,
        200
    );
    let student = FareContext {
        passenger: Passenger::Student,
        ..context()
    };
    assert_eq!(
        rules
            .price(&trip, &student, &Network::default())
            .total_cents,
        680
    );
    assert_eq!(
        rules
            .price(
                &trip,
                &FareContext {
                    payment: Payment::Cash,
                    ..elderly
                },
                &Network::default()
            )
            .total_cents,
        680
    );
}

#[test]
fn fare_unknown_is_incomplete_empty_and_walk_only_are_free() {
    let rules = rules();
    let trip = itinerary(vec![ride(Operator::Gmb, "unknown", "A", "B")]);
    let quote = rules.price(&trip, &context(), &Network::default());
    assert!(!quote.complete);
    assert_eq!(quote.legs[0].payable, None);
    for trip in [itinerary(vec![]), itinerary(vec![walk(5.0)])] {
        let quote = rules.price(&trip, &context(), &Network::default());
        assert!(quote.complete);
        assert_eq!(quote.total_cents, 0);
    }
    let options =
        JourneyOptions::from_alternatives(vec![trip], &rules, &context(), &Network::default());
    assert!(options.fastest.is_some());
    assert!(options.cheapest.is_none());
    assert!(!options.same);
}

#[test]
fn fare_signature_valid_tampered_and_sha256() {
    let bytes = include_bytes!("../fixtures/sample-fares.json");
    let key = SigningKey::from_bytes(&[42; 32]);
    let signature = key.sign(bytes).to_bytes();
    assert!(FareRules::verify_signed(bytes, &signature, &key.verifying_key().to_bytes()).is_ok());
    let mut tampered = bytes.to_vec();
    tampered.push(b' ');
    assert!(
        FareRules::verify_signed(&tampered, &signature, &key.verifying_key().to_bytes()).is_err()
    );
    assert!(
        FareRules::verify_signed(bytes, &signature[..10], &key.verifying_key().to_bytes()).is_err()
    );
    use sha2::{Digest, Sha256};
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    assert!(FareRules::verify_sha256(bytes, &digest));
    assert!(!FareRules::verify_sha256(&tampered, &digest));
    assert!(FareRules::from_json(b"{}").is_err());
    let mut invalid = rules();
    invalid.schema_version = 2;
    assert!(FareRules::from_json(&serde_json::to_vec(&invalid).unwrap()).is_err());
    invalid.schema_version = 1;
    invalid.interchange_rules[0].max_gap_minutes = -1.0;
    assert!(FareRules::from_json(&serde_json::to_vec(&invalid).unwrap()).is_err());
}

#[test]
fn fare_journey_options_fastest_and_cheapest_differ() {
    // The KMB stops are offset just enough that its ride corridor differs
    // from the MTR pair while staying inside the 800 m access radius, so both
    // services survive corridor de-duplication.
    let network = Network {
        stops: vec![
            stop(Operator::Mtr, "A", 22.30),
            stop(Operator::Mtr, "B", 22.32),
            stop(Operator::Kmb, "A", 22.301),
            stop(Operator::Kmb, "B", 22.321),
        ],
        routes: [Operator::Mtr, Operator::Kmb]
            .into_iter()
            .map(|operator| RoutePattern {
                operator,
                route: "X".into(),
                variant: "O".into(),
                stop_ids: vec!["A".into(), "B".into()],
            })
            .collect(),
    };
    let graph = JourneyGraph::build(Network {
        stops: network.stops.clone(),
        routes: network.routes.clone(),
    })
    .unwrap();
    let mut rules = flat_rules();
    rules.flat_fares.push(FlatFare {
        operator: Operator::Kmb,
        route: "X".into(),
        fare: [(Passenger::Adult, 500)].into(),
    });
    rules.rail_fares.push(RailFare {
        cash_fare: None,
        operator: Operator::Mtr,
        from_stop_id: "A".into(),
        to_stop_id: "B".into(),
        fare: [(Passenger::Adult, 1500)].into(),
    });
    let options = graph.plan_with_fares(
        network.stops[0].coordinates,
        network.stops[1].coordinates,
        &rules,
        &context(),
        &network,
    );
    assert!(!options.same);
    assert_eq!(options.fastest.unwrap().fare.total_cents, 1500);
    assert_eq!(options.cheapest.unwrap().fare.total_cents, 500);
    let empty = JourneyOptions::from_alternatives(vec![], &rules, &context(), &network);
    assert!(empty.fastest.is_none() && empty.cheapest.is_none());
    let same = JourneyOptions::from_alternatives(
        vec![itinerary(vec![walk(1.0)])],
        &rules,
        &context(),
        &network,
    );
    assert!(same.same);
}

#[test]
fn fare_published_cash_tariff_and_data_driven_joyyou_percentage() {
    let mut rules = flat_rules();
    let trip = itinerary(vec![ride(Operator::Kmb, "1A", "A", "B")]);
    rules.concession_caps[0].above = Some(PercentageCap {
        threshold_cents: 1000,
        basis_points: 2000,
        round_to_cents: 10,
    });
    let elderly = FareContext {
        passenger: Passenger::Elderly,
        ..context()
    };
    for (fare, payable) in [(190, 190), (1000, 200), (1060, 210), (1280, 260)] {
        rules.flat_fares[0].fare.insert(Passenger::Adult, fare);
        assert_eq!(
            rules
                .price(&trip, &elderly, &Network::default())
                .total_cents,
            payable
        );
    }
    let rail = itinerary(vec![ride(Operator::Mtr, "TWL", "TST", "CEN")]);
    rules
        .rail_fares
        .iter_mut()
        .find(|fare| fare.from_stop_id == "TST" && fare.to_stop_id == "CEN")
        .unwrap()
        .cash_fare = Some([(Passenger::Adult, 1500)].into());
    assert_eq!(
        rules
            .price(&rail, &context(), &Network::default())
            .total_cents,
        1200
    );
    assert_eq!(
        rules
            .price(
                &rail,
                &FareContext {
                    payment: Payment::Cash,
                    ..context()
                },
                &Network::default()
            )
            .total_cents,
        1500
    );
    rules.concession_caps[0]
        .above
        .as_mut()
        .unwrap()
        .round_to_cents = 0;
    assert!(FareRules::from_json(&serde_json::to_vec(&rules).unwrap()).is_err());
}

#[test]
fn fare_passenger_restriction_preserves_rule_provenance() {
    let mut rules = flat_rules();
    rules.interchange_rules.truncate(1);
    rules.interchange_rules[0].passengers = Some(vec![Passenger::Adult]);
    rules.interchange_rules[0].source = Some("https://example.com/tariff".into());
    let rules = FareRules::from_json(&serde_json::to_vec(&rules).unwrap()).unwrap();
    assert_eq!(
        rules.interchange_rules[0].source.as_deref(),
        Some("https://example.com/tariff")
    );
    let student = FareContext {
        passenger: Passenger::Student,
        ..context()
    };
    assert_eq!(
        rules
            .price(&pair(), &student, &Network::default())
            .total_cents,
        1300
    );
}
