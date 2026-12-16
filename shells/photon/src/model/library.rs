//! The library's organising rules, ported from the Quasar web client (reference only, never
//! vendored): the kind filter (All, Favourites, Games, Desktops, Launchers), fuzzy search, the
//! genre filter, the four sorts, grouping by source, letter sections and the A–Z index, the tile
//! captions, the ⌘K palette's results and the Steam warm heartbeat. Pure and GPUI-free; the app
//! model holds the state ([`LibraryUi`]) and `present.rs` turns [`organise`]'s answer into the
//! screen.
//!
//! Where each rule comes from (quasar `web/src/pages/app/`):
//!
//! - sorts, genres, letters, captions: `library/organise.ts`, `library/libraryExtras.ts`;
//! - the kind filter and the base order (favourites first, then name): `libraryGrid.ts`;
//! - grouping by source: `home/librarySources.ts`; letter sections: `library/LetterSections.tsx`;
//! - fuzzy matching: `search/match.ts` (the matcher behind the search field and the palette);
//! - the palette: `components/shell/paletteGames.ts` and `paletteSearch.ts` (the user's actions);
//! - the heartbeat: `useSteamWarmHeartbeat.ts` and `lib/resource/core.ts` (60 s; a pause or a
//!   hidden page stops it, and coming back beats at once).
//!
//! Two approximations, stated: names are compared by a folded, case-insensitive key and then as
//! written, where the web client uses the browser's `localeCompare`; and accents are folded by a
//! table of the Latin letters (Latin-1 and Latin Extended-A) plus the combining marks, where the
//! web client uses Unicode NFD. Both agree on every name in the web client's tests.

use std::cmp::Ordering;
use std::collections::HashMap;

use quasar_client_core::player::LibraryItemKind;
use uuid::Uuid;

use super::grid::Block;
use super::nav::Route;

// --- the inputs -------------------------------------------------------------------------------

/// One app as the organising rules read it: the library item, its favourite as the person sees
/// it now (an optimistic toggle included), and its facts.
#[derive(Debug, Clone, PartialEq)]
pub struct Title {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub kind: LibraryItemKind,
    pub favourite: bool,
    /// `external_source`: `""` or a provider id (`steam`).
    pub external_source: String,
    pub parent_app_id: Option<Uuid>,
}

/// This user's play facts for one app (`GET /v1/me/play-history`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Play {
    pub last_played_ms: i64,
    pub total_seconds: u64,
}

/// What the organising controls read beyond the app itself (`LibraryExtras`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extras {
    pub genres: Vec<String>,
    pub added_at_ms: Option<i64>,
    pub play: Option<Play>,
}

/// Extras by app id. `None` (the whole map) until the library and the play history have both
/// loaded, or after either failed: every rule then degrades to what the app alone has (A–Z only,
/// no genre filter, no captions), as the web client does.
pub type ExtrasMap = HashMap<Uuid, Extras>;

// --- sorts and filters ------------------------------------------------------------------------

/// The four sorts (`SortMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SortMode {
    #[default]
    Az,
    Recent,
    Most,
    Added,
}

impl SortMode {
    pub const ALL: [SortMode; 4] = [
        SortMode::Az,
        SortMode::Recent,
        SortMode::Most,
        SortMode::Added,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            SortMode::Az => "A–Z",
            SortMode::Recent => "Recently played",
            SortMode::Most => "Most played",
            SortMode::Added => "Recently added",
        }
    }

    /// Its element id's last part (`library.sort.<value>`).
    pub const fn value(self) -> &'static str {
        match self {
            SortMode::Az => "az",
            SortMode::Recent => "recent",
            SortMode::Most => "most",
            SortMode::Added => "added",
        }
    }

    pub fn from_value(value: &str) -> Option<SortMode> {
        SortMode::ALL.into_iter().find(|sort| sort.value() == value)
    }
}

/// The library's single-select kind filter (`KindFilter`): Favourites is a value of it, not a
/// separate toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum KindFilter {
    #[default]
    All,
    Favourite,
    Game,
    Desktop,
    Launcher,
}

impl KindFilter {
    pub const ALL: [KindFilter; 5] = [
        KindFilter::All,
        KindFilter::Favourite,
        KindFilter::Game,
        KindFilter::Desktop,
        KindFilter::Launcher,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            KindFilter::All => "All",
            KindFilter::Favourite => "Favourites",
            KindFilter::Game => "Games",
            KindFilter::Desktop => "Desktops",
            KindFilter::Launcher => "Launchers",
        }
    }

    /// Its element id's last part (`library.kind.<value>`).
    pub const fn value(self) -> &'static str {
        match self {
            KindFilter::All => "all",
            KindFilter::Favourite => "favourites",
            KindFilter::Game => "games",
            KindFilter::Desktop => "desktops",
            KindFilter::Launcher => "launchers",
        }
    }

    pub fn from_value(value: &str) -> Option<KindFilter> {
        KindFilter::ALL
            .into_iter()
            .find(|kind| kind.value() == value)
    }

    fn admits(self, title: &Title) -> bool {
        match self {
            KindFilter::All => true,
            KindFilter::Favourite => title.favourite,
            KindFilter::Game => title.kind == LibraryItemKind::Game,
            KindFilter::Desktop => title.kind == LibraryItemKind::Desktop,
            KindFilter::Launcher => title.kind == LibraryItemKind::Launcher,
        }
    }
}

/// Below this many titles A–Z is one plain grid: no letter sections, no index (`LETTER_MIN`).
pub const LETTER_MIN: usize = 60;
/// A genre earns a place in the filter with at least this many titles (`GENRE_MIN`).
pub const GENRE_MIN: usize = 15;
/// The index's letters, `#` last.
pub const LETTERS: [char; 27] = [
    'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S',
    'T', 'U', 'V', 'W', 'X', 'Y', 'Z', '#',
];

/// Whether an A–Z list of `n` titles is split into letter sections.
pub fn lettered(sort: SortMode, n: usize) -> bool {
    sort == SortMode::Az && n >= LETTER_MIN
}

// --- names ------------------------------------------------------------------------------------

