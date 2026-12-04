//! The catalogue mode: a library of N made-up apps (up to [`MAX_APPS`]) generated from a seed, with
//! play history, highlights, favourites, storage and full-size artwork to match, for testing how
//! a client behaves with a library of hundreds or thousands of titles.
//!
//! Everything is a function of `(apps, seed)`: the same pair gives the same names, ids, fields
//! and artwork names on every machine. Names are procedural (made-up place names and plain
//! words), never a real title. The mix is what a real library has, with the contract's edge
//! cases on purpose: long names, names in other scripts, duplicates, a leading "The" or digit,
//! apps with no cover, no hero, no logo or no art at all, desktops and launchers (no art, as the
//! real artwork service gives them), Steam-derived tiles under a launcher, empty genres and
//! unknown store facts, pinned profiles, and titles added this week.
//!
//! The artwork is drawn on demand ([`crate::genart`]) and kept on disk by the server, so a
//! 5000-app catalogue costs nothing until a client asks for an image. Its names are the SHA-256
//! of a descriptor, not of the bytes (the bytes are not known until drawn): the client never
//! checks, and the names stay unguessable-looking, fixed per seed and distinct between seeds.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::artwork::{sha256_hex, ArtKind};
use crate::genart::{Format, GenArt, Rng};
use crate::real::RealApp;

/// Where an artwork file's bytes come from.
#[derive(Debug, Clone, PartialEq)]
pub enum ArtSource {
    /// Drawn on demand.
    Generated(GenArt),
    /// A file in the local real-catalogue cache (`--real`), never in the repository.
    File {
        path: std::path::PathBuf,
        kind: ArtKind,
        format: Format,
    },
}

/// The largest catalogue.
pub const MAX_APPS: usize = 5000;
/// The sizes the docs and scripts name.
pub const PRESETS: [usize; 4] = [50, 500, 2000, 5000];
/// `GET /v1/apps` page size in catalogue mode.
pub const PAGE_SIZE: usize = 100;
/// The default seed.
pub const DEFAULT_SEED: u64 = 1;

/// Which catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogueSpec {
    pub apps: usize,
    pub seed: u64,
    /// Real names and art from the local cache `fake-quasar-sgdb` fills (`--real`), instead of
    /// made-up ones. Dev only: never in a test, a bundle or a committed snapshot.
    pub real: bool,
}

impl CatalogueSpec {
    /// `{"apps": N, "seed": S?, "real": bool?}`, as `POST /__fake/scenario`'s `catalogue` key carries it.
    pub fn from_json(value: &Value) -> Result<CatalogueSpec, String> {
        let apps = value["apps"]
            .as_u64()
            .ok_or_else(|| "catalogue.apps must be a whole number".to_owned())?;
        let apps = usize::try_from(apps).unwrap_or(usize::MAX);
        if apps == 0 || apps > MAX_APPS {
            return Err(format!("catalogue.apps must be 1 to {MAX_APPS}"));
        }
        let seed = match &value["seed"] {
            Value::Null => DEFAULT_SEED,
            seed => seed
                .as_u64()
                .ok_or_else(|| "catalogue.seed must be a whole number".to_owned())?,
        };
        let real = match &value["real"] {
            Value::Null => false,
            real => real
                .as_bool()
                .ok_or_else(|| "catalogue.real must be true or false".to_owned())?,
        };
        Ok(CatalogueSpec { apps, seed, real })
    }

    pub fn to_json(self) -> Value {
        json!({"apps": self.apps, "seed": self.seed, "real": self.real})
    }
}

/// A generated library.
pub struct Catalogue {
    pub spec: CatalogueSpec,
    /// `AppListItem`s in `GET /v1/apps` order (oldest `added_at` first).
    pub items: Vec<Value>,
    index: HashMap<String, usize>,
    pub play_history: Value,
    pub highlights: Value,
    pub storage: Value,
    /// The ids favourited at the start.
    pub favourites: HashSet<String>,
    /// Artwork file name (`<sha256>.<ext>`) to where its bytes come from.
    pub art: HashMap<String, ArtSource>,
    /// The most-played apps, most first: `GET /v1/sessions`' history names these.
    pub played: Vec<String>,
}

