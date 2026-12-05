//! Static dataset of Hong Kong heavy rail (MTR) and Light Rail.
//!
//! Sources:
//! - Lines, station codes, station IDs, names and station order: MTR Corporation,
//!   "MTR routes, fares and barrier-free facilities" on DATA.GOV.HK
//!   (<https://opendata.mtr.com.hk/data/mtr_lines_and_stations.csv>). The `茘` variant in
//!   that file is normalised to `荔` (Lai King, Lai Chi Kok).
//! - Light Rail routes, stop IDs, codes, names and stop order: MTR Corporation on DATA.GOV.HK
//!   (<https://opendata.mtr.com.hk/data/light_rail_routes_and_stops.csv>). A repeated
//!   consecutive stop in route 751 direction 1 is collapsed.
//! - Coordinates: Lands Department "Geo-Community Database iGeoCom" on DATA.GOV.HK
//!   (feature types `RSN` railway station and `LRA` Light Rail stop), HK1980 Grid converted to
//!   WGS84 with the Geodetic Survey of Hong Kong transformation service
//!   (<https://www.geodetic.gov.hk/transform/v2/>). Every point was cross-checked against the
//!   OpenStreetMap station/stop nodes; the largest difference is 159 m (station centroid vs.
//!   node). The raw grid values and cross-check distances are kept in
//!   `fixtures/rail_coordinates.csv`.
//! - Line colours: MTR system map colours as used in Wikipedia's `Module:Adjacent stations/MTR`
//!   (MTR does not publish them as open data).
//!
//! Racecourse (`RAC`) is not in the MTR open data file because it only opens on race days; it
//! is listed in [`MtrLine::special_service_stations`] instead of the regular station order.

pub const HONG_KONG_BOUNDS: Bounds = Bounds {
    min_lat: 22.13,
    max_lat: 22.57,
    min_lon: 113.82,
    max_lon: 114.45,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min_lat: f64,
    pub max_lat: f64,
    pub min_lon: f64,
    pub max_lon: f64,
}

impl Bounds {
    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        (self.min_lat..=self.max_lat).contains(&lat) && (self.min_lon..=self.max_lon).contains(&lon)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Branch {
    pub code: &'static str,
    pub name_en: &'static str,
    pub name_zh: &'static str,
    /// Station codes of the branch service in down-track order, as published by MTR.
    pub stations: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MtrLine {
    pub code: &'static str,
    pub name_en: &'static str,
    pub name_zh: &'static str,
    /// `#RRGGBB`.
    pub colour: &'static str,
    /// Main-line station codes in down-track (`DT`) order.
    pub stations: &'static [&'static str],
    pub branches: &'static [Branch],
    /// Stations on this line that are also served by another MTR line.
    pub interchanges: &'static [&'static str],
    /// Stations served only on special occasions (e.g. race days).
    pub special_service_stations: &'static [&'static str],
}

/// Where a special-service station sits in the main sequence, as
/// `(line, special, code it immediately follows)` — the open data file has
/// no ordering for stations it omits, so it is declared here.
const SPECIAL_SERVICE_ORDER: &[(&str, &str, &str)] = &[("EAL", "RAC", "UNI")];

impl MtrLine {
    /// Every station code on the line (main line, branches, special service), without duplicates.
    pub fn all_station_codes(&self) -> Vec<&'static str> {
        let mut codes: Vec<&'static str> = Vec::new();
        let branch_codes = self.branches.iter().flat_map(|branch| branch.stations);
        for code in self
            .stations
            .iter()
            .chain(branch_codes)
            .chain(self.special_service_stations)
        {
            if !codes.contains(code) {
                codes.push(code);
            }
        }
        // Special-service stations append at the end by construction; move
        // each to its declared place in the sequence (馬場 goes 大學 → 馬場 → 火炭).
        for &(line, special, after) in SPECIAL_SERVICE_ORDER {
            if line != self.code || !codes.contains(&special) {
                continue;
            }
            codes.retain(|&code| code != special);
            if let Some(index) = codes.iter().position(|&code| code == after) {
                codes.insert(index + 1, special);
            }
        }
        codes
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MtrStation {
    pub code: &'static str,
    /// MTR station IDs; Tsing Yi, Kowloon and Hong Kong have one per line.
    pub ids: &'static [u32],
    pub name_en: &'static str,
    pub name_zh: &'static str,
    pub lat: f64,
    pub lon: f64,
    pub lines: &'static [&'static str],
}

impl MtrStation {
    pub fn is_interchange(&self) -> bool {
        self.lines.len() > 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightRailDirection {
    /// `1` or `2`, as in the MTR open data.
    pub direction: u8,
    pub stops: &'static [u32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightRailRoute {
    pub route: &'static str,
    pub directions: &'static [LightRailDirection],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightRailStop {
    pub id: u32,
    pub code: &'static str,
    pub name_en: &'static str,
    pub name_zh: &'static str,
    pub lat: f64,
    pub lon: f64,
    pub routes: &'static [&'static str],
}

pub fn mtr_line(code: &str) -> Option<&'static MtrLine> {
    MTR_LINES
        .iter()
        .find(|line| line.code.eq_ignore_ascii_case(code))
}

pub fn mtr_station(code: &str) -> Option<&'static MtrStation> {
    MTR_STATIONS
        .iter()
        .find(|station| station.code.eq_ignore_ascii_case(code))
}

pub fn mtr_station_by_id(id: u32) -> Option<&'static MtrStation> {
    MTR_STATIONS
        .iter()
        .find(|station| station.ids.contains(&id))
}

/// Resolve an MTR station's Traditional Chinese name from its English name
/// (e.g. `"Tsim Sha Tsui"` or `"Tsim Sha Tsui Station"` → `"尖沙咀"`).
pub fn mtr_station_zh_by_en(name_en: &str) -> Option<&'static str> {
    let trimmed = name_en.trim();
    let stripped = trimmed
        .strip_suffix(" Station")
        .or_else(|| trimmed.strip_suffix(" station"))
        .unwrap_or(trimmed)
        .trim();
    MTR_STATIONS
        .iter()
        .find(|station| station.name_en.eq_ignore_ascii_case(stripped))
        .map(|station| station.name_zh)
}

/// Stations of a line: main line order, then branch-only and special-service stations.
pub fn mtr_stations_on_line(code: &str) -> Vec<&'static MtrStation> {
    mtr_line(code)
        .map(|line| {
            line.all_station_codes()
                .into_iter()
                .filter_map(mtr_station)
                .collect()
        })
        .unwrap_or_default()
}

pub fn mtr_interchange_stations() -> impl Iterator<Item = &'static MtrStation> {
    MTR_STATIONS
        .iter()
        .filter(|station| station.is_interchange())
}

pub fn light_rail_route(route: &str) -> Option<&'static LightRailRoute> {
    LIGHT_RAIL_ROUTES
        .iter()
        .find(|candidate| candidate.route.eq_ignore_ascii_case(route))
}

pub fn light_rail_stop(id: u32) -> Option<&'static LightRailStop> {
    LIGHT_RAIL_STOPS.iter().find(|stop| stop.id == id)
}

pub fn light_rail_stop_by_code(code: &str) -> Option<&'static LightRailStop> {
    LIGHT_RAIL_STOPS
        .iter()
        .find(|stop| stop.code.eq_ignore_ascii_case(code))
}

pub fn light_rail_stops_on_route(route: &str, direction: u8) -> Vec<&'static LightRailStop> {
    light_rail_route(route)
        .and_then(|route| {
            route
                .directions
                .iter()
                .find(|candidate| candidate.direction == direction)
        })
        .map(|direction| {
            direction
                .stops
                .iter()
                .filter_map(|id| light_rail_stop(*id))
                .collect()
        })
        .unwrap_or_default()
}

/// Great-circle distance in metres.
pub fn distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const EARTH_RADIUS_M: f64 = 6_371_008.8;
    let (phi1, phi2) = (lat1.to_radians(), lat2.to_radians());
    let d_phi = phi2 - phi1;
    let d_lambda = (lon2 - lon1).to_radians();
    let a = (d_phi / 2.0).sin().powi(2) + phi1.cos() * phi2.cos() * (d_lambda / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * a.sqrt().asin()
}