/// `c` without its accent, for the Latin letters (Latin-1 Supplement and Latin Extended-A); other
/// characters as they are.
fn fold_char(c: char) -> char {
    match c {
        'À'..='Å' | 'Ā' | 'Ă' | 'Ą' => 'A',
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => 'C',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'Ď' => 'D',
        'ď' => 'd',
        'È'..='Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => 'E',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => 'G',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'Ĥ' => 'H',
        'ĥ' => 'h',
        'Ì'..='Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => 'I',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' => 'i',
        'Ĵ' => 'J',
        'ĵ' => 'j',
        'Ķ' => 'K',
        'ķ' => 'k',
        'Ĺ' | 'Ļ' | 'Ľ' => 'L',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' => 'N',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'Ò'..='Ö' | 'Ō' | 'Ŏ' | 'Ő' => 'O',
        'ò'..='ö' | 'ō' | 'ŏ' | 'ő' => 'o',
        'Ŕ' | 'Ŗ' | 'Ř' => 'R',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'Ś' | 'Ŝ' | 'Ş' | 'Š' => 'S',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'Ţ' | 'Ť' => 'T',
        'ţ' | 'ť' => 't',
        'Ù'..='Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => 'U',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'Ŵ' => 'W',
        'ŵ' => 'w',
        'Ý' | 'Ŷ' | 'Ÿ' => 'Y',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'Ź' | 'Ż' | 'Ž' => 'Z',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

/// A combining mark NFD would leave after a base letter (U+0300 to U+036F).
fn combining(c: char) -> bool {
    ('\u{0300}'..='\u{036F}').contains(&c)
}

/// The matcher's normal form (`norm`): accents folded, apostrophes dropped, lower case.
pub fn norm(text: &str) -> String {
    text.chars()
        .filter(|c| !combining(*c) && *c != '\'' && *c != '\u{2019}')
        .map(fold_char)
        .flat_map(char::to_lowercase)
        .collect()
}

/// The name's words (`words`): runs of letters and digits in [`norm`]'s form.
fn words(text: &str) -> Vec<String> {
    norm(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The index letter a name files under (`letterOf`): `B` for "Borderlands", `E` for "Évoland",
/// `S` for "ßtest" (it upper-cases to "SS"), `#` for "7 Days" or a CJK title.
pub fn letter_of(name: &str) -> char {
    let first = name.trim().chars().next().map(fold_char);
    let upper = first.and_then(|c| c.to_uppercase().next());
    match upper {
        Some(c) if c.is_ascii_uppercase() => c,
        _ => '#',
    }
}

/// Two names in reading order, the web client's `localeCompare` as far as it matters here:
/// case and accents ignored first, then as written.
pub fn name_cmp(a: &str, b: &str) -> Ordering {
    name_key_chars(a)
        .cmp(name_key_chars(b))
        .then_with(|| a.cmp(b))
}

/// [`name_cmp`]'s first key as a lazy char iterator: accents folded, lower case.
fn name_key_chars(name: &str) -> impl Iterator<Item = char> + '_ {
    name.chars()
        .filter(|c| !combining(*c))
        .map(fold_char)
        .flat_map(char::to_lowercase)
}

/// [`name_cmp`]'s first key: accents folded, lower case.
fn name_key(name: &str) -> String {
    name_key_chars(name).collect()
}

/// A–Z with the letter first (`byName`) as a sort key: the letter's place (`#` last), so a
/// letter is never split in two, then [`name_cmp`]'s keys.
fn by_name_key(name: &str) -> (u8, String, String) {
    let letter = letter_of(name);
    let rank = if letter == '#' {
        26
    } else {
        letter as u8 - b'A'
    };
    (rank, name_key(name), name.to_owned())
}

// --- the base order and the kind filter --------------------------------------------------------

/// The display order before any sort (`sortLibraryApps`): favourites first, then by name.
pub fn base_order(titles: &[Title]) -> Vec<&Title> {
    let mut by_name: Vec<&Title> = titles.iter().collect();
    by_name
        .sort_by_cached_key(|title| (!title.favourite, name_key(&title.name), title.name.clone()));
    by_name
}

/// The kind filter's segments worth showing (`kindOptions`): All, and each other kind that has a
/// title in the whole library (not the searched list, so typing cannot remove a segment).
pub fn kind_options(titles: &[&Title]) -> Vec<KindFilter> {
    KindFilter::ALL
        .into_iter()
        .filter(|kind| *kind == KindFilter::All || titles.iter().any(|title| kind.admits(title)))
        .collect()
}

// --- sorts, genres, captions -------------------------------------------------------------------

/// The genre filter and the sort over `titles` (`arrangeApps`): played (or added) titles first by
/// their key, newest or largest first; everything else, and every tie, A–Z with the letter first.
pub fn arrange<'a>(
    titles: &[&'a Title],
    sort: SortMode,
    genre: Option<&str>,
    extras: Option<&ExtrasMap>,
) -> Vec<&'a Title> {
    let extra = |id: &Uuid| extras.and_then(|map| map.get(id));
    let mut list: Vec<&Title> = match genre {
        Some(genre) => titles
            .iter()
            .copied()
            .filter(|title| extra(&title.id).is_some_and(|e| e.genres.iter().any(|g| g == genre)))
            .collect(),
        None => titles.to_vec(),
    };
    let key = |title: &Title| -> Option<i128> {
        let e = extra(&title.id);
        match sort {
            SortMode::Az => Some(0),
            SortMode::Recent => e.and_then(|e| e.play).map(|p| i128::from(p.last_played_ms)),
            SortMode::Most => e.and_then(|e| e.play).map(|p| i128::from(p.total_seconds)),
            SortMode::Added => e.and_then(|e| e.added_at_ms).map(i128::from),
        }
    };
    // `-Infinity` for a missing key: below every real one (`None` is last once reversed). Ties,
    // and every title of A–Z, by name with the letter first.
    list.sort_by_cached_key(|title| (std::cmp::Reverse(key(title)), by_name_key(&title.name)));
    list
}

/// The genres that earn a place (`topGenres`): at least [`GENRE_MIN`] titles, most first.
pub fn top_genres(titles: &[Title], extras: Option<&ExtrasMap>) -> Vec<String> {
    let Some(extras) = extras else {
        return Vec::new();
    };
    let mut counts: Vec<(&str, usize)> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for title in titles {
        let Some(e) = extras.get(&title.id) else {
            continue;
        };
        for genre in &e.genres {
            if let Some(&at) = index.get(genre.as_str()) {
                counts[at].1 += 1;
            } else {
                let at = counts.len();
                index.insert(genre.as_str(), at);
                counts.push((genre.as_str(), 1));
            }
        }
    }
    counts.retain(|(_, n)| *n >= GENRE_MIN);
    counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    counts
        .into_iter()
        .map(|(genre, _)| genre.to_owned())
        .collect()
}

/// One genre in the filter: its name and how many of the list before the genre filter it would
/// show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreOption {
    pub genre: String,
    pub count: usize,
}

/// The filter's genres (`genreOptions`): alphabetical, each counted over `titles` (the list
/// before the genre filter); one with nothing to show is left out unless it is the one chosen.
pub fn genre_options(
    genres: &[String],
    titles: &[&Title],
    extras: Option<&ExtrasMap>,
    chosen: Option<&str>,
) -> Vec<GenreOption> {
    let mut counts: HashMap<&str, usize> = genres.iter().map(|g| (g.as_str(), 0)).collect();
    if let Some(extras) = extras {
        for title in titles {
            let Some(e) = extras.get(&title.id) else {
                continue;
            };
            for (i, genre) in e.genres.iter().enumerate() {
                // Count each title at most once per genre, matching `e.genres.iter().any(...)`.
                if e.genres[..i].iter().any(|prev| prev == genre) {
                    continue;
                }
                if let Some(n) = counts.get_mut(genre.as_str()) {
                    *n += 1;
                }
            }
        }
    }
    let mut out: Vec<GenreOption> = genres
        .iter()
        .map(|genre| GenreOption {
            genre: genre.clone(),
            count: counts.get(genre.as_str()).copied().unwrap_or(0),
        })
        .filter(|option| option.count > 0 || Some(option.genre.as_str()) == chosen)
        .collect();
    out.sort_by(|a, b| name_cmp(&a.genre, &b.genre));
    out
}

/// "today", "yesterday", "3 days ago", "last week", "2 months ago" (`relativeDay`).
pub fn relative_day(at_ms: i64, now_ms: i64) -> String {
    let days = (now_ms - at_ms).div_euclid(86_400_000);
    match days {
        d if d <= 0 => "today".to_owned(),
        1 => "yesterday".to_owned(),
        d if d < 7 => format!("{d} days ago"),
        d if d < 14 => "last week".to_owned(),
        d if d < 60 => format!("{} weeks ago", round_half_up(d as f64 / 7.0)),
        d if d < 365 => format!("{} months ago", round_half_up(d as f64 / 30.0)),
        d => format!("{} years ago", round_half_up(d as f64 / 365.0)),
    }
}

/// `Math.round`: halves go up.
fn round_half_up(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// "42 h", "2.5 h", "35 min" (`hoursLabel`).
pub fn hours_label(seconds: u64) -> String {
    if seconds < 3600 {
        return format!("{} min", round_half_up(seconds as f64 / 60.0).max(1));
    }
    let hours = seconds as f64 / 3600.0;
    if hours < 10.0 {
        let text = format!("{:.1}", (hours * 10.0 + 0.5).floor() / 10.0);
        format!("{} h", text.strip_suffix(".0").unwrap_or(&text))
    } else {
        format!("{} h", round_half_up(hours))
    }
}

/// The caption under a tile, or `None` in A–Z (`metaLine`): the sort's own key first.
pub fn meta_line(
    title: &Title,
    sort: SortMode,
    extras: Option<&ExtrasMap>,
    now_ms: i64,
) -> Option<String> {
    if sort == SortMode::Az {
        return None;
    }
    let e = extras.and_then(|map| map.get(&title.id));
    if sort == SortMode::Added {
        return Some(match e.and_then(|e| e.added_at_ms) {
            Some(at) => format!("Added {}", relative_day(at, now_ms)),
            None => "—".to_owned(),
        });
    }
    let Some(play) = e.and_then(|e| e.play) else {
        return Some("Not played yet".to_owned());
    };
    let when = relative_day(play.last_played_ms, now_ms);
    let hours = hours_label(play.total_seconds);
    Some(if sort == SortMode::Most {
        format!("{hours} · {when}")
    } else {
        format!("{when} · {hours}")
    })
}

/// Where a title comes from, as the library's groups say it (`groupBySource`'s sub-line): "via
/// Steam" (or the parent tile's name), "Manual", or "Desktop".
pub fn source_line(title: &Title, titles: &[Title]) -> String {
    if title.kind == LibraryItemKind::Desktop {
        return "Desktop".to_owned();
    }
    let source = title.external_source.trim();
    let provider = title
        .parent_app_id
        .and_then(|parent| titles.iter().find(|other| other.id == parent))
        .map(|parent| parent.name.clone())
        .filter(|name| !name.is_empty())
        .or_else(|| (!source.is_empty()).then(|| provider_title(source)));
    match provider {
        Some(provider) => format!("via {provider}"),
        None => "Manual".to_owned(),
    }
}

/// A search result's line (`metaFor`): the first genre (else the kind), and when it was played.
pub fn result_line(title: &Title, extras: Option<&ExtrasMap>, now_ms: i64) -> String {
    let e = extras.and_then(|map| map.get(&title.id));
    let kind = match &title.kind {
        LibraryItemKind::Game => "Game".to_owned(),
        LibraryItemKind::Desktop => "Desktop".to_owned(),
        LibraryItemKind::Launcher => "Launcher".to_owned(),
        LibraryItemKind::Unknown(kind) => provider_title(kind),
    };
    let genre = e.and_then(|e| e.genres.first().cloned()).unwrap_or(kind);
    match e {
        None => genre,
        Some(Extras {
            play: Some(play), ..
        }) => format!(
            "{genre} · played {}",
            relative_day(play.last_played_ms, now_ms)
        ),
        Some(_) => format!("{genre} · not played yet"),
    }
}

// --- grouping by source -------------------------------------------------------------------------

/// Which of the three buckets a group is (`Bucket`), in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bucket {
    Provider,
    Manual,
    Desktops,
}

/// One source group (`SourceGroup`).
#[derive(Debug, Clone, PartialEq)]
pub struct SourceGroup<'a> {
    /// Stable and id-safe (`src-provider-steam`, `src-manual`, `src-desktops`).
    pub id: String,
    pub bucket: Bucket,
    pub title: String,
    pub sub: String,
    pub titles: Vec<&'a Title>,
}

/// A provider id as a heading (`providerTitle`): `Steam`, else title-cased.
fn provider_title(source: &str) -> String {
    if source == "steam" {
        return "Steam".to_owned();
    }
    let mut chars = source.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect::<String>()
    })
}