impl Catalogue {
    pub fn get(&self, id: &str) -> Option<&Value> {
        self.index.get(id).map(|&at| &self.items[at])
    }

    /// The page at `cursor` (`None`: the first) and the next page's cursor.
    pub fn page(&self, cursor: Option<&str>) -> Option<Value> {
        let start = match cursor {
            None => 0,
            Some(cursor) => {
                let (seed, offset) = cursor.strip_prefix("catalogue-")?.split_once('-')?;
                if seed.parse::<u64>().ok()? != self.spec.seed {
                    return None;
                }
                let offset: usize = offset.parse().ok()?;
                if offset == 0 || offset >= self.items.len() || !offset.is_multiple_of(PAGE_SIZE) {
                    return None;
                }
                offset
            }
        };
        let end = (start + PAGE_SIZE).min(self.items.len());
        let next = (end < self.items.len()).then(|| format!("catalogue-{}-{end}", self.spec.seed));
        Some(json!({"items": self.items[start..end], "next_cursor": next}))
    }

    /// A made-up catalogue (`spec.real` is ignored: see [`Catalogue::generate_with`]).
    pub fn generate(spec: CatalogueSpec) -> Catalogue {
        Catalogue::generate_with(spec, &[])
    }

    /// The catalogue `spec` names. With `real` apps (the local cache's list, most popular first),
    /// the games are those, in order, with their names, appids, store facts and cached art; a
    /// crop the cache lacks is drawn, and game slots past the list's end are made up.
    pub fn generate_with(spec: CatalogueSpec, real: &[RealApp]) -> Catalogue {
        let mut real_games = real.iter();
        let mut rng = Rng::new(spec.seed.wrapping_mul(0x2545_F491_4F6C_DD1D) ^ spec.apps as u64);
        let now = chrono::Utc::now();
        let n = spec.apps;
        // One launcher per 500 apps (at least one), and a desktop per 250, spread through.
        let launchers = n.div_ceil(500).max(1).min(n);
        let desktops = (n / 250).max(usize::from(n >= 20));
        let mut kinds = vec!["game"; n];
        for i in 0..launchers {
            kinds[(i * 499 + 3) % n] = "launcher";
        }
        for i in 0..desktops {
            let at = (i * 251 + 11) % n;
            if kinds[at] == "game" {
                kinds[at] = "desktop";
            }
        }
        let ids: Vec<String> = (0..n).map(|_| uuid_from(&mut rng)).collect();
        let launcher_ids: Vec<&String> = (0..n)
            .filter(|&i| kinds[i] == "launcher")
            .map(|i| &ids[i])
            .collect();

        // Added over the last three years, oldest first; the last few this week.
        let span_secs = 3 * 365 * 86_400_i64;
        let mut added: Vec<i64> = (0..n)
            .map(|_| rng.below(span_secs as usize) as i64)
            .collect();
        added.sort_unstable_by(|a, b| b.cmp(a));
        let fresh = (n / 100).clamp(1, 12);
        for (k, secs) in added.iter_mut().rev().take(fresh).enumerate() {
            *secs = (k as i64 + 1) * 7_200 + rng.below(3_600) as i64;
        }

        let mut names = Names::new(&mut rng);
        let mut items = Vec::with_capacity(n);
        let mut art = HashMap::new();
        let mut index = HashMap::new();
        let mut favourites = HashSet::new();
        let mut appids = HashSet::new();
        for i in 0..n {
            let kind = kinds[i];
            let name = match kind {
                "launcher" => format!(
                    "Library Launcher {}",
                    launcher_ids
                        .iter()
                        .position(|id| **id == ids[i])
                        .unwrap_or(0)
                        + 1
                ),
                "desktop" => format!("Desktop {}", i / 251 + 1),
                _ => String::new(),
            };
            let real_app = if kind == "game" {
                real_games.next()
            } else {
                None
            };
            let name = match real_app {
                Some(app) => app.name.clone(),
                None if name.is_empty() => names.next(&mut rng, i),
                None => name,
            };
            let game = kind == "game";
            // Steam: derived tiles under a launcher (most), tagged manual apps, and plain ones.
            let roll = rng.unit();
            let (source, parent) = if kind == "launcher" {
                ("steam", None)
            } else if !game {
                ("", None)
            } else if roll < 0.62 {
                (
                    "steam",
                    Some(launcher_ids[rng.below(launcher_ids.len())].clone()),
                )
            } else if roll < 0.85 {
                ("steam", None)
            } else {
                ("", None)
            };
            // A real title is a Steam title, by its own appid.
            let source = if real_app.is_some() { "steam" } else { source };
            let external_id = if let Some(app) = real_app {
                app.appid.to_string()
            } else if source == "steam" && kind == "game" {
                loop {
                    let id = 10_000 + rng.below(3_400_000) as u64;
                    if appids.insert(id) {
                        break id.to_string();
                    }
                }
            } else {
                String::new()
            };
            let added_at = now - chrono::Duration::seconds(added[i]);
            let favourite = game && rng.chance(0.03);
            if favourite {
                favourites.insert(ids[i].clone());
            }
            let mut item = json!({
                "id": ids[i],
                "name": name,
                "description": description(&mut rng, &name, kind),
                "kind": kind,
                "parent_app_id": parent,
                "cover_url": null,
                "hero_url": null,
                "logo_url": null,
                "icon_url": null,
                "genres": if game { genres(&mut rng) } else { json!([]) },
                "developer": null,
                "publisher": null,
                "release_date": null,
                "controller_support": null,
                "added_at": crate::routes::rfc3339(added_at),
                "external_source": source,
                "external_id": external_id,
                "favourite": favourite,
                "default_width": 1920,
                "default_height": 1080,
                "default_fps": 60,
                "default_bitrate_kbps": 15000,
                "default_profile_id": null,
                "profile_policy": "inherit",
                "enabled": true,
            });
            if let Some(app) = real_app {
                item["description"] = json!(format!(
                    "{} (from the local real-catalogue cache; dev only).",
                    app.name
                ));
                // The store's facts when fetched (`--details`), else unknown, as the contract
                // reports a title whose lookup is off.
                item["genres"] = json!([]);
                if let Some(details) = &app.details {
                    for field in [
                        "genres",
                        "developer",
                        "publisher",
                        "release_date",
                        "controller_support",
                    ] {
                        item[field] = details[field].clone();
                    }
                    if !item["genres"].is_array() {
                        item["genres"] = json!([]);
                    }
                }
            } else if game && rng.chance(0.85) {
                let studio = names.studio(&mut rng);
                item["developer"] = json!(studio);
                item["publisher"] = if rng.chance(0.6) {
                    json!(studio)
                } else if rng.chance(0.8) {
                    json!(names.studio(&mut rng))
                } else {
                    Value::Null
                };
                item["release_date"] = json!(release_date(&mut rng));
                item["controller_support"] = match rng.below(3) {
                    0 => json!("full"),
                    1 => json!("partial"),
                    _ => Value::Null,
                };
            }
            let (width, height, fps, kbps) = *rng.pick(&[
                (1920, 1080, 60, 15000),
                (1920, 1080, 120, 20000),
                (2560, 1440, 60, 25000),
                (1280, 720, 60, 8000),
                (3840, 2160, 60, 40000),
                (1920, 1080, 30, 10000),
            ]);
            item["default_width"] = json!(width);
            item["default_height"] = json!(height);
            item["default_fps"] = json!(fps);
            item["default_bitrate_kbps"] = json!(kbps);
            if game && rng.chance(0.06) {
                item["profile_policy"] = json!(if rng.chance(0.7) { "prefer" } else { "force" });
                item["default_profile_id"] = json!(*rng.pick(&[
                    "balanced-1080p60",
                    "crisp-1440p60",
                    "smooth-1080p120",
                    "lite-720p60",
                ]));
            }
            if let Some(app) = real_app {
                // The cache's crops, by their content hash; the rest drawn.
                let drawn = artwork_for(&mut rng, spec, i, &name, true);
                for kind in [ArtKind::Cover, ArtKind::Hero, ArtKind::Logo, ArtKind::Icon] {
                    if let Some(file) = app.art.iter().find(|file| file.kind == kind) {
                        let served = format!("{}.{}", file.sha256, file.format.extension());
                        item[kind.field()] = json!(format!("/v1/artwork/{served}"));
                        art.insert(
                            served,
                            ArtSource::File {
                                path: file.path.clone(),
                                kind,
                                format: file.format,
                            },
                        );
                    } else if let Some((_, served, gen)) =
                        drawn.iter().find(|(drawn_kind, ..)| *drawn_kind == kind)
                    {
                        item[kind.field()] = json!(format!("/v1/artwork/{served}"));
                        art.insert(served.clone(), ArtSource::Generated(gen.clone()));
                    }
                }
            } else if game {
                for (kind, file, gen) in artwork_for(&mut rng, spec, i, &name, false) {
                    item[kind.field()] = json!(format!("/v1/artwork/{file}"));
                    art.insert(file, ArtSource::Generated(gen));
                }
            }
            index.insert(ids[i].clone(), i);
            items.push(item);
        }

        // Duplicate names, as a library with two editions of one title has: every 400th game
        // takes the previous game's name.
        for i in (400..n).step_by(400) {
            if real.is_empty() && items[i]["kind"] == "game" && items[i - 1]["kind"] == "game" {
                let name = items[i - 1]["name"].clone();
                items[i]["name"] = name;
            }
        }

        let (play_history, played) = play_history(&mut rng, &items, now);
        let highlights = highlights(&items, &play_history, &added, fresh);
        let storage = storage(&mut rng, &items, &play_history);
        Catalogue {
            spec,
            items,
            index,
            play_history,
            highlights,
            storage,
            favourites,
            art,
            played,
        }
    }
}

