//! Hong Kong Traditional Chinese and English strings for the transit app.

#![allow(dead_code, reason = "the UI will adopt this API in a follow-up")]

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    #[default]
    ZhHk,
    En,
}

macro_rules! translations {
    ($($key:ident => $zh:literal, $en:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Text {
            $($key,)*
        }

        /// Looks up a fixed label or message without allocating.
        pub const fn text(lang: Lang, key: Text) -> &'static str {
            let (zh, en) = match key {
                $(Text::$key => ($zh, $en),)*
            };
            match lang {
                Lang::ZhHk => zh,
                Lang::En => en,
            }
        }

        #[cfg(test)]
        const TEXT_KEYS: &[Text] = &[$(Text::$key,)*];
    };
}

translations! {
    Back => "返回", "Back";
    BrandMark => "行", "HK";
    AppName => "港行 HK Transit", "HK Transit";
    AppSubtitle => "香港實時交通", "Real-time Hong Kong transit";
    Live => "即時", "Live";
    Bus => "巴士", "Bus";
    Minibus => "小巴", "Minibus";
    Mtr => "港鐵", "MTR";
    LightRail => "輕鐵", "Light Rail";
    Favourites => "收藏", "Favourites";
    Loading => "載入中…", "Loading…";
    LoadingArrivals => "載入即時到站…", "Loading live arrivals…";
    LiveArrivalsUnavailable => "暫時攞唔到即時到站時間", "Live arrivals unavailable";
    Retry => "再試一次", "Try again";
    NoData => "暫時未有資料", "No data available";
    NoStopData => "暫時未有車站資料", "No stop data available";
    NoArrivalData => "暫時未有到站資料", "No arrival data available";
    NoScheduleData => "暫時未有班次資料", "No schedules available";
    Arriving => "即將抵達", "Arriving";
    FullRoute => "睇完整路線", "Full route";
    CollapseRoute => "收起路線", "Collapse route";

    LiveRouteSearch => "即時路線搜尋", "Live route search";
    BusOperators => "九巴 · 城巴", "KMB · Citybus";
    SearchRoutes => "搜尋路線或目的地", "Search by route or destination";
    Clear => "清除", "Clear";
    NoMatchingRoutes => "搵唔到符合嘅路線", "No matching routes";
    Routes => "路線", "Routes";
    Kmb => "九巴", "KMB";
    Citybus => "城巴", "Citybus";
    LongWin => "龍運", "Long Win";
    NewLantao => "嶼巴", "New Lantao";
    GreenMinibus => "綠色小巴", "Green Minibus";
    KmbLiveArrivals => "九巴 · 實時到站", "KMB · Live arrivals";
    CitybusLiveArrivals => "城巴 · 實時到站", "Citybus · Live arrivals";
    SwitchDirection => "轉換方向", "Switch direction";
    RefreshStatus => "每 30 秒更新 · 已更新", "Refreshes every 30 seconds · Updated";
    SelectStop => "撳選車站查看到站時間", "Select a stop to see arrival times";

    HongKongIsland => "港島", "Hong Kong Island";
    Kowloon => "九龍", "Kowloon";
    NewTerritories => "新界", "New Territories";
    RegionalServices => "地區專線", "Regional services";
    SearchMinibusRoutes => "搜尋小巴路線", "Search minibus routes";
    BackToDirections => "‹ 方向選擇", "‹ Directions";
    BackToRoutes => "‹ 路線列表", "‹ Route list";
    SelectServiceAndDirection => "選擇班次及方向", "Select a service and direction";
    NoRouteDirections => "暫時未有路線方向", "No route directions available";
    NoMinibusRoutes => "暫時未有小巴路線", "No minibus routes available";
    NoRouteData => "暫時未有路線資料", "No route data available";
    PublicLightBus => "公共小巴", "Public light bus";

    LiveTrainInfo => "列車即時資訊", "Live train information";
    MtrCorporation => "港鐵公司", "MTR Corporation";
    SearchMtrStations => "搜尋港鐵車站", "Search MTR stations";
    BackToStations => "‹ 車站列表", "‹ Station list";
    Citybound => "往市區", "Citybound";
    Outbound => "往郊區", "Outbound";
    NorthwestNewTerritories => "新界北西區", "Northwest New Territories";
    SearchLightRailStops => "搜尋輕鐵車站", "Search Light Rail stops";
    Stations => "車站", "Stations";

    AirportExpress => "機場快綫", "Airport Express";
    TungChungLine => "東涌線", "Tung Chung Line";
    TuenMaLine => "屯馬線", "Tuen Ma Line";
    TseungKwanOLine => "將軍澳線", "Tseung Kwan O Line";
    TsuenWanLine => "荃灣線", "Tsuen Wan Line";
    IslandLine => "港島線", "Island Line";
    KwunTongLine => "觀塘線", "Kwun Tong Line";
    EastRailLine => "東鐵線", "East Rail Line";
    SouthIslandLine => "南港島線", "South Island Line";
    DisneylandResortLine => "迪士尼綫", "Disneyland Resort Line";

    StopSaved => "★ 已收藏", "★ Saved";
    SaveStop => "☆ 收藏車站", "☆ Save stop";
    FrequentStops => "常用車站", "Frequent stops";
    SaveFrequentStops => "收藏常用車站，方便快速查看", "Save your frequent stops for quick access";
    FavouritesHelp => "喺巴士、小巴、港鐵或輕鐵路線入面撳「收藏」，就可以喺呢度睇即時資訊。", "Save a stop from a bus, minibus, MTR or Light Rail route to see its live arrivals here.";
    OneFavouriteStop => "1 個車站", "1 stop";
    NoFavourites => "未有收藏", "No favourites yet";
    RemoveFavourite => "移除收藏", "Remove favourite";
    ReorderFavourite => "拖曳調整順序", "Drag to reorder";
    Remove => "移除", "Remove";
    Edit => "編輯", "Edit";
    Done => "完成", "Done";
    Close => "關閉", "Close";

    MissingLineColumn => "找不到路線欄位", "Missing line column";
    MissingDirectionColumn => "找不到方向欄位", "Missing direction column";
    MissingStationCodeColumn => "找不到車站代碼欄位", "Missing station code column";
    MissingChineseStationNameColumn => "找不到中文站名欄位", "Missing Chinese station name column";
    MissingEnglishStationNameColumn => "找不到英文站名欄位", "Missing English station name column";
    MissingLightRailStopIdColumn => "找不到輕鐵車站代碼欄位", "Missing Light Rail stop ID column";
    MissingLightRailChineseStopNameColumn => "找不到輕鐵中文站名欄位", "Missing Chinese Light Rail stop name column";
    MissingLightRailEnglishStopNameColumn => "找不到輕鐵英文站名欄位", "Missing English Light Rail stop name column";

    OnboardingTagline => "香港交通，一目瞭然。", "Hong Kong transit at a glance.";
    OnboardingSelectLanguage => "選擇語言", "Select language";
    OnboardingNext => "繼續", "Next";
    OnboardingSwipeTitle => "滑動切換", "Swipe between views";
    OnboardingSwipeBody => "喺主畫面左右滑動，切換附近車站同收藏路線。", "Swipe left or right on the home screen to switch between nearby stops and favourites.";
    OnboardingSwipeAlt => "左右滑動手勢示意圖", "Illustration of a horizontal swipe gesture";
    OnboardingGotIt => "知道了", "Got it";
    OnboardingDisclaimerTitle => "免責聲明", "Disclaimer";
    OnboardingDisclaimerBody => "班次時間由營辦商提供，僅供參考，實際到站時間可能有誤差。", "Arrival times are provided by transport operators and are for reference only. Actual arrival times may vary.";
    OnboardingStart => "開始使用", "Start using";
}

