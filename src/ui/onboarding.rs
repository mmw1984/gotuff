//! First-launch onboarding: brand welcome, swipe tutorial and ETA disclaimer.

use std::time::Duration;

use dioxus::prelude::*;
use futures_timer::Delay;

use crate::{
    haptics::{haptic, Haptic},
    i18n::{text, Lang, Text},
    store,
};

const PAGE_COUNT: usize = 3;
const CONFETTI_PIECES: usize = 12;
const SWIPE_THRESHOLD_PX: f64 = 50.0;
const FINISH_FALLBACK: Duration = Duration::from_millis(1_400);

#[derive(Clone, Copy, PartialEq)]
enum SwipeAxis {
    Pending,
    Horizontal,
    Vertical,
}

fn swipe_axis(axis: SwipeAxis, x: f64, y: f64) -> SwipeAxis {
    if axis != SwipeAxis::Pending || x.abs().max(y.abs()) < 8.0 {
        return axis;
    }
    if x.abs() > y.abs() {
        SwipeAxis::Horizontal
    } else {
        SwipeAxis::Vertical
    }
}

#[component]
pub fn OnboardingFlow(on_finish: EventHandler<()>) -> Element {
    let mut language = use_signal(Lang::default);
    let page = use_signal(|| 0_usize);
    let mut drag_start = use_signal(|| None::<(f64, f64, SwipeAxis)>);
    let mut drag_offset = use_signal(|| 0.0_f64);
    let finishing = use_signal(|| false);
    let finished = use_signal(|| false);

    use_future(move || async move {
        let settings = store::STORE.load_settings().await.unwrap_or_default();
        language.set(match settings.language {
            store::Language::ZhHk => Lang::ZhHk,
            store::Language::En => Lang::En,
        });
    });

    let lang = language();
    let offset = page() * 100;

    rsx! {
        div {
            class: if finishing() { "onboarding-container finishing" } else { "onboarding-container" },
            onanimationend: move |event| {
                if event.animation_name() == "onboarding-exit" {
                    finish_once(finished, on_finish);
                }
            },
            div {
                class: "progress-dots",
                aria_hidden: "true",
                for index in 0..PAGE_COUNT {
                    span {
                        key: "dot-{index}",
                        class: if index == page() { "progress-dot active" } else { "progress-dot" },
                    }
                }
            }
            div {
                class: "onboarding-content-wrapper",
                div {
                    class: if drag_start().is_some_and(|(_, _, axis)| axis == SwipeAxis::Horizontal) { "onboarding-page-wrapper dragging" } else { "onboarding-page-wrapper" },
                    "inert": finishing().then_some(""),
                    style: "transform: translateX(calc(-{offset}% + {drag_offset}px));",
                    onpointerdown: move |event| {
                        if event.is_primary() && !finishing() {
                            let point = event.client_coordinates();
                            drag_start.set(Some((point.x, point.y, SwipeAxis::Pending)));
                        }
                    },
                    onpointermove: move |event| {
                        if !event.is_primary() { return; }
                        if let Some((x, y, axis)) = drag_start() {
                            let point = event.client_coordinates();
                            let dx = point.x - x;
                            let next_axis = swipe_axis(axis, dx, point.y - y);
                            if next_axis != axis {
                                drag_start.set(Some((x, y, next_axis)));
                            }
                            if next_axis == SwipeAxis::Horizontal {
                                let at_edge = (page() == 0 && dx > 0.0)
                                    || (page() == PAGE_COUNT - 1 && dx < 0.0);
                                drag_offset.set(if at_edge { dx * 0.2 } else { dx });
                            }
                        }
                    },
                    onpointerup: move |event| {
                        if !event.is_primary() { return; }
                        drag_offset.set(0.0);
                        if let Some((start_x, start_y, axis)) = drag_start.write().take() {
                            let point = event.client_coordinates();
                            let delta_x = point.x - start_x;
                            if delta_x.abs() >= SWIPE_THRESHOLD_PX
                                && swipe_axis(axis, delta_x, point.y - start_y) == SwipeAxis::Horizontal
                            {
                                let current = page();
                                let next = if delta_x < 0.0 {
                                    (current + 1).min(PAGE_COUNT - 1)
                                } else {
                                    current.saturating_sub(1)
                                };
                                go_to_page(page, next);
                            }
                        }
                    },
                    onpointercancel: move |event| {
                        if !event.is_primary() { return; }
                        drag_offset.set(0.0);
                        drag_start.set(None);
                    },
                    onpointerleave: move |event| {
                        if !event.is_primary() { return; }
                        drag_offset.set(0.0);
                        drag_start.set(None);
                    },
                    div {
                        class: "onboarding-page",
                        div {
                            class: "page-content",
                            img {
                                class: "onboarding-logo",
                                src: asset!("/assets/logo-going-pin.svg").to_string(),
                                alt: "",
                                aria_hidden: "true",
                            }
                            div {
                                class: "onboarding-brand",
                                h1 { class: "onboarding-title", "goTuff" }
                                div { class: "onboarding-subtitle", "HK TRANSIT" }
                            }
                            p {
                                class: "onboarding-description",
                                {text(lang, Text::OnboardingTagline)}
                            }
                            div {
                                class: "language-select",
                                span {
                                    class: "language-label",
                                    {text(lang, Text::OnboardingSelectLanguage)}
                                }
                                div {
                                    class: "language-options",
                                    button {
                                        class: if lang == Lang::ZhHk { "language-option selected" } else { "language-option" },
                                        r#type: "button",
                                        onclick: move |_| {
                                            persist_language(language, Lang::ZhHk);
                                        },
                                        "中文"
                                    }
                                    button {
                                        class: if lang == Lang::En { "language-option selected" } else { "language-option" },
                                        r#type: "button",
                                        onclick: move |_| {
                                            persist_language(language, Lang::En);
                                        },
                                        "English"
                                    }
                                }
                            }
                        }
                        div {
                            class: "page-actions",
                            button {
                                class: "onboarding-button",
                                r#type: "button",
                                onclick: move |_| go_to_page(page, 1),
                                {text(lang, Text::OnboardingNext)}
                            }
                        }
                    }
                    div {
                        class: "onboarding-page",
                        div {
                            class: "page-content",
                            h1 {
                                class: "onboarding-title",
                                {text(lang, Text::OnboardingSwipeTitle)}
                            }
                            p {
                                class: "onboarding-description",
                                {text(lang, Text::OnboardingSwipeBody)}
                            }
                            div {
                                class: "content-box",
                                img {
                                    src: asset!("/assets/icons/tutorial-swipe.svg"),
                                    alt: "{text(lang, Text::OnboardingSwipeAlt)}",
                                }
                            }
                        }
                        div {
                            class: "page-actions",
                            button {
                                class: "onboarding-button",
                                r#type: "button",
                                onclick: move |_| go_to_page(page, 2),
                                {text(lang, Text::OnboardingGotIt)}
                            }
                        }
                    }
                    div {
                        class: "onboarding-page",
                        div {
                            class: "page-content",
                            h1 {
                                class: "onboarding-title",
                                {text(lang, Text::OnboardingDisclaimerTitle)}
                            }
                            p {
                                class: "onboarding-description",
                                {text(lang, Text::OnboardingDisclaimerBody)}
                            }
                        }
                        div {
                            class: "page-actions",
                            button {
                                class: "onboarding-button",
                                r#type: "button",
                                onclick: move |_| begin_finish(finishing, finished, on_finish),
                                {text(lang, Text::OnboardingStart)}
                            }
                        }
                    }
                }
            }
            if finishing() {
                div {
                    class: "confetti-overlay",
                    aria_hidden: "true",
                    for index in 0..CONFETTI_PIECES {
                        span {
                            key: "confetti-{index}",
                            class: "confetti",
                        }
                    }
                }
            }
        }
    }
}

