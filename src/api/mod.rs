use chrono::TimeZone;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

pub mod amenities;
pub mod catalog;
pub mod ctb;
pub mod ferry;
pub mod gmb;
// The planner is exposed for future callers. The app does not have a journey UI yet.
#[allow(dead_code)]
pub mod journey;
pub mod kmb;
pub mod lrt;
pub mod mtr;
pub mod nearby;
// Local road graph used to estimate road-following provisional route lines.
pub mod roadnet;
// Timetable-driven nearby-route filtering and static ETAs.
pub mod schedule;
// Static rail dataset for upcoming map and nearby features.
#[allow(dead_code)]
pub mod rail_data;
// The search UI is integrated in a separate change.
#[allow(dead_code)]
pub mod search;
// Consumed by the route map, which lands separately.
#[allow(dead_code)]
pub mod shape;
pub mod tram;
// Hosted MOTIS multimodal routing used as the cloud journey planner. Stop-route
// lookup is exposed for fallback discovery while the native catalog remains primary.
pub mod transitous;

async fn get_text(url: &str, referer: &str) -> Result<String, String> {
    static CLIENT: std::sync::LazyLock<reqwest::Client> =
        std::sync::LazyLock::new(reqwest::Client::new);
    CLIENT
        .get(url)
        .header(
            reqwest::header::USER_AGENT,
            "Mozilla/5.0 (compatible; HKTransit/0.1)",
        )
        .header(reqwest::header::REFERER, referer)
        .timeout(std::time::Duration::from_secs(90))
        .send()
        .await
        .map_err(|error| format!("網絡連線失敗：{error}"))?
        .error_for_status()
        .map_err(|error| format!("服務暫時未能使用：{error}"))?
        .text()
        .await
        .map_err(|error| format!("資料格式錯誤：{error}"))
}

pub fn minutes_until_at(
    departure: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> i64 {
    ((departure - now).num_seconds() as f64 / 60.0)
        .round()
        .max(0.0) as i64
}

pub fn deserialize_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::String(value) => value,
        serde_json::Value::Number(value) => value.to_string(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    })
}

pub fn deserialize_u32<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Number(value) => value
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .ok_or_else(|| serde::de::Error::custom("expected a 32-bit unsigned integer")),
        serde_json::Value::String(value) => value
            .parse()
            .map_err(|_| serde::de::Error::custom("expected a 32-bit unsigned integer")),
        other => Err(serde::de::Error::custom(format!(
            "expected a 32-bit unsigned integer, found {other}"
        ))),
    }
}

pub fn deserialize_option_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Number(value) => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("expected a floating-point number")),
        serde_json::Value::String(value) if value.trim().is_empty() => Ok(None),
        serde_json::Value::String(value) => {
            value.parse().map(Some).map_err(serde::de::Error::custom)
        }
        other => Err(serde::de::Error::custom(format!(
            "expected a floating-point number, found {other}"
        ))),
    }
}

pub fn filter_direction<T, F>(items: Vec<T>, direction: &str, get_direction: F) -> Vec<T>
where
    F: for<'a> Fn(&'a T) -> Option<&'a str>,
{
    let expected = match direction {
        "outbound" => "O",
        "inbound" => "I",
        direction => direction,
    };
    items
        .into_iter()
        .filter(|item| get_direction(item) == Some(expected))
        .collect()
}

#[derive(Debug, Clone, Deserialize)]
pub struct DataResponse<T> {
    pub data: T,
}

pub async fn get_json<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    get_response(url)
        .await?
        .json()
        .await
        .map_err(|error| format!("資料格式錯誤：{error}"))
}

pub async fn get_route_json<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    retry_route_request(
        || async {
            let response = client()
                .get(url)
                .header(reqwest::header::USER_AGENT, "HKTransit/0.1 (DATA.GOV.HK)")
                .send()
                .await
                .map_err(|error| {
                    (
                        retriable_connect_error(&error),
                        format!("網絡連線失敗：{error}"),
                    )
                })?;
            let status = response.status();
            if !status.is_success() {
                return Err((
                    status.is_server_error() || status == reqwest::StatusCode::REQUEST_TIMEOUT,
                    format!("服務暫時未能使用（{status}）"),
                ));
            }
            response.json().await.map_err(|error: reqwest::Error| {
                (
                    error.is_timeout() || error.is_body(),
                    format!("資料格式錯誤：{error}"),
                )
            })
        },
        std::time::Duration::from_millis(350),
    )
    .await
}

async fn retry_route_request<T, F, Fut>(
    mut attempt: F,
    pause: std::time::Duration,
) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, (bool, String)>>,
{
    match attempt().await {
        Ok(value) => return Ok(value),
        Err((false, error)) => return Err(error),
        Err((true, _)) => futures_timer::Delay::new(pause).await,
    }
    attempt().await.map_err(|(_, error)| error)
}

#[cfg(not(target_arch = "wasm32"))]
fn retriable_connect_error(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout()
}

#[cfg(target_arch = "wasm32")]
fn retriable_connect_error(error: &reqwest::Error) -> bool {
    error.is_timeout()
}

pub(crate) fn client_builder(
    connect_timeout: std::time::Duration,
    timeout: std::time::Duration,
) -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder();
    #[cfg(not(target_arch = "wasm32"))]
    let builder = builder.connect_timeout(connect_timeout).timeout(timeout);
    #[cfg(target_arch = "wasm32")]
    let _ = (connect_timeout, timeout);
    builder
}

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        client_builder(
            std::time::Duration::from_secs(4),
            std::time::Duration::from_secs(8),
        )
        .build()
        .expect("HTTP client")
    });
    &CLIENT
}

async fn get_response(url: &str) -> Result<reqwest::Response, String> {
    get_response_with(client(), url).await
}

