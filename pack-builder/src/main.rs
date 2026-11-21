use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{NaiveDate, Utc};
use ed25519_dalek::{Signer, SigningKey};
use flate2::{write::GzEncoder, Compression};
use hk_pack_builder::{add_rail, build_gtfs, gtfs_fares, Result};
use hk_planner::fare::{FareContext, FareRules, Passenger, Payment};
use hk_planner::pack::{Counts, FileInfo, Manifest, TransitPack, SCHEMA_VERSION};
use hk_planner::{JourneyGraph, Operator};
use sha2::{Digest, Sha256};
use xz2::write::XzEncoder;

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn compress(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
    gzip.write_all(bytes).map_err(error)?;
    let gzip = gzip.finish().map_err(error)?;
    let mut xz = XzEncoder::new(Vec::new(), 6);
    xz.write_all(bytes).map_err(error)?;
    let xz = xz.finish().map_err(error)?;
    println!(
        "{}: raw={} gzip={} xz={} bytes",
        path.file_name().unwrap().to_string_lossy(),
        bytes.len(),
        gzip.len(),
        xz.len()
    );
    fs::write(path, bytes).map_err(error)?;
    fs::write(format!("{}.gz", path.display()), gzip).map_err(error)?;
    fs::write(format!("{}.xz", path.display()), xz).map_err(error)
}

