mod api;
mod haptics;
mod i18n;
mod live_update;
mod store;
mod ui;

fn main() {
    std::thread::spawn(api::catalog::initialise_stops);
    #[cfg(feature = "desktop")]
    {
        dioxus::LaunchBuilder::desktop().launch(ui::App);
    }
    #[cfg(not(feature = "desktop"))]
    {
        dioxus::launch(ui::App);
    }
}
