//! VoiceOver evidence (design language §6, accessibility: every interactive id has a label and
//! role; reading order = visual order; status changes polite, terminal errors assertive once):
//! the key screens are drawn offscreen and the accessibility tree the toolkit registered while
//! drawing them is dumped, in the order it was built, to `docs/evidence/a11y-tree/<name>.txt`;
//! and the native tree gpui hands VoiceOver for the same frame, in its reading order (depth
//! first), to `<name>.native.txt`.
//!
//! The kit's tree (`gpui_ui_kit::AccessibilityTree`) is platform-neutral, built as the screen is
//! built. The native tree (AccessKit) is built from the same calls (`apply_native_accessibility`,
//! the same role and name, and the element id as `AXIdentifier`) as the elements prepaint. gpui
//! builds it only while an assistive client is connected, which a headless test platform never
//! is; `GPUI_A11Y_ACTIVE=1` (gpui's `test-support`) builds it as though one were. So these are the
//! trees' contents and order, not a recording of VoiceOver itself.
//!
//! Checked on every screen:
//! - every node a person can reach or is told about (buttons, fields, checkboxes, links, images,
//!   regions, alerts, statuses) has a name;
//! - every interactive id `elements()` lists is drawn with a role (the windowed grids' tiles
//!   apart: only those drawn), and every drawn one is listed;
//! - reading order: the interactive nodes come in the focus map's order (the order keys and a
//!   controller walk, which follows the layout), on the frame's screens, within the page and
//!   within the strip; and, in both trees, the strip comes first (§6: visual order, #393), every
//!   one of its nodes before any node of the page or of a layer over it. The strip is painted
//!   after the page (the page scrolls under its glass), but built and prepainted before it
//!   (`screens::framed`);
//! - a layer over the frame (the palette, a toast, the couch prompt) is read after the strip and
//!   the page, its nodes together, in both trees (`reading_layers`); the open account menu right
//!   after the avatar that opens it, before the page (#548);
//! - a modal panel over the frame (the launch options, the palette, the couch prompt): only its own
//!   controls are checked, as in `element_ids` (the page stays drawn behind its scrim);
//! - an alert is assertive and a status polite, each once.
//!
//! Each dump must equal the committed file; `PHOTON_A11Y_BLESS=1` rewrites them.

use std::sync::Arc;

use gpui::{
    px, size, AnyWindowHandle, App, AppContext as _, Context, ElementId, HeadlessAppContext,
    IntoElement, Platform as _, PlatformHeadlessRenderer, Render, Window,
};
use gpui_macos::metal_renderer::MetalHeadlessRenderer;
use gpui_ui_kit::{AccessibilityNode, AccessibilityTree, AriaLive, AriaRole, AriaState};
use photon::elements::{self, ElementKind};
use photon::screens::{self, Actions, Focus, Screen, Ui};

/// The key screens: the forms before the frame, Home, the library, a game page and its launch
/// options, Account (a section, Appearance, a refused save, a confirm dialog), the layers over the
/// frame (the palette, the account menu, a toast, the couch prompt), the loader, its failure card,
/// the HUD's bar, and a session with its menu closed, without and with the input.
const KEY: &[&str] = &[
    "add-server-empty",
    "sign-in-empty",
    "servers-list",
    "home-loaded",
    "library-loaded",
    "game-loaded",
    "options-default",
    "account-profile",
    "account-appearance",
    "account-save-failed",
    "account-signout-confirm",
    "library-palette",
    "frame-account-menu",
    "frame-toast",
    "couch-leave",
    "loader-step-2",
    "loader-failure",
    "hud-bar",
    "hud-pill-bottom",
    "hud-captured",
];

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/evidence/a11y-tree");

struct View {
    screen: Screen,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        screens::render(&self.screen, &self.ui, cx)
    }
}

