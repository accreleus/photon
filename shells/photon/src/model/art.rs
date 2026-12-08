//! The library's artwork, as the model holds it: one core `ArtworkCache` per live runtime (its
//! server's transport and trust), what each tile shows this frame, and which paints the automation
//! driver hears about.
//!
//! The view asks [`AppModel::tile_art`] for every row it draws, with the slot's width in device
//! pixels and whether the row is on screen (or within a screen of it), and gets an image,
//! "loading" or "placeholder" at once: nothing here waits on the disk, the network or a decoder
//! (core's workers do that). Only rows on screen queue a load; the rows just past them are
//! prefetched ([`AppModel::prefetch_rows`]) and every other row shows its art only if it is
//! already in memory. So a library larger than the memory cache settles instead of evicting and
//! reloading forever. While anything is on its way the model has the host wake it every
//! [`ART_WAKE`] and redraws when the cache's generation moved; a load that failed wakes it again
//! when its backoff ends, so it is retried on a screen nobody touches.
//!
//! The images a frame stops drawing, and those the cache evicts, are handed back to the view
//! ([`AppModel::take_released_art`]) so it can free their GPU textures.
//!
//! A tile's art is "painted" once per visit to the library: the first frame that draws it after
//! the library came on screen. [`AppModel::art_drawn`] (called by the view after that frame was
//! presented, as the other painted stamps are) reports it to [`AppModel::art_painted`], `hit` when
//! no request was needed (in memory when the visit began, or read from the disk cache) and `miss`
//! when it was fetched.

use quasar_client_core::timing::{Duration, Instant};
use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use quasar_client_core::artwork::{
    ArtAccent, ArtAsset, ArtKey, ArtworkCache, ArtworkConfig, Decoded, Lookup,
};
use quasar_client_core::control::HttpTransport;
use uuid::Uuid;

use super::{AppModel, ArtCache, Event};
use crate::epoch::Tagged;

/// A decoded image in the form the platform draws it (gpui's `RenderImage` on Apple), made by the
/// platform's [`Artwork::prepare`] on a cache worker.
pub type ArtImage = Arc<dyn Any + Send + Sync>;

/// What the platform gives the model for artwork: where the disk cache lives, and how a decoded
/// image becomes the platform's image type (on a worker thread, never the UI thread).
#[derive(Clone)]
pub struct Artwork {
    /// The disk cache's directory (macOS: `~/Library/Caches/<bundle id>/artwork`). `None`: memory
    /// only.
    pub dir: Option<PathBuf>,
    pub prepare: Arc<dyn Fn(Decoded) -> ArtImage + Send + Sync>,
}

/// How often the model looks at the cache while something is on its way: a frame at 60 Hz.
pub const ART_WAKE: Duration = Duration::from_millis(16);

/// The most images a library frame draws for the first time while the grid is scrolling (owner
/// review 2026-11-25, "scrolling feels rigid"). A first draw uploads the image to the GPU on the
/// UI thread; a row of six arriving at once cost a frame of 8–27 ms in the 500-title trace at
/// 165 Hz. The rest keep their skeleton for a frame or two (the next art wake redraws).
pub const FIRST_PAINTS_PER_FRAME: usize = 2;

/// The same at rest (the library arriving, a filter, a scroll come to a stop): a screenful of
/// cached art is drawn in its first frame or two instead of over several (council round 1,
/// CF-3), and a cold library or a scroll's catch-up is still never one burst of uploads.
pub const REST_FIRST_PAINTS_PER_FRAME: usize = 8;

/// How long after the grid last moved it still counts as scrolling ([`FIRST_PAINTS_PER_FRAME`]):
/// a few frames at 60 Hz, so a momentum scroll's slow tail stays throttled.
pub const SCROLLING_MS: u64 = 100;

/// The rows prefetched when the library arrives, before any frame has laid it out, and the rows
/// past the visible ones the view prefetches.
pub const PREFETCH_ROWS: usize = 8;

/// How long focus rests on one game (a library tile, a Home tile, the palette's row) before its
/// stage art (the hero the loader draws behind it, at the loader's size) is decoded ahead of a
/// Play: long enough that a d-pad walk or a pointer sweep decodes nothing (a stage image is about
/// 11 MB of the cache's 96), short enough to be ready before a click that follows a hover.
pub const STAGE_REST_MS: u64 = 250;