fn nearest<T>(
    items: &'static [T],
    limit: usize,
    distance: impl Fn(&T) -> f64,
) -> Vec<(&'static T, f64)> {
    let mut ranked: Vec<_> = items.iter().map(|item| (item, distance(item))).collect();
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
    ranked.truncate(limit);
    ranked
}

/// Up to `limit` MTR stations closest to the point, with distances in metres.
pub fn nearest_mtr_stations(lat: f64, lon: f64, limit: usize) -> Vec<(&'static MtrStation, f64)> {
    nearest(MTR_STATIONS, limit, |station| {
        distance_m(lat, lon, station.lat, station.lon)
    })
}

/// Up to `limit` Light Rail stops closest to the point, with distances in metres.
pub fn nearest_light_rail_stops(
    lat: f64,
    lon: f64,
    limit: usize,
) -> Vec<(&'static LightRailStop, f64)> {
    nearest(LIGHT_RAIL_STOPS, limit, |stop| {
        distance_m(lat, lon, stop.lat, stop.lon)
    })
}

pub static MTR_LINES: &[MtrLine] = &[
    MtrLine {
        code: "AEL",
        name_en: "Airport Express",
        name_zh: "機場快綫",
        colour: "#00888A",
        stations: &["AWE", "AIR", "TSY", "KOW", "HOK"],
        branches: &[],
        interchanges: &["TSY", "KOW", "HOK"],
        special_service_stations: &[],
    },
    MtrLine {
        code: "DRL",
        name_en: "Disneyland Resort Line",
        name_zh: "迪士尼綫",
        colour: "#F173AC",
        stations: &["SUN", "DIS"],
        branches: &[],
        interchanges: &["SUN"],
        special_service_stations: &[],
    },
    MtrLine {
        code: "EAL",
        name_en: "East Rail Line",
        name_zh: "東鐵線",
        colour: "#5EB7E8",
        stations: &[
            "LOW", "SHS", "FAN", "TWO", "TAP", "UNI", "FOT", "SHT", "TAW", "KOT", "MKK", "HUH",
            "EXC", "ADM",
        ],
        branches: &[
            Branch {
                code: "LMC",
                name_en: "Lok Ma Chau Spur Line",
                name_zh: "落馬洲支線",
                stations: &[
                    "LMC", "SHS", "FAN", "TWO", "TAP", "UNI", "FOT", "SHT", "TAW", "KOT", "MKK",
                    "HUH", "EXC", "ADM",
                ],
            },
            // Race-day service: trains call at Racecourse instead of Fo Tan.
            Branch {
                code: "RAC",
                name_en: "Racecourse",
                name_zh: "馬場",
                stations: &[
                    "UNI", "RAC", "SHT", "TAW", "KOT", "MKK", "HUH", "EXC", "ADM",
                ],
            },
        ],
        interchanges: &["TAW", "KOT", "HUH", "ADM"],
        special_service_stations: &["RAC"],
    },
    MtrLine {
        code: "ISL",
        name_en: "Island Line",
        name_zh: "港島線",
        colour: "#007DC5",
        stations: &[
            "CHW", "HFC", "SKW", "SWH", "TAK", "QUB", "NOP", "FOH", "TIH", "CAB", "WAC", "ADM",
            "CEN", "SHW", "SYP", "HKU", "KET",
        ],
        branches: &[],
        interchanges: &["QUB", "NOP", "ADM", "CEN"],
        special_service_stations: &[],
    },
    MtrLine {
        code: "KTL",
        name_en: "Kwun Tong Line",
        name_zh: "觀塘線",
        colour: "#00AB4E",
        stations: &[
            "TIK", "YAT", "LAT", "KWT", "NTK", "KOB", "CHH", "DIH", "WTS", "LOF", "KOT", "SKM",
            "PRE", "MOK", "YMT", "HOM", "WHA",
        ],
        branches: &[],
        interchanges: &["TIK", "YAT", "DIH", "KOT", "PRE", "MOK", "YMT", "HOM"],
        special_service_stations: &[],
    },
    MtrLine {
        code: "SIL",
        name_en: "South Island Line",
        name_zh: "南港島線",
        colour: "#BAC429",
        stations: &["SOH", "LET", "WCH", "OCP", "ADM"],
        branches: &[],
        interchanges: &["ADM"],
        special_service_stations: &[],
    },
    MtrLine {
        code: "TCL",
        name_en: "Tung Chung Line",
        name_zh: "東涌線",
        colour: "#F7943E",
        stations: &["TUC", "SUN", "TSY", "LAK", "NAC", "OLY", "KOW", "HOK"],
        branches: &[],
        interchanges: &["SUN", "TSY", "LAK", "NAC", "KOW", "HOK"],
        special_service_stations: &[],
    },
    MtrLine {
        code: "TKL",
        name_en: "Tseung Kwan O Line",
        name_zh: "將軍澳線",
        colour: "#7D499D",
        stations: &["POA", "HAH", "TKO", "TIK", "YAT", "QUB", "NOP"],
        branches: &[Branch {
            code: "TKS",
            name_en: "LOHAS Park Branch",
            name_zh: "康城支線",
            stations: &["LHP", "TKO", "TIK"],
        }],
        interchanges: &["TIK", "YAT", "QUB", "NOP"],
        special_service_stations: &[],
    },
    MtrLine {
        code: "TML",
        name_en: "Tuen Ma Line",
        name_zh: "屯馬線",
        colour: "#923011",
        stations: &[
            "TUM", "SIH", "TIS", "LOP", "YUL", "KSR", "TWW", "MEF", "NAC", "AUS", "ETS", "HUH",
            "HOM", "TKW", "SUW", "KAT", "DIH", "HIK", "TAW", "CKT", "STW", "CIO", "SHM", "TSH",
            "HEO", "MOS", "WKS",
        ],
        branches: &[],
        interchanges: &["MEF", "NAC", "HUH", "HOM", "DIH", "TAW"],
        special_service_stations: &[],
    },
    MtrLine {
        code: "TWL",
        name_en: "Tsuen Wan Line",
        name_zh: "荃灣線",
        colour: "#ED1D24",
        stations: &[
            "TSW", "TWH", "KWH", "KWF", "LAK", "MEF", "LCK", "CSW", "SSP", "PRE", "MOK", "YMT",
            "JOR", "TST", "ADM", "CEN",
        ],
        branches: &[],
        interchanges: &["LAK", "MEF", "PRE", "MOK", "YMT", "ADM", "CEN"],
        special_service_stations: &[],
    },
];