/// The tree registered while drawing `screen`, in the order it was built.
/// The tree registered while drawing `screen`, in the order it was built, and the announcements
/// (alerts and statuses: id and words) the next frame of the same window registers, drawn from a
/// fresh tree: a node that keeps its id and words across a rebuild is not announced again.
fn tree(
    cx: &mut HeadlessAppContext,
    screen: &Screen,
) -> (Vec<AccessibilityNode>, Vec<(String, String)>, Vec<Native>) {
    gpui_ui_kit::input::clear_all_input_states();
    cx.update(|app| app.set_global(AccessibilityTree::new()));
    let screen = screen.clone();
    let handle = cx
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
            photon::theme::sync(app, photon::design::Appearance::Dark, screen.is_session());
            let ui = Ui {
                actions: Actions::inert(),
                focus: Focus::new(app),
                chrome: screens::Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View { screen, ui })
        })
        .expect("open the window");
    let any: AnyWindowHandle = handle.into();
    cx.update_window(any, |_, window, app| {
        let _ = window.draw(app);
    })
    .expect("draw");
    let native = cx
        .update_window(any, |_, window, _| window.debug_a11y_tree_json())
        .expect("read the native tree")
        .expect("gpui built a native tree (GPUI_A11Y_ACTIVE=1)");
    let native = native_order(&native);
    let nodes: Vec<AccessibilityNode> = cx.update(|app| {
        app.global::<AccessibilityTree>()
            .nodes_in_order()
            .into_iter()
            .cloned()
            .collect()
    });
    cx.update(|app| app.set_global(AccessibilityTree::new()));
    cx.update_window(any, |_, window, app| {
        window.refresh();
        let _ = window.draw(app);
    })
    .expect("draw again");
    let again = cx.update(|app| {
        announcements(
            &app.global::<AccessibilityTree>()
                .nodes_in_order()
                .into_iter()
                .cloned()
                .collect::<Vec<_>>(),
        )
    });
    cx.update_window(any, |_, window, _| window.remove_window())
        .expect("close the window");
    (nodes, again, native)
}

/// A node of the native tree: its depth, role, name and element id.
struct Native {
    depth: usize,
    role: String,
    label: String,
    id: String,
}

/// The native tree, from gpui's JSON of it, depth first from the root: the order VoiceOver reads.
fn native_order(json: &str) -> Vec<Native> {
    let tree: serde_json::Value = serde_json::from_str(json).expect("the native tree's JSON");
    let nodes = &tree["nodes"];
    let mut order = Vec::new();
    let mut stack: Vec<(usize, String)> =
        vec![(0, tree["root"].as_str().expect("a root").to_owned())];
    while let Some((depth, key)) = stack.pop() {
        let node = &nodes[&key];
        // `Name("nav.home")`: the element's own id.
        let id = node["element_id"]
            .as_str()
            .map(|id| {
                id.strip_prefix("Name(\"")
                    .and_then(|id| id.strip_suffix("\")"))
                    .unwrap_or(id)
                    .to_owned()
            })
            .unwrap_or_default();
        order.push(Native {
            depth,
            role: node["aria"]["role"].as_str().unwrap_or_default().to_owned(),
            label: node["aria"]["label"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            id,
        });
        if let Some(children) = node["children"].as_array() {
            for child in children.iter().rev() {
                stack.push((depth + 1, child.as_str().expect("a child key").to_owned()));
            }
        }
    }
    order
}

/// The words that a screen reader is given where the focus rests in a session: with the focus on the
/// picture, the native tree's focus is a node that says them, and it offers no press (#493).
fn focus_at_rest(cx: &mut HeadlessAppContext, screen: &Screen) -> serde_json::Value {
    let screen = screen.clone();
    let handle = cx
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
            let ui = Ui {
                actions: Actions::inert(),
                focus: Focus::new(app),
                chrome: screens::Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View { screen, ui })
        })
        .expect("open the window");
    let any: AnyWindowHandle = handle.into();
    let json = cx
        .update_window(any, |_, window, app| {
            let picture = gpui_ui_kit::Button::focus_handle_for(elements::SESSION_VIDEO, app);
            window.focus(&picture, app);
            let _ = window.draw(app);
            let json = window.debug_a11y_tree_json();
            window.remove_window();
            json
        })
        .expect("draw")
        .expect("gpui built a native tree (GPUI_A11Y_ACTIVE=1)");
    let tree: serde_json::Value = serde_json::from_str(&json).expect("the native tree's JSON");
    tree["nodes"][tree["gpui_focus"].as_str().expect("a focus")].clone()
}