fn uuid_from(rng: &mut Rng) -> String {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&rng.next_u64().to_le_bytes());
    bytes[8..].copy_from_slice(&rng.next_u64().to_le_bytes());
    uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .to_string()
}

/// Which crops an app has, in which type: most have all four; some lack a cover, a hero or a
/// logo, a few have only an icon, and some none (the gradient tile).
fn artwork_for(
    rng: &mut Rng,
    spec: CatalogueSpec,
    index: usize,
    name: &str,
    every_crop: bool,
) -> Vec<(ArtKind, String, GenArt)> {
    let roll = rng.unit();
    let kinds: &[ArtKind] = if every_crop {
        &[ArtKind::Cover, ArtKind::Hero, ArtKind::Logo, ArtKind::Icon]
    } else if roll < 0.04 {
        &[]
    } else if roll < 0.06 {
        &[ArtKind::Icon]
    } else if roll < 0.11 {
        &[ArtKind::Hero, ArtKind::Logo, ArtKind::Icon]
    } else if roll < 0.16 {
        &[ArtKind::Cover, ArtKind::Logo, ArtKind::Icon]
    } else if roll < 0.20 {
        &[ArtKind::Cover, ArtKind::Hero, ArtKind::Icon]
    } else {
        &[ArtKind::Cover, ArtKind::Hero, ArtKind::Logo, ArtKind::Icon]
    };
    let title = wordmark_title(name);
    let seed = rng.next_u64();
    kinds
        .iter()
        // A name with no Latin letter or digit has no wordmark: no logo.
        .filter(|kind| **kind != ArtKind::Logo || !title.trim().is_empty())
        .map(|&kind| {
            let format = match kind {
                ArtKind::Cover | ArtKind::Hero => *rng.pick(&[
                    Format::Jpeg,
                    Format::Jpeg,
                    Format::Jpeg,
                    Format::Jpeg,
                    Format::Png,
                    Format::Webp,
                ]),
                ArtKind::Logo => *rng.pick(&[Format::Png, Format::Png, Format::Webp]),
                ArtKind::Icon => *rng.pick(&[Format::Png, Format::Jpeg]),
            };
            let gen = GenArt {
                kind,
                format,
                // The crops of one app share a palette; the kind shifts the composition.
                seed: seed ^ (kind as u64).wrapping_mul(0x1000_0000_01B3),
                title: title.clone(),
            };
            let descriptor = format!(
                "fake-quasar-catalogue/v1/{}{}/{}/{index}/{}",
                if every_crop { "real/" } else { "" },
                spec.seed,
                spec.apps,
                kind.field()
            );
            let file = format!(
                "{}.{}",
                sha256_hex(descriptor.as_bytes()),
                format.extension()
            );
            (kind, file, gen)
        })
        .collect()
}

