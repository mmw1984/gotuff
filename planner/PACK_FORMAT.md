# HKTP schema 1

The planner pack API performs no file or network I/O. `TransitPack::from_bytes`
owns decoded data, validates every referenced offset/index, and returns errors
for malformed input. It is not a zero-copy reader. `PackData::from_bytes`
implements `JourneyDataSource` for later app integration; this stage does not
change the app's loader or bundle a baseline asset.

All integers are little-endian. The header is `HKTP` (4 bytes), schema `u16`,
data date `i32` (Chrono's days from CE), section count `u16`, then entries
`{id:u16, absolute_offset:u32, byte_length:u32}`. Duplicate or overlapping
sections, header overlaps, out-of-range data and unsupported schema versions
are rejected. Unknown section IDs are ignored. Required sections:

| ID | Records |
|---|---|
| 1 | Deduplicated strings: `{UTF-8 byte_length:u32, bytes...}`; string references point to the length field |
| 2 | Stops: `{lat_microdegrees:i32, lon_microdegrees:i32, operator:u8, id:u32, name_tc:u32, name_en:u32}` |
| 3 | Patterns: `{operator:u8, route_string:u32, variant_string:u32, visit_start:u32, visit_count:u32}` |
| 4 | Visits: `{stop_index:u32, segment_seconds:u16}`; seconds refer to the next visit, 0 means unknown |
| 5 | Headways: `{pattern_index:u32, service_index:u32, start_minute:u16, end_minute:u16, headway_seconds:u32}` |
| 6 | Calendar: `{start_date:i32, n_days:u16}`, followed by `{service_id_string:u32, bitset:ceil(n_days/8) bytes}` |
| 7 | Source hashes: `{filename_string:u32, sha256:[u8;32]}` |

A 32-byte SHA-256 trailer covers all preceding pack bytes (header, table and
payload). It detects accidental corruption before parsing. It is not a trusted
signature; authenticity still requires the detached Ed25519 signature. Section
ranges may not overlap the trailer.

Operator byte values, in order starting at zero: Kmb, Citybus, Gmb, Mtr,
LightRail, Nlb, Tram, Ferry, LongWin, JointBus, MtrBus, DiscoveryBay, ParkIsland,
CrossBoundary, PeakTram. JointBus preserves jointly operated TD services rather
than incorrectly labelling them as a single operator. Agency distinction
between KMB+CTB and LWB+CTB is retained in the TD route/variant ID, not this byte.
Stop IDs are scoped to operator. Coordinates round to microdegrees on encoding.

Minute-of-day values may exceed 1440. A zero headway with equal start/end is an
explicit departure, not a frequency. Calendar bits are low-bit-first with day
zero at `start_date`; dates outside the horizon are inactive. Rail patterns
have unknown segment times and no timetable/headway records at this stage.
`JourneyGraph` still uses its original distance-based timing model and does not
consume these timetable records yet. Missing GTFS segment times remain zero.

`TransitPack::verify_signed` and `FareRules::verify_signed` share strict
Ed25519 verification over the exact raw bytes. The JSON manifest records pack
version/schema, SHA-256, byte size, minimum app schema, fare version/hash/size,
and counts for change validation. The builder also signs manifest bytes; its
detached signatures are raw 64-byte files. Compression is transport-only:
verify the raw bytes matching the manifest after decompressing. The consumer
must use an app-trusted key and enforce rollback/version policy.

The optional operator-ID mapping section is deferred. TD stop IDs are **not**
KMB/Citybus/GMB API stop IDs; callers must not use them as ETA endpoint IDs.
