//! Render the fixtures to PNG with no window server session.
//!
//! This is the toolkit's own offscreen path (`gpui-component-lab`'s `visual_capture.rs`): gpui's
//! `HeadlessAppContext` (a `TestPlatform` with the real macOS text system) plus the Metal
//! `MetalHeadlessRenderer`, then `render_to_image`. No `NSWindow` is created, so nothing is
//! drawn on a screen, and a locked or asleep display does not matter.
//!
//! Every fixture is drawn dark (`<name>.png`, the system appearance dark). The light pass
//! (`<name>-light.png`) is drawn for the key screens ([`committed_light`]) by default, the set
//! `docs/evidence/gpui-screens` commits, and for every screen with [`Lights::All`] (the gate's
//! check that every screen exists in both themes). Session surfaces stay dark in both, which
//! `render_all` asserts whenever it draws both.
//!
//! What a PNG is: the same element tree `screens::render` draws in the app, from a fixed
//! [`Fixture`], with inert actions. The session screens show a fake frame where the video layer
//! would be (fitted into the room the open HUD leaves, `model::room`); there is no video layer
//! offscreen.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context as _, Result};
use gpui::{
    px, size, AnyWindowHandle, App, AppContext as _, Context, HeadlessAppContext, IntoElement,
    Platform as _, PlatformHeadlessRenderer, Render, Window,
};
use gpui_macos::metal_renderer::MetalHeadlessRenderer;

use crate::design::Appearance;
use crate::fixtures::{self, Fixture, FixtureArt, Focused};
use crate::screens::{self, Actions, Art, Focus, Screen, TileArt, Ui};

/// The size the app opens at, in points.
const WIDTH: f32 = fixtures::WINDOW_W;
const HEIGHT: f32 = fixtures::WINDOW_H;
/// The Metal headless renderer renders at 2x; the kit's own capture asserts the same.
const PIXEL_SCALE: u32 = 2;

/// Fixtures whose picture carries no chrome at all (design language §6: captured, past the
/// release hint): their capture must be one colour, where every other must have two or more.
const ZERO_CHROME: &[&str] = &["hud-captured"];

struct SnapshotView {
    screen: Screen,
    ui: Ui,
    /// The system appearance this pass stands in for (the person's theme is the default,
    /// `System`): browse surfaces draw in it, session surfaces dark.
    system: Appearance,
    /// How it is laid out: the desktop form, or Couch mode's TV form (`fixtures::is_couch`).
    layout: crate::theme::Layout,
}

impl Render for SnapshotView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The controls' places are this frame's: none is left from a frame drawn before.
        crate::theme::forget_placed();
        crate::theme::sync_layout(self.layout, window, cx);
        // Couch mode is dark in every theme (the TV form is dark only), as a session surface.
        crate::theme::sync(cx, self.system, self.screen.is_session() || self.layout.tv);
        screens::render(&self.screen, &self.ui, cx)
    }
}

/// The two passes every fixture is drawn in (§6: dark and light snapshots of every screen), and
/// the file name each writes: `<name>.png` dark, `<name>-light.png` light.
const PASSES: [(Appearance, &str); 2] = [(Appearance::Dark, ""), (Appearance::Light, "-light")];

/// The screens drawn again with text at the largest size (§6: text at 135 % truncates no primary
/// title or control label), as `<name>-t135` in both themes: Home, the library, a game page,
/// Account (its Appearance section, where the size is picked) and the HUD's bar; and two screens with
/// text fields: the sign-in form and the search page.
pub const TEXT_LARGEST: &[&str] = &[
    "home-loaded",
    "library-loaded",
    "game-loaded",
    "account-appearance",
    "hud-bar",
    "sign-in-error",
    "library-search",
];

/// The file-name mark of the largest-text pass.
const TEXT_LARGEST_MARK: &str = "-t135";

/// The text passes `fixture` is drawn in: its own size, and the largest for [`TEXT_LARGEST`].
fn text_passes(fixture: &str) -> Vec<(f32, &'static str)> {
    let mut passes = vec![(1.0, "")];
    if TEXT_LARGEST.contains(&fixture) {
        passes.push((crate::design::tokens::TEXT_SCALE_LARGEST, TEXT_LARGEST_MARK));
    }
    passes
}