/// The pixel font's text for a name: Latin letters (accents dropped) and digits, the rest spaces.
pub fn wordmark_title(name: &str) -> String {
    let folded: String = name
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'å' | 'ã' | 'Á' | 'Å' => 'A',
            'é' | 'è' | 'ê' | 'ë' | 'É' => 'E',
            'í' | 'ì' | 'î' | 'ï' => 'I',
            'ó' | 'ò' | 'ô' | 'ö' | 'ø' | 'õ' | 'Ø' | 'Ö' => 'O',
            'ú' | 'ù' | 'û' | 'ü' | 'Ü' => 'U',
            'ñ' => 'N',
            'ç' => 'C',
            'ß' => 'S',
            c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase(),
            _ => ' ',
        })
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

// --- names -----------------------------------------------------------------------------------

const ADJECTIVES: &[&str] = &[
    "Amber",
    "Quiet",
    "Brass",
    "Velvet",
    "Sunken",
    "Wandering",
    "Paper",
    "Glass",
    "Hollowed",
    "Northern",
    "Crooked",
    "Gilded",
    "Rusted",
    "Silent",
    "Tidal",
    "Woven",
    "Lucky",
    "Distant",
    "Little",
    "Endless",
    "Copper",
    "Patient",
    "Foggy",
    "Bright",
    "Salted",
    "Feral",
    "Painted",
    "Orbiting",
    "Humble",
    "Scarlet",
    "Cobalt",
    "Juniper",
    "Lantern-lit",
    "Restless",
    "Tin",
];
const NOUNS: &[&str] = &[
    "Lantern",
    "Orchard",
    "Ledger",
    "Cartographer",
    "Harbour",
    "Foundry",
    "Kettle",
    "Meridian",
    "Beacon",
    "Tram",
    "Lighthouse",
    "Ferry",
    "Archive",
    "Greenhouse",
    "Observatory",
    "Caravan",
    "Workshop",
    "Aviary",
    "Canal",
    "Signal",
    "Compass",
    "Quarry",
    "Bellows",
    "Gazette",
    "Garrison",
    "Monorail",
    "Tapestry",
    "Apiary",
    "Switchyard",
    "Lagoon",
    "Parade",
    "Almanac",
    "Kiln",
    "Relay",
    "Postman",
    "Cellist",
    "Gardener",
    "Diver",
    "Courier",
    "Botanist",
    "Weaver",
    "Tinkerer",
];
const SYLLABLES: &[&str] = &[
    "vos", "mar", "eth", "ul", "kai", "ron", "tes", "lin", "dor", "ae", "quil", "bra", "zen",
    "oth", "ira", "pel", "sk", "und", "ova", "rhy", "tal", "gor", "mi", "nes", "yv", "cal", "ost",
    "ver",
];
const SUBTITLES: &[&str] = &[
    "Definitive Edition",
    "Remastered",
    "Director's Cut",
    "Anniversary Edition",
    "Complete",
    "Deluxe",
    "Prologue",
    "Gold Edition",
];
const STUDIO_WORDS: &[&str] = &[
    "Works",
    "Interactive",
    "Studio",
    "Games",
    "Collective",
    "Labs",
    "& Co.",
    "Softworks",
    "Digital",
    "Foundry",
    "Assembly",
    "Guild",
];
const UNICODE_NAMES: &[&str] = &[
    "Café Nocturne",
    "Søndervik Ferry",
    "Über den Gletscher",
    "Ångström Atelier",
    "Niño del Faro",
    "Ζέφυρος Relay",
    "Северный Маяк",
    "星の庭",
    "夜行列車と灯台",
    "등대지기",
    "رحلة الفنار",
    "מגדלור קטן",
    "Ocean 🌊 Atlas",
    "Château Volière",
    "Fjørd & Kiln",
    "Łódź Tram Yard",
];
const GENRES: &[&str] = &[
    "Action",
    "Adventure",
    "Casual",
    "Indie",
    "Massively Multiplayer",
    "Racing",
    "RPG",
    "Simulation",
    "Sports",
    "Strategy",
    "Free To Play",
    "Early Access",
];