// Keep whole phrases together so each language can place arguments naturally.
macro_rules! localized_formats {
    ($($visibility:vis fn $function:ident($($arg:ident: $ty:ty),+) => $zh:literal, $en:literal;)*) => {
        $(
            $visibility fn $function(lang: Lang, $($arg: $ty),+) -> String {
                match lang {
                    Lang::ZhHk => format!($zh, $($arg),+),
                    Lang::En => format!($en, $($arg),+),
                }
            }
        )*
    };
}

localized_formats! {
    pub fn route_count(count: usize) => "{} 條", "{}";
    pub fn station_count(count: usize) => "{} 個", "{}";
    pub fn destination(name: &str) => "往 {}", "To {}";
    pub fn origin(name: &str) => "由 {}", "From {}";
    pub fn stop_offset(minutes: i64) => "+{}分", "+{} min";
    pub fn minibus_route(code: &str) => "小巴 {}", "Minibus {}";
    pub fn direction(sequence: &str) => "方向 {}", "Direction {}";
    pub fn line_stations(line: &str) => "{}車站", "{} stations";
    pub fn platform(id: &str) => "月台 {}", "Platform {}";
    pub fn light_rail_live_arrivals(station: &str) => "{} · 輕鐵實時班次", "{} · Live Light Rail arrivals";
    pub fn light_rail_destination(route: &str, name: &str) => "{} 往 {}", "{} to {}";
    pub fn favourite_minibus_title(code: &str, stop: &str) => "小巴 {} · {}", "Minibus {} · {}";
    pub fn network_error(detail: &str) => "網絡連線失敗：{}", "Network connection failed: {}";
    pub fn service_unavailable(status: &str) => "服務暫時未能使用（{}）", "Service temporarily unavailable ({})";
    pub fn data_error(detail: &str) => "資料格式錯誤：{}", "Invalid data format: {}";

    fn minute_count(minutes: i64) => "{} 分鐘", "{} min";
    fn distance_metres(metres: u32) => "{} 米", "{} m";
    fn distance_kilometres(kilometres: f64) => "{:.1} 公里", "{:.1} km";
    fn favourite_stops_count(count: usize) => "{} 個車站", "{} stops";
}

