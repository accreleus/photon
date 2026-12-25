//! The heavier weights of a variable font, each made into a font file of its own.
//!
//! From Android 12 the system's Roboto is one variable file, whose default
//! instance is the regular weight, and there is no static semibold beside it.
//! `gpui_wgpu` picks a weight among a family's *faces* and rasterises a face at
//! its default instance, so every weight looked regular. [`heavier_faces`] gives
//! it the faces it looks for.
//!
//! What an instance is: every outline moved by its `gvar` deltas at that weight
//! (every other axis at its default), every advance by `HVAR`'s, or `gvar`'s in a
//! font without one, the weight class set, and the variation tables left out. Left
//! out too are the hinting programs, which would need `cvar`. Kerning stays the
//! regular weight's.
//!
//! The file is not trusted. Whatever it says that is unexpected or cannot be
//! followed answers `None`, never a panic: the text is then regular, as it was.
//!
//! Nothing of Android's is used, so the tests run on any host.

/// Medium, semibold and bold (`OS/2.usWeightClass`).
const HEAVIER: [u16; 3] = [500, 600, 700];

/// The static faces to add beside the variable font `data`: none if it is not one
/// with a weight axis, or cannot be read.
///
/// Each on a thread of its own: `gpui_wgpu` looks a family's faces up once, so they
/// have to be there before the first text is laid out, and an unoptimised build takes
/// some 80 ms for one.
pub fn heavier_faces(data: &[u8]) -> Vec<Vec<u8>> {
    std::thread::scope(|scope| {
        HEAVIER
            .map(|weight| scope.spawn(move || static_instance(data, weight)))
            .into_iter()
            .filter_map(|face| face.join().ok().flatten())
            .collect()
    })
}

/// The variable TrueType font `data` at `weight`, as a static font. `None` if it has
/// no weight axis, its axis does not reach `weight`, or it already is that weight.
pub fn static_instance(data: &[u8], weight: u16) -> Option<Vec<u8>> {
    let tables = Tables::read(data)?;
    let coordinates = normalised(&tables, weight)?;
    let head = tables.get(b"head")?;
    let maxp = tables.get(b"maxp")?;
    let glyph_count = usize::from(u16_at(maxp, 4)?);
    let long_offsets = u16_at(head, 50)? != 0;
    let metrics = Metrics::read(&tables)?;
    let variations = Variations::read(tables.get(b"gvar")?, &coordinates)?;
    let advances = match tables.get(b"HVAR") {
        Some(hvar) => Some(Advances::read(hvar, &coordinates)?),
        None => None,
    };
    let (loca, glyf) = (tables.get(b"loca")?, tables.get(b"glyf")?);

    let mut new_glyf = Vec::with_capacity(glyf.len());
    let mut new_loca = Vec::with_capacity((glyph_count + 1) * 4);
    let mut new_hmtx = Vec::with_capacity(glyph_count * 4);
    let mut widest = 0;
    for glyph in 0..glyph_count {
        let offset = |index: usize| {
            Some(if long_offsets {
                u32_at(loca, nth(0, index, 4)?)? as usize
            } else {
                usize::from(u16_at(loca, nth(0, index, 2)?)?) * 2
            })
        };
        let outline = glyf.get(offset(glyph)?..offset(glyph + 1)?)?;
        push_u32(&mut new_loca, u32::try_from(new_glyf.len()).ok()?);
        let mut metric = vary_glyph(
            outline,
            metrics.of(glyph)?,
            glyph,
            &variations,
            &mut new_glyf,
        )?;
        if let Some(advances) = &advances {
            let advance = f32::from(metrics.of(glyph)?.advance) + advances.delta(glyph)?;
            metric.advance = whole(advance)?.max(0) as u16;
        }
        new_glyf.resize(new_glyf.len().next_multiple_of(4), 0);
        widest = widest.max(metric.advance);
        push_u16(&mut new_hmtx, metric.advance);
        push_u16(&mut new_hmtx, metric.side_bearing as u16);
    }
    push_u32(&mut new_loca, u32::try_from(new_glyf.len()).ok()?);

    let mut new_head = head.to_vec();
    put_u16(&mut new_head, 50, 1)?;
    let mut new_hhea = tables.get(b"hhea")?.to_vec();
    put_u16(&mut new_hhea, 10, widest)?;
    put_u16(&mut new_hhea, 34, glyph_count as u16)?;
    let mut new_os2 = tables.get(b"OS/2")?.to_vec();
    put_u16(&mut new_os2, 4, weight)?;

    let kept = tables
        .0
        .iter()
        .filter(|(tag, _)| !LEFT_OUT.contains(&tag))
        .map(|&(tag, table)| {
            let table = match &tag {
                b"glyf" => &new_glyf[..],
                b"loca" => &new_loca,
                b"hmtx" => &new_hmtx,
                b"head" => &new_head,
                b"hhea" => &new_hhea,
                b"OS/2" => &new_os2,
                _ => table,
            };
            (tag, table)
        })
        .collect::<Vec<_>>();
    font_file(&kept)
}

/// Tables that say how the font varies, and those that hint it.
const LEFT_OUT: [&[u8; 4]; 15] = [
    b"fvar", b"avar", b"gvar", b"cvar", b"HVAR", b"VVAR", b"MVAR", b"STAT", b"cvt ", b"fpgm",
    b"prep", b"hdmx", b"LTSH", b"VDMX", b"DSIG",
];

// --- bytes ---------------------------------------------------------------------

