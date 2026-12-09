use super::*;
use crate::api::{ctb, kmb, mtr};

fn assert_localized(format: impl Fn(Lang) -> String, zh: &str, en: &str) {
    assert_eq!(format(Lang::ZhHk), zh);
    assert_eq!(format(Lang::En), en);
}

#[test]
fn defaults_to_hong_kong_traditional_chinese() {
    const BACK: &str = text(Lang::ZhHk, Text::Back);
    assert_eq!(Lang::default(), Lang::ZhHk);
    assert_eq!(BACK, "返回");
    assert_eq!(text(Lang::En, Text::Back), "Back");
}

#[test]
fn every_text_key_has_both_translations() {
    for &key in TEXT_KEYS {
        for lang in [Lang::ZhHk, Lang::En] {
            assert!(!text(lang, key).trim().is_empty(), "{key:?} in {lang:?}");
        }
    }
}

#[test]
fn formats_dynamic_ui_copy() {
    assert_localized(|lang| route_count(lang, 3), "3 條", "3");
    assert_localized(|lang| station_count(lang, 2), "2 個", "2");
    assert_localized(|lang| favourite_stop_count(lang, 0), "0 個車站", "0 stops");
    assert_localized(|lang| favourite_stop_count(lang, 1), "1 個車站", "1 stop");
    assert_localized(|lang| favourite_stop_count(lang, 3), "3 個車站", "3 stops");
    assert_localized(|lang| destination(lang, "A"), "往 A", "To A");
    assert_localized(|lang| origin(lang, "B"), "由 B", "From B");
    assert_localized(|lang| minibus_route(lang, "1A"), "小巴 1A", "Minibus 1A");
    assert_localized(|lang| direction(lang, "2"), "方向 2", "Direction 2");
    assert_localized(|lang| line_stations(lang, "X"), "X車站", "X stations");
    assert_localized(|lang| platform(lang, "1"), "月台 1", "Platform 1");
    assert_localized(
        |lang| light_rail_live_arrivals(lang, "A"),
        "A · 輕鐵實時班次",
        "A · Live Light Rail arrivals",
    );
    assert_localized(
        |lang| light_rail_destination(lang, "505", "A"),
        "505 往 A",
        "505 to A",
    );
    assert_localized(
        |lang| favourite_minibus_title(lang, "1A", "A"),
        "小巴 1A · A",
        "Minibus 1A · A",
    );
    assert_localized(
        |lang| ride_summary(lang, 1, 8.0),
        "1 個站 · 車程約 8 分鐘",
        "1 stop · about 8 min ride",
    );
    assert_localized(
        |lang| ride_summary(lang, 2, 8.0),
        "2 個站 · 車程約 8 分鐘",
        "2 stops · about 8 min ride",
    );
}

#[test]
fn formats_error_details() {
    assert_localized(
        |lang| network_error(lang, "timeout"),
        "網絡連線失敗：timeout",
        "Network connection failed: timeout",
    );
    assert_localized(
        |lang| service_unavailable(lang, "503"),
        "服務暫時未能使用（503）",
        "Service temporarily unavailable (503)",
    );
    assert_localized(
        |lang| data_error(lang, "JSON"),
        "資料格式錯誤：JSON",
        "Invalid data format: JSON",
    );
}

#[test]
fn formats_minutes_for_positive_due_overdue_and_missing_etas() {
    assert_localized(|lang| format_minutes(lang, Some(3)), "3 分鐘", "3 min");
    assert_localized(|lang| format_minutes(lang, Some(0)), "Now", "Now");
    assert_localized(|lang| format_minutes(lang, Some(-1)), "Now", "Now");
    assert_localized(
        |lang| format_minutes(lang, None),
        "暫時未有資料",
        "No data available",
    );
}

#[test]
fn switches_distance_units_at_one_kilometre() {
    assert_localized(|lang| format_distance(lang, 0), "0 米", "0 m");
    assert_localized(|lang| format_distance(lang, 999), "999 米", "999 m");
    assert_localized(|lang| format_distance(lang, 1_000), "1.0 公里", "1.0 km");
    assert_localized(|lang| format_distance(lang, 1_482), "1.5 公里", "1.5 km");
}

#[test]
fn localizes_every_operator() {
    for (operator, zh, en) in [
        (Operator::Kmb, "九巴", "KMB"),
        (Operator::Citybus, "城巴", "Citybus"),
        (Operator::LongWin, "龍運", "Long Win"),
        (Operator::NewLantao, "嶼巴", "New Lantao"),
        (Operator::GreenMinibus, "綠色小巴", "Green Minibus"),
        (Operator::Mtr, "港鐵", "MTR"),
        (Operator::LightRail, "輕鐵", "Light Rail"),
    ] {
        assert_eq!(operator_name(Lang::ZhHk, operator), zh);
        assert_eq!(operator_name(Lang::En, operator), en);
    }
}

#[test]
fn localizes_mtr_lines_and_preserves_unknown_codes() {
    for (code, en) in [
        ("AEL", "Airport Express"),
        ("TCL", "Tung Chung Line"),
        ("TML", "Tuen Ma Line"),
        ("TKL", "Tseung Kwan O Line"),
        ("TWL", "Tsuen Wan Line"),
        ("ISL", "Island Line"),
        ("KTL", "Kwun Tong Line"),
        ("EAL", "East Rail Line"),
        ("SIL", "South Island Line"),
        ("DRL", "Disneyland Resort Line"),
        ("UNKNOWN", "UNKNOWN"),
    ] {
        assert_eq!(mtr_line_name(Lang::ZhHk, code), mtr::line_name(code));
        assert_eq!(mtr_line_name(Lang::En, code), en);
    }
}

#[test]
fn borrows_the_requested_name_from_api_fields() {
    let stop = kmb::Stop {
        stop: "S1".into(),
        name_tc: "尖沙咀碼頭".into(),
        name_en: "Star Ferry".into(),
        seq: 1,
        lat: None,
        lon: None,
    };
    let station = mtr::Station {
        code: "TKO".into(),
        chinese: "將軍澳".into(),
        english: "Tseung Kwan O".into(),
        lat: None,
        lon: None,
    };
    let route: ctb::Route =
        serde_json::from_str(r#"{"route":"1","dest_tc":"跑馬地","dest_en":"Happy Valley"}"#)
            .unwrap();

    for (zh, en) in [
        (&stop.name_tc, &stop.name_en),
        (&station.chinese, &station.english),
        (&route.dest_tc, &route.dest_en),
    ] {
        assert!(std::ptr::eq(name(Lang::ZhHk, zh, en), zh.as_str()));
        assert!(std::ptr::eq(name(Lang::En, zh, en), en.as_str()));
    }
}

#[test]
fn falls_back_to_the_other_name_when_the_preferred_one_is_blank() {
    assert_eq!(name(Lang::ZhHk, "", "Star Ferry"), "Star Ferry");
    assert_eq!(name(Lang::En, "尖沙咀碼頭", " \t"), "尖沙咀碼頭");
    assert_eq!(name(Lang::En, "", ""), "");
}
