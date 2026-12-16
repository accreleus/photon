//! The library's artwork (feature `artwork`): which image a tile shows, at which width, and a
//! cache that fetches, keeps and decodes it off the caller's thread.
//!
//! The contract is `protocol/control-api.md`, "Cover artwork (UI-P7)":
//!
//! - **Which crop.** `cover_url` is the 2:3 tile crop and `hero_url` the wide banner. A tile asks
//!   for the cover and falls back to the hero; a hero panel the other way round; neither is a
//!   designed gradient tile, not an error ([`tile_art`], [`hero_art`]).
//! - **Which URL.** Only a local `/v1/artwork/<sha256>.<jpg|png|webp>` path is fetched
//!   ([`ArtAsset::parse`]). The contract lets an operator write a `cover_url` that points
//!   anywhere; that one is not fetched here, because the request would go out under this server's
//!   trust to somewhere else. It draws the gradient tile.
//! - **Which width.** `?w=` is one of 96, 320, 480 or 560 device pixels; anything else is `404`.
//!   [`ArtKey::new`] rounds the slot's backing width up to that set, and the decoded image is
//!   scaled down to the slot itself, so memory holds what is drawn and no more.
//! - **Unauthenticated and immutable.** The path is a 256-bit content hash: a capability, so no
//!   token is sent, and the bytes at one `(asset, w)` never change, so a copy on disk is never
//!   asked about again.
//!
//! [`ArtworkCache`] does the rest: a disk cache keyed by asset and served width (size-capped,
//! least-recently-used eviction, atomic `0600` writes), a memory cache of decoded images (byte
//! cap, least recently used), decoding on its own worker threads, one fetch per key however many
//! callers ask, and a prefetch queue behind the visible one. It never blocks the caller:
//! [`ArtworkCache::get`] answers from memory or says the image is on its way, and
//! [`ArtworkCache::generation`] moves when something finished, so a UI knows when to look again.
//!
//! Which answers are final: `400`, `404` and `410` (the route's "not served"), and a body that
//! still does not decode when fetched a second time, are "no art" for that key. Everything else
//! (no network, a timeout, `401`/`403`/`408`/`429`, any `5xx`) is retried after a backoff that
//! doubles from 5 s to 5 min, or after the server's `Retry-After` on a `429` or `503`.

use crate::sync::Mutex;
use crate::timing::{Duration, Instant};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, MutexGuard, PoisonError};
// File modification times are std's own type; the disk cache is never opened in the browser
// build, which has no file system (#23).
use std::time::SystemTime; // std-clock: file modification times

pub use crate::art_accent::ArtAccent;
use crate::control::{HttpMethod, HttpRequest, HttpResponse, HttpTransport};

/// The widths `GET /v1/artwork/{asset}?w=` serves, smallest first.
pub const ART_WIDTHS: [u32; 4] = [96, 320, 480, 560];

/// The default disk cap: 200 MiB of fetched images.
pub const DEFAULT_DISK_CAP_BYTES: u64 = 200 * 1024 * 1024;

/// The default memory cap: 96 MiB of decoded pixels. A library row's cover at 2x (128×192) is
/// 96 KiB, so this holds about a thousand: many screens of rows, never just the visible ones.
pub const DEFAULT_MEMORY_CAP_BYTES: u64 = 96 * 1024 * 1024;

/// The largest image the decoder accepts, per side, read from the header before any decoding.
/// The server's largest copy is a hero standing in for a 560 px tile, about 2600×840.
const MAX_SIDE: u32 = 8192;
/// The most pixels the decoder accepts (about 16 MP), read from the header.
pub const MAX_PIXELS: u64 = 16 * 1024 * 1024;
/// The most the decoder may allocate for one image.
const MAX_DECODE_ALLOC: u64 = 64 * 1024 * 1024;

/// The first retry after a failure; doubled per failure up to [`MAX_RETRY`].
const FIRST_RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(300);

/// A local artwork asset: `<64 lowercase hex>.<jpg|png|webp>`, the content-addressed name the
/// server stores and serves it under.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArtAsset(String);

impl ArtAsset {
    /// The asset a URL names, when it is exactly a local artwork path,
    /// `/v1/artwork/<sha256>.<jpg|png|webp>`. Anything else (another host, a query, upper-case
    /// hex, another extension, a path that only starts that way) is `None`: not fetched.
    pub fn parse(url: &str) -> Option<ArtAsset> {
        let name = url.strip_prefix("/v1/artwork/")?;
        let (hash, ext) = name.split_once('.')?;
        let hex = hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        (hex && matches!(ext, "jpg" | "png" | "webp")).then(|| ArtAsset(name.to_owned()))
    }

