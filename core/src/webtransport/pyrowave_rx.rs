//! PyroWave datagrams back into decodable frames (`codec-pyrowave.md` §Video datagrams,
//! §Coverage, §Receiving). One receiver per configuration.
//!
//! Each datagram is validated by the contract's drop rules and its coverage range marked as it
//! arrives; an oversized block is rejoined from its parts. A frame is handed on when all of its
//! `frag_count` datagrams have arrived, or at its deadline (one frame interval after its first
//! datagram) with what did. A caller that was held up may have datagrams waiting: after a hold-up a
//! frame past its deadline is left for as long as more of it is read, half a frame interval at most
//! ([`PyroWaveReceiver::poll`]). A newer complete frame never waits behind an older incomplete one,
//! and a frame that is not after the last one handed on is dropped. Lost blocks reach the
//! decoder as [`BLOCK_LOST`](crate::pyrowave::BLOCK_LOST), so it conceals them.

use crate::timing::{Duration, Instant};
use std::collections::BTreeMap;

use super::wire::{after16, PyroWaveHeader, VideoHeader};
use crate::pyrowave::{FrameUpload, Layout, SequenceHeader, UploadBuilder};

/// Incomplete frames held at once; a newer one past this pushes the oldest out: handed on if it was
/// past its deadline at the last poll, else dropped.
pub const MAX_PENDING_FRAMES: usize = 4;
/// How often the caller polls (the session's `TICK`).
const POLL_INTERVAL: Duration = Duration::from_millis(2);
/// A gap between two polls up to this long is never taken for a caller that was held up: twice
/// [`POLL_INTERVAL`]. It matters at frame rates above 120 fps only.
pub const POLL_JITTER: Duration = Duration::from_millis(4);
/// A larger `frag_count` is refused (about 4K at 1 Gbit/s at 60 fps fits well inside).
pub const MAX_FRAG_COUNT: u16 = 8192;

/// A frame ready for the decoder.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadyFrame {
    pub config_id: u8,
    pub frame_seq: u16,
    pub ts_90khz: u32,
    pub capture_us: u64,
    pub upload: FrameUpload,
    /// Every datagram arrived (else it was released at its deadline).
    pub complete: bool,
    pub first_arrival: Instant,
}

/// What the receiver did with datagrams, for the HUD and stats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RxCounters {
    pub datagrams: u64,
    /// Dropped by the validation rules.
    pub invalid: u64,
    /// Frames handed on complete, and at their deadline.
    pub complete_frames: u64,
    pub partial_frames: u64,
    /// Frames dropped: too old, or pushed out of the pending set.
    pub dropped_frames: u64,
}

#[derive(Debug)]
struct OversizedBlock {
    part_count: u8,
    end_block: u32,
    run_start: u16,
    parts: Vec<Option<Vec<u8>>>,
}

#[derive(Debug)]
struct Pending {
    frame_seq: u16,
    ts_90khz: u32,
    capture_us: u64,
    frag_count: u16,
    seen: Vec<bool>,
    seen_count: u16,
    covered: Vec<bool>,
    builder: UploadBuilder,
    oversized: BTreeMap<u32, OversizedBlock>,
    /// Part slots allocated across `oversized`. Every part rides its own datagram, so a valid
    /// frame never needs more than `frag_count`; the cap keeps a hostile one from allocating
    /// 255 slots per datagram.
    oversized_slots: usize,
    first_arrival: Instant,
    /// When a poll after a hold-up found the frame past its deadline and left it.
    left_at: Option<Instant>,
    /// `seen_count` at the last poll that left it.
    seen_at_poll: u16,
}

/// One PyroWave configuration's receiver.
#[derive(Debug)]
pub struct PyroWaveReceiver {
    config_id: u8,
    layout: Layout,
    frame_interval: Duration,
    pending: Vec<Pending>,
    last_released: Option<u16>,
    last_poll: Option<Instant>,
    pub counters: RxCounters,
}

impl PyroWaveReceiver {
    pub fn new(
        config_id: u8,
        header: SequenceHeader,
        fps: u32,
    ) -> Result<Self, crate::pyrowave::PyroWaveError> {
        Ok(PyroWaveReceiver {
            config_id,
            layout: Layout::new(header.width, header.height)?,
            frame_interval: Duration::from_secs_f64(1.0 / f64::from(fps.max(1))),
            pending: Vec::new(),
            last_released: None,
            last_poll: None,
            counters: RxCounters::default(),
        })
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The earliest deadline of a pending frame.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending
            .iter()
            .map(|p| p.first_arrival + self.frame_interval)
            .min()
    }