/// `src-provider-<slug>` for a provider, `src-manual`, `src-desktops` (`groupId`).
fn group_id(bucket: Bucket, title: &str) -> String {
    match bucket {
        Bucket::Manual => "src-manual".to_owned(),
        Bucket::Desktops => "src-desktops".to_owned(),
        Bucket::Provider => {
            let mut slug = String::new();
            for c in title.to_lowercase().chars() {
                if c.is_ascii_lowercase() || c.is_ascii_digit() {
                    slug.push(c);
                } else if !slug.ends_with('-') {
                    slug.push('-');
                }
            }
            let slug = slug.trim_matches('-');
            format!(
                "src-provider-{}",
                if slug.is_empty() { "other" } else { slug }
            )
        }
    }
}

/// The library's groups (`groupBySource`): providers (named after the parent tile when it is in
/// `titles`, else the provider id) alphabetically, then Manual, then Desktops. Order inside a
/// group is `titles`'; an empty group is never made.
pub fn group_by_source<'a>(titles: &[&'a Title]) -> Vec<SourceGroup<'a>> {
    let name_by_id: HashMap<Uuid, &str> = titles
        .iter()
        .map(|title| (title.id, title.name.as_str()))
        .collect();
    let mut groups: Vec<SourceGroup<'a>> = Vec::new();
    for title in titles {
        let source = title.external_source.trim();
        let provider = title
            .parent_app_id
            .and_then(|parent| name_by_id.get(&parent).map(|name| (*name).to_owned()))
            .filter(|name| !name.is_empty())
            .or_else(|| (!source.is_empty()).then(|| provider_title(source)))
            .unwrap_or_default();
        let (bucket, heading, sub) = if title.kind == LibraryItemKind::Desktop {
            (
                Bucket::Desktops,
                "Desktops".to_owned(),
                "Full desktop environments".to_owned(),
            )
        } else if !provider.is_empty() {
            let sub = format!("via {provider}");
            (Bucket::Provider, provider, sub)
        } else {
            (
                Bucket::Manual,
                "Manual".to_owned(),
                "Added to the catalogue directly".to_owned(),
            )
        };
        match groups
            .iter_mut()
            .find(|group| group.bucket == bucket && group.title == heading)
        {
            Some(group) => group.titles.push(title),
            None => groups.push(SourceGroup {
                id: group_id(bucket, &heading),
                bucket,
                title: heading,
                sub,
                titles: vec![title],
            }),
        }
    }
    groups.sort_by(|a, b| {
        a.bucket
            .cmp(&b.bucket)
            .then_with(|| name_cmp(&a.title, &b.title))
    });
    groups
}

// --- fuzzy search (`search/match.ts`) -------------------------------------------------------------

/// Optimal-string-alignment distance: Levenshtein plus adjacent swaps (`osa`).
pub fn osa(a: &[char], b: &[char]) -> usize {
    let mut buf = Vec::new();
    osa_with_buf(a, b, &mut buf)
}

/// [`osa`] backed by a reusable flat `(m + 1) × (n + 1)` buffer so fuzzy search allocates none per
/// comparison.
fn osa_with_buf(a: &[char], b: &[char], buf: &mut Vec<usize>) -> usize {
    let (m, n) = (a.len(), b.len());
    let cols = n + 1;
    let need = (m + 1) * cols;
    buf.clear();
    buf.resize(need, 0);
    for i in 0..=m {
        buf[i * cols] = i;
    }
    for (j, cell) in buf.iter_mut().enumerate().take(n + 1) {
        *cell = j;
    }
    for i in 1..=m {
        let row = i * cols;
        let prev = (i - 1) * cols;
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut cell = (buf[prev + j] + 1)
                .min(buf[row + j - 1] + 1)
                .min(buf[prev + j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                cell = cell.min(buf[(i - 2) * cols + (j - 2)] + 1);
            }
            buf[row + j] = cell;
        }
    }
    buf[m * cols + n]
}

/// Edits a query word may carry: none under 4 letters, 1 for 4 to 7, 2 from 8.
fn allowed(len: usize) -> usize {
    match len {
        n if n >= 8 => 2,
        n if n >= 4 => 1,
        _ => 0,
    }
}

/// One normalised query word, precomputed once per search.
struct QueryWord {
    chars: Vec<char>,
    text: String,
    allowed: usize,
}

/// Normalised query data hoisted out of the per-title search loop.
struct PreparedQuery {
    words: Vec<QueryWord>,
    joined: String,
    norm_trimmed: String,
}

impl PreparedQuery {
    fn new(query: &str) -> Self {
        let mut words = Vec::new();
        let mut joined = String::new();
        for word in super::library::words(query) {
            if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(&word);
            let chars: Vec<char> = word.chars().collect();
            let allowed = allowed(chars.len());
            words.push(QueryWord {
                chars,
                text: word,
                allowed,
            });
        }
        let norm_trimmed = if words.is_empty() {
            String::new()
        } else {
            norm(query.trim())
        };
        PreparedQuery {
            words,
            joined,
            norm_trimmed,
        }
    }
}

/// Reusable scratch buffers shared across every title in one [`rank`] call.
#[derive(Default)]
struct SearchScratch {
    word_chars: Vec<char>,
    word_ranges: Vec<std::ops::Range<usize>>,
    joined: String,
    full: String,
    description: String,
    osa: Vec<usize>,
}

impl SearchScratch {
    /// Split `name` into normalised words, `joined`, and `full` in one pass, reusing buffers.
    fn prepare(&mut self, name: &str) {
        self.word_chars.clear();
        self.word_ranges.clear();
        self.joined.clear();
        self.full.clear();
        let mut in_word = false;
        let mut word_start = 0usize;
        for c in name
            .chars()
            .filter(|c| !combining(*c) && *c != '\'' && *c != '\u{2019}')
            .map(fold_char)
            .flat_map(char::to_lowercase)
        {
            if c.is_alphanumeric() {
                if !in_word {
                    if !self.full.is_empty() {
                        self.full.push(' ');
                    }
                    word_start = self.word_chars.len();
                    in_word = true;
                }
                self.word_chars.push(c);
                self.joined.push(c);
                self.full.push(c);
            } else if in_word {
                self.word_ranges.push(word_start..self.word_chars.len());
                in_word = false;
            }
        }
        if in_word {
            self.word_ranges.push(word_start..self.word_chars.len());
        }
    }

    fn norm_description(&mut self, text: &str) {
        self.description.clear();
        self.description.extend(
            text.chars()
                .filter(|c| !combining(*c) && *c != '\'' && *c != '\u{2019}')
                .map(fold_char)
                .flat_map(char::to_lowercase),
        );
    }
}

/// One query word against a prepared slice of words (`wordScore`): exact word 3, word prefix 2,
/// inside the joined name 1.5, a typo within the allowance 1 down to 0.5.
fn word_score(
    q: &QueryWord,
    word_ranges: &[std::ops::Range<usize>],
    word_chars: &[char],
    joined: &str,
    osa_buf: &mut Vec<usize>,
) -> f64 {
    let q_chars = q.chars.as_slice();
    let mut best = 0.0f64;
    for range in word_ranges {
        let word = &word_chars[range.clone()];
        if word == q_chars {
            return 3.0;
        }
        if word.starts_with(q_chars) {
            best = 2.0;
        }
    }
    if best > 0.0 {
        return best;
    }
    if q_chars.len() >= 3 && joined.contains(q.text.as_str()) {
        return 1.5;
    }
    let k = q.allowed;
    if k == 0 {
        return 0.0;
    }
    for range in word_ranges {
        let word = &word_chars[range.clone()];
        if word.len() + k < q_chars.len() {
            continue;
        }
        for len in q_chars.len() - 1..=q_chars.len() + 1 {
            if len > word.len() {
                break;
            }
            let edits = osa_with_buf(q_chars, &word[..len], osa_buf);
            if edits <= k {
                best = best.max(1.0 - edits as f64 * 0.25);
            }
        }
    }
    best
}

/// A whole-word, prefix or joined-name hit scores at least this per query word (`CLEAN`).
const CLEAN: f64 = 1.5;

/// `(score, clean)`: 0 is no match; clean when every query word landed without a typo and not
/// only through the description (`detail`).
fn detail_prepared(
    title: &Title,
    query: &PreparedQuery,
    scratch: &mut SearchScratch,
) -> (f64, bool) {
    if query.words.is_empty() {
        return (0.0, false);
    }
    scratch.prepare(&title.name);
    let mut score = 0.0;
    let mut clean = true;
    for q in &query.words {
        let w = word_score(
            q,
            &scratch.word_ranges,
            &scratch.word_chars,
            &scratch.joined,
            &mut scratch.osa,
        );
        if w == 0.0 {
            let found = if title.description.is_empty() {
                false
            } else {
                scratch.norm_description(&title.description);
                scratch.description.contains(query.norm_trimmed.as_str())
            };
            return (if found { 0.1 } else { 0.0 }, false);
        }
        if w < CLEAN {
            clean = false;
        }
        score += w;
    }
    if scratch.full == query.joined {
        score += 20.0;
    } else if scratch.full.starts_with(query.joined.as_str()) {
        score += 8.0;
    }
    // A name is remembered by its first word: "portl" means Portal before Portia.
    let first = if scratch.word_ranges.is_empty() {
        0.0
    } else {
        let first_joined = scratch.full.split(' ').next().unwrap_or("");
        word_score(
            &query.words[0],
            &scratch.word_ranges[..1],
            &scratch.word_chars,
            first_joined,
            &mut scratch.osa,
        )
    };
    score += if first >= 2.0 {
        1.0
    } else if first > 0.0 {
        0.5
    } else {
        0.0
    };
    (score, clean)
}