/// Where item `index` of a list of `size`-byte items at `start` is.
fn nth(start: usize, index: usize, size: usize) -> Option<usize> {
    index.checked_mul(size)?.checked_add(start)
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

fn i16_at(data: &[u8], at: usize) -> Option<i16> {
    u16_at(data, at).map(|value| value as i16)
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

/// A 2.14 fixed-point number.
fn fraction_at(data: &[u8], at: usize) -> Option<f32> {
    i16_at(data, at).map(|value| f32::from(value) / 16384.0)
}

fn push_u16(data: &mut Vec<u8>, value: u16) {
    data.extend_from_slice(&value.to_be_bytes());
}

fn push_u32(data: &mut Vec<u8>, value: u32) {
    data.extend_from_slice(&value.to_be_bytes());
}

fn put_u16(data: &mut [u8], at: usize, value: u16) -> Option<()> {
    *data.get_mut(at..)?.first_chunk_mut()? = value.to_be_bytes();
    Some(())
}

/// To the nearest whole unit, halves up, as font tools round.
fn whole(value: f32) -> Option<i16> {
    let value = (value + 0.5).floor();
    (f32::from(i16::MIN)..=f32::from(i16::MAX))
        .contains(&value)
        .then_some(value as i16)
}

/// Reads one thing after another.
struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|byte| byte[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).and_then(|bytes| u16_at(bytes, 0))
    }

    fn i16(&mut self) -> Option<i16> {
        self.u16().map(|value| value as i16)
    }

    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(length)?;
        let taken = self.data.get(self.at..end)?;
        self.at = end;
        Some(taken)
    }
}

// --- the file --------------------------------------------------------------------

type Tag = [u8; 4];

/// More tables than any font has: the format names about fifty.
const MOST_TABLES: usize = 256;

struct Tables<'a>(Vec<(Tag, &'a [u8])>);

impl<'a> Tables<'a> {
    /// A single TrueType font: no collection, and no CFF outlines.
    fn read(data: &'a [u8]) -> Option<Self> {
        if u32_at(data, 0)? != 0x0001_0000 {
            return None;
        }
        let count = usize::from(u16_at(data, 4)?);
        if count > MOST_TABLES {
            return None;
        }
        (0..count)
            .map(|index| {
                let record = data.get(nth(12, index, 16)?..)?;
                let start = u32_at(record, 8)? as usize;
                let end = start.checked_add(u32_at(record, 12)? as usize)?;
                Some((*record.first_chunk()?, data.get(start..end)?))
            })
            .collect::<Option<Vec<_>>>()
            .map(Tables)
    }

    fn get(&self, tag: &Tag) -> Option<&'a [u8]> {
        self.0
            .iter()
            .find_map(|(name, table)| (name == tag).then_some(*table))
    }
}

/// `tables`, in the order they have, as a font file. `head.checkSumAdjustment` stays
/// what it was: nothing that reads the result looks at it.
fn font_file(tables: &[(Tag, &[u8])]) -> Option<Vec<u8>> {
    let count = u16::try_from(tables.len()).ok()?;
    let power = count.checked_ilog2().unwrap_or(0) as u16;
    let mut file = Vec::new();
    push_u32(&mut file, 0x0001_0000);
    push_u16(&mut file, count);
    push_u16(&mut file, 16 << power);
    push_u16(&mut file, power);
    push_u16(
        &mut file,
        count.checked_mul(16)?.saturating_sub(16 << power),
    );
    let mut start = 12 + tables.len() * 16;
    for (tag, table) in tables {
        let sum = table.chunks(4).fold(0u32, |sum, chunk| {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            sum.wrapping_add(u32::from_be_bytes(word))
        });
        file.extend_from_slice(tag);
        push_u32(&mut file, sum);
        push_u32(&mut file, u32::try_from(start).ok()?);
        push_u32(&mut file, u32::try_from(table.len()).ok()?);
        start = start.checked_add(table.len().checked_next_multiple_of(4)?)?;
    }
    for (_, table) in tables {
        file.extend_from_slice(table);
        file.resize(file.len().next_multiple_of(4), 0);
    }
    Some(file)
}

// --- where in the design space ---------------------------------------------------

/// More axes than any font has.
const MOST_AXES: usize = 64;

/// Where `weight` is on every axis of the font, -1 to 1 with 0 the default.
fn normalised(tables: &Tables, weight: u16) -> Option<Vec<f32>> {
    let fvar = tables.get(b"fvar")?;
    let first = usize::from(u16_at(fvar, 4)?);
    let count = usize::from(u16_at(fvar, 8)?);
    let size = usize::from(u16_at(fvar, 10)?);
    if count > MOST_AXES || size < 20 {
        return None;
    }
    let fixed = |at| u32_at(fvar, at).map(|value| value as i32 as f32 / 65536.0);
    let mut coordinates = vec![0.0; count];
    let mut found = None;
    for index in 0..count {
        let axis = nth(first, index, size)?;
        if fvar.get(axis..axis + 4)? != b"wght" {
            continue;
        }
        let (least, usual, most) = (fixed(axis + 4)?, fixed(axis + 8)?, fixed(axis + 12)?);
        let weight = f32::from(weight);
        if !(least <= usual && usual <= most) {
            return None;
        }
        if !(least..=most).contains(&weight) || weight == usual {
            return None;
        }
        coordinates[index] = if weight < usual {
            (weight - usual) / (usual - least)
        } else {
            (weight - usual) / (most - usual)
        };
        found = Some(index);
    }
    let index = found?;
    if let Some(avar) = tables.get(b"avar") {
        coordinates[index] = remapped(avar, index, count, coordinates[index])?;
    }
    // As the format stores it, so that a master is met exactly.
    coordinates[index] = (coordinates[index] * 16384.0).round() / 16384.0;
    Some(coordinates)
}

/// `coordinate` through the `avar` segments of axis `axis`.
fn remapped(avar: &[u8], axis: usize, axes: usize, coordinate: f32) -> Option<f32> {
    // Version 2 maps one axis by another.
    if u16_at(avar, 0)? != 1 || usize::from(u16_at(avar, 6)?) != axes {
        return None;
    }
    let mut at = 8;
    for _ in 0..axis {
        at = nth(at + 2, usize::from(u16_at(avar, at)?), 4)?;
    }
    let count = usize::from(u16_at(avar, at)?);
    let pairs = (0..count)
        .map(|index| {
            let pair = nth(at + 2, index, 4)?;
            Some((fraction_at(avar, pair)?, fraction_at(avar, pair + 2)?))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(
        pairs
            .windows(2)
            .find(|pair| (pair[0].0..=pair[1].0).contains(&coordinate) && pair[0].0 < pair[1].0)
            .map_or(coordinate, |pair| {
                let ((from, to), (next_from, next_to)) = (pair[0], pair[1]);
                to + (next_to - to) * (coordinate - from) / (next_from - from)
            }),
    )
}

// --- metrics -----------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Metric {
    advance: u16,
    side_bearing: i16,
}

struct Metrics<'a> {
    hmtx: &'a [u8],
    /// Glyphs with an advance of their own; the rest have the last one's.
    long: usize,
}

