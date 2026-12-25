//! The heavier weights of a variable font, each made into a font file of its own.
//!
//! From Android 12 the system's Roboto is one variable file, whose default
//! instance is the regular weight, and there is no static semibold beside it.
//! `gpui_wgpu` picks a weight among a family's *faces* and rasterises a face at
//! its default instance, so every weight looked regular. [`heavier_faces`] gives
//! it the faces it looks for.
//!
//! What an instance is: every outline and advance moved by its `gvar` deltas at
//! that weight (every other axis at its default), the weight class set, and the
//! variation tables left out. Left out too are the hinting programs, which would
//! need `cvar`. Kerning stays the regular weight's. Anything unexpected in the
//! file answers `None`: the text is then regular, as it was.
//!
//! Nothing of Android's is used, so the tests run on any host.

/// Medium, semibold and bold (`OS/2.usWeightClass`).
const HEAVIER: [u16; 3] = [500, 600, 700];

/// The static faces to add beside the variable font `data`: none if it is not one
/// with a weight axis, or cannot be read.
pub fn heavier_faces(data: &[u8]) -> Vec<Vec<u8>> {
    HEAVIER
        .into_iter()
        .filter_map(|weight| static_instance(data, weight))
        .collect()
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
    let (loca, glyf) = (tables.get(b"loca")?, tables.get(b"glyf")?);

    let mut new_glyf = Vec::with_capacity(glyf.len());
    let mut new_loca = Vec::with_capacity((glyph_count + 1) * 4);
    let mut new_hmtx = Vec::with_capacity(glyph_count * 4);
    let mut widest = 0;
    for glyph in 0..glyph_count {
        let offset = |index: usize| {
            Some(if long_offsets {
                u32_at(loca, index * 4)? as usize
            } else {
                usize::from(u16_at(loca, index * 2)?) * 2
            })
        };
        let outline = glyf.get(offset(glyph)?..offset(glyph + 1)?)?;
        push_u32(&mut new_loca, new_glyf.len() as u32);
        let metric = vary_glyph(
            outline,
            metrics.of(glyph)?,
            glyph,
            &variations,
            &mut new_glyf,
        )?;
        new_glyf.resize(new_glyf.len().next_multiple_of(4), 0);
        widest = widest.max(metric.advance);
        push_u16(&mut new_hmtx, metric.advance);
        push_u16(&mut new_hmtx, metric.side_bearing as u16);
    }
    push_u32(&mut new_loca, new_glyf.len() as u32);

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
    Some(font_file(&kept))
}

/// Tables that say how the font varies, and those that hint it.
const LEFT_OUT: [&[u8; 4]; 15] = [
    b"fvar", b"avar", b"gvar", b"cvar", b"HVAR", b"VVAR", b"MVAR", b"STAT", b"cvt ", b"fpgm",
    b"prep", b"hdmx", b"LTSH", b"VDMX", b"DSIG",
];

// --- bytes ---------------------------------------------------------------------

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

struct Tables<'a>(Vec<(Tag, &'a [u8])>);