struct Names {
    used: HashSet<String>,
    unicode: usize,
}

impl Names {
    fn new(_rng: &mut Rng) -> Names {
        Names {
            used: HashSet::new(),
            unicode: 0,
        }
    }

    fn place(rng: &mut Rng) -> String {
        let mut word = String::new();
        for _ in 0..2 + rng.below(2) {
            word.push_str(rng.pick(SYLLABLES));
        }
        let mut chars = word.chars();
        chars
            .next()
            .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
            .unwrap_or_default()
    }

    fn studio(&mut self, rng: &mut Rng) -> String {
        format!("{} {}", Names::place(rng), rng.pick(STUDIO_WORDS))
    }

    fn next(&mut self, rng: &mut Rng, index: usize) -> String {
        // Every 37th title is in another script (or has accents); every 41st is very long.
        if index % 37 == 17 {
            let base = UNICODE_NAMES[self.unicode % UNICODE_NAMES.len()];
            let round = self.unicode / UNICODE_NAMES.len();
            self.unicode += 1;
            let name = if round == 0 {
                base.to_owned()
            } else {
                format!("{base} {}", round + 1)
            };
            self.used.insert(name.clone());
            return name;
        }
        for _ in 0..64 {
            let name = if index % 41 == 23 {
                format!(
                    "{} Chronicles: The {} {} of the {} {} — {}",
                    Names::place(rng),
                    rng.pick(ADJECTIVES),
                    rng.pick(NOUNS),
                    rng.pick(ADJECTIVES),
                    rng.pick(NOUNS),
                    rng.pick(SUBTITLES)
                )
            } else {
                match rng.below(10) {
                    0 | 1 => format!("{} {}", rng.pick(ADJECTIVES), rng.pick(NOUNS)),
                    2 => format!("The {} {}", rng.pick(ADJECTIVES), rng.pick(NOUNS)),
                    3 => format!("{} of {}", rng.pick(NOUNS), Names::place(rng)),
                    4 => format!(
                        "{}: {} {}",
                        Names::place(rng),
                        rng.pick(ADJECTIVES),
                        rng.pick(NOUNS)
                    ),
                    5 => format!(
                        "{} {} {}",
                        rng.pick(ADJECTIVES),
                        rng.pick(NOUNS),
                        ["II", "III", "IV", "2", "3"][rng.below(5)]
                    ),
                    6 => format!("{} {}s", 2 + rng.below(98), rng.pick(NOUNS)),
                    7 => format!("{} {}", Names::place(rng), rng.pick(NOUNS)),
                    8 => format!(
                        "{} {}: {}",
                        rng.pick(ADJECTIVES),
                        rng.pick(NOUNS),
                        rng.pick(SUBTITLES)
                    ),
                    _ => Names::place(rng),
                }
            };
            if self.used.insert(name.clone()) {
                return name;
            }
        }
        // Collisions every time (a tiny word space would do it): number the name.
        let name = format!("{} {index}", Names::place(rng));
        self.used.insert(name.clone());
        name
    }
}