/// How well `title` matches `query`: 0 is no match, higher is better (`score`).
pub fn score(title: &Title, query: &str) -> f64 {
    let prepared = PreparedQuery::new(query);
    let mut scratch = SearchScratch::default();
    detail_prepared(title, &prepared, &mut scratch).0
}

/// Every match for `query`, best first; ties by recency (`recency`: last played, ms), then
/// favourite, then name (`rank`). A typo or description-only match counts only when nothing
/// matches cleanly.
pub fn rank<'a>(
    titles: &[&'a Title],
    query: &str,
    recency: impl Fn(&Uuid) -> i64,
) -> Vec<&'a Title> {
    let prepared = PreparedQuery::new(query);
    if prepared.words.is_empty() {
        return Vec::new();
    }
    let mut scratch = SearchScratch::default();
    let mut hits: Vec<(&Title, f64, bool)> = Vec::new();
    let mut any_clean = false;
    for &title in titles {
        let (score, clean) = detail_prepared(title, &prepared, &mut scratch);
        if score > 0.0 {
            any_clean |= clean;
            hits.push((title, score, clean));
        }
    }
    if any_clean {
        hits.retain(|(_, _, clean)| *clean);
    }
    hits.sort_by(|(a, sa, _), (b, sb, _)| {
        sb.partial_cmp(sa)
            .unwrap_or(Ordering::Equal)
            .then_with(|| recency(&b.id).cmp(&recency(&a.id)))
            .then_with(|| b.favourite.cmp(&a.favourite))
            .then_with(|| name_cmp(&a.name, &b.name))
    });
    hits.into_iter().map(|(title, _, _)| title).collect()
}

/// Last played (ms) by id, 0 for never (`recencyOf`).
pub fn recency_of(extras: Option<&ExtrasMap>) -> impl Fn(&Uuid) -> i64 + '_ {
    move |id| {
        extras
            .and_then(|map| map.get(id))
            .and_then(|e| e.play)
            .map_or(0, |play| play.last_played_ms)
    }
}

// --- the organised library ----------------------------------------------------------------------

/// What the library shows for the person's choices: the titles in drawn order, how they are
/// grouped, and the controls worth drawing.
#[derive(Debug, Clone, PartialEq)]
pub struct Organised<'a> {
    /// In drawn order.
    pub titles: Vec<&'a Title>,
    pub blocks: Vec<Block>,
    /// The sort in force (A–Z whatever was chosen while there are no extras).
    pub sort: SortMode,
    /// The sorts offered; empty when there is nothing to sort (one title, or A–Z only).
    pub sorts: Vec<SortMode>,
    /// The kind filter in force (All when the chosen one has nothing left).
    pub kind: KindFilter,
    /// The kind segments offered; empty when one title or one segment would be noise.
    pub kinds: Vec<KindFilter>,
    /// The genre filter's options; empty when no genre earns a place.
    pub genres: Vec<GenreOption>,
    pub genre: Option<String>,
    /// The index's letters with whether each has a section; empty when there is no index.
    pub letters: Vec<(char, bool)>,
    /// How many titles the whole library has (before every filter).
    pub total: usize,
}

/// What the person has chosen on the library.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    pub query: String,
    pub sort: SortMode,
    pub genre: Option<String>,
    pub kind: KindFilter,
}

/// Organise `titles` for `choices` (the web client's library page, `AppHomeNext`): the base
/// order, the kind filter and the fuzzy filter (`kindApps`), then the genre filter and the sort
/// (`filteredApps`), grouped by source with letter sections when the sort is A–Z and long
/// enough. `grouped: false` is the search page: the ranked matches, one plain grid.
pub fn organise<'a>(
    titles: &'a [Title],
    extras: Option<&ExtrasMap>,
    choices: &Choices,
    grouped: bool,
) -> Organised<'a> {
    let sorted = base_order(titles);
    let kinds_all = kind_options(&sorted);
    let kind = if kinds_all.contains(&choices.kind) {
        choices.kind
    } else {
        KindFilter::All
    };
    let kinds = if sorted.len() > 1 && kinds_all.len() > 1 {
        kinds_all
    } else {
        Vec::new()
    };
    let of_kind: Vec<&Title> = sorted
        .iter()
        .copied()
        .filter(|title| kind.admits(title))
        .collect();
    let query = choices.query.trim();
    let kind_titles: Vec<&Title> = if query.is_empty() {
        of_kind
    } else {
        rank(&of_kind, query, recency_of(extras))
    };
    // Without play or added data only A–Z means anything.
    let sort = if extras.is_some() {
        choices.sort
    } else {
        SortMode::Az
    };
    let sortable = extras.is_some() && kind_titles.len() > 1;
    let sorts = if sortable {
        SortMode::ALL.to_vec()
    } else {
        Vec::new()
    };
    let genres_all = top_genres(titles, extras);
    let genre = choices
        .genre
        .clone()
        .filter(|chosen| genres_all.iter().any(|g| g == chosen));
    let genres = genre_options(&genres_all, &kind_titles, extras, genre.as_deref());

    if !grouped {
        // The search page: the ranked order is its own (the grid keeps the sort's).
        let titles = arrange_ranked(&kind_titles, genre.as_deref(), extras, query);
        let blocks = if titles.is_empty() {
            Vec::new()
        } else {
            vec![Block::Tiles {
                start: 0,
                len: titles.len(),
            }]
        };
        return Organised {
            titles,
            blocks,
            sort,
            sorts,
            kind,
            kinds,
            genres,
            genre,
            letters: Vec::new(),
            total: sorted.len(),
        };
    }

    let filtered = arrange(&kind_titles, sort, genre.as_deref(), extras);
    let lettered = lettered(sort, filtered.len());
    let mut drawn: Vec<&Title> = Vec::with_capacity(filtered.len());
    let mut blocks = Vec::new();
    for group in group_by_source(&filtered) {
        blocks.push(Block::Source {
            id: group.id.clone(),
            title: group.title.clone(),
            sub: group.sub.clone(),
            count: group.titles.len(),
        });
        if lettered {
            let mut index = 0;
            while index < group.titles.len() {
                let letter = letter_of(&group.titles[index].name);
                let run = group.titles[index..]
                    .iter()
                    .take_while(|title| letter_of(&title.name) == letter)
                    .count();
                blocks.push(Block::Letter { letter, count: run });
                blocks.push(Block::Tiles {
                    start: drawn.len(),
                    len: run,
                });
                drawn.extend_from_slice(&group.titles[index..index + run]);
                index += run;
            }
        } else {
            blocks.push(Block::Tiles {
                start: drawn.len(),
                len: group.titles.len(),
            });
            drawn.extend_from_slice(&group.titles);
        }
    }
    let letters = if lettered {
        LETTERS
            .iter()
            .map(|letter| {
                (
                    *letter,
                    drawn.iter().any(|title| letter_of(&title.name) == *letter),
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    Organised {
        titles: drawn,
        blocks,
        sort,
        sorts,
        kind,
        kinds,
        genres,
        genre,
        letters,
        total: sorted.len(),
    }
}

/// The search page's list: the genre filter over the ranked matches (A–Z when there is no
/// query).
fn arrange_ranked<'a>(
    titles: &[&'a Title],
    genre: Option<&str>,
    extras: Option<&ExtrasMap>,
    query: &str,
) -> Vec<&'a Title> {
    let in_genre = |title: &&Title| {
        genre.is_none_or(|genre| {
            extras
                .and_then(|map| map.get(&title.id))
                .is_some_and(|e| e.genres.iter().any(|g| g == genre))
        })
    };
    if query.is_empty() {
        arrange(titles, SortMode::Az, genre, extras)
    } else {
        titles.iter().copied().filter(in_genre).collect()
    }
}

// --- the palette --------------------------------------------------------------------------------

/// Where a palette row goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteTarget {
    Game(Uuid),
    Route(Route),
    /// The Search page for what was typed: the way on from a query that matched nothing.
    SearchPage,
}

/// One palette row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub label: String,
    /// A game's source, as the library's groups name it ("via Steam", "Manual", "Desktop").
    pub source: Option<String>,
    pub meta: Option<String>,
    pub target: PaletteTarget,
}

/// A titled group of rows. A query that matches nothing is one group, "No matches", with one row:
/// the Search page for what was typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteGroup {
    pub title: &'static str,
    pub items: Vec<PaletteItem>,
}

/// What a key, a click or a controller asks of the ⌘K palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteCommand {
    /// ⌘K: open it, or close it when open.
    Toggle,
    /// ⌘3, the strip's search field, a controller's Y: open it; nothing when it is open.
    Open,
    Up,
    Down,
    /// Return: go where the selected row goes.
    Run,
    /// ⌘Return: play the selected game, as its tile's Play does (`AppModel::tile_play`); on a
    /// row that is not a game, what Return does.
    Play,
    /// Escape, ⌘K inside it, a click outside it.
    Close,
}

/// Games shown for a query (`CAP`).
pub const PALETTE_GAMES: usize = 6;

/// What a player can reach from the palette (`USER_PALETTE_ACTIONS`, this app's routes).
const PALETTE_ACTIONS: [(&str, Route); 4] = [
    ("Go to Home", Route::Home),
    ("Go to Library", Route::Library),
    ("Go to Search", Route::Search),
    ("Go to Account", Route::Account),
];

