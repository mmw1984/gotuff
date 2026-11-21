//! Bridge to the Android Live Update notification (`window.HkAndroid`).
//! Nothing here runs unless the user taps 釘選班次.

use dioxus::prelude::*;

pub static PINNED: GlobalSignal<Option<String>> = Signal::global(|| None);

pub fn available() -> bool {
    cfg!(target_os = "android")
}

pub fn departure_epoch_ms(eta: Option<&str>) -> Option<i64> {
    let eta = eta?;
    let timestamp = chrono::DateTime::parse_from_rfc3339(eta).ok().or_else(|| {
        use chrono::TimeZone;
        let local = chrono::NaiveDateTime::parse_from_str(eta, "%Y-%m-%d %H:%M:%S").ok()?;
        chrono::FixedOffset::east_opt(8 * 60 * 60)?
            .from_local_datetime(&local)
            .single()
    })?;
    Some(timestamp.timestamp_millis())
}

pub fn pin_payload(route: &str, destination: &str, stop: &str, departure_ms: i64) -> String {
    serde_json::json!({
        "route": route,
        "destination": destination,
        "stop": stop,
        "departureEpochMs": departure_ms,
    })
    .to_string()
}

pub fn pin(key: String, route: &str, destination: &str, stop: &str, departure_ms: i64) {
    let payload = pin_payload(route, destination, stop, departure_ms);
    let argument = serde_json::to_string(&payload).unwrap_or_default();
    document::eval(&format!("window.HkAndroid?.pinRoute({argument});"));
    *PINNED.write() = Some(key);
}

pub fn unpin() {
    document::eval("window.HkAndroid?.unpinRoute();");
    *PINNED.write() = None;
}

pub async fn listen_for_native_unpin() {
    let mut evaluation = document::eval(
        r#"
            window.addEventListener("hk-unpinned", () => dioxus.send(true));
            await new Promise(() => {});
        "#,
    );
    while evaluation.recv::<bool>().await.is_ok() {
        *PINNED.write() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc3339_and_local_hong_kong_times() {
        let rfc = departure_epoch_ms(Some("2024-01-01T08:00:00+08:00"));
        let local = departure_epoch_ms(Some("2024-01-01 08:00:00"));
        assert_eq!(rfc, Some(1_704_067_200_000));
        assert_eq!(local, rfc);
        assert_eq!(departure_epoch_ms(Some("soon")), None);
        assert_eq!(departure_epoch_ms(None), None);
    }

    #[test]
    fn payload_matches_native_contract() {
        let payload: serde_json::Value =
            serde_json::from_str(&pin_payload("1A", "中秀茂坪", "尖沙咀", 42)).unwrap();
        assert_eq!(payload["route"], "1A");
        assert_eq!(payload["destination"], "中秀茂坪");
        assert_eq!(payload["stop"], "尖沙咀");
        assert_eq!(payload["departureEpochMs"], 42);
    }
}