/// The slot width prefetched before the view has said: the row cover at 2x (64 pt).
const DEFAULT_SLOT_PX: u32 = 128;

/// What a tile shows this frame.
#[derive(Clone)]
pub enum TileArt {
    Image(ArtImage),
    /// On its way: the skeleton.
    Loading,
    /// No art (none set, not local, missing on the server, failing for now, or a row off screen
    /// whose art is not in memory): the gradient tile.
    Placeholder,
}

impl TileArt {
    /// As the automation driver reports it: `image`, `skeleton` or `placeholder`.
    pub fn kind(&self) -> &'static str {
        match self {
            TileArt::Image(_) => "image",
            TileArt::Loading => "skeleton",
            TileArt::Placeholder => "placeholder",
        }
    }
}

/// The model's artwork state.
#[derive(Default)]
pub(super) struct ArtState {
    cache: Option<ArtworkCache<ArtImage>>,
    seen_generation: u64,
    wake_armed: bool,
    /// The earliest retry a wake is scheduled for, if any.
    retry_armed: Option<Instant>,
    /// The slot width the tiles ask for, for prefetching (the view sets it every frame).
    slot_px: Option<u32>,
    /// Bumped each time the library leaves the screen: a presented frame from an earlier visit
    /// does not restore what it showed.
    visit_id: u64,
    /// This visit to the library: per app, whether its art was in memory at its first lookup,
    /// and whether its paint was reported.
    visit: HashMap<Uuid, Visit>,
    /// Paints drawn in the frame being rendered, reported once it is presented.
    drawn: Vec<(Uuid, ArtCache)>,
    /// What each tile shows in the frame being rendered.
    rendering: HashMap<Uuid, &'static str>,
    /// What each of the HUD's Switch game covers showed in the newest session frame (the
    /// automation driver's `hud_art`).
    hud_shown: HashMap<Uuid, &'static str>,
    /// What the session's stage showed in the newest session frame (the automation driver's
    /// `stage_art`).
    stage_shown: Option<&'static str>,
    /// The game focus rests on ([`AppModel::note_stage_subject`]): since when (model clock), the
    /// stage's slot, and whether its stage art was asked for.
    stage_subject: Option<StageSubject>,
    /// What each tile showed in the last library frame presented (the automation driver's
    /// `state` and `art_settled`).
    shown: HashMap<Uuid, &'static str>,
    /// The images the frame being rendered draws, and those the last one drew, by address.
    drawing: HashMap<usize, ArtImage>,
    drew: HashMap<usize, ArtImage>,
    /// Images no longer drawn (or no longer cached), for the view to free.
    released: Vec<ArtImage>,
    /// Images the frame being rendered draws for the first time ([`FIRST_PAINTS_PER_FRAME`]).
    first_paints: usize,
    /// A ready image was held back from a frame: the next art wake redraws.
    held: bool,
    /// The library's tiles were drawn since the last [`AppModel::art_off_screen`]: the next one
    /// ends that visit.
    on_library: bool,
    /// The grid's offset in the last library frame, and when it last changed (model clock).
    offset: Option<f64>,
    moved_ms: Option<u64>,
    /// The visit's first offset change (its position put back) has been seen.
    restored: bool,
}

/// One rendered library frame's art: what each tile showed and which art was new. The view hands
/// it back to [`AppModel::art_drawn`] once the frame is presented.
#[derive(Debug, Default)]
pub struct ArtFrame {
    visit_id: u64,
    shown: HashMap<Uuid, &'static str>,
    paints: Vec<(Uuid, ArtCache)>,
}