/// One rendered PNG.
#[derive(Debug)]
pub struct Rendered {
    /// The file's stem: the fixture's name, `-light` after it for the light pass.
    pub name: String,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    /// How many distinct colours the image has. A screen that did not draw is one.
    pub distinct_colors: usize,
    /// It drew blurred glass (`crate::glass`), listed in [`GLASS_LIST`]. Every screen is compared
    /// across Macs within [`GLASS_TOLERANCE`]; glass is where GPUs round apart most.
    pub glass: bool,
}

/// The file in a render directory that names the screens drawing blurred glass, one PNG file
/// name a line, for the record (the gate and the regen script compare every screen within
/// [`GLASS_TOLERANCE`]).
pub const GLASS_LIST: &str = "glass.list";

/// How far a channel of any screen may move between GPUs: glass most, antialiasing too (README,
/// "Screen snapshots").
pub const GLASS_TOLERANCE: u8 = 1;

/// The GPU and the OS the renderer draws on, for the run's output: screens may differ by
/// [`GLASS_TOLERANCE`] between them.
pub fn renderer_host() -> String {
    let gpu = metal::Device::system_default()
        .map_or_else(|| "no Metal device".into(), |d| d.name().to_owned());
    let os = objc2_foundation::NSProcessInfo::processInfo()
        .operatingSystemVersionString()
        .to_string();
    format!("GPU {gpu}, macOS {os}")
}

/// Whether two PNG files decode to pixels no channel of which differs by more than `tolerance`.
pub fn near_pixels(a: &Path, b: &Path, tolerance: u8) -> Result<bool> {
    let decode = |path: &Path| -> Result<image::RgbaImage> {
        Ok(image::open(path)
            .with_context(|| format!("decode {}", path.display()))?
            .to_rgba8())
    };
    let (a, b) = (decode(a)?, decode(b)?);
    Ok(a.dimensions() == b.dimensions()
        && a.as_raw()
            .iter()
            .zip(b.as_raw())
            .all(|(x, y)| x.abs_diff(*y) <= tolerance))
}

/// Record in `out_dir`'s [`GLASS_LIST`] which of `rendered` drew glass (other names kept).
fn write_glass_list(out_dir: &Path, rendered: &[Rendered]) -> Result<()> {
    let path = out_dir.join(GLASS_LIST);
    let mut names: std::collections::BTreeSet<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    for shot in rendered {
        let file = format!("{}.png", shot.name);
        if shot.glass {
            names.insert(file);
        } else {
            names.remove(&file);
        }
    }
    let text: String = names.into_iter().map(|name| name + "\n").collect();
    std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))
}

/// Which screens are drawn light too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lights {
    /// The key screens ([`committed_light`]): the committed set.
    Key,
    /// Every screen.
    All,
}

/// The screens whose light file is committed (README, "Screen snapshots"): Home, the library, a
/// game page, launch options, every Account section and its dialogs, sign-in, add-server, the
/// servers list, and one loader and one HUD (they show session surfaces stay dark).
pub fn committed_light(fixture: &str) -> bool {
    const KEY: &[&str] = &[
        "home-loaded",
        "library-loaded",
        "library-loaded-w800",
        "game-loaded",
        "options-default",
        "options-solid",
        "sign-in-empty",
        "add-server-empty",
        "servers-list",
        "loader-step-2",
        "hud-bar",
    ];
    // A form variant (`-pad`, `-phone`, `-tv`) is dark only: the set shows each screen on the
    // other forms, not in both themes.
    !fixtures::is_form_variant(fixture)
        && (KEY.contains(&fixture) || fixture.starts_with("account-"))
}

/// Whether the light file of `stem` (a fixture's name, `-t135` after it for the largest-text
/// pass) is drawn with `lights`: the largest-text screens always are (they are few and key).
fn light_drawn(lights: Lights, fixture: &str, stem: &str) -> bool {
    lights == Lights::All || committed_light(fixture) || stem.ends_with(TEXT_LARGEST_MARK)
}