impl<'a> Metrics<'a> {
    fn read(tables: &Tables<'a>) -> Option<Self> {
        let long = usize::from(u16_at(tables.get(b"hhea")?, 34)?);
        let hmtx = tables.get(b"hmtx")?;
        (long > 0).then_some(Metrics { hmtx, long })
    }

    fn of(&self, glyph: usize) -> Option<Metric> {
        let last = glyph.min(self.long - 1);
        let side_bearing = if glyph < self.long {
            nth(2, glyph, 4)?
        } else {
            nth(nth(0, self.long, 4)?, glyph - self.long, 2)?
        };
        Some(Metric {
            advance: u16_at(self.hmtx, nth(0, last, 4)?)?,
            side_bearing: i16_at(self.hmtx, side_bearing)?,
        })
    }
}

/// How the advances change: `HVAR`, for text laid out without the outlines. A font may keep
/// the changes here alone, with none in `gvar`.
struct Advances<'a> {
    /// The deltas and where they apply (`ItemVariationStore`).
    store: &'a [u8],
    /// Which deltas are a glyph's; without one, the first list's, by glyph.
    map: Option<&'a [u8]>,
    coordinates: &'a [f32],
}

impl<'a> Advances<'a> {
    fn read(hvar: &'a [u8], coordinates: &'a [f32]) -> Option<Self> {
        let map = u32_at(hvar, 8)? as usize;
        let store = hvar.get(u32_at(hvar, 4)? as usize..)?;
        (u16_at(hvar, 0)? == 1 && u16_at(store, 0)? == 1).then_some(())?;
        Some(Advances {
            store,
            map: match map {
                0 => None,
                map => Some(hvar.get(map..)?),
            },
            coordinates,
        })
    }

    /// The list a glyph's deltas are in, and its row there.
    fn row_of(&self, glyph: usize) -> Option<(usize, usize)> {
        let Some(map) = self.map else {
            return Some((0, glyph));
        };
        let entry = *map.get(1)?;
        let (count, first) = match map.first()? {
            0 => (usize::from(u16_at(map, 2)?), 4),
            1 => (u32_at(map, 2)? as usize, 6),
            _ => return None,
        };
        let size = usize::from(entry >> 4 & 0x03) + 1;
        // Glyphs past the end have the last one's.
        let at = nth(first, glyph.min(count.checked_sub(1)?), size)?;
        let packed = map
            .get(at..at.checked_add(size)?)?
            .iter()
            .fold(0u32, |packed, byte| packed << 8 | u32::from(*byte));
        let row_bits = u32::from(entry & 0x0f) + 1;
        let row = packed & ((1 << row_bits) - 1);
        Some(((packed >> row_bits) as usize, row as usize))
    }

    /// What is added to `glyph`'s advance.
    fn delta(&self, glyph: usize) -> Option<f32> {
        const LONG: u16 = 0x8000;
        let (list, row) = self.row_of(glyph)?;
        if (list, row) == (0xffff, 0xffff) {
            return Some(0.0);
        }
        if list >= usize::from(u16_at(self.store, 6)?) {
            return None;
        }
        let list = u32_at(self.store, nth(8, list, 4)?)? as usize;
        let list = self.store.get(list..)?;
        if row >= usize::from(u16_at(list, 0)?) {
            return None;
        }
        let wide = u16_at(list, 2)?;
        let regions = usize::from(u16_at(list, 4)?);
        let wide_count = usize::from(wide & !LONG);
        if wide_count > regions {
            return None;
        }
        // A row has its wide deltas first; the others take half the room.
        let half = if wide & LONG != 0 { 2 } else { 1 };
        let row_size = nth(0, regions + wide_count, half)?;
        let mut deltas = Cursor {
            data: list,
            at: nth(nth(6, regions, 2)?, row, row_size)?,
        };
        let mut sum = 0.0;
        for index in 0..regions {
            let delta = match (index < wide_count, half) {
                (true, 2) => u32_at(deltas.take(4)?, 0)? as i32 as f32,
                (true, _) | (false, 2) => f32::from(deltas.i16()?),
                (false, _) => f32::from(deltas.u8()? as i8),
            };
            sum += delta * self.share(usize::from(u16_at(list, nth(6, index, 2)?)?))?;
        }
        Some(sum)
    }

    /// How much of region `index`'s deltas apply at the coordinates, 0 to 1.
    fn share(&self, index: usize) -> Option<f32> {
        let regions = self.store.get(u32_at(self.store, 2)? as usize..)?;
        let axes = self.coordinates.len();
        if usize::from(u16_at(regions, 0)?) != axes || index >= usize::from(u16_at(regions, 2)?) {
            return None;
        }
        let region = nth(4, index, axes * 6)?;
        let mut share = 1.0;
        for (axis, &at) in self.coordinates.iter().enumerate() {
            let axis = nth(region, axis, 6)?;
            let edge = |which: usize| fraction_at(regions, axis + which * 2);
            share *= share_on_axis(at, edge(0)?, edge(1)?, edge(2)?);
        }
        Some(share)
    }
}

// --- deltas ------------------------------------------------------------------------

/// How much a delta counts at `at` on one axis: all at its peak, none from `start` or `end` on.
fn share_on_axis(at: f32, start: f32, peak: f32, end: f32) -> f32 {
    if peak == 0.0 || at == peak || start > peak || peak > end || (start < 0.0 && end > 0.0) {
        // At the peak, or no region: then the axis does not count.
        1.0
    } else if at <= start || at >= end {
        0.0
    } else if at < peak {
        (at - start) / (peak - start)
    } else {
        (end - at) / (end - peak)
    }
}

type Point = (f32, f32);

/// After a glyph's points come four of its metrics: its left and right edge, and two of
/// vertical text.
const EDGES: usize = 4;

struct Variations<'a> {
    gvar: &'a [u8],
    coordinates: &'a [f32],
    shared_tuples: usize,
    shared_tuple_count: usize,
}

