//! Nearby amenity datasets reused from two community HK apps.
//!
//! - Toilets: ToiletBuddy (廁寶) public API — venue groups, each holding
//!   individual toilets (men/women/disabled/nursery) with facilities,
//!   ratings and photos.
//! - Water dispensers: Water for Free (撲水) public API — fountain list
//!   with photos, temperature, charges and opening hours.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde::Deserialize;

const TOILETS_URL: &str =
    "https://d1j9v58xka.execute-api.ap-southeast-1.amazonaws.com/prod/toiletGroups";
const FOUNTAINS_URL: &str = "https://waterforfree.org/app-api/fountains/v2";

// Radius the official ToiletBuddy app passes as `maxDistance` for its
// "nearby" queries (metres). We widen it by ~800 m to cover the cache-grid
// rounding below: the API measures from the rounded cell centre, so the
// wider request keeps every toilet within 1.5 km of the true position —
// including when the user stands near a cell corner.
const TOILET_NEARBY_M: u32 = 2300;

// The toiletGroups endpoint ignores latitude/longitude unless maxDistance
// is also sent (it then returns groups within that radius). The cache is
// keyed on a ~1 km coordinate grid.
type ToiletGrid = HashMap<(i64, i64), Vec<ToiletGroup>>;
static TOILET_CACHE: LazyLock<Mutex<ToiletGrid>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static FOUNTAIN_CACHE: LazyLock<Mutex<Option<Vec<Fountain>>>> = LazyLock::new(|| Mutex::new(None));

fn deserialize_flex_f64<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    })
}

fn deserialize_flex_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(deserialize_flex_f64(deserializer)? as i64)
}

fn deserialize_string_or_default<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::String(s) => s,
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        _ => String::new(),
    })
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct L10n {
    #[serde(rename = "zh-hk", default)]
    pub zh: String,
    #[serde(rename = "en-us", default)]
    pub en: String,
}

impl L10n {
    /// Picks the localized string, falling back to the other language.
    pub fn pick(&self, lang: crate::i18n::Lang) -> &str {
        crate::i18n::name(lang, &self.zh, &self.en)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct GeoPoint {
    #[serde(default)]
    pub coordinates: Vec<f64>, // [lng, lat]
}

impl GeoPoint {
    pub fn lat(&self) -> f64 {
        self.coordinates.get(1).copied().unwrap_or(0.0)
    }

    pub fn lon(&self) -> f64 {
        self.coordinates.first().copied().unwrap_or(0.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Rating {
    #[serde(default, deserialize_with = "deserialize_flex_f64")]
    pub overall: f64,
    #[serde(default, deserialize_with = "deserialize_flex_f64")]
    pub facilities: f64,
    #[serde(default, deserialize_with = "deserialize_flex_f64")]
    pub comfort: f64,
    #[serde(default, deserialize_with = "deserialize_flex_f64")]
    pub cleanliness: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Toilet {
    #[serde(rename = "_id", default)]
    pub id: String,
    #[serde(default)]
    pub name: L10n,
    #[serde(default)]
    pub description: L10n,
    #[serde(default)]
    pub phone: String,
    #[serde(rename = "openingStartTime", default)]
    pub open_start: String,
    #[serde(rename = "openingEndTime", default)]
    pub open_end: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub facilities: Vec<String>,
    #[serde(
        rename = "numberOfWashbasins",
        default,
        deserialize_with = "deserialize_flex_i64"
    )]
    pub washbasins: i64,
    #[serde(
        rename = "numberOfCubicles",
        default,
        deserialize_with = "deserialize_flex_i64"
    )]
    pub cubicles: i64,
    #[serde(
        rename = "numberOfUrinals",
        default,
        deserialize_with = "deserialize_flex_i64"
    )]
    pub urinals: i64,
    #[serde(default)]
    pub rating: Rating,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub location: Option<GeoPoint>,
    /// Estimated queue time in minutes reported by the community.
    #[serde(rename = "waitingTime", default)]
    pub waiting_time: Option<i64>,
    #[serde(rename = "createdAt", default)]
    pub created_at: String,
    #[serde(rename = "updatedAt", default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ToiletGroup {
    #[serde(rename = "_id", default)]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_flex_f64")]
    pub rating: f64,
    #[serde(
        rename = "facilitiesRating",
        default,
        deserialize_with = "deserialize_flex_f64"
    )]
    pub facilities_rating: f64,
    #[serde(
        rename = "comfortRating",
        default,
        deserialize_with = "deserialize_flex_f64"
    )]
    pub comfort_rating: f64,
    #[serde(
        rename = "cleanlinessRating",
        default,
        deserialize_with = "deserialize_flex_f64"
    )]
    pub cleanliness_rating: f64,
    #[serde(default)]
    pub location: GeoPoint,
    #[serde(default)]
    pub name: L10n,
    #[serde(default)]
    pub description: L10n,
    #[serde(default)]
    pub district: String,
    #[serde(default)]
    pub address: L10n,
    #[serde(default)]
    pub category: String,
    /// Broad region code (HK / KLN / NT).
    #[serde(default)]
    pub area: String,
    /// District sub-code (e.g. YT = 油尖, CW = 中西, NO = 北區).
    #[serde(rename = "subArea", default)]
    pub sub_area: String,
    #[serde(rename = "numberOfToilets", default)]
    pub number_of_toilets: i64,
    #[serde(default)]
    pub status: String,
    /// Operator / landlord the venue belongs to (e.g. 食環署, 康文署).
    #[serde(default)]
    pub shareholder: String,
    #[serde(default)]
    pub toilets: Vec<Toilet>,
    #[serde(rename = "createdAt", default)]
    pub created_at: String,
    #[serde(rename = "updatedAt", default)]
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
struct ToiletGroupsResp {
    #[serde(rename = "toiletGroups", default)]
    groups: Vec<ToiletGroup>,
}