fn validate_rail(pack: &TransitPack) -> Result<()> {
    for operator in [Operator::Mtr, Operator::LightRail] {
        let stops: HashSet<_> = pack
            .network()
            .stops
            .iter()
            .filter(|stop| stop.operator == operator)
            .map(|stop| stop.id.as_str())
            .collect();
        let root = *stops.iter().next().ok_or("No rail stops")?;
        for reverse in [false, true] {
            let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
            for pattern in pack
                .network()
                .routes
                .iter()
                .filter(|pattern| pattern.operator == operator)
            {
                for pair in pattern.stop_ids.windows(2) {
                    let (from, to) = if reverse {
                        (&pair[1], &pair[0])
                    } else {
                        (&pair[0], &pair[1])
                    };
                    edges.entry(from).or_default().push(to);
                }
            }
            let mut seen = HashSet::new();
            let mut pending = VecDeque::from([root]);
            while let Some(stop) = pending.pop_front() {
                if seen.insert(stop) {
                    if let Some(next) = edges.get(stop) {
                        pending.extend(next);
                    }
                }
            }
            if !stops.is_subset(&seen) {
                return Err(format!(
                    "Disconnected {operator:?} rail network: {:?}",
                    stops.difference(&seen).collect::<Vec<_>>()
                ));
            }
        }
        println!(
            "Rail connectivity {operator:?}: {} stops strongly connected",
            stops.len()
        );
    }
    Ok(())
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let inputs =
        PathBuf::from(args.next().ok_or(
            "Usage: hk-pack-builder INPUT_DIR OUTPUT_DIR [YYYY-MM-DD] [PREVIOUS_MANIFEST]",
        )?);
    let output = PathBuf::from(args.next().ok_or("Missing output directory")?);
    let date = args
        .next()
        .map(|date| NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(error))
        .transpose()?
        .unwrap_or_else(|| Utc::now().date_naive());
    let previous = args.next().map(fs::read).transpose().map_err(error)?;
    if args.next().is_some() {
        return Err("Unexpected CLI argument".into());
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("Missing repo root")?;
    let en = inputs.join("gtfs.zip");
    let tc = inputs.join("gtfs-tc.zip");
    let mut built = build_gtfs(
        File::open(&en).map_err(error)?,
        Some(File::open(&tc).map_err(error)?),
        date,
        60,
    )?;
    let mut fares = gtfs_fares(File::open(&en).map_err(error)?, &built, date)?;
    add_rail(&mut built, &repo.join("data"), &inputs, &mut fares)?;
    let curated_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/fares/interchange.json");
    let curated: FareRules = FareRules::from_json(&fs::read(&curated_path).map_err(error)?)?;
    fares.interchange_rules = curated.interchange_rules;
    fares.rail_merge = curated.rail_merge;
    fares.concession_caps = curated.concession_caps;
    let mut sources = BTreeMap::new();
    for path in [
        &en,
        &tc,
        &inputs.join("mtr_fares.csv"),
        &inputs.join("lr_fares.csv"),
        &curated_path,
        &repo.join("data/mtr_lines_and_stations.csv"),
        &repo.join("data/light_rail_routes_and_stops.csv"),
        &repo.join("data/mtr_station_coords.csv"),
        &repo.join("data/lrt_stop_coords.csv"),
    ] {
        let bytes = fs::read(path).map_err(error)?;
        sources.insert(
            path.file_name()
                .ok_or("Missing source filename")?
                .to_string_lossy()
                .into_owned(),
            Sha256::digest(bytes).into(),
        );
    }
    let pack = TransitPack::new(
        date,
        built.network,
        built.segments,
        built.headways,
        built.calendar,
        sources,
    )?;
    let bytes = pack.encode()?;
    let pack = TransitPack::from_bytes(&bytes)?;
    let counts = Counts {
        stops: pack.network().stops.len(),
        patterns: pack.network().routes.len(),
        visits: pack
            .network()
            .routes
            .iter()
            .map(|pattern| pattern.stop_ids.len())
            .sum(),
    };
    if let Some(previous) = previous {
        let previous: Manifest = serde_json::from_slice(&previous).map_err(error)?;
        for (name, old, new) in [
            ("stops", previous.counts.stops, counts.stops),
            ("patterns", previous.counts.patterns, counts.patterns),
            ("visits", previous.counts.visits, counts.visits),
        ] {
            if old == 0
                || new as u128 * 100 < old as u128 * 90
                || new as u128 * 100 > old as u128 * 110
            {
                return Err(format!("{name} changed beyond +/-10%: {old} -> {new}"));
            }
        }
    }
    validate_rail(&pack)?;
    let fare_bytes = serde_json::to_vec(&fares).map_err(error)?;
    let fares = FareRules::from_json(&fare_bytes)?;
    for fare in &fares.section_fares {
        if !pack.network().routes.iter().any(|pattern| {
            pattern.operator == fare.operator
                && pattern.route == fare.route
                && pattern.variant == fare.variant
        }) {
            return Err("Fare variant does not match pack".into());
        }
    }
    let graph = JourneyGraph::build(pack.to_network())?;
    let context = FareContext {
        passenger: Passenger::Adult,
        payment: Payment::Octopus,
    };
    for (from, to) in [("CEN", "SHT"), ("MOK", "CAB"), ("TST", "TUM")] {
        let find = |id| {
            pack.network()
                .stops
                .iter()
                .find(|stop| stop.operator == Operator::Mtr && stop.id == id)
                .ok_or_else(|| format!("Missing golden station {id}"))
        };
        let (origin, destination) = (find(from)?, find(to)?);
        let options = graph.plan_with_fares(
            origin.coordinates,
            destination.coordinates,
            &fares,
            &context,
            pack.network(),
        );
        let fastest = options.fastest.ok_or("Golden journey not found")?;
        let cheapest = options
            .cheapest
            .ok_or("Golden journey has no complete fare")?;
        if !fastest.fare.complete || !(5.0..=180.0).contains(&fastest.itinerary.estimated_minutes) {
            return Err(format!(
                "Invalid golden journey {from}->{to}: minutes={} complete={}",
                fastest.itinerary.estimated_minutes, fastest.fare.complete
            ));
        }
        println!(
            "Golden {from}->{to}: fastest {:.1} min HK${:.2}; cheapest {:.1} min HK${:.2}",
            fastest.itinerary.estimated_minutes,
            fastest.fare.total_cents as f64 / 100.0,
            cheapest.itinerary.estimated_minutes,
            cheapest.fare.total_cents as f64 / 100.0
        );
    }
    println!(
        "Counts: stops={} patterns={} visits={} headways={} rail_fares={} section_tables={}",
        counts.stops,
        counts.patterns,
        counts.visits,
        pack.headways().len(),
        fares.rail_fares.len(),
        fares.section_fares.len()
    );
    let manifest = Manifest {
        version: format!("transit-{date}"),
        schema_version: SCHEMA_VERSION,
        sha256: hash(&bytes),
        size: bytes.len() as u64,
        min_app_schema: SCHEMA_VERSION,
        fare_rules: FileInfo {
            version: fares.version.clone(),
            sha256: hash(&fare_bytes),
            size: fare_bytes.len() as u64,
        },
        counts,
    };
    fs::create_dir_all(&output).map_err(error)?;
    for name in ["transit.pack.sig", "fares.json.sig", "manifest.json.sig"] {
        let path = output.join(name);
        if path.exists() {
            fs::remove_file(path).map_err(error)?;
        }
    }
    compress(&output.join("transit.pack"), &bytes)?;
    compress(&output.join("fares.json"), &fare_bytes)?;
    fs::write(
        output.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).map_err(error)?,
    )
    .map_err(error)?;
    if let Some(seed) = std::env::var_os("TRANSIT_PACK_SIGNING_KEY") {
        let seed = seed.to_str().ok_or("Signing key must be UTF-8 hex")?;
        if seed.len() != 64 || !seed.is_ascii() {
            return Err("Signing key must be 32 bytes encoded as 64 hex characters".into());
        }
        let mut bytes_key = [0; 32];
        for (i, byte) in bytes_key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&seed[i * 2..i * 2 + 2], 16)
                .map_err(|_| "Invalid signing key encoding")?;
        }
        let key = SigningKey::from_bytes(&bytes_key);
        for (name, data) in [
            ("transit.pack", bytes.as_slice()),
            ("fares.json", fare_bytes.as_slice()),
            (
                "manifest.json",
                fs::read(output.join("manifest.json"))
                    .map_err(error)?
                    .as_slice(),
            ),
        ] {
            fs::write(
                output.join(format!("{name}.sig")),
                key.sign(data).to_bytes(),
            )
            .map_err(error)?;
        }
        println!("Signed pack, fare rules, and manifest");
    } else {
        println!("No signing key: validation/artifacts only, not releasable");
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Pack build failed: {error}");
        std::process::exit(1);
    }
}
