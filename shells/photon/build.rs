//! Generates the design-token constants from two JSON files, so no colour, length or duration is
//! hand-copied into the shell:
//!
//! - `design/tokens.json`: the Quasar web client's tokens (generated, see
//!   `scripts/design/README.md`), the base;
//! - `design/photon.tokens.json`: the hand-authored Photon overlay (beam, glow, Play, motion, form
//!   scale, faces; `docs/spec/photon-design-language.md` §3.1).
//!
//! Two files are written to `OUT_DIR`, both GPUI-free (`src/design.rs` includes them):
//!
//! - `tokens.rs`, the dark theme (the default) and everything theme-independent:
//!   - every `color` token as `pub const NAME: u32 = 0xRRGGBBAA;` (sRGB, gamut-clipped, alpha
//!     included); an overlay colour is a `ref` to another token of the same theme (its alpha
//!     optionally replaced) or an `oklch` value, converted here;
//!   - every `length` token with a `px` value as `pub const NAME: f32` (CSS px = points);
//!   - the overlay's `motion` and `metrics`: durations as `u64` milliseconds, curves as
//!     `[f32; 4]` cubic-bezier numbers, plain numbers and lengths as `f32`;
//!   - the overlay's faces as `&str` family names, its font files, and its form scale profiles
//!     as `crate::design::FormScale` values;
//!   - the light map (`LIGHT_BY_VALUE`, `LIGHT_BY_RGB`, `COLOR_TOKENS`): every dark colour's
//!     light value, which `design::light_of` reads so a view that names a dark token draws its
//!     light value on a light surface (delta 12). Every dark value stays exact: a dark value shared
//!     by tokens whose light values differ names the light value of one of them (the overlay's
//!     `light-prefers` first), and the others are listed in `SHADOWED` ([`distinguish`]);
//! - `tokens_light.rs`, the light theme's colours and lengths, the same names.
//!
//! Names are the token names upper-cased with `-` as `_` (`surf-canvas` → `SURF_CANVAS`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use serde_json::{Map, Value};

fn ident(name: &str) -> String {
    name.to_uppercase().replace('-', "_")
}

/// oklch to gamma-encoded sRGB, gamut-clipped (Björn Ottosson's OKLab matrices, as
/// `scripts/dev/oklch-to-srgb.py`).
fn oklch_to_srgb(l: f64, c: f64, h: f64) -> [f64; 3] {
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548 * b;
    let (l3, m3, s3) = (l_.powi(3), m_.powi(3), s_.powi(3));
    let linear = [
        4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3,
        -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701 * s3,
    ];
    linear.map(|x| {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        }
    })
}

fn pack(rgb: [f64; 3], alpha: f64) -> u32 {
    let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    channel(rgb[0]) << 24 | channel(rgb[1]) << 16 | channel(rgb[2]) << 8 | channel(alpha)
}

/// A base token's packed sRGB.
fn base_color(token: &Value) -> u32 {
    let srgb = &token["srgb"];
    let get = |key: &str| srgb[key].as_f64().unwrap_or(0.0);
    pack([get("r"), get("g"), get("b")], get("a"))
}

/// A dark key and its light value, sorted by the key.
type Table = Vec<(u32, u32)>;

/// One generated constant of a theme.
enum Token {
    /// A colour: its name, its doc line, its packed value, and whether the overlay defines it.
    Color {
        name: String,
        doc: String,
        packed: u32,
        overlay: bool,
    },
    /// A length (CSS px = points).
    Length { name: String, doc: String, px: f64 },
}