    /// One video datagram of this configuration. Returns the frames it made ready.
    pub fn push(&mut self, h: &VideoHeader, payload: &[u8], now: Instant) -> Vec<ReadyFrame> {
        self.counters.datagrams += 1;
        if h.frag_count > MAX_FRAG_COUNT
            || self.last_released.is_some_and(|l| !after16(h.frame_seq, l))
        {
            self.counters.invalid += 1;
            return Vec::new();
        }
        let mut out = Vec::new();
        let n = self.layout.total_blocks;
        let idx = match self.pending.iter().position(|p| p.frame_seq == h.frame_seq) {
            Some(i) => i,
            None => {
                if self.pending.len() >= MAX_PENDING_FRAMES {
                    let oldest = self.pending.remove(self.oldest_index());
                    if oldest.left_at.is_some() {
                        // The last poll would have handed it on but for the hold-up. Dropped here,
                        // a caller that is held up again and again would show nothing.
                        out = self.release(oldest, false);
                    } else {
                        self.counters.dropped_frames += 1;
                    }
                }
                self.pending.push(Pending {
                    frame_seq: h.frame_seq,
                    ts_90khz: h.ts_90khz,
                    capture_us: h.capture_us,
                    frag_count: h.frag_count,
                    seen: vec![false; h.frag_count as usize],
                    seen_count: 0,
                    covered: vec![false; n as usize],
                    builder: UploadBuilder::new(&self.layout),
                    oversized: BTreeMap::new(),
                    oversized_slots: 0,
                    first_arrival: now,
                    left_at: None,
                    seen_at_poll: 0,
                });
                self.pending.len() - 1
            }
        };
        let p = &mut self.pending[idx];
        if h.frag_count != p.frag_count || p.seen[h.frag_index as usize] {
            self.counters.invalid += 1;
            return out;
        }
        p.seen[h.frag_index as usize] = true;
        p.seen_count += 1;
        if !accept(p, h, payload, n) {
            self.counters.invalid += 1;
        }
        if p.seen_count == p.frag_count {
            let done = self.pending.remove(idx);
            out.extend(self.release(done, true));
        }
        out
    }

    /// Releases every frame whose deadline has passed.
    ///
    /// The caller polls every [`POLL_INTERVAL`] and pushes what arrives in between. When the last
    /// poll is longer ago than half a frame interval, the caller did not run: an agent sends a
    /// frame within that time (`codec-pyrowave.md` §Rate, Pacing), so the rest of one may have
    /// arrived and wait to be pushed. A frame past its deadline is then left, and handed on by a
    /// later poll: the first that finds nothing new of it, or the last one within half a frame
    /// interval. So after a hold-up, and only then, a frame that stays incomplete is handed on up to
    /// half an interval past the contract's "one frame interval".
    pub fn poll(&mut self, now: Instant) -> Vec<ReadyFrame> {
        let on_time = (self.frame_interval / 2).max(POLL_JITTER);
        let held_up = self
            .last_poll
            .is_some_and(|last| now.duration_since(last) > on_time);
        self.last_poll = Some(now);
        let (deadline, longest) = (self.frame_interval, self.frame_interval / 2);
        let late = |p: &Pending| now >= p.first_arrival + deadline;
        let give_up = |p: &Pending| match p.left_at {
            None => !held_up,
            Some(at) => p.seen_count == p.seen_at_poll || now + POLL_INTERVAL > at + longest,
        };
        let mut out = Vec::new();
        while let Some(i) = self.pending.iter().position(|p| late(p) && give_up(p)) {
            let p = self.pending.remove(i);
            out.extend(self.release(p, false));
        }
        for p in self.pending.iter_mut().filter(|p| late(p)) {
            p.left_at.get_or_insert(now);
            p.seen_at_poll = p.seen_count;
        }
        out
    }

    fn oldest_index(&self) -> usize {
        let mut oldest = 0;
        for (i, p) in self.pending.iter().enumerate() {
            if after16(self.pending[oldest].frame_seq, p.frame_seq) {
                oldest = i;
            }
        }
        oldest
    }