/// The palette's groups for `query` (`searchPaletteFuzzy`): the ranked games first when the query
/// names one (each opens its page), then the actions whose label contains the query (six on an
/// empty query, five otherwise). An empty query starts with the recent games instead (owner
/// review 2026-11-25): `recent`, Home's Jump back in (`home::jump_back`: its order and its cap),
/// each with its source and when it was played; typing filters them out for the ranked games.
pub fn palette(
    query: &str,
    titles: &[Title],
    extras: Option<&ExtrasMap>,
    recent: &[Uuid],
    now_ms: i64,
) -> Vec<PaletteGroup> {
    let q = query.trim();
    let lower = q.to_lowercase();
    let actions: Vec<PaletteItem> = PALETTE_ACTIONS
        .iter()
        .filter(|(label, _)| q.is_empty() || label.to_lowercase().contains(&lower))
        .take(if q.is_empty() { 6 } else { 5 })
        .map(|(label, route)| PaletteItem {
            label: (*label).to_owned(),
            source: None,
            meta: None,
            target: PaletteTarget::Route(*route),
        })
        .collect();
    let mut groups = Vec::new();
    if q.is_empty() {
        let recent: Vec<PaletteItem> = recent
            .iter()
            .filter_map(|id| titles.iter().find(|title| title.id == *id))
            .map(|title| PaletteItem {
                label: title.name.clone(),
                source: Some(source_line(title, titles)),
                meta: Some(result_line(title, extras, now_ms)),
                target: PaletteTarget::Game(title.id),
            })
            .collect();
        if !recent.is_empty() {
            groups.push(PaletteGroup {
                title: "Recent",
                items: recent,
            });
        }
    } else {
        let all: Vec<&Title> = titles.iter().collect();
        let ranked = rank(&all, q, recency_of(extras));
        let total = ranked.len();
        let mut games: Vec<PaletteItem> = ranked
            .into_iter()
            .take(PALETTE_GAMES)
            .map(|title| PaletteItem {
                label: title.name.clone(),
                source: Some(source_line(title, titles)),
                meta: Some(result_line(title, extras, now_ms)),
                target: PaletteTarget::Game(title.id),
            })
            .collect();
        // More matches than rows: the way on is the Search page, with the query in its field.
        if total > PALETTE_GAMES {
            games.push(PaletteItem {
                label: "See all results".to_owned(),
                source: None,
                meta: Some(format!("{total} matches")),
                target: PaletteTarget::SearchPage,
            });
        }
        if !games.is_empty() {
            groups.push(PaletteGroup {
                title: "Games",
                items: games,
            });
        }
    }
    if !actions.is_empty() {
        groups.push(PaletteGroup {
            title: "Actions",
            items: actions,
        });
    }
    if groups.is_empty() {
        groups.push(PaletteGroup {
            title: "No matches",
            items: vec![PaletteItem {
                label: "Search page".to_owned(),
                source: None,
                meta: Some(format!("for \u{201c}{q}\u{201d}")),
                target: PaletteTarget::SearchPage,
            }],
        });
    }
    groups
}

// --- the Steam warm heartbeat ---------------------------------------------------------------------

/// The library heartbeat (`PUT /v1/me/steam-warm`, control-api.md "Warm Steam"): once when the
/// library opens, then every [`SteamWarm::BEAT_MS`] while it stays open. Anything that pauses it
/// (the window hidden or not key, a launch in flight, a session on screen, the frame gone) drops
/// the timer; coming back beats at once and starts the period again, as the web client's resource
/// machine does on `resume` and on becoming visible. A beat's answer means nothing; a failure is
/// ignored and the next beat comes on time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SteamWarm {
    next_due_ms: Option<i64>,
}

impl SteamWarm {
    pub const BEAT_MS: i64 = 60_000;

    /// At `now_ms` (any monotonic clock in ms), with the library `open` and nothing pausing it:
    /// whether to send a beat now.
    pub fn step(&mut self, now_ms: i64, open: bool) -> bool {
        if !open {
            self.next_due_ms = None;
            return false;
        }
        match self.next_due_ms {
            Some(due) if now_ms < due => false,
            _ => {
                self.next_due_ms = Some(now_ms + Self::BEAT_MS);
                true
            }
        }
    }

    /// When the next beat is due, while running.
    pub fn next_due_ms(&self) -> Option<i64> {
        self.next_due_ms
    }
}

// --- the optimistic favourite -------------------------------------------------------------------

/// A favourite the person toggled whose answer has not reached the library yet: what the heart
/// shows meanwhile. Core applies the toggle and rolls it back on a failure inside one worker job,
/// and publishes only after, so the person would otherwise see nothing until the round trip ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingFavourite {
    /// What the heart shows.
    pub shown: bool,
    /// The toggle's sequence number: only the answer to the latest toggle of this app counts
    /// (toggles on, off, on in quick succession must not be settled by the first answer).
    pub seq: u64,
    /// `None` while the latest toggle's request is out; once answered, the runtime's publish
    /// count at the answer. The entry expires at the first publish after that, whatever the
    /// library says then: from there the server's value wins.
    pub answered_at: Option<u64>,
}

/// How the library page lies on a half-folded screen: whole, or its grid in one pane and its
/// head (the search field, the count, the kind filter, the sorts and the genre chips) in the
/// other, nothing in the fold band (the HIG's rule for the fold; as the Account page,
/// `account::account_layout`, by the same reading of the fold, `Posture::across_band` and
/// `upright_band`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub enum LibraryFold {
    /// No fold: the head over the grid, as on every flat screen.
    #[default]
    Whole,
    /// Half folded on a table (the band across, window points from the top): the grid in the
    /// upper half that stands as the screen, the head (the controls) in the lower half that lies
    /// flat.
    Across { fold_top: f32, fold_bottom: f32 },
    /// Folded as a book (the band top to bottom, window points from the leading edge): the head
    /// in the leading half, the grid in the trailing one (as the Account page's list and card).
    Beside { fold_left: f32, fold_right: f32 },
}

impl LibraryFold {
    /// Split at a fold: the head and the grid each in their own pane.
    pub fn folded(self) -> bool {
        self != LibraryFold::Whole
    }
}