/// The file stems a run with `lights` writes (no `only`), sorted: for [`Lights::Key`], the
/// committed set.
pub fn file_names(lights: Lights) -> Vec<String> {
    let mut names: Vec<String> = fixtures::all()
        .iter()
        .flat_map(|fixture| {
            text_passes(fixture.name)
                .into_iter()
                .flat_map(move |(_, mark)| {
                    let stem = format!("{}{mark}", fixture.name);
                    let light =
                        light_drawn(lights, fixture.name, &stem).then(|| format!("{stem}-light"));
                    std::iter::once(stem).chain(light)
                })
        })
        .collect();
    names.sort();
    names
}

/// Whether two PNG files decode to the same pixels (the regen script keeps the base's bytes for
/// an image that did not change).
pub fn same_pixels(a: &Path, b: &Path) -> Result<bool> {
    let decode = |path: &Path| -> Result<image::RgbaImage> {
        Ok(image::open(path)
            .with_context(|| format!("decode {}", path.display()))?
            .to_rgba8())
    };
    let (a, b) = (decode(a)?, decode(b)?);
    Ok(a.dimensions() == b.dimensions() && a.as_raw() == b.as_raw())
}

/// Render every fixture dark, and light where `lights` says (or only the files whose fixture name
/// or file stem contains `only`: `--only home-loaded` draws both for a key screen, dark only for
/// another; naming a light file, `--only library-art-light`, draws it whatever `lights` says),
/// into `out_dir`.
pub fn render_all(out_dir: &Path, only: Option<&str>, lights: Lights) -> Result<Vec<Rendered>> {
    std::fs::create_dir_all(out_dir).with_context(|| format!("create {}", out_dir.display()))?;
    // On stderr, so a run's log names the GPU its glass screens were drawn on.
    crate::log_line!("photon-snapshots: drawing on {}", renderer_host());

    // The platform exists only to hand over its text system; the app runs on `TestPlatform`.
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        Ok(MetalHeadlessRenderer::try_new().map(|renderer| {
            let renderer: Box<dyn PlatformHeadlessRenderer> = Box::new(renderer);
            renderer
        }))
    });
    cx.update(|app| {
        crate::theme::install(app);
        // Each pass is the system's appearance with the theme "Match system", so the light pass
        // draws light (the default theme is Dark).
        crate::theme::set_preference(app, crate::design::ThemeChoice::System);
        screens::bind_keys(app);
        // A repeating animation (the art skeleton's pulse) is drawn at its first frame, so a PNG
        // does not depend on when it was taken: what a person with Reduce Motion on sees.
        app.set_reduce_motion(true);
    });
    // The bundled faces must be in the text system, or every heading and figure would fall back
    // to the platform face without a word.
    let names = cx.update(|app| app.text_system().all_font_names());
    for face in crate::theme::bundled_faces() {
        if !names.iter().any(|name| name == face) {
            bail!("the bundled face {face} is not loaded");
        }
    }

    let mut rendered = Vec::new();
    for fixture in fixtures::all() {
        for (text, mark) in text_passes(fixture.name) {
            let stem = format!("{}{mark}", fixture.name);
            let mut dark_image = None;
            for (system, suffix) in PASSES {
                let name = format!("{stem}{suffix}");
                if only.is_some_and(|only| !fixture.name.contains(only) && !name.contains(only)) {
                    continue;
                }
                let light_wanted = light_drawn(lights, fixture.name, &stem)
                    || only.is_some_and(|only| name == only);
                if system == Appearance::Light && !light_wanted {
                    continue;
                }
                let path = out_dir.join(format!("{name}.png"));
                crate::glass::begin_frame();
                let image = shoot(&mut cx, &fixture, system, text)
                    .with_context(|| format!("render {name}"))?;
                let glass = !crate::glass::take_frame().is_empty();
                // §6: session surfaces are dark in both themes, so their light file is the dark one;
                // so is Couch mode's (the TV form is dark only).
                if fixture.screen.is_session()
                    || fixtures::form(fixture.name) == crate::device::Form::Tv
                {
                    match (system, &dark_image) {
                        (Appearance::Dark, _) => dark_image = Some(image.clone()),
                        (Appearance::Light, Some(dark)) if *dark != image => {
                            bail!("{name}: a session surface drawn light");
                        }
                        _ => {}
                    }
                }
                let (width, height) = image.dimensions();
                let distinct_colors = distinct_colors(&image);
                image
                    .save(&path)
                    .with_context(|| format!("write {}", path.display()))?;
                rendered.push(Rendered {
                    name,
                    path,
                    width,
                    height,
                    distinct_colors,
                    glass,
                });
            }
        }
    }
    if rendered.is_empty() {
        bail!("no fixture matches {:?}", only.unwrap_or_default());
    }
    write_glass_list(out_dir, &rendered)?;
    Ok(rendered)
}

