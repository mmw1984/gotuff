use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::{poll_fn, ready, Future},
    task::Poll,
    time::Duration,
};

use futures::{channel::oneshot, executor::block_on};
use serde_json::json;

use super::*;
use crate::api::kmb;
use crate::i18n::Lang;

#[derive(Default)]
struct MemoryStorage {
    values: RefCell<HashMap<String, String>>,
    read_gate: RefCell<Option<oneshot::Receiver<()>>>,
    fail_reads: Cell<bool>,
    fail_writes: Cell<bool>,
}

impl StorageBackend for &MemoryStorage {
    async fn get(&self, key: &str) -> Result<Option<String>, String> {
        let gate = self.read_gate.take();
        if let Some(gate) = gate {
            gate.await.unwrap();
        }
        if self.fail_reads.get() {
            return Err("read failed".into());
        }
        Ok(self.values.borrow().get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> impl Future<Output = Result<(), String>> {
        if self.fail_writes.get() {
            return ready(Err("write failed".into()));
        }
        self.values.borrow_mut().insert(key.into(), value.into());
        ready(Ok(()))
    }
}

const LEGACY_JSON: &str = r#"[
    {"mode":"bus","route":"1A","company":"KMB","direction":"O","service_type":"1","stop_id":"S1","stop_name":"尖沙咀"},
    {"mode":"minibus","route_id":"1","route_code":"3","route_seq":"1","stop_seq":"1","stop_id":"S2","stop_name":"中環"},
    {"mode":"mtr","line":"TKL","station":"TKO","station_name":"將軍澳"},
    {"mode":"lrt","station_id":"100","station_name":"屯門碼頭"}
]"#;

#[test]
fn migrates_legacy_favourites_and_uses_the_new_key_after_edits() {
    block_on(async {
        let backend = MemoryStorage::default();
        (&backend)
            .set(LEGACY_FAVOURITES_KEY, LEGACY_JSON)
            .await
            .unwrap();
        let store = Store::new(&backend);

        let mut items = store.load_favourites().await.unwrap();
        assert_eq!(
            items
                .iter()
                .map(|f| f.title(Lang::ZhHk))
                .collect::<Vec<_>>(),
            [
                "1A · 尖沙咀",
                "小巴 3 · 中環",
                "港鐵 · 將軍澳",
                "輕鐵 · 屯門碼頭"
            ]
        );
        assert_eq!(
            (&backend).get(FAVOURITES_KEY).await.unwrap().as_deref(),
            Some(LEGACY_JSON)
        );

        let removed = items.remove(0);
        assert!(!contains(&items, &removed));
        store.save_favourites(&items);
        let reopened = Store::new(&backend);
        assert_eq!(reopened.load_favourites().await.unwrap(), items);
        reopened.save_favourites(&[]);
        assert!(Store::new(&backend)
            .load_favourites()
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            (&backend)
                .get(LEGACY_FAVOURITES_KEY)
                .await
                .unwrap()
                .as_deref(),
            Some(LEGACY_JSON)
        );
    });
}

#[test]
fn citybus_bookmarks_keep_their_identity_when_the_snapshot_changes() {
    let stop = |direction: &str, service_type: &str, stop_name: &str| Favourite::Bus {
        route: "720".into(),
        company: "CTB".into(),
        direction: direction.into(),
        service_type: service_type.into(),
        stop_id: "003155".into(),
        stop_name: stop_name.into(),
        stop_name_en: String::new(),
    };
    let saved = [stop("OI", "", "嘉亨灣")];
    assert!(contains(&saved, &stop("O", "1", "西灣河 (嘉亨灣)")));
    assert!(!contains(&saved, &stop("I", "1", "西灣河 (嘉亨灣)")));
}

#[test]
fn reorder_moves_items_and_clamps_the_target() {
    let fav = |stop_id: &str| Favourite::Lrt {
        station_id: stop_id.into(),
        station_name: stop_id.into(),
        station_name_en: String::new(),
        route: None,
        direction: None,
    };
    let mut items = vec![fav("a"), fav("b"), fav("c")];
    reorder(&mut items, 0, 1);
    assert_eq!(items, vec![fav("b"), fav("a"), fav("c")]);
    reorder(&mut items, 0, 99);
    assert_eq!(items, vec![fav("a"), fav("c"), fav("b")]);
    reorder(&mut items, 5, 0);
    assert_eq!(items, vec![fav("a"), fav("c"), fav("b")]);
}

#[test]
fn guards_saves_before_and_during_load() {
    block_on(async {
        let backend = MemoryStorage::default();
        let store = Store::new(&backend);
        store.save_favourites(&[]);
        assert!(backend.values.borrow().is_empty());

        let (resume, gate) = oneshot::channel();
        backend.read_gate.replace(Some(gate));
        let mut load = std::pin::pin!(store.load_favourites());
        poll_fn(|cx| {
            assert!(load.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        store.save_favourites(&[]);
        assert!(backend.values.borrow().is_empty());

        resume.send(()).unwrap();
        assert!(load.await.unwrap().is_empty());
        store.save_favourites(&[]);
        assert_eq!(backend.values.borrow()[FAVOURITES_KEY], "[]");
    });
}

#[test]
fn preserves_favourites_if_storage_cannot_be_read_or_decoded() {
    block_on(async {
        let backend = MemoryStorage::default();
        (&backend).set(FAVOURITES_KEY, "unreadable").await.unwrap();
        let store = Store::new(&backend);
        backend.fail_reads.set(true);
        assert!(store.load_favourites().await.is_err());
        store.save_favourites(&[]);
        backend.fail_reads.set(false);
        assert!(store.load_favourites().await.is_err());
        store.save_favourites(&[]);
        assert_eq!(backend.values.borrow()[FAVOURITES_KEY], "unreadable");
    });
}

#[test]
fn a_failed_migration_keeps_favourites_available_and_can_retry() {
    block_on(async {
        let backend = MemoryStorage::default();
        (&backend)
            .set(LEGACY_FAVOURITES_KEY, LEGACY_JSON)
            .await
            .unwrap();
        backend.fail_writes.set(true);
        let items = Store::new(&backend).load_favourites().await.unwrap();
        assert_eq!(items.len(), 4);
        assert!(!backend.values.borrow().contains_key(FAVOURITES_KEY));

        backend.fail_writes.set(false);
        assert_eq!(Store::new(&backend).load_favourites().await.unwrap(), items);
        assert_eq!(backend.values.borrow()[FAVOURITES_KEY], LEGACY_JSON);
    });
}

#[test]
fn cache_checks_key_version_and_exact_expiry() {
    block_on(async {
        let backend = MemoryStorage::default();
        let store = Store::new(&backend);
        let payload = json!({"stops": ["尖沙咀", "中環"], "count": 2});
        store
            .cache_put("stops", 1, &payload, Duration::from_millis(10), 100)
            .await
            .unwrap();
        let reopened = Store::new(&backend);
        assert_eq!(
            reopened.cache_get("stops", 1, 109).await.unwrap(),
            Some(payload)
        );
        for (key, version, now) in [("stops", 1, 110), ("stops", 2, 109), ("routes", 1, 109)] {
            assert_eq!(
                reopened
                    .cache_get::<serde_json::Value>(key, version, now)
                    .await
                    .unwrap(),
                None
            );
        }
        assert_eq!(
            reopened
                .cache_get::<Vec<String>>("stops", 1, 109)
                .await
                .unwrap(),
            None
        );
        (&backend).set("hk-transit:cache:stops", "{").await.unwrap();
        assert_eq!(
            store
                .cache_get::<serde_json::Value>("stops", 1, 109)
                .await
                .unwrap(),
            None
        );
    });
}

#[test]
fn route_and_stop_lists_can_be_reopened_offline() {
    block_on(async {
        let backend = MemoryStorage::default();
        let store = Store::new(&backend);
        let ttl = Duration::from_secs(60);
        let time = Cell::new(100);
        let routes = vec![kmb::Route {
            route: "1A".into(),
            bound: "O".into(),
            service_type: "1".into(),
            orig_tc: "中環".into(),
            dest_tc: "尖沙咀".into(),
            orig_en: "Central".into(),
            dest_en: "Tsim Sha Tsui".into(),
        }];
        let stops = vec![kmb::Stop {
            stop: "S1".into(),
            name_tc: "尖沙咀".into(),
            name_en: "Tsim Sha Tsui".into(),
            seq: 1,
            lat: None,
            lon: None,
        }];
        let online = store.cache_get_or_fetch("kmb:routes", 1, ttl, || time.get(), async {
            time.set(200);
            Ok::<_, &str>(routes.clone())
        });
        assert_eq!(online.await.unwrap(), routes);
        store
            .cache_put("kmb:1A:O:1:stops", 1, &stops, ttl, 200)
            .await
            .unwrap();

        let reopened = Store::new(&backend);
        let cached_routes: Vec<kmb::Route> = reopened
            .cache_get_or_fetch("kmb:routes", 1, ttl, || 60_150, async {
                panic!("fresh route cache should bypass the network")
            })
            .await
            .unwrap_or_else(|_: &str| unreachable!());
        let cached_stops: Vec<kmb::Stop> = reopened
            .cache_get_or_fetch("kmb:1A:O:1:stops", 1, ttl, || 60_150, async {
                panic!("fresh stop cache should bypass the network")
            })
            .await
            .unwrap_or_else(|_: &str| unreachable!());
        assert_eq!(cached_routes, routes);
        assert_eq!(cached_stops, stops);
        assert_eq!(
            reopened
                .cache_get_or_fetch(
                    "kmb:routes",
                    1,
                    ttl,
                    || 60_200,
                    ready(Err::<Vec<kmb::Route>, _>("offline"))
                )
                .await,
            Err("offline")
        );
    });
}

#[test]
fn a_storage_failure_does_not_discard_a_fetched_value() {
    block_on(async {
        let backend = MemoryStorage::default();
        backend.fail_reads.set(true);
        backend.fail_writes.set(true);
        let store = Store::new(&backend);
        let result = store
            .cache_get_or_fetch(
                "routes",
                1,
                Duration::from_secs(1),
                || 0,
                ready(Ok::<_, ()>(vec!["1A".to_owned()])),
            )
            .await;
        assert_eq!(result, Ok(vec!["1A".to_owned()]));
    });
}

#[test]
fn recent_searches_deduplicate_trim_cap_and_persist() {
    block_on(async {
        let backend = MemoryStorage::default();
        let store = Store::new(&backend);
        for index in 0..22 {
            store.record_search(&format!("bus {index}")).await.unwrap();
        }
        store.record_search("  BUS 15  ").await.unwrap();
        store.record_search("  ").await.unwrap();

        let searches = Store::new(&backend).recent_searches().await.unwrap();
        let expected = std::iter::once("BUS 15".to_owned())
            .chain(
                (2..22)
                    .rev()
                    .filter(|index| *index != 15)
                    .map(|index| format!("bus {index}")),
            )
            .collect::<Vec<_>>();
        assert_eq!(searches, expected);
    });
}

#[test]
fn recent_routes_use_mode_and_route_identity_and_cap_at_20() {
    block_on(async {
        let backend = MemoryStorage::default();
        let store = Store::new(&backend);
        let route = |transport, id: u32| ViewedRoute {
            transport,
            id: id.to_string(),
        };
        for id in 0..22 {
            store
                .record_route_view(route(TransportFilter::Bus, id))
                .await
                .unwrap();
        }
        let bus = route(TransportFilter::Bus, 15);
        let minibus = route(TransportFilter::Minibus, 15);
        store.record_route_view(bus.clone()).await.unwrap();
        store.record_route_view(minibus.clone()).await.unwrap();

        let routes = Store::new(&backend).recent_routes().await.unwrap();
        assert_eq!(&routes[..2], &[minibus, bus.clone()]);
        assert_eq!(routes.iter().filter(|entry| **entry == bus).count(), 1);
        assert_eq!(routes.len(), 20);
        assert_eq!(routes.last(), Some(&route(TransportFilter::Bus, 3)));
    });
}

#[test]
fn settings_defaults_partial_json_and_round_trip() {
    block_on(async {
        let backend = MemoryStorage::default();
        let store = Store::new(&backend);
        assert_eq!(store.load_settings().await.unwrap(), Settings::default());
        let partial: Settings = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert_eq!(
            partial,
            Settings {
                language: Language::En,
                ..Settings::default()
            }
        );
        assert_eq!(serde_json::to_value(Language::ZhHk).unwrap(), "zh-HK");

        let settings = Settings {
            language: Language::En,
            transport_filters: vec![TransportFilter::Bus, TransportFilter::Mtr],
            haptics: false,
            map_style: "liberty".into(),
            onboarded: true,
            search_animation: crate::store::SearchAnimation::B,
            performance_mode: crate::store::PerformanceMode::On,
            thermal_optimization: false,
            cloud_routing: false,
            unified_route_design: false,
            home: Some(crate::store::QuickPlace {
                lat: 22.3,
                lon: 114.1,
                name: "屋企".into(),
            }),
            work: None,
        };
        store.save_settings(&settings).await.unwrap();
        assert_eq!(
            Store::new(&backend).load_settings().await.unwrap(),
            settings
        );
    });
}
