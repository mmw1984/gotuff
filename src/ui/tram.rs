use dioxus::prelude::*;

use crate::api::tram::{self, ServiceNotice};
use crate::i18n::{text, Lang, Text};

const NOTICE_KEY: &str = "hk-transit:tram-notice-dismissed";
const IGNORE_KEY: &str = "hk-transit:tram-notice-ignored";

fn today() -> String {
    let hkt = chrono::FixedOffset::east_opt(8 * 3600).expect("valid HKT offset");
    chrono::Utc::now()
        .with_timezone(&hkt)
        .format("%Y-%m-%d")
        .to_string()
}

fn js_lit(value: &str) -> String {
    format!("decodeURIComponent('{}')", urlencoding::encode(value))
}

/// Service-update popup pinned to the top of the screen. Shown when a tram
/// route page is open or a tram stop is detected nearby. Official notices
/// are English-only, so the chrome is localised but the body stays verbatim.
/// 「今日不再顯示」 hides it until tomorrow; 「永久忽略」 hides it forever
/// (both localStorage).
#[component]
pub(super) fn TramNotice(lang: Lang) -> Element {
    let mut notices = use_signal(|| None::<Vec<ServiceNotice>>);
    let mut dismissed = use_signal(|| None::<i64>);
    let mut ignored = use_signal(|| None::<i64>);
    use_future(move || async move {
        let fetched = tram::service_notices().await;
        let today = today();
        if let Ok(Some(saved)) = dioxus::document::eval(&format!(
            "return localStorage.getItem({});",
            js_lit(NOTICE_KEY)
        ))
        .join::<Option<String>>()
        .await
        {
            if let Some(id) = saved
                .strip_suffix(&format!("|{today}"))
                .and_then(|id| id.parse::<i64>().ok())
            {
                dismissed.set(Some(id));
            }
        }
        if let Ok(Some(saved)) = dioxus::document::eval(&format!(
            "return localStorage.getItem({});",
            js_lit(IGNORE_KEY)
        ))
        .join::<Option<String>>()
        .await
        {
            if let Ok(id) = saved.parse::<i64>() {
                ignored.set(Some(id));
            }
        }
        notices.set(Some(fetched));
    });
    let notice = notices().and_then(|list| {
        list.into_iter()
            .find(|notice| dismissed() != Some(notice.id) && ignored() != Some(notice.id))
    });
    rsx! {
        if let Some(notice) = notice {
            div { class: "tram-notice",
                div { class: "tram-notice-body",
                    strong { "{text(lang, Text::ServiceNotice)}" }
                    p { "{notice.title}" }
                    p { "{notice.content}" }
                    div { class: "tram-notice-actions",
                        button {
                            class: "tram-notice-dismiss",
                            onclick: move |_| {
                                dismissed.set(Some(notice.id));
                                dioxus::document::eval(&format!(
                                    "localStorage.setItem({}, {});",
                                    js_lit(NOTICE_KEY),
                                    js_lit(&format!("{}|{}", notice.id, today()))
                                ));
                            },
                            "{text(lang, Text::DismissToday)}"
                        }
                        button {
                            class: "tram-notice-dismiss forever",
                            onclick: move |_| {
                                ignored.set(Some(notice.id));
                                dioxus::document::eval(&format!(
                                    "localStorage.setItem({}, {});",
                                    js_lit(IGNORE_KEY),
                                    js_lit(&notice.id.to_string())
                                ));
                            },
                            "{text(lang, Text::DismissForever)}"
                        }
                    }
                }
            }
        }
    }
}