fn description(rng: &mut Rng, name: &str, kind: &str) -> String {
    match kind {
        "launcher" => "A made-up game launcher in the fake-quasar catalogue.".to_owned(),
        "desktop" => "A made-up desktop session in the fake-quasar catalogue.".to_owned(),
        _ => match rng.below(10) {
            0 => String::new(),
            1 => format!(
                "{name} is a made-up game in the fake-quasar catalogue. {}",
                "It has a long description, as some store pages do, so a client that shows it \
                 has to wrap, clamp or scroll it: the paragraphs go on about the setting, the \
                 crafting system, the seasons and the soundtrack, none of which exists. "
                    .repeat(3)
            ),
            _ => format!("{name} is a made-up game in the fake-quasar catalogue."),
        },
    }
}

fn genres(rng: &mut Rng) -> Value {
    if rng.chance(0.15) {
        return json!([]);
    }
    let mut out: Vec<&str> = Vec::new();
    for _ in 0..1 + rng.below(3) {
        let genre = *rng.pick(GENRES);
        if !out.contains(&genre) {
            out.push(genre);
        }
    }
    json!(out)
}

/// Valve's release-date text ("9 Jul, 2013"), with the odd value a store page has.
fn release_date(rng: &mut Rng) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    match rng.below(50) {
        0 => "Coming soon".to_owned(),
        1 => "To be announced".to_owned(),
        _ => format!(
            "{} {}, {}",
            1 + rng.below(28),
            MONTHS[rng.below(12)],
            1998 + rng.below(29)
        ),
    }
}