/// One theme: the base tokens, then the overlay's colours resolved against them, in source order.
///
/// `follows` (the overlay's `light-follows`, light theme only) names base tokens the web client
/// keeps dark in both themes (its game page is dark over art) that Photon draws over a light
/// stage: each takes the named token's value instead.
fn theme(
    base: &Map<String, Value>,
    overlay: Option<&Map<String, Value>>,
    follows: Option<&Map<String, Value>>,
    label: &str,
) -> Vec<Token> {
    let mut colors: BTreeMap<String, u32> = BTreeMap::new();
    let mut out = Vec::new();
    for (name, token) in base {
        let css = token["css"].as_str().unwrap_or_default();
        match token["type"].as_str() {
            Some("color") => {
                let packed = base_color(token);
                colors.insert(name.clone(), packed);
                out.push(Token::Color {
                    name: name.clone(),
                    doc: format!("`--{name}`: {css}"),
                    packed,
                    overlay: false,
                });
            }
            Some("length") => {
                if let Some(px) = token["px"].as_f64() {
                    out.push(Token::Length {
                        name: name.clone(),
                        doc: format!("`--{name}`: {css}"),
                        px,
                    });
                }
            }
            _ => {}
        }
    }
    for (name, token) in overlay.into_iter().flatten() {
        assert!(
            !colors.contains_key(name),
            "photon.tokens.json {label}.{name} shadows a base token"
        );
        assert_eq!(
            token["type"], "color",
            "{label}.{name}: only colours are themed"
        );
        let (packed, doc) = if let Some(target) = token["ref"].as_str() {
            let packed = *colors
                .get(target)
                .unwrap_or_else(|| panic!("{label}.{name}: no token `{target}` to refer to"));
            match token["alpha"].as_f64() {
                Some(alpha) => (
                    packed & 0xffff_ff00 | (alpha.clamp(0.0, 1.0) * 255.0).round() as u32,
                    format!("`{target}` at alpha {alpha}"),
                ),
                None => (packed, format!("`{target}`")),
            }
        } else {
            let o = &token["oklch"];
            let get = |key: &str| o[key].as_f64().unwrap_or(0.0);
            let rgb = oklch_to_srgb(get("l"), get("c"), get("h"));
            let alpha = o["alpha"].as_f64().unwrap_or(1.0);
            (
                pack(rgb, alpha),
                format!("oklch({} {} {} / {alpha})", get("l"), get("c"), get("h")),
            )
        };
        colors.insert(name.clone(), packed);
        out.push(Token::Color {
            name: name.clone(),
            doc: format!("Photon `{name}`: {doc}"),
            packed,
            overlay: true,
        });
    }
    for (name, target) in follows
        .into_iter()
        .flatten()
        .filter(|(name, _)| !name.starts_with('$'))
    {
        let target = target.as_str().expect("light-follows names a token");
        let value = *colors
            .get(target)
            .unwrap_or_else(|| panic!("light-follows.{name}: no token `{target}`"));
        let token = out
            .iter_mut()
            .find(|token| matches!(token, Token::Color { name: n, .. } if n == name))
            .unwrap_or_else(|| panic!("light-follows.{name}: no such colour"));
        if let Token::Color { doc, packed, .. } = token {
            *doc = format!("{doc}; Photon draws it as `{target}` (light-follows)");
            *packed = value;
        }
    }
    out
}

/// A theme's constants as Rust.
fn emit(tokens: &[Token]) -> String {
    let mut out = String::new();
    for token in tokens {
        match token {
            Token::Color {
                name, doc, packed, ..
            } => writeln!(
                out,
                "/// {doc}\n#[allow(dead_code)]\npub const {}: u32 = 0x{packed:08x};",
                ident(name)
            ),
            Token::Length { name, doc, px } => writeln!(
                out,
                "/// {doc}\n#[allow(dead_code)]\npub const {}: f32 = {px:.1};",
                ident(name)
            ),
        }
        .unwrap();
    }
    out
}

/// Two tokens sharing a dark value (or a dark rgb) whose light values differ: the one the light
/// lookup gives its value to, and the one it shadows.
struct Shadow {
    shadowed: String,
    winner: String,
}

