//! Run with `cargo bench --bench latency`. Durations include dropping each result.
use eew_parser::{EventTracker, encode_xml_as_telegram, parse_auto};
use std::{hint::black_box, time::Instant};

const SMALL: &[u8] = include_bytes!("../tests/fixtures/official/100gal-first.xml");
const LARGE: &[u8] = include_bytes!("../tests/fixtures/official/noto-last.xml");
const REGIONS: &[u8] = include_bytes!("../tests/fixtures/synthetic/20261016123810/17-report.xml");

fn measure<T>(name: &str, bytes: &[u8], batch: u32, mut operation: impl FnMut(&[u8]) -> T) {
    let samples = if cfg!(debug_assertions) { 100 } else { 10_000 };
    let mut run = || {
        for _ in 0..batch {
            drop(black_box(operation(black_box(bytes))));
        }
    };
    for _ in 0..samples / 20 {
        run();
    }
    let mut ns = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        run();
        ns.push(start.elapsed().as_nanos() / u128::from(batch));
    }
    ns.sort_unstable();
    println!(
        "{name},{},{},{},{}",
        bytes.len(),
        ns[samples / 2],
        ns[samples * 95 / 100],
        ns[samples * 99 / 100]
    );
}

fn main() {
    println!("case,bytes,p50_ns,p95_ns,p99_ns");
    for (name, bytes) in [
        ("large_xml", LARGE),
        (
            "short_telegram",
            include_bytes!("../tests/fixtures/expected/official_noto_first.telegram").as_slice(),
        ),
        (
            "cancel_telegram",
            include_bytes!("../tests/fixtures/observed/cancellation.telegram"),
        ),
        ("noto_telegram", include_bytes!("../data.txt")),
        (
            "warning_telegram",
            include_bytes!("../tests/fixtures/official_telegram/manual-47.telegram"),
        ),
        ("small_xml", SMALL),
        ("105_regions_xml", REGIONS),
    ] {
        measure(name, bytes, 1, |b| parse_auto(b).unwrap());
    }
    for (name, bytes) in [("105_regions_xml_json", REGIONS), ("large_xml_json", LARGE)] {
        measure(name, bytes, 1, |b| {
            serde_json::to_vec(&parse_auto(b).unwrap()).unwrap()
        });
    }
    for (name, bytes) in [
        ("encode_small_xml", SMALL),
        ("encode_large_xml", LARGE),
        (
            "encode_ordinary_xml",
            include_bytes!("../tests/fixtures/production_20261106/20261106193937-11.xml"),
        ),
    ] {
        measure(name, bytes, 1, |b| encode_xml_as_telegram(b).unwrap());
    }
    let mut tracker = EventTracker::new();
    let report = parse_auto(REGIONS).unwrap();
    tracker.observe(&report);
    // A single lookup can take less than one clock tick. Report the
    // per-operation time of each batch for this case.
    measure("duplicate_105_regions", REGIONS, 16, |_| {
        tracker.observe(black_box(&report))
    });
}