/// How many distinct colours `image` has, counted to 65. A screen that did not draw is one.
fn distinct_colors(image: &image::RgbaImage) -> usize {
    let mut colors = std::collections::HashSet::new();
    for pixel in image.pixels() {
        colors.insert(pixel.0);
        if colors.len() > 64 {
            break;
        }
    }
    colors.len()
}

/// Draw `fixture` with the system in `system`, and hold it to the renderer's assertions: at most
/// one ring, on the focused element; the window's size; zero chrome where §6 asks for none, else
/// something drawn.
fn shoot(
    cx: &mut HeadlessAppContext,
    fixture: &Fixture,
    system: Appearance,
    text: f32,
) -> Result<image::RgbaImage> {
    crate::theme::take_rings();
    let image = capture(cx, fixture, system, text)?;
    let name = fixture.name;
    // One target (§2): at most one ring on screen, and only on the focused element.
    let rings = crate::theme::take_rings();
    if rings.len() > 1 {
        bail!("{name}: {} rings drawn: {rings:?}", rings.len());
    }
    match (rings.first(), &fixture.focused) {
        (Some(ring), Focused::Element(focused)) if !crate::elements::rings_for(ring, focused) => {
            bail!("{name}: the ring is on {ring}, focus on {focused}");
        }
        // Nothing focused: no ring at all.
        (Some(ring), Focused::Nothing) => {
            bail!("{name}: a ring on {ring} with nothing focused");
        }
        _ => {}
    }
    let (width, height) = image.dimensions();
    let wide = window_width(name);
    let tall = window_height(name);
    if (width, height) != (wide as u32 * PIXEL_SCALE, tall as u32 * PIXEL_SCALE) {
        bail!("{name}: captured {width}x{height}");
    }
    let distinct_colors = distinct_colors(&image);
    if ZERO_CHROME.contains(&name) {
        // §6: captured, past the release hint, nothing is drawn over the picture (the
        // snapshot's flat stand-in for it), so the capture must be exactly one colour.
        if distinct_colors != 1 {
            bail!("{name}: chrome drawn over a captured picture ({distinct_colors} colours)");
        }
    } else if distinct_colors < 2 {
        bail!("{name}: the capture is a single colour (nothing drew)");
    }
    Ok(image)
}

/// What `fixture`'s library tiles show: its art decoded from the in-tree images at the cover's 2x
/// width, as the app's cache would hand it over; or the skeleton; or nothing (placeholders).
fn fixture_art(fixture: &Fixture) -> Result<Art> {
    let art = page_fixture_art(fixture)?;
    let Screen::Frame(screens::Frame {
        palette: Some(palette),
        ..
    }) = &fixture.screen
    else {
        return Ok(art);
    };
    let width = quasar_client_core::artwork::backing_px(
        crate::theme::metrics::PALETTE_COVER_W,
        PIXEL_SCALE as f32,
    );
    let mut set = screens::ArtSet::clone(&art);
    for row in palette.rows() {
        if let (Some(app_id), Some(shown)) =
            (row.app_id, shown(fixture.art, row.art.as_ref(), width)?)
        {
            set.tiles.entry(app_id).or_insert(shown);
        }
    }
    Ok(std::rc::Rc::new(set))
}