impl<'a> Tables<'a> {
    /// A single TrueType font: no collection, and no CFF outlines.
    fn read(data: &'a [u8]) -> Option<Self> {
        if u32_at(data, 0)? != 0x0001_0000 {
            return None;
        }
        (0..usize::from(u16_at(data, 4)?))
            .map(|index| {
                let record = data.get(12 + index * 16..)?;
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
fn font_file(tables: &[(Tag, &[u8])]) -> Vec<u8> {
    let count = tables.len() as u16;
    let power = count.checked_ilog2().unwrap_or(0) as u16;
    let mut file = Vec::new();
    push_u32(&mut file, 0x0001_0000);
    push_u16(&mut file, count);
    push_u16(&mut file, 16 << power);
    push_u16(&mut file, power);
    push_u16(&mut file, (count * 16).saturating_sub(16 << power));
    let mut start = 12 + tables.len() * 16;
    for (tag, table) in tables {
        let sum = table.chunks(4).fold(0u32, |sum, chunk| {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            sum.wrapping_add(u32::from_be_bytes(word))
        });
        file.extend_from_slice(tag);
        push_u32(&mut file, sum);
        push_u32(&mut file, start as u32);
        push_u32(&mut file, table.len() as u32);
        start += table.len().next_multiple_of(4);
    }
    for (_, table) in tables {
        file.extend_from_slice(table);
        file.resize(file.len().next_multiple_of(4), 0);
    }
    file
}

// --- where in the design space ---------------------------------------------------

/// Where `weight` is on every axis of the font, -1 to 1 with 0 the default.
fn normalised(tables: &Tables, weight: u16) -> Option<Vec<f32>> {
    let fvar = tables.get(b"fvar")?;
    let first = usize::from(u16_at(fvar, 4)?);
    let count = usize::from(u16_at(fvar, 8)?);
    let size = usize::from(u16_at(fvar, 10)?);
    let fixed = |at| u32_at(fvar, at).map(|value| value as i32 as f32 / 65536.0);
    let mut coordinates = vec![0.0; count];
    let mut found = None;
    for index in 0..count {
        let axis = first + index * size;
        if fvar.get(axis..axis + 4)? != b"wght" {
            continue;
        }
        let (least, usual, most) = (fixed(axis + 4)?, fixed(axis + 8)?, fixed(axis + 12)?);
        let weight = f32::from(weight);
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
        coordinates[index] = remapped(avar, index, coordinates[index])?;
    }
    // As the format stores it, so that a master is met exactly.
    coordinates[index] = (coordinates[index] * 16384.0).round() / 16384.0;
    Some(coordinates)
}

/// `coordinate` through the `avar` segments of axis `axis`.
fn remapped(avar: &[u8], axis: usize, coordinate: f32) -> Option<f32> {
    // Version 2 maps one axis by another.
    if u16_at(avar, 0)? != 1 {
        return None;
    }
    let mut at = 8;
    for _ in 0..axis {
        at += 2 + usize::from(u16_at(avar, at)?) * 4;
    }
    let count = usize::from(u16_at(avar, at)?);
    let pairs = (0..count)
        .map(|index| {
            let pair = at + 2 + index * 4;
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
            glyph * 4 + 2
        } else {
            self.long * 4 + (glyph - self.long) * 2
        };
        Some(Metric {
            advance: u16_at(self.hmtx, last * 4)?,
            side_bearing: i16_at(self.hmtx, side_bearing)?,
        })
    }
}

// --- deltas ------------------------------------------------------------------------

type Point = (f32, f32);

/// After a glyph's points come four of its metrics: its left and right edge, and two of
/// vertical text.
const EDGES: usize = 4;

struct Variations<'a> {
    gvar: &'a [u8],
    coordinates: &'a [f32],
    shared_tuples: usize,
}

impl<'a> Variations<'a> {
    fn read(gvar: &'a [u8], coordinates: &'a [f32]) -> Option<Self> {
        (usize::from(u16_at(gvar, 4)?) == coordinates.len()).then_some(())?;
        Some(Variations {
            gvar,
            coordinates,
            shared_tuples: u32_at(gvar, 8)? as usize,
        })
    }

    fn of_glyph(&self, glyph: usize) -> Option<&'a [u8]> {
        if glyph >= usize::from(u16_at(self.gvar, 12)?) {
            return Some(&[]);
        }
        let long = u16_at(self.gvar, 14)? & 1 != 0;
        let offset = |index: usize| {
            Some(if long {
                u32_at(self.gvar, 20 + index * 4)? as usize
            } else {
                usize::from(u16_at(self.gvar, 20 + index * 2)?) * 2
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
                let at = self.shared_tuples + usize::from(index & NUMBER) * axes * 2;
                self.gvar.get(at..at + axes * 2)?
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
            if peak == 0.0 || at == peak {
                continue;
            }
            let (start, end) = match between {
                Some((start, end)) => (fraction_at(start, axis * 2)?, fraction_at(end, axis * 2)?),
                None => (peak.min(0.0), peak.max(0.0)),
            };
            if start > peak || peak > end || (start < 0.0 && end > 0.0) {
                // Not a region: the axis does not count.
                continue;
            }
            if at <= start || at >= end {
                return Some(0.0);
            }
            share *= if at < peak {
                (at - start) / (peak - start)
            } else {
                (end - at) / (end - peak)
            };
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
                _ => 0.0,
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
        let moves = [
            variation(&[1, 0, 1, 0, 40, 0x80]),
            variation(&[3, 2, 0, 2, 4, 2, 0, 20, 20, 0x82]),
            variation(&[1, 0, 0, 0, 30, 0x80]),
        ];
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
        font_file(&tables)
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
        let metrics = Metrics::read(&tables).unwrap();
        let advances = [0, 1, 2].map(|glyph| metrics.of(glyph).unwrap().advance);
        assert_eq!(advances, [524, 512, 500]);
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

    /// The system's file is read, not trusted.
    #[test]
    fn a_damaged_file_is_no_face_and_no_panic() {
        let whole = font(None);
        for length in 0..whole.len() {
            assert!(static_instance(&whole[..length], 700).is_none() || length + 4 > whole.len());
        }
        for at in 0..whole.len() {
            for value in [0x00, 0x7f, 0xff] {
                let mut damaged = whole.clone();
                damaged[at] = value;
                let _ = static_instance(&damaged, 700);
            }
        }
    }
}