    /// `<sha256>.<ext>`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn split(&self) -> (&str, &str) {
        self.0.split_once('.').unwrap_or((&self.0, ""))
    }
}

/// One image the cache holds: an asset for a slot `slot` device pixels wide (2:3), fetched at the
/// served width that covers it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArtKey {
    pub asset: ArtAsset,
    /// The served width (`?w=`), one of [`ART_WIDTHS`].
    pub width: u32,
    /// The slot's backing width in device pixels: what the image is decoded down to.
    pub slot: u32,
}

impl ArtKey {
    /// `asset` for a slot `slot_px` device pixels wide: fetched at the served width that covers
    /// it, decoded down to the slot.
    pub fn new(asset: ArtAsset, slot_px: u32) -> ArtKey {
        let slot = slot_px.max(1);
        ArtKey {
            asset,
            width: round_width(slot),
            slot,
        }
    }

    /// The request path: `/v1/artwork/<asset>?w=<width>`.
    pub fn path(&self) -> String {
        format!("/v1/artwork/{}?w={}", self.asset.as_str(), self.width)
    }

    /// The file this key's bytes are kept in: `<sha256>-w<width>.<ext>` (every slot fetched at
    /// one width shares it). Built only from a parsed asset, so it never names anything outside
    /// the cache directory.
    fn file_name(&self) -> String {
        let (hash, ext) = self.asset.split();
        format!("{hash}-w{}.{ext}", self.width)
    }
}

/// The served width for a slot `width_px` device pixels wide: the smallest of [`ART_WIDTHS`]
/// that covers it, else the largest.
pub fn round_width(width_px: u32) -> u32 {
    ART_WIDTHS
        .iter()
        .copied()
        .find(|&w| w >= width_px)
        .unwrap_or(ART_WIDTHS[ART_WIDTHS.len() - 1])
}

/// A slot `points` wide on a display of `scale` device pixels per point, in device pixels.
pub fn backing_px(points: f32, scale: f32) -> u32 {
    let px = (points.max(0.0) * scale.max(1.0)).ceil();
    if px.is_finite() {
        px as u32
    } else {
        u32::MAX
    }
}

/// The served width for a slot `points` wide on a display of `scale` device pixels per point.
pub fn width_for(points: f32, scale: f32) -> u32 {
    round_width(backing_px(points, scale))
}

/// The art a library tile shows: the cover, else the hero (control-api.md: either may be null
/// independently; a 2:3 frame trims a wide hero rather than stretching it). `None`: the gradient
/// tile.
pub fn tile_art(cover_url: Option<&str>, hero_url: Option<&str>) -> Option<ArtAsset> {
    pick(cover_url, hero_url)
}

/// The art a hero panel shows: the hero, else the cover.
pub fn hero_art(cover_url: Option<&str>, hero_url: Option<&str>) -> Option<ArtAsset> {
    pick(hero_url, cover_url)
}

/// The logo a hero draws instead of the game's name (`logo_url`), when it is local artwork. No
/// fallback: without a logo the hero sets the name in type.
pub fn logo_art(logo_url: Option<&str>) -> Option<ArtAsset> {
    pick(logo_url, None)
}

/// The first URL present, if it is local artwork. A present URL that is not local stops the
/// fallback rather than skipping to the other crop: the server chose that image for this frame,
/// and it is not this client's to swap for a different crop.
fn pick(first: Option<&str>, second: Option<&str>) -> Option<ArtAsset> {
    first
        .filter(|url| !url.is_empty())
        .or(second.filter(|url| !url.is_empty()))
        .and_then(ArtAsset::parse)
}

/// A decoded image, straight RGBA, 8 bits per channel, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Decoded {
    /// What it costs in memory.
    pub fn bytes(&self) -> u64 {
        self.rgba.len() as u64
    }
}

/// How a load turns bytes into pixels: [`decode`], or a test's.
pub type Decoder = fn(&[u8], u32) -> Result<Decoded, String>;

fn reader(bytes: &[u8]) -> Result<image::ImageReader<std::io::Cursor<&[u8]>>, String> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    match reader.format() {
        Some(image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::WebP) => {
            Ok(reader)
        }
        _ => Err("not a JPEG, PNG or WebP image".into()),
    }
}