/// ToiletBuddy facility code → (zh label, en label). Codes observed in the
/// live dataset; unknown codes render as the raw code.
pub fn toilet_facility_label(code: &str) -> (&'static str, &'static str) {
    match code {
        "toiletPaper" => ("廁紙", "Toilet paper"),
        "tissue" => ("紙巾", "Tissue"),
        "paper" => ("乾手紙", "Paper towel"),
        "paper2" => ("乾手紙", "Paper towel"),
        "diaperPaper" => ("尿片墊紙", "Diaper paper"),
        "wetTissue" => ("濕紙巾", "Wet tissue"),
        "bar" => ("扶手", "Grab bar"),
        "lowSink" => ("低位洗手盆", "Low sink"),
        "urgentBell" => ("緊急鐘", "Emergency bell"),
        "smellGood" => ("無異味", "No odour"),
        "toiletClean" => ("乾淨", "Clean"),
        "music" => ("音樂", "Music"),
        "braille" => ("點字", "Braille"),
        "autoWater" => ("自動感應沖水", "Auto flush"),
        "handwash" => ("洗手液", "Handwash"),
        "washHandFaci" => ("洗手設施", "Wash basin"),
        "nurseyDesk" => ("育嬰桌", "Nursing desk"),
        "nurseyDeskNormal" => ("育嬰桌", "Nursing desk"),
        "nurseyDeskBed" => ("育嬰床", "Nursing bed"),
        "nursingRoom" => ("育嬰室", "Nursing room"),
        "hook" => ("掛鉤", "Hook"),
        "dryer" => ("乾手機", "Hand dryer"),
        "mirrorDesk" => ("化妝檯", "Mirror desk"),
        "adjustableMirror" => ("可調鏡", "Adjustable mirror"),
        "childSeat" => ("兒童座椅", "Child seat"),
        "babySeat" => ("嬰兒座椅", "Baby seat"),
        "normalSeat" => ("座椅", "Seat"),
        "seat" => ("座椅", "Seat"),
        "sofa" => ("梳化", "Sofa"),
        "warmMilk" => ("暖奶", "Milk warmer"),
        "warmer" => ("暖奶器", "Warmer"),
        "socket" => ("插座", "Power socket"),
        "airPurifier" => ("空氣清新機", "Air purifier"),
        "waterFountain" => ("飲水機", "Water fountain"),
        "light" => ("照明", "Lighting"),
        "blind" => ("視障人士設施", "Visually impaired aid"),
        _ => ("", ""),
    }
}