pub static MTR_STATIONS: &[MtrStation] = &[
    MtrStation {
        code: "AWE",
        ids: &[56],
        name_en: "AsiaWorld-Expo",
        name_zh: "博覽館",
        lat: 22.321748,
        lon: 113.941229,
        lines: &["AEL"],
    },
    MtrStation {
        code: "AIR",
        ids: &[47],
        name_en: "Airport",
        name_zh: "機場",
        lat: 22.315917,
        lon: 113.936483,
        lines: &["AEL"],
    },
    MtrStation {
        code: "TSY",
        ids: &[46, 42],
        name_en: "Tsing Yi",
        name_zh: "青衣",
        lat: 22.358397,
        lon: 114.107283,
        lines: &["AEL", "TCL"],
    },
    MtrStation {
        code: "KOW",
        ids: &[45, 40],
        name_en: "Kowloon",
        name_zh: "九龍",
        lat: 22.304255,
        lon: 114.161444,
        lines: &["AEL", "TCL"],
    },
    MtrStation {
        code: "HOK",
        ids: &[44, 39],
        name_en: "Hong Kong",
        name_zh: "香港",
        lat: 22.284667,
        lon: 114.158224,
        lines: &["AEL", "TCL"],
    },
    MtrStation {
        code: "SUN",
        ids: &[54],
        name_en: "Sunny Bay",
        name_zh: "欣澳",
        lat: 22.332111,
        lon: 114.029039,
        lines: &["DRL", "TCL"],
    },
    MtrStation {
        code: "DIS",
        ids: &[55],
        name_en: "Disneyland Resort",
        name_zh: "迪士尼",
        lat: 22.315490,
        lon: 114.044848,
        lines: &["DRL"],
    },
    MtrStation {
        code: "LOW",
        ids: &[76],
        name_en: "Lo Wu",
        name_zh: "羅湖",
        lat: 22.527639,
        lon: 114.113235,
        lines: &["EAL"],
    },
    MtrStation {
        code: "SHS",
        ids: &[75],
        name_en: "Sheung Shui",
        name_zh: "上水",
        lat: 22.501619,
        lon: 114.127533,
        lines: &["EAL"],
    },
    MtrStation {
        code: "FAN",
        ids: &[74],
        name_en: "Fanling",
        name_zh: "粉嶺",
        lat: 22.492104,
        lon: 114.138673,
        lines: &["EAL"],
    },
    MtrStation {
        code: "TWO",
        ids: &[73],
        name_en: "Tai Wo",
        name_zh: "太和",
        lat: 22.451073,
        lon: 114.161184,
        lines: &["EAL"],
    },
    MtrStation {
        code: "TAP",
        ids: &[72],
        name_en: "Tai Po Market",
        name_zh: "大埔墟",
        lat: 22.444581,
        lon: 114.170395,
        lines: &["EAL"],
    },
    MtrStation {
        code: "UNI",
        ids: &[71],
        name_en: "University",
        name_zh: "大學",
        lat: 22.413657,
        lon: 114.210043,
        lines: &["EAL"],
    },
    MtrStation {
        code: "FOT",
        ids: &[69],
        name_en: "Fo Tan",
        name_zh: "火炭",
        lat: 22.395824,
        lon: 114.198501,
        lines: &["EAL"],
    },
    MtrStation {
        code: "SHT",
        ids: &[68],
        name_en: "Sha Tin",
        name_zh: "沙田",
        lat: 22.382126,
        lon: 114.186915,
        lines: &["EAL"],
    },
    MtrStation {
        code: "TAW",
        ids: &[67],
        name_en: "Tai Wai",
        name_zh: "大圍",
        lat: 22.372762,
        lon: 114.178690,
        lines: &["EAL", "TML"],
    },
    MtrStation {
        code: "KOT",
        ids: &[8],
        name_en: "Kowloon Tong",
        name_zh: "九龍塘",
        lat: 22.337118,
        lon: 114.175777,
        lines: &["EAL", "KTL"],
    },
    MtrStation {
        code: "MKK",
        ids: &[65],
        name_en: "Mong Kok East",
        name_zh: "旺角東",
        lat: 22.322019,
        lon: 114.172594,
        lines: &["EAL"],
    },
    MtrStation {
        code: "HUH",
        ids: &[64],
        name_en: "Hung Hom",
        name_zh: "紅磡",
        lat: 22.302991,
        lon: 114.182183,
        lines: &["EAL", "TML"],
    },
    MtrStation {
        code: "EXC",
        ids: &[94],
        name_en: "Exhibition Centre",
        name_zh: "會展",
        lat: 22.281652,
        lon: 114.175312,
        lines: &["EAL"],
    },
    MtrStation {
        code: "ADM",
        ids: &[2],
        name_en: "Admiralty",
        name_zh: "金鐘",
        lat: 22.279421,
        lon: 114.164348,
        lines: &["EAL", "ISL", "SIL", "TWL"],
    },
    MtrStation {
        code: "LMC",
        ids: &[78],
        name_en: "Lok Ma Chau",
        name_zh: "落馬洲",
        lat: 22.514465,
        lon: 114.065693,
        lines: &["EAL"],
    },
    MtrStation {
        code: "CHW",
        ids: &[37],
        name_en: "Chai Wan",
        name_zh: "柴灣",
        lat: 22.264582,
        lon: 114.237105,
        lines: &["ISL"],
    },
    MtrStation {
        code: "HFC",
        ids: &[36],
        name_en: "Heng Fa Chuen",
        name_zh: "杏花邨",
        lat: 22.276637,
        lon: 114.239711,
        lines: &["ISL"],
    },
    MtrStation {
        code: "SKW",
        ids: &[35],
        name_en: "Shau Kei Wan",
        name_zh: "筲箕灣",
        lat: 22.279233,
        lon: 114.228951,
        lines: &["ISL"],
    },
    MtrStation {
        code: "SWH",
        ids: &[34],
        name_en: "Sai Wan Ho",
        name_zh: "西灣河",
        lat: 22.282179,
        lon: 114.221820,
        lines: &["ISL"],
    },
    MtrStation {
        code: "TAK",
        ids: &[33],
        name_en: "Tai Koo",
        name_zh: "太古",
        lat: 22.284654,
        lon: 114.216484,
        lines: &["ISL"],
    },
    MtrStation {
        code: "QUB",
        ids: &[32],
        name_en: "Quarry Bay",
        name_zh: "鰂魚涌",
        lat: 22.288566,
        lon: 114.208703,
        lines: &["ISL", "TKL"],
    },
    MtrStation {
        code: "NOP",
        ids: &[31],
        name_en: "North Point",
        name_zh: "北角",
        lat: 22.291178,
        lon: 114.200387,
        lines: &["ISL", "TKL"],
    },
    MtrStation {
        code: "FOH",
        ids: &[30],
        name_en: "Fortress Hill",
        name_zh: "炮台山",
        lat: 22.287909,
        lon: 114.193594,
        lines: &["ISL"],
    },
    MtrStation {
        code: "TIH",
        ids: &[29],
        name_en: "Tin Hau",
        name_zh: "天后",
        lat: 22.282238,
        lon: 114.191847,
        lines: &["ISL"],
    },
    MtrStation {
        code: "CAB",
        ids: &[28],
        name_en: "Causeway Bay",
        name_zh: "銅鑼灣",
        lat: 22.280189,
        lon: 114.184239,
        lines: &["ISL"],
    },
    MtrStation {
        code: "WAC",
        ids: &[27],
        name_en: "Wan Chai",
        name_zh: "灣仔",
        lat: 22.277552,
        lon: 114.172634,
        lines: &["ISL"],
    },
    MtrStation {
        code: "CEN",
        ids: &[1],
        name_en: "Central",
        name_zh: "中環",
        lat: 22.282148,
        lon: 114.157681,
        lines: &["ISL", "TWL"],
    },
    MtrStation {
        code: "SHW",
        ids: &[26],
        name_en: "Sheung Wan",
        name_zh: "上環",
        lat: 22.286599,
        lon: 114.152013,
        lines: &["ISL"],
    },
    MtrStation {
        code: "SYP",
        ids: &[81],
        name_en: "Sai Ying Pun",
        name_zh: "西營盤",
        lat: 22.285514,
        lon: 114.142698,
        lines: &["ISL"],
    },
    MtrStation {
        code: "HKU",
        ids: &[82],
        name_en: "HKU",
        name_zh: "香港大學",
        lat: 22.284049,
        lon: 114.135557,
        lines: &["ISL"],
    },
    MtrStation {
        code: "KET",
        ids: &[83],
        name_en: "Kennedy Town",
        name_zh: "堅尼地城",
        lat: 22.281211,
        lon: 114.128397,
        lines: &["ISL"],
    },
    MtrStation {
        code: "TIK",
        ids: &[49],
        name_en: "Tiu Keng Leng",
        name_zh: "調景嶺",
        lat: 22.304256,
        lon: 114.252641,
        lines: &["KTL", "TKL"],
    },
    MtrStation {
        code: "YAT",
        ids: &[48],
        name_en: "Yau Tong",
        name_zh: "油塘",
        lat: 22.298004,
        lon: 114.237003,
        lines: &["KTL", "TKL"],
    },
    MtrStation {
        code: "LAT",
        ids: &[38],
        name_en: "Lam Tin",
        name_zh: "藍田",
        lat: 22.306829,
        lon: 114.232737,
        lines: &["KTL"],
    },
    MtrStation {
        code: "KWT",
        ids: &[15],
        name_en: "Kwun Tong",
        name_zh: "觀塘",
        lat: 22.312087,
        lon: 114.226498,
        lines: &["KTL"],
    },
    MtrStation {
        code: "NTK",
        ids: &[14],
        name_en: "Ngau Tau Kok",
        name_zh: "牛頭角",
        lat: 22.315502,
        lon: 114.218978,
        lines: &["KTL"],
    },
    MtrStation {
        code: "KOB",
        ids: &[13],
        name_en: "Kowloon Bay",
        name_zh: "九龍灣",
        lat: 22.323460,
        lon: 114.214001,
        lines: &["KTL"],
    },
    MtrStation {
        code: "CHH",
        ids: &[12],
        name_en: "Choi Hung",
        name_zh: "彩虹",
        lat: 22.334966,
        lon: 114.209044,
        lines: &["KTL"],
    },
    MtrStation {
        code: "DIH",
        ids: &[11],
        name_en: "Diamond Hill",
        name_zh: "鑽石山",
        lat: 22.340033,
        lon: 114.201648,
        lines: &["KTL", "TML"],
    },
    MtrStation {
        code: "WTS",
        ids: &[10],
        name_en: "Wong Tai Sin",
        name_zh: "黃大仙",
        lat: 22.341678,
        lon: 114.193872,
        lines: &["KTL"],
    },
    MtrStation {
        code: "LOF",
        ids: &[9],
        name_en: "Lok Fu",
        name_zh: "樂富",
        lat: 22.338012,
        lon: 114.187028,
        lines: &["KTL"],
    },
    MtrStation {
        code: "SKM",
        ids: &[7],
        name_en: "Shek Kip Mei",
        name_zh: "石硤尾",
        lat: 22.331790,
        lon: 114.168818,
        lines: &["KTL"],
    },
    MtrStation {
        code: "PRE",
        ids: &[16],
        name_en: "Prince Edward",
        name_zh: "太子",
        lat: 22.324412,
        lon: 114.168284,
        lines: &["KTL", "TWL"],
    },
    MtrStation {
        code: "MOK",
        ids: &[6],
        name_en: "Mong Kok",
        name_zh: "旺角",
        lat: 22.319301,
        lon: 114.169352,
        lines: &["KTL", "TWL"],
    },
    MtrStation {
        code: "YMT",
        ids: &[5],
        name_en: "Yau Ma Tei",
        name_zh: "油麻地",
        lat: 22.312835,
        lon: 114.170663,
        lines: &["KTL", "TWL"],
    },
    MtrStation {
        code: "HOM",
        ids: &[84],
        name_en: "Ho Man Tin",
        name_zh: "何文田",
        lat: 22.309385,
        lon: 114.182591,
        lines: &["KTL", "TML"],
    },
    MtrStation {
        code: "WHA",
        ids: &[85],
        name_en: "Whampoa",
        name_zh: "黃埔",
        lat: 22.304806,
        lon: 114.189830,
        lines: &["KTL"],
    },
    MtrStation {
        code: "SOH",
        ids: &[89],
        name_en: "South Horizons",
        name_zh: "海怡半島",
        lat: 22.242845,
        lon: 114.148839,
        lines: &["SIL"],
    },
    MtrStation {
        code: "LET",
        ids: &[88],
        name_en: "Lei Tung",
        name_zh: "利東",
        lat: 22.241844,
        lon: 114.155999,
        lines: &["SIL"],
    },
    MtrStation {
        code: "WCH",
        ids: &[87],
        name_en: "Wong Chuk Hang",
        name_zh: "黃竹坑",
        lat: 22.247977,
        lon: 114.167988,
        lines: &["SIL"],
    },
    MtrStation {
        code: "OCP",
        ids: &[86],
        name_en: "Ocean Park",
        name_zh: "海洋公園",
        lat: 22.248699,
        lon: 114.174323,
        lines: &["SIL"],
    },
    MtrStation {
        code: "TUC",
        ids: &[43],
        name_en: "Tung Chung",
        name_zh: "東涌",
        lat: 22.289175,
        lon: 113.941274,
        lines: &["TCL"],
    },
    MtrStation {
        code: "LAK",
        ids: &[21],
        name_en: "Lai King",
        name_zh: "荔景",
        lat: 22.348344,
        lon: 114.126189,
        lines: &["TCL", "TWL"],
    },
    MtrStation {
        code: "NAC",
        ids: &[53],
        name_en: "Nam Cheong",
        name_zh: "南昌",
        lat: 22.326885,
        lon: 114.153501,
        lines: &["TCL", "TML"],
    },
    MtrStation {
        code: "OLY",
        ids: &[41],
        name_en: "Olympic",
        name_zh: "奧運",
        lat: 22.317792,
        lon: 114.160248,
        lines: &["TCL"],
    },
    MtrStation {
        code: "POA",
        ids: &[52],
        name_en: "Po Lam",
        name_zh: "寶琳",
        lat: 22.322559,
        lon: 114.257872,
        lines: &["TKL"],
    },
    MtrStation {
        code: "HAH",
        ids: &[51],
        name_en: "Hang Hau",
        name_zh: "坑口",
        lat: 22.315737,
        lon: 114.264313,
        lines: &["TKL"],
    },
    MtrStation {
        code: "TKO",
        ids: &[50],
        name_en: "Tseung Kwan O",
        name_zh: "將軍澳",
        lat: 22.307440,
        lon: 114.260009,
        lines: &["TKL"],
    },
    MtrStation {
        code: "LHP",
        ids: &[57],
        name_en: "LOHAS Park",
        name_zh: "康城",
        lat: 22.295587,
        lon: 114.268726,
        lines: &["TKL"],
    },
    MtrStation {
        code: "TUM",
        ids: &[120],
        name_en: "Tuen Mun",
        name_zh: "屯門",
        lat: 22.395110,
        lon: 113.973192,
        lines: &["TML"],
    },
    MtrStation {
        code: "SIH",
        ids: &[119],
        name_en: "Siu Hong",
        name_zh: "兆康",
        lat: 22.411526,
        lon: 113.978801,
        lines: &["TML"],
    },
    MtrStation {
        code: "TIS",
        ids: &[118],
        name_en: "Tin Shui Wai",
        name_zh: "天水圍",
        lat: 22.447885,
        lon: 114.004474,
        lines: &["TML"],
    },
    MtrStation {
        code: "LOP",
        ids: &[117],
        name_en: "Long Ping",
        name_zh: "朗屏",
        lat: 22.447626,
        lon: 114.025449,
        lines: &["TML"],
    },
    MtrStation {
        code: "YUL",
        ids: &[116],
        name_en: "Yuen Long",
        name_zh: "元朗",
        lat: 22.446072,
        lon: 114.035165,
        lines: &["TML"],
    },
    MtrStation {
        code: "KSR",
        ids: &[115],
        name_en: "Kam Sheung Road",
        name_zh: "錦上路",
        lat: 22.435131,
        lon: 114.063182,
        lines: &["TML"],
    },
    MtrStation {
        code: "TWW",
        ids: &[114],
        name_en: "Tsuen Wan West",
        name_zh: "荃灣西",
        lat: 22.368386,
        lon: 114.109656,
        lines: &["TML"],
    },
    MtrStation {
        code: "MEF",
        ids: &[20],
        name_en: "Mei Foo",
        name_zh: "美孚",
        lat: 22.337935,
        lon: 114.136385,
        lines: &["TML", "TWL"],
    },
    MtrStation {
        code: "AUS",
        ids: &[111],
        name_en: "Austin",
        name_zh: "柯士甸",
        lat: 22.304915,
        lon: 114.166315,
        lines: &["TML"],
    },
    MtrStation {
        code: "ETS",
        ids: &[80],
        name_en: "East Tsim Sha Tsui",
        name_zh: "尖東",
        lat: 22.295306,
        lon: 114.174652,
        lines: &["TML"],
    },
    MtrStation {
        code: "TKW",
        ids: &[93],
        name_en: "To Kwa Wan",
        name_zh: "土瓜灣",
        lat: 22.317910,
        lon: 114.187619,
        lines: &["TML"],
    },
    MtrStation {
        code: "SUW",
        ids: &[92],
        name_en: "Sung Wong Toi",
        name_zh: "宋皇臺",
        lat: 22.325622,
        lon: 114.190609,
        lines: &["TML"],
    },
    MtrStation {
        code: "KAT",
        ids: &[91],
        name_en: "Kai Tak",
        name_zh: "啟德",
        lat: 22.330416,
        lon: 114.199345,
        lines: &["TML"],
    },
    MtrStation {
        code: "HIK",
        ids: &[90],
        name_en: "Hin Keng",
        name_zh: "顯徑",
        lat: 22.363722,
        lon: 114.170738,
        lines: &["TML"],
    },
    MtrStation {
        code: "CKT",
        ids: &[96],
        name_en: "Che Kung Temple",
        name_zh: "車公廟",
        lat: 22.374766,
        lon: 114.185885,
        lines: &["TML"],
    },
    MtrStation {
        code: "STW",
        ids: &[97],
        name_en: "Sha Tin Wai",
        name_zh: "沙田圍",
        lat: 22.376915,
        lon: 114.194809,
        lines: &["TML"],
    },
    MtrStation {
        code: "CIO",
        ids: &[98],
        name_en: "City One",
        name_zh: "第一城",
        lat: 22.382964,
        lon: 114.203626,
        lines: &["TML"],
    },
    MtrStation {
        code: "SHM",
        ids: &[99],
        name_en: "Shek Mun",
        name_zh: "石門",
        lat: 22.387876,
        lon: 114.208522,
        lines: &["TML"],
    },
    MtrStation {
        code: "TSH",
        ids: &[100],
        name_en: "Tai Shui Hang",
        name_zh: "大水坑",
        lat: 22.408191,
        lon: 114.222599,
        lines: &["TML"],
    },
    MtrStation {
        code: "HEO",
        ids: &[101],
        name_en: "Heng On",
        name_zh: "恆安",
        lat: 22.417862,
        lon: 114.225875,
        lines: &["TML"],
    },
    MtrStation {
        code: "MOS",
        ids: &[102],
        name_en: "Ma On Shan",
        name_zh: "馬鞍山",
        lat: 22.424912,
        lon: 114.231978,
        lines: &["TML"],
    },
    MtrStation {
        code: "WKS",
        ids: &[103],
        name_en: "Wu Kai Sha",
        name_zh: "烏溪沙",
        lat: 22.429152,
        lon: 114.243850,
        lines: &["TML"],
    },
    MtrStation {
        code: "TSW",
        ids: &[25],
        name_en: "Tsuen Wan",
        name_zh: "荃灣",
        lat: 22.373519,
        lon: 114.118082,
        lines: &["TWL"],
    },
    MtrStation {
        code: "TWH",
        ids: &[24],
        name_en: "Tai Wo Hau",
        name_zh: "大窩口",
        lat: 22.370758,
        lon: 114.125006,
        lines: &["TWL"],
    },
    MtrStation {
        code: "KWH",
        ids: &[23],
        name_en: "Kwai Hing",
        name_zh: "葵興",
        lat: 22.363075,
        lon: 114.131223,
        lines: &["TWL"],
    },
    MtrStation {
        code: "KWF",
        ids: &[22],
        name_en: "Kwai Fong",
        name_zh: "葵芳",
        lat: 22.356797,
        lon: 114.127788,
        lines: &["TWL"],
    },
    MtrStation {
        code: "LCK",
        ids: &[19],
        name_en: "Lai Chi Kok",
        name_zh: "荔枝角",
        lat: 22.337251,
        lon: 114.147957,
        lines: &["TWL"],
    },
    MtrStation {
        code: "CSW",
        ids: &[18],
        name_en: "Cheung Sha Wan",
        name_zh: "長沙灣",
        lat: 22.335545,
        lon: 114.156053,
        lines: &["TWL"],
    },
    MtrStation {
        code: "SSP",
        ids: &[17],
        name_en: "Sham Shui Po",
        name_zh: "深水埗",
        lat: 22.330886,
        lon: 114.162120,
        lines: &["TWL"],
    },
    MtrStation {
        code: "JOR",
        ids: &[4],
        name_en: "Jordan",
        name_zh: "佐敦",
        lat: 22.304807,
        lon: 114.171653,
        lines: &["TWL"],
    },
    MtrStation {
        code: "TST",
        ids: &[3],
        name_en: "Tsim Sha Tsui",
        name_zh: "尖沙咀",
        lat: 22.297699,
        lon: 114.172177,
        lines: &["TWL"],
    },
    MtrStation {
        code: "RAC",
        ids: &[],
        name_en: "Racecourse",
        name_zh: "馬場",
        lat: 22.400194,
        lon: 114.202775,
        lines: &["EAL"],
    },
];