/// Decode `bytes` (JPEG, PNG or WebP, sniffed: the server may send a scaled `.png` asset as JPEG)
/// for a slot `slot` device pixels wide, so at most the `slot × 1.5·slot` box it fills: a larger
/// image is scaled down, keeping its aspect ratio, to the smallest size that still covers it.
///
/// The header is read first: an image wider or taller than 8192, or of more than [`MAX_PIXELS`],
/// is refused before a pixel is decoded, and the decoder may allocate at most 64 MiB.
pub fn decode(bytes: &[u8], slot: u32) -> Result<Decoded, String> {
    let (w, h) = reader(bytes)?
        .into_dimensions()
        .map_err(|error| error.to_string())?;
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS
    {
        return Err(format!("an image of {w}×{h} is not artwork"));
    }
    let mut reader = reader(bytes)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let mut image = reader.decode().map_err(|error| error.to_string())?;
    let (w, h) = (image.width().max(1), image.height().max(1));
    let box_w = f64::from(slot.max(1));
    let box_h = box_w * 1.5;
    let factor = (box_w / f64::from(w)).max(box_h / f64::from(h));
    if factor < 1.0 {
        let nw = ((f64::from(w) * factor).ceil() as u32).max(1);
        let nh = ((f64::from(h) * factor).ceil() as u32).max(1);
        image = image.resize_exact(nw, nh, image::imageops::FilterType::Triangle);
    }
    let rgba = image.into_rgba8();
    Ok(Decoded {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

/// Where an image came from the time it was loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The disk cache: no request was made.
    Disk,
    /// The server.
    Network,
}

/// What [`ArtworkCache::get`] knows about a key right now.
#[derive(Debug)]
pub enum Lookup<T> {
    /// In memory. `origin` is how it was loaded, the first time.
    Ready { image: Arc<T>, origin: Origin },
    /// Queued or being fetched and decoded.
    Pending,
    /// No art for this key, for the life of the cache (the server does not serve it, or what it
    /// sent is not an image).
    Missing,
    /// The last attempt failed; it is queued again by the first `get` at or after `retry_at`.
    Failed { retry_at: Instant },
}

/// How the cache is set up.
#[derive(Debug, Clone)]
pub struct ArtworkConfig {
    /// The disk cache's directory (created `0700` when missing). `None`: memory only.
    pub dir: Option<PathBuf>,
    pub disk_cap_bytes: u64,
    pub memory_cap_bytes: u64,
    /// Fetch-and-decode threads.
    pub workers: usize,
}

impl ArtworkConfig {
    /// The defaults, over `dir`.
    pub fn new(dir: Option<PathBuf>) -> ArtworkConfig {
        ArtworkConfig {
            dir,
            disk_cap_bytes: DEFAULT_DISK_CAP_BYTES,
            memory_cap_bytes: DEFAULT_MEMORY_CAP_BYTES,
            workers: 3,
        }
    }
}

/// Counts since the cache was built.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArtStats {
    /// Lookups answered from memory.
    pub memory_hits: u64,
    /// Loads served from the disk cache.
    pub disk_hits: u64,
    /// Loads fetched from the server.
    pub fetched: u64,
    /// Keys found to have no art.
    pub missing: u64,
    /// Attempts that failed and will be retried.
    pub failed: u64,
    /// Images dropped from memory to stay under its cap.
    pub evicted: u64,
}

/// Turns a decoded image into what the caller draws (a UI toolkit's image type). Runs on a
/// worker thread, so a conversion (channel order, an upload-ready buffer) costs the UI nothing.
pub type Prepare<T> = dyn Fn(Decoded) -> T + Send + Sync;

/// The artwork cache. Dropping it stops its workers after the job each is on.
pub struct ArtworkCache<T: Send + Sync + 'static> {
    shared: Arc<Shared<T>>,
}

struct Shared<T> {
    transport: Arc<dyn HttpTransport + Send + Sync>,
    prepare: Box<Prepare<T>>,
    decoder: Decoder,
    config: ArtworkConfig,
    state: Mutex<State<T>>,
    wake: Condvar,
    generation: AtomicU64,
    disk: Mutex<Disk>,
}