/// One line a native node, indented by its depth: its role, its name and its id.
fn native_line(node: &Native) -> String {
    format!(
        "{}{:<12} {:?}  #{}",
        "  ".repeat(node.depth),
        node.role,
        node.label,
        node.id
    )
}

/// Whether `id` is the strip's: Back, the destinations, search, the account avatar, and the
/// strip's own containers.
fn in_strip(id: &str) -> bool {
    id == "nav" || id.starts_with("nav.") || id.starts_with("frame.") || id.starts_with("strip.")
}

/// The layer over the page that `name` draws, by its nodes' ids: the palette, the account menu,
/// a toast, the couch prompt. `None`: no layer.
fn overlay_of(name: &str) -> Option<fn(&str) -> bool> {
    match name {
        "library-palette" => Some(|id| id == "palette" || id.starts_with("palette.")),
        "frame-account-menu" => Some(|id| {
            matches!(
                id,
                "identity"
                    | elements::FRAME_ACCOUNT_SETTINGS
                    | elements::FRAME_CHANGE_SERVER
                    | elements::FRAME_SIGN_OUT
            )
        }),
        "frame-toast" => Some(|id| id == "toast" || id.starts_with("toast.")),
        "couch-leave" => Some(|id| id == "couch-leave" || id.starts_with("couch.")),
        "account-signout-confirm" => {
            Some(|id| id == "account.dialog.panel" || id.starts_with("account.confirm."))
        }
        _ => None,
    }
}

/// Whether `name`'s layer is modal: the page stays drawn behind its scrim, but only the layer's own
/// controls are listed (`elements()`) and checked, as for the launch options.
fn modal(name: &str) -> bool {
    matches!(
        name,
        "library-palette" | "couch-leave" | "account-signout-confirm"
    )
}

/// Whether `name`'s layer is read before the page: the open account menu, right after the strip's
/// last item, the avatar that opens it. A screen reader's step takes the focus along, and the menu
/// closes when the focus leaves it, so behind the page nobody got to it step by step (#548).
fn read_before_the_page(name: &str) -> bool {
    name == "frame-account-menu"
}

/// Reading order = visual order (#393): the strip, then the page, then the layer over them
/// (`overlay_of`; before the page where `read_before_the_page`), each read whole: no node of a
/// later part comes before one of an earlier part, so a layer's nodes are read together. `ids` in
/// reading order; nodes without an id (the window) are skipped.
///
/// `whole` false checks only that the strip comes first (the page and the layer as one part): the
/// kit's tree is in registration order, and a kit control (`Button`, `Input`) registers as it is
/// laid out, after the screen is built, while Photon's own controls (the strip's and the account
/// menu's items, the palette's rows) register as they are built; so there a page's kit button can
/// follow a layer's row. The native tree is built at prepaint, in the element tree's order.
fn reading_layers(name: &str, tree: &str, ids: &[&str], whole: bool) -> Vec<String> {
    let overlay = overlay_of(name);
    let early = read_before_the_page(name);
    // Photon's own controls make up the account menu: its place holds in both trees.
    let whole = whole || early;
    let part = |id: &str| {
        if overlay.is_some_and(|overlay| overlay(id)) {
            if whole && !early {
                2
            } else {
                1
            }
        } else if in_strip(id) {
            0
        } else if early {
            2
        } else {
            1
        }
    };
    let ids: Vec<&str> = ids.iter().copied().filter(|id| !id.is_empty()).collect();
    let parts = if early {
        ["strip", "layer over them", "page"]
    } else {
        ["strip", "page", "layer over them"]
    };
    let mut problems = Vec::new();
    for (index, wanted) in parts.iter().enumerate() {
        let needed = index < 2 || (whole && overlay.is_some());
        if needed && !ids.iter().any(|id| part(id) == index) {
            problems.push(format!("{name}: no {wanted} in the {tree} tree"));
        }
    }
    if let Some(at) = (1..ids.len()).find(|&at| part(ids[at]) < part(ids[at - 1])) {
        problems.push(format!(
            "{name}: in the {tree} tree, the {}'s {} is read after the {}'s {}",
            parts[part(ids[at])],
            ids[at],
            parts[part(ids[at - 1])],
            ids[at - 1]
        ));
    }
    problems
}