impl ArtFrame {
    pub fn paints(&self) -> &[(Uuid, ArtCache)] {
        &self.paints
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StageSubject {
    app_id: Uuid,
    since_ms: u64,
    slot_px: u32,
    /// The stage art asked for, once focus rested: let go when focus moves to another game.
    asked: Option<ArtKey>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Visit {
    first_ready: Option<bool>,
    reported: bool,
}

fn address(image: &ArtImage) -> usize {
    Arc::as_ptr(image).cast::<()>() as usize
}

impl ArtState {
    /// A cache for a new runtime (or none), forgetting everything about the old one.
    pub(super) fn open(
        artwork: Option<&Artwork>,
        transport: Option<Arc<dyn HttpTransport + Send + Sync>>,
    ) -> Self {
        let cache = artwork.zip(transport).map(|(artwork, transport)| {
            let prepare = Arc::clone(&artwork.prepare);
            ArtworkCache::new(
                transport,
                ArtworkConfig::new(artwork.dir.clone()),
                move |decoded| prepare(decoded),
            )
        });
        ArtState {
            cache,
            ..ArtState::default()
        }
    }
}

impl AppModel {
    /// What the tile for `app_id` shows this frame: its art (`asset`, the row's tile crop) for a
    /// slot `slot_px` device pixels wide, if it is in memory; else, for a row on screen
    /// (`on_screen`), the skeleton while it is on its way; else the gradient placeholder. Only a
    /// row on screen queues a load. Never waits.
    pub fn tile_art(
        &mut self,
        app_id: Uuid,
        asset: Option<&ArtAsset>,
        slot_px: u32,
        on_screen: bool,
    ) -> TileArt {
        self.art.on_library = true;
        let shown = self.lookup_art(app_id, asset, slot_px, on_screen);
        if let TileArt::Image(image) = &shown {
            self.art.drawing.insert(address(image), Arc::clone(image));
        }
        self.art.rendering.insert(app_id, shown.kind());
        shown
    }

    fn lookup_art(
        &mut self,
        app_id: Uuid,
        asset: Option<&ArtAsset>,
        slot_px: u32,
        on_screen: bool,
    ) -> TileArt {
        let (Some(asset), Some(cache)) = (asset, self.art.cache.as_ref()) else {
            return TileArt::Placeholder;
        };
        let key = ArtKey::new(asset.clone(), slot_px);
        if !on_screen {
            // Not drawn where anyone can see it: only what memory already holds, no load, and no
            // paint reported (the row is not on screen).
            return cache.peek(&key).map_or(TileArt::Placeholder, |image| {
                TileArt::Image(ArtImage::clone(&image))
            });
        }
        let lookup = cache.get(&key);
        let budget = if self.library_scrolling() {
            FIRST_PAINTS_PER_FRAME
        } else {
            REST_FIRST_PAINTS_PER_FRAME
        };
        let visit = self.art.visit.entry(app_id).or_default();
        let first_ready = *visit
            .first_ready
            .get_or_insert(matches!(lookup, Lookup::Ready { .. }));
        match lookup {
            // Over this frame's budget of first draws: the skeleton a little longer.
            Lookup::Ready { image, .. }
                if !self.art.drew.contains_key(&address(&image))
                    && !self.art.drawing.contains_key(&address(&image))
                    && self.art.first_paints >= budget =>
            {
                self.art.held = true;
                self.arm_art_wake();
                TileArt::Loading
            }
            Lookup::Ready { image, origin } => {
                if !self.art.drew.contains_key(&address(&image)) {
                    self.art.first_paints += 1;
                }
                if !visit.reported {
                    visit.reported = true;
                    let cache =
                        if first_ready || origin == quasar_client_core::artwork::Origin::Disk {
                            ArtCache::Hit
                        } else {
                            ArtCache::Miss
                        };
                    self.art.drawn.push((app_id, cache));
                }
                TileArt::Image(ArtImage::clone(&image))
            }
            Lookup::Pending => {
                self.arm_art_wake();
                TileArt::Loading
            }
            Lookup::Failed { retry_at } => {
                self.arm_art_retry(retry_at);
                TileArt::Placeholder
            }
            Lookup::Missing => TileArt::Placeholder,
        }
    }

    /// The library grid's offset this frame (the view, before it asks for any tile): a change
    /// marks the grid as scrolling for [`SCROLLING_MS`]. A visit's first change, before the grid
    /// has been seen anywhere else, is its scroll position being put back (a jump, not a
    /// scroll): it leaves the grid at rest.
    pub fn note_library_offset(&mut self, offset: f64) {
        let last = self.art.offset.replace(offset);
        // The first change is the restore: it only marks that the restore has been seen.
        if last.is_some_and(|last| last != offset)
            && std::mem::replace(&mut self.art.restored, true)
        {
            self.art.moved_ms = Some(self.now_ms());
        }
    }

    /// The grid moved within the last [`SCROLLING_MS`].
    fn library_scrolling(&self) -> bool {
        self.art
            .moved_ms
            .is_some_and(|at| self.now_ms().saturating_sub(at) < SCROLLING_MS)
    }

    /// The slot width the library's tiles ask for on this display, in device pixels (the view
    /// knows the slot and the backing scale).
    pub fn set_art_slot(&mut self, slot_px: u32) {
        self.art.slot_px = Some(slot_px);
    }

    /// Art for Home (a rail tile, the hero, its logo): from memory, else "loading" while it is
    /// fetched (`queue`: a load is asked for), else the placeholder. Not a library tile: no visit,
    /// no paint reported, nothing in [`Self::art_shown`]. Never waits.
    pub fn home_art(&mut self, asset: Option<&ArtAsset>, slot_px: u32, queue: bool) -> TileArt {
        let (Some(asset), Some(cache)) = (asset, self.art.cache.as_ref()) else {
            return TileArt::Placeholder;
        };
        let key = ArtKey::new(asset.clone(), slot_px);
        let shown = if !queue {
            cache.peek(&key).map_or(TileArt::Placeholder, |image| {
                TileArt::Image(ArtImage::clone(&image))
            })
        } else {
            match cache.get(&key) {
                Lookup::Ready { image, .. } => TileArt::Image(ArtImage::clone(&image)),
                Lookup::Pending => {
                    self.arm_art_wake();
                    TileArt::Loading
                }
                Lookup::Failed { retry_at } => {
                    self.arm_art_retry(retry_at);
                    TileArt::Placeholder
                }
                Lookup::Missing => TileArt::Placeholder,
            }
        };
        if let TileArt::Image(image) = &shown {
            self.art.drawing.insert(address(image), Arc::clone(image));
        }
        shown
    }

    /// The accent of `asset`'s image at `slot_px` (core's `ArtAccent`, computed when it was
    /// decoded), once it is in memory; `None` while it loads, when there is no art, or when the
    /// art is too grey to have one. The view draws the brand fallback then. Never waits.
    pub fn art_accent(&self, asset: Option<&ArtAsset>, slot_px: u32) -> Option<ArtAccent> {
        let (asset, cache) = (asset?, self.art.cache.as_ref()?);
        cache.accent(&ArtKey::new(asset.clone(), slot_px))
    }

    /// The frame being drawn is not the library: the next library frame begins a new visit, and
    /// every image the library drew is released. Once per visit: a page that draws art of its own
    /// (Home) calls it every frame, and its images are released only when it stops drawing them
    /// ([`Self::take_art_frame`]).
    pub fn art_off_screen(&mut self) {
        if !std::mem::take(&mut self.art.on_library) {
            return;
        }
        self.art.visit_id += 1;
        // A new visit starts at rest, wherever its grid is restored to.
        self.art.offset = None;
        self.art.moved_ms = None;
        self.art.restored = false;
        self.art.visit.clear();
        self.art.drawn.clear();
        self.art.rendering.clear();
        self.art.shown.clear();
        let drew = std::mem::take(&mut self.art.drew);
        self.art.released.extend(drew.into_values());
        self.art.drawing.clear();
    }

    /// The art of the frame just rendered, to hand back once it is presented
    /// ([`Self::art_drawn`]); `None` when it shows nothing new (the same tiles as the frame last
    /// presented, and no first paint). Also works out which images the frame stopped drawing.
    pub fn take_art_frame(&mut self) -> Option<ArtFrame> {
        self.art.first_paints = 0;
        let drawing = std::mem::take(&mut self.art.drawing);
        let drew = std::mem::replace(&mut self.art.drew, drawing);
        self.art.released.extend(
            drew.into_iter()
                .filter(|(at, _)| !self.art.drew.contains_key(at))
                .map(|(_, image)| image),
        );
        let shown = std::mem::take(&mut self.art.rendering);
        let paints = std::mem::take(&mut self.art.drawn);
        (shown != self.art.shown || !paints.is_empty()).then_some(ArtFrame {
            visit_id: self.art.visit_id,
            shown,
            paints,
        })
    }

    /// The frame that drew `frame` was presented: each of its first paints is reported
    /// ([`AppModel::art_painted`]), and, if the library has not left the screen since, it is what
    /// the tiles show now.
    pub fn art_drawn(&mut self, frame: ArtFrame) {
        for (app_id, cache) in &frame.paints {
            self.art_painted(*app_id, *cache);
        }
        if frame.visit_id == self.art.visit_id {
            self.art.shown = frame.shown;
        }
    }

    /// The images to free: those no frame draws any more, and those the cache evicted. The view
    /// hands each to its toolkit (gpui: `Window::drop_image`, the atlas texture).
    pub fn take_released_art(&mut self) -> Vec<ArtImage> {
        let mut released = std::mem::take(&mut self.art.released);
        if let Some(cache) = &self.art.cache {
            released.extend(
                cache
                    .take_evicted()
                    .iter()
                    .map(|image| ArtImage::clone(image)),
            );
        }
        released
    }

    /// What each tile of the library showed in the last frame presented: `image`, `skeleton` or
    /// `placeholder`, by app id. Empty off the library.
    pub fn art_shown(&self) -> &HashMap<Uuid, &'static str> {
        &self.art.shown
    }

    /// What the session's stage (the loader's, the failure card's, a switch's) shows behind it
    /// this frame: its art's `image`, `skeleton` or `placeholder`; `None` with no art to show.
    pub fn note_stage_art(&mut self, shown: Option<&'static str>) {
        self.art.stage_shown = shown;
    }

    /// What the session's stage showed in the newest session frame ([`Self::note_stage_art`]).
    pub fn stage_art_shown(&self) -> Option<&'static str> {
        self.art.stage_shown
    }

    /// The game focus is on this frame (`None`: none), and the stage's slot in device pixels.
    /// Once focus has rested on one game for [`STAGE_REST_MS`] with the grid still, its stage art
    /// is queued, so a Play from a tile or the palette paints the loader with its art in the frame
    /// after the press, as the hero's Play does (council round 2; Home's hero is drawn at that
    /// size already). At most one such image is kept for it: when focus rests on another game (or
    /// the slot changes), the last one asked is let go, its queued load dropped, unless a frame
    /// draws it. Focus leaving every game (a session coming on screen) keeps it: the loader
    /// draws it.
    pub fn note_stage_subject(&mut self, app_id: Option<Uuid>, slot_px: u32) {
        let Some(app_id) = app_id else {
            return;
        };
        if let Some(subject) = &self.art.stage_subject {
            if subject.app_id == app_id && subject.slot_px == slot_px {
                return;
            }
        }
        if let Some(previous) = self.art.stage_subject.take() {
            if let Some(key) = previous.asked {
                self.release_stage(&key);
            }
        }
        self.art.stage_subject = Some(StageSubject {
            app_id,
            since_ms: self.now_ms(),
            slot_px,
            asked: None,
        });
        self.schedule_art(Duration::from_millis(STAGE_REST_MS), Event::StageRest);
    }

    /// Let go of stage art asked ahead, unless a frame is drawing it (Home's hero, the loader).
    fn release_stage(&mut self, key: &ArtKey) {
        let Some(cache) = self.art.cache.as_ref() else {
            return;
        };
        if let Some(image) = cache.peek(key) {
            let at = address(&image);
            if self.art.drawing.contains_key(&at) || self.art.drew.contains_key(&at) {
                return;
            }
        }
        cache.release(key);
    }

    /// [`Event::StageRest`]: when focus has rested on its game long enough, and the grid is not
    /// scrolling, queue that game's stage art (once). Draws nothing itself: the loader asks for
    /// the image when it needs it.
    pub(super) fn stage_rest(&mut self) {
        let now = self.now_ms();
        let Some(subject) = self.art.stage_subject.as_ref() else {
            return;
        };
        if subject.asked.is_some() || now.saturating_sub(subject.since_ms) < STAGE_REST_MS {
            return;
        }
        if self.library_scrolling() {
            // A scroll's art comes first: look again once it has stopped.
            self.schedule_art(Duration::from_millis(SCROLLING_MS), Event::StageRest);
            return;
        }
        let (app_id, slot_px) = (subject.app_id, subject.slot_px);
        let asset = self
            .runtime()
            .and_then(|runtime| super::present::hero_of(&runtime.snapshot().state, app_id));
        let (Some(asset), Some(cache)) = (asset, self.art.cache.as_ref()) else {
            return;
        };
        let key = ArtKey::new(asset, slot_px);
        // As the loader will ask: ahead of any prefetch, kept in memory once decoded.
        let _ = cache.get(&key);
        if let Some(subject) = self.art.stage_subject.as_mut() {
            subject.asked = Some(key);
        }
    }

    /// What the HUD's Switch game covers show this frame (`image`, `skeleton`, `placeholder`).
    pub fn note_hud_art(&mut self, shown: HashMap<Uuid, &'static str>) {
        self.art.hud_shown = shown;
    }

    /// What the HUD's Switch game covers showed in the newest session frame.
    pub fn hud_art_shown(&self) -> &HashMap<Uuid, &'static str> {
        &self.art.hud_shown
    }