async fn get_response_with(
    client: &reqwest::Client,
    url: &str,
) -> Result<reqwest::Response, String> {
    let response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "HKTransit/0.1 (DATA.GOV.HK)")
        .send()
        .await
        .map_err(|error| format!("網絡連線失敗：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("服務暫時未能使用（{}）", response.status()));
    }
    Ok(response)
}

fn parse_eta_timestamp(eta: Option<&str>) -> Option<chrono::DateTime<chrono::Utc>> {
    let eta = eta?;
    let timestamp = chrono::DateTime::parse_from_rfc3339(eta).ok().or_else(|| {
        let local = chrono::NaiveDateTime::parse_from_str(eta, "%Y-%m-%d %H:%M:%S").ok()?;
        let hong_kong = chrono::FixedOffset::east_opt(8 * 60 * 60)?;
        hong_kong.from_local_datetime(&local).single()
    })?;
    Some(timestamp.with_timezone(&chrono::Utc))
}

pub fn eta_epoch_ms(eta: Option<&str>) -> Option<i64> {
    parse_eta_timestamp(eta).map(|timestamp| timestamp.timestamp_millis())
}

pub fn minutes_until(eta: Option<&str>) -> Option<i64> {
    let timestamp = parse_eta_timestamp(eta)?;
    Some(
        ((timestamp - chrono::Utc::now()).num_seconds() as f64 / 60.0)
            .round()
            .max(0.0) as i64,
    )
}

pub fn minutes_label(minutes: Option<i64>) -> String {
    match minutes {
        Some(..=0) => "Now".to_owned(),
        Some(minutes) => format!("{minutes} 分鐘"),
        None => "暫時未有資料".to_owned(),
    }
}

pub fn eta_label(eta: Option<&str>) -> String {
    minutes_label(minutes_until(eta))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_requests_retry_transient_failures_once() {
        use std::{future::ready, time::Duration};

        type Attempt = Result<i32, (bool, &'static str)>;
        let run = |first: Attempt, second: Attempt| {
            let mut attempts = 0;
            let result = futures::executor::block_on(retry_route_request(
                || {
                    attempts += 1;
                    ready(
                        if attempts == 1 { first } else { second }
                            .map_err(|(retry, error): (_, &str)| (retry, error.to_owned())),
                    )
                },
                Duration::ZERO,
            ));
            (result, attempts)
        };
        let (result, count) = run(Err((true, "timeout")), Ok(42));
        assert_eq!(result, Ok(42));
        assert_eq!(count, 2);
        let (result, count) = run(Err((false, "missing")), Ok(42));
        assert_eq!(result, Err("missing".to_owned()));
        assert_eq!(count, 1);
        let (result, count) = run(Err((true, "timeout")), Err((true, "offline")));
        assert_eq!(result, Err("offline".to_owned()));
        assert_eq!(count, 2);
    }

    fn future_time() -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now() + chrono::Duration::minutes(5)
    }

    #[test]
    fn parses_data_envelope() {
        let response: DataResponse<Vec<serde_json::Value>> =
            serde_json::from_str(r#"{"data":[{"route":"1A"}]}"#).unwrap();
        assert_eq!(response.data[0]["route"], "1A");
    }

    #[test]
    fn parses_coordinates_from_numbers_and_strings() {
        #[derive(Deserialize)]
        struct Coordinates {
            #[serde(deserialize_with = "deserialize_option_f64")]
            lat: Option<f64>,
            #[serde(deserialize_with = "deserialize_option_f64")]
            lon: Option<f64>,
        }

        let coordinates: Coordinates =
            serde_json::from_str(r#"{"lat":"22.32","lon":114.17}"#).unwrap();
        assert_eq!(coordinates.lat, Some(22.32));
        assert_eq!(coordinates.lon, Some(114.17));
    }

    #[test]
    fn parses_rfc3339_eta_relative_to_now() {
        let eta = future_time().to_rfc3339();
        assert!(matches!(minutes_until(Some(&eta)), Some(4 | 5)));
    }

    #[test]
    fn parses_hong_kong_local_eta_relative_to_now() {
        let hong_kong = chrono::FixedOffset::east_opt(8 * 60 * 60).unwrap();
        let eta = future_time()
            .with_timezone(&hong_kong)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        assert!(matches!(minutes_until(Some(&eta)), Some(4 | 5)));
    }

    #[test]
    fn exposes_exact_eta_epoch_for_live_pin_countdowns() {
        let eta = future_time();
        assert_eq!(
            eta_epoch_ms(Some(&eta.to_rfc3339())),
            Some(eta.timestamp_millis())
        );
    }

    #[test]
    fn formats_minute_labels() {
        assert_eq!(minutes_label(Some(0)), "Now");
        assert_eq!(minutes_label(Some(8)), "8 分鐘");
        assert_eq!(minutes_label(None), "暫時未有資料");
    }

    #[test]
    fn missing_eta_has_fallback() {
        assert_eq!(eta_label(None), "暫時未有資料");
    }

    #[test]
    fn filters_citybus_etas_by_direction() {
        let response: DataResponse<Vec<ctb::Eta>> = serde_json::from_str(include_str!(
            "fixtures/ctb_eta_route_1_stop_001027_both_directions.json"
        ))
        .unwrap();

        let inbound = filter_direction(response.data.clone(), "inbound", |eta| eta.dir.as_deref());
        let outbound = filter_direction(response.data, "O", |eta| eta.dir.as_deref());

        assert_eq!(inbound.len(), 3);
        assert!(inbound.iter().all(|eta| eta.dir.as_deref() == Some("I")));
        assert_eq!(outbound.len(), 3);
        assert!(outbound.iter().all(|eta| eta.dir.as_deref() == Some("O")));
    }
}