/// The light lookup's tables, built without changing a dark value (delta 12), so the dark theme
/// draws exactly the base's and the overlay's values.
///
/// Two maps must be functions: the dark packed value to the light packed value (a token drawn as
/// it is), and the dark rgb to the light rgb (a token whose alpha the view replaced). Some dark
/// values are shared by tokens whose light values differ (`surf-raised` / `pop-bg`, `core` /
/// `ink-0`, `fg-strong` / `play-fill`, …). Each shared key goes to one token, taken in a fixed
/// order: the overlay's `light-prefers` (the tokens the views read), then base tokens before
/// overlay refs, tokens the light theme changes before those it keeps, opaque before
/// translucent, the shorter, more basic name. Every other token on that key is shadowed: a view
/// that names it would draw the winner's light value, so the views never name one
/// (`design::tests::no_view_names_a_shadowed_token`). Returns the two tables, each sorted by its
/// key, and the shadows of each.
fn distinguish(
    dark: &[Token],
    light: &[Token],
    prefers: &[String],
) -> (Table, Table, Vec<Shadow>, Vec<Shadow>) {
    let light_of: BTreeMap<&str, u32> = light
        .iter()
        .filter_map(|token| match token {
            Token::Color { name, packed, .. } => Some((name.as_str(), *packed)),
            Token::Length { .. } => None,
        })
        .collect();
    for name in prefers {
        assert!(
            light_of.contains_key(name.as_str()),
            "light-prefers names `{name}`, no colour token"
        );
    }
    let mut order: Vec<(bool, bool, bool, bool, usize, String, u32)> = dark
        .iter()
        .filter_map(|token| match token {
            Token::Color {
                name,
                packed,
                overlay,
                ..
            } => Some((
                !prefers.contains(name),
                *overlay,
                light_of.get(name.as_str()) == Some(packed),
                packed & 0xff != 0xff,
                name.len(),
                name.clone(),
                *packed,
            )),
            Token::Length { .. } => None,
        })
        .collect();
    order.sort();
    let mut by_value: BTreeMap<u32, (u32, String)> = BTreeMap::new();
    let mut by_rgb: BTreeMap<u32, (u32, String)> = BTreeMap::new();
    let (mut value_shadows, mut rgb_shadows) = (Vec::new(), Vec::new());
    for (_, _, _, _, _, name, value) in order {
        let light = *light_of
            .get(name.as_str())
            .unwrap_or_else(|| panic!("tokens.json: `{name}` has no light value"));
        for (table, key, light, shadows) in [
            (&mut by_value, value, light, &mut value_shadows),
            (&mut by_rgb, value >> 8, light >> 8, &mut rgb_shadows),
        ] {
            match table.get(&key) {
                None => {
                    table.insert(key, (light, name.clone()));
                }
                Some((l, winner)) if *l != light => shadows.push(Shadow {
                    shadowed: name.clone(),
                    winner: winner.clone(),
                }),
                Some(_) => {}
            }
        }
    }
    let table = |map: BTreeMap<u32, (u32, String)>| -> Table {
        map.into_iter()
            .map(|(key, (light, _))| (key, light))
            .collect()
    };
    (table(by_value), table(by_rgb), value_shadows, rgb_shadows)
}

