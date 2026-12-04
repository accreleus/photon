//! The agent side of `codec-pyrowave.md` §Packing and §Coverage: one frame's packets into
//! datagram payloads (the 12-byte PyroWave header, then packets or one part of an oversized
//! block). The fake agent sends these; the receiver's tests check the round trip.

use super::wire::PyroWaveHeader;

enum Group<'a> {
    Packets {
        first_carried: Option<u32>,
        bytes: Vec<u8>,
    },
    Oversized {
        index: u32,
        bytes: &'a [u8],
    },
}

/// Splits one PyroWave frame (the SOF, then blocks by increasing index) into datagram payloads
/// of at most `room` bytes of packets each, with `n` the configuration's block count.
pub fn packetize_pyrowave(frame: &[u8], n: u32, room: usize) -> Vec<Vec<u8>> {
    let mut groups: Vec<Group<'_>> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut cur_first: Option<u32> = None;
    let mut at = 0;
    let close = |groups: &mut Vec<Group<'_>>, cur: &mut Vec<u8>, first: &mut Option<u32>| {
        if !cur.is_empty() {
            groups.push(Group::Packets {
                first_carried: first.take(),
                bytes: std::mem::take(cur),
            });
        }
    };
    while at + 8 <= frame.len() {
        let w0 = u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
        let (len, index) = if w0 >> 31 != 0 {
            (8, None)
        } else {
            let words = ((w0 >> 16) & 0xfff) as usize;
            (
                words * 4,
                Some(u32::from_le_bytes(frame[at + 4..at + 8].try_into().unwrap()) >> 8),
            )
        };
        let packet = &frame[at..(at + len).min(frame.len())];
        at += len;
        if packet.len() > room {
            close(&mut groups, &mut cur, &mut cur_first);
            groups.push(Group::Oversized {
                index: index.unwrap_or(0),
                bytes: packet,
            });
            continue;
        }
        if cur.len() + packet.len() > room {
            close(&mut groups, &mut cur, &mut cur_first);
        }
        if cur_first.is_none() {
            cur_first = index;
        }
        cur.extend_from_slice(packet);
    }
    close(&mut groups, &mut cur, &mut cur_first);

    let first_of = |g: &Group<'_>| match g {
        Group::Packets { first_carried, .. } => *first_carried,
        Group::Oversized { index, .. } => Some(*index),
    };
    let mut out = Vec::new();
    let mut start = 0u32;
    for i in 0..groups.len() {
        let end = groups[i + 1..].iter().find_map(first_of).unwrap_or(n);
        match &groups[i] {
            Group::Packets { bytes, .. } => {
                let mut d = Vec::with_capacity(12 + bytes.len());
                PyroWaveHeader {
                    kind: 0,
                    part_index: 0,
                    part_count: 0,
                    first_block: start,
                    end_block: end,
                }
                .write(&mut d);
                d.extend_from_slice(bytes);
                out.push(d);
            }
            Group::Oversized { index, bytes } => {
                let parts: Vec<&[u8]> = bytes.chunks(room).collect();
                for (j, part) in parts.iter().enumerate() {
                    let mut d = Vec::with_capacity(12 + part.len());
                    PyroWaveHeader {
                        kind: 1,
                        part_index: j as u8,
                        part_count: parts.len() as u8,
                        first_block: *index,
                        end_block: end,
                    }
                    .write(&mut d);
                    d.extend_from_slice(part);
                    out.push(d);
                }
            }
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pyrowave::{parse_pwv1, Layout};

    #[test]
    fn coverage_partitions_the_block_indices() {
        for name in [
            "detail_320x192_xhi.pwv1",
            "flat_320x192_hi.pwv1",
            "detail_200x114_lo.pwv1",
        ] {
            let file = crate::pyrowave::fixtures::read(name);
            let (h, frames) = parse_pwv1(&file).unwrap();
            let n = Layout::new(h.width, h.height).unwrap().total_blocks;
            let dgs = packetize_pyrowave(frames[0], n, 1111);
            let mut expect = 0;
            let mut prev: Option<(u32, u32)> = None;
            for d in &dgs {
                let (ph, body) = PyroWaveHeader::parse(d).unwrap();
                assert!(body.len() <= 1111);
                if ph.kind == 1 && prev == Some((ph.first_block, ph.end_block)) {
                    continue; // another part of the same block
                }
                assert_eq!(ph.first_block, expect, "{name}: ranges are contiguous");
                expect = ph.end_block;
                prev = Some((ph.first_block, ph.end_block));
            }
            assert_eq!(expect, n, "{name}: the last range ends at N");
            // The SOF is the first packet of datagram 0.
            assert_eq!(
                u32::from_le_bytes(dgs[0][12..16].try_into().unwrap()) >> 31,
                1
            );
        }
    }
}