impl<'a> Variations<'a> {
    fn read(gvar: &'a [u8], coordinates: &'a [f32]) -> Option<Self> {
        (usize::from(u16_at(gvar, 4)?) == coordinates.len()).then_some(())?;
        Some(Variations {
            gvar,
            coordinates,
            shared_tuples: u32_at(gvar, 8)? as usize,
            shared_tuple_count: usize::from(u16_at(gvar, 6)?),
        })
    }

    fn of_glyph(&self, glyph: usize) -> Option<&'a [u8]> {
        if glyph >= usize::from(u16_at(self.gvar, 12)?) {
            return Some(&[]);
        }
        let long = u16_at(self.gvar, 14)? & 1 != 0;
        let offset = |index: usize| {
            Some(if long {
                u32_at(self.gvar, nth(20, index, 4)?)? as usize
            } else {
                usize::from(u16_at(self.gvar, nth(20, index, 2)?)?) * 2
            })
        };
        let data = self.gvar.get(u32_at(self.gvar, 16)? as usize..)?;
        data.get(offset(glyph)?..offset(glyph + 1)?)
    }

    /// How far each of `points` moves. Points the font gives no delta for follow their
    /// neighbours on the contour; `contour_ends` has none for a composite, whose parts do not.
    fn deltas(&self, glyph: usize, points: &[Point], contour_ends: &[usize]) -> Option<Vec<Point>> {
        const SHARED_POINTS: u16 = 0x8000;
        const OWN_PEAK: u16 = 0x8000;
        const BETWEEN: u16 = 0x4000;
        const OWN_POINTS: u16 = 0x2000;
        const NUMBER: u16 = 0x0fff;

        let mut moved = vec![(0.0, 0.0); points.len()];
        let data = self.of_glyph(glyph)?;
        if data.is_empty() {
            return Some(moved);
        }
        let axes = self.coordinates.len();
        let tuples = u16_at(data, 0)?;
        let mut headers = Cursor { data, at: 4 };
        let mut serialized = Cursor {
            data,
            at: usize::from(u16_at(data, 2)?),
        };
        let shared_points = if tuples & SHARED_POINTS != 0 {
            point_numbers(&mut serialized)?
        } else {
            None
        };
        for _ in 0..tuples & NUMBER {
            let size = usize::from(headers.u16()?);
            let index = headers.u16()?;
            let peak = if index & OWN_PEAK != 0 {
                headers.take(axes * 2)?
            } else {
                let index = usize::from(index & NUMBER);
                if index >= self.shared_tuple_count {
                    return None;
                }
                let at = nth(self.shared_tuples, index, axes * 2)?;
                self.gvar.get(at..at.checked_add(axes * 2)?)?
            };
            let between = if index & BETWEEN != 0 {
                Some((headers.take(axes * 2)?, headers.take(axes * 2)?))
            } else {
                None
            };
            let mut tuple = Cursor {
                data: serialized.take(size)?,
                at: 0,
            };
            let share = self.share(peak, between)?;
            if share == 0.0 {
                continue;
            }
            let own_points;
            let numbers = if index & OWN_POINTS != 0 {
                own_points = point_numbers(&mut tuple)?;
                own_points.as_deref()
            } else {
                shared_points.as_deref()
            };
            let count = numbers.map_or(points.len(), <[usize]>::len);
            let across = packed_deltas(&mut tuple, count)?;
            let up = packed_deltas(&mut tuple, count)?;
            let mut given = vec![None; points.len()];
            for (nth, delta) in across.into_iter().zip(up).enumerate() {
                let number = numbers.map_or(nth, |numbers| numbers[nth]);
                *given.get_mut(number)? = Some(delta);
            }
            if numbers.is_some() {
                follow_neighbours(points, contour_ends, &mut given)?;
            }
            for (moved, delta) in moved.iter_mut().zip(given) {
                let (x, y) = delta.unwrap_or_default();
                moved.0 += x * share;
                moved.1 += y * share;
            }
        }
        Some(moved)
    }

    /// How much of a tuple's deltas apply at the coordinates, 0 to 1.
    fn share(&self, peak: &[u8], between: Option<(&[u8], &[u8])>) -> Option<f32> {
        let mut share = 1.0;
        for (axis, &at) in self.coordinates.iter().enumerate() {
            let peak = fraction_at(peak, axis * 2)?;
            let (start, end) = match between {
                Some((start, end)) => (fraction_at(start, axis * 2)?, fraction_at(end, axis * 2)?),
                None => (peak.min(0.0), peak.max(0.0)),
            };
            share *= share_on_axis(at, start, peak, end);
        }
        Some(share)
    }
}

/// The points a tuple has deltas for; `None` inside is all of them.
fn point_numbers(data: &mut Cursor) -> Option<Option<Vec<usize>>> {
    let first = data.u8()?;
    if first == 0 {
        return Some(None);
    }
    let count = if first & 0x80 != 0 {
        usize::from(first & 0x7f) << 8 | usize::from(data.u8()?)
    } else {
        usize::from(first)
    };
    let mut numbers = Vec::with_capacity(count);
    let mut number = 0;
    while numbers.len() < count {
        let run = data.u8()?;
        for _ in 0..=run & 0x7f {
            number += if run & 0x80 != 0 {
                usize::from(data.u16()?)
            } else {
                usize::from(data.u8()?)
            };
            numbers.push(number);
        }
    }
    (numbers.len() == count).then_some(Some(numbers))
}

fn packed_deltas(data: &mut Cursor, count: usize) -> Option<Vec<f32>> {
    let mut deltas = Vec::with_capacity(count);
    while deltas.len() < count {
        let run = data.u8()?;
        for _ in 0..=run & 0x3f {
            deltas.push(match run & 0xc0 {
                0x00 => f32::from(data.u8()? as i8),
                0x40 => f32::from(data.i16()?),
                0x80 => 0.0,
                // 32-bit deltas, which `gvar` does not have.
                _ => return None,
            });
        }
    }
    (deltas.len() == count).then_some(deltas)
}