pub static LIGHT_RAIL_ROUTES: &[LightRailRoute] = &[
    LightRailRoute {
        route: "505",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    920, 265, 270, 280, 295, 60, 190, 180, 170, 160, 150, 140, 130, 120, 110, 100,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    100, 120, 130, 140, 150, 160, 170, 200, 60, 295, 280, 270, 265, 920,
                ],
            },
        ],
    },
    LightRailRoute {
        route: "507",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    1, 240, 250, 260, 265, 270, 280, 295, 70, 75, 230, 220, 212, 160, 150, 140,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    140, 150, 160, 212, 220, 230, 75, 70, 295, 280, 270, 265, 260, 250, 240, 1,
                ],
            },
        ],
    },
    LightRailRoute {
        route: "614P",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    1, 240, 250, 260, 265, 270, 280, 300, 310, 320, 330, 340, 100,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    100, 340, 330, 320, 310, 300, 280, 270, 265, 260, 250, 240, 1,
                ],
            },
        ],
    },
    LightRailRoute {
        route: "615P",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    1, 10, 15, 20, 30, 40, 50, 200, 170, 160, 150, 140, 130, 120, 110, 100,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    100, 110, 120, 130, 140, 150, 160, 170, 200, 50, 40, 30, 20, 15, 10, 1,
                ],
            },
        ],
    },
    LightRailRoute {
        route: "610",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    1, 10, 15, 20, 30, 40, 50, 200, 170, 212, 220, 230, 80, 90, 100, 350, 360, 370,
                    380, 390, 400, 560, 570, 580, 590, 600,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    600, 590, 580, 570, 560, 400, 390, 380, 370, 360, 350, 100, 90, 80, 230, 220,
                    212, 170, 200, 50, 40, 30, 20, 15, 10, 1,
                ],
            },
        ],
    },
    LightRailRoute {
        route: "614",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    1, 240, 250, 260, 265, 270, 280, 300, 310, 320, 330, 340, 100, 350, 360, 370,
                    380, 390, 400, 560, 570, 580, 590, 600,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    600, 590, 580, 570, 560, 400, 390, 380, 370, 360, 350, 100, 340, 330, 320, 310,
                    300, 280, 270, 265, 260, 250, 240, 1,
                ],
            },
        ],
    },
    LightRailRoute {
        route: "615",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    1, 10, 15, 20, 30, 40, 50, 200, 170, 160, 150, 140, 130, 120, 100, 350, 360,
                    370, 380, 390, 400, 560, 570, 580, 590, 600,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    600, 590, 580, 570, 560, 400, 390, 380, 370, 360, 350, 100, 120, 130, 140, 150,
                    160, 170, 200, 50, 40, 30, 20, 15, 10, 1,
                ],
            },
        ],
    },
    LightRailRoute {
        route: "705",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[430, 435, 450, 455, 500],
            },
            LightRailDirection {
                direction: 2,
                stops: &[500, 510, 520, 530, 540, 550, 480, 468, 460, 448, 445, 430],
            },
        ],
    },
    LightRailRoute {
        route: "706",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[430, 445, 448, 460, 468, 480, 550, 540, 530, 520, 510, 500],
            },
            LightRailDirection {
                direction: 2,
                stops: &[500, 455, 450, 435, 430],
            },
        ],
    },
    LightRailRoute {
        route: "751",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    275, 270, 280, 295, 70, 75, 80, 90, 100, 350, 360, 370, 380, 425, 430, 435,
                    450, 455, 500, 490, 468, 480, 550,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    550, 480, 468, 490, 500, 455, 450, 435, 430, 425, 380, 370, 360, 350, 100, 90,
                    80, 75, 70, 295, 280, 275,
                ],
            },
        ],
    },
    LightRailRoute {
        route: "761P",
        directions: &[
            LightRailDirection {
                direction: 1,
                stops: &[
                    550, 480, 468, 460, 448, 445, 425, 390, 400, 560, 570, 580, 590, 600,
                ],
            },
            LightRailDirection {
                direction: 2,
                stops: &[
                    600, 590, 580, 570, 560, 400, 390, 425, 445, 448, 460, 468, 480, 550,
                ],
            },
        ],
    },
];