/// Toilet type code → (zh label, en label).
pub fn toilet_kind_label(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "men" => ("男廁", "Men"),
        "women" => ("女廁", "Women"),
        "disabled" => ("暢通易達", "Accessible"),
        "nursery" => ("育嬰室", "Nursery"),
        _ => ("", ""),
    }
}

/// Venue category → (zh label, en label).
pub fn toilet_category_label(category: &str) -> (&'static str, &'static str) {
    match category {
        "mall" => ("商場", "Mall"),
        "park" => ("公園", "Park"),
        "buildings" => ("大廈/場館", "Building"),
        "transportation" => ("交通設施", "Transport"),
        _ => ("", ""),
    }
}

/// Region code → (zh label, en label).
pub fn toilet_area_label(area: &str) -> (&'static str, &'static str) {
    match area {
        "HK" => ("香港島", "Hong Kong Island"),
        "KLN" => ("九龍", "Kowloon"),
        "NT" => ("新界", "New Territories"),
        _ => ("", ""),
    }
}

/// ToiletBuddy sub-area codes map to Hong Kong's 18 districts.
pub fn toilet_district_label(code: &str) -> (&'static str, &'static str) {
    match code {
        "CW" => ("中西區", "Central & Western"),
        "EA" => ("東區", "Eastern"),
        "SO" => ("南區", "Southern"),
        "WC" => ("灣仔區", "Wan Chai"),
        "KC" => ("九龍城區", "Kowloon City"),
        "KU" => ("觀塘區", "Kwun Tong"),
        "SS" => ("深水埗區", "Sham Shui Po"),
        "WT" => ("黃大仙區", "Wong Tai Sin"),
        "YT" => ("油尖旺區", "Yau Tsim Mong"),
        "IS" => ("離島區", "Islands"),
        "KI" => ("葵青區", "Kwai Tsing"),
        "NO" => ("北區", "North"),
        "SK" => ("西貢區", "Sai Kung"),
        "ST" => ("沙田區", "Sha Tin"),
        "TP" => ("大埔區", "Tai Po"),
        "TW" => ("荃灣區", "Tsuen Wan"),
        "TM" => ("屯門區", "Tuen Mun"),
        "YL" => ("元朗區", "Yuen Long"),
        _ => ("", ""),
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Fountain {
    #[serde(default, deserialize_with = "deserialize_flex_i64")]
    pub id: i64,
    #[serde(default)]
    pub last_update: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub featured: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub is_pending: String,
    #[serde(default)]
    pub is_mm: bool,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub area: String,
    #[serde(default)]
    pub name_hk: String,
    #[serde(default)]
    pub address_hk: String,
    #[serde(default)]
    pub name_en: String,
    #[serde(default)]
    pub address_en: String,
    #[serde(default)]
    pub management_hk: String,
    #[serde(default)]
    pub management_en: String,
    #[serde(default)]
    pub description_hk: String,
    #[serde(default)]
    pub description_en: String,
    #[serde(default)]
    pub exact_location_hk: String,
    #[serde(default)]
    pub exact_location_en: String,
    /// Each photo is [url, width, height, flag].
    #[serde(default)]
    pub photos: Vec<serde_json::Value>,
    #[serde(default)]
    pub lat_lng: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub charges: String,
    #[serde(default)]
    pub charges_charge: String,
    #[serde(default, deserialize_with = "deserialize_string_vec")]
    pub temperature: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub venue: String,
    /// Opening hours keyed `"0-start"`/`"0-end"` … `"6-end"` (0 = Sunday).
    #[serde(default)]
    pub opening_hr: HashMap<String, String>,
}

fn deserialize_string_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|item| match item {
                serde_json::Value::String(s) => Some(s),
                serde_json::Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

impl Fountain {
    pub fn name(&self, lang: crate::i18n::Lang) -> &str {
        crate::i18n::name(lang, &self.name_hk, &self.name_en)
    }

    pub fn address(&self, lang: crate::i18n::Lang) -> &str {
        crate::i18n::name(lang, &self.address_hk, &self.address_en)
    }

    pub fn lat(&self) -> f64 {
        self.lat_lng
            .split(',')
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0.0)
    }

    pub fn lon(&self) -> f64 {
        self.lat_lng
            .split(',')
            .nth(1)
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0.0)
    }

    /// Opening hours as (weekday_index, start, end) rows in day order.
    pub fn opening_hours(&self) -> Vec<(u8, &str, &str)> {
        (0..7_u8)
            .filter_map(|day| {
                let start = self.opening_hr.get(&format!("{day}-start"))?;
                let end = self.opening_hr.get(&format!("{day}-end"))?;
                if start.is_empty() && end.is_empty() {
                    return None;
                }
                Some((day, start.as_str(), end.as_str()))
            })
            .collect()
    }
}

/// Water temperature code → (zh label, en label).
pub fn temperature_label(code: &str) -> (&'static str, &'static str) {
    match code {
        "1" => ("熱水", "Hot"),
        "2" => ("冷水", "Cold"),
        "3" => ("室溫水", "Room temperature"),
        "4" => ("水喉/直飲", "Tap"),
        _ => ("", ""),
    }
}

/// Charges code → (zh label, en label).
pub fn charges_label(code: &str) -> (&'static str, &'static str) {
    match code {
        "1" => ("免費", "Free"),
        "2" => ("免費", "Free"),
        "3" => ("收費/有限制", "Charges apply"),
        _ => ("", ""),
    }
}

/// Venue code → (zh label, en label).
pub fn venue_label(code: &str) -> (&'static str, &'static str) {
    match code {
        "1" => ("室內", "Indoor"),
        "2" => ("室外", "Outdoor"),
        "3" => ("其他", "Other"),
        _ => ("", ""),
    }
}

/// Fetch toilet venue groups near `location`, mirroring the official
/// ToiletBuddy app: `latitude`, `longitude` and `maxDistance` (metres).
/// Without `maxDistance` the API ignores the coordinates entirely and
/// returns a fixed set of 100 groups around Central — so a bare
/// lat/lng query shows toilets nowhere near the user.
pub async fn toilet_groups(location: Option<(f64, f64)>) -> Result<Vec<ToiletGroup>, String> {
    let (lat, lng) = location.unwrap_or((22.3193, 114.1694));
    let key = ((lat * 100.0).round() as i64, (lng * 100.0).round() as i64);
    if let Some(cached) = TOILET_CACHE.lock().unwrap().get(&key) {
        return Ok(cached.clone());
    }
    // Send only ~1 km precision — enough for a 1.5 km radius query without
    // disclosing the exact device position.
    let lat = key.0 as f64 / 100.0;
    let lng = key.1 as f64 / 100.0;
    let url = format!("{TOILETS_URL}?latitude={lat}&longitude={lng}&maxDistance={TOILET_NEARBY_M}");
    let groups = super::get_json::<ToiletGroupsResp>(&url).await?.groups;
    TOILET_CACHE.lock().unwrap().insert(key, groups.clone());
    Ok(groups)
}

/// Server-side keyword search across every toilet group, matching the
/// official app's `searchToiletGroups` (`/toiletGroups?keyword=…`). Nearby
/// queries only cover ~1.5 km, so searching distant places must go through
/// this instead of filtering the nearby list. The response is capped at
/// 100 rows and `offset` is ignored.
pub async fn search_toilet_groups(keyword: &str) -> Result<Vec<ToiletGroup>, String> {
    let keyword = urlencoding::encode(keyword);
    let url = format!("{TOILETS_URL}?keyword={keyword}");
    let resp = super::get_json::<ToiletGroupsResp>(&url).await?;
    Ok(resp.groups)
}

/// Groups in a 3-letter district code (e.g. `TST`, `MKD`, `CWD`) via the
/// official app's `districts=` filter. The `keyword=` index never sees
/// district codes, so code searches must go through this instead — a
/// `keyword=TST` query returns nothing even though `districts=TST` finds
/// K11 Musea and friends.
pub async fn toilet_groups_in_district(code: &str) -> Result<Vec<ToiletGroup>, String> {
    let url = format!("{TOILETS_URL}?districts={code}");
    let resp = super::get_json::<ToiletGroupsResp>(&url).await?;
    Ok(resp.groups)
}

/// localStorage mirror of the fountains payload so the list paints
/// instantly on cold starts instead of waiting on the ~3 MB download.
/// Stale entries are fine — a successful fetch always rewrites it.
const FOUNTAINS_STORE_KEY: &str = "hk-transit:fountains:v2";

/// Decode the raw fountains body, tolerating a record whose schema drifts
/// (e.g. a field with an unexpected type) by dropping just that row — one
/// bad record cannot fail the whole list with "error decoding response
/// body".
fn parse_fountains(body: &str) -> Result<Vec<Fountain>, String> {
    match serde_json::from_str::<Vec<Fountain>>(body) {
        Ok(rows) => Ok(rows),
        Err(first_error) => {
            let items: Vec<serde_json::Value> =
                serde_json::from_str(body).map_err(|_| format!("資料格式錯誤：{first_error}"))?;
            let total = items.len();
            let rows: Vec<Fountain> = items
                .into_iter()
                .filter_map(|item| serde_json::from_value(item).ok())
                .collect();
            // An empty result out of a non-empty payload means every record
            // drifted — surfacing an error (and letting retry refetch) beats
            // caching an empty list for the session.
            if rows.is_empty() && total > 0 {
                return Err(format!("資料格式錯誤：{first_error}"));
            }
            Ok(rows)
        }
    }
}

/// The last synced fountains snapshot, if this device has fetched before.
/// Reads localStorage (and primes the in-memory cache) — used so the water
/// screen can paint instantly while the network refresh runs.
pub async fn fountains_cached() -> Option<Vec<Fountain>> {
    if let Some(cached) = FOUNTAIN_CACHE.lock().unwrap().clone() {
        return Some(cached);
    }
    use crate::store::StorageBackend;
    let body = crate::store::LocalStorage
        .get(FOUNTAINS_STORE_KEY)
        .await
        .ok()??;
    let rows = parse_fountains(&body).ok()?;
    *FOUNTAIN_CACHE.lock().unwrap() = Some(rows.clone());
    Some(rows)
}

/// Always hits the network — `fountains_cached` paints the saved snapshot
/// instantly, and if this short-circuited on FOUNTAIN_CACHE the snapshot
/// would never refresh.
pub async fn fountains() -> Result<Vec<Fountain>, String> {
    let body = super::get_response(FOUNTAINS_URL)
        .await?
        .text()
        .await
        .map_err(|error| format!("資料格式錯誤：{error}"))?;
    let rows = parse_fountains(&body)?;
    *FOUNTAIN_CACHE.lock().unwrap() = Some(rows.clone());
    // Fire-and-forget persist; a quota error just means next launch
    // fetches again.
    use crate::store::StorageBackend;
    drop(crate::store::LocalStorage.set(FOUNTAINS_STORE_KEY, &body));
    Ok(rows)
}