/// Gives a contour's points without a delta one from the nearest points before and after
/// that have one. A contour with none stays where it is.
fn follow_neighbours(
    points: &[Point],
    contour_ends: &[usize],
    given: &mut [Option<Point>],
) -> Option<()> {
    let mut start = 0;
    for &end in contour_ends {
        let count = (end + 1).checked_sub(start)?;
        let known = (start..=end)
            .filter(|&point| given.get(point).copied().flatten().is_some())
            .collect::<Vec<_>>();
        for (nth, &before) in known.iter().enumerate() {
            let after = known[(nth + 1) % known.len()];
            let (first, last) = (given[before]?, given[after]?);
            let mut point = start + (before - start + 1) % count;
            while point != after {
                let along = |axis: fn(Point) -> f32| {
                    between(
                        axis(points[point]),
                        (axis(points[before]), axis(first)),
                        (axis(points[after]), axis(last)),
                    )
                };
                given[point] = Some((along(|point| point.0), along(|point| point.1)));
                point = start + (point - start + 1) % count;
            }
        }
        start = end + 1;
    }
    Some(())
}

/// The delta at `at`, between two places with known ones: in proportion between them, and
/// the nearer one's outside.
fn between(at: f32, one: (f32, f32), other: (f32, f32)) -> f32 {
    let (low, high) = if one.0 <= other.0 {
        (one, other)
    } else {
        (other, one)
    };
    if low.0 == high.0 {
        if low.1 == high.1 { low.1 } else { 0.0 }
    } else if at <= low.0 {
        low.1
    } else if at >= high.0 {
        high.1
    } else {
        low.1 + (high.1 - low.1) * (at - low.0) / (high.0 - low.0)
    }
}

// --- outlines ------------------------------------------------------------------------

/// Writes the glyph `outline` as it is at the coordinates; what its metrics are there.
fn vary_glyph(
    outline: &[u8],
    metric: Metric,
    glyph: usize,
    variations: &Variations,
    out: &mut Vec<u8>,
) -> Option<Metric> {
    let x_min = if outline.is_empty() {
        0.0
    } else {
        f32::from(i16_at(outline, 2)?)
    };
    let left = x_min - f32::from(metric.side_bearing);
    let edges = [
        (left, 0.0),
        (left + f32::from(metric.advance), 0.0),
        (0.0, 0.0),
        (0.0, 0.0),
    ];
    // The new metrics, once the glyph's own points are known to start at `x_min`.
    let moved_metric = |x_min: f32, edge_deltas: &[Point]| {
        let left = left + edge_deltas[0].0;
        let right = edges[1].0 + edge_deltas[1].0;
        Some(Metric {
            advance: whole(right - left)?.max(0) as u16,
            side_bearing: whole(x_min - left)?,
        })
    };

    if outline.is_empty() {
        let deltas = variations.deltas(glyph, &edges, &[])?;
        return moved_metric(0.0, &deltas);
    }
    let contours = i16_at(outline, 0)?;
    if contours < 0 {
        let parts = parts(outline)?;
        let mut points = parts
            .iter()
            .map(|part| (f32::from(part.across), f32::from(part.up)))
            .collect::<Vec<_>>();
        points.extend(edges);
        let deltas = variations.deltas(glyph, &points, &[])?;
        // The box stays the default instance's. The side bearing is told from the same box,
        // which is what places the outline.
        out.extend_from_slice(outline.get(..10)?);
        write_parts(&parts, &deltas, out)?;
        return moved_metric(x_min, &deltas[parts.len()..]);
    }

    let simple = Simple::read(outline, contours as usize)?;
    let mut points = simple.points.clone();
    points.extend(edges);
    let deltas = variations.deltas(glyph, &points, &simple.contour_ends)?;
    let moved = simple
        .points
        .iter()
        .zip(&deltas)
        .map(|(point, delta)| Some((whole(point.0 + delta.0)?, whole(point.1 + delta.1)?)))
        .collect::<Option<Vec<_>>>()?;
    let x_min = simple.write(&moved, out)?;
    moved_metric(f32::from(x_min), &deltas[deltas.len() - EDGES..])
}

const ON_CURVE: u8 = 0x01;
const X_SHORT: u8 = 0x02;
const Y_SHORT: u8 = 0x04;
const REPEAT: u8 = 0x08;
const X_SAME_OR_POSITIVE: u8 = 0x10;
const Y_SAME_OR_POSITIVE: u8 = 0x20;
const OVERLAP: u8 = 0x40;

struct Simple {
    contour_ends: Vec<usize>,
    flags: Vec<u8>,
    points: Vec<Point>,
}

impl Simple {
    fn read(outline: &[u8], contours: usize) -> Option<Self> {
        let mut data = Cursor {
            data: outline,
            at: 10,
        };
        let contour_ends = (0..contours)
            .map(|_| data.u16().map(usize::from))
            .collect::<Option<Vec<_>>>()?;
        contour_ends
            .is_sorted_by(|one, next| one < next)
            .then_some(())?;
        let count = contour_ends.last().map_or(0, |end| end + 1);
        let hinting = usize::from(data.u16()?);
        data.take(hinting)?;
        let mut flags = Vec::with_capacity(count);
        while flags.len() < count {
            let flag = data.u8()?;
            let times = if flag & REPEAT != 0 { data.u8()? } else { 0 };
            flags.extend(std::iter::repeat_n(flag, usize::from(times) + 1));
        }
        flags.truncate(count);
        let mut along = |short: u8, same_or_positive: u8| {
            let mut at = 0i32;
            flags
                .iter()
                .map(|flag| {
                    at += match (flag & short != 0, flag & same_or_positive != 0) {
                        (true, true) => i32::from(data.u8()?),
                        (true, false) => -i32::from(data.u8()?),
                        (false, true) => 0,
                        (false, false) => i32::from(data.i16()?),
                    };
                    Some(at as f32)
                })
                .collect::<Option<Vec<_>>>()
        };
        let across = along(X_SHORT, X_SAME_OR_POSITIVE)?;
        let up = along(Y_SHORT, Y_SAME_OR_POSITIVE)?;
        Some(Simple {
            contour_ends,
            points: across.into_iter().zip(up).collect(),
            flags,
        })
    }