pub static LIGHT_RAIL_STOPS: &[LightRailStop] = &[
    LightRailStop {
        id: 920,
        code: "SAS",
        name_en: "Sam Shing",
        name_zh: "三聖",
        lat: 22.382897,
        lon: 113.976861,
        routes: &["505"],
    },
    LightRailStop {
        id: 265,
        code: "SIL",
        name_en: "Siu Lun",
        name_zh: "兆麟",
        lat: 22.384556,
        lon: 113.975091,
        routes: &["505", "507", "614P", "614"],
    },
    LightRailStop {
        id: 270,
        code: "ONT",
        name_en: "On Ting",
        name_zh: "安定",
        lat: 22.387645,
        lon: 113.975067,
        routes: &["505", "507", "614P", "614", "751"],
    },
    LightRailStop {
        id: 280,
        code: "TOC",
        name_en: "Town Centre",
        name_zh: "市中心",
        lat: 22.391365,
        lon: 113.974887,
        routes: &["505", "507", "614P", "614", "751"],
    },
    LightRailStop {
        id: 295,
        code: "TML",
        name_en: "Tuen Mun",
        name_zh: "屯門",
        lat: 22.393720,
        lon: 113.973310,
        routes: &["505", "507", "751"],
    },
    LightRailStop {
        id: 60,
        code: "KIO",
        name_en: "Kin On",
        name_zh: "建安",
        lat: 22.395132,
        lon: 113.968899,
        routes: &["505"],
    },
    LightRailStop {
        id: 190,
        code: "SKS",
        name_en: "Shan King (South)",
        name_zh: "山景(南)",
        lat: 22.396618,
        lon: 113.965984,
        routes: &["505"],
    },
    LightRailStop {
        id: 180,
        code: "SKN",
        name_en: "Shan King (North)",
        name_zh: "山景(北)",
        lat: 22.398507,
        lon: 113.966622,
        routes: &["505"],
    },
    LightRailStop {
        id: 170,
        code: "SHP",
        name_en: "Shek Pai",
        name_zh: "石排",
        lat: 22.401380,
        lon: 113.967686,
        routes: &["505", "615P", "610", "615"],
    },
    LightRailStop {
        id: 160,
        code: "SAW",
        name_en: "San Wai",
        name_zh: "新圍",
        lat: 22.405295,
        lon: 113.964417,
        routes: &["505", "507", "615P", "615"],
    },
    LightRailStop {
        id: 150,
        code: "LEK",
        name_en: "Leung King",
        name_zh: "良景",
        lat: 22.406693,
        lon: 113.963628,
        routes: &["505", "507", "615P", "615"],
    },
    LightRailStop {
        id: 140,
        code: "TNK",
        name_en: "Tin King",
        name_zh: "田景",
        lat: 22.407708,
        lon: 113.966433,
        routes: &["505", "507", "615P", "615"],
    },
    LightRailStop {
        id: 130,
        code: "KIS",
        name_en: "Kin Sang",
        name_zh: "建生",
        lat: 22.406728,
        lon: 113.969183,
        routes: &["505", "615P", "615"],
    },
    LightRailStop {
        id: 120,
        code: "CHC",
        name_en: "Ching Chung",
        name_zh: "青松",
        lat: 22.407292,
        lon: 113.972523,
        routes: &["505", "615P", "615"],
    },
    LightRailStop {
        id: 110,
        code: "KEL",
        name_en: "Kei Lun",
        name_zh: "麒麟",
        lat: 22.410972,
        lon: 113.976344,
        routes: &["505", "615P"],
    },
    LightRailStop {
        id: 100,
        code: "SHL",
        name_en: "Siu Hong",
        name_zh: "兆康",
        lat: 22.411904,
        lon: 113.978218,
        routes: &["505", "614P", "615P", "610", "614", "615", "751"],
    },
    LightRailStop {
        id: 200,
        code: "MIK",
        name_en: "Ming Kum",
        name_zh: "鳴琴",
        lat: 22.397063,
        lon: 113.967343,
        routes: &["505", "615P", "610", "615"],
    },
    LightRailStop {
        id: 1,
        code: "FEP",
        name_en: "Tuen Mun Ferry Pier",
        name_zh: "屯門碼頭",
        lat: 22.372707,
        lon: 113.967117,
        routes: &["507", "614P", "615P", "610", "614", "615"],
    },
    LightRailStop {
        id: 240,
        code: "SHE",
        name_en: "Siu Hei",
        name_zh: "兆禧",
        lat: 22.375244,
        lon: 113.966900,
        routes: &["507", "614P", "614"],
    },
    LightRailStop {
        id: 250,
        code: "TSP",
        name_en: "Hoi Wong Road",
        name_zh: "海皇路",
        lat: 22.381164,
        lon: 113.970406,
        routes: &["507", "614P", "614"],
    },
    LightRailStop {
        id: 260,
        code: "GOG",
        name_en: "Goodview Garden",
        name_zh: "豐景園",
        lat: 22.383271,
        lon: 113.972986,
        routes: &["507", "614P", "614"],
    },
    LightRailStop {
        id: 70,
        code: "HOT",
        name_en: "Ho Tin",
        name_zh: "河田",
        lat: 22.397377,
        lon: 113.973130,
        routes: &["507", "751"],
    },
    LightRailStop {
        id: 75,
        code: "CYB",
        name_en: "Choy Yee Bridge",
        name_zh: "蔡意橋",
        lat: 22.399934,
        lon: 113.974166,
        routes: &["507", "751"],
    },
    LightRailStop {
        id: 230,
        code: "NGW",
        name_en: "Ngan Wai",
        name_zh: "銀圍",
        lat: 22.402391,
        lon: 113.974842,
        routes: &["507", "610"],
    },
    LightRailStop {
        id: 220,
        code: "THS",
        name_en: "Tai Hing (South)",
        name_zh: "大興(南)",
        lat: 22.402667,
        lon: 113.971967,
        routes: &["507", "610"],
    },
    LightRailStop {
        id: 212,
        code: "THN",
        name_en: "Tai Hing (North)",
        name_zh: "大興(北)",
        lat: 22.404597,
        lon: 113.969983,
        routes: &["507", "610"],
    },
    LightRailStop {
        id: 300,
        code: "PUT",
        name_en: "Pui To",
        name_zh: "杯渡",
        lat: 22.394609,
        lon: 113.976805,
        routes: &["614P", "614"],
    },
    LightRailStop {
        id: 310,
        code: "HFT",
        name_en: "Hoh Fuk Tong",
        name_zh: "何福堂",
        lat: 22.397373,
        lon: 113.977403,
        routes: &["614P", "614"],
    },
    LightRailStop {
        id: 320,
        code: "SAH",
        name_en: "San Hui",
        name_zh: "新墟",
        lat: 22.400219,
        lon: 113.978040,
        routes: &["614P", "614"],
    },
    LightRailStop {
        id: 330,
        code: "PRV",
        name_en: "Prime View",
        name_zh: "景峰",
        lat: 22.403128,
        lon: 113.979502,
        routes: &["614P", "614"],
    },
    LightRailStop {
        id: 340,
        code: "FUT",
        name_en: "Fung Tei",
        name_zh: "鳳地",
        lat: 22.406740,
        lon: 113.978740,
        routes: &["614P", "614"],
    },
    LightRailStop {
        id: 50,
        code: "TWN",
        name_en: "Tsing Wun",
        name_zh: "青雲",
        lat: 22.394345,
        lon: 113.967405,
        routes: &["615P", "610", "615"],
    },
    LightRailStop {
        id: 40,
        code: "TSS",
        name_en: "Tsing Shan Tsuen",
        name_zh: "青山村",
        lat: 22.390398,
        lon: 113.966964,
        routes: &["615P", "610", "615"],
    },
    LightRailStop {
        id: 30,
        code: "LUM",
        name_en: "Lung Mun",
        name_zh: "龍門",
        lat: 22.385257,
        lon: 113.964981,
        routes: &["615P", "610", "615"],
    },
    LightRailStop {
        id: 20,
        code: "LRD",
        name_en: "Light Rail Depot",
        name_zh: "輕鐵車廠",
        lat: 22.381805,
        lon: 113.963423,
        routes: &["615P", "610", "615"],
    },
    LightRailStop {
        id: 15,
        code: "BUT",
        name_en: "Butterfly",
        name_zh: "蝴蝶",
        lat: 22.378172,
        lon: 113.961661,
        routes: &["615P", "610", "615"],
    },
    LightRailStop {
        id: 10,
        code: "MEG",
        name_en: "Melody Garden",
        name_zh: "美樂",
        lat: 22.375047,
        lon: 113.961113,
        routes: &["615P", "610", "615"],
    },
    LightRailStop {
        id: 80,
        code: "AFF",
        name_en: "Affluence",
        name_zh: "澤豐",
        lat: 22.403494,
        lon: 113.975889,
        routes: &["610", "751"],
    },
    LightRailStop {
        id: 90,
        code: "TMH",
        name_en: "Tuen Mun Hospital",
        name_zh: "屯門醫院",
        lat: 22.407767,
        lon: 113.977145,
        routes: &["610", "751"],
    },
    LightRailStop {
        id: 350,
        code: "LTE",
        name_en: "Lam Tei",
        name_zh: "藍地",
        lat: 22.418501,
        lon: 113.981627,
        routes: &["610", "614", "615", "751"],
    },
    LightRailStop {
        id: 360,
        code: "NAW",
        name_en: "Nai Wai",
        name_zh: "泥圍",
        lat: 22.423654,
        lon: 113.986321,
        routes: &["610", "614", "615", "751"],
    },
    LightRailStop {
        id: 370,
        code: "CUT",
        name_en: "Chung Uk Tsuen",
        name_zh: "鍾屋村",
        lat: 22.429657,
        lon: 113.992228,
        routes: &["610", "614", "615", "751"],
    },
    LightRailStop {
        id: 380,
        code: "HSK",
        name_en: "Hung Shui Kiu",
        name_zh: "洪水橋",
        lat: 22.433645,
        lon: 113.997362,
        routes: &["610", "614", "615", "751"],
    },
    LightRailStop {
        id: 390,
        code: "TOF",
        name_en: "Tong Fong Tsuen",
        name_zh: "塘坊村",
        lat: 22.440112,
        lon: 114.007039,
        routes: &["610", "614", "615", "761P"],
    },
    LightRailStop {
        id: 400,
        code: "PIS",
        name_en: "Ping Shan",
        name_zh: "屏山",
        lat: 22.442817,
        lon: 114.011757,
        routes: &["610", "614", "615", "761P"],
    },
    LightRailStop {
        id: 560,
        code: "SPW",
        name_en: "Shui Pin Wai",
        name_zh: "水邊圍",
        lat: 22.444460,
        lon: 114.020449,
        routes: &["610", "614", "615", "761P"],
    },
    LightRailStop {
        id: 570,
        code: "FNR",
        name_en: "Fung Nin Road",
        name_zh: "豐年路",
        lat: 22.444473,
        lon: 114.023898,
        routes: &["610", "614", "615", "761P"],
    },
    LightRailStop {
        id: 580,
        code: "HLR",
        name_en: "Hong Lok Road",
        name_zh: "康樂路",
        lat: 22.444547,
        lon: 114.026608,
        routes: &["610", "614", "615", "761P"],
    },
    LightRailStop {
        id: 590,
        code: "TTR",
        name_en: "Tai Tong Road",
        name_zh: "大棠路",
        lat: 22.444523,
        lon: 114.028969,
        routes: &["610", "614", "615", "761P"],
    },
    LightRailStop {
        id: 600,
        code: "YLL",
        name_en: "Yuen Long",
        name_zh: "元朗",
        lat: 22.445719,
        lon: 114.034369,
        routes: &["610", "614", "615", "761P"],
    },
    LightRailStop {
        id: 430,
        code: "TSL",
        name_en: "Tin Shui Wai",
        name_zh: "天水圍",
        lat: 22.449448,
        lon: 114.005959,
        routes: &["705", "706", "751"],
    },
    LightRailStop {
        id: 435,
        code: "TIT",
        name_en: "Tin Tsz",
        name_zh: "天慈",
        lat: 22.452700,
        lon: 114.006023,
        routes: &["705", "706", "751"],
    },
    LightRailStop {
        id: 450,
        code: "TWU",
        name_en: "Tin Wu",
        name_zh: "天湖",
        lat: 22.454993,
        lon: 114.005767,
        routes: &["705", "706", "751"],
    },
    LightRailStop {
        id: 455,
        code: "GIN",
        name_en: "Ginza",
        name_zh: "銀座",
        lat: 22.457557,
        lon: 114.004890,
        routes: &["705", "706", "751"],
    },
    LightRailStop {
        id: 500,
        code: "TWI",
        name_en: "Tin Wing",
        name_zh: "天榮",
        lat: 22.459532,
        lon: 114.002604,
        routes: &["705", "706", "751"],
    },
    LightRailStop {
        id: 510,
        code: "TYU",
        name_en: "Tin Yuet",
        name_zh: "天悅",
        lat: 22.462818,
        lon: 114.001560,
        routes: &["705", "706"],
    },
    LightRailStop {
        id: 520,
        code: "TSA",
        name_en: "Tin Sau",
        name_zh: "天秀",
        lat: 22.465547,
        lon: 114.002966,
        routes: &["705", "706"],
    },
    LightRailStop {
        id: 530,
        code: "WEP",
        name_en: "Wetland Park",
        name_zh: "濕地公園",
        lat: 22.469601,
        lon: 114.002456,
        routes: &["705", "706"],
    },
    LightRailStop {
        id: 540,
        code: "THE",
        name_en: "Tin Heng",
        name_zh: "天恒",
        lat: 22.469662,
        lon: 114.000765,
        routes: &["705", "706"],
    },
    LightRailStop {
        id: 550,
        code: "TYA",
        name_en: "Tin Yat",
        name_zh: "天逸",
        lat: 22.466969,
        lon: 113.998835,
        routes: &["705", "706", "751", "761P"],
    },
    LightRailStop {
        id: 480,
        code: "TFU",
        name_en: "Tin Fu",
        name_zh: "天富",
        lat: 22.464538,
        lon: 113.997701,
        routes: &["705", "706", "751", "761P"],
    },
    LightRailStop {
        id: 468,
        code: "CHF",
        name_en: "Chung Fu",
        name_zh: "頌富",
        lat: 22.462027,
        lon: 113.996956,
        routes: &["705", "706", "751", "761P"],
    },
    LightRailStop {
        id: 460,
        code: "TSU",
        name_en: "Tin Shui",
        name_zh: "天瑞",
        lat: 22.455916,
        lon: 113.999432,
        routes: &["705", "706", "761P"],
    },
    LightRailStop {
        id: 448,
        code: "LOC",
        name_en: "Locwood",
        name_zh: "樂湖",
        lat: 22.453037,
        lon: 114.001077,
        routes: &["705", "706", "761P"],
    },
    LightRailStop {
        id: 445,
        code: "TIY",
        name_en: "Tin Yiu",
        name_zh: "天耀",
        lat: 22.450384,
        lon: 114.002674,
        routes: &["705", "706", "761P"],
    },
    LightRailStop {
        id: 275,
        code: "YAO",
        name_en: "Yau Oi",
        name_zh: "友愛",
        lat: 22.386722,
        lon: 113.973524,
        routes: &["751"],
    },
    LightRailStop {
        id: 425,
        code: "HMT",
        name_en: "Hang Mei Tsuen",
        name_zh: "坑尾村",
        lat: 22.445086,
        lon: 114.005527,
        routes: &["751", "761P"],
    },
    LightRailStop {
        id: 490,
        code: "CHE",
        name_en: "Chestwood",
        name_zh: "翠湖",
        lat: 22.459718,
        lon: 113.999534,
        routes: &["751"],
    },
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    const LINE_COUNTS: &[(&str, usize)] = &[
        ("AEL", 5),
        ("DRL", 2),
        ("EAL", 14),
        ("ISL", 17),
        ("KTL", 17),
        ("SIL", 5),
        ("TCL", 8),
        ("TKL", 7),
        ("TML", 27),
        ("TWL", 16),
    ];

    #[test]
    fn has_every_line_with_expected_station_counts() {
        assert_eq!(MTR_LINES.len(), LINE_COUNTS.len());
        for (code, count) in LINE_COUNTS {
            let line = mtr_line(code).unwrap();
            assert_eq!(line.stations.len(), *count, "{code}");
            assert!(
                line.colour.len() == 7 && line.colour.starts_with('#'),
                "{code}"
            );
            assert!(u32::from_str_radix(&line.colour[1..], 16).is_ok(), "{code}");
        }
        assert_eq!(MTR_STATIONS.len(), 98);
        assert_eq!(mtr_stations_on_line("EAL").len(), 16);
        assert_eq!(mtr_stations_on_line("TKL").len(), 8);
    }

    #[test]
    fn handles_branches() {
        let east_rail = mtr_line("EAL").unwrap();
        let lok_ma_chau = &east_rail.branches[0];
        assert_eq!(lok_ma_chau.stations.first(), Some(&"LMC"));
        assert_eq!(lok_ma_chau.stations[1], "SHS");
        assert_eq!(east_rail.special_service_stations, &["RAC"]);

        // Racecourse runs between University and Fo Tan, not at the list tail.
        let codes = east_rail.all_station_codes();
        let uni = codes.iter().position(|&code| code == "UNI").unwrap();
        assert_eq!(codes[uni + 1], "RAC");
        assert_eq!(codes[uni + 2], "FOT");

        let tko = mtr_line("TKL").unwrap();
        assert_eq!(tko.branches[0].stations, &["LHP", "TKO", "TIK"]);
        assert!(!tko.stations.contains(&"LHP"));
        assert_eq!(mtr_station("LHP").unwrap().name_zh, "康城");
    }

    #[test]
    fn codes_and_ids_are_unique_and_resolve() {
        let codes: HashSet<_> = MTR_STATIONS.iter().map(|station| station.code).collect();
        assert_eq!(codes.len(), MTR_STATIONS.len());
        let ids: Vec<_> = MTR_STATIONS
            .iter()
            .flat_map(|station| station.ids)
            .collect();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
        let line_codes: HashSet<_> = MTR_LINES.iter().map(|line| line.code).collect();
        assert_eq!(line_codes.len(), MTR_LINES.len());

        for line in MTR_LINES {
            for code in line.all_station_codes() {
                let station = mtr_station(code).unwrap_or_else(|| panic!("{code}"));
                assert!(
                    station.lines.contains(&line.code),
                    "{code} on {}",
                    line.code
                );
            }
            for code in line.interchanges {
                assert!(mtr_station(code).unwrap().is_interchange(), "{code}");
            }
        }
        for station in MTR_STATIONS {
            for line in station.lines {
                assert!(mtr_line(line)
                    .unwrap()
                    .all_station_codes()
                    .contains(&station.code));
            }
        }

        let stop_ids: HashSet<_> = LIGHT_RAIL_STOPS.iter().map(|stop| stop.id).collect();
        assert_eq!(stop_ids.len(), LIGHT_RAIL_STOPS.len());
        let stop_codes: HashSet<_> = LIGHT_RAIL_STOPS.iter().map(|stop| stop.code).collect();
        assert_eq!(stop_codes.len(), LIGHT_RAIL_STOPS.len());
        for route in LIGHT_RAIL_ROUTES {
            for direction in route.directions {
                for id in direction.stops {
                    assert!(light_rail_stop(*id).unwrap().routes.contains(&route.route));
                }
            }
        }
    }

    #[test]
    fn interchanges_match_known_stations() {
        let interchanges: HashSet<_> = mtr_interchange_stations()
            .map(|station| station.code)
            .collect();
        for code in [
            "ADM", "CEN", "HOK", "KOW", "TSY", "SUN", "PRE", "MOK", "YAT", "NOP", "TIK", "KOT",
            "TAW", "HUH", "DIH", "HOM", "MEF", "LAK", "QUB", "NAC",
        ] {
            assert!(interchanges.contains(code), "{code}");
        }
        assert!(!interchanges.contains("LOW"));
        assert_eq!(
            mtr_station("ADM").unwrap().lines,
            &["EAL", "ISL", "SIL", "TWL"]
        );
    }

    #[test]
    fn light_rail_counts() {
        assert_eq!(LIGHT_RAIL_STOPS.len(), 68);
        assert_eq!(LIGHT_RAIL_ROUTES.len(), 11);
        assert_eq!(light_rail_stops_on_route("610", 1).len(), 26);
        assert_eq!(light_rail_stops_on_route("751", 1).len(), 23);
        assert_eq!(light_rail_stops_on_route("705", 2).len(), 12);
        assert_eq!(light_rail_stop_by_code("TOC").unwrap().name_zh, "市中心");
    }

    #[test]
    fn all_coordinates_are_inside_hong_kong() {
        for station in MTR_STATIONS {
            assert!(
                HONG_KONG_BOUNDS.contains(station.lat, station.lon),
                "{}",
                station.code
            );
        }
        for stop in LIGHT_RAIL_STOPS {
            assert!(HONG_KONG_BOUNDS.contains(stop.lat, stop.lon), "{}", stop.id);
            assert!(
                stop.lat > 22.36 && stop.lon < 114.05,
                "Light Rail is in the north-west NT: {}",
                stop.id
            );
        }
    }

    #[test]
    fn previously_wrong_stations_are_correct() {
        // Reference points from the GeoInfo Map / Address Lookup Service station records.
        for (code, lat, lon) in [
            ("CKT", 22.37475, 114.18611),
            ("KOW", 22.30426, 114.16144),
            ("TAP", 22.44458, 114.17039),
        ] {
            let station = mtr_station(code).unwrap();
            let error = distance_m(lat, lon, station.lat, station.lon);
            assert!(error < 100.0, "{code} is {error:.0} m off");
        }
    }

    #[test]
    fn coordinates_match_fixture() {
        let mut reader =
            csv::Reader::from_reader(include_str!("fixtures/rail_coordinates.csv").as_bytes());
        let mut rows = 0;
        for record in reader.records() {
            let record = record.unwrap();
            let (lat, lon): (f64, f64) = (record[7].parse().unwrap(), record[8].parse().unwrap());
            let (actual_lat, actual_lon, name_zh) = match &record[0] {
                "mtr" => {
                    let station = mtr_station(&record[1]).unwrap();
                    (station.lat, station.lon, station.name_zh)
                }
                _ => {
                    let stop = light_rail_stop(record[1].parse().unwrap()).unwrap();
                    (stop.lat, stop.lon, stop.name_zh)
                }
            };
            assert_eq!(name_zh, &record[2]);
            assert!(
                distance_m(lat, lon, actual_lat, actual_lon) < 1.0,
                "{}",
                &record[1]
            );
            let osm_difference: f64 = record[9].parse().unwrap();
            assert!(osm_difference < 200.0, "{}", &record[1]);
            rows += 1;
        }
        assert_eq!(rows, MTR_STATIONS.len() + LIGHT_RAIL_STOPS.len());
    }

    #[test]
    fn covers_every_station_in_the_bundled_open_data() {
        for record in csv::Reader::from_reader(
            include_str!("../../data/mtr_lines_and_stations.csv").as_bytes(),
        )
        .records()
        {
            let record = record.unwrap();
            if record[2].is_empty() {
                continue;
            }
            let station = mtr_station(&record[2]).unwrap();
            assert!(station.lines.contains(&&record[0]), "{}", &record[2]);
        }
        for record in csv::Reader::from_reader(
            include_str!("../../data/light_rail_routes_and_stops.csv").as_bytes(),
        )
        .records()
        {
            let record = record.unwrap();
            let stop = light_rail_stop(record[3].parse().unwrap()).unwrap();
            assert_eq!(stop.code, &record[2]);
            assert!(stop.routes.contains(&&record[0]));
        }
    }

    #[test]
    fn finds_nearest_stations() {
        let tko = mtr_station("TKO").unwrap();
        let nearest = nearest_mtr_stations(tko.lat + 0.001, tko.lon, 3);
        assert_eq!(nearest.len(), 3);
        assert_eq!(nearest[0].0.code, "TKO");
        assert!(nearest[0].1 < 150.0);
        assert!(nearest.windows(2).all(|pair| pair[0].1 <= pair[1].1));

        let siu_hong = nearest_light_rail_stops(22.4118, 113.9789, 1);
        assert_eq!(siu_hong[0].0.name_en, "Siu Hong");
        assert!(nearest_mtr_stations(22.3, 114.17, 0).is_empty());
    }

    #[test]
    fn resolves_mtr_station_zh_from_english_name() {
        assert_eq!(mtr_station_zh_by_en("Tsim Sha Tsui"), Some("尖沙咀"));
        assert_eq!(mtr_station_zh_by_en("Jordan Station"), Some("佐敦"));
        assert_eq!(
            mtr_station_zh_by_en("tsim sha tsui station"),
            Some("尖沙咀")
        );
        assert_eq!(mtr_station_zh_by_en("Nonexistent"), None);
    }
}