fn go_to_page(mut page: Signal<usize>, next: usize) {
    let next = next.min(PAGE_COUNT - 1);
    if next == page() {
        return;
    }
    page.set(next);
    haptic(Haptic::Light);
}

fn persist_language(mut language: Signal<Lang>, next: Lang) {
    if language() == next {
        return;
    }
    language.set(next);
    haptic(Haptic::Selection);
    spawn(async move {
        let _ = store::STORE
            .update_settings(|settings| {
                settings.language = match next {
                    Lang::ZhHk => store::Language::ZhHk,
                    Lang::En => store::Language::En,
                };
            })
            .await;
    });
}

fn begin_finish(mut finishing: Signal<bool>, finished: Signal<bool>, on_finish: EventHandler<()>) {
    if finishing() {
        return;
    }
    finishing.set(true);
    haptic(Haptic::Medium);
    spawn(async move {
        Delay::new(FINISH_FALLBACK).await;
        finish_once(finished, on_finish);
    });
}

fn finish_once(mut finished: Signal<bool>, on_finish: EventHandler<()>) {
    if !*finished.peek() {
        finished.set(true);
        on_finish.call(());
    }
}

#[cfg(test)]
mod tests {
    use super::{swipe_axis, SwipeAxis};

    #[test]
    fn swipe_locks_to_first_deliberate_axis() {
        assert!(swipe_axis(SwipeAxis::Pending, 7.0, 6.0) == SwipeAxis::Pending);
        assert!(swipe_axis(SwipeAxis::Pending, -20.0, 5.0) == SwipeAxis::Horizontal);
        assert!(swipe_axis(SwipeAxis::Horizontal, 4.0, 100.0) == SwipeAxis::Horizontal);
        assert!(swipe_axis(SwipeAxis::Pending, 5.0, 20.0) == SwipeAxis::Vertical);
        assert!(swipe_axis(SwipeAxis::Vertical, -100.0, 4.0) == SwipeAxis::Vertical);
    }
}