struct State<T> {
    memory: HashMap<ArtKey, Held<T>>,
    memory_bytes: u64,
    tick: u64,
    status: HashMap<ArtKey, Status>,
    /// The last backoff of each key whose loads have been failing, until one succeeds or finds no
    /// art; kept apart from `status`, which a retry overwrites.
    backoff: HashMap<ArtKey, Duration>,
    visible: VecDeque<ArtKey>,
    prefetch: VecDeque<ArtKey>,
    /// Images dropped from memory since [`ArtworkCache::take_evicted`] last ran, so the caller can
    /// free what it made of them (gpui: the image's atlas texture).
    evicted: Vec<Arc<T>>,
    stats: ArtStats,
    stop: bool,
}

struct Held<T> {
    image: Arc<T>,
    origin: Origin,
    bytes: u64,
    used: u64,
    /// The image's accent (`art_accent`), computed from the decoded pixels on the worker.
    accent: Option<ArtAccent>,
}

/// One load's result: the caller's image, where it came from, what it costs, and its accent.
struct Loaded<T> {
    image: T,
    origin: Origin,
    bytes: u64,
    accent: Option<ArtAccent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Queued,
    InFlight,
    Missing,
    Failed { until: Instant },
}

impl<T: Send + Sync + 'static> ArtworkCache<T> {
    /// A cache fetching through `transport` (one server's: its base URL and trust), keeping what
    /// it fetched under `config.dir`, and handing each decoded image to `prepare` on a worker.
    pub fn new(
        transport: Arc<dyn HttpTransport + Send + Sync>,
        config: ArtworkConfig,
        prepare: impl Fn(Decoded) -> T + Send + Sync + 'static,
    ) -> ArtworkCache<T> {
        Self::with_decoder(transport, config, decode, prepare)
    }

    /// [`ArtworkCache::new`] with another decoder (tests).
    pub fn with_decoder(
        transport: Arc<dyn HttpTransport + Send + Sync>,
        config: ArtworkConfig,
        decoder: Decoder,
        prepare: impl Fn(Decoded) -> T + Send + Sync + 'static,
    ) -> ArtworkCache<T> {
        let workers = config.workers.max(1);
        let shared = Arc::new(Shared {
            transport,
            prepare: Box::new(prepare),
            decoder,
            config,
            state: Mutex::new(State {
                memory: HashMap::new(),
                memory_bytes: 0,
                tick: 0,
                status: HashMap::new(),
                backoff: HashMap::new(),
                visible: VecDeque::new(),
                prefetch: VecDeque::new(),
                evicted: Vec::new(),
                stats: ArtStats::default(),
                stop: false,
            }),
            wake: Condvar::new(),
            generation: AtomicU64::new(0),
            disk: Mutex::new(Disk::Unopened),
        });
        for index in 0..workers {
            let worker = Arc::clone(&shared);
            let spawned = crate::thread::Builder::new()
                .name(format!("artwork-{index}"))
                .spawn(move || worker.run());
            if let Err(error) = spawned {
                crate::log_line!("artwork: a worker could not start: {error}");
            }
        }
        ArtworkCache { shared }
    }

    /// What is known about `key` now, without waiting. A key not in memory is queued ahead of
    /// every prefetch (or moved there from the prefetch queue), unless it is already on its way
    /// or known to have no art; a failed one is queued again once its backoff has passed.
    pub fn get(&self, key: &ArtKey) -> Lookup<T> {
        let mut state = self.shared.lock();
        if let Some(found) = state.touch(key) {
            return found;
        }
        let lookup = match state.status.get(key).copied() {
            Some(Status::InFlight) => Lookup::Pending,
            Some(Status::Queued) => {
                if let Some(at) = state.prefetch.iter().position(|queued| queued == key) {
                    state.prefetch.remove(at);
                    state.visible.push_back(key.clone());
                }
                Lookup::Pending
            }
            Some(Status::Missing) => Lookup::Missing,
            Some(Status::Failed { until }) if Instant::now() < until => {
                Lookup::Failed { retry_at: until }
            }
            Some(Status::Failed { .. }) | None => {
                state.enqueue(key.clone(), true);
                Lookup::Pending
            }
        };
        drop(state);
        if matches!(lookup, Lookup::Pending) {
            self.shared.wake.notify_one();
        }
        lookup
    }

    /// The accent of `key`'s image (`art_accent`), if it is in memory (at this slot, else at any
    /// other slot of the same asset) and colourful enough to have one. Computed when the image
    /// was decoded, so this is a lookup; nothing is queued and recency is not touched.
    pub fn accent(&self, key: &ArtKey) -> Option<ArtAccent> {
        let state = self.shared.lock();
        if let Some(held) = state.memory.get(key) {
            return held.accent;
        }
        // Not held at this slot (a resize asked for another width, or it was evicted): the same
        // asset's accent at any slot still held, so the beam does not flip to the brand's while
        // the new size loads. One image, one hue.
        state
            .memory
            .iter()
            .filter(|(held_key, _)| held_key.asset == key.asset)
            .max_by_key(|(_, held)| held.used)
            .and_then(|(_, held)| held.accent)
    }

    /// `key`'s image if it is in memory now; nothing is queued (a row that is not drawn).
    pub fn peek(&self, key: &ArtKey) -> Option<Arc<T>> {
        match self.shared.lock().touch(key)? {
            Lookup::Ready { image, .. } => Some(image),
            _ => None,
        }
    }

    /// Make `keys` the prefetch queue, behind every visible request (the rows just past the
    /// visible ones): a key queued by an earlier prefetch and not named now is dropped from the
    /// queue, so a fast scroll does not leave a backlog of rows long gone. Keys already held, on
    /// their way, or known to have no art are skipped.
    pub fn prefetch(&self, keys: impl IntoIterator<Item = ArtKey>) {
        let mut state = self.shared.lock();
        let stale: Vec<ArtKey> = state.prefetch.drain(..).collect();
        for key in stale {
            state.status.remove(&key);
        }
        let mut queued = false;
        for key in keys {
            if state.memory.contains_key(&key) {
                continue;
            }
            match state.status.get(&key) {
                Some(Status::Queued | Status::InFlight | Status::Missing) => {}
                Some(Status::Failed { until }) if Instant::now() < *until => {}
                _ => {
                    state.enqueue(key, false);
                    queued = true;
                }
            }
        }
        drop(state);
        if queued {
            self.shared.wake.notify_all();
        }
    }

    /// Let go of `key`: a load still queued for it is dropped (one in flight finishes, and is
    /// held as any other), and its image, if held, leaves memory (handed back by
    /// [`Self::take_evicted`]). For art asked for ahead of need that is no longer wanted (a
    /// focus that moved on), so it neither waits in the queue nor holds memory others need.
    pub fn release(&self, key: &ArtKey) {
        let mut state = self.shared.lock();
        if matches!(state.status.get(key), Some(Status::Queued)) {
            state.status.remove(key);
            state.visible.retain(|queued| queued != key);
            state.prefetch.retain(|queued| queued != key);
        }
        if let Some(held) = state.memory.remove(key) {
            state.memory_bytes -= held.bytes;
            state.evicted.push(held.image);
        }
    }

    /// Moves whenever a load finishes (ready, missing or failed): a UI that saw `Pending` looks
    /// again when this has moved.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    /// Keys queued or being loaded.
    pub fn pending(&self) -> usize {
        let state = self.shared.lock();
        state
            .status
            .values()
            .filter(|status| matches!(status, Status::Queued | Status::InFlight))
            .count()
    }

    /// The images dropped from memory since the last call, for the caller to free whatever it
    /// made of them.
    pub fn take_evicted(&self) -> Vec<Arc<T>> {
        std::mem::take(&mut self.shared.lock().evicted)
    }

    /// Counts since the cache was built.
    pub fn stats(&self) -> ArtStats {
        self.shared.lock().stats
    }

    /// Decoded bytes held in memory now.
    pub fn memory_bytes(&self) -> u64 {
        self.shared.lock().memory_bytes
    }
}

