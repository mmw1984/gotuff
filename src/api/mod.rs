use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

pub mod ctb;
pub mod gmb;
pub mod kmb;
pub mod lrt;
pub mod mtr;

pub type EtaView = (String, String);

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

#[derive(Debug, Clone, Deserialize)]
pub struct DataResponse<T> {
    pub data: T,
}

pub async fn get_json<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    let response = reqwest::Client::new()
        .get(url)
        .header(reqwest::header::USER_AGENT, "HKTransit/0.1 (DATA.GOV.HK)")
        .send()
        .await
        .map_err(|error| format!("網絡連線失敗：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("服務暫時未能使用（{}）", response.status()));
    }
    response
        .json()
        .await
        .map_err(|error| format!("資料格式錯誤：{error}"))
}

pub fn minutes_until(eta: Option<&str>) -> Option<i64> {
    let eta = eta?.parse::<chrono::DateTime<chrono::FixedOffset>>().ok()?;
    Some(
        (eta.with_timezone(&chrono::Utc) - chrono::Utc::now())
            .num_minutes()
            .max(0),
    )
}

pub fn eta_label(eta: Option<&str>) -> String {
    match minutes_until(eta) {
        Some(0) => "即將到達".to_owned(),
        Some(minutes) => format!("{minutes} 分鐘"),
        None => "暫時未有資料".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_data_envelope() {
        let response: DataResponse<Vec<serde_json::Value>> =
            serde_json::from_str(r#"{"data":[{"route":"1A"}]}"#).unwrap();
        assert_eq!(response.data[0]["route"], "1A");
    }

    #[test]
    fn missing_eta_has_fallback() {
        assert_eq!(eta_label(None), "暫時未有資料");
    }
}