fn page_fixture_art(fixture: &Fixture) -> Result<Art> {
    if let Screen::Frame(screens::Frame {
        page: screens::Page::Home(home),
        ..
    }) = &fixture.screen
    {
        return home_art(fixture.art, home);
    }
    if let Screen::Frame(screens::Frame {
        page: screens::Page::Game(game),
        ..
    }) = &fixture.screen
    {
        return game_art(fixture.art, game);
    }
    // The loader and the failure card: the game's hero art behind the scrim.
    if let Screen::Session(session) = &fixture.screen {
        let width = quasar_client_core::artwork::backing_px(WIDTH, PIXEL_SCALE as f32);
        let hero = shown(fixture.art, session.art.as_ref(), width)?;
        // Switch game's covers, at their tile size.
        let cover = quasar_client_core::artwork::backing_px(
            crate::theme::hud::GAME_TILE_W,
            PIXEL_SCALE as f32,
        );
        let mut tiles = std::collections::HashMap::new();
        for game in session.hud.iter().flat_map(|hud| &hud.games) {
            if let Some(art) = shown(fixture.art, game.art.as_ref(), cover)? {
                tiles.insert(game.app_id, art);
            }
        }
        return Ok(std::rc::Rc::new(screens::ArtSet {
            hero,
            tiles,
            accent: accent(fixture.art, session.art.as_ref(), width)?,
            ..Default::default()
        }));
    }
    let Some(library) = fixture.screen.library() else {
        return Ok(Art::default());
    };
    let tile =
        crate::model::grid::Layout::new(&[], screens::default_grid_width(library)).tile_width;
    let width = quasar_client_core::artwork::backing_px(tile, PIXEL_SCALE as f32);
    let mut tiles = std::collections::HashMap::new();
    for item in &library.items {
        let shown = match (fixture.art.base(), &item.art) {
            (FixtureArt::None, _) => continue,
            (_, None) => TileArt::Placeholder,
            (FixtureArt::Loading, Some(_)) => TileArt::Loading,
            (_, Some(asset)) => {
                let path = Path::new(fixtures::ARTWORK_DIR).join(asset.as_str());
                let bytes =
                    std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
                let decoded = quasar_client_core::artwork::decode(&bytes, width)
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("decode {}", path.display()))?;
                TileArt::Image(Arc::new(crate::view::render_image(decoded)))
            }
        };
        tiles.insert(item.id, shown);
    }
    let focused = match fixture.focused {
        fixtures::Focused::Element(id) => Some(id),
        _ => None,
    };
    let subject = fixture.screen.library_subject(focused);
    Ok(std::rc::Rc::new(screens::ArtSet {
        tiles,
        accent: accent(
            fixture.art,
            subject.and_then(|item| item.art.as_ref()),
            width,
        )?,
        ..Default::default()
    }))
}

/// The in-tree image for `asset`, decoded for a slot `width` device pixels wide, as the cache
/// would hand it over; or the skeleton, or nothing.
fn shown(
    art: FixtureArt,
    asset: Option<&quasar_client_core::artwork::ArtAsset>,
    width: u32,
) -> Result<Option<TileArt>> {
    Ok(Some(match (art.base(), asset) {
        (FixtureArt::None, _) => return Ok(None),
        (_, None) => TileArt::Placeholder,
        (FixtureArt::Loading, Some(_)) => TileArt::Loading,
        (_, Some(asset)) => {
            let path = Path::new(fixtures::ARTWORK_DIR).join(asset.as_str());
            let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
            let decoded = quasar_client_core::artwork::decode(&bytes, width)
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("decode {}", path.display()))?;
            TileArt::Image(Arc::new(crate::view::render_image(decoded)))
        }
    }))
}

/// A stage's logo for `art`: as the rest of the art, except in the two logo fixtures: still
/// loading, or decoded so small (a 10-pixel slot) that it is below the legible size.
fn logo(
    art: FixtureArt,
    asset: Option<&quasar_client_core::artwork::ArtAsset>,
    width: u32,
) -> Result<Option<TileArt>> {
    match art {
        FixtureArt::LogoLoading => shown(FixtureArt::Loading, asset, width),
        FixtureArt::LogoTiny => shown(FixtureArt::Loaded, asset, 10),
        other => shown(other, asset, width),
    }
}

/// The accent the cache would keep with `asset`'s image (core's `ArtAccent`, read from the
/// decoded pixels), when the fixture's art is loaded.
fn accent(
    art: FixtureArt,
    asset: Option<&quasar_client_core::artwork::ArtAsset>,
    width: u32,
) -> Result<Option<quasar_client_core::artwork::ArtAccent>> {
    let (FixtureArt::Loaded, Some(asset)) = (art.base(), asset) else {
        return Ok(None);
    };
    let path = Path::new(fixtures::ARTWORK_DIR).join(asset.as_str());
    let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let decoded = quasar_client_core::artwork::decode(&bytes, width)
        .map_err(anyhow::Error::msg)
        .with_context(|| format!("decode {}", path.display()))?;
    Ok(quasar_client_core::artwork::ArtAccent::extract(
        decoded.width,
        decoded.height,
        &decoded.rgba,
    ))
}

