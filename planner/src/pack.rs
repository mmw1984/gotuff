//! Bounds-checked, little-endian transit packs. No I/O is performed here.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Coordinates, JourneyDataSource, Network, Operator, RoutePattern, Stop};

// v2: stop ids on the catalog namespace (upstream renumbered theirs) and
// tram stops rewritten onto letter codes — older builds append their own
// tram catalog on top and would crash the graph build on the duplicates.
pub const SCHEMA_VERSION: u16 = 2;
const OPERATORS: &[Operator] = &[
    Operator::Kmb,
    Operator::Citybus,
    Operator::Gmb,
    Operator::Mtr,
    Operator::LightRail,
    Operator::Nlb,
    Operator::Tram,
    Operator::Ferry,
    Operator::LongWin,
    Operator::JointBus,
    Operator::MtrBus,
    Operator::DiscoveryBay,
    Operator::ParkIsland,
    Operator::CrossBoundary,
    Operator::PeakTram,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Headway {
    pub pattern: u32,
    pub service: u32,
    pub start_minute: u16,
    pub end_minute: u16,
    /// Zero denotes an explicit departure at start_minute == end_minute.
    pub headway_seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceDays {
    pub id: String,
    pub days: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    pub start: NaiveDate,
    pub n_days: u16,
    pub services: Vec<ServiceDays>,
}

impl Calendar {
    pub fn active(&self, service: usize, date: NaiveDate) -> bool {
        let day = date.signed_duration_since(self.start).num_days();
        if day < 0 || day >= i64::from(self.n_days) {
            return false;
        }
        self.services
            .get(service)
            .and_then(|service| service.days.get(day as usize / 8))
            .is_some_and(|bits| bits & (1 << (day as usize % 8)) != 0)
    }
}

#[derive(Debug)]
pub struct TransitPack {
    date: NaiveDate,
    network: Network,
    segments: Vec<Vec<u16>>,
    headways: Vec<Headway>,
    calendar: Calendar,
    sources: BTreeMap<String, [u8; 32]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInfo {
    pub version: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Counts {
    pub stops: usize,
    pub patterns: usize,
    pub visits: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub schema_version: u16,
    pub sha256: String,
    pub size: u64,
    pub min_app_schema: u16,
    pub fare_rules: FileInfo,
    pub counts: Counts,
}

impl TransitPack {
    pub fn new(
        date: NaiveDate,
        network: Network,
        segments: Vec<Vec<u16>>,
        headways: Vec<Headway>,
        calendar: Calendar,
        sources: BTreeMap<String, [u8; 32]>,
    ) -> Result<Self, String> {
        let pack = Self {
            date,
            network,
            segments,
            headways,
            calendar,
            sources,
        };
        pack.validate()?;
        Ok(pack)
    }

    fn validate(&self) -> Result<(), String> {
        let mut stops = HashSet::new();
        for stop in &self.network.stops {
            if !stop.coordinates.is_valid() || !stops.insert((stop.operator, stop.id.as_str())) {
                return Err("Invalid or duplicate stop".into());
            }
        }
        if self.segments.len() != self.network.routes.len() || self.calendar.n_days == 0 {
            return Err("Invalid segment or calendar dimensions".into());
        }
        for (pattern, seconds) in self.network.routes.iter().zip(&self.segments) {
            if pattern.stop_ids.is_empty()
                || seconds.len() != pattern.stop_ids.len()
                || pattern
                    .stop_ids
                    .iter()
                    .any(|id| !stops.contains(&(pattern.operator, id.as_str())))
            {
                return Err("Unresolved pattern visit or invalid segment count".into());
            }
        }
        let mut services = HashSet::new();
        for service in &self.calendar.services {
            if service.days.len() != usize::from(self.calendar.n_days).div_ceil(8)
                || !services.insert(&service.id)
            {
                return Err("Invalid service bitset".into());
            }
        }
        for headway in &self.headways {
            if headway.pattern as usize >= self.network.routes.len()
                || headway.service as usize >= self.calendar.services.len()
                || headway.start_minute > headway.end_minute
                || (headway.headway_seconds == 0 && headway.start_minute != headway.end_minute)
            {
                return Err("Invalid headway reference or window".into());
            }
        }
        Ok(())
    }

    pub fn data_date(&self) -> NaiveDate {
        self.date
    }
    /// The service date this pack was built for — timetables cover a fixed
    /// window from here, so update checks compare remote packs against it.
    pub fn date(&self) -> NaiveDate {
        self.date
    }

    pub fn network(&self) -> &Network {
        &self.network
    }
    pub fn headways(&self) -> &[Headway] {
        &self.headways
    }

    /// Scheduled departure minutes after `minute` on `date` for a pattern,
    /// from frequency windows and explicit departure rows.
    pub fn next_departures(
        &self,
        pattern: usize,
        date: NaiveDate,
        minute: u16,
        limit: usize,
    ) -> Vec<u16> {
        let mut departures = Vec::new();
        for row in &self.headways {
            if row.pattern as usize != pattern || !self.calendar.active(row.service as usize, date)
            {
                continue;
            }
            if row.headway_seconds == 0 {
                if row.start_minute >= minute {
                    departures.push(row.start_minute);
                }
                continue;
            }
            let headway = row.headway_seconds.div_ceil(60) as u16;
            if headway == 0 {
                continue;
            }
            let mut departure = row.start_minute;
            if departure < minute {
                departure += (minute - departure).div_ceil(headway) * headway;
            }
            // Frequency rows otherwise expose only their first upcoming
            // departure, making it impossible for callers to skip a bus or
            // train that the rider cannot physically reach.
            for _ in 0..limit {
                if departure > row.end_minute {
                    break;
                }
                departures.push(departure);
                departure = departure.saturating_add(headway);
            }
        }
        departures.sort_unstable();
        departures.dedup();
        departures.truncate(limit);
        departures
    }
    pub fn calendar(&self) -> &Calendar {
        &self.calendar
    }
    pub fn segments(&self) -> &[Vec<u16>] {
        &self.segments
    }
    pub fn source_hashes(&self) -> &BTreeMap<String, [u8; 32]> {
        &self.sources
    }

    pub fn to_network(&self) -> Network {
        Network {
            stops: self.network.stops.clone(),
            routes: self.network.routes.clone(),
        }
    }

    pub fn verify_signed(bytes: &[u8], signature: &[u8], key: &[u8; 32]) -> Result<Self, String> {
        crate::fare::verify_ed25519(bytes, signature, key)?;
        Self::from_bytes(bytes)
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut strings = Strings::default();
        let mut sections: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
        let mut stops = Vec::new();
        let mut indices = HashMap::new();
        for (index, stop) in self.network.stops.iter().enumerate() {
            indices.insert((stop.operator, stop.id.as_str()), index as u32);
            stops.extend(((stop.coordinates.lat * 1e6).round() as i32).to_le_bytes());
            stops.extend(((stop.coordinates.lon * 1e6).round() as i32).to_le_bytes());
            stops.push(operator_id(stop.operator)?);
            for value in [&stop.id, &stop.name_tc, &stop.name_en] {
                stops.extend(strings.insert(value)?.to_le_bytes());
            }
        }
        sections.insert(2, stops);
        let mut patterns = Vec::new();
        let mut visits = Vec::new();
        for (pattern, seconds) in self.network.routes.iter().zip(&self.segments) {
            patterns.push(operator_id(pattern.operator)?);
            patterns.extend(strings.insert(&pattern.route)?.to_le_bytes());
            patterns.extend(strings.insert(&pattern.variant)?.to_le_bytes());
            patterns.extend(u32_len(visits.len() / 6)?.to_le_bytes());
            patterns.extend(u32_len(pattern.stop_ids.len())?.to_le_bytes());
            for (id, seconds) in pattern.stop_ids.iter().zip(seconds) {
                visits.extend(indices[&(pattern.operator, id.as_str())].to_le_bytes());
                visits.extend(seconds.to_le_bytes());
            }
        }
        sections.insert(3, patterns);
        sections.insert(4, visits);
        let mut headways = Vec::new();
        for row in &self.headways {
            headways.extend(row.pattern.to_le_bytes());
            headways.extend(row.service.to_le_bytes());
            headways.extend(row.start_minute.to_le_bytes());
            headways.extend(row.end_minute.to_le_bytes());
            headways.extend(row.headway_seconds.to_le_bytes());
        }
        sections.insert(5, headways);
        let mut calendar = self
            .calendar
            .start
            .num_days_from_ce()
            .to_le_bytes()
            .to_vec();
        calendar.extend(self.calendar.n_days.to_le_bytes());
        for service in &self.calendar.services {
            calendar.extend(strings.insert(&service.id)?.to_le_bytes());
            calendar.extend(&service.days);
        }
        sections.insert(6, calendar);
        let mut sources = Vec::new();
        for (name, hash) in &self.sources {
            sources.extend(strings.insert(name)?.to_le_bytes());
            sources.extend(hash);
        }
        sections.insert(7, sources);
        sections.insert(1, strings.bytes);
        let mut bytes = b"HKTP".to_vec();
        bytes.extend(SCHEMA_VERSION.to_le_bytes());
        bytes.extend(self.date.num_days_from_ce().to_le_bytes());
        bytes.extend((sections.len() as u16).to_le_bytes());
        let mut offset = 12 + sections.len() * 10;
        for (id, data) in &sections {
            bytes.extend(id.to_le_bytes());
            bytes.extend(u32_len(offset)?.to_le_bytes());
            bytes.extend(u32_len(data.len())?.to_le_bytes());
            offset = offset.checked_add(data.len()).ok_or("Pack too large")?;
        }
        for data in sections.values() {
            bytes.extend(data);
        }
        let checksum = Sha256::digest(&bytes);
        bytes.extend(checksum);
        Ok(bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let split = bytes
            .len()
            .checked_sub(32)
            .ok_or("Truncated pack checksum")?;
        let (bytes, checksum) = bytes.split_at(split);
        if Sha256::digest(bytes).as_slice() != checksum {
            return Err("Pack checksum mismatch".into());
        }
        let mut reader = Reader(bytes);
        if reader.take(4)? != b"HKTP" || reader.u16()? != SCHEMA_VERSION {
            return Err("Unsupported pack header".into());
        }
        let data_date = date(reader.i32()?)?;
        let count = usize::from(reader.u16()?);
        let header_size = 12 + count * 10;
        let mut sections = HashMap::new();
        let mut ranges = Vec::new();
        for _ in 0..count {
            let id = reader.u16()?;
            let offset = reader.u32()? as usize;
            let end = offset
                .checked_add(reader.u32()? as usize)
                .ok_or("Section overflow")?;
            if offset < header_size
                || end > bytes.len()
                || ranges.iter().any(|(a, b)| offset < *b && end > *a)
                || sections.insert(id, &bytes[offset..end]).is_some()
            {
                return Err("Invalid section range or duplicate section".into());
            }
            ranges.push((offset, end));
        }
        let section = |id| {
            sections
                .get(&id)
                .copied()
                .ok_or_else(|| format!("Missing required section {id}"))
        };
        let mut strings = HashMap::new();
        let string_bytes = section(1)?;
        let mut reader = Reader(string_bytes);
        while !reader.0.is_empty() {
            let offset = (string_bytes.len() - reader.0.len()) as u32;
            let len = reader.u32()? as usize;
            let string =
                std::str::from_utf8(reader.take(len)?).map_err(|error| error.to_string())?;
            strings.insert(offset, string);
        }
        let string = |offset| {
            strings
                .get(&offset)
                .map(|value| (*value).to_owned())
                .ok_or_else(|| "Invalid string offset".to_owned())
        };
        let mut stops = Vec::new();
        let mut reader = Reader(section(2)?);
        while !reader.0.is_empty() {
            let lat = f64::from(reader.i32()?) / 1e6;
            let lon = f64::from(reader.i32()?) / 1e6;
            let operator = operator(reader.u8()?)?;
            stops.push(Stop {
                coordinates: Coordinates { lat, lon },
                operator,
                id: string(reader.u32()?)?,
                name_tc: string(reader.u32()?)?,
                name_en: string(reader.u32()?)?,
            });
        }
        let mut visits = Vec::new();
        let mut reader = Reader(section(4)?);
        while !reader.0.is_empty() {
            let index = reader.u32()? as usize;
            if index >= stops.len() {
                return Err("Invalid visit stop index".into());
            }
            visits.push((index, reader.u16()?));
        }
        let mut routes = Vec::new();
        let mut segments = Vec::new();
        let mut reader = Reader(section(3)?);
        while !reader.0.is_empty() {
            let operator = operator(reader.u8()?)?;
            let route = string(reader.u32()?)?;
            let variant = string(reader.u32()?)?;
            let start = reader.u32()? as usize;
            let end = start
                .checked_add(reader.u32()? as usize)
                .ok_or("Visit range overflow")?;
            let range = visits.get(start..end).ok_or("Invalid visit range")?;
            if range
                .iter()
                .any(|(stop, _)| stops[*stop].operator != operator)
            {
                return Err("Visit operator mismatch".into());
            }
            routes.push(RoutePattern {
                operator,
                route,
                variant,
                stop_ids: range
                    .iter()
                    .map(|(stop, _)| stops[*stop].id.clone())
                    .collect(),
            });
            segments.push(range.iter().map(|(_, seconds)| *seconds).collect());
        }
        let mut headways = Vec::new();
        let mut reader = Reader(section(5)?);
        while !reader.0.is_empty() {
            headways.push(Headway {
                pattern: reader.u32()?,
                service: reader.u32()?,
                start_minute: reader.u16()?,
                end_minute: reader.u16()?,
                headway_seconds: reader.u32()?,
            });
        }
        let mut reader = Reader(section(6)?);
        let start = date(reader.i32()?)?;
        let n_days = reader.u16()?;
        let width = usize::from(n_days).div_ceil(8);
        let mut services = Vec::new();
        while !reader.0.is_empty() {
            services.push(ServiceDays {
                id: string(reader.u32()?)?,
                days: reader.take(width)?.to_vec(),
            });
        }
        let mut sources = BTreeMap::new();
        let mut reader = Reader(section(7)?);
        while !reader.0.is_empty() {
            let name = string(reader.u32()?)?;
            let hash = reader.take(32)?.try_into().map_err(|_| "Invalid hash")?;
            if sources.insert(name, hash).is_some() {
                return Err("Duplicate source".into());
            }
        }
        Self::new(
            data_date,
            Network { stops, routes },
            segments,
            headways,
            Calendar {
                start,
                n_days,
                services,
            },
            sources,
        )
    }
}

fn date(days: i32) -> Result<NaiveDate, String> {
    NaiveDate::from_num_days_from_ce_opt(days).ok_or_else(|| "Invalid date".into())
}
fn operator(id: u8) -> Result<Operator, String> {
    OPERATORS
        .get(usize::from(id))
        .copied()
        .ok_or_else(|| "Invalid operator".into())
}
fn operator_id(operator: Operator) -> Result<u8, String> {
    OPERATORS
        .iter()
        .position(|value| *value == operator)
        .map(|index| index as u8)
        .ok_or_else(|| "Unknown operator".into())
}
fn u32_len(value: usize) -> Result<u32, String> {
    value
        .try_into()
        .map_err(|_| "Pack exceeds 32-bit bounds".into())
}

#[derive(Default)]
struct Strings {
    bytes: Vec<u8>,
    offsets: HashMap<String, u32>,
}
impl Strings {
    fn insert(&mut self, string: &str) -> Result<u32, String> {
        if let Some(offset) = self.offsets.get(string) {
            return Ok(*offset);
        }
        let offset = u32_len(self.bytes.len())?;
        self.bytes.extend(u32_len(string.len())?.to_le_bytes());
        self.bytes.extend(string.as_bytes());
        self.offsets.insert(string.into(), offset);
        Ok(offset)
    }
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let value = self.0.get(..n).ok_or("Truncated pack")?;
        self.0 = &self.0[n..];
        Ok(value)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().map_err(|_| "Invalid u16")?,
        ))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| "Invalid u32")?,
        ))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| "Invalid i32")?,
        ))
    }
}

pub struct PackData {
    pack: Arc<TransitPack>,
}
impl PackData {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        Ok(Self {
            pack: Arc::new(TransitPack::from_bytes(bytes)?),
        })
    }
}
impl JourneyDataSource for PackData {
    async fn load(&self) -> Result<Network, String> {
        Ok(self.pack.to_network())
    }
}