/// The tables `design::light_of` searches, and every colour token's pair for the tests.
fn light_tables(
    dark: &[Token],
    light: &[Token],
    (by_value, by_rgb): (&Table, &Table),
    (value_shadows, rgb_shadows): (&[Shadow], &[Shadow]),
) -> String {
    let pairs = |table: &Table| -> String {
        table
            .iter()
            .map(|(d, l)| format!("(0x{d:08x}, 0x{l:08x})"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let shadows = |list: &[Shadow]| -> String {
        list.iter()
            .map(|shadow| format!("({:?}, {:?})", shadow.shadowed, shadow.winner))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let light_of: BTreeMap<&str, u32> = light
        .iter()
        .filter_map(|token| match token {
            Token::Color { name, packed, .. } => Some((name.as_str(), *packed)),
            Token::Length { .. } => None,
        })
        .collect();
    let names: Vec<String> = dark
        .iter()
        .filter_map(|token| match token {
            Token::Color {
                name, packed: d, ..
            } => Some(format!(
                "({name:?}, 0x{d:08x}, 0x{:08x})",
                light_of[name.as_str()]
            )),
            Token::Length { .. } => None,
        })
        .collect();
    format!(
        "/// Every colour token's dark packed value and its light one, sorted by the dark value \
         (`design::light_of`).\n#[allow(dead_code)]\npub const LIGHT_BY_VALUE: &[(u32, u32)] = &[{}];\n\
         /// Every colour token's dark rgb (`value >> 8`) and its light rgb, sorted by the dark \
         rgb: a token whose alpha the view replaced.\n#[allow(dead_code)]\npub const LIGHT_BY_RGB: &[(u32, u32)] = &[{}];\n\
         /// Every colour token: its name, dark value and light value.\n#[allow(dead_code)]\npub const COLOR_TOKENS: &[(&str, u32, u32)] = &[{}];\n\
         /// The tokens whose dark value names another token's light value: (shadowed, winner). \
         /// No view names a shadowed token.\n#[allow(dead_code)]\npub const SHADOWED: &[(&str, &str)] = &[{}];\n\
         /// The tokens whose dark rgb names another token's light rgb (a view that replaces the \
         /// alpha of one draws the winner's light rgb): (shadowed, winner).\n#[allow(dead_code)]\npub const RGB_SHADOWED: &[(&str, &str)] = &[{}];\n",
        pairs(by_value),
        pairs(by_rgb),
        names.join(", "),
        shadows(value_shadows),
        shadows(rgb_shadows),
    )
}

/// The overlay's theme-independent groups.
fn shared(overlay: &Value) -> String {
    let mut out = String::new();
    for group in ["motion", "metrics"] {
        for (name, token) in overlay[group].as_object().into_iter().flatten() {
            let id = ident(name);
            let line = match token["type"].as_str() {
                Some("duration") => {
                    let ms = token["ms"].as_u64().expect("duration ms");
                    format!("/// Photon `{name}`: {ms} ms\npub const {id}: u64 = {ms};")
                }
                Some("curve") => {
                    let b: Vec<f64> = token["bezier"]
                        .as_array()
                        .expect("curve bezier")
                        .iter()
                        .map(|v| v.as_f64().expect("bezier number"))
                        .collect();
                    assert_eq!(b.len(), 4, "{name}: a curve has four numbers");
                    format!(
                        "/// Photon `{name}`: cubic-bezier({}, {}, {}, {})\npub const {id}: [f32; 4] = [{:?}, {:?}, {:?}, {:?}];",
                        b[0], b[1], b[2], b[3], b[0] as f32, b[1] as f32, b[2] as f32, b[3] as f32
                    )
                }
                Some("length") => {
                    let px = token["px"].as_f64().expect("length px");
                    format!("/// Photon `{name}`: {px} pt\npub const {id}: f32 = {px:.1};")
                }
                Some("number") => {
                    let value = token["value"].as_f64().expect("number value");
                    format!(
                        "/// Photon `{name}`: {value}\npub const {id}: f32 = {:?};",
                        value as f32
                    )
                }
                other => panic!("photon.tokens.json {group}.{name}: unknown type {other:?}"),
            };
            writeln!(out, "#[allow(dead_code)]\n{line}").unwrap();
        }
    }
    for (name, token) in overlay["faces"].as_object().into_iter().flatten() {
        let family = token["family"].as_str().expect("face family");
        writeln!(
            out,
            "/// Photon `{name}`\n#[allow(dead_code)]\npub const {}: &str = {family:?};",
            ident(name)
        )
        .unwrap();
    }
    let files: Vec<&str> = overlay["font-files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| v.as_str().expect("font file name"))
        .collect();
    writeln!(
        out,
        "/// The bundled font files (`shells/photon/resources/fonts`).\n#[allow(dead_code)]\npub const FONT_FILES: &[&str] = &{files:?};"
    )
    .unwrap();
    for (name, form) in overlay["forms"].as_object().into_iter().flatten() {
        let num = |key: &str| {
            form[key]
                .as_f64()
                .unwrap_or_else(|| panic!("forms.{name}.{key}"))
        };
        writeln!(
            out,
            "/// Photon form `{name}`\n#[allow(dead_code)]\npub const FORM_{}: crate::design::FormScale = crate::design::FormScale {{ scale: {:?}, min_target: {:?}, min_row: {:?}, pad_side: {:?}, pad_top: {:?}, pad_side_narrow: {:?}, tile_min: {:?}, gap: {:?}, columns: {} }};",
            ident(name),
            num("scale") as f32,
            num("min-target") as f32,
            num("min-row") as f32,
            num("pad-side") as f32,
            num("pad-top") as f32,
            num("pad-side-narrow") as f32,
            num("tile-min") as f32,
            num("gap") as f32,
            num("columns") as u32,
        )
        .unwrap();
    }
    out
}

fn read(path: &std::path::Path) -> Value {
    println!("cargo:rerun-if-changed={}", path.display());
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The platform layer's backend (`src/platform/mod.rs`), one `cfg` per backend:
///
/// - `photon_macos`: macOS with the `platform-macos` feature (the default);
/// - `photon_apple_mobile`: iOS and tvOS (the hosts are `apple-mobile/`'s);
/// - `photon_linux`: Linux with the `platform-linux` feature (a default) and without
///   `platform-stub` (the Wayland host, `linux_app.rs`). On Linux the stub wins when it is asked
///   for, so the Linux CI job's `--no-default-features --features platform-stub` still checks
///   the stub;
/// - `photon_stub`: any other build, only when it asks for the stub with the `platform-stub`
///   feature (the portable check, the Linux CI job). macOS's backend wins over it.
///
/// A target with no backend and no `platform-stub` sets none of them, and `platform/mod.rs`
/// stops the build with a `compile_error!` rather than handing it the stub silently.
/// `photon_keychain` marks the Keychain as the secure store (both Apple backends).
fn platform_cfgs() {
    for cfg in [
        "photon_macos",
        "photon_apple_mobile",
        "photon_android",
        "photon_linux",
        "photon_stub",
        "photon_keychain",
    ] {
        println!("cargo::rustc-check-cfg=cfg({cfg})");
    }
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let feature = |name: &str| std::env::var_os(format!("CARGO_FEATURE_{name}")).is_some();
    let backend = match target_os.as_str() {
        "macos" if feature("PLATFORM_MACOS") => Some("photon_macos"),
        "ios" | "tvos" => Some("photon_apple_mobile"),
        "android" => Some("photon_android"),
        "linux" if feature("PLATFORM_LINUX") && !feature("PLATFORM_STUB") => Some("photon_linux"),
        _ => None,
    };
    match backend {
        Some(backend) => {
            println!("cargo::rustc-cfg={backend}");
            // The Keychain is the Apple backends' secure store.
            if matches!(backend, "photon_macos" | "photon_apple_mobile") {
                println!("cargo::rustc-cfg=photon_keychain");
            }
        }
        None if feature("PLATFORM_STUB") => println!("cargo::rustc-cfg=photon_stub"),
        None => {}
    }
}

fn main() {
    platform_cfgs();
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let base = read(&manifest.join("../../design/tokens.json"));
    let overlay = read(&manifest.join("../../design/photon.tokens.json"));
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("out dir"));

    let header = "// Generated by shells/photon/build.rs from design/tokens.json and design/photon.tokens.json. Do not edit.\n";
    let themes = ["dark", "light"].map(|name| {
        let base_theme = base["themes"][name]
            .as_object()
            .unwrap_or_else(|| panic!("tokens.json has themes.{name}"));
        let follows = (name == "light")
            .then(|| overlay["light-follows"].as_object())
            .flatten();
        theme(
            base_theme,
            overlay["themes"][name].as_object(),
            follows,
            name,
        )
    });
    let [dark, light] = themes;
    let prefers: Vec<String> = overlay["light-prefers"]["tokens"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|name| {
            name.as_str()
                .expect("light-prefers names a token")
                .to_owned()
        })
        .collect();
    let (by_value, by_rgb, value_shadows, rgb_shadows) = distinguish(&dark, &light, &prefers);
    let mut out = String::from(header);
    out.push_str(&emit(&dark));
    out.push_str(&shared(&overlay));
    out.push_str(&light_tables(
        &dark,
        &light,
        (&by_value, &by_rgb),
        (&value_shadows, &rgb_shadows),
    ));
    std::fs::write(out_dir.join("tokens.rs"), out).expect("write tokens");
    let mut out = String::from(header);
    out.push_str(&emit(&light));
    std::fs::write(out_dir.join("tokens_light.rs"), out).expect("write tokens");
}