/// What Home's rail tiles, hero and logo show for `art`.
fn home_art(art: FixtureArt, home: &screens::Home) -> Result<Art> {
    use quasar_client_core::artwork::backing_px;
    let scale = PIXEL_SCALE as f32;
    let tile_px = backing_px(crate::model::home::TILE_W, scale);
    let mut set = screens::ArtSet::default();
    for rail in &home.rails {
        for tile in &rail.tiles {
            if let Some(shown) = shown(art, tile.art.as_ref(), tile_px)? {
                set.tiles.insert(tile.app_id, shown);
            }
        }
    }
    if let screens::HeroPanel::Featured(featured) = &home.hero {
        set.hero = shown(art, featured.art.as_ref(), backing_px(WIDTH, scale))?;
        set.accent = accent(art, featured.art.as_ref(), backing_px(WIDTH, scale))?;
        if featured.logo.is_some() {
            set.logo = logo(art, featured.logo.as_ref(), backing_px(320.0, scale))?;
        }
    }
    Ok(std::rc::Rc::new(set))
}

/// What a game page's hero, logo and More like this tiles show for `art`.
fn game_art(art: FixtureArt, game: &screens::Game) -> Result<Art> {
    use quasar_client_core::artwork::backing_px;
    let scale = PIXEL_SCALE as f32;
    let tile_px = backing_px(crate::model::home::TILE_W, scale);
    let mut set = screens::ArtSet::default();
    if let Some(rail) = &game.related {
        for tile in &rail.tiles {
            if let Some(shown) = shown(art, tile.art.as_ref(), tile_px)? {
                set.tiles.insert(tile.app_id, shown);
            }
        }
    }
    if game.art.is_some() {
        set.hero = shown(art, game.art.as_ref(), backing_px(WIDTH, scale))?;
        set.accent = accent(art, game.art.as_ref(), backing_px(WIDTH, scale))?;
    }
    if game.logo.is_some() {
        set.logo = logo(art, game.logo.as_ref(), backing_px(400.0, scale))?;
    }
    Ok(std::rc::Rc::new(set))
}

/// The window a fixture is drawn in: [`WIDTH`], or `NNN` points for a name ending `-wNNN` (the
/// strip at a narrower window: `scripts/check/check-photon-macos.sh` takes the width from it).
pub fn window_width(name: &str) -> f32 {
    fixtures::window_width(name).unwrap_or(WIDTH)
}

/// The window's height: [`HEIGHT`], or `NNN` points for a name ending `-hNNN` (after any `-wNNN`:
/// a phone's `-phone-w852-h393`; the check script takes it from the name too).
pub fn window_height(name: &str) -> f32 {
    fixtures::window_height(name).unwrap_or(HEIGHT)
}

