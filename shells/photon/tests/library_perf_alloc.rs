//! Allocation measurements for search keystrokes on the 2,000-title `fake-quasar` catalogue.
//!
//! Kept in its own integration-test binary so the counting `#[global_allocator]` never affects
//! any other test or timing benchmark.
//!
//! Run with:
//! ```sh
//! cargo test --profile dev-app --test library_perf_alloc -- --ignored --nocapture
//! ```

#![allow(clippy::print_stdout)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use fake_quasar::catalogue::{Catalogue, CatalogueSpec, DEFAULT_SEED};
use photon::model::library::{self, Choices, Extras, ExtrasMap, Play, SortMode, Title};
use quasar_client_core::player::LibraryItemKind;
use uuid::Uuid;

struct CountingAlloc;

static TRACKING: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (usize, usize, R) {
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    ALLOC_BYTES.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);
    let out = f();
    TRACKING.store(false, Ordering::SeqCst);
    let count = ALLOC_COUNT.load(Ordering::SeqCst);
    let bytes = ALLOC_BYTES.load(Ordering::SeqCst);
    (count, bytes, out)
}

fn catalogue_2000() -> (Vec<Title>, ExtrasMap) {
    let cat = Catalogue::generate(CatalogueSpec {
        apps: 2000,
        seed: DEFAULT_SEED,
        real: false,
    });
    let played: HashMap<Uuid, Play> = cat
        .play_history
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|v| {
                    let app_id = Uuid::parse_str(v["app_id"].as_str().unwrap()).unwrap();
                    let last_played_ms = v["last_played_at"]
                        .as_str()
                        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                        .map_or(0, |dt| dt.timestamp_millis());
                    let total_seconds = v["total_seconds"].as_u64().unwrap_or(600);
                    (
                        app_id,
                        Play {
                            last_played_ms,
                            total_seconds,
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let mut titles = Vec::with_capacity(cat.items.len());
    let mut extras = ExtrasMap::with_capacity(cat.items.len());
    for v in &cat.items {
        let id = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
        let kind = match v["kind"].as_str().unwrap_or("game") {
            "desktop" => LibraryItemKind::Desktop,
            "launcher" => LibraryItemKind::Launcher,
            _ => LibraryItemKind::Game,
        };
        let added_at_ms = v["added_at"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis());
        let genres = v["genres"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|g| g.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        titles.push(Title {
            id,
            name: v["name"].as_str().unwrap_or_default().to_owned(),
            description: v["description"].as_str().unwrap_or_default().to_owned(),
            kind,
            favourite: v["favourite"].as_bool().unwrap_or(false),
            external_source: v["external_source"].as_str().unwrap_or_default().to_owned(),
            parent_app_id: v["parent_app_id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok()),
        });
        extras.insert(
            id,
            Extras {
                genres,
                added_at_ms,
                play: played.get(&id).copied(),
            },
        );
    }
    (titles, extras)
}

/// Fixed 12-keystroke sequence covering single-letter, multi-letter prefix, full word,
/// multi-word, 1-edit typo, and 2-edit typo queries on the 2,000-title catalogue.
const KEYSTROKES: &[&str] = &[
    "s",
    "st",
    "sto",
    "stor",
    "storm",
    "storm ",
    "storm v",
    "storm va",
    "chron",
    "chroni",
    "crhonicle",
    "latern",
];

#[test]
#[ignore = "perf measurement: run with --profile dev-app --test library_perf_alloc -- --ignored --nocapture"]
fn measure_search_allocations_2000_titles() {
    let (titles, extras) = catalogue_2000();
    let title_refs: Vec<&library::Title> = titles.iter().collect();

    println!(
        "=== Search allocations per keystroke (2,000-title fake-quasar catalogue, seed={DEFAULT_SEED}) ==="
    );
    let mut rank_total_allocs = 0usize;
    let mut rank_total_bytes = 0usize;
    for &query in KEYSTROKES {
        let (allocs, bytes, hits) = measure_allocs(|| {
            library::rank(&title_refs, query, library::recency_of(Some(&extras)))
        });
        rank_total_allocs += allocs;
        rank_total_bytes += bytes;
        println!(
            "  rank({query:<12?}): {:>7} allocs, {:>9} bytes ({} hits)",
            allocs,
            bytes,
            hits.len()
        );
    }
    let n = KEYSTROKES.len();
    println!(
        "RANK_AVG_ALLOCS_PER_KEYSTROKE={:.1}  RANK_AVG_BYTES_PER_KEYSTROKE={:.0}",
        rank_total_allocs as f64 / n as f64,
        rank_total_bytes as f64 / n as f64,
    );

    let mut org_total_allocs = 0usize;
    let mut org_total_bytes = 0usize;
    for &query in KEYSTROKES {
        let choices = Choices {
            query: query.to_owned(),
            sort: SortMode::Az,
            genre: None,
            kind: library::KindFilter::All,
        };
        let (allocs, bytes, organised) =
            measure_allocs(|| library::organise(&titles, Some(&extras), &choices, false));
        org_total_allocs += allocs;
        org_total_bytes += bytes;
        println!(
            "  organise({query:<12?}): {:>7} allocs, {:>9} bytes ({} titles, {} genres)",
            allocs,
            bytes,
            organised.titles.len(),
            organised.genres.len()
        );
    }
    println!(
        "ORGANISE_AVG_ALLOCS_PER_KEYSTROKE={:.1}  ORGANISE_AVG_BYTES_PER_KEYSTROKE={:.0}",
        org_total_allocs as f64 / n as f64,
        org_total_bytes as f64 / n as f64,
    );
}
