mod api;
mod haptics;
mod i18n;
mod store;
mod ui;

fn main() {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();

    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::spawn(api::catalog::initialise_stops);
        std::thread::spawn(api::schedule::warm);
    }
    #[cfg(feature = "desktop")]
    {
        dioxus::LaunchBuilder::desktop().launch(ui::App);
    }
    #[cfg(not(feature = "desktop"))]
    {
        dioxus::launch(ui::App);
    }
}