// --- history, highlights, storage ------------------------------------------------------------

/// About 15% of games played (at least 3), most recent first. Returns the list and the played
/// ids by total time.
fn play_history(
    rng: &mut Rng,
    items: &[Value],
    now: chrono::DateTime<chrono::Utc>,
) -> (Value, Vec<String>) {
    let games: Vec<&Value> = items.iter().filter(|item| item["kind"] == "game").collect();
    let count = (games.len() * 15 / 100).max(3).min(games.len());
    let mut picked: Vec<(String, i64, u64, u64)> = Vec::new();
    let mut seen = HashSet::new();
    while picked.len() < count {
        // Skewed towards the newer half, as a person plays what they added lately.
        let at = games.len() - 1 - (rng.unit().powi(2) * games.len() as f64) as usize % games.len();
        let id = games[at]["id"].as_str().unwrap_or_default().to_owned();
        if !seen.insert(id.clone()) {
            continue;
        }
        let ago = (rng.unit().powi(3) * 400.0 * 86_400.0) as i64 + 600;
        let sessions = 1 + (rng.unit().powi(4) * 300.0) as u64;
        let total = sessions * (600 + rng.below(7_200) as u64);
        picked.push((id, ago, sessions, total));
    }
    picked.sort_by_key(|(_, ago, _, _)| *ago);
    let history: Vec<Value> = picked
        .iter()
        .map(|(id, ago, sessions, total)| {
            json!({
                "app_id": id,
                "last_played_at": crate::routes::rfc3339(now - chrono::Duration::seconds(*ago)),
                "sessions": sessions,
                "total_seconds": total,
            })
        })
        .collect();
    let mut by_time = picked.clone();
    by_time.sort_by_key(|(_, _, _, total)| std::cmp::Reverse(*total));
    (
        json!({"items": history}),
        by_time.into_iter().map(|(id, ..)| id).collect(),
    )
}

