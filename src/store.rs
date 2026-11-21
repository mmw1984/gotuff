use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

static INITIAL_LOAD_COMPLETED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Favourite {
    Bus {
        route: String,
        company: String,
        direction: String,
        service_type: String,
        stop_id: String,
        stop_name: String,
    },
    Minibus {
        route_id: String,
        route_code: String,
        route_seq: String,
        stop_seq: String,
        stop_id: String,
        stop_name: String,
    },
    Mtr {
        line: String,
        station: String,
        station_name: String,
    },
    Lrt {
        station_id: String,
        station_name: String,
    },
}

impl Favourite {
    pub fn title(&self) -> String {
        match self {
            Self::Bus {
                route, stop_name, ..
            } => format!("{route} · {stop_name}"),
            Self::Minibus {
                route_code,
                stop_name,
                ..
            } => format!("小巴 {route_code} · {stop_name}"),
            Self::Mtr { station_name, .. } => format!("港鐵 · {station_name}"),
            Self::Lrt { station_name, .. } => format!("輕鐵 · {station_name}"),
        }
    }
}

pub fn contains(items: &[Favourite], candidate: &Favourite) -> bool {
    items.iter().any(|item| item == candidate)
}

pub async fn load() -> Vec<Favourite> {
    let evaluation =
        dioxus::document::eval("return localStorage.getItem('hk-transit-favourites') || '[]';");
    let Ok(json) = evaluation.join::<String>().await else {
        return Vec::new();
    };
    let items = serde_json::from_str(&json).unwrap_or_default();
    INITIAL_LOAD_COMPLETED.store(true, Ordering::Release);
    items
}

pub fn save(items: &[Favourite]) {
    if !INITIAL_LOAD_COMPLETED.load(Ordering::Acquire) {
        return;
    }
    let Ok(json) = serde_json::to_string(items) else {
        return;
    };
    let encoded = serde_json::to_string(&json).unwrap_or_else(|_| "\"[]\"".to_owned());
    dioxus::document::eval(&format!(
        "localStorage.setItem('hk-transit-favourites', {encoded});"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favourites_round_trip_as_json() {
        let item = Favourite::Bus {
            route: "1A".into(),
            company: "KMB".into(),
            direction: "O".into(),
            service_type: "1".into(),
            stop_id: "S1".into(),
            stop_name: "尖沙咀".into(),
        };
        let encoded = serde_json::to_string(&vec![item.clone()]).unwrap();
        let decoded: Vec<Favourite> = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, vec![item]);
    }
}
