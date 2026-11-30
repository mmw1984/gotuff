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
const FINISH_DELAY: Duration = Duration::from_millis(1_200);

#[component]
pub fn OnboardingFlow(on_finish: EventHandler<()>) -> Element {
    let mut language = use_signal(Lang::default);
    let page = use_signal(|| 0_usize);
    let mut drag_start = use_signal(|| None::<(f64, f64)>);
    let finishing = use_signal(|| false);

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
            class: "onboarding-container",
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
                    class: "onboarding-page-wrapper",
                    style: "transform: translateX(-{offset}%);",
                    onpointerdown: move |event| {
                        if event.is_primary() {
                            let point = event.client_coordinates();
                            drag_start.set(Some((point.x, point.y)));
                        }
                    },
                    onpointerup: move |event| {
                        if let Some((start_x, start_y)) = drag_start.write().take() {
                            let point = event.client_coordinates();
                            let delta_x = point.x - start_x;
                            let delta_y = point.y - start_y;
                            if delta_x.abs() >= SWIPE_THRESHOLD_PX
                                && delta_x.abs() > delta_y.abs()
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
                    onpointercancel: move |_| {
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
                                h1 { class: "onboarding-title", "港行" }
                                div { class: "onboarding-subtitle", "KONGGO" }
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
                                onclick: move |_| begin_finish(finishing, on_finish),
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

fn begin_finish(mut finishing: Signal<bool>, on_finish: EventHandler<()>) {
    if finishing() {
        return;
    }
    finishing.set(true);
    haptic(Haptic::Medium);
    spawn(async move {
        Delay::new(FINISH_DELAY).await;
        on_finish.call(());
    });
}