    /// Make `assets` the prefetch: the rows just past the visible ones (or the first rows, when
    /// the library arrives). A later call replaces an earlier one.
    pub fn prefetch_rows(&mut self, assets: Vec<ArtAsset>) {
        let Some(cache) = &self.art.cache else {
            return;
        };
        let slot = self.art.slot_px.unwrap_or(DEFAULT_SLOT_PX);
        cache.prefetch(
            assets
                .into_iter()
                .take(PREFETCH_ROWS)
                .map(|asset| ArtKey::new(asset, slot)),
        );
        if cache.pending() > 0 {
            // No tile may be drawn yet: have the next finished load redraw anyway.
            self.arm_art_wake();
        }
    }

    fn arm_art_wake(&mut self) {
        if !self.art.wake_armed {
            self.art.wake_armed = true;
            self.schedule_art(ART_WAKE, Event::ArtWake);
        }
    }

    /// Wake when a failed load may be tried again, so it is, even if nothing else redraws.
    fn arm_art_retry(&mut self, retry_at: Instant) {
        if self.art.retry_armed.is_some_and(|armed| armed <= retry_at) {
            return;
        }
        self.art.retry_armed = Some(retry_at);
        let wait = retry_at.saturating_duration_since(Instant::now());
        self.schedule_art(wait, Event::ArtRetry);
    }

