//! The artwork cache over a fake transport: hit and miss, coalescing, eviction (memory and disk),
//! atomic private writes, width choice and the 404 rule.

use super::*;
use crate::control::{ApiError, HttpResponse, TransportError};
use std::sync::atomic::AtomicUsize;

const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn asset(hash: &str, ext: &str) -> ArtAsset {
    ArtAsset::parse(&format!("/v1/artwork/{hash}.{ext}")).expect("a local asset")
}

fn key(hash: &str, width: u32) -> ArtKey {
    ArtKey::new(asset(hash, "png"), width)
}

/// A `w`×`h` PNG.
fn png(w: u32, h: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("encode");
    bytes
}

type Answer = dyn Fn(&str) -> Result<HttpResponse, ApiError> + Send + Sync;

/// Answers every request from `answer`, counting them; holds each until the gate opens.
struct Fake {
    answer: Box<Answer>,
    requests: Mutex<Vec<HttpRequest>>,
    calls: AtomicUsize,
    gate: Mutex<bool>,
    opened: Condvar,
}

impl Fake {
    fn new(
        answer: impl Fn(&str) -> Result<HttpResponse, ApiError> + Send + Sync + 'static,
    ) -> Arc<Fake> {
        Arc::new(Fake {
            answer: Box::new(answer),
            requests: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
            gate: Mutex::new(true),
            opened: Condvar::new(),
        })
    }

    fn serving_png() -> Arc<Fake> {
        Fake::new(|_| Ok(HttpResponse::new(200, png(4, 6))))
    }

    fn close(&self) {
        *self.gate.lock().unwrap() = false;
    }

