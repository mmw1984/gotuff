//! Hong Kong Traditional Chinese and English strings for the transit app.

#![allow(dead_code, reason = "the UI will adopt this API in a follow-up")]

use std::borrow::Cow;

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
    Arriving => "開出", "Leaving now";
    ArrivingNow => "Now", "Now";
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
    PinDeparture => "釘選班次", "Pin departure";
    UnpinDeparture => "取消釘選", "Unpin departure";
    FrequentStops => "常用車站", "Frequent stops";
    SaveFrequentStops => "收藏常用車站，方便快速查看", "Save your frequent stops for quick access";
    FavouritesHelp => "喺巴士、小巴、港鐵、輕鐵或電車路線入面撳「收藏」，就可以喺呢度睇即時資訊。", "Save a stop from a bus, minibus, MTR, Light Rail or tram route to see its live arrivals here.";
    OneFavouriteStop => "1 個車站", "1 stop";
    NoFavourites => "未有收藏", "No favourites yet";
    RemoveFavourite => "移除收藏", "Remove favourite";
    ReorderFavourite => "拖曳調整順序", "Drag to reorder";
    Remove => "移除", "Remove";
    Edit => "編輯", "Edit";
    Done => "完成", "Done";
    Close => "關閉", "Close";
    EnlargePhoto => "放大相片", "Enlarge photo";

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
    OnboardingSwipeTitle => "滑動切換", "Swipe to switch";
    OnboardingSwipeBody => "喺班次卡上左右滑動，切換往返方向。", "Swipe left or right on a departure card to switch directions.";
    OnboardingSwipeAlt => "左右滑動手勢示意圖", "Illustration of a horizontal swipe gesture";
    OnboardingGotIt => "知道了", "Got it";
    OnboardingDisclaimerTitle => "免責聲明", "Disclaimer";
    OnboardingDisclaimerBody => "班次時間由營辦商提供，僅供參考，實際到站時間可能有誤差。", "Arrival times are provided by transport operators and are for reference only. Actual arrival times may vary.";
    OnboardingStart => "開始使用", "Start using";

    HomeMark => "港", "HK";
    BrandShort => "港行", "HK Transit";
    Locate => "定位", "Locate";
    Metro => "地鐵", "MTR";
    GreenVan => "綠van", "GMB";
    Tram => "電車", "Tram";
    Ferry => "渡輪", "Ferry";
    FerryScheduledNote => "班次按時間表開出，實際時間或會調整", "Sailings follow the published timetable";
    NextSailings => "即將開出", "Next sailings";
    TramEastTerminus => "筲箕灣", "Shau Kei Wan";
    TramWestTerminus => "堅尼地城", "Kennedy Town";
    TramEndpoints => "堅尼地城 ⇔ 筲箕灣", "Kennedy Town ⇔ Shau Kei Wan";
    Toilets => "廁所", "Toilets";
    WaterPoints => "水機", "Water";
    NoNearbyDepartures => "附近暫時未有班次", "No departures nearby";
    BackToTop => "返回頂部", "Back to top";
    FavouriteAction => "收藏", "Favourite";
    SaveThisStop => "收藏此站", "Save this stop";
    SaveStation => "收藏車站", "Save station";
    Home => "屋企", "Home";
    Work => "公司", "Work";
    QuickPlaceGo => "撳去", "Go";
    SetToCurrentLocation => "以當前位置設定", "Set to current location";
    SplashAnimationSetting => "開場動畫設定", "Splash animation setting";
    SettingsTitle => "設定", "Settings";
    SearchAnimationSetting => "搜尋展開動畫", "Search opening animation";
    AnimationA => "動畫 A", "Animation A";
    AnimationB => "動畫 B", "Animation B";
    PerformanceModeSetting => "效能模式", "Performance mode";
    PerformanceModeHint => "盡量保留原裝動畫，按需要降低更新", "Keeps the original motion where possible";
    PerformanceAuto => "自動", "Auto";
    PerformanceOn => "開啟", "On";
    PerformanceOff => "關閉", "Off";
    CloudRoutingSetting => "雲端路線規劃", "Cloud journey planning";
    CloudRoutingHint => "會將起點同終點傳送畀 Transitous；關閉後改用內置交通網絡", "Sends your origin and destination to Transitous; off uses the bundled transport network";
    UnifiedRouteDesignSetting => "統一路線新設計", "Unified route design";
    UnifiedRouteDesignHint => "主頁、搜尋同路線詳情使用同一套字體同埋卡片", "Uses one route typeface and card language across Home, Search and details";
    ThermalOptimizationSetting => "發熱時優化效能", "Optimize when hot";
    ThermalOptimizationHint => "按熱壓分級減少動畫同埋地圖更新", "Steps down motion and map updates as heat rises";
    PerformanceStatusSetting => "實機效能狀態", "Device performance status";
    PerformanceTierHigh => "原裝動畫", "Full motion";
    PerformanceTierBalanced => "平衡", "Balanced";
    PerformanceTierLow => "低耗能", "Low power";
    PerformanceTierCritical => "嚴格慳電", "Critical saver";
    ThermalLevelNone => "溫度正常", "Temperature normal";
    ThermalLevelLight => "輕微熱壓", "Light thermal pressure";
    ThermalLevelModerate => "中度熱壓", "Moderate thermal pressure";
    ThermalLevelSevere => "嚴重熱壓", "Severe thermal pressure";
    ThermalLevelCritical => "極端熱壓", "Critical thermal pressure";
    ThermalLevelEmergency => "緊急熱壓", "Emergency thermal pressure";
    ThermalLevelShutdown => "關機熱壓", "Shutdown thermal pressure";
    ThermalHeadroomLabel => "熱壓值", "Thermal headroom";
    PerformanceStatusPending => "等待裝置回報", "Waiting for device status";
    LanguageSetting => "語言", "Language";
    PickDestination => "選擇目的地", "Choose destination";
    Nearby => "鄰近", "Nearby";
    AimMapCentre => "對準地圖中心揀位置", "Aim the map centre at the place";
    MapPickedLocation => "地圖所選位置", "Map-picked location";
    MoveMapToPin => "移動地圖，將圖釘對準目的地", "Move the map so the pin sits on the destination";
    PlanRoute => "規劃路線", "Plan route";
    PlanRouteHere => "規劃去呢度嘅路線", "Plan a route here";
    SearchRoutesOrPlaces => "揾路線或者地方…", "Search routes or places…";
    PickDestinationOnMap => "從地圖中選擇目的地", "Choose destination on the map";
    PickDestinationOnMapHint => "在地圖上揀選你想去嘅地方", "Pick where you want to go on the map";
    ShowMoreRoutes => "顯示更多路線", "Show more routes";
    UseKeyboard => "使用鍵盤", "Use keyboard";
    Delete => "刪除", "Delete";
    LoadFailedRetry => "載入失敗・點擊重試", "Couldn't load · tap to retry";
    LoadingRoute => "載入路線…", "Loading route…";
    NoRouteStops => "暫時未有路線站點", "No stops found for this route";
    Relocate => "重新定位", "Re-centre";
    AutoSource => "自動", "Auto";
    PickBoardingStop => "選擇上車站", "Choose a boarding stop";
    OppositeDirection => "對頭線", "Opposite direction";
    HongKong => "香港", "Hong Kong";
    Upbound => "上行", "Up";
    Downbound => "下行", "Down";
    LoadingDepartures => "載入班次…", "Loading departures…";
    Origin => "起點", "Origin";
    Destination => "目的地", "Destination";
    EndPoint => "終點", "Terminus";
    CurrentLocation => "現時位置", "Current location";
    RouteOptions => "路線選擇", "Route options";
    PlanningRoute => "規劃緊路線…", "Planning route…";
    NoTransitRoute => "搵唔到公共交通路線", "No transit route found";
    AlreadyHere => "你已經喺呢度", "You're already here";
    MoveDestinationCloser => "試下將目的地移近啲車站", "Try moving the destination closer to stops";
    Walk => "步行", "Walk";
    Direct => "一程過", "Direct";
    Collapse => "收合", "Collapse";
    RouteDetails => "路線詳情", "Route details";
    WalkEstimateNote => "步行路線暫未提供，地圖虛線只作估算", "Walking route unavailable — the dashed line is an estimate";
    StartWalkNav => "開始步行導航", "Start walking navigation";
    AlsoAvailable => "同段可搭：", "Also available:";
    Arrived => "已到達", "Arrived";
    OffRoute => "已偏離步行路線", "Off the walking route";
    Replanning => "重新規劃緊…", "Replanning…";
    ReplanHint => "撳「重新規劃」由現時位置再算一次", "Tap Replan to recalculate from where you are";
    Replan => "重新規劃", "Replan";
    NoLocationPermission => "未獲定位權限", "Location permission needed";
    GrantLocationHint => "開放定位後箭咀才會跟住你行", "Grant location access and the arrow follows you";
    LocationUnavailable => "系統定位未開啟", "Location is turned off";
    EnableLocationHint => "開啟定位後箭咀才會跟住你行", "Turn on location and the arrow follows you";
    GpsWeak => "GPS 訊號較弱", "Weak GPS signal";
    BackToRoute => "回到路線", "Back to route";
    EndNavigation => "結束導航", "End navigation";
    MinutesUnit => "分鐘", "min";
    SearchPromptPrefix => "想", "Find ";
    NoDepartures => "暫時未有班次", "No departures";
    ScheduledDeparture => "預定班次", "Scheduled";
    TramScheduled => "預定", "Sched.";
    TerminusDepartures => "總站出發", "Terminus departures";
    AllDirections => "所有方向", "All directions";
    DepartingSoon => "即將開出", "Departing soon";
    ServiceNotice => "服務通告", "Service update";
    DismissToday => "今日不再顯示", "Not today";
    DismissForever => "永久忽略", "Never show again";
    Eastbound => "東行", "East";
    Westbound => "西行", "West";
    ToiletSearchPlaceholder => "搜尋廁所…", "Search toilets…";
    WaterSearchPlaceholder => "搜尋水機…", "Search water points…";
    NoMatchingToilets => "搵唔到符合嘅廁所", "No matching toilets";
    NoMatchingWater => "搵唔到符合嘅水機", "No matching water points";
    ShowOnMap => "喺地圖顯示", "Show on map";
    Featured => "精選", "Featured";
    HongKongMap => "香港地圖", "Hong Kong map";
}