/// A layer's controls are read in the focus map's order, in the native tree.
fn layer_follows_the_map(name: &str, screen: &Screen, ids: &[&str]) -> Option<String> {
    let overlay = overlay_of(name)?;
    let map: Vec<String> = elements::focus_map(screen)
        .spots
        .into_iter()
        .map(|spot| spot.id)
        .filter(|id| overlay(id))
        .collect();
    let read: Vec<&str> = ids
        .iter()
        .copied()
        .filter(|id| map.iter().any(|spot| spot == id))
        .collect();
    (read != map).then(|| {
        format!(
            "{name}: the layer's reading order differs from the focus map\n  tree: {read:?}\n  map:  {map:?}"
        )
    })
}

/// The alerts and statuses among `nodes`: id and words.
fn announcements(nodes: &[AccessibilityNode]) -> Vec<(String, String)> {
    nodes
        .iter()
        .filter(|node| matches!(node.props.role, AriaRole::Alert | AriaRole::Status))
        .map(|node| (id_of(node), node.label.to_string()))
        .collect()
}

/// How many alerts and statuses each key screen announces (§6: terminal errors once).
fn announced(name: &str) -> (usize, usize) {
    match name {
        "account-save-failed" | "loader-failure" | "frame-toast" => (1, 0),
        _ => (0, 0),
    }
}

fn id_of(node: &AccessibilityNode) -> String {
    match &node.element_id {
        ElementId::Name(name) => name.to_string(),
        other => format!("{other:?}"),
    }
}

fn interactive(role: AriaRole) -> bool {
    matches!(
        role,
        AriaRole::Button | AriaRole::Textbox | AriaRole::Checkbox | AriaRole::Link
    )
}

/// One line a node: its role, its name, its id, its states and its politeness.
fn line(node: &AccessibilityNode) -> String {
    let mut line = format!(
        "{:<10} {:?}  #{}",
        node.props.role.as_str(),
        node.label.to_string(),
        id_of(node)
    );
    for state in &node.props.states {
        let state = match state {
            AriaState::Checked(on) => format!("checked={on}"),
            AriaState::Pressed(on) => format!("pressed={on}"),
            AriaState::Expanded(on) => format!("expanded={on}"),
            AriaState::Selected(on) => format!("selected={on}"),
            AriaState::Mixed => "mixed".into(),
            AriaState::Disabled => "disabled".into(),
            AriaState::Hidden => "hidden".into(),
            AriaState::Modal => "modal".into(),
        };
        line.push_str(&format!("  [{state}]"));
    }
    if let Some(live) = node.props.live {
        let live = match live {
            AriaLive::Off => "off",
            AriaLive::Polite => "polite",
            AriaLive::Assertive => "assertive",
        };
        line.push_str(&format!("  live={live}"));
    }
    line
}

/// The windowed grids' tiles: drawn near the viewport only, listed whether drawn or not.
fn is_tile(id: &str) -> bool {
    id.starts_with("library.app.")
        || id.starts_with("game.related.")
        || (id.starts_with("home.")
            && id.ends_with(".open")
            && id != elements::HOME_HERO_OPEN
            && id != elements::HOME_OPEN_LIBRARY)
}

