//! Data-driven fares. Sample tables are illustrative, not production tariffs.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Coordinates, Itinerary, JourneyGraph, Leg, Network, Operator, Stop};

pub fn verify_ed25519(bytes: &[u8], signature: &[u8], public_key: &[u8; 32]) -> Result<(), String> {
    let key = VerifyingKey::from_bytes(public_key).map_err(|error| error.to_string())?;
    let signature = Signature::from_slice(signature).map_err(|error| error.to_string())?;
    key.verify_strict(bytes, &signature)
        .map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Passenger {
    Adult,
    Child,
    Elderly,
    Student,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Payment {
    Octopus,
    Cash,
}

#[derive(Debug, Clone, Copy)]
pub struct FareContext {
    pub passenger: Passenger,
    pub payment: Payment,
}

pub type Fares = BTreeMap<Passenger, u32>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionOverride {
    pub on_index: usize,
    pub off_index: usize,
    pub fare: Fares,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionFare {
    pub operator: Operator,
    pub route: String,
    pub variant: String,
    pub sections: Vec<Fares>,
    #[serde(default)]
    pub overrides: Vec<SectionOverride>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlatFare {
    pub operator: Operator,
    pub route: String,
    pub fare: Fares,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RailFare {
    pub operator: Operator,
    pub from_stop_id: String,
    pub to_stop_id: String,
    pub fare: Fares,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_fare: Option<Fares>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConcessionCap {
    pub id: String,
    pub passenger: Passenger,
    pub operators: Vec<Operator>,
    pub requires_octopus: bool,
    pub cents: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub above: Option<PercentageCap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PercentageCap {
    pub threshold_cents: u32,
    pub basis_points: u16,
    pub round_to_cents: u16,
}

impl ConcessionCap {
    fn limit(&self, fare: u32) -> u32 {
        if let Some(rule) = &self.above {
            if fare > rule.threshold_cents && rule.round_to_cents > 0 {
                let unit = u64::from(rule.round_to_cents);
                let divisor = 10_000 * unit;
                return ((u64::from(fare) * u64::from(rule.basis_points) + divisor / 2) / divisor
                    * unit)
                    .min(u64::from(fare)) as u32;
            }
        }
        fare.min(self.cents)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RailMerge {
    pub id: String,
    pub operator: Operator,
    pub max_gap_minutes: f32,
    /// Empty means only identical station IDs. Pairs are directional.
    #[serde(default)]
    pub stop_pairs: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegSelector {
    pub operators: Vec<Operator>,
    pub routes: Option<HashSet<String>>,
    pub boarding_stops: Option<HashSet<String>>,
    pub alighting_stops: Option<HashSet<String>>,
}

impl LegSelector {
    fn matches(&self, ride: &Ride<'_>) -> bool {
        self.operators.contains(&ride.operator)
            && self
                .routes
                .as_ref()
                .is_none_or(|set| set.contains(ride.route))
            && self
                .boarding_stops
                .as_ref()
                .is_none_or(|set| set.contains(&ride.from.id))
            && self
                .alighting_stops
                .as_ref()
                .is_none_or(|set| set.contains(&ride.to.id))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Location {
    StopIds(HashSet<String>),
    Radius { lat: f64, lon: f64, radius_m: f64 },
}

impl Location {
    fn matches(&self, first: &Stop, second: &Stop) -> bool {
        match self {
            Self::StopIds(ids) => ids.contains(&first.id) && ids.contains(&second.id),
            Self::Radius { lat, lon, radius_m } => {
                let centre = Coordinates {
                    lat: *lat,
                    lon: *lon,
                }
                .point();
                centre.distance(first.coordinates.point()) <= *radius_m
                    && centre.distance(second.coordinates.point()) <= *radius_m
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Discount {
    AmountOff(u32),
    FixedFare(u32),
    Free,
    PayDifference,
    TotalCap(u32),
}

impl Discount {
    fn payable(&self, first: u32, second: u32) -> u32 {
        match self {
            Self::AmountOff(amount) => second.saturating_sub(*amount),
            Self::FixedFare(fare) => second.min(*fare),
            Self::Free => 0,
            Self::PayDifference => second.saturating_sub(first),
            Self::TotalCap(cap) => second.min(cap.saturating_sub(first)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterchangeRule {
    pub id: String,
    pub name_tc: String,
    pub name_en: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passengers: Option<Vec<Passenger>>,
    pub first: LegSelector,
    pub second: LegSelector,
    pub max_gap_minutes: f32,
    pub requires_octopus: bool,
    pub at: Option<Location>,
    pub discount: Discount,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FareRules {
    pub schema_version: u32,
    pub version: String,
    pub valid_from: NaiveDate,
    #[serde(default)]
    pub section_fares: Vec<SectionFare>,
    #[serde(default)]
    pub flat_fares: Vec<FlatFare>,
    #[serde(default)]
    pub rail_fares: Vec<RailFare>,
    #[serde(default)]
    pub concession_caps: Vec<ConcessionCap>,
    #[serde(default)]
    pub rail_merge: Vec<RailMerge>,
    #[serde(default)]
    pub interchange_rules: Vec<InterchangeRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LegFare {
    pub base: Option<u32>,
    pub discount: u32,
    pub payable: Option<u32>,
    pub rule_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FareQuote {
    /// Sum of known payable fares; only a full price when `complete` is true.
    pub total_cents: u64,
    /// One entry per original itinerary leg, including zero-fare walks.
    pub legs: Vec<LegFare>,
    pub complete: bool,
}

struct Ride<'a> {
    indices: Vec<usize>,
    operator: Operator,
    route: &'a str,
    variant: &'a str,
    from: &'a Stop,
    to: &'a Stop,
    stops: usize,
    gap: f32,
    merge_ids: Vec<String>,
}

impl FareRules {
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let rules: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if rules.schema_version != 1 || rules.version.is_empty() {
            return Err("Unsupported fare schema or empty version".into());
        }
        let valid_gap = |gap: f32| gap.is_finite() && gap >= 0.0;
        if rules.concession_caps.iter().any(|cap| {
            cap.above
                .as_ref()
                .is_some_and(|rule| rule.basis_points > 10_000 || rule.round_to_cents == 0)
        }) || rules.rail_merge.iter().any(|rule| {
            !matches!(rule.operator, Operator::Mtr | Operator::LightRail)
                || !valid_gap(rule.max_gap_minutes)
        }) || rules.interchange_rules.iter().any(|rule| {
            !valid_gap(rule.max_gap_minutes)
                || matches!(&rule.at, Some(Location::Radius { lat, lon, radius_m })
                    if !Coordinates { lat: *lat, lon: *lon }.is_valid()
                        || !radius_m.is_finite() || *radius_m < 0.0)
        }) {
            return Err("Invalid fare rule location, rail operator, or time window".into());
        }
        Ok(rules)
    }

    /// Verify the exact downloaded bytes before parsing. Trust keys come from the app.
    pub fn verify_signed(
        bytes: &[u8],
        signature: &[u8],
        public_key: &[u8; 32],
    ) -> Result<Self, String> {
        verify_ed25519(bytes, signature, public_key)?;
        Self::from_json(bytes)
    }

    pub fn verify_sha256(bytes: &[u8], expected: &[u8; 32]) -> bool {
        Sha256::digest(bytes).as_slice() == expected
    }

    fn fare(fares: &Fares, passenger: Passenger) -> Option<u32> {
        fares
            .get(&passenger)
            .or_else(|| fares.get(&Passenger::Adult))
            .copied()
    }

    fn base(&self, ride: &Ride<'_>, context: &FareContext, network: &Network) -> Option<u32> {
        if matches!(ride.operator, Operator::Mtr | Operator::LightRail) {
            return self
                .rail_fares
                .iter()
                .find(|fare| {
                    fare.operator == ride.operator
                        && fare.from_stop_id == ride.from.id
                        && fare.to_stop_id == ride.to.id
                })
                .and_then(|fare| match context.payment {
                    Payment::Cash => Self::fare(
                        fare.cash_fare.as_ref().unwrap_or(&fare.fare),
                        context.passenger,
                    ),
                    Payment::Octopus => Self::fare(&fare.fare, context.passenger),
                });
        }
        if let Some(table) = self.section_fares.iter().find(|table| {
            table.operator == ride.operator
                && table.route == ride.route
                && table.variant == ride.variant
        }) {
            let pattern = network.routes.iter().find(|pattern| {
                pattern.operator == ride.operator
                    && pattern.route == ride.route
                    && pattern.variant == ride.variant
            })?;
            let mut positions = pattern.stop_ids.iter().enumerate().filter_map(|(on, id)| {
                let off = on.checked_add(ride.stops)?;
                (id == &ride.from.id && pattern.stop_ids.get(off) == Some(&ride.to.id))
                    .then_some((on, off))
            });
            let (on, off) = positions.next()?;
            let fare_at = |on, off| {
                table
                    .overrides
                    .iter()
                    .find(|fare| fare.on_index == on && fare.off_index == off)
                    .map(|fare| &fare.fare)
                    .or_else(|| table.sections.get(on))
                    .and_then(|fare| Self::fare(fare, context.passenger))
            };
            let fare = fare_at(on, off)?;
            // Repeated visits cannot be disambiguated by Leg; never guess a tariff.
            return positions
                .all(|(on, off)| fare_at(on, off) == Some(fare))
                .then_some(fare);
        }
        self.flat_fares
            .iter()
            .find(|fare| fare.operator == ride.operator && fare.route == ride.route)
            .and_then(|fare| Self::fare(&fare.fare, context.passenger))
    }

    fn rides<'a>(&self, itinerary: &'a Itinerary) -> Vec<Ride<'a>> {
        let mut rides: Vec<Ride<'a>> = Vec::new();
        let mut gap = 0.0;
        for (index, leg) in itinerary.legs.iter().enumerate() {
            match leg {
                Leg::Walk {
                    estimated_minutes, ..
                } => {
                    gap += if estimated_minutes.is_finite() && *estimated_minutes >= 0.0 {
                        *estimated_minutes
                    } else {
                        f32::INFINITY
                    };
                }
                Leg::Ride {
                    operator,
                    route,
                    variant,
                    boarding_stop,
                    alighting_stop,
                    stops,
                    ..
                } => {
                    let merge = rides.last().and_then(|previous| {
                        self.rail_merge.iter().find(|rule| {
                            rule.operator == *operator
                                && previous.operator == *operator
                                && gap <= rule.max_gap_minutes
                                && ((rule.stop_pairs.is_empty()
                                    && previous.to.id == boarding_stop.id)
                                    || rule.stop_pairs.iter().any(|(from, to)| {
                                        from == &previous.to.id && to == &boarding_stop.id
                                    }))
                        })
                    });
                    if let Some(rule) = merge {
                        let previous = rides.last_mut().unwrap();
                        previous.to = alighting_stop;
                        previous.indices.push(index);
                        previous.merge_ids.push(rule.id.clone());
                    } else {
                        rides.push(Ride {
                            indices: vec![index],
                            operator: *operator,
                            route,
                            variant,
                            from: boarding_stop,
                            to: alighting_stop,
                            stops: *stops,
                            gap,
                            merge_ids: Vec::new(),
                        });
                    }
                    gap = 0.0;
                }
            }
        }
        rides
    }

    pub fn price(
        &self,
        itinerary: &Itinerary,
        context: &FareContext,
        network: &Network,
    ) -> FareQuote {
        let rides = self.rides(itinerary);
        let initial = FareQuote {
            total_cents: 0,
            complete: true,
            legs: itinerary
                .legs
                .iter()
                .map(|_| LegFare {
                    base: Some(0),
                    payable: Some(0),
                    ..LegFare::default()
                })
                .collect(),
        };
        let mut states = vec![(None, initial)];
        for (position, ride) in rides.iter().enumerate() {
            let index = ride.indices[0];
            let base = self.base(ride, context, network);
            let mut capped = base;
            let mut cap_ids = Vec::new();
            for cap in &self.concession_caps {
                if cap.passenger == context.passenger
                    && cap.operators.contains(&ride.operator)
                    && (!cap.requires_octopus || context.payment == Payment::Octopus)
                    && capped.is_some_and(|fare| fare > cap.limit(fare))
                {
                    capped = capped.map(|fare| cap.limit(fare));
                    cap_ids.push(cap.id.clone());
                }
            }
            let mut next: Vec<(Option<u32>, FareQuote)> = Vec::new();
            for (previous_payable, quote) in &states {
                let mut choices = Vec::new();
                if let (Some(previous), Some(first), Some(second)) = (
                    position.checked_sub(1).map(|i| &rides[i]),
                    *previous_payable,
                    capped,
                ) {
                    for rule in &self.interchange_rules {
                        if ride.gap <= rule.max_gap_minutes
                            && rule
                                .passengers
                                .as_ref()
                                .is_none_or(|passengers| passengers.contains(&context.passenger))
                            && (!rule.requires_octopus || context.payment == Payment::Octopus)
                            && rule.first.matches(previous)
                            && rule.second.matches(ride)
                            && rule
                                .at
                                .as_ref()
                                .is_none_or(|at| at.matches(previous.to, ride.from))
                        {
                            choices.push((
                                Some(rule.discount.payable(first, second)),
                                Some(rule.id.clone()),
                            ));
                        }
                    }
                }
                choices.push((capped, None));
                for (payable, rule_id) in choices {
                    let mut candidate = quote.clone();
                    let mut rule_ids = cap_ids.clone();
                    rule_ids.extend(ride.merge_ids.clone());
                    rule_ids.extend(rule_id);
                    candidate.legs[index] = LegFare {
                        base,
                        payable,
                        discount: base.zip(payable).map_or(0, |(b, p)| b - p),
                        rule_ids,
                    };
                    candidate.total_cents += u64::from(payable.unwrap_or(0));
                    candidate.complete &= payable.is_some();
                    if let Some((_, existing)) = next.iter_mut().find(|(key, _)| *key == payable) {
                        if candidate.total_cents < existing.total_cents {
                            *existing = candidate;
                        }
                    } else {
                        next.push((payable, candidate));
                    }
                }
            }
            states = next;
        }
        states
            .into_iter()
            .map(|(_, quote)| quote)
            .min_by_key(|quote| quote.total_cents)
            .unwrap()
    }
}

#[derive(Debug, Clone)]
pub struct PricedItinerary {
    pub itinerary: Itinerary,
    pub fare: FareQuote,
}

#[derive(Debug, Clone, Default)]
pub struct JourneyOptions {
    pub fastest: Option<PricedItinerary>,
    pub cheapest: Option<PricedItinerary>,
    pub same: bool,
}

impl JourneyOptions {
    pub fn from_alternatives(
        alternatives: Vec<Itinerary>,
        rules: &FareRules,
        context: &FareContext,
        network: &Network,
    ) -> Self {
        let priced: Vec<_> = alternatives
            .into_iter()
            .map(|itinerary| PricedItinerary {
                fare: rules.price(&itinerary, context, network),
                itinerary,
            })
            .collect();
        let fastest = priced.iter().min_by(|a, b| {
            a.itinerary
                .estimated_minutes
                .total_cmp(&b.itinerary.estimated_minutes)
        });
        let cheapest = priced
            .iter()
            .filter(|option| option.fare.complete)
            .min_by(|a, b| {
                a.fare.total_cents.cmp(&b.fare.total_cents).then_with(|| {
                    a.itinerary
                        .estimated_minutes
                        .total_cmp(&b.itinerary.estimated_minutes)
                })
            });
        Self {
            same: fastest
                .zip(cheapest)
                .is_some_and(|(a, b)| std::ptr::eq(a, b)),
            fastest: fastest.cloned(),
            cheapest: cheapest.cloned(),
        }
    }
}

impl JourneyGraph {
    pub fn plan_with_fares(
        &self,
        origin: Coordinates,
        destination: Coordinates,
        rules: &FareRules,
        context: &FareContext,
        network: &Network,
    ) -> JourneyOptions {
        JourneyOptions::from_alternatives(self.plan(origin, destination), rules, context, network)
    }
}