    fn schedule_art(&self, wait: Duration, event: Event) {
        let sender = self.event_sender.clone();
        self.host.after(
            wait,
            Box::new(move || {
                let _ = sender.send(Tagged::Local(event));
            }),
        );
    }

    /// The wake-up while art is on its way: redraw if something finished, else look again later.
    pub(super) fn art_wake(&mut self) -> bool {
        self.art.wake_armed = false;
        let Some(cache) = self.art.cache.as_ref() else {
            return false;
        };
        let generation = cache.generation();
        if std::mem::take(&mut self.art.held) {
            self.art.seen_generation = generation;
            return true;
        }
        if generation != self.art.seen_generation {
            self.art.seen_generation = generation;
            // The redraw asks again, and re-arms while anything is still pending.
            return true;
        }
        if cache.pending() > 0 {
            self.arm_art_wake();
        }
        false
    }

    /// A failed load's backoff has ended: redraw, so the tile asks again (and arms the next).
    pub(super) fn art_retry(&mut self) -> bool {
        let due = self
            .art
            .retry_armed
            .is_some_and(|armed| armed <= Instant::now());
        if due {
            self.art.retry_armed = None;
        }
        due && self.art.cache.is_some()
    }

    /// Replace the artwork cache for the runtime just installed (or dropped). The old cache's
    /// images that were drawn are released.
    pub(super) fn reset_art(&mut self, transport: Option<Arc<dyn HttpTransport + Send + Sync>>) {
        let slot_px = self.art.slot_px;
        let mut released = std::mem::take(&mut self.art.released);
        released.extend(self.art.drew.drain().map(|(_, image)| image));
        self.art = ArtState::open(self.artwork.as_ref(), transport);
        // The display has not changed with the server.
        self.art.slot_px = slot_px;
        self.art.released = released;
    }
}