    fn release(&mut self, mut p: Pending, complete: bool) -> Vec<ReadyFrame> {
        if self.last_released.is_some_and(|l| !after16(p.frame_seq, l)) {
            self.counters.dropped_frames += 1;
            return Vec::new();
        }
        // Older incomplete frames can never be shown after this one.
        let seq = p.frame_seq;
        let before = self.pending.len();
        self.pending.retain(|q| after16(q.frame_seq, seq));
        self.counters.dropped_frames += (before - self.pending.len()) as u64;
        self.last_released = Some(seq);

        // An oversized block missing a part is lost even though its parts cover it.
        for (block, ob) in std::mem::take(&mut p.oversized) {
            if ob.parts.iter().any(Option::is_none) {
                p.builder.mark_short(block);
            }
        }
        let Ok(upload) = p.builder.finish(Some(&p.covered)) else {
            self.counters.dropped_frames += 1;
            return Vec::new();
        };
        if complete {
            self.counters.complete_frames += 1;
        } else {
            self.counters.partial_frames += 1;
        }
        vec![ReadyFrame {
            config_id: self.config_id,
            frame_seq: seq,
            ts_90khz: p.ts_90khz,
            capture_us: p.capture_us,
            upload,
            complete,
            first_arrival: p.first_arrival,
        }]
    }
}

/// Block indices of a buffer of whole packets, and whether it holds a SOF; `None` when a packet
/// overruns it, a block's `payload_words` is below 2, or an extended packet is not a SOF.
fn packet_indices(packets: &[u8]) -> Option<(Vec<u32>, bool)> {
    if !packets.len().is_multiple_of(4) {
        return None;
    }
    let mut at = 0;
    let mut indices = Vec::new();
    let mut sof = false;
    while at < packets.len() {
        if packets.len() - at < 8 {
            return None;
        }
        let w0 = u32::from_le_bytes(packets[at..at + 4].try_into().ok()?);
        if w0 >> 31 != 0 {
            let w1 = u32::from_le_bytes(packets[at + 4..at + 8].try_into().ok()?);
            if (w1 >> 24) & 3 != 0 {
                return None;
            }
            sof = true;
            at += 8;
            continue;
        }
        let words = ((w0 >> 16) & 0xfff) as usize;
        if words < 2 || at + words * 4 > packets.len() {
            return None;
        }
        indices.push(u32::from_le_bytes(packets[at + 4..at + 8].try_into().ok()?) >> 8);
        at += words * 4;
    }
    Some((indices, sof))
}