fn capture(
    cx: &mut HeadlessAppContext,
    fixture: &Fixture,
    system: Appearance,
    text: f32,
) -> Result<image::RgbaImage> {
    // The kit keeps input state by element id in thread-locals; a fixture starts from none.
    gpui_ui_kit::input::clear_all_input_states();

    let focus_slot: std::rc::Rc<std::cell::RefCell<Option<Focus>>> = Default::default();
    let screen = fixture.screen.clone();
    let focused = fixture.focused;
    let art = fixture_art(fixture)?;
    let slot = std::rc::Rc::clone(&focus_slot);
    let wide = window_width(fixture.name);
    let keyboard = fixtures::keyboard(fixture.name);
    let tall = window_height(fixture.name);
    let form = fixtures::form(fixture.name);
    // Couch mode and a `-tv` form variant: the TV layout, its chrome, dark only.
    let couch = form == crate::device::Form::Tv;
    let layout = if form == crate::device::Form::Mac {
        crate::theme::Layout::DESKTOP
    } else {
        crate::theme::Layout::of(form, wide, tall)
    }
    .with_text(text);
    // Before the `Ui` is made: Couch mode's chrome reads lengths at this layout.
    crate::theme::set_layout(layout);
    // The system's contrast settings: Reduce Transparency for a `-solid` fixture, else none.
    cx.update(|app| {
        app.set_global(crate::theme::HighContrast(crate::design::Contrast {
            increase: false,
            reduce_transparency: fixtures::reduce_transparency(fixture.name),
        }))
    });
    cx.update(|app| crate::theme::set_viewport(size(px(wide), px(tall)), app));
    let session = screen.is_session() || couch;
    // The open shelf's content depth, as the first draw measures it.
    let shelf: std::rc::Rc<std::cell::Cell<Option<f64>>> = Default::default();
    let measured = std::rc::Rc::clone(&shelf);
    let handle = cx.open_window(size(px(wide), px(tall)), move |_, app: &mut App| {
        // What the frame draws in, settled before the `Ui` (the beam's appearance) is made.
        let appearance = crate::theme::sync(app, system, session);
        let mut actions = Actions::inert();
        actions.shelf_fit = Some(std::rc::Rc::new(move |_, depth, _| {
            measured.set(Some(depth))
        }));
        let ui = Ui {
            actions,
            focus: Focus::new(app),
            chrome: match form {
                crate::device::Form::Tv => screens::Chrome::couch(),
                // No traffic lights on a pad or a phone.
                crate::device::Form::Pad | crate::device::Form::Phone => screens::Chrome::desktop(),
                _ => screens::Chrome::macos(),
            },
            // Couch mode is the Mac's window with the TV's layout: its model is the Mac's.
            form: if fixtures::is_couch(fixture.name) {
                crate::device::Form::Mac
            } else {
                form
            },
            ring: screens::Ring {
                appearance,
                strip_faded: match focused {
                    Focused::Element(id) => crate::view::strip_faded(&screen, Some(id)),
                    _ => false,
                },
                ..match focused {
                    Focused::Element(id) => screens::Ring::on(id),
                    _ => screens::Ring::none(),
                }
            },
            art,
            keyboard: keyboard.clone(),
        };
        *slot.borrow_mut() = Some(ui.focus.clone());
        app.new(|_| SnapshotView {
            screen,
            ui,
            system,
            layout,
        })
    })?;
    let any: AnyWindowHandle = handle.into();
    let focus = focus_slot
        .borrow()
        .clone()
        .context("window did not build")?;

    let target = match fixture.focused {
        Focused::Nothing => None,
        Focused::Address => Some(focus.address),
        Focused::Email => Some(focus.email),
        Focused::Remember => Some(focus.remember),
        Focused::Dialog => Some(focus.dialog),
        Focused::Element(id) => Some(cx.update(|app| {
            gpui_ui_kit::Button::focus_handle_for(gpui::SharedString::from(id), app)
        })),
    };
    // Draw once so the focus handles are in the frame, focus, draw again for the focus ring.
    cx.update_window(any, |_, window, app| {
        let _ = window.draw(app);
    })?;
    // A shelf fits its content, as in the app: the room the first draw measured. Drawn twice
    // more, as the app's next frames are: the second reads the fitted shelf's scroll extent
    // (whether it still overflows, and so shows its fade).
    if let Some(depth) = shelf.get() {
        handle.update(cx, |view, _, _| {
            fixtures::fit_shelf(&mut view.screen, depth)
        })?;
        for _ in 0..2 {
            handle.update(cx, |_, _, cx| cx.notify())?;
            cx.update_window(any, |_, window, app| {
                let _ = window.draw(app);
            })?;
        }
    }
    if let Some(target) = target {
        cx.update_window(any, |_, window, app| window.focus(&target, app))?;
        // A list scrolls to the row focused in it on the frame after (`game_view::option_reveal`).
        cx.update_window(any, |_, window, app| {
            let _ = window.draw(app);
        })?;
    }
    // The pointer over an element: its hover styles show on the next draw.
    if let Some((x, y)) = fixtures::hover(fixture.name) {
        cx.update_window(any, |_, window, app| {
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position: gpui::point(px(x), px(y)),
                    pressed_button: None,
                    modifiers: gpui::Modifiers::default(),
                }),
                app,
            );
            let _ = window.draw(app);
        })?;
    }
    let image = cx.update_window(any, |_, window, app| {
        let _ = window.draw(app);
        window.render_to_image()
    })??;
    cx.update_window(any, |_, window, _| window.remove_window())?;
    Ok(image)
}