fn check(name: &str, screen: &Screen, nodes: &[AccessibilityNode]) -> Vec<String> {
    let mut problems = Vec::new();
    for node in nodes {
        let named = !node.label.trim().is_empty();
        let told = interactive(node.props.role)
            || matches!(
                node.props.role,
                AriaRole::Img | AriaRole::Region | AriaRole::Alert | AriaRole::Status
            );
        if told && !named {
            problems.push(format!("{name}: {} has no name", id_of(node)));
        }
        match node.props.role {
            AriaRole::Alert if node.props.live != Some(AriaLive::Assertive) => {
                // The kit's own alerts carry no politeness; the role is assertive on macOS.
                if node.props.live.is_some() {
                    problems.push(format!("{name}: alert {} is not assertive", id_of(node)));
                }
            }
            AriaRole::Status if node.props.live != Some(AriaLive::Polite) => {
                problems.push(format!("{name}: status {} is not polite", id_of(node)));
            }
            _ => {}
        }
    }
    let mut drawn: Vec<String> = nodes
        .iter()
        .filter(|node| interactive(node.props.role))
        .map(id_of)
        .collect();
    // A tile's Play (`<tile>.launch`) is drawn inside the tile (`<tile>.open`): the native tree
    // reads the tile, then its Play. The kit registers a node once its children are built, so the
    // Play registers first; put it back after its tile.
    let mut index = 0;
    while index < drawn.len() {
        let moved = drawn[index]
            .strip_suffix(".launch")
            .map(|tile| format!("{tile}.open"))
            .filter(|open| is_tile(open))
            .and_then(|open| drawn.iter().position(|id| *id == open))
            .filter(|open| *open > index);
        match moved {
            Some(open) => {
                let launch = drawn.remove(index);
                drawn.insert(open, launch);
            }
            None => index += 1,
        }
    }
    if matches!(
        screen,
        Screen::Frame(screens::Frame { page: screens::Page::Game(game), .. }) if game.options.is_some()
    ) {
        drawn.retain(|id| id.starts_with("game.options."));
    }
    // The other modal layers likewise: only their own controls are listed.
    if let (true, Some(overlay)) = (modal(name), overlay_of(name)) {
        drawn.retain(|id| overlay(id));
    }
    let mut seen = std::collections::BTreeSet::new();
    for id in &drawn {
        if !seen.insert(id) {
            problems.push(format!("{name}: {id} is in the tree twice"));
        }
    }
    let listed: Vec<String> = elements::elements(screen)
        .into_iter()
        .filter(|element| element.kind != ElementKind::Surface)
        .map(|element| element.id)
        .collect();
    for id in &listed {
        if !is_tile(id) && !drawn.contains(id) {
            problems.push(format!(
                "{name}: {id} is listed but has no node with a role"
            ));
        }
    }
    for id in &drawn {
        if !listed.contains(id) {
            problems.push(format!("{name}: {id} is drawn but not listed"));
        }
    }
    // Reading order: the frame's focus map is the order keys and a controller walk.
    if matches!(screen, Screen::Frame(_)) {
        let map: Vec<String> = elements::focus_map(screen)
            .spots
            .into_iter()
            .map(|spot| spot.id)
            .collect();
        // Within each part: the strip and the page. A layer over them (a toast, which the map
        // lists first and the trees read last) is checked in the native tree
        // (`layer_follows_the_map`): see `reading_layers` for why not in the kit's.
        let overlay = overlay_of(name);
        let part = |id: &&String| {
            if overlay.is_some_and(|overlay| overlay(id)) {
                2
            } else if id.starts_with("nav.") || id.starts_with("frame.") {
                0
            } else {
                1
            }
        };
        for wanted in 0..2 {
            let in_tree: Vec<&String> = drawn
                .iter()
                .filter(|id| map.contains(id) && part(id) == wanted)
                .collect();
            let in_map: Vec<&String> = map
                .iter()
                .filter(|id| drawn.contains(id) && part(id) == wanted)
                .collect();
            if in_tree != in_map {
                problems.push(format!(
                    "{name}: reading order differs from the focus map\n  tree: {in_tree:?}\n  map:  {in_map:?}"
                ));
            }
        }
        let ids: Vec<String> = nodes.iter().map(id_of).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        problems.extend(reading_layers(name, "kit's", &ids, false));
    }
    problems
}

