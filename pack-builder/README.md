# Transit pack builder

Offline CLI: all inputs are local whole-dataset downloads. The planner crate
does not depend on this tool or its ZIP/compression dependencies. No app UI,
search, or loading paths are changed.

```sh
mkdir -p pack-builder/cache
curl -fL https://static.data.gov.hk/td/pt-headway-en/gtfs.zip -o pack-builder/cache/gtfs.zip
curl -fL https://static.data.gov.hk/td/pt-headway-tc/gtfs.zip -o pack-builder/cache/gtfs-tc.zip
curl -fL https://opendata.mtr.com.hk/data/mtr_lines_fares.csv -o pack-builder/cache/mtr_fares.csv
curl -fL https://opendata.mtr.com.hk/data/light_rail_fares.csv -o pack-builder/cache/lr_fares.csv
cargo run --release -p hk-pack-builder -- pack-builder/cache pack-builder/output 2026-11-21
# Optional fourth argument: path to the previous manifest (count regression gate).
```

The date defaults to today in UTC. It starts the 60-day service calendar and
identifies the build, **not** the original publication date of every input.
SHA-256s identify all input files exactly. GTFS weekday calendars are expanded
first, then added/removed service-date exceptions override them. Pattern IDs
include TD route ID, direction, and deterministic pattern index. Trips sharing
the same ordered stop list reuse a pattern. Frequencies and explicit departures
remain separate; after-midnight times are preserved. Times are minute-granular
in the pack; sub-minute GTFS departure seconds are truncated.

TD GTFS contains `fare_attributes.txt` and `fare_rules.txt`, so no XML parser or
142 MB FARE_BUS XML download is necessary. The fare ID's boarding/alighting
visit indices matter: circular services can visit the same stop ID twice with
different fares. The builder preserves these indices, cross-checks stop IDs,
uses boarding-section defaults only when every downstream fare is known, and
retains exceptions. It never guesses a fare for a missing O/D pair. Extra
trailing decimal zeros in published prices are accepted without floating-point
money arithmetic. A Leg that cannot disambiguate repeated visits is incomplete.

Heavy rail is added from the bundled route/coordinate CSVs; light rail patterns
are taken from those CSVs too, including the joined circular 705/706 services.
Published MTR/LR station numeric IDs are mapped to planner IDs. Fares retain
adult, child, student, JoyYou and separate cash tariffs. Missing passenger
classes fall back to Adult per FareRules v1. TD bus/GMB fares supply **Adult**
tariffs; do not treat the fallback as a complete concession catalogue.

## Curated coverage and limitations

`data/fares/interchange.json` deliberately contains a small reviewed subset,
not all Hong Kong interchange schemes:

* MTR in-station merge and Central/Hong Kong + Tsim Sha Tsui/East Tsim Sha Tsui
  out-of-station merge within 30 minutes. Reference:
  <https://www.mtr.com.hk/en/customer/tickets/interchange.html>.
* Same-station LR interchange (short walk window). No promises are made about
  LR entry/exit validation timing beyond what the current Leg model represents.
* Adult Octopus Citybus **969B towards Hong Kong Island** to selected KMB
  southbound Western Harbour routes: HK$5 off within 150 minutes, using TD stop
  911 to constrain direction/location. The two sourced rule groups are from
  <https://www.citybus.com.hk/concession/en/route/969B>. Other directions and
  concession passengers are intentionally not included. Rule `source` URLs
  survive into the output fare file. Full tapping history, nine-record limits,
  three-discount chain limits and eligibility are not modelled, so this is not
  yet a ticketing/settlement engine.
* JoyYou cap for listed KMB/GMB/NLB/MTR-bus operators. **Real data exposed a
  design change:** from 3 April 2026 it is no longer universally HK$2. Above
  HK$10, the published rule is 20% rounded to the nearest HK$0.10. The optional
  data-driven `ConcessionCap.above` expresses this instead of applying a false
  HK$2 cap. Source: <https://www.lwb.gov.hk/en/highlights/fare_concession/>.
  Rail uses the supplied JoyYou matrix. Other bus operators/special service
  eligibility and elderly interchange recalculation need further curated data.

`RailFare.cash_fare` is an optional schema-1 extension, using legacy `fare` as
fallback for old files. `InterchangeRule.passengers` optionally restricts a rule
to passenger classes. `ConcessionCap.above` specifies `threshold_cents`,
`basis_points`, and nonzero `round_to_cents`; `source` records provenance.

Quotes are complete only for known table entries, but that flag does **not**
certify that the entire real-world discount/eligibility catalogue is covered.
The output is a build-stage dataset, not a fare guarantee. The current graph
ignores service time and uses estimated speeds. Golden checks validate found
journeys, sane estimates and complete Adult Octopus fare quotes among its
existing alternatives, not that they are globally optimal or currently running.

## Validation and outputs

The CLI refuses unresolved stops, invalid pack references, disconnected directed
rail networks, absent/implausible golden journeys, unknown golden fares, and
changes beyond +/-10% in stops/patterns/visits when a previous manifest is given.
It decodes its encoded pack before validation. `transit.pack`, `fares.json`,
`manifest.json`, gzip/xz transport copies and size statistics are produced.
No raw inputs or output packs are committed.

Set `TRANSIT_PACK_SIGNING_KEY` to a 32-byte Ed25519 seed encoded as 64 hex
characters in the environment to additionally produce detached `.sig` files
for pack, fares and manifest. Never pass keys on a command line or commit them.
Without the secret, the scheduled/manual workflow validates and uploads artifacts
but does not publish a release. With it, it creates `transit-pack-YYYYMMDD`.
Same-day existing releases are not overwritten. Client key distribution,
rollback protection and activation remain follow-up integration work.

Existing workspace lint/tests include this crate. Android's staged build must
also copy its workspace directory even though the app does not depend on it.
See [the binary format](../planner/PACK_FORMAT.md) and
[fare semantics](../docs/fares.md).