    /// The glyph with its points at `points`; the least x among them.
    fn write(&self, points: &[(i16, i16)], out: &mut Vec<u8>) -> Option<i16> {
        let least = |axis: fn(&(i16, i16)) -> i16| points.iter().map(axis).min().unwrap_or(0);
        let most = |axis: fn(&(i16, i16)) -> i16| points.iter().map(axis).max().unwrap_or(0);
        let x_min = least(|point| point.0);
        push_u16(out, self.contour_ends.len() as u16);
        push_u16(out, x_min as u16);
        push_u16(out, least(|point| point.1) as u16);
        push_u16(out, most(|point| point.0) as u16);
        push_u16(out, most(|point| point.1) as u16);
        for end in &self.contour_ends {
            push_u16(out, *end as u16);
        }
        // No hinting.
        push_u16(out, 0);
        let mut across = Vec::new();
        let mut up = Vec::new();
        let mut last = (0i16, 0i16);
        for (point, flag) in points.iter().zip(&self.flags) {
            let step = |from: i16, to: i16, short: u8, same: u8, out: &mut Vec<u8>| {
                let by = i32::from(to) - i32::from(from);
                Some(match by {
                    0 => same,
                    -255..=255 => {
                        out.push(by.unsigned_abs() as u8);
                        if by > 0 { short | same } else { short }
                    }
                    _ => {
                        push_u16(out, i16::try_from(by).ok()? as u16);
                        0
                    }
                })
            };
            out.push(
                flag & (ON_CURVE | OVERLAP)
                    | step(last.0, point.0, X_SHORT, X_SAME_OR_POSITIVE, &mut across)?
                    | step(last.1, point.1, Y_SHORT, Y_SAME_OR_POSITIVE, &mut up)?,
            );
            last = *point;
        }
        out.extend(across);
        out.extend(up);
        Some(x_min)
    }
}

/// One glyph drawn as part of another.
struct Part<'a> {
    flags: u16,
    glyph: u16,
    /// Where it goes, or two point numbers without `OFFSETS`.
    across: i16,
    up: i16,
    /// Its scale, as stored.
    scale: &'a [u8],
}

const WORDS: u16 = 0x0001;
const OFFSETS: u16 = 0x0002;
const ONE_SCALE: u16 = 0x0008;
const MORE: u16 = 0x0020;
const TWO_SCALES: u16 = 0x0040;
const MATRIX: u16 = 0x0080;
const HINTED: u16 = 0x0100;

fn parts(outline: &[u8]) -> Option<Vec<Part<'_>>> {
    let mut data = Cursor {
        data: outline,
        at: 10,
    };
    let mut parts = Vec::new();
    loop {
        let flags = data.u16()?;
        let glyph = data.u16()?;
        let mut argument = || {
            Some(match (flags & WORDS != 0, flags & OFFSETS != 0) {
                (true, _) => data.i16()?,
                (false, true) => i16::from(data.u8()? as i8),
                (false, false) => i16::from(data.u8()?),
            })
        };
        let (across, up) = (argument()?, argument()?);
        let scale = data.take(match flags & (ONE_SCALE | TWO_SCALES | MATRIX) {
            0 => 0,
            ONE_SCALE => 2,
            TWO_SCALES => 4,
            _ => 8,
        })?;
        parts.push(Part {
            flags,
            glyph,
            across,
            up,
            scale,
        });
        if flags & MORE == 0 {
            return Some(parts);
        }
    }
}