pub fn favourite_stop_count(lang: Lang, count: usize) -> String {
    if count == 1 {
        text(lang, Text::OneFavouriteStop).to_owned()
    } else {
        favourite_stops_count(lang, count)
    }
}

/// Formats an ETA in minutes. Zero and overdue ETAs both display as arriving.
pub fn format_minutes(lang: Lang, minutes: Option<i64>) -> String {
    match minutes {
        Some(..=0) => text(lang, Text::Arriving).to_owned(),
        Some(minutes) => minute_count(lang, minutes),
        None => text(lang, Text::NoData).to_owned(),
    }
}

/// Formats whole metres below 1 km and kilometres to one decimal place from 1 km.
pub fn format_distance(lang: Lang, metres: u32) -> String {
    if metres < 1_000 {
        distance_metres(lang, metres)
    } else {
        distance_kilometres(lang, f64::from(metres) / 1_000.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    Kmb,
    Citybus,
    LongWin,
    NewLantao,
    GreenMinibus,
    Mtr,
    LightRail,
}

pub const fn operator_name(lang: Lang, operator: Operator) -> &'static str {
    let key = match operator {
        Operator::Kmb => Text::Kmb,
        Operator::Citybus => Text::Citybus,
        Operator::LongWin => Text::LongWin,
        Operator::NewLantao => Text::NewLantao,
        Operator::GreenMinibus => Text::GreenMinibus,
        Operator::Mtr => Text::Mtr,
        Operator::LightRail => Text::LightRail,
    };
    text(lang, key)
}

/// Returns the localized line name, or the original code for an unknown line.
pub fn mtr_line_name(lang: Lang, code: &str) -> &str {
    let key = match code {
        "AEL" => Text::AirportExpress,
        "TCL" => Text::TungChungLine,
        "TML" => Text::TuenMaLine,
        "TKL" => Text::TseungKwanOLine,
        "TWL" => Text::TsuenWanLine,
        "ISL" => Text::IslandLine,
        "KTL" => Text::KwunTongLine,
        "EAL" => Text::EastRailLine,
        "SIL" => Text::SouthIslandLine,
        "DRL" => Text::DisneylandResortLine,
        _ => return code,
    };
    text(lang, key)
}

/// Selects a borrowed name from an API field pair such as `name_tc` and `name_en`.
/// If the preferred field is blank, returns the other field verbatim.
pub fn name<'a>(lang: Lang, zh: &'a str, en: &'a str) -> &'a str {
    let (preferred, fallback) = match lang {
        Lang::ZhHk => (zh, en),
        Lang::En => (en, zh),
    };
    if preferred.trim().is_empty() {
        fallback
    } else {
        preferred
    }
}

#[cfg(test)]
mod tests;