/// Applies one datagram to its frame; false when the contract's rules drop it.
fn accept(p: &mut Pending, h: &VideoHeader, payload: &[u8], n: u32) -> bool {
    let Some((ph, body)) = PyroWaveHeader::parse(payload) else {
        return false;
    };
    let (first, end) = (ph.first_block, ph.end_block);
    match ph.kind {
        0 => {
            let Some((indices, sof)) = packet_indices(body) else {
                return false;
            };
            let empty_ok = h.frag_index == 0 && sof && indices.is_empty() && first == 0 && end == 0;
            if !empty_ok && (first >= end || end > n) {
                return false;
            }
            if indices.iter().any(|&i| i < first || i >= end) {
                return false;
            }
            if p.builder.push_packets(body).is_err() {
                return false;
            }
            p.covered[first as usize..end as usize].fill(true);
            true
        }
        1 => {
            if ph.part_count < 2 || ph.part_index >= ph.part_count || first >= end || end > n {
                return false;
            }
            if ph.part_index == 0 {
                // The block's own header starts part 0: its index must start the range.
                if body.len() < 8 {
                    return false;
                }
                let index = u32::from_le_bytes(body[4..8].try_into().unwrap()) >> 8;
                if index != first || u32::from_le_bytes(body[0..4].try_into().unwrap()) >> 31 != 0 {
                    return false;
                }
            }
            let run_start = h.frag_index.wrapping_sub(u16::from(ph.part_index));
            if !p.oversized.contains_key(&first) {
                let slots = p.oversized_slots + usize::from(ph.part_count);
                if slots > usize::from(p.frag_count) {
                    return false;
                }
                p.oversized_slots = slots;
            }
            let ob = p.oversized.entry(first).or_insert_with(|| OversizedBlock {
                part_count: ph.part_count,
                end_block: end,
                run_start,
                parts: vec![None; ph.part_count as usize],
            });
            if ob.part_count != ph.part_count || ob.end_block != end || ob.run_start != run_start {
                // The parts disagree: the block is dropped.
                ob.parts.clear();
                p.builder.mark_short(first);
                return false;
            }
            if ob.parts.is_empty() || ob.parts[ph.part_index as usize].is_some() {
                return false;
            }
            ob.parts[ph.part_index as usize] = Some(body.to_vec());
            p.covered[first as usize..end as usize].fill(true);
            if ob.parts.iter().all(Option::is_some) {
                let whole: Vec<u8> = ob.parts.iter().flatten().flatten().copied().collect();
                let words = (u32::from_le_bytes(whole[0..4].try_into().unwrap()) >> 16) & 0xfff;
                if whole.len() != words as usize * 4 || p.builder.push_packets(&whole).is_err() {
                    p.builder.mark_short(first);
                }
                p.oversized.remove(&first);
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pyrowave::{parse_pwv1, BLOCK_LOST, BLOCK_ZERO};
    use crate::webtransport::packing::packetize_pyrowave;

    fn fixture(name: &str) -> (SequenceHeader, Vec<u8>) {
        let file = crate::pyrowave::fixtures::read(name);
        let (h, frames) = parse_pwv1(&file).unwrap();
        (h, frames[0].to_vec())
    }

    fn whole_upload(h: &SequenceHeader, frame: &[u8]) -> FrameUpload {
        let layout = Layout::new(h.width, h.height).unwrap();
        let mut b = UploadBuilder::new(&layout);
        b.push_packets(frame).unwrap();
        b.finish(None).unwrap()
    }

    fn datagrams(frame: &[u8], seq: u16, room: usize, n: u32) -> Vec<(VideoHeader, Vec<u8>)> {
        let payloads = packetize_pyrowave(frame, n, room);
        let count = payloads.len() as u16;
        payloads
            .into_iter()
            .enumerate()
            .map(|(i, p)| (header(seq, i as u16, count), p))
            .collect()
    }

    fn header(frame_seq: u16, frag_index: u16, frag_count: u16) -> VideoHeader {
        VideoHeader {
            pkt_seq: 0,
            flags: 3,
            config_id: 0,
            frame_seq,
            frag_index,
            frag_count,
            ts_90khz: 0,
            capture_us: 0,
        }
    }

    #[test]
    fn a_whole_frame_over_datagrams_equals_the_frame_decoded_directly() {
        for name in [
            "detail_320x192_hi.pwv1",
            "detail_320x192_xhi.pwv1",
            "flat_200x114_lo.pwv1",
        ] {
            let (h, frame) = fixture(name);
            let mut rx = PyroWaveReceiver::new(0, h, 60).unwrap();
            let n = rx.layout().total_blocks;
            let now = Instant::now();
            let mut out = Vec::new();
            for (vh, p) in datagrams(&frame, 1, 1111, n) {
                out.extend(rx.push(&vh, &p, now));
            }
            assert_eq!(out.len(), 1, "{name}");
            assert!(out[0].complete);
            assert_eq!(
                out[0].upload.offsets,
                whole_upload(&h, &frame).offsets,
                "{name}"
            );
            assert_eq!(out[0].upload.lost, 0);
            assert_eq!(rx.counters.invalid, 0);
        }
    }

    #[test]
    fn oversized_blocks_are_split_and_rejoined() {
        let (h, frame) = fixture("detail_320x192_xhi.pwv1");
        let n = Layout::new(h.width, h.height).unwrap().total_blocks;
        let dgs = datagrams(&frame, 1, 1111, n);
        let parts = dgs.iter().filter(|(_, p)| p[0] == 1).count();
        assert!(parts >= 2, "xhi carries blocks over 1111 bytes");
        // Lose one part of one oversized block: that block alone is lost.
        let (lost_at, _) = dgs
            .iter()
            .enumerate()
            .find(|(_, (_, p))| p[0] == 1)
            .unwrap();
        let block = u32::from_le_bytes(dgs[lost_at].1[4..8].try_into().unwrap());
        let mut rx = PyroWaveReceiver::new(0, h, 60).unwrap();
        let t0 = Instant::now();
        for (i, (vh, p)) in dgs.iter().enumerate() {
            if i != lost_at {
                assert!(rx.push(vh, p, t0).is_empty());
            }
        }
        let out = rx.poll(t0 + Duration::from_millis(20));
        assert_eq!(out.len(), 1);
        assert!(!out[0].complete);
        assert_eq!(out[0].upload.offsets[block as usize], BLOCK_LOST);
        assert_eq!(out[0].upload.lost, 1);
    }

    #[test]
    fn a_lost_datagram_loses_exactly_its_range() {
        let (h, frame) = fixture("detail_320x192_hi.pwv1");
        let n = Layout::new(h.width, h.height).unwrap().total_blocks;
        let dgs = datagrams(&frame, 1, 1111, n);
        let victim = 3;
        let (ph, _) = PyroWaveHeader::parse(&dgs[victim].1).unwrap();
        let mut rx = PyroWaveReceiver::new(0, h, 60).unwrap();
        let t0 = Instant::now();
        for (i, (vh, p)) in dgs.iter().enumerate() {
            if i != victim {
                rx.push(vh, p, t0);
            }
        }
        assert!(
            rx.poll(t0 + Duration::from_millis(10)).is_empty(),
            "not yet at the deadline"
        );
        let out = rx.poll(t0 + Duration::from_millis(17));
        let up = &out[0].upload;
        for i in 0..n {
            let inside = (ph.first_block..ph.end_block).contains(&i);
            assert_eq!(up.offsets[i as usize] == BLOCK_LOST, inside, "block {i}");
        }
        assert!(up.zero > 0 && up.offsets.contains(&BLOCK_ZERO));
    }

    /// A receiver that was given the first datagrams of a frame at `t0` and polled every 2 ms until
    /// `until` after it, and the datagrams that are still to come.
    fn a_frame_begun(
        fps: u32,
        t0: Instant,
        until: Duration,
    ) -> (PyroWaveReceiver, Vec<(VideoHeader, Vec<u8>)>) {
        let (h, frame) = fixture("detail_320x192_hi.pwv1");
        let n = Layout::new(h.width, h.height).unwrap().total_blocks;
        let mut rx = PyroWaveReceiver::new(0, h, fps).unwrap();
        let mut dgs = datagrams(&frame, 1, 1111, n);
        let rest = dgs.split_off(20);
        for (vh, p) in &dgs {
            assert!(rx.push(vh, p, t0).is_empty());
        }
        let mut at = Duration::ZERO;
        while at <= until {
            assert!(rx.poll(t0 + at).is_empty(), "not at {at:?}");
            at += Duration::from_millis(2);
        }
        (rx, rest)
    }

    #[test]
    fn a_receiver_that_runs_gives_a_frame_up_at_its_deadline() {
        let t0 = Instant::now();
        let (mut rx, _) = a_frame_begun(60, t0, Duration::from_millis(16));
        let out = rx.poll(t0 + Duration::from_millis(18));
        assert_eq!(out.len(), 1, "the first poll past 16.7 ms");
        assert!(!out[0].complete && out[0].upload.lost > 0);
    }

    /// #469: the client did not run for longer than the deadline, and the rest of the frame came
    /// meanwhile. Its timer may well come up before the datagrams that wait, and again before all of
    /// them are read.
    #[test]
    fn a_receiver_that_was_held_up_waits_while_a_frame_grows() {
        let t0 = Instant::now();
        let (mut rx, rest) = a_frame_begun(60, t0, Duration::from_millis(4));
        let awake = t0 + Duration::from_millis(30);
        let mut out = Vec::new();
        for (i, part) in rest.chunks(rest.len().div_ceil(4)).enumerate() {
            let now = awake + POLL_INTERVAL * i as u32;
            assert!(rx.poll(now).is_empty(), "part {i} is not read yet");
            for (vh, p) in part {
                out.extend(rx.push(vh, p, now));
            }
        }
        assert_eq!(out.len(), 1);
        assert!(out[0].complete);
        assert_eq!(out[0].upload.lost, 0);
        assert_eq!(rx.counters.partial_frames, 0);
    }

    #[test]
    fn a_receiver_that_was_held_up_gives_a_frame_up_that_stops_growing() {
        let t0 = Instant::now();
        let ms = |ms| t0 + Duration::from_millis(ms);
        // Nothing comes: the next poll gives the frame up, on time or late once more.
        for next in [32, 60] {
            let (mut rx, _) = a_frame_begun(60, t0, Duration::from_millis(4));
            assert!(rx.poll(ms(30)).is_empty());
            let out = rx.poll(ms(next));
            assert_eq!(out.len(), 1, "nothing came by {next} ms");
            assert!(!out[0].complete && out[0].upload.lost > 0);
        }
        // Something comes, then nothing more. The same datagram once again is nothing.
        let (mut rx, rest) = a_frame_begun(60, t0, Duration::from_millis(4));
        assert!(rx.poll(ms(30)).is_empty());
        assert!(rx.push(&rest[0].0, &rest[0].1, ms(31)).is_empty());
        assert!(rx.poll(ms(32)).is_empty(), "it has grown");
        assert!(rx.push(&rest[0].0, &rest[0].1, ms(33)).is_empty());
        assert_eq!(rx.poll(ms(34)).len(), 1, "it has not grown since");
    }

    /// However a frame grows, it is given up half a frame interval after the first late poll, at the
    /// last poll before that.
    #[test]
    fn a_receiver_that_was_held_up_waits_for_half_a_frame_interval_at_most() {
        let t0 = Instant::now();
        for (fps, most) in [(60, 8), (120, 4)] {
            let (mut rx, rest) = a_frame_begun(fps, t0, Duration::from_millis(4));
            let awake = t0 + Duration::from_millis(30);
            assert!(rx.poll(awake).is_empty());
            let given_up = (1..=10).find(|&i| {
                let now = awake + POLL_INTERVAL * i;
                assert!(rx
                    .push(&rest[i as usize].0, &rest[i as usize].1, now)
                    .is_empty());
                !rx.poll(now).is_empty()
            });
            let after = given_up.map(|i| (POLL_INTERVAL * i).as_millis());
            assert_eq!(
                after,
                Some(most),
                "ms after the first late poll at {fps} fps"
            );
        }
    }

    /// The gap that counts as a hold-up at 60 fps is 8.3 ms, half a frame interval.
    #[test]
    fn a_gap_of_more_than_half_a_frame_interval_is_a_hold_up() {
        let t0 = Instant::now();
        for (last, gap, held_up) in [(10, 8, false), (8, 10, true)] {
            let (mut rx, _) = a_frame_begun(60, t0, Duration::from_millis(last));
            let out = rx.poll(t0 + Duration::from_millis(last + gap));
            assert_eq!(out.is_empty(), held_up, "a gap of {gap} ms");
        }
    }

    /// Every poll comes after a hold-up of four frames and more, and every frame lacks a datagram.
    /// The newer frames push the ones out that the poll left: those are handed on, not dropped.
    #[test]
    fn a_receiver_that_is_held_up_again_and_again_still_hands_frames_on() {
        let (h, frame) = fixture("flat_200x114_lo.pwv1");
        let n = Layout::new(h.width, h.height).unwrap().total_blocks;
        for (fps, gap) in [(60, 68), (120, 40)] {
            let mut rx = PyroWaveReceiver::new(0, h, fps).unwrap();
            let t0 = Instant::now();
            let mut out = Vec::new();
            let mut begun = 0;
            for wake in 1..=100 {
                let now = Duration::from_millis(wake * gap);
                out.extend(rx.poll(t0 + now));
                while now.as_secs_f64() * f64::from(fps) >= f64::from(begun) {
                    let mut dgs = datagrams(&frame, begun, 1111, n);
                    dgs.pop();
                    for (vh, p) in &dgs {
                        out.extend(rx.push(vh, p, t0 + now));
                    }
                    begun += 1;
                }
            }
            let handed_on = out.len();
            assert!(
                handed_on * 5 >= usize::from(begun) * 4,
                "{handed_on} of {begun} frames at {fps} fps"
            );
            assert!(out.iter().all(|f| !f.complete));
            assert!(out.is_sorted_by(|a, b| a.frame_seq < b.frame_seq));
            assert_eq!(rx.counters.partial_frames, handed_on as u64);
        }
    }

    #[test]
    fn a_newer_complete_frame_is_not_held_behind_an_older_one_and_old_frames_drop() {
        let (h, frame) = fixture("flat_200x114_lo.pwv1");
        let n = Layout::new(h.width, h.height).unwrap().total_blocks;
        let mut rx = PyroWaveReceiver::new(0, h, 60).unwrap();
        let t0 = Instant::now();
        let f1 = datagrams(&frame, 1, 1111, n);
        let f2 = datagrams(&frame, 2, 1111, n);
        rx.push(&f1[0].0, &f1[0].1, t0);
        let mut out = Vec::new();
        for (vh, p) in &f2 {
            out.extend(rx.push(vh, p, t0));
        }
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].frame_seq, 2);
        assert_eq!(
            rx.counters.dropped_frames, 1,
            "frame 1 can no longer be shown"
        );
        // A late datagram of frame 1 is refused.
        assert!(rx.push(&f1[1].0, &f1[1].1, t0).is_empty());
        assert_eq!(rx.next_deadline(), None);
    }

    #[test]
    fn the_drop_rules_refuse_bad_datagrams() {
        let (h, frame) = fixture("detail_320x192_hi.pwv1");
        let n = Layout::new(h.width, h.height).unwrap().total_blocks;
        let dgs = datagrams(&frame, 1, 1111, n);
        let t0 = Instant::now();
        let check = |mutate: &dyn Fn(&mut Vec<u8>)| {
            let mut rx = PyroWaveReceiver::new(0, h, 60).unwrap();
            let (vh, mut p) = dgs[2].clone();
            mutate(&mut p);
            rx.push(&vh, &p, t0);
            rx.counters.invalid
        };
        assert_eq!(check(&|_| {}), 0);
        assert_eq!(check(&|p| p[0] = 7), 1, "unknown kind");
        assert_eq!(
            check(&|p| p[8..12].copy_from_slice(&(n + 1).to_le_bytes())),
            1,
            "end past N"
        );
        assert_eq!(check(&|p| p.copy_within(4..8, 8)), 1, "empty range");
        assert_eq!(check(&|p| p.truncate(p.len() - 4)), 1, "a packet overruns");
        assert_eq!(
            check(&|p| {
                // Start the range just past the first block carried.
                let carried = u32::from_le_bytes(p[16..20].try_into().unwrap()) >> 8;
                p[4..8].copy_from_slice(&(carried + 1).to_le_bytes());
            }),
            1,
            "a block outside its range"
        );
    }

    /// Random and mutated datagrams never panic the receiver, keep it within its pending and
    /// oversized-slot bounds, and every frame it releases is a well-formed upload.
    #[test]
    fn the_receiver_holds_its_bounds_on_arbitrary_datagrams() {
        let (h, frame) = fixture("detail_320x192_hi.pwv1");
        let n = Layout::new(h.width, h.height).unwrap().total_blocks;
        let seeds: Vec<Vec<u8>> = [1111, 300, 120]
            .iter()
            .flat_map(|&room| datagrams(&frame, 0, room, n).into_iter().map(|(_, p)| p))
            .collect();
        let mut rng = crate::test_rng::Rng::new(0x5eed_0003);
        let mut rx = PyroWaveReceiver::new(0, h, 60).unwrap();
        let mut t = Instant::now();
        for _ in 0..20_000 {
            t += Duration::from_micros(rng.below(3000) as u64);
            let seq = rng.below(8) as u16;
            let count = 1 + rng.below(16) as u16;
            let vh = header(seq, rng.below(count as usize) as u16, count);
            let payload = if rng.chance(5) {
                let len = rng.below(64);
                rng.bytes(len)
            } else {
                let pick = rng.below(seeds.len());
                rng.mutate(&seeds[pick])
            };
            let mut out = rx.push(&vh, &payload, t);
            if rng.chance(4) {
                out.extend(rx.poll(t));
            }
            assert!(rx.pending.len() <= MAX_PENDING_FRAMES);
            for p in &rx.pending {
                assert!(p.oversized_slots <= usize::from(p.frag_count));
                let slots: usize = p.oversized.values().map(|o| o.parts.len()).sum();
                assert!(slots <= p.oversized_slots);
            }
            for f in out {
                let up = f.upload;
                assert_eq!(up.offsets.len(), n as usize);
                assert_eq!(up.received + up.zero + up.lost, n);
            }
        }
    }
}