fn write_parts(parts: &[Part], deltas: &[Point], out: &mut Vec<u8>) -> Option<()> {
    for (part, delta) in parts.iter().zip(deltas) {
        let (across, up) = if part.flags & OFFSETS != 0 {
            (
                whole(f32::from(part.across) + delta.0)?,
                whole(f32::from(part.up) + delta.1)?,
            )
        } else {
            (part.across, part.up)
        };
        push_u16(out, (part.flags | WORDS) & !HINTED);
        push_u16(out, part.glyph);
        push_u16(out, across as u16);
        push_u16(out, up as u16);
        out.extend_from_slice(part.scale);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[i32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| (*value as u16).to_be_bytes())
            .collect()
    }

    fn fixed(value: i32) -> [i32; 2] {
        [value, 0]
    }

    /// A weight axis from 100 to 900 with its default at 400.
    fn fvar() -> Vec<u8> {
        let mut table = words(&[1, 0, 16, 2, 1, 20, 0, 0]);
        table.extend(b"wght");
        table.extend(words(&[fixed(100), fixed(400), fixed(900)].concat()));
        table.extend(words(&[0, 256]));
        table
    }

    /// One tuple at the axis' far end, with its points and deltas packed as given.
    fn variation(packed: &[u8]) -> Vec<u8> {
        const OWN_POINTS: i32 = 0x2000;
        let mut data = words(&[1, 8, packed.len() as i32, OWN_POINTS]);
        data.extend(packed);
        data.resize(data.len().next_multiple_of(2), 0);
        data
    }

    /// Three glyphs, each 500 wide: an empty one; a square of side 100 with a fifth point in
    /// the middle of its foot; and that square, 10 to the right.
    fn font(avar: Option<Vec<u8>>) -> Vec<u8> {
        font_with(avar, None, true)
    }

    /// [`font`], with an `HVAR`, and with or without the advances' deltas in `gvar`.
    fn font_with(avar: Option<Vec<u8>>, hvar: Option<Vec<u8>>, edges_in_gvar: bool) -> Vec<u8> {
        let mut square = words(&[1, 0, 0, 100, 100, 4, 0]);
        square.extend([0x01; 5]);
        square.extend(words(&[0, 50, 50, 0, -100]));
        square.extend(words(&[0, 0, 0, 100, 0]));
        square.push(0);
        let mut composite = words(&[-1, 10, 0, 110, 100]);
        composite.extend(words(&[i32::from(OFFSETS), 1]));
        composite.extend([10, 0]);

        // The empty glyph's right edge (its point 1) moves by 40. The square's corners 0 and 2
        // move by 0 and 20, its right edge (5 + 1) by 20. The composite's part moves by 30.
        let mut moves = [
            variation(&[1, 0, 1, 0, 40, 0x80]),
            variation(&[3, 2, 0, 2, 4, 2, 0, 20, 20, 0x82]),
            variation(&[1, 0, 0, 0, 30, 0x80]),
        ];
        if !edges_in_gvar {
            moves[0].clear();
            moves[1] = variation(&[2, 1, 0, 2, 1, 0, 20, 0x81]);
        }
        let mut gvar = words(&[1, 0, 1, 1, 0, 28, 3, 0, 0, 30]);
        let mut at = 0;
        for length in moves.iter().map(Vec::len).chain([0]) {
            gvar.extend(words(&[at / 2]));
            at += length as i32;
        }
        gvar.extend(words(&[0x4000]));
        gvar.extend(moves.concat());

        let mut head = vec![0; 54];
        put_u16(&mut head, 50, 0).unwrap();
        let mut hhea = vec![0; 36];
        put_u16(&mut hhea, 34, 1).unwrap();
        let mut os2 = vec![0; 78];
        put_u16(&mut os2, 4, 400).unwrap();
        let ends = [0, 0, square.len(), square.len() + composite.len()];
        let loca = words(&ends.map(|end| end as i32 / 2));
        let hmtx = words(&[500, 0, 0, 10]);
        let glyf = [square, composite].concat();
        let (fvar, maxp) = (fvar(), words(&[1, 0, 3]));
        let mut tables: Vec<(Tag, &[u8])> = vec![
            (*b"OS/2", &os2),
            (*b"cvt ", &[0, 0]),
            (*b"fvar", &fvar),
            (*b"glyf", &glyf),
            (*b"gvar", &gvar),
            (*b"head", &head),
            (*b"hhea", &hhea),
            (*b"hmtx", &hmtx),
            (*b"loca", &loca),
            (*b"maxp", &maxp),
        ];
        if let Some(avar) = &avar {
            tables.push((*b"avar", avar));
        }
        if let Some(hvar) = &hvar {
            tables.push((*b"HVAR", hvar));
        }
        font_file(&tables).unwrap()
    }

    /// Advances that grow by 40, 20 and 0 at the axis' far end, for the rows `map` gives the
    /// glyphs.
    fn hvar(map: Option<&[u8]>) -> Vec<u8> {
        let store = {
            let mut store = words(&[1, 0, 12, 1, 0, 22]);
            store.extend(words(&[1, 1, 0, 0x4000, 0x4000]));
            store.extend(words(&[3, 0, 1, 0]));
            store.extend([40, 20, 0]);
            store
        };
        let map_at = map.map_or(0, |_| 20 + store.len() as i32);
        let mut table = words(&[1, 0, 0, 20, 0, map_at, 0, 0, 0, 0]);
        table.extend(store);
        table.extend(map.unwrap_or_default());
        table
    }

    fn advances(file: &[u8]) -> [u16; 3] {
        let metrics = Metrics::read(&Tables::read(file).unwrap()).unwrap();
        [0, 1, 2].map(|glyph| metrics.of(glyph).unwrap().advance)
    }

    /// `font` with what `change` does to one of its tables.
    fn changed(tag: &Tag, change: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let font = font(None);
        let mut tables = Tables::read(&font)
            .unwrap()
            .0
            .into_iter()
            .map(|(tag, table)| (tag, table.to_vec()))
            .collect::<Vec<_>>();
        let table = tables.iter_mut().find(|(name, _)| name == tag).unwrap();
        change(&mut table.1);
        let tables = tables
            .iter()
            .map(|(tag, table)| (*tag, &table[..]))
            .collect::<Vec<_>>();
        font_file(&tables).unwrap()
    }

    fn glyph<'a>(tables: &Tables<'a>, glyph: usize) -> &'a [u8] {
        let offset = |index| u32_at(tables.get(b"loca").unwrap(), index * 4).unwrap() as usize;
        &tables.get(b"glyf").unwrap()[offset(glyph)..offset(glyph + 1)]
    }

    fn corners(tables: &Tables) -> Vec<Point> {
        Simple::read(glyph(tables, 1), 1).unwrap().points
    }

    /// 700 is three fifths of the way from 400 to 900: every delta counts for that much.
    #[test]
    fn a_heavier_weight_moves_the_outlines_and_the_advances() {
        let file = static_instance(&font(None), 700).unwrap();
        let tables = Tables::read(&file).unwrap();
        // The middle of the foot has no delta of its own and moves half as far as the corner.
        assert_eq!(
            corners(&tables),
            [
                (0.0, 0.0),
                (56.0, 0.0),
                (112.0, 0.0),
                (112.0, 100.0),
                (0.0, 100.0)
            ]
        );
        let square = glyph(&tables, 1);
        assert_eq!(i16_at(square, 6), Some(112), "its box is the new one");
        assert_eq!(parts(glyph(&tables, 2)).unwrap()[0].across, 28);
        assert_eq!(advances(&file), [524, 512, 500]);
    }

    /// The outlines grow by `gvar` and the advances by `HVAR`, which is all some fonts say of
    /// them: bold letters on regular advances would run into each other.
    #[test]
    fn advances_kept_in_hvar_alone_are_followed() {
        let at_700 = |hvar| static_instance(&font_with(None, hvar, false), 700).unwrap();
        let file = at_700(Some(hvar(None)));
        assert_eq!(advances(&file), [524, 512, 500]);
        assert_eq!(corners(&Tables::read(&file).unwrap())[2], (112.0, 0.0));

        // Four bits of row in one byte: the first glyph has the second row, the second the
        // first, and so has every glyph after it.
        let mapped = hvar(Some(&[0, 0x03, 0, 2, 1, 0]));
        assert_eq!(advances(&at_700(Some(mapped))), [512, 524, 524]);

        // No deltas at all for the first glyph.
        let none = hvar(Some(&[0, 0x3f, 0, 2, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 1]));
        assert_eq!(advances(&at_700(Some(none))), [500, 512, 512]);
    }

    /// Bold outlines whose advances cannot be told are not used.
    #[test]
    fn an_hvar_that_cannot_be_followed_is_no_face() {
        for (what, hvar) in [
            ("no such row", hvar(Some(&[0, 0x03, 0, 1, 3]))),
            ("no such list", hvar(Some(&[0, 0x03, 0, 1, 0x10]))),
            ("another map format", hvar(Some(&[7, 0x03, 0, 1, 0]))),
            ("an empty map", hvar(Some(&[0, 0x03, 0, 0]))),
            ("cut short", hvar(None)[..40].to_vec()),
            ("nothing in it", Vec::new()),
        ] {
            let font = font_with(None, Some(hvar), true);
            assert!(static_instance(&font, 700).is_none(), "{what}");
        }
    }

    #[test]
    fn an_axis_that_makes_no_sense_is_no_face() {
        assert!(static_instance(&changed(b"fvar", |_| ()), 700).is_some());
        for (what, at, value) in [
            ("a record too short for an axis", 10, 12),
            ("more axes than a font has", 8, 65),
            ("a default past the end", 24, 950),
            ("a default before the start", 24, 50),
        ] {
            let font = changed(b"fvar", |fvar| put_u16(fvar, at, value).unwrap());
            assert!(static_instance(&font, 700).is_none(), "{what}");
        }
    }

    /// Tuple 0 is used, and the table says that it has none.
    #[test]
    fn a_shared_tuple_the_table_does_not_have_is_no_face() {
        let font = changed(b"gvar", |gvar| put_u16(gvar, 6, 0).unwrap());
        assert!(static_instance(&font, 700).is_none());
    }

    /// 4096 tables are more than the directory's own arithmetic holds.
    #[test]
    fn a_font_of_thousands_of_tables_is_no_face() {
        let small = font(None);
        let few = usize::from(u16_at(&small, 4).unwrap());
        let more = 4096 - few;
        let mut many = small[..12].to_vec();
        put_u16(&mut many, 4, 4096).unwrap();
        for record in small[12..12 + few * 16].chunks(16) {
            let at = u32_at(record, 8).unwrap() + more as u32 * 16;
            many.extend(&record[..8]);
            push_u32(&mut many, at);
            many.extend(&record[12..]);
        }
        many.resize(many.len() + more * 16, 0);
        many.extend(&small[12 + few * 16..]);
        assert!(static_instance(&many, 700).is_none());
        let tables = vec![(*b"none", &[][..]); 4096];
        assert!(font_file(&tables).is_none());
    }

    /// `gpui_wgpu` picks a face by its weight class, and draws a variable one at its default.
    #[test]
    fn the_result_is_a_static_font_of_that_weight() {
        let file = static_instance(&font(None), 600).unwrap();
        let tables = Tables::read(&file).unwrap();
        assert_eq!(u16_at(tables.get(b"OS/2").unwrap(), 4), Some(600));
        for left_out in LEFT_OUT {
            assert!(tables.get(left_out).is_none(), "{left_out:?}");
        }
        assert_eq!(heavier_faces(&font(None)).len(), HEAVIER.len());
        assert!(heavier_faces(&file).is_empty(), "a static font has no more");
    }

    /// The axis' own map: 700 is drawn as if it were half way.
    #[test]
    fn the_axis_map_is_followed() {
        let half = 0x2000;
        let avar = words(&[
            1, 0, 0, 1, 4, -0x4000, -0x4000, 0, 0, 0x2666, half, 0x4000, 0x4000,
        ]);
        let file = static_instance(&font(Some(avar)), 700).unwrap();
        assert_eq!(corners(&Tables::read(&file).unwrap())[2], (110.0, 0.0));
    }

    #[test]
    fn a_weight_the_axis_does_not_have_is_no_face() {
        assert!(static_instance(&font(None), 400).is_none(), "the default");
        assert!(static_instance(&font(None), 950).is_none());
    }

    /// A tuple between two masters, and one of another axis.
    #[test]
    fn a_tuple_counts_only_in_its_region() {
        let share = |at: &[f32], peak: &[i32], between: Option<(&[i32], &[i32])>| {
            let between = between.map(|(start, end)| (words(start), words(end)));
            Variations {
                gvar: &[],
                coordinates: at,
                shared_tuples: 0,
                shared_tuple_count: 0,
            }
            .share(
                &words(peak),
                between.as_ref().map(|(start, end)| (&start[..], &end[..])),
            )
            .unwrap()
        };
        let half = 0x2000;
        assert_eq!(share(&[0.25], &[half], None), 0.5);
        assert_eq!(share(&[0.75], &[half], None), 0.0, "past its peak");
        assert_eq!(share(&[0.75], &[half], Some((&[0], &[0x4000]))), 0.5);
        assert_eq!(share(&[-0.5], &[half], None), 0.0, "the other way");
        assert_eq!(share(&[0.5, 0.0], &[half, half], None), 0.0, "not there");
        assert_eq!(share(&[0.5, 0.0], &[half, 0], None), 1.0);
    }

    #[test]
    fn contours_that_end_before_they_begin_are_refused() {
        let outline = |ends: [i32; 2]| {
            let mut outline = words(&[2, 0, 0, 0, 0, ends[0], ends[1], 0]);
            // Six points on the curve, each where the last one was.
            outline.extend([ON_CURVE | X_SAME_OR_POSITIVE | Y_SAME_OR_POSITIVE; 6]);
            outline
        };
        assert!(Simple::read(&outline([2, 5]), 2).is_some());
        assert!(Simple::read(&outline([5, 2]), 2).is_none());
    }

    /// The system's file is read, not trusted: every length, every byte, and many bytes at once.
    #[test]
    fn a_damaged_file_is_no_face_and_no_panic() {
        let map = [0, 0x03, 0, 2, 1, 0];
        let whole = font_with(None, Some(hvar(Some(&map))), true);
        assert!(static_instance(&whole, 700).is_some());
        // The last bytes only fill the last table up.
        for length in 0..whole.len() - 3 {
            assert!(static_instance(&whole[..length], 700).is_none(), "{length}");
        }
        for at in 0..whole.len() {
            for value in [0x00, 0x01, 0x7f, 0x80, 0xff] {
                let mut damaged = whole.clone();
                damaged[at] = value;
                let _ = static_instance(&damaged, 700);
            }
        }
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        let tables = 12 + 16 * usize::from(u16_at(&whole, 4).unwrap());
        for round in 0..20_000 {
            let mut damaged = whole.clone();
            // The directory stays, so that what it leads to is read.
            for _ in 0..1 + round % 8 {
                let at = tables + random() % (whole.len() - tables);
                damaged[at] = random() as u8;
            }
            let _ = static_instance(&damaged, 700);
        }
        for _ in 0..2_000 {
            let mut noise = vec![0, 1, 0, 0, 0, random() as u8 % 32];
            noise.extend((0..random() % 600).map(|_| random() as u8));
            assert!(static_instance(&noise, 700).is_none());
        }
    }
}