/// Up to five: the most played, the most recent other one (resume), and the newest never-played
/// titles (recently added).
fn highlights(items: &[Value], history: &Value, _added: &[i64], fresh: usize) -> Value {
    let rows = history["items"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    let most = rows
        .iter()
        .max_by_key(|row| row["total_seconds"].as_u64().unwrap_or(0));
    if let Some(row) = most {
        out.push(json!({
            "app_id": row["app_id"], "reason": "most_played",
            "play_seconds": row["total_seconds"], "last_played_at": row["last_played_at"],
            "session_id": null, "session_started_at": null,
        }));
    }
    if let Some(row) = rows.iter().find(|row| Some(*row) != most) {
        out.push(json!({
            "app_id": row["app_id"], "reason": "resume",
            "play_seconds": row["total_seconds"], "last_played_at": row["last_played_at"],
            "session_id": null, "session_started_at": null,
        }));
    }
    let played: HashSet<&str> = rows
        .iter()
        .filter_map(|row| row["app_id"].as_str())
        .collect();
    for item in items.iter().rev().take(fresh.max(3)) {
        if out.len() >= 5 {
            break;
        }
        let id = item["id"].as_str().unwrap_or_default();
        if item["kind"] == "game" && !played.contains(id) {
            out.push(json!({
                "app_id": id, "reason": "recently_added", "play_seconds": 0,
                "last_played_at": null, "session_id": null, "session_started_at": null,
            }));
        }
    }
    json!({"items": out})
}

/// The played apps' storage (up to 60), and a few never used.
fn storage(rng: &mut Rng, items: &[Value], history: &Value) -> Value {
    let name_of = |id: &str| -> String {
        items
            .iter()
            .find(|item| item["id"] == id)
            .and_then(|item| item["name"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let mut out: Vec<Value> = history["items"]
        .as_array()
        .into_iter()
        .flatten()
        .take(60)
        .map(|row| {
            let id = row["app_id"].as_str().unwrap_or_default();
            json!({
                "app_id": id,
                "app_name": name_of(id),
                "bytes_used": (rng.unit().powi(2) * 150e9) as u64 + 50_000_000,
                "last_used_at": row["last_played_at"],
            })
        })
        .collect();
    for item in items
        .iter()
        .rev()
        .filter(|item| item["kind"] == "game")
        .take(3)
    {
        out.push(json!({
            "app_id": item["id"],
            "app_name": item["name"],
            "bytes_used": 20_000_000 + rng.below(500_000_000) as u64,
            "last_used_at": null,
        }));
    }
    json!({"items": out})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catalogue_is_deterministic_per_seed() {
        let a = Catalogue::generate(CatalogueSpec {
            apps: 300,
            seed: 7,
            real: false,
        });
        let b = Catalogue::generate(CatalogueSpec {
            apps: 300,
            seed: 7,
            real: false,
        });
        let c = Catalogue::generate(CatalogueSpec {
            apps: 300,
            seed: 8,
            real: false,
        });
        let ids = |cat: &Catalogue| {
            cat.items
                .iter()
                .map(|i| i["id"].clone())
                .collect::<Vec<_>>()
        };
        let names = |cat: &Catalogue| {
            cat.items
                .iter()
                .map(|i| i["name"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&a), ids(&b));
        assert_eq!(names(&a), names(&b));
        assert_ne!(names(&a), names(&c));
        assert_eq!(
            a.art.keys().collect::<HashSet<_>>(),
            b.art.keys().collect::<HashSet<_>>()
        );
    }

    #[test]
    fn pages_walk_the_whole_catalogue() {
        let cat = Catalogue::generate(CatalogueSpec {
            apps: 250,
            seed: 1,
            real: false,
        });
        let mut cursor = None;
        let mut seen = 0;
        loop {
            let page = cat.page(cursor.as_deref()).expect("a page");
            seen += page["items"].as_array().unwrap().len();
            match page["next_cursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        assert_eq!(seen, 250);
        assert!(
            cat.page(Some("catalogue-2-100")).is_none(),
            "another seed's cursor"
        );
        assert!(
            cat.page(Some("catalogue-1-150")).is_none(),
            "not a page boundary"
        );
    }

    #[test]
    fn wordmarks_fold_accents_and_drop_other_scripts() {
        assert_eq!(wordmark_title("Café Nocturne"), "CAFE NOCTURNE");
        assert_eq!(wordmark_title("星の庭"), "");
        assert_eq!(wordmark_title("Ocean 🌊 Atlas"), "OCEAN ATLAS");
    }
}