// A harness-less test: its report and summary line are the point.
#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() {
    // Build the native tree as though VoiceOver were connected (read once, at the first frame).
    std::env::set_var("GPUI_A11Y_ACTIVE", "1");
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
        photon::theme::install(app);
        screens::bind_keys(app);
    });
    let bless = std::env::var("PHOTON_A11Y_BLESS").is_ok_and(|value| value == "1");
    let fixtures = photon::fixtures::all();
    let mut problems = Vec::new();
    for name in KEY {
        let fixture = fixtures
            .iter()
            .find(|fixture| fixture.name == *name)
            .unwrap_or_else(|| panic!("no fixture {name}"));
        let (nodes, again, native) = tree(&mut cx, &fixture.screen);
        problems.extend(check(name, &fixture.screen, &nodes));
        if matches!(fixture.screen, Screen::Frame(_)) {
            let ids: Vec<&str> = native.iter().map(|node| node.id.as_str()).collect();
            problems.extend(reading_layers(name, "native", &ids, true));
            problems.extend(layer_follows_the_map(name, &fixture.screen, &ids));
        }
        let first = announcements(&nodes);
        let count = |role: AriaRole| nodes.iter().filter(|n| n.props.role == role).count();
        let counted = (count(AriaRole::Alert), count(AriaRole::Status));
        if counted != announced(name) {
            problems.push(format!(
                "{name}: {counted:?} alerts and statuses, expected {:?}",
                announced(name)
            ));
        }
        if first != again {
            problems.push(format!(
                "{name}: the announcements change when the frame is rebuilt (announced again)\n  first: {first:?}\n  again: {again:?}"
            ));
        }
        let dumps = [
            (
                format!("{DIR}/{name}.txt"),
                nodes
                    .iter()
                    .map(|node| line(node) + "\n")
                    .collect::<String>(),
            ),
            (
                format!("{DIR}/{name}.native.txt"),
                native
                    .iter()
                    .map(|node| native_line(node) + "\n")
                    .collect::<String>(),
            ),
        ];
        for (path, dump) in dumps {
            if bless {
                std::fs::create_dir_all(DIR).expect("create the dump directory");
                std::fs::write(&path, &dump).expect("write the dump");
            } else {
                let committed = std::fs::read_to_string(&path).unwrap_or_default();
                if committed != dump {
                    problems.push(format!(
                        "{name}: the tree differs from {path} (PHOTON_A11Y_BLESS=1 rewrites it)"
                    ));
                }
            }
        }
    }
    for (name, says) in [
        (
            "hud-pill-bottom",
            "The game does not have the keyboard and mouse.",
        ),
        ("hud-captured", "Input captured."),
    ] {
        let fixture = fixtures.iter().find(|fixture| fixture.name == name);
        let node = focus_at_rest(&mut cx, &fixture.expect("a fixture").screen);
        let id = node["element_id"].as_str().unwrap_or_default();
        let label = node["aria"]["label"].as_str().unwrap_or_default();
        if !id.contains(elements::SESSION_PLACE) || !label.contains(says) {
            problems.push(format!("{name}: the focus at rest is on {node}"));
        }
        if node.to_string().contains("Click") {
            problems.push(format!(
                "{name}: the place of the focus offers a press: {node}"
            ));
        }
    }
    if !problems.is_empty() {
        for problem in &problems {
            eprintln!("{problem}");
        }
        panic!("{} accessibility problems", problems.len());
    }
    println!(
        "a11y tree: {} key screens dumped, named, listed and in reading order",
        KEY.len()
    );
}