impl<T: Send + Sync + 'static> Drop for ArtworkCache<T> {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.wake.notify_all();
    }
}

impl<T> State<T> {
    /// `key` from memory, marked used.
    fn touch(&mut self, key: &ArtKey) -> Option<Lookup<T>> {
        self.tick += 1;
        let tick = self.tick;
        let held = self.memory.get_mut(key)?;
        held.used = tick;
        let found = Lookup::Ready {
            image: Arc::clone(&held.image),
            origin: held.origin,
        };
        self.stats.memory_hits += 1;
        Some(found)
    }

    fn enqueue(&mut self, key: ArtKey, visible: bool) {
        self.status.insert(key.clone(), Status::Queued);
        if visible {
            self.visible.push_back(key);
        } else {
            self.prefetch.push_back(key);
        }
    }

    fn next(&mut self) -> Option<ArtKey> {
        let key = self
            .visible
            .pop_front()
            .or_else(|| self.prefetch.pop_front())?;
        self.status.insert(key.clone(), Status::InFlight);
        Some(key)
    }

    /// Hold `image`, then drop the least recently used images until the total fits `cap` (the
    /// newest is kept even when it alone is larger).
    fn hold(&mut self, key: ArtKey, loaded: Loaded<T>, cap: u64) {
        self.tick += 1;
        let used = self.tick;
        let Loaded {
            image,
            origin,
            bytes,
            accent,
        } = loaded;
        if let Some(old) = self.memory.insert(
            key.clone(),
            Held {
                image: Arc::new(image),
                origin,
                bytes,
                used,
                accent,
            },
        ) {
            self.memory_bytes -= old.bytes;
            self.evicted.push(old.image);
        }
        self.memory_bytes += bytes;
        while self.memory_bytes > cap && self.memory.len() > 1 {
            let Some(oldest) = self
                .memory
                .iter()
                .filter(|(held_key, _)| **held_key != key)
                .min_by_key(|(_, held)| held.used)
                .map(|(held_key, _)| held_key.clone())
            else {
                break;
            };
            if let Some(evicted) = self.memory.remove(&oldest) {
                self.memory_bytes -= evicted.bytes;
                self.evicted.push(evicted.image);
                self.stats.evicted += 1;
            }
        }
    }
}