/// The library page's fold at the screen's `posture`.
pub fn library_fold(posture: super::touch::Posture) -> LibraryFold {
    if let Some((fold_top, fold_bottom)) = posture.across_band() {
        return LibraryFold::Across {
            fold_top: fold_top as f32,
            fold_bottom: fold_bottom as f32,
        };
    }
    if let Some((fold_left, fold_right)) = posture.upright_band() {
        return LibraryFold::Beside {
            fold_left: fold_left as f32,
            fold_right: fold_right as f32,
        };
    }
    LibraryFold::Whole
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fold splits the page by the Account page's rule: on a table the grid above the band and
    /// the head below it; as a book the head before it and the grid after it. A band on the
    /// window's edge, or none, leaves the page whole.
    #[test]
    fn the_library_splits_at_the_fold_as_the_account_page_does() {
        use super::super::touch::Posture;
        assert_eq!(library_fold(Posture::Flat), LibraryFold::Whole);
        assert!(!library_fold(Posture::Flat).folded());
        let across = Posture::HalfFolded {
            fold_top: 455.0,
            fold_bottom: 495.0,
        };
        assert_eq!(
            library_fold(across),
            LibraryFold::Across {
                fold_top: 455.0,
                fold_bottom: 495.0
            }
        );
        let upright = Posture::FoldedUpright {
            fold_left: 455.5,
            fold_right: 495.5,
        };
        assert_eq!(
            library_fold(upright),
            LibraryFold::Beside {
                fold_left: 455.5,
                fold_right: 495.5
            }
        );
        assert!(library_fold(across).folded() && library_fold(upright).folded());
        // The same reading of the fold as the Account page: an empty band, or one at the edge,
        // is no fold.
        for posture in [
            Posture::HalfFolded {
                fold_top: 0.0,
                fold_bottom: 40.0,
            },
            Posture::FoldedUpright {
                fold_left: 400.0,
                fold_right: 400.0,
            },
        ] {
            assert_eq!(library_fold(posture), LibraryFold::Whole, "{posture:?}");
            assert!(!super::super::account::account_layout(Some(951.0), posture, false).folded());
        }
    }

    fn title(id: u128, name: &str) -> Title {
        Title {
            id: Uuid::from_u128(id),
            name: name.to_owned(),
            description: String::new(),
            kind: LibraryItemKind::Game,
            favourite: false,
            external_source: String::new(),
            parent_app_id: None,
        }
    }

    fn names(list: &[&Title]) -> Vec<String> {
        list.iter().map(|title| title.name.clone()).collect()
    }

    // --- `organise.test.ts` ---

    fn organise_fixture() -> (Vec<Title>, ExtrasMap) {
        let mut b = title(1, "Borderlands");
        b.favourite = true;
        let titles = vec![
            b,
            title(2, "Évoland"),
            title(3, "7 Days"),
            title(4, "Alan Wake"),
        ];
        let day = |iso_day: i64| iso_day * 86_400_000;
        let ext = |genres: &[&str], play: Option<(i64, u64)>, added: i64| Extras {
            genres: genres.iter().map(|g| (*g).to_owned()).collect(),
            added_at_ms: Some(added),
            play: play.map(|(at, secs)| Play {
                last_played_ms: at,
                total_seconds: secs,
            }),
        };
        let mut extras = ExtrasMap::new();
        extras.insert(
            Uuid::from_u128(1),
            ext(&["Action"], Some((day(100), 7200)), day(10)),
        );
        extras.insert(
            Uuid::from_u128(2),
            ext(&["Racing"], Some((day(110), 600)), day(50)),
        );
        extras.insert(Uuid::from_u128(3), ext(&["Action"], None, day(10)));
        extras.insert(Uuid::from_u128(4), ext(&["Action"], None, day(10)));
        (titles, extras)
    }

    #[test]
    fn names_file_under_a_letter_accents_folded_the_rest_under_hash() {
        assert_eq!(letter_of("Évoland"), 'E');
        assert_eq!(letter_of("7 Days"), '#');
        assert_eq!(letter_of("鬼谷八荒"), '#');
        assert_eq!(letter_of("ßtest"), 'S');
        assert_eq!(letter_of("  borderlands"), 'B');
    }

    #[test]
    fn a_letter_is_never_split() {
        let list = [
            title(1, "Zebra"),
            title(2, "Äpple"),
            title(3, "Apple"),
            title(4, "ßtest"),
        ];
        let refs: Vec<&Title> = list.iter().collect();
        let sorted = arrange(&refs, SortMode::Az, None, None);
        assert_eq!(names(&sorted), ["Apple", "Äpple", "ßtest", "Zebra"]);
    }

    #[test]
    fn a_to_z_is_one_unbroken_alphabet_hash_last_favourites_not_floated() {
        let (titles, extras) = organise_fixture();
        let refs: Vec<&Title> = titles.iter().collect();
        let sorted = arrange(&refs, SortMode::Az, None, Some(&extras));
        assert_eq!(
            names(&sorted),
            ["Alan Wake", "Borderlands", "Évoland", "7 Days"]
        );
    }

    #[test]
    fn recency_and_play_time_put_played_games_first_the_rest_a_to_z() {
        let (titles, extras) = organise_fixture();
        let refs: Vec<&Title> = titles.iter().collect();
        let ids = |sort| {
            arrange(&refs, sort, None, Some(&extras))
                .iter()
                .map(|t| t.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(SortMode::Recent),
            ["Évoland", "Borderlands", "Alan Wake", "7 Days"]
        );
        assert_eq!(
            ids(SortMode::Most),
            ["Borderlands", "Évoland", "Alan Wake", "7 Days"]
        );
        assert_eq!(ids(SortMode::Added)[0], "Évoland");
    }

    #[test]
    fn without_extras_every_sort_is_a_to_z_and_a_genre_matches_nothing() {
        let (titles, _) = organise_fixture();
        let refs: Vec<&Title> = titles.iter().collect();
        assert_eq!(
            names(&arrange(&refs, SortMode::Recent, None, None)),
            ["Alan Wake", "Borderlands", "Évoland", "7 Days"]
        );
        assert!(arrange(&refs, SortMode::Az, Some("Racing"), None).is_empty());
    }

    #[test]
    fn a_genre_filters_and_a_genre_needs_enough_titles() {
        let (titles, extras) = organise_fixture();
        let refs: Vec<&Title> = titles.iter().collect();
        assert_eq!(
            names(&arrange(&refs, SortMode::Az, Some("Racing"), Some(&extras))),
            ["Évoland"]
        );
        assert!(top_genres(&titles, Some(&extras)).is_empty());
    }

    #[test]
    fn captions_lead_with_the_sorts_own_key() {
        let (titles, extras) = organise_fixture();
        let now = 120 * 86_400_000;
        assert_eq!(
            meta_line(&titles[0], SortMode::Az, Some(&extras), now),
            None
        );
        assert_eq!(
            meta_line(&titles[2], SortMode::Recent, Some(&extras), now).as_deref(),
            Some("Not played yet")
        );
        let most = meta_line(&titles[0], SortMode::Most, Some(&extras), now).unwrap();
        assert!(most.starts_with("2 h · "), "{most}");
        let recent = meta_line(&titles[0], SortMode::Recent, Some(&extras), now).unwrap();
        assert!(recent.ends_with(" · 2 h"), "{recent}");
        assert_eq!(
            meta_line(&titles[1], SortMode::Added, Some(&extras), now).as_deref(),
            Some("Added 2 months ago")
        );
    }

    #[test]
    fn letter_sections_start_at_60_titles_a_to_z_only() {
        assert!(!lettered(SortMode::Az, 59));
        assert!(lettered(SortMode::Az, 60));
        assert!(!lettered(SortMode::Recent, 600));
    }

    #[test]
    fn genre_options_are_alphabetical_with_counts_and_keep_the_chosen_one() {
        let titles = [title(1, "a"), title(2, "b"), title(3, "c")];
        let mut extras = ExtrasMap::new();
        let genres = |list: &[&str]| Extras {
            genres: list.iter().map(|g| (*g).to_owned()).collect(),
            ..Extras::default()
        };
        extras.insert(Uuid::from_u128(1), genres(&["Racing", "Action"]));
        extras.insert(Uuid::from_u128(2), genres(&["Action"]));
        extras.insert(Uuid::from_u128(3), genres(&["Indie"]));
        let all: Vec<&Title> = titles.iter().collect();
        let wanted: Vec<String> = ["Action", "Racing", "Indie"]
            .iter()
            .map(|g| (*g).to_owned())
            .collect();
        let options = genre_options(&wanted, &all, Some(&extras), None);
        let pairs: Vec<(&str, usize)> = options
            .iter()
            .map(|o| (o.genre.as_str(), o.count))
            .collect();
        assert_eq!(pairs, [("Action", 2), ("Indie", 1), ("Racing", 1)]);
        let only_b = [&titles[1]];
        let options = genre_options(&wanted, &only_b, Some(&extras), Some("Racing"));
        let pairs: Vec<(&str, usize)> = options
            .iter()
            .map(|o| (o.genre.as_str(), o.count))
            .collect();
        assert_eq!(pairs, [("Action", 1), ("Racing", 0)]);
    }

    #[test]
    fn relative_days_and_hours_read_as_the_web_client_writes_them() {
        let day = 86_400_000;
        assert_eq!(relative_day(0, 0), "today");
        assert_eq!(relative_day(0, day), "yesterday");
        assert_eq!(relative_day(0, 3 * day), "3 days ago");
        assert_eq!(relative_day(0, 10 * day), "last week");
        assert_eq!(relative_day(0, 30 * day), "4 weeks ago");
        assert_eq!(relative_day(0, 70 * day), "2 months ago");
        assert_eq!(relative_day(0, 800 * day), "2 years ago");
        assert_eq!(hours_label(30), "1 min");
        assert_eq!(hours_label(35 * 60), "35 min");
        assert_eq!(hours_label(7200), "2 h");
        assert_eq!(hours_label(9000), "2.5 h");
        assert_eq!(hours_label(42 * 3600), "42 h");
    }

    // --- `librarySources.test.ts`'s rules ---

    #[test]
    fn sources_group_providers_then_manual_then_desktops() {
        let steam_tile = title(10, "Steam");
        let mut via_parent = title(11, "Portal");
        via_parent.parent_app_id = Some(Uuid::from_u128(10));
        let mut tagged = title(12, "Hades");
        tagged.external_source = "steam".into();
        let mut epic = title(13, "Fortnite");
        epic.external_source = "epic".into();
        let mut desktop = title(14, "KDE");
        desktop.kind = LibraryItemKind::Desktop;
        desktop.external_source = "steam".into();
        let mut orphan = title(15, "Orphan");
        orphan.parent_app_id = Some(Uuid::from_u128(99));
        let list = [steam_tile, via_parent, tagged, epic, desktop, orphan];
        let refs: Vec<&Title> = list.iter().collect();
        let groups = group_by_source(&refs);
        let shape: Vec<(String, Vec<String>)> = groups
            .iter()
            .map(|g| (g.id.clone(), names(&g.titles)))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("src-provider-epic".into(), vec!["Fortnite".into()]),
                (
                    "src-provider-steam".into(),
                    vec!["Portal".into(), "Hades".into()]
                ),
                ("src-manual".into(), vec!["Steam".into(), "Orphan".into()]),
                ("src-desktops".into(), vec!["KDE".into()]),
            ]
        );
        assert_eq!(groups[1].sub, "via Steam");
        assert_eq!(groups[0].title, "Epic");
    }

    // --- `match.test.ts` ---

    fn match_titles() -> Vec<Title> {
        [
            "Portal",
            "Portal 2",
            "My Time at Portia",
            "Cities: Skylines",
            "Fable Anniversary",
            "Half-Life 2",
            "The Witcher 3: Wild Hunt",
        ]
        .iter()
        .enumerate()
        .map(|(i, name)| title(i as u128 + 1, name))
        .collect()
    }

    fn ranked(list: &[Title], query: &str) -> Vec<String> {
        let refs: Vec<&Title> = list.iter().collect();
        names(&rank(&refs, query, |_| 0))
    }

    #[test]
    fn osa_counts_a_swap_as_one_edit() {
        let chars = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(osa(&chars("wticher"), &chars("witcher")), 1);
        assert_eq!(osa(&chars("ciies"), &chars("cities")), 1);
    }

    #[test]
    fn ranks_exact_then_prefix_then_typo() {
        let list = match_titles();
        assert_eq!(ranked(&list, "portal")[0], "Portal");
        assert_eq!(ranked(&list, "portl")[..2], ["Portal", "Portal 2"]);
        assert!(score(&list[0], "portal") > score(&list[0], "porta"));
        assert!(score(&list[0], "porta") > score(&list[0], "portl"));
    }

    #[test]
    fn finds_half_remembered_misspelled_names() {
        let list = match_titles();
        assert_eq!(ranked(&list, "ciies sky"), ["Cities: Skylines"]);
        assert_eq!(ranked(&list, "fale ann"), ["Fable Anniversary"]);
        assert_eq!(ranked(&list, "wticher 3"), ["The Witcher 3: Wild Hunt"]);
        assert_eq!(ranked(&list, "halflife"), ["Half-Life 2"]);
    }

    #[test]
    fn allows_no_typo_under_4_letters_and_every_word_must_land() {
        let list = match_titles();
        assert!(ranked(&list, "pxr").is_empty());
        assert!(ranked(&list, "portal zzzz").is_empty());
    }

    #[test]
    fn breaks_ties_by_recency() {
        let list = match_titles();
        let refs: Vec<&Title> = list.iter().collect();
        let recent = |id: &Uuid| i64::from(*id == Uuid::from_u128(2)) * 2;
        assert_eq!(rank(&refs, "port", recent)[0].name, "Portal 2");
    }

    #[test]
    fn an_exact_query_returns_only_its_match_a_typo_still_finds_its_game() {
        let list: Vec<Title> = [
            "GRIS",
            "Prison Architect",
            "Risk of Rain 2",
            "Rise of Nations",
            "Fable Anniversary",
            "Fallout 4",
        ]
        .iter()
        .enumerate()
        .map(|(i, name)| title(i as u128 + 1, name))
        .collect();
        assert_eq!(ranked(&list, "gris"), ["GRIS"]);
        assert_eq!(ranked(&list, "fale ann")[0], "Fable Anniversary");
    }

    #[test]
    fn the_cutoff_keeps_every_clean_hit() {
        let list: Vec<Title> = [
            "Tomb Raider",
            "Rise of the Tomb Raider",
            "Shadow of the Tomb Raider",
            "Raiders of the Broken Planet",
            "Space Engineers",
            "Kerbal Space Program",
            "Dead Space",
            "Spaceteam",
            "Apex Legends",
            "League of Legends",
            "Legend of Zelda",
            "Risk of Rain 2",
            "Half-Life 2",
            "Left 4 Dead 2",
            "2K Basketball",
            "GRIS",
            "Prison Architect",
        ]
        .iter()
        .enumerate()
        .map(|(i, name)| title(i as u128 + 1, name))
        .collect();
        let has = |query: &str, wanted: &[&str]| {
            let got = ranked(&list, query);
            for name in wanted {
                assert!(got.iter().any(|g| g == name), "{query}: {name} in {got:?}");
            }
            got
        };
        let tomb = has(
            "tomb raider",
            &[
                "Tomb Raider",
                "Rise of the Tomb Raider",
                "Shadow of the Tomb Raider",
            ],
        );
        has(
            "space",
            &["Kerbal Space Program", "Dead Space", "Space Engineers"],
        );
        has("legends", &["Apex Legends", "League of Legends"]);
        has(
            "2",
            &[
                "Risk of Rain 2",
                "Half-Life 2",
                "Left 4 Dead 2",
                "2K Basketball",
            ],
        );
        assert_eq!(ranked(&list, "gris"), ["GRIS"]);
        assert!(!tomb.iter().any(|name| name == "Prison Architect"));
        assert!(ranked(&list, "gruis").iter().any(|name| name == "GRIS"));
    }

    #[test]
    fn a_description_match_counts_last_and_only_without_a_name_match() {
        let mut quiet = title(1, "Quiet Garden");
        quiet.description = "A racing game about snails".into();
        let list = [quiet, title(2, "Racer")];
        assert_eq!(ranked(&list, "rac"), ["Racer"]);
        assert_eq!(ranked(&list, "snails"), ["Quiet Garden"]);
    }

    // --- the organised library ---

    fn big_library(n: usize) -> Vec<Title> {
        (0..n)
            .map(|i| {
                let letter = char::from(b'A' + (i % 26) as u8);
                let mut t = title(i as u128 + 1, &format!("{letter}game {i:03}"));
                t.external_source = if i % 3 == 0 {
                    "steam".into()
                } else {
                    String::new()
                };
                t
            })
            .collect()
    }

    #[test]
    fn a_long_a_to_z_library_is_grouped_by_source_with_letter_sections_and_an_index() {
        let titles = big_library(90);
        let organised = organise(&titles, None, &Choices::default(), true);
        assert_eq!(organised.titles.len(), 90);
        assert_eq!(organised.letters.len(), 27);
        assert!(organised.letters[0].1, "A has a section");
        assert!(!organised.letters[26].1, "nothing under #");
        let sources: Vec<&str> = organised
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Source { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(sources, ["src-provider-steam", "src-manual"]);
        // Every tile is drawn exactly once, runs cover the list in order.
        let mut next = 0;
        for block in &organised.blocks {
            if let Block::Tiles { start, len } = block {
                assert_eq!(*start, next);
                next += len;
            }
        }
        assert_eq!(next, 90);
        // No extras: no sorts, no genres.
        assert!(organised.sorts.is_empty());
        assert!(organised.genres.is_empty());
    }

    #[test]
    fn a_short_library_is_plain_grids_and_a_search_narrows_it() {
        let titles = big_library(20);
        let organised = organise(&titles, None, &Choices::default(), true);
        assert!(organised.letters.is_empty());
        assert!(organised
            .blocks
            .iter()
            .all(|block| !matches!(block, Block::Letter { .. })));
        let searched = organise(
            &titles,
            None,
            &Choices {
                query: "Bgame".into(),
                ..Choices::default()
            },
            true,
        );
        assert!(searched
            .titles
            .iter()
            .all(|title| title.name.starts_with('B')));
        assert!(!searched.titles.is_empty());
    }

    #[test]
    fn the_kind_filter_offers_only_segments_with_titles_and_falls_back_to_all() {
        let mut titles = big_library(4);
        titles[0].favourite = true;
        titles[1].kind = LibraryItemKind::Desktop;
        let organised = organise(&titles, None, &Choices::default(), true);
        assert_eq!(
            organised.kinds,
            [
                KindFilter::All,
                KindFilter::Favourite,
                KindFilter::Game,
                KindFilter::Desktop
            ]
        );
        let favourites = organise(
            &titles,
            None,
            &Choices {
                kind: KindFilter::Favourite,
                ..Choices::default()
            },
            true,
        );
        assert_eq!(favourites.titles.len(), 1);
        let launchers = organise(
            &titles,
            None,
            &Choices {
                kind: KindFilter::Launcher,
                ..Choices::default()
            },
            true,
        );
        assert_eq!(launchers.kind, KindFilter::All, "no launcher: back to All");
        assert_eq!(launchers.titles.len(), 4);
    }

    #[test]
    fn with_extras_the_sorts_and_a_popular_genre_are_offered() {
        let titles = big_library(20);
        let mut extras = ExtrasMap::new();
        for (i, t) in titles.iter().enumerate() {
            extras.insert(
                t.id,
                Extras {
                    genres: if i < 16 {
                        vec!["Racing".into()]
                    } else {
                        vec!["Puzzle".into()]
                    },
                    added_at_ms: Some(i as i64),
                    play: None,
                },
            );
        }
        let organised = organise(&titles, Some(&extras), &Choices::default(), true);
        assert_eq!(organised.sorts.len(), 4);
        assert_eq!(
            organised.genres,
            [GenreOption {
                genre: "Racing".into(),
                count: 16
            }]
        );
        let racing = organise(
            &titles,
            Some(&extras),
            &Choices {
                genre: Some("Racing".into()),
                sort: SortMode::Added,
                ..Choices::default()
            },
            true,
        );
        assert_eq!(racing.titles.len(), 16);
        assert_eq!(racing.titles[0].id, titles[15].id, "newest first");
        // A genre that does not earn a place is not applied.
        let puzzle = organise(
            &titles,
            Some(&extras),
            &Choices {
                genre: Some("Puzzle".into()),
                ..Choices::default()
            },
            true,
        );
        assert_eq!(puzzle.genre, None);
        assert_eq!(puzzle.titles.len(), 20);
    }

    #[test]
    fn the_search_page_keeps_the_ranked_order() {
        let list = match_titles();
        let organised = organise(
            &list,
            None,
            &Choices {
                query: "portl".into(),
                ..Choices::default()
            },
            false,
        );
        assert_eq!(names(&organised.titles)[..2], ["Portal", "Portal 2"]);
        assert_eq!(organised.blocks.len(), 1);
    }

    // --- the palette ---

    #[test]
    fn the_palette_puts_games_first_then_actions_and_says_when_nothing_matches() {
        let list = match_titles();
        let empty = palette("", &list, None, &[], 0);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].title, "Actions");
        assert_eq!(empty[0].items.len(), 4);
        let portal = palette("portal", &list, None, &[], 0);
        assert_eq!(portal[0].title, "Games");
        assert_eq!(portal[0].items[0].label, "Portal");
        assert_eq!(portal[0].items[0].meta.as_deref(), Some("Game"));
        assert_eq!(
            portal[0].items[0].target,
            PaletteTarget::Game(Uuid::from_u128(1))
        );
        let account = palette("account", &list, None, &[], 0);
        assert_eq!(account.len(), 1);
        assert_eq!(
            account[0].items[0].target,
            PaletteTarget::Route(Route::Account)
        );
        let none = palette("zzzzzz", &list, None, &[], 0);
        assert_eq!(none[0].title, "No matches");
        assert_eq!(none[0].items.len(), 1, "the way on: the Search page");
        assert_eq!(none[0].items[0].target, PaletteTarget::SearchPage);
        assert_eq!(
            none[0].items[0].meta.as_deref(),
            Some("for \u{201c}zzzzzz\u{201d}")
        );
        let many: Vec<Title> = (0..10)
            .map(|i| title(i + 1, &format!("Portal {i}")))
            .collect();
        let capped = &palette("portal", &many, None, &[], 0)[0].items;
        assert_eq!(
            capped.len(),
            PALETTE_GAMES + 1,
            "the games, then See all results"
        );
        assert_eq!(capped[PALETTE_GAMES].label, "See all results");
        assert_eq!(capped[PALETTE_GAMES].meta.as_deref(), Some("10 matches"));
        assert_eq!(capped[PALETTE_GAMES].target, PaletteTarget::SearchPage);
        let few = &palette("portal", &list, None, &[], 0)[0].items;
        assert!(few.iter().all(|row| row.label != "See all results"));
    }

    /// Owner review 2026-11-25: the empty palette opens on the recent games (Home's Jump back
    /// in, as given), then the pages; typing replaces them with the matches.
    #[test]
    fn the_empty_palette_lists_the_recent_games_first() {
        let many: Vec<Title> = (0..10)
            .map(|i| title(i + 1, &format!("Game {i}")))
            .collect();
        let recent = [8u128, 3, 5, 1].map(Uuid::from_u128);
        let empty = palette("", &many, None, &recent, 1_000);
        assert_eq!(empty[0].title, "Recent");
        let order: Vec<PaletteTarget> = empty[0].items.iter().map(|row| row.target).collect();
        assert_eq!(
            order,
            recent.map(PaletteTarget::Game),
            "Jump back in's order"
        );
        assert_eq!(empty[1].title, "Actions");
        let typed = palette("game 1", &many, None, &recent, 1_000);
        assert!(typed.iter().all(|group| group.title != "Recent"));
        assert!(palette("", &many, None, &[], 0)
            .iter()
            .all(|group| group.title != "Recent"));
    }

    // --- the heartbeat (a fake clock: plain milliseconds) ---

    #[test]
    fn the_heartbeat_beats_on_open_then_every_60_s() {
        let mut beat = SteamWarm::default();
        assert!(beat.step(1_000, true), "once when the library opens");
        assert!(!beat.step(2_000, true));
        assert!(!beat.step(60_999, true));
        assert!(beat.step(61_000, true), "60 s later");
        assert_eq!(beat.next_due_ms(), Some(121_000));
    }

    #[test]
    fn a_pause_stops_it_and_coming_back_beats_at_once() {
        let mut beat = SteamWarm::default();
        assert!(beat.step(0, true));
        // Hidden, or a launch in flight: nothing, however long.
        assert!(!beat.step(30_000, false));
        assert!(!beat.step(200_000, false));
        assert_eq!(beat.next_due_ms(), None);
        // Back: at once, and the period starts again from there.
        assert!(beat.step(200_100, true));
        assert!(!beat.step(250_000, true));
        assert!(beat.step(260_100, true));
    }

    // --- refactor-pin tests (search ranking, genre counting & order) ---

    #[test]
    fn search_ranking_pins_varied_catalogue_order_cutoffs_and_ties() {
        let mut catalogue = vec![
            title(1, "Portal"),
            title(2, "Portal 2"),
            title(3, "Portal Stories: Mel"),
            title(4, "My Time at Portia"),
            title(5, "Assassin's Creed"),
            title(6, "Half-Life 2"),
            title(7, "Évoland"),
            title(8, "Café Racer"),
            title(9, "Cafe\u{0301} Express"),
            title(10, "Starlight Alpha"),
            title(11, "Starlight Beta"),
            title(12, "Starlight Gamma"),
            title(13, "Chronicles of Emberfall"),
            title(14, "Quiet Garden"),
            title(15, "Hollow Peak"),
        ];
        catalogue[10].favourite = true; // Starlight Beta (favourite tie-breaker)
        catalogue[13].description = "An atmospheric puzzle about ancient lanterns".into();
        catalogue[14].description = "A cozy adventure about Café lanterns".into();

        let refs: Vec<&Title> = catalogue.iter().collect();
        let recency = |id: &Uuid| match id.as_u128() {
            12 => 5_000, // Starlight Gamma: most recently played
            _ => 0,
        };
        let run = |q: &str| names(&rank(&refs, q, recency));

        // Empty / punctuation-only queries return nothing.
        assert!(run("").is_empty());
        assert!(run("   ---   ").is_empty());

        // Exact full match beats full-prefix matches; first-word prefix beats non-first-word.
        assert_eq!(
            run("portal"),
            vec!["Portal", "Portal 2", "Portal Stories: Mel",]
        );
        // Tie-breaker order at equal score: recency desc -> favourite desc -> name_cmp asc.
        assert_eq!(
            run("starlight"),
            vec!["Starlight Gamma", "Starlight Beta", "Starlight Alpha"]
        );

        // Joined-name matching across apostrophes and hyphens.
        assert_eq!(run("assassins"), vec!["Assassin's Creed"]);
        assert_eq!(run("halflife"), vec!["Half-Life 2"]);

        // Accent and combining-mark folding in both query and titles.
        assert_eq!(run("evoland"), vec!["Évoland"]);
        assert_eq!(run("cafe"), vec!["Cafe\u{0301} Express", "Café Racer"]);

        // 1-edit OSA typo on 4–7 char word (first-word bonus puts Portal ahead of Portia).
        assert_eq!(
            run("portl"),
            vec![
                "Portal",
                "Portal 2",
                "Portal Stories: Mel",
                "My Time at Portia",
            ]
        );

        // 2-edit OSA typo allowed from 8 letters ("chronicles" -> "crhoniclez").
        assert_eq!(run("crhoniclez"), vec!["Chronicles of Emberfall"]);

        // Description-only fallback (including accent folding) runs only when no name matches.
        assert_eq!(run("lanterns"), vec!["Hollow Peak", "Quiet Garden"]);
        assert_eq!(run("cafe lanterns"), vec!["Hollow Peak"]);
    }

    #[test]
    fn genre_counting_pins_threshold_tie_order_duplicates_and_alphabetical_sort() {
        let mut titles = Vec::new();
        let mut extras = ExtrasMap::new();
        // 15 titles with Action and Role-Playing (tied at GENRE_MIN = 15, Action first-seen),
        // 16 titles with Indie (highest count), 14 titles with Strategy (just below GENRE_MIN).
        for i in 1..=16u128 {
            let t = title(i, &format!("Game {i:02}"));
            let mut g = vec!["Indie".to_owned()];
            if i <= 15 {
                g.push("Action".to_owned());
                g.push("Role-Playing".to_owned());
            }
            if i <= 14 {
                g.push("Strategy".to_owned());
            }
            extras.insert(
                t.id,
                Extras {
                    genres: g,
                    ..Extras::default()
                },
            );
            titles.push(t);
        }
        // Title with duplicate genre tags: `genre_options` counts each title at most once per
        // genre, while `top_genres` preserves first-seen tie order.
        let dup = title(100, "Duplicate Tag Game");
        extras.insert(
            dup.id,
            Extras {
                genres: vec!["Action".to_owned(), "Action".to_owned(), "Épic".to_owned()],
                ..Extras::default()
            },
        );
        titles.push(dup);

        // top_genres: Action (17 tag occurrences) > Indie (16) > Role-Playing (15); Strategy (14) omitted.
        assert_eq!(
            top_genres(&titles, Some(&extras)),
            vec!["Action", "Indie", "Role-Playing"]
        );
        assert!(top_genres(&titles, None).is_empty());

        // Equal counts preserve first-seen order in top_genres.
        let mut tie_titles = Vec::new();
        let mut tie_extras = ExtrasMap::new();
        for i in 1..=15u128 {
            let t = title(200 + i, &format!("Tie {i:02}"));
            tie_extras.insert(
                t.id,
                Extras {
                    genres: vec!["Zeta".to_owned(), "Alpha".to_owned()],
                    ..Extras::default()
                },
            );
            tie_titles.push(t);
        }
        assert_eq!(
            top_genres(&tie_titles, Some(&tie_extras)),
            vec!["Zeta", "Alpha"]
        );

        // genre_options: alphabetical by name_cmp (accents folded), counts unique titles, keeps chosen.
        let refs: Vec<&Title> = titles.iter().collect();
        let wanted: Vec<String> = ["Role-Playing", "Indie", "Action", "Épic", "Strategy"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let options = genre_options(&wanted, &refs, Some(&extras), None);
        let pairs: Vec<(&str, usize)> = options
            .iter()
            .map(|o| (o.genre.as_str(), o.count))
            .collect();
        // Action has 16 distinct titles (15 + dup counted once), Épic sorts before Indie.
        assert_eq!(
            pairs,
            vec![
                ("Action", 16),
                ("Épic", 1),
                ("Indie", 16),
                ("Role-Playing", 15),
                ("Strategy", 14),
            ]
        );

        // Without extras, only the chosen genre (if in `wanted`) is kept with count 0.
        assert!(genre_options(&wanted, &refs, None, None).is_empty());
        assert_eq!(
            genre_options(&wanted, &refs, None, Some("Indie")),
            vec![GenreOption {
                genre: "Indie".to_owned(),
                count: 0,
            }]
        );
    }
}
