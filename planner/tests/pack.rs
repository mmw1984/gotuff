use std::collections::BTreeMap;

use chrono::NaiveDate;
use ed25519_dalek::{Signer, SigningKey};
use hk_planner::pack::{Calendar, Headway, PackData, ServiceDays, TransitPack};
use hk_planner::{Coordinates, JourneyDataSource, Network, Operator, RoutePattern, Stop};
use sha2::{Digest, Sha256};

fn rehash(bytes: &mut Vec<u8>) {
    bytes.truncate(bytes.len() - 32);
    let hash = Sha256::digest(&*bytes);
    bytes.extend(hash);
}

fn fixture() -> TransitPack {
    let date = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
    let stops = ["A", "B"]
        .into_iter()
        .map(|id| Stop {
            id: id.into(),
            operator: Operator::Kmb,
            name_tc: "車站".into(),
            name_en: id.into(),
            coordinates: Coordinates {
                lat: 22.3,
                lon: 114.17,
            },
        })
        .collect();
    TransitPack::new(
        date,
        Network {
            stops,
            routes: vec![RoutePattern {
                operator: Operator::Kmb,
                route: "1".into(),
                variant: "O".into(),
                stop_ids: vec!["A".into(), "B".into()],
            }],
        },
        vec![vec![60, 0]],
        vec![Headway {
            pattern: 0,
            service: 0,
            start_minute: 1500,
            end_minute: 1560,
            headway_seconds: 600,
        }],
        Calendar {
            start: date,
            n_days: 2,
            services: vec![ServiceDays {
                id: "weekday".into(),
                days: vec![1],
            }],
        },
        BTreeMap::from([("fixture".into(), [7; 32])]),
    )
    .unwrap()
}

#[test]
fn pack_round_trip_network_calendar_and_source_hashes() {
    let source = fixture();
    let bytes = source.encode().unwrap();
    let pack = TransitPack::from_bytes(&bytes).unwrap();
    assert_eq!(pack.to_network().stops, source.network().stops);
    assert_eq!(pack.to_network().routes, source.network().routes);
    assert_eq!(pack.calendar(), source.calendar());
    assert_eq!(pack.headways(), source.headways());
    assert_eq!(pack.segments(), source.segments());
    assert_eq!(pack.source_hashes(), source.source_hashes());
    assert!(pack.calendar().active(0, pack.data_date()));
    assert!(!pack
        .calendar()
        .active(0, pack.data_date().succ_opt().unwrap()));
    assert!(!pack.calendar().active(9, pack.data_date()));
    assert_eq!(pack.encode().unwrap(), bytes);
    let loaded = futures::executor::block_on(PackData::from_bytes(&bytes).unwrap().load()).unwrap();
    assert_eq!(loaded.routes, source.network().routes);
}

#[test]
fn pack_corrupt_input_truncation_and_byte_flip_loop_never_panics() {
    let bytes = fixture().encode().unwrap();
    for length in 0..bytes.len() {
        assert!(TransitPack::from_bytes(&bytes[..length]).is_err());
    }
    for index in 0..bytes.len() {
        for mask in [1, 0x80, 0xff] {
            let mut corrupt = bytes.clone();
            corrupt[index] ^= mask;
            let result = std::panic::catch_unwind(|| TransitPack::from_bytes(&corrupt));
            assert!(result.is_ok(), "panic flipping byte {index}");
            assert!(
                result.unwrap().is_err(),
                "undetected corruption at byte {index}"
            );
        }
    }
    assert!(TransitPack::from_bytes(b"").is_err());
}

#[test]
fn pack_unknown_section_ignored_required_section_rejected_and_bounds_checked() {
    let mut bytes = fixture().encode().unwrap();
    // Rename the source-hash section to a forward-compatible extension.
    let table_entry = 12 + 6 * 10;
    bytes[table_entry..table_entry + 2].copy_from_slice(&99_u16.to_le_bytes());
    rehash(&mut bytes);
    assert!(TransitPack::from_bytes(&bytes).is_err());
    let bytes = fixture().encode().unwrap();
    // Insert one empty unknown section at the end of the header.
    let count = u16::from_le_bytes(bytes[10..12].try_into().unwrap());
    let header = 12 + usize::from(count) * 10;
    let mut extended = bytes[..header].to_vec();
    extended[10..12].copy_from_slice(&(count + 1).to_le_bytes());
    for i in 0..count {
        let pos = 12 + usize::from(i) * 10 + 2;
        let offset = u32::from_le_bytes(extended[pos..pos + 4].try_into().unwrap());
        extended[pos..pos + 4].copy_from_slice(&(offset + 10).to_le_bytes());
    }
    extended.extend(99_u16.to_le_bytes());
    extended.extend(((bytes.len() - 32 + 10) as u32).to_le_bytes());
    extended.extend(0_u32.to_le_bytes());
    extended.extend(&bytes[header..]);
    rehash(&mut extended);
    assert!(TransitPack::from_bytes(&extended).is_ok());
    let visit_entry = 12 + 3 * 10 + 2;
    let offset =
        u32::from_le_bytes(bytes[visit_entry..visit_entry + 4].try_into().unwrap()) as usize;
    let mut corrupt = bytes;
    corrupt[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    rehash(&mut corrupt);
    assert!(TransitPack::from_bytes(&corrupt).is_err());
}

#[test]
fn pack_signature_valid_and_tampered_rejected() {
    let bytes = fixture().encode().unwrap();
    let key = SigningKey::from_bytes(&[13; 32]);
    let signature = key.sign(&bytes).to_bytes();
    assert!(
        TransitPack::verify_signed(&bytes, &signature, &key.verifying_key().to_bytes()).is_ok()
    );
    let mut corrupt = bytes;
    corrupt[9] ^= 1;
    assert!(
        TransitPack::verify_signed(&corrupt, &signature, &key.verifying_key().to_bytes()).is_err()
    );
}