/// Why one load produced no image.
#[derive(Debug)]
enum LoadError {
    /// No art for this key, ever.
    Missing(String),
    /// Try again later, no sooner than `after` when the server said so.
    Failed {
        why: String,
        after: Option<Duration>,
    },
}

/// What a response's status means for the key.
fn classify(response: &HttpResponse) -> Result<(), LoadError> {
    match response.status {
        200 => Ok(()),
        // The route's own "not served": an asset that is not stored, a width or name it refuses.
        400 | 404 | 410 => Err(LoadError::Missing(format!("HTTP {}", response.status))),
        status => Err(LoadError::Failed {
            why: format!("HTTP {status}"),
            after: matches!(status, 429 | 503)
                .then(|| response.retry_after_secs())
                .flatten()
                .map(Duration::from_secs),
        }),
    }
}

impl<T: Send + Sync + 'static> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self) {
        loop {
            let key = {
                let mut state = self.lock();
                loop {
                    if state.stop {
                        return;
                    }
                    if let Some(key) = state.next() {
                        break key;
                    }
                    state = self
                        .wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            // A panic in a decoder or the caller's `prepare` ends this load, never the worker:
            // the key is no art, and the next key is served.
            let outcome = catch_unwind(AssertUnwindSafe(|| self.load(&key))).unwrap_or_else(|_| {
                Err(LoadError::Missing(
                    "the decoder panicked on this image".into(),
                ))
            });
            let mut state = self.lock();
            match outcome {
                Ok(loaded) => {
                    state.status.remove(&key);
                    state.backoff.remove(&key);
                    match loaded.origin {
                        Origin::Disk => state.stats.disk_hits += 1,
                        Origin::Network => state.stats.fetched += 1,
                    }
                    let cap = self.config.memory_cap_bytes;
                    state.hold(key, loaded, cap);
                }
                Err(LoadError::Missing(why)) => {
                    crate::log_line!("artwork: {} has no art: {why}", key.path());
                    state.backoff.remove(&key);
                    state.status.insert(key, Status::Missing);
                    state.stats.missing += 1;
                }
                Err(LoadError::Failed { why, after }) => {
                    let backoff = match state.backoff.get(&key) {
                        Some(last) => (*last * 2).min(MAX_RETRY),
                        None => FIRST_RETRY,
                    };
                    state.backoff.insert(key.clone(), backoff);
                    let wait = after.map_or(backoff, |after| after.min(MAX_RETRY));
                    crate::log_line!(
                        "artwork: {} failed, retrying in {} s: {why}",
                        key.path(),
                        wait.as_secs()
                    );
                    state.status.insert(
                        key,
                        Status::Failed {
                            until: Instant::now() + wait,
                        },
                    );
                    state.stats.failed += 1;
                }
            }
            drop(state);
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// The disk copy if there is a good one, else the server's (fetched twice before a body that
    /// does not decode counts as no art).
    fn load(&self, key: &ArtKey) -> Result<Loaded<T>, LoadError> {
        if let Some(bytes) = self.read_disk(key) {
            match (self.decoder)(&bytes, key.slot) {
                Ok(decoded) => return Ok(self.prepared(decoded, Origin::Disk)),
                // A damaged copy: forget it and fetch again.
                Err(_) => self.remove_disk(key),
            }
        }
        let mut attempt = 0;
        loop {
            attempt += 1;
            let body = self.fetch(key)?;
            match (self.decoder)(&body, key.slot) {
                Ok(decoded) => {
                    self.write_disk(key, &body);
                    return Ok(self.prepared(decoded, Origin::Network));
                }
                // Once more, in case the body was cut short; then it is not an image.
                Err(_) if attempt < 2 => {}
                Err(why) => return Err(LoadError::Missing(why)),
            }
        }
    }

    /// `decoded` as the caller's image, with its accent read from the pixels first (the caller's
    /// `prepare` may reorder them).
    fn prepared(&self, decoded: Decoded, origin: Origin) -> Loaded<T> {
        let bytes = decoded.bytes();
        let accent = ArtAccent::extract(decoded.width, decoded.height, &decoded.rgba);
        Loaded {
            image: (self.prepare)(decoded),
            origin,
            bytes,
            accent,
        }
    }

    fn fetch(&self, key: &ArtKey) -> Result<Vec<u8>, LoadError> {
        let request = HttpRequest {
            method: HttpMethod::Get,
            path: key.path(),
            headers: vec![("Accept".into(), "image/*".into())],
            body: None,
        };
        let response = self
            .transport
            .execute(request)
            .map_err(|error| LoadError::Failed {
                why: error.to_string(),
                after: None,
            })?;
        classify(&response)?;
        Ok(response.body)
    }

    // --- the disk cache: the lock is held for the index only, never across file I/O ---------

    /// The index, opened on first use. A directory that could not be opened is remembered, so
    /// it is not tried again by every load.
    fn disk(&self) -> Option<MutexGuard<'_, Disk>> {
        let dir = self.config.dir.as_ref()?;
        let mut disk = self.disk.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*disk, Disk::Unopened) {
            *disk = DiskIndex::open(dir).map_or(Disk::Unavailable, Disk::Open);
        }
        matches!(*disk, Disk::Open(_)).then_some(disk)
    }

    fn read_disk(&self, key: &ArtKey) -> Option<Vec<u8>> {
        let name = key.file_name();
        let path = {
            let mut guard = self.disk()?;
            let index = guard.index()?;
            index
                .entries
                .contains_key(&name)
                .then(|| index.dir.join(&name))?
        };
        let read = fs::read(&path);
        let mut guard = self.disk()?;
        let index = guard.index()?;
        match read {
            Ok(bytes) => {
                index.touch(&name);
                drop(guard);
                // The modification time the next run's index reads; best effort, unlocked.
                if let Ok(file) = fs::File::options().write(true).open(&path) {
                    let _ = file.set_modified(SystemTime::now());
                }
                Some(bytes)
            }
            Err(_) => {
                index.forget(&name);
                None
            }
        }
    }

    fn remove_disk(&self, key: &ArtKey) {
        let name = key.file_name();
        let path = {
            let Some(mut guard) = self.disk() else {
                return;
            };
            let Some(index) = guard.index() else {
                return;
            };
            index.forget(&name);
            index.dir.join(&name)
        };
        let _ = fs::remove_file(path);
    }

    fn write_disk(&self, key: &ArtKey, bytes: &[u8]) {
        let name = key.file_name();
        let dir = {
            let Some(mut guard) = self.disk() else {
                return;
            };
            let Some(index) = guard.index() else {
                return;
            };
            index.dir.clone()
        };
        let mut written = write_atomically(&dir, &name, bytes);
        if let Err(error) = &written {
            // Perhaps the disk is full: make room (half the cap) and try once more.
            crate::log_line!("artwork: could not keep {name} ({error}); making room");
            let doomed = match self.disk() {
                Some(mut guard) => guard
                    .index()
                    .map(|index| index.evict(self.config.disk_cap_bytes / 2))
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            remove_files(&dir, &doomed);
            written = write_atomically(&dir, &name, bytes);
        }
        match written {
            Ok(()) => {
                let doomed = match self.disk() {
                    Some(mut guard) => guard
                        .index()
                        .map(|index| {
                            index.insert(name, bytes.len() as u64);
                            index.evict(self.config.disk_cap_bytes)
                        })
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                remove_files(&dir, &doomed);
            }
            Err(error) => crate::log_line!("artwork: could not keep {name}: {error}"),
        }
    }
}

fn remove_files(dir: &Path, names: &[String]) {
    for name in names {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// The disk cache's index, as far as it got.
enum Disk {
    Unopened,
    /// The directory could not be made or read: memory only, for this cache's life.
    Unavailable,
    Open(DiskIndex),
}

impl Disk {
    fn index(&mut self) -> Option<&mut DiskIndex> {
        match self {
            Disk::Open(index) => Some(index),
            _ => None,
        }
    }
}

/// What the disk cache holds: each file's size and last use, and the total.
struct DiskIndex {
    dir: PathBuf,
    entries: HashMap<String, (u64, SystemTime)>,
    total: u64,
}

impl DiskIndex {
    /// Create the directory if needed (`0700`), remove temporary files a killed run left, and
    /// read what is there. Runs on a worker, the first time the disk is needed.
    fn open(dir: &Path) -> Option<DiskIndex> {
        if let Err(error) = create_private_dir(dir) {
            crate::log_line!("artwork: no disk cache at {}: {error}", dir.display());
            return None;
        }
        let mut index = DiskIndex {
            dir: dir.to_owned(),
            entries: HashMap::new(),
            total: 0,
        };
        let listing = match fs::read_dir(dir) {
            Ok(listing) => listing,
            Err(error) => {
                crate::log_line!("artwork: no disk cache at {}: {error}", dir.display());
                return None;
            }
        };
        for entry in listing.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            if name.starts_with('.') && name.ends_with(".tmp") {
                let _ = fs::remove_file(entry.path());
                continue;
            }
            let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            index.total += meta.len();
            index.entries.insert(name, (meta.len(), used));
        }
        Some(index)
    }

    fn touch(&mut self, name: &str) {
        if let Some(entry) = self.entries.get_mut(name) {
            entry.1 = SystemTime::now();
        }
    }

    fn insert(&mut self, name: String, size: u64) {
        if let Some((old, _)) = self.entries.insert(name, (size, SystemTime::now())) {
            self.total -= old;
        }
        self.total += size;
    }

    fn forget(&mut self, name: &str) {
        if let Some((size, _)) = self.entries.remove(name) {
            self.total -= size;
        }
    }

    /// Forget the least recently used files until the total is under `cap`; the names, for the
    /// caller to delete outside the lock.
    fn evict(&mut self, cap: u64) -> Vec<String> {
        if self.total <= cap {
            return Vec::new();
        }
        let mut by_use: Vec<(SystemTime, String)> = self
            .entries
            .iter()
            .map(|(name, (_, used))| (*used, name.clone()))
            .collect();
        by_use.sort();
        let mut doomed = Vec::new();
        for (_, name) in by_use {
            if self.total <= cap {
                break;
            }
            self.forget(&name);
            doomed.push(name);
        }
        doomed
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Write `bytes` to `dir/name` so a reader sees the old file or the whole new one, never part of
/// it: a private temporary file in the same directory (`0600`, created new), synced, then renamed
/// over the name.
fn write_atomically(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let temp = dir.join(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, dir.join(name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// The rows a scrolled list should ask art for, from where its rows were laid out last
/// (`rows`: each row's top and bottom, in the order drawn) and the viewport (`top`, `bottom`):
/// the rows on screen plus one viewport's margin either way (`visible`), and the `ahead` rows
/// after those (`prefetch`). With no layout yet, the first `ahead` rows are visible and the next
/// `ahead` prefetched. Rows outside both are not asked for.
pub fn rows_wanted(
    rows: &[(f32, f32)],
    viewport: (f32, f32),
    count: usize,
    ahead: usize,
) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let (top, bottom) = viewport;
    let margin = (bottom - top).max(0.0);
    if rows.is_empty() || margin <= 0.0 {
        let visible = 0..ahead.min(count);
        return (
            visible.clone(),
            visible.end..(visible.end + ahead).min(count),
        );
    }
    let shown: HashSet<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, (row_top, row_bottom))| {
            *row_bottom >= top - margin && *row_top <= bottom + margin
        })
        .map(|(index, _)| index)
        .collect();
    let (Some(&first), Some(&last)) = (shown.iter().min(), shown.iter().max()) else {
        return (0..0, 0..ahead.min(count));
    };
    let end = (last + 1).min(count);
    (first.min(end)..end, end..(end + ahead).min(count))
}

#[cfg(test)]
#[path = "artwork_tests.rs"]
mod tests;