    fn open(&self) {
        *self.gate.lock().unwrap() = true;
        self.opened.notify_all();
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl HttpTransport for Fake {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let path = request.path.clone();
        self.requests.lock().unwrap().push(request);
        let mut open = self.gate.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
        drop(open);
        (self.answer)(&path)
    }
    fn exchange(&self, request: crate::control::HttpRequest) -> crate::control::exchange::Exchange {
        crate::control::exchange::Exchange::from_executed(self.execute(request))
    }
}

fn config(dir: Option<PathBuf>) -> ArtworkConfig {
    ArtworkConfig {
        workers: 2,
        ..ArtworkConfig::new(dir)
    }
}

fn cache(fake: &Arc<Fake>, dir: Option<PathBuf>) -> ArtworkCache<Decoded> {
    ArtworkCache::new(
        Arc::clone(fake) as Arc<dyn HttpTransport + Send + Sync>,
        config(dir),
        |decoded| decoded,
    )
}

/// Ask until the key is not pending (at most 5 s).
fn settle(cache: &ArtworkCache<Decoded>, key: &ArtKey) -> Lookup<Decoded> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match cache.get(key) {
            Lookup::Pending if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            other => return other,
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "quasar-artwork-{name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn only_local_artwork_paths_are_assets() {
    assert!(ArtAsset::parse(&format!("/v1/artwork/{HASH_A}.jpg")).is_some());
    assert!(ArtAsset::parse(&format!("/v1/artwork/{HASH_A}.webp")).is_some());
    for bad in [
        format!("/v1/artwork/{HASH_A}.gif"),
        format!("/v1/artwork/{}.png", HASH_A.to_uppercase()),
        format!("/v1/artwork/{}.png", &HASH_A[1..]),
        format!("/v1/artwork/{HASH_A}.png?w=320"),
        format!("https://cdn.example/v1/artwork/{HASH_A}.png"),
        format!("/v1/artwork/../{HASH_A}.png"),
        format!("/v1/artwork/{HASH_A}.png/x"),
        String::new(),
    ] {
        assert_eq!(ArtAsset::parse(&bad), None, "{bad}");
    }
    let key = key(HASH_A, 300);
    assert_eq!(key.path(), format!("/v1/artwork/{HASH_A}.png?w=320"));
    assert_eq!(key.file_name(), format!("{HASH_A}-w320.png"));
}

#[test]
fn the_width_is_the_slot_backing_size_rounded_up_to_the_served_set() {
    assert_eq!(width_for(26.0, 1.0), 96);
    assert_eq!(width_for(48.0, 2.0), 96);
    assert_eq!(width_for(64.0, 2.0), 320);
    assert_eq!(width_for(160.0, 2.0), 320);
    assert_eq!(width_for(170.0, 2.0), 480);
    assert_eq!(width_for(240.0, 2.0), 480);
    assert_eq!(width_for(176.0, 3.0), 560);
    assert_eq!(width_for(1000.0, 2.0), 560);
    assert_eq!(width_for(0.0, 2.0), 96);
    assert_eq!(width_for(f32::INFINITY, 2.0), 560);
    assert_eq!(round_width(97), 320);
    assert_eq!(round_width(560), 560);
}

#[test]
fn a_tile_shows_the_cover_else_the_hero_and_a_hero_the_other_way() {
    let cover = format!("/v1/artwork/{HASH_A}.png");
    let hero = format!("/v1/artwork/{HASH_B}.jpg");
    assert_eq!(
        tile_art(Some(&cover), Some(&hero)),
        Some(asset(HASH_A, "png"))
    );
    assert_eq!(tile_art(None, Some(&hero)), Some(asset(HASH_B, "jpg")));
    assert_eq!(tile_art(Some(""), Some(&hero)), Some(asset(HASH_B, "jpg")));
    assert_eq!(
        hero_art(Some(&cover), Some(&hero)),
        Some(asset(HASH_B, "jpg"))
    );
    assert_eq!(hero_art(Some(&cover), None), Some(asset(HASH_A, "png")));
    assert_eq!(logo_art(Some(&cover)), Some(asset(HASH_A, "png")));
    assert_eq!(logo_art(Some("")), None);
    assert_eq!(logo_art(Some("https://cdn.example/logo.png")), None);
    assert_eq!(logo_art(None), None);
    assert_eq!(tile_art(None, None), None);
    // A cover the operator pointed elsewhere is the server's choice for this frame: not fetched,
    // and not swapped for the other crop.
    assert_eq!(
        tile_art(Some("https://cdn.example/a.png"), Some(&hero)),
        None
    );
}

#[test]
fn the_accent_is_computed_at_decode_and_kept_with_the_image() {
    let orange = |w: u32, h: u32| {
        let image = image::RgbaImage::from_pixel(w, h, image::Rgba([230, 120, 30, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode");
        bytes
    };
    let fake = Fake::new(move |_| Ok(HttpResponse::new(200, orange(8, 12))));
    let cache = cache(&fake, None);
    let colourful = key(HASH_A, 320);
    assert_eq!(
        cache.accent(&colourful),
        None,
        "nothing before the image is held"
    );
    assert!(matches!(settle(&cache, &colourful), Lookup::Ready { .. }));
    let accent = cache
        .accent(&colourful)
        .expect("an orange image has an accent");
    assert!((accent.hue - 55.0).abs() < 8.0, "{accent:?}");
    // Asked at another slot (a resize) before that size is held: the same asset's accent.
    assert_eq!(cache.accent(&key(HASH_A, 640)), Some(accent));
    assert_eq!(
        cache.accent(&key(HASH_B, 320)),
        None,
        "another asset has its own"
    );
    // A dark, grey image has none: the shell's brand fallback applies.
    let dull = Fake::serving_png();
    let dull_cache = super::tests::cache(&dull, None);
    let dark = key(HASH_A, 320);
    assert!(matches!(settle(&dull_cache, &dark), Lookup::Ready { .. }));
    assert_eq!(dull_cache.accent(&dark), None);
}

#[test]
fn a_miss_fetches_unauthenticated_and_the_next_lookup_is_a_memory_hit() {
    let fake = Fake::serving_png();
    let cache = cache(&fake, None);
    let key = key(HASH_A, 320);
    assert!(matches!(cache.get(&key), Lookup::Pending));
    let Lookup::Ready { image, origin } = settle(&cache, &key) else {
        panic!("not ready");
    };
    assert_eq!(origin, Origin::Network);
    assert_eq!((image.width, image.height), (4, 6));
    assert!(matches!(
        cache.get(&key),
        Lookup::Ready {
            origin: Origin::Network,
            ..
        }
    ));
    assert_eq!(fake.calls(), 1);
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests[0].path, format!("/v1/artwork/{HASH_A}.png?w=320"));
    assert!(requests[0]
        .headers
        .iter()
        .all(|(name, _)| !name.eq_ignore_ascii_case("authorization")));
    let stats = cache.stats();
    assert_eq!(stats.fetched, 1);
    assert!(stats.memory_hits >= 1);
}

#[test]
fn a_second_cache_over_the_same_directory_is_a_disk_hit_with_no_request() {
    let dir = temp_dir("disk-hit");
    let key = key(HASH_A, 480);
    let fake = Fake::serving_png();
    {
        let first = cache(&fake, Some(dir.clone()));
        assert!(matches!(
            settle(&first, &key),
            Lookup::Ready {
                origin: Origin::Network,
                ..
            }
        ));
    }
    let offline = Fake::new(|_| Err(ApiError::Transport(TransportError::words_only("offline"))));
    let second = cache(&offline, Some(dir.clone()));
    assert!(matches!(
        settle(&second, &key),
        Lookup::Ready {
            origin: Origin::Disk,
            ..
        }
    ));
    assert_eq!(offline.calls(), 0);
    assert_eq!(second.stats().disk_hits, 1);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn many_callers_asking_for_one_key_make_one_request() {
    let fake = Fake::serving_png();
    fake.close();
    let cache = cache(&fake, None);
    let key = key(HASH_A, 320);
    for _ in 0..20 {
        assert!(matches!(cache.get(&key), Lookup::Pending));
    }
    cache.prefetch([key.clone(), key.clone()]);
    // Let the worker reach the transport and block there.
    let deadline = Instant::now() + Duration::from_secs(5);
    while fake.calls() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..20 {
        assert!(matches!(cache.get(&key), Lookup::Pending));
    }
    assert_eq!(cache.pending(), 1);
    fake.open();
    assert!(matches!(settle(&cache, &key), Lookup::Ready { .. }));
    assert_eq!(fake.calls(), 1);
}

#[test]
fn visible_requests_go_before_prefetched_ones() {
    let fake = Fake::serving_png();
    fake.close();
    let cache = ArtworkCache::new(
        Arc::clone(&fake) as Arc<dyn HttpTransport + Send + Sync>,
        ArtworkConfig {
            workers: 1,
            ..ArtworkConfig::new(None)
        },
        |decoded| decoded,
    );
    let blocker = key(HASH_A, 96);
    assert!(matches!(cache.get(&blocker), Lookup::Pending));
    let deadline = Instant::now() + Duration::from_secs(5);
    while fake.calls() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    let later = key(HASH_B, 96);
    let visible = key(HASH_B, 320);
    cache.prefetch([later.clone()]);
    assert!(matches!(cache.get(&visible), Lookup::Pending));
    fake.open();
    settle(&cache, &later);
    settle(&cache, &visible);
    let order: Vec<String> = fake
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.path.clone())
        .collect();
    assert_eq!(order, vec![blocker.path(), visible.path(), later.path()]);
}

#[test]
fn a_404_is_no_art_for_good_and_a_network_failure_is_retried_later() {
    let fake = Fake::new(|path| {
        if path.contains(HASH_A) {
            Ok(HttpResponse::new(404, Vec::new()))
        } else {
            Err(ApiError::Transport(TransportError::words_only(
                "connection refused",
            )))
        }
    });
    let cache = cache(&fake, None);
    let missing = key(HASH_A, 320);
    assert!(matches!(settle(&cache, &missing), Lookup::Missing));
    assert!(matches!(cache.get(&missing), Lookup::Missing));
    cache.prefetch([missing.clone()]);
    let failing = key(HASH_B, 320);
    assert!(matches!(settle(&cache, &failing), Lookup::Failed { .. }));
    // Within the backoff: not asked again.
    let Lookup::Failed { retry_at } = cache.get(&failing) else {
        panic!("not failed");
    };
    // The first backoff is 5 s.
    assert!(retry_at > Instant::now() + Duration::from_secs(4));
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(fake.calls(), 2);
    // Past it, the next lookup queues it again.
    {
        let mut state = cache.shared.lock();
        state.status.insert(
            failing.clone(),
            Status::Failed {
                until: Instant::now(),
            },
        );
    }
    assert!(matches!(cache.get(&failing), Lookup::Pending));
    assert!(matches!(settle(&cache, &failing), Lookup::Failed { .. }));
    assert_eq!(fake.calls(), 3);
    let stats = cache.stats();
    assert_eq!((stats.missing, stats.failed), (1, 2));
    // The backoff doubled.
    let state = cache.shared.lock();
    assert_eq!(state.backoff.get(&failing), Some(&(FIRST_RETRY * 2)));
}

#[test]
fn a_body_that_is_not_an_image_is_no_art_and_is_not_kept() {
    let dir = temp_dir("not-image");
    let fake = Fake::new(|_| Ok(HttpResponse::new(200, b"<html>".to_vec())));
    let cache = cache(&fake, Some(dir.clone()));
    let key = key(HASH_A, 320);
    assert!(matches!(settle(&cache, &key), Lookup::Missing));
    assert!(!dir.join(key.file_name()).exists());
    // Fetched twice (a body cut short gets a second chance) before it counts as no art.
    assert_eq!(fake.calls(), 2);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_5xx_is_retried_not_remembered_as_missing() {
    let fake = Fake::new(|_| Ok(HttpResponse::new(503, Vec::new())));
    let cache = cache(&fake, None);
    assert!(matches!(
        settle(&cache, &key(HASH_A, 96)),
        Lookup::Failed { .. }
    ));
}

#[test]
fn memory_keeps_the_most_recently_used_images_within_its_cap() {
    // Each decoded 4×6 image is 96 bytes; room for two.
    let fake = Fake::serving_png();
    let cache = ArtworkCache::new(
        Arc::clone(&fake) as Arc<dyn HttpTransport + Send + Sync>,
        ArtworkConfig {
            memory_cap_bytes: 200,
            workers: 1,
            ..ArtworkConfig::new(None)
        },
        |decoded| decoded,
    );
    let (a, b, c) = (key(HASH_A, 96), key(HASH_A, 320), key(HASH_A, 480));
    settle(&cache, &a);
    settle(&cache, &b);
    // `a` used again: `b` is now the least recently used.
    assert!(matches!(cache.get(&a), Lookup::Ready { .. }));
    settle(&cache, &c);
    assert_eq!(cache.memory_bytes(), 192);
    assert!(matches!(cache.get(&a), Lookup::Ready { .. }));
    assert!(matches!(cache.get(&c), Lookup::Ready { .. }));
    // `b` was evicted: asking again fetches it again.
    assert!(matches!(cache.get(&b), Lookup::Pending));
    settle(&cache, &b);
    assert_eq!(fake.calls(), 4);
}

#[test]
fn the_disk_keeps_the_most_recently_used_files_within_its_cap() {
    let dir = temp_dir("disk-evict");
    let size = png(4, 6).len() as u64;
    let fake = Fake::serving_png();
    let cache = ArtworkCache::new(
        Arc::clone(&fake) as Arc<dyn HttpTransport + Send + Sync>,
        ArtworkConfig {
            disk_cap_bytes: size * 2,
            workers: 1,
            ..ArtworkConfig::new(Some(dir.clone()))
        },
        |decoded| decoded,
    );
    let keys = [key(HASH_A, 96), key(HASH_A, 320), key(HASH_A, 480)];
    for key in &keys {
        settle(&cache, key);
        // Distinct modification times, so the order is the order of use.
        std::thread::sleep(Duration::from_millis(15));
    }
    let names: Vec<bool> = keys
        .iter()
        .map(|key| dir.join(key.file_name()).exists())
        .collect();
    assert_eq!(names, vec![false, true, true]);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn files_are_written_whole_and_private_and_leftovers_are_cleared() {
    let dir = temp_dir("atomic");
    create_private_dir(&dir).unwrap();
    // A temporary file a killed run left behind.
    let stale = dir.join(format!(".{HASH_B}-w96.png.1-0.tmp"));
    fs::write(&stale, b"partial").unwrap();
    let fake = Fake::serving_png();
    let cache = cache(&fake, Some(dir.clone()));
    let key = key(HASH_A, 320);
    settle(&cache, &key);
    let path = dir.join(key.file_name());
    assert_eq!(fs::read(&path).unwrap(), png(4, 6));
    assert!(!stale.exists(), "a stale temporary file is removed");
    let leftovers: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
    // Writing the same name again replaces it whole.
    write_atomically(&dir, &key.file_name(), b"second").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"second");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_damaged_disk_copy_is_fetched_again() {
    let dir = temp_dir("damaged");
    create_private_dir(&dir).unwrap();
    let key = key(HASH_A, 320);
    fs::write(dir.join(key.file_name()), b"not a png").unwrap();
    let fake = Fake::serving_png();
    let cache = cache(&fake, Some(dir.clone()));
    assert!(matches!(
        settle(&cache, &key),
        Lookup::Ready {
            origin: Origin::Network,
            ..
        }
    ));
    assert_eq!(fs::read(dir.join(key.file_name())).unwrap(), png(4, 6));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_large_image_is_scaled_down_to_cover_the_slot_box() {
    // A wide hero standing in for a 96 px tile: covers 96×144, aspect kept.
    let decoded = decode(&png(960, 300), 96).unwrap();
    assert_eq!(decoded.height, 144);
    assert_eq!(decoded.width, 461);
    assert_eq!(decoded.rgba.len() as u64, decoded.bytes());
    // Smaller than the box: as it is.
    let small = decode(&png(40, 60), 320).unwrap();
    assert_eq!((small.width, small.height), (40, 60));
    assert!(decode(b"GIF89a", 96).is_err());
}

#[test]
fn dropping_the_cache_stops_its_workers() {
    let fake = Fake::serving_png();
    let cache = cache(&fake, None);
    let shared = Arc::downgrade(&cache.shared);
    drop(cache);
    let deadline = Instant::now() + Duration::from_secs(5);
    while shared.upgrade().is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        shared.upgrade().is_none(),
        "the workers still hold the cache"
    );
}

#[test]
fn only_400_404_and_410_are_no_art_and_every_other_status_is_retried() {
    for status in [400u16, 404, 410] {
        let fake = Fake::new(move |_| Ok(HttpResponse::new(status, Vec::new())));
        let cache = cache(&fake, None);
        assert!(
            matches!(settle(&cache, &key(HASH_A, 96)), Lookup::Missing),
            "{status}"
        );
    }
    for status in [401u16, 403, 408, 409, 429, 500, 502, 503] {
        let fake = Fake::new(move |_| Ok(HttpResponse::new(status, Vec::new())));
        let cache = cache(&fake, None);
        assert!(
            matches!(settle(&cache, &key(HASH_A, 96)), Lookup::Failed { .. }),
            "{status}"
        );
    }
}

#[test]
fn a_429_or_503_waits_for_the_servers_retry_after() {
    for status in [429u16, 503] {
        let fake = Fake::new(move |_| {
            let mut response = HttpResponse::new(status, Vec::new());
            response.headers = vec![("Retry-After".into(), "120".into())];
            Ok(response)
        });
        let cache = cache(&fake, None);
        let Lookup::Failed { retry_at } = settle(&cache, &key(HASH_A, 96)) else {
            panic!("{status}: not failed");
        };
        let wait = retry_at.saturating_duration_since(Instant::now());
        assert!(wait > Duration::from_secs(100), "{status}: {wait:?}");
    }
    // Elsewhere the header is not the server's backoff to set: the client's own applies.
    let fake = Fake::new(|_| {
        let mut response = HttpResponse::new(500, Vec::new());
        response.headers = vec![("Retry-After".into(), "120".into())];
        Ok(response)
    });
    let cache = cache(&fake, None);
    let Lookup::Failed { retry_at } = settle(&cache, &key(HASH_A, 96)) else {
        panic!("not failed");
    };
    assert!(retry_at.saturating_duration_since(Instant::now()) <= FIRST_RETRY);
}

fn panicking_decoder(_: &[u8], _: u32) -> Result<Decoded, String> {
    panic!("a decoder bug");
}

#[test]
fn a_panicking_decoder_is_no_art_and_the_worker_goes_on() {
    let fake = Fake::serving_png();
    let cache = ArtworkCache::with_decoder(
        Arc::clone(&fake) as Arc<dyn HttpTransport + Send + Sync>,
        ArtworkConfig {
            workers: 1,
            ..ArtworkConfig::new(None)
        },
        panicking_decoder,
        |decoded| decoded,
    );
    let (a, b) = (key(HASH_A, 96), key(HASH_B, 96));
    assert!(matches!(settle(&cache, &a), Lookup::Missing));
    assert_eq!(cache.pending(), 0, "nothing left in flight");
    // The one worker survived and serves the next key.
    assert!(matches!(settle(&cache, &b), Lookup::Missing));
    assert_eq!(cache.stats().missing, 2);
}

/// A PNG whose header declares `w`×`h` and which carries no pixels.
fn png_header(w: u32, h: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let mut chunk = b"IHDR".to_vec();
    chunk.extend_from_slice(&w.to_be_bytes());
    chunk.extend_from_slice(&h.to_be_bytes());
    chunk.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(&chunk);
    png.extend_from_slice(&crc32(&chunk).to_be_bytes());
    // An empty IDAT: the header is complete, the pixels are not there.
    png.extend_from_slice(&0u32.to_be_bytes());
    png.extend_from_slice(b"IDAT");
    png.extend_from_slice(&crc32(b"IDAT").to_be_bytes());
    png
}

#[test]
fn an_image_bomb_is_refused_from_its_header() {
    // 8000×8000 is within the per-side limit but 64 MP; 100000 wide is past it.
    for (w, h) in [(8000, 8000), (100_000, 10), (5000, 4000)] {
        let error = decode(&png_header(w, h), 96).unwrap_err();
        assert!(error.contains("not artwork"), "{w}×{h}: {error}");
    }
    // A sane size passes the header check (and then fails on the missing pixels).
    let error = decode(&png_header(320, 480), 96).unwrap_err();
    assert!(!error.contains("not artwork"), "{error}");
    let fake = Fake::new(|_| Ok(HttpResponse::new(200, png_header(8000, 8000))));
    let cache = cache(&fake, None);
    assert!(matches!(settle(&cache, &key(HASH_A, 96)), Lookup::Missing));
}

#[test]
fn the_image_is_decoded_down_to_the_slot_not_the_served_width() {
    let fake = Fake::new(|_| Ok(HttpResponse::new(200, png(320, 480))));
    let cache = cache(&fake, None);
    // A 128 px slot (64 pt at 2x) fetches w=320 and keeps a 128×192 image.
    let key = key(HASH_A, 128);
    assert_eq!(key.width, 320);
    assert!(key.path().ends_with("?w=320"));
    let Lookup::Ready { image, .. } = settle(&cache, &key) else {
        panic!("not ready");
    };
    assert_eq!((image.width, image.height), (128, 192));
    assert_eq!(cache.memory_bytes(), 128 * 192 * 4);
}

/// A library far larger than memory holds, scrolled to one place: the visible rows (and the
/// prefetch behind them) load once, and then nothing moves. Asking for every row instead would
/// evict and reload forever, and the UI's redraw loop would never settle.
#[test]
fn a_library_larger_than_memory_settles_when_only_visible_rows_are_asked() {
    let fake = Fake::serving_png();
    // Each decoded image is 96 bytes; room for 40 of a 200-row library.
    let cache = ArtworkCache::new(
        Arc::clone(&fake) as Arc<dyn HttpTransport + Send + Sync>,
        ArtworkConfig {
            memory_cap_bytes: 96 * 40,
            workers: 2,
            ..ArtworkConfig::new(None)
        },
        |decoded| decoded,
    );
    let asset = |n: usize| ArtAsset::parse(&format!("/v1/artwork/{n:064x}.png")).unwrap();
    let rows: Vec<(f32, f32)> = (0..200)
        .map(|n| (n as f32 * 100.0, n as f32 * 100.0 + 96.0))
        .collect();
    // Scrolled to row 50 with a 600 pt viewport.
    let (visible, prefetch) = rows_wanted(&rows, (5000.0, 5600.0), rows.len(), 4);
    assert!(visible.len() + prefetch.len() < 40);
    let frame = || {
        let mut pending = 0;
        for n in visible.clone() {
            if matches!(cache.get(&ArtKey::new(asset(n), 96)), Lookup::Pending) {
                pending += 1;
            }
        }
        cache.prefetch(prefetch.clone().map(|n| ArtKey::new(asset(n), 96)));
        pending
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while (frame() > 0 || cache.pending() > 0) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(cache.pending(), 0);
    let calls = fake.calls();
    let generation = cache.generation();
    for _ in 0..50 {
        assert_eq!(frame(), 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(cache.generation(), generation, "loads kept finishing");
    assert_eq!(fake.calls(), calls, "requests kept going out");
    assert_eq!(cache.stats().evicted, 0);
    assert_eq!(calls, visible.len() + prefetch.len());
}

#[test]
fn rows_wanted_are_the_visible_ones_with_a_margin_then_the_prefetch() {
    let rows: Vec<(f32, f32)> = (0..100)
        .map(|n| (n as f32 * 100.0, n as f32 * 100.0 + 90.0))
        .collect();
    // Viewport 1000..1500 (rows 10..=14), a 500 margin either way: rows 5..=20.
    let (visible, prefetch) = rows_wanted(&rows, (1000.0, 1500.0), 100, 6);
    assert_eq!(visible, 5..21);
    assert_eq!(prefetch, 21..27);
    // No layout yet: the first rows.
    assert_eq!(rows_wanted(&[], (0.0, 0.0), 100, 6), (0..6, 6..12));
    assert_eq!(rows_wanted(&[], (0.0, 0.0), 4, 6), (0..4, 4..4));
    // At the end of the list.
    let (visible, prefetch) = rows_wanted(&rows, (9500.0, 10000.0), 100, 6);
    assert_eq!((visible.end, prefetch), (100, 100..100));
}

#[test]
fn a_directory_that_cannot_be_opened_is_memory_only_and_not_tried_again() {
    let file = temp_dir("not-a-dir");
    fs::write(&file, b"a file").unwrap();
    let fake = Fake::serving_png();
    let cache = cache(&fake, Some(file.join("artwork")));
    assert!(matches!(
        settle(&cache, &key(HASH_A, 96)),
        Lookup::Ready { .. }
    ));
    assert!(matches!(
        *cache.shared.disk.lock().unwrap(),
        Disk::Unavailable
    ));
    assert!(matches!(
        settle(&cache, &key(HASH_B, 96)),
        Lookup::Ready { .. }
    ));
    let _ = fs::remove_file(file);
}

#[test]
fn a_released_key_leaves_the_queue_and_memory() {
    let fake = Fake::serving_png();
    fake.close();
    let cache = ArtworkCache::new(
        Arc::clone(&fake) as Arc<dyn HttpTransport + Send + Sync>,
        ArtworkConfig {
            workers: 1,
            ..ArtworkConfig::new(None)
        },
        |decoded| decoded,
    );
    // One load in flight holds the only worker; the released one waits behind it.
    let blocker = key(HASH_A, 96);
    assert!(matches!(cache.get(&blocker), Lookup::Pending));
    let deadline = Instant::now() + Duration::from_secs(5);
    while fake.calls() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    let wanted_once = key(HASH_B, 320);
    assert!(matches!(cache.get(&wanted_once), Lookup::Pending));
    cache.release(&wanted_once);
    fake.open();
    settle(&cache, &blocker);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(fake.calls(), 1, "the released load was never made");
    assert!(cache.peek(&wanted_once).is_none());
    // A held image leaves memory, handed back for freeing.
    assert!(cache.peek(&blocker).is_some());
    let before = cache.memory_bytes();
    cache.release(&blocker);
    assert!(cache.peek(&blocker).is_none());
    assert!(cache.memory_bytes() < before);
    assert_eq!(cache.take_evicted().len(), 1);
}
