# Fare rules (schema 1)

`hk_planner::fare` prices existing planner alternatives without network access.
`planner/fixtures/sample-fares.json` is **illustrative only**, not a production
tariff. No UI or fare-aware route search is introduced in this stage.

## Format

Rules are UTF-8 JSON with `schema_version: 1`, an opaque `version`, and an ISO
`valid_from` date. The caller decides when an authenticated version becomes
active and must reject rollback/stale versions according to its update policy.
`from_json` validates the schema and time windows but does not authenticate data.

All prices and discount amounts are integer HKD cents (`u32`); totals use `u64`
to avoid overflow. Fare maps use `Adult`, `Child`, `Elderly`, and `Student` keys.
An absent passenger class falls back to Adult; absent Adult and requested class
means unknown. Payment is `Octopus` or `Cash`. Scheme eligibility (including
JoyYou eligibility) is supplied by the caller as passenger/payment context.

Tables are arrays, keyed by these fields:

* `section_fares`: `operator`, `route`, `variant`; `sections[i]` is the fare
  boarding at visit index i, and `overrides` contains `{on_index, off_index,
  fare}` exceptions. The matching `Network` pattern resolves boarding and
  alighting visits using IDs and the leg's segment count. Ambiguous repeated
  visits with differing fares produce an unknown quote, not a guess.
* `flat_fares`: `operator`, `route`, `fare`; used only if no section table
  exists. A missing row in an existing section table is unknown.
* `rail_fares`: directional `operator`, `from_stop_id`, `to_stop_id`, `fare`.
* `concession_caps`: `id`, `passenger`, `operators`, `requires_octopus`, `cents`.
  Applicable caps reduce base fares before interchange discounts.
* `rail_merge`: `id`, rail `operator`, `max_gap_minutes`, and directional
  `stop_pairs`. Consecutive rides on that operator at the same station merge
  within the configured window when `stop_pairs` is empty; nonempty pairs
  instead permit only the specified out-of-station interchanges. Include a
  short-window rule for ordinary paid-area transfers.
  A merged journey is priced once from its first boarding to last alighting.

Selectors specify `operators` and optional `routes`, `boarding_stops`, and
`alighting_stops` sets. Omitted optional sets match anything; empty sets match
nothing. Operator names are `Kmb`, `Citybus`, `Gmb`, `Mtr`, and `LightRail`.
Keep table keys and rule IDs unique; table lookup uses the first matching row.

## Interchange discounts

Each `interchange_rules` entry includes `id`, `name_tc`, `name_en`, `first` and
`second` selectors, `max_gap_minutes`, `requires_octopus`, optional `at`, and
`discount`. `at` is either `{"StopIds":[...]}` (both interchange endpoints must
be in the set) or `{"Radius":{"lat":...,"lon":...,"radius_m":...}}` (both
endpoints must be within the circle).

Rules apply to adjacent chargeable rides, after rail merging. Gap is the sum of
intervening walk durations; future explicit wait legs must be included here too.
The current Leg type has no separate wait duration: its boarding estimate is
part of the ride and is not counted again. Invalid walk durations prevent a
discount/merge. The time window is inclusive. Cash excludes Octopus-only rules.

Discounts reduce the second fare, never increase it:

* `{"AmountOff":200}` subtracts 200 cents, floored at zero.
* `{"FixedFare":300}` reduces the second fare to at most 300 cents.
* `"Free"` makes the second ride free.
* `"PayDifference"` charges `max(0, second - first_payable)`.
* `{"TotalCap":1000}` charges `min(second, max(0, 1000-first_payable))`.
  It cannot refund the already-paid first ride if it alone exceeds the cap.

At most one interchange rule discounts any second ride; chains are permitted.
Dynamic programming keeps the cheapest prefix per previous payable fare,
choosing the globally smallest total. Ties retain rule order, with applying a
rule preferred to no rule. Rules compare the preceding ride's actual payable
amount after earlier discounts, not its undiscounted fare.

`FareQuote.legs` aligns with original itinerary legs. Walks and merged rail
continuations have zero payable; the first rail leg carries the entire merged
fare and merge rule IDs. Unknown fares have `base/payable: None` and make
`complete=false`; `total_cents` is then only a sum of known charges, **not** an
advertised complete fare. Unknown legs cannot trigger interchange discounts.

`JourneyGraph::plan_with_fares` returns independently labelled fastest and
cheapest alternatives. Cheapest considers only complete quotes, then breaks
price ties by travel time. `same` identifies a single alternative winning both.
An incomplete fastest option retains its unknown quote; cheapest is absent if
none is complete. With no routes both options are absent. Cheapest means among
the existing planner alternatives (currently up to three), not globally across
every possible route. Fare-aware search is deferred to the RAPTOR stage.

## Signed updates

Publish the exact JSON bundle bytes with a detached 64-byte Ed25519 signature.
`FareRules::verify_signed(bytes, signature, public_key)` uses strict signature
verification **before** parsing. Embed trusted public keys in the application;
never accept a replacement trust key from the downloaded bundle. Signing keys
belong only in the release signing service, never this repository. Tests create
their own deterministic signing key, unrelated to any release key.

`verify_sha256` optionally checks a 32-byte digest from an authenticated
manifest; a checksum alone does not establish authenticity. Download whole
datasets identically for all users, verify signature/hash and update policy,
then atomically activate the file, retaining the last verified version. The
downloader, key rotation, rollback policy, and persistence are integration work
for the data-pack stage; the engine itself has no network dependencies.