// Keep whole phrases together so each language can place arguments naturally.
macro_rules! localized_formats {
    ($($visibility:vis fn $function:ident($($arg:ident: $ty:ty),*) => $zh:literal, $en:literal;)*) => {
        $(
            $visibility fn $function(lang: Lang, $($arg: $ty),*) -> String {
                match lang {
                    Lang::ZhHk => format!($zh, $($arg),*),
                    Lang::En => format!($en, $($arg),*),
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
    pub fn walk_towards(label: &str) => "沿路線前往 {}", "Follow the route to {}";
    pub fn light_rail_destination(route: &str, name: &str) => "{} 往 {}", "{} to {}";
    pub fn favourite_minibus_title(code: &str, stop: &str) => "小巴 {} · {}", "Minibus {} · {}";
    pub fn network_error(detail: &str) => "網絡連線失敗：{}", "Network connection failed: {}";
    pub fn service_unavailable(status: &str) => "服務暫時未能使用（{}）", "Service temporarily unavailable ({})";
    pub fn data_error(detail: &str) => "資料格式錯誤：{}", "Invalid data format: {}";

    fn minute_count(minutes: i64) => "{} 分鐘", "{} min";
    fn distance_metres(metres: u32) => "{} 米", "{} m";
    fn distance_kilometres(kilometres: f64) => "{:.1} 公里", "{:.1} km";
    fn favourite_stops_count(count: usize) => "{} 個車站", "{} stops";

    pub fn live_source_label(source: &str) => "自動·{}", "Auto·{}";
    pub fn clear_place(label: &str) => "清除{}", "Clear {}";
    pub fn gmb_alternative(description: &str, destination: &str) => "{} · 往{}", "{} · to {}";
    pub fn show_more_hidden(count: usize) => "顯示更多（{}）", "Show {} more";
    pub fn transfers(count: usize) => "轉乘 {} 次", "{} transfers";
    pub fn similar_options(count: usize) => "同類 {} 個選擇", "{} similar options";
    pub fn walk_minutes(minutes: f64) => "步行 {:.0} 分鐘", "{:.0} min walk";
    pub fn walk_map_distance(metres: f64) => "{:.0} 米 · 行人路線圖", "{:.0} m · walking map";
    pub fn in_minutes(minutes: f64) => "{:.0} 分鐘後", "in {:.0} min";
    fn ride_summary_plural(stops: usize, minutes: f64) => "{} 個站 · 車程約 {:.0} 分鐘", "{} stops · about {:.0} min ride";
    pub fn departures_label(list: &str) => "班次：{}", "Departures: {}";
    pub fn step_progress(index: usize, total: usize) => "步驟 {} · 共 {} 步", "Step {} of {}";
    pub fn then_step(next: &str) => "然後 {}", "Then {}";
    pub fn arrive_at(eta: &str) => "{} 到達", "arrive {}";
    pub fn distance_left(distance: &str) => "剩 {}", "{} left";
    pub fn updated_at(timestamp: &str) => "更新：{}", "Updated: {}";
    pub fn waiting_minutes(minutes: &str) => "~{} 分鐘", "~{} min";
    pub fn washbasins(count: usize) => "洗手盆×{}", "Basins ×{}";
    pub fn cubicles(count: usize) => "廁格×{}", "Cubicles ×{}";
    pub fn urinals(count: usize) => "尿兜×{}", "Urinals ×{}";
    pub fn amenity_locations(groups: usize, items: usize) => "{} 個地點 · {} 間廁所", "{} locations · {} toilets";
    pub fn water_points(count: usize) => "{} 個水機", "{} water points";
    pub fn rating_overall(overall: &str, facilities: &str, comfort: &str, cleanliness: &str) => "整體 {} · 設施 {} · 舒適 {} · 乾淨 {}", "Overall {} · Facilities {} · Comfort {} · Cleanliness {}";
    pub fn rating_detail(facilities: &str, comfort: &str, cleanliness: &str) => "設施 {} · 舒適 {} · 乾淨 {}", "Facilities {} · Comfort {} · Cleanliness {}";
    pub fn toilet_buddy_credit() => "資料來源：ToiletBuddy 廁寶", "Source: ToiletBuddy";
    pub fn water_for_free_credit() => "資料來源：撲水 Water for Free", "Source: Water for Free";
    pub fn pending_verification() => "待核實 Pending", "Pending";
    pub fn favourite_mtr_title(name: &str) => "港鐵 · {}", "MTR · {}";
    pub fn favourite_lrt_title(name: &str) => "輕鐵 · {}", "Light Rail · {}";
    pub fn favourite_tram_title(name: &str) => "電車 · {}", "Tram · {}";
}

pub fn ride_summary(lang: Lang, stops: usize, minutes: f64) -> String {
    if lang == Lang::En && stops == 1 {
        format!("1 stop · about {minutes:.0} min ride")
    } else {
        ride_summary_plural(lang, stops, minutes)
    }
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
        Some(..=0) => text(lang, Text::ArrivingNow).to_owned(),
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

/// English names from the operator feeds arrive in all caps
/// ("TSIM SHA TSUI BBI - HAIPHONG ROAD"). Render them in title case while
/// keeping transit acronyms and names already in mixed case untouched.
pub fn display_en(name: &str) -> Cow<'_, str> {
    let has_upper = name.bytes().any(|byte| byte.is_ascii_uppercase());
    let has_lower = name.bytes().any(|byte| byte.is_ascii_lowercase());
    if !has_upper || has_lower || name.bytes().any(|byte| !byte.is_ascii()) {
        return Cow::Borrowed(name);
    }
    Cow::Owned(title_case(name))
}

/// Language-aware pick from a `name_tc`/`name_en` field pair, with all-caps
/// English data rendered in title case for display.
pub fn display_name<'a>(lang: Lang, zh: &'a str, en: &'a str) -> Cow<'a, str> {
    display_en(name(lang, zh, en))
}

/// The green-minibus data feed publishes variant descriptions in Chinese
/// only (正常班次 / 特別班次 / 繁忙時段班次…). The vocabulary is a small
/// fixed set — translate the known shapes in English mode, keep any suffix
/// the feed adds, and fall back to the raw text for anything new.
pub fn gmb_variant_description(lang: Lang, description: &str) -> Cow<'_, str> {
    if lang == Lang::ZhHk {
        return Cow::Borrowed(description);
    }
    let trimmed = description.trim();
    for (zh, en) in [
        ("正常班次", "Regular"),
        ("特別班次", "Special"),
        ("繁忙時段班次", "Peak hours"),
    ] {
        if let Some(suffix) = trimmed.strip_prefix(zh) {
            let suffix = suffix.trim();
            if suffix.is_empty() {
                return Cow::Borrowed(en);
            }
            return Cow::Owned(format!("{en} {suffix}"));
        }
    }
    Cow::Borrowed(description)
}

/// Tokens that keep their all-caps form in title-cased names.
const ACRONYMS: &[&str] = &[
    "AEL", "BBI", "CTB", "DRL", "EAL", "GMB", "HKIA", "HKU", "ISL", "KMB", "KTL", "LRT", "LWB",
    "MTR", "NLB", "NWFB", "PLB", "POA", "PTI", "SIL", "TKL", "TKO", "TML", "TWL",
];

/// Connectors left lowercase in the middle of a title-cased name.
const SMALL_WORDS: &[&str] = &[
    "A", "AN", "AND", "AT", "DE", "FOR", "IN", "OF", "ON", "THE", "TO", "WITH",
];

fn title_case(name: &str) -> String {
    let tokens: Vec<&str> = name.split(' ').filter(|token| !token.is_empty()).collect();
    let last = tokens.len().saturating_sub(1);
    tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            let core = token.trim_matches(|c: char| !c.is_alphanumeric());
            if ACRONYMS.contains(&core) {
                return (*token).to_owned();
            }
            if SMALL_WORDS.contains(&core) && index > 0 && index < last {
                return token.to_lowercase();
            }
            let mut out = String::with_capacity(token.len());
            let chars: Vec<char> = token.chars().collect();
            let mut cap_next = true;
            for (i, c) in chars.iter().enumerate() {
                if !c.is_alphanumeric() {
                    out.push(*c);
                    // An apostrophe with one trailing letter is a possessive
                    // ("KING'S" -> "King's"); with more it's a name join
                    // ("D'AGUILAR" -> "D'Aguilar").
                    cap_next = *c != '\''
                        || (chars.get(i + 1).is_some_and(|n| n.is_ascii_alphabetic())
                            && chars.get(i + 2).is_some_and(|n| n.is_ascii_alphabetic()));
                    continue;
                }
                if cap_next {
                    out.extend(c.to_uppercase());
                } else {
                    out.extend(c.to_lowercase());
                }
                cap_next = false;
            }
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The animated search prompt's flipping word pair, punctuation included.
pub fn search_words(lang: Lang) -> [&'static str; 2] {
    match lang {
        Lang::ZhHk => ["去邊度？", "搭咩車？"],
        Lang::En => ["a route?", "a place?"],
    }
}

/// The weekday initials used by amenity opening-hour tables, Monday-last.
pub fn weekday_initials(lang: Lang) -> [&'static str; 7] {
    match lang {
        Lang::ZhHk => ["日", "一", "二", "三", "四", "五", "六"],
        Lang::En => ["Su", "M", "Tu", "W", "Th", "F", "Sa"],
    }
}

#[cfg(test)]
mod tests;
